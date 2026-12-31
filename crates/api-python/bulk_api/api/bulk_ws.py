"""
Bulk Labs WebSocket Trading Client
Comprehensive WebSocket interface for market data and trading operations
"""

import asyncio
import json
import logging
import time
from argparse import Action
from collections import deque
from dataclasses import replace
from typing import Dict, List, Optional, Callable, Any, Set, Union
from enum import Enum

import websockets
from websockets.asyncio.client import ClientConnection, connect as ws_connect

from bulk_api.common import OrderStatus, Side, TimeInForce, LoggingWebSocket
from bulk_api.common.inventory import Inventory, Pnl
from bulk_api.common.signer import SignatureDomain, TransactionSigner
from bulk_api.messages import SubscriptionRequest
from bulk_api.messages.account import AccountSnapshot, Margin, \
    LeverageSetting, MarginUpdate, PositionUpdate, OrderState
from bulk_api.messages.md import Ticker, Trade, L2Snapshot, L2Delta, Candle
from bulk_api.messages.trade import ApproveBuilderCode, OrderResponse, Fill, CancelOrder, LimitOrder, CancelAll, MarketOrder, SweepAlgoOrder, TWAPAlgoOrder, OraclePrice, RevokeBuilderCode
from bulk_api.messages.trade import DEFAULT_MARKET_SLIPPAGE_BPS
from bulk_api.data import OrderBook
from bulk_api.common import Topic


