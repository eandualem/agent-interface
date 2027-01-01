use super::*;
use agent_interface_roster::profiles::Profile;
use agent_interface_test_support::unix_http;
use serde_json::json;

/// The version check each connection makes first.
fn health() -> String {
    let version = agent_interface_roster::profiles::MINIMUM_CORE.to_string();
    json!({ "version": version }).to_string()
}

/// The profile `label`, whose service listens at `socket`.
fn profile(label: &str, socket: &std::path::Path) -> Profile {
    Profile::parse(
        &serde_json::to_vec(&json!({
            "state": "serving", "protocol_version": 2,
            "profile_id": format!("profile-{label}"),
            "display_name": label,
            "instance_id": format!("instance-{label}"),
            "machine": {"id": format!("machine-{label}")},
            "socket": socket, "tmux_socket": socket.with_file_name("tmux.sock"),
            "credential_reference": {"type": "socket"}
        }))
        .unwrap(),
    )
    .unwrap()
}

// Two requests after the handshake: a sentinel roster, then either another
// observation or a refusal from a replacement bound at the same socket path.
// With `recovers`, the second is a refusal (401) and a third good one follows.
fn provider(
    label: &'static str,
    delay: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
    replace: bool,
    recovers: bool,
) -> (tempfile::TempDir, Profile, JoinHandle<()>) {
    let directory = tempfile::tempdir().unwrap();
    let (path, mut listener) = unix_http::bind_private(directory.path(), "api.sock").unwrap();
    let profile = profile(label, &path);
    let server = thread::spawn(move || {
        let mut attempt = 0;
        while attempt < if recovers { 4 } else { 3 } {
            let mut stream =
                unix_http::accept(&listener, Duration::from_secs(10), "request").unwrap();
            let request = unix_http::read_headers(&mut stream)
                .unwrap()
                .to_ascii_lowercase();
            // This provider has no push stream, and says so without counting.
            if request.starts_with("get /api/stream") {
                unix_http::write_response(&mut stream, 404, "").unwrap();
                continue;
            }
            if request.starts_with("get /health ") {
                unix_http::write_response(&mut stream, 200, &health()).unwrap();
                continue;
            }
            // The swarm, services and presence reads after each roster are
            // answered without counting, and name the same profile as every
            // request.
            let swarms = request.starts_with("get /api/swarms?");
            let services = request.starts_with("get /api/status/services ");
            let presence = request.starts_with("get /api/presence ");
            let target = if swarms {
                "/api/swarms?ended_since=9999-12-31t23:59:59z"
            } else if services {
                "/api/status/services"
            } else if presence {
                "/api/presence"
            } else if attempt == 0 {
                "/api/profile"
            } else {
                "/api/agents"
            };
            assert!(request.starts_with(&format!("get {target} http/1.1\r\n")));
            assert!(request.contains(&format!(
                "x-agent-interface-profile-id: profile-{label}\r\n"
            )));
            if swarms {
                unix_http::write_response(&mut stream, 200, r#"{"items":[]}"#).unwrap();
                continue;
            }
            if services {
                unix_http::write_response(&mut stream, 200, r#"{"machines":[]}"#).unwrap();
                continue;
            }
            if presence {
                unix_http::write_response(&mut stream, 404, "{}").unwrap();
                continue;
            }
            if attempt == 1
                && let Some((arrived, release)) = &delay
            {
                arrived.send(()).unwrap();
                release.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            let (status, body) = if attempt == 0 {
                (
                    200,
                    json!({
                        "protocol_version": 2,
                        "profile_id": format!("profile-{label}"),
                        "instance_id": format!("instance-{label}"),
                        "machine": {"id": format!("machine-{label}")}
                    }),
                )
            } else if attempt == 2 && recovers {
                (401, json!({}))
            } else if attempt == 2 && replace {
                (
                    409,
                    json!({"detail": {"code": "binding_mismatch", "message": "Profile binding does not match."}}),
                )
            } else {
                (
                    200,
                    json!({"items": [{
                        "name": "worker", "state": "busy", "reason": format!("sentinel-{label}-{attempt}")
                    }]}),
                )
            };
            let body = body.to_string();
            unix_http::write_response(&mut stream, status, &body).unwrap();
            if attempt == 1 && replace {
                listener = unix_http::replace_socket(listener, &path).unwrap();
            }
            attempt += 1;
        }
    });
    (directory, profile, server)
}

#[test]
fn bound_workers_keep_delayed_responses_and_stale_caches_separate() {
    let (arrived, reading) = mpsc::channel();
    let (release, delayed) = mpsc::channel();
    let (_directory_a, profile_a, server_a) = provider("a", Some((arrived, delayed)), true, false);
    let (_directory_b, profile_b, server_b) = provider("b", None, false, false);
    let connection_a = profile_a.connect().unwrap();
    let connection_b = profile_b.connect().unwrap();
    let identity_a = connection_a.identity().clone();
    let identity_b = connection_b.identity().clone();
    let (wake_a, woken_a) = mpsc::channel();
    let (resume_a, resumed_a) = mpsc::channel();
    let source_a = BoundRosterSource::start(connection_a, move || {
        let _ = wake_a.send(());
        // Hold each published observation until the test has inspected it.
        assert_ne!(
            resumed_a.recv_timeout(Duration::from_secs(10)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
    })
    .unwrap();
    reading.recv_timeout(Duration::from_secs(5)).unwrap();
    // A is in flight while B completes.
    let (wake_b, woken_b) = mpsc::channel();
    let (resume_b, resumed_b) = mpsc::channel();
    let source_b = BoundRosterSource::start(connection_b, move || {
        let _ = wake_b.send(());
        assert_ne!(
            resumed_b.recv_timeout(Duration::from_secs(10)),
            Err(mpsc::RecvTimeoutError::Timeout)
        );
    })
    .unwrap();
    woken_b.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(source_a.take_update().is_none());
    let answered = Instant::now();
    release.send(()).unwrap();
    woken_a.recv_timeout(Duration::from_secs(5)).unwrap();
    let first_a = {
        let state = source_a.state.lock().unwrap();
        assert!(state.pending);
        state.update.clone()
    };
    assert_eq!(first_a.identity, identity_a);
    assert_eq!(
        first_a.snapshot.details["worker"].reason.as_deref(),
        Some("sentinel-a-1")
    );
    assert!(first_a.error.is_none() && first_a.snapshot.error.is_none());
    assert!(first_a.snapshot.asked_at.unwrap() < answered);
    let first_b = source_b.take_update().unwrap();
    assert_eq!(first_b.identity, identity_b);
    assert_eq!(
        first_b.snapshot.details["worker"].reason.as_deref(),
        Some("sentinel-b-1")
    );
    assert!(first_b.error.is_none() && first_b.snapshot.error.is_none());
    // A's refusal must replace its unread success without emitting a duplicate
    // wake while already pending, retaining A's timestamp and sentinel.
    // Meanwhile B took its first update so B's second poll wakes independently.
    resume_a.send(()).unwrap();
    resume_b.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while source_a.state.lock().unwrap().update.error.is_none() {
        assert!(Instant::now() < deadline, "A never published its refusal");
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(woken_a.try_recv(), Err(mpsc::TryRecvError::Empty));
    let failed_a = source_a.take_update().unwrap();
    assert_eq!(failed_a.identity, identity_a);
    assert_eq!(failed_a.error, Some(Error::BindingMismatch));
    assert!(failed_a.snapshot.error.is_some());
    assert_eq!(failed_a.snapshot.observed_at, first_a.snapshot.observed_at);
    assert_eq!(failed_a.snapshot.asked_at, first_a.snapshot.asked_at);
    assert_eq!(failed_a.snapshot.states, first_a.snapshot.states);
    assert_eq!(failed_a.snapshot.details, first_a.snapshot.details);
    woken_b.recv_timeout(Duration::from_secs(5)).unwrap();
    let next_b = source_b.take_update().unwrap();
    assert_eq!(next_b.identity, identity_b);
    assert_eq!(
        next_b.snapshot.details["worker"].reason.as_deref(),
        Some("sentinel-b-2")
    );
    assert!(next_b.error.is_none() && next_b.snapshot.error.is_none());
    assert!(next_b.snapshot.observed_at > first_b.snapshot.observed_at);
    // Stop before releasing the final callbacks, so a third poll cannot race
    // teardown after the fixture providers have finished serving responses.
    source_a.asks.send(Ask::Stop).unwrap();
    source_b.asks.send(Ask::Stop).unwrap();
    drop(resume_a);
    drop(resume_b);
    drop(source_a);
    drop(source_b);
    assert_eq!(woken_a.recv(), Err(mpsc::RecvError));
    assert_eq!(woken_b.recv(), Err(mpsc::RecvError));
    server_a.join().unwrap();
    server_b.join().unwrap();
}

#[test]
fn a_read_after_a_refusal_clears_it_and_shows_the_new_roster() {
    let (_directory, profile, server) = provider("a", None, false, true);
    let connection = profile.connect().unwrap();
    let (wake, woken) = mpsc::channel();
    let source = BoundRosterSource::start(connection, move || {
        let _ = wake.send(());
    })
    .unwrap();
    let next = || loop {
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        if let Some(update) = source.take_update() {
            break update;
        }
    };
    let first = next();
    assert!(first.error.is_none() && first.snapshot.error.is_none());
    let refused = next();
    assert_eq!(refused.error, Some(Error::Refused(401)));
    assert!(refused.snapshot.error.is_some());
    assert_eq!(refused.snapshot.states, first.snapshot.states);
    assert_eq!(refused.snapshot.observed_at, first.snapshot.observed_at);
    let recovered = next();
    assert!(recovered.error.is_none() && recovered.snapshot.error.is_none());
    assert_eq!(
        recovered.snapshot.details["worker"].reason.as_deref(),
        Some("sentinel-a-3")
    );
    assert!(recovered.snapshot.observed_at > first.snapshot.observed_at);
    // Drop alone stops the worker, and its wake callback goes with it.
    drop(source);
    while woken.try_recv() == Ok(()) {}
    assert_eq!(woken.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    server.join().unwrap();
}

/// While the home moves, the last roster stays, with what Core says of the move,
/// and Core is asked again when it said so.
#[test]
fn a_moving_home_keeps_the_roster_and_is_asked_again_when_core_says() {
    let directory = tempfile::tempdir().unwrap();
    let (path, listener) = unix_http::bind_private(directory.path(), "api.sock").unwrap();
    let entry = profile("a", &path);
    let server = thread::spawn(move || {
        let moving = json!({"detail": {
            "code": "home_moving", "retry_after": 1,
            "message": "The profile is paused while its home moves to desktop.",
        }});
        let served = json!({
            "protocol_version": 2, "profile_id": "profile-a", "instance_id": "instance-a",
            "machine": {"id": "machine-a"},
        });
        let roster = json!({"items": [{"name": "worker", "state": "busy"}]});
        let (mut asked, mut rosters) = (0, 0);
        while rosters < 3 {
            let mut stream =
                unix_http::accept(&listener, Duration::from_secs(10), "request").unwrap();
            let request = unix_http::read_headers(&mut stream).unwrap();
            let (status, body) = match request.split(' ').nth(1).unwrap() {
                "/health" => (200, health()),
                "/api/profile" => {
                    asked += 1;
                    if asked == 1 {
                        (200, served.to_string())
                    } else {
                        (503, moving.to_string())
                    }
                }
                "/api/agents" => {
                    rosters += 1;
                    if rosters == 2 {
                        (503, moving.to_string())
                    } else {
                        (200, roster.to_string())
                    }
                }
                _ => (404, "{}".into()),
            };
            unix_http::write_response(&mut stream, status, &body).unwrap();
        }
    });
    let connection = entry.connect().unwrap();
    let (wake, woken) = mpsc::channel();
    let source = BoundRosterSource::start(connection, move || {
        let _ = wake.send(());
    })
    .unwrap();
    let next = || loop {
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
        if let Some(update) = source.take_update() {
            break update;
        }
    };
    let first = next();
    assert!(first.error.is_none() && first.away.is_none());
    let paused = next();
    let at = Instant::now();
    assert_eq!(paused.error, Some(Error::HomeMoving { retry_after: 1 }));
    assert_eq!(
        paused.away,
        Some(HomeAway::Moving {
            message: "The profile is paused while its home moves to desktop.".into(),
            movement: None
        })
    );
    assert_eq!(paused.snapshot.states, first.snapshot.states);
    let back = next();
    assert!(back.error.is_none() && back.away.is_none());
    assert!(at.elapsed() >= Duration::from_millis(900));
    drop(source);
    server.join().unwrap();
}

#[test]
fn a_moving_home_that_gives_no_answer_for_long_is_an_outage() {
    let moving = Some(Error::HomeMoving { retry_after: 10 });
    let gone = Error::Unavailable;
    assert_eq!(Some(standing(moving, gone, Duration::ZERO)), moving);
    assert_eq!(standing(moving, gone, RESTART), gone);
    // One that moved does not come back by itself.
    let moved = Some(Error::HomeMoved);
    assert_eq!(standing(moved, gone, RESTART), Error::HomeMoved);
}

/// How a service answers one read of its health: with a status and a body, or never.
type Answer = Option<(u16, String)>;

/// A service that tells `events` of each read of its agents and of its health, and
/// answers the latter as `answers` says. What a connection reads first is answered
/// at once.
fn told(
    events: mpsc::Sender<&'static str>,
    answers: mpsc::Receiver<Answer>,
) -> (tempfile::TempDir, Profile) {
    let directory = tempfile::tempdir().unwrap();
    let (path, listener) = unix_http::bind_private(directory.path(), "api.sock").unwrap();
    let profile = profile("tmux", &path);
    thread::spawn(move || {
        let mut connected = false;
        let mut unanswered = Vec::new();
        while let Ok(mut stream) = unix_http::accept(&listener, Duration::from_secs(10), "request")
        {
            let Ok(request) = unix_http::read_headers(&mut stream) else {
                continue;
            };
            let (status, body) = match request.split(' ').nth(1).unwrap() {
                "/health" if !connected => (200, health()),
                "/health" => {
                    let _ = events.send("health");
                    match answers.recv() {
                        Ok(Some(answer)) => answer,
                        Ok(None) => {
                            unanswered.push(stream);
                            continue;
                        }
                        Err(_) => break,
                    }
                }
                "/api/profile" => {
                    connected = true;
                    let identity = json!({
                        "protocol_version": 2,
                        "profile_id": "profile-tmux", "instance_id": "instance-tmux",
                        "machine": {"id": "machine-tmux"}
                    });
                    (200, identity.to_string())
                }
                "/api/agents" => {
                    let _ = events.send("agents");
                    (200, json!({ "items": [] }).to_string())
                }
                _ => (404, "{}".into()),
            };
            let _ = unix_http::write_response(&mut stream, status, &body);
        }
    });
    (directory, profile)
}

/// Each pass shows its roster before it asks what Core says of tmux. That wakes a
/// window only when it is new, and stays until a good read comes without it.
#[test]
fn what_core_says_of_tmux_follows_the_roster_and_holds_nothing_up() {
    let (event, events) = mpsc::channel();
    let (answer, answers) = mpsc::channel();
    let (_directory, profile) = told(event.clone(), answers);
    let connection = profile.connect().unwrap();
    let source = BoundRosterSource::start(connection, move || {
        let _ = event.send("wake");
    })
    .unwrap();
    // The longest step is the one after a health without an answer: the 2 seconds it
    // is given, then `POLL`, 0.2 seconds here. The rest is room for a busy machine,
    // and still less than the 15 seconds of a read without a time of its own.
    let next = || events.recv_timeout(Duration::from_secs(10)).unwrap();
    // One pass, from its roster to the next one's: what was said when the roster
    // showed, and what the window was woken for after the health was answered.
    let pass = |answered: Answer| {
        assert_eq!(next(), "wake");
        let shown = source.take_update().unwrap().tmux_mismatch;
        assert_eq!(next(), "health");
        answer.send(answered).unwrap();
        let mut news = None;
        if next() == "wake" {
            news = Some(source.take_update().unwrap().tmux_mismatch);
            assert_eq!(next(), "agents");
        }
        (shown, news)
    };
    let fits = json!({
        "healthy": true,
        "components": {"home": {"healthy": true}, "journal": {"healthy": true}, "service": {"healthy": true}},
        "version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
        "started": "2026-12-24T23:37:12.743784488Z"
    });
    let said = Some("The tmux server here is of another version.".to_owned());
    let mut differs = fits.clone();
    differs["tmux_mismatch"] = json!(said);
    let good = |health: &serde_json::Value| Some((200, health.to_string()));

    assert_eq!(next(), "agents");
    assert_eq!(pass(good(&fits)), (None, None));
    assert_eq!(pass(good(&differs)), (None, Some(said.clone())));
    assert_eq!(pass(good(&differs)), (said.clone(), None), "the same again");
    assert_eq!(pass(Some((500, "{}".into()))), (said.clone(), None));
    assert_eq!(pass(None), (said.clone(), None), "no answer at all");
    assert_eq!(pass(good(&fits)), (said, Some(None)));
    // The service goes first: the worker may wait for what it says of its health.
    drop(answer);
    drop(source);
}

/// A run `id` of the agent `worker`, in `state`.
fn run(id: u8, state: &str) -> serde_json::Value {
    json!({
        "run_id": format!("{id:032x}"), "agent_id": "a".repeat(32), "agent": "worker",
        "kind": "test", "label": "cargo test", "state": state,
        "finished_at": (state == "finished").then_some("2026-11-10T10:21:47Z"),
    })
}

/// A person's ask is answered at once and the stream's only at its time. The runs
/// come out in their order, and no ask that came with them is lost.
#[test]
fn a_persons_ask_is_read_at_once_and_the_streams_waits() {
    let far = Duration::from_secs(600);
    let (asks, asked) = mpsc::channel();
    let start = Instant::now();

    asks.send(Ask::ReadSoon).unwrap();
    asks.send(Ask::Read).unwrap();
    let mut due = start + far;
    assert_eq!(wait(&asked, &mut due, start + far), Woken::Read(vec![]));

    let soonest = Instant::now() + Duration::from_millis(300);
    asks.send(Ask::ReadSoon).unwrap();
    asks.send(Ask::ReadSoon).unwrap();
    let mut due = start + far;
    assert_eq!(wait(&asked, &mut due, soonest), Woken::Read(vec![]));
    assert!(Instant::now() >= soonest);
    // One that is due earlier is not put off.
    asks.send(Ask::ReadSoon).unwrap();
    let mut due = Instant::now();
    assert_eq!(wait(&asked, &mut due, start + far), Woken::Read(vec![]));

    let taken = |state| serde_json::from_value::<Run>(run(1, state)).unwrap();
    // Runs that go on coming put off no read: it is due with the first of them.
    for last in [Ask::Read, Ask::ReadSoon] {
        let soon = matches!(last, Ask::ReadSoon);
        asks.send(Ask::Run(Box::new(taken("queued")))).unwrap();
        asks.send(last).unwrap();
        asks.send(Ask::Run(Box::new(taken("running")))).unwrap();
        let mut due = start + far;
        let runs = vec![taken("queued"), taken("running")];
        let woken = wait(&asked, &mut due, start + far / 2);
        if soon {
            assert_eq!(woken, Woken::Runs(runs));
            assert_eq!(due, start + far / 2, "the ask is not lost");
        } else {
            assert_eq!(woken, Woken::Read(runs));
        }
    }

    asks.send(Ask::Read).unwrap();
    asks.send(Ask::Stop).unwrap();
    assert_eq!(wait(&asked, &mut due, start + far), Woken::Stop);
}

/// What a service with a push stream was asked for, in order.
enum Asked {
    Stream(std::os::unix::net::UnixStream),
    Agents(Instant),
    Runs,
}

/// A service whose agent `worker` has access revision 3 and no runs in its lists,
/// which hands over its push stream and tells of each list read.
fn streaming(seen: mpsc::Sender<Asked>) -> (tempfile::TempDir, Profile) {
    let directory = tempfile::tempdir().unwrap();
    let (path, listener) = unix_http::bind_private(directory.path(), "api.sock").unwrap();
    let profile = profile("stream", &path);
    thread::spawn(move || {
        while let Ok(mut stream) = unix_http::accept(&listener, Duration::from_secs(30), "request")
        {
            let Ok(request) = unix_http::read_headers(&mut stream) else {
                continue;
            };
            let target = request.split(' ').nth(1).unwrap();
            let (status, body) = match target.split('?').next().unwrap() {
                "/api/stream" => {
                    use std::io::Write;
                    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
                    write!(stream, "{head}event: hello\ndata: {{}}\n\n").unwrap();
                    let _ = seen.send(Asked::Stream(stream));
                    continue;
                }
                "/health" => (200, health()),
                "/api/profile" => (
                    200,
                    json!({
                        "protocol_version": 2,
                        "profile_id": "profile-stream", "instance_id": "instance-stream",
                        "machine": {"id": "machine-stream"}
                    })
                    .to_string(),
                ),
                "/api/agents" => {
                    let _ = seen.send(Asked::Agents(Instant::now()));
                    let worker = json!({
                        "name": "worker", "state": "busy", "superior": null, "access_revision": 3
                    });
                    (200, json!({ "items": [worker] }).to_string())
                }
                "/api/runs" => {
                    let _ = seen.send(Asked::Runs);
                    (200, r#"{"items":[]}"#.into())
                }
                "/api/swarms" => (200, r#"{"items":[]}"#.into()),
                "/api/status/services" => (200, r#"{"machines":[]}"#.into()),
                _ => (404, "{}".into()),
            };
            let _ = unix_http::write_response(&mut stream, status, &body);
        }
    });
    (directory, profile)
}

/// The stream's runs show without a read, an access record the list has asks for
/// none, and what does ask for one gets it only [`APART`] from the last.
#[test]
fn the_streams_runs_show_without_a_read_and_its_reads_keep_apart() {
    use std::io::Write;
    let (seen, asked) = mpsc::channel();
    let (_directory, profile) = streaming(seen);
    let (wake, woken) = mpsc::channel();
    let source = BoundRosterSource::start(profile.connect().unwrap(), move || {
        let _ = wake.send(());
    })
    .unwrap();
    let limit = Duration::from_secs(10);
    // The stream opens beside the first reads, and its `hello` asks for one more.
    // The next is due 15 seconds after that.
    let mut stream = None;
    while let Ok(seen) = asked.recv_timeout(2 * APART) {
        match seen {
            Asked::Stream(opened) => stream = Some(opened),
            Asked::Agents(_) => {}
            Asked::Runs => panic!("no run is known"),
        }
    }
    let mut stream = stream.unwrap();
    let mut push = |kind: &str, data: serde_json::Value| {
        write!(stream, "event: {kind}\ndata: {data}\n\n").unwrap();
    };
    // `holds` of the next updates that are shown, until it does.
    let until = |holds: &dyn Fn(&Runs) -> bool| {
        loop {
            if source
                .take_update()
                .is_some_and(|update| holds(&update.runs))
            {
                break;
            }
            woken.recv_timeout(limit).unwrap();
        }
    };
    push("run.changed", json!({"run": run(1, "running")}));
    until(&|runs| runs.active().len() == 1);
    push("run.changed", json!({"run": run(1, "finished")}));
    until(&|runs| runs.active().is_empty() && runs.finished().len() == 1);
    push("agent.access", json!({"agent": "worker", "revision": 3}));
    push("run.changed", json!({"run": run(2, "finished")}));
    until(&|runs| runs.finished().len() == 2);
    // One that was asked for would begin at once: the last was long ago.
    let none = asked.recv_timeout(2 * APART);
    assert!(none.is_err(), "nothing of this asks for a read");

    let read = || match asked.recv_timeout(limit).unwrap() {
        Asked::Agents(at) => at,
        _ => panic!("only the agents are read"),
    };
    push("agent.access", json!({"agent": "worker", "revision": 4}));
    let first = read();
    push("agent.place", json!({"agent": "worker"}));
    let second = read();
    assert!(second.duration_since(first) >= APART);

    // Its first and last step are read at once, those between by the same rule. One
    // whose steps came together joins the read before it.
    let step = |status: &str| json!({"id": 7, "status": status});
    push("agent.restart", step("pending"));
    let begun = read();
    assert!(begun.duration_since(second) < APART, "the first step");
    push("agent.restart", step("pending"));
    let between = read();
    assert!(between.duration_since(begun) >= APART, "a step between");
    push("agent.restart", step("failed"));
    assert!(read().duration_since(between) < APART, "the last step");
    drop(source);
}
