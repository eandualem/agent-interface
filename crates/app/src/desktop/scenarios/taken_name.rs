//! A pane opens its terminal by its agent's name, which can be another agent's by
//! then before any roster says so. A Core that lists `terminal_registration_v1`
//! checks whose name it is before it opens anything.

use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, Mutex},
};

use agent_interface_roster::Snapshot;
use gpui::{Keystroke, TestAppContext, VisualTestContext, WindowHandle};
use serde_json::Value;

use super::core_terminals::{pane_error, pass_a_minute, press_open_again, terminal_opens, typed};
use super::moved_agents::{place_worker, unlist_worker, worker_listed};
use super::reconnecting::{drawn, lose_the_session, print_older_lines, worker_on_another_machine};
use super::{
    close_browser, end_session, focus_terminal_pane, terminal_screen_text, type_terminal_text,
    wait_for_terminal_text, wait_until,
};
use crate::{
    desktop::{
        Browser,
        agent_status::AgentState,
        tests::{FakeCore, FakeReply, HeldReply},
    },
    view::{Settled, remote::CONNECTION_LOST},
};

const CHECKS: &[&str] = &["terminal_registration_v1"];
const CHECKS_NOTHING: &[&str] = &[];
const ANOTHER: &str = "another-registration";
const NO_LONGER: &str = "This pane's agent is no longer registered as worker.";

/// The registration that each open of a terminal expected, if any.
fn expected(core: &FakeCore) -> Vec<Option<String>> {
    let asked = core.requests();
    let opens = asked.iter().filter(|r| r.path == "/api/terminals/open");
    opens
        .map(|open| {
            let open = open.json();
            let expected = open.get("expected_registration_id")?;
            Some(expected.as_str().expect("never null").to_owned())
        })
        .collect()
}

fn listed(window: WindowHandle<Browser>, vcx: &VisualTestContext) -> Option<String> {
    window
        .read_with(vcx, |browser, _| {
            browser.active_agents()?.registration_id("worker")
        })
        .unwrap()
}

/// A pane whose agent's name changed hands, and whose connection was lost then.
struct Lost {
    core: FakeCore,
    _dir: tempfile::TempDir,
    window: WindowHandle<Browser>,
    vcx: VisualTestContext,
    pane: String,
    /// The roster read under way, which still lists the pane's own agent.
    read: Option<HeldReply>,
    /// How often a terminal was opened before the loss.
    opens: usize,
    /// What the session of the agent that has the name now received.
    theirs: Option<Arc<Mutex<Vec<Value>>>>,
}

