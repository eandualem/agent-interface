use super::*;
use crate::profiles::setup::{
    Brief,
    tests::{guide, prepared},
};
use serde_json::Value;

fn bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}
fn with_brief(brief: Brief) -> Prepared {
    prepared(Agent { brief, ..guide() })
}
fn original() -> Prepared {
    with_brief(Brief::Text {
        text: "Project work".into(),
    })
}

#[test]
fn unsupported_malformed_and_normalized_checkpoints_cannot_be_replayed() {
    let checkpoint: Value = serde_json::from_slice(&original().checkpoint().unwrap()).unwrap();
    for (field, value) in [
        ("checkpoint_version", json!(2)),
        ("first", json!("[]")),
        ("cancel", json!(null)),
        ("unknown", json!(true)),
    ] {
        let mut invalid = checkpoint.clone();
        invalid[field] = value;
        assert!(Prepared::restore(&bytes(&invalid)).is_err());
    }
    for body in [
        format!(" {}", checkpoint["first"].as_str().unwrap()),
        checkpoint["first"]
            .as_str()
            .unwrap()
            .replacen('{', "{\"request_id\":\"other\",", 1),
        checkpoint["first"]
            .as_str()
            .unwrap()
            .replace("\"schema_version\":4", "\"schema_version\":5"),
    ] {
        let mut invalid = checkpoint.clone();
        invalid["first"] = json!(body);
        assert!(Prepared::restore(&bytes(&invalid)).is_err());
    }
    assert!(Prepared::restore(&vec![b' '; CHECKPOINT_LIMIT + 1]).is_err());
    assert!(
        Prepared::restore(&bytes(&json!([
            1,
            checkpoint["first"],
            checkpoint["cancel"]
        ])))
        .is_err()
    );
}

#[test]
fn earlier_schema_detection_matches_only_older_first_agent_checkpoints() {
    let checkpoint: Value = serde_json::from_slice(&original().checkpoint().unwrap()).unwrap();
    let current = bytes(&checkpoint);
    assert!(!Prepared::is_earlier_schema(&current));

    let mut schema_3 = checkpoint.clone();
    schema_3["first"] = json!(
        checkpoint["first"]
            .as_str()
            .unwrap()
            .replace("\"schema_version\":4", "\"schema_version\":3")
    );
    assert!(Prepared::is_earlier_schema(&bytes(&schema_3)));

    let mut schema_5 = checkpoint.clone();
    schema_5["first"] = json!(
        checkpoint["first"]
            .as_str()
            .unwrap()
            .replace("\"schema_version\":4", "\"schema_version\":5")
    );
    assert!(!Prepared::is_earlier_schema(&bytes(&schema_5)));

    let mut cancel_action = schema_3.clone();
    cancel_action["first"] = json!(
        schema_3["first"]
            .as_str()
            .unwrap()
            .replace("\"first_agent\"", "\"cancel_first_agent\"")
    );
    assert!(!Prepared::is_earlier_schema(&bytes(&cancel_action)));

    let mut wrong_version = schema_3;
    wrong_version["checkpoint_version"] = json!(2);
    assert!(!Prepared::is_earlier_schema(&bytes(&wrong_version)));
    assert!(!Prepared::is_earlier_schema(b"not json"));
}
