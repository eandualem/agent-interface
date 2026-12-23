//! What an agent's swarms begin with, through the drawn pane and a fake Core.
use super::{
    extras::{RECORD, changes_sent, list_as, own_record},
    *,
};

const ROW: &str = "access-fold-New swarms";
const SWITCH: &str = "access-swarm-development";
const PUT: &str = "/api/agents/worker/swarm-access";

fn record() -> Value {
    own_record(include_str!(
        "../../../../../../roster/src/profiles/access/fixtures/agent-access-swarm-access.json"
    ))
}

/// Serve `record` as the worker's own, with the list beside it.
fn serve(h: &mut AccessHarness, record: &Value) {
    let row = &mut h.agents_json["items"][0];
    list_as(row, record);
    for part in ["execution_access", "target_scope", "capabilities"] {
        row[part] = record[part].clone();
    }
    h.core.route("GET", RECORD, FakeReply::ok(record));
    h.core
        .route("GET", "/api/agents", FakeReply::ok(&h.agents_json));
}

/// The worker chosen with its row open, from a Core that keeps the setting.
fn open(cx: &mut gpui::TestAppContext, label: &str, record: &Value) -> AccessHarness {
    let core = FakeCore::start_listing(label, &["swarm_access_v1"]);
    let mut h = AccessHarness::open_on(cx, core, r#"{"items":[]}"#, |_| {});
    h.visual.simulate_resize(gpui::size(px(1100.0), px(1600.0)));
    serve(&mut h, record);
    h.read_list();
    h.read_worker();
    h.click(ROW);
    h.settle();
    h
}

/// Click `selector`, which Core answers with `reply`, and return the one
/// change it sent.
fn change(h: &mut AccessHarness, selector: &'static str, reply: FakeReply) -> Value {
    h.core.enqueue("PUT", PUT, reply);
    let cursor = h.core.request_cursor();
    h.click(selector);
    h.settle();
    let mut sent = changes_sent(h, cursor);
    assert_eq!(sent.len(), 1);
    let (method, path, body) = sent.remove(0);
    assert_eq!((method.as_str(), path.as_str()), ("PUT", PUT));
    body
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
    serve(&mut h, &now);
    assert_eq!(change(&mut h, SWITCH, FakeReply::ok(&now)), sent);

    sent["expected_revision"] = json!(9);
    sent["grants"][1]["access"] = json!("read");
    now["revision"] = json!(10);
    now["swarm_access"]["grants"][1]["access"] = json!("read");
    serve(&mut h, &now);
    let body = change(&mut h, "access-swarm-1-Read", FakeReply::ok(&now));
    assert_eq!(body, sent);

    sent["expected_revision"] = json!(10);
    sent["grants"].as_array_mut().unwrap().remove(0);
    now["revision"] = json!(11);
    let grants = now["swarm_access"]["grants"].as_array_mut().unwrap();
    grants.remove(0);
    serve(&mut h, &now);
    let body = change(&mut h, "access-swarm-0-remove", FakeReply::ok(&now));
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
    serve(&mut h, &now);
    let submit = "access-add-swarm-folder-submit";
    assert_eq!(change(&mut h, submit, FakeReply::ok(&now)), sent);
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
    serve(&mut h, &now);
    let submit = "access-add-swarm-repo-submit";
    assert_eq!(change(&mut h, submit, FakeReply::ok(&now)), sent);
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

    h.core.route("GET", RECORD, FakeReply::ok(&current));
    let refusal = json!({"detail": {
        "code": "stale_revision", "message": "stale",
        "current_revision": 9, "current_access": current
    }});
    let body = change(&mut h, SWITCH, FakeReply::json(409, refusal));
    assert_eq!(body["expected_revision"], 8);
    h.window
        .read_with(&h.visual, |pane, _| {
            let (_, said) = pane.swarm_error.as_ref().unwrap();
            assert!(said.contains("(what its swarms start with)"), "{said}");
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
    serve(&mut h, &now);
    let clear = "access-swarm-clear";
    assert_eq!(
        change(&mut h, clear, FakeReply::ok(&now)),
        json!({"expected_revision": 8, "development_access": true, "grants": []})
    );
    assert_eq!(
        h.lines(WHY) + h.lines("/work/one") + h.lines("/work/two"),
        0
    );
    assert!(!h.drawn(clear));
    h.finish();
}
