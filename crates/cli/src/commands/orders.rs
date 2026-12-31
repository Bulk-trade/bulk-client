use crate::common::QtyPrice;
use bulk_client::common::side::Side;
use bulk_client::common::tif::TimeInForce;
use solana_hash::Hash;
use std::str::FromStr;
// ---------------------------------------------------------------------------
// Place limit order
// ---------------------------------------------------------------------------

#[derive(clap::Args, Debug)]
pub struct PlaceArgs {
    /// Buy or Sell.
    pub side: Side,

    /// Instrument symbol, e.g. BTC-USD.
    pub instrument: String,

    /// Quantity and optional limit price as `qty@price` (limit) or bare `qty` (market).
    pub qty_price: QtyPrice,

    /// GTC, IOC, ALO, ALO_SLIDE, or ALO_JOIN.
    #[arg(long, default_value = "GTC")]
    pub tif: TimeInForce,

    /// Mark the order as an Isolated-margin order.
    #[arg(long)]
    pub iso: bool,

    /// Reduce an existing position only; reject if it would open or increase.
    #[arg(long)]
    pub reduce_only: bool,

    /// Maximum market-order slippage from fair price, in basis points.
    #[arg(long)]
    pub slippage: Option<f64>,

    /// Arbitrary client-supplied tag carried on the order record.
    #[arg(long)]
    pub tag: Option<String>,
}

#[derive(clap::Args, Debug)]
pub struct ModifyArgs {
    /// Instrument the order is on.
    pub symbol: String,

    /// Order-id to modify. May be prefixed with `oid=` for scripting clarity.
    #[arg(value_parser = parse_oid)]
    pub order_id: Hash,

    /// New absolute size for the order.
    pub size: f64,
}

fn parse_oid(s: &str) -> Result<Hash, String> {
    let raw = s.strip_prefix("oid=").unwrap_or(s);
    Hash::from_str(raw).map_err(|e| e.to_string())
}

/// Market-style parameters for a scheduled algo parent.
#[derive(clap::Args, Debug)]
pub struct AlgoOrderArgs {
    pub side: Side,
    /// Market symbol, e.g. BTC-USD.
    pub instrument: String,
    /// Parent quantity in base units; minimum notional is enforced by the server.
    pub size: f64,
    /// Parent duration in seconds: Sweep 61–899; TWAP 61–86400.
    #[arg(long)]
    pub max_duration: u32,
    /// Seconds between slices, at least 10.
    #[arg(long)]
    pub periodicity: u32,
    /// Per-slice slippage in bps, at least 15. Omit to use the security setting.
    #[arg(long)]
    pub max_slippage: Option<f64>,
    #[arg(long)]
    pub reduce_only: bool,
    #[arg(long)]
    pub iso: bool,
}
