//! First run's pages for what it can't go on without, by keyboard alone: Enter is
//! the main button, and Tab reaches the others.

use super::{
    keys::{held, press, tabs},
    *,
};
use gpui::{Keystroke, PlatformInput};
use std::sync::Mutex;

/// What the stand-in for the system's installer was asked for, in this test.
static INSTALLED: Mutex<Vec<&str>> = Mutex::new(Vec::new());

fn installed() -> usize {
    INSTALLED.lock().unwrap().len()
}

/// An installer that says no.
fn refuses(name: &'static str, _: &str) -> install::Outcome {
    INSTALLED.lock().unwrap().push(name);
    install::Outcome::Failed("No room.".into())
}

/// One that opens and goes on by itself, as Apple's.
fn opens(name: &'static str, _: &str) -> install::Outcome {
    INSTALLED.lock().unwrap().push(name);
    install::Outcome::Opened
}

/// What a check finds from now on.
fn found(probe: Probe) {
    *probe::FOUND.lock().unwrap() = Some(probe);
}

impl Machine {
    fn no_git(&self) -> Probe {
        let core = vec![("agent-interface", self.core.clone())];
        let tmux = Some(PathBuf::from("/usr/bin/tmux"));
        let mut probe = Probe::for_test("/usr/bin:/bin", core, tmux, Core::NotSetUp);
        probe.core_dir = Some(self.dir.path().join("service"));
        probe
    }

    fn no_core() -> Probe {
        let git = vec![("git", PathBuf::from("/usr/bin/git"))];
        let tmux = Some(PathBuf::from("/usr/bin/tmux"));
        Probe::for_test("/usr/bin:/bin", git, tmux, Core::NotSetUp)
    }

    /// The app's own tmux can't be used.
    fn no_tmux(&self) -> Probe {
        let mut probe = self.probe();
        probe.tmux = None;
        probe.tmux_failed = Some("The disk is full.".into());
        probe
    }
}

/// What first run asks its window for: the guide's pane, or a terminal.
fn asked_for(
    view: &Entity<Onboarding>,
    cx: &mut VisualTestContext,
) -> Rc<RefCell<Vec<&'static str>>> {
    let asked = Rc::new(RefCell::new(Vec::new()));
    let seen = asked.clone();
    cx.update(|_, cx| {
        cx.subscribe(view, move |_, event, _| match event {
            Event::Open(_) => seen.borrow_mut().push("pane"),
            Event::Terminal => seen.borrow_mut().push("terminal"),
            _ => {}
        })
        .detach()
    });
    asked
}

/// Enter as it goes down while what was asked for before still runs: nothing in
/// the background goes on meanwhile.
fn enter_at_once(is_held: bool, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let event = KeyDownEvent {
            keystroke: Keystroke::parse("enter").unwrap(),
            is_held,
            prefer_character_input: false,
        };
        window.dispatch_event(PlatformInput::KeyDown(event), cx);
    });
}

#[gpui::test]
fn a_pane_that_did_not_open_is_opened_again_with_enter(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[machine.team(Some(true))]);
    let (view, _bound, cx) = alone(&machine, Some("profile-team"), cx);
    let asked = asked_for(&view, cx);
    let fails = |cx: &mut VisualTestContext| {
        view.update(cx, |view, cx| {
            let open = Open::Agent {
                profile_id: "profile-team".into(),
                name: "orchestrator".into(),
            };
            view.opening = Some((open, None));
            view.opened(Err("It could not be reached."), cx);
        });
        settle(cx);
        assert!(shows("open-again", cx));
    };
    // The guide had the keys, and the page takes them.
    fails(cx);
    press("enter", cx);
    assert_eq!(*asked.borrow(), ["pane"]);
    assert!(!shows("open-again", cx));
    fails(cx);
    press("enter", cx);
    assert_eq!(*asked.borrow(), ["pane"; 2]);
    fails(cx);
    tabs(3, cx); // Try again, Copy the reason
    press("enter", cx);
    assert_eq!(*asked.borrow(), ["pane", "pane", "terminal"]);
}

#[gpui::test]
fn a_tmux_that_failed_is_tried_again_and_homebrews_command_copied(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let mut failed = machine.no_tmux();
    let (view, _bound, cx) = finds(failed.clone(), None, cx);
    view.update(cx, |view, _| view.installer = refuses);
    failed.brew = true;
    found(failed);
    // Pressed again while the check runs, Enter asks for no second one.
    enter_at_once(false, cx);
    enter_at_once(false, cx);
    view.read_with(cx, |view, _| assert!(view.checking && !view.recheck));
    settle(cx);
    assert!(shows("own-tmux-copy", cx));
    tabs(3, cx); // Try again, the reason's Copy
    press("enter", cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(BREW_TMUX));

    // The button that has the keys goes while it checks: the same page then has
    // them, and a key held on into the next page installs nothing.
    press("shift-tab", cx);
    press("shift-tab", cx);
    press("enter", cx);
    assert!(shows("own-tmux-again", cx));
    found(machine.no_git());
    cx.simulate_keystrokes("enter");
    settle(cx);
    assert!(shows("install-missing", cx));
    held("enter", cx);
    assert_eq!(installed(), 0);
    press("enter", cx);
    assert_eq!(*INSTALLED.lock().unwrap(), ["git"]);
}

