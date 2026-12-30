use gpui::TestAppContext;
use serde_json::{Value, json};

use super::super::tests::{
    DESKTOP, MOVE, drawn, fixture, hold_requests, page, press, request_id, send_held, sent,
    two_machines,
};
use super::*;
use crate::desktop::tests::{FakeCore, FakeReply};

const DELETE: &str = "/api/profile/home/copies/delete";
const MACHINES: &str = "/api/profile/machines";
const FIRST: &str = "019a7e1f4c207b118a203c40d5e6f700";
const SECOND: &str = "019a7e1f4c207b118a203c40d5e6f704";

/// `server`'s machines from now on, with `copies` on `desktop`.
fn left(server: &FakeCore, label: &str, home: bool, state: &str, copies: Value) {
    let mut desktop = json!({"id": DESKTOP, "name": "desktop", "home": !home, "state": state});
    if !copies.is_null() {
        desktop["home_copies"] = copies;
    }
    let machines = json!({"machines": [
        {"id": format!("machine-{label}"), "name": "laptop", "home": home, "state": "online"},
        desktop
    ]});
    server.route("GET", MACHINES, FakeReply::ok(machines));
}

fn a_copy(move_id: &str, kind: &str) -> Value {
    json!({"move_id": move_id, "kind": kind, "bytes": 5_304_000_000_u64})
}

/// Home and back leaves two copies of one kind on the same machine.
#[gpui::test]
fn each_press_deletes_the_one_copy_it_names(cx: &mut TestAppContext) {
    let label = "copies";
    let server = two_machines(label);
    let (first, second) = (a_copy(FIRST, "before_move"), a_copy(SECOND, "before_move"));
    let odd = a_copy("019a7e1f4c207b118a203c40d5e6f705", "snapshot");
    left(&server, label, true, "online", json!([first, second, odd]));
    let (section, cx) = page(&server, cx);
    assert!(cx.debug_bounds("machine-copy-delete-1-0").is_some());
    assert!(
        cx.debug_bounds("machine-copy-delete-1-2").is_none(),
        "not known"
    );
    assert!(cx.debug_bounds("machine-copies-elsewhere-1").is_none());

    let lists = || sent(&server, "GET", MACHINES).len();
    let note = Section::copy_note;
    let said = "desktop didn\u{2019}t say whether the copy is gone.";
    let unknown = json!({"detail": {"code": "outcome_unknown", "message": said}});
    let changed = fixture!("error-home-copy-changed");
    let offline = fixture!("error-home-copy-offline");
    // Part of the copy may be gone, which Core's sentence doesn't say.
    let broken = json!({"detail": {"code": "unavailable", "message": "input/output error"}});
    let ours = "Whether the copy on desktop was deleted isn\u{2019}t known. If it is still \
                listed, you can delete it again.";
    let which = " The copy of move e6f704 is still listed.";
    for (status, reply, ours) in [
        (504, unknown, None),
        (503, broken, Some(ours)),
        (409, changed, None),
        (409, offline, None),
    ] {
        let theirs = reply["detail"]["message"].as_str().unwrap().to_owned();
        server.enqueue("POST", DELETE, FakeReply::json(status, reply));
        let before = lists();
        press("machine-copy-delete-1-1", cx);
        press("copy-delete-confirm", cx);
        assert_eq!(lists(), before + 1);
        let mut expected = ours.map_or(theirs, str::to_owned);
        if status != 409 {
            expected.push_str(which);
        }
        section.read_with(cx, |section, _| assert_eq!(note(section), Some(expected)));
    }
    let asked = sent(&server, "POST", DELETE);
    assert_eq!(asked.len(), 4, "one for each press");
    for request in &asked {
        let named = json!({"machine": DESKTOP, "kind": "before_move", "move_id": SECOND});
        assert_eq!(request.json(), named);
    }
    let ids: std::collections::HashSet<_> = asked.iter().map(request_id).collect();
    assert_eq!(ids.len(), 4);
    section.update(cx, |section, cx| section.reload(cx));
    drawn(cx);
    section.read_with(cx, |section, _| assert_eq!(note(section), None));

    // Gone while the question was read.
    press("machine-copy-delete-1-1", cx);
    left(
        &server,
        label,
        true,
        "online",
        json!([a_copy(FIRST, "before_move")]),
    );
    section.update(cx, |section, cx| section.reload_machines_only(cx));
    drawn(cx);
    press("copy-delete-confirm", cx);
    assert_eq!(sent(&server, "POST", DELETE).len(), 4);
    section.read_with(cx, |section, _| assert!(note(section).is_some()));

    // One that is alone can't be taken for another.
    let unknown = json!({"detail": {"code": "outcome_unknown", "message": said}});
    server.enqueue("POST", DELETE, FakeReply::json(504, unknown));
    press("machine-copy-delete-1-0", cx);
    press("copy-delete-confirm", cx);
    section.read_with(cx, |section, _| {
        assert_eq!(note(section).as_deref(), Some(said))
    });

    server.enqueue("POST", DELETE, FakeReply::ok(fixture!("home-copy-deleted")));
    press("machine-copy-delete-1-0", cx);
    left(&server, label, true, "online", Value::Null);
    press("copy-delete-confirm", cx);
    section.read_with(cx, |section, _| assert_eq!(note(section), None));
    assert!(cx.debug_bounds("machine-copy-delete-1-0").is_none());
}

