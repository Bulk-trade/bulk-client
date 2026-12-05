use crate::common::order_status::OrderStatus;
use crate::common::order_type::OrderType;
use crate::common::side::Side;
use crate::common::tif::TimeInForce;
use crate::transaction::ActionMeta;
use serde::{Deserialize, Serialize};
use solana_hash::Hash;
use solana_pubkey::Pubkey;
use std::collections::HashMap;

// ─────────────────────────────────────────────────────────────────────────────
// FROST Withdrawal Start
// ─────────────────────────────────────────────────────────────────────────────

/// Consensus-injected FROST session start after a committed withdrawal lock.
///
/// - Identifies the withdrawal and destination token accounts.
/// - Carries the exact amount that validators must authorize.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FrostWithdrawStart {
    #[serde(with = "crate::msgs::serde_hash", rename = "b")]
    pub hash: Hash,
    #[serde(with = "crate::msgs::serde_pubkey", rename = "r")]
    pub recipient_token_account: Pubkey,
    #[serde(with = "crate::msgs::serde_pubkey", rename = "v")]
    pub vault: Pubkey,
    #[serde(with = "crate::msgs::serde_pubkey", rename = "va")]
    pub vault_token_account: Pubkey,
    #[serde(with = "crate::msgs::serde_pubkey", rename = "m")]
    pub mint: Pubkey,
    #[serde(rename = "a")]
    pub amount: u64,

    #[serde(skip)]
    pub meta: ActionMeta,
}

// ─────────────────────────────────────────────────────────────────────────────
// Faucet Request
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Faucet {
    #[serde(with = "crate::msgs::serde_pubkey", rename = "u")]
    pub user: Pubkey,
    pub amount: Option<f64>,

    #[serde(skip)]
    pub meta: ActionMeta,
}

// ─────────────────────────────────────────────────────────────────────────────
// Faucet issuer whitelist
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WhitelistFaucet {
    #[serde(with = "crate::msgs::serde_pubkey")]
    pub target: Pubkey,
    pub whitelist: bool,

    #[serde(skip)]
    pub meta: ActionMeta,
}