impl Lost {
    /// The name is that of the agent registered as `now`, or nobody's, which only
    /// the roster read after the one under way says. "a" is typed while the pane
    /// opens its terminal again.
    fn once_the_name_is(now: Option<&str>, label: &str, cx: &mut TestAppContext) -> Self {
        let core = FakeCore::start_listing(label, CHECKS);
        let (dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
        print_older_lines(&core, window, &mut vcx, &pane);
        focus_terminal_pane(window, &mut vcx, &pane);

        let own = worker_listed(&core, "other-machine", "busy", None);
        let read = core.enqueue_held("GET", "/api/agents", own);
        unlist_worker(&core);
        core.withdraw_remote_terminal("worker");
        let theirs = now.map(|now| {
            list_another(&core, now);
            core.enable_remote_terminal("worker", "type", 80, 20, b"SOMEONE_ELSE".to_vec())
        });
        core.register("worker", now);
        read.wait_arrived();
        vcx.run_until_parked();

        let opens = terminal_opens(&core);
        let typed = Rc::new(Cell::new(false));
        let _typing = window
            .update(&mut vcx, |browser, window, cx| {
                let view = browser.terminals[&pane].read(cx).terminal_view().unwrap();
                let (pane, typed) = (pane.clone(), typed.clone());
                // The pane heard it before, and has begun to open.
                cx.subscribe_in(&view, window, move |browser, _, _: &Settled, window, cx| {
                    assert!(browser.terminals[&pane].read(cx).is_connecting());
                    typed.set(true);
                    window.defer(cx, |window, cx| {
                        window.dispatch_keystroke(Keystroke::parse("a").unwrap(), cx);
                    });
                })
            })
            .unwrap();
        core.end_remote_terminal("connection_lost");
        wait_until(&mut vcx, window, |browser, cx| {
            typed.get() && !browser.terminals[&pane].read(cx).is_connecting()
        });
        Self {
            core,
            _dir: dir,
            window,
            vcx,
            pane,
            read: Some(read),
            opens,
            theirs,
        }
    }

    fn screen(&self) -> String {
        terminal_screen_text(self.window, &self.vcx, &self.pane)
    }

    fn error(&self) -> Option<String> {
        pane_error(self.window, &self.vcx, &self.pane)
    }

    /// Whether it says that another agent has the name.
    fn names_another(&mut self) -> bool {
        drawn("name-is-anothers", self.window, &mut self.vcx, &self.pane).0
    }

    /// Let the read under way end, and wait for a later one that lists `now`.
    fn read_until_listed(&mut self, now: Option<&str>) {
        if let Some(read) = self.read.take() {
            read.release();
        }
        wait_until(&mut self.vcx, self.window, |browser, _| {
            let agents = browser.active_agents().unwrap();
            match now {
                Some(now) => agents.registration_id("worker").as_deref() == Some(now),
                None => agents.absent("worker"),
            }
        });
    }

    /// Wait until the pane has a session again.
    fn wait_for_a_session(&mut self) {
        wait_until(&mut self.vcx, self.window, |browser, cx| {
            let terminal = browser.terminals[&self.pane].read(cx);
            terminal.error().is_none() && !terminal.is_connecting()
        });
    }
}

/// Serve a roster in which the name is the pane's own agent's again, and let Core
/// open its terminal.
fn give_the_name_back(core: &FakeCore, own: &str) {
    list_another(core, own);
    core.enable_remote_terminal("worker", "type", 80, 20, b"ITS_OWN_AGAIN".to_vec());
    core.register("worker", Some(own));
}

/// Serve a roster in which the name is that of the agent registered as `now`.
fn list_another(core: &FakeCore, now: &str) {
    let agents = worker_listed(core, "other-machine", "busy", Some(now));
    core.route("GET", "/api/agents", agents);
}

/// Not for a moment, and no key goes to that agent. A person's Open again opens it,
/// also before a roster lists it, and it gets nothing of the pane's own agent.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_shows_nothing_of_the_agent_that_took_its_name_until_a_person_asks(
    cx: &mut TestAppContext,
) {
    let mut lost = Lost::once_the_name_is(Some(ANOTHER), "name-taken", cx);
    let screen = lost.screen();
    assert!(!screen.contains("SOMEONE_ELSE"), "{screen:?}");
    let said = lost.window.read_with(&lost.vcx, |browser, cx| {
        let view = browser.terminals[&lost.pane].read(cx).terminal_view();
        view.unwrap().read(cx).input_error()
    });
    let said = said.unwrap().unwrap_or_default();
    assert!(said.contains("was not sent"), "of the key: {said:?}");
    type_terminal_text(&mut lost.vcx, "b");
    pass_a_minute(&mut lost.vcx);
    assert_eq!(terminal_opens(&lost.core), lost.opens + 1, "by itself");
    assert_eq!(lost.error().as_deref(), Some(NO_LONGER));
    assert!(!lost.names_another(), "no roster says who has the name");
    assert!(typed(lost.theirs.as_ref().unwrap()).is_empty());

    let received = lost
        .core
        .enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    press_open_again(&mut lost.vcx);
    lost.wait_for_a_session();
    type_terminal_text(&mut lost.vcx, "b");
    lost.core.repaint_remote_terminal(b"SOMEONE_ELSE");
    wait_for_terminal_text(lost.window, &mut lost.vcx, &lost.pane, "SOMEONE_ELSE");
    focus_terminal_pane(lost.window, &mut lost.vcx, &lost.pane);
    type_terminal_text(&mut lost.vcx, "c");
    wait_until(&mut lost.vcx, lost.window, |_, _| {
        typed(&received).last().is_some_and(|last| last == "c")
    });
    assert_eq!(typed(&received), ["c"]);
    lost.vcx.simulate_keystrokes("shift-home");
    lost.vcx.run_until_parked();
    lost.vcx.refresh().unwrap();
    let screen = lost.screen();
    assert!(!screen.contains("OLD_LINE") && !screen.contains("FIRST_SCREEN"));
    lost.vcx.simulate_keystrokes("shift-end");

    // Its agent is the one that a later read lists, not the one still listed.
    lost.read_until_listed(Some(ANOTHER));
    let again = b"SOMEONE_ELSE_AGAIN".to_vec();
    lost.core
        .enable_remote_terminal("worker", "type", 80, 20, again);
    end_session(lost.window, &mut lost.vcx, &lost.pane, || {
        lost.core.end_remote_terminal("connection_lost");
    });
    wait_for_terminal_text(lost.window, &mut lost.vcx, &lost.pane, "ELSE_AGAIN");
    let expected = expected(&lost.core);
    assert_eq!(expected.last().unwrap().as_deref(), Some(ANOTHER));
    close_browser(lost.window, &mut lost.vcx);
}

