//! What an agent's swarms begin with, through the drawn pane and a fake Core.
use super::{
    extras::{RECORD, changes_sent, list_as, own_record},
    *,
};

mod lines;

const ROW: &str = "access-fold-Swarm access";
const SWITCH: &str = "access-swarm-development";
const PUT: &str = "/api/agents/worker/swarm-access";
const CHECK: &str = "access-swarm-check";
const PREFLIGHT: &str = "/api/agents/worker/swarm-preflight";
const NOW: &str = "Claude Code by default · just now";
const BEFORE: &str = "Claude Code by default · Before the last change";

macro_rules! preflight_text {
    ($name:literal) => {
        include_str!(concat!(
            "../../../../../../roster/src/profiles/swarm_preflight/fixtures/",
            $name
        ))
    };
}

macro_rules! preflight_fixture {
    ($name:literal) => {
        FakeReply::raw(200, preflight_text!($name))
    };
}

fn record() -> Value {
    own_record(include_str!(
        "../../../../../../roster/src/profiles/access/fixtures/agent-access-swarm-access.json"
    ))
}

fn list_grants(h: &mut AccessHarness, record: &Value) {
    let row = &mut h.agents_json["items"][0];
    for part in ["execution_access", "target_scope", "capabilities"] {
        row[part] = record[part].clone();
    }
}

/// Serve `record` as the worker's own, with the list beside it.
fn serve(h: &mut AccessHarness, record: &Value) {
    list_grants(h, record);
    list_as(&mut h.agents_json["items"][0], record);
    h.core.route("GET", RECORD, FakeReply::ok(record));
    h.core
        .route("GET", "/api/agents", FakeReply::ok(&h.agents_json));
}

/// The worker chosen with its row open, from a Core that keeps the setting.
fn open(cx: &mut gpui::TestAppContext, label: &str, record: &Value) -> AccessHarness {
    open_from(cx, label, &["swarm_access_v1"], record)
}

/// As [`open`], from a Core that can also check what a new member gets.
fn open_checking(cx: &mut gpui::TestAppContext, label: &str) -> AccessHarness {
    open_from(
        cx,
        label,
        &["swarm_access_v1", "swarm_preflight_v1"],
        &record(),
    )
}

fn open_from(
    cx: &mut gpui::TestAppContext,
    label: &str,
    capabilities: &[&str],
    record: &Value,
) -> AccessHarness {
    open_on_core(cx, FakeCore::start_listing(label, capabilities), record)
}

fn open_on_core(cx: &mut gpui::TestAppContext, core: FakeCore, record: &Value) -> AccessHarness {
    let mut h = AccessHarness::open_on(cx, core, r#"{"items":[]}"#, |_| {});
    h.visual.simulate_resize(gpui::size(px(1100.0), px(1600.0)));
    serve(&mut h, record);
    h.read_list();
    h.read_worker();
    h.click(ROW);
    h.settle();
    h
}

fn save(h: &mut AccessHarness, selector: &'static str, record: &Value) -> Value {
    list_grants(h, record);
    h.put_record(PUT, record, FakeReply::ok(record));
    click_change(h, selector)
}

fn change(h: &mut AccessHarness, selector: &'static str, reply: FakeReply) -> Value {
    h.core.enqueue("PUT", PUT, reply);
    click_change(h, selector)
}

/// Click `selector` and return the one change it sent.
fn click_change(h: &mut AccessHarness, selector: &'static str) -> Value {
    let cursor = h.core.request_cursor();
    h.click(selector);
    h.settle();
    let mut sent = changes_sent(h, cursor);
    assert_eq!(sent.len(), 1);
    let (method, path, body) = sent.remove(0);
    assert_eq!((method.as_str(), path.as_str()), ("PUT", PUT));
    body
}

/// Press Check, which Core answers with `reply`, and wait for what it brings.
fn check(h: &mut AccessHarness, reply: FakeReply) {
    h.core.enqueue("GET", PREFLIGHT, reply);
    h.click(CHECK);
    checked(h);
}

/// Wait until the worker's check has ended.
fn checked(h: &mut AccessHarness) {
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        !pane.swarm_checks["worker"].is_running()
    });
    draw_window(&mut h.visual);
}

