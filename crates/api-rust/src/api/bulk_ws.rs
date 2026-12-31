//! Bulk Labs WebSocket Trading Client — Actor + Watch architecture.
//!
//! All mutable state lives inside a single [`Actor`] task. The public
//! [`BulkWsClient`] handle is a cheap, cloneable struct that communicates
//! with the actor via:
//!
//! - **`tokio::sync::watch`** for hot-path reads (tickers, prices, margin)
//!   — zero-cost `.borrow()`, no async round-trip.
//! - **`mpsc` command channel** for writes (subscribe, place orders, etc.).
//! - **`oneshot`** for request/response flows (order placement).
//!
//! ```text
//!  ┌──────────────┐         mpsc::channel           ┌───────────────┐
//!  │ BulkWsClient │ ───── Command ────────────────▶ │     Actor     │
//!  │   (handle)   │ ◀──── watch::Receiver ────────  │  (owns state) │
//!  └──────────────┘                                 └───────┬───────┘
//!        │                                                  │
//!        │ oneshot for order responses                      │ tokio::select!
//!        └─────────────────────────────────────────────────▶│◀── ws_read
//! ```
//!
//! # Example
//!
//! ```rust,no_run
//! use bulk_client::*;
//! use bulk_client::common::side::Side;
//! use bulk_client::common::tif::TimeInForce;
//! use bulk_client::transaction::{SignatureDomain, TransactionSigner};
//! use bulk_client::parts::WSConfig;
//!
//! #[tokio::main]
//! async fn main() -> eyre::Result<()> {
//!     let signer = TransactionSigner::from_private_key("your_base58_key")?;
//!
//!     let client = BulkWsClient::connect(WSConfig {
//!         url: "wss://exchange-wss.bulk.trade".into(),
//!         symbols: vec!["BTC-USD".into(), "ETH-USD".into()],
//!         signer: Some(signer),
//!         signature_domain: Some(SignatureDomain::Mainnet),
//!         ..Default::default()
//!     }).await?;
//!
//!     // Zero-cost read — no lock, no channel round-trip
//!     if let Some(ticker) = client.get_ticker("BTC-USD") {
//!         println!("BTC mark price: {}", ticker.mark_price);
//!     }
//!
//!     // Place an order — goes through actor → ws
//!     let resp = client.place_limit_order(
//!         "BTC-USD", Side::Buy, 95_000.0, 0.01,
//!         TimeInForce::GTC, false, None, None,
//!     ).await?;
//!
//!     client.shutdown().await;
//!     Ok(())
//! }
//! ```

// ─────────────────────────────────────────────────────────────────────────────
// Topic enum (mirrors topics.py)
// ─────────────────────────────────────────────────────────────────────────────

use crate::msgs::account::{
    CommissionApproval, Fill, LeverageSetting, Margin, OrderState, PositionInfo,
};
use crate::msgs::responses::Response;
use crate::msgs::subscription::SubscriptionRequest;
use eyre::bail;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::api::parts::command::Command;
use crate::api::parts::config::WSConfig;
use crate::api::parts::{make_nonce, Event, Topic};
use crate::common::side::Side;
use crate::common::tif::TimeInForce;
use crate::msgs::md::{Candle, L2Snapshot, Ticker};
use crate::msgs::{
    ApproveCommissionFee, CancelAll, CancelOrder, LimitOrder, MarketOrder, Price,
    RevokeCommissionFee, DEFAULT_MARKET_SLIPPAGE_BPS,
};
use crate::transaction::{Action, ActionMeta, SignatureDomain, Transaction, TransactionSigner};
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use solana_hash::Hash;
use solana_pubkey::Pubkey;
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::time;
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{protocol::WebSocketConfig, Message},
    MaybeTlsStream, WebSocketStream,
};
use tracing::{debug, error, info, warn};
// ─────────────────────────────────────────────────────────────────────────────
// Snapshot: the full state picture pushed over a single watch channel
// ─────────────────────────────────────────────────────────────────────────────

/// Everything a reader might want, exposed as one cheap clone via `watch`.
/// The actor publishes a new snapshot after every state-mutating message.
#[derive(Debug, Clone, Default, Deserialize)]
#[allow(unused)]
pub struct AccountState {
    pub margin: Margin,
    pub positions: HashMap<String, PositionInfo>,
    pub open_orders: HashMap<String, OrderState>,
    /// An order update or the snapshot's orders could not be decoded.
    /// Wait for a complete snapshot before relying on these orders.
    #[serde(skip)]
    pub open_orders_stale: bool,
    pub leverage_settings: HashMap<String, LeverageSetting>,
    pub commission_approvals: Vec<CommissionApproval>,
}

// ═════════════════════════════════════════════════════════════════════════════
// Event callback
// ═════════════════════════════════════════════════════════════════════════════

/// User-supplied callback. Receives the raw JSON payload for the topic.
/// Runs synchronously inside the actor loop — keep it fast or spawn.
#[allow(unused)]
pub type EventHandler = Box<dyn Fn(&Event) + Send + Sync>;

// ═════════════════════════════════════════════════════════════════════════════
// BulkWsClient  —  the public handle (cheap clone, no locks)
// ═════════════════════════════════════════════════════════════════════════════

/// Cloneable client handle.
///
/// - **Hot reads** (ticker, price, margin): `watch::Receiver::borrow()` — zero
///   async overhead, just a ref-counted pointer swap.
/// - **Writes** (subscribe, place orders): go through the `mpsc` command
///   channel to the actor, which serializes all mutations.
/// - **Cold reads** (open orders list): round-trip through the actor via
///   `oneshot` — still fast, but async.
#[allow(unused)]
#[derive(Clone)]
pub struct BulkWsClient {
    // Command channel to the actor
    cmd_tx: mpsc::Sender<Command>,
    // Event handlers
    handlers: Arc<Mutex<HashMap<Topic, Vec<EventHandler>>>>,

    // ── Watch receivers (hot-path, lock-free) ──────────────────────────
    /// Per-symbol ticker snapshots.
    ticker_rx: watch::Receiver<HashMap<String, Ticker>>,
    /// Consolidated account state (margin, positions, orders, leverage).
    account_rx: watch::Receiver<AccountState>,

    // ── Config carried on the handle for convenience ───────────────────
    signer: Option<TransactionSigner>,
    signature_domain: Option<SignatureDomain>,
    default_timeout: Duration,

    // Monotonic request ID (atomic — no lock needed)
    next_request_id: std::sync::Arc<std::sync::atomic::AtomicU64>,

    // Actor join handle (held in Arc so Clone works)
    actor_handle: std::sync::Arc<tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,

    /// `true` while the WebSocket actor is running.  Flipped to `false` the
    /// moment the actor begins disconnect teardown.  Cheap sync check, no await.
    connected: Arc<AtomicBool>,

    /// Fires once (with the disconnect reason) when the actor exits.
    /// Clone a receiver via [`BulkWsClient::subscribe_disconnect`] so that
    /// any spawned task can unblock immediately on connection loss.
    disconnect_tx: broadcast::Sender<String>,
}

#[allow(unused)]
impl BulkWsClient {
    // ─────────────────────────────────────────────────────────────────────
    // Construction + connection
    // ─────────────────────────────────────────────────────────────────────

    /// Connect to the exchange and spawn the actor task.
    /// Returns immediately once the WebSocket handshake succeeds.
    ///
    /// # Arguments
    /// - `config`: web socket config
    pub async fn connect(config: WSConfig) -> eyre::Result<Self> {
        Self::connect_with_event_capacity(config, 32768).await
    }

