use super::*;

fn snapshot() -> Snapshot {
    Snapshot {
        key: "key-a".into(),
        revision: 7,
        phase: Phase::Submitted,
        profile_id: "0a1b2c3d4e5f".into(),
        agent_name: "worker".into(),
        runtime: Some("codex".into()),
        request_id: "request-a".into(),
        first_result: None,
        cancellation_result: None,
        legacy: false,
    }
}
fn event(s: &Snapshot) -> Event {
    Event {
        profile_id: s.profile_id.clone(),
        request_id: s.request_id.clone(),
        action: Action::FirstAgent,
        sequence: 1,
        step: Some("launch".into()),
        status: "started".into(),
        code: None,
        retry: None,
        cancelled: false,
        ready_agent: None,
        launch_id: None,
        message: None,
        tool_unusable: false,
    }
}
#[test]
fn unknown_cancel_never_offers_setup_or_a_new_cancel() {
    let mut s = snapshot();
    s.phase = Phase::CancelPending;
    assert!(!Command::Submit.allowed(Some(&s)));
    assert!(!Command::Retry.allowed(Some(&s)));
    assert!(!Command::Cancel.allowed(Some(&s)));
    assert!(Command::RetryCancel.allowed(Some(&s)));
    let mut cancellation = event(&s);
    cancellation.action = Action::CancelFirstAgent;
    cancellation.status = "action_required".into();
    cancellation.code = Some("cancellation_unsafe".into());
    cancellation.retry = Some("same_request".into());
    s.cancellation_result = Some(cancellation);
    assert!(Command::Retry.allowed(Some(&s)));
    s.cancellation_result.as_mut().unwrap().cancelled = true;
    for command in [
        Command::Submit,
        Command::Retry,
        Command::Cancel,
        Command::RetryCancel,
    ] {
        assert!(!command.allowed(Some(&s)));
    }
    assert!(Command::Read.allowed(Some(&s)));
}
#[test]
fn a_machine_that_cannot_sandbox_the_tool_says_why_and_is_not_sent_again() {
    let mut s = snapshot();
    let mut refused = event(&s);
    refused.status = "action_required".into();
    refused.code = Some("sandbox_unavailable".into());
    refused.retry = Some("new_request".into());
    refused.message =
        Some("the agent's machine cannot sandbox codex: Landlock is not supported".into());
    s.first_result = Some(refused);
    assert!(!Command::Retry.allowed(Some(&s)));
    let said = outcome(&s).unwrap();
    assert!(
        said.contains("cannot sandbox codex: Landlock is not supported"),
        "{said}"
    );
    assert!(said.ends_with("then start again."), "{said}");
}
#[test]
fn setups_own_reason_is_shown_for_every_refusal_and_its_code_never() {
    let mut s = snapshot();
    let mut refused = event(&s);
    refused.status = "failed".into();
    refused.retry = Some("new_request".into());
    s.first_result = Some(refused);
    for (code, own) in [
        ("agent_conflict", "The name, its folder or its terminal"),
        ("runtime_missing", "This tool isn't installed"),
        (
            "runtime_unusable",
            "This tool can't be used as it is installed",
        ),
        ("directory_unusable", "The agent can't work in this folder"),
        (
            "invalid_request",
            "Setup refused the request as it was sent",
        ),
        (
            "service_unavailable",
            "The profile's service, or the computer",
        ),
    ] {
        let result = s.first_result.as_mut().unwrap();
        result.code = Some(code.into());
        result.message = Some("this launch requires a verified managed account mode".into());
        // The reason setup gives, not a guess at one, and what to do next.
        assert_eq!(
            outcome(&s).unwrap(),
            "This launch requires a verified managed account mode. Change what's needed, then start again.",
            "{code}"
        );
        // Without a reason the app's own words stand in for it.
        for none in [None, Some(" ".to_owned())] {
            s.first_result.as_mut().unwrap().message = none;
            let said = outcome(&s).unwrap();
            assert!(said.starts_with(own), "{code}: {said}");
            assert!(!said.contains(code), "{code}: {said}");
        }
    }
}
/// A Rust-service profile socket that answers each connection in turn and
/// returns the requests it read, lower-cased.
pub(in crate::desktop::profile_management) fn served_socket(
    replies: Vec<(u16, serde_json::Value)>,
) -> (
    tempfile::TempDir,
    Profile,
    std::thread::JoinHandle<Vec<String>>,
) {
    use std::{
        io::{Read, Write},
        os::unix::{fs::PermissionsExt, net::UnixListener},
    };
    let directory = tempfile::tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = directory.path().join("api.sock");
    let listener = UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let entry = serde_json::json!({
        "state": "serving", "protocol_version": 2, "core_version": "0.2.0",
        "profile_id": "0a1b2c3d4e5f", "display_name": "Work",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"}, "home": true,
        "socket": path, "tmux_socket": "/run/profile/tmux.sock",
        "credential_reference": {"type": "socket"}
    });
    let profile = Profile::parse(&serde_json::to_vec(&entry).unwrap()).unwrap();
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for (status, body) in replies {
            // The version check each connection makes first is answered
            // without taking a reply or being recorded.
            let (mut stream, request) = loop {
                // A client that stopped early fails the test instead of hanging it.
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((stream, _)) => break stream,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && std::time::Instant::now() < deadline =>
                        {
                            std::thread::sleep(std::time::Duration::from_millis(5))
                        }
                        Err(error) => panic!("fixture accept: {error}"),
                    }
                };
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut header = Vec::new();
                while !header.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).unwrap();
                    header.push(byte[0]);
                }
                let mut request = String::from_utf8(header).unwrap().to_ascii_lowercase();
                if let Some(length) = request
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                {
                    let mut body = vec![0; length.trim().parse().unwrap()];
                    stream.read_exact(&mut body).unwrap();
                    request.push_str(&String::from_utf8(body).unwrap());
                }
                if !request.starts_with("get /health ") {
                    break (stream, request);
                }
                let version = agent_interface_roster::profiles::MINIMUM_CORE.to_string();
                let body = serde_json::json!({ "version": version }).to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            };
            requests.push(request);
            let body = body.to_string();
            write!(
                stream,
                "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
        requests
    });
    (directory, profile, server)
}

