"""Regression cases for order requests, callbacks and concurrent price updates."""
import asyncio
import json
import logging
import unittest
from contextlib import asynccontextmanager
from unittest.mock import patch

import base58
from websockets.asyncio.server import serve

from bulk_api.api.bulk_http import BulkHttpClient
from bulk_api.api.bulk_ws import BulkWebSocketClient
from bulk_api.common import OrderStatus, Side, SignatureDomain, Topic, TransactionSigner
from bulk_api.messages.trade import CancelAll, LimitOrder, OraclePrice, OrderResponse


def order():
    return LimitOrder("BTC-USD", Side.BUY, 100.0, 1.0)


def payload(rows):
    return {"status": "ok", "response": {"type": "order", "data": {"statuses": rows}}}


FILL = {"filled": {"totalSz": 1.0, "avgPx": 100.0, "oid": "order-one"}}
REFUSAL = {"transactionRejected": {"reason": "expired"}}


@asynccontextmanager
async def connected(errors, topic=Topic.ERROR):
    """Use a real WebSocket and allow the test to order the exchange's replies."""
    async def accept(socket):
        ready.set_result(socket)
        await socket.wait_closed()

    ready = asyncio.get_running_loop().create_future()
    async with serve(accept, "127.0.0.1", 0) as server:
        client = BulkWebSocketClient(
            url=f"ws://127.0.0.1:{server.sockets[0].getsockname()[1]}",
            symbols=[], handlers={topic: errors},
            signer=TransactionSigner(base58.b58encode(bytes([7] * 32)).decode()),
            signature_domain=SignatureDomain.DEVNET)
        if not await client.connect():
            raise RuntimeError("local WebSocket connection failed")
        try:
            yield client, await asyncio.wait_for(ready, 2)
        finally:
            await client.disconnect()


async def next_post(socket):
    while True:
        request = json.loads(await asyncio.wait_for(socket.recv(), 2))
        if request["method"] == "post":
            return request["id"]


async def answer(socket, request_id, data):
    await socket.send(json.dumps({"type": "post", "id": request_id, "data": data}))


def action(*rows):
    return {"type": "action", "payload": payload(list(rows))}


