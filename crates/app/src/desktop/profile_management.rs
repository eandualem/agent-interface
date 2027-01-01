//! A profile's page in Settings. Provider receipts never activate a workspace.

use super::{
    agent_status::{self, LiveAgents},
    components as ui,
    design::{colors, tokens},
};
use crate::profiles::{
    Client,
    controller::{self, Controller, Phase, Snapshot},
    journal,
};
use agent_interface_roster::profiles::{
    Connection, Error as ProfileError, Identity, Item, Profile, State,
    machines::{LeaveHistoryEntry, LeaveLookup, LeaveOutcome, LeaveResult, MachineEntry},
    operations::Status,
    runtime_catalog::Authentication,
};
use gpui::{Context, EventEmitter, FocusHandle, SharedString, Window, div, prelude::*, px};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

mod choices;
pub(super) mod flow;
mod machines;
pub(super) mod secrets;
mod setup;
mod sign_in;
pub(super) use sign_in::quote;
mod terminals;

const PAGE_SIZE: usize = 16;

/// Connect to `profile` and run `load` on a background worker, delivering the
/// result to `apply` on the UI thread and notifying `V`.
fn connect_and_load<V, T>(
    profile: Profile,
    load: impl FnOnce(&Connection) -> T + Send + 'static,
    apply: impl FnOnce(&mut V, Result<(Connection, T), ProfileError>, &mut Context<V>) + 'static,
    cx: &mut Context<V>,
) where
    V: 'static,
    T: Send + 'static,
{
    let work = cx.background_executor().spawn(async move {
        let connection = profile.connect()?;
        let data = load(&connection);
        Ok::<_, ProfileError>((connection, data))
    });
    cx.spawn(async move |this, cx| {
        let read = work.await;
        let _ = this.update(cx, |section, cx| {
            apply(section, read, cx);
            cx.notify();
        });
    })
    .detach();
}

/// Connect to the service of the profile `profile_id` as it runs now, by
/// [`entry_anew`]. Blocks; call off the UI thread.
fn connect_anew(
    client: &Client,
    profile_id: &str,
    expected: Option<&Identity>,
) -> Result<Connection, ProfileError> {
    let entry = entry_anew(client, profile_id, expected).map_err(|unread| unread.error)?;
    entry.connect()
}

/// Why the entry of a profile is none to connect to.
struct NoEntry {
    error: ProfileError,
    /// Core serves the profile no more for want of Pro.
    locked: bool,
}

impl From<ProfileError> for NoEntry {
    fn from(error: ProfileError) -> Self {
        let locked = false;
        Self { error, locked }
    }
}

/// The entry of the profile `profile_id` as it runs now. Each start of its service
/// is another instance, which a connection has to name, so it is read anew; it has
/// to be of the `expected` profile and machine still. Blocks; call off the UI thread.
fn entry_anew(
    client: &Client,
    profile_id: &str,
    expected: Option<&Identity>,
) -> Result<Profile, NoEntry> {
    let fresh = client
        .show(profile_id, &|| true)
        .map_err(|error| match error {
            crate::profiles::Error::Profile(error) => error,
            _ => ProfileError::Unavailable,
        })?;
    // One that isn't served now has no identity to compare: it is not ready.
    let locked = fresh.item().state == State::Locked;
    if let Some(expected) = expected
        && fresh
            .expected_identity()
            .map_err(|error| NoEntry { error, locked })?
            != *expected
    {
        return Err(ProfileError::BindingMismatch.into());
    }
    Ok(fresh)
}

/// What each of a profile's machines goes by on its page, by ID: its name,
/// with the start of its ID where another machine has the same name.
fn machine_names(entries: &[MachineEntry]) -> BTreeMap<String, String> {
    use crate::desktop::agent_groups::machine_display_name;
    let named: Vec<_> = entries
        .iter()
        .map(|entry| &entry.machine)
        .map(|machine| {
            (
                &machine.id,
                machine_display_name(&machine.name, &machine.id),
            )
        })
        .collect();
    named
        .iter()
        .map(|(id, name)| {
            let alone = named.iter().filter(|(_, other)| other == name).count() == 1;
            let shown = if alone {
                name.clone()
            } else {
                format!("{name} \u{b7} {}", machine_display_name("", id))
            };
            ((*id).clone(), shown)
        })
        .collect()
}

/// The ID of the machine that the roster names as the home; none while its list of
/// the machines wasn't read.
fn named_home(agents: &LiveAgents) -> Option<String> {
    let (machines, _) = agents.machines();
    let mut machines = machines.into_iter();
    let home = machines.find(|machine| machine.home == Some(true))?;
    Some(home.id)
}

/// Why the profile couldn't be connected to: its socket serves another
/// profile now, which starting it won't change, its home moves, or it isn't running.
fn unconnected(error: ProfileError, unreachable: &'static str) -> String {
    match error {
        ProfileError::BindingRequired
        | ProfileError::BindingMismatch
        | ProfileError::Unsupported => secrets::CHANGED.into(),
        ProfileError::Outdated(_) | ProfileError::VersionUnknown => {
            crate::desktop::profile_picker::message(&crate::profiles::Error::Profile(error))
                .to_string()
        }
        error => error.home_unread().unwrap_or(unreachable).into(),
    }
}

/// Each CLI's sign-in readiness on the profile's local machine, as
/// [`read_machine_accounts`] reads it. Runs on an I/O worker.
fn read_accounts(connection: &Connection, ids: Vec<String>) -> Accounts {
    let machine = connection.identity().installation_id.clone();
    read_machine_accounts(connection, &machine, ids)
}

/// Each CLI's sign-in readiness on a machine, and the machine's accounts it
/// was read from: none when the read failed.
type Accounts = (
    Vec<(String, Authentication)>,
    Option<agent_interface_roster::profiles::runtime_accounts::Snapshot>,
);

/// Each CLI's sign-in readiness on the profile's machine `machine`, this
/// one or another: the state of the default managed account an unpinned
/// launch uses there, from its `/api/runtime-accounts`. A read that fails,
/// or an incompatible schema, leaves each `Unavailable`. Runs on an I/O
/// worker.
fn read_machine_accounts(connection: &Connection, machine: &str, ids: Vec<String>) -> Accounts {
    use agent_interface_roster::profiles::runtime_accounts::{Pool, QuotaState};
    fn pool_authentication(pool: &Pool) -> Authentication {
        let active_id = pool.default_account_id.as_deref();
        let active = active_id
            .and_then(|id| pool.items.iter().find(|account| account.id == id))
            .or_else(|| {
                active_id
                    .is_none()
                    .then(|| pool.items.iter().find(|account| account.is_default))
                    .flatten()
            });
        if let Some(account) = active {
            return if account.quota.state != QuotaState::SignedOut {
                Authentication::Authenticated
            } else {
                Authentication::NotAuthenticated
            };
        }
        if !pool.items.is_empty() || pool.capabilities.sign_in {
            Authentication::NotAuthenticated
        } else {
            Authentication::Unavailable
        }
    }

    let snapshot = connection.runtime_accounts(machine, None).ok();
    let read = ids
        .into_iter()
        .map(|id| {
            let status = snapshot
                .iter()
                .flat_map(|snapshot| &snapshot.runtimes)
                .find(|pool| pool.runtime == id)
                .map_or(Authentication::Unavailable, pool_authentication);
            (id, status)
        })
        .collect();
    (read, snapshot)
}

pub(super) struct Back;

/// A session setup leaves waiting for the person, to open in a workspace.
#[derive(Clone)]
pub(super) enum Open {
    Agent {
        profile_id: String,
        name: String,
    },
    SignIn {
        profile_id: String,
    },
    /// A profile shell to show, by its session on the profile's tmux server.
    Shell {
        profile_id: String,
        session: String,
    },
}

