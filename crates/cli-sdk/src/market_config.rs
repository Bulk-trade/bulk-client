use bulk_client::msgs::{AddMarket, ConfigFunding, OpaqueAction};
use bulk_client::transaction::Action;
use bulk_sdk_core::data::models::{BarModelConfig, TickModelConfig};
use bulk_sdk_core::markets::with_security_context;
use bulk_sdk_core::models::margin::RiskCube;
use bulk_sdk_core::models::signals::bulk_funding1::BulkFunding1;
use bulk_sdk_core::models::signals::{WrappedBarFunction1D, WrappedTickFunctionMD};
use bulk_sdk_core::securities::{Security, SecurityMap};
use bulk_sdk_core::time_epoch_ns;
use std::path::{Path, PathBuf};

use crate::serialization::opaque_action;

/// Builds the complete ordered action list for a new market, using its config namespace.
///
/// * Reads the currency, perpetual, tier references, and executor funding configuration.
/// * Loads securities from the supplied configuration tree, including the new market.
/// * Validates and serializes securities, reference models, and the risk surface.
/// * Selects and validates executor funding parameters before appending market creation.
///
/// # Arguments
/// * `config_dir` - Root of the securities, models, and risk configuration tree.
/// * `executor_config` - Executor JSON5 file supplying funding defaults and overrides.
/// * `symbol` - Underlier currency name, such as PAPER.
/// * `tier` - Reference tier: low, medium, or high.
/// * `skip_currency` - Whether the currency already exists on the exchange.
///
/// # Returns
/// An error when a definition, model, symbol, or risk surface is invalid.
pub fn create_market_actions(
    config_dir: &Path,
    executor_config: &Path,
    symbol: &str,
    tier: &str,
    skip_currency: bool,
) -> eyre::Result<Vec<Action>> {
    let plan = read_market_plan(
        config_dir,
        executor_config,
        symbol,
        Some(tier),
        skip_currency,
    )?;
    build_market_actions(plan)
}

/// Builds a market proposal from symbol-specific models and risk configuration.
///
/// * Reads the currency, perpetual, named models, risk surface, and funding configuration.
/// * Validates the configuration and builds the ordered market actions.
///
/// # Arguments
/// * `config_dir` - Root of the securities, models, and risk configuration tree.
/// * `executor_config` - Executor JSON5 file supplying funding defaults and overrides.
/// * `symbol` - Underlier currency name used for model and risk filenames.
/// * `skip_currency` - Whether the currency already exists on the exchange.
///
/// # Returns
/// An error when a required file is missing or its configuration is invalid.
pub fn create_named_market_actions(
    config_dir: &Path,
    executor_config: &Path,
    symbol: &str,
    skip_currency: bool,
) -> eyre::Result<Vec<Action>> {
    let plan = read_market_plan(config_dir, executor_config, symbol, None, skip_currency)?;
    build_market_actions(plan)
}

// ───── Configuration Discovery ───────────────────────────────────────────────────────────────────

fn read_market_plan(
    config_dir: &Path,
    executor_config: &Path,
    symbol: &str,
    tier: Option<&str>,
    skip_currency: bool,
) -> eyre::Result<MarketPlan> {
    if symbol.is_empty()
        || !symbol.as_bytes()[0].is_ascii_uppercase()
        || !symbol
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
    {
        eyre::bail!("symbol must be an uppercase currency name, e.g. PAPER");
    }
    if tier.is_some_and(|tier| !matches!(tier, "low" | "medium" | "high")) {
        eyre::bail!("tier must be low, medium, or high");
    }
    let securities_dir = config_dir.join("securities");
    let currency =
        read_security_definition(&securities_dir.join("currencies.json5"), symbol, "Currency")?;
    let pair = format!("{symbol}-USD");
    let perpetual =
        read_security_definition(&securities_dir.join("perpetuals.json5"), &pair, "Perpetual")?;
    if perpetual.get("pccy").and_then(serde_json::Value::as_str) != Some(symbol)
        || perpetual.get("qccy").and_then(serde_json::Value::as_str) != Some("USD")
    {
        eyre::bail!("perpetual must have the selected underlier and USD quote currency");
    }
    let mut securities = Vec::new();
    if !skip_currency {
        securities.push(currency);
    }
    securities.push(perpetual);
    let risk_csv = match tier {
        Some(tier) => config_dir.join("risk/ref").join(format!("{tier}.csv")),
        None => config_dir.join("risk").join(format!("{symbol}.csv")),
    };
    if !risk_csv.is_file() {
        eyre::bail!("missing risk configuration: {}", risk_csv.display());
    }
    Ok(MarketPlan {
        symbol: symbol.into(),
        securities_dir,
        securities,
        volatility: read_market_model(config_dir, "volatility", tier, symbol)?,
        fairprice: read_market_model(config_dir, "fairprice", tier, symbol)?,
        regime: read_market_model(config_dir, "regime", tier, symbol)?,
        risk_csv,
        executor_config: read_config(executor_config)?,
    })
}

