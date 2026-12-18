use super::*;
use crate::profiles::github_identity::{AppState, Mode};
use crate::profiles::secrets::tests::served;
use serde_json::Value as Json;

/// Agent Interface Core's own fixtures, copied byte for byte from its protocol
/// crate.
macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("fixtures/", $name, ".json"))
    };
}

fn json(text: &str) -> Json {
    serde_json::from_str(text).unwrap()
}

fn setup(text: &str) -> Setup {
    serde_json::from_str(text).unwrap()
}

const ID: &str = "019a8880000070008000000000000002";

#[test]
fn every_attempt_fixture_reads_with_its_state() {
    for (text, state) in [
        (
            fixture!("github-bot-setup-registering"),
            SetupState::Registering,
        ),
        (
            fixture!("github-bot-setup-awaiting-installation"),
            SetupState::AwaitingInstallation,
        ),
        (
            fixture!("github-bot-setup-check-failed"),
            SetupState::AwaitingInstallation,
        ),
        (
            fixture!("github-bot-setup-pending-admin"),
            SetupState::PendingAdmin,
        ),
        (
            fixture!("github-bot-setup-choosing-installation"),
            SetupState::ChoosingInstallation,
        ),
        (
            fixture!("github-bot-setup-first-setup"),
            SetupState::ChoosingInstallation,
        ),
        (
            fixture!("github-bot-setup-existing-preview"),
            SetupState::ChoosingInstallation,
        ),
        (
            fixture!("github-bot-setup-verifying"),
            SetupState::Verifying,
        ),
        (
            fixture!("github-bot-setup-confirmed"),
            SetupState::Verifying,
        ),
        (
            fixture!("github-bot-setup-connected"),
            SetupState::Connected,
        ),
        (
            fixture!("github-bot-setup-suspended-installation"),
            SetupState::Connected,
        ),
        (fixture!("github-bot-setup-expired"), SetupState::Expired),
        (
            fixture!("github-bot-setup-restart-expired"),
            SetupState::Expired,
        ),
        (
            fixture!("github-bot-setup-cancelled"),
            SetupState::Cancelled,
        ),
        (fixture!("github-bot-setup-failed"), SetupState::Failed),
    ] {
        assert_eq!(setup(text).state, state, "{text}");
    }

    let choosing = setup(fixture!("github-bot-setup-choosing-installation"));
    let preview = choosing.preview.as_ref().unwrap();
    assert_eq!(preview.revision, 1);
    let builder = &preview.affected_agents[0];
    assert_eq!(builder.before.mode, Some(Mode::Personal));
    assert_eq!(builder.after.login.as_deref(), Some("example-helper[bot]"));
    assert_eq!(builder.uncovered_repositories, ["example-org/archive"]);
    assert_eq!(builder.unknown_repositories, ["example-org/tools"]);
    // A long list of gaps is kept whole: a preview missing some would hide a loss.
    let gaps: Vec<String> = (0..40).map(|n| format!("example-org/r{n}")).collect();
    let many: Affected = serde_json::from_value(serde_json::json!({
        "name": "builder",
        "registration_id": "019a8880000070008000000000000010",
        "before": { "mode": null, "source": "default" },
        "after": { "mode": "bot", "source": "default" },
        "uncovered_repositories": gaps
    }))
    .unwrap();
    assert_eq!(many.uncovered_repositories, gaps);
    let installation = &choosing.installations.as_deref().unwrap()[0];
    assert_eq!(installation.reference, "install-1");
    assert!(!installation.selected);
    assert_eq!(choosing.repository_checks[0].covered, Covered::Covered);
    let actions = choosing
        .permissions
        .iter()
        .find(|p| p.name == "actions")
        .unwrap();
    assert!(actions.optional && actions.requested_level.is_none());

    // One installation suspended leaves the App connected.
    let suspended = setup(fixture!("github-bot-setup-suspended-installation"));
    assert_eq!(
        suspended
            .installations
            .as_deref()
            .unwrap()
            .iter()
            .map(|i| i.suspended)
            .collect::<Vec<_>>(),
        [false, true]
    );
    assert_eq!(
        setup(fixture!("github-bot-setup-failed"))
            .problem
            .unwrap()
            .code,
        "manifest_rejected"
    );

    // A state this version doesn't know still reads, and a mistyped
    // optional field reads as absent.
    let mut unknown = json(fixture!("github-bot-setup-connected"));
    unknown["state"] = "archived".into();
    unknown["installations"][0]["selected"] = "yes".into();
    unknown["preview"] = "soon".into();
    let read: Setup = serde_json::from_value(unknown).unwrap();
    assert_eq!(read.state, SetupState::Unknown);
    assert!(!read.installations.as_deref().unwrap()[0].selected);
    assert_eq!(read.preview, None);
}

