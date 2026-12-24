//! A person opens the agent whose row they pressed, or none. The name in that row
//! can be another agent's before any roster says so, and a pane that has shown
//! nothing yet must not show that one either.

use std::collections::BTreeMap;

use agent_interface_model::{Attachment, Direction};
use agent_interface_test_support::TmuxServer;
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, WindowHandle};

use super::core_terminals::{
    choose_swarm, pane_error, pass_a_minute, press_open_again, route_research_swarm, terminal_opens,
};
use super::moved_agents::{place_worker, unlist_worker, worker_listed};
use super::reconnecting::{
    find_profile_at, resolve_the_profile_again, resolve_the_profile_unseen, show_tab,
    worker_on_another_machine,
};
use super::taken_name::{
    ANOTHER, CHECKS, CHECKS_NOTHING, NO_LONGER, expected, list_another, listed,
};
use super::{
    close_browser, end_session, jump_chord, open_bound_browser, route_default_core,
    start_tmux_session, terminal_screen_text, wait_for_save, wait_for_terminal_text, wait_until,
};
use crate::{
    desktop::{
        Browser,
        new_pane::NewPaneEvent,
        tests::{FakeCore, FakeReply},
    },
    view::remote::CONNECTION_LOST,
};

/// A window that lists `worker`, which runs on another machine, and has shown no
/// terminal of it.
struct Unopened {
    core: FakeCore,
    _dir: tempfile::TempDir,
    window: WindowHandle<Browser>,
    vcx: VisualTestContext,
}

/// How a person opens the agent.
type Way = fn(&mut Unopened);

impl Unopened {
    fn start(label: &str, capabilities: &[&str], cx: &mut TestAppContext) -> Self {
        let core = FakeCore::start_listing(label, capabilities);
        route_default_core(&core);
        place_worker(&core, "other-machine", "busy");
        let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
        wait_until(&mut vcx, window, |browser, _| {
            let worker = browser.agent_target("worker");
            worker.is_some_and(|worker| worker.remote_profile.is_some())
        });
        Self {
            core,
            _dir: dir,
            window,
            vcx,
        }
    }

    /// From now on the name is another agent's, which no roster says yet.
    fn give_the_name_away(&self) {
        let screen = b"SOMEONE_ELSE".to_vec();
        self.core
            .enable_remote_terminal("worker", "type", 80, 20, screen);
        self.core.register("worker", Some(ANOTHER));
    }

    fn press_its_row(&mut self) {
        let row = self.vcx.debug_bounds("agent-worker").expect("its row");
        self.vcx.simulate_click(row.center(), Modifiers::none());
    }

    fn open_its_menu(&mut self) {
        let row = self.vcx.debug_bounds("agent-worker").expect("its row");
        self.vcx
            .simulate_mouse_down(row.center(), MouseButton::Right, Modifiers::none());
    }

    fn press_open_in_its_menu(&mut self) {
        self.vcx.refresh().unwrap();
        let open = self.vcx.debug_bounds("agent-action-open");
        let open = open.expect("Open remote terminal").center();
        self.vcx.simulate_click(open, Modifiers::none());
    }

    fn open_from_its_menu(&mut self) {
        self.open_its_menu();
        self.press_open_in_its_menu();
    }

    fn open_from_jump(&mut self) {
        self.vcx.simulate_keystrokes(&jump_chord());
        self.vcx.refresh().unwrap();
        self.vcx.simulate_input("worker");
        self.vcx.refresh().unwrap();
        self.vcx.simulate_keystrokes("enter");
    }

    fn open_in_the_empty_pane(&mut self) {
        let pane = self.window.read_with(&self.vcx, |browser, _| {
            let model = browser.layout.as_ref().unwrap().model();
            model.pane().unwrap().id.clone()
        });
        self.choose_in(&pane.unwrap());
    }

    fn open_in_a_new_tab(&mut self) {
        let pane = self.window.update(&mut self.vcx, |browser, window, cx| {
            let target = browser.creation_target();
            browser.begin_draft(None, target.as_ref(), window, cx);
            browser.draft.as_ref().unwrap().leaf.id.clone()
        });
        self.choose_in(&pane.unwrap());
    }