/// The profile handshake's answer, for the socket above.
pub(in crate::desktop::profile_management) fn served_identity() -> serde_json::Value {
    serde_json::json!({
        "protocol_version": 2, "core_version": "0.2.0",
        "profile_id": "0a1b2c3d4e5f", "display_name": "Work",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"}, "home": true
    })
}

#[test]
fn an_unknown_served_outcome_is_asked_again_under_its_own_request_id() {
    let identity = served_identity();
    // As the service's socket answers a start it sent on but heard nothing of.
    let unknown = serde_json::json!({"detail": {"code": "outcome_unknown",
        "message": "request 019a7c105c407a108b203c40d5e6f708 was sent to the profile's home, but what came of it is not known; it is not sent again"}});
    let started = serde_json::json!({"ok": true, "session": "guide", "name": "guide",
        "working_directory": "/a", "runtime": "claude", "model": null, "repo": "",
        "already_existed": false, "ready": "not_waited", "evidence": []});
    let taken = serde_json::json!({"detail": {"code": "conflict", "message": "guide is taken"}});
    let moving = serde_json::json!({"detail": {"code": "home_moving",
        "message": "the profile's home is moving", "retry_after": 30}});
    let changed = serde_json::json!({"detail": {"code": "binding_mismatch",
        "message": "Profile binding does not match."}});
    let (_directory, profile, server) = served_socket(vec![
        (200, identity),
        (504, unknown),
        (503, moving.clone()),
        (409, changed.clone()),
        (200, started),
        (409, taken),
        (503, moving),
        (409, changed),
    ]);
    let first = "019a7c105c407a108b203c40d5e6f708";
    let mut request = Request {
        client: no_client(),
        connection: Some(profile.connect().unwrap()),
        profile,
        start: Start::new("guide", std::path::Path::new("/a"), "claude", None, None).unwrap(),
        create: None,
        request_id: first.into(),
        elsewhere: None,
    };
    // No result yet: Try again asks about the same request, which then answers.
    assert_eq!(attempt(&request, false), Answer::Unknown(None));
    // A home that moves says nothing of that request.
    let said = agent_interface_roster::profiles::Error::HomeMoving { retry_after: 30 }
        .home_refusal()
        .unwrap();
    assert_eq!(attempt(&request, true), Answer::Unknown(Some(said.into())));
    // Nor does a service that changed since. Going back would drop the request,
    // so the page doesn't ask for that.
    let Answer::Unknown(Some(since)) = attempt(&request, true) else {
        panic!("the earlier send has no known result")
    };
    assert!(!since.contains("Go back"), "{since}");
    assert!(since.contains("look for the agent"), "{since}");
    assert_eq!(attempt(&request, true), Answer::Started("guide".into()));
    // A refusal is final: what follows it is a new request with a new ID.
    request.request_id = "019a7c105c407a108b203c40d5e6f709".into();
    assert_eq!(
        attempt(&request, false),
        Answer::Refused("guide is taken".into())
    );
    // Nor was a first one taken by either.
    assert_eq!(attempt(&request, false), Answer::Stopped(said.into()));
    let other = crate::desktop::profile_management::secrets::CHANGED;
    assert_eq!(attempt(&request, false), Answer::Stopped(other.into()));
    let requests = server.join().unwrap();
    let id = |at: usize| {
        requests[at]
            .lines()
            .find_map(|line| line.strip_prefix("x-agent-interface-request-id: "))
            .map(str::to_owned)
    };
    assert_eq!(id(1).as_deref(), Some(first));
    assert_eq!(id(2).as_deref(), Some(first));
    assert_eq!(id(3).as_deref(), Some(first));
    assert_eq!(id(4).as_deref(), Some(first));
    assert_eq!(id(5).as_deref(), Some("019a7c105c407a108b203c40d5e6f709"));
}

