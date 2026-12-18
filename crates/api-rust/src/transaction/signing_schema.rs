//! SDK V13 implicit signing selection and frozen legacy encoders.
//! Ported from bulk-sdk transaction/src/commission.rs at 22f5fa1d1f.
//! Keep these layouts separate from the client's current JSON/action serializers.

use super::Action;
use serde::ser::{SerializeSeq, SerializeTuple};

// ───── Signing Schema ────────────────────────────────────────────────────────────────────────────

// No valid in-memory action vector can have u64::MAX elements. Keep this
// prefixes and the versioned action schemas stable: signatures and identity
// both use them.
pub(crate) const SIGNABLE_ACTIONS_V2_PREFIX: &[u8; 21] =
    b"\xff\xff\xff\xff\xff\xff\xff\xffbulk-actions\x02";
pub(crate) const SIGNABLE_ACTIONS_V3_PREFIX: &[u8; 21] =
    b"\xff\xff\xff\xff\xff\xff\xff\xffbulk-actions\x03";
pub(crate) const SIGNABLE_ACTIONS_V4_PREFIX: &[u8; 21] =
    b"\xff\xff\xff\xff\xff\xff\xff\xffbulk-actions\x04";
pub(crate) const SIGNABLE_ACTIONS_V5_PREFIX: &[u8; 21] =
    b"\xff\xff\xff\xff\xff\xff\xff\xffbulk-actions\x05";

/// Fixed framing for extensions introduced after the frozen V11 signing contracts.
pub(crate) const SIGNABLE_ACTIONS_V6_PREFIX: &[u8; 21] =
    b"\xff\xff\xff\xff\xff\xff\xff\xffbulk-actions\x06";

pub(crate) const SIGNABLE_ACTIONS_V7_PREFIX: &[u8; 21] =
    b"\xff\xff\xff\xff\xff\xff\xff\xffbulk-actions\x07";

/// Appends the SDK-selected signing representation for a complete action tree.
///
/// # Arguments
/// * `actions` - Ordered actions, including nested conditional or multisig actions.
/// * `output` - Destination retaining any existing prefix.
///
/// # Returns
/// An error if the selected action layout cannot be serialized.
pub(crate) fn append_implicit_actions_into(
    actions: &[Action],
    output: &mut Vec<u8>,
) -> eyre::Result<()> {
    match required_schema(actions) {
        schema @ (6 | 7) => {
            output.extend_from_slice(if schema == 7 {
                SIGNABLE_ACTIONS_V7_PREFIX
            } else {
                SIGNABLE_ACTIONS_V6_PREFIX
            });
            bincode::serialize_into(
                output,
                &super::signing_layout::VersionedActions {
                    layout: if schema == 7 {
                        super::signing_layout::ActionLayout::Schema7
                    } else {
                        super::signing_layout::ActionLayout::Framed
                    },
                    actions,
                },
            )?;
        }
        schema @ (4 | 5) => {
            output.extend_from_slice(if schema == 5 {
                SIGNABLE_ACTIONS_V5_PREFIX
            } else {
                SIGNABLE_ACTIONS_V4_PREFIX
            });
            bincode::serialize_into(
                output,
                &super::signing_layout::VersionedActions {
                    layout: super::signing_layout::ActionLayout::Legacy,
                    actions,
                },
            )?;
        }
        3 => {
            output.extend_from_slice(SIGNABLE_ACTIONS_V3_PREFIX);
            bincode::serialize_into(output, &V3SignableActions(actions))?;
        }
        2 => {
            output.extend_from_slice(SIGNABLE_ACTIONS_V2_PREFIX);
            bincode::serialize_into(output, &V2SignableActions(actions))?;
        }
        _ => bincode::serialize_into(output, &CommissionSignableActions { actions })?,
    }
    Ok(())
}

