use super::*;
use crate::profiles::Profile;
use serde_json::{Value as Json, json};
use std::{
    io::{Read, Write},
    os::unix::net::UnixListener,
    thread,
    time::Duration,
};

const REQUEST: &str = "0190c3a2c1107a3b8c9d0e1f2a3b4c5d";

/// The service's own fixtures, copied byte for byte.
fn fixture(name: &str) -> Json {
    serde_json::from_str(match name {
        "secrets" => include_str!("fixtures/secrets.json"),
        "secret-value" => include_str!("fixtures/secret-value.json"),
        "secrets-gate-identity" => include_str!("fixtures/secrets-gate-identity.json"),
        "secrets-gate-identity-app-missing" => {
            include_str!("fixtures/secrets-gate-identity-app-missing.json")
        }
        _ => include_str!("fixtures/secret-changed.json"),
    })
    .unwrap()
}

/// A served profile on a fake socket answering `replies` in turn, after the
/// version and identity its connection asks for first; the requests it got come back.
pub(in crate::profiles) fn served(
    replies: Vec<(u16, Json)>,
) -> (Connection, thread::JoinHandle<Vec<String>>) {
    let (directory, listener, socket) = crate::transport::tests::local_listener();
    let entry = json!({
        "state": "serving", "protocol_version": 2, "core_version": "0.2.0",
        "profile_id": "0a1b2c3d4e5f", "display_name": "Work",
        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
        "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"}, "home": true,
        "socket": &socket, "tmux_socket": "/run/profile/tmux.sock",
        "credential_reference": {"type": "socket"}
    });
    let mut identity = entry.clone();
    for field in ["state", "socket", "tmux_socket", "credential_reference"] {
        identity.as_object_mut().unwrap().remove(field);
    }
    let health = json!({"version": crate::profiles::MINIMUM_CORE.to_string()});
    let server = serve(
        listener,
        [vec![(200, health), (200, identity)], replies].concat(),
        directory,
    );
    let profile = Profile::parse(&serde_json::to_vec(&entry).unwrap()).unwrap();
    (profile.connect().unwrap(), server)
}

fn serve(
    listener: UnixListener,
    replies: Vec<(u16, Json)>,
    directory: tempfile::TempDir,
) -> thread::JoinHandle<Vec<String>> {
    thread::spawn(move || {
        let _directory = directory;
        let mut requests = Vec::new();
        for (status, body) in replies {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            let mut request = String::from_utf8(request).unwrap();
            let length = request.lines().find_map(|line| {
                line.to_ascii_lowercase()
                    .strip_prefix("content-length: ")
                    .map(str::to_owned)
            });
            if let Some(length) = length {
                let mut body = vec![0; length.trim().parse().unwrap()];
                stream.read_exact(&mut body).unwrap();
                request.push_str(&String::from_utf8(body).unwrap());
            }
            // The version check before every connection is not what tests read.
            if !request.starts_with("GET /health ") {
                requests.push(request);
            }
            // No Content has no body.
            let body = if status == 204 {
                String::new()
            } else {
                body.to_string()
            };
            write!(stream, "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
        requests
    })
}

#[test]
fn the_list_has_names_only_set_or_not() {
    let (connection, server) = served(vec![(200, fixture("secrets"))]);
    assert_eq!(
        connection.secrets(),
        Ok(vec![
            Secret {
                name: "GITHUB_TOKEN".into(),
                set: true,
                problem: None,
            },
            Secret {
                name: "TELEGRAM_TOKEN".into(),
                set: false,
                problem: None,
            },
        ])
    );
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("GET /api/secrets HTTP/1.1\r\n"));
}

#[test]
fn a_name_or_value_the_service_would_refuse_is_never_sent() {
    let (connection, server) = served(Vec::new());
    for (name, value) in [
        ("github_token", "token"),
        ("9X", "token"),
        ("GITHUB_TOKEN", "   "),
        ("GITHUB_TOKEN", "two\nlines"),
        ("GITHUB_TOKEN", "a\ttab"),
    ] {
        assert_eq!(
            connection.set_secret(name, value, REQUEST),
            Err(AddError::Connection(Error::Invalid)),
            "{name}"
        );
    }
    let long = "x".repeat(BODY_LIMIT);
    assert_eq!(
        connection.set_secret("GITHUB_TOKEN", &long, REQUEST),
        Err(AddError::Connection(Error::Invalid))
    );
    assert_eq!(
        connection.remove_secret("A-B", REQUEST),
        Err(AddError::Connection(Error::Invalid))
    );
    // Only the connection's own identity read reached the service.
    assert_eq!(server.join().unwrap().len(), 1);
}
