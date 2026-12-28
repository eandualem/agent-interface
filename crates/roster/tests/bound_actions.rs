//! Bound action clients keep reads and mutations on their original profile.

use agent_interface_roster::profiles::{Connection, Error, Profile};
use agent_interface_test_support::unix_http;
use serde_json::{Value, json};
use std::{
    thread::{self, JoinHandle},
    time::Duration,
};

struct Step {
    path: &'static str,
    prefix: bool,
    reply: Option<(u16, Value)>,
    replace: bool,
}

impl Step {
    fn get(path: &'static str, reply: Value) -> Self {
        Self {
            path,
            prefix: false,
            reply: Some((200, reply)),
            replace: false,
        }
    }
}

fn provider(label: &str, steps: Vec<Step>) -> (tempfile::TempDir, Connection, JoinHandle<()>) {
    let directory = tempfile::tempdir().unwrap();
    let (path, mut listener) = unix_http::bind_private(directory.path(), "api.sock").unwrap();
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
            if step.prefix {
                assert!(
                    headers.starts_with(&format!("get {}", step.path)),
                    "{headers}"
                );
                assert!(headers.lines().next().unwrap().ends_with(" http/1.1"));
            } else {
                assert!(
                    headers.starts_with(&format!("get {} http/1.1\r\n", step.path)),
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
            // Publish the replacement before the client receives the preceding reply.
            if steps.peek().is_some_and(|next| next.replace) {
                listener = unix_http::replace_socket(listener, &path).unwrap();
            }
            if let Some((status, body)) = step.reply {
                unix_http::write_response(&mut stream, status, &body.to_string()).unwrap();
            }
        }
    });
    let connection = profile.connect().unwrap();
    (directory, connection, server)
}

fn interaction_summary_fixture() -> Value {
    serde_json::from_slice(include_bytes!("fixtures/interactions/summary.json")).unwrap()
}

#[test]
fn interaction_state_binding_refusal_invalidates_the_whole_snapshot() {
    use agent_interface_roster::interactions;
    let summary_path = "/api/interactions/summary?since=start&until=end";
    let state_path = "/api/interactions/state-spans?since=start&until=end&limit=500";
    let (_dir, connection, server) = provider(
        "a",
        vec![
            Step::get(summary_path, interaction_summary_fixture()),
            Step {
                reply: Some((404, json!({}))),
                ..Step::get(state_path, json!({}))
            },
            // A home that moves says nothing of the states either.
            Step {
                reply: Some((503, json!({"detail":{"code":"home_moving"}}))),
                ..Step::get(state_path, json!({}))
            },
            Step::get(summary_path, interaction_summary_fixture()),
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
    assert_eq!(
        client
            .read_first_page_while("start", "end", None, Some((&summary, at)), &|| true)
            .unwrap_err(),
        interactions::Error::Connection(Error::HomeMoving { retry_after: 1 })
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