// ─────────────────────────────────────────────────────────────────────────────
// Agent Wallet
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentWalletCreation {
    #[serde(with = "crate::msgs::serde_pubkey", rename = "a")]
    pub agent: Pubkey,
    #[serde(rename = "d")]
    pub delete: bool,

    #[serde(skip)]
    pub meta: ActionMeta,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApproveCommissionFee {
    #[serde(with = "crate::msgs::serde_pubkey", rename = "to")]
    pub to: Pubkey,
    #[serde(rename = "fee")]
    pub max_fee: u8,

    #[serde(skip)]
    pub meta: ActionMeta,
}

pub type ApproveBuilderCode = ApproveCommissionFee;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RevokeCommissionFee {
    #[serde(with = "crate::msgs::serde_pubkey", rename = "to")]
    pub to: Pubkey,

    #[serde(skip)]
    pub meta: ActionMeta,
}

pub type RevokeBuilderCode = RevokeCommissionFee;

// ─────────────────────────────────────────────────────────────────────────────
// User Leverage Settings
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateUserSettings {
    #[serde(rename = "m")]
    pub max_leverage: HashMap<String, f64>,

    #[serde(skip)]
    pub meta: ActionMeta,
}

// ─────────────────────────────────────────────────────────────────────────────
// Margin
// ─────────────────────────────────────────────────────────────────────────────

/// Account margin information (from WebSocket `marginUpdate` / `accountSnapshot`).
#[derive(Debug, Clone, Default, Deserialize)]
#[allow(unused)]
pub struct Margin {
    #[serde(rename = "totalMargin", alias = "totalBalance")]
    pub total_margin: f64,
    #[serde(rename = "availableMargin", alias = "availableBalance")]
    pub available_margin: f64,
    #[serde(rename = "executionImpact", default)]
    pub execution_impact: f64,
    #[serde(rename = "transferableBalance", default)]
    pub transferable_balance: f64,
    #[serde(rename = "marginUsed")]
    pub margin_used: f64,
    #[serde(rename = "marginBufferRate", default)]
    pub margin_buffer_rate: f64,
    #[serde(rename = "bufferedMargin", default)]
    pub buffered_margin: f64,
    pub notional: f64,
    #[serde(rename = "realizedPnl")]
    pub realized_pnl: f64,
    #[serde(rename = "unrealizedPnl")]
    pub unrealized_pnl: f64,
    pub fees: f64,
    pub funding: f64,
}

// ─────────────────────────────────────────────────────────────────────────────
// Positions
// ─────────────────────────────────────────────────────────────────────────────

/// Position information.
///
/// Deserializes from both WebSocket and HTTP payloads:
/// - WS uses `"symbol"`, HTTP uses `"coin"` → `#[serde(alias)]`
/// - Fields only present on WS default to `0.0` when absent (HTTP).
#[derive(Debug, Clone, Deserialize)]
#[allow(unused)]
pub struct PositionInfo {
    #[serde(alias = "coin")]
    pub symbol: String,
    pub size: f64,
    pub price: f64,
    #[serde(rename = "fairPrice", default)]
    pub fair_price: f64,
    #[serde(default)]
    pub notional: f64,
    #[serde(rename = "realizedPnl", default)]
    pub realized_pnl: f64,
    #[serde(rename = "unrealizedPnl", default)]
    pub unrealized_pnl: f64,
    #[serde(default)]
    pub leverage: f64,
    #[serde(rename = "liquidationPrice", default)]
    pub liquidation_price: f64,
    #[serde(rename = "maintenanceMargin", default)]
    pub maintenance_margin: f64,
    #[serde(default)]
    pub iso: bool,
    #[serde(
        default,
        rename = "isoPubkey",
        deserialize_with = "deserialize_optional_pubkey"
    )]
    pub iso_pubkey: Option<Pubkey>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Order State
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TriggerSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_above: Option<bool>,
    pub px: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lim: Option<f64>,
    pub oco: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub px_hi: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lim_hi: Option<f64>,
    #[serde(rename = "trb", skip_serializing_if = "Option::is_none")]
    pub trail_bps: Option<u32>,
    #[serde(rename = "stb", skip_serializing_if = "Option::is_none")]
    pub step_bps: Option<u32>,
}

/// Resting or historical order state.
///
/// Accepts full field names from account snapshots and abbreviated field names
/// from incremental WebSocket order updates. Rejection reasons are optional.
#[derive(Debug, Clone, Deserialize)]
#[allow(unused)]
pub struct OrderState {
    #[serde(rename = "ot", alias = "orderType")]
    pub order_type: OrderType,
    pub status: OrderStatus,
    #[serde(rename = "sym", alias = "symbol")]
    pub symbol: String,
    #[serde(rename = "oid", alias = "orderId")]
    pub order_id: String,
    #[serde(rename = "px", alias = "price")]
    pub price: f64,
    #[serde(rename = "origSz", alias = "originalSize")]
    pub original_size: f64,
    #[serde(rename = "sz", alias = "size")]
    pub signed_size: f64,
    #[serde(rename = "fillSz", alias = "filledSize")]
    pub filled_size: f64,
    pub vwap: f64,
    pub tif: TimeInForce,
    #[serde(rename = "r", alias = "reduceOnly")]
    pub reduce_only: bool,
    #[serde(rename = "mk", alias = "maker")]
    pub maker: bool,
    #[serde(default)]
    pub trigger: Option<TriggerSpec>,
    #[serde(rename = "ts", alias = "timestamp")]
    pub timestamp: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub iso: bool,
    #[serde(
        default,
        rename = "isoPubkey",
        deserialize_with = "deserialize_optional_pubkey"
    )]
    pub iso_pubkey: Option<Pubkey>,
    #[serde(default, rename = "pendingOnFill")]
    pub pending_on_fill: Option<PendingOnFillPlan>,
}

