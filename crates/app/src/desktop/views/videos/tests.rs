use chrono::NaiveDate;

use super::*;

fn record(id: u64, video: &str, created_at: &str) -> Record {
    Record {
        id,
        video_id: video.into(),
        number: 1,
        author_id: "a".into(),
        author_name: "north".into(),
        agent_name: None,
        title: format!("Title {id}"),
        created_at: created_at.into(),
        duration_ms: 1_000,
        width: 1920,
        height: 1080,
        media_type: "video/mp4".into(),
        bytes: 1,
        sha256: String::new(),
        still: None,
        supersedes_id: None,
        superseded_by: None,
    }
}

#[test]
fn pages_join_under_one_day_and_a_video_that_moved_is_held_once() {
    let today = NaiveDate::from_ymd_opt(2026, 1, 20).unwrap();
    let mut held = Held::default();
    held.add(
        vec![
            record(9, "x", "2026-01-10T12:00:00Z"),
            record(8, "y", "2026-01-08T12:00:00Z"),
        ],
        today,
    );
    // The page after starts on the day the one before ended on.
    held.add(vec![record(7, "z", "2026-01-08T11:00:00Z")], today);
    assert_eq!(&*held.groups(), [1, 2]);
    // Another version of the first video arrives further down.
    held.add(vec![record(10, "x", "2026-01-06T12:00:00Z")], today);
    let ids: Vec<u64> = held.records.iter().map(|record| record.id).collect();
    assert_eq!(ids, [8, 7, 10]);
    assert_eq!(&*held.groups(), [2, 1]);
    assert_eq!(held.words.len(), 6);
}

#[test]
fn a_length_reads_as_a_clock() {
    assert_eq!(length(900), "0:00");
    assert_eq!(length(69_999), "1:09");
    assert_eq!(length(3_723_000), "1:02:03");
}
