use super::*;
use crate::desktop::views::{
    Data, ViewEvent,
    test_core::{BoundViewHarness, FakeCore, FakeReply},
};
use agent_interface_model::{View, ViewKind};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const DEFAULT: &str = "# Reviews\n\nCheck the change.\n";
const DRAFT: &str = "# Reviews\n\nCheck the change and its tests.\n";

fn reviewer() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../../roster/src/views/fixtures/policy-role-reviewer.json"
    ))
    .unwrap()
}

fn path() -> String {
    format!(
        "/api/policies/{}",
        reviewer()["artifact_id"].as_str().unwrap()
    )
}

// Core supplies the reviewer row. The example PUT and DELETE fixtures describe
// other policies, so model successive snapshots on this row's own identity.
fn revision(core: &FakeCore, id: &str, text: &str) -> Value {
    let mut policy = reviewer();
    policy["latest_revision_id"] = json!(id);
    policy["built_in"] = json!(text == DEFAULT);
    core.route(
        "GET",
        "/api/policies",
        FakeReply::ok(json!({"items":[policy,
        {"name":"main-policy","scopes":["role:main"]}]})),
    );
    core.route("GET", &format!("{}/versions/{id}", path()), FakeReply::ok(json!({
        "revision_id":id, "label":format!("v{id}"), "created_at":"2026-11-10T12:05:00Z",
        "changed_by":"owner", "content":text, "sha256":format!("{:x}",Sha256::digest(text.as_bytes()))
    })));
    policy
}

fn current(pane: &ViewPane, id: &str, text: &str) -> bool {
    pane.open.as_ref().is_some_and(|open| {
        open.policy_mode.is_none()
            && open.text.as_ref().and_then(|r| r.as_deref().ok()) == Some(text)
            && open
                .bound
                .as_ref()
                .and_then(|b| b.snapshot.as_ref())
                .is_some_and(|s| s.revision_id == id)
    })
}

fn open(cx: &mut gpui::TestAppContext) -> BoundViewHarness {
    let mut h = BoundViewHarness::open(
        "policy-reviewer",
        View::of(ViewKind::Policies),
        |core| {
            revision(core, "4", DEFAULT);
            core.route("GET", "/api/amendments", FakeReply::ok(json!({"items":[]})));
        },
        cx,
    );
    h.visual.simulate_resize(gpui::size(px(1200.), px(760.)));
    h.wait_until(|pane, _| matches!(pane.data, Some(Data::Policies(_))));
    h.draw();
    h.update(|pane, _, cx| {
        pane.choose_audience(Some(Scope::of("role:main")), cx);
        assert_eq!(pane.targets(), vec![Target::Policy("main-policy".into())]);
        pane.choose_audience(Some(Scope::of("role:reviewer")), cx);
        let target = Target::Policy("role-reviewer".into());
        assert_eq!(pane.targets(), vec![target.clone()]);
        pane.open(target, cx);
    });
    h.wait_until(|pane, _| current(pane, "4", DEFAULT));
    h.draw();
    h
}

fn click(h: &mut BoundViewHarness, selector: &'static str) {
    h.draw();
    let at = h.visual.debug_bounds(selector).expect(selector).center();
    h.visual.simulate_click(at, gpui::Modifiers::none());
    h.draw();
}

fn edit(h: &mut BoundViewHarness) {
    click(h, "policy-edit");
    h.update(|pane, _, cx| {
        let field = pane.editor().unwrap().field.clone();
        assert_eq!(field.read(cx).value(), DEFAULT);
        field.update(cx, |field, cx| field.set_value(DRAFT, cx));
    });
    h.draw();
}

fn reopen(h: &mut BoundViewHarness, id: &str, text: &str) {
    h.update(|pane, _, cx| {
        pane.close(cx);
        pane.open(Target::Policy("role-reviewer".into()), cx);
    });
    h.wait_until(|pane, _| current(pane, id, text));
    h.draw();
}

