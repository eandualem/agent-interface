use std::cell::{Cell, RefCell};

use futures::channel::oneshot;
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

/// How [`request`] goes out in a test.
#[derive(Clone, Copy)]
enum Sending {
    /// Answered before the page goes on, as nothing waits for a thread on the test clock.
    AtOnce,
    /// As in the app.
    #[cfg(target_os = "linux")]
    Apart,
    /// The system has no thread for it.
    Never,
    /// Not before [`send_held`].
    Held,
}

thread_local! {
    static SENDING: Cell<Sending> = const { Cell::new(Sending::AtOnce) };
    static HELD: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

/// Keep the next request until [`send_held`].
pub(super) fn hold_requests() {
    SENDING.set(Sending::Held);
}

/// Send the request that was kept, and have its answer.
pub(super) fn send_held() {
    let send = HELD.take().expect("a request is held");
    send();
}

pub(super) fn apart<T: Send + 'static>(
    thread: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<oneshot::Receiver<T>> {
    match SENDING.get() {
        Sending::AtOnce => {
            let (tell, told) = oneshot::channel();
            let _ = tell.send(work());
            Some(told)
        }
        #[cfg(target_os = "linux")]
        Sending::Apart => crate::desktop::views::apart(thread, work),
        Sending::Never => {
            let _ = thread;
            None
        }
        Sending::Held => {
            let (tell, told) = oneshot::channel();
            HELD.set(Some(Box::new(move || {
                let _ = tell.send(work());
            })));
            Some(told)
        }
    }
}

/// A profile on this computer, its home, and on `desktop`.
pub(super) fn two_machines(label: &str) -> FakeCore {
    let server = FakeCore::start(label);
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
fn a_home_refusing_moves_with_not_found_leaves_moves_unknown_and_offers_no_move_button(
    cx: &mut TestAppContext,
) {
    let server = two_machines("move-older");
    server.route(
        "GET",
        MOVE,
        FakeReply::refused(404, "not_found", "the API has no such route"),
    );
    let (section, cx) = page(&server, cx);
    section.read_with(cx, |section, cx| {
        assert_eq!(section.machine_entries().len(), 2);
        assert_eq!(section.home_move.latest, None);
        assert_eq!(
            section.copies_before_disconnect(DESKTOP, cx),
            vec!["desktop may keep copies from a move of the home that can\u{2019}t be seen now."]
        );
    });
    assert!(cx.debug_bounds("machine-move-home-1").is_none());
}

/// The person agreed to what the first check found. What they agreed to is no
/// more, so they read a new check before anything starts.
#[gpui::test]
fn a_stale_check_leads_to_a_new_one_and_no_second_start(cx: &mut TestAppContext) {
    let server = two_machines("move-stale");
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
    let server = two_machines("move-lost");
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

/// No request went out, so a first start is over, and one repeated is as unknown as
/// its earlier try left it.
#[gpui::test]
fn a_start_that_could_not_be_sent_is_told_and_settles_no_earlier_one(cx: &mut TestAppContext) {
    let server = two_machines("move-unsent");
    let (section, cx) = page(&server, cx);
    let said = Some("The request couldn\u{2019}t be sent. Try again.");
    press("machine-move-home-1", cx);
    SENDING.set(Sending::Never);
    press("home-move-start", cx);
    section.read_with(cx, |section, cx| {
        assert!(section.pending_start(cx).is_none());
        assert_eq!(section.home_move.note.as_deref(), said);
    });
    assert!(sent(&server, "POST", MOVE).is_empty());

    SENDING.set(Sending::AtOnce);
    let lost = FakeReply::json(500, json!({"detail": {"code": "internal", "message": ""}}));
    server.enqueue("POST", MOVE, lost);
    press("machine-move-home-1", cx);
    press("home-move-start", cx);
    SENDING.set(Sending::Never);
    press("home-move-start-again", cx);
    section.read_with(cx, |section, cx| {
        assert!(!section.pending_start(cx).unwrap().in_flight);
        assert_eq!(section.home_move.note.as_deref(), said);
    });
    assert_eq!(sent(&server, "POST", MOVE).len(), 1);
}

/// Two slow answers must not hold up other work that waits for one of GPUI's workers,
/// also on a machine with two processors.
#[cfg(target_os = "linux")]
#[test]
fn slow_checks_and_starts_leave_linux_workers_available() {
    use agent_interface_roster::profiles::Connection;
    use futures::executor::block_on;
    use std::{sync::mpsc, time::Duration};

    SENDING.set(Sending::Apart);
    let platform = gpui_linux::linux_platform(gpui::WindowingModes::HEADLESS);
    let executor = platform.background_executor();
    let core = FakeCore::start("slow-moves");
    let _parked = crate::desktop::profile_reads::tests::leave_two_workers(&executor);

    type Ask = fn(&Connection) -> Result<(), ActionError>;
    let check: Ask = |connection| connection.check_home_move(DESKTOP).map(|_| ());
    let start: Ask = |connection| {
        let id = "019a7e1f4c207b118a203c40d5e6f702";
        connection.start_home_move(DESKTOP, id, id).map(|_| ())
    };
    let free = [(CHECK, check), (MOVE, start)].map(|(path, ask)| {
        let asked = [0, 1].map(|_| {
            let refused = FakeReply::refused(409, "conflict", "A move is under way.");
            let held = core.enqueue_held("POST", path, refused);
            let connection = core.connection();
            let answer = request(&executor, move || ask(&connection));
            held.wait_arrived();
            (held, answer)
        });
        let (probe, ran) = mpsc::channel();
        executor
            .spawn(async move {
                let _ = probe.send(());
            })
            .detach();
        let free = ran.recv_timeout(Duration::from_secs(2)).is_ok();
        for (held, answer) in asked {
            held.release();
            assert!(block_on(answer).is_err());
        }
        free
    });
    assert_eq!(free, [true, true], "checks, starts");
}

/// The page of a machine whose own service gives `replies` once it has said that it is
/// disconnected from its home.
fn member_page<'a>(
    label: &str,
    replies: &[(u16, &str)],
    cx: &'a mut TestAppContext,
) -> (
    FakeCore,
    tempfile::TempDir,
    Entity<Section>,
    &'a mut VisualTestContext,
) {
    let core = FakeCore::start(label);
    for path in ["/api/profile/machines", "/api/profile/upgrade"] {
        core.route("GET", path, FakeReply::raw(503, ""));
    }
    core.route("GET", "/api/agents", FakeReply::ok(json!({"items": []})));
    let machine = core.connection().identity().installation_id.clone();
    let offline = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../roster/src/profiles/machines/fixtures/profile-offline-disconnected.json"
    ));
    let first = [(200, offline)];
    let replies = first.iter().chain(replies);
    let replies = replies.map(|(status, body)| {
        let mut body: Value = serde_json::from_str(body).unwrap();
        body["profile_id"] = json!(core.profile_id());
        body["machine_id"] = json!(machine);
        (*status, body)
    });
    let (dir, service, _) = super::super::flow_tests::serve_local_service(replies.collect());
    let (section, cx) =
        cx.add_window_view(|_, cx| Section::with_service(core.profile(), Some(service), cx));
    cx.run_until_parked();
    (core, dir, section, cx)
}

