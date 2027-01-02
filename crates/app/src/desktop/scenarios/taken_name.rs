//! A pane opens its terminal by its agent's name, which can be another agent's by
//! then before any roster says so. Core checks whose name it is before it opens
//! anything.

use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, Mutex},
    time::Instant,
};

use agent_interface_roster::Snapshot;
use gpui::{Keystroke, TestAppContext, VisualTestContext, WindowHandle};
use serde_json::{Value, json};

use super::core_terminals::{pane_error, pass_a_minute, press_open_again, terminal_opens, typed};
use super::moved_agents::{place_worker, unlist_worker, worker_listed};
use super::reconnecting::{
    drawn, find_profile_at, lose_the_session, print_older_lines, resolve_the_profile_again,
    resolve_the_profile_unseen, show_tab, worker_on_another_machine,
};
use super::{
    SCENARIO_TIMEOUT, close_browser, end_session, focus_terminal_pane, open_bound_browser,
    route_default_core, terminal_screen_text, type_terminal_text, wait_for_save,
    wait_for_terminal_text, wait_until,
};
use crate::{
    desktop::{
        Browser,
        agent_status::{AgentState, LiveAgents},
        tests::{FakeCore, FakeReply, HeldReply, click_around, draws},
    },
    view::{
        Settled, TerminalView,
        remote::{CONNECTION_LOST, PROCESS_EXITED},
    },
};

pub(super) const ANOTHER: &str = "another-registration";
const THIRD: &str = "019a7b201f007a528b136c4d2e9f0a99";
pub(super) const NO_LONGER: &str = "This pane's agent is no longer registered as worker.";

