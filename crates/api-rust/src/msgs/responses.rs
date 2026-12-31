use serde::Deserialize;
use serde_json::Value;

// ─────────────────────────────────────────────────────────────────────────────
// Order responses (mirrors trade.py OrderResponse)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Deserialize)]
#[allow(unused)]
pub struct Response {
    pub order_id: Option<String>,
    pub status: String,
    pub message: Option<String>,
    #[serde(skip)]
    pub raw: Value,
}

#[allow(unused)]
impl Response {
    /// Indicate whether response is an error
    pub fn is_error(&self) -> bool {
        matches!(
            self.status.as_str(),
            "error"
                | "Error"
                | "cancelAllRejected"
                | "cancelOneRejected"
                | "transactionRejected"
                | "rejectedRiskLimit"
                | "rejectedInvalid"
                | "rejectedDuplicate"
                | "rejectedCrossing"
                | "multisigCreatedFailed"
                | "proposalFailed"
                | "proposalRejected"
        )
    }

    /// Indicate whether response is a placement
    pub fn is_placement(&self) -> bool {
        matches!(self.status.as_str(), "resting" | "working" | "filled")
    }

    /// Decode the whole batch. A malformed row must not hide an earlier fill.
    pub(crate) fn parse_responses(data: &Value) -> eyre::Result<Vec<Self>> {
        let invalid = || {
            eyre::eyre!(
                "cannot read order results; orders may have been executed: check open orders and \
                 fills before sending them again; response: {data}"
            )
        };
        let payload = if data.get("data").is_some() {
            &data["data"]["payload"]
        } else {
            data
        };
        let rows = payload["response"]["data"]["statuses"]
            .as_array()
            .filter(|rows| !rows.is_empty())
            .ok_or_else(invalid)?;
        let mut responses = Vec::with_capacity(rows.len());
        for entry in rows {
            let (name, body) = entry
                .as_object()
                .filter(|map| map.len() == 1)
                .and_then(|map| map.iter().next())
                .filter(|(name, body)| !name.is_empty() && body.is_object())
                .ok_or_else(invalid)?;
            let oid = body["oid"].as_str().filter(|id| !id.trim().is_empty());
            if oid.is_none()
                && matches!(
                    name.as_str(),
                    "resting"
                        | "placed"
                        | "working"
                        | "filled"
                        | "partiallyFilled"
                        | "modified"
                        | "cancelledInsufficientBudget"
                )
            {
                return Err(invalid());
            }
            responses.push(Self {
                order_id: oid.map(Into::into),
                status: name.clone(),
                message: body["message"]
                    .as_str()
                    .or_else(|| body["error"].as_str())
                    .or_else(|| body["reason"].as_str())
                    .map(Into::into),
                raw: body.clone(),
            });
        }
        Ok(responses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_proposal_failure_message_as_error() {
        let data = json!({
            "response": {
                "data": {
                    "statuses": [{
                        "proposalFailed": {
                            "proposalId": 7,
                            "status": "failed",
                            "message": "embedded action failed"
                        }
                    }]
                }
            }
        });

        let responses = Response::parse_responses(&data).expect("valid order response");

        assert_eq!(responses.len(), 1);
        assert_eq!(responses[0].status, "proposalFailed");
        assert_eq!(
            responses[0].message.as_deref(),
            Some("embedded action failed")
        );
        assert!(responses[0].is_error());
    }

    #[test]
    fn preserves_placement_parsing_without_message() {
        let data = json!({
            "response": {
                "data": {
                    "statuses": [{"resting": {"oid": "order-id"}}]
                }
            }
        });

        let responses = Response::parse_responses(&data).expect("valid order response");

        assert_eq!(responses[0].status, "resting");
        assert_eq!(responses[0].order_id.as_deref(), Some("order-id"));
        assert_eq!(responses[0].message, None);
        assert!(responses[0].is_placement());
    }

    #[test]
    fn parses_multisig_rejection_error() {
        let data = json!({
            "response": {
                "data": {
                    "statuses": [{
                        "proposalRejected": {
                            "proposalId": 0,
                            "error": "multisig policy does not match configured admin policy"
                        }
                    }]
                }
            }
        });

        let responses = Response::parse_responses(&data).expect("valid order response");

        assert_eq!(
            responses[0].message.as_deref(),
            Some("multisig policy does not match configured admin policy")
        );
    }

    #[test]
    fn parses_transaction_rejection_reason() {
        let data = json!({
            "response": {
                "data": {
                    "statuses": [{"transactionRejected": {"reason": "expired"}}]
                }
            }
        });

        let responses = Response::parse_responses(&data).expect("valid order response");

        assert_eq!(responses[0].message.as_deref(), Some("expired"));
    }
}