#[gpui::test]
fn reviewer_policy_edits_reads_an_earlier_version_and_restores(cx: &mut gpui::TestAppContext) {
    let mut h = open(cx);
    edit(&mut h);
    // The frame drawn for the resize measures the 550 width; the next draw
    // lays out the narrow editor, so Save is pressed where it now is.
    h.visual.simulate_resize(gpui::size(px(550.), px(760.)));
    h.draw();
    h.draw();
    assert!(h.read(|pane, _| !pane.split_shown()));
    let policy = revision(&h.core, "5", DRAFT);
    h.core.route("PUT", &path(), FakeReply::ok(policy));
    // A failed refresh leaves the existing catalog as the source for a reopen.
    h.core
        .route("GET", "/api/policies", FakeReply::raw(503, ""));
    click(&mut h, "policy-save");
    assert_eq!(
        h.drive_until_request(0, "PUT", &path()).json(),
        json!({"text":DRAFT,"replaces":"4"})
    );
    h.wait_until(|pane, _| current(pane, "5", DRAFT) && pane.error.is_some());
    reopen(&mut h, "5", DRAFT);
    assert!(h.visual.debug_bounds("policy-edit").is_some());
    h.core.route("GET",&format!("{}/versions?limit=25",path()),FakeReply::ok(json!({
        "items":[{"revision_id":"4","label":"v4","changed_by":"owner","created_at":"2026-11-10T12:05:00Z"}],"has_more":false
    })));
    click(&mut h, "policy-versions");
    h.wait_until(|pane,_| matches!(pane.open.as_ref().unwrap().policy_mode.as_ref(),Some(Mode::History(history)) if history.page.is_some()));
    h.update(|pane, _, cx| pane.policy_versions(None, Some("4".into()), cx));
    h.wait_until(|pane,_| matches!(pane.open.as_ref().unwrap().policy_mode.as_ref(),Some(Mode::History(history)) if history.selected.as_ref().and_then(|s| s.content.as_deref()) == Some(DEFAULT)));
    h.draw();
    assert!(h.visual.debug_bounds("policy-edit").is_none());
    h.update(|pane, window, cx| pane.leave_policy_mode(window, cx));
    assert!(h.read(|pane, _| current(pane, "5", DRAFT)));
    let restored = revision(&h.core, "6", DEFAULT);
    h.core
        .route("GET", "/api/policies", FakeReply::raw(503, ""));
    h.core.route(
        "DELETE",
        &path(),
        FakeReply::ok(json!({"policy":restored,"text":DEFAULT})),
    );
    h.update(|pane, _, cx| {
        assert!(
            !pane
                .open
                .as_ref()
                .unwrap()
                .bound
                .as_ref()
                .unwrap()
                .policy()
                .unwrap()
                .built_in
        );
        pane.ask_removal(true, cx);
        pane.remove_policy(cx);
    });
    h.wait_until(|pane, _| current(pane, "6", DEFAULT));
    reopen(&mut h, "6", DEFAULT);
    assert!(h.read(|pane, _| {
        pane.open
            .as_ref()
            .unwrap()
            .bound
            .as_ref()
            .unwrap()
            .policy()
            .unwrap()
            .built_in
    }));
    h.finish();
}

#[gpui::test]
fn draft_survives_navigation_and_requires_comparison_before_replacing_a_newer_revision(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = open(cx);
    edit(&mut h);
    h.update(|pane, window, cx| {
        pane.choose_audience(Some(Scope::of("role:main")), cx);
        pane.open(Target::Policy("main-policy".into()), cx);
        pane.ask_removal(true, cx);
        assert!(pane.key(&gpui::Keystroke::parse("escape").unwrap(), window, cx));
        assert!(pane.editor().unwrap().discard);
        pane.cancel_policy(window, cx);
        pane.set_visible(false, false, cx);
        assert!(pane.has_unfinished_work(cx));
        pane.set_visible(true, false, cx);
        assert_eq!(pane.editor().unwrap().field.read(cx).value(), DRAFT);
    });
    revision(&h.core, "5", "Another edit");
    h.core.route(
        "PUT",
        &path(),
        FakeReply::refused(409, "stale_revision", "Already edited."),
    );
    h.update(|pane, window, cx| {
        pane.refetch(false, cx);
        pane.save_policy(window, cx);
        pane.cancel_policy(window, cx);
        assert!(pane.editing_policy());
    });
    h.wait_until(|pane,_| matches!(pane.open.as_ref().unwrap().policy_mode.as_ref(),
        Some(Mode::Edit(editor)) if matches!(editor.state,Save::Check {available:true,shown:false,..})));
    h.draw();
    h.update(|pane, window, cx| {
        pane.save_policy(window, cx);
        let editor = pane.editor().unwrap();
        assert_eq!(editor.field.read(cx).value(), DRAFT);
        assert_eq!(editor.replaces, "4");
        pane.compare_policy(cx);
    });
    h.draw();
    revision(&h.core, "6", DRAFT);
    h.core.route(
        "PUT",
        &path(),
        FakeReply::refused(504, "outcome_unknown", "Not confirmed."),
    );
    h.events.borrow_mut().clear();
    let elsewhere = h.update(|pane, window, cx| {
        pane.save_policy(window, cx);
        let other = cx.focus_handle();
        window.focus(&other, cx);
        other
    });
    h.wait_until(|pane, _| current(pane, "6", DRAFT));
    h.draw();
    assert!(h.update(|_, window, _| elsewhere.is_focused(window)));
    assert!(
        !h.events
            .borrow()
            .iter()
            .any(|e| matches!(e, ViewEvent::Focus))
    );
    let writes: Vec<_> = h
        .core
        .requests()
        .into_iter()
        .filter(|req| req.method == "PUT")
        .map(|req| req.json())
        .collect();
    assert_eq!(
        writes,
        [
            json!({"text":DRAFT,"replaces":"4"}),
            json!({"text":DRAFT,"replaces":"5"})
        ]
    );
    h.finish();
}

