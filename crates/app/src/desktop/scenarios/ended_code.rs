//! The keys once Pro's banner no longer asks for a one-time code: shortcuts
//! work, and the rest of the code goes nowhere.

use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use super::{
    TwoProfileBrowser, terminal_screen_text, type_terminal_command, type_terminal_text,
    wait_for_save, wait_for_sh_prompt_ready, wait_for_terminal_text,
};
use crate::desktop::{
    agent_status::AgentState,
    pro::{self, Session},
    profile_management::flow,
    tests::{BrowserHarness, FakeCore, FakeReply, write_test_script},
};

const AGENTS: &str = include_str!("../../../../roster/src/profiles/access/fixtures/agents.json");

/// Share a Pro session in its last days, whose sign-in waits until `signed-in`
/// is in the folder returned.
fn ending_pro(cx: &mut VisualTestContext) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().display();
    let ending = r#"{"plan":"pro_trial","state":"expiring","expires_at":"2099-03-10T10:00:00Z","days_left":3,"limits":{},"lapsed":null}"#;
    let on = r#"{"plan":"pro_trial","state":"active","days_left":30,"limits":{},"founding_member":true}"#;
    let script = format!(
        r#"#!/bin/sh
case "$2 $3" in
    'status --json') if [ -e '{root}/signed-in' ]; then echo '{on}'; else echo '{ending}'; fi ;;
    'login start') echo '{{"login_id":"l1","authorize_url":"https://example.com/in"}}' ;;
    'login status')
        if [ -e '{root}/signed-in' ]; then
            echo '{{"login_id":"l1","state":"completed","status":{on},"error":null}}'
        else
            echo '{{"login_id":"l1","state":"pending","status":null,"error":null}}'
        fi ;;
    'login cancel') echo '{{"cancelled":true}}' ;;
    *) exit 1 ;;
esac
"#
    );
    let client = crate::profiles::Client::for_test(
        write_test_script(dir.path(), "core", &script),
        dir.path().to_path_buf(),
        vec![("PATH".into(), "/usr/bin:/bin".into())],
    );
    cx.update(|_, cx| pro::use_session(client, cx));
    settle(cx);
    dir
}

fn settle(cx: &mut VisualTestContext) {
    cx.refresh().unwrap();
    cx.run_until_parked();
}

fn session(cx: &mut VisualTestContext) -> Entity<Session> {
    cx.update(|_, cx| pro::session(cx))
}

/// Sign in from the banner and type the start of the code in its field.
fn type_code(cx: &mut VisualTestContext) {
    let pro = session(cx);
    pro.update(cx, |s, cx| s.start(cx));
    settle(cx);
    pro.update(cx, |s, cx| s.paste(true, cx));
    settle(cx);
    let field = cx.debug_bounds("pro-banner-code").unwrap().center();
    cx.simulate_click(field, gpui::Modifiers::none());
    settle(cx);
    cx.simulate_input("12");
}

fn press_workspace(number: usize, cx: &mut VisualTestContext) {
    let keys = if cfg!(target_os = "macos") {
        "cmd-alt"
    } else {
        "ctrl-alt"
    };
    cx.simulate_keystrokes(&format!("{keys}-{number}"));
    settle(cx);
}

/// `end` takes the field away; then the rest of the code reaches no finder,
/// and a shortcut chooses a workspace without a click before it.
fn shortcuts_work_after(
    label: &str,
    end: impl FnOnce(&tempfile::TempDir, &mut VisualTestContext),
    cx: &mut TestAppContext,
) {
    let (harness, mut vcx) = BrowserHarness::start(Some(label), true, Default::default(), cx);
    let cx = &mut vcx;
    harness
        .window
        .update(cx, |browser, window, cx| {
            window.activate_window();
            let model = browser.layout.as_mut().unwrap().model_mut();
            let first = model.selected.clone();
            model.add_workspace("Second".into());
            model.selected = first;
            browser.save(cx);
        })
        .unwrap();
    harness.wait_for_save(cx);
    let pro = ending_pro(cx);
    type_code(cx);
    end(&pro, cx);
    settle(cx);
    assert!(cx.debug_bounds("pro-banner-code").is_none());

    let shown = |cx: &mut VisualTestContext| {
        harness
            .window
            .read_with(cx, |browser, cx| {
                let model = browser.layout.as_ref().unwrap().model();
                let pane = model.pane().map(|pane| pane.id.clone());
                let typed = pane
                    .and_then(|pane| browser.new_panes.get(&pane))
                    .map(|(finder, _)| finder.read(cx).query_for_test().to_owned());
                (model.workspace().unwrap().name.clone(), typed)
            })
            .unwrap()
    };
    let (first, _) = shown(cx);
    cx.simulate_input("34");
    assert_eq!(shown(cx), (first.clone(), Some(String::new())));
    press_workspace(2, cx);
    assert_eq!(shown(cx).0, "Second");
    // Chosen on purpose, the finder has what is typed now.
    press_workspace(1, cx);
    cx.simulate_input("a");
    assert_eq!(shown(cx), (first, Some("a".into())));
    harness.close(&mut vcx);
}

