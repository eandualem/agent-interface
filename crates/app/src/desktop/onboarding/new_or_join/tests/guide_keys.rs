//! The first profile's guide, through the keyboard in the workspace window.

use super::{
    keys::{held, press, tabs},
    *,
};

/// A profile setup can start its first agent in, with one tool it knows.
fn open(
    installed: bool,
    check: Value,
    cx: &mut TestAppContext,
) -> (
    Machine,
    tempfile::TempDir,
    WindowHandle<Browser>,
    VisualTestContext,
) {
    let machine = Machine::fresh();
    let mut profile = machine.team(Some(true));
    profile["profile_id"] = json!(WORK);
    profile["capabilities"] = json!(["setup_agent_mode_v1"]);
    machine
        .team
        .route("GET", "/api/profile", FakeReply::ok(&profile));
    machine.lists(&[profile]);
    let tools = json!({"schema_version": 1, "items": [{
        "id": "codex", "display_name": "Codex", "available": installed,
        "setup_supported": true, "models": [], "efforts": [], "authentication": "unknown"
    }]});
    machine.write("runtimes.json", &tools.to_string());
    machine.write("sandbox.json", &check.to_string());
    let (library, window, mut cx) = first_run_on(&machine, cx);
    window
        .update(&mut cx, |browser, _, cx| {
            let (view, _) = browser.onboarding.as_ref().unwrap();
            let flow = view.read(cx).flow.as_ref().unwrap().0.clone();
            flow.update(cx, |flow, cx| flow.stub_tool_installer(cx));
        })
        .unwrap();
    (machine, library, window, cx)
}

#[gpui::test]
fn a_tool_is_installed_from_the_guide_with_keys_only(cx: &mut TestAppContext) {
    let (machine, _library, window, mut cx) = open(false, sandbox::ready(), cx);
    assert!(shows("recheck-tools", &mut cx));
    // From the name to Install. Only a fresh press asks the stub to run.
    press("tab", &mut cx);
    held("enter", &mut cx);
    assert!(!shows("setup-choice-problem", &mut cx));
    press("enter", &mut cx);
    assert!(
        shows("setup-choice-problem", &mut cx),
        "the installer reports its failure"
    );
    assert!(machine.sent().is_empty());
    close_browser(window, &mut cx);
}

#[gpui::test]
fn a_guide_without_a_tool_is_skipped_with_keys_only(cx: &mut TestAppContext) {
    let (machine, _library, window, mut cx) = open(false, sandbox::ready(), cx);
    cx.simulate_resize(gpui::size(px(640.), px(420.)));
    settle(&mut cx);
    assert!(shows("recheck-tools", &mut cx));
    // Back over the two size buttons to Skip for now.
    for _ in 0..3 {
        press("shift-tab", &mut cx);
    }
    let skip = cx.debug_bounds("setup-choice-back").unwrap();
    assert!(
        skip.top() >= px(0.) && skip.bottom() <= px(420.),
        "{skip:?}"
    );
    press("space", &mut cx);
    first_run_ends(window, &mut cx);
    assert!(machine.sent().is_empty());
    close_browser(window, &mut cx);
}

#[gpui::test]
fn the_guide_needs_a_separate_press_to_start_without_a_sandbox(cx: &mut TestAppContext) {
    let (machine, _library, window, mut cx) = open(true, sandbox::lacks(), cx);
    assert!(shows("without-sandbox", &mut cx));
    // Past the tool, More options and the main button to Copy.
    tabs(4, &mut cx);
    press("space", &mut cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("one"));
    press("tab", &mut cx);
    press("enter", &mut cx);
    held("enter", &mut cx);
    assert!(machine.sent().is_empty());
    // Back over Copy to Start.
    press("shift-tab", &mut cx);
    press("shift-tab", &mut cx);
    press("enter", &mut cx);
    assert_eq!(machine.actions(), ["first_agent"]);
    assert_eq!(machine.sent()[0]["agent"]["mode"], "unsandboxed");
    close_browser(window, &mut cx);
}

/// Enter opens the choices, writes a line in the instructions and presses Start
/// only once the person has reached it.
#[gpui::test]
fn the_first_agents_options_are_chosen_with_keys_only(cx: &mut TestAppContext) {
    let (machine, _library, window, mut cx) = open(true, sandbox::ready(), cx);
    tabs(2, &mut cx); // Codex, More options
    press("enter", &mut cx);
    tabs(3, &mut cx); // Change…, Coordinating agent, My own
    press("space", &mut cx);
    press("tab", &mut cx);
    cx.simulate_input("One");
    press("enter", &mut cx);
    cx.simulate_input("Two");
    tabs(2, &mut cx); // Tool's default, Greeting
    press("space", &mut cx);
    press("tab", &mut cx);
    press("enter", &mut cx); // Orchestrator off
    assert!(machine.sent().is_empty());
    press("tab", &mut cx);
    press("enter", &mut cx);
    assert_eq!(machine.actions(), ["first_agent"]);
    let sent = machine.sent();
    assert_eq!(sent[0]["agent"]["brief"]["text"], "One\nTwo");
    assert_eq!(sent[0]["start_greeting"], false);
    assert!(sent[0]["agent"].get("orchestrator").is_none());
    close_browser(window, &mut cx);
}