fn read_security_definition(
    path: &Path,
    name: &str,
    kind: &str,
) -> eyre::Result<serde_json::Value> {
    let definitions: Vec<serde_json::Value> = json5::from_str(&read_config(path)?)?;
    select_security_definition(definitions, name, kind)
}

fn select_security_definition(
    definitions: Vec<serde_json::Value>,
    name: &str,
    kind: &str,
) -> eyre::Result<serde_json::Value> {
    let mut matches = definitions.into_iter().filter(|item| {
        item.get("name").and_then(serde_json::Value::as_str) == Some(name)
            || item
                .get("aliases")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|aliases| aliases.iter().any(|alias| alias.as_str() == Some(name)))
    });
    let definition = matches
        .next()
        .ok_or_else(|| eyre::eyre!("missing {kind} named {name}"))?;
    if matches.next().is_some()
        || definition.get("type").and_then(serde_json::Value::as_str) != Some(kind)
    {
        eyre::bail!("expected exactly one {kind} named {name}");
    }
    Ok(definition)
}

/// Reads a named model directly or expands a BIP1 tier reference.
fn read_market_model(
    config_dir: &Path,
    kind: &str,
    tier: Option<&str>,
    symbol: &str,
) -> eyre::Result<String> {
    match tier {
        Some(tier) => read_reference(config_dir, kind, tier, symbol),
        None => read_config(
            &config_dir
                .join("models")
                .join(kind)
                .join(format!("{symbol}.json5")),
        ),
    }
}

fn read_reference(config_dir: &Path, kind: &str, tier: &str, symbol: &str) -> eyre::Result<String> {
    let directory = config_dir.join("models").join(kind).join("ref");
    let candidates = [
        directory.join(format!("{tier}.json5")),
        directory.join(format!("BIP1_{}.json5", tier.to_uppercase())),
    ];
    let matches: Vec<_> = candidates.iter().filter(|path| path.is_file()).collect();
    if matches.len() != 1 {
        eyre::bail!("expected exactly one {kind} reference: {candidates:?}");
    }
    Ok(read_config(matches[0])?.replace("SYMBOL", symbol))
}

fn read_config(path: &Path) -> eyre::Result<String> {
    std::fs::read_to_string(path)
        .map_err(|error| eyre::eyre!("failed to read {}: {error}", path.display()))
}

// ───── Action Construction ────────────────────────────────────────────────────────────────────────

