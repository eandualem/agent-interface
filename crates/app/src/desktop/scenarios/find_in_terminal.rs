//! Text looked for in an agent's output, far above its screen.

use std::fmt::Write;

use gpui::{ClipboardItem, Modifiers, TestAppContext, VisualTestContext, WindowHandle};

use super::core_terminals::typed;
use super::moved_agents::{open_worker, place_worker};
use super::{
    close_browser, copy_chord, focus_terminal_pane, open_bound_browser, route_default_core,
    terminal_screen_text, type_terminal_text, wait_for_terminal_text, wait_until,
};
use crate::{
    desktop::{Browser, shortcuts, tests::FakeCore},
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
        browser.terminals[pane].read(cx).found() == Some(Found { shown, places: 3 })
    });
    wait_for_terminal_text(window, vcx, pane, row);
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

    let chord = shortcuts::current()
        .chord(shortcuts::Command::Find)
        .unwrap()
        .to_text();
    vcx.simulate_keystrokes(&chord);
    vcx.run_until_parked();
    vcx.refresh().unwrap();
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
    close_browser(window, &mut vcx);
}
