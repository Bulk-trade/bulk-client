"""Every answer of the exchange ends the request that waits for it."""
import json
import logging
import unittest

import base58
from websockets.asyncio.server import serve

from bulk_api.api.bulk_ws import BulkWebSocketClient
from bulk_api.common import OrderStatus, Side, SignatureDomain, TimeInForce, Topic, TransactionSigner
from bulk_api.messages.trade import LimitOrder

OID = "EF2bxQ5pp3CDFAwRi44ExXb32sRmByByYxjwLYBfvRKQ"
# Answer rows as V12 and V13 nodes write them.
NO_FILL_IOC = {"cancelledIoc": {"oid": OID, "filledSz": 0.0}}
FILLED = {"filled": {"totalSz": 1.0, "avgPx": 100.0, "oid": OID}}
RESTING = {"resting": {"oid": OID}}
NO_BUDGET = {"cancelledInsufficientBudget": {"oid": OID, "filled_size": 0.4, "vwap": 100.0}}
EXPIRED = {"expired": {"oid": OID, "reason": "deadline"}}
TOO_LATE = {"transactionRejected": {"reason": "expired"}}
UPDATE = {"ts": 7, "sym": "BTC-USD", "oid": OID, "ot": "limit", "px": 100.0, "vwap": 100.0,
          "sz": 0.6, "fillSz": 0.4, "origSz": 1.0, "mk": True, "r": False, "tif": "gtc"}


class OrderAnswers(unittest.IsolatedAsyncioTestCase):
    async def place(self, *rows):
        """Send one order per row to a local server, which answers with the rows."""
        async def exchange(socket):
            async for text in socket:
                request = json.loads(text)
                if request["method"] == "post":
                    await socket.send(json.dumps({
                        "type": "post", "id": request["id"],
                        "data": {"type": "action", "payload": {"status": "ok", "response": {
                            "type": "order", "data": {"statuses": rows}}}},
                    }))

        self.errors = []
        orders = [LimitOrder("BTC-USD", Side.BUY, 100.0, 1.0, time_in_force=TimeInForce.IOC) for _ in rows]
        async with serve(exchange, "127.0.0.1", 0) as server:
            client = BulkWebSocketClient(
                url=f"ws://127.0.0.1:{server.sockets[0].getsockname()[1]}", symbols=[],
                signer=TransactionSigner(base58.b58encode(bytes([7] * 32)).decode()),
                signature_domain=SignatureDomain.DEVNET, handlers={Topic.ERROR: self.errors.append})
            self.assertTrue(await client.connect())
            try:
                return await client.place_orders(orders, timeout=2)
            finally:
                await client.disconnect()

    async def test_an_ioc_order_with_no_fill_is_answered(self):
        [response] = await self.place(NO_FILL_IOC)
        self.assertEqual(response.status, OrderStatus.CANCELLED_IOC)
        self.assertEqual(response.order_id, OID)

    async def test_an_ioc_order_with_no_fill_does_not_hide_its_batch(self):
        responses = await self.place(FILLED, NO_FILL_IOC, RESTING)
        self.assertEqual([r.status for r in responses],
                         [OrderStatus.FILLED, OrderStatus.CANCELLED_IOC, OrderStatus.RESTING])

    async def test_the_new_statuses_are_answered(self):
        responses = await self.place(NO_BUDGET, EXPIRED)
        self.assertEqual([r.status for r in responses],
                         [OrderStatus.CANCELLED_INSUFFICIENT_BUDGET, OrderStatus.EXPIRED])
        self.assertEqual(responses[0].meta["filled_size"], 0.4)

    async def test_a_refused_transaction_is_an_error_with_its_reason(self):
        [response] = await self.place(TOO_LATE)
        self.assertTrue(response.is_error())
        self.assertEqual(response.message, "expired")

    async def test_debug_logging_does_not_turn_a_refusal_into_an_exception(self):
        with self.assertLogs("bulk_api.api.bulk_ws", logging.DEBUG):
            [response] = await self.place(TOO_LATE)
        self.assertTrue(response.is_error())
        self.assertEqual(response.message, "expired")

    async def test_an_answer_that_cannot_be_read_fails_the_request_at_once(self):
        with self.assertRaises(RuntimeError) as raised:
            await self.place(FILLED, {"notYetKnown": {"oid": OID}})
        message = str(raised.exception)
        self.assertIn("may have been executed", message)
        self.assertIn("notYetKnown", message)
        self.assertIn('"avgPx": 100.0', message.replace("'", '"'))
        self.assertEqual(len(self.errors), 1)

    async def test_a_finished_order_leaves_the_open_orders(self):
        client = BulkWebSocketClient()
        for status, cancelled in {"cancelledIoc": True, "cancelledIOC": True, "cancelledInsufficientBudget": True,
                                  "expired": True, "siblingCancelled": True, "triggerFailed": False,
                                  "triggered": False}.items():
            with self.subTest(status):
                await client._handle_order_update({**UPDATE, "status": "working"})
                self.assertIn(OID, client.open_orders)
                await client._handle_order_update({**UPDATE, "status": status})
                self.assertFalse(client.open_orders)
                self.assertEqual(OrderStatus.from_string(status).is_cancelled(), cancelled)

    async def test_a_live_order_stays_in_the_open_orders(self):
        client = BulkWebSocketClient()
        for status, size in {"pending": 1.0, "modified": 0.3}.items():
            with self.subTest(status):
                await client._handle_order_update({**UPDATE, "status": status, "sz": size})
                self.assertEqual(client.open_orders[OID].size, size)

    async def test_an_unknown_status_keeps_the_order_and_sends_an_error(self):
        errors = []
        client = BulkWebSocketClient(handlers={Topic.ERROR: errors.append})
        await client._handle_order_update({**UPDATE, "status": "working"})
        unknown = {**UPDATE, "status": "notYetKnown"}
        await client._handle_order_update(unknown)
        self.assertIn(OID, client.open_orders)
        self.assertEqual(errors, [unknown])


if __name__ == "__main__":
    unittest.main()
