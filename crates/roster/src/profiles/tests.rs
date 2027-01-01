use super::*;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::unix::net::UnixListener,
    sync::Mutex,
    thread,
    time::Instant,
};

fn profile_at(directory: &Path, socket: &str) -> (Profile, Value) {
    let mut entry = served_entry(socket);
    entry["tmux_socket"] = json!(directory.join("tmux.sock"));
    let profile = Profile::parse(&serde_json::to_vec(&entry).unwrap()).unwrap();
    (profile, handshake(entry))
}

/// The service's `/api/profile` reply for a listed `entry`.
fn handshake(mut entry: Value) -> Value {
    for field in ["state", "socket", "tmux_socket", "credential_reference"] {
        entry.as_object_mut().unwrap().remove(field);
    }
    entry
}

/// A choice made from an older list, without a registration.
fn chosen(name: &str) -> super::access::Chosen {
    super::access::Chosen {
        name: name.into(),
        registration_id: None,
    }
}

fn serve(listener: UnixListener, replies: Vec<(u16, Value)>) -> thread::JoinHandle<Vec<String>> {
    serve_replies(listener, replies, true, |_| false)
}

/// The service's `GET /health` reply for `version`.
fn health(version: &str) -> Value {
    json!({"status": "ok", "version": version})
}

/// Answer each request with the next of `replies`, in order. With `healthy`,
/// a `GET /health` gets [`MINIMUM_CORE`] without taking a reply or being
/// recorded.
fn serve_replies(
    listener: UnixListener,
    replies: Vec<(u16, Value)>,
    healthy: bool,
    mut hook: impl FnMut(usize) -> bool + Send + 'static,
) -> thread::JoinHandle<Vec<String>> {
    thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let mut requests = Vec::new();
        for (at, (status, body)) in replies.into_iter().enumerate() {
            let (mut stream, request) = loop {
                let (mut stream, request) = next_request(&listener);
                // Existing mutation fixtures describe a Core before registration checks.
                if healthy && request.starts_with("get /api/profile/home ") {
                    reply(
                        &mut stream,
                        404,
                        r#"{"detail":{"code":"not_found","message":"the API has no such route"}}"#,
                    )
                    .unwrap();
                    continue;
                }
                if !(healthy && request.starts_with("get /health ")) {
                    break (stream, request);
                }
                let body = health(&MINIMUM_CORE.to_string()).to_string();
                reply(&mut stream, 200, &body).unwrap();
            };
            requests.push(request);
            let cancelled = hook(at);
            // No Content has no body.
            let body = if status == 204 {
                String::new()
            } else {
                body.to_string()
            };
            if let Err(error) = reply(&mut stream, status, &body) {
                assert!(
                    cancelled
                        && matches!(
                            error.kind(),
                            std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset
                        ),
                    "{error}"
                );
            }
        }
        requests
    })
}

/// Send one reply in a single write. In pieces, the end of a refusal can meet a
/// closed socket: its reader needs the status alone and hangs up after it.
fn reply(
    stream: &mut std::os::unix::net::UnixStream,
    status: u16,
    body: &str,
) -> std::io::Result<()> {
    let length = body.len();
    let whole = format!(
        "HTTP/1.1 {status} Fixture\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
    );
    stream.write_all(whole.as_bytes())
}

/// Accept the next request and read it, lowercased.
fn next_request(listener: &UnixListener) -> (std::os::unix::net::UnixStream, String) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(5))
            }
            Err(error) => panic!("fixture accept: {error}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        header.push(byte[0]);
        assert!(header.len() < 8192);
    }
    let mut request = String::from_utf8(header).unwrap().to_ascii_lowercase();
    if let Some(length) = request
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
    {
        let mut body = vec![0; length.trim().parse().unwrap()];
        stream.read_exact(&mut body).unwrap();
        request.push_str(&String::from_utf8(body).unwrap().to_ascii_lowercase());
    }
    (stream, request)
}

