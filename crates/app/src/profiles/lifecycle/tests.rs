use super::*;
use crate::profiles::tests::stub;
use profiles::operations::Status;
use serde_json::Value;
use std::fs;

/// The service's answer to a create, as its `machine-profile-created`
/// fixture has it.
fn entry(name: &str) -> Value {
    serde_json::json!({
        "state": "serving", "protocol_version": 2, "core_version": "0.2.0",
        "profile_id": "0a1b2c3d4e5f", "display_name": name,
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"}, "home": true,
        "socket": "/home/user/.local/share/agent-interface-core/profiles/0a1b2c3d4e5f/api.sock",
        "tmux_socket": "/home/user/.local/share/agent-interface-core/profiles/0a1b2c3d4e5f/tmux.sock",
        "credential_reference": {"type": "socket"}
    })
}
fn create() -> Prepared {
    Prepared::create("operation-create-a", "Work").unwrap()
}

#[test]
fn a_timeout_then_asking_again_resolves_the_original_request() {
    let (dir, client) = stub(&format!(
        r#"
printf '%s\n' "$2" >> "$CAPTURE"
if [ ! -f "$CAPTURE.once" ]; then : > "$CAPTURE.once"; exec /bin/sleep 5; fi
/bin/cat <<'FIXTURE'
{}
FIXTURE
"#,
        entry("Work")
    ));
    let mut operation = Operation::new(&client, create());
    let original = operation.request_bytes().to_vec();
    assert_eq!(
        operation.submit(&|| true, Duration::from_secs(2), false),
        Err(Error::TimedOut)
    );
    assert_eq!(operation.request_bytes(), original);
    assert_eq!(operation.retry(&|| true).unwrap().status, Status::Succeeded);
    assert_eq!(
        fs::read_to_string(dir.path().join("calls")).unwrap(),
        "create\ncreate\n"
    );
}

#[test]
fn service_descendants_do_not_hold_receipt_open_or_get_killed() {
    let success = entry("Work");
    let (dir, client) = stub(&format!(
        r#"
/bin/sh -c '/bin/sleep 0.2; printf "service output\n"; printf alive > "$CAPTURE.alive"; exec /bin/sleep 10' &
printf '%s' "$!" > "$CAPTURE.pid"
/bin/cat <<'FIXTURE'
{success}
FIXTURE
"#
    ));
    let started = Instant::now();
    let mut operation = Operation::new(&client, create());
    let result = operation.submit(&|| true, Duration::from_secs(2), false);
    let pid: i32 = fs::read_to_string(dir.path().join("calls.pid"))
        .unwrap()
        .parse()
        .unwrap();
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while !dir.path().join("calls.alive").exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let wrote_after_return = dir.path().join("calls.alive").exists();
    let alive = rustix::process::test_kill_process(pid);
    // Fixture owns this disposable child; always clean it before assertions.
    let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    assert!(alive.is_ok());
    assert!(
        wrote_after_return,
        "service must survive writing after receipt completion"
    );
    assert_eq!(result.unwrap().status, Status::Succeeded);
    assert!(started.elapsed() < Duration::from_secs(2));
}
