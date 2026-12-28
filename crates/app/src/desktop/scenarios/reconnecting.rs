//! What a workspace and its remote panes do while their session, or the
//! service on this machine, is out of reach, and how each comes back.

use agent_interface_roster::profiles::ConnectionKey;
use gpui::{Modifiers, TestAppContext, VisualTestContext, WindowHandle, point, px};
use serde_json::json;

use super::core_terminals::{
    Beside, pane_error, pass_a_minute, press_open_again, retained_run, terminal_opens, typed,
    worker_away_from_the_home,
};
use super::moved_agents::{open_worker, place_worker, worker_listed};
use super::{
    bind_workspace, close_browser, end_session, focus_terminal_pane, open_bound_browser,
    open_browser, route_default_core, seed_library, terminal_screen_text, type_terminal_text,
    wait_for_browser_loaded, wait_for_save, wait_for_terminal_text, wait_until,
};
use crate::{
    desktop::{
        Browser,
        tests::{FakeCore, FakeReply, write_test_script},
        workspace_profiles::Route,
    },
    view::remote::ACCESS_ENDED,
};

/// Let `window` ask a command line that names the profile `core` serves. Its
/// files last as long as the folder returned.
pub(super) fn find_profile_at(
    core: &FakeCore,
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
) -> tempfile::TempDir {
    find_profile_as(core.identity_json(), core, window, vcx)
}

/// [`find_profile_at`], where the profile's service says `entry` of itself.
fn find_profile_as(
    mut entry: serde_json::Value,
    core: &FakeCore,
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
) -> tempfile::TempDir {
    entry["state"] = json!("serving");
    entry["socket"] = json!(core.socket_path());
    entry["tmux_socket"] = json!(core.connection().tmux_socket());
    entry["credential_reference"] = json!({"type": "socket"});
    let dir = tempfile::tempdir().unwrap();
    let (list, show) = (dir.path().join("list.json"), dir.path().join("show.json"));
    std::fs::write(&list, json!({"profiles": [entry]}).to_string()).unwrap();
    std::fs::write(&show, entry.to_string()).unwrap();
    let script = format!(
        "#!/bin/sh\ncase \"$1 $2\" in\n'profiles list') exec /bin/cat '{}' ;;\n'profiles show') exec /bin/cat '{}' ;;\nesac\nexit 2\n",
        list.display(),
        show.display(),
    );
    let client = crate::profiles::Client::for_test(
        write_test_script(dir.path(), "agent-interface", &script),
        dir.path().to_owned(),
        vec![("PATH".into(), "/usr/bin:/bin".into())],
    );
    window
        .update(vcx, |browser, _, cx| {
            browser.use_profile_client(client);
            cx.notify();
        })
        .unwrap();
    dir
}

/// Choose the only profile in the picker asked for, and wait until the
/// workspace has it.
fn choose_the_profile(window: WindowHandle<Browser>, vcx: &mut VisualTestContext) {
    wait_until(vcx, window, |browser, _| browser.profile_picker.is_some());
    // Once the list has been read, its first profile takes Enter.
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    vcx.simulate_keystrokes("enter");
    wait_until(vcx, window, |browser, _| {
        browser.profile_picker.is_none() && !browser.profile_content_unavailable()
    });
}

/// The connection the only workspace is bound to.
pub(super) fn binding(
    window: WindowHandle<Browser>,
    vcx: &VisualTestContext,
) -> Option<ConnectionKey> {
    window
        .read_with(vcx, |browser, _| {
            let space = browser.layout.as_ref().unwrap().model().workspace()?;
            match browser.workspace_profiles.route(space) {
                Route::Bound(connection) => Some(connection.connection_key()),
                _ => None,
            }
        })
        .unwrap()
}

/// A profile's service can come back on another socket. The workspace goes on
/// asking the one it was bound to, where nobody answers any more, and its menu
/// is the way back in.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_profile_served_from_another_socket_is_chosen_again_in_the_menu(cx: &mut TestAppContext) {
    let gone = FakeCore::start("core-moved");
    let (connection, profile) = (gone.connection(), gone.profile_id().to_owned());
    // Its socket goes with it.
    drop(gone);
    let library = tempfile::tempdir().unwrap();
    seed_library(library.path(), &[("Workspace", Some(&profile), true)]);
    let (window, mut vcx) = open_browser(
        Some(library.path().to_owned()),
        Err("no standalone tmux source".into()),
        None,
        cx,
    );
    wait_for_browser_loaded(window, &mut vcx);
    let pane = window
        .update(&mut vcx, |browser, window, cx| {
            let model = browser.layout.as_ref().unwrap().model();
            let space = model.workspaces[0].clone();
            let pane = model.pane().unwrap().id.clone();
            assert!(browser.workspace_profiles.bind(&space, connection));
            assert!(browser.attach_into(&pane, "worker", Some(profile), window, cx));
            pane
        })
        .unwrap();
    wait_for_save(window, &mut vcx);
    wait_until(&mut vcx, window, |browser, _| {
        let agents = browser.active_agents();
        agents.is_some_and(|agents| agents.not_answering())
    });

    let moved = FakeCore::start("core-moved");
    route_default_core(&moved);
    place_worker(&moved, "other-machine", "busy");
    moved.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    let _cli = find_profile_at(&moved, window, &mut vcx);
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_workspace_menu(point(px(600.0), px(400.0)), window, cx);
            cx.notify();
        })
        .unwrap();
    vcx.refresh().unwrap();
    let change = vcx.debug_bounds("change-profile");
    let change = change.expect("Change profile… in the workspace's menu");
    vcx.simulate_click(change.center(), Modifiers::none());
    choose_the_profile(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    close_browser(window, &mut vcx);
}

