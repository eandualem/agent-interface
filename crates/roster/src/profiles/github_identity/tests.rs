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
