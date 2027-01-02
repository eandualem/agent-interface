use super::*;
use std::collections::BTreeMap;
use std::path::Path;
use std::thread;

#[derive(Deserialize)]
struct Step {
    direction: String,
    octets: usize,
    wire: String,
}
#[derive(Deserialize)]
struct Fixtures {
    cases: BTreeMap<String, Vec<Step>>,
}

fn request(socket: &mut UnixStream, expected: &str) {
    let (headers, body) = expected.split_once("\r\n\r\n").unwrap();
    let mut received = Vec::new();
    while !received.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        socket.read_exact(&mut byte).unwrap();
        received.push(byte[0]);
        assert!(received.len() < 8192);
    }
    // HTTP field ordering and capitalization are interchangeable.
    let received = String::from_utf8(received).unwrap().to_ascii_lowercase();
    let expected = headers.to_ascii_lowercase();
    assert_eq!(received.lines().next(), expected.lines().next());
    for header in expected.lines().skip(1) {
        assert!(
            received.lines().any(|line| line == header),
            "{header} missing from {received}"
        );
    }
    let mut actual = vec![0; body.len()];
    socket.read_exact(&mut actual).unwrap();
    assert_eq!(actual, body.as_bytes());
}

/// What a service answers, each list with its status.
struct Answers {
    /// What its profile says of `home`, if anything.
    home: Option<serde_json::Value>,
    agents: (u16, serde_json::Value),
    machines: (u16, serde_json::Value),
    /// The same once it has refused a terminal, if it is another answer then.
    machines_after: Option<(u16, serde_json::Value)>,
    /// The code it refuses a terminal with, else it opens it.
    refusal: Option<&'static str>,
    /// How often the terminal is opened, one after the other.
    opens: usize,
}

impl Default for Answers {
    fn default() -> Self {
        Self {
            home: None,
            agents: (200, serde_json::json!({"items": []})),
            machines: (200, serde_json::json!({"machines": []})),
            machines_after: None,
            refusal: None,
            opens: 1,
        }
    }
}

/// What a service that `answers` so is asked for, in order, when `agent`'s
/// terminal is opened, and the kind of error that comes of the last open.
fn asked_to_open(agent: &'static str, answers: Answers) -> (Vec<String>, Option<io::ErrorKind>) {
    let (asked, error) = opened_as(agent, None, answers);
    let routes = asked.into_iter().map(|(route, _)| route).collect();
    (routes, error.map(|error| error.kind()))
}

/// [`asked_to_open`] of a caller that expects `registration`, with what each
/// request says and the whole error.
fn opened_as(
    agent: &'static str,
    registration: Option<&str>,
    answers: Answers,
) -> (Vec<(String, Vec<u8>)>, Option<io::Error>) {
    use agent_interface_test_support::unix_http;
    let (directory, connection, listener) = crate::transport::tests::served_connection();
    listener.set_nonblocking(false).unwrap();
    let mut profile = serde_json::json!({
        "protocol_version": 2, "profile_id": "0a1b2c3d4e5f",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38"},
    });
    if let Some(home) = answers.home {
        profile["home"] = home;
    }
    let service = thread::spawn(move || {
        let mut asked = Vec::new();
        let (mut machines, mut machines_after) = (answers.machines, answers.machines_after);
        loop {
            let (mut socket, _) = listener.accept().unwrap();
            // A connection that asks for nothing ends the service.
            let Ok(headers) = unix_http::read_headers(&mut socket) else {
                return asked;
            };
            let lower = headers.to_ascii_lowercase();
            let said = unix_http::read_body(&mut socket, &lower, FRAME).unwrap();
            let route = headers.split(" HTTP/1.1").next().unwrap().to_owned();
            let (status, body) = match route.as_str() {
                "GET /api/profile" => (200, profile.to_string()),
                "GET /api/agents" => (answers.agents.0, answers.agents.1.to_string()),
                "GET /api/status/services" => (machines.0, machines.1.to_string()),
                "POST /api/terminals/open" if answers.refusal.is_some() => {
                    machines = machines_after.take().unwrap_or(machines);
                    let changed = answers.refusal == Some("registration_changed");
                    let detail = serde_json::json!({"code": answers.refusal, "message": "No."});
                    let detail = serde_json::json!({"detail": detail}).to_string();
                    (if changed { 409 } else { 403 }, detail)
                }
                "POST /api/terminals/open" => {
                    write!(
                        socket,
                        "HTTP/1.1 101 Switching Protocols\r\nConnection: upgrade\r\nUpgrade: {CARRIER}\r\n\r\n{{\"type\":\"opened\",\"agent\":\"{agent}\",\"access\":\"watch\",\"cols\":80,\"rows\":24}}\n"
                    )
                    .unwrap();
                    asked.push((route, said));
                    continue;
                }
                _ => {
                    let run = include_str!("../runs/fixtures/run-stop-confirmed.json");
                    (200, run.to_owned())
                }
            };
            unix_http::write_response(&mut socket, status, &body).unwrap();
            asked.push((route, said));
        }
    });
    let mut error = None;
    for _ in 0..answers.opens {
        // As a pane of its own would, with a clone.
        let pane = connection.clone();
        error = pane.open_terminal(agent, registration, None).err();
    }
    drop(UnixStream::connect(directory.path().join("api.sock")).unwrap());
    (service.join().unwrap(), error)
}