/// Save is not drawn until the newer text was compared, so Discard comes to
/// stand where Cancel stood.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_double_click_on_cancel_does_not_discard_a_draft_after_a_conflict(
    cx: &mut gpui::TestAppContext,
) {
    use crate::desktop::scenarios::press;
    let mut h = open(cx);
    edit(&mut h);
    revision(&h.core, "5", "Another edit");
    h.core.route(
        "PUT",
        &path(),
        FakeReply::refused(409, "stale_revision", "Already edited."),
    );
    click(&mut h, "policy-save");
    h.wait_until(|pane, _| {
        matches!(pane.open.as_ref().unwrap().policy_mode.as_ref(),
            Some(Mode::Edit(editor))
                if matches!(editor.state, Save::Check { available: true, shown: false, .. }))
    });
    h.draw();

    let at = h.visual.debug_bounds("policy-cancel").unwrap().center();
    press(&mut h.visual, at, 1);
    let answer = h.visual.debug_bounds("policy-discard").unwrap();
    assert!(answer.contains(&at), "the answer stands under the press");
    press(&mut h.visual, at, 2);

    h.update(|pane, _, cx| {
        let editor = pane.editor().expect("the draft was discarded");
        assert_eq!(editor.field.read(cx).value(), DRAFT);
    });
    h.finish();
}

#[gpui::test]
fn a_changed_draft_asks_before_a_row_audience_or_pill_replaces_it(cx: &mut gpui::TestAppContext) {
    let mut h = open(cx);
    h.update(|pane, _, cx| pane.choose_audience(None, cx));
    edit(&mut h);
    let reviewer = Target::Policy("role-reviewer".into());
    for selector in [
        "policy-row-main-policy",
        "policies-given-to",
        "policy-given-role reviewer",
    ] {
        click(&mut h, selector);
        h.update(|pane, window, cx| {
            assert!(pane.editor().unwrap().discard, "{selector}");
            assert_eq!(pane.editor().unwrap().field.read(cx).value(), DRAFT);
            assert_eq!(pane.open.as_ref().unwrap().target, reviewer);
            assert!(pane.audience.is_none() && !pane.audience_menu);
            // Keep editing.
            pane.cancel_policy(window, cx);
        });
    }
    click(&mut h, "policy-row-main-policy");
    h.update(|pane, window, cx| pane.leave_policy_mode(window, cx));
    click(&mut h, "policy-row-main-policy");
    h.wait_until(|pane, _| {
        pane.open.as_ref().map(|open| &open.target) == Some(&Target::Policy("main-policy".into()))
    });
    h.finish();
}

#[gpui::test]
fn dragging_over_an_audience_selects_its_words_and_a_click_chooses_it(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = open(cx);
    h.update(|pane, _, cx| pane.choose_audience(None, cx));
    h.draw();
    let pill = "policy-given-role reviewer";
    let from = h.visual.debug_bounds(pill).unwrap().center();
    let to = from + gpui::point(px(20.), px(0.));
    let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::none());
    h.visual.simulate_mouse_down(from, left, none);
    h.visual.simulate_mouse_move(to, left, none);
    h.visual.simulate_mouse_up(to, left, none);
    h.draw();
    let after = |pane: &ViewPane| {
        let selected = pane.selection.borrow().has_selection();
        (selected, pane.audience.clone())
    };
    let dragged = h.read(|pane, _| after(pane));
    click(&mut h, pill);
    let clicked = h.read(|pane, _| after(pane));
    h.finish();
    assert!(
        dragged == (true, None),
        "a drag selects and chooses nothing"
    );
    assert!(
        clicked == (false, Some(Scope::of("role:reviewer"))),
        "a click chooses the audience"
    );
}

