//! What a pane does when its client is detached, tmux is slow to answer, its
//! session is gone, or its repaint stalls.

use super::*;
use crate::desktop::tests::{BrowserHarness, FakeCore, FakeReply, HeldReply, allow_external_wakes};
use agent_interface_model::Attachment;
use agent_interface_roster::{Snapshot, profiles::Change};
use agent_interface_test_support::{TmuxServer, short_temp_dir};
use gpui::TestAppContext;
use std::{
    cell::Cell,
    os::unix::net::{UnixListener, UnixStream},
    path::Path,
    rc::Rc,
    time::Duration,
};

const RUN_VIEW: &str = "run-0123456789abcdef0123456789abcdef";
const SIGN_IN: &str = "sign-in-fixture";
const WAITING: &str = "Waiting for this session. Reconnecting automatically.";
/// The reconnect task's tick.
const TICK: Duration = Duration::from_secs(2);
/// Waits for work already under way: no retry can come due.
const NO_TICK: Duration = Duration::ZERO;

struct Pane {
    core: FakeCore,
    terminal: Entity<LiveTerminal>,
    /// How often it said its sign-in ended.
    ended: Rc<Cell<usize>>,
}

/// A pane of the bound profile whose tmux server listens at `socket`.
fn open(session: &str, socket: &Path, cx: &mut TestAppContext) -> Pane {
    let core = FakeCore::start_with_tmux("session-end", Some(socket.to_owned()));
    // Routed, so that every attempt to attach is recorded.
    core.route("GET", "/api/profile", FakeReply::ok(core.identity_json()));
    show(core, session, None, cx)
}

fn show(
    core: FakeCore,
    session: &str,
    remote_profile: Option<String>,
    cx: &mut TestAppContext,
) -> Pane {
    let attachment = Attachment {
        remote_profile,
        session: session.into(),
        source_socket: None,
    };
    show_leaf(core, Some(attachment), cx)
}

fn show_leaf(core: FakeCore, attachment: Option<Attachment>, cx: &mut TestAppContext) -> Pane {
    allow_external_wakes(cx);
    let target = Target {
        connection: Some(core.connection()),
        leaf: Leaf {
            id: "123456abcdef".into(),
            cwd: None,
            empty: false,
            view: None,
            attachment,
        },
        directory: None,
        source: Err("bound to a profile".into()),
    };
    let terminal = cx.new(|cx| LiveTerminal::new(target, None, None, cx));
    let ended = Rc::new(Cell::new(0));
    let counted = ended.clone();
    cx.update(|cx| {
        cx.subscribe(&terminal, move |_, _: &SignInEnded, _| {
            counted.set(counted.get() + 1);
        })
        .detach();
    });
    Pane {
        core,
        terminal,
        ended,
    }
}

fn attached(terminal: &LiveTerminal, cx: &gpui::App) -> bool {
    terminal.view.is_some()
        && !terminal.connecting
        && terminal.error.is_none()
        && !terminal.client_gone(cx)
}

/// Attached through another view than `first`.
fn attached_again(first: Option<gpui::EntityId>) -> impl Fn(&LiveTerminal, &gpui::App) -> bool {
    move |terminal, cx| {
        attached(terminal, cx) && terminal.view.as_ref().map(|view| view.entity_id()) != first
    }
}

impl Pane {
    /// The message under its last output.
    fn says(&self, cx: &TestAppContext) -> Option<String> {
        self.terminal.read_with(cx, |terminal, cx| {
            drawn(
                &terminal.restarts,
                terminal.error.as_deref(),
                terminal.error_is_end,
                terminal.view.is_some() && !terminal.client_gone(cx),
                None,
                true,
                terminal.error.as_deref() == Some(SIGN_IN_ENDED),
            )
            .ended
            .map(|ended| ended.message)
        })
    }

    fn view(&self, cx: &TestAppContext) -> Option<gpui::EntityId> {
        self.terminal.read_with(cx, |terminal, _| {
            terminal.view.as_ref().map(|view| view.entity_id())
        })
    }