// Selection is independent of market/account state and signature success. The maximum
// preserves historical precedence at every depth; extensions outrank all legacy layouts.
fn required_schema(actions: &[Action]) -> u8 {
    let mut schema = 0;
    for action in actions {
        schema = schema.max(match action {
            Action::Trigger(action) => required_schema(&action.actions),
            Action::OnFill(action) => {
                required_schema(std::slice::from_ref(action.trigger.as_ref()))
                    .max(required_schema(&action.actions))
            }
            Action::MultisigPropose(action) => required_schema(&action.actions),
            Action::Transfer(action) if action.symbol.is_some() => 6,
            Action::Price(action)
                if action.buy_volume.to_bits() != 0 || action.sell_volume.to_bits() != 0 =>
            {
                6
            }
            Action::UpdateRiskConfig(_)
            | Action::ExternalFill(_)
            | Action::ExternalOrderState(_)
            | Action::DepthSnapshot(_)
            | Action::SweepAlgoOrder(_)
            | Action::TWAPAlgoOrder(_)
            | Action::ConfigHaircutMatrix(_) => 7,
            Action::UserAdmin(action) if action.disabled.is_some() => 7,
            Action::Rotate(action)
                if matches!(action.category, crate::msgs::RotateCategory::Router) =>
            {
                7
            }
            Action::UpdateLiquidatorConfig(action)
                if action
                    .instruments
                    .iter()
                    .any(|item| item.settlement_cost.to_bits() != 0) =>
            {
                7
            }
            Action::RebatePoolAllocation(_) | Action::Rotate(_) => 6,
            Action::UpdateLiquidatorConfig(_) => 5,
            Action::Stop(_) | Action::TakeProfit(_) | Action::Range(_) | Action::Trailing(_) => 4,
            Action::MarketOrder(action) if action.builder_code.is_some() => 3,
            Action::LimitOrder(action) if action.builder_code.is_some() => 3,
            Action::MarketOrder(action) if action.slippage.is_some() => 2,
            Action::MarketOrder(_)
            | Action::LimitOrder(_)
            | Action::ModifyOrder(_)
            | Action::Cancel(_)
            | Action::CancelAll(_)
            | Action::Price(_)
            | Action::Corrs(_)
            | Action::PythOracle(_)
            | Action::Beacon(_)
            | Action::Join(_)
            | Action::Faucet(_)
            | Action::AgentWalletCreation(_)
            | Action::UpdateUserSettings(_)
            | Action::WhitelistFaucet(_)
            | Action::AddMarket(_)
            | Action::ConfigFairPrice(_)
            | Action::ConfigVolatility(_)
            | Action::ConfigSecurity(_)
            | Action::ConfigRegime(_)
            | Action::ConfigRisk(_)
            | Action::ConfigFeePolicy(_)
            | Action::CreateSubAccount(_)
            | Action::RemoveSubAccount(_)
            | Action::Transfer(_)
            | Action::CreateMultisig(_)
            | Action::MultisigApprove(_)
            | Action::MultisigReject(_)
            | Action::MultisigCancel(_)
            | Action::MultisigExecute(_)
            | Action::UpdateMultisigPolicy(_)
            | Action::RenameSubAccount(_)
            | Action::UpdateValidatorSet(_)
            | Action::ApproveCommissionFee(_)
            | Action::RevokeCommissionFee(_)
            | Action::RewardSettlement(_)
            | Action::Deposit(_)
            | Action::Withdraw(_)
            | Action::WithdrawConfirmation(_)
            | Action::NonceCommitment(_)
            | Action::PartialSignature(_)
            | Action::WithdrawSubmitted(_)
            | Action::WithdrawFailed(_)
            | Action::DkgRound1(_)
            | Action::InitializeVault(_)
            | Action::UpdateFrostGroup(_)
            | Action::DkgFinished(_)
            | Action::SolanaBlockAnchor(_)
            | Action::ConfigMakerRebateTier(_)
            | Action::MarketAdmin(_)
            | Action::PricingAdmin(_)
            | Action::FrostWithdrawStart(_)
            | Action::PreDepositCredit(_)
            | Action::UpdateAccountPolicy(_)
            | Action::ActivateProtocolVersion(_)
            | Action::RevokePendingActivation(_)
            | Action::ConfigFunding(_)
            | Action::UserAdmin(_)
            | Action::StartPreDepositDatasetMigration(_)
            | Action::OnStart(_)
            | Action::HarvestProviderFees(_) => 0,
        });
        if schema == 7 {
            break;
        }
    }
    schema
}

