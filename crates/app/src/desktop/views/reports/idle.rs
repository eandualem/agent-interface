//! A page can arrive before the roster or outlive an author's registration.
use super::runtime;
use crate::desktop::{
    agent_status::start_bound,
    quick::Quick,
    scenarios::{close_browser, open_bound_browser, route_default_core, wait_until},
    views::{
        Data, Section, document_list,
        test_core::{BoundViewHarness, FakeCore, FakeReply},
    },
};
use serde_json::{Value, json};

const RESPONSES: &str = "/api/responses?limit=50";
const DOCUMENTS: &str = "/api/documents?limit=100";

fn answer(id: u64, author: &str, registration: &str) -> Value {
    json!({
        "id":id, "author_name":author, "agent_name":author, "author_id":registration,
        "created_at":"2026-12-05T12:00:00Z", "conversation_id":id.to_string(),
        "response":{"question":"Ship it?", "answer":"Yes.", "action":"Done"}
    })
}

fn page(items: Vec<Value>) -> FakeReply {
    FakeReply::ok(json!({"items":items, "has_more":false}))
}

#[gpui::test]
fn idle_lists_badge_then_open_responses_use_the_existing_roster(cx: &mut gpui::TestAppContext) {
    let core = FakeCore::start("response-counts");
    route_default_core(&core);
    let list = json!({"items":[
        {"name":"worker", "runtime":"codex", "registration_id":"a".repeat(32)},
        {"name":"helper"}
    ]});
    core.route("GET", "/api/agents", FakeReply::ok(&list));
    let first = answer(1, "worker", &"a".repeat(32));
    core.route("GET", RESPONSES, page(vec![first.clone()]));
    let (_dir, window, mut visual) = open_bound_browser(&core, true, cx);
    wait_until(&mut visual, window, |browser, cx| {
        browser.quick_count(Quick::Responses, cx) == 1
            && browser
                .active_agents()
                .is_some_and(|agents| agents.freshly_registered("worker"))
    });

    // Keep the roster worker in a known read. A new head makes the badge
    // read a whole page, even when it still has the previous one cached.
    let held = core.enqueue_held("GET", "/api/agents", FakeReply::ok(list));
    window
        .read_with(&visual, |browser, _| {
            browser.active_agents().unwrap().read_now()
        })
        .unwrap();
    held.wait_arrived();
    let new = answer(2, "worker", &"a".repeat(32));
    core.route("GET", "/api/responses?limit=1", page(vec![new.clone()]));
    core.route("GET", RESPONSES, page(vec![new, first]));
    let count = |since: usize| {
        core.requests()[since..]
            .iter()
            .filter(|r| r.path == "/api/agents")
            .count()
    };
    let since = core.request_cursor();
    window
        .update(&mut visual, |browser, _, cx| {
            browser.pause_quick(cx);
            browser.sync_quick(cx);
        })
        .unwrap();
    wait_until(&mut visual, window, |browser, cx| {
        browser.quick_count(Quick::Responses, cx) == 2
    });
    let badge = count(since);
    let since = core.request_cursor();
    window
        .update(&mut visual, |browser, window, cx| {
            browser.open_quick(Quick::Responses, window, cx)
        })
        .unwrap();
    wait_until(&mut visual, window, |browser, cx| {
        browser
            .quick
            .shown()
            .is_some_and(|pane| pane.read(cx).shown_reports_count() == 2)
    });
    let opened = count(since);
    window
        .read_with(&visual, |browser, cx| {
            let shown = browser.quick.shown().unwrap();
            let pane = shown.read(cx);
            let Some(Data::Reports(page)) = &pane.data else {
                unreachable!()
            };
            assert_eq!(pane.reports.agents, ["helper", "worker"]);
            assert!(
                runtime(pane, &page.items[0]).is_some(),
                "the first page uses the author's current CLI"
            );
        })
        .unwrap();
    held.release();
    close_browser(window, &mut visual);
    assert_eq!(
        (badge, opened),
        (0, 0),
        "extra agent lists for badge and Responses"
    );
}

#[gpui::test]
fn idle_lists_authors_show_before_the_roster_and_gain_choices_without_a_page_read(
    cx: &mut gpui::TestAppContext,
) {
    let core = FakeCore::start("late-roster");
    let configured = json!({"items":[
        {"name":"worker", "runtime":"codex", "registration_id":"b".repeat(32)},
        {"name":"helper", "role":"swarm_member", "tags":["swarm:example"], "configured":null},
        {"name":"session", "configured":false}
    ]});
    let held = core.enqueue_held("GET", "/api/agents", FakeReply::ok(&configured));
    cx.executor().allow_parking();
    let live = cx.update(|cx| start_bound(core.connection(), cx)).unwrap();
    held.wait_arrived();
    let doc: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/views/fixtures/document-summary.json"
    ))
    .unwrap();
    let mut h = BoundViewHarness::open_section_on(
        core,
        Section::Documents,
        |core| {
            core.route("GET", DOCUMENTS, page(vec![doc]));
            core.route(
                "GET",
                RESPONSES,
                page(vec![answer(1, "writer", &"b".repeat(32))]),
            );
        },
        cx,
    );
    h.wait_until(|pane, _| pane.shown_reports_count() == 1);
    let (_, shown) = h.read(|pane, _| document_list::list_for_test(pane));
    assert_eq!(shown.writers[0].0.name, "builder");
    h.update(|pane, window, cx| pane.open_section(Section::Responses, window, cx));
    h.wait_until(|pane, _| pane.reports.agents == ["writer"]);
    let has_badge = |pane: &super::ViewPane, _: &gpui::App| {
        let Some(Data::Reports(page)) = &pane.data else {
            unreachable!()
        };
        runtime(pane, &page.items[0]).is_some()
    };
    assert!(!h.read(has_badge));
    let since = h.core.request_cursor();
    h.core
        .route("GET", "/api/agents", FakeReply::ok(configured));
    held.release();
    h.wait_until(|_, _| live.freshly_registered("worker"));
    h.read(|pane, _| assert_eq!(pane.reports.agents, ["helper", "worker", "writer"]));
    assert!(h.read(has_badge), "the same registration has a new name");
    assert!(
        !h.core.requests()[since..]
            .iter()
            .any(|r| r.path.starts_with("/api/responses?"))
    );
    // A move pauses reads of this profile. Keep both the answer and
    // what the last good list told us about its author.
    h.core.set_away(true);
    live.read_now();
    h.wait_until(|_, _| live.away().is_some());
    h.read(|pane, _| assert_eq!(pane.reports.agents, ["helper", "worker", "writer"]));
    assert!(h.read(has_badge));
    drop(live);
    h.finish();
}