/// Add agent holds no connection: each try reads the profile's entry anew, and
/// one that names another machine by now, or speaks another protocol, is
/// refused before anything is sent.
#[test]
fn a_service_that_changed_before_a_repeat_is_said_as_one_that_refused_it() {
    let (directory, profile, server) = served_socket(Vec::new());
    // Nothing listens from here on: a try that connected would say that the
    // profile could not be reached.
    server.join().unwrap();
    let mut entry = served_identity();
    entry["state"] = "serving".into();
    entry["socket"] = serde_json::json!(directory.path().join("api.sock"));
    entry["tmux_socket"] = "/run/profile/tmux.sock".into();
    entry["credential_reference"] = serde_json::json!({"type": "socket"});
    let mut elsewhere = entry.clone();
    elsewhere["machine"]["id"] = "6f2c9e0d1b7a4e38".into();
    let mut newer = entry;
    newer["protocol_version"] = 3.into();
    let mut request = Request {
        client: no_client(),
        connection: None,
        profile,
        start: Start::new("guide", std::path::Path::new("/a"), "claude", None, None).unwrap(),
        create: None,
        request_id: "019a7c105c407a108b203c40d5e6f708".into(),
        elsewhere: None,
    };
    let other = crate::desktop::profile_management::secrets::CHANGED;
    for entry in [elsewhere, newer] {
        request.client = super::super::tests::fake_show_cli(directory.path(), &entry);
        assert_eq!(attempt(&request, false), Answer::Stopped(other.into()));
        let Answer::Unknown(Some(since)) = attempt(&request, true) else {
            panic!("the earlier send has no known result")
        };
        assert!(since.contains("look for the agent"), "{since}");
    }
}