#[test]
fn connect_refuses_an_older_or_unreadable_core_before_its_handshake() {
    let long = format!("0.0.9-{}", "a".repeat(60));
    let cases = [
        (200, health("0.0.9"), Some("0.0.9")),
        // Protocol 1 builds report 0.1.0.
        (200, health("0.1.0"), Some("0.1.0")),
        // Releases before the minimum.
        (200, health("0.3.0"), Some("0.3.0")),
        (200, health("0.5.8"), Some("0.5.8")),
        // A pre-release of the minimum is older than it.
        (200, health("0.5.9-rc.1"), Some("0.5.9-rc.1")),
        (200, json!({"status": "ok"}), None),
        (200, json!({"version": 1}), None),
        (200, json!(["0.1.0"]), None),
        (200, health("latest"), None),
        (200, health(&long), None),
        (404, json!({}), None),
    ];
    for (status, reply, outdated) in cases {
        let (directory, listener, socket) = crate::transport::tests::local_listener();
        let (profile, _) = profile_at(directory.path(), &socket);
        let server = serve_replies(listener, vec![(status, reply)], false, |_| false);
        match (profile.connect().err(), outdated) {
            (Some(Error::Outdated(running)), Some(version)) => {
                assert_eq!(running.as_str(), version)
            }
            (Some(Error::VersionUnknown), None) => {}
            (error, _) => panic!("{status} {outdated:?}: {error:?}"),
        }
        assert_eq!(server.join().unwrap().len(), 1);
    }
}

#[test]
fn connection_pins_identity_through_followup_and_replacement() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let mismatch = json!({"detail": {"code": "binding_mismatch", "message": "Profile binding does not match."}});
    let server = serve(
        listener,
        vec![(200, identity), (200, json!({})), (409, mismatch)],
    );
    let connection = profile.connect().unwrap();
    assert_eq!(connection.identity().lifecycle_id, "5f2c9e0d1b7a4e38");
    assert_eq!(connection.tmux_socket(), directory.path().join("tmux.sock"));
    let response = connection
        .response("/api/example", Some(vec![]), 1024)
        .unwrap();
    assert_eq!(response.status, 200);
    // The same path now refuses the connection. No unbound retry follows.
    assert_eq!(
        connection
            .response("/api/example", Some(vec![]), 1024)
            .err(),
        Some(Error::BindingMismatch)
    );
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests[1].starts_with("post /api/example "));
    for request in requests {
        assert!(request.contains("x-agent-interface-profile-id: 0a1b2c3d4e5f\r\n"));
        assert!(!request.contains("authorization"));
    }
}

#[test]
fn a_reply_of_exactly_the_limit_is_read_and_one_byte_more_is_refused() {
    use crate::transport::tests::{ok, serve_on, served_connection};
    let (_directory, connection, listener) = served_connection();
    let chunk = |data: &str| format!("{:x}\r\n{data}\r\n", data.len());
    let half = "x".repeat(RESPONSE_LIMIT / 2);
    let replies = [
        ok(&"x".repeat(RESPONSE_LIMIT)),
        ok(&"x".repeat(RESPONSE_LIMIT + 1)),
        // The same excess in several chunks, with no length declared up front.
        format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{}{}0\r\n\r\n",
            chunk(&half),
            chunk(&format!("{half}x")),
        ),
    ];
    let mut read = Vec::new();
    for reply in replies {
        let server = serve_on(listener.try_clone().unwrap(), None, reply, Duration::ZERO);
        read.push(
            connection
                .response("/api/example", None, RESPONSE_LIMIT)
                .map(|response| response.body.len()),
        );
        server.join().unwrap();
    }
    assert_eq!(
        read,
        [Ok(RESPONSE_LIMIT), Err(Error::Invalid), Err(Error::Invalid)]
    );
}