#[gpui::test]
fn idle_lists_a_failed_roster_keeps_response_choices_and_the_open_answers_badge(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = BoundViewHarness::open_section(
        "response-roster-failed",
        Section::Responses,
        |core| {
            let id = "a".repeat(32);
            let item = answer(1, "worker", &id);
            core.route("GET", RESPONSES, page(vec![item.clone()]));
            core.route("GET", "/api/responses/1", FakeReply::ok(item));
            core.route(
                "GET",
                "/api/agents",
                FakeReply::ok(json!({"items":[
                    {"name":"worker", "registration_id":id, "runtime":"codex"},
                    {"name":"helper"}
                ]})),
            );
        },
        cx,
    );
    h.wait_until(|pane, _| {
        pane.shown_reports_count() == 1 && pane.agents.freshly_registered("worker")
    });
    h.update(|pane, _, cx| {
        let Some(Data::Reports(page)) = &pane.data else {
            unreachable!()
        };
        assert!(pane.open_linked(page.clone(), false, cx));
    });
    let shown = |pane: &super::ViewPane, _: &gpui::App| {
        let item = pane.reports.open.as_ref().unwrap();
        (pane.reports.agents.clone(), runtime(pane, item).is_some())
    };
    let before = h.read(shown);
    assert_eq!(before.0, ["helper", "worker"]);
    assert!(before.1);

    h.core
        .route("GET", "/api/agents", FakeReply::raw(500, "{}"));
    let after = crate::roster::next_read_seq();
    h.read(|pane, _| pane.agents.read_now());
    h.wait_until(|pane, _| {
        pane.agents
            .listing(pane.connection.as_ref().unwrap())
            .is_some_and(|list| {
                list.seq > after
                    && pane.listing_seq == list.seq
                    && list.views.is_err_and(|error| !error.home_is_away())
            })
    });
    assert_eq!(h.read(shown), before);
    h.finish();
}

#[gpui::test]
fn idle_lists_loading_responses_never_offers_document_only_writers(cx: &mut gpui::TestAppContext) {
    let doc: Value = serde_json::from_str(include_str!(
        "../../../../../roster/src/views/fixtures/document-summary.json"
    ))
    .unwrap();
    let mut h = BoundViewHarness::open_section(
        "loading-responses",
        Section::Documents,
        |core| {
            core.route("GET", DOCUMENTS, page(vec![doc]));
            core.route(
                "GET",
                "/api/agents",
                FakeReply::ok(json!({"items":[{"name":"worker"}]})),
            );
        },
        cx,
    );
    h.wait_until(|pane, _| {
        pane.shown_reports_count() == 1 && pane.agents.freshly_registered("worker")
    });
    let pending = h.core.enqueue_held("GET", RESPONSES, page(vec![]));
    h.update(|pane, window, cx| pane.open_section(Section::Responses, window, cx));
    pending.wait_arrived();
    let choices = h.read(|pane, _| pane.reports.agents.clone());
    pending.release();
    h.finish();
    assert_eq!(choices, ["worker"]);
}

#[gpui::test]
fn idle_lists_runtime_belongs_to_the_registration_that_answered(cx: &mut gpui::TestAppContext) {
    let original = "a".repeat(32);
    let replacement = "b".repeat(32);
    let mut h = BoundViewHarness::open_section(
        "response-runtime",
        Section::Responses,
        |core| {
            // The page still names the original worker. Core has since given
            // the name to a new registration with a different CLI.
            core.route("GET", RESPONSES, page(vec![answer(1, "worker", &original)]));
            core.route(
                "GET",
                "/api/agents",
                FakeReply::ok(json!({"items":[{
                    "name":"worker", "registration_id":replacement, "runtime":"claude"
                }]})),
            );
        },
        cx,
    );
    h.wait_until(|pane, _| {
        pane.shown_reports_count() == 1 && pane.agents.freshly_registered("worker")
    });
    h.read(|pane, _| {
        let Some(Data::Reports(page)) = &pane.data else {
            unreachable!()
        };
        let mut item = page.items[0].clone();
        assert!(runtime(pane, &item).is_none());
        item.author_id = Some(replacement);
        assert!(runtime(pane, &item).is_some());
        item.registered = false;
        assert!(runtime(pane, &item).is_none());
    });
    h.finish();
}