// ───── Numeric Encoding ──────────────────────────────────────────────────────────────────────────
pub(crate) struct LegacySafeF64(pub(crate) f64);

impl serde::Serialize for LegacySafeF64 {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::msgs::fixed_point::serialize(&self.0, serializer)
    }
}

// ───── Order Signing ─────────────────────────────────────────────────────────────────────────────

pub(crate) struct CommissionSignableMarketOrder<'a> {
    pub(crate) order: &'a crate::msgs::order::MarketOrder,
}

impl serde::Serialize for CommissionSignableMarketOrder<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut tuple =
            serializer.serialize_tuple(5 + usize::from(self.order.builder_code.is_some()))?;
        tuple.serialize_element(&self.order.symbol)?;
        tuple.serialize_element(&self.order.is_buy)?;
        tuple.serialize_element(&LegacySafeF64(self.order.size))?;
        tuple.serialize_element(&self.order.reduce_only)?;
        tuple.serialize_element(&self.order.iso)?;
        if self.order.builder_code.is_some() {
            tuple.serialize_element(&self.order.builder_code)?;
        }
        tuple.end()
    }
}

// ───── Versioned Action Signing ──────────────────────────────────────────────────────────────────

// V3 keeps builder-code Options fixed at every depth for action trees that do
// not contain Stop/TakeProfit. Those conditionals always select fixed-layout V4.
// ───── V3SignableActions ─────────────────────────────────────────────────────────────────────────

struct V3SignableActions<'a>(&'a [Action]);

impl serde::Serialize for V3SignableActions<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for action in self.0 {
            seq.serialize_element(&V3SignableAction(action))?;
        }
        seq.end()
    }
}

// ───── V3SignableAction ──────────────────────────────────────────────────────────────────────────

struct V3SignableAction<'a>(&'a Action);

impl serde::Serialize for V3SignableAction<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Action::Stop(_) | Action::TakeProfit(_) => serde::Serialize::serialize(
                &super::signing_layout::VersionedAction {
                    layout: super::signing_layout::ActionLayout::Legacy,
                    action: self.0,
                },
                serializer,
            ),
            Action::Trigger(action) => serializer.serialize_newtype_variant(
                "Action",
                8,
                "Trigger",
                &(
                    &action.symbol,
                    action.is_above,
                    LegacySafeF64(action.threshold),
                    V3SignableActions(&action.actions),
                ),
            ),
            Action::OnFill(action) => serializer.serialize_newtype_variant(
                "Action",
                10,
                "OnFill",
                &(
                    V3SignableAction(&action.trigger),
                    V3SignableActions(&action.actions),
                ),
            ),
            Action::MultisigPropose(action) => serializer.serialize_newtype_variant(
                "Action",
                31,
                "MultisigPropose",
                &(
                    action.multisig.as_array(),
                    V3SignableActions(&action.actions),
                    action.proposal_lifetime_secs,
                ),
            ),
            _ => serde::Serialize::serialize(
                &super::signing_layout::VersionedAction {
                    layout: super::signing_layout::ActionLayout::Legacy,
                    action: self.0,
                },
                serializer,
            ),
        }
    }
}

// V2 keeps the persisted encoding of existing actions, but omits the newly
// added builder-code field when a conditional order has no builder code.
// ───── V2SignableActions ─────────────────────────────────────────────────────────────────────────

struct V2SignableActions<'a>(&'a [Action]);

impl serde::Serialize for V2SignableActions<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for action in self.0 {
            seq.serialize_element(&V2SignableAction(action))?;
        }
        seq.end()
    }
}

// ───── V2SignableAction ──────────────────────────────────────────────────────────────────────────

struct V2SignableAction<'a>(&'a Action);

