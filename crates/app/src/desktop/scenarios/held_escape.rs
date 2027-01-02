//! Escape held on from what it closed, over a terminal. An agent takes Escape as
//! the order to stop.

use gpui::{
    Context, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext,
    VisualTestContext, Window, WindowHandle, point,
};

use super::core_terminals::typed;
use super::moved_agents::{open_worker, place_worker};
use super::{
    close_browser, focus_terminal_pane, open_bound_browser, route_default_core, type_terminal_text,
    wait_for_terminal_text, wait_until,
};
use crate::desktop::{Browser, held, quick::Quick, settings_profiles::Origin, tests::FakeCore};

/// What an agent gets of an Escape held on after `press`, and of an x after it. Its
/// terminal has had an Escape of its own before.
fn gets(
    label: &str,
    press: impl FnOnce(WindowHandle<Browser>, &mut VisualTestContext, &str),
    cx: &mut TestAppContext,
) -> String {
    let core = FakeCore::start(label);
    route_default_core(&core);
    place_worker(&core, "other-machine", "busy");
    let received = core.enable_remote_terminal("worker", "type", 80, 20, b"READY".to_vec());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "READY");
    focus_terminal_pane(window, &mut vcx, &pane);
    vcx.simulate_keystrokes("escape");
    wait_until(&mut vcx, window, |_, _| typed(&received) == ["\x1b"]);
    received.lock().unwrap().clear();

    press(window, &mut vcx, &pane);
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    window
        .update(&mut vcx, |browser, window, cx| {
            assert!(browser.settings.is_none() && browser.quick.open().is_none());
            assert!(!browser.menu_open());
            assert!(!browser.layout.as_ref().unwrap().model().focus_mode());
            let terminal = browser.terminals[&pane].read(cx);
            assert!(terminal.has_focus(window, cx), "it has the keys again");
        })
        .unwrap();
    held::repeat_escape(&mut vcx);
    type_terminal_text(&mut vcx, "x");
    wait_until(&mut vcx, window, |_, _| {
        typed(&received).concat().ends_with('x')
    });
    close_browser(window, &mut vcx);
    typed(&received).concat()
}

/// The same of one long Escape that closes what `open` has put over the terminal.
fn closes(
    label: &str,
    open: fn(&mut Browser, &mut Window, &mut Context<Browser>),
    cx: &mut TestAppContext,
) -> String {
    let open = |window: WindowHandle<Browser>, vcx: &mut VisualTestContext, _: &str| {
        window
            .update(vcx, |browser, window, cx| {
                open(browser, window, cx);
                cx.notify();
            })
            .unwrap();
        escape(vcx);
    };
    gets(label, open, cx)
}

fn escape(vcx: &mut VisualTestContext) {
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    vcx.simulate_keystrokes("escape");
}

#[gpui::test]
fn an_escape_held_on_from_a_quick_view_reaches_no_agent(cx: &mut TestAppContext) {
    let open = |browser: &mut Browser, window: &mut Window, cx: &mut Context<Browser>| {
        browser.open_quick(Quick::Usage, window, cx);
        assert!(browser.quick.open().is_some());
    };
    assert_eq!(closes("held-over-quick", open, cx), "x");
}

#[gpui::test]
fn an_escape_held_on_from_settings_reaches_no_agent(cx: &mut TestAppContext) {
    let open = |browser: &mut Browser, window: &mut Window, cx: &mut Context<Browser>| {
        browser.open_settings(Origin::capture(cx), window, cx);
    };
    assert_eq!(closes("held-over-settings", open, cx), "x");
}

