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
        "github-identity-home" => include_str!("fixtures/github-identity-home.json"),
        "github-identity-home-unset" => include_str!("fixtures/github-identity-home-unset.json"),
        "github-identity-member" => include_str!("fixtures/github-identity-member.json"),
        "github-identity-set-author" => include_str!("fixtures/github-identity-set-author.json"),
        "github-identity-set-pat" => include_str!("fixtures/github-identity-set-pat.json"),
        "github-identity-set-default" => include_str!("fixtures/github-identity-set-default.json"),
        "agent-github" => include_str!("fixtures/agent-github.json"),
        "agent-github-set" => include_str!("fixtures/agent-github-set.json"),
        "stream-github-identity-changed" => {
            include_str!("fixtures/stream-github-identity-changed.json")
        }
        "stream-github-identity-changed-profile" => {
            include_str!("fixtures/stream-github-identity-changed-profile.json")
        }
        "github-identity-signin-available" => {
            include_str!("fixtures/github-identity-signin-available.json")
        }
        "github-identity-signin-unavailable" => {
            include_str!("fixtures/github-identity-signin-unavailable.json")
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
            author: None,
            pat: None,
            editable_here: None,
            home: None,
            sign_in_available: None,
            supported_token_kinds: Vec::new(),
            required_scopes: Vec::new(),
            fine_grained_permissions: None,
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
            author: None,
            pat: None,
            editable_here: None,
            home: None,
            sign_in_available: None,
            supported_token_kinds: Vec::new(),
            required_scopes: Vec::new(),
            fine_grained_permissions: None,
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
            author: None,
            pat: None,
            editable_here: None,
            home: None,
            sign_in_available: None,
            supported_token_kinds: Vec::new(),
            required_scopes: Vec::new(),
            fine_grained_permissions: None,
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

/// The request's body, as JSON.
fn body(request: &str) -> Json {
    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[test]
fn the_author_and_token_are_read_and_changed_on_the_identity_routes() {
    let (connection, server) = served(vec![
        (200, json("github-identity-home")),
        (200, json("github-identity-home-unset")),
        (200, json("github-identity-member")),
        (200, json("github-identity-home")),
        (200, json("github-identity-home-unset")),
        (200, json("github-identity-home")),
        (200, json("github-identity-home-unset")),
    ]);
    let home = connection.github_identity().unwrap();
    assert_eq!(
        home.author,
        Some(Author {
            name: "Ada Example".into(),
            email: "ada@example.com".into(),
        })
    );
    assert_eq!(
        home.pat,
        Some(Pat {
            present: true,
            set_at: Some("2026-12-18T09:30:00Z".into()),
        })
    );
    assert_eq!(home.editable_here, Some(true));
    let unset = connection.github_identity().unwrap();
    assert_eq!(unset.author, None);
    assert_eq!(
        unset.pat,
        Some(Pat {
            present: false,
            set_at: None,
        })
    );
    // Another machine reads the same, and is told where it is changed.
    let member = connection.github_identity().unwrap();
    assert_eq!((&member.author, &member.pat), (&home.author, &home.pat));
    assert_eq!(member.editable_here, Some(false));
    assert_eq!(member.home.unwrap().name.as_deref(), Some("laptop"));
    // Neither half of an author, nor a token, is sent empty.
    assert!(connection.set_github_author("Ada Example", " ").is_err());
    assert!(connection.set_github_pat(" ").is_err());
    connection
        .set_github_author(" Ada Example ", "ada@example.com")
        .unwrap();
    connection.clear_github_author().unwrap();
    connection
        .set_github_pat("ghp_test-fixture-not-real\n")
        .unwrap();
    connection.clear_github_pat().unwrap();
    let requests = server.join().unwrap();
    let sent = &requests[requests.len() - 4..];
    assert!(sent[0].starts_with("PUT /api/github/identity/author HTTP/1.1\r\n"));
    assert_eq!(body(&sent[0]), json("github-identity-set-author"));
    assert!(sent[1].starts_with("DELETE /api/github/identity/author HTTP/1.1\r\n"));
    assert!(sent[2].starts_with("PUT /api/github/identity/pat HTTP/1.1\r\n"));
    assert_eq!(body(&sent[2]), json("github-identity-set-pat"));
    assert!(sent[3].starts_with("DELETE /api/github/identity/pat HTTP/1.1\r\n"));
}

#[test]
fn sign_in_availability_and_token_guidance_decode_from_core_fixtures() {
    let available: Identity =
        serde_json::from_str(fixture("github-identity-signin-available")).unwrap();
    assert_eq!(available.sign_in_available, Some(true));
    assert_eq!(
        available.supported_token_kinds,
        vec![TokenKind::Classic, TokenKind::FineGrained]
    );
    assert_eq!(
        available.required_scopes,
        vec!["repo", "read:org", "workflow", "read:project"]
    );
    let fg = available
        .fine_grained_permissions
        .as_ref()
        .expect("fine_grained_permissions");
    assert_eq!(
        fg.repository,
        BTreeMap::from([
            ("issues".into(), "write".into()),
            ("metadata".into(), "read".into()),
            ("pull_requests".into(), "read".into()),
            ("statuses".into(), "read".into()),
        ])
    );
    assert!(fg.account.is_empty());

    let unavailable: Identity =
        serde_json::from_str(fixture("github-identity-signin-unavailable")).unwrap();
    assert_eq!(unavailable.sign_in_available, Some(false));
    assert_eq!(
        unavailable.supported_token_kinds,
        available.supported_token_kinds
    );
    assert_eq!(unavailable.required_scopes, available.required_scopes);
    assert_eq!(
        unavailable.fine_grained_permissions,
        available.fine_grained_permissions
    );

    // Missing sign_in_available means unknown (None), never false; unknown token kinds keep their name.
    let mut custom = json("github-identity-signin-unavailable");
    custom.as_object_mut().unwrap().remove("sign_in_available");
    custom["supported_token_kinds"] = serde_json::json!(["classic", "org_scoped"]);
    let decoded: Identity = serde_json::from_value(custom).unwrap();
    assert_eq!(decoded.sign_in_available, None);
    assert_eq!(
        decoded.supported_token_kinds,
        vec![TokenKind::Classic, TokenKind::Unknown("org_scoped".into())]
    );
}
