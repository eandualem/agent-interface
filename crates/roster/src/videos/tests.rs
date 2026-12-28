use std::{io::Write, os::unix::net::UnixListener, thread, time::Duration};

use agent_interface_test_support::unix_http;
use serde_json::{Value, json};

use super::*;

const BOATS: &str = "019b4a10c2f07d138e5a6b7c8d9e2b01";
const BRIDGE: &str = "019b4a10c2f07d138e5a6b7c8d9e2b02";
const NORTH: &str = "019a7b201f007a528b136c4d2e9f0b17";

fn digest(digit: char) -> String {
    digit.to_string().repeat(64)
}

fn boats() -> Value {
    json!({
        "id": 42, "video_id": BOATS, "number": 2,
        "author_id": NORTH, "author_name": "north", "agent_name": "north-star",
        "title": "Folding paper boats", "created_at": "2026-01-03T08:00:00Z",
        "duration_ms": 94500, "width": 1920, "height": 1080,
        "media_type": "video/mp4", "bytes": 18350211, "sha256": digest('a'),
        "still": {"media_type": "image/jpeg", "bytes": 5, "sha256": digest('b')},
        "supersedes_id": 37, "superseded_by": null
    })
}

fn bridge() -> Value {
    json!({
        "id": 39, "video_id": BRIDGE, "number": 1,
        "author_id": "019a5d112e307b649c257d5e3f0b1b28", "author_name": "south", "agent_name": null,
        "title": "A stone bridge", "created_at": "2026-01-02T17:30:00Z",
        "duration_ms": 12040, "width": 1280, "height": 720,
        "media_type": "video/webm", "bytes": 2210034, "sha256": digest('c'),
        "still": null, "supersedes_id": null, "superseded_by": null
    })
}

fn ok(body: &str, etag: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nETag: \"{etag}\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// Answer each request with the next of `replies`; the request lines come
/// back, with the `If-Match` of those that had one.
fn serve(listener: UnixListener, replies: Vec<String>) -> thread::JoinHandle<Vec<String>> {
    thread::spawn(move || {
        replies
            .into_iter()
            .map(|reply| {
                let mut stream =
                    unix_http::accept(&listener, Duration::from_secs(5), "videos test").unwrap();
                let headers = unix_http::read_headers(&mut stream).unwrap();
                stream.write_all(reply.as_bytes()).unwrap();
                let condition = headers
                    .lines()
                    .find(|line| line.to_ascii_lowercase().starts_with("if-match:"));
                let line = headers.lines().next().unwrap();
                let line = line.trim_end_matches(" HTTP/1.1");
                match condition {
                    Some(condition) => format!("{line} {}", condition.to_ascii_lowercase()),
                    None => line.to_owned(),
                }
            })
            .collect()
    })
}

#[test]
fn every_page_carries_the_same_order_and_filters_and_the_cursor_it_was_given() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    // By title the numbers rise from one page to the next.
    let first = json!({"items": [bridge()], "has_more": true, "next_before_id": 39}).to_string();
    let last = json!({"items": [boats()], "has_more": false, "next_before_id": 42}).to_string();
    let server = serve(listener, vec![ok(&first, "1"), ok(&last, "2")]);
    let client = Client::bound(connection);
    let query = Query {
        author_id: Some(NORTH.into()),
        search: " paper & boats ".into(),
        from: Some("2026-01-01T00:00:00+01:00".into()),
        until: Some("2026-01-04T00:00:00+01:00".into()),
        order: Order::Title,
    };
    let cancel = StreamCancel::new();
    let page = client.list(&query, None, 1, &cancel).unwrap();
    assert_eq!(page.items[0].author(), "south");
    assert_eq!(page.items[0].still, None);
    let page = client.list(&query, page.next(), 1, &cancel).unwrap();
    assert_eq!(page.items[0].author(), "north-star");
    assert_eq!(page.next(), None);
    let filters = format!(
        "&author_id={NORTH}&q=paper%20%26%20boats&from=2026-01-01T00%3A00%3A00%2B01%3A00\
         &until=2026-01-04T00%3A00%3A00%2B01%3A00&order=title"
    );
    assert_eq!(
        server.join().unwrap(),
        [
            format!("GET /api/videos?limit=1{filters}"),
            format!("GET /api/videos?limit=1{filters}&before_id=39"),
        ]
    );
}