#[gpui::test]
fn restoring_an_earlier_version_saves_its_text_over_the_current_one(cx: &mut gpui::TestAppContext) {
    let mut h = open(cx);
    edit(&mut h);
    let policy = revision(&h.core, "5", DRAFT);
    h.core.route("PUT", &path(), FakeReply::ok(policy));
    click(&mut h, "policy-save");
    h.wait_until(|pane, _| current(pane, "5", DRAFT));
    h.core.route(
        "GET",
        &format!("{}/versions?limit=25", path()),
        FakeReply::ok(json!({"items":[
            {"revision_id":"5","label":"v5","changed_by":"owner","created_at":"2026-11-10T12:10:00Z"},
            {"revision_id":"4","label":"v4","changed_by":"owner","created_at":"2026-11-10T12:05:00Z"}
        ],"has_more":false})),
    );
    click(&mut h, "policy-versions");
    h.wait_until(|pane, _| {
        matches!(pane.open.as_ref().unwrap().policy_mode.as_ref(),
            Some(Mode::History(history)) if history.page.is_some())
    });
    h.update(|pane, _, cx| pane.policy_versions(None, Some("4".into()), cx));
    h.wait_until(|pane, _| {
        matches!(pane.open.as_ref().unwrap().policy_mode.as_ref(),
            Some(Mode::History(history)) if history.selected.is_some())
    });
    click(&mut h, "policy-restore");
    h.update(|pane, _, cx| {
        let editor = pane.editor().unwrap();
        assert_eq!(editor.field.read(cx).value(), DEFAULT);
        assert_eq!(editor.replaces, "5");
    });
    let restored = revision(&h.core, "6", DEFAULT);
    h.core.route("PUT", &path(), FakeReply::ok(restored));
    let since = h.core.requests().len();
    click(&mut h, "policy-save");
    assert_eq!(
        h.drive_until_request(since, "PUT", &path()).json(),
        json!({"text":DEFAULT,"replaces":"5"})
    );
    h.wait_until(|pane, _| current(pane, "6", DEFAULT));
    h.finish();
}

/// In every mode: its name, whom it is given to, when an earlier version was
/// written, its text, and what closes it last; in one column that stands
/// above the text, and only while it is read.
#[gpui::test]
fn a_policy_is_copied_in_the_order_it_stands(cx: &mut gpui::TestAppContext) {
    let mut h = open(cx);
    let read = h.copy_both();
    edit(&mut h);
    let edited = h.copy_both();
    let policy = revision(&h.core, "5", DRAFT);
    h.core.route("PUT", &path(), FakeReply::ok(policy));
    click(&mut h, "policy-save");
    h.wait_until(|pane, _| current(pane, "5", DRAFT));
    h.update(|pane, _, cx| pane.ask_removal(true, cx));
    let asked = h.copy_both();
    h.core.route(
        "GET",
        &format!("{}/versions?limit=25", path()),
        FakeReply::ok(json!({"items":[
            {"revision_id":"5","label":"v5","changed_by":"owner","created_at":"2026-11-10T12:10:00Z"},
            {"revision_id":"4","label":"v4","changed_by":"owner","created_at":"2026-11-10T12:05:00Z"}
        ],"has_more":false})),
    );
    h.update(|pane, _, cx| {
        pane.ask_removal(false, cx);
        pane.policy_versions(None, None, cx);
    });
    h.wait_until(|pane, _| {
        matches!(pane.open.as_ref().unwrap().policy_mode.as_ref(),
            Some(Mode::History(history)) if history.page.is_some())
    });
    let versions = h.copy_both();
    h.update(|pane, _, cx| pane.policy_versions(None, Some("4".into()), cx));
    h.wait_until(|pane, _| {
        matches!(pane.open.as_ref().unwrap().policy_mode.as_ref(),
            Some(Mode::History(history)) if history.selected.is_some())
    });
    let version = h.copy_both();
    h.finish();

    let (now, at) = (
        written("2026-11-10T12:10:00Z"),
        written("2026-11-10T12:05:00Z"),
    );
    let notice = "Reviewers only. Changes apply to independent reviews requested after you save, \
        and to reviewer sessions started after you save.";
    let question = "Replace this policy's text with Agent Interface Core's default? Earlier \
        versions stay readable.";
    let (text, draft) = (
        "Reviews\n\nCheck the change.",
        "Reviews\n\nCheck the change and its tests.",
    );
    let given = "role-reviewer\n\nGiven to\n\nreviewers";
    let both = |rest: String| {
        [
            format!("{given}\n\n{rest}"),
            format!("role-reviewer\n\n{rest}"),
        ]
    };
    assert_eq!(
        [read, edited, asked, versions, version],
        [
            [
                format!("{given}\n\n{text}\n\nbuilt in\n\n{notice}"),
                format!("role-reviewer\n\nreviewers\n\n{notice}\n\n{text}"),
            ],
            both(notice.into()),
            [
                format!("{given}\n\n{draft}\n\n{notice}\n\n{question}"),
                format!("role-reviewer\n\nreviewers\n\n{notice}\n\n{question}\n\n{draft}"),
            ],
            both(format!("{now}\n\nowner\n\n{at}\n\nowner")),
            both(format!("{at}\n\n{text}")),
        ],
        "read, edited, its removal asked, its versions, an earlier one: \
         side by side, then in one column"
    );
}