#[gpui::test]
fn shortcuts_work_after_a_sign_in_in_the_banner_is_cancelled(cx: &mut TestAppContext) {
    shortcuts_work_after(
        "code-cancelled",
        |_, cx| session(cx).update(cx, |s, cx| s.cancel(cx)),
        cx,
    );
}

#[gpui::test]
fn shortcuts_work_after_the_banner_goes_back_to_waiting(cx: &mut TestAppContext) {
    shortcuts_work_after(
        "code-waiting",
        |_, cx| session(cx).update(cx, |s, cx| s.paste(false, cx)),
        cx,
    );
}

#[gpui::test]
fn shortcuts_work_after_the_banner_has_gone_with_its_field(cx: &mut TestAppContext) {
    shortcuts_work_after(
        "code-dismissed",
        |_, cx| session(cx).update(cx, |s, cx| s.dismiss(cx)),
        cx,
    );
}

#[gpui::test]
fn shortcuts_work_after_signing_in_from_the_banner(cx: &mut TestAppContext) {
    shortcuts_work_after(
        "code-signed-in",
        |pro, cx| {
            std::fs::write(pro.path().join("signed-in"), "").unwrap();
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
            session(cx).read_with(cx, |s, _| assert!(!s.signing_in()));
        },
        cx,
    );
}

/// Two workspaces on profiles of their own, and the pane of the first, which
/// shows its agent's terminal.
fn with_worker(labels: [&str; 2], cx: &mut TestAppContext) -> (TwoProfileBrowser, String) {
    let worker = |core: &FakeCore| {
        let mut agents: Value = serde_json::from_str(AGENTS).unwrap();
        let mut worker = agents["items"][0].clone();
        worker["name"] = json!("worker");
        worker["session"] = json!("worker");
        worker["state"] = json!("busy");
        worker["machine"]["id"] = json!(core.connection().identity().installation_id);
        agents["items"] = json!([worker]);
        core.route("GET", "/api/agents", FakeReply::ok(agents));
    };
    let mut two = TwoProfileBrowser::start(labels[0], labels[1], worker, worker, cx);
    let window = two.window;
    super::wait_until(&mut two.vcx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.get("worker").state == AgentState::Working)
    });
    let pane = window
        .update(&mut two.vcx, |browser, window, cx| {
            let model = browser.layout.as_ref().unwrap().model();
            let pane = model.pane().unwrap().id.clone();
            assert!(browser.attach_into(&pane, "worker", None, window, cx));
            pane
        })
        .unwrap();
    wait_for_save(window, &mut two.vcx);
    wait_for_terminal_text(window, &mut two.vcx, &pane, "WORKER_A_READY");
    wait_for_sh_prompt_ready(window, &mut two.vcx, &pane);
    (two, pane)
}

/// Shortcuts to another workspace and back give the terminal the keys, and it
/// has had nothing of `code`.
fn terminal_has_keys_once_chosen(two: &mut TwoProfileBrowser, pane: &str, code: &str) {
    press_workspace(2, &mut two.vcx);
    press_workspace(1, &mut two.vcx);
    type_terminal_command(&mut two.vcx, "printf 'AFTER_%s\\n' CODE");
    wait_for_terminal_text(two.window, &mut two.vcx, pane, "AFTER_CODE");
    let screen = terminal_screen_text(two.window, &two.vcx, pane);
    assert!(!screen.contains(code), "{screen}");
}

/// A terminal that connects as the sign-in ends gets nothing of the code, and
/// has the keys once a shortcut chooses it.
#[gpui::test]
fn the_rest_of_a_code_never_reaches_a_terminal_that_connects(cx: &mut TestAppContext) {
    let (mut two, pane) = with_worker(["code-a", "code-b"], cx);
    let _pro = ending_pro(&mut two.vcx);
    type_code(&mut two.vcx);
    session(&mut two.vcx).update(&mut two.vcx, |s, cx| s.cancel(cx));
    settle(&mut two.vcx);
    two.window
        .update(&mut two.vcx, |browser, _, cx| {
            browser.terminal_to_focus = Some(pane.clone());
            browser.terminals[&pane].update(cx, |_, cx| {
                cx.emit(crate::desktop::terminal::Connected);
            });
        })
        .unwrap();
    settle(&mut two.vcx);
    type_terminal_text(&mut two.vcx, "98765");
    terminal_has_keys_once_chosen(&mut two, &pane, "98765");
    two.close();
}

fn code_typed(browser: &crate::desktop::Browser, cx: &gpui::App) -> String {
    let code = browser.pro_code.as_ref().unwrap();
    code.read(cx).value().to_owned()
}

/// Setup goes to its agent by itself once that is up, here to a terminal that
/// is shown already.
#[gpui::test]
fn an_agent_that_is_up_takes_no_keys_from_a_code(cx: &mut TestAppContext) {
    let (mut two, pane) = with_worker(["code-agent-a", "code-agent-b"], cx);
    let _pro = ending_pro(&mut two.vcx);
    type_code(&mut two.vcx);
    let profile = two.core_a.profile_id().to_owned();
    two.window
        .update(&mut two.vcx, |browser, window, cx| {
            assert!(browser.open_setup_agent("worker", &profile, None, "A", false, window, cx));
        })
        .unwrap();
    settle(&mut two.vcx);
    two.vcx.simulate_input("98765");
    two.window
        .read_with(&two.vcx, |browser, cx| {
            assert_eq!(code_typed(browser, cx), "1298765")
        })
        .unwrap();
    terminal_has_keys_once_chosen(&mut two, &pane, "98765");
    two.close();
}