#[test]
fn only_cores_own_page_or_github_is_offered_to_open() {
    assert_eq!(
        setup(fixture!("github-bot-setup-registering")).action_url(),
        Some("http://127.0.0.1:49152/github/start")
    );
    assert_eq!(
        setup(fixture!("github-bot-setup-awaiting-installation")).action_url(),
        Some("https://github.com/apps/example-helper/installations/new")
    );
    assert!(
        setup(fixture!("github-bot-setup-pending-admin"))
            .approval_url()
            .is_some()
    );
    for url in [
        "http://127.0.0.1/github/start",
        "http://127.0.0.1:80@evil.example/",
        "http://localhost:8080/",
        "http://10.0.0.1:8080/",
        "https://127.0.0.1:49152/",
        "https://github.com.evil.example/",
        "https://github.com@evil.example/",
        "https://github.com:8443/",
        "http://github.com/apps/x",
    ] {
        assert!(!local_page(url) && !github_page(url), "{url}");
    }
    assert!(local_page("http://[::1]:49152/github/start"));
}

#[test]
fn calls_send_what_the_contract_asks_and_read_the_reply() {
    let (connection, server) = served(vec![
        (
            404,
            json(r#"{"detail":{"code":"not_found","message":"No setup yet."}}"#),
        ),
        (200, json(fixture!("github-bot-setup-connected"))),
        (200, json(fixture!("github-bot-setup-registering"))),
        (200, json(fixture!("github-bot-setup-verifying"))),
        (200, json(fixture!("github-bot-setup-confirmed"))),
        (200, json(fixture!("github-bot-setup-cancelled"))),
        (200, json(fixture!("github-bot-setup-verified"))),
    ]);
    assert_eq!(connection.bot_setup(), Ok(None));
    assert_eq!(
        connection.bot_setup().unwrap().unwrap().state,
        SetupState::Connected
    );
    let start = Start {
        source: Source::Create,
        replace: false,
        target_account: Some("example-org".into()),
        check_repositories: vec!["example-org/project".into()],
        actions_write: false,
        workflows_write: false,
    };
    assert_eq!(
        connection.start_bot_setup(&start).unwrap().state,
        SetupState::Registering
    );
    // A configured App takes neither an account nor the write switches.
    let configured = Start {
        source: Source::Configured,
        check_repositories: Vec::new(),
        ..start.clone()
    };
    assert_eq!(
        connection.start_bot_setup(&configured).unwrap().state,
        SetupState::Verifying
    );
    const CONFIRMED_ID: &str = "019a8880000070008000000000000020";
    assert_eq!(
        connection
            .confirm_installation(CONFIRMED_ID, "install-1", 1)
            .unwrap()
            .state,
        SetupState::Verifying
    );
    assert_eq!(
        connection.cancel_bot_setup(ID).unwrap().state,
        SetupState::Cancelled
    );
    let repositories: Vec<String> = json(fixture!("github-bot-setup-verify"))["repositories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|repo| repo.as_str().unwrap().to_owned())
        .collect();
    let verified = connection.verify_github("builder", &repositories).unwrap();
    let covered: Vec<_> = verified.repositories.iter().map(|r| r.covered).collect();
    assert_eq!(
        covered,
        [
            Covered::Covered,
            Covered::Uncovered,
            Covered::Uncovered,
            Covered::Unknown
        ]
    );
    let project = &verified.repositories[0];
    assert_eq!(project.actions["push"], Evidence::Granted);
    assert_eq!(project.denied_by["run_actions"], "app_permission");
    assert_eq!(verified.repositories[3].actions["push"], Evidence::Unknown);

    let requests = server.join().unwrap();
    let body = |request: &String| -> Json {
        serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap()
    };
    // The first request reads the profile's identity.
    let sent = &requests[1..];
    assert!(sent[0].starts_with("GET /api/github/bot-setup HTTP/1.1\r\n"));
    assert!(sent[2].starts_with("POST /api/github/bot-setup HTTP/1.1\r\n"));
    assert_eq!(body(&sent[2]), json(fixture!("github-bot-setup-start")));
    assert_eq!(
        body(&sent[3]),
        json(fixture!("github-bot-setup-start-configured"))
    );
    assert!(sent[4].starts_with(&format!(
        "PUT /api/github/bot-setup/{CONFIRMED_ID}/installation "
    )));
    assert_eq!(body(&sent[4]), json(fixture!("github-bot-setup-confirm")));
    assert!(sent[5].starts_with(&format!("DELETE /api/github/bot-setup/{ID} ")));
    assert!(sent[6].starts_with("POST /api/github/bot-setup/verify "));
    assert_eq!(body(&sent[6]), json(fixture!("github-bot-setup-verify")));
}

#[test]
fn refusals_carry_what_to_do_next() {
    let (connection, server) = served(vec![
        (403, json(fixture!("github-bot-setup-home-only"))),
        (403, json(fixture!("github-bot-setup-secret-manage"))),
        (422, json(fixture!("github-bot-setup-invalid-field"))),
        (409, json(fixture!("github-bot-setup-credential-exists"))),
        (409, json(fixture!("github-bot-setup-preview-changed"))),
        (403, json(fixture!("github-bot-setup-home-only"))),
        (
            403,
            json(
                r#"{"detail":{"code":"forbidden","reason":"home_only","home_machine":{"name":"laptop"}}}"#,
            ),
        ),
        (403, json(r#"{"detail":{"code":"forbidden"}}"#)),
        (
            422,
            json(r#"{"detail":{"code":"invalid_request","field":"token"}}"#),
        ),
    ]);
    let start = Start {
        source: Source::Existing,
        replace: false,
        target_account: Some("example-org".into()),
        check_repositories: Vec::new(),
        actions_write: true,
        workflows_write: false,
    };
    let refused = |result: Result<Setup, Failure>| match result {
        Err(Failure::Refused(refusal)) => refusal,
        other => panic!("{other:?}"),
    };
    let home = refused(connection.start_bot_setup(&start));
    assert_eq!(
        (home.status, home.reason.as_deref()),
        (403, Some("home_only"))
    );
    assert_eq!(home.home_machine.unwrap().name.as_deref(), Some("laptop"));
    assert_eq!(
        refused(connection.start_bot_setup(&start))
            .reason
            .as_deref(),
        Some("root_owner_only")
    );
    assert_eq!(
        refused(connection.start_bot_setup(&start)).field.as_deref(),
        Some("actions_write")
    );
    let exists = refused(connection.start_bot_setup(&start));
    assert_eq!(exists.current, None);
    assert_eq!(
        exists.existing.unwrap().bot_login.as_deref(),
        Some("previous-helper[bot]")
    );
    let moved = refused(connection.confirm_installation(ID, "install-1", 1));
    assert_eq!(moved.reason.as_deref(), Some("preview_changed"));
    assert_eq!(moved.current.unwrap().preview.unwrap().revision, 2);
    // Reading the attempt on a member machine says where to go instead.
    match connection.bot_setup() {
        Err(Failure::Refused(refusal)) => assert!(refusal.home_machine.is_some()),
        other => panic!("{other:?}"),
    }
    // A refusal without words still says where to go; one that says
    // nothing is only its status.
    let wordless = refused(connection.start_bot_setup(&start));
    assert_eq!(wordless.reason.as_deref(), Some("home_only"));
    assert_eq!(
        wordless.home_machine.unwrap().name.as_deref(),
        Some("laptop")
    );
    assert_eq!(
        connection.start_bot_setup(&start),
        Err(Failure::Connection(Error::Refused(403)))
    );
    // A field refused without a word of why is still a refusal of that field.
    let fieldless = refused(connection.start_bot_setup(&start));
    assert_eq!(
        (
            fieldless.status,
            fieldless.message.as_str(),
            fieldless.field.as_deref()
        ),
        (422, "", Some("token"))
    );
    // An existing App's request leaves the write switches out.
    let requests = server.join().unwrap();
    let body: Json = serde_json::from_str(requests[1].split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body.get("actions_write"), None);
    assert_eq!(body["target_account"], "example-org");

    let conflict: Refusal = serde_json::from_value(
        json(fixture!("github-bot-setup-attempt-conflict"))["detail"].clone(),
    )
    .unwrap();
    assert_eq!(
        conflict.current.unwrap().state,
        SetupState::AwaitingInstallation
    );
}

#[test]
fn sign_in_reads_each_outcome() {
    let (connection, server) = served(vec![
        (503, json(fixture!("github-signin-client-missing"))),
        (409, json(fixture!("github-signin-pending-conflict"))),
        (200, json(fixture!("github-signin-pending-impact"))),
        (200, json(fixture!("github-signin-connected"))),
    ]);
    let repos = vec!["example-org/project".to_owned()];
    match connection.start_github_sign_in(false, &repos) {
        Err(Failure::Refused(refusal)) => {
            assert_eq!(refusal.setting.as_deref(), Some("github.oauth_client_id"))
        }
        other => panic!("{other:?}"),
    }
    match connection.start_github_sign_in(false, &repos) {
        Err(Failure::Refused(refusal)) => assert_eq!(
            refusal.sign_in_id.as_deref(),
            Some("019a8880000070008000000000000001")
        ),
        other => panic!("{other:?}"),
    }
    let pending = connection.start_github_sign_in(false, &repos).unwrap();
    assert_eq!(pending.state, SignInState::Pending);
    assert_eq!(
        pending.verification_uri(),
        Some("https://github.com/login/device")
    );
    assert_eq!(pending.affected_agents[0].before.mode, None);
    let connected = connection.github_sign_in(&pending.id).unwrap();
    assert_eq!(connected.account.unwrap().login, "example-user");
    let requests = server.join().unwrap();
    let body: Json = serde_json::from_str(requests[1].split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(body, json(fixture!("github-signin-start")));
    assert!(requests[4].starts_with(&format!("GET /api/github/sign-in/{} ", pending.id)));

    let read = |text: &str| serde_json::from_str::<SignIn>(text).unwrap();
    for (text, state, code) in [
        (
            fixture!("github-signin-refused"),
            SignInState::Refused,
            "access_denied",
        ),
        (
            fixture!("github-signin-expired"),
            SignInState::Expired,
            "expired",
        ),
        (
            fixture!("github-signin-failed"),
            SignInState::Failed,
            "insufficient_scopes",
        ),
    ] {
        let sign_in = read(text);
        assert_eq!(
            (sign_in.state, sign_in.problem.unwrap().code.as_str()),
            (state, code)
        );
    }
    let changed = read(fixture!("github-signin-credential-changed"));
    assert_eq!(
        changed.current_identity.unwrap().app_state,
        Some(AppState::Connected)
    );
    let sso = read(fixture!("github-signin-sso-required"));
    assert_eq!(
        sso.repository_access[0].action_url(),
        Some("https://github.com/orgs/example-org/sso")
    );
}

#[test]
fn malformed_impact_previews_fail_closed_while_empty_lists_decode() {
    // Legitimate empty affected_agents keeps the preview confirmable.
    let mut empty = json(fixture!("github-bot-setup-choosing-installation"));
    empty["preview"]["affected_agents"] = serde_json::json!([]);
    let decoded: Setup = serde_json::from_value(empty).unwrap();
    assert_eq!(decoded.preview.as_ref().unwrap().revision, 1);
    assert!(decoded.preview.as_ref().unwrap().affected_agents.is_empty());

    // Malformed, incomplete, or positional-array affected_agents lists/entries
    // drop the preview instead of pretending no agent changes.
    for bad in [
        serde_json::json!({}),
        serde_json::json!([123]),
        serde_json::json!([[
            "builder",
            "019a8880000070008000000000000010",
            [null, "default"],
            ["bot", "default"]
        ]]),
        serde_json::json!([{ "name": "builder", "after": {} }]),
        serde_json::json!([{
            "name": "builder",
            "registration_id": "019a8880000070008000000000000010",
            "before": { "source": "default" },
            "after": { "mode": "bot", "source": "default" }
        }]),
        serde_json::json!([{
            "name": "builder",
            "registration_id": "019a8880000070008000000000000010",
            "before": { "mode": null, "source": "default" },
            "after": { "mode": "bot" }
        }]),
        serde_json::json!([{
            "name": "builder",
            "registration_id": "019a8880000070008000000000000010",
            "before": [null, "default"],
            "after": { "mode": "bot", "source": "default" }
        }]),
        serde_json::json!([{
            "name": "builder",
            "registration_id": "not-a-registration",
            "before": { "mode": null, "source": "default" },
            "after": { "mode": "bot", "source": "default" }
        }]),
        serde_json::json!([{
            "name": "   ",
            "registration_id": "019a8880000070008000000000000010",
            "before": { "mode": null, "source": "default" },
            "after": { "mode": "bot", "source": "default" }
        }]),
        serde_json::json!([{
            "name": "builder",
            "registration_id": "019a8880000070008000000000000010",
            "before": { "mode": null, "source": "default" },
            "after": { "mode": "bot", "source": "default" },
            "uncovered_repositories": {}
        }]),
    ] {
        let mut choosing = json(fixture!("github-bot-setup-choosing-installation"));
        choosing["preview"]["affected_agents"] = bad;
        let decoded: Setup = serde_json::from_value(choosing).unwrap();
        assert_eq!(decoded.preview, None);
    }

    // Personal sign-in accepts omitted or empty affected_agents, and rejects
    // malformed impact entries before presenting a device code.
    let mut empty_sign_in = json(fixture!("github-signin-pending-impact"));
    empty_sign_in["affected_agents"] = serde_json::json!([]);
    assert!(
        serde_json::from_value::<SignIn>(empty_sign_in)
            .unwrap()
            .affected_agents
            .is_empty()
    );
    let mut bad_sign_in = json(fixture!("github-signin-pending-impact"));
    bad_sign_in["affected_agents"] = serde_json::json!({});
    let mut bad_entry = json(fixture!("github-signin-pending-impact"));
    bad_entry["affected_agents"][0]["after"] = serde_json::json!(42);
    let (connection, server) = served(vec![(200, bad_sign_in), (200, bad_entry)]);
    assert_eq!(
        connection.start_github_sign_in(false, &[]),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        connection.github_sign_in("019a8880000070008000000000000001"),
        Err(Failure::Connection(Error::Invalid))
    );
    let _ = server.join().unwrap();
}

#[test]
fn sign_in_validates_returned_ids_and_binds_polls_to_the_requested_attempt() {
    let mut bad_id = json(fixture!("github-signin-pending"));
    bad_id["id"] = serde_json::json!("not-a-uuid");
    let mut hyphenated_id = json(fixture!("github-signin-pending"));
    hyphenated_id["id"] = serde_json::json!("019a8880-0000-7000-8000-000000000001");
    let mut blank_code = json(fixture!("github-signin-pending"));
    blank_code["user_code"] = serde_json::json!("   ");
    let mut evil_uri = json(fixture!("github-signin-pending"));
    evil_uri["verification_uri"] = serde_json::json!("https://evil.example/device");
    let mut other_attempt = json(fixture!("github-signin-pending"));
    other_attempt["id"] = serde_json::json!("019a8880000070008000000000000099");

    let (connection, server) = served(vec![
        (200, bad_id),
        (200, hyphenated_id),
        (200, blank_code),
        (200, evil_uri),
        (200, other_attempt),
    ]);
    for _ in 0..4 {
        assert_eq!(
            connection.start_github_sign_in(false, &[]),
            Err(Failure::Connection(Error::Invalid))
        );
    }
    assert_eq!(
        connection.github_sign_in("019a8880-0000-7000-8000-000000000001"),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        connection.github_sign_in("019a8880000070008000000000000001"),
        Err(Failure::Connection(Error::Invalid))
    );
    let _ = server.join().unwrap();
}

#[test]
fn malformed_installation_inventory_fails_closed_for_confirmation() {
    let base = json(fixture!("github-bot-setup-choosing-installation"));
    let valid_entry = base["installations"][0].clone();

    let mut missing_account = valid_entry.clone();
    missing_account["account"] = serde_json::json!("   ");
    let mut bad_suspended = valid_entry.clone();
    bad_suspended["suspended"] = serde_json::json!("true");
    let mut missing_suspended = valid_entry.clone();
    missing_suspended
        .as_object_mut()
        .unwrap()
        .remove("suspended");
    let mut blank_ref = valid_entry.clone();
    blank_ref["ref"] = serde_json::json!("");
    let mut bad_repos = valid_entry.clone();
    bad_repos["repositories"] = serde_json::json!([123]);
    let mut blank_repo = valid_entry.clone();
    blank_repo["repositories"] = serde_json::json!(["   "]);
    let mut bad_selection = valid_entry.clone();
    bad_selection["repository_selection"] = serde_json::json!("invalid");
    let mut blank_selection = valid_entry.clone();
    blank_selection["repository_selection"] = serde_json::json!("");
    let mut null_selection = valid_entry.clone();
    null_selection["repository_selection"] = serde_json::Value::Null;
    let mut missing_selection = valid_entry.clone();
    missing_selection
        .as_object_mut()
        .unwrap()
        .remove("repository_selection");
    let mut bad_truncated = valid_entry.clone();
    bad_truncated["truncated"] = serde_json::json!("yes");
    let mut null_truncated = valid_entry.clone();
    null_truncated["truncated"] = serde_json::Value::Null;
    let mut missing_truncated = valid_entry.clone();
    missing_truncated
        .as_object_mut()
        .unwrap()
        .remove("truncated");

    for bad in [
        serde_json::json!({}),
        serde_json::json!([valid_entry.clone(), "corrupt"]),
        serde_json::json!([valid_entry.clone(), missing_account]),
        serde_json::json!([bad_suspended]),
        serde_json::json!([missing_suspended]),
        serde_json::json!([blank_ref]),
        serde_json::json!([bad_repos]),
        serde_json::json!([blank_repo]),
        serde_json::json!([bad_selection]),
        serde_json::json!([blank_selection]),
        serde_json::json!([null_selection]),
        serde_json::json!([missing_selection]),
        serde_json::json!([bad_truncated]),
        serde_json::json!([null_truncated]),
        serde_json::json!([missing_truncated]),
    ] {
        let mut choosing = base.clone();
        choosing["installations"] = bad;
        let decoded: Setup = serde_json::from_value(choosing).unwrap();
        assert_eq!(decoded.state, SetupState::ChoosingInstallation);
        assert_eq!(decoded.installations, None);
    }

    // Null repositories on an "all" installation still decode cleanly as empty.
    let mut null_repos = base;
    null_repos["installations"][0]["repositories"] = serde_json::Value::Null;
    let decoded: Setup = serde_json::from_value(null_repos).unwrap();
    assert!(
        decoded.installations.as_deref().unwrap()[0]
            .repositories
            .is_empty()
    );
}

#[test]
fn bot_setup_validates_canonical_ids_and_binds_confirm_and_cancel_replies() {
    let mut bad_id = json(fixture!("github-bot-setup-registering"));
    bad_id["id"] = serde_json::json!("not-a-uuid");
    let mut hyphenated_id = json(fixture!("github-bot-setup-registering"));
    hyphenated_id["id"] = serde_json::json!("019a8880-0000-7000-8000-000000000002");
    let mut uppercase_id = json(fixture!("github-bot-setup-registering"));
    uppercase_id["id"] = serde_json::json!("019A8880000070008000000000000002");
    let other_confirm = json(fixture!("github-bot-setup-confirmed"));
    let mut other_cancel = json(fixture!("github-bot-setup-cancelled"));
    other_cancel["id"] = serde_json::json!("019a8880000070008000000000000099");

    let (connection, server) = served(vec![
        (200, bad_id),
        (200, hyphenated_id),
        (200, uppercase_id),
        (200, other_confirm),
        (200, other_cancel),
    ]);
    // Non-canonical outgoing attempt IDs fail locally before sending.
    assert_eq!(
        connection.confirm_installation("019a8880-0000-7000-8000-000000000002", "install-1", 1),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        connection.cancel_bot_setup("019a8880-0000-7000-8000-000000000002"),
        Err(Failure::Connection(Error::Invalid))
    );
    // Non-canonical IDs returned by GET or POST /api/github/bot-setup are rejected.
    assert_eq!(
        connection.bot_setup(),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        connection.bot_setup(),
        Err(Failure::Connection(Error::Invalid))
    );
    let start = Start {
        source: Source::Configured,
        replace: false,
        target_account: None,
        check_repositories: Vec::new(),
        actions_write: false,
        workflows_write: false,
    };
    assert_eq!(
        connection.start_bot_setup(&start),
        Err(Failure::Connection(Error::Invalid))
    );
    // Confirmation and cancellation replies must match the requested attempt ID.
    assert_eq!(
        connection.confirm_installation(ID, "install-1", 1),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        connection.cancel_bot_setup(ID),
        Err(Failure::Connection(Error::Invalid))
    );
    let _ = server.join().unwrap();
}