/// While its profile is being removed, that is why it can't be reached, and the
/// menu has no other to offer for it.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn the_menu_offers_no_other_profile_while_this_one_is_being_removed(cx: &mut TestAppContext) {
    let library = tempfile::tempdir().unwrap();
    seed_library(library.path(), &[("Workspace", Some("profile-old"), true)]);
    let client = crate::profiles::Client::for_test(
        "/usr/bin/false".into(),
        library.path().to_owned(),
        Vec::new(),
    );
    let (window, mut vcx) = open_browser(
        Some(library.path().to_owned()),
        Err("no standalone tmux source".into()),
        Some(client),
        cx,
    );
    wait_for_browser_loaded(window, &mut vcx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.profile_failure().is_some()
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_workspace_menu(point(px(600.0), px(400.0)), window, cx);
        })
        .unwrap();
    // The page behind the menu has a button of the same name.
    let offered = |vcx: &mut VisualTestContext| {
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        let menu = vcx.debug_bounds("popover").expect("the workspace's menu");
        let change = vcx.debug_bounds("change-profile");
        change.is_some_and(|change| menu.contains(&change.center()))
    };
    assert!(offered(&mut vcx));
    TestAppContext::update(&vcx, |cx| {
        crate::desktop::workspace_profiles::removal_began("profile-old", "Work", cx)
    });
    assert!(!offered(&mut vcx));
    close_browser(window, &mut vcx);
}

/// Choose the workspace's own profile again, once `core` says `identity` of
/// itself, and see that nothing the workspace shows is made anew.
fn choose_the_own_profile_again(
    label: &str,
    identity: impl FnOnce(&FakeCore) -> serde_json::Value,
    cx: &mut TestAppContext,
) {
    let mut panes = Beside::new(label, cx);
    let (window, remote) = (panes.window, panes.remote.clone());
    let core = &panes.core;
    core.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    panes.attach_worker();
    wait_for_terminal_text(window, &mut panes.vcx, &remote, "FIRST_SCREEN");
    let before = (panes.terminals(), binding(window, &panes.vcx));

    let identity = identity(&panes.core);
    let answer = FakeReply::ok(identity.clone());
    panes.core.route("GET", "/api/profile", answer);
    let _cli = find_profile_as(identity, &panes.core, window, &mut panes.vcx);
    window
        .update(&mut panes.vcx, |browser, _, cx| {
            let origin = browser.selected_navigation_origin();
            browser.request_profile_change(origin.as_ref(), cx);
        })
        .unwrap();
    choose_the_profile(window, &mut panes.vcx);
    let after = (panes.terminals(), binding(window, &panes.vcx));
    assert!(after == before, "the panes and their connection stay");
    assert_eq!(panes.notice(), None);
    close_browser(window, &mut panes.vcx);
}

/// The service may answer again, where it was, before the person has chosen.
/// The binding was right all along, and so is every pane on it.
#[gpui::test]
fn choosing_a_workspaces_own_profile_again_closes_no_pane(cx: &mut TestAppContext) {
    choose_the_own_profile_again("core-same", FakeCore::identity_json, cx);
}

/// Mostly it was silent because it restarted. It then names a new run of itself,
/// which says nothing against the binding.
#[gpui::test]
fn choosing_a_workspaces_own_profile_after_a_restart_of_core_closes_no_pane(
    cx: &mut TestAppContext,
) {
    let restarted = |core: &FakeCore| {
        let mut identity = core.identity_json();
        identity["instance_id"] = json!("instance-after-the-restart");
        identity
    };
    choose_the_own_profile_again("core-restarted", restarted, cx);
}

/// Let the workspace resolve its profile anew, as it does once the profile's service
/// refused the check of an open.
fn expire_the_profile(window: WindowHandle<Browser>, vcx: &mut VisualTestContext) {
    let connection = binding(window, vcx).expect("a bound workspace");
    window
        .update(vcx, |browser, _, cx| {
            browser.workspace_profiles.expire_connection(&connection);
            cx.notify();
        })
        .unwrap();
}

/// Show the tab at `index` of the only workspace, as a click on it does.
pub(super) fn show_tab(window: WindowHandle<Browser>, vcx: &mut VisualTestContext, index: usize) {
    window
        .update(vcx, |browser, _, cx| {
            let model = browser.layout.as_mut().unwrap().model_mut();
            let tab = model.workspace().unwrap().tabs[index].id.clone();
            assert!(model.choose_tab(&tab));
            cx.notify();
        })
        .unwrap();
}

/// Resolve the workspace's profile anew while its first tab is shown, which has only an
/// empty pane. The panes of its other tabs then have no terminal until they are shown.
pub(super) fn resolve_the_profile_unseen(
    core: &FakeCore,
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
) -> tempfile::TempDir {
    show_tab(window, vcx, 0);
    let cli = find_profile_at(core, window, vcx);
    expire_the_profile(window, vcx);
    wait_until(vcx, window, |browser, _| {
        browser.terminals.is_empty() && browser.active_agents().is_some()
    });
    cli
}

/// Resolve the workspace's profile anew, as after a refused check of any of its
/// panes, and wait until `pane` has its next terminal.
pub(super) fn resolve_the_profile_again(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    pane: &str,
) {
    let last = window
        .read_with(vcx, |browser, _| browser.terminals[pane].entity_id())
        .unwrap();
    expire_the_profile(window, vcx);
    wait_until(vcx, window, |browser, cx| {
        browser.terminals.get(pane).is_some_and(|terminal| {
            terminal.entity_id() != last && !terminal.read(cx).is_connecting()
        })
    });
}

