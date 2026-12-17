use bulk_client::{msgs::OpaqueAction, transaction::Action};
use bulk_sdk_core::{models::margin::RiskCube, securities::SecurityMap, time_epoch_ns};
/// Builds a raw risk-cube action; calibration is performed by the executor.
///
/// # Arguments
/// * `coin` - Registered SDK security name.
/// * `csv` - Path to raw observations with duration and cvar(99):start/end columns.
///
/// # Returns
/// An error when the security is unknown, CSV is invalid, or serialization fails.
pub fn config_risk_action(coin: &str, csv: &str) -> eyre::Result<Action> {
    let securities = SecurityMap::from_configs().map_err(|error| eyre::eyre!("{error:#}"))?;
    let instrument = securities
        .mktid_for(coin)
        .ok_or_else(|| eyre::eyre!("invalid risk-cube coin '{coin}'"))?;
    let cube = RiskCube::from_csv(time_epoch_ns(), instrument, csv)
        .map_err(|error| eyre::eyre!("invalid risk-cube CSV '{csv}': {error}"))?;
    Ok(Action::ConfigRisk(OpaqueAction {
        meta: Default::default(),
        payload: cube
            .to_bytes()
            .map_err(|error| eyre::eyre!("encode risk cube: {error}"))?,
    }))
}

/// Builds a collateral haircut configuration from a validated SDK CSV.
/// The executor must include the ConfigHaircutMatrix backport.
pub fn config_haircut_action(coin: &str, csv: &str) -> eyre::Result<Action> {
    let securities = SecurityMap::from_configs().map_err(|error| eyre::eyre!("{error:#}"))?;
    let instrument = securities
        .mktid_for(coin)
        .ok_or_else(|| eyre::eyre!("invalid haircut coin '{coin}'"))?;
    let matrix =
        bulk_sdk_core::models::haircut::HaircutMatrix::from_csv(time_epoch_ns(), instrument, csv)
            .map_err(|error| eyre::eyre!("invalid haircut CSV '{csv}': {error}"))?;
    Ok(Action::ConfigHaircutMatrix(OpaqueAction {
        payload: matrix
            .to_bytes()
            .map_err(|error| eyre::eyre!("encode haircut matrix: {error}"))?,
        meta: Default::default(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    const RAW_RISK_CSV: &str = "side,threshold,leverage,regime,duration,cvar(99):start,cvar(99):end,p,liq\nBuy,5,2,-1,60,-20,-30,0.9,0.1\nSell,5,2,-1,60,-25,-35,0.8,0.2\n";

    #[test]
    fn risk_upload_serializes_only_validated_raw_observations() {
        let root = std::env::temp_dir().join(format!(
            "bulk-risk-cube-{}-{}",
            std::process::id(),
            time_epoch_ns()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("risk.csv");
        std::fs::write(&path, RAW_RISK_CSV).unwrap();
        let Action::ConfigRisk(action) = config_risk_action("BTC", path.to_str().unwrap()).unwrap()
        else {
            panic!("risk action")
        };
        let cube = RiskCube::from_bytes(&action.payload).unwrap();
        let securities = SecurityMap::from_configs().unwrap();
        assert_eq!(cube.instrument(), securities.mktid_for("BTC").unwrap());
        assert_eq!(cube.duration_values(), &[60.0]);
        assert_eq!(cube.lambda_values(), &[0.05]);
        assert_eq!(cube.leverage_values(), &[2.0]);
        assert_eq!(cube.regime_values(), &[-1]);
        assert_eq!(cube.points(bulk_sdk_core::Side::Buy)[0].loss_start, -20.0);
        assert_eq!(cube.points(bulk_sdk_core::Side::Sell)[0].loss_end, -35.0);
        // Raw uploads require no local liquidation policy or calibration.
        assert_eq!(cube.to_bytes().unwrap(), action.payload);
        assert!(config_risk_action("UNKNOWN_RISK_COIN", path.to_str().unwrap()).is_err());
        std::fs::write(&path, RAW_RISK_CSV.replace("cvar(99)", "E[x]")).unwrap();
        assert!(config_risk_action("BTC", path.to_str().unwrap()).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn haircut_upload_validates_csv_and_roundtrips() {
        use bulk_sdk_core::models::haircut::HaircutMatrix;
        let path = std::env::temp_dir().join(format!(
            "bulk-haircut-{}-{}.csv",
            std::process::id(),
            time_epoch_ns()
        ));
        std::fs::write(
            &path,
            "regime,window,simple_loss_cvar(99)_bps\n-1,5,500\n1,5,200\n",
        )
        .unwrap();
        let Action::ConfigHaircutMatrix(action) =
            config_haircut_action("BTC", path.to_str().unwrap()).unwrap()
        else {
            panic!("haircut action")
        };
        let matrix = HaircutMatrix::from_bytes(&action.payload).unwrap();
        assert_eq!(
            matrix.instrument(),
            SecurityMap::from_configs()
                .unwrap()
                .mktid_for("BTC")
                .unwrap()
        );
        assert_eq!(matrix.losses(), &[0.05, 0.02]);
        assert_eq!(matrix.execution_periods(), &[300.0]);
        assert!(config_haircut_action("UNKNOWN", path.to_str().unwrap()).is_err());
        std::fs::write(&path, "regime,window,simple_loss_cvar(99)_bps\n-1,5,-1\n").unwrap();
        assert!(config_haircut_action("BTC", path.to_str().unwrap()).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn risk_upload_compresses_representative_surface() {
        use bulk_sdk_core::config::ConfigAssets;
        let path = std::env::temp_dir().join(format!(
            "bulk-risk-compressed-{}-{}.csv",
            std::process::id(),
            time_epoch_ns()
        ));
        std::fs::write(&path, ConfigAssets::get_text("risk/BTC.csv").unwrap()).unwrap();
        let Action::ConfigRisk(action) = config_risk_action("BTC", path.to_str().unwrap()).unwrap()
        else {
            panic!("risk action")
        };
        let cube = RiskCube::from_bytes(&action.payload).unwrap();
        assert!(action.payload.len() < bincode::serialize(&cube).unwrap().len());
        std::fs::remove_file(path).unwrap();
    }
}
