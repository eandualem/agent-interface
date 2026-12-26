//! Standalone black-box scenarios (1-4): first-run Terms + no-Core onboarding,
//! workspace/tab layout persistence & shell re-attachment across Browser reopen,
//! external tmux attach/detach isolation, and damaged library preservation +
//! recovery via Open Library.
//!
//! Contracts & references: `docs/` standalone/library/terms flows and
//! `crates/app/src/desktop/{terms,onboarding,lifecycle,pane_open}.rs`.

use std::{cell::RefCell, path::PathBuf, rc::Rc};

use agent_interface_model::Direction;
use agent_interface_test_support::TmuxServer;
use gpui::{AppContext, TestAppContext, VisualTestContext, WindowHandle, px};

use super::{
    LibraryShellGuard, SCENARIO_TIMEOUT, close_browser, focus_terminal_pane, open_browser,
    print_terminal_marker, register_app_actions, reload_layout, seed_library, select_all_chord,
    start_tmux_session, test_shell_environment, type_terminal_command, wait_for_browser_loaded,
    wait_for_save, wait_for_sh_prompt_ready, wait_for_shell_prompt_ready, wait_for_terminal_ready,
    wait_for_terminal_text, wait_until, window_options_sized,
};
use crate::desktop::{
    Browser, ClosePane, DetachSession, OpenLibrary,
    layout_edit::Create,
    onboarding::probe::{Core, Probe},
    settings, terms, workspace,
};