/// Away from the home, a terminal whose access ended waits for a person. One
/// pane's refused check gives every pane of the profile a new terminal, which
/// asks for nothing in the person's place.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_profile_resolved_again_opens_no_terminal_that_waits_for_a_person(cx: &mut TestAppContext) {
    let core = FakeCore::start("waits-over-a-refresh");
    let (_dir, window, mut vcx, pane) = worker_away_from_the_home(&core, cx);
    let _cli = find_profile_at(&core, window, &mut vcx);
    let before = terminal_opens(&core);
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("access_ended");
    });

    resolve_the_profile_again(window, &mut vcx, &pane);
    pass_a_minute(&mut vcx);
    assert_eq!(terminal_opens(&core), before, "by itself");
    let said = pane_error(window, &vcx, &pane);
    assert_eq!(said.as_deref(), Some(ACCESS_ENDED));

    press_open_again(&mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    assert_eq!(terminal_opens(&core), before + 1, "once a person asked");

    // It waits for nobody any more.
    resolve_the_profile_again(window, &mut vcx, &pane);
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    close_browser(window, &mut vcx);
}

/// A window opened later shows the same terminal, and leaves it to a person too.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_new_window_opens_no_terminal_that_waits_for_a_person(cx: &mut TestAppContext) {
    let core = FakeCore::start("waits-in-a-new-window");
    let (dir, window, mut vcx, pane) = worker_away_from_the_home(&core, cx);
    let before = terminal_opens(&core);
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("access_ended");
    });

    let (other, mut other_vcx) = open_browser(
        Some(dir.path().to_owned()),
        Err("no standalone tmux source".into()),
        None,
        cx,
    );
    wait_for_browser_loaded(other, &mut other_vcx);
    bind_workspace(other, &mut other_vcx, 0, &core);
    assert_eq!(open_worker(other, &mut other_vcx), pane);
    wait_until(&mut other_vcx, other, |browser, cx| {
        let terminal = browser.terminals.get(&pane);
        terminal.is_some_and(|terminal| !terminal.read(cx).is_connecting())
    });
    pass_a_minute(&mut other_vcx);
    assert_eq!(terminal_opens(&core), before, "by itself");
    let said = pane_error(other, &other_vcx, &pane);
    assert_eq!(said.as_deref(), Some(ACCESS_ENDED));

    press_open_again(&mut other_vcx);
    wait_for_terminal_text(other, &mut other_vcx, &pane, "SECOND_SCREEN");
    assert_eq!(terminal_opens(&core), before + 1, "once a person asked");
    close_browser(other, &mut other_vcx);
    close_browser(window, &mut vcx);
}

const OPEN: &str = "/api/terminals/open";

/// Core can be too slow to open a terminal, or fail at it once, while the agent
/// goes on. Its pane tries again until it has the session.
#[gpui::test]
fn a_pane_outlasts_opens_that_core_does_not_manage(cx: &mut TestAppContext) {
    let core = FakeCore::start("slow-opens");
    route_default_core(&core);
    place_worker(&core, "other-machine", "busy");
    core.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");

    for status in [502, 504, 500] {
        let before = terminal_opens(&core);
        core.withdraw_remote_terminal("worker");
        core.route("POST", OPEN, FakeReply::raw(status, ""));
        end_session(window, &mut vcx, &pane, || {
            core.end_remote_terminal("connection_lost");
        });
        pass_a_minute(&mut vcx);
        assert!(terminal_opens(&core) > before, "{status}");

        let next = format!("AFTER_{status}");
        core.enable_remote_terminal("worker", "type", 80, 20, next.clone().into_bytes());
        pass_a_minute(&mut vcx);
        wait_for_terminal_text(window, &mut vcx, &pane, &next);
    }
    close_browser(window, &mut vcx);
}

/// A Core that fails at every open may do so for long, as while its database is
/// away. After five in a row the pane says what Core said, and goes on trying, so
/// it comes back without a person.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_whose_opens_fail_says_why_and_comes_back_by_itself(cx: &mut TestAppContext) {
    let core = FakeCore::start("failing-opens");
    route_default_core(&core);
    place_worker(&core, "other-machine", "busy");
    core.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    let before = terminal_opens(&core);
    let pass_until = |vcx: &mut VisualTestContext, opens: usize| {
        for _ in 0..200 {
            if terminal_opens(&core) - before >= opens {
                break;
            }
            vcx.executor()
                .advance_clock(std::time::Duration::from_secs(2));
            vcx.run_until_parked();
        }
        assert_eq!(terminal_opens(&core) - before, opens);
    };
    // Its reason and the way in, in place of the last screen that only waits.
    let says_why = |vcx: &mut VisualTestContext| {
        vcx.update(|window, _| window.refresh());
        vcx.debug_bounds("reopen-remote").is_some()
    };

    core.withdraw_remote_terminal("worker");
    let failed = FakeReply::refused(500, "internal", "The database is away.");
    for _ in 0..4 {
        core.enqueue("POST", OPEN, failed.clone());
    }
    let away = FakeReply::refused(503, "machine_unreachable", "The machine is away.");
    core.enqueue("POST", OPEN, away);
    core.route("POST", OPEN, failed);
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    pass_until(&mut vcx, 9);
    assert!(
        !says_why(&mut vcx),
        "four, one that found the machine away, four"
    );
    pass_until(&mut vcx, 10);
    assert!(says_why(&mut vcx), "five in a row");

    for _ in 0..10 {
        pass_a_minute(&mut vcx);
    }
    assert!(terminal_opens(&core) - before > 20, "it goes on trying");
    assert!(says_why(&mut vcx), "and saying why");
    assert_eq!(
        pane_error(window, &vcx, &pane).as_deref(),
        Some("The database is away.")
    );
    // Pressed, it tries at once, and begins anew.
    let tried = terminal_opens(&core);
    press_open_again(&mut vcx);
    vcx.run_until_parked();
    assert_eq!(terminal_opens(&core) - tried, 1, "pressed");
    assert!(!says_why(&mut vcx), "it only reconnects again");
    for _ in 0..10 {
        pass_a_minute(&mut vcx);
    }
    assert!(says_why(&mut vcx), "five in a row again");

    core.enable_remote_terminal("worker", "type", 80, 20, b"SECOND_SCREEN".to_vec());
    pass_a_minute(&mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    assert!(!says_why(&mut vcx));
    close_browser(window, &mut vcx);
}