#[test]
fn one_video_its_versions_its_authors_and_its_still_are_read_where_they_lie() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let versions = json!({"items": [boats()], "has_more": false, "next_before_id": null});
    let authors = json!({"items": [{
        "author_id": NORTH, "author_name": "north", "agent_name": null,
        "videos": 3, "latest_at": "2026-01-03T08:00:00Z"
    }], "total": 4});
    let server = serve(
        listener,
        vec![
            ok(&boats().to_string(), "1"),
            ok(&versions.to_string(), "2"),
            ok(&authors.to_string(), "3"),
            ok("image", &digest('b')),
        ],
    );
    let client = Client::bound(connection);
    let cancel = StreamCancel::new();
    let video = client.video(BOATS, &cancel, &|| true).unwrap();
    assert_eq!((video.id, video.number), (42, 2));
    assert_eq!(
        client.revisions(BOATS, None, &cancel).unwrap().items.len(),
        1
    );
    assert_eq!(client.authors(&cancel).unwrap().total, 4);
    assert_eq!(client.still(&video, &cancel).unwrap(), b"image");
    assert_eq!(
        server.join().unwrap(),
        [
            format!("GET /api/videos/{BOATS}"),
            format!("GET /api/videos/{BOATS}/revisions?limit=200"),
            "GET /api/videos/authors".into(),
            format!(
                "GET /api/videos/{BOATS}/revisions/42/still if-match: \"{}\"",
                digest('b')
            ),
        ]
    );
}

#[test]
fn a_version_is_the_one_asked_for_or_missing() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let page = |items: &[Value]| {
        let next = items.first().map(|item| item["id"].clone());
        let page = json!({"items": items, "has_more": next.is_some(), "next_before_id": next});
        ok(&page.to_string(), "1")
    };
    let but = |name: &str, value: Value| {
        let mut other = boats();
        other[name] = value;
        other
    };
    let server = serve(
        listener,
        vec![
            page(&[boats()]),
            // The version before it, another video's, and none.
            page(&[but("id", 37.into())]),
            page(&[but("video_id", BRIDGE.into())]),
            page(&[]),
            ok(&boats().to_string(), "1"),
        ],
    );
    let client = Client::bound(connection);
    let cancel = StreamCancel::new();
    let version = |id| client.version(BOATS, id, &cancel).map(|record| record.id);
    assert_eq!(version(Some(42)), Ok(42));
    for _ in 0..3 {
        assert_eq!(version(Some(42)), Err(Error::Missing));
    }
    // Without a number it is the latest.
    assert_eq!(version(None), Ok(42));
    let mut asked = vec![format!("GET /api/videos/{BOATS}/revisions?limit=1&before_id=43"); 4];
    asked.push(format!("GET /api/videos/{BOATS}"));
    assert_eq!(server.join().unwrap(), asked);
    // None of these is sent.
    for id in [0, i64::MAX as u64, u64::MAX] {
        assert_eq!(version(Some(id)), Err(Error::Invalid));
    }
    let nowhere = client.version("../x", Some(42), &cancel);
    assert_eq!(nowhere, Err(Error::Invalid));
}

