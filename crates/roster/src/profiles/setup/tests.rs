use super::*;

/// The service's own fixtures, copied byte for byte.
fn service(name: &str) -> Value {
    serde_json::from_str(match name {
        "first_agent" => include_str!("fixtures/setup-first-agent.json"),
        "unsandboxed" => include_str!("fixtures/setup-first-agent-unsandboxed.json"),
        "cancel" => include_str!("fixtures/setup-cancel-first-agent.json"),
        "sandbox_unavailable" => include_str!("fixtures/setup-event-sandbox-unavailable.json"),
        "tool_unusable" => include_str!("fixtures/setup-event-tool-unusable.json"),
        "account_required" => include_str!("fixtures/setup-event-account-required.json"),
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
        "state": "serving", "protocol_version": 2, "core_version": "0.2.0",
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
        mode: Mode::Sandboxed,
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
fn an_unsandboxed_agent_is_the_services_fixture_and_restores_as_it_was_saved() {
    let mut expected = service("unsandboxed");
    expected["request_id"] = ID.into();
    let prepared = prepared(Agent {
        mode: Mode::Unsandboxed,
        ..guide()
    });
    let body: Value = serde_json::from_slice(prepared.bytes(Action::FirstAgent)).unwrap();
    assert_eq!(body, expected);
    let restored = Prepared::restore(&prepared.checkpoint().unwrap()).unwrap();
    for action in [Action::FirstAgent, Action::CancelFirstAgent] {
        assert_eq!(restored.bytes(action), prepared.bytes(action));
    }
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

#[test]
fn a_tool_in_the_sandboxs_way_is_known_by_its_reason_and_its_code_alone() {
    let read = |mut refused: Value| {
        refused["request_id"] = ID.into();
        let mut stream = prepared(guide()).stream(Action::FirstAgent);
        stream.push(format!("{refused}\n").as_bytes()).unwrap();
        let event = stream.finish().unwrap();
        assert_eq!(event.code.as_deref(), refused["code"].as_str());
        assert_eq!(event.message.as_deref(), refused["message"].as_str());
        event.tool_unusable
    };
    let answer = service("tool_unusable");
    assert!(read(answer.clone()));

    for reason in [json!(null), json!("a_later_word"), json!(3)] {
        let mut other = answer.clone();
        other["reason"] = reason.clone();
        assert!(!read(other), "{reason}");
    }
    // An older service gives none.
    let mut without = answer.clone();
    without.as_object_mut().unwrap().remove("reason").unwrap();
    assert!(!read(without));
    let mut other = answer;
    other["code"] = "account_required".into();
    assert!(!read(other));
}

#[test]
fn a_cli_without_a_managed_account_is_read_as_setups_refusal() {
    let mut refused = service("account_required");
    refused["request_id"] = ID.into();
    let mut stream = prepared(guide()).stream(Action::FirstAgent);
    stream.push(format!("{refused}\n").as_bytes()).unwrap();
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
            Some("account_required"),
            Some("new_request"),
            Some(
                "The agent's CLI needs a managed account on its machine. Add one in Usage \u{203a} Accounts."
            ),
            None,
        )
    );
}

#[test]
fn a_message_is_kept_without_controls_direction_or_zero_width_characters() {
    for hidden in [
        '\u{7}', '\u{1b}', '\n', '\u{85}', '\u{061c}', '\u{200b}', '\u{200c}', '\u{200d}',
        '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}',
        '\u{2060}', '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{feff}',
    ] {
        assert_eq!(
            super::one_line(&format!("a{hidden}b")),
            "a b",
            "{:x}",
            hidden as u32
        );
    }
    assert_eq!(super::one_line("  é  ok\t\tnow "), "é ok now");
    let cut = super::one_line(&"x".repeat(700));
    assert_eq!(cut.chars().count(), 600);
    assert!(cut.ends_with('\u{2026}'));
    assert_eq!(super::one_line(&"x".repeat(600)), "x".repeat(600));
    // A cut ends after a whole word.
    let words = super::one_line(&"word ".repeat(150));
    assert!(words.ends_with("word\u{2026}"), "{words}");
    assert!(words.chars().count() <= 600);
    let split = super::one_line(&format!("{} breakable", "a".repeat(595)));
    assert_eq!(split, format!("{}\u{2026}", "a".repeat(595)));
}
