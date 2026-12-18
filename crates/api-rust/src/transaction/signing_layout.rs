//! SDK V13 action layouts used by implicit signing.
//! Serialization-only port of transaction/src/action/versioned.rs at 22f5fa1d1f.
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
    Schema7,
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
                        if (ActionTag::$variant as u32 >= V11_ACTION_COUNT && self.layout == ActionLayout::Legacy) || (ActionTag::$variant as u32 >= 71 && self.layout == ActionLayout::Framed) {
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
    (UserAdmin, $context:ident, $value:ident, $serializer:ident, $wire:literal) => {
        $serializer.serialize_newtype_variant(
            "Action",
            ActionTag::UserAdmin as u32,
            $wire,
            &UserAdminWire {
                layout: $context.layout,
                value: $value,
            },
        )
    };
    (UpdateLiquidatorConfig, $context:ident, $value:ident, $serializer:ident, $wire:literal) => {
        $serializer.serialize_newtype_variant(
            "Action",
            ActionTag::UpdateLiquidatorConfig as u32,
            $wire,
            &LiquidatorWire {
                layout: $context.layout,
                value: $value,
            },
        )
    };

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
    ExternalFill => "externalFill",
    ExternalOrderState => "externalOrderState",
    DepthSnapshot => "depthSnapshot",
    ConfigHaircutMatrix => "configHaircutMatrix",
    SweepAlgoOrder => "sweepAlgoOrder",
    TWAPAlgoOrder => "twapAlgoOrder",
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
        if self.layout != ActionLayout::Schema7 {
            return Err(serde::ser::Error::custom(
                "V13 risk policy requires schema 7",
            ));
        }
        self.value.serialize(serializer)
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

// ───── Frozen V12 Fields ─────────────────────────────────────────────────────────────────────────

struct UserAdminWire<'a> {
    layout: ActionLayout,
    value: &'a crate::msgs::UserAdmin,
}
impl Serialize for UserAdminWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let v = self.value;
        if self.layout == ActionLayout::Schema7 {
            return v.serialize(serializer);
        }
        if v.disabled.is_some() {
            return Err(serde::ser::Error::custom("disabled requires schema 7"));
        }
        (v.pubkey.as_array(), v.maxorders, v.global_maxorders).serialize(serializer)
    }
}

struct LiquidatorWire<'a> {
    layout: ActionLayout,
    value: &'a crate::msgs::liquidator::LiqConfig,
}
impl Serialize for LiquidatorWire<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let v = self.value;
        if self.layout == ActionLayout::Schema7 {
            return v.serialize(serializer);
        }
        if v.instruments
            .iter()
            .any(|i| i.settlement_cost.to_bits() != 0)
        {
            return Err(serde::ser::Error::custom(
                "settlement_cost requires schema 7",
            ));
        }
        let instruments: Vec<_> = v
            .instruments
            .iter()
            .map(|i| {
                (
                    &i.symbol,
                    &i.execution_mode,
                    i.dump_retry_secs,
                    i.max_exposure,
                    i.reserve,
                    i.rfactor,
                    i.volume_percent,
                    i.volume_min,
                    i.volume_rampup,
                    i.max_sweep_bps,
                    i.max_adl_notional,
                    i.max_adl_percent,
                    i.apply_reserve,
                )
            })
            .collect();
        (
            v.cross_exposure,
            v.scoring_skew,
            v.toxicity,
            v.urgency_size_fraction,
            v.sweep_sds,
            v.price_to_sweep,
            instruments,
        )
            .serialize(serializer)
    }
}
