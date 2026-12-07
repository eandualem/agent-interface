use super::*;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixListener},
    thread,
    time::Instant,
};

const REG: &str = "1234567890abcdef1234567890abcdef";

fn inspected(registration: Value) -> Value {
    json!({"name":"worker","known":true,"runtime":"codex","registration_id":registration,"recent_deliveries":[{"kind":"direct_message","outcome":"queued","preview":"fixture","created_at":"2026-11-02T07:00:00Z"}]})
}

#[test]
fn retained_inspection_cannot_replace_or_drop_registration() {
    use super::runtime_context as context;
    let registration = REG;
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let mut missing = inspected(json!(registration));
    missing.as_object_mut().unwrap().remove("registration_id");
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, inspected(json!(registration))),
            (200, inspected(json!("abcdef1234567890abcdef1234567890"))),
            (200, inspected(Value::Null)),
            (200, missing),
            (200, inspected(Value::Null)),
        ],
    );
    let connection = profile.connect().unwrap();
    for invalid in ["", "UPPERCASE1234567890ABCDEF12345678", "../other", "a"] {
        assert_eq!(
            context::inspect(connection.clone(), "worker", Some(invalid))
                .err()
                .unwrap(),
            context::Error::Invalid
        );
    }
    assert_eq!(
        context::inspect(connection.clone(), "../other", None)
            .err()
            .unwrap(),
        context::Error::Invalid
    );
    let card = context::inspect(connection.clone(), "worker", None).unwrap();
    assert_eq!(
        card.target.refresh().err(),
        Some(context::Error::RegistrationChanged)
    );
    assert_eq!(
        card.target.refresh().err(),
        Some(context::Error::RegistrationChanged)
    );
    assert_eq!(card.target.refresh().err(), Some(context::Error::Invalid));
    assert_eq!(
        context::inspect(connection, "worker", None).err().unwrap(),
        context::Error::Unavailable
    );
    assert_eq!(server.join().unwrap().len(), 6);
}

#[test]
fn same_named_agent_contexts_remain_with_their_profile() {
    use super::runtime_context as context;
    let mut profiles = Vec::new();
    for label in ["a", "b"] {
        let (directory, listener, socket) = crate::transport::tests::local_listener();
        let (mut profile, mut identity) = profile_at(directory.path(), &socket);
        profile.item.profile_id = format!("profile-{label}");
        identity["profile_id"] = json!(profile.item.profile_id);
        let mut agent = inspected(json!(REG));
        agent["recent_deliveries"][0]["preview"] = json!(format!("from-{label}"));
        let server = serve(
            listener,
            vec![(200, identity), (200, agent.clone()), (200, agent)],
        );
        let card = context::inspect(profile.connect().unwrap(), "worker", None).unwrap();
        profiles.push((directory, server, card));
    }
    let (_b_dir, b_server, b) = profiles.pop().unwrap();
    let (_a_dir, a_server, a) = profiles.pop().unwrap();
    assert_eq!(b.target.refresh().unwrap().received[0].preview, "from-b");
    assert_eq!(a.target.refresh().unwrap().received[0].preview, "from-a");
    for (server, label) in [(a_server, "a"), (b_server, "b")] {
        for request in server.join().unwrap() {
            assert!(request.contains(&format!("x-backbone-profile-id: profile-{label}\r\n")));
        }
    }
}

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

fn serve(listener: UnixListener, replies: Vec<(u16, Value)>) -> thread::JoinHandle<Vec<String>> {
    serve_with_hook(listener, replies, |_| false)
}

/// As [`serve`], calling `hook` with each reply's index before sending it.
/// The hook says whether that reply's client may have stopped waiting, as
/// one it cancels may: its reply may then find the connection closed.
fn serve_with_hook(
    listener: UnixListener,
    replies: Vec<(u16, Value)>,
    hook: impl FnMut(usize) -> bool + Send + 'static,
) -> thread::JoinHandle<Vec<String>> {
    serve_replies(listener, replies, true, hook)
}

/// The service's `GET /health` reply for `version`.
fn health(version: &str) -> Value {
    json!({"status": "ok", "version": version})
}

/// Answer each request with the next of `replies`, in order. With `healthy`,
/// a `GET /health` gets [`MINIMUM_BACKBONE`] without taking a reply or being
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
                if !(healthy && request.starts_with("get /health ")) {
                    break (stream, request);
                }
                let body = health(&MINIMUM_BACKBONE.to_string()).to_string();
                write!(
                    stream,
                    "HTTP/1.1 200 Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            };
            requests.push(request);
            let cancelled = hook(at);
            let body = body.to_string();
            let written = write!(
                stream,
                "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            if let Err(error) = written {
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
fn connect_goes_on_for_the_minimum_or_a_newer_backbone() {
    for version in ["0.3.0", "0.3.1", "1.0.0"] {
        let (directory, listener, socket) = crate::transport::tests::local_listener();
        let (profile, identity) = profile_at(directory.path(), &socket);
        let server = serve_replies(
            listener,
            vec![(200, health(version)), (200, identity)],
            false,
            |_| false,
        );
        profile.connect().unwrap();
        let requests = server.join().unwrap();
        // `/health` names no profile; the handshake follows it.
        assert!(requests[0].starts_with("get /health "));
        assert!(!requests[0].contains("x-backbone-profile-id"));
        assert!(requests[1].starts_with("get /api/profile "));
    }
}

#[test]
fn connect_refuses_an_older_or_unreadable_backbone_before_its_handshake() {
    let long = format!("0.0.9-{}", "a".repeat(60));
    let cases = [
        (200, health("0.0.9"), Some("0.0.9")),
        // Protocol 1 builds report 0.1.0.
        (200, health("0.1.0"), Some("0.1.0")),
        // The release before the minimum, which lacks routes this app reads.
        (200, health("0.2.2"), Some("0.2.2")),
        // A pre-release of the minimum is older than it.
        (200, health("0.3.0-rc.1"), Some("0.3.0-rc.1")),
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
        assert!(request.contains("x-backbone-profile-id: 0a1b2c3d4e5f\r\n"));
        assert!(!request.contains("authorization"));
    }
}

#[test]
fn bound_shell_request_carries_no_environment_and_checks_its_reply() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let reply = |shell_id: &str, profile: &Value| {
        json!({"schema_version": 1, "profile_id": profile,
            "instance_id": identity["instance_id"],
            "shell_id": shell_id, "session": "opaque-session", "created": true})
    };
    let own = &identity["profile_id"];
    let server = serve(
        listener,
        vec![
            (200, identity.clone()),
            (200, reply("123456abcdef", own)),
            (200, reply("123456abcdef", &json!("1a2b3c4d5e6f"))),
            (200, reply("foreign000000", own)),
            (503, json!({"detail": {"code": "shell_unavailable"}})),
            (404, json!({})),
        ],
    );
    let connection = profile.connect().unwrap();
    let ensure = |cwd| connection.ensure_shell("123456abcdef", cwd);
    assert_eq!(ensure(Some("/work")).as_deref(), Ok("opaque-session"));
    assert_eq!(ensure(None).err(), Some(Error::BindingMismatch));
    assert_eq!(ensure(None).err(), Some(Error::Invalid));
    assert_eq!(ensure(None).err(), Some(Error::Refused(503)));
    assert_eq!(ensure(None).err(), Some(Error::Refused(404)));
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("post /api/profile/shells "));
    let body = requests[1].rsplit("\r\n\r\n").next().unwrap();
    let keys: Value = serde_json::from_str(body).unwrap();
    assert_eq!(
        keys,
        json!({"schema_version": 1, "shell_id": "123456abcdef", "cwd": "/work"})
    );
}

