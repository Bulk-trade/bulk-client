//! Live faucet → ALO bid/ask → second-account IOC fills, including an empty book.
//!
//! Run: cargo test -p bulk-client --test faucet_maker_taker -- --ignored --nocapture
//! Uses the same BULK_* environment variables as Python's test_faucet_maker_taker.py.
//! Use a quiet local market: third-party orders can interfere with exact fills.

use bulk_client::api::parts::{Event, HttpConfig, Topic, WSConfig};
use bulk_client::common::{side::Side, tif::TimeInForce};
use bulk_client::msgs::{Fill, LimitOrder};
use bulk_client::parts::make_nonce;
use bulk_client::transaction::{Action, ActionMeta, SignatureDomain, TransactionSigner};
use bulk_client::{BulkHttpClient, BulkWsClient};
use eyre::{ensure, eyre, Result};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::{sleep, timeout};

fn setting(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.into())
}

fn number(name: &str, default: &str) -> Result<f64> {
    let value: f64 = setting(name, default).parse()?;
    ensure!(value.is_finite() && value > 0.0, "invalid {name}");
    Ok(value)
}

fn order(symbol: &str, buy: bool, price: f64, size: f64, tif: TimeInForce) -> Action {
    LimitOrder {
        symbol: symbol.into(),
        is_buy: buy,
        price,
        size,
        tif,
        reduce_only: false,
        iso: false,
        builder_code: None,
        meta: ActionMeta::default(),
    }
    .into()
}

fn filled(
    fills: &Mutex<Vec<Fill>>,
    id: &str,
    symbol: &str,
    maker: bool,
    buy: bool,
    price: f64,
    size: f64,
) -> bool {
    let total: f64 = fills
        .lock()
        .unwrap()
        .iter()
        .filter(|f| {
            f.order_id == id
                && f.symbol == symbol
                && f.is_maker == maker
                && (f.side == Side::Buy) == buy
                && (f.price - price).abs() < 1e-8
        })
        .map(|f| f.size)
        .sum();
    (total - size).abs() < 1e-10
}

