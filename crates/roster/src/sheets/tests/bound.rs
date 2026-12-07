use super::*;
use crate::profiles::{Connection, Profile};
use std::{os::unix::net::UnixListener, time::Instant};

pub(super) fn connection(
    label: &str,
    script: impl FnOnce(UnixListener, serde_json::Value) + Send + 'static,
) -> (
    tempfile::TempDir,
    Profile,
    Connection,
    thread::JoinHandle<()>,
) {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let identity = json!({"protocol_version":2,"profile_id":label,
        "instance_id":"instance","machine":{"id":"machine"}});
    let profile = Profile::parse(
        &serde_json::to_vec(&json!({"state":"serving","protocol_version":2,
        "profile_id":label,"display_name":label,"instance_id":"instance",
        "machine":{"id":"machine"},"socket":&socket,
        "tmux_socket":directory.path().join("tmux.sock"),
        "credential_reference":{"type":"socket"}}))
        .unwrap(),
    )
    .unwrap();
    let label = label.to_owned();
    let worker = thread::spawn(move || {
        healthy(&listener);
        let (mut stream, body) = next(&listener, &label, "GET /api/profile");
        assert!(body.is_empty());
        reply(&mut stream, 200, identity.clone());
        script(listener, identity);
    });
    let connection = profile.connect().unwrap();
    (directory, profile, connection, worker)
}

fn next(listener: &UnixListener, label: &str, path: &str) -> (UnixStream, Vec<u8>) {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                assert!(Instant::now() < deadline, "missing request: {path}");
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("{error}"),
        }
    };
    stream.set_nonblocking(false).unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let (headers, body) = request(&mut stream);
    assert!(
        headers.starts_with(&format!("{path} HTTP/1.1\r\n")),
        "{headers}"
    );
    let headers = headers.to_ascii_lowercase();
    // `/health` names no profile.
    assert_eq!(
        headers.contains(&format!("x-backbone-profile-id: {label}\r\n")),
        path != "GET /health",
        "{headers}"
    );
    (stream, body)
}

/// Answer the version check each connection makes first.
fn healthy(listener: &UnixListener) {
    let (mut stream, _) = next(listener, "", "GET /health");
    let version = crate::profiles::MINIMUM_BACKBONE.to_string();
    reply(&mut stream, 200, json!({"version": version}));
}

fn feedback() -> Feedback {
    Feedback::operator(id(7), id(3), FeedbackKind::Feedback, "Updated".into(), None)
}

#[test]
fn binding_refusals_stop_pages_and_mutations_without_retry_or_fallback() {
    let (_directory, _, connection, worker) = connection("a", |listener, _| {
        let (mut stream, _) = next(&listener, "a", "GET /api/sheets?limit=50");
        reply(
            &mut stream,
            200,
            json!({"items":[record(8)],"next_cursor":"second"}),
        );
        let (mut stream, _) = next(&listener, "a", "GET /api/sheets?limit=50&cursor=second");
        reply(
            &mut stream,
            409,
            json!({"detail":{"code":"binding_mismatch"}}),
        );
        let (mut stream, _) = next(
            &listener,
            "a",
            &format!("POST /api/sheets/{}/feedback", id(1)),
        );
        reply(
            &mut stream,
            409,
            json!({"detail":{"code":"binding_required"}}),
        );
    });
    let client = Client::bound(connection);
    assert_eq!(client.list_all().unwrap_err(), Error::BindingRefused);
    let prepared = client.prepare_feedback(&id(1), &feedback()).unwrap();
    assert_eq!(client.submit(&prepared).unwrap_err(), Error::BindingRefused);
    worker.join().unwrap();
}
