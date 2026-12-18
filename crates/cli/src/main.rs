pub mod commands;
pub mod common;
pub mod handlers;

use crate::commands::{
    AccountPolicyArgs, AddMarketArgs, AgentWalletArgs, CancelAllArgs, CancelArgs, ConfigArgs,
    ConfigCommand, ConfigFeesArgs, ConfigMakerArgs, CorrsArgs, CreateMultisigArgs,
    CreateSubAccountArgs, DepositArgs, FaucetArgs, FundingConfigArgs, HarvestProviderFeesArgs,
    LedgerInfoArgs, LiquidatorConfigArgs, MarketAdminArgs, ModifyArgs, MultisigProposalArgs,
    PlaceArgs, PricingAdminArgs, RangeArgs, RemoveSubAccountArgs, RiskConfigArgs, RotateArgs,
    StopArgs, TakeProfitArgs, TrailingArgs, TransferArgs, UpdateLeverageArgs,
    UpdateMultisigPolicyArgs, UserAdminArgs, WithdrawIntentArgs,
};
use crate::common::submit::SubmitOptions;
use crate::common::{resolve_api_url, CliConfig};
use crate::handlers::account::{
    handle_agent_wallet, handle_create_subaccount, handle_faucet, handle_remove_subaccount,
    handle_transfer, handle_update_leverage,
};
use crate::handlers::cancel::{handle_cancel, handle_cancel_all};
use crate::handlers::conditional::{
    handle_range, handle_stop, handle_take_profit, handle_trailing,
};
use crate::handlers::deploy::{
    handle_add_market, handle_config_fees, handle_config_maker, handle_corrs,
    handle_harvest_provider_fees, handle_market_admin, handle_pricing_admin,
};
use crate::handlers::multisig::{
    handle_create_multisig, handle_multisig_approve, handle_multisig_cancel,
    handle_multisig_execute, handle_multisig_reject, handle_update_multisig_policy,
};
use crate::handlers::orders::{handle_algo_order, handle_modify, handle_place};
use crate::handlers::risk::{
    handle_account_policy, handle_funding_config, handle_liquidator_config, handle_risk_config,
    handle_rotate, handle_user_admin,
};
use crate::handlers::solana::{handle_deposit, handle_withdraw_intent};
use bulk_client::parts::HttpConfig;
use bulk_client::transaction::{SignatureDomain, TransactionSigner};
use bulk_client::BulkHttpClient;
use clap::{Parser, Subcommand};
use solana_keypair::Keypair;
use std::time::Duration;
// ---------------------------------------------------------------------------
// Top-level CLI
// ---------------------------------------------------------------------------

/// Bulk order management CLI.
///
/// Examples:
///   bulk place Buy BTC-USD 1.3@70000 --tif GTC --iso
///   bulk cancel 9zLLfJmX6aT5jNNsZfGqheZSH8vJHgXznKMf88HDdivK
///   bulk cancel-all
///   bulk cancel-all --instrument BTC-USD
///   bulk create-multisig 9zLL...,C6cM... --threshold 2 --lock 120 --lifetime 300
///   bulk exec orders.txt
#[derive(Parser, Debug)]
#[command(name = "bulk", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,

    /// Private key (base58), required unless --ledger is used.
    #[arg(long, env = "BULK_PRIVATE_KEY", hide_env_values = true, global = true)]
    private_key: Option<String>,

    /// Exchange API base URL.
    #[arg(long, global = true)]
    api_url: Option<String>,

    /// Signature network domain (mainnet, testnet, or devnet).
    #[arg(long, env = "BULK_SIGNATURE_DOMAIN", global = true)]
    signature_domain: Option<SignatureDomain>,

    /// Show transaction preview before signing.
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set, global = true)]
    preview: bool,

    /// Skip interactive confirmation prompt.
    #[arg(long, global = true)]
    yes: bool,

    /// Use Ledger (Solana app) signer mode.
    #[arg(long, global = true)]
    ledger: bool,

    /// Ledger locator, typically usb://ledger.
    #[arg(long, default_value = "usb://ledger", global = true)]
    ledger_locator: String,

    /// Ledger derivation path (key path like 0/0 or absolute path like m/44'/501'/0'/0').
    #[arg(long, global = true)]
    ledger_derivation_path: Option<String>,

    /// Confirm the selected Ledger pubkey on-device during initialization.
    #[arg(long, global = true)]
    ledger_confirm_key: bool,
}

