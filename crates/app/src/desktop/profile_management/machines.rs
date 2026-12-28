//! A profile's machines, and adding one: open the profile for joining on the
//! local network, or issue a join code, usable once.

use super::ui;
use crate::{
    desktop::{
        design::{colors, tokens},
        join_requests::{home_refusal, lost},
        name::NameField,
        pro,
        views::local_clock as clock,
    },
    profiles::Client,
};
use agent_interface_roster::{
    MachineState, ProfileMachine,
    joining::Machine,
    pro::Feature,
    profiles::{
        AddError, Connection, Error, Identity, Profile, machines::MachineEntry, workspace::Roots,
    },
    views::epoch_seconds,
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, SharedString, Subscription, Window, div,
    prelude::*, px,
};

mod copy;
mod disconnect;
#[cfg(test)]
mod flow_tests;
mod home_move;
mod leave;
mod offline;
mod replace;
mod settings;
mod upgrade;

pub(super) use copy::{check_error, leave_outcome_label, leave_sync_label};
#[cfg(test)]
pub(super) use leave::PendingLeaveRequest;
pub(super) use leave::{UnansweredLeaves, settle_pending_leave};

const NOT_ANSWERING: &str = "Agent Interface Core isn\u{2019}t answering. Try again.";

enum List {
    Loading,
    Unavailable(String),
    Shown(Vec<MachineEntry>),
}

/// How the profile was shared.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Way {
    Window,
    Code,
}

/// The request IDs of shares whose outcome is unknown, by profile and way.
/// Kept while the app runs, so a page opened again repeats them rather than
/// sharing twice.
#[derive(Default)]
struct Unanswered(HashMap<(String, Way), String>);
impl gpui::Global for Unanswered {}

pub(super) struct Section {
    /// The entry that the page was opened with.
    profile: Profile,
    profile_id: String,
    profile_name: String,
    client: Option<Client>,
    expected_identity: Option<Identity>,
    service: Option<Arc<Machine>>,
    connection: Option<Connection>,
    list: List,
    /// Until when the profile is open for joining, as far as this page knows.
    window: Option<String>,
    /// The last code issued here and its deadline.
    code: Option<(String, String)>,
    busy: bool,
    reading: bool,
    /// Asked for while a read was already under way, whose answer may predate
    /// what asked for it: read once more after it.
    reload_again: bool,
    copied: bool,
    note: Option<String>,
    /// The machines, by ID, that had no workspace root when last read since
    /// sharing: Core refuses a join while one lacks it.
    rootless: Vec<String>,
    /// The revision of the roots `rootless` was taken from.
    roots_revision: u64,
    /// The share whose answer is held until it is drawn.
    unshown: Option<((String, Way), String)>,
    /// The share held for after sign-in: more machines are part of Pro.
    held: Option<Way>,
    /// The Pro card's code field and its word that Pro is on, made the
    /// first time the card shows.
    pro: Option<(Entity<NameField>, Subscription)>,
    /// The machine whose own settings are open.
    settings: Option<settings::Open>,
    /// Home-only Disconnect flow for member machines.
    disconnect: disconnect::DisconnectFlow,
    /// Moving the home to another machine, from the home's own page.
    home_move: home_move::HomeMoveFlow,
    /// Member-only Leave flow on local `service.sock`.
    leave: leave::LeaveFlow,
    /// Member Continue offline status on local `service.sock`.
    offline: offline::OfflineFlow,
    /// Replace an agent's machine (check + execute) on profile socket.
    replace: replace::ReplaceFlow,
    /// Read-only whole-profile upgrade progress and copy-only member guide.
    upgrade: upgrade::UpgradeProgress,
    /// How many times a machine's settings were opened.
    settings_opened: u64,
    /// Redraw once the window, and the code, lapse.
    _window_expiry: Option<gpui::Task<()>>,
    _code_expiry: Option<gpui::Task<()>>,
    /// Dropped by another Settings tab or the window closing, the held
    /// share is let go; its sign-in goes on.
    _released: Subscription,
}

/// The profile's machines were read again, over `connection`: what each goes
/// by, by ID.
pub(super) struct Listed {
    pub connection: Connection,
    pub names: BTreeMap<String, String>,
}

impl EventEmitter<Listed> for Section {}

impl Section {
    /// Connect to the profile and read its machines on an I/O worker.
    #[cfg(test)]
    pub(super) fn new(profile: Profile, cx: &mut Context<Self>) -> Self {
        Self::build(profile, None, None, cx)
    }

    /// Connect to the profile with an explicit local `service.sock` handle.
    #[cfg(test)]
    pub(super) fn with_service(
        profile: Profile,
        service: Option<Machine>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(profile, None, service, cx)
    }

    /// Connect to the profile using `client` for both local `service.sock`
    /// offline/leave routes and fresh reconnects via `Client::show` after a
    /// Home restart.
    pub(super) fn with_client(
        profile: Profile,
        client: Option<Client>,
        cx: &mut Context<Self>,
    ) -> Self {
        let service = client.as_ref().and_then(Client::machine);
        Self::build(profile, client, service, cx)
    }