impl OrderState {
    /// Provide side of order
    pub fn side(&self) -> Side {
        if self.signed_size < 0.0 {
            Side::Sell
        } else {
            Side::Buy
        }
    }

    /// Magnitude of size
    pub fn amount(&self) -> f64 {
        self.signed_size.abs()
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Fills
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
#[allow(unused)]
pub struct Fill {
    pub timestamp: u64,
    #[serde(alias = "coin")]
    pub symbol: String,
    #[serde(rename = "orderId")]
    pub order_id: String,
    pub price: f64,
    pub size: f64,
    #[serde(rename = "isBuy")]
    pub side: Side,
    #[serde(rename = "maker", default)]
    pub is_maker: bool,
    #[serde(rename = "counterpartyHint", default)]
    pub cpty: String,
    pub reason: Option<String>,
    #[serde(default)]
    pub iso: bool,
    #[serde(
        default,
        rename = "isoPubkey",
        deserialize_with = "deserialize_optional_pubkey"
    )]
    pub iso_pubkey: Option<Pubkey>,
}

// ─────────────────────────────────────────────────────────────────────────────
// Leverage Setting
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
#[allow(unused)]
pub struct LeverageSetting {
    #[serde(alias = "coin")]
    pub symbol: String,
    pub leverage: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(unused)]
pub struct CommissionApproval {
    #[serde(with = "crate::msgs::serde_pubkey")]
    pub recipient: Pubkey,
    pub max_fee: u8,
}

// ─────────────────────────────────────────────────────────────────────────────
// Full Account (HTTP response)
// ─────────────────────────────────────────────────────────────────────────────

/// The account-local payload shared by `fullAccount` and WebSocket snapshots.
/// ISO activity remains in `iso_accounts`; ordinary subaccounts are references.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[allow(unused)]
pub struct AccountData {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_optional_pubkey")]
    pub parent: Option<Pubkey>,
    #[serde(default)]
    pub sub_accounts: Vec<SubAccountRef>,
    #[serde(default)]
    pub iso_accounts: Vec<IsoAccountSnapshot>,
    pub positions: Vec<PositionInfo>,
    pub open_orders: Vec<OrderState>,
    pub margin: Margin,
    pub leverage_settings: Vec<LeverageSetting>,
    #[serde(default, rename = "builderCodeApprovals")]
    pub commission_approvals: Option<Vec<CommissionApproval>>,
    #[serde(default)]
    pub pending_on_fill: Vec<PendingOnFillPlan>,
}

/// Ordinary subaccounts carry identity only; query their own account for activity.
#[derive(Debug, Clone, Deserialize)]
pub struct SubAccountRef {
    #[serde(with = "crate::msgs::serde_pubkey")]
    pub pubkey: Pubkey,
    #[serde(default)]
    pub name: String,
}

/// A separate ISO margin pool. Its pubkey identifies all enclosed activity.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IsoAccountSnapshot {
    #[serde(with = "crate::msgs::serde_pubkey")]
    pub pubkey: Pubkey,
    pub symbol: String,
    pub margin: Margin,
    pub positions: Vec<PositionInfo>,
    pub open_orders: Vec<OrderState>,
    #[serde(default)]
    pub pending_on_fill: Vec<PendingOnFillPlan>,
}

/// Unfired OnFill registration, distinct from a registered conditional order.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingOnFillPlan {
    pub parent_order_id: String,
    /// Preserve the server's action payloads, including optional conditional fields.
    pub actions: Vec<serde_json::Value>,
}

fn deserialize_optional_pubkey<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Pubkey>, D::Error> {
    use std::str::FromStr;
    Option::<String>::deserialize(deserializer)?
        .map(|value| Pubkey::from_str(&value).map_err(serde::de::Error::custom))
        .transpose()
}