// ---------------------------------------------------------------------------
// Subcommands
// ---------------------------------------------------------------------------

#[derive(Subcommand, Debug)]
enum Command {
    // ── Account ─────────────────────────────────────────────────────────────
    /// Request testnet faucet funds.
    ///
    /// Example: bulk faucet
    /// Example: bulk faucet 500
    Faucet(FaucetArgs),

    /// Show connected Ledger devices and resolved signer path/pubkey.
    #[command(name = "ledger-info")]
    LedgerInfo(LedgerInfoArgs),

    /// Persist and inspect local CLI config.
    Config(ConfigArgs),

    // ── Orders ──────────────────────────────────────────────────────────────
    /// Place a limit or market order.
    ///
    /// Example: bulk place Buy BTC-USD 1.3@70000 --tif GTC
    /// Example: bulk place Sell ETH-USD 2.0   (market)
    Place(PlaceArgs),

    /// Sweep available liquidity in periodic IOC slices.
    Sweep(crate::commands::AlgoOrderArgs),

    /// Spread a parent order across periodic IOC slices.
    Twap(crate::commands::AlgoOrderArgs),

    /// Change the size of a resting order.
    ///
    /// Example: bulk modify BTC-USD <order-id> 0.5
    Modify(ModifyArgs),

    /// Cancel a single order by order-id.
    ///
    /// Example: bulk cancel BTC-USD <order-id>
    Cancel(CancelArgs),

    /// Cancel all open orders, optionally filtered to one instrument.
    ///
    /// Example: bulk cancel-all --instrument BTC-USD
    CancelAll(CancelAllArgs),

    // ── Conditional orders ───────────────────────────────────────────────────
    /// Place a stop order.
    ///
    /// Example: bulk stop BTC-USD 0.1 95000           (trigger below)
    /// Example: bulk stop BTC-USD 0.1 105000 --above  (trigger above)
    Stop(StopArgs),

    /// Place a take-profit order.
    ///
    /// Example: bulk tp BTC-USD 0.1 105000 --above
    #[command(name = "tp")]
    TakeProfit(TakeProfitArgs),

    /// Place a collar (stop + take-profit) order.
    ///
    /// Example: bulk range BTC-USD 0.1 90000 110000 --buy
    Range(RangeArgs),

    /// Place a trailing stop.
    ///
    /// Example: bulk trail BTC-USD 0.1 --buy --trail-bps 100 --step-bps 50
    Trail(TrailingArgs),

    // ── Settings ─────────────────────────────────────────────────────────────
    /// Update per-market maximum leverage.
    ///
    /// Example: bulk update-leverage BTC-USD=20 ETH-USD=10
    #[command(name = "update-leverage")]
    UpdateLeverage(UpdateLeverageArgs),

    /// Add or remove an agent wallet authorisation.
    ///
    /// Example: bulk agent-wallet <pubkey>
    /// Example: bulk agent-wallet <pubkey> --delete
    #[command(name = "agent-wallet")]
    AgentWallet(AgentWalletArgs),

    // ── Sub-accounts ─────────────────────────────────────────────────────────
    /// Create a named sub-account, optionally seeding it with margin.
    ///
    /// Example: bulk create-subaccount mybot --margin-symbol USDC --margin-amount 1000
    #[command(name = "create-subaccount")]
    CreateSubAccount(CreateSubAccountArgs),

    /// Remove a sub-account (must be empty).
    ///
    /// Example: bulk remove-subaccount <pubkey>
    #[command(name = "remove-subaccount")]
    RemoveSubAccount(RemoveSubAccountArgs),

    /// Transfer margin between accounts.
    ///
    /// Example: bulk transfer <from> <to> 500
    Transfer(TransferArgs),

    // ── Solana vault ─────────────────────────────────────────────────────────
    /// Deposit tokens into a Bulk vault (on-chain opcode 2).
    ///
    /// Example: bulk deposit --mint EPjF... --amount 1000000
    Deposit(DepositArgs),

    /// Signal a withdraw intent (on-chain opcode 4; no token transfer).
    ///
    /// Example: bulk withdraw-intent --mint EPjF... --amount 1000000
    #[command(name = "withdraw-intent")]
    WithdrawIntent(WithdrawIntentArgs),

