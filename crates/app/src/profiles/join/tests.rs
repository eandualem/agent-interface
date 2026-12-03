use super::*;
use agent_interface_roster::profiles::setup::join::Start;
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt};

const JOIN: &str = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f72";
const HOME: &str = "8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e1f2a";

/// A `backbone` that records each request and answers with `answer`, exiting
/// with `exit`.
fn stub(answer: &str, exit: i32) -> (tempfile::TempDir, Client) {
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("provider");
    fs::write(
        &executable,
        format!(
            "#!/bin/sh\ntest \"$1\" = setup && test \"$2\" = --file && test \"$4\" = --jsonl || exit 8\n/bin/cat \"$3\" >> \"$CAPTURE\"\n/bin/cat <<'FIXTURE'\n{answer}\nFIXTURE\nexit {exit}\n"
        ),
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let mut client = Client::new(executable, "/usr/bin:/bin".into()).unwrap();
    client
        .environment
        .push(("CAPTURE".into(), dir.path().join("sent").into_os_string()));
    (dir, client)
}

fn result(action: &str, status: &str, code: &str, retry: &str, data: serde_json::Value) -> String {
    json!({
        "schema_version": 3, "request_id": JOIN, "seq": 3, "type": "result",
        "action": action, "status": status, "code": code, "message": "",
        "data": data, "completed_steps": ["preflight", "service"],
        "retry": retry,
    })
    .to_string()
}

fn join(client: &Client) -> Join {
    let start = Start::Number {
        profile_id: "1a2b3c4d5e6f".into(),
        home: HOME.into(),
    };
    Join::new(client, Request::join(JOIN, &start).unwrap())
}

#[test]
fn a_join_waits_for_its_number_with_exit_three() {
    let pending = json!({
        "join_id": JOIN, "profile_id": "1a2b3c4d5e6f", "profile_name": "Team",
        "number": "042137", "exchange": "019a8f3e7c2b7d4e9a1f2b3c4d5e6f90",
        "expires_at": "2026-11-17T12:05:00Z",
    });
    let line = result(
        "join_profile",
        "action_required",
        "confirmation_required",
        "same_request",
        pending,
    );
    let (dir, client) = stub(&line, 3);
    let event = join(&client)
        .run(Action::Join, &|| true, &mut |_| {})
        .unwrap();
    let Some(Outcome::ConfirmNumber(pending)) = event.outcome else {
        panic!("no number to confirm");
    };
    assert_eq!(pending.number, "042137");
    let sent = fs::read_to_string(dir.path().join("sent")).unwrap();
    assert!(sent.contains("\"action\":\"join_profile\""));
}

#[test]
fn an_exit_that_contradicts_the_result_is_not_trusted() {
    let line = result(
        "join_profile",
        "completed",
        "joined",
        "none",
        json!({"backbone_dir": "/b", "profile": null, "service_state": "running", "health": "ok"}),
    );
    let (_dir, client) = stub(&line, 1);
    assert!(matches!(
        join(&client).run(Action::Join, &|| true, &mut |_| {}),
        Err(Error::CommandFailed)
    ));
}

#[test]
fn the_cancellation_sends_the_same_request_id() {
    let data = json!({"cancelled_request_id": JOIN, "can_start_new_request": true});
    let line = result(
        "cancel_join_profile",
        "completed",
        "join_cancelled",
        "new_request",
        data,
    );
    let (dir, client) = stub(&line, 0);
    let event = join(&client)
        .run(Action::Cancel, &|| true, &mut |_| {})
        .unwrap();
    assert_eq!(event.outcome, Some(Outcome::Cancelled));
    let sent: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.path().join("sent")).unwrap()).unwrap();
    assert_eq!(sent["action"], "cancel_join_profile");
    assert_eq!(sent["request_id"], JOIN);
}

#[test]
fn finds_the_profiles_open_for_joining() {
    let id = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f73";
    let line = json!({
        "schema_version": 3, "request_id": id, "seq": 1, "type": "result",
        "action": "discover_profiles", "status": "completed", "code": "discovered",
        "message": "", "retry": "same_request", "completed_steps": ["discover"],
        "data": {"profiles": [{"profile_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d", "profile_name": "Team", "home": HOME, "addresses": []}]},
    })
    .to_string();
    let (_dir, client) = stub(&line, 0);
    let profiles = client.discover(id, &|| true).unwrap();
    assert_eq!(profiles.len(), 1);
    assert_eq!(profiles[0].profile_name, "Team");
}

#[test]
fn the_machine_is_the_one_the_environment_names() {
    let (dir, mut client) = stub("", 0);
    client
        .environment
        .push(("BACKBONE_DIR".into(), dir.path().as_os_str().to_owned()));
    let machine = client.machine().unwrap();
    // Its socket is the folder's, whatever the inherited environment said.
    assert_eq!(
        machine,
        agent_interface_roster::joining::Machine::at(dir.path())
    );
}