/// For a request with a connection, which asks none.
fn no_client() -> Client {
    Client::for_test("no-client".into(), "/".into(), Vec::new())
}

#[test]
fn setup_status_outcomes_main_button_and_answer_mapping_cover_recovery_states() {
    use agent_interface_roster::profiles::{Error as ProfileError, setup::start::Readiness};

    // Prepared, Submitted-unknown, and Started statuses.
    let mut s = snapshot();
    s.phase = Phase::Prepared;
    assert_eq!(status(&s), "Saved, not submitted");
    assert_eq!(saved_open(Some(&s)), Some(true));
    assert_eq!(
        main_button(None, Some(&s)),
        Some(("Try again", Then::Replay))
    );

    s.phase = Phase::Submitted;
    assert_eq!(status(&s), "Setup outcome not confirmed");
    assert_eq!(then(Some(&s)), Then::Replay);

    // Started snapshot reports "Agent started" and produces no error outcome.
    let mut ready = event(&s);
    ready.code = Some("agent_ready".into());
    ready.ready_agent = Some("worker".into());
    s.first_result = Some(ready);
    assert!(started(&s));
    assert_eq!(status(&s), "Agent started");
    assert!(outcome(&s).is_none());

    // Old Core refusing `orchestrator` gets the targeted upgrade/More-options remedy.
    let mut old_core = event(&s);
    old_core.status = "action_required".into();
    old_core.code = Some("invalid_request".into());
    old_core.retry = Some("new_request".into());
    old_core.message = Some("unknown field `orchestrator`".into());
    s.first_result = Some(old_core);
    let text = outcome(&s).unwrap();
    assert!(text.contains("agent-interface upgrade"), "{text}");
    assert_eq!(
        main_button(None, Some(&s)),
        Some(("Start again", Then::Fresh))
    );

    // Unknown retry token keeps request open without offering replay (Then::Wait -> None button).
    let mut unknown_retry = event(&s);
    unknown_retry.status = "action_required".into();
    unknown_retry.code = Some("service_unavailable".into());
    unknown_retry.retry = Some("future_mode".into());
    s.first_result = Some(unknown_retry);
    assert!(!s.closed());
    assert_eq!(then(Some(&s)), Then::Wait);
    assert_eq!(main_button(None, Some(&s)), None);
    let text = outcome(&s).unwrap();
    assert!(text.contains("agent-interface up --detach"), "{text}");
    assert!(text.contains("kept open and not sent again"), "{text}");

    // Served main_button distinguishes unknown outcome (Replay) vs stopped (Fresh).
    let unknown = Some(Answer::Unknown(Some("lost reply".into())));
    let stopped = Some(Answer::Stopped("conflict".into()));
    assert_eq!(
        main_button(Some(&unknown), None),
        Some(("Try again", Then::Replay))
    );
    assert_eq!(
        main_button(Some(&stopped), None),
        Some(("Try again", Then::Fresh))
    );

    // Served answer mapping covers started, exited-with-reason and refused.
    assert_eq!(
        answer(Ok(Started {
            ok: true,
            name: "guide".into(),
            ready: Readiness::NotWaited,
            reason: None,
            evidence: vec![],
        })),
        Answer::Started("guide".into())
    );
    assert!(matches!(
        answer(Ok(Started {
            ok: false,
            name: "guide".into(),
            ready: Readiness::NotWaited,
            reason: None,
            evidence: vec![],
        })),
        Answer::Stopped(why) if why.contains("exited right after starting")
    ));
    assert_eq!(
        answer(Err(AddError::Refused("bad folder".into()))),
        Answer::Refused("bad folder".into())
    );
    assert_eq!(
        answer(Err(AddError::Connection(ProfileError::Refused(422)))),
        Answer::Stopped("The profile refused the start (422).".into())
    );
}

