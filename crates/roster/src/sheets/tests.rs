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
    let stale: crate::DetailBody<Failure> =
        serde_json::from_value(fixtures["stale"].clone()).unwrap();
    assert_eq!(stale.detail.code, "stale_revision");
    assert_eq!(stale.detail.current_revision_id, Some(edited.revision_id));
    let feedback: FeedbackReceipt = serde_json::from_value(fixtures["feedback"].clone()).unwrap();
    assert_eq!(feedback.observed_revision_id, initial.revision_id);
    assert!(feedback.delivery.queued);
    assert!(!feedback.delivery.ok);
    assert_eq!(feedback.delivery.outcome, "queued");
}

#[test]
fn sheet_inputs_views_records_grids_and_feedback_enforce_validation_bounds() {
    // Input validation: leap-year dates, non-finite numbers, formulas must start with `=` and have body.
    assert!(Input::Date("2024-02-29".into()).valid());
    assert!(!Input::Date("2023-02-29".into()).valid());
    assert!(!Input::Date("1899-12-31".into()).valid());
    assert!(!Input::Number(f64::NAN).valid());
    assert!(Input::Formula("=SUM(A1:A2)".into()).valid());
    assert!(!Input::Formula("=   ".into()).valid());
    assert!(!Input::Formula("SUM(A1:A2)".into()).valid());

    // View filter validation: IsBlank/IsNotBlank forbid value, Contains requires Text, Formula forbidden.
    let col = id(10);
    let view_with = |operator: Operator, value: Option<Input>| View {
        header_row_id: None,
        sort: Vec::new(),
        filters: vec![Filter {
            column_id: col.clone(),
            operator,
            value,
        }],
    };
    assert!(view_with(Operator::IsBlank, None).valid());
    assert!(!view_with(Operator::IsBlank, Some(Input::Text("x".into()))).valid());
    assert!(view_with(Operator::Contains, Some(Input::Text("abc".into()))).valid());
    assert!(!view_with(Operator::Contains, Some(Input::Number(1.0))).valid());
    assert!(!view_with(Operator::Eq, Some(Input::Formula("=1+1".into()))).valid());

    // Grid::valid rejects duplicate coordinates, out-of-range indices, and control characters in number_format;
    // Grid::cell looks up coordinates accurately and returns None for blank cells.
    let r1 = id(20);
    let c1 = id(30);
    let c2 = id(31);
    let make_grid = |cells: serde_json::Value| -> Grid {
        serde_json::from_value(json!({
            "sheet_id": id(1),
            "revision_id": id(2),
            "tab_id": id(4),
            "order": "canonical",
            "total_rows": 1,
            "total_columns": 2,
            "rows": [{"row_id": r1, "index": 1}],
            "columns": [{"column_id": c1, "index": 1}, {"column_id": c2, "index": 2}],
            "cells": cells,
            "next_row_offset": null
        }))
        .unwrap()
    };
    let good_grid = make_grid(json!([{
        "row_id": r1,
        "column_id": c1,
        "input": {"kind": "number", "value": 7.0},
        "value": {"kind": "number", "value": 7.0},
        "display": "7",
        "number_format": "0.00"
    }]));
    assert!(good_grid.valid());
    assert_eq!(good_grid.cell(&r1, &c1).unwrap().display, "7");
    assert!(good_grid.cell(&r1, &c2).is_none());

    let dup_grid = make_grid(json!([
        {"row_id": r1, "column_id": c1, "input": null, "value": {"kind": "blank", "value": null}, "display": "", "number_format": null},
        {"row_id": r1, "column_id": c1, "input": null, "value": {"kind": "blank", "value": null}, "display": "", "number_format": null}
    ]));
    assert!(!dup_grid.valid());

    let mut out_of_range = good_grid.clone();
    out_of_range.rows[0].index = 0; // row index must be 1..=10_000
    assert!(!out_of_range.valid());

    let bad_fmt_grid = make_grid(json!([{
        "row_id": r1,
        "column_id": c1,
        "input": null,
        "value": {"kind": "blank", "value": null},
        "display": "",
        "number_format": "0\n0"
    }]));
    assert!(!bad_fmt_grid.valid());

    // Record::valid rejects duplicate tab IDs and blank titles.
    let rec: Record = serde_json::from_value(record(2)).unwrap();
    assert!(rec.valid());
    let mut dup_tab_rec = rec.clone();
    dup_tab_rec.tabs.push(rec.tabs[0].clone());
    assert!(!dup_tab_rec.valid());
    let mut blank_title_rec = rec;
    blank_title_rec.title = "   ".into();
    assert!(!blank_title_rec.valid());

    // Feedback::valid rejects blank text, empty anchors, and anchors exceeding 100 cells.
    let ok_fb = Feedback::operator(
        id(50),
        id(2),
        FeedbackKind::Question,
        "Check total?".into(),
        Some(Anchor {
            tab_id: id(4),
            row_ids: (1..=10).map(id).collect(),
            column_ids: (11..=20).map(id).collect(),
        }),
    );
    assert!(ok_fb.valid());

    let blank_fb = Feedback::operator(id(51), id(2), FeedbackKind::Feedback, "   ".into(), None);
    assert!(!blank_fb.valid());

    let empty_anchor_fb = Feedback::operator(
        id(52),
        id(2),
        FeedbackKind::Feedback,
        "Empty anchor".into(),
        Some(Anchor {
            tab_id: id(4),
            row_ids: Vec::new(),
            column_ids: vec![id(11)],
        }),
    );
    assert!(!empty_anchor_fb.valid());

    let oversized_fb = Feedback::operator(
        id(53),
        id(2),
        FeedbackKind::Feedback,
        "Too wide".into(),
        Some(Anchor {
            tab_id: id(4),
            row_ids: (1..=11).map(id).collect(),
            column_ids: (12..=21).map(id).collect(), // 11 * 10 = 110 > 100
        }),
    );
    assert!(!oversized_fb.valid());
}
