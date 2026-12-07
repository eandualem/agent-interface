use super::*;
use crate::profiles::secrets::tests::served;
use serde_json::Value as Json;

/// Agent Backbone's own fixtures, copied byte for byte from its protocol
/// crate.
fn fixture(name: &str) -> &'static str {
    match name {
        "github-identity" => include_str!("fixtures/github-identity.json"),
        "github-identity-personal" => include_str!("fixtures/github-identity-personal.json"),
        "github-identity-none" => include_str!("fixtures/github-identity-none.json"),
        "github-identity-set-default" => include_str!("fixtures/github-identity-set-default.json"),
        "agent-github" => include_str!("fixtures/agent-github.json"),
        "agent-github-set" => include_str!("fixtures/agent-github-set.json"),
        "agents" => include_str!("fixtures/agents.json"),
        "stream-github-identity-changed" => {
            include_str!("fixtures/stream-github-identity-changed.json")
        }
        "stream-github-identity-changed-profile" => {
            include_str!("fixtures/stream-github-identity-changed-profile.json")
        }
        _ => unreachable!("no fixture {name}"),
    }
}

fn json(name: &str) -> Json {
    serde_json::from_str(fixture(name)).unwrap()
}

/// A request's body, as JSON.
fn body(request: &str) -> Json {
    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[test]
fn the_default_reads_as_each_fixture_has_it() {
    let (connection, server) = served(vec![
        (200, json("github-identity")),
        (200, json("github-identity-personal")),
        (200, json("github-identity-none")),
    ]);
    assert_eq!(
        connection.github_identity(),
        Ok(Identity {
            default_mode: Some(Mode::Bot),
            default_choice: Choice::Auto,
            personal_token_stored: true,
            app_ready: true,
            can_change_default: true,
        })
    );
    // Personal chosen with no token: the choice stands without its
    // credential.
    assert_eq!(
        connection.github_identity(),
        Ok(Identity {
            default_mode: Some(Mode::Personal),
            default_choice: Choice::Personal,
            personal_token_stored: false,
            app_ready: false,
            can_change_default: true,
        })
    );
    // Neither credential, as an agent sees it: no mode, and no change.
    assert_eq!(
        connection.github_identity(),
        Ok(Identity {
            default_mode: None,
            default_choice: Choice::Auto,
            personal_token_stored: false,
            app_ready: false,
            can_change_default: false,
        })
    );
    let requests = server.join().unwrap();
    for request in &requests[1..] {
        assert!(request.starts_with("GET /api/github/identity HTTP/1.1\r\n"));
    }
    // A mode left out, or one this version does not know, reads as none
    // and unknown, and the rest stays readable.
    let mut without = json("github-identity");
    without.as_object_mut().unwrap().remove("default_mode");
    let read = serde_json::from_value::<Identity>(without).unwrap();
    assert_eq!(read.default_mode, None);
    let mut unknown = json("github-identity");
    unknown["default_mode"] = "team".into();
    unknown["default_choice"] = "team".into();
    let read = serde_json::from_value::<Identity>(unknown).unwrap();
    assert_eq!(
        (read.default_mode, read.default_choice),
        (Some(Mode::Unknown), Choice::Unknown)
    );
}

#[test]
fn the_default_is_set_with_the_fixtures_body_on_its_own_route() {
    let (connection, server) = served(vec![(200, json("github-identity-personal"))]);
    let identity = connection.set_github_default(Choice::Personal).unwrap();
    assert_eq!(identity.default_choice, Choice::Personal);
    let requests = server.join().unwrap();
    // The route the identity read names, and the fixture's body.
    let route = json("github-identity")["set_default"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(requests[1].starts_with(&format!("{route} HTTP/1.1\r\n")));
    assert_eq!(body(&requests[1]), json("github-identity-set-default"));
    // Each choice is sent as Backbone names it.
    for (choice, word) in [
        (Choice::Auto, "auto"),
        (Choice::Bot, "bot"),
        (Choice::Personal, "personal"),
    ] {
        assert_eq!(
            serde_json::to_value(choice).unwrap(),
            Json::String(word.into())
        );
    }
}

#[test]
fn an_agent_is_set_apart_and_returned_to_the_default_on_the_routes_it_lists() {
    let mut cleared = json("agent-github");
    cleared["mode"] = "bot".into();
    cleared["source"] = "default".into();
    let (connection, server) = served(vec![(200, json("agent-github")), (200, cleared)]);
    assert_eq!(
        connection.set_agent_github("builder", Some(Mode::Personal)),
        Ok(AgentGitHub {
            mode: Mode::Personal,
            source: Source::Override,
        })
    );
    assert_eq!(
        connection.set_agent_github("builder", None),
        Ok(AgentGitHub {
            mode: Mode::Bot,
            source: Source::Default,
        })
    );
    let requests = server.join().unwrap();
    let listed = json("agent-github");
    let (set, clear) = (
        listed["set"].as_str().unwrap(),
        listed["clear"].as_str().unwrap(),
    );
    assert!(requests[1].starts_with(&format!("{set} HTTP/1.1\r\n")));
    assert_eq!(body(&requests[1]), json("agent-github-set"));
    assert!(requests[2].starts_with(&format!("{clear} HTTP/1.1\r\n")));
    assert!(requests[2].ends_with("\r\n\r\n"), "a clear has no body");
    assert_eq!(requests.len(), 3);
}

#[test]
fn a_refusal_keeps_backbones_message_and_nothing_unknown_is_sent() {
    let refusal = serde_json::json!({"detail": {
        "code": "outside_authority",
        "message": "Only the owner may set who an agent acts as on GitHub.",
        "action": "agent.github_identity"
    }});
    let (connection, server) = served(vec![(403, refusal.clone()), (403, refusal)]);
    let refused = Failure::Refused {
        code: "outside_authority".into(),
        message: "Only the owner may set who an agent acts as on GitHub.".into(),
    };
    assert_eq!(
        connection.set_agent_github("builder", Some(Mode::Bot)),
        Err(refused.clone())
    );
    assert_eq!(
        connection
            .set_github_default(Choice::Bot)
            .map(|identity| identity.default_choice),
        Err(refused)
    );
    assert_eq!(
        connection.set_agent_github("builder", Some(Mode::Unknown)),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        connection.set_agent_github("../other", None),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        connection.set_github_default(Choice::Unknown),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(server.join().unwrap().len(), 3);
}

#[test]
fn an_agent_carries_its_github_only_while_the_profile_has_a_credential() {
    let (connection, server) = served(vec![
        (200, json("agents")),
        (200, serde_json::json!({"items": []})),
    ]);
    let overview = connection.access_overview().unwrap();
    server.join().unwrap();
    let github: Vec<_> = overview
        .agents
        .iter()
        .map(|agent| (agent.name.as_str(), agent.github))
        .collect();
    assert_eq!(
        github,
        [
            (
                "worker",
                Some(AgentGitHub {
                    mode: Mode::Bot,
                    source: Source::Default,
                })
            ),
            ("reviewer", None),
        ]
    );
}

#[test]
fn a_frame_names_the_agent_whose_mode_changed_or_the_profile() {
    let data = |name: &str| json(name)["data"].to_string();
    for (name, expected) in [
        (
            "stream-github-identity-changed",
            Changed::Agent("builder".into()),
        ),
        ("stream-github-identity-changed-profile", Changed::Profile),
    ] {
        let frame = json(name);
        let kind = frame["event"].as_str().unwrap();
        assert_eq!(
            change(kind.as_bytes(), data(name).as_bytes()),
            Some(expected)
        );
    }
    assert_eq!(change(b"resync", b"{}"), Some(Changed::Read));
    assert_eq!(change(b"hello", b"{}"), Some(Changed::Read));
    assert_eq!(
        change(b"github.identity.changed", b"not json"),
        Some(Changed::Read)
    );
    assert_eq!(change(b"agent.changed", b"{}"), None);
}