impl serde::Serialize for V2SignableAction<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Action::Stop(_) | Action::TakeProfit(_) => serde::Serialize::serialize(
                &super::signing_layout::VersionedAction {
                    layout: super::signing_layout::ActionLayout::Legacy,
                    action: self.0,
                },
                serializer,
            ),
            Action::Range(action) => serializer.serialize_newtype_variant(
                "Action",
                7,
                "Range",
                &CommissionSignableRange { action },
            ),
            Action::Trigger(action) => serializer.serialize_newtype_variant(
                "Action",
                8,
                "Trigger",
                &(
                    &action.symbol,
                    action.is_above,
                    LegacySafeF64(action.threshold),
                    V2SignableActions(&action.actions),
                ),
            ),
            Action::Trailing(action) => serializer.serialize_newtype_variant(
                "Action",
                9,
                "Trailing",
                &CommissionSignableTrailing { action },
            ),
            Action::OnFill(action) => serializer.serialize_newtype_variant(
                "Action",
                10,
                "OnFill",
                &(
                    V2SignableAction(&action.trigger),
                    V2SignableActions(&action.actions),
                ),
            ),
            Action::MultisigPropose(action) => serializer.serialize_newtype_variant(
                "Action",
                31,
                "MultisigPropose",
                &(
                    action.multisig.as_array(),
                    V2SignableActions(&action.actions),
                    action.proposal_lifetime_secs,
                ),
            ),
            _ => serde::Serialize::serialize(
                &super::signing_layout::VersionedAction {
                    layout: super::signing_layout::ActionLayout::Legacy,
                    action: self.0,
                },
                serializer,
            ),
        }
    }
}

// ───── Legacy Embedded Actions ───────────────────────────────────────────────────────────────────

// Before slippage, MultisigPropose signed its children using the persisted
// six-field market layout, including builder None. Preserve that layout at
// every embedded depth without changing current persistence or its converter.
// ───── LegacyEmbeddedActions ─────────────────────────────────────────────────────────────────────

struct LegacyEmbeddedActions<'a>(&'a [Action]);

impl serde::Serialize for LegacyEmbeddedActions<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        for action in self.0 {
            seq.serialize_element(&LegacyEmbeddedAction(action))?;
        }
        seq.end()
    }
}

// ───── LegacyEmbeddedAction ──────────────────────────────────────────────────────────────────────

struct LegacyEmbeddedAction<'a>(&'a Action);

impl serde::Serialize for LegacyEmbeddedAction<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            Action::MarketOrder(order) => serializer.serialize_newtype_variant(
                "LegacyEmbeddedAction",
                0,
                "MarketOrder",
                &(
                    &order.symbol,
                    order.is_buy,
                    LegacySafeF64(order.size),
                    order.reduce_only,
                    order.iso,
                    &order.builder_code,
                ),
            ),
            Action::Stop(_) | Action::TakeProfit(_) => serde::Serialize::serialize(
                &super::signing_layout::VersionedAction {
                    layout: super::signing_layout::ActionLayout::Legacy,
                    action: self.0,
                },
                serializer,
            ),
            Action::Range(action) => serializer.serialize_newtype_variant(
                "LegacyEmbeddedAction",
                7,
                "Range",
                &CommissionSignableRange { action },
            ),
            Action::Trigger(trigger) => serializer.serialize_newtype_variant(
                "LegacyEmbeddedAction",
                8,
                "Trigger",
                &(
                    &trigger.symbol,
                    trigger.is_above,
                    LegacySafeF64(trigger.threshold),
                    LegacyEmbeddedActions(&trigger.actions),
                ),
            ),
            Action::Trailing(action) => serializer.serialize_newtype_variant(
                "LegacyEmbeddedAction",
                9,
                "Trailing",
                &CommissionSignableTrailing { action },
            ),
            Action::OnFill(on_fill) => serializer.serialize_newtype_variant(
                "LegacyEmbeddedAction",
                10,
                "OnFill",
                &(
                    LegacyEmbeddedAction(&on_fill.trigger),
                    LegacyEmbeddedActions(&on_fill.actions),
                ),
            ),
            Action::MultisigPropose(proposal) => serializer.serialize_newtype_variant(
                "LegacyEmbeddedAction",
                31,
                "MultisigPropose",
                &(
                    proposal.multisig.as_array(),
                    LegacyEmbeddedActions(&proposal.actions),
                    proposal.proposal_lifetime_secs,
                ),
            ),
            _ => serde::Serialize::serialize(
                &super::signing_layout::VersionedAction {
                    layout: super::signing_layout::ActionLayout::Legacy,
                    action: self.0,
                },
                serializer,
            ),
        }
    }
}