#[test]
fn progress_matches_rejects_mismatched_stale_and_out_of_order_events() {
    let s = snapshot();
    let make_progress = |key: &str, profile: &str, req: &str, rev: u64, seq: u64| Progress {
        key: key.into(),
        revision: rev,
        event: Event {
            profile_id: profile.into(),
            request_id: req.into(),
            sequence: seq,
            ..event(&s)
        },
    };

    let valid = make_progress(&s.key, &s.profile_id, &s.request_id, s.revision + 1, 1);
    assert!(!progress_matches(None, None, &s.key, &valid));
    assert!(progress_matches(Some(&s), None, &s.key, &valid));

    // Reject wrong key, profile, request_id, or non-advancing revision vs snapshot.
    assert!(!progress_matches(
        Some(&s),
        None,
        &s.key,
        &make_progress("other", &s.profile_id, &s.request_id, s.revision + 1, 1)
    ));
    assert!(!progress_matches(
        Some(&s),
        None,
        &s.key,
        &make_progress(&s.key, "other", &s.request_id, s.revision + 1, 1)
    ));
    assert!(!progress_matches(
        Some(&s),
        None,
        &s.key,
        &make_progress(&s.key, &s.profile_id, "other", s.revision + 1, 1)
    ));
    assert!(!progress_matches(
        Some(&s),
        None,
        &s.key,
        &make_progress(&s.key, &s.profile_id, &s.request_id, s.revision, 9)
    ));

    // Against previous progress: require higher revision, or same revision with higher sequence.
    assert!(!progress_matches(
        Some(&s),
        Some(&valid),
        &s.key,
        &make_progress(&s.key, &s.profile_id, &s.request_id, s.revision + 1, 1)
    ));
    assert!(progress_matches(
        Some(&s),
        Some(&valid),
        &s.key,
        &make_progress(&s.key, &s.profile_id, &s.request_id, s.revision + 1, 2)
    ));
    let ahead = make_progress(&s.key, &s.profile_id, &s.request_id, s.revision + 2, 0);
    assert!(progress_matches(Some(&s), Some(&valid), &s.key, &ahead));
    // A lower revision with a much higher sequence must still be rejected.
    assert!(!progress_matches(
        Some(&s),
        Some(&ahead),
        &s.key,
        &make_progress(&s.key, &s.profile_id, &s.request_id, s.revision + 1, 99)
    ));
}

/// Run until the start that `starting` looks at was answered. It has a thread
/// of its own, so the test's executor can be idle before that.
#[track_caller]
fn until_answered(cx: &mut gpui::VisualTestContext, starting: impl Fn(&gpui::App) -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        cx.run_until_parked();
        if !cx.read(&starting) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the start wasn't answered"
        );
        std::thread::yield_now();
    }
}

/// [`until_answered`] for the start that `page` shows, if any.
#[track_caller]
pub(in crate::desktop::profile_management) fn until_page_answered(
    cx: &mut gpui::VisualTestContext,
    page: &Entity<crate::desktop::profile_management::Management>,
) {
    until_answered(cx, |cx| {
        let setup = page.read(cx).setup.as_ref();
        setup.is_some_and(|(pane, _)| pane.read(cx).starting())
    });
}

fn started_reply(name: &str) -> serde_json::Value {
    serde_json::json!({
        "ok": true,
        "session": name,
        "name": name,
        "working_directory": "/tmp",
        "runtime": "claude",
        "model": null,
        "repo": "",
        "already_existed": false,
        "ready": "not_waited",
        "evidence": []
    })
}