class OrderReplyHandling(unittest.IsolatedAsyncioTestCase):
    def test_http_results_keep_fills_and_refusals(self):
        partial = {"cancelledInsufficientBudget": {"oid": "two", "filled_size": 0.4, "vwap": 99.0}}
        results = OrderResponse.from_api(payload([FILL, {"cancelledIoc": {"oid": "one"}}, partial]))
        self.assertEqual([r.status for r in results], [
            OrderStatus.FILLED, OrderStatus.CANCELLED_IOC, OrderStatus.CANCELLED_INSUFFICIENT_BUDGET])
        self.assertEqual(results[2].meta["filled_size"], 0.4)
        self.assertEqual(results[2].meta["vwap"], 99.0)
        self.assertEqual(OrderResponse.from_api(payload([REFUSAL]))[0].message, "expired")

    def test_refusal_status_helpers(self):
        for row in (REFUSAL, {"error": {"message": "refused"}}):
            [response] = OrderResponse.from_api({"data": action(row)})
            self.assertTrue(response.is_error())
            self.assertTrue(response.status.is_terminal())
            self.assertFalse(response.status.is_cancelled())
            self.assertFalse(response.status.is_placed())

    async def test_unreadable_responses_settle_the_right_request(self):
        errors = []
        async with connected(errors.append) as (client, socket):
            malformed = [None, {"payload": None}, {"payload": {"status": "ok", "response": []}},
                         {"payload": {"status": "ok", "response": {"data": {}}}},
                         {"payload": payload({})}, action(FILL, None), action({}), action(),
                         action({"resting": {}}), action({"placed": {"oid": ""}}),
                         action({"filled": {}, "resting": {}})]
            for data in malformed:
                with self.subTest(data=data):
                    errors.clear()
                    task = asyncio.create_task(client.place_orders([order()], timeout=1))
                    await answer(socket, await next_post(socket), data)
                    with self.assertRaisesRegex(RuntimeError, "may have been executed"):
                        await task
                    self.assertEqual(errors, [data])
                    self.assertFalse(client.pending_requests)

    async def test_error_handler_can_cancel_on_the_same_socket(self):
        await self.cancel_from_callback(Topic.ERROR, "notYetKnown")

    async def test_order_handler_can_cancel_on_the_same_socket(self):
        await self.cancel_from_callback(Topic.ORDER, "expired")

    async def cancel_from_callback(self, topic, status):
        result = asyncio.get_running_loop().create_future()

        async def cancel(_):
            result.set_result(await client.cancel_all(["BTC-USD"], timeout=2))

        async with connected(cancel, topic) as (client, socket):
            task = asyncio.create_task(client.place_orders([order()], timeout=1))
            first = await next_post(socket)
            await socket.send(json.dumps({"type": "account", "data": {
                "type": "orderUpdate", "status": status, "oid": "one",
                "sym": "BTC-USD", "ot": "limit", "tif": "gtc", "ts": 7,
                "px": 100.0, "sz": 1.0, "origSz": 1.0, "fillSz": 0.0, "vwap": 0.0,
                "mk": True, "r": False}}))
            second = await next_post(socket)
            await answer(socket, first, action(FILL))
            await answer(socket, second, action({"cancelled": {"oid": "two"}}))
            self.assertEqual((await task)[0].status, OrderStatus.FILLED)
            self.assertEqual((await asyncio.wait_for(result, 2)).status, OrderStatus.CANCELLED)

    async def test_order_burst_does_not_hide_fill_or_cancel(self):
        cancelled = asyncio.get_running_loop().create_future()
        delivered, errors = [], []

        async def handler(event):
            delivered.append(event.order_id)
            if len(delivered) == 1:
                cancelled.set_result(await client.cancel_all(["BTC-USD"], timeout=2))

        async with connected(handler, Topic.ORDER) as (client, socket):
            client.on(Topic.ERROR, errors.append)
            task = asyncio.create_task(client.place_orders([order()], timeout=1))
            first = await next_post(socket)

            async def update(i):
                await socket.send(json.dumps({"type": "account", "data": {
                    "type": "orderUpdate", "status": "working", "oid": str(i),
                    "sym": "BTC-USD", "ot": "limit", "tif": "gtc", "ts": 7,
                    "px": 100.0, "sz": 1.0, "origSz": 1.0, "fillSz": 0.0, "vwap": 0.0,
                    "mk": True, "r": False}}))

            await update(0)
            second = await next_post(socket)
            for i in range(1, 34):
                await update(i)
            await answer(socket, first, action(FILL))
            await answer(socket, second, action({"cancelled": {"oid": "two"}}))
            self.assertEqual((await task)[0].status, OrderStatus.FILLED)
            self.assertEqual((await asyncio.wait_for(cancelled, 2)).status, OrderStatus.CANCELLED)
            self.assertEqual(delivered, [str(i) for i in range(33)])
            self.assertEqual([e["oid"] for e in errors], ["33"])
            self.assertEqual(errors[0]["type"], "orderCallbackOverflow")
            self.assertTrue(client.open_orders_stale)
            self.assertEqual(len(client.get_orders()), 34)

    async def test_oracle_refusal_does_not_consume_order_result(self):
        errors = []
        async with connected(errors.append) as (client, socket):
            task = asyncio.create_task(client.place_orders([order()], timeout=2))
            first = await next_post(socket)
            await client.update_oracle([OraclePrice(123, "BTC-USD", 100.0)], nonce=123)
            second = await next_post(socket)
            await answer(socket, second, action(REFUSAL))
            await answer(socket, first, action(FILL))
            self.assertEqual((await task)[0].status, OrderStatus.FILLED)
            self.assertNotEqual(first, second)
            self.assertEqual(errors, [{"type": "post", "id": second, "data": action(REFUSAL)}])

    async def test_unknown_order_stays_flagged_until_a_valid_snapshot(self):
        started = asyncio.Event()
        waiting = asyncio.Event()

        async def hold(_):
            started.set()
            await waiting.wait()

        async with connected(hold) as (client, socket):
            update = {"type": "orderUpdate", "status": "notYetKnown", "oid": "one",
                      "sym": "BTC-USD", "ot": "limit", "tif": "gtc", "ts": 7,
                      "px": 100.0, "sz": 1.0, "origSz": 1.0, "fillSz": 0.0, "vwap": 0.0,
                      "mk": True, "r": False}
            await client._handle_order_update({**update, "status": "working"})
            await client._handle_order_update(update)
            await asyncio.wait_for(started.wait(), 1)
            for i in range(34):
                await client._handle_order_update({**update, "oid": str(i)})
            self.assertIn("one", client.get_order_map())
            self.assertTrue(getattr(client, "open_orders_stale", False))
            await client._handle_account_snapshot({"positions": [], "openOrders": [], "leverageSettings": []})
            self.assertFalse(client.open_orders_stale)
            self.assertFalse(client.get_orders())
            waiting.set()

    async def test_debug_does_not_excuse_missing_ids_on_success(self):
        async with connected(lambda _: None) as (client, socket):
            with self.assertLogs("bulk_api.api.bulk_ws", logging.DEBUG):
                for body in ({}, {"oid": ""}, {"oid": "wrong"}):
                    with self.subTest(body=body):
                        task = asyncio.create_task(client.place_orders([order()], timeout=2))
                        await answer(socket, await next_post(socket), action({"resting": body}))
                        with self.assertRaises(RuntimeError):
                            await task

    def test_empty_http_order_reply_is_not_success(self):
        client = BulkHttpClient(private_key=base58.b58encode(bytes([7] * 32)).decode(),
                                signature_domain=SignatureDomain.DEVNET)
        with patch("bulk_api.api.bulk_http.requests.post") as post:
            post.return_value.json.return_value = payload([])
            reply = client.place_orders([order()])
            with self.assertRaisesRegex(ValueError, "may have been executed"):
                OrderResponse.from_api(reply)

    async def test_cancel_refusals_keep_the_message(self):
        async with connected(lambda _: None) as (client, socket):
            for name in ("cancelAllRejected", "cancelOneRejected"):
                task = asyncio.create_task(client.cancel_all(["BTC-USD"], timeout=2))
                await answer(socket, await next_post(socket), action({name: {"reason": "denied"}}))
                result = await task
                self.assertTrue(result.is_error())
                self.assertEqual(result.message, "denied")

    async def test_debug_checks_placement_in_mixed_batch(self):
        async with connected(lambda _: None) as (client, socket):
            with self.assertLogs("bulk_api.api.bulk_ws", logging.DEBUG):
                for valid in (False, True):
                    limit = order()
                    task = asyncio.create_task(client.place_orders([limit, CancelAll(["BTC-USD"])], timeout=2))
                    request_id = await next_post(socket)
                    oid = limit.order_id() if valid else "wrong"
                    await answer(socket, request_id, action({"resting": {"oid": oid}},
                                                            {"cancelled": {"oid": "earlier"}}))
                    if valid:
                        self.assertEqual([r.order_id for r in await task], [oid, "earlier"])
                    else:
                        with self.assertRaisesRegex(RuntimeError, "non-matching"):
                            await task

    async def test_bad_snapshot_reports_an_error_and_preserves_last_good_state(self):
        events = asyncio.Queue()
        async with connected(events.put_nowait) as (client, socket):
            client.on(Topic.ACCOUNT, events.put_nowait)

            async def snapshot(rows):
                data = {"type": "accountSnapshot", "openOrders": rows, "positions": [], "leverageSettings": []}
                await socket.send(json.dumps({"type": "account", "data": data}))
                return await asyncio.wait_for(events.get(), 1)

            row = {"oid": "one", "status": "working", "sz": 2.0, "sym": "BTC-USD"}
            bad = [{**row, "status": "notYetKnown"}]
            self.assertEqual((await snapshot(bad))["openOrders"], bad)
            self.assertTrue(client.open_orders_stale)
            self.assertIsNone(client.account_snapshot)
            previous = await snapshot([row])
            for rows in (bad, {}, [{**row, "oid": None}], [{**row, "oid": " "}]):
                self.assertEqual((await snapshot(rows))["openOrders"], rows)
                self.assertTrue(client.open_orders_stale)
                self.assertIs(client.account_snapshot, previous)
                self.assertEqual(list(client.open_orders), ["one"])
            await snapshot([])
            self.assertFalse(client.open_orders_stale)
            self.assertFalse(client.open_orders)

    async def test_queued_order_keeps_its_size_before_a_fill(self):
        updates = asyncio.Queue()
        resume = asyncio.Event()

        async def hold(state):
            await updates.put((state.order_id, state.size, state.size_done))
            await resume.wait()

        async with connected(hold, Topic.ORDER) as (client, socket):
            filled = asyncio.Event()
            client.on(Topic.FILL, lambda _: filled.set())

            async def send(data):
                await socket.send(json.dumps({"type": "account", "data": data}))

            row = {"type": "orderUpdate", "status": "working", "sz": 2.0, "sym": "BTC-USD"}
            await send({**row, "oid": "one"})
            await asyncio.wait_for(updates.get(), 1)
            await send({**row, "oid": "two"})
            await send({"type": "fill", "orderId": "two", "symbol": "BTC-USD", "isBuy": True,
                        "size": 1.0, "price": 100.0, "timestamp": 7, "maker": True})
            await asyncio.wait_for(filled.wait(), 1)
            resume.set()
            self.assertEqual(await asyncio.wait_for(updates.get(), 1), ("two", 2.0, 0.0))
            self.assertEqual(client.open_orders["two"].size, 1.0)