/// An open names a registration when the caller knows one: it takes no null,
/// and none for a run's view.
#[test]
fn an_open_names_a_registration_when_known() {
    use serde_json::{Value, json};
    const RUN: &str = "run-0193a1b2c3d47e5f8a9b0c1d2e3f4a61";
    let own = "0123456789abcdef0123456789abcdef";
    for (agent, known, sent) in [
        ("worker", Some(own), true),
        ("worker", None, false),
        (RUN, Some(own), false),
    ] {
        let (asked, error) = opened_as(agent, known, Answers::default());
        assert!(error.is_none(), "{agent}: {error:?}");
        let opens = asked
            .iter()
            .find(|(route, _)| route == "POST /api/terminals/open");
        let said: Value = serde_json::from_slice(&opens.unwrap().1).unwrap();
        let mut wanted = json!({"agent": agent, "cols": 80, "rows": 24});
        if sent {
            wanted["expected_registration_id"] = json!(own);
        }
        assert_eq!(said, wanted, "{agent}, {known:?}");
    }
}

/// It is no lost connection, and is asked for no second time.
#[test]
fn a_changed_registration_is_a_refusal_that_keeps_its_code() {
    let answers = Answers {
        refusal: Some("registration_changed"),
        ..Answers::default()
    };
    let own = "0123456789abcdef0123456789abcdef";
    let (asked, error) = opened_as("worker", Some(own), answers);
    let error = error.expect("a refusal");
    assert_eq!(refusal_code(&error), Some("registration_changed"));
    assert_eq!(error.kind(), io::ErrorKind::Other);
    let opens = asked
        .iter()
        .filter(|(route, _)| route == "POST /api/terminals/open");
    assert_eq!(opens.count(), 1);
}

/// A home that is stopping refuses the opening of a terminal as if the machine
/// that asks had been removed from the profile, and that machine believes it.
/// Most of that time it refuses every other request too, so one that it answers
/// comes first.
#[test]
fn away_from_the_home_a_terminal_is_asked_for_only_once_the_home_has_answered() {
    use serde_json::json;
    const CHECK: &str = "GET /api/profile";
    const HOME: &str = "GET /api/status/services";
    const OPEN: &str = "POST /api/terminals/open";
    const RUN: &str = "GET /api/runs/0193a1b2c3d47e5f8a9b0c1d2e3f4a61";
    for (agent, lookup) in [
        ("worker", None),
        ("run-0193a1b2c3d47e5f8a9b0c1d2e3f4a61", Some(RUN)),
    ] {
        let after_the_check = |then: &[&str]| -> Vec<String> {
            let asked = std::iter::once(CHECK).chain(lookup);
            asked.chain(then.iter().copied()).map(Into::into).collect()
        };
        let asked = |home, status| {
            let machines = (status, json!({"machines": []}));
            let answers = Answers {
                home,
                machines,
                ..Answers::default()
            };
            asked_to_open(agent, answers)
        };
        assert_eq!(
            asked(Some(json!(true)), 503),
            (after_the_check(&[OPEN, CHECK]), None),
            "{agent} at home"
        );
        for home in [Some(json!(false)), None, Some(json!("true"))] {
            assert_eq!(
                asked(home.clone(), 503),
                (
                    after_the_check(&[HOME]),
                    Some(io::ErrorKind::HostUnreachable)
                ),
                "{agent}, home {home:?}, which does not answer"
            );
            assert_eq!(
                asked(home.clone(), 200),
                (after_the_check(&[HOME, OPEN, CHECK]), None),
                "{agent}, home {home:?}, which answers"
            );
        }
    }
}