    async fn connect_with_event_capacity(config: WSConfig, capacity: usize) -> eyre::Result<Self> {
        if config.signer.is_some() && config.signature_domain.is_none() {
            bail!("signature domain is required when a WebSocket signer is configured");
        }
        info!("Connecting to {}", config.url);
        let ws_config = WebSocketConfig {
            max_message_size: config.max_message_size,
            max_frame_size: config.max_frame_size,
            ..Default::default()
        };
        let (ws_stream, _) = connect_async_with_config(&config.url, Some(ws_config), false).await?;
        let (ws_write, ws_read) = ws_stream.split();
        info!("Connected to Bulk Exchange WebSocket");

        // Watch channels
        let (ticker_tx, ticker_rx) = watch::channel(HashMap::new());
        let (account_tx, account_rx) = watch::channel(AccountState::default());

        // Command channel (bounded — back-pressure if actor falls behind)
        let (cmd_tx, cmd_rx) = mpsc::channel::<Command>(512);

        // Shared handler map between the dispatch task and BulkWsClient (for on() registration)
        let handlers: Arc<Mutex<HashMap<Topic, Vec<EventHandler>>>> = Arc::default();
        let handlers_task = Arc::clone(&handlers);
        let (event_tx, mut event_rx) = mpsc::channel::<(Topic, Event)>(capacity);

        tokio::spawn(async move {
            while let Some((topic, event)) = event_rx.recv().await {
                let map = handlers_task.lock().unwrap();
                if let Some(hs) = map.get(&topic) {
                    for h in hs {
                        h(&event);
                    }
                }
            }
        });

        // Build actor
        let connected = Arc::new(AtomicBool::new(true));
        let (disconnect_tx, _) = broadcast::channel::<String>(4);

        let actor = Actor {
            ws_write,
            event_tx,
            cmd_rx,
            ticker_tx,
            account_tx,
            tickers: HashMap::new(),
            prices: HashMap::new(),
            account_state: AccountState::default(),
            pending: HashMap::new(),
            subscriptions: Vec::new(),
            connected: Arc::clone(&connected),
            disconnect_tx: disconnect_tx.clone(),
        };

        // Default subscriptions (same as Python __init__)
        let mut initial_subs = Vec::new();
        if config.track_account {
            if let Some(ref signer) = config.signer {
                let pk_str = signer.public_key_b58();
                initial_subs.push(SubscriptionRequest::new(
                    "account",
                    json!({ "user": pk_str }),
                ));
            }
        }
        if config.track_ticker {
            for sym in &config.symbols {
                initial_subs.push(SubscriptionRequest::new("ticker", json!({ "symbol": sym })));
            }
        }

        // Spawn actor
        let actor_handle = tokio::spawn(actor.run(ws_read, initial_subs));

        Ok(Self {
            cmd_tx,
            handlers,
            ticker_rx,
            account_rx,
            signer: config.signer,
            signature_domain: config.signature_domain,
            default_timeout: config.default_timeout,
            next_request_id: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1)),
            actor_handle: std::sync::Arc::new(tokio::sync::Mutex::new(Some(actor_handle))),
            connected,
            disconnect_tx,
        })
    }

    /// Returns `true` if the WebSocket actor is still running.
    ///
    /// This is a cheap, lock-free check — safe to call in hot loops.
    /// Once it returns `false` you must call [`BulkWsClient::connect`] again
    /// to establish a new connection.
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    // ─────────────────────────────────────────────────────────────────────
    // Hot-path reads (zero-cost — no async, no lock)
    // ─────────────────────────────────────────────────────────────────────

    /// Get latest ticker for `symbol`, or `None` if not yet received.
    ///
    /// # Arguments
    /// - `symbol`: symbol to retrieve for
    ///
    /// # Returns
    /// - current ticker if available
    pub fn get_ticker(&self, symbol: &str) -> Option<Ticker> {
        self.ticker_rx.borrow().get(symbol).cloned()
    }

    /// Get Latest mark price for `symbol`.
    ///
    /// # Arguments
    /// - `symbol`: symbol to retrieve for
    ///
    /// # Returns
    /// - current price if available
    pub fn get_price(&self, symbol: &str) -> Option<f64> {
        self.ticker_rx.borrow().get(symbol).map(|x| x.mark_price)
    }

    /// All current tickers, keyed by symbol.
    ///
    /// # Returns
    /// - all current tickers
    pub fn get_tickers(&self) -> HashMap<String, Ticker> {
        self.ticker_rx.borrow().clone()
    }

    /// Get Current account margin.
    pub fn get_margin(&self) -> Margin {
        self.account_rx.borrow().margin.clone()
    }

    /// Get current position for `symbol`.
    ///
    /// # Arguments
    /// - `symbol`: symbol to retrieve for
    ///
    /// # Returns
    /// - current position for symbol if available
    pub fn get_position(&self, symbol: &str) -> Option<PositionInfo> {
        self.account_rx.borrow().positions.get(symbol).cloned()
    }

    /// Get all positions.
    pub fn get_positions(&self) -> HashMap<String, PositionInfo> {
        self.account_rx.borrow().positions.clone()
    }

    /// Current leverage setting for `symbol`.
    ///
    /// # Arguments
    /// - `symbol`: symbol to retrieve for
    ///
    /// # Returns
    /// - current leverage if available
    pub fn get_leverage(&self, symbol: &str) -> Option<f64> {
        self.account_rx
            .borrow()
            .leverage_settings
            .get(symbol)
            .map(|l| l.leverage)
    }

    // ───── Connection Lifecycle ─────────────────────────────────────────────────────────────

    /// Shut down the actor and close the WebSocket.
    pub async fn shutdown(&self) {
        let _ = self.cmd_tx.send(Command::Shutdown).await;
        if let Some(h) = self.actor_handle.lock().await.take() {
            let _ = h.await;
        }
    }

    /// Wait for the actor to exit (e.g. on disconnect / error).
    pub async fn closed(&self) {
        if let Some(h) = self.actor_handle.lock().await.take() {
            let _ = h.await;
        }
    }

    // ─────────────────────────────────────────────────────────────────────
    // Async reads that wait for changes
    // ─────────────────────────────────────────────────────────────────────

    /// Block until any ticker changes, then return the updated map.
    pub async fn wait_tickers_changed(&mut self) -> eyre::Result<HashMap<String, Ticker>> {
        self.ticker_rx.changed().await?;
        Ok(self.ticker_rx.borrow().clone())
    }

    /// Block until account state changes (margin, positions, orders, leverage).
    pub async fn wait_account_changed(&mut self) -> eyre::Result<AccountState> {
        self.account_rx.changed().await?;
        Ok(self.account_rx.borrow().clone())
    }

    /// Mark the current account publication seen, then wait for a later one.
    ///
    /// Unlike [`Self::wait_account_changed`], this skips any unread publication.
    /// The boundary is when this future is first polled. A later publication
    /// does not acknowledge a particular transaction; quiet accounts may not
    /// publish again, so callers should apply a timeout when needed.
    pub async fn wait_next_account_update(&mut self) -> eyre::Result<AccountState> {
        self.account_rx.borrow_and_update();
        self.account_rx.changed().await?;
        Ok(self.account_rx.borrow().clone())
    }

    // ─────────────────────────────────────────────────────────────────────
    // Cold reads (round-trip through actor)
    // ─────────────────────────────────────────────────────────────────────

    /// Open orders, optionally filtered by symbol.
    /// Returns an error until a fresh snapshot if an invalid update could not
    /// be reported through the callback queue.
    ///
    /// # Arguments
    /// - `symbol`: optional symbol to retrieve for
    ///
    /// # Returns
    /// - current orders or order status
    pub async fn open_orders(&self, symbol: Option<&str>) -> eyre::Result<Vec<OrderState>> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::GetOrders {
                symbol: symbol.map(Into::into),
                respond: tx,
            })
            .await
            .map_err(|_| eyre::eyre!("actor gone"))?;
        rx.await?
    }

    // ─────────────────────────────────────────────────────────────────────
    // Order placement
    // ─────────────────────────────────────────────────────────────────────

    /// Place one or more actions (limit, market, cancel, cancel-all).
    /// Signs the bundle, sends through the actor, and awaits the exchange
    /// response with the configured timeout.
    ///
    /// # Arguments
    /// - `actions`: list of orders, cancels, etc
    /// - `nonce`: nonce to be used
    ///
    /// # Returns
    /// - list of responses
    pub async fn place_orders(
        &self,
        actions: Vec<Action>,
        account: Option<Pubkey>,
        nonce: Option<u64>,
    ) -> eyre::Result<Vec<Response>> {
        let signer = self
            .signer
            .as_ref()
            .ok_or_else(|| eyre::eyre!("Private key required for trading operations"))?;

        let account = if let Some(account) = account {
            account
        } else {
            signer.public_key()
        };

        let nonce = nonce.unwrap_or_else(make_nonce);
        let pk = signer.public_key();

        // Build + sign the transaction
        let mut tx = Transaction {
            actions,
            nonce,
            account,
            signer: signer.public_key(),
            signature: Default::default(),
        };
        tx.sign(
            signer,
            self.signature_domain
                .ok_or_else(|| eyre::eyre!("signature domain is required for signed requests"))?,
        )?;

        let request_id = self
            .next_request_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        // Build JSON body via tx serialization
        let body = serde_json::to_string(&tx)?;
        let json = format!(
            r#"{{"method":"post","request":{{"type":"action","payload":{}}},"id":{}}}"#,
            body, request_id
        );

        let (resp_tx, resp_rx) = oneshot::channel();

        self.cmd_tx
            .send(Command::Tx {
                request_id,
                json,
                respond: resp_tx,
            })
            .await
            .map_err(|_| eyre::eyre!("client is disconnected — call connect() to reconnect"))?;

        match time::timeout(self.default_timeout, resp_rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => bail!("response channel dropped"),
            Err(_) => bail!("order request {request_id} timed out"),
        }
    }

    /// Send oracle price updates and return the exchange's responses.
    ///
    /// Waits for the exchange to acknowledge the transaction so that any
    /// rejection (e.g. invalid price, authorisation failure) is surfaced to
    /// the caller rather than silently dropped.
    ///
    /// # Arguments
    /// - `actions`: list of oracle price updates
    /// - `account`: optional override for the signing account
    /// - `nonce`: optional nonce override; a fresh one is generated when `None`
    ///
    /// # Returns
    /// - `Ok(responses)` — one [`Response`] per submitted price; callers should
    ///   inspect each entry with [`Response::is_error`] to detect rejections.
    /// - `Err(_)` — transport-level failure (send error, timeout, dropped channel).
    pub async fn update_oracle(
        &self,
        actions: Vec<Price>,
        account: Option<Pubkey>,
        nonce: Option<u64>,
    ) -> eyre::Result<Vec<Response>> {
        let signer = self
            .signer
            .as_ref()
            .ok_or_else(|| eyre::eyre!("Private key required for trading operations"))?;

        let account = if let Some(account) = account {
            account
        } else {
            signer.public_key()
        };

        let nonce = nonce.unwrap_or_else(make_nonce);

        // Build + sign the transaction
        let mut tx = Transaction {
            actions: actions.into_iter().map(Into::into).collect(),
            nonce,
            account,
            signer: signer.public_key(),
            signature: Default::default(),
        };
        tx.sign(
            signer,
            self.signature_domain
                .ok_or_else(|| eyre::eyre!("signature domain is required for signed requests"))?,
        )?;

        self.submit_transaction(tx).await
    }

    /// Submit an already signed transaction and await the exchange response.
    ///
    /// # Arguments
    /// * `tx` - Signed transaction whose actions and nonce are owned by the caller.
    ///
    /// # Returns
    /// Exchange responses, or a serialization, transport, timeout, or exchange error.
    pub async fn submit_transaction(&self, tx: Transaction) -> eyre::Result<Vec<Response>> {
        let request_id = self
            .next_request_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        // Build JSON body via tx serialization
        let body = serde_json::to_string(&tx)?;
        let json = format!(
            r#"{{"method":"post","request":{{"type":"action","payload":{}}},"id":{}}}"#,
            body, request_id
        );

        let (resp_tx, resp_rx) = oneshot::channel();

        self.cmd_tx
            .send(Command::Tx {
                request_id,
                json,
                respond: resp_tx,
            })
            .await
            .map_err(|_| eyre::eyre!("client is disconnected — call connect() to reconnect"))?;

        match time::timeout(self.default_timeout, resp_rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => bail!("oracle update response channel dropped"),
            Err(_) => bail!("oracle update request {request_id} timed out"),
        }
    }

    // ── Convenience wrappers ─────────────────────────────────────────────

    /// Place limit order
    ///
    /// # Arguments
    /// - `symbol`: which market to execute in
    /// - `side`: buy or sell
    /// - `price`: limit price
    /// - `size`: order size
    /// - `tif`: time in force
    /// - `reduce_only`: true if order is reduce only
    ///
    /// # Returns
    /// - response for order placement
    pub async fn place_limit_order(
        &self,
        symbol: &str,
        side: Side,
        price: f64,
        size: f64,
        tif: TimeInForce,
        reduce_only: bool,
        account: Option<Pubkey>,
        nonce: Option<u64>,
    ) -> eyre::Result<Response> {
        let signer = self
            .signer
            .as_ref()
            .ok_or_else(|| eyre::eyre!("Private key required for trading operations"))?;

        let account = if let Some(account) = account {
            account
        } else {
            signer.public_key()
        };

        let nonce = nonce.unwrap_or_else(make_nonce);
        let order = LimitOrder {
            symbol: Arc::from(symbol),
            is_buy: side == Side::Buy,
            price,
            size,
            tif,
            reduce_only,
            iso: false,
            builder_code: None,
            meta: ActionMeta {
                account,
                nonce,
                seqno: 0,
                hash: None,
            },
        };
        let resps = self.place_orders(vec![order.into()], None, None).await?;
        resps
            .into_iter()
            .next()
            .ok_or_else(|| eyre::eyre!("empty response"))
    }

    /// Submit a sweep parent; omitted slippage uses the security setting.
    /// Security notional, projected slice, exposure and order-count checks run on the server.
    pub async fn place_sweep_algo_order(
        &self,
        order: crate::msgs::SweepAlgoOrder,
        account: Option<Pubkey>,
        nonce: Option<u64>,
    ) -> eyre::Result<Response> {
        order.validate()?;
        self.place_orders(vec![order.into()], account, nonce)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| eyre::eyre!("empty response"))
    }

    /// Submit a twap parent; omitted slippage uses the security setting.
    /// Security notional, projected slice, exposure and order-count checks run on the server.
    pub async fn place_twap_algo_order(
        &self,
        order: crate::msgs::TWAPAlgoOrder,
        account: Option<Pubkey>,
        nonce: Option<u64>,
    ) -> eyre::Result<Response> {
        order.validate()?;
        self.place_orders(vec![order.into()], account, nonce)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| eyre::eyre!("empty response"))
    }

    /// Place market order
    ///
    /// # Arguments
    /// - `symbol`: which market to execute in
    /// - `side`: buy or sell
    /// - `size`: order size
    /// - `reduce_only`: true if order is reduce only
    /// - `slippage`: maximum adverse execution in basis points, defaulting to 100
    ///
    /// # Returns
    /// - response for order placement
    pub async fn place_market_order(
        &self,
        symbol: &str,
        side: Side,
        size: f64,
        reduce_only: bool,
        account: Option<Pubkey>,
        nonce: Option<u64>,
        slippage: Option<f64>,
    ) -> eyre::Result<Response> {
        let signer = self
            .signer
            .as_ref()
            .ok_or_else(|| eyre::eyre!("Private key required for trading operations"))?;

        let account = if let Some(account) = account {
            account
        } else {
            signer.public_key()
        };

        let nonce = nonce.unwrap_or_else(make_nonce);
        let order = MarketOrder {
            symbol: Arc::from(symbol),
            is_buy: side == Side::Buy,
            size,
            reduce_only,
            iso: false,
            builder_code: None,
            slippage: Some(slippage.unwrap_or(DEFAULT_MARKET_SLIPPAGE_BPS)),
            meta: ActionMeta {
                account,
                nonce,
                seqno: 0,
                hash: None,
            },
        };

        let resps = self.place_orders(vec![order.into()], None, None).await?;
        resps
            .into_iter()
            .next()
            .ok_or_else(|| eyre::eyre!("empty response"))
    }

    /// Cancel order
    ///
    /// # Arguments
    /// - `symbol`: which market to execute in
    /// - `order_id`: order ID to cancel
    ///
    /// # Returns
    /// - response for order cancel
    pub async fn cancel_order(
        &self,
        symbol: &str,
        order_id: &str,
        account: Option<Pubkey>,
        nonce: Option<u64>,
    ) -> eyre::Result<Response> {
        let signer = self
            .signer
            .as_ref()
            .ok_or_else(|| eyre::eyre!("Private key required for trading operations"))?;

        let account = if let Some(account) = account {
            account
        } else {
            signer.public_key()
        };

        let nonce = nonce.unwrap_or_else(make_nonce);
        let cancel = CancelOrder {
            symbol: symbol.to_string(),
            oid: Hash::from_str(&order_id)?,
            meta: ActionMeta {
                account,
                nonce,
                seqno: 0,
                hash: None,
            },
        };

        let resps = self.place_orders(vec![cancel.into()], None, None).await?;
        resps
            .into_iter()
            .next()
            .ok_or_else(|| eyre::eyre!("empty response"))
    }

    /// Cancel all order
    ///
    /// # Arguments
    /// - `symbols`: which symbols to cancel
    ///
    /// # Returns
    /// - response for order cancel
    pub async fn cancel_all(
        &self,
        symbols: Vec<String>,
        account: Option<Pubkey>,
        nonce: Option<u64>,
    ) -> eyre::Result<Response> {
        let signer = self
            .signer
            .as_ref()
            .ok_or_else(|| eyre::eyre!("Private key required for trading operations"))?;

        let account = if let Some(account) = account {
            account
        } else {
            signer.public_key()
        };

        let nonce = nonce.unwrap_or_else(make_nonce);
        let cancel = CancelAll {
            symbols,
            meta: ActionMeta {
                account,
                nonce,
                seqno: 0,
                hash: None,
            },
        };
        let resps = self.place_orders(vec![cancel.into()], None, None).await?;
        resps
            .into_iter()
            .next()
            .ok_or_else(|| eyre::eyre!("empty response"))
    }

    /// Approve a builder-code recipient for routed orders.
    ///
    /// Builder codes are encoded as builder-code fees on the wire.
    pub async fn approve_builder_code(
        &self,
        to: Pubkey,
        fee: u8,
        account: Option<Pubkey>,
        nonce: Option<u64>,
    ) -> eyre::Result<Response> {
        let signer = self
            .signer
            .as_ref()
            .ok_or_else(|| eyre::eyre!("Private key required for trading operations"))?;

        let account = if let Some(account) = account {
            account
        } else {
            signer.public_key()
        };

        let nonce = nonce.unwrap_or_else(make_nonce);
        let action = ApproveCommissionFee {
            to,
            max_fee: fee,
            meta: ActionMeta {
                account,
                nonce,
                seqno: 0,
                hash: None,
            },
        };

        let resps = self.place_orders(vec![action.into()], None, None).await?;
        resps
            .into_iter()
            .next()
            .ok_or_else(|| eyre::eyre!("empty response"))
    }

    /// Revoke a builder-code recipient approval.
    pub async fn revoke_builder_code(
        &self,
        to: Pubkey,
        account: Option<Pubkey>,
        nonce: Option<u64>,
    ) -> eyre::Result<Response> {
        let signer = self
            .signer
            .as_ref()
            .ok_or_else(|| eyre::eyre!("Private key required for trading operations"))?;

        let account = if let Some(account) = account {
            account
        } else {
            signer.public_key()
        };

        let nonce = nonce.unwrap_or_else(make_nonce);
        let action = RevokeCommissionFee {
            to,
            meta: ActionMeta {
                account,
                nonce,
                seqno: 0,
                hash: None,
            },
        };

        let resps = self.place_orders(vec![action.into()], None, None).await?;
        resps
            .into_iter()
            .next()
            .ok_or_else(|| eyre::eyre!("empty response"))
    }

    // ─────────────────────────────────────────────────────────────────────
    // Subscriptions
    // ─────────────────────────────────────────────────────────────────────

    /// Subscribe to disconnect notifications.
    ///
    /// The returned receiver fires exactly once, carrying the human-readable
    /// disconnect reason, when the actor exits for any reason (server close,
    /// network error, or explicit [`shutdown`]).
    ///
    /// Use this as a *poison pill* for any tasks you spawned that should stop
    /// when the connection is lost:
    ///
    /// ```text
    /// let mut rx = client.subscribe_disconnect();
    /// tokio::spawn(async move {
    ///     let _ = rx.recv().await; // blocks until disconnect
    ///     // clean up your task here
    /// });
    /// ```
    pub fn subscribe_disconnect(&self) -> broadcast::Receiver<String> {
        self.disconnect_tx.subscribe()
    }

    /// Subscribe to ticker for `symbol`.
    ///
    /// # Arguments
    /// - `symbol`: symbol to subscrive to
    pub async fn subscribe_ticker(&self, symbol: &str) -> eyre::Result<()> {
        self.subscribe(vec![SubscriptionRequest::new(
            "ticker",
            json!({ "symbol": symbol }),
        )])
        .await
    }

    /// Subscribe to fills for `symbol`.
    ///
    /// # Arguments
    /// - `symbols`: list of symbol to subscribe to
    pub async fn subscribe_trades(&self, symbols: &[&str]) -> eyre::Result<()> {
        let subs = symbols
            .iter()
            .map(|s| SubscriptionRequest::new("trades", json!({ "symbol": s })))
            .collect();
        self.subscribe(subs).await
    }

    /// Subscribe to live outbound order requests across all instruments.
    ///
    /// # Returns
    /// An error if the subscription cannot be queued. No historical snapshot is sent.
    pub async fn subscribe_order_requests(&self) -> eyre::Result<()> {
        self.subscribe(vec![SubscriptionRequest::new("orderRequests", json!({}))])
            .await
    }

    /// Subscribe to L2 snapshots for `symbol`.
    ///
    /// # Arguments
    /// - `symbol`: symbol to subscribe to
    pub async fn subscribe_l2_snapshot(
        &self,
        symbol: &str,
        nlevels: Option<u32>,
    ) -> eyre::Result<()> {
        let mut params = json!({ "symbol": symbol });
        if let Some(n) = nlevels {
            params["nlevels"] = json!(n);
        }
        self.subscribe(vec![SubscriptionRequest::new("l2Snapshot", params)])
            .await
    }

    /// Subscribe to L2 deltas for `symbol`.
    ///
    /// # Arguments
    /// - `symbol`: symbol to subscribe to
    pub async fn subscribe_l2_delta(&self, symbol: &str) -> eyre::Result<()> {
        self.subscribe(vec![SubscriptionRequest::new(
            "l2Delta",
            json!({ "symbol": symbol }),
        )])
        .await
    }

    /// Subscribe to candles for `symbol`.
    ///
    /// # Arguments
    /// - `symbol`: symbol to subscribe to
    /// - `interval`: bar period ("1min", "5min", ...)
    pub async fn subscribe_candles(&self, symbol: &str, interval: &str) -> eyre::Result<()> {
        self.subscribe(vec![SubscriptionRequest::new(
            "candle",
            json!({ "symbol": symbol, "interval": interval }),
        )])
        .await
    }

    // ─────────────────────────────────────────────────────────────────────
    // Event handlers
    // ─────────────────────────────────────────────────────────────────────

    /// Register a callback for a topic. The callback runs synchronously
    /// inside the actor loop — keep it fast or `tokio::spawn` from within.
    ///
    /// # Argument
    /// - `topic`: topic to subscribe to
    /// - `handler`: callback for topic
    pub async fn on(&self, topic: Topic, handler: impl Fn(&Event) + Send + Sync + 'static) {
        self.handlers
            .lock()
            .unwrap()
            .entry(topic)
            .or_default()
            .push(Box::new(handler));
    }

    // ───── Internal Subscription Helpers ────────────────────────────────────────────────────

    /// Subscribe list of subscription requests
    ///
    /// # Arguments
    /// - `subs`: subscription list
    async fn subscribe(&self, subs: Vec<SubscriptionRequest>) -> eyre::Result<()> {
        self.cmd_tx
            .send(Command::Subscribe(subs))
            .await
            .map_err(|_| eyre::eyre!("actor gone"))?;
        Ok(())
    }
}