/// The list on its way when a deletion is answered can be of before it: nothing is
/// deleted by it, only by the one read after.
#[gpui::test]
fn the_next_deletion_waits_for_a_list_read_after_the_last(cx: &mut TestAppContext) {
    let label = "copies-outdated";
    let server = two_machines(label);
    let (first, second) = (a_copy(FIRST, "before_move"), a_copy(SECOND, "before_move"));
    left(&server, label, true, "online", json!([first, second]));
    let (section, cx) = page(&server, cx);
    let before = section.update(cx, |section, _| {
        section.reading = true;
        section.machine_entries().to_vec()
    });
    server.enqueue("POST", DELETE, FakeReply::ok(fixture!("home-copy-deleted")));
    left(&server, label, true, "online", json!([first]));
    press("machine-copy-delete-1-1", cx);
    press("copy-delete-confirm", cx);
    assert_eq!(sent(&server, "POST", DELETE).len(), 1);
    assert!(cx.debug_bounds("machine-copy-delete-1-0").is_none());

    section.update(cx, |section, cx| section.finish_list(Ok(before), cx));
    drawn(cx);
    assert!(cx.debug_bounds("machine-copy-delete-1-0").is_some());
    assert!(cx.debug_bounds("machine-copy-delete-1-1").is_none());
}

/// The page that sent a deletion can be closed before the answer, and others of the
/// profile are open: all wait for it, and go by the list read after it.
#[gpui::test]
fn a_deletion_counts_on_every_page_of_the_profile(cx: &mut TestAppContext) {
    let label = "copies-pages";
    let server = two_machines(label);
    let (first, second) = (a_copy(FIRST, "before_move"), a_copy(SECOND, "before_move"));
    left(&server, label, true, "online", json!([first, second]));
    let [mut one, mut two, mut three] = [(); 3].map(|()| cx.clone());
    let (asking, vcx) = page(&server, &mut one);
    let beside = page(&server, &mut two);
    server.enqueue("POST", DELETE, FakeReply::ok(fixture!("home-copy-deleted")));
    press("machine-copy-delete-1-1", vcx);
    hold_requests();
    press("copy-delete-confirm", vcx);
    vcx.update(|window, _| window.remove_window());
    drop(asking);
    let mut pages = [beside, page(&server, &mut three)];
    for (section, cx) in &mut pages {
        drawn(cx);
        assert!(cx.debug_bounds("machine-copy-delete-1-0").is_none());
        assert!(cx.debug_bounds("machine-copy-delete-1-1").is_none());
        // Only the page that sent it could say how it ended.
        section.read_with(&**cx, |section, _| assert!(!section.saving()));
    }

    left(&server, label, true, "online", json!([first]));
    send_held();
    for (_, cx) in &mut pages {
        drawn(cx);
        assert!(cx.debug_bounds("machine-copy-delete-1-0").is_some());
        assert!(cx.debug_bounds("machine-copy-delete-1-1").is_none());
    }
    assert_eq!(sent(&server, "POST", DELETE).len(), 1);
}

/// The first list of a page can be of before a deletion that is answered meanwhile,
/// and there is no connection yet to read another with.
#[gpui::test]
fn a_deletion_answered_during_the_first_read_leads_to_another(cx: &mut TestAppContext) {
    let label = "copies-first-read";
    let server = two_machines(label);
    let left_over = json!([a_copy(FIRST, "before_move")]);
    left(&server, label, true, "online", left_over);
    let profile = server.profile();
    let profile_id = profile.item().profile_id.clone();
    let window = cx.add_window(|_, cx| Section::with_service(profile, None, cx));
    let unread = window.read_with(cx, |section, _| section.connection.is_none());
    assert!(unread.unwrap());
    cx.update(|cx| deletion_answered(cx, &profile_id));

    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    cx.simulate_resize(gpui::size(px(1000.), px(2000.)));
    drawn(&mut cx);
    assert!(cx.debug_bounds("machine-copy-delete-1-0").is_some());
}

