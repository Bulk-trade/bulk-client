"""Offline coverage for the account-local V12 HTTP/WS contract."""

import unittest
from copy import deepcopy
from unittest.mock import Mock, patch

from bulk_api.api.bulk_http import BulkHttpClient
from bulk_api.api.bulk_ws import BulkWebSocketClient
from bulk_api.common import Topic
from bulk_api.messages.account import AccountSnapshot, OrderState, Position, PositionUpdate
from bulk_api.messages.trade import Fill


ORDER = {
    "timestamp": 7, "symbol": "BTC-USD", "orderId": "shared-order",
    "status": "resting", "price": 100.0, "size": 2.0,
    "originalSize": 2.0, "filledSize": 0.0,
}
PLAN = {"parentOrderId": "shared-order", "actions": [{"cancelAll": {}}]}
SNAPSHOT = {
    "type": "accountSnapshot", "kind": "Account", "name": "main",
    "margin": {"totalMargin": 1000.0, "availableMargin": 900.0},
    "positions": [{"symbol": "BTC-USD", "size": 1.0, "price": 100.0}],
    "openOrders": [ORDER], "pendingOnFill": [PLAN],
    "subAccounts": [{"pubkey": "ordinary-child", "name": "desk"}],
    "isoAccounts": [{
        "pubkey": "iso-btc", "symbol": "BTC-USD",
        "margin": {"totalMargin": 200.0, "availableMargin": 150.0},
        # Nested rows get their identity from the enclosing pool, not row fields.
        "positions": [{"symbol": "BTC-USD", "size": -3.0, "price": 100.0}],
        "openOrders": [{**ORDER, "size": -2.0}], "pendingOnFill": [PLAN],
    }],
}


async def receive(client, body, user="parent"):
    await client._handle_message({"type": "account", "topic": f"account.{user}", "data": body})


class AccountPoolDecoding(unittest.TestCase):
    def test_http_full_account_preserves_local_state_and_nested_pools(self):
        response = Mock()
        response.json.return_value = [{"fullAccount": deepcopy(SNAPSHOT)}]
        with patch("bulk_api.api.bulk_http.requests.post", return_value=response) as post:
            result = BulkHttpClient(base_url="https://offline.invalid/api/v1").get_full_account("parent")
        post.assert_called_once_with(
            "https://offline.invalid/api/v1/account",
            json={"type": "fullAccount", "user": "parent"}, timeout=10,
        )
        snapshot = AccountSnapshot.from_api(result["fullAccount"])
        self.assertEqual(snapshot.margin.total_margin, 1000.0)
        self.assertEqual(snapshot.positions[0].size, 1.0)
        self.assertEqual(snapshot.open_orders[0].size, 2.0)
        self.assertEqual(snapshot.pending_on_fill, [PLAN])
        self.assertEqual((snapshot.sub_accounts[0].pubkey, snapshot.sub_accounts[0].name), ("ordinary-child", "desk"))
        self.assertEqual(snapshot.kind, "Account")
        self.assertEqual(snapshot.name, "main")
        pool = snapshot.iso_accounts[0]
        self.assertEqual((pool.pubkey, pool.symbol, pool.margin.total_margin), ("iso-btc", "BTC-USD", 200.0))
        self.assertEqual(pool.positions[0].size, -3.0)
        self.assertEqual(pool.open_orders[0].size, 2.0)
        self.assertEqual(pool.pending_on_fill, [PLAN])

    def test_legacy_flat_snapshot_ignores_aggregate_margin(self):
        snapshot = AccountSnapshot.from_api({
            "margin": {"totalBalance": 10.0}, "aggMargin": {"totalMargin": 999.0},
            "positions": [], "openOrders": [],
        })
        self.assertEqual(snapshot.margin.total_margin, 10.0)
        self.assertEqual(snapshot.iso_accounts, [])
        self.assertEqual(snapshot.sub_accounts, [])
        self.assertEqual(snapshot.pending_on_fill, [])

    def test_direct_iso_rows_preserve_identity(self):
        for cls, row in (
            (Position, {"symbol": "BTC-USD", "size": -3.0}),
            (PositionUpdate, {"symbol": "BTC-USD", "size": -3.0}),
            (OrderState, ORDER),
            (Fill, {"symbol": "BTC-USD", "orderId": "shared-order", "price": 100.0,
                    "size": 1.0, "isBuy": False, "timestamp": 8}),
        ):
            with self.subTest(cls=cls):
                value = cls.from_api({**row, "iso": True, "isoPubkey": "iso-btc"})
                self.assertTrue(value.iso)
                self.assertEqual(value.iso_pubkey, "iso-btc")


