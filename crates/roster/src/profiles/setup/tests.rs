use super::*;

/// The service's own fixtures, copied byte for byte.
fn service(name: &str) -> Value {
    serde_json::from_str(match name {
        "first_agent" => include_str!("fixtures/setup-first-agent.json"),
        "orchestrator" => include_str!("fixtures/setup-first-agent-orchestrator.json"),
        "cancel" => include_str!("fixtures/setup-cancel-first-agent.json"),
        "step" => include_str!("fixtures/setup-event-step.json"),
        "result" => include_str!("fixtures/setup-event-result.json"),
        "sandbox_unavailable" => include_str!("fixtures/setup-event-sandbox-unavailable.json"),
        _ => unreachable!("{name}"),
    })
    .unwrap()
}
/// A first agent's result for the service's first-agent fixture, built here
/// from the setup guide's `data` table: the service has no fixture of one.
pub(super) fn ready() -> Value {
    serde_json::from_str(include_str!("fixtures/first-agent-result.json")).unwrap()
}
/// The request ID of the service's first-agent fixture.
pub(super) const ID: &str = "019a8f3f1a2b7c3d8e4f5a6b7c8d9e0f";
const PROFILE: &str = "0a1b2c3d4e5f";
/// The profile the service's fixtures name, as the Rust service lists it.
fn served() -> Profile {
    let entry = json!({
        "state": "serving", "protocol_version": 2, "backbone_version": "0.2.0",
        "profile_id": PROFILE, "display_name": "Work",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"}, "home": true,
        "socket": "/run/profile/api.sock", "tmux_socket": "/run/profile/tmux.sock",
        "credential_reference": {"type": "socket"}
    });
    Profile::parse(&serde_json::to_vec(&entry).unwrap()).unwrap()
}
/// The choices the service's first-agent fixture holds.
pub(super) fn guide() -> Agent {
    Agent {
        name: "guide".into(),
        directory: "/home/user/projects/site".into(),
        create_directory: true,
        runtime: "codex".into(),
        model: None,
        brief: Brief::Template {
            template: TEMPLATE.into(),
        },
        orchestrator: false,
    }
}
pub(super) fn prepared(agent: Agent) -> Prepared {
    Prepared::first_agent(ID, &served(), agent, true).unwrap()
}

#[test]
fn the_body_is_the_services_fixture_and_its_cancellation_changes_only_the_action() {
    let prepared = prepared(guide());
    for (action, fixture) in [
        (Action::FirstAgent, "first_agent"),
        (Action::CancelFirstAgent, "cancel"),
    ] {
        let body: Value = serde_json::from_slice(prepared.bytes(action)).unwrap();
        assert_eq!(body, service(fixture));
    }
    assert_eq!(prepared.profile_id(), PROFILE);
}

#[test]
fn a_key_said_twice_at_any_depth_is_refused_read_or_not() {
    for twice in [
        r#"{"a":1,"a":1}"#,
        r#"{"data":{"more":{"x":1,"x":2}}}"#,
        r#"{"data":[{"x":[{"y":1,"y":1}]}]}"#,
    ] {
        assert!(!super::unique_keys(twice.as_bytes()), "{twice}");
    }
    for once in [
        r#"{"a":{"a":1},"b":[{"a":1},{"a":2}]}"#,
        r#"[1,"x",null,1.5]"#,
    ] {
        assert!(super::unique_keys(once.as_bytes()), "{once}");
    }
    assert!(!super::unique_keys(br#"{"a":1} {"#));
    // In data the app doesn't read, too.
    let mut deep = ready();
    deep["data"]["more"] = json!({"x": 1});
    let twice =
        serde_json::to_string(&deep)
            .unwrap()
            .replacen("\"more\":{", "\"more\":{\"x\":2,", 1);
    let mut stream = prepared(guide()).stream(Action::FirstAgent);
    assert!(stream.push(format!("{twice}\n").as_bytes()).is_err());
}

#[test]
fn a_machine_that_cannot_sandbox_the_tool_is_read_as_setups_refusal() {
    let mut refused = service("sandbox_unavailable");
    refused["request_id"] = ID.into();
    let mut stream = prepared(guide()).stream(Action::FirstAgent);
    let events = stream.push(format!("{refused}\n").as_bytes()).unwrap();
    assert_eq!(events.len(), 1);
    let event = stream.finish().unwrap();
    assert_eq!(
        (
            event.status.as_str(),
            event.code.as_deref(),
            event.retry.as_deref(),
            event.message.as_deref(),
            event.ready_agent,
        ),
        (
            "action_required",
            Some("sandbox_unavailable"),
            Some("new_request"),
            Some("the agent's machine cannot sandbox codex: no seatbelt"),
            None,
        )
    );
}