/// Scenario 1:
/// Accept Terms (gates launch, persists `[terms]` to test settings), open Browser
/// on a fresh library dir (creates `layouts.db`), run onboarding with an injected
/// no-Core probe -> "Continue with terminals" -> a shell pane on the library
/// tmux server has the keyboard -> type a command -> observe its output on screen.
#[gpui::test]
fn first_run_without_core_runs_command_in_shell(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    settings::Settings::default().apply();
    assert!(!terms::accepted(&settings::Settings::current()));

    let library_dir = tempfile::tempdir().expect("fresh library dir");
    let lib_path = library_dir.path().to_path_buf();
    let _shell_guard = LibraryShellGuard::new(lib_path.clone());
    let tmux_bin =
        agent_interface_tmux::connection::tmux_binary().expect("tmux binary for test probe");
    let probe = Probe::for_test(
        "/usr/bin:/bin",
        vec![("git", PathBuf::from("/usr/bin/git"))],
        Some(tmux_bin),
        Core::NotSetUp,
    );

    let browser_slot: Rc<RefCell<Option<WindowHandle<Browser>>>> = Rc::new(RefCell::new(None));
    let browser_out = Rc::clone(&browser_slot);
    let open_path = lib_path.clone();

    // Launch is gated behind Terms acceptance; Browser must not exist until accepted.
    cx.update(|cx| {
        register_app_actions(cx);
        terms::show(
            Ok(None),
            true,
            move |cx| {
                let shell_environment = Some(test_shell_environment());
                let handle = cx
                    .open_window(window_options_sized(1200.0, 800.0), |window, cx| {
                        cx.new(|cx| {
                            let mut browser = Browser {
                                source: Some(Err("no external source".into())),
                                shell_environment,
                                navigation: Some(cx.focus_handle()),
                                profile_client: Some(Err(())),
                                ..Browser::default()
                            };
                            browser.open(Some(open_path.clone()), cx);
                            browser.start_onboarding_with_probe(probe, true, window, cx);
                            browser
                        })
                    })
                    .expect("open Browser after Terms");
                *browser_out.borrow_mut() = Some(handle);
            },
            cx,
        )
        .expect("show Terms window");
    });
    cx.run_until_parked();

    assert!(terms::pending(), "Terms must gate launch before acceptance");
    assert!(
        browser_slot.borrow().is_none(),
        "Browser must not open before Terms are accepted"
    );
    assert!(
        !lib_path.join("layouts.db").exists(),
        "layouts.db must not be created while Terms are pending"
    );

    // Press Enter on the Terms window to accept.
    let terms_window = cx
        .update(|cx| cx.windows().into_iter().next())
        .expect("Terms window open");
    let mut terms_vcx = VisualTestContext::from_window(terms_window, cx);
    terms::exercise_skip(terms_window, &mut terms_vcx);
    assert!(terms::pending() && browser_slot.borrow().is_none());
    terms_vcx.simulate_keystrokes("enter");

    let deadline = std::time::Instant::now() + SCENARIO_TIMEOUT;
    loop {
        terms_vcx.run_until_parked();
        if !terms::pending() && browser_slot.borrow().is_some() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for Terms acceptance to open Browser"
        );
        std::thread::yield_now();
    }

    // Verify `[terms]` persisted to the private test settings file.
    settings::finish_saves(SCENARIO_TIMEOUT);
    let persisted = settings::load();
    assert!(
        persisted.intro_seen,
        "the scene must not replay after Accept"
    );
    assert!(
        terms::accepted(&persisted),
        "accepted Terms version must persist to test settings file"
    );

    let browser_window = browser_slot
        .borrow_mut()
        .take()
        .expect("Browser opened after Terms");
    let mut vcx = VisualTestContext::from_window(browser_window.into(), cx);
    let _ = browser_window.update(&mut vcx, |_, window, _| window.activate_window());
    wait_for_browser_loaded(browser_window, &mut vcx);

    assert!(
        lib_path.join("layouts.db").exists(),
        "opening Browser on fresh library dir must create layouts.db"
    );

    // Onboarding must show CoreMissing and offer "Continue with terminals".
    // Clone the child entity first so Browser's subscriber is not blocked by a
    // re-entrant mutable borrow during emit(Event::Terminal).
    let onboarding = browser_window
        .read_with(&vcx, |browser, cx| {
            let (onboarding, _) = browser
                .onboarding
                .as_ref()
                .expect("onboarding active on first run");
            assert!(
                onboarding.read(cx).shows_core_missing(),
                "no-Core probe must show CoreMissing screen"
            );
            onboarding.clone()
        })
        .expect("read onboarding entity");
    onboarding.update(&mut vcx, |view, cx| view.continue_with_terminals(cx));
    vcx.refresh().expect("draw after Continue with terminals");
    wait_for_save(browser_window, &mut vcx);

    // Wait for onboarding fade/dismissal (advancing animation frames in the test
    // window) and the shell pane to open.
    let deadline = std::time::Instant::now() + SCENARIO_TIMEOUT;
    loop {
        let _ = browser_window.update(&mut vcx, |browser, _, cx| {
            if let Some((view, _)) = &browser.onboarding {
                view.update(cx, |_, cx| cx.notify());
            }
            cx.notify();
        });
        vcx.run_until_parked();
        vcx.refresh().expect("refresh during onboarding fade");
        let ready = browser_window
            .read_with(&vcx, |browser, _| {
                browser.onboarding.is_none()
                    && browser
                        .layout
                        .as_ref()
                        .and_then(|l| l.model().pane())
                        .is_some()
            })
            .expect("read browser onboarding state");
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for onboarding to dismiss and open a pane"
        );
        std::thread::yield_now();
    }

    // The click was for a terminal: no chooser stands between, and the shell
    // has the keyboard without another click.
    let leaf = browser_window
        .read_with(&vcx, |browser, _| {
            let layout = browser.layout.as_ref().unwrap();
            layout.model().pane().unwrap().clone()
        })
        .expect("read first pane");
    assert!(
        leaf.runs_terminal(),
        "Continue with terminals must open a terminal, not the New pane page"
    );
    let leaf_id = leaf.id;
    wait_for_shell_prompt_ready(browser_window, &mut vcx, &leaf_id);
    let has_keyboard = browser_window
        .update(&mut vcx, |browser, window, cx| {
            browser.terminals[&leaf_id].read(cx).has_focus(window, cx)
        })
        .expect("read keyboard focus");
    assert!(has_keyboard, "the first terminal must have the keyboard");

    print_terminal_marker(&mut vcx, "FIRST_RUN_", "MARKER_991");
    wait_for_terminal_text(browser_window, &mut vcx, &leaf_id, "FIRST_RUN_MARKER_991");

    close_browser(browser_window, &mut vcx);
    drop(_shell_guard);
    drop(library_dir);
}

