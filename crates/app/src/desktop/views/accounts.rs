//! The Usage view's Accounts and Agents tabs: each CLI's accounts on this
//! machine, what is left on each and who uses it, what happens when one
//! runs low, and which account every agent starts on. It reads Agent
//! Interface Core's runtime-accounts snapshot live; every change goes to
//! Core with the configuration revision it was drawn up against, and the
//! pane shows what Core returns, a refusal and its reason included.
use crate::desktop::name::{NameEvent, NameField};
use agent_interface_roster::profiles::{
    Connection, Error,
    runtime_accounts::{
        Account, Binding, BindingKind, Capture, Changed, Failure, Refusal, RestartStatus,
        Restarted, Selection, Snapshot, Written,
    },
};
use futures::StreamExt as _;
use gpui::{AppContext as _, Context, EventEmitter, Task};
use std::{cell::Cell, collections::HashMap, rc::Rc, time::Duration};

pub(in crate::desktop) mod low;
mod render;
mod sign_in;
#[cfg(test)]
mod tests;
mod words;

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

    /// What the header says the tab shows.
    pub(super) fn line(self) -> &'static str {
        match self {
            Self::Accounts => "what is left on each account, and who is using it",
            Self::Agents => "which account each agent runs on",
        }
    }
}

/// A change the owner asked for, sent to Core with the configuration
/// revision shown.
#[derive(Clone, Debug, PartialEq)]
enum Change {
    MakeDefault(String),
    LowPolicy {
        account: String,
        enabled: bool,
        target: Option<String>,
    },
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
        agent: String,
        selection: Selection,
        /// The account it runs on as shown, checked by the app alone.
        effective: Option<String>,
    },
    /// Keep a login made in an agent's terminal as an account.
    Keep {
        capture: String,
        label: String,
    },
    /// Let a login made in an agent's terminal go.
    Dismiss(String),
}

