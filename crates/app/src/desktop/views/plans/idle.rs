//! Count the actual list requests, excluding setup, the roster and badges.
use super::*;
use crate::desktop::views::{
    Data, Section,
    test_core::{BoundViewHarness as Pane, FakeCore, FakeReply, close_window, test_folders},
};
use agent_interface_model::{View, ViewKind};
use agent_interface_roster::profiles::ListChange;
use gpui::WindowHandle;
use serde_json::{Value, json};
use std::time::Duration;

const STREAM: &str = "/api/stream?kinds=documents.changed,sheets.changed,responses.changed,decisions.changed,plans.changed,videos.changed,resync";
const DOCS: &str = "/api/documents?limit=100";
const SHEETS: &str = "/api/sheets?limit=50";
const ANSWERS: &str = "/api/responses?limit=50";
const HEAD: &str = "/api/responses?limit=1";
const QUEUE: &str = "/api/decisions";
const PLANS: &str = "/api/agent-plans";
const AUTHOR: &str = "019a7b201f007a528b136c4d2e9f0a17";
const DOC: &str = "019a7b2c5d107c3e9a412f6b8c0d1e23";
const PLAN: &str = include_str!("../../../../../roster/src/views/fixtures/agent-plan.json");

mod coverage;
mod gaps;

fn answers(name: &str) -> FakeReply {
    FakeReply::ok(answer_page(name))
}

fn answer_page(name: &str) -> Value {
    json!({"items":[{
        "id":1,"agent_name":name,"author_name":"original","author_id":AUTHOR,
        "created_at":"2026-12-05T12:00:00Z","conversation_id":"1",
        "response":{"question":"Ready?", "answer":"Yes.", "action":"Done"}
    }],"has_more":false})
}

fn roster(name: &str) -> FakeReply {
    FakeReply::ok(json!({"items":[{"name":name,"registration_id":AUTHOR,"runtime":"codex"}]}))
}

fn workbook() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../roster/tests/fixtures/sheets-api.json"
    ))
    .unwrap()
}

fn setup(core: &FakeCore) {
    core.delay_hello(STREAM);
    core.route("GET", "/api/agents", roster("builder"));
    core.route(
        "GET",
        DOCS,
        FakeReply::ok(json!({"items":[],"has_more":false})),
    );
    core.route("GET", SHEETS, FakeReply::ok(&workbook()["list"]));
    core.route("GET", ANSWERS, answers("builder"));
    core.route("GET", HEAD, answers("builder"));
    core.route(
        "GET",
        QUEUE,
        FakeReply::raw(
            200,
            include_str!("../../../../../roster/src/views/fixtures/decisions.json"),
        ),
    );
    core.route(
        "GET",
        PLANS,
        FakeReply::raw(
            200,
            include_str!("../../../../../roster/src/views/fixtures/agent-plans.json"),
        ),
    );
}

fn count(core: &FakeCore, since: usize, path: &str) -> usize {
    core.requests()[since..]
        .iter()
        .filter(|r| r.path == path)
        .count()
}

fn counts(core: &FakeCore, since: usize) -> [usize; 5] {
    let mut reads = [DOCS, SHEETS, ANSWERS, QUEUE, PLANS].map(|path| count(core, since, path));
    reads[2] += count(core, since, HEAD);
    reads
}

fn event(h: &mut Pane, kind: &str, data: Value) {
    // A socket write alone doesn't say whether GPUI has handled the frame.
    let before = h.read(ViewPane::list_frames);
    h.core.push_event_on(STREAM, kind, &data);
    h.wait_until(|pane, cx| pane.list_frames(cx) > before);
}

fn advance(h: &mut Pane, seconds: u64) {
    h.visual
        .executor()
        .advance_clock(Duration::from_secs(seconds));
    h.visual.run_until_parked();
}

fn plan(pane: &ViewPane, cx: &gpui::App) -> Arc<Fleet> {
    pane.plans.as_ref().unwrap().read(cx).frame.fleet.clone()
}

fn author(pane: &ViewPane) -> Option<&str> {
    let Some(Data::Reports(page)) = &pane.data else {
        return None;
    };
    page.items.first().map(|item| item.author.as_str())
}

fn ready(pane: &ViewPane, cx: &gpui::App) -> bool {
    if let Some(sheets) = &pane.sheets {
        return sheets.read(cx).catalog_ready() && sheets.read(cx).shelf_idle();
    }
    if let Some(plans) = &pane.plans {
        return plans.read(cx).frame.read && !plans.read(cx).reading;
    }
    pane.data.is_some() && pane.source.as_ref().unwrap().advance_poll(Duration::ZERO)
}

