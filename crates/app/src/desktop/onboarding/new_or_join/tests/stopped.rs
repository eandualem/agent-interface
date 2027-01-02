//! A Core that is only stopped: what the person clicks has it start its service,
//! and what that lists then decides.

use super::*;

#[cfg(debug_assertions)]
fn stopped_machine() -> Machine {
    let machine = Machine::fresh();
    std::fs::remove_file(machine.dir.path().join("service/service.sock")).unwrap();
    let socket = machine.team.socket_path();
    std::fs::rename(socket, socket.with_file_name("away.sock")).unwrap();
    machine.write("upgrade", r#"{"upgrade":null}"#);
    let refused = ("action_required", "service_unavailable", "same_request");
    machine.answers("start_service", 3, refused, &json!({}));
    machine
}

/// The first missed service check alone must never offer a start.
#[cfg(debug_assertions)]
fn second_check(cx: &mut VisualTestContext) {
    settle(cx);
    assert!(!shows("start-core", cx));
    cx.executor().advance_clock(Duration::from_secs(4));
    settle(cx);
}

#[cfg(debug_assertions)]
fn cold_workspace(
    machine: &Machine,
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, WindowHandle<Browser>, VisualTestContext) {
    cold_spaces(
        machine,
        cx,
        &[("Garden", Some(machine.team.profile_id()), true)],
    )
}

#[cfg(debug_assertions)]
fn cold_spaces(
    machine: &Machine,
    cx: &mut TestAppContext,
    spaces: &[(&str, Option<&str>, bool)],
) -> (tempfile::TempDir, WindowHandle<Browser>, VisualTestContext) {
    let client = machine.probe().client().unwrap().with_test_machine_id(None);
    let library = tempfile::tempdir().unwrap();
    crate::desktop::scenarios::seed_library(library.path(), spaces);
    let source = Err("no standalone tmux source".into());
    let (window, mut vcx) = open_browser(Some(library.path().into()), source, Some(client), cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.profile_failure().is_some()
    });
    (library, window, vcx)
}

/// The saved workspace opens when even the first lookup cannot reach Core.
#[cfg(debug_assertions)]
#[gpui::test]
fn opening_a_workspace_with_stopped_core_offers_start_on_enter(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let (_library, window, mut vcx) = cold_workspace(&machine, cx);
    second_check(&mut vcx);
    assert!(shows("change-profile", &mut vcx));
    assert!(machine.sent().is_empty());
    assert!(
        shows("start-core", &mut vcx),
        "the unavailable workspace offers to change profile but cannot start the service"
    );
    vcx.simulate_keystrokes("enter");
    wait_until(&mut vcx, window, |_, _| !machine.sent().is_empty());
    assert_eq!(machine.actions(), ["start_service"]);
    close_browser(window, &mut vcx);
}

#[cfg(debug_assertions)]
fn bound_workspace(
    machine: &Machine,
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, WindowHandle<Browser>, VisualTestContext) {
    let client = machine.probe().client().unwrap().with_test_machine_id(None);
    let (library, window, mut vcx) =
        crate::desktop::scenarios::open_bound_browser(&machine.team, true, cx);
    window
        .update(&mut vcx, |browser, _, cx| {
            browser.use_profile_client(client);
            cx.notify();
        })
        .unwrap();
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.not_answering())
    });
    (library, window, vcx)
}

#[cfg(debug_assertions)]
fn measure_notice(cx: &mut VisualTestContext) {
    // The panel reserves the notice's measured height on the next frame.
    cx.update(|window, cx| window.simulate_next_frame(cx));
    settle(cx);
}

/// Bind with the connection verified while Core was up. Both sockets have
/// disappeared by the time the workspace reads its roster.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_bound_workspace_offers_to_start_stopped_core(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let (_library, window, mut vcx) = bound_workspace(&machine, cx);
    crate::desktop::settings::set_sidebar_width(220);
    vcx.simulate_resize(gpui::size(px(640.), px(420.)));
    second_check(&mut vcx);
    measure_notice(&mut vcx);
    assert!(shows("agents-not answering", &mut vcx));
    assert!(machine.sent().is_empty());
    let start = vcx
        .debug_bounds("start-core")
        .expect("the workspace shows that Core is not answering but has no button to start it");
    let list = window
        .read_with(&vcx, |browser, _| browser.agents_viewport_bounds())
        .unwrap();
    assert!(
        start.top() >= list.top() && start.bottom() <= list.bottom(),
        "{start:?} cut by {list:?}"
    );
    vcx.simulate_click(start.center(), Modifiers::default());
    wait_until(&mut vcx, window, |_, _| !machine.sent().is_empty());
    assert_eq!(machine.actions(), ["start_service"]);
    close_browser(window, &mut vcx);
}

