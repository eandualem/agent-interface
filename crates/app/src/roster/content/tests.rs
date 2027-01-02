use super::*;
use agent_interface_roster::{profiles, views::ReportQuery};
use agent_interface_test_support::unix_http;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{io::Read, sync::mpsc, time::Instant};

pub(crate) struct Reply {
    pub(crate) path: String,
    pub(crate) prefix: bool,
    pub(crate) status: u16,
    pub(crate) body: Value,
    pub(crate) raw: Option<Vec<u8>>,
    pub(crate) delay: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
    /// The client stops waiting for this delayed reply, which may then find
    /// the connection closed.
    pub(crate) abandoned: bool,
    pub(crate) replace: bool,
    pub(crate) post: bool,
    pub(crate) capture: Option<mpsc::Sender<(String, Vec<u8>)>>,
    pub(crate) drop_reply: bool,
    /// Answer nothing: report the request, then wait for the client to close.
    pub(crate) hang: Option<mpsc::Sender<()>>,
}

impl Reply {
    pub(crate) fn ok(path: &str, body: Value) -> Self {
        Self {
            path: path.into(),
            prefix: false,
            status: 200,
            body,
            raw: None,
            delay: None,
            abandoned: false,
            replace: false,
            post: false,
            capture: None,
            drop_reply: false,
            hang: None,
        }
    }

    pub(crate) fn post(path: &str, status: u16, body: Value) -> Self {
        Self {
            status,
            post: true,
            ..Self::ok(path, body)
        }
    }

    fn refusal(path: &str, code: &str) -> Self {
        Self {
            status: 409,
            replace: true,
            ..Self::ok(path, json!({"detail":{"code":code}}))
        }
    }
}

// Scripted disposable providers assert every path and the profile header.
pub(crate) fn provider(
    label: &str,
    replies: Vec<Reply>,
) -> (tempfile::TempDir, Connection, JoinHandle<()>) {
    provider_with_tmux(label, replies, None)
}

pub(crate) fn provider_joined(label: &str) -> (tempfile::TempDir, Connection) {
    let (directory, connection, server) = provider(label, vec![]);
    server.join().unwrap();
    (directory, connection)
}

