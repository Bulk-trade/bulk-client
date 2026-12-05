"""
Bulk Labs WebSocket Trading Client
Comprehensive WebSocket interface for market data and trading operations
"""

import asyncio
import json
import logging
import time
from argparse import Action
from dataclasses import dataclass, field
from typing import Dict, List, Optional, Callable, Any, Set, Union
from enum import Enum

import websockets
from websockets.asyncio.client import ClientConnection, connect as ws_connect

from bulk_api.common import Side, TimeInForce, LoggingWebSocket
from bulk_api.common.inventory import Inventory, Pnl
from bulk_api.common.signer import SignatureDomain, TransactionSigner
from bulk_api.messages import SubscriptionRequest
from bulk_api.messages.account import AccountSnapshot, Margin, \
    IsoAccountSnapshot, LeverageSetting, MarginUpdate, Position, PositionUpdate, OrderState
from bulk_api.messages.md import Ticker, Trade, L2Snapshot, L2Delta, Candle
from bulk_api.messages.trade import ApproveBuilderCode, OrderResponse, Fill, CancelOrder, LimitOrder, CancelAll, MarketOrder, OraclePrice, RevokeBuilderCode
from bulk_api.messages.trade import DEFAULT_MARKET_SLIPPAGE_BPS
from bulk_api.data import OrderBook
from bulk_api.common import Topic


class ConnectionState(Enum):
    """WebSocket connection states"""
    DISCONNECTED = 0
    CONNECTING = 1
    CONNECTED = 2
    RECONNECTING = 3


@dataclass
class IsoAccountState:
    """Current cache for one isolated pool, separate from the primary account.

    Margin is unknown for a lane first seen in a forwarded delta. Parent streams
    do not carry incremental ISO margin; a later snapshot supplies that value.
    """
    pubkey: str
    symbol: str
    margin: Optional[Margin] = None
    inventory: Inventory = field(default_factory=Inventory)
    open_orders: Dict[str, OrderState] = field(default_factory=dict)
    pending_on_fill: List[Dict] = field(default_factory=list)