#[test]
fn ending_a_shell_deletes_it_by_its_id_and_never_sends_another_name() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let server = serve(
        listener,
        vec![
            (200, identity),
            (204, json!(null)),
            (503, json!({"detail": {"code": "shell_unavailable"}})),
        ],
    );
    let connection = profile.connect().unwrap();
    assert_eq!(connection.end_shell("123456abcdef"), Ok(()));
    assert_eq!(
        connection.end_shell("0123456789ab"),
        Err(Error::Refused(503))
    );
    // A name the service would refuse is never sent.
    for id in ["123456ABCDEF", "123456abcde", "../agents/x", ""] {
        assert_eq!(connection.end_shell(id), Err(Error::Invalid));
    }
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("delete /api/profile/shells/123456abcdef "));
    assert!(requests[2].starts_with("delete /api/profile/shells/0123456789ab "));
}

#[test]
fn a_pane_s_shell_is_named_shell_and_twelve_hex_digits() {
    assert!(super::is_shell("shell-0123456789ab"));
    for other in [
        "shell-0123456789AB",
        "shell-0123",
        "shell-0123456789abc",
        "worker",
        "run-0123456789ab",
    ] {
        assert!(!super::is_shell(other), "{other}");
    }
}

#[test]
fn starting_a_stopped_agent_uses_the_bound_route_and_reports_the_outcome() {
    use crate::lifecycle::Outcome;
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let started = |ok: bool, existed: bool, ready: &str| json!({"ok": ok, "session": "worker", "already_existed": existed, "ready": ready});
    let probe = listener.try_clone().unwrap();
    let server = serve(
        listener,
        vec![
            (200, identity.clone()),
            (200, started(true, false, "not_waited")),
            (200, started(true, true, "ready")),
            (200, started(false, false, "exited")),
            (
                400,
                json!({"detail": {"code": "invalid_request", "message": "No saved conversation."}}),
            ),
        ],
    );
    let connection = profile.connect().unwrap();
    assert!(matches!(
        connection.start_agent("worker", false),
        Outcome::Accepted(_)
    ));
    assert_eq!(
        connection.start_agent("worker", true),
        Outcome::AlreadyRunning
    );
    assert_eq!(
        connection.start_agent("worker", false),
        Outcome::Refused(
            "The agent could not start. Check its saved configuration in Agent Backbone.".into()
        )
    );
    assert!(matches!(
        connection.start_agent("worker", true),
        Outcome::Refused(_)
    ));
    assert!(matches!(
        connection.start_agent("../other", false),
        Outcome::Refused(_)
    ));
    let requests = server.join().unwrap();
    // The handshake, then one request for each start; the invalid name sends
    // none, and nothing connects again.
    assert_eq!(requests.len(), 5);
    assert_eq!(
        probe.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(requests[1].starts_with("post /api/agents/worker/start "));
    let body = |request: &str| -> Value {
        serde_json::from_str(request.rsplit("\r\n\r\n").next().unwrap()).unwrap()
    };
    assert_eq!(body(&requests[1]), json!({"resume": false, "wait": false}));
    assert_eq!(body(&requests[2]), json!({"resume": true, "wait": false}));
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
fn an_unreadable_or_lost_start_reply_is_unknown_after_one_request() {
    use crate::lifecycle::Outcome;
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let probe = listener.try_clone().unwrap();
    let server = serve(
        listener.try_clone().unwrap(),
        vec![(200, identity), (200, json!("not json"))],
    );
    let connection = profile.connect().unwrap();
    assert_eq!(connection.start_agent("worker", false), Outcome::Unknown);
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].starts_with("post /api/agents/worker/start "));
    // The connection closes before any answer.
    let lost = crate::transport::tests::serve_on(listener, None, String::new(), Duration::ZERO);
    assert_eq!(connection.start_agent("worker", false), Outcome::Unknown);
    assert!(
        lost.join()
            .unwrap()
            .starts_with("POST /api/agents/worker/start ")
    );
    // Neither start was sent again.
    assert_eq!(
        probe.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn removing_an_agent_stops_it_first_and_treats_a_missing_one_as_removed() {
    const REG: &str = "1234567890abcdef1234567890abcdef";
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let stopped = json!({"ok": true, "session": "worker"});
    let changed = json!({"detail": {"code": "registration_changed"}});
    let server = serve_with_hook(
        listener,
        vec![
            (200, identity.clone()),
            (200, stopped.clone()),
            (200, json!({"ok": true, "name": "worker"})),
            (404, json!({})),
            (200, stopped.clone()),
            (404, json!({})),
            (200, stopped.clone()),
            (
                409,
                json!({"detail": {"code": "conflict", "message": "worker is running."}}),
            ),
            (409, changed.clone()),
            (200, stopped),
            (409, changed),
        ],
        |index| {
            if index == 1 {
                // A busy stop outlasts the ordinary 15-second write timeout.
                thread::sleep(Duration::from_secs(16));
            }
            false
        },
    );
    let connection = profile.connect().unwrap();
    // Removed; a 404 on stop ends there; a 404 on delete counts as removed.
    assert_eq!(connection.remove_agent("worker", REG), Ok(()));
    assert_eq!(connection.remove_agent("worker", REG), Ok(()));
    assert_eq!(connection.remove_agent("worker", REG), Ok(()));
    // The delete is refused while the agent runs.
    assert_eq!(
        connection.remove_agent("worker", REG).err(),
        Some(Error::Refused(409))
    );
    // The registration changed before the stop, then between stop and delete.
    assert_eq!(
        connection.remove_agent("worker", REG).err(),
        Some(Error::RegistrationChanged)
    );
    assert_eq!(
        connection.remove_agent("worker", REG).err(),
        Some(Error::RegistrationChanged)
    );
    assert_eq!(
        connection.remove_agent("../other", REG).err(),
        Some(Error::Invalid)
    );
    assert_eq!(
        connection.remove_agent("worker", "invalid").err(),
        Some(Error::Invalid)
    );
    let requests = server.join().unwrap();
    let query = format!("?expected_registration_id={REG} ");
    assert!(requests[1].starts_with(&format!("post /api/agents/worker/stop{query}")));
    assert!(requests[2].starts_with(&format!("delete /api/agents/worker{query}")));
    assert!(requests[3].starts_with("post /api/agents/worker/stop"));
    assert!(requests[5].starts_with("delete /api/agents/worker"));
    assert!(requests[7].starts_with("delete /api/agents/worker"));
    assert_eq!(requests.len(), 11);
}

#[test]
fn agent_list_reads_again_while_registrations_settle_but_not_forever() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let settling = (
        409,
        json!({"detail": {"code": "registration_changed", "message": "Changed."}}),
    );
    let mut replies = vec![
        (200, identity.clone()),
        settling.clone(),
        (200, json!({"items": [], "total": 0})),
        (200, json!({"items": []})),
        (200, json!({"machines": []})),
        (200, json!({"state": "active", "set_at": null})),
    ];
    replies.extend(std::iter::repeat_n(settling, 41));
    let server = serve(listener, replies);
    let connection = profile.connect().unwrap();
    assert!(connection.roster().is_ok());
    assert_eq!(connection.roster().err(), Some(Error::Refused(409)));
    assert_eq!(server.join().unwrap().len(), 47);
}

#[test]
fn bound_roster_preserves_typed_failures_and_decodes_success() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let required =
        json!({"detail": {"code": "binding_required", "message": "Profile binding is required."}});
    let required_again = required.clone();
    let required_services = required.clone();
    let required_presence = required.clone();
    let server = serve(
        listener,
        vec![
            (200, identity),
            (409, required),
            (403, json!({})),
            (200, json!({"items": "invalid"})),
            (200, json!({"items": [{"name": "worker", "state": "busy"}]})),
            (
                200,
                json!({"items": [{"name": "fix", "status": "active", "initiator": "worker", "members": ["fix-coder"]}]}),
            ),
            (
                200,
                json!({"machines": [{"id": "5f2c9e0d1b7a4e38", "name": "laptop", "home": true, "state": "online"}]}),
            ),
            (
                200,
                json!({"state": "dnd", "set_at": "2026-11-28T22:15:00Z"}),
            ),
            (200, json!({"items": []})),
            // An unreadable swarm list and missing services or presence leave
            // the roster usable.
            (500, json!({})),
            (404, json!({})),
            (404, json!({})),
            // A binding refused on the swarm read is still a refused binding.
            (200, json!({"items": []})),
            (409, required_again),
            // A binding refused on the services read is also a refused binding.
            (200, json!({"items": []})),
            (200, json!({"items": []})),
            (409, required_services),
            // And so is one refused on the presence read.
            (200, json!({"items": []})),
            (200, json!({"items": []})),
            (200, json!({"machines": []})),
            (409, required_presence),
        ],
    );
    let connection = profile.connect().unwrap();
    assert_eq!(connection.roster().err(), Some(Error::BindingRequired));
    assert_eq!(connection.roster().err(), Some(Error::Refused(403)));
    assert_eq!(connection.roster().err(), Some(Error::Invalid));
    let roster = connection.roster().unwrap();
    assert_eq!(roster.states["worker"], "busy");
    assert!(roster.error.is_none() && roster.observed_at.is_some());
    assert_eq!(roster.swarms[0].members, ["fix-coder"]);
    assert!(roster.machines_read);
    assert_eq!(roster.machines.len(), 1);
    assert_eq!(roster.machines[0].name, "laptop");
    assert_eq!(
        roster.presence.map(|presence| presence.state),
        Some(presence::PresenceState::Dnd)
    );
    let empty = connection.roster().unwrap();
    assert!(empty.states.is_empty() && empty.swarms.is_empty() && !empty.machines_read);
    assert!(empty.presence.is_none());
    assert_eq!(connection.roster().err(), Some(Error::BindingRequired));
    assert_eq!(connection.roster().err(), Some(Error::BindingRequired));
    assert_eq!(connection.roster().err(), Some(Error::BindingRequired));
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 21);
    for (index, request) in requests.iter().enumerate().skip(1) {
        let path = if [5, 9, 13, 15, 18].contains(&index) {
            "/api/swarms"
        } else if [6, 10, 16, 19].contains(&index) {
            "/api/status/services"
        } else if [7, 11, 20].contains(&index) {
            "/api/presence"
        } else {
            "/api/agents"
        };
        assert!(
            request.starts_with(&format!("get {path} ")),
            "{index}: {request}"
        );
        assert!(request.contains("x-backbone-profile-id: 0a1b2c3d4e5f\r\n"));
    }
}