/// The registration that each open of a terminal expected, if any.
pub(super) fn expected(core: &FakeCore) -> Vec<Option<String>> {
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

pub(super) fn listed(window: WindowHandle<Browser>, vcx: &VisualTestContext) -> Option<String> {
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
        let core = FakeCore::start(label);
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

    /// What `read` finds in the terminal it shows.
    fn view<T>(&self, read: impl FnOnce(&TerminalView) -> T) -> T {
        self.window
            .read_with(&self.vcx, |browser, cx| {
                let view = browser.terminals[&self.pane].read(cx).terminal_view();
                read(view.expect("a terminal").read(cx))
            })
            .unwrap()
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

/// Serve a roster in which the name is the pane's own agent's again, in `state`, and
/// let Core open its terminal.
fn give_the_name_back(core: &FakeCore, own: &str, state: &str) {
    let agents = worker_listed(core, "other-machine", state, Some(own));
    core.route("GET", "/api/agents", agents);
    core.enable_remote_terminal("worker", "type", 80, 20, b"ITS_OWN_AGAIN".to_vec());
    core.register("worker", Some(own));
}

/// Serve a roster in which the name is that of the agent registered as `now`.
pub(super) fn list_another(core: &FakeCore, now: &str) {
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
    let said = lost.view(|view| view.input_error()).unwrap_or_default();
    assert!(said.contains("was not sent"), "of the key: {said:?}");
    type_terminal_text(&mut lost.vcx, "b");
    pass_a_minute(&mut lost.vcx);
    // A session that had opened would have its own screen by now, and take keys.
    type_terminal_text(&mut lost.vcx, "x");
    let theirs = lost.theirs.clone().unwrap();
    wait_until(&mut lost.vcx, lost.window, |browser, cx| {
        let view = browser.terminals[&lost.pane].read(cx).terminal_view();
        view.unwrap().read(cx).ended() || !typed(&theirs).is_empty()
    });
    let shown = lost.screen().contains("SOMEONE_ELSE");
    let got = typed(&theirs);
    assert_eq!(
        (shown, got),
        (false, Vec::new()),
        "their screen, and our keys"
    );
    assert_eq!(terminal_opens(&lost.core), lost.opens + 1, "by itself");
    assert_eq!(lost.error().as_deref(), Some(NO_LONGER));
    assert!(!lost.names_another(), "no roster says who has the name");

    let received = lost
        .core
        .enable_remote_terminal("worker", "type", 80, 20, Vec::new());
    press_open_again(&mut lost.vcx);
    lost.wait_for_a_session();
    assert!(!lost.view(|view| view.shows_last_screen()));
    type_terminal_text(&mut lost.vcx, "b");
    lost.core.repaint_remote_terminal(b"SOMEONE_ELSE");
    wait_for_terminal_text(lost.window, &mut lost.vcx, &lost.pane, "SOMEONE_ELSE");
    focus_terminal_pane(lost.window, &mut lost.vcx, &lost.pane);
    type_terminal_text(&mut lost.vcx, "c");
    wait_until(&mut lost.vcx, lost.window, |_, _| {
        typed(&received).last().is_some_and(|last| last == "c")
    });
    assert_eq!(typed(&received), ["c"]);
    assert_eq!(lost.view(|view| view.screen_top()), Some(0), "lines above");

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

    // Its error stays, so nothing but that read says that it is to be drawn.
    wait_for_a_draw(lost.window, &mut lost.vcx, &lost.pane, || {
        unlist_worker(&lost.core);
    });
    lost.read_until_listed(None);
    assert!(!lost.names_another(), "nobody has it any more");
    close_browser(lost.window, &mut lost.vcx);
}

/// A pane that Core refused to open while every roster still lists its agent as
/// stopped, and the read under way then.
fn refused_once_stopped(
    core: &FakeCore,
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    WindowHandle<Browser>,
    VisualTestContext,
    String,
    HeldReply,
) {
    let (dir, window, mut vcx, pane) = worker_on_another_machine(core, cx);
    place_worker(core, "other-machine", "offline");
    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().unwrap().get("worker").state == AgentState::Offline
    });
    let stopped = worker_listed(core, "other-machine", "offline", None);
    let read = core.enqueue_held("GET", "/api/agents", stopped);
    read.wait_arrived();
    core.withdraw_remote_terminal("worker");
    core.register("worker", Some(ANOTHER));
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    wait_until(&mut vcx, window, |browser, cx| {
        let terminal = browser.terminals[&pane].read(cx);
        terminal.error() == Some(NO_LONGER) && terminal.shows_stopped_agent()
    });
    (dir, window, vcx, pane, read)
}

/// Draw what asked for it, and run what waits for the next frame. A refresh would
/// draw everything, and so hide that nothing asked for it.
fn frame(vcx: &mut VisualTestContext) {
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.simulate_next_frame(cx);
    });
    vcx.run_until_parked();
}

/// Draw what is still due until `pane` comes to rest, and give its terminal: a later
/// draw is then due to what happens next.
fn settle(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    pane: &str,
) -> gpui::EntityId {
    let terminal = window
        .read_with(vcx, |browser, _| browser.terminals[pane].entity_id())
        .unwrap();
    let end = Instant::now() + SCENARIO_TIMEOUT;
    let (mut before, mut quiet) = (draws(terminal), Instant::now());
    while quiet.elapsed().as_millis() < 300 {
        assert!(Instant::now() < end, "the pane never came to rest");
        frame(vcx);
        let now = draws(terminal);
        if now != before {
            (before, quiet) = (now, Instant::now());
        }
        std::thread::yield_now();
    }
    terminal
}

/// How many roster reads are in.
fn reads(window: WindowHandle<Browser>, vcx: &VisualTestContext) -> u64 {
    let read = window.read_with(vcx, |browser, _| {
        browser.active_agents().unwrap().observed_seq()
    });
    read.unwrap()
}

/// Let `change` happen, and wait until a roster read since is in and `pane` is drawn
/// anew because of it.
fn wait_for_a_draw(
    window: WindowHandle<Browser>,
    vcx: &mut VisualTestContext,
    pane: &str,
    change: impl FnOnce(),
) {
    let terminal = settle(window, vcx, pane);
    let (drawn, read) = (draws(terminal), reads(window, vcx));
    change();
    let end = Instant::now() + SCENARIO_TIMEOUT;
    while reads(window, vcx) == read || draws(terminal) == drawn {
        let read = reads(window, vcx) != read;
        assert!(Instant::now() < end, "not drawn, a read since: {read}");
        frame(vcx);
        std::thread::yield_now();
    }
}