    /// Search for the agent in the finder of the empty `pane`, and press Enter.
    fn choose_in(&mut self, pane: &str) {
        wait_until(&mut self.vcx, self.window, |browser, _| {
            browser.new_panes.contains_key(pane)
        });
        let finder = self
            .window
            .read_with(&self.vcx, |browser, _| browser.new_panes[pane].0.clone())
            .unwrap();
        finder.update_in(&mut self.vcx, |finder, window, cx| {
            finder.focus_search_for_test(window, cx);
        });
        self.vcx.refresh().unwrap();
        self.vcx.simulate_input("worker");
        wait_until(&mut self.vcx, self.window, |_, cx| {
            finder.read(cx).offers_agent("worker")
        });
        self.vcx.simulate_keystrokes("enter");
    }

    /// The selected pane, once it shows a screen or says why it shows none.
    fn opened(&mut self) -> String {
        let mut opened = String::new();
        wait_until(&mut self.vcx, self.window, |browser, cx| {
            let pane = browser.layout.as_ref().unwrap().model().pane();
            let Some(terminal) = pane.and_then(|pane| browser.terminals.get(&pane.id)) else {
                return false;
            };
            opened = pane.unwrap().id.clone();
            let terminal = terminal.read(cx);
            let view = terminal.terminal_view();
            let screen = view.map(|view| view.read(cx).screen_text());
            !browser.saving
                && !terminal.is_connecting()
                && (terminal.error().is_some()
                    || screen.is_some_and(|text| !text.trim().is_empty()))
        });
        opened
    }

    /// What each open expected so far, and whether `pane` shows the agent that has
    /// the name now.
    fn sent_and_shown(&self, pane: &str) -> (Vec<Option<String>>, bool) {
        let screen = terminal_screen_text(self.window, &self.vcx, pane);
        (expected(&self.core), screen.contains("SOMEONE_ELSE"))
    }

    fn error(&self, pane: &str) -> Option<String> {
        pane_error(self.window, &self.vcx, pane)
    }

    fn close(mut self) {
        close_browser(self.window, &mut self.vcx);
    }
}

#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn whichever_way_a_person_opens_an_agent_they_get_that_one_or_none(cx: &mut TestAppContext) {
    let ways: [(&str, Way); 5] = [
        ("row", Unopened::press_its_row),
        ("menu", Unopened::open_from_its_menu),
        ("jump", Unopened::open_from_jump),
        ("pane", Unopened::open_in_the_empty_pane),
        ("tab", Unopened::open_in_a_new_tab),
    ];
    for (way, open) in ways {
        let mut first = Unopened::start(&format!("first-open-{way}"), CHECKS, cx);
        let own = listed(first.window, &first.vcx);
        assert!(own.is_some());
        first.give_the_name_away();
        open(&mut first);
        let pane = first.opened();
        assert_eq!(first.sent_and_shown(&pane), (vec![own], false), "{way}");
        assert_eq!(first.error(&pane).as_deref(), Some(NO_LONGER), "{way}");

        // A person takes whoever has the name, as in a pane that had its agent.
        press_open_again(&mut first.vcx);
        wait_for_terminal_text(first.window, &mut first.vcx, &pane, "SOMEONE_ELSE");
        first.close();
    }
}

/// A menu goes on naming the agent it was opened on while the roster lists another
/// one under the name. An older Core opens that one's session, and the pane drops it.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_menu_opens_the_agent_it_was_opened_on_or_none(cx: &mut TestAppContext) {
    for (label, capabilities) in [
        ("first-open-listed", CHECKS),
        ("first-open-unchecked", CHECKS_NOTHING),
    ] {
        let mut first = Unopened::start(label, capabilities, cx);
        let own = listed(first.window, &first.vcx).filter(|_| !capabilities.is_empty());
        first.open_its_menu();
        first.give_the_name_away();
        list_another(&first.core, ANOTHER);
        wait_until(&mut first.vcx, first.window, |browser, _| {
            let agents = browser.active_agents().unwrap();
            agents.registration_id("worker").as_deref() == Some(ANOTHER)
        });
        first.press_open_in_its_menu();
        let pane = first.opened();
        pass_a_minute(&mut first.vcx);
        assert_eq!(first.sent_and_shown(&pane), (vec![own], false), "{label}");
        assert_eq!(first.error(&pane).as_deref(), Some(NO_LONGER), "{label}");
        first.vcx.refresh().unwrap();
        let says = first.vcx.debug_bounds("name-is-anothers");
        assert!(says.is_some(), "{label}: as the roster does");

        press_open_again(&mut first.vcx);
        wait_for_terminal_text(first.window, &mut first.vcx, &pane, "SOMEONE_ELSE");
        first.close();
    }
}