/// Core refuses a run's view with the same words when the machine knows no such
/// views and when the open took too long. A view that was open before tells which.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_runs_view_is_opened_again_only_where_it_was_open_before(cx: &mut TestAppContext) {
    let core = FakeCore::start("slow-run-view");
    route_default_core(&core);
    place_worker(&core, "other-machine", "busy");
    let (lookup, session) = retained_run(&core);
    let unavailable = FakeReply::refused(503, "unavailable", "Cannot open this view.");
    core.route("POST", OPEN, unavailable);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        let worker = browser.agent_target("worker");
        worker.is_some_and(|worker| worker.remote_profile.is_some())
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            let worker = browser.agent_target("worker").unwrap();
            browser.open_run_view(&worker, &session, "Review", window, cx);
        })
        .unwrap();
    wait_for_save(window, &mut vcx);
    let pane = window
        .read_with(&vcx, |browser, _| {
            let model = browser.layout.as_ref().unwrap().model();
            model.pane().unwrap().id.clone()
        })
        .unwrap();
    let unavailable = Some("Cannot open this view.");
    pass_a_minute(&mut vcx);
    assert_eq!(terminal_opens(&core), 1, "never open yet");
    assert_eq!(pane_error(window, &vcx, &pane).as_deref(), unavailable);

    core.enable_remote_terminal(&session, "watch", 100, 24, b"FIRST_SCREEN".to_vec());
    press_open_again(&mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    let before = terminal_opens(&core);
    core.withdraw_remote_terminal(&session);
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    for _ in 0..3 {
        pass_a_minute(&mut vcx);
    }
    assert!(terminal_opens(&core) - before > 5, "open before");
    assert_eq!(pane_error(window, &vcx, &pane).as_deref(), unavailable);

    // The same when Core fails at saying whose view it is.
    core.enable_remote_terminal(&session, "watch", 100, 24, b"SECOND_SCREEN".to_vec());
    press_open_again(&mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    let before = core.request_cursor();
    core.route("GET", &lookup, FakeReply::raw(500, ""));
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    for _ in 0..3 {
        pass_a_minute(&mut vcx);
    }
    let asked = core.requests().split_off(before);
    let lookups = asked.iter().filter(|request| request.path == lookup);
    assert!(lookups.count() > 5, "of its run");
    assert_eq!(
        pane_error(window, &vcx, &pane).as_deref(),
        Some("Run service returned 500")
    );
    close_browser(window, &mut vcx);
}

/// A window at the profile's home, and its pane with the first screen of
/// `worker`, which runs on another machine.
pub(super) fn worker_on_another_machine(
    core: &FakeCore,
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    WindowHandle<Browser>,
    VisualTestContext,
    String,
) {
    route_default_core(core);
    place_worker(core, "other-machine", "busy");
    core.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    let (dir, window, mut vcx) = open_bound_browser(core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    (dir, window, vcx, pane)
}

/// End the session in `pane` for `reason` while Core answers every open with
/// `answer`, and wait for the first one, which says `said`. No time passes.
pub(super) fn lose_the_session(
    core: &FakeCore,
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    pane: &str,
    reason: &str,
    (answer, said): (FakeReply, &str),
) {
    core.withdraw_remote_terminal("worker");
    core.route("POST", OPEN, answer);
    end_session(window, vcx, pane, || core.end_remote_terminal(reason));
    wait_until(vcx, window, |browser, cx| {
        let terminal = browser.terminals[pane].read(cx);
        terminal.error() == Some(said) && !terminal.is_connecting()
    });
}

/// Whether `name` is drawn, and what `pane` paints over its terminal.
pub(super) fn drawn(
    name: &'static str,
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    pane: &str,
) -> (bool, Option<String>) {
    vcx.update(|window, _| window.refresh());
    let painted = window
        .read_with(vcx, |browser, cx| {
            let view = browser.terminals[pane].read(cx).terminal_view();
            view.expect("a screen").read(cx).message()
        })
        .unwrap();
    (vcx.debug_bounds(name).is_some(), painted)
}

/// A lost connection is no error while the pane opens it again by itself. Its
/// last screen stays, and only once that takes a moment a small mark says so,
/// until the screen is the session's own again.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_that_reconnects_shows_its_last_screen_and_after_a_moment_a_mark(cx: &mut TestAppContext) {
    let core = FakeCore::start("calm");
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    let before = terminal_opens(&core);
    let away = FakeReply::refused(503, "machine_unreachable", "The machine is away.");
    let away = (away, "The machine is away.");
    lose_the_session(&core, window, &mut vcx, &pane, "connection_lost", away);
    assert_eq!(terminal_opens(&core), before + 1, "tried at once");
    let last =
        |vcx: &VisualTestContext| terminal_screen_text(window, vcx, &pane).contains("FIRST_SCREEN");
    assert_eq!(
        drawn("reopen-remote", window, &mut vcx, &pane),
        (false, None)
    );
    assert_eq!(
        drawn("reconnecting", window, &mut vcx, &pane),
        (false, None)
    );
    assert!(last(&vcx), "at once");

    let clock = vcx.executor();
    clock.advance_clock(std::time::Duration::from_millis(1_600));
    vcx.run_until_parked();
    assert_eq!(drawn("reconnecting", window, &mut vcx, &pane), (true, None));
    assert_eq!(
        drawn("reopen-remote", window, &mut vcx, &pane),
        (false, None)
    );
    assert!(last(&vcx), "after a moment");

    // Open again, with the screen still on its way.
    core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    clock.advance_clock(std::time::Duration::from_secs(4));
    wait_until(&mut vcx, window, |browser, cx| {
        let terminal = browser.terminals[&pane].read(cx);
        terminal.error().is_none() && !terminal.is_connecting()
    });
    assert_eq!(drawn("reconnecting", window, &mut vcx, &pane), (true, None));
    assert!(last(&vcx), "once it is open");
    core.repaint_remote_terminal(b"SECOND_SCREEN");
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    assert_eq!(
        drawn("reconnecting", window, &mut vcx, &pane),
        (false, None)
    );
    close_browser(window, &mut vcx);
}

/// A pane whose session was lost before it sent a screen has none to keep. It
/// says why it is empty while it tries again, and leaves a person the way in.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_that_never_had_a_screen_says_why_while_it_reconnects(cx: &mut TestAppContext) {
    let core = FakeCore::start("calm-empty");
    route_default_core(&core);
    place_worker(&core, "other-machine", "busy");
    core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_until(&mut vcx, window, |browser, cx| {
        let terminal = browser.terminals.get(&pane);
        terminal.is_some_and(|terminal| terminal.read(cx).terminal_view().is_some())
    });
    let away = FakeReply::refused(503, "machine_unreachable", "The machine is away.");
    let away = (away, "The machine is away.");
    lose_the_session(&core, window, &mut vcx, &pane, "connection_lost", away);
    assert_eq!(
        drawn("reopen-remote", window, &mut vcx, &pane),
        (true, None)
    );
    pass_a_minute(&mut vcx);
    assert_eq!(
        drawn("reopen-remote", window, &mut vcx, &pane),
        (true, None)
    );
    assert_eq!(
        drawn("reconnecting", window, &mut vcx, &pane),
        (false, None)
    );
    close_browser(window, &mut vcx);
}