#[test]
fn handshake_rejects_another_profile_machine_or_run_and_an_unsupported_service() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let wrong = |field: &str, value: Value| {
        let mut reply = identity.clone();
        reply[field] = value;
        (200, reply)
    };
    let required =
        json!({"detail": {"code": "binding_required", "message": "Profile binding is required."}});
    let server = serve(
        listener,
        vec![
            wrong("profile_id", json!("1a2b3c4d5e6f")),
            wrong("machine", json!({"id": "other-machine"})),
            wrong("instance_id", json!("0190c3a2c1107a3b8c9d0e1f2a3b4c5e")),
            (404, json!({})),
            (409, required),
            wrong("protocol_version", json!(3)),
            // A service from before protocol 2 would refuse its requests.
            wrong("protocol_version", json!(1)),
        ],
    );
    assert_eq!(profile.connect().err(), Some(Error::BindingMismatch));
    assert_eq!(profile.connect().err(), Some(Error::BindingMismatch));
    assert_eq!(profile.connect().err(), Some(Error::BindingMismatch));
    assert_eq!(profile.connect().err(), Some(Error::Refused(404)));
    assert_eq!(profile.connect().err(), Some(Error::BindingRequired));
    assert_eq!(profile.connect().err(), Some(Error::Unsupported));
    assert_eq!(profile.connect().err(), Some(Error::Unsupported));
    assert_eq!(server.join().unwrap().len(), 7);
}

mod library_snapshots;

fn served_entry(socket: &str) -> Value {
    json!({
        "state": "serving", "protocol_version": 2, "core_version": "0.2.0",
        "profile_id": "0a1b2c3d4e5f", "display_name": "Work",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"}, "home": true,
        "socket": socket, "tmux_socket": "/run/profile/tmux.sock",
        "credential_reference": {"type": "socket"}
    })
}

mod access;
mod access_registration;

mod browser_handover;
mod browsers;
mod commands;
mod home_codes;
mod peer_shares;
mod peers;
mod preview_browser;
mod ssh;
pub(super) mod swarm_access;
mod swarm_preflight;
mod swarm_states;

#[test]
fn connection_agent_controls_reject_invalid_name_and_registration_without_requests() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    // Server accepts only the initial handshake; any follow-up request would hang/fail.
    let server = serve(listener, vec![(200, identity)]);

    let connection = profile.connect().unwrap();
    assert!(matches!(
        connection.start_agent("../bad", None, false, false),
        crate::lifecycle::Outcome::Refused(_)
    ));
    assert!(matches!(
        connection.stop_agent("coder", Some("bad reg!")),
        crate::lifecycle::ActionOutcome::Refused(_)
    ));

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 1);
}

#[test]
fn connection_start_agent_posts_resume_flag_and_maps_binding_mismatch() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let accepted = json!({
        "ok": true,
        "session": "coder",
        "already_existed": false,
        "ready": "not_waited",
        "reason": null,
    });
    let mismatch = json!({"detail": {"code": "binding_mismatch", "message": "Profile binding does not match."}});
    let server = serve(
        listener,
        vec![(200, identity), (200, accepted), (409, mismatch)],
    );

    let connection = profile.connect().unwrap();
    assert!(matches!(
        connection.start_agent("coder", None, true, false),
        crate::lifecycle::Outcome::Accepted(_)
    ));
    assert!(matches!(
        connection.start_agent("coder", None, false, true),
        crate::lifecycle::Outcome::Refused(msg) if msg.contains("profile binding was refused")
    ));

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests[1].starts_with("post /api/agents/coder/start "));
    assert!(requests[1].contains("\"resume\":true"));
    assert!(requests[1].contains("\"wait\":false"));
    assert!(requests[2].contains("\"resume\":false"));
    assert!(requests[2].contains("\"wait\":true"));
}

#[test]
fn connection_start_agent_in_posts_a_fresh_start_in_that_runtime() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let accepted =
        json!({"ok": true, "session": "coder", "already_existed": false, "ready": "ready"});
    let server = serve(listener, vec![(200, identity), (200, accepted)]);

    let connection = profile.connect().unwrap();
    assert!(matches!(
        connection.start_agent_in("coder", None, "codex"),
        crate::lifecycle::Outcome::Accepted(_)
    ));

    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("post /api/agents/coder/start "));
    assert!(requests[1].contains("\"runtime\":\"codex\""));
    assert!(requests[1].contains("\"resume\":false"));
    assert!(!requests[1].contains("\"model\""));
}

