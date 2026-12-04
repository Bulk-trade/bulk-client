"""Live two-account faucet, ALO quote, and IOC execution test.

No existing BBO is required: quotes use the oracle/mark price, or an explicit
BULK_MAKER_TAKER_PRICE. Use a quiet local market so other traders do not consume
our quotes or supply better prices. Both accounts should finish flat.

Run from the repository root:
    BULK_RUN_LIVE_TESTS=1 PYTHONPATH=crates/api-python \
        python -m pytest -s crates/api-python/tests/test_faucet_maker_taker.py

Defaults: localhost HTTP :12000/api/v1, WebSocket :12001, DEVNET, BTC-USD,
0.001 size, and a 50 bps half-spread. Override with BULK_HTTP_URL, BULK_WS_URL,
BULK_SIGNATURE_DOMAIN, BULK_MAKER_TAKER_SYMBOL, BULK_MAKER_TAKER_SIZE,
BULK_MAKER_TAKER_PRICE, BULK_MAKER_TAKER_HALF_SPREAD_BPS, and
BULK_MAKER_TAKER_TICK_SIZE (default 0.1). No keys are saved or printed.
"""

import asyncio
import math
import os
import sys
import unittest
from decimal import Decimal, ROUND_CEILING, ROUND_FLOOR

from bulk_api.messages.trade import LimitOrder
from bulk_api.api import BulkHttpClient, BulkWebSocketClient
from bulk_api.common import OrderStatus, Side, SignatureDomain, TimeInForce, Topic, TransactionSigner


async def wait_until(predicate, description, timeout):
    """Wait for an observable WebSocket state rather than a fixed delay."""
    deadline = asyncio.get_running_loop().time() + timeout
    while not predicate():
        if asyncio.get_running_loop().time() >= deadline:
            raise TimeoutError(description)
        await asyncio.sleep(0.05)


def quote_prices(reference, half_spread_bps, tick_size):
    """Round passive prices outward to the market's tick size."""
    assert math.isfinite(reference) and reference > 0, "invalid reference price"
    assert 0 < half_spread_bps < 10_000, "half-spread must be between 0 and 10000 bps"
    assert math.isfinite(tick_size) and tick_size > 0, "invalid tick size"
    ref = Decimal(str(reference))
    spread = Decimal(str(half_spread_bps)) / 10_000
    tick = Decimal(str(tick_size))
    bid = ((ref * (1 - spread) / tick).to_integral_value(rounding=ROUND_FLOOR)) * tick
    ask = ((ref * (1 + spread) / tick).to_integral_value(rounding=ROUND_CEILING)) * tick
    assert 0 < bid < ask, "quotes must be positive and separated"
    return float(bid), float(ask)