#[test]
fn start_stop_and_restart_route_through_the_service_and_report_unreachable_reasons() {
    use crate::lifecycle::{ActionOutcome, Outcome};
    const REG: &str = "1234567890abcdef1234567890abcdef";
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let unreachable = json!({
        "detail": {"code": "machine_unreachable", "message": "build-linux cannot be reached."}
    });
    let binding_mismatch = json!({
        "detail": {"code": "binding_mismatch", "message": "Wrong profile."}
    });
    let server = serve(
        listener,
        vec![
            (200, identity),
            (503, unreachable.clone()),
            (200, json!({"ok": true, "session": "remote-worker"})),
            (503, unreachable.clone()),
            (
                200,
                json!({"id": 9, "session": "remote-worker", "status": "pending"}),
            ),
            (503, unreachable),
            (409, binding_mismatch.clone()),
            (409, binding_mismatch.clone()),
            (409, binding_mismatch),
        ],
    );
    let connection = profile.connect().unwrap();
    assert_eq!(
        connection.start_agent("remote-worker", false),
        Outcome::Refused("build-linux cannot be reached.".into())
    );
    assert_eq!(
        connection.stop_agent("remote-worker", Some(REG)),
        ActionOutcome::Done("Stopped remote-worker.".into())
    );
    assert_eq!(
        connection.stop_agent("remote-worker", None),
        ActionOutcome::Refused("build-linux cannot be reached.".into())
    );
    assert_eq!(
        connection.restart_agent("remote-worker", true),
        ActionOutcome::Done("Restarting remote-worker…".into())
    );
    assert_eq!(
        connection.restart_agent("remote-worker", false),
        ActionOutcome::Refused("build-linux cannot be reached.".into())
    );
    assert_eq!(
        connection.start_agent("remote-worker", false),
        Outcome::Refused(
            "The original profile binding was refused. Reconnect to that profile.".into()
        )
    );
    assert_eq!(
        connection.stop_agent("remote-worker", None),
        ActionOutcome::Refused(
            "The original profile binding was refused. Reconnect to that profile.".into()
        )
    );
    assert_eq!(
        connection.restart_agent("remote-worker", false),
        ActionOutcome::Refused(
            "The original profile binding was refused. Reconnect to that profile.".into()
        )
    );
    assert!(matches!(
        connection.stop_agent("../bad", None),
        ActionOutcome::Refused(_)
    ));
    assert!(matches!(
        connection.stop_agent("remote-worker", Some("bad-reg")),
        ActionOutcome::Refused(_)
    ));
    assert!(matches!(
        connection.restart_agent("../bad", false),
        ActionOutcome::Refused(_)
    ));
    let requests = server.join().unwrap();
    assert_eq!(requests.len(), 9);
    assert!(requests[1].starts_with("post /api/agents/remote-worker/start "));
    assert!(requests[2].starts_with(&format!(
        "post /api/agents/remote-worker/stop?expected_registration_id={REG} "
    )));
    assert!(requests[3].starts_with("post /api/agents/remote-worker/stop "));
    assert!(requests[4].starts_with("post /api/agents/remote-worker/restart "));
    assert!(requests[5].starts_with("post /api/agents/remote-worker/restart "));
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

#[test]
fn adding_a_document_keeps_the_services_reason() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let refused =
        json!({"detail": {"code": "invalid_request", "message": "HTML exceeds the limit"}});
    let server = serve(
        listener,
        vec![
            (200, identity.clone()),
            (201, json!({"record": {"id": 7}, "created": true})),
            (422, refused),
            (403, json!({})),
            // A server error, even with a message, leaves the outcome unknown.
            (
                504,
                json!({"detail": {"code": "internal", "message": "timeout after write"}}),
            ),
            // An ID first used before protocol 2 replays its stored answer.
            (
                200,
                json!({"record": {"id": 7}, "created": false, "request_id": "019a8f3e7c2b7d4e9a1f2b3c4d5e6f71"}),
            ),
        ],
    );
    let connection = profile.connect().unwrap();
    assert_eq!(
        connection.add_document(
            "Overview",
            "<h1>Overview</h1>",
            "019a8f3e7c2b7d4e9a1f2b3c4d5e6f71"
        ),
        Ok(7)
    );
    assert_eq!(
        connection.add_document(
            "Overview",
            "<h1>Overview</h1>",
            "019a8f3e7c2b7d4e9a1f2b3c4d5e6f71"
        ),
        Err(AddError::Refused("HTML exceeds the limit".into()))
    );
    assert_eq!(
        connection.add_document(
            "Overview",
            "<h1>Overview</h1>",
            "019a8f3e7c2b7d4e9a1f2b3c4d5e6f71"
        ),
        Err(AddError::Connection(Error::Refused(403)))
    );
    assert_eq!(
        connection.add_document(
            "Overview",
            "<h1>Overview</h1>",
            "019a8f3e7c2b7d4e9a1f2b3c4d5e6f71"
        ),
        Err(AddError::Connection(Error::Unavailable))
    );
    assert_eq!(
        connection.add_document(
            "Overview",
            "<h1>Overview</h1>",
            "019a8f3e7c2b7d4e9a1f2b3c4d5e6f71"
        ),
        Ok(7)
    );
    let requests = server.join().unwrap();
    let body = |request: &str| -> Value {
        serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap()
    };
    assert!(requests[1].starts_with("post /api/documents "));
    let document = body(&requests[1]);
    // The fixture server lowercases what it records.
    assert_eq!(
        (&document["author"], &document["title"], &document["html"]),
        (
            &json!("operator"),
            &json!("overview"),
            &json!("<h1>overview</h1>")
        )
    );
    assert_eq!(document["supersedes_id"], Value::Null);
    // The request ID travels in its header, never in the body.
    assert_eq!(document.get("request_id"), None);
    assert!(
        requests[1].contains("\r\nx-backbone-request-id: 019a8f3e7c2b7d4e9a1f2b3c4d5e6f71\r\n")
    );
}

