use super::*;
use agent_interface_roster::{
    profiles,
    views::{ReportContent, ReportQuery},
};
use agent_interface_test_support::unix_http;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{io::Read, sync::mpsc, time::Instant};

pub(crate) struct Reply {
    pub(crate) path: String,
    pub(crate) prefix: bool,
    pub(crate) status: u16,
    pub(crate) body: Value,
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
                    let body = json!({"version": profiles::MINIMUM_BACKBONE.to_string()});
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
                request.contains(&format!("x-backbone-profile-id: profile-{label}\r\n")),
                "{request}"
            );
            if let Some(capture) = reply.capture {
                let request_id = headers
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("X-Backbone-Request-ID"))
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
            let body = reply.body.to_string();
            let written = unix_http::write_response(&mut stream, reply.status, &body);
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
    let section = json!({"text":format!("sentinel-{label}"),"links":[]});
    json!({"id":7,"author_id":"b".repeat(32),"author_name":"worker","agent_name":"worker",
        "created_at":"2026-11-02T10:00:00Z","conversation_id":"7",
        "report":{"status":"active","goal":section,"progress":section,"blockers":section,"next":section},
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

fn roster(label: &str) -> Reply {
    Reply::ok(
        "/api/agents",
        json!({"items":[{"name":"worker","runtime":format!("sentinel-{label}")}]}),
    )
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
    let request = content::Request::Reports(ReportQuery::Documents(None, None), None);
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
            ReportQuery::Latest(None),
            "/api/reports?limit=20&history=false",
            "&cursor=next",
        ),
        (
            ReportQuery::Recent(None),
            "/api/reports?limit=20&history=true",
            "&cursor=next",
        ),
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
            let item = match query {
                ReportQuery::Latest(_) | ReportQuery::Recent(_) => json!({"record":record(label)}),
                ReportQuery::Responses(_) => record(label),
                ReportQuery::Documents(..) => document(label),
            };
            replies.push(Reply::ok(
                &format!("{path}&agent=worker"),
                json!({"items":[item],"has_more":true,"next_cursor":"next","next_before_id":7}),
            ));
            // The Documents and Responses lists read on through their pages
            // before the roster.
            let documents = matches!(query, ReportQuery::Documents(..));
            let whole = documents || matches!(query, ReportQuery::Responses(_));
            if !whole {
                replies.push(roster(label));
            }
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
            replies.push(roster(label));
        }
        replies.extend([
            Reply::ok("/api/reports/7", record(label)),
            Reply::ok("/api/responses/7", record(label)),
            Reply::ok("/api/documents/7", document(label)),
        ]);
        replies
    };
    let (_dir_a, a, server_a) = provider("a", replies("a"));
    let (_dir_b, b, server_b) = provider("b", replies("b"));
    for (query, _, _) in feeds {
        for (connection, label) in [(&a, "a"), (&b, "b")] {
            let request = content::Request::Reports(query.clone(), Some("worker".into()));
            let first = content::read(connection, &request, &|| true);
            assert_eq!(&first.identity, connection.identity());
            assert_eq!(first.request, request);
            let content::Data::Reports(page) = first.result.unwrap() else {
                panic!()
            };
            assert_eq!(
                page.runtimes.get("worker").map(String::as_str),
                (!matches!(query, ReportQuery::Documents(..)))
                    .then_some(format!("sentinel-{label}").as_str())
            );
            assert!(format!("{:?}", page.items).contains(&format!("sentinel-{label}")));
            if matches!(
                query,
                ReportQuery::Documents(..) | ReportQuery::Responses(_)
            ) {
                // Both pages, read as one list.
                assert_eq!((page.items.len(), page.next.is_none()), (2, true));
                continue;
            }
            let request = content::Request::Reports(page.next.unwrap(), Some("worker".into()));
            let content::Data::Reports(next) = content::read(connection, &request, &|| true)
                .result
                .unwrap()
            else {
                panic!()
            };
            assert!(next.next.is_none());
            assert!(format!("{:?}", next.items).contains(&format!("sentinel-{label}")));
        }
    }
    for request in [
        content::Request::Report(7),
        content::Request::Response(7),
        content::Request::Document(7),
    ] {
        for (connection, label) in [(&a, "a"), (&b, "b")] {
            let read = content::read(connection, &request, &|| true);
            assert_eq!(&read.identity, connection.identity());
            assert!(format!("{:?}", read.result.unwrap()).contains(&format!("sentinel-{label}")));
        }
    }
    server_a.join().unwrap();
    server_b.join().unwrap();
}

