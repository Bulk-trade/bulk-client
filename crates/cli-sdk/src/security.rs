use crate::serialization::opaque_action;
use bulk_client::transaction::Action;
use bulk_sdk_core::securities::Security;

/// Builds security-configuration actions for one administrative proposal.
///
/// * Accepts one definition or an array and preserves the input order.
/// * Validates every definition before returning any actions.
///
/// # Arguments
/// * `json` - Inline JSON/JSON5 containing a security definition or an array of definitions.
///
/// # Returns
/// An error when parsing or serialization fails, or the array is empty.
pub fn config_security_actions(json: &str) -> eyre::Result<Vec<Action>> {
    let value: serde_json::Value =
        json5::from_str(json).map_err(|error| eyre::eyre!("invalid security config: {error}"))?;
    let definitions = match value {
        serde_json::Value::Array(definitions) => definitions,
        definition => vec![definition],
    };
    if definitions.is_empty() {
        eyre::bail!("security config array must not be empty");
    }
    definitions
        .into_iter()
        .enumerate()
        .map(|(index, definition)| {
            // SDK order types deserialize through borrowed strings, which an owned
            // Value deserializer cannot supply. Parse from text to retain borrowing.
            let json = serde_json::to_string(&definition)?;
            let security: Security = serde_json::from_str(&json).map_err(|error| {
                eyre::eyre!("invalid security config at index {index}: {error}")
            })?;
            opaque_action(security, Action::ConfigSecurity, "security config")
        })
        .collect()
}

/// Builds a security-configuration action using the native SDK security type.
///
/// # Arguments
/// * `json` - Inline JSON/JSON5 containing one complete security definition.
///
/// # Returns
/// An error when parsing or serialization fails.
pub fn config_security_action(json: &str) -> eyre::Result<Action> {
    let security: Security =
        json5::from_str(json).map_err(|error| eyre::eyre!("invalid security config: {error}"))?;
    opaque_action(security, Action::ConfigSecurity, "security config")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn security_config_accepts_single_and_array_in_order() {
        let first = r#"{type:'Currency',name:'SPACEX',pyth:3314,dollarQuoted:true,
            dollarEquivalent:false,priceBound:50.0,sid:155,decimals:8}"#;
        let second = first.replace("SPACEX", "SNDK").replace("155", "156");
        let array = format!("[// Preserve JSON5 support\n{first},{second},]");
        for (input, expected) in [
            (first.to_owned(), vec![first]),
            (array, vec![first, &second]),
        ] {
            let actions = config_security_actions(&input).unwrap();
            assert_eq!(actions.len(), expected.len());
            for (action, definition) in actions.into_iter().zip(expected) {
                let Action::ConfigSecurity(actual) = action else {
                    panic!("expected ConfigSecurity");
                };
                let Action::ConfigSecurity(expected) = config_security_action(definition).unwrap()
                else {
                    panic!("expected ConfigSecurity");
                };
                assert_eq!(actual.payload, expected.payload);
            }
        }
        let error = config_security_actions(&format!("[{first},{{type:'Invalid'}}]")).unwrap_err();
        assert!(error.to_string().contains("index 1"));
    }

    #[test]
    fn security_config_accepts_perpetual_order_types_in_mixed_batch() {
        let currency = r#"{"type":"Currency","name":"SPACEX","pyth":3314,"dollarQuoted":true,"dollarEquivalent":false,"priceBound":50.0,"sid":155,"decimals":8}"#;
        let perpetual = r#"{"type":"Perpetual","name":"SPACEX-USD","aliases":["FXP-SPACEX-USD-BULK"],"sid":28,"decimals":8,"venue":"Bulk","marginMode":"Cross","pricePrecision":3,"sizePrecision":4,"minNotional":50.0,"leverage":{"min":2.0,"max":10.0,"notional_0":100000.0,"notional_half":300000.0},"maxDepth":5000.0,"max_impact":400,"slippage":100,"stop_slippage":200,"pccy":"SPACEX","qccy":"USD","funding":"1hr","ordertypes":["Limit","Market"],"tif":["GTC","IOC"]}"#;
        for input in [perpetual.to_owned(), format!("[{currency},{perpetual}]")] {
            let actions = config_security_actions(&input).unwrap();
            let Action::ConfigSecurity(action) = actions.last().unwrap() else {
                panic!("expected ConfigSecurity");
            };
            let expected: Security = serde_json::from_str(perpetual).unwrap();
            assert_eq!(action.payload, bincode::serialize(&expected).unwrap());
            assert_eq!(actions.len(), if input.starts_with('[') { 2 } else { 1 });
        }
    }

    #[test]
    fn security_config_rejects_empty_arrays_and_invalid_input() {
        for input in ["[]", "null", "42", "{}", "[[]]", "[", "invalid"] {
            assert!(config_security_actions(input).is_err(), "accepted {input}");
        }
    }
}