fn served_entry(socket: &str) -> Value {
    json!({
        "state": "serving", "protocol_version": 2, "backbone_version": "0.2.0",
        "profile_id": "0a1b2c3d4e5f", "display_name": "Work",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"}, "home": true,
        "socket": socket, "tmux_socket": "/run/profile/tmux.sock",
        "credential_reference": {"type": "socket"}
    })
}

#[test]
fn the_earlier_agent_backbones_list_is_told_apart() {
    let earlier = json!({"schema_version": 1, "items": [{"profile_id": "default",
        "display_name": "Default", "kind": "legacy_default", "state": "ready"}]});
    assert_eq!(
        list(&serde_json::to_vec(&earlier).unwrap()).err(),
        Some(Error::Earlier)
    );
    assert_eq!(
        list(&serde_json::to_vec(&json!({"schema_version": 1, "items": []})).unwrap()).err(),
        Some(Error::Earlier)
    );
    for other in [
        json!({"items": []}),
        json!({"schema_version": 1}),
        json!({}),
    ] {
        assert_eq!(
            list(&serde_json::to_vec(&other).unwrap()).err(),
            Some(Error::Invalid),
            "{other}"
        );
    }
}

#[test]
fn rust_service_entries_list_and_connect_without_a_key() {
    let (_directory, listener, socket) = crate::transport::tests::local_listener();
    let entry = served_entry(&socket);
    let failed = json!({"state": "failed", "profile_id": "9f8e7d6c5b4a", "code": "database_unreachable", "reason": "fixture"});
    let later = json!({"state": "moving", "profile_id": "1a2b3c4d5e6f"});
    let listed = json!({"profiles": [entry, failed, later]});
    let items = list(&serde_json::to_vec(&listed).unwrap()).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].state, State::Ready);
    assert_eq!(
        (&items[1].state, items[1].display_name.as_str()),
        (&State::Failed, "9f8e7d6c5b4a")
    );
    assert_eq!(
        Profile::parse(&serde_json::to_vec(&failed).unwrap())
            .unwrap()
            .connect()
            .err(),
        Some(Error::NotReady)
    );
    assert_eq!(
        Profile::parse(&serde_json::to_vec(&later).unwrap()).err(),
        Some(Error::Unsupported)
    );
    // Whose accounts: an absent field, `null`, a value this app doesn't know
    // or one of the wrong type is Unknown, and never fails the list.
    assert_eq!(items[0].accounts, Accounts::Unknown);
    assert_eq!(items[1].accounts, Accounts::Unknown);
    for (value, accounts) in [
        (json!("machine_user"), Accounts::MachineUser),
        (json!("own"), Accounts::Own),
        (json!("unknown"), Accounts::Unknown),
        (json!("a_value_to_come"), Accounts::Unknown),
        (json!(null), Accounts::Unknown),
        (json!(7), Accounts::Unknown),
        (json!({"kind": "own"}), Accounts::Unknown),
        (json!(["own"]), Accounts::Unknown),
        (json!({"own": null}), Accounts::Unknown),
        (json!({"machine_user": null}), Accounts::Unknown),
    ] {
        for base in [served_entry(&socket), failed.clone()] {
            let mut entry = base;
            entry["accounts"] = value.clone();
            let shown = Profile::parse(&serde_json::to_vec(&entry).unwrap()).unwrap();
            assert_eq!(shown.item().accounts, accounts, "{value}");
            let listed = json!({"profiles": [entry]});
            let items = list(&serde_json::to_vec(&listed).unwrap()).unwrap();
            assert_eq!(items[0].accounts, accounts, "{value}");
        }
    }
    // The failure's stable code is kept for logs; one this app doesn't know is Other.
    assert_eq!(items[1].failure, Some(Failure::DatabaseUnreachable));
    let mut later_code = failed.clone();
    later_code["code"] = json!("a_code_to_come");
    assert_eq!(
        Profile::parse(&serde_json::to_vec(&later_code).unwrap())
            .unwrap()
            .item()
            .failure,
        Some(Failure::Other)
    );
    // A reason that can't be shown as given is left out.
    let reason = |reason: &str| {
        let mut entry = failed.clone();
        entry["reason"] = json!(reason);
        Profile::parse(&serde_json::to_vec(&entry).unwrap())
            .unwrap()
            .item()
            .reason
            .clone()
    };
    assert_eq!(
        reason("Its folder is not readable.").as_deref(),
        Some("Its folder is not readable.")
    );
    for unshown in ["", "   ", "two\nlines", "bell\u{7}"] {
        assert_eq!(reason(unshown), None, "{unshown:?}");
    }
    // Only the object the service writes is read, never a positional array.
    assert_eq!(list(b"[[]]").err(), Some(Error::Invalid));
    assert_eq!(
        Profile::parse(br#"["failed", "9f8e7d6c5b4a", null, null]"#).err(),
        Some(Error::Invalid)
    );

    let profile = Profile::parse(&serde_json::to_vec(&entry).unwrap()).unwrap();
    let identity = handshake(entry.clone());
    let mut restarted = identity.clone();
    restarted["instance_id"] = json!("0190c3a2c1107a3b8c9d0e1f2a3b4c5e");
    let agents = json!({"items": [{"name": "worker", "state": "working"}]});
    // The service's shell reply names its run, with no installation or generation.
    let opened = json!({
        "schema_version": 1, "profile_id": "0a1b2c3d4e5f",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "shell_id": "0123456789ab", "session": "shell-0123456789ab", "created": true
    });
    let mut foreign = opened.clone();
    foreign["profile_id"] = json!("1a2b3c4d5e6f");
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, agents),
            (200, json!({"items": []})),
            (200, json!({"machines": []})),
            (200, json!({"state": "active", "set_at": null})),
            (200, opened.clone()),
            (200, foreign),
            (200, restarted.clone()),
            (200, restarted),
        ],
    );
    let connection = profile.connect().unwrap();
    // The machine stands in for the generation, so a restart keeps the identity.
    assert_eq!(connection.identity().lifecycle_id, "5f2c9e0d1b7a4e38");
    assert_eq!(
        connection.tmux_socket(),
        Path::new("/run/profile/tmux.sock")
    );
    assert_eq!(connection.roster().unwrap().states["worker"], "working");
    let shell = || connection.ensure_shell("0123456789ab", None);
    assert_eq!(shell().as_deref(), Ok("shell-0123456789ab"));
    assert_eq!(shell().err(), Some(Error::BindingMismatch));
    // A restarted service still serves this connection; a new one reads its entry again.
    assert_eq!(connection.verify(), Ok(()));
    assert_eq!(profile.connect().err(), Some(Error::BindingMismatch));
    for request in server.join().unwrap() {
        assert!(request.contains("x-backbone-profile-id: 0a1b2c3d4e5f\r\n"));
        assert!(!request.contains("authorization") && !request.contains("lifecycle"));
    }
}