class BulkWebSocketClient:
    """
    WebSocket client for Bulk Labs exchange
    Properly integrated with existing message type classes

    Features:
    - Emits typed events using existing message classes
    - Maintains OrderBook instances using your OrderBook class
    - Uses Inventory class for position tracking
    - All messages parsed with proper from_api methods

    Notes:
    - the following streams are auto-subscribed: ticker, account
    """

    def __init__(
        self,
        url: str = "wss://exchange-wss.bulk.trade",
        symbols: List[str] = ["BTC-USD", "ETH-USD", "SOL-USD"],
        signer: Optional[TransactionSigner] = None,
        signature_domain: Optional[SignatureDomain] = None,
        inventory: Optional[Inventory] = None,
        logger: Optional[logging.Logger] = None,
        handlers: Optional[Dict[Topic,Callable]] = None,
        debug: bool = False,
    ):
        """
        Initialize WebSocket client

        Args:
            url: WebSocket endpoint URL
            symbols: List of symbols to subscribe to
            signer: TransactionSigner for signing orders
            signature_domain: Explicit network accepted by the signature
            inventory: Inventory instance for position tracking
            logger: Logger instance
        """
        if signer and not isinstance(signature_domain, SignatureDomain):
            raise ValueError(
                "explicit SignatureDomain is required when signer is configured"
            )
        self.url = url
        self.symbols = symbols
        self.signer = signer
        self.signature_domain = signature_domain
        self.inventory = inventory or Inventory()
        self.logger = logger or logging.getLogger(__name__)

        # Connection management
        self.debug = debug
        self.t_backend_start = None
        self.ws: Optional[ClientConnection] = None
        self.state = ConnectionState.DISCONNECTED
        self.reconnect_delay = 1.0
        self.max_reconnect_delay = 30.0
        self.reconnect_attempts = 0

        # Subscription tracking
        self.subscriptions: List[SubscriptionRequest] = []
        self.active_topics: Set[str] = set()

        # Event handlers - keyed by event type
        # Handler receives typed objects, not raw dicts
        self.handlers: Dict[str, List[Callable]] = {}

        # Order book management - uses your OrderBook class
        self.order_books: Dict[str, OrderBook] = {}

        # Latest ticker for each symbol
        self.tickers: Dict[str, Ticker] = {}
        self.prices: Dict[str, float] = {}

        # Open orders tracking
        self.open_orders: Dict[str, OrderState] = {}

        # Account state - uses your typed classes
        self.account_snapshot: Optional[AccountSnapshot] = None
        self.margin: Optional[Margin] = None
        self.leverage_settings: Dict[str, LeverageSetting] = {}
        self.iso_accounts: Dict[str, IsoAccountState] = {}
        self._account_pubkey: Optional[str] = None

        # Request ID for post requests
        self.request_id = 0

        self.pending_requests: Dict[int, asyncio.Future] = {}
        self.default_timeout = 10.0  # seconds

        # Tasks
        self.receive_task: Optional[asyncio.Task] = None

        # Install handlers
        for etype, handler in handlers.items() if handlers is not None else {}:
            self.handlers[etype] = [handler]

    # ==================== CONNECTION MANAGEMENT ====================

    async def connect(self) -> bool:
        """
        Establish WebSocket connection

        Returns:
            True if connection successful
        """
        try:
            self.state = ConnectionState.CONNECTING
            self.logger.info(f"Connecting to {self.url}")

            ws = await ws_connect(
                self.url,
                ping_interval=20,
                ping_timeout=10,
                close_timeout=10,
                max_size=2**26,    # 64 MiB max receive size
                write_limit=2**24,
                compression=None
            )
            if self.debug:
                self.ws = LoggingWebSocket(ws, logger=self.logger)
            else:
                self.ws = ws

            self.t_backend_start = None
            self.state = ConnectionState.CONNECTED
            self.reconnect_delay = 1.0
            self.reconnect_attempts = 0
            self.logger.info("Connected to Bulk Exchange WebSocket")

            # Start receive loop
            self.receive_task = asyncio.create_task(self._receive_loop())

            # Resubscribe to previous subscriptions
            if self.subscriptions:
                self.logger.info(f"Resubscribing to {len(self.subscriptions)} topics")
                await self._subscribe(self.subscriptions.copy(), resubscription=True)

            # subscribe to account and tickers
            else:
                if self.signer is not None:
                    await self.subscribe_account(self.signer.public_key)

                for symbol in self.symbols:
                    await self.subscribe_ticker(symbol)

            return True

        except Exception as e:
            self.logger.error(f"Connection failed: {e}")
            self.state = ConnectionState.DISCONNECTED
            return False

    async def disconnect(self):
        """Gracefully disconnect from WebSocket"""
        self.logger.info("Disconnecting from WebSocket")

        if self.receive_task:
            self.receive_task.cancel()
            try:
                await self.receive_task
            except asyncio.CancelledError:
                pass

        if self.ws:
            await self.ws.close()

        self.state = ConnectionState.DISCONNECTED
        self.ws = None

    @property
    def is_connected(self) -> bool:
        """Check if WebSocket is connected"""
        return (
                self.state == ConnectionState.CONNECTED and
                self.ws
        )

    # ==================== ACCESS METHODS ====================

    def get_book(self, symbol: str) -> Optional[OrderBook]:
        """Get OrderBook instance for a symbol"""
        return self.order_books.get(symbol)

    def get_ticker(self, symbol: str) -> Optional[Ticker]:
        """Get latest Ticker for a symbol"""
        return self.tickers.get(symbol)

    def get_orders(self, symbol: Optional[str] = None, *, iso_pubkey: Optional[str] = None) -> List[OrderState]:
        """Get account-local orders, optionally selecting an isolated pool."""
        if symbol:
            return [
                order for order in self.get_order_map(iso_pubkey).values()
                if order.symbol == symbol
            ]
        else:
            return list(self.get_order_map(iso_pubkey).values())

    def get_order_map(self, iso_pubkey: Optional[str] = None) -> Dict[str, OrderState]:
        """Get the primary order map or one isolated pool's order map."""
        if iso_pubkey is None:
            return self.open_orders
        if iso_pubkey in self.iso_accounts:
            return self.iso_accounts[iso_pubkey].open_orders
        return {}

    def get_iso_account(self, pubkey: str) -> Optional[IsoAccountState]:
        """Get an isolated pool's current inventory, orders and snapshot margin."""
        return self.iso_accounts.get(pubkey)

    def get_pnl(self) -> Pnl:
        """Calculate P&L using Inventory class"""
        return self.inventory.pv(self.prices)

    # ==================== SUBSCRIPTIONS ====================

    async def subscribe_ticker(self, symbol: str):
        """Subscribe to ticker updates"""
        sub = SubscriptionRequest("ticker", {"symbol": symbol})
        await self._subscribe([sub])

    async def subscribe_trades(self, symbols: List[str]):
        """Subscribe to trades for symbols"""
        subs = [SubscriptionRequest("trades", {"symbol": sym}) for sym in symbols]
        await self._subscribe(subs)

    async def subscribe_orderbook_snapshot(self, symbol: str, nlevels: Optional[int] = None):
        """Subscribe to orderbook snapshots and initialize OrderBook"""
        params = {"symbol": symbol}
        if nlevels:
            params["nlevels"] = nlevels

        sub = SubscriptionRequest("l2Snapshot", params)
        await self._subscribe([sub])

        # Initialize order book using your OrderBook class
        if symbol not in self.order_books:
            self.order_books[symbol] = OrderBook(symbol)

    async def subscribe_orderbook_delta(self, symbol: str):
        """Subscribe to orderbook delta updates"""
        sub = SubscriptionRequest("l2Delta", {"symbol": symbol})
        await self._subscribe([sub])

    async def subscribe_account(self, user_pubkey: str):
        """Subscribe to account updates"""
        sub = SubscriptionRequest("account", {"user": user_pubkey})
        await self._subscribe([sub])

    async def subscribe_candles(self, symbol: str, interval: str):
        """Subscribe to candle updates"""
        sub = SubscriptionRequest("candle", {"symbol": symbol, "interval": interval})
        await self._subscribe([sub])


    # ==================== ORACLE ====================

    async def update_oracle(
        self,
        actions: [OraclePrice],
        timeout: Optional[float] = None,
        nonce: Optional[int] = None,
    ):
        """
        Update oracle prices
        """
        if not self.signer:
            raise RuntimeError("Signer not configured")
        if not self.is_connected:
            raise RuntimeError("Not connected to WebSocket")

        if not nonce:
            nonce = actions[0].nonce

        tx = {
            "actions": [x.to_api() for x in actions],
            "nonce": f"{nonce}",
            "account": self.signer.public_key,
            "signer": self.signer.public_key,
        }
        tx = self.signer.sign_transaction(tx, self.signature_domain)

        # Build WebSocket request
        request = {
            "method": "post",
            "request": {
                "type": "action",
                "payload": tx
            },
            "id": self.request_id
        }

        # Create future for this request
        try:
            sjson = json.dumps(request)
            self.logger.debug(f"Sending request: {sjson}")
            await self.ws.send(sjson)
        except asyncio.TimeoutError:
            self.logger.error(f"Oracle post request timed out")
            raise
        except Exception as e:
            self.logger.error(f"Oracle placement error: {e}")
            raise


    # ==================== ORDERS ====================

    async def place_orders(
        self,
        actions: List[Union[LimitOrder|MarketOrder|CancelAll|CancelOrder|ApproveBuilderCode|RevokeBuilderCode]],
        timeout: Optional[float] = None,
        nonce: Optional[int] = None,
    ) -> List[OrderResponse]:
        """
        Place multiple orders and/or cancels
        """
        if not self.signer:
            raise RuntimeError("Signer not configured")
        if not self.is_connected:
            raise RuntimeError("Not connected to WebSocket")

        self.request_id += 1
        request_id = self.request_id
        timeout = timeout if timeout is not None else self.default_timeout

        account = self.signer.public_key
        if not nonce:
            nonce = int(time.time_ns())

        # Build transaction using LimitOrder.to_tx
        orders = []
        for ith, action in enumerate(actions):
            action.seqno = ith
            action.nonce = nonce
            action.pubkey = account
            orders.append(action.to_api())

        # Compose TX
        tx = {
            "actions": orders,
            "nonce": f"{nonce}",
            "account": account,
            "signer": account,
        }
        tx = self.signer.sign_transaction(tx, self.signature_domain)

        # Build WebSocket request
        request = {
            "method": "post",
            "request": {
                "type": "action",
                "payload": tx
            },
            "id": self.request_id
        }

        # Create future for this request
        future = asyncio.Future()
        self.pending_requests[request_id] = future

        try:
            sjson = json.dumps(request)
            self.logger.debug(f"Sending request: {sjson}")
            await self.ws.send(sjson)

            # Wait for response with timeout
            responses = await asyncio.wait_for(future, timeout=timeout)

            if self.logger.getEffectiveLevel() <= logging.DEBUG:
                BulkWebSocketClient._check_responses (actions, responses)

            return responses
        except asyncio.TimeoutError:
            self.logger.error(f"Order request {request_id} timed out")
            self.pending_requests.pop(request_id, None)
            raise
        except Exception as e:
            self.logger.error(f"Order placement error: {e}")
            self.pending_requests.pop(request_id, None)
            raise

    async def place_limit_order(
        self,
        symbol: str,
        side: Side,
        price: float,
        size: float,
        reduce_only: bool = False,
        time_in_force: TimeInForce = TimeInForce.GTC,
        timeout: Optional[float] = None,
        nonce: Optional[int] = None,
    ) -> OrderResponse:
        """
        Place a limit order

        Args:
            symbol: Market symbol
            side: Buy or Sell
            price: Limit price
            size: Order size
            reduce_only: Reduce-only flag
            time_in_force: Time in force
            timeout: response timeout

        Returns:
            Order response
        """
        if not self.signer:
            raise RuntimeError("Signer not configured")

        self.request_id += 1
        request_id = self.request_id
        timeout = timeout if timeout is not None else self.default_timeout

        # Create LimitOrder using your class
        limit_order = LimitOrder(
            symbol=symbol,
            side=side,
            price=price,
            size=size,
            reduce_only=reduce_only,
            time_in_force=time_in_force
        )

        results = await self.place_orders([limit_order], timeout=timeout, nonce=nonce)
        return results[0]

    async def place_market_order(
        self,
        symbol: str,
        side: Side,
        size: float,
        reduce_only: bool = False,
        timeout: Optional[float] = None,
        nonce: Optional[int] = None,
        slippage: Optional[float] = DEFAULT_MARKET_SLIPPAGE_BPS,
    ) -> OrderResponse:
        """
        Place a market order

        Args:
            symbol: Market symbol
            side: buy or sell
            size: Order size
            reduce_only: Reduce-only flag
            slippage: Maximum adverse execution from fair price, in basis points

        Returns:
            Order response
        """
        if not self.signer:
            raise RuntimeError("Signer not configured")

        self.request_id += 1
        request_id = self.request_id
        timeout = timeout if timeout is not None else self.default_timeout

        # Import MarketOrder here to avoid circular imports
        from bulk_api.messages.trade import MarketOrder

        # Create MarketOrder using your class
        market_order = MarketOrder(
            symbol=symbol,
            side=side,
            size=size,
            reduce_only=reduce_only,
            slippage=slippage if slippage is not None else DEFAULT_MARKET_SLIPPAGE_BPS,
        )

        # Build transaction using MarketOrder.to_tx
        results = await self.place_orders([market_order], timeout=timeout, nonce=nonce)
        return results[0]

    async def approve_builder_code(
        self,
        to: str,
        fee: int,
        timeout: Optional[float] = None,
        nonce: Optional[int] = None,
    ) -> OrderResponse:
        """Approve a builder-code recipient."""
        results = await self.place_orders(
            [ApproveBuilderCode(to=to, fee=fee)],
            timeout=timeout,
            nonce=nonce,
        )
        return results[0]

    async def revoke_builder_code(
        self,
        to: str,
        timeout: Optional[float] = None,
        nonce: Optional[int] = None,
    ) -> OrderResponse:
        """Revoke a builder-code recipient approval."""
        results = await self.place_orders(
            [RevokeBuilderCode(to=to)],
            timeout=timeout,
            nonce=nonce,
        )
        return results[0]

    async def cancel_order(
        self,
        side: Side,
        symbol: str,
        order_id: str,
        timeout: Optional[float] = None,
        nonce: Optional[int] = None,
    ) -> OrderResponse:
        """
        Cancel an order

        Args:
            symbol: Market symbol
            order_id: Order ID to cancel
            timeout: response timeout

        Returns:
            Cancel response
        """
        if not self.signer:
            raise RuntimeError("Signer not configured")

        self.request_id += 1
        request_id = self.request_id
        timeout = timeout if timeout is not None else self.default_timeout

        # Create CancelOrder using your class
        cancel_order = CancelOrder(symbol=symbol, oid=order_id, side=side)
        # Build transaction using CancelOrder.to_tx
        results = await self.place_orders([cancel_order], timeout=timeout, nonce=nonce)
        return results[0]

    async def cancel_all(
        self,
        symbols: Optional[List[str]] = None,
        timeout: Optional[float] = None,
        nonce: Optional[int] = None,
    ) -> int:
        """
        Cancel an order

        Args:
            symbol: Market symbol
            order_id: Order ID to cancel
            timeout: response timeout

        Returns:
            Cancel response
        """
        if not self.signer:
            raise RuntimeError("Signer not configured")

        self.request_id += 1
        request_id = self.request_id
        timeout = timeout if timeout is not None else self.default_timeout

        # Create CancelOrder using your class
        cancel_order = CancelAll(symbols=symbols)
        # Build transaction using CancelOrder.to_tx
        results = await self.place_orders([cancel_order], timeout=timeout, nonce=nonce)
        return results[0]

    # ==================== EVENT HANDLERS ====================

    def on(self, event_type: Topic, handler: Callable):
        """
        Register an event handler

        Event types and their emitted objects:
        - "ticker": Ticker
        - "trades": List[Trade]
        - "l2_snapshot": L2Snapshot
        - "l2_delta": L2Delta
        - "candle": Candle
        - "account_snapshot": AccountSnapshot
        - "margin_update": MarginUpdate
        - "position_update": PositionUpdate
        - "order": OrderState
        - "fill": Fill
        - "leverage_update": List[LeverageSetting]

        Args:
            event_type: Event type to handle
            handler: Callback function (can be sync or async)
        """
        if event_type not in self.handlers:
            self.handlers[event_type] = []
        self.handlers[event_type].append(handler)

    def off(self, event_type: Topic, handler: Callable):
        """Remove an event handler"""
        if event_type in self.handlers and handler in self.handlers[event_type]:
            self.handlers[event_type].remove(handler)


    # ==================== CONNECTION HANDLING ====================

    async def _reconnect(self):
        """Reconnect with exponential backoff"""
        self.state = ConnectionState.RECONNECTING
        self.reconnect_attempts += 1

        try:
            await self.ws.close()
        except Exception:
            pass

        delay = min(
            self.reconnect_delay * (2 ** min(self.reconnect_attempts - 1, 5)),
            self.max_reconnect_delay
        )

        self.logger.info(f"Reconnecting in {delay:.1f}s (attempt {self.reconnect_attempts})")
        await asyncio.sleep(delay)
        await self.connect()

    async def _receive_loop(self):
        """Main message receive loop"""
        try:
            async for message in self.ws:
                try:
                    data = json.loads(message)
                    await self._handle_message(data)
                except json.JSONDecodeError as e:
                    self.logger.error(f"JSON decode error: {e}")
                except Exception as e:
                    self.logger.error(f"Message handling error: {e}", exc_info=True)

        except websockets.exceptions.ConnectionClosed:
            self.logger.warning("WebSocket connection closed")
            await self._reconnect()
        except Exception as e:
            self.logger.error(f"Receive loop error: {e}", exc_info=True)
            await self._reconnect()

    # ==================== SUBSCRIPTION MANAGEMENT ====================

    async def _subscribe(
        self,
        subscriptions: List[SubscriptionRequest],
        resubscription = False
    ) -> List[str]:
        """
        Subscribe to one or more topics

        Args:
            subscriptions: List of subscription requests

        Returns:
            List of active topic strings
        """
        if not self.ws or self.state != ConnectionState.CONNECTED:
            raise RuntimeError("Not connected to WebSocket")


        request = {
            "method": "subscribe",
            "subscription": [sub.to_dict() for sub in subscriptions]
        }

        await self.ws.send(json.dumps(request))

        # Store subscriptions for reconnection
        if not resubscription:
            self.subscriptions.extend(subscriptions)

        self.logger.info(f"Subscribed to {len(subscriptions)} topics")
        return list(self.active_topics)

    async def _unsubscribe(self, topic: str):
        """Unsubscribe from a specific topic"""
        if not self.ws or self.state != ConnectionState.CONNECTED:
            raise RuntimeError("Not connected to WebSocket")

        request = {
            "method": "unsubscribe",
            "topic": topic
        }

        await self.ws.send(json.dumps(request))
        self.active_topics.discard(topic)
        self.logger.info(f"Unsubscribed from {topic}")

    # ==================== MESSAGE HANDLING ====================

    async def _handle_message(self, data: Dict):
        """Route incoming messages to appropriate handlers"""
        msg_type = data.get("type")
        match msg_type:
            case "subscriptionResponse":
                self._handle_subscription_response(data)
            case "ticker":
                await self._handle_ticker(data)
            case "trades":
                await self._handle_trades(data)
            case "l2Snapshot":
                await self._handle_l2_snapshot(data)
            case "l2Delta":
                await self._handle_l2_delta(data)
            case "candle":
                await self._handle_candle(data)
            case "account":
                await self._handle_account_update(data)
            case "post":
                await self._handle_post_response(data)
            case "error":
                await self._handle_error_response(data)
            case _:
                self.logger.debug(f"Unhandled message type: {msg_type}")

    def _handle_subscription_response(self, data: Dict):
        """Handle subscription confirmation"""
        topics = data.get("topics", [])
        self.active_topics.update(topics)
        self.logger.info(f"Subscription confirmed for {len(topics)} topics")

    async def _handle_ticker(self, data: Dict):
        """
        Handle ticker update
        Emits: Ticker object
        """
        ticker_data = data.get("data", {}).get("ticker", {})

        # Parse using Ticker.from_api
        ticker = Ticker.from_api(ticker_data)

        # Store latest ticker
        self.tickers[ticker.symbol] = ticker
        self.prices[ticker.symbol] = ticker.mark_price

        # Emit typed event
        await self._emit_event(Topic.TICKER, ticker)

        price = ticker.last_price or 0.0
        self.logger.debug(
            f"Ticker: {ticker.symbol} "
            f"Last={price:.2f} "
            f"Change={ticker.price_change_percent:.2f}%"
        )

    async def _handle_trades(self, data: Dict):
        """
        Handle trade updates
        Emits: List[Trade] objects
        """
        # Parse using Trade.from_api which returns List[Trade]
        trades = Trade.from_api(data.get("data", {}))

        for trade in trades:
            # Check if this is our trade and update inventory
            if self._is_our_trade(trade):
                side_value = 1 if trade.side == Side.BUY else -1
                self.inventory.traded(
                    trade.symbol,
                    side_value,
                    trade.size,
                    trade.price
                )
                self.logger.info(
                    f"Our trade: {trade.symbol} "
                    f"{trade.side} {trade.size} @ {trade.price}"
                )

        # Emit typed events
        await self._emit_event(Topic.TRADES, trades)

        self.logger.debug(f"Trades: {len(trades)} trades for {trades[0].symbol if trades else 'unknown'}")

    async def _handle_l2_snapshot(self, data: Dict):
        """
        Handle order book snapshot
        Emits: L2Snapshot object
        """
        # Parse using L2Snapshot.from_api
        snapshot = L2Snapshot.from_api(data.get("data", {}))

        # Update OrderBook using your OrderBook class
        if snapshot.symbol in self.order_books:
            self.order_books[snapshot.symbol].from_snapshot(snapshot)
        else:
            # Initialize if not exists
            book = OrderBook(snapshot.symbol)
            book.from_snapshot(snapshot)
            self.order_books[snapshot.symbol] = book

        # Emit typed event
        await self._emit_event(Topic.L2SNAPSHOT, snapshot)

        book = self.order_books[snapshot.symbol]
        self.logger.debug(
            f"Book Snapshot: {snapshot.symbol} "
            f"Bid={book.get_best_bid().price if book.get_best_bid() else 0:.2f} "
            f"Ask={book.get_best_ask().price if book.get_best_ask() else 0:.2f}"
        )

    async def _handle_l2_delta(self, data: Dict):
        """
        Handle order book delta
        Emits: L2Delta object
        """
        # Parse using L2Delta.from_api
        delta = L2Delta.from_api(data.get("data", {}))

        # Apply delta to OrderBook
        if delta.symbol in self.order_books:
            self.order_books[delta.symbol].apply_delta(delta)
        else:
            self.logger.warning(f"Received delta for uninitialized book: {delta.symbol}")

        # Emit typed event
        await self._emit_event(Topic.L2DELTA, delta)

        self.logger.info(
            f"Book Delta: {delta.symbol} "
            f"Bid changes={len(delta.bid_changes)} "
            f"Ask changes={len(delta.ask_changes)}"
        )

    async def _handle_candle(self, data: Dict):
        """
        Handle candle update
        Emits: Candle object
        """
        candle_data = data.get("data", {}).get("candle", {})
        symbol = data.get("topic", "").split(".")[1] if "." in data.get("topic", "") else ""
        interval = data.get("topic", "").split(".")[2] if data.get("topic", "").count(".") >= 2 else "1m"

        # Parse using Candle.from_api
        candle = Candle.from_api(symbol, interval, candle_data)

        # Emit typed event
        await self._emit_event(Topic.CANDLE, candle)

        self.logger.debug(f"Candle: {candle.symbol} {candle.interval} Close={candle.close}")

    async def _handle_account_update(self, data: Dict):
        """Handle account updates - emits typed objects"""
        account_data = data.get("data", {})
        update_type = account_data.get("type")
        if (
            account_data.get('iso') and not account_data.get('isoPubkey')
            and (self.account_snapshot is None or self.account_snapshot.kind != 'IsoAccount')
        ):
            self.logger.warning("Ignoring ISO account update without isoPubkey")
            return
        match update_type:
            case "accountSnapshot":
                await self._handle_account_snapshot(
                    account_data, data.get('topic', '').removeprefix('account.') or None,
                )
            case "orderUpdate":
                await self._handle_order_update(account_data)
            case "marginUpdate":
                await self._handle_margin_update(
                    account_data, self.iso_accounts.get(data.get('topic', '').removeprefix('account.')),
                )
            case "positionUpdate":
                await self._handle_position_update(account_data)
            case "fill":
                await self._handle_fill(account_data)
            case "leverageUpdate":
                await self._handle_leverage_update(account_data)

    async def _handle_account_snapshot(self, data: Dict, pubkey: Optional[str] = None):
        """
        Handle account snapshot
        Emits: AccountSnapshot object
        """
        # Parse using AccountSnapshot.from_api
        snapshot = AccountSnapshot.from_api(data)
        if (
            snapshot.kind == 'IsoAccount'
            and pubkey is not None
            and self.account_snapshot is not None
            and self.account_snapshot.kind != 'IsoAccount'
            and (pubkey in self.iso_accounts or snapshot.parent == self._account_pubkey)
        ):
            self._replace_iso_account(
                pubkey, snapshot.positions[0].symbol if snapshot.positions else '', snapshot,
            )
            await self._emit_event(Topic.ACCOUNT, snapshot)
            return

        # Store state
        self.account_snapshot = snapshot
        self.margin = snapshot.margin
        if pubkey is not None:
            self._account_pubkey = pubkey

        self._replace_inventory_positions(self.inventory, snapshot.positions)

        # Replace maps in place so references held by consumers stay current.
        self.open_orders.clear()
        for order in snapshot.open_orders:
            self.open_orders[order.order_id] = order

        self.leverage_settings.clear()
        for lev in snapshot.leverage_settings:
            self.leverage_settings[lev.symbol] = lev

        # A parent snapshot is authoritative for the complete set of ISO lanes.
        pubkeys = {pool.pubkey for pool in snapshot.iso_accounts}
        for pubkey in list(self.iso_accounts):
            if pubkey not in pubkeys:
                pool = self.iso_accounts.pop(pubkey)
                self._replace_inventory_positions(pool.inventory, [])
                pool.open_orders.clear()
                pool.pending_on_fill.clear()
        for pool_snapshot in snapshot.iso_accounts:
            self._replace_iso_account(pool_snapshot.pubkey, pool_snapshot.symbol, pool_snapshot)

        # Emit typed event
        await self._emit_event(Topic.ACCOUNT, snapshot)

        self.logger.info(
            f"Account Snapshot: "
            f"Margin={snapshot.margin.total_margin:.2f} "
            f"Positions={len(snapshot.positions)} "
            f"Orders={len(snapshot.open_orders)}"
        )

    @staticmethod
    def _replace_inventory_positions(inventory: Inventory, positions: List[Position]):
        # A replacement snapshot is authoritative for derivative exposure.
        # Keep cash and aggregate trading metrics owned by the shared inventory.
        symbols = {pos.symbol for pos in positions}
        for symbol in list(inventory.positions):
            if symbol not in symbols and symbol != inventory.stable:
                position = inventory.positions.pop(symbol)
                # Callers may retain a Position reference across reconnects.
                position.quantity = position.vwap = position.fair_price = 0.0
                position.realized_pnl = position.unrealized_pnl = 0.0
                position.margin = position.mm = position.mmr = position.liquidation_price = 0.0

        # Update retained Position objects in place.
        for pos in positions:
            position = inventory.position_for(pos.symbol)
            position.quantity = pos.size
            position.vwap = pos.price
            position.fair_price = pos.fair_price
            position.realized_pnl = pos.realized_pnl
            position.unrealized_pnl = pos.unrealized_pnl
            position.mm = pos.maintenance_margin
            position.mmr = pos.lambda_
            position.margin = pos.risk_allocation
            position.liquidation_price = pos.liquidation_price

    def _replace_iso_account(self, pubkey: str, symbol: str, snapshot: Union[AccountSnapshot, IsoAccountSnapshot]):
        pool = self.iso_accounts.get(pubkey)
        if pool is None:
            pool = IsoAccountState(pubkey, symbol)
            self.iso_accounts[pubkey] = pool
        elif symbol:
            pool.symbol = symbol
        pool.margin = snapshot.margin
        self._replace_inventory_positions(pool.inventory, snapshot.positions)
        pool.open_orders.clear()
        for order in snapshot.open_orders:
            pool.open_orders[order.order_id] = order
        pool.pending_on_fill[:] = snapshot.pending_on_fill

    def _iso_account_for_update(self, data: Dict) -> Optional[IsoAccountState]:
        pubkey = data.get('isoPubkey')
        if pubkey is None or (
            self.account_snapshot is not None
            and self.account_snapshot.kind == 'IsoAccount'
            and pubkey == self._account_pubkey
        ):
            return None
        pool = self.iso_accounts.get(pubkey)
        if pool is None:
            pool = IsoAccountState(pubkey, data.get('symbol', data.get('sym', '')))
            self.iso_accounts[pubkey] = pool
        return pool

    async def _handle_margin_update(self, data: Dict, pool: Optional[IsoAccountState] = None):
        """
        Handle margin update
        Emits: MarginUpdate object
        """
        # Parse using MarginUpdate.from_api
        margin_update = MarginUpdate.from_api(data)

        # Update margin (convert MarginUpdate to Margin for storage)
        if pool is None:
            self.margin = Margin.from_api(data)
        else:
            pool.margin = Margin.from_api(data)

        # Emit typed event
        await self._emit_event(Topic.MARGIN, margin_update)

        self.logger.debug(
            f"Margin: Total={margin_update.total_margin:.2f} "
            f"Available={margin_update.available_margin:.2f} "
            f"Transferable={margin_update.transferable_balance:.2f}"
        )

    async def _handle_position_update(self, data: Dict):
        """
        Handle position update
        Emits: PositionUpdate object
        """
        # Parse using PositionUpdate.from_api
        pos = PositionUpdate.from_api(data)

        pool = self._iso_account_for_update(data)
        position = (pool.inventory if pool is not None else self.inventory).position_for(pos.symbol)
        position.quantity = pos.size
        position.vwap = pos.price
        position.fair_price = pos.fair_price
        position.realized_pnl = pos.realized_pnl
        position.unrealized_pnl = pos.unrealized_pnl
        position.mm = pos.maintenance_margin
        position.mmr = pos.lambda_
        position.margin = pos.risk_allocation
        position.liquidation_price = pos.liquidation_price

        # Emit typed event
        await self._emit_event(Topic.POSITION, pos)

    async def _handle_order_update(self, data: Dict):
        """
        Handle order status update
        Emits: OpenOrder object for placed, order_id for cancelled
        """
        state = OrderState.from_api(data)
        pool = self._iso_account_for_update(data)
        orders = pool.open_orders if pool is not None else self.open_orders
        if state.status.is_terminal():
            orders.pop(state.order_id, None)
        else:
            orders[state.order_id] = state

        await self._emit_event(Topic.ORDER, state)


    async def _handle_fill(self, data: Dict):
        """
        Handle fill (trade execution)
        Emits: Fill object
        """
        # Parse using Fill.from_api
        fill = Fill.from_api(data)
        pool = self._iso_account_for_update(data)
        inventory = pool.inventory if pool is not None else self.inventory
        orders = pool.open_orders if pool is not None else self.open_orders

        # Update inventory using your Inventory class
        side_value = 1 if fill.side == Side.BUY else -1
        inventory.traded(fill.symbol, side_value, fill.size, fill.price)

        # Update open orders
        if fill.order_id in orders:
            order = orders[fill.order_id]
            order.size -= fill.size
            order.size_done = order.size_done + fill.size

            if order.size <= 0:
                del orders[fill.order_id]

        # Emit typed event
        await self._emit_event(Topic.FILL, fill)

        self.logger.info(
            f"Fill: {fill.symbol} "
            f"{fill.side} {fill.size} @ {fill.price} "
            f"Maker={fill.is_maker}"
        )

    async def _handle_leverage_update(self, data: Dict):
        """
        Handle leverage update
        Emits: List[LeverageSetting] objects
        """
        leverage_list = data.get("leverage", [])

        # Parse leverage settings
        leverage_settings = [LeverageSetting.from_api(lev) for lev in leverage_list]

        # Update tracking
        for lev in leverage_settings:
            self.leverage_settings[lev.symbol] = lev

        # Emit typed event
        await self._emit_event(Topic.LEVERAGE, leverage_settings)
        self.logger.debug(f"Leverage updated for {len(leverage_settings)} symbols")

    async def _handle_post_response(self, data: Dict):
        """Handle response to order placement/cancellation"""
        request_id = data.get("id")
        response_data = data.get("data", {})
        payload = response_data.get("payload", {})
        status = payload.get("status")

        # Check if this is a pending request
        future = self.pending_requests.pop(request_id, None)

        if status != "ok":
            self.logger.error(f"Order request failed: {response_data}")
            if future and not future.done():
                # Set exception on future
                future.set_exception(RuntimeError(f"Order request failed: {response_data}"))
            await self._emit_event(Topic.ERROR, response_data)
        else:
            # Parse order responses
            self.logger.debug(f"Received response: {data}")
            order_responses = OrderResponse.from_api(data)

            # Resolve the future if it exists
            if future and not future.done():
                future.set_result(order_responses)

    async def _handle_error_response(self, data: Dict):
        """
        Handle WS protocol / validation errors that are not wrapped as `type=post`.
        These should fail any in-flight request immediately instead of timing out.
        """
        error_data = data.get("error", {})
        message = error_data.get("message", "websocket error")
        self.logger.error(f"WebSocket request error: {message}")

        if self.pending_requests:
            pending = list(self.pending_requests.items())
            self.pending_requests.clear()
            for _request_id, future in pending:
                if not future.done():
                    future.set_exception(RuntimeError(message))

        await self._emit_event(Topic.ERROR, error_data)

    async def _emit_event(self, event_type: Topic, event_data: Any):
        """Emit an event to registered handlers"""
        if event_type in self.handlers:
            for handler in self.handlers[event_type]:
                try:
                    if asyncio.iscoroutinefunction(handler):
                        await handler(event_data)
                    else:
                        handler(event_data)
                except Exception as e:
                    self.logger.error(
                        f"Handler error for {event_type}: {e}",
                        exc_info=True
                    )

    def _is_our_trade(self, trade: Trade) -> bool:
        """Check if a trade belongs to our account"""
        if not self.signer:
            return False
        return (
                trade.maker == self.signer.public_key or
                trade.taker == self.signer.public_key
        )

    @staticmethod
    def _check_responses(
        actions: List[Union[LimitOrder|MarketOrder|CancelAll|CancelOrder|OraclePrice]],
        responses: List[OrderResponse]
    ):
        """
        Check if any of the responses have oid's that don't match up
        """
        oids = set([x.order_id() for x in actions])
        for i, response in enumerate(responses):
            oid = response.order_id

            action = actions[i]
            action_oid = action.order_id()

            if action_oid and oid not in oids:
                raise RuntimeError(f"Response {i}, non-matching {oid} , response: {response}, action: {action}")