/// A refusal needs a person. It is said without delay, and in one place, also
/// when the session before it had not sent its screen yet.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_that_core_refuses_says_so_at_once_and_only_once(cx: &mut TestAppContext) {
    let core = FakeCore::start("refused-once");
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    wait_until(&mut vcx, window, |browser, cx| {
        let terminal = browser.terminals[&pane].read(cx);
        terminal.error().is_none() && !terminal.is_connecting()
    });
    let refused = FakeReply::refused(403, "forbidden", "This terminal is not shared with you.");
    let refused = (refused, "This terminal is not shared with you.");
    lose_the_session(&core, window, &mut vcx, &pane, "access_ended", refused);
    assert_eq!(
        drawn("reopen-remote", window, &mut vcx, &pane),
        (true, None)
    );
    pass_a_minute(&mut vcx);
    assert_eq!(
        drawn("reconnecting", window, &mut vcx, &pane),
        (false, None)
    );
    close_browser(window, &mut vcx);
}

/// That its agent's program exited says nothing yet of the agent, which may
/// have stopped or may start again. The next roster read tells.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_whose_agent_exited_waits_for_the_roster_before_it_says_so(cx: &mut TestAppContext) {
    let core = FakeCore::start("exited-unheard");
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    let offline = worker_listed(&core, "other-machine", "offline", None);
    let read = core.enqueue_held("GET", "/api/agents", offline);
    place_worker(&core, "other-machine", "offline");
    read.wait_arrived();
    end_session(window, &mut vcx, &pane, || {
        core.stop_remote_terminal("worker")
    });
    assert_eq!(
        drawn("reopen-remote", window, &mut vcx, &pane),
        (false, None)
    );
    assert!(terminal_screen_text(window, &vcx, &pane).contains("FIRST_SCREEN"));

    read.release();
    wait_until(&mut vcx, window, |browser, cx| {
        browser.terminals[&pane].read(cx).shows_stopped_agent()
    });
    assert_eq!(drawn("stopped-card", window, &mut vcx, &pane), (true, None));
    close_browser(window, &mut vcx);
}

