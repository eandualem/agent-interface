//! Text looked for in an agent's output, far above its screen.

use std::fmt::Write;

use gpui::{
    ClipboardItem, Modifiers, MouseButton, TestAppContext, VisualTestContext, WindowHandle, px,
};

use super::core_terminals::{typed, wait_for_the_next_open};
use super::moved_agents::{open_worker, place_worker};
use super::reconnecting::{lose_the_session, worker_on_another_machine};
use super::{
    close_browser, copy_chord, focus_terminal_pane, open_bound_browser, route_default_core,
    terminal_screen_text, type_terminal_text, wait_for_terminal_text, wait_until,
};
use crate::{
    desktop::{
        Browser, held,
        settings_profiles::Origin,
        shortcuts,
        tests::{FakeCore, FakeReply},
    },
    view::find::Found,
};

/// Waits until the place `shown` of three is said and its row is in sight.
#[track_caller]
fn wait_for_place(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    pane: &str,
    shown: usize,
    row: &str,
) {
    wait_until(vcx, window, |browser, cx| {
        let found = browser.terminals[pane].read(cx).found();
        found.is_some_and(|found| (found.shown, found.places) == (shown, 3))
    });
    wait_for_terminal_text(window, vcx, pane, row);
}

fn open_the_bar(vcx: &mut VisualTestContext) {
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    let bindings = shortcuts::current();
    let chord = bindings.chord(shortcuts::Command::Find).unwrap().to_text();
    vcx.simulate_keystrokes(&chord);
    vcx.run_until_parked();
    vcx.refresh().unwrap();
}

#[gpui::test]
fn text_is_found_in_an_agents_history_without_a_key_for_the_agent(cx: &mut TestAppContext) {
    let core = FakeCore::start("find-in-terminal");
    route_default_core(&core);
    place_worker(&core, "other-machine", "busy");
    let mut output = String::new();
    for row in 0..3000 {
        let word = match row {
            5 => "needle",
            1500 => "Needle",
            2500 => "NEEDLE",
            _ => "hay",
        };
        write!(output, "{word} {row}\r\n").unwrap();
    }
    output.push_str("READY");
    let received = core.enable_remote_terminal("worker", "type", 80, 20, output.into_bytes());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "READY");
    focus_terminal_pane(window, &mut vcx, &pane);

    // What has taken the terminal's place has no output to look in.
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_attach(&pane, window, cx);
        })
        .unwrap();
    open_the_bar(&mut vcx);
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    assert!(vcx.debug_bounds("find-in-terminal").is_none());

    open_the_bar(&mut vcx);
    vcx.simulate_input("needle");
    wait_for_place(window, &mut vcx, &pane, 3, "NEEDLE 2500");
    vcx.simulate_keystrokes("enter");
    wait_for_place(window, &mut vcx, &pane, 2, "Needle 1500");
    vcx.simulate_keystrokes("up");
    wait_for_place(window, &mut vcx, &pane, 1, "needle 5");
    vcx.simulate_keystrokes("shift-enter");
    wait_for_place(window, &mut vcx, &pane, 2, "Needle 1500");

    // A press on the bar keeps the place that a step goes on from.
    let below = vcx.debug_bounds("find-below").expect("the button");
    vcx.simulate_click(below.center(), Modifiers::none());
    wait_for_place(window, &mut vcx, &pane, 3, "NEEDLE 2500");
    // A press anywhere on the bar takes the keys from the terminal.
    focus_terminal_pane(window, &mut vcx, &pane);
    let bar = vcx.debug_bounds("find-in-terminal").unwrap();
    let glass = bar.origin + gpui::point(px(24.), bar.size.height / 2.);
    vcx.simulate_click(glass, Modifiers::none());
    vcx.simulate_input("s");
    wait_until(&mut vcx, window, |browser, cx| {
        browser.terminals[&pane].read(cx).found() == Some(Found::default())
    });
    vcx.simulate_keystrokes("backspace");
    wait_for_place(window, &mut vcx, &pane, 3, "NEEDLE 2500");

    vcx.write_to_clipboard(ClipboardItem::new_string(String::new()));
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    assert!(vcx.debug_bounds("find-in-terminal").is_none());
    assert!(terminal_screen_text(window, &vcx, &pane).contains("NEEDLE 2500"));
    vcx.simulate_keystrokes(copy_chord());
    let copied = vcx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("NEEDLE"));
    assert!(typed(&received).is_empty(), "{:?}", typed(&received));

    type_terminal_text(&mut vcx, "x");
    wait_until(&mut vcx, window, |_, _| typed(&received) == ["x"]);
    wait_for_terminal_text(window, &mut vcx, &pane, "READY");

    // Another button chooses no pane, so the keys stay where they are.
    open_the_bar(&mut vcx);
    focus_terminal_pane(window, &mut vcx, &pane);
    vcx.simulate_mouse_down(glass, MouseButton::Right, Modifiers::none());
    vcx.simulate_mouse_up(glass, MouseButton::Right, Modifiers::none());
    type_terminal_text(&mut vcx, "y");
    wait_until(&mut vcx, window, |_, _| typed(&received) == ["x", "y"]);
    close_browser(window, &mut vcx);
}