#[cfg(target_os = "linux")]
#[test]
fn two_slow_first_agent_starts_leave_linux_workers_available() {
    use crate::desktop::views::dispatch_tests::two_slow_answers;

    let dir = tempfile::tempdir().unwrap();
    let answers = two_slow_answers(
        "POST",
        |_| "/api/agents/start".into(),
        |executor, core, name| {
            let request = Request {
                client: no_client(),
                profile: core.profile(),
                connection: Some(core.connection()),
                start: Start::new(name, dir.path(), "claude", None, None).unwrap(),
                create: None,
                request_id: uuid::Uuid::now_v7().simple().to_string(),
                elsewhere: None,
            };
            dispatch(request, false, executor)
        },
    );
    for answer in answers {
        assert!(matches!(answer, Answer::Refused(_)), "{answer:?}");
    }
}

#[gpui::test]
fn served_start_creates_requested_folder_and_emits_open_agent_and_back(
    cx: &mut gpui::TestAppContext,
) {
    crate::desktop::tests::allow_external_wakes(cx);
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("fresh-agent");
    let server = crate::desktop::tests::FakeCore::start("setup-start");
    server.enqueue(
        "POST",
        "/api/agents/start",
        crate::desktop::tests::FakeReply::ok(started_reply("worker")),
    );
    let request_id = "019a7c105c407a108b203c40d5e6f701";
    let request = Request {
        client: no_client(),
        profile: server.profile(),
        connection: Some(server.connection()),
        start: Start::new("worker", &folder, "claude", None, None).unwrap(),
        create: Some(folder.clone()),
        request_id: request_id.into(),
        elsewhere: None,
    };

    let opened = std::rc::Rc::new(std::cell::RefCell::new(None::<(String, String)>));
    let opened_ref = opened.clone();
    let backed = std::rc::Rc::new(std::cell::Cell::new(false));
    let backed_ref = backed.clone();

    let window = cx.add_window(|_, cx| Pane::served(request, "Back", cx));
    let pane = window.root(cx).unwrap();
    let _open_sub = cx.update(|cx| {
        cx.subscribe(&pane, move |_, event: &Open, _| {
            if let Open::Agent { profile_id, name } = event {
                *opened_ref.borrow_mut() = Some((profile_id.clone(), name.clone()));
            }
        })
    });
    let _back_sub = cx.update(|cx| {
        cx.subscribe(&pane, move |_, _: &Back, _| {
            backed_ref.set(true);
        })
    });
    let cx = gpui::VisualTestContext::from_window(*window, cx).into_mut();
    cx.refresh().unwrap();
    until_answered(cx, |cx| pane.read(cx).starting());

    assert!(folder.is_dir());
    let post = server.wait_for_request(0, "POST", "/api/agents/start");
    assert_eq!(
        post.header("X-Agent-Interface-Request-ID"),
        Some(request_id)
    );
    assert_eq!(
        *opened.borrow(),
        Some((server.profile_id().to_owned(), "worker".into()))
    );
    assert!(backed.get());
}

#[gpui::test]
fn served_start_on_another_machine_stays_open_without_opening_local_pane_until_escape(
    cx: &mut gpui::TestAppContext,
) {
    crate::desktop::tests::allow_external_wakes(cx);
    let server = crate::desktop::tests::FakeCore::start("setup-elsewhere");
    server.enqueue(
        "POST",
        "/api/agents/start",
        crate::desktop::tests::FakeReply::ok(started_reply("worker-2")),
    );
    let request = Request {
        client: no_client(),
        profile: server.profile(),
        connection: Some(server.connection()),
        start: Start::on_machine(
            "worker",
            "buildbox01",
            "acme/app",
            Some("claude"),
            None,
            None,
        )
        .unwrap(),
        create: None,
        request_id: "019a7c105c407a108b203c40d5e6f702".into(),
        elsewhere: Some("build-box".into()),
    };

    let opened = std::rc::Rc::new(std::cell::Cell::new(false));
    let opened_ref = opened.clone();
    let backed = std::rc::Rc::new(std::cell::Cell::new(false));
    let backed_ref = backed.clone();

    let window = cx.add_window(|_, cx| Pane::served(request, "Back", cx));
    let pane = window.root(cx).unwrap();
    let _open_sub = cx.update(|cx| {
        cx.subscribe(&pane, move |_, _: &Open, _| {
            opened_ref.set(true);
        })
    });
    let _back_sub = cx.update(|cx| {
        cx.subscribe(&pane, move |_, _: &Back, _| {
            backed_ref.set(true);
        })
    });
    let cx = gpui::VisualTestContext::from_window(*window, cx).into_mut();
    cx.refresh().unwrap();
    until_answered(cx, |cx| pane.read(cx).starting());

    pane.read_with(cx, |view, _| {
        assert!(view.running());
        assert!(!view.finished);
    });
    // Core gave it a number, as the profile had a worker.
    cx.refresh().unwrap();
    assert!(cx.debug_bounds("worker-2 started").is_some(), "by its name");
    assert!(!opened.get());
    assert!(!backed.get());

    pane.update_in(cx, |view, window, cx| window.focus(&view.focus, cx));
    cx.simulate_keystrokes("escape");
    cx.refresh().unwrap();
    cx.run_until_parked();

    assert!(backed.get());
}

