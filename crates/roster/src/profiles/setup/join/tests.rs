use super::*;
use serde_json::{Value, json};

const DISCOVER: &str = include_str!("../fixtures/setup-discover-profiles.json");
const DISCOVERED: &str = include_str!("../fixtures/setup-event-discovered.json");
const JOIN_NUMBER: &str = include_str!("../fixtures/setup-join-profile-discovery.json");
const JOIN_CODE: &str = include_str!("../fixtures/setup-join-profile-code.json");
const CANCEL: &str = include_str!("../fixtures/setup-cancel-join-profile.json");
const CONFIRMATION: &str = include_str!("../fixtures/setup-event-confirmation-required.json");
const APPROVAL: &str = include_str!("../fixtures/setup-event-approval-required.json");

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

fn by_number() -> Request {
    Request::join(
        JOIN,
        &Start::Number {
            profile_id: "1a2b3c4d5e6f".into(),
            home: HOME.into(),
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
fn requests_are_the_fixtures_exactly() {
    let discover = Request::discover("019a8f3e7c2b7d4e9a1f2b3c4d5e6f73").unwrap();
    assert_eq!(
        value(discover.bytes(Action::Discover).unwrap()),
        value(DISCOVER.as_bytes())
    );
    assert_eq!(discover.bytes(Action::Cancel), None);
    let number = by_number();
    assert_eq!(
        value(number.bytes(Action::Join).unwrap()),
        value(JOIN_NUMBER.as_bytes())
    );
    assert_eq!(
        value(number.bytes(Action::Cancel).unwrap()),
        value(CANCEL.as_bytes())
    );
    let code = Request::join(
        "019a8f3e7c2b7d4e9a1f2b3c4d5e6f71",
        &Start::Code {
            code: "bbj1-placeholder".into(),
        },
    )
    .unwrap();
    assert_eq!(
        value(code.bytes(Action::Join).unwrap()),
        value(JOIN_CODE.as_bytes())
    );
}

#[test]
fn refuses_requests_the_contract_does_not_take() {
    let home = |home: &str| Start::Number {
        profile_id: "1a2b3c4d5e6f".into(),
        home: home.into(),
    };
    for start in [
        home("short"),
        home(&HOME.to_uppercase()),
        Start::Code { code: "".into() },
        Start::Code {
            code: "with space".into(),
        },
    ] {
        assert!(Request::join(JOIN, &start).is_err());
    }
    assert!(Request::join("not-a-uuid", &home(HOME)).is_err());
    assert!(Request::discover("019a8f3e7c2b6d4e9a1f2b3c4d5e6f72").is_err());
}

#[test]
fn reads_the_profiles_open_for_joining() {
    let request = Request::discover("019a8f3e7c2b7d4e9a1f2b3c4d5e6f73").unwrap();
    let Outcome::Discovered(profiles) =
        outcome(&request, Action::Discover, &line(DISCOVERED)).unwrap()
    else {
        panic!("not discovered");
    };
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].profile_name, "Team");
    assert_eq!(profiles[0].home, HOME);
}

#[test]
fn the_number_waits_for_confirmation_then_for_the_owner() {
    let request = by_number();
    let confirm = outcome(&request, Action::Join, &line(CONFIRMATION)).unwrap();
    let approve = outcome(&request, Action::Join, &line(APPROVAL)).unwrap();
    let Outcome::ConfirmNumber(pending) = confirm else {
        panic!("not a confirmation");
    };
    assert_eq!(pending.number, "042137");
    assert_eq!(pending.join_id, JOIN);
    assert_eq!(pending.exchange, "019a8f3e7c2b7d4e9a1f2b3c4d5e6f90");
    assert!(matches!(approve, Outcome::AwaitApproval(_)));
}

#[test]
fn a_number_for_another_join_or_not_six_digits_poisons_the_run() {
    let request = by_number();
    for (from, to) in [
        (
            "\"join_id\": \"019a8f3e7c2b7d4e9a1f2b3c4d5e6f72\"",
            "\"join_id\": \"019a8f3e7c2b7d4e9a1f2b3c4d5e6f00\"",
        ),
        ("\"number\": \"042137\"", "\"number\": \"42137\""),
        (
            "\"exchange\": \"019a8f3e7c2b7d4e9a1f2b3c4d5e6f90\"",
            "\"exchange\": \"x\"",
        ),
    ] {
        assert!(CONFIRMATION.contains(from));
        let changed = CONFIRMATION.replace(from, to);
        assert!(outcome(&request, Action::Join, &line(&changed)).is_err());
    }
}

#[test]
fn reads_each_ending_of_a_join() {
    let request = by_number();
    let profile = json!({"profile_id": "1a2b3c4d5e6f", "profile_name": "Team"});
    let joined = json!({"backbone_dir": "/b", "profile": {"profile_id": "1a2b3c4d5e6f"}, "service_state": "running", "health": "ok"});
    let not_served =
        json!({"backbone_dir": "/b", "profile": null, "service_state": "running", "health": "ok"});
    let cancelled = json!({"cancelled_request_id": JOIN, "can_start_new_request": true});
    for (status, code, retry, data, expected) in [
        (
            "completed",
            "joined",
            "none",
            joined,
            Outcome::Joined { served: true },
        ),
        (
            "completed",
            "joined",
            "none",
            not_served,
            Outcome::Joined { served: false },
        ),
        (
            "failed",
            "join_denied",
            "new_request",
            profile.clone(),
            Outcome::Denied,
        ),
        (
            "failed",
            "join_expired",
            "new_request",
            profile,
            Outcome::Expired,
        ),
        (
            "failed",
            "join_failed",
            "new_request",
            json!({"reason": "code_used"}),
            Outcome::Failed {
                reason: "code_used".into(),
            },
        ),
        (
            "failed",
            "join_cancelled",
            "new_request",
            cancelled,
            Outcome::Cancelled,
        ),
        (
            "failed",
            "pro_required",
            "none",
            json!({"feature": "machines"}),
            Outcome::ProRequired {
                feature: "machines".into(),
            },
        ),
        (
            "failed",
            "service_unavailable",
            "same_request",
            json!({}),
            Outcome::Other,
        ),
    ] {
        assert_eq!(
            outcome(
                &request,
                Action::Join,
                &result("join_profile", status, code, retry, data)
            )
            .unwrap(),
            expected,
            "{code}"
        );
    }
}

#[test]
fn reads_each_answer_to_a_cancellation() {
    let request = by_number();
    let cancelled = json!({"cancelled_request_id": JOIN, "can_start_new_request": true});
    for (status, code, retry, data, expected) in [
        (
            "completed",
            "join_cancelled",
            "new_request",
            cancelled,
            Outcome::Cancelled,
        ),
        (
            "completed",
            "joined",
            "none",
            json!({"backbone_dir": "/b", "profile": null, "service_state": "running", "health": "ok"}),
            Outcome::Joined { served: false },
        ),
        (
            "failed",
            "join_failed",
            "new_request",
            json!({"reason": "pro_required"}),
            Outcome::ProRequired {
                feature: "machines".into(),
            },
        ),
        (
            "action_required",
            "outcome_unknown",
            "same_request",
            json!({}),
            Outcome::Other,
        ),
    ] {
        assert_eq!(
            outcome(
                &request,
                Action::Cancel,
                &result("cancel_join_profile", status, code, retry, data)
            )
            .unwrap(),
            expected,
            "{code}"
        );
    }
    // A cancellation of another request confirms nothing.
    let other = json!({"cancelled_request_id": "019a8f3e7c2b7d4e9a1f2b3c4d5e6f00", "can_start_new_request": true});
    assert!(
        outcome(
            &request,
            Action::Cancel,
            &result(
                "cancel_join_profile",
                "completed",
                "join_cancelled",
                "new_request",
                other
            )
        )
        .is_err()
    );
}

#[test]
fn a_result_of_another_action_or_request_poisons_the_run() {
    let request = by_number();
    let foreign = result("first_agent", "completed", "joined", "none", json!({}));
    assert!(outcome(&request, Action::Join, &foreign).is_err());
    let other_request = String::from_utf8(line(APPROVAL)).unwrap().replace(
        &format!("\"request_id\":\"{JOIN}\""),
        "\"request_id\":\"019a8f3e7c2b7d4e9a1f2b3c4d5e6f00\"",
    );
    assert!(outcome(&request, Action::Join, other_request.as_bytes()).is_err());
}

#[test]
fn a_known_code_with_the_wrong_status_retry_or_data_poisons_the_run() {
    let request = by_number();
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
fn a_number_for_another_profile_poisons_the_run() {
    let request = Request::join(
        JOIN,
        &Start::Number {
            profile_id: "0a0b0c0d0e0f".into(),
            home: HOME.into(),
        },
    )
    .unwrap();
    assert!(outcome(&request, Action::Join, &line(CONFIRMATION)).is_err());
}

#[test]
fn a_joined_result_without_its_fields_or_a_transient_one_with_another_retry_poisons_the_run() {
    let request = by_number();
    for (status, code, retry, data) in [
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
            "{code} {retry}"
        );
    }
}

#[test]
fn reads_backbones_result_fixtures() {
    let request = by_number();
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
    assert!(matches!(failed, Outcome::Failed { .. }), "{failed:?}");
}
