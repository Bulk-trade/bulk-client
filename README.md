<p align="center">
  <img src="bulkclient.png" alt="Bulk Client" width="100%" />
</p>

<p align="center">
  <strong>High-performance client SDK for BULK</strong>
</p>

<p align="center">
  <a href="https://crates.io/crates/bulk-client"><img src="https://img.shields.io/crates/v/bulk-client.svg" alt="crates.io" /></a>
  <a href="https://crates.io/crates/bulk-cli"><img src="https://img.shields.io/crates/v/bulk-cli.svg?label=bulk-cli" alt="bulk-cli" /></a>
  <a href="https://pypi.org/project/bulk-client"><img src="https://img.shields.io/pypi/v/bulk-client.svg?v=0.1.3" alt="PyPI" /></a>
  <a href="https://docs.rs/bulk-client"><img src="https://img.shields.io/docsrs/bulk-client.svg?v=0.1.3" alt="docs.rs" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue.svg" alt="License" /></a>
</p>

---

HTTP and WebSocket clients for [BULK](https://bulk.trade), written in **Rust** and **Python**.

## Install

```bash
# Rust SDK
cargo add bulk-client

# CLI
cargo install bulk-cli

# Python
pip install bulk-client
```

## Features

- **WebSocket** - Actor + Watch architecture for zero-cost ticker reads and low-latency order placement
- **HTTP** - Full REST API coverage (market data, account queries, signed trading)
- **Batch transactions** - Bundle multiple actions (orders, cancels, conditionals) into a single signed transaction
- **Conditional orders** - Stop, take-profit, OCO/range, trailing stop, trigger baskets, on-fill consequents
- **Builder codes** - Optional builder-code fees encoded as `builderCode` payloads on routed limit/market orders
- **Sub-accounts & multisig** - First-class support for sub-account management and multisig smart accounts
- **Ed25519 signing** - Native signing with wincode binary serialization

## Account Pools

Full account responses expose account-local margin, positions and orders. Attached
ISO lanes appear in `iso_accounts`, and ordinary child references in `sub_accounts`.
Each ISO lane retains its own margin and activity; tagged ISO WebSocket updates
are kept separate from the parent cache. A replacement snapshot removes stale
lane state. Standalone ISO subscriptions continue to expose that lane as the
primary account.

Internal transfers can supply the perpetual `symbol` to create or fund an ISO
lane, with `to` naming its parent. Fund the lane before placing ISO orders.
Closing a position does not automatically return positive lane collateral.

## Administrative actions

The Rust API and CLI follow the SDK action wire format, including:

```bash
bulk pricing-admin BTC bip
bulk pricing-admin BTC bulk-or-bip
bulk pricing-admin BTC all
bulk harvest-provider-fees <provider-pubkey> --percentage 25
```

`harvest-provider-fees` creates a fee multisig proposal. Omit `--percentage` to
distribute all pending fees; percentages range from 0 to 100 and round to 0.01%.
Liquidator configuration updates create protocol admin multisig proposals.

Pricing JSON now uses `oracleSource`, accepting a name (`"Pyth"`, `"Bulk"`, or
`"BIP"`) or an array such as `["Bulk", "BIP"]`. The legacy `source` field and
`"both"` value remain accepted. Rust uses `PricingAdmin::oracle_source` and
combines sources with `OracleSource::Bulk | OracleSource::BIP`.

Transactions omit the `version` field. Rust and Python select the highest required
signing schema across the complete action tree, matching SDK V12. Plain faucet and
limit-order transactions preserve legacy bytes. Market slippage selects schema 2,
builder codes schema 3, leaf conditionals schema 4, liquidator config schema 5,
and ISO transfers, nonzero oracle volumes or equity scaling, rebates, and rotation
select schema 6. Negative-zero extension fields also select schema 6. Schemas 2–6
use `u64::MAX_le || "bulk-actions" || schema_u8` before the schema-specific actions;
all payloads append the nonce, account, and network signature domain.

Risk configuration on `jon/iso-reform` uses `max_loss`, `eloss_floor`, `max_pliq`,
`margin_buffer`, `corr_discount`, `cascade_factor`, and `eloss_timescale`.

The existing `config-risk-matrix` command submits the `configRisk` action (ordinal 25).
Its opaque payload is now a bincode-serialized SDK `RiskCube`, containing raw observations
rather than a calibrated `RiskMatrix`. CSV input requires `side`, `threshold`, `leverage`,
`regime`, `duration` (seconds), `cvar(99):start`, `cvar(99):end`, `p`, and `liq`.
Losses are signed percentages of maintenance margin consumed. The executor calibrates
using its current risk policy and per-instrument minimum liquidation volume; no local
calibration configuration is needed. Existing serialized matrix uploads are incompatible.
Market creation uses the same raw-cube payload. The private SDK helper pins the reform
SDK revision and requires access to its Git repository.

## Architecture

BULK client is built for latency-sensitive trading. Here's what makes it fast:

### Actor + Watch (WebSocket)

The WebSocket client uses an **actor + watch** pattern. A single background actor owns the
socket and deserializes the stream into shared state. Consumers read via `tokio::watch`
channels - **zero-copy, no lock contention, readers never block the writer**. Getting the
latest ticker is a `.borrow()`, not an async round-trip.

```text
 ┌──────────────┐         mpsc::channel           ┌───────────────┐
 │ BulkWsClient │ ───── Command ────────────────▶ │     Actor     │
 │   (handle)   │ ◀──── watch::Receiver ────────  │  (owns state) │
 └──────────────┘                                 └───────┬───────┘
       │                                                  │
       │ oneshot for order responses                      │ tokio::select!
       └─────────────────────────────────────────────────▶│◀── ws_read
```

### Binary Signing (Wincode)

Transactions are serialized to a **compact little-endian binary** format, not JSON.
Prices and sizes are **fixed-point `u64`** (1e8 scale) - no floating-point ambiguity,
significantly faster than text serialization. Ed25519 signatures are computed over this
canonical binary representation.

### Batch Transactions

Multiple actions go into a **single signed transaction** with one signature and one
network round-trip. An OCO entry with a limit order + stop-loss + take-profit is
**1 transaction, not 3**.

### Builder Codes

Builder codes are optional fees for routed order flow. API JSON uses
`builderCode` on market, limit, stop, take-profit, range, and trailing orders,
and `abc`/`rbc` approval actions. When `builderCode` is absent, it
contributes no signing bytes.

Trigger baskets sign their nested actions recursively. On-fill actions carry
their market or limit trigger inline and sign that trigger before their
follow-up actions.

### Pure Python for I/O-bound Workloads

The Python client is **pure Python** - no native compilation, no wheel matrix. Install
with `pip install bulk-client` on any platform. REST and WebSocket are I/O-bound anyway;
quants can read, fork, and extend the source directly.

## Quickstart (Rust)

### Connect and Read Market Data

```rust
use bulk_client::*;

#[tokio::main]
async fn main() -> eyre::Result<()> {
    let client = BulkWsClient::connect(WSConfig {
        url: "wss://exchange-wss.bulk.trade".into(),
        symbols: vec!["BTC-USD".into()],
        ..Default::default()
    }).await?;

    // Zero-cost read - no lock, no async round-trip
    if let Some(ticker) = client.get_ticker("BTC-USD") {
        println!("BTC mark: {}", ticker.mark_price);
    }

    client.shutdown().await;
    Ok(())
}
```

### Place a Limit Order (HTTP)

```rust
use bulk_client::*;
use bulk_client::transaction::SignatureDomain;

#[tokio::main]
async fn main() -> eyre::Result<()> {
    let client = BulkHttpClient::with_url(
        "https://exchange-api.bulk.trade/api/v1",
        Some("your_base58_private_key"),
        Some(SignatureDomain::Mainnet),
    )?;

    let resp = client.place_limit_order(
        "BTC-USD", Side::Buy, 95_000.0, 0.01,
        TimeInForce::GTC, false, None, None,
    ).await?;

    println!("order status: {}", resp.status);
    Ok(())
}
```

### Batch: Place + Cancel in One Transaction

```rust
use std::sync::Arc;
use bulk_client::*;
use bulk_client::transaction::SignatureDomain;

#[tokio::main]
async fn main() -> eyre::Result<()> {
    let client = BulkHttpClient::with_url(
        "https://exchange-api.bulk.trade/api/v1",
        Some("your_base58_private_key"),
        Some(SignatureDomain::Mainnet),
    )?;

    let actions = vec![
        Action::LimitOrder(LimitOrder {
            symbol: Arc::from("BTC-USD"),
            is_buy: true,
            price: 94_000.0,
            size: 0.01,
            tif: TimeInForce::GTC,
            reduce_only: false,
            iso: false,
            meta: Default::default(),
        }),
        Action::CancelAll(CancelAll {
            symbols: vec!["ETH-USD".into()],
            meta: Default::default(),
        }),
    ];

    let responses = client.place_tx(actions, None, None).await?;
    for r in &responses {
        println!("{}: {}", r.status, r.order_id.as_deref().unwrap_or("-"));
    }
    Ok(())
}
```

### Conditional: OCO Range (Stop + Take-Profit)

```rust
use std::sync::Arc;
use bulk_client::*;
use bulk_client::transaction::SignatureDomain;

#[tokio::main]
async fn main() -> eyre::Result<()> {
    let client = BulkHttpClient::with_url(
        "https://exchange-api.bulk.trade/api/v1",
        Some("your_base58_private_key"),
        Some(SignatureDomain::Mainnet),
    )?;

    // Single transaction: collar stop at 90k, TP at 110k
    let actions = vec![
        Action::Range(Range {
            symbol: Arc::from("BTC-USD"),
            is_buy: true,
            size: 0.1,
            collar_min: 90_000.0,
            collar_max: 110_000.0,
            limit_min: Some(89_900.0),
            limit_max: Some(110_100.0),
            meta: Default::default(),
        }),
    ];

    let responses = client.place_tx(actions, None, None).await?;
    println!("OCO placed: {}", responses[0].status);
    Ok(())
}
```

## Quickstart (Python)

### Read Market Data

```python
from bulk_client import BulkHttpClient

client = BulkHttpClient(base_url="https://exchange-api.bulk.trade/api/v1")

ticker = client.get_ticker("BTC-USD")
print(f"BTC last: {ticker['lastPrice']}")

book = client.get_orderbook("BTC-USD", nlevels=5)
print(f"Best bid: {book['levels'][0][0]}")
```

### Place a Limit Order

```python
from bulk_client import BulkHttpClient
from bulk_api.common import SignatureDomain, Side, TimeInForce
from bulk_api.messages import LimitOrder

client = BulkHttpClient(
    base_url="https://exchange-api.bulk.trade/api/v1",
    private_key="your_base58_private_key",
    signature_domain=SignatureDomain.MAINNET,
)

resp = client.place_orders([
    LimitOrder(
        symbol="BTC-USD",
        side=Side.BUY,
        price=95_000.0,
        size=0.01,
        time_in_force=TimeInForce.GTC,
    )
])

print(f"Order result: {resp}")
```

### Cancel All Orders

```python
from bulk_api.messages import CancelAll

resp = client.place_orders([
    CancelAll(symbols=["BTC-USD"])
])
```

## CLI

The `bulk` CLI wraps the Rust SDK for quick terminal trading:

```bash
# Place a limit order
bulk place Buy BTC-USD 0.01@95000 --tif GTC

# Place a market order
bulk place Sell ETH-USD 1.0

# Cancel a specific order
bulk cancel BTC-USD <order-id>

# Cancel all orders on a market
bulk cancel-all --instrument BTC-USD

# Conditional orders
bulk stop BTC-USD 0.1 90000                     # stop-loss
bulk tp BTC-USD 0.1 110000 --above              # take-profit
bulk range BTC-USD 0.1 90000 110000 --buy       # OCO collar
bulk trail BTC-USD 0.1 --buy --trail-bps 200    # trailing stop

# Sub-accounts
bulk create-subaccount mybot --margin-symbol USDC --margin-amount 1000
bulk transfer <from> <to> 500
bulk transfer <from> <parent> 500 --symbol BTC-USD

# Multisig
bulk create-multisig <pk1>,<pk2> --threshold 2 --lock 120

# Solana vault (on-chain; requires an existing user token account and BULK_PRIVATE_KEY)
bulk deposit --mint EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v --amount 1000000 --dry-run
bulk withdraw-intent --mint EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v --amount 1000000 --dry-run
```

Vault amounts are mint base units (`1000000` = 1 USDC). A withdrawal intent
signals a request; it does not settle or transfer tokens. The commands default
to mainnet, support RPC/program overrides, and currently require a local keypair
(Ledger is unsupported). Dry-run only assembles the instruction; remove it to
submit. See [deposit and withdrawal intent](docs/solana-deposit-withdraw-intent.md)
for signing examples, prerequisites, and exact flags.

Set your key via environment variable or flag:

```bash
export BULK_PRIVATE_KEY="your_base58_private_key"
export BULK_API_URL="https://exchange-api.bulk.trade/api/v1"
```

## Documentation

- Solana
  - [Deposit & withdraw intent](docs/solana-deposit-withdraw-intent.md)
- Rust API
  - [WebSocket](docs/rust-ws-api.md)
  - [HTTP](docs/rust-http-api.md)
- Python API
  - [WebSocket](docs/python-ws-api.md)
  - [HTTP](docs/python-http-api.md)
- [Clear sign v1](docs/clear-sign-v1.md)

## License

Licensed under the [Apache License, Version 2.0](LICENSE).

### Rotate controller keys

`bulk rotate <category> <mode> [keys...]` proposes a controller-key update through
the configured protocol admin multisig. Categories are `pythOracle`, `oracle`,
and `liquidator`; modes are `replace` and `append`.

```sh
bulk rotate oracle append <BASE58_PUBKEY>
bulk rotate pythOracle replace <BASE58_PUBKEY>,<BASE58_PUBKEY>
bulk rotate liquidator replace
```

Separate keys with commas or spaces. The script wrapper supports the same format:
`scripts/rotate.sh oracle append <PUBKEY_1>,<PUBKEY_2> -ledger -net testnet`.

An empty `replace` clears the selected set; an empty `append` leaves it unchanged.
The update takes effect when the approved proposal executes. The Rust library
exposes `Rotate`, `RotateCategory`, and `RotateMode`, with `Action::Rotate` at SDK
wire ordinal 70.

## V12 SDK compatibility

This branch targets SDK V12 `093af46a8e`, using automatic signing-schema selection without an explicit transaction version. All 71 action ordinals (0–70) match that release. Added typed startup (`onStart`), rebate allocation (`rebatePoolAllocation`), and controller rotation (`rotate`) actions, plus Rust/Python signing support and native SDK golden vectors. Risk configuration retains V12's loss-policy fields; the omitted `eloss_timescale` now defaults to √6, matching SDK V12.

`bulk user-admin <PUBKEY>` supports `--maxorders N`, `--use-global`, and `--global-maxorders N`; at least one update is required. Omitting `--maxorders` clears the account override, so supply it when retaining a specific account limit. SDK V12 does not have account `disabled`, router rotation, external reports, or the `orderRequests` stream; those belong to V13.

`bulk action-json '<ACTION_JSON>'` (or a JSON/JSON5 filename) submits any supported typed action through the existing administrative authorization flow. Startup is an internal maintenance action and remains subject to server authorization. The Python signer supports the direct V12 administration actions; nested multisig signing follows the same recursive schema selection in Python. Native CLI SDK helpers are pinned to the audited V12 revision.

V12 risk CSV uploads use the native `RiskMatrix` layout and `E[x]`/`E[end]` columns; duration-based V13 `RiskCube` payloads are not used.

## Live maker/taker tests

These opt-in tests fund two fresh accounts, post an ALO bid and ask, and take both
sides using the second account. They verify paired maker/taker fills and cancel
remaining test-account orders. An initially empty book is supported: quotes use
the oracle/mark price, or `BULK_MAKER_TAKER_PRICE`. Use a quiet local market.

```sh
BULK_RUN_LIVE_TESTS=1 PYTHONPATH=crates/api-python python -m pytest -s crates/api-python/tests/test_faucet_maker_taker.py
cargo test -p bulk-client --test faucet_maker_taker -- --ignored --nocapture
```

Both default to local HTTP port 12000, WebSocket port 12001, devnet signatures,
BTC-USD, and size 0.001. Override `BULK_HTTP_URL`, `BULK_WS_URL`,
`BULK_SIGNATURE_DOMAIN`, `BULK_MAKER_TAKER_SYMBOL`, `BULK_MAKER_TAKER_SIZE`,
`BULK_MAKER_TAKER_PRICE`, `BULK_MAKER_TAKER_HALF_SPREAD_BPS` (default 50),
`BULK_MAKER_TAKER_TICK_SIZE` (default 0.1), or `BULK_TEST_TIMEOUT` (default 15 seconds).
