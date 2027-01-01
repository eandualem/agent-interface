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

/// A person's ask is answered at once and the stream's only at its time. No ask
/// that came with runs is lost.
#[test]
fn a_persons_ask_is_read_at_once_and_the_streams_waits() {
    let far = Duration::from_secs(600);
    let (asks, asked) = mpsc::channel();
    let start = Instant::now();

    asks.send(Ask::ReadSoon).unwrap();
    asks.send(Ask::Read).unwrap();
    let mut due = start + far;
    assert_eq!(wait(&asked, &mut due, start + far, &[]), Woken::Read);

    let soonest = Instant::now() + Duration::from_millis(300);
    asks.send(Ask::ReadSoon).unwrap();
    asks.send(Ask::ReadSoon).unwrap();
    let mut due = start + far;
    assert_eq!(wait(&asked, &mut due, soonest, &[]), Woken::Read);
    assert!(Instant::now() >= soonest);
    // One that is due earlier is not put off.
    asks.send(Ask::ReadSoon).unwrap();
    let mut due = Instant::now();
    assert_eq!(wait(&asked, &mut due, start + far, &[]), Woken::Read);

    // Runs that go on coming put off no read: it is due with the first of them.
    for (last, woken) in [(Ask::Read, Woken::Read), (Ask::ReadSoon, Woken::Runs)] {
        for ask in [Ask::Runs, last, Ask::Runs] {
            asks.send(ask).unwrap();
        }
        let mut due = start + far;
        assert_eq!(wait(&asked, &mut due, start + far / 2, &[]), woken);
        if woken == Woken::Runs {
            assert_eq!(due, start + far / 2, "the ask is not lost");
        }
    }

    asks.send(Ask::Read).unwrap();
    asks.send(Ask::Stop).unwrap();
    assert_eq!(wait(&asked, &mut due, start + far, &[]), Woken::Stop);
}

/// What the stream tells of restart 7, or may have missed of it, is read at once
/// unless the last list tells of it as it is.
#[test]
fn a_restart_the_last_list_does_not_tell_of_is_read_at_once() {
    let far = Duration::from_secs(600);
    let (listed, other, unnumbered) = ([Some(7)], [Some(6)], [None]);
    let cases: [(Ask, &[Option<u64>], bool); 7] = [
        (Ask::Restarting(7), &[], true),
        (Ask::Restarting(7), &other, true),
        (Ask::Restarting(7), &unnumbered, true),
        (Ask::Restarting(7), &listed, false),
        (Ask::Missed, &[], false),
        (Ask::Missed, &listed, true),
        (Ask::Missed, &unnumbered, true),
    ];
    for (ask, restarts, at_once) in cases {
        let (asks, asked) = mpsc::channel();
        let start = Instant::now();
        asks.send(ask).unwrap();
        // So that the wait ends if the read is not due.
        asks.send(Ask::Runs).unwrap();
        let mut due = start + 2 * far;
        let woken = wait(&asked, &mut due, start + far, restarts);
        let expected = if at_once { Woken::Read } else { Woken::Runs };
        assert_eq!(woken, expected, "{restarts:?}");
        assert_eq!(due == start + far, !at_once, "{restarts:?}");
    }
}

/// What a service with a push stream was asked for, in order.
enum Asked {
    Stream(std::os::unix::net::UnixStream),
    /// Whether the answer is held, see [`Served::hold`].
    Agents(bool),
    Runs,
}

/// What a test has the service of [`streaming`] do.
#[derive(Default)]
struct Served {
    /// The next read of the agents takes it, and is not answered until the test
    /// lets go of the other end.
    hold: Mutex<Option<mpsc::Receiver<()>>>,
    /// The runs it lists. Without them that read fails.
    runs: Mutex<Option<Vec<serde_json::Value>>>,
}

/// A service whose agent `worker` has access revision 3, which hands over its push
/// stream and tells of each list read.
fn streaming(seen: mpsc::Sender<Asked>) -> (tempfile::TempDir, Profile, Arc<Served>) {
    let served = Arc::new(Served::default());
    let answers = Arc::clone(&served);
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
                    let hold = lock(&answers.hold).take();
                    let _ = seen.send(Asked::Agents(hold.is_some()));
                    if let Some(hold) = hold {
                        let _ = hold.recv();
                    }
                    let worker = json!({
                        "name": "worker", "state": "busy", "superior": null, "access_revision": 3
                    });
                    (200, json!({ "items": [worker] }).to_string())
                }
                "/api/runs" => {
                    let _ = seen.send(Asked::Runs);
                    match &*lock(&answers.runs) {
                        Some(runs) => (200, json!({ "items": runs }).to_string()),
                        None => (500, "{}".into()),
                    }
                }
                "/api/swarms" => (200, r#"{"items":[]}"#.into()),
                "/api/status/services" => (200, r#"{"machines":[]}"#.into()),
                _ => (404, "{}".into()),
            };
            let _ = unix_http::write_response(&mut stream, status, &body);
        }
    });
    (directory, profile, served)
}

