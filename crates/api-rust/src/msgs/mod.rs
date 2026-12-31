pub mod depth_snapshot;
pub use depth_snapshot::*;
pub mod external_fill;
pub mod external_order_state;
pub mod rebates;
pub(crate) mod sdk_safe_f64;
pub use external_fill::*;
pub use external_order_state::*;
pub use rebates::*;
pub mod account;
pub mod conditional;
pub mod history;
pub mod liquidator;
pub mod md;
pub mod meta;
pub mod multisig;
pub mod oracle;
pub mod order;
pub mod responses;
pub mod risk;
pub mod subaccounts;
pub mod subscription;
pub mod system;

pub use account::*;
pub use history::*;
pub use md::*;
pub use meta::*;
pub use multisig::*;
pub use oracle::*;
pub use order::*;
pub use responses::*;
pub use subscription::*;
pub use system::*;

pub(crate) mod sig_bytes {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(sig: &[u8; 64], s: S) -> Result<S::Ok, S::Error> {
        sig.as_slice().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 64], D::Error> {
        let v = <Vec<u8>>::deserialize(d)?;
        v.try_into()
            .map_err(|_| serde::de::Error::custom("expected 64-byte signature"))
    }
}

pub(crate) mod serde_hash {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use solana_hash::Hash;
    use std::str::FromStr;

    pub fn serialize<S: Serializer>(val: &Hash, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.serialize_str(&val.to_string())
        } else {
            val.as_bytes().serialize(serializer)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Hash, D::Error> {
        if deserializer.is_human_readable() {
            let s = String::deserialize(deserializer)?;
            Hash::from_str(&s).map_err(|e| serde::de::Error::custom(e.to_string()))
        } else {
            let arr = <[u8; 32]>::deserialize(deserializer)?;
            Ok(Hash::new_from_array(arr))
        }
    }
}

pub(crate) mod serde_pubkey {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use solana_pubkey::Pubkey;
    use std::str::FromStr;

    pub fn serialize<S: Serializer>(val: &Pubkey, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.serialize_str(&val.to_string())
        } else {
            val.as_array().serialize(serializer)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Pubkey, D::Error> {
        if deserializer.is_human_readable() {
            let s = String::deserialize(deserializer)?;
            Pubkey::from_str(&s).map_err(|e| serde::de::Error::custom(e.to_string()))
        } else {
            <[u8; 32]>::deserialize(deserializer).map(Pubkey::from)
        }
    }
}

pub(crate) mod serde_signature {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use solana_signature::Signature;
    use std::str::FromStr;

    pub fn serialize<S: Serializer>(val: &Signature, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.serialize_str(&val.to_string())
        } else {
            val.as_array().serialize(serializer)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Signature, D::Error> {
        if deserializer.is_human_readable() {
            let s = String::deserialize(deserializer)?;
            Signature::from_str(&s).map_err(|e| serde::de::Error::custom(e.to_string()))
        } else {
            let bytes = <Vec<u8>>::deserialize(deserializer)?;
            let arr: [u8; 64] = bytes
                .try_into()
                .map_err(|_| serde::de::Error::custom("expected 64 bytes for Signature"))?;
            Ok(Signature::from(arr))
        }
    }
}

pub(crate) mod fixed_point {
    use serde::{Deserialize, Deserializer, Serializer};

    const SCALE: f64 = 1e8;

    pub fn serialize<S: Serializer>(val: &f64, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            serializer.serialize_f64(*val)
        } else {
            let fixed = (val * SCALE).round() as u64;
            serializer.serialize_u64(fixed)
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
        if deserializer.is_human_readable() {
            f64::deserialize(deserializer)
        } else {
            let fixed = u64::deserialize(deserializer)?;
            Ok(fixed as f64 / SCALE)
        }
    }
}

pub(crate) mod opt_fixed_point {
    use serde::de::Visitor;
    use serde::{de, Deserialize, Deserializer, Serializer};
    use std::fmt;

    const SCALE: f64 = 1e8;