/// Core refuses the open also when nobody has the name, and does not say which.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_says_that_another_agent_has_its_name_only_once_a_roster_does(cx: &mut TestAppContext) {
    let mut lost = Lost::once_the_name_is(None, "name-forgotten", cx);
    assert_eq!(lost.error().as_deref(), Some(NO_LONGER));
    assert!(!lost.names_another(), "before a read");
    lost.read_until_listed(None);
    pass_a_minute(&mut lost.vcx);
    assert_eq!(lost.error().as_deref(), Some(NO_LONGER));
    assert!(!lost.names_another(), "nobody has it");

    list_another(&lost.core, ANOTHER);
    lost.read_until_listed(Some(ANOTHER));
    assert!(lost.names_another());
    pass_a_minute(&mut lost.vcx);
    assert_eq!(terminal_opens(&lost.core), lost.opens + 1, "by itself");

    unlist_worker(&lost.core);
    lost.read_until_listed(None);
    assert!(!lost.names_another(), "nobody has it any more");
    close_browser(lost.window, &mut lost.vcx);
}

/// An agent is stopped to be renamed, so the roster may still list it as stopped
/// when Core refuses the open. The card that offers its start says so then.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn the_card_of_a_stopped_agent_says_that_it_lost_its_name(cx: &mut TestAppContext) {
    let core = FakeCore::start_listing("name-lost-stopped", CHECKS);
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    place_worker(&core, "other-machine", "offline");
    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().unwrap().get("worker").state == AgentState::Offline
    });
    core.withdraw_remote_terminal("worker");
    core.register("worker", None);
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    wait_until(&mut vcx, window, |browser, cx| {
        let terminal = browser.terminals[&pane].read(cx);
        terminal.error() == Some(NO_LONGER) && terminal.shows_stopped_agent()
    });
    assert!(drawn("stopped-card", window, &mut vcx, &pane).0);
    let reason = drawn("terminal-launch-result", window, &mut vcx, &pane).0;
    assert!(reason, "the card says why");
    close_browser(window, &mut vcx);
}

