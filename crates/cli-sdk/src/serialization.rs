use bulk_client::{msgs::OpaqueAction, transaction::Action};

pub(crate) fn opaque_action<T>(
    value: T,
    wrap: impl FnOnce(OpaqueAction) -> Action,
    label: &str,
) -> eyre::Result<Action>
where
    T: serde::Serialize,
{
    let payload = bincode::serialize(&value)
        .map_err(|error| eyre::eyre!("failed to serialize {label}: {error}"))?;
    Ok(wrap(OpaqueAction {
        payload,
        meta: Default::default(),
    }))
}