    /// Wait until `check` holds, moving the app's clock by `tick` each turn.
    #[track_caller]
    fn wait(
        &self,
        what: &str,
        tick: Duration,
        cx: &mut TestAppContext,
        check: impl Fn(&LiveTerminal, &gpui::App) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            cx.run_until_parked();
            if self.terminal.read_with(cx, &check) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "no {what}; the pane says {:?}, with error {:?}",
                self.says(cx),
                self.terminal.read_with(cx, |pane, _| pane.error.clone())
            );
            if !tick.is_zero() {
                cx.executor().advance_clock(tick);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// It ends once and is not tried again.
    #[track_caller]
    fn ends(&self, session: &str, tick: Duration, cx: &mut TestAppContext) {
        if session == SIGN_IN {
            self.wait("end of the sign-in", tick, cx, |_, _| self.ended.get() > 0);
        } else {
            self.wait("end of the run view", tick, cx, |terminal, _| {
                terminal.error.as_deref() == Some(RUN_VIEW_ENDED)
            });
        }
        let asked = self.core.requests().len();
        for _ in 0..5 {
            cx.executor().advance_clock(Duration::from_secs(60));
            cx.run_until_parked();
        }
        assert_eq!(self.core.requests().len(), asked, "an ended one was tried");
        assert_eq!(self.ended.get(), usize::from(session == SIGN_IN));
    }
}

fn session_on(server: &TmuxServer, session: &str) {
    server
        .run(&["new-session", "-d", "-s", session, "cat"])
        .unwrap();
}

/// The client is detached, as by `tmux attach -d` elsewhere, and the session
/// lives on.
fn attaches_again_after_a_detach(session: &str, cx: &mut TestAppContext) {
    let server = TmuxServer::start().unwrap();
    session_on(&server, session);
    let pane = open(session, &server.socket().unwrap(), cx);
    pane.wait("first attach", NO_TICK, cx, attached);
    let first = pane.view(cx);
    server
        .run(&["detach-client", "-s", &format!("={session}")])
        .unwrap();
    pane.wait("attach after the detach", TICK, cx, attached_again(first));
    assert_eq!(pane.ended.get(), 0, "a live sign-in was said to have ended");
}

#[gpui::test]
fn a_run_view_attaches_again_after_a_detach(cx: &mut TestAppContext) {
    attaches_again_after_a_detach(RUN_VIEW, cx);
}

#[gpui::test]
fn a_sign_in_attaches_again_after_a_detach(cx: &mut TestAppContext) {
    attaches_again_after_a_detach(SIGN_IN, cx);
}

/// A shell is opened again only once the lost view says what became of its
/// input, or the next view would not know of it.
#[gpui::test]
fn a_lost_shell_waits_for_the_answer_to_its_last_input(cx: &mut TestAppContext) {
    let server = TmuxServer::start().unwrap();
    session_on(&server, "shell");
    let core = FakeCore::start_with_tmux("shell-end", Some(server.socket().unwrap()));
    let mut shell = core.identity_json();
    core.route("GET", "/api/profile", FakeReply::ok(shell.clone()));
    shell["schema_version"] = 1.into();
    shell["shell_id"] = "123456abcdef".into();
    shell["session"] = "shell".into();
    core.route("POST", "/api/profile/shells", FakeReply::ok(shell));
    let pane = show_leaf(core, None, cx);
    pane.wait("first attach", NO_TICK, cx, attached);
    let first = pane.view(cx);
    let lost = pane
        .terminal
        .read_with(cx, |terminal, _| terminal.view.clone().unwrap());
    lost.read_with(cx, |view, _| view.await_an_answer());
    server.run(&["detach-client", "-s", "=shell"]).unwrap();
    pane.wait("end of the client", NO_TICK, cx, move |terminal, _| {
        terminal.error_is_end || terminal.view.as_ref().map(|view| view.entity_id()) != first
    });
    assert_eq!(pane.view(cx), first, "opened again before the answer");

    answered_in_part(&pane, &lost, cx);
}

/// The view that takes the place of `lost` says what became of its last input,
/// which is answered only now.
#[track_caller]
fn answered_in_part(pane: &Pane, lost: &Entity<TerminalView>, cx: &mut TestAppContext) {
    let first = Some(lost.entity_id());
    let said = crate::view::remote::SENT_IN_PART;
    lost.update(cx, |view, cx| view.take_answer(Some(said.into()), cx));
    pane.wait(
        "attach after the answer",
        NO_TICK,
        cx,
        attached_again(first),
    );
    let message = pane.terminal.read_with(cx, |terminal, cx| {
        terminal.view.as_ref().unwrap().read(cx).message()
    });
    assert!(
        message.as_ref().is_some_and(|now| now.starts_with(said)),
        "{message:?}"
    );
}

/// tmux can take longer over a long paste than another window takes to connect.
/// That one waits for it too, or the paste is cut and nobody says so. The window
/// chosen last is the one shown then.
#[gpui::test]
fn another_window_waits_for_the_answer_to_the_last_input(cx: &mut TestAppContext) {
    let server = TmuxServer::start().unwrap();
    session_on(&server, "worker");
    for _ in 0..2 {
        server
            .run(&["new-window", "-d", "-t", "=worker:", "cat"])
            .unwrap();
    }
    let pane = open("worker", &server.socket().unwrap(), cx);
    pane.wait("first attach", NO_TICK, cx, attached);
    let (lost, others) = pane.terminal.read_with(cx, |terminal, _| {
        let windows = terminal.windows_for_header().into_iter();
        let others: Vec<_> = windows.filter(|(_, shown)| !shown).collect();
        (terminal.view.clone().unwrap(), others)
    });
    lost.read_with(cx, |view, _| view.await_an_answer());
    let [(second, _), (third, _)] = others.try_into().unwrap();
    let attempts = || CONNECTION_ATTEMPTS.load(std::sync::atomic::Ordering::Relaxed);
    let before = attempts();
    let drawn_again = Rc::new(Cell::new(false));
    let told = drawn_again.clone();
    cx.update(|cx| cx.observe(&pane.terminal, move |_, _| told.set(true)))
        .detach();
    for window in [second, third.clone()] {
        pane.terminal
            .update(cx, |terminal, cx| terminal.select_window(window, cx));
        cx.run_until_parked();
        assert!(drawn_again.take(), "the pane does not show that it waits");
        // Far longer than a window takes to connect.
        let end = Instant::now() + Duration::from_millis(500);
        while Instant::now() < end {
            cx.run_until_parked();
            let shown = pane.view(cx);
            assert_eq!(shown, Some(lost.entity_id()), "shown before the answer");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    assert_eq!(attempts(), before, "connected before the answer");

    answered_in_part(&pane, &lost, cx);
    let shown = pane
        .terminal
        .read_with(cx, |terminal, _| terminal.selected_window.clone());
    assert_eq!(shown, Some(third), "not the window chosen last");
}

/// The first attempt gets no answer in time, and a later one does.
fn attaches_once_tmux_answers(session: &str, cx: &mut TestAppContext) {
    let server = TmuxServer::start().unwrap();
    session_on(&server, session);
    let dir = tempfile::tempdir_in(short_temp_dir()).unwrap();
    let socket = dir.path().join("tmux.sock");
    // It takes connections and never answers, as a stalled server does, and
    // needs no process to be stopped.
    let silent = UnixListener::bind(&socket).unwrap();
    let pane = open(session, &socket, cx);
    pane.wait("failed attempt", NO_TICK, cx, |terminal, _| {
        !terminal.connecting && terminal.error.is_some()
    });
    assert_eq!(
        (pane.says(cx).as_deref(), pane.ended.get()),
        (Some(WAITING), 0)
    );
    // Replaced in one step: a socket that is missing or refuses means that no
    // server is there.
    let answering = dir.path().join("answering.sock");
    std::os::unix::fs::symlink(server.socket().unwrap(), &answering).unwrap();
    std::fs::rename(&answering, &socket).unwrap();
    drop(silent);
    pane.wait("attach once tmux answers", TICK, cx, attached);
    assert_eq!(pane.ended.get(), 0);
}

#[gpui::test]
fn a_run_view_attaches_once_a_slow_tmux_answers(cx: &mut TestAppContext) {
    attaches_once_tmux_answers(RUN_VIEW, cx);
}

#[gpui::test]
fn a_sign_in_attaches_once_a_slow_tmux_answers(cx: &mut TestAppContext) {
    attaches_once_tmux_answers(SIGN_IN, cx);
}

#[gpui::test]
fn a_session_that_is_gone_ends_its_pane(cx: &mut TestAppContext) {
    for session in [RUN_VIEW, SIGN_IN] {
        for whole_server in [false, true] {
            let server = TmuxServer::start().unwrap();
            session_on(&server, session);
            let socket = server.socket().unwrap();
            let pane = open(session, &socket, cx);
            pane.wait("first attach", NO_TICK, cx, attached);
            if whole_server {
                server.run(&["kill-server"]).unwrap();
            } else {
                server
                    .run(&["kill-session", "-t", &format!("={session}")])
                    .unwrap();
            }
            // A server that was killed may still be exiting when it is asked.
            pane.ends(session, if whole_server { TICK } else { NO_TICK }, cx);
            // So does a saved pane opened afterwards.
            let deadline = Instant::now() + Duration::from_secs(5);
            while whole_server && UnixStream::connect(&socket).is_ok() {
                assert!(Instant::now() < deadline, "the server did not exit");
                std::thread::sleep(Duration::from_millis(5));
            }
            open(session, &socket, cx).ends(session, NO_TICK, cx);
        }
    }
}

const REGISTRATION: &str = "019a7b201f007a528b136c4d2e9f0a17";

/// What the Core `label` lists of `worker`, an agent of its machine: it cannot say
/// what the agent does, nor, unless that is `online`, whether it runs.
fn listed(label: &str, online: bool) -> Snapshot {
    let agents = serde_json::json!({ "items": [{
        "name": "worker", "registration_id": REGISTRATION,
        "state": "unknown", "state_source": "default", "online": online,
        "machine": { "id": format!("machine-{label}"), "name": "laptop" },
    }] });
    let mut snapshot = Snapshot::default();
    snapshot.update(agents.to_string().as_bytes());
    snapshot
}

/// A window with the pane of `worker`, of which the Core `label` does not know
/// whether it runs. There is no session: no tmux server listens at Core's socket.
fn without_a_session(
    label: &str,
    cx: &mut TestAppContext,
) -> (BrowserHarness, gpui::VisualTestContext) {
    let (harness, mut vcx) = BrowserHarness::start(Some(label), false, listed(label, false), cx);
    harness
        .window
        .update(&mut vcx, |browser, _, cx| {
            browser.layout.as_mut().unwrap().navigate_mut(|model| {
                model.attach(Some(Attachment {
                    remote_profile: None,
                    session: "worker".into(),
                    source_socket: None,
                }))
            });
            cx.notify();
        })
        .unwrap();
    until(&harness, &mut vcx, "word that the session is gone", missed);
    (harness, vcx)
}

/// Draw the window with what it knows by now. After `refresh` alone the next look at
/// a mark still finds the drawing before: the new one is made once that look is over.
fn draw(harness: &BrowserHarness, vcx: &mut gpui::VisualTestContext) {
    let window = harness.window;
    window.update(vcx, |_, _, cx| cx.notify()).unwrap();
}

/// Let the window read `snapshot` of its Core, and draw it.
fn read(harness: &BrowserHarness, vcx: &mut gpui::VisualTestContext, snapshot: Snapshot) {
    harness.agents.as_ref().unwrap().update(snapshot);
    draw(harness, vcx);
}

fn missed(terminal: &LiveTerminal, _: &gpui::App) -> bool {
    terminal.missing && !terminal.connecting
}

/// Wait for work already under way until `check` holds for the window's pane.
#[track_caller]
fn until(
    harness: &BrowserHarness,
    vcx: &mut gpui::VisualTestContext,
    what: &str,
    check: impl Fn(&LiveTerminal, &gpui::App) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        vcx.run_until_parked();
        draw(harness, vcx);
        let holds = harness.window.read_with(vcx, |browser, cx| {
            let mut panes = browser.terminals.values().map(|pane| pane.read(cx));
            panes.any(|pane| check(pane, cx))
        });
        if holds.unwrap() {
            return;
        }
        assert!(Instant::now() < deadline, "no {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Core may not have learned yet whether an agent of this machine runs. Its pane
/// then says so without alarm, and how to start it. The trouble of one that runs
/// stays as it is, and one that has stopped gets its card.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_pane_without_its_session_says_that_nobody_knows_yet_whether_its_agent_runs(
    cx: &mut TestAppContext,
) {
    let label = "pane-unheard";
    let (harness, mut vcx) = without_a_session(label, cx);
    let agents = harness.agents.clone().unwrap();
    let mut shows = |snapshot: Snapshot| {
        read(&harness, &mut vcx, snapshot);
        [
            "ended-without-alarm",
            "unheard-agent",
            "unheard-agent-waits",
            "stopped-card",
            "resume-agent",
            "start-agent",
        ]
        .map(|name| vcx.debug_bounds(name).is_some())
    };
    let unheard = [true, true, false, false, false, false];
    let mut stopped = listed(label, false);
    assert_eq!(shows(stopped.clone()), unheard);
    assert_eq!(shows(listed(label, true)), [false; 6], "it runs");
    assert_eq!(shows(stopped.clone()), unheard, "Core started anew");
    // Its menu offers no start then, so the pane names none.
    agents.set_tmux_mismatch(Some("The tmux server here is of another version.".into()));
    let waits = [true, false, true, false, false, false];
    assert_eq!(shows(stopped.clone()), waits, "tmux does not fit");
    agents.set_tmux_mismatch(None);
    assert_eq!(shows(stopped.clone()), unheard, "tmux fits again");
    assert!(stopped.apply(&Change::State {
        agent: "worker".into(),
        registration_id: REGISTRATION.into(),
        state: "offline".into(),
        reason: None,
        since: None,
        issue: None,
    }));
    assert_eq!(shows(stopped), [false, false, false, true, true, true]);
    harness.close(&mut vcx);
}

/// After a window could not be shown, the client shown before is kept, with its
/// input held back. Its error is copied all the same, not what that one shows.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn an_error_over_a_client_that_is_kept_is_copied(cx: &mut TestAppContext) {
    const WHY: &str = "The window could not be shown.";
    let label = "kept-client";
    let server = TmuxServer::start().unwrap();
    session_on(&server, "worker");
    let core = FakeCore::start_with_tmux(label, Some(server.socket().unwrap()));
    let (harness, mut vcx) = BrowserHarness::start_on(Some(core), false, listed(label, true), cx);
    let attachment = Attachment {
        remote_profile: None,
        session: "worker".into(),
        source_socket: None,
    };
    let window = harness.window;
    window
        .update(&mut vcx, |browser, _, cx| {
            let layout = browser.layout.as_mut().unwrap();
            layout.navigate_mut(|model| model.attach(Some(attachment)));
            cx.notify();
        })
        .unwrap();
    until(&harness, &mut vcx, "session", attached);
    until(&harness, &mut vcx, "screen", |terminal, cx| {
        terminal.view.as_ref().unwrap().read(cx).has_screen()
    });
    let pane = window
        .read_with(&vcx, |browser, _| {
            browser.terminals.values().next().unwrap().clone()
        })
        .unwrap();
    // As `start_window` leaves it once the fallback has failed too.
    pane.update(&mut vcx, |terminal, cx| {
        let view = terminal.view.clone().unwrap();
        view.update(cx, |view, _| view.suspend_input());
        terminal.error = Some(WHY.into());
        cx.notify();
    });
    draw(&harness, &mut vcx);
    vcx.run_until_parked();
    let said = vcx.debug_bounds("ended-message").unwrap();
    let space = &crate::desktop::design::tokens().space;
    let inset = gpui::point(gpui::px(space.s12 + 1.), gpui::px(space.s8 + 3.));
    let (from, to) = (said.origin + inset, said.bottom_right() - inset);
    let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::none());
    vcx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
    vcx.simulate_mouse_move(from, None, none);
    vcx.simulate_mouse_down(from, left, none);
    vcx.run_until_parked();
    vcx.simulate_mouse_move(to, left, none);
    vcx.simulate_mouse_up(to, left, none);
    vcx.run_until_parked();
    let took = window
        .update(&mut vcx, |_, window, cx| {
            pane.read(cx).has_focus(window, cx)
        })
        .unwrap();
    vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    let copied = vcx.read_from_clipboard().and_then(|item| item.text());
    harness.close(&mut vcx);
    let copied = copied.unwrap_or_default();
    assert!(copied.contains(WHY), "{copied}");
    assert!(!took, "the client that is kept has the keys");
}

/// Copy pressed while a card's words are dragged over does not reach the program
/// in the terminal beside it, which had the keys until the press. On a Mac
/// Command-C interrupts nothing.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn copy_in_a_drag_over_a_card_does_not_interrupt_the_terminal_beside_it(cx: &mut TestAppContext) {
    let server = TmuxServer::start().unwrap();
    // Control-C ends `cat`, and its session with it.
    session_on(&server, "live");
    let core = FakeCore::start_with_tmux("drag-beside", Some(server.socket().unwrap()));
    let profile = core.profile_id().to_owned();
    let states = [("live", "idle"), ("worker", "offline")];
    let snapshot = Snapshot {
        states: states
            .map(|(name, state)| (name.into(), state.into()))
            .into(),
        observed_at: Some(Instant::now()),
        ..Default::default()
    };
    let (harness, mut vcx) = BrowserHarness::start_on(Some(core), false, snapshot, cx);
    let window = harness.window;
    let attach = |vcx: &mut gpui::VisualTestContext, beside: bool, profile, session: &str| {
        let attachment = Attachment {
            remote_profile: profile,
            session: session.into(),
            source_socket: None,
        };
        let change = |browser: &mut crate::desktop::Browser,
                      _: &mut Window,
                      cx: &mut Context<crate::desktop::Browser>| {
            let layout = browser.layout.as_mut().unwrap();
            if beside {
                let right = agent_interface_model::Direction::Right;
                layout.navigate_mut(|model| model.split(right, "/work".into(), false));
            }
            layout.navigate_mut(|model| model.attach(Some(attachment)));
            cx.notify();
            browser.selected_pane_id().unwrap()
        };
        window.update(vcx, change).unwrap()
    };
    let live = attach(&mut vcx, false, None, "live");
    until(&harness, &mut vcx, "session", |terminal, cx| {
        attached(terminal, cx) && terminal.view.as_ref().unwrap().read(cx).has_screen()
    });
    attach(&mut vcx, true, Some(profile), "worker");
    until(&harness, &mut vcx, "card", |terminal, _| {
        terminal.target.remote().is_some() && !terminal.connecting && terminal.error.is_some()
    });
    draw(&harness, &mut vcx);
    vcx.run_until_parked();
    let none = gpui::Modifiers::none();
    let terminal = window
        .read_with(&vcx, |browser, _| browser.terminals[&live].clone())
        .unwrap();
    // As a shortcut for the pane beside chooses it.
    let choose_live = |vcx: &mut gpui::VisualTestContext| {
        window
            .update(vcx, |browser, window, cx| {
                let layout = browser.layout.as_mut().unwrap();
                layout.navigate_mut(|model| model.choose_pane(&live));
                browser.focus_selected(window, cx);
                cx.notify();
            })
            .unwrap();
        vcx.run_until_parked();
    };
    choose_live(&mut vcx);
    let keyed = |vcx: &mut gpui::VisualTestContext| {
        window
            .update(vcx, |_, window, cx| terminal.read(cx).has_focus(window, cx))
            .unwrap()
    };
    assert!(keyed(&mut vcx), "the live terminal has the keys");
    let card = vcx.debug_bounds("stopped-card").unwrap();
    let from = gpui::point(card.left() + gpui::px(16.), card.top() + gpui::px(16.));
    let to = card.bottom_right() - gpui::point(gpui::px(4.), gpui::px(3.));
    vcx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
    vcx.simulate_mouse_move(from, None, none);
    vcx.simulate_mouse_down(from, gpui::MouseButton::Left, none);
    vcx.run_until_parked();
    vcx.simulate_mouse_move(to, gpui::MouseButton::Left, none);
    vcx.run_until_parked();
    vcx.simulate_keystrokes("ctrl-c");
    let copied = vcx.read_from_clipboard().and_then(|item| item.text());
    vcx.simulate_mouse_up(to, gpui::MouseButton::Left, none);
    choose_live(&mut vcx);
    vcx.simulate_keystrokes("s t i l l");
    let deadline = Instant::now() + Duration::from_secs(5);
    let shown = loop {
        vcx.run_until_parked();
        let screen = server.run(&["capture-pane", "-p", "-t", "=live:"]);
        let screen = screen.unwrap_or_else(|error| format!("gone: {error}"));
        if screen.contains("still") || Instant::now() > deadline {
            break screen;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    harness.close(&mut vcx);
    assert_eq!(copied.as_deref(), Some("Not running"));
    assert!(shown.contains("still"), "cat was interrupted: {shown}");
}

/// By the time somebody starts such an agent from its menu, its pane tries only
/// every half minute. It opens at its next tick, once Core says that the agent runs.
#[gpui::test]
fn a_pane_opens_at_once_when_the_agent_nobody_knew_about_runs(cx: &mut TestAppContext) {
    let server = TmuxServer::start().unwrap();
    session_on(&server, "worker");
    let label = "pane-heard";
    let (harness, mut vcx) = without_a_session(label, cx);
    // The tries after 1, 2, 4, 8 and 16 ticks; the next one comes 15 ticks later.
    for _ in 0..16 {
        vcx.executor().advance_clock(TICK);
        until(&harness, &mut vcx, "end of a try", missed);
    }
    let core = harness.server.as_ref().unwrap().connection();
    std::os::unix::fs::symlink(server.socket().unwrap(), core.tmux_socket()).unwrap();
    read(&harness, &mut vcx, listed(label, true));
    vcx.executor().advance_clock(TICK);
    until(&harness, &mut vcx, "session after one tick", attached);
    harness.close(&mut vcx);
}

/// The missing repaint is simulated: this is how a pane takes a stall, not a
/// claim about what causes one.
#[gpui::test]
fn a_remote_pane_opens_again_after_a_stalled_repaint(cx: &mut TestAppContext) {
    let core = FakeCore::start("stalled-repaint");
    core.enable_remote_terminal("worker", "type", 80, 24, b"ready".to_vec());
    let profile = core.profile_id().to_owned();
    let pane = show(core, "worker", Some(profile), cx);
    pane.wait("first open", NO_TICK, cx, attached);
    let first = pane.view(cx);
    pane.core.drop_remote_output_without_repaint();
    // At once: no tick of the reconnect task is waited for.
    pane.wait("open after the stall", NO_TICK, cx, attached_again(first));
}

/// Its terminal can be left to a person between the making of a pane and the
/// open that follows it in the same turn. The pane then waits for one too.
#[gpui::test]
fn a_new_pane_left_to_a_person_before_it_opens_is_opened_by_one(cx: &mut TestAppContext) {
    let core = FakeCore::start("left-before-its-open");
    core.enable_remote_terminal("worker", "type", 80, 24, b"ready".to_vec());
    let profile = core.profile_id().to_owned();
    let mut pane = show(core, "worker", Some(profile), cx);
    let target = pane
        .terminal
        .read_with(cx, |terminal, _| terminal.target.clone());
    pane.terminal = cx.update(|cx| {
        let next = cx.new(|cx| LiveTerminal::new(target.clone(), None, None, cx));
        target.leave_to_a_person(cx);
        next
    });
    let (error, connecting) = pane.terminal.read_with(cx, |terminal, _| {
        (terminal.error.clone(), terminal.connecting)
    });
    assert_eq!(error.as_deref(), Some(crate::view::remote::ACCESS_ENDED));
    assert!(!connecting, "it waits for a person and for an open at once");
    pane.terminal
        .update(cx, |terminal, cx| terminal.reopen_remote(cx));
    pane.wait("open that a person asked for", NO_TICK, cx, attached);
}

/// A person can choose whichever has the name now while an open of the agent before is
/// under way. The pane then opens the one chosen, whatever Core says of the other.
#[gpui::test]
fn a_person_who_chose_during_an_open_gets_what_they_chose(cx: &mut TestAppContext) {
    const CHOSEN: &str = "The one chosen has no session.";
    let core = FakeCore::start("chosen-meanwhile");
    core.route_fn("POST", "/api/terminals/open", |open| {
        if open.json()["expected_registration_id"] == "own" {
            FakeReply::refused(403, "forbidden", "Not allowed to open the one before.")
        } else {
            FakeReply::refused(404, "not_found", CHOSEN)
        }
    });
    let profile = core.profile_id().to_owned();
    let pane = show(core, "worker", Some(profile), cx);
    pane.wait("first open fails", NO_TICK, cx, |terminal, _| {
        !terminal.connecting
    });
    pane.terminal.update(cx, |terminal, cx| {
        terminal.registration = Some("own".into());
        terminal.start(cx);
        // Nothing is listed yet, so this goes by the name.
        terminal.reopen_remote(cx);
        assert!(terminal.connecting && terminal.registration.is_none());
    });
    pane.wait("end of the opens", NO_TICK, cx, |terminal, _| {
        !terminal.connecting
    });
    let said = pane
        .terminal
        .read_with(cx, |terminal, _| terminal.error.clone());
    assert_eq!(said.as_deref(), Some(CHOSEN));
}

/// An unchecked open begun before the pane knew its registration is dropped if
/// the pane learns its registration while that open is in flight and the roster
/// moves the name to another agent before the stream arrives.
#[gpui::test]
fn an_unchecked_open_is_refused_if_another_agent_takes_the_name_in_flight(cx: &mut TestAppContext) {
    let core = FakeCore::start("unchecked-another");
    let profile = core.profile_id().to_owned();
    let identity = core.connection().identity().clone();
    let pane = show(core, "worker", Some(profile), cx);
    pane.wait("first open fails", NO_TICK, cx, |terminal, _| {
        !terminal.connecting && terminal.view.is_none()
    });
    let since = pane.core.request_cursor();
    pane.core
        .enable_remote_terminal("worker", "type", 80, 24, b"ready".to_vec());

    let snapshot = |reg: &str| {
        let agents = serde_json::json!({ "items": [{
            "name": "worker",
            "registration_id": reg,
            "state": "busy",
            "online": true,
            "machine": { "id": "other-machine", "name": "other" },
        }] });
        let mut snapshot = Snapshot::default();
        snapshot.update(agents.to_string().as_bytes());
        snapshot
    };
    let agents = crate::desktop::agent_status::LiveAgents::for_identity(identity, snapshot("own"));

    pane.terminal.update(cx, |terminal, cx| {
        assert!(terminal.registration.is_none());
        terminal.start(cx);
        assert!(terminal.connecting);
        terminal.set_restart(Some(("worker".into(), agents.clone())), cx);
        terminal.reopen_remote(cx);
        assert_eq!(terminal.registration.as_deref(), Some("own"));
        agents.update(snapshot("another"));
        terminal.set_restart(Some(("worker".into(), agents)), cx);
        assert!(terminal.connecting && terminal.may_be_another());
    });

    pane.wait("unchecked stream refused", NO_TICK, cx, |terminal, _| {
        !terminal.connecting
    });
    pane.terminal.read_with(cx, |terminal, cx| {
        assert!(!attached(terminal, cx));
        assert!(terminal.view.is_none());
        assert!(terminal.awaits_name);
    });
    let asked = pane.core.requests();
    let opens: Vec<_> = asked[since..]
        .iter()
        .filter(|r| r.path == "/api/terminals/open")
        .map(|open| open.json().get("expected_registration_id").cloned())
        .collect();
    assert_eq!(opens, [None]);
}

/// Core and the pane look at the same tmux: one reason is enough.
#[gpui::test]
fn an_agents_pane_gives_cores_reason_alone_for_a_tmux_that_does_not_fit(cx: &mut TestAppContext) {
    let (harness, mut vcx) = without_a_session("pane-tmux", cx);
    let agents = harness.agents.clone().unwrap();
    let own = "This terminal runs on tmux 3.5.";
    let said = "The tmux server here is of another version.";
    let pane = harness.window.read_with(&vcx, |browser, _| {
        browser.terminals.values().next().unwrap().clone()
    });
    let pane = pane.unwrap();
    let mut says = |core: Option<&str>| {
        pane.update(&mut vcx, |pane, _| {
            pane.error = Some(own.into());
            pane.mismatched = true;
        });
        agents.set_tmux_mismatch(core.map(str::to_owned));
        read(&harness, &mut vcx, listed("pane-tmux", false));
        vcx.run_until_parked();
        pane.read_with(&vcx, |pane, _| pane.says().unwrap().to_owned())
    };
    assert_eq!(says(Some(said)), said);
    assert_eq!(says(None), own);
    harness.close(&mut vcx);
}

/// The pane of the stopped agent `worker`, whose first open found no session.
struct Worker {
    pane: Pane,
    /// Where its sessions are, unless it runs on another machine.
    server: Option<TmuxServer>,
}

const EXITED: &str = "The CLI exited with status 17.";

impl Worker {
    fn stopped(remote: bool, cx: &mut TestAppContext) -> Self {
        let (pane, server) = if remote {
            let core = FakeCore::start("start-there");
            let profile = core.profile_id().to_owned();
            (show(core, "worker", Some(profile), cx), None)
        } else {
            let server = TmuxServer::start().unwrap();
            // The server outlives the worker's session.
            session_on(&server, "other");
            (open("worker", &server.socket().unwrap(), cx), Some(server))
        };
        pane.wait("failed first open", NO_TICK, cx, |terminal, _| {
            !terminal.connecting && terminal.error.is_some()
        });
        pane.terminal
            .update(cx, |terminal, _| terminal.agent = Some("worker".into()));
        Self { pane, server }
    }

    /// Resume it. Core gives `answer` once that is released.
    fn start(&self, answer: serde_json::Value, cx: &mut TestAppContext) -> HeldReply {
        let (path, answer) = ("/api/agents/worker/start", FakeReply::ok(answer));
        let held = self.pane.core.enqueue_held("POST", path, answer);
        self.pane.terminal.update(cx, |terminal, cx| {
            terminal.launch(Launch::Resume, terminal.listed_registration(), cx);
        });
        held.wait_arrived();
        held
    }

    /// Its session is there.
    fn runs(&self) {
        match &self.server {
            Some(server) => session_on(server, "worker"),
            None => {
                let screen = b"FIRST_SCREEN".to_vec();
                let core = &self.pane.core;
                core.enable_remote_terminal("worker", "type", 80, 20, screen);
            }
        }
    }

    fn exits(&self) {
        match &self.server {
            Some(server) => {
                server.run(&["kill-session", "-t", "=worker"]).unwrap();
            }
            None => self.pane.core.stop_remote_terminal("worker"),
        }
    }

    /// The roster lists it stopped, or running, as the next frame finds it.
    fn listed(&self, stopped: bool, cx: &mut TestAppContext) {
        let agent = stopped.then(|| "worker".to_owned());
        self.pane
            .terminal
            .update(cx, |terminal, cx| terminal.set_agent(agent, None, cx));
        self.heard(stopped, cx);
    }

    /// The roster lists it so while its pane is behind another tab.
    fn heard(&self, stopped: bool, cx: &mut TestAppContext) {
        self.heard_at(Instant::now(), stopped, cx);
    }

    /// Core says so, and the last whole read of the roster was at `read`.
    fn heard_at(&self, read: Instant, stopped: bool, cx: &mut TestAppContext) {
        let profile = self.pane.core.connection().identity().clone();
        let machine = match &self.server {
            Some(_) => profile.installation_id.clone(),
            None => "other-machine".into(),
        };
        let state = if stopped { "offline" } else { "starting" };
        let listed = serde_json::json!({ "items": [{
            "name": "worker", "registration_id": "019a7b201f007a528b136c4d2e9f0a17",
            "runtime": "codex", "state": state, "online": !stopped,
            "machine": { "id": machine, "name": "laptop" }
        }] });
        let mut snapshot = Snapshot::default();
        snapshot.update(listed.to_string().as_bytes());
        snapshot.observed_at = Some(read);
        let agents = crate::desktop::agent_status::LiveAgents::for_identity(profile, snapshot);
        self.pane.terminal.update(cx, |terminal, cx| {
            terminal.set_restart(Some(("worker".into(), agents)), cx);
        });
    }

    /// What the card would say its start came to.
    fn said(&self, cx: &TestAppContext) -> Option<String> {
        self.pane.terminal.read_with(cx, |terminal, _| {
            let result = terminal.launch_result.as_ref();
            result.map(|result| result.message())
        })
    }
}

fn exited() -> serde_json::Value {
    serde_json::json!({ "ok": false, "ready": "exited", "reason": EXITED })
}

fn started() -> serde_json::Value {
    serde_json::json!({
        "ok": true, "session": "worker", "already_existed": false, "ready": "ready"
    })
}

/// Core answers a start once the CLI is at its prompt, which can take a minute. The
/// pane opens when the roster lists the agent running, and the answer leaves it so.
#[gpui::test]
fn a_pane_opens_before_its_start_is_answered(cx: &mut TestAppContext) {
    for remote in [true, false] {
        let worker = Worker::stopped(remote, cx);
        let held = worker.start(started(), cx);
        worker.runs();
        worker.listed(false, cx);
        let pane = &worker.pane;
        pane.wait("open while the start is out", NO_TICK, cx, attached);
        let first = pane.view(cx);
        let launching = pane
            .terminal
            .read_with(cx, |terminal, _| terminal.launching);
        assert!(launching, "answered before");
        held.release();
        pane.wait("answer", NO_TICK, cx, |terminal, _| !terminal.launching);
        assert!(pane.terminal.read_with(cx, attached), "remote: {remote}");
        assert_eq!(pane.view(cx), first, "remote: {remote}, opened again");
    }
}

/// Core pushes that the agent runs, which is no read of the whole roster. The last one
/// can be from before the pane's last open found no session, and the next is far off.
#[gpui::test]
fn a_pane_opens_as_core_pushes_that_its_agent_runs(cx: &mut TestAppContext) {
    let read = Instant::now();
    let worker = Worker::stopped(true, cx);
    let _held = worker.start(started(), cx);
    worker.runs();
    worker.heard_at(read, false, cx);
    let opens = worker
        .pane
        .terminal
        .read_with(cx, |terminal, _| terminal.connecting);
    assert!(opens, "it waits for the next read");
}

/// A pane can have been trying again as its agent was started. Such a try finds no
/// session yet, which says nothing of the one that is on its way.
#[gpui::test]
fn a_start_ends_the_tries_from_before_it(cx: &mut TestAppContext) {
    let read = Instant::now();
    let worker = Worker::stopped(true, cx);
    let pane = &worker.pane;
    pane.terminal.update(cx, |terminal, cx| {
        terminal.remote_retry = true;
        terminal.sync_reconnect_task(cx);
        assert!(terminal.reconnect_task.is_some());
    });
    let opens = || {
        let asked = pane.core.requests();
        asked
            .iter()
            .filter(|asked| asked.path == "/api/terminals/open")
            .count()
    };
    let before = opens();
    let _held = worker.start(started(), cx);
    for _ in 0..5 {
        cx.executor().advance_clock(TICK);
        cx.run_until_parked();
    }
    assert_eq!(opens(), before, "it goes on trying");
    worker.runs();
    worker.heard_at(read, false, cx);
    pane.wait("open at the push", NO_TICK, cx, attached);
    assert_eq!(opens(), before + 1);
}

/// Such a pane still opens by itself where its start was refused and the agent is
/// started elsewhere later.
#[gpui::test]
fn a_refused_start_leaves_a_pane_that_was_trying_to_open(cx: &mut TestAppContext) {
    let worker = Worker::stopped(true, cx);
    let pane = &worker.pane;
    pane.terminal.update(cx, |terminal, _| {
        // As after an open that the service was away for.
        (terminal.remote_retry, terminal.remote_restarting) = (true, false);
    });
    worker.start(exited(), cx).release();
    pane.wait("answer", NO_TICK, cx, |terminal, _| !terminal.launching);
    assert_eq!(worker.said(cx).as_deref(), Some(EXITED));
    worker.listed(true, cx);
    worker.runs();
    worker.listed(false, cx);
    pane.wait("open of what was started elsewhere", NO_TICK, cx, attached);
}

/// The CLI exits in the open pane. The roster and Core's answer say so in either
/// order, and the reason stays.
#[gpui::test]
fn a_cli_that_exits_in_its_open_pane_says_why(cx: &mut TestAppContext) {
    for (remote, answer_first) in [(true, true), (true, false), (false, true), (false, false)] {
        let worker = Worker::stopped(remote, cx);
        let held = worker.start(exited(), cx);
        worker.runs();
        worker.listed(false, cx);
        let pane = &worker.pane;
        pane.wait("open while the start is out", NO_TICK, cx, attached);
        worker.exits();
        pane.wait("end", NO_TICK, cx, |terminal, _| terminal.error_is_end);
        if !answer_first {
            worker.listed(true, cx);
        }
        held.release();
        pane.wait("answer", NO_TICK, cx, |terminal, _| !terminal.launching);
        if answer_first {
            worker.listed(true, cx);
        }
        let case = format!("remote: {remote}, the answer first: {answer_first}");
        assert_eq!(worker.said(cx).as_deref(), Some(EXITED), "{case}");
    }
}

/// The session can come and go around Core's word that the start worked. The roster
/// may have listed the agent stopped all the while, and need not say since when. The
/// card is then of a stopped agent, not of one that starts.
#[gpui::test]
fn a_start_that_worked_is_over_once_its_agent_stopped(cx: &mut TestAppContext) {
    for case in 0..8 {
        let [remote, listed, ends_first] = [1, 2, 4].map(|bit| case & bit != 0);
        let case = format!("remote: {remote}, listed: {listed}, ends first: {ends_first}");
        let worker = Worker::stopped(remote, cx);
        let pane = &worker.pane;
        let held = worker.start(started(), cx);
        worker.runs();
        if listed {
            worker.listed(false, cx);
        } else {
            // As the pane does by itself every few seconds.
            pane.terminal.update(cx, |terminal, cx| terminal.start(cx));
        }
        pane.wait("open while the start is out", NO_TICK, cx, attached);
        let ends = |cx: &mut TestAppContext| {
            worker.exits();
            pane.wait("end", NO_TICK, cx, |terminal, _| terminal.error_is_end);
        };
        if ends_first {
            ends(cx);
            worker.listed(true, cx);
        }
        held.release();
        pane.wait("answer", NO_TICK, cx, |terminal, _| !terminal.launching);
        if !ends_first {
            ends(cx);
            worker.listed(true, cx);
        }
        assert_eq!(worker.said(cx), None, "{case}");
        let tries = pane
            .terminal
            .read_with(cx, |terminal, _| terminal.connecting || terminal.awaited);
        assert!(!tries, "{case}: opens an ended session");
    }
}

/// Behind another tab, a pane is not told that its agent stopped again, only the roster
/// is. What Core said of the start is over with that.
#[gpui::test]
fn a_start_behind_another_tab_is_over_once_its_agent_stopped(cx: &mut TestAppContext) {
    use agent_interface_roster::lifecycle::Outcome;
    for remote in [true, false] {
        let worker = Worker::stopped(remote, cx);
        let _held = worker.start(started(), cx);
        worker.heard(false, cx);
        worker.pane.terminal.update(cx, |terminal, cx| {
            assert!(terminal.connecting, "remote: {remote}, it does not open");
            terminal.take_launch_answer("worker".into(), Outcome::AlreadyRunning, cx);
        });
        assert!(worker.said(cx).is_some(), "remote: {remote}");
        worker.heard(true, cx);
        assert_eq!(worker.said(cx), None, "remote: {remote}");
    }
}

/// A pane on this machine that can't open an agent that is up says so, and goes on saying
/// so while it tries again by itself.
#[gpui::test]
fn a_pane_that_fails_to_open_says_so_through_its_next_tries(cx: &mut TestAppContext) {
    let worker = Worker::stopped(false, cx);
    let _held = worker.start(started(), cx);
    worker.listed(false, cx);
    let pane = &worker.pane;
    let opening = |cx: &mut TestAppContext| pane.terminal.read_with(cx, |pane, _| pane.opening());
    assert!(opening(cx), "the card goes as it opens");
    pane.wait("failure", NO_TICK, cx, |terminal, _| !terminal.connecting);
    assert!(!opening(cx));
    pane.terminal.update(cx, |terminal, cx| {
        terminal.start(cx);
        assert!(terminal.connecting);
    });
    assert!(!opening(cx), "the card comes back for each try");
}

/// Another agent can have the name by the time Core answers. Its session is not opened
/// without a person's word.
#[gpui::test]
fn an_answer_does_not_open_the_session_of_another_agent(cx: &mut TestAppContext) {
    use agent_interface_roster::lifecycle::Outcome;
    for remote in [true, false] {
        let worker = Worker::stopped(remote, cx);
        let _held = worker.start(started(), cx);
        worker.pane.terminal.update(cx, |terminal, _| {
            terminal.registration = Some("019a7b201f007a528b136c4d2e9f0a99".into());
        });
        worker.runs();
        worker.listed(false, cx);
        worker.pane.terminal.update(cx, |terminal, cx| {
            assert!(
                !terminal.connecting,
                "remote: {remote}, the roster opens it"
            );
            terminal.take_launch_answer("worker".into(), Outcome::AlreadyRunning, cx);
            assert!(
                !terminal.connecting,
                "remote: {remote}, the answer opens it"
            );
            assert_eq!(terminal.launch_result, None, "remote: {remote}, it starts");
        });
    }
}

/// An open can end with the session of a CLI that Core has just said to have exited.
/// The reason stays until an open that begins later succeeds.
#[gpui::test]
fn a_late_open_keeps_why_the_cli_exited(cx: &mut TestAppContext) {
    use agent_interface_roster::lifecycle::Outcome;
    type Refusal = fn(String) -> Outcome;
    let refusals: [Refusal; 2] = [Outcome::Refused, Outcome::RegistrationChanged];
    for (remote, refusal) in [true, false].into_iter().zip(refusals) {
        let worker = Worker::stopped(remote, cx);
        let pane = &worker.pane;
        // An earlier start was refused, and the pane is being opened as this one is
        // asked for.
        pane.terminal.update(cx, |terminal, cx| {
            let earlier = Outcome::Refused("An earlier reason.".into());
            terminal.take_launch_answer("worker".into(), earlier, cx);
            terminal.start(cx);
        });
        let _held = worker.start(exited(), cx);
        worker.runs();
        worker.listed(false, cx);
        pane.terminal.update(cx, |terminal, cx| {
            assert!(terminal.connecting, "remote: {remote}, it does not open");
            let why = refusal(EXITED.into());
            terminal.take_launch_answer("worker".into(), why, cx);
        });
        pane.wait("late open", NO_TICK, cx, attached);
        let said = worker.said(cx);
        assert_eq!(said.as_deref(), Some(EXITED), "remote: {remote}");
        worker.exits();
        pane.wait("end", NO_TICK, cx, |terminal, _| terminal.error_is_end);
        worker.runs();
        pane.terminal.update(cx, |terminal, cx| terminal.start(cx));
        pane.wait("next open", NO_TICK, cx, attached);
        assert_eq!(worker.said(cx), None, "remote: {remote}");
    }
}

/// The answer can come when the session has ended and the pane has not heard so yet.
/// Why it ended decides what is next, so the answer opens nothing.
#[gpui::test]
fn an_answer_leaves_a_session_that_just_ended_to_its_end(cx: &mut TestAppContext) {
    use agent_interface_roster::lifecycle::Outcome;
    for remote in [true, false] {
        let worker = Worker::stopped(remote, cx);
        let _held = worker.start(started(), cx);
        worker.runs();
        worker.listed(false, cx);
        let pane = &worker.pane;
        pane.wait("open while the start is out", NO_TICK, cx, attached);
        worker.exits();
        // Its own thread hears it first.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !pane
            .terminal
            .read_with(cx, |terminal, cx| terminal.client_gone(cx))
        {
            assert!(Instant::now() < deadline, "remote: {remote}, no end");
            std::thread::sleep(Duration::from_millis(5));
        }
        pane.terminal.update(cx, |terminal, cx| {
            assert!(!terminal.error_is_end, "the pane has heard of it");
            terminal.take_launch_answer("worker".into(), Outcome::AlreadyRunning, cx);
            assert!(!terminal.connecting, "remote: {remote}, it opens again");
        });
        pane.wait("end", NO_TICK, cx, |terminal, _| terminal.error_is_end);
    }
}