/// The selectable text of the answer, from the machine it was checked for on.
fn answered(h: &AccessHarness) -> Vec<String> {
    let texts = h
        .window
        .read_with(&h.visual, |pane, _| pane.selection.borrow().texts())
        .unwrap();
    let from = texts.iter().position(|text| text == NOW);
    texts[from.expect("an answer") - 1..].to_vec()
}

/// The selectable texts drawn from `first` on, each with where it stands.
fn drawn_from(h: &AccessHarness, first: &str) -> Vec<(String, gpui::Bounds<gpui::Pixels>)> {
    h.window
        .read_with(&h.visual, |pane, _| {
            let selection = pane.selection.borrow();
            let texts = selection.texts().into_iter().enumerate();
            texts
                .skip_while(|(_, text)| text != first)
                .map(|(part, text)| (text, selection.painted_at(part).unwrap()))
                .collect()
        })
        .unwrap()
}

/// Open the form `slot` at the access it opens with and type `text`.
fn type_in(h: &mut AccessHarness, slot: Slot, text: &str) {
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.start_add(slot.first(), window, cx);
            pane.set_add_field(text, cx);
        })
        .unwrap();
    h.settle();
}

#[gpui::test]
fn only_an_agent_outside_a_swarm_shows_it_and_only_from_a_core_that_has_it(
    cx: &mut gpui::TestAppContext,
) {
    let setting = record()["swarm_access"].clone();
    for (label, capability, shown) in [
        ("swarms-listed", "swarm_access_v1", true),
        ("swarms-older", "development_access_v1", false),
    ] {
        let core = FakeCore::start_listing(label, &[capability]);
        let mut h = AccessHarness::open_on(cx, core, r#"{"items":[]}"#, |agents| {
            for agent in agents["items"].as_array_mut().unwrap() {
                agent["swarm_access"] = setting.clone();
            }
            agents["items"][1]["role"] = json!("swarm_member");
            agents["items"][1]["tags"] = json!(["swarm:x"]);
        });
        h.visual.simulate_resize(gpui::size(px(1100.0), px(1600.0)));
        h.settle();
        assert_eq!(h.drawn(ROW), shown);
        h.select("reviewer");
        assert!(!h.drawn(ROW));
        h.finish();
    }
}

