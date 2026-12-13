use super::*;
use crate::profiles::secrets::tests::served;
use serde_json::Value as Json;

/// Agent Interface Core's own fixtures, copied byte for byte from its protocol
/// crate.
fn fixture(name: &str) -> &'static str {
    match name {
        "github-identity" => include_str!("fixtures/github-identity.json"),
        "github-identity-personal" => include_str!("fixtures/github-identity-personal.json"),
        "github-identity-none" => include_str!("fixtures/github-identity-none.json"),
        "github-identity-set-default" => include_str!("fixtures/github-identity-set-default.json"),
        "agent-github" => include_str!("fixtures/agent-github.json"),
        "agent-github-set" => include_str!("fixtures/agent-github-set.json"),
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
            app_state: None,
            bot_login: None,
            problem: None,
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
            app_state: None,
            bot_login: None,
            problem: None,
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
            app_state: None,
            bot_login: None,
            problem: None,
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
fn the_apps_state_reads_beside_whether_it_is_ready() {
    let read = |text: &str| serde_json::from_str::<Identity>(text).unwrap();
    let connected = read(include_str!("fixtures/github-identity-connected.json"));
    assert_eq!(connected.app_state, Some(AppState::Connected));
    assert_eq!(connected.bot_login.as_deref(), Some("example-helper[bot]"));
    for (text, state, code) in [
        (
            include_str!("fixtures/github-identity-suspended.json"),
            AppState::Suspended,
            "app_suspended",
        ),
        (
            include_str!("fixtures/github-identity-uninstalled.json"),
            AppState::Uninstalled,
            "app_uninstalled",
        ),
        (
            include_str!("fixtures/github-identity-unknown.json"),
            AppState::Unknown,
            "verification_failed",
        ),
    ] {
        let identity = read(text);
        assert!(!identity.app_ready);
        assert_eq!(identity.app_state, Some(state));
        assert_eq!(identity.problem.unwrap().code, code);
    }
    // Older replies leave it out.
    assert_eq!(read(fixture("github-identity")).app_state, None);
    let setup: Json = serde_json::from_str(include_str!(
        "../github_setup/fixtures/stream-github-bot-setup-changed.json"
    ))
    .unwrap();
    assert_eq!(
        change(
            setup["event"].as_str().unwrap().as_bytes(),
            setup["data"].to_string().as_bytes()
        ),
        Some(Changed::Setup)
    );
}