/// An agent is stopped to be renamed, so the roster may still list it as stopped
/// when Core refuses the open. Its card would start whichever agent has the name.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_offers_no_start_of_an_agent_that_lost_its_name(cx: &mut TestAppContext) {
    let core = FakeCore::start("name-lost-stopped");
    let (_dir, window, mut vcx, pane, read) = refused_once_stopped(&core, cx);
    assert!(!drawn("stopped-card", window, &mut vcx, &pane).0);
    assert!(drawn("reopen-remote", window, &mut vcx, &pane).0);

    let other = worker_listed(&core, "other-machine", "offline", Some(ANOTHER));
    core.route("GET", "/api/agents", other);
    // The other one can be started, and the card says that it is another.
    read.release();
    wait_until(&mut vcx, window, |browser, _| {
        let agents = browser.active_agents().unwrap();
        agents.registration_id("worker").as_deref() == Some(ANOTHER)
    });
    assert!(drawn("stopped-card", window, &mut vcx, &pane).0);
    assert!(drawn("terminal-launch-result", window, &mut vcx, &pane).0);
    close_browser(window, &mut vcx);
}

/// The registration of the stopped agent whose card [`shown_stopped`] draws.
const SHOWN: &str = "019a7b201f007a528b136c4d2e9f0a17";

/// The roster once it lists the agent registered as `now`, stopped, as the worker.
fn stopped_as(now: &str) -> Snapshot {
    let mut snapshot = Snapshot::default();
    let listed = json!({ "items": [{
        "name": "worker", "registration_id": now, "runtime": "codex",
        "state": "offline", "online": false,
        "machine": { "id": "other-machine", "name": "laptop" }
    }] });
    snapshot.update(listed.to_string().as_bytes());
    snapshot
}

/// The card of a stopped agent, no more rosters read by themselves, and where its
/// Resume is.
fn shown_stopped(
    core: &FakeCore,
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    WindowHandle<Browser>,
    VisualTestContext,
    LiveAgents,
    gpui::Point<gpui::Pixels>,
) {
    let (dir, window, mut vcx, pane) = worker_on_another_machine(core, cx);
    end_session(window, &mut vcx, &pane, || {
        core.stop_remote_terminal("worker")
    });
    let stopped = worker_listed(core, "other-machine", "offline", Some(SHOWN));
    core.route("GET", "/api/agents", stopped);
    wait_until(&mut vcx, window, |browser, cx| {
        let agents = browser.active_agents().unwrap();
        agents.registration_id("worker").as_deref() == Some(SHOWN)
            && browser.terminals[&pane].read(cx).shows_stopped_agent()
    });
    let agents = window.read_with(&vcx, |browser, _| browser.active_agents().cloned());
    let agents = agents.unwrap().unwrap();
    agents.stop_updates();
    assert!(drawn("stopped-card", window, &mut vcx, &pane).0);
    let resume = vcx.debug_bounds("resume-agent").expect("Resume").center();
    (dir, window, vcx, agents, resume)
}

const START: &str = "/api/agents/worker/start";

/// Resume starts the agent that the card was drawn for, also when the roster gives
/// the name to a third one by the press. A press that began on the one's button and
/// ends on the other's starts neither.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_resume_names_the_agent_that_the_card_is_of(cx: &mut TestAppContext) {
    let core = FakeCore::start_listing("resume-names", &["agent_start_restart_registration_v1"]);
    let (_dir, window, mut vcx, agents, resume) = shown_stopped(&core, cx);
    let since = core.request_cursor();
    let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::none());
    vcx.simulate_mouse_down(resume, left, none);
    agents.update(stopped_as(THIRD));
    vcx.refresh().unwrap();
    let next = vcx.debug_bounds("resume-agent").expect("the third one's");
    assert!(
        next.contains(&resume),
        "{next:?} is not where the press began"
    );
    vcx.simulate_mouse_up(resume, left, none);
    vcx.run_until_parked();
    assert!(
        core.requests()[since..]
            .iter()
            .all(|asked| asked.path != START)
    );

    agents.update(stopped_as(SHOWN));
    vcx.refresh().unwrap();
    click_around(&mut vcx, resume, || {
        agents.update(stopped_as(THIRD));
    });
    let request = super::wait_for_request(&core, &mut vcx, since, "POST", START);
    let sent = json!({ "resume": true, "wait": true, "expected_registration_id": SHOWN });
    assert_eq!(request.json(), sent);
    close_browser(window, &mut vcx);
}