fn build_market_actions(plan: MarketPlan) -> eyre::Result<Vec<Action>> {
    let securities = SecurityMap::from_config_dir(&plan.securities_dir)
        .map_err(|error| eyre::eyre!("{error:#}"))?;
    let instrument = securities
        .mktid_for(&plan.symbol)
        .ok_or_else(|| eyre::eyre!("unknown currency {}", plan.symbol))?;
    let mut actions = Vec::new();
    for definition in plan.securities {
        let security: Security = serde_json::from_str(&serde_json::to_string(&definition)?)?;
        security
            .validate(None)
            .map_err(|error| eyre::eyre!("{error:#}"))?;
        actions.push(opaque_action(security, Action::ConfigSecurity, "security")?);
    }
    with_security_context(&securities, || -> eyre::Result<()> {
        let stamp = time_epoch_ns();
        let mut vol: WrappedBarFunction1D = json5::from_str(&plan.volatility)?;
        vol.rehydrate(&securities)
            .map_err(|error| eyre::eyre!("{error:#}"))?;
        vol.validate().map_err(|error| eyre::eyre!("{error:#}"))?;
        actions.push(opaque_action(
            BarModelConfig {
                stamp,
                instrument,
                signal: vol,
            },
            Action::ConfigVolatility,
            "volatility",
        )?);
        let mut fair: WrappedTickFunctionMD = json5::from_str(&plan.fairprice)?;
        fair.rehydrate(&securities)
            .map_err(|error| eyre::eyre!("{error:#}"))?;
        fair.validate().map_err(|error| eyre::eyre!("{error:#}"))?;
        actions.push(opaque_action(
            TickModelConfig {
                stamp,
                instrument,
                signal: fair,
            },
            Action::ConfigFairPrice,
            "fair price",
        )?);
        let mut regime: WrappedBarFunction1D = json5::from_str(&plan.regime)?;
        regime
            .rehydrate(&securities)
            .map_err(|error| eyre::eyre!("{error:#}"))?;
        regime
            .validate()
            .map_err(|error| eyre::eyre!("{error:#}"))?;
        actions.push(opaque_action(
            BarModelConfig {
                stamp,
                instrument,
                signal: regime,
            },
            Action::ConfigRegime,
            "regime",
        )?);
        Ok(())
    })?;
    let cube = RiskCube::from_csv(
        time_epoch_ns(),
        instrument,
        plan.risk_csv
            .to_str()
            .ok_or_else(|| eyre::eyre!("risk path must be UTF-8"))?,
    )
    .map_err(|error| eyre::eyre!("{error:#}"))?;
    actions.push(Action::ConfigRisk(OpaqueAction {
        meta: Default::default(),
        payload: cube
            .to_bytes()
            .map_err(|error| eyre::eyre!("encode risk cube: {error}"))?,
    }));
    let symbol = format!("{}-USD", plan.symbol);
    let market_id = securities
        .mktid_for(&symbol)
        .ok_or_else(|| eyre::eyre!("unknown perpetual {symbol}"))?;
    let symbol = securities.symbol(market_id);
    let funding = funding_config_for(&plan.executor_config, &symbol)?;
    BulkFunding1::new(
        &securities,
        market_id,
        funding.sample_period,
        funding.mean_window,
        funding.notional,
        funding.rate,
        funding.deviation_cap,
        funding.funding_cap,
        funding.premium_horizon,
    )
    .map_err(|error| eyre::eyre!("invalid funding for {symbol}: {error:#}"))?;
    actions.push(Action::ConfigFunding(funding));
    actions.push(Action::AddMarket(AddMarket {
        symbol: symbol.as_str().into(),
        meta: Default::default(),
    }));
    Ok(actions)
}

struct MarketPlan {
    symbol: String,
    securities_dir: PathBuf,
    securities: Vec<serde_json::Value>,
    volatility: String,
    fairprice: String,
    regime: String,
    risk_csv: PathBuf,
    executor_config: String,
}

