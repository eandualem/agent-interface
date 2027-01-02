//! First run on a computer without a profile, over a fake `agent-interface`
//! that notes each setup request, and a served profile it may join.

use super::super::*;
use crate::desktop::{
    Browser,
    scenarios::{
        LibraryShellGuard, close_browser, open_browser, reload_layout, route_default_core,
        select_all_chord, wait_for_save, wait_until,
    },
    tests::{FakeCore, FakeReply, allow_external_wakes, write_test_script},
};
use gpui::{Modifiers, TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc};

mod existing;
mod first_bind;
mod guide_keys;
#[cfg(debug_assertions)]
mod home_moves;
mod keys;
mod name_keys;
mod pages;
mod path;
mod sandbox;
mod sign_in;
mod stopped;
mod upgrade;

/// This computer: its Core, and the profile Core serves here once joined.
struct Machine {
    dir: tempfile::TempDir,
    team: FakeCore,
    core: PathBuf,
    /// Its service's socket, which takes a connection and says nothing. Where a
    /// join can't be followed the page asks again by itself, from a thread and at
    /// any moment, so no test could count what a key sends.
    _quiet: std::os::unix::net::UnixListener,
}

impl Machine {
    /// One whose service doesn't run, as on a fresh computer.
    fn fresh() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let team = FakeCore::start("team");
        route_default_core(&team);
        let root = dir.path().display();
        let core = write_test_script(
            dir.path(),
            "agent-interface",
            &format!(
                r#"#!/bin/sh
cd '{root}' || exit 9
case "$1 $2" in
  '--version ') cat version 2>/dev/null || echo 'agent-interface 0.5.9' ;;
  'upgrade --machine')
    [ "$3 $4" = '--status --json' ] && cat upgrade || exit 1
    [ ! -e rollback ] || mv rollback version
    ;;
  'profiles list') cat list 2>/dev/null || exit 3 ;;
  'runtimes --json') cat runtimes.json 2>/dev/null || exit 1 ;;
  'profiles show') [ ! -e lookups ] || echo asked >> lookups; [ -e list ] || exit 3; cat "show-$5" 2>/dev/null || exit 1 ;;
  'service restart') echo asked >> restarts; exit 1 ;;
  'sandbox check') echo asked >> checks; cat sandbox.json 2>/dev/null || exit 1 ;;
  'setup --file')
    cat "$3" >> sent; echo >> sent
    id=$(sed 's/.*"request_id":"\([0-9a-f]*\)".*/\1/' "$3")
    action=$(sed 's/.*"action":"\([a-z_]*\)".*/\1/' "$3")
    case "$action" in
      initialize|join_profile|start_service)
        if [ -e needs ] && ! command -v "$(cat needs)" > /dev/null; then
          sed "s/__ID__/$id/; s/__ACTION__/$action/" refusal | tee -a refused
          exit 3
        fi
        ;;
    esac
    [ -e "$action.answer" ] || exit 1
    [ -e "$action.list" ] && cp "$action.list" list
    sed "s/__ID__/$id/g" "$action.answer"; echo
    exit "$(cat "$action.exit")"
    ;;
  *) exit 1 ;;
esac
"#
            ),
        );
        let service = dir.path().join("service");
        std::fs::create_dir(&service).unwrap();
        let quiet = agent_interface_test_support::unix_http::bind_private(&service, "service.sock");
        let (_, _quiet) = quiet.unwrap();
        Self {
            dir,
            team,
            core,
            _quiet,
        }
    }

    fn write(&self, name: &str, body: &str) {
        std::fs::write(self.dir.path().join(name), body).unwrap();
    }

    /// The service runs and lists `profiles`.
    fn lists(&self, profiles: &[Value]) {
        for entry in profiles {
            let id = entry["profile_id"].as_str().unwrap();
            self.write(&format!("show-{id}"), &entry.to_string());
        }
        self.write("list", &json!({ "profiles": profiles }).to_string());
    }

    /// The team's profile as this computer's Core lists it; `home` says whether
    /// this computer is its home, and an older Core says nothing.
    fn team(&self, home: Option<bool>) -> Value {
        self.served_by(&self.team, home)
    }

    /// The same of the profile that `core` serves.
    fn served_by(&self, core: &FakeCore, home: Option<bool>) -> Value {
        let mut entry = core.identity_json();
        entry["state"] = json!("serving");
        entry["socket"] = json!(core.socket_path());
        entry["tmux_socket"] = json!(self.dir.path().join("tmux.sock"));
        entry["credential_reference"] = json!({"type": "socket"});
        match home {
            Some(home) => entry["home"] = json!(home),
            None => drop(entry.as_object_mut().unwrap().remove("home")),
        }
        entry
    }

    /// Setup answers `action` so.
    fn answers(&self, action: &str, exit: i32, (status, code, retry): Answer, data: &Value) {
        let line = json!({
            "schema_version": 4, "request_id": "__ID__", "seq": 3, "type": "result",
            "action": action, "status": status, "code": code,
            "message": format!("Core says {code}"), "data": data,
            "completed_steps": ["preflight"], "retry": retry,
        });
        self.write(&format!("{action}.answer"), &line.to_string());
        self.write(&format!("{action}.exit"), &exit.to_string());
    }

    /// A join succeeds, and Core then lists `after`. `served` says whether the
    /// answer names the profile as served here.
    fn joins(&self, served: bool, after: &[Value]) {
        let mut profile = self.team(Some(false));
        profile.as_object_mut().unwrap().remove("state");
        let data = json!({
            "core_dir": self.dir.path(), "service_state": "running", "health": "healthy",
            "profile": if served { profile } else { Value::Null },
        });
        self.answers("join_profile", 0, ("completed", "joined", "none"), &data);
        self.lists_after("join_profile", after);
    }

    /// Once `action` was answered, the service runs and lists `profiles`.
    fn lists_after(&self, action: &str, profiles: &[Value]) {
        for entry in profiles {
            let id = entry["profile_id"].as_str().unwrap();
            self.write(&format!("show-{id}"), &entry.to_string());
        }
        let list = json!({ "profiles": profiles }).to_string();
        self.write(&format!("{action}.list"), &list);
    }

    /// Core starts its service, which then lists `profiles`.
    fn starts(&self, profiles: &[Value]) {
        let running = ("completed", "service_running", "none");
        self.answers("start_service", 0, running, &json!({}));
        self.lists_after("start_service", profiles);
    }

    /// What first run finds here now.
    fn probe(&self) -> Probe {
        let found = vec![
            ("git", PathBuf::from("/usr/bin/git")),
            ("agent-interface", self.core.clone()),
        ];
        let tmux = Some(PathBuf::from("/usr/bin/tmux"));
        let home = self.dir.path().join("home");
        let (_, path_env) = probe::path_lookup("/usr/bin:/bin", Some(&home), None);
        let mut probe = Probe::for_test(path_env, found, tmux, Core::NotSetUp);
        probe.core_dir = Some(self.dir.path().join("service"));
        probe.ask();
        probe
    }

    /// The setup requests sent, in order.
    fn sent(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir.path().join("sent"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn actions(&self) -> Vec<String> {
        let action = |sent: &Value| sent["action"].as_str().unwrap().to_owned();
        self.sent().iter().map(action).collect()
    }
}

type Answer<'a> = (&'a str, &'a str, &'a str);

