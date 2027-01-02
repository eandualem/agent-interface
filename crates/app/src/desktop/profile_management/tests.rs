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

pub(super) fn fake_show_cli(root: &std::path::Path, show_json: &serde_json::Value) -> Client {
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

pub(super) fn serving_profile_json(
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

/// Opened while the home moves, nothing on the page can connect. Once it has moved,
/// all of it does without the person, and once only.
#[gpui::test]
fn a_page_opened_while_the_home_moves_is_whole_afterwards(cx: &mut gpui::TestAppContext) {
    use crate::desktop::tests::{FakeCore, FakeReply};
    crate::desktop::tests::allow_external_wakes(cx);

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let server = FakeCore::start("whole");
    let route = |path: &str, body| server.route("GET", path, FakeReply::ok(body));
    route("/api/secrets", serde_json::json!({"secrets": []}));
    route("/api/profile/home/move", serde_json::json!({"move": null}));
    let machine = serde_json::json!(
        {"id": "machine-whole", "name": "laptop", "home": true, "state": "online"});
    route(
        "/api/profile/machines",
        serde_json::json!({"machines": [machine]}),
    );
    let client = fake_show_cli(&root, &serving_profile_json(&server, "whole"));
    server.set_away(true);
    let profile = server.profile_id().to_owned();
    let (pane, cx) =
        cx.add_window_view(|_, cx| Management::new(Some(client), Some(root), Some(profile), cx));
    cx.run_until_parked();
    let started = |cx: &mut gpui::VisualTestContext| {
        pane.read_with(cx, |pane, _| {
            let identity = pane.peer_identity.as_ref();
            let inbox = identity.map(|identity| identity._inbox.entity_id());
            (inbox, pane.agents.is_some())
        })
    };
    assert_eq!(started(cx), (None, false));

    let since = server.request_cursor();
    let secrets = || {
        let requests = server.requests();
        let read = requests[since..]
            .iter()
            .filter(|r| r.path == "/api/secrets");
        read.count()
    };
    server.set_away(false);
    cx.executor()
        .advance_clock(std::time::Duration::from_secs(30));
    cx.run_until_parked();
    let whole = started(cx);
    assert!(whole.0.is_some() && whole.1);
    assert_eq!(secrets(), 1);

    // The machines read again start nothing a second time.
    let machines = pane.read_with(cx, |pane, _| pane.machines.clone().unwrap());
    machines.update(cx, |section, cx| section.reload_machines_only(cx));
    cx.run_until_parked();
    assert_eq!(started(cx), whole);
    assert_eq!(secrets(), 1);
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
        crate::desktop::tests::FakeReply::ok(
            serde_json::json!({"secrets": [{"name": "GITHUB_TOKEN", "set": true}]}),
        ),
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
    cx.update(|window, cx| {
        secrets.update(cx, |section, cx| {
            section.edit("GITHUB_TOKEN".into(), window, cx)
        })
    });
    cx.run_until_parked();
    assert!(secrets.read_with(cx, |section, _| section.editing()));

    cx.simulate_keystrokes("escape");
    assert!(!secrets.read_with(cx, |section, _| section.editing()));
    assert_eq!(backs.get(), 0);

    crate::desktop::held::repeat_escape(cx);
    assert_eq!(backs.get(), 0, "held on from the field, it leaves nothing");

    cx.simulate_keystrokes("escape");
    assert_eq!(backs.get(), 1);
}

#[gpui::test]
fn leaving_the_page_waits_for_the_answer_to_a_change(cx: &mut gpui::TestAppContext) {
    use crate::desktop::tests::{FakeCore, FakeReply};
    crate::desktop::tests::allow_external_wakes(cx);

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let server = FakeCore::start("saving");
    server.route(
        "GET",
        "/api/secrets",
        FakeReply::ok(serde_json::json!({"secrets": []})),
    );
    let client = fake_show_cli(&root, &serving_profile_json(&server, "saving"));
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
    let settings = cx.update(|window, cx| {
        cx.new(|cx| crate::desktop::settings_window::SettingsWindow::for_test(window, cx))
    });
    // Sent, and not answered until the test runs what is waiting.
    secrets.update(cx, |section, cx| section.send("TOKEN".into(), None, cx));
    pane.update(cx, |pane, cx| {
        assert!(pane.under_way(cx));
        pane.back(cx);
        pane.history(0, false, cx);
        assert!(!pane.busy);
    });
    assert_eq!(backs.get(), 0);
    // Leaving Profiles while saving retains it so its result shows on return.
    assert!(settings.update(cx, |settings, cx| {
        settings.leave_and_return_profiles_for_test(pane.clone(), cx)
    }));

    cx.run_until_parked();
    // An ordinary unsent secret form is still disposed when leaving Profiles.
    secrets.update_in(cx, |section, window, cx| {
        section.edit("GITHUB_TOKEN".into(), window, cx)
    });
    assert!(secrets.read_with(cx, |section, _| section.editing()));
    assert!(!settings.update(cx, |settings, cx| {
        settings.leave_and_return_profiles_for_test(pane.clone(), cx)
    }));
    pane.update(cx, |pane, cx| {
        assert!(!pane.under_way(cx));
        assert!(!matches!(pane.page, Page::History { .. }));
        pane.back(cx);
    });
    cx.run_until_parked();
    assert_eq!(backs.get(), 1);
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
fn history_shows_other_installation_request_as_historical_and_forgets_it_without_replay(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let journal_dir = root.join("profile-operations");
    let base_client = fake_show_cli(&root, &serde_json::json!({}));
    let earlier_client = base_client.with_core_dir(&root.join("core-earlier"));
    let current_client = base_client.with_core_dir(&root.join("core-current"));
    let prepared = agent_interface_roster::profiles::operations::Prepared::create(
        "019a8f3f1a2b7c3d8e4f5a6b7c8d9e99",
        "EarlierProfile",
    )
    .unwrap();
    let historical_key = Controller::new(
        journal::Journal::open(&journal_dir).unwrap(),
        &earlier_client,
    )
    .enqueue(prepared)
    .unwrap()
    .key;

    let (pane, cx) =
        cx.add_window_view(|_, cx| Management::new(Some(current_client), Some(root), None, cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    pane.update_in(cx, |view, _, cx| {
        let ticket = view.ticket.0.clone();
        view.open_record(&historical_key, &ticket, cx);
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

#[gpui::test]
fn history_page_loads_leave_history_even_when_journal_unavailable_and_reconciles_retained(
    cx: &mut gpui::TestAppContext,
) {
    use agent_interface_test_support::unix_http;
    use std::{thread, time::Duration};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let core_dir = root.join("core-data");
    std::fs::create_dir_all(&core_dir).unwrap();
    let (_path, listener) = unix_http::bind_private(&core_dir, "service.sock").unwrap();

    // Obstruct profile-operations with a regular file so local journal open fails
    // deterministically while Leave history remains available.
    std::fs::write(root.join("profile-operations"), b"obstructed").unwrap();

    // Retain an unknown leave absent from GET /api/machine/leaves (as after
    // lost response + page close + slot release).
    let retained_op = "019a7e2500007a008000000000000099";
    let retained_profile = "9f8e7d6c5b4a";
    let retained_gen = "019a7e1f4c207b118a203c40d5e6f799";
    let retained_machine = "1b2c3d4e5f6a7b8c9d0e1f2a8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a";
    cx.update(|cx| {
        cx.default_global::<machines::UnansweredLeaves>().0.insert(
            retained_profile.into(),
            machines::PendingLeaveRequest {
                profile_id: retained_profile.into(),
                profile_name: "Departed".into(),
                machine_id: retained_machine.into(),
                machine_name: "desktop".into(),
                operation_id: retained_op.into(),
                expected_membership_generation: retained_gen.into(),
                set_aside_move_id: None,
                in_flight: true,
            },
        );
    });

    let leaves_json =
        include_str!("../../../../roster/src/profiles/machines/fixtures/machine-leaves.json")
            .to_owned();
    let unknown_json = include_str!(
        "../../../../roster/src/profiles/machines/fixtures/profile-leave-unknown.json"
    )
    .to_owned();
    let leaves_refresh = leaves_json.clone();
    let server = thread::spawn(move || {
        for (status, body) in [
            (200, leaves_json),
            (200, unknown_json),
            (500, r#"{"detail":{"code":"internal"}}"#.to_owned()),
            (404, r#"{"detail":{"code":"not_found"}}"#.to_owned()),
            (200, leaves_refresh),
        ] {
            let mut stream =
                unix_http::accept(&listener, Duration::from_secs(5), "leave history").unwrap();
            let headers = unix_http::read_headers(&mut stream).unwrap();
            let _ = unix_http::read_body(&mut stream, &headers.to_ascii_lowercase(), 1024 * 1024)
                .unwrap();
            unix_http::write_response(&mut stream, status, &body).unwrap();
        }
    });

    let executable =
        crate::desktop::tests::write_test_script(&root, "agent-interface", "#!/bin/sh\nexit 1\n");
    let client = Client::for_test(
        executable,
        root.clone(),
        vec![
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("AGENT_INTERFACE_CORE_DIR".into(), core_dir.into_os_string()),
        ],
    );

    let (pane, cx) =
        cx.add_window_view(|_, cx| Management::new(Some(client), Some(root), None, cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    let rows = pane.read_with(cx, |view, cx| {
        assert!(view.error.is_some(), "journal error stays visible");
        assert!(view.shows_leave_history());
        let rows = view.visible_leave_rows(cx);
        assert_eq!(rows.len(), 3, "2 listed leaves + 1 retained unknown leave");
        assert!(
            rows.iter()
                .any(|r| r.operation_id == retained_op && r.retained)
        );
        rows
    });

    let listed_pending = rows
        .iter()
        .find(|r| r.operation_id == "019a7e2500007a008000000000000002")
        .unwrap()
        .clone();
    pane.update(cx, |view, cx| {
        view.check_leave_history_row(listed_pending.clone(), cx);
    });
    cx.run_until_parked();
    pane.read_with(cx, |view, _| {
        assert!(matches!(
            view.leave_history
                .details
                .get("019a7e2500007a008000000000000002"),
            Some(LeaveDetail::Found(_))
        ));
    });

    // Transient error after a listed pending row resolved to Unknown must keep polling.
    pane.update(cx, |view, cx| {
        view.check_leave_history_row(listed_pending, cx);
    });
    cx.run_until_parked();
    pane.read_with(cx, |view, _| {
        assert!(matches!(
            view.leave_history
                .details
                .get("019a7e2500007a008000000000000002"),
            Some(LeaveDetail::Error(_))
        ));
        assert!(
            view.leave_history._poll.is_some(),
            "polling must continue through transient errors on a row known to be Unknown"
        );
    });

    // While the retained Leave POST is still in_flight, manual or scheduled
    // status GET MUST NOT run (prevents a premature 404 clearing the receipt).
    let retained_row = rows
        .iter()
        .find(|r| r.operation_id == retained_op)
        .unwrap()
        .clone();
    pane.update(cx, |view, cx| {
        assert!(view.is_leave_in_flight(retained_op, cx));
        view.check_leave_history_row(retained_row.clone(), cx);
        assert!(!view.leave_history.details.contains_key(retained_op));
    });

    // Once the POST finishes as uncertain (`in_flight = false`), checking the
    // retained operation returns 404 -> NotKnown, reconciles UnansweredLeaves,
    // and keeps the retained row visible until Refresh.
    cx.update(|_, cx| {
        cx.update_global::<machines::UnansweredLeaves, _>(|leaves, _| {
            if let Some(p) = leaves.0.get_mut(retained_profile) {
                p.in_flight = false;
            }
        });
    });
    pane.update(cx, |view, cx| {
        view.check_leave_history_row(retained_row, cx);
    });
    cx.run_until_parked();
    pane.read_with(cx, |view, cx| {
        assert!(matches!(
            view.leave_history.details.get(retained_op),
            Some(LeaveDetail::NotKnown)
        ));
        assert!(
            cx.try_global::<machines::UnansweredLeaves>()
                .is_none_or(|m| !m.0.contains_key(retained_profile))
        );
        assert!(
            view.visible_leave_rows(cx)
                .iter()
                .any(|r| r.operation_id == retained_op),
            "settled retained row must remain visible with its 404 status until refresh"
        );
    });

    // Refresh drops stale per-row details and settled retained rows.
    pane.update(cx, |view, cx| view.refresh_leave_history(cx));
    cx.run_until_parked();
    pane.read_with(cx, |view, cx| {
        assert!(view.leave_history.details.is_empty());
        assert_eq!(view.visible_leave_rows(cx).len(), 2);
    });

    server.join().unwrap();
}