/// Only a home older than 0.5.6 can refuse a terminal so. Once it has said that it
/// is not, no pane asks it again, and none reads the list of agents.
#[test]
fn a_home_that_tells_when_it_stops_is_read_once_for_all_terminals() {
    use serde_json::{Value, json};
    const CHECK: &str = "GET /api/profile";
    const HOME: &str = "GET /api/status/services";
    const OPEN: &str = "POST /api/terminals/open";
    let read_each_time = [CHECK, HOME, OPEN, CHECK].repeat(2);
    let read_once = [&[CHECK, HOME, OPEN, CHECK][..], &[CHECK, OPEN, CHECK]].concat();
    for (home, version, wanted) in [
        (true, json!("0.5.6"), &read_once),
        (true, json!("0.6.0"), &read_once),
        (true, json!("0.5.5"), &read_each_time),
        (true, json!("0.5.6-rc.1"), &read_each_time),
        (true, json!("newest"), &read_each_time),
        (true, Value::Null, &read_each_time),
        // Another machine's version says nothing of the home.
        (false, json!("0.5.6"), &read_each_time),
    ] {
        let case = format!("home {home}, version {version}");
        let machine = json!({"id": "other", "home": home, "version": version});
        let answers = Answers {
            home: Some(json!(false)),
            machines: (200, json!({"machines": [machine]})),
            opens: 2,
            ..Answers::default()
        };
        let (asked, error) = asked_to_open("worker", answers);
        assert_eq!(&asked, wanted, "{case}");
        assert_eq!(error, None, "{case}");
    }
}

/// A home that is moving is back by itself, so the terminal is asked for again. One
/// that moved without this machine would refuse it for ever.
#[test]
fn a_terminal_waits_for_a_home_that_moves_and_not_for_one_that_moved() {
    use serde_json::json;
    let moving = include_str!("../home_move/fixtures/error-home-moving.json");
    let moved = include_str!("../home_move/fixtures/error-home-moved.json");
    for (status, refusal, kind) in [
        (503, moving, io::ErrorKind::HostUnreachable),
        (409, moved, io::ErrorKind::PermissionDenied),
    ] {
        let answers = Answers {
            home: Some(json!(false)),
            machines: (status, serde_json::from_str(refusal).unwrap()),
            ..Answers::default()
        };
        assert_eq!(asked_to_open("worker", answers).1, Some(kind));
    }
    let checked = |error| verify_error(error, false).kind();
    assert_eq!(
        checked(crate::profiles::Error::HomeMoving { retry_after: 30 }),
        io::ErrorKind::NotConnected
    );
    assert_eq!(
        checked(crate::profiles::Error::HomeMoved),
        io::ErrorKind::PermissionDenied
    );
}

/// The home cannot be removed from its own profile. Told so, it was the agent's
/// machine that is stopping, and it may be back in a moment.
#[test]
fn only_the_home_takes_a_removal_for_a_machine_out_of_reach() {
    use serde_json::json;
    for (home, removed) in [
        (Some(json!(true)), io::ErrorKind::HostUnreachable),
        (Some(json!(false)), io::ErrorKind::Other),
        (None, io::ErrorKind::Other),
    ] {
        for (code, kind) in [
            ("machine_removed", removed),
            ("forbidden", io::ErrorKind::Other),
        ] {
            let answers = Answers {
                home: home.clone(),
                refusal: Some(code),
                ..Answers::default()
            };
            let (asked, error) = asked_to_open("worker", answers);
            // Away from it, whose machine the agent runs on is read then.
            let looks = code == "machine_removed" && home != Some(json!(true));
            let last = if looks {
                "GET /api/agents"
            } else {
                "POST /api/terminals/open"
            };
            assert_eq!(asked.last().unwrap(), last, "home {home:?}, {code}");
            assert_eq!(error, Some(kind), "home {home:?}, {code}");
        }
    }
}