/// First run over a new library, on `machine`.
fn first_run_on(
    machine: &Machine,
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, WindowHandle<Browser>, VisualTestContext) {
    let library = tempfile::tempdir().unwrap();
    let source = Err("no standalone tmux source".into());
    let (window, mut vcx) = open_browser(Some(library.path().to_owned()), source, None, cx);
    // Its end makes the first tab, so the library has to be read by then.
    wait_until(&mut vcx, window, |browser, _| browser.layout.is_some());
    let probe = machine.probe();
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.keep_lost_focus(window, cx);
            browser.start_onboarding_with_probe(probe, true, window, cx)
        })
        .unwrap();
    settle(&mut vcx);
    (library, window, vcx)
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.refresh().unwrap();
    }
}

/// Draw first run's fade until it is over. Each round updates the window: a
/// refresh alone is only queued, and nothing else draws an idle test window.
#[track_caller]
fn first_run_ends(window: WindowHandle<Browser>, cx: &mut VisualTestContext) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let over = window.update(cx, |browser, window, _| {
            window.refresh();
            browser.onboarding.is_none()
        });
        cx.run_until_parked();
        if over.unwrap() {
            return;
        }
        assert!(Instant::now() < deadline, "first run did not end");
        std::thread::yield_now();
    }
}

fn shows(selector: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds(selector).is_some()
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let at = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(at, Modifiers::default());
    settle(cx);
}

/// The question, and none of the screens it leads to.
fn assert_asked(cx: &mut VisualTestContext) {
    assert!(shows("first-new", cx) && shows("first-join", cx));
    assert!(!shows("profile-flow-continue", cx) && !shows("join-folder", cx));
}

/// Paste a code on the Join page, with the profile's work in `folder`.
fn fill(folder: &std::path::Path, cx: &mut VisualTestContext) {
    cx.simulate_input(&"e".repeat(400));
    click("join-folder", cx);
    cx.simulate_keystrokes(select_all_chord());
    cx.simulate_input(folder.to_str().unwrap());
    settle(cx);
}

#[gpui::test]
fn joining_makes_no_profile_and_opens_the_joined_one_in_the_starting_workspace(
    cx: &mut TestAppContext,
) {
    // Core names the profile it serves here, or only joined it.
    for served in [true, false] {
        let machine = Machine::fresh();
        machine.joins(served, &[machine.team(Some(false))]);
        let (library, window, mut vcx) = first_run_on(&machine, cx);
        let cx = &mut vcx;
        assert_asked(cx);
        click("first-join", cx);
        assert!(shows("join-folder", cx) && !shows("first-new", cx));

        // Without a folder nothing is sent.
        fill(std::path::Path::new(" "), cx);
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert!(machine.sent().is_empty());

        let folder = machine.dir.path().join("work/team");
        cx.simulate_keystrokes(select_all_chord());
        cx.simulate_input(folder.to_str().unwrap());
        cx.simulate_keystrokes("enter");
        first_run_ends(window, cx);

        let sent = machine.sent();
        assert_eq!(machine.actions(), ["join_profile"], "served: {served}");
        assert_eq!(sent[0]["join"]["root"], json!(folder));
        // Saved, so it is there after a restart too, with nothing opened in it.
        let saved = reload_layout(library.path());
        let [only] = saved.workspaces.as_slice() else {
            panic!("another workspace was made");
        };
        assert_eq!(only.profile_id.as_deref(), Some("profile-team"));
        assert_eq!(only.name, "team");
        assert!(only.tabs.is_empty());
        close_browser(window, cx);
    }
}

/// Joined over a new library, with `meanwhile` done to the window before the
/// join is sent.
fn joined_over_a_library(
    machine: &Machine,
    meanwhile: impl FnOnce(&std::path::Path, &mut Browser),
    cx: &mut TestAppContext,
) -> (tempfile::TempDir, WindowHandle<Browser>, VisualTestContext) {
    machine.joins(true, &[machine.team(Some(false))]);
    let (library, window, mut vcx) = first_run_on(machine, cx);
    click("first-join", &mut vcx);
    fill(&machine.dir.path().join("work"), &mut vcx);
    window
        .update(&mut vcx, |browser, _, _| meanwhile(library.path(), browser))
        .unwrap();
    vcx.simulate_keystrokes("enter");
    (library, window, vcx)
}

#[gpui::test]
fn a_join_that_ends_before_the_library_is_read_still_takes_the_starting_workspace(
    cx: &mut TestAppContext,
) {
    let machine = Machine::fresh();
    let mut layout = None;
    let read = |_: &std::path::Path, browser: &mut Browser| layout = browser.layout.take();
    let (library, window, mut vcx) = joined_over_a_library(&machine, read, cx);
    let cx = &mut vcx;
    wait_until(cx, window, |browser, _| browser.first_bind.is_some());
    settle(cx);
    window
        .update(cx, |browser, _, cx| {
            let (view, _) = browser.onboarding.as_ref().expect("first run waits");
            assert!(view.read(cx).reveal().is_none());
            browser.layout = layout;
            cx.notify();
        })
        .unwrap();
    first_run_ends(window, cx);
    let saved = reload_layout(library.path());
    assert_eq!(saved.workspaces.len(), 1);
    assert_eq!(
        saved.workspaces[0].profile_id.as_deref(),
        Some("profile-team")
    );
    close_browser(window, cx);
}

