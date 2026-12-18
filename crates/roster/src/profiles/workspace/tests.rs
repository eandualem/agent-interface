use super::*;
use crate::profiles::secrets::tests::served;
use serde_json::json;
use std::collections::BTreeMap;

fn fixture(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn each_machines_root_reads_and_the_starting_folder_of_an_older_core_is_unsupported() {
    let (connection, server) = served(vec![
        (
            200,
            fixture(include_str!("fixtures/profile-workspace-roots.json")),
        ),
        (
            200,
            json!({"key": "shells.default_directory", "value": "~/work"}),
        ),
        (
            404,
            json!({"detail": {"code": "not_found", "message": "Unknown setting"}}),
        ),
    ]);
    let roots = connection.workspace_roots().unwrap();
    assert_eq!((roots.revision, roots.workspace_mode), (2, Mode::Dedicated));
    let here = roots.on("machine-1").unwrap();
    assert_eq!(here.root.as_deref(), Some("/Users/owner/ws"));
    assert_eq!(here.reason, Some(Required::SecondProfile));
    // A machine joined later has no root yet, and none Core can propose.
    let other = roots.on("machine-2").unwrap();
    assert!(other.root_required && other.root.is_none() && other.suggested_root.is_none());
    assert_eq!(other.reason, Some(Required::SecondMachine));
    assert!(roots.on("machine-3").is_none());
    assert_eq!(connection.terminal_directory(), Ok("~/work".into()));
    assert_eq!(connection.terminal_directory(), Err(Error::Unsupported));
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("GET /api/profile/workspace-roots HTTP/1.1\r\n"));
    assert!(requests[2].starts_with("GET /api/config/shells.default_directory HTTP/1.1\r\n"));
}

#[test]
fn a_root_is_checked_then_set_with_an_answer_for_each_conflict() {
    let (connection, server) = served(vec![
        (
            200,
            fixture(include_str!("fixtures/workspace-root-preflight.json")),
        ),
        (
            200,
            fixture(include_str!("fixtures/profile-workspace-roots.json")),
        ),
        (
            409,
            json!({"detail": {"code": "preflight_stale",
                "message": "the profile changed since this root was checked", "revision": 3}}),
        ),
    ]);
    let check = connection
        .check_workspace_root("machine-1", " /Users/owner/ws ")
        .unwrap();
    assert!(!check.ok);
    assert_eq!(
        check.directory,
        Some(Directory {
            exists: true,
            creatable: true
        })
    );
    assert_eq!(
        check
            .conflicts
            .iter()
            .map(|conflict| (conflict.kind, conflict.resolutions.as_slice()))
            .collect::<Vec<_>>(),
        [
            (
                ConflictKind::Agent,
                &[Resolution::Forget, Resolution::AdjustRoot][..]
            ),
            (
                ConflictKind::Grant,
                &[
                    Resolution::UpgradeExternalReadOnly,
                    Resolution::Forget,
                    Resolution::AdjustRoot
                ][..]
            ),
            (
                ConflictKind::Setting,
                &[Resolution::OmitSetting, Resolution::AdjustRoot][..]
            ),
        ]
    );
    assert_eq!(
        check.overlaps[0].root.as_deref(),
        Some("/Users/owner/ws/other")
    );

    // Each conflict is answered with the first answer Core takes for it.
    let answers: BTreeMap<String, Resolution> = check
        .conflicts
        .iter()
        .map(|conflict| (conflict.id.clone(), conflict.resolutions[0]))
        .collect();
    let set = connection
        .set_workspace_root("machine-1", "/Users/owner/ws", check.revision, &answers)
        .unwrap();
    assert_eq!(
        set.on("machine-1").unwrap().root.as_deref(),
        Some("/Users/owner/ws")
    );
    // A profile that changed since the check refuses, by a code to check again on.
    match connection.set_workspace_root("machine-1", "/Users/owner/ws", 2, &answers) {
        Err(Failure::Refused(refusal)) => assert_eq!(refusal.code, PREFLIGHT_STALE),
        other => panic!("expected a refusal, got {other:?}"),
    }
    // Choosing another root is done here: it is never sent as an answer.
    let adjust = BTreeMap::from([("agent:scout".to_owned(), Resolution::AdjustRoot)]);
    assert_eq!(
        connection.set_workspace_root("machine-1", "/Users/owner/ws", 2, &adjust),
        Err(Failure::Connection(Error::Invalid))
    );

    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("POST /api/profile/workspace-roots/preflight HTTP/1.1\r\n"));
    assert!(requests[1].ends_with(r#"{"machine_id":"machine-1","root":"/Users/owner/ws"}"#));
    assert!(requests[2].starts_with("POST /api/profile/workspace-roots HTTP/1.1\r\n"));
    let sent: serde_json::Value =
        serde_json::from_str(requests[2].rsplit_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(
        sent,
        fixture(include_str!("fixtures/workspace-root-apply.json"))
    );
    assert_eq!(requests.len(), 4);
}

#[test]
fn a_folder_is_put_an_empty_one_resets_and_a_refusal_keeps_its_message() {
    let (connection, server) = served(vec![
        (
            200,
            json!({"key": "shells.default_directory", "value": "/srv/work"}),
        ),
        (
            200,
            json!({"key": "shells.default_directory", "value": "", "default": true}),
        ),
        (
            400,
            json!({"detail": {"code": "invalid_request",
                "message": "expected an absolute directory path, or an empty string"}}),
        ),
    ]);
    assert_eq!(
        connection.set_terminal_directory(" /srv/work "),
        Ok("/srv/work".into())
    );
    assert_eq!(connection.set_terminal_directory("  "), Ok(String::new()));
    match connection.set_terminal_directory("work") {
        Err(Failure::Refused(refusal)) => assert_eq!(
            refusal.message,
            "expected an absolute directory path, or an empty string"
        ),
        other => panic!("expected a refusal, got {other:?}"),
    }
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("PUT /api/config/shells.default_directory HTTP/1.1\r\n"));
    assert!(requests[1].ends_with(r#"{"value":"/srv/work"}"#));
    assert!(requests[2].starts_with("DELETE /api/config/shells.default_directory HTTP/1.1\r\n"));
}

#[test]
fn a_profile_goes_back_to_flexible_or_keeps_cores_refusal() {
    let (connection, server) = served(vec![
        (
            200,
            json!({"revision": 3, "workspace_mode": "flexible", "roots": [{
                "machine_id": "machine-1", "root": null, "updated_at": null,
                "root_required": false, "reason": null, "suggested_root": null,
            }]}),
        ),
        (
            409,
            json!({"detail": {"code": "dedicated_root_required",
                "message": "machine studio requires the profile's Dedicated Workspace Root, so the profile cannot return to Flexible mode: nothing was changed",
                "profile": "0f3c9a1e77b2",
                "machine_id": "0707070707070707070707070707070707070707070707070707070707070707",
                "machine_name": "studio"}}),
        ),
    ]);
    let roots = connection.use_flexible_workspaces().unwrap();
    assert_eq!(roots.workspace_mode, Mode::Flexible);
    assert!(roots.on("machine-1").unwrap().root.is_none());
    match connection.use_flexible_workspaces() {
        Err(Failure::Refused(refusal)) => assert_eq!(refusal.code, "dedicated_root_required"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("PUT /api/profile/workspace-roots HTTP/1.1\r\n"));
    let sent: serde_json::Value =
        serde_json::from_str(requests[1].rsplit_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(
        sent,
        fixture(include_str!("fixtures/profile-workspace-root.json"))
    );
}