    pub fn serialize<S: Serializer>(val: &Option<f64>, serializer: S) -> Result<S::Ok, S::Error> {
        match val {
            None => serializer.serialize_none(),
            Some(v) => {
                if serializer.is_human_readable() {
                    serializer.serialize_str(&v.to_string())
                } else {
                    let fixed = (v * SCALE).round() as u64;
                    serializer.serialize_some(&fixed)
                }
            }
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<f64>, D::Error> {
        if deserializer.is_human_readable() {
            deserializer.deserialize_any(OptF64Visitor)
        } else {
            Option::<u64>::deserialize(deserializer)
                .map(|value| value.map(|fixed| fixed as f64 / SCALE))
        }
    }

    struct OptF64Visitor;

    impl<'de> Visitor<'de> for OptF64Visitor {
        type Value = Option<f64>;

        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("an optional f64 as a string, float, integer, or null/absent")
        }

        // JSON null or binary None tag
        fn visit_none<E: de::Error>(self) -> Result<Option<f64>, E> {
            Ok(None)
        }

        // serde unit type (e.g. MessagePack nil)
        fn visit_unit<E: de::Error>(self) -> Result<Option<f64>, E> {
            Ok(None)
        }

        // Binary Some(T) — inner deserializer carries the fixed-point u64
        fn visit_some<D2: Deserializer<'de>>(
            self,
            deserializer: D2,
        ) -> Result<Option<f64>, D2::Error> {
            if deserializer.is_human_readable() {
                // Shouldn't normally reach here for JSON, but be safe
                deserializer.deserialize_any(OptF64Visitor)
            } else {
                let fixed = u64::deserialize(deserializer)?;
                Ok(Some(fixed as f64 / SCALE))
            }
        }

        fn visit_f64<E: de::Error>(self, val: f64) -> Result<Option<f64>, E> {
            Ok(Some(val))
        }

        fn visit_f32<E: de::Error>(self, val: f32) -> Result<Option<f64>, E> {
            Ok(Some(val as f64))
        }

        fn visit_u64<E: de::Error>(self, val: u64) -> Result<Option<f64>, E> {
            Ok(Some(val as f64))
        }

        fn visit_i64<E: de::Error>(self, val: i64) -> Result<Option<f64>, E> {
            Ok(Some(val as f64))
        }

        fn visit_str<E: de::Error>(self, val: &str) -> Result<Option<f64>, E> {
            val.parse::<f64>()
                .map(Some)
                .map_err(|_| E::custom(format!("invalid f64 string: \"{val}\"")))
        }

        fn visit_string<E: de::Error>(self, val: String) -> Result<Option<f64>, E> {
            self.visit_str(&val)
        }
    }
}

pub(crate) mod serde_pubkey_vec {
    use serde::ser::SerializeSeq;
    use serde::{Deserialize, Deserializer, Serializer};
    use solana_pubkey::Pubkey;
    use std::str::FromStr;

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum PubkeyInput {
        String(String),
        Bytes([u8; 32]),
    }

    /// Serializes controller keys as base58 strings in JSON and fixed bytes on the wire.
    ///
    /// # Arguments
    /// * `val` - Controller keys to encode.
    /// * `serializer` - Target serializer.
    ///
    /// # Returns
    /// The serialized sequence or a serialization error.
    pub fn serialize<S: Serializer>(val: &Vec<Pubkey>, serializer: S) -> Result<S::Ok, S::Error> {
        let human_readable = serializer.is_human_readable();
        let mut seq = serializer.serialize_seq(Some(val.len()))?;
        if human_readable {
            for pubkey in val {
                seq.serialize_element(&pubkey.to_string())?;
            }
        } else {
            for pubkey in val {
                seq.serialize_element(pubkey.as_array())?;
            }
        }
        seq.end()
    }

    /// Reads controller keys from JSON strings or byte arrays, or binary fixed bytes.
    ///
    /// # Arguments
    /// * `deserializer` - Source deserializer.
    ///
    /// # Returns
    /// The decoded keys or an error for malformed input.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<Pubkey>, D::Error> {
        if deserializer.is_human_readable() {
            let values = Vec::<PubkeyInput>::deserialize(deserializer)?;
            let mut out = Vec::with_capacity(values.len());
            for value in values {
                match value {
                    PubkeyInput::String(s) => out.push(
                        Pubkey::from_str(&s)
                            .map_err(|e| serde::de::Error::custom(e.to_string()))?,
                    ),
                    PubkeyInput::Bytes(bytes) => out.push(Pubkey::from(bytes)),
                }
            }
            Ok(out)
        } else {
            Ok(Vec::<[u8; 32]>::deserialize(deserializer)?
                .into_iter()
                .map(Pubkey::from)
                .collect())
        }
    }
}

pub(crate) mod depth_fixed_point;

pub mod sweep;
pub mod twap;
pub use sweep::SweepAlgoOrder;
pub use twap::TWAPAlgoOrder;
