//! After a join in first run on a computer that can't sandbox an agent: it stops
//! to say what is missing where that is known by then, and else goes on.

use super::{
    keys::{fill_by_keys, press, tabs},
    *,
};
use crate::desktop::tests::click_unanswered;
use gpui::Keystroke;

/// One thing is missing.
pub(super) fn lacks() -> Value {
    json!({
        "ready": false,
        "missing": [{"what": "user_namespaces", "title": "Example title", "why": "Example reason.",
                     "command": "one", "needs_password": true}],
        "command": "one", "then": "nothing",
    })
}

pub(super) fn ready() -> Value {
    json!({"ready": true, "missing": [], "command": null, "then": "nothing"})
}

/// The service can't sandbox an agent.
pub(super) fn cannot_confine(machine: &Machine) {
    let health = json!({
        "healthy": true,
        "components": {"home": {"healthy": true}, "journal": {"healthy": true},
                       "service": {"healthy": true}},
        "version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
        "started": "2026-12-24T23:36:30.917857248Z",
        "cannot_confine": "the sandbox probe failed",
    });
    machine.team.route("GET", "/health", FakeReply::ok(health));
}

/// How often Core was asked about the sandbox.
pub(super) fn asked(machine: &Machine) -> usize {
    let checks = std::fs::read_to_string(machine.dir.path().join("checks"));
    checks.unwrap_or_default().lines().count()
}

/// Join by keys. Core answers the first time with nothing that can be read, so
/// what it says of the sandbox is in before the join is through.
pub(super) fn joins(machine: &Machine, cx: &mut VisualTestContext) {
    fill_by_keys(&machine.dir.path().join("work"), cx);
    assert_eq!(asked(machine), 0, "nothing is asked before Join");
    press("enter", cx);
    assert_eq!(machine.actions(), ["join_profile"]);
    machine.joins(true, &[machine.team(Some(false))]);
    press("tab", cx);
    press("enter", cx);
    assert_eq!(machine.actions(), ["join_profile"; 2]);
}

/// Join by keys where the join finishes before Cancel runs, so first run waits
/// even when the computer lacks nothing for the sandbox.
fn joins_while_cancelling(machine: &Machine, cx: &mut VisualTestContext) {
    fill_by_keys(&machine.dir.path().join("work"), cx);
    press("enter", cx);
    assert!(shows("join-retry", cx));
    let mut profile = machine.team(Some(false));
    profile.as_object_mut().unwrap().remove("state");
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
    machine.lists_after("cancel_join_profile", &[machine.team(Some(false))]);
    tabs(2, cx);
    press("enter", cx);
}

#[gpui::test]
fn first_run_stops_where_something_is_missing(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.write("sandbox.json", &lacks().to_string());
    let (_view, bound, cx) = alone(&machine, None, cx);
    joins(&machine, cx);
    assert!(shows("join-go-on", cx) && shows("join-sandbox", cx));
    // First run stands in the middle, and so does the help.
    let mut middle = |selector| cx.debug_bounds(selector).expect(selector).center().x;
    assert_eq!(middle("sandbox-mend"), middle("join-go-on"));
    assert!(bound.borrow().is_empty());
    // The way on is the main button, whatever is missing.
    press("enter", cx);
    assert_eq!(*bound.borrow(), ["profile-team"]);
    // The join was sent twice, but pressed once: so was the question.
    assert_eq!(asked(&machine), 1);
}

#[gpui::test]
fn the_help_goes_once_nothing_is_missing_and_the_person_goes_on(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.write("sandbox.json", &lacks().to_string());
    let (_view, bound, cx) = alone(&machine, None, cx);
    joins(&machine, cx);
    assert!(shows("sandbox-missing-0", cx) && !shows("without-sandbox", cx));
    machine.write("sandbox.json", &ready().to_string());
    click("sandbox-mend", cx);
    assert_eq!(asked(&machine), 2);
    assert!(!shows("sandbox-help", cx) && shows("join-go-on", cx));
    assert!(bound.borrow().is_empty());
    click("join-go-on", cx);
    assert_eq!(*bound.borrow(), ["profile-team"]);
}

#[gpui::test]
fn the_help_is_worked_with_keys_only(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.write("sandbox.json", &lacks().to_string());
    let (_view, bound, cx) = alone(&machine, None, cx);
    joins(&machine, cx);
    // Past Open to Copy, then to Check again.
    tabs(2, cx);
    press("enter", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("one"));
    machine.write("sandbox.json", &ready().to_string());
    press("tab", cx);
    press("enter", cx);
    assert_eq!(asked(&machine), 2);
    assert!(!shows("sandbox-help", cx) && bound.borrow().is_empty());
    // What had the keys is gone, so they are the page's again.
    press("enter", cx);
    assert_eq!(*bound.borrow(), ["profile-team"]);
}