/// A Core that can't check a start starts whoever has the name, so the pane opens that
/// one's terminal.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_opens_whom_an_older_core_started(cx: &mut TestAppContext) {
    let core = FakeCore::start("resume-older");
    let started = json!({
        "ok": true, "session": "worker", "already_existed": false, "ready": "not_waited"
    });
    core.route("POST", START, FakeReply::ok(started));
    let (_dir, window, mut vcx, agents, resume) = shown_stopped(&core, cx);
    let since = core.request_cursor();
    click_around(&mut vcx, resume, || {
        agents.update(stopped_as(THIRD));
    });
    let request = super::wait_for_request(&core, &mut vcx, since, "POST", START);
    assert_eq!(request.json(), json!({ "resume": true, "wait": true }));
    wait_until(&mut vcx, window, |_, _| {
        expected(&core).last().unwrap().as_deref() == Some(THIRD)
    });
    close_browser(window, &mut vcx);
}

/// A person's Open again goes by the name. When it finds no session, the pane waits for
/// the next roster, as every pane does, and then says why. It shows no card of an agent
/// that only an older roster lists. Once one read since lists it just the same, the card
/// is right.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_says_why_open_again_failed_until_a_newer_roster_lists_its_agent(cx: &mut TestAppContext) {
    let core = FakeCore::start("name-lost-open-again");
    let (_dir, window, mut vcx, pane, read) = refused_once_stopped(&core, cx);
    press_open_again(&mut vcx);
    wait_until(&mut vcx, window, |browser, cx| {
        let terminal = browser.terminals[&pane].read(cx);
        terminal.error() == Some("The agent has no running session.") && !terminal.is_connecting()
    });
    assert!(!drawn("stopped-card", window, &mut vcx, &pane).0);

    // The read that was under way when Core refused the open says nothing new of who
    // has the name.
    let listed = worker_listed(&core, "other-machine", "offline", None);
    let next = core.enqueue_held("GET", "/api/agents", listed);
    read.release();
    next.wait_arrived();
    vcx.run_until_parked();
    assert!(!drawn("stopped-card", window, &mut vcx, &pane).0);
    assert!(drawn("reopen-remote", window, &mut vcx, &pane).0);
    let said = pane_error(window, &vcx, &pane);
    assert_eq!(said.as_deref(), Some("The agent has no running session."));

    // The next one lists it just the same, so nothing but the pane asks for a draw.
    wait_for_a_draw(window, &mut vcx, &pane, || next.release());
    let (card, _) = drawn("stopped-card", window, &mut vcx, &pane);
    let stopped = window.read_with(&vcx, |browser, cx| {
        browser.terminals[&pane].read(cx).shows_stopped_agent()
    });
    let said = pane_error(window, &vcx, &pane);
    assert!(card, "stopped: {stopped:?}, said: {said:?}");
    close_browser(window, &mut vcx);
}

/// An agent that has its name again can still be stopped, as no roster ever said
/// otherwise. The pane then no longer says that the name is not its agent's.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_shows_its_stopped_agent_that_has_the_name_again(cx: &mut TestAppContext) {
    let core = FakeCore::start("name-returned-stopped");
    let (_dir, window, mut vcx, pane, read) = refused_once_stopped(&core, cx);
    let opens = terminal_opens(&core);
    core.register("worker", listed(window, &vcx).as_deref());

    wait_for_a_draw(window, &mut vcx, &pane, || read.release());
    wait_until(&mut vcx, window, |browser, cx| {
        let terminal = browser.terminals[&pane].read(cx);
        terminal.error() != Some(NO_LONGER) && !terminal.is_connecting()
    });
    assert!(drawn("stopped-card", window, &mut vcx, &pane).0);
    pass_a_minute(&mut vcx);
    assert_eq!(terminal_opens(&core), opens + 1, "it has no session");
    close_browser(window, &mut vcx);
}

