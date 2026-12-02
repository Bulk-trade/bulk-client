//! Eight-decimal depth wire values: canonical JSON strings and scaled binary integers.
use serde::{Deserialize, Deserializer, Serialize, Serializer};

const SCALE: f64 = 100_000_000.0;

macro_rules! scalar_codec {
    ($module:ident, $integer:ty, $minimum:expr, $positive:expr) => {
        pub(crate) mod $module {
            use super::*;

            fn units(value: f64) -> Option<$integer> {
                let scaled = value * SCALE;
                if !value.is_finite()
                    || !scaled.is_finite()
                    || scaled < $minimum
                    || scaled >= <$integer>::MAX as f64
                    || ($positive && value <= 0.0)
                {
                    return None;
                }
                let rounded = scaled.round();
                if rounded < $minimum
                    || rounded >= <$integer>::MAX as f64
                    || ($positive && rounded == 0.0)
                {
                    return None;
                }
                Some(rounded as $integer)
            }

            fn stable(fixed: $integer) -> Option<f64> {
                let bits = (fixed as f64 / SCALE).to_bits();
                for offset in 0..=16 {
                    for candidate in [bits.wrapping_add(offset), bits.wrapping_sub(offset)] {
                        let value = f64::from_bits(candidate);
                        if units(value) == Some(fixed) {
                            return Some(if fixed == 0 { 0.0 } else { value });
                        }
                    }
                }
                None
            }

            /// Quantize to a value stable under binary serialization and decoding.
            ///
            /// # Arguments
            /// * `value` - Unquantized depth field.
            pub(crate) fn canonicalize(value: f64) -> Option<f64> {
                units(value).and_then(stable)
            }

            /// Encode a canonical decimal string or scaled binary integer.
            ///
            /// # Arguments
            /// * `value` - Depth value to encode.
            /// * `serializer` - Destination format.
            ///
            /// # Returns
            /// Encoded value, or an error for nonfinite, out-of-range, or invalid values.
            pub fn serialize<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
                let fixed = units(*value)
                    .ok_or_else(|| serde::ser::Error::custom("invalid depth fixed-point value"))?;
                if serializer.is_human_readable() {
                    let canonical = stable(fixed).ok_or_else(|| {
                        serde::ser::Error::custom("unstable depth fixed-point value")
                    })?;
                    serializer.serialize_str(&canonical.to_string())
                } else {
                    fixed.serialize(serializer)
                }
            }

            /// Decode JSON decimal strings/numbers or scaled binary integers.
            ///
            /// # Arguments
            /// * `deserializer` - Source format.
            ///
            /// # Returns
            /// Canonical depth value, or an error for invalid or unrepresentable input.
            pub fn deserialize<'de, D: Deserializer<'de>>(
                deserializer: D,
            ) -> Result<f64, D::Error> {
                let value = if deserializer.is_human_readable() {
                    #[derive(Deserialize)]
                    #[serde(untagged)]
                    enum Number {
                        Numeric(f64),
                        Text(String),
                    }
                    let value = match Number::deserialize(deserializer)? {
                        Number::Numeric(value) => value,
                        Number::Text(text) => {
                            text.parse::<f64>().map_err(serde::de::Error::custom)?
                        }
                    };
                    canonicalize(value)
                } else {
                    stable(<$integer>::deserialize(deserializer)?)
                };
                value.ok_or_else(|| serde::de::Error::custom("invalid depth fixed-point value"))
            }
        }
    };
}

scalar_codec!(positive, u64, 0.0, true);
scalar_codec!(signed, i64, i64::MIN as f64, false);
scalar_codec!(nonnegative, u64, 0.0, false);

/// Cumulative quantities allow zero and use unsigned integer units on the wire.
pub(crate) mod nonnegative_vec {
    use super::*;
    use serde::ser::SerializeSeq;

    #[derive(Serialize, Deserialize)]
    struct Value(#[serde(with = "super::nonnegative")] f64);

    /// Encode each quantity using the scalar nonnegative fixed-point format.
    ///
    /// # Arguments
    /// * `values` - Cumulative base quantities, including zero.
    /// * `serializer` - Destination format.
    ///
    /// # Returns
    /// Encoded sequence, or an error for invalid quantities.
    pub fn serialize<S: Serializer>(values: &[f64], serializer: S) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(Some(values.len()))?;
        for value in values {
            sequence.serialize_element(&Value(*value))?;
        }
        sequence.end()
    }

    /// Decode a sequence of canonical cumulative quantities.
    ///
    /// # Arguments
    /// * `deserializer` - Source format.
    ///
    /// # Returns
    /// Canonical quantities, or an error for an invalid element.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<f64>, D::Error> {
        Ok(Vec::<Value>::deserialize(deserializer)?
            .into_iter()
            .map(|value| value.0)
            .collect())
    }
}