#[test]
fn answers_that_break_the_contract_and_refusals_are_told_apart() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let page = |change: fn(&mut Value)| {
        let mut page = json!({"items": [boats()], "has_more": false, "next_before_id": null});
        change(&mut page);
        ok(&page.to_string(), "1")
    };
    let refused = |status: u16, body: &str| {
        let length = body.len();
        format!(
            "HTTP/1.1 {status} No\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
        )
    };
    let other = r#"{"detail":{"code":"other"}}"#;
    let moving = include_str!("../profiles/home_move/fixtures/error-home-moving.json");
    let moved = include_str!("../profiles/home_move/fixtures/error-home-moved.json");
    let cases = [
        (
            page(|page| page["items"][0]["video_id"] = "../x".into()),
            Error::Unreadable,
        ),
        (
            page(|page| page["items"][0]["duration_ms"] = 0.into()),
            Error::Unreadable,
        ),
        // Another page, but not where it starts: the list would end early.
        (
            page(|page| page["has_more"] = true.into()),
            Error::Unreadable,
        ),
        // Nothing in it, or again from 50, where it was asked from: the list
        // would ask without end.
        (
            page(|page| *page = json!({"items": [], "has_more": true, "next_before_id": 42})),
            Error::Unreadable,
        ),
        (
            page(|page| {
                page["has_more"] = true.into();
                page["next_before_id"] = 50.into();
            }),
            Error::Unreadable,
        ),
        (refused(404, other), Error::Missing),
        (refused(500, other), Error::Refused(500)),
        (
            refused(503, moving),
            Error::HomeAway(crate::profiles::Error::HomeMoving { retry_after: 30 }),
        ),
        (
            refused(409, moved),
            Error::HomeAway(crate::profiles::Error::HomeMoved),
        ),
    ];
    let (replies, errors): (Vec<_>, Vec<_>) = cases.into_iter().unzip();
    let server = serve(listener, replies);
    let client = Client::bound(connection);
    let cancel = StreamCancel::new();
    for error in errors {
        let read = client.list(&Query::default(), Some(50), 50, &cancel);
        assert_eq!(read, Err(error));
    }
    server.join().unwrap();
    // None of these is sent.
    let long = Query {
        search: "a".repeat(SEARCH_LIMIT + 1),
        ..Query::default()
    };
    assert_eq!(client.list(&long, None, 50, &cancel), Err(Error::Invalid));
    let video = client.video("../x", &cancel, &|| true);
    assert_eq!(video, Err(Error::Invalid));
    let newest = client.newest(BOATS, &|| false);
    assert_eq!(newest, Err(Error::Cancelled));
}

#[test]
fn a_cancelled_read_ends_without_waiting_for_its_answer() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let cancel = StreamCancel::new();
    let reading = thread::spawn({
        let cancel = cancel.clone();
        move || Client::bound(connection).list(&Query::default(), None, 50, &cancel)
    });
    let stream = unix_http::accept(&listener, Duration::from_secs(5), "videos test").unwrap();
    cancel.stop();
    assert_eq!(reading.join().unwrap(), Err(Error::Cancelled));
    drop(stream);
}

#[test]
fn the_fake_pages_orders_and_filters_as_core_does() {
    let record = |id: u64, title: &str, day: u32| Record {
        id,
        video_id: format!("{id:032x}"),
        title: title.into(),
        created_at: format!("2026-01-{day:02}T10:00:00Z"),
        ..serde_json::from_value(boats()).unwrap()
    };
    // The IDs order them, also against their times.
    let fake = Fake::new(
        vec![
            record(1, "Stone bridge", 3),
            record(2, "paper kites", 2),
            record(3, "Paper boats", 1),
        ],
        |_| None,
    );
    let cancel = StreamCancel::new();
    let ids = |query: Query| {
        let (mut ids, mut before) = (Vec::new(), None);
        loop {
            let page = fake.list(&query, before, 2, &cancel).unwrap();
            ids.extend(page.items.iter().map(|record| record.id));
            before = page.next();
            if before.is_none() {
                return ids;
            }
        }
    };
    let ordered = |order| Query {
        order,
        ..Query::default()
    };
    assert_eq!(ids(ordered(Order::Newest)), [3, 2, 1]);
    assert_eq!(ids(ordered(Order::Oldest)), [1, 2, 3]);
    assert_eq!(ids(ordered(Order::Title)), [3, 2, 1]);
    let found = Query {
        search: "PAPER".into(),
        from: Some("2026-01-02T00:00:00Z".into()),
        until: Some("2026-01-03T00:00:00Z".into()),
        ..Query::default()
    };
    assert_eq!(ids(found), [2]);
    assert_eq!(fake.authors(&cancel).unwrap().items[0].videos, 3);
}
