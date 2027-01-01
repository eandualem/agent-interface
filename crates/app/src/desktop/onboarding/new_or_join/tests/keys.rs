//! First run's own screens by keyboard alone: Tab through what can be pressed,
//! Enter on what has the keys or on the main button, Escape as Back.

use super::*;
use gpui::{ClipboardItem, KeyUpEvent, Keystroke};

/// Press `key` and let it go, as a person does: a focused button acts on that.
pub(super) fn press(key: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(key);
    let keystroke = Keystroke::parse(key).unwrap();
    cx.simulate_event(KeyUpEvent { keystroke });
    settle(cx);
}

/// `key`, still held from an earlier press, then let go.
pub(super) fn held(key: &str, cx: &mut VisualTestContext) {
    let keystroke = Keystroke::parse(key).unwrap();
    for _ in 0..3 {
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: true,
            prefer_character_input: false,
        });
        settle(cx);
    }
    cx.simulate_event(KeyUpEvent { keystroke });
    settle(cx);
}

pub(super) fn tabs(count: usize, cx: &mut VisualTestContext) {
    for _ in 0..count {
        press("tab", cx);
    }
}

/// From the question to the Join page and its fields, with keys only.
pub(super) fn fill_by_keys(folder: &std::path::Path, cx: &mut VisualTestContext) {
    tabs(2, cx);
    press("enter", cx);
    assert!(shows("join-folder", cx));
    cx.write_to_clipboard(ClipboardItem::new_string("e".repeat(400)));
    press("secondary-v", cx);
    press("tab", cx);
    cx.simulate_keystrokes(select_all_chord());
    cx.simulate_input(folder.to_str().unwrap());
    settle(cx);
}

#[gpui::test]
fn interface_size_never_lies_over_a_screen(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[]);
    let (_view, _bound, cx) = alone(&machine, None, cx);
    let sizes = |cx: &mut VisualTestContext| cx.debug_bounds("interface-size").unwrap();
    // The smallest window, and one with room beside the column.
    for (width, height, corner) in [(640., 420., false), (1200., 800., true)] {
        cx.simulate_resize(gpui::size(px(width), px(height)));
        settle(cx);
        assert_asked(cx);
        let skip = cx.debug_bounds("first-skip").unwrap();
        assert!(!sizes(cx).intersects(&skip), "{width}");
        assert_eq!(sizes(cx).left() > skip.right(), corner);
        press("enter", cx);
        let next = cx.debug_bounds("profile-flow-continue").unwrap();
        assert!(!sizes(cx).intersects(&next), "{width}");
        assert_eq!(sizes(cx).left() > next.right(), corner);
        press("escape", cx);
    }
}

#[gpui::test]
fn a_profile_is_joined_with_keys_only(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.joins(true, &[machine.team(Some(false))]);
    let (_view, bound, cx) = alone(&machine, None, cx);
    let folder = machine.dir.path().join("work");
    fill_by_keys(&folder, cx);

    // Past Choose… to Join, back over it to the folder, and there again.
    tabs(2, cx);
    press("shift-tab", cx);
    press("shift-tab", cx);
    cx.simulate_keystrokes(select_all_chord());
    cx.simulate_input(folder.to_str().unwrap());
    tabs(2, cx);
    assert!(machine.sent().is_empty());
    press("enter", cx);
    assert_eq!(*bound.borrow(), ["profile-team"]);
    let sent = machine.sent();
    assert_eq!(machine.actions(), ["join_profile"]);
    assert_eq!(sent[0]["join"]["code"], json!("e".repeat(400)));
    assert_eq!(sent[0]["join"]["root"], json!(folder));
}

/// Core was stopped, so only the list after the join shows its protocol.
#[gpui::test]
fn a_joined_profile_of_another_protocol_is_named_and_starts_nothing(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let mut entry = machine.team(Some(false));
    entry["protocol_version"] = json!(3);
    machine.joins(false, &[entry]);
    let (view, bound, cx) = alone(&machine, None, cx);
    fill_by_keys(&machine.dir.path().join("work"), cx);
    press("enter", cx);
    assert_not_reached(&view, cx);
    view.read_with(cx, |view, _| match &view.service {
        Service::Failed(reason) => assert!(reason.contains("protocol version"), "{reason}"),
        _ => unreachable!(),
    });
    assert!(bound.borrow().is_empty());
    assert_eq!(machine.actions(), ["join_profile"]);
}