#[gpui::test]
fn each_change_sends_the_whole_setting_and_keeps_a_grant_it_cannot_read(
    cx: &mut gpui::TestAppContext,
) {
    const NOTES: &str = "/home/user/work/notes";
    let mut now = record();
    let grants = now["swarm_access"]["grants"].as_array_mut().unwrap();
    grants.push(json!({"kind": "calendar", "machine_name": "laptop", "calendar": "team"}));
    // What the agent itself holds doesn't limit what its swarms may have.
    now["execution_access"] = json!({
        "grants": [{"id": "g1", "status": "active_in_launch", "grant": {
            "kind": "folder", "entry": "file", "path": NOTES, "access": "read"
        }}],
        "reach": {"kind": "constellation"},
    });
    let mut h = open(cx, "swarms-change", &now);
    assert_eq!(h.lines("A grant this version can't read"), 1);
    assert!(!h.drawn("access-swarm-2-remove"));

    let mut sent = json!({
        "expected_revision": 8, "development_access": false,
        "grants": now["swarm_access"]["grants"]
    });
    now["revision"] = json!(9);
    now["swarm_access"]["development_access"] = json!(false);
    assert_eq!(save(&mut h, SWITCH, &now), sent);

    sent["expected_revision"] = json!(9);
    sent["grants"][1]["access"] = json!("read");
    now["revision"] = json!(10);
    now["swarm_access"]["grants"][1]["access"] = json!("read");
    let body = save(&mut h, "access-swarm-1-Read", &now);
    assert_eq!(body, sent);

    sent["expected_revision"] = json!(10);
    sent["grants"].as_array_mut().unwrap().remove(0);
    now["revision"] = json!(11);
    let grants = now["swarm_access"]["grants"].as_array_mut().unwrap();
    grants.remove(0);
    let body = save(&mut h, "access-swarm-0-remove", &now);
    assert_eq!(body, sent);

    let folder = json!({
        "kind": "folder", "entry": "folder", "path": NOTES, "access": "read",
        "external_read_only": false
    });
    sent["expected_revision"] = json!(11);
    sent["grants"].as_array_mut().unwrap().push(folder.clone());
    now["revision"] = json!(12);
    let grants = now["swarm_access"]["grants"].as_array_mut().unwrap();
    grants.push(folder);
    type_in(&mut h, Slot::SwarmFolder, NOTES);
    let submit = "access-add-swarm-folder-submit";
    assert_eq!(save(&mut h, submit, &now), sent);
    assert!(!h.drawn(submit));
    assert_eq!(h.lines(NOTES), 1);

    let repository = json!({"kind": "repository", "repo": "example/notes", "access": "read"});
    sent["expected_revision"] = json!(12);
    let grants = sent["grants"].as_array_mut().unwrap();
    grants.push(repository.clone());
    now["revision"] = json!(13);
    let grants = now["swarm_access"]["grants"].as_array_mut().unwrap();
    grants.push(repository);
    type_in(&mut h, Slot::SwarmRepository, "example/notes");
    let submit = "access-add-swarm-repo-submit";
    assert_eq!(save(&mut h, submit, &now), sent);
    assert!(!h.drawn(submit));
    assert_eq!(h.lines("example/notes"), 1);
    h.finish();
}

#[gpui::test]
fn a_folder_outside_the_root_stays_typed_and_the_form_says_how_to_grant_it(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = open(cx, "swarms-refused", &record());
    type_in(&mut h, Slot::SwarmFolder, "/srv/handbook");
    let submit = "access-add-swarm-folder-submit";
    change(&mut h, submit, outside_root("/srv/handbook"));
    assert!(h.drawn(submit));
    h.window
        .read_with(&h.visual, |pane, cx| {
            let said = "/srv/handbook is not inside the profile's Dedicated Workspace Root.";
            assert_eq!(pane.add_error, Some(format!("{said}{WITH_EXTERNAL}")));
            assert_eq!(pane.add_field.read(cx).value(), "/srv/handbook");
        })
        .unwrap();
    assert_eq!(h.lines("/srv/handbook"), 0);
    h.finish();
}

#[gpui::test]
fn a_saved_folder_now_outside_the_root_is_named_instead_of_the_one_typed(
    cx: &mut gpui::TestAppContext,
) {
    const SAID: &str = "/srv/old is not inside the profile's Dedicated Workspace Root.";
    let mut now = record();
    // The root itself is saved too, and Core's sentence quotes it as well.
    let saved = ["/home/user/work", "/srv/old"].map(|path| {
        json!({"kind": "folder", "entry": "folder", "path": path, "access": "read",
               "external_read_only": false})
    });
    now["swarm_access"]["grants"] = json!(saved);
    let mut h = open(cx, "swarms-root-moved", &now);
    type_in(&mut h, Slot::SwarmFolder, "/home/user/work/notes");
    let submit = "access-add-swarm-folder-submit";
    change(&mut h, submit, outside_root("/srv/old"));
    h.window
        .read_with(&h.visual, |pane, cx| {
            assert_eq!(pane.add_error.as_deref(), Some(SAID));
            assert_eq!(pane.add_field.read(cx).value(), "/home/user/work/notes");
        })
        .unwrap();

    // So do the row's other controls, which offer no way to grant it. The
    // form no longer says it then, and keeps what was typed.
    change(&mut h, SWITCH, outside_root("/srv/old"));
    assert_eq!(h.lines(SAID), 1);
    h.window
        .read_with(&h.visual, |pane, cx| {
            assert!(pane.add_error.is_none());
            assert!(pane.add_drafts.values().all(|draft| draft.error.is_none()));
            assert_eq!(pane.add_field.read(cx).value(), "/home/user/work/notes");
        })
        .unwrap();
    h.finish();
}

