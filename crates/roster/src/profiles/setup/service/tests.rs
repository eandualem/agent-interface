use super::*;
use serde_json::Value;

const ID: &str = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f74";
/// What Agent Interface Core 0.5.5 answers `start_service` under [`ID`].
const OLDER_CORE: &str = include_str!("../fixtures/setup-event-start-service-older-core.json");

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
fn start_service_names_nothing_but_itself_and_discovery_the_service() {
    let sent = |action| -> Value {
        serde_json::from_slice(Request::new(action, ID).unwrap().bytes()).unwrap()
    };
    assert_eq!(
        sent(Action::Start),
        json!({"schema_version": 4, "request_id": ID, "action": "start_service"})
    );
    let mut discover: Value =
        serde_json::from_str(include_str!("../fixtures/setup-discover-profiles.json")).unwrap();
    discover["request_id"] = ID.into();
    assert_eq!(sent(Action::Discover), discover);
    for id in ["", "bad id with spaces", &ID.to_uppercase()] {
        assert!(Request::new(Action::Start, id).is_err(), "{id}");
    }
}

#[test]
fn each_answer_is_read_with_the_status_and_retry_it_has() {
    let (start, discover) = (Action::Start, Action::Discover);
    for (action, answer, outcome) in [
        (
            start,
            ("completed", "service_running", "none"),
            Outcome::Answers,
        ),
        (
            start,
            ("action_required", "runtime_missing", "same_request"),
            Outcome::Stopped,
        ),
        (
            start,
            ("action_required", "service_unavailable", "same_request"),
            Outcome::Stopped,
        ),
        (
            start,
            ("action_required", "outcome_unknown", "same_request"),
            Outcome::Stopped,
        ),
        (
            start,
            ("failed", "installation_conflict", "none"),
            Outcome::Stopped,
        ),
        (
            start,
            ("failed", "installation_conflict", "same_request"),
            Outcome::Stopped,
        ),
        (
            start,
            ("failed", "installation_conflict", "new_request"),
            Outcome::Stopped,
        ),
        (
            start,
            ("failed", "operator_required", "none"),
            Outcome::Stopped,
        ),
        (
            start,
            ("failed", "setup_failed", "same_request"),
            Outcome::Stopped,
        ),
        (
            start,
            ("failed", "invalid_request", "new_request"),
            Outcome::Stopped,
        ),
        (
            discover,
            ("completed", "discovered", "same_request"),
            Outcome::Answers,
        ),
        (
            discover,
            ("failed", "discovery_unavailable", "new_request"),
            Outcome::Answers,
        ),
        // Without a login service to start, 0.5.5 asks for a new request and
        // says how to start one.
        (
            discover,
            ("action_required", "service_unavailable", "new_request"),
            Outcome::Stopped,
        ),
        // One this app doesn't know is setup's to explain.
        (start, ("paused", "new_code", "later"), Outcome::Stopped),
    ] {
        let line = result(action.name(), answer);
        assert_eq!(read(action, &line).unwrap(), outcome, "{answer:?}");
    }
    // The profiles it lists on the network are not read.
    let mut listed: Value =
        serde_json::from_str(include_str!("../fixtures/setup-event-discovered.json")).unwrap();
    listed["request_id"] = ID.into();
    assert_eq!(read(discover, &listed).unwrap(), Outcome::Answers);
    for (action, answer) in [
        (start, ("failed", "service_running", "none")),
        (start, ("completed", "service_running", "same_request")),
        (start, ("action_required", "service_unavailable", "none")),
        (start, ("failed", "installation_conflict", "later")),
        (discover, ("failed", "discovered", "same_request")),
        (discover, ("completed", "discovered", "new_request")),
    ] {
        let line = result(action.name(), answer);
        assert!(read(action, &line).is_err(), "{answer:?}");
    }
}

#[test]
fn only_an_older_cores_refusal_is_read_under_another_action() {
    let older: Value = serde_json::from_str(OLDER_CORE).unwrap();
    assert_eq!(read(Action::Start, &older).unwrap(), Outcome::OlderCore);
    // What it says is for people and may change.
    let mut reworded = older.clone();
    reworded["message"] = "".into();
    assert_eq!(read(Action::Start, &reworded).unwrap(), Outcome::OlderCore);

    let refused = ("failed", "invalid_request", "new_request");
    for (sent, answered, answer) in [
        (Action::Discover, "validate", refused),
        (Action::Start, "discover_profiles", refused),
        (
            Action::Start,
            "validate",
            ("action_required", "invalid_request", "new_request"),
        ),
        (
            Action::Start,
            "validate",
            ("failed", "invalid_request", "same_request"),
        ),
        (
            Action::Start,
            "validate",
            ("completed", "service_running", "none"),
        ),
        (
            Action::Start,
            "validate",
            ("failed", "setup_failed", "same_request"),
        ),
        (Action::Start, "validate", ("failed", "new_code", "none")),
    ] {
        assert!(
            read(sent, &result(answered, answer)).is_err(),
            "{answered} {answer:?}"
        );
    }
    // Another request's refusal is no answer to this one.
    let mut foreign = older;
    foreign["request_id"] = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f99".into();
    assert!(read(Action::Start, &foreign).is_err());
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