#[test]
fn replacement_refusals_survive_optional_enrichment_and_document_fetch() {
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Reply::ok(
                "/api/reports?limit=20&history=true",
                json!({"items":[],"has_more":false}),
            ),
            Reply::refusal("/api/agents", "binding_mismatch"),
            Reply::ok(
                "/api/documents?limit=100",
                json!({"items":[],"has_more":false}),
            ),
            Reply::refusal("/api/agents", "binding_required"),
            Reply::refusal("/api/documents/7", "binding_mismatch"),
            Reply {
                status: 404,
                ..Reply::ok("/api/documents/7", json!({}))
            },
        ],
    );
    for (request, error) in [
        (
            content::Request::Reports(ReportQuery::Recent(None), None),
            profiles::Error::BindingMismatch,
        ),
        (
            content::Request::Reports(ReportQuery::Documents(None, None), None),
            profiles::Error::BindingRequired,
        ),
        (
            content::Request::Document(7),
            profiles::Error::BindingMismatch,
        ),
    ] {
        let read = content::read(&connection, &request, &|| true);
        assert_eq!(read.identity, *connection.identity());
        assert_eq!(read.result, Err(content::Error::Connection(error)));
    }
    assert_eq!(
        content::read(&connection, &content::Request::Document(7), &|| true).result,
        Err(content::Error::Content(
            "This document revision is no longer available from Agent Backbone."
        ))
    );
    server.join().unwrap();
}

#[test]
fn delayed_workers_cancel_old_generations_and_clear_pending_results() {
    let (arrived, reading) = mpsc::channel();
    let (release, delayed) = mpsc::channel();
    let request = content::Request::Reports(ReportQuery::Documents(None, None), None);
    let list = json!({"items":[document("a")],"has_more":false});
    let (_dir_a, a, server_a) = provider(
        "a",
        vec![
            Reply {
                delay: Some((arrived, delayed)),
                abandoned: true,
                ..Reply::ok("/api/documents?limit=100", list.clone())
            },
            // The cancelled chain must not request roster enrichment.
            Reply::ok("/api/documents?limit=100", list),
            roster("a"),
            Reply::ok("/api/documents/7", document("a")),
        ],
    );
    let (_dir_b, b, server_b) = provider("b", vec![Reply::ok("/api/responses/7", record("b"))]);
    let identity_a = a.identity().clone();
    let identity_b = b.identity().clone();
    let (wake_a, woken_a) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    let source_a = BoundContentSource::start(
        a,
        request.clone(),
        Duration::from_millis(10),
        true,
        move || {
            wake_a.send(()).unwrap();
            resumed.recv_timeout(Duration::from_secs(5)).unwrap();
        },
    )
    .unwrap();
    reading.recv_timeout(Duration::from_secs(5)).unwrap();
    let (wake_b, woken_b) = mpsc::channel();
    let source_b = BoundContentSource::start(
        b,
        content::Request::Response(7),
        Duration::from_secs(60),
        true,
        move || {
            wake_b.send(()).unwrap();
        },
    )
    .unwrap();
    woken_b.recv_timeout(Duration::from_secs(5)).unwrap();
    let observed_b = source_b.take_update().unwrap();
    assert_eq!(observed_b.read.identity, identity_b);
    assert!(format!("{:?}", observed_b.read.result).contains("sentinel-b"));
    // Paused across both selections, so no read starts for the middle one.
    source_a.set_active(false);
    source_a.set_request(content::Request::Response(7));
    source_a.set_request(request);
    let generation = source_a.set_active(true);
    release.send(()).unwrap();
    woken_a.recv_timeout(Duration::from_secs(5)).unwrap();
    {
        let state = source_a.state.0.lock().unwrap();
        let update = state.update.as_ref().unwrap();
        assert_eq!(update.generation, generation);
        assert_eq!(update.read.identity, identity_a);
        assert!(update.read.result.is_ok());
    }
    // A completed but unread result is also invalidated by a new selection.
    source_a.set_request(content::Request::Document(7));
    assert!(source_a.take_update().is_none());
    source_a.set_active(false);
    resume.send(()).unwrap();
    assert!(woken_a.recv_timeout(Duration::from_millis(60)).is_err());
    let generation = source_a.set_active(true);
    woken_a.recv_timeout(Duration::from_secs(5)).unwrap();
    let update = source_a.take_update().unwrap();
    assert_eq!(update.generation, generation);
    assert_eq!(update.read.identity, identity_a);
    assert!(format!("{:?}", update.read.result).contains("sentinel-a"));
    resume.send(()).unwrap();
    // A Document ignores its short polling interval; B retains its own wait.
    assert!(woken_a.recv_timeout(Duration::from_millis(60)).is_err());
    assert!(woken_b.recv_timeout(Duration::from_millis(60)).is_err());
    // Drop alone stops each worker, and its wake callback goes with it.
    drop(source_a);
    drop(source_b);
    for woken in [&woken_a, &woken_b] {
        while woken.try_recv() == Ok(()) {}
        assert_eq!(woken.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }
    server_a.join().unwrap();
    server_b.join().unwrap();
}

#[test]
fn a_document_read_nobody_wants_stops_holding_the_worker() {
    let (arrived, reading) = mpsc::channel();
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Reply {
                hang: Some(arrived),
                ..Reply::ok("/api/documents/7", json!({}))
            },
            Reply::ok("/api/responses/7", record("a")),
        ],
    );
    let (wake, woken) = mpsc::channel();
    let source = BoundContentSource::start(
        connection,
        content::Request::Document(7),
        Duration::from_secs(60),
        true,
        move || {
            let _ = wake.send(());
        },
    )
    .unwrap();
    reading.recv_timeout(Duration::from_secs(5)).unwrap();
    // The Document would wait 95 seconds and the fixture 30; the next
    // selection is read well before either.
    let generation = source.set_request(content::Request::Response(7));
    woken.recv_timeout(Duration::from_secs(20)).unwrap();
    let update = source.take_update().unwrap();
    assert_eq!(update.generation, generation);
    assert!(format!("{:?}", update.read.result).contains("sentinel-a"));
    drop(source);
    server.join().unwrap();
}

