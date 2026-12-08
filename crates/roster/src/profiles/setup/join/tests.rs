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
        "schema_version": 3, "request_id": JOIN, "seq": 7, "type": "result",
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
            json!({"backbone_dir": "/b", "profile": "x"}),
        ),
        (
            "failed",
            "joined",
            "none",
            json!({"backbone_dir": "/b", "profile": null}),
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
            json!({"backbone_dir": "", "profile": null}),
        ),
        (
            "completed",
            "joined",
            "none",
            json!({"backbone_dir": "/b", "profile": {"profile_id": "0a0b0c0d0e0f"}}),
        ),
        (
            "completed",
            "joined",
            "none",
            json!({"backbone_dir": "/b", "profile": null}),
        ),
        (
            "completed",
            "joined",
            "none",
            json!({"backbone_dir": "/b", "profile": {}, "service_state": "running", "health": "ok"}),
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
fn reads_backbones_result_fixtures() {
    let request = from_discovery();
    for (action, fixture, expected) in [
        (
            Action::Join,
            include_str!("../fixtures/setup-event-joined.json"),
            Outcome::Joined { served: true },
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