    // ── Multisig ─────────────────────────────────────────────────────────────
    /// Create a multisig account.
    ///
    /// Example: bulk create-multisig <pk1>,<pk2> --threshold 2 --lock 120
    #[command(name = "create-multisig")]
    CreateMultisig(CreateMultisigArgs),

    /// Update the policy (signers / threshold / lock) of an existing multisig.
    ///
    /// Example: bulk update-multisig <multisig> --signers <pk1>,<pk2>,<pk3>
    #[command(name = "update-multisig")]
    UpdateMultisig(UpdateMultisigPolicyArgs),

    /// Approve a pending multisig proposal.
    ///
    /// Example: bulk multisig-approve <multisig> <proposal-id>
    #[command(name = "multisig-approve")]
    MultisigApprove(MultisigProposalArgs),

    /// Reject a pending multisig proposal.
    ///
    /// Example: bulk multisig-reject <multisig> <proposal-id>
    #[command(name = "multisig-reject")]
    MultisigReject(MultisigProposalArgs),

    /// Cancel a multisig proposal (proposer only).
    ///
    /// Example: bulk multisig-cancel <multisig> <proposal-id>
    #[command(name = "multisig-cancel")]
    MultisigCancel(MultisigProposalArgs),

    /// Execute an approved multisig proposal.
    ///
    /// Example: bulk multisig-execute <multisig> <proposal-id>
    #[command(name = "multisig-execute")]
    MultisigExecute(MultisigProposalArgs),

    // ── Admin ────────────────────────────────────────────────────────────
    /// Update risk configuration (JSON or file path).
    ///
    /// Example: bulk risk-config '{"settle_ccy":"USD","maxdeficit":100,"volume_scaler":1.5,"margin_buffer":0.05,"corr_discount":0.5}'
    /// Example: bulk risk-config risk.json
    #[command(name = "risk-config")]
    RiskConfig(RiskConfigArgs),
    /// Submit one SDK action as JSON/JSON5 or a filename, including external reports.
    ActionJson(RiskConfigArgs),

    /// Update one instrument's funding configuration (JSON or file path).
    ///
    /// Example: bulk update-funding '{symbol:"BTC-USD",rate:0.125,...}'
    /// Example: bulk update-funding funding.json5
    #[command(name = "update-funding")]
    UpdateFunding(FundingConfigArgs),

    /// Update account funding policy (JSON or file path).
    ///
    /// Example: bulk account-policy '{withdrawFeeUsd:2,minWithdrawUsd:7}'
    /// Example: bulk account-policy account-policy.json5
    #[command(name = "account-policy")]
    AccountPolicy(AccountPolicyArgs),

    /// Set or clear an account open-order override and optionally update the global fallback.
    ///
    /// Example: bulk user-admin <pubkey> --maxorders 500
    /// Example: bulk user-admin <pubkey> --use-global --global-maxorders 10000
    #[command(name = "user-admin")]
    UserAdmin(UserAdminArgs),

    /// Rotate controller keys through the protocol admin multisig.
    Rotate(RotateArgs),

    /// Configure global or per-market rolling-volume trading fees.
    ///
    /// Example: bulk config-fees fee-policy.json5
    #[command(name = "config-fees")]
    ConfigFees(ConfigFeesArgs),

    /// Set or clear a market-specific maker rebate tier override.
    ///
    /// Example: bulk config-maker maker-rebate.json5
    #[command(name = "config-maker")]
    ConfigMaker(ConfigMakerArgs),

    /// Update liquidator configuration (JSON or file path).
    ///
    /// Example: bulk liq-config liquidator.json5
    /// Example: bulk liq-config liquidator.json
    #[command(name = "liq-config")]
    LiqConfig(LiquidatorConfigArgs),

    /// Submit a full correlation matrix.
    #[command(name = "corrs")]
    Corrs(CorrsArgs),

    /// Create and suspend a market book in one admin proposal after configs are in place.
    #[command(name = "add-market")]
    AddMarket(AddMarketArgs),

    /// Open, suspend, or close one or more existing markets.
    ///
    /// Example: bulk market-admin BTC-USD suspend
    /// Example: bulk market-admin BTC-USD,ETH-USD close --price 100000
    #[command(name = "market-admin")]
    MarketAdmin(MarketAdminArgs),