/// Press `key` and draw what that shows, without running what it sends.
pub(super) fn press_unanswered(key: &str, cx: &mut VisualTestContext) {
    let keystroke = Keystroke::parse(key).unwrap();
    let pressed = keystroke.clone();
    cx.update(|window, cx| {
        window.dispatch_keystroke(pressed, cx);
    });
    cx.update(|window, cx| {
        let up = gpui::PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke });
        window.dispatch_event(up, cx);
        window.refresh();
    });
}

#[gpui::test]
fn first_run_waits_while_the_service_restarts_and_goes_on_after(cx: &mut TestAppContext) {
    let mut seen = Vec::new();
    for by_keys in [false, true] {
        // First run waits, as the join finished before Cancel ran.
        let machine = Machine::fresh();
        machine.write("sandbox.json", &ready().to_string());
        cannot_confine(&machine);
        let (_view, bound, cx) = alone(&machine, None, cx);
        joins_while_cancelling(&machine, cx);
        assert!(shows("join-go-on", cx) && shows("sandbox-restart", cx));
        if by_keys {
            // Past Open to Restart the service, whose press gives the page the keys.
            tabs(2, cx);
            press_unanswered("enter", cx);
            press_unanswered("enter", cx);
        } else {
            click_unanswered("sandbox-mend", cx);
            click_unanswered("join-go-on", cx);
        }
        settle(cx);
        // This computer's service doesn't restart.
        let waited = bound.borrow().is_empty() && shows("sandbox-restart-failed", cx);
        if by_keys {
            press("enter", cx);
        } else if waited {
            click("join-go-on", cx);
        }
        seen.push((waited, bound.borrow().len()));
    }
    assert_eq!(seen, [(true, 1); 2], "by click, and by keys");
}

#[gpui::test]
fn a_service_that_cannot_sandbox_stops_nothing_but_is_shown_where_first_run_waits(
    cx: &mut TestAppContext,
) {
    // Core doesn't know the question. The second time, the join finishes before
    // Cancel runs, which first run waits for.
    for waits in [false, true] {
        let machine = Machine::fresh();
        cannot_confine(&machine);
        if !waits {
            machine.joins(true, &[machine.team(Some(false))]);
        }
        let (_view, bound, cx) = alone(&machine, None, cx);
        if waits {
            joins_while_cancelling(&machine, cx);
        } else {
            fill_by_keys(&machine.dir.path().join("work"), cx);
            press("enter", cx);
        }
        assert_eq!(bound.borrow().is_empty(), waits);
        for selector in ["join-go-on", "sandbox-fix", "sandbox-mend"] {
            assert_eq!(shows(selector, cx), waits, "{selector}");
        }
        assert!(!shows("without-sandbox", cx));
    }
}

#[gpui::test]
fn first_run_goes_on_by_itself_where_nothing_is_known_to_be_missing(cx: &mut TestAppContext) {
    // Ready, and a Core that doesn't know the question.
    for check in [Some(ready()), None] {
        let machine = Machine::fresh();
        if let Some(check) = &check {
            machine.write("sandbox.json", &check.to_string());
        }
        let (_view, bound, cx) = alone(&machine, None, cx);
        joins(&machine, cx);
        assert_eq!(asked(&machine), 1, "{check:?}");
        assert!(!shows("join-go-on", cx) && !shows("join-sandbox", cx));
        assert_eq!(*bound.borrow(), ["profile-team"], "{check:?}");
    }
}

/// The guide of a profile that was there asks by itself: nothing was set up that
/// could have said it.
#[gpui::test]
fn the_guide_of_a_profile_there_was_says_what_is_missing(cx: &mut TestAppContext) {
    for stopped in [false, true] {
        let machine = Machine::fresh();
        machine.write("sandbox.json", &lacks().to_string());
        let profiles = [machine.team(Some(true))];
        if stopped {
            machine.starts(&profiles);
        } else {
            machine.lists(&profiles);
        }
        let (view, _bound, cx) = alone(&machine, None, cx);
        if stopped {
            click("first-new", cx);
        }
        assert!(guide(&view, cx).is_some(), "stopped: {stopped}");
        assert!(shows("sandbox-missing-0", cx), "stopped: {stopped}");
        assert!(!machine.actions().contains(&"initialize".to_owned()));
    }
}

/// The answer may come before the join is through or after it: each iteration
/// runs them in another order.
#[gpui::test(iterations = 20)]
fn an_answer_after_first_run_went_on_stops_nothing(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.write("sandbox.json", &lacks().to_string());
    machine.joins(true, &[machine.team(Some(false))]);
    let (_view, bound, cx) = alone(&machine, None, cx);
    fill_by_keys(&machine.dir.path().join("work"), cx);
    press("enter", cx);
    assert_eq!(asked(&machine), 1);
    let stopped = shows("join-go-on", cx);
    assert_eq!(shows("join-sandbox", cx), stopped);
    assert_eq!(bound.borrow().is_empty(), stopped);
}