async def run_faucet_maker_taker():
    """Fund two accounts, rest both sides, and verify paired maker/taker fills."""
    symbol = os.getenv("BULK_MAKER_TAKER_SYMBOL", "BTC-USD")
    size = float(os.getenv("BULK_MAKER_TAKER_SIZE", "0.001"))
    timeout = float(os.getenv("BULK_TEST_TIMEOUT", "15"))
    assert math.isfinite(size) and size > 0
    domain = SignatureDomain[os.getenv("BULK_SIGNATURE_DOMAIN", "DEVNET").upper()]
    url = os.getenv("BULK_WS_URL", "ws://localhost:12001/")
    http_url = os.getenv("BULK_HTTP_URL", "http://localhost:12000/api/v1")
    signers = [TransactionSigner.generate_account() for _ in range(2)]
    http = [BulkHttpClient(base_url=http_url, private_key=s.private_key,
                           signature_domain=domain) for s in signers]
    # A successful deposit is required for each independent account.
    for account in http:
        response = await asyncio.to_thread(account.request_faucet)
        statuses = response.get("response", {}).get("data", {}).get("statuses", [])
        assert any("deposit" in status for status in statuses), (
            f"faucet drip failed before order placement: {response}; "
            "check that the node and client use SDK V12 signing rules"
        )

    override = os.getenv("BULK_MAKER_TAKER_PRICE")
    if override:
        reference = float(override)
    else:
        ticker = await asyncio.to_thread(http[0].get_ticker, symbol)
        reference = next((float(ticker[field]) for field in ("oraclePrice", "markPrice", "lastPrice")
                          if ticker.get(field) is not None and math.isfinite(float(ticker[field]))
                          and float(ticker[field]) > 0), None)
        assert reference is not None, f"no valid reference price; set BULK_MAKER_TAKER_PRICE: {ticker}"
    bid, ask = quote_prices(reference,
                            float(os.getenv("BULK_MAKER_TAKER_HALF_SPREAD_BPS", "50")),
                            float(os.getenv("BULK_MAKER_TAKER_TICK_SIZE", "0.1")))
    fills = [[], []]
    clients = [BulkWebSocketClient(url=url, symbols=[symbol], signer=signer,
                                   signature_domain=domain, handlers={Topic.FILL: received.append})
               for signer, received in zip(signers, fills)]
    maker, taker = clients
    try:
        for client in clients:
            assert await client.connect(), f"failed to connect to {url}"
        await wait_until(lambda: all(c.account_snapshot is not None for c in clients),
                         "both funded accounts must receive snapshots", timeout)
        for client in clients:
            assert client.margin and client.margin.total_margin > 0, "faucet balance not observed"

        quotes = []
        for side, price in [(Side.BUY, bid), (Side.SELL, ask)]:
            response = await maker.place_limit_order(symbol, side, price, size,
                                                     time_in_force=TimeInForce.ALO, timeout=timeout)
            assert response.status == OrderStatus.RESTING, f"ALO quote did not rest: {response}"
            assert response.order_id, response
            quotes.append(response.order_id)
        await wait_until(lambda: all(oid in maker.get_order_map() for oid in quotes),
                         "maker bid and ask must both rest before taking", timeout)

        # Bounded IOC limits take the posted prices, without leaving taker orders.
        for maker_id, maker_side, price in [(quotes[1], Side.SELL, ask), (quotes[0], Side.BUY, bid)]:
            taker_side = Side.BUY if maker_side == Side.SELL else Side.SELL
            taker_order = LimitOrder(symbol, taker_side, price, size, time_in_force=TimeInForce.IOC)
            response = (await taker.place_orders([taker_order], timeout=timeout))[0]
            taker_id = taker_order.order_id()
            assert response.status == OrderStatus.FILLED, f"IOC did not fully fill: {response}"
            assert response.order_id, response
            def matched():
                return all(math.isclose(sum(f.size for f in events
                                            if f.order_id == oid and f.symbol == symbol
                                            and f.is_maker == is_maker and f.side == side
                                            and math.isclose(f.price, price, abs_tol=1e-8)),
                                        size, rel_tol=1e-8, abs_tol=1e-10)
                           for events, oid, is_maker, side in
                           [(fills[0], maker_id, True, maker_side),
                            (fills[1], taker_id, False, taker_side)])
            try:
                await wait_until(matched, "both accounts must receive matching full-size fills", timeout)
            except TimeoutError as error:
                raise AssertionError(f"expected maker={maker_id}, taker={taker_id}, price={price}, size={size}; received={fills}") from error
        await wait_until(lambda: all(oid not in maker.get_order_map() for oid in quotes),
                         "filled maker orders must leave the open-order map", timeout)
        print(f"PASS {symbol}: two faucet deposits; ALO bid={bid}, ask={ask}; "
              f"both sides taken for {size}, with maker and taker fills verified")
    finally:
        failed = sys.exc_info()[0] is not None
        # Cancel only these fresh test accounts' orders; always disconnect both.
        results = await asyncio.gather(*(c.cancel_all([symbol], timeout=timeout)
                                         for c in clients if c.is_connected), return_exceptions=True)
        disconnected = await asyncio.gather(
            *(c.disconnect() for c in clients if c.is_connected), return_exceptions=True)
        errors = [r for r in results if isinstance(r, BaseException) or r.is_error()]
        errors.extend(r for r in disconnected if isinstance(r, BaseException))
        if errors:
            if failed:
                print(f"Cleanup also failed: {errors}")
            else:
                raise AssertionError(f"Cleanup failed: {errors}")


def test_faucet_maker_taker():
    if os.getenv("BULK_RUN_LIVE_TESTS") != "1":
        raise unittest.SkipTest("set BULK_RUN_LIVE_TESTS=1 to run live exchange tests")
    asyncio.run(run_faucet_maker_taker())