#[gpui::test]
fn a_setting_changed_elsewhere_is_shown_and_not_overwritten(cx: &mut gpui::TestAppContext) {
    let mut h = open(cx, "swarms-stale", &record());
    // The list brings a newer revision without the setting, and the agent's
    // own record can't be read: the setting drawn is still the older one.
    let mut current = record();
    current["revision"] = json!(9);
    current["swarm_access"] = json!({"development_access": true, "grants": [{
        "kind": "folder", "entry": "folder", "path": "/home/user/work/rules",
        "access": "read", "external_read_only": false
    }]});
    serve(&mut h, &current);
    h.core.route("GET", RECORD, FakeReply::raw(500, "{}"));
    h.read_list();
    let revision = |h: &AccessHarness| {
        h.window
            .read_with(&h.visual, |pane, _| {
                pane.agent_access("worker").unwrap().revision
            })
            .unwrap()
    };
    assert_eq!(revision(&h), 9);
    assert_eq!(h.lines("/home/user/work/handbook"), 1);

    let refusal = json!({"detail": {
        "code": "stale_revision", "message": "stale",
        "current_revision": 9, "current_access": current
    }});
    h.put_record(PUT, &current, FakeReply::json(409, refusal));
    let body = click_change(&mut h, SWITCH);
    assert_eq!(body["expected_revision"], 8);
    h.window
        .read_with(&h.visual, |pane, _| {
            let (_, said) = pane.swarm_error.as_ref().unwrap();
            assert!(said.contains("(its Swarm access)"), "{said}");
        })
        .unwrap();
    assert_eq!(h.lines("/home/user/work/handbook"), 0);
    assert_eq!(h.lines("/home/user/work/rules"), 1);
    h.finish();
}

#[gpui::test]
fn remove_all_clears_grants_that_core_refuses_every_other_change_for(
    cx: &mut gpui::TestAppContext,
) {
    const WHY: &str = "What Core says of the machine that left.";
    let mut now = record();
    let gone = |path: &str| {
        json!({"kind": "folder", "entry": "folder", "machine": "left", "machine_name": "old",
               "path": path, "access": "read", "external_read_only": false})
    };
    now["swarm_access"]["grants"] = json!([gone("/work/one"), gone("/work/two")]);
    let mut h = open(cx, "swarms-clear", &now);
    let refusal = json!({"detail": {"code": "machine_not_found", "message": WHY}});
    for control in ["access-swarm-0-remove", SWITCH] {
        change(&mut h, control, FakeReply::json(404, refusal.clone()));
        // Said in the row, which still shows what is saved.
        assert_eq!(h.lines(WHY), 1);
        assert_eq!(h.lines("/work/one") + h.lines("/work/two"), 2);
        h.window
            .read_with(&h.visual, |pane, _| assert!(pane.notice_text().is_none()))
            .unwrap();
    }

    now["revision"] = json!(9);
    now["swarm_access"]["grants"] = json!([]);
    let clear = "access-swarm-clear";
    assert_eq!(
        save(&mut h, clear, &now),
        json!({"expected_revision": 8, "development_access": true, "grants": []})
    );
    assert_eq!(
        h.lines(WHY) + h.lines("/work/one") + h.lines("/work/two"),
        0
    );
    assert!(!h.drawn(clear));
    h.finish();
}