#[test]
fn connection_stop_agent_includes_registration_query() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let stopped = json!({"ok": true, "session": "coder"});
    let server = serve(listener, vec![(200, identity), (200, stopped)]);

    let connection = profile.connect().unwrap();
    let reg = "019a7b201f007a528b136c4d2e9f0a17";
    assert!(matches!(
        connection.stop_agent("coder", Some(reg)),
        crate::lifecycle::ActionOutcome::Done(_)
    ));

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].starts_with(&format!(
        "post /api/agents/coder/stop?expected_registration_id={reg} "
    )));
}

#[test]
fn connection_restart_agent_posts_resume_and_start_flags() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let server = serve(
        listener,
        vec![(200, identity), (200, json!({})), (200, json!({}))],
    );

    let connection = profile.connect().unwrap();
    assert!(matches!(
        connection.restart_agent("coder", None, false),
        crate::lifecycle::ActionOutcome::Restarting { .. }
    ));
    assert!(matches!(
        connection.restart_agent("coder", None, true),
        crate::lifecycle::ActionOutcome::Restarting { .. }
    ));

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(requests[1].starts_with("post /api/agents/coder/restart "));
    assert!(requests[1].contains("\"resume\":false"));
    assert!(requests[1].contains("\"start\":true"));
    assert!(requests[2].starts_with("post /api/agents/coder/restart "));
    assert!(requests[2].contains("\"resume\":true"));
    assert!(requests[2].contains("\"start\":true"));
}

/// What a start, a start in another CLI and a restart of the agent registered as
/// `REG` send to a Core that lists `capability`, and what they come to when it
/// refuses each.
fn starts_of_one_agent(capability: &str) -> (Vec<Value>, Vec<String>) {
    const REG: &str = "019a7b201f007a528b136c4d2e9f0a17";
    let refused = json!({"detail": {
        "code": "registration_changed", "message": "coder is another agent now."
    }});
    let (_dir, connection, server) = swarm_access::connect(capability, vec![(409, refused); 3]);
    let said = vec![
        connection
            .start_agent("coder", Some(REG), true, false)
            .message(),
        connection
            .start_agent_in("coder", Some(REG), "codex")
            .message(),
        connection
            .restart_agent("coder", Some(REG), false)
            .message(),
    ];
    let requests = server.join().unwrap();
    let bodies = requests[1..]
        .iter()
        .map(|request| swarm_access::body(request));
    (bodies.collect(), said)
}

#[test]
fn a_start_and_a_restart_name_the_agent_they_are_meant_for() {
    let (sent, said) = starts_of_one_agent("agent_start_restart_registration_v1");
    let expected = "019a7b201f007a528b136c4d2e9f0a17";
    assert_eq!(
        sent,
        [
            json!({"resume": true, "wait": false, "expected_registration_id": expected}),
            json!({
                "resume": false, "wait": true, "runtime": "codex",
                "expected_registration_id": expected
            }),
            json!({"resume": false, "start": true, "expected_registration_id": expected}),
        ]
    );
    assert_eq!(said, ["coder is another agent now."; 3]);
}

#[test]
fn a_core_that_checks_no_registration_is_sent_none() {
    let (sent, _) = starts_of_one_agent("home_moves_v1");
    assert_eq!(
        sent,
        [
            json!({"resume": true, "wait": false}),
            json!({"resume": false, "wait": true, "runtime": "codex"}),
            json!({"resume": false, "start": true}),
        ]
    );
}

#[test]
fn connection_remove_agent_stops_then_deletes_and_treats_404_stop_as_removed() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, json!({})),
            (200, json!({})),
            (404, json!({})),
        ],
    );

    let connection = profile.connect().unwrap();
    let reg = "019a7b201f007a528b136c4d2e9f0a17";
    assert_eq!(connection.remove_agent("coder", reg), Ok(()));
    // A 404 on stop counts as already removed without sending DELETE.
    assert_eq!(connection.remove_agent("coder", reg), Ok(()));

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 4);
    assert!(requests[1].starts_with(&format!(
        "post /api/agents/coder/stop?expected_registration_id={reg} "
    )));
    assert!(requests[2].starts_with(&format!(
        "delete /api/agents/coder?expected_registration_id={reg} "
    )));
    assert!(requests[3].starts_with(&format!(
        "post /api/agents/coder/stop?expected_registration_id={reg} "
    )));
}