fn open(section: Section, cx: &mut gpui::TestAppContext) -> Pane {
    let mut h = Pane::open_section("lists", section, setup, cx);
    h.wait_until(ready);
    h
}

fn signal(h: &mut Pane, kind: &str, path: &str) {
    let since = h.core.request_cursor();
    event(h, kind, json!({}));
    h.drive_until_request(since, "GET", path);
    h.wait_until(ready);
    if kind == "hello" {
        advance(h, if path.starts_with(PLANS) { 5 } else { 3 });
    }
}

fn retry_after_failure(
    cx: &mut gpui::TestAppContext,
    section: Section,
    path: &str,
    kind: &str,
    cadence: u64,
) {
    let mut h = open(section, cx);
    if let Some(plans) = h.read(|pane, _| pane.plans.clone()) {
        let focused = format!("{PLANS}/{AUTHOR}?limit=20");
        h.core.route("GET", &focused, FakeReply::raw(200, PLAN));
        h.update(|_, _, cx| plans.update(cx, |plans, cx| plans.open(AUTHOR.into(), cx)));
        h.wait_until(|_, cx| plans.read(cx).frame.plan.is_some());
    }
    // Advance the feed worker and the GPUI list clock together. Wait for
    // each read to land before measuring the next interval.
    let next = |h: &mut Pane| {
        let since = h.core.request_cursor();
        for seconds in 1..=60 {
            h.read(|pane, _| {
                pane.source
                    .as_ref()
                    .unwrap()
                    .advance_poll(Duration::from_secs(1))
            });
            advance(h, 1);
            h.wait_until(ready);
            let requests = count(&h.core, since, path);
            if requests != 0 {
                assert_eq!(requests, 1);
                return seconds;
            }
        }
        panic!("no request for {path} within a minute");
    };

    // Before hello the original polling cadence supplies the failed read.
    // Each one-shot error gives way to the normal successful route.
    h.core.enqueue("GET", path, FakeReply::raw(500, "{}"));
    assert_eq!(next(&mut h), cadence);
    let fallback = next(&mut h);
    signal(&mut h, "hello", path);
    h.core.enqueue("GET", path, FakeReply::raw(500, "{}"));
    signal(&mut h, kind, path);
    let connected = next(&mut h);
    let recovered = next(&mut h);
    assert_eq!((fallback, connected, recovered), (cadence, cadence, 60));
    h.finish();
}

#[gpui::test]
fn idle_lists_retry_documents(cx: &mut gpui::TestAppContext) {
    retry_after_failure(cx, Section::Documents, DOCS, "documents.changed", 3);
}

#[gpui::test]
fn idle_lists_retry_sheets(cx: &mut gpui::TestAppContext) {
    retry_after_failure(cx, Section::Sheets, SHEETS, "sheets.changed", 3);
}

#[gpui::test]
fn idle_lists_retry_plans(cx: &mut gpui::TestAppContext) {
    retry_after_failure(cx, Section::Plans, PLANS, "plans.changed", 20);
}

#[gpui::test]
fn idle_lists_retry_focused_plan(cx: &mut gpui::TestAppContext) {
    let path = format!("{PLANS}/{AUTHOR}?limit=20");
    retry_after_failure(cx, Section::Plans, &path, "plans.changed", 20);
}

fn visible(h: &mut Pane, window: WindowHandle<ViewPane>, shown: bool) {
    window
        .update(&mut h.visual, |pane, _, cx| {
            if pane.set_visible(shown, false, cx).0 {
                pane.wake(cx);
            }
        })
        .unwrap();
}

fn other_window(
    h: &mut Pane,
    section: Section,
    cx: &mut gpui::TestAppContext,
) -> WindowHandle<ViewPane> {
    let agents = h.read(|pane, _| pane.agents.clone());
    let window = cx.add_window(|window, cx| {
        let mut pane = ViewPane::new_bound(
            View::of(ViewKind::Reports),
            h.core.connection(),
            agents,
            test_folders(),
            window,
            cx,
        );
        if !section.opens_in_pane() {
            pane.make_quick(cx);
        }
        pane.open_section(section, window, cx);
        pane
    });
    visible(h, window, true);
    window
}