/// A key typed just after the program exits still matters when the person
/// tries Resume and the card grows to say why it was refused.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_refused_resume_leaves_the_unsent_input_warning_in_sight(cx: &mut TestAppContext) {
    const START: &str = "/api/agents/worker/start";
    let core = FakeCore::start("refused-resume");
    route_default_core(&core);
    place_worker(&core, "remote", "busy");
    let tools = ["codex", "claude"].map(|cli| {
        json!({
            "id": cli, "display_name": cli, "available": true, "launch_supported": true,
            "setup_supported": false, "models": [], "efforts": [], "authentication": "unknown"
        })
    });
    core.route(
        "GET",
        "/api/profile/machines/remote/runtimes",
        FakeReply::ok(json!({"schema_version": 1, "machine": "remote", "items": tools})),
    );
    // Keep the warning over a cell: a click past the last row blurs the terminal.
    core.enable_remote_terminal("worker", "type", 80, 60, b"FIRST_SCREEN".to_vec());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    vcx.simulate_resize(gpui::size(px(900.), px(700.)));
    focus_terminal_pane(window, &mut vcx, &pane);
    end_session(window, &mut vcx, &pane, || {
        core.stop_remote_terminal("worker")
    });
    type_terminal_text(&mut vcx, "x");
    place_worker(&core, "remote", "offline");
    wait_until(&mut vcx, window, |browser, cx| {
        browser.terminals[&pane].read(cx).shows_stopped_agent()
    });

    core.route(
        "POST",
        START,
        FakeReply::refused(500, "internal", "Account login expired on remote machine"),
    );
    let resume = |vcx: &mut VisualTestContext| {
        let since = core.request_cursor();
        let button = vcx.debug_bounds("resume-agent").expect("Resume");
        vcx.simulate_click(button.center(), Modifiers::none());
        let request = super::wait_for_request(&core, vcx, since, "POST", START);
        assert_eq!(request.json()["resume"], true);
        let deadline = std::time::Instant::now() + super::SCENARIO_TIMEOUT;
        loop {
            vcx.run_until_parked();
            if let (true, message) = drawn("terminal-launch-result", window, vcx, &pane) {
                assert!(message.unwrap().contains("was not sent"));
                break;
            }
            assert!(std::time::Instant::now() < deadline, "no refusal");
            std::thread::yield_now();
        }
    };
    resume(&mut vcx);
    let warning = |vcx: &mut VisualTestContext| {
        let room = vcx.debug_bounds("live-terminal").expect("terminal");
        let words = vcx.debug_bounds("terminal-message-words").expect("warning");
        let card = vcx.debug_bounds("stopped-card").expect("refused resume");
        assert!(
            words.bottom() <= card.top(),
            "warning {words:?} behind {card:?}"
        );
        assert!(
            words.top() >= room.top()
                && words.bottom() <= room.bottom()
                && words.left() >= room.left()
                && words.right() <= room.right(),
            "warning {words:?} outside {room:?}"
        );
        (room, card, words)
    };
    // A forced refresh would hide a missed redraw of the pane.
    let (_, _, words) = warning(&mut vcx);
    vcx.simulate_click(words.center(), Modifiers::none());
    vcx.run_until_parked();
    vcx.update(|window, cx| window.simulate_next_frame(cx));
    assert!(vcx.debug_bounds("terminal-message-words").is_none());
    assert!(vcx.debug_bounds("stopped-card").is_some());
    type_terminal_text(&mut vcx, "y");
    vcx.update(|window, cx| window.simulate_next_frame(cx));
    warning(&mut vcx);

    // Split below in the smallest window, where the buttons wrap.
    super::split_current_pane(
        window,
        &mut vcx,
        agent_interface_model::Direction::Below,
        true,
    );
    vcx.simulate_resize(gpui::size(px(640.), px(420.)));
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    let scroll = |vcx: &mut VisualTestContext| {
        let (room, card, words) = warning(vcx);
        vcx.simulate_event(gpui::ScrollWheelEvent {
            position: card.center(),
            delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-500.))),
            ..Default::default()
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| window.simulate_next_frame(cx));
        assert_eq!(warning(vcx).2, words, "the warning moved");
        assert!(card.bottom() <= room.bottom());
        for id in ["resume-agent", "start-agent", "detach-agent"] {
            let button = vcx.debug_bounds(id).expect(id);
            assert!(
                card.contains(&button.center()),
                "{id} at {button:?} outside {card:?}"
            );
        }
        card
    };
    let (_, card, _) = warning(&mut vcx);
    assert!(
        vcx.debug_bounds("resume-agent")
            .is_none_or(|button| !card.contains(&button.center())),
        "Resume already reachable without scrolling"
    );
    scroll(&mut vcx);
    resume(&mut vcx);
    let card = scroll(&mut vcx);
    let start = vcx.debug_bounds("start-agent").expect("Start new");
    vcx.simulate_click(start.center(), Modifiers::none());
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    let menu = vcx.debug_bounds("start-menu").expect("Start new menu");
    assert!(
        menu.top() >= px(0.)
            && menu.left() >= px(0.)
            && menu.right() <= px(640.)
            && menu.bottom() <= px(420.),
        "{menu:?}"
    );
    // A row outside the scrolling card must still take a click.
    let own = vcx.debug_bounds("start-in-own").expect("own CLI").center();
    assert!(!card.contains(&own));
    let since = core.request_cursor();
    vcx.simulate_click(own, Modifiers::none());
    let request = super::wait_for_request(&core, &mut vcx, since, "POST", START);
    assert_eq!(request.json()["resume"], false);
    close_browser(window, &mut vcx);
}

/// Let the open terminal print 60 more lines, which push its first screen and
/// 40 of them above its 20 rows.
pub(super) fn print_older_lines(
    core: &FakeCore,
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    pane: &str,
) {
    let lines: Vec<_> = (0..60).map(|line| format!("\r\nOLD_LINE_{line}")).collect();
    core.print_to_remote_terminal(lines.concat().as_bytes());
    wait_for_terminal_text(window, vcx, pane, "OLD_LINE_59");
}

/// Wait until `pane` shows a screen of the session it opened last.
fn wait_for_its_own_screen(window: WindowHandle<Browser>, vcx: &mut VisualTestContext, pane: &str) {
    wait_until(vcx, window, |browser, cx| {
        let terminal = browser.terminals[pane].read(cx);
        let own = terminal.terminal_view().is_some_and(|view| {
            let view = view.read(cx);
            view.has_screen() && !view.shows_last_screen()
        });
        own && terminal.error().is_none() && !terminal.is_connecting()
    });
}

