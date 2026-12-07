use super::*;

fn bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}
fn create() -> Prepared {
    Prepared::create("operation-create-a", "Work").unwrap()
}

#[test]
fn corrupt_or_unknown_checkpoints_do_not_normalize_or_replace_requests() {
    let original: Value = serde_json::from_slice(&create().checkpoint().unwrap()).unwrap();
    let request = original["request"].as_str().unwrap();
    for request in [
        "{}".to_owned(),
        format!(" {request}"),
        request.replace("\"action\":\"create\"", "\"action\":\"stop\""),
        request.replace('{', "{\"extra\":true,"),
        request.replace('{', "{\"request_id\":\"other\","),
    ] {
        let mut invalid = original.clone();
        invalid["request"] = json!(request);
        assert!(Prepared::restore(&bytes(&invalid)).is_err());
    }
    let identity = json!({"profile_id": "a", "machine_id": "b"});
    for (field, value) in [
        ("checkpoint_version", json!(99)),
        ("extra", json!(true)),
        (
            "observation",
            json!({"identity": null, "status": "succeeded", "error_code": null}),
        ),
        (
            "observation",
            json!({"identity": identity, "status": "failed", "error_code": "refused"}),
        ),
        (
            "observation",
            json!({"identity": identity, "status": "pending", "error_code": null}),
        ),
        ("request", json!("x".repeat(crate::RESPONSE_LIMIT + 1))),
    ] {
        let mut invalid = original.clone();
        invalid[field] = value;
        assert!(Prepared::restore(&bytes(&invalid)).is_err());
    }
    // A record of a checkpoint version this app doesn't read is not replayed.
    let unknown = json!({"checkpoint_version": 99, "observation": null,
        "request": "{\"action\":\"create\",\"display_name\":\"Work\",\"request_id\":\"a\"}"});
    assert!(matches!(
        Prepared::restore(&bytes(&unknown)),
        Err(Error::Invalid)
    ));
    assert!(Prepared::restore(&vec![b' '; CHECKPOINT_LIMIT + 1]).is_err());
    assert!(Prepared::restore(&bytes(&json!([1, original["request"], null]))).is_err());
}