    /// Configure accepted oracle publishers for an instrument.
    ///
    /// Example: bulk pricing-admin BTC bulk
    /// Example: bulk pricing-admin BTC both
    #[command(name = "pricing-admin")]
    PricingAdmin(PricingAdminArgs),

    /// Distribute pending provider fees through the fee multisig.
    HarvestProviderFees(HarvestProviderFeesArgs),
}

impl Command {
    fn uses_deploy_timeout(&self) -> bool {
        matches!(
            self,
            Command::Corrs(_)
                | Command::ConfigFees(_)
                | Command::ConfigMaker(_)
                | Command::AddMarket(_)
                | Command::MarketAdmin(_)
                | Command::PricingAdmin(_)
                | Command::UpdateFunding(_)
                | Command::UserAdmin(_)
                | Command::Rotate(_)
                | Command::HarvestProviderFees(_)
        )
    }
}

fn handle_ledger_info(cli: &Cli) -> eyre::Result<()> {
    let devices = TransactionSigner::list_ledger_devices()?;
    println!("Found {} Ledger device(s).", devices.len());
    for (idx, device) in devices.iter().enumerate() {
        println!(
            "[{}] model={} serial={} host_path={} base_pubkey={}",
            idx + 1,
            device.model,
            if device.serial.is_empty() {
                "<unknown>"
            } else {
                device.serial.as_str()
            },
            if device.host_device_path.is_empty() {
                "<unknown>"
            } else {
                device.host_device_path.as_str()
            },
            device.pubkey,
        );
    }

    let resolved = TransactionSigner::resolve_ledger_with_options(
        &cli.ledger_locator,
        cli.ledger_derivation_path.as_deref(),
        cli.ledger_confirm_key,
        "bulk-cli",
    )?;
    println!();
    println!("Resolved signer:");
    println!("  locator: {}", resolved.locator);
    println!("  derivation_path: {}", resolved.derivation_path);
    println!("  resolved_path: {}", resolved.path);
    println!("  pubkey: {}", resolved.pubkey);
    Ok(())
}