// ═════════════════════════════════════════════════════════════════════════════
// Actor — owns all mutable state, runs in a single task
// ═════════════════════════════════════════════════════════════════════════════

type WsWriter = SplitSink<WebSocketStream<MaybeTlsStream<TcpStream>>, Message>;
type WsReader = futures_util::stream::SplitStream<WebSocketStream<MaybeTlsStream<TcpStream>>>;

struct Actor {
    // WebSocket write half
    ws_write: WsWriter,
    // Event sender
    event_tx: mpsc::Sender<(Topic, Event)>,

    // Inbound commands from the client handle
    cmd_rx: mpsc::Receiver<Command>,

    // ── Watch senders (actor pushes, clients read) ─────────────────────
    ticker_tx: watch::Sender<HashMap<String, Ticker>>,
    account_tx: watch::Sender<AccountState>,

    // ── Owned state (no locks) ─────────────────────────────────────────
    tickers: HashMap<String, Ticker>,
    prices: HashMap<String, f64>,
    account_state: AccountState,
    pending: HashMap<u64, (String, oneshot::Sender<eyre::Result<Vec<Response>>>)>,

    // Subscription log (for reconnection replay)
    subscriptions: Vec<SubscriptionRequest>,

    // ── Disconnect signalling ─────────────────────────────────────────────
    /// Shared flag — flipped to `false` before the `Disconnected` event fires.
    connected: Arc<AtomicBool>,
    /// Broadcast once with the disconnect reason when the actor exits.
    disconnect_tx: broadcast::Sender<String>,
}

