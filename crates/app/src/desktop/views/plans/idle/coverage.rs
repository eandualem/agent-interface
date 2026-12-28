//! Selection, unsupported streams and names on the lists sharing a roster.
use super::*;

#[gpui::test]
fn idle_lists_a_selection_replaces_a_slow_feed(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Responses, cx);
    signal(&mut h, "hello", ANSWERS);
    let held = h.core.enqueue_held("GET", ANSWERS, answers("old"));
    let since = h.core.request_cursor();
    event(&mut h, "responses.changed", json!({}));
    h.drive_until_request(since, "GET", ANSWERS);
    h.update(|pane, window, cx| pane.open_section(Section::Documents, window, cx));
    h.drive_until_request(since, "GET", DOCS);
    h.wait_until(ready);
    held.release();
    h.visual.run_until_parked();
    assert_eq!(h.read(|pane, _| pane.shown_reports_count()), 0);
    assert_eq!(count(&h.core, since, DOCS), 1);
    h.finish();
}

#[gpui::test]
fn idle_lists_unsupported_stream_keeps_polling(cx: &mut gpui::TestAppContext) {
    let mut h = Pane::open_section(
        "unsupported",
        Section::Documents,
        |core| {
            setup(core);
            core.route("GET", STREAM, FakeReply::raw(404, "{}"));
        },
        cx,
    );
    h.drive_until_request(0, "GET", STREAM);
    h.wait_until(ready);
    let since = h.core.request_cursor();
    for _ in 0..20 {
        h.read(|pane, _| {
            pane.source
                .as_ref()
                .unwrap()
                .advance_poll(Duration::from_secs(3))
        });
        advance(&mut h, 3);
        h.wait_until(ready);
    }
    assert_eq!(count(&h.core, since, DOCS), 20);
    assert_eq!(count(&h.core, 0, STREAM), 1);
    h.finish();
}

fn named(core: &FakeCore, name: &str) {
    let mut doc: Value = serde_json::from_str(include_str!(
        "../../../../../../roster/src/views/fixtures/document-summary.json"
    ))
    .unwrap();
    let mut decisions: Value = serde_json::from_str(include_str!(
        "../../../../../../roster/src/views/fixtures/decisions.json"
    ))
    .unwrap();
    let mut plans: Value = serde_json::from_str(include_str!(
        "../../../../../../roster/src/views/fixtures/agent-plans.json"
    ))
    .unwrap();
    let mut sheet = workbook()["list"].take();
    doc["agent_name"] = json!(name);
    sheet["items"][0]["author_id"] = json!(AUTHOR);
    sheet["items"][0]["agent_name"] = json!(name);
    decisions["items"][0]["concerns"]["agent_name"] = json!(name);
    plans["plans"][0]["agent_name"] = json!(name);
    core.route(
        "GET",
        DOCS,
        FakeReply::ok(json!({"items":[doc],"has_more":false})),
    );
    core.route("GET", SHEETS, FakeReply::ok(sheet));
    core.route("GET", QUEUE, FakeReply::ok(decisions));
    core.route("GET", PLANS, FakeReply::ok(plans));
    core.route("GET", "/api/agents", roster(name));
}

#[gpui::test]
fn idle_lists_rename_reaches_all_visible_lists(cx: &mut gpui::TestAppContext) {
    let mut h = Pane::open_section(
        "shared-names",
        Section::Documents,
        |core| {
            setup(core);
            named(core, "builder");
        },
        cx,
    );
    let others = [Section::Sheets, Section::Waiting, Section::Plans]
        .map(|section| other_window(&mut h, section, cx));
    let [sheets, waiting, plans] = others.map(|w| w.root(cx).unwrap());
    let showing = |pane: &ViewPane, cx: &gpui::App, name: &str| {
        let Some(Data::Decisions(page)) = &waiting.read(cx).data else {
            return false;
        };
        pane.agents.freshly_registered(name)
            && author(pane) == Some(name)
            && sheets
                .read(cx)
                .sheets
                .as_ref()
                .unwrap()
                .read(cx)
                .shelf_owner()
                == Some(name)
            && page
                .items
                .first()
                .is_some_and(|item| item.concerns.name() == name)
            && plan(plans.read(cx), cx)
                .plans
                .first()
                .is_some_and(|p| p.name() == name)
    };
    h.wait_until(|pane, cx| showing(pane, cx, "builder"));
    let since = h.core.request_cursor();
    event(&mut h, "hello", json!({}));
    for path in [DOCS, SHEETS, QUEUE, PLANS] {
        h.drive_until_request(since, "GET", path);
    }
    h.wait_until(|pane, cx| {
        ready(pane, cx)
            && [&sheets, &waiting, &plans]
                .iter()
                .all(|w| ready(w.read(cx), cx))
    });
    advance(&mut h, 5);
    let since = h.core.request_cursor();
    named(&h.core, "renamed");
    h.read(|pane, _| pane.agents.read_now());
    h.wait_until(|pane, cx| showing(pane, cx, "renamed"));
    assert_eq!(counts(&h.core, since), [1, 1, 0, 1, 1]);
    drop((sheets, waiting, plans));
    for w in others {
        close_window(&mut h.visual, w);
    }
    h.finish();
}
