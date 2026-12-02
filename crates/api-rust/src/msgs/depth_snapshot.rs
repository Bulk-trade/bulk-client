use crate::transaction::ActionMeta;
use std::sync::Arc;

/// Cumulative base depth on a shared logarithmic spread grid.
///
/// Knot zero represents zero bps; remaining knots are logarithmically spaced using
/// `log_min` and `log_range`, as in the SDK's `DepthCurve` representation.
/// Values use eight-decimal fixed-point integers for signing and binary transport,
/// and canonical decimal strings in JSON. log_min is signed; sizes allow zero.
/// The executor resolves `symbol`, applies the same publisher authorization as `Price`,
/// and converts validated depth into unsmoothed execution impact and rolling sweep costs.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct DepthSnapshot {
    /// Timestamp of the depth observation.
    pub stamp: u64,
    /// Instrument whose base quantity is represented.
    pub symbol: Arc<str>,
    /// Shared positive reference used to interpret both sides' spread offsets.
    #[serde(with = "super::depth_fixed_point::positive")]
    pub reference_price: f64,
    /// Natural logarithm of the first positive spread, expressed in basis points.
    #[serde(with = "super::depth_fixed_point::signed")]
    pub log_min: f64,
    /// Natural-log distance between the first positive and maximum spreads.
    #[serde(with = "super::depth_fixed_point::positive")]
    pub log_range: f64,
    /// Cumulative observed quantity available to sell into bids at each spread.
    #[serde(with = "super::depth_fixed_point::nonnegative_vec")]
    pub bid_sizes: Vec<f64>,
    /// Cumulative observed quantity available to buy from asks at each spread.
    #[serde(with = "super::depth_fixed_point::nonnegative_vec")]
    pub ask_sizes: Vec<f64>,
    /// Runtime transaction metadata, excluded from the signed payload.
    #[serde(skip)]
    pub meta: ActionMeta,
}

impl DepthSnapshot {
    /// Align in-memory fields with the eight-decimal signed wire payload.
    ///
    /// All fields are validated before committing; returns false for invalid input.
    pub(crate) fn canonicalize_wire(&mut self) -> bool {
        use super::depth_fixed_point::{nonnegative, positive, signed};
        let normalized = (|| {
            Some(Self {
                stamp: self.stamp,
                symbol: self.symbol.clone(),
                reference_price: positive::canonicalize(self.reference_price)?,
                log_min: signed::canonicalize(self.log_min)?,
                log_range: positive::canonicalize(self.log_range)?,
                bid_sizes: self
                    .bid_sizes
                    .iter()
                    .map(|value| nonnegative::canonicalize(*value))
                    .collect::<Option<Vec<_>>>()?,
                ask_sizes: self
                    .ask_sizes
                    .iter()
                    .map(|value| nonnegative::canonicalize(*value))
                    .collect::<Option<Vec<_>>>()?,
                meta: self.meta.clone(),
            })
        })();
        let Some(normalized) = normalized else {
            return false;
        };
        *self = normalized;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transaction::Action;

    #[test]
    fn depth_snapshot_matches_sdk_wire_and_json() {
        let snapshot = DepthSnapshot {
            stamp: 123,
            symbol: Arc::from("BTC-USD"),
            reference_price: 100_000.123_456_789,
            log_min: 0.5_f64.ln(),
            log_range: 16.0_f64.ln(),
            bid_sizes: vec![0.0, 0.123_456_789, 2.0],
            ask_sizes: vec![1.0, 2.0, 3.0],
            meta: ActionMeta::default(),
        };
        let mut action = Action::from(snapshot.clone());
        let original_hash = action.hash();
        action.link(ActionMeta {
            nonce: 42,
            ..Default::default()
        });
        assert_eq!(action.nonce(), 42);
        assert_ne!(action.hash(), original_hash);
        assert!(!action.is_admin_multisig_action());
        assert!(!action.is_fee_admin_multisig_action());

        let mut expected = 73_u32.to_le_bytes().to_vec();
        expected.extend(123_u64.to_le_bytes());
        expected.extend(7_u64.to_le_bytes());
        expected.extend(b"BTC-USD");
        expected.extend(((snapshot.reference_price * 1e8).round() as u64).to_le_bytes());
        expected.extend(((snapshot.log_min * 1e8).round() as i64).to_le_bytes());
        expected.extend(((snapshot.log_range * 1e8).round() as u64).to_le_bytes());
        for sizes in [&snapshot.bid_sizes, &snapshot.ask_sizes] {
            expected.extend((sizes.len() as u64).to_le_bytes());
            for value in sizes {
                expected.extend(((value * 1e8).round() as u64).to_le_bytes());
            }
        }
        let bytes = bincode::serialize(&action).unwrap();
        assert_eq!(bytes, expected);
        let Action::DepthSnapshot(decoded) = bincode::deserialize(&bytes).unwrap() else {
            panic!("expected depth snapshot")
        };
        let mut canonical = snapshot.clone();
        assert!(canonical.canonicalize_wire());
        assert_eq!(decoded, canonical);
        let json = serde_json::json!({"depthSnapshot": {
            "stamp": 123, "symbol": "BTC-USD", "reference_price": "100000.12345679",
            "log_min": "-0.69314718", "log_range": "2.77258872",
            "bid_sizes": ["0", "0.12345679", "2"], "ask_sizes": ["1", "2", "3"]
        }});
        assert_eq!(serde_json::to_value(&action).unwrap(), json);
        let restored: Action = serde_json::from_value(json).unwrap();
        assert_eq!(bincode::serialize(&restored).unwrap(), bytes);
    }
}