/// A person opened the agent that took the name, which no roster ever names. A
/// third agent has the name by now.
fn taken_twice(label: &str, cx: &mut TestAppContext) -> Lost {
    let mut lost = Lost::once_the_name_is(Some(ANOTHER), label, cx);
    unlist_worker(&lost.core);
    press_open_again(&mut lost.vcx);
    wait_for_terminal_text(lost.window, &mut lost.vcx, &lost.pane, "SOMEONE_ELSE");
    lost.core.register("worker", Some(THIRD));
    let third = b"THE_THIRD".to_vec();
    lost.core
        .enable_remote_terminal("worker", "type", 80, 20, third);
    lost
}

impl Lost {
    fn lose_the_connection(&mut self) {
        end_session(self.window, &mut self.vcx, &self.pane, || {
            self.core.end_remote_terminal("connection_lost");
        });
        self.stays_shut();
    }

    /// Whether its agent is still reached through Core, not over this machine's tmux.
    fn is_remote(&self) -> bool {
        self.window
            .read_with(&self.vcx, |browser, cx| {
                let terminal = browser.terminals[&self.pane].read(cx);
                let attachment = terminal.target.leaf.attachment.as_ref().unwrap();
                attachment.remote_profile.is_some()
            })
            .unwrap()
    }

    /// The pane says that the connection was lost, and opens nothing by itself.
    fn stays_shut(&mut self) {
        pass_a_minute(&mut self.vcx);
        assert_eq!(terminal_opens(&self.core), self.opens + 2, "by itself");
        assert_eq!(self.error().as_deref(), Some(CONNECTION_LOST));
        assert!(!self.screen().contains("THE_THIRD"));
    }
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_lost_session_of_an_agent_that_no_roster_named_is_left_to_a_person(cx: &mut TestAppContext) {
    let mut lost = taken_twice("name-taken-twice", cx);
    lost.lose_the_connection();
    list_another(&lost.core, THIRD);
    lost.read_until_listed(Some(THIRD));
    lost.stays_shut();
    press_open_again(&mut lost.vcx);
    wait_for_terminal_text(lost.window, &mut lost.vcx, &lost.pane, "THE_THIRD");
    close_browser(lost.window, &mut lost.vcx);
}

/// A roster that lists nobody has not named the agent either.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_roster_that_lists_nobody_names_no_agent(cx: &mut TestAppContext) {
    let mut lost = taken_twice("name-taken-twice-unlisted", cx);
    lost.read_until_listed(None);
    lost.lose_the_connection();
    list_another(&lost.core, THIRD);
    lost.read_until_listed(Some(THIRD));
    lost.stays_shut();
    close_browser(lost.window, &mut lost.vcx);
}

/// Nor does the pane follow the name to another machine then.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_left_to_a_person_does_not_move(cx: &mut TestAppContext) {
    let mut lost = taken_twice("name-taken-twice-here", cx);
    lost.lose_the_connection();
    let here = lost.core.connection().identity().installation_id.clone();
    let third = worker_listed(&lost.core, &here, "busy", Some(THIRD));
    lost.core.route("GET", "/api/agents", third);
    lost.read_until_listed(Some(THIRD));
    lost.stays_shut();
    assert!(lost.is_remote());
    close_browser(lost.window, &mut lost.vcx);
}