// ───── CommissionSignableLimitOrder ──────────────────────────────────────────────────────────────

struct CommissionSignableLimitOrder<'a> {
    order: &'a crate::msgs::order::LimitOrder,
}

impl serde::Serialize for CommissionSignableLimitOrder<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut tuple =
            serializer.serialize_tuple(7 + usize::from(self.order.builder_code.is_some()))?;
        tuple.serialize_element(&self.order.symbol)?;
        tuple.serialize_element(&self.order.is_buy)?;
        tuple.serialize_element(&LegacySafeF64(self.order.price))?;
        tuple.serialize_element(&LegacySafeF64(self.order.size))?;
        tuple.serialize_element(&self.order.tif)?;
        tuple.serialize_element(&self.order.reduce_only)?;
        tuple.serialize_element(&self.order.iso)?;
        if self.order.builder_code.is_some() {
            tuple.serialize_element(&self.order.builder_code)?;
        }
        tuple.end()
    }
}

// ───── CommissionSignableRange ───────────────────────────────────────────────────────────────────

struct CommissionSignableRange<'a> {
    action: &'a crate::msgs::conditional::Range,
}

impl serde::Serialize for CommissionSignableRange<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut tuple =
            serializer.serialize_tuple(8 + usize::from(self.action.builder_code.is_some()))?;
        tuple.serialize_element(&self.action.symbol)?;
        tuple.serialize_element(&self.action.is_buy)?;
        tuple.serialize_element(&LegacySafeF64(self.action.size))?;
        tuple.serialize_element(&LegacySafeF64(self.action.collar_min))?;
        tuple.serialize_element(&LegacySafeF64(self.action.collar_max))?;
        tuple.serialize_element(&self.action.limit_min.map(LegacySafeF64))?;
        tuple.serialize_element(&self.action.limit_max.map(LegacySafeF64))?;
        tuple.serialize_element(&self.action.iso)?;
        if self.action.builder_code.is_some() {
            tuple.serialize_element(&self.action.builder_code)?;
        }
        tuple.end()
    }
}

// ───── CommissionSignableTrailing ────────────────────────────────────────────────────────────────

struct CommissionSignableTrailing<'a> {
    action: &'a crate::msgs::conditional::Trailing,
}

impl serde::Serialize for CommissionSignableTrailing<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut tuple =
            serializer.serialize_tuple(7 + usize::from(self.action.builder_code.is_some()))?;
        tuple.serialize_element(&self.action.symbol)?;
        tuple.serialize_element(&self.action.is_buy)?;
        tuple.serialize_element(&LegacySafeF64(self.action.size))?;
        tuple.serialize_element(&self.action.trail_bps)?;
        tuple.serialize_element(&self.action.step_bps)?;
        tuple.serialize_element(&self.action.limit.map(LegacySafeF64))?;
        tuple.serialize_element(&self.action.iso)?;
        if self.action.builder_code.is_some() {
            tuple.serialize_element(&self.action.builder_code)?;
        }
        tuple.end()
    }
}

// ───── Nested Conditional Actions ────────────────────────────────────────────────────────────────

struct CommissionSignableTrigger<'a> {
    action: &'a crate::msgs::conditional::Trigger,
}

impl serde::Serialize for CommissionSignableTrigger<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut tuple = serializer.serialize_tuple(5)?;
        tuple.serialize_element(&self.action.symbol)?;
        tuple.serialize_element(&self.action.is_above)?;
        tuple.serialize_element(&LegacySafeF64(self.action.threshold))?;
        tuple.serialize_element(&CommissionSignableActions {
            actions: &self.action.actions,
        })?;
        tuple.end()
    }
}