#[gpui::test]
fn idle_lists_one_minute_before_and_after_hello(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Plans, cx);
    let others = [
        Section::Documents,
        Section::Sheets,
        Section::Responses,
        Section::Waiting,
    ]
    .map(|section| other_window(&mut h, section, cx));
    let roots = others.map(|w| w.root(cx).unwrap());
    let settled = |pane: &ViewPane, cx: &gpui::App| {
        ready(pane, cx) && roots.iter().all(|w| ready(w.read(cx), cx))
    };
    h.wait_until(settled);
    let minute = |h: &mut Pane| {
        let since = h.core.request_cursor();
        for _ in 0..60 {
            for w in others {
                w.read_with(&h.visual, |pane, _| {
                    pane.source
                        .as_ref()
                        .unwrap()
                        .advance_poll(Duration::from_secs(1))
                })
                .unwrap();
            }
            advance(h, 1);
            h.wait_until(settled);
        }
        counts(&h.core, since)
    };
    let before = minute(&mut h);
    assert_eq!(before, [20, 20, 20, 20, 3]);
    let since = h.core.request_cursor();
    event(&mut h, "hello", json!({"cursor":"c1"}));
    for path in [DOCS, SHEETS, ANSWERS, QUEUE, PLANS] {
        h.drive_until_request(since, "GET", path);
    }
    h.wait_until(settled);
    assert_eq!(count(&h.core, 0, STREAM), 1);
    assert_eq!(counts(&h.core, since), [1; 5]);
    let after = minute(&mut h);
    assert_eq!((before, after), ([20, 20, 20, 20, 3], [1; 5]));
    // Another window keeps the stream alive. Showing Plans during a
    // previous read still needs its own fresh reply, without another hello.
    let since = h.core.request_cursor();
    h.update(|pane, _, cx| {
        pane.plans
            .as_ref()
            .unwrap()
            .update(cx, |plans, cx| plans.refresh(cx));
        pane.set_visible(false, false, cx);
        pane.set_visible(true, false, cx);
        pane.wake(cx);
    });
    h.wait_until(settled);
    assert_eq!(count(&h.core, since, PLANS), 2);
    assert_eq!(count(&h.core, 0, STREAM), 1);
    drop(roots);
    for w in others {
        close_window(&mut h.visual, w);
    }
    h.finish();
}

#[gpui::test]
fn idle_lists_plan_burst_keeps_same_revision_dependency(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Plans, cx);
    signal(&mut h, "hello", PLANS);
    let since = h.core.request_cursor();
    let mut fleet: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/views/fixtures/agent-plans.json"
    ))
    .unwrap();
    let change = json!({"author_id":AUTHOR,"revision_id":fleet["plans"][0]["revision_id"],"cause":"dependency"});
    event(&mut h, "plans.changed", change.clone());
    h.drive_until_request(since, "GET", PLANS);
    h.wait_until(ready);
    for _ in 1..10 {
        event(&mut h, "plans.changed", change.clone());
    }
    fleet["plans"][0]["directions"][0]["work"][0]["waits_on"][0]["title"] = json!("New wording");
    h.core.route("GET", PLANS, FakeReply::ok(fleet));
    advance(&mut h, 4);
    assert_eq!(count(&h.core, since, PLANS), 1);
    advance(&mut h, 1);
    h.wait_until(|pane, cx| {
        plan(pane, cx).plans[0].directions[0].below()[0].waits_on[0].title == "New wording"
    });
    advance(&mut h, 5);
    assert_eq!(count(&h.core, since, PLANS), 2);
    h.finish();
}

#[gpui::test]
fn idle_lists_response_changed_during_read_bypasses_unchanged_head(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Responses, cx);
    signal(&mut h, "hello", ANSWERS);
    let held = h.core.enqueue_held("GET", ANSWERS, answers("first"));
    let since = h.core.request_cursor();
    event(&mut h, "responses.changed", json!({"id":2}));
    h.drive_until_request(since, "GET", ANSWERS);
    h.core.route("GET", ANSWERS, answers("last"));
    event(&mut h, "responses.changed", json!({"id":3}));
    advance(&mut h, 2);
    assert_eq!(count(&h.core, since, ANSWERS), 1);
    held.release();
    advance(&mut h, 1);
    h.wait_until(|pane, _| author(pane) == Some("last"));
    assert_eq!(count(&h.core, since, ANSWERS), 2);
    assert_eq!(count(&h.core, since, HEAD), 0);
    h.finish();
}

