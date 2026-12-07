//! Connect each saved leaf to its actual existing tmux session.

#[cfg(test)]
mod profile_isolation_tests;
mod retry;

pub(super) use retry::Observation;
use retry::*;

use super::{components as ui, design};
use crate::{
    library,
    panes::Panes,
    sessions,
    view::{Appearance, TerminalView},
};
use agent_interface_core::Leaf;
use agent_interface_tmux::connection::SessionWindow;
use futures::channel::mpsc::{self, UnboundedReceiver};
use gpui::{Context, Entity, Render, Task, Window, div, prelude::*};
use std::{path::PathBuf, sync::Arc, time::Instant};

static CONNECTION_ATTEMPTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Clone)]
pub(super) struct Target {
    pub connection: Option<agent_interface_roster::profiles::Connection>,
    pub leaf: Leaf,
    pub directory: Option<PathBuf>,
    pub source: Result<PathBuf, String>,
}

impl Target {
    fn remote(&self) -> Option<&str> {
        self.leaf.attachment.as_ref()?.remote_profile.as_deref()
    }

    fn profile_matches(&self, space: &agent_interface_core::Workspace) -> bool {
        space.profile_id.as_deref()
            == self
                .connection
                .as_ref()
                .map(|c| c.identity().profile_id.as_str())
    }
    fn remote_bound(&self) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|c| Some(c.identity().profile_id.as_str()) == self.remote())
    }

    /// A provider's sign-in session. It does not come back once it ends.
    /// A session of that name on another tmux server is a person's own.
    pub fn is_sign_in(&self) -> bool {
        self.connection.as_ref().is_some_and(|connection| {
            self.leaf.attachment.as_ref().is_some_and(|attachment| {
                attachment.remote_profile.is_none()
                    && attachment.session.starts_with("sign-in-")
                    && attachment
                        .source_socket
                        .as_deref()
                        .is_none_or(|path| std::path::Path::new(path) == connection.tmux_socket())
            })
        })
    }

    /// A run's view on its profile's server: shown read-only, and gone for
    /// good once it ends.
    pub fn is_run_view(&self) -> bool {
        self.connection.as_ref().is_some_and(|connection| {
            self.leaf.attachment.as_ref().is_some_and(|attachment| {
                attachment.remote_profile.is_none()
                    && agent_interface_roster::profiles::runs::is_view(&attachment.session)
                    && attachment
                        .source_socket
                        .as_deref()
                        .is_none_or(|path| std::path::Path::new(path) == connection.tmux_socket())
            })
        })
    }

    /// Remove this pane from whichever workspace of its profile holds it,
    /// keeping the workspace and tab in view; a pinned tab's last pane is
    /// emptied instead.
    pub fn close_from(&self, layout: &mut agent_interface_core::Layout) -> bool {
        let Some((space, tab)) = layout
            .workspaces
            .iter()
            .filter(|space| self.profile_matches(space))
            .find_map(|space| {
                space
                    .tabs
                    .iter()
                    .find(|tab| tab.tree.any_leaf(&mut |leaf| self.matches_leaf(leaf)))
                    .map(|tab| (space.id.clone(), tab.id.clone()))
            })
        else {
            return false;
        };
        let shown_space = layout.workspace().map(|space| space.id.clone());
        if !layout.choose_workspace(&space) {
            return false;
        }
        let shown_tab = layout.tab().map(|tab| tab.id.clone());
        // A pinned tab keeps its last pane, which returns to its chooser.
        let closed = layout.choose_tab(&tab)
            && layout.choose_pane(&self.leaf.id)
            && if layout
                .tab()
                .is_some_and(|tab| tab.pinned && tab.tree.leaf_count() == 1)
            {
                layout.detach_pane()
            } else {
                layout.close_pane()
            };
        if let Some(shown) = shown_tab {
            layout.choose_tab(&shown);
        }
        if let Some(shown) = shown_space {
            layout.choose_workspace(&shown);
        }
        closed
    }

    /// Clear only the pane contents the user acted on, in the selected tab.
    pub fn detach_from(&self, layout: &mut agent_interface_core::Layout) -> bool {
        layout
            .workspace()
            .is_some_and(|space| self.profile_matches(space))
            && layout
                .tab()
                .is_some_and(|tab| tab.tree.any_leaf(&mut |leaf| self.matches_leaf(leaf)))
            && layout.choose_pane(&self.leaf.id)
            && layout.detach_pane()
    }

    /// A hidden tab still owns its connection until the saved target changes.
    #[cfg(test)]
    pub fn exists_in(&self, layout: &agent_interface_core::Layout) -> bool {
        layout.workspaces.iter().any(|workspace| {
            self.profile_matches(workspace)
                && workspace
                    .tabs
                    .iter()
                    .any(|tab| tab.tree.any_leaf(&mut |leaf| self.matches_leaf(leaf)))
        })
    }

    /// Whether `self` matches a pre-indexed `(workspace, leaf)` pair.
    pub fn matches_entry(&self, workspace: &agent_interface_core::Workspace, leaf: &Leaf) -> bool {
        self.profile_matches(workspace) && self.matches_leaf(leaf)
    }

    pub fn matches_leaf(&self, leaf: &Leaf) -> bool {
        self.leaf.id == leaf.id
            && self.leaf.attachment == leaf.attachment
            && self.leaf.empty == leaf.empty
            && self.leaf.view == leaf.view
    }

    pub fn same_session(&self, other: &Self) -> bool {
        self.matches_leaf(&other.leaf)
            && self.directory == other.directory
            && self.source == other.source
            && self.connection.as_ref().map(|c| c.connection_key())
                == other.connection.as_ref().map(|c| c.connection_key())
    }
}

struct Ready {
    default_size: (u16, u16),
    socket: PathBuf,
    panes: Option<Arc<Panes>>,
    layout: Option<agent_interface_tmux::layout::Change>,
    input: agent_interface_tmux::control::PaneId,
    windows: Vec<SessionWindow>,
    window: u32,
    updates: Option<UnboundedReceiver<()>>,
}

impl Drop for Ready {
    fn drop(&mut self) {
        // A completed background task may be cancelled on the foreground
        // executor before installation. It must not join tmux workers there.
        if let Some(panes) = self.panes.take() {
            std::thread::spawn(move || drop(panes));
        }
    }
}

fn shell_refusal(error: agent_interface_roster::profiles::Error) -> String {
    use agent_interface_roster::profiles::Error;
    match error {
        Error::Refused(422) => "This folder is not available to the profile.",
        Error::Refused(503) => "The profile could not start this shell.",
        Error::Refused(_) => "The profile refused this shell.",
        _ => "The workspace profile connection is unavailable.",
    }
    .to_owned()
}

/// "/" is what a new bound pane saves as a placeholder; the provider starts that
/// shell in the profile's home.
fn bound_shell_folder(leaf: &Leaf) -> Option<&str> {
    leaf.cwd.as_deref().filter(|cwd| *cwd != "/")
}

const PROFILE_UNAVAILABLE: &str = "The workspace profile connection is unavailable.";
const PROFILE_CHANGED: &str = "The workspace profile connection changed while attaching.";
/// A run's view lasts about 30 minutes after the run's output ends.
const RUN_VIEW_ENDED: &str = "This run's view has ended.";

fn connect(target: Target) -> Result<Ready, String> {
    connect_selected(target, None, false)
}

fn connect_selected(
    target: Target,
    selected: Option<SessionWindow>,
    reopened: bool,
) -> Result<Ready, String> {
    if target.remote().is_some() {
        return Err("Remote terminal requires a profile stream".into());
    }
    let bound = target.connection.clone();
    if let Some(connection) = &bound {
        connection
            .verify()
            .map_err(|_| PROFILE_UNAVAILABLE.to_owned())?;
    }
    let (socket, session) = if let Some(connection) = &bound {
        let session = match &target.leaf.attachment {
            Some(attachment) => {
                if attachment
                    .source_socket
                    .as_deref()
                    .is_some_and(|path| std::path::Path::new(path) != connection.tmux_socket())
                {
                    return Err("The saved session belongs to a different profile socket.".into());
                }
                attachment.session.clone()
            }
            // The provider creates the shell; the app never starts a bound server.
            None => connection
                .ensure_shell(&target.leaf.id, bound_shell_folder(&target.leaf))
                .map_err(shell_refusal)?,
        };
        (connection.tmux_socket().to_owned(), session)
    } else if let Some(attachment) = &target.leaf.attachment {
        let socket = match &attachment.source_socket {
            Some(path) => {
                sessions::source_socket(Some(path.as_ref())).map_err(|e| e.to_string())?
            }
            None => target.source?,
        };
        (socket, attachment.session.clone())
    } else {
        let directory =
            library::library_directory(target.directory.as_deref()).map_err(|e| e.to_string())?;
        let socket = library::existing_shell_socket(&directory, &target.leaf.id)
            .map_err(|e| {
                tracing::debug!(event = "shell_socket_lookup_failed", error_kind = ?e.kind(), os_error = e.raw_os_error(), "Ordinary shell socket lookup failed");
                e.to_string()
            })?
            .ok_or_else(|| {
                tracing::debug!(event = "shell_socket_absent", "Ordinary shell socket is absent");
                "This saved shell is not running."
            })?;
        let session =
            library::ordinary_session(&target.leaf.id).ok_or("Invalid saved shell identity")?;
        (socket, session)
    };
    let connection = match selected {
        Some(window) if reopened => {
            agent_interface_tmux::connection::connect_reopened(&socket, &session, &window)
        }
        Some(window) => {
            agent_interface_tmux::connection::connect_window(&socket, &session, &window)
        }
        None => agent_interface_tmux::connection::connect(&socket, &session),
    }
    .map_err(|e| e.to_string())?;
    let (wake, updates) = mpsc::unbounded();
    let panes = Panes::start_in_session(
        connection.client,
        &socket,
        &connection.layout,
        connection.session,
        10_000,
        move || {
            let _ = wake.unbounded_send(());
        },
    )
    .map_err(|e| e.to_string())?;
    let ready = Ready {
        default_size: connection.default_size,
        socket,
        panes: Some(Arc::new(panes)),
        window: connection.layout.window,
        windows: connection.windows,
        layout: Some(connection.layout),
        input: connection.input,
        updates: Some(updates),
    };
    if let Some(connection) = &bound {
        connection
            .verify()
            .map_err(|_| PROFILE_CHANGED.to_owned())?;
    }
    Ok(ready)
}