/// A pane in a tab that was not shown since the app started has no terminal yet, so
/// the row that goes to it opens it.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_row_that_goes_to_a_pane_not_shown_yet_opens_its_agent_or_none(cx: &mut TestAppContext) {
    let mut first = Unopened::start("first-open-restored", CHECKS, cx);
    let own = listed(first.window, &first.vcx);
    let worker = Attachment {
        session: "worker".into(),
        source_socket: None,
        remote_profile: Some(first.core.profile_id().to_owned()),
    };
    first
        .window
        .update(&mut first.vcx, |browser, window, cx| {
            let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
            let shown = proposed.tab().unwrap().id.clone();
            assert!(proposed.add_tab(Some("Kept".into()), "/".into(), true));
            assert!(proposed.attach(Some(worker)));
            assert!(proposed.choose_tab(&shown));
            browser.save_edit((base, proposed), window, cx);
        })
        .unwrap();
    wait_for_save(first.window, &mut first.vcx);
    first.vcx.refresh().unwrap();
    first
        .window
        .read_with(&first.vcx, |browser, _| {
            let model = browser.layout.as_ref().unwrap().model();
            assert_eq!(model.workspace().unwrap().tabs.len(), 2);
            assert!(browser.terminals.is_empty(), "its tab is not shown");
        })
        .unwrap();

    first.give_the_name_away();
    first.press_its_row();
    let pane = first.opened();
    assert_eq!(first.sent_and_shown(&pane), (vec![own], false));
    assert_eq!(first.error(&pane).as_deref(), Some(NO_LONGER));
    first.close();
}

/// The finder reads a list of its own, which can have an agent just registered before
/// the browser's roster does. Core has checked whose terminal it opened, and that is
/// newer than a roster that lists nobody.
#[gpui::test]
fn an_agent_opens_also_before_the_roster_lists_it(cx: &mut TestAppContext) {
    let mut first = Unopened::start("first-open-new", CHECKS, cx);
    let own = listed(first.window, &first.vcx);
    unlist_worker(&first.core);
    wait_until(&mut first.vcx, first.window, |browser, _| {
        browser.active_agents().unwrap().absent("worker")
    });
    let screen = b"JUST_REGISTERED".to_vec();
    first
        .core
        .enable_remote_terminal("worker", "type", 80, 20, screen);
    first.core.register("worker", own.as_deref());

    let profile = first.core.profile_id().to_owned();
    let chosen = NewPaneEvent::Remote("worker".into(), profile, own.clone());
    first
        .window
        .update(&mut first.vcx, |browser, window, cx| {
            let model = browser.layout.as_ref().unwrap().model();
            let pane = model.pane().unwrap().id.clone();
            browser.new_pane_choice(&pane, &chosen, None, true, window, cx);
        })
        .unwrap();
    let pane = first.opened();
    pass_a_minute(&mut first.vcx);
    let shown = terminal_screen_text(first.window, &first.vcx, &pane);
    assert_eq!(first.error(&pane), None);
    assert!(shown.contains("JUST_REGISTERED"), "{shown:?}");
    assert_eq!(expected(&first.core), [own]);
    first.close();
}

