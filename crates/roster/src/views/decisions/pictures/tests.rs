use std::{io::Write, time::Duration};

use agent_interface_test_support::unix_http;

use super::*;

const IMAGE: &str = "019b4a10c2f07d138e5a6b7c8d9e2c01";
const VIDEO: &str = "019b4a10c2f07d138e5a6b7c8d9e2b01";

fn image() -> Source {
    Source::Document {
        revision_id: 412,
        media_id: IMAGE.into(),
    }
}

fn still() -> Source {
    Source::Still {
        video_id: VIDEO.into(),
        revision_id: 57,
        sha256: "b".repeat(64),
    }
}

/// What reading `source` gives when Core answers `reply`, and the request
/// it was sent.
fn answered(source: &Source, reply: String) -> (Result<Vec<u8>, Unread>, String) {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let server = std::thread::spawn(move || {
        let mut stream =
            unix_http::accept(&listener, Duration::from_secs(5), "pictures test").unwrap();
        let request = unix_http::read_headers(&mut stream).unwrap();
        // One refused by its length alone is not read to its end.
        let _ = stream.write_all(reply.as_bytes());
        request
    });
    let read = read(&connection, source, 5, &StreamCancel::new());
    (read, server.join().unwrap())
}

fn reply(status: u16, headers: &str, length: u64, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} Result\r\n{headers}Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
    )
}

#[test]
fn an_image_and_a_still_are_read_where_they_lie() {
    let (read, request) = answered(&image(), reply(200, "", 5, "bytes"));
    assert_eq!(read.unwrap(), b"bytes");
    assert!(request.starts_with(&format!("GET /api/documents/412/media/{IMAGE} HTTP/1.1")));

    let digest = "b".repeat(64);
    let etag = format!("ETag: \"{digest}\"\r\n");
    let (read, request) = answered(&still(), reply(200, &etag, 5, "bytes"));
    assert_eq!(read.unwrap(), b"bytes");
    assert!(request.starts_with(&format!(
        "GET /api/videos/{VIDEO}/revisions/57/still HTTP/1.1"
    )));
    assert!(
        request
            .to_ascii_lowercase()
            .contains(&format!("if-match: \"{digest}\""))
    );
}

/// The card says one is gone for good and offers another try at the other.
#[test]
fn a_picture_that_is_gone_is_told_from_one_to_try_again() {
    for (status, detail, why) in [
        (404, r#"{"reason":"missing"}"#, Unread::Gone),
        (404, r#""Not Found""#, Unread::Gone),
        (409, r#"{"reason":"changed"}"#, Unread::Gone),
        (412, r#"{"reason":"changed"}"#, Unread::Gone),
        (409, r#"{"code":"binding_mismatch"}"#, Unread::Failed),
        (503, r#"{"reason":"offline"}"#, Unread::Failed),
        (503, r#""Busy""#, Unread::Failed),
        (500, r#""Error""#, Unread::Failed),
    ] {
        let body = format!(r#"{{"detail":{detail}}}"#);
        let answer = reply(status, "", body.len() as u64, &body);
        assert_eq!(
            answered(&still(), answer).0,
            Err(why),
            "{status} with {detail}"
        );
    }
    // The connection broke before all of it came.
    let broken = reply(200, "", 5, "by");
    assert_eq!(answered(&image(), broken).0, Err(Unread::Failed));
}

#[test]
fn a_picture_too_large_is_refused_by_what_the_decision_says_and_by_what_comes() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    assert_eq!(
        read(&connection, &image(), BYTES_LIMIT + 1, &StreamCancel::new()),
        Err(Unread::TooLarge)
    );
    listener.set_nonblocking(true).unwrap();
    assert!(listener.accept().is_err(), "nothing was sent");

    let larger = reply(200, "", BYTES_LIMIT + 1, "");
    assert_eq!(answered(&image(), larger).0, Err(Unread::TooLarge));
}
