use super::*;
use crate::profiles::secrets::tests::served;
use serde_json::{Value as Json, json};

/// The service's own fixtures, copied byte for byte.
fn fixture(name: &str) -> Json {
    serde_json::from_str(match name {
        "account-sign-in" => include_str!("fixtures/account-sign-in.json"),
        "account-sign-in-started" => include_str!("fixtures/account-sign-in-started.json"),
        "account-status" => include_str!("fixtures/account-status.json"),
        "account-status-missing" => include_str!("fixtures/account-status-missing.json"),
        "account-status-unavailable" => include_str!("fixtures/account-status-unavailable.json"),
        "account-check" => include_str!("fixtures/account-check.json"),
        "account-check-signed-in" => include_str!("fixtures/account-check-signed-in.json"),
        "account-check-signed-out" => include_str!("fixtures/account-check-signed-out.json"),
        "account-check-unknown" => include_str!("fixtures/account-check-unknown.json"),
        _ => panic!("no fixture {name}"),
    })
    .unwrap()
}

#[test]
fn stored_logins_decode_from_the_services_fixtures() {
    let (connection, server) = served(vec![
        (200, fixture("account-status")),
        (200, fixture("account-status-missing")),
        (200, fixture("account-status-unavailable")),
    ]);
    let stored = |storage, message: Option<&str>| {
        Ok::<_, Failure>(Stored {
            storage,
            message: message.map(str::to_owned),
        })
    };
    assert_eq!(
        connection.stored_login("claude"),
        stored(Storage::Present, None)
    );
    assert_eq!(
        connection.stored_login("codex"),
        stored(Storage::Missing, None)
    );
    let shared = fixture("account-status-unavailable")["message"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        connection.stored_login("antigravity"),
        stored(Storage::Unavailable, Some(shared.as_str()))
    );
    let requests = server.join().unwrap();
    for (request, runtime) in requests[1..].iter().zip(["claude", "codex", "antigravity"]) {
        let line = format!("GET /api/profile/accounts/status?runtime={runtime} HTTP/1.1\r\n");
        assert!(request.starts_with(&line), "{request}");
    }
}

#[test]
fn an_answer_about_another_profile_cli_or_session_is_refused() {
    let mut foreign = fixture("account-status");
    foreign["profile_id"] = json!("9f8e7d6c5b4a");
    let mut other = fixture("account-check-signed-in");
    other["runtime"] = json!("codex");
    let mut session = fixture("account-sign-in-started");
    session["session"] = json!("sign-in-claude");
    let mut storage = fixture("account-status");
    storage["storage"] = json!("expired");
    let mut newer = fixture("account-status");
    newer["schema_version"] = json!(2);
    let (connection, server) = served(vec![
        (200, foreign),
        (200, other),
        (200, session),
        (200, storage),
        (200, newer),
        (200, json!("not an answer")),
    ]);
    let unreadable = Some(Failure::Connection(Error::Invalid));
    assert_eq!(
        connection.stored_login("claude").err(),
        Some(Failure::Connection(Error::BindingMismatch))
    );
    assert_eq!(connection.check_sign_in("claude").err(), unreadable);
    assert_eq!(connection.start_sign_in("codex").err(), unreadable);
    // A stored login is one of three answers, in schema 1.
    assert_eq!(connection.stored_login("claude").err(), unreadable);
    assert_eq!(connection.stored_login("claude").err(), unreadable);
    assert_eq!(connection.check_sign_in("claude").err(), unreadable);
    server.join().unwrap();
}
