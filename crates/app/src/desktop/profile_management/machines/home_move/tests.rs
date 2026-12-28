use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use super::*;
use crate::desktop::tests::{FakeCore, FakeReply, RecordedRequest};

macro_rules! fixture {
    ($name:literal) => {
        serde_json::from_str::<Value>(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../roster/src/profiles/home_move/fixtures/",
            $name,
            ".json"
        )))
        .unwrap()
    };
}
pub(super) use fixture;

pub(super) const MOVE: &str = "/api/profile/home/move";
pub(super) const CHECK: &str = "/api/profile/home/check";
/// The machine that the fixtures move to.
pub(super) const DESKTOP: &str = "1b2c3d4e5f6a7b8c9d0e1f2a8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a";

/// A profile on this computer, its home, and on `desktop`.
pub(super) fn two_machines(label: &str, capabilities: &[&str]) -> FakeCore {
    let server = FakeCore::start_listing(label, capabilities);
    server.route(
        "GET",
        "/api/profile/machines",
        FakeReply::ok(json!({"machines": [
            {"id": format!("machine-{label}"), "name": "laptop", "home": true, "state": "online"},
            {"id": DESKTOP, "name": "desktop", "home": false, "state": "online"}
        ]})),
    );
    server.route("GET", MOVE, FakeReply::ok(json!({"move": null})));
    server.route("POST", CHECK, FakeReply::ok(fixture!("home-check")));
    server
}

pub(super) fn page<'a>(
    server: &FakeCore,
    cx: &'a mut TestAppContext,
) -> (Entity<Section>, &'a mut VisualTestContext) {
    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_service(server.profile(), None, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(2000.)));
    drawn(cx);
    (section, cx)
}

pub(super) fn drawn(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.refresh().unwrap();
    cx.run_until_parked();
}

