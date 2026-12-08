use super::*;
use crate::profiles::tests::Stub;
use agent_interface_roster::profiles::operations::Status;
use std::{fs, ops::Deref, os::unix::fs::PermissionsExt};

struct Fixture(Stub);
impl Deref for Fixture {
    type Target = Stub;
    fn deref(&self) -> &Stub {
        &self.0
    }
}
impl Fixture {
    /// A stand-in for the service's `profiles create`: it counts each call,
    /// runs `extra`, exits with `$ROOT/exit` when that is there and otherwise
    /// prints `$ROOT/reply`.
    fn new(extra: &str) -> Self {
        let stub = Stub::new(&format!(
            r#"printf '%s\n' "$2" >> "$ROOT/calls"
printf '%s\n' "$*" >> "$ROOT/arguments"
{extra}
if [ -f "$ROOT/exit" ]; then exit "$(/bin/cat "$ROOT/exit")"; fi
/bin/cat "$ROOT/reply""#
        ));
        let fixture = Self(stub);
        fixture.made();
        fixture
    }
    fn controller(&self) -> Controller {
        Controller::new(journal::Journal::open(&self.journal).unwrap(), &self.client)
    }
    /// The service made the profile and serves it.
    fn made(&self) {
        fs::write(
            self.root.path().join("reply"),
            serde_json::to_vec(&serde_json::json!({
                "state": "serving", "protocol_version": 2, "profile_id": "0a1b2c3d4e5f",
                "display_name": "Example", "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
                "machine": {"id": "5f2c9e0d1b7a4e38"}, "socket": "/run/profile/api.sock",
                "tmux_socket": "/run/profile/tmux.sock", "credential_reference": {"type": "socket"}
            }))
            .unwrap(),
        )
        .unwrap();
    }
}
fn intent() -> Prepared {
    Prepared::create("request-a", "Example").unwrap()
}
#[test]
fn intent_is_durable_before_execution_and_duplicate_ids_cannot_replace_it() {
    let fixture = Fixture::new("");
    let controller = fixture.controller();
    let saved = controller.enqueue(intent()).unwrap();
    assert_eq!(saved.key, Controller::key("request-a"));
    assert_eq!(saved.phase, Phase::Prepared);
    assert_eq!(
        saved.action,
        agent_interface_roster::profiles::operations::Action::Create
    );
    assert_eq!(controller.ids().unwrap(), vec![saved.key.clone()]);
    assert!(saved.identity.is_none());
    assert_eq!(controller.read(&saved.key).unwrap(), saved);
    assert_eq!(fixture.calls(), "");
    assert_eq!(
        controller.enqueue(Prepared::create("request-a", "Replacement").unwrap()),
        Err(Error::Storage(journal::Error::Conflict))
    );
    assert_eq!(
        controller.retry(&saved.key, &|| true),
        Err(Error::WrongPhase)
    );
    assert_eq!(
        controller.submit(&saved.key, &|| false),
        Err(Error::Client(super::super::Error::Cancelled))
    );
    assert_eq!(controller.read(&saved.key).unwrap(), saved);
    assert_eq!(fixture.calls(), "");
}

#[test]
fn storage_failure_after_provider_success_never_returns_terminal_authority() {
    let fixture = Fixture::new("/bin/chmod 755 \"$ROOT/journal\"");
    let controller = fixture.controller();
    let key = controller.enqueue(intent()).unwrap().key;
    assert_eq!(
        controller.submit(&key, &|| true),
        Err(Error::Storage(journal::Error::Unsafe))
    );
    fs::set_permissions(&fixture.journal, fs::Permissions::from_mode(0o700)).unwrap();
    let saved = fixture.controller().read(&key).unwrap();
    assert_eq!(saved.phase, Phase::Submitted);
    assert!(saved.terminal.is_none());
    assert!(saved.identity.is_none());
    assert_eq!(fixture.calls(), "create\n");
}

#[test]
fn concurrent_first_submission_is_refused_and_stale_results_cannot_overwrite_progress() {
    use std::{cell::Cell, sync::mpsc, time::Duration};
    let fixture = Fixture::new("");
    let controller = fixture.controller();
    let key = controller.enqueue(intent()).unwrap().key;
    let other = fixture.controller();
    let worker_key = key.clone();
    let (ready, notified) = mpsc::channel();
    let (release, proceed) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let calls = Cell::new(0);
        other.submit(&worker_key, &|| {
            let current = calls.get();
            calls.set(current + 1);
            if current == 1 {
                ready.send(()).unwrap();
                return proceed.recv_timeout(Duration::from_secs(10)).is_ok();
            }
            true
        })
    });
    notified.recv_timeout(Duration::from_secs(5)).unwrap();
    let duplicate = controller.submit(&key, &|| true);
    let fresh = controller.retry(&key, &|| true);
    release.send(()).unwrap();
    let stale = worker.join().unwrap();
    assert_eq!(duplicate, Err(Error::WrongPhase));
    let fresh = fresh.unwrap();
    assert_eq!(fresh.status, Status::Succeeded);
    assert_eq!(stale, Err(Error::Storage(journal::Error::Conflict)));
    assert_eq!(controller.read(&key).unwrap().terminal, Some(fresh));
    assert_eq!(fixture.calls(), "create\ncreate\n");
}

/// Save `key` with a checkpoint version this app doesn't read.
pub(crate) fn save_unreadable(journal: &std::path::Path, key: &str) {
    let state = serde_json::json!({"checkpoint_version": 99, "observation": null,
        "request": "{\"action\":\"create\",\"display_name\":\"Example\",\"request_id\":\"request-a\"}"});
    let capsule = super::super::recovery::checkpoint(
        super::super::recovery::Kind::Lifecycle,
        &serde_json::to_vec(&state).unwrap(),
    )
    .unwrap();
    let envelope = Envelope {
        format: 1,
        kind: "lifecycle".into(),
        phase: Phase::Submitted,
        capsule: String::from_utf8(capsule).unwrap(),
    };
    journal::Journal::open(journal)
        .unwrap()
        .save(key, None, &serde_json::to_vec(&envelope).unwrap())
        .unwrap();
}

#[test]
fn a_record_of_an_unknown_version_is_invalid_and_only_forgotten() {
    let fixture = Fixture::new("");
    let controller = fixture.controller();
    let key = Controller::key("request-a");
    save_unreadable(&fixture.journal, &key);
    assert_eq!(controller.read(&key), Err(Error::Invalid));
    assert_eq!(controller.retry(&key, &|| true), Err(Error::Invalid));
    // A readable record is never forgotten this way.
    let readable = controller.enqueue(Prepared::create("request-b", "Example").unwrap());
    let readable = readable.unwrap().key;
    assert_eq!(
        controller.forget_unreadable(&readable),
        Err(Error::WrongPhase)
    );
    controller.forget_unreadable(&key).unwrap();
    assert_eq!(controller.read(&key), Err(Error::Missing));
    assert!(controller.read(&readable).is_ok());
    // Nothing was sent or asked about.
    assert_eq!(fixture.calls(), "");
}