#[test]
fn the_rust_service_takes_a_skill_folders_files() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let entry = served_entry(&socket);
    let profile = Profile::parse(&serde_json::to_vec(&entry).unwrap()).unwrap();
    let mut identity = entry.clone();
    for field in ["state", "socket", "tmux_socket", "credential_reference"] {
        identity.as_object_mut().unwrap().remove(field);
    }
    let folder = directory.path().join("page-layout");
    fs::create_dir_all(folder.join("scripts")).unwrap();
    fs::create_dir_all(folder.join(".git")).unwrap();
    fs::write(folder.join("SKILL.md"), "---\nname: page-layout\n---\n").unwrap();
    fs::write(folder.join("scripts/check.sh"), "#!/bin/sh\n").unwrap();
    for (file, mode) in [("SKILL.md", 0o644), ("scripts/check.sh", 0o755)] {
        fs::set_permissions(folder.join(file), fs::Permissions::from_mode(mode)).unwrap();
    }
    fs::write(folder.join(".git/HEAD"), "ref").unwrap();
    std::os::unix::fs::symlink(folder.join("SKILL.md"), folder.join("link.md")).unwrap();
    std::os::unix::fs::symlink(folder.join("scripts"), folder.join("linked")).unwrap();
    let changed = json!({
        "name": "page-layout", "description": "Lay out a page.", "tags": ["all"],
        "error": null, "relinked": [], "warnings": ["builder was not reached"]
    });
    let refused =
        json!({"detail": {"code": "conflict", "message": "page-layout is already in the store"}});
    let server = serve(
        listener,
        vec![(200, identity), (200, changed), (409, refused)],
    );
    let connection = profile.connect().unwrap();
    assert_eq!(
        connection.add_skill(&folder),
        Ok(AddedSkill {
            name: "page-layout".into(),
            warnings: vec!["builder was not reached".into()],
        })
    );
    assert_eq!(
        connection.add_skill(&folder),
        Err(AddError::Refused(
            "page-layout is already in the store".into()
        ))
    );
    // The fixture server keeps each request in lower case.
    let requests = server.join().unwrap();
    let body: Value = serde_json::from_str(requests[1].split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(
        body,
        json!({
            "name": "page-layout", "tags": ["all"], "replace": false, "actor": "app",
            "files": [
                {"path": "skill.md", "mode": 0o644,
                 "content_base64": "ls0tcm5hbwu6ihbhz2utbgf5b3v0ci0tlqo="},
                {"path": "scripts/check.sh", "mode": 0o755,
                 "content_base64": "iyevymlul3nocg=="}
            ]
        })
    );
}

#[test]
fn a_skill_folder_is_read_within_the_services_bounds() {
    let directory = tempfile::tempdir().unwrap();
    let mut deep = directory.path().join("deep");
    for _ in 0..16 {
        deep = deep.join("d");
    }
    fs::create_dir_all(&deep).unwrap();
    let wide = directory.path().join("wide");
    fs::create_dir(&wide).unwrap();
    for index in 0..=2_000 {
        fs::write(wide.join(format!("{index}.md")), "").unwrap();
    }
    for (folder, reason) in [("deep", "nested too deeply"), ("wide", "2,000 entries")] {
        let Err(AddError::Refused(refusal)) = served::skill(&directory.path().join(folder)) else {
            panic!("{folder} was read");
        };
        assert!(refusal.contains(reason), "{refusal}");
    }
}

