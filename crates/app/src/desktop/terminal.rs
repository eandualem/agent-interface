//! Connect each saved leaf to its actual existing tmux session.

mod calm;
mod find;
mod moved;
#[cfg(all(test, target_os = "linux"))]
mod old_server_tests;
#[cfg(test)]
mod profile_isolation_tests;
mod retry;
#[cfg(all(test, not(feature = "skip-shell-tests")))]
mod session_end_tests;
mod stopped;
mod waiting;

use crate::desktop::components::Scrolling as _;
pub(super) use moved::Expected;
pub(super) use retry::Observation;
use retry::*;
use stopped::Launch;

use super::{
    components as ui, design,
    notes::NoteDrag,
    views::{NOT_SENT, apart, selection, slow_start},
};
use crate::{
    library,
    panes::Panes,
    sessions,
    view::{Appearance, TerminalView},
};
use agent_interface_model::Leaf;
use agent_interface_roster::profiles::terminal::RUN_VIEW_ENDED;
use agent_interface_tmux::connection::SessionWindow;
use futures::channel::mpsc::{self, UnboundedReceiver};
use gpui::{Context, Entity, Render, Task, Window, div, prelude::*};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::Instant,
};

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

    fn profile_matches(&self, space: &agent_interface_model::Workspace) -> bool {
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

    /// Run output stays read-only on either transport. An identically named
    /// session on an unrelated tmux server is a regular terminal.
    pub fn is_run_view(&self) -> bool {
        self.connection.as_ref().is_some_and(|connection| {
            self.leaf.attachment.as_ref().is_some_and(|attachment| {
                agent_interface_roster::profiles::runs::is_view(&attachment.session)
                    && match attachment.remote_profile.as_deref() {
                        Some(profile) => {
                            profile == connection.identity().profile_id
                                && attachment.source_socket.is_none()
                        }
                        None => attachment.source_socket.as_deref().is_none_or(|path| {
                            std::path::Path::new(path) == connection.tmux_socket()
                        }),
                    }
            })
        })
    }

    /// Remove this pane from whichever workspace of its profile holds it,
    /// keeping the workspace and tab in view; a pinned tab's last pane is
    /// emptied instead.
    pub fn close_from(&self, layout: &mut agent_interface_model::Layout) -> bool {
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
    pub fn detach_from(&self, layout: &mut agent_interface_model::Layout) -> bool {
        layout
            .workspace()
            .is_some_and(|space| self.profile_matches(space))
            && layout
                .tab()
                .is_some_and(|tab| tab.tree.any_leaf(&mut |leaf| self.matches_leaf(leaf)))
            && layout.choose_pane(&self.leaf.id)
            && layout.detach_pane()
    }

    /// Whether `self` matches a pre-indexed `(workspace, leaf)` pair.
    pub fn matches_entry(&self, workspace: &agent_interface_model::Workspace, leaf: &Leaf) -> bool {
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
    started_in: Option<String>,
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
        _ => error
            .home_refusal()
            .unwrap_or("The workspace profile connection is unavailable."),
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
const SIGN_IN_ENDED: &str = "This sign-in has ended.";

/// Why a pane did not attach.
#[derive(Debug)]
struct AttachError {
    message: String,
    /// Whether tmux said that the session is gone. Any other failure may pass.
    gone: bool,
    /// Whether no tmux here can open the server that the session runs on.
    mismatched: bool,
}

impl From<std::io::Error> for AttachError {
    fn from(error: std::io::Error) -> Self {
        Self {
            gone: agent_interface_tmux::discovery::session_gone(&error),
            mismatched: agent_interface_tmux::server::mismatched(&error),
            message: error.to_string(),
        }
    }
}

impl From<String> for AttachError {
    fn from(message: String) -> Self {
        Self {
            message,
            gone: false,
            mismatched: false,
        }
    }
}

impl From<&str> for AttachError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

fn connect(target: Target) -> Result<Ready, AttachError> {
    connect_selected(target, None, false)
}

fn connect_selected(
    target: Target,
    selected: Option<SessionWindow>,
    reopened: bool,
) -> Result<Ready, AttachError> {
    if target.remote().is_some() {
        return Err("Remote terminal requires a profile stream".into());
    }
    let bound = target.connection.clone();
    let own_profile_shell = bound.is_some() && target.leaf.attachment.is_none();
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
                AttachError::from(e)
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
    }?;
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
    // Attached, the profile's own shell has changed into the folder the
    // provider started it in. With more windows, the session's active pane
    // need not be the one shown.
    let started_in = (own_profile_shell && connection.windows.len() == 1)
        .then(|| agent_interface_tmux::discovery::read_session_directory(&socket, &session).ok())
        .flatten();
    let ready = Ready {
        default_size: connection.default_size,
        started_in,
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
    /// Whether a person's Open again resolves the profile anew, which closes
    /// every pane bound to it.
    refresh_on_reopen: bool,
    /// Whether a remote pane's error is transient, so the automatic retry
    /// may open it again.
    remote_retry: bool,
    /// Whether a remote pane's error is what its agent's restart causes, so
    /// the automatic retry may open it again while the restart is under way.
    remote_restarting: bool,
    /// The remote opens in a row that the service failed at.
    failures: Failures,
    /// Its agent was started here, or the roster lists it running, and the pane has
    /// not failed to open since: keep opening a remote one until its session is there.
    awaited: bool,
    /// Whether the session it last showed is known to be over, not only out of
    /// reach. The next one is then another program, which must not get what is
    /// typed over the last one's screen.
    session_over: bool,
    /// Whether the roster lists its agent running where this pane reaches it,
    /// in a read since `gone`.
    running: bool,
    /// When its remote session ended or an open found none: what the roster
    /// said before says nothing of the next one.
    gone: Option<Instant>,
    /// The registration of the agent it was last attached to, once the roster
    /// has given one, or of the one it is to open first.
    registration: Option<String>,
    /// The machine that the session on the screen runs on, or ran.
    machine: Option<String>,
    /// When a session opened over the last one's screen, until a roster read since
    /// then has said on which machine it runs.
    opened: Option<Instant>,
    /// The agent that Core last refused, until a roster newer than that says who
    /// has the name.
    refused: Option<moved::Refused>,
    /// Whether its last open came to nothing because the name was not its agent's:
    /// it opens again once a roster lists the agent under it.
    awaits_name: bool,
    /// Whether its session is one that a person opened by the name alone.
    unnamed: moved::Unnamed,
    /// Whether the roster last listed another agent under its agent's name,
    /// which changes what the pane says and holds while no read succeeds.
    renamed: bool,
    /// What the roster last left open about its agent, which the pane draws.
    doubt: calm::Doubt,
    /// Whether the last roster that could be read listed nobody under its
    /// agent's name.
    unlisted: bool,
    access: Option<agent_interface_roster::profiles::terminal::Access>,
    view: Option<Entity<TerminalView>>,
    /// What looks for text in its output, while it is open.
    find: Option<find::Bar>,
    error: Option<String>,
    /// Whether tmux said at its last open that there is no such session.
    missing: bool,
    /// Whether no tmux here can open the server its session runs on.
    mismatched: bool,
    /// What Core says of the tmux on this computer, where it lists the pane's
    /// agent: then the pane says that, and gives no second reason.
    tmux_said: Option<gpui::SharedString>,
    connecting: bool,
    windows: Vec<SessionWindow>,
    selected_window: Option<SessionWindow>,
    /// Where a profile's own shell was when it attached: the pane shows it
    /// while its saved folder is still the "/" the provider chose from.
    pub started_in: Option<String>,
    socket: Option<PathBuf>,
    task: Option<Task<()>>,
    closed: Option<gpui::Subscription>,
    /// Starts this ordinary terminal's shell when it is no longer running.
    environment: Option<agent_interface_tmux::shells::Environment>,
    restoring: bool,
    /// The name of the stopped agent this attachment shows. A bound pane
    /// starts it through its connection.
    agent: Option<String>,
    /// While Core does not know yet if its agent, one of this machine, runs:
    /// whether the agent's menu offers to start it.
    unheard: Option<bool>,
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
    /// Whether the pane has heard of what its last start brought up: the roster listed
    /// the agent running, or its terminal opened. That the roster does not list it
    /// stopped is not enough: it may not know.
    came_up: bool,
    /// Brings Core's answer to that start. Without it the pane has nothing more to do
    /// with the start.
    launch_answer: Option<Task<()>>,
    launch_result: Option<agent_interface_roster::lifecycle::Outcome>,
    launch_result_agent: Option<String>,
    /// The card over a stopped agent's last output.
    card: stopped::Card,
    /// What is selected of the pane's own words: why its session is not
    /// shown, under the last output or on the card.
    said: RefCell<selection::Selection>,
    /// The mark over the last screen of a session that is being opened again.
    mark: calm::Mark,
    /// Whether what the browser sets as it draws changed since this terminal
    /// was drawn: GPUI does not redraw a cached view notified during a draw.
    stale: Cell<bool>,
    /// Whether the browser shows this terminal. A hidden one keeps its
    /// connection but does not follow its session's window list.
    shown: bool,
    /// Whether the host window is hidden, minimized, or occluded. Pauses
    /// screen copies, UI wakes, and window-list polling without releasing
    /// tmux size contribution (avoiding `ignore-size` reflows on Cmd-Tab).
    window_hidden: bool,
    /// Last `(view_id, design_tokens_ptr, font_size_bits)` applied to `view`.
    applied_appearance: Option<(gpui::EntityId, usize, u32)>,
    /// Last `(view_id, quiet_end, card)` applied to `view`.
    applied_quiet_end: Option<(gpui::EntityId, bool, bool)>,
    /// Refresh ticks between attempts to reach a lost attachment, and those
    /// left before the next one.
    retry: Retry,
    /// Whether panes are moving: a view connected meanwhile is held too.
    hold_size: bool,
    /// How large the place of its session was when the pane last painted it and
    /// said no error.
    body: Rc<Cell<Option<gpui::Size<gpui::Pixels>>>>,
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
        && !matches!(error, Some(RUN_VIEW_ENDED | SIGN_IN_ENDED))
        && has_attachment
        && (!remote || reopens_remote(remote_retry, remote_restarting, restarts));
    MaintenanceTasks { windows, reconnect }
}

pub(super) struct Detach;
/// The stopped card was clicked. It covers the pane from the pointer, so the
/// pane does not see the click itself.
pub(super) struct CardPressed;

/// The pane's own words were pressed, as on the card or in an error.
pub(super) struct WordsPressed;
/// The pane was asked to start its agent or to open again: its terminal
/// takes the keys once it connects.
pub(super) struct Starting;
pub(super) struct RefreshProfile;
/// The sign-in session this pane showed is over.
pub(super) struct SignInEnded;
pub(super) struct OpenTerminal;
/// The terminal's session is attached, and again once its first screen has
/// arrived: until then it may not take the keyboard.
pub(super) struct Connected;

impl gpui::EventEmitter<RefreshProfile> for LiveTerminal {}
impl gpui::EventEmitter<Detach> for LiveTerminal {}
impl gpui::EventEmitter<CardPressed> for LiveTerminal {}
impl gpui::EventEmitter<WordsPressed> for LiveTerminal {}
impl gpui::EventEmitter<Starting> for LiveTerminal {}
impl gpui::EventEmitter<SignInEnded> for LiveTerminal {}
impl gpui::EventEmitter<OpenTerminal> for LiveTerminal {}
impl gpui::EventEmitter<Connected> for LiveTerminal {}
impl gpui::EventEmitter<crate::view::Focus> for LiveTerminal {}

impl LiveTerminal {
    // The view's file route reads this terminal, so don't hold a mutable
    // terminal borrow while asking the view to place the note.
    pub(super) fn drop_note(
        owner: &Entity<Self>,
        drag: &NoteDrag,
        window: &mut Window,
        cx: &mut gpui::App,
    ) {
        let terminal = owner.read(cx);
        if terminal.takes_paste()
            && let (Some(view), Some(note)) = (terminal.view.clone(), drag.ready())
        {
            view.update(cx, |view, cx| {
                view.place_at_pointer(note.message(), note.has_images(), window, cx)
            });
        }
    }

    /// Tell the window whether the note dragged over it is pasted if it is
    /// let go there. It asks the view's file route too, as [`Self::drop_note`].
    fn note_over(owner: &Entity<Self>, event: &gpui::DragMoveEvent<NoteDrag>, cx: &mut gpui::App) {
        let (drag, at) = (event.drag(cx).clone(), event.event.position);
        let terminal = owner.read(cx);
        let over = terminal.takes_paste()
            && event.bounds.contains(&at)
            && terminal
                .view
                .as_ref()
                .is_some_and(|view| view.read(cx).takes_note(at, drag.has_images(), cx));
        drag.over_input(owner.entity_id(), over, at, cx);
    }

    /// Whether a note let go on it is pasted: it is connected and typed
    /// into, not a run's view nor a terminal shared to watch only.
    fn takes_paste(&self) -> bool {
        self.view.is_some()
            && !self.connecting
            && self.error.is_none()
            && !self.target.is_run_view()
            && !matches!(
                self.access,
                Some(agent_interface_roster::profiles::terminal::Access::Watch)
            )
    }
}

impl LiveTerminal {
    /// Follow the saved directory, so an automatic shell restart uses it.
    pub fn set_cwd(&mut self, leaf: &Leaf) {
        if self.target.matches_leaf(leaf) {
            // A save read where the shell is: that outlasts where it started.
            if self.target.leaf.cwd != leaf.cwd {
                self.started_in = None;
            }
            self.target.leaf.cwd = leaf.cwd.clone();
        }
    }

    /// Whether this pane shows a registered agent that is stopped.
    pub fn shows_stopped_agent(&self) -> bool {
        self.agent.is_some()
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
            self.stale.set(true);
        }
        if self.agent != agent {
            // Another stopped state is not the one this pane started from.
            if agent.is_some() {
                self.awaited = false;
            }
            use agent_interface_roster::lifecycle::Outcome;
            // Nobody knows what became of a start until the roster lists the agent
            // running. That it is not listed stopped can be for want of a roster.
            let unknown = !self.came_up && self.launch_result == Some(Outcome::Unknown);
            let keep_refusal = (self.launch_refused() || unknown)
                && self
                    .launch_result_agent
                    .as_deref()
                    .is_some_and(|for_agent| match agent.as_deref() {
                        Some(name) => name == for_agent,
                        None => self
                            .target
                            .leaf
                            .attachment
                            .as_ref()
                            .is_some_and(|a| a.session == for_agent),
                    });
            self.agent = agent;
            // What works is news until its pane is open.
            let opens = self.agent.is_none() && self.launch_worked() && self.opening();
            if !keep_refusal && !opens {
                self.launch_result = None;
                self.launch_result_agent = None;
            }
            self.retry = Retry::default();
            self.sync_reconnect_task(cx);
            self.redraw(cx);
        }
    }

    /// Some while this pane is that of an agent of this machine of which Core does
    /// not know yet if it runs ([`super::agent_status::LiveAgents::unheard`]), with
    /// whether its menu offers to start it.
    pub fn set_unheard(&mut self, unheard: Option<bool>, cx: &mut Context<Self>) {
        if self.unheard != unheard {
            if self.unheard.is_some() != unheard.is_some() {
                // It may have its session by now: the wait since its last try was
                // for what was known then.
                self.retry = Retry::default();
            }
            self.unheard = unheard;
            self.sync_reconnect_task(cx);
            self.redraw(cx);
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
        let status = agents.get(&name);
        self.set_stopped_detail(status.since, status.runtime.clone(), cx);
        self.roster = Some(agents.clone());
        let said = agents.tmux_mismatch();
        if self.tmux_said != said {
            self.tmux_said = said;
            self.redraw(cx);
        }
        self.follow_machine(&name, cx);
        // One that failed or is old says nothing new.
        let unlisted =
            agents.absent(&name) || (self.unlisted && agents.registered(&name) != Some(true));
        if self.unlisted != unlisted {
            self.unlisted = unlisted;
            // What the pane says of its agent's name depends on it.
            self.redraw(cx);
        }
        self.hear_who_has_the_name(&agents, &name, cx);
        self.note_session(&agents, &name, cx);
        // No roster lists a run view. Its end, or its next open, says it is over.
        let lost = !self.attached(cx) && !self.target.is_run_view();
        let renamed = self.another_agent().is_some();
        if self.another_is_listed() {
            // Whatever state it is in: the pane says so, and its buttons are for that one.
            self.let_go_of_the_start();
        }
        // The list says so whatever state it gives the agent.
        self.session_over |= lost && (renamed || self.runs_elsewhere());
        let doubt = self.doubt(cx);
        if self.doubt != doubt || self.renamed != renamed {
            (self.doubt, self.renamed) = (doubt, renamed);
            // Another agent of its name ends the tries to open it again.
            self.sync_reconnect_task(cx);
            self.redraw(cx);
        }
        self.take_the_name_back(&agents, &name, cx);
        let Some(seen) = seen else {
            return;
        };
        let before = self.restarts.clone();
        // Only a session this pane attached can have ended; an attach that
        // never reached one says nothing.
        let step = self.restarts.list(&seen, self.client_gone(cx));
        self.restart_step(step, cx);
        self.follow_agent(&agents, &name, &seen, cx);
        self.sync_reconnect_task(cx);
        self.session_over |= lost && (self.restarts.under_way() || !seen.running_since(None));
        if self.restarts != before {
            self.redraw(cx);
        }
    }

    /// Draw what the browser told it: now, or once its hidden window shows.
    fn redraw(&self, cx: &mut Context<Self>) {
        self.stale.set(true);
        if !self.window_hidden {
            cx.notify();
        }
    }

    /// Whether to draw it anew rather than from the cache, asked once a frame.
    pub fn take_stale(&self) -> bool {
        self.stale.take()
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
                let from = connection.clone();
                let work = super::profile_reads::owned(cx, &from, move || {
                    latest_restart(connection, &name)
                });
                cx.spawn(async move |this, cx| {
                    let answer = work.await.ok().flatten();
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

    /// Ask Core once to resume or start this pane's agent, and to answer once its CLI
    /// is at its prompt or has exited, since it then says why. The saved attachment
    /// connects as soon as the roster lists the agent running ([`Self::follow_agent`]),
    /// or else with the answer. `shown` is the
    /// registration of the agent that the card was drawn for, if it knew one. An
    /// older Core starts whoever has the name, so the pane goes on with that one.
    fn launch(&mut self, launch: Launch, shown: Option<String>, cx: &mut Context<Self>) {
        let Some(agent) = self.agent.clone().filter(|_| !self.launching) else {
            return;
        };
        let Some(connection) = self.target.connection.clone() else {
            return;
        };
        cx.emit(Starting);
        // An open under way is not of what this starts, nor is a remote one's next try.
        // Each open from here on is. A pane that was trying opens once the agent runs,
        // also where this start fails and another one brings it up.
        self.task = None;
        self.connecting = false;
        self.remote_restarting |= std::mem::take(&mut self.remote_retry);
        self.launching = true;
        self.came_up = false;
        // The roster has listed the agent stopped since its last session ended. That it
        // runs is new from here on, also in a state that Core pushes between two reads.
        self.running = false;
        self.gone = None;
        self.launch_result = None;
        self.launch_result_agent = None;
        self.restarts.launched();
        let chosen = if connection.start_registration_listed() {
            // Core checks it again, at the start and at each open. So the pane goes on
            // with this one, also where an open of it was refused just now.
            self.refused = None;
            shown.clone()
        } else {
            self.listed_registration()
        };
        self.choose(chosen, cx);
        let name = agent.clone();
        let (resume, runtime) = match &launch {
            Launch::Resume => (true, None),
            Launch::Fresh { runtime, .. } => (false, runtime.clone()),
        };
        self.card.ask(launch);
        self.sync_reconnect_task(cx);
        let work = apart("agent-lifecycle", move || {
            let since = Instant::now();
            let outcome = match runtime {
                Some(runtime) => connection.start_agent_in(&name, shown.as_deref(), &runtime),
                None => connection.start_agent(&name, shown.as_deref(), resume, true),
            };
            slow_start::record("terminal", since, &outcome);
            outcome
        });
        self.launch_answer = Some(cx.spawn(async move |this, cx| {
            use agent_interface_roster::lifecycle::Outcome;
            let result = match work {
                Some(reply) => reply.await.unwrap_or(Outcome::Unknown),
                None => Outcome::Refused(NOT_SENT.into()),
            };
            let _ = this.update(cx, |terminal, cx| {
                terminal.take_launch_answer(agent, result, cx);
            });
        }));
        cx.notify();
    }

    /// Take Core's answer to the start of `agent` that was asked for here.
    fn take_launch_answer(
        &mut self,
        agent: String,
        result: agent_interface_roster::lifecycle::Outcome,
        cx: &mut Context<Self>,
    ) {
        use agent_interface_roster::lifecycle::Outcome;
        self.launching = false;
        let refused = matches!(
            result,
            Outcome::Refused(_) | Outcome::RegistrationChanged(_)
        );
        // The roster can be ahead of what the pane was told.
        if self.another_is_listed() {
            self.let_go_of_the_start();
            cx.notify();
            return;
        }
        // That the start worked is news only to a pane that has not heard of the agent
        // yet. One that has is open, opens, or says why not, and its CLI may have
        // exited since.
        let news = refused || !self.came_up;
        let up = self.running || self.agent.is_none();
        if !news && up && self.opening() {
            // The card stays until then.
            self.launch_result = Some(Outcome::AlreadyRunning);
            self.launch_result_agent = Some(agent);
        } else if news && (self.agent.is_none() || self.agent.as_ref() == Some(&agent)) {
            self.awaited = matches!(result, Outcome::Accepted(_) | Outcome::AlreadyRunning);
            if self.awaited {
                // Open it as soon as it is up, not after an earlier backoff.
                self.retry = Retry::default();
            }
            self.card.answered_on = self.hosting(&agent);
            self.launch_result = Some(result);
            self.launch_result_agent = Some(agent);
            self.forget_ended_launch();
            // The name can be nobody's by now.
            if !refused && !self.blocks_an_open() {
                self.start(cx);
            }
            self.sync_reconnect_task(cx);
        }
        cx.notify();
    }

    /// The pane has nothing more to do with the last start asked for here, as its agent
    /// is another one by now. What Core says of the start is none of that one's.
    fn let_go_of_the_start(&mut self) {
        self.launching = false;
        self.launch_answer = None;
        self.launch_result = None;
        self.launch_result_agent = None;
    }

    /// Whether Core refused the last start asked for here, or said that it failed.
    fn launch_refused(&self) -> bool {
        use agent_interface_roster::lifecycle::Outcome;
        matches!(
            self.launch_result,
            Some(Outcome::Refused(_) | Outcome::RegistrationChanged(_))
        )
    }

    /// Whether Core said that the last start asked for here worked.
    fn launch_worked(&self) -> bool {
        use agent_interface_roster::lifecycle::Outcome;
        matches!(
            self.launch_result,
            Some(Outcome::Accepted(_) | Outcome::AlreadyRunning)
        )
    }

    /// Whether the pane is being opened for an agent that is up, or a remote one is
    /// tried again by itself. One that the service failed at several times says why
    /// instead. So does one that was refused, which a later roster makes awaited again
    /// without another try, one whose name is another agent's by now, and one of this
    /// machine after its first failure.
    fn opening(&self) -> bool {
        self.awaited && (self.connecting || self.remote_retry) && !self.failures.said()
    }

    /// An open succeeded, so what its agent's last start came to is over. `answered`
    /// is whether the open began after the answer: a refusal that came during the
    /// open is of the CLI whose session this is, which has exited since.
    fn launch_opened(&mut self, answered: bool) {
        self.came_up |= self.launching;
        if answered || !self.launch_refused() {
            self.launch_result = None;
            self.launch_result_agent = None;
        }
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

    /// See [`TerminalView::follow_address`].
    pub fn follow_address(&self, window: &gpui::Window, cx: &mut gpui::App) {
        if let Some(view) = self.view.as_ref().filter(|_| self.shown) {
            view.update(cx, |view, cx| view.follow_address(window, cx));
        }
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

    /// Whether this terminal is both in the active layout and in a visible window.
    fn is_actively_shown(&self) -> bool {
        self.shown && !self.window_hidden
    }

    /// Pause or resume this terminal when the host window is hidden, minimized,
    /// or occluded, without releasing tmux size contribution (`ignore-size`).
    pub fn set_window_hidden(&mut self, hidden: bool, cx: &mut Context<Self>) {
        if self.window_hidden == hidden {
            return;
        }
        self.window_hidden = hidden;
        if hidden {
            self.windows_task = None;
            if self.shown
                && let Some(view) = &self.view
            {
                view.update(cx, |view, _| view.pause_for_window_hide());
            }
        } else if self.shown {
            self.retry = Retry::default();
            if let Some(view) = &self.view {
                view.update(cx, |view, cx| view.show(cx));
            }
            self.sync_maintenance(cx);
        }
    }

    /// Whether the host window is currently marked hidden for this terminal.
    pub fn is_window_hidden(&self) -> bool {
        self.window_hidden
    }

    /// The browser shows this terminal again: follow the window list, and
    /// try a lost attachment at the next refresh.
    pub fn show(&mut self, cx: &mut Context<Self>) {
        self.shown = true;
        self.retry = Retry::default();
        if !self.window_hidden {
            if let Some(view) = &self.view {
                view.update(cx, |view, cx| view.show(cx));
            }
            self.sync_maintenance(cx);
        }
    }

    /// The view of its session, unless another window of that one is being opened.
    fn drawn_view(&self, cx: &gpui::App) -> Option<&Entity<TerminalView>> {
        let drawn = !self.connecting || self.error.is_some() || !self.attached(cx);
        self.view.as_ref().filter(|_| drawn)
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

    /// Give the terminal the keys; false while it is still connecting or
    /// has no screen yet.
    pub fn focus_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        !self.connecting
            && self
                .view
                .as_ref()
                .is_some_and(|view| view.update(cx, |view, cx| view.focus_terminal(window, cx)))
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

    #[cfg(test)]
    pub(super) fn terminal_view(&self) -> Option<Entity<TerminalView>> {
        self.view.clone()
    }

    /// Whether an open of its session is under way.
    #[cfg(test)]
    pub(super) fn is_connecting(&self) -> bool {
        self.connecting
    }

    /// Its error, in Core's words where Core says of the same tmux why.
    fn says(&self) -> Option<&str> {
        let core = self.tmux_said.as_deref().filter(|_| self.mismatched);
        self.error.as_deref().map(|error| core.unwrap_or(error))
    }

    /// Why its session is not shown, if it says so.
    #[cfg(test)]
    pub(super) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    #[cfg(test)]
    pub(super) fn access(&self) -> Option<agent_interface_roster::profiles::terminal::Access> {
        self.access
    }

    #[cfg(test)]
    pub(super) fn tmux_socket(&self) -> Option<&std::path::Path> {
        self.socket.as_deref()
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
            failures: Failures::default(),
            awaited: false,
            session_over: false,
            running: false,
            gone: None,
            registration: None,
            machine: None,
            opened: None,
            refused: None,
            awaits_name: false,
            unnamed: moved::Unnamed::None,
            renamed: false,
            doubt: calm::Doubt::default(),
            unlisted: false,
            view: None,
            find: None,
            access: None,
            error: None,
            missing: false,
            mismatched: false,
            tmux_said: None,
            connecting: false,
            windows: Vec::new(),
            selected_window: selected.clone(),
            started_in: None,
            socket: None,
            task: None,
            closed: None,
            environment,
            restoring: false,
            agent: None,
            unheard: None,
            restarts: Restarts::default(),
            error_is_end: false,
            roster: None,
            switching: false,
            protect_size: false,
            default_size: None,
            launching: false,
            came_up: false,
            launch_answer: None,
            launch_result: None,
            launch_result_agent: None,
            card: Default::default(),
            said: Default::default(),
            mark: Default::default(),
            stale: Cell::new(false),
            shown: true,
            window_hidden: false,
            applied_appearance: None,
            applied_quiet_end: None,
            retry: Retry::default(),
            hold_size: false,
            body: Default::default(),
            windows_stale: false,
            windows_task: None,
            reconnect_task: None,
        };
        terminal.sync_windows_task(cx);
        if terminal.target.remote().is_some() {
            terminal.start_remote_once_drawn(cx);
        } else {
            terminal.start_window(selected, None, false, cx);
        }
        terminal
    }

    fn maintenance(&self) -> MaintenanceTasks {
        let mut tasks = maintenance_tasks(
            self.is_actively_shown(),
            self.target.remote().is_some(),
            self.target.leaf.attachment.is_some(),
            self.error.as_deref(),
            self.remote_retry,
            self.remote_restarting,
            &self.restarts,
        );
        tasks.reconnect &= !self.blocks_an_open();
        tasks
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
                    if !terminal.connecting && terminal.retry.due(terminal.is_actively_shown()) {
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

    /// Open a lost remote session again without waiting for the next tick, and
    /// a shell of this machine, such as after its server stopped, this one time
    /// by itself. Only once the lost view says what became of its input, which
    /// the next view goes on saying.
    fn reopen_lost(&mut self, cx: &mut Context<Self>) {
        if !self.error_is_end || self.connecting {
            return;
        }
        let shell = self.target.remote().is_none() && self.target.leaf.attachment.is_none();
        if shell
            || (self.remote_retry
                && self.maintenance().reconnect
                && self.retry.due(self.is_actively_shown()))
        {
            self.start(cx);
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if !self.connecting {
            self.start_window(self.selected_window.clone(), None, true, cx);
        }
    }

    /// A run view or a sign-in that lost its client may be over, or may only
    /// have been detached: ask tmux which. Unless it says that the session is
    /// gone, the reconnect task attaches again.
    fn check_end(&mut self, cx: &mut Context<Self>) {
        // A connection under way finds out by itself.
        if self.connecting {
            return;
        }
        let (Some(socket), Some(attachment)) = (&self.socket, &self.target.leaf.attachment) else {
            return;
        };
        let (socket, session) = (socket.clone(), attachment.session.clone());
        let gone = cx.background_executor().spawn(async move {
            agent_interface_tmux::discovery::read_attachment_policy(&socket, &session)
                .is_err_and(|error| agent_interface_tmux::discovery::session_gone(&error))
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            if gone.await {
                let _ = this.update(cx, |terminal, cx| terminal.session_gone(cx));
            }
        }));
    }

    /// tmux said that this pane's session is gone. A run view or a sign-in
    /// does not come back; any other session may.
    fn session_gone(&mut self, cx: &mut Context<Self>) {
        if self.target.is_run_view() {
            self.error = Some(RUN_VIEW_ENDED.into());
        } else if self.target.is_sign_in() {
            self.error = Some(SIGN_IN_ENDED.into());
            cx.emit(SignInEnded);
        }
        self.sync_reconnect_task(cx);
        cx.notify();
    }

    /// Open the pane again, or refresh its profile first when the profile's
    /// service refused a remote open's check of it.
    fn reopen_remote(&mut self, cx: &mut Context<Self>) {
        use agent_interface_roster::lifecycle::Outcome;
        cx.emit(Starting);
        let own = self.registration.clone();
        self.choose_listed(cx);
        if own.is_some() && self.registration != own {
            // The person takes whoever has the name. An open under way is of the agent
            // before, and so is what the last session left.
            self.let_go_of_the_start();
            self.task = None;
            self.connecting = false;
            self.session_over = true;
        }
        self.awaited |= self.launching || self.launch_worked();
        // An earlier refusal is not this open's answer.
        if matches!(
            self.launch_result,
            Some(Outcome::Refused(_) | Outcome::RegistrationChanged(_) | Outcome::Unknown)
        ) {
            self.launch_result = None;
            self.launch_result_agent = None;
        }
        if self.refresh_on_reopen {
            cx.emit(RefreshProfile)
        } else {
            // Its next tries come as quickly as after a loss.
            self.failures = Failures::default();
            self.retry = Retry::default();
            self.start(cx);
            self.redraw(cx);
        }
    }

    /// Subscribe to a newly opened terminal view, bind file drop routing, and
    /// install it as the active view.
    fn attach_view(&mut self, view: Entity<TerminalView>, cx: &mut Context<Self>) {
        cx.subscribe(&view, |_, _, _: &crate::view::Focus, cx| {
            cx.emit(crate::view::Focus);
        })
        .detach();
        cx.subscribe(&view, |terminal, _, _: &crate::view::FirstScreen, cx| {
            cx.emit(Connected);
            terminal.forget_found();
            // The last session's screen, and what is said of it, are gone.
            cx.notify();
        })
        .detach();
        cx.subscribe(&view, |terminal, view, _: &crate::view::Settled, cx| {
            if terminal.view.as_ref() == Some(&view) {
                terminal.reopen_lost(cx);
            }
        })
        .detach();
        self.bind_files(&view, cx);
        if let Some(lost) = &self.view {
            view.update(cx, |view, cx| view.replace(lost.read(cx)));
        }
        // Another window of a session still shown is no new session.
        if !self.attached(cx) {
            // With the last screen it takes over the machine, which may be
            // another by now. Else the roster names it, once.
            let takes_over = view.read(cx).shows_last_screen();
            self.opened = takes_over.then(Instant::now);
            if !takes_over {
                self.machine = None;
            }
        }
        self.view = Some(view);
        self.sync_reconnect_task(cx);
        cx.emit(Connected);
    }

    /// Resolve against the current roster on the gesture and on completion.
    /// A reconnect creates a new view, even when the agent name stays the same.
    fn bind_files(&self, view: &Entity<TerminalView>, cx: &mut Context<Self>) {
        use crate::view::files::Route;
        use agent_interface_roster::profiles::access::Mode;
        let (Some(connection), Some(attachment)) =
            (&self.target.connection, &self.target.leaf.attachment)
        else {
            return;
        };
        if self.target.is_sign_in() || self.target.is_run_view() {
            return;
        }
        let owner = cx.weak_entity();
        let view_id = view.entity_id();
        let connection = Arc::new(connection.clone());
        let name = attachment.session.clone();
        let remote = attachment.remote_profile.is_some();
        view.update(cx, |view, _| {
            view.route_files(move |cx| {
                let Some(owner) = owner.upgrade() else {
                    return Route::Unavailable;
                };
                let terminal = owner.read(cx);
                if terminal
                    .view
                    .as_ref()
                    .is_none_or(|v| v.entity_id() != view_id)
                {
                    return Route::Unavailable;
                }
                let Some(roster) = &terminal.roster else {
                    return Route::Unavailable;
                };
                // A copy goes by the name, which is another agent's now, or
                // to the machine that this one runs on since.
                if terminal.another_agent().is_some() || terminal.runs_elsewhere() {
                    return Route::Unavailable;
                }
                if !remote && roster.absent(&name) {
                    return Route::Local;
                }
                if !roster.freshly_registered(&name) {
                    return Route::Unavailable;
                }
                let machine = roster.machine(&name);
                // What its running session can read decides, not the mode it
                // starts in next; one not known for sure counts as sandboxed.
                let mode = roster.get(&name).confinement.for_files();
                let elsewhere = machine
                    .as_ref()
                    .is_some_and(|m| m.is_remote(connection.identity()));
                if !remote && !elsewhere && mode != Some(Mode::Sandboxed) {
                    return if machine.is_some() && mode == Some(Mode::Unsandboxed) {
                        Route::Local
                    } else {
                        Route::Unavailable
                    };
                }
                let Some(registration) = roster.registration_id(&name).filter(|id| !id.is_empty())
                else {
                    return Route::Unavailable;
                };
                Route::Upload {
                    connection: connection.clone(),
                    agent: name.clone(),
                    registration,
                    mode,
                    machine: machine.map(|m| m.id),
                }
            })
        });
    }

    /// Open a new pane's first session at the end of this turn. The browser
    /// makes the pane as it draws, so the frame is painted by then, and the open
    /// can ask for the pane's size.
    fn start_remote_once_drawn(&mut self, cx: &mut Context<Self>) {
        if self.waits_for_a_person(cx) {
            return;
        }
        self.connecting = true;
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = this.update(cx, |terminal, cx| {
                // Unless its agent was found elsewhere meanwhile, which has
                // begun an open of its own or called this one off, or the
                // pane is left to a person.
                if terminal.connecting && terminal.task.is_none() {
                    // From here `start_remote` says whether one is under way.
                    terminal.connecting = false;
                    terminal.start_remote(false, cx);
                }
            });
        });
    }

    /// The size its pane has for a session, in cells, once it has been painted.
    /// A pane in motion only passes through the sizes it is painted at.
    fn own_size(&self, cx: &gpui::App) -> Option<(u16, u16)> {
        let body = self.body.get().filter(|_| !self.hold_size)?;
        let cells = crate::view::embedded_cells(body, cx.text_system(), &appearance());
        Some(cells)
    }

    fn start_remote(&mut self, reconnect: bool, cx: &mut Context<Self>) {
        use crate::view::remote::{PANE, Remote, layout};
        if self.waits_for_a_person(cx) {
            return;
        }
        self.closed = None;
        // A reconnect keeps the last screen and reason until the new stream
        // opens, instead of flashing an empty Connecting panel each attempt.
        if !reconnect {
            self.view = None;
            self.access = None;
            self.error = None;
        }
        // Whichever session opens next is shown in the same pane.
        let size = match &self.view {
            Some(view) => Some(view.read(cx).session_size()),
            None => self.own_size(cx),
        };
        self.connecting = true;
        let answered = self.launch_result.is_some();
        self.restarts.attempting(false);
        let target = self.target.clone();
        let registration = self.registration.clone();
        let expected = registration.clone();
        self.refresh_on_reopen = false;
        self.awaits_name = false;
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
            let (stream, writer, close) = connection.open_terminal(agent, expected.as_deref(), size)?;
            let (wake, updates) = mpsc::unbounded();
            let (size, access, at_home) = (stream.size, stream.access, stream.at_home);
            let checked = stream.checked;
            let (carry, older) = std::sync::mpsc::channel();
            let remote = Remote::start(stream, writer, close, older, move || {
                let _ = wake.unbounded_send(());
            })?;
            Ok::<_, std::io::Error>((remote, carry, size, access, at_home, updates, checked))
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |terminal, cx| {
                terminal.connecting = false;
                match result {
                    // What Core has just checked is newer than any roster.
                    Ok((.., checked)) if !checked && terminal.may_be_another() => {
                        terminal.refuse_another(cx);
                    }
                    Ok((remote, carry, size, access, at_home, updates, _)) => {
                        // The roster may have listed a move while the session
                        // before was still there.
                        let over = std::mem::take(&mut terminal.session_over)
                            || terminal.runs_elsewhere();
                        // Before anything else here: the new terminal does no
                        // work until it hears which lines stand above its
                        // screen, or that none do.
                        let lost = terminal.view.as_ref().filter(|_| !over);
                        let _ = carry.send(lost.and_then(|lost| lost.read(cx).take_history()));
                        terminal.error = None;
                        terminal.error_is_end = false;
                        terminal.remote_retry = false;
                        terminal.remote_restarting = false;
                        terminal.failures = Failures::default();
                        terminal.restarts.connected(false);
                        terminal.awaited = false;
                        terminal.launch_opened(answered);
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
                        } else if terminal.window_hidden {
                            view.update(cx, |view, _| view.pause_for_window_hide());
                        }
                        // Its own comes once the whole of it has been sent.
                        if !over && let Some(lost) = &terminal.view {
                            view.update(cx, |view, cx| view.keep_last_screen(lost.read(cx)));
                        }
                        // Keep the backoff across a stream that opens and drops
                        // at once; reset it after one that stayed up.
                        let opened = std::time::Instant::now();
                        terminal.closed = Some(cx.subscribe(
                            &view,
                            move |terminal, _, event: &crate::view::Disconnected, cx| {
                                let mut error = event
                                    .0
                                    .clone()
                                    .unwrap_or_else(|| crate::view::remote::CONNECTION_LOST.into());
                                if terminal.target.is_run_view()
                                    && error == crate::view::remote::PROCESS_EXITED
                                {
                                    error = RUN_VIEW_ENDED.into();
                                }
                                terminal.remote_retry = retries_after_end(&error, at_home);
                                if error == crate::view::remote::ACCESS_ENDED
                                    && !terminal.remote_retry
                                {
                                    terminal.target.leave_to_a_person(cx);
                                }
                                terminal.remote_restarting =
                                    error == crate::view::remote::PROCESS_EXITED;
                                terminal.session_over =
                                    !outlasts_end(&error) || terminal.restarts.under_way();
                                if opened.elapsed() >= STABLE {
                                    terminal.retry = Retry::default();
                                }
                                terminal.error = Some(error);
                                terminal.error_is_end = true;
                                terminal.awaited = false;
                                terminal.lose_session();
                                terminal.lose_the_unnamed();
                                terminal.restarts.disconnected();
                                terminal.sync_reconnect_task(cx);
                                cx.notify();
                            },
                        ));
                        terminal.attach_view(view, cx);
                    }
                    Err(error)
                        if agent_interface_roster::profiles::terminal::refusal_code(&error)
                            == Some("registration_changed") =>
                    {
                        terminal.lose_the_name(registration, cx);
                    }
                    Err(error) => {
                        // One that is only down is asked again as it is.
                        terminal.refresh_on_reopen =
                            error.kind() == std::io::ErrorKind::PermissionDenied;
                        let seen = terminal.target.is_run_view() && terminal.view.is_some();
                        terminal.remote_retry = terminal.failures.count(&error, seen)
                            || retries_after_open(&error, terminal.awaited);
                        let missing = agent_interface_roster::profiles::terminal::refusal_code(&error)
                            == Some("not_found");
                        terminal.remote_restarting = missing && !terminal.target.is_run_view();
                        terminal.session_over |= missing;
                        terminal.awaited &= terminal.remote_retry;
                        if !terminal.awaited {
                            terminal.lose_session();
                        }
                        if error.kind() == std::io::ErrorKind::AddrNotAvailable {
                            cx.emit(RefreshProfile);
                        }
                        terminal.error = Some(if missing && terminal.target.is_run_view() {
                            "This run's view is unavailable. Check that both machines support remote run views.".into()
                        } else {
                            error.to_string()
                        });
                        terminal.error_is_end = false;
                        terminal.restarts.attach_failed();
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
        let settled = self.view.as_ref().map(|view| {
            view.update(cx, |view, _| {
                view.suspend_input();
                view.input_settled()
            })
        });
        // Retain the last output and error while retrying, instead of flashing
        // an empty Connecting panel on every automatic attempt.
        self.connecting = true;
        let answered = self.launch_result.is_some();
        self.restarts.attempting(switching);
        let target = self.target.clone();
        let opened_shell = environment.is_some();
        let automatic = self.restoring;
        let connect = async move {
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
                    let socket = library::prepare_shell(&directory, &target.leaf.id, automatic)?;
                    agent_interface_tmux::shells::ensure(
                        &socket,
                        &[agent_interface_tmux::shells::Request {
                            id: target.leaf.id.clone(),
                            cwd: target.leaf.cwd.as_ref().map(PathBuf::from),
                        }],
                        &environment,
                    )?;
                }
                match selected {
                    Some(window) => connect_selected(target, Some(window), reopened),
                    None => connect(target),
                }
            })();
            match &result {
                Ok(ready) => tracing::debug!(
                    event = "terminal_connected",
                    attempt,
                    window_id = ready.window,
                    "Terminal connected"
                ),
                Err(_) => tracing::debug!(
                    event = "terminal_connect_failed",
                    attempt,
                    "Terminal connection failed"
                ),
            }
            tracing::trace!(
                event = "terminal_connect_finished",
                attempt,
                elapsed_ms = started.elapsed().as_millis() as u64,
                success = result.is_ok(),
                "Terminal connection finished"
            );
            result
        };
        self.task = Some(cx.spawn(async move |this, cx| {
            // Replaced sooner, the view shown is released with input still on
            // its way, and nobody would hear what became of it. Waited for
            // here, so that a later choice drops this one before it connects.
            if let Some(settled) = settled {
                settled.await;
            }
            let result = cx.background_executor().spawn(connect).await;
            let _ = this.update(cx, |terminal, cx| {
                terminal.connecting = false;
                match result {
                    Ok(_) if !switching && terminal.may_be_another() => {
                        terminal.refuse_another(cx);
                    }
                    Ok(mut ready) => {
                        terminal.retry = Retry::default();
                        terminal.failures = Failures::default();
                        terminal.error = None;
                        terminal.missing = false;
                        terminal.mismatched = false;
                        terminal.error_is_end = false;
                        terminal.restarts.connected(switching);
                        terminal.restoring = false;
                        terminal.awaited = false;
                        terminal.launch_opened(answered);
                        terminal.socket = Some(ready.socket.clone());
                        terminal.started_in = ready.started_in.take();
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
                        } else if terminal.window_hidden {
                            view.update(cx, |view, _| view.pause_for_window_hide());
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
                                terminal.error = Some(
                                    event
                                        .0
                                        .clone()
                                        .unwrap_or_else(|| "Session disconnected".into()),
                                );
                                terminal.restarts.disconnected();
                                if terminal.target.is_run_view() || terminal.target.is_sign_in() {
                                    terminal.check_end(cx);
                                }
                                terminal.sync_reconnect_task(cx);
                                cx.notify();
                            },
                        ));
                        terminal.attach_view(view, cx);
                    }
                    // The view kept through a failed switch takes no more
                    // input, so the window it shows is connected again.
                    Err(error) if switching => {
                        terminal.error = Some(error.message);
                        terminal.error_is_end = false;
                        terminal.start(cx);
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
                            terminal.awaited = false;
                            terminal.error = Some(error.message);
                            terminal.missing = error.gone;
                            terminal.mismatched = error.mismatched;
                            terminal.error_is_end = false;
                            terminal.restarts.attach_failed();
                            if error.gone {
                                terminal.session_gone(cx);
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
        // While the view shown still waits for an answer no connection has begun,
        // and the window chosen last is the one to connect.
        let view = self.view.as_ref();
        let waits = view.is_some_and(|view| !view.read(cx).input_answered());
        if !self.connecting || waits {
            self.switching = true;
            self.start_window(Some(window), None, false, cx);
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(super) fn bench_attached(view: Entity<TerminalView>) -> Self {
        Self {
            target: Target {
                leaf: Leaf::new("/work".into(), false),
                directory: Some(PathBuf::from("/work")),
                connection: None,
                source: Ok(PathBuf::from("/tmp/bench")),
            },
            refresh_on_reopen: false,
            remote_retry: false,
            remote_restarting: false,
            failures: Failures::default(),
            awaited: false,
            session_over: false,
            running: false,
            gone: None,
            registration: None,
            machine: None,
            opened: None,
            refused: None,
            awaits_name: false,
            unnamed: moved::Unnamed::None,
            renamed: false,
            doubt: calm::Doubt::default(),
            unlisted: false,
            access: None,
            view: Some(view),
            find: None,
            error: None,
            missing: false,
            mismatched: false,
            tmux_said: None,
            connecting: false,
            windows: Vec::new(),
            selected_window: None,
            started_in: None,
            socket: None,
            task: None,
            closed: None,
            environment: None,
            restoring: false,
            agent: None,
            unheard: None,
            restarts: Restarts::default(),
            error_is_end: false,
            roster: None,
            switching: false,
            protect_size: false,
            default_size: None,
            launching: false,
            came_up: false,
            launch_answer: None,
            launch_result: None,
            launch_result_agent: None,
            card: Default::default(),
            said: Default::default(),
            mark: Default::default(),
            stale: Cell::new(false),
            shown: true,
            window_hidden: false,
            applied_appearance: None,
            applied_quiet_end: None,
            retry: Retry::default(),
            hold_size: false,
            body: Default::default(),
            windows_stale: false,
            windows_task: None,
            reconnect_task: None,
        }
    }
}

impl selection::Selectable for LiveTerminal {
    fn selection(&self) -> &RefCell<selection::Selection> {
        &self.said
    }
}

impl Render for LiveTerminal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        super::tests::count_draw(cx.entity_id());
        // Again if words that changed ended a selection drawn before them.
        loop {
            self.said.borrow_mut().begin();
            let drawn = self.draw(window, cx);
            if !self.said.borrow_mut().finish() {
                return drawn;
            }
        }
    }
}

impl LiveTerminal {
    /// Copy what is selected of the pane's own words; false for another key
    /// and while nothing is.
    pub(super) fn copy_said(&self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let mut said = self.said.borrow_mut();
        if !said.has_selection() {
            return false;
        }
        // The terminal's own Copy keys, and those of every view.
        if crate::view::copies(key) {
            said.copy(cx);
            return true;
        }
        key.key == "c" && said.key(key, cx)
    }

    /// Words of the pane's own, to be selected. A press on them chooses their pane, as
    /// one on a terminal does, and not once it is let go: what a drag selects is then
    /// what Copy reads, and no program beside it hears the keys.
    fn words(&self, text: &str, cx: &Context<Self>) -> gpui::Div {
        div()
            .capture_any_mouse_down(cx.listener(|_, event: &gpui::MouseDownEvent, _, cx| {
                if event.button == gpui::MouseButton::Left {
                    cx.emit(WordsPressed);
                }
            }))
            .child(selection::text(self, text, cx))
    }

    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (design::tokens(), design::colors());
        // Settings changes apply to terminals that are already connected.
        if let Some(view) = &self.view {
            let appearance_key = (
                view.entity_id(),
                std::ptr::from_ref(t) as usize,
                super::settings::font_size().to_bits(),
            );
            if self.applied_appearance != Some(appearance_key) {
                let current = appearance();
                view.update(cx, |view, cx| view.set_appearance(&current, cx));
                self.applied_appearance = Some(appearance_key);
            }
        }
        let line = |text: gpui::AnyElement, color: gpui::Rgba| {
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
        let attached = self.attached(cx);
        let said = self.error.as_ref().and_then(|_| self.said_of_its_name());
        let renamed = said.is_some();
        // Another agent's restart is not followed.
        let followed = !renamed
            && follows_restart(
                self.target.remote().is_some(),
                self.error.is_some(),
                self.remote_retry,
                self.remote_restarting,
            );
        let none = Restarts::default();
        let restarts = if followed { &self.restarts } else { &none };
        let restart = restarts.shown(attached);
        // The roster that calls its agent stopped is older than Core's refusal, and
        // a start goes by the name.
        let refused = self.refused.is_some();
        let agent = startable(self.agent.as_deref(), followed, &self.restarts)
            .filter(|_| !refused)
            .map(str::to_owned);
        let agent = agent.as_deref();
        let mut drawn = drawn(
            restarts,
            self.says(),
            self.error_is_end,
            attached,
            agent,
            self.target.leaf.attachment.is_some(),
            self.error.as_deref() == Some(SIGN_IN_ENDED),
        );
        // Its error may be the same sentence.
        let adds = said.is_some() && said != self.error;
        if let (Some(said), Some(ended)) = (said, &mut drawn.ended) {
            if agent.is_some() {
                ended.reason = Some(said);
            } else {
                ended.message = said;
            }
        }
        let stopped = drawn.ended.as_ref().filter(|_| !refused);
        let card = self.stopped_card(stopped, agent, window, cx);
        let remote_pane = self.target.remote().is_some();
        let restarting = matches!(
            restart,
            Some(RestartShown::Pending | RestartShown::Restarting { .. })
        );
        let explained = card.is_some() || renamed || restarting;
        let doubt = self.doubt(cx);
        let calm = !explained && self.calm(&doubt, cx);
        let starts = self.unheard.filter(|_| !explained && self.missing);
        let unheard = starts.is_some();
        // An agent that exited and was not seen since needs nobody either, but it
        // may never come back, so the pane says why and leaves the way in. Nor does
        // one of which Core does not know yet whether it runs.
        let quiet = calm || (!explained && doubt.unknown) || unheard;
        // One whose session never sent a screen has nothing to keep.
        let view = self.view.as_ref();
        let keeps_screen = calm && view.is_some_and(|view| view.read(cx).has_screen());
        let reconnecting = self.marked(keeps_screen, cx);
        let mark = if drawn.pending {
            Some(("restart-pending", "Restart pending".to_owned()))
        } else {
            reconnecting.then(|| match &doubt.silence {
                Some(silence) => ("machine-silent", silence.clone()),
                None => ("reconnecting", "Reconnecting…".to_owned()),
            })
        };
        // A stopped agent's ended session is no error either, and a remote
        // pane says under its terminal why it ended, if it says so.
        let quiet_end = drawn.quiet_end || card.is_some() || remote_pane || unheard;
        let mut ended = drawn.ended.filter(|_| card.is_none() && !keeps_screen);
        if let (Some(ended), Some(starts)) = (&mut ended, starts) {
            ended.error = Some(super::silence::UNHEARD.into());
            ended.message = if starts {
                "It opens here once it runs. To start it, use its menu under Agents."
            } else {
                "It opens here once it runs."
            }
            .into();
        }
        if let Some(view) = &self.view {
            let quiet_key = (view.entity_id(), quiet_end, card.is_some());
            if self.applied_quiet_end != Some(quiet_key) {
                // Its last output ends above the card, unless it already does.
                let room = gpui::px(card.as_ref().map_or(0.0, |_| t.size.over_room));
                view.update(cx, |view, cx| {
                    view.quiet_end(quiet_end, cx);
                    view.clear_foot(room, cx);
                });
                self.applied_quiet_end = Some(quiet_key);
            }
        }
        let speaks = ended.is_some() || card.is_some();
        // At the foot it stands on a card, however high that is.
        let (bar, on_card) = match self.find_bar(window, cx) {
            Some((bar, true)) if card.is_some() => (None, Some(bar)),
            bar => (bar, None),
        };
        let bar = bar.map(|(bar, covered)| {
            let room = gpui::px(t.space.s8);
            let bar = bar.absolute().left_0();
            if covered {
                bar.bottom(room)
            } else {
                bar.top(room)
            }
        });
        let words =
            |text: &str, color: gpui::Rgba| line(self.words(text, cx).into_any_element(), color);
        let over = super::settings::pane_headers() == super::settings::PaneHeaders::Hover;
        let height = over.then(|| gpui::px(t.size.pane_header));
        let header = self.view.as_ref().map(|view| view.read(cx).header(height));
        div()
            .debug_selector(|| "live-terminal".into())
            .when_some(header, |el, header| {
                el.on_children_prepainted(move |held, _, _| header(&held))
            })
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
                    calm::bar(access, attached).into_any_element(),
                    c.muted,
                ))
            })
            .child(
                // The find bar lies over the output alone.
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            // The last output is seen behind the card, at the
                            // terminal's own size, cut where it is drawn up.
                            .when(card.is_some(), |el| {
                                el.overflow_hidden().opacity(stopped::BEHIND)
                            })
                            // Under an error stand its message and buttons too, which
                            // give their place to the session that opens next.
                            .when(self.error.is_none(), |el| {
                                let body = Rc::clone(&self.body);
                                el.child(
                                    gpui::canvas(
                                        |_, _, _| (),
                                        move |bounds, (), _, _| body.set(Some(bounds.size)),
                                    )
                                    .absolute()
                                    .size_full(),
                                )
                            })
                            // A note dragged from the pad is pasted into the pane it is let go on.
                            .on_drag_move({
                                let owner = cx.weak_entity();
                                move |event: &gpui::DragMoveEvent<NoteDrag>, _, cx| {
                                    if let Some(owner) = owner.upgrade() {
                                        Self::note_over(&owner, event, cx);
                                    }
                                }
                            })
                            .on_drop({
                                let owner = cx.weak_entity();
                                move |drag: &NoteDrag, window, cx| {
                                    if let Some(owner) = owner.upgrade() {
                                        Self::drop_note(&owner, drag, window, cx);
                                    }
                                }
                            })
                            // The last screen of a session that ended stays until the
                            // next one is there.
                            .children(self.drawn_view(cx).cloned()),
                    )
                    .children(bar),
            )
            .when(self.connecting && self.error.is_none() && !calm, |el| {
                el.child(line("Connecting…".into_any_element(), c.muted))
            })
            .when_some(ended, |el, ended| {
                let attached = self.target.leaf.attachment.is_some();
                // A remote pane that is no stopped agent and does not restart
                // says what went wrong and offers to open it again.
                let remote = remote_failure(remote_pane, agent, restart.as_ref());
                let view_ended = self.error.as_deref() == Some(RUN_VIEW_ENDED);
                let tries = remote && self.maintenance().reconnect;
                // In a short pane the text scrolls and the buttons stay.
                el.child(
                    div()
                        .id("ended-message")
                        .debug_selector(move || {
                            let said = ["ended-message", "ended-without-alarm"];
                            said[usize::from(quiet)].into()
                        })
                        .min_h_0()
                        .scrolls_y()
                        // A remote failure is said whole, even after a restart.
                        .children(
                            if remote {
                                let silence = doubt.silence.filter(|_| quiet);
                                let counts = doubt.counts && silence.is_some();
                                let said = silence.or_else(|| self.error.clone());
                                said.map(|said| (said, counts))
                            } else {
                                ended.error.map(|error| (error, false))
                            }
                            .map(|(error, counts)| {
                                let color = if quiet { c.muted } else { c.attention_text };
                                // Each step of the time would end a selection.
                                if counts {
                                    line(error.into_any_element(), color)
                                } else {
                                    words(&error, color)
                                }
                            }),
                        )
                        // A shell that no tmux here can open runs all the same.
                        .when(
                            (!remote || quiet || view_ended || adds || tries)
                                && (attached || !self.mismatched),
                            |el| {
                                let message = words(&ended.message, c.muted);
                                el.child(
                                    message
                                        .when(self.another_is_listed(), |el| {
                                            el.debug_selector(|| "name-is-anothers".into())
                                        })
                                        .when_some(starts, |el, starts| {
                                            let which = ["unheard-agent-waits", "unheard-agent"];
                                            el.debug_selector(|| which[usize::from(starts)].into())
                                        }),
                                )
                            },
                        )
                        // Shown whole, wrapping, as the service wrote it.
                        .children(ended.reason.map(|reason| words(&reason, c.muted))),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .flex_wrap()
                        .gap(gpui::px(t.space.s8))
                        .px(gpui::px(t.space.s12))
                        .pb(gpui::px(t.space.s8))
                        // The roster may lag; the remote open says what is wrong.
                        .when(
                            (self.target.remote_bound() || self.may_be_another()) && !view_ended,
                            |el| {
                                el.child(
                                    ui::button(
                                        "reopen-remote",
                                        "Open again",
                                        if (remote && !quiet) || renamed {
                                            ui::Button::Primary
                                        } else {
                                            ui::Button::Secondary
                                        },
                                    )
                                    .debug_selector(|| "reopen-remote".into())
                                    .on_click(
                                        cx.listener(|terminal, _, _, cx| {
                                            terminal.reopen_remote(cx)
                                        }),
                                    ),
                                )
                            },
                        )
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
            })
            // Let the card's own height place the notice, even when the reason
            // wraps. Only the card intercepts a click on the terminal.
            .when_some(card, |el, card| {
                let notice = self
                    .view
                    .as_ref()
                    .and_then(|view| view.read(cx).message_line());
                let cover = self.view.as_ref().map(|view| view.read(cx).cover());
                el.child(
                    div()
                        .when_some(cover, |el, cover| {
                            el.on_children_prepainted(move |drawn, _, _| cover(&drawn))
                        })
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .max_h_full()
                        .pb(gpui::px(t.space.s10))
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(gpui::px(t.space.s8))
                        .children(on_card)
                        .when_some(notice, |el, line| {
                            el.child(line.max_w_full().flex_shrink_0())
                        })
                        .child(card),
                )
            })
            .when(speaks, |el| el.child(selection::events(cx)))
            // Last, so it paints over the terminal, whose size it leaves alone.
            .children(mark.map(|(id, said)| {
                let place = self.view.as_ref().map(|view| view.read(cx).tag());
                div()
                    .when_some(place, |el, place| {
                        el.on_children_prepainted(move |drawn, _, _| place(&drawn))
                    })
                    .absolute()
                    .top(gpui::px(t.space.s8))
                    .left(gpui::px(t.space.s12))
                    .right(gpui::px(t.space.s12))
                    .flex()
                    .justify_end()
                    .child(
                        ui::tag(said, ui::Tone::Plain)
                            .debug_selector(move || id.into())
                            // A machine's name may be wider than the pane.
                            .flex_shrink_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis(),
                    )
            }))
    }
}

/// The terminal font and colours from the current settings and design tokens.
pub(super) fn appearance() -> Appearance {
    appearance_in(design::tokens())
}

/// The terminal font and colours in the theme `tokens`, as they are seen: a
/// theme may write its ground see-through on the pane, which itself counts as
/// opaque, and the colours that lie on that ground too.
pub(crate) fn appearance_in(tokens: &design::Design) -> Appearance {
    let terminal = &tokens.terminal;
    let pane = gpui::Rgba {
        a: 1.0,
        ..tokens.colors.surface
    };
    let background = ui::over(terminal.background, pane);
    let seen = |colour| ui::over(colour, background);
    Appearance {
        font_family: tokens.font.mono.clone().into(),
        font_size: super::settings::font_size(),
        foreground: seen(terminal.text),
        background,
        cursor: seen(terminal.cursor),
        selection: seen(terminal.selection),
        selection_text: terminal.selection_text,
        palette: terminal.palette.map(seen),
    }
}

#[cfg(all(test, not(feature = "skip-shell-tests")))]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires an installed Linux font and graphical session; run in graphical CI"]
    fn linux_terminal_font_has_uniform_ascii_cells() {
        let app = gpui_platform::application();
        let text = app.text_system();
        // The built-in font, and one that isn't installed, as on a desktop
        // without DejaVu: it gives way to an installed monospaced font.
        let missing = Appearance {
            font_family: "No Such Font Family".into(),
            ..appearance()
        };
        for appearance in [appearance(), missing] {
            let family = crate::view::monospace_family(&text, &appearance.font_family);
            assert!(text.all_font_names().contains(&family.to_string()));
            let id = text.resolve_font(&gpui::font(family.clone()));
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
                "Linux terminal font {} as {family}: ASCII cell {cell:?}",
                appearance.font_family
            );
        }
    }
    use agent_interface_model::Attachment;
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
        let mut model = agent_interface_model::Layout::initial("/tmp".into());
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
        assert!(crate::desktop::LeafIndex::from_layout(&model).contains_target(&target));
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
                .message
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
        let mut model = agent_interface_model::Layout::initial("/tmp".into());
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
                .message
                .contains("changed while attaching")
        );
        server.join().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !tmux.run(&["list-clients"]).unwrap().is_empty() {
            assert!(Instant::now() < deadline, "bound client was not released");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn text(screen: &Screen) -> String {
        (0..screen.rows())
            .flat_map(|row| (0..screen.cols()).map(move |col| (row, col)))
            .filter_map(|(row, col)| screen.cell(row, col).map(|(text, _)| text))
            .collect()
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

    #[gpui::test]
    fn a_failed_window_switch_connects_the_window_shown_again(cx: &mut gpui::TestAppContext) {
        let shells = "/api/profile/shells";
        let core = crate::desktop::tests::FakeCore::start("switch-failed");
        core.route(
            "POST",
            shells,
            crate::desktop::tests::FakeReply::raw(500, ""),
        );
        let target = Target {
            connection: Some(core.connection()),
            leaf: Leaf::new("/work".into(), false),
            directory: None,
            source: Err("remote".into()),
        };
        let (terminal, vcx) = cx.add_window_view(|_, cx| LiveTerminal::new(target, None, None, cx));
        let settle = |vcx: &mut gpui::VisualTestContext, asked: usize| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                vcx.run_until_parked();
                let connecting = terminal.read_with(vcx, |terminal, _| terminal.connecting);
                let made = core.requests().iter().filter(|r| r.path == shells).count();
                if !connecting && made >= asked {
                    assert_eq!(made, asked);
                    break;
                }
                assert!(Instant::now() < deadline, "{made} of {asked} attempts");
                std::thread::sleep(Duration::from_millis(5));
            }
            terminal.read_with(vcx, |terminal, _| assert!(terminal.error.is_some()));
        };
        settle(vcx, 1);
        terminal.update(vcx, |terminal, cx| {
            terminal.switching = true;
            terminal.start_window(None, None, false, cx);
        });
        // The switch, then the window shown, once.
        settle(vcx, 3);
    }

    /// A Core whose every start of `worker` is refused, and a pane showing
    /// that stopped agent on another machine.
    fn stopped_worker<'a>(
        label: &str,
        cx: &'a mut gpui::TestAppContext,
    ) -> (
        crate::desktop::tests::FakeCore,
        Entity<LiveTerminal>,
        &'a mut gpui::VisualTestContext,
    ) {
        stopped_worker_on(crate::desktop::tests::FakeCore::start(label), cx)
    }

    fn stopped_worker_on(
        core: crate::desktop::tests::FakeCore,
        cx: &mut gpui::TestAppContext,
    ) -> (
        crate::desktop::tests::FakeCore,
        Entity<LiveTerminal>,
        &mut gpui::VisualTestContext,
    ) {
        use crate::desktop::tests::FakeReply;
        crate::desktop::tests::allow_external_wakes(cx);
        core.route(
            "POST",
            "/api/agents/worker/start",
            FakeReply::json(
                500,
                serde_json::json!({
                    "detail": {
                        "code": "internal",
                        "message": "Account login expired on remote machine"
                    }
                }),
            ),
        );
        let target = Target {
            connection: Some(core.connection()),
            leaf: Leaf {
                id: "leaf-remote-1".into(),
                cwd: None,
                empty: false,
                view: None,
                attachment: Some(Attachment {
                    remote_profile: Some(core.profile_id().to_owned()),
                    session: "worker".into(),
                    source_socket: None,
                }),
            },
            directory: None,
            source: Err("remote".into()),
        };
        let (terminal, vcx) = cx.add_window_view(|_, cx| LiveTerminal::new(target, None, None, cx));
        terminal.update(vcx, |terminal, _| {
            terminal.error = Some("Session not running".into());
            terminal.agent = Some("worker".into());
        });
        (core, terminal, vcx)
    }

    /// Wait until the pane's launch has its answer.
    fn launch_settles(terminal: &Entity<LiveTerminal>, vcx: &mut gpui::VisualTestContext) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            let done = terminal.read_with(vcx, |terminal, _| {
                !terminal.launching && terminal.launch_result.is_some()
            });
            if done {
                return;
            }
            assert!(Instant::now() < deadline, "the launch did not settle");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[gpui::test]
    fn start_new_starts_the_agent_in_the_cli_picked(cx: &mut gpui::TestAppContext) {
        let (core, terminal, vcx) = stopped_worker("start-in-cli", cx);
        // Another CLI is sent, and Core saves it on the agent.
        terminal.update(vcx, |terminal, cx| {
            terminal.pick(
                Some("codex".into()),
                Some("Codex".into()),
                terminal.listed_registration(),
                cx,
            )
        });
        vcx.run_until_parked();
        let asked = core.wait_for_request(0, "POST", "/api/agents/worker/start");
        assert_eq!(
            asked.json(),
            serde_json::json!({ "resume": false, "wait": true, "runtime": "codex" })
        );
        launch_settles(&terminal, vcx);
        // Its own CLI is a plain fresh start.
        let since = core.request_cursor();
        terminal.update(vcx, |terminal, cx| {
            terminal.pick(
                None,
                Some("Claude Code".into()),
                terminal.listed_registration(),
                cx,
            )
        });
        vcx.run_until_parked();
        let asked = core.wait_for_request(since, "POST", "/api/agents/worker/start");
        assert_eq!(
            asked.json(),
            serde_json::json!({ "resume": false, "wait": true })
        );
    }

    const START: &str = "/api/agents/worker/start";
    const OPEN: &str = "/api/terminals/open";
    const EXITED: &str = "The CLI exited with status 17.";

    fn exited() -> serde_json::Value {
        serde_json::json!({ "ok": false, "ready": "exited", "reason": EXITED })
    }

    /// A roster that lists `worker` running on another machine.
    fn running_elsewhere(
        core: &crate::desktop::tests::FakeCore,
    ) -> crate::desktop::agent_status::LiveAgents {
        listed_elsewhere(core, "starting", "019a7b201f007a528b136c4d2e9f0a17")
    }

    fn listed_elsewhere(
        core: &crate::desktop::tests::FakeCore,
        state: &str,
        registration: &str,
    ) -> crate::desktop::agent_status::LiveAgents {
        listed_on(core, "other-machine", state, registration)
    }

    fn listed_on(
        core: &crate::desktop::tests::FakeCore,
        machine: &str,
        state: &str,
        registration: &str,
    ) -> crate::desktop::agent_status::LiveAgents {
        let mut running = agent_interface_roster::Snapshot::default();
        let listed = serde_json::json!({ "items": [{
            "name": "worker", "registration_id": registration,
            "runtime": "codex", "state": state, "online": state == "starting",
            "machine": { "id": machine, "name": "laptop" }
        }] });
        running.update(listed.to_string().as_bytes());
        let profile = core.connection().identity().clone();
        crate::desktop::agent_status::LiveAgents::for_identity(profile, running)
    }

    /// Core says why only to a start that waits for its CLI.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn a_start_from_the_pane_says_why_the_cli_exited(cx: &mut gpui::TestAppContext) {
        let (core, terminal, vcx) = stopped_worker("pane-exited", cx);
        core.route_fn("POST", START, |request| {
            crate::desktop::tests::FakeReply::ok(if request.json()["wait"] == true {
                exited()
            } else {
                serde_json::json!({
                    "ok": true, "session": "worker", "already_existed": false,
                    "ready": "not_waited"
                })
            })
        });
        for runtime in [None, Some("codex")] {
            terminal.update(vcx, |terminal, cx| {
                let shown = terminal.listed_registration();
                terminal.pick(runtime.map(str::to_owned), None, shown, cx);
            });
            launch_settles(&terminal, vcx);
            let said = terminal.read_with(vcx, |terminal, _| {
                let result = terminal.launch_result.as_ref();
                result.map(|result| result.message())
            });
            assert_eq!(said.as_deref(), Some(EXITED), "{runtime:?}");
            vcx.refresh().unwrap();
            assert!(vcx.debug_bounds("terminal-launch-result").is_some());
        }
    }

    /// The roster can place the agent on another machine before Core says why its CLI
    /// exited there. The pane that follows it keeps that reason. One heard before is of
    /// the machine that the agent left.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn a_pane_that_moves_keeps_why_its_agent_did_not_start_there(cx: &mut gpui::TestAppContext) {
        use agent_interface_roster::lifecycle::Outcome;
        const OWN: &str = "019a7b201f007a528b136c4d2e9f0a17";
        for listed_first in [true, false] {
            let (core, terminal, vcx) = stopped_worker("moved-start", cx);
            let here = core.connection().identity().installation_id.clone();
            let at_home = listed_on(&core, &here, "offline", OWN);
            let away = listed_on(&core, "other-machine", "offline", OWN);
            terminal.update(vcx, |terminal, cx| {
                let there = terminal.target.leaf.clone();
                let attachment = terminal.target.leaf.attachment.as_mut();
                attachment.unwrap().remote_profile = None;
                terminal.set_restart(Some(("worker".into(), at_home)), cx);
                terminal.launching = true;
                terminal.card.ask(Launch::Resume);
                if listed_first {
                    terminal.set_restart(Some(("worker".into(), away.clone())), cx);
                }
                let why = Outcome::Refused(EXITED.into());
                terminal.take_launch_answer("worker".into(), why, cx);
                assert!(terminal.launch_refused());
                terminal.set_restart(Some(("worker".into(), away)), cx);
                terminal.retarget(&there, cx);
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while terminal.read_with(vcx, |terminal, _| terminal.connecting) {
                assert!(Instant::now() < deadline, "the open did not end");
                vcx.run_until_parked();
                std::thread::sleep(Duration::from_millis(5));
            }
            vcx.refresh().unwrap();
            assert!(vcx.debug_bounds("resume-agent").is_some());
            let said = vcx.debug_bounds("terminal-launch-result").is_some();
            assert_eq!(said, listed_first, "listed there first: {listed_first}");
        }
    }

    /// Core can answer a start before the roster lists the agent. A pane of this machine
    /// that can't open it then says why. Only a session that tmux does not have yet is
    /// waited for.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn a_started_agents_pane_on_this_machine_says_why_it_cannot_open(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::desktop::tests::{FakeCore, FakeReply};
        let tmux = agent_interface_test_support::TmuxServer::start().expect("start tmux server");
        for (socket, says) in [(Some("/another/profile/tmux"), true), (None, false)] {
            let core = FakeCore::start_with_tmux("unopened-here", Some(tmux.socket().unwrap()));
            let (core, terminal, vcx) = stopped_worker_on(core, cx);
            let started = serde_json::json!({
                "ok": true, "session": "worker", "already_existed": false, "ready": "ready"
            });
            core.route("POST", START, FakeReply::ok(started));
            terminal.update(vcx, |terminal, cx| {
                let attachment = terminal.target.leaf.attachment.as_mut().unwrap();
                attachment.remote_profile = None;
                attachment.source_socket = socket.map(str::to_owned);
                terminal.launch(Launch::Resume, terminal.listed_registration(), cx);
            });
            launch_settles(&terminal, vcx);
            let deadline = Instant::now() + Duration::from_secs(5);
            while terminal.read_with(vcx, |terminal, _| terminal.connecting) {
                assert!(Instant::now() < deadline, "the open did not end");
                vcx.run_until_parked();
                std::thread::sleep(Duration::from_millis(5));
            }
            terminal.read_with(vcx, |terminal, _| {
                assert_eq!(terminal.missing, !says, "{:?}", terminal.error);
            });
            vcx.refresh().unwrap();
            assert!(vcx.debug_bounds("stopped-card").is_some());
            let said = vcx.debug_bounds("terminal-launch-result").is_some();
            assert_eq!(said, says, "{socket:?}");
            assert_eq!(vcx.debug_bounds("reopen-remote").is_some(), says);
        }
    }

    /// Core can refuse to open the pane long before it answers the start. The card
    /// says that it starts while the pane opens, and then leaves it to the pane to
    /// say what is wrong, also once the roster is read again.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn a_pane_that_cannot_open_says_so_before_its_start_is_answered(cx: &mut gpui::TestAppContext) {
        cannot_open("refused-early", false, cx);
    }

    /// Behind another tab the pane hears of the roster first, and only once it is drawn
    /// that its agent is no longer stopped.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn a_pane_refused_behind_another_tab_is_not_opened_again_as_it_shows(
        cx: &mut gpui::TestAppContext,
    ) {
        cannot_open("refused-hidden", true, cx);
    }

    fn cannot_open(label: &str, hidden: bool, cx: &mut gpui::TestAppContext) {
        use crate::desktop::tests::FakeReply;
        let (core, terminal, vcx) = stopped_worker(label, cx);
        let refused = FakeReply::refused(403, "forbidden", "Not allowed to open worker");
        core.route("POST", OPEN, refused);
        // The pane opens as it is made, and again once its agent runs.
        let opened = |vcx: &mut gpui::VisualTestContext, times: usize| {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                vcx.run_until_parked();
                let asked = core.requests().iter().filter(|r| r.path == OPEN).count();
                if asked == times && terminal.read_with(vcx, |terminal, _| !terminal.connecting) {
                    return;
                }
                assert!(Instant::now() < deadline, "{asked} of {times} opens");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        opened(vcx, 1);
        let started = serde_json::json!({
            "ok": true, "session": "worker", "already_existed": false, "ready": "ready"
        });
        let held = core.enqueue_held("POST", START, FakeReply::ok(started));
        terminal.update(vcx, |terminal, cx| {
            terminal.launch(Launch::Resume, terminal.listed_registration(), cx);
        });
        held.wait_arrived();
        let agents = running_elsewhere(&core);
        terminal.update(vcx, |terminal, cx| {
            if !hidden {
                terminal.set_agent(None, None, cx);
            }
            terminal.set_restart(Some(("worker".into(), agents)), cx);
        });
        opened(vcx, 2);
        terminal.update(vcx, |terminal, cx| {
            terminal.set_agent(None, None, cx);
            assert!(!terminal.connecting, "it opens again by itself");
        });

        let agents = running_elsewhere(&core);
        terminal.update(vcx, |terminal, cx| {
            terminal.set_restart(Some(("worker".into(), agents)), cx);
            assert!(terminal.awaited, "the roster does not list it running");
        });
        for connecting in [true, false] {
            terminal.update(vcx, |terminal, cx| {
                terminal.connecting = connecting;
                cx.notify();
            });
            vcx.refresh().unwrap();
            assert_eq!(vcx.debug_bounds("stopped-card").is_some(), connecting);
            assert_eq!(vcx.debug_bounds("reopen-remote").is_some(), !connecting);
        }
        // Whether to open it again is left to the person after the answer too.
        held.release();
        let deadline = Instant::now() + Duration::from_secs(5);
        while terminal.read_with(vcx, |terminal, _| terminal.launching) {
            assert!(Instant::now() < deadline, "no answer");
            vcx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        opened(vcx, 2);
    }

    /// Open again is a new try for the agent that was started, and the card says so, also
    /// where Core answers the start only then.
    #[gpui::test]
    fn open_again_shows_that_a_started_agents_pane_opens(cx: &mut gpui::TestAppContext) {
        use agent_interface_roster::lifecycle::Outcome;
        for answer_first in [true, false] {
            let (core, terminal, vcx) = stopped_worker("open-again-card", cx);
            let refused =
                crate::desktop::tests::FakeReply::refused(403, "forbidden", "Not allowed");
            core.route("POST", OPEN, refused);
            let ended = |vcx: &mut gpui::VisualTestContext| {
                let deadline = Instant::now() + Duration::from_secs(5);
                while terminal.read_with(vcx, |terminal, _| terminal.connecting) {
                    assert!(Instant::now() < deadline, "the open did not end");
                    vcx.run_until_parked();
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            ended(vcx);
            let agents = running_elsewhere(&core);
            let listed = agents.clone();
            terminal.update(vcx, |terminal, cx| {
                terminal.launching = true;
                terminal.card.ask(Launch::Resume);
                if answer_first {
                    terminal.take_launch_answer("worker".into(), Outcome::AlreadyRunning, cx);
                } else {
                    terminal.set_agent(None, None, cx);
                    terminal.set_restart(Some(("worker".into(), listed)), cx);
                }
                assert!(terminal.connecting, "the answer first: {answer_first}");
            });
            ended(vcx);
            terminal.update(vcx, |terminal, cx| {
                assert!(!terminal.opening());
                terminal.reopen_remote(cx);
                assert!(terminal.connecting);
                assert!(terminal.opening(), "the old failure stays");
                if !answer_first {
                    terminal.take_launch_answer("worker".into(), Outcome::AlreadyRunning, cx);
                    assert!(terminal.launch_worked(), "the answer takes the card away");
                    // The next frame has no newer roster.
                    terminal.set_restart(Some(("worker".into(), agents)), cx);
                    assert!(terminal.launch_worked(), "the roster takes the card away");
                    assert!(terminal.opening());
                }
            });
        }
    }

    /// Open again can take whoever has the name, as where the roster lists nobody. The
    /// start of the pane's own agent is then over for it.
    #[gpui::test]
    fn open_again_for_whoever_has_the_name_ends_the_start(cx: &mut gpui::TestAppContext) {
        let (core, terminal, vcx) = stopped_worker("open-again-nobody", cx);
        let answer = crate::desktop::tests::FakeReply::ok(exited());
        let _held = core.enqueue_held("POST", START, answer);
        let mut nobody = agent_interface_roster::Snapshot::default();
        nobody.update(br#"{"items": []}"#);
        let nobody = crate::desktop::agent_status::LiveAgents::for_identity(
            core.connection().identity().clone(),
            nobody,
        );
        terminal.update(vcx, |terminal, cx| {
            terminal.launch(Launch::Resume, terminal.listed_registration(), cx);
            terminal.registration = Some("019a7b201f007a528b136c4d2e9f0a99".into());
            terminal.set_agent(None, None, cx);
            terminal.set_restart(Some(("worker".into(), nobody)), cx);
            assert!(terminal.launching, "nobody else has the name");
            terminal.reopen_remote(cx);
            assert!(!terminal.launching && terminal.launch_answer.is_none());
        });
    }

    /// The card stays until the terminal is there, also where a fresh roster opens the
    /// pane of an agent whose session had ended.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn the_card_says_that_it_starts_until_its_pane_is_open(cx: &mut gpui::TestAppContext) {
        card_stays("card-stays", false, false, cx);
    }

    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn the_card_of_an_answered_start_stays_until_its_pane_is_open(cx: &mut gpui::TestAppContext) {
        card_stays("card-stays-answered", true, false, cx);
    }

    /// Behind another tab, the answer can come before the pane is drawn again.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn the_card_of_a_start_answered_behind_another_tab_stays(cx: &mut gpui::TestAppContext) {
        card_stays("card-stays-hidden", false, true, cx);
    }

    fn card_stays(label: &str, answer_first: bool, hidden: bool, cx: &mut gpui::TestAppContext) {
        use crate::desktop::tests::FakeReply;
        let (core, terminal, vcx) = stopped_worker(label, cx);
        let missing = FakeReply::refused(404, "not_found", "No session of worker.");
        core.route("POST", OPEN, missing);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !terminal.read_with(vcx, |terminal, _| terminal.remote_restarting) {
            assert!(Instant::now() < deadline, "the first open did not end");
            vcx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        let started = serde_json::json!({
            "ok": true, "session": "worker", "already_existed": false, "ready": "ready"
        });
        let mut held = Some(core.enqueue_held("POST", START, FakeReply::ok(started)));
        terminal.update(vcx, |terminal, cx| {
            terminal.launch(Launch::Resume, terminal.listed_registration(), cx);
        });
        held.as_ref().unwrap().wait_arrived();
        let mut answer = |vcx: &mut gpui::VisualTestContext| {
            held.take().unwrap().release();
            let deadline = Instant::now() + Duration::from_secs(5);
            while terminal.read_with(vcx, |terminal, _| terminal.launching || terminal.connecting) {
                assert!(Instant::now() < deadline, "no answer");
                vcx.run_until_parked();
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let starts = |vcx: &mut gpui::VisualTestContext| {
            vcx.refresh().unwrap();
            assert!(vcx.debug_bounds("stopped-card").is_some());
            assert!(vcx.debug_bounds("resume-agent").is_none());
            assert!(vcx.debug_bounds("reopen-remote").is_none());
        };
        if answer_first {
            answer(vcx);
            starts(vcx);
        }
        let agents = running_elsewhere(&core);
        let listed = agents.clone();
        terminal.update(vcx, |terminal, cx| {
            if !hidden {
                terminal.set_agent(None, None, cx);
            }
            terminal.set_restart(Some(("worker".into(), listed)), cx);
            assert!(terminal.awaited && terminal.connecting, "it does not open");
        });
        starts(vcx);
        if !answer_first {
            answer(vcx);
            starts(vcx);
        }
        // As each frame does.
        terminal.update(vcx, |terminal, cx| {
            terminal.set_agent(None, None, cx);
            terminal.set_restart(Some(("worker".into(), agents)), cx);
        });
        starts(vcx);
    }

    /// The roster can lose sight of the agent during a start. That says nothing of the
    /// start, so a person still hears that it could not be confirmed.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn a_roster_that_does_not_know_leaves_a_start_unconfirmed(cx: &mut gpui::TestAppContext) {
        use crate::desktop::tests::FakeReply;
        for (remote, answer_first) in [(true, true), (true, false), (false, true), (false, false)] {
            let case = format!("remote: {remote}, answered before it is seen: {answer_first}");
            let (core, terminal, vcx) = stopped_worker("start-unconfirmed", cx);
            if !remote {
                terminal.update(vcx, |terminal, _| {
                    let attachment = terminal.target.leaf.attachment.as_mut();
                    attachment.unwrap().remote_profile = None;
                });
            }
            let held = core.enqueue_held("POST", START, FakeReply::raw(500, ""));
            terminal.update(vcx, |terminal, cx| {
                terminal.launch(Launch::Resume, terminal.listed_registration(), cx);
                terminal.set_agent(None, None, cx);
                if !answer_first {
                    terminal.set_agent(Some("worker".into()), None, cx);
                }
            });
            held.release();
            let deadline = Instant::now() + Duration::from_secs(5);
            while terminal.read_with(vcx, |terminal, _| terminal.launching || terminal.connecting) {
                assert!(Instant::now() < deadline, "{case}, no answer");
                vcx.run_until_parked();
                std::thread::sleep(Duration::from_millis(5));
            }
            if answer_first {
                terminal.update(vcx, |terminal, cx| {
                    terminal.set_agent(Some("worker".into()), None, cx);
                });
            }
            let result = terminal.read_with(vcx, |terminal, _| terminal.launch_result.clone());
            let unknown = agent_interface_roster::lifecycle::Outcome::Unknown;
            assert_eq!(result, Some(unknown), "{case}");
            vcx.refresh().unwrap();
            assert!(vcx.debug_bounds("terminal-launch-result").is_some());
            assert!(vcx.debug_bounds("resume-agent").is_some());
        }
    }

    /// Another agent can have the name by the time the roster lists it running. The pane
    /// then tries no more, so the card gives way to what it says of the name.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn the_card_of_a_start_goes_once_its_name_is_anothers(cx: &mut gpui::TestAppContext) {
        use agent_interface_roster::lifecycle::Outcome;
        let (core, terminal, vcx) = stopped_worker("start-name-gone", cx);
        let missing = crate::desktop::tests::FakeReply::refused(404, "not_found", "No session.");
        core.route("POST", OPEN, missing);
        terminal.update(vcx, |terminal, cx| {
            terminal.registration = Some("019a7b201f007a528b136c4d2e9f0a99".into());
            terminal.launching = true;
            terminal.card.ask(Launch::Resume);
            terminal.take_launch_answer("worker".into(), Outcome::AlreadyRunning, cx);
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !terminal.read_with(vcx, |terminal, _| {
            !terminal.connecting && terminal.awaited && terminal.remote_retry
        }) {
            assert!(Instant::now() < deadline, "the open did not end");
            vcx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
        vcx.refresh().unwrap();
        assert!(vcx.debug_bounds("stopped-card").is_some());
        let agents = running_elsewhere(&core);
        terminal.update(vcx, |terminal, cx| {
            terminal.set_agent(None, None, cx);
            terminal.set_restart(Some(("worker".into(), agents)), cx);
        });
        vcx.refresh().unwrap();
        assert!(vcx.debug_bounds("stopped-card").is_none());
        assert!(vcx.debug_bounds("reopen-remote").is_some());
    }

    /// The next frame finds the agent registered as `registration` under the name.
    fn lists(
        terminal: &mut LiveTerminal,
        core: &crate::desktop::tests::FakeCore,
        state: &str,
        registration: &str,
        cx: &mut Context<LiveTerminal>,
    ) {
        terminal.set_agent((state == "offline").then(|| "worker".into()), None, cx);
        let agents = listed_elsewhere(core, state, registration);
        terminal.set_restart(Some(("worker".into(), agents)), cx);
    }

    /// A start goes on with the agent that it was pressed for, also where Core refused an
    /// open of it between the press and its release. Where another one has the name, nothing
    /// is opened for it, and no card says that it starts.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn a_start_is_not_taken_for_another_agents(cx: &mut gpui::TestAppContext) {
        use agent_interface_roster::lifecycle::Outcome;
        const OWN: &str = "019a7b201f007a528b136c4d2e9f0a99";
        const ANOTHER: &str = "019a7b201f007a528b136c4d2e9f0a17";
        for first in ["the answer", "the other one", "its own"] {
            let core = crate::desktop::tests::FakeCore::start_listing(
                "start-of-another",
                &["agent_start_restart_registration_v1"],
            );
            let (core, terminal, vcx) = stopped_worker_on(core, cx);
            vcx.run_until_parked();
            let answer = crate::desktop::tests::FakeReply::ok(exited());
            let held = core.enqueue_held("POST", START, answer);
            let since = core.request_cursor();
            terminal.update(vcx, |terminal, cx| {
                terminal.registration = Some(OWN.into());
                terminal.lose_the_name(Some(OWN.into()), cx);
                terminal.agent = Some("worker".into());
                terminal.launch(Launch::Resume, Some(OWN.into()), cx);
                if first == "the answer" {
                    let why = Outcome::Refused(EXITED.into());
                    terminal.take_launch_answer("worker".into(), why.clone(), cx);
                    assert_eq!(terminal.launch_result, Some(why));
                } else if first == "its own" {
                    // Core is asked for that one, by its registration.
                    lists(terminal, &core, "starting", OWN, cx);
                    assert!(terminal.connecting, "it does not open its own");
                }
            });
            if first == "its own" {
                vcx.run_until_parked();
                let asked = core.wait_for_request(since, "POST", OPEN);
                assert_eq!(asked.json()["expected_registration_id"], OWN);
            }
            let before = terminal.read_with(vcx, |terminal, _| terminal.connecting);
            terminal.update(vcx, |terminal, cx| {
                lists(terminal, &core, "unknown", ANOTHER, cx);
                assert!(!terminal.launching && terminal.launch_answer.is_none());
                assert_eq!(terminal.launch_result, None, "{first}");
                lists(terminal, &core, "starting", ANOTHER, cx);
                assert_eq!(
                    terminal.connecting, before,
                    "{first}: it opens the other one"
                );
            });
            vcx.refresh().unwrap();
            assert!(vcx.debug_bounds("stopped-card").is_none(), "{first}");
            assert!(vcx.debug_bounds("reopen-remote").is_some(), "{first}");
            // The person goes on to the other one. The start is none of its.
            terminal.update(vcx, |terminal, cx| {
                terminal.reopen_remote(cx);
                lists(terminal, &core, "starting", ANOTHER, cx);
                assert!(
                    terminal.connecting,
                    "{first}: the person's word opens nothing"
                );
            });
            vcx.refresh().unwrap();
            assert!(vcx.debug_bounds("stopped-card").is_none(), "{first}");
            held.release();
            for _ in 0..20 {
                vcx.run_until_parked();
                std::thread::sleep(Duration::from_millis(5));
            }
            let said = terminal.read_with(vcx, |terminal, _| terminal.launch_result.clone());
            assert_eq!(said, None, "{first}: the late answer is taken");
        }
    }

    /// An open that Core refused may end between the press and its release. The start
    /// then still names the agent, and never goes by the name alone.
    #[gpui::test]
    fn a_start_still_names_an_agent_whose_open_was_refused(cx: &mut gpui::TestAppContext) {
        const OWN: &str = "019a7b201f007a528b136c4d2e9f0a17";
        let core = crate::desktop::tests::FakeCore::start_listing(
            "start-after-refusal",
            &["agent_start_restart_registration_v1"],
        );
        let (core, terminal, vcx) = stopped_worker_on(core, cx);
        terminal.update(vcx, |terminal, cx| {
            terminal.registration = Some(OWN.into());
            terminal.lose_the_name(Some(OWN.into()), cx);
            terminal.agent = Some("worker".into());
            terminal.launch(Launch::Resume, Some(OWN.into()), cx);
        });
        let asked = core.wait_for_request(0, "POST", "/api/agents/worker/start");
        assert_eq!(asked.json()["expected_registration_id"], OWN);
        launch_settles(&terminal, vcx);
    }

    #[gpui::test]
    fn remote_pane_surfaces_core_launch_refusal_even_when_agent_clears(
        cx: &mut gpui::TestAppContext,
    ) {
        use agent_interface_roster::lifecycle::Outcome;
        let (core, terminal, vcx) = stopped_worker("remote-launch-refusal", cx);
        terminal.update(vcx, |terminal, cx| {
            terminal.launch(
                Launch::Fresh {
                    cli: Some("Codex".into()),
                    runtime: None,
                },
                terminal.listed_registration(),
                cx,
            );
            // Simulate roster clearing `agent` while the remote start request is in flight.
            terminal.agent = None;
        });
        vcx.run_until_parked();
        core.wait_for_request(0, "POST", "/api/agents/worker/start");
        launch_settles(&terminal, vcx);
        terminal.read_with(vcx, |terminal, _| {
            assert_eq!(
                terminal.launch_result,
                Some(Outcome::Refused(
                    "Account login expired on remote machine".into()
                ))
            );
        });
        // Returning to offline for the same agent preserves the refusal until
        // retry, successful attach, or switching to another agent.
        terminal.update(vcx, |terminal, cx| {
            terminal.set_agent(Some("worker".into()), None, cx);
        });
        terminal.read_with(vcx, |terminal, _| {
            assert_eq!(
                terminal.launch_result,
                Some(Outcome::Refused(
                    "Account login expired on remote machine".into()
                ))
            );
        });
        vcx.refresh().unwrap();
        assert!(vcx.debug_bounds("terminal-launch-result").is_some());
        // Switching to a different agent clears the stale refusal.
        terminal.update(vcx, |terminal, cx| {
            terminal.set_agent(Some("other".into()), None, cx);
        });
        terminal.read_with(vcx, |terminal, _| {
            assert!(terminal.launch_result.is_none());
        });
    }

    #[gpui::test]
    fn a_started_agent_whose_pane_cannot_open_or_that_stops_again_offers_its_buttons(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::desktop::tests::FakeReply;
        let (core, terminal, vcx) = stopped_worker("started-then-unopened", cx);
        core.route(
            "POST",
            "/api/agents/worker/start",
            FakeReply::json(
                200,
                serde_json::json!({
                    "ok": true,
                    "session": "worker",
                    "already_existed": false,
                    "ready": "not_waited"
                }),
            ),
        );
        core.route(
            "POST",
            "/api/terminals/open",
            FakeReply::json(
                403,
                serde_json::json!({
                    "detail": { "code": "forbidden", "message": "Not allowed to open worker" }
                }),
            ),
        );
        terminal.update(vcx, |terminal, cx| {
            terminal.set_stopped_detail(Some(100.0), None, cx);
            terminal.launch(Launch::Resume, terminal.listed_registration(), cx);
        });
        launch_settles(&terminal, vcx);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            let opened =
                terminal.read_with(vcx, |terminal, _| !terminal.connecting && !terminal.awaited);
            if opened {
                break;
            }
            assert!(Instant::now() < deadline, "the open did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
        // Core started it, but its pane could not open: the card says why
        // and offers Open again, not a Starting that never ends.
        vcx.refresh().unwrap();
        assert!(vcx.debug_bounds("terminal-launch-result").is_some());
        assert!(vcx.debug_bounds("reopen-remote").is_some());
        assert!(vcx.debug_bounds("resume-agent").is_none());
        // Listed stopped again since: what Core started ended, and Resume is back.
        terminal.update(vcx, |terminal, cx| {
            terminal.set_stopped_detail(Some(200.0), None, cx);
        });
        terminal.read_with(vcx, |terminal, _| {
            assert!(terminal.launch_result.is_none());
        });
        vcx.refresh().unwrap();
        assert!(vcx.debug_bounds("resume-agent").is_some());
    }

    /// Core accepted the start, but fails at every open, as while its database is
    /// away. The pane goes on trying, and the card does not say Starting for ever.
    /// It tries on where Core is back before the agent's session is there.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn a_started_agent_whose_opens_keep_failing_says_why(cx: &mut gpui::TestAppContext) {
        use crate::desktop::tests::FakeReply;
        let (core, terminal, vcx) = stopped_worker("started-then-failing", cx);
        let started = serde_json::json!({
            "ok": true, "session": "worker", "already_existed": false, "ready": "not_waited"
        });
        core.route("POST", "/api/agents/worker/start", FakeReply::ok(&started));
        let failed = FakeReply::refused(500, "internal", "The database is away.");
        core.route("POST", OPEN, failed);
        terminal.update(vcx, |terminal, cx| {
            terminal.set_stopped_detail(Some(100.0), None, cx);
            terminal.launch(Launch::Resume, terminal.listed_registration(), cx);
        });
        launch_settles(&terminal, vcx);
        let try_until = |vcx: &mut gpui::VisualTestContext, opens: usize| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while core.requests().iter().filter(|r| r.path == OPEN).count() < opens {
                assert!(Instant::now() < deadline, "it stopped trying");
                vcx.executor().advance_clock(Duration::from_secs(2));
                vcx.run_until_parked();
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        try_until(vcx, 7);
        // During a try, and between two.
        for connecting in [true, false] {
            terminal.update(vcx, |terminal, cx| {
                terminal.connecting = connecting;
                cx.notify();
            });
            vcx.refresh().unwrap();
            assert!(vcx.debug_bounds("terminal-launch-result").is_some());
            assert!(vcx.debug_bounds("reopen-remote").is_some());
        }
        let missing = FakeReply::refused(404, "not_found", "No session of worker.");
        core.route("POST", OPEN, missing);
        try_until(vcx, 10);
    }

    #[gpui::test]
    fn an_agent_listed_stopped_again_before_its_start_returns_offers_its_buttons(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::desktop::tests::FakeReply;
        let (core, terminal, vcx) = stopped_worker("stopped-before-start-returns", cx);
        core.route(
            "POST",
            "/api/agents/worker/start",
            FakeReply::json(
                200,
                serde_json::json!({
                    "ok": true,
                    "session": "worker",
                    "already_existed": false,
                    "ready": "not_waited"
                }),
            ),
        );
        core.route(
            "POST",
            "/api/terminals/open",
            FakeReply::json(
                403,
                serde_json::json!({
                    "detail": { "code": "forbidden", "message": "Not allowed to open worker" }
                }),
            ),
        );
        terminal.update(vcx, |terminal, cx| {
            terminal.set_stopped_detail(Some(100.0), None, cx);
            terminal.launch(Launch::Resume, terminal.listed_registration(), cx);
            // What Core starts ends, and the roster says so before Core answers.
            terminal.set_stopped_detail(Some(200.0), None, cx);
        });
        // The start is sent once the executor runs it.
        vcx.run_until_parked();
        core.wait_for_request(0, "POST", "/api/agents/worker/start");
        let deadline = Instant::now() + Duration::from_secs(5);
        while terminal.read_with(vcx, |terminal, _| terminal.launching || terminal.connecting) {
            assert!(
                Instant::now() < deadline,
                "the start or the open did not end"
            );
            std::thread::sleep(Duration::from_millis(5));
            vcx.run_until_parked();
        }
        terminal.read_with(vcx, |terminal, _| {
            assert!(terminal.launch_result.is_none());
            assert!(!terminal.awaited);
        });
        vcx.refresh().unwrap();
        assert!(vcx.debug_bounds("resume-agent").is_some());
    }

    #[gpui::test]
    fn open_again_drops_an_earlier_refusal(cx: &mut gpui::TestAppContext) {
        let (core, terminal, vcx) = stopped_worker("reopen-drops-refusal", cx);
        terminal.update(vcx, |terminal, cx| {
            terminal.launch(Launch::Resume, terminal.listed_registration(), cx);
            // The roster lists it running while the start is refused.
            terminal.agent = None;
        });
        vcx.run_until_parked();
        core.wait_for_request(0, "POST", "/api/agents/worker/start");
        launch_settles(&terminal, vcx);
        terminal.update(vcx, |terminal, cx| terminal.reopen_remote(cx));
        terminal.read_with(vcx, |terminal, _| {
            assert!(terminal.launch_result.is_none());
            assert!(terminal.launch_result_agent.is_none());
        });
    }

    /// The focused pane's card fills its main button, as tall as the quiet
    /// buttons beside it: Resume while stopped, Start new once a launch was
    /// refused.
    #[gpui::test]
    fn a_focused_panes_card_fills_its_main_button(cx: &mut gpui::TestAppContext) {
        let (_core, terminal, vcx) = stopped_worker("focused-card", cx);
        terminal.update(vcx, |terminal, cx| {
            terminal.set_stopped_detail(Some(100.0), None, cx);
            terminal.set_focused(true, cx);
        });
        vcx.refresh().unwrap();
        let height = |vcx: &mut gpui::VisualTestContext, id: &'static str| {
            vcx.debug_bounds(id).expect(id).size.height
        };
        let detach = height(vcx, "detach-agent");
        assert_eq!(height(vcx, "resume-agent"), detach, "Resume");

        // Refused, Start new is the main button.
        terminal.update(vcx, |terminal, cx| {
            terminal.launch(Launch::Resume, terminal.listed_registration(), cx)
        });
        launch_settles(&terminal, vcx);
        vcx.refresh().unwrap();
        assert!(vcx.debug_bounds("terminal-launch-result").is_some());
        assert_eq!(height(vcx, "start-agent"), detach, "Start new");
    }

    /// In a narrow pane the stopped card's buttons wrap inside it.
    #[gpui::test]
    fn a_narrow_panes_card_keeps_its_buttons(cx: &mut gpui::TestAppContext) {
        let (_core, terminal, vcx) = stopped_worker("narrow-card", cx);
        terminal.update(vcx, |terminal, cx| {
            terminal.set_stopped_detail(Some(100.0), None, cx);
            terminal.set_focused(true, cx);
        });
        vcx.simulate_resize(gpui::size(gpui::px(240.0), gpui::px(400.0)));
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        let card = vcx.debug_bounds("stopped-card").expect("the card");
        for button in ["resume-agent", "start-agent", "detach-agent"] {
            let drawn = vcx.debug_bounds(button).expect(button);
            assert!(
                card.left() <= drawn.left() && drawn.right() <= card.right(),
                "{button} at {drawn:?} outside {card:?}"
            );
        }
    }
}
