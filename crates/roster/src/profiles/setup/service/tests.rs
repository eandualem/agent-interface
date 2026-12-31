use super::*;
use serde_json::Value;

const ID: &str = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f74";

fn result(action: &str, (status, code, retry): (&str, &str, &str)) -> Value {
    json!({
        "schema_version": 4, "request_id": ID, "seq": 3, "type": "result",
        "action": action, "status": status, "code": code,
        "message": "the service's words", "data": {},
        "completed_steps": ["preflight", "service"], "retry": retry,
    })
}

fn read(action: Action, line: &Value) -> Result<Outcome, Error> {
    let mut stream = Request::new(action, ID)?.stream();
    stream.push(format!("{line}\n").as_bytes())?;
    Ok(stream.finish()?.outcome.unwrap())
}

#[test]
fn start_service_names_nothing_but_itself() {
    let sent = |action| -> Value {
        serde_json::from_slice(Request::new(action, ID).unwrap().bytes()).unwrap()
    };
    assert_eq!(
        sent(Action::Start),
        json!({"schema_version": 4, "request_id": ID, "action": "start_service"})
    );
    for id in ["", "bad id with spaces", &ID.to_uppercase()] {
        assert!(Request::new(Action::Start, id).is_err(), "{id}");
    }
}

#[test]
fn each_answer_is_read_with_the_status_and_retry_it_has() {
    for (answer, outcome) in [
        (("completed", "service_running", "none"), Outcome::Answers),
        (
            ("action_required", "runtime_missing", "same_request"),
            Outcome::Stopped,
        ),
        (
            ("action_required", "service_unavailable", "same_request"),
            Outcome::Stopped,
        ),
        (
            ("action_required", "outcome_unknown", "same_request"),
            Outcome::Stopped,
        ),
        (
            ("failed", "installation_conflict", "none"),
            Outcome::Stopped,
        ),
        (
            ("failed", "installation_conflict", "same_request"),
            Outcome::Stopped,
        ),
        (
            ("failed", "installation_conflict", "new_request"),
            Outcome::Stopped,
        ),
        (("failed", "operator_required", "none"), Outcome::Stopped),
        (("failed", "setup_failed", "same_request"), Outcome::Stopped),
        (
            ("failed", "invalid_request", "new_request"),
            Outcome::Stopped,
        ),
        // One this app doesn't know is setup's to explain.
        (("paused", "new_code", "later"), Outcome::Stopped),
    ] {
        let line = result(Action::Start.name(), answer);
        assert_eq!(read(Action::Start, &line).unwrap(), outcome, "{answer:?}");
    }
    for answer in [
        ("failed", "service_running", "none"),
        ("completed", "service_running", "same_request"),
        ("action_required", "service_unavailable", "none"),
        ("failed", "installation_conflict", "later"),
    ] {
        let line = result(Action::Start.name(), answer);
        assert_eq!(
            read(Action::Start, &line),
            Err(Error::Invalid),
            "{answer:?}"
        );
    }
}

#[test]
fn mismatched_action_or_foreign_request_is_invalid() {
    let refused = ("failed", "invalid_request", "new_request");
    for (answered, answer) in [
        ("validate", refused),
        ("discover_profiles", refused),
        (
            "validate",
            ("action_required", "invalid_request", "new_request"),
        ),
        ("validate", ("completed", "service_running", "none")),
    ] {
        assert_eq!(
            read(Action::Start, &result(answered, answer)),
            Err(Error::Invalid),
            "{answered} {answer:?}"
        );
    }
    // Another request's result is no answer to this one.
    let mut foreign = result("start_service", refused);
    foreign["request_id"] = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f99".into();
    assert_eq!(read(Action::Start, &foreign), Err(Error::Invalid));
}

#[test]
fn progress_is_followed_until_the_one_result() {
    let mut stream = Request::new(Action::Start, ID).unwrap().stream();
    let step = json!({
        "schema_version": 4, "request_id": ID, "seq": 1,
        "type": "step", "step": "service", "status": "running",
    });
    let events = stream.push(format!("{step}\n").as_bytes()).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].outcome, None);
    let done = result("start_service", ("completed", "service_running", "none"));
    stream.push(format!("{done}\n").as_bytes()).unwrap();
    assert!(stream.push(format!("{done}\n").as_bytes()).is_err());

    // Progress alone is no result.
    let mut stream = Request::new(Action::Start, ID).unwrap().stream();
    stream.push(format!("{step}\n").as_bytes()).unwrap();
    assert!(stream.finish().is_err());
}