pub(crate) fn provider_with_tmux(
    label: &str,
    replies: Vec<Reply>,
    tmux: Option<std::path::PathBuf>,
) -> (tempfile::TempDir, Connection, JoinHandle<()>) {
    let directory = tempfile::tempdir().unwrap();
    let (socket, mut listener) = unix_http::bind_private(directory.path(), "api.sock").unwrap();
    let identity = json!({
        "protocol_version":2, "profile_id":format!("profile-{label}"),
        "instance_id":format!("instance-{label}"), "machine":{"id":format!("machine-{label}")}
    });
    let profile = profiles::Profile::parse(&serde_json::to_vec(&json!({
        "state":"serving","protocol_version":2,"profile_id":identity["profile_id"],
        "display_name":label,"instance_id":identity["instance_id"],"machine":identity["machine"],
        "socket":socket,"tmux_socket":tmux.unwrap_or_else(|| directory.path().join("tmux.sock")),
        "credential_reference":{"type":"socket"}
    })).unwrap()).unwrap();
    let label = label.to_owned();
    let server = thread::spawn(move || {
        let mut replies = std::iter::once(Reply::ok("/api/profile", identity))
            .chain(replies)
            .peekable();
        while let Some(reply) = replies.next() {
            let deadline = Instant::now() + Duration::from_secs(10);
            // The roster's push stream, which these providers don't have, is
            // refused, and the version check answered, without taking a
            // scripted reply.
            let (mut stream, headers, request) = loop {
                let mut stream = unix_http::accept_until(&listener, deadline, &reply.path).unwrap();
                let headers = unix_http::read_headers(&mut stream).unwrap();
                let request = headers.to_ascii_lowercase();
                if request.starts_with("get /api/stream") {
                    unix_http::write_response(&mut stream, 404, "").unwrap();
                    continue;
                }
                if request.starts_with("get /health ") {
                    let body = json!({"version": profiles::MINIMUM_CORE.to_string()});
                    unix_http::write_response(&mut stream, 200, &body.to_string()).unwrap();
                    continue;
                }
                break (stream, headers, request);
            };
            let body = unix_http::read_body(&mut stream, &request, usize::MAX).unwrap();
            if reply.prefix {
                assert!(
                    request.starts_with(&format!("get {}", reply.path)),
                    "{request}"
                );
                assert!(request.lines().next().unwrap().ends_with(" http/1.1"));
            } else {
                let method = if reply.post { "post" } else { "get" };
                assert!(
                    request.starts_with(&format!("{method} {} http/1.1\r\n", reply.path)),
                    "{request}"
                );
            }
            assert!(
                request.contains(&format!(
                    "x-agent-interface-profile-id: profile-{label}\r\n"
                )),
                "{request}"
            );
            if let Some(capture) = reply.capture {
                let request_id = headers
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("X-Agent-Interface-Request-ID"))
                    .expect("request ID header")
                    .1
                    .trim();
                capture.send((request_id.to_owned(), body)).unwrap();
            }
            if reply.drop_reply {
                continue;
            }
            if let Some(arrived) = reply.hang {
                arrived.send(()).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(30)))
                    .unwrap();
                assert_eq!(stream.read(&mut [0]).unwrap(), 0, "the client closes");
                continue;
            }
            if let Some((arrived, release)) = reply.delay {
                arrived.send(()).unwrap();
                release.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            // Complete replacement before releasing the preceding response,
            // so the client cannot race a socket unlink/rebind gap.
            if replies.peek().is_some_and(|next| next.replace) {
                listener = unix_http::replace_socket(listener, &socket).unwrap();
            }
            let written = if let Some(raw) = &reply.raw {
                let sha = format!("{:x}", Sha256::digest(raw));
                unix_http::write_bytes(&mut stream, reply.status, Some(&sha), raw)
            } else {
                let body = reply.body.to_string();
                unix_http::write_response(&mut stream, reply.status, &body)
            };
            // An abandoned reply's client may have closed.
            if let Err(error) = written {
                assert!(
                    reply.abandoned
                        && matches!(
                            error.kind(),
                            io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
                        ),
                    "{error}"
                );
            }
        }
    });
    let connection = profile.connect().unwrap();
    (directory, connection, server)
}

pub(crate) fn record(label: &str) -> Value {
    json!({"id":7,"author_id":"b".repeat(32),"author_name":"worker","agent_name":"worker",
        "created_at":"2026-11-02T10:00:00Z","conversation_id":"7",
        "response":{"question":"Question","answer":format!("sentinel-{label}"),"action":"Action"}})
}

fn document(label: &str) -> Value {
    let html = format!("<p>sentinel-{label}</p>");
    json!({"id":7,"document_id":"a".repeat(32),"author_id":"b".repeat(32),
        "author_name":"worker","agent_name":"worker","title":format!("sentinel-{label}"),
        "created_at":"2026-11-02T10:00:00Z","content_bytes":html.len(),
        "content_sha256":format!("{:x}",Sha256::digest(html.as_bytes())),
        "html":html,"supersedes_id":null,"superseded_by":null})
}

fn document_replies(label: &str) -> [Reply; 2] {
    let mut record = document(label);
    let html = record
        .as_object_mut()
        .unwrap()
        .remove("html")
        .unwrap()
        .as_str()
        .unwrap()
        .as_bytes()
        .to_vec();
    record["assets_count"] = json!(0);
    record["assets_bytes"] = json!(0);
    let manifest = json!({
        "record": record,
        "media": [],
        "assets": [],
        "next_after": null,
    });
    [
        Reply::ok("/api/documents/7/manifest?limit=200", manifest),
        Reply {
            raw: Some(html),
            ..Reply::ok("/api/documents/7/html", Value::Null)
        },
    ]
}

