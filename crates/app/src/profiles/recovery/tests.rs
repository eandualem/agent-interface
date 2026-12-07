use super::*;
use crate::profiles::{Client, lifecycle::Operation};
use agent_interface_roster::profiles::operations;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt};

fn create() -> operations::Prepared {
    operations::Prepared::create("operation-create-a", "Work").unwrap()
}
fn client() -> (tempfile::TempDir, Client) {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("provider");
    fs::write(&exe, "#!/bin/sh\nprintf invoked > \"$CALLS\"\nexit 9\n").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    let mut client = Client::new(exe, "/usr/bin:/bin".into()).unwrap();
    assert_eq!(client.directory, std::env::current_dir().unwrap());
    client
        .environment
        .push(("CALLS".into(), dir.path().join("calls").into_os_string()));
    client.environment.push((
        "PRIVATE_CANARY".into(),
        "fixture-private-environment-value".into(),
    ));
    (dir, client)
}

#[test]
fn malformed_and_oversized_capsules_are_rejected() {
    let (_dir, client) = client();
    let checkpoint = Operation::new(&client, create()).checkpoint().unwrap();
    for (key, value) in [
        ("version", json!(2)),
        ("kind", json!("unknown")),
        ("extra", json!(true)),
        ("state", json!("{}")),
    ] {
        let mut invalid: Value = serde_json::from_slice(&checkpoint).unwrap();
        invalid[key] = value;
        assert!(Operation::restore(&client, &serde_json::to_vec(&invalid).unwrap()).is_err());
    }
    assert!(matches!(
        Operation::restore(&client, &vec![b' '; LIMIT + 1]),
        Err(Error::TooLarge)
    ));
    assert!(matches!(
        Operation::restore(&client, b"[]"),
        Err(Error::Invalid)
    ));
}