/// Nor while it has no terminal, as its profile was resolved again unseen.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_left_to_a_person_does_not_move_without_a_terminal(cx: &mut TestAppContext) {
    let mut lost = taken_twice("name-taken-twice-unseen", cx);
    lost.read_until_listed(None);
    lost.lose_the_connection();
    let _cli = resolve_the_profile_unseen(&lost.core, lost.window, &mut lost.vcx);
    let here = lost.core.connection().identity().installation_id.clone();
    let third = worker_listed(&lost.core, &here, "busy", Some(THIRD));
    lost.core.route("GET", "/api/agents", third);
    lost.read_until_listed(Some(THIRD));
    wait_for_save(lost.window, &mut lost.vcx);

    show_tab(lost.window, &mut lost.vcx, 1);
    wait_until(&mut lost.vcx, lost.window, |browser, _| {
        browser.terminals.contains_key(&lost.pane)
    });
    assert!(lost.is_remote());
    lost.stays_shut();
    close_browser(lost.window, &mut lost.vcx);
}

/// Another pane's Open again can resolve the profile anew, which gives this pane a new
/// terminal. That one asks for nothing in the person's place either, also if the
/// session was there until then.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_left_to_a_person_stays_so_once_its_profile_is_resolved_again(cx: &mut TestAppContext) {
    for (label, ended, said) in [
        ("name-taken-exited", Some("process_exited"), PROCESS_EXITED),
        ("name-taken-resolved", None, CONNECTION_LOST),
    ] {
        let mut lost = taken_twice(label, cx);
        lost.read_until_listed(None);
        let _cli = find_profile_at(&lost.core, lost.window, &mut lost.vcx);
        if let Some(ended) = ended {
            end_session(lost.window, &mut lost.vcx, &lost.pane, || {
                lost.core.end_remote_terminal(ended);
            });
        }
        resolve_the_profile_again(lost.window, &mut lost.vcx, &lost.pane);
        pass_a_minute(&mut lost.vcx);
        lost.vcx.refresh().unwrap();
        let opens = terminal_opens(&lost.core) - lost.opens;
        let error = lost.error();
        assert_eq!((opens, error.as_deref()), (2, Some(said)), "{label}");

        press_open_again(&mut lost.vcx);
        wait_for_terminal_text(lost.window, &mut lost.vcx, &lost.pane, "THE_THIRD");
        close_browser(lost.window, &mut lost.vcx);
    }
}

/// A rename keeps an agent's registration, so it can get its name back. Its pane
/// then goes on by itself, as after a stop, and still names its agent.
#[gpui::test]
fn a_pane_goes_on_by_itself_once_its_agent_has_the_name_again(cx: &mut TestAppContext) {
    let mut lost = Lost::once_the_name_is(Some(ANOTHER), "name-returned", cx);
    let own = expected(&lost.core).pop().flatten().unwrap();
    lost.read_until_listed(Some(ANOTHER));
    give_the_name_back(&lost.core, &own, "busy");
    wait_for_terminal_text(lost.window, &mut lost.vcx, &lost.pane, "ITS_OWN_AGAIN");
    assert_eq!(terminal_opens(&lost.core), lost.opens + 2);
    assert_eq!(expected(&lost.core).pop().flatten(), Some(own));
    assert!(typed(lost.theirs.as_ref().unwrap()).is_empty());
    close_browser(lost.window, &mut lost.vcx);
}