#[test]
fn the_roster_reads_what_it_adds_to_the_agents_at_once() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let server = thread::spawn(move || {
        let answer = |mut stream: std::os::unix::net::UnixStream, body: Value| {
            let body = body.to_string();
            write!(
                stream,
                "HTTP/1.1 200 Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        };
        let next = |path: &str| {
            let (stream, request) = next_request(&listener);
            assert!(request.starts_with(&format!("get {path} ")), "{request}");
            stream
        };
        answer(next("/health"), health(&MINIMUM_CORE.to_string()));
        answer(next("/api/profile"), identity);
        answer(
            next("/api/agents"),
            json!({"items": [{"name": "coder", "state": "busy"}]}),
        );
        // None is answered until all three have been asked for.
        let waiting: Vec<_> = (0..3).map(|_| next_request(&listener)).collect();
        let mut asked = Vec::new();
        for (stream, request) in waiting {
            let path = request.split(' ').nth(1).unwrap().to_owned();
            answer(
                stream,
                match path.as_str() {
                    path if path.starts_with("/api/swarms") => json!({"items": []}),
                    "/api/status/services" => json!({"machines": []}),
                    _ => json!({"state": "dnd", "set_at": null}),
                },
            );
            asked.push(path);
        }
        asked.sort();
        asked
    });

    let roster = profile.connect().unwrap().roster().unwrap();
    assert_eq!(
        server.join().unwrap(),
        [
            "/api/presence",
            "/api/status/services",
            // Not the teams that have ended: nothing shows them, and they pile up.
            "/api/swarms?ended_since=9999-12-31t23:59:59z",
        ]
    );
    assert_eq!(roster.states["coder"], "busy");
    assert!(roster.swarms_read && roster.machines_read);
    assert!(roster.presence.is_some());
}

#[test]
fn capability_is_scoped_to_each_connected_instance() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let fixture: Value = serde_json::from_slice(include_bytes!(
        "../views/fixtures/profile-capabilities-sprint-b.json"
    ))
    .unwrap();
    let mut entry = fixture.clone();
    let map = entry.as_object_mut().unwrap();
    map.remove("capabilities");
    map.insert("state".into(), json!("serving"));
    map.insert("socket".into(), json!(&socket));
    map.insert(
        "tmux_socket".into(),
        json!(directory.path().join("tmux.sock")),
    );
    map.insert("credential_reference".into(), json!({"type": "socket"}));
    let profile = Profile::parse(&serde_json::to_vec(&entry).unwrap()).unwrap();

    let mut without_capability = fixture.clone();
    without_capability
        .as_object_mut()
        .unwrap()
        .remove("capabilities");

    let server = serve(
        listener,
        vec![
            (200, fixture),
            (200, without_capability.clone()),
            (200, without_capability),
        ],
    );

    let first = profile.connect().unwrap();
    assert!(first.runtime_skills_listed());
    // verify() checks the binding without rewriting the capability observed at connect().
    first.verify().unwrap();
    assert!(first.runtime_skills_listed());

    // A fresh connection reads its own /api/profile reply and never inherits an earlier one.
    let second = profile.connect().unwrap();
    assert!(!second.runtime_skills_listed());

    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        requests
            .iter()
            .all(|req| req.starts_with("get /api/profile "))
    );
}

const OLD_START: &str = "2026-12-24T23:36:30.917857248Z";
const NEW_START: &str = "2026-12-24T23:37:12.743784488Z";

/// What a run that began at `started` answers: `/health`, and `profile`.
fn run(started: &str, profile: Value) -> (Value, Value) {
    let mut health = health(&MINIMUM_CORE.to_string());
    health["started"] = json!(started);
    (health, profile)
}

