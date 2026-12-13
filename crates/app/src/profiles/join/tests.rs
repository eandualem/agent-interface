use super::*;
use agent_interface_roster::profiles::setup::join::Start;
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt};

const JOIN: &str = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f72";
const HOME: &str = "8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e1f2a";

/// A `agent-interface` that records each request and answers with `answer`, exiting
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
        "schema_version": 4, "request_id": JOIN, "seq": 3, "type": "result",
        "action": action, "status": status, "code": code, "message": "",
        "data": data, "completed_steps": ["preflight", "service"],
        "retry": retry,
    })
    .to_string()
}

fn join(client: &Client) -> Join {
    let start = Start::Headless {
        profile_id: "1a2b3c4d5e6f".into(),
        home: HOME.into(),
        addresses: Vec::new(),
    };
    Join::new(client, Request::join(JOIN, &start).unwrap())
}

#[test]
fn an_exit_that_contradicts_the_result_is_not_trusted() {
    let line = result(
        "join_profile",
        "completed",
        "joined",
        "none",
        json!({"core_dir": "/b", "profile": null, "service_state": "running", "health": "ok"}),
    );
    let (_dir, client) = stub(&line, 1);
    assert!(matches!(
        join(&client).run(Action::Join, &|| true, &mut |_| {}),
        Err(Error::CommandFailed)
    ));
}
