use super::*;
use crate::profiles::tests::stub;
use profiles::operations::Status;
use serde_json::Value;
use std::{fs, path::Path};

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

fn wait_for_file(path: &Path, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while !path.exists() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

impl Operation {
    /// Runs `after_spawn` once the child is wrapped in [`Invocation`] and before
    /// the run deadline starts.
    fn submit_after_spawn(
        &mut self,
        live: &dyn Fn() -> bool,
        after_spawn: impl FnOnce() + 'static,
        timeout: Duration,
        repeat: bool,
    ) -> Result<Receipt, Error> {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                AFTER_SPAWN.with_borrow_mut(|hook| *hook = None);
            }
        }
        let _reset = Reset;
        AFTER_SPAWN.with_borrow_mut(|hook| *hook = Some(Box::new(after_spawn)));
        self.submit(live, timeout, repeat)
    }
}

#[test]
fn a_timeout_then_asking_again_resolves_the_original_request() {
    let (dir, client) = stub(&format!(
        r#"
printf '%s\n' "$*" >> "$CAPTURE"
if [ ! -f "$CAPTURE.once" ]; then : > "$CAPTURE.once"; exec /bin/sleep 30; fi
/bin/cat <<'FIXTURE'
{}
FIXTURE
"#,
        entry("Work")
    ));
    let once = dir.path().join("calls.once");
    let mut operation = Operation::new(&client, create());
    let original = operation.request_bytes().to_vec();
    assert_eq!(
        operation.submit_after_spawn(
            &|| true,
            move || {
                assert!(
                    wait_for_file(&once, Duration::from_secs(15)),
                    "stub did not record first call in time"
                );
            },
            Duration::from_millis(200),
            false,
        ),
        Err(Error::TimedOut)
    );
    assert_eq!(operation.request_bytes(), original);
    assert_eq!(operation.retry(&|| true).unwrap().status, Status::Succeeded);
    let expected =
        "profiles create --starter core-v1 --request-id operation-create-a --json -- Work";
    assert_eq!(
        fs::read_to_string(dir.path().join("calls")).unwrap(),
        format!("{expected}\n{expected}\n")
    );
}

#[test]
fn service_descendants_do_not_hold_receipt_open_or_get_killed() {
    let success = entry("Work");
    let (dir, client) = stub(&format!(
        r#"
/bin/sh -c 'i=0; while [ ! -f "$CAPTURE.proceed" ]; do [ -d "$ROOT" ] && [ "$i" -lt 600 ] || exit 0; /bin/sleep 0.05; i=$((i + 1)); done; printf "service output\n" && printf alive > "$CAPTURE.alive" && exec /bin/sleep 60' &
printf '%s' "$!" > "$CAPTURE.pid.tmp" && /bin/mv "$CAPTURE.pid.tmp" "$CAPTURE.pid"
/bin/cat <<'FIXTURE'
{success}
FIXTURE
"#
    ));
    let pid_file = dir.path().join("calls.pid");
    let proceed_file = dir.path().join("calls.proceed");
    let alive_file = dir.path().join("calls.alive");
    let wait_pid = pid_file.clone();
    let mut operation = Operation::new(&client, create());
    let result = operation.submit_after_spawn(
        &|| true,
        move || {
            assert!(
                wait_for_file(&wait_pid, Duration::from_secs(15)),
                "stub did not record descendant pid in time"
            );
        },
        Duration::from_secs(5),
        false,
    );
    let pid: i32 = fs::read_to_string(&pid_file)
        .unwrap_or_else(|err| panic!("missing descendant pid file ({err}); result={result:?}"))
        .trim()
        .parse()
        .unwrap();
    let pid = rustix::process::Pid::from_raw(pid).unwrap();
    let held_open_until_return = !alive_file.exists();
    let wrote_proceed = fs::write(&proceed_file, b"go");
    let wrote_after_return =
        wrote_proceed.is_ok() && wait_for_file(&alive_file, Duration::from_secs(5));
    let alive = rustix::process::test_kill_process(pid);
    // Fixture owns this disposable child; always clean it before assertions.
    let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
    wrote_proceed.unwrap();
    assert!(
        held_open_until_return,
        "submit must return before descendant finishes"
    );
    assert!(alive.is_ok());
    assert!(
        wrote_after_return,
        "service must survive writing after receipt completion"
    );
    assert_eq!(result.unwrap().status, Status::Succeeded);
}

#[test]
fn a_create_sends_its_root_and_keeps_why_core_refused_over_one() {
    let refused = |detail: Value, prepared: Prepared| {
        let (dir, client) = stub(&format!(
            r#"
printf '%s\n' "$*" >> "$CAPTURE"
/bin/cat <<'FIXTURE'
{}
FIXTURE
exit 1
"#,
            serde_json::json!({ "detail": detail })
        ));
        let receipt = Operation::new(&client, prepared)
            .submit(&|| true, Duration::from_secs(5), false)
            .unwrap();
        assert_eq!(receipt.status, Status::Failed);
        (
            receipt.error_code.unwrap(),
            fs::read_to_string(dir.path().join("calls")).unwrap(),
        )
    };
    let required = |profile: Value| {
        serde_json::json!({
            "code": "dedicated_root_required", "message": "words", "profile": profile,
            "machine_id": "07", "machine_name": "studio",
        })
    };
    let (code, calls) = refused(required(Value::Null), create());
    assert_eq!(code, ROOT_REQUIRED);
    assert!(!calls.contains("--root"));
    assert_eq!(
        refused(required("0f3c9a1e77b2".into()), create()).0,
        OTHER_ROOT_REQUIRED
    );
    let (code, calls) = refused(
        serde_json::json!({"code": "workspace_root_invalid", "message": "words", "field": "root"}),
        create().with_root("/ws/new").unwrap(),
    );
    assert_eq!(code, ROOT_INVALID);
    assert!(calls.contains("--request-id operation-create-a --root /ws/new --json -- Work"));
}
