use super::*;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt};

/// `profile_id` as the Rust service lists it while serving it.
fn entry(profile_id: &str) -> Value {
    json!({
        "state": "serving", "protocol_version": 2, "profile_id": profile_id,
        "display_name": "Work", "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38"}, "socket": "/run/profile/api.sock",
        "tmux_socket": "/run/profile/tmux.sock", "credential_reference": {"type": "socket"}
    })
}

/// A disposable temporary directory holding an executable `provider` script, a
/// `Client` pointed at it, and a sibling journal path.
pub(super) struct Stub {
    pub(super) root: tempfile::TempDir,
    pub(super) client: Client,
    pub(super) journal: PathBuf,
}

impl Stub {
    pub(super) fn new(script: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().canonicalize().unwrap();
        let executable = directory.join("provider");
        // Executing a file that any process holds open for writing fails on Linux
        // with ETXTBSY, and a child another test thread forks while this one writes
        // inherits the descriptor. So `cp` writes the executed file, in its own
        // process, and this process never opens it for writing.
        let source = directory.join("provider.sh");
        fs::write(&source, format!("#!/bin/sh\n{script}\n")).unwrap();
        let copied = std::process::Command::new("/bin/cp")
            .arg(&source)
            .arg(&executable)
            .status()
            .unwrap();
        assert!(copied.success());
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let client = Client {
            executable,
            directory: directory.clone(),
            environment: vec![
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("HOME".into(), directory.as_os_str().into()),
                ("ROOT".into(), directory.as_os_str().into()),
                ("CAPTURE".into(), directory.join("calls").into_os_string()),
            ],
            test_machine_id: Some("test-machine-default".into()),
        };
        let journal = directory.join("journal");
        Self {
            root,
            client,
            journal,
        }
    }

    pub(super) fn calls(&self) -> String {
        fs::read_to_string(self.root.path().join("calls")).unwrap_or_default()
    }
}

pub(super) fn stub(script: &str) -> (tempfile::TempDir, Client) {
    let stub = Stub::new(script);
    (stub.root, stub.client)
}

#[test]
fn discovery_only_lists_and_shows_records_without_connecting_or_mutating() {
    let list = json!({"profiles": [entry("profile-a")]});
    let ready = entry("profile-a");
    let failed = json!({"state": "failed", "profile_id": "-opaque;id", "display_name": "Work",
        "code": "start_failed", "reason": "The profile's folder cannot be read."});
    let script = format!(
        r#"
printf '%s\n' "$*" >> "$CAPTURE"
case "$*" in
  'profiles list --json') /bin/cat <<'FIXTURE'
{list}
FIXTURE
;;
  'profiles show --json -- profile-a') /bin/cat <<'FIXTURE'
{ready}
FIXTURE
;;
  'profiles show --json -- -opaque;id') /bin/cat <<'FIXTURE'
{failed}
FIXTURE
;;
  *) exit 9;;
esac
"#
    );
    let (directory, client) = stub(&script);
    let items = client.list(&|| true).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].profile_id, "profile-a");
    let profile = client.show("profile-a", &|| true).unwrap();
    assert_eq!(profile.item().state, profiles::State::Ready);
    let failed = client.show("-opaque;id", &|| true).unwrap();
    assert_eq!(failed.item().state, profiles::State::Failed);
    assert_eq!(
        failed.item().reason.as_deref(),
        Some("The profile's folder cannot be read.")
    );
    assert_eq!(
        fs::read_to_string(directory.path().join("calls")).unwrap(),
        "profiles list --json\nprofiles show --json -- profile-a\nprofiles show --json -- -opaque;id\n"
    );
    // The entry points at nonexistent example paths. Showing it succeeds
    // because discovery never connects.
}

#[test]
fn discovery_rejects_wrong_profiles_and_invalid_or_oversized_output() {
    let ready = entry("profile-a");
    let (_directory, client) = stub(&format!("/bin/cat <<'FIXTURE'\n{ready}\nFIXTURE"));
    let shown = client.show("another-profile", &|| true);
    assert!(
        matches!(shown, Err(Error::Profile(profiles::Error::BindingMismatch))),
        "{shown:?}"
    );
    assert!(matches!(client.show("", &|| true), Err(Error::Invalid)));
    assert!(matches!(
        client.show("two words", &|| true),
        Err(Error::Invalid)
    ));
    let mut later = entry("profile-a");
    later["protocol_version"] = json!(3);
    let later = json!({"profiles": [later]});
    let (_directory, client) = stub(&format!("/bin/cat <<'FIXTURE'\n{later}\nFIXTURE"));
    assert!(matches!(
        client.list(&|| true),
        Err(Error::Profile(profiles::Error::Unsupported))
    ));
    let (_directory, client) = stub("printf '{broken'");
    assert!(matches!(
        client.list(&|| true),
        Err(Error::Profile(profiles::Error::Invalid))
    ));
    let (_directory, client) = stub(&format!("/usr/bin/head -c {} /dev/zero", OUTPUT_LIMIT + 1));
    assert!(matches!(client.list(&|| true), Err(Error::TooLarge)));
    assert!(matches!(
        Client::new("relative-provider".into(), "/bin".into()),
        Err(Error::Invalid)
    ));
}