#[gpui::test]
fn a_workspace_that_cannot_be_saved_keeps_first_run_until_it_is(cx: &mut TestAppContext) {
    use std::{fs::Permissions, os::unix::fs::PermissionsExt};
    let allow = |library: &std::path::Path, folder: u32, file: u32| {
        let set = |path: &std::path::Path, mode| {
            std::fs::set_permissions(path, Permissions::from_mode(mode)).unwrap()
        };
        set(&library.join("layouts.db"), file);
        set(library, folder);
    };
    let machine = Machine::fresh();
    let read_only = |library: &std::path::Path, _: &mut Browser| allow(library, 0o500, 0o400);
    let (library, window, mut vcx) = joined_over_a_library(&machine, read_only, cx);
    let cx = &mut vcx;
    let view = window.read_with(cx, |browser, _| {
        browser.onboarding.as_ref().unwrap().0.clone()
    });
    let view = view.unwrap();
    wait_until(cx, window, |_, cx| {
        matches!(view.read(cx).service, Service::Failed(_))
    });
    settle(cx);
    assert_not_reached(&view, cx);
    view.read_with(cx, |view, _| {
        assert!(view.reveal().is_none());
        assert_eq!(view.resume.as_deref(), Some("profile-team"));
    });

    allow(library.path(), 0o700, 0o600);
    assert!(
        reload_layout(library.path()).workspaces[0]
            .profile_id
            .is_none()
    );
    try_again(&view, &machine, cx);
    first_run_ends(window, cx);
    let saved = reload_layout(library.path());
    assert_eq!(saved.workspaces.len(), 1);
    assert_eq!(
        saved.workspaces[0].profile_id.as_deref(),
        Some("profile-team")
    );
    close_browser(window, cx);
}

#[gpui::test]
fn what_first_run_waits_to_say_is_read_before_the_profile_opens(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.write("sandbox.json", &sandbox::lacks().to_string());
    let (_view, bound, cx) = alone(&machine, None, cx);
    sandbox::joins(&machine, cx);
    assert!(shows("join-go-on", cx));
    // Nothing leaves it but its button; a restart carries on with the profile.
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(shows("join-go-on", cx) && bound.borrow().is_empty());
    let saved = Settings::current().setup_profile;
    assert_eq!(saved.as_deref(), Some("profile-team"));

    click("join-go-on", cx);
    assert_eq!(*bound.borrow(), ["profile-team"]);
}

#[gpui::test]
fn a_new_profile_sends_what_it_always_sent_and_back_asks_again_until_then(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[]);
    let data = json!({});
    machine.answers(
        "initialize",
        1,
        ("failed", "database_unavailable", "none"),
        &data,
    );
    let (_library, window, mut vcx) = first_run_on(&machine, cx);
    let cx = &mut vcx;
    assert_asked(cx);

    // Enter takes the first, and Back returns while nothing was sent.
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(shows("profile-flow-continue", cx) && !shows("first-join", cx));
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert_asked(cx);
    click("first-join", cx);
    assert!(shows("join-folder", cx));
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert_asked(cx);
    click("first-new", cx);
    click("first-back", cx);
    assert_asked(cx);
    assert!(machine.sent().is_empty());

    click("first-new", cx);
    cx.simulate_keystrokes("enter");
    wait_until(cx, window, |_, _| !machine.sent().is_empty());
    settle(cx);
    let sent = machine.sent();
    assert_eq!(
        sent,
        [json!({
            "schema_version": 4, "request_id": sent[0]["request_id"], "action": "initialize",
            "profile_name": "Personal", "service": "user", "starter_profile": "core-v1",
        })]
    );

    // Core was asked: the way back is gone.
    assert!(!shows("first-back", cx));
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(shows("profile-flow-continue", cx) && !shows("first-join", cx));
    close_browser(window, cx);
}

#[gpui::test]
fn enter_held_on_the_question_does_not_name_the_new_profile_too(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[]);
    let failed = ("failed", "database_unavailable", "none");
    machine.answers("initialize", 1, failed, &json!({}));
    let (_view, _bound, cx) = alone(&machine, None, cx);
    assert_asked(cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(shows("profile-flow-continue", cx));

    // The same press goes on: nothing is sent, and Back is still there.
    for _ in 0..3 {
        cx.simulate_event(KeyDownEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
            is_held: true,
            prefer_character_input: false,
        });
        settle(cx);
    }
    assert!(machine.sent().is_empty());
    assert!(shows("first-back", cx));

    // Pressed anew, it is Continue.
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_eq!(machine.actions(), ["initialize"]);
}

/// Whether first run left a terminal in the workspace, or the New pane page.
fn first_pane_runs_a_terminal(window: WindowHandle<Browser>, cx: &mut VisualTestContext) -> bool {
    wait_for_save(window, cx);
    let runs = |browser: &Browser, _: &gpui::App| {
        let layout = browser.layout.as_ref().unwrap();
        layout.model().pane().unwrap().runs_terminal()
    };
    window.read_with(cx, runs).unwrap()
}

/// The new profile's one way out says Skip for now, and Continue with terminals
/// once setup failed: only the second asks for a terminal.
#[gpui::test]
fn the_way_out_of_a_new_profile_opens_a_terminal_only_once_setup_failed(cx: &mut TestAppContext) {
    for failed in [false, true] {
        leave_name(failed, |cx| click("terminals-only", cx), cx);
    }
}

