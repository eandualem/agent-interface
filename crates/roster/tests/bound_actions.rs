//! Bound action clients keep reads and mutations on their original profile.

use agent_interface_roster::profiles::{Connection, Error, Profile};
use agent_interface_test_support::unix_http;
use serde_json::{Value, json};
use std::{
    io::Read,
    os::unix::net::UnixListener,
    sync::mpsc,
    thread::{self, JoinHandle},
    time::Duration,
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
    /// The `X-Agent-Interface-Request-ID` the request must carry.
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
    let (path, mut listener) = unix_http::bind_private(directory.path(), "api.sock").unwrap();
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
        let version = agent_interface_roster::profiles::MINIMUM_CORE.to_string();
        let mut steps = [
            Step::get("/health", json!({"version": version})),
            Step::get("/api/profile", identity),
        ]
        .into_iter()
        .chain(steps)
        .peekable();
        while let Some(step) = steps.next() {
            let mut stream =
                unix_http::accept(&listener, Duration::from_secs(10), step.path).unwrap();
            let headers = unix_http::read_headers(&mut stream)
                .unwrap()
                .to_ascii_lowercase();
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
                headers.contains(&format!(
                    "x-agent-interface-profile-id: profile-{label}\r\n"
                )),
                step.path != "/health",
                "{headers}"
            );
            if let Some(id) = step.request_id {
                assert!(
                    headers.contains(&format!("\r\nx-agent-interface-request-id: {id}\r\n")),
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
                let body = unix_http::read_body(&mut stream, &headers, unix_http::MAX_HEADER_BYTES)
                    .unwrap();
                assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
            }
            if let Some((arrived, release)) = step.delay {
                arrived.send(()).unwrap();
                release.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            // Publish the replacement before the client receives the preceding reply.
            if steps.peek().is_some_and(|next| next.replace) {
                listener = unix_http::replace_socket(listener, &path).unwrap();
            }
            if let Some((status, body)) = step.reply {
                let written = unix_http::write_response(&mut stream, status, &body.to_string());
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
    let (summary, at) = client.read_summary_while("start", "end", &|| true).unwrap();
    assert_eq!(
        client
            .read_first_page_while("start", "end", None, Some((&summary, at)), &|| true)
            .unwrap()
            .state_error,
        Some(interactions::Error::Unavailable)
    );
    let (summary, at) = client.read_summary_while("start", "end", &|| true).unwrap();
    assert_eq!(
        client
            .read_first_page_while("start", "end", None, Some((&summary, at)), &|| true)
            .unwrap_err(),
        interactions::Error::Connection(Error::BindingRequired)
    );
    server.join().unwrap();
}

#[path = "bound_actions/general_views.rs"]
mod general_views;
