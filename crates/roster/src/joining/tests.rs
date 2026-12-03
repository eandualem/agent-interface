use super::*;
use crate::transport::tests::{local_listener, ok, serve_on};
use std::{ffi::OsString, os::unix::net::UnixListener, time::Duration};

const AWAITING: &str =
    include_str!("../profiles/setup/fixtures/join-progress-awaiting-confirmation.json");
const CONFIRMED: &str = include_str!("../profiles/setup/fixtures/join-confirmed.json");
const CANCELLED: &str = include_str!("../profiles/setup/fixtures/join-progress-cancelled.json");
const PRO_REQUIRED: &str =
    include_str!("../profiles/setup/fixtures/join-progress-pro-required.json");
const NOT_AWAITING: &str =
    include_str!("../profiles/setup/fixtures/error-not-awaiting-confirmation.json");
const UNKNOWN: &str = include_str!("../profiles/setup/fixtures/error-unknown-join.json");
const STREAMED: &str = include_str!("../profiles/setup/fixtures/stream-join-progress.json");

const JOIN: &str = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f72";
const EXCHANGE: &str = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f90";
const REQUEST: &str = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f99";

/// A machine whose socket is a private fixture listener.
fn machine() -> (tempfile::TempDir, Machine, UnixListener) {
    let (directory, listener, socket) = local_listener();
    let machine = Machine {
        socket: PathBuf::from(socket),
    };
    (directory, machine, listener)
}

fn status(code: u16, reason: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

#[test]
fn reads_a_join_awaiting_confirmation_without_naming_a_profile() {
    let (_directory, machine, listener) = machine();
    let served = serve_on(listener, None, ok(AWAITING), Duration::ZERO);
    let progress = machine.progress(JOIN).unwrap();
    let request = served.join().unwrap().to_ascii_lowercase();
    assert!(request.starts_with(&format!("get /api/machine/joins/{JOIN} ")));
    assert!(!request.contains("x-backbone-profile-id"));
    assert_eq!(progress.step, Step::AwaitingConfirmation);
    assert_eq!(progress.number.as_deref(), Some("042137"));
    assert_eq!(progress.exchange.as_deref(), Some(EXCHANGE));
    assert_eq!(progress.profile_name.as_deref(), Some("Team"));
    assert!(!progress.step.ended());
}

#[test]
fn confirms_the_number_of_its_exchange_with_an_empty_body() {
    let (_directory, machine, listener) = machine();
    let served = serve_on(listener, None, ok(CONFIRMED), Duration::ZERO);
    let progress = machine.confirm(JOIN, EXCHANGE, REQUEST).unwrap();
    let request = served.join().unwrap().to_ascii_lowercase();
    assert!(request.starts_with(&format!(
        "post /api/machine/joins/{JOIN}/confirm?exchange={EXCHANGE} "
    )));
    assert!(request.contains(&format!("x-backbone-request-id: {REQUEST}\r\n")));
    assert!(!request.contains("x-backbone-profile-id"));
    assert!(!request.contains("content-type"));
    assert_eq!(progress.step, Step::WaitingForApproval);
}

#[test]
fn a_refused_confirmation_says_why() {
    for (reply, expected) in [
        (
            status(409, "Conflict", NOT_AWAITING),
            Error::NotAwaitingConfirmation,
        ),
        (status(404, "Not Found", UNKNOWN), Error::UnknownJoin),
        // A service without the route names no join.
        (
            status(
                404,
                "Not Found",
                r#"{"detail":{"code":"not_found","message":"no such route"}}"#,
            ),
            Error::Refused(404),
        ),
        (
            status(403, "Forbidden", r#"{"detail":{"code":"forbidden"}}"#),
            Error::Forbidden,
        ),
    ] {
        let (_directory, machine, listener) = machine();
        let served = serve_on(listener, None, reply, Duration::ZERO);
        assert_eq!(machine.confirm(JOIN, EXCHANGE, REQUEST), Err(expected));
        served.join().unwrap();
    }
}

#[test]
fn an_answer_for_another_join_or_an_invalid_id_is_not_used() {
    let (_directory, machine, listener) = machine();
    let other = AWAITING.replace(JOIN, "019a8f3e7c2b7d4e9a1f2b3c4d5e6f00");
    let served = serve_on(listener, None, ok(&other), Duration::ZERO);
    assert_eq!(machine.progress(JOIN), Err(Error::Invalid));
    served.join().unwrap();
    for bad in ["", "../joins", "019A8F3E7C2B7D4E9A1F2B3C4D5E6F72", "1234"] {
        assert_eq!(machine.progress(bad), Err(Error::Invalid));
        assert_eq!(machine.confirm(JOIN, bad, REQUEST), Err(Error::Invalid));
    }
}

#[test]
fn reads_endings_and_steps_a_newer_service_adds() {
    let cancelled: Progress = serde_json::from_str(CANCELLED).unwrap();
    assert_eq!(cancelled.step, Step::Cancelled);
    assert!(cancelled.step.ended());
    let pro: Progress = serde_json::from_str(PRO_REQUIRED).unwrap();
    assert_eq!(pro.step, Step::Failed);
    assert_eq!(pro.number, None);
    assert_eq!(pro.reason.as_deref(), Some("pro_required"));
    assert_eq!(pro.feature.as_deref(), Some("machines"));
    let newer: Progress =
        serde_json::from_str(&AWAITING.replace("awaiting_confirmation", "verifying")).unwrap();
    assert_eq!(newer.step, Step::Other("verifying".into()));
    assert!(!newer.step.ended());
}

#[test]
fn follows_join_progress_on_the_push_stream() {
    let (_directory, machine, listener) = machine();
    let event: serde_json::Value = serde_json::from_str(STREAMED).unwrap();
    let body = format!(
        "event: hello\ndata: {{}}\n\nid: {}\nevent: join.progress\ndata: {}\n\nevent: join.progress\ndata: not json\n\n",
        event["id"].as_str().unwrap(),
        event["data"],
    );
    let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{body}");
    let served = serve_on(listener, None, reply, Duration::from_millis(100));
    let mut seen = Vec::new();
    let ended = machine.watch(&|| true, &mut |progress| seen.push(progress));
    let request = served.join().unwrap().to_ascii_lowercase();
    assert!(request.starts_with("get /api/stream "));
    assert!(!request.contains("x-backbone-profile-id"));
    // The stream ending while still followed is an error, after its frames.
    assert_eq!(ended, Err(Error::Unavailable));
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].step, Step::WaitingForApproval);
    assert_eq!(seen[0].number.as_deref(), Some("042917"));
}

#[test]
fn finds_the_service_as_backbone_does() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    };
    let socket = |pairs| Machine::from_env(&env(pairs)).map(|machine| machine.socket);
    assert_eq!(
        socket(&[
            ("BACKBONE_DIR", "/b"),
            ("XDG_DATA_HOME", "/x"),
            ("HOME", "/h")
        ]),
        Some(PathBuf::from("/b/service.sock"))
    );
    assert_eq!(
        socket(&[
            ("BACKBONE_DIR", "relative"),
            ("XDG_DATA_HOME", "/x"),
            ("HOME", "/h")
        ]),
        Some(PathBuf::from("/x/backbone/service.sock"))
    );
    assert_eq!(
        socket(&[("XDG_DATA_HOME", "x"), ("HOME", "/h")]),
        Some(PathBuf::from("/h/.local/share/backbone/service.sock"))
    );
    assert_eq!(socket(&[]), None);
}