/// Scenario 2:
/// Create a workspace, add and rename a tab, split two real tmux shell panes,
/// print a unique marker in shell 1, close pane 2, close Browser, and open a new
/// Browser on the same library folder -> renamed workspace/tab layout returns and
/// surviving tmux shell re-attaches with its marker still on screen.
#[gpui::test]
fn workspace_layout_and_live_shell_restore_after_window_reopen(cx: &mut TestAppContext) {
    let library_dir = tempfile::tempdir().expect("library tempdir");
    let lib_path = library_dir.path().to_path_buf();
    let _shell_guard = LibraryShellGuard::new(lib_path.clone());
    let (window, mut vcx) = open_browser(
        Some(lib_path.clone()),
        Err("no external source".into()),
        None,
        cx,
    );
    wait_for_browser_loaded(window, &mut vcx);

    // Create a new workspace named "Dev" and switch to it.
    window
        .update(&mut vcx, |browser, _, cx| {
            let layout = browser.layout.as_ref().unwrap();
            let proposal = workspace::create(layout, "Dev").expect("create Dev workspace");
            browser.creation_from = Some(crate::desktop::layout_edit::Selection::capture(
                layout.model(),
            ));
            browser.pending_save = Some(proposal);
            browser.save(cx);
        })
        .expect("create workspace");
    wait_for_save(window, &mut vcx);
    window
        .update(&mut vcx, |browser, _, cx| {
            let dev_id = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .workspaces
                .iter()
                .find(|w| w.name == "Dev")
                .expect("Dev workspace saved")
                .id
                .clone();
            browser
                .layout
                .as_mut()
                .unwrap()
                .navigate_mut(|m| m.choose_workspace(&dev_id));
            cx.notify();
        })
        .expect("select Dev workspace");
    vcx.refresh().expect("refresh Dev workspace");

    // Add a tab in the new workspace.
    window
        .update(&mut vcx, |browser, window, cx| {
            let target = browser.creation_target();
            browser.create_from(Create::Tab, target.as_ref(), window, cx);
        })
        .expect("add tab");
    wait_for_save(window, &mut vcx);

    // Rename the tab via the inline name editor to "Build".
    window
        .update(&mut vcx, |browser, window, cx| {
            let target = browser.layout.as_ref().unwrap().model().edit_tab_name();
            browser.edit_name(target, true, window, cx);
        })
        .expect("begin tab rename");
    vcx.refresh().expect("draw inline rename");
    vcx.simulate_keystrokes(select_all_chord());
    vcx.simulate_input("Build");
    vcx.simulate_keystrokes("enter");
    wait_for_save(window, &mut vcx);

    // Open a real tmux shell in pane 1.
    let pane_1 = window
        .update(&mut vcx, |browser, window, cx| {
            let leaf = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .pane()
                .unwrap()
                .clone();
            if leaf.empty {
                browser.open_terminal_in_empty(&leaf.id, window, cx);
            }
            leaf.id
        })
        .expect("open shell 1");
    wait_for_save(window, &mut vcx);
    wait_for_terminal_ready(window, &mut vcx, &pane_1);

    // Split a second real tmux shell pane via Create::Split.
    window
        .update(&mut vcx, |browser, window, cx| {
            let target = browser.creation_target();
            browser.create_from(Create::Split(Direction::Right), target.as_ref(), window, cx);
        })
        .expect("split pane 2");
    wait_for_save(window, &mut vcx);
    let pane_2 = window
        .update(&mut vcx, |browser, window, cx| {
            let leaf = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .pane()
                .unwrap()
                .clone();
            if leaf.empty {
                browser.open_terminal_in_empty(&leaf.id, window, cx);
            }
            leaf.id
        })
        .expect("open shell 2");
    assert_ne!(pane_1, pane_2);
    wait_for_save(window, &mut vcx);
    wait_for_terminal_ready(window, &mut vcx, &pane_2);

    // Print a unique marker in shell 1 and observe it on screen.
    focus_terminal_pane(window, &mut vcx, &pane_1);
    wait_for_shell_prompt_ready(window, &mut vcx, &pane_1);
    print_terminal_marker(&mut vcx, "SURVIVING_SHELL_", "MARKER_773");
    wait_for_terminal_text(window, &mut vcx, &pane_1, "SURVIVING_SHELL_MARKER_773");

    // Focus pane 2 and close it via the real ClosePane GPUI action.
    focus_terminal_pane(window, &mut vcx, &pane_2);
    vcx.dispatch_action(ClosePane);
    wait_until(&mut vcx, window, |browser, _| {
        !browser.saving
            && browser
                .layout
                .as_ref()
                .and_then(|l| l.model().tab())
                .is_some_and(|tab| tab.tree.leaf_count() == 1)
    });

    // Close the first Browser window completely.
    close_browser(window, &mut vcx);

    // Open a fresh Browser window on the exact same library folder.
    let (reopened, mut reopened_vcx) = open_browser(
        Some(lib_path.clone()),
        Err("no external source".into()),
        None,
        cx,
    );
    wait_for_browser_loaded(reopened, &mut reopened_vcx);

    // Verify renamed workspace ("Dev") and tab ("Build") and single surviving pane returned.
    let restored_pane = reopened
        .read_with(&reopened_vcx, |browser, _| {
            let model = browser.layout.as_ref().expect("restored layout").model();
            let space = model.workspace().expect("restored workspace");
            assert_eq!(space.name, "Dev");
            let tab = model.tab().expect("restored tab");
            assert_eq!(tab.name, "Build");
            assert_eq!(tab.tree.leaf_count(), 1);
            tab.tree.leaves()[0].id.clone()
        })
        .expect("inspect restored layout");
    assert_eq!(restored_pane, pane_1);

    // Verify the surviving tmux shell re-attaches with its printed marker still on screen.
    wait_for_terminal_text(
        reopened,
        &mut reopened_vcx,
        &restored_pane,
        "SURVIVING_SHELL_MARKER_773",
    );

    close_browser(reopened, &mut reopened_vcx);
    drop(_shell_guard);
    drop(library_dir);
}