#[cfg(debug_assertions)]
fn begin_upgrade(machine: &Machine) {
    let update = json!({"upgrade": {
        "id": "upgrade", "phase": "swapping", "from_version": "0.5.9", "to_version": "0.5.10"
    }});
    machine.write("upgrade", &update.to_string());
}

#[cfg(debug_assertions)]
#[gpui::test]
fn an_upgrade_between_offer_and_press_prevents_start(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let (_library, window, mut vcx) = cold_workspace(&machine, cx);
    second_check(&mut vcx);
    begin_upgrade(&machine);
    click("start-core", &mut vcx);
    assert!(!shows("start-core", &mut vcx));
    window
        .update(&mut vcx, |browser, _, cx| {
            assert_eq!(
                browser.service_notice(cx).unwrap().words(),
                "Agent Interface Core is being updated."
            );
        })
        .unwrap();
    assert!(machine.sent().is_empty());
    machine.write("upgrade", r#"{"upgrade":null}"#);
    vcx.executor().advance_clock(Duration::from_secs(4));
    settle(&mut vcx);
    assert!(shows("start-core", &mut vcx));
    assert!(machine.sent().is_empty());
    close_browser(window, &mut vcx);
}

#[cfg(debug_assertions)]
fn service_words(window: WindowHandle<Browser>, cx: &mut VisualTestContext) -> Option<String> {
    window
        .update(cx, |browser, _, cx| {
            let notice = browser.service_notice(cx);
            notice.map(|notice| notice.words().to_owned())
        })
        .unwrap()
}

#[cfg(debug_assertions)]
fn too_old(machine: &Machine) -> String {
    let client = machine.probe().client().unwrap();
    crate::desktop::profile_picker::core_too_old("0.5.8", client.program())
}

/// Its update is taken back between the look at its version and the one at its record.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_core_that_went_back_to_an_older_version_on_the_press_is_not_started(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let (_library, window, mut vcx) = cold_workspace(&machine, cx);
    second_check(&mut vcx);
    machine.write("rollback", "agent-interface 0.5.8\n");
    click("start-core", &mut vcx);
    let too_old = too_old(&machine);
    assert_eq!(service_words(window, &mut vcx), Some(too_old));
    assert!(machine.sent().is_empty());
    close_browser(window, &mut vcx);
}

/// Only the app was updated: starting that Core would not help.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_stopped_core_that_is_too_old_says_how_to_update_it(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    machine.write("version", "agent-interface 0.5.8\n");
    let (_library, window, mut vcx) = cold_workspace(&machine, cx);
    second_check(&mut vcx);
    let too_old = too_old(&machine);
    assert_eq!(service_words(window, &mut vcx).as_ref(), Some(&too_old));
    click("core-reason-copy", &mut vcx);
    let copied = vcx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_ref(), Some(&too_old));
    // Try again looks at it again.
    click("start-core", &mut vcx);
    assert_eq!(service_words(window, &mut vcx).as_ref(), Some(&too_old));
    assert!(machine.sent().is_empty());

    machine.write("version", "agent-interface 0.5.9\n");
    click("start-core", &mut vcx);
    wait_until(&mut vcx, window, |_, _| !machine.sent().is_empty());
    assert_eq!(machine.actions(), ["start_service"]);
    close_browser(window, &mut vcx);
}

/// Under AGENTS, where the panel is narrow.
#[cfg(debug_assertions)]
#[gpui::test]
fn why_core_is_not_started_is_copied_under_agents(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let (_library, window, mut vcx) = bound_workspace(&machine, cx);
    second_check(&mut vcx);
    assert!(!shows("core-reason-copy", &mut vcx));
    machine.write("version", "agent-interface 0.5.8\n");
    click("start-core", &mut vcx);
    measure_notice(&mut vcx);
    click("core-reason-copy", &mut vcx);
    let copied = vcx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied, Some(too_old(&machine)));
    close_browser(window, &mut vcx);
}

/// Tab goes from Try again to Copy, and then back to the finder.
#[cfg(debug_assertions)]
#[gpui::test]
fn why_core_is_not_started_is_copied_with_the_keyboard(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    machine.write("version", "agent-interface 0.5.8\n");
    let (_library, window, mut vcx) = bound_workspace(&machine, cx);
    second_check(&mut vcx);
    focus_panel(&mut vcx);
    vcx.simulate_keystrokes("tab tab enter");
    settle(&mut vcx);
    let copied = vcx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied, Some(too_old(&machine)));
    // Past Copy, and around to Try again.
    machine.write("version", "agent-interface 0.5.9\n");
    vcx.simulate_keystrokes("tab tab enter");
    wait_until(&mut vcx, window, |_, _| !machine.sent().is_empty());
    assert_eq!(machine.actions(), ["start_service"]);
    close_browser(window, &mut vcx);
}

