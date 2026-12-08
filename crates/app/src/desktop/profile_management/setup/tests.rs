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
    let (said, code) = outcome(&s).unwrap();
    assert_eq!(code, "sandbox_unavailable");
    assert!(
        said.contains("cannot sandbox codex: Landlock is not supported"),
        "{said}"
    );
    assert!(said.contains("Only a new request can follow"), "{said}");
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
        "state": "serving", "protocol_version": 2, "backbone_version": "0.2.0",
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
                let version = agent_interface_roster::profiles::MINIMUM_BACKBONE.to_string();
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
        "protocol_version": 2, "backbone_version": "0.2.0",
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
    let (_directory, profile, server) = served_socket(vec![
        (200, identity),
        (504, unknown),
        (200, started),
        (409, taken),
    ]);
    let first = "019a7c105c407a108b203c40d5e6f708";
    let mut request = Request {
        connection: Some(profile.connect().unwrap()),
        profile,
        start: Start::new("guide", std::path::Path::new("/a"), "claude", None, None).unwrap(),
        create: None,
        request_id: first.into(),
        elsewhere: None,
    };
    // No result yet: Try again asks about the same request, which then answers.
    assert_eq!(attempt(&request, false), Answer::Unknown(None));
    assert_eq!(attempt(&request, true), Answer::Started("guide".into()));
    // A refusal is final: what follows it is a new request with a new ID.
    request.request_id = "019a7c105c407a108b203c40d5e6f709".into();
    assert_eq!(
        attempt(&request, false),
        Answer::Stopped("guide is taken".into())
    );
    let requests = server.join().unwrap();
    let id = |at: usize| {
        requests[at]
            .lines()
            .find_map(|line| line.strip_prefix("x-backbone-request-id: "))
            .map(str::to_owned)
    };
    assert_eq!(id(1).as_deref(), Some(first));
    assert_eq!(id(2).as_deref(), Some(first));
    assert_eq!(id(3).as_deref(), Some("019a7c105c407a108b203c40d5e6f709"));
}

#[test]
fn setup_status_outcomes_main_button_and_answer_mapping_cover_recovery_states() {
    use agent_interface_roster::profiles::{Error as ProfileError, setup::start::Readiness};

    // Prepared, Submitted-unknown, CancelPending-unknown, and Started statuses.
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

    s.phase = Phase::CancelPending;
    assert_eq!(status(&s), "Cancellation outcome not confirmed");
    assert_eq!(saved_open(Some(&s)), Some(false));
    assert_eq!(main_button(None, Some(&s)), None);

    // Started snapshot reports "Agent started" and produces no error outcome.
    s.phase = Phase::Submitted;
    let mut ready = event(&s);
    ready.code = Some("agent_ready".into());
    ready.ready_agent = Some("worker".into());
    s.first_result = Some(ready);
    assert!(started(&s));
    assert_eq!(status(&s), "Agent started");
    assert!(outcome(&s).is_none());

    // Old Backbone refusing `orchestrator` gets the targeted upgrade/More-options remedy.
    let mut old_backbone = event(&s);
    old_backbone.status = "action_required".into();
    old_backbone.code = Some("invalid_request".into());
    old_backbone.retry = Some("new_request".into());
    old_backbone.message = Some("unknown field `orchestrator`".into());
    s.first_result = Some(old_backbone);
    let (text, code) = outcome(&s).unwrap();
    assert_eq!(code, "invalid_request");
    assert!(text.contains("backbone upgrade"), "{text}");
    assert_eq!(
        main_button(None, Some(&s)),
        Some(("Start a new request", Then::Fresh))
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
    let (text, _) = outcome(&s).unwrap();
    assert!(text.contains("backbone up --detach"), "{text}");
    assert!(text.contains("kept open and not sent again"), "{text}");

    // Served main_button and heading distinguish unknown outcome (Replay) vs stopped (Fresh).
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
    assert_eq!(
        heading("guide", unknown.as_ref()),
        "Not known whether guide started"
    );
    assert_eq!(heading("guide", stopped.as_ref()), "guide didn't start");

    // Stage descriptions map provider steps cleanly.
    assert_eq!(stage(Some("agent"), "guide"), "Creating guide…");
    assert_eq!(stage(Some("launch"), "guide"), "Opening its terminal…");
    assert_eq!(stage(Some("ready"), "guide"), "Opening its terminal…");
    assert_eq!(stage(None, "guide"), "Checking the tool…");

    // Served answer mapping covers started, exited-with-reason, refused, binding change, and transport error.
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
        Answer::Stopped("bad folder".into())
    );
    assert_eq!(
        answer(Err(AddError::Connection(ProfileError::Refused(422)))),
        Answer::Stopped("The profile refused the start (422).".into())
    );
    assert!(matches!(
        answer(Err(AddError::Connection(ProfileError::BindingMismatch))),
        Answer::Stopped(why) if why.contains("service changed")
    ));
    assert_eq!(
        answer(Err(AddError::Connection(ProfileError::Unavailable))),
        Answer::Unknown(None)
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
    assert!(progress_matches(
        Some(&s),
        Some(&valid),
        &s.key,
        &make_progress(&s.key, &s.profile_id, &s.request_id, s.revision + 2, 0)
    ));
}