/// Scenario 3:
/// Attach a disposable external `TmuxServer` session into an empty pane ->
/// verify existing output and typed input -> dispatch `DetachSession` ->
/// verify pane returns to empty chooser, `layouts.db` clears attachment, and
/// external tmux session stays running.
#[gpui::test]
fn attach_external_tmux_session_then_detach_keeps_it_running(cx: &mut TestAppContext) {
    let ext_tmux = TmuxServer::start().expect("start external TmuxServer");
    start_tmux_session(&ext_tmux, "ext-work", "EXTERNAL_PREEXISTING_441");
    let ext_socket = ext_tmux.socket().expect("external tmux socket");

    let library_dir = tempfile::tempdir().expect("library tempdir");
    seed_library(library_dir.path(), &[("Workspace", None, true)]);
    let (window, mut vcx) = open_browser(
        Some(library_dir.path().to_path_buf()),
        Ok(ext_socket.clone()),
        None,
        cx,
    );
    wait_for_browser_loaded(window, &mut vcx);

    let pane_id = window
        .read_with(&vcx, |browser, _| {
            let leaf = browser.layout.as_ref().unwrap().model().pane().unwrap();
            assert!(leaf.empty);
            leaf.id.clone()
        })
        .expect("read initial empty pane");

    // Open the session chooser on the empty pane and attach "ext-work".
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_attach(&pane_id, window, cx);
        })
        .expect("open session chooser");
    vcx.refresh().expect("draw session chooser");
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.attach_session("ext-work", window, cx);
        })
        .expect("attach ext-work session");
    wait_for_save(window, &mut vcx);

    // Existing output renders on screen.
    wait_for_terminal_text(window, &mut vcx, &pane_id, "EXTERNAL_PREEXISTING_441");

    // Typed input reaches the external tmux session and renders on screen.
    focus_terminal_pane(window, &mut vcx, &pane_id);
    wait_for_sh_prompt_ready(window, &mut vcx, &pane_id);
    type_terminal_command(&mut vcx, "printf 'EXTERNAL_%s\\n' TYPED_882");
    wait_for_terminal_text(window, &mut vcx, &pane_id, "EXTERNAL_TYPED_882");
    let captured = ext_tmux
        .run(&["capture-pane", "-p", "-t", "=ext-work:"])
        .expect("capture external tmux pane");
    assert!(
        captured.contains("EXTERNAL_TYPED_882"),
        "typed input must reach the external tmux session; got:\n{captured}"
    );

    // Dispatch real GPUI DetachSession action.
    vcx.dispatch_action(DetachSession);
    wait_until(&mut vcx, window, |browser, _| {
        !browser.saving
            && browser
                .layout
                .as_ref()
                .and_then(|l| l.model().pane())
                .is_some_and(|leaf| leaf.empty && leaf.attachment.is_none())
    });
    vcx.refresh().expect("draw empty chooser after detach");

    // Pane returns to empty chooser and no live terminal remains attached.
    window
        .read_with(&vcx, |browser, _| {
            assert!(
                browser.new_panes.contains_key(&pane_id),
                "detached pane must return to the empty-pane chooser"
            );
            assert!(
                !browser.terminals.contains_key(&pane_id),
                "detached pane must disconnect its terminal"
            );
        })
        .expect("check detached pane state");

    // layouts.db clears the attachment.
    let saved = reload_layout(library_dir.path());
    let saved_leaf = saved.pane().expect("saved pane");
    assert!(saved_leaf.empty);
    assert!(saved_leaf.attachment.is_none());

    // External tmux session stays running undisturbed.
    assert!(
        ext_tmux.run(&["has-session", "-t", "=ext-work"]).is_ok(),
        "external tmux session must keep running after DetachSession"
    );

    close_browser(window, &mut vcx);
    drop(ext_tmux);
    drop(library_dir);
}