fn leave_name(failed: bool, exit: impl FnOnce(&mut VisualTestContext), cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[]);
    let answer = ("failed", "database_unavailable", "none");
    machine.answers("initialize", 1, answer, &json!({}));
    let (library, window, mut vcx) = first_run_on(&machine, cx);
    let _shells = LibraryShellGuard::new(library.path().to_owned());
    let cx = &mut vcx;
    keys::press("enter", cx);
    if failed {
        keys::press("enter", cx);
        wait_until(cx, window, |_, _| !machine.sent().is_empty());
        settle(cx);
    }
    // Past Add (when offered), Continue or Try again and, after a failure, the
    // Copy of its reason to the way out.
    let add = usize::from(shows("git-add", cx));
    keys::tabs(2 + add + usize::from(failed), cx);
    keys::held("enter", cx);
    let expected = vec!["initialize"; usize::from(failed)];
    assert_eq!(machine.actions(), expected);
    assert!(shows("terminals-only", cx));
    exit(cx);
    assert_eq!(machine.actions(), expected);
    first_run_ends(window, cx);
    assert_eq!(first_pane_runs_a_terminal(window, cx), failed);
    close_browser(window, cx);
}

#[gpui::test]
fn skipping_the_question_sends_nothing_and_leaves_the_workspace_as_it_is(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (library, window, mut vcx) = first_run_on(&machine, cx);
    let cx = &mut vcx;
    click("first-skip", cx);
    first_run_ends(window, cx);
    assert!(machine.sent().is_empty());
    assert!(!first_pane_runs_a_terminal(window, cx));
    assert!(
        reload_layout(library.path()).workspaces[0]
            .profile_id
            .is_none()
    );
    close_browser(window, cx);
}

/// First run by itself, on `machine`, for the default library.
fn alone<'a>(
    machine: &Machine,
    saved: Option<&str>,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Onboarding>,
    Rc<RefCell<Vec<String>>>,
    &'a mut VisualTestContext,
) {
    finds(machine.probe(), saved, cx)
}

/// The same, where its first check found `probe`.
fn finds<'a>(
    probe: Probe,
    saved: Option<&str>,
    cx: &'a mut TestAppContext,
) -> (
    Entity<Onboarding>,
    Rc<RefCell<Vec<String>>>,
    &'a mut VisualTestContext,
) {
    allow_external_wakes(cx);
    let preferences = Settings {
        intro_seen: true,
        setup_profile: saved.map(Into::into),
        ..Settings::default()
    };
    preferences.apply();
    let (view, cx) = cx.add_window_view(|_, cx| Onboarding::for_test(&preferences, true, cx));
    // It has the keys as it opens, and the window gives them back when what had
    // them goes: as `new` and the app's own window do.
    view.update_in(cx, |view, window, cx| {
        window.focus(&view.focus, cx);
        cx.on_focus_lost(window, |_, window, cx| {
            if let Some(focus) = window.focus_lost_restore_target(cx) {
                window.focus(&focus, cx);
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            }
        })
        .detach();
    });
    let bound = Rc::new(RefCell::new(Vec::new()));
    let seen = bound.clone();
    cx.update(|_, cx| {
        cx.subscribe(&view, move |_, event, _| {
            if let Event::Bind(bind) = event {
                seen.borrow_mut().push(bind.item.profile_id.clone());
            }
        })
        .detach()
    });
    view.update(cx, |view, cx| view.apply_probe(probe, cx));
    settle(cx);
    (view, bound, cx)
}

#[gpui::test]
fn a_join_cut_off_before_its_workspace_was_saved_goes_on_without_a_guide(cx: &mut TestAppContext) {
    // The app closed after it saved the profile, or before it heard of it.
    for saved in [Some("profile-team"), None] {
        let machine = Machine::fresh();
        machine.lists(&[machine.team(Some(false))]);
        let (view, bound, cx) = alone(&machine, saved, cx);
        assert_eq!(*bound.borrow(), ["profile-team"], "saved: {saved:?}");
        assert!(!shows("first-join", cx) && !shows("profile-flow-continue", cx));
        view.read_with(cx, |view, _| {
            assert!(view.flow.is_none(), "saved: {saved:?}");
            // Until the workspace is saved, closing now carries on with it.
            assert!(view.reveal().is_none());
        });
        let now = Settings::current();
        assert_eq!(now.setup_profile.as_deref(), Some("profile-team"));
        assert!(!now.setup_done);
        assert!(machine.sent().is_empty());
    }
}

/// First run says why the joined profile can't be opened, with both ways on, and
/// neither asks again nor names a new one.
fn assert_not_reached(view: &Entity<Onboarding>, cx: &mut VisualTestContext) {
    assert!(shows("joined-again", cx) && shows("joined-terminals", cx));
    assert!(!shows("first-join", cx) && !shows("profile-flow-continue", cx));
    view.read_with(cx, |view, _| {
        assert!(matches!(view.service, Service::Failed(_)));
    });
}

/// The profile whose guide first run shows.
fn guide(view: &Entity<Onboarding>, cx: &mut VisualTestContext) -> Option<String> {
    view.read_with(cx, |view, cx| {
        let flow = view.flow.as_ref();
        flow.and_then(|(flow, _)| flow.read(cx).connected_profile().map(str::to_owned))
    })
}

/// The line of the screen that says agents can't start, where that shows.
fn line(view: &Entity<Onboarding>, cx: &mut VisualTestContext) -> Option<String> {
    view.update(cx, |view, cx| match view.needs_screen() {
        Some(NeedsScreen::ServiceFailed { .. }) => {
            view.needs(cx).map(|(_, line, _)| line.to_string())
        }
        _ => None,
    })
}

/// Try again, which finds `machine` as it is now.
fn try_again(view: &Entity<Onboarding>, machine: &Machine, cx: &mut VisualTestContext) {
    let probe = machine.probe();
    view.update(cx, |view, cx| {
        // The check asked for is this one, not one of the test's computer.
        view.checking = true;
        view.apply_choice(NeedsChoice::RetryService, cx);
        view.recheck = false;
        view.apply_probe(probe, cx);
    });
    settle(cx);
}