#[gpui::test]
fn served_start_unknown_outcome_retries_under_same_request_id(cx: &mut gpui::TestAppContext) {
    crate::desktop::tests::allow_external_wakes(cx);
    let dir = tempfile::tempdir().unwrap();
    let server = crate::desktop::tests::FakeCore::start("setup-retry");
    server.enqueue(
        "POST",
        "/api/agents/start",
        crate::desktop::tests::FakeReply::refused(
            504,
            "outcome_unknown",
            "what came of it is not known",
        ),
    );
    server.enqueue(
        "POST",
        "/api/agents/start",
        crate::desktop::tests::FakeReply::ok(started_reply("worker")),
    );
    let request_id = "019a7c105c407a108b203c40d5e6f703";
    let request = Request {
        client: no_client(),
        profile: server.profile(),
        connection: Some(server.connection()),
        start: Start::new("worker", dir.path(), "claude", None, None).unwrap(),
        create: None,
        request_id: request_id.into(),
        elsewhere: None,
    };

    let (pane, cx) = cx.add_window_view(|_, cx| Pane::served(request, "Back", cx));
    cx.refresh().unwrap();
    until_answered(cx, |cx| pane.read(cx).starting());

    pane.read_with(cx, |view, _| {
        assert!(!view.running());
    });

    assert!(pane.update(cx, |view, cx| view.retry(cx)));
    cx.refresh().unwrap();
    until_answered(cx, |cx| pane.read(cx).starting());

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].header("X-Agent-Interface-Request-ID"),
        Some(request_id)
    );
    assert_eq!(
        requests[1].header("X-Agent-Interface-Request-ID"),
        Some(request_id)
    );
}

fn setup_prepared_fixture(dir: &std::path::Path, profile_id: &str, request_id: &str) -> Prepared {
    let entry = serde_json::json!({
        "state": "serving",
        "protocol_version": 2,
        "core_version": "0.3.0",
        "profile_id": profile_id,
        "display_name": "Work",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"},
        "home": true,
        "socket": dir.join("api.sock"),
        "tmux_socket": dir.join("tmux.sock"),
        "credential_reference": {"type": "socket"}
    });
    let profile = Profile::parse(&serde_json::to_vec(&entry).unwrap()).unwrap();
    Prepared::first_agent(
        request_id,
        &profile,
        agent_interface_roster::profiles::setup::Agent {
            name: "worker".into(),
            directory: dir.to_path_buf(),
            create_directory: false,
            runtime: "codex".into(),
            model: None,
            brief: agent_interface_roster::profiles::setup::Brief::Template {
                template: "orchestrator-v1".into(),
            },
            orchestrator: false,
            mode: agent_interface_roster::profiles::setup::Mode::Sandboxed,
        },
        false,
    )
    .unwrap()
}

