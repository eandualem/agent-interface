//! First run finds a profile after all, or loses it on the next check.

use super::*;

#[gpui::test]
fn looking_up_an_existing_profile_never_asks_for_a_new_name(cx: &mut TestAppContext) {
    retry_connection(false, cx);
}

#[gpui::test]
fn a_profile_removed_after_a_failed_connection_returns_to_the_question(cx: &mut TestAppContext) {
    retry_connection(true, cx);
}

fn pending_lookup(
    cx: &mut TestAppContext,
) -> (Machine, Value, Entity<Onboarding>, &mut VisualTestContext) {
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
    // As in finds(), but stop to draw while the profile lookup is pending.
    view.update_in(cx, |view, window, cx| {
        window.focus(&view.focus, cx);
        cx.on_focus_lost(window, |_, window, cx| {
            if let Some(focus) = window.focus_lost_restore_target(cx) {
                window.focus(&focus, cx);
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            }
        })
        .detach();
    });
    cx.simulate_resize(gpui::size(px(1200.), px(800.)));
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
    (machine, work, view, cx)
}

#[gpui::test]
fn the_guide_takes_focus_after_a_size_change_during_lookup(cx: &mut TestAppContext) {
    let (_machine, _, view, cx) = pending_lookup(cx);
    let size = cx.debug_bounds("interface-size").unwrap();
    let position = gpui::point(
        size.right() - px(tokens().size.revision_step / 2.),
        size.center().y,
    );
    let old = crate::desktop::zoom::percent();
    // Dispatch both halves before the executor can finish the lookup.
    cx.update(|window, cx| {
        let button = gpui::MouseButton::Left;
        window.dispatch_event(
            gpui::PlatformInput::MouseDown(gpui::MouseDownEvent {
                position,
                button,
                click_count: 1,
                modifiers: Modifiers::default(),
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            gpui::PlatformInput::MouseUp(gpui::MouseUpEvent {
                position,
                button,
                click_count: 1,
                modifiers: Modifiers::default(),
            }),
            cx,
        );
    });
    assert!(crate::desktop::zoom::percent() > old);
    assert!(guide(&view, cx).is_none());
    settle(cx);
    assert_eq!(guide(&view, cx).as_deref(), Some("profile-team"));
    view.update_in(cx, |v, window, cx| {
        assert!(v.flow.as_ref().unwrap().0.read(cx).has_keys(window, cx));
    });
}

#[gpui::test]
fn why_a_profile_cannot_be_opened_is_copied(cx: &mut TestAppContext) {
    let (machine, _, view, cx) = pending_lookup(cx);
    assert!(!shows("profile-reason-copy", cx), "nothing failed yet");
    machine.lists(&[unserved("profile-team", "failed", Some(CANNOT_OPEN))]);
    settle(cx);
    assert!(guide(&view, cx).is_none());
    assert!(shows("profile-again", cx));
    assert!(shows("profile-reason-copy", cx), "nothing copies it");
    click("profile-reason-copy", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(CANNOT_OPEN));
}

fn retry_connection(removed: bool, cx: &mut TestAppContext) {
    let (machine, work, view, cx) = pending_lookup(cx);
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
    keys::press("enter", cx);
    assert!(!shows("profile-flow-continue", cx));
    assert!(shows("profile-again", cx) && shows("terminals-only", cx));
    view.update_in(cx, |v, window, cx| {
        let flow = &v.flow.as_ref().unwrap().0;
        let reason = flow.update(cx, |flow, cx| flow.parts(window, cx).line);
        assert_eq!(reason.as_ref(), CANNOT_OPEN);
    });

    if removed {
        machine.lists(&[]);
        std::fs::remove_file(machine.dir.path().join("show-profile-team")).unwrap();
        keys::press("enter", cx);
        assert_asked(cx);
        keys::press("enter", cx);
        assert!(shows("profile-flow-continue", cx) && shows("first-back", cx));
        cx.dispatch_action(crate::desktop::SelectAll);
        cx.dispatch_action(crate::desktop::Copy);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some(flow::FIRST_NAME));
        assert!(machine.sent().is_empty());
        return;
    }

    // The same main action is available after a click beside the card.
    let button = cx.debug_bounds("profile-again").unwrap();
    cx.simulate_click(gpui::point(px(8.), button.center().y), Modifiers::default());
    settle(cx);
    machine.lists(&[work]);
    keys::held("enter", cx);
    assert!(guide(&view, cx).is_none());
    keys::press("enter", cx);
    assert_eq!(guide(&view, cx).as_deref(), Some("profile-team"));
    view.update_in(cx, |v, window, cx| {
        assert!(v.flow.as_ref().unwrap().0.read(cx).has_keys(window, cx));
    });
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