// ───── CommissionSignableOnFill ──────────────────────────────────────────────────────────────────

struct CommissionSignableOnFill<'a> {
    action: &'a crate::msgs::conditional::OnFill,
}

impl serde::Serialize for CommissionSignableOnFill<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut tuple = serializer.serialize_tuple(2)?;
        tuple.serialize_element(&CommissionSignableAction {
            action: &self.action.trigger,
        })?;
        tuple.serialize_element(&CommissionSignableActions {
            actions: &self.action.actions,
        })?;
        tuple.end()
    }
}

// ───── Action Dispatch ───────────────────────────────────────────────────────────────────────────

struct CommissionSignableActions<'a> {
    actions: &'a [Action],
}

impl serde::Serialize for CommissionSignableActions<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.actions.len()))?;
        for action in self.actions {
            seq.serialize_element(&CommissionSignableAction { action })?;
        }
        seq.end()
    }
}

// ───── CommissionSignableAction ──────────────────────────────────────────────────────────────────

struct CommissionSignableAction<'a> {
    action: &'a Action,
}

impl serde::Serialize for CommissionSignableAction<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.action {
            Action::MarketOrder(action) => serializer.serialize_newtype_variant(
                "Action",
                0,
                "MarketOrder",
                &CommissionSignableMarketOrder { order: action },
            ),
            Action::LimitOrder(action) => serializer.serialize_newtype_variant(
                "Action",
                1,
                "LimitOrder",
                &CommissionSignableLimitOrder { order: action },
            ),
            Action::ModifyOrder(action) => {
                serializer.serialize_newtype_variant("Action", 2, "ModifyOrder", action)
            }
            Action::Cancel(action) => {
                serializer.serialize_newtype_variant("Action", 3, "Cancel", action)
            }
            Action::CancelAll(action) => {
                serializer.serialize_newtype_variant("Action", 4, "CancelAll", action)
            }
            Action::Stop(action) => {
                serializer.serialize_newtype_variant("Action", 5, "Stop", action)
            }
            Action::TakeProfit(action) => {
                serializer.serialize_newtype_variant("Action", 6, "TakeProfit", action)
            }
            Action::Range(action) => serializer.serialize_newtype_variant(
                "Action",
                7,
                "Range",
                &CommissionSignableRange { action },
            ),
            Action::Trigger(action) => serializer.serialize_newtype_variant(
                "Action",
                8,
                "Trigger",
                &CommissionSignableTrigger { action },
            ),
            Action::Trailing(action) => serializer.serialize_newtype_variant(
                "Action",
                9,
                "Trailing",
                &CommissionSignableTrailing { action },
            ),
            Action::OnFill(action) => serializer.serialize_newtype_variant(
                "Action",
                10,
                "OnFill",
                &CommissionSignableOnFill { action },
            ),
            Action::Price(action) => serializer.serialize_newtype_variant(
                "Action",
                11,
                "Price",
                &super::signing_layout::PriceWire {
                    layout: super::signing_layout::ActionLayout::Legacy,
                    value: action,
                },
            ),
            Action::Corrs(action) => {
                serializer.serialize_newtype_variant("Action", 12, "Corrs", action)
            }
            Action::PythOracle(action) => {
                serializer.serialize_newtype_variant("Action", 13, "PythOracle", action)
            }
            Action::Beacon(action) => {
                serializer.serialize_newtype_variant("Action", 14, "Beacon", action)
            }
            Action::Join(action) => {
                serializer.serialize_newtype_variant("Action", 15, "Join", action)
            }
            Action::Faucet(action) => {
                serializer.serialize_newtype_variant("Action", 16, "Faucet", action)
            }
            Action::AgentWalletCreation(action) => {
                serializer.serialize_newtype_variant("Action", 17, "AgentWalletCreation", action)
            }
            Action::UpdateUserSettings(action) => {
                serializer.serialize_newtype_variant("Action", 18, "UpdateUserSettings", action)
            }
            Action::WhitelistFaucet(action) => {
                serializer.serialize_newtype_variant("Action", 19, "WhitelistFaucet", action)
            }
            Action::AddMarket(action) => {
                serializer.serialize_newtype_variant("Action", 20, "AddMarket", action)
            }
            Action::ConfigFairPrice(action) => {
                serializer.serialize_newtype_variant("Action", 21, "ConfigFairPrice", action)
            }
            Action::ConfigVolatility(action) => {
                serializer.serialize_newtype_variant("Action", 22, "ConfigVolatility", action)
            }
            Action::ConfigSecurity(action) => {
                serializer.serialize_newtype_variant("Action", 23, "ConfigSecurity", action)
            }
            Action::ConfigRegime(action) => {
                serializer.serialize_newtype_variant("Action", 24, "ConfigRegime", action)
            }
            Action::ConfigRisk(action) => {
                serializer.serialize_newtype_variant("Action", 25, "ConfigRisk", action)
            }
            Action::ConfigFeePolicy(action) => {
                serializer.serialize_newtype_variant("Action", 26, "ConfigFeePolicy", action)
            }
            Action::CreateSubAccount(action) => {
                serializer.serialize_newtype_variant("Action", 27, "CreateSubAccount", action)
            }
            Action::RemoveSubAccount(action) => {
                serializer.serialize_newtype_variant("Action", 28, "RemoveSubAccount", action)
            }
            Action::Transfer(action) => serializer.serialize_newtype_variant(
                "Action",
                29,
                "Transfer",
                &super::signing_layout::TransferWire {
                    layout: super::signing_layout::ActionLayout::Legacy,
                    value: action,
                },
            ),
            Action::CreateMultisig(action) => {
                serializer.serialize_newtype_variant("Action", 30, "CreateMultisig", action)
            }
            Action::MultisigPropose(action) => serializer.serialize_newtype_variant(
                "Action",
                31,
                "MultisigPropose",
                &(
                    action.multisig.as_array(),
                    LegacyEmbeddedActions(&action.actions),
                    action.proposal_lifetime_secs,
                ),
            ),
            Action::MultisigApprove(action) => {
                serializer.serialize_newtype_variant("Action", 32, "MultisigApprove", action)
            }
            Action::MultisigReject(action) => {
                serializer.serialize_newtype_variant("Action", 33, "MultisigReject", action)
            }
            Action::MultisigCancel(action) => {
                serializer.serialize_newtype_variant("Action", 34, "MultisigCancel", action)
            }
            Action::MultisigExecute(action) => {
                serializer.serialize_newtype_variant("Action", 35, "MultisigExecute", action)
            }
            Action::UpdateMultisigPolicy(action) => {
                serializer.serialize_newtype_variant("Action", 36, "UpdateMultisigPolicy", action)
            }
            Action::RenameSubAccount(action) => {
                serializer.serialize_newtype_variant("Action", 37, "RenameSubAccount", action)
            }
            Action::UpdateValidatorSet(action) => {
                serializer.serialize_newtype_variant("Action", 38, "UpdateValidatorSet", action)
            }
            Action::UpdateRiskConfig(action) => serializer.serialize_newtype_variant(
                "Action",
                39,
                "UpdateRiskConfig",
                &super::signing_layout::RiskConfigWire {
                    layout: super::signing_layout::ActionLayout::Legacy,
                    value: action,
                },
            ),
            Action::ApproveCommissionFee(action) => {
                serializer.serialize_newtype_variant("Action", 40, "ApproveCommissionFee", action)
            }
            Action::RevokeCommissionFee(action) => {
                serializer.serialize_newtype_variant("Action", 41, "RevokeCommissionFee", action)
            }
            Action::RewardSettlement(action) => {
                serializer.serialize_newtype_variant("Action", 42, "RewardSettlement", action)
            }
            Action::UpdateLiquidatorConfig(action) => {
                serializer.serialize_newtype_variant("Action", 43, "UpdateLiquidatorConfig", action)
            }
            Action::Deposit(action) => {
                serializer.serialize_newtype_variant("Action", 44, "Deposit", action)
            }
            Action::Withdraw(action) => {
                serializer.serialize_newtype_variant("Action", 45, "Withdraw", action)
            }
            Action::WithdrawConfirmation(action) => {
                serializer.serialize_newtype_variant("Action", 46, "WithdrawConfirmation", action)
            }
            Action::NonceCommitment(action) => {
                serializer.serialize_newtype_variant("Action", 47, "NonceCommitment", action)
            }
            Action::PartialSignature(action) => {
                serializer.serialize_newtype_variant("Action", 48, "PartialSignature", action)
            }
            Action::WithdrawSubmitted(action) => {
                serializer.serialize_newtype_variant("Action", 49, "WithdrawSubmitted", action)
            }
            Action::WithdrawFailed(action) => {
                serializer.serialize_newtype_variant("Action", 50, "WithdrawFailed", action)
            }
            Action::DkgRound1(action) => {
                serializer.serialize_newtype_variant("Action", 51, "DkgRound1", action)
            }
            Action::InitializeVault(action) => {
                serializer.serialize_newtype_variant("Action", 52, "InitializeVault", action)
            }
            Action::UpdateFrostGroup(action) => {
                serializer.serialize_newtype_variant("Action", 53, "UpdateFrostGroup", action)
            }
            Action::DkgFinished(action) => {
                serializer.serialize_newtype_variant("Action", 54, "DkgFinished", action)
            }
            Action::SolanaBlockAnchor(action) => {
                serializer.serialize_newtype_variant("Action", 55, "SolanaBlockAnchor", action)
            }
            Action::ConfigMakerRebateTier(action) => {
                serializer.serialize_newtype_variant("Action", 56, "ConfigMakerRebateTier", action)
            }
            Action::MarketAdmin(action) => {
                serializer.serialize_newtype_variant("Action", 57, "MarketAdmin", action)
            }
            Action::PricingAdmin(action) => {
                serializer.serialize_newtype_variant("Action", 58, "PricingAdmin", action)
            }
            Action::FrostWithdrawStart(action) => {
                serializer.serialize_newtype_variant("Action", 59, "FrostWithdrawStart", action)
            }
            Action::PreDepositCredit(action) => {
                serializer.serialize_newtype_variant("Action", 60, "PreDepositCredit", action)
            }
            Action::UpdateAccountPolicy(action) => {
                serializer.serialize_newtype_variant("Action", 61, "UpdateAccountPolicy", action)
            }
            Action::ActivateProtocolVersion(action) => serializer.serialize_newtype_variant(
                "Action",
                62,
                "ActivateProtocolVersion",
                action,
            ),
            Action::RevokePendingActivation(action) => serializer.serialize_newtype_variant(
                "Action",
                63,
                "RevokePendingActivation",
                action,
            ),
            Action::ConfigFunding(action) => {
                serializer.serialize_newtype_variant("Action", 64, "ConfigFunding", action)
            }
            Action::UserAdmin(_) => serde::Serialize::serialize(
                &super::signing_layout::VersionedAction {
                    layout: super::signing_layout::ActionLayout::Legacy,
                    action: self.action,
                },
                serializer,
            ),
            Action::StartPreDepositDatasetMigration(action) => serializer
                .serialize_newtype_variant("Action", 66, "StartPreDepositDatasetMigration", action),
            Action::OnStart(action) => {
                serializer.serialize_newtype_variant("Action", 67, "OnStart", action)
            }
            Action::Rotate(_)
            | Action::RebatePoolAllocation(_)
            | Action::ExternalFill(_)
            | Action::ExternalOrderState(_)
            | Action::DepthSnapshot(_)
            | Action::SweepAlgoOrder(_)
            | Action::TWAPAlgoOrder(_)
            | Action::ConfigHaircutMatrix(_) => Err(serde::ser::Error::custom(
                "post-V11 action requires framed signing",
            )),
            Action::HarvestProviderFees(action) => {
                serializer.serialize_newtype_variant("Action", 68, "HarvestProviderFees", action)
            }
        }
    }
}