/// Selects the complete pair override, or the wildcard funding defaults, from executor JSON5.
fn funding_config_for(executor_config: &str, symbol: &str) -> eyre::Result<ConfigFunding> {
    let executor: serde_json::Value = json5::from_str(executor_config)?;
    let configs = executor
        .get("funding")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| eyre::eyre!("executor config must contain a funding object"))?;
    let selected = configs
        .get(symbol)
        .or_else(|| configs.get("*"))
        .ok_or_else(|| eyre::eyre!("no funding override for {symbol} or wildcard default"))?;
    let parameters = selected
        .as_object()
        .ok_or_else(|| eyre::eyre!("funding for {symbol} must be an object"))?;
    let mut wire = serde_json::Map::new();
    wire.insert("symbol".into(), serde_json::Value::String(symbol.into()));
    for (source, target) in [
        ("rate", "rate"),
        ("deviation_cap", "deviationCap"),
        ("funding_cap", "fundingCap"),
        ("premium_horizon", "premiumHorizon"),
        ("notional", "notional"),
        ("sample_period", "samplePeriod"),
        ("mean_window", "meanWindow"),
    ] {
        let value = parameters
            .get(source)
            .ok_or_else(|| eyre::eyre!("funding for {symbol} is missing {source}"))?;
        wire.insert(target.into(), value.clone());
    }
    Ok(serde_json::from_value(serde_json::Value::Object(wire))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    const RAW_RISK_CSV: &str = "side,threshold,leverage,regime,duration,cvar(99):start,cvar(99):end,p,liq\nBuy,5,2,-1,60,-20,-30,0.9,0.1\nSell,5,2,-1,60,-25,-35,0.8,0.2\n";

    #[test]
    fn market_creation_uploads_a_raw_cube_before_adding_the_market() {
        use bulk_sdk_core::config::ConfigAssets;
        let root = std::env::temp_dir().join(format!(
            "bulk-market-risk-cube-{}-{}",
            std::process::id(),
            time_epoch_ns()
        ));
        std::fs::create_dir_all(root.join("securities")).unwrap();
        for path in ConfigAssets::assets_under("securities")
            .filter(|p| p.ends_with(".json") || p.ends_with(".json5"))
        {
            let name = Path::new(path.as_ref()).file_name().unwrap();
            std::fs::write(
                root.join("securities").join(name),
                ConfigAssets::get_text(path.as_ref()).unwrap(),
            )
            .unwrap();
        }
        let risk_csv = root.join("risk.csv");
        std::fs::write(&risk_csv, RAW_RISK_CSV).unwrap();
        let plan = MarketPlan {
            symbol: "BTC".into(),
            securities_dir: root.join("securities"),
            securities: Vec::new(),
            volatility: ConfigAssets::get_text("models/volatility/BTC.json5").unwrap(),
            fairprice: ConfigAssets::get_text("models/fairprice/BTC.json5").unwrap(),
            regime: ConfigAssets::get_text("models/regime/BTC.json5").unwrap(),
            risk_csv,
            executor_config: ConfigAssets::get_text("executor-mainnet.json5").unwrap(),
        };
        let actions = build_market_actions(plan).unwrap();
        let position = actions
            .iter()
            .position(|a| matches!(a, Action::ConfigRisk(_)))
            .unwrap();
        let Action::ConfigRisk(action) = &actions[position] else {
            unreachable!()
        };
        let cube = RiskCube::from_bytes(&action.payload).unwrap();
        assert_eq!(cube.duration_values(), &[60.0]);
        assert!(matches!(actions.last(), Some(Action::AddMarket(_))));
        assert!(position < actions.len() - 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn discovers_tier_references_and_substitutes_new_symbol() {
        let root = std::env::temp_dir().join(format!(
            "bulk-create-market-{}-{}",
            std::process::id(),
            time_epoch_ns()
        ));
        std::fs::create_dir_all(root.join("securities")).unwrap();
        std::fs::write(
            root.join("securities/currencies.json5"),
            r#"// Currency definitions
[{name: "FOO", type: "Currency",},]"#,
        )
        .unwrap();
        std::fs::write(
            root.join("securities/perpetuals.json5"),
            r#"// Perpetual definitions
[{name: "FOO-USD", type: "Perpetual", pccy: "FOO", qccy: "USD",},]"#,
        )
        .unwrap();
        let executor = root.join("executor.json5");
        std::fs::write(&executor, "// JSON5\n{funding: {},}").unwrap();
        std::fs::create_dir_all(root.join("risk/ref")).unwrap();
        for tier in ["low", "medium", "high"] {
            std::fs::write(root.join(format!("risk/ref/{tier}.csv")), "fixture").unwrap();
            for kind in ["volatility", "fairprice", "regime"] {
                let directory = root.join(format!("models/{kind}/ref"));
                std::fs::create_dir_all(&directory).unwrap();
                std::fs::write(
                    directory.join(format!("{tier}.json5")),
                    r#"{"instrument":"SYMBOL-USD"}"#,
                )
                .unwrap();
            }
            let plan = read_market_plan(&root, &executor, "FOO", Some(tier), false).unwrap();
            assert_eq!(plan.securities.len(), 2);
            assert_eq!(plan.securities[0]["type"], "Currency");
            assert_eq!(plan.securities[1]["type"], "Perpetual");
            for model in [plan.volatility, plan.fairprice, plan.regime] {
                assert!(model.contains("FOO-USD") && !model.contains("SYMBOL"));
            }
            assert!(plan.risk_csv.ends_with(format!("{tier}.csv")));
        }
        assert_eq!(
            read_market_plan(&root, &executor, "FOO", Some("low"), true)
                .unwrap()
                .securities
                .len(),
            1
        );
        assert!(read_market_plan(&root, &executor, "BAR", Some("low"), false).is_err());
        assert!(read_market_plan(&root, &executor, "../FOO", Some("low"), false).is_err());
        std::fs::remove_file(root.join("models/regime/ref/low.json5")).unwrap();
        assert!(read_market_plan(&root, &executor, "FOO", Some("low"), false).is_err());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn security_selection_rejects_missing_duplicate_and_wrong_type() {
        let currency = serde_json::json!({"name":"FOO", "type":"Currency"});
        assert!(select_security_definition(vec![currency.clone()], "FOO", "Currency").is_ok());
        assert!(select_security_definition(vec![currency.clone()], "BAR", "Currency").is_err());
        assert!(select_security_definition(vec![currency.clone()], "FOO", "Perpetual").is_err());
        assert!(
            select_security_definition(vec![currency.clone(), currency], "FOO", "Currency")
                .is_err()
        );
    }

    #[test]
    fn security_selection_resolves_aliases_and_rejects_collisions() {
        let silver = serde_json::json!({
            "name": "SILVER-USD", "aliases": ["XAG-USD"], "type": "Perpetual"
        });
        assert_eq!(
            select_security_definition(vec![silver.clone()], "XAG-USD", "Perpetual").unwrap(),
            silver
        );
        let collision = serde_json::json!({"name": "XAG-USD", "type": "Perpetual"});
        assert!(
            select_security_definition(vec![silver, collision], "XAG-USD", "Perpetual").is_err()
        );
    }

    #[test]
    fn funding_uses_pair_override_or_wildcard_without_merging() {
        let default = serde_json::json!({"rate":0.125,"deviation_cap":0.625,"funding_cap":30,
            "premium_horizon":8,"notional":25000,"sample_period":5,"mean_window":720});
        let mut pair = default.clone();
        pair["notional"] = serde_json::json!(1000);
        let config = serde_json::json!({"funding":{"*":default,"FOO-USD":pair}});
        let raw = config.to_string();
        let direct = funding_config_for(&raw, "FOO-USD").unwrap();
        assert_eq!(direct.notional, 1000.0);
        assert_eq!(direct.symbol, "FOO-USD");
        let fallback = funding_config_for(&raw, "BAR-USD").unwrap();
        assert_eq!(fallback.notional, 25000.0);
        assert_eq!(fallback.symbol, "BAR-USD");
        let mut invalid = config;
        invalid["funding"]["FOO-USD"]
            .as_object_mut()
            .unwrap()
            .remove("premium_horizon");
        assert!(funding_config_for(&invalid.to_string(), "FOO-USD").is_err());
        assert!(funding_config_for("{funding: {},}", "FOO-USD").is_err());
        assert!(funding_config_for("{}", "FOO-USD").is_err());
        assert!(funding_config_for("// JSON5 comment\n{funding:{'*':null,},}", "FOO-USD").is_err());
    }
}