/// Its agent can be restarting when it gets its name back. That is no restart of a
/// session that the pane had, and it opens the agent as it would without one.
#[gpui::test]
fn a_restart_does_not_keep_a_pane_from_its_agent_that_has_the_name_again(cx: &mut TestAppContext) {
    let mut lost = Lost::once_the_name_is(Some(ANOTHER), "name-returned-restarting", cx);
    let own = expected(&lost.core).pop().flatten().unwrap();
    lost.read_until_listed(Some(ANOTHER));

    let restarted = json!({
        "name": "worker",
        "registration_id": own,
        "runtime": "codex",
        "restart": {"id": 7, "phase": "ready", "status": "finished"},
    });
    let inspect = "/api/agents/worker/inspect";
    lost.core.route("GET", inspect, FakeReply::ok(restarted));
    // It has the name again, and no session yet.
    lost.core.withdraw_remote_terminal("worker");
    lost.core.register("worker", Some(&own));
    let stopped = worker_listed(&lost.core, "other-machine", "offline", Some(&own));
    let mut agents: Value = serde_json::from_str(&stopped.body).unwrap();
    for agent in agents["items"].as_array_mut().unwrap() {
        if agent["name"] == "worker" {
            agent["restart"] = json!({"id": 7, "phase": "starting", "status": "pending"});
        }
    }
    lost.core.route("GET", "/api/agents", FakeReply::ok(agents));
    wait_until(&mut lost.vcx, lost.window, |browser, _| {
        let agents = browser.active_agents().unwrap();
        agents.get("worker").restart.is_some()
    });

    give_the_name_back(&lost.core, &own, "busy");
    pass_a_minute(&mut lost.vcx);
    wait_for_terminal_text(lost.window, &mut lost.vcx, &lost.pane, "ITS_OWN_AGAIN");
    let opens = terminal_opens(&lost.core);
    pass_a_minute(&mut lost.vcx);
    assert_eq!(terminal_opens(&lost.core), opens, "once it is open");
    assert_eq!(expected(&lost.core).pop().flatten(), Some(own));
    close_browser(lost.window, &mut lost.vcx);
}

/// Nor does it matter that nothing is known of the agent's state.
#[gpui::test]
fn a_pane_opens_its_agent_that_has_the_name_again_in_an_unknown_state(cx: &mut TestAppContext) {
    let mut lost = Lost::once_the_name_is(Some(ANOTHER), "name-returned-unknown", cx);
    let own = expected(&lost.core).pop().flatten().unwrap();
    lost.read_until_listed(Some(ANOTHER));
    give_the_name_back(&lost.core, &own, "unknown");
    wait_for_terminal_text(lost.window, &mut lost.vcx, &lost.pane, "ITS_OWN_AGAIN");
    assert_eq!(expected(&lost.core).pop().flatten(), Some(own));
    close_browser(lost.window, &mut lost.vcx);
}

/// An agent can have its name again on another machine than before. The pane then
/// moves there, and says until then only how its session ended.
#[gpui::test]
fn a_pane_moves_to_its_agent_that_has_the_name_again_elsewhere(cx: &mut TestAppContext) {
    let mut lost = Lost::once_the_name_is(Some(ANOTHER), "name-returned-here", cx);
    let own = expected(&lost.core).pop().flatten().unwrap();
    lost.read_until_listed(Some(ANOTHER));
    // A pane moves only once no other save is under way.
    let saving = |lost: &mut Lost, saving: bool| {
        lost.window
            .update(&mut lost.vcx, |browser, _, _| browser.saving = saving)
            .unwrap();
    };
    saving(&mut lost, true);
    let here = lost.core.connection().identity().installation_id.clone();
    let agents = worker_listed(&lost.core, &here, "busy", Some(&own));
    lost.core.route("GET", "/api/agents", agents);
    lost.read_until_listed(Some(&own));
    assert_eq!(lost.error().as_deref(), Some(PROCESS_EXITED));

    saving(&mut lost, false);
    wait_until(&mut lost.vcx, lost.window, |browser, cx| {
        let terminal = browser.terminals[&lost.pane].read(cx);
        let attachment = terminal.target.leaf.attachment.as_ref().unwrap();
        attachment.remote_profile.is_none()
    });
    assert_eq!(
        terminal_opens(&lost.core),
        lost.opens + 1,
        "none through Core"
    );
    close_browser(lost.window, &mut lost.vcx);
}

