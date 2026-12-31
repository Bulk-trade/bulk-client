use bulk_client::common::WireMktId;
use bulk_sdk_core::markets::MktId;

/// Converts a native SDK market identifier into its public wire representation.
///
/// # Arguments
/// * `market_id` - Native SDK identifier to convert.
pub fn wire_mktid(market_id: MktId) -> WireMktId {
    WireMktId(market_id.uuid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_proxy_matches_native_sdk_market_id_encoding() {
        let sdk_id = MktId {
            uuid: 0x0102_0304_0506_0708,
        };

        assert_eq!(
            bincode::serialize(&sdk_id).expect("serialize SDK market ID"),
            bincode::serialize(&wire_mktid(sdk_id)).expect("serialize wire market ID")
        );
    }
}
