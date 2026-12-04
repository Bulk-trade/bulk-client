//! SDK V12 action layouts used by implicit signing.
//! Serialization-only port of transaction/src/action/versioned.rs at 093af46a8e.
use super::Action;
use crate::msgs::conditional::{OnFill, Trigger};
use crate::msgs::multisig::MultisigPropose;
use crate::msgs::risk::RiskConfigChange;
use crate::msgs::subaccounts::Transfer;
use crate::msgs::Price;
use serde::ser::{SerializeSeq, SerializeStruct};
use serde::{Serialize, Serializer};
use solana_pubkey::Pubkey;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActionLayout {
    Legacy,
    Framed,
}

// ───── VersionedActions ──────────────────────────────────────────────────────────────────────────

/// Borrows actions together with their transaction schema.
pub(crate) struct VersionedActions<'a> {
    pub(crate) layout: ActionLayout,
    pub(crate) actions: &'a [Action],
}

impl Serialize for VersionedActions<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.actions.len()))?;
        for action in self.actions {
            seq.serialize_element(&VersionedAction {
                layout: self.layout,
                action,
            })?;
        }
        seq.end()
    }
}

// ───── VersionedAction ───────────────────────────────────────────────────────────────────────────

/// Borrows one action together with its transaction schema.
pub(crate) struct VersionedAction<'a> {
    pub(crate) layout: ActionLayout,
    pub(crate) action: &'a Action,
}