#[gpui::test]
fn a_joined_profile_that_does_not_answer_is_said_with_a_way_on(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let away = || {
        // Its home is away, so nothing of the profile can be read.
        machine.team.unroute("GET", "/api/agents");
        machine.team(Some(false))
    };
    let state = |state: &str, code: &str| {
        json!({
            "state": state, "profile_id": "profile-team", "display_name": "team",
            "code": code, "reason": "It isn't served here.", "home": false,
        })
    };
    let (failed, locked) = (
        state("failed", "start_failed"),
        state("inactive", "pro_required"),
    );
    for (entry, saved) in [
        (away(), Some("profile-team")),
        (away(), None),
        (failed, None),
        (locked, None),
    ] {
        machine.lists(&[entry]);
        machine.team.unroute("GET", "/api/agents");
        let (view, bound, cx) = alone(&machine, saved, cx);
        assert!(bound.borrow().is_empty());
        assert_not_reached(&view, cx);

        // It is served, and its home is back.
        machine.lists(&[machine.team(Some(false))]);
        let agents = FakeReply::ok(json!({ "items": [], "total": 0 }));
        machine.team.route("GET", "/api/agents", agents);
        try_again(&view, &machine, cx);
        assert_eq!(*bound.borrow(), ["profile-team"]);
        assert!(machine.sent().is_empty());
    }
}

#[gpui::test]
fn a_profile_that_answers_after_first_run_was_left_brings_nothing_back(cx: &mut TestAppContext) {
    // The profile looked up, or the check of the computer, ends after the
    // person went on with terminals, as from the screen for a missing Git.
    let mut brought_back = Vec::new();
    for late in ["the answer", "the check"] {
        let machine = Machine::fresh();
        let (view, bound, cx) = alone(&machine, None, cx);
        assert_asked(cx);
        machine.lists(&[machine.team(Some(false))]);
        let probe = machine.probe();
        view.update(cx, |view, cx| {
            view.service = Service::Checking;
            if late == "the answer" {
                view.keep_joined("profile-team");
                view.start_service(cx);
                view.apply_choice(NeedsChoice::ContinueWithTerminals, cx);
            } else {
                (view.way, view.asked) = (None, false);
                view.apply_choice(NeedsChoice::ContinueWithTerminals, cx);
                view.apply_probe(probe, cx);
            }
        });
        settle(cx);
        let now = Settings::current();
        assert!(now.setup_done);
        if now.setup_profile.is_some() || !bound.borrow().is_empty() {
            brought_back.push(late);
        }
    }
    assert!(brought_back.is_empty(), "{brought_back:?}");
}

/// Terminals are a way past a missing Git, not past it for good: what Settings
/// offers for a computer without a profile asks for it again.
#[gpui::test]
fn setup_from_settings_offers_git_again_after_terminals(cx: &mut TestAppContext) {
    let seen = Settings {
        intro_seen: true,
        ..Settings::default()
    };
    seen.apply();
    let machine = Machine::fresh();
    let core = vec![("agent-interface", machine.core.clone())];
    let tmux = Some(PathBuf::from("/usr/bin/tmux"));
    let no_git = Probe::for_test("/usr/bin:/bin", core, tmux, Core::NotSetUp);
    *probe::FOUND.lock().unwrap() = Some(no_git.clone());
    let library = tempfile::tempdir().unwrap();
    let _shells = LibraryShellGuard::new(library.path().to_owned());
    let source = Err("no standalone tmux source".into());
    let (window, mut vcx) = open_browser(Some(library.path().to_owned()), source, None, cx);
    let cx = &mut vcx;
    window
        .update(cx, |browser, window, cx| {
            browser.start_onboarding_with_probe(no_git, true, window, cx)
        })
        .unwrap();
    settle(cx);
    assert!(shows("install-missing", cx));
    click("terminals-only", cx);
    first_run_ends(window, cx);

    window
        .update(cx, |browser, window, cx| {
            browser.start_core_recovery(window, cx)
        })
        .unwrap();
    wait_until(cx, window, |browser, cx| {
        let setup = browser.onboarding.as_ref();
        setup.is_some_and(|(view, _)| view.read(cx).needs_screen().is_some())
    });
    settle(cx);
    assert!(shows("install-missing", cx) && shows("terminals-only", cx));
    close_browser(window, cx);
}

/// Nothing failed where Core's service doesn't run, as after Continue with
/// terminals: New workspace leads to its setup, as Settings does.
#[gpui::test]
fn new_workspace_leads_to_the_setup_of_a_core_that_does_not_run(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let core = vec![("agent-interface", machine.core.clone())];
    let tmux = Some(PathBuf::from("/usr/bin/tmux"));
    let no_git = Probe::for_test("/usr/bin:/bin", core, tmux, Core::NotSetUp);
    *probe::FOUND.lock().unwrap() = Some(no_git.clone());
    let library = tempfile::tempdir().unwrap();
    let source = Err("no standalone tmux source".into());
    let directory = Some(library.path().to_owned());
    let (window, mut vcx) = open_browser(directory, source, no_git.client(), cx);
    let cx = &mut vcx;
    wait_until(cx, window, |browser, _| {
        !browser.loading && browser.layout.is_some()
    });
    window
        .update(cx, |browser, window, cx| {
            browser.begin_workspace(window, cx)
        })
        .unwrap();
    wait_until(cx, window, |browser, _| browser.profile_picker.is_some());
    settle(cx);
    assert!(shows("profiles-refresh", cx));

    click("profiles-set-up-core", cx);
    wait_until(cx, window, |browser, cx| {
        let setup = browser.onboarding.as_ref();
        setup.is_some_and(|(view, _)| view.read(cx).needs_screen().is_some())
    });
    settle(cx);
    assert!(shows("install-missing", cx) && !shows("profiles-refresh", cx));
    close_browser(window, cx);
}

