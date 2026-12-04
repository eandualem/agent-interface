//! Bound action clients keep reads and mutations on their original profile.

use agent_interface_roster::{
    conversations::{self, Client, Kind, Message, Page},
    feedback,
    profiles::{Connection, Error, Profile},
    views::{ReportContent, ReportItem},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::unix::{fs::PermissionsExt, net::UnixListener},
    sync::mpsc,
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

struct Step {
    path: &'static str,
    prefix: bool,
    request: Option<Value>,
    reply: Option<(u16, Value)>,
    delay: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
    /// The client stops waiting for this delayed reply, which may then find
    /// the connection closed.
    abandoned: bool,
    replace: bool,
    /// The `X-Backbone-Request-ID` the request must carry.
    request_id: Option<&'static str>,
    /// A file the request must post: its `Content-Type` and bytes.
    upload: Option<(&'static str, &'static [u8])>,
}

impl Step {
    fn get(path: &'static str, reply: Value) -> Self {
        Self {
            path,
            prefix: false,
            request: None,
            reply: Some((200, reply)),
            delay: None,
            abandoned: false,
            replace: false,
            request_id: None,
            upload: None,
        }
    }
    fn post(path: &'static str, request: Value, reply: Value) -> Self {
        Self {
            request: Some(request),
            ..Self::get(path, reply)
        }
    }
}

fn provider(label: &str, steps: Vec<Step>) -> (tempfile::TempDir, Connection, JoinHandle<()>) {
    let (directory, connection, server, _probe) = provider_with_probe(label, steps);
    (directory, connection, server)
}

/// Also returns a handle on the provider's socket, to check after the steps
/// that nothing else connected.
fn provider_with_probe(
    label: &str,
    steps: Vec<Step>,
) -> (tempfile::TempDir, Connection, JoinHandle<()>, UnixListener) {
    let directory = tempfile::tempdir().unwrap();
    fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let path = directory.path().join("api.sock");
    let mut listener = UnixListener::bind(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let probe = listener.try_clone().unwrap();
    let identity = json!({"protocol_version":2,"profile_id":format!("profile-{label}"),
        "instance_id":format!("instance-{label}"),"machine":{"id":format!("machine-{label}")}});
    let profile = Profile::parse(
        &serde_json::to_vec(&json!({"state":"serving",
        "protocol_version":2,"profile_id":identity["profile_id"],"display_name":label,
        "instance_id":identity["instance_id"],"machine":identity["machine"],"socket":path,
        "tmux_socket":directory.path().join("tmux.sock"),
        "credential_reference":{"type":"socket"}}))
        .unwrap(),
    )
    .unwrap();
    let label = label.to_owned();
    let server = thread::spawn(move || {
        let version = agent_interface_roster::profiles::MINIMUM_BACKBONE.to_string();
        let mut steps = [
            Step::get("/health", json!({"version": version})),
            Step::get("/api/profile", identity),
        ]
        .into_iter()
        .chain(steps)
        .peekable();
        while let Some(step) = steps.next() {
            listener.set_nonblocking(true).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "no request for {}", step.path);
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("{error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut bytes = Vec::new();
            while !bytes.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                bytes.push(byte[0]);
                assert!(bytes.len() < 8192);
            }
            let headers = String::from_utf8(bytes).unwrap().to_ascii_lowercase();
            let method = if step.request.is_some() || step.upload.is_some() {
                "post"
            } else {
                "get"
            };
            if step.prefix {
                assert!(
                    headers.starts_with(&format!("{method} {}", step.path)),
                    "{headers}"
                );
                assert!(headers.lines().next().unwrap().ends_with(" http/1.1"));
            } else {
                assert!(
                    headers.starts_with(&format!("{method} {} http/1.1\r\n", step.path)),
                    "{headers}"
                );
            }
            // `/health` names no profile.
            assert_eq!(
                headers.contains(&format!("x-backbone-profile-id: profile-{label}\r\n")),
                step.path != "/health",
                "{headers}"
            );
            if let Some(id) = step.request_id {
                assert!(
                    headers.contains(&format!("\r\nx-backbone-request-id: {id}\r\n")),
                    "{headers}"
                );
            }
            if let Some((content_type, expected)) = step.upload {
                assert!(
                    headers.contains(&format!("\r\ncontent-type: {content_type}\r\n")),
                    "{headers}"
                );
                let mut body = vec![0; expected.len()];
                stream.read_exact(&mut body).unwrap();
                assert_eq!(body, expected);
            }
            if let Some(expected) = step.request {
                let length = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .unwrap()
                    .trim()
                    .parse::<usize>()
                    .unwrap();
                assert!(length < 8192);
                let mut body = vec![0; length];
                stream.read_exact(&mut body).unwrap();
                assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
            }
            if let Some((arrived, release)) = step.delay {
                arrived.send(()).unwrap();
                release.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            // Publish the replacement before the client receives the preceding reply.
            if steps.peek().is_some_and(|next| next.replace) {
                drop(listener);
                fs::remove_file(&path).unwrap();
                listener = UnixListener::bind(&path).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            }
            if let Some((status, body)) = step.reply {
                let body = body.to_string();
                let written = write!(
                    stream,
                    "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                // An abandoned reply's client may have closed.
                if let Err(error) = written {
                    assert!(
                        step.abandoned
                            && matches!(
                                error.kind(),
                                std::io::ErrorKind::BrokenPipe
                                    | std::io::ErrorKind::ConnectionReset
                            ),
                        "{error}"
                    );
                }
            }
        }
    });
    let connection = profile.connect().unwrap();
    (directory, connection, server, probe)
}

fn entry(label: &str) -> Value {
    json!({"id":7,"kind":"message","text":format!("sentinel-{label}"),"created_at":"2026-11-02T10:00:00Z","author":{"type":"owner"}})
}
fn page(label: &str) -> Value {
    json!({"kind":"report","artifact_id":"7","responsible":{"agent_id":"worker-id","name":"worker","status":"active"},
        "total":1,"unread":1,"entries":[entry(label)],"older":"older"})
}
fn accepted(label: &str) -> Value {
    json!({"result":"accepted","entry":entry(label)})
}

#[test]
fn conversations_keep_delayed_sends_retries_pagination_and_markers_on_original_binding() {
    let message = Message {
        request_id: "019a8f3e7c2b7d4e9a1f2b3c4d5e6f71".into(),
        text: "Draft".into(),
        recipient: Some("worker-id".into()),
        anchor: None,
        attachments: Vec::new(),
    };
    let body = serde_json::to_value(&message).unwrap();
    // The request ID travels in its header, never in the body.
    assert_eq!(body.get("request_id"), None);
    let sent = |reply: Value| Step {
        request_id: Some("019a8f3e7c2b7d4e9a1f2b3c4d5e6f71"),
        ..Step::post("/api/conversations/report/7/messages", body.clone(), reply)
    };
    let (arrived, reading) = mpsc::channel();
    let (release, delayed) = mpsc::channel();
    let (_dir_a, a, server_a) = provider(
        "a",
        vec![
            Step::get("/api/conversations/report/7?limit=50", page("a")),
            Step {
                reply: None,
                delay: Some((arrived, delayed)),
                ..sent(json!({}))
            },
            sent(accepted("a")),
            Step::post(
                "/api/conversations/report/7/read",
                json!({"read_through":7}),
                json!({"read_through":7,"total":1,"unread":0}),
            ),
            Step {
                request_id: Some("019a8f3e7c2b7d4e9a1f2b3c4d5e6f72"),
                ..Step::post(
                    "/api/conversations/report/7/messages/7/redeliver",
                    json!({}),
                    json!({"result":"already_pending"}),
                )
            },
            Step {
                reply: Some((
                    409,
                    json!({"detail":{"code":"request_conflict","message":"Used for another request."}}),
                )),
                ..sent(json!({}))
            },
            Step::get(
                "/api/conversations/report/7?limit=50&before=older",
                page("a"),
            ),
            Step {
                reply: Some((409, json!({"detail":{"code":"binding_mismatch"}}))),
                replace: true,
                ..sent(json!({}))
            },
        ],
    );
    let (_dir_b, b, server_b) = provider(
        "b",
        vec![
            Step::get("/api/conversations/report/7?limit=50", page("b")),
            sent(accepted("b")),
            Step::get(
                "/api/conversations/report/7?limit=50&before=older",
                page("b"),
            ),
        ],
    );
    assert!(matches!(
        Client::new(a.clone(), b.identity(), Kind::Report, "7".into()),
        Err(conversations::Error::Connection(Error::BindingMismatch))
    ));
    let client_a = Client::new(a.clone(), a.identity(), Kind::Report, "7".into()).unwrap();
    let client_b = Client::new(b.clone(), b.identity(), Kind::Report, "7".into()).unwrap();
    let first = client_a.show(&Page::Newest).unwrap();
    assert!(format!("{:?}", first.entries).contains("sentinel-a"));
    let pending = client_a.clone();
    let draft = message.clone();
    let sender = thread::spawn(move || pending.send(&draft));
    reading.recv_timeout(Duration::from_secs(5)).unwrap();
    let second = client_b.show(&Page::Newest).unwrap();
    assert!(format!("{:?}", second.entries).contains("sentinel-b"));
    assert!(matches!(
        client_b.send(&message),
        conversations::Outcome::Accepted(_)
    ));
    release.send(()).unwrap();
    assert_eq!(sender.join().unwrap(), conversations::Outcome::Unknown);
    assert!(matches!(
        client_a.send(&message),
        conversations::Outcome::Accepted(_)
    ));
    assert_eq!(client_a.read(7).unwrap().read_through, 7);
    assert_eq!(
        client_a.redeliver(7, "019a8f3e7c2b7d4e9a1f2b3c4d5e6f72"),
        conversations::Outcome::AlreadyPending
    );
    assert_eq!(client_a.send(&message), conversations::Outcome::Conflict);
    assert!(
        format!(
            "{:?}",
            client_a
                .show(&Page::Before(first.older.unwrap()))
                .unwrap()
                .entries
        )
        .contains("sentinel-a")
    );
    assert!(
        matches!(client_a.send(&message),conversations::Outcome::Refused{error,..} if error=="binding_refused")
    );
    assert!(
        format!(
            "{:?}",
            client_b
                .show(&Page::Before(second.older.unwrap()))
                .unwrap()
                .entries
        )
        .contains("sentinel-b")
    );
    assert_eq!(client_a.identity(), a.identity());
    assert_eq!(client_b.identity(), b.identity());
    server_a.join().unwrap();
    server_b.join().unwrap();
}

#[test]
fn feedback_reads_an_author_record_up_to_the_limit_and_refuses_one_past_it() {
    // The author lookup's limit for an answer.
    let limit = 4 * 1024 * 1024;
    // A valid author record padded to exactly `size` bytes.
    let author = |size: usize| {
        let record = |padding: String| json!({"id":7,"author_id":"b".repeat(32),"agent_name":"current-worker","padding":padding});
        let padded = record("a".repeat(size - record(String::new()).to_string().len()));
        assert_eq!(padded.to_string().len(), size);
        padded
    };
    let body = json!({"target_session":"current-worker","from_entity":"agent-interface-app",
        "message":"Feedback on response #7 (source=/api/responses/7).\n\nFeedback","priority":false});
    // At the limit the record is read and the feedback is sent.
    let (_dir_a, a, server_a) = provider(
        "a",
        vec![
            Step::get("/api/responses/7", author(limit)),
            Step::post(
                "/api/messages",
                body,
                json!({"ok":true,"queued":false,"outcome":"delivered","detail":"sentinel-a"}),
            ),
        ],
    );
    let client_a = feedback::Client::new(a.clone(), a.identity(), item()).unwrap();
    assert_eq!(
        client_a.send("Feedback"),
        feedback::Outcome::Accepted("sentinel-a".into())
    );
    server_a.join().unwrap();
    // One byte over, it is refused, and no request follows the author read.
    let (_dir_b, b, server_b, probe) =
        provider_with_probe("b", vec![Step::get("/api/responses/7", author(limit + 1))]);
    let client_b = feedback::Client::new(b.clone(), b.identity(), item()).unwrap();
    assert_eq!(
        client_b.send("Feedback"),
        feedback::Outcome::Refused(
            "Could not verify the author. Your feedback has not been sent.".into()
        )
    );
    server_b.join().unwrap();
    probe.set_nonblocking(true).unwrap();
    assert_eq!(
        probe.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

fn item() -> ReportItem {
    ReportItem {
        id: 7,
        author: "worker".into(),
        author_id: Some("b".repeat(32)),
        registered: true,
        created_at: "2026-11-02T10:00:00Z".into(),
        conversation_id: Some("7".into()),
        content: ReportContent::Response {
            question: "Question".into(),
            answer: "Answer".into(),
            action: "Action".into(),
            superseded_by: None,
        },
    }
}

#[test]
fn feedback_pins_author_verification_and_submission_and_preserves_unknown_delivery() {
    // The record shows "worker"; the author is registered as "current-worker"
    // now, and feedback goes to the current name.
    let author = json!({"id":7,"author_id":"b".repeat(32),"agent_name":"current-worker"});
    let body = json!({"target_session":"current-worker","from_entity":"agent-interface-app",
        "message":"Feedback on response #7 (source=/api/responses/7).\n\nFeedback","priority":false});
    let (_dir_a, a, server_a) = provider(
        "a",
        vec![
            Step::get("/api/responses/7", author.clone()),
            Step {
                reply: None,
                ..Step::post("/api/messages", body.clone(), json!({}))
            },
            Step::get(
                "/api/responses/7",
                json!({"id":7,"author_id":"c".repeat(32),"agent_name":"worker"}),
            ),
            Step::get("/api/responses/7", author.clone()),
            Step {
                reply: Some((409, json!({"detail":{"code":"binding_required"}}))),
                replace: true,
                ..Step::post("/api/messages", body.clone(), json!({}))
            },
        ],
    );
    let (_dir_b, b, server_b) = provider(
        "b",
        vec![
            Step::get("/api/responses/7", author),
            Step::post(
                "/api/messages",
                body,
                json!({"ok":true,"queued":false,"outcome":"delivered","detail":"sentinel-b"}),
            ),
        ],
    );
    assert!(matches!(
        feedback::Client::new(a.clone(), b.identity(), item()),
        Err(Error::BindingMismatch)
    ));
    let client_a = feedback::Client::new(a.clone(), a.identity(), item()).unwrap();
    let client_b = feedback::Client::new(b.clone(), b.identity(), item()).unwrap();
    assert!(matches!(
        client_a.send("Feedback"),
        feedback::Outcome::Unknown(_)
    ));
    assert!(
        matches!(client_a.send("Feedback"),feedback::Outcome::Refused(reason) if reason.contains("author changed"))
    );
    assert!(
        matches!(client_a.send("Feedback"),feedback::Outcome::Refused(reason) if reason.contains("binding was refused"))
    );
    assert_eq!(
        client_b.send("Feedback"),
        feedback::Outcome::Accepted("sentinel-b".into())
    );
    assert_eq!(client_a.identity(), a.identity());
    assert_eq!(client_b.identity(), b.identity());
    server_a.join().unwrap();
    server_b.join().unwrap();
}

fn plan_page(label: &str, next: Option<&str>) -> Value {
    json!({"items":[{"author_id":"11111111111111111111111111111111","agent_name":label,"record":null}],"next_after_author_id":next})
}

#[test]
fn plans_keep_delayed_pages_on_the_original_binding() {
    use agent_interface_roster::plans;
    let (arrived, reading) = mpsc::channel();
    let (release, delayed) = mpsc::channel();
    let (_dir_a, a, server_a) = provider(
        "a",
        vec![
            Step {
                delay: Some((arrived, delayed)),
                ..Step::get(
                    "/api/current-plans?limit=50",
                    plan_page("a", Some("11111111111111111111111111111111")),
                )
            },
            Step::get(
                "/api/current-plans?limit=50&after_author_id=11111111111111111111111111111111",
                plan_page("a", None),
            ),
            Step::get(
                "/api/current-plans?limit=50",
                plan_page("a", Some("11111111111111111111111111111111")),
            ),
            Step {
                reply: Some((409, json!({"detail":{"code":"binding_mismatch"}}))),
                replace: true,
                ..Step::get(
                    "/api/current-plans?limit=50&after_author_id=11111111111111111111111111111111",
                    json!({}),
                )
            },
        ],
    );
    let (_dir_b, b, server_b) = provider(
        "b",
        vec![Step::get(
            "/api/current-plans?limit=50",
            plan_page("b", None),
        )],
    );
    let a = plans::Client::new(a);
    let b = plans::Client::new(b);
    assert_ne!(a.identity(), b.identity());
    let worker = thread::spawn({
        let a = a.clone();
        move || a.list_all()
    });
    reading.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(b.list_all().unwrap().items[0].agent_name, "b");
    release.send(()).unwrap();
    let pages = worker.join().unwrap().unwrap();
    assert_eq!(pages.items.len(), 2);
    assert!(pages.items.iter().all(|entry| entry.agent_name == "a"));
    assert_eq!(
        a.list_all(),
        Err(plans::Error::Connection(Error::BindingMismatch))
    );
    assert_eq!(a.list(Some("bad cursor")), Err(plans::Error::Unreadable));
    server_a.join().unwrap();
    server_b.join().unwrap();
}

fn interaction_fixture(name: &str) -> Value {
    let bytes: &[u8] = match name {
        "summary" => include_bytes!("fixtures/interactions/summary.json"),
        "history" => include_bytes!("fixtures/interactions/history.json"),
        "detail" => include_bytes!("fixtures/interactions/detail.json"),
        "states" => include_bytes!("fixtures/interactions/state-spans.json"),
        _ => unreachable!(),
    };
    serde_json::from_slice(bytes).unwrap()
}

#[test]
fn interactions_retain_snapshots_for_delayed_history_and_detail_pages() {
    use agent_interface_roster::interactions;
    let summary_path = "/api/interactions/summary?since=start&until=end";
    let history_path = "/api/interactions?since=start&until=end&agent_id=worker&direction=both&limit=200&snapshot=fixture-not-a-live-cursor";
    let state_path =
        "/api/interactions/state-spans?since=start&until=end&limit=500&agent_id=worker";
    let detail_path = "/api/interactions/11111111111111111111111111111111";
    let (arrived, reading) = mpsc::channel();
    let (release, delayed) = mpsc::channel();
    let mut history_a = interaction_fixture("history");
    history_a["items"][0]["body"]["text"] = json!("sentinel-a");
    let mut detail_a = interaction_fixture("detail");
    detail_a["body"]["text"] = json!("sentinel-a");
    detail_a["attempts"]["next_cursor"] = json!("more");
    detail_a["lifecycle"]["next_cursor"] = json!("more");
    let (_dir_a, a, server_a) = provider(
        "a",
        vec![
            Step {
                delay: Some((arrived, delayed)),
                ..Step::get(summary_path, interaction_fixture("summary"))
            },
            Step::get(history_path, history_a),
            Step::get(state_path, interaction_fixture("states")),
            Step::get(detail_path, detail_a),
            Step::get(
                "/api/interactions/11111111111111111111111111111111/attempts?limit=200&cursor=more",
                json!({"items":[],"next_cursor":null}),
            ),
            Step::get(
                "/api/interactions/11111111111111111111111111111111/events?limit=200&cursor=more",
                json!({"items":[],"next_cursor":null}),
            ),
            Step {
                reply: Some((409, json!({"detail":{"code":"binding_mismatch"}}))),
                replace: true,
                ..Step::get(detail_path, json!({}))
            },
        ],
    );
    let (_dir_b, b, server_b) = provider(
        "b",
        vec![
            Step::get(summary_path, interaction_fixture("summary")),
            Step::get(history_path, interaction_fixture("history")),
            Step::get(state_path, interaction_fixture("states")),
            Step::get(detail_path, interaction_fixture("detail")),
        ],
    );
    let a = interactions::Client::new(a);
    let b = interactions::Client::new(b);
    let origin = a.identity().clone();
    let worker = thread::spawn(move || a.read("start", "end", Some("worker")));
    reading.recv_timeout(Duration::from_secs(5)).unwrap();
    let b = b.read("start", "end", Some("worker")).unwrap();
    assert_ne!(b.identity(), &origin);
    assert_ne!(
        b.detail("11111111111111111111111111111111")
            .unwrap()
            .body
            .text
            .as_deref(),
        Some("sentinel-a")
    );
    release.send(()).unwrap();
    let a = worker.join().unwrap().unwrap();
    assert_eq!(a.identity(), &origin);
    assert_eq!(
        a.history.as_ref().unwrap().items[0].body.text.as_deref(),
        Some("sentinel-a")
    );
    assert_eq!(
        a.detail("11111111111111111111111111111111")
            .unwrap()
            .body
            .text
            .as_deref(),
        Some("sentinel-a")
    );
    assert_eq!(
        a.detail("11111111111111111111111111111111"),
        Err(interactions::Error::Connection(Error::BindingMismatch))
    );
    assert!(!format!("{a:?}").contains("fixture-a"));
    server_a.join().unwrap();
    server_b.join().unwrap();
}

#[test]
fn interaction_state_binding_refusal_invalidates_the_whole_snapshot() {
    use agent_interface_roster::interactions;
    let summary_path = "/api/interactions/summary?since=start&until=end";
    let state_path = "/api/interactions/state-spans?since=start&until=end&limit=500";
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Step::get(summary_path, interaction_fixture("summary")),
            Step {
                reply: Some((404, json!({}))),
                ..Step::get(state_path, json!({}))
            },
            Step::get(summary_path, interaction_fixture("summary")),
            Step {
                reply: Some((409, json!({"detail":{"code":"binding_required"}}))),
                replace: true,
                ..Step::get(state_path, json!({}))
            },
        ],
    );
    let client = interactions::Client::new(connection);
    assert_eq!(
        client.read("start", "end", None).unwrap().state_error,
        Some(interactions::Error::Unavailable)
    );
    assert_eq!(
        client.read("start", "end", None).unwrap_err(),
        interactions::Error::Connection(Error::BindingRequired)
    );
    server.join().unwrap();
}

#[test]
fn a_detail_read_of_a_record_no_longer_retained_is_missing() {
    use agent_interface_roster::interactions;
    let id = "11111111111111111111111111111111";
    let (_dir, connection, server) = provider(
        "a",
        vec![Step {
            reply: Some((404, json!({}))),
            ..Step::get(
                "/api/interactions/11111111111111111111111111111111",
                json!({}),
            )
        }],
    );
    assert_eq!(
        interactions::Client::new(connection).detail(id),
        Err(interactions::Error::Missing)
    );
    server.join().unwrap();
}
#[path = "bound_actions/general_views.rs"]
mod general_views;

#[test]
fn images_go_up_with_their_type_and_come_back_on_the_original_binding() {
    let base = "/api/conversations/document/d7/attachments";
    let (_directory, connection, server) = provider(
        "images",
        vec![
            Step {
                upload: Some(("image/png", b"\x89PNG fixture")),
                reply: Some((
                    201,
                    json!({"attachment_id":"019a7c3e5b2a7d419c3e2f1b6a8d4e11",
                        "media_type":"image/png","bytes":13,"sha256":"9f2c"}),
                )),
                ..Step::get(base, Value::Null)
            },
            Step::get(
                "/api/conversations/document/d7/attachments/019a7c3e5b2a7d419c3e2f1b6a8d4e11",
                json!("image bytes"),
            ),
        ],
    );
    let identity = connection.identity().clone();
    let client = Client::new(connection, &identity, Kind::Document, "d7".into()).unwrap();
    assert_eq!(
        client.upload("image/png", b"\x89PNG fixture".to_vec()),
        conversations::Upload::Kept("019a7c3e5b2a7d419c3e2f1b6a8d4e11".into())
    );
    assert_eq!(
        client.image("019a7c3e5b2a7d419c3e2f1b6a8d4e11").unwrap(),
        b"\"image bytes\"".to_vec()
    );
    // Refused before anything is sent.
    assert!(matches!(
        client.upload("image/tiff", vec![1]),
        conversations::Upload::Refused(_)
    ));
    server.join().unwrap();
}
