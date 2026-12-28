//! Changes crossing requests, stream subscriptions and page boundaries.
use super::*;

fn disconnect(h: &mut Pane) {
    h.core.end_streams(STREAM);
    h.wait_until(ViewPane::list_reopening);
}

#[gpui::test]
fn idle_lists_short_streams_let_the_feed_land(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Responses, cx);
    let held = h.core.enqueue_held("GET", ANSWERS, answers("first"));
    let since = h.core.request_cursor();
    event(&mut h, "hello", json!({}));
    h.drive_until_request(since, "GET", ANSWERS);
    disconnect(&mut h);
    advance(&mut h, 2);
    h.drive_until_request(since, "GET", STREAM);
    h.core.route("GET", ANSWERS, answers("latest"));
    event(&mut h, "hello", json!({}));
    disconnect(&mut h);
    held.release();
    h.wait_until(ready);
    assert_eq!(count(&h.core, since, ANSWERS), 1);
    assert_eq!(h.read(|pane, _| author(pane).unwrap().to_owned()), "first");
    advance(&mut h, 1);
    h.wait_until(ready);
    assert_eq!(count(&h.core, since, ANSWERS), 2);
    assert_eq!(h.read(|pane, _| author(pane).unwrap().to_owned()), "latest");
    h.finish();
}

#[gpui::test]
fn idle_lists_short_streams_back_off(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Plans, cx);
    for wait in [2, 4, 8] {
        event(&mut h, "hello", json!({}));
        disconnect(&mut h);
        let since = h.core.request_cursor();
        let attempts = count(&h.core, 0, STREAM);
        advance(&mut h, wait - 1);
        // A socket opened early would already have a reader. Count launches
        // on the GPUI clock before waiting for the server to receive the GET.
        assert_eq!(h.read(ViewPane::list_attempts), attempts);
        advance(&mut h, 1);
        h.drive_until_request(since, "GET", STREAM);
    }
    // A stable connection restores the initial delay.
    event(&mut h, "hello", json!({}));
    advance(&mut h, 30);
    disconnect(&mut h);
    let since = h.core.request_cursor();
    advance(&mut h, 2);
    h.drive_until_request(since, "GET", STREAM);
    h.finish();
}

#[gpui::test]
fn idle_lists_returning_feed_joins_after_its_first_request(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Responses, cx);
    let other = other_window(&mut h, Section::Plans, cx);
    signal(&mut h, "hello", ANSWERS);
    let window = h.window;
    visible(&mut h, window, false);
    let held = h.core.enqueue_held("GET", ANSWERS, answers("before"));
    let since = h.core.request_cursor();
    h.update(|pane, _, cx| assert!(pane.set_visible(true, false, cx).0));
    h.drive_until_request(since, "GET", ANSWERS);
    // The source starts in set_visible. The window gets its wake later.
    let observer = other.root(cx).unwrap();
    let frames = h.read(|_, cx| observer.read(cx).list_frames(cx));
    h.core.route("GET", ANSWERS, answers("after"));
    h.core
        .push_event_on(STREAM, "responses.changed", &json!({"id":2}));
    h.wait_until(|_, cx| observer.read(cx).list_frames(cx) > frames);
    h.update(|pane, _, cx| pane.wake(cx));
    held.release();
    h.wait_until(ready);
    advance(&mut h, 3);
    h.wait_until(ready);
    assert_eq!(count(&h.core, since, ANSWERS), 2);
    assert_eq!(h.read(|pane, _| author(pane).unwrap().to_owned()), "after");
    assert_eq!(count(&h.core, 0, STREAM), 1);
    drop(observer);
    close_window(&mut h.visual, other);
    h.finish();
}