#[test]
fn a_documents_page_that_repeats_its_cursor_is_refused() {
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Reply::ok(
                "/api/documents?limit=100",
                json!({"items":[document("a")],"has_more":true,"next_before_id":7}),
            ),
            // The same revision again: it would be listed twice.
            Reply::ok(
                "/api/documents?limit=100&before_id=7",
                json!({"items":[document("a")],"has_more":false}),
            ),
        ],
    );
    let request = Request::Reports(ReportQuery::Documents(None, None), None);
    assert!(
        content::read(&connection, &request, &|| true)
            .result
            .is_err()
    );
    server.join().unwrap();
}

#[test]
fn same_ids_keep_content_pagination_and_details_on_each_origin() {
    let feeds = [
        (
            ReportQuery::Responses(None),
            "/api/responses?limit=50",
            "&before_id=7",
        ),
        (
            ReportQuery::Documents(None, None),
            "/api/documents?limit=100",
            "&before_id=7",
        ),
    ];
    let replies = |label| {
        let mut replies = Vec::new();
        for (query, path, cursor) in &feeds {
            let documents = matches!(query, ReportQuery::Documents(..));
            let mut item = if documents {
                document(label)
            } else {
                record(label)
            };
            item["author_id"] = json!(label.repeat(32));
            replies.push(Reply::ok(
                &format!("{path}&agent=worker"),
                json!({"items":[item],"has_more":true,"next_before_id":7}),
            ));
            // The next page holds an older revision, as a real one does.
            let mut older = item.clone();
            if documents {
                older["id"] = json!(6);
                older["document_id"] = json!("c".repeat(32));
            }
            replies.push(Reply::ok(
                &format!("{path}{cursor}&agent=worker"),
                json!({"items":[older],"has_more":false}),
            ));
        }
        replies.push(Reply::ok("/api/responses/7", record(label)));
        replies.extend(document_replies(label));
        replies
    };
    let (_dir_a, a, server_a) = provider("a", replies("a"));
    let (_dir_b, b, server_b) = provider("b", replies("b"));
    let staging = tempfile::tempdir().unwrap();
    for (query, _, _) in feeds {
        for (connection, label) in [(&a, "a"), (&b, "b")] {
            let request = Request::Reports(query.clone(), Some("worker".into()));
            let first = content::read(connection, &request, &|| true);
            assert_eq!(&first.identity, connection.identity());
            assert_eq!(first.request, request);
            let content::Data::Reports(page) = first.result.unwrap() else {
                panic!()
            };
            assert_eq!(page.agents, ["worker"]);
            let author_id = label.repeat(32);
            assert!(
                page.items
                    .iter()
                    .all(|item| item.author_id.as_ref() == Some(&author_id))
            );
            assert!(format!("{:?}", page.items).contains(&format!("sentinel-{label}")));
            // Both pages, read as one list.
            assert_eq!((page.items.len(), page.next.is_none()), (2, true));
        }
    }
    for request in [Request::Response(7), Request::Document(7)] {
        for (connection, label) in [(&a, "a"), (&b, "b")] {
            let read =
                content::read_knowing(connection, &request, None, Some(staging.path()), &|| true);
            assert_eq!(&read.identity, connection.identity());
            assert!(format!("{:?}", read.result.unwrap()).contains(&format!("sentinel-{label}")));
        }
    }
    server_a.join().unwrap();
    server_b.join().unwrap();
}