#[test]
fn a_failed_document_read_waits_for_an_explicit_refresh() {
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Reply {
                status: 404,
                ..Reply::ok("/api/documents/7", json!({}))
            },
            Reply::ok("/api/documents/7", document("a")),
        ],
    );
    let (wake, woken) = mpsc::channel();
    let source = BoundContentSource::start(
        connection,
        content::Request::Document(7),
        Duration::from_millis(30),
        true,
        move || {
            let _ = wake.send(());
        },
    )
    .unwrap();
    woken.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(source.take_update().unwrap().read.result.is_err());
    // A Document is not polled, even after a failed read and a short interval.
    assert!(woken.recv_timeout(Duration::from_millis(200)).is_err());
    // Refreshing the same revision reads it again.
    source.set_request(content::Request::Document(7));
    woken.recv_timeout(Duration::from_secs(5)).unwrap();
    let update = source.take_update().unwrap();
    assert!(format!("{:?}", update.read.result).contains("sentinel-a"));
    drop(source);
    server.join().unwrap();
}

#[test]
fn the_documents_list_is_read_again_and_shows_a_new_document() {
    let mut added = document("b");
    added["id"] = json!(8);
    added["document_id"] = json!("c".repeat(32));
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Reply::ok(
                "/api/documents?limit=100",
                json!({"items":[document("a")],"has_more":false}),
            ),
            roster("a"),
            Reply::ok(
                "/api/documents?limit=100",
                json!({"items":[added, document("a")],"has_more":false}),
            ),
            roster("a"),
        ],
    );
    let (wake, woken) = mpsc::channel();
    let source = BoundContentSource::start(
        connection,
        content::Request::Reports(ReportQuery::Documents(None, None), None),
        Duration::from_millis(30),
        true,
        move || {
            let _ = wake.send(());
        },
    )
    .unwrap();
    let mut listed = Vec::new();
    for _ in 0..2 {
        woken.recv_timeout(Duration::from_secs(5)).unwrap();
        let update = source.take_update().unwrap();
        let Ok(content::Data::Reports(page)) = update.read.result else {
            panic!("a documents page");
        };
        listed.push(page.items.iter().map(|item| item.id).collect::<Vec<_>>());
    }
    assert_eq!(listed, [vec![7], vec![8, 7]]);
    drop(source);
    server.join().unwrap();
}

#[test]
fn a_documents_newest_revision_is_read_without_its_html() {
    let document_id = "a".repeat(32);
    let history = format!("/api/documents/{document_id}/revisions?limit=1");
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Reply::ok(
                &history,
                json!({"items":[{"revision_id":"9","label":"rev 2",
                    "created_at":"2026-11-28T10:00:00Z","author_id":"b".repeat(32),
                    "author_name":"worker","agent_name":"worker"}],
                    "has_more":true,"next_before_id":9}),
            ),
            Reply {
                status: 404,
                ..Reply::ok(&history, json!({}))
            },
        ],
    );
    assert_eq!(
        content::newest_document_revision(&connection, &document_id),
        Ok(Some(9))
    );
    // A document Backbone no longer has.
    assert_eq!(
        content::newest_document_revision(&connection, &document_id),
        Ok(None)
    );
    server.join().unwrap();
}

