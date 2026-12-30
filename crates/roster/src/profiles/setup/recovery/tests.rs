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
    let prepared = original();
    let checkpoint: Value = serde_json::from_slice(&prepared.checkpoint().unwrap()).unwrap();
    let replace_both = |from: &str, to: &str| {
        let mut value = checkpoint.clone();
        for field in ["first", "cancel"] {
            value[field] = json!(checkpoint[field].as_str().unwrap().replace(from, to));
        }
        value
    };

    assert_eq!(
        Prepared::earlier_schema_request_id(&bytes(&checkpoint)),
        None
    );

    let schema_3 = replace_both("\"schema_version\":4", "\"schema_version\":3");
    assert_eq!(
        Prepared::earlier_schema_request_id(&bytes(&schema_3)).as_deref(),
        Some(prepared.request_id())
    );

    let mut mixed_version = checkpoint.clone();
    mixed_version["first"] = json!(
        checkpoint["first"]
            .as_str()
            .unwrap()
            .replace("\"schema_version\":4", "\"schema_version\":3")
    );
    assert_eq!(
        Prepared::earlier_schema_request_id(&bytes(&mixed_version)),
        None
    );

    let mut garbage_cancel = schema_3.clone();
    garbage_cancel["cancel"] = json!("garbage");
    assert_eq!(
        Prepared::earlier_schema_request_id(&bytes(&garbage_cancel)),
        None
    );

    let mut mismatched_choices = schema_3.clone();
    mismatched_choices["cancel"] = json!(
        schema_3["cancel"]
            .as_str()
            .unwrap()
            .replace("\"Project work\"", "\"Other work\"")
    );
    assert_eq!(
        Prepared::earlier_schema_request_id(&bytes(&mismatched_choices)),
        None
    );

    let mut mismatched_identity = schema_3.clone();
    mismatched_identity["cancel"] = json!(
        schema_3["cancel"]
            .as_str()
            .unwrap()
            .replace(prepared.request_id(), "019a8f3f1a2b7c3d8e4f5a6b7c8d9e00")
    );
    assert_eq!(
        Prepared::earlier_schema_request_id(&bytes(&mismatched_identity)),
        None
    );

    let schema_0 = replace_both("\"schema_version\":4", "\"schema_version\":0");
    assert_eq!(Prepared::earlier_schema_request_id(&bytes(&schema_0)), None);

    let schema_5 = replace_both("\"schema_version\":4", "\"schema_version\":5");
    assert_eq!(Prepared::earlier_schema_request_id(&bytes(&schema_5)), None);

    let mut cancel_action = schema_3.clone();
    cancel_action["first"] = json!(
        schema_3["first"]
            .as_str()
            .unwrap()
            .replace("\"first_agent\"", "\"cancel_first_agent\"")
    );
    assert_eq!(
        Prepared::earlier_schema_request_id(&bytes(&cancel_action)),
        None
    );

    let mut wrong_version = schema_3.clone();
    wrong_version["checkpoint_version"] = json!(2);
    assert_eq!(
        Prepared::earlier_schema_request_id(&bytes(&wrong_version)),
        None
    );

    let mut padded_wrapper = bytes(&schema_3);
    padded_wrapper.push(b'\n');
    assert_eq!(Prepared::earlier_schema_request_id(&padded_wrapper), None);

    assert_eq!(Prepared::earlier_schema_request_id(b"not json"), None);
}
