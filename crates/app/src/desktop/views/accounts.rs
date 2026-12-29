//! The Usage view's Accounts and Agents tabs: each CLI's accounts on this
//! machine, what is left on each and who uses it, and which account every
//! agent starts on. It reads Agent Interface Core's runtime-accounts
//! snapshot live; every change goes to Core with the configuration revision
//! it was drawn up against, and the pane shows what Core returns, a refusal
//! and its reason included.
use crate::desktop::name::{NameEvent, NameField};
use agent_interface_roster::{
    MachineState, ProfileMachine,
    profiles::{
        Connection, Error,
        runtime_accounts::{
            Account, AccountEvent, AgentStrategy, Alert, AlertState, Binding, BindingKind, Choice,
            CliStrategy, CliStrategyChanged, CurrentStrategy, Failure, Migration, QuotaState,
            Refusal, RestartStatus, Restarted, Saved, Selection, Snapshot, Strategy,
            StrategyOrigin, Trigger, Unavailable, ValidTarget, Written,
        },
    },
};
use futures::StreamExt as _;
use gpui::{AppContext as _, Context, EventEmitter, Task};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

mod first;
mod render;
mod sign_in;
#[cfg(test)]
mod tests;
mod words;
pub(in crate::desktop) use first::{FirstSignIn, SignInEnded};
pub(in crate::desktop) use render::{AccountTip, pane_choice};
pub(super) use words::runtime_label;
pub(in crate::desktop) use words::{signed_in_as, start_blocked};

/// How often the pane reads Core again while shown, besides each change
/// the stream announces.
const EVERY: Duration = Duration::from_secs(10);

/// How soon, and how many times, a read behind the revision an event
/// announced is made again before the pane waits for the next read.
pub(in crate::desktop) const BEHIND_EVERY: Duration = Duration::from_secs(1);
pub(in crate::desktop) const BEHIND_TRIES: u8 = 5;

/// Which tab of the Usage view is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::desktop) enum Tab {
    Accounts,
    Agents,
}

impl Tab {
    pub(super) const ALL: [Self; 2] = [Self::Accounts, Self::Agents];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Accounts => "Accounts",
            Self::Agents => "Agents",
        }
    }
}

/// A change the owner asked for, sent to Core with the configuration
/// revision shown.
#[derive(Clone, Debug, PartialEq)]
enum Change {
    MakeDefault(String),
    Remove(String),
    /// Pin the agent's registration on its CLI to an account, or let it
    /// follow the default.
    Pin {
        registration_id: String,
        runtime: String,
        account: Option<String>,
    },
    /// Restart the agent now, so it starts on its next account; Core
    /// restarts it only while its binding is still the one shown.
    Restart {
        selection: Selection,
    },
    /// Give the account a new name.
    Rename {
        account: String,
        label: String,
    },
}

/// An account's name field, open.
struct Renaming {
    account: String,
    field: gpui::Entity<NameField>,
    _events: gpui::Subscription,
    /// The name it was opened on, and the configuration revision then drawn:
    /// the new name is sent against it, so a rename made elsewhere since is
    /// refused rather than undone.
    from: String,
    at: u64,
}

/// Which strategy row is being edited, saved, or having a model named.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum StrategyTarget {
    Agent(String),
    Cli {
        machine_id: String,
        source_runtime: String,
    },
}

/// The field naming a model for a move to another CLI, open in place of an
/// agent's or CLI's strategy line: Core takes any model the CLI's launch
/// accepts, and the ones it lists are only suggestions.
struct Modelling {
    target: StrategyTarget,
    /// Where the move goes: the CLI and the account there.
    runtime: String,
    account: String,
    /// The account's name, for the line over the field.
    label: String,
    field: gpui::Entity<NameField>,
    _events: gpui::Subscription,
    /// The strategies' revision drawn as it opened, which the save names:
    /// the field hides the strategy, so a change made elsewhere since is
    /// refused rather than undone.
    at: u64,
}

/// Changes to an account just added, sent one after another.
struct Pinning {
    machine: String,
    /// Those still to send, the next last.
    changes: Vec<Change>,
    /// The configuration revision the last one was written at: the next is
    /// sent against it, and only while the snapshot shows no other change.
    after: Option<u64>,
}

/// What a change Core made leaves the pane to do.
#[derive(Default)]
struct Sent {
    awaiting: Option<Awaiting>,
    /// A restart Core took, by registration and CLI, to hold.
    restart: Option<((String, String), (String, i64))>,
}

impl Sent {
    fn awaiting(awaiting: Awaiting) -> Self {
        Self {
            awaiting: Some(awaiting),
            ..Self::default()
        }
    }
}

/// What the controls wait to see in a snapshot after a change Core made.
#[derive(Clone, Debug, PartialEq)]
enum Awaiting {
    /// The revisions Core returned.
    Written(Written),
    /// A removal, which returns none: the account gone, in a configuration
    /// after the one it named.
    Removal { account: String, expected: u64 },
}

impl Awaiting {
    fn seen(&self, snapshot: &Snapshot) -> bool {
        match self {
            Self::Written(written) => {
                snapshot.revision >= written.revision
                    || snapshot.config_revision >= written.config_revision
            }
            Self::Removal { account, expected } => {
                snapshot.config_revision > *expected && snapshot.account(account).is_none()
            }
        }
    }
}

/// One machine's accounts as last read, and the reads and changes under way
/// for it.
#[derive(Default)]
struct Held {
    /// The snapshot last read; kept, with actions held, when a read fails.
    snapshot: Option<Snapshot>,
    /// Why the last read failed.
    error: Option<String>,
    /// The last read failed because the machine couldn't report its
    /// accounts, not because Core is unreachable or too old.
    unreadable: bool,
    reading: bool,
    again: bool,
    /// Core is being asked to read its accounts from their providers;
    /// asking again meanwhile would add nothing.
    asking: bool,
    /// The newest revision an event announced: a read behind it reads again,
    /// and the controls wait.
    wanted: u64,
    /// How many reads in a row came back behind `wanted`.
    behind: u8,
    /// The configuration revision Core said is current when it refused a
    /// change as stale: the controls wait for a read that reaches it.
    floor: u64,
    /// The revisions Core gave the last change it made; the controls wait
    /// until a snapshot shows them.
    awaiting: Option<Awaiting>,
    /// The configuration revision of the snapshot last drawn, which every
    /// change is sent against: a click lands on the controls drawn.
    drawn: u64,
    /// How many times its alerts changed, and how many of those changes
    /// the snapshot held was asked for after. While they differ, Core's
    /// count of its accounts needing the owner may have moved since, so a
    /// poll reads it again: a snapshot asked for before a change says
    /// nothing of it.
    recount: u64,
    counted: u64,
}

impl Held {
    /// Whether its alerts changed after the snapshot held was asked for.
    fn owed(&self) -> bool {
        self.counted < self.recount
    }

    /// Whether a change can be sent: the snapshot is fresh and shows the
    /// last change Core made.
    fn current(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.revision >= self.wanted && snapshot.config_revision >= self.floor
        }) && self.error.is_none()
            && self.awaiting.is_none()
    }

    /// Whether it is behind a revision Core announced, its quick rereads
    /// spent: its controls wait for a later read.
    fn stale(&self) -> bool {
        self.behind > BEHIND_TRIES
    }
}

/// The profile's machines, as the machine column lists them.
#[derive(Default)]
struct Machines {
    /// In Core's order, the machine the app runs on first.
    list: Vec<ProfileMachine>,
    /// A failed refresh keeps the last list and its selection.
    error: Option<&'static str>,
    reading: bool,
}

/// Whether each CLI on each machine still needs a sign-in for Core to
/// keep an account for it, as last read.
#[derive(Default)]
struct Migrations {
    entries: Vec<Migration>,
    /// The last read gave no answer: what it said before is gone with it.
    unread: bool,
    reading: bool,
    /// Asked for again while reading, so that read is too old to show.
    again: bool,
}

/// The accounts that need the owner's eye over the profile's machines,
/// those away too, as Core's alerts say: read as the view is shown and
/// while it is, and kept by the stream between reads.
#[derive(Default)]
struct Alerts {
    /// Those that stand, in Core's order, then as they began.
    list: Vec<Alert>,
    reading: bool,
    /// Asked for again, or changed by the stream or a dismissal, while
    /// reading: that read may be older than what is held.
    again: bool,
    /// Those being dismissed, by ID.
    dismissing: HashSet<String>,
}

/// What every agent and CLI does when an account gives out, as last read for
/// the Agents tab.
#[derive(Default)]
struct Strategies {
    /// Their revision, and the one last drawn, which a change names: a
    /// click lands on the strategy drawn.
    revision: u64,
    drawn: u64,
    list: Vec<AgentStrategy>,
    /// Whether Core's last reply carried `cli_strategies` (even empty).
    /// False indicates an older Core without per-CLI strategies, preserving
    /// legacy DELETE and no-op behavior on agent rows.
    cli_supported: bool,
    /// Each CLI's strategy on its machine, exactly as Core returned it.
    cli_list: Vec<CliStrategy>,
    /// Top-level migration notices from Core's last strategies reply.
    migration_notices: Vec<String>,
    /// The last read gave no answer: none is shown, and the tab says so.
    unread: bool,
    reading: bool,
    /// Asked for again while reading: that read is shown, then made again.
    again: bool,
    /// Changed by a save or the stream while reading: that read may be
    /// older than what is held, so it is not shown.
    stale: bool,
    /// The revision of each agent row shown ahead of the list, as a save's
    /// answer or the stream sent it, by registration, until the list is
    /// read whole.
    ahead: HashMap<String, u64>,
    /// The strategy being saved (agent or CLI): all others wait, since each
    /// save names the shared revision before it.
    saving: Option<StrategyTarget>,
    /// A save was answered or an invalidation arrived and the list has not
    /// been read whole since: what is held may mix revisions, so nothing
    /// can be changed.
    settling: bool,
}

impl Strategies {
    /// The revision the agent's row is shown at.
    fn shown_at(&self, registration_id: &str) -> u64 {
        let ahead = self.ahead.get(registration_id).copied();
        ahead.map_or(self.revision, |at| at.max(self.revision))
    }
}

/// A menu of the view's own that is open.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Popup {
    /// The profile's machines, from the header.
    Machines,
    /// What can be done with an account, by its ID.
    Account(String),
    /// A CLI's default account: its machine and the CLI.
    Default(String, String),
}

/// One thing the owner changes of a strategy; the rest is sent as it stands.
#[derive(Clone, Debug, PartialEq)]
enum Plan {
    /// What it does: when `cli_strategies` is absent (older Core) `NotifyOnly`
    /// clears an agent's strategy; when present `NotifyOnly` explicitly saves
    /// `notify_only`.
    Kind(Strategy),
    /// Clear the saved override (`DELETE`): on an agent row, returns it to
    /// its CLI's setting (or default); on a CLI row, clears the CLI setting.
    Clear,
    Exhausted(bool),
    ExpiredLogin(bool),
    UsedPct(Option<u8>),
    Grace(u32),
}

/// The pane's Accounts and Agents tabs over the profile's machines'
/// accounts.
pub(in crate::desktop) struct Pane {
    selection: std::cell::RefCell<super::selection::Selection>,
    connection: Connection,
    visible: Rc<Cell<bool>>,
    /// The agents' states, for the symbol beside each.
    agents: crate::desktop::agent_status::LiveAgents,
    /// The profile's machines.
    machines: Machines,
    migration: Migrations,
    alerts: Alerts,
    strategies: Strategies,
    /// The agent or CLI whose strategy menu is open.
    planning: Option<StrategyTarget>,
    planning_dismissed: Option<(StrategyTarget, std::time::Instant)>,
    /// The model being named for a move to another CLI.
    modelling: Option<Modelling>,
    /// Each machine's accounts, by machine ID.
    held: HashMap<String, Held>,
    /// The machine both tabs show, by ID.
    chosen: String,
    /// The machine whose Refresh button last showed a read in progress.
    refreshing_drawn: Option<String>,
    pub(in crate::desktop) tab: Tab,
    /// The account whose row opens on the Accounts tab, while `opened`.
    selected: Option<String>,
    /// An account just made or asked to show, shown once a read has it;
    /// a sign-in binds it to its CLI so a matching ID on another CLI is not
    /// selected on a stale refresh.
    showing: Option<(Option<String>, String)>,
    /// The agent whose account menu is open: its machine, registration and
    /// CLI.
    menu: Option<(String, String, String)>,
    dismissed: Option<((String, String, String), std::time::Instant)>,
    /// The machines, an account's or a default account's menu, when open.
    popup: Option<Popup>,
    popup_dismissed: Option<(Popup, std::time::Instant)>,
    /// The CLIs, by machine, whose agents that used nothing this week are
    /// listed with the rest on the Agents tab.
    unfolded: HashSet<(String, String)>,
    /// The change in flight, and the machine it is for; the controls wait
    /// while it is.
    sending: Option<(String, Change)>,
    /// What Core said about the last change it did not make.
    notice: Option<String>,
    /// The `(machine, account_id)` whose Remove refusal `notice` holds, so
    /// it renders in that account's open row instead of the top strip.
    notice_remove: Option<(String, String)>,
    /// Why restarts Core took failed, beside any refusal.
    failures: Vec<String>,
    /// Restarts held whose history could not be read last time, by agent.
    untracked: HashMap<(String, String), String>,
    /// A refusal or failure not yet drawn while shown.
    unseen: bool,
    /// The account whose removal waits to be confirmed.
    removing: Option<String>,
    /// The account being renamed, and its name field.
    renaming: Option<Renaming>,
    /// Restarts Core took, by registration and CLI, with the agent's
    /// machine, the agent and the restart's ID: held, with no second
    /// Restart now, until it ends.
    restarts: HashMap<(String, String), (String, String, i64)>,
    /// Whether tracked restarts on offline machines are being polled now.
    polling_offline_restarts: bool,
    /// The sign-in dialog, while open.
    sign_in: Option<(gpui::Entity<sign_in::Dialog>, [gpui::Subscription; 3])>,
    /// Changes to an account just added, sent one after another once its
    /// machine's snapshot shows the last.
    pinning: Option<Pinning>,
    /// Whether the active tab needs a stacked layout at the last measured width.
    narrow: bool,
    #[cfg(test)]
    geometry: Option<tests::Geometry>,
    /// Whether the selected account's row is open.
    opened: bool,
    _poll: Option<Task<()>>,
    _stream: Option<Stream>,
}

