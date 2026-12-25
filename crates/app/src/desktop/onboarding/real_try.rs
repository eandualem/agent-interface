//! First run against a real Agent Interface Core, for the closed namespace this
//! is started in. Never part of the app's own checks.

use super::*;
use crate::{
    desktop::{
        Browser, giving_up,
        profile_join::{OpenWorkspace, Pane},
        scenarios::{
            LibraryShellGuard, close_browser, open_browser, reload_layout, select_all_chord,
        },
        settings_profiles::Origin,
        tests::click_unanswered,
        workspace_profiles::Route,
    },
    profiles::Client,
};
use agent_interface_roster::profiles::{Item, State};
use gpui::{ClipboardItem, Modifiers, TestAppContext, VisualTestContext, WindowHandle};
use std::{cell::Cell, os::unix::fs::PermissionsExt, path::Path, rc::Rc, sync::atomic::Ordering};

const LIMIT: Duration = Duration::from_secs(60);
const PACE: Duration = Duration::from_millis(50);
/// How long the app itself waits for a restart, and some more.
const RESTART: Duration = Duration::from_secs(150);

/// A variable the try can't do without. Its value is never printed.
fn given(name: &str) -> String {
    match std::env::var(name) {
        Ok(value) if !value.is_empty() => value,
        _ => panic!("{name} is not set"),
    }
}

fn step(name: &str, what: impl std::fmt::Display) {
    println!("TRY {name}: {what}");
}

fn client() -> Client {
    let directory = given("TRY_DIRECTORY");
    // `initialize` runs in this process's own environment.
    assert!(
        std::env::var("AGENT_INTERFACE_CORE_DIR").is_ok_and(|own| own == directory),
        "AGENT_INTERFACE_CORE_DIR must be TRY_DIRECTORY"
    );
    let mut environment = vec![("AGENT_INTERFACE_CORE_DIR".into(), directory.into())];
    for name in [
        "HOME",
        "PATH",
        "XDG_RUNTIME_DIR",
        "TMUX_TMPDIR",
        "AGENT_INTERFACE_CORE_PRO_TEST_PUBLIC_KEY",
        "AGENT_INTERFACE_CORE_TEST_POSTGRESQL_BIN",
    ] {
        if let Some(value) = std::env::var_os(name) {
            environment.push((name.into(), value));
        }
    }
    let program = PathBuf::from(given("TRY_PROGRAM"));
    Client::for_test(program, given("HOME").into(), environment).with_test_machine_id(None)
}

/// One start of the app over the state kept in TRY_STATE.
struct App {
    client: Client,
    window: WindowHandle<Browser>,
    cx: VisualTestContext,
    library: PathBuf,
    /// First run opened, as this start's settings ask for.
    first: bool,
}

impl App {
    fn start(cx: &mut TestAppContext) -> Self {
        let client = client();
        let state = PathBuf::from(given("TRY_STATE"));
        let library = state.join("library");
        std::fs::create_dir_all(&library).expect("TRY_STATE can't be written");
        // Open gives a workspace that had a profile another one as Choose profile
        // does, which asks for this window's server.
        let source = if given("TRY_CASE") == "unused" {
            Ok(state.join("tmux.sock"))
        } else {
            Err("no standalone tmux source".into())
        };
        let (window, cx) = open_browser(Some(library.clone()), source, Some(client.clone()), cx);
        let preferences = settings::load();
        preferences.apply();
        let first = first_run(&preferences);
        let mut app = Self {
            client,
            window,
            cx,
            library,
            first,
        };
        if first {
            let mut probe = Probe::for_test(
                std::env::var("PATH").unwrap_or_default(),
                vec![
                    ("git", "/usr/bin/git".into()),
                    ("agent-interface", given("TRY_PROGRAM").into()),
                ],
                agent_interface_tmux::connection::tmux_binary().ok(),
                Core::NotSetUp,
            );
            probe.given.0 = Some(app.client.clone());
            // What Core is, is the app's own finding.
            probe.ask();
            step(
                "core",
                format!("{:?}, joined: {}", probe.core, probe.joined.is_some()),
            );
            app.window
                .update(&mut app.cx, |browser, window, cx| {
                    let view =
                        cx.new(|cx| Onboarding::new_with_probe(None, probe, true, window, cx));
                    browser.attach_onboarding(view, true, window, cx);
                })
                .unwrap();
        }
        step(
            "start",
            if first {
                "first run opens"
            } else {
                "no first run"
            },
        );
        app
    }

