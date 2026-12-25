use super::*;
use crate::profiles::setup::tests::{guide, prepared, ready};
use serde_json::Value;

fn event(prepared: &Prepared, action: Action, value: &Value) -> Event {
    let mut stream = prepared.stream(action);
    stream.push(&serde_json::to_vec(value).unwrap()).unwrap();
    stream.finish().unwrap()
}

#[test]
fn malformed_noncanonical_and_foreign_records_fail_closed() {
    let prepared = prepared(guide());
    let original = event(&prepared, Action::FirstAgent, &ready());
    let bytes = prepared.outcome_checkpoint(&original).unwrap();
    let mut envelope: Value = serde_json::from_slice(&bytes).unwrap();
    envelope["extra"] = true.into();
    assert!(
        prepared
            .restore_outcome(Action::FirstAgent, &serde_json::to_vec(&envelope).unwrap())
            .is_err()
    );
    for field in ["request_id", "action"] {
        let mut envelope: Checkpoint = serde_json::from_slice(&bytes).unwrap();
        let mut result: Value = serde_json::from_str(&envelope.result).unwrap();
        result[field] = "replacement".into();
        envelope.result = serde_json::to_string(&result).unwrap();
        assert!(
            prepared
                .restore_outcome(Action::FirstAgent, &serde_json::to_vec(&envelope).unwrap())
                .is_err()
        );
    }
    let mut envelope: Checkpoint = serde_json::from_slice(&bytes).unwrap();
    envelope.result.push(' ');
    assert!(
        prepared
            .restore_outcome(Action::FirstAgent, &serde_json::to_vec(&envelope).unwrap())
            .is_err()
    );
    assert!(
        prepared
            .restore_outcome(Action::FirstAgent, &bytes[..bytes.len() - 1])
            .is_err()
    );
    assert!(
        prepared
            .restore_outcome(Action::FirstAgent, &vec![b' '; LIMIT + 1])
            .is_err()
    );
    // A format this app didn't write fails closed.
    let mut envelope: Checkpoint = serde_json::from_slice(&bytes).unwrap();
    envelope.format = 2;
    assert_eq!(
        prepared.restore_outcome(Action::FirstAgent, &serde_json::to_vec(&envelope).unwrap()),
        Err(Error::Invalid)
    );
    // A result of another schema is not one this app reads.
    let mut envelope: Checkpoint = serde_json::from_slice(&bytes).unwrap();
    let mut result: Value = serde_json::from_str(&envelope.result).unwrap();
    result["schema_version"] = 5.into();
    envelope.result = serde_json::to_string(&result).unwrap();
    assert_eq!(
        prepared.restore_outcome(Action::FirstAgent, &serde_json::to_vec(&envelope).unwrap()),
        Err(Error::Unsupported)
    );
}

/// An app from before it couldn't read a record that holds it, and one such
/// record holds back every new start.
#[test]
fn a_tool_in_the_sandboxs_way_is_never_saved() {
    let prepared = prepared(guide());
    let mut refused = ready();
    refused["status"] = "action_required".into();
    refused["code"] = "sandbox_unavailable".into();
    refused["retry"] = "new_request".into();
    refused["data"] = serde_json::json!({});
    let plain = event(&prepared, Action::FirstAgent, &refused);
    refused["reason"] = "tool_unusable".into();
    let marked = event(&prepared, Action::FirstAgent, &refused);
    let bytes = prepared.outcome_checkpoint(&plain).unwrap();
    assert_eq!(prepared.outcome_checkpoint(&marked), Ok(bytes.clone()));
    assert_eq!(
        prepared.restore_outcome(Action::FirstAgent, &bytes),
        Ok(plain)
    );
}
