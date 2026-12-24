use super::*;
use crate::{
    profiles::files::{Bytes, NotDropped},
    transport::tests::served_connection,
};

fn request_key(n: usize) -> String {
    format!("0123456789ab7def8000{n:012x}")
}

#[test]
fn a_file_may_go_once_more_with_the_same_bytes_and_key_after_a_transient_failure() {
    let (_dir, connection, listener) = served_connection();
    let server = thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        for status in [0, 503, 504] {
            let (mut first, request) = next_request(&listener);
            if status != 0 {
                write!(first, "HTTP/1.1 {status} Busy\r\nContent-Length: 0\r\n\r\n").unwrap();
            }
            drop(first);
            let (mut second, retry) = next_request(&listener);
            assert_eq!(request, retry);
            assert!(
                request.starts_with("post /api/agents/worker/files?name=a%2bb%20%23%c3%a9.png ")
            );
            assert!(request.contains("x-agent-interface-profile-id: 0a1b2c3d4e5f"));
            assert!(request.contains(&format!(
                "x-agent-interface-request-id: {}\r\n",
                request_key(status)
            )));
            assert!(request.contains("content-type: image/png"));
            assert!(request.ends_with("\r\n\r\nraw\0"));
            let body = r#"{"path":"/launch/file.png","bytes":4,"media_type":"image/png"}"#;
            write!(
                second,
                "HTTP/1.1 201 Created\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    for status in [0, 503, 504] {
        let send = || {
            let (bytes, key) = (Bytes::from_static(b"raw\0"), request_key(status));
            connection.drop_file("worker", "a+b #é.png", bytes, "image/png", &key)
        };
        assert!(send().unwrap_err().again, "{status}");
        assert_eq!(send().unwrap(), "/launch/file.png");
    }
    server.join().unwrap();
}

#[test]
fn a_busy_service_gives_its_reason_and_an_invalid_request_is_never_sent() {
    let (_dir, connection, listener) = served_connection();
    let busy = json!({"detail":{"code":"unavailable","message":"Busy"}});
    let server = serve(listener, vec![(503, busy)]);
    let send = |id: &str| {
        let refused = connection.drop_file("worker", "a.txt", Bytes::new(), "text/plain", id);
        refused.unwrap_err()
    };
    assert_eq!(send("invalid"), NotDropped::from(Error::Invalid));
    let busy = NotDropped {
        reason: AddError::Refused("Busy".into()),
        again: true,
    };
    assert_eq!(send(&request_key(1)), busy);
    assert_eq!(server.join().unwrap().len(), 1);
}

#[test]
fn file_drop_keeps_each_refusal_and_rejects_unusable_successes() {
    let (_dir, connection, listener) = served_connection();
    let failures = [
        (403, "outside_authority"),
        (404, "not_found"),
        (409, "conflict"),
        (409, "request_conflict"),
        (413, "too_large"),
        (422, "invalid_request"),
        (500, "internal"),
    ];
    let mut replies: Vec<_> = failures
        .iter()
        .map(|(status, code)| {
            (
                *status,
                json!({"detail":{"code":code,"message":format!("Reason for {code}")}}),
            )
        })
        .collect();
    for (status, path, bytes) in [
        (200, "/copy", 0),
        (201, "/wrong", 1),
        (201, "/a\nb", 0),
        (201, "local", 0),
    ] {
        replies.push((
            status,
            json!({"path":path,"bytes":bytes,"media_type":"text/plain"}),
        ));
    }
    let count = replies.len();
    let server = serve(listener, replies);
    let upload = |key: usize| {
        let key = request_key(key);
        connection.drop_file("worker", "empty.txt", Bytes::new(), "text/plain", &key)
    };
    for (key, (_, code)) in failures.iter().enumerate() {
        assert_eq!(
            upload(key),
            Err(NotDropped::from(AddError::Refused(format!(
                "Reason for {code}"
            ))))
        );
    }
    for key in failures.len()..count {
        assert_eq!(upload(key), Err(NotDropped::from(Error::Invalid)));
    }
    server.join().unwrap();
}