/// Core can take minutes to answer these too, so they go out as [`request`] does.
#[gpui::test]
fn continuing_offline_does_not_wait_on_a_gpui_worker(cx: &mut TestAppContext) {
    let continuing = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../roster/src/profiles/machines/fixtures/profile-offline-continuing.json"
    ));
    let (_core, _dir, section, cx) = member_page("offline-apart", &[(200, continuing)], cx);
    hold_requests();
    section.update(cx, |section, cx| section.confirm_continue_offline(cx));
    cx.run_until_parked();
    assert!(section.read_with(cx, |section, _| section.offline.busy));
    send_held();
    cx.run_until_parked();
    section.read_with(cx, |section, _| {
        assert!(!section.offline.busy);
        let status = section.offline.status.as_ref().unwrap();
        assert!(!status.can_continue_offline());
    });
}

#[gpui::test]
fn leaving_does_not_wait_on_a_gpui_worker(cx: &mut TestAppContext) {
    let preflight = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../roster/src/profiles/machines/fixtures/profile-leave-preflight.json"
    ));
    let lost = r#"{"detail": {"code": "internal"}}"#;
    let (_core, _dir, section, cx) =
        member_page("leave-apart", &[(200, preflight), (500, lost)], cx);
    section.update(cx, |section, cx| section.begin_leave(cx));
    cx.run_until_parked();
    hold_requests();
    section.update(cx, |section, cx| section.confirm_leave(cx));
    cx.run_until_parked();
    assert!(section.read_with(cx, |section, _| section.leave.busy));
    send_held();
    cx.run_until_parked();
    section.read_with(cx, |section, cx| {
        assert!(!section.leave.busy);
        assert!(section.pending_leave(cx).is_some(), "its end is unknown");
    });
}