class AccountPoolLifecycle(unittest.IsolatedAsyncioTestCase):
    async def test_parent_snapshot_keeps_pools_separate_in_public_accessors(self):
        client = BulkWebSocketClient(symbols=[])
        await receive(client, deepcopy(SNAPSHOT))
        self.assertEqual(client.inventory.quantity_for("BTC-USD"), 1.0)
        self.assertEqual(client.margin.total_margin, 1000.0)
        self.assertEqual(client.get_orders()[0].side.name, "BUY")
        pool = client.get_iso_account("iso-btc")
        self.assertEqual(pool.inventory.quantity_for("BTC-USD"), -3.0)
        self.assertEqual(pool.margin.total_margin, 200.0)
        self.assertEqual(client.get_orders(iso_pubkey="iso-btc")[0].side.name, "SELL")
        self.assertEqual(pool.pending_on_fill, [PLAN])
        self.assertNotIn("ordinary-child", client.iso_accounts)

    async def test_forwarded_iso_position_order_fill_and_cancel_never_touch_parent(self):
        events = []
        client = BulkWebSocketClient(symbols=[], handlers={Topic.FILL: events.append})
        await receive(client, deepcopy(SNAPSHOT))
        await receive(client, {
            "type": "positionUpdate", "symbol": "BTC-USD", "size": -4.0, "price": 100.0,
            "iso": True, "isoPubkey": "iso-btc",
        })
        await receive(client, {
            "type": "orderUpdate", "sym": "BTC-USD", "oid": "shared-order",
            "sz": -3.0, "px": 100.0, "status": "resting", "ts": 8,
            "iso": True, "isoPubkey": "iso-btc",
        })
        await receive(client, {
            "type": "fill", "symbol": "BTC-USD", "orderId": "shared-order",
            "size": 1.0, "price": 100.0, "isBuy": False, "timestamp": 9,
            "iso": True, "isoPubkey": "iso-btc",
        })
        self.assertEqual(client.inventory.quantity_for("BTC-USD"), 1.0)
        self.assertEqual(client.get_orders()[0].size, 2.0)
        self.assertEqual(client.get_iso_account("iso-btc").inventory.quantity_for("BTC-USD"), -5.0)
        self.assertEqual(client.get_orders(iso_pubkey="iso-btc")[0].size, 2.0)
        self.assertEqual(events[0].iso_pubkey, "iso-btc")
        await receive(client, {
            "type": "orderUpdate", **ORDER, "status": "cancelled",
            "iso": True, "isoPubkey": "iso-btc",
        })
        self.assertEqual(client.get_orders(iso_pubkey="iso-btc"), [])
        self.assertEqual(client.get_orders()[0].size, 2.0)

    async def test_unknown_forwarded_iso_lane_is_retained_without_invented_margin(self):
        client = BulkWebSocketClient(symbols=[])
        await receive(client, {"type": "positionUpdate", "symbol": "ETH-USD", "size": 7.0,
                               "iso": True, "isoPubkey": "new-iso"})
        self.assertEqual(client.inventory.quantity_for("ETH-USD"), 0.0)
        self.assertEqual(client.get_iso_account("new-iso").inventory.quantity_for("ETH-USD"), 7.0)
        self.assertIsNone(client.get_iso_account("new-iso").margin)

    async def test_authoritative_replacement_updates_retained_pool_and_removes_absent_lanes(self):
        client = BulkWebSocketClient(symbols=[])
        await receive(client, deepcopy(SNAPSHOT))
        pool = client.get_iso_account("iso-btc")
        orders = pool.open_orders
        position = pool.inventory.position_for("BTC-USD")
        replacement = deepcopy(SNAPSHOT)
        replacement["isoAccounts"][0].update(positions=[], openOrders=[], pendingOnFill=[])
        await receive(client, replacement)
        self.assertIs(client.get_iso_account("iso-btc"), pool)
        self.assertIs(pool.open_orders, orders)
        self.assertEqual(position.quantity, 0.0)
        self.assertFalse(orders)
        self.assertFalse(pool.pending_on_fill)
        replacement["isoAccounts"] = []
        await receive(client, replacement)
        self.assertIsNone(client.get_iso_account("iso-btc"))
        self.assertEqual(client.inventory.quantity_for("BTC-USD"), 1.0)

    async def test_standalone_iso_snapshot_and_deltas_keep_primary_cache_behavior(self):
        client = BulkWebSocketClient(symbols=[])
        await receive(client, {
            "type": "accountSnapshot", "kind": "IsoAccount", "parent": "parent",
            "margin": {"totalMargin": 200.0},
            "positions": [{"symbol": "BTC-USD", "size": -3.0, "iso": True, "isoPubkey": "iso-btc"}],
            "openOrders": [{**ORDER, "iso": True, "isoPubkey": "iso-btc"}],
        }, user="iso-btc")
        await receive(client, {"type": "positionUpdate", "symbol": "BTC-USD", "size": -4.0,
                               "iso": True, "isoPubkey": "iso-btc"}, user="iso-btc")
        await receive(client, {"type": "marginUpdate", "totalMargin": 180.0}, user="iso-btc")
        self.assertEqual(client.account_snapshot.kind, "IsoAccount")
        self.assertEqual(client.account_snapshot.parent, "parent")
        self.assertEqual(client.account_snapshot.positions[0].iso_pubkey, "iso-btc")
        self.assertEqual(client.inventory.quantity_for("BTC-USD"), -4.0)
        self.assertEqual(client.margin.total_margin, 180.0)
        self.assertEqual(client.get_orders()[0].iso_pubkey, "iso-btc")

    async def test_direct_iso_topic_snapshot_and_margin_do_not_replace_parent(self):
        client = BulkWebSocketClient(symbols=[])
        await receive(client, deepcopy(SNAPSHOT))
        parent = client.account_snapshot
        await receive(client, {
            "type": "accountSnapshot", "kind": "IsoAccount", "parent": "parent",
            "margin": {"totalMargin": 210.0},
            "positions": [{"symbol": "BTC-USD", "size": -6.0, "iso": True, "isoPubkey": "iso-btc"}],
            "openOrders": [],
        }, user="iso-btc")
        await receive(client, {"type": "marginUpdate", "totalMargin": 180.0}, user="iso-btc")
        self.assertIs(client.account_snapshot, parent)
        self.assertEqual(client.margin.total_margin, 1000.0)
        self.assertEqual(client.inventory.quantity_for("BTC-USD"), 1.0)
        self.assertEqual(client.get_iso_account("iso-btc").inventory.quantity_for("BTC-USD"), -6.0)
        self.assertEqual(client.get_iso_account("iso-btc").margin.total_margin, 180.0)
        self.assertEqual(client.get_orders(iso_pubkey="iso-btc"), [])

    async def test_unknown_iso_order_before_snapshot_survives_then_parent_stays_local(self):
        client = BulkWebSocketClient(symbols=[])
        await receive(client, {"type": "orderUpdate", **ORDER, "iso": True, "isoPubkey": "new-iso"})
        self.assertEqual(client.get_orders(), [])
        self.assertEqual(client.get_orders("BTC-USD", iso_pubkey="new-iso")[0].order_id, "shared-order")
        await receive(client, {"type": "positionUpdate", "symbol": "BTC-USD", "size": 8.0})
        self.assertEqual(client.inventory.quantity_for("BTC-USD"), 8.0)
        self.assertEqual(client.get_iso_account("new-iso").inventory.quantity_for("BTC-USD"), 0.0)

    async def test_iso_delta_without_lane_identity_cannot_overwrite_parent_cache(self):
        client = BulkWebSocketClient(symbols=[])
        await receive(client, deepcopy(SNAPSHOT))
        await receive(client, {"type": "positionUpdate", "symbol": "BTC-USD", "size": -9.0, "iso": True})
        await receive(client, {"type": "orderUpdate", **ORDER, "status": "cancelled", "iso": True})
        await receive(client, {"type": "fill", "symbol": "BTC-USD", "orderId": "shared-order",
                               "size": 1.0, "price": 100.0, "isBuy": False, "timestamp": 9, "iso": True})
        self.assertEqual(client.inventory.quantity_for("BTC-USD"), 1.0)
        self.assertEqual(client.get_orders()[0].size, 2.0)


if __name__ == "__main__":
    unittest.main()