#[gpui::test]
fn a_join_that_never_began_keeps_the_code_and_folder_for_a_new_request(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let answer = ("action_required", "service_unavailable", "new_request");
    machine.answers("join_profile", 3, answer, &json!({}));
    let (_view, bound, cx) = alone(&machine, None, cx);
    fill_by_keys(&machine.dir.path().join("work"), cx);
    press("enter", cx);
    assert!(!shows("join-folder", cx));
    machine.joins(true, &[machine.team(Some(false))]);
    // Start again returns to the fields. Only a fresh press sends the join.
    press("enter", cx);
    assert!(shows("join-folder", cx));
    held("enter", cx);
    assert_eq!(machine.actions(), ["join_profile"]);
    press("enter", cx);
    assert_eq!(machine.actions(), ["join_profile"; 2]);
    let sent = machine.sent();
    assert!(sent[0]["join"] == sent[1]["join"]);
    assert_ne!(sent[0]["request_id"], sent[1]["request_id"]);
    assert_eq!(*bound.borrow(), ["profile-team"]);
}

#[gpui::test]
fn an_ended_join_explains_why_and_waits_for_another_code(cx: &mut TestAppContext) {
    for (reason, words) in [
        ("code_used", "used already"),
        ("code_expired", "join code lapsed"),
        ("home_unreachable", "Check that the home is online"),
        ("join_expired", "lapsed before it was approved"),
    ] {
        let machine = Machine::fresh();
        let (code, data) = if reason == "join_expired" {
            (
                reason,
                json!({"profile_id":"profile-team","profile_name":"team"}),
            )
        } else {
            ("join_failed", json!({"reason":reason}))
        };
        machine.answers("join_profile", 1, ("failed", code, "new_request"), &data);
        let (view, bound, cx) = alone(&machine, None, cx);
        fill_by_keys(&machine.dir.path().join("work"), cx);
        press("enter", cx);
        let line = view.update(cx, |view, cx| view.way_parts(cx).unwrap().1);
        assert!(line.contains(words), "{line}");
        press("enter", cx);
        assert!(shows("join-folder", cx));
        press("enter", cx);
        assert_eq!(machine.actions(), ["join_profile"], "{reason}");
        assert!(bound.borrow().is_empty());
    }
}

#[gpui::test]
fn a_join_that_finished_before_cancel_waits_for_open(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (_view, bound, cx) = alone(&machine, None, cx);
    fill_by_keys(&machine.dir.path().join("work"), cx);
    press("enter", cx);
    assert!(shows("join-retry", cx));

    let profile = machine.team(Some(false));
    let data = json!({
        "core_dir": machine.dir.path(), "service_state": "running", "health": "healthy",
        "profile": profile,
    });
    machine.answers(
        "cancel_join_profile",
        0,
        ("completed", "joined", "none"),
        &data,
    );
    machine.lists_after("cancel_join_profile", &[profile]);
    tabs(2, cx);
    press("enter", cx);
    assert_eq!(machine.actions(), ["join_profile", "cancel_join_profile"]);
    let sent = machine.sent();
    assert_eq!(sent[0]["request_id"], sent[1]["request_id"]);
    held("enter", cx);
    assert!(shows("join-go-on", cx) && bound.borrow().is_empty());
    press("enter", cx);
    assert_eq!(*bound.borrow(), ["profile-team"]);
}

/// Held on from the screen before, Space would press the button that has the keys
/// now as it is let go. In a field it goes on writing.
#[gpui::test]
fn a_held_space_presses_no_button_and_writes_on_in_a_field(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (_view, _bound, cx) = alone(&machine, None, cx);
    tabs(2, cx);
    held("space", cx);
    assert_asked(cx);
    press("space", cx);
    assert!(shows("join-folder", cx));

    // Past the code to the folder.
    tabs(1, cx);
    let goes_on = cx.update(|window, cx| {
        let keystroke = Keystroke {
            key: "space".into(),
            key_char: Some(" ".into()),
            ..Keystroke::default()
        };
        let event = KeyDownEvent {
            keystroke,
            is_held: true,
            prefer_character_input: false,
        };
        window.dispatch_event(gpui::PlatformInput::KeyDown(event), cx)
    });
    // The platform writes it where nobody took it.
    assert!(goes_on.propagate);
}