#[gpui::test]
fn a_guide_whose_profile_was_removed_gives_way_to_the_question(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[machine.team(Some(true))]);
    let (view, bound, cx) = alone(&machine, Some("profile-team"), cx);
    view.update(cx, |view, cx| view.profile_removed("another", cx));
    settle(cx);
    assert_eq!(guide(&view, cx).as_deref(), Some("profile-team"));
    view.update(cx, |view, cx| view.profile_removed("profile-team", cx));
    settle(cx);
    assert_asked(cx);
    assert!(guide(&view, cx).is_none() && machine.sent().is_empty());

    // So does the screen that says it couldn't be carried on with.
    view.update(cx, |view, cx| {
        (view.way, view.resume) = (None, Some("profile-team".into()));
        view.service = Service::Failed("It doesn't answer.".into());
        cx.notify();
    });
    settle(cx);
    assert!(!shows("first-new", cx));
    view.update(cx, |view, cx| view.profile_removed("profile-team", cx));
    settle(cx);
    assert_asked(cx);

    // An answer about it that comes after that changes nothing: it isn't bound
    // again, as its guide did above.
    bound.borrow_mut().clear();
    machine.lists(&[machine.team(Some(false))]);
    view.update(cx, |view, cx| {
        (view.way, view.resume) = (None, Some("profile-team".into()));
        (view.service, view.repaired) = (Service::Checking, false);
        view.start_service(cx);
        assert!(view.service == Service::Starting);
        view.profile_removed("profile-team", cx);
    });
    settle(cx);
    assert_asked(cx);
    assert!(bound.borrow().is_empty());
    view.read_with(cx, |view, _| assert!(view.resume.is_none()));
}

/// The answer after a removal is not taken for the profile that is gone.
#[gpui::test]
fn a_new_profile_after_a_removal_does_not_go_on_with_the_removed_one(cx: &mut TestAppContext) {
    for home in [true, false] {
        let machine = Machine::fresh();
        machine.lists(&[machine.team(Some(home))]);
        let (view, _bound, cx) = alone(&machine, Some("profile-team"), cx);
        machine.lists(&[]);
        view.update(cx, |view, cx| view.profile_removed("profile-team", cx));
        settle(cx);
        assert_asked(cx);

        click("first-new", cx);
        let resumed = view.read_with(cx, |view, _| view.resume.clone());
        assert_eq!(resumed, None, "home: {home}");
        assert!(shows("profile-flow-continue", cx), "home: {home}");
        assert!(shows("first-back", cx), "home: {home}");
        assert!(machine.sent().is_empty(), "home: {home}");
    }
}

/// Nothing still under way for a profile covers the question once it was removed.
#[gpui::test]
fn what_is_late_about_a_removed_profile_changes_nothing(cx: &mut TestAppContext) {
    // Its workspace was still to be saved, or its guide's pane didn't open, or
    // opens only now.
    let mut covered = Vec::new();
    for under_way in ["the workspace", "the pane", "the late pane"] {
        let machine = Machine::fresh();
        machine.lists(&[machine.team(Some(under_way != "the workspace"))]);
        let (view, _bound, cx) = alone(&machine, Some("profile-team"), cx);
        view.update(cx, |view, cx| {
            if under_way != "the workspace" {
                let open = Open::Agent {
                    profile_id: "profile-team".into(),
                    name: "orchestrator".into(),
                };
                let failed = (under_way == "the pane").then_some("It could not be reached.");
                view.opening = Some((open, failed));
            }
            view.profile_removed("profile-team", cx);
            if under_way == "the late pane" {
                view.opened(Ok(()), cx);
            }
        });
        cx.executor().advance_clock(SERVICE_WAIT * 2);
        settle(cx);
        let left = view.read_with(cx, |view, _| view.reveal().is_some());
        if left || !shows("first-new", cx) {
            covered.push(under_way);
        }
    }
    assert!(covered.is_empty(), "{covered:?}");
}

/// Another was joined before the start for the removed one was answered.
#[gpui::test]
fn an_answer_about_a_removed_profile_is_not_taken_for_the_next(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (view, bound, cx) = alone(&machine, None, cx);
    machine.lists(&[machine.team(Some(false))]);
    let probe = machine.probe();
    view.update(cx, |view, cx| {
        (view.way, view.probe) = (None, Some(probe));
        view.resume = Some("profile-gone".into());
        view.service = Service::Checking;
        view.start_service(cx);
        assert!(view.service == Service::Starting);
        view.profile_removed("profile-gone", cx);
        let joined = crate::desktop::profile_join::Joined {
            profile: Some("profile-team".into()),
            name: "team".into(),
            stay: false,
        };
        view.has_joined(&joined, cx);
    });
    settle(cx);
    assert_eq!(*bound.borrow(), ["profile-team"]);
    view.read_with(cx, |view, _| {
        assert_eq!(view.resume.as_deref(), Some("profile-team"));
    });
    let now = Settings::current();
    assert_eq!(now.setup_profile.as_deref(), Some("profile-team"));
}

#[gpui::test]
fn a_joined_profile_removed_before_the_library_is_read_gets_no_workspace(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let mut layout = None;
    let read = |_: &std::path::Path, browser: &mut Browser| layout = browser.layout.take();
    let (library, window, mut vcx) = joined_over_a_library(&machine, read, cx);
    let cx = &mut vcx;
    wait_until(cx, window, |browser, _| browser.first_bind.is_some());
    let before = reload_layout(library.path());
    // Not from within the window, which it has to reach.
    TestAppContext::update(cx, |cx| {
        crate::desktop::workspace_profiles::profile_removed("profile-team", cx)
    });
    window
        .update(cx, |browser, _, cx| {
            browser.layout = layout;
            cx.notify();
        })
        .unwrap();
    settle(cx);
    assert_asked(cx);
    wait_until(cx, window, |browser, _| !browser.saving);
    let now = reload_layout(library.path());
    assert_eq!(now.workspaces.len(), 1);
    assert_eq!(now.workspaces[0].name, before.workspaces[0].name);
    assert!(now.workspaces[0].profile_id.is_none());
    close_browser(window, cx);
}