/// It can also have the name again before any roster lists another. The read that
/// was under way when Core refused the open says nothing of that, the next does.
#[gpui::test]
fn only_a_read_begun_after_the_refusal_gives_an_agent_its_name_back(cx: &mut TestAppContext) {
    let mut lost = Lost::once_the_name_is(None, "name-returned-unread", cx);
    let own = expected(&lost.core).pop().flatten().unwrap();
    give_the_name_back(&lost.core, &own, "busy");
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

/// A pane names the agent it expects on every open and reconnect.
#[gpui::test]
fn a_pane_names_the_agent_it_expects(cx: &mut TestAppContext) {
    let core = FakeCore::start("name-checked");
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    let own = listed(window, &vcx);
    core.enable_remote_terminal("worker", "type", 80, 20, b"SECOND_SCREEN".to_vec());
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    wait_for_terminal_text(window, &mut vcx, &pane, "SECOND_SCREEN");
    assert_eq!(expected(&core), [own.clone(), own]);
    close_browser(window, &mut vcx);
}

/// However often the agent's machine cannot open it, the pane goes on naming its
/// agent.
#[gpui::test]
fn a_pane_never_asks_by_the_name_alone_after_a_refusal(cx: &mut TestAppContext) {
    let core = FakeCore::start("name-insisted");
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    let own = listed(window, &vcx);
    let busy = FakeReply::refused(503, "unavailable", "The terminal is unavailable.");
    let busy = (busy, "The terminal is unavailable.");
    lose_the_session(&core, window, &mut vcx, &pane, "connection_lost", busy);
    pass_a_minute(&mut vcx);
    let expected = expected(&core);
    assert!(expected.len() > 3, "it goes on trying");
    assert!(own.is_some() && expected.iter().all(|sent| *sent == own));
    close_browser(window, &mut vcx);
}

/// Serve one review under way, started by the worker registered as `registration`,
/// and give what the agents panel calls its row.
fn list_review(core: &FakeCore, registration: &str) -> &'static str {
    let mut runs: Value = serde_json::from_str(include_str!(
        "../../../../roster/src/profiles/runs/fixtures/runs.json"
    ))
    .unwrap();
    let mut review = runs["items"][0].take();
    review["agent"] = json!("worker");
    review["agent_id"] = json!(registration);
    review["session"] = json!("run-0193a1b2c3d47e5f8a9b0c1d2e3f4a60");
    runs["items"] = json!([review]);
    core.route("GET", "/api/runs", FakeReply::ok(runs));
    "run-/run-0193a1b2c3d47e5f8a9b0c1d2e3f4a60"
}

/// While the list of runs can't be read, the last one stands for up to half a
/// minute. The roster can name another agent by then, and the panel does not show
/// the run as that one's.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_run_is_not_shown_under_the_agent_that_took_the_name(cx: &mut TestAppContext) {
    let core = FakeCore::start("name-taken-run");
    route_default_core(&core);
    core.route(
        "GET",
        "/api/agents",
        worker_listed(&core, "other-machine", "busy", Some(SHOWN)),
    );
    let row = list_review(&core, SHOWN);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        let agents = browser.active_agents();
        agents.is_some_and(|agents| agents.activity("worker").is_some())
    });
    let painted = |vcx: &mut VisualTestContext| {
        // Drawn before it returns; `vcx.refresh()` leaves it to the next update.
        vcx.update(|window, _| window.refresh());
        vcx.debug_bounds(row).is_some()
    };
    assert!(painted(&mut vcx), "its own agent's");

    core.route("GET", "/api/runs", FakeReply::raw(503, ""));
    list_another(&core, ANOTHER);
    wait_until(&mut vcx, window, |browser, _| {
        let agents = browser.active_agents().unwrap();
        agents.registration_id("worker").as_deref() == Some(ANOTHER)
    });
    // By the second of these reads the first has failed, and the run was kept.
    for _ in 0..2 {
        core.wait_for_request(core.request_cursor(), "GET", "/api/runs");
    }
    vcx.run_until_parked();
    let kept = window.read_with(&vcx, |browser, _| {
        let runs = browser.active_agents().unwrap().runs_of(SHOWN);
        runs.active().len()
    });
    assert_eq!(kept.unwrap(), 1);
    assert!(!painted(&mut vcx), "another agent's");

    list_review(&core, ANOTHER);
    wait_until(&mut vcx, window, |browser, _| {
        let agents = browser.active_agents().unwrap();
        agents.activity("worker").is_some()
    });
    assert!(painted(&mut vcx), "one that the other agent started");
    close_browser(window, &mut vcx);
}