/// Core sends a session that is opened again its screen alone. The lines above
/// it stay where they were, and so does a person reading them, also when an
/// open fails first or the connection is lost before the screen has come.
#[gpui::test]
fn a_person_scrolled_up_reads_on_after_a_reconnect(cx: &mut TestAppContext) {
    let core = FakeCore::start("reads-on");
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    print_older_lines(&core, window, &mut vcx, &pane);
    focus_terminal_pane(window, &mut vcx, &pane);
    vcx.simulate_keystrokes("shift-home");
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    let read = terminal_screen_text(window, &vcx, &pane);

    core.enable_remote_terminal("worker", "type", 80, 20, b"SECOND_SCREEN".to_vec());
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    wait_for_its_own_screen(window, &mut vcx, &pane);
    assert_eq!(terminal_screen_text(window, &vcx, &pane), read, "at once");

    let away = FakeReply::refused(503, "machine_unreachable", "The machine is away.");
    let away = (away, "The machine is away.");
    lose_the_session(&core, window, &mut vcx, &pane, "connection_lost", away);
    core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    pass_a_minute(&mut vcx);
    wait_until(&mut vcx, window, |browser, cx| {
        let terminal = browser.terminals[&pane].read(cx);
        terminal.error().is_none() && !terminal.is_connecting()
    });
    core.enable_remote_terminal("worker", "type", 80, 20, b"THIRD_SCREEN".to_vec());
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    pass_a_minute(&mut vcx);
    wait_for_its_own_screen(window, &mut vcx, &pane);
    assert_eq!(
        terminal_screen_text(window, &vcx, &pane),
        read,
        "in the end"
    );

    focus_terminal_pane(window, &mut vcx, &pane);
    vcx.simulate_keystrokes("shift-end");
    wait_for_terminal_text(window, &mut vcx, &pane, "THIRD_SCREEN");
    close_browser(window, &mut vcx);
}

/// The pane of a tab that is not shown opens its lost session again as well, but
/// Core sends no screen while it is hidden. Shown again, it has that screen below
/// the lines it had before, and takes the keys.
#[gpui::test]
fn a_tab_that_reconnected_while_hidden_goes_on_once_it_is_shown(cx: &mut TestAppContext) {
    let core = FakeCore::start("hidden-reconnect");
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    print_older_lines(&core, window, &mut vcx, &pane);
    let lines_above = |vcx: &VisualTestContext| {
        window
            .read_with(vcx, |browser, cx| {
                let view = browser.terminals[&pane].read(cx).terminal_view();
                view.expect("a screen").read(cx).screen_top()
            })
            .unwrap()
    };
    let above = lines_above(&vcx);
    let (own, other) = window
        .update(&mut vcx, |browser, window, cx| {
            let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
            let own = proposed.tab().unwrap().id.clone();
            assert!(proposed.add_tab(Some("Other".into()), "/".into(), true));
            let other = proposed.tab().unwrap().id.clone();
            browser.save_edit((base, proposed), window, cx);
            (own, other)
        })
        .unwrap();
    wait_for_save(window, &mut vcx);
    let choose = |vcx: &mut VisualTestContext, tab: &str| {
        window
            .update(vcx, |browser, _, cx| {
                let layout = browser.layout.as_mut().unwrap();
                assert!(layout.navigate_mut(|model| model.choose_tab(tab)));
                cx.notify();
            })
            .unwrap();
    };
    choose(&mut vcx, &other);
    wait_until(&mut vcx, window, |browser, cx| {
        !browser.terminals[&pane].read(cx).is_shown()
    });

    let received = core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    let heard = |vcx: &mut VisualTestContext, command: &str| {
        wait_until(vcx, window, |_, _| {
            let frames = received.lock().unwrap();
            frames.iter().any(|frame| frame["type"] == command)
        });
    };
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    heard(&mut vcx, "pause");

    choose(&mut vcx, &own);
    heard(&mut vcx, "resume");
    // Core says so of what it kept back, and sends the whole screen.
    core.drop_remote_output_without_repaint();
    core.repaint_remote_terminal(b"SECOND_SCREEN");
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    assert_eq!(lines_above(&vcx), above);
    focus_terminal_pane(window, &mut vcx, &pane);
    type_terminal_text(&mut vcx, "y");
    wait_until(&mut vcx, window, |_, _| !typed(&received).is_empty());
    assert_eq!(typed(&received), ["y"]);
    vcx.simulate_keystrokes("shift-home");
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    close_browser(window, &mut vcx);
}

/// What another program printed is not above the screen of the next one, nor
/// what the agent's session on the machine before did.
#[gpui::test]
fn no_line_of_a_session_that_is_over_stands_above_the_next_one(cx: &mut TestAppContext) {
    for (reason, machine) in [
        ("process_exited", "other-machine"),
        ("connection_lost", "third-machine"),
    ] {
        let core = FakeCore::start("nothing-kept");
        let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
        print_older_lines(&core, window, &mut vcx, &pane);
        place_worker(&core, machine, "busy");
        wait_until(&mut vcx, window, |browser, _| {
            let agents = browser.active_agents();
            let listed = agents.and_then(|agents| agents.machine("worker"));
            listed.is_some_and(|at| at.id == machine)
        });

        core.enable_remote_terminal("worker", "type", 80, 20, b"NEXT_PROGRAM".to_vec());
        end_session(window, &mut vcx, &pane, || {
            core.end_remote_terminal(reason);
        });
        wait_for_terminal_text(window, &mut vcx, &pane, "NEXT_PROGRAM");
        let top = window
            .read_with(&vcx, |browser, cx| {
                let view = browser.terminals[&pane].read(cx).terminal_view();
                view.expect("a screen").read(cx).screen_top()
            })
            .unwrap();
        assert_eq!(top, Some(0), "after {reason}");
        close_browser(window, &mut vcx);
    }
}

/// The columns and rows that `core` was last asked to open a terminal at.
fn asked_size(core: &FakeCore) -> (u64, u64) {
    let mut requests = core.requests().into_iter();
    let open = requests.rfind(|request| request.path == OPEN);
    let open = open.expect("an open").json();
    let cells = |side: &str| open[side].as_u64().unwrap();
    (cells("cols"), cells("rows"))
}

/// The columns and rows of every resize that a remote session `received`.
fn resizes(received: &std::sync::Mutex<Vec<serde_json::Value>>) -> Vec<(u64, u64)> {
    let frames = received.lock().unwrap();
    let resizes = frames.iter().filter(|frame| frame["type"] == "resize");
    let size = |frame: &serde_json::Value| Some((frame["cols"].as_u64()?, frame["rows"].as_u64()?));
    resizes.filter_map(size).collect()
}