#[gpui::test]
fn git_is_installed_with_enter_one_at_a_time(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    found(machine.no_git());
    let (view, _bound, cx) = finds(machine.no_git(), None, cx);
    view.update(cx, |view, _| view.installer = refuses);
    enter_at_once(false, cx);
    enter_at_once(false, cx);
    enter_at_once(true, cx);
    settle(cx);
    assert_eq!(installed(), 1);
    // It is Try again now. The next opens an installer that may be closed again,
    // so Enter opens it also while first run checks by itself.
    view.update(cx, |view, _| view.installer = opens);
    press("enter", cx);
    assert_eq!(installed(), 2);
    view.update(cx, |view, cx| view.check(cx));
    enter_at_once(false, cx);
    settle(cx);
    assert_eq!(installed(), 3);
}

/// Clicks the Copy beside the reason the page gives.
fn copies(cx: &mut VisualTestContext) -> Option<String> {
    assert!(shows("first-reason-copy", cx), "nothing copies the reason");
    click("first-reason-copy", cx);
    cx.read_from_clipboard().and_then(|item| item.text())
}

#[gpui::test]
fn why_an_install_failed_is_copied(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    found(machine.no_git());
    let (view, _bound, cx) = finds(machine.no_git(), None, cx);
    assert!(!shows("first-reason-copy", cx), "nothing failed yet");
    view.update(cx, |view, _| view.installer = refuses);
    press("enter", cx);
    assert_eq!(copies(cx).as_deref(), Some("No room."));
    assert_eq!(installed(), 1, "a copy installs nothing");
}

#[gpui::test]
fn why_the_apps_tmux_failed_is_copied(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    found(machine.no_tmux());
    let (_view, _bound, cx) = finds(machine.no_tmux(), None, cx);
    assert!(shows("own-tmux-again", cx));
    assert_eq!(copies(cx).as_deref(), Some("The disk is full."));
}

#[gpui::test]
fn why_a_pane_did_not_open_is_copied(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[machine.team(Some(true))]);
    let (view, _bound, cx) = alone(&machine, Some("profile-team"), cx);
    view.update(cx, |view, cx| {
        let open = Open::Agent {
            profile_id: "profile-team".into(),
            name: "orchestrator".into(),
        };
        view.opening = Some((open, None));
        view.opened(Err("It could not be reached."), cx);
    });
    settle(cx);
    assert!(shows("open-again", cx));
    assert_eq!(copies(cx).as_deref(), Some("It could not be reached."));
}

#[gpui::test]
fn why_agents_cannot_start_is_copied_from_the_details(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (view, _bound, cx) = alone(&machine, None, cx);
    found(machine.probe());
    press("enter", cx);
    assert!(shows("service-again", cx));
    click("service-details", cx);
    let reason = view.read_with(cx, |view, _| match &view.service {
        Service::Failed(reason) => reason.clone(),
        service => panic!("{service:?}"),
    });
    assert!(!reason.is_empty());
    assert_eq!(copies(cx), Some(reason));
    assert!(view.read_with(cx, |view, _| view.details), "it stays open");
}

#[gpui::test]
fn a_missing_git_is_looked_for_again_or_passed_with_tab(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (_view, _bound, cx) = finds(machine.no_git(), None, cx);
    found(machine.probe());
    tabs(2, cx);
    press("enter", cx);
    assert_asked(cx);

    let (view, _bound, cx) = finds(machine.no_git(), None, cx);
    let asked = asked_for(&view, cx);
    tabs(3, cx);
    press("enter", cx);
    assert_eq!(*asked.borrow(), ["terminal"]);
}

/// A check that ends late finds something missing after the question was asked.
#[gpui::test]
fn enter_answers_the_page_that_shows_and_not_the_question_before_it(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (view, _bound, cx) = alone(&machine, None, cx);
    assert_asked(cx);
    found(machine.no_git());
    view.update(cx, |view, cx| {
        view.installer = refuses;
        view.apply_probe(machine.no_git(), cx);
    });
    settle(cx);
    press("enter", cx);
    assert_eq!(installed(), 1);
    assert!(view.read_with(cx, |view, _| view.clicked.is_none()));
    assert!(machine.sent().is_empty());
}