#[gpui::test]
fn idle_lists_short_response_page_retries_before_the_safety_read(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Responses, cx);
    signal(&mut h, "hello", ANSWERS);
    let mut first = answer_page("builder");
    first["items"][0]["id"] = json!(2);
    first["items"][0]["conversation_id"] = json!("2");
    first["has_more"] = json!(true);
    first["next_before_id"] = json!(2);
    let second = format!("{ANSWERS}&before_id=2");
    h.core.route("GET", ANSWERS, FakeReply::ok(first));
    h.core.route("GET", &second, answers("older"));
    h.core.enqueue("GET", &second, FakeReply::raw(500, "{}"));
    let since = h.core.request_cursor();
    signal(&mut h, "responses.changed", &second);
    assert_eq!(h.read(|pane, _| pane.shown_reports_count()), 1);
    advance(&mut h, 2);
    assert_eq!(count(&h.core, since, &second), 1);
    advance(&mut h, 1);
    h.wait_until(ready);
    assert_eq!(count(&h.core, since, &second), 2);
    assert_eq!(h.read(|pane, _| pane.shown_reports_count()), 2);
    advance(&mut h, 59);
    h.wait_until(ready);
    assert_eq!(count(&h.core, since, ANSWERS), 2);
    advance(&mut h, 1);
    h.wait_until(ready);
    assert_eq!(count(&h.core, since, &second), 3);
    h.finish();
}

#[gpui::test]
fn idle_lists_change_during_first_whole_plan_read(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Plans, cx);
    signal(&mut h, "hello", PLANS);
    let path = format!("{PLANS}/{AUTHOR}?limit=20");
    // Steps aren't in the fleet. The event can arrive before the first
    // focused reply tells us this step links to the changed video.
    let mut plan: Value = serde_json::from_str(PLAN).unwrap();
    let links = &mut plan["directions"][0]["work"][0]["steps"][0]["links"];
    *links = json!([{"kind":"video","video_id":"two","title":"Before"}]);
    h.core.enqueue("GET", &path, FakeReply::ok(&plan));
    plan["directions"][0]["work"][0]["steps"][0]["links"][0]["title"] = json!("After");
    h.core.route("GET", &path, FakeReply::ok(plan));
    let plans = h.read(|pane, _| pane.plans.clone().unwrap());
    let since = h.core.request_cursor();
    h.update(|pane, _, cx| {
        plans.update(cx, |p, cx| p.open(AUTHOR.into(), cx));
        pane.during_read(ListChange::Videos(Some("two".into())), cx);
    });
    h.wait_until(ready);
    advance(&mut h, 20);
    h.wait_until(ready);
    assert_eq!(count(&h.core, since, &path), 2);
    h.read(|_, cx| {
        let plan = plans.read(cx).frame.plan.as_ref().unwrap();
        assert_eq!(
            plan.directions[0].below()[0].below()[0].links[0].title,
            "After"
        );
    });
    drop(plans);
    h.finish();
}

#[gpui::test]
fn idle_lists_video_changes_while_a_plan_adds_its_link(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Plans, cx);
    signal(&mut h, "hello", PLANS);
    let path = format!("{PLANS}/{AUTHOR}?limit=20");
    h.core.route("GET", &path, FakeReply::raw(200, PLAN));
    let plans = h.read(|pane, _| pane.plans.clone().unwrap());
    h.update(|_, _, cx| plans.update(cx, |p, cx| p.open(AUTHOR.into(), cx)));
    h.wait_until(|_, cx| plans.read(cx).frame.plan.is_some());

    let mut plan: Value = serde_json::from_str(PLAN).unwrap();
    plan["directions"][0]["links"] = json!([{"kind":"video","video_id":"two","title":"Before"}]);
    h.core.enqueue("GET", &path, FakeReply::ok(&plan));
    let (release, gate) = futures::channel::oneshot::channel();
    h.update(|_, _, cx| plans.update(cx, |p, _| p.reply_gate = Some(gate)));
    let since = h.core.request_cursor();
    event(&mut h, "plans.changed", json!({"author_id":AUTHOR}));
    h.drive_until_request(since, "GET", &path);
    plan["directions"][0]["links"][0]["title"] = json!("After");
    h.core.route("GET", &path, FakeReply::ok(plan));
    event(&mut h, "videos.changed", json!({"video_id":"two"}));
    release.send(()).unwrap();
    h.wait_until(ready);
    advance(&mut h, 20);
    h.wait_until(ready);
    let title = h.read(|_, cx| {
        plans.read(cx).frame.plan.as_ref().unwrap().directions[0].links[0]
            .title
            .clone()
    });
    assert_eq!((count(&h.core, since, &path), title.as_str()), (2, "After"));
    drop(plans);
    h.finish();
}