    fn build(
        profile: Profile,
        client: Option<Client>,
        service: Option<Machine>,
        cx: &mut Context<Self>,
    ) -> Self {
        let profile_id = profile.item().profile_id.clone();
        let profile_name = profile.item().display_name.clone();
        let expected_identity = profile.expected_identity().ok();
        super::connect_and_load(
            profile.clone(),
            |connection| connection.machines_with_membership(),
            |section, read, cx| match read {
                Ok((connection, machines)) => {
                    section.connection = Some(connection);
                    section.apply_machines_list(machines);
                    section.first_copies_listed(cx);
                    section.read_upgrade(cx);
                    section.read_home_move(cx);
                    section.take_undelivered_replace(cx);
                }
                Err(error) => section.unconnected(error, home_move::Unconnected::Other, cx),
            },
            cx,
        );
        let mut section = Self {
            profile,
            profile_id,
            profile_name,
            client,
            expected_identity,
            service: service.map(Arc::new),
            connection: None,
            list: List::Loading,
            window: None,
            code: None,
            busy: false,
            reading: false,
            reload_again: false,
            copied: false,
            note: None,
            rootless: Vec::new(),
            roots_revision: 0,
            unshown: None,
            held: None,
            pro: None,
            settings: None,
            disconnect: disconnect::DisconnectFlow::default(),
            home_move: home_move::HomeMoveFlow::default(),
            leave: leave::LeaveFlow::default(),
            offline: offline::OfflineFlow::default(),
            replace: replace::ReplaceFlow::default(),
            upgrade: upgrade::UpgradeProgress::default(),
            settings_opened: 0,
            _window_expiry: None,
            _code_expiry: None,
            _released: cx.on_release({
                let key = format!("machines:{}", cx.entity_id());
                move |_, cx| pro::drop_held(|held| held == key, cx)
            }),
        };
        cx.observe_global::<replace::UnansweredReplaces>(|section, cx| {
            section.take_undelivered_replace(cx);
            cx.notify();
        })
        .detach();
        cx.observe_global::<leave::UnansweredLeaves>(|section, cx| {
            if let Some(pending) = section.pending_leave(cx)
                && !pending.in_flight
                && !section.leave.busy
                && !section.leave.checking_status
                && !section.leave.has_poll()
            {
                section.check_leave_status(cx);
            }
            cx.notify();
        })
        .detach();
        section.know_deletions(cx);
        cx.observe_global::<home_move::UnansweredMoves>(Self::unanswered_moves_changed)
            .detach();
        section.read_offline(cx);
        section.restore_pending_leave(cx);
        section
    }

    fn apply_machines_list(&mut self, machines: Result<Vec<MachineEntry>, Error>) {
        if let Ok(entries) = &machines
            && let Some(local_id) = self.local_machine_id().map(str::to_owned)
            && let Some(local) = entries.iter().find(|e| e.machine.id == local_id)
            && let Some(generation) = local.membership_generation.as_deref()
        {
            self.leave
                .clear_departed_if_rejoined(&local.machine.id, generation);
        }
        // While the home moves the list stays as last read.
        let away = machines.as_ref().is_err_and(|error| error.home_is_away());
        if !(away && matches!(self.list, List::Shown(_))) {
            self.list = listed(machines);
        }
    }