    /// Settings › Profiles › Join a profile, over the window.
    fn join_page(&mut self) -> Entity<Pane> {
        // Outside any update, or the window's own library can't be read.
        let origin = TestAppContext::update(&mut self.cx, |cx| Origin::capture(cx));
        let client = self.client.clone();
        let settings = self
            .window
            .update(&mut self.cx, |browser, window, cx| {
                browser.open_settings(origin, window, cx);
                browser.settings.as_ref().unwrap().0.clone()
            })
            .unwrap();
        let profiles = settings.update(&mut self.cx, |settings, cx| {
            settings.open_profiles_with_client(client, cx)
        });
        self.turn();
        profiles.update_in(&mut self.cx, |page, window, cx| {
            page.start_join_for_test(window, cx)
        });
        self.wait("page", |app| app.shows("join-folder"));
        step("page", "Join a profile, from Settings");
        profiles.read_with(&self.cx, |page, _| page.join_pane().unwrap())
    }

    /// What the window says of shells it left running.
    fn notice(&mut self) {
        let report = self
            .window
            .read_with(&self.cx, |browser, _| {
                let report = browser.binding_report.as_ref();
                report.map(|(_, report)| report.clone())
            })
            .unwrap();
        step("notice", report.as_deref().unwrap_or("none"));
    }

    /// Whether the page offers to remove the profile, or says what stands in the way.
    fn said_of_unused(&mut self) -> bool {
        self.shows("join-unused") || self.shows("join-look-again")
    }

    /// The workspace's terminal closed as a person does it, with Settings off the
    /// window meanwhile, as Close is Settings' own while it is there. Its page
    /// stays as it was, as when the terminal is in another window.
    fn close_the_terminal(&mut self) {
        let settings = self
            .window
            .update(&mut self.cx, |browser, window, cx| {
                let settings = browser.settings.take();
                browser.close_pane(window, cx);
                settings
            })
            .unwrap();
        self.wait("closed", |app| {
            // A shell that is still starting runs something.
            if app.cx.has_pending_prompt() {
                step("prompt", "a command still runs in it; closed all the same");
                app.cx.simulate_prompt_answer("Close");
            }
            app.window
                .read_with(&app.cx, |browser, _| {
                    let layout = browser.layout.as_ref().unwrap();
                    let pane = layout.model().pane().is_some();
                    !pane && !browser.close_pending && !browser.saving
                })
                .unwrap()
        });
        self.window
            .update(&mut self.cx, |browser, _, cx| {
                browser.settings = settings;
                cx.notify();
            })
            .unwrap();
        step("closed", "the terminal, and that is saved");
    }

    /// What Core's own list says of the one profile just now.
    fn core_lists(&self) -> String {
        let machine = self
            .client
            .machine()
            .expect("TRY list: no service is named");
        match machine.profiles().as_deref() {
            Some([only]) => format!("unused: {}, but for: {:?}", only.unused, only.in_the_way),
            Some(items) => format!("{} profiles", items.len()),
            None => "no answer".into(),
        }
    }