fn handle_config(args: &ConfigArgs, config: &mut CliConfig) -> eyre::Result<()> {
    match &args.command {
        ConfigCommand::Show => {
            let path = crate::common::config_path()?;
            println!("config_path: {}", path.display());
            match config.api_url.as_deref() {
                Some(url) => println!("api_url: {}", url.trim_end_matches('/')),
                None => println!("api_url: <default>"),
            }
        }
        ConfigCommand::SetApiUrl { url } => {
            let value = url.trim_end_matches('/').to_string();
            config.api_url = Some(value.clone());
            config.save()?;
            println!("saved api_url={value}");
        }
        ConfigCommand::ResetApiUrl => {
            config.api_url = None;
            config.save()?;
            println!("reset api_url to default");
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> eyre::Result<()> {
    let cli = Cli::parse();
    let mut stored_config = CliConfig::load()?;
    let api_url = resolve_api_url(cli.api_url.as_deref(), &stored_config);
    let default_timeout = if cli.command.uses_deploy_timeout() {
        Duration::from_secs(120)
    } else {
        Duration::from_secs(15)
    };
    let submit = SubmitOptions {
        preview: cli.preview,
        auto_yes: cli.yes,
    };

    if matches!(&cli.command, Command::LedgerInfo(_)) {
        return handle_ledger_info(&cli);
    }
    if let Command::Config(args) = &cli.command {
        return handle_config(args, &mut stored_config);
    }

    if matches!(
        &cli.command,
        Command::Deposit(_) | Command::WithdrawIntent(_)
    ) {
        if cli.ledger {
            return Err(eyre::eyre!(
                "deposit / withdraw-intent require --private-key (Ledger not supported for on-chain Solana txs yet)"
            ));
        }
        let key = cli.private_key.as_deref().ok_or_else(|| {
            eyre::eyre!("--private-key is required for deposit / withdraw-intent")
        })?;
        let keypair = keypair_from_private_key(key)?;
        return match cli.command {
            Command::Deposit(args) => handle_deposit(&keypair, args, &submit).await,
            Command::WithdrawIntent(args) => handle_withdraw_intent(&keypair, args, &submit).await,
            _ => unreachable!(),
        };
    }

    let signer = if cli.ledger {
        TransactionSigner::from_ledger_with_options(
            &cli.ledger_locator,
            cli.ledger_derivation_path.as_deref(),
            cli.ledger_confirm_key,
            "bulk-cli",
        )?
    } else {
        let key = cli
            .private_key
            .as_deref()
            .ok_or_else(|| eyre::eyre!("--private-key is required unless --ledger is used"))?;
        TransactionSigner::from_private_key(key)?
    };
    let signature_domain = cli
        .signature_domain
        .ok_or_else(|| eyre::eyre!("--signature-domain is required for signed commands"))?;

    let config = HttpConfig {
        base_url: api_url,
        signer: Some(signer),
        signature_domain: Some(signature_domain),
        default_timeout,
    };
    let mut api = BulkHttpClient::new(&config)?;

    match cli.command {
        // Account
        Command::Faucet(args) => handle_faucet(&mut api, args, &submit).await,

        // Orders
        Command::Sweep(args) => handle_algo_order(&mut api, args, &submit, false).await,
        Command::Twap(args) => handle_algo_order(&mut api, args, &submit, true).await,
        Command::Place(args) => handle_place(&mut api, args, &submit).await,
        Command::Modify(args) => handle_modify(&mut api, args, &submit).await,
        Command::Cancel(args) => handle_cancel(&mut api, args, &submit).await,
        Command::CancelAll(args) => handle_cancel_all(&mut api, args, &submit).await,

        // Conditional orders
        Command::Stop(args) => handle_stop(&mut api, args, &submit).await,
        Command::TakeProfit(args) => handle_take_profit(&mut api, args, &submit).await,
        Command::Range(args) => handle_range(&mut api, args, &submit).await,
        Command::Trail(args) => handle_trailing(&mut api, args, &submit).await,

        // Settings
        Command::UpdateLeverage(args) => handle_update_leverage(&mut api, args, &submit).await,
        Command::AgentWallet(args) => handle_agent_wallet(&mut api, args, &submit).await,

        // Sub-accounts
        Command::CreateSubAccount(args) => handle_create_subaccount(&mut api, args, &submit).await,
        Command::RemoveSubAccount(args) => handle_remove_subaccount(&mut api, args, &submit).await,
        Command::Transfer(args) => handle_transfer(&mut api, args, &submit).await,

        // Multisig
        Command::CreateMultisig(args) => handle_create_multisig(&mut api, args, &submit).await,
        Command::UpdateMultisig(args) => {
            handle_update_multisig_policy(&mut api, args, &submit).await
        }
        Command::MultisigApprove(args) => handle_multisig_approve(&mut api, args, &submit).await,
        Command::MultisigReject(args) => handle_multisig_reject(&mut api, args, &submit).await,
        Command::MultisigCancel(args) => handle_multisig_cancel(&mut api, args, &submit).await,
        Command::MultisigExecute(args) => handle_multisig_execute(&mut api, args, &submit).await,
        Command::RiskConfig(args) => handle_risk_config(&mut api, args, &submit).await,
        Command::ActionJson(args) => {
            let raw = if std::path::Path::new(&args.json).is_file() {
                std::fs::read_to_string(&args.json)?
            } else {
                args.json
            };
            let action: bulk_client::transaction::Action = json5::from_str(&raw)?;
            crate::common::submit::submit_actions(&mut api, &submit, vec![action]).await
        }
        Command::UpdateFunding(args) => handle_funding_config(&mut api, args, &submit).await,
        Command::AccountPolicy(args) => handle_account_policy(&mut api, args, &submit).await,
        Command::Rotate(args) => handle_rotate(&mut api, args, &submit).await,
        Command::UserAdmin(args) => handle_user_admin(&mut api, args, &submit).await,
        Command::ConfigFees(args) => handle_config_fees(&mut api, args, &submit).await,
        Command::ConfigMaker(args) => handle_config_maker(&mut api, args, &submit).await,
        Command::LiqConfig(args) => handle_liquidator_config(&mut api, args, &submit).await,
        Command::Corrs(args) => handle_corrs(&mut api, args, &submit).await,
        Command::AddMarket(args) => handle_add_market(&mut api, args, &submit).await,
        Command::MarketAdmin(args) => handle_market_admin(&mut api, args, &submit).await,
        Command::PricingAdmin(args) => handle_pricing_admin(&mut api, args, &submit).await,
        Command::HarvestProviderFees(args) => {
            handle_harvest_provider_fees(&mut api, args, &submit).await
        }
        Command::LedgerInfo(_) => unreachable!("handled before API setup"),
        Command::Config(_) => unreachable!("handled before API setup"),
        Command::Deposit(_) | Command::WithdrawIntent(_) => {
            unreachable!("handled before API setup")
        }
    }
}

fn keypair_from_private_key(key_b58: &str) -> eyre::Result<Keypair> {
    let key_bytes = bs58::decode(key_b58.trim())
        .into_vec()
        .map_err(|e| eyre::eyre!("decode private key: {e}"))?;
    Keypair::try_from(key_bytes.as_slice()).map_err(|e| eyre::eyre!("invalid keypair: {e}"))
}

//
// Unit Tests
//

#[cfg(test)]
mod tests {
    use super::*;
    use solana_signer::Signer;

    #[test]
    fn algo_commands_parse_market_parameters_and_seconds() {
        for name in ["sweep", "twap"] {
            let cli = Cli::try_parse_from([
                "bulk",
                name,
                "buy",
                "BTC-USD",
                "1",
                "--max-duration",
                "120",
                "--periodicity",
                "10",
                "--max-slippage",
                "15",
                "--reduce-only",
                "--iso",
            ])
            .unwrap();
            let args = match cli.command {
                Command::Sweep(a) | Command::Twap(a) => a,
                _ => unreachable!(),
            };
            assert_eq!(args.max_duration, 120);
            assert_eq!(args.periodicity, 10);
            assert_eq!(args.max_slippage, Some(15.0));
            assert!(args.reduce_only && args.iso);
        }
    }

    #[test]
    fn v13_router_and_enablement_commands_parse() {
        let cli = Cli::try_parse_from([
            "bulk",
            "user-admin",
            "11111111111111111111111111111111",
            "--disabled",
            "true",
        ])
        .unwrap();
        assert!(matches!(cli.command, Command::UserAdmin(args) if args.disabled == Some(true)));
        let cli = Cli::try_parse_from(["bulk", "rotate", "router", "replace"]).unwrap();
        assert!(matches!(cli.command, Command::Rotate(args) if args.category == "router"));
        let cli = Cli::try_parse_from([
            "bulk",
            "action-json",
            "{\"rebatePoolAllocation\":{\"allocations\":{}}}",
        ])
        .unwrap();
        assert!(matches!(cli.command, Command::ActionJson(_)));
    }

    #[test]
    fn parse_rotate() {
        for category in ["pythOracle", "oracle", "liquidator"] {
            for mode in ["replace", "append"] {
                let cli = Cli::try_parse_from(["bulk", "rotate", category, mode]).unwrap();
                assert!(cli.command.uses_deploy_timeout());
                let Command::Rotate(args) = cli.command else {
                    panic!("expected rotate")
                };
                assert_eq!(args.category, category);
                assert_eq!(args.mode, mode);
                assert!(args.keys.is_empty());
            }
        }
        assert!(Cli::try_parse_from(["bulk", "rotate", "invalid", "replace"]).is_err());
        assert!(Cli::try_parse_from(["bulk", "rotate", "oracle", "invalid"]).is_err());
        assert!(Cli::try_parse_from(["bulk", "rotate", "oracle", "append", "invalid"]).is_err());
        let cli = Cli::try_parse_from([
            "bulk",
            "rotate",
            "oracle",
            "append",
            "11111111111111111111111111111111",
        ])
        .unwrap();
        let Command::Rotate(args) = cli.command else {
            panic!("expected rotate")
        };
        assert_eq!(args.keys, vec![solana_pubkey::Pubkey::default()]);
        let cli = Cli::try_parse_from([
            "bulk",
            "rotate",
            "oracle",
            "replace",
            "11111111111111111111111111111111,11111111111111111111111111111111",
        ])
        .unwrap();
        let Command::Rotate(args) = cli.command else {
            panic!("expected rotate")
        };
        assert_eq!(args.keys, vec![solana_pubkey::Pubkey::default(); 2]);
    }

    #[test]
    fn parse_new_sdk_actions_and_bip_sources() {
        let cli = Cli::try_parse_from([
            "bulk",
            "harvest-provider-fees",
            "11111111111111111111111111111111",
            "--percentage",
            "25.125",
        ])
        .unwrap();
        assert!(matches!(
            cli.command,
            Command::HarvestProviderFees(HarvestProviderFeesArgs {
                percentage: Some(25.125),
                ..
            })
        ));
        for source in [
            "bip",
            "all",
            "bulk-or-bip",
            "pyth-or-bip",
            "both",
            "bulk",
            "pyth",
        ] {
            assert!(Cli::try_parse_from(["bulk", "pricing-admin", "BTC", source]).is_ok());
        }
    }

    #[test]
    fn onchain_private_key_preserves_identity_and_rejects_malformed_keypairs() {
        let expected = solana_keypair::keypair_from_seed(&[7u8; 32]).unwrap();
        assert_eq!(
            keypair_from_private_key(&bs58::encode(expected.to_bytes()).into_string())
                .unwrap()
                .pubkey(),
            expected.pubkey()
        );
        for length in [0, 31, 32, 33, 63, 65] {
            assert!(
                keypair_from_private_key(&bs58::encode(vec![7u8; length]).into_string()).is_err()
            );
        }
        let mut invalid = expected.to_bytes();
        invalid[63] ^= 1;
        assert!(keypair_from_private_key(&bs58::encode(invalid).into_string()).is_err());
    }

    #[test]
    fn parse_ledger_info_command_without_private_key() {
        let cli = Cli::try_parse_from(["bulk", "ledger-info"]).expect("should parse ledger-info");
        assert!(matches!(cli.command, Command::LedgerInfo(_)));
        assert!(!cli.ledger);
    }

    #[test]
    fn parse_ledger_info_command_with_ledger_flags() {
        let cli = Cli::try_parse_from([
            "bulk",
            "ledger-info",
            "--ledger-locator",
            "usb://ledger",
            "--ledger-derivation-path",
            "0/0",
        ])
        .expect("should parse ledger-info with ledger options");
        assert!(matches!(cli.command, Command::LedgerInfo(_)));
        assert_eq!(cli.ledger_locator, "usb://ledger");
        assert_eq!(cli.ledger_derivation_path.as_deref(), Some("0/0"));
    }

    #[test]
    fn parse_config_set_api_url_command() {
        let cli = Cli::try_parse_from([
            "bulk",
            "config",
            "set-api-url",
            "https://exchange-api.bulk.trade/api/v1",
        ])
        .expect("should parse config set-api-url");
        match cli.command {
            Command::Config(ConfigArgs {
                command: ConfigCommand::SetApiUrl { url },
            }) => {
                assert_eq!(url, "https://exchange-api.bulk.trade/api/v1");
            }
            _ => panic!("expected config set-api-url"),
        }
    }

    #[test]
    fn parse_partial_multisig_signer_update() {
        let first = solana_pubkey::Pubkey::new_unique();
        let second = solana_pubkey::Pubkey::new_unique();
        let multisig = solana_pubkey::Pubkey::new_unique();
        let signers = format!("{first},{second}");
        let cli = Cli::try_parse_from([
            "bulk",
            "update-multisig",
            &multisig.to_string(),
            "--signers",
            &signers,
        ])
        .expect("should parse a signer-only multisig update");

        match cli.command {
            Command::UpdateMultisig(args) => {
                assert_eq!(args.multisig, multisig);
                assert_eq!(args.signers, Some(vec![first, second]));
                assert_eq!(args.threshold, None);
                assert_eq!(args.lock, None);
                assert_eq!(args.lifetime, None);
            }
            _ => panic!("expected update-multisig"),
        }
    }

    #[test]
    fn parse_market_admin_close_with_price() {
        let cli = Cli::try_parse_from([
            "bulk",
            "market-admin",
            "BTC-USD,ETH-USD",
            "close",
            "--price",
            "100000",
        ])
        .expect("should parse market-admin");

        match cli.command {
            Command::MarketAdmin(args) => {
                assert_eq!(args.symbols, ["BTC-USD", "ETH-USD"]);
                assert!(matches!(
                    args.action,
                    crate::commands::MarketActionArg::Close
                ));
                assert_eq!(args.price, Some(100_000.0));
            }
            _ => panic!("expected market-admin"),
        }
    }

    #[test]
    fn parse_account_policy_json() {
        let cli = Cli::try_parse_from([
            "bulk",
            "account-policy",
            "{withdrawFeeUsd:2,minWithdrawUsd:7}",
        ])
        .expect("should parse account-policy");

        match cli.command {
            Command::AccountPolicy(args) => {
                assert_eq!(args.json, "{withdrawFeeUsd:2,minWithdrawUsd:7}");
            }
            _ => panic!("expected account-policy"),
        }
    }

    #[test]
    fn parse_user_admin_account_and_global_limits() {
        let pubkey = "11111111111111111111111111111111";
        let cli = Cli::try_parse_from([
            "bulk",
            "user-admin",
            pubkey,
            "--maxorders",
            "500",
            "--global-maxorders",
            "10000",
        ])
        .expect("should parse user-admin limits");

        match cli.command {
            Command::UserAdmin(args) => {
                assert_eq!(args.pubkey, pubkey.parse().unwrap());
                assert_eq!(args.maxorders, Some(500));
                assert!(!args.use_global);
                assert_eq!(args.global_maxorders, Some(10_000));
            }
            _ => panic!("expected user-admin"),
        }
    }

    #[test]
    fn parse_user_admin_clear_override() {
        let cli = Cli::try_parse_from([
            "bulk",
            "user-admin",
            "11111111111111111111111111111111",
            "--use-global",
        ])
        .expect("should parse user-admin override reset");

        let Command::UserAdmin(args) = cli.command else {
            panic!("expected user-admin");
        };
        assert_eq!(args.maxorders, None);
        assert!(args.use_global);
        assert_eq!(args.global_maxorders, None);
    }

    #[test]
    fn parse_update_funding_json() {
        let json = "{symbol:\"BTC-USD\",rate:0.125,deviationCap:0.0005,fundingCap:0.004,premiumHorizon:3600,notional:100000,samplePeriod:1,meanWindow:3600}";
        let cli = Cli::try_parse_from(["bulk", "update-funding", json])
            .expect("should parse update-funding");

        match cli.command {
            Command::UpdateFunding(args) => assert_eq!(args.json, json),
            _ => panic!("expected update-funding"),
        }
    }

    #[test]
    fn parse_config_fees_file() {
        let cli = Cli::try_parse_from(["bulk", "config-fees", "fees.json5"])
            .expect("should parse config-fees");

        match cli.command {
            Command::ConfigFees(args) => assert_eq!(args.json, "fees.json5"),
            _ => panic!("expected config-fees"),
        }
    }

    #[test]
    fn parse_config_maker_file() {
        let cli = Cli::try_parse_from(["bulk", "config-maker", "maker.json5"])
            .expect("should parse config-maker");

        match cli.command {
            Command::ConfigMaker(args) => assert_eq!(args.json, "maker.json5"),
            _ => panic!("expected config-maker"),
        }
    }

    #[test]
    fn parse_pricing_admin_bulk_source() {
        let cli = Cli::try_parse_from(["bulk", "pricing-admin", "BTC", "bulk"])
            .expect("should parse pricing-admin");

        match cli.command {
            Command::PricingAdmin(args) => {
                assert_eq!(args.instrument, "BTC");
                assert!(matches!(
                    args.source,
                    crate::commands::OracleSourceArg::Bulk
                ));
            }
            _ => panic!("expected pricing-admin"),
        }
    }

    #[test]
    fn parse_deposit_dry_run() {
        let mint = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
        let cli = Cli::try_parse_from([
            "bulk",
            "deposit",
            "--mint",
            mint,
            "--amount",
            "1000000",
            "--dry-run",
        ])
        .expect("should parse deposit");

        match cli.command {
            Command::Deposit(args) => {
                assert_eq!(args.mint.to_string(), mint);
                assert_eq!(args.amount, 1_000_000);
                assert!(args.dry_run);
                assert!(args.user_token_account.is_none());
            }
            _ => panic!("expected deposit"),
        }
    }

    #[test]
    fn parse_withdraw_intent() {
        let mint = "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v";
        let cli =
            Cli::try_parse_from(["bulk", "withdraw-intent", "--mint", mint, "--amount", "500"])
                .expect("should parse withdraw-intent");

        match cli.command {
            Command::WithdrawIntent(args) => {
                assert_eq!(args.mint.to_string(), mint);
                assert_eq!(args.amount, 500);
                assert!(!args.dry_run);
            }
            _ => panic!("expected withdraw-intent"),
        }
    }
}