    /// Read machines again after upgrade polling recovers from a Home restart.
    pub(super) fn reload_machines_only(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            self.reload_again = true;
            return;
        }
        let Some(connection) = self.connection.clone() else {
            return;
        };
        self.reading = true;
        cx.notify();
        let work = cx
            .background_executor()
            .spawn(async move { connection.machines_with_membership() });
        cx.spawn(async move |this, cx| {
            let machines = work.await;
            let _ = this.update(cx, |section, cx| section.finish_list(machines, cx));
        })
        .detach();
    }

    /// Show the list just read, or read again when one was asked for meanwhile.
    fn finish_list(&mut self, machines: Result<Vec<MachineEntry>, Error>, cx: &mut Context<Self>) {
        self.reading = false;
        if std::mem::take(&mut self.reload_again) {
            self.reload_machines_only(cx);
            return;
        }
        let before = self.listed_home().map(str::to_owned);
        let read = machines.is_ok();
        self.apply_machines_list(machines);
        if read {
            self.copies_listed();
        }
        self.listed_after_move(read, cx);
        if self.offline_is_of_before(before.as_deref()) {
            self.read_offline(cx);
        }
        if let (List::Shown(entries), Some(connection)) = (&self.list, &self.connection) {
            cx.emit(Listed {
                connection: connection.clone(),
                names: super::machine_names(entries),
            });
        }
        self.take_undelivered_replace(cx);
        cx.notify();
    }

    /// Read the machines again, keeping what was shared. Always refreshes local
    /// `service.sock` offline status, and if the initial connection failed,
    /// reconnects through a fresh `Client::show` verified against `expected_identity`.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.copies_refreshed();
        self.read_offline(cx);
        if self.reading {
            self.reload_again = true;
            return;
        }
        if let Some(connection) = self.connection.clone() {
            self.reading = true;
            if self.window.is_some() {
                self.read_roots(cx);
            }
            self.read_upgrade(cx);
            self.read_home_move(cx);
            cx.notify();
            let work = cx
                .background_executor()
                .spawn(async move { connection.machines_with_membership() });
            cx.spawn(async move |this, cx| {
                let machines = work.await;
                let _ = this.update(cx, |section, cx| section.finish_list(machines, cx));
            })
            .detach();
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let profile_id = self.profile_id.clone();
        let expected = self.expected_identity.clone();
        self.reading = true;
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            let entry =
                super::entry_anew(&client, &profile_id, expected.as_ref()).map_err(|unread| {
                    let why = if unread.locked {
                        home_move::Unconnected::Locked
                    } else {
                        home_move::Unconnected::Other
                    };
                    (unread.error, why)
                })?;
            // The entry is of this profile and machine: another run answered.
            let connection = entry.connect().map_err(|error| match error {
                Error::BindingMismatch => (error, home_move::Unconnected::Restarted),
                _ => (error, home_move::Unconnected::Other),
            })?;
            let machines = connection.machines_with_membership();
            Ok::<_, (Error, home_move::Unconnected)>((connection, machines))
        });
        cx.spawn(async move |this, cx| {
            let read = work.await;
            let _ = this.update(cx, |section, cx| {
                section.reading = false;
                match read {
                    Ok((connection, machines)) => {
                        section.connection = Some(connection);
                        section.finish_list(machines, cx);
                        section.read_upgrade(cx);
                        section.read_home_move(cx);
                    }
                    Err((error, why)) => {
                        section.reload_again = false;
                        section.unconnected(error, why, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn machine_entries(&self) -> &[MachineEntry] {
        match &self.list {
            List::Shown(entries) => entries.as_slice(),
            List::Loading | List::Unavailable(_) => &[],
        }
    }

    /// The machine that the list shows as the home.
    fn listed_home(&self) -> Option<&str> {
        let mut entries = self.machine_entries().iter();
        let home = entries.find(|entry| entry.machine.home == Some(true))?;
        Some(&home.machine.id)
    }

    pub(super) fn machine_entry(&self, machine_id: &str) -> Option<&MachineEntry> {
        self.machine_entries()
            .iter()
            .find(|entry| entry.machine.id == machine_id)
    }

    /// Verified local machine ID from either the live connection or the
    /// initial profile entry's `expected_identity()` (available even when
    /// `profile.connect()` failed).
    pub(super) fn local_machine_id(&self) -> Option<&str> {
        self.connection
            .as_ref()
            .map(|c| c.identity().installation_id.as_str())
            .or_else(|| {
                self.expected_identity
                    .as_ref()
                    .map(|id| id.installation_id.as_str())
            })
    }

    pub(super) fn local_machine_record(&self) -> Option<&MachineEntry> {
        let local_id = self.local_machine_id()?;
        self.machine_entry(local_id)
    }

    pub(super) fn local_machine_display_name(&self, fallback_id: &str) -> String {
        if let Some(entry) = self.machine_entry(fallback_id) {
            return crate::desktop::agent_groups::machine_display_name(
                &entry.machine.name,
                &entry.machine.id,
            );
        }
        if let Some(name) = self
            .connection
            .as_ref()
            .and_then(|c| c.machine_name())
            .filter(|name| !name.is_empty())
        {
            return name.to_owned();
        }
        crate::desktop::agent_groups::machine_display_name("", fallback_id)
    }

    pub(super) fn list_unavailable(&self) -> bool {
        matches!(self.list, List::Unavailable(_))
    }

    /// Read which machines lack a workspace root, to say so beside a share.
    /// A failed read changes nothing: Core still checks each join.
    fn read_roots(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let work = cx
            .background_executor()
            .spawn(async move { connection.workspace_roots() });
        cx.spawn(async move |this, cx| {
            let roots = work.await;
            let _ = this.update(cx, |section, cx| {
                if let Ok(roots) = &roots {
                    section.folders_changed(roots, cx);
                }
            });
        })
        .detach();
    }

    /// The folders were read, or changed on this page: what is said beside a
    /// share made here goes by them. A read begun before a change can end
    /// after it.
    pub(super) fn folders_changed(&mut self, roots: &Roots, cx: &mut Context<Self>) {
        if roots.revision >= self.roots_revision {
            self.roots_revision = roots.revision;
            self.rootless = without_folder(roots);
            cx.notify();
        }
    }

    /// What a machine without a workspace root means for a share made here.
    fn rootless_note(&self) -> Option<String> {
        let List::Shown(entries) = &self.list else {
            return None;
        };
        if self.window.as_ref().is_none_or(|until| lapsed(until)) {
            return None;
        }
        let names: Vec<String> = super::machine_names(entries)
            .into_iter()
            .filter(|(id, _)| self.rootless.contains(id))
            .map(|(_, name)| name)
            .collect();
        (!names.is_empty()).then(|| {
            format!(
                "No folder for this profile\u{2019}s work is set on {}. Set it below: until every machine has one, a new machine may not be able to join.",
                names.join(", ")
            )
        })
    }

    /// Whether a folder field is open, so Escape is its own.
    pub(super) fn editing(&self) -> bool {
        self.typing_folder() || self.replace.editing()
    }

    /// Whether a machine's settings or membership actions are being changed.
    pub(super) fn saving(&self) -> bool {
        self.settings.as_ref().is_some_and(settings::Open::saving)
            || self.disconnect.saving()
            || self.leave.saving()
            || self.offline.saving()
            || self.replace.saving()
            || self.deleting_copy()
    }

    /// Close the open folder field or replace folder field.
    pub(super) fn close_field(&mut self, cx: &mut Context<Self>) {
        if self.typing_folder() {
            self.close(cx);
        } else if self.replace.editing() {
            self.replace.close_dir_field();
            cx.notify();
        }
    }

    fn typing_folder(&self) -> bool {
        self.settings.as_ref().is_some_and(settings::Open::editing)
    }

    /// Redraw when `until` passes, so a lapsed share stops showing as usable.
    fn expire(&mut self, until: &str, cx: &mut Context<Self>) -> Option<gpui::Task<()>> {
        let left = epoch_seconds(until)? - now();
        let wait = std::time::Duration::from_secs_f64(left.max(0.) + 1.);
        Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }))
    }

    /// The window now open until `until`: a repeated answer never moves it
    /// earlier than what is known.
    fn open_until(&mut self, until: String, cx: &mut Context<Self>) {
        if self
            .window
            .as_deref()
            .is_none_or(|known| later(&until, known))
        {
            self._window_expiry = self.expire(&until, cx);
            self.window = Some(until);
        }
    }

    /// Open for joining, or Get a join code: while the plan allows one
    /// machine and Pro isn't on, the share is held and the Pro card shows.
    fn share(&mut self, way: Way, cx: &mut Context<Self>) {
        if pro::one_machine(cx) {
            self.held = Some(way);
            cx.notify();
            return;
        }
        self.send(way, cx);
    }

    /// This section's held share in the app's Pro session.
    fn key(&self, cx: &Context<Self>) -> SharedString {
        format!("machines:{}", cx.entity_id()).into()
    }

    /// Not now: the share is let go, and its sign-in stopped.
    fn let_go(&mut self, cx: &mut Context<Self>) {
        self.held = None;
        let key = self.key(cx);
        pro::let_go(&key, cx);
        cx.notify();
    }

    /// Pro is on: the held share is sent.
    fn resume_held(&mut self, cx: &mut Context<Self>) {
        let Some(way) = self.held.take() else {
            return;
        };
        pro::session(cx).update(cx, |s, cx| s.release(cx));
        self.send(way, cx);
    }

    /// The Pro card for the held share; `None` while nothing is held.
    fn pro_card(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let way = self.held?;
        if self.pro.is_none() {
            let (key, session) = (self.key(cx), pro::session(cx));
            let resume = cx.subscribe(&session, move |section, _, pro::Resume(held), cx| {
                if *held == key {
                    section.resume_held(cx);
                }
            });
            self.pro = Some((pro::code_field(window, cx), resume));
        }
        let gate = match way {
            Way::Window => pro::Gate::new(self.key(cx), Feature::Machines).holding(
                "The profile opens for joining as soon as you are signed in with Pro.",
                "Opening the profile for joining\u{2026}",
                "Nothing was shared yet.",
                ("The profile can open for joining now.", "Open for joining"),
            ),
            Way::Code => pro::Gate::new(self.key(cx), Feature::Machines).holding(
                "A join code is made as soon as you are signed in with Pro.",
                "Getting a join code\u{2026}",
                "Nothing was shared yet.",
                ("A join code can be made now.", "Get a join code"),
            ),
        };
        let actions = pro::Actions {
            not_now: Some(pro::hook(cx, Self::let_go)),
            resume: Some(pro::hook(cx, Self::resume_held)),
            ..Default::default()
        };
        let (code, _) = self.pro.as_ref()?;
        pro::card(&gate, code, &actions, window, cx)
    }

    /// Open the profile for joining, or issue a code. A share whose outcome
    /// is unknown is repeated under the same request ID, recorded before it
    /// is sent, even from a page opened again.
    fn send(&mut self, way: Way, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let slot = (connection.identity().profile_id.clone(), way);
        let ids = &mut cx.default_global::<Unanswered>().0;
        let repeated = ids.contains_key(&slot);
        let key = ids
            .entry(slot.clone())
            .or_insert_with(|| uuid::Uuid::now_v7().simple().to_string())
            .clone();
        self.busy = true;
        self.note = None;
        cx.notify();
        let sent = key.clone();
        let work = cx.background_executor().spawn(async move {
            let key = sent;
            match way {
                Way::Window => connection
                    .open_for_joining(&key)
                    .map(|w| (w.open_until, None)),
                Way::Code => connection
                    .issue_join_code(&key)
                    .map(|c| (c.expires_at, Some(c.code))),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            // A refusal settles the share whether or not the page is still
            // open; an answer only once the page draws it, so a page that is
            // closed or hidden meanwhile repeats it and shows it then.
            // A home that moves took nothing now, but may have before.
            let unsure = |e: &AddError| lost(e) || (repeated && home_refusal(e).is_some());
            if result.as_ref().is_err_and(|e| !unsure(e)) {
                cx.update(|cx| settle(cx, &slot, &key));
            }
            let _ = this.update(cx, |section, cx| {
                section.busy = false;
                if result.is_ok() {
                    section.unshown = Some((slot, key));
                }
                match result {
                    Ok((until, code)) => {
                        // A code also opens the profile for joining as long.
                        section.open_until(until.clone(), cx);
                        section.read_roots(cx);
                        if let Some(code) = code {
                            section._code_expiry = section.expire(&until, cx);
                            section.code = Some((code, until));
                            section.copied = false;
                        }
                    }
                    // The plan changed since it was read: the share is held,
                    // and the plan read again so the card says its offer.
                    Err(AddError::NeedsPro(_)) => {
                        section.held = Some(way);
                        pro::session(cx).update(cx, |s, cx| s.refresh(cx));
                    }
                    Err(error) => {
                        let again = match &error {
                            AddError::Connection(away) if repeated => away.home_repeated(),
                            _ => None,
                        };
                        section.note = Some(again.map_or_else(|| failure(error), str::to_owned));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

/// The machines of `roots` that have no folder, by ID.
fn without_folder(roots: &Roots) -> Vec<String> {
    let missing = roots.roots.iter().filter(|entry| entry.root.is_none());
    missing.map(|entry| entry.machine_id.clone()).collect()
}

/// Clear a share's request ID once its outcome is known, only while it is
/// still this share's and not a newer one's.
fn settle(cx: &mut gpui::App, slot: &(String, Way), key: &str) {
    let ids = &mut cx.default_global::<Unanswered>().0;
    if ids.get(slot).is_some_and(|stored| stored == key) {
        ids.remove(slot);
    }
}

fn listed(machines: Result<Vec<MachineEntry>, Error>) -> List {
    match machines {
        Ok(machines) => List::Shown(machines),
        Err(Error::BindingRequired | Error::BindingMismatch) => {
            List::Unavailable(super::secrets::CHANGED.into())
        }
        Err(error) if let Some(unread) = error.home_unread() => List::Unavailable(unread.into()),
        Err(_) => List::Unavailable("Couldn\u{2019}t read the profile\u{2019}s machines.".into()),
    }
}

/// Whether deadline `a` is later than `b`; one that can't be read is not.
fn later(a: &str, b: &str) -> bool {
    match (epoch_seconds(a), epoch_seconds(b)) {
        (Some(a), Some(b)) => a > b,
        (Some(_), None) => true,
        _ => false,
    }
}

fn now() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64 / 1000.
}

/// What the person reads when sharing failed.
fn failure(error: AddError) -> String {
    match error {
        AddError::Refused(reason) => reason,
        AddError::NeedsPro(feature) => feature.needs_pro().into(),
        error if lost(&error) => NOT_ANSWERING.into(),
        AddError::Connection(Error::Refused(404)) => {
            "This Agent Interface Core version can\u{2019}t add machines.".into()
        }
        AddError::Connection(Error::Refused(status)) => {
            format!("Agent Interface Core refused it (status {status}).")
        }
        AddError::Connection(Error::BindingRequired | Error::BindingMismatch) => {
            super::secrets::CHANGED.into()
        }
        AddError::Connection(error) => error
            .home_refusal()
            .unwrap_or("The reply wasn\u{2019}t valid.")
            .into(),
    }
}

/// Whether a deadline the service gave has passed.
/// One that can't be read counts as lapsed.
fn lapsed(at: &str) -> bool {
    epoch_seconds(at).is_none_or(|at| at <= now())
}

/// How a machine stands, for its row.
fn standing(machine: &ProfileMachine) -> String {
    let mut parts = Vec::new();
    if machine.home == Some(true) {
        parts.push("Home".to_owned());
    }
    match machine.state {
        MachineState::Online => parts.push("Online".to_owned()),
        MachineState::Offline => parts.push(match &machine.last_seen {
            Some(at) => match epoch_seconds(at) {
                Some(at) => format!(
                    "Offline · last seen {}",
                    crate::desktop::agent_groups::relative_seen(
                        chrono::Utc::now().timestamp() as f64 - at
                    )
                ),
                None => "Offline".to_owned(),
            },
            None => "Offline".to_owned(),
        }),
        MachineState::Unknown => {}
    }
    if let Some(version) = machine.version.as_deref().filter(|v| !v.is_empty()) {
        parts.push(format!("Core {version}"));
    }
    parts.join(" · ")
}

/// Pure membership action gating and Disconnect confirmation wording for
/// machine rows, using explicit `ProfileMachine.home` (`Option<bool>`) and
/// full machine IDs.
mod membership {
    use agent_interface_roster::ProfileMachine;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Action {
        Leave,
        Disconnect,
    }

    pub(super) fn machine_action(local: &ProfileMachine, row: &ProfileMachine) -> Option<Action> {
        if local.id.is_empty() || row.id.is_empty() {
            return None;
        }
        match (local.home, row.home) {
            (Some(false), Some(false)) if local.id == row.id => Some(Action::Leave),
            (Some(true), Some(false)) if local.id != row.id => Some(Action::Disconnect),
            _ => None,
        }
    }

    pub(super) fn disconnect_confirmation(machine: &ProfileMachine) -> String {
        let name = crate::desktop::agent_groups::machine_display_name(&machine.name, &machine.id);
        format!("Disconnect {name} from this profile")
    }
}

impl Render for Section {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Drawing the answer is what settles it.
        if let Some((slot, key)) = self.unshown.take() {
            settle(cx, &slot, &key);
        }
        let held = self.pro_card(window, cx);
        let (t, c) = (tokens(), colors());
        let meta =
            |text: SharedString| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .child(ui::group_heading(
                // More machines are part of Pro: said once, on the title.
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child("Machines")
                    .children(pro::one_machine(cx).then(|| pro::tag(cx)).flatten()),
                // The profile's home keeps the list, so every machine shows the same.
                Some("Where the profile's agents can run. Shared by the whole profile: the same list on every machine."),
            ));
        body = body.children(self.upgrade_banner());
        let entries = match &self.list {
            List::Loading => {
                return body
                    .child(ui::group_note("Reading machines…"))
                    .children(self.home_move_card(cx))
                    .children(self.leave_card(cx))
                    .children(self.offline_card(cx));
            }
            List::Unavailable(why) => {
                if !self.home_move.has_moved() {
                    body = body.child(ui::group_note(why.clone()));
                }
                &[][..]
            }
            List::Shown(entries) => entries.as_slice(),
        };
        // Even when the profile connection is unavailable (e.g. Home offline),
        // local service.sock Leave/Offline, any pending Replace, last reported
        // upgrade plan, and Refresh stay accessible.
        if self.connection.is_none() {
            let pending_replace = self.replace_card(window, cx);
            return body
                .children(self.upgrade_fallback_card())
                .children(self.home_move_card(cx))
                .children(self.leave_card(cx))
                .children(self.offline_card(cx))
                .children(pending_replace)
                .child(
                    div().flex().flex_wrap().gap(px(t.space.s8)).child(
                        ui::button("machines-refresh", "Refresh", ui::Button::Secondary)
                            .when(self.reading, |el| el.opacity(0.5))
                            .on_click(cx.listener(|section, _, _, cx| section.reload(cx))),
                    ),
                );
        }
        let local_machine = self.local_machine_record().map(|e| e.machine.clone());
        let names = super::machine_names(entries);
        let mut card = ui::group_card();
        for (index, entry) in entries.iter().enumerate() {
            let machine = &entry.machine;
            let status = standing(machine);
            let upgrade_lines = self.machine_upgrade_lines(&machine.id);
            let departed = self
                .leave
                .is_departed_or_unverified(&machine.id, entry.membership_generation.as_deref());
            let role_action = local_machine
                .as_ref()
                .and_then(|local| membership::machine_action(local, machine))
                .filter(|action| !(*action == membership::Action::Leave && departed));
            // Allow narrow Settings rows to wrap actions onto a second line
            // while keeping the machine name readable.
            card = card.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(t.space.s10))
                    .min_h(px(t.size.group_row))
                    .px(px(t.space.s14))
                    .py(px(t.space.s6))
                    .when(index > 0, |row| {
                        row.border_t(px(t.size.hairline)).border_color(c.line)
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
                                    .child(names[&machine.id].clone()),
                            )
                            .when(!status.is_empty(), |col| {
                                col.child(meta(status.into()).min_w_0())
                            })
                            .children(upgrade_lines.into_iter().map(|(line, attention)| {
                                ui::text(
                                    div().text_color(if attention {
                                        c.attention_text
                                    } else {
                                        c.muted
                                    }),
                                    &t.text.meta,
                                )
                                .min_w_0()
                                .child(line)
                            })),
                    )
                    .child({
                        let (id, name) = (
                            machine.id.clone(),
                            crate::desktop::agent_groups::machine_display_name(
                                &machine.name,
                                &machine.id,
                            ),
                        );
                        let (upgrade_id, upgrade_name, upgrade_version) =
                            (id.clone(), name.clone(), machine.version.clone());
                        let disconnect_id = id.clone();
                        let new_home = self.offers_home_move(&id, cx).then(|| id.clone());
                        div()
                            .flex()
                            .flex_wrap()
                            .flex_shrink_0()
                            .gap(px(t.space.s10))
                            .child(
                                ui::text_action(format!("machine-settings-{index}"), "Settings")
                                    .on_click(cx.listener(move |section, _, _, cx| {
                                        section.open_settings(id.clone(), name.clone(), cx)
                                    })),
                            )
                            .when(machine.home == Some(false), |actions| {
                                actions.child(
                                    ui::text_action(
                                        format!("machine-upgrade-guide-{index}"),
                                        "Upgrade guide",
                                    )
                                    .on_click(cx.listener(
                                        move |section, _, _, cx| {
                                            section.upgrade.open_guide(
                                                upgrade_id.clone(),
                                                upgrade_name.clone(),
                                                upgrade_version.clone(),
                                            );
                                            cx.notify();
                                        },
                                    )),
                                )
                            })
                            .when_some(new_home, |actions, id| {
                                let selector = format!("machine-move-home-{index}");
                                actions.child(
                                    ui::text_action(selector.clone(), "Move home here")
                                        .debug_selector(move || selector)
                                        .on_click(cx.listener(move |section, _, _, cx| {
                                            section.begin_home_check(id.clone(), cx)
                                        })),
                                )
                            })
                            .when(role_action == Some(membership::Action::Leave), |actions| {
                                actions.child(
                                    ui::text_action(format!("machine-leave-{index}"), "Leave")
                                        .on_click(
                                            cx.listener(|section, _, _, cx| {
                                                section.begin_leave(cx)
                                            }),
                                        ),
                                )
                            })
                            .when(
                                role_action == Some(membership::Action::Disconnect),
                                |actions| {
                                    actions.child(
                                        ui::text_action(
                                            format!("machine-disconnect-{index}"),
                                            "Disconnect",
                                        )
                                        .on_click(
                                            cx.listener(move |section, _, _, cx| {
                                                section.begin_disconnect(disconnect_id.clone(), cx)
                                            }),
                                        ),
                                    )
                                },
                            )
                    })
                    .children(self.copy_lines(index, entry, cx)),
            );
        }
        if !entries.is_empty() {
            body = body.child(card);
        } else if self.list_unavailable() {
            body = body.children(self.upgrade_fallback_card());
        }
        let replace_card = self.replace_card(window, cx);
        let can_open_replace = self.replace_availability() == Some(true)
            && self.pending_replace(cx).is_none()
            && !self.replace.open;
        body = body
            .children(self.upgrade_guide_card(cx))
            .children(self.disconnect_card(cx))
            .children(self.home_move_card(cx))
            .children(self.copy_card(cx))
            .children(self.leave_card(cx))
            .children(self.offline_card(cx))
            .children(replace_card)
            .children(self.settings_card(window, cx));
        let button = |id: &'static str, label: &'static str, kind: ui::Button, way: Way| {
            ui::button_if(!self.busy, id, label, kind).when(!self.busy, |el| {
                el.on_click(cx.listener(move |section, _, _, cx| section.share(way, cx)))
            })
        };
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(t.space.s8))
                .child(button(
                    "machines-code",
                    "Get a join code",
                    ui::Button::Primary,
                    Way::Code,
                ))
                .child(button(
                    "machines-open",
                    "Open for joining",
                    ui::Button::Secondary,
                    Way::Window,
                ))
                .when(can_open_replace, |row| {
                    row.child(
                        ui::button(
                            "machines-replace-agent",
                            "Replace agent machine",
                            ui::Button::Secondary,
                        )
                        .on_click(cx.listener(|section, _, _, cx| section.open_replace(cx))),
                    )
                })
                .child(
                    ui::button("machines-refresh", "Refresh", ui::Button::Secondary)
                        .when(self.reading, |el| el.opacity(0.5))
                        .on_click(cx.listener(|section, _, _, cx| section.reload(cx))),
                ),
        );
        body = body.children(held);
        let live_code = self.code.as_ref().filter(|(_, until)| !lapsed(until));
        match (&self.code, live_code) {
            (_, Some((code, until))) => {
                let (copy, expiry) = (code.clone(), until.clone());
                body = body.child(
                    ui::info_card()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(t.space.s8))
                                .child(div().flex_1().min_w_0().child(ui::mono(code.clone())))
                                .child(
                                    ui::button(
                                        "machines-copy-code",
                                        if self.copied { "Copied" } else { "Copy" },
                                        ui::Button::Secondary,
                                    )
                                    .on_click(cx.listener(move |section, _, _, cx| {
                                        // A code that lapsed since it was drawn is not copied.
                                        if !lapsed(&expiry) {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copy.clone(),
                                            ));
                                            section.copied = true;
                                        }
                                        cx.notify();
                                    })),
                                ),
                        )
                        .child(format!(
                            "Usable once, until {}. On the new machine, choose Settings › Profiles › Join a profile and paste it.",
                            clock(until)
                        )),
                )
            }
            (Some(_), None) => {
                body = body.child(
                    ui::info_card().child("That join code lapsed. Get a new one if you need it."),
                )
            }
            (None, None) => {}
        }
        match &self.window {
            Some(until) if lapsed(until) => {
                body = body.child(ui::info_card().child(
                    "The profile is no longer open for joining. Open it again if you need to.",
                ))
            }
            Some(until) => {
                body = body.child(ui::info_card().child(format!(
                    "Open until {} for requests to join: from a server you join over SSH, or from any machine on your local network. Approve one in Waiting on You only once its fingerprints match. A machine with a join code needs no approval.",
                    clock(until)
                )))
            }
            None => {}
        }
        if let Some(text) = self.rootless_note() {
            body = body.child(meta(text.into()).text_color(c.attention_text));
        }
        if let Some(note) = &self.note {
            body = body.child(meta(note.clone().into()).text_color(c.attention_text));
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tests::{FakeCore, FakeReply, write_test_script};
    use serde_json::json;

    #[gpui::test]
    fn on_one_machine_a_join_code_is_held_and_made_once_signed_in(cx: &mut gpui::TestAppContext) {
        const FREE: &str = r#"{"plan":"free","state":"active","limits":{"profiles":1,"machines":1,"connections":false},"signup":"open"}"#;
        const TRIAL: &str = r#"{"plan":"pro_trial","state":"active","days_left":30,"limits":{"profiles":null,"machines":null,"connections":true},"signup":"open","founding_member":true}"#;
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path().display();
        // Free until the browser sign-in completes on its first poll.
        let script = format!(
            "#!/bin/sh\ncase \"$2 $3\" in\n\
             \x20 'status --json') if [ -f '{d}/done' ]; then printf '%s\\n' '{TRIAL}'; else printf '%s\\n' '{FREE}'; fi ;;\n\
             \x20 'login start') printf '{{\"login_id\":\"l1\",\"authorize_url\":\"https://example.com/in\"}}\\n' ;;\n\
             \x20 'login status') touch '{d}/done'; printf '{{\"login_id\":\"l1\",\"state\":\"completed\",\"status\":%s,\"error\":null}}\\n' '{TRIAL}' ;;\n\
             \x20 *) exit 1 ;;\nesac\n"
        );
        let client = crate::profiles::Client::for_test(
            write_test_script(dir.path(), "core", &script),
            dir.path().to_path_buf(),
            vec![("PATH".into(), "/usr/bin:/bin".into())],
        );
        let server = FakeCore::start("machines-pro");
        server.route(
            "GET",
            "/api/profile/machines",
            FakeReply::ok(json!({"machines": [
                {"id": "machine-machines-pro", "name": "laptop", "home": true, "state": "online"}
            ]})),
        );
        // As long as Agent Interface Core writes one.
        let issued = "e".repeat(1_480);
        server.route(
            "POST",
            "/api/profile/join-codes",
            FakeReply::ok(json!({"code": issued, "expires_at": "2099-01-01T00:00:00Z"})),
        );
        server.route(
            "GET",
            "/api/profile/workspace-roots",
            FakeReply::ok(
                json!({"revision": 1, "workspace_mode": "flexible", "roots": [
                    {"machine_id": "machine-machines-pro", "root": null}
                ]}),
            ),
        );
        let (section, cx) = cx.add_window_view(|_, cx| {
            pro::use_session(client, cx);
            Section::new(server.profile(), cx)
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        let codes = || {
            server
                .requests()
                .iter()
                .filter(|r| r.method == "POST" && r.path == "/api/profile/join-codes")
                .count()
        };

        // The plan allows one machine: Get a join code holds the share.
        section.update(cx, |s, cx| {
            assert!(pro::one_machine(cx));
            s.share(Way::Code, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        assert_eq!(codes(), 0, "nothing is shared before Pro is on");
        let key = section.update_in(cx, |s, window, cx| {
            assert!(s.held == Some(Way::Code));
            assert!(s.pro_card(window, cx).is_some(), "the Pro card shows");
            s.key(cx)
        });

        // Signed in with Pro on: the code is made, with no second press.
        cx.update(|_, cx| {
            pro::session(cx).update(cx, |s, cx| {
                s.hold(pro::Gate::new(key, Feature::Machines), cx);
                s.start(cx);
            })
        });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        cx.refresh().unwrap();
        cx.run_until_parked();
        assert_eq!(codes(), 1);
        section.read_with(cx, |s, cx| {
            assert!(s.held.is_none());
            assert_eq!(
                s.code.as_ref().map(|(c, _)| c.as_str()),
                Some(issued.as_str())
            );
            // Before the code is used: the machine that would hold it back.
            assert!(s.rootless_note().unwrap().contains("laptop"));
            assert!(
                pro::read(cx).unwrap().pending.is_none(),
                "the share is let go"
            );
        });
    }

    /// The page of a profile on `laptop`, which has no folder yet and has
    /// just given out a join code.
    fn page_with_a_code<'a>(
        server: &FakeCore,
        dir: &std::path::Path,
        cx: &'a mut gpui::TestAppContext,
    ) -> (Entity<Section>, &'a mut gpui::VisualTestContext) {
        use super::super::{
            Management,
            tests::{fake_show_cli, serving_profile_json},
        };
        crate::desktop::tests::allow_external_wakes(cx);
        server.route("GET", "/api/secrets", FakeReply::ok(json!({"secrets": []})));
        server.route(
            "POST",
            "/api/profile/join-codes",
            FakeReply::ok(json!({"code": "e".repeat(40), "expires_at": "2099-01-01T00:00:00Z"})),
        );
        the_profile_is_on(server, 1, &[("machine-both", "laptop", None)]);
        let client = fake_show_cli(dir, &serving_profile_json(server, "both"));
        let (id, root) = (server.profile_id().to_owned(), dir.to_path_buf());
        let (page, cx) =
            cx.add_window_view(|_, cx| Management::new(Some(client), Some(root), Some(id), cx));
        cx.simulate_resize(gpui::size(px(1000.), px(3000.)));
        cx.refresh().unwrap();
        cx.run_until_parked();
        let section = page.read_with(cx, |page, _| page.machines.clone().unwrap());
        section.update(cx, |section, cx| section.send(Way::Code, cx));
        cx.run_until_parked();
        cx.refresh().unwrap();
        cx.run_until_parked();
        section.read_with(cx, |section, _| {
            assert!(section.rootless_note().unwrap().contains("laptop"));
        });
        (section, cx)
    }

    /// `server`'s machines from now on: the ID, name and folder of each.
    fn the_profile_is_on(
        server: &FakeCore,
        revision: u64,
        machines: &[(&str, &str, Option<&str>)],
    ) {
        let entries: Vec<_> = machines
            .iter()
            .map(|(id, name, _)| {
                json!({"id": id, "name": name, "home": *id == "machine-both", "state": "online"})
            })
            .collect();
        server.route(
            "GET",
            "/api/profile/machines",
            FakeReply::ok(json!({"machines": entries})),
        );
        let roots = roots_reply(revision, machines);
        server.route("GET", "/api/profile/workspace-roots", roots);
    }

    fn roots_reply(revision: u64, machines: &[(&str, &str, Option<&str>)]) -> FakeReply {
        let roots: Vec<_> = machines
            .iter()
            .map(|(id, _, root)| json!({"machine_id": id, "root": root, "root_required": true}))
            .collect();
        FakeReply::ok(json!({"revision": revision, "workspace_mode": "dedicated", "roots": roots}))
    }

    #[gpui::test]
    fn a_machine_a_refresh_finds_has_its_folder_below(cx: &mut gpui::TestAppContext) {
        let server = FakeCore::start("both");
        let dir = tempfile::tempdir().unwrap();
        let (section, cx) = page_with_a_code(&server, &dir.path().canonicalize().unwrap(), cx);
        assert!(cx.debug_bounds("terminal-root-change-0").is_some());
        assert!(cx.debug_bounds("terminal-root-change-1").is_none());
        // Another computer joins with the code while the page is open.
        the_profile_is_on(
            &server,
            2,
            &[
                ("machine-both", "laptop", None),
                ("far", "server", Some("/ws/team")),
            ],
        );
        section.update(cx, |section, cx| section.reload(cx));
        cx.run_until_parked();
        cx.refresh().unwrap();
        cx.run_until_parked();
        assert_eq!(
            section.read_with(cx, |section, _| section.machine_entries().len()),
            2
        );
        assert!(cx.debug_bounds("terminal-root-change-1").is_some());
    }

    #[gpui::test]
    fn a_folder_set_below_ends_the_warning_that_it_is_missing(cx: &mut gpui::TestAppContext) {
        let server = FakeCore::start("both");
        let dir = tempfile::tempdir().unwrap();
        let (section, cx) = page_with_a_code(&server, &dir.path().canonicalize().unwrap(), cx);
        server.route(
            "POST",
            "/api/profile/workspace-roots/preflight",
            FakeReply::ok(json!({
                "ok": true, "revision": 1, "directory": {"exists": true, "creatable": true},
                "conflicts": [], "overlaps": [],
            })),
        );
        server.route(
            "POST",
            "/api/profile/workspace-roots",
            roots_reply(2, &[("machine-both", "laptop", Some("/ws/team"))]),
        );
        let click = |id: &'static str, cx: &mut gpui::VisualTestContext| {
            cx.refresh().unwrap();
            let bounds = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("{id} is drawn"));
            cx.simulate_click(bounds.center(), gpui::Modifiers::none());
            cx.run_until_parked();
        };
        click("terminal-root-change-0", cx);
        cx.simulate_input("/ws/team");
        click("terminal-root-check", cx);
        click("terminal-root-set", cx);
        let sent = server.requests();
        assert!(
            sent.iter()
                .any(|r| r.method == "POST" && r.path == "/api/profile/workspace-roots")
        );
        assert_eq!(
            section.read_with(cx, |section, _| section.rootless_note()),
            None
        );
    }

    #[gpui::test]
    fn the_warning_goes_with_the_folders_shown_and_with_the_share(cx: &mut gpui::TestAppContext) {
        let server = FakeCore::start("both");
        let dir = tempfile::tempdir().unwrap();
        let (section, cx) = page_with_a_code(&server, &dir.path().canonicalize().unwrap(), cx);
        section.update(cx, |section, _| {
            let until = section.window.replace("2020-01-01T00:00:00Z".into());
            assert_eq!(section.rootless_note(), None, "nothing is open any more");
            section.window = until;
            assert!(section.rootless_note().is_some());
        });
        // The folder was set elsewhere, and one of the two reads of a refresh
        // fails: what the other one found holds for both.
        server.enqueue(
            "GET",
            "/api/profile/workspace-roots",
            FakeReply::json(500, json!({})),
        );
        the_profile_is_on(&server, 2, &[("machine-both", "laptop", Some("/ws/team"))]);
        section.update(cx, |section, cx| section.reload(cx));
        cx.run_until_parked();
        assert_eq!(
            section.read_with(cx, |section, _| section.rootless_note()),
            None
        );
    }

    #[gpui::test]
    fn a_read_begun_before_a_folder_was_set_does_not_bring_the_warning_back(
        cx: &mut gpui::TestAppContext,
    ) {
        let server = FakeCore::start("both");
        let dir = tempfile::tempdir().unwrap();
        let (section, cx) = page_with_a_code(&server, &dir.path().canonicalize().unwrap(), cx);
        let set: Roots = serde_json::from_value(json!({
            "revision": 2, "workspace_mode": "dedicated", "roots": [
                {"machine_id": "machine-both", "root": "/ws/team", "root_required": true}
            ],
        }))
        .unwrap();
        // The read answers what was there before, after the folder was set.
        section.update(cx, |section, cx| {
            section.read_roots(cx);
            section.folders_changed(&set, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            section.read_with(cx, |section, _| section.rootless_note()),
            None
        );
    }

    #[test]
    fn standing_shows_optional_core_version_from_real_fixture() {
        let mut snapshot = agent_interface_roster::Snapshot::default();
        snapshot.update_machines(Some(
            include_str!("../../../../roster/src/profiles/setup/fixtures/machines.json").as_bytes(),
        ));
        assert_eq!(snapshot.machines.len(), 2);
        assert_eq!(
            standing(&snapshot.machines[0]),
            "Home · Online · Core 0.1.0"
        );
        let desktop = standing(&snapshot.machines[1]);
        assert!(
            desktop.starts_with("Offline") && !desktop.contains("Core"),
            "{desktop}"
        );

        // Missing, wrong-type, blank, control, or oversized versions decode as None
        // without dropping the machine; trimmed ASCII graphic versions show cleanly.
        let long = "1".repeat(65);
        let wire = json!({"machines": [
            {"id": "m1", "name": "missing", "state": "online"},
            {"id": "m2", "name": "wrong-type", "home": "yes", "state": "online", "version": 42},
            {"id": "m3", "name": "bad-text", "state": "online", "version": "0.5.2\nspoof"},
            {"id": "m4", "name": "too-long", "state": "online", "version": long},
            {"id": "m5", "name": "trimmed", "state": "unknown", "version": " 0.5.2 "}
        ]});
        snapshot.update_machines(Some(&serde_json::to_vec(&wire).unwrap()));
        assert_eq!(snapshot.machines[0].home, None);
        assert_eq!(snapshot.machines[1].home, None);
        let rows: Vec<String> = snapshot.machines.iter().map(standing).collect();
        assert_eq!(
            rows,
            vec!["Online", "Online", "Online", "Online", "Core 0.5.2"]
        );
    }

    #[test]
    fn machine_membership_actions_gate_by_explicit_role_and_full_id() {
        let mut snapshot = agent_interface_roster::Snapshot::default();
        snapshot.update_machines(Some(
            include_str!("../../../../roster/src/profiles/setup/fixtures/machines.json").as_bytes(),
        ));
        let (home, member) = (&snapshot.machines[0], &snapshot.machines[1]);
        let mut peer_member = member.clone();
        peer_member.id.push('0');
        let mut unknown = member.clone();
        unknown.home = None;
        let mut same_id_member = home.clone();
        same_id_member.home = Some(false);

        assert_eq!(
            membership::machine_action(member, member),
            Some(membership::Action::Leave)
        );
        assert_eq!(membership::machine_action(member, &peer_member), None);
        assert_eq!(membership::machine_action(member, home), None);
        assert_eq!(
            membership::machine_action(home, member),
            Some(membership::Action::Disconnect)
        );
        assert_eq!(membership::machine_action(home, home), None);
        assert_eq!(membership::machine_action(home, &same_id_member), None);
        assert_eq!(membership::machine_action(&unknown, &unknown), None);
        assert_eq!(membership::machine_action(home, &unknown), None);
        assert_eq!(
            membership::disconnect_confirmation(member),
            "Disconnect desktop from this profile"
        );
    }
}
