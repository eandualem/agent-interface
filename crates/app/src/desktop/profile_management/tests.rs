use super::*;
use agent_interface_roster::profiles::operations::Receipt;

#[test]
fn superseded_and_closed_controls_cannot_accept_delayed_results() {
    let mut owner = Ticket::default();
    let a = owner.begin();
    let b = owner.begin();
    assert!(!a.load(Ordering::Acquire));
    assert!(!owner.accepts(&a));
    assert!(owner.accepts(&b));
    owner.cancel();
    assert!(!owner.accepts(&b));
    let reopened = owner.begin();
    assert!(owner.accepts(&reopened));
    assert!(!owner.accepts(&b));
    drop(owner);
    assert!(!reopened.load(Ordering::Acquire));
}

#[test]
fn unknown_storage_and_submission_never_enable_replacement_submission() {
    assert!(Command::Read.allowed(None));
    for command in [Command::Submit, Command::Retry] {
        assert!(!command.allowed(None));
    }
    let mut snapshot = Snapshot {
        key: "key".into(),
        revision: 1,
        display_name: Some("Example".into()),
        phase: Phase::Prepared,
        request_id: "request-a".into(),
        identity: None,
        terminal: None,
        historical: false,
    };
    assert!(Command::Submit.allowed(Some(&snapshot)));
    assert!(!Command::Retry.allowed(Some(&snapshot)));
    snapshot.phase = Phase::Submitted;
    assert!(!Command::Submit.allowed(Some(&snapshot)));
    assert!(Command::Retry.allowed(Some(&snapshot)));
    snapshot.historical = true;
    assert!(!Command::Submit.allowed(Some(&snapshot)));
    assert!(!Command::Retry.allowed(Some(&snapshot)));
    assert!(Command::Read.allowed(Some(&snapshot)));
    snapshot.historical = false;
    snapshot.terminal = Some(Receipt {
        request_id: snapshot.request_id.clone(),
        identity: None,
        status: Status::Failed,
        error_code: Some("failed".into()),
    });
    for command in [Command::Submit, Command::Retry] {
        assert!(!command.allowed(Some(&snapshot)));
    }
    assert!(Command::Read.allowed(Some(&snapshot)));
}

fn fake_show_cli(root: &std::path::Path, show_json: &serde_json::Value) -> Client {
    let show_file = root.join("show.json");
    std::fs::write(&show_file, show_json.to_string()).unwrap();
    let script = "#!/bin/sh\nif [ \"$1\" = \"profiles\" ] && [ \"$2\" = \"show\" ]; then\n    /bin/cat \"$SHOW_FILE\"\n    exit 0\nfi\nexit 1\n";
    let executable = crate::desktop::tests::write_test_script(root, "agent-interface", script);
    Client::for_test(
        executable,
        root.to_path_buf(),
        vec![
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("HOME".into(), root.as_os_str().to_os_string()),
            ("SHOW_FILE".into(), show_file.into_os_string()),
        ],
    )
}

fn serving_profile_json(
    server: &crate::desktop::tests::FakeCore,
    label: &str,
) -> serde_json::Value {
    let tmux = server.connection().tmux_socket().to_path_buf();
    let api_sock = tmux.parent().unwrap().join("api.sock");
    serde_json::json!({
        "state": "serving",
        "protocol_version": 2,
        "core_version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
        "profile_id": server.profile_id(),
        "display_name": label,
        "instance_id": format!("instance-{label}"),
        "machine": {"id": format!("machine-{label}"), "name": "laptop"},
        "home": true,
        "socket": api_sock,
        "tmux_socket": tmux,
        "credential_reference": {"type": "socket"},
        "accounts": "own"
    })
}

