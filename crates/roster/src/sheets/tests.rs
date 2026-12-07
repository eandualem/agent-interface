use super::*;
mod bound;
use serde_json::json;
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    thread,
    time::Duration,
};

fn id(n: u8) -> Id {
    Id::parse(format!("{n:032x}")).unwrap()
}
fn record(revision: u8) -> serde_json::Value {
    json!({
        "sheet_id":id(1),"title":"Opportunity tracker","author_id":id(2),"author_name":"example-agent","agent_name":"example-agent",
        "revision_id":id(revision),"current_revision_id":id(revision),"parent_revision_id":id(3),
        "created_at":"2026-10-27T00:00:00Z","updated_at":"2026-10-27T00:01:00Z",
        "editor_kind":"operator","editor_id":null,"editor_name":"Operator","calculation_engine":"ironcalc","calculation_version":"0.9.1",
        "tabs":[{"tab_id":id(4),"name":"Opportunities","row_count":2,"column_count":2,"view":{"header_row_id":null,"sort":[],"filters":[]}}],
        "content_sha256":"0".repeat(64)
    })
}
fn request(stream: &mut UnixStream) -> (String, Vec<u8>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut bytes = Vec::new();
    while !bytes.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        bytes.push(byte[0]);
        assert!(bytes.len() <= 16384);
    }
    let headers = String::from_utf8(bytes).unwrap();
    let length = headers
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|s| s.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    let mut body = vec![0; length];
    stream.read_exact(&mut body).unwrap();
    (headers, body)
}
fn reply(stream: &mut UnixStream, status: u16, body: serde_json::Value) {
    let body = serde_json::to_vec(&body).unwrap();
    write!(
        stream,
        "HTTP/1.1 {status} Result\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(&body).unwrap();
}

#[test]
fn provider_endpoint_fixtures_decode_without_losing_revision_or_delivery_identity() {
    let fixtures: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/sheets-api.json")).unwrap();
    let initial: Record = serde_json::from_value(fixtures["create"]["record"].clone()).unwrap();
    assert!(initial.valid());
    for name in ["list", "history"] {
        let page: Page = serde_json::from_value(fixtures[name].clone()).unwrap();
        assert_eq!(page.items.len(), 1);
        assert!(page.items.iter().all(Record::valid));
        assert_eq!(page.items[0].revision_id, initial.revision_id);
    }
    let metadata: Record = serde_json::from_value(fixtures["metadata"].clone()).unwrap();
    let range: Grid = serde_json::from_value(fixtures["range"].clone()).unwrap();
    assert!(metadata.valid());
    assert!(range.valid());
    assert_eq!(range.revision_id, metadata.revision_id);
    assert_eq!(range.rows.len(), 5);
    assert_eq!(range.cells.len(), 24); // The completely empty fifth row remains addressable.
    let edited: Record = serde_json::from_value(fixtures["edit"]["record"].clone()).unwrap();
    let stale: FailureEnvelope = serde_json::from_value(fixtures["stale"].clone()).unwrap();
    assert_eq!(stale.detail.code, "stale_revision");
    assert_eq!(stale.detail.current_revision_id, Some(edited.revision_id));
    let feedback: FeedbackReceipt = serde_json::from_value(fixtures["feedback"].clone()).unwrap();
    assert_eq!(feedback.observed_revision_id, initial.revision_id);
    assert!(feedback.delivery.queued);
    assert!(!feedback.delivery.ok);
    assert_eq!(feedback.delivery.outcome, "queued");
}
