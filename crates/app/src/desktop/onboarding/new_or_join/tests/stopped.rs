//! A Core that is only stopped: what the person clicks has it start its service,
//! and what that lists then decides.

use super::*;

#[cfg(debug_assertions)]
fn stopped_machine() -> Machine {
    let machine = Machine::fresh();
    std::fs::remove_file(machine.dir.path().join("service/service.sock")).unwrap();
    std::fs::remove_file(machine.team.socket_path()).unwrap();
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

/// The saved workspace opens when even the first lookup cannot reach Core.
#[cfg(debug_assertions)]
#[gpui::test]
fn opening_a_workspace_with_stopped_core_offers_start_on_enter(cx: &mut TestAppContext) {
    let machine = stopped_machine();
    let client = machine.probe().client().unwrap().with_test_machine_id(None);
    let library = tempfile::tempdir().unwrap();
    crate::desktop::scenarios::seed_library(
        library.path(),
        &[("Garden", Some(machine.team.profile_id()), true)],
    );
    let source = Err("no standalone tmux source".into());
    let (window, mut vcx) = open_browser(Some(library.path().into()), source, Some(client), cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.profile_failure().is_some()
    });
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

/// Bind with the connection verified while Core was up. Both sockets have
/// disappeared by the time the workspace reads its roster.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_bound_workspace_offers_to_start_stopped_core(cx: &mut TestAppContext) {
    use crate::desktop::scenarios::open_bound_browser;

    let machine = stopped_machine();
    let client = machine.probe().client().unwrap().with_test_machine_id(None);
    let (_library, window, mut vcx) = open_bound_browser(&machine.team, true, cx);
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
    second_check(&mut vcx);
    assert!(shows("agents-not answering", &mut vcx));
    assert!(machine.sent().is_empty());
    let start = vcx
        .debug_bounds("start-core")
        .expect("the workspace shows that Core is not answering but has no button to start it");
    vcx.simulate_click(start.center(), Modifiers::default());
    wait_until(&mut vcx, window, |_, _| !machine.sent().is_empty());
    assert_eq!(machine.actions(), ["start_service"]);
    close_browser(window, &mut vcx);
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