/// The first open asks for the size of its pane, which the browser has drawn by
/// then. At any other one the program is drawn, and at once drawn anew.
#[gpui::test]
fn the_first_open_asks_for_the_size_of_its_pane(cx: &mut TestAppContext) {
    let core = FakeCore::start("first-size");
    route_default_core(&core);
    place_worker(&core, "other-machine", "busy");
    // It opens at a size of its own all the same, so the pane declares its own.
    let received = core.enable_remote_terminal("worker", "type", 40, 10, b"FIRST_SCREEN".to_vec());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    open_worker(window, &mut vcx);
    wait_until(&mut vcx, window, |_, _| !resizes(&received).is_empty());
    assert_eq!(asked_size(&core), resizes(&received)[0]);
    close_browser(window, &mut vcx);
}

/// A pane that only watches leaves its session the size it has. All of a larger
/// one is shown, only smaller.
#[gpui::test]
fn a_pane_that_only_watches_shows_all_of_a_larger_session(cx: &mut TestAppContext) {
    let core = FakeCore::start("watched-size");
    route_default_core(&core);
    place_worker(&core, "other-machine", "busy");
    let screen = b"FIRST_SCREEN".to_vec();
    let received = core.enable_remote_terminal("worker", "watch", 240, 70, screen);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    let view = window
        .read_with(&vcx, |browser, cx| {
            browser.terminals[&pane].read(cx).terminal_view().unwrap()
        })
        .unwrap();
    // Drawn as this update ends.
    view.update(&mut vcx, |_, cx| cx.notify());
    let (size, area, cell) = view.read_with(&vcx, |view, _| {
        let (area, cell) = view.grid_bounds_and_cell().unwrap();
        (view.screen_size(), area.size, cell)
    });
    assert_eq!(size, Some((240, 70)));
    let whole = gpui::size(cell.width * 240.0, cell.height * 70.0);
    let fits = whole.width <= area.width + px(0.5) && whole.height <= area.height + px(0.5);
    assert!(fits, "{whole:?} in {area:?}");
    // A pause comes after all that was sent before it.
    view.update(&mut vcx, |view, _| view.pause_for_window_hide());
    wait_until(&mut vcx, window, |_, _| {
        let frames = received.lock().unwrap();
        frames.iter().any(|frame| frame["type"] == "pause")
    });
    assert_eq!(resizes(&received), [], "the session keeps its size");
    close_browser(window, &mut vcx);
}

/// A pane made narrower while its session is gone still asks for the size that
/// one had, at which the lines above its screen fit. Then it declares its own.
#[gpui::test]
fn a_pane_made_narrower_while_its_session_is_gone_keeps_its_older_lines(cx: &mut TestAppContext) {
    let core = FakeCore::start("narrower");
    route_default_core(&core);
    place_worker(&core, "other-machine", "busy");
    let before = core.enable_remote_terminal("worker", "type", 80, 20, b"FIRST_SCREEN".to_vec());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    wait_until(&mut vcx, window, |_, _| !resizes(&before).is_empty());
    print_older_lines(&core, window, &mut vcx, &pane);

    let away = FakeReply::refused(503, "machine_unreachable", "The machine is away.");
    let away = (away, "The machine is away.");
    lose_the_session(&core, window, &mut vcx, &pane, "connection_lost", away);
    vcx.simulate_resize(gpui::size(px(938.0), px(800.0)));
    let after = core.enable_remote_terminal("worker", "type", 80, 20, b"SECOND_SCREEN".to_vec());
    pass_a_minute(&mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    assert_eq!(asked_size(&core), (80, 20));
    wait_until(&mut vcx, window, |_, _| !resizes(&after).is_empty());
    let (cols, rows) = resizes(&after)[0];
    assert!(cols < resizes(&before)[0].0, "{cols} columns now");

    core.resize_remote_terminal(cols, rows);
    wait_until(&mut vcx, window, |browser, cx| {
        let view = browser.terminals[&pane].read(cx).terminal_view().unwrap();
        let size = view.read(cx).screen_size();
        size.is_some_and(|(at, _)| u64::from(at) == cols)
    });
    focus_terminal_pane(window, &mut vcx, &pane);
    vcx.simulate_keystrokes("shift-home");
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");
    assert_eq!(resizes(&after), [(cols, rows)], "once");
    close_browser(window, &mut vcx);
}

/// Core opens a terminal at the size it is asked for, has the program draw at
/// it and sends that screen. A pane that opens again asks for the size its last
/// session had: at another one the program is drawn anew twice, and the lines
/// above its screen wrap elsewhere.
#[gpui::test]
fn a_pane_that_opens_again_asks_for_the_size_its_last_session_had(cx: &mut TestAppContext) {
    let core = FakeCore::start("same-size");
    route_default_core(&core);
    place_worker(&core, "other-machine", "busy");
    core.enable_remote_terminal("worker", "type", 100, 30, b"FIRST_SCREEN".to_vec());
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let pane = open_worker(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "FIRST_SCREEN");

    // The next program is drawn in the same pane.
    for (reason, next) in [
        ("connection_lost", "SECOND_SCREEN"),
        ("process_exited", "NEXT_PROGRAM"),
    ] {
        core.enable_remote_terminal("worker", "type", 100, 30, next.into());
        end_session(window, &mut vcx, &pane, || {
            core.end_remote_terminal(reason);
        });
        wait_for_terminal_text(window, &mut vcx, &pane, next);
        assert_eq!(asked_size(&core), (100, 30), "after {reason}");
    }
    close_browser(window, &mut vcx);
}