#[gpui::test]
fn idle_lists_change_during_first_finished_direction_read(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Plans, cx);
    signal(&mut h, "hello", PLANS);
    let path = format!("{PLANS}/{AUTHOR}");
    h.core.route(
        "GET",
        &format!("{path}?limit=20"),
        FakeReply::raw(200, PLAN),
    );
    let plans = h.read(|pane, _| pane.plans.clone().unwrap());
    h.update(|_, _, cx| plans.update(cx, |p, cx| p.open(AUTHOR.into(), cx)));
    h.wait_until(|_, cx| plans.read(cx).frame.plan.is_some());

    // The plan lists this finished direction without the work linking to the video.
    let mut detail: Value = serde_json::from_str(include_str!(
        "../../../../../../roster/src/views/fixtures/agent-plan-node.json"
    ))
    .unwrap();
    let id = detail["node"]["node_id"].as_str().unwrap().to_owned();
    let node = format!("{path}/nodes/{id}");
    detail["node"]["work"][0]["links"] =
        json!([{"kind":"video","video_id":"two","title":"Before"}]);
    h.core.enqueue("GET", &node, FakeReply::ok(&detail));
    detail["node"]["work"][0]["links"][0]["title"] = json!("After");
    h.core.route("GET", &node, FakeReply::ok(detail));
    let since = h.core.request_cursor();
    h.update(|pane, _, cx| {
        plans.update(cx, |p, cx| {
            p.go_to(AUTHOR.into(), id.clone(), cx);
            assert_eq!(p.frame.unread_detail(), Some(id));
        });
        pane.during_read(ListChange::Videos(Some("two".into())), cx);
    });
    h.wait_until(ready);
    advance(&mut h, 20);
    h.wait_until(ready);
    let title = h.read(|_, cx| {
        plans.read(cx).frame.direction().unwrap().below()[0].links[0]
            .title
            .clone()
    });
    assert_eq!((count(&h.core, since, &node), title.as_str()), (2, "After"));
    drop(plans);
    h.finish();
}

#[gpui::test]
fn idle_lists_rename_before_first_rows(cx: &mut gpui::TestAppContext) {
    let core = FakeCore::start("first-rows");
    let held = core.enqueue_held("GET", ANSWERS, answers("builder"));
    let mut h = Pane::open_section_on(core, Section::Responses, setup, cx);
    h.drive_until_request(0, "GET", ANSWERS);
    h.wait_until(|pane, _| {
        pane.agents.freshly_registered("builder") && pane.reports.authors.is_some()
    });
    assert!(h.read(|pane, _| pane.data.is_none()));
    rename_builder(&mut h);
    held.release();
    h.wait_until(ready);
    assert_eq!(count(&h.core, 0, ANSWERS), 2);
    assert_eq!(
        h.read(|pane, _| author(pane).unwrap().to_owned()),
        "renamed"
    );
    h.finish();
}

fn rename_builder(h: &mut Pane) {
    h.core.route("GET", "/api/agents", roster("renamed"));
    h.core.route("GET", ANSWERS, answers("renamed"));
    h.read(|pane, _| pane.agents.read_now());
    h.wait_until(|pane, _| {
        pane.reports
            .authors
            .as_ref()
            .is_some_and(|a| a.registrations.get(AUTHOR).is_some_and(|n| n == "renamed"))
    });
}

