//! After a join in first run on a computer that can't sandbox an agent: it stops
//! to say what is missing where that is known by then, and else goes on.

use super::{
    keys::{fill_by_keys, press},
    *,
};

/// One thing is missing.
fn lacks() -> Value {
    json!({
        "ready": false,
        "missing": [{"what": "user_namespaces", "title": "Example title", "why": "Example reason.",
                     "command": "one", "needs_password": true}],
        "command": "one", "then": "nothing",
    })
}

fn ready() -> Value {
    json!({"ready": true, "missing": [], "command": null, "then": "nothing"})
}

/// How often Core was asked about the sandbox.
fn asked(machine: &Machine) -> usize {
    let checks = std::fs::read_to_string(machine.dir.path().join("checks"));
    checks.unwrap_or_default().lines().count()
}

/// Join by keys. Core answers the first time with nothing that can be read, so
/// what it says of the sandbox is in before the join is through.
fn joins(machine: &Machine, cx: &mut VisualTestContext) {
    fill_by_keys(&machine.dir.path().join("work"), cx);
    assert_eq!(asked(machine), 0, "nothing is asked before Join");
    press("enter", cx);
    assert_eq!(machine.actions(), ["join_profile"]);
    machine.joins(true, &[machine.team(Some(false))]);
    press("tab", cx);
    press("enter", cx);
    assert_eq!(machine.actions(), ["join_profile"; 2]);
}

#[gpui::test]
fn first_run_stops_where_something_is_missing(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.write("sandbox.json", &lacks().to_string());
    let (_view, bound, cx) = alone(&machine, None, cx);
    joins(&machine, cx);
    assert!(shows("join-go-on", cx) && shows("join-sandbox", cx));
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