impl Actor {
    /// Run loop
    async fn run(mut self, mut ws_read: WsReader, initial_subs: Vec<SubscriptionRequest>) {
        // Send initial subscriptions
        if !initial_subs.is_empty() {
            if let Err(e) = self.send_subscribe(&initial_subs).await {
                error!("Initial subscription failed: {e}");
                return;
            }
            self.subscriptions = initial_subs;
        }

        // Emit Connected so handlers can react immediately.
        self.emit(Topic::Status, &Event::Connected);

        // Use a labelled loop so every exit path carries an explicit reason.
        let disconnect_reason: String = 'actor: loop {
            tokio::select! {
                // Inbound WebSocket message
                msg = ws_read.next() => {
                    match msg {
                        Some(Ok(Message::Text(text))) => {
                            debug!("msg {}: {}", text.len(), &text[0..512.min(text.len())]);
                            match serde_json::from_str::<Value>(&text) {
                                Ok(data) => self.handle_message(data, &text).await,
                                Err(e) => error!("JSON decode error: {e}"),
                            }
                        }
                        Some(Ok(Message::Close(_))) => {
                            warn!("WebSocket closed by server");
                            break 'actor "server closed the connection".into();
                        }
                        Some(Err(e)) => {
                            error!("WebSocket read error: {e}");
                            break 'actor format!("WebSocket read error: {e}");
                        }
                        None => {
                            warn!("WebSocket stream ended");
                            break 'actor "WebSocket stream ended".into();
                        }
                        _ => {} // Ping/Pong handled by tungstenite
                    }
                }

                // Command from client handle
                cmd = self.cmd_rx.recv() => {
                    match cmd {
                        Some(Command::Subscribe(subs)) => {
                            if let Err(e) = self.send_subscribe(&subs).await {
                                error!("Subscription send error: {e}");
                            }
                            self.subscriptions.extend(subs);
                        }

                        Some(Command::Tx { request_id, json, respond }) => {
                            self.pending.insert(request_id, (json.clone(), respond));
                            if let Err(e) = self.ws_send_text(&json).await {
                                error!("Order send error: {e}");
                                if let Some((request, tx)) = self.pending.remove(&request_id) {
                                    let _ = tx.send(Err(eyre::eyre!(
                                        "request failed: {e}; request: {request}"
                                    )));
                                }
                            }
                        }

                        Some(Command::AsyncTx { json}) => {
                            if let Err(e) = self.ws_send_text(&json).await {
                                error!("Order send error: {e}");
                            }
                        }

                        Some(Command::SendRaw(json)) => {
                            if let Err(e) = self.ws_send_text(&json).await {
                                error!("Raw send error: {e}");
                            }
                        }

                        Some(Command::GetOrders { symbol, respond }) => {
                            if self.account_state.open_orders_stale {
                                let _ = respond.send(Err(eyre::eyre!(
                                    "order update lost; refresh the account snapshot before using open orders"
                                )));
                                continue;
                            }
                            let orders = match symbol {
                                Some(s) => self.account_state.open_orders
                                    .values()
                                    .filter(|o| o.symbol == s)
                                    .cloned()
                                    .collect(),
                                None => self.account_state.open_orders.values().cloned().collect(),
                            };
                            let _ = respond.send(Ok(orders));
                        }

                        Some(Command::Shutdown) | None => {
                            info!("Actor shutting down (requested)");
                            break 'actor "shutdown requested".into();
                        }
                    }
                }
            }
        }; // end 'actor loop

