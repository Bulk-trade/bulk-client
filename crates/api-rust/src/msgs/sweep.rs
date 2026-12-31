//! A liquidity-taking parent that retries its residual quantity in periodic slices.

use super::order::{deserialize_builder_code, BuilderCode};
use crate::transaction::ActionMeta;
use std::sync::Arc;

/// Market-style parent order; durations are seconds and slippage is basis points per slice.
#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SweepAlgoOrder {
    #[serde(rename = "c")]
    pub symbol: Arc<str>,
    #[serde(rename = "b")]
    pub is_buy: bool,
    #[serde(rename = "sz", with = "crate::msgs::sdk_safe_f64")]
    pub size: f64,
    #[serde(rename = "r")]
    pub reduce_only: bool,
    #[serde(rename = "i", default)]
    pub iso: bool,
    #[serde(
        rename = "builderCode",
        default,
        deserialize_with = "deserialize_builder_code"
    )]
    pub builder_code: Option<BuilderCode>,
    /// Parent lifetime in seconds; strictly between 60 and 900.
    pub max_duration: u32,
    /// Seconds between scheduled slices; at least 10.
    pub periodicity: u32,
    /// Per-slice basis points; None uses security.slippage, overrides must be at least 15.
    #[serde(default, with = "crate::msgs::sweep::optional_decimal")]
    pub max_slippage: Option<f64>,
    #[serde(skip)]
    pub meta: ActionMeta,
}

impl SweepAlgoOrder {
    /// Compute the SDK order ID; builder codes do not change parent identity.
    pub fn order_id(
        &self,
        account: solana_pubkey::Pubkey,
        nonce: u64,
        seqno: u32,
    ) -> solana_hash::Hash {
        let mut order = self.clone();
        order.meta = ActionMeta {
            account,
            nonce,
            seqno,
            hash: None,
        };
        let mut action: crate::transaction::Action = order.into();
        action.hash()
    }

    /// Validates state-independent admission constraints. Executor checks security and account limits.
    pub fn validate(&self) -> eyre::Result<()> {
        eyre::ensure!(
            self.max_duration > 60 && self.max_duration < 900,
            "Sweep max_duration must be strictly between 60 and 900 seconds"
        );
        eyre::ensure!(
            self.periodicity >= 10,
            "Sweep periodicity must be at least 10 seconds"
        );
        eyre::ensure!(
            self.size.is_finite() && self.size > 0.0,
            "Sweep size must be finite and positive"
        );
        eyre::ensure!(
            self.max_slippage
                .is_none_or(|value| value.is_finite() && value >= 15.0),
            "Sweep max_slippage override must be finite and at least 15 bps"
        );
        Ok(())
    }
}

impl serde::Serialize for SweepAlgoOrder {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        #[derive(serde::Serialize)]
        struct Number(#[serde(with = "crate::msgs::sdk_safe_f64")] f64);
        let human = serializer.is_human_readable();
        let mut state = serializer.serialize_struct(
            "SweepAlgoOrder",
            9 - usize::from(human && self.builder_code.is_none())
                - usize::from(human && self.max_slippage.is_none()),
        )?;
        state.serialize_field("c", &self.symbol)?;
        state.serialize_field("b", &self.is_buy)?;
        state.serialize_field("sz", &Number(self.size))?;
        state.serialize_field("r", &self.reduce_only)?;
        state.serialize_field("i", &self.iso)?;
        if !human || self.builder_code.is_some() {
            state.serialize_field("builderCode", &self.builder_code)?;
        }
        state.serialize_field("max_duration", &self.max_duration)?;
        state.serialize_field("periodicity", &self.periodicity)?;
        if !human || self.max_slippage.is_some() {
            state.serialize_field("max_slippage", &self.max_slippage.map(Number))?;
        }
        state.end()
    }
}

pub(crate) mod optional_decimal {
    use serde::{Deserialize, Deserializer};
    #[derive(Deserialize)]
    struct Number(#[serde(with = "crate::msgs::sdk_safe_f64")] f64);
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
        Option::<Number>::deserialize(d).map(|n| n.map(|n| n.0))
    }
}