#[test]
fn document_history_surfaces_binding_refusal_and_forbidden() {
    let document_id = "a".repeat(32);
    let history = format!("/api/documents/{document_id}/revisions?limit=1");
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Reply {
                status: 403,
                ..Reply::ok(&history, json!({"detail": {"code": "forbidden"}}))
            },
            Reply::refusal(&history, "binding_mismatch"),
            Reply::refusal(&history, "binding_required"),
        ],
    );
    assert_eq!(
        content::newest_document_revision(&connection, &document_id),
        Err(content::Error::Content(
            agent_interface_roster::views::UNAVAILABLE
        ))
    );
    assert_eq!(
        content::newest_document_revision(&connection, &document_id),
        Err(content::Error::Connection(
            agent_interface_roster::profiles::Error::BindingMismatch
        ))
    );
    assert_eq!(
        content::newest_document_revision(&connection, &document_id),
        Err(content::Error::Connection(
            agent_interface_roster::profiles::Error::BindingRequired
        ))
    );
    server.join().unwrap();
}

#[test]
fn a_loaded_document_stays_parked_across_hide_reveal_until_explicit_refresh() {
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Reply::ok("/api/documents/7", document("first")),
            Reply::ok("/api/documents/7", document("refreshed")),
        ],
    );
    let (wake, woken) = mpsc::channel();
    let source = BoundContentSource::start(
        connection,
        content::Request::Document(7),
        Duration::from_secs(60),
        true,
        move || {
            let _ = wake.send(());
        },
    )
    .unwrap();
    woken.recv_timeout(Duration::from_secs(5)).unwrap();
    let first = source.take_update().unwrap();
    assert!(format!("{:?}", first.read.result).contains("sentinel-first"));
    assert!(source.is_explicit_satisfied());
    let gen0 = first.generation;

    // Hide and reveal an already-loaded immutable Document: no generation bump, no GET.
    assert_eq!(source.set_active(false), gen0);
    assert_eq!(source.set_active(true), gen0);
    assert!(source.is_explicit_satisfied());
    assert!(woken.recv_timeout(Duration::from_millis(150)).is_err());
    assert!(source.take_update().is_none());

    // Explicit refresh via set_request bumps generation and re-reads.
    let gen1 = source.set_request(content::Request::Document(7));
    assert!(gen1 > gen0);
    woken.recv_timeout(Duration::from_secs(5)).unwrap();
    let refreshed = source.take_update().unwrap();
    assert_eq!(refreshed.generation, gen1);
    assert!(source.is_explicit_satisfied());
    assert!(format!("{:?}", refreshed.read.result).contains("sentinel-refreshed"));
    drop(source);
    server.join().unwrap();
}

#[test]
fn a_failed_document_read_retries_when_hidden_and_revealed() {
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Reply {
                status: 503,
                ..Reply::ok("/api/documents/7", json!({}))
            },
            Reply::ok("/api/documents/7", document("recovered")),
        ],
    );
    let (wake, woken) = mpsc::channel();
    let source = BoundContentSource::start(
        connection,
        content::Request::Document(7),
        Duration::from_secs(60),
        true,
        move || {
            let _ = wake.send(());
        },
    )
    .unwrap();
    woken.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(source.take_update().unwrap().read.result.is_err());
    assert!(!source.is_explicit_satisfied());

    let gen_hidden = source.set_active(false);
    let gen_shown = source.set_active(true);
    assert!(gen_shown > gen_hidden);
    woken.recv_timeout(Duration::from_secs(5)).unwrap();
    let recovered = source.take_update().unwrap();
    assert_eq!(recovered.generation, gen_shown);
    assert!(source.is_explicit_satisfied());
    assert!(format!("{:?}", recovered.read.result).contains("sentinel-recovered"));
    drop(source);
    server.join().unwrap();
}