#[gpui::test]
fn tab_stays_in_first_run_and_reaches_skip(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (_library, window, mut vcx) = first_run_on(&machine, cx);
    let cx = &mut vcx;
    let view = window.read_with(cx, |browser, _| {
        browser.onboarding.as_ref().unwrap().0.clone()
    });
    let view = view.unwrap();
    // The window under it has stops of its own.
    for key in ["tab", "shift-tab"] {
        for _ in 0..12 {
            press(key, cx);
            let inside = cx.update(|window, cx| {
                let focus = view.read(cx).focus.clone();
                focus.contains_focused(window, cx) && !focus.is_focused(window)
            });
            assert!(inside, "{key} left first run, or went nowhere");
        }
    }
    window
        .update(cx, |_, window, cx| {
            let focus = view.read(cx).focus.clone();
            window.focus(&focus, cx)
        })
        .unwrap();
    settle(cx);
    tabs(3, cx);
    press("enter", cx);
    first_run_ends(window, cx);
    assert!(machine.sent().is_empty());
    close_browser(window, cx);
}

#[gpui::test]
fn a_joined_profile_is_tried_again_with_enter(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[machine.team(Some(false))]);
    machine.team.unroute("GET", "/api/agents");
    let (view, bound, cx) = alone(&machine, None, cx);
    assert_not_reached(&view, cx);
    // There is nothing to go back to, and a key held from before is no answer.
    press("escape", cx);
    held("enter", cx);
    assert_not_reached(&view, cx);
    // While a check runs, Enter asks for no second one.
    view.update(cx, |view, _| view.checking = true);
    press("enter", cx);
    assert_not_reached(&view, cx);
    view.update(cx, |view, _| {
        assert!(!view.recheck);
        view.checking = false;
    });
    // Its home is back, and Enter is Try again.
    let agents = FakeReply::ok(json!({ "items": [], "total": 0 }));
    machine.team.route("GET", "/api/agents", agents);
    *probe::FOUND.lock().unwrap() = Some(machine.probe());
    press("enter", cx);
    assert_eq!(*bound.borrow(), ["profile-team"]);

    machine.team.unroute("GET", "/api/agents");
    let (view, bound, cx) = alone(&machine, None, cx);
    assert_not_reached(&view, cx);
    tabs(2, cx); // Try again, Copy the reason
    press("enter", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert!(copied.is_some_and(|reason| !reason.is_empty()));
    assert_not_reached(&view, cx);
    press("tab", cx);
    press("enter", cx);
    assert!(bound.borrow().is_empty());
    assert!(Settings::current().setup_done, "Continue with terminals");
}

#[gpui::test]
fn escape_goes_back_once_and_never_gives_a_join_up(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let waiting = json!({
        "join_id": "__ID__", "profile_id": "profile-team", "profile_name": "team",
        "fingerprint": "SHA256:4A7F:9C12", "exchange": "019a8f3e7c2b7d4e9a1f2b3c4d5e6f90",
        "expires_at": "2026-12-24T12:05:00Z",
    });
    let answer = ("action_required", "approval_required", "same_request");
    machine.answers("join_profile", 3, answer, &waiting);
    let cancelled = json!({"cancelled_request_id": "__ID__", "can_start_new_request": true});
    let answer = ("completed", "join_cancelled", "new_request");
    machine.answers("cancel_join_profile", 0, answer, &cancelled);
    let (_view, _bound, cx) = alone(&machine, None, cx);

    press("escape", cx);
    assert_asked(cx);
    tabs(2, cx);
    press("enter", cx);
    press("tab", cx);
    press("escape", cx);
    assert_asked(cx);
    // The question has the keys again, and the first answer is marked.
    held("escape", cx);
    assert_asked(cx);

    fill_by_keys(&machine.dir.path().join("work"), cx);
    press("enter", cx);
    press("escape", cx);
    assert!(
        !machine
            .actions()
            .iter()
            .any(|sent| sent == "cancel_join_profile")
    );
    assert!(!shows("first-join", cx));
    // Cancel is reached while it runs, and the end is left with Enter.
    press("tab", cx);
    press("enter", cx);
    assert!(
        machine
            .actions()
            .iter()
            .any(|sent| sent == "cancel_join_profile")
    );
    assert!(!shows("join-folder", cx));
    press("enter", cx);
    assert!(shows("join-folder", cx), "Start again");
}