/// The push stream that the service was asked for, whatever else was before it.
fn opened(asked: &mpsc::Receiver<Asked>) -> std::os::unix::net::UnixStream {
    loop {
        if let Asked::Stream(opened) = asked.recv_timeout(Duration::from_secs(10)).unwrap() {
            return opened;
        }
    }
}

fn push(mut stream: &std::os::unix::net::UnixStream, kind: &str, data: serde_json::Value) {
    use std::io::Write;
    write!(stream, "event: {kind}\ndata: {data}\n\n").unwrap();
}

/// The next update that is shown for which `holds` is true.
fn shown(
    source: &BoundRosterSource,
    woken: &mpsc::Receiver<()>,
    holds: impl Fn(&BoundRosterUpdate) -> bool,
) -> BoundRosterUpdate {
    loop {
        if let Some(update) = source.take_update().filter(&holds) {
            return update;
        }
        woken.recv_timeout(Duration::from_secs(10)).unwrap();
    }
}

/// What each frame asks of the polling worker.
#[test]
fn a_frame_asks_for_a_read_only_when_it_does_not_tell_the_whole() {
    let (seen, asked) = mpsc::channel();
    let (_directory, profile, _) = streaming(seen);
    let connection = profile.connect().unwrap();
    let (snapshot, views) = connection.roster_with_views().unwrap();
    let access = &views.access.as_ref().unwrap().agents[0];
    assert_eq!(
        (access.name.as_str(), access.access.revision),
        ("worker", 3)
    );
    let state = Arc::new(Mutex::new(Shown {
        update: BoundRosterUpdate {
            identity: connection.identity().clone(),
            snapshot,
            listing: Some(Listing {
                seq: 1,
                views: Ok(Arc::new(views)),
            }),
            error: None,
            away: None,
            runs: Runs::default(),
            tmux_mismatch: None,
            core_run: connection.core_run(),
        },
        pending: false,
        applied: None,
        told: Vec::new(),
    }));
    let (asks, came) = mpsc::channel();
    let wake: Arc<Mutex<Box<dyn Fn() + Send>>> = Arc::new(Mutex::new(Box::new(|| {})));
    let open = Arc::new(AtomicBool::new(false));
    let (cancel, worker) = watch(connection, asks, Arc::clone(&state), wake, open).unwrap();
    let stream = opened(&asked);
    let next = || came.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(next(), Ask::Missed), "the stream opened");

    let step = |status: &str| json!({"id": 7, "status": status});
    push(&stream, "run.changed", json!({"run": run(1, "finished")}));
    assert!(matches!(next(), Ask::Runs));
    assert_eq!(lock(&state).told.len(), 1);
    push(&stream, "agent.restart", step("pending"));
    assert!(matches!(next(), Ask::Restarting(7)));
    push(&stream, "agent.restart", step("failed"));
    assert!(matches!(next(), Ask::Read), "the restart has ended");
    // The list has this revision: what a launch makes of the record changed.
    for kind in ["agent.place", "agent.access", "agent.access"] {
        push(&stream, kind, json!({"agent": "worker", "revision": 3}));
        assert!(matches!(next(), Ask::ReadSoon), "{kind}");
    }
    push(&stream, "resync", json!({}));
    assert!(matches!(next(), Ask::Missed), "events were missed");
    drop(stream);
    assert!(matches!(next(), Ask::Missed), "the stream ended");
    cancel.stop();
    worker.thread().unpark();
    worker.join().unwrap();
}