#[derive(Default)]
struct Ticket(Arc<AtomicBool>);
impl Ticket {
    fn begin(&mut self) -> Arc<AtomicBool> {
        self.0.store(false, Ordering::Release);
        self.0 = Arc::new(AtomicBool::new(true));
        self.0.clone()
    }
    fn accepts(&self, ticket: &Arc<AtomicBool>) -> bool {
        Arc::ptr_eq(&self.0, ticket) && ticket.load(Ordering::Acquire)
    }
    fn cancel(&self) {
        self.0.store(false, Ordering::Release);
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        self.cancel();
    }
}

enum Page {
    Loading,
    Detail(Profile),
    History {
        ids: Vec<String>,
        offset: usize,
        rows: Vec<(String, Result<Snapshot, controller::Error>)>,
    },
    Operation {
        key: String,
        snapshot: Option<Snapshot>,
    },
}

pub(super) struct ShowConnections(pub String, pub String);
/// Show Usage for a profile, by ID and name.
#[derive(Clone)]
pub(super) struct ShowUsage(pub String, pub String, pub super::views::UsageTab);
/// Show the guide that starts the first agent of the profile with this ID.
pub(super) struct StartOrchestrator(pub String);
const LEAVE_HISTORY_POLL: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq, Eq)]
struct LeaveRow {
    operation_id: String,
    profile_id: String,
    profile_name: String,
    membership_generation: String,
    machine_id: Option<String>,
    state: LeaveOutcome,
    retained: bool,
}

enum LeaveDetail {
    Checking,
    Found(LeaveResult),
    NotKnown,
    Error(String),
}

#[derive(Default)]
struct LeaveHistoryState {
    sequence: u64,
    loading: bool,
    entries: Option<Vec<LeaveHistoryEntry>>,
    /// Retained rows snapshotted from `UnansweredLeaves` so a retained-only row
    /// stays visible with its resolved status or 404 until the next refresh.
    retained_rows: Vec<LeaveRow>,
    error: Option<String>,
    details: HashMap<String, LeaveDetail>,
    poll_cursor: usize,
    _poll: Option<gpui::Task<()>>,
}