const V11_ACTION_COUNT: u32 = 69;
macro_rules! action_registry {
    ($( $(#[$attr:meta])* $variant:ident => $wire:literal ),* $(,)?) => {
        // ───── ActionTag ──────────────────────────────────────────────────────────────────────────

        enum ActionTag { $( $variant, )* }
        impl Serialize for VersionedAction<'_> {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                // Exhaustive: adding an Action also requires registering its wire tag here.
                match self.action {
                    $( Action::$variant(value) => {
                        // The tag comparison is constant per arm: no check for old variants.
                        if ActionTag::$variant as u32 >= V11_ACTION_COUNT && self.layout == ActionLayout::Legacy {
                            return Err(serde::ser::Error::custom("post-V11 action requires framed signing"));
                        }
                        encode_payload!($variant, self, value, serializer, $wire)
                    }, )*
                }
            }
        }
    };
}
macro_rules! encode_payload {
    (UpdateRiskConfig, $context:ident, $value:ident, $serializer:ident, $wire:literal) => {
        $serializer.serialize_newtype_variant(
            "Action",
            ActionTag::UpdateRiskConfig as u32,
            $wire,
            &RiskConfigWire {
                layout: $context.layout,
                value: $value,
            },
        )
    };
    (Price, $context:ident, $value:ident, $serializer:ident, $wire:literal) => {
        $serializer.serialize_newtype_variant(
            "Action",
            ActionTag::Price as u32,
            $wire,
            &PriceWire {
                layout: $context.layout,
                value: $value,
            },
        )
    };
    (Transfer, $context:ident, $value:ident, $serializer:ident, $wire:literal) => {
        $serializer.serialize_newtype_variant(
            "Action",
            ActionTag::Transfer as u32,
            $wire,
            &TransferWire {
                layout: $context.layout,
                value: $value,
            },
        )
    };
    (Trigger, $context:ident, $value:ident, $serializer:ident, $wire:literal) => {
        $serializer.serialize_newtype_variant(
            "Action",
            ActionTag::Trigger as u32,
            $wire,
            &TriggerWire {
                layout: $context.layout,
                value: $value,
            },
        )
    };
    (OnFill, $context:ident, $value:ident, $serializer:ident, $wire:literal) => {
        $serializer.serialize_newtype_variant(
            "Action",
            ActionTag::OnFill as u32,
            $wire,
            &OnFillWire {
                layout: $context.layout,
                value: $value,
            },
        )
    };
    (MultisigPropose, $context:ident, $value:ident, $serializer:ident, $wire:literal) => {
        $serializer.serialize_newtype_variant(
            "Action",
            ActionTag::MultisigPropose as u32,
            $wire,
            &MultisigProposeWire {
                layout: $context.layout,
                value: $value,
            },
        )
    };
    ($variant:ident, $context:ident, $value:ident, $serializer:ident, $wire:literal) => {
        $serializer.serialize_newtype_variant("Action", ActionTag::$variant as u32, $wire, $value)
    };
}
action_registry! {
    MarketOrder => "m",
    LimitOrder => "l",
    ModifyOrder => "mod",
    Cancel => "cx",
    CancelAll => "cxa",
    Stop => "st",
    TakeProfit => "tp",
    Range => "rng",
    Trigger => "trig",
    Trailing => "trl",
    OnFill => "of",
    Price => "px",
    Corrs => "corrs",
    PythOracle => "o",
    Beacon => "beacon",
    Join => "join",
    Faucet => "faucet",
    AgentWalletCreation => "agentWalletCreation",
    UpdateUserSettings => "updateUserSettings",
    WhitelistFaucet => "whitelistFaucet",
    AddMarket => "addMarket",
    ConfigFairPrice => "configFairPrice",
    ConfigVolatility => "configVolatility",
    ConfigSecurity => "configSecurity",
    ConfigRegime => "configRegime",
    #[serde(alias = "configRiskMatrix")]
    ConfigRisk => "configRisk",
    ConfigFeePolicy => "cfgf",
    CreateSubAccount => "createSubAccount",
    RemoveSubAccount => "removeSubAccount",
    Transfer => "transfer",
    CreateMultisig => "createMultisig",
    MultisigPropose => "msp",
    MultisigApprove => "msa",
    MultisigReject => "msr",
    MultisigCancel => "msc",
    MultisigExecute => "mse",
    UpdateMultisigPolicy => "msu",
    #[serde(alias = "renameSubAccount")]
    RenameSubAccount => "rsa",
    UpdateValidatorSet => "uvs",
    UpdateRiskConfig => "risk",
    #[serde(alias = "approveBuilderCode")]
    ApproveCommissionFee => "abc",
    #[serde(alias = "revokeBuilderCode")]
    RevokeCommissionFee => "rbc",
    RewardSettlement => "rs",
    UpdateLiquidatorConfig => "liq",
    Deposit => "deposit",
    Withdraw => "withdraw",
    WithdrawConfirmation => "WithdrawConfirmation",
    NonceCommitment => "nonceCommitment",
    PartialSignature => "partialSignature",
    WithdrawSubmitted => "withdrawSubmitted",
    WithdrawFailed => "withdrawFailed",
    DkgRound1 => "dkgRound1",
    InitializeVault => "initializeVault",
    UpdateFrostGroup => "updateFrostGroup",
    DkgFinished => "dkgFinished",
    SolanaBlockAnchor => "solanaBlockAnchor",
    #[serde(alias = "configMakerRebateTier")]
    ConfigMakerRebateTier => "cmrt",
    MarketAdmin => "marketAdmin",
    PricingAdmin => "pricingAdmin",
    FrostWithdrawStart => "frostWithdrawStart",
    PreDepositCredit => "preDepositCredit",
    #[serde(alias = "updateAccountPolicy")]
    UpdateAccountPolicy => "accountPolicy",
    ActivateProtocolVersion => "activateProtocolVersion",
    RevokePendingActivation => "revokePendingActivation",
    ConfigFunding => "configFunding",
    UserAdmin => "userAdmin",
    StartPreDepositDatasetMigration => "startPreDepositDatasetMigration",
    OnStart => "onStart",
    HarvestProviderFees => "harvestProviderFees",
    RebatePoolAllocation => "rebatePoolAllocation",
    Rotate => "rotate",
}

pub(crate) struct PriceWire<'a> {
    pub(crate) layout: ActionLayout,
    pub(crate) value: &'a Price,
}

impl Serialize for PriceWire<'_> {
    /// Encode current volumes, preserving the immutable V11 layout.
    ///
    /// # Arguments
    /// * `serializer` - Serializer for the selected transaction wire format.
    ///
    /// # Returns
    /// The encoded payload, or an error if V11 would omit nondefault volume bits.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = self.value;
        if self.layout != ActionLayout::Legacy {
            return value.serialize(serializer);
        }

        if value.buy_volume.to_bits() != 0 || value.sell_volume.to_bits() != 0 {
            return Err(serde::ser::Error::custom("V11 price cannot contain volume"));
        }

        let mut state = serializer.serialize_struct("Price", 3)?;
        state.serialize_field("t", &value.timestamp)?;
        state.serialize_field("c", &value.asset)?;
        state.serialize_field("px", &value.price)?;
        state.end()
    }
}