class ConnectionState(Enum):
    """WebSocket connection states"""
    DISCONNECTED = 0
    CONNECTING = 1
    CONNECTED = 2
    RECONNECTING = 3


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
        # An unreadable update can leave the last known order in this map.
        self.open_orders_stale = False

        # Account state - uses your typed classes
        self.account_snapshot: Optional[AccountSnapshot] = None
        self.margin: Optional[Margin] = None
        self.leverage_settings: Dict[str, LeverageSetting] = {}

        # Request ID for post requests
        self.request_id = 0

        self.pending_requests: Dict[int, asyncio.Future] = {}
        self.default_timeout = 10.0  # seconds

        # Tasks
        self.receive_task: Optional[asyncio.Task] = None
        self._error_task: Optional[asyncio.Task] = None
        self._queued_errors = deque(maxlen=32)
        self._order_task: Optional[asyncio.Task] = None
        self._queued_orders = deque(maxlen=32)
        # One active async callback per worker. A callback can disconnect itself.
        self._active_callbacks = {}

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

        await self._retire_callbacks()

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

    def get_orders(self, symbol: Optional[str] = None) -> List[OrderState]:
        """Get open orders, optionally filtered by symbol"""
        if symbol:
            return [
                order for order in self.open_orders.values()
                if order.symbol == symbol
            ]
        else:
            return list(self.open_orders.values())

    def get_order_map(self) -> Dict[str, OrderState]:
        """Get open orders"""
        return self.open_orders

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

    async def subscribe_order_requests(self):
        """Subscribe to live order requests across all instruments, without a replay snapshot."""
        await self._subscribe([SubscriptionRequest("orderRequests", {})])

    async def submit_external_reports(self, reports, timeout=None):
        """Submit external execution/state reports signed by the configured router account."""
        if not self.signer or not self.is_connected:
            raise RuntimeError("A connected client with a router signer is required")
        self.request_id += 1
        request_id = self.request_id
        actions = [report.to_api() if hasattr(report, "to_api") else report for report in reports]
        if any(set(action) not in ({"externalFill"}, {"externalOrderState"}) for action in actions):
            raise ValueError("submit_external_reports accepts only external reports")
        tx = self.signer.sign_transaction({"actions": actions, "nonce": str(time.time_ns()),
            "account": self.signer.public_key}, self.signature_domain)
        future = asyncio.get_running_loop().create_future()
        self.pending_requests[request_id] = future
        try:
            await self.ws.send(json.dumps({"method": "post", "request": {"type": "action", "payload": tx}, "id": request_id}))
            return await asyncio.wait_for(future, timeout=self.default_timeout if timeout is None else timeout)
        finally:
            self.pending_requests.pop(request_id, None)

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

        # Even a fire-and-forget post can receive a refusal. Never reuse an order's ID.
        self.request_id += 1
        # Build WebSocket request
        request = {
            "method": "post",
            "request": {
                "type": "action",
                "payload": tx
            },
            "id": self.request_id
        }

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
        actions: List[Union[LimitOrder|MarketOrder|SweepAlgoOrder|TWAPAlgoOrder|CancelAll|CancelOrder|ApproveBuilderCode|RevokeBuilderCode]],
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
            raise
        except Exception as e:
            self.logger.error(f"Order placement error: {e}")
            raise
        finally:
            self.pending_requests.pop(request_id, None)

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

    async def _retire_callbacks(self):
        """End this connection's callbacks before a replacement snapshot can arrive."""
        self.open_orders_stale = True
        tasks = (self._order_task, self._error_task)
        self._order_task = self._error_task = None
        self._queued_orders.clear()
        self._queued_errors.clear()
        for task in tasks:
            if task and self._active_callbacks.get(task) is not asyncio.current_task():
                task.cancel()
                await asyncio.gather(task, return_exceptions=True)

    async def _reconnect(self):
        """Reconnect with exponential backoff"""
        self.state = ConnectionState.RECONNECTING
        await self._retire_callbacks()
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

            # A normal close ends iteration without raising ConnectionClosed.
            self.state = ConnectionState.DISCONNECTED
            await self._retire_callbacks()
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
            case "orderRequests":
                from bulk_api.messages.external import OrderRequest
                requests = [OrderRequest.from_api(item) for item in data["data"]["requests"]]
                await self._emit_event(Topic.ORDER_REQUESTS, requests)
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
        match update_type:
            case "accountSnapshot":
                await self._handle_account_snapshot(account_data)
            case "orderUpdate":
                await self._handle_order_update(account_data)
            case "marginUpdate":
                await self._handle_margin_update(account_data)
            case "positionUpdate":
                await self._handle_position_update(account_data)
            case "fill":
                await self._handle_fill(account_data)
            case "leverageUpdate":
                await self._handle_leverage_update(account_data)

    async def _handle_account_snapshot(self, data: Dict):
        """
        Handle account snapshot
        Emits: AccountSnapshot object
        """
        # A failed replacement must not make an older map look current.
        self.open_orders_stale = True
        try:
            if not isinstance(data.get("openOrders"), list):
                raise ValueError("Expected an openOrders array")
            snapshot = AccountSnapshot.from_api(data)
            if len({order.order_id for order in snapshot.open_orders}) != len(snapshot.open_orders):
                raise ValueError("Duplicate order in account snapshot")
        except (ValueError, KeyError, TypeError, AttributeError) as error:
            # Keep the entire last good snapshot to avoid mixing account versions.
            self.logger.error("Cannot read account snapshot: %s", error)
            await self._emit_event(Topic.ERROR, data)
            return

        # Store state
        self.account_snapshot = snapshot
        self.margin = snapshot.margin

        # A replacement snapshot is authoritative for derivative exposure.
        # Keep cash and aggregate trading metrics owned by the shared inventory.
        symbols = {pos.symbol for pos in snapshot.positions}
        for symbol in list(self.inventory.positions):
            if symbol not in symbols and symbol != self.inventory.stable:
                position = self.inventory.positions.pop(symbol)
                # Callers may retain a Position reference across reconnects.
                position.quantity = position.vwap = position.fair_price = 0.0
                position.realized_pnl = position.unrealized_pnl = 0.0
                position.margin = position.mm = position.mmr = position.liquidation_price = 0.0

        # Update retained Position objects in place.
        for pos in snapshot.positions:
            position = self.inventory.position_for(pos.symbol)
            position.quantity = pos.size
            position.vwap = pos.price
            position.fair_price = pos.fair_price
            position.realized_pnl = pos.realized_pnl
            position.unrealized_pnl = pos.unrealized_pnl
            position.mm = pos.maintenance_margin
            position.mmr = pos.lambda_
            position.margin = pos.risk_allocation
            position.liquidation_price = pos.liquidation_price

        # Replace maps in place so references held by consumers stay current.
        self.open_orders.clear()
        for order in snapshot.open_orders:
            self.open_orders[order.order_id] = order
        self.open_orders_stale = False

        self.leverage_settings.clear()
        for lev in snapshot.leverage_settings:
            self.leverage_settings[lev.symbol] = lev

        # Emit typed event
        await self._emit_event(Topic.ACCOUNT, snapshot)

        self.logger.info(
            f"Account Snapshot: "
            f"Margin={snapshot.margin.total_margin:.2f} "
            f"Positions={len(snapshot.positions)} "
            f"Orders={len(snapshot.open_orders)}"
        )

    async def _handle_margin_update(self, data: Dict):
        """
        Handle margin update
        Emits: MarginUpdate object
        """
        # Parse using MarginUpdate.from_api
        margin_update = MarginUpdate.from_api(data)

        # Update margin (convert MarginUpdate to Margin for storage)
        self.margin = Margin.from_api(data)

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

        position = self.inventory.position_for(pos.symbol)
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
        try:
            state = OrderState.from_api(data)
        except (ValueError, KeyError, TypeError, AttributeError) as error:
            # Keep the last known state even when an error handler falls behind.
            self.open_orders_stale = True
            self.logger.error(f"Cannot read an order update ({error}): {data}")
            await self._emit_event(Topic.ERROR, data)
            return
        if state.status.is_terminal():
            self.open_orders.pop(state.order_id, None)
        else:
            self.open_orders[state.order_id] = state

        await self._emit_event(Topic.ORDER, state)


    async def _handle_fill(self, data: Dict):
        """
        Handle fill (trade execution)
        Emits: Fill object
        """
        # Parse using Fill.from_api
        fill = Fill.from_api(data)

        # Update inventory using your Inventory class
        side_value = 1 if fill.side == Side.BUY else -1
        self.inventory.traded(fill.symbol, side_value, fill.size, fill.price)

        # Update open orders
        if fill.order_id in self.open_orders:
            order = self.open_orders[fill.order_id]
            order.size -= fill.size
            order.size_done = order.size_done + fill.size

            if order.size <= 0:
                del self.open_orders[fill.order_id]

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
        future = self.pending_requests.pop(request_id, None)
        response_data = data.get("data")
        try:
            status = response_data["payload"]["status"]
            if status == "ok":
                # A fire-and-forget oracle post may acknowledge without order events.
                if future is None and response_data["payload"]["response"]["data"]["statuses"] == []:
                    return
                results = OrderResponse.from_api(data)
                if future and not future.done():
                    future.set_result(results)
                elif any(result.is_error() for result in results):
                    # An oracle post has no waiting caller. Keep the ID with its refusal.
                    self.logger.error("Post %s was refused: %s", request_id, response_data)
                    await self._emit_event(Topic.ERROR, data)
                return
            if status != "error":
                raise ValueError(f"Unknown action result {status!r}")
            message = f"Order request failed: {response_data}"
        except (KeyError, TypeError, ValueError, AttributeError) as error:
            message = (
                f"Cannot read the answer to request {request_id} ({error}). "
                "Its orders may have been executed: check open orders and fills before "
                f"sending them again. Answer: {response_data}"
            )

        if future and not future.done():
            future.set_exception(RuntimeError(message))
        self.logger.error(message)
        await self._emit_event(Topic.ERROR, response_data)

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

    async def _drain_errors(self):
        while self._queued_errors:
            await self._call_handlers(Topic.ERROR, self._queued_errors.popleft())

    async def _drain_orders(self):
        while self._queued_orders:
            await self._call_handlers(Topic.ORDER, self._queued_orders.popleft())

    async def _emit_event(self, event_type: Topic, event_data: Any):
        """Keep the reader free when order or error handlers await a post reply."""
        if event_type not in (Topic.ORDER, Topic.ERROR):
            await self._call_handlers(event_type, event_data)
            return
        worker = self._order_task if event_type == Topic.ORDER else self._error_task
        # A listener can be removed while earlier events are still queued.
        if (worker is None or worker.done()) and not any(
            asyncio.iscoroutinefunction(h) for h in self.handlers.get(event_type, ())
        ):
            await self._call_handlers(event_type, event_data)
        elif event_type == Topic.ORDER:
            # The cache already contains this update. Waiting here can deadlock
            # a callback that needs the reader to process its own post reply.
            if len(self._queued_orders) == self._queued_orders.maxlen:
                self.open_orders_stale = True
                self.logger.error("Missed order callback for %s. Refresh orders and fills.", event_data.order_id)
                await self._emit_event(Topic.ERROR, {
                    "type": "orderCallbackOverflow", "oid": event_data.order_id,
                    "status": event_data.status.name,
                })
                return
            # A later fill can mutate the cached state before the callback runs.
            self._queued_orders.append(replace(event_data))
            if self._order_task is None or self._order_task.done():
                self._order_task = asyncio.create_task(self._drain_orders())
        else:
            if len(self._queued_errors) == self._queued_errors.maxlen:
                self.logger.warning("Slow error handler: discarding oldest error notification")
            self._queued_errors.append(event_data)
            if self._error_task is None or self._error_task.done():
                self._error_task = asyncio.create_task(self._drain_errors())

    async def _call_handlers(self, event_type: Topic, event_data: Any):
        if event_type in self.handlers:
            for handler in tuple(self.handlers[event_type]):
                try:
                    if not asyncio.iscoroutinefunction(handler):
                        handler(event_data)
                        continue
                    if event_type not in (Topic.ORDER, Topic.ERROR):
                        await handler(event_data)
                        continue

                    # A cancelled callback is a result. Cancelling the worker
                    # cancels gather itself and propagates through this method.
                    worker = asyncio.current_task()
                    callback = asyncio.create_task(handler(event_data))
                    self._active_callbacks[worker] = callback
                    try:
                        result, = await asyncio.gather(callback, return_exceptions=True)
                    finally:
                        self._active_callbacks.pop(worker, None)
                    if worker not in (self._order_task, self._error_task):
                        return
                    if isinstance(result, asyncio.CancelledError):
                        self.logger.warning("Callback cancelled for %s", event_type)
                    elif isinstance(result, Exception):
                        raise result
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
        actions: List[Union[LimitOrder|MarketOrder|SweepAlgoOrder|TWAPAlgoOrder|CancelAll|CancelOrder|OraclePrice]],
        responses: List[OrderResponse]
    ):
        """
        Check if any of the responses have oid's that don't match up
        """
        # One action may produce several events. A position in the reply is
        # not an index into the submitted actions.
        oids = {x.order_id() for x in actions}
        for i, response in enumerate(responses):
            oid = response.order_id

            # ID-less actions may also cancel orders from earlier transactions.
            if (None in oids and not response.status.is_placed()
                    and response.status != OrderStatus.CANCELLED_INSUFFICIENT_BUDGET):
                continue
            if oid is None and response.is_error():
                continue
            if not oid or oid not in oids:
                raise RuntimeError(f"Response {i}, non-matching {oid}, response: {response}")
