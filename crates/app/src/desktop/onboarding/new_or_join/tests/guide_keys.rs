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
    open_with(installed, check, |_, _| {}, cx)
}

pub(super) fn open_with(
    installed: bool,
    check: Value,
    configure: impl FnOnce(&Machine, &mut Value),
    cx: &mut TestAppContext,
) -> (
    Machine,
    tempfile::TempDir,
    WindowHandle<Browser>,
    VisualTestContext,
) {
    let machine = Machine::fresh();
    machine.lists(&[guide_profile(&machine, installed, check, configure)]);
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

pub(super) fn guide_profile(
    machine: &Machine,
    installed: bool,
    check: Value,
    configure: impl FnOnce(&Machine, &mut Value),
) -> Value {
    let mut profile = machine.team(Some(true));
    profile["profile_id"] = json!(WORK);
    profile["capabilities"] = json!(["setup_agent_mode_v1"]);
    profile["machine"]["id"] = json!("5f2c9e0d1b7a4e38");
    machine
        .team
        .route("GET", "/api/profile", FakeReply::ok(&profile));
    let mut tools = json!({"schema_version": 1, "items": [{
        "id": "codex", "display_name": "Codex", "available": installed,
        "setup_supported": true, "models": [], "efforts": [], "authentication": "unknown"
    }]});
    configure(machine, &mut tools);
    machine.write("runtimes.json", &tools.to_string());
    machine.write("sandbox.json", &check.to_string());
    profile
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

/// What the Copy drawn as `selector` leaves on the clipboard.
fn copies(selector: &'static str, cx: &mut VisualTestContext) -> Option<String> {
    assert!(shows(selector, cx), "nothing copies the reason");
    click(selector, cx);
    cx.read_from_clipboard().and_then(|item| item.text())
}

/// A person passes it on, or looks it up, and tries again as before.
#[gpui::test]
fn why_a_start_failed_is_copied_from_the_guide(cx: &mut TestAppContext) {
    let (machine, _library, window, mut cx) = open(true, sandbox::ready(), cx);
    let refused = ("failed", "agent_conflict", "new_request");
    machine.answers("first_agent", 1, refused, &json!({}));
    press("enter", &mut cx);
    assert!(shows("setup-choice-problem", &mut cx));
    let copied = copies("setup-choice-copy", &mut cx);
    let said = "Core says agent_conflict. Change what's needed, then start again.";
    assert_eq!(copied.as_deref(), Some(said));
    assert_eq!(machine.actions(), ["first_agent"], "a copy starts nothing");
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

fn home(machine: &Machine, _: &mut Value) {
    let local = json!({"id":"5f2c9e0d1b7a4e38","home":true,"name":"Home","state":"online"});
    machine.team.route(
        "GET",
        "/api/status/services",
        FakeReply::ok(json!({"machines":[local]})),
    );
}

#[gpui::test]
fn after_skip_and_closing_the_tab_the_keyboard_opens_the_guide_again(cx: &mut TestAppContext) {
    let (machine, library, window, mut cx) = open_with(false, sandbox::ready(), home, cx);
    let original = reload_layout(library.path()).workspaces[0].id.clone();
    // Back over the two size buttons to Skip for now.
    for _ in 0..3 {
        press("shift-tab", &mut cx);
    }
    press("space", &mut cx);
    first_run_ends(window, &mut cx);
    wait_for_save(window, &mut cx);
    assert_eq!(reload_layout(library.path()).workspaces[0].tabs.len(), 1);
    press(
        if cfg!(target_os = "macos") {
            "cmd-w"
        } else {
            "ctrl-shift-w"
        },
        &mut cx,
    );
    wait_for_save(window, &mut cx);
    wait_until(&mut cx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.none_registered())
    });
    settle(&mut cx);
    assert!(shows("start-orchestrator", &mut cx));
    press("up", &mut cx);
    held("enter", &mut cx);
    assert!(
        window
            .read_with(&cx, |browser, _| browser.profile_flow.is_none())
            .unwrap()
    );
    assert!(shows("start-orchestrator", &mut cx));
    press("enter", &mut cx);
    wait_until(&mut cx, window, |browser, _| browser.profile_flow.is_some());
    settle(&mut cx);
    assert!(shows("recheck-tools", &mut cx));
    window
        .update(&mut cx, |browser, window, cx| {
            let (guide, _) = browser.profile_flow.as_ref().unwrap();
            assert!(guide.read(cx).has_keys(window, cx));
        })
        .unwrap();
    let saved = reload_layout(library.path());
    let [only] = saved.workspaces.as_slice() else {
        panic!("another workspace was made")
    };
    assert_eq!(only.id, original);
    assert_eq!(only.profile_id.as_deref(), Some(WORK));
    assert!(only.tabs.is_empty() && machine.sent().is_empty());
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

#[gpui::test]
fn a_click_beside_the_guide_leaves_arrows_and_enter_with_it(cx: &mut TestAppContext) {
    let second = |_: &Machine, tools: &mut Value| {
        tools["items"].as_array_mut().unwrap().push(json!({
            "id": "claude", "display_name": "Claude Code", "available": true,
            "setup_supported": true, "models": [], "efforts": [], "authentication": "unknown"
        }));
    };
    let (machine, _library, window, mut cx) = open_with(true, sandbox::ready(), second, cx);
    cx.simulate_keystrokes(select_all_chord());
    cx.simulate_input("example");
    settle(&mut cx);
    let button = cx.debug_bounds("setup-choice-submit").unwrap();
    cx.simulate_click(gpui::point(px(8.), button.center().y), Modifiers::default());
    settle(&mut cx);
    press("down", &mut cx);
    press("enter", &mut cx);
    assert_eq!(machine.actions(), ["first_agent"]);
    let sent = machine.sent();
    assert_eq!(sent[0]["agent"]["runtime"], "claude");
    assert_eq!(sent[0]["agent"]["name"], "example");
    close_browser(window, &mut cx);
}

#[gpui::test]
fn escape_after_tab_still_cancels_a_sign_in_in_the_guide(cx: &mut TestAppContext) {
    cancel_sign_in_after_tabs(1, cx);
}

#[gpui::test]
fn escape_from_interface_size_still_cancels_a_sign_in_in_the_guide(cx: &mut TestAppContext) {
    // The only action on this waiting page is Cancel. Next is Interface size.
    cancel_sign_in_after_tabs(2, cx);
}

fn cancel_sign_in_after_tabs(count: usize, cx: &mut TestAppContext) {
    let sign_in = |machine: &Machine, _: &mut Value| sign_in::waiting(machine, "none");
    let (machine, _library, window, mut cx) = open_with(true, sandbox::ready(), sign_in, cx);
    press("enter", &mut cx);
    assert!(shows("sign-in-cancel-running", &mut cx));
    tabs(count, &mut cx);
    held("escape", &mut cx);
    assert!(shows("sign-in-cancel-running", &mut cx));
    press("escape", &mut cx);
    assert!(shows("setup-choice-submit", &mut cx));
    assert!(
        machine
            .team
            .requests()
            .iter()
            .any(|r| r.method == "DELETE" && r.path.contains("/sign-ins/s1?"))
    );
    assert!(machine.sent().is_empty());
    close_browser(window, &mut cx);
}

/// Codex is ready to start. Enter belongs to the card for Claude Code
/// through the install and its failure, even as the card changes.
fn install_second(press_while_running: bool, cx: &mut TestAppContext) {
    let second = |_: &Machine, tools: &mut Value| {
        tools["items"].as_array_mut().unwrap().push(json!({
            "id": "claude", "display_name": "Claude Code", "available": false,
            "setup_supported": true, "models": [], "efforts": [], "authentication": "unknown"
        }));
    };
    let (machine, _library, window, mut cx) = open_with(true, sandbox::ready(), second, cx);
    let installs = window
        .update(&mut cx, |browser, _, cx| {
            let (view, _) = browser.onboarding.as_ref().unwrap();
            let flow = view.read(cx).flow.as_ref().unwrap().0.clone();
            flow.update(cx, |flow, cx| flow.hold_tool_installs(cx))
        })
        .unwrap();
    tabs(2, &mut cx);
    press("enter", &mut cx);
    let (tool, finish) = installs.try_recv().expect("Install on the second tool");
    assert_eq!(tool, "claude");
    window
        .update(&mut cx, |_, window, _| window.refresh())
        .unwrap();
    settle(&mut cx);
    if press_while_running {
        press("enter", &mut cx);
        assert!(installs.try_recv().is_err(), "already installing");
        assert!(machine.actions().is_empty(), "started during installation");
    }
    finish.send(()).unwrap();
    settle(&mut cx);
    assert!(shows("setup-choice-problem", &mut cx));
    press("enter", &mut cx);
    assert!(machine.actions().is_empty(), "started instead of retrying");
    let (tool, finish) = installs.try_recv().expect("Try again on the second tool");
    assert_eq!(tool, "claude");
    finish.send(()).unwrap();
    settle(&mut cx);
    assert!(installs.try_recv().is_err());
    assert!(machine.sent().is_empty());
    close_browser(window, &mut cx);
}

#[gpui::test]
fn enter_during_install_does_not_start_another_tool(cx: &mut TestAppContext) {
    install_second(true, cx);
}

#[gpui::test]
fn enter_after_install_failure_retries_the_same_tool(cx: &mut TestAppContext) {
    install_second(false, cx);
}

#[gpui::test]
fn the_guide_can_decline_a_service_restart_by_key(cx: &mut TestAppContext) {
    let (machine, _library, window, mut cx) = open_with(
        true,
        sandbox::ready(),
        |machine, _| sandbox::cannot_confine(machine),
        cx,
    );
    assert!(shows("sandbox-restart", &mut cx));
    machine.team.route(
        "GET",
        "/api/agents",
        FakeReply::ok(json!({
            "items": [{"name": "worker", "state": "busy", "online": true}]
        })),
    );
    press("enter", &mut cx);
    assert!(shows("sandbox-restart-not-now", &mut cx));
    // Past the tool, More options and Restart to Not now.
    tabs(4, &mut cx);
    held("enter", &mut cx);
    assert!(shows("sandbox-restart-not-now", &mut cx));
    press("space", &mut cx);
    assert!(!shows("sandbox-restart-ask", &mut cx));
    assert!(shows("sandbox-restart", &mut cx));
    assert!(!machine.dir.path().join("restarts").exists());
    assert!(machine.sent().is_empty());
    close_browser(window, &mut cx);
}

#[gpui::test]
fn the_guide_can_check_a_manual_service_restart_by_key(cx: &mut TestAppContext) {
    let (machine, _library, window, mut cx) = open_with(
        true,
        sandbox::ready(),
        |machine, _| sandbox::cannot_confine(machine),
        cx,
    );
    assert!(shows("sandbox-restart", &mut cx));
    press("enter", &mut cx);
    assert!(shows("sandbox-restarted", &mut cx));
    let before = sandbox::asked(&machine);
    // The second Copy is for a service started by hand.
    tabs(5, &mut cx);
    press("space", &mut cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    let core = machine.core.display();
    assert!(copied == Some(format!("{core} down && {core} up --detach")));

    machine.team.unroute("GET", "/health");
    press("tab", &mut cx);
    held("enter", &mut cx);
    assert!(shows("sandbox-restarted", &mut cx));
    assert_eq!(sandbox::asked(&machine), before);
    press("enter", &mut cx);
    held("enter", &mut cx);
    assert!(!shows("sandbox-restart", &mut cx));
    assert_eq!(sandbox::asked(&machine), before + 1);
    let restarts = machine.dir.path().join("restarts");
    assert_eq!(std::fs::read_to_string(restarts).unwrap(), "asked\n");
    assert!(machine.sent().is_empty());
    // A separate press starts the agent.
    press("enter", &mut cx);
    assert_eq!(machine.actions(), ["first_agent"]);
    close_browser(window, &mut cx);
}

fn ready_agent(machine: &Machine, name: &str) {
    machine.answers(
        "first_agent",
        0,
        ("completed", "agent_ready", "none"),
        &json!({"agent_name":name, "ready":"ready",
            "launch_id":"019a8f3f2c4d7e5f9a0b1c2d3e4f5a6b", "evidence":"starting"}),
    );
}

fn rename_agent(cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(select_all_chord());
    cx.simulate_input("example");
    settle(cx);
}

#[gpui::test]
fn a_name_conflict_allows_a_new_name_and_opens_its_agent(cx: &mut TestAppContext) {
    let (machine, library, window, mut cx) = open(true, sandbox::ready(), cx);
    let refused = ("failed", "agent_conflict", "new_request");
    machine.answers("first_agent", 1, refused, &json!({}));
    press("enter", &mut cx);
    assert!(shows("setup-choice-problem", &mut cx));
    rename_agent(&mut cx);
    ready_agent(&machine, "example");
    held("enter", &mut cx);
    assert_eq!(machine.actions(), ["first_agent"]);
    press("enter", &mut cx);
    let sent = machine.sent();
    assert_eq!(machine.actions(), ["first_agent"; 2]);
    assert_ne!(sent[0]["request_id"], sent[1]["request_id"]);
    assert_eq!(sent[1]["agent"]["name"], "example");
    first_run_ends(window, &mut cx);
    wait_for_save(window, &mut cx);
    let layout = reload_layout(library.path());
    assert_eq!(
        layout.pane().unwrap().attachment.as_ref().unwrap().session,
        "example"
    );
    close_browser(window, &mut cx);
}

#[gpui::test]
fn skipping_a_name_conflict_keeps_the_workspace_with_its_existing_agent(cx: &mut TestAppContext) {
    let (machine, library, window, mut cx) = open_with(true, sandbox::ready(), home, cx);
    let original = reload_layout(library.path()).workspaces[0].id.clone();
    let refused = ("failed", "agent_conflict", "new_request");
    machine.answers("first_agent", 1, refused, &json!({}));
    machine.team.route(
        "GET",
        "/api/agents",
        FakeReply::ok(json!({
            "items":[{"name":"orchestrator", "state":"offline"}]
        })),
    );
    press("enter", &mut cx);
    assert!(shows("setup-choice-problem", &mut cx));
    for _ in 0..3 {
        press("shift-tab", &mut cx);
    }
    press("space", &mut cx);
    first_run_ends(window, &mut cx);
    wait_for_save(window, &mut cx);
    press(
        if cfg!(target_os = "macos") {
            "cmd-w"
        } else {
            "ctrl-shift-w"
        },
        &mut cx,
    );
    wait_for_save(window, &mut cx);
    wait_until(&mut cx, window, |browser, _| {
        browser
            .active_agents()
            .is_some_and(|agents| agents.registered("orchestrator") == Some(true))
    });
    settle(&mut cx);
    assert!(!shows("start-orchestrator", &mut cx));
    let layout = reload_layout(library.path());
    let [only] = layout.workspaces.as_slice() else {
        panic!("another workspace was made")
    };
    assert_eq!(only.id, original);
    assert_eq!(only.profile_id.as_deref(), Some(WORK));
    assert!(only.tabs.is_empty());
    assert_eq!(machine.actions(), ["first_agent"]);
    close_browser(window, &mut cx);
}

#[gpui::test]
fn editing_after_an_unanswered_start_retries_the_original_request(cx: &mut TestAppContext) {
    let (machine, _library, window, mut cx) = open(true, sandbox::ready(), cx);
    press("enter", &mut cx);
    assert!(shows("setup-choice-problem", &mut cx));
    rename_agent(&mut cx);
    press("enter", &mut cx);
    let sent = machine.sent();
    assert_eq!(machine.actions(), ["first_agent"; 2]);
    assert_eq!(sent[0]["agent"]["name"], "orchestrator");
    assert!(sent[0] == sent[1]);
    close_browser(window, &mut cx);
}

#[gpui::test]
fn an_unanswered_start_can_be_forgotten_by_key(cx: &mut TestAppContext) {
    forget_start(false, cx);
}

#[gpui::test]
fn a_damaged_start_can_be_forgotten_by_key(cx: &mut TestAppContext) {
    forget_start(true, cx);
}

/// Reveal moves both scroll offsets in prepaint, after the controls have
/// been placed. Draw the frame it requests before measuring their positions.
fn after_scroll(
    window: WindowHandle<Browser>,
    cx: &mut VisualTestContext,
) -> gpui::Bounds<gpui::Pixels> {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    window
        .read_with(cx, |browser, cx| {
            let (view, _) = browser.onboarding.as_ref().unwrap();
            view.read(cx).stops.scroll.bounds()
        })
        .unwrap()
}

fn forget_start(damaged: bool, cx: &mut TestAppContext) {
    let (machine, library, window, mut cx) = open(true, sandbox::ready(), cx);
    press("enter", &mut cx);
    assert!(shows("setup-choice-problem", &mut cx));
    let sent = machine.sent();
    let id = sent[0]["request_id"].as_str().unwrap();
    let key = crate::profiles::setup_controller::Controller::key(id);
    let record = library.path().join("profile-setup").join(key);
    cx.simulate_resize(gpui::size(px(640.), px(420.)));
    settle(&mut cx);
    assert!(record.is_file());
    if damaged {
        std::fs::write(&record, b"truncated").unwrap();
    }

    // Past the tool to Earlier setups, then its one saved request.
    tabs(2, &mut cx);
    held("enter", &mut cx);
    assert!(shows("setup-choice-submit", &mut cx));
    press("enter", &mut cx);
    assert!(!shows("setup-choice-submit", &mut cx));
    press("tab", &mut cx);
    press("enter", &mut cx);
    // Reload, then Retry and Cancel only when readable, then Forget.
    tabs(if damaged { 2 } else { 4 }, &mut cx);
    let view = after_scroll(window, &mut cx);
    let warning = cx.debug_bounds("setup-forget-warning").unwrap();
    let forget = cx.debug_bounds("setup-forget").unwrap();
    assert!(
        warning.top() >= view.top()
            && warning.bottom() <= forget.top()
            && forget.bottom() <= view.bottom(),
        "{warning:?} {forget:?} in {view:?}"
    );
    held("escape", &mut cx);
    held("enter", &mut cx);
    held("space", &mut cx);
    assert!(record.is_file());
    press("enter", &mut cx);
    assert!(!record.exists(), "Forget left the saved request in place");
    assert_eq!(machine.actions(), ["first_agent"]);
    press("escape", &mut cx);
    assert!(shows("setup-choice-submit", &mut cx));
    ready_agent(&machine, "orchestrator");
    press("enter", &mut cx);
    assert_eq!(machine.actions(), ["first_agent"; 2]);
    assert_ne!(machine.sent()[1]["request_id"], id);
    first_run_ends(window, &mut cx);
    close_browser(window, &mut cx);
}

#[gpui::test]
fn escape_keeps_the_start_and_forget_removes_only_the_chosen_row(cx: &mut TestAppContext) {
    let (machine, library, window, mut cx) = open(true, sandbox::ready(), cx);
    cx.simulate_resize(gpui::size(px(640.), px(420.)));
    settle(&mut cx);
    press("enter", &mut cx);
    let sent = machine.sent();
    let id = sent[0]["request_id"].as_str().unwrap();
    let key = crate::profiles::setup_controller::Controller::key(id);
    let directory = library.path().join("profile-setup").canonicalize().unwrap();
    let journal = crate::profiles::journal::Journal::open(&directory).unwrap();
    let original = std::fs::read(directory.join(&key)).unwrap();
    tabs(2, &mut cx);
    press("enter", &mut cx);
    press("tab", &mut cx);
    press("enter", &mut cx);
    tabs(4, &mut cx);
    assert!(shows("setup-forget", &mut cx));
    press("escape", &mut cx);
    assert!(shows("setup-choice-submit", &mut cx));
    assert_eq!(std::fs::read(directory.join(&key)).unwrap(), original);
    assert_eq!(machine.actions(), ["first_agent"]);

    // Unreadable starts are listed too. Put enough before the chosen one
    // to scroll the panel, and another after it.
    for n in 1..=7 {
        journal
            .save(&format!("{n:032x}"), None, b"truncated")
            .unwrap();
    }
    journal.save(&"f".repeat(32), None, b"truncated").unwrap();
    let mut ids = journal.ids().unwrap();
    let selected = ids.iter().position(|id| id == &key).unwrap();
    tabs(2, &mut cx);
    press("enter", &mut cx);
    tabs(selected + 1, &mut cx);
    let view = after_scroll(window, &mut cx);
    let row = cx.debug_bounds(format!("setup-{key}").leak()).unwrap();
    assert!(
        row.top() >= view.top() && row.bottom() <= view.bottom(),
        "{row:?} in {view:?}"
    );
    press("space", &mut cx);
    tabs(4, &mut cx);
    held("enter", &mut cx);
    assert_eq!(journal.ids().unwrap(), ids);
    press("space", &mut cx);
    ids.remove(selected);
    assert_eq!(journal.ids().unwrap(), ids);
    assert_eq!(machine.actions(), ["first_agent"]);
    close_browser(window, &mut cx);
}
