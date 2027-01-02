//! Tab, agent, workspace, and icon menu state and action handlers.

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{Context, Window};

use super::{
    AgentAction, AgentMenu, Browser, TabAction, TabMenu,
    agent_status::LiveAgents,
    navigation_origin, profile_reads,
    views::{NOT_SENT, apart, in_flight::Asked, slow_start},
    workspace_profiles,
};
use crate::library::Library;
use agent_interface_roster::{
    lifecycle::{ActionOutcome, Outcome, start_reason},
    profiles::{
        Connection,
        runtime_accounts::{RestartStatus, Restarted},
    },
};

/// How long to wait before Core is asked how a restart went, and asked again.
const RESTART_ASK: Duration = Duration::from_secs(5);
/// After this many reads in a row that failed, nobody asks any more.
const RESTART_UNREAD: usize = 24;

/// A new handshake with the same profile leaves a pending action in place.
fn action_key(connection: &Connection, name: &str) -> (String, String) {
    (connection.identity().profile_id.clone(), name.to_owned())
}

/// A start, stop or restart asked for in the agent menu. The window says that it
/// is under way for as long as it keeps this.
pub(super) struct UnderWay {
    does: Does,
    name: String,
    /// The one it was asked through, whatever profile is shown meanwhile.
    connection: Connection,
    origin: navigation_origin::Origin,
}

enum Does {
    Start {
        resume: bool,
        /// It has gone unanswered for long.
        slow: Cell<bool>,
    },
    Stop,
    /// Core carries it out later.
    Restart,
}

/// Whether a question to stop `name` still stands: not once the roster shows
/// the agent stopped, gone, or replaced under its name.
pub(super) fn stop_stands(agents: &LiveAgents, name: &str, registration: Option<&str>) -> bool {
    match agents.registered(name) {
        // An unread roster says nothing about the agent.
        None => true,
        Some(registered) => {
            registered
                && !agents.stopped(name)
                && agents.registration_id(name).as_deref() == registration
        }
    }
}

impl UnderWay {
    fn same_agent(&self, other: &Self) -> bool {
        self.name == other.name
            && self.connection.identity().profile_id == other.connection.identity().profile_id
    }

    /// Ask Core how the restart `id` went until it has ended or the window no
    /// longer keeps it. One can wait for long, so there is no other limit.
    fn follow(self: Rc<Self>, id: i64, cx: &mut Context<Browser>) {
        let key = action_key(&self.connection, &self.name);
        cx.spawn(async move |this, cx| {
            let mut unread = 0;
            let ended = loop {
                cx.background_executor().timer(RESTART_ASK).await;
                let Ok(Some(read)) = this.update(cx, |browser, cx| {
                    browser.keeps(&self).then(|| {
                        let connection = self.connection.clone();
                        let name = self.name.clone();
                        profile_reads::owned(cx, &self.connection, move || {
                            connection.agent_restart(&name, id)
                        })
                    })
                }) else {
                    return;
                };
                let answer = read.await;
                // A menu action may have begun during the read. Until Core
                // answers it, discard even a read error and ask again later.
                let Ok(waits) = this.read_with(cx, |browser, _| {
                    browser.agent_actions_in_flight.contains(&key)
                }) else {
                    return;
                };
                if waits {
                    continue;
                }
                match answer {
                    Ok(Ok(Some(Restarted {
                        status: RestartStatus::Pending,
                        ..
                    }))) => unread = 0,
                    Ok(Ok(ended)) => break Some(ended),
                    Ok(Err(_)) | Err(_) => {
                        unread += 1;
                        if unread == RESTART_UNREAD {
                            break None;
                        }
                    }
                }
            };
            let _ = this.update(cx, |browser, cx| browser.restart_ended(&self, ended, cx));
        })
        .detach();
    }
}

impl Browser {
    fn keeps(&self, asked: &Rc<UnderWay>) -> bool {
        self.under_way.iter().any(|own| Rc::ptr_eq(own, asked))
    }

    /// What the status row says of the newest start or stop from the agent menu,
    /// before anything older, as Core soon answers it. A restart can last, and
    /// stands behind the other messages.
    pub(super) fn awaits_answer(&self) -> Option<String> {
        let newest = self.under_way.last()?;
        (!matches!(newest.does, Does::Restart)).then(|| self.under_way())?
    }