/// The workspace a removed profile left can't take the joined one: first run
/// says so at once, and Try again puts it there.
#[gpui::test]
fn a_workspace_left_that_is_not_bound_is_said_and_tried_again(cx: &mut TestAppContext) {
    for (why, said) in [
        ("no server", "tmux server could not be found"),
        ("a conflict", "changed meanwhile"),
    ] {
        let machine = Machine::fresh();
        let left = |library: &std::path::Path, browser: &mut Browser| {
            let model = browser.layout.as_mut().unwrap().model_mut();
            browser.unbound_workspace = Some(model.workspaces[0].id.clone());
            if why == "a conflict" {
                // Another window renamed it, which this one hasn't read.
                model.workspaces[0].name = "Ours".into();
                browser.source = Some(Ok(library.join("tmux")));
                browser.library = None;
                let mut store =
                    agent_interface_store::Store::open_existing_writable(library).unwrap();
                let mut base = store.load().unwrap();
                let mut theirs = base.model().clone();
                theirs.workspaces[0].name = "Theirs".into();
                assert!(!store.save(&mut base, &theirs).unwrap().conflict);
            }
        };
        let (library, window, mut vcx) = joined_over_a_library(&machine, left, cx);
        let cx = &mut vcx;
        let view = window.read_with(cx, |browser, _| {
            browser.onboarding.as_ref().unwrap().0.clone()
        });
        let view = view.unwrap();
        wait_until(
            cx,
            window,
            |_, cx| matches!(&view.read(cx).service, Service::Failed(reason) if reason.contains(said)),
        );
        settle(cx);
        assert_not_reached(&view, cx);
        assert!(
            reload_layout(library.path()).workspaces[0]
                .profile_id
                .is_none()
        );

        window
            .update(cx, |browser, _, _| {
                browser.source = Some(Ok(library.path().join("tmux")));
            })
            .unwrap();
        try_again(&view, &machine, cx);
        first_run_ends(window, cx);
        let saved = reload_layout(library.path());
        assert_eq!(saved.workspaces.len(), 1, "{why}");
        assert_eq!(
            saved.workspaces[0].profile_id.as_deref(),
            Some("profile-team"),
            "{why}"
        );
        close_browser(window, cx);
    }
}

#[gpui::test]
fn after_a_join_no_name_is_asked_for_whatever_core_lists(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    // Joined, but Core serves nothing here yet.
    machine.joins(false, &[]);
    let (view, bound, cx) = alone(&machine, None, cx);
    click("first-join", cx);
    fill(&machine.dir.path().join("work"), cx);
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert_not_reached(&view, cx);

    let other = json!({
        "state": "failed", "profile_id": "0a1b2c3d4e5f", "display_name": "Work", "home": true,
    });
    for list in [vec![], vec![other]] {
        machine.lists(&list);
        try_again(&view, &machine, cx);
        assert_not_reached(&view, cx);
    }
    assert!(bound.borrow().is_empty());
    assert_eq!(machine.actions(), ["join_profile"]);
}

#[gpui::test]
fn a_check_that_ends_late_leaves_the_question_and_the_join_page(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (view, _bound, cx) = alone(&machine, None, cx);
    assert_asked(cx);
    let late = |machine: &Machine, cx: &mut VisualTestContext| {
        let probe = machine.probe();
        view.update(cx, |view, cx| view.apply_probe(probe, cx));
        settle(cx);
    };
    // It finds a profile somebody made meanwhile.
    machine.lists(&[machine.team(Some(true))]);
    late(&machine, cx);
    assert_asked(cx);
    click("first-join", cx);
    late(&machine, cx);
    assert!(shows("join-folder", cx) && !shows("profile-flow-continue", cx));
}

/// First run goes on with the profile there is, as one cut off does: no name is
/// asked for, which Core would drop.
#[gpui::test]
fn a_computer_that_has_a_profile_is_not_asked(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    // The second is of a Core that doesn't say whose home it is.
    for home in [Some(true), None] {
        machine.lists(&[machine.team(home)]);
        let (view, bound, cx) = alone(&machine, None, cx);
        assert!(!shows("first-join", cx), "{home:?}");
        assert!(!shows("profile-flow-continue", cx), "{home:?}");
        assert_eq!(guide(&view, cx).as_deref(), Some("profile-team"));
        assert_eq!(*bound.borrow(), ["profile-team"], "{home:?}");
        // Nothing to go back to.
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert!(!shows("first-join", cx) && !shows("first-back", cx));
        assert!(guide(&view, cx).is_some());
    }
    // One that runs and lists none is asked.
    machine.lists(&[]);
    let (_view, _bound, cx) = alone(&machine, None, cx);
    assert_asked(cx);
    assert!(machine.sent().is_empty());
}

/// A profile of this computer that Core doesn't serve, and why if it says so.
fn unserved(id: &str, state: &str, reason: Option<&str>) -> Value {
    let code = match state {
        "inactive" => "pro_required",
        _ => "start_failed",
    };
    json!({
        "state": state, "profile_id": id, "display_name": "Work", "home": true,
        "code": code, "reason": reason,
    })
}

const WORK: &str = "0a1b2c3d4e5f";
const CANNOT_OPEN: &str = "Its database can't be opened.";

#[gpui::test]
fn a_profile_that_is_not_served_is_said_with_a_way_on_and_no_name(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    for (state, reason) in [("failed", Some(CANNOT_OPEN)), ("inactive", None)] {
        machine.lists(&[unserved(WORK, state, reason)]);
        let (_view, bound, cx) = alone(&machine, None, cx);
        assert!(!shows("first-join", cx), "{state}");
        assert!(!shows("profile-flow-continue", cx), "{state}");
        assert!(shows("service-again", cx) && shows("terminals-only", cx));
        assert!(bound.borrow().is_empty());
        // Another may be served the next time.
        assert_eq!(Settings::current().setup_profile, None, "{state}");
        assert!(machine.sent().is_empty());
    }
}

/// The service runs, so the line doesn't say that it couldn't be started.
#[gpui::test]
fn the_line_says_why_core_does_not_serve_the_profile(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let unsaid = "Agent Interface Core isn\u{2019}t serving this profile.";
    let (mut said, mut expected) = (Vec::new(), Vec::new());
    for (state, reason, why) in [
        ("failed", Some(CANNOT_OPEN), CANNOT_OPEN),
        ("failed", None, unsaid),
        ("failed", Some(""), unsaid),
    ] {
        machine.lists(&[unserved(WORK, state, reason)]);
        let (view, _bound, cx) = alone(&machine, Some(WORK), cx);
        said.push(line(&view, cx));
        expected.push(Some(why.to_owned()));
    }
    assert_eq!(said, expected);

    // The first and only profile was joined here. It is this computer's
    // main profile, and Core says it is locked.
    let mut joined = unserved(WORK, "inactive", None);
    joined["home"] = json!(false);
    machine.lists(&[joined]);
    let (view, _bound, cx) = alone(&machine, None, cx);
    assert_not_reached(&view, cx);
    assert_eq!(
        line(&view, cx).as_deref(),
        Some(
            "It can\u{2019}t be opened yet. This profile is locked without Pro. Nothing in it was deleted."
        )
    );
}