/// Asks the Usage view to show another tab, such as Agents from an
/// account's "Assign accounts".
pub(in crate::desktop) struct ShowTab(pub Tab);

impl EventEmitter<ShowTab> for Pane {}

impl EventEmitter<super::KeysBack> for Pane {}

/// The accounts' stream, followed on an I/O worker while the pane lives.
struct Stream {
    live: agent_interface_roster::StreamCancel,
    _changes: Task<()>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.live.stop();
    }
}

impl super::selection::Selectable for Pane {
    fn selection(&self) -> &std::cell::RefCell<super::selection::Selection> {
        &self.selection
    }
}

impl Pane {
    pub(super) fn new(
        connection: Connection,
        visible: Rc<Cell<bool>>,
        agents: crate::desktop::agent_status::LiveAgents,
        cx: &mut Context<Self>,
    ) -> Self {
        let chosen = connection.identity().installation_id.clone();
        let mut pane = Self {
            selection: Default::default(),
            connection,
            visible,
            agents,
            machines: Machines::default(),
            migration: Migrations::default(),
            alerts: Alerts::default(),
            strategies: Strategies::default(),
            planning: None,
            planning_dismissed: None,
            modelling: None,
            held: HashMap::new(),
            chosen,
            refreshing_drawn: None,
            tab: Tab::Accounts,
            selected: None,
            menu: None,
            dismissed: None,
            popup: None,
            popup_dismissed: None,
            unfolded: HashSet::new(),
            sending: None,
            notice: None,
            notice_remove: None,
            failures: Vec::new(),
            untracked: HashMap::new(),
            unseen: false,
            removing: None,
            renaming: None,
            restarts: HashMap::new(),
            polling_offline_restarts: false,
            sign_in: None,
            pinning: None,
            showing: None,
            narrow: false,
            #[cfg(test)]
            geometry: None,
            opened: false,
            _poll: None,
            _stream: None,
        };
        // Read once the caller has set the window's real visibility.
        pane._poll = Some(cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |pane, cx| {
                pane._poll = None;
                pane.wake(cx);
            });
        }));
        pane
    }

    fn set_notice(&mut self, notice: String) {
        self.notice = Some(notice);
        self.notice_remove = None;
    }

    fn clear_notice(&mut self) {
        self.notice = None;
        self.notice_remove = None;
    }

    /// The machine the app runs on, by ID.
    fn local(&self) -> &str {
        &self.connection.identity().installation_id
    }

    /// The machine the Accounts tab shows, by ID.
    fn machine(&self) -> String {
        self.chosen.clone()
    }

    /// What is held of the machine the Accounts tab shows.
    fn shown(&self) -> &Held {
        self.held_of(&self.chosen)
    }

    fn held_of(&self, machine: &str) -> &Held {
        static NONE: std::sync::LazyLock<Held> = std::sync::LazyLock::new(Held::default);
        self.held.get(machine).unwrap_or(&NONE)
    }

    fn snapshot(&self) -> Option<&Snapshot> {
        self.shown().snapshot.as_ref()
    }

    /// The machines the column lists: the one the app runs on first, then
    /// the others in Core's order. Before the list is read, or when it
    /// lacks this machine, this machine stands alone at its head.
    fn listed(&self) -> Vec<ProfileMachine> {
        let local = self.local();
        let mut list: Vec<ProfileMachine> = self
            .machines
            .list
            .iter()
            .filter(|machine| machine.id != local)
            .cloned()
            .collect();
        let this = self
            .machines
            .list
            .iter()
            .find(|machine| machine.id == local)
            .cloned()
            .unwrap_or_else(|| ProfileMachine {
                id: local.to_owned(),
                name: String::new(),
                home: None,
                state: MachineState::Online,
                joined_at: None,
                last_seen: None,
                version: None,
            });
        list.insert(0, this);
        list
    }

    /// The machine shown, by its own name too where it is this one.
    fn machine_scope(&self) -> String {
        if self.chosen != self.local() {
            return self.machine_name(&self.chosen);
        }
        let here = words::this_machine();
        let name = self
            .machines
            .list
            .iter()
            .find(|machine| machine.id == self.local())
            .map(|machine| machine.name.as_str())
            .filter(|name| !name.trim().is_empty())
            .or_else(|| self.connection.machine_name());
        name.map_or_else(|| here.into(), |name| format!("{here} ({name})"))
    }

    /// The machine `id` as listed, when it is.
    fn listed_machine(&self, id: &str) -> Option<ProfileMachine> {
        self.listed().into_iter().find(|machine| machine.id == id)
    }

    /// A machine's name as the person knows it: "This Mac" for the one the
    /// app runs on.
    fn machine_name(&self, id: &str) -> String {
        if id == self.local() {
            return words::this_machine().into();
        }
        self.listed_machine(id)
            .map(|machine| machine.name)
            .filter(|name| !name.trim().is_empty())
            .or_else(|| {
                self.held_of(id)
                    .snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.machine_name.clone())
                    .filter(|name| !name.trim().is_empty())
            })
            .unwrap_or_else(|| words::short_id(id))
    }

    /// Whether `id` is the machine the app runs on or one the profile
    /// lists.
    fn followed(&self, id: &str) -> bool {
        id == self.local() || self.listed_machine(id).is_some()
    }

    /// Whether `id` is listed as offline: its accounts aren't read.
    fn offline(&self, id: &str) -> bool {
        id != self.local()
            && self
                .listed_machine(id)
                .is_some_and(|machine| machine.state == MachineState::Offline)
    }

    /// Show `machine` on the Accounts tab, and read it.
    pub(in crate::desktop) fn choose_machine(&mut self, machine: String, cx: &mut Context<Self>) {
        if self.chosen == machine {
            return;
        }
        self.chosen = machine;
        self.selected = None;
        self.showing = None;
        self.opened = false;
        self.menu = None;
        self.popup = None;
        self.planning = None;
        self.modelling = None;
        self.removing = None;
        self.renaming = None;
        self.clear_notice();
        self.failures.clear();
        self.keep_selection();
        let chosen = self.chosen.clone();
        if !self.offline(&chosen) {
            self.read(chosen.clone(), cx);
            self.ask(chosen, cx);
        }
        cx.notify();
    }

    /// Read the machines and the one shown again, on the person's asking:
    /// an offline machine may be back, an unreadable one readable.
    fn try_again(&mut self, cx: &mut Context<Self>) {
        self.read_machines(cx);
        self.read(self.machine(), cx);
        cx.notify();
    }

    /// Whether one of its menus is open.
    pub(in crate::desktop) fn menu_open(&self) -> bool {
        self.menu.is_some() || self.planning.is_some() || self.popup.is_some()
    }

    /// Show `tab`, closing what was open over the last one; the Usage view
    /// says which.
    pub(super) fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if self.tab != tab {
            self.tab = tab;
            self.menu = None;
            self.popup = None;
            self.planning = None;
            self.modelling = None;
            self.removing = None;
            // The agents show there, each with its strategy.
            if tab == Tab::Agents {
                self.read_all(cx);
                self.read_strategies(cx);
            }
            cx.notify();
        }
    }

    /// Read again when shown, and keep reading, and following the stream,
    /// while it is.
    pub(super) fn wake(&mut self, cx: &mut Context<Self>) {
        if !self.visible.get() {
            return;
        }
        if self._stream.is_none() {
            self._stream = Some(Stream::start(self.connection.clone(), cx));
        }
        if let Some((dialog, _)) = &self.sign_in {
            dialog.update(cx, |dialog, cx| dialog.follow(cx));
        }
        self.read_machines(cx);
        self.read_migration(cx);
        self.read_alerts(cx);
        if self.tab == Tab::Agents {
            self.read_strategies(cx);
        }
        self.read_all(cx);
        self.ask_all(cx);
        if self._poll.is_none() {
            self._poll = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(EVERY).await;
                    let keep = this.update(cx, |pane, cx| {
                        if !pane.visible.get() {
                            pane._poll = None;
                            pane._stream = None;
                            return false;
                        }
                        pane.poll(cx);
                        true
                    });
                    if !matches!(keep, Ok(true)) {
                        return;
                    }
                }
            }));
        }
    }

    /// What is read again every `EVERY` while the pane is shown.
    fn poll(&mut self, cx: &mut Context<Self>) {
        self.read_machines(cx);
        // A poll changes nothing a read under way could have missed, so it
        // never asks for that read to be thrown away: one slower than the
        // poll would then never be shown.
        if !self.migration.reading {
            self.read_migration(cx);
        }
        if !self.alerts.reading {
            self.read_alerts(cx);
        }
        // The Agents tab shows every machine; the Accounts tab one, the
        // others' counts kept by the stream.
        match self.tab {
            Tab::Agents => {
                if !self.strategies.reading {
                    self.read_strategies(cx);
                }
                self.read_all(cx)
            }
            Tab::Accounts if !self.offline(&self.chosen) => self.read(self.machine(), cx),
            Tab::Accounts => {}
        }
        // A machine whose alerts changed and whose read has not answered;
        // one that left the profile is not read, though still held.
        let owed: Vec<String> = self
            .held
            .iter()
            .filter(|(machine, held)| {
                held.owed() && !held.reading && self.followed(machine) && !self.offline(machine)
            })
            .map(|(machine, _)| machine.clone())
            .collect();
        for machine in owed {
            self.read(machine, cx);
        }
        self.poll_offline_restarts(cx);
    }

    /// Poll tracked restarts whose machine is currently offline directly from
    /// Core's profile home so restart outcomes settle without polling
    /// `runtime_accounts` for offline machines.
    fn poll_offline_restarts(&mut self, cx: &mut Context<Self>) {
        if self.polling_offline_restarts {
            return;
        }
        let restarts: Vec<_> = self
            .restarts
            .iter()
            .filter(|(_, (on, ..))| self.offline(on))
            .map(|(key, (machine, agent, id))| {
                let agent = self
                    .binding(machine, &key.0, &key.1)
                    .map_or_else(|| agent.clone(), |binding| binding.agent.clone());
                (machine.clone(), key.clone(), agent, *id)
            })
            .collect();
        if restarts.is_empty() {
            return;
        }
        self.polling_offline_restarts = true;
        let connection = self.connection.clone();
        let histories: Vec<_> = restarts
            .into_iter()
            .map(|(machine, key, agent, id)| {
                let connection = connection.clone();
                let (done, reply) = futures::channel::oneshot::channel();
                let started = std::thread::Builder::new()
                    .name("accounts-offline-restart".into())
                    .spawn(move || {
                        let restarted = connection.agent_restart(&agent, id);
                        let _ = done.send((machine, key, agent, id, restarted));
                    });
                if let Err(error) = started {
                    tracing::debug!(
                        event = "accounts_offline_restart_poll",
                        %error,
                        "offline restart history poll thread did not start"
                    );
                }
                reply
            })
            .collect();
        cx.spawn(async move |this, cx| {
            let restarts = futures::future::join_all(histories).await;
            let _ = this.update(cx, |pane, cx| {
                pane.polling_offline_restarts = false;
                for (machine, key, agent, id, restarted) in restarts.into_iter().flatten() {
                    if let Some(failed) =
                        pane.follow_restart(&machine, key, &agent, id, restarted, false)
                    {
                        pane.failures.push(failed);
                        pane.unseen = true;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Read which CLIs still need a sign-in on the profile's machines: as
    /// the view is shown and while it is, after a sign-in, and when an
    /// account is added or changed anywhere. One read at a time: a read
    /// asked for again before it answered, because something changed, may
    /// be older than what settled it, so its answer is not shown and
    /// another follows. A read that fails drops what was last said, and
    /// the pane says it couldn't be read, also while another follows.
    fn read_migration(&mut self, cx: &mut Context<Self>) {
        if self.migration.reading {
            self.migration.again = true;
            return;
        }
        self.migration.reading = true;
        let connection = self.connection.clone();
        let read = crate::desktop::profile_reads::owned(cx, &self.connection, move || {
            connection.auth_migration()
        });
        cx.spawn(async move |this, cx| {
            let read = read
                .await
                .unwrap_or(Err(Failure::Connection(Error::Unavailable)));
            let _ = this.update(cx, |pane, cx| {
                pane.migration.reading = false;
                let again = std::mem::take(&mut pane.migration.again);
                let away = matches!(&read, Err(failure) if failure.home_is_away());
                if again {
                    pane.read_migration(cx);
                    // Its answer may be too old to show; its failure is not.
                    if read.is_ok() {
                        return;
                    }
                }
                // The profile's line says it, and what was read stays.
                if away {
                    return;
                }
                let unread = read.is_err();
                let entries = read.unwrap_or_default();
                if pane.migration.entries != entries || pane.migration.unread != unread {
                    pane.migration.entries = entries;
                    pane.migration.unread = unread;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Read the alerts that stand: as the view is shown and while it is,
    /// and when the stream may have missed some. One read at a time, and
    /// one overtaken by the stream or a dismissal is not shown: another
    /// follows. A read that fails keeps what was last held, which the
    /// next one puts right.
    fn read_alerts(&mut self, cx: &mut Context<Self>) {
        if self.alerts.reading {
            self.alerts.again = true;
            return;
        }
        self.alerts.reading = true;
        let connection = self.connection.clone();
        let read = crate::desktop::profile_reads::owned(cx, &self.connection, move || {
            connection.account_alerts()
        });
        cx.spawn(async move |this, cx| {
            let read = read
                .await
                .unwrap_or(Err(Failure::Connection(Error::Unavailable)));
            let _ = this.update(cx, |pane, cx| {
                pane.alerts.reading = false;
                if std::mem::take(&mut pane.alerts.again) {
                    pane.read_alerts(cx);
                    return;
                }
                let Ok(read) = read else {
                    return;
                };
                let list: Vec<Alert> = read
                    .alerts
                    .into_iter()
                    .filter(|alert| alert.state == AlertState::Active)
                    .collect();
                if pane.alerts.list != list {
                    // The machines with an alert begun or ended since:
                    // the stream may say so later, or never.
                    let held = &pane.alerts.list;
                    let only = |these: &[Alert], those: &[Alert]| {
                        let new = |alert: &&Alert| those.iter().all(|other| other.id != alert.id);
                        let machines = these.iter().filter(new);
                        machines
                            .map(|alert| alert.machine_id.clone())
                            .collect::<HashSet<_>>()
                    };
                    let mut moved = only(held, &list);
                    moved.extend(only(&list, held));
                    pane.alerts.list = list;
                    for machine in moved {
                        pane.recount(&machine, cx);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Take `alert` as the stream or its dismissal gave it: one that
    /// stands is held, as it is now; one dismissed or ended is let go.
    fn take_alert(&mut self, alert: Alert, cx: &mut Context<Self>) {
        // A read under way may be older than this.
        self.alerts.again |= self.alerts.reading;
        let at = self.alerts.list.iter().position(|held| held.id == alert.id);
        let machine = alert.machine_id.clone();
        match (alert.state == AlertState::Active, at) {
            (true, Some(at)) if self.alerts.list[at] == alert => return,
            (true, Some(at)) => self.alerts.list[at] = alert,
            (true, None) => self.alerts.list.push(alert),
            (false, Some(at)) => {
                self.alerts.list.remove(at);
            }
            (false, None) => return,
        }
        self.recount(&machine, cx);
        cx.notify();
    }

    /// Read `machine`'s accounts again for Core's count of those needing
    /// the owner, which moves with its alerts while the revision of its
    /// accounts stays: no account change announces it.
    fn recount(&mut self, machine: &str, cx: &mut Context<Self>) {
        if !self.followed(machine) {
            return;
        }
        // Owed until a read asked for from here on answers: this one may
        // fail, or the machine be away now.
        self.held.entry(machine.to_owned()).or_default().recount += 1;
        if !self.offline(machine) {
            self.read(machine.to_owned(), cx);
        }
    }

    /// Dismiss the alert `id`: Core keeps it dismissed until the trouble
    /// ends, for a machine that is away too.
    fn dismiss_alert(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.alerts.dismissing.insert(id.clone()) {
            return;
        }
        cx.notify();
        let connection = self.connection.clone();
        let of = id.clone();
        let sent = cx
            .background_executor()
            .spawn(async move { connection.dismiss_alert(&of) });
        cx.spawn(async move |this, cx| {
            let sent = sent.await;
            let _ = this.update(cx, |pane, cx| {
                pane.alerts.dismissing.remove(&id);
                match sent {
                    Ok(alert) => pane.take_alert(alert, cx),
                    // It ended before it was dismissed: nothing to say.
                    Err(Failure::Refused(refused))
                        if refused.status == 404
                            && refused.reason.as_deref() == Some("alert_missing") =>
                    {
                        pane.alerts.again |= pane.alerts.reading;
                        let ended = pane.alerts.list.iter().position(|alert| alert.id == id);
                        if let Some(ended) = ended {
                            let machine = pane.alerts.list.remove(ended).machine_id;
                            pane.recount(&machine, cx);
                        }
                    }
                    Err(failure) => {
                        pane.set_notice(words::refusal(failure, None));
                        pane.unseen = true;
                        // Whatever Core answered, its list says what stands.
                        pane.read_alerts(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Read every agent's strategy: as the Agents tab is shown and while
    /// it is, on a resync, after each save, and as the stream says a
    /// strategy or any machine's accounts changed. One read at a time:
    /// asked for again meanwhile, it is shown and then made again, so that
    /// accounts changing all the while can't keep it from being shown.
    fn read_strategies(&mut self, cx: &mut Context<Self>) {
        if self.strategies.reading {
            self.strategies.again = true;
            return;
        }
        self.strategies.reading = true;
        let connection = self.connection.clone();
        let read = crate::desktop::profile_reads::owned(cx, &self.connection, move || {
            connection.account_strategies()
        });
        cx.spawn(async move |this, cx| {
            let read = read
                .await
                .unwrap_or(Err(Failure::Connection(Error::Unavailable)));
            let _ = this.update(cx, |pane, cx| pane.take_strategies(read, cx));
        })
        .detach();
    }

    /// Take the list as read. One overtaken by a save or by a strategy the
    /// stream sent is not shown. A read that fails drops what was last
    /// read, since a change names its revision, and the tab says so.
    fn take_strategies(
        &mut self,
        read: Result<agent_interface_roster::profiles::runtime_accounts::Strategies, Failure>,
        cx: &mut Context<Self>,
    ) {
        self.strategies.reading = false;
        let stale = std::mem::take(&mut self.strategies.stale);
        if std::mem::take(&mut self.strategies.again) {
            self.read_strategies(cx);
        }
        // Its answer may be too old to show; its failure is not, but that the
        // profile's home is away, which its line says.
        if match &read {
            Ok(_) => stale,
            Err(failure) => failure.home_is_away(),
        } {
            return;
        }
        let held = &mut self.strategies;
        // Sent after the last save or invalidation: the list whole.
        held.ahead.clear();
        if std::mem::take(&mut held.settling) {
            cx.notify();
        }
        let unread = read.is_err();
        let read = read.unwrap_or_default();
        let cli_supported = read.cli_strategies.is_some();
        let cli_list = read.cli_strategies.unwrap_or_default();
        let changed = held.unread != unread
            || held.revision != read.revision
            || held.list != read.strategies
            || held.cli_supported != cli_supported
            || held.cli_list != cli_list
            || held.migration_notices != read.migration_notices;
        if changed {
            held.unread = unread;
            held.revision = read.revision;
            held.list = read.strategies;
            held.cli_supported = cli_supported;
            held.cli_list = cli_list;
            held.migration_notices = read.migration_notices;
            if unread {
                self.planning = None;
                self.modelling = None;
            } else {
                self.prune_strategy_editors();
            }
            cx.notify();
        }
    }

    /// Quietly close an open strategy menu or model field whose row vanished,
    /// went offline, left the profile, or can no longer switch.
    fn prune_strategy_editors(&mut self) {
        if let Some(target) = &self.planning {
            let keep = match target {
                StrategyTarget::Agent(reg) => self
                    .strategy(reg)
                    .is_some_and(|entry| !self.offline(&entry.machine_id)),
                StrategyTarget::Cli {
                    machine_id,
                    source_runtime,
                } => {
                    self.cli_strategy(machine_id, source_runtime).is_some()
                        && self.cli_machine_available(machine_id)
                }
            };
            if !keep {
                self.planning = None;
            }
        }
        if let Some(modelling) = &self.modelling {
            let keep = match &modelling.target {
                StrategyTarget::Agent(reg) => self
                    .strategy(reg)
                    .is_some_and(|entry| !self.offline(&entry.machine_id)),
                StrategyTarget::Cli {
                    machine_id,
                    source_runtime,
                } => {
                    self.cli_strategy(machine_id, source_runtime).is_some()
                        && self.cli_switchable(machine_id, source_runtime)
                }
            };
            if !keep {
                self.modelling = None;
            }
        }
    }

    /// The agent's strategy as last read, by its registration.
    fn strategy(&self, registration_id: &str) -> Option<&AgentStrategy> {
        self.strategies
            .list
            .iter()
            .find(|entry| entry.registration_id == registration_id)
    }

    /// A CLI's strategy as last read, by `(machine_id, source_runtime)`.
    fn cli_strategy(&self, machine_id: &str, source_runtime: &str) -> Option<&CliStrategy> {
        self.strategies
            .cli_list
            .iter()
            .find(|entry| entry.machine_id == machine_id && entry.source_runtime == source_runtime)
    }

    /// Whether the agent's strategy can be changed now: it is read, no
    /// save is under way or answered without the list read since, and
    /// its machine is not listed offline.
    fn plannable(&self, registration_id: &str) -> bool {
        self.strategies.saving.is_none()
            && !self.strategies.settling
            && !self.strategies.unread
            && self
                .strategy(registration_id)
                .is_some_and(|entry| !self.offline(&entry.machine_id))
    }

    /// Whether `machine_id` is followed (local or currently listed by the
    /// profile) and not listed offline: required for CLI strategy edits and
    /// retaining CLI strategy editors.
    fn cli_machine_available(&self, machine_id: &str) -> bool {
        self.followed(machine_id) && !self.offline(machine_id)
    }

    /// Whether a CLI's strategy row can be changed now: it is read, no
    /// strategy save is under way or awaiting a full list, and its machine
    /// is followed and not listed offline.
    fn cli_plannable(&self, machine_id: &str, source_runtime: &str) -> bool {
        self.strategies.saving.is_none()
            && !self.strategies.settling
            && !self.strategies.unread
            && self.cli_machine_available(machine_id)
            && self.cli_strategy(machine_id, source_runtime).is_some()
    }

    /// Whether `(machine_id, source_runtime)` may switch accounts or CLIs:
    /// requires a usable current snapshot for that followed online machine with
    /// its own pool for `source_runtime` reporting `capabilities.managed &&
    /// !managed_modes.is_empty()`, and never OpenCode.
    fn cli_switchable(&self, machine_id: &str, source_runtime: &str) -> bool {
        if source_runtime.eq_ignore_ascii_case("opencode")
            || !self.cli_machine_available(machine_id)
        {
            return false;
        }
        let held = self.held_of(machine_id);
        if !held.current() {
            return false;
        }
        held.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.runtimes.iter().any(|pool| {
                pool.runtime == source_runtime
                    && pool.capabilities.managed
                    && !pool.capabilities.managed_modes.is_empty()
            })
        })
    }

    /// Change one thing of the agent's strategy, sending the rest as it
    /// stands, against the revision drawn. A strategy first made to act
    /// with no condition set acts when nothing is left or the login has
    /// ended, so it is never one that can't act.
    fn plan(&mut self, registration_id: &str, edit: Plan, cx: &mut Context<Self>) {
        self.plan_against(registration_id, edit, self.strategies.drawn, cx)
    }

    /// The same against the revision `expected`, for a change drawn up
    /// earlier: one made elsewhere since is refused rather than undone.
    fn plan_against(
        &mut self,
        registration_id: &str,
        edit: Plan,
        expected: u64,
        cx: &mut Context<Self>,
    ) {
        self.planning = None;
        cx.notify();
        if !self.plannable(registration_id) {
            return;
        }
        let Some(entry) = self.strategy(registration_id) else {
            return;
        };
        let cli_supported = self.strategies.cli_supported;
        let is_agent_override = entry.origin == Some(StrategyOrigin::Agent);

        let (clear, choice) = match edit {
            Plan::Clear => {
                // Separate "Use the CLI's setting" DELETE only for an agent
                // override when `cli_strategies` is present.
                if !cli_supported || !is_agent_override {
                    return;
                }
                (true, notify_only_choice())
            }
            Plan::Kind(Strategy::NotifyOnly) => {
                if cli_supported {
                    // When `cli_strategies` is present, "Only tell me" PUTs an
                    // explicit agent `notify_only` override (no triggers or
                    // grace), and is a no-op only when origin is `agent`.
                    if is_agent_override && entry.strategy == Strategy::NotifyOnly {
                        return;
                    }
                    (false, notify_only_choice())
                } else {
                    // Older Core (`cli_strategies` absent): preserve legacy
                    // DELETE and no-op rules exactly.
                    if entry.strategy == Strategy::NotifyOnly {
                        return;
                    }
                    (true, notify_only_choice())
                }
            }
            other => {
                let Some(choice) =
                    apply_plan_edit(&entry.strategy, entry.trigger, entry.grace_seconds, other)
                else {
                    return;
                };
                let same_fields = (&choice.strategy, choice.trigger, choice.grace_seconds)
                    == (&entry.strategy, entry.trigger, Some(entry.grace_seconds));
                // When `cli_strategies` is present, choosing the same strategy
                // is a no-op only when it is already an agent override.
                if same_fields && (!cli_supported || is_agent_override) {
                    return;
                }
                (false, choice)
            }
        };
        let agent = entry.agent.clone();
        let registration_id = registration_id.to_owned();
        self.strategies.saving = Some(StrategyTarget::Agent(registration_id.clone()));
        self.clear_notice();
        self.failures.clear();
        let connection = self.connection.clone();
        let (name, asked) = (agent.clone(), choice.strategy.clone());
        let sent = cx.background_executor().spawn(async move {
            if clear {
                connection.clear_strategy(&name, expected)
            } else {
                connection.save_strategy(&name, &choice, expected)
            }
        });
        cx.spawn(async move |this, cx| {
            let sent = sent.await;
            let _ = this.update(cx, |pane, cx| {
                pane.planned(&registration_id, &agent, &asked, sent, cx)
            });
        })
        .detach();
    }

    /// Change one thing of a CLI's strategy on `machine_id`, sending the rest
    /// as it stands, against the shared revision drawn.
    fn plan_cli(
        &mut self,
        machine_id: &str,
        source_runtime: &str,
        edit: Plan,
        cx: &mut Context<Self>,
    ) {
        self.plan_cli_against(machine_id, source_runtime, edit, self.strategies.drawn, cx)
    }

    /// The same against the revision `expected`, guarding switch eligibility
    /// and valid targets as well as display.
    fn plan_cli_against(
        &mut self,
        machine_id: &str,
        source_runtime: &str,
        edit: Plan,
        expected: u64,
        cx: &mut Context<Self>,
    ) {
        self.planning = None;
        cx.notify();
        if !self.cli_plannable(machine_id, source_runtime) {
            return;
        }
        let Some(entry) = self.cli_strategy(machine_id, source_runtime) else {
            return;
        };
        let switchable = self.cli_switchable(machine_id, source_runtime);
        let (clear, choice) = match edit {
            Plan::Clear => (true, notify_only_choice()),
            Plan::Kind(Strategy::NotifyOnly) => (false, notify_only_choice()),
            // Retired, and never valid on a CLI row.
            Plan::Kind(Strategy::StopAndWait) => return,
            other => {
                if !switchable {
                    return;
                }
                let Some(choice) =
                    apply_plan_edit(&entry.strategy, entry.trigger, entry.grace_seconds, other)
                else {
                    return;
                };
                if !valid_cli_target(entry, &choice.strategy) {
                    return;
                }
                if (&choice.strategy, choice.trigger, choice.grace_seconds)
                    == (&entry.strategy, entry.trigger, Some(entry.grace_seconds))
                {
                    return;
                }
                (false, choice)
            }
        };
        let machine_id = machine_id.to_owned();
        let source_runtime = source_runtime.to_owned();
        self.strategies.saving = Some(StrategyTarget::Cli {
            machine_id: machine_id.clone(),
            source_runtime: source_runtime.clone(),
        });
        self.clear_notice();
        self.failures.clear();
        let connection = self.connection.clone();
        let (machine, runtime, asked) = (
            machine_id.clone(),
            source_runtime.clone(),
            choice.strategy.clone(),
        );
        let sent = cx.background_executor().spawn(async move {
            if clear {
                connection.clear_cli_strategy(&machine, &runtime, expected)
            } else {
                connection.save_cli_strategy(&machine, &runtime, &choice, expected)
            }
        });
        cx.spawn(async move |this, cx| {
            let sent = sent.await;
            let _ = this.update(cx, |pane, cx| {
                pane.planned_cli(&machine_id, &source_runtime, &asked, sent, cx)
            });
        })
        .detach();
    }

    /// Take Core's answer to a save of the agent's strategy. Its row is
    /// shown as the answer has it, unless the list or the stream already
    /// showed it at that revision or a newer one: a move's progress leaves
    /// the revision as it was, so at the same one the answer is the older.
    /// The answer is of one agent, so it says nothing of the others at its
    /// revision: no strategy can be changed until the list is read whole
    /// again, and only that read sets the revision a change names.
    fn planned(
        &mut self,
        registration_id: &str,
        agent: &str,
        asked: &Strategy,
        sent: Result<Saved, Failure>,
        cx: &mut Context<Self>,
    ) {
        let held = &mut self.strategies;
        held.saving = None;
        held.settling = true;
        // A read under way was sent before this answer.
        held.stale |= held.reading;
        let shown_at = held.shown_at(registration_id);
        let row = held
            .list
            .iter_mut()
            .find(|entry| entry.registration_id == registration_id);
        // The agent runs another CLI than its strategy was made for: the
        // same move asked again is refused whatever its model. A move
        // elsewhere is refused for its own account or model.
        let moved_cli = row.as_ref().is_some_and(|row| {
            let same = match (&row.strategy, asked) {
                (
                    Strategy::SwitchCli {
                        runtime: was,
                        target_account_id: to,
                        ..
                    },
                    Strategy::SwitchCli {
                        runtime,
                        target_account_id,
                        ..
                    },
                ) => was == runtime && to == target_account_id,
                _ => false,
            };
            same && row.target_unavailable == Some(Unavailable::CliChanged)
        });
        // Only the agent asked about, and only what is not shown yet.
        let newer = |entry: &AgentStrategy, at: u64| {
            entry.registration_id == registration_id && at > shown_at
        };
        match sent {
            Ok(saved) => {
                if let Some(row) = row
                    && newer(&saved.entry, saved.revision)
                {
                    *row = saved.entry;
                    held.ahead
                        .insert(registration_id.to_owned(), saved.revision);
                }
            }
            Err(failure) => {
                // Core's refusal says how the strategy stands, or where
                // the agent can move: shown at once.
                if let (Failure::Refused(refused), Some(row)) = (&failure, row) {
                    if let (Some(CurrentStrategy::Agent(current)), Some(at)) =
                        (&refused.current, refused.current_revision)
                        && newer(current, at)
                    {
                        *row = (**current).clone();
                        held.ahead.insert(registration_id.to_owned(), at);
                    }
                    if refused.reason.as_deref() == Some("target_not_valid") {
                        row.valid_targets = refused.valid_targets.clone();
                    }
                }
                self.set_notice(words::strategy_refusal(failure, agent, asked, moved_cli));
                self.unseen = true;
            }
        }
        // After success, a refusal or an unknown outcome alike, Core says
        // what holds now.
        self.read_strategies(cx);
        cx.notify();
    }

    /// Take Core's answer to a save or clear of a CLI's strategy. Updates the
    /// CLI's row when newer, blocks all strategy edits until the full list is
    /// read whole again, and leaves the revision to that list.
    fn planned_cli(
        &mut self,
        machine_id: &str,
        source_runtime: &str,
        asked: &Strategy,
        sent: Result<Saved<CliStrategy>, Failure>,
        cx: &mut Context<Self>,
    ) {
        let held = &mut self.strategies;
        held.saving = None;
        held.settling = true;
        held.stale |= held.reading;
        let revision = held.revision;
        let row = held
            .cli_list
            .iter_mut()
            .find(|entry| entry.machine_id == machine_id && entry.source_runtime == source_runtime);
        let newer = |entry: &CliStrategy, at: u64| {
            entry.machine_id == machine_id
                && entry.source_runtime == source_runtime
                && at > revision
        };
        match sent {
            Ok(saved) => {
                if let Some(row) = row
                    && newer(&saved.entry, saved.revision)
                {
                    *row = saved.entry;
                }
            }
            Err(failure) => {
                if let (Failure::Refused(refused), Some(row)) = (&failure, row) {
                    if let (Some(CurrentStrategy::Cli(current)), Some(at)) =
                        (&refused.current, refused.current_revision)
                        && newer(current, at)
                    {
                        *row = (**current).clone();
                    }
                    if refused.reason.as_deref() == Some("target_not_valid") {
                        row.valid_targets = refused.valid_targets.clone();
                    }
                }
                self.set_notice(words::cli_strategy_refusal(failure, source_runtime, asked));
                self.unseen = true;
            }
        }
        // After success, a refusal or an unknown outcome alike, Core's full
        // list says what holds now (including dropping cleared unmanaged rows
        // and updating inherited agent rows).
        self.read_strategies(cx);
        cx.notify();
    }

    /// Mark any held strategy list or in-flight read as needing a fresh full
    /// read before edits can proceed, without patching local rows.
    fn invalidate_strategies(&mut self) {
        let held = &mut self.strategies;
        if held.reading || !held.list.is_empty() || !held.cli_list.is_empty() {
            held.settling = true;
            held.stale |= held.reading;
        }
    }

    /// Take an agent's strategy as the stream sent it: saved or cleared,
    /// here or elsewhere, or its move come further. As with the answer to
    /// a save, its row is shown unless a newer one is, the revision
    /// is left to the list, and no strategy can be changed until that is
    /// read whole again. A move's progress comes at the revision held, so
    /// a read under way can't be told from one sent before it, and is not
    /// shown. While hidden or off the Agents tab, an event invalidates any
    /// held list or in-flight read without patching so returning waits for a
    /// fresh full list.
    fn take_strategy(&mut self, saved: Saved, cx: &mut Context<Self>) {
        self.invalidate_strategies();
        if self.tab != Tab::Agents || !self.visible.get() {
            return;
        }
        let held = &mut self.strategies;
        let registration_id = saved.entry.registration_id.clone();
        let shown_at = held.shown_at(&registration_id);
        let row = held
            .list
            .iter_mut()
            .find(|entry| entry.registration_id == registration_id);
        if let Some(row) = row
            && saved.revision >= shown_at
        {
            *row = saved.entry;
            held.ahead.insert(registration_id, saved.revision);
        }
        self.read_strategies(cx);
        cx.notify();
    }

    /// Invalidate on `account.cli_strategy` without patching local rows:
    /// both agent and CLI editors wait until a fresh full list is read.
    fn take_cli_strategy_changed(&mut self, _changed: CliStrategyChanged, cx: &mut Context<Self>) {
        self.invalidate_strategies();
        if self.tab != Tab::Agents || !self.visible.get() {
            return;
        }
        self.read_strategies(cx);
        cx.notify();
    }

    /// Give the agent's strategy line a field naming the model it runs on
    /// `target`, another CLI's account, starting from `model`.
    fn name_model(
        &mut self,
        registration_id: &str,
        target: &ValidTarget,
        model: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.planning = None;
        cx.notify();
        if !self.plannable(registration_id) {
            return;
        }
        self.open_model_field(
            StrategyTarget::Agent(registration_id.to_owned()),
            target,
            model,
            window,
            cx,
        );
    }

    /// Give a CLI's strategy row a field naming the model its agents run on
    /// `target`, another CLI's account, starting from `model`.
    fn name_cli_model(
        &mut self,
        machine_id: &str,
        source_runtime: &str,
        target: &ValidTarget,
        model: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.planning = None;
        cx.notify();
        if !self.cli_plannable(machine_id, source_runtime)
            || !self.cli_switchable(machine_id, source_runtime)
        {
            return;
        }
        let Some(entry) = self.cli_strategy(machine_id, source_runtime) else {
            return;
        };
        if target.runtime == entry.source_runtime
            || !entry.valid_targets.iter().any(|valid| {
                valid.runtime == target.runtime && valid.account_id == target.account_id
            })
        {
            return;
        }
        self.open_model_field(
            StrategyTarget::Cli {
                machine_id: machine_id.to_owned(),
                source_runtime: source_runtime.to_owned(),
            },
            target,
            model,
            window,
            cx,
        );
    }

    fn open_model_field(
        &mut self,
        row_target: StrategyTarget,
        target: &ValidTarget,
        model: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let field = cx.new(|cx| NameField::new(model, window, cx));
        let events = cx.subscribe(&field, |pane, field, event, cx| match event {
            NameEvent::Save => {
                let model = field.read(cx).value().trim().to_owned();
                pane.finish_model(model, cx);
            }
            NameEvent::Cancel => {
                pane.modelling = None;
                cx.emit(super::KeysBack);
                cx.notify();
            }
            NameEvent::Changed(_) => cx.notify(),
        });
        self.modelling = Some(Modelling {
            target: row_target,
            runtime: target.runtime.clone(),
            account: target.account_id.clone(),
            label: target.label.clone(),
            field,
            _events: events,
            at: self.strategies.drawn,
        });
    }

    /// Save the move with the model typed; an empty one changes nothing.
    /// While a strategy can't be saved yet, the field stays open with the
    /// model typed.
    fn finish_model(&mut self, model: String, cx: &mut Context<Self>) {
        let Some(modelling) = &self.modelling else {
            return;
        };
        if model.chars().count() > words::MODEL_LIMIT {
            self.set_notice(words::MODEL_LONG.into());
            cx.notify();
            return;
        }
        if !model.is_empty() {
            match &modelling.target {
                StrategyTarget::Agent(registration_id) => {
                    if !self.plannable(registration_id) {
                        self.set_notice(words::MODEL_WAITS.into());
                        cx.notify();
                        return;
                    }
                }
                StrategyTarget::Cli {
                    machine_id,
                    source_runtime,
                } => {
                    if self.cli_strategy(machine_id, source_runtime).is_none()
                        || !self.cli_machine_available(machine_id)
                        || !self.cli_switchable(machine_id, source_runtime)
                    {
                        self.modelling = None;
                        cx.emit(super::KeysBack);
                        cx.notify();
                        return;
                    }
                    if !self.cli_plannable(machine_id, source_runtime) {
                        self.set_notice(words::MODEL_WAITS.into());
                        cx.notify();
                        return;
                    }
                    let moved = Strategy::SwitchCli {
                        runtime: modelling.runtime.clone(),
                        model: model.clone(),
                        target_account_id: modelling.account.clone(),
                    };
                    if !self
                        .cli_strategy(machine_id, source_runtime)
                        .is_some_and(|entry| valid_cli_target(entry, &moved))
                    {
                        self.set_notice(words::MODEL_TARGET_GONE.into());
                        cx.notify();
                        return;
                    }
                }
            }
        }
        let Some(Modelling {
            target,
            runtime,
            account,
            at,
            ..
        }) = self.modelling.take()
        else {
            return;
        };
        cx.emit(super::KeysBack);
        cx.notify();
        if !model.is_empty() {
            let strategy = Strategy::SwitchCli {
                runtime,
                model,
                target_account_id: account,
            };
            match target {
                StrategyTarget::Agent(registration_id) => {
                    self.plan_against(&registration_id, Plan::Kind(strategy), at, cx);
                }
                StrategyTarget::Cli {
                    machine_id,
                    source_runtime,
                } => {
                    self.plan_cli_against(
                        &machine_id,
                        &source_runtime,
                        Plan::Kind(strategy),
                        at,
                        cx,
                    );
                }
            }
        }
    }

    /// What `runtime` still needs on the machine shown before Core keeps
    /// an account for all its agents, in words; nothing once settled.
    fn migration_note(&self, runtime: &str) -> Option<String> {
        let entry = self
            .migration
            .entries
            .iter()
            .find(|entry| entry.machine_id == self.chosen && entry.runtime == runtime)?;
        let local = self.chosen == self.local();
        words::migration_note(entry, &self.machine_name(&self.chosen), local)
    }

    /// Read the profile's machines.
    fn read_machines(&mut self, cx: &mut Context<Self>) {
        if self.machines.reading {
            return;
        }
        self.machines.reading = true;
        let connection = self.connection.clone();
        let read = crate::desktop::profile_reads::owned(cx, &self.connection, move || {
            connection.machines()
        });
        cx.spawn(async move |this, cx| {
            let read = read.await.unwrap_or(Err(Error::Unavailable));
            let _ = this.update(cx, |pane, cx| {
                pane.machines.reading = false;
                // Polls with the same outcome need no redraw or dialog update.
                match read {
                    Ok(list) if list == pane.machines.list => {
                        if pane.machines.error.take().is_none() {
                            return;
                        }
                    }
                    Ok(list) => {
                        pane.machines.error = None;
                        // Machines first seen, listed again or back online:
                        // their accounts are as old as their last reading.
                        // The one the app runs on is asked as the view shows.
                        let new: Vec<String> = list
                            .iter()
                            .filter(|machine| {
                                let was = pane.machines.list.iter().any(|m| m.id == machine.id);
                                machine.id != pane.local() && (!was || pane.offline(&machine.id))
                            })
                            .map(|machine| machine.id.clone())
                            .collect();
                        pane.machines.list = list;
                        pane.prune_strategy_editors();
                        // Closed meanwhile, it asks them all once shown again.
                        for machine in new {
                            if pane.visible.get() && !pane.offline(&machine) {
                                pane.read(machine.clone(), cx);
                                pane.ask(machine, cx);
                            }
                        }
                        // A chosen machine that left the profile gives way.
                        if pane.listed_machine(&pane.chosen).is_none() {
                            let local = pane.local().to_owned();
                            pane.choose_machine(local, cx);
                        }
                    }
                    Err(error) if error.home_is_away() => {
                        if pane.machines.error.take().is_none() {
                            return;
                        }
                    }
                    Err(error) => {
                        let message = match error {
                            _ if !pane.machines.list.is_empty() => {
                                "Couldn't refresh machines. Showing the last known list."
                            }
                            Error::Unsupported | Error::Refused(404) => {
                                "Core doesn't support listing machines for this profile."
                            }
                            _ => {
                                "Couldn't load this profile's machines. Showing only this machine."
                            }
                        };
                        if pane.machines.error.replace(message) == Some(message) {
                            return;
                        }
                    }
                }
                // Discovery can invalidate a choice even with no account event.
                if let Some((dialog, _)) = &pane.sign_in {
                    let spots = pane.spots();
                    dialog.update(cx, |dialog, cx| dialog.machines(spots, cx));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Read every machine that isn't offline.
    fn read_all(&mut self, cx: &mut Context<Self>) {
        for machine in self.listed() {
            if !self.offline(&machine.id) {
                self.read(machine.id, cx);
            }
        }
    }

    /// Escape closes what is open over the tab. Returns whether it did.
    pub(super) fn escape(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some((dialog, _)) = &self.sign_in {
            dialog.update(cx, |dialog, cx| dialog.close(cx));
            return true;
        }
        if self.menu.take().is_some()
            || self.popup.take().is_some()
            || self.planning.take().is_some()
            || self.modelling.take().is_some()
            || self.removing.take().is_some()
            || self.renaming.take().is_some()
        {
            cx.notify();
            return true;
        }
        if std::mem::take(&mut self.opened) {
            cx.notify();
            return true;
        }
        false
    }

    /// Refresh: have Core read the shown machine's accounts from their
    /// providers, and read the machine again.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.ask(self.machine(), cx);
    }

    /// Have Core read `machine`'s accounts from their providers, whether
    /// or not an agent runs on them, then read the machine. Core reuses a
    /// recent reading and sends the new ones as changes, so asking is
    /// cheap; one that keeps no route for it is only read.
    fn ask(&mut self, machine: String, cx: &mut Context<Self>) {
        let held = self.held.entry(machine.clone()).or_default();
        if held.asking {
            return;
        }
        held.asking = true;
        let connection = self.connection.clone();
        let of = machine.clone();
        let asked = crate::desktop::profile_reads::owned(cx, &self.connection, move || {
            connection.refresh_accounts(&of)
        });
        cx.spawn(async move |this, cx| {
            let asked = asked
                .await
                .unwrap_or(Err(Failure::Connection(Error::Unavailable)));
            let _ = this.update(cx, |pane, cx| {
                let Some(held) = pane.held.get_mut(&machine) else {
                    return;
                };
                held.asking = false;
                // A read behind what Core said it is checking reads again.
                if let Ok(asked) = asked {
                    pane.announced(&machine, asked.revision, cx);
                }
                cx.notify();
                // Not a machine that left or went offline meanwhile.
                let listed = pane.listed().iter().any(|listed| listed.id == machine);
                if listed && !pane.offline(&machine) {
                    pane.read(machine, cx);
                }
            });
        })
        .detach();
    }

    /// Core said `machine`'s accounts are at `revision`, in a change or in
    /// its answer to being asked. Returns whether that is newer than what
    /// is shown: the controls wait for a read that reaches it, with tries
    /// of its own, and an Add dialog on the machine starts nothing new
    /// meanwhile.
    fn announced(&mut self, machine: &str, revision: u64, cx: &mut Context<Self>) -> bool {
        let held = self.held.entry(machine.to_owned()).or_default();
        let shown = held.snapshot.as_ref().map_or(0, |s| s.revision);
        if revision <= shown {
            return false;
        }
        if revision > held.wanted {
            held.behind = 0;
        }
        held.wanted = held.wanted.max(revision);
        if let Some((dialog, _)) = &self.sign_in
            && dialog.read(cx).machine() == machine
        {
            dialog.update(cx, |dialog, cx| dialog.hold(cx));
        }
        true
    }

    /// Ask for every machine that isn't offline, as the view is shown.
    fn ask_all(&mut self, cx: &mut Context<Self>) {
        for machine in self.listed() {
            if !self.offline(&machine.id) {
                self.ask(machine.id, cx);
            }
        }
    }

    /// Read `machine`'s snapshot. A read asked for while one is under way
    /// follows it.
    fn read(&mut self, machine: String, cx: &mut Context<Self>) {
        let held = self.held.entry(machine.clone()).or_default();
        if held.reading {
            held.again = true;
            return;
        }
        held.reading = true;
        // The alert changes this read is asked for after.
        let counted = held.recount;
        let connection = self.connection.clone();
        // Under the agent's name now: it may have been renamed since.
        let restarts: Vec<_> = self
            .restarts
            .iter()
            .filter(|(_, (on, ..))| *on == machine)
            .map(|(key, (_, agent, id))| {
                let agent = self
                    .binding(&machine, &key.0, &key.1)
                    .map_or_else(|| agent.clone(), |binding| binding.agent.clone());
                (key.clone(), agent, *id)
            })
            .collect();
        // Submit the snapshot first so it can run alongside restart histories
        // within the profile limit. Show it only after all histories return.
        let of = machine.clone();
        let snapshot = crate::desktop::profile_reads::owned(cx, &self.connection, move || {
            connection.runtime_accounts(&of, None)
        });
        let histories: Vec<_> = restarts
            .into_iter()
            .map(|(key, agent, id)| {
                let connection = self.connection.clone();
                let name = agent.clone();
                let history =
                    crate::desktop::profile_reads::owned(cx, &self.connection, move || {
                        connection.agent_restart(&name, id)
                    });
                async move {
                    let restarted = history
                        .await
                        .unwrap_or(Err(Failure::Connection(Error::Unavailable)));
                    (key, agent, id, restarted)
                }
            })
            .collect();
        let read = async move {
            let restarts = futures::future::join_all(histories).await;
            (
                snapshot
                    .await
                    .unwrap_or(Err(Failure::Connection(Error::Unavailable))),
                restarts,
            )
        };
        cx.spawn(async move |this, cx| {
            let (read, restarts) = read.await;
            let behind = this.update(cx, |pane, cx| {
                let held = pane.held.entry(machine.clone()).or_default();
                held.reading = false;
                // Clear a painted indicator only when the last read ends.
                // Most background reads start and finish between draws.
                let finished_refresh = !held.again
                    && !held.asking
                    && pane
                        .refreshing_drawn
                        .take_if(|on| on.as_str() == machine)
                        .is_some();
                // Whether this read's bindings are the ones shown: only they
                // can say a missing restart was read under the agent's name.
                let fresh = read.as_ref().is_ok_and(|read| {
                    held.snapshot
                        .as_ref()
                        .is_none_or(|shown| shown.revision <= read.revision)
                });
                let changed = fresh && read.as_ref().ok() != held.snapshot.as_ref();
                // A reply can release controls or finish a restart even
                // when it brings the same snapshot.
                let status = |pane: &Self| {
                    let held = pane.held_of(&machine);
                    (
                        held.current(),
                        held.stale(),
                        held.owed(),
                        held.awaiting.is_some(),
                        held.error.clone(),
                        held.unreadable,
                        pane.menu.is_some(),
                        pane.pinning.is_some(),
                        pane.restarts.len(),
                        pane.untracked.clone(),
                    )
                };
                let before = status(pane);
                let behind = pane.apply(&machine, read, counted);
                // Against the bindings just read, so a name reused since is
                // not taken for the agent's. Every failure is named.
                for (key, agent, id, restarted) in restarts {
                    if let Some(failed) =
                        pane.follow_restart(&machine, key, &agent, id, restarted, fresh)
                    {
                        pane.failures.push(failed);
                        pane.unseen = true;
                    }
                }
                pane.sync_dialog(&machine, fresh, cx);
                pane.pin_next(cx);
                if changed || finished_refresh || before != status(pane) {
                    cx.notify();
                }
                let held = pane.held.entry(machine.clone()).or_default();
                if std::mem::take(&mut held.again) {
                    pane.read(machine.clone(), cx);
                    return false;
                }
                behind
            });
            if matches!(behind, Ok(true)) {
                cx.background_executor().timer(BEHIND_EVERY).await;
                let _ = this.update(cx, |pane, cx| pane.read(machine, cx));
            }
        })
        .detach();
    }

    /// Take a read of `machine`, asked for after `counted` changes of its
    /// alerts; returns whether it is behind the newest revision an event
    /// announced, so the pane reads again.
    fn apply(&mut self, machine: &str, read: Result<Snapshot, Failure>, counted: u64) -> bool {
        let shown = machine == self.chosen;
        let held = self.held.entry(machine.to_owned()).or_default();
        match read {
            Ok(snapshot) => {
                // An older snapshot than the one shown is ignored, and
                // leaves a failed read's warning standing.
                let older = held
                    .snapshot
                    .as_ref()
                    .is_some_and(|shown| shown.revision > snapshot.revision);
                if !older {
                    // A restart of an agent no longer there, or a dismissed
                    // login now gone, is let go.
                    self.restarts
                        .retain(|(registration_id, runtime), (on, ..)| {
                            on != machine
                                || snapshot.agents.iter().any(|binding| {
                                    binding.registration_id == *registration_id
                                        && binding.runtime == *runtime
                                })
                        });
                    self.untracked
                        .retain(|key, _| self.restarts.contains_key(key));
                    held.error = None;
                    held.unreadable = false;
                    held.counted = held.counted.max(counted);
                    held.snapshot = Some(snapshot);
                }
                if let (Some(awaiting), Some(shown)) = (&held.awaiting, &held.snapshot)
                    && awaiting.seen(shown)
                {
                    held.awaiting = None;
                }
                let revision = held.snapshot.as_ref().map_or(0, |s| s.revision);
                // A few quick tries; after them the view stays stale, its
                // controls held, until a later read reaches the revision.
                let behind = revision < held.wanted;
                if behind {
                    held.behind = held.behind.saturating_add(1);
                } else {
                    (held.wanted, held.behind) = (0, 0);
                }
                let tries = held.behind;
                if shown {
                    self.keep_selection();
                }
                // A menu for an agent that is gone, or can't be pinned now,
                // closes.
                if let Some((on, registration_id, runtime)) = self.menu.clone()
                    && on == machine
                    && !self.pinnable(&on, &registration_id, &runtime)
                {
                    self.menu = None;
                }
                self.prune_strategy_editors();
                behind && tries <= BEHIND_TRIES
            }
            // The profile's line says it, and what was read stays.
            Err(failure) if failure.home_is_away() => {
                (held.error, held.unreadable) = (None, false);
                false
            }
            Err(failure) => {
                held.unreadable = words::unreadable_failure(&failure);
                held.error = Some(words::failure(&failure));
                if self.menu.as_ref().is_some_and(|(on, ..)| on == machine) {
                    self.menu = None;
                }
                self.prune_strategy_editors();
                false
            }
        }
    }

    /// Let go of a held restart once it ended; returns why one failed. One
    /// that can't be read, or is missing from a history not confirmed by
    /// a fresh read to be the agent's under that name, is held on.
    fn follow_restart(
        &mut self,
        machine: &str,
        key: (String, String),
        agent: &str,
        id: i64,
        restarted: Result<Option<Restarted>, Failure>,
        fresh: bool,
    ) -> Option<String> {
        if !matches!(
            self.restarts.get(&key),
            Some((on, _, tracked_id)) if on == machine && *tracked_id == id
        ) {
            return None;
        }
        // Held while unreadable, so no second restart, and said so.
        if restarted.is_ok() {
            self.untracked.remove(&key);
        }
        match restarted {
            Err(_) => {
                self.untracked.insert(key, agent.to_owned());
                None
            }
            Ok(Some(Restarted {
                status: RestartStatus::Pending,
                ..
            })) => None,
            Ok(Some(Restarted {
                status: RestartStatus::Failed,
                result,
            })) => {
                self.restarts.remove(&key);
                Some(words::restart_failed(agent, result.reason.as_deref()))
            }
            Ok(None)
                if !fresh
                    || self
                        .binding(machine, &key.0, &key.1)
                        .is_some_and(|binding| binding.agent != agent) =>
            {
                None
            }
            // Pushed out of the history read: how it ended isn't known.
            Ok(None) => {
                self.restarts.remove(&key);
                Some(words::restart_lost(agent))
            }
            Ok(Some(_)) => {
                self.restarts.remove(&key);
                None
            }
        }
    }

    /// Whether a sign-in is open, a change, a strategy's save or an
    /// alert's dismissal is in flight, a restart is followed, or what Core
    /// answered is not yet seen: a profile switch must not drop the pane.
    pub(in crate::desktop) fn unfinished(&self) -> bool {
        self.sign_in.is_some()
            || self.pinning.is_some()
            || self.sending.is_some()
            || self.strategies.saving.is_some()
            || !self.alerts.dismissing.is_empty()
            || !self.restarts.is_empty()
            || self.showing.is_some()
            || self.unseen
    }

    /// The picker can open even if only another machine allows sign-in.
    pub(in crate::desktop) fn can_sign_in(&self) -> bool {
        self.listed()
            .iter()
            .any(|machine| self.sign_in_pool(&machine.id, None))
    }

    fn signs_in(&self, machine: &str, runtime: &str) -> bool {
        self.sign_in_pool(machine, Some(runtime))
    }

    fn sign_in_pool(&self, machine: &str, runtime: Option<&str>) -> bool {
        let local = machine == self.local();
        (local || self.remote_available(machine))
            && self
                .held_of(machine)
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| {
                    snapshot.runtimes.iter().any(|pool| {
                        runtime.is_none_or(|name| name == pool.runtime) && pool.can_sign_in(local)
                    })
                })
    }

    /// Whether another machine was online when the machines were last read:
    /// a read that failed says nothing of it.
    fn remote_available(&self, machine: &str) -> bool {
        self.machines
            .list
            .iter()
            .any(|m| m.id == machine && m.state == MachineState::Online)
    }

    /// The machines the sign-in dialog lists.
    fn spots(&self) -> Vec<sign_in::Spot> {
        self.listed()
            .into_iter()
            .map(|machine| sign_in::Spot {
                unavailable: machine.id != self.local() && !self.remote_available(&machine.id),
                place: self.place(&machine.id),
            })
            .collect()
    }

    fn place(&self, machine: &str) -> sign_in::Place {
        sign_in::Place {
            machine: machine.to_owned(),
            name: self.machine_name(machine),
            local: machine == self.local(),
        }
    }

    /// Give the dialog `machine`'s accounts as last read, when it has that
    /// machine picked.
    fn sync_dialog(&self, machine: &str, fresh: bool, cx: &mut Context<Self>) {
        let Some((dialog, _)) = &self.sign_in else {
            return;
        };
        if dialog.read(cx).machine() != machine {
            return;
        }
        let held = self.held_of(machine);
        if let Some(snapshot) = &held.snapshot {
            let writable = self.writable(machine);
            // A queued reread may have been requested after this one began.
            dialog.update(cx, |dialog, cx| {
                dialog.sync(snapshot, writable, fresh && !held.again, cx)
            });
        } else if held.error.is_some() {
            dialog.update(cx, |dialog, cx| dialog.hold(cx));
        }
    }

    /// Pin the next agent chosen for an account just added, once its
    /// machine's snapshot shows the last change.
    fn pin_next(&mut self, cx: &mut Context<Self>) {
        let Some(machine) = self.pinning.as_ref().map(|p| p.machine.clone()) else {
            return;
        };
        if !self.writable(&machine) {
            return;
        }
        let now = self
            .held_of(&machine)
            .snapshot
            .as_ref()
            .map(|s| s.config_revision);
        let Some(pinning) = &mut self.pinning else {
            return;
        };
        if pinning.changes.is_empty() {
            self.pinning = None;
            return;
        }
        let expected = match pinning.after {
            Some(after) if now != Some(after) => {
                // Another change came between: what is left isn't sent over it.
                self.pinning = None;
                self.set_notice(words::PINNING_STOPPED.into());
                self.unseen = true;
                cx.notify();
                return;
            }
            Some(after) => after,
            None => self.held_of(&machine).drawn,
        };
        let Some(change) = self.pinning.as_mut().and_then(|p| p.changes.pop()) else {
            return;
        };
        self.send_against(machine, change, expected, cx);
    }

    /// Open the Add an account dialog on the machine shown: for `runtime`
    /// alone, or for a CLI the owner picks.
    pub(in crate::desktop) fn add_account(
        &mut self,
        runtime: Option<String>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let machine = self.machine();
        self.add_account_on(machine, runtime, window, cx);
    }

    /// Keep the selected destination even when sign-in there is unavailable.
    fn add_account_on(
        &mut self,
        machine: String,
        runtime: Option<String>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.sign_in.is_some() || self.pinning.is_some() {
            return;
        }
        let local = machine == self.local();
        let snapshot = self.held_of(&machine).snapshot.as_ref();
        let writable = self.writable(&machine);
        let (place, spots) = (self.place(&machine), self.spots());
        let connection = self.connection.clone();
        let visible = self.visible.clone();
        let dialog = cx.new(|cx| {
            sign_in::Dialog::add(
                connection,
                spots,
                place,
                visible,
                snapshot.map(|snapshot| (snapshot, writable)),
                runtime,
                window,
                cx,
            )
        });
        self.open_sign_in(dialog, window, cx);
        if !local && self.remote_available(&machine) {
            self.read(machine, cx);
        }
    }

    /// Sign `agent` in on `machine`, where it runs `runtime`, as its pane
    /// asks: to its account again, or to its CLI's first there. Core says
    /// which, and who shares the login.
    pub(in crate::desktop) fn sign_in_agent(
        &mut self,
        agent: &str,
        machine: &str,
        runtime: &str,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.sign_in.is_some() || self.pinning.is_some() {
            return;
        }
        self.choose_machine(machine.to_owned(), cx);
        let snapshot = self.held_of(machine).snapshot.as_ref();
        let writable = self.writable(machine);
        let (place, spots) = (self.place(machine), self.spots());
        let connection = self.connection.clone();
        let visible = self.visible.clone();
        let (agent, runtime) = (agent.to_owned(), runtime.to_owned());
        let dialog = cx.new(|cx| {
            sign_in::Dialog::for_agent(
                connection,
                spots,
                place,
                visible,
                snapshot.map(|snapshot| (snapshot, writable)),
                agent,
                runtime,
                window,
                cx,
            )
        });
        self.open_sign_in(dialog, window, cx);
    }

    /// Sign in to `account`, on the machine shown, again.
    fn sign_in_again(
        &mut self,
        account: &Account,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let machine = self.machine();
        let local = machine == self.local();
        let writable = self.writable(&machine);
        if self.sign_in.is_some()
            || (!local && !self.remote_available(&machine))
            || !writable
            || !self
                .snapshot()
                .is_some_and(|snapshot| snapshot.renewable(&account.runtime, local))
        {
            return;
        }
        let snapshot = self.held_of(&machine).snapshot.as_ref();
        let (place, spots) = (self.place(&machine), self.spots());
        let connection = self.connection.clone();
        let visible = self.visible.clone();
        let dialog = cx.new(|cx| {
            sign_in::Dialog::renew(
                connection,
                spots,
                place,
                visible,
                snapshot.map(|snapshot| (snapshot, writable)),
                account,
                window,
                cx,
            )
        });
        self.open_sign_in(dialog, window, cx);
    }

    fn open_sign_in(
        &mut self,
        dialog: gpui::Entity<sign_in::Dialog>,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) {
        self.menu = None;
        self.removing = None;
        let ended = cx.subscribe(&dialog, |pane, dialog, ended: &sign_in::Ended, cx| {
            // Its own machine, whichever is shown now.
            let machine = dialog.read(cx).machine().to_owned();
            match ended {
                sign_in::Ended::SignedIn { account } => {
                    if machine == pane.chosen {
                        let runtime = dialog.read(cx).runtime.clone();
                        pane.showing = account.clone().map(|id| (runtime, id));
                    }
                    pane.read(machine.clone(), cx);
                    // What is left on it was last read with the login before.
                    pane.ask(machine, cx);
                    pane.read_migration(cx);
                }
                sign_in::Ended::Closed => pane.sign_in = None,
                sign_in::Ended::Apply {
                    runtime,
                    account,
                    make_default,
                    agents,
                } => {
                    if !pane.writable(&machine) {
                        dialog.update(cx, |dialog, cx| dialog.apply_waits(cx));
                        if !pane.offline(&machine) {
                            pane.read(machine, cx);
                        }
                        cx.notify();
                        return;
                    }
                    pane.sign_in = None;
                    let mut changes: Vec<Change> = agents
                        .iter()
                        .map(|registration_id| Change::Pin {
                            registration_id: registration_id.clone(),
                            runtime: runtime.clone(),
                            account: Some(account.clone()),
                        })
                        .collect();
                    if *make_default {
                        changes.push(Change::MakeDefault(account.clone()));
                    }
                    // Popped from the end: the first chosen goes first.
                    changes.reverse();
                    pane.pinning = Some(Pinning {
                        machine,
                        changes,
                        after: None,
                    });
                    pane.pin_next(cx);
                }
            }
            cx.notify();
        });
        // A machine picked in the dialog is read, and its accounts given back.
        let picked = cx.subscribe(&dialog, |pane, _, picked: &sign_in::Picked, cx| {
            let machine = picked.0.clone();
            if machine == pane.local() {
                pane.sync_dialog(&machine, true, cx);
            }
            if !pane.offline(&machine) {
                pane.read(machine, cx);
            }
        });
        let keys = cx.subscribe_in(
            &dialog,
            window,
            |_, _, field: &sign_in::FieldClosed, window, cx| {
                // Core can finish while the owner is typing somewhere else.
                if field.0.is_focused(window) {
                    cx.emit(super::KeysBack);
                }
            },
        );
        self.sign_in = Some((dialog, [ended, keys, picked]));
        cx.notify();
    }

    /// Show an account just made once a read has it; else keep the shown
    /// account while it exists, else show the first.
    fn keep_selection(&mut self) {
        let Some(snapshot) = self
            .held
            .get(&self.chosen)
            .and_then(|h| h.snapshot.as_ref())
        else {
            return;
        };
        if let Some((_, id)) =
            self.showing.take_if(|(runtime, id)| match runtime {
                Some(runtime) => {
                    let in_target = snapshot.runtimes.iter().any(|pool| {
                        pool.runtime == *runtime && pool.items.iter().any(|a| a.id == *id)
                    });
                    let in_other = snapshot.runtimes.iter().any(|pool| {
                        pool.runtime != *runtime && pool.items.iter().any(|a| a.id == *id)
                    });
                    in_target && !in_other
                }
                None => snapshot.account(id).is_some(),
            })
        {
            self.selected = Some(id);
            // Kept through a profile switch until it is seen.
            self.unseen |= !self.visible.get();
        }
        if self
            .selected
            .as_ref()
            .is_some_and(|id| snapshot.account(id).is_some())
        {
            return;
        }
        self.selected = words::ordered(snapshot)
            .flat_map(|pool| pool.items.iter())
            .next()
            .map(|account| account.id.clone());
    }

    #[cfg(test)]
    pub(in crate::desktop) fn selected_id(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Whether a change on the machine shown can be sent now.
    #[cfg(test)]
    fn writable_here(&self) -> bool {
        self.writable(&self.chosen)
    }

    fn selected_account(&self) -> Option<&Account> {
        self.snapshot()?.account(self.selected.as_deref()?)
    }

    /// Whether a change on `machine` can be sent now: it is online, its
    /// snapshot is fresh, shows the last change Core made, and nothing else
    /// is in flight.
    fn writable(&self, machine: &str) -> bool {
        !self.offline(machine) && self.held_of(machine).current() && self.sending.is_none()
    }

    /// Show the account `id` on the Accounts tab; the first stands in once
    /// a read lacks it.
    pub(in crate::desktop) fn select(&mut self, id: String, cx: &mut Context<Self>) {
        self.opened = true;
        // A later choice wins over an account still waiting for its read.
        self.showing = None;
        if self.selected.as_ref() != Some(&id) {
            self.selected = Some(id);
            self.removing = None;
            self.renaming = None;
        }
        cx.notify();
    }

    /// Open the account `id`'s row, or close it when it is the one open.
    fn toggle_account(&mut self, id: String, cx: &mut Context<Self>) {
        if self.opened && self.selected.as_ref() == Some(&id) {
            self.opened = false;
            self.removing = None;
            cx.notify();
        } else {
            self.select(id, cx);
        }
    }

    /// Show the account `id` of `machine` on the Accounts tab: at once, or
    /// when a read has it.
    pub(in crate::desktop) fn show_account(
        &mut self,
        machine: String,
        id: String,
        cx: &mut Context<Self>,
    ) {
        self.choose_machine(machine, cx);
        if self.snapshot().is_some_and(|s| s.account(&id).is_some()) {
            self.select(id, cx);
        } else {
            self.opened = true;
            self.showing = Some((None, id));
        }
        cx.emit(ShowTab(Tab::Accounts));
        cx.notify();
    }

    /// Send `change` on `machine` to Core against the configuration
    /// revision drawn, then read again whatever Core answered.
    fn send(&mut self, machine: String, change: Change, cx: &mut Context<Self>) {
        let expected = self.held_of(&machine).drawn;
        self.send_against(machine, change, expected, cx);
    }

    fn dispatch_change(
        change: Change,
        executor: &gpui::BackgroundExecutor,
        connection: Connection,
        machine: String,
        expected: u64,
    ) -> Task<Result<Sent, Failure>> {
        // Core checks the login on its machine and deletes it before it answers a
        // removal, which can take minutes, as a restart can.
        let slow = matches!(change, Change::Restart { .. } | Change::Remove(_));
        let request = uuid::Uuid::now_v7().simple().to_string();
        let send = move || {
            let id = request.as_str();
            match change {
                Change::MakeDefault(account) => connection
                    .make_default_account(&machine, &account, expected, id)
                    .map(|written| Sent::awaiting(Awaiting::Written(written))),
                Change::Remove(account) => connection
                    .remove_account(&machine, &account, expected, id)
                    .map(|()| Sent::awaiting(Awaiting::Removal { account, expected })),
                Change::Pin {
                    registration_id,
                    runtime,
                    account,
                } => connection
                    .pin_account(
                        &machine,
                        &registration_id,
                        &runtime,
                        account.as_deref(),
                        expected,
                        id,
                    )
                    .map(|written| Sent::awaiting(Awaiting::Written(written))),
                Change::Restart { selection } => {
                    // Older Core peers do not check whether the agent is still running
                    // at guarded admission; recheck the live snapshot before posting
                    // `start: true` so intentionally stopped work is never restarted.
                    let Ok(latest) = connection.runtime_accounts(&machine, None) else {
                        return Err(Failure::Refused(Box::new(Refusal {
                            message: words::RESTART_UNCHECKED.into(),
                            ..Refusal::default()
                        })));
                    };
                    let current = latest
                        .agents
                        .iter()
                        .find(|binding| {
                            binding.registration_id == selection.registration_id
                                && binding.runtime == selection.runtime
                        })
                        .filter(|binding| {
                            binding.mode == selection.mode
                                && binding.next_account_id.as_deref()
                                    == Some(selection.next_account_id.as_str())
                                && restartable(&latest, binding)
                        })
                        .map(|binding| binding.agent.clone());
                    let Some(current) = current else {
                        return Err(Failure::Refused(Box::new(Refusal {
                            message: words::RESTART_CHANGED.into(),
                            ..Refusal::default()
                        })));
                    };
                    connection
                        .restart_on_account(&current, &selection)
                        .map(|id| {
                            let key = (selection.registration_id, selection.runtime);
                            Sent {
                                restart: Some((key, (current, id))),
                                ..Sent::default()
                            }
                        })
                }
                Change::Rename { account, label } => connection
                    .rename_account(&machine, &account, &label, expected, id)
                    .map(|written| Sent::awaiting(Awaiting::Written(written))),
            }
        };
        if !slow {
            return executor.spawn(async move { send() });
        }
        // Keep the live selection check and the guarded restart on the same thread.
        let Some(reply) = super::apart("account-change", send) else {
            return Task::ready(Err(Failure::Refused(Box::new(Refusal {
                message: super::NOT_SENT.into(),
                ..Refusal::default()
            }))));
        };
        executor.spawn(async move {
            reply
                .await
                .unwrap_or(Err(Failure::Connection(Error::Unavailable)))
        })
    }

    /// Send `change` on `machine` against the configuration revision
    /// `expected`, then read again whatever Core answered.
    fn send_against(
        &mut self,
        machine: String,
        change: Change,
        expected: u64,
        cx: &mut Context<Self>,
    ) {
        if !self.writable(&machine) {
            return;
        }
        let removed = match &change {
            Change::Remove(account) => Some(account.clone()),
            _ => None,
        };
        self.sending = Some((machine.clone(), change.clone()));
        self.clear_notice();
        self.failures.clear();
        self.menu = None;
        self.removing = None;
        cx.notify();
        let sent = Self::dispatch_change(
            change,
            cx.background_executor(),
            self.connection.clone(),
            machine.clone(),
            expected,
        );
        cx.spawn(async move |this, cx| {
            let sent = sent.await;
            let _ = this.update(cx, |pane, cx| {
                pane.sending = None;
                match sent {
                    Ok(Sent { awaiting, restart }) => {
                        if let Some((key, (agent, id))) = restart {
                            pane.restarts.insert(key, (machine.clone(), agent, id));
                        }
                        let held = pane.held.entry(machine.clone()).or_default();
                        if let Some(Awaiting::Written(written)) = &awaiting {
                            held.wanted = held.wanted.max(written.revision);
                            if let Some(pinning) = &mut pane.pinning
                                && pinning.machine == machine
                            {
                                pinning.after = Some(written.config_revision);
                            }
                        }
                        held.awaiting = awaiting;
                    }
                    Err(failure) => {
                        // Agents still to pin to a new account wait for no
                        // refusal: what was pinned shows, and why not.
                        pane.pinning = None;
                        let held = pane.held.entry(machine.clone()).or_default();
                        if let Failure::Refused(refusal) = &failure {
                            held.floor = held.floor.max(refusal.current_revision.unwrap_or(0));
                        }
                        pane.notice = Some(words::refusal(
                            failure,
                            pane.held_of(&machine).snapshot.as_ref(),
                        ));
                        pane.notice_remove = removed.map(|account| (machine.clone(), account));
                        pane.unseen = true;
                    }
                }
                // After success, a refusal or an unknown outcome alike, the
                // snapshot says what holds now.
                pane.read(machine, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Give the account shown a name field in place of its name.
    fn rename(&mut self, account: &Account, window: &mut gpui::Window, cx: &mut Context<Self>) {
        if !self.writable(&self.chosen) {
            return;
        }
        let field = cx.new(|cx| NameField::new(&account.label, window, cx));
        let events = cx.subscribe(&field, |pane, field, event, cx| match event {
            NameEvent::Save => {
                let label = field.read(cx).value().trim().to_owned();
                pane.finish_rename(label, cx);
            }
            NameEvent::Cancel => {
                pane.renaming = None;
                cx.emit(super::KeysBack);
                cx.notify();
            }
            NameEvent::Changed(_) => cx.notify(),
        });
        self.removing = None;
        self.renaming = Some(Renaming {
            account: account.id.clone(),
            field,
            _events: events,
            from: account.label.clone(),
            at: self.held_of(&self.chosen).drawn,
        });
        cx.notify();
    }

    /// Send the new name; an empty or unchanged one changes nothing. While
    /// a change can't be sent, the field stays open with the name typed.
    fn finish_rename(&mut self, label: String, cx: &mut Context<Self>) {
        let Some(renaming) = &self.renaming else {
            return;
        };
        let unchanged = label.is_empty() || label == renaming.from;
        if !unchanged && !self.writable(&self.chosen) {
            self.set_notice(words::RENAME_WAITS.into());
            cx.notify();
            return;
        }
        let Some(Renaming { account, at, .. }) = self.renaming.take() else {
            return;
        };
        cx.emit(super::KeysBack);
        if !unchanged {
            self.send_against(self.machine(), Change::Rename { account, label }, at, cx);
        }
        cx.notify();
    }

    fn binding(&self, machine: &str, registration_id: &str, runtime: &str) -> Option<&Binding> {
        self.held_of(machine)
            .snapshot
            .as_ref()?
            .agents
            .iter()
            .find(|binding| {
                binding.registration_id == registration_id && binding.runtime == runtime
            })
    }

    pub(super) fn selection_key(&self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        if let Some((dialog, _)) = &self.sign_in {
            return dialog.update(cx, |dialog, cx| dialog.key(key, cx));
        }
        self.selection.borrow_mut().key(key, cx)
    }

    /// Whether the agent's account can be chosen now: it is shown, its CLI
    /// can pin, and a change can be sent.
    fn pinnable(&self, machine: &str, registration_id: &str, runtime: &str) -> bool {
        let Some(binding) = self.binding(machine, registration_id, runtime) else {
            return false;
        };
        self.writable(machine)
            && self
                .held_of(machine)
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| {
                    snapshot.runtimes.iter().any(|pool| {
                        pool.runtime == runtime
                            && pool.capabilities.pin
                            && (binding.pinned_account_id.is_some()
                                || !pool.items.is_empty()
                                || self.signs_in(machine, runtime))
                    })
                })
    }
}

/// What an agent's pane header says of the account it runs on.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::desktop) struct PaneAccount {
    /// The account's name without its CLI's, when it says more than the
    /// CLI's mark beside it: its owner named it, or the CLI has others here.
    pub tag: Option<String>,
    /// The account the agent moves to at its next start, when another.
    pub next: Option<String>,
    /// What is left of each window with a figure, drawn on hover.
    pub uses: Vec<PaneUse>,
    /// The limits of some models alone that are low or used up, said
    /// under them.
    pub scoped: Vec<String>,
    /// What is left on it in words: said on hover while no window has a
    /// figure.
    pub tip: String,
    /// Drawn in the attention colour: signed out, used up or low.
    pub low: bool,
    /// The machine to sign the agent in on, by ID, when its pane offers
    /// that: its account is signed out, or its CLI has none there yet.
    pub sign_in: Option<String>,
    /// The account's machine and ID, to show in Usage: it is signed out and
    /// its pane can't offer the sign-in.
    pub show: Option<(String, String)>,
    /// The machine its CLI's accounts are on, by ID.
    pub machine: String,
    /// Its CLI's accounts there, as the pane's account menu lists them.
    pub accounts: Vec<PaneChoice>,
}

/// One of the CLI's accounts in a pane's account menu.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::desktop) struct PaneChoice {
    pub id: String,
    pub name: String,
    /// The part left of the window it is read by, when known.
    pub left: Option<f32>,
    /// When that window is full again, said on hover:
    /// "Full again in 2h 36m", "Full again Sat".
    pub again: String,
    /// The account the agent moves to at its next start, else the one it
    /// runs on.
    pub on: bool,
}

/// A window of a pane's account, as its tooltip draws it.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::desktop) struct PaneUse {
    /// "Session" or "Week".
    pub name: &'static str,
    /// The part of it left.
    pub left: f32,
    /// Drawn in the attention colour.
    pub low: bool,
    /// When it is full again: "2h 36m", "Sat".
    pub again: String,
}

/// The account the agent registered as `registration_id` runs `runtime` on,
/// as Core verified its running launch; none while Core does not know it.
/// Never the default: an agent may run on another account until it
/// restarts. Where the app can sign in on the machine (`local` or not), a
/// signed-out account and a CLI with no account yet offer it.
pub(in crate::desktop) fn pane_account(
    snapshot: &Snapshot,
    registration_id: &str,
    runtime: &str,
    local: bool,
) -> Option<PaneAccount> {
    let binding = snapshot
        .agents
        .iter()
        .find(|binding| binding.registration_id == registration_id && binding.runtime == runtime)?;
    let Some(id) = binding.effective_account_id.as_deref() else {
        // Only the machine's first account of the CLI: with one kept, the
        // agent starts on it, or is pinned in Usage.
        let first = binding.next_account_id.is_none()
            && binding.pinned_account_id.is_none()
            && snapshot.runtimes.iter().any(|pool| {
                pool.runtime == runtime && pool.items.is_empty() && pool.can_sign_in(local)
            });
        return first.then(|| PaneAccount {
            tag: Some("No account".into()),
            next: None,
            uses: Vec::new(),
            scoped: Vec::new(),
            tip: format!(
                "{} has no account on this machine yet",
                words::runtime_label(runtime)
            ),
            low: true,
            sign_in: Some(snapshot.machine.clone()),
            show: None,
            machine: snapshot.machine.clone(),
            accounts: Vec::new(),
        });
    };
    if binding.binding != BindingKind::Managed {
        return None;
    }
    let account = snapshot.account(id)?;
    // The one window the account's row reads.
    let read = words::tightest(&account.quota);
    let (left, window) = (words::week_left(&read.quota), read.this());
    let group = read
        .group
        .map(|group| format!("{group}: "))
        .unwrap_or_default();
    let mut tip = match left.fraction {
        Some(_) => format!("Runs on {} · {group}{} {window}", account.label, left.text),
        None => format!("Runs on {} · {}", account.label, left.text),
    };
    let now = chrono::Utc::now();
    let today = now.with_timezone(&chrono::Local);
    let scoped = words::scoped(&account.quota, now);
    for line in &scoped {
        tip.push_str(&format!(" · {line}"));
    }
    let uses = words::windows(&account.quota)
        .into_iter()
        .filter_map(|(name, left, at)| {
            Some(PaneUse {
                name,
                left: left.fraction?,
                low: left.low,
                again: words::again(at, &today),
            })
        })
        .collect();
    // A name the CLI gave it says no more than the CLI's mark, unless
    // its colour is the one warning the header gives.
    let low = words::needs_attention(&account.quota);
    let cli = words::runtime_label(runtime);
    let others = snapshot
        .runtimes
        .iter()
        .any(|pool| pool.runtime == runtime && pool.items.len() > 1);
    // Beside the mark, a name leaves the CLI's out.
    let prefix = format!("{cli} ");
    let own = |label: &str| label.strip_prefix(&prefix).unwrap_or(label).to_owned();
    let named = low || others || !account.label.starts_with(cli);
    let tag = named.then(|| own(&account.label));
    let next = binding
        .next_account_id
        .as_deref()
        .filter(|next| *next != id)
        .map(|next| own(words::label(snapshot, next)));
    let runs = binding.next_account_id.as_deref().unwrap_or(id);
    let accounts = snapshot
        .runtimes
        .iter()
        .filter(|pool| pool.runtime == runtime)
        .flat_map(|pool| &pool.items)
        .map(|item| {
            let read = words::tightest(&item.quota);
            // A signed-out account is never full again until signed in.
            let again = match item.quota.state {
                QuotaState::SignedOut => String::new(),
                _ => words::full_again(read.quota.week_resets_at.as_deref(), &today),
            };
            PaneChoice {
                id: item.id.clone(),
                name: item.label.clone(),
                left: words::week_left(&read.quota).fraction,
                again,
                on: item.id == runs,
            }
        })
        .collect();
    let signed_out = account.quota.state == QuotaState::SignedOut;
    let renewable = snapshot.renewable(runtime, local);
    Some(PaneAccount {
        tag,
        next,
        uses,
        scoped,
        tip,
        low,
        sign_in: (signed_out && renewable).then(|| snapshot.machine.clone()),
        show: (signed_out && !renewable).then(|| (snapshot.machine.clone(), account.id.clone())),
        machine: snapshot.machine.clone(),
        accounts,
    })
}

fn notify_only_choice() -> Choice {
    Choice {
        strategy: Strategy::NotifyOnly,
        trigger: Trigger::default(),
        grace_seconds: None,
    }
}

/// Apply a non-clear, non-notify `Plan` edit to the current strategy state.
/// Returns `None` if a trigger or grace edit targets `NotifyOnly`, which has
/// neither, or the retired `StopAndWait`, which is never written again.
fn apply_plan_edit(
    current_strategy: &Strategy,
    current_trigger: Trigger,
    current_grace: u32,
    edit: Plan,
) -> Option<Choice> {
    let mut choice = Choice {
        strategy: current_strategy.clone(),
        trigger: current_trigger,
        grace_seconds: Some(current_grace),
    };
    if let Plan::Kind(strategy) = edit {
        if choice.trigger == Trigger::default() {
            (choice.trigger.exhausted, choice.trigger.expired_login) = (true, true);
        }
        choice.strategy = strategy;
        return Some(choice);
    }
    if matches!(
        current_strategy,
        Strategy::NotifyOnly | Strategy::StopAndWait
    ) {
        return None;
    }
    match edit {
        Plan::Exhausted(on) => choice.trigger.exhausted = on,
        Plan::ExpiredLogin(on) => choice.trigger.expired_login = on,
        Plan::UsedPct(pct) => choice.trigger.used_pct = pct,
        Plan::Grace(seconds) => choice.grace_seconds = Some(seconds),
        Plan::Kind(_) | Plan::Clear => return None,
    }
    Some(choice)
}

/// Whether `strategy` targets an account Core listed in `entry.valid_targets`
/// for the matching scope (same source CLI for `SwitchAccount`, a different CLI
/// with a non-empty model for `SwitchCli`).
fn valid_cli_target(entry: &CliStrategy, strategy: &Strategy) -> bool {
    match strategy {
        Strategy::SwitchAccount { target_account_id } => entry
            .valid_targets
            .iter()
            .any(|t| t.runtime == entry.source_runtime && t.account_id == *target_account_id),
        Strategy::SwitchCli {
            runtime,
            model,
            target_account_id,
        } => {
            !model.trim().is_empty()
                && *runtime != entry.source_runtime
                && entry
                    .valid_targets
                    .iter()
                    .any(|t| t.runtime == *runtime && t.account_id == *target_account_id)
        }
        Strategy::NotifyOnly | Strategy::StopAndWait => false,
    }
}

/// Whether **Restart now** can be sent: Core refuses it while a change of
/// mode waits, so that moving to an account never applies one unasked.
pub(super) fn restartable(snapshot: &Snapshot, binding: &Binding) -> bool {
    can_move(snapshot, binding) && !binding.mode_pending_until_restart
}

/// Whether a restart can start the agent on its next account: the account
/// is one of its CLI's, and the CLI runs agents on Core's accounts in the
/// agent's mode.
pub(super) fn can_move(snapshot: &Snapshot, binding: &Binding) -> bool {
    let Some(next) = binding.next_account_id.as_deref() else {
        return false;
    };
    binding.binding != BindingKind::Stopped
        && binding.effective_account_id.as_deref() != Some(next)
        && snapshot.runtimes.iter().any(|pool| {
            pool.runtime == binding.runtime
                && pool.capabilities.managed
                && pool.capabilities.managed_modes.contains(&binding.mode)
                && pool.items.iter().any(|account| account.id == next)
        })
}

/// Follow the accounts' stream on an I/O worker of its own until the
/// returned token is stopped, opening the stream again two seconds after it
/// ends, unless Core has none. Each change, alert and strategy is sent on, or `None`
/// when some may have been missed, so what they are about is read again.
pub(in crate::desktop) fn follow_accounts(
    connection: Connection,
) -> (
    agent_interface_roster::StreamCancel,
    futures::channel::mpsc::UnboundedReceiver<Option<AccountEvent>>,
) {
    crate::desktop::connections::follow_stream(
        "runtime accounts stream",
        "runtime_accounts_stream",
        Duration::from_secs(2),
        move |following, sender| {
            connection.watch_accounts_with_cancel(following, &mut |change| {
                let _ = sender.unbounded_send(change);
            })
        },
    )
}

impl Stream {
    /// Follow the stream while the pane lives: a change for a machine at a
    /// newer revision than held, or a resync, reads again; an alert and an
    /// agent's strategy are taken as sent.
    fn start(connection: Connection, cx: &mut Context<Pane>) -> Self {
        let (live, mut changes) = follow_accounts(connection);
        let task = cx.spawn(async move |this, cx| {
            while let Some(change) = changes.next().await {
                let kept = this.update(cx, |pane, cx| {
                    if !pane.visible.get() {
                        if matches!(
                            change,
                            Some(AccountEvent::Strategy(_) | AccountEvent::CliStrategy(_)) | None
                        ) {
                            pane.invalidate_strategies();
                        }
                        // Read again in full once shown.
                        return;
                    }
                    match change {
                        Some(AccountEvent::Alert(alert)) => pane.take_alert(alert, cx),
                        Some(AccountEvent::Strategy(saved)) => pane.take_strategy(saved, cx),
                        Some(AccountEvent::CliStrategy(changed)) => {
                            pane.take_cli_strategy_changed(changed, cx)
                        }
                        Some(AccountEvent::Changed(change)) => {
                            // Where an agent can move follows the accounts
                            // of every machine, and no event says so.
                            if pane.tab == Tab::Agents {
                                pane.read_strategies(cx);
                            }
                            let machine = change.machine;
                            // A machine left out of the profile's list
                            // isn't followed.
                            if machine != pane.local() && pane.listed_machine(&machine).is_none() {
                                return;
                            }
                            // An account added or signed in to, here or in
                            // a terminal, can settle a sign-in asked for.
                            if change.kind == "slot" {
                                pane.read_migration(cx);
                            }
                            if pane.announced(&machine, change.revision, cx) {
                                pane.read(machine, cx);
                            }
                        }
                        None => {
                            if let Some((dialog, _)) = &pane.sign_in {
                                dialog.update(cx, |dialog, cx| dialog.hold(cx));
                            }
                            pane.read_migration(cx);
                            pane.read_alerts(cx);
                            if pane.tab == Tab::Agents {
                                pane.read_strategies(cx);
                            }
                            pane.read_all(cx);
                        }
                    }
                });
                if kept.is_err() {
                    return;
                }
            }
        });
        Self {
            live,
            _changes: task,
        }
    }
}