/// Away from the home a removal may be meant. It is not when the agent runs on a
/// machine that is not the home: that one is stopping, and removes nobody. Only
/// what the home then says of both machines proves it.
#[test]
fn a_removal_told_by_a_third_machine_is_that_machine_out_of_reach() {
    use serde_json::{Value, json};
    let on = |machine: Value| json!({"items": [{"name": "worker", "machine": machine}]});
    let machines = |home: Value| {
        let third = json!({"id": "third", "home": false});
        json!({"machines": [{"id": "home", "home": home}, third]})
    };
    let third = || (200, on(json!({"id": "third"})));
    let known = || (200, machines(json!(true)));
    let removed = |agent, agents, machines| {
        let answers = Answers {
            home: Some(json!(false)),
            agents,
            machines,
            refusal: Some("machine_removed"),
            ..Answers::default()
        };
        asked_to_open(agent, answers).1
    };
    assert_eq!(
        removed("worker", third(), known()),
        Some(io::ErrorKind::HostUnreachable)
    );
    for (case, agents, machines) in [
        (
            "an agent of the home",
            (200, on(json!({"id": "home"}))),
            known(),
        ),
        (
            "an agent of no known machine",
            (200, on(Value::Null)),
            known(),
        ),
        ("agents not read", (503, third().1), known()),
        ("no known home", third(), (200, machines(Value::Null))),
    ] {
        let error = removed("worker", agents, machines);
        assert_eq!(error, Some(io::ErrorKind::Other), "{case}");
    }
    // What was read before the open doesn't count: the home may be another since.
    let answers = Answers {
        home: Some(json!(false)),
        agents: third(),
        machines: known(),
        machines_after: Some((503, json!({}))),
        refusal: Some("machine_removed"),
        ..Answers::default()
    };
    let (asked, error) = asked_to_open("worker", answers);
    assert_eq!(asked.last().unwrap(), "GET /api/status/services");
    assert_eq!(error, Some(io::ErrorKind::Other), "machines not read");
    let run = "run-0193a1b2c3d47e5f8a9b0c1d2e3f4a61";
    let error = removed(run, third(), known());
    assert_eq!(error, Some(io::ErrorKind::Other), "a run's view");
}

fn worker(cols: u16, rows: u16) -> Open<'static> {
    Open {
        agent: "worker",
        expected_registration_id: None,
        cols,
        rows,
    }
}

/// A service may say more of what it opened than the app reads.
#[test]
fn an_opened_terminal_may_name_its_machine_and_registration() {
    let opened = serde_json::json!({
        "type": "opened", "agent": "worker", "access": "type", "cols": 80, "rows": 24,
        "machine_id": "5f2c9e0d1b7a4e38",
        "registration_id": "0123456789abcdef0123456789abcdef",
    });
    let read = serde_json::from_value::<Frame>(opened);
    assert!(matches!(read, Ok(Frame::Opened { cols: 80, .. })));
}

/// The kind of error that comes of an open the service answers with `wire`.
fn refused_with(wire: String) -> io::ErrorKind {
    use agent_interface_test_support::unix_http;
    let (_directory, listener, path) = crate::transport::tests::local_listener();
    let service = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let headers = unix_http::read_headers(&mut socket).unwrap();
        unix_http::read_body(&mut socket, &headers.to_ascii_lowercase(), FRAME).unwrap();
        socket.write_all(wire.as_bytes()).unwrap();
    });
    let opened = open(Path::new(&path), "0a1b2c3d4e5f", &worker(80, 24));
    service.join().unwrap();
    opened.err().expect("no terminal").kind()
}

/// Core answers so when it was too slow for an open, or could not reach the
/// home or the agent's machine. The status alone says it, however little of the
/// answer arrives.
#[test]
fn an_open_that_was_too_slow_is_a_machine_out_of_reach() {
    use io::ErrorKind::{HostUnreachable, Other};
    for (status, kind) in [
        (500, Other),
        (502, HostUnreachable),
        (503, HostUnreachable),
        (504, HostUnreachable),
    ] {
        for (length, body) in [(0, ""), (6, "Failed"), (20, "Fail")] {
            let wire =
                format!("HTTP/1.1 {status} Refused\r\nContent-Length: {length}\r\n\r\n{body}");
            assert_eq!(refused_with(wire.clone()), kind, "{wire}");
        }
    }
}