pub(super) fn press(id: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("{id} is drawn"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    drawn(cx);
}

pub(super) fn sent(server: &FakeCore, method: &str, path: &str) -> Vec<RecordedRequest> {
    let mut sent = server.requests();
    sent.retain(|request| request.method == method && request.path == path);
    sent
}

pub(super) fn request_id(request: &RecordedRequest) -> &str {
    request.header("x-agent-interface-request-id").unwrap()
}

#[gpui::test]
fn an_older_core_is_asked_nothing_and_shows_nothing(cx: &mut TestAppContext) {
    let server = two_machines("move-older", &[]);
    let (section, cx) = page(&server, cx);
    section.read_with(cx, |section, _| {
        assert_eq!(section.machine_entries().len(), 2)
    });
    assert!(cx.debug_bounds("machine-move-home-1").is_none());
    assert!(sent(&server, "GET", MOVE).is_empty());
}

/// The person agreed to what the first check found. What they agreed to is no
/// more, so they read a new check before anything starts.
#[gpui::test]
fn a_stale_check_leads_to_a_new_one_and_no_second_start(cx: &mut TestAppContext) {
    let server = two_machines("move-stale", &["home_moves_v1"]);
    let refused = FakeReply::json(409, fixture!("error-home-check-stale"));
    server.route("POST", MOVE, refused);
    let (section, cx) = page(&server, cx);
    assert!(
        cx.debug_bounds("machine-move-home-0").is_none(),
        "the home itself"
    );

    press("machine-move-home-1", cx);
    press("home-move-start", cx);

    let started = sent(&server, "POST", MOVE);
    assert_eq!(started.len(), 1);
    let check_id = &fixture!("home-check")["check_id"];
    assert_eq!(
        started[0].json(),
        json!({"machine": DESKTOP, "check_id": check_id})
    );
    assert_eq!(sent(&server, "POST", CHECK).len(), 2);
    section.read_with(cx, |section, cx| {
        assert!(section.pending_start(cx).is_none());
        let why = section.home_move.again.as_deref();
        assert_eq!(
            why,
            Some("Check this machine again before starting the move.")
        );
    });
    assert!(
        cx.debug_bounds("home-move-start").is_some(),
        "to read again"
    );
}

/// The reply to the start is lost, the page is closed, and the repeat meets a
/// home that moves: none of it says what became of the first try.
#[gpui::test]
fn a_start_without_an_answer_is_repeated_as_it_was_until_a_read_settles_it(
    cx: &mut TestAppContext,
) {
    let server = two_machines("move-lost", &["home_moves_v1"]);
    // An earlier move to the same machine, which says nothing of this one.
    let mut earlier = fixture!("home-move-failed");
    earlier["move"]["move_id"] = json!("019a7e1f4c207b118a203c40d5e6f700");
    server.route("GET", MOVE, FakeReply::ok(earlier));
    let lost = FakeReply::json(500, json!({"detail": {"code": "internal", "message": ""}}));
    server.enqueue("POST", MOVE, lost);
    let (section, vcx) = page(&server, cx);
    press("machine-move-home-1", vcx);
    press("home-move-start", vcx);
    assert!(vcx.debug_bounds("home-move-start-again").is_some());
    assert!(vcx.debug_bounds("machine-move-home-1").is_none());
    vcx.update(|window, _| window.remove_window());
    drop(section);

    let (section, cx) = page(&server, cx);
    server.enqueue(
        "POST",
        MOVE,
        FakeReply::json(503, fixture!("error-home-moving")),
    );
    press("home-move-start-again", cx);
    let started = sent(&server, "POST", MOVE);
    assert_eq!(started.len(), 2);
    assert_eq!(started[0].json(), started[1].json());
    assert_eq!(request_id(&started[0]), request_id(&started[1]));
    section.read_with(cx, |section, _| {
        let note = section.home_move.note.as_deref();
        assert!(note.is_some_and(|note| note.contains("isn\u{2019}t known yet")));
    });
    assert!(cx.debug_bounds("home-move-start-again").is_some());

    // Nor does a home that this one try didn't reach.
    let detail = json!({"code": "home_unreachable", "message": "The home can't be reached."});
    server.enqueue(
        "POST",
        MOVE,
        FakeReply::json(503, json!({"detail": detail})),
    );
    press("home-move-start-again", cx);
    assert_eq!(sent(&server, "POST", MOVE).len(), 3);
    assert!(cx.debug_bounds("home-move-start-again").is_some());

    server.route("GET", MOVE, FakeReply::ok(fixture!("home-move")));
    section.update(cx, |section, cx| section.reload(cx));
    drawn(cx);
    section.read_with(cx, |section, cx| {
        assert!(section.pending_start(cx).is_none());
        assert!(section.home_move.under_way().is_some());
        assert_eq!(section.home_move.note, None, "it was of the start");
    });
    assert!(cx.debug_bounds("home-move-start-again").is_none());
    assert_eq!(sent(&server, "POST", MOVE).len(), 3);
}

#[test]
fn the_check_says_what_it_could_estimate_and_what_starting_does() {
    let mut check: HomeCheck = serde_json::from_value(fixture!("home-check")).unwrap();
    assert!(startable(&check));
    assert_eq!(
        ahead(&check).unwrap(),
        "4.8 GB is copied first while the profile stays open, which takes about 2 h 51 min."
    );
    assert_eq!(
        pause(&check),
        "The profile then closes while the rest is copied (175.5 MB, about 7 min), and Agent \
         Interface Core restarts on every machine."
    );
    check.ahead_bytes = None;
    check.ahead_seconds = None;
    check.pause_bytes = None;
    check.pause_seconds = None;
    assert_eq!(ahead(&check), None);
    assert_eq!(
        pause(&check),
        "The profile then closes while the rest is copied, and Agent Interface Core restarts on \
         every machine."
    );
    let blocked: HomeCheck = serde_json::from_value(fixture!("home-check-blocked")).unwrap();
    assert!(!startable(&blocked));
}