/// A check still on its way as Join was opened finds Git gone, and the next one
/// finds it again: the join is as it was, and typing goes on in it.
#[gpui::test]
fn the_join_has_the_keys_again_once_what_was_missing_is_there(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (view, _bound, cx) = alone(&machine, None, cx);
    tabs(2, cx);
    press("enter", cx);
    assert!(shows("join-folder", cx));
    for (probe, page) in [
        (machine.no_git(), "install-missing"),
        (machine.probe(), "join-folder"),
    ] {
        view.update(cx, |view, cx| view.apply_probe(probe, cx));
        settle(cx);
        assert!(shows(page, cx), "{page}");
    }
    cx.simulate_input("code");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
    cx.dispatch_action(crate::desktop::SelectAll);
    cx.dispatch_action(crate::desktop::Copy);
    let typed = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(typed.as_deref(), Some("code"));
    press("escape", cx);
    assert_asked(cx);
}

#[gpui::test]
fn without_core_enter_goes_on_with_terminals_and_tab_checks_again(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (view, _bound, cx) = finds(Machine::no_core(), None, cx);
    let asked = asked_for(&view, cx);
    // Interface size is the last stop, and answers nothing else.
    press("shift-tab", cx);
    press("enter", cx);
    assert!(shows("service-again", cx) && asked.borrow().is_empty());
    found(machine.probe());
    tabs(2, cx);
    press("enter", cx);
    assert_asked(cx);

    let (view, _bound, cx) = finds(Machine::no_core(), None, cx);
    let asked = asked_for(&view, cx);
    press("enter", cx);
    assert_eq!(*asked.borrow(), ["terminal"]);
}

#[gpui::test]
fn agents_that_cannot_start_are_tried_again_with_enter(cx: &mut TestAppContext) {
    // Its service is stopped, and Core can't start it.
    let machine = Machine::fresh();
    let (view, _bound, cx) = alone(&machine, None, cx);
    let asked = asked_for(&view, cx);
    found(machine.probe());
    press("enter", cx);
    assert!(shows("service-again", cx));
    assert_eq!(machine.actions(), ["start_service"]);

    // Held through the start and on to the page that comes back, it is one more.
    enter_at_once(false, cx);
    enter_at_once(true, cx);
    settle(cx);
    held("enter", cx);
    assert!(shows("service-again", cx));
    assert_eq!(machine.actions(), ["start_service"; 2]);
    // That page has the keys. While a check runs, Enter asks for no second one.
    press("enter", cx);
    assert_eq!(machine.actions(), ["start_service"; 3]);
    view.update(cx, |view, _| view.checking = true);
    press("enter", cx);
    view.update(cx, |view, _| {
        assert!(!view.recheck);
        view.checking = false;
    });

    tabs(3, cx);
    press("enter", cx);
    assert!(view.read_with(cx, |view, _| view.details));
    press("shift-tab", cx);
    press("enter", cx);
    assert_eq!(*asked.borrow(), ["terminal"]);
}

#[gpui::test]
fn enter_starts_no_second_core_while_one_starts(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let (view, _bound, cx) = alone(&machine, None, cx);
    enter_at_once(false, cx);
    view.read_with(cx, |view, _| assert_eq!(view.service, Service::Starting));
    enter_at_once(false, cx);
    enter_at_once(true, cx);
    settle(cx);
    assert!(shows("service-again", cx));
    assert_eq!(machine.actions(), ["start_service"]);
}

#[gpui::test]
fn a_profile_list_of_another_protocol_is_named(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    let mut entry = machine.team(Some(true));
    entry["protocol_version"] = json!(3);
    machine.lists(&[entry]);
    another_protocol(&machine, cx);
}

#[gpui::test]
fn a_profile_that_answers_with_another_protocol_is_named(cx: &mut TestAppContext) {
    let machine = Machine::fresh();
    machine.lists(&[machine.team(Some(true))]);
    let mut reply = machine.team.identity_json();
    reply["protocol_version"] = json!(3);
    machine
        .team
        .route("GET", "/api/profile", FakeReply::ok(reply));
    another_protocol(&machine, cx);
}

/// Core answers, so first run neither offers a new profile nor starts it. Once
/// the app can read the profile, Try again goes on with that one.
fn another_protocol(machine: &Machine, cx: &mut TestAppContext) {
    let (view, bound, cx) = alone(machine, None, cx);
    let said = line(&view, cx);
    assert!(
        said.as_deref()
            .is_some_and(|line| line.contains("protocol version")),
        "{said:?}"
    );
    assert!(!shows("first-new", cx));

    machine.team.unroute("GET", "/api/profile");
    machine.lists(&[machine.team(Some(true))]);
    found(machine.probe());
    press("enter", cx);
    assert_eq!(*bound.borrow(), ["profile-team"]);
    assert_eq!(guide(&view, cx).as_deref(), Some("profile-team"));
    assert!(machine.sent().is_empty());
}