#[test]
fn a_served_first_agent_starts_under_its_request_id_and_keeps_a_refusal() {
    use super::setup::start::{Readiness, Start};
    let (_directory, listener, socket) = crate::transport::tests::local_listener();
    let entry = served_entry(&socket);
    let mut identity = entry.clone();
    for field in ["state", "socket", "tmux_socket", "credential_reference"] {
        identity.as_object_mut().unwrap().remove(field);
    }
    // As the service's agent-started.json, and the same with nothing running.
    let started = json!({"ok": true, "session": "guide", "name": "guide",
        "working_directory": "/home/sam/Agents/guide", "runtime": "claude", "model": "opus",
        "repo": "", "already_existed": false, "ready": "not_waited", "evidence": []});
    let mut exited = started.clone();
    exited["ok"] = json!(false);
    exited["ready"] = json!("exited");
    exited["reason"] = json!("The CLI exited before its prompt.");
    exited["evidence"] = json!(["The CLI exited before its prompt.", "Exit status 1"]);
    let refusal =
        json!({"detail": {"code": "invalid_request", "message": "Directory does not exist: /x"}});
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, started),
            (200, exited),
            (400, refusal),
        ],
    );
    let connection = Profile::parse(&serde_json::to_vec(&entry).unwrap())
        .unwrap()
        .connect()
        .unwrap();
    let start = Start::new(
        "guide",
        Path::new("/home/sam/Agents/guide"),
        "claude",
        Some("opus"),
        Some("acme/app"),
    )
    .unwrap();
    let id = "019a7c105c407a108b203c40d5e6f708";
    let first = connection.start_first_agent(&start, id).unwrap();
    assert!(first.ok && first.name == "guide" && first.ready == Readiness::NotWaited);
    let second = connection.start_first_agent(&start, id).unwrap();
    assert!(!second.ok && second.ready == Readiness::Exited);
    assert_eq!(
        second.reason.as_deref(),
        Some("The CLI exited before its prompt.")
    );
    assert_eq!(
        connection.start_first_agent(&start, id).err(),
        Some(AddError::Refused("Directory does not exist: /x".into()))
    );
    // A badly spelled request ID is refused before anything is sent.
    assert_eq!(
        connection
            .start_first_agent(&start, "019A7C10-5C40-7A10-8B20-3C40D5E6F708")
            .err(),
        Some(AddError::Connection(Error::Invalid))
    );
    let requests = server.join().unwrap();
    for request in &requests[1..] {
        assert!(request.starts_with("post /api/agents/start "), "{request}");
        assert!(request.contains(&format!("x-backbone-request-id: {id}\r\n")));
        let body: Value = serde_json::from_str(request.rsplit("\r\n\r\n").next().unwrap()).unwrap();
        assert_eq!(
            body,
            json!({"name": "guide", "dir": "/home/sam/agents/guide", "runtime": "claude",
                "model": "opus", "watch": ["acme/app"], "wait": false})
        );
    }
    // Reads still carry no request ID.
    assert!(!requests[0].contains("x-backbone-request-id"));
    for invalid in [
        Start::new("guide", Path::new("Agents/guide"), "claude", None, None),
        Start::new("guide", Path::new("/a"), "shell", None, None),
        Start::new("guide", Path::new("/a"), "claude", None, Some("acme")),
        Start::new("guide", Path::new("/a"), "claude", None, Some("acme/app/x")),
        Start::new("guide", Path::new("/a"), "claude", None, Some("acme/..")),
    ] {
        assert_eq!(invalid.err(), Some(Error::Invalid));
    }
}
mod access;

#[test]
fn a_start_on_this_machine_sends_the_same_bytes_as_before() {
    use super::setup::start::Start;
    let start = Start::new(
        "guide",
        Path::new("/a"),
        "claude",
        Some("opus"),
        Some("acme/app"),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_string(&start).unwrap(),
        r#"{"name":"guide","dir":"/a","runtime":"claude","model":"opus","watch":["acme/app"],"wait":false}"#
    );
    let bare = Start::new("guide", Path::new("/a"), "claude", None, None).unwrap();
    assert_eq!(
        serde_json::to_string(&bare).unwrap(),
        r#"{"name":"guide","dir":"/a","runtime":"claude","wait":false}"#
    );
}

#[test]
fn a_start_on_another_machine_names_it_with_a_repository_or_a_folder_there() {
    use super::setup::start::Start;
    let machine = "1b2c3d4e5f6a7b8c9d0e1f2a8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a";
    let body = |start: Start| serde_json::to_value(start).unwrap();
    assert_eq!(
        body(
            Start::on_machine(
                "app",
                machine,
                " acme/app ",
                Some("claude"),
                Some("opus"),
                None
            )
            .unwrap()
        ),
        json!({"name": "app", "machine": machine, "repo": "acme/app", "runtime": "claude",
            "model": "opus", "wait": false})
    );
    for folder in ["/srv/app", "~/work/app"] {
        assert_eq!(
            body(
                Start::on_machine(
                    "app",
                    machine,
                    folder,
                    Some("codex"),
                    None,
                    Some("acme/app")
                )
                .unwrap()
            ),
            json!({"name": "app", "dir": folder, "machine": machine, "runtime": "codex",
                "watch": ["acme/app"], "wait": false})
        );
    }
    // Where its tools aren't listed, the profile's default tool starts.
    assert_eq!(
        body(Start::on_machine("app", machine, "acme/app", None, None, None).unwrap()),
        json!({"name": "app", "machine": machine, "repo": "acme/app", "wait": false})
    );
    for invalid in [
        Start::on_machine("app", machine, "work/app/x", None, None, None),
        // GitHub names no owner or repository `.` or `..`: these are paths.
        Start::on_machine("app", machine, "./app", None, None, None),
        Start::on_machine("app", machine, "../app", None, None, None),
        Start::on_machine("app", machine, "acme/.", None, None, None),
        Start::on_machine("app", machine, "acme/..", None, None, None),
        Start::on_machine("app", machine, "app", None, None, None),
        Start::on_machine("app", machine, "", None, None, None),
        Start::on_machine("app", machine, "acme/app", None, Some("opus"), None),
        Start::on_machine("app", machine, "acme/app", Some("shell"), None, None),
        Start::on_machine("app", "../x", "acme/app", None, None, None),
        Start::on_machine("app", "", "acme/app", None, None, None),
    ] {
        assert_eq!(invalid.err(), Some(Error::Invalid));
    }
}