/// A person opened the agent that has the name, and no roster has named it yet. If
/// that session is lost, a third agent may have the name by then.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_lost_session_of_an_agent_that_no_roster_named_is_left_to_a_person(cx: &mut TestAppContext) {
    const THIRD: &str = "third-registration";
    let mut lost = Lost::once_the_name_is(Some(ANOTHER), "name-taken-twice", cx);
    press_open_again(&mut lost.vcx);
    wait_for_terminal_text(lost.window, &mut lost.vcx, &lost.pane, "SOMEONE_ELSE");
    list_another(&lost.core, THIRD);
    lost.core.register("worker", Some(THIRD));
    let third = b"THE_THIRD".to_vec();
    lost.core
        .enable_remote_terminal("worker", "type", 80, 20, third);
    end_session(lost.window, &mut lost.vcx, &lost.pane, || {
        lost.core.end_remote_terminal("connection_lost");
    });
    pass_a_minute(&mut lost.vcx);
    assert_eq!(terminal_opens(&lost.core), lost.opens + 2, "by itself");
    assert_eq!(lost.error().as_deref(), Some(CONNECTION_LOST));

    lost.read_until_listed(Some(THIRD));
    assert!(lost.names_another());
    pass_a_minute(&mut lost.vcx);
    assert_eq!(terminal_opens(&lost.core), lost.opens + 2, "after a read");
    press_open_again(&mut lost.vcx);
    wait_for_terminal_text(lost.window, &mut lost.vcx, &lost.pane, "THE_THIRD");
    close_browser(lost.window, &mut lost.vcx);
}

/// A rename keeps an agent's registration, so it can get its name back. Its pane
/// then goes on by itself, as after a stop, and still names its agent.
#[gpui::test]
fn a_pane_goes_on_by_itself_once_its_agent_has_the_name_again(cx: &mut TestAppContext) {
    let mut lost = Lost::once_the_name_is(Some(ANOTHER), "name-returned", cx);
    let own = expected(&lost.core).pop().flatten().unwrap();
    lost.read_until_listed(Some(ANOTHER));
    give_the_name_back(&lost.core, &own);
    wait_for_terminal_text(lost.window, &mut lost.vcx, &lost.pane, "ITS_OWN_AGAIN");
    assert_eq!(terminal_opens(&lost.core), lost.opens + 2);
    assert_eq!(expected(&lost.core).pop().flatten(), Some(own));
    assert!(typed(lost.theirs.as_ref().unwrap()).is_empty());
    close_browser(lost.window, &mut lost.vcx);
}

/// It can also have the name again before any roster lists another. The read that
/// was under way when Core refused the open says nothing of that, the next does.
#[gpui::test]
fn only_a_read_begun_after_the_refusal_gives_an_agent_its_name_back(cx: &mut TestAppContext) {
    let mut lost = Lost::once_the_name_is(None, "name-returned-unread", cx);
    let own = expected(&lost.core).pop().flatten().unwrap();
    give_the_name_back(&lost.core, &own);
    let listed = worker_listed(&lost.core, "other-machine", "busy", None);
    let next = lost.core.enqueue_held("GET", "/api/agents", listed);
    lost.read.take().unwrap().release();
    next.wait_arrived();
    pass_a_minute(&mut lost.vcx);
    lost.vcx.refresh().unwrap();
    pass_a_minute(&mut lost.vcx);
    assert_eq!(terminal_opens(&lost.core), lost.opens + 1, "too early");

    next.release();
    wait_for_terminal_text(lost.window, &mut lost.vcx, &lost.pane, "ITS_OWN_AGAIN");
    assert_eq!(terminal_opens(&lost.core), lost.opens + 2);
    assert_eq!(expected(&lost.core).pop().flatten(), Some(own));
    close_browser(lost.window, &mut lost.vcx);
}