/// The one served, by the lowest ID, whatever the list's order. One this computer
/// only joined is no choice beside its own.
#[gpui::test]
fn of_several_profiles_first_run_goes_on_with_the_one_core_would_keep(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let able = FakeCore::start("able");
    route_default_core(&able);
    let own = machine.team(Some(true));
    for (list, chosen) in [
        (
            vec![own.clone(), machine.served_by(&able, Some(true))],
            "profile-able",
        ),
        (
            vec![unserved(WORK, "failed", None), own.clone()],
            "profile-team",
        ),
        (
            vec![machine.served_by(&able, Some(false)), own],
            "profile-team",
        ),
    ] {
        machine.lists(&list);
        let (view, bound, cx) = alone(&machine, None, cx);
        assert_eq!(*bound.borrow(), [chosen], "{list:?}");
        assert_eq!(guide(&view, cx).as_deref(), Some(chosen), "{list:?}");
    }
    // None is served.
    machine.lists(&[
        unserved("0b1b2c3d4e5f", "failed", Some("The second.")),
        unserved(WORK, "failed", Some("The first.")),
    ]);
    let (view, _bound, cx) = alone(&machine, None, cx);
    assert_eq!(line(&view, cx).as_deref(), Some("The first."));
}

/// But for the one a first run before this saved, which it stays with.
#[gpui::test]
fn try_again_goes_on_with_another_profile_served_by_then(cx: &mut TestAppContext) {
    for saved in [None, Some(WORK)] {
        let machine = Machine::fresh();
        let failed = unserved(WORK, "failed", Some(CANNOT_OPEN));
        machine.lists(std::slice::from_ref(&failed));
        let (view, bound, cx) = alone(&machine, saved, cx);
        assert!(shows("service-again", cx), "saved: {saved:?}");

        machine.lists(&[failed, machine.team(Some(true))]);
        try_again(&view, &machine, cx);
        assert_eq!(shows("service-again", cx), saved.is_some());
        let taken = guide(&view, cx);
        let expected = saved.is_none().then_some("profile-team");
        assert_eq!(taken.as_deref(), expected, "saved: {saved:?}");
        assert_eq!(bound.borrow().is_empty(), saved.is_some());
        assert!(machine.sent().is_empty());
    }
}

/// A check that ended late found it, and changed nothing until the click.
#[gpui::test]
fn a_new_profile_goes_on_with_one_found_meanwhile_unless_it_was_removed(cx: &mut TestAppContext) {
    for removed in [false, true] {
        let machine = Machine::fresh();
        let (view, _bound, cx) = alone(&machine, None, cx);
        machine.lists(&[machine.team(Some(true))]);
        let probe = machine.probe();
        view.update(cx, |view, cx| view.apply_probe(probe, cx));
        settle(cx);
        assert_asked(cx);
        if removed {
            machine.lists(&[]);
            view.update(cx, |view, cx| view.profile_removed("profile-team", cx));
            settle(cx);
            assert_asked(cx);
        }
        click("first-new", cx);
        assert_eq!(guide(&view, cx).is_some(), !removed, "removed: {removed}");
        assert_eq!(shows("profile-flow-continue", cx), removed);
        assert_eq!(shows("first-back", cx), removed);
        assert!(machine.sent().is_empty());
    }
}

/// Core runs and serves the one that is left.
#[gpui::test]
fn after_a_removal_a_new_profile_goes_on_with_the_one_left(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let able = FakeCore::start("able");
    route_default_core(&able);
    let (own, removed) = (
        machine.team(Some(true)),
        machine.served_by(&able, Some(true)),
    );
    machine.lists(&[own.clone(), removed]);
    let (view, bound, cx) = alone(&machine, None, cx);
    assert_eq!(guide(&view, cx).as_deref(), Some("profile-able"));

    machine.lists(&[own]);
    view.update(cx, |view, cx| view.profile_removed("profile-able", cx));
    settle(cx);
    assert_asked(cx);
    click("first-new", cx);
    assert_eq!(line(&view, cx), None);
    assert_eq!(guide(&view, cx).as_deref(), Some("profile-team"));
    assert_eq!(*bound.borrow(), ["profile-able", "profile-team"]);
    assert!(machine.sent().is_empty());
}

/// The service runs then, so the line says what to do, not that it couldn't start.
#[gpui::test]
fn a_core_first_run_started_with_unsupported_protocol_is_said_in_the_line(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.starts(&[]);
    let mut unsupported = machine.team(Some(true));
    unsupported["protocol_version"] = json!(99);
    machine.write(
        "start_service.list",
        &json!({ "profiles": [unsupported] }).to_string(),
    );
    let (view, _bound, cx) = alone(&machine, Some("profile-team"), cx);
    assert_eq!(machine.actions(), ["start_service"]);
    let error = agent_interface_roster::profiles::Error::Unsupported;
    let error = crate::profiles::Error::Profile(error);
    let what_to_do = crate::desktop::profile_picker::message(&error).to_string();
    assert_eq!(line(&view, cx), Some(what_to_do));
}

#[gpui::test]
fn a_saved_profile_from_a_core_that_does_not_name_its_home_goes_to_its_guide(
    cx: &mut TestAppContext,
) {
    let machine = Machine::fresh();
    machine.lists(&[machine.team(None)]);
    let (view, _bound, cx) = alone(&machine, Some("profile-team"), cx);
    assert!(!shows("first-join", cx));
    assert!(view.read_with(cx, |view, _| view.flow.is_some()));
    assert!(machine.sent().is_empty());
}