#[gpui::test]
fn enter_opens_a_joined_profile_only_when_pressed_anew(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.write("sandbox.json", &sandbox::lacks().to_string());
    let (_view, bound, cx) = alone(&machine, None, cx);
    fill_by_keys(&machine.dir.path().join("work"), cx);
    press("enter", cx);
    assert!(shows("join-retry", cx));
    machine.joins(true, &[machine.team(Some(false))]);
    // Held past the end of the join.
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(shows("join-go-on", cx));
    held("enter", cx);
    assert!(shows("join-go-on", cx) && bound.borrow().is_empty());
    press("enter", cx);
    assert_eq!(*bound.borrow(), ["profile-team"]);
}

#[gpui::test]
fn a_join_without_an_answer_is_tried_again_and_cancelled_with_keys(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (_view, _bound, cx) = alone(&machine, None, cx);
    // Core says nothing that can be read: Try again shows, and Cancel.
    fill_by_keys(&machine.dir.path().join("work"), cx);
    press("enter", cx);
    assert_eq!(machine.actions(), ["join_profile"]);

    // Try again goes as it is pressed, and the answer brings another stage.
    let waiting = json!({
        "join_id": "__ID__", "profile_id": "profile-team", "profile_name": "team",
        "fingerprint": "SHA256:4A7F:9C12", "exchange": "019a8f3e7c2b7d4e9a1f2b3c4d5e6f90",
        "expires_at": "2026-12-24T12:05:00Z",
    });
    let answer = ("action_required", "approval_required", "same_request");
    machine.answers("join_profile", 3, answer, &waiting);
    let cancelled = json!({"cancelled_request_id": "__ID__", "can_start_new_request": true});
    let answer = ("completed", "join_cancelled", "new_request");
    machine.answers("cancel_join_profile", 0, answer, &cancelled);
    press("tab", cx);
    press("enter", cx);
    // The same request once more, and by this key alone.
    let sent = machine.sent();
    assert_eq!(machine.actions(), ["join_profile", "join_profile"]);
    assert_eq!(sent[0]["request_id"], sent[1]["request_id"]);

    press("tab", cx);
    press("enter", cx);
    assert!(
        machine
            .actions()
            .iter()
            .any(|sent| sent == "cancel_join_profile")
    );
    press("enter", cx);
    assert!(shows("join-folder", cx), "Start again");
}

#[gpui::test]
fn enter_on_the_last_interface_size_answers_nothing_else(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[]);
    let (view, _bound, cx) = alone(&machine, None, cx);
    // The larger step is the screen's last stop.
    press("shift-tab", cx);
    for _ in 0..crate::desktop::zoom::SIZES.len() + 2 {
        press("enter", cx);
        assert_asked(cx);
    }
    assert!(view.read_with(cx, |view, _| view.flow.is_none()));
    // Tab goes on from there, round to the first answer.
    press("tab", cx);
    press("enter", cx);
    assert!(shows("profile-flow-continue", cx));
    assert!(machine.sent().is_empty());
}

#[gpui::test]
fn the_keys_come_through_while_a_joined_profile_is_opened(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.joins(true, &[machine.team(Some(false))]);
    machine.team.unroute("GET", "/api/agents");
    let (_library, window, mut vcx) = first_run_on(&machine, cx);
    let cx = &mut vcx;
    fill_by_keys(&machine.dir.path().join("work"), cx);
    press("enter", cx);
    let view = window.read_with(cx, |browser, _| {
        browser.onboarding.as_ref().unwrap().0.clone()
    });
    let view = view.unwrap();
    wait_until(cx, window, |_, cx| {
        matches!(view.read(cx).service, Service::Failed(_))
    });
    settle(cx);
    assert_not_reached(&view, cx);
    // Enter is Try again, which finds the profile's home back.
    let agents = FakeReply::ok(json!({ "items": [], "total": 0 }));
    machine.team.route("GET", "/api/agents", agents);
    *probe::FOUND.lock().unwrap() = Some(machine.probe());
    press("enter", cx);
    first_run_ends(window, cx);
    close_browser(window, cx);
}