//
// Unit tests
//

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_pools_preserve_separate_activity_and_ordinary_references() {
        let account: AccountData =
            serde_json::from_str(include_str!("fixtures/account-pools.json")).unwrap();
        assert_eq!(account.kind, "User");
        assert_eq!(account.name.as_deref(), Some("Parent"));
        assert_eq!(account.margin.total_margin, 1000.0);
        assert_eq!(account.positions[0].size, 1.0);
        assert_eq!(account.open_orders[0].order_id, "parent-order");
        assert_eq!(account.sub_accounts.len(), 1);
        assert_eq!(
            account.sub_accounts[0].pubkey.to_string(),
            "11111111111111111111111111111112"
        );
        assert_eq!(account.sub_accounts[0].name, "Trading");
        assert_eq!(account.iso_accounts.len(), 2);
        assert_eq!(account.iso_accounts[0].margin.total_margin, 60.0);
        assert_eq!(account.iso_accounts[0].symbol, "BTC-USD");
        assert_eq!(account.iso_accounts[0].positions[0].size, 3.0);
        assert_eq!(account.iso_accounts[0].open_orders[0].order_id, "iso-order");
        assert_eq!(
            account.iso_accounts[0].pending_on_fill[0].parent_order_id,
            "iso-order"
        );
        assert_eq!(
            account.iso_accounts[0].pending_on_fill[0].actions[0],
            serde_json::json!({"cxa": {"c": []}})
        );
        assert!(account.iso_accounts[1].positions.is_empty());
        assert!(account.iso_accounts[1].pending_on_fill.is_empty());
        assert!(account.pending_on_fill.is_empty());
    }

    #[test]
    fn standalone_iso_rows_preserve_their_identity() {
        let mut account: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/account-pools.json")).unwrap();
        account["kind"] = serde_json::json!("IsoAccount");
        account["parent"] = serde_json::json!("11111111111111111111111111111112");
        for field in ["positions", "openOrders"] {
            account[field][0]["iso"] = serde_json::json!(true);
            account[field][0]["isoPubkey"] = serde_json::json!("11111111111111111111111111111113");
        }
        let account: AccountData = serde_json::from_value(account).unwrap();
        assert_eq!(
            account.parent.unwrap().to_string(),
            "11111111111111111111111111111112"
        );
        assert!(account.positions[0].iso);
        assert!(account.open_orders[0].iso);
        assert_eq!(
            account.positions[0].iso_pubkey.unwrap().to_string(),
            "11111111111111111111111111111113"
        );
        assert_eq!(
            account.open_orders[0].iso_pubkey,
            account.positions[0].iso_pubkey
        );
    }

    #[test]
    fn legacy_accounts_default_new_pool_and_identity_fields() {
        let mut legacy: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/account-pools.json")).unwrap();
        for field in ["isoAccounts", "subAccounts", "kind", "name"] {
            legacy.as_object_mut().unwrap().remove(field);
        }
        legacy["margin"]["aggTotalMargin"] = serde_json::json!(1060.0);
        let account: AccountData = serde_json::from_value(legacy).unwrap();
        assert!(account.kind.is_empty());
        assert!(account.parent.is_none());
        assert!(account.sub_accounts.is_empty());
        assert!(account.iso_accounts.is_empty());
        assert!(account.pending_on_fill.is_empty());
        assert_eq!(account.margin.total_margin, 1000.0);
        assert!(!account.positions[0].iso);
        assert!(account.positions[0].iso_pubkey.is_none());
        assert!(!account.open_orders[0].iso);
        assert!(account.open_orders[0].iso_pubkey.is_none());
    }

    #[test]
    fn legacy_subaccount_reference_accepts_missing_name() {
        let reference: SubAccountRef =
            serde_json::from_str(r#"{"pubkey":"11111111111111111111111111111112"}"#).unwrap();
        assert_eq!(
            reference.pubkey.to_string(),
            "11111111111111111111111111111112"
        );
        assert!(reference.name.is_empty());
    }

    #[test]
    fn malformed_pool_identity_rejects_the_snapshot() {
        let mut account: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/account-pools.json")).unwrap();
        account["isoAccounts"][0]["pubkey"] = serde_json::json!("invalid-key");
        assert!(serde_json::from_value::<AccountData>(account).is_err());
    }

    #[test]
    #[ignore = "local release decode benchmark"]
    fn benchmark_legacy_account_decode() {
        let mut legacy: serde_json::Value =
            serde_json::from_str(include_str!("fixtures/account-pools.json")).unwrap();
        for field in ["isoAccounts", "subAccounts", "kind", "name"] {
            legacy.as_object_mut().unwrap().remove(field);
        }
        let legacy = serde_json::to_string(&legacy).unwrap();
        let start = std::time::Instant::now();
        let mut total = 0.0;
        for _ in 0..200_000 {
            let account: AccountData = serde_json::from_str(std::hint::black_box(&legacy)).unwrap();
            assert_eq!(account.positions.len(), 1);
            assert_eq!(account.open_orders.len(), 1);
            total += std::hint::black_box(account).margin.total_margin;
        }
        eprintln!(
            "legacy_account_decode: {:.2} ns/op; sum={total}",
            start.elapsed().as_nanos() as f64 / 200_000.0
        );
        assert_eq!(total, 200_000_000.0);
    }

    #[test]
    fn test_order_state_rejected_risk_limit() {
        let json = r#"{
            "ts": 1770918312787284000,
            "ot": "limit",
            "status": "rejectedRiskLimit",
            "sym": "BTC-USD",
            "oid": "EF2bxQ5pp3CDFAwRi44ExXb32sRmByByYxjwLYBfvRKQ",
            "px": 100001.37,
            "origSz": -0.02474,
            "sz": -0.02474,
            "fillSz": 0.0,
            "vwap": 0.0,
            "mk": true,
            "r": false,
            "tif": "gtc",
            "reason": "no oracle / fair price reference yet for: BTC-USD"
        }"#;

        let order: OrderState = serde_json::from_str(json).unwrap();

        assert_eq!(order.symbol, "BTC-USD");
        assert_eq!(
            order.order_id,
            "EF2bxQ5pp3CDFAwRi44ExXb32sRmByByYxjwLYBfvRKQ"
        );
        assert_eq!(order.status, OrderStatus::RejectedRiskLimit);
        assert!(order.signed_size < 0.0);
        assert!((order.price - 100001.37).abs() < 1e-6);
        assert!((order.original_size.abs() - 0.02474).abs() < 1e-8);
        assert!((order.signed_size.abs() - 0.02474).abs() < 1e-8);
        assert_eq!(order.filled_size, 0.0);
        assert!(order.maker);
        assert_eq!(order.timestamp, 1770918312787284000);
        assert_eq!(
            order.reason.as_deref(),
            Some("no oracle / fair price reference yet for: BTC-USD")
        );

        // status helpers
        assert!(order.status.is_terminal());
        assert!(order.status.is_rejected());
    }

    #[test]
    fn margin_deserializes_new_api_fields() {
        let margin: Margin = serde_json::from_str(
            r#"{
                "totalMargin": 771.15,
                "availableMargin": 230.22,
                "executionImpact": -179.22,
                "transferableBalance": 0.0,
                "marginUsed": 540.93,
                "marginBufferRate": 0.05,
                "bufferedMargin": 567.98,
                "notional": 21260.96,
                "realizedPnl": -179.90,
                "unrealizedPnl": -23.72,
                "fees": -42.43,
                "funding": -6.52
            }"#,
        )
        .unwrap();

        assert_eq!(margin.total_margin, 771.15);
        assert_eq!(margin.available_margin, 230.22);
        assert_eq!(margin.execution_impact, -179.22);
        assert_eq!(margin.transferable_balance, 0.0);
        assert_eq!(margin.margin_buffer_rate, 0.05);
        assert_eq!(margin.buffered_margin, 567.98);
    }

    #[test]
    fn margin_accepts_legacy_balance_names() {
        let margin: Margin = serde_json::from_str(
            r#"{
                "totalBalance": 100.0,
                "availableBalance": 90.0,
                "marginUsed": 10.0,
                "notional": 0.0,
                "realizedPnl": 0.0,
                "unrealizedPnl": 0.0,
                "fees": 0.0,
                "funding": 0.0
            }"#,
        )
        .unwrap();

        assert_eq!(margin.total_margin, 100.0);
        assert_eq!(margin.available_margin, 90.0);
        assert_eq!(margin.execution_impact, 0.0);
        assert_eq!(margin.transferable_balance, 0.0);
    }
}