#[test]
fn an_unbounded_writer_hits_the_pipe_collection_limit() {
    let (_directory, client) = stub("exec /usr/bin/yes fixture");
    assert_eq!(
        client.read(
            &["profiles", "list", "--json"],
            &|| true,
            Duration::from_secs(5)
        ),
        Err(Error::TooLarge)
    );
}

#[test]
fn large_stdin_streams_nonblocking_with_stdout_drain_refusal_and_cancellation() {
    // 512 KiB exceeds OS pipe capacity while staying within OUTPUT_LIMIT so
    // echoing stdin back proves concurrent stdin/stdout progress and prompt EOF.
    let payload: Vec<u8> = (0..512 * 1024).map(|i| b'a' + (i % 26) as u8).collect();
    let (_dir, echo) = stub("exec cat");
    let echoed = echo
        .output(
            &["echo"],
            Some(&payload),
            &|| true,
            Duration::from_secs(5),
            true,
        )
        .unwrap();
    assert_eq!(echoed.0, Some(0));
    assert_eq!(echoed.1, payload);

    // Larger than any 1 MiB pipe buffer so unread stdin guarantees early EPIPE / partial write.
    let large = vec![b'x'; 1024 * 1024 + 65_536];

    // Early EPIPE on stdin preserves a failing exit and its stdout refusal body.
    let (_dir, refuse) = stub(
        r#"exec 0<&-
printf '{"detail":{"code":"invalid_code","message":"Bad code"}}\n'
exit 1"#,
    );
    let refused = refuse.pro(&["login", "complete"], Some(&large), &|| true);
    assert_eq!(
        refused,
        Err(ProFailure::Refused(pro::Refusal {
            code: pro::Code::InvalidCode,
            feature: None,
            message: Some("Bad code".into()),
        }))
    );

    // Exiting 0 without reading all of stdin must never report success.
    let (_dir, ignore) = stub("exec 0<&-\nprintf 'ok\\n'\nexit 0");
    assert_eq!(
        ignore.output(
            &["ignore"],
            Some(&large),
            &|| true,
            Duration::from_secs(5),
            true
        ),
        Err(Error::CommandFailed)
    );

    // Timeout and cancellation both work even when the child never reads stdin.
    let (_dir, hang) = stub("exec sleep 30");
    assert_eq!(
        hang.output(
            &["hang"],
            Some(&large),
            &|| true,
            Duration::from_millis(80),
            true
        ),
        Err(Error::TimedOut)
    );
    let checks = std::cell::Cell::new(0usize);
    assert_eq!(
        hang.output(
            &["hang"],
            Some(&large),
            &|| {
                let n = checks.get();
                checks.set(n + 1);
                n < 3
            },
            Duration::from_secs(5),
            true
        ),
        Err(Error::Cancelled)
    );
}

/// A first agent `name` of the profile `profile_id`, which the Rust service
/// serves, under `request_id`, with the choices of the service's
/// first-agent fixture.
pub(super) fn first_agent(
    request_id: &str,
    profile_id: &str,
    name: &str,
) -> profiles::setup::Prepared {
    use profiles::setup::{Agent, Brief, Mode, Prepared};
    let entry = json!({
        "state": "serving", "protocol_version": 2, "core_version": "0.2.0",
        "profile_id": profile_id, "display_name": "Work",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"}, "home": true,
        "socket": "/run/profile/api.sock", "tmux_socket": "/run/profile/tmux.sock",
        "credential_reference": {"type": "socket"}
    });
    let profile = Profile::parse(&serde_json::to_vec(&entry).unwrap()).unwrap();
    let agent = Agent {
        name: name.into(),
        directory: "/home/user/projects/site".into(),
        create_directory: true,
        runtime: "codex".into(),
        model: None,
        brief: Brief::Template {
            template: "orchestrator-v1".into(),
        },
        orchestrator: false,
        mode: Mode::Sandboxed,
    };
    Prepared::first_agent(request_id, &profile, agent, true).unwrap()
}
/// The `n`th request ID, of the form the service takes.
pub(super) fn request(n: u8) -> String {
    format!("019a8f3f1a2b7c3d8e4f5a6b7c8d9e{n:02x}")
}
/// The ready result of the agent `guide`, built in the roster crate from the
/// setup guide, for `request_id`.
pub(super) fn ready(request_id: &str) -> Value {
    let mut value: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../roster/src/profiles/setup/fixtures/first-agent-result.json"
    )))
    .unwrap();
    value["request_id"] = request_id.into();
    value
}
/// A result of `action` for `request_id`, with no data.
pub(super) fn answer(
    request_id: &str,
    action: &str,
    status: &str,
    code: &str,
    retry: &str,
) -> Value {
    json!({"schema_version": 4, "request_id": request_id, "seq": 1, "type": "result",
        "action": action, "status": status, "code": code, "message": "", "data": {},
        "completed_steps": [], "retry": retry})
}
/// The setup guide's one answer that confirms a cancellation.
pub(super) fn cancelled(request_id: &str) -> Value {
    let mut value = answer(
        request_id,
        "cancel_first_agent",
        "completed",
        "request_cancelled",
        "new_request",
    );
    value["data"] = json!({"cancelled_request_id": request_id, "can_start_new_request": true});
    value
}
/// A completed step, as the command prints it once the profile answered.
pub(super) fn step(request_id: &str, seq: u64, step: &str) -> Value {
    json!({"schema_version": 4, "request_id": request_id, "seq": seq, "type": "step",
        "step": step, "status": "completed"})
}