#[test]
fn service_wire_examples_over_private_sockets() {
    let fixtures: Fixtures = serde_json::from_str(include_str!("wire.json")).unwrap();
    assert_eq!(fixtures.cases.len(), 10);
    for (name, steps) in fixtures.cases {
        let (_directory, listener, path) = crate::transport::tests::local_listener();
        let watch = name == "watch_pause_overrun_resume";
        for step in &steps {
            assert_eq!(step.octets, step.wire.len());
        }
        // Of these only a 503 says that something is out of reach.
        let transient = steps
            .iter()
            .any(|step| step.direction == "service" && step.wire.starts_with("HTTP/1.1 503"));
        let answer = steps[1].wire.clone();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(TIMEOUT)).unwrap();
            request(&mut socket, &steps[0].wire);
            for step in &steps[1..] {
                if step.direction == "service" {
                    for bytes in step.wire.as_bytes().chunks(11) {
                        socket.write_all(bytes).unwrap();
                    }
                } else {
                    // The service fixture deliberately injects forbidden watch input and
                    // resize. A conforming client suppresses both before the socket.
                    for line in step.wire.split_inclusive('\n') {
                        if watch && (line.contains("\"input\"") || line.contains("\"resize\"")) {
                            continue;
                        }
                        let mut actual = vec![0; line.len()];
                        socket.read_exact(&mut actual).unwrap();
                        assert_eq!(actual, line.as_bytes());
                    }
                }
            }
        });
        let (cols, rows) = if watch { (120, 40) } else { (80, 24) };
        let opened = open(Path::new(&path), "0a1b2c3d4e5f", &worker(cols, rows));
        if let Some(code) = name.strip_prefix("refused_") {
            let error = opened.err().expect("refusal");
            let reason = error.to_string();
            // The words are the service's own; its code is not for people.
            let message = format!(r#""message":"{reason}""#);
            assert!(answer.contains(&message), "{reason}");
            assert_eq!(refusal_code(&error), Some(code));
            assert_eq!(error.kind() == io::ErrorKind::HostUnreachable, transient);
        } else {
            let (mut stream, mut writer, _close) =
                opened.unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(stream.size, (80, 24));
            assert_eq!(
                stream.access,
                if watch { Access::Watch } else { Access::Type }
            );
            let initial = stream.read().unwrap();
            assert_eq!(
                initial,
                Event::Output(
                    STANDARD
                        .decode("G2MbWz8xMDQ5aBtbMkobW0hyZWFkeRtbMTs2SA==")
                        .unwrap()
                )
            );
            assert_eq!(stream.read().unwrap(), Event::RepaintEnd);
            match name.as_str() {
                "type_and_close" => {
                    writer.input(b"\x1b[200~a\xff\0\r\x1b[201~").unwrap();
                    assert_eq!(stream.read().unwrap(), Event::Output(vec![0xe2]));
                    assert_eq!(
                        stream.read().unwrap(),
                        Event::Output(vec![0x82, 0xac, 0xff])
                    );
                    writer.resize(100, 30).unwrap();
                    assert_eq!(stream.read().unwrap(), Event::Resized(100, 30));
                    assert_eq!(
                        stream.read().unwrap(),
                        Event::Ended("process_exited".into())
                    );
                }
                "watch_pause_overrun_resume" => {
                    assert!(writer.input(b"x").is_err());
                    writer.resize(110, 50).unwrap();
                    writer.pause(true).unwrap();
                    writer.pause(false).unwrap();
                    assert_eq!(stream.read().unwrap(), Event::Dropped);
                    assert_eq!(stream.read().unwrap(), initial);
                    assert_eq!(stream.read().unwrap(), Event::RepaintEnd);
                    assert_eq!(stream.read().unwrap(), Event::Output(vec![b'x']));
                    assert_eq!(stream.read().unwrap(), Event::Ended("access_ended".into()));
                }
                "ended_while_paused" => {
                    writer.pause(true).unwrap();
                    assert_eq!(
                        stream.read().unwrap(),
                        Event::Ended("connection_lost".into())
                    );
                }
                "abrupt_eof" => assert_eq!(
                    stream.read().unwrap_err().kind(),
                    io::ErrorKind::UnexpectedEof
                ),
                _ => panic!("unhandled fixture {name}"),
            }
        }
        server.join().unwrap();
    }
}

/// The error of reading a frame when the service sent `wire`, and its
/// connection was then cut.
fn cut_after(wire: &[u8]) -> io::ErrorKind {
    let (mut service, socket) = UnixStream::pair().unwrap();
    let wire = wire.to_vec();
    let service = thread::spawn(move || {
        let _ = service.write_all(&wire);
    });
    let mut reader = BufReader::new(Cursor::new(Bytes::new()).chain(socket));
    let error = read_frame(&mut reader).err().expect("no whole frame");
    service.join().unwrap();
    error.kind()
}

#[test]
fn a_frame_cut_short_is_a_lost_connection_and_not_a_broken_protocol() {
    let output = br#"{"type":"output","data_b64":"eA=="}"#;
    for end in [1, output.len() / 2, output.len()] {
        assert_eq!(
            cut_after(&output[..end]),
            io::ErrorKind::UnexpectedEof,
            "cut after {end} bytes"
        );
    }
    let mut endless = vec![b'{'];
    endless.resize(FRAME, b' ');
    let broken: [&[u8]; 3] = [&endless, b"{}\n", b"output"];
    for wire in broken {
        assert_eq!(cut_after(wire), io::ErrorKind::InvalidData);
    }
}