/// Of two copies one is listed after a deletion that isn't known: the note says
/// whether that is the one that was meant.
#[gpui::test]
fn a_note_names_the_copy_that_was_meant_by_what_is_listed(cx: &mut TestAppContext) {
    let mut told = Vec::new();
    for (label, listed) in [("meant-stays", FIRST), ("meant-gone", SECOND)] {
        let server = two_machines(label);
        let (first, second) = (a_copy(FIRST, "before_move"), a_copy(SECOND, "before_move"));
        left(&server, label, true, "online", json!([first, second]));
        let (section, cx) = page(&server, cx);
        let unknown = json!({"detail": {"code": "outcome_unknown", "message": "Not known."}});
        server.enqueue("POST", DELETE, FakeReply::json(504, unknown));
        press("machine-copy-delete-1-0", cx);
        let alone = json!([a_copy(listed, "before_move")]);
        left(&server, label, true, "online", alone);
        press("copy-delete-confirm", cx);
        told.push(section.read_with(cx, |section, _| section.copy_note().unwrap()));
        cx.update(|window, _| window.remove_window());
    }
    let expected = [
        "Not known. The copy of move e6f700 is still listed.",
        "Not known. The copy of move e6f700 isn\u{2019}t listed any more.",
    ];
    assert_eq!(told, expected);
}

#[gpui::test]
fn copies_are_deleted_only_on_a_home_at_rest(cx: &mut TestAppContext) {
    let label = "copies-away";
    let server = two_machines(label);
    left(
        &server,
        label,
        true,
        "online",
        json!([a_copy(FIRST, "set_aside")]),
    );
    let (section, vcx) = page(&server, cx);
    press("machine-copy-delete-1-0", vcx);
    assert!(vcx.debug_bounds("copy-delete-confirm").is_some());
    // Closed for a pause that this page didn't see coming.
    let moving = FakeReply::json(503, fixture!("error-home-moving"));
    server.route("GET", MOVE, moving);
    section.update(vcx, |section, cx| section.read_home_move(cx));
    drawn(vcx);
    assert!(vcx.debug_bounds("machine-copy-delete-1-0").is_none());
    // The question was of before that move, also once Delete is there again.
    let mut failed = fixture!("home-move-failed");
    failed["move"]["failure"]["home"]["id"] = json!(format!("machine-{label}"));
    server.route("GET", MOVE, FakeReply::ok(failed));
    vcx.executor()
        .advance_clock(std::time::Duration::from_secs(30));
    drawn(vcx);
    assert!(vcx.debug_bounds("machine-copy-delete-1-0").is_some());
    assert!(vcx.debug_bounds("copy-delete-confirm").is_none());
    server.route("GET", MOVE, FakeReply::ok(json!({"move": null})));

    let mut joined = server.identity_json();
    joined["home"] = json!(false);
    server.route("GET", "/api/profile", FakeReply::ok(joined));
    for (kind, told) in [("set_aside", true), ("snapshot", false)] {
        left(
            &server,
            label,
            false,
            "online",
            json!([a_copy(FIRST, kind)]),
        );
        let (_, vcx) = page(&server, cx);
        assert!(vcx.debug_bounds("machine-copy-delete-1-0").is_none());
        let line = vcx.debug_bounds("machine-copies-elsewhere-1");
        assert_eq!(line.is_some(), told, "{kind}");
    }
}