#[test]
fn replacement_refusals_survive_pagination_and_document_fetch() {
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Reply::ok(
                "/api/responses?limit=50",
                json!({"items":[record("a")],"has_more":true,"next_before_id":7}),
            ),
            Reply::refusal("/api/responses?limit=50&before_id=7", "binding_mismatch"),
            Reply::ok(
                "/api/documents?limit=100",
                json!({"items":[document("a")],"has_more":true,"next_before_id":7}),
            ),
            Reply::refusal("/api/documents?limit=100&before_id=7", "binding_required"),
            Reply::refusal("/api/documents/7/manifest?limit=200", "binding_mismatch"),
            Reply {
                status: 404,
                ..Reply::ok("/api/documents/7/manifest?limit=200", json!({}))
            },
            Reply {
                status: 404,
                ..Reply::ok(
                    "/api/documents/7/manifest?limit=200",
                    json!({"detail": {"reason": "missing"}}),
                )
            },
        ],
    );
    for (request, error) in [
        (
            Request::Reports(ReportQuery::Responses(None), None),
            profiles::Error::BindingMismatch,
        ),
        (
            Request::Reports(ReportQuery::Documents(None, None), None),
            profiles::Error::BindingRequired,
        ),
        (Request::Document(7), profiles::Error::BindingMismatch),
    ] {
        let read = content::read(&connection, &request, &|| true);
        assert_eq!(read.identity, *connection.identity());
        assert_eq!(read.result, Err(content::Error::Connection(error)));
    }
    assert_eq!(
        content::read(&connection, &Request::Document(7), &|| true).result,
        Err(content::Error::Content(
            agent_interface_roster::views::DOCUMENT_MISSING
        ))
    );
    assert_eq!(
        content::read(&connection, &Request::Document(7), &|| true).result,
        Err(content::Error::Content(
            agent_interface_roster::views::DOCUMENT_NOT_FOUND
        ))
    );
    server.join().unwrap();
}

/// A Document is asked for once, but a refusal because the home moves is no
/// answer about it: it is asked for again until the home is back, and while Core
/// restarts right after that.
#[test]
fn a_document_refused_while_the_home_moves_is_read_once_it_is_back() {
    let moving = || Reply {
        status: 503,
        ..Reply::ok(
            "/api/documents/7/manifest?limit=200",
            json!({"detail":{"code":"home_moving","message":"The home is moving."}}),
        )
    };
    let restarting = Reply {
        drop_reply: true,
        ..Reply::ok("/api/documents/7/manifest?limit=200", Value::Null)
    };
    let mut replies = vec![moving(), moving(), restarting];
    replies.extend(document_replies("moved"));
    let (_dir, connection, server) = provider("moved", replies);
    let staging = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel();
    let source = BoundContentSource::start(
        connection,
        Request::Document(7),
        Duration::from_millis(50),
        true,
        Some(staging.path().to_path_buf()),
        move || {
            let _ = tx.send(());
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !source.is_explicit_satisfied() {
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("read again by itself");
    }
    assert!(source.take_update().unwrap().read.result.is_ok());
    drop(source);
    server.join().unwrap();
}

/// Without a move before it, a Core that doesn't answer is not asked for a
/// Document again by itself.
#[test]
fn a_document_core_did_not_answer_for_waits_for_the_person() {
    let lost = Reply {
        drop_reply: true,
        ..Reply::ok("/api/documents/7/manifest?limit=200", Value::Null)
    };
    let (_dir, connection, server) = provider("lost", vec![lost]);
    let staging = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel();
    let source = BoundContentSource::start(
        connection,
        Request::Document(7),
        Duration::from_millis(20),
        true,
        Some(staging.path().to_path_buf()),
        move || {
            let _ = tx.send(());
        },
    )
    .unwrap();
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(source.take_update().unwrap().read.result.is_err());
    assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
    drop(source);
    server.join().unwrap();
}

#[test]
fn set_active_reopen_reuses_kept_responses_via_head_probe() {
    let (_dir, connection, server) = provider(
        "reopen",
        vec![
            Reply::ok(
                "/api/responses?limit=50",
                json!({"items":[record("reopen")],"has_more":false}),
            ),
            // After hiding and revealing the quick view, BoundContentSource
            // should probe only limit=1 instead of redownloading all pages.
            Reply::ok(
                "/api/responses?limit=1",
                json!({"items":[record("reopen")],"has_more":false}),
            ),
        ],
    );
    let (tx, rx) = mpsc::channel();
    let source = BoundContentSource::start(
        connection,
        Request::Reports(ReportQuery::Responses(None), None),
        Duration::from_secs(60),
        true,
        None,
        move || {
            let _ = tx.send(());
        },
    )
    .unwrap();
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let first = source.take_update().expect("initial full read");
    assert!(first.read.result.is_ok());

    source.set_active(false);
    source.set_active(true);
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let second = source.take_update().expect("reopen head-probe read");
    assert_eq!(second.read.result, first.read.result);

    drop(source);
    server.join().unwrap();
}