#[gpui::test]
fn what_a_new_member_gets_is_asked_for_only_by_the_button(cx: &mut gpui::TestAppContext) {
    // Core lists no preflight: nothing is offered.
    let mut h = open(cx, "swarms-no-check", &record());
    assert!(!h.drawn(CHECK));
    h.finish();

    let mut h = open_checking(cx, "swarms-check");
    let asked = |h: &AccessHarness| {
        let requests = h.core.requests();
        requests
            .iter()
            .filter(|sent| sent.path == PREFLIGHT)
            .count()
    };
    assert_eq!(asked(&h), 0);

    // What it lacks, what isn't known, what it has: Core's example, with a
    // tool more that stands as uv does, and one that isn't known.
    let shut = "it is installed on the machine, and the members' sandbox does not open it";
    let mut answer: Value = serde_json::from_str(preflight_text!("swarm-preflight.json")).unwrap();
    answer["tools"].as_array_mut().unwrap().extend([
        json!({"name": "node", "label": "Node", "runs": "no", "why": shut,
               "with_development_access": "yes"}),
        json!({"name": "python", "label": "Python", "runs": "unknown",
               "why": "the machine has an older version of Core"}),
    ]);
    check(&mut h, FakeReply::ok(&answer));
    assert_eq!(asked(&h), 1);
    assert_eq!(
        answered(&h),
        [
            "laptop",
            NOW,
            "uv,",
            "Node",
            "Runs with Development Access",
            shut,
            "FFmpeg",
            "Nor with Development Access",
            "it was not found on the members' search path",
            "/Users/alice/work/docs",
            "it is not there",
            "Python",
            "Not known",
            "the machine has an older version of Core",
            "Git",
            "Clean browser",
            "can't open pages from local servers",
            "/Users/alice/work/app/.agent-interface/swarms/<swarm>",
            "the swarm's own",
            "Write",
            "~/.cache/builds",
            "from the machine",
            "Write",
            "example/app",
            "the swarm's own",
            "Write",
            "example/tracker",
            "Read + issues",
            "Internet,",
            "local servers on laptop",
        ]
    );

    // A machine that is away lacks nothing as far as anyone knows.
    check(&mut h, preflight_fixture!("swarm-preflight-away.json"));
    assert_eq!(
        answered(&h),
        [
            "laptop",
            NOW,
            "Whether members can start,",
            "Development Access,",
            "Git,",
            "uv,",
            "clean browser,",
            "/Users/alice/work/docs,",
            "internet,",
            "local servers",
            "Not known",
            "laptop did not answer",
            "example/app",
            "the swarm's own",
            "Write",
        ]
    );

    // Only what the app has no switch for is a row of its own.
    check(
        &mut h,
        preflight_fixture!("swarm-preflight-no-command.json"),
    );
    assert_eq!(h.lines("Turn on something_newer to run Go"), 1);
    assert_eq!(h.lines("Nor with Development Access"), 1);
    assert!(
        !answered(&h)
            .iter()
            .any(|text| text.contains("development_access"))
    );
    h.finish();
}

#[gpui::test]
fn a_change_ends_a_check_and_marks_the_answer_before_it(cx: &mut gpui::TestAppContext) {
    let mut h = open_checking(cx, "swarms-check-ended");
    check(&mut h, preflight_fixture!("swarm-preflight.json"));

    let away = preflight_fixture!("swarm-preflight-away.json");
    let held = h.core.enqueue_held("GET", PREFLIGHT, away);
    h.click(CHECK);
    held.wait_arrived();
    draw_window(&mut h.visual);
    assert!(!h.drawn(CHECK));

    let mut now = record();
    now["revision"] = json!(9);
    now["swarm_access"]["development_access"] = json!(false);
    serve(&mut h, &now);
    h.read_worker();
    assert!(h.drawn(CHECK));
    assert_eq!((h.lines(BEFORE), h.lines("uv")), (1, 1));
    held.release();
    h.settle();
    assert_eq!(h.lines("laptop did not answer"), 0);

    // Asked again, it is of the setting as it is, until the machine changes.
    check(&mut h, preflight_fixture!("swarm-preflight.json"));
    assert_eq!((h.lines(BEFORE), h.lines(NOW)), (0, 1));
    h.agents_json["items"][0]["machine"] = json!({"id": "8d41b7", "name": "desk"});
    serve(&mut h, &now);
    h.read_list();
    assert_eq!((h.lines(BEFORE), h.lines(NOW)), (1, 0));

    // Another agent under its name begins without an answer.
    now["restart_context"]["registration_id"] = json!("019c0000000070008000000000000999");
    serve(&mut h, &now);
    h.read_list();
    h.window
        .read_with(&h.visual, |pane, _| assert!(pane.swarm_checks.is_empty()))
        .unwrap();
    h.finish();
}