#[tokio::test]
#[ignore = "funds fresh accounts and trades on a live local node"]
async fn faucet_maker_taker() -> Result<()> {
    let symbol = setting("BULK_MAKER_TAKER_SYMBOL", "BTC-USD");
    let size = number("BULK_MAKER_TAKER_SIZE", "0.001")?;
    let tick = number("BULK_MAKER_TAKER_TICK_SIZE", "0.1")?;
    let spread = number("BULK_MAKER_TAKER_HALF_SPREAD_BPS", "50")? / 10_000.0;
    ensure!(spread < 1.0, "half spread must be below 10000 bps");
    let deadline = Duration::from_secs_f64(number("BULK_TEST_TIMEOUT", "15")?);
    let domain: SignatureDomain = setting("BULK_SIGNATURE_DOMAIN", "devnet")
        .to_lowercase()
        .parse()?;
    let mut signers = Vec::new();
    let mut http = Vec::new();
    for _ in 0..2 {
        let key = solana_keypair::Keypair::new();
        let signer =
            TransactionSigner::from_private_key(&bs58::encode(key.to_bytes()).into_string())?;
        let client = BulkHttpClient::new(&HttpConfig {
            base_url: setting("BULK_HTTP_URL", "http://localhost:12000/api/v1"),
            signer: Some(signer.clone()),
            signature_domain: Some(domain),
            default_timeout: deadline,
        })?;
        let drip = client.request_faucet(None, None, None).await?;
        ensure!(drip.status == "deposit", "faucet failed: {drip:?}");
        http.push(client);
        signers.push(signer);
    }
    let reference = if std::env::var_os("BULK_MAKER_TAKER_PRICE").is_some() {
        number("BULK_MAKER_TAKER_PRICE", "0")?
    } else {
        let ticker = http[0].get_ticker(&symbol).await?;
        [ticker.oracle_price, ticker.mark_price, ticker.last_price]
            .into_iter()
            .find(|x| x.is_finite() && *x > 0.0)
            .ok_or_else(|| eyre!("no reference price; set BULK_MAKER_TAKER_PRICE"))?
    };
    let bid = ((reference * (1.0 - spread) / tick).floor() * tick * 1e8).round() / 1e8;
    let ask = ((reference * (1.0 + spread) / tick).ceil() * tick * 1e8).round() / 1e8;
    ensure!(bid > 0.0 && bid < ask, "invalid quotes");
    let mut clients: Vec<BulkWsClient> = Vec::new();
    let fills = [
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
    ];
    for (signer, received) in signers.iter().zip(&fills) {
        let connected = BulkWsClient::connect(WSConfig {
            url: setting("BULK_WS_URL", "ws://localhost:12001/"),
            symbols: vec![symbol.clone()],
            signer: Some(signer.clone()),
            signature_domain: Some(domain),
            default_timeout: deadline,
            ..Default::default()
        })
        .await;
        let client = match connected {
            Ok(client) => client,
            Err(error) => {
                for client in &clients {
                    client.shutdown().await;
                }
                return Err(error);
            }
        };
        let received = Arc::clone(received);
        client
            .on(Topic::Fill, move |event| {
                if let Event::Fill(fill) = event {
                    received.lock().unwrap().push(fill.clone());
                }
            })
            .await;
        clients.push(client);
    }
    let maker = &clients[0];
    let taker = &clients[1];
    let result: Result<()> = async {
        timeout(deadline, async {
            while clients.iter().any(|c| c.get_margin().total_margin <= 0.0) {
                sleep(Duration::from_millis(20)).await;
            }
        }).await.map_err(|_| eyre!("funded account snapshots timed out"))?;
        let mut quotes = Vec::new();
        for (buy, price) in [(true, bid), (false, ask)] {
            let response = maker.place_orders(vec![order(&symbol, buy, price, size, TimeInForce::ALO)], None, None).await?;
            ensure!(response.len() == 1 && response[0].status == "resting", "ALO did not rest: {response:?}");
            quotes.push(response[0].order_id.clone().ok_or_else(|| eyre!("missing maker order ID"))?);
        }
        timeout(deadline, async {
            loop {
                let orders = maker.open_orders(Some(&symbol)).await?;
                if quotes.iter().all(|id| orders.iter().any(|o| &o.order_id == id)) { return Ok::<_, eyre::Report>(()); }
                sleep(Duration::from_millis(20)).await;
            }
        }).await.map_err(|_| eyre!("both maker quotes did not appear"))??;
        for (maker_id, maker_buy, price) in [(&quotes[1], false, ask), (&quotes[0], true, bid)] {
            let nonce = make_nonce();
            let mut action = order(&symbol, !maker_buy, price, size, TimeInForce::IOC);
            action.link(ActionMeta { account: signers[1].public_key(), nonce, seqno: 0, hash: None });
            let taker_id = action.hash().to_string();
            let response = taker.place_orders(vec![action], None, Some(nonce)).await?;
            ensure!(response.iter().all(|r| !r.is_error()) && response.iter().any(|r| r.status == "filled" && r.order_id.as_deref() == Some(taker_id.as_str())), "IOC not fully filled: {response:?}");
            timeout(deadline, async {
                while !filled(&fills[0], maker_id, &symbol, true, maker_buy, price, size)
                    || !filled(&fills[1], &taker_id, &symbol, false, !maker_buy, price, size) {
                    sleep(Duration::from_millis(20)).await;
                }
            }).await.map_err(|_| eyre!("paired fills timed out: maker={:?}, taker={:?}", fills[0], fills[1]))?;
        }
        timeout(deadline, async {
            while !maker.open_orders(Some(&symbol)).await?.is_empty() { sleep(Duration::from_millis(20)).await; }
            Ok::<_, eyre::Report>(())
        }).await.map_err(|_| eyre!("filled orders still open"))??;
        println!("PASS {symbol}: two faucet deposits, ALO bid={bid}, ask={ask}, paired fills of {size} on both sides");
        Ok(())
    }.await;
    let mut cleanup = Ok(());
    for client in &clients {
        match client.cancel_all(vec![symbol.clone()], None, None).await {
            Ok(response) if !response.is_error() => {}
            other => {
                cleanup = Err(eyre!("cleanup failed: {other:?}"));
            }
        }
        client.shutdown().await;
    }
    result.and(cleanup)
}