/// Core can begin its update after the app looked and before setup answers.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_start_refused_by_an_upgrade_shows_only_what_core_says(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    upgrade::updating(&machine, "start_service");
    let (_library, window, mut vcx) = cold_workspace(&machine, cx);
    second_check(&mut vcx);
    click("start-core", &mut vcx);
    window
        .update(&mut vcx, |browser, _, cx| {
            assert_eq!(
                browser.service_notice(cx).unwrap().words(),
                crate::desktop::tests::UPDATING
            );
        })
        .unwrap();
    // Try again sends the same request, as Core allows.
    click("start-core", &mut vcx);
    let sent = machine.sent();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1]);
    close_browser(window, &mut vcx);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn a_returning_service_reconnects_both_saved_workspaces(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let profile = Some(machine.team.profile_id());
    let spaces = [("Garden", profile, true), ("Park", profile, true)];
    let (_library, window, mut vcx) = cold_spaces(&machine, cx, &spaces);
    second_check(&mut vcx);
    assert!(shows("start-core", &mut vcx));
    let socket = machine.team.socket_path();
    std::fs::rename(socket.with_file_name("away.sock"), socket).unwrap();
    machine.lists(&[machine.team(Some(true))]);
    let service = machine.dir.path().join("service");
    let _listener =
        agent_interface_test_support::unix_http::bind_private(&service, "service.sock").unwrap();
    vcx.executor().advance_clock(Duration::from_secs(4));
    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().is_some()
    });
    settle(&mut vcx);
    assert!(!shows("start-core", &mut vcx));
    assert!(machine.sent().is_empty());
    // Both lookups failed together. Only the first workspace saw the
    // outage. The second finds a listener on its very first check.
    window
        .update(&mut vcx, |browser, _, cx| {
            browser
                .layout
                .as_mut()
                .unwrap()
                .navigate_mut(|model| model.choose_workspace(&model.workspaces[1].id.clone()));
            cx.notify();
        })
        .unwrap();
    settle(&mut vcx);
    window
        .read_with(&vcx, |browser, _| {
            assert!(
                browser.active_agents().is_some(),
                "the second workspace stayed unavailable"
            );
        })
        .unwrap();
    close_browser(window, &mut vcx);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn jump_keeps_typing_when_core_returns(cx: &mut TestAppContext) {
    type_across_return(cx, false);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn jump_keeps_typing_when_another_window_saw_core_return(cx: &mut TestAppContext) {
    type_across_return(cx, true);
}

#[cfg(debug_assertions)]
fn type_across_return(cx: &mut TestAppContext, hide: bool) {
    let machine = stopped_machine();
    let mut other = hide.then(|| cold_workspace(&machine, cx));
    let (_library, window, mut vcx) = cold_workspace(&machine, cx);
    second_check(&mut vcx);
    assert!(shows("start-core", &mut vcx));
    vcx.simulate_keystrokes(&crate::desktop::scenarios::jump_chord());
    settle(&mut vcx);
    vcx.simulate_input("garde");
    settle(&mut vcx);
    let jump = |cx: &mut VisualTestContext| {
        window
            .update(cx, |browser, window, cx| {
                let field = browser.jump.as_ref().unwrap().field.read(cx);
                (field.focus.is_focused(window), field.value().to_owned())
            })
            .unwrap()
    };
    assert_eq!(jump(&mut vcx), (true, "garde".to_owned()));
    if hide {
        vcx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
        vcx.run_until_parked();
    }

    let service = machine.dir.path().join("service");
    let _listener =
        agent_interface_test_support::unix_http::bind_private(&service, "service.sock").unwrap();
    if let Some((_, _, visible)) = &mut other {
        // The listener returns before the profile. The visible window's
        // failed retry keeps the shared watch alive for the one shown next.
        settle(visible);
        assert!(shows("start-core", visible));
        visible.executor().advance_clock(Duration::from_secs(4));
        settle(visible);
        assert!(!shows("start-core", visible));
        assert!(shows("change-profile", visible));
    }
    let socket = machine.team.socket_path();
    std::fs::rename(socket.with_file_name("away.sock"), socket).unwrap();
    machine.lists(&[machine.team(Some(true))]);
    if hide {
        vcx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    } else {
        vcx.executor().advance_clock(Duration::from_secs(4));
    }
    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().is_some()
    });
    settle(&mut vcx);
    vcx.simulate_keystrokes("n");
    settle(&mut vcx);
    assert_eq!(jump(&mut vcx), (true, "garden".to_owned()));
    close_browser(window, &mut vcx);
    if let Some((_library, first, mut visible)) = other {
        close_browser(first, &mut visible);
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn a_listener_with_a_still_unavailable_profile_retries_only_once(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let (_library, window, mut vcx) = cold_workspace(&machine, cx);
    second_check(&mut vcx);
    machine.write("lookups", "");
    let service = machine.dir.path().join("service");
    let _listener =
        agent_interface_test_support::unix_http::bind_private(&service, "service.sock").unwrap();
    for _ in 0..3 {
        vcx.executor().advance_clock(Duration::from_secs(4));
        settle(&mut vcx);
    }
    let lookups = std::fs::read_to_string(machine.dir.path().join("lookups")).unwrap();
    assert_eq!(lookups.lines().count(), 1);
    assert!(shows("change-profile", &mut vcx));

    // A new subscriber to that same listener gets its own first lookup
    // and one retry. The original window must not retry again.
    let (_other, second, mut b) = cold_workspace(&machine, cx);
    settle(&mut b);
    let lookups = std::fs::read_to_string(machine.dir.path().join("lookups")).unwrap();
    assert_eq!(lookups.lines().count(), 3);
    close_browser(second, &mut b);
    close_browser(window, &mut vcx);
}

/// Core returns, stops again before the lookup that follows, and is back for
/// good before the next look at its socket, which sees a listener both times.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_service_back_again_between_two_looks_reconnects(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let (_library, window, mut vcx) = cold_workspace(&machine, cx);
    second_check(&mut vcx);
    let service = machine.dir.path().join("service");
    let (path, listener) =
        agent_interface_test_support::unix_http::bind_private(&service, "service.sock").unwrap();
    vcx.executor().advance_clock(Duration::from_secs(4));
    settle(&mut vcx);
    assert!(shows("change-profile", &mut vcx));
    let _back = agent_interface_test_support::unix_http::replace_socket(listener, &path).unwrap();
    let socket = machine.team.socket_path();
    std::fs::rename(socket.with_file_name("away.sock"), socket).unwrap();
    machine.lists(&[machine.team(Some(true))]);
    vcx.executor().advance_clock(Duration::from_secs(4));
    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().is_some()
    });
    close_browser(window, &mut vcx);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn a_folded_panel_moves_start_to_new_pane_and_keeps_its_search(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let (_library, window, mut vcx) = bound_workspace(&machine, cx);
    second_check(&mut vcx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .new_panes
            .values()
            .any(|(pane, _)| pane.read(cx).shows_service_line())
    });
    let start = vcx.debug_bounds("start-core").unwrap();
    window
        .update(&mut vcx, |browser, _, cx| {
            browser.agents_collapsed = true;
            cx.notify();
        })
        .unwrap();
    settle(&mut vcx);
    assert!(vcx.debug_bounds("start-core").unwrap().left() > start.right());

    // Tab in the finder still searches inside Documents. With no service
    // notice there, the panel shortcut must not operate a hidden action.
    vcx.simulate_keystrokes("down tab");
    settle(&mut vcx);
    assert!(!shows("start-core", &mut vcx));
    window
        .read_with(&vcx, |browser, _| assert!(browser.service_watch.is_none()))
        .unwrap();
    assert!(machine.sent().is_empty());
    vcx.simulate_keystrokes("escape");
    second_check(&mut vcx);
    vcx.simulate_keystrokes("g a r d e n");
    // Even with the keys in an adjacent terminal, the visible finder owns
    // the only Start. The shortcut must reach that same button.
    crate::desktop::scenarios::split_current_pane(
        window,
        &mut vcx,
        agent_interface_model::Direction::Right,
        false,
    );
    focus_panel(&mut vcx);
    vcx.simulate_keystrokes("tab");
    settle(&mut vcx);
    assert!(shows("start-core", &mut vcx));
    vcx.simulate_keystrokes("enter");
    settle(&mut vcx);
    assert_eq!(machine.actions(), ["start_service"]);
    window
        .read_with(&vcx, |browser, cx| {
            let (chooser, _) = browser.new_panes.values().next().unwrap();
            assert_eq!(chooser.read(cx).query_for_test(), "garden");
        })
        .unwrap();
    close_browser(window, &mut vcx);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn a_new_outage_after_an_external_start_gets_a_new_request(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let (_library, window, mut vcx) = bound_workspace(&machine, cx);
    second_check(&mut vcx);
    measure_notice(&mut vcx);
    click("start-core", &mut vcx);
    assert_eq!(machine.actions(), ["start_service"]);

    window
        .update(&mut vcx, |browser, _, cx| {
            assert_eq!(
                browser.service_notice(cx).unwrap().words(),
                "Agent Interface Core couldn't be started. Core says service_unavailable"
            );
        })
        .unwrap();

    // Another start wins just before Try again checks the socket.
    let service = machine.dir.path().join("service");
    let listener =
        agent_interface_test_support::unix_http::bind_private(&service, "service.sock").unwrap();
    measure_notice(&mut vcx);
    click("start-core", &mut vcx);
    assert!(!shows("start-core", &mut vcx));
    assert_eq!(machine.actions(), ["start_service"]);
    drop(listener);
    for _ in 0..2 {
        vcx.executor().advance_clock(Duration::from_secs(4));
        settle(&mut vcx);
    }
    measure_notice(&mut vcx);
    click("start-core", &mut vcx);
    let sent = machine.sent();
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0]["request_id"], sent[1]["request_id"]);
    close_browser(window, &mut vcx);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn a_return_while_hidden_ends_the_previous_retry(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let (_library, window, mut vcx) = cold_workspace(&machine, cx);
    second_check(&mut vcx);
    click("start-core", &mut vcx);
    vcx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    vcx.run_until_parked();
    let service = machine.dir.path().join("service");
    let listener =
        agent_interface_test_support::unix_http::bind_private(&service, "service.sock").unwrap();
    drop(listener);
    vcx.simulate_visibility_change(gpui::WindowVisibility::Visible);
    second_check(&mut vcx);
    click("start-core", &mut vcx);
    let sent = machine.sent();
    assert_eq!(sent.len(), 2);
    assert_ne!(sent[0]["request_id"], sent[1]["request_id"]);
    close_browser(window, &mut vcx);
}