#[gpui::test]
fn disconnecting_a_machine_does_not_wait_on_a_gpui_worker(cx: &mut TestAppContext) {
    use super::super::flow_tests::{MEMBER_ID, REGISTRATION, replace_home};

    let (server, _) = replace_home("disconnect-apart", REGISTRATION);
    let path = format!("/api/profile/machines/{MEMBER_ID}/remove");
    let refused = FakeReply::refused(409, "conflict", "It is busy.");
    server.enqueue("POST", &path, refused);
    let (section, cx) = page(&server, cx);
    hold_requests();
    section.update(cx, |section, cx| {
        section.begin_disconnect(MEMBER_ID.into(), cx);
        section.confirm_disconnect(cx);
    });
    cx.run_until_parked();
    assert!(section.read_with(cx, |section, _| section.disconnect.busy));
    send_held();
    cx.run_until_parked();
    assert!(!section.read_with(cx, |section, _| section.disconnect.busy));
    assert_eq!(sent(&server, "POST", &path).len(), 1);
}

/// A page that can ask whether `builder` can move to another machine.
fn replace_page<'a>(
    label: &str,
    cx: &'a mut TestAppContext,
) -> (FakeCore, Entity<Section>, &'a mut VisualTestContext) {
    use super::super::flow_tests::{DEST_MEMBER_ID, REGISTRATION, replace_home};

    let (server, _) = replace_home(label, REGISTRATION);
    let (section, cx) = page(&server, cx);
    section.update(cx, |section, cx| section.open_replace(cx));
    cx.run_until_parked();
    section.update(cx, |section, cx| {
        section.select_replace_agent("builder".into(), cx);
        section.select_replace_destination(DEST_MEMBER_ID.into(), cx);
    });
    (server, section, cx)
}

#[gpui::test]
fn checking_a_replacement_does_not_wait_on_a_gpui_worker(cx: &mut TestAppContext) {
    let (_server, section, cx) = replace_page("check-apart", cx);
    hold_requests();
    section.update(cx, |section, cx| section.run_replace_check(cx));
    cx.run_until_parked();
    assert!(section.read_with(cx, |section, _| section.replace.checking));
    send_held();
    cx.run_until_parked();
    section.read_with(cx, |section, _| {
        assert!(!section.replace.checking);
        assert!(section.replace.preview.is_some());
    });
}

#[gpui::test]
fn replacing_a_machine_does_not_wait_on_a_gpui_worker(cx: &mut TestAppContext) {
    let (server, section, cx) = replace_page("replace-apart", cx);
    section.update(cx, |section, cx| section.run_replace_check(cx));
    cx.run_until_parked();
    let lost = FakeReply::json(500, json!({"detail": {"code": "internal", "message": ""}}));
    server.enqueue("POST", "/api/agents/builder/replace", lost);
    hold_requests();
    section.update(cx, |section, cx| {
        section.toggle_replace_overlap(cx);
        section.execute_replace(cx);
    });
    cx.run_until_parked();
    assert!(section.read_with(cx, |section, _| section.replace.executing));
    send_held();
    cx.run_until_parked();
    section.read_with(cx, |section, cx| {
        assert!(!section.replace.executing);
        assert!(section.pending_replace(cx).is_some(), "its end is unknown");
    });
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