pub(super) struct LiveTerminal {
    pub target: Target,
    refresh_on_reopen: bool,
    /// Whether a remote pane's error is transient, so the automatic retry
    /// may open it again.
    remote_retry: bool,
    /// Whether a remote pane's error is what its agent's restart causes, so
    /// the automatic retry may open it again while the restart is under way.
    remote_restarting: bool,
    /// This pane started its remote agent: keep opening it until it runs.
    launched: bool,
    access: Option<agent_interface_roster::profiles::terminal::Access>,
    view: Option<Entity<TerminalView>>,
    error: Option<String>,
    connecting: bool,
    windows: Vec<SessionWindow>,
    selected_window: Option<SessionWindow>,
    socket: Option<PathBuf>,
    task: Option<Task<()>>,
    closed: Option<gpui::Subscription>,
    /// Starts this ordinary terminal's shell when it is no longer running.
    environment: Option<agent_interface_tmux::shells::Environment>,
    restoring: bool,
    /// The name of the stopped agent this attachment shows. A bound pane
    /// starts it through its connection.
    agent: Option<String>,
    /// Its agent's own restart, as the roster and one inspection tell it.
    restarts: Restarts,
    /// Whether `error` is its session's end, not an attach's error.
    error_is_end: bool,
    /// The roster its agent is followed in, once one has been given.
    roster: Option<super::agent_status::LiveAgents>,
    /// Whether the next connection shows another window of the session it
    /// shows, which is no new session.
    switching: bool,
    protect_size: bool,
    default_size: Option<(u16, u16)>,
    launching: bool,
    launch_result: Option<agent_interface_roster::lifecycle::Outcome>,
    /// Whether the browser shows this terminal. A hidden one keeps its
    /// connection but does not follow its session's window list.
    shown: bool,
    /// Refresh ticks between attempts to reach a lost attachment, and those
    /// left before the next one.
    retry: Retry,
    /// Whether panes are moving: a view connected meanwhile is held too.
    hold_size: bool,
    /// Whether the session's windows may differ from `windows`.
    windows_stale: bool,
    /// Recurring 2s window-list check, armed only while shown on a local pane.
    windows_task: Option<Task<()>>,
    /// Recurring reconnect check, armed only while reconnect is eligible.
    reconnect_task: Option<Task<()>>,
}

/// Which recurring background tasks a `LiveTerminal` needs right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MaintenanceTasks {
    windows: bool,
    reconnect: bool,
}

fn maintenance_tasks(
    shown: bool,
    remote: bool,
    has_attachment: bool,
    error: Option<&str>,
    remote_retry: bool,
    remote_restarting: bool,
    restarts: &Restarts,
) -> MaintenanceTasks {
    let windows = shown && !remote;
    let reconnect = error.is_some()
        && error != Some(RUN_VIEW_ENDED)
        && has_attachment
        && (!remote || reopens_remote(remote_retry, remote_restarting, restarts));
    MaintenanceTasks { windows, reconnect }
}

pub(super) struct Detach;
pub(super) struct RefreshProfile;
/// The sign-in session this pane showed is over.
pub(super) struct SignInEnded;
pub(super) struct OpenTerminal;
/// The terminal's session is attached and can take the keyboard.
pub(super) struct Connected;

impl gpui::EventEmitter<RefreshProfile> for LiveTerminal {}
impl gpui::EventEmitter<Detach> for LiveTerminal {}
impl gpui::EventEmitter<SignInEnded> for LiveTerminal {}
impl gpui::EventEmitter<OpenTerminal> for LiveTerminal {}
impl gpui::EventEmitter<Connected> for LiveTerminal {}
impl gpui::EventEmitter<crate::view::Focus> for LiveTerminal {}

impl LiveTerminal {
    /// Follow the saved directory, so an automatic shell restart uses it.
    pub fn set_cwd(&mut self, leaf: &Leaf) {
        if self.target.matches_leaf(leaf) {
            self.target.leaf.cwd = leaf.cwd.clone();
        }
    }

    /// Only the browser knows whether an attachment is a registered agent.
    pub fn set_agent(
        &mut self,
        agent: Option<String>,
        protect_size: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        if let Some(protect_size) = protect_size
            && self.protect_size != protect_size
        {
            self.protect_size = protect_size;
            if let Some(view) = &self.view {
                let size = self.default_size.filter(|_| protect_size);
                view.update(cx, |view, cx| view.set_agent_default(size, cx));
            }
        }
        if self.agent != agent {
            // Another stopped state is not the one this pane started from.
            if agent.is_some() {
                self.launched = false;
            }
            self.agent = agent;
            self.launch_result = None;
            self.retry = Retry::default();
            self.sync_reconnect_task(cx);
            cx.notify();
        }
    }

    /// This pane's agent, by name, and the roster that follows it. A roster
    /// that cannot say whether the agent is online changes nothing.
    pub fn set_restart(
        &mut self,
        roster: Option<(String, super::agent_status::LiveAgents)>,
        cx: &mut Context<Self>,
    ) {
        let Some((name, agents)) = roster else {
            return;
        };
        let seen = Observation::of(&agents, &name);
        self.roster = Some(agents);
        let Some(seen) = seen else {
            return;
        };
        let before = self.restarts.clone();
        // Only a session this pane attached can have ended; an attach that
        // never reached one says nothing.
        let step = self.restarts.list(&seen, self.client_gone(cx));
        self.restart_step(step, cx);
        self.sync_reconnect_task(cx);
        if self.restarts != before {
            cx.notify();
        }
    }

    /// Whether the client of a session this pane attached has closed. An
    /// attach that never reached a session, or a failed switch over a live
    /// window, is no end.
    fn client_gone(&self, cx: &gpui::App) -> bool {
        self.view.as_ref().is_some_and(|view| view.read(cx).ended())
    }

    /// When the roster this pane follows was last read.
    fn newest_read(&self) -> Option<Instant> {
        self.roster.as_ref().and_then(|roster| roster.observed_at())
    }