#[cfg(debug_assertions)]
fn focus_panel(cx: &mut VisualTestContext) {
    use crate::desktop::shortcuts::{self, Command};

    let panel = shortcuts::current()
        .chord(Command::FocusPanel)
        .unwrap()
        .to_text();
    cx.simulate_keystrokes(&panel);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn focus_panel_before_the_offer_leaves_tab_with_the_finder(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let (_library, window, mut vcx) = bound_workspace(&machine, cx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.service_pane(cx).is_some()
    });
    focus_panel(&mut vcx);
    vcx.simulate_keystrokes("down");
    second_check(&mut vcx);
    assert!(shows("start-core", &mut vcx));
    vcx.simulate_keystrokes("tab");
    settle(&mut vcx);
    window
        .read_with(&vcx, |browser, cx| {
            let (finder, _) = browser.new_panes.values().next().unwrap();
            assert!(
                !finder.read(cx).shows_service_line(),
                "Tab should enter Documents"
            );
        })
        .unwrap();
    close_browser(window, &mut vcx);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn a_busy_start_keeps_enter_and_space_out_of_the_finder(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let (_library, window, mut vcx) = bound_workspace(&machine, cx);
    second_check(&mut vcx);
    focus_panel(&mut vcx);
    vcx.simulate_keystrokes("tab");
    // Dispatch the repeats and a second press before the worker can answer.
    vcx.update(|window, cx| {
        for (key, is_held) in [
            ("enter", false),
            ("enter", true),
            ("space", false),
            ("space", true),
        ] {
            let event = gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse(key).unwrap(),
                is_held,
                prefer_character_input: false,
            };
            window.dispatch_event(gpui::PlatformInput::KeyDown(event), cx);
        }
    });
    settle(&mut vcx);
    assert_eq!(machine.actions(), ["start_service"]);
    window
        .update(&mut vcx, |browser, _, cx| {
            assert!(browser.service_notice(cx).unwrap().selected.is_some());
            let (finder, _) = browser.new_panes.values().next().unwrap();
            assert_eq!(finder.read(cx).query_for_test(), "");
        })
        .unwrap();
    close_browser(window, &mut vcx);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn a_held_space_after_the_upgrade_answer_does_not_type_into_the_finder(cx: &mut TestAppContext) {
    hold_space_through_upgrade(cx, false);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn a_second_space_pressed_while_starting_stays_with_the_button(cx: &mut TestAppContext) {
    hold_space_through_upgrade(cx, true);
}

#[cfg(debug_assertions)]
fn hold_space_through_upgrade(cx: &mut TestAppContext, press_again: bool) {
    let machine = stopped_machine();
    let (_library, window, mut vcx) = bound_workspace(&machine, cx);
    second_check(&mut vcx);
    focus_panel(&mut vcx);
    vcx.simulate_keystrokes("tab");
    begin_upgrade(&machine);
    let space = gpui::Keystroke {
        key: "space".into(),
        key_char: Some(" ".into()),
        ..Default::default()
    };
    let down = |is_held| {
        gpui::PlatformInput::KeyDown(gpui::KeyDownEvent {
            keystroke: space.clone(),
            is_held,
            prefer_character_input: false,
        })
    };
    let up = || {
        gpui::PlatformInput::KeyUp(gpui::KeyUpEvent {
            keystroke: space.clone(),
        })
    };
    // Keep the two presses in one update so the second lands before the answer.
    vcx.update(|window, cx| {
        if press_again {
            window.dispatch_event(down(false), cx);
            window.dispatch_event(up(), cx);
        }
        window.dispatch_event(down(false), cx);
    });
    settle(&mut vcx);
    window
        .update(&mut vcx, |browser, _, cx| {
            assert_eq!(
                browser.service_notice(cx).unwrap().words(),
                "Agent Interface Core is being updated."
            );
        })
        .unwrap();
    // Only a fresh press after the answer should type.
    for (is_held, query) in [(true, ""), (false, " ")] {
        vcx.update(|window, cx| {
            if !is_held {
                window.dispatch_event(up(), cx);
            }
            window.dispatch_event(down(is_held), cx);
        });
        settle(&mut vcx);
        window
            .update(&mut vcx, |browser, window, cx| {
                let (finder, _) = browser.new_panes.values().next().unwrap();
                assert_eq!(finder.read(cx).query_for_test(), query);
                if is_held {
                    assert!(browser.navigation.as_ref().unwrap().is_focused(window));
                }
            })
            .unwrap();
    }
    close_browser(window, &mut vcx);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn escape_on_a_busy_start_leaves_the_finder_query_alone(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let (_library, window, mut vcx) = bound_workspace(&machine, cx);
    second_check(&mut vcx);
    vcx.simulate_keystrokes("g a r d e n");
    focus_panel(&mut vcx);
    vcx.simulate_keystrokes("tab");
    vcx.update(|window, cx| {
        for (key, is_held) in [("enter", false), ("escape", false), ("escape", true)] {
            let event = gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse(key).unwrap(),
                is_held,
                prefer_character_input: false,
            };
            window.dispatch_event(gpui::PlatformInput::KeyDown(event), cx);
        }
    });
    settle(&mut vcx);
    assert_eq!(machine.actions(), ["start_service"]);
    window
        .read_with(&vcx, |browser, cx| {
            let (finder, _) = browser.new_panes.values().next().unwrap();
            assert_eq!(finder.read(cx).query_for_test(), "garden");
        })
        .unwrap();
    close_browser(window, &mut vcx);
}

/// Both Enter presses reach the window before either worker can finish.
/// The unreadable answer belongs to both windows, as does its request ID.
#[cfg(debug_assertions)]
#[gpui::test]
fn two_windows_share_the_start_and_retry_the_unanswered_request(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    machine.write("start_service.answer", "");
    let (_one, first, mut a) = cold_workspace(&machine, cx);
    let (_two, second, mut b) = cold_workspace(&machine, cx);
    second_check(&mut a);
    settle(&mut b);
    assert!(shows("start-core", &mut a) && shows("start-core", &mut b));
    cx.update(|cx| {
        for window in [first, second] {
            cx.update_window(window.into(), |_, window, cx| {
                let enter = gpui::KeyDownEvent {
                    keystroke: gpui::Keystroke::parse("enter").unwrap(),
                    is_held: false,
                    prefer_character_input: false,
                };
                window.dispatch_event(gpui::PlatformInput::KeyDown(enter), cx);
            })
            .unwrap();
        }
    });
    settle(&mut b);
    assert_eq!(machine.actions(), ["start_service"]);
    close_browser(first, &mut a);
    let socket = machine.team.socket_path();
    std::fs::rename(socket.with_file_name("away.sock"), socket).unwrap();
    machine.starts(&[machine.team(Some(true))]);
    click("start-core", &mut b);
    wait_until(&mut b, second, |browser, _| {
        browser.active_agents().is_some()
    });
    let requests = machine.sent();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0], requests[1]);
    close_browser(second, &mut b);
}