#[gpui::test]
fn idle_lists_resync_lets_a_slow_reply_land_before_the_trailing_read(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = open(Section::Responses, cx);
    signal(&mut h, "hello", ANSWERS);
    let held = h.core.enqueue_held("GET", ANSWERS, answers("old"));
    let since = h.core.request_cursor();
    event(&mut h, "responses.changed", json!({"id":2}));
    h.drive_until_request(since, "GET", ANSWERS);
    h.core.route("GET", ANSWERS, answers("new"));
    event(&mut h, "resync", json!({}));
    held.release();
    h.wait_until(ready);
    assert_eq!(h.read(|pane, _| author(pane).unwrap().to_owned()), "old");
    advance(&mut h, 3);
    h.wait_until(ready);
    assert_eq!(count(&h.core, since, ANSWERS), 2);
    assert_eq!(h.read(|pane, _| author(pane).unwrap().to_owned()), "new");
    h.finish();
}

#[gpui::test]
fn idle_lists_failed_roster_then_rename_and_disappearance(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Responses, cx);
    h.wait_until(|pane, _| pane.agents.freshly_registered("builder"));
    let since = h.core.request_cursor();
    let empty = || FakeReply::ok(json!({"items":[]}));
    let other = |name: &str| {
        FakeReply::ok(json!({"items":[{"name":name,"registration_id":DOC,"runtime":"codex"}]}))
    };
    for (reply, label, failed, reads) in [
        (FakeReply::raw(500, "{}"), None, true, 0),
        (roster("renamed"), Some("renamed"), false, 1),
        (empty(), Some("original"), false, 2),
        (empty(), None, false, 2),
        // No row names this registration. Only its addition is ignored.
        (other("second"), None, false, 2),
        (other("third"), None, false, 3),
        (empty(), None, false, 4),
    ] {
        h.core.route("GET", "/api/agents", reply);
        let seq = crate::roster::next_read_seq();
        if let Some(label) = label {
            h.core.route("GET", ANSWERS, answers(label));
        }
        h.read(|pane, _| pane.agents.read_now());
        h.wait_until(|pane, _| {
            pane.agents
                .listing(pane.connection.as_ref().unwrap())
                .is_some_and(|list| {
                    list.seq > seq && pane.listing_seq == list.seq && list.views.is_err() == failed
                })
                && label.is_none_or(|name| author(pane) == Some(name))
        });
        h.wait_until(ready);
        assert_eq!(count(&h.core, since, ANSWERS), reads);
    }
    h.finish();
}

#[gpui::test]
fn idle_lists_hidden_release_and_reopen_once(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Plans, cx);
    let window = h.window;
    h.drive_until_request(0, "GET", STREAM);
    visible(&mut h, window, false);
    h.visual.run_until_parked();
    let since = h.core.request_cursor();
    h.core.wait_for_client_close(STREAM);
    advance(&mut h, 61);
    assert_eq!(counts(&h.core, since), [0; 5]);
    visible(&mut h, window, true);
    h.drive_until_request(since, "GET", PLANS);
    h.drive_until_request(since, "GET", STREAM);
    h.wait_until(ready);
    assert_eq!(count(&h.core, 0, STREAM), 2);
    assert_eq!(count(&h.core, since, PLANS), 1);
    h.finish();
}

#[gpui::test]
fn idle_lists_drop_polls_again_until_reconnected_hello(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Plans, cx);
    signal(&mut h, "hello", PLANS);
    let since = h.core.request_cursor();
    h.core.end_streams(STREAM);
    // Drive the retry timer while the socket worker reports EOF.
    let deadline = std::time::Instant::now() + crate::desktop::views::test_core::TEST_TIMEOUT;
    while count(&h.core, since, STREAM) == 0 {
        assert!(std::time::Instant::now() < deadline);
        advance(&mut h, 1);
        std::thread::yield_now();
    }
    let since = h.core.request_cursor();
    for _ in 0..40 {
        advance(&mut h, 1);
        h.wait_until(ready);
    }
    assert_eq!(count(&h.core, since, PLANS), 2);
    let since = h.core.request_cursor();
    signal(&mut h, "hello", PLANS);
    advance(&mut h, 21);
    assert_eq!(count(&h.core, since, PLANS), 1);
    h.finish();
}