#[gpui::test]
fn idle_lists_rename_while_an_author_joins_the_feed(cx: &mut gpui::TestAppContext) {
    let mut h = Pane::open_section(
        "new-author",
        Section::Responses,
        |core| {
            setup(core);
            core.route(
                "GET",
                ANSWERS,
                FakeReply::ok(json!({"items":[],"has_more":false})),
            );
        },
        cx,
    );
    h.wait_until(ready);
    signal(&mut h, "hello", ANSWERS);
    h.wait_until(|pane, _| {
        pane.agents.freshly_registered("builder") && pane.reports.authors.is_some()
    });
    assert_eq!(h.read(|pane, _| pane.shown_reports_count()), 0);
    let held = h.core.enqueue_held("GET", ANSWERS, answers("builder"));
    let since = h.core.request_cursor();
    event(&mut h, "responses.changed", json!({"id":1}));
    h.drive_until_request(since, "GET", ANSWERS);
    rename_builder(&mut h);
    held.release();
    h.wait_until(ready);
    let shown = h.read(|pane, _| author(pane).unwrap().to_owned());
    assert_eq!(
        (count(&h.core, since, ANSWERS), shown.as_str()),
        (2, "renamed")
    );
    h.finish();
}

#[gpui::test]
fn idle_lists_return_to_sheets_during_a_shelf_refresh(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Sheets, cx);
    signal(&mut h, "hello", SHEETS);
    let sheets = h.read(|pane, _| pane.sheets.clone().unwrap());
    let since = h.core.request_cursor();
    let (release, gate) = futures::channel::oneshot::channel();
    h.update(|_, _, cx| {
        sheets.update(cx, |s, cx| {
            s.catalog_gate = Some(gate);
            s.refresh(cx);
        });
    });
    h.drive_until_request(since, "GET", SHEETS);
    h.update(|pane, window, cx| pane.open_section(Section::Documents, window, cx));
    h.drive_until_request(since, "GET", DOCS);

    let mut list = workbook()["list"].take();
    let mut new = list["items"][0].clone();
    new["sheet_id"] = json!("12".repeat(16));
    new["revision_id"] = json!("34".repeat(16));
    new["current_revision_id"] = new["revision_id"].clone();
    new["author_id"] = json!(AUTHOR);
    new["agent_name"] = json!("builder");
    let change = json!({"sheet_id":new["sheet_id"],"revision_id":new["revision_id"]});
    list["items"].as_array_mut().unwrap().insert(0, new);
    h.core.route("GET", SHEETS, FakeReply::ok(list));
    event(&mut h, "sheets.changed", change);
    h.update(|pane, window, cx| pane.open_section(Section::Sheets, window, cx));
    assert!(!h.read(|_, cx| sheets.read(cx).shelf_idle()));
    release.send(()).unwrap();
    h.wait_until(ready);
    let owner = h.read(|_, cx| sheets.read(cx).shelf_owner().unwrap().to_owned());
    assert_eq!(
        (count(&h.core, since, SHEETS), owner.as_str()),
        (2, "builder")
    );
    drop(sheets);
    h.finish();
}

#[gpui::test]
fn idle_lists_back_joins_after_the_catalog_was_read(cx: &mut gpui::TestAppContext) {
    let mut h = open(Section::Sheets, cx);
    let other = other_window(&mut h, Section::Plans, cx);
    signal(&mut h, "hello", SHEETS);
    open_workbook(&mut h);
    let sheets = h.read(|pane, _| pane.sheets.clone().unwrap());
    // Back still shows the workbook until the reply lands. Capture the old
    // list and change the server's data before it sends that reply.
    let mut list = workbook()["list"].take();
    let old = FakeReply::ok(&list);
    list["items"][0]["agent_name"] = json!("renamed");
    h.core
        .enqueue_with_gets("GET", SHEETS, old, vec![(SHEETS, FakeReply::ok(list))]);
    let since = h.core.request_cursor();
    h.update(|_, _, cx| sheets.update(cx, |s, cx| s.back(cx)));
    h.wait_until(|_, cx| !sheets.read(cx).is_open() && sheets.read(cx).shelf_idle());
    advance(&mut h, 3);
    h.wait_until(ready);
    assert_eq!(count(&h.core, 0, STREAM), 1);
    assert_eq!(count(&h.core, since, SHEETS), 2);
    h.read(|_, cx| assert_eq!(sheets.read(cx).shelf_owner(), Some("renamed")));
    drop(sheets);
    close_window(&mut h.visual, other);
    h.finish();
}