    /// The terminal is said to stand in the way: close it, and look again until
    /// the profile is offered to go. What Core says at once and how long it took are
    /// printed.
    fn past_the_terminal(&mut self, page: &Entity<Pane>) {
        let says = |app: &Self| page.read_with(&app.cx, |page, _| page.held_for_try());
        let said = says(self).unwrap_or_default();
        step("held", format!("{said} Core: {}", self.core_lists()));
        assert!(said.contains("terminal"), "TRY held: by something else");
        self.close_the_terminal();
        let closed = Instant::now();
        step("at once", self.core_lists());
        let mut looks = 0;
        self.wait("look again", |app| {
            if app.shows("join-unused") {
                return true;
            }
            looks += 1;
            app.click("join-look-again");
            assert!(
                app.said_of_unused(),
                "TRY look again: the page says nothing any more; Core: {}",
                app.core_lists()
            );
            if let Some(said) = says(app) {
                step("look again", format!("{looks}: {said}"));
            }
            false
        });
        step(
            "look again",
            format!("offered after {looks}, {} ms", closed.elapsed().as_millis()),
        );
    }

    /// Core counts the profile as used, with the terminal in its workspace. That
    /// is an answer too, and the case ends with it.
    fn used_with_a_tab(mut self, how: &str) {
        step(
            "used",
            format!(
                "{how}. With a terminal in its workspace Core counts it as used. Run the case again with TRY_TAB=no, on a new profile and a new TRY_STATE"
            ),
        );
        self.notice();
        self.close();
        step("done", "unused, not removed");
    }

    /// What `page` says, with the join code taken out of it.
    fn page_says(&mut self, page: &Entity<Pane>) -> String {
        let said = page.read_with(&self.cx, |page, _| {
            let (title, line) = page.words().unwrap_or_default();
            let note = page.kept_for_try().or(page.note_for_try());
            let note = note.unwrap_or_default();
            format!("{title}. {line} {note}")
        });
        without_the_code(said)
    }

    fn turn(&mut self) {
        self.cx.run_until_parked();
        self.cx.refresh().unwrap();
        std::thread::sleep(PACE);
        // The app's own timers go with the time that passes.
        self.cx.executor().advance_clock(PACE);
    }