#[gpui::test]
fn disconnecting_names_the_copies_and_what_is_not_told(cx: &mut TestAppContext) {
    let moved = fixture!("home-move-done");
    let going = fixture!("home-move");
    let none = json!({"move": null});
    let before_move = a_copy(FIRST, "before_move");
    let set_aside = a_copy(SECOND, "set_aside");
    let both = json!([before_move, set_aside]);
    let untold = "desktop may keep copies from a move of the home that can\u{2019}t be seen now.";
    let again = "on desktop after the disconnect and can be deleted only once desktop has joined \
                 this profile again.";
    for (nth, (latest, state, copies, ends)) in [
        (
            Some(&moved),
            "online",
            both,
            vec![
                "it kept when the home moved, 4.9 GB. Delete it first if you don\u{2019}t need it."
                    .to_owned(),
                "on it, 4.9 GB. It may be the only copy of the profile\u{2019}s records. Delete it \
                 first if you don\u{2019}t need it."
                    .to_owned(),
                format!("They stay {again}"),
            ],
        ),
        (
            Some(&moved),
            "online",
            json!([before_move, a_copy(SECOND, "before_move")]),
            vec![
                "home moved (move e6f700), 4.9 GB. Delete it first if you don\u{2019}t need it."
                    .to_owned(),
                "home moved (move e6f704), 4.9 GB. Delete it first if you don\u{2019}t need it."
                    .to_owned(),
                format!("They stay {again}"),
            ],
        ),
        // Not to be deleted now, or never.
        (
            Some(&going),
            "online",
            json!([set_aside]),
            vec![
                "profile\u{2019}s records.".to_owned(),
                format!("It stays {again}"),
            ],
        ),
        (
            Some(&moved),
            "online",
            json!([a_copy(FIRST, "snapshot")]),
            vec![
                "left on it, 4.9 GB.".to_owned(),
                format!("It stays {again}"),
            ],
        ),
        (
            Some(&moved),
            "offline",
            Value::Null,
            vec![untold.to_owned()],
        ),
        (Some(&moved), "online", Value::Null, vec![untold.to_owned()]),
        (Some(&moved), "online", json!([]), vec![]),
        (Some(&none), "offline", Value::Null, vec![]),
        (None, "offline", Value::Null, vec![untold.to_owned()]),
    ]
    .into_iter()
    .enumerate()
    {
        let label = format!("copies-disconnect-{nth}");
        let server = two_machines(&label);
        let reply = match latest {
            Some(body) => FakeReply::ok(body.clone()),
            None => FakeReply::refused(404, "not_found", "the API has no such route"),
        };
        server.route("GET", MOVE, reply);
        left(&server, &label, true, state, copies);
        let (section, vcx) = page(&server, cx);
        let lines = section.read_with(vcx, |section, cx| {
            section.copies_before_disconnect(DESKTOP, cx)
        });
        assert_eq!(lines.len(), ends.len(), "{nth}: {lines:?}");
        for (line, end) in lines.iter().zip(ends) {
            assert!(line.ends_with(&end), "{nth}: {line}");
        }
    }

    for (copy, last) in [
        (before_move, "The profile as it is now stays."),
        (set_aside, copy::ONLY_COPY),
    ] {
        let left = serde_json::from_value(copy).unwrap();
        assert!(consequence(&left, "desktop").ends_with(last));
    }
}

#[gpui::test]
fn a_404_move_refresh_clears_none_yet_and_fails_closed(cx: &mut TestAppContext) {
    let label = "copies-move-404-refresh";
    let server = two_machines(label);
    left(&server, label, true, "offline", Value::Null);
    let (section, cx) = page(&server, cx);
    section.read_with(cx, |section, cx| {
        assert_eq!(section.home_move.latest, Some(HomeMoves::NoneYet));
        assert!(section.copies_before_disconnect(DESKTOP, cx).is_empty());
        assert!(section.offers_home_move(DESKTOP, cx));
    });
    assert!(cx.debug_bounds("machine-move-home-1").is_some());

    press("machine-move-home-1", cx);
    section.read_with(cx, |section, _| {
        assert!(section.home_move.check.is_some());
    });
    assert!(cx.debug_bounds("home-move-start").is_some());

    // Reroute /api/profile/home/move to 404 and refresh the same section.
    server.route(
        "GET",
        MOVE,
        FakeReply::refused(404, "not_found", "the API has no such route"),
    );
    section.update(cx, |section, cx| section.reload(cx));
    drawn(cx);
    section.read_with(cx, |section, cx| {
        assert_eq!(section.home_move.latest, None);
        assert!(section.home_move.check.is_none());
        assert_eq!(
            section.copies_before_disconnect(DESKTOP, cx),
            vec!["desktop may keep copies from a move of the home that can\u{2019}t be seen now."]
        );
        assert!(!section.offers_home_move(DESKTOP, cx));
    });
    assert!(cx.debug_bounds("machine-move-home-1").is_none());
    assert!(cx.debug_bounds("home-move-start").is_none());
}

/// Home and back leaves two of one kind: each says by the end of its move's ID which
/// it is, wherever it is named. One alone is named without.
#[test]
fn two_copies_of_a_kind_are_told_apart() {
    let copies = json!([
        a_copy(FIRST, "before_move"),
        a_copy(SECOND, "before_move"),
        a_copy("019a7e1f4c207b118a203c40d5e6f705", "set_aside"),
    ]);
    let copies: Vec<HomeCopy> = serde_json::from_value(copies).unwrap();
    let row = |copy: usize| listed_as(&copies[copy], &copies);
    assert_eq!(row(0), "Kept when the home moved (move e6f700): 4.9 GB");
    assert_eq!(row(1), "Kept when the home moved (move e6f704): 4.9 GB");
    assert_eq!(row(2), "Finished copy of a move that failed: 4.9 GB");
    assert_eq!(
        copy::copy_called(&copies[1], "desktop", &copies),
        "what desktop kept when the home moved (move e6f704)"
    );
    assert_eq!(
        copy::copy_called(&copies[1], "desktop", &copies[1..]),
        "what desktop kept when the home moved"
    );
}