#[gpui::test]
fn idle_lists_matching_plan_links_share_twenty_seconds(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Plans, cx);
    signal(&mut h, "hello", PLANS);
    let path = format!("{PLANS}/{AUTHOR}?limit=20");
    let mut focused: Value = serde_json::from_str(PLAN).unwrap();
    let direction = focused["directions"][0]["node_id"]
        .as_str()
        .unwrap()
        .to_owned();
    focused["directions"][0]["links"] = json!([
        {"kind":"document","document_id":DOC,"title":"Old"},
        {"kind":"response","conversation_id":42,"title":"Before correction"},
        {"kind":"decision","decision_id":"one","title":"Decision"},
        {"kind":"video","video_id":"two","title":"Video"}
    ]);
    h.core.route("GET", &path, FakeReply::ok(&focused));
    let plans = h.read(|pane, _| pane.plans.clone().unwrap());
    h.update(|_, _, cx| plans.update(cx, |plans, cx| plans.open(AUTHOR.into(), cx)));
    h.wait_until(|_, cx| plans.read(cx).frame.plan.is_some());
    let detail = |h: &mut Pane| {
        h.update(|_, _, cx| {
            plans.update(cx, |plans, cx| {
                let act = plans
                    .keyable()
                    .into_iter()
                    .find(|(id, _)| id == &direction)
                    .unwrap()
                    .1
                    .unwrap();
                plans.press(act, cx);
            })
        })
    };
    detail(&mut h);
    let since = h.core.request_cursor();
    for (kind, data) in [
        ("documents.changed", json!({"document_id":"other"})),
        ("decisions.changed", json!({"decision_id":"other"})),
        ("videos.changed", json!({"video_id":"other"})),
        ("sheets.changed", json!({})),
    ] {
        event(&mut h, kind, data);
    }
    advance(&mut h, 5);
    assert_eq!(count(&h.core, since, PLANS), 0);
    focused["directions"][0]["links"][0]["title"] = json!("New");
    h.core.route("GET", &path, FakeReply::ok(&focused));
    event(&mut h, "documents.changed", json!({"document_id":DOC}));
    let title = |cx: &gpui::App, index: usize| {
        plans.read(cx).frame.plan.as_ref().unwrap().directions[0].links[index]
            .title
            .clone()
    };
    h.wait_until(|_, cx| title(cx, 0) == "New");
    focused["directions"][0]["links"][1]["title"] = json!("After correction");
    h.core.route("GET", &path, FakeReply::ok(&focused));
    for id in 100..110 {
        event(&mut h, "responses.changed", json!({"id":id}));
    }
    advance(&mut h, 19);
    assert_eq!(count(&h.core, since, PLANS), 1);
    advance(&mut h, 1);
    h.wait_until(|_, cx| title(cx, 1) == "After correction");
    assert_eq!(count(&h.core, since, PLANS), 2);
    detail(&mut h);
    let since = h.core.request_cursor();
    event(&mut h, "videos.changed", json!({"video_id":"two"}));
    advance(&mut h, 19);
    assert_eq!(count(&h.core, since, PLANS), 0);
    detail(&mut h);
    advance(&mut h, 1);
    h.drive_until_request(since, "GET", &path);
    h.wait_until(ready);

    // An intervening successful read covers the pending target.
    detail(&mut h);
    focused["directions"][0]["links"][2]["title"] = json!("Revised");
    h.core.route("GET", &path, FakeReply::ok(&focused));
    let since = h.core.request_cursor();
    event(&mut h, "decisions.changed", json!({"decision_id":"one"}));
    event(&mut h, "plans.changed", json!({"author_id":AUTHOR}));
    h.wait_until(|_, cx| title(cx, 2) == "Revised");
    // The minute safety read also falls in this interval.
    advance(&mut h, 20);
    h.wait_until(ready);
    detail(&mut h);
    h.wait_until(ready);
    assert_eq!(count(&h.core, since, &path), 2);
    drop(plans);
    h.finish();
}

#[gpui::test]
fn idle_lists_first_switch_to_sheets_keeps_the_live_stream(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Documents, cx);
    signal(&mut h, "hello", DOCS);
    let since = h.core.request_cursor();
    let frames = h.update(|pane, window, cx| {
        pane.open_section(Section::Sheets, window, cx);
        pane.list_frames(cx)
    });
    h.wait_until(ready);
    // A replacement stream would replay hello before this event. Wait for
    // both frames and the shelf request so its connection is counted too.
    let opened = h.core.request_cursor();
    h.core.push_event_on(STREAM, "sheets.changed", &json!({}));
    h.wait_until(|pane, cx| pane.list_frames(cx) >= 2);
    h.drive_until_request(opened, "GET", SHEETS);
    h.wait_until(ready);
    assert_eq!(
        (
            frames,
            count(&h.core, 0, STREAM),
            count(&h.core, since, SHEETS)
        ),
        (1, 1, 2)
    );
    h.finish();
}

