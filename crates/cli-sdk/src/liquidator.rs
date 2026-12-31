use bulk_client::transaction::Action;

/// Builds a full liquidator update from a standalone liquidation policy.
///
/// * Preserves local global settings and every unrelated instrument policy.
/// * Uses the local pair override or copies the local wildcard for the new pair.
///
/// # Arguments
/// * `liquidator_config` - JSON5 containing the full liquidator configuration.
/// * `symbol` - Traded pair name, such as PAPER-USD.
///
/// # Returns
/// A full configuration update, or an error for invalid configuration or a missing policy.
pub fn market_liquidator_action(liquidator_config: &str, symbol: &str) -> eyre::Result<Action> {
    let mut config: serde_json::Value = json5::from_str(liquidator_config)?;
    if let Some(serde_json::Value::Object(instruments)) = config.get_mut("instruments") {
        let entries = std::mem::take(instruments)
            .into_iter()
            .map(|(name, mut entry)| {
                let policy = entry.as_object_mut().ok_or_else(|| {
                    eyre::eyre!("liquidator instrument '{name}' must be an object")
                })?;
                policy.insert("symbol".into(), serde_json::Value::String(name));
                Ok(entry)
            })
            .collect::<eyre::Result<Vec<_>>>()?;
        config["instruments"] = serde_json::Value::Array(entries);
    }
    let mut config: bulk_client::msgs::liquidator::LiqConfig = serde_json::from_value(config)?;
    let mut policy = if let Some(policy) = config
        .instruments
        .iter()
        .find(|entry| entry.symbol == symbol)
    {
        policy.clone()
    } else {
        let mut matches = config
            .instruments
            .iter()
            .filter(|entry| entry.symbol == "*");
        let policy = matches
            .next()
            .ok_or_else(|| eyre::eyre!("liquidator configuration has no wildcard '*' policy"))?
            .clone();
        if matches.next().is_some() {
            eyre::bail!("liquidator configuration has multiple wildcard policies");
        }
        policy
    };
    config.instruments.retain(|entry| entry.symbol != symbol);
    policy.symbol = symbol.into();
    config.instruments.push(policy);
    Ok(Action::UpdateLiquidatorConfig(config))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn liquidator_uses_standalone_config_and_preserves_policies() {
        use bulk_client::msgs::liquidator::{ExecutionMode, LiqConfig, LiqConfigByInstrument};
        let wildcard = LiqConfigByInstrument {
            symbol: "*".into(),
            execution_mode: ExecutionMode::Paused,
            max_exposure: 12345.0,
            apply_reserve: true,
            ..Default::default()
        };
        let existing = LiqConfigByInstrument {
            symbol: "BTC-USD".into(),
            max_exposure: 999.0,
            ..wildcard.clone()
        };
        let config = LiqConfig {
            cross_exposure: 45678.0,
            instruments: vec![wildcard.clone(), existing.clone()],
            ..Default::default()
        };
        let array = serde_json::to_value(&config).unwrap();
        let mut object = array.clone();
        object["instruments"] = serde_json::json!({
            "*": wildcard, "BTC-USD": existing
        });
        for raw in [array.clone(), object] {
            let Action::UpdateLiquidatorConfig(updated) =
                market_liquidator_action(&raw.to_string(), "FOO-USD").unwrap()
            else {
                panic!("wrong action")
            };
            assert_eq!(updated.cross_exposure, config.cross_exposure);
            assert_eq!(updated.instruments.len(), 3);
            let new = updated.instruments.last().unwrap();
            assert_eq!(new.symbol, "FOO-USD");
            let mut copied = serde_json::to_value(new).unwrap();
            copied["symbol"] = serde_json::json!("*");
            assert_eq!(copied, serde_json::to_value(&wildcard).unwrap());
            for policy in &config.instruments {
                let preserved = updated
                    .instruments
                    .iter()
                    .find(|x| x.symbol == policy.symbol)
                    .unwrap();
                assert_eq!(
                    serde_json::to_value(preserved).unwrap(),
                    serde_json::to_value(policy).unwrap()
                );
            }
        }
        let mut pair_policy = existing.clone();
        pair_policy.max_exposure = 321.0;
        pair_policy.volume_min = 143.0;
        let mut default_policy = wildcard.clone();
        default_policy.max_exposure = 654.0;
        let local = serde_json::json!({"cross_exposure": 87654.0, "scoring_skew": 0.5, "toxicity": 12.0, "instruments": {
            "BTC-USD": pair_policy,
            "*": default_policy
        }})
        .to_string();
        for target in ["BTC-USD", "FOO-USD"] {
            let Action::UpdateLiquidatorConfig(updated) =
                market_liquidator_action(&local, target).unwrap()
            else {
                panic!("wrong action")
            };
            let policies: Vec<_> = updated
                .instruments
                .iter()
                .filter(|p| p.symbol == target)
                .collect();
            assert_eq!(policies.len(), 1);
            assert_eq!(
                policies[0].max_exposure,
                if target == "BTC-USD" { 321.0 } else { 654.0 }
            );
            if target == "BTC-USD" {
                assert_eq!(policies[0].volume_min, 143.0);
            }
            assert_eq!(updated.cross_exposure, 87654.0);
            let preserved_wildcard = updated
                .instruments
                .iter()
                .find(|p| p.symbol == "*")
                .unwrap();
            assert_eq!(preserved_wildcard.max_exposure, 654.0);
        }
        assert!(market_liquidator_action("{}", "FOO-USD").is_err());
        let mut missing = array.clone();
        missing["instruments"] = serde_json::json!([]);
        assert!(market_liquidator_action(&missing.to_string(), "FOO-USD").is_err());
        let mut duplicate = array;
        duplicate["instruments"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::to_value(wildcard).unwrap());
        assert!(market_liquidator_action(&duplicate.to_string(), "FOO-USD").is_err());
    }
}