/// New profile closes by itself then, over a pane that has a finder.
#[gpui::test]
fn new_profile_that_closes_takes_no_keys_from_a_code(cx: &mut TestAppContext) {
    let (harness, mut vcx) = BrowserHarness::start(Some("code-flow"), true, Default::default(), cx);
    let cx = &mut vcx;
    let client = crate::profiles::Client::for_test(
        "/usr/bin/false".into(),
        harness.dir.path().to_owned(),
        Vec::new(),
    );
    let flow = harness
        .window
        .update(cx, |browser, window, cx| {
            window.activate_window();
            browser.profile_client = Some(Ok(client));
            browser.open_profile_flow(String::new(), window, cx);
            browser.profile_flow.as_ref().unwrap().0.clone()
        })
        .unwrap();
    settle(cx);
    let _pro = ending_pro(cx);
    type_code(cx);
    flow.update(cx, |_, cx| cx.emit(flow::Event::Close));
    settle(cx);
    let typed = |cx: &mut VisualTestContext| {
        harness
            .window
            .read_with(cx, |browser, cx| {
                assert!(browser.profile_flow.is_none());
                let finders = browser.new_panes.values();
                let finders = finders.map(|(finder, _)| finder.read(cx).query_for_test());
                (code_typed(browser, cx), finders.collect::<String>())
            })
            .unwrap()
    };
    cx.simulate_input("34");
    assert_eq!(typed(cx), ("1234".into(), String::new()));
    // The field goes too: the rest goes nowhere, until a pane is chosen.
    session(cx).update(cx, |s, cx| s.cancel(cx));
    settle(cx);
    cx.simulate_input("56");
    press_workspace(1, cx);
    cx.simulate_input("a");
    assert_eq!(typed(cx).1, "a");
    harness.close(&mut vcx);
}

/// What the empty pane's finder has once `press` came after a sign-in that was
/// cancelled, with `typed` typed after it.
fn found_after(
    label: &str,
    press: impl FnOnce(&BrowserHarness, &mut VisualTestContext),
    typed: &str,
    cx: &mut TestAppContext,
) -> String {
    let (harness, mut vcx) = BrowserHarness::start(Some(label), true, Default::default(), cx);
    let cx = &mut vcx;
    harness
        .window
        .update(cx, |_, window, _| window.activate_window())
        .unwrap();
    let _pro = ending_pro(cx);
    type_code(cx);
    session(cx).update(cx, |s, cx| s.cancel(cx));
    settle(cx);
    cx.simulate_input("34");
    press(&harness, cx);
    settle(cx);
    cx.simulate_input(typed);
    let found = harness.window.read_with(cx, |browser, cx| {
        let finders = browser.new_panes.values();
        let finders = finders.map(|(finder, _)| finder.read(cx).query_for_test());
        finders.collect::<String>()
    });
    harness.close(&mut vcx);
    found.unwrap()
}

/// An empty pane takes no keys itself: a press on it gives them to the panel,
/// which types into its finder.
#[gpui::test]
fn a_press_on_an_empty_pane_gives_its_finder_the_keys(cx: &mut TestAppContext) {
    let press = |harness: &BrowserHarness, cx: &mut VisualTestContext| {
        // Beside what the pane offers, in its corner.
        let corner = harness
            .window
            .read_with(cx, |browser, _| {
                let model = browser.layout.as_ref().unwrap().model();
                browser.pane_bounds.borrow()[&model.pane().unwrap().id].bottom_right()
            })
            .unwrap();
        let inside = corner - gpui::point(gpui::px(16.), gpui::px(16.));
        cx.simulate_click(inside, gpui::Modifiers::none());
    };
    assert_eq!(found_after("code-press", press, "a", cx), "a");
}

/// The panel's edge, which resizes it, chooses nothing: what is typed after a
/// press on it may still be the rest of the code.
#[gpui::test]
fn a_press_on_the_panels_edge_gives_the_rest_of_a_code_to_no_finder(cx: &mut TestAppContext) {
    let press = |harness: &BrowserHarness, cx: &mut VisualTestContext| {
        let edge = harness
            .window
            .update(cx, |browser, window, _| {
                let across = browser.sidebar_width(window) - gpui::px(1.);
                gpui::point(across, window.viewport_size().height / 2.)
            })
            .unwrap();
        let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_down(edge, left, none);
        let held = harness
            .window
            .read_with(cx, |browser, _| browser.sidebar_drag.is_some());
        assert!(held.unwrap(), "the press missed the edge");
        cx.simulate_mouse_up(edge, left, none);
    };
    assert_eq!(found_after("code-edge", press, "56", cx), "");
}