    fn shows(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    /// Wait until `done`, or fail and name the step with what first run says.
    fn wait(&mut self, name: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let deadline = Instant::now() + LIMIT;
        loop {
            self.turn();
            if done(self) {
                return;
            }
            if Instant::now() >= deadline {
                let said = self.said();
                panic!("TRY {name}: did not come in {} s; {said}", LIMIT.as_secs());
            }
        }
    }

    /// What first run says now, with the join code taken out of it.
    fn said(&mut self) -> String {
        let said = self
            .window
            .read_with(&self.cx, |browser, cx| {
                let Some((view, _)) = &browser.onboarding else {
                    return "first run is over".to_owned();
                };
                let view = view.read(cx);
                match (&view.service, &view.way) {
                    (Service::Failed(reason), _) => format!("it says: {reason}"),
                    (_, Some(Way::Joining((pane, _)))) => {
                        let pane = pane.read(cx);
                        let said = match pane.words() {
                            Some((title, line)) => format!("the page says: {title}. {line}"),
                            None => "the page asks for Pro".to_owned(),
                        };
                        match pane.note_for_try() {
                            Some(note) => format!("{said} Its note: {note}"),
                            None => said,
                        }
                    }
                    (_, Some(Way::Asked)) => "the question shows".to_owned(),
                    (_, None) => "it is getting ready".to_owned(),
                }
            })
            .unwrap();
        without_the_code(said)
    }

    fn click(&mut self, selector: &'static str) {
        let at = self.cx.debug_bounds(selector).expect(selector).center();
        self.cx.simulate_click(at, Modifiers::default());
        self.turn();
    }

    fn question(&mut self) {
        assert!(self.first, "TRY question: first run did not open");
        self.wait("question", |app| {
            app.shows("first-new") && app.shows("first-join")
        });
        step("question", "a new profile or one to join");
    }

    /// On the Join page: the code, and `folder` for the profile's work.
    fn fill(&mut self, folder: &str) {
        self.click("first-join");
        self.wait("page", |app| app.shows("join-folder"));
        self.paste_the_code();
        self.folder(folder);
        step("page", "the code and the folder are in");
    }

    /// Paste the code into the field that has the keys.
    fn paste_the_code(&mut self) {
        let code = std::fs::read_to_string(given("TRY_CODE_FILE"));
        let Ok(code) = code else {
            panic!("TRY_CODE_FILE can't be read");
        };
        self.cx
            .write_to_clipboard(ClipboardItem::new_string(code.trim().to_owned()));
        self.cx.simulate_keystrokes("secondary-v");
    }

    fn folder(&mut self, folder: &str) {
        self.click("join-folder");
        self.cx.simulate_keystrokes(select_all_chord());
        self.cx.simulate_input(folder);
        self.turn();
    }

    fn profiles(&self) -> Vec<Item> {
        self.client.list(&|| true).unwrap_or_default()
    }

    /// Join on `page` in Settings by the code, with the profile's work in `folder`.
    fn join_in_settings(&mut self, page: &Entity<Pane>, folder: &str) {
        self.click("join-code");
        self.paste_the_code();
        self.folder(folder);
        self.cx.simulate_keystrokes("enter");
        self.wait("joined", |app| {
            // The Pro card has a title of its own, and the page then none.
            let title = page.read_with(&app.cx, |page, _| page.words());
            let Some((title, _)) = title else {
                panic!("TRY joined: it asks for Pro");
            };
            assert!(
                !title.starts_with("Couldn"),
                "TRY joined: {}",
                app.page_says(page)
            );
            app.shows("join-open")
        });
    }

    /// The joined page offers the restart, by what Core and its service say. If
    /// it doesn't, the case has shown nothing, and ends without a pass.
    fn restart_offered(&mut self) {
        // Both answers are in with the first turns; a few more hurt nothing.
        for _ in 0..40 {
            self.turn();
            if self.shows("sandbox-restart") {
                step("offered", "the restart, as the service is behind");
                return;
            }
        }
        let instead = [
            ("sandbox-missing-0", "Core says something is missing"),
            ("profile-unserved", "the service doesn't serve the profile"),
            (
                "sandbox-fix",
                "the service can't sandbox, with no answer of Core",
            ),
        ]
        .into_iter()
        .find(|(selector, _)| self.shows(*selector))
        .map_or("the page says nothing of a sandbox", |(_, said)| said);
        panic!("TRY restart not offered: {instead}");
    }

    /// Press the help's button and Open right after it, and run what that begins
    /// just until the restart is over, not what the page does then. Returns how
    /// long it took.
    fn press_restart(&mut self, page: &Entity<Pane>, opened: &Cell<usize>) -> Duration {
        let began = Instant::now();
        click_unanswered("sandbox-mend", &mut self.cx);
        let restarts = |app: &Self| page.read_with(&app.cx, |page, cx| page.restarts_for_try(cx));
        assert!(restarts(self), "TRY restart: the button began nothing");
        click_unanswered("join-open", &mut self.cx);
        assert_eq!(opened.get(), 0, "TRY held: Open opened meanwhile");
        while restarts(self) {
            assert!(began.elapsed() < RESTART, "TRY restart: it does not end");
            if !self.cx.executor().tick() {
                std::thread::sleep(PACE);
            }
        }
        self.cx.refresh().unwrap();
        began.elapsed()
    }

    /// The service is restarted from the page, and Open pressed as soon as it can
    /// be. Whether Core then lists `profile` as served, and whether its workspace
    /// is reached at the first try, are two things, each printed.
    fn open_after_a_restart(&mut self, page: &Entity<Pane>, profile: &str) {
        let opened = Rc::new(Cell::new(0));
        let seen = opened.clone();
        self.cx.update(|_, cx| {
            cx.subscribe(page, move |_, _: &OpenWorkspace, _| {
                seen.set(seen.get() + 1)
            })
            .detach();
        });
        let mut took = self.press_restart(page, &opened);
        if self.shows("sandbox-restart-ask") {
            step("asked", "agents run here, or that isn't known");
            took = self.press_restart(page, &opened);
        }
        let ended = Instant::now();
        assert!(
            !self.shows("sandbox-restart-failed"),
            "TRY restart: the page says it didn't restart"
        );
        // Beside the app, which doesn't wait for this.
        let (client, id) = (self.client.clone(), profile.to_owned());
        let listed = std::thread::spawn(move || {
            let mut looks = 0;
            loop {
                looks += 1;
                let items = client.list(&|| true).unwrap_or_default();
                let served = items
                    .iter()
                    .any(|item| item.profile_id == id && item.state == State::Ready);
                if served || ended.elapsed() >= LIMIT {
                    return (served, looks, ended.elapsed().as_millis());
                }
                std::thread::sleep(PACE);
            }
        });
        click_unanswered("join-open", &mut self.cx);
        let pressed = Instant::now();
        let after = pressed.duration_since(ended).as_millis();
        assert_eq!(opened.get(), 1, "TRY open: Open isn't ready again");
        step("restart", format!("it ended after {} ms", took.as_millis()));
        step("held", "Open opened nothing while it ran");
        step("open", format!("pressed {after} ms after it ended"));

        let mut reached = None;
        while reached.is_none() && pressed.elapsed() < LIMIT {
            self.turn();
            reached = self
                .window
                .read_with(&self.cx, |browser, _| {
                    let spaces = &browser.layout.as_ref()?.model().workspaces;
                    let on_it = |id: &Option<String>| id.as_deref() == Some(profile);
                    let space = spaces.iter().find(|space| on_it(&space.profile_id))?;
                    // Nothing but Retry connection takes a failure away.
                    if let Some(why) = browser.workspace_profiles.failure(space) {
                        return Some(Err(why.to_string()));
                    }
                    let route = browser.workspace_profiles.route(space);
                    matches!(route, Route::Bound(_)).then_some(Ok(()))
                })
                .unwrap();
        }
        let took = pressed.elapsed().as_millis();
        let (served, looks, ms) = listed.join().unwrap();
        step(
            "listed as served",
            match (served, looks) {
                (true, 1) => format!("yes, at the first look, {ms} ms after the restart"),
                (true, _) => format!("not at first; at look {looks}, {ms} ms after the restart"),
                (false, _) => format!("no, in {ms} ms after the restart"),
            },
        );
        match reached {
            Some(Ok(())) => step(
                "reached without Retry connection",
                format!("yes, {took} ms after Open"),
            ),
            Some(Err(why)) => panic!("TRY reached without Retry connection: no: {why}"),
            None => panic!("TRY reached without Retry connection: no answer in {took} ms"),
        }
    }

    /// First run ends by itself, with no name and no orchestrator asked for.
    fn opens(&mut self) {
        self.wait("open", |app| {
            assert!(!app.shows("joined-again"), "TRY open: {}", app.said());
            assert!(
                !app.shows("join-go-on"),
                "TRY open: the folder was not made"
            );
            app.window
                .read_with(&app.cx, |browser, cx| match &browser.onboarding {
                    Some((view, _)) => {
                        assert!(view.read(cx).flow.is_none(), "TRY open: a guide came");
                        false
                    }
                    None => true,
                })
                .unwrap()
        });
        step(
            "open",
            "first run ended without a name or an orchestrator step",
        );
    }

    /// The workspace is saved with the one profile here, which is joined.
    fn workspace(&mut self) {
        let profiles = self.profiles();
        let [only] = profiles.as_slice() else {
            panic!("TRY workspace: {} profiles are listed", profiles.len());
        };
        assert_eq!(only.home, Some(false), "TRY workspace: whose home it is");
        let id = only.profile_id.clone();
        let saved = reload_layout(&self.library);
        assert_eq!(saved.workspaces.len(), 1, "TRY workspace: how many");
        assert!(saved.workspaces[0].profile_id.as_ref() == Some(&id));
        self.wait("workspace", |app| {
            app.window
                .read_with(&app.cx, |browser, _| {
                    let layout = browser.layout.as_ref();
                    let space = layout.and_then(|layout| layout.model().workspace());
                    space.is_some_and(|space| {
                        matches!(browser.workspace_profiles.route(space), Route::Bound(_))
                    })
                })
                .unwrap()
        });
        step(
            "workspace",
            "saved with the joined profile, and connected to it",
        );
        settings::finish_saves(Duration::from_secs(10));
        let kept = settings::load();
        assert!(kept.setup_done && kept.setup_profile.is_none());
        step("settings", "first run is over for the next start too");
    }

    fn close(mut self) {
        close_browser(self.window, &mut self.cx);
        giving_up::settle_for_try();
        settings::finish_saves(Duration::from_secs(10));
    }
}

/// `said` without the join code, whatever wrote it there.
fn without_the_code(said: String) -> String {
    match std::env::var("TRY_CODE_FILE").map(std::fs::read_to_string) {
        Ok(Ok(code)) if !code.trim().is_empty() => said.replace(code.trim(), "(the code)"),
        _ => said,
    }
}

/// Whether the workspace of the case `unused` has a terminal in it: TRY_TAB=no
/// leaves it without a tab.
fn with_a_tab() -> bool {
    given("TRY_CASE") == "unused" && std::env::var("TRY_TAB").as_deref() != Ok("no")
}

/// The state an earlier first run left: the one profile here, on the library's
/// workspace, and first run over. Returns that workspace's ID.
fn after_an_earlier_first_run() -> String {
    let profiles = client().list(&|| true).unwrap_or_default();
    let [only] = profiles.as_slice() else {
        panic!(
            "TRY before: {} profiles are listed, not one",
            profiles.len()
        );
    };
    let state = PathBuf::from(given("TRY_STATE"));
    let library = state.join("library");
    std::fs::create_dir_all(&library).expect("TRY_STATE can't be written");
    // The one that makes it only reads.
    drop(agent_interface_store::Store::open_or_create(&library).unwrap());
    let mut store = agent_interface_store::Store::open_existing_writable(&library).unwrap();
    let mut base = store.load().unwrap();
    let mut model = base.model().clone();
    model.workspaces[0].profile_id = Some(only.profile_id.clone());
    if with_a_tab() {
        // A terminal, as a person has one there: a shell of the profile.
        model.add_tab(None, state.to_string_lossy().into_owned(), false);
    }
    let space = model.workspaces[0].id.clone();
    assert!(!store.save(&mut base, &model).unwrap().conflict);
    first_run_is_over();
    step("before", "one profile, on the library's workspace");
    space
}

fn first_run_is_over() {
    let settings = Settings {
        setup_done: true,
        setup_core: true,
        intro_seen: true,
        ..Settings::default()
    };
    settings::save(&settings, &settings::path().unwrap()).unwrap();
}

fn folder_made(folder: &str) {
    let made = std::fs::metadata(folder).expect("TRY folder: it is not there");
    let mode = made.permissions().mode() & 0o777;
    assert!(made.is_dir() && mode == 0o700, "TRY folder: {mode:o}");
    step("folder", "there, 0700");
}

#[gpui::test]
#[ignore = "needs a real Core, and the TRY_ variables that name it"]
fn real_core_first_run(cx: &mut TestAppContext) {
    let case = given("TRY_CASE");
    let space = matches!(case.as_str(), "unused" | "used").then(after_an_earlier_first_run);
    if case == "restart" {
        first_run_is_over();
        step("before", "first run is over, without a profile");
    }
    let mut app = App::start(cx);
    match case.as_str() {
        "join" => {
            let folder = given("TRY_ROOT");
            assert!(!Path::new(&folder).exists(), "TRY_ROOT is there already");
            app.question();
            app.fill(&folder);
            app.cx.simulate_keystrokes("enter");
            app.opens();
            app.workspace();
            folder_made(&folder);
        }
        "again" => {
            // After a join cut off it carries on with it; else nothing opens.
            app.wait("again", |app| {
                assert!(!app.shows("first-join"), "TRY again: it asks");
                assert!(!app.shows("joined-again"), "TRY again: {}", app.said());
                app.window
                    .read_with(&app.cx, |browser, _| browser.onboarding.is_none())
                    .unwrap()
            });
            step("again", "nothing was asked");
            app.workspace();
        }
        "wrong-root" => {
            let folder = given("TRY_ROOT_2");
            app.question();
            app.fill(&given("TRY_ROOT"));
            app.cx.simulate_keystrokes("enter");
            app.wait("refused", |app| {
                assert!(!app.shows("join-go-on"), "TRY refused: it joined");
                app.said().contains("A folder is needed")
            });
            step("refused", app.said());
            app.folder(&folder);
            app.cx.simulate_keystrokes("enter");
            step("another", "sent with the code the page kept");
            app.opens();
            app.workspace();
            folder_made(&folder);
        }
        "cut" => {
            app.question();
            app.fill(&given("TRY_ROOT"));
            let live = app.window.read_with(&app.cx, |browser, cx| {
                let (view, _) = browser.onboarding.as_ref().unwrap();
                let Some(Way::Joining((pane, _))) = &view.read(cx).way else {
                    panic!("TRY cut: the page is gone");
                };
                pane.read(cx).live_for_try()
            });
            let live = live.unwrap();
            let after = std::env::var("TRY_CUT_MS").ok();
            let after = after.and_then(|ms| ms.parse().ok()).unwrap_or(300);
            // The request runs on this thread: another one stops it.
            let cut = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(after));
                live.store(false, Ordering::Release);
            });
            app.cx.simulate_keystrokes("enter");
            cut.join().unwrap();
            let ended = app
                .window
                .read_with(&app.cx, |browser, _| browser.onboarding.is_none());
            assert!(
                !ended.unwrap(),
                "TRY cut: it was through before; lower TRY_CUT_MS"
            );
            step("cut", format!("stopped {after} ms after it was sent"));
            let client = app.client.clone();
            app.close();
            let joined = client.list(&|| true).unwrap_or_default();
            let next = if joined.is_empty() { "join" } else { "again" };
            step("next", next);
            return;
        }
        "new" => {
            app.question();
            app.click("first-new");
            app.wait("name", |app| app.shows("profile-flow-continue"));
            step("name", "asked for");
            app.cx.simulate_keystrokes("enter");
            app.wait("guide", |app| app.shows("setup-choice-back"));
            step("guide", "the orchestrator step shows");
            let profiles = app.profiles();
            assert_eq!(profiles.len(), 1, "TRY profile: how many");
            assert_ne!(profiles[0].home, Some(false), "TRY profile: whose home");
            step("profile", "one, at home here");
        }
        "used" => {
            app.join_page();
            // Core may look for a second, and is asked twice.
            for _ in 0..100 {
                app.turn();
                assert!(!app.said_of_unused(), "TRY used: it is called unused");
            }
            assert!(app.shows("join-folder"));
            step("used", "nothing is offered");
            assert_eq!(app.profiles().len(), 1);
        }
        "unused" => {
            let space = space.expect("the workspace of the earlier first run");
            let folder = given("TRY_ROOT");
            assert!(!Path::new(&folder).exists(), "TRY_ROOT is there already");
            // Its shells are this window's own: stopped when the case ends.
            let _shells = LibraryShellGuard::new(app.library.clone());
            if with_a_tab() {
                // Shown before Settings lies over it, and all the while after.
                let mut opened = false;
                for _ in 0..200 {
                    app.turn();
                    opened = app
                        .window
                        .read_with(&app.cx, |browser, cx| {
                            let mut panes = browser.terminals.values();
                            panes.any(|pane| pane.read(cx).tmux_socket().is_some())
                        })
                        .unwrap();
                    if opened {
                        break;
                    }
                }
                step(
                    "tab",
                    format!("a terminal is shown, its shell runs: {opened}"),
                );
            }
            let page = app.join_page();
            if with_a_tab() {
                for _ in 0..200 {
                    if app.said_of_unused() {
                        break;
                    }
                    app.turn();
                }
                if app.shows("join-look-again") {
                    app.past_the_terminal(&page);
                } else if !app.shows("join-unused") {
                    return app.used_with_a_tab("It is not offered to go");
                }
            }
            app.wait("offer", |app| app.shows("join-unused"));
            step("offer", "the profile nobody used can go");
            app.click("join-unused");
            let signed_in = page.read_with(&app.cx, |page, _| {
                page.signed_in_for_try().map(<[String]>::to_vec)
            });
            let signed_in = signed_in.expect("TRY asked: no second question");
            step("asked", format!("signed in to: {}", signed_in.join(", ")));
            assert_eq!(app.profiles().len(), 1, "TRY asked: it is gone already");

            app.click("join-unused-yes");
            let mut aside = None;
            app.turn();
            if with_a_tab() && app.shows("join-unused-yes") {
                let said = app.page_says(&page);
                return app.used_with_a_tab(&format!("Core kept it. The page: {said}"));
            }
            app.wait("removed", |app| {
                aside = page.read_with(&app.cx, |page, _| page.set_aside_for_try());
                assert!(
                    aside.is_some() || !app.shows("join-unused-yes"),
                    "TRY removed: {}",
                    app.page_says(&page)
                );
                aside.is_some()
            });
            let aside = aside.flatten().expect("TRY removed: no folder is named");
            assert!(aside.is_dir(), "TRY removed: its folder is not there");
            assert!(app.profiles().is_empty(), "TRY removed: it is listed");
            step("removed", "its folder is named, and there");
            if let Ok(login) = std::env::var("TRY_LOGIN") {
                assert!(!signed_in.is_empty(), "TRY login: no sign-in was named");
                assert!(aside.join(login).exists(), "TRY login: not in the folder");
                step("login", "it lies in that folder");
            }
            app.wait("unbound", |app| {
                let saved = reload_layout(&app.library);
                saved.workspaces.iter().all(|s| s.profile_id.is_none())
            });
            step("unbound", "the workspace has no profile");

            app.join_in_settings(&page, &folder);
            step("joined", "without Pro");
            app.click("join-open");
            app.wait("open", |app| {
                let saved = reload_layout(&app.library);
                saved.workspaces.iter().any(|s| s.profile_id.is_some())
            });
            app.workspace();
            let saved = reload_layout(&app.library);
            assert_eq!(saved.workspaces[0].id, space, "TRY open: another workspace");
            step("open", "in the workspace the removed one had");
            // A pane left without its profile may have started a shell meanwhile,
            // which the binding then leaves running and says so.
            for _ in 0..40 {
                app.turn();
            }
            app.notice();
            folder_made(&folder);
        }
        "restart" => {
            let folder = given("TRY_ROOT");
            assert!(!Path::new(&folder).exists(), "TRY_ROOT is there already");
            assert!(app.profiles().is_empty(), "TRY before: a profile is listed");
            let page = app.join_page();
            app.join_in_settings(&page, &folder);
            step("joined", "from Settings");
            app.restart_offered();
            let profiles = app.profiles();
            let [only] = profiles.as_slice() else {
                panic!("TRY joined: {} profiles are listed", profiles.len());
            };
            app.open_after_a_restart(&page, &only.profile_id);
        }
        _ => panic!("TRY_CASE names no case"),
    }
    app.close();
    step("done", case);
}