/// An older Core opens whichever session has the name. While nobody is listed under
/// it, that may be another agent's: the pane drops it once, and leaves it to a
/// person.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_tries_a_session_that_may_be_anothers_only_once(cx: &mut TestAppContext) {
    let core = FakeCore::start_listing("name-unchecked-forgotten", CHECKS_NOTHING);
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    unlist_worker(&core);
    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().unwrap().absent("worker")
    });
    core.enable_remote_terminal("worker", "type", 80, 20, b"SOMEONE_ELSE".to_vec());
    let opens = terminal_opens(&core);
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    pass_a_minute(&mut vcx);
    assert_eq!(terminal_opens(&core), opens + 1);
    assert!(!drawn("reconnecting", window, &mut vcx, &pane).0);
    assert!(!terminal_screen_text(window, &vcx, &pane).contains("SOMEONE_ELSE"));

    core.enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    press_open_again(&mut vcx);
    wait_until(&mut vcx, window, |browser, cx| {
        let terminal = browser.terminals[&pane].read(cx);
        terminal.error().is_none() && !terminal.is_connecting()
    });
    let screen = terminal_screen_text(window, &vcx, &pane);
    assert!(!screen.contains("FIRST_SCREEN"), "{screen:?}");
    close_browser(window, &mut vcx);
}

/// While no roster can be read, a person's Open again goes by the name alone, as
/// Core would refuse the pane's own agent once more.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_person_opens_the_agent_that_took_the_name_while_no_roster_can_be_read(
    cx: &mut TestAppContext,
) {
    let mut lost = Lost::once_the_name_is(Some(ANOTHER), "name-taken-unread", cx);
    lost.read_until_listed(Some(ANOTHER));
    assert!(lost.names_another());
    // As after half a minute of failed reads, which only the real clock brings.
    let unread = FakeReply::raw(503, "");
    let read = lost.core.enqueue_held("GET", "/api/agents", unread);
    read.wait_arrived();
    lost.vcx.run_until_parked();
    lost.window
        .update(&mut lost.vcx, |browser, _, cx| {
            browser.active_agents().unwrap().update(Snapshot {
                error: Some("Agents are unavailable"),
                ..Default::default()
            });
            cx.notify();
        })
        .unwrap();
    assert!(lost.names_another(), "as the last roster said");
    press_open_again(&mut lost.vcx);
    wait_for_terminal_text(lost.window, &mut lost.vcx, &lost.pane, "SOMEONE_ELSE");
    assert_eq!(terminal_opens(&lost.core), lost.opens + 2);
    read.release();
    close_browser(lost.window, &mut lost.vcx);
}

/// A pane that has shown its agent names it to a Core that checks it, and to no
/// other: an older one is asked as before.
#[gpui::test]
fn a_pane_names_the_agent_it_expects_only_to_a_core_that_checks_it(cx: &mut TestAppContext) {
    for (label, capabilities) in [("name-checked", CHECKS), ("name-unchecked", CHECKS_NOTHING)] {
        let core = FakeCore::start_listing(label, capabilities);
        let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
        let own = listed(window, &vcx).filter(|_| !capabilities.is_empty());
        core.enable_remote_terminal("worker", "type", 80, 20, b"SECOND_SCREEN".to_vec());
        end_session(window, &mut vcx, &pane, || {
            core.end_remote_terminal("connection_lost");
        });
        wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
        assert_eq!(expected(&core), [None, own], "{label}");
        close_browser(window, &mut vcx);
    }
}

/// However often the agent's machine cannot open it, the pane goes on naming its
/// agent.
#[gpui::test]
fn a_pane_never_asks_by_the_name_alone_after_a_refusal(cx: &mut TestAppContext) {
    let core = FakeCore::start_listing("name-insisted", CHECKS);
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    let own = listed(window, &vcx);
    let busy = FakeReply::refused(503, "unavailable", "The terminal is unavailable.");
    let busy = (busy, "The terminal is unavailable.");
    lose_the_session(&core, window, &mut vcx, &pane, "connection_lost", busy);
    pass_a_minute(&mut vcx);
    let expected = expected(&core);
    assert!(expected.len() > 3, "it goes on trying");
    assert!(own.is_some() && expected[1..].iter().all(|sent| *sent == own));
    close_browser(window, &mut vcx);
}
