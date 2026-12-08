use super::*;

fn pending() -> Pending {
    Pending {
        join_id: "019a8f3e7c2b7d4e9a1f2b3c4d5e6f72".into(),
        profile_id: "1a2b3c4d5e6f".into(),
        profile_name: "Team".into(),
        number: "042137".into(),
        exchange: "019a8f3e7c2b7d4e9a1f2b3c4d5e6f90".into(),
        expires_at: "2026-11-17T12:05:00Z".into(),
    }
}

/// This machine's service on a private socket that answers each request
/// with the next of `replies`, and the requests it got.
fn service(
    replies: Vec<String>,
) -> (
    tempfile::TempDir,
    Machine,
    std::thread::JoinHandle<Vec<String>>,
) {
    use std::{
        io::{Read, Write},
        os::unix::{fs::PermissionsExt, net::UnixListener},
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.path().join("service.sock");
    let listener = UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let served = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for reply in replies {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                if socket.read(&mut byte).unwrap() == 0 {
                    break;
                }
                request.push(byte[0]);
            }
            requests.push(String::from_utf8(request).unwrap());
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                        reply.len()
                    )
                    .as_bytes(),
                )
                .unwrap();
        }
        requests
    });
    let machine = Machine::at(dir_path(&path));
    (dir, machine, served)
}

fn dir_path(socket: &std::path::Path) -> &std::path::Path {
    socket.parent().unwrap()
}

/// Where the join stands on the service, as `step` with these values.
fn progress(step: &str, profile_id: &str, number: &str, exchange: &str) -> String {
    serde_json::json!({
        "join_id": "019a8f3e7c2b7d4e9a1f2b3c4d5e6f72", "profile_id": profile_id,
        "profile_name": "Team", "step": step, "number": number, "exchange": exchange,
        "expires_at": "2026-11-17T12:05:00Z", "message": null, "reason": null,
    })
    .to_string()
}

const EXCHANGE: &str = "019a8f3e7c2b7d4e9a1f2b3c4d5e6f90";

#[test]
fn confirms_nothing_once_cancelled_or_for_another_number_exchange_profile_or_step() {
    let cases = [
        (
            progress("awaiting_confirmation", "1a2b3c4d5e6f", "042137", EXCHANGE),
            false,
        ),
        (
            progress("waiting_for_approval", "1a2b3c4d5e6f", "042137", EXCHANGE),
            true,
        ),
        (
            progress("awaiting_confirmation", "0a0b0c0d0e0f", "042137", EXCHANGE),
            true,
        ),
        (
            progress("awaiting_confirmation", "1a2b3c4d5e6f", "999999", EXCHANGE),
            true,
        ),
        (
            progress(
                "awaiting_confirmation",
                "1a2b3c4d5e6f",
                "042137",
                "019a8f3e7c2b7d4e9a1f2b3c4d5e6f91",
            ),
            true,
        ),
    ];
    for (reply, confirmable) in cases {
        let (_dir, machine, served) = service(vec![reply]);
        assert_eq!(
            confirm(&machine, &pending(), &|| confirmable),
            Err(joining::Error::NotAwaitingConfirmation)
        );
        // Only the read was sent.
        assert_eq!(served.join().unwrap().len(), 1);
    }
}