pub(crate) struct RiskConfigWire<'a> {
    pub(crate) layout: ActionLayout,
    pub(crate) value: &'a RiskConfigChange,
}

impl Serialize for RiskConfigWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.layout != ActionLayout::Legacy {
            return self.value.serialize(serializer);
        }
        if self.value.loss_equity_scale.to_bits() != 0 {
            return Err(serde::ser::Error::custom(
                "V11 risk config cannot contain equity scaling",
            ));
        }
        let mut state = serializer.serialize_struct("RiskConfigChange", 8)?;
        state.serialize_field("settle_ccy", &self.value.settle_ccy)?;
        state.serialize_field("max_loss", &self.value.max_loss)?;
        state.serialize_field("eloss_floor", &self.value.eloss_floor)?;
        state.serialize_field("max_pliq", &self.value.max_pliq)?;
        state.serialize_field("margin_buffer", &self.value.margin_buffer)?;
        state.serialize_field("corr_discount", &self.value.corr_discount)?;
        state.serialize_field("cascade_factor", &self.value.cascade_factor)?;
        state.serialize_field("eloss_timescale", &self.value.eloss_timescale)?;
        state.end()
    }
}

pub(crate) struct TransferWire<'a> {
    pub(crate) layout: ActionLayout,
    pub(crate) value: &'a Transfer,
}
impl Serialize for TransferWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = self.value;
        if self.layout == ActionLayout::Legacy && value.symbol.is_some() {
            return Err(serde::ser::Error::custom(
                "V11 transfer cannot contain symbol",
            ));
        }
        let mut state = serializer.serialize_struct(
            "Transfer",
            if self.layout == ActionLayout::Legacy {
                4
            } else {
                5
            },
        )?;
        state.serialize_field("k", &value.kind)?;
        state.serialize_field("from", &KeyRef(&value.from))?;
        state.serialize_field("to", &KeyRef(&value.to))?;
        state.serialize_field("marginAmount", &value.margin_amount)?;
        if self.layout != ActionLayout::Legacy {
            state.serialize_field("symbol", &value.symbol)?;
        }
        state.end()
    }
}
struct TriggerWire<'a> {
    layout: ActionLayout,
    value: &'a Trigger,
}
impl Serialize for TriggerWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = self.value;
        let mut state = serializer.serialize_struct("Trigger", 4)?;
        state.serialize_field("c", &value.symbol)?;
        state.serialize_field("d", &value.is_above)?;
        state.serialize_field("tr", &FloatRef(value.threshold))?;
        state.serialize_field(
            "actions",
            &VersionedActions {
                layout: self.layout,
                actions: &value.actions,
            },
        )?;
        state.end()
    }
}
struct OnFillWire<'a> {
    layout: ActionLayout,
    value: &'a OnFill,
}
impl Serialize for OnFillWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = self.value;
        let mut state = serializer.serialize_struct("OnFill", 2)?;
        state.serialize_field(
            "trigger",
            &VersionedAction {
                layout: self.layout,
                action: &value.trigger,
            },
        )?;
        state.serialize_field(
            "actions",
            &VersionedActions {
                layout: self.layout,
                actions: &value.actions,
            },
        )?;
        state.end()
    }
}
struct MultisigProposeWire<'a> {
    layout: ActionLayout,
    value: &'a MultisigPropose,
}
impl Serialize for MultisigProposeWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = self.value;
        let mut state = serializer.serialize_struct("MultisigPropose", 3)?;
        state.serialize_field("m", &KeyRef(&value.multisig))?;
        state.serialize_field(
            "a",
            &VersionedActions {
                layout: self.layout,
                actions: &value.actions,
            },
        )?;
        state.serialize_field("l", &value.proposal_lifetime_secs)?;
        state.end()
    }
}
#[derive(Serialize)]
struct KeyRef<'a>(#[serde(with = "crate::msgs::serde_pubkey")] &'a Pubkey);
#[derive(Serialize)]
struct FloatRef(#[serde(with = "crate::msgs::fixed_point")] f64);