/// What a change Core made leaves the pane to do.
#[derive(Default)]
struct Sent {
    awaiting: Option<Awaiting>,
    /// A restart Core took, by registration and CLI, to hold.
    restart: Option<((String, String), (String, i64))>,
    /// The account to show.
    select: Option<String>,
    /// A login dismissed.
    let_go: Option<String>,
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

/// The pane's Accounts and Agents tabs over one machine's accounts.
pub(in crate::desktop) struct Pane {
    selection: std::cell::RefCell<super::selection::Selection>,
    connection: Connection,
    visible: Rc<Cell<bool>>,
    /// The snapshot last read; kept, with actions held, when a read fails.
    snapshot: Option<Snapshot>,
    /// Why the last read failed.
    error: Option<String>,
    reading: bool,
    again: bool,
    /// The newest revision an event announced: a read behind it reads again,
    /// and the controls wait.
    wanted: u64,
    /// How many reads in a row came back behind `wanted`.
    behind: u8,
    /// The configuration revision Core said is current when it refused a
    /// change as stale: the controls wait for a read that reaches it.
    floor: u64,
    pub(in crate::desktop) tab: Tab,
    /// The account shown on the right of the Accounts tab.
    selected: Option<String>,
    /// An account just made, shown once a read has it.
    showing: Option<String>,
    /// The agent whose account menu is open, by registration and CLI.
    menu: Option<(String, String)>,
    dismissed: Option<((String, String), std::time::Instant)>,
    /// The change in flight; the controls wait while it is.
    sending: Option<Change>,
    /// The revisions Core gave the last change it made; the controls wait
    /// until a snapshot shows them.
    awaiting: Option<Awaiting>,
    /// What Core said about the last change it did not make.
    notice: Option<String>,
    /// Why restarts Core took failed, beside any refusal.
    failures: Vec<String>,
    /// Restarts held whose history could not be read last time, by agent.
    untracked: HashMap<(String, String), String>,
    /// A refusal or failure not yet drawn while shown.
    unseen: bool,
    /// The account whose removal waits to be confirmed.
    removing: Option<String>,
    /// Logins dismissed, offered no more while a read still shows them.
    let_go: std::collections::HashSet<String>,
    /// Restarts Core took, by registration and CLI, with the agent and the
    /// restart's ID: held, with no second Restart now, until it ends.
    restarts: HashMap<(String, String), (String, i64)>,
    /// The sign-in dialog, while open.
    sign_in: Option<(gpui::Entity<sign_in::Dialog>, [gpui::Subscription; 2])>,
    /// The name field of the login offered to keep, by the capture's ID.
    /// With the name suggested, replaced while untouched.
    capture: Option<(String, gpui::Entity<NameField>, gpui::Subscription, String)>,
    /// Under `accounts_narrow`, as last drawn: the Accounts tab stacks.
    narrow: bool,
    /// The configuration revision of the snapshot last drawn, which every
    /// change is sent against: a click lands on the controls drawn.
    drawn: u64,
    _poll: Option<Task<()>>,
    _stream: Option<Stream>,
}

/// Asks the Usage view to show another tab, such as Agents from an
/// account's "Choose its agents".
pub(in crate::desktop) struct ShowTab(pub Tab);

impl EventEmitter<ShowTab> for Pane {}

impl EventEmitter<super::KeysBack> for Pane {}

/// The `account.changed` stream, followed on an I/O worker while the pane
/// lives.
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
        cx: &mut Context<Self>,
    ) -> Self {
        let mut pane = Self {
            selection: Default::default(),
            connection,
            visible,
            snapshot: None,
            error: None,
            reading: false,
            again: false,
            wanted: 0,
            behind: 0,
            floor: 0,
            drawn: 0,
            tab: Tab::Accounts,
            selected: None,
            menu: None,
            dismissed: None,
            sending: None,
            awaiting: None,
            notice: None,
            failures: Vec::new(),
            untracked: HashMap::new(),
            unseen: false,
            removing: None,
            restarts: HashMap::new(),
            sign_in: None,
            capture: None,
            showing: None,
            let_go: Default::default(),
            narrow: false,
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

    /// The machine whose accounts are shown: the one the connection is
    /// bound to.
    fn machine(&self) -> String {
        self.connection.identity().installation_id.clone()
    }

    /// Whether one of its menus is open.
    pub(in crate::desktop) fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    /// Show `tab`, closing what was open over the last one; the Usage view
    /// says which.
    pub(super) fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if self.tab != tab {
            if self.tab == Tab::Accounts && self.capture.is_some() {
                // The login's name field goes with the tab, but would keep
                // the keys out of sight.
                cx.emit(super::KeysBack);
            }
            self.tab = tab;
            self.menu = None;
            self.removing = None;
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
        self.read(cx);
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
                        pane.read(cx);
                        true
                    });
                    if !matches!(keep, Ok(true)) {
                        return;
                    }
                }
            }));
        }
    }

    /// Escape closes what is open over the tab. Returns whether it did.
    pub(super) fn escape(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some((dialog, _)) = &self.sign_in {
            dialog.update(cx, |dialog, cx| dialog.close(cx));
            return true;
        }
        if self.menu.take().is_some() || self.removing.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    /// Read the snapshot. A read asked for while one is under way follows it.
    fn read(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            self.again = true;
            return;
        }
        let machine = self.machine();
        self.reading = true;
        let connection = self.connection.clone();
        // Under the agent's name now: it may have been renamed since.
        let held: Vec<_> = self
            .restarts
            .iter()
            .map(|(key, (agent, id))| {
                let agent = self
                    .binding(&key.0, &key.1)
                    .map_or_else(|| agent.clone(), |binding| binding.agent.clone());
                (key.clone(), agent, *id)
            })
            .collect();
        // Side by side, so a slow history holds the snapshot no longer
        // than one request's limit.
        let executor = cx.background_executor().clone();
        let histories: Vec<_> = held
            .into_iter()
            .map(|(key, agent, id)| {
                let connection = connection.clone();
                executor.spawn(async move {
                    let restarted = connection.agent_restart(&agent, id);
                    (key, agent, restarted)
                })
            })
            .collect();
        let snapshot = executor.spawn(async move { connection.runtime_accounts(&machine, None) });
        let read = async move {
            let restarts = futures::future::join_all(histories).await;
            (snapshot.await, restarts)
        };
        cx.spawn(async move |this, cx| {
            let (read, restarts) = read.await;
            let behind = this.update(cx, |pane, cx| {
                pane.reading = false;
                // Whether this read's bindings are the ones shown: only they
                // can say a missing restart was read under the agent's name.
                let fresh = read.as_ref().is_ok_and(|read| {
                    pane.snapshot
                        .as_ref()
                        .is_none_or(|shown| shown.revision <= read.revision)
                });
                let behind = pane.apply(read);
                // Against the bindings just read, so a name reused since is
                // not taken for the agent's. Every failure is named.
                for (key, agent, restarted) in restarts {
                    if let Some(failed) = pane.follow_restart(key, &agent, restarted, fresh) {
                        pane.failures.push(failed);
                        pane.unseen = true;
                    }
                }
                if let (Some((dialog, _)), Some(snapshot)) = (&pane.sign_in, &pane.snapshot) {
                    let writable = pane.writable();
                    dialog.update(cx, |dialog, cx| dialog.sync(snapshot, writable, cx));
                }
                cx.notify();
                if std::mem::take(&mut pane.again) {
                    pane.read(cx);
                    return false;
                }
                behind
            });
            if matches!(behind, Ok(true)) {
                cx.background_executor().timer(BEHIND_EVERY).await;
                let _ = this.update(cx, |pane, cx| pane.read(cx));
            }
        })
        .detach();
    }

    /// Take a read; returns whether it is behind the newest revision an
    /// event announced, so the pane reads again.
    fn apply(&mut self, read: Result<Snapshot, Failure>) -> bool {
        match read {
            Ok(snapshot) => {
                // An older snapshot than the one shown is ignored, and
                // leaves a failed read's warning standing.
                let older = self
                    .snapshot
                    .as_ref()
                    .is_some_and(|shown| shown.revision > snapshot.revision);
                if !older {
                    // A restart of an agent no longer there, or a dismissed
                    // login now gone, is let go.
                    self.restarts.retain(|(registration_id, runtime), _| {
                        snapshot.agents.iter().any(|binding| {
                            binding.registration_id == *registration_id
                                && binding.runtime == *runtime
                        })
                    });
                    self.untracked
                        .retain(|key, _| self.restarts.contains_key(key));
                    self.let_go
                        .retain(|id| snapshot.captures.iter().any(|capture| capture.id == *id));
                    self.error = None;
                    self.snapshot = Some(snapshot);
                    self.keep_selection();
                }
                if let (Some(awaiting), Some(shown)) = (&self.awaiting, &self.snapshot)
                    && awaiting.seen(shown)
                {
                    self.awaiting = None;
                }
                let revision = self.snapshot.as_ref().map_or(0, |s| s.revision);
                // A few quick tries; after them the view stays stale, its
                // controls held, until a later read reaches the revision.
                let behind = revision < self.wanted;
                if behind {
                    self.behind = self.behind.saturating_add(1);
                } else {
                    (self.wanted, self.behind) = (0, 0);
                }
                // A menu for an agent that is gone, or can't be pinned now,
                // closes.
                if let Some((registration_id, runtime)) = &self.menu
                    && !self.pinnable(registration_id, runtime)
                {
                    self.menu = None;
                }
                behind && self.behind <= BEHIND_TRIES
            }
            Err(failure) => {
                self.error = Some(words::failure(&failure));
                self.menu = None;
                false
            }
        }
    }

    /// Let go of a held restart once it ended; returns why one failed. One
    /// that can't be read, or is missing from a history not confirmed by
    /// a fresh read to be the agent's under that name, is held on.
    fn follow_restart(
        &mut self,
        key: (String, String),
        agent: &str,
        restarted: Result<Option<Restarted>, Failure>,
        fresh: bool,
    ) -> Option<String> {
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
                        .binding(&key.0, &key.1)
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

    /// Whether a sign-in is open, a change is in flight, a restart is
    /// followed, or what Core answered is not yet seen: a profile switch
    /// must not drop the pane.
    pub(in crate::desktop) fn unfinished(&self, cx: &gpui::App) -> bool {
        // A name typed for a login still offered.
        let named = self.capture.as_ref().is_some_and(|(id, field, _, given)| {
            field.read(cx).value() != given.as_str()
                && self.offered().is_some_and(|offered| offered.id == *id)
        });
        named
            || self.sign_in.is_some()
            || self.sending.is_some()
            || !self.restarts.is_empty()
            || self.showing.is_some()
            || self.unseen
    }

    /// Whether an account of some CLI can be signed in to from here.
    pub(in crate::desktop) fn can_sign_in(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot
                .runtimes
                .iter()
                .any(|pool| pool.capabilities.sign_in)
        })
    }

    /// The first login made in an agent's terminal that can be kept, where
    /// Core can keep one for its CLI.
    fn offered(&self) -> Option<&Capture> {
        let snapshot = self.snapshot.as_ref()?;
        snapshot.captures.iter().find(|capture| {
            !self.let_go.contains(&capture.id)
                && !words::past(capture.expires_at.as_deref())
                && snapshot
                    .runtimes
                    .iter()
                    .any(|pool| pool.runtime == capture.runtime && pool.capabilities.capture)
        })
    }

    /// Give the login offered a name field, suggesting a name none of its
    /// CLI's accounts has; a name typed stays while the same login is
    /// offered, and an untouched suggestion avoids names taken since.
    fn name_capture(&mut self, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let Some(capture) = self.offered() else {
            self.capture = None;
            return;
        };
        let (id, runtime) = (capture.id.clone(), capture.runtime.clone());
        let labels: Vec<String> = self
            .snapshot
            .iter()
            .flat_map(|snapshot| &snapshot.runtimes)
            .filter(|pool| pool.runtime == runtime)
            .flat_map(|pool| pool.items.iter().map(|account| account.label.clone()))
            .collect();
        let suggested = words::suggested_label(&runtime, &labels);
        if let Some((shown, field, _, given)) = &mut self.capture
            && *shown == id
        {
            if *given != suggested && field.read(cx).value() == given.as_str() {
                field.update(cx, |field, cx| field.set_value(&suggested, cx));
                *given = suggested;
            }
            return;
        }
        // It arrives on its own: it never takes the keyboard from what has it.
        let field = cx.new(|cx| NameField::bare(&suggested, window, cx));
        let events = cx.subscribe(&field, |pane, _, event, cx| match event {
            NameEvent::Save if pane.tab == Tab::Accounts && pane.sign_in.is_none() => {
                pane.keep_capture(cx)
            }
            NameEvent::Save => {}
            NameEvent::Changed(_) => cx.notify(),
            // Escape leaves the field, the login still offered.
            NameEvent::Cancel => cx.emit(super::KeysBack),
        });
        self.capture = Some((id, field, events, suggested));
    }

    /// Keep the login offered, under the name given, while it still can be.
    fn keep_capture(&mut self, cx: &mut Context<Self>) {
        let Some((capture, field, ..)) = &self.capture else {
            return;
        };
        if self.offered().is_none_or(|offered| offered.id != *capture) {
            cx.notify();
            return;
        }
        let label = field.read(cx).value().trim().to_owned();
        if !label.is_empty() {
            let capture = capture.clone();
            self.send(Change::Keep { capture, label }, cx);
        }
    }

    /// Open the Add an account dialog: for `runtime` alone, or for a CLI
    /// the owner picks.
    pub(in crate::desktop) fn add_account(
        &mut self,
        runtime: Option<String>,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        // Held, like every other change, while the accounts shown may be
        // behind or another change is under way.
        if self.sign_in.is_some() || !self.writable() {
            return;
        }
        let (connection, machine) = (self.connection.clone(), self.machine());
        let visible = self.visible.clone();
        let dialog = cx.new(|cx| {
            sign_in::Dialog::add(connection, machine, visible, snapshot, runtime, window, cx)
        });
        self.open_sign_in(dialog, window, cx);
    }

    /// Sign in to `account` again.
    fn sign_in_again(
        &mut self,
        account: &Account,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        if self.sign_in.is_some()
            || !self.writable()
            || !self
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.renewable(&account.runtime))
        {
            return;
        }
        let (connection, machine) = (self.connection.clone(), self.machine());
        let visible = self.visible.clone();
        let dialog =
            cx.new(|cx| sign_in::Dialog::renew(connection, machine, visible, account, window, cx));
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
        let ended = cx.subscribe(&dialog, |pane, _, ended: &sign_in::Ended, cx| {
            pane.sign_in = None;
            if let sign_in::Ended::SignedIn(account) = ended {
                pane.showing = account.clone();
                pane.read(cx);
            }
            cx.notify();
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
        self.sign_in = Some((dialog, [ended, keys]));
        cx.notify();
    }

    /// Show an account just made once a read has it; else keep the shown
    /// account while it exists, else show the first.
    fn keep_selection(&mut self) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        if let Some(id) = self.showing.take_if(|id| snapshot.account(id).is_some()) {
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

    fn selected_account(&self) -> Option<&Account> {
        self.snapshot.as_ref()?.account(self.selected.as_deref()?)
    }

    /// Whether a change can be sent now: the snapshot is fresh, shows the
    /// last change Core made, and nothing else is in flight.
    fn writable(&self) -> bool {
        self.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.revision >= self.wanted && snapshot.config_revision >= self.floor
        }) && self.error.is_none()
            && self.sending.is_none()
            && self.awaiting.is_none()
    }

    /// Show the account `id` on the Accounts tab; the first stands in once
    /// a read lacks it.
    pub(in crate::desktop) fn select(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selected.as_ref() != Some(&id) {
            self.showing = None;
            self.selected = Some(id);
            self.removing = None;
            cx.notify();
        }
    }

    /// Send `change` to Core against the configuration revision shown,
    /// then read again whatever Core answered.
    fn send(&mut self, change: Change, cx: &mut Context<Self>) {
        if !self.writable() {
            return;
        }
        let machine = self.machine();
        let expected = self.drawn;
        let shown = self.snapshot.as_ref().map_or(0, |s| s.revision);
        self.sending = Some(change.clone());
        self.notice = None;
        self.failures.clear();
        self.menu = None;
        self.removing = None;
        cx.notify();
        let connection = self.connection.clone();
        let request = uuid::Uuid::now_v7().simple().to_string();
        let sent = cx.background_executor().spawn(async move {
            let id = request.as_str();
            match change {
                Change::MakeDefault(account) => connection
                    .make_default_account(&machine, &account, expected, id)
                    .map(|written| Sent::awaiting(Awaiting::Written(written))),
                Change::LowPolicy {
                    account,
                    enabled,
                    target,
                } => connection
                    .set_low_policy(&machine, &account, enabled, target.as_deref(), expected, id)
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
                Change::Restart {
                    agent,
                    selection,
                    effective,
                } => {
                    // Core checks the selection, not whether the agent still
                    // waits to move: one another window restarted onto its
                    // account would be restarted again.
                    let Ok(now) = connection.runtime_accounts(&machine, None) else {
                        return Err(Failure::Refused(Box::new(Refusal {
                            message: words::RESTART_UNCHECKED.into(),
                            ..Refusal::default()
                        })));
                    };
                    let waits = now.revision >= shown
                        && now.agents.iter().any(|binding| {
                            binding.registration_id == selection.registration_id
                                && binding.runtime == selection.runtime
                                && binding.mode == selection.mode
                                && binding.effective_account_id == effective
                                && binding.pending_until_restart
                                && binding.next_account_id.as_deref()
                                    == Some(selection.next_account_id.as_str())
                        });
                    if !waits {
                        return Err(Failure::Refused(Box::new(Refusal {
                            message: words::RESTART_CHANGED.into(),
                            ..Refusal::default()
                        })));
                    }
                    connection.restart_on_account(&agent, &selection).map(|id| {
                        let key = (selection.registration_id, selection.runtime);
                        Sent {
                            restart: Some((key, (agent, id))),
                            ..Sent::default()
                        }
                    })
                }
                Change::Keep { capture, label } => connection
                    .keep_capture(&machine, &capture, &label, expected, id)
                    .map(|(account, written)| Sent {
                        select: Some(account),
                        ..Sent::awaiting(Awaiting::Written(written))
                    }),
                Change::Dismiss(capture) => connection
                    .dismiss_capture(&machine, &capture, expected, id)
                    .map(|()| Sent {
                        let_go: Some(capture),
                        ..Sent::default()
                    }),
            }
        });
        cx.spawn(async move |this, cx| {
            let sent = sent.await;
            let _ = this.update(cx, |pane, cx| {
                pane.sending = None;
                match sent {
                    Ok(Sent {
                        awaiting,
                        restart,
                        select,
                        let_go,
                    }) => {
                        pane.let_go.extend(let_go);
                        if let Some((key, held)) = restart {
                            pane.restarts.insert(key, held);
                        }
                        if let Some(Awaiting::Written(written)) = &awaiting {
                            pane.wanted = pane.wanted.max(written.revision);
                        }
                        pane.awaiting = awaiting;
                        if select.is_some() {
                            pane.showing = select;
                        }
                    }
                    Err(failure) => {
                        if let Failure::Refused(refusal) = &failure {
                            pane.floor = pane.floor.max(refusal.current_revision.unwrap_or(0));
                        }
                        pane.notice = Some(words::refusal(failure, pane.snapshot.as_ref()));
                        pane.unseen = true;
                    }
                }
                // After success, a refusal or an unknown outcome alike, the
                // snapshot says what holds now.
                pane.read(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn binding(&self, registration_id: &str, runtime: &str) -> Option<&Binding> {
        self.snapshot.as_ref()?.agents.iter().find(|binding| {
            binding.registration_id == registration_id && binding.runtime == runtime
        })
    }

    pub(super) fn selection_key(&self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        if let Some((dialog, _)) = &self.sign_in {
            return dialog.update(cx, |dialog, cx| dialog.selection.borrow_mut().key(key, cx));
        }
        self.selection.borrow_mut().key(key, cx)
    }

    /// Whether the view is behind a revision Core announced, its quick
    /// rereads spent: its controls wait for a later read.
    fn stale(&self) -> bool {
        self.behind > BEHIND_TRIES
    }

    /// Whether the agent's account can be chosen now: it is shown, its CLI
    /// can pin, and a change can be sent.
    fn pinnable(&self, registration_id: &str, runtime: &str) -> bool {
        self.writable()
            && self.binding(registration_id, runtime).is_some()
            && self.snapshot.as_ref().is_some_and(|snapshot| {
                snapshot
                    .runtimes
                    .iter()
                    .any(|pool| pool.runtime == runtime && pool.capabilities.pin)
            })
    }
}

/// What an agent's pane header says of the account it runs on.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::desktop) struct PaneAccount {
    /// The account's name.
    pub label: String,
    /// Said on hover: what is left on it.
    pub tip: String,
    /// Drawn in the attention colour: signed out, used up or low.
    pub low: bool,
}

/// The account the agent registered as `registration_id` runs `runtime` on,
/// as Core verified its running launch; none while Core does not know it.
/// Never the default: an agent may run on another account until it
/// restarts.
pub(in crate::desktop) fn pane_account(
    snapshot: &Snapshot,
    registration_id: &str,
    runtime: &str,
) -> Option<PaneAccount> {
    let binding = snapshot
        .agents
        .iter()
        .find(|binding| binding.registration_id == registration_id && binding.runtime == runtime)?;
    let Some(id) = binding.effective_account_id.as_deref() else {
        return (binding.binding == BindingKind::Host).then(|| PaneAccount {
            label: "Host login".into(),
            tip: "Uses the login on the machine running the agent".into(),
            low: false,
        });
    };
    if binding.binding != BindingKind::Managed {
        return None;
    }
    let account = snapshot.account(id)?;
    let (week, session) = (
        words::week_left(&account.quota),
        words::session_left(&account.quota),
    );
    // The window that is low, the one with less left when both are (a
    // limited account marks both), else the week; the session when only
    // its reading is known.
    let less = match (session.fraction, week.fraction) {
        (Some(session), Some(week)) => session < week,
        (session, week) => session.is_some() && week.is_none(),
    };
    let by_session = match (session.low, week.low) {
        (true, false) => true,
        (false, true) => false,
        _ => less,
    };
    let (left, window) = if by_session {
        (session, "this session")
    } else {
        (week, "this week")
    };
    let tip = match left.fraction {
        Some(_) => format!("Runs on {} · {} {window}", account.label, left.text),
        None => format!("Runs on {} · {}", account.label, left.text),
    };
    Some(PaneAccount {
        label: account.label.clone(),
        tip,
        low: words::needs_attention(&account.quota),
    })
}

/// Whether a restart can start the agent on its next account: the account
/// is one of its CLI's, and the CLI runs agents on Core's accounts in the
/// agent's mode.
pub(super) fn restartable(snapshot: &Snapshot, binding: &Binding) -> bool {
    let next = binding.next_account_id.as_deref();
    snapshot.runtimes.iter().any(|pool| {
        pool.runtime == binding.runtime
            && pool.capabilities.managed
            && pool.capabilities.managed_modes.contains(&binding.mode)
            && next.is_some_and(|next| pool.items.iter().any(|account| account.id == next))
    })
}

/// Follow `account.changed` on an I/O worker of its own until the returned
/// token is stopped, opening the stream again two seconds after it ends,
/// unless Core has none. Each change is sent on, or `None` when changes may
/// have been missed, so the snapshot is read again.
pub(in crate::desktop) fn follow_accounts(
    connection: Connection,
) -> (
    agent_interface_roster::StreamCancel,
    futures::channel::mpsc::UnboundedReceiver<Option<Changed>>,
) {
    let live = agent_interface_roster::StreamCancel::new();
    let (sender, changes) = futures::channel::mpsc::unbounded::<Option<Changed>>();
    let following = live.clone();
    let started = std::thread::Builder::new()
        .name("runtime accounts stream".into())
        .spawn(move || {
            while following.is_live() {
                let ended = connection.watch_accounts_with_cancel(&following, &mut |change| {
                    let _ = sender.unbounded_send(change);
                });
                if ended == Err(Error::Unsupported) {
                    break;
                }
                if following.is_live() {
                    std::thread::park_timeout(Duration::from_secs(2));
                }
            }
        });
    if let Err(error) = started {
        tracing::debug!(event = "runtime_accounts_stream", %error, "Accounts stream did not start");
    }
    (live, changes)
}

impl Stream {
    /// Follow `account.changed` while the pane lives: a change for this
    /// machine at a newer revision than shown, or a resync, reads again.
    fn start(connection: Connection, cx: &mut Context<Pane>) -> Self {
        let (live, mut changes) = follow_accounts(connection);
        let task = cx.spawn(async move |this, cx| {
            while let Some(change) = changes.next().await {
                let kept = this.update(cx, |pane, cx| {
                    if !pane.visible.get() {
                        // Read again in full once shown.
                        return;
                    }
                    match change {
                        Some(change) => {
                            let ours = pane.machine() == change.machine;
                            let shown = pane.snapshot.as_ref().map_or(0, |s| s.revision);
                            if ours && change.revision > shown {
                                if change.revision > pane.wanted {
                                    // A newer revision earns its own tries.
                                    pane.behind = 0;
                                }
                                pane.wanted = pane.wanted.max(change.revision);
                                // Nothing new starts from the dialog either.
                                if let Some((dialog, _)) = &pane.sign_in {
                                    dialog.update(cx, |dialog, cx| dialog.hold(cx));
                                }
                                pane.read(cx);
                            }
                        }
                        None => pane.read(cx),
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
