use super::*;
use crate::profiles::operations::tests::served;

fn bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}
fn create() -> Prepared {
    create_with(false)
}
fn create_with(copy: bool) -> Prepared {
    if copy {
        Prepared::create_copying_git_identity("operation-create-a", "Work").unwrap()
    } else {
        Prepared::create("operation-create-a", "Work").unwrap()
    }
}
fn restored(prepared: &Prepared) -> Prepared {
    let checkpoint = prepared.checkpoint().unwrap();
    let restored = Prepared::restore(&checkpoint).unwrap();
    assert_eq!(restored.bytes(), prepared.bytes());
    assert_eq!(restored.identity(), prepared.identity());
    assert_eq!(restored.terminal(), prepared.terminal());
    assert_eq!(restored.checkpoint().unwrap(), checkpoint);
    restored
}

#[test]
fn requests_and_their_results_round_trip_without_discovery() {
    restored(&create());
    let mut made = create();
    made.observe_created(&served()).unwrap();
    let checkpoint: Value = serde_json::from_slice(&made.checkpoint().unwrap()).unwrap();
    let identity = made.identity().unwrap();
    assert_eq!(
        checkpoint["observation"]["identity"],
        json!({"profile_id": identity.profile_id, "machine_id": identity.installation_id})
    );
    let mut made = restored(&made);
    // A restored result still cannot change.
    assert_eq!(
        made.observe_refused("unavailable").err(),
        Some(Error::BindingMismatch)
    );
    let mut refused = create();
    refused.observe_refused("unavailable").unwrap();
    restored(&refused);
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

#[test]
fn boundary_sized_requests_remain_restorable() {
    let overhead = Prepared::create("x", "x").unwrap().bytes().len() - 1;
    let name = "x".repeat(crate::RESPONSE_LIMIT - overhead);
    let prepared = Prepared::create("x", &name).unwrap();
    assert_eq!(prepared.bytes().len(), crate::RESPONSE_LIMIT);
    restored(&prepared);
}

/// A version-1 checkpoint as earlier builds saved it.
fn v1(copy: bool, observation: Value) -> Value {
    let mut request = json!({
        "schema_version": 1, "request_id": "operation-create-a", "action": "create",
        "display_name": "Work", "baseline_version": "core-v1",
    });
    if copy {
        request["git_identity"] = json!("copy");
    }
    json!({"checkpoint_version": 1, "request": request.to_string(), "observation": observation})
}
fn v1_observation(status: &str, identity: [Option<&str>; 3], error: Option<&str>) -> Value {
    json!({
        "schema_version": 1, "request_id": "operation-create-a", "action": "create",
        "profile_id": identity[0], "installation_id": identity[1], "lifecycle_id": identity[2],
        "status": status,
        "error": error.map(|code| json!({"code": code, "message": "Operation failed."})),
    })
}

#[test]
fn version_1_creates_are_read_under_their_original_request_id() {
    for copy in [false, true] {
        let prepared = Prepared::restore(&bytes(&v1(copy, Value::Null))).unwrap();
        assert_eq!(prepared.request_id(), "operation-create-a");
        assert_eq!(prepared.display_name().as_deref(), Some("Work"));
        assert_eq!(prepared.copies_git_identity(), copy);
        // Unconfirmed, so it can be sent again; it is saved as the current version.
        assert_eq!(prepared.terminal(), None);
        assert_eq!(prepared.bytes(), create_with(copy).bytes());
        let saved: Value = serde_json::from_slice(&prepared.checkpoint().unwrap()).unwrap();
        assert_eq!(saved["checkpoint_version"], 2);
        restored(&prepared);
    }
    let made = Prepared::restore(&bytes(&v1(
        false,
        v1_observation("succeeded", [Some("p"), Some("m"), Some("m")], None),
    )))
    .unwrap();
    let terminal = made.terminal().unwrap();
    assert_eq!(terminal.status, Status::Succeeded);
    assert_eq!(
        terminal.identity,
        Some(Identity {
            profile_id: "p".into(),
            installation_id: "m".into(),
            lifecycle_id: "m".into(),
        })
    );
    restored(&made);
    let refused = Prepared::restore(&bytes(&v1(
        false,
        v1_observation("failed", [None; 3], Some("refused")),
    )))
    .unwrap();
    assert_eq!(refused.terminal().unwrap().status, Status::Failed);
    assert_eq!(
        refused.terminal().unwrap().error_code.as_deref(),
        Some("refused")
    );
    restored(&refused);
}

#[test]
fn version_1_checkpoints_are_not_normalized() {
    let original = v1(false, Value::Null);
    let request = original["request"].as_str().unwrap();
    for request in [
        format!(" {request}"),
        request.replace("\"action\":\"create\"", "\"action\":\"stop\""),
        request.replace(",\"baseline_version\":\"core-v1\"", ""),
        request.replace("core-v1", "core-v2"),
        request.replace('{', "{\"extra\":true,"),
    ] {
        let mut invalid = original.clone();
        invalid["request"] = json!(request);
        assert!(Prepared::restore(&bytes(&invalid)).is_err());
    }
    let mut extra = original.clone();
    extra["extra"] = json!(true);
    let mut missing = original.clone();
    missing.as_object_mut().unwrap().remove("observation");
    let failed = v1_observation("failed", [None; 3], Some("refused"));
    let mut positional = original.clone();
    positional["observation"] = json!(failed.as_object().unwrap().values().collect::<Vec<_>>());
    let mut other_id = failed.clone();
    other_id["request_id"] = json!("other");
    let mut message = failed.clone();
    message["error"]["message"] = json!("changed");
    let reserved = [Some("p"), Some("m"), Some("m")];
    for invalid in [
        extra,
        missing,
        positional,
        v1(false, other_id),
        v1(false, message),
        // Only a service this app no longer uses saved a pending observation.
        v1(false, v1_observation("pending", [None; 3], None)),
        v1(false, v1_observation("pending", reserved, None)),
        v1(false, v1_observation("succeeded", [None; 3], None)),
        v1(
            false,
            v1_observation("succeeded", [Some("p"), Some("i"), Some("l")], None),
        ),
        v1(false, v1_observation("failed", reserved, Some("x"))),
    ] {
        assert!(Prepared::restore(&bytes(&invalid)).is_err());
    }
}

#[test]
fn version_1_checkpoints_are_read_in_the_earlier_builds_key_order() {
    let request = r#"{\"schema_version\":1,\"request_id\":\"operation-create-a\",\"action\":\"create\",\"display_name\":\"Work\",\"baseline_version\":\"core-v1\""#;
    let copy = r#",\"git_identity\":\"copy\""#;
    let made = r#"{"schema_version":1,"request_id":"operation-create-a","action":"create","profile_id":"p","installation_id":"m","lifecycle_id":"m","status":"succeeded","error":null}"#;
    let refused = r#"{"schema_version":1,"request_id":"operation-create-a","action":"create","profile_id":null,"installation_id":null,"lifecycle_id":null,"status":"failed","error":{"code":"refused","message":"Operation failed."}}"#;
    for (git, observation, status) in [
        ("", "null", None),
        (copy, "null", None),
        ("", made, Some(Status::Succeeded)),
        ("", refused, Some(Status::Failed)),
    ] {
        let saved = format!(
            r#"{{"checkpoint_version":1,"request":"{request}{git}}}","observation":{observation}}}"#
        );
        let prepared = Prepared::restore(saved.as_bytes()).unwrap();
        assert_eq!(prepared.copies_git_identity(), !git.is_empty());
        assert_eq!(prepared.terminal().map(|receipt| receipt.status), status);
    }
}

#[test]
fn version_1_requests_over_the_response_limit_are_refused() {
    let saved = |length: usize| {
        let request = |name: &str| {
            json!({"schema_version": 1, "request_id": "operation-create-a", "action": "create",
                "display_name": name, "baseline_version": "core-v1"})
            .to_string()
        };
        let name = "x".repeat(length + 1 - request("x").len());
        let request = request(&name);
        assert_eq!(request.len(), length);
        bytes(&json!({"checkpoint_version": 1, "request": request, "observation": null}))
    };
    assert!(Prepared::restore(&saved(crate::RESPONSE_LIMIT)).is_ok());
    assert_eq!(
        Prepared::restore(&saved(crate::RESPONSE_LIMIT + 1)).err(),
        Some(Error::Invalid)
    );
}