#[gpui::test]
fn a_swarms_tab_names_each_agent_it_opens(cx: &mut TestAppContext) {
    let core = FakeCore::start_listing("first-open-swarm", CHECKS);
    route_default_core(&core);
    let agents = ["builder", "research-coordinator", "research-coder"];
    route_research_swarm(&core, &agents);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    choose_swarm(window, &mut vcx, "research");
    wait_until(&mut vcx, window, |browser, cx| {
        let mut terminals = browser.terminals.values();
        terminals.len() == agents.len() && terminals.all(|t| !t.read(cx).is_connecting())
    });
    let asked = core.requests();
    let opens = asked.iter().filter(|r| r.path == "/api/terminals/open");
    let named: BTreeMap<_, _> = opens
        .map(|open| {
            let open = open.json();
            let expected = open["expected_registration_id"].as_str().map(str::to_owned);
            (open["agent"].as_str().unwrap().to_owned(), expected)
        })
        .collect();
    let listed = agents.map(|name| (name.to_owned(), Some(format!("{name}-registration"))));
    assert_eq!(named, BTreeMap::from(listed));
    close_browser(window, &mut vcx);
}

/// A person can keep another agent's pane in a swarm's tab. Whoever goes to the tab by
/// the swarm chooses nothing for that one, which goes on with its own agent.
#[gpui::test]
fn a_swarms_tab_keeps_the_agent_of_a_pane_beside_the_swarm(cx: &mut TestAppContext) {
    let core = FakeCore::start_listing("first-open-beside", CHECKS);
    route_default_core(&core);
    let agents = [
        "builder",
        "research-coordinator",
        "research-coder",
        "worker",
    ];
    route_research_swarm(&core, &agents);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    choose_swarm(window, &mut vcx, "research");
    wait_until(&mut vcx, window, |browser, _| browser.terminals.len() == 3);
    let worker = Attachment {
        session: "worker".into(),
        source_socket: None,
        remote_profile: Some(core.profile_id().to_owned()),
    };
    let beside = window
        .update(&mut vcx, |browser, window, cx| {
            let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
            assert!(proposed.split(Direction::Right, "/".into(), true));
            assert!(proposed.attach(Some(worker)));
            let pane = proposed.pane().unwrap().id.clone();
            browser.save_edit((base, proposed), window, cx);
            pane
        })
        .unwrap();
    wait_for_terminal_text(window, &mut vcx, &beside, "worker_LIVE");

    // Its terminal goes while another tab is shown, and so do the swarm's.
    let _cli = resolve_the_profile_unseen(&core, window, &mut vcx);

    core.enable_remote_terminal("worker", "type", 80, 20, b"SOMEONE_ELSE".to_vec());
    core.register("worker", Some(ANOTHER));
    choose_swarm(window, &mut vcx, "research");
    wait_until(&mut vcx, window, |browser, cx| {
        let mut terminals = browser.terminals.values();
        terminals.len() == agents.len() && terminals.all(|t| !t.read(cx).is_connecting())
    });
    let shown = terminal_screen_text(window, &vcx, &beside).contains("SOMEONE_ELSE");
    let said = pane_error(window, &vcx, &beside);
    assert_eq!((shown, said.as_deref()), (false, Some(NO_LONGER)));
    close_browser(window, &mut vcx);
}

/// Every pane of a profile gets a new terminal once the profile is resolved again.
#[gpui::test]
fn a_pane_names_its_agent_also_once_its_profile_is_resolved_again(cx: &mut TestAppContext) {
    let core = FakeCore::start_listing("first-open-resolved", CHECKS);
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    let own = listed(window, &vcx);
    let _cli = find_profile_at(&core, window, &mut vcx);
    let screen = b"SOMEONE_ELSE".to_vec();
    core.enable_remote_terminal("worker", "type", 80, 20, screen);
    core.register("worker", Some(ANOTHER));

    resolve_the_profile_again(window, &mut vcx, &pane);
    pass_a_minute(&mut vcx);
    vcx.refresh().unwrap();
    let shown = terminal_screen_text(window, &vcx, &pane).contains("SOMEONE_ELSE");
    assert_eq!((expected(&core).pop().flatten(), shown), (own, false));
    let said = pane_error(window, &vcx, &pane);
    assert_eq!(said.as_deref(), Some(NO_LONGER));
    close_browser(window, &mut vcx);
}