#[gpui::test]
fn setup_history_opens_saved_request_and_forgetting_clears_it_from_history(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let profile_id = "0a1b2c3d4e5f";
    let request_id = "019a8f3f1a2b7c3d8e4f5a6b7c8d9e12";
    let executable = crate::desktop::tests::write_test_script(&root, "core", "#!/bin/sh\nexit 1\n");
    let client = Client::for_test(
        executable,
        root.clone(),
        vec![("PATH".into(), "/usr/bin:/bin".into())],
    );
    let journal = journal::Journal::open(&root.join("profile-setup")).unwrap();
    let controller = Controller::new(journal, &client);
    let saved = controller
        .enqueue(setup_prepared_fixture(&root, profile_id, request_id))
        .unwrap();

    let pane_client = client.clone();
    let (pane, cx) = cx
        .add_window_view(|_, cx| Pane::new(pane_client, root.clone(), Some(profile_id.into()), cx));
    cx.refresh().unwrap();
    cx.run_until_parked();

    pane.read_with(cx, |view, _| match &view.page {
        Page::History { rows, .. } => {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].0, saved.key);
        }
        _ => panic!("expected Page::History"),
    });

    pane.update_in(cx, |view, _, cx| {
        let ticket = view.ticket.0.clone();
        view.open(&saved.key, &ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    pane.read_with(cx, |view, _| match &view.page {
        Page::Operation {
            key,
            snapshot: Some(snapshot),
            ..
        } => {
            assert_eq!(key, &saved.key);
            assert_eq!(snapshot.phase, Phase::Prepared);
        }
        _ => panic!("expected loaded Page::Operation"),
    });

    pane.update_in(cx, |view, _, cx| {
        let ticket = view.ticket.0.clone();
        view.forget(&ticket, cx);
    });
    cx.refresh().unwrap();
    cx.run_until_parked();

    pane.read_with(cx, |view, _| match &view.page {
        Page::History { rows, .. } => assert!(rows.is_empty()),
        _ => panic!("expected empty Page::History after forget"),
    });

    // Reopen the journal from disk to prove the forgotten record is persisted as removed.
    let reopened = journal::Journal::open(&root.join("profile-setup")).unwrap();
    let reopened_controller = Controller::new(reopened, &client);
    assert!(matches!(
        reopened_controller.read(&saved.key),
        Err(crate::profiles::setup_controller::Error::Missing)
    ));
}
#[test]
fn a_cli_that_did_not_start_says_why_and_what_may_follow() {
    let mut s = snapshot();
    let mut failed = event(&s);
    failed.status = "failed".into();
    failed.code = Some("launch_failed".into());
    failed.retry = Some("none".into());
    s.first_result = Some(failed);
    // Where Agent Interface Core could not forget the agent: look at it.
    let said = outcome(&s).unwrap();
    assert!(said.starts_with("The agent's CLI didn't start. "), "{said}");
    assert!(said.contains("listed under Agents"), "{said}");
    // One that removes it again says why and allows a new request.
    let result = s.first_result.as_mut().unwrap();
    result.retry = Some("new_request".into());
    result.message = Some("the agent's CLI did not start: no Landlock".into());
    let said = outcome(&s).unwrap();
    assert!(
        said.starts_with("The agent's CLI did not start: no Landlock. "),
        "{said}"
    );
    assert!(said.ends_with("then start again."), "{said}");
    // A message setup cut short keeps its ellipsis without a stop after it.
    let result = s.first_result.as_mut().unwrap();
    result.message = Some("the agent's CLI did not start: orchestrator is reg\u{2026}".into());
    let said = outcome(&s).unwrap();
    assert!(said.contains("is reg\u{2026} Change"), "{said}");
    // A blank message from a code this app doesn't know says nothing more.
    let result = s.first_result.as_mut().unwrap();
    result.code = Some("something_new".into());
    result.message = Some(" ".into());
    let said = outcome(&s).unwrap();
    assert!(said.starts_with("Setup said nothing more. "), "{said}");
}