    fn restart_step(&mut self, step: RestartStep, cx: &mut Context<Self>) {
        match step {
            RestartStep::Nothing => {}
            RestartStep::Attach => self.retry = Retry::default(),
            RestartStep::Inspect(id) => {
                let (Some(connection), Some(attachment)) =
                    (self.target.connection.clone(), &self.target.leaf.attachment)
                else {
                    let step =
                        self.restarts
                            .inspected(id, None, self.newest_read(), self.client_gone(cx));
                    self.restart_step(step, cx);
                    return;
                };
                let name = attachment.session.clone();
                let work = cx
                    .background_executor()
                    .spawn(async move { latest_restart(connection, &name) });
                cx.spawn(async move |this, cx| {
                    let answer = work.await;
                    let _ = this.update(cx, |terminal, cx| {
                        let gone = terminal.client_gone(cx);
                        let step = terminal.restarts.inspected(
                            id,
                            answer.as_ref(),
                            terminal.newest_read(),
                            gone,
                        );
                        terminal.restart_step(step, cx);
                        terminal.sync_reconnect_task(cx);
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    /// Ask Backbone once to resume or start this pane's agent. The saved
    /// attachment then connects through the automatic retry.
    fn launch_agent(&mut self, resume: bool, cx: &mut Context<Self>) {
        let Some(agent) = self.agent.clone().filter(|_| !self.launching) else {
            return;
        };
        let Some(connection) = self.target.connection.clone() else {
            return;
        };
        self.launching = true;
        self.launch_result = None;
        self.restarts.launched();
        let name = agent.clone();
        let work = cx
            .background_executor()
            .spawn(async move { connection.start_agent(&name, resume) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |terminal, cx| {
                terminal.launching = false;
                let remote = terminal.target.remote().is_some();
                let same = terminal.agent.as_ref() == Some(&agent);
                // The roster may list a remote agent as running before its
                // start returns; its pane still has to open.
                if same || (remote && terminal.agent.is_none()) {
                    use agent_interface_roster::lifecycle::Outcome;
                    // A remote stream that opened meanwhile stays as it is.
                    let closed = !remote || terminal.error.is_some();
                    terminal.launched = remote
                        && closed
                        && matches!(result, Outcome::Accepted(_) | Outcome::AlreadyRunning);
                    if terminal.launched {
                        // Open it as soon as it is up, not after an earlier backoff.
                        terminal.retry = Retry::default();
                    }
                    if same {
                        terminal.launch_result = Some(result);
                    }
                    if closed {
                        terminal.start(cx);
                    }
                    terminal.sync_reconnect_task(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn hide(&mut self, cx: &mut Context<Self>) {
        self.shown = false;
        self.windows_task = None;
        if let Some(view) = &self.view {
            view.update(cx, |view, cx| view.hide(cx));
        }
    }

    /// Whether [`Self::show`] has anything to do.
    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// Whether [`Self::hide`] has anything to do: still shown, or its inner
    /// view has not yet been hidden / still contributes size after an earlier
    /// failed `ignore_size`.
    pub fn needs_hide(&self, cx: &gpui::App) -> bool {
        self.shown
            || self
                .view
                .as_ref()
                .is_some_and(|view| view.read(cx).needs_hide())
    }

    /// The browser shows this terminal again: follow the window list, and
    /// try a lost attachment at the next refresh.
    pub fn show(&mut self, cx: &mut Context<Self>) {
        self.shown = true;
        self.retry = Retry::default();
        if let Some(view) = &self.view {
            view.update(cx, |view, cx| view.show(cx));
        }
        self.sync_maintenance(cx);
    }

    /// Whether this leaf's terminal has keyboard focus.
    pub fn has_focus(&self, window: &Window, cx: &gpui::App) -> bool {
        self.view
            .as_ref()
            .is_some_and(|view| view.read(cx).has_focus(window))
    }

    /// Keep the session's size while this pane moves; see
    /// [`TerminalView::hold_size`].
    pub fn hold_size(&mut self, hold: bool, cx: &mut Context<Self>) {
        self.hold_size = hold;
        if let Some(view) = &self.view {
            view.update(cx, |view, cx| view.hold_size(hold, cx));
        }
    }

    pub fn focus_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.connecting
            && let Some(view) = &self.view
        {
            view.update(cx, |view, cx| view.focus_terminal(window, cx));
        }
    }

    pub fn open_shell(
        &mut self,
        leaf: Leaf,
        environment: agent_interface_tmux::shells::Environment,
        cx: &mut Context<Self>,
    ) {
        if !self.target.matches_leaf(&leaf) {
            return;
        }
        self.target.leaf = leaf;
        self.restoring = false;
        self.start_window(self.selected_window.clone(), Some(environment), false, cx);
    }

    pub fn selection(&self) -> Option<SessionWindow> {
        self.selected_window.clone()
    }

    pub fn new(
        target: Target,
        selected: Option<SessionWindow>,
        environment: Option<agent_interface_tmux::shells::Environment>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut terminal = Self {
            target,
            refresh_on_reopen: false,
            remote_retry: false,
            remote_restarting: false,
            launched: false,
            view: None,
            access: None,
            error: None,
            connecting: false,
            windows: Vec::new(),
            selected_window: selected.clone(),
            socket: None,
            task: None,
            closed: None,
            environment,
            restoring: false,
            agent: None,
            restarts: Restarts::default(),
            error_is_end: false,
            roster: None,
            switching: false,
            protect_size: false,
            default_size: None,
            launching: false,
            launch_result: None,
            shown: true,
            retry: Retry::default(),
            hold_size: false,
            windows_stale: false,
            windows_task: None,
            reconnect_task: None,
        };
        terminal.sync_windows_task(cx);
        terminal.start_window(selected, None, false, cx);
        terminal
    }

    fn maintenance(&self) -> MaintenanceTasks {
        maintenance_tasks(
            self.shown,
            self.target.remote().is_some(),
            self.target.leaf.attachment.is_some(),
            self.error.as_deref(),
            self.remote_retry,
            self.remote_restarting,
            &self.restarts,
        )
    }

    fn sync_maintenance(&mut self, cx: &mut Context<Self>) {
        self.sync_windows_task(cx);
        self.sync_reconnect_task(cx);
    }

    fn sync_windows_task(&mut self, cx: &mut Context<Self>) {
        if !self.maintenance().windows {
            self.windows_task = None;
            return;
        }
        if self.windows_task.is_some() {
            return;
        }
        self.windows_task = Some(cx.spawn(async |this, cx| {
            // tmux shows a session's windows live. Follow additions,
            // removals and renames without a refresh control: list them
            // when the client reports a change, or has gone, only while shown.
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                let Ok(query) = this.update(cx, |terminal, cx| {
                    if !terminal.maintenance().windows {
                        terminal.windows_task = None;
                        return None;
                    }
                    terminal.windows_stale |= terminal
                        .view
                        .as_ref()
                        .is_none_or(|view| view.read(cx).windows_changed());
                    (terminal.windows_stale && !terminal.connecting)
                        .then(|| {
                            terminal
                                .socket
                                .clone()
                                .zip(terminal.selected_window.clone())
                        })
                        .flatten()
                }) else {
                    break;
                };
                let Some((socket, window)) = query else {
                    continue;
                };
                let (socket, window, windows) = cx
                    .background_executor()
                    .spawn(async move {
                        let windows =
                            agent_interface_tmux::connection::session_windows(&socket, &window);
                        (socket, window, windows)
                    })
                    .await;
                if this
                    .update(cx, |terminal, cx| {
                        // Refresh even after a disconnect, so a removed
                        // selected window cannot hide the remaining choices.
                        if !terminal.connecting
                            && let Ok(windows) = windows
                            && terminal.socket.as_ref() == Some(&socket)
                            && terminal.selected_window.as_ref() == Some(&window)
                        {
                            terminal.windows_stale = false;
                            if terminal.windows != windows {
                                terminal.windows = windows;
                                cx.notify();
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn sync_reconnect_task(&mut self, cx: &mut Context<Self>) {
        if !self.maintenance().reconnect {
            self.reconnect_task = None;
            return;
        }
        if self.reconnect_task.is_some() {
            return;
        }
        self.reconnect_task = Some(cx.spawn(async |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                let Ok(keep_running) = this.update(cx, |terminal, cx| {
                    if !terminal.maintenance().reconnect {
                        terminal.reconnect_task = None;
                        return false;
                    }
                    if !terminal.connecting && terminal.retry.due(terminal.shown) {
                        // Retry only the saved attachment. This never
                        // starts an agent, server or replacement shell.
                        terminal.start(cx);
                    }
                    true
                }) else {
                    break;
                };
                if !keep_running {
                    break;
                }
            }
        }));
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if !self.connecting {
            self.start_window(self.selected_window.clone(), None, true, cx);
        }
    }

    /// Open a remote pane again, or refresh its profile first when the open
    /// found the profile unavailable.
    fn reopen_remote(&mut self, cx: &mut Context<Self>) {
        if self.refresh_on_reopen {
            cx.emit(RefreshProfile)
        } else {
            self.start(cx)
        }
    }

    fn start_remote(&mut self, reconnect: bool, cx: &mut Context<Self>) {
        use crate::view::remote::{PANE, Remote, layout};
        self.closed = None;
        // A reconnect keeps the last screen and reason until the new stream
        // opens, instead of flashing an empty Connecting panel each attempt.
        if !reconnect {
            self.view = None;
            self.access = None;
            self.error = None;
        }
        self.connecting = true;
        self.restarts.attempting(false);
        let target = self.target.clone();
        self.refresh_on_reopen = false;
        // The last error's kind stays until this open ends, so a pane that
        // restarts keeps saying so meanwhile.
        let work = cx.background_executor().spawn(async move {
            let profile = target.remote().unwrap();
            let connection = target
                .connection
                .as_ref()
                .filter(|c| c.identity().profile_id == profile)
                .ok_or_else(|| std::io::Error::other(format!("This terminal belongs to profile {profile}. Open it in a workspace bound to that profile.")))?;
            let agent = &target.leaf.attachment.as_ref().unwrap().session;
            let (stream, writer, close) = connection.open_terminal(agent)?;
            let (wake, updates) = mpsc::unbounded();
            let (size, access) = (stream.size, stream.access);
            let remote = Remote::start(stream, writer, close, move || {
                let _ = wake.unbounded_send(());
            })?;
            Ok::<_, std::io::Error>((remote, size, access, updates))
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |terminal, cx| {
                terminal.connecting = false;
                match result {
                    Ok((remote, size, access, updates)) => {
                        terminal.error = None;
                        terminal.error_is_end = false;
                        terminal.remote_retry = false;
                        terminal.remote_restarting = false;
                        terminal.restarts.connected(false);
                        terminal.launched = false;
                        terminal.launch_result = None;
                        terminal.access = Some(access);
                        let view = cx.new(|cx| {
                            TerminalView::embedded(
                                Arc::new(remote),
                                vec![layout(size)],
                                PANE,
                                appearance(),
                                updates,
                                cx,
                            )
                        });
                        if terminal.hold_size {
                            view.update(cx, |view, cx| view.hold_size(true, cx));
                        }
                        if !terminal.shown {
                            view.update(cx, |view, cx| view.hide(cx));
                        }
                        // Keep the backoff across a stream that opens and drops
                        // at once; reset it after one that stayed up.
                        let opened = std::time::Instant::now();
                        terminal.closed = Some(cx.subscribe(
                            &view,
                            move |terminal, _, event: &crate::view::Disconnected, cx| {
                                let error = event
                                    .0
                                    .clone()
                                    .unwrap_or_else(|| crate::view::remote::CONNECTION_LOST.into());
                                terminal.remote_retry = retries_after_end(&error);
                                terminal.remote_restarting =
                                    error == crate::view::remote::PROCESS_EXITED;
                                if opened.elapsed() >= STABLE {
                                    terminal.retry = Retry::default();
                                }
                                terminal.error = Some(error);
                                terminal.error_is_end = true;
                                terminal.restarts.disconnected();
                                terminal.sync_reconnect_task(cx);
                                cx.notify();
                            },
                        ));
                        cx.subscribe(&view, |_, _, _: &crate::view::Focus, cx| {
                            cx.emit(crate::view::Focus)
                        })
                        .detach();
                        terminal.view = Some(view);
                        terminal.sync_reconnect_task(cx);
                        cx.emit(Connected);
                    }
                    Err(error) => {
                        terminal.refresh_on_reopen = matches!(
                            error.kind(),
                            std::io::ErrorKind::NotConnected | std::io::ErrorKind::PermissionDenied
                        );
                        terminal.remote_retry = retries_after_open(&error, terminal.launched);
                        terminal.remote_restarting =
                            agent_interface_roster::profiles::terminal::refusal_code(&error)
                                == Some("not_found");
                        terminal.launched &= terminal.remote_retry;
                        if error.kind() == std::io::ErrorKind::AddrNotAvailable {
                            cx.emit(RefreshProfile);
                        }
                        terminal.error = Some(error.to_string());
                        terminal.error_is_end = false;
                        terminal.restarts.attach_failed(false);
                        terminal.sync_reconnect_task(cx);
                    }
                }
                cx.notify();
            });
        }));
    }

    fn start_window(
        &mut self,
        selected: Option<SessionWindow>,
        environment: Option<agent_interface_tmux::shells::Environment>,
        reconnect: bool,
        cx: &mut Context<Self>,
    ) {
        let switching = std::mem::take(&mut self.switching);
        if self.target.remote().is_some() {
            self.start_remote(reconnect, cx);
            return;
        }
        // A switch to another window keeps hearing whether the session it
        // shows ends; its new view replaces this once it is ready.
        if !switching {
            self.closed = None;
        }
        // Keep the old client attached until its replacement is ready. A source
        // with destroy-unattached enabled must not disappear during navigation.
        if let Some(view) = &self.view {
            view.update(cx, |view, _| view.suspend_input());
        }
        // Retain the last output and error while retrying, instead of flashing
        // an empty Connecting panel on every automatic attempt.
        self.connecting = true;
        self.restarts.attempting(switching);
        let target = self.target.clone();
        let opened_shell = environment.is_some();
        let automatic = self.restoring;
        let connection = cx.background_executor().spawn(async move {
            let attempt = CONNECTION_ATTEMPTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let span = tracing::debug_span!("terminal_connect", attempt, pane_id = %target.leaf.id, attached = target.leaf.attachment.is_some(), explicit_open = environment.is_some());
            let _entered = span.enter();
            let started = std::time::Instant::now();
            tracing::debug!(event = "terminal_connect_started", "Connecting terminal");
            let result = (|| {
                let reopened = reconnect || environment.is_some();
                if let Some(environment) = environment {
                    if !target.leaf.runs_terminal() || target.leaf.attachment.is_some() {
                        return Err("Only an ordinary terminal can be opened.".into());
                    }
                    let directory = library::library_directory(target.directory.as_deref())
                        .map_err(|error| error.to_string())?;
                    let socket = library::prepare_shell(&directory, &target.leaf.id, automatic)
                        .map_err(|error| error.to_string())?;
                    agent_interface_tmux::shells::ensure(
                        &socket,
                        &[agent_interface_tmux::shells::Request {
                            id: target.leaf.id.clone(),
                            cwd: target.leaf.cwd.as_ref().map(PathBuf::from),
                        }],
                        &environment,
                    )
                    .map_err(|error| error.to_string())?;
                }
                match selected {
                    Some(window) => connect_selected(target, Some(window), reopened),
                    None => connect(target),
                }
            })();
            match &result {
                Ok(ready) => tracing::debug!(event = "terminal_connected", attempt, window_id = ready.window, "Terminal connected"),
                Err(_) => tracing::debug!(event = "terminal_connect_failed", attempt, "Terminal connection failed"),
            }
            tracing::trace!(event = "terminal_connect_finished", attempt, elapsed_ms = started.elapsed().as_millis() as u64, success = result.is_ok(), "Terminal connection finished");
            result
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = connection.await;
            let _ = this.update(cx, |terminal, cx| {
                terminal.connecting = false;
                match result {
                    Ok(mut ready) => {
                        terminal.retry = Retry::default();
                        terminal.error = None;
                        terminal.error_is_end = false;
                        terminal.restarts.connected(switching);
                        terminal.restoring = false;
                        terminal.launch_result = None;
                        terminal.socket = Some(ready.socket.clone());
                        terminal.windows = std::mem::take(&mut ready.windows);
                        terminal.selected_window = terminal
                            .windows
                            .iter()
                            .find(|window| window.id == ready.window)
                            .cloned();
                        let panes = ready.panes.take().unwrap();
                        let panes: Arc<dyn crate::view::backend::Backend> =
                            if terminal.target.is_run_view() {
                                Arc::new(crate::view::backend::ReadOnly(panes))
                            } else {
                                panes
                            };
                        let view = cx.new(|cx| {
                            TerminalView::embedded(
                                panes,
                                ready.layout.take().unwrap().panes,
                                ready.input,
                                appearance(),
                                ready.updates.take().unwrap(),
                                cx,
                            )
                        });
                        if !terminal.shown {
                            view.update(cx, |view, cx| view.hide(cx));
                        }
                        terminal.default_size = Some(ready.default_size);
                        if terminal.protect_size {
                            view.update(cx, |view,cx| view.set_agent_default(terminal.default_size,cx));
                        }
                        if terminal.hold_size {
                            view.update(cx, |view, cx| view.hold_size(true, cx));
                        }
                        terminal.closed = Some(cx.subscribe(
                            &view,
                            |terminal, _, event: &crate::view::Disconnected, cx| {
                                tracing::warn!(event = "terminal_disconnected", pane_id = %terminal.target.leaf.id, attached = terminal.target.leaf.attachment.is_some(), has_failure = event.0.is_some(), "Terminal connection ended");
                                terminal.error_is_end = true;
                                terminal.error = Some(if terminal.target.is_run_view() {
                                    RUN_VIEW_ENDED.into()
                                } else {
                                    event
                                        .0
                                        .clone()
                                        .unwrap_or_else(|| "Session disconnected".into())
                                });
                                terminal.restarts.disconnected();
                                // A shell lost while shown, such as when its server
                                // stops, gets the same one automatic restart.
                                if terminal.target.leaf.attachment.is_none() {
                                    terminal.start(cx);
                                }
                                if terminal.target.is_sign_in() {
                                    cx.emit(SignInEnded);
                                }
                                terminal.sync_reconnect_task(cx);
                                cx.notify();
                            },
                        ));
                        cx.subscribe(&view, |_, _, _: &crate::view::Focus, cx| {
                            cx.emit(crate::view::Focus);
                        })
                        .detach();
                        terminal.view = Some(view);
                        terminal.sync_reconnect_task(cx);
                        cx.emit(Connected);
                    }
                    Err(error) => {
                        // An ordinary shell that is no longer running, such as
                        // after a restart, starts again once in its saved folder.
                        if !terminal.restoring
                            && !opened_shell
                            && terminal.target.leaf.attachment.is_none()
                            && let Some(environment) = terminal.environment.clone()
                        {
                            terminal.restoring = true;
                            terminal.start_window(
                                terminal.selected_window.clone(),
                                Some(environment),
                                false,
                                cx,
                            );
                        } else {
                            terminal.restoring = false;
                            // Only tmux can say the session is gone; a profile
                            // connection that failed to verify may come back.
                            let session_gone =
                                error != PROFILE_UNAVAILABLE && error != PROFILE_CHANGED;
                            terminal.error = Some(if session_gone && terminal.target.is_run_view() {
                                RUN_VIEW_ENDED.into()
                            } else {
                                error
                            });
                            terminal.error_is_end = false;
                            terminal.restarts.attach_failed(switching);
                            if session_gone && terminal.target.is_sign_in() {
                                cx.emit(SignInEnded);
                            }
                            terminal.sync_reconnect_task(cx);
                        }
                    }
                }
                cx.notify();
            });
        }));
    }
}

impl LiveTerminal {
    /// The session's windows and which one is shown, for the pane header.
    pub fn windows_for_header(&self) -> Vec<(SessionWindow, bool)> {
        self.windows
            .iter()
            .map(|window| {
                let current = self
                    .selected_window
                    .as_ref()
                    .is_some_and(|selected| selected.id == window.id);
                (window.clone(), current)
            })
            .collect()
    }

    /// Show another of the session's windows.
    pub fn select_window(&mut self, window: SessionWindow, cx: &mut Context<Self>) {
        if !self.connecting {
            self.switching = true;
            self.start_window(Some(window), None, false, cx);
        }
    }
}

impl Render for LiveTerminal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Settings changes apply to terminals that are already connected.
        let current = appearance();
        if let Some(view) = &self.view {
            view.update(cx, |view, cx| view.set_appearance(&current, cx));
        }
        let (t, c) = (design::tokens(), design::colors());
        let line = |text: String, color: gpui::Rgba| {
            ui::text(
                div()
                    .px(gpui::px(t.space.s12))
                    .py(gpui::px(t.space.s8))
                    .text_color(color),
                &t.text.body,
            )
            .font_family(t.font.ui.clone())
            .child(text)
        };
        let attached = self.view.is_some() && !self.client_gone(cx);
        let followed = follows_restart(
            self.target.remote().is_some(),
            self.error.is_some(),
            self.remote_retry,
            self.remote_restarting,
        );
        let none = Restarts::default();
        let restarts = if followed { &self.restarts } else { &none };
        let restart = restarts.shown(attached);
        let agent = startable(self.agent.as_deref(), followed, &self.restarts);
        let drawn = drawn(
            restarts,
            self.error.as_deref(),
            self.error_is_end,
            attached,
            agent,
            self.target.leaf.attachment.is_some(),
            self.target.is_sign_in(),
        );
        if let Some(view) = &self.view {
            view.update(cx, |view, cx| view.quiet_end(drawn.quiet_end, cx));
        }
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(c.surface)
            .when_some(self.access, |el, access| {
                el.child(line(
                    match access {
                        agent_interface_roster::profiles::terminal::Access::Watch => {
                            "Remote terminal · Watch only"
                        }
                        agent_interface_roster::profiles::terminal::Access::Type => {
                            "Remote terminal · Can type"
                        }
                    }
                    .into(),
                    c.muted,
                ))
            })
            .child(
                div().flex_1().min_h_0().children(
                    (!self.connecting || self.error.is_some())
                        .then(|| self.view.clone())
                        .flatten(),
                ),
            )
            .when(self.connecting && self.error.is_none(), |el| {
                el.child(line("Connecting…".into(), c.muted))
            })
            // A stopped agent is not an error; say so and offer its launch.
            .when_some(drawn.ended, |el, ended| {
                let attached = self.target.leaf.attachment.is_some();
                let launching = self.launching;
                // A remote pane that is no stopped agent and does not restart
                // says what went wrong and offers to open it again.
                let remote =
                    remote_failure(self.target.remote().is_some(), agent, restart.as_ref());
                // In a short pane the text scrolls and the buttons stay.
                el.child(
                    div()
                        .id("ended-message")
                        .min_h_0()
                        .overflow_y_scroll()
                        // A remote failure is said whole, even after a restart.
                        .children(
                            if remote {
                                self.error.clone()
                            } else {
                                ended.error
                            }
                            .map(|error| line(error, c.attention_text)),
                        )
                        .when(!remote, |el| el.child(line(ended.message, c.muted)))
                        // Shown whole, wrapping, as the service wrote it.
                        .children(ended.reason.map(|reason| line(reason, c.muted))),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .flex_wrap()
                        .gap(gpui::px(t.space.s8))
                        .px(gpui::px(t.space.s12))
                        .pb(gpui::px(t.space.s8))
                        // A stopped agent offers its launch whichever machine
                        // it runs on.
                        .when(ended.launch, |el| {
                            el.child(
                                ui::button("resume-agent", "Resume", ui::Button::Primary)
                                    .when(launching, |el| el.opacity(0.4))
                                    .on_click(cx.listener(|terminal, _, _, cx| {
                                        terminal.launch_agent(true, cx)
                                    })),
                            )
                            .child(
                                ui::button("start-agent", "Start new", ui::Button::Secondary)
                                    .when(launching, |el| el.opacity(0.4))
                                    .on_click(cx.listener(|terminal, _, _, cx| {
                                        terminal.launch_agent(false, cx)
                                    })),
                            )
                        })
                        // The roster may lag; the remote open says what is wrong.
                        .when(self.target.remote_bound(), |el| {
                            el.child(
                                ui::button(
                                    "reopen-remote",
                                    "Open again",
                                    if remote {
                                        ui::Button::Primary
                                    } else {
                                        ui::Button::Secondary
                                    },
                                )
                                .on_click(
                                    cx.listener(|terminal, _, _, cx| terminal.reopen_remote(cx)),
                                ),
                            )
                        })
                        .when(remote, |el| {
                            el.child(
                                ui::button("detach-remote", "Detach", ui::Button::Secondary)
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Detach))),
                            )
                        })
                        .when(!remote && !attached, |el| {
                            el.child(
                                ui::button("open-terminal", "Open terminal", ui::Button::Secondary)
                                    .on_click(cx.listener(|terminal, _, _, cx| {
                                        // The provider starts a bound shell; connect asks it again.
                                        if terminal.target.connection.is_some() {
                                            terminal.start(cx);
                                        } else {
                                            cx.emit(OpenTerminal);
                                        }
                                    })),
                            )
                        })
                        .when(!remote && attached, |el| {
                            el.child(
                                ui::button("detach", "Detach", ui::Button::Secondary)
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Detach))),
                            )
                        }),
                )
                .when(!remote && launching, |el| {
                    el.child(line("Asking Agent Backbone…".into(), c.muted))
                })
                .when_some(
                    self.launch_result.as_ref().filter(|_| !remote),
                    |el, result| el.child(line(result.message(), c.muted)),
                )
            })
            // Last, so it paints over the terminal, whose size it leaves alone.
            .when(drawn.pending, |el| {
                el.child(
                    div()
                        .absolute()
                        .top(gpui::px(t.space.s8))
                        .right(gpui::px(t.space.s12))
                        .child(ui::tag("Restart pending", ui::Tone::Plain)),
                )
            })
    }
}

/// The terminal font and colours from the current settings and design tokens.
pub(super) fn appearance() -> Appearance {
    let (tokens, terminal) = (design::tokens(), design::terminal());
    Appearance {
        font_family: tokens.font.mono.clone().into(),
        font_size: super::settings::font_size(),
        foreground: terminal.text,
        background: terminal.background,
        cursor: terminal.cursor,
        selection: terminal.selection,
        selection_text: terminal.selection_text,
        palette: terminal.palette,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires an installed Linux font and graphical session; run in graphical CI"]
    fn linux_terminal_font_has_uniform_ascii_cells() {
        let app = gpui_platform::application();
        let text = app.text_system();
        let appearance = appearance();
        assert!(
            text.all_font_names()
                .contains(&appearance.font_family.to_string())
        );
        let font = gpui::font(appearance.font_family.clone());
        let id = text.resolve_font(&font);
        let cell = crate::view::cell_size(&text, &appearance);
        for ch in ' '..='~' {
            let advance = text
                .advance(id, gpui::px(appearance.font_size), ch)
                .unwrap();
            assert!(
                (f32::from(advance.width - cell.width)).abs() < 0.01,
                "{ch:?}: {advance:?}, cell {cell:?}"
            );
        }
        println!(
            "Linux terminal font {}: ASCII cell {:?}",
            appearance.font_family, cell
        );
    }
    use agent_interface_core::Attachment;
    use agent_interface_term::Screen;
    use agent_interface_test_support::TmuxServer;
    use std::{
        collections::HashMap,
        path::Path,
        time::{Duration, Instant},
    };

    fn saved_target(id: &str, session: &str, socket: &Path) -> Target {
        Target {
            connection: None,
            leaf: Leaf {
                id: id.into(),
                cwd: None,
                empty: false,
                view: None,
                attachment: Some(Attachment {
                    remote_profile: None,
                    session: session.into(),
                    source_socket: Some(socket.to_string_lossy().into_owned()),
                }),
            },
            directory: None,
            source: Err("use saved socket".into()),
        }
    }

    #[test]
    fn bound_attachment_ignores_the_window_source_and_refuses_foreign_targets() {
        use crate::roster::content::tests::{Reply, provider_with_tmux};
        use serde_json::json;
        let a = TmuxServer::start().unwrap();
        let b = TmuxServer::start().unwrap();
        for server in [&a, &b] {
            server
                .run(&["new-session", "-d", "-s", "same-name", "cat"])
                .unwrap();
        }
        let socket = a.socket().unwrap();
        let other = b.socket().unwrap();
        let identity = json!({"protocol_version":2,"profile_id":"profile-a","instance_id":"instance-a","machine":{"id":"machine-a"}});
        let (_dir, connection, server) = provider_with_tmux(
            "a",
            (0..3)
                .map(|_| Reply::ok("/api/profile", identity.clone()))
                .collect(),
            Some(socket.clone()),
        );
        let mut model = agent_interface_core::Layout::initial("/tmp".into());
        model.workspaces[0].profile_id = Some("profile-a".into());
        model.attach(Some(Attachment {
            remote_profile: None,
            session: "same-name".into(),
            source_socket: None,
        }));
        let mut target = Target {
            connection: Some(connection),
            leaf: model.pane().unwrap().clone(),
            directory: None,
            source: Ok(other.clone()),
        };
        assert!(target.exists_in(&model));
        let ready = connect(target.clone()).unwrap();
        assert_eq!(ready.socket, socket);
        assert!(b.run(&["list-clients"]).unwrap().is_empty());
        drop(ready);
        target.leaf.attachment.as_mut().unwrap().source_socket =
            Some(other.to_str().unwrap().into());
        assert!(
            connect(target.clone())
                .err()
                .expect("attachment must fail")
                .contains("different profile socket")
        );
        assert!(b.run(&["list-clients"]).unwrap().is_empty());
        server.join().unwrap();
    }

    #[test]
    fn changed_binding_during_attachment_releases_the_owned_client() {
        use crate::roster::content::tests::{Reply, provider_with_tmux};
        use serde_json::json;
        let tmux = TmuxServer::start().unwrap();
        let socket = tmux.socket().unwrap();
        let identity = json!({"protocol_version":2,"profile_id":"profile-a","instance_id":"instance-a","machine":{"id":"machine-a"}});
        let (_dir, connection, server) = provider_with_tmux(
            "a",
            vec![
                Reply::ok("/api/profile", identity),
                Reply {
                    status: 409,
                    ..Reply::ok(
                        "/api/profile",
                        json!({"detail":{"code":"binding_mismatch"}}),
                    )
                },
            ],
            Some(socket),
        );
        let mut model = agent_interface_core::Layout::initial("/tmp".into());
        model.attach(Some(Attachment {
            remote_profile: None,
            session: "fixture".into(),
            source_socket: None,
        }));
        let target = Target {
            connection: Some(connection),
            leaf: model.pane().unwrap().clone(),
            directory: None,
            source: Err("no window source".into()),
        };
        assert!(
            connect(target)
                .err()
                .expect("attachment must fail")
                .contains("changed while attaching")
        );
        server.join().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !tmux.run(&["list-clients"]).unwrap().is_empty() {
            assert!(Instant::now() < deadline, "bound client was not released");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn attachment_survives_navigation_and_detach_returns_the_same_pane_to_its_chooser() {
        let mut model = agent_interface_core::Layout::initial("/work".into());
        model.attach(Some(Attachment {
            remote_profile: None,
            session: "worker".into(),
            source_socket: Some("/fixture/source".into()),
        }));
        let target = Target {
            connection: None,
            leaf: model.pane().unwrap().clone(),
            directory: None,
            source: Ok("/fixture/source".into()),
        };
        let workspace = model.selected.clone();
        let tab = model.tab().unwrap().id.clone();
        model.add_tab(None, "/other".into(), true);
        assert!(target.exists_in(&model));
        assert!(!target.detach_from(&mut model));
        model.add_workspace("Other".into());
        assert!(target.exists_in(&model));
        model.choose_workspace(&workspace);
        model.choose_tab(&tab);
        model.split(
            agent_interface_core::Direction::Right,
            "/other".into(),
            true,
        );
        model.set_focus_mode(true);
        assert!(target.exists_in(&model));
        model.set_focus_mode(false);
        assert!(target.detach_from(&mut model));
        let pane = model.pane().unwrap();
        assert!(pane.empty && pane.attachment.is_none());
        assert_eq!(pane.id, target.leaf.id);
        assert_eq!(pane.cwd, target.leaf.cwd);
        assert!(!target.exists_in(&model));
        assert!(model.fill_pane(
            &tab,
            &target.leaf.id,
            Some(Attachment {
                remote_profile: None,
                session: "replacement".into(),
                source_socket: Some("/fixture/source".into()),
            })
        ));
        assert!(!target.detach_from(&mut model));
        assert_eq!(
            model.pane().unwrap().attachment.as_ref().unwrap().session,
            "replacement"
        );
    }

    fn text(screen: &Screen) -> String {
        (0..screen.rows())
            .flat_map(|row| (0..screen.cols()).map(move |col| (row, col)))
            .filter_map(|(row, col)| screen.cell(row, col).map(|(text, _)| text))
            .collect()
    }

    #[test]
    fn a_finished_pane_closes_from_a_hidden_workspace_and_leaves_the_shown_one() {
        let mut layout = agent_interface_core::Layout::initial("/".into());
        layout.add_workspace("Work".into());
        layout.add_tab(Some("kept".into()), "/".into(), true);
        layout.add_tab(Some("sign-in-codex".into()), "/".into(), true);
        layout.attach(Some(Attachment {
            remote_profile: None,
            session: "sign-in-codex".into(),
            source_socket: None,
        }));
        let leaf = (*layout.pane().unwrap()).clone();
        let finished = layout.tab().unwrap().id.clone();
        let target = Target {
            connection: None,
            leaf,
            directory: None,
            source: Err("unused".into()),
        };
        let kept = layout.workspace().unwrap().tabs[0].id.clone();
        layout.choose_tab(&kept);
        let work = layout.workspace().unwrap().id.clone();
        layout.add_workspace("Elsewhere".into());
        let elsewhere = layout.workspace().unwrap().id.clone();
        assert_ne!(work, elsewhere);

        assert!(target.close_from(&mut layout));

        assert_eq!(layout.workspace().unwrap().id, elsewhere);
        layout.choose_workspace(&work);
        assert_eq!(layout.tab().unwrap().id, kept);
        assert!(
            layout
                .workspace()
                .unwrap()
                .tabs
                .iter()
                .all(|tab| tab.id != finished)
        );
        assert!(!target.close_from(&mut layout));
    }

    #[test]
    fn a_finished_pane_empties_a_pinned_tab_instead_of_closing_it() {
        let mut layout = agent_interface_core::Layout::initial("/".into());
        layout.add_tab(Some("sign-in-codex".into()), "/".into(), true);
        layout.attach(Some(Attachment {
            remote_profile: None,
            session: "sign-in-codex".into(),
            source_socket: None,
        }));
        let tab = layout.tab().unwrap().id.clone();
        assert!(layout.set_tab_pinned(&tab, true));
        let target = Target {
            connection: None,
            leaf: (*layout.pane().unwrap()).clone(),
            directory: None,
            source: Err("unused".into()),
        };

        assert!(target.close_from(&mut layout));

        assert_eq!(layout.tab().unwrap().id, tab);
        let pane = layout.pane().unwrap();
        assert!(pane.empty && pane.attachment.is_none());
    }

    #[test]
    fn retry_waits_for_the_exact_saved_session_without_creating_it() {
        let server = TmuxServer::start().unwrap();
        let socket = server.socket().unwrap();
        let target = saved_target("123456abcdef", "returning", &socket);
        server
            .run(&["new-session", "-d", "-s", "returning-extra", "cat"])
            .unwrap();
        let original = server
            .run(&["list-sessions", "-F", "#{session_name}"])
            .unwrap();
        for _ in 0..2 {
            assert!(connect(target.clone()).is_err());
            assert_eq!(
                server
                    .run(&["list-sessions", "-F", "#{session_name}"])
                    .unwrap(),
                original
            );
            assert!(server.run(&["list-clients"]).unwrap().is_empty());
        }
        server
            .run(&["new-session", "-d", "-s", "returning", "cat"])
            .unwrap();
        server
            .run(&["new-window", "-d", "-t", "=returning:", "cat"])
            .unwrap();
        let first = connect(target.clone()).unwrap();
        let selected = first
            .windows
            .iter()
            .find(|window| window.id != first.window)
            .unwrap()
            .clone();
        let retained = connect_selected(target.clone(), Some(selected.clone()), true).unwrap();
        assert_eq!(retained.window, selected.id);
        server
            .run(&["kill-window", "-t", &format!("@{}", selected.id)])
            .unwrap();
        assert!(connect_selected(target.clone(), Some(selected.clone()), true).is_err());
        let remaining =
            agent_interface_tmux::connection::session_windows(&socket, &selected).unwrap();
        assert_eq!(remaining.len(), 1);
        let recovered =
            connect_selected(target.clone(), Some(remaining[0].clone()), false).unwrap();
        assert_eq!(recovered.window, remaining[0].id);
        server.run(&["kill-session", "-t", "=returning"]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !first.panes.as_ref().unwrap().is_finished() {
            first.panes.as_ref().unwrap().take_update();
            assert!(
                Instant::now() < deadline,
                "closed session did not disconnect"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(connect_selected(target.clone(), Some(selected.clone()), true).is_err());
        server
            .run(&["new-session", "-d", "-s", "returning", "cat"])
            .unwrap();
        let returned = connect_selected(target, Some(selected.clone()), true).unwrap();
        assert_ne!(returned.window, selected.id);
        assert!(!returned.panes.as_ref().unwrap().is_finished());
    }

    #[test]
    fn local_window_selection_streams_and_types_without_switching_the_source() {
        let server = TmuxServer::start().unwrap();
        server
            .run(&[
                "new-session",
                "-d",
                "-s",
                "window-source",
                "-x",
                "80",
                "-y",
                "24",
                "cat",
            ])
            .unwrap();
        let second = server
            .run(&[
                "new-window",
                "-d",
                "-t",
                "=window-source:",
                "-n",
                "second",
                "-P",
                "-F",
                "#{window_id}",
                "sh",
                "-c",
                "printf 'second-window-ready\\n'; exec cat",
            ])
            .unwrap();
        let socket = server.socket().unwrap();
        let current = || {
            server
                .run(&[
                    "display-message",
                    "-p",
                    "-t",
                    "=window-source:",
                    "#{window_id}",
                ])
                .unwrap()
        };
        let original = current();
        let target = saved_target("123456abcdef", "window-source", &socket);
        let mut refreshed = target.clone();
        refreshed.leaf.cwd = Some("/updated/saved/directory".into());
        assert!(target.same_session(&refreshed));
        refreshed.leaf.id = "ffffffffffff".into();
        assert!(!target.same_session(&refreshed));
        let first = connect(target.clone()).unwrap();
        let selected = first
            .windows
            .iter()
            .find(|window| format!("@{}", window.id) == second.trim())
            .unwrap()
            .clone();
        server
            .run(&[
                "set-option",
                "-t",
                "=window-source:",
                "destroy-unattached",
                "on",
            ])
            .unwrap();
        let ready = connect_selected(target.clone(), Some(selected.clone()), false).unwrap();
        drop(first);
        assert_eq!(ready.window, selected.id);
        let panes = ready.panes.as_ref().unwrap();
        let wait = |marker: &str| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(update) = panes.take_update()
                    && update
                        .screens
                        .iter()
                        .any(|(_, screen)| text(screen).contains(marker))
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "missing {marker}: {:?}",
                    panes.failure()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait("second-window-ready");
        panes
            .send_input(ready.input, b"selected-window-input\r")
            .unwrap();
        wait("selected-window-input");
        assert_eq!(current(), original);
        let original_text = server
            .run(&["capture-pane", "-p", "-t", "=window-source:"])
            .unwrap();
        assert!(!original_text.contains("selected-window-input"));
        // Restore the fixture's ordinary lifetime before testing removal.
        server
            .run(&[
                "set-option",
                "-t",
                "=window-source:",
                "destroy-unattached",
                "off",
            ])
            .unwrap();
        let moved =
            agent_interface_tmux::connection::connect_window(&socket, "window-source", &selected)
                .unwrap();
        // Move after discovery/attachment, before the attached capture starts.
        server
            .run(&["move-window", "-s", second.trim(), "-t", "=fixture:1"])
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while panes.failure().is_none() {
            assert!(Instant::now() < deadline, "removed window stayed available");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(panes.send_input(ready.input, b"must-not-send").is_err());
        drop(ready);
        assert!(
            Panes::start_in_session(
                moved.client,
                &socket,
                &moved.layout,
                moved.session,
                100,
                || {}
            )
            .is_err()
        );
        assert!(connect_selected(target, Some(selected), false).is_err());
        assert_eq!(current(), original);
        assert!(
            server
                .run(&["has-session", "-t", "=window-source:"])
                .is_ok()
        );
    }

    #[test]
    fn an_agent_tile_takes_its_own_size_and_releases_it_on_hide_or_direct_close() {
        let server = TmuxServer::start().unwrap();
        for session in ["agent", "other"] {
            server
                .run(&[
                    "new-session",
                    "-d",
                    "-s",
                    session,
                    "-x",
                    "120",
                    "-y",
                    "40",
                    "cat",
                ])
                .unwrap();
        }
        let socket = server.socket().unwrap();
        let open = |session: &str| connect(saved_target("abcdef123456", session, &socket)).unwrap();
        let wait = |session: &str, expected: &str| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let size = server
                    .run(&[
                        "display-message",
                        "-p",
                        "-t",
                        &format!("={session}:"),
                        "#{window_width}x#{window_height}",
                    ])
                    .unwrap();
                if size.trim() == expected {
                    break;
                }
                assert!(Instant::now() < deadline, "expected {expected}, saw {size}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let other = open("other");
        other.panes.as_ref().unwrap().set_size(95, 30).unwrap();
        wait("other", "95x30");
        let ready = open("agent");
        let panes = ready.panes.as_ref().unwrap();
        panes.set_agent_default(Some(ready.default_size));
        panes.set_size(20, 10).unwrap();
        wait("agent", "20x10");
        panes.ignore_size().unwrap();
        wait("agent", "120x40");
        panes.set_size(94, 33).unwrap();
        wait("agent", "94x33");
        let pane_id = server
            .run(&["display-message", "-p", "-t", "=agent:", "#{pane_id}"])
            .unwrap();
        let pane = agent_interface_tmux::control::PaneId(
            pane_id.trim().trim_start_matches('%').parse().unwrap(),
        );
        panes.send_input(pane, b"after-sizing\n").unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert_eq!(panes.failure(), None);
            if panes.control_replies_drained()
                && server
                    .run(&["capture-pane", "-p", "-t", "=agent:"])
                    .unwrap()
                    .contains("after-sizing")
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "input after guarded sizing did not reach the pane"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(ready);
        wait("agent", "120x40");
        wait("other", "95x30");
        let again = open("agent");
        let panes = again.panes.as_ref().unwrap();
        panes.set_agent_default(Some(again.default_size));
        panes.set_size(20, 10).unwrap();
        wait("agent", "20x10");
        panes.ignore_size().unwrap();
        drop(again);
        wait("agent", "120x40");
        wait("other", "95x30");
        // tmux can reassign a surviving client when a session is destroyed.
        // A late release for the old agent must not resize its new session.
        let reassigned = open("agent");
        let panes = reassigned.panes.as_ref().unwrap();
        panes.set_agent_default(Some(reassigned.default_size));
        panes.set_size(80, 24).unwrap();
        wait("agent", "80x24");
        let client = server
            .run(&["list-clients", "-t", "=agent:", "-F", "#{client_name}"])
            .unwrap();
        server
            .run(&["switch-client", "-c", client.trim(), "-t", "=other:"])
            .unwrap();
        drop(other);
        wait("other", "80x24");
        panes.ignore_size().unwrap();
        drop(reassigned);
        wait("other", "80x24");
    }

    #[test]
    fn a_declared_size_resizes_the_session_like_an_ordinary_client() {
        let server = TmuxServer::start().unwrap();
        server
            .run(&[
                "new-session",
                "-d",
                "-s",
                "sized",
                "-x",
                "100",
                "-y",
                "30",
                "cat",
            ])
            .unwrap();
        server
            .run(&["new-window", "-d", "-t", "=sized:", "cat"])
            .unwrap();
        let socket = server.socket().unwrap();
        let sizes = || {
            server
                .run(&[
                    "list-windows",
                    "-t",
                    "=sized:",
                    "-F",
                    "#{window_width}x#{window_height}",
                ])
                .unwrap()
        };
        let target = saved_target("abcdef123456", "sized", &socket);
        let ready = connect(target.clone()).unwrap();
        // Connecting alone leaves the session's geometry alone.
        assert_eq!(sizes().trim(), "100x30\n100x30");
        let panes = ready.panes.as_ref().unwrap();
        panes.set_size(60, 20).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(update) = panes.take_update()
                && update
                    .layout
                    .iter()
                    .any(|pane| pane.cols == 60 && pane.rows == 20)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "layout not resized: {:?}",
                panes.failure()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // As with the source's nested clients, every window of the session
        // follows the client under tmux's default window-size policy.
        assert_eq!(sizes().trim(), "60x20\n60x20");
        server
            .run(&["set-window-option", "-g", "window-size", "smallest"])
            .unwrap();
        let wide = connect(target).unwrap();
        wide.panes.as_ref().unwrap().set_size(80, 25).unwrap();
        let wait_size = |expected: &str| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let actual = sizes();
                if actual.trim() == expected {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "size did not reach {expected:?}; actual={actual:?}; narrow={:?}; wide={:?}; clients={:?}",
                    panes.failure(),
                    wide.panes.as_ref().unwrap().failure(),
                    server.run(&[
                        "list-clients",
                        "-F",
                        "#{client_name}:#{client_width}x#{client_height}:#{client_flags}",
                    ])
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        // Finish the wide client's resize before hiding the narrow client,
        // so that resize cannot incidentally apply the later flag change.
        let deadline = Instant::now() + Duration::from_secs(10);
        while !server
            .run(&["list-clients", "-F", "#{client_width}"])
            .unwrap()
            .lines()
            .any(|width| width == "80")
        {
            assert!(Instant::now() < deadline, "wide client did not resize");
            std::thread::sleep(Duration::from_millis(5));
        }
        panes.ignore_size().unwrap();
        wait_size("80x25\n80x25");
        assert_eq!(server.run(&["list-clients"]).unwrap().lines().count(), 2);
        // Revealing the same-sized narrow view restores sizing participation.
        panes.set_size(60, 20).unwrap();
        wait_size("60x20\n60x20");
        assert_eq!(server.run(&["list-clients"]).unwrap().lines().count(), 2);
        drop(wide);
        let deadline = Instant::now() + Duration::from_secs(10);
        while server.run(&["list-clients"]).unwrap().lines().count() != 1 {
            assert!(Instant::now() < deadline, "wide client did not detach");
            std::thread::sleep(Duration::from_millis(5));
        }
        // With no other client, ignoring size retains the last declaration.
        panes.ignore_size().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !server
            .run(&["list-clients", "-F", "#{client_flags}"])
            .unwrap()
            .contains("ignore-size")
        {
            assert!(Instant::now() < deadline, "last client still sizes windows");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(sizes().trim(), "60x20\n60x20");
        drop(ready);
        assert!(server.run(&["has-session", "-t", "=sized:"]).is_ok());
    }

    #[test]
    fn saved_attachment_displays_existing_output_accepts_input_and_detaches_cleanly() {
        let server = TmuxServer::start().unwrap();
        let session = "=editor with spaces";
        server
            .run(&[
                "new-session",
                "-d",
                "-s",
                session,
                "-x",
                "100",
                "-y",
                "30",
                "sh",
                "-c",
                "printf 'existing-output\\n'; exec cat",
            ])
            .unwrap();
        let target_name = format!("={session}:");
        server
            .run(&[
                "split-window",
                "-h",
                "-t",
                &target_name,
                "sh",
                "-c",
                "printf 'second-pane\\n'; exec cat",
            ])
            .unwrap();
        let socket = server.socket().unwrap();
        let before = server
            .run(&[
                "list-panes",
                "-t",
                &target_name,
                "-F",
                "#{pane_id} #{pane_width} #{pane_height}",
            ])
            .unwrap();
        let environment = server
            .run(&["show-environment", "-t", &target_name])
            .unwrap();
        let mut target = saved_target("123456abcdef", session, &socket);
        let ready = connect(target.clone()).unwrap();
        let panes = ready.panes.as_ref().unwrap();
        let mut screens = HashMap::new();
        let wait = |screens: &mut HashMap<_, Screen>, expected: &str| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(update) = panes.take_update() {
                    screens.extend(update.screens);
                }
                if screens
                    .values()
                    .any(|screen| text(screen).contains(expected))
                {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "missing {expected}: {:?}",
                    panes.failure()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        wait(&mut screens, "existing-output");
        wait(&mut screens, "second-pane");
        assert_eq!(screens.len(), 2);
        panes.send_input(ready.input, b"typed-marker\r").unwrap();
        wait(&mut screens, "typed-marker");
        assert!(text(&screens[&ready.input]).contains("typed-marker"));
        assert!(
            screens
                .iter()
                .filter(|(id, _)| **id != ready.input)
                .all(|(_, screen)| !text(screen).contains("typed-marker"))
        );
        assert_eq!(
            server
                .run(&[
                    "list-panes",
                    "-t",
                    &target_name,
                    "-F",
                    "#{pane_id} #{pane_width} #{pane_height}"
                ])
                .unwrap(),
            before
        );
        assert_eq!(
            server
                .run(&["show-environment", "-t", &target_name])
                .unwrap(),
            environment
        );
        // A stale queued key for a retired pane must not disable its neighbor.
        let retired = *screens.keys().find(|id| **id != ready.input).unwrap();
        server
            .run(&["kill-pane", "-t", &format!("%{}", retired.0)])
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(update) = panes.take_update()
                && !update.layout.iter().any(|pane| pane.id == retired)
            {
                break;
            }
            assert!(Instant::now() < deadline, "pane removal was not observed");
            std::thread::sleep(Duration::from_millis(5));
        }
        while panes.send_input(retired, b"discarded").is_ok() {
            assert!(Instant::now() < deadline, "retired pane was not rejected");
            std::thread::sleep(Duration::from_millis(5));
        }
        let queue = crate::view::input_queue(Arc::clone(panes), |_| {});
        // Single-line input also works when older tmux omits paste-mode state.
        queue
            .try_send((
                retired,
                agent_interface_term::input::Input::Paste("discarded".into()),
            ))
            .unwrap();
        queue
            .try_send((
                ready.input,
                agent_interface_term::input::Input::Paste("surviving-input".into()),
            ))
            .unwrap();
        wait(&mut screens, "surviving-input");
        drop(queue);
        drop(ready);
        assert!(server.run(&["has-session", "-t", &target_name]).is_ok());
        let deadline = Instant::now() + Duration::from_secs(10);
        while !server.run(&["list-clients"]).unwrap().is_empty() {
            assert!(Instant::now() < deadline, "connection did not detach");
            std::thread::sleep(Duration::from_millis(5));
        }
        // No session-name prefix matching and no implicit server creation.
        target.leaf.attachment.as_mut().unwrap().session = "=editor".into();
        assert!(connect(target.clone()).is_err());
        let missing = server.address().0.join("missing.sock");
        target.leaf.attachment.as_mut().unwrap().source_socket =
            Some(missing.to_str().unwrap().into());
        assert!(connect(target).is_err());
        assert!(!missing.exists());
    }

    #[test]
    fn maintenance_tasks_keeps_hidden_healthy_panes_timer_free_and_arms_only_eligible_reconnects() {
        let idle_restarts = Restarts::default();
        // Healthy hidden local and remote panes schedule zero recurring timers.
        assert_eq!(
            maintenance_tasks(false, false, true, None, false, false, &idle_restarts),
            MaintenanceTasks {
                windows: false,
                reconnect: false,
            }
        );
        assert_eq!(
            maintenance_tasks(false, true, true, None, false, false, &idle_restarts),
            MaintenanceTasks {
                windows: false,
                reconnect: false,
            }
        );
        // Healthy shown local pane runs only window-list maintenance; shown remote needs neither.
        assert_eq!(
            maintenance_tasks(true, false, true, None, false, false, &idle_restarts),
            MaintenanceTasks {
                windows: true,
                reconnect: false,
            }
        );
        assert_eq!(
            maintenance_tasks(true, true, true, None, false, false, &idle_restarts),
            MaintenanceTasks {
                windows: false,
                reconnect: false,
            }
        );
        // Rapid hide/show toggles only arm/disarm window-list maintenance on healthy local panes.
        for shown in [false, true, false, true, false] {
            assert_eq!(
                maintenance_tasks(shown, false, true, None, false, false, &idle_restarts),
                MaintenanceTasks {
                    windows: shown,
                    reconnect: false,
                }
            );
        }
        // Disconnected saved local attachment arms reconnect (hidden has no window-list timer).
        assert_eq!(
            maintenance_tasks(
                false,
                false,
                true,
                Some("Session disconnected"),
                false,
                false,
                &idle_restarts,
            ),
            MaintenanceTasks {
                windows: false,
                reconnect: true,
            }
        );
        // Ended run view and ordinary shells never arm recurring reconnect timers.
        assert_eq!(
            maintenance_tasks(
                false,
                false,
                true,
                Some(RUN_VIEW_ENDED),
                false,
                false,
                &idle_restarts,
            ),
            MaintenanceTasks {
                windows: false,
                reconnect: false,
            }
        );
        assert_eq!(
            maintenance_tasks(
                false,
                false,
                false,
                Some("This saved shell is not running."),
                false,
                false,
                &idle_restarts,
            ),
            MaintenanceTasks {
                windows: false,
                reconnect: false,
            }
        );
        // Remote transient disconnect arms reconnect; non-transient refusal does not.
        assert_eq!(
            maintenance_tasks(
                false,
                true,
                true,
                Some(crate::view::remote::CONNECTION_LOST),
                true,
                false,
                &idle_restarts,
            ),
            MaintenanceTasks {
                windows: false,
                reconnect: true,
            }
        );
        assert_eq!(
            maintenance_tasks(
                false,
                true,
                true,
                Some(crate::view::remote::PROCESS_EXITED),
                false,
                true,
                &idle_restarts,
            ),
            MaintenanceTasks {
                windows: false,
                reconnect: false,
            }
        );
        // Once a restart is under way, remote_restarting becomes eligible for reconnect.
        let mut restarting = Restarts::default();
        let agents = super::super::agent_status::LiveAgents::default();
        let body = serde_json::json!({
            "items": [{
                "name": "worker",
                "state": "offline",
                "restart": { "id": 7, "phase": "stopping", "resume": true }
            }]
        });
        let mut snapshot = agent_interface_roster::Snapshot::default();
        snapshot.update(body.to_string().as_bytes());
        snapshot.observed_at = Some(Instant::now());
        agents.update(snapshot);
        let seen = Observation::of(&agents, "worker").unwrap();
        let _ = restarting.list(&seen, true);
        assert!(restarting.under_way());
        assert_eq!(
            maintenance_tasks(
                false,
                true,
                true,
                Some(crate::view::remote::PROCESS_EXITED),
                false,
                true,
                &restarting,
            ),
            MaintenanceTasks {
                windows: false,
                reconnect: true,
            }
        );
    }

    #[test]
    fn retry_due_backoff_sequence_and_shown_vs_hidden_caps() {
        let collect_gaps = |shown: bool, attempts: usize| -> Vec<usize> {
            let mut retry = Retry::default();
            let mut gaps = Vec::new();
            let mut ticks_since = 0usize;
            while gaps.len() < attempts {
                ticks_since += 1;
                if retry.due(shown) {
                    gaps.push(ticks_since);
                    ticks_since = 0;
                }
            }
            gaps
        };
        // Shown caps at 15 ticks (30s): attempts at tick 1, +1, +2, +4, +8, +15, +15.
        assert_eq!(collect_gaps(true, 7), vec![1, 1, 2, 4, 8, 15, 15]);
        // Hidden caps at 60 ticks (120s): attempts at tick 1, +1, +2, +4, +8, +16, +32, +60, +60.
        assert_eq!(collect_gaps(false, 9), vec![1, 1, 2, 4, 8, 16, 32, 60, 60]);
        // Resetting on show/restart fires immediately on the very next tick.
        let mut retry = Retry::default();
        for _ in 0..10 {
            let _ = retry.due(false);
        }
        retry = Retry::default();
        assert!(retry.due(true));
    }
}