/// Answer as the run in the first value given back does, which a test may
/// replace. The second counts the reads of `/api/profile`.
fn serve_run(
    listener: UnixListener,
    first: (Value, Value),
) -> (Arc<Mutex<(Value, Value)>>, impl Fn() -> usize) {
    let served = Arc::new(Mutex::new(first));
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (now, heard) = (Arc::clone(&served), Arc::clone(&asked));
    // It waits for the next request until the test's process ends.
    thread::spawn(move || {
        loop {
            let (mut stream, request) = next_request(&listener);
            let path = request.split(' ').nth(1).unwrap().to_owned();
            let body = {
                let served = now.lock().unwrap();
                match path.as_str() {
                    "/health" => served.0.to_string(),
                    "/api/profile" => served.1.to_string(),
                    _ => panic!("{request}"),
                }
            };
            heard.lock().unwrap().push(path);
            reply(&mut stream, 200, &body).unwrap();
        }
    });
    let handshakes = move || {
        let asked = asked.lock().unwrap();
        asked.iter().filter(|path| *path == "/api/profile").count()
    };
    (served, handshakes)
}

/// The service is upgraded while a connection to it is held, as under an open
/// app. Its next word on itself names another run, and what that one lists
/// counts from then on, for every clone.
#[test]
fn a_connection_held_over_an_upgrade_answers_as_the_new_run_does() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, mut old) = profile_at(directory.path(), &socket);
    old["home"] = json!(false);
    let mut new = old.clone();
    new["instance_id"] = json!("0190c3a2c1107a3b8c9d0e1f2a3b4c5e");
    new["home"] = json!(true);
    new["capabilities"] = json!(["setup_agent_mode_v1", "swarm_access_v1"]);
    let (served, handshakes) = serve_run(listener, run(OLD_START, old));
    let answers = |connection: &Connection| {
        [
            ("setup_agent_mode_v1", connection.setup_agent_mode_listed()),
            ("swarm_access_v1", connection.swarm_access_listed()),
            // Only a home that does not list these conversations says so.
            ("home", connection.keeps_code_conversations() == Some(false)),
        ]
    };
    let all = |said| ["setup_agent_mode_v1", "swarm_access_v1", "home"].map(|name| (name, said));

    let connection = profile.connect().unwrap();
    let cloned = connection.clone();
    connection.health().unwrap();
    assert_eq!(answers(&connection), all(false), "before the upgrade");
    assert_eq!(handshakes(), 1, "the same run was asked again");

    *served.lock().unwrap() = run(NEW_START, new);
    connection.health().unwrap();
    assert_eq!(answers(&connection), all(true), "after the upgrade");
    assert_eq!(answers(&cloned), all(true), "a clone from before it");
    assert_eq!(handshakes(), 2);
    connection.health().unwrap();
    cloned.health().unwrap();
    assert_eq!(handshakes(), 2, "the same run was asked again");
}

/// Until the new run has answered for this very profile, the old answers stand
/// and each pass asks again. Then all of them are the new run's.
#[test]
fn a_new_runs_answers_replace_the_old_ones_whole_once_it_gives_them() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, mut old) = profile_at(directory.path(), &socket);
    old["capabilities"] = json!(["swarm_access_v1"]);
    let mut new = old.clone();
    new["instance_id"] = json!("0190c3a2c1107a3b8c9d0e1f2a3b4c5e");
    new["capabilities"] = json!(["setup_agent_mode_v1"]);
    let mut another = new.clone();
    another["profile_id"] = json!("another");
    let (served, handshakes) = serve_run(listener, run(OLD_START, old));
    let connection = profile.connect().unwrap();

    for (at, (reply, swarms, setup)) in [
        (json!({"detail": "no profile yet"}), true, false),
        (another, true, false),
        (new, false, true),
    ]
    .into_iter()
    .enumerate()
    {
        *served.lock().unwrap() = run(NEW_START, reply);
        let health = connection.health().unwrap();
        assert_eq!(health.started.as_deref(), Some(NEW_START));
        assert_eq!(connection.swarm_access_listed(), swarms, "pass {at}");
        assert_eq!(connection.setup_agent_mode_listed(), setup, "pass {at}");
        assert_eq!(handshakes(), at + 2, "asked once in pass {at}");
    }
}

