use super::Availability::{self, *};
use crate::profiles::tests::Stub;
use serde_json::json;
use std::time::{Duration, Instant};

fn check(version: &str, status: &str) -> Availability {
    let stub = Stub::new(&format!(
        r#"case "$*" in
  --version) echo 'agent-interface {version}' ;;
  'upgrade --machine --status --json') {status} ;;
  *) exit 9 ;;
esac"#
    ));
    stub.client
        .with_core_dir(stub.root.path())
        .service_availability(&|| true)
}

#[test]
fn an_upgrade_including_an_unfamiliar_phase_blocks_start_until_it_ends() {
    for (phase, expected) in [
        ("holding", Updating),
        ("verifying", Updating),
        ("moving", Updating),
        ("done", Stopped),
        ("failed", Stopped),
        ("rolled_back", Stopped),
    ] {
        let record = json!({"upgrade": {
            "id": "019b5a00-0000-7000-8000-000000000001", "phase": phase,
            "from_version": "0.5.9", "to_version": "0.5.10",
            "started_at": "2026-12-26T07:40:00Z", "ended_at": null, "reason": null
        }});
        assert_eq!(
            check("0.5.10", &format!("echo '{record}'")),
            expected,
            "{phase}"
        );
    }
}

#[test]
fn only_explicit_no_upgrade_from_a_supported_command_permits_start() {
    let none = r#"echo '{"upgrade":null}'"#;
    assert_eq!(check("0.5.9", none), Stopped);
    for older in ["0.5.8", "0.5.9-rc.1"] {
        assert_eq!(check(older, none), TooOld(older.into()));
    }
    assert_eq!(check("0.5.8", "exit 1"), TooOld("0.5.8".into()));
    let updating = r#"echo '{"upgrade":{"id":"upgrade","phase":"swapping","from_version":"0.5.8","to_version":"0.5.9"}}'"#;
    assert_eq!(check("0.5.8", updating), Updating);
    assert_eq!(check("unknown", none), Unknown);
    for unreadable in [
        "exit 1",
        "echo '{}'",
        "echo broken",
        r#"echo '{"upgrade":{}}'"#,
    ] {
        assert_eq!(check("0.5.10", unreadable), Unknown);
    }
}

#[test]
fn a_silent_upgrade_command_times_out_without_offering_start() {
    let began = Instant::now();
    assert_eq!(check("0.5.10", "exec sleep 60"), Unknown);
    assert!(began.elapsed() < Duration::from_secs(15));
}

#[test]
fn version_and_upgrade_share_one_deadline() {
    let stub = Stub::new(
        r#"sleep 3
case "$1" in
  --version) echo 'agent-interface 0.5.10' ;;
  upgrade) echo '{"upgrade":null}' ;;
esac"#,
    );
    let client = stub.client.with_core_dir(stub.root.path());
    assert_eq!(client.service_availability(&|| true), Unknown);
}

#[test]
fn losing_interest_during_version_cancels_the_probe() {
    let stub = Stub::new(
        r#"touch reading
exec sleep 60"#,
    );
    let client = stub.client.with_core_dir(stub.root.path());
    let reading = stub.root.path().join("reading");
    let began = Instant::now();
    assert_eq!(client.service_availability(&|| !reading.exists()), Unknown);
    assert!(reading.exists());
    assert!(began.elapsed() < Duration::from_secs(4));
}
