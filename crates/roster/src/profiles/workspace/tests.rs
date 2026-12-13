use super::*;
use crate::profiles::secrets::tests::served;
use serde_json::json;

#[test]
fn the_root_and_starting_folder_read_and_an_older_core_is_unsupported() {
    let (connection, server) = served(vec![
        (
            200,
            json!({"mode": "dedicated", "machine": "5f2c9e0d1b7a4e38", "root": "/Users/me/agents"}),
        ),
        (
            200,
            json!({"mode": "flexible", "machine": null, "root": null}),
        ),
        (
            200,
            json!({"key": "shells.default_directory", "value": "~/work"}),
        ),
        (
            404,
            json!({"detail": {"code": "not_found", "message": "Unknown setting"}}),
        ),
        (
            404,
            json!({"detail": {"code": "not_found", "message": "Not found"}}),
        ),
    ]);
    assert_eq!(
        connection.workspace_root(),
        Ok(Root {
            mode: Mode::Dedicated,
            machine: Some("5f2c9e0d1b7a4e38".into()),
            root: Some("/Users/me/agents".into()),
        })
    );
    assert_eq!(
        connection
            .workspace_root()
            .map(|root| (root.mode, root.root)),
        Ok((Mode::Flexible, None))
    );
    assert_eq!(connection.terminal_directory(), Ok("~/work".into()));
    assert_eq!(connection.terminal_directory(), Err(Error::Unsupported));
    assert_eq!(connection.workspace_root(), Err(Error::Unsupported));
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("GET /api/profile/workspace-root HTTP/1.1\r\n"));
    assert!(requests[3].starts_with("GET /api/config/shells.default_directory HTTP/1.1\r\n"));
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
