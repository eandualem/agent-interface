use super::*;
use serde_json::{Value, json};

const HOME: &str = "8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e1f2a";
const JOIN: &str = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f72";

fn value(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap()
}

/// A fixture as setup writes it: one line.
fn line(fixture: &str) -> Vec<u8> {
    let mut line = serde_json::to_vec(&value(fixture.as_bytes())).unwrap();
    line.push(b'\n');
    line
}

fn from_discovery() -> Request {
    Request::join(
        JOIN,
        &Start::Headless {
            profile_id: "1a2b3c4d5e6f".into(),
            home: HOME.into(),
            addresses: vec!["203.0.113.5:7480".into()],
        },
    )
    .unwrap()
}

/// A result of `action` for the join, with `status`, `code`, `retry` and `data`.
fn result(action: &str, status: &str, code: &str, retry: &str, data: Value) -> Vec<u8> {
    let mut line = serde_json::to_vec(&json!({
        "schema_version": 4, "request_id": JOIN, "seq": 7, "type": "result",
        "action": action, "status": status, "code": code,
        "message": "the service's words", "data": data,
        "completed_steps": ["preflight", "service"], "retry": retry,
    }))
    .unwrap();
    line.push(b'\n');
    line
}

fn outcome(request: &Request, action: Action, line: &[u8]) -> Result<Outcome, Error> {
    let mut stream = request.stream(action);
    stream.push(line)?;
    Ok(stream.finish()?.outcome.unwrap())
}

#[test]
fn a_known_code_with_the_wrong_status_retry_or_data_poisons_the_run() {
    let request = from_discovery();
    let profile = json!({"profile_id": "1a2b3c4d5e6f", "profile_name": "Team"});
    for (status, code, retry, data) in [
        ("completed", "join_denied", "new_request", profile.clone()),
        ("failed", "join_denied", "same_request", profile),
        ("failed", "join_denied", "new_request", json!({})),
        ("completed", "joined", "none", json!({})),
        (
            "completed",
            "joined",
            "none",
            json!({"core_dir": "/b", "profile": "x"}),
        ),
        (
            "failed",
            "joined",
            "none",
            json!({"core_dir": "/b", "profile": null}),
        ),
        (
            "completed",
            "pro_required",
            "none",
            json!({"feature": "machines"}),
        ),
        ("failed", "pro_required", "none", json!({})),
        (
            "failed",
            "join_denied",
            "new_request",
            json!({"profile_id": "0a0b0c0d0e0f", "profile_name": "Other"}),
        ),
        (
            "completed",
            "joined",
            "none",
            json!({"core_dir": "", "profile": null}),
        ),
        (
            "completed",
            "joined",
            "none",
            json!({"core_dir": "/b", "profile": {"profile_id": "0a0b0c0d0e0f"}}),
        ),
        (
            "completed",
            "joined",
            "none",
            json!({"core_dir": "/b", "profile": null}),
        ),
        (
            "completed",
            "joined",
            "none",
            json!({"core_dir": "/b", "profile": {}, "service_state": "running", "health": "ok"}),
        ),
        ("failed", "service_unavailable", "none", json!({})),
        (
            "action_required",
            "outcome_unknown",
            "new_request",
            json!({}),
        ),
    ] {
        assert!(
            outcome(
                &request,
                Action::Join,
                &result("join_profile", status, code, retry, data)
            )
            .is_err(),
            "{status} {code} {retry}"
        );
    }
}