/// A window with its library read, on `machine`, past first run.
fn past_first_run(
    machine: &Machine,
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, WindowHandle<Browser>, VisualTestContext) {
    let probe = machine.probe();
    let client = probe.client();
    *probe::FOUND.lock().unwrap() = Some(probe);
    let library = tempfile::tempdir().unwrap();
    let source = Ok(library.path().join("tmux"));
    let directory = Some(library.path().to_owned());
    let (window, mut vcx) = open_browser(directory, source, client, cx);
    // Else the opening scene plays over setup and takes the first click.
    // Opening the window has put the defaults back.
    let done = Settings {
        intro_seen: true,
        setup_done: true,
        setup_core: true,
        ..Settings::default()
    };
    done.apply();
    wait_until(&mut vcx, window, |browser, _| {
        !browser.loading && browser.layout.is_some()
    });
    (library, window, vcx)
}

/// Set up Agent Interface Core in New workspace, with `name` typed.
fn from_new_workspace(name: &str, window: WindowHandle<Browser>, cx: &mut VisualTestContext) {
    window
        .update(cx, |browser, window, cx| {
            browser.begin_workspace(window, cx)
        })
        .unwrap();
    wait_until(cx, window, |browser, _| browser.profile_picker.is_some());
    settle(cx);
    cx.simulate_input(name);
    click("profiles-set-up-core", cx);
}