/// As Agent Interface Core 0.5.5 answered on Ubuntu 24.04, before its sandbox
/// worked there and after.
#[test]
fn health_says_why_the_service_cannot_sandbox_an_agent() {
    let cannot = br#"{"healthy":true,"components":{"home":{"healthy":true},"journal":{"healthy":true},"service":{"healthy":true}},"version":"0.5.5","started":"2026-12-24T23:36:30.917857248Z","cannot_confine":"the sandbox probe failed: agent-interface confine: the sandbox could not be applied: the new user namespace cannot be set up (/proc/self/setgroups: EACCES: Permission denied)"}"#;
    let can = br#"{"healthy":true,"components":{"home":{"healthy":true},"journal":{"healthy":true},"service":{"healthy":true}},"version":"0.5.5","started":"2026-12-24T23:37:12.743784488Z"}"#;
    let version = Some("0.5.5".to_owned());
    assert_eq!(
        Health::parse(cannot),
        Ok(Health {
            version: version.clone(),
            started: Some(OLD_START.into()),
            cannot_confine: Some("the sandbox probe failed: agent-interface confine: the sandbox could not be applied: the new user namespace cannot be set up (/proc/self/setgroups: EACCES: Permission denied)".into()),
            tmux_mismatch: None,
            tools_missing: Vec::new(),
        })
    );
    let sandboxes = |started: Option<&str>| {
        Ok(Health {
            version: version.clone(),
            started: started.map(str::to_owned),
            cannot_confine: None,
            tmux_mismatch: None,
            tools_missing: Vec::new(),
        })
    };
    assert_eq!(Health::parse(can), sandboxes(Some(NEW_START)));
    // Something else there never costs the version.
    assert_eq!(
        Health::parse(br#"{"version": "0.5.5", "cannot_confine": {"later": true}}"#),
        sandboxes(None)
    );
}

/// The answer of Agent Interface Core 0.5.5, with the field a later one adds.
#[test]
fn health_says_that_tmux_does_not_fit_together() {
    let body = br#"{"healthy":true,"components":{"home":{"healthy":true},"journal":{"healthy":true},"service":{"healthy":true}},"version":"0.5.5","started":"2026-12-24T23:37:12.743784488Z","tmux_mismatch":"The tmux server here is of another version."}"#;
    assert_eq!(
        Health::parse(body),
        Ok(Health {
            version: Some("0.5.5".into()),
            started: Some(NEW_START.into()),
            cannot_confine: None,
            tmux_mismatch: Some("The tmux server here is of another version.".into()),
            tools_missing: Vec::new(),
        })
    );
}

/// Core's own answer, and lists it might give one day.
#[test]
fn health_names_the_tools_a_sandboxed_agent_would_not_find() {
    let mut body: Value =
        serde_json::from_slice(include_bytes!("fixtures/health-tools-missing.json")).unwrap();
    let says = |name: &str, found: Option<&str>, restart: bool, message: &str| ToolMissing {
        name: name.into(),
        found: found.map(str::to_owned),
        restart,
        message: message.into(),
    };
    let message = |at: usize| body["tools_missing"][at]["message"].as_str().unwrap();
    assert_eq!(
        read(&body).tools_missing,
        [
            says("git", Some("2.39.5"), false, message(0)),
            says("gh", None, false, message(1)),
        ]
    );

    body["cannot_confine"] = json!("Why not.");
    body["tmux_mismatch"] = json!("Another version.");
    let odd = json!([
        {"name": "git", "found": "2.1", "restart": true, "message": "First."},
        {"name": "git", "restart": true},
        {"name": "git", "restart": true, "message": " "},
        {"restart": true, "message": "Of what?"},
        {"name": "git", "found": 2, "restart": true, "message": "Which?"},
        7,
        {"name": "gh", "restart": "true", "message": "Last."}
    ]);
    let good = vec![
        says("git", Some("2.1"), true, "First."),
        says("gh", None, false, "Last."),
    ];
    for (tools, tools_missing) in [
        (odd, good),
        (json!([]), Vec::new()),
        (json!({"later": true}), Vec::new()),
    ] {
        body["tools_missing"] = tools;
        // None of it costs the rest.
        assert_eq!(
            read(&body),
            Health {
                version: Some("0.5.0".into()),
                started: Some("2026-12-24T08:00:00Z".into()),
                cannot_confine: Some("Why not.".into()),
                tmux_mismatch: Some("Another version.".into()),
                tools_missing,
            }
        );
    }
}

fn read(health: &Value) -> Health {
    Health::parse(health.to_string().as_bytes()).unwrap()
}

mod files;