/// Scenario 4:
/// Open Browser on a corrupted `layouts.db` -> verify error/no-library state and
/// corrupted bytes stay untouched on disk -> recover via `OpenLibrary` to a
/// healthy library folder -> healthy workspace loads.
#[gpui::test]
fn damaged_library_preserves_file_and_recovers_via_open_library(cx: &mut TestAppContext) {
    let damaged_dir = tempfile::tempdir().expect("damaged library dir");
    let corrupted_bytes = b"not-a-valid-sqlite-header\x00\xffcorrupted-layouts-db".to_vec();
    let damaged_file = damaged_dir.path().join("layouts.db");
    std::fs::write(&damaged_file, &corrupted_bytes).expect("write corrupted layouts.db");

    let healthy_dir = tempfile::tempdir().expect("healthy library dir");
    seed_library(healthy_dir.path(), &[("Recovered Workspace", None, true)]);
    let healthy_path = healthy_dir.path().to_path_buf();

    let (window, mut vcx) = open_browser(
        Some(damaged_dir.path().to_path_buf()),
        Err("no external source".into()),
        None,
        cx,
    );
    wait_for_browser_loaded(window, &mut vcx);

    // Browser shows error/no-library state and leaves the damaged file byte-for-byte untouched.
    window
        .read_with(&vcx, |browser, _| {
            assert!(
                browser.layout.is_none(),
                "corrupted library must not fabricate a layout"
            );
            assert!(
                browser.error.is_some(),
                "corrupted library must surface an error"
            );
        })
        .expect("verify damaged state");
    assert_eq!(
        std::fs::read(&damaged_file).expect("re-read damaged layouts.db"),
        corrupted_bytes,
        "damaged layouts.db bytes must remain untouched on disk"
    );

    // Recover via real OpenLibrary action + path prompt response.
    let pick = healthy_path.clone();
    vcx.dispatch_action(OpenLibrary);
    vcx.run_until_parked();
    vcx.simulate_path_prompt_response(move |_| Some(vec![pick.clone()]));

    wait_until(&mut vcx, window, |browser, _| {
        !browser.loading && browser.error.is_none() && browser.layout.is_some()
    });

    window
        .read_with(&vcx, |browser, _| {
            let model = browser.layout.as_ref().expect("recovered layout").model();
            assert_eq!(
                model.workspace().expect("recovered workspace").name,
                "Recovered Workspace"
            );
            assert_eq!(browser.directory.as_deref(), Some(healthy_path.as_path()));
        })
        .expect("verify recovered workspace");

    // Verify damaged file is still untouched on disk.
    assert_eq!(
        std::fs::read(&damaged_file).expect("damaged file still intact"),
        corrupted_bytes
    );

    close_browser(window, &mut vcx);
    drop(damaged_dir);
    drop(healthy_dir);
}