/// The same in Settings.
fn from_settings(window: WindowHandle<Browser>, cx: &mut VisualTestContext) {
    window
        .update(cx, |browser, window, cx| {
            browser.start_core_recovery(window, cx)
        })
        .unwrap();
}

fn setup(window: WindowHandle<Browser>, cx: &mut VisualTestContext) -> Entity<Onboarding> {
    let view = window.read_with(cx, |browser, _| {
        let setup = browser.onboarding.as_ref();
        setup.map(|(view, _)| view.clone())
    });
    view.unwrap().expect("setup is open")
}

/// Setup shows a screen of its own, or goes.
fn decided(window: WindowHandle<Browser>, cx: &mut VisualTestContext) {
    wait_until(cx, window, |browser, cx| {
        browser.onboarding.as_ref().is_none_or(|(view, _)| {
            let view = view.read(cx);
            view.next().is_some() || view.reveal().is_some()
        })
    });
}

/// Why agents can't start, where that is the screen.
fn failure(view: &Entity<Onboarding>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, _| match view.needs_screen() {
        Some(NeedsScreen::ServiceFailed { reason, .. }) => Some(reason),
        _ => None,
    })
}

fn not_ready() -> Value {
    json!({
        "state": "failed", "profile_id": "0a1b2c3d4e5f", "display_name": "Work", "home": true,
        "reason": "It is still starting.",
    })
}