#[gpui::test]
fn an_answer_that_comes_while_another_agent_is_chosen_is_kept_for_its_own(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = open_checking(cx, "swarms-check-kept");
    let answer = preflight_fixture!("swarm-preflight.json");
    let held = h.core.enqueue_held("GET", PREFLIGHT, answer);
    h.click(CHECK);
    held.wait_arrived();
    h.select("reviewer");
    held.release();
    checked(&mut h);
    assert_eq!(h.lines("uv"), 0);

    h.select("worker");
    h.click(ROW);
    h.settle();
    assert_eq!((h.lines(NOW), h.lines("uv")), (1, 1));
    h.finish();
}

#[gpui::test]
fn a_check_that_fails_says_why_and_keeps_the_answer_before_it(cx: &mut gpui::TestAppContext) {
    const WHY: &str = "What Core says of it.";
    let mut h = open_checking(cx, "swarms-check-refused");
    check(&mut h, FakeReply::refused(409, "not_possible", WHY));
    assert_eq!(h.lines(WHY), 1);

    check(&mut h, preflight_fixture!("swarm-preflight.json"));
    assert_eq!((h.lines(WHY), h.lines("uv")), (0, 1));
    check(&mut h, FakeReply::refused(409, "not_possible", WHY));
    assert_eq!((h.lines(WHY), h.lines("uv")), (1, 1));
    assert!(h.drawn(CHECK));
    h.finish();
}

/// Just wide enough for its list beside the agent, Access leaves a line of the
/// answer less than the longest word at a row's end needs.
#[gpui::test]
fn an_answer_stays_inside_its_card_where_there_is_little_room(cx: &mut gpui::TestAppContext) {
    let mut h = open_checking(cx, "swarms-little-room");
    check(&mut h, preflight_fixture!("swarm-preflight.json"));
    let width = tokens().size.access_stacked;
    h.visual.simulate_resize(gpui::size(px(width), px(1600.0)));
    draw_window(&mut h.visual);

    // The detail's padding is what the card may not reach into.
    let edge = px(width - tokens().space.s24);
    let drawn = drawn_from(&h, NOW);
    assert!(
        drawn
            .iter()
            .any(|(text, _)| text == "Runs with Development Access")
    );
    for (text, bounds) in drawn {
        assert!(
            bounds.size.width > px(0.0) && bounds.right() <= edge,
            "{text} is cut off: {bounds:?}"
        );
    }
    // What can be pressed is below the title, and still at the right: only the
    // paddings of the opened row and of the line are beside it.
    let again = h.visual.debug_bounds(CHECK).unwrap().right();
    let beside = px(tokens().space.s14 + tokens().space.s12);
    assert!((edge - again - beside).abs() <= px(2.0), "{again:?}");
    h.finish();
}

#[gpui::test]
fn the_settings_keep_their_controls_at_the_right_where_there_is_little_room(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = open(cx, "swarms-settings-room", &record());
    let width = tokens().size.access_stacked + 5.0;
    h.visual.simulate_resize(gpui::size(px(width), px(1600.0)));
    draw_window(&mut h.visual);
    // Beside a control there are the paddings of the detail, of the opened row
    // and of its line alone.
    let space = &tokens().space;
    let inside = width - space.s24 - space.s14;
    for (control, line) in [
        (SWITCH, space.s12),
        ("access-swarm-0-remove", space.s8),
        ("access-swarm-1-remove", space.s8),
        ("access-swarm-clear", space.s8),
    ] {
        let right = h.visual.debug_bounds(control).expect(control).right();
        assert!(
            (right - px(inside - line)).abs() <= px(2.0),
            "{control} ends at {right:?}"
        );
    }
    h.finish();
}