#[test]
fn a_refused_start_on_another_machine_shows_backbones_reason_and_its_checks() {
    use super::setup::start::Start;
    let (_directory, listener, socket) = crate::transport::tests::local_listener();
    let entry = served_entry(&socket);
    let mut identity = entry.clone();
    for field in ["state", "socket", "tmux_socket", "credential_reference"] {
        identity.as_object_mut().unwrap().remove(field);
    }
    let fixture = |text: &str| serde_json::from_str::<Value>(text).unwrap();
    let offline = json!({"detail": {"code": "machine_unreachable", "message": "Machine desktop is offline."}});
    let server = serve(
        listener,
        vec![
            (200, identity),
            (
                409,
                fixture(include_str!("setup/fixtures/error-start-refused.json")),
            ),
            (
                200,
                fixture(include_str!("setup/fixtures/agent-started-refused.json")),
            ),
            (503, offline),
        ],
    );
    let connection = Profile::parse(&serde_json::to_vec(&entry).unwrap())
        .unwrap()
        .connect()
        .unwrap();
    let start = Start::on_machine("alice", "1b2c3d4e", "acme/app", None, None, None).unwrap();
    let id = "019a7c105c407a108b203c40d5e6f708";
    assert_eq!(
        connection.start_first_agent(&start, id).err(),
        Some(AddError::Refused(
            "alice cannot start on desktop: 2 checks failed (swarm worktrees must finish and be \
             removed first: /Users/alice/code/app/.backbone/swarms/team; desktop runs a version \
             of Backbone too old to check a start there: update it first)"
                .into()
        ))
    );
    let started = connection.start_first_agent(&start, id).unwrap();
    assert_eq!(
        (started.ok, started.reason.as_deref()),
        (
            false,
            Some("the brief could not be written: no space left on device")
        )
    );
    assert_eq!(
        connection.start_first_agent(&start, id).err(),
        Some(AddError::Refused("Machine desktop is offline.".into()))
    );
    server.join().unwrap();
}

#[test]
fn the_profiles_machines_and_another_machines_tools_are_read() {
    use super::{runtime_catalog::Authentication, setup::start::Tools};
    use crate::MachineState;
    let (_directory, listener, socket) = crate::transport::tests::local_listener();
    let entry = served_entry(&socket);
    let mut identity = entry.clone();
    for field in ["state", "socket", "tmux_socket", "credential_reference"] {
        identity.as_object_mut().unwrap().remove(field);
    }
    let fixture = |text: &str| serde_json::from_str::<Value>(text).unwrap();
    // A service older than the route answers as for any unknown route.
    let no_route = json!({"detail": {"code": "not_found", "message": "the API has no such route"}});
    let listed = fixture(include_str!("setup/fixtures/machine-runtimes.json"));
    let mut newer = listed.clone();
    newer["schema_version"] = json!(2);
    let mut elsewhere = listed.clone();
    elsewhere["machine"] = json!("1b2c3d4e");
    // A tool with no sign-in at all still says `unavailable`; it is no
    // sign-in problem, and the tool's own field stands.
    let mut no_sign_in = listed.clone();
    no_sign_in["items"].as_array_mut().unwrap().push(json!({
        "authentication": "not_applicable", "available": true, "display_name": "OpenCode",
        "efforts": [], "id": "opencode", "models": [], "reports_state": "hooks + terminal",
        "setup_supported": true, "unattended": {"args": [], "sandboxed": false, "supported": true},
        "sign_in": {"storage": "unavailable", "message": "opencode has no sign-in here"}}));
    let older = fixture(include_str!(
        "setup/fixtures/machine-runtimes-older-backbone.json"
    ));
    // Another unavailable reply, which names no machine, is still a refusal.
    let busy = json!({"detail": {"code": "unavailable", "message": "the home is starting"}});
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, fixture(include_str!("setup/fixtures/machines.json"))),
            (
                200,
                json!({"items": [{"name": "builder", "state": "idle"}], "total": 1}),
            ),
            (
                200,
                fixture(include_str!("setup/fixtures/machine-runtimes.json")),
            ),
            (404, no_route),
            (
                503,
                fixture(include_str!(
                    "setup/fixtures/machine-runtimes-unreachable.json"
                )),
            ),
            (
                404,
                fixture(include_str!(
                    "setup/fixtures/machine-runtimes-not-found.json"
                )),
            ),
            (200, newer),
            (200, elsewhere),
            (503, older.clone()),
            (503, older),
            (503, busy),
            (200, no_sign_in),
        ],
    );
    let connection = Profile::parse(&serde_json::to_vec(&entry).unwrap())
        .unwrap()
        .connect()
        .unwrap();
    let machines = connection.machines().unwrap();
    assert_eq!(
        machines
            .iter()
            .map(|m| (m.name.as_str(), m.home, m.state))
            .collect::<Vec<_>>(),
        [
            ("laptop", true, MachineState::Online),
            ("desktop", false, MachineState::Offline)
        ]
    );
    assert_eq!(
        machines[1].last_seen.as_deref(),
        Some("2026-11-10T13:40:12Z")
    );
    assert_eq!(connection.agent_names().unwrap(), ["builder"]);
    let machine = "5f0c9a1e7b2d4c6e8f0a1b3c5d7e9f2a4b6c8d0e1f3a5b7c9d2e4f6a8b0c1d3e";
    let Tools::Listed {
        catalog,
        checked_at,
    } = connection.machine_tools(machine).unwrap()
    else {
        panic!("the machine's tools were not listed");
    };
    assert_eq!(checked_at.as_deref(), Some("2026-11-27T16:00:00Z"));
    // Signed in or not as that machine stores a login.
    assert_eq!(
        catalog
            .items()
            .iter()
            .map(|r| (r.id.as_str(), r.available, r.authentication))
            .collect::<Vec<_>>(),
        [
            ("claude", true, Authentication::Authenticated),
            ("codex", false, Authentication::NotAuthenticated)
        ]
    );
    assert!(matches!(
        connection.machine_tools(machine),
        Ok(Tools::NotListed(None))
    ));
    assert_eq!(
        connection.machine_tools(machine).err(),
        Some(AddError::Refused(
            "machine 'build-box' cannot be reached now, so its runtimes are not known".into()
        ))
    );
    assert_eq!(
        connection.machine_tools("nope").err(),
        Some(AddError::Refused(
            "no machine of this profile has the ID 'nope'".into()
        ))
    );
    // A newer shape is told apart from a malformed one, and another
    // machine's reply is never taken for the one asked about.
    assert_eq!(
        connection.machine_tools(machine).err(),
        Some(AddError::Connection(Error::Unsupported))
    );
    assert_eq!(
        connection.machine_tools(machine).err(),
        Some(AddError::Connection(Error::Invalid))
    );
    // A reachable machine on an older Backbone: not listed, with its reason.
    let Ok(Tools::NotListed(Some(reason))) = connection.machine_tools(machine) else {
        panic!("an older Backbone's machine was not told apart");
    };
    assert_eq!(
        reason,
        "machine 'build-box' runs an older Backbone that cannot list its runtimes; upgrade it to see them"
    );
    // Only for the machine it names.
    assert_eq!(
        connection.machine_tools("1b2c3d4e").err(),
        Some(AddError::Refused(reason))
    );
    assert_eq!(
        connection.machine_tools(machine).err(),
        Some(AddError::Refused("the home is starting".into()))
    );
    let Ok(Tools::Listed { catalog, .. }) = connection.machine_tools(machine) else {
        panic!("the machine's tools were not listed");
    };
    let opencode = catalog.items().iter().find(|r| r.id == "opencode").unwrap();
    assert_eq!(
        (opencode.available, opencode.authentication),
        (true, Authentication::NotApplicable)
    );
    assert_eq!(
        connection.machine_tools("../agents").err(),
        Some(AddError::Connection(Error::Invalid))
    );
    let requests = server.join().unwrap();
    assert!(
        requests[1].starts_with("get /api/profile/machines "),
        "{}",
        requests[1]
    );
    assert!(
        requests[2].starts_with("get /api/agents "),
        "{}",
        requests[2]
    );
    assert!(
        requests[3].starts_with(&format!("get /api/profile/machines/{machine}/runtimes ")),
        "{}",
        requests[3]
    );
}
mod browsers;
mod peer_shares;
mod peers;