#[gpui::test]
fn the_last_screen_is_searched_and_the_next_session_takes_no_keys(cx: &mut TestAppContext) {
    finds_in_the_last_screen("find-last-screen", false, cx);
}

#[gpui::test]
fn the_bar_has_the_keys_again_after_settings(cx: &mut TestAppContext) {
    finds_in_the_last_screen("find-over-settings", true, cx);
}

fn finds_in_the_last_screen(label: &str, over_settings: bool, cx: &mut TestAppContext) {
    let core = FakeCore::start(label);
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    focus_terminal_pane(window, &mut vcx, &pane);
    let away = FakeReply::refused(503, "machine_unreachable", "The machine is away.");
    let away = (away, "The machine is away.");
    lose_the_session(&core, window, &mut vcx, &pane, "connection_lost", away);

    // It stands in the topmost row, where the bar would cover it.
    let first = Found {
        places: 1,
        shown: 1,
        covered: true,
    };
    let finds = |vcx: &mut VisualTestContext, text: &str, found: Found| {
        vcx.simulate_input(text);
        wait_until(vcx, window, |browser, cx| {
            browser.terminals[&pane].read(cx).found() == Some(found)
        });
    };
    open_the_bar(&mut vcx);
    let above = vcx.debug_bounds("find-in-terminal").unwrap();
    finds(&mut vcx, "first_", first);
    let below = vcx.debug_bounds("find-in-terminal").unwrap();
    assert!(below.top() > above.bottom(), "{above:?}, {below:?}");
    vcx.simulate_keystrokes("escape");
    vcx.simulate_keystrokes(copy_chord());
    let copied = vcx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("FIRST_"));

    let received = core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    wait_for_the_next_open(window, &mut vcx, &pane);
    // As Resume leaves it.
    window
        .update(&mut vcx, |browser, _, _| {
            browser.terminal_to_focus = Some(pane.clone());
        })
        .unwrap();
    open_the_bar(&mut vcx);
    finds(&mut vcx, "first_", first);
    if over_settings {
        window
            .update(&mut vcx, |browser, window, cx| {
                browser.open_settings(Origin::capture(cx), window, cx);
            })
            .unwrap();
        vcx.run_until_parked();
    }
    core.repaint_remote_terminal(b"SECOND_SCREEN");
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    // What was found stood on the screen before.
    wait_until(&mut vcx, window, |browser, cx| {
        browser.terminals[&pane].read(cx).found().is_none()
    });
    if over_settings {
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        // Held on, it closes Settings alone.
        held::repeat_escape(&mut vcx);
    }
    finds(&mut vcx, "x", Found::default());
    assert!(typed(&received).is_empty(), "{:?}", typed(&received));
    close_browser(window, &mut vcx);
}

/// Each of its buttons, pressed at its very top, over an agent elsewhere, whose
/// access stands in a line above the terminal.
#[gpui::test]
fn the_bars_buttons_keep_the_place(cx: &mut TestAppContext) {
    let core = FakeCore::start("find-buttons");
    route_default_core(&core);
    place_worker(&core, "other-machine", "busy");
    let output = "\r\n".repeat(9) + "one needle\r\ntwo needle\r\nbig needle\r\nREADY";
    core.enable_remote_terminal("worker", "type", 80, 20, output.into_bytes());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "READY");
    focus_terminal_pane(window, &mut vcx, &pane);

    open_the_bar(&mut vcx);
    vcx.simulate_input("needle");
    wait_for_place(window, &mut vcx, &pane, 3, "READY");
    let press = |vcx: &mut VisualTestContext, button: &'static str| {
        let button = vcx.debug_bounds(button).unwrap();
        let top = button.top_center() + gpui::point(px(0.), px(1.));
        vcx.simulate_click(top, Modifiers::none());
    };
    press(&mut vcx, "find-above");
    wait_for_place(window, &mut vcx, &pane, 2, "READY");
    press(&mut vcx, "find-above");
    wait_for_place(window, &mut vcx, &pane, 1, "READY");
    press(&mut vcx, "find-close");
    vcx.simulate_keystrokes(copy_chord());
    let copied = vcx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("needle"));
    close_browser(window, &mut vcx);
}
