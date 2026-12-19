use super::*;
use crate::profiles::secrets::tests::served;
use serde_json::json;

fn fixture(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn a_machines_settings_read_with_what_it_said_of_each_folder() {
    let mut partial = fixture(include_str!("fixtures/machine-settings.json"));
    partial.as_object_mut().unwrap().remove("writable_dirs");
    let (connection, server) = served(vec![
        (200, fixture(include_str!("fixtures/machine-settings.json"))),
        (
            200,
            fixture(include_str!("fixtures/machine-settings-unverified.json")),
        ),
        (200, fixture(include_str!("fixtures/machine-settings.json"))),
        (200, partial),
        (404, json!({"detail": "Not Found"})),
        (
            404,
            json!({"detail": {"code": "not_found", "message": "unknown machine \"machine-9\""}}),
        ),
    ]);
    let here = connection.machine_settings("machine-1").unwrap();
    assert_eq!((here.revision, here.editable), (3, true));
    assert_eq!(
        here.toolchains.custom,
        ["/opt/homebrew/bin", "~/.cargo/bin"]
    );
    // The folders the machine found, and which of them are off.
    assert_eq!(
        here.toolchains
            .detected
            .iter()
            .map(|folder| (folder.path.as_str(), folder.label.as_str(), folder.enabled))
            .collect::<Vec<_>>(),
        [
            ("/opt/homebrew/Cellar/gh/2.102.0", "gh", true),
            ("/opt/tools/bin", "git, git-lfs", false),
        ]
    );
    assert_eq!(here.toolchains.disabled, ["/opt/tools/bin"]);
    assert_eq!(here.toolchains.unverified, None);
    assert_eq!(here.shell_directory, None);
    assert_eq!(
        here.writable_dirs
            .iter()
            .map(|folder| (
                folder.path.as_str(),
                folder.validation.state,
                folder.validation.reason
            ))
            .collect::<Vec<_>>(),
        [
            ("/Users/owner/ws/shared-cache", Checked::Ok, None),
            ("~/.cache/uv", Checked::Refused, Some(Reason::OutsideRoot)),
        ]
    );
    // A machine Core can't reach still answers, its folders unchecked.
    let away = connection.machine_settings("machine-2").unwrap();
    assert!(!away.editable && away.toolchains.custom.is_empty());
    // What it finds is not known, and what was turned off is kept.
    assert!(away.toolchains.detected.is_empty());
    assert_eq!(away.toolchains.unverified, Some(Reason::MachineOffline));
    assert_eq!(away.toolchains.disabled, ["/opt/tools/bin"]);
    assert_eq!(away.shell_directory.as_deref(), Some("~/projects"));
    assert_eq!(
        away.writable_dirs[0].validation,
        Validation {
            state: Checked::Unverified,
            reason: Some(Reason::MachineOffline),
        }
    );
    // Another machine's settings, or ones with a part left out, are not
    // settings to draw a change up from.
    for asked in ["machine-2", "machine-1"] {
        assert_eq!(
            connection.machine_settings(asked),
            Err(Unread::Connection(Error::Invalid)),
            "{asked}"
        );
    }
    // An older Core has no such route; this one knows no such machine.
    assert_eq!(
        connection.machine_settings("machine-1"),
        Err(Unread::Connection(Error::Unsupported))
    );
    assert_eq!(
        connection.machine_settings("machine-9"),
        Err(Unread::NotMember)
    );
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("GET /api/config/machines/machine-1 HTTP/1.1\r\n"));
}

#[test]
fn a_change_names_its_revision_and_keeps_why_core_did_not_make_it() {
    let (connection, server) = served(vec![
        (200, fixture(include_str!("fixtures/machine-settings.json"))),
        (
            409,
            fixture(include_str!("fixtures/error-machine-settings-stale.json")),
        ),
        (
            422,
            fixture(include_str!(
                "fixtures/error-machine-settings-folder-refused.json"
            )),
        ),
        (
            503,
            fixture(include_str!(
                "fixtures/error-machine-settings-unverified.json"
            )),
        ),
        (409, json!({"detail": {"code": "stale_revision"}})),
    ]);
    // What Core holds, changed in two places, is the body Core documents.
    let held: Settings =
        serde_json::from_str(include_str!("fixtures/machine-settings.json")).unwrap();
    let mut change = held.change();
    change.toolchains.custom.truncate(1);
    change.writable_dirs.truncate(1);
    change.shell_directory = Some("~/projects".into());
    assert_eq!(
        serde_json::to_value(&change).unwrap(),
        fixture(include_str!("fixtures/machine-settings-change.json"))
    );
    // The OpenCode choice is sent only when it is the change: left out,
    // Core keeps what it holds.
    let mut opted = held.change();
    assert_eq!(
        serde_json::to_value(&opted)
            .unwrap()
            .get("opencode_unconfined"),
        None
    );
    opted.opencode_unconfined = Some(true);
    assert_eq!(
        serde_json::to_value(&opted).unwrap()["opencode_unconfined"],
        json!(true)
    );
    // Core always says how it stands: settings without it are not read.
    assert!(!held.opencode_unconfined);
    let mut silent = fixture(include_str!("fixtures/machine-settings.json"));
    silent
        .as_object_mut()
        .unwrap()
        .remove("opencode_unconfined");
    assert!(serde_json::from_value::<Settings>(silent).is_err());
    assert_eq!(
        connection.set_machine_settings("machine-1", &change),
        Ok(held)
    );
    // Changed since it was read: the settings Core holds now come with it.
    match connection.set_machine_settings("machine-1", &change) {
        Err(Failure::Stale(Some(current))) => {
            assert_eq!(current.revision, 4);
            assert_eq!(current.toolchains.custom, ["/opt/homebrew/bin"]);
        }
        other => panic!("expected the settings Core holds, got {other:?}"),
    }
    match connection.set_machine_settings("machine-1", &change) {
        Err(Failure::Refused(refusal)) => {
            assert_eq!(refusal.code, "invalid_request");
            assert_eq!(refusal.path.as_deref(), Some("~/.cache/uv"));
            assert_eq!(refusal.reason, Some(Reason::OutsideRoot));
            assert!(refusal.message.contains("lies outside"));
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    match connection.set_machine_settings("machine-2", &change) {
        Err(Failure::Refused(refusal)) => {
            assert_eq!(refusal.code, "machine_unreachable");
            assert_eq!(refusal.reason, Some(Reason::PeerTooOld));
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    // Stale without settings that can be read is still stale.
    assert_eq!(
        connection.set_machine_settings("machine-1", &change),
        Err(Failure::Stale(None))
    );
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("PUT /api/config/machines/machine-1 HTTP/1.1\r\n"));
    let sent: serde_json::Value =
        serde_json::from_str(requests[1].rsplit_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(
        sent,
        fixture(include_str!("fixtures/machine-settings-change.json"))
    );
}