#[gpui::test]
fn detail_page_queries_service_only_for_ready_profile_and_fails_closed_for_failed_profile(
    cx: &mut gpui::TestAppContext,
) {
    // Management mounts PeerIdentity whose shared Inbox wakes a channel from an OS thread.
    crate::desktop::tests::allow_external_wakes(cx);

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let ready_server = crate::desktop::tests::FakeCore::start("mgmt");
    ready_server.route(
        "GET",
        "/api/secrets",
        crate::desktop::tests::FakeReply::ok(serde_json::json!({"secrets": []})),
    );
    ready_server.route(
        "GET",
        "/api/profile/machines",
        crate::desktop::tests::FakeReply::ok(serde_json::json!({
            "machines": [{"id": "machine-mgmt", "name": "laptop", "home": true, "state": "online"}]
        })),
    );
    let ready_client = fake_show_cli(&root, &serving_profile_json(&ready_server, "mgmt"));

    let (ready_pane, cx) = cx.add_window_view(|_, cx| {
        Management::new(
            Some(ready_client),
            Some(root.clone()),
            Some(ready_server.profile_id().to_owned()),
            cx,
        )
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    ready_pane.read_with(cx, |view, _| {
        assert!(!view.busy);
        assert!(matches!(view.page, Page::Detail(_)));
    });
    ready_server.wait_for_request(0, "GET", "/api/secrets");
    ready_server.wait_for_request(0, "GET", "/api/profile/machines");

    // A Failed profile must fail closed without opening any connection or sending requests.
    let failed_dir = tempfile::tempdir().unwrap();
    let failed_root = failed_dir.path().canonicalize().unwrap();
    let failed_server = crate::desktop::tests::FakeCore::start("mgmt-down");
    let mut failed = serving_profile_json(&failed_server, "mgmt-down");
    failed["state"] = serde_json::json!("failed");
    failed["reason"] = serde_json::json!("Database server did not answer");
    let failed_client = fake_show_cli(&failed_root, &failed);

    let (failed_pane, cx) = cx.add_window_view(|_, cx| {
        Management::new(
            Some(failed_client),
            Some(failed_root),
            Some(failed_server.profile_id().to_owned()),
            cx,
        )
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    failed_pane.read_with(cx, |view, _| {
        let Page::Detail(profile) = &view.page else {
            panic!("expected Page::Detail for failed profile");
        };
        assert_eq!(profile.item().state, State::Failed);
        assert!(view.secrets.is_none());
    });
    assert!(failed_server.requests().is_empty());
}

#[gpui::test]
fn escape_closes_an_open_secret_field_before_leaving_the_page(cx: &mut gpui::TestAppContext) {
    crate::desktop::tests::allow_external_wakes(cx);

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let server = crate::desktop::tests::FakeCore::start("esc");
    server.route(
        "GET",
        "/api/secrets",
        crate::desktop::tests::FakeReply::ok(serde_json::json!({"secrets": []})),
    );
    let client = fake_show_cli(&root, &serving_profile_json(&server, "esc"));
    let (pane, cx) = cx.add_window_view(|_, cx| {
        Management::new(
            Some(client),
            Some(root.clone()),
            Some(server.profile_id().to_owned()),
            cx,
        )
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    server.wait_for_request(0, "GET", "/api/secrets");
    cx.run_until_parked();

    let backs = std::rc::Rc::new(std::cell::Cell::new(0));
    let _back = cx.update({
        let backs = backs.clone();
        |_, cx| cx.subscribe(&pane, move |_, _: &Back, _| backs.set(backs.get() + 1))
    });
    let secrets = pane.read_with(cx, |view, _| view.secrets.clone().unwrap());
    cx.update(|window, cx| secrets.update(cx, |section, cx| section.edit(None, window, cx)));
    cx.run_until_parked();
    assert!(secrets.read_with(cx, |section, _| section.editing()));

    cx.simulate_keystrokes("escape");
    assert!(!secrets.read_with(cx, |section, _| section.editing()));
    assert_eq!(backs.get(), 0);

    cx.simulate_keystrokes("escape");
    assert_eq!(backs.get(), 1);
}

#[gpui::test]
fn sign_in_ended_rechecks_account_status_only_for_matching_profile(cx: &mut gpui::TestAppContext) {
    crate::desktop::tests::allow_external_wakes(cx);

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let server = crate::desktop::tests::FakeCore::start("mgmt-signin");
    let status_path = "/api/profile/accounts/status?runtime=claude";
    server.enqueue(
        "GET",
        status_path,
        crate::desktop::tests::FakeReply::ok(serde_json::json!({
            "schema_version": 1,
            "profile_id": server.profile_id(),
            "instance_id": "instance-mgmt-signin",
            "runtime": "claude",
            "storage": "missing"
        })),
    );
    server.route(
        "GET",
        status_path,
        crate::desktop::tests::FakeReply::ok(serde_json::json!({
            "schema_version": 1,
            "profile_id": server.profile_id(),
            "instance_id": "instance-mgmt-signin",
            "runtime": "claude",
            "storage": "present"
        })),
    );
    let client = fake_show_cli(&root, &serving_profile_json(&server, "mgmt-signin"));

    let (pane, cx) = cx.add_window_view(|_, cx| {
        Management::new(
            Some(client),
            Some(root),
            Some(server.profile_id().to_owned()),
            cx,
        )
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    pane.read_with(cx, |view, cx| {
        let (logins, _) = view.logins.as_ref().expect("logins section mounted");
        assert_eq!(
            logins.read(cx).stored_label("claude"),
            Some("Not signed in")
        );
    });

    let cursor = server.request_cursor();
    // Notification for another profile must not trigger a status re-read or update the row.
    pane.update_in(cx, |view, _, cx| {
        view.sign_in_ended("other-profile", "claude", cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    assert!(
        server.requests()[cursor..]
            .iter()
            .all(|req| req.path != status_path)
    );
    pane.read_with(cx, |view, cx| {
        let (logins, _) = view.logins.as_ref().unwrap();
        assert_eq!(
            logins.read(cx).stored_label("claude"),
            Some("Not signed in")
        );
    });

    pane.update_in(cx, |view, _, cx| {
        view.sign_in_ended(server.profile_id(), "claude", cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();
    server.wait_for_request(cursor, "GET", status_path);
    pane.read_with(cx, |view, cx| {
        let (logins, _) = view.logins.as_ref().unwrap();
        assert_eq!(
            logins.read(cx).stored_label("claude"),
            Some("Signed in (login stored)")
        );
    });
}

#[gpui::test]
fn history_opens_unreadable_operation_record_and_forgetting_removes_only_that_record(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let journal_dir = root.join("profile-operations");
    let journal = journal::Journal::open(&journal_dir).unwrap();
    let dummy_client = fake_show_cli(&root, &serde_json::json!({}));
    let controller = Controller::new(journal, &dummy_client);
    let readable = agent_interface_roster::profiles::operations::Prepared::create(
        "019a8f3f1a2b7c3d8e4f5a6b7c8d9e21",
        "Work",
    )
    .unwrap();
    let readable_key = controller.enqueue(readable).unwrap().key;
    let corrupt_key = Controller::key("019a8f3f1a2b7c3d8e4f5a6b7c8d9e22");
    crate::profiles::controller::tests::save_unreadable(&journal_dir, &corrupt_key);
    drop(controller);

    let (pane, cx) = cx.add_window_view(|_, cx| Management::new(None, Some(root), None, cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    pane.read_with(cx, |view, _| match &view.page {
        Page::History { rows, .. } => assert_eq!(rows.len(), 2),
        _ => panic!("expected Page::History"),
    });

    pane.update_in(cx, |view, _, cx| {
        let ticket = view.ticket.0.clone();
        view.open_record(&corrupt_key, &ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    pane.read_with(cx, |view, _| {
        assert!(matches!(
            view.page,
            Page::Operation {
                ref key,
                snapshot: None
            } if key == &corrupt_key
        ));
        assert!(view.error.is_some_and(unreadable));
    });

    pane.update_in(cx, |view, _, cx| {
        let ticket = view.ticket.0.clone();
        view.forget(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    pane.read_with(cx, |view, _| match &view.page {
        Page::History { rows, .. } => {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].0, readable_key);
        }
        _ => panic!("expected Page::History with remaining readable record"),
    });
}

#[gpui::test]
fn history_shows_legacy_v042_request_as_historical_and_forgets_it_without_replay(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let journal_dir = root.join("profile-operations");
    let legacy_key = crate::profiles::controller::tests::save_legacy_v1(
        &journal_dir,
        "019a8f3f1a2b7c3d8e4f5a6b7c8d9e99",
        "LegacyProfile",
        Phase::Submitted,
    );

    let (pane, cx) = cx.add_window_view(|_, cx| Management::new(None, Some(root), None, cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    pane.update_in(cx, |view, _, cx| {
        let ticket = view.ticket.0.clone();
        view.open_record(&legacy_key, &ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    pane.read_with(cx, |view, _| {
        let Page::Operation {
            snapshot: Some(snapshot),
            ..
        } = &view.page
        else {
            panic!("expected Page::Operation with historical snapshot");
        };
        assert!(snapshot.historical);
        assert!(!Command::Submit.allowed(Some(snapshot)));
        assert!(!Command::Retry.allowed(Some(snapshot)));
        assert_eq!(status(snapshot), "Saved in an earlier installation");
    });

    pane.update_in(cx, |view, _, cx| {
        let ticket = view.ticket.0.clone();
        view.forget(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    pane.read_with(cx, |view, _| match &view.page {
        Page::History { rows, .. } => assert!(rows.is_empty()),
        _ => panic!("expected empty Page::History after forgetting historical record"),
    });
}