#[cfg(test)]
mod order_state_wire_tests {
    use super::*;

    /// The account snapshot's own shape, as the server emits it.
    ///
    /// `OpenOrder` in `bulk-api-client-types` is `rename_all = "camelCase"`
    /// with full field names; order *updates* use the short form. Both land in
    /// `OrderState`, so it has to accept both — and when it did not, the
    /// snapshot's `openOrders` failed to deserialize wholesale. The failure was
    /// swallowed by an `if let Ok(..)`, so a client restarting with resting
    /// orders reported zero open orders and started from an assumed-empty book.
    const SNAPSHOT_SHAPE: &str = r#"{
        "symbol": "SOL-USD",
        "orderId": "5Fd1yQxKgqCxq5vXQe3ZJ8gkq9r6cJ8s2VJn1wQFvGkH",
        "price": 200.5,
        "originalSize": 1.5,
        "size": 1.5,
        "filledSize": 0.0,
        "vwap": 0.0,
        "maker": true,
        "reduceOnly": false,
        "iso": false,
        "orderType": "limit",
        "trigger": null,
        "tif": "alo",
        "status": "resting",
        "timestamp": 1750000000
    }"#;

    /// The order-update shape.
    const UPDATE_SHAPE: &str = r#"{
        "sym": "SOL-USD",
        "oid": "5Fd1yQxKgqCxq5vXQe3ZJ8gkq9r6cJ8s2VJn1wQFvGkH",
        "px": 200.5,
        "origSz": 1.5,
        "sz": 1.5,
        "fillSz": 0.0,
        "vwap": 0.0,
        "mk": true,
        "r": false,
        "ot": "limit",
        "tif": "alo",
        "status": "resting",
        "ts": 1750000000
    }"#;

    #[test]
    fn the_account_snapshot_shape_deserializes() {
        let o: OrderState =
            serde_json::from_str(SNAPSHOT_SHAPE).expect("snapshot openOrders must deserialize");
        assert_eq!(o.symbol, "SOL-USD");
        assert_eq!(o.price, 200.5);
        assert_eq!(o.original_size, 1.5);
        assert!(o.maker);
        assert!(!o.reduce_only);
        assert_eq!(o.timestamp, 1_750_000_000);
    }

    #[test]
    fn the_order_update_shape_still_deserializes() {
        let o: OrderState =
            serde_json::from_str(UPDATE_SHAPE).expect("order updates must keep working");
        assert_eq!(o.symbol, "SOL-USD");
        assert_eq!(o.price, 200.5);
        assert_eq!(o.filled_size, 0.0);
    }

    #[test]
    fn both_shapes_produce_the_same_order() {
        let a: OrderState = serde_json::from_str(SNAPSHOT_SHAPE).unwrap();
        let b: OrderState = serde_json::from_str(UPDATE_SHAPE).unwrap();
        assert_eq!(a.order_id, b.order_id);
        assert_eq!(a.symbol, b.symbol);
        assert_eq!(a.price, b.price);
        assert_eq!(a.signed_size, b.signed_size);
        assert_eq!(a.maker, b.maker);
        assert_eq!(a.timestamp, b.timestamp);
    }

    #[test]
    fn a_list_of_snapshot_orders_deserializes_as_a_whole() {
        // The real failure mode: one bad field drops the entire vector, so the
        // account looks flat rather than partially known.
        let list = format!("[{SNAPSHOT_SHAPE},{SNAPSHOT_SHAPE}]");
        let v: Vec<OrderState> =
            serde_json::from_str(&list).expect("openOrders array must deserialize");
        assert_eq!(v.len(), 2);
    }
}