/// The panel collapses to its rail and back, keeping the choice in the
/// settings file; naming a workspace shows the whole panel until it ends.
#[gpui::test]
fn navigation_panel_collapses_to_its_rail_and_keeps_the_choice(cx: &mut TestAppContext) {
    let library_dir = tempfile::tempdir().expect("library tempdir");
    seed_library(library_dir.path(), &[("Workspace", None, true)]);
    let (window, mut vcx) = open_browser(
        Some(library_dir.path().to_path_buf()),
        Err("no external source".into()),
        None,
        cx,
    );
    wait_for_browser_loaded(window, &mut vcx);
    let rail = px(crate::desktop::design::tokens().size.rail);
    let width = |vcx: &mut VisualTestContext| {
        window
            .update(vcx, |browser, window, _| browser.sidebar_width(window))
            .unwrap()
    };
    assert!(width(&mut vcx) > rail);

    window
        .update(&mut vcx, |browser, _, cx| browser.toggle_sidebar(cx))
        .unwrap();
    vcx.refresh().expect("draw the rail");
    assert!(settings::sidebar_collapsed());
    assert_eq!(width(&mut vcx), rail);
    settings::finish_saves(SCENARIO_TIMEOUT);
    assert!(settings::load().sidebar_collapsed);

    window
        .update(&mut vcx, |browser, window, cx| {
            browser.begin_name(false, window, cx)
        })
        .unwrap();
    vcx.refresh().expect("draw the panel while naming");
    assert!(width(&mut vcx) > rail, "naming shows the whole panel");
    window
        .update(&mut vcx, |browser, _, cx| {
            browser.editing = None;
            browser.toggle_sidebar(cx);
        })
        .unwrap();
    vcx.refresh().expect("draw the panel");
    settings::finish_saves(SCENARIO_TIMEOUT);
    assert!(!settings::load().sidebar_collapsed);
    close_browser(window, &mut vcx);
}

/// New workspace from the switcher strip opens its picker upward, just above
/// the strip; by command it opens at the window's top left, not where another
/// menu last opened.
#[gpui::test]
fn new_workspace_opens_above_the_strip_or_at_the_top_left(cx: &mut TestAppContext) {
    let library_dir = tempfile::tempdir().expect("library tempdir");
    seed_library(library_dir.path(), &[("Workspace", None, true)]);
    // A client whose profiles never answer: the picker shows all the same.
    let client = crate::profiles::Client::for_test(
        "/usr/bin/false".into(),
        library_dir.path().to_owned(),
        Vec::new(),
    );
    let (window, mut vcx) = open_browser(
        Some(library_dir.path().to_path_buf()),
        Err("no external source".into()),
        Some(client),
        cx,
    );
    wait_for_browser_loaded(window, &mut vcx);
    let t = crate::desktop::design::tokens();
    let top_left = gpui::point(px(t.space.s8), px(t.size.titlebar));
    let picker = |vcx: &mut VisualTestContext| {
        wait_until(vcx, window, |browser, _| browser.profile_picker.is_some());
        vcx.refresh().expect("draw the picker");
        let upward = window
            .update(vcx, |browser, _, _| browser.menu_upward)
            .expect("read browser");
        (vcx.debug_bounds("popover").expect("the picker"), upward)
    };

    let new = vcx.debug_bounds("new-workspace").expect("New workspace");
    vcx.simulate_click(new.center(), gpui::Modifiers::none());
    let (above, upward) = picker(&mut vcx);
    let strip = vcx.debug_bounds("workspace-switcher").expect("the strip");
    assert!(upward, "from the strip the picker opens downward");
    assert!(above.bottom() <= strip.top(), "it covers the strip");
    assert!(above.top() >= px(0.0), "the picker runs past the top");

    // Cancelled, it leaves no point for the next to open at.
    vcx.simulate_keystrokes("escape");
    window
        .update(&mut vcx, |browser, window, cx| {
            assert!(browser.profile_picker.is_none(), "Escape kept the picker");
            browser.begin_workspace(window, cx);
        })
        .expect("New workspace again");
    let (placed, upward) = picker(&mut vcx);
    assert!(!upward, "after a cancel the picker opens upward");
    assert_eq!(placed.origin, top_left, "it opens at the strip again");

    // A menu opened elsewhere leaves the point it opened at.
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.close_menus();
            let at = gpui::point(px(600.0), px(400.0));
            browser.open_workspace_menu(at, window, cx);
            browser.begin_workspace(window, cx);
        })
        .expect("open a menu, then New workspace");
    let (placed, upward) = picker(&mut vcx);
    assert!(!upward, "by command the picker opens upward");
    assert_eq!(placed.origin, top_left, "it opens at the last menu");

    // So does the workspace's own profile, chosen anew.
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.close_menus();
            let at = gpui::point(px(600.0), px(400.0));
            browser.open_workspace_menu(at, window, cx);
            let origin = browser.selected_navigation_origin();
            browser.request_profile_change(origin.as_ref(), cx);
        })
        .expect("open a menu, then Change profile");
    let (placed, _) = picker(&mut vcx);
    assert_eq!(placed.origin, top_left, "the change opens at the menu");
    close_browser(window, &mut vcx);
}
