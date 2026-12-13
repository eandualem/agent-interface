use super::*;
use crate::transport::tests::served_connection;

fn request_key(n: usize) -> String {
    format!("0123456789ab7def8000{n:012x}")
}

#[test]
fn file_drop_retries_the_same_bytes_and_key_only_on_transient_failures() {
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
        let result = connection.drop_file(
            "worker",
            "a+b #é.png",
            b"raw\0".to_vec(),
            "image/png",
            &request_key(status),
            || true,
        );
        assert_eq!(result.unwrap(), "/launch/file.png");
    }
    server.join().unwrap();
}

#[test]
fn file_drop_stops_after_one_retry_or_when_the_terminal_closes() {
    let (_dir, connection, listener) = served_connection();
    let busy = (
        503,
        json!({"detail":{"code":"unavailable","message":"Busy"}}),
    );
    let server = serve(listener, vec![busy.clone(), busy.clone(), busy]);
    let send = |id: &str, live: &dyn Fn() -> bool| {
        connection.drop_file("worker", "a.txt", vec![], "text/plain", id, live)
    };
    assert_eq!(
        send("invalid", &|| true),
        Err(AddError::Connection(Error::Invalid))
    );
    assert_eq!(
        send(&request_key(1), &|| true),
        Err(AddError::Refused("Busy".into()))
    );
    let open = std::cell::Cell::new(true);
    assert_eq!(
        send(&request_key(2), &|| open.replace(false)),
        Err(AddError::Connection(Error::Unavailable))
    );
    let sent = server.join().unwrap();
    assert_eq!(sent[0], sent[1]);
    assert!(sent[2].contains(&format!("x-agent-interface-request-id: {}", request_key(2))));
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
        connection.drop_file(
            "worker",
            "empty.txt",
            Vec::new(),
            "text/plain",
            &request_key(key),
            || true,
        )
    };
    for (key, (_, code)) in failures.iter().enumerate() {
        assert_eq!(
            upload(key),
            Err(AddError::Refused(format!("Reason for {code}")))
        );
    }
    for key in failures.len()..count {
        assert_eq!(upload(key), Err(AddError::Connection(Error::Invalid)));
    }
    server.join().unwrap();
}