/// A profile there is, also one not served yet: nothing is asked or made, and New
/// workspace is there again with its name.
#[gpui::test]
fn setup_from_new_workspace_starts_core_and_goes_back_to_it(cx: &mut TestAppContext) {
    for served in [true, false] {
        let machine = Machine::fresh();
        let entry = if served {
            machine.team(Some(true))
        } else {
            not_ready()
        };
        machine.starts(&[entry]);
        let (library, window, mut vcx) = past_first_run(&machine, cx);
        let cx = &mut vcx;
        from_new_workspace("Garden", window, cx);
        decided(window, cx);
        assert_eq!(machine.actions(), ["start_service"], "served: {served}");
        first_run_ends(window, cx);
        wait_until(cx, window, |browser, _| browser.profile_picker.is_some());
        settle(cx);
        assert!(!shows("profiles-set-up-core", cx));
        assert_eq!(reload_layout(library.path()).workspaces.len(), 1);
        if served {
            // The name is as it was typed, and the keys are with it.
            cx.simulate_keystrokes("enter");
            wait_until(cx, window, |browser, _| {
                let spaces = &browser.layout.as_ref().unwrap().model().workspaces;
                !browser.saving && spaces.len() == 2
            });
            let saved = reload_layout(library.path());
            let made = saved.workspaces.iter().find(|space| space.name == "Garden");
            let profile = made.and_then(|space| space.profile_id.as_deref());
            assert_eq!(profile, Some("profile-team"));
        }
        close_browser(window, cx);
    }
}

/// The popover that chooses a workspace's profile comes back for that workspace.
#[gpui::test]
fn setup_from_choose_profile_goes_back_to_that_workspace(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.starts(&[machine.team(Some(true))]);
    let (library, window, mut vcx) = past_first_run(&machine, cx);
    let cx = &mut vcx;
    window
        .update(cx, |browser, _, cx| {
            let origin = browser.selected_navigation_origin();
            browser.request_profile_change(origin.as_ref(), cx)
        })
        .unwrap();
    wait_until(cx, window, |browser, _| browser.profile_picker.is_some());
    settle(cx);
    click("profiles-set-up-core", cx);
    decided(window, cx);
    assert_eq!(machine.actions(), ["start_service"]);
    first_run_ends(window, cx);
    wait_until(cx, window, |browser, _| browser.profile_picker.is_some());
    settle(cx);
    cx.simulate_keystrokes("enter");
    wait_until(cx, window, |browser, _| {
        let spaces = &browser.layout.as_ref().unwrap().model().workspaces;
        !browser.saving && spaces[0].profile_id.is_some()
    });
    let saved = reload_layout(library.path());
    let [only] = saved.workspaces.as_slice() else {
        panic!("another workspace was made");
    };
    assert_eq!(only.profile_id.as_deref(), Some("profile-team"));
    close_browser(window, cx);
}

