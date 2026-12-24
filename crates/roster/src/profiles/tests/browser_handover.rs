//! A held browser given to the person and back.
use super::{swarm_access::connect, *};
use crate::profiles::{
    access::Failure,
    browsers::{
        Detail,
        handover::{Handover, HandoverState},
    },
};

const HELD: &str = include_str!("../browsers/fixtures/browser-default-held.json");

/// The held browser's detail with this `handover`.
fn held(handover: Value) -> Value {
    let mut held: Value = serde_json::from_str(HELD).unwrap();
    held["browser"]["holder"]["handover"] = handover.clone();
    held["holder"]["handover"] = handover;
    held["holder"]["handover_reason"] = json!("The site shows a robot check.");
    held
}

#[test]
fn a_handover_that_cannot_be_read_is_none_and_keeps_the_hold() {
    let since = "2026-11-27T10:14:00Z";
    let read = |handover: Value| {
        let detail: Detail = serde_json::from_value(held(handover)).expect("the record");
        let holder = detail.holder.expect("its hold");
        assert_eq!(
            holder.handover_reason.as_deref(),
            Some("The site shows a robot check.")
        );
        let listed = detail.browser.holder.expect("its hold, as listed");
        assert_eq!(listed.handover, holder.handover);
        holder.handover
    };
    for (word, state) in [
        ("asked", HandoverState::Asked),
        ("with_person", HandoverState::WithPerson),
    ] {
        let handover = Handover {
            state,
            since: since.into(),
        };
        let known = read(json!({ "state": word, "since": since }));
        assert_eq!(known, Some(handover), "{word}");
    }
    for unread in [
        Value::Null,
        json!({ "state": "offered", "since": since }),
        json!("asked"),
    ] {
        assert_eq!(read(unread.clone()), None, "{unread}");
    }
}

#[test]
fn only_a_core_that_lists_handovers_is_asked_for_one() {
    let taken = held(json!({ "state": "with_person", "since": "2026-11-27T10:14:00Z" }));
    let (_dir, c, server) = connect(
        "browser_handover_v1",
        vec![(200, taken), (200, held(Value::Null))],
    );
    let taken = c.take_browser_window("signed-in-browser").unwrap();
    let handover = taken.holder.unwrap().handover.unwrap();
    assert_eq!(handover.state, HandoverState::WithPerson);
    let given = c.give_browser_back("signed-in-browser").unwrap();
    assert_eq!(given.holder.unwrap().handover, None);
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("post /api/browsers/signed-in-browser/handover "));
    assert!(requests[2].starts_with("post /api/browsers/signed-in-browser/handover/done "));

    let (_dir, c, server) = connect("preview_browsers_v1", Vec::new());
    for asked in [
        c.take_browser_window("signed-in-browser"),
        c.give_browser_back("signed-in-browser"),
    ] {
        assert_eq!(asked, Err(Failure::Connection(Error::Unsupported)));
    }
    assert_eq!(server.join().unwrap().len(), 1);
}