/// A run the stream told of while a pass was under way is older than the list that
/// the pass then reads, and one that ended is taken in although the source stops.
#[test]
fn runs_told_during_a_pass_give_way_to_its_list_and_are_not_lost_at_a_stop() {
    let (seen, asked) = mpsc::channel();
    let (_directory, profile, served) = streaming(seen);
    let (wake, woken) = mpsc::channel();
    let source = BoundRosterSource::start(profile.connect().unwrap(), move || {
        let _ = wake.send(());
    })
    .unwrap();
    let stream = opened(&asked);
    shown(&source, &woken, |update| {
        update.snapshot.details.contains_key("worker")
    });
    // The run `told` comes while the agents are read. The stream's worker takes
    // one frame after the other, so it has the run once the browser shows.
    let during_a_pass = |told: serde_json::Value, browser: &str| {
        let (held, hold) = mpsc::channel::<()>();
        *lock(&served.hold) = Some(hold);
        source.read_now();
        // Passes before the held one may still be told of.
        let long = Duration::from_secs(10);
        while !matches!(asked.recv_timeout(long).unwrap(), Asked::Agents(true)) {}
        push(&stream, "run.changed", json!({ "run": told }));
        let opened = json!({"agent": "worker", "session": browser, "open": true});
        push(&stream, "agent.browser.changed", opened);
        shown(&source, &woken, |update| {
            let details = &update.snapshot.details["worker"];
            (details.browser.as_ref()).is_some_and(|open| open.session == browser)
        });
        held
    };

    *lock(&served.runs) = Some(vec![run(1, "running")]);
    let held = during_a_pass(run(1, "queued"), "first");
    drop(held);
    let list = asked.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(matches!(list, Asked::Runs));
    // All that was told before this one is taken in with it.
    push(&stream, "run.changed", json!({"run": run(2, "finished")}));
    let update = shown(&source, &woken, |update| update.runs.finished().len() == 1);
    assert_eq!(update.runs.active()[0].state, "running");

    // As dropping it does: the pass reads no list, and the worker ends after it.
    let held = during_a_pass(run(3, "finished"), "second");
    source.polling.store(false, Ordering::Relaxed);
    source.asks.send(Ask::Stop).unwrap();
    drop(held);
    shown(&source, &woken, |update| update.runs.finished().len() == 2);
    drop(source);
}

/// A source that goes begins no read, whatever still asks for one: its stream does
/// as it ends. What the stream told of is taken in all the same.
#[test]
fn a_source_that_goes_begins_no_read() {
    let (seen, asked) = mpsc::channel();
    let (_directory, profile, _) = streaming(seen);
    let (wake, woken) = mpsc::channel();
    let source = BoundRosterSource::start(profile.connect().unwrap(), move || {
        let _ = wake.send(());
    })
    .unwrap();
    let stream = opened(&asked);
    shown(&source, &woken, |update| {
        update.snapshot.details.contains_key("worker")
    });
    let tell = |id: u8| {
        push(&stream, "run.changed", json!({"run": run(id, "finished")}));
        shown(&source, &woken, |update| {
            update.runs.finished().len() == usize::from(id)
        });
    };
    // As dropping it does. With the first run taken in, a read that was under way
    // has ended.
    source.polling.store(false, Ordering::Relaxed);
    tell(1);
    while asked.try_recv().is_ok() {}
    source.read_now();
    tell(2);
    drop(source);
    assert!(asked.try_iter().next().is_none());
}

/// A run the stream told of is as old as its frame, however long the worker left it
/// waiting. One that waited too long is never shown as one that goes on now.
#[test]
fn a_run_that_waited_too_long_is_not_shown_as_current() {
    let (seen, asked) = mpsc::channel();
    let (_directory, profile, _) = streaming(seen);
    let (wake, woken) = mpsc::channel();
    let source = BoundRosterSource::start(profile.connect().unwrap(), move || {
        let _ = wake.send(());
    })
    .unwrap();
    let stream = opened(&asked);
    // As dropping the source does: no further pass begins. With the first run taken
    // in, one under way takes in no more, so only the wait after it can tell the age.
    source.polling.store(false, Ordering::Relaxed);
    push(&stream, "run.changed", json!({"run": run(2, "finished")}));
    shown(&source, &woken, |update| update.runs.finished().len() == 1);
    let long_ago = Instant::now() - Duration::from_secs(30);
    let told = serde_json::from_value(run(1, "running")).unwrap();
    lock(&source.state).told.push((told, long_ago));
    source.asks.send(Ask::Runs).unwrap();
    let update = shown(&source, &woken, |update| !update.runs.active().is_empty());
    assert!(update.runs.stale);
}

/// A save that failed is tried again after the next read of the roster, not at each
/// wake before it, and a run that ended meanwhile is saved at once.
#[test]
fn a_failed_save_waits_for_the_next_read() {
    let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    let mut history = History {
        known: Vec::new(),
        kept: Vec::new(),
        failed: None,
    };
    let keep = |history: &mut History, kept: &[&str], saves: bool| {
        let mut tried = false;
        history.keep(ids(kept), |_, _| {
            tried = true;
            if saves {
                Ok(())
            } else {
                Err(io::ErrorKind::WouldBlock.into())
            }
        });
        tried
    };
    assert!(keep(&mut history, &["a"], false));
    assert!(!keep(&mut history, &["a"], true), "before the next read");
    assert!(keep(&mut history, &["b", "a"], false), "another run ended");
    // As the worker does with each read.
    history.failed = None;
    assert!(keep(&mut history, &["b", "a"], true));
    assert!(!keep(&mut history, &["b", "a"], true), "it is saved");
}
