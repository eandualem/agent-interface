//! First run finds a profile after all, or loses it on the next check.

use super::*;

#[gpui::test]
fn looking_up_an_existing_profile_never_asks_for_a_new_name(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let mut work = machine.team(Some(true));
    work["display_name"] = json!("Work");
    machine.lists(std::slice::from_ref(&work));
    let probe = machine.probe();
    allow_external_wakes(cx);
    let preferences = Settings {
        intro_seen: true,
        ..Settings::default()
    };
    preferences.apply();
    let (view, cx) = cx.add_window_view(|_, cx| Onboarding::for_test(&preferences, true, cx));
    view.update(cx, |view, cx| view.apply_probe(probe, cx));

    // Run the service check, then draw the frame that starts the separate
    // profile lookup without letting its worker answer yet.
    while view.read_with(cx, |v, _| v.service == Service::Starting) {
        assert!(cx.executor().tick(), "service check never finished");
    }
    view.read_with(cx, |v, _| assert_eq!(v.service, Service::Ready));
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    let during = shows("profile-flow-continue", cx);
    assert!(shows("terminals-only", cx));
    assert!(!shows("profile-again", cx));

    // The list still names Work, but its own entry can't be read.
    machine.write("show-profile-team", "");
    settle(cx);
    assert!(guide(&view, cx).is_none());
    let failed = shows("profile-flow-continue", cx);
    assert_eq!(
        (during, failed),
        (false, false),
        "name form during lookup and after failure"
    );
    assert!(shows("profile-again", cx) && shows("terminals-only", cx));

    // The entry can be read again, but the profile won't connect yet.
    machine.lists(&[unserved("profile-team", "failed", Some(CANNOT_OPEN))]);
    click("profile-again", cx);
    assert!(!shows("profile-flow-continue", cx));
    assert!(shows("profile-again", cx) && shows("terminals-only", cx));
    view.read_with(cx, |v, cx| {
        let flow = v.flow.as_ref().unwrap().0.read(cx);
        assert_eq!(flow.profile_id(), Some("profile-team"));
        assert!(flow.connected_profile().is_none());
    });

    machine.lists(&[work]);
    keys::held("enter", cx);
    assert!(guide(&view, cx).is_none());
    keys::press("enter", cx);
    assert_eq!(guide(&view, cx).as_deref(), Some("profile-team"));
    assert!(machine.sent().is_empty());
}

#[gpui::test]
fn a_profile_gone_on_retry_leaves_a_way_back_before_continue(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.starts(&[unserved(WORK, "failed", Some(CANNOT_OPEN))]);
    let (view, bound, cx) = alone(&machine, None, cx);
    assert_asked(cx);
    click("first-new", cx);
    view.read_with(cx, |v, _| {
        assert!(matches!(v.service, Service::Unserved(_)))
    });

    machine.lists(&[]);
    *probe::FOUND.lock().unwrap() = Some(machine.probe());
    click("service-again", cx);
    assert!(shows("profile-flow-continue", cx));
    let back = shows("first-back", cx);
    keys::press("escape", cx);
    assert_eq!(
        (back, shows("first-join", cx)),
        (true, true),
        "Back and Escape"
    );
    assert_asked(cx);
    assert!(bound.borrow().is_empty());
    assert_eq!(machine.actions(), ["start_service"]);
}