#[test]
fn a_later_page_too_large_ends_the_inbox_there_and_is_read_again() {
    let mut first = record("a");
    first["id"] = json!(9);
    first["conversation_id"] = json!(9);
    let mut long = record("b");
    long["id"] = json!(8);
    long["conversation_id"] = json!(8);
    long["response"]["answer"] = json!("x".repeat(33 * 1024 * 1024));
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Reply::ok(
                "/api/responses?limit=50",
                json!({"items":[first],"has_more":true,"next_before_id":9}),
            ),
            Reply {
                abandoned: true,
                ..Reply::ok(
                    "/api/responses?limit=50&before_id=9",
                    json!({"items":[long],"has_more":false}),
                )
            },
            roster("a"),
            // Cut short, it is read whole again rather than reused.
            Reply::ok(
                "/api/responses?limit=50",
                json!({"items":[first],"has_more":false}),
            ),
            roster("a"),
        ],
    );
    let request = content::Request::Reports(ReportQuery::Responses(None), None);
    let read = content::read(&connection, &request, &|| true)
        .result
        .unwrap();
    let content::Data::Reports(page) = &read else {
        panic!("{read:?}");
    };
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.next, Some(ReportQuery::Responses(Some(9))));
    let again = content::read_knowing(&connection, &request, Some(&read), &|| true);
    let content::Data::Reports(page) = again.result.unwrap() else {
        panic!("not a page");
    };
    assert_eq!(page.next, None);
    server.join().unwrap();
}

#[test]
fn an_unchanged_inbox_is_checked_by_its_newest_answer_alone() {
    let page = |id: u64| {
        let mut item = record("a");
        item["id"] = json!(id);
        item["conversation_id"] = json!(id);
        json!({"items":[item],"has_more":false})
    };
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Reply::ok("/api/responses?limit=50", page(7)),
            roster("a"),
            // The newest answer is the one already read: nothing more.
            Reply::ok("/api/responses?limit=1", page(7)),
            // A newer one: the inbox is read whole again.
            Reply::ok("/api/responses?limit=1", page(9)),
            Reply::ok("/api/responses?limit=50", page(9)),
            roster("a"),
        ],
    );
    let request = content::Request::Reports(ReportQuery::Responses(None), None);
    assert!(request.reusable());
    let first = content::read(&connection, &request, &|| true)
        .result
        .unwrap();
    let again = content::read_knowing(&connection, &request, Some(&first), &|| true);
    assert_eq!(again.result.unwrap(), first);
    let newer = content::read_knowing(&connection, &request, Some(&first), &|| true);
    assert!(format!("{:?}", newer.result.unwrap()).contains("id: 9"));
    // An older page is never reused.
    assert!(!content::Request::Reports(ReportQuery::Responses(Some(7)), None).reusable());
    server.join().unwrap();
}

#[test]
fn each_answer_learns_when_its_chain_began() {
    let answer = |id: u64, chain: u64, at: &str, superseded_by: Option<u64>| {
        let mut item = record("a");
        item["id"] = json!(id);
        item["conversation_id"] = json!(chain);
        item["created_at"] = json!(at);
        item["superseded_by"] = json!(superseded_by);
        item
    };
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Reply::ok(
                "/api/responses?limit=50",
                json!({"items":[
                    answer(9, 7, "2026-12-05T09:00:00Z", None),
                    answer(8, 8, "2026-12-04T08:00:00Z", None),
                    answer(6, 5, "2026-12-03T06:00:00Z", None),
                    answer(5, 5, "2026-12-02T05:00:00Z", Some(6)),
                    answer(4, 3, "2026-12-01T04:00:00Z", None),
                ],"has_more":false}),
            ),
            // A correction whose first answer the page does not hold has it
            // read alone, once.
            Reply::ok(
                "/api/responses/7",
                answer(7, 7, "2026-11-30T07:00:00Z", Some(9)),
            ),
            // What answers for another chain is not that first answer.
            Reply::ok(
                "/api/responses/3",
                answer(3, 2, "2026-11-29T03:00:00Z", Some(4)),
            ),
            roster("a"),
        ],
    );
    let request = content::Request::Reports(ReportQuery::Responses(None), None);
    let read = content::read(&connection, &request, &|| true)
        .result
        .unwrap();
    let content::Data::Reports(page) = &read else {
        panic!("{read:?}");
    };
    let began: Vec<Option<&str>> = page
        .items
        .iter()
        .map(|item| match &item.content {
            ReportContent::Response { began, .. } => began.as_deref(),
            _ => None,
        })
        .collect();
    assert_eq!(
        began,
        [
            Some("2026-11-30T07:00:00Z"),
            Some("2026-12-04T08:00:00Z"),
            Some("2026-12-02T05:00:00Z"),
            Some("2026-12-02T05:00:00Z"),
            None,
        ]
    );
    server.join().unwrap();
}
