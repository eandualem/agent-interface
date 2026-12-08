use super::*;
use crate::roster::content::tests::{Reply, provider};
use agent_interface_core::AgentSection;
use serde_json::{Value, json};

const REG: &str = "1234567890abcdef1234567890abcdef";
fn inspect(label: &str) -> Value {
    json!({"name":"worker","registration_id":REG,"runtime":"codex","model_source":"runtime_default","known":true,"repo":format!("sentinel-{label}")})
}
fn reader(connection: Connection) -> Reader {
    Reader {
        connection,
        name: "worker".into(),
        registration: REG.into(),
        target: None,
    }
}

#[test]
fn native_cards_retain_registration_and_delayed_profile_origin() {
    let inspect_path = format!("/api/agents/worker/inspect?expected_registration_id={REG}");
    let (arrived, waiting) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    let (_a, a, server_a) = provider(
        "a",
        vec![
            Reply {
                delay: Some((arrived, held)),
                ..Reply::ok(&inspect_path, inspect("a"))
            },
            Reply::ok(&inspect_path, inspect("a")),
            Reply {
                status: 409,
                ..Reply::ok(
                    &inspect_path,
                    json!({"detail":{"code":"registration_changed"}}),
                )
            },
        ],
    );
    let (_b, b, server_b) = provider("b", vec![Reply::ok(&inspect_path, inspect("b"))]);
    let worker = std::thread::spawn(move || {
        let mut reader = reader(a);
        let snapshot = reader.read(AgentSection::Overview, &|| true).unwrap();
        (reader, snapshot)
    });
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    let snapshot_b = reader(b).read(AgentSection::Overview, &|| true).unwrap();
    release.send(()).unwrap();
    let (mut reader_a, snapshot_a) = worker.join().unwrap();
    assert_eq!(snapshot_a.repo, "sentinel-a");
    assert_eq!(snapshot_a.model_source.as_deref(), Some("runtime_default"));
    assert_eq!(snapshot_b.repo, "sentinel-b");
    assert_eq!(
        reader_a
            .read(AgentSection::Overview, &|| true)
            .unwrap()
            .repo,
        "sentinel-a"
    );
    assert!(matches!(
        reader_a.read(AgentSection::Overview, &|| true),
        Err(runtime_context::Error::RegistrationChanged)
    ));
    assert_eq!(reader_a.target.as_ref().unwrap().registration_id(), REG);
    server_a.join().unwrap();
    server_b.join().unwrap();
}

#[test]
fn removal_refuses_a_registration_replaced_after_the_check() {
    let inspect_path = format!("/api/agents/worker/inspect?expected_registration_id={REG}");
    let stop_path = format!("/api/agents/worker/stop?expected_registration_id={REG}");
    let (_a, a, server) = provider(
        "a",
        vec![
            Reply::ok(&inspect_path, inspect("a")),
            Reply {
                status: 409,
                post: true,
                ..Reply::ok(
                    &stop_path,
                    json!({"detail":{"code":"registration_changed"}}),
                )
            },
        ],
    );
    assert_eq!(remove_checked(&a, "worker", REG), Err(REPLACED));
    server.join().unwrap();
}

// The Rust service's preview names store skills without a folder or an
// identity; each row opens the skill the catalog lists under its name.
// A stalled Skills read the card no longer wants, as when the person switches
// to Policies, stops waiting at once and is dropped, and the Policies read
// the switch queued then starts. Coming back to Skills does not make the
// stalled read wanted again.
// The skill catalog a Skills read lists stops waiting too once unwanted.