/// The one menu that leaves a terminal its keys: that of the accounts in its header.
#[gpui::test]
fn an_escape_held_on_from_the_account_menu_reaches_no_agent(cx: &mut TestAppContext) {
    let close = |window: WindowHandle<Browser>, vcx: &mut VisualTestContext, pane: &str| {
        let browser = window.entity(vcx).unwrap();
        // With no account known, the menu goes once it is drawn. So all is drawn
        // before, and it opens and is closed in one go.
        vcx.update(|_, _| ());
        vcx.update(|window, cx| {
            browser.update(cx, |browser, _| {
                browser.account_menu = Some(pane.to_owned());
            });
            window.dispatch_keystroke(Keystroke::parse("escape").unwrap(), cx);
        });
    };
    assert_eq!(gets("held-over-menu", close, cx), "x");
}

#[gpui::test]
fn an_escape_held_on_from_an_expanded_pane_reaches_no_agent(cx: &mut TestAppContext) {
    let open = |browser: &mut Browser, _: &mut Window, _: &mut Context<Browser>| {
        let layout = browser.layout.as_mut().unwrap();
        layout.model_mut().set_focus_mode(true);
    };
    assert_eq!(closes("held-over-expanded", open, cx), "x");
}

#[gpui::test]
fn an_escape_held_on_from_a_selection_reaches_no_agent(cx: &mut TestAppContext) {
    let select = |window: WindowHandle<Browser>, vcx: &mut VisualTestContext, pane: &str| {
        let (bounds, cell) = window
            .read_with(vcx, |browser, cx| {
                let view = browser.terminals[pane].read(cx).terminal_view().unwrap();
                view.read(cx).grid_bounds_and_cell().expect("a drawn one")
            })
            .unwrap();
        let position = bounds.origin + point(cell.width * 1.5, cell.height * 0.5);
        for click_count in [1, 2] {
            vcx.simulate_event(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::none(),
                click_count,
                first_mouse: false,
            });
            vcx.simulate_event(MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::none(),
                click_count,
            });
        }
        escape(vcx);
    };
    assert_eq!(gets("held-over-selection", select, cx), "x");
}

/// Pressed there, as to close that window, and still down when this one is back.
#[gpui::test]
fn an_escape_held_on_from_another_window_reaches_no_agent(cx: &mut TestAppContext) {
    let leave = |window: WindowHandle<Browser>, vcx: &mut VisualTestContext, _: &str| {
        vcx.deactivate_window();
        window
            .update(vcx, |_, window, _| window.activate_window())
            .unwrap();
    };
    assert_eq!(gets("held-over-window", leave, cx), "x");
}

/// Its own Escape goes on for as long as it is held.
#[gpui::test]
fn an_escape_held_in_a_terminal_repeats_there(cx: &mut TestAppContext) {
    let got = gets("held-in-terminal", |_, vcx, _| escape(vcx), cx);
    // On Linux it is held on twice: as GPUI tells it, and as X11 does.
    let repeats = if cfg!(target_os = "linux") { 2 } else { 1 };
    assert_eq!(got, format!("{}x", "\x1b".repeat(1 + repeats)));
}

/// Settings opens over the chooser of Attach, and the Escape that closes it is held on.
#[gpui::test]
fn an_escape_held_on_from_settings_leaves_the_attach_chooser(cx: &mut TestAppContext) {
    let core = FakeCore::start("held-over-attach");
    route_default_core(&core);
    place_worker(&core, "other-machine", "busy");
    core.enable_remote_terminal("worker", "type", 80, 20, b"READY".to_vec());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "READY");
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_attach(&pane, window, cx);
            assert!(browser.chooser.is_some());
            browser.open_settings(Origin::capture(cx), window, cx);
        })
        .unwrap();
    escape(&mut vcx);
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    let chooses = |vcx: &VisualTestContext| {
        window
            .read_with(vcx, |browser, _| {
                assert!(browser.settings.is_none(), "Escape closes Settings");
                browser.chooser.is_some()
            })
            .unwrap()
    };
    held::repeat_escape(&mut vcx);
    assert!(chooses(&vcx), "the chooser stays");
    vcx.simulate_keystrokes("escape");
    assert!(!chooses(&vcx), "an Escape of its own closes it");
    close_browser(window, &mut vcx);
}