#[test]
fn reads_cores_result_fixtures() {
    let request = from_discovery();
    for (action, fixture, expected) in [
        (
            Action::Join,
            include_str!("../fixtures/setup-event-joined.json"),
            Outcome::Joined {
                served: Some(("1a2b3c4d5e6f".into(), "Team".into())),
            },
        ),
        (
            Action::Join,
            include_str!("../fixtures/setup-event-join-denied.json"),
            Outcome::Denied,
        ),
        (
            Action::Join,
            include_str!("../fixtures/setup-event-join-expired.json"),
            Outcome::Expired,
        ),
        (
            Action::Join,
            include_str!("../fixtures/setup-event-join-cancelled.json"),
            Outcome::Cancelled,
        ),
        (
            Action::Join,
            include_str!("../fixtures/setup-event-join-pro-required.json"),
            Outcome::ProRequired {
                feature: "machines".into(),
            },
        ),
        (
            Action::Cancel,
            include_str!("../fixtures/setup-event-cancel-join-cancelled.json"),
            Outcome::Cancelled,
        ),
        (
            Action::Join,
            include_str!("../fixtures/setup-event-join-dedicated-root-required.json"),
            Outcome::Root(RootRefusal::Required {
                profile: None,
                machine: "studio".into(),
            }),
        ),
        (
            Action::Join,
            include_str!("../fixtures/setup-event-join-workspace-root-invalid.json"),
            Outcome::Root(RootRefusal::Invalid),
        ),
        (
            Action::Join,
            include_str!("../fixtures/setup-event-join-core-internal-path.json"),
            Outcome::Root(RootRefusal::Internal),
        ),
        (
            Action::Join,
            include_str!("../fixtures/setup-event-approval-required.json"),
            Outcome::AwaitApproval(Pending {
                join_id: JOIN.into(),
                profile_id: "1a2b3c4d5e6f".into(),
                profile_name: "Team".into(),
                fingerprint: "SHA256:4A7F:9C12:B8E3:05D1:6F2A:C914:8E0B:3D57".into(),
                exchange: "019a8f3e7c2b7d4e9a1f2b3c4d5e6f90".into(),
                expires_at: "2026-11-17T12:05:00Z".into(),
            }),
        ),
        (
            Action::Cancel,
            include_str!("../fixtures/setup-event-cancel-join-outcome-unknown.json"),
            Outcome::Other,
        ),
    ] {
        assert_eq!(
            outcome(&request, action, &line(fixture)).unwrap(),
            expected,
            "{fixture}"
        );
    }
    let discover = Request::discover("019a8f3e7c2b7d4e9a1f2b3c4d5e6f73").unwrap();
    assert_eq!(
        outcome(
            &discover,
            Action::Discover,
            &line(include_str!("../fixtures/setup-event-discovered.json")),
        )
        .unwrap(),
        Outcome::Discovered(vec![Announced {
            profile_id: "0190c3a2c1107a3b8c9d0e1f2a3b4c5d".into(),
            profile_name: "Team".into(),
            home: HOME.into(),
            addresses: vec!["192.168.1.20:7480".into()],
        }])
    );
    let failed = outcome(
        &request,
        Action::Join,
        &line(include_str!("../fixtures/setup-event-join-failed.json")),
    )
    .unwrap();
    assert_eq!(
        failed,
        Outcome::Failed {
            reason: "home_unreachable".into(),
        }
    );
}

#[test]
fn request_bytes_match_service_fixtures_and_expose_cancel_only_for_join() {
    let discover = Request::discover("019a8f3e7c2b7d4e9a1f2b3c4d5e6f73").unwrap();
    assert_eq!(
        value(discover.bytes(Action::Discover).unwrap()),
        value(include_bytes!("../fixtures/setup-discover-profiles.json"))
    );
    assert!(discover.bytes(Action::Cancel).is_none());

    let join = from_discovery();
    assert_eq!(
        value(join.bytes(Action::Join).unwrap()),
        value(include_bytes!(
            "../fixtures/setup-join-profile-discovery.json"
        ))
    );
    assert_eq!(
        value(join.bytes(Action::Cancel).unwrap()),
        value(include_bytes!("../fixtures/setup-cancel-join-profile.json"))
    );
}

#[test]
fn request_constructors_reject_invalid_ids_homes_and_codes() {
    assert!(Request::discover("").is_err());
    assert!(Request::discover("bad id with spaces").is_err());
    assert!(
        Request::join(
            JOIN,
            &Start::Headless {
                profile_id: "1a2b3c4d5e6f".into(),
                home: "short".into(),
                addresses: vec!["203.0.113.5:7480".into()],
            },
        )
        .is_err()
    );
    assert!(
        Request::join(
            JOIN,
            &Start::Code {
                code: "x".repeat(REQUEST_LIMIT),
            },
        )
        .is_err()
    );
    assert!(
        Request::join(
            JOIN,
            &Start::Code {
                code: "bad code".into(),
            },
        )
        .is_err()
    );
}