/// A pane whose terminal is gone until its tab is shown moves as one with a terminal
/// does: to this machine only with its own agent, not with another of its name.
#[gpui::test]
fn a_pane_without_a_terminal_moves_only_with_its_own_agent(cx: &mut TestAppContext) {
    for (label, another) in [("first-open-moved", false), ("first-open-kept", true)] {
        let tmux = TmuxServer::start().expect("start tmux server");
        start_tmux_session(&tmux, "worker", "RUNS_HERE");
        let socket = tmux.socket().expect("tmux socket");
        let core = FakeCore::start_with(label, Some(socket), CHECKS);
        let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
        let own = listed(window, &vcx).unwrap();
        let _cli = resolve_the_profile_unseen(&core, window, &mut vcx);

        let now = if another { ANOTHER } else { own.as_str() };
        core.withdraw_remote_terminal("worker");
        core.register("worker", Some(now));
        let here = core.connection().identity().installation_id.clone();
        let agents = worker_listed(&core, &here, "busy", Some(now));
        core.route("GET", "/api/agents", agents);
        wait_until(&mut vcx, window, |browser, _| {
            let machine = browser.active_agents().unwrap().machine("worker");
            machine.is_some_and(|machine| machine.id == here)
        });
        wait_for_save(window, &mut vcx);

        show_tab(window, &mut vcx, 1);
        let (mut remote, mut shown) = (false, false);
        wait_until(&mut vcx, window, |browser, cx| {
            let Some(terminal) = browser.terminals.get(&pane) else {
                return false;
            };
            let terminal = terminal.read(cx);
            let attachment = terminal.target.leaf.attachment.as_ref().unwrap();
            let screen = terminal.terminal_view().map(|v| v.read(cx).screen_text());
            remote = attachment.remote_profile.is_some();
            shown = screen.is_some_and(|screen| screen.contains("RUNS_HERE"));
            !terminal.is_connecting() && (shown || terminal.error().is_some())
        });
        assert_eq!((remote, shown), (another, !another), "{label}");
        let said = pane_error(window, &vcx, &pane);
        assert_eq!(said.as_deref(), another.then_some(NO_LONGER), "{label}");
        close_browser(window, &mut vcx);
    }
}

/// Where the service refused the check before an open, a person's Open again resolves
/// the profile anew. The new terminal still opens whoever has the name, as they asked.
/// No roster has named that agent, so if its session is lost, the next one is theirs too.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn open_again_opens_also_where_the_profile_is_resolved_first(cx: &mut TestAppContext) {
    let core = FakeCore::start_listing("first-open-again", CHECKS);
    let (_dir, window, mut vcx, pane) = worker_on_another_machine(&core, cx);
    let _cli = find_profile_at(&core, window, &mut vcx);
    let screen = b"SOMEONE_ELSE".to_vec();
    core.enable_remote_terminal("worker", "type", 80, 20, screen);
    core.register("worker", Some(ANOTHER));
    unlist_worker(&core);
    wait_until(&mut vcx, window, |browser, _| {
        browser.active_agents().unwrap().absent("worker")
    });
    core.route("GET", "/api/profile", FakeReply::raw(403, ""));
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    wait_until(&mut vcx, window, |browser, cx| {
        let terminal = browser.terminals[&pane].read(cx);
        terminal.error() == Some("Workspace profile unavailable") && !terminal.is_connecting()
    });
    let refused = window
        .read_with(&vcx, |browser, _| browser.terminals[&pane].entity_id())
        .unwrap();

    let answers = FakeReply::ok(core.identity_json());
    core.route("GET", "/api/profile", answers);
    press_open_again(&mut vcx);
    wait_for_terminal_text(window, &mut vcx, &pane, "SOMEONE_ELSE");
    let anew = window
        .read_with(&vcx, |browser, _| browser.terminals[&pane].entity_id())
        .unwrap();
    assert!(anew != refused, "the profile was resolved again");
    assert_eq!(expected(&core).pop(), Some(None), "by the name alone");

    core.enable_remote_terminal("worker", "type", 80, 20, b"THE_THIRD".to_vec());
    let opens = terminal_opens(&core);
    end_session(window, &mut vcx, &pane, || {
        core.end_remote_terminal("connection_lost");
    });
    pass_a_minute(&mut vcx);
    let said = pane_error(window, &vcx, &pane);
    assert_eq!(said.as_deref(), Some(CONNECTION_LOST));
    assert_eq!(terminal_opens(&core), opens, "by itself");
    close_browser(window, &mut vcx);
}