        self.handle_disconnect(disconnect_reason).await;
    }

    /// Shared teardown called from every exit path in `run()`.
    ///
    /// Order of operations:
    /// 1. Flip `connected` flag so callers see `is_connected() == false` immediately.
    /// 2. Fail every in-progress `place_orders` that is waiting on a oneshot response.
    /// 3. Emit `Event::Disconnected` on `Topic::Status` so registered handlers fire.
    /// 4. Broadcast the reason string to all `subscribe_disconnect()` receivers
    ///    — this is the poison pill for any other spawned tasks.
    /// 5. Close the WebSocket write half.
    async fn handle_disconnect(&mut self, reason: String) {
        // 1. Mark disconnected — visible to all handles immediately.
        self.connected.store(false, Ordering::Release);

        // 2. Fail every pending order response.
        let err_msg = format!("disconnected: {reason}");
        for (_, (request, tx)) in self.pending.drain() {
            let _ = tx.send(Err(eyre::eyre!("{err_msg}; request: {request}")));
        }

        // 3. Emit the Disconnected event to registered handlers.
        self.emit(Topic::Status, &Event::Disconnected(reason.clone()));

        // 4. Broadcast reason as poison pill (best-effort; ignore no-receivers).
        let _ = self.disconnect_tx.send(reason.clone());

        // 5. Close WS write half (ignore error — connection may already be gone).
        let _ = self.ws_write.close().await;

        info!("Actor stopped: {reason}");
    }

    // ─────────────────────────────────────────────────────────────────────
    // Message dispatch
    // ─────────────────────────────────────────────────────────────────────

    async fn handle_message(&mut self, data: Value, json: &str) {
        let msg_type = data["type"].as_str().unwrap_or("");

        match msg_type {
            "subscriptionResponse" => {
                info!(
                    "Subscription confirmed: {:?}",
                    data["topics"].as_array().map(|a| a.len())
                );
            }

            "ticker" => {
                let ticker_v = &data["data"]["ticker"];
                if let Ok(ticker) = serde_json::from_value::<Ticker>(ticker_v.clone()) {
                    self.prices.insert(ticker.symbol.clone(), ticker.mark_price);
                    self.tickers.insert(ticker.symbol.clone(), ticker.clone());

                    // Push watch updates
                    let _ = self.ticker_tx.send(self.tickers.clone());

                    self.emit(Topic::Ticker, &Event::Ticker(ticker.clone()));
                    debug!("Ticker: {} mark={:.2}", ticker.symbol, ticker.mark_price);
                } else {
                    error!("Could not parse ticker event: {:?}", ticker_v);
                }
            }

            "orderRequests" => {
                match serde_json::from_value::<Vec<crate::msgs::OrderRequest>>(
                    data["data"]["requests"].clone(),
                ) {
                    Ok(requests) => {
                        self.emit(Topic::OrderRequests, &Event::OrderRequests(requests))
                    }
                    Err(error) => error!("Could not parse order requests: {error}"),
                }
            }

            "trades" => {
                if let Ok(trades) = serde_json::from_value::<Vec<Fill>>(data["data"].clone()) {
                    self.emit(Topic::Trades, &Event::Trades(trades));
                } else {
                    error!("Could not parse trades event: {:?}", data["data"]);
                }
            }

            "l2Snapshot" => {
                if let Ok(l2_snapshot) =
                    serde_json::from_value::<L2Snapshot>(data["data"]["book"].clone())
                {
                    self.emit(Topic::L2Snapshot, &Event::L2Snapshot(l2_snapshot));
                } else {
                    error!("Could not parse l2_snapshot event: msg: {:?}", data["data"]);
                }
            }

            "l2Delta" => {
                if let Ok(l2_delta) =
                    serde_json::from_value::<L2Snapshot>(data["data"]["book"].clone())
                {
                    self.emit(Topic::L2Delta, &Event::L2Delta(l2_delta));
                } else {
                    error!("Could not parse l2_delta event: {:?}", data["data"]);
                }
            }

            "candle" => {
                if let Ok(candle) = serde_json::from_value::<Candle>(data["data"].clone()) {
                    self.emit(Topic::Candle, &Event::Candle(candle));
                } else {
                    error!("Could not parse candle event: {:?}", data["data"]);
                }
            }

            "account" => {
                self.handle_account(&data["data"]).await;
            }

            "post" => {
                self.handle_post_response(&data, json);
            }

            other => {
                debug!("Unhandled message type: {other}");
            }
        }
    }

    // ─────────────────────────────────────────────────────────────────────
    // Account updates
    // ─────────────────────────────────────────────────────────────────────

    fn valid_order_ids(orders: &[OrderState]) -> bool {
        let mut ids = std::collections::HashSet::with_capacity(orders.len());
        orders
            .iter()
            .all(|o| !o.order_id.trim().is_empty() && ids.insert(o.order_id.as_str()))
    }

    async fn handle_account(&mut self, data: &Value) {
        let update_type = data["type"].as_str().unwrap_or("");

        match update_type {
            "accountSnapshot" => {
                match serde_json::from_value::<Margin>(data["margin"].clone()) {
                    Err(e) => {
                        error!("account snapshot: invalid margin ({e}); retaining previous margin")
                    }
                    Ok(margin) => {
                        self.account_state.margin = margin.clone();
                        self.emit(Topic::Margin, &Event::Margin(margin));
                    }
                }

                if let Ok(positions) =
                    serde_json::from_value::<Vec<PositionInfo>>(data["positions"].clone())
                {
                    for position in &positions {
                        self.emit(Topic::Position, &Event::Position(position.clone()))
                    }
                    self.account_state.positions = positions
                        .into_iter()
                        .map(|p| (p.symbol.clone(), p.clone()))
                        .collect();
                }

                let orders = serde_json::from_value::<Vec<OrderState>>(data["openOrders"].clone());
                match orders {
                    Ok(orders) if Self::valid_order_ids(&orders) => {
                        self.account_state.open_orders_stale = false;
                        for order in &orders {
                            self.emit(Topic::Order, &Event::Order(order.clone()))
                        }
                        self.account_state.open_orders = orders
                            .into_iter()
                            .map(|o| (o.order_id.clone(), o))
                            .collect();
                    }
                    _ => {
                        self.account_state.open_orders_stale = true;
                        error!("account snapshot: invalid openOrders, retaining previous orders");
                        self.emit(Topic::Error, &Event::Error(data.clone()));
                    }
                }

                if let Ok(leverages) =
                    serde_json::from_value::<Vec<LeverageSetting>>(data["leverageSettings"].clone())
                {
                    self.emit(Topic::Leverage, &Event::Leverage(leverages.clone()));
                    for l in leverages {
                        self.account_state
                            .leverage_settings
                            .insert(l.symbol.clone(), l);
                    }
                }

                if let Ok(approvals) = serde_json::from_value::<Vec<CommissionApproval>>(
                    data["builderCodeApprovals"].clone(),
                ) {
                    self.account_state.commission_approvals = approvals;
                }

                // Make the initial state available even if no later update arrives.
                self.publish_account();

                info!(
                    "Account snapshot: balance={:.2}, positions={}, orders={}",
                    self.account_state.margin.total_margin,
                    self.account_state.positions.len(),
                    self.account_state.open_orders.len(),
                );
            }

            "orderUpdate" => {
                if let Some(order) = serde_json::from_value::<OrderState>(data.clone())
                    .ok()
                    .filter(|o| !o.order_id.trim().is_empty())
                {
                    let oid = order.order_id.clone();
                    if order.status.is_terminal() {
                        self.account_state.open_orders.remove(&oid);
                    } else {
                        self.account_state.open_orders.insert(oid, order.clone());
                    }
                    self.emit(Topic::Order, &Event::Order(order));
                    self.publish_account();
                } else {
                    error!("Could not parse order event: {:?}", data);
                    // Delivery of a callback never establishes that the map is current.
                    self.account_state.open_orders_stale = true;
                    self.publish_account();
                    self.emit(Topic::Error, &Event::Error(data.clone()));
                }
            }

            "marginUpdate" => {
                if let Ok(margin) = serde_json::from_value::<Margin>(data.clone()) {
                    self.account_state.margin = margin.clone();
                    self.publish_account();
                    self.emit(Topic::Margin, &Event::Margin(margin));
                } else {
                    error!("Could not parse margin event: {:?}", data);
                }
            }

            "positionUpdate" => {
                if let Ok(pos) = serde_json::from_value::<PositionInfo>(data.clone()) {
                    self.account_state
                        .positions
                        .insert(pos.symbol.clone(), pos.clone());
                    self.emit(Topic::Position, &Event::Position(pos));
                    self.publish_account();
                } else {
                    error!("Could not parse position event: {:?}", data);
                }
            }

            "fill" => {
                if let Ok(fill) = serde_json::from_value::<Fill>(data.clone()) {
                    let dir = fill.side.dir();
                    if let Some(order) = self.account_state.open_orders.get_mut(&fill.order_id) {
                        order.filled_size += fill.size;
                        order.signed_size -= dir * fill.size;
                        if order.signed_size * dir <= 0.0 {
                            self.account_state.open_orders.remove(&fill.order_id);
                        }
                    }
                    self.publish_account();
                    self.emit(Topic::Fill, &Event::Fill(fill.clone()));
                    info!(
                        "Fill: {} {:?} {} @ {} maker={}",
                        fill.symbol, fill.side, fill.size, fill.price, fill.is_maker,
                    );
                } else {
                    error!("Could not parse fill event: {:?}", data);
                }
            }

            "leverageUpdate" => {
                if let Ok(leverages) =
                    serde_json::from_value::<Vec<LeverageSetting>>(data["leverage"].clone())
                {
                    for lev in &leverages {
                        self.account_state
                            .leverage_settings
                            .insert(lev.symbol.clone(), lev.clone());
                    }
                    self.emit(Topic::Leverage, &Event::Leverage(leverages.clone()));
                    self.publish_account();
                } else {
                    error!("Could not parse leverage event: {:?}", data);
                }
            }

            _ => {
                debug!("Unknown account update: {update_type}");
            }
        }
    }

    // ─────────────────────────────────────────────────────────────────────
    // Post (order) response
    // ─────────────────────────────────────────────────────────────────────

    fn handle_post_response(&mut self, data: &Value, _json: &str) {
        let request_id = data["id"].as_u64().unwrap_or(0);
        let inner = &data["data"];
        let rtype = inner["type"].as_str().unwrap_or("");
        let pending = self.pending.remove(&request_id);

        match rtype {
            "action" => {
                let payload = &inner["payload"];
                let status = payload["status"].as_str().unwrap_or("");

                if status != "ok" {
                    debug!("Request {request_id} failed: {status}");
                    if let Some((request, tx)) = pending {
                        let _ = tx.send(Err(eyre::eyre!(
                            "request failed; request: {}; response: {}",
                            request,
                            data
                        )));
                    }
                    self.emit(Topic::Error, &Event::Error(data.clone()));
                } else {
                    let responses = Response::parse_responses(data);
                    if responses.is_err() {
                        self.emit(Topic::Error, &Event::Error(data.clone()));
                    }
                    if let Some((_, tx)) = pending {
                        let _ = tx.send(responses);
                    }
                }
            }
            "ack" => {
                let ok = inner["ok"].as_bool().unwrap_or(false);
                let response = if ok {
                    Response {
                        order_id: None,
                        status: "OK".to_string(),
                        message: None,
                        raw: inner.clone(),
                    }
                } else {
                    let message = inner["message"].as_str().unwrap_or("");
                    Response {
                        order_id: None,
                        status: "Error".to_string(),
                        message: Some(message.to_string()),
                        raw: inner.clone(),
                    }
                };
                if let Some((_, tx)) = pending {
                    let _ = tx.send(Ok(vec![response]));
                }
            }
            _ => {
                error!("Cannot read the answer to request {request_id}: {data}");
                if let Some((request, tx)) = pending {
                    let _ = tx.send(Err(eyre::eyre!(
                        "cannot read the answer; the orders may have been executed: check open \
                         orders and fills before sending them again; request: {}; response: {}",
                        request,
                        data
                    )));
                }
                self.emit(Topic::Error, &Event::Error(data.clone()));
            }
        }
    }

    // ─────────────────────────────────────────────────────────────────────
    // Helpers
    // ─────────────────────────────────────────────────────────────────────

    /// Publish the current account state snapshot to the watch channel.
    fn publish_account(&self) {
        let _ = self.account_tx.send(self.account_state.clone());
    }

    /// Fire all handlers registered for `topic`.
    fn emit(&self, topic: Topic, data: &Event) {
        let _ = self.event_tx.try_send((topic, data.clone()));
    }

    // ───── WebSocket Transport ──────────────────────────────────────────────────────────────

    /// WS send
    async fn ws_send_text(&mut self, text: &str) -> eyre::Result<()> {
        let len = text.len();
        debug!("sending msg len: {}", len);
        self.ws_write
            .send(Message::Text(text.into()))
            .await
            .map_err(|e| eyre::eyre!("ws write: {e}"))?;
        Ok(())
    }

    /// Send a JSON value over the WebSocket.
    async fn ws_send_json(&mut self, value: &Value) -> eyre::Result<()> {
        let text = serde_json::to_string(value)?;
        self.ws_write
            .send(Message::Text(text.into()))
            .await
            .map_err(|e| eyre::eyre!("ws write: {e}"))?;
        Ok(())
    }

    /// Send subscription request(s) over the WebSocket.
    async fn send_subscribe(&mut self, subs: &[SubscriptionRequest]) -> eyre::Result<()> {
        let request = json!({
            "method": "subscribe",
            "subscription": subs.iter().map(|s| s.to_json()).collect::<Vec<_>>(),
        });
        self.ws_send_json(&request).await?;
        info!("Subscribed to {} topics", subs.len());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn global_order_requests_subscribe_and_deliver_typed_payloads() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut socket = tokio_tungstenite::accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            while let Some(Ok(message)) = socket.next().await {
                if let Message::Text(text) = message {
                    let request: serde_json::Value = serde_json::from_str(&text).unwrap();
                    if request["method"] == "subscribe"
                        && request["subscription"]
                            .as_array()
                            .is_some_and(|items| items.contains(&json!({"type":"orderRequests"})))
                    {
                        socket.send(Message::Text(json!({"type":"orderRequests","topic":"orderRequests","data":{"requests":[
                            {"stamp":123,"orderId":"11111111111111111111111111111111","symbol":"FX-BTC-USD-EXT","side":"Buy","price":100000.0,"size":0.25},
                            {"stamp":124,"orderId":"11111111111111111111111111111111","symbol":"FX-SOL-USD-EXT","side":"Sell","price":150.0,"size":2.0}
                        ]}}).to_string().into())).await.unwrap();
                        break;
                    }
                }
            }
            while let Some(message) = socket.next().await {
                if matches!(message, Ok(Message::Close(_)) | Err(_)) {
                    break;
                }
            }
        });
        let client = BulkWsClient::connect(WSConfig {
            url: format!("ws://{address}"),
            track_account: false,
            track_ticker: false,
            ..Default::default()
        })
        .await
        .unwrap();
        let (send, mut receive) = mpsc::channel(1);
        client
            .on(Topic::OrderRequests, move |event| {
                if let Event::OrderRequests(requests) = event {
                    let _ = send.try_send(requests.clone());
                }
            })
            .await;
        client.subscribe_order_requests().await.unwrap();
        let requests = time::timeout(Duration::from_secs(2), receive.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].symbol, "FX-BTC-USD-EXT");
        assert_eq!(requests[0].side, crate::common::side::Side::Buy);
        assert_eq!(requests[1].symbol, "FX-SOL-USD-EXT");
        client.shutdown().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn order_updates_publish_resting_and_terminal_state_without_margin_updates() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (advance, mut receive) = mpsc::channel::<()>(1);
        let server = tokio::spawn(async move {
            let mut socket = tokio_tungstenite::accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            for status in ["resting", "cancelled"] {
                receive.recv().await.unwrap();
                socket
                    .send(Message::Text(
                        json!({"type": "account", "data": {
                            "type": "orderUpdate", "ot": "limit", "status": status,
                            "sym": "BTC-USD", "oid": "order-1", "px": 100.0,
                            "origSz": -2.0, "sz": -2.0, "fillSz": 0.0, "vwap": 0.0,
                            "tif": "gtc", "r": false, "mk": true, "ts": 7
                        }})
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
            }
            while let Some(message) = socket.next().await {
                if matches!(message, Ok(Message::Close(_)) | Err(_)) {
                    break;
                }
            }
        });
        let mut client = BulkWsClient::connect(WSConfig {
            url: format!("ws://{address}"),
            track_account: false,
            track_ticker: false,
            ..Default::default()
        })
        .await
        .unwrap();
        advance.send(()).await.unwrap();
        let state = time::timeout(Duration::from_secs(2), client.wait_account_changed())
            .await
            .expect("resting order must publish without a margin event")
            .unwrap();
        assert_eq!(state.open_orders["order-1"].signed_size, -2.0);
        advance.send(()).await.unwrap();
        let state = time::timeout(Duration::from_secs(2), client.wait_account_changed())
            .await
            .expect("terminal order must publish without a margin event")
            .unwrap();
        assert!(state.open_orders.is_empty());
        client.shutdown().await;
        time::timeout(Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn initial_snapshot_is_published_and_next_wait_skips_unread_state() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (advance_tx, advance_rx) = oneshot::channel::<()>();
        let server =
            tokio::spawn(async move {
                let mut socket =
                    tokio_tungstenite::accept_async(listener.accept().await.unwrap().0)
                        .await
                        .unwrap();
                // Full-name snapshot fields from bulk-agave's AccountSnapshot/OpenOrder.
                socket.send(Message::Text(json!({"type": "account", "data": {
                "type": "accountSnapshot",
                "margin": {"totalBalance": 1000.0, "availableBalance": 900.0,
                    "marginUsed": 100.0, "notional": 200.0, "realizedPnl": 0.0,
                    "unrealizedPnl": 0.0, "fees": 0.0, "funding": 0.0},
                "positions": [{"symbol": "SOL-USD", "size": 1.0, "price": 200.0}],
                "openOrders": [{"symbol": "SOL-USD", "orderId": "resting-order",
                    "price": 201.0, "originalSize": -2.0, "size": -1.0,
                    "filledSize": 1.0, "vwap": 201.0, "maker": true,
                    "reduceOnly": false, "iso": false, "orderType": "limit",
                    "trigger": null, "tif": "gtc", "status": "resting", "timestamp": 7}],
                "leverageSettings": [{"symbol": "SOL-USD", "leverage": 10.0}],
                "builderCodeApprovals": []
            }}).to_string().into())).await.unwrap();
                advance_rx.await.unwrap();
                socket
                    .send(Message::Text(
                        json!({"type": "account", "data": {
                            "type": "marginUpdate", "totalBalance": 1100.0,
                            "availableBalance": 1000.0, "marginUsed": 100.0, "notional": 200.0,
                            "realizedPnl": 100.0, "unrealizedPnl": 0.0, "fees": 0.0, "funding": 0.0
                        }})
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
                while let Some(message) = socket.next().await {
                    if matches!(message, Ok(Message::Close(_)) | Err(_)) {
                        break;
                    }
                }
            });
        let mut client = BulkWsClient::connect(WSConfig {
            url: format!("ws://{address}"),
            track_account: false,
            track_ticker: false,
            ..Default::default()
        })
        .await
        .unwrap();
        let mut unread = client.clone();
        let snapshot = time::timeout(Duration::from_secs(2), client.wait_account_changed())
            .await
            .expect("initial snapshot must publish without incremental updates")
            .unwrap();
        assert_eq!(snapshot.margin.total_margin, 1000.0);
        assert_eq!(snapshot.positions["SOL-USD"].size, 1.0);
        assert_eq!(snapshot.open_orders["resting-order"].signed_size, -1.0);
        assert_eq!(snapshot.leverage_settings["SOL-USD"].leverage, 10.0);
        assert!(unread.account_rx.has_changed().unwrap());
        let next = unread.wait_next_account_update();
        tokio::pin!(next);
        assert!(futures_util::poll!(next.as_mut()).is_pending());
        advance_tx.send(()).unwrap();
        assert_eq!(
            time::timeout(Duration::from_secs(2), next)
                .await
                .unwrap()
                .unwrap()
                .margin
                .total_margin,
            1100.0
        );
        client.shutdown().await;
        time::timeout(Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn a_finished_order_leaves_the_open_orders_and_an_unknown_status_does_not_close_one() {
        let finished = ["cancelledIoc", "cancelledInsufficientBudget", "expired"];
        let statuses = finished.into_iter().chain(["notYetKnown"]);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (advance, mut receive) = mpsc::channel::<()>(1);
        let server = tokio::spawn(async move {
            let mut socket = tokio_tungstenite::accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            for status in statuses.flat_map(|next| ["working", next]) {
                receive.recv().await.unwrap();
                let update = json!({"type": "account", "data": {
                    "type": "orderUpdate", "ot": "sweep", "status": status,
                    "sym": "BTC-USD", "oid": "order-1", "px": 100.0,
                    "origSz": 2.0, "sz": 2.0, "fillSz": 0.0, "vwap": 0.0,
                    "tif": "ioc", "r": false, "mk": false, "ts": 7
                }});
                socket
                    .send(Message::Text(update.to_string().into()))
                    .await
                    .unwrap();
            }
            while let Some(message) = socket.next().await {
                if matches!(message, Ok(Message::Close(_)) | Err(_)) {
                    break;
                }
            }
        });
        let mut client = BulkWsClient::connect(WSConfig {
            url: format!("ws://{address}"),
            track_account: false,
            track_ticker: false,
            ..Default::default()
        })
        .await
        .unwrap();
        let (report, mut errors) = mpsc::unbounded_channel();
        client
            .on(Topic::Error, move |event| {
                if let Event::Error(data) = event {
                    report.send(data.clone()).unwrap();
                }
            })
            .await;
        for status in finished {
            for open in [1, 0] {
                advance.send(()).await.unwrap();
                let state = time::timeout(Duration::from_secs(2), client.wait_account_changed())
                    .await
                    .unwrap_or_else(|_| panic!("no update with {open} open orders for {status}"))
                    .unwrap();
                assert_eq!(state.open_orders.len(), open, "{status}");
            }
        }
        for _ in ["working", "notYetKnown"] {
            advance.send(()).await.unwrap();
        }
        let error = time::timeout(Duration::from_secs(2), errors.recv())
            .await
            .expect("an unknown status must send an error")
            .unwrap();
        assert_eq!(error["status"], "notYetKnown");
        let retained = client.account_rx.borrow().clone();
        assert_eq!(retained.open_orders.len(), 1);
        assert!(retained.open_orders.contains_key("order-1"));
        assert!(retained.open_orders_stale);
        assert!(client.open_orders(None).await.is_err());
        client.shutdown().await;
        server.await.unwrap();
    }

    #[tokio::test]
    async fn an_answer_that_cannot_be_read_fails_the_request_at_once() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let mut socket = tokio_tungstenite::accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            while let Some(Ok(message)) = socket.next().await {
                let Message::Text(text) = message else {
                    continue;
                };
                let request: Value = serde_json::from_str(&text).unwrap();
                if request["method"] == "post" {
                    let answer = json!({"type": "post", "id": request["id"], "data": {
                        "type": "notYetKnown", "payload": {"oid": "order-1"}
                    }});
                    socket
                        .send(Message::Text(answer.to_string().into()))
                        .await
                        .unwrap();
                }
            }
        });
        let client = BulkWsClient::connect(WSConfig {
            url: format!("ws://{address}"),
            signer: Some(
                TransactionSigner::from_private_key("11111111111111111111111111111111").unwrap(),
            ),
            signature_domain: Some(SignatureDomain::Devnet),
            track_account: false,
            track_ticker: false,
            ..Default::default()
        })
        .await
        .unwrap();
        // The second request shows that the client still works after the first answer.
        for _ in 0..2 {
            let error = client
                .place_limit_order(
                    "BTC-USD",
                    Side::Buy,
                    100.0,
                    1.0,
                    TimeInForce::IOC,
                    false,
                    None,
                    None,
                )
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains("may have been executed"), "{error}");
            assert!(error.contains("notYetKnown"), "{error}");
        }
        client.shutdown().await;
        server.await.unwrap();
    }

    async fn local_pair(capacity: usize) -> (BulkWsClient, WebSocketStream<TcpStream>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = WSConfig {
            url: format!("ws://{}", listener.local_addr().unwrap()),
            signer: Some(
                TransactionSigner::from_private_key("11111111111111111111111111111111").unwrap(),
            ),
            signature_domain: Some(SignatureDomain::Devnet),
            track_account: false,
            track_ticker: false,
            ..Default::default()
        };
        let (client, socket) = tokio::join!(
            BulkWsClient::connect_with_event_capacity(config, capacity),
            async { tokio_tungstenite::accept_async(listener.accept().await.unwrap().0).await }
        );
        (client.unwrap(), socket.unwrap())
    }

    #[tokio::test]
    async fn malformed_order_results_fail_without_losing_the_reply() {
        let (client, mut socket) = local_pair(8).await;
        for data in [
            json!({}),
            json!({"statuses": "not a list"}),
            json!({"statuses": []}),
            json!({"statuses": [{"resting": {}}]}),
            json!({"statuses": [{"filled": {"oid": "one"}},
                {"cancelledInsufficientBudget": {"filled_size": 0.4}}]}),
            json!({"statuses": [{"filled": {"oid": ""}}]}),
            json!({"statuses": [{"filled": {"oid": "filled-order"}}, null]}),
            json!({"statuses": [{}]}),
            json!({"statuses": [{"filled": {}, "resting": {}}]}),
        ] {
            let send = client.place_limit_order(
                "BTC-USD",
                Side::Buy,
                100.0,
                1.0,
                TimeInForce::IOC,
                false,
                None,
                None,
            );
            let respond = async {
                let frame = socket.next().await.unwrap().unwrap();
                let request: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                let reply = json!({"type": "post", "id": request["id"], "data": {
                    "type": "action", "payload": {"status": "ok",
                    "response": {"type": "order", "data": data}}
                }});
                socket
                    .send(Message::Text(reply.to_string().into()))
                    .await
                    .unwrap();
            };
            let (result, ()) = tokio::join!(send, respond);
            let error = result.unwrap_err().to_string();
            assert!(error.contains("may have been executed"), "{error}");
            assert!(error.contains(&data.to_string()), "{error}");
        }
        client.shutdown().await;
    }

    #[tokio::test]
    async fn cancel_refusals_and_negative_acks_are_errors() {
        let (client, mut socket) = local_pair(8).await;
        for data in [
            json!({"type": "action", "payload": {"status": "ok", "response": {
                "data": {"statuses": [{"cancelAllRejected": {"reason": "denied"}}]}
            }}}),
            json!({"type": "action", "payload": {"status": "ok", "response": {
                "data": {"statuses": [{"cancelOneRejected": {"message": "denied"}}]}
            }}}),
            json!({"type": "ack", "ok": false, "message": "denied"}),
        ] {
            let cancel = client.cancel_all(vec!["BTC-USD".into()], None, None);
            let respond = async {
                let frame = socket.next().await.unwrap().unwrap();
                let request: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
                let reply = json!({"type": "post", "id": request["id"], "data": data});
                socket
                    .send(Message::Text(reply.to_string().into()))
                    .await
                    .unwrap();
            };
            let (response, ()) = tokio::join!(cancel, respond);
            let response = response.unwrap();
            assert!(response.is_error());
            assert_eq!(response.message.as_deref(), Some("denied"));
        }
        client.shutdown().await;
    }

    #[tokio::test]
    async fn ambiguous_snapshot_orders_cannot_restore_validity() {
        let (mut client, mut socket) = local_pair(8).await;
        let order = json!({
            "status": "working", "ot": "limit", "tif": "gtc", "sym": "BTC-USD",
            "oid": "one", "px": 100.0, "origSz": 2.0, "sz": 2.0, "fillSz": 0.0,
            "vwap": 0.0, "r": false, "mk": true, "ts": 7
        });
        let mut blank = order.clone();
        blank["oid"] = json!(" ");
        for (orders, stale) in [
            (json!([order]), false),
            (json!([order, order]), true),
            (json!([blank]), true),
            (json!([order]), false),
        ] {
            let frame = json!({"type": "account", "data": {
                "type": "accountSnapshot", "openOrders": orders
            }});
            socket
                .send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
            let state = time::timeout(Duration::from_secs(2), client.wait_account_changed())
                .await
                .unwrap()
                .unwrap();
            assert!(state.open_orders.contains_key("one"));
            assert_eq!(state.open_orders_stale, stale);
            assert_eq!(client.open_orders(None).await.is_err(), stale);
        }
        client.shutdown().await;
    }

    #[tokio::test]
    async fn unknown_order_invalidates_watch_without_a_callback() {
        let (mut client, mut socket) = local_pair(8).await;
        for status in ["working", "notYetKnown"] {
            let row = json!({"type": "account", "data": {
                "type": "orderUpdate", "status": status, "ot": "limit", "tif": "gtc",
                "sym": "BTC-USD", "oid": "one", "px": 100.0, "origSz": 2.0, "sz": 2.0,
                "fillSz": 0.0, "vwap": 0.0, "r": false, "mk": true, "ts": 7
            }});
            socket
                .send(Message::Text(row.to_string().into()))
                .await
                .unwrap();
            let state = time::timeout(Duration::from_secs(2), client.wait_account_changed())
                .await
                .expect("an unknown order must invalidate the watch")
                .unwrap();
            assert!(state.open_orders.contains_key("one"));
            assert_eq!(state.open_orders_stale, status != "working");
        }
        assert!(client.open_orders(None).await.is_err());
        client.shutdown().await;
    }

    #[tokio::test]
    async fn cancel_all_reports_a_transaction_refusal() {
        let (client, mut socket) = local_pair(8).await;
        let cancel = client.cancel_all(vec!["BTC-USD".into()], None, None);
        let respond = async {
            let frame = socket.next().await.unwrap().unwrap();
            let request: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            let reply = json!({"type": "post", "id": request["id"], "data": {
                "type": "action", "payload": {"status": "ok", "response": {
                    "type": "order", "data": {"statuses": [{"transactionRejected": {"reason": "expired"}}]}
                }}
            }});
            socket
                .send(Message::Text(reply.to_string().into()))
                .await
                .unwrap();
        };
        let (result, ()) = tokio::join!(cancel, respond);
        let response = result.unwrap();
        assert_eq!(response.message.as_deref(), Some("expired"));
        assert!(response.is_error());
        client.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn missed_order_error_invalidates_reads_until_a_snapshot() {
        // Leave room for the connection event during startup.
        let (mut client, mut socket) = local_pair(2).await;
        let (entered, mut started) = mpsc::unbounded_channel();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(wait);
        client
            .on(Topic::Order, move |_| {
                if entered.send(()).is_ok() {
                    tokio::task::block_in_place(|| {
                        wait.lock()
                            .unwrap()
                            .recv_timeout(Duration::from_secs(10))
                            .unwrap();
                    });
                }
            })
            .await;

        let update = |status: &str| {
            let row = json!({"type": "account", "data": {
                "type": "orderUpdate", "status": status, "ot": "limit", "tif": "gtc",
                "sym": "BTC-USD", "oid": "one", "px": 100.0, "origSz": 2.0, "sz": 2.0,
                "fillSz": 0.0, "vwap": 0.0, "r": false, "mk": true, "ts": 7
            }});
            Message::Text(row.to_string().into())
        };
        socket.send(update("working")).await.unwrap();
        time::timeout(Duration::from_secs(3), started.recv())
            .await
            .unwrap()
            .unwrap();
        drop(started);
        client.wait_account_changed().await.unwrap();
        // With the first callback blocked, two queued orders fill both slots.
        for _ in 0..2 {
            socket.send(update("working")).await.unwrap();
            client.wait_account_changed().await.unwrap();
        }
        socket.send(update("notYetKnown")).await.unwrap();
        let stale = time::timeout(Duration::from_secs(2), client.wait_account_changed())
            .await
            .expect("lost warnings must invalidate the watch immediately")
            .unwrap();
        assert!(stale.open_orders_stale);
        assert!(stale.open_orders.contains_key("one"));
        let result = time::timeout(Duration::from_secs(2), client.open_orders(None))
            .await
            .unwrap();
        release.send(()).unwrap();
        assert!(result.unwrap_err().to_string().contains("snapshot"));

        let snapshot = json!({"type": "account", "data": {
            "type": "accountSnapshot", "openOrders": [], "positions": [],
            "margin": {"totalBalance": 1.0, "availableBalance": 1.0,
                "marginUsed": 0.0, "notional": 0.0, "realizedPnl": 0.0,
                "unrealizedPnl": 0.0, "fees": 0.0, "funding": 0.0}
        }});
        let mut margin = snapshot["data"]["margin"].clone();
        margin["type"] = json!("marginUpdate");
        let margin = json!({"type": "account", "data": margin});
        let (state, sent) = tokio::join!(
            biased;
            client.wait_next_account_update(),
            socket.send(Message::Text(margin.to_string().into()))
        );
        sent.unwrap();
        assert!(state.unwrap().open_orders_stale);
        socket
            .send(Message::Text(snapshot.to_string().into()))
            .await
            .unwrap();
        assert!(
            !client
                .wait_account_changed()
                .await
                .unwrap()
                .open_orders_stale
        );
        assert!(client.open_orders(None).await.unwrap().is_empty());
        let mut bad = snapshot;
        bad["data"]["openOrders"] = json!([{"status": "notYetKnown"}]);
        socket
            .send(Message::Text(bad.to_string().into()))
            .await
            .unwrap();
        assert!(
            client
                .wait_account_changed()
                .await
                .unwrap()
                .open_orders_stale
        );
        assert!(client.open_orders(None).await.is_err());
        client.shutdown().await;
    }
}