#[test]
fn a_code_of_a_home_with_several_addresses_is_sent_whole() {
    // As Core writes one: the profile, its home's key, two addresses, a
    // relay and the secret, over 350 characters in all.
    let code = "eyJ2IjoxLCJwcm9maWxlX2lkIjoiMWEyYjNjNGQ1ZTZmIiwicHJvZmlsZV9uYW1lIjoiTWFpbiIs\
        ImhvbWUiOiJhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJhYmFiYWJh\
        YmFiYWJhYmFiYWJhYmFiIiwiYWRkcmVzc2VzIjpbIjE5Mi4wLjIuMTA6NzQ4MCIsIjE5OC41MS4x\
        MDAuNzo3NDgwIiwiaHR0cHM6Ly9yZWxheS5leGFtcGxlLmNvbS8iXSwic2VjcmV0IjoiQUFFQ0F3\
        UUZCZ2NJQ1FvTERBME9EeEFSRWhNVUZSWVhHQmthR3h3ZEhoOCJ9";
    // The longest: sixteen addresses and a name of 64 bytes.
    let longest = "A".repeat(1_480);
    for code in [code, &longest] {
        let request = Request::join(JOIN, &Start::Code { code: code.into() }).unwrap();
        for action in [Action::Join, Action::Cancel] {
            let sent: Value = serde_json::from_slice(request.bytes(action).unwrap()).unwrap();
            assert_eq!(sent["join"], json!({"by": "code", "code": code}));
        }
    }
}

#[test]
fn a_code_says_its_profile_or_nothing() {
    let code = |contents: Value| URL_SAFE_NO_PAD.encode(contents.to_string());
    let main =
        code(json!({"v": 2, "profile_id": "c0ffee", "profile_name": "Main\n", "secret": "s"}));
    assert_eq!(named_in(&format!(" {main} ")).as_deref(), Some("Main"));
    // Another form, or no code at all, is no reason to refuse it.
    for other in [
        code(json!({"v": 3, "profile_name": "Main"})),
        code(json!({"v": 2, "profile_name": " "})),
        code(json!({"v": 2})),
        "JOIN-TEAM-2026".into(),
        String::new(),
    ] {
        assert_eq!(named_in(&other), None, "{other}");
    }
}

#[test]
fn stream_rejects_non_increasing_sequence_numbers() {
    let request = from_discovery();
    let mut seq_stream = request.stream(Action::Join);
    let step2 = format!(
        "{}\n",
        json!({
            "schema_version": 4, "request_id": JOIN, "seq": 2,
            "type": "step", "action": "join_profile", "step": "connect", "status": "running",
        })
    );
    assert_eq!(seq_stream.push(step2.as_bytes()).unwrap().len(), 1);
    assert!(seq_stream.push(step2.as_bytes()).is_err());
}

#[test]
fn stream_rejects_line_with_foreign_request_id() {
    let request = from_discovery();
    let mut foreign = request.stream(Action::Join);
    let other_req = format!(
        "{}\n",
        json!({
            "schema_version": 4, "request_id": "019a8f3e7c2b7d4e9a1f2b3c4d5e6f99", "seq": 1,
            "type": "step", "action": "join_profile", "step": "connect", "status": "running",
        })
    );
    assert!(foreign.push(other_req.as_bytes()).is_err());
}

#[test]
fn stream_rejects_trailing_line_after_result() {
    let request = from_discovery();
    let mut trailing = request.stream(Action::Join);
    let denied = result(
        "join_profile",
        "failed",
        "join_denied",
        "new_request",
        json!({"profile_id": "1a2b3c4d5e6f", "profile_name": "Team"}),
    );
    assert_eq!(trailing.push(&denied).unwrap().len(), 1);
    let after = format!(
        "{}\n",
        json!({
            "schema_version": 4, "request_id": JOIN, "seq": 8,
            "type": "step", "action": "join_profile", "step": "extra", "status": "done",
        })
    );
    assert!(trailing.push(after.as_bytes()).is_err());
}

#[test]
fn stream_finish_after_progress_without_result_returns_invalid() {
    let request = from_discovery();
    let mut stream = request.stream(Action::Join);
    let progress = format!(
        "{}\n",
        json!({
            "schema_version": 4, "request_id": JOIN, "seq": 1,
            "type": "step", "action": "join_profile", "step": "connect", "status": "running",
        })
    );
    assert_eq!(stream.push(progress.as_bytes()).unwrap().len(), 1);
    assert!(stream.finish().is_err());
}