    /// What the status row says while something asked for in the agent menu is
    /// under way.
    pub(super) fn under_way(&self) -> Option<String> {
        let own = self.under_way.last()?;
        let name = if self.selected_origin_is_current(Some(&own.origin)) {
            own.name.clone()
        } else {
            format!("{} in {}", own.name, own.connection.profile_name())
        };
        Some(match &own.does {
            Does::Start { resume, slow } if slow.get() => {
                slow_start::still_starting(&name, *resume)
            }
            Does::Start { resume: true, .. } => format!("Resuming {name}…"),
            Does::Start { resume: false, .. } => format!("Starting {name}…"),
            Does::Stop => format!("Stopping {name}…"),
            Does::Restart => format!("Restarting {name}…"),
        })
    }

    /// `ended` is what Core's history says, with nothing in it where the restart
    /// is no longer kept, or none where the history could not be read.
    fn restart_ended(
        &mut self,
        restart: &Rc<UnderWay>,
        ended: Option<Option<Restarted>>,
        cx: &mut Context<Self>,
    ) {
        if !self.keeps(restart) {
            return;
        }
        self.under_way.retain(|own| !Rc::ptr_eq(own, restart));
        // It stays while the person goes on to other workspaces, so it says
        // which profile's agent it is about.
        let name = &restart.name;
        let agent = format!("{name} in {}", restart.connection.profile_name());
        match ended {
            Some(Some(Restarted {
                status: RestartStatus::Failed,
                result,
            })) => {
                self.save_notice = Some(match start_reason(result.reason.as_deref()) {
                    Some(reason) => format!("{agent}: {reason}"),
                    None => format!("{agent} couldn't be restarted."),
                });
            }
            // Only a failure takes the place of what the window says by now.
            None if self.message().is_none() && self.under_way.is_empty() => {
                let unknown = ActionOutcome::Unknown.message();
                self.save_notice = Some(format!("{agent}: {unknown}"));
            }
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn open_tab_menu(
        &mut self,
        origin: Option<&navigation_origin::Origin>,
        id: &str,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !origin.is_some_and(|origin| self.select_navigation(origin, id, None)) {
            self.save_notice = Some("The tab's workspace changed. Open its options again.".into());
            cx.notify();
            return;
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        let model = layout.model_mut();
        if !model.choose_tab(id) {
            return;
        }
        self.menu_at = Some(at);
        self.tab_menu = model.tab().cloned().map(|tab| TabMenu {
            origin: None,
            ticket: Rc::new(()),
            workspace: model.selected.clone(),
            shell: model
                .pane()
                .and_then(|pane| pane.attachment.as_ref())
                .and_then(|_| model.attachment_target()),
            tab,
        });
        let origin = self.selected_navigation_origin();
        if let Some(menu) = &mut self.tab_menu {
            menu.origin = origin;
        }
        self.editing = None;
        self.chooser = None;
        self.agent_menu = None;
        self.workspace_menu = false;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// Open the menu of the agent `name`, registered as `shown` where that was known
    /// when its row was drawn.
    pub(super) fn open_agent_menu(
        &mut self,
        name: &str,
        shown: Option<String>,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        else {
            return;
        };
        let workspace_profiles::Route::Bound(connection) = self.workspace_profiles.route(space)
        else {
            return;
        };
        let Some(target) = self.agent_target(name) else {
            return;
        };
        let Some(origin) = self.selected_navigation_origin() else {
            return;
        };
        let Some(agents) = self.active_agents() else {
            return;
        };
        let status = agents.known(name);
        let unheard = agents.unheard(name);
        let may_start_unheard = agents.may_start_unheard(name);
        let runs = agents.runs(name);
        let machine = agents
            .machine(name)
            .filter(|machine| machine.is_remote(connection.identity()))
            .map(|machine| agents.machine_display_name(&machine));
        let in_flight = self
            .agent_actions_in_flight
            .of(&action_key(connection, name));
        let registration_id = shown.or_else(|| agents.registration_id(name));
        let connection = connection.clone();
        self.close_menus();
        self.menu_at = Some(at);
        self.agent_menu = Some(AgentMenu {
            ticket: Rc::new(()),
            origin,
            connection,
            target,
            name: name.to_owned(),
            registration_id,
            state: status.state,
            stale: status.stale,
            stale_reason: status.stale_reason.clone(),
            silence: status
                .silence
                .clone()
                .or_else(|| unheard.then(|| super::silence::UNHEARD.into())),
            may_start_unheard,
            machine,
            in_flight,
            runs,
            confirming_stop: false,
        });
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// Ask in the open agent menu whether to stop its agent, or take the
    /// question back.
    pub(super) fn ask_agent_stop(&mut self, ticket: &Rc<()>, ask: bool, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.agent_menu
            && Rc::ptr_eq(&menu.ticket, ticket)
        {
            menu.confirming_stop = ask;
            cx.notify();
        }
    }

    /// After a roster update, end a question whose agent is no longer running.
    pub(super) fn follow_agent_stop(&mut self) {
        let Some(menu) = &mut self.agent_menu else {
            return;
        };
        let key = menu.connection.connection_key();
        menu.confirming_stop &= self
            .workspace_rosters
            .values()
            .find(|(connection, _)| *connection == key)
            .is_some_and(|(_, agents)| {
                stop_stands(agents, &menu.name, menu.registration_id.as_deref())
            });
    }

    pub(super) fn take_agent_menu(&mut self, ticket: &Rc<()>) -> Option<AgentMenu> {
        if !self
            .agent_menu
            .as_ref()
            .is_some_and(|menu| Rc::ptr_eq(&menu.ticket, ticket))
        {
            return None;
        }
        self.agent_menu.take()
    }

    pub(super) fn agent_action(
        &mut self,
        ticket: &Rc<()>,
        action: AgentAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.take_agent_menu(ticket) else {
            return;
        };
        // The panel had the keys for the menu. They go back as it is drawn,
        // unless the choice takes the person to the agent.
        self.menu_dismissed |= !matches!(action, AgentAction::OpenTerminal);
        if !self.selected_origin_is_current(Some(&menu.origin)) {
            self.save_notice = Some("The workspace changed. Open the agent menu again.".into());
            cx.notify();
            return;
        }
        let asked = match action {
            AgentAction::OpenTerminal => {
                self.go_to_agent_target(&menu.target, window, cx);
                return;
            }
            AgentAction::Start { .. } => Asked::Start,
            AgentAction::Stop => Asked::Stop,
            AgentAction::Restart { .. } => Asked::Restart,
        };
        let key = action_key(&menu.connection, &menu.name);
        // By now, and not as the menu was opened.
        let agents = self.active_agents();
        let runs = agents.is_some_and(|agents| agents.runs(&menu.name));
        if !self.agent_actions_in_flight.begin(key.clone(), asked, runs) {
            return;
        }
        let generation = self.library_generation;
        let origin = menu.origin;
        let connection = menu.connection;
        let name = menu.name;
        let registration = menu.registration_id;
        let agent = format!("{name} in {}", connection.profile_name());
        let does = match action {
            AgentAction::Start { resume } => Does::Start {
                resume,
                slow: Cell::new(false),
            },
            AgentAction::Stop => Does::Stop,
            AgentAction::Restart { .. } => Does::Restart,
            AgentAction::OpenTerminal => unreachable!(),
        };
        let under_way = Rc::new(UnderWay {
            does,
            name: name.clone(),
            connection: connection.clone(),
            origin,
        });
        if asked == Asked::Stop {
            // What becomes of its start matters no longer.
            self.under_way.retain(|old| {
                !(matches!(old.does, Does::Start { .. }) && old.same_agent(&under_way))
            });
        }
        self.under_way.push(under_way.clone());
        // `under_way` says it from here.
        self.save_notice = None;
        let own = under_way.clone();
        let slow = slow_start::when_slow(cx, move |_: &mut Self, cx| {
            if let Does::Start { slow, .. } = &own.does {
                slow.set(true);
                cx.notify();
            }
        });
        let work = apart("agent-lifecycle", move || {
            let outcome = match action {
                AgentAction::Start { resume } => {
                    let since = Instant::now();
                    // Only a start that waits for its CLI hears why that exited.
                    let outcome =
                        connection.start_agent(&name, registration.as_deref(), resume, true);
                    slow_start::record("menu", since, &outcome);
                    let up = matches!(outcome, Outcome::Accepted(_));
                    return ((!up).then(|| outcome.roster_message()), None);
                }
                AgentAction::Stop => connection.stop_agent(&name, registration.as_deref()),
                AgentAction::Restart { resume } => {
                    connection.restart_agent(&name, registration.as_deref(), resume)
                }
                AgentAction::OpenTerminal => unreachable!(),
            };
            let taken = match &outcome {
                ActionOutcome::Restarting { id, .. } => *id,
                _ => None,
            };
            (Some(outcome.message()), taken)
        });
        cx.spawn(async move |this, cx| {
            let (message, taken) = match work {
                Some(reply) => reply
                    .await
                    .unwrap_or_else(|_| (Some(ActionOutcome::Unknown.message()), None)),
                None => (Some(NOT_SENT.into()), None),
            };
            drop(slow);
            let _ = this.update(cx, |browser, cx| {
                // A new library can already be waiting for the same agent.
                if browser.library_generation != generation {
                    return;
                }
                browser.agent_actions_in_flight.end(&key, asked);
                let out = browser.agent_actions_in_flight.of(&key);
                let old = browser.agent_menu.as_mut();
                if let Some(menu) =
                    old.filter(|menu| action_key(&menu.connection, &menu.name) == key)
                {
                    let came_up = asked == Asked::Start && message.is_none();
                    if came_up && menu.runs {
                        // It still holds, and the person may be about to stop the agent
                        // in it.
                        menu.in_flight = out;
                    } else {
                        // Opened meanwhile, it shows what the agent did before.
                        browser.close_menus();
                        // The panel had the keys for it: they go back as it is drawn.
                        browser.menu_dismissed = true;
                    }
                    cx.notify();
                }
                if let Some(id) = taken {
                    // Core takes one only when the agent's last has ended:
                    // how that went no longer matters.
                    browser
                        .under_way
                        .retain(|old| Rc::ptr_eq(old, &under_way) || !old.same_agent(&under_way));
                    under_way.follow(id, cx);
                    return;
                }
                let kept = browser.keeps(&under_way);
                browser.under_way.retain(|old| !Rc::ptr_eq(old, &under_way));
                if let Some(message) = message.filter(|_| kept) {
                    // The person may have moved on, or asked something of another
                    // agent: the result replaces whatever is said by now.
                    browser.save_notice = Some(format!("{agent}: {message}"));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn take_tab_menu(&mut self, ticket: &Rc<()>) -> Option<TabMenu> {
        if !self
            .tab_menu
            .as_ref()
            .is_some_and(|menu| Rc::ptr_eq(&menu.ticket, ticket))
        {
            return None;
        }
        self.tab_menu.take()
    }

    pub(super) fn tab_action(
        &mut self,
        ticket: &Rc<()>,
        action: TabAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.take_tab_menu(ticket) else {
            return;
        };
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.selected_origin_is_current(menu.origin.as_ref()) {
            self.save_notice = Some("The workspace changed. Open the tab options again.".into());
            cx.notify();
            return;
        }
        let Some(layout) = &mut self.layout else {
            return;
        };
        if matches!(action, TabAction::ReturnToShell)
            && layout.model().workspace().is_some_and(|space| {
                matches!(
                    self.workspace_profiles.route(space),
                    workspace_profiles::Route::Unavailable
                )
            })
        {
            self.save_notice = Some("The workspace profile is unavailable.".into());
            cx.notify();
            return;
        }
        if matches!(action, TabAction::ReturnToShell) {
            if let Some(proposal) = menu.shell_proposal(layout) {
                self.pending_save = Some(proposal);
                self.save(cx);
            } else {
                self.save_notice =
                    Some("The destination changed. Open its options again to retry.".into());
            }
            if let Some(focus) = &self.navigation {
                window.focus(focus, cx);
            }
            cx.notify();
            return;
        }
        if !menu.current(layout.model()) {
            self.save_notice = Some("The tab changed. Open its options again to retry.".into());
            cx.notify();
            return;
        }
        match action {
            TabAction::ReturnToShell => unreachable!("handled before the whole-tab move guard"),
            TabAction::Rename => self.begin_name(true, window, cx),
            TabAction::Pin(pinned) => self.set_tab_pinned(&menu.tab.id, pinned, cx),
            TabAction::Attach => {
                if let Some(pane) = layout.model().pane().map(|pane| pane.id.clone()) {
                    self.open_attach(&pane, window, cx);
                }
            }
            TabAction::Detach => self.detach_focused(window, cx),
            TabAction::Close => self.close_tab_id(Some(menu.tab.id.clone()), window, cx),
            TabAction::OpenTerminal => {
                if let Some(pane) = layout.model().pane().map(|pane| pane.id.clone()) {
                    self.open_terminal(&pane, None, window, cx);
                }
            }
            TabAction::Transfer(destination) => {
                let allowed = layout
                    .model()
                    .workspace()
                    .zip(
                        layout
                            .model()
                            .workspaces
                            .iter()
                            .find(|space| space.id == destination),
                    )
                    .is_some_and(|(source, destination)| {
                        self.workspace_profiles.can_transfer(source, destination)
                    });
                if !allowed {
                    self.save_notice = Some(
                        "Tabs can move only between workspaces using the same connection.".into(),
                    );
                } else if layout.model_mut().transfer_tab(&destination) {
                    self.save(cx);
                } else {
                    self.save_notice =
                        Some("The destination changed or already has a Connections pane.".into());
                }
            }
        }
        cx.notify();
    }

    pub(super) fn workspace_menu_is_current(&self, ticket: &Rc<()>) -> bool {
        self.workspace_menu && Rc::ptr_eq(&self.workspace_menu_ticket, ticket)
    }

    pub(super) fn open_workspace_menu(
        &mut self,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_menus();
        self.menu_at = Some(at);
        self.workspace_menu = true;
        self.workspace_menu_ticket = Rc::new(());
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// Whether a menu is open, whose keys the panel holds.
    pub(super) fn menu_open(&self) -> bool {
        self.tab_menu.is_some()
            || self.agent_menu.is_some()
            || self.peer_menu.is_some()
            || self.account_menu.is_some()
            || self.presence_menu.is_some()
            || self.workspace_menu
            || self.icon_picker
    }

    /// Close the menus and the profile picker with nothing chosen in them. The
    /// panel has their keys until the window is drawn, which gives them on
    /// unless the press that closed them has put them somewhere.
    pub(super) fn dismiss_menus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile_picker.take().is_some()
            && let Some(focus) = &self.navigation
        {
            window.focus(focus, cx);
        }
        self.close_menus();
        self.menu_dismissed = true;
    }

    pub(super) fn close_menus(&mut self) {
        self.reset_focus |= self.profile_picker.is_some();
        self.profile_picker = None;
        self.profile_picker_requested = false;
        self.profile_change = None;
        self.tab_menu = None;
        self.agent_menu = None;
        self.peer_menu = None;
        self.account_menu = None;
        self.presence_menu = None;
        self.workspace_menu = false;
        self.icon_picker = false;
        // Where a menu opened belongs to it.
        self.menu_at = None;
        self.menu_upward = false;
    }

    pub(super) fn web_content_occluded(&self) -> bool {
        // Settings is cut out of the pages under it rather than hiding them.
        if self.profile_picker.is_some()
            || self.onboarding.is_some()
            || self.profile_picker_requested
            || self.profile_content_unavailable()
        {
            return true;
        }
        self.workspace_menu
            || self.icon_picker
            || self.tab_menu.is_some()
            || self.agent_menu.is_some()
            || self.peer_menu.is_some()
            || self.account_menu.is_some()
            || self
                .presence_menu
                .as_ref()
                .is_some_and(|(workspace, connection)| self.presence_shown(workspace, connection))
            || self.editing.is_some()
            || self.chooser.is_some()
            || self.jump.is_some()
            || self.resize.is_some()
            || self.sidebar_drag.is_some()
            || self.pane_drag.as_ref().is_some_and(|drag| drag.dragging)
            // Native web content covers every pane drawn under it.
            || self.pane_motion.is_some()
            // A quick view's moving or sizing passes over any of them.
            || self.quick_gesture_active()
    }

    pub(super) fn icon_event_is_current(
        &self,
        ticket: &Rc<()>,
        origin: Option<&navigation_origin::Origin>,
    ) -> bool {
        self.icon_picker
            && Rc::ptr_eq(&self.icon_ticket, ticket)
            && self.selected_origin_is_current(origin)
    }

    pub(super) fn set_symbol(
        &mut self,
        ticket: &Rc<()>,
        origin: Option<&navigation_origin::Origin>,
        symbol: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if !self.icon_event_is_current(ticket, origin) {
            return;
        }
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self.library.as_ref().and_then(Library::take_update) {
            self.apply(update);
        }
        if !self.selected_origin_is_current(origin) {
            self.save_notice = Some("The workspace changed. Choose its icon again.".into());
            cx.notify();
            return;
        }
        self.close_menus();
        let Some(layout) = &mut self.layout else {
            return;
        };
        if layout.model_mut().set_workspace_symbol(symbol) {
            self.save(cx);
        }
        cx.notify();
    }
}
