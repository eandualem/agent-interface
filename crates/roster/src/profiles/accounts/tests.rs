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
            replace_available: false,
        })
    };
    assert_eq!(
        connection.stored_login("claude", false),
        stored(Storage::Present, None)
    );
    assert_eq!(
        connection.stored_login("codex", false),
        stored(Storage::Missing, None)
    );
    let shared = fixture("account-status-unavailable")["message"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        connection.stored_login("antigravity", false),
        stored(Storage::Unavailable, Some(shared.as_str()))
    );
    let requests = server.join().unwrap();
    for (request, runtime) in requests[1..].iter().zip(["claude", "codex", "antigravity"]) {
        let line = format!("GET /api/profile/accounts/status?runtime={runtime} HTTP/1.1\r\n");
        assert!(request.starts_with(&line), "{request}");
    }
}

/// OpenCode's own sign-in, stored login and check, as the service answers
/// them: its logins are the machine user's, which the message says.
#[test]
fn opencode_signs_in_and_is_read_and_checked_like_the_others() {
    let about = |mut answer: Json| {
        answer["schema_version"] = json!(1);
        answer["profile_id"] = fixture("account-status")["profile_id"].clone();
        answer["instance_id"] = fixture("account-status")["instance_id"].clone();
        answer["runtime"] = json!("opencode");
        answer
    };
    let shared = "OpenCode keeps its logins in the machine user's home, \
                  so every profile on this machine shares them";
    let (connection, server) = served(vec![
        (
            200,
            about(json!({"session": "sign-in-opencode", "created": true})),
        ),
        (200, about(json!({"storage": "missing", "message": shared}))),
        (
            200,
            about(json!({"result": "signed_out", "checked_at": "2026-12-18T12:00:00Z"})),
        ),
    ]);
    let started = connection.start_sign_in("opencode", false, false).unwrap();
    assert_eq!(started.session, "sign-in-opencode");
    assert_eq!(
        connection.stored_login("opencode", false),
        Ok(Stored {
            storage: Storage::Missing,
            message: Some(shared.to_owned()),
            replace_available: false,
        })
    );
    assert_eq!(
        connection.check_sign_in("opencode").unwrap().answer,
        Answer::SignedOut
    );
    let requests = server.join().unwrap();
    let asked = |request: &str, line: &str| {
        assert!(request.starts_with(line), "{request}");
        if line.starts_with("POST ") {
            let body = request.split("\r\n\r\n").nth(1).unwrap();
            assert_eq!(
                serde_json::from_str::<Json>(body).unwrap(),
                json!({"schema_version": 1, "runtime": "opencode"})
            );
        }
    };
    asked(
        &requests[1],
        "POST /api/profile/accounts/sign-in HTTP/1.1\r\n",
    );
    asked(
        &requests[2],
        "GET /api/profile/accounts/status?runtime=opencode HTTP/1.1\r\n",
    );
    asked(
        &requests[3],
        "POST /api/profile/accounts/check HTTP/1.1\r\n",
    );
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
        connection.stored_login("claude", false).err(),
        Some(Failure::Connection(Error::BindingMismatch))
    );
    assert_eq!(connection.check_sign_in("claude").err(), unreadable);
    assert_eq!(
        connection.start_sign_in("codex", false, false).err(),
        unreadable
    );
    // A stored login is one of three answers, in schema 1.
    assert_eq!(connection.stored_login("claude", false).err(), unreadable);
    assert_eq!(connection.stored_login("claude", false).err(), unreadable);
    assert_eq!(connection.check_sign_in("claude").err(), unreadable);
    server.join().unwrap();
}

#[test]
fn a_sandboxed_claude_login_is_read_and_replaced_in_its_own_store() {
    let mut status = fixture("account-status");
    status["sandboxed"] = json!(true);
    status["replace_available"] = json!(true);
    // The same login without the store's echo is the profile's own, which
    // is never offered for replacement.
    let mut own_status = status.clone();
    own_status.as_object_mut().unwrap().remove("sandboxed");
    let mut started = fixture("account-sign-in-started");
    started["runtime"] = json!("claude");
    started["sandboxed"] = json!(true);
    started["session"] = json!("sign-in-sandboxed-claude");
    // The profile's own session name is not the sandboxed store's, nor is a
    // reply that doesn't echo the store.
    let mut own = started.clone();
    own["session"] = json!("sign-in-claude");
    let mut unechoed = started.clone();
    unechoed.as_object_mut().unwrap().remove("sandboxed");
    let (connection, server) = served(vec![
        (200, status),
        (200, own_status.clone()),
        (200, own_status),
        (200, started),
        (200, own),
        (200, unechoed),
    ]);
    assert!(
        connection
            .stored_login("claude", true)
            .unwrap()
            .replace_available
    );
    assert_eq!(
        connection.stored_login("claude", true).err(),
        Some(Failure::Connection(Error::Invalid))
    );
    assert!(
        !connection
            .stored_login("claude", false)
            .unwrap()
            .replace_available
    );
    assert_eq!(
        connection.start_sign_in("claude", true, true),
        Ok(Started {
            session: "sign-in-sandboxed-claude".into(),
            created: true,
        })
    );
    for _ in 0..2 {
        assert_eq!(
            connection.start_sign_in("claude", true, false).err(),
            Some(Failure::Connection(Error::Invalid))
        );
    }
    let requests = server.join().unwrap();
    assert!(
        requests[1].starts_with(
            "GET /api/profile/accounts/status?runtime=claude&sandboxed=true HTTP/1.1\r\n"
        ),
        "{}",
        requests[1]
    );
    let body = |request: &str| -> Json {
        serde_json::from_str(request.split("\r\n\r\n").nth(1).unwrap()).unwrap()
    };
    assert_eq!(
        body(&requests[4]),
        json!({"schema_version": 1, "runtime": "claude", "sandboxed": true, "replace": true})
    );
    assert_eq!(
        body(&requests[5]),
        json!({"schema_version": 1, "runtime": "claude", "sandboxed": true})
    );
}

#[test]
fn a_declined_sign_in_keeps_the_reason_the_app_words() {
    let refusal = |status: u16, code: &str, reason: &str| {
        (
            status,
            json!({"detail": {"code": code, "reason": reason, "message": "Core's words"}}),
        )
    };
    let (connection, server) = served(vec![
        refusal(422, "invalid_request", "replace_not_allowed"),
        refusal(409, "conflict", "login_exists"),
        refusal(409, "conflict", "login_missing"),
        refusal(409, "conflict", "sign_in_running"),
        refusal(409, "conflict", "something_newer"),
    ]);
    for declined in [
        Declined::ReplaceNotAllowed,
        Declined::LoginExists,
        Declined::LoginMissing,
        Declined::SignInRunning,
    ] {
        assert_eq!(
            connection.start_sign_in("claude", true, true).err(),
            Some(Failure::Declined(declined))
        );
    }
    // A reason this app doesn't know falls back to Core's own words.
    assert_eq!(
        connection.start_sign_in("claude", true, true).err(),
        Some(Failure::Refused(409, "Core's words".into()))
    );
    server.join().unwrap();
}