#[test]
fn stream_rejects_discovered_profile_with_invalid_home() {
    let discover = Request::discover(JOIN).unwrap();
    let bad_home = result(
        "discover_profiles",
        "completed",
        "discovered",
        "same_request",
        json!({
            "profiles": [{
                "profile_id": "1a2b3c4d5e6f",
                "profile_name": "Team",
                "home": "not-64-hex",
                "addresses": [],
            }]
        }),
    );
    assert!(outcome(&discover, Action::Discover, &bad_home).is_err());
}

#[test]
fn stream_rejects_approval_required_with_foreign_profile_or_bad_fingerprint() {
    let request = from_discovery();
    let exchange = "0123456789abcdef0123456789abcdef";

    let foreign_profile = result(
        "join_profile",
        "action_required",
        "approval_required",
        "same_request",
        json!({
            "join_id": JOIN,
            "profile_id": "0a0b0c0d0e0f",
            "profile_name": "Other",
            "fingerprint": "SHA256:aa:bb:cc:dd",
            "exchange": exchange,
            "expires_at": "2026-12-09T12:00:00Z",
        }),
    );
    assert!(outcome(&request, Action::Join, &foreign_profile).is_err());

    let bad_fp = result(
        "join_profile",
        "action_required",
        "approval_required",
        "same_request",
        json!({
            "join_id": JOIN,
            "profile_id": "1a2b3c4d5e6f",
            "profile_name": "Team",
            "fingerprint": "MD5:aa:bb",
            "exchange": exchange,
            "expires_at": "2026-12-09T12:00:00Z",
        }),
    );
    assert!(outcome(&request, Action::Join, &bad_fp).is_err());
}

#[test]
fn a_join_carries_its_root_and_reads_cores_refusals_over_one() {
    let start = Start::Code {
        code: "eyJ2IjoxLCJwcm9maWxlX2lkIjoiYzBmZmVlIn0".into(),
    };
    let rooted = Request::join_in(JOIN, &start, Some(" /Users/sam/team ")).unwrap();
    assert_eq!(
        value(rooted.bytes(Action::Join).unwrap())["join"],
        value(include_bytes!("../fixtures/join-start-code-root.json"))
    );
    assert!(Request::join_in(JOIN, &start, Some(" ")).is_err());
    assert!(
        value(
            Request::join(JOIN, &start)
                .unwrap()
                .bytes(Action::Join)
                .unwrap()
        )["join"]
            .get("root")
            .is_none()
    );

    // Core's fixtures cover the rest; none names another profile.
    let mut stream = rooted.stream(Action::Join);
    stream
        .push(&result(
            "join_profile",
            "failed",
            "dedicated_root_required",
            "new_request",
            json!({"profile": "0f3c9a1e77b2", "machine_id": HOME, "machine_name": "studio"}),
        ))
        .unwrap();
    assert_eq!(
        stream.finish().unwrap().outcome,
        Some(Outcome::Root(RootRefusal::Required {
            profile: Some("0f3c9a1e77b2".into()),
            machine: "studio".into()
        }))
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn create_and_join_enforce_local_os_utf8_byte_path_limit() {
    let limit = if cfg!(target_os = "macos") {
        1023
    } else {
        4095
    };
    let exact = format!("/{}", "é".repeat((limit - 1) / 2));
    let padded = format!("  {exact}  ");
    let over = format!("{exact}a");
    assert_eq!(exact.len(), limit);

    let created = crate::profiles::operations::Prepared::create("req-root", "Work")
        .unwrap()
        .with_root(&padded)
        .unwrap();
    assert_eq!(created.root().as_deref(), Some(exact.as_str()));
    assert!(
        crate::profiles::operations::Prepared::create("req-root", "Work")
            .unwrap()
            .with_root(&over)
            .is_err()
    );

    let start = Start::Code {
        code: "eyJ2IjoxLCJwcm9maWxlX2lkIjoiYzBmZmVlIn0".into(),
    };
    let joined = Request::join_in(JOIN, &start, Some(&padded)).unwrap();
    assert_eq!(
        value(joined.bytes(Action::Join).unwrap())["join"]["root"],
        exact
    );
    assert!(Request::join_in(JOIN, &start, Some(&over)).is_err());
}