#[test]
fn a_profile_locked_without_pro_is_listed_as_locked() {
    let catalog = serde_json::json!({"profiles": [
        {"state": "inactive", "profile_id": "p-second", "display_name": "Client work",
         "accounts": "own", "code": "pro_required", "reason": "Pro is needed to use it."},
        {"state": "inactive", "profile_id": "p-third", "code": "pro_required",
         "reason": "Pro is needed to use it.", "message": "Ignored."}
    ]});
    let items = list(catalog.to_string().as_bytes()).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].state, State::Locked);
    assert_eq!(items[0].display_name, "Client work");
    assert_eq!(items[0].accounts, Accounts::Own);
    assert_eq!(items[0].reason.as_deref(), Some("Pro is needed to use it."));
    assert_eq!(items[0].failure, None);
    assert_eq!(items[1].display_name, "p-third");
    assert_eq!(items[1].reason.as_deref(), Some("Pro is needed to use it."));
    // Inactive for a reason other than Pro is a profile not served.
    let other = serde_json::json!({"profiles": [{"state": "inactive", "profile_id": "p-4",
        "code": "moved_away", "reason": "Moved."}]});
    let items = list(other.to_string().as_bytes()).unwrap();
    assert_eq!(items[0].state, State::Failed);
    assert_eq!(items[0].failure, Some(Failure::Other));
}

#[test]
fn an_addition_refused_for_want_of_pro_says_where_to_sign_up() {
    let response = |body: Value| crate::transport::local::Response {
        status: 403,
        body: body.to_string().into_bytes(),
        sheet_warnings: None,
    };
    let pro = response(
        json!({"detail": {"code": "pro_required", "feature": "connections",
        "message": "Backbone's own words"}}),
    );
    assert!(matches!(
        added(&pro),
        Err(AddError::Refused(why))
            if why == "Connections with other people need Pro. Sign up in Settings › Pro."
    ));
    let other = response(json!({"detail": {"code": "forbidden", "message": "Not allowed."}}));
    assert!(matches!(added(&other), Err(AddError::Refused(why)) if why == "Not allowed."));
}

#[test]
fn a_join_request_is_answered_under_its_id_and_keeps_a_refusal() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let id = "0190c3a2c1107a3b8c9d0e1f2a3b4c5e";
    let key = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f71";
    let closed: Value =
        serde_json::from_str(include_str!("setup/fixtures/join-request-closed.json")).unwrap();
    let list: Value =
        serde_json::from_str(include_str!("setup/fixtures/join-requests.json")).unwrap();
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, list),
            (200, closed),
            (
                409,
                json!({"detail": {"code": "conflict", "message": "The request closed already."}}),
            ),
            (
                404,
                json!({"detail": {"code": "not_found", "message": "No route."}}),
            ),
            (404, json!({})),
            (404, json!({})),
        ],
    );
    let connection = profile.connect().unwrap();
    assert_eq!(connection.join_requests().unwrap()[0].number, "042917");
    let answer = connection.answer_join_request(id, true, key).unwrap();
    assert_eq!(answer.outcome, join_requests::Outcome::Approved);
    assert_eq!(
        connection.answer_join_request(id, false, key),
        Err(AddError::Refused("The request closed already.".into()))
    );
    // A missing request keeps Backbone's reason; one without a reason, its status.
    assert_eq!(
        connection.answer_join_request(id, false, key),
        Err(AddError::Refused("No route.".into()))
    );
    assert_eq!(
        connection.answer_join_request(id, false, key),
        Err(AddError::Connection(Error::Refused(404)))
    );
    assert_eq!(connection.join_requests(), Err(Error::Unsupported));
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("get /api/profile/join-requests "));
    assert!(requests[2].starts_with(&format!("post /api/profile/join-requests/{id}/approve ")));
    assert!(requests[3].starts_with(&format!("post /api/profile/join-requests/{id}/deny ")));
    // An empty body, under the caller's request ID.
    assert!(requests[2].ends_with("\r\n\r\n"));
    assert!(requests[2].contains(&format!("\r\nx-backbone-request-id: {key}\r\n")));
}

#[test]
fn sharing_opens_the_profile_or_issues_a_code_under_the_callers_id() {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(directory.path(), &socket);
    let key = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f71";
    let window: Value =
        serde_json::from_str(include_str!("setup/fixtures/join-window.json")).unwrap();
    let code: Value = serde_json::from_str(include_str!("setup/fixtures/join-code.json")).unwrap();
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, window),
            (200, code),
            (
                403,
                json!({"detail": {"code": "forbidden", "message": "Open it from a terminal."}}),
            ),
            (404, json!({})),
            (200, json!("not a window")),
            (200, json!({"open_until": "soon"})),
            (
                200,
                json!({"code": "", "expires_at": "2026-11-10T12:15:00Z"}),
            ),
            (
                200,
                json!({"code": "a".repeat(257), "expires_at": "2026-11-10T12:15:00Z"}),
            ),
            (200, json!({"code": "a1b2", "expires_at": "later"})),
        ],
    );
    let connection = profile.connect().unwrap();
    assert_eq!(
        connection.open_for_joining(key).unwrap().open_until,
        "2026-11-10T12:15:00Z"
    );
    assert_eq!(
        connection.issue_join_code(key).unwrap().expires_at,
        "2026-11-10T12:15:00Z"
    );
    assert_eq!(
        connection.issue_join_code(key),
        Err(AddError::Refused("Open it from a terminal.".into()))
    );
    // A service without the route keeps its status; a reply that can't be
    // read leaves the outcome unknown, as a lost one does.
    assert_eq!(
        connection.open_for_joining(key),
        Err(AddError::Connection(Error::Refused(404)))
    );
    assert_eq!(
        connection.open_for_joining(key),
        Err(AddError::Connection(Error::Unavailable))
    );
    // So does a success reply without a usable deadline or code.
    assert_eq!(
        connection.open_for_joining(key),
        Err(AddError::Connection(Error::Unavailable))
    );
    for _ in 0..3 {
        assert_eq!(
            connection.issue_join_code(key),
            Err(AddError::Connection(Error::Unavailable))
        );
    }
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("post /api/profile/join-window "));
    assert!(requests[2].starts_with("post /api/profile/join-codes "));
    assert!(requests[1].ends_with("\r\n\r\n"));
    assert!(requests[1].contains(&format!("\r\nx-backbone-request-id: {key}\r\n")));
}