/// Also a profile this computer only joined is listed in Settings, not opened.
#[gpui::test]
fn setup_from_settings_starts_core_and_goes_back_to_settings(cx: &mut TestAppContext) {
    for home in [true, false] {
        let machine = Machine::fresh();
        machine.starts(&[machine.team(Some(home))]);
        let (library, window, mut vcx) = past_first_run(&machine, cx);
        let cx = &mut vcx;
        from_settings(window, cx);
        decided(window, cx);
        assert_eq!(machine.actions(), ["start_service"], "home: {home}");
        first_run_ends(window, cx);
        wait_until(cx, window, |browser, _| browser.settings.is_some());
        settle(cx);
        assert!(!shows("first-new", cx));
        let saved = reload_layout(library.path());
        assert_eq!(saved.workspaces.len(), 1);
        assert_eq!(saved.workspaces[0].profile_id, None);
        close_browser(window, cx);
    }
}

#[gpui::test]
fn setup_of_a_core_without_a_profile_starts_it_and_then_asks(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.starts(&[]);
    let (_library, window, mut vcx) = past_first_run(&machine, cx);
    let cx = &mut vcx;
    from_settings(window, cx);
    decided(window, cx);
    settle(cx);
    assert_asked(cx);
    assert_eq!(machine.actions(), ["start_service"]);
    // It runs now, so the answer starts nothing again.
    click("first-new", cx);
    let state = setup(window, cx).read_with(cx, |view, _| {
        let (way, flow) = (view.way.is_some(), view.flow.is_some());
        format!("{:?}, way: {way}, flow: {flow}", view.stage)
    });
    assert!(shows("profile-flow-continue", cx), "{state}");
    assert!(shows("first-back", cx), "{state}");
    assert_eq!(machine.actions(), ["start_service"]);
    close_browser(window, cx);
}

/// Neither Core's refusal nor a list that still can't be read leads on to the
/// question. Try again starts again.
#[gpui::test]
fn setup_of_a_core_that_does_not_start_says_so_and_tries_again(cx: &mut TestAppContext) {
    for (answer, exit, said) in [
        (
            ("action_required", "service_unavailable", "same_request"),
            3,
            "Core says service_unavailable",
        ),
        (
            ("completed", "service_running", "none"),
            0,
            "stopped answering",
        ),
    ] {
        let machine = Machine::fresh();
        machine.answers("start_service", exit, answer, &json!({}));
        let (_library, window, mut vcx) = past_first_run(&machine, cx);
        let cx = &mut vcx;
        from_settings(window, cx);
        decided(window, cx);
        settle(cx);
        let view = setup(window, cx);
        let reason = failure(&view, cx).expect("it says why");
        assert!(reason.contains(said), "{reason}");
        assert_eq!(machine.actions(), ["start_service"]);

        machine.starts(&[machine.team(Some(true))]);
        view.update(cx, |view, cx| {
            view.apply_choice(NeedsChoice::RetryService, cx)
        });
        first_run_ends(window, cx);
        assert_eq!(machine.actions(), ["start_service"; 2]);
        close_browser(window, cx);
    }
}

/// First run and the setup after an upgrade start nothing by themselves: Set up a
/// new profile does, and goes on with a profile that is there.
#[gpui::test]
fn a_new_profile_starts_core_first_and_keeps_the_profile_there_is(cx: &mut TestAppContext) {
    for listed in ["none", "own", "joined"] {
        let machine = Machine::fresh();
        let profiles = match listed {
            "none" => vec![],
            own => vec![machine.team(Some(own == "own"))],
        };
        machine.starts(&profiles);
        let (view, bound, cx) = alone(&machine, None, cx);
        assert_asked(cx);
        assert!(machine.sent().is_empty(), "started by itself: {listed}");

        click("first-new", cx);
        assert_eq!(machine.actions(), ["start_service"], "{listed}");
        // The name is for a new one: Core would drop it.
        assert_eq!(shows("profile-flow-continue", cx), listed == "none");
        assert_eq!(!bound.borrow().is_empty(), listed != "none");
        assert_eq!(guide(&view, cx).is_some(), listed == "own");
        // The question is for a computer without a profile.
        assert_eq!(shows("first-back", cx), listed == "none");
    }
}

#[gpui::test]
fn a_new_profile_waits_for_a_core_that_does_not_start(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let refused = ("action_required", "service_unavailable", "same_request");
    machine.answers("start_service", 3, refused, &json!({}));
    let (view, _bound, cx) = alone(&machine, None, cx);
    click("first-new", cx);
    let reason = failure(&view, cx).expect("it says why");
    assert!(reason.contains("Core says service_unavailable"), "{reason}");
    let not_started = "Agent Interface couldn\u{2019}t start the service that runs your agents. Your terminals still work.";
    assert_eq!(line(&view, cx).as_deref(), Some(not_started));
    assert!(!shows("profile-flow-continue", cx));

    // The answer stands: once Core runs, the name is next.
    machine.starts(&[]);
    try_again(&view, &machine, cx);
    assert!(shows("profile-flow-continue", cx));
    assert_eq!(machine.actions(), ["start_service"; 2]);
}