pub(super) struct Management {
    peer_identity: Option<PeerIdentity>,
    copied_peer_id: bool,
    client: Option<Client>,
    /// The one profile this page is for; unfinished creates can lack a profile ID.
    profile_id: Option<String>,
    directory: Option<PathBuf>,
    setup: Option<(gpui::Entity<setup::Pane>, gpui::Subscription)>,
    /// What scrolls the page, which is Settings', and where the page was in it when
    /// `setup` took its place.
    scroll: gpui::ScrollHandle,
    place: gpui::Point<gpui::Pixels>,
    /// Where to scroll to as this is drawn next, and not before: Settings has other
    /// pages in the same box, and one of them may show now.
    scroll_to: Option<gpui::Point<gpui::Pixels>>,
    choices: Option<(gpui::Entity<choices::Form>, gpui::Subscription)>,
    /// The profile's agents, read while this page is open, and its redraw once
    /// they changed.
    agents: Option<(LiveAgents, gpui::Subscription)>,
    /// A shell in a profile on the Rust service, with Git's commands to run there.
    sign_in: Option<(gpui::Entity<sign_in::Pane>, gpui::Subscription)>,
    /// The secrets of a profile on the Rust service.
    secrets: Option<gpui::Entity<secrets::Section>>,
    /// The profile's machines, and adding one.
    machines: Option<gpui::Entity<machines::Section>>,
    /// The profile's workspace root, and where its new terminals start.
    terminals: Option<gpui::Entity<terminals::Section>>,
    /// Pending and kept profile leaves read from local `service.sock`, available
    /// on `Page::History` even after the last profile is gone.
    leave_history: LeaveHistoryState,
    controller: Option<Arc<Controller>>,
    page: Page,
    ticket: Ticket,
    busy: bool,
    error: Option<controller::Error>,
    /// The ⋯ menu is open.
    more: bool,
    /// That menu, which Tab stays in while it is open.
    menu: gpui::FocusHandle,
    /// The button that opens it, which has the keys again once Escape closes it.
    more_button: Option<gpui::FocusHandle>,
    pub focus: FocusHandle,
}
impl EventEmitter<Back> for Management {}
impl EventEmitter<ShowConnections> for Management {}
impl EventEmitter<ShowUsage> for Management {}
impl EventEmitter<StartOrchestrator> for Management {}
impl EventEmitter<Open> for Management {}
impl Management {
    pub fn new(
        client: Option<Client>,
        directory: Option<PathBuf>,
        profile: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut pane = Self {
            peer_identity: None,
            copied_peer_id: false,
            client: client.clone(),
            profile_id: profile.clone(),
            directory: None,
            setup: None,
            scroll: gpui::ScrollHandle::new(),
            place: gpui::Point::default(),
            scroll_to: None,
            choices: None,
            agents: None,
            sign_in: None,
            secrets: None,
            machines: None,
            terminals: None,
            leave_history: LeaveHistoryState::default(),
            controller: None,
            page: Page::Loading,
            ticket: Ticket::default(),
            busy: true,
            error: None,
            more: false,
            menu: cx.focus_handle(),
            more_button: None,
            focus: cx.focus_handle(),
        };
        let ticket = pane.ticket.begin();
        let worker = ticket.clone();
        let work = cx
            .background_executor()
            .spawn(async move { open_management(client, directory, profile, &worker) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |pane, cx| {
                if !pane.ticket.accepts(&ticket) {
                    return;
                }
                pane.busy = false;
                match result {
                    Ok(opened) => {
                        pane.directory = Some(opened.directory);
                        pane.controller = opened.controller;
                        pane.complete(opened.page);
                        pane.served_panes(cx);
                        if pane.shows_leave_history() {
                            pane.refresh_leave_history(cx);
                        }
                    }
                    Err(error) => {
                        pane.error = Some(error);
                        if pane.shows_leave_history() {
                            pane.refresh_leave_history(cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.observe_global::<machines::UnansweredLeaves>(|pane, cx| {
            if pane.shows_leave_history() {
                pane.schedule_leave_history_poll(cx);
                cx.notify();
            }
        })
        .detach();
        pane
    }

    /// A profile's Sign-in and Secrets panes, which only a serving profile has.
    fn served_panes(&mut self, cx: &mut Context<Self>) {
        self.peer_identity = None;
        self.copied_peer_id = false;
        self.agents = None;
        let Page::Detail(profile) = &self.page else {
            return;
        };
        if !has_served_panes(profile.item()) {
            return;
        }
        let peer_profile = profile.clone();
        let identity = peer_profile.item().profile_id.clone();
        let work = cx
            .background_executor()
            .spawn(async move { peer_profile.connect() });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |pane, cx| {
                if !matches!(&pane.page,Page::Detail(p) if p.item().profile_id==identity) {
                    return;
                }
                if let Ok(connection) = result {
                    pane.connected(connection, cx);
                }
            });
        })
        .detach();
        let pane = cx.new(|_| sign_in::Pane::new(self.client.clone(), profile.clone()));
        let subscription = cx.subscribe(&pane, |_, _, open: &Open, cx| cx.emit(open.clone()));
        self.sign_in = Some((pane, subscription));
        let machines = profile.clone();
        let client = self.client.clone();
        let machines = cx.new(|cx| machines::Section::with_client(machines, client, cx));
        let terminals = profile.clone();
        let terminals = cx.new(|cx| terminals::Section::new(terminals, cx));
        // Each shows the profile's machines and their folders: what one
        // reads or changes reaches the other.
        cx.subscribe(&machines, |pane, _, listed: &machines::Listed, cx| {
            if let Some(section) = &pane.terminals {
                section.update(cx, |section, cx| section.reload(listed, cx));
            }
            pane.connected(listed.connection.clone(), cx);
        })
        .detach();
        cx.subscribe(&terminals, |pane, _, folders: &terminals::Folders, cx| {
            if let Some(section) = &pane.machines {
                section.update(cx, |section, cx| section.folders_changed(&folders.0, cx));
            }
        })
        .detach();
        (self.machines, self.terminals) = (Some(machines), Some(terminals));
        let profile = profile.clone();
        // The gate reports a mode's missing credential on its secret, and
        // who agents act as is changed in Access.
        self.secrets = Some(cx.new(|cx| secrets::Section::new(profile, cx).following_github()));
    }

    /// The profile answers on `connection`: start what the page has no connection
    /// for yet. One opened while the profile's home moves could start nothing, and
    /// Machines, which connects anew by itself, brings it afterwards.
    fn connected(&mut self, connection: Connection, cx: &mut Context<Self>) {
        let id = &connection.identity().profile_id;
        if !matches!(&self.page, Page::Detail(p) if p.item().profile_id == *id) {
            return;
        }
        if let Some(secrets) = &self.secrets {
            secrets.update(cx, |section, cx| section.connected(&connection, cx));
        }
        if self.peer_identity.is_some() {
            return;
        }
        let inbox = super::peer_inbox::Inbox::shared(&connection, cx);
        let mut id = None;
        show_peer_id(&mut id, inbox.read(cx).summary.as_deref());
        let observing = cx.observe(&inbox, |pane, inbox, cx| {
            if let Some(identity) = &mut pane.peer_identity
                && show_peer_id(&mut identity.id, inbox.read(cx).summary.as_deref())
            {
                cx.notify();
            }
        });
        self.peer_identity = Some(PeerIdentity {
            profile_id: inbox.read(cx).profile_id().to_owned(),
            id,
            _inbox: inbox,
            _observing: observing,
        });
        self.agents = agent_status::start_bound(connection, cx).map(|agents| {
            let (read, mut drawn) = (agents.clone(), agents.revision());
            let (mut away, mut home) = (false, named_home(&agents));
            let observing = cx.observe_global::<agent_status::Sources>(move |pane, cx| {
                let now = read.revision();
                if std::mem::replace(&mut drawn, now) != now {
                    // Machines at rest doesn't ask for a move that another began. No
                    // read may have met its pause: then another home is named.
                    let known = std::mem::replace(&mut away, read.away().is_some());
                    let mut moves = away && !known;
                    if let Some(named) = named_home(&read)
                        && home.as_ref() != Some(&named)
                    {
                        moves |= home.replace(named).is_some();
                    }
                    if moves && let Some(machines) = &pane.machines {
                        machines.update(cx, |section, cx| section.home_moves(cx));
                    }
                    cx.notify();
                }
            });
            (agents, observing)
        });
        cx.notify();
    }

    fn complete(&mut self, result: Result<Page, controller::Error>) {
        self.busy = false;
        match result {
            Ok(page) => {
                self.page = page;
                self.peer_identity = None;
                self.copied_peer_id = false;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
    pub(super) fn leave(&mut self) {
        self.ticket.cancel();
        self.leave_history._poll = None;
    }
    /// Whether a change sent from one of the page's sections has not been
    /// answered yet: only the open page can say how it ended.
    pub(super) fn saving(&self, cx: &gpui::App) -> bool {
        self.machines
            .as_ref()
            .is_some_and(|section| section.read(cx).saving())
            || self
                .terminals
                .as_ref()
                .is_some_and(|section| section.read(cx).saving())
            || self
                .secrets
                .as_ref()
                .is_some_and(|section| section.read(cx).saving())
    }
    /// Whether closing the page would drop a form being filled in, a setup
    /// that hasn't finished, or the answer to a change already sent.
    pub(super) fn under_way(&self, cx: &gpui::App) -> bool {
        self.choices.is_some()
            || self.saving(cx)
            || self
                .setup
                .as_ref()
                .is_some_and(|(setup, _)| !setup.read(cx).finished())
    }
    /// Whether the menu at the profile's name can be opened: what it has leads to
    /// another page, and Add agent's form or a start holds this one.
    fn has_menu(&self) -> bool {
        !self.busy
            && self.choices.is_none()
            && self.setup.is_none()
            && matches!(self.page, Page::Detail(_))
    }
    /// That menu, while it is open.
    pub(super) fn open_menu(&self) -> Option<&gpui::FocusHandle> {
        let shown = self.more && self.has_menu();
        shown.then_some(&self.menu)
    }
    /// Close that menu, its button having the keys again.
    pub(super) fn close_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.more = false;
        window.focus(self.more_button.as_ref().unwrap_or(&self.focus), cx);
        cx.notify();
    }
    /// Leave the page, unless a change it sent is still to be answered.
    fn back(&mut self, cx: &mut Context<Self>) {
        if self.saving(cx) {
            return;
        }
        self.ticket.cancel();
        cx.emit(Back);
    }
    fn setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.setup.is_some() || self.choices.is_some() {
            return;
        }
        let Some(directory) = self.directory.clone() else {
            return;
        };
        let Some(client) = self.client.clone() else {
            self.error = Some(controller::Error::Client(
                crate::profiles::Error::Unavailable,
            ));
            cx.notify();
            return;
        };
        self.ticket.begin();
        let profile = self.profile_id.clone();
        let setup = cx.new(|cx| setup::Pane::new(client, directory, profile, cx));
        self.attach_setup(setup, None, window, cx);
    }
    /// Shown in what scrolls by `scroll`.
    pub(super) fn in_scroll(mut self, scroll: gpui::ScrollHandle) -> Self {
        self.scroll = scroll;
        self
    }
    /// Show `setup`. The `form` it was started from comes back, as it was
    /// filled in, when the person tries again.
    fn attach_setup(
        &mut self,
        setup: gpui::Entity<setup::Pane>,
        mut form: Option<(gpui::Entity<choices::Form>, gpui::Subscription)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&setup.read(cx).focus.clone(), cx);
        cx.subscribe(&setup, |_, _, open: &Open, cx| cx.emit(open.clone()))
            .detach();
        cx.subscribe_in(
            &setup,
            window,
            move |pane, _, _: &setup::Again, window, cx| {
                pane.leave_setup();
                pane.choices = form.take();
                if let Some((form, _)) = &pane.choices {
                    form.update(cx, |form, cx| form.reopen(cx));
                    window.focus(&form.read(cx).focus.clone(), cx);
                }
                cx.notify();
            },
        )
        .detach();
        let subscription = cx.subscribe_in(&setup, window, |pane, setup, _: &Back, window, cx| {
            if !pane
                .setup
                .as_ref()
                .is_some_and(|(active, _)| active == setup)
            {
                return;
            }
            pane.leave_setup();
            window.focus(&pane.focus, cx);
            cx.notify();
        });
        self.setup = Some((setup, subscription));
        self.place = self.scroll.offset();
        cx.notify();
    }
    /// The page is back, where it was.
    fn leave_setup(&mut self) {
        self.setup = None;
        self.scroll_to = Some(self.place);
    }
    fn choices(&mut self, expected: &Arc<AtomicBool>, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.setup.is_some()
            || self.choices.is_some()
            || !self.ticket.accepts(expected)
        {
            return;
        }
        let Page::Detail(profile) = &self.page else {
            return;
        };
        if profile.item().state != State::Ready {
            return;
        }
        let Some(directory) = self.directory.clone() else {
            return;
        };
        let profile = profile.clone();
        let Some(client) = self.client.clone() else {
            return;
        };
        self.ticket.begin();
        self.more = false;
        let form =
            cx.new(|cx| choices::Form::new(client, directory, profile, "Cancel", window, cx));
        form.update(cx, |form, cx| form.begin_sandbox(cx));
        window.focus(&form.read(cx).focus.clone(), cx);
        let subscription = cx.subscribe_in(
            &form,
            window,
            |pane, form, event: &choices::Event, window, cx| {
                if !pane
                    .choices
                    .as_ref()
                    .is_some_and(|(active, _)| active == form)
                {
                    return;
                }
                let setup = match event {
                    // Only a guide opens its own pane; this form adds agents.
                    choices::Event::Back | choices::Event::Opened(_) => None,
                    choices::Event::Recover => {
                        let Some(controller) = form.read(cx).controller() else {
                            return;
                        };
                        let profile = Some(form.read(cx).profile_id().to_owned());
                        Some(cx.new(|cx| setup::Pane::from_controller(controller, profile, cx)))
                    }
                    choices::Event::Submit => {
                        let Some(request) = form.update(cx, |form, _| form.take_served()) else {
                            return;
                        };
                        let sandbox = form.read(cx).sandbox();
                        Some(cx.new(|cx| {
                            let mut pane = setup::Pane::served(request, "Back", cx);
                            pane.keep_sandbox(sandbox, cx);
                            pane
                        }))
                    }
                };
                let form = pane.choices.take();
                if let Some(setup) = setup {
                    let form = form.filter(|_| matches!(event, choices::Event::Submit));
                    pane.attach_setup(setup, form, window, cx);
                } else {
                    window.focus(&pane.focus, cx);
                }
                cx.notify();
            },
        );
        self.choices = Some((form, subscription));
        cx.notify();
    }
    fn observe_operation(
        &mut self,
        ticket: Arc<AtomicBool>,
        work: gpui::Task<(
            Result<Snapshot, controller::Error>,
            Option<controller::Error>,
        )>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let (snapshot, error) = work.await;
            let _ = this.update(cx, |pane, cx| {
                if !pane.ticket.accepts(&ticket) {
                    return;
                }
                pane.busy = false;
                let Page::Operation {
                    key,
                    snapshot: current,
                } = &mut pane.page
                else {
                    return;
                };
                match snapshot {
                    Ok(snapshot) if snapshot.key == *key => {
                        *current = Some(snapshot);
                        pane.error = error;
                    }
                    Ok(_) => {
                        *current = None;
                        pane.error = Some(controller::Error::Invalid);
                    }
                    Err(failure) => {
                        *current = None;
                        pane.error = Some(error.unwrap_or(failure));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn recover(&mut self, command: Command, expected: &Arc<AtomicBool>, cx: &mut Context<Self>) {
        if self.busy
            || self.setup.is_some()
            || self.choices.is_some()
            || !self.ticket.accepts(expected)
        {
            return;
        }
        let Page::Operation { key, snapshot } = &self.page else {
            return;
        };
        let Some(controller) = self.controller.clone() else {
            return;
        };
        if !command.allowed(snapshot.as_ref()) {
            return;
        }
        let key = key.clone();
        self.busy = true;
        self.error = None;
        let ticket = self.ticket.begin();
        let worker = ticket.clone();
        let profile = self.profile_id.clone();
        let work = cx.background_executor().spawn(async move {
            command.run(
                &controller,
                &key,
                profile.as_deref(),
                &|| worker.load(Ordering::Acquire),
                super::onboarding::probe::profile_client,
            )
        });
        self.observe_operation(ticket, work, cx);
    }
    /// Forget the open record when it can't be read or belongs to an earlier
    /// installation; nothing is sent.
    fn forget(&mut self, expected: &Arc<AtomicBool>, cx: &mut Context<Self>) {
        if self.busy || !self.ticket.accepts(expected) {
            return;
        }
        let Page::Operation { key, snapshot } = &self.page else {
            return;
        };
        let Some(controller) = self.controller.clone() else {
            return;
        };
        let key = key.clone();
        let historical_revision = snapshot
            .as_ref()
            .filter(|snapshot| snapshot.historical)
            .map(|snapshot| snapshot.revision);
        self.busy = true;
        self.error = None;
        let ticket = self.ticket.begin();
        let work = cx.background_executor().spawn(async move {
            match historical_revision {
                Some(revision) => controller.forget_historical(&key, revision),
                None => controller.forget_unreadable(&key),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |pane, cx| {
                if !pane.ticket.accepts(&ticket) {
                    return;
                }
                pane.busy = false;
                match result {
                    Ok(()) => pane.history(0, false, cx),
                    Err(error) => pane.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    fn history(&mut self, offset: usize, retain_ids: bool, cx: &mut Context<Self>) {
        if self.busy || self.saving(cx) || self.setup.is_some() || self.choices.is_some() {
            return;
        }
        let Some(controller) = self.controller.clone() else {
            return;
        };
        let ids = match &self.page {
            Page::History { ids, .. } if retain_ids => Some(ids.clone()),
            _ => None,
        };
        self.busy = true;
        self.error = None;
        let ticket = self.ticket.begin();
        let worker = ticket.clone();
        let profile = self.profile_id.clone();
        let work = cx
            .background_executor()
            .spawn(async move { history(&controller, profile.as_deref(), ids, offset, &worker) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |pane, cx| {
                if pane.ticket.accepts(&ticket) {
                    pane.complete(result);
                    if matches!(pane.page, Page::History { .. }) {
                        pane.refresh_leave_history(cx);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
    /// Whether this view shows the machine-level Profile leaves section:
    /// always on `Page::History`, and also when `Saved requests` (`profile == None`)
    /// opened even if the local operations journal failed.
    fn shows_leave_history(&self) -> bool {
        matches!(self.page, Page::History { .. })
            || (self.profile_id.is_none() && matches!(self.page, Page::Loading) && !self.busy)
    }

    /// Snapshot currently retained `UnansweredLeaves` for this scope so rows
    /// stay visible through resolution (including 404) until the next refresh.
    fn snapshot_retained_leaves(&mut self, cx: &gpui::App) {
        self.leave_history.retained_rows = cx
            .try_global::<machines::UnansweredLeaves>()
            .map(|map| {
                map.0
                    .values()
                    .filter(|pending| {
                        self.profile_id
                            .as_deref()
                            .is_none_or(|id| pending.profile_id == id)
                    })
                    .map(|pending| LeaveRow {
                        operation_id: pending.operation_id.clone(),
                        profile_id: pending.profile_id.clone(),
                        profile_name: pending.profile_name.clone(),
                        membership_generation: pending.expected_membership_generation.clone(),
                        machine_id: Some(pending.machine_id.clone()),
                        state: LeaveOutcome::Unknown,
                        retained: true,
                    })
                    .collect()
            })
            .unwrap_or_default();
    }

    fn visible_leave_rows(&self, cx: &gpui::App) -> Vec<LeaveRow> {
        // Start with snapshotted retained rows + any newly added global retained
        // entries. On same operation_id, retained profile/generation/machine_id
        // always take precedence over a mismatched list entry.
        let mut retained_by_op: HashMap<&str, LeaveRow> = HashMap::new();
        for row in &self.leave_history.retained_rows {
            retained_by_op.insert(row.operation_id.as_str(), row.clone());
        }
        if let Some(global) = cx.try_global::<machines::UnansweredLeaves>() {
            for pending in global.0.values() {
                if self
                    .profile_id
                    .as_deref()
                    .is_some_and(|id| pending.profile_id != id)
                {
                    continue;
                }
                retained_by_op
                    .entry(pending.operation_id.as_str())
                    .or_insert_with(|| LeaveRow {
                        operation_id: pending.operation_id.clone(),
                        profile_id: pending.profile_id.clone(),
                        profile_name: pending.profile_name.clone(),
                        membership_generation: pending.expected_membership_generation.clone(),
                        machine_id: Some(pending.machine_id.clone()),
                        state: LeaveOutcome::Unknown,
                        retained: true,
                    });
            }
        }
        let mut rows: Vec<LeaveRow> = self
            .leave_history
            .entries
            .iter()
            .flatten()
            .filter(|entry| {
                self.profile_id
                    .as_deref()
                    .is_none_or(|id| entry.profile_id == id)
            })
            .map(|entry| {
                if let Some(retained) = retained_by_op.remove(entry.operation_id.as_str()) {
                    let state = if entry.profile_id == retained.profile_id
                        && entry.membership_generation == retained.membership_generation
                    {
                        entry.state.clone()
                    } else {
                        retained.state
                    };
                    LeaveRow { state, ..retained }
                } else {
                    LeaveRow {
                        operation_id: entry.operation_id.clone(),
                        profile_id: entry.profile_id.clone(),
                        profile_name: entry.profile_name.clone(),
                        membership_generation: entry.membership_generation.clone(),
                        machine_id: None,
                        state: entry.state.clone(),
                        retained: false,
                    }
                }
            })
            .collect();
        let mut extras: Vec<LeaveRow> = retained_by_op.into_values().collect();
        extras.sort_by(|a, b| a.operation_id.cmp(&b.operation_id));
        rows.extend(extras);
        rows
    }

    fn refresh_leave_history(&mut self, cx: &mut Context<Self>) {
        self.leave_history.sequence = self.leave_history.sequence.wrapping_add(1);
        let seq = self.leave_history.sequence;
        self.leave_history.details.clear();
        self.leave_history._poll = None;
        self.snapshot_retained_leaves(cx);
        let Some(service) = self.client.as_ref().and_then(Client::machine) else {
            self.leave_history.entries = None;
            self.leave_history.error = None;
            return;
        };
        self.leave_history.loading = true;
        self.leave_history.error = None;
        cx.notify();
        let work = cx
            .background_executor()
            .spawn(async move { service.leaves() });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |pane, cx| {
                if pane.leave_history.sequence != seq {
                    return;
                }
                pane.leave_history.loading = false;
                match result {
                    Ok(entries) => {
                        pane.leave_history.entries = Some(entries);
                        pane.leave_history.error = None;
                    }
                    Err(agent_interface_roster::profiles::machines::ActionError::Refused {
                        status: 404,
                        ..
                    }) => {
                        pane.leave_history.entries = None;
                        pane.leave_history.error = None;
                    }
                    Err(error) => {
                        pane.leave_history.entries = None;
                        pane.leave_history.error =
                            Some(machines::check_error(&error, "reading leave history"));
                    }
                }
                pane.schedule_leave_history_poll(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn is_leave_in_flight(&self, operation_id: &str, cx: &gpui::App) -> bool {
        cx.try_global::<machines::UnansweredLeaves>()
            .is_some_and(|map| {
                map.0
                    .values()
                    .any(|pending| pending.operation_id == operation_id && pending.in_flight)
            })
    }

    fn check_leave_history_row(&mut self, row: LeaveRow, cx: &mut Context<Self>) {
        // Never issue status GET while the Leave POST is still in flight; a
        // premature 404 would wrongly clear the pending receipt.
        if self.is_leave_in_flight(&row.operation_id, cx) {
            return;
        }
        if matches!(
            self.leave_history.details.get(&row.operation_id),
            Some(LeaveDetail::Checking)
        ) {
            return;
        }
        let Some(service) = self.client.as_ref().and_then(Client::machine) else {
            return;
        };
        let seq = self.leave_history.sequence;
        let op = row.operation_id.clone();
        self.leave_history
            .details
            .insert(op.clone(), LeaveDetail::Checking);
        cx.notify();
        let query_op = op.clone();
        let work = crate::desktop::profile_reads::by_id(
            cx.background_executor(),
            &row.profile_id,
            move || service.leave_status(&query_op),
        );
        cx.spawn(async move |this, cx| {
            let result = work.await.unwrap_or(Err(agent_interface_roster::profiles::machines::ActionError::Unavailable));
            let _ = this.update(cx, |pane, cx| {
                if pane.leave_history.sequence != seq {
                    return;
                }
                let detail = match result {
                    Ok(LeaveLookup::Found(found)) => {
                        let matches_identity = found.profile_id == row.profile_id
                            && found.membership_generation == row.membership_generation
                            && row
                                .machine_id
                                .as_deref()
                                .is_none_or(|expected| expected == found.machine_id);
                        if !matches_identity {
                            LeaveDetail::Error(
                                "Leave status reply didn\u{2019}t match the expected profile or membership."
                                    .into(),
                            )
                        } else {
                            if let Some(entries) = &mut pane.leave_history.entries
                                && let Some(listed) = entries.iter_mut().find(|entry| {
                                    entry.operation_id == row.operation_id
                                        && entry.profile_id == found.profile_id
                                        && entry.membership_generation
                                            == found.membership_generation
                                })
                            {
                                listed.state = found.outcome.clone();
                            }
                            if matches!(
                                found.outcome,
                                LeaveOutcome::LeftHomeAcknowledged
                                    | LeaveOutcome::LeftHomePending
                                    | LeaveOutcome::PartialStop
                            ) {
                                machines::settle_pending_leave(
                                    cx,
                                    &row.profile_id,
                                    &row.operation_id,
                                );
                            }
                            LeaveDetail::Found(found)
                        }
                    }
                    Ok(LeaveLookup::NotKnown) => {
                        machines::settle_pending_leave(cx, &row.profile_id, &row.operation_id);
                        LeaveDetail::NotKnown
                    }
                    Err(error) => {
                        LeaveDetail::Error(machines::check_error(&error, "checking leave status"))
                    }
                };
                pane.leave_history.details.insert(op, detail);
                pane.schedule_leave_history_poll(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Rotate polling across all unresolved leave operations (unknown,
    /// unrecognized, retained, or transient errors on unresolved rows) while
    /// the history view stays visible, without age expiry.
    fn schedule_leave_history_poll(&mut self, cx: &mut Context<Self>) {
        if !self.shows_leave_history() {
            self.leave_history._poll = None;
            return;
        }
        let unresolved: Vec<LeaveRow> = self
            .visible_leave_rows(cx)
            .into_iter()
            .filter(|row| {
                if self.is_leave_in_flight(&row.operation_id, cx) {
                    return false;
                }
                let row_unknown = row.retained
                    || matches!(row.state, LeaveOutcome::Unknown | LeaveOutcome::Other(_));
                match self.leave_history.details.get(&row.operation_id) {
                    Some(LeaveDetail::Found(found)) => matches!(
                        found.outcome,
                        LeaveOutcome::Unknown | LeaveOutcome::Other(_)
                    ),
                    Some(LeaveDetail::NotKnown | LeaveDetail::Checking) => false,
                    Some(LeaveDetail::Error(_)) => row_unknown,
                    None => row_unknown,
                }
            })
            .collect();
        if unresolved.is_empty() {
            self.leave_history._poll = None;
            return;
        }
        if self.leave_history._poll.is_some() {
            return;
        }
        let index = self.leave_history.poll_cursor % unresolved.len();
        self.leave_history.poll_cursor = self.leave_history.poll_cursor.wrapping_add(1);
        let row = unresolved[index].clone();
        let seq = self.leave_history.sequence;
        self.leave_history._poll = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LEAVE_HISTORY_POLL).await;
            let _ = this.update(cx, |pane, cx| {
                pane.leave_history._poll = None;
                if pane.shows_leave_history() && pane.leave_history.sequence == seq {
                    pane.check_leave_history_row(row, cx);
                }
            });
        }));
    }

    fn render_leave_history(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let (t, c) = (tokens(), colors());
        let meta =
            |text: SharedString| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
        let mut section = div()
            .pt(px(t.space.s12))
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(ui::group_title(
                        "Profile leaves",
                        "Pending and kept leave records on this machine.",
                    ))
                    .when(self.client.is_some(), |row| {
                        row.child(
                            ui::button("leave-history-refresh", "Refresh", ui::Button::Secondary)
                                .when(self.leave_history.loading, |el| el.opacity(0.5))
                                .on_click(
                                    cx.listener(|pane, _, _, cx| pane.refresh_leave_history(cx)),
                                ),
                        )
                    }),
            );
        if self.leave_history.loading {
            section = section.child(ui::group_note("Reading leave history…"));
        } else if let Some(err) = &self.leave_history.error {
            section = section.child(
                ui::text(div().text_color(c.attention_text), &t.text.meta).child(err.clone()),
            );
        }
        let rows = self.visible_leave_rows(cx);
        if rows.is_empty() {
            if !self.leave_history.loading && self.leave_history.entries.is_some() {
                section = section.child(ui::group_note("No profile leaves recorded."));
            }
        } else {
            let mut leaves_card = ui::group_card();
            for (index, row) in rows.iter().enumerate() {
                let label = if row.profile_name.trim().is_empty() {
                    row.profile_id.clone()
                } else {
                    row.profile_name.clone()
                };
                let in_flight = self.is_leave_in_flight(&row.operation_id, cx);
                let detail = self.leave_history.details.get(&row.operation_id);
                let status_text = if in_flight {
                    "Leaving in progress…".into()
                } else {
                    match detail {
                        Some(LeaveDetail::Checking) => "Checking status…".into(),
                        Some(LeaveDetail::Found(found)) => {
                            let mut text = format!(
                                "{} · {}",
                                machines::leave_outcome_label(&found.outcome),
                                machines::leave_sync_label(&found.sync),
                            );
                            if !found.remaining_agents.is_empty() {
                                text.push_str(&format!(
                                    " Still running: {}.",
                                    found.remaining_agents.join(", ")
                                ));
                            }
                            text
                        }
                        Some(LeaveDetail::NotKnown) => {
                            "No longer known by Agent Interface Core.".into()
                        }
                        Some(LeaveDetail::Error(err)) => err.clone(),
                        None => machines::leave_outcome_label(&row.state),
                    }
                };
                let check_row = row.clone();
                leaves_card = leaves_card.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(t.space.s10))
                        .min_h(px(t.size.group_row))
                        .px(px(t.space.s14))
                        .py(px(t.space.s6))
                        .when(index > 0, |el| {
                            el.border_t(px(t.size.hairline)).border_color(c.line)
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(120.))
                                .flex()
                                .flex_col()
                                .gap(px(t.space.s2))
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .text_color(c.text)
                                        .child(label),
                                )
                                .child(meta(status_text.into()).min_w_0()),
                        )
                        .when(!in_flight, |el| {
                            el.child(
                                ui::text_action(
                                    format!("leave-history-check-{index}"),
                                    "Check status",
                                )
                                .on_click(cx.listener(
                                    move |pane, _, _, cx| {
                                        pane.check_leave_history_row(check_row.clone(), cx)
                                    },
                                )),
                            )
                        }),
                );
            }
            section = section.child(leaves_card);
        }
        section.into_any_element()
    }

    fn open_record(&mut self, key: &str, expected: &Arc<AtomicBool>, cx: &mut Context<Self>) {
        if self.busy
            || self.setup.is_some()
            || self.choices.is_some()
            || !self.ticket.accepts(expected)
        {
            return;
        }
        let Page::History { rows, .. } = &self.page else {
            return;
        };
        if !rows.iter().any(|(id, _)| id == key) {
            return;
        }
        self.page = Page::Operation {
            key: key.into(),
            snapshot: None,
        };
        self.recover(Command::Read, expected, cx);
    }
}

#[derive(Clone, Copy)]
enum Command {
    Read,
    Submit,
    Retry,
}
impl Command {
    fn run(
        self,
        controller: &Controller,
        key: &str,
        profile: Option<&str>,
        live: &dyn Fn() -> bool,
        resolve: impl FnOnce() -> Option<Client>,
    ) -> (
        Result<Snapshot, controller::Error>,
        Option<controller::Error>,
    ) {
        let read = || {
            let current = controller.current_installation();
            scoped_record(controller, key, profile, current.as_deref())
        };
        let snapshot = read();
        if matches!(self, Self::Read) || snapshot.is_err() {
            return (snapshot, None);
        }
        let result = controller
            .ensure_provider(resolve)
            .and_then(|()| match self {
                Self::Submit => controller.submit(key, live),
                Self::Retry => controller.retry(key, live),
                Self::Read => unreachable!(),
            });
        (read(), result.err())
    }

    fn allowed(self, snapshot: Option<&Snapshot>) -> bool {
        if matches!(self, Self::Read) {
            return true;
        }
        snapshot.is_some_and(|snapshot| {
            !snapshot.historical
                && snapshot.terminal.is_none()
                && match self {
                    Self::Read => true,
                    Self::Submit => snapshot.phase == Phase::Prepared,
                    Self::Retry => snapshot.phase == Phase::Submitted,
                }
        })
    }
}
struct Opened {
    directory: PathBuf,
    controller: Option<Arc<Controller>>,
    page: Result<Page, controller::Error>,
}
fn open_management(
    client: Option<Client>,
    directory: Option<PathBuf>,
    profile: Option<String>,
    live: &AtomicBool,
) -> Result<Opened, controller::Error> {
    let directory = crate::library::location::library_directory(directory.as_deref())
        .map_err(|_| controller::Error::Storage(journal::Error::Unavailable))?;
    // Keep the resolved library location even if this independent journal is
    // unsafe. Setup recovery must still enforce and use its own journal checks.
    let controller = journal::Journal::open(&directory.join("profile-operations"))
        .map(|journal| Arc::new(Controller::for_history(journal, client.as_ref())))
        .map_err(controller::Error::Storage);
    let page = match &controller {
        Ok(controller) => match profile {
            Some(id) => client
                .as_ref()
                .ok_or(controller::Error::Client(
                    crate::profiles::Error::Unavailable,
                ))?
                .show(&id, &|| live.load(Ordering::Acquire))
                .map(Page::Detail)
                .map_err(controller::Error::Client),
            None => history(controller, None, None, 0, live),
        },
        Err(error) => Err(*error),
    };
    Ok(Opened {
        directory,
        controller: controller.ok(),
        page,
    })
}

fn history(
    controller: &Controller,
    profile: Option<&str>,
    ids: Option<Vec<String>>,
    offset: usize,
    live: &AtomicBool,
) -> Result<Page, controller::Error> {
    let cached = ids.is_some();
    let mut ids = match ids {
        Some(ids) => ids,
        None => controller.ids()?,
    };
    // Resolve the current Core installation once per history refresh so a
    // slow or stopped service never stalls once per journal record.
    let current_installation = controller.current_installation();
    // The requested offset belongs to the previously drawn list. Keep its
    // first surviving unseen row when a request before it changes scope.
    let mut removed_before = 0;
    if profile.is_some() {
        let mut kept = Vec::with_capacity(ids.len());
        for (position, key) in ids.into_iter().enumerate() {
            if !live.load(Ordering::Acquire) {
                return Err(controller::Error::Client(crate::profiles::Error::Cancelled));
            }
            let keep = !matches!(
                scoped_record(controller, &key, profile, current_installation.as_deref()),
                Err(controller::Error::Missing)
            );
            if cached && !keep && position < offset {
                removed_before += 1;
            }
            if keep {
                kept.push(key);
            }
        }
        ids = kept;
    }
    let offset = offset.saturating_sub(removed_before);
    let offset = if offset >= ids.len() {
        ids.len().saturating_sub(1) / PAGE_SIZE * PAGE_SIZE
    } else {
        offset
    };
    let mut rows = Vec::new();
    for key in ids.iter().skip(offset).take(PAGE_SIZE) {
        if !live.load(Ordering::Acquire) {
            return Err(controller::Error::Client(crate::profiles::Error::Cancelled));
        }
        let record = scoped_record(controller, key, profile, current_installation.as_deref());
        if !matches!(record, Err(controller::Error::Missing)) {
            rows.push((key.clone(), record));
        }
    }
    Ok(Page::History { ids, offset, rows })
}
fn scoped_record(
    controller: &Controller,
    key: &str,
    profile: Option<&str>,
    current_installation: Option<&str>,
) -> Result<Snapshot, controller::Error> {
    let saved = controller.read_in(key, current_installation)?;
    if profile.is_some_and(|id| match &saved.identity {
        Some(identity) => identity.profile_id != id,
        None => saved.terminal.is_some(),
    }) {
        return Err(controller::Error::Missing);
    }
    Ok(saved)
}
fn status(snapshot: &Snapshot) -> &'static str {
    if snapshot.historical && snapshot.terminal.is_none() {
        return "Saved in an earlier installation";
    }
    match snapshot.terminal.as_ref().map(|receipt| receipt.status) {
        Some(Status::Succeeded) => "Succeeded",
        Some(Status::Failed) => "Failed",
        None if snapshot.phase == Phase::Prepared => "Prepared, not submitted",
        None => "Outcome not yet confirmed",
    }
}
/// The line under a profile's name. A failed profile shows the service's own
/// sentence, as given.
fn state_line(item: &Item) -> SharedString {
    match (&item.state, &item.reason) {
        (State::Failed, Some(reason)) => reason.clone().into(),
        (State::Failed, None) => "Creation didn't finish".into(),
        (State::Ready, _) => "Its own agents, skills and policies".into(),
        (State::Locked, _) => format!(
            "{} Settings › Pro shows what you can do.",
            agent_interface_roster::pro::Feature::InactiveProfile.needs_pro()
        )
        .into(),
    }
}

/// Only a profile the service serves has Sign-in, a shell and Secrets.
fn has_served_panes(item: &Item) -> bool {
    item.state == State::Ready
}

/// Whether a saved record can't be read, so it can only be forgotten.
fn unreadable(error: controller::Error) -> bool {
    matches!(
        error,
        controller::Error::Invalid
            | controller::Error::Storage(journal::Error::Invalid | journal::Error::TooLarge)
    )
}

fn message(error: controller::Error) -> &'static str {
    use controller::Error::*;
    match error {
        Missing => "This operation record is missing. No request was sent by this read.",
        Invalid | Storage(journal::Error::Invalid) => {
            "This saved request could not be read. Forget it to continue."
        }
        WrongPhase | Completed => "The operation changed. Reload its saved state.",
        Historical => {
            "This saved request came from an earlier installation and cannot be sent again here. Forget it when you no longer need the record."
        }
        Client(_) => {
            "The service's answer could not be confirmed. Keep this request and try the same request again."
        }
        Storage(journal::Error::Unsafe) => "Operation storage is not private or safe to use.",
        Storage(journal::Error::Busy | journal::Error::Conflict) => {
            "Another operation update won. Reload the saved state."
        }
        // Too large to read, or too large to save: both can be forgotten.
        Storage(journal::Error::TooLarge) => {
            "This saved request is too large, or request storage is full. Forget it, or other requests, to continue."
        }
        Storage(_) => "Operation storage could not be confirmed. Reload before retrying.",
    }
}

impl Render for Management {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(place) = self.scroll_to.take() {
            self.scroll.set_offset(place);
        }
        if let Some((setup, _)) = &self.setup {
            return div()
                .id("profile-management-setup")
                .size_full()
                .child(setup.clone());
        }
        let (t, c) = (tokens(), colors());
        let ticket = self.ticket.0.clone();
        let meta =
            |text: SharedString| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
        let mut body = div().flex().flex_col().gap(px(t.space.s8)).child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    ui::back_button("management-back", "Profiles")
                        .on_click(cx.listener(|pane, _, _, cx| pane.back(cx))),
                )
                .when(self.saving(cx), |row| {
                    row.child(meta("Waiting for the change to finish…".into()))
                }),
        );
        match &self.page {
            Page::Loading if self.busy => body = body.child(meta("Opening…".into())),
            Page::Loading => {
                if self.shows_leave_history() {
                    body = body.child(ui::group_title(
                        "Saved requests",
                        "Requests to create a profile. Unfinished requests can have no assigned profile yet.",
                    ));
                }
            }
            Page::Detail(profile) => {
                let item = profile.item();
                let ready = item.state == State::Ready && !self.busy;
                self.more_button = ui::button_focus("management-more");
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s12))
                        .py(px(t.space.s8))
                        .child(ui::profile_mark(&item.display_name, t.size.slot))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    ui::text(div().text_color(c.text), &t.text.group_title)
                                        .child(item.display_name.clone()),
                                )
                                .child(meta(state_line(item)))
                                .children(
                                    super::profile_picker::whose_accounts(item.accounts)
                                        .map(|words| meta(words.into())),
                                ),
                        )
                        .child({
                            let ready = self.has_menu();
                            ui::icon_button_if(ready, "management-more", "ellipsis").when(
                                ready,
                                |button| {
                                    button.on_click(cx.listener(|pane, _, _, cx| {
                                        pane.more = !pane.more;
                                        cx.notify();
                                    }))
                                },
                            )
                        }),
                );
                if self.open_menu().is_some() {
                    let mut menu = ui::menu();
                    let idle = !self.saving(cx);
                    if self.controller.is_some() {
                        menu = menu.child(
                            // The page stays while a change it sent isn't answered.
                            ui::menu_item_if(
                                idle,
                                "management-history",
                                None,
                                "Saved requests",
                                None,
                            )
                            .when(!idle, |item| item.text_color(c.faint))
                            .when(idle, |item| {
                                item.on_click(cx.listener(|pane, _, _, cx| {
                                    pane.more = false;
                                    pane.history(0, false, cx)
                                }))
                            }),
                        );
                    }
                    if self.directory.is_some() {
                        menu = menu.child(
                            ui::menu_item("saved-setup", None, "Earlier agent setups", None)
                                .on_click(cx.listener(|pane, _, window, cx| {
                                    pane.more = false;
                                    pane.setup(window, cx)
                                })),
                        );
                    }
                    body = body.child(
                        div()
                            .flex()
                            .justify_end()
                            .track_focus(&self.menu)
                            .child(menu),
                    );
                }
                if let Some(section) = &self.machines {
                    body = body.child(section.clone());
                }
                if let Some(section) = &self.terminals {
                    body = body.child(section.clone());
                }
                if let Some(section) = &self.secrets {
                    body = body.child(section.clone());
                }
                if let Some((pane, _)) = &self.sign_in {
                    body = body.child(pane.clone());
                }
                if has_served_panes(item) {
                    let (id, name) = (item.profile_id.clone(), item.display_name.clone());
                    let accounts =
                        ShowUsage(id.clone(), name.clone(), super::views::UsageTab::Accounts);
                    let agents = ShowUsage(id, name, super::views::UsageTab::Agents);
                    let actions = div()
                        .flex()
                        .flex_wrap()
                        .gap(px(t.space.s8))
                        .child(
                            ui::button("open-profile-usage", "Open Usage", ui::Button::Secondary)
                                .on_click(
                                    cx.listener(move |_, _, _, cx| cx.emit(accounts.clone())),
                                ),
                        )
                        .child(
                            ui::button(
                                "assign-profile-accounts",
                                "Assign accounts",
                                ui::Button::Secondary,
                            )
                            .on_click(cx.listener(move |_, _, _, cx| cx.emit(agents.clone()))),
                        );
                    let help = "Set a default for each CLI on each machine. Assign or clear a fixed account for an agent. Swarm members can inherit the account of the agent that started the swarm.";
                    body = body.child(ui::group_title("CLI accounts", "")).child(
                        ui::group_card().child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(t.space.s8))
                                .py(px(t.space.s8))
                                .px(px(t.space.s14))
                                .child(meta(help.into()))
                                .child(actions),
                        ),
                    );
                }
                if ready {
                    let expected = ticket.clone();
                    let agents = self.agents.as_ref();
                    let start = agents
                        .is_some_and(|(agents, _)| agents.none_registered())
                        .then(|| item.profile_id.clone());
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(ui::group_title("Agents", ""))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(t.space.s8))
                                    .children(start.map(|id| {
                                        ui::start_orchestrator(ui::Button::Secondary).on_click(
                                            cx.listener(move |_, _, _, cx| {
                                                cx.emit(StartOrchestrator(id.clone()))
                                            }),
                                        )
                                    }))
                                    .child(
                                        ui::button(
                                            "new-agent-setup",
                                            "Add agent",
                                            ui::Button::Secondary,
                                        )
                                        .debug_selector(|| "new-agent-setup".into())
                                        .on_click(
                                            cx.listener(move |pane, _, window, cx| {
                                                pane.choices(&expected, window, cx)
                                            }),
                                        ),
                                    ),
                            ),
                    );
                    if let Some((form, _)) = &self.choices {
                        body = body.child(form.clone());
                    }
                }
                if ready {
                    let id = item.profile_id.clone();
                    let name = item.display_name.clone();
                    let mut section = div()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s6))
                        .child(ui::group_title(
                            "Connect with another profile",
                            "This ID lets another profile ask to connect with this one. It is not a join code: a computer joins with one from Machines.",
                        ));
                    if let Some(shareable) = self
                        .peer_identity
                        .as_ref()
                        .filter(|identity| identity.profile_id == item.profile_id)
                        .and_then(|identity| identity.id.clone())
                    {
                        section = section.child(ui::mono(shareable.clone())).child(
                            ui::button(
                                "copy-profile-peer-id",
                                if self.copied_peer_id {
                                    "Copied"
                                } else {
                                    "Copy ID"
                                },
                                ui::Button::Secondary,
                            )
                            .on_click(cx.listener(
                                move |p, _, _, cx| {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        shareable.clone(),
                                    ));
                                    p.copied_peer_id = true;
                                    cx.notify();
                                },
                            )),
                        );
                    } else {
                        section = section.child("Connection ID unavailable");
                    }
                    body = body.child(
                        section.child(
                            ui::button(
                                "open-profile-connections",
                                "Open connections",
                                ui::Button::Secondary,
                            )
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    cx.emit(ShowConnections(id.clone(), name.clone()))
                                },
                            )),
                        ),
                    );
                }
            }
            Page::Operation { snapshot, .. } => {
                let historical = snapshot.as_ref().is_some_and(|s| s.historical);
                body = body.child(ui::group_title(
                    snapshot.as_ref().map_or("Request", |_| "Create profile"),
                    if historical {
                        "Saved in an earlier installation. It cannot be sent again here; forget it when you no longer need the record."
                    } else {
                        "Leaving stops waiting for it. Try the same request again to finish it."
                    },
                ));
                if let Some(snapshot) = snapshot {
                    body = body
                        .child(meta(status(snapshot).into()))
                        .child(meta(format!("Request ID {}", snapshot.request_id).into()));
                }
                if !self.busy {
                    let mut row = div().flex().flex_wrap().gap(px(t.space.s8));
                    for (command, label) in [
                        (Command::Retry, "Try the same request again"),
                        (Command::Submit, "Send it"),
                        (Command::Read, "Reload"),
                    ] {
                        if command.allowed(snapshot.as_ref()) {
                            let ticket = ticket.clone();
                            row = row.child(
                                ui::button(label, label, ui::Button::Secondary).on_click(
                                    cx.listener(move |pane, _, _, cx| {
                                        pane.recover(command, &ticket, cx)
                                    }),
                                ),
                            );
                        }
                    }
                    // A record that can't be read or belongs to an earlier
                    // installation can be forgotten without running a command.
                    if historical || (snapshot.is_none() && self.error.is_some_and(unreadable)) {
                        let ticket = ticket.clone();
                        row = row.child(
                            ui::button(
                                "operation-forget",
                                "Forget this request",
                                ui::Button::Secondary,
                            )
                            .on_click(cx.listener(move |pane, _, _, cx| pane.forget(&ticket, cx))),
                        );
                    }
                    body = body.child(row);
                }
            }
            Page::History { ids, offset, rows } => {
                body = body.child(ui::group_title(
                    "Saved requests",
                    "Requests to create a profile. Unfinished requests can have no assigned profile yet.",
                ));
                if rows.is_empty() {
                    body = body.child(ui::group_note("No saved requests."));
                }
                let mut card = ui::group_card();
                for (index, (key, result)) in rows.iter().enumerate() {
                    let (label, detail) = match result {
                        Ok(snapshot) => (
                            snapshot
                                .display_name
                                .clone()
                                .unwrap_or_else(|| "Create profile".into()),
                            status(snapshot).to_owned(),
                        ),
                        Err(error) => (message(*error).to_owned(), String::new()),
                    };
                    let key = key.clone();
                    let ticket = ticket.clone();
                    card = card.child(
                        ui::group_row(
                            SharedString::from(format!("operation-{key}")),
                            index == 0,
                            None,
                            label,
                            detail,
                        )
                        .on_click(
                            cx.listener(move |pane, _, _, cx| pane.open_record(&key, &ticket, cx)),
                        ),
                    );
                }
                if !rows.is_empty() {
                    body = body.child(card);
                }
                if !self.busy {
                    let mut pages = div().flex().gap(px(t.space.s8));
                    for (offset, label) in [
                        (
                            (*offset > 0).then(|| offset.saturating_sub(PAGE_SIZE)),
                            "Previous",
                        ),
                        (
                            (offset + PAGE_SIZE < ids.len()).then_some(offset + PAGE_SIZE),
                            "Next",
                        ),
                    ] {
                        if let Some(offset) = offset {
                            pages = pages.child(
                                ui::button(label, label, ui::Button::Secondary).on_click(
                                    cx.listener(move |pane, _, _, cx| {
                                        pane.history(offset, true, cx)
                                    }),
                                ),
                            );
                        }
                    }
                    body = body.child(pages);
                }
            }
        }
        if self.busy && !matches!(self.page, Page::Loading) {
            body = body.child(meta("Working…".into()));
        }
        if let Some(error) = self.error {
            body = body.child(
                ui::text(div().text_color(c.attention_text), &t.text.meta).child(message(error)),
            );
        }
        if self.shows_leave_history() {
            body = body.child(self.render_leave_history(cx));
        }
        div()
            .id("profile-management-body")
            .size_full()
            .pb(px(t.space.s24))
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(|pane, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key != "escape" || pane.choices.is_some() {
                    return;
                }
                cx.stop_propagation();
                if crate::desktop::held::is_held(event) {
                    return;
                }
                if pane.open_menu().is_some() {
                    return pane.close_menu(window, cx);
                }
                // Escape closes an open folder or secret field, focused or
                // not, before it leaves the page; the page then takes focus
                // back, so the next Escape leaves.
                let detail = matches!(pane.page, Page::Detail(_));
                if detail
                    && let Some(section) = pane
                        .machines
                        .clone()
                        .filter(|section| section.read(cx).editing())
                {
                    section.update(cx, |section, cx| section.close_field(cx));
                    window.focus(&pane.focus, cx);
                    return;
                }
                let closed = match (pane.terminals.clone(), pane.secrets.clone()) {
                    (Some(section), _) if detail && section.read(cx).editing() => {
                        section.update(cx, |section, cx| section.close(cx));
                        !section.read(cx).editing()
                    }
                    (_, Some(section)) if detail && section.read(cx).editing() => {
                        section.update(cx, |section, cx| section.close(cx));
                        true
                    }
                    _ => return pane.back(cx),
                };
                if closed {
                    window.focus(&pane.focus, cx);
                }
            }))
            .child(body)
    }
}

/// A detail page's shared peer inbox and the connection ID it shows from
/// it, copied so that drawing never reads the inbox: a read while drawing
/// would redraw the window on each of the inbox's changes.
struct PeerIdentity {
    profile_id: String,
    id: Option<String>,
    _inbox: gpui::Entity<super::peer_inbox::Inbox>,
    _observing: gpui::Subscription,
}

/// Copy the connection ID `summary` shows into `shown`, and say whether it
/// changed.
fn show_peer_id(shown: &mut Option<String>, summary: Option<&super::peer_inbox::Summary>) -> bool {
    let id = summary.map(|s| s.overview.local_id.as_str());
    if shown.as_deref() == id {
        return false;
    }
    *shown = id.map(str::to_owned);
    true
}

#[cfg(test)]
mod tests;