#[gpui::test]
fn idle_lists_failed_resync_leaves_a_pending_link_due(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Plans, cx);
    signal(&mut h, "hello", PLANS);
    let path = format!("{PLANS}/{AUTHOR}?limit=20");
    h.core.route("GET", &path, FakeReply::raw(200, PLAN));
    let plans = h.read(|pane, _| pane.plans.clone().unwrap());
    h.update(|_, _, cx| plans.update(cx, |plans, cx| plans.open(AUTHOR.into(), cx)));
    h.wait_until(|_, cx| plans.read(cx).frame.plan.is_some());
    let work = h.read(|_, cx| {
        plans.read(cx).frame.plan.as_ref().unwrap().directions[0].below()[0]
            .node_id
            .clone()
    });
    h.update(|_, _, cx| {
        plans.update(cx, |plans, cx| {
            let act = plans
                .keyable()
                .into_iter()
                .find(|(id, _)| id == &work)
                .unwrap()
                .1
                .unwrap();
            assert!(matches!(act, Act::Detail(..)));
            plans.press(act, cx);
        })
    });
    let since = h.core.request_cursor();
    event(&mut h, "documents.changed", json!({"document_id":DOC}));
    h.drive_until_request(since, "GET", &path);
    h.wait_until(ready);
    event(&mut h, "documents.changed", json!({"document_id":DOC}));
    advance(&mut h, 2);
    // The fleet succeeds but its focused read fails. The linked change
    // still falls due before the failed resync's own 20-second retry.
    h.core.enqueue("GET", &path, FakeReply::raw(500, "{}"));
    event(&mut h, "resync", json!({}));
    h.wait_until(|_, cx| plans.read(cx).frame.error.is_some());
    let since = h.core.request_cursor();
    advance(&mut h, 18);
    h.wait_until(ready);
    assert_eq!(count(&h.core, since, &path), 1);
    drop(plans);
    h.finish();
}

fn open_workbook(h: &mut Pane) {
    let fixture = workbook();
    let mut range = fixture["range"].clone();
    range["order"] = json!("view");
    let id = fixture["list"]["items"][0]["sheet_id"].as_str().unwrap();
    h.core.route_prefix(
        "GET",
        &format!("/api/sheets/{id}/tabs/"),
        FakeReply::ok(range),
    );
    let sheets = h.read(|pane, _| pane.sheets.clone().unwrap());
    h.update(|pane, _, cx| {
        sheets.update(cx, |s, cx| assert!(s.open_sheet_tab_for_test(id, None, cx)));
        pane.during_read(ListChange::Sheets, cx);
    });
    h.wait_until(|_, cx| sheets.read(cx).open_place().is_some());
}

#[gpui::test]
fn idle_lists_back_from_workbook_covers_changes_before_the_read(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Sheets, cx);
    signal(&mut h, "hello", SHEETS);
    open_workbook(&mut h);
    let sheets = h.read(|pane, _| pane.sheets.clone().unwrap());
    // Clear the old stream's replay buffer before the shelf returns.
    h.core.end_streams(STREAM);
    let since = h.core.request_cursor();
    h.update(|_, _, cx| sheets.update(cx, |s, cx| s.back(cx)));
    h.wait_until(|_, cx| !sheets.read(cx).is_open() && sheets.read(cx).shelf_idle());
    assert_eq!(count(&h.core, since, SHEETS), 1);
    drop(sheets);
    h.finish();
}

#[gpui::test]
fn idle_lists_change_during_shelf_refresh_survives_the_reply(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Sheets, cx);
    signal(&mut h, "hello", SHEETS);
    for failed in [false, true] {
        if failed {
            h.core.enqueue("GET", SHEETS, FakeReply::raw(500, "{}"));
        }
        let since = h.core.request_cursor();
        h.update(|pane, _, cx| {
            pane.sheets
                .as_ref()
                .unwrap()
                .update(cx, |s, cx| s.refresh(cx));
            pane.during_read(ListChange::Sheets, cx);
        });
        h.wait_until(ready);
        assert_eq!(count(&h.core, since, SHEETS), 2);
        advance(&mut h, 4);
    }
    h.finish();
}
