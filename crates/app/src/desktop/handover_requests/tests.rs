use super::{Hold, Step};
use crate::desktop::{
    site_requests::SiteRequests,
    tests::{FakeCore, FakeReply},
};
use gpui::{Entity, TestAppContext};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const HELD: &str =
    include_str!("../../../../roster/src/profiles/browsers/fixtures/browser-default-held.json");
const DETAIL: &str = "/api/browsers/signed-in-browser";
const TAKE: &str = "/api/browsers/signed-in-browser/handover";
const DONE: &str = "/api/browsers/signed-in-browser/handover/done";
const TAKEN: &str = "2026-11-27T10:15:00.5Z";

fn wait(
    cx: &mut TestAppContext,
    entity: &Entity<SiteRequests>,
    ready: impl Fn(&SiteRequests) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        cx.run_until_parked();
        if entity.read_with(cx, |requests, _| ready(requests)) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting");
        std::thread::yield_now();
    }
}

/// Whatever a step is answered with but a success, the browser's record says
/// what became of it, and the app never sends it again by itself.
#[gpui::test]
fn the_record_says_what_became_of_a_step_and_only_a_press_sends_one(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let core = FakeCore::start_listing("handover-steps", &["browser_handover_v1"]);
    let mut held: Value = serde_json::from_str(HELD).unwrap();
    held["browser"]["machine"] = json!(core.connection().identity().installation_id);
    let hold: Hold = (
        "signed-in-browser".into(),
        held["holder"]["since"].as_str().unwrap().into(),
    );
    let standing = |handover: Value| {
        let mut held = held.clone();
        held["browser"]["holder"]["handover"] = handover.clone();
        held["holder"]["handover"] = handover;
        held
    };
    // Elsewhere, one asks for longer than the one here, and the person has
    // the other: that one is given back there.
    let away = |id: &str, state: &str, since: &str| {
        let mut away = standing(json!({ "state": state, "since": since }))["browser"].take();
        away["id"] = json!(id);
        away["machine"] = json!("machine-elsewhere");
        away
    };
    let others = [
        away("studio", "asked", "2026-11-27T10:13:59.9Z"),
        away("lab", "with_person", "2026-11-27T10:00:00Z"),
    ];
    let route = |record: &Value| {
        let items = [&record["browser"], &others[0], &others[1]];
        core.route(
            "GET",
            "/api/browsers",
            FakeReply::ok(json!({ "items": items })),
        );
        core.route("GET", DETAIL, FakeReply::ok(record));
    };
    core.route(
        "GET",
        "/api/browser-requests?state=open",
        FakeReply::ok(json!({ "items": [] })),
    );
    route(&standing(
        json!({ "state": "asked", "since": "2026-11-27T10:14:00Z" }),
    ));
    let connection = core.connection();
    let entity = cx.update(|cx| SiteRequests::shared(&connection, cx));
    wait(cx, &entity, |requests| requests.handed().len() == 2);
    entity.read_with(cx, |requests, _| {
        let waiting: Vec<&str> = requests.handed().iter().map(|h| h.id.as_str()).collect();
        assert_eq!(waiting, ["studio", "signed-in-browser"]);
        assert_eq!(
            (requests.count(), requests.handovers_current()),
            (2, Some(true))
        );
    });
    let press = |cx: &mut TestAppContext, step: Step| {
        entity.update(cx, |requests, cx| requests.hand_over(&hold, step, cx));
        wait(cx, &entity, |requests| {
            requests.handovers.step(&hold).is_none()
        });
        entity.read_with(cx, |requests, _| {
            let here = requests.held.iter().find(|held| held.is(&hold)).unwrap();
            let note = requests.handovers.note(&hold).map(str::to_owned);
            (here.with_person(), note)
        })
    };
    let sent = |path: &str| -> Vec<Value> {
        let asked = core.requests();
        let sent = asked.iter().filter(|request| request.path == path);
        sent.map(|request| request.json()).collect()
    };

    // The window opened, and nothing readable said so.
    core.enqueue("POST", TAKE, FakeReply::raw(200, ""));
    route(&standing(json!({ "state": "with_person", "since": TAKEN })));
    assert_eq!(press(cx, Step::Take), (true, None));
    assert_eq!(sent(TAKE), [json!({ "expected_holder_since": hold.1 })]);

    // Busy: the person still has it, reads why, and may press again.
    let busy = "Another step is under way. Try again shortly.";
    core.enqueue("POST", DONE, FakeReply::refused(503, "busy", busy));
    let done = Step::GiveBack(TAKEN.into());
    assert_eq!(press(cx, done.clone()), (true, Some(busy.to_owned())));

    // Given back meanwhile, as by quitting that Chrome: nothing to say.
    core.enqueue(
        "POST",
        DONE,
        FakeReply::refused(409, "conflict", "This handover is over."),
    );
    route(&standing(Value::Null));
    assert_eq!(press(cx, done), (false, None));
    assert_eq!(
        sent(DONE),
        [TAKEN, TAKEN].map(|since| json!({ "expected_handover_since": since }))
    );
    drop(entity);
    cx.run_until_parked();
}

/// The home was away when the agent's reason was read: it is not taken for one that
/// can't be read, nor asked for at each draw, and comes once the browsers are listed.
#[gpui::test]
fn a_reason_refused_while_the_home_moves_is_read_again(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let core = FakeCore::start_listing("handover-moves", &["browser_handover_v1"]);
    let mut held: Value = serde_json::from_str(HELD).unwrap();
    let asks = json!({ "state": "asked", "since": "2026-11-27T10:14:00Z" });
    held["browser"]["machine"] = json!(core.connection().identity().installation_id);
    held["browser"]["holder"]["handover"] = asks.clone();
    held["holder"]["handover"] = asks;
    held["holder"]["handover_reason"] = json!("Please sign in.");
    let listed = FakeReply::ok(json!({ "items": [held["browser"]] }));
    core.route("GET", "/api/browsers", listed);
    let none = FakeReply::ok(json!({ "items": [] }));
    core.route("GET", "/api/browser-requests?state=open", none);
    let moving = FakeReply::refused(503, "home_moving", "The home is moving.");
    core.route("GET", DETAIL, moving);
    let connection = core.connection();
    let entity = cx.update(|cx| SiteRequests::shared(&connection, cx));
    wait(cx, &entity, |requests| requests.handed().len() == 1);
    let asking = entity.read_with(cx, |requests, _| requests.handed()[0].asking().unwrap());
    let ask = |cx: &mut TestAppContext| {
        entity.update(cx, |requests, cx| requests.read_reason(&asking, cx));
        cx.run_until_parked();
        let asked = core.requests();
        asked.iter().filter(|one| one.path == DETAIL).count()
    };
    assert_eq!(ask(cx), 1);
    assert_eq!(ask(cx), 1, "asked again at a draw");

    core.route("GET", DETAIL, FakeReply::ok(&held));
    entity.update(cx, |requests, cx| requests.refresh(cx));
    let deadline = Instant::now() + Duration::from_secs(5);
    while entity.read_with(cx, |requests, _| {
        requests.handovers.reason(&asking).is_none()
    }) {
        assert!(Instant::now() < deadline, "the reason stays unread");
        ask(cx);
    }
    drop(entity);
    cx.run_until_parked();
}
