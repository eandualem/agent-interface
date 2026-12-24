//! The Access pane: what each agent may reach, who is above whom, and the
//! named browsers. It reads Agent Interface Core live; every change goes to
//! Core, and the pane shows what Core returns, a refusal and its
//! reason included.
use super::{NameEvent, NameField, colors, tokens, ui};
use crate::desktop::components::Scrolling as _;
use agent_interface_roster::{
    MachineState,
    profiles::{
        Connection, Error,
        access::{
            AgentAccess, AuthorityReason, BulkEdit, BulkResult, Capability, CleanupKind,
            CleanupNotice, Extra, Failure, Grant, GrantStatus, Mode, Overview, Placed, Preflight,
            Refusal, Revocation, RevocationStatus, Role, RoleDefaults, ScopeKind, SwarmAccess,
            swarm_states::Known,
        },
        browsers::{
            self as served, Browsers, Complete, Create, Detail, Policies, Request, Save, Session,
            SignInTo, Site,
        },
        github_identity::{AgentGitHub, Mode as GitHubMode},
    },
};
use futures::StreamExt as _;
use gpui::{Context, Div, Entity, Render, Subscription, Task, Window, div, prelude::*, px};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

mod adding;
mod agents;
mod browsers;
mod bulk;
mod commands;
mod development;
mod extras;
mod github;
mod model;
mod preflight;
mod restart;
mod scope;
mod ssh;
mod state_row;
mod swarm_lines;
mod swarms;
#[cfg(test)]
mod tests;

use adding::{Adding, Slot};

/// How often the pane reads Core again, as the other live views do.
const EVERY: Duration = Duration::from_secs(3);

/// What one read of the pane returns: the agents, the browsers, the shown
/// browser's detail, the agents' site requests and the sites of each
/// browser given site by site (none where its read failed).
type Read = (
    Result<Overview, Error>,
    Option<Browsers>,
    Option<Detail>,
    Option<Vec<Request>>,
);

/// Which of the pane's two views is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Agents,
    Browsers,
    /// The profile's GitHub App and the owner's GitHub sign-in.
    GitHub,
}

/// Which small menu is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Menu {
    Role,
    Superior,
    /// The agents a browser can be given to.
    BrowserUser,
    /// The agents that can be let give it out.
    BrowserGiver,
    /// The agents a new browser's sheet can offer besides its chips.
    BrowserAnother,
    /// The agents that can be let use a browser's site, by a hash of the
    /// browser's ID and the site's host, so a site added before it in the
    /// list never takes over the open menu.
    SiteAgent(u64),
    /// The agents a sign-in's Done can let use its site.
    SignInAgent,
    /// The agents that can be added to a team scope.
    ScopeAgent,
    /// The capability a bulk edit sets.
    BulkCapability,
}

/// What the agents list says of the chosen agent's launch, which can change
/// while its access revision stays the same.
#[derive(Clone, Debug, PartialEq)]
struct LaunchSigns {
    agent: String,
    live_mode: Option<Mode>,
    /// Whether its mode waits for a restart, and its machine's ID, from a
    /// Core whose records carry machine-dependent settings.
    settings: Option<(Option<bool>, Option<String>)>,
}

/// A change sent to Core.
#[derive(Clone, Debug)]
enum Change {
    Grant(String, Grant),
    /// Take a grant away from an agent, by the grant's ID.
    Revoke(String, String),
    /// Turn one of an agent's management capabilities on or off.
    Capability(String, Capability, bool),
    /// Allow an agent one of its CLI's extras, or not.
    RuntimeExtra(String, Extra, bool),
    DevelopmentAccess(String, bool),
    /// All of an agent's Swarm access.
    SwarmAccess(String, SwarmAccess),
    Mode(String, Mode),
    /// Whether an unsandboxed agent skips its CLI's permission prompts.
    SkipPrompts(String, bool),
    /// An agent's target scope kind.
    Scope(String, ScopeKind),
    /// Add an agent to a team scope, or take it out.
    ScopeAgent(String, String, bool),
    /// One edit made to several agents.
    Bulk(BulkEdit),
    Place(String, Role, Option<String>),
    /// Set who an agent acts as on GitHub, or return it to the profile's
    /// default with none.
    GitHub(String, Option<GitHubMode>),
    Browser(BrowserChange),
    /// Hide a cleanup notice, by its ID; what it names stays on disk.
    DismissCleanup(String),
}

/// A change to a named browser, by its ID.
#[derive(Clone, Debug)]
enum BrowserChange {
    Create(Create),
    Show(String),
    Save(String, Save),
    Check(String),
    /// Its policies, as a change to the revision they were drawn from.
    Policies(String, Policies, Option<u64>),
    /// End the hold begun at this time, as Core gave it.
    TakeBack(String, String),
    Delete(String),
    /// Open a browser's Chrome for the owner to sign in to a site.
    SignIn(SignInTo),
    /// Done: approve the sign-in's site, by the sign-in's ID.
    Complete(String, Complete),
    /// Cancel the sign-in, by its ID.
    CancelSignIn(String),
    /// Who may use one of its sites, as a change to the sites' revision.
    Site(String, Site, Option<u64>),
    /// Decline an agent's site request, by its ID.
    Decline(String),
}

/// What Core returned for a change.
enum Applied {
    /// An agent's record now, with what the reply said of the change.
    Access(Box<AgentAccess>, Option<String>),
    Placed(Placed),
    /// Who an agent acts as on GitHub now, by its name.
    GitHub(String, AgentGitHub),
    /// How a bulk edit went for each agent.
    Bulk(Vec<BulkResult>),
    /// A browser as Core returned it.
    Browser(Box<Detail>),
    /// A browser taken back or deleted, by its ID and whether it was
    /// deleted.
    Released(String, bool, bool),
    /// A change whose reply carries nothing: what it changed is read again.
    Settled,
}

/// A line at the top of the pane about the last change: a warning Core
/// served with it, or why it refused it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Notice {
    text: String,
    refused: bool,
}

/// A mode the person is weighing for an agent, with what switching to it
/// would do once Core has said.
pub(super) struct Switching {
    pub agent: String,
    pub mode: Mode,
    pub preflight: Option<Result<Preflight, String>>,
}

/// A role the person is weighing for an agent, with its defaults once read.
pub(super) struct Placing {
    pub agent: String,
    pub role: Role,
    pub defaults: Option<Result<RoleDefaults, String>>,
}

/// An in-flight add-repository/folder request, bound to the draft generation
/// that submitted it and the raw text the user typed.
struct AddPending {
    agent: String,
    adding: Adding,
    sent_value: String,
    raw_value: String,
    submit_gen: u64,
}

/// A saved add-repository/folder draft, bound to the generation that created
/// or submitted it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AddDraft {
    adding: Adding,
    text: String,
    error: Option<String>,
    generation: u64,
}

pub(super) struct Pane {
    selection: std::cell::RefCell<super::selection::Selection>,
    connection: Connection,
    visible: Rc<Cell<bool>>,
    /// The profile's agents as last observed, for which of them run.
    agents: crate::desktop::agent_status::LiveAgents,
    /// The records last read; none before the first read.
    model: Option<model::Model>,
    /// When they were read, as HH:MM.
    read_at: Option<String>,
    /// A digest of the ages the pane last drew, so a read that changes no
    /// record still draws one that has grown.
    drawn_ages: Option<u64>,
    /// Why the last read failed, shown over the records still drawn.
    error: Option<String>,
    reading: bool,
    /// The agents whose own records are being read.
    records_reading: HashSet<String>,
    /// Those of them to read once more when that read ends, as something
    /// changed while it was under way.
    records_again: HashSet<String>,
    /// Selected agent whose detail read failed, to retry on the next overview
    /// while it still has an unknown grant status.
    record_retry: Option<(String, Option<String>)>,
    /// The chosen agent, its machine's ID and whether that machine was last
    /// known to be online or offline.
    machine_seen: Option<(String, String, MachineState)>,
    /// A read asked for while one was under way, made when it ends.
    again: bool,
    /// How many change replies have been applied, so a read that started
    /// before one is not shown over it.
    writes: u64,
    /// Monotonic request start sequence shared across overview and detail
    /// reads so same-revision replies stay strictly ordered per agent.
    fetch_seq: u64,
    shown: Shown,
    filter: model::Filter,
    query: Entity<NameField>,
    /// The chosen agent, by name.
    selected: Option<String>,
    /// Whether a pane too narrow for the list beside the detail shows the
    /// chosen agent in place of the list: the side the person works in,
    /// kept at any width.
    narrow_detail: bool,
    /// The width the agents and their detail were last drawn at.
    width: super::listing::Width,
    /// Whether every main agent is listed, not only the first few.
    all_main: bool,
    /// The chosen agent's row opened in place, if any.
    fold: Option<agents::Fold>,
    commands: Option<(Entity<commands::History>, Subscription)>,
    ssh: ssh::State,
    menu: Option<Menu>,
    adding: Option<Adding>,
    /// The grant, by its ID, whose revocation waits for the person to confirm
    /// that it stops the agent.
    revoking: Option<String>,
    add_field: Entity<NameField>,
    /// Inline refusal for the open add-repository/folder form.
    add_error: Option<String>,
    /// Saved add drafts, by agent and form.
    add_drafts: HashMap<(String, Slot), AddDraft>,
    /// The in-flight add change.
    add_pending: Option<AddPending>,
    /// Monotonic counter distinguishing add submissions and explicit cancels.
    add_generation: u64,
    /// Generation of the currently open add-repository/folder draft (0 when closed).
    pub(super) active_add_gen: u64,
    /// Last explicit cancel generation, by agent and form.
    add_cancelled_gen: HashMap<(String, Slot), u64>,
    /// The control whose change is under way; one change at a time.
    sending: Option<String>,
    switching: Option<Switching>,
    placing: Option<Placing>,
    bulk: Option<bulk::Bulk>,
    restart: restart::State,
    notice: Option<Notice>,
    /// Why the last change to an agent's Swarm access was refused,
    /// with that agent.
    swarm_error: Option<(String, String)>,
    /// What a new member of each agent's swarms gets, as far as the person
    /// asked, by the agent's name.
    swarm_checks: HashMap<String, preflight::Check>,
    /// Agent whose DELETE grant produced the active `Revocation pending` notice,
    /// cleared automatically once a fresh detail read confirms revocation cleared.
    revocation_notice_agent: Option<String>,
    /// Agent + obsolete overview registration where a detail read already saw a
    /// newer registration; prevents recursive detail/overview hot loops until
    /// overview brings the new registration.
    reg_mismatch_reread: Option<(String, String)>,
    /// Counters suppressing async `NameEvent::Changed` from programmatic `set_value`.
    suppress_add_changes: usize,
    suppress_browser_changes: usize,
    /// What had focus before a field took it, to give it back.
    return_focus: Option<gpui::FocusHandle>,
    /// The menu a press outside just closed, so the press on its own button
    /// does not open it again.
    dismissed: Option<(Menu, std::time::Instant)>,
    /// The browsers view: the chosen browser and the new browser sheet.
    browsing: browsers::Browsing,
    /// Whether the browsers' newest sessions are to be read again, and
    /// whether a read of them is under way.
    newest_due: bool,
    reading_newest: bool,
    /// Whether the sites of the browsers given site by site are being read.
    reading_sites: bool,
    /// What Core no longer uses and left on disk, as last read.
    cleanup: Vec<CleanupNotice>,
    /// Whether those notices are to be read again, and whether a read of
    /// them is under way.
    cleanup_due: bool,
    reading_cleanup: bool,
    /// Advanced whenever the browsers change apart from a read of them (one
    /// pushed, one deleted, a stream resync), so a read begun before, which
    /// shows them as they were, is dropped.
    browsers_changed: u64,
    /// The new browser's name and address.
    name_field: Entity<NameField>,
    opens_field: Entity<NameField>,
    /// The address of a site to add to a browser.
    site_field: Entity<NameField>,
    /// The GitHub view, read while it is shown.
    github: Entity<github::GitHub>,
    _poll: Option<Task<()>>,
    _stream: BrowserStream,
    _fields: [Subscription; 7],
}

/// The worker that follows `browser.changed`, stopped when the pane goes.
struct BrowserStream {
    live: agent_interface_roster::StreamCancel,
    _changes: Task<()>,
}

impl Drop for BrowserStream {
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
    /// Whether one of its menus is open.
    pub(in crate::desktop) fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    #[cfg(test)]
    pub(super) fn agent_access(
        &self,
        name: &str,
    ) -> Option<agent_interface_roster::profiles::access::AgentAccess> {
        self.model
            .as_ref()?
            .agent(name)
            .map(|agent| agent.access.clone())
    }

    #[cfg(test)]
    pub(super) fn selected_agent_name(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    #[cfg(test)]
    pub(super) fn is_sending(&self) -> bool {
        self.sending.is_some()
    }

    #[cfg(test)]
    pub(super) fn is_switching(&self) -> bool {
        self.switching.is_some()
    }

    #[cfg(test)]
    pub(super) fn preflight_result(
        &self,
    ) -> Option<Result<agent_interface_roster::profiles::access::Preflight, String>> {
        self.switching.as_ref()?.preflight.clone()
    }

    #[cfg(test)]
    pub(super) fn add_form_open(&self) -> bool {
        self.adding.is_some()
    }

    #[cfg(test)]
    pub(super) fn add_draft_value(&self, cx: &gpui::App) -> String {
        self.add_field.read(cx).value().to_owned()
    }

    #[cfg(test)]
    pub(super) fn add_error_text(&self) -> Option<&str> {
        self.add_error.as_deref()
    }

    #[cfg(test)]
    pub(super) fn notice_text(&self) -> Option<(&str, bool)> {
        self.notice
            .as_ref()
            .map(|notice| (notice.text.as_str(), notice.refused))
    }

    #[cfg(test)]
    pub(super) fn shows_skip_prompts(&self, name: &str) -> bool {
        self.model
            .as_ref()
            .and_then(|model| model.agent(name))
            .is_some_and(|agent| agents::offers_skip_prompts(agent.access.mode))
    }

    #[cfg(test)]
    pub(super) fn other_access_grant_ids(&self, name: &str) -> Vec<String> {
        let Some(model) = &self.model else {
            return Vec::new();
        };
        let Some(agent) = model.agent(name) else {
            return Vec::new();
        };
        agents::other_access_entries(agent, model)
            .into_iter()
            .map(|entry| entry.id.clone())
            .collect()
    }

    #[cfg(test)]
    pub(super) fn is_grant_changeable(&self, name: &str, grant_id: &str) -> bool {
        let Some(agent) = self.model.as_ref().and_then(|model| model.agent(name)) else {
            return false;
        };
        model::grants(agent)
            .iter()
            .find(|entry| entry.id == grant_id)
            .is_some_and(|entry| model::changeable(agent, entry))
    }

    #[cfg(test)]
    pub(super) fn offers_add_repo(&self, name: &str) -> bool {
        self.model
            .as_ref()
            .and_then(|model| model.agent(name))
            .is_some_and(agents::offers_add_repo)
    }

    #[cfg(test)]
    pub(super) fn select_agent_for_test(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_agent(name.to_owned(), window, cx);
    }

    #[cfg(test)]
    pub(super) fn start_add_repo_for_test(
        &mut self,
        access: agent_interface_roster::profiles::access::RepositoryAccess,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_add(Adding::Repository(access), window, cx);
        self.set_add_field(value, cx);
    }

    #[cfg(test)]
    pub(super) fn submit_add_for_test(&mut self, cx: &mut Context<Self>) -> bool {
        self.submit_add(cx)
    }

    #[cfg(test)]
    pub(super) fn start_switch_for_test(
        &mut self,
        agent: &str,
        mode: Mode,
        cx: &mut Context<Self>,
    ) {
        self.start_switch(agent.to_owned(), mode, cx);
    }

    #[cfg(test)]
    pub(super) fn confirm_switch_for_test(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(switching) = &self.switching else {
            return false;
        };
        if !matches!(&switching.preflight, Some(Ok(preflight)) if preflight.compatible) {
            return false;
        }
        let (name, mode) = (switching.agent.clone(), switching.mode);
        self.confirm_switch(name, mode, cx);
        true
    }

    pub(super) fn new(
        connection: Connection,
        visible: Rc<Cell<bool>>,
        agents: crate::desktop::agent_status::LiveAgents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = |window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut field = NameField::bare_filter(window, cx);
                field.focus = field.focus.clone().tab_stop(true);
                field
            })
        };
        let query = field(window, cx);
        let add_field = cx.new(|cx| NameField::bare("", window, cx));
        let name_field = cx.new(|cx| NameField::bare("", window, cx));
        let opens_field = cx.new(|cx| NameField::bare("", window, cx));
        let site_field = cx.new(|cx| NameField::bare("", window, cx));
        let changed =
            cx.subscribe_in(
                &query,
                window,
                |pane, _, event: &NameEvent, window, cx| match event {
                    NameEvent::Changed(_) => cx.notify(),
                    NameEvent::Cancel => pane.leave_field(window, cx),
                    NameEvent::Save => {}
                },
            );
        // Leaving a field gives the keys back to the pane.
        let added = cx.subscribe_in(
            &add_field,
            window,
            |pane, _, event: &NameEvent, window, cx| match event {
                NameEvent::Save => {
                    if pane.submit_add(cx) {
                        pane.leave_field(window, cx);
                    }
                }
                NameEvent::Cancel => {
                    pane.cancel_add(window, cx);
                }
                NameEvent::Changed(_) => {
                    if pane.suppress_add_changes > 0 {
                        pane.suppress_add_changes -= 1;
                        cx.notify();
                        return;
                    }
                    pane.add_error = None;
                    pane.save_add_draft(cx);
                    cx.notify();
                }
            },
        );
        // A narrow pane draws the side whose field has the keys, however
        // they got there: Find on the list, adding to the chosen agent.
        let into_find = query.read(cx).focus.clone();
        let into_find = cx.on_focus_in(&into_find, window, |pane, _, cx| {
            pane.narrow_detail = false;
            cx.notify();
        });
        let into_add = Self::keeps_detail(&add_field, window, cx);
        // Enter in the new browser's fields opens it, or keeps a new name;
        // Escape cancels the sheet.
        let new_field = |field: &Entity<NameField>, window: &mut Window, cx: &mut Context<Self>| {
            cx.subscribe_in(
                field,
                window,
                |pane, _, event: &NameEvent, window, cx| match event {
                    NameEvent::Save => {
                        if pane
                            .browsing
                            .new
                            .as_ref()
                            .is_some_and(|new| new.id.is_none())
                        {
                            pane.create_browser(cx);
                        } else if let Some(new) = &mut pane.browsing.new {
                            new.renaming = false;
                            new.before_rename = None;
                        }
                        pane.leave_field(window, cx);
                    }
                    NameEvent::Cancel => pane.escape_new(window, cx),
                    NameEvent::Changed(_) => {
                        if pane.suppress_browser_changes > 0 {
                            pane.suppress_browser_changes -= 1;
                            cx.notify();
                            return;
                        }
                        if let Some(new) = &mut pane.browsing.new {
                            new.error = None;
                        }
                        // A Watch being read would close Access over it.
                        pane.browsing.watch_asked += 1;
                        cx.notify();
                    }
                },
            )
        };
        // Enter in a browser's new site signs in to it; Escape closes it.
        let sited = cx.subscribe_in(
            &site_field,
            window,
            |pane, _, event: &NameEvent, window, cx| match event {
                NameEvent::Save => pane.add_site(cx),
                NameEvent::Cancel => pane.close_add_site(window, cx),
                NameEvent::Changed(_) => {
                    pane.browsing.site_draft += 1;
                    pane.browsing.watch_asked += 1;
                    if let Some((_, error)) = &mut pane.browsing.adding_site {
                        *error = None;
                    }
                    cx.notify();
                }
            },
        );
        let named = new_field(&name_field, window, cx);
        let opened = new_field(&opens_field, window, cx);
        let stream = BrowserStream::start(connection.clone(), cx);
        let github = cx.new(|_| github::GitHub::new(connection.clone(), visible.clone()));
        let mut pane = Self {
            selection: Default::default(),
            connection,
            visible,
            agents,
            model: None,
            read_at: None,
            drawn_ages: None,
            error: None,
            reading: false,
            records_reading: HashSet::new(),
            records_again: HashSet::new(),
            record_retry: None,
            machine_seen: None,
            again: false,
            writes: 0,
            fetch_seq: 0,
            shown: Shown::Agents,
            filter: model::Filter::All,
            query,
            selected: None,
            narrow_detail: false,
            width: Default::default(),
            all_main: false,
            fold: None,
            commands: None,
            ssh: ssh::State::default(),
            menu: None,
            adding: None,
            revoking: None,
            add_field,
            add_error: None,
            add_drafts: HashMap::new(),
            add_pending: None,
            add_generation: 0,
            active_add_gen: 0,
            add_cancelled_gen: HashMap::new(),
            sending: None,
            switching: None,
            placing: None,
            bulk: None,
            restart: restart::State::default(),
            notice: None,
            swarm_error: None,
            swarm_checks: HashMap::new(),
            revocation_notice_agent: None,
            reg_mismatch_reread: None,
            suppress_add_changes: 0,
            suppress_browser_changes: 0,
            return_focus: None,
            dismissed: None,
            browsing: browsers::Browsing::default(),
            newest_due: true,
            reading_newest: false,
            reading_sites: false,
            cleanup: Vec::new(),
            cleanup_due: true,
            reading_cleanup: false,
            browsers_changed: 0,
            name_field,
            opens_field,
            site_field,
            github,
            _poll: None,
            _stream: stream,
            _fields: [changed, added, into_find, into_add, named, opened, sited],
        };
        // Defer the initial read until after the caller applies the real window
        // visibility: a pane created in a hidden window starts with visible = true
        // provisionally until layout updates it.
        pane._poll = Some(cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |pane, cx| {
                pane._poll = None;
                if should_start_initial_read(
                    pane.visible.get(),
                    pane.reading,
                    pane.model.is_some() || pane.error.is_some(),
                ) {
                    pane.read(cx);
                    pane.ensure_polling(cx);
                } else if pane.visible.get() {
                    pane.ensure_polling(cx);
                }
            });
        }));
        pane
    }

    fn ensure_polling(&mut self, cx: &mut Context<Self>) {
        if !self.visible.get() || self._poll.is_some() {
            return;
        }
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(EVERY).await;
                let keep = this.update(cx, |pane, cx| {
                    if !pane.visible.get() {
                        pane._poll = None;
                        return false;
                    }
                    // A list read begun now would overtake an agent's own
                    // record still being read, each time it is this slow.
                    if pane.records_reading.is_empty() {
                        pane.read(cx);
                    }
                    true
                });
                if !matches!(keep, Ok(true)) {
                    return;
                }
            }
        }));
    }

    /// Read again immediately when the pane becomes visible and restart its
    /// poll loop if it paused while hidden.
    pub(super) fn wake(&mut self, cx: &mut Context<Self>) {
        if !self.visible.get() {
            return;
        }
        // Shown again after being hidden: what was read before is read again.
        self.github.update(cx, |github, _| github.stale());
        self.cleanup_due = true;
        self.read(cx);
        self.ensure_polling(cx);
        cx.notify();
    }

    /// Read the agents and browsers, unless the view is hidden. A
    /// read asked for while one is under way follows it, so a change's
    /// result is never left behind an older read.
    fn read(&mut self, cx: &mut Context<Self>) {
        if !self.visible.get() {
            return;
        }
        if self.shown == Shown::GitHub {
            self.github.update(cx, |github, cx| github.read(cx));
        }
        if self.reading {
            self.again = true;
            return;
        }
        self.reading = true;
        let (writes, forgotten) = (self.writes, self.browsers_changed);
        let started_seq = self.next_fetch_seq();
        let before_signs = self.launch_signs();
        let connection = self.connection.clone();
        let shown = self.browsing.shown_id(self.shown == Shown::Browsers);
        let requested_detail = shown.is_some();
        let read = cx.background_executor().spawn(async move {
            let overview = connection.access_overview();
            // Browsers only add to the pane, so their own failure keeps the
            // last ones read.
            let browsers = connection.browsers(None).ok();
            // The poll never checks a browser: a check closes a sign-in
            // window first, so only the person's Save or check does that.
            let detail = shown.and_then(|id| connection.browser(&id).ok());
            // As for the browsers: a failed read keeps the requests shown.
            let requests = connection.browser_requests(None).ok();
            (overview, browsers, detail, requests)
        });
        cx.spawn(async move |this, cx| {
            let (overview, browsers, detail, requests): Read = read.await;
            // The shown browser's detail says who may use its sites.
            let sites: Vec<_> = detail
                .iter()
                .filter(|detail| model::site_by_site(&detail.browser))
                .map(|d| {
                    (
                        d.browser.id.clone(),
                        Some((d.sites_revision, d.sites.clone())),
                    )
                })
                .collect();
            let _ = this.update(cx, |pane, cx| {
                pane.reading = false;
                // The poll reads every few seconds and most reads change
                // nothing drawn, so only a change draws again.
                let small = |pane: &Self| {
                    (
                        pane.browsing.new.clone(),
                        pane.browsing.chosen.clone(),
                        pane.selected.clone(),
                        pane.error.clone(),
                        pane.read_at.clone(),
                    )
                };
                let before = small(pane);
                let mut changed = false;
                if pane.writes != writes || pane.browsers_changed != forgotten {
                    // Read before a change's reply was applied, or before
                    // a pushed change or sites forgotten that this read may
                    // bring back: the read that follows shows the newer state.
                    pane.again = true;
                } else if pane.model.is_none() {
                    match overview {
                        Ok(overview) => {
                            changed = true;
                            let model = pane.model.get_or_insert_with(Default::default);
                            let _ = model.read_overview_seq(overview, started_seq);
                            model.overview_fresh = true;
                            if let Some(browsers) = browsers {
                                let complete = !browsers.incomplete;
                                model.browsers = browsers;
                                model.browsers_read = complete;
                                model.read_sites(sites);
                            } else {
                                model.browsers_read = false;
                            }
                            model.requests = requests;
                            if let Some(detail) = &detail {
                                pane.browsing.endpoint_read(detail, started_seq);
                            }
                            if detail.is_some() {
                                changed |= pane.browsing.read(detail);
                            } else if requested_detail {
                                changed |= replace(&mut pane.browsing.detail_fresh, false);
                            }
                            pane.keep_new(cx);
                            pane.keep_browser();
                            pane.read_at = Some(chrono::Local::now().format("%H:%M").to_string());
                            pane.error = None;
                            pane.keep_selection(cx);
                            pane.sync_restart_selected();
                            pane.reread_restart_selected(None, cx);
                            pane.read_unread_record(cx);
                            pane.reread_unknown_selected(None, cx);
                        }
                        Err(error) => {
                            changed |= replace(&mut pane.browsing.detail_fresh, false);
                            pane.error = Some(failure(error));
                        }
                    }
                } else {
                    let mut read_error: Option<Error> = None;
                    let mut replaced = Vec::new();
                    let mut verify_agents = Vec::new();
                    let overview_ok = overview.is_ok();
                    let before_known = overview_ok.then(|| pane.selected_known_grants()).flatten();
                    if let Some(model) = pane.model.as_mut() {
                        match overview {
                            Ok(overview) => {
                                let (read, anew, verify) =
                                    model.read_overview_seq(overview, started_seq);
                                changed |= read;
                                changed |= replace(&mut model.overview_fresh, true);
                                replaced = anew;
                                verify_agents = verify;
                            }
                            Err(error) => {
                                changed |= replace(&mut model.overview_fresh, false);
                                read_error = Some(error);
                            }
                        }
                        if let Some(browsers) = browsers {
                            let complete = !browsers.incomplete;
                            changed |= replace(&mut model.browsers, browsers);
                            changed |= replace(&mut model.browsers_read, complete);
                            changed |= model.read_sites(sites);
                        } else {
                            changed |= replace(&mut model.browsers_read, false);
                        }
                        if requests.is_some() {
                            changed |= replace(&mut model.requests, requests);
                        }
                    }
                    for name in &replaced {
                        pane.forget_forms(name);
                        changed = true;
                    }
                    if let Some(detail) = &detail {
                        pane.browsing.endpoint_read(detail, started_seq);
                    }
                    if detail.is_some() {
                        changed |= pane.browsing.read(detail);
                    } else if requested_detail || !overview_ok {
                        changed |= replace(&mut pane.browsing.detail_fresh, false);
                    }
                    if overview_ok {
                        pane.read_at = Some(chrono::Local::now().format("%H:%M").to_string());
                    }
                    pane.error = read_error.map(failure);
                    pane.keep_new(cx);
                    pane.keep_browser();
                    if overview_ok {
                        pane.keep_selection(cx);
                        pane.sync_restart_selected();
                        // First, as it repeats a read already under way.
                        pane.reread_restart_selected(before_signs, cx);
                        pane.read_unread_record(cx);
                        pane.reread_unknown_selected(before_known, cx);
                        for name in verify_agents {
                            pane.read_record(name, cx);
                        }
                    }
                }
                pane.sync_commands(cx);
                pane.sync_ssh();
                pane.poll_restart_jobs(cx);
                if std::mem::take(&mut pane.again) {
                    pane.read(cx);
                }
                pane.read_newest(cx);
                pane.read_sites(cx);
                pane.read_cleanup(cx);
                let now = chrono::Local::now().fixed_offset();
                // A read that lands while hidden is kept and drawn on show.
                if pane.visible.get()
                    && (changed
                        || small(pane) != before
                        || pane.drawn_ages
                            != Some(age_digest(
                                pane.model.as_ref(),
                                &pane.browsing,
                                &pane.swarm_checks,
                                &now,
                            )))
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Read the cleanup notices once they are due: on load, when the pane is
    /// shown again and after one is dismissed, not on every poll.
    fn read_cleanup(&mut self, cx: &mut Context<Self>) {
        if !self.cleanup_due || self.reading_cleanup || !self.visible.get() {
            return;
        }
        (self.cleanup_due, self.reading_cleanup) = (false, true);
        let connection = self.connection.clone();
        let read = cx
            .background_executor()
            .spawn(async move { connection.cleanup_notices() });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |pane, cx| {
                pane.reading_cleanup = false;
                if pane.cleanup_due {
                    // One was dismissed since: this read may still hold it.
                    return pane.read_cleanup(cx);
                }
                match read {
                    Ok(notices) => {
                        if replace(&mut pane.cleanup, notices) {
                            cx.notify();
                        }
                    }
                    // Not answered: asked again with the next poll.
                    Err(Error::Unavailable) => pane.cleanup_due = true,
                    Err(_) => {}
                }
            });
        })
        .detach();
    }

    /// Read each browser's newest session, for the shown agent's browser
    /// rows, once it is due: when the shown agent changes or a browser
    /// changes. It runs beside the pane's own read, so a slow one holds
    /// neither up.
    fn read_newest(&mut self, cx: &mut Context<Self>) {
        let Some(model) = &self.model else { return };
        if !self.newest_due
            || self.reading_newest
            || self.shown != Shown::Agents
            || self.selected.is_none()
        {
            return;
        }
        self.newest_due = false;
        self.reading_newest = true;
        let ids: Vec<String> = model.browsers.items.iter().map(|b| b.id.clone()).collect();
        let connection = self.connection.clone();
        let read = cx.background_executor().spawn(async move {
            ids.into_iter()
                .filter_map(|id| {
                    let newest = connection.browser_sessions(&id, None, Some(1)).ok()?;
                    Some((id, newest.items.into_iter().next()?))
                })
                .collect::<HashMap<String, Session>>()
        });
        cx.spawn(async move |this, cx| {
            let newest = read.await;
            let _ = this.update(cx, |pane, cx| {
                pane.reading_newest = false;
                let changed = pane
                    .model
                    .as_mut()
                    .is_some_and(|model| replace(&mut model.newest, newest));
                // Due again while this read was under way.
                pane.read_newest(cx);
                if changed && pane.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Read who may use each site of the browsers given site by site, for
    /// the agents' rows: only a browser's detail says, so only one whose
    /// listed sites revision differs from the one last read (or that lists
    /// none) is read. It runs beside the pane's own read, as a detail may
    /// wait on its machine.
    fn read_sites(&mut self, cx: &mut Context<Self>) {
        let Some(model) = &self.model else { return };
        if self.reading_sites {
            return;
        }
        let ids: Vec<String> = model
            .browsers
            .items
            .iter()
            .filter(|browser| {
                model::site_by_site(browser)
                    && (browser.sites_revision.is_none()
                        || model.sites.get(&browser.id).map(|(read, _)| *read)
                            != Some(browser.sites_revision))
            })
            .map(|browser| browser.id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        self.reading_sites = true;
        let (writes, forgotten) = (self.writes, self.browsers_changed);
        let connection = self.connection.clone();
        let read = cx.background_executor().spawn(async move {
            ids.into_iter()
                .map(|id| {
                    let sites = connection
                        .browser(&id)
                        .ok()
                        // Another browser's sites, under this ID, are not read.
                        .filter(|d| d.browser.id == id)
                        .map(|d| (d.sites_revision, d.sites));
                    (id, sites)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let sites = read.await;
            let _ = this.update(cx, |pane, cx| {
                pane.reading_sites = false;
                // A change settled since may have shown newer sites, and
                // sites forgotten since may belong to a browser made again
                // under its ID; the next poll reads them again.
                let changed = pane.writes == writes
                    && pane.browsers_changed == forgotten
                    && pane
                        .model
                        .as_mut()
                        .is_some_and(|model| model.read_sites(sites));
                if changed && pane.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Next monotonic request start sequence for per-agent freshness ordering.
    pub(super) fn next_fetch_seq(&mut self) -> u64 {
        self.fetch_seq += 1;
        self.fetch_seq
    }

    /// Read the agent `name`'s own record, which carries what the list
    /// leaves out, and apply it unless the one shown is newer. A failed read
    /// keeps what is shown; the next change or read tries again.
    pub(super) fn read_record(&mut self, name: String, cx: &mut Context<Self>) {
        if !self.records_reading.insert(name.clone()) {
            return;
        }
        if self.visible.get() && self.settings_missing(&name) {
            cx.notify();
        }
        let connection = self.connection.clone();
        let asked = name.clone();
        let writes = self.writes;
        let started_seq = self.next_fetch_seq();
        let registration = |pane: &Self, name: &str| {
            pane.model
                .as_ref()
                .and_then(|model| model.agent(name))
                .map(|agent| agent.registration_id.clone())
        };
        let registered = registration(self, &name);
        let read = cx
            .background_executor()
            .spawn(async move { connection.agent_access(&asked) });
        cx.spawn(async move |this, cx| {
            let record = read.await;
            let _ = this.update(cx, |pane, cx| {
                pane.records_reading.remove(&name);
                let again = pane.records_again.remove(&name);
                // Read before a change settled, or for a registration the name
                // no longer has: read again, while the name is listed.
                let current = registration(pane, &name);
                if pane.writes != writes || current != registered {
                    if current.is_some() {
                        pane.read_record(name, cx);
                    }
                    return;
                }
                // Recheck same-name detail context registration before merging.
                // Never recursively re-read detail against a still-old overview:
                // invalidate the obsolete record and refresh overview once.
                // Another agent's record says nothing of this one's.
                if let Ok(ref rec) = record
                    && rec.name == name
                    && let Some(Some(expected_reg)) = current.as_ref()
                    && rec.restart_context.as_deref().is_some_and(|ctx| {
                        !ctx.registration_id.is_empty() && ctx.registration_id != *expected_reg
                    })
                {
                    if let Some(model) = pane.model.as_mut() {
                        model.mark_registration_mismatched(
                            &name,
                            expected_reg.clone(),
                            started_seq,
                        );
                    }
                    if pane
                        .restart
                        .confirming
                        .as_ref()
                        .is_some_and(|c| c.bound.agent == name)
                    {
                        pane.restart.clear_draft();
                    }
                    pane.sync_restart_selected();
                    let already_triggered = pane
                        .reg_mismatch_reread
                        .as_ref()
                        .is_some_and(|(n, r)| n == &name && r == expected_reg);
                    if !already_triggered {
                        pane.reg_mismatch_reread = Some((name, expected_reg.clone()));
                        pane.read(cx);
                    }
                    if pane.visible.get() {
                        cx.notify();
                    }
                    return;
                }
                let again = again && current.is_some();
                let answered = record.is_ok();
                // A reply that can't be read leaves the agent shown and no
                // longer written.
                let applied = match (record, pane.model.as_mut()) {
                    (Ok(record), Some(model)) => {
                        if pane.record_retry.as_ref().is_some_and(|(n, _)| n == &name) {
                            pane.record_retry = None;
                        }
                        let matched = record.name == name;
                        let applied = model.apply_for_seq(&name, Some(record), started_seq);
                        if matched && applied {
                            let reg = current.as_ref().and_then(|r| r.as_deref());
                            pane.restart.finish_refresh(&name, reg, started_seq);
                            let cleared =
                                model.agent(&name).is_some_and(|agent| {
                                    !model.has_pending_revocation(agent)
                                        && agent.access.restart_context.as_deref().is_some_and(
                                            |ctx| ctx.revocation_pending == Some(false),
                                        )
                                        && !model::grants(agent)
                                            .iter()
                                            .any(|g| g.status == GrantStatus::RevocationPending)
                                });
                            if cleared
                                && pane.revocation_notice_agent.as_deref() == Some(name.as_str())
                            {
                                pane.notice = None;
                                pane.revocation_notice_agent = None;
                            }
                        }
                        applied
                    }
                    (Err(Error::Invalid), Some(model)) => {
                        if pane.record_retry.as_ref().is_some_and(|(n, _)| n == &name) {
                            pane.record_retry = None;
                        }
                        model.apply_for_seq(&name, None, started_seq)
                    }
                    (Err(_), model) => {
                        // What runs may have changed since the last record.
                        if let Some(model) = model {
                            model.forget_launch_settings(&name);
                            model.doubt_swarms(&name);
                        }
                        if pane.selected.as_deref() == Some(name.as_str()) {
                            pane.record_retry = current.map(|reg| (name.clone(), reg));
                        }
                        false
                    }
                    _ => false,
                };
                // A list read that began later landed first, without what only
                // this record carries, such as its launch: read it again now,
                // as nothing else may ask for it.
                if answered
                    && !applied
                    && pane.selected.as_deref() == Some(name.as_str())
                    && pane
                        .model
                        .as_ref()
                        .is_some_and(|model| model.applied_after(&name, started_seq))
                {
                    pane.read_record(name.clone(), cx);
                }
                if applied {
                    pane.sync_revoking();
                    if let Some(model) = &pane.model
                        && let Some(agent) = model.agent(&name)
                    {
                        let pending_rev = model.has_pending_revocation(agent);
                        pane.restart.sync_with_agent(agent, pending_rev);
                    }
                }
                if again {
                    pane.read_record(name.clone(), cx);
                }
                if pane.visible.get() && (applied || pane.settings_missing(&name)) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Read the agent `name`'s own record for a change just seen, or as it is
    /// chosen: again after a read under way, which may have begun before the
    /// change, or before one that came while another agent was chosen.
    fn read_record_again(&mut self, name: String, cx: &mut Context<Self>) {
        if self.records_reading.contains(&name) {
            self.records_again.insert(name);
        } else {
            self.read_record(name, cx);
        }
    }

    /// The first two depend on the machine, and what running swarms have on
    /// their members: all can change without a new revision.
    fn has_launch_settings(&self) -> bool {
        self.connection.runtime_extras_listed()
            || self.connection.development_access_listed()
            || self.connection.swarm_access_running_listed()
    }

    fn settings_missing(&self, name: &str) -> bool {
        self.model
            .as_ref()
            .and_then(|model| model.agent(name))
            .is_some_and(|agent| {
                (self.connection.runtime_extras_listed() && agent.access.extras.is_empty())
                    || (self.connection.development_access_listed()
                        && agent.access.development_access.is_none())
                    || (self.swarm_access_shown(agent) && agent.access.swarm_access.is_none())
                    || (self.follows_swarms(agent)
                        && agent.access.swarm_states.known != Known::Read)
            })
    }

    /// Read the chosen agent's own record once when a change left it without
    /// a setting Core advertises, as nothing else may ask for it.
    fn read_missing_settings(&mut self, cx: &mut Context<Self>) {
        if let Some(name) = self.selected.clone()
            && self.settings_missing(&name)
        {
            self.read_record(name, cx);
        }
    }

    fn launch_signs(&self) -> Option<LaunchSigns> {
        let agent = self.model.as_ref()?.agent(self.selected.as_deref()?)?;
        Some(LaunchSigns {
            agent: agent.name.clone(),
            live_mode: agent.access.live_mode,
            settings: self.has_launch_settings().then(|| {
                (
                    agent.access.mode_pending_until_restart,
                    agent.machine.as_ref().map(|machine| machine.id.clone()),
                )
            }),
        })
    }

    /// Whether the chosen agent's machine went offline or came back since it
    /// was last known, which changes what its record can say of a running
    /// session. A machine list that was not read, or that does not say, keeps
    /// what was known.
    fn machine_moved(&mut self) -> bool {
        if !self.has_launch_settings() {
            return false;
        }
        let Some((agent, machine)) = self
            .selected
            .as_deref()
            .and_then(|name| self.model.as_ref()?.agent(name))
            .and_then(|agent| Some((agent.name.clone(), agent.machine.as_ref()?.id.clone())))
        else {
            return false;
        };
        let (machines, read) = self.agents.machines();
        let Some(state) = machines
            .iter()
            .find(|listed| read && listed.id == machine)
            .map(|listed| listed.state)
            .filter(|state| *state != MachineState::Unknown)
        else {
            return false;
        };
        let moved = self
            .machine_seen
            .as_ref()
            .is_some_and(|(a, m, seen)| *a == agent && *m == machine && *seen != state);
        self.machine_seen = Some((agent, machine, state));
        moved
    }

    /// Read the chosen agent's own record when the one shown came from the
    /// list alone, without the sentences that say what each capability lets
    /// it do.
    fn read_unread_record(&mut self, cx: &mut Context<Self>) {
        let unread = self
            .selected
            .as_deref()
            .and_then(|name| self.model.as_ref()?.agent(name))
            .filter(|agent| agent.access.consequences.is_empty())
            .map(|agent| agent.name.clone());
        if let Some(name) = unread {
            self.read_record(name, cx);
        }
    }

    /// The selected agent's name, registration and known grant IDs, to spot
    /// an overview that drops a known status to `Unknown`.
    fn selected_known_grants(&self) -> Option<(String, Option<String>, HashSet<String>)> {
        let name = self.selected.as_deref()?;
        let agent = self.model.as_ref()?.agent(name)?;
        let known = model::grants(agent)
            .iter()
            .filter(|entry| !entry.id.is_empty() && entry.status != GrantStatus::Unknown)
            .map(|entry| entry.id.clone())
            .collect();
        Some((agent.name.clone(), agent.registration_id.clone(), known))
    }

    /// Re-read the selected agent once when an overview drops a known grant
    /// status to `Unknown` (or arrives with `Unknown` on first selection), and
    /// retry at the next overview if its prior detail read failed.
    fn reread_unknown_selected(
        &mut self,
        before: Option<(String, Option<String>, HashSet<String>)>,
        cx: &mut Context<Self>,
    ) {
        let selected = self
            .selected
            .as_deref()
            .and_then(|name| self.model.as_ref()?.agent(name));
        let retry_matches = selected.is_some_and(|agent| {
            self.record_retry
                .as_ref()
                .is_some_and(|(name, reg)| agent.name == *name && agent.registration_id == *reg)
        });
        if !retry_matches {
            self.record_retry = None;
        }
        let reread = selected
            .filter(|agent| {
                retry_matches
                    || match &before {
                        None => model::grants(agent)
                            .iter()
                            .any(|entry| entry.status == GrantStatus::Unknown),
                        Some((name, registration, known)) => {
                            agent.name == *name
                                && agent.registration_id == *registration
                                && model::grants(agent).iter().any(|entry| {
                                    entry.status == GrantStatus::Unknown
                                        && known.contains(&entry.id)
                                })
                        }
                    }
            })
            .map(|agent| agent.name.clone());
        if let Some(name) = reread {
            self.read_record(name, cx);
        }
    }

    /// Re-read the selected agent's access record when it has a pending
    /// revocation, pending restart changes, an unknown launch state, an
    /// invalid restart context, or the overview poll changed what it says of
    /// its launch or its machine (so revocation clearing or launch transitions
    /// at the same revision are picked up even when `GET /api/agents` omits
    /// `restart_context`).
    fn reread_restart_selected(&mut self, before: Option<LaunchSigns>, cx: &mut Context<Self>) {
        let machine_moved = self.machine_moved();
        let changed = machine_moved
            || before
                .zip(self.launch_signs())
                .is_some_and(|(before, now)| before.agent == now.agent && before != now);
        let Some(model) = &self.model else {
            return;
        };
        let mut to_read: Vec<String> = self
            .restart
            .operations
            .keys()
            .filter(|name| {
                model
                    .agent(name)
                    .is_some_and(|agent| self.restart.is_refreshing(agent))
            })
            .cloned()
            .collect();
        let mut again = None;
        if let Some(agent) = self.selected.as_deref().and_then(|name| model.agent(name)) {
            let mismatch_held = self.reg_mismatch_reread.as_ref().is_some_and(|(n, reg)| {
                n == &agent.name && agent.registration_id.as_deref() == Some(reg.as_str())
            });
            let pending_rev = model.has_pending_revocation(agent);
            let refresh_ssh = self.ssh_section_open()
                && (agent.access.ssh_last_refusal.is_some()
                    || model::grants(agent)
                        .iter()
                        .any(|g| matches!(g.grant, Grant::SshDestination(_))));
            if !mismatch_held
                && (refresh_ssh
                    || self.restart.is_refreshing(agent)
                    || self.swarms_unsettled(agent)
                    || restart::needs_detail_refresh(agent, pending_rev))
                && !to_read.contains(&agent.name)
            {
                to_read.push(agent.name.clone());
            }
            if !mismatch_held && changed {
                again = Some(agent.name.clone());
            }
        }
        if let Some(name) = again {
            self.read_record_again(name, cx);
        }
        for name in to_read {
            self.read_record(name, cx);
        }
    }

    /// Drop the question a revoke asked once it would no longer stop the
    /// chosen agent, so it neither holds Escape unseen nor comes back later.
    fn sync_revoking(&mut self) {
        let asked = self.revoking.take();
        self.revoking = asked.filter(|id| {
            self.selected
                .as_deref()
                .is_some_and(|agent| self.revoke_stops(agent, id))
        });
    }

    /// Reconcile an open revoke question, and any open restart confirmation
    /// or status, with the selected agent's latest record.
    fn sync_restart_selected(&mut self) {
        self.sync_revoking();
        let Some(model) = &self.model else {
            return;
        };
        if let Some(agent) = self.selected.as_deref().and_then(|name| model.agent(name)) {
            let pending_rev = model.has_pending_revocation(agent);
            self.restart.sync_with_agent(agent, pending_rev);
        }
    }

    /// Drop every form and panel open for the agent `name`, which is now
    /// another registration than the one they were opened for.
    fn forget_forms(&mut self, name: &str) {
        let other = |agent: &String| agent != name;
        self.switching = self.switching.take().filter(|s| other(&s.agent));
        self.placing = self.placing.take().filter(|p| other(&p.agent));
        self.swarm_error = self.swarm_error.take().filter(|(of, _)| other(of));
        self.restart.clear_for(name);
        if self
            .reg_mismatch_reread
            .as_ref()
            .is_some_and(|(n, _)| n == name)
        {
            self.reg_mismatch_reread = None;
        }
        self.add_drafts.retain(|(agent, _), _| other(agent));
        // Done names agents, so another registered under the name is
        // chosen again, not given the site.
        for done in self.browsing.done.values_mut() {
            done.agents.retain(other);
        }
        // An add still in flight for it keeps no draft when it ends.
        self.add_pending = self.add_pending.take().filter(|p| other(&p.agent));
        if let Some(bulk) = &mut self.bulk {
            bulk.agents.retain(other);
        }
        if self.selected.as_deref() == Some(name) {
            self.revoking = None;
            self.adding = None;
            self.active_add_gen = 0;
            self.add_error = None;
        }
    }

    /// After a read: keep the chosen agent while it still exists, so a read
    /// never takes the detail away mid-edit; otherwise choose as a filter
    /// does.
    fn keep_selection(&mut self, cx: &mut Context<Self>) {
        self.keep_chosen(true, cx);
    }

    /// Keep the chosen agent while the list keeps it; otherwise choose the
    /// first agent the list draws, or none.
    fn keep_listed(&mut self, cx: &mut Context<Self>) {
        self.keep_chosen(false, cx);
    }

    fn keep_chosen(&mut self, existing: bool, cx: &mut Context<Self>) {
        let Some(model) = &self.model else { return };
        if existing
            && self
                .selected
                .as_deref()
                .is_some_and(|name| model.agent(name).is_some())
        {
            return;
        }
        let listing = self.listing(model, cx);
        let kept = self
            .selected
            .as_deref()
            .is_some_and(|name| listing.rows().any(|agent| agent.name == name));
        if kept {
            return;
        }
        let first = listing.rows().next().map(|agent| agent.name.clone());
        self.newest_due = true;
        self.selected = first;
        // An agent the person didn't choose leaves a narrow pane on the list.
        self.narrow_detail = false;
        self.restart.clear_draft();
        self.revoking = None;
        self.menu = None;
        self.adding = None;
        self.active_add_gen = 0;
        self.add_error = None;
        if self.shown == Shown::Agents {
            self.restore_add_draft_for_agent(cx);
        }
        self.fold = self.draft_fold();
        if self.has_launch_settings()
            && let Some(name) = self.selected.clone()
        {
            self.forget_launch_settings(&name);
            self.read_record_again(name, cx);
        }
    }

    /// Drop the agent's machine-dependent settings until its own
    /// record is read.
    fn forget_launch_settings(&mut self, name: &str) {
        if let Some(model) = self.model.as_mut() {
            model.forget_launch_settings(name);
        }
    }

    /// The row of the chosen agent's kept form, when an add draft is open.
    fn draft_fold(&self) -> Option<agents::Fold> {
        self.adding.map(agents::Fold::of)
    }

    /// A refused form's message: shown in the form when it is `drawn` and
    /// its `row` can open without closing another, else as a notice too.
    fn refused_in(&mut self, row: agents::Fold, drawn: bool, message: String) {
        if drawn && self.fold.is_none_or(|open| open == row) {
            self.fold = Some(row);
            self.notice = None;
        } else {
            self.notice = Some(Notice {
                text: message,
                refused: true,
            });
        }
    }

    /// Send `change` to Core from the control `key`, unless another
    /// change is under way, then show what Core returned and read again.
    fn send(&mut self, key: String, change: Change, cx: &mut Context<Self>) {
        if self.sending.is_some() {
            return;
        }
        self.sending = Some(key);
        // A Watch being read would close Access over the change, and its
        // answer may be of what the change ends.
        self.browsing.watch_asked += 1;
        self.notice = None;
        self.swarm_error = None;
        if let Change::SwarmAccess(name, _) = &change {
            self.forget_swarm_refusals(name);
        }
        self.menu = None;
        self.revoking = None;
        // The agent a form or panel's change is for: its reply settles only
        // that agent's form, should another be open by then.
        let target = match &change {
            Change::Mode(name, _) | Change::Place(name, ..) => Some(name.clone()),
            _ => None,
        };
        // The agents the change acts on, whose records the reply carries:
        // each ends with a readable record of its own, a refusal, or shown
        // read-only.
        let record_for: Vec<String> = match &change {
            Change::Grant(name, _)
            | Change::Revoke(name, _)
            | Change::Capability(name, ..)
            | Change::RuntimeExtra(name, ..)
            | Change::DevelopmentAccess(name, _)
            | Change::SwarmAccess(name, _)
            | Change::Mode(name, _)
            | Change::SkipPrompts(name, _)
            | Change::Scope(name, _)
            | Change::ScopeAgent(name, ..) => vec![name.clone()],
            Change::Bulk(edit) => edit.agents.clone(),
            _ => Vec::new(),
        };
        // The registration each is now: a reply for one forgotten and
        // registered again under its name since is for another agent.
        let registered = |pane: &Self, name: &str| {
            pane.model
                .as_ref()
                .and_then(|model| model.agent(name))
                .map(|agent| agent.registration_id.clone())
        };
        // Those, and an agent placed or given a GitHub identity: each reply
        // counts only for the registration it was sent to.
        let bound: Vec<String> = match &change {
            Change::Place(name, ..) | Change::GitHub(name, _) => vec![name.clone()],
            _ => record_for.clone(),
        };
        let sent_to: Vec<_> = bound.iter().map(|name| registered(self, name)).collect();
        // The Swarm access that the change would give an agent.
        let swarms_sent = match &change {
            Change::SwarmAccess(_, to) => Some(to.clone()),
            _ => None,
        };
        // The browser whose policies the change sets.
        let policies_for = match &change {
            Change::Browser(BrowserChange::Policies(id, ..)) => Some(id.clone()),
            _ => None,
        };
        let ssh_revoke = matches!(&change, Change::Revoke(name, id)
            if self.model.as_ref().and_then(|model| model.agent(name)).is_some_and(|agent|
                model::grants(agent).iter().any(|entry| entry.id == *id && matches!(entry.grant, Grant::SshDestination(_)))));
        let revoked_agent = match &change {
            Change::Revoke(name, _) => Some(name.clone()),
            _ => None,
        };
        let started_seq = self.next_fetch_seq();
        let connection = self.connection.clone();
        let sent = cx.background_executor().spawn(async move {
            match change {
                Change::Grant(name, grant) => connection
                    .grant(&name, &grant)
                    .map(|access| Applied::Access(Box::new(access), None)),
                Change::Revoke(name, id) => connection.revoke(&name, &id).map(|revoked| {
                    let note =
                        if ssh_revoke && revoked.revocation.status == RevocationStatus::Pending {
                            Some(ssh::pending_message(&name))
                        } else {
                            unconfirmed(&revoked.revocation)
                        };
                    Applied::Access(Box::new(revoked.access), note)
                }),
                Change::Capability(name, capability, enabled) => connection
                    .set_capability(&name, capability, enabled)
                    .map(|access| Applied::Access(Box::new(access), None)),
                Change::RuntimeExtra(name, extra, enabled) => connection
                    .set_runtime_extra(&name, extra, enabled)
                    .map(|access| Applied::Access(Box::new(access), None)),
                Change::DevelopmentAccess(name, enabled) => connection
                    .set_development_access(&name, enabled)
                    .map(|access| Applied::Access(Box::new(access), None)),
                Change::SwarmAccess(name, to) => connection
                    .set_swarm_access(&name, &to)
                    .map(|access| Applied::Access(Box::new(access), None)),
                Change::Mode(name, mode) => connection.set_mode(&name, mode).map(|changed| {
                    Applied::Access(Box::new(changed.access), changed.session_reset_notice)
                }),
                Change::SkipPrompts(name, enabled) => connection
                    .set_skip_prompts(&name, enabled)
                    .map(|changed| Applied::Access(Box::new(changed.access), changed.warning)),
                Change::Scope(name, kind) => connection
                    .set_scope_kind(&name, kind)
                    .map(|access| Applied::Access(Box::new(access), None)),
                Change::ScopeAgent(name, agent, true) => connection
                    .add_scope_agent(&name, &agent)
                    .map(|access| Applied::Access(Box::new(access), None)),
                Change::ScopeAgent(name, agent, false) => connection
                    .remove_scope_agent(&name, &agent)
                    .map(|access| Applied::Access(Box::new(access), None)),
                Change::Bulk(edit) => connection.bulk_edit(&edit).map(Applied::Bulk),
                Change::Place(name, role, superior) => connection
                    .place(&name, role, superior.as_deref())
                    .map(Applied::Placed),
                Change::GitHub(name, mode) => connection
                    .set_agent_github(&name, mode)
                    .map(|github| Applied::GitHub(name, github)),
                Change::Browser(change) => match change {
                    BrowserChange::Create(create) => connection
                        .create_browser(&create)
                        .map(|detail| Applied::Browser(Box::new(detail))),
                    BrowserChange::Show(id) => connection
                        .show_browser(&id)
                        .map(|detail| Applied::Browser(Box::new(detail))),
                    BrowserChange::Save(id, save) => connection
                        .save_browser(&id, &save)
                        .map(|detail| Applied::Browser(Box::new(detail))),
                    BrowserChange::Check(id) => connection
                        .check_browser(&id)
                        .map(|detail| Applied::Browser(Box::new(detail))),
                    BrowserChange::Policies(id, policies, revision) => connection
                        .set_browser_policies(&id, &policies, revision)
                        .map(|detail| Applied::Browser(Box::new(detail))),
                    BrowserChange::TakeBack(id, since) => connection
                        .take_back_browser(&id, &since)
                        .map(|confirmed| Applied::Released(id, false, confirmed)),
                    BrowserChange::Delete(id) => connection
                        .delete_browser(&id)
                        .map(|()| Applied::Released(id, true, true)),
                    BrowserChange::SignIn(to) => connection
                        .sign_in_browser(&to)
                        .map(|detail| Applied::Browser(Box::new(detail))),
                    BrowserChange::Complete(id, complete) => connection
                        .complete_sign_in(&id, &complete)
                        .map(|detail| Applied::Browser(Box::new(detail))),
                    BrowserChange::CancelSignIn(id) => {
                        connection.cancel_sign_in(&id).map(|()| Applied::Settled)
                    }
                    BrowserChange::Site(id, site, revision) => connection
                        .set_browser_site(&id, &site, revision)
                        .map(|detail| Applied::Browser(Box::new(detail))),
                    BrowserChange::Decline(id) => connection
                        .decline_browser_request(&id)
                        .map(|()| Applied::Settled),
                },
                Change::DismissCleanup(id) => connection
                    .dismiss_cleanup_notice(&id)
                    .map(|()| Applied::Settled),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = sent.await;
            let _ = this.update(cx, |pane, cx| {
                let key = pane.sending.take().unwrap_or_default();
                if let Some(id) = key.strip_prefix("access-cleanup-") {
                    pane.cleanup_due = true;
                    if result.is_ok() {
                        pane.cleanup.retain(|notice| notice.id != id);
                    }
                }
                let pending_draft = matches!(
                    key.as_str(),
                    "access-browser-create"
                        | "access-browser-save"
                        | "access-browser-cancel"
                        | "access-browser-window"
                )
                .then(|| pane.browsing.pending_browser_draft.take())
                .flatten()
                .or_else(|| {
                    (key == "access-browser-add-site")
                        .then(|| pane.browsing.pending_site_draft.take())
                        .flatten()
                });
                // A browser cancelled that is gone already is as good as
                // deleted.
                let result = match result {
                    Err(Failure::Refused(refused))
                        if key == "access-browser-cancel" && refused.code == "not_found" =>
                    {
                        let gone = pane
                            .browsing
                            .new
                            .as_ref()
                            .filter(|new| Some(new.draft_id) == pending_draft)
                            .and_then(|new| new.id.clone());
                        Ok(Applied::Released(gone.unwrap_or_default(), true, true))
                    }
                    other => other,
                };
                // Every change settled, made or not, outdates reads started
                // before it.
                pane.writes += 1;
                let one = record_for.first().cloned();
                // A reply's records count only for agents it was sent to that
                // are still the registration they were: another registered
                // under a name since is read again instead.
                let moved: Vec<String> = bound
                    .iter()
                    .zip(&sent_to)
                    // One no longer listed was removed, not registered again.
                    .filter(|(name, sent)| {
                        registered(pane, name).is_some_and(|now| Some(&now) != sent.as_ref())
                    })
                    .map(|(name, _)| name.clone())
                    .collect();
                let result = match result {
                    Ok(Applied::Access(reply, _)) if moved.contains(&reply.name) => {
                        Err(Failure::Refused(registered_again(&reply.name)))
                    }
                    Err(Failure::Stale(current)) if moved.contains(&current.name) => {
                        Err(Failure::Refused(registered_again(&current.name)))
                    }
                    Ok(Applied::Placed(_) | Applied::GitHub(..)) if !moved.is_empty() => {
                        Err(Failure::Refused(registered_again(&moved[0])))
                    }
                    // Only one row for each agent asked about counts; one
                    // with none is shown read-only below until read again.
                    Ok(Applied::Bulk(results)) => {
                        let rows =
                            |agent: &str| results.iter().filter(|r| r.agent == agent).count();
                        let kept = results
                            .iter()
                            .filter(|result| {
                                record_for.contains(&result.agent)
                                    && !moved.contains(&result.agent)
                                    && rows(&result.agent) == 1
                            })
                            .cloned()
                            .collect();
                        Ok(Applied::Bulk(kept))
                    }
                    other => other,
                };
                for name in &moved {
                    pane.read_record(name.clone(), cx);
                }
                // A record changed underneath is shown as it is now, with
                // what changed, or read-only when it can't be read as the
                // agent's own; the draft that met it is kept.
                let result = match (result, pane.model.as_mut()) {
                    (Err(Failure::Stale(current)), Some(model)) => {
                        let name = one.unwrap_or_else(|| current.name.clone());
                        let own = current.complete() && current.name == name;
                        let parts = model
                            .agent(&name)
                            .filter(|_| own)
                            .map(|shown| model::changed_parts(&shown.access, &current))
                            .unwrap_or_default();
                        model.apply_for_seq(&name, Some(*current), started_seq);
                        Err(Failure::Refused(stale(&name, own.then_some(&parts[..]))))
                    }
                    // A reply for one agent that can't be read, or names
                    // another, leaves that agent shown and no longer written.
                    (Ok(Applied::Access(reply, _)), Some(model))
                        if one.as_ref().is_some_and(|name| *name != reply.name) =>
                    {
                        model.apply_for_seq(one.as_deref().unwrap_or_default(), None, started_seq);
                        Err(Failure::Connection(Error::Invalid))
                    }
                    // So does no answer at all: Core may have made the change.
                    (
                        Err(Failure::Connection(error @ (Error::Invalid | Error::Unavailable))),
                        Some(model),
                    ) => {
                        for name in &record_for {
                            model.apply_for_seq(name, None, started_seq);
                        }
                        Err(Failure::Connection(error))
                    }
                    // A change Core may have made is not known to have
                    // failed: its agents are shown read-only until a read.
                    (Err(Failure::Refused(refused)), Some(model))
                        if model::outcome_unknown(&refused) =>
                    {
                        for name in &record_for {
                            model.apply_for_seq(name, None, started_seq);
                        }
                        Err(Failure::Refused(refused))
                    }
                    // An agent the bulk edit was sent to without a row of
                    // its own is shown read-only, and its result says why.
                    (Ok(Applied::Bulk(mut results)), Some(model)) => {
                        for name in &record_for {
                            if !results.iter().any(|result| result.agent == *name) {
                                model.apply_for_seq(name, None, started_seq);
                                let error = if moved.contains(name) {
                                    registered_again(name)
                                } else {
                                    unanswered(name)
                                };
                                results.push(BulkResult {
                                    agent: name.clone(),
                                    ok: false,
                                    access: None,
                                    revocation: None,
                                    error: Some(error),
                                });
                            }
                        }
                        Ok(Applied::Bulk(results))
                    }
                    (result, _) => result,
                };
                let sent_for = |agent: &str| target.as_deref() == Some(agent);
                let switching = pane.switching.as_ref().is_some_and(|s| sent_for(&s.agent));
                let placing = pane.placing.as_ref().is_some_and(|p| sent_for(&p.agent));
                match (key.as_str(), &result) {
                    ("access-mode", Ok(_)) if switching => pane.switching = None,
                    ("access-role", Ok(_)) if placing => pane.placing = None,
                    _ => {}
                }
                // Each agent's result shows in the form, which keeps what
                // was typed either way.
                // With the form closed, the reply is settled as any other.
                if key == "access-bulk" && pane.bulk.is_some() {
                    match (result, pane.bulk.as_mut()) {
                        (Ok(Applied::Bulk(results)), Some(bulk)) => {
                            if let Some(model) = pane.model.as_mut() {
                                model.apply_bulk_seq(&results, started_seq);
                            }
                            bulk.results = results;
                            pane.sync_restart_selected();
                            if let Some(name) = pane.selected.clone()
                                && record_for.contains(&name)
                                && pane
                                    .model
                                    .as_ref()
                                    .and_then(|m| m.agent(&name))
                                    .is_some_and(|agent| {
                                        let pending_rev = pane
                                            .model
                                            .as_ref()
                                            .is_some_and(|m| m.has_pending_revocation(agent));
                                        agent.access.restart_context.is_none()
                                            || restart::needs_detail_refresh(agent, pending_rev)
                                    })
                            {
                                pane.read_record(name, cx);
                            }
                        }
                        (Err(failure), Some(bulk)) => {
                            bulk.error = Some(refusal(failure));
                            // Its agents may be read-only until read again.
                            pane.read(cx);
                        }
                        _ => {}
                    }
                    pane.read_missing_settings(cx);
                    cx.notify();
                    return;
                }
                if key == "access-add" {
                    let pending = pane.add_pending.take();
                    match result {
                        Ok(Applied::Access(reply, note)) => {
                            if let Some(AddPending {
                                agent,
                                adding: sent_adding,
                                sent_value,
                                submit_gen,
                                ..
                            }) = pending
                            {
                                let slot = sent_adding.slot();
                                let cancelled = pane
                                    .add_cancelled_gen
                                    .get(&(agent.clone(), slot))
                                    .is_some_and(|&cancel_gen| cancel_gen > submit_gen);
                                if !cancelled {
                                    let active_matches = pane.selected.as_deref()
                                        == Some(agent.as_str())
                                        && pane.adding == Some(sent_adding)
                                        && pane.active_add_gen == submit_gen
                                        && pane.add_field.read(cx).value().trim() == sent_value;
                                    if active_matches {
                                        pane.adding = None;
                                        pane.active_add_gen = 0;
                                        pane.add_field.update(cx, |field, cx| field.clear(cx));
                                        pane.add_error = None;
                                        pane.add_drafts.remove(&(agent, slot));
                                    } else if pane
                                        .add_drafts
                                        .get(&(agent.clone(), slot))
                                        .is_some_and(|draft| {
                                            draft.generation == submit_gen
                                                && draft.adding == sent_adding
                                                && draft.text.trim() == sent_value
                                        })
                                    {
                                        pane.add_drafts.remove(&(agent, slot));
                                    }
                                }
                            }
                            pane.notice = pane.model.as_mut().and_then(|model| {
                                settle(model, Ok(Applied::Access(reply, note)), started_seq)
                            });
                            pane.sync_restart_selected();
                            if let Some(name) = pane.selected.clone()
                                && pane
                                    .model
                                    .as_ref()
                                    .and_then(|model| model.agent(&name))
                                    .is_some_and(|agent| agent.access.restart_context.is_none())
                            {
                                pane.read_record(name, cx);
                            }
                        }
                        Err(failure) => {
                            let message = match (&failure, &pending, &swarms_sent) {
                                (Failure::Refused(refused), Some(pending), Some(sent)) => {
                                    let typed = (pending.adding.slot() == Slot::SwarmFolder)
                                        .then_some(pending.sent_value.as_str());
                                    swarms::refusal(refused, sent, typed)
                                }
                                (_, Some(pending), None) => {
                                    add_refusal(pending.adding.slot(), failure)
                                }
                                _ => refusal(failure),
                            };
                            if let Some(AddPending {
                                agent,
                                adding: sent_adding,
                                sent_value,
                                raw_value,
                                submit_gen,
                            }) = pending
                            {
                                let slot = sent_adding.slot();
                                let cancelled = pane
                                    .add_cancelled_gen
                                    .get(&(agent.clone(), slot))
                                    .is_some_and(|&cancel_gen| cancel_gen > submit_gen);
                                // Its form is drawn only for an agent still
                                // written, which the failure may have changed.
                                let offered = pane
                                    .model
                                    .as_ref()
                                    .and_then(|model| model.agent(&agent))
                                    .is_some_and(|agent| agents::offers_add(agent, slot));
                                let active_same_slot = pane.shown == Shown::Agents
                                    && pane.bulk.is_none()
                                    && offered
                                    && pane.selected.as_deref() == Some(agent.as_str())
                                    && pane.adding.is_some_and(|open| open.slot() == slot);
                                if cancelled {
                                    pane.notice = Some(Notice {
                                        text: message,
                                        refused: true,
                                    });
                                } else if active_same_slot {
                                    let current_text = pane.add_field.read(cx).value().to_owned();
                                    if pane.adding == Some(sent_adding)
                                        && pane.active_add_gen == submit_gen
                                        && current_text.trim() == sent_value
                                    {
                                        pane.add_error = Some(message.clone());
                                        pane.add_drafts.insert(
                                            (agent, slot),
                                            AddDraft {
                                                adding: sent_adding,
                                                text: current_text,
                                                error: Some(message.clone()),
                                                generation: submit_gen,
                                            },
                                        );
                                        pane.refused_in(
                                            agents::Fold::of(sent_adding),
                                            true,
                                            message,
                                        );
                                    } else {
                                        pane.notice = Some(Notice {
                                            text: message,
                                            refused: true,
                                        });
                                    }
                                } else {
                                    let preserved =
                                        match pane.add_drafts.get(&(agent.clone(), slot)) {
                                            None => Some(raw_value),
                                            Some(draft)
                                                if draft.generation == submit_gen
                                                    && draft.adding == sent_adding
                                                    && draft.text.trim() == sent_value =>
                                            {
                                                Some(draft.text.clone())
                                            }
                                            Some(_) => None,
                                        };
                                    if let Some(kept_raw) = preserved {
                                        pane.add_drafts.insert(
                                            (agent, slot),
                                            AddDraft {
                                                adding: sent_adding,
                                                text: kept_raw,
                                                error: Some(message.clone()),
                                                generation: submit_gen,
                                            },
                                        );
                                    }
                                    pane.notice = Some(Notice {
                                        text: message,
                                        refused: true,
                                    });
                                }
                            } else {
                                pane.notice = Some(Notice {
                                    text: message,
                                    refused: true,
                                });
                            }
                        }
                        other => {
                            pane.notice = pane
                                .model
                                .as_mut()
                                .and_then(|model| settle(model, other, started_seq));
                        }
                    }
                    pane.read_missing_settings(cx);
                    pane.read(cx);
                    if pane.visible.get() {
                        cx.notify();
                    }
                    return;
                }
                if let Some(list) = browsers::AddTo::ALL
                    .into_iter()
                    .find(|list| key.starts_with(list.prefix()))
                {
                    settle_browser_add(pane, list, result, started_seq);
                    pane.read_missing_settings(cx);
                    pane.read(cx);
                    if pane.visible.get() {
                        cx.notify();
                    }
                    return;
                }
                let mut stale_policies = None;
                // Done and Cancel settle the card of their own sign-in only.
                let done_id = matches!(
                    key.as_str(),
                    "access-browser-done" | "access-browser-cancel-sign-in"
                )
                .then(|| pane.browsing.pending_done.take())
                .flatten();
                let done_request = done_id
                    .is_some()
                    .then(|| pane.browsing.pending_done_request.take())
                    .flatten();
                let deleted_id = (key == "access-browser-delete")
                    .then(|| pane.browsing.pending_browser_delete.take())
                    .flatten();
                // A take-back that was refused, or whose reply was lost, is
                // sent no longer: the list says whether its hold still
                // stands, and that hold can be watched again.
                if key == "access-browser-take-back" && !matches!(result, Ok(Applied::Released(..)))
                {
                    pane.browsing.pending_take_back = None;
                }
                // Done or Cancel ended its request, as Core confirmed, even
                // if the next read of the requests fails.
                if matches!(result, Ok(Applied::Browser(_) | Applied::Settled))
                    && let Some(request) = &done_request
                    && let Some(requests) = pane.model.as_mut().and_then(|m| m.requests.as_mut())
                {
                    requests.retain(|r| &r.id != request);
                }
                // A browser's reply is shown in the browsers view itself.
                let mut released = None;
                let unsettled = match result {
                    Ok(Applied::Browser(detail)) => {
                        if let Some(id) = &done_id {
                            pane.browsing.done.remove(id);
                        }
                        pane.browsed(&key, *detail, pending_draft, cx);
                        None
                    }
                    Ok(Applied::Released(id, deleted, confirmed)) => {
                        released = pane.released(&id, deleted, confirmed, pending_draft, cx);
                        None
                    }
                    Ok(Applied::Settled) => {
                        if let Some(id) = &done_id {
                            pane.browsing.done.remove(id);
                        }
                        // Ended as Core confirmed, even if the next read fails.
                        if key == "access-browser-cancel-sign-in"
                            && let Some(detail) = &mut pane.browsing.detail
                            && detail.sign_in.as_ref().map(|s| &s.id) == done_id.as_ref()
                        {
                            detail.sign_in = None;
                            // Its state after the sign-in is unknown until the
                            // next read; left as signing in, a saved browser
                            // would read as unsaved, whose Discard deletes it.
                            let id = detail.browser.id.clone();
                            detail.browser.state = served::State::Unknown;
                            if let Some(model) = pane.model.as_mut() {
                                for browser in &mut model.browsers.items {
                                    if browser.id == id && browser.state == served::State::SigningIn
                                    {
                                        browser.state = served::State::Unknown;
                                    }
                                }
                            }
                        }
                        if let Some(id) = key.strip_prefix("access-request-decline-")
                            && let Some(requests) =
                                pane.model.as_mut().and_then(|m| m.requests.as_mut())
                        {
                            requests.retain(|r| r.id != id);
                        }
                        None
                    }
                    // Done refused, such as a sign-in Core can't confirm
                    // yet: its card stays, saying why.
                    Err(failure)
                        if key == "access-browser-done"
                            && done_id
                                .as_ref()
                                .is_some_and(|id| pane.browsing.done.contains_key(id)) =>
                    {
                        if let Some(done) = done_id
                            .as_ref()
                            .and_then(|id| pane.browsing.done.get_mut(id))
                        {
                            done.error = Some(refusal(failure));
                        }
                        None
                    }
                    Err(failure)
                        if key == "access-browser-add-site"
                            && pane.browsing.adding_site.is_some()
                            && pending_draft == Some(pane.browsing.site_draft) =>
                    {
                        if let Some((_, error)) = &mut pane.browsing.adding_site {
                            *error = Some(refusal(failure));
                        }
                        None
                    }
                    // Changed elsewhere since: no site is changed again
                    // before the read that follows shows them as they are.
                    Err(Failure::StaleSites) => {
                        pane.browsing.detail_fresh = false;
                        Some(Err(Failure::StaleSites))
                    }
                    // Changed elsewhere since: shown as they are now, and
                    // the person decides again.
                    Err(Failure::StalePolicies(current)) => {
                        let id = policies_for.clone().unwrap_or_default();
                        let shown = pane.browsing.policies_now(&id, current.as_deref())
                            && pane.shown == Shown::Browsers
                            && pane.browsing.is_open(&id);
                        // By its name, with its ID when another shares it.
                        let items = pane.model.as_ref().map(|m| &m.browsers.items[..]);
                        let name = match items.and_then(|items| items.iter().find(|b| b.id == id)) {
                            Some(b)
                                if items.is_some_and(|items| {
                                    items.iter().any(|o| o.id != b.id && o.name == b.name)
                                }) =>
                            {
                                format!("{} ({id})", b.name)
                            }
                            Some(b) => b.name.clone(),
                            None => id,
                        };
                        stale_policies = Some(format!(
                            "The limits of {name} changed elsewhere, so the switch was not made.{}",
                            if shown {
                                " They are shown as they are now."
                            } else {
                                ""
                            }
                        ));
                        None
                    }
                    Err(failure) if key == "access-browser-delete" => {
                        let message = refusal(failure.clone());
                        if let Some(deleted_id) = deleted_id {
                            if let Some(slot) = pane.browsing.deleting.get_mut(&deleted_id) {
                                *slot = Some(message.clone());
                            }
                            let inline = pane.shown == Shown::Browsers
                                && pane.browsing.is_open(&deleted_id)
                                && pane.browsing.deleting.contains_key(&deleted_id);
                            (!inline).then_some(Err(failure))
                        } else {
                            Some(Err(failure))
                        }
                    }
                    Err(failure)
                        if matches!(
                            key.as_str(),
                            "access-browser-create"
                                | "access-browser-save"
                                | "access-browser-cancel"
                                | "access-browser-window"
                        ) && pending_draft.is_some()
                            && pane.browsing.new.as_ref().map(|n| n.draft_id) == pending_draft =>
                    {
                        if let Some(new) = &mut pane.browsing.new {
                            new.error = Some(refusal(failure));
                        }
                        None
                    }
                    other => Some(other),
                };
                let swarms_refused = match (&unsettled, &swarms_sent) {
                    (Some(Err(Failure::Refused(refused))), Some(sent)) => {
                        Some(swarms::refusal(refused, sent, None))
                    }
                    _ => None,
                };
                pane.notice = match (unsettled, pane.model.as_mut()) {
                    // Core distinguishes enabling (owner only) from turning it off.
                    (Some(Err(Failure::Refused(reason))), _)
                        if key == development::SWITCH
                            && matches!(
                                reason.code.as_str(),
                                "outside_authority" | "invalid_request"
                            ) =>
                    {
                        Some(Notice {
                            text: crate::desktop::command_requests::core_text(&reason.message),
                            refused: true,
                        })
                    }
                    (Some(result), Some(model)) => settle(model, result, started_seq),
                    _ => released,
                }
                .or(stale_policies.map(|text| Notice {
                    text,
                    refused: true,
                }));
                if swarms_sent.is_some()
                    && let Some(agent) = record_for.first()
                    && let Some(refused) = pane.notice.take_if(|notice| notice.refused)
                {
                    pane.swarm_refused(agent, swarms_refused.unwrap_or(refused.text));
                }
                if ssh_revoke && let Some(notice) = &mut pane.notice {
                    notice.text = crate::desktop::command_requests::core_text(&notice.text);
                }
                pane.revocation_notice_agent = revoked_agent.filter(|_| {
                    pane.notice.as_ref().is_some_and(|n| {
                        !n.refused && (ssh_revoke || n.text.starts_with("Revocation "))
                    })
                });
                pane.sync_restart_selected();
                if let Some(name) = pane.selected.clone()
                    && record_for.contains(&name)
                    && pane
                        .model
                        .as_ref()
                        .and_then(|model| model.agent(&name))
                        .is_some_and(|agent| agent.access.restart_context.is_none())
                {
                    pane.read_record(name, cx);
                }
                pane.read_missing_settings(cx);
                pane.read(cx);
                if pane.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Programmatically set `add_field` without letting its async `Changed`
    /// event clear a restored inline error.
    fn set_add_field(&mut self, text: &str, cx: &mut Context<Self>) {
        self.suppress_add_changes += 1;
        self.add_field
            .update(cx, |field, cx| field.set_value(text, cx));
    }

    /// Programmatically set `name_field` without clearing sheet errors.
    pub(super) fn set_browser_name_field(&mut self, text: &str, cx: &mut Context<Self>) {
        self.suppress_browser_changes += 1;
        self.name_field
            .update(cx, |field, cx| field.set_value(text, cx));
    }

    /// Programmatically set `opens_field` without clearing sheet errors.
    pub(super) fn set_browser_opens_field(&mut self, text: &str, cx: &mut Context<Self>) {
        self.suppress_browser_changes += 1;
        self.opens_field
            .update(cx, |field, cx| field.set_value(text, cx));
    }

    /// Save the currently open add draft under its agent and form.
    fn save_add_draft(&mut self, cx: &gpui::App) {
        let (Some(adding), Some(agent)) = (self.adding, self.selected.clone()) else {
            return;
        };
        let slot = adding.slot();
        let text = self.add_field.read(cx).value().to_owned();
        if !text.is_empty() || self.add_error.is_some() {
            if self.active_add_gen == 0 {
                self.active_add_gen = self.next_add_generation();
            }
            self.add_drafts.insert(
                (agent, slot),
                AddDraft {
                    adding,
                    text,
                    error: self.add_error.clone(),
                    generation: self.active_add_gen,
                },
            );
        } else {
            self.add_drafts.remove(&(agent, slot));
        }
    }

    /// Restore any saved add draft for the selected agent,
    /// preferring a draft with an inline error so failed submissions reappear
    /// immediately on return.
    fn restore_add_draft_for_agent(&mut self, cx: &mut Context<Self>) {
        let Some(agent) = self.selected.clone() else {
            return;
        };
        let kept: Vec<&AddDraft> = Slot::ALL
            .into_iter()
            .filter_map(|slot| self.add_drafts.get(&(agent.clone(), slot)))
            .collect();
        let refused = kept.iter().find(|draft| draft.error.is_some());
        if let Some(draft) = refused.or(kept.first()).copied().cloned() {
            self.adding = Some(draft.adding);
            self.active_add_gen = draft.generation;
            self.set_add_field(&draft.text, cx);
            self.add_error = draft.error;
        }
    }

    fn next_add_generation(&mut self) -> u64 {
        self.add_generation = self.add_generation.wrapping_add(1);
        self.add_generation
    }

    /// Explicitly drop the currently open add-repository/folder draft.
    fn cancel_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let (Some(adding), Some(agent)) = (self.adding.take(), self.selected.clone()) {
            let slot = adding.slot();
            let cancel_gen = self.next_add_generation();
            self.add_cancelled_gen
                .insert((agent.clone(), slot), cancel_gen);
            self.add_drafts.remove(&(agent, slot));
        }
        self.active_add_gen = 0;
        self.add_error = None;
        self.add_field.update(cx, |field, cx| field.clear(cx));
        self.leave_field(window, cx);
    }

    /// Add what the add field names to the chosen agent.
    /// Says whether it was sent: an empty field, one targeting an existing
    /// read-only grant, or one while another change is under way stays open
    /// with its text.
    fn submit_add(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(adding), Some(name)) = (self.adding, self.selected.clone()) else {
            return false;
        };
        let raw_value = self.add_field.read(cx).value().to_owned();
        let value = raw_value.trim().to_owned();
        if value.is_empty() || self.sending.is_some() {
            return false;
        }
        let slot = adding.slot();
        let grant = adding.grant(value.clone());
        let shown = self
            .model
            .as_ref()
            .and_then(|model| Some((model, model.agent(&name)?)));
        let change = if slot.for_swarms() {
            // Core alone judges it: what the agent itself holds says nothing
            // of what its swarms may have.
            shown
                .filter(|(_, agent)| agents::offers_add(agent, slot))
                .and_then(|(_, agent)| agent.access.swarm_access.as_deref())
                .map(|setting| {
                    Change::SwarmAccess(name.clone(), setting.clone().with_grant(&grant))
                })
                .ok_or("This version can't change this.")
        } else {
            let held = shown.and_then(|(model, agent)| {
                if agent.access.writable() {
                    model.add_held(agent, slot == Slot::Repository, &value)
                } else {
                    Some("This version can't change this.")
                }
            });
            held.map_or_else(|| Ok(Change::Grant(name.clone(), grant)), Err)
        };
        let change = match change {
            Ok(change) => change,
            Err(message) => {
                self.add_error = Some(message.into());
                self.save_add_draft(cx);
                cx.notify();
                return false;
            }
        };
        self.add_error = None;
        let submit_gen = self.next_add_generation();
        self.active_add_gen = submit_gen;
        self.save_add_draft(cx);
        self.add_pending = Some(AddPending {
            agent: name,
            adding,
            sent_value: value,
            raw_value,
            submit_gen,
        });
        self.send("access-add".into(), change, cx);
        true
    }

    /// Open the add field for `adding`, or change the access it will add.
    fn start_add(&mut self, adding: Adding, window: &mut Window, cx: &mut Context<Self>) {
        // The form is drawn in its row, open while it is.
        self.fold = Some(agents::Fold::of(adding));
        let slot = adding.slot();
        if self.adding.is_some_and(|open| open.slot() == slot) {
            self.add_error = None;
            self.adding = Some(adding);
            if self.active_add_gen == 0 {
                self.active_add_gen = self.next_add_generation();
            }
            self.save_add_draft(cx);
        } else {
            self.save_add_draft(cx);
            if let Some(agent) = self.selected.clone()
                && let Some(draft) = self.add_drafts.get(&(agent, slot)).cloned()
            {
                self.adding = Some(draft.adding);
                self.active_add_gen = draft.generation;
                self.set_add_field(&draft.text, cx);
                self.add_error = draft.error;
            } else {
                self.adding = Some(adding);
                self.active_add_gen = self.next_add_generation();
                self.add_field.update(cx, |field, cx| field.clear(cx));
                self.add_error = None;
            }
        }
        let field = self.add_field.read(cx).focus.clone();
        self.enter_field(field, window, cx);
    }

    /// Give keyboard focus to one of the pane's fields, remembering what had
    /// it so leaving the field gives it back.
    fn enter_field(
        &mut self,
        field: gpui::FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.in_field(window, cx) {
            self.return_focus = window.focused(cx);
        }
        // The side holding the field is the one a narrow pane draws, so a
        // resize never takes the field with the keys out of the window.
        if self.shown == Shown::Agents {
            self.narrow_detail = field != self.query.read(cx).focus;
        }
        window.focus(&field, cx);
        cx.notify();
    }

    /// Keeps a narrow pane on the chosen agent while `field`, one of the
    /// agent's, has the keys, however they got there: a click or Tab into it
    /// while the pane is wide never passes through [`Self::enter_field`].
    fn keeps_detail(
        field: &Entity<NameField>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        let focus = field.read(cx).focus.clone();
        cx.on_focus_in(&focus, window, |pane, _, cx| {
            pane.narrow_detail = true;
            cx.notify();
        })
    }

    /// Whether one of the pane's own fields has keyboard focus.
    fn in_field(&self, window: &Window, cx: &gpui::App) -> bool {
        [
            &self.query,
            &self.add_field,
            &self.name_field,
            &self.opens_field,
            &self.site_field,
        ]
        .into_iter()
        .chain(self.bulk.as_ref().map(|bulk| &bulk.target))
        .chain(self.restart.confirming.as_ref().map(|c| &c.reason))
        .chain(self.ssh_field())
        .any(|field| field.read(cx).focus.is_focused(window))
    }

    /// Give focus back to what had it before a field took it. It is kept,
    /// as a kept draft can be clicked into again without passing through
    /// [`Self::enter_field`].
    fn leave_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_field(window, cx) {
            match self.return_focus.clone() {
                Some(focus) => window.focus(&focus, cx),
                // A field clicked into first: the pane takes the keys.
                None => cx.emit(super::KeysBack),
            }
        }
        cx.notify();
    }

    /// Show one of the pane's views, saving any open drafts before switching;
    /// the view already shown is drawn again with what changed.
    fn show(&mut self, shown: Shown, window: &mut Window, cx: &mut Context<Self>) {
        self.save_add_draft(cx);
        // Entering or leaving the GitHub tab ends its visit: what a read made
        // meanwhile in the background found is not shown on return.
        if (self.shown == Shown::GitHub) != (shown == Shown::GitHub) {
            self.github.update(cx, |github, cx| {
                github.close_forms(window, cx);
                github.leave();
            });
        }
        self.shown = shown;
        self.browsing.watch_asked += 1;
        self.menu = None;
        self.revoking = None;
        self.adding = None;
        self.active_add_gen = 0;
        self.add_error = None;
        if shown != Shown::Agents {
            self.restart.clear_draft();
        }
        if shown == Shown::Agents {
            self.restore_add_draft_for_agent(cx);
            // A kept form is drawn in its row.
            if let Some(fold) = self.draft_fold() {
                self.fold = Some(fold);
            }
        }
        self.leave_field(window, cx);
        self.read(cx);
    }

    /// Keys while the pane is selected: Escape closes what is open or returns
    /// to the agents, from the browsers or a narrow pane's chosen agent.
    /// Returns whether the key was one of them.
    pub(super) fn key(
        &mut self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // As a press of the pointer: a Watch being read is no longer answered.
        self.browsing.watch_asked += 1;
        if key.modifiers.modified() {
            if self.shown == Shown::GitHub && !self.selection.borrow().has_selection() {
                return self
                    .github
                    .update(cx, |github, cx| github.selection.borrow_mut().key(key, cx));
            }
            return self.selection.borrow_mut().key(key, cx);
        }
        // A deletion waiting to be confirmed is kept by Escape and Return.
        if matches!(key.key.as_str(), "escape" | "enter")
            && self.shown == Shown::Browsers
            && self.browsing.confirming()
        {
            if let Some(id) = self.browsing.chosen.clone() {
                self.browsing.deleting.remove(&id);
            }
            cx.notify();
            return true;
        }
        if key.key == "escape" {
            // On a narrow pane's list, what is open over the agent isn't
            // drawn, and Escape leaves Access as it would.
            let hidden = self.shown == Shown::Agents
                && self.stacked()
                && self.bulk.is_none()
                && !self.alone();
            if !hidden && self.menu.take().is_some() {
                cx.notify();
                return true;
            }
            if !hidden && self.ssh_section_open() && self.ssh_field().is_some() {
                self.close_ssh(window, cx);
                return true;
            }
            if !hidden && self.shown == Shown::Agents && self.restart.confirming.is_some() {
                self.cancel_restart_now(window, cx);
                return true;
            }
            if !hidden && self.revoking.take().is_some() {
                cx.notify();
                return true;
            }
            // Only a form that is drawn: one in a closed row stays kept.
            if !hidden
                && self
                    .adding
                    .is_some_and(|adding| self.fold == Some(agents::Fold::of(adding)))
            {
                self.cancel_add(window, cx);
                return true;
            }
            match self.shown {
                Shown::Agents if self.alone() => self.back_to_list(window, cx),
                Shown::Agents => return false,
                Shown::Browsers if self.browsing.new.is_some() => self.escape_new(window, cx),
                Shown::Browsers | Shown::GitHub => self.show(Shown::Agents, window, cx),
            }
            cx.notify();
            return true;
        }
        false
    }

    // The GitHub child and its parent's banners share one keyboard route.
    fn clear_github_selection(&self, cx: &mut Context<Self>) {
        if self.shown == Shown::GitHub {
            self.github.update(cx, |github, cx| {
                github.selection.borrow_mut().clear();
                cx.notify();
            });
        }
    }

    /// What Core left on disk, each with its own dismissal.
    fn cleanup_bands(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let (t, c) = (tokens(), colors());
        if self.cleanup.is_empty() {
            return None;
        }
        let bands = self.cleanup.iter().map(|notice| {
            let (key, id) = (format!("access-cleanup-{}", notice.id), notice.id.clone());
            ui::text(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_start()
                    .gap(px(t.space.s8))
                    .pl(px(t.space.s12))
                    .pr(px(t.space.s6))
                    .py(px(t.space.s6))
                    .border_b(px(t.size.hairline))
                    .border_color(c.line)
                    .text_color(c.text_2),
                &t.text.status,
            )
            .child(ui::icon("file-text", t.size.icon - 1.0, c.muted).mt(px(t.space.s4)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .py(px(t.space.s2))
                    .child(super::selection::text(self, &cleanup_words(notice), cx)),
            )
            .child(
                self.busy(
                    ui::icon_button_if(
                        self.sending.is_none(),
                        gpui::SharedString::from(key.clone()),
                        "x",
                    )
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        pane.send(key.clone(), Change::DismissCleanup(id.clone()), cx);
                    })),
                ),
            )
        });
        // Many machines' notices scroll, leaving the agents their room.
        Some(
            div()
                .id("access-cleanup")
                .flex()
                .flex_col()
                .flex_shrink_0()
                .max_h(gpui::relative(0.3))
                .scrolls_y()
                .children(bands),
        )
    }

    /// The last change's notice, with the button that dismisses it: a served
    /// warning in the accent tint, a refusal in the attention tint.
    fn notice_band(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        let notice = self.notice.as_ref()?;
        let (fill, tint) = if notice.refused {
            (c.attention_soft, c.attention_text)
        } else {
            (c.accent_soft, c.accent_text)
        };
        Some(
            ui::text(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_start()
                    .gap(px(t.space.s8))
                    .pl(px(t.space.s12))
                    .pr(px(t.space.s6))
                    .py(px(t.space.s6))
                    .bg(fill)
                    .border_b(px(t.size.hairline))
                    .border_color(c.line)
                    .text_color(c.text),
                &t.text.status,
            )
            .debug_selector(|| "access-notice".into())
            .capture_any_mouse_down(cx.listener(|pane, _, _, cx| pane.clear_github_selection(cx)))
            .child(ui::icon("triangle-alert", t.size.icon - 1.0, tint).mt(px(t.space.s4)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .py(px(t.space.s2))
                    .child(super::selection::text(self, &notice.text, cx)),
            )
            .child(
                ui::icon_button("access-notice-dismiss", "x").on_click(cx.listener(
                    |pane, _, _, cx| {
                        pane.notice = None;
                        pane.revocation_notice_agent = None;
                        cx.notify();
                    },
                )),
            ),
        )
    }
}

/// A cleanup notice in words: what is left and where, and that dismissing
/// the notice leaves it there.
fn cleanup_words(notice: &CleanupNotice) -> String {
    let what = match notice.kind {
        CleanupKind::ProgramSecretsFile => "An old program secrets file",
        CleanupKind::AwsAccountsFolder => "An old AWS accounts folder",
        CleanupKind::Unknown => "An old file or folder",
    };
    let machine = notice
        .machine_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(&notice.machine);
    let on = if machine.is_empty() {
        String::new()
    } else {
        format!(" on {machine}")
    };
    let mut words = format!(
        "{what} is still on disk{on}, and Agent Interface Core no longer uses it: {}.",
        notice.path
    );
    if !notice.names.is_empty() {
        words += &format!(" It names {}.", notice.names.join(", "));
    }
    if !notice.agents.is_empty() {
        words += &format!(" Used before by {}.", notice.agents.join(", "));
    }
    words + " Dismissing this notice does not delete it."
}

/// Put `value` in `slot`, saying whether it differs from what was there.
fn replace<T: PartialEq>(slot: &mut T, value: T) -> bool {
    let changed = *slot != value;
    *slot = value;
    changed
}

/// A digest of the labels the pane draws from the time now: a browser's
/// last use, a session's "today" or "yesterday", the day of a check, a hold,
/// a wait or a request, and the age of what a new swarm member gets. A poll
/// that changes no record still draws when one of them changed.
fn age_digest(
    model: Option<&model::Model>,
    browsing: &browsers::Browsing,
    swarm_checks: &HashMap<String, preflight::Check>,
    now: &chrono::DateTime<chrono::FixedOffset>,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut digest = std::hash::DefaultHasher::new();
    let mut moment = |at: &str| {
        model::time(at, now)
            .map(|at| crate::desktop::site_requests::moment(&at, now))
            .hash(&mut digest);
    };
    if let Some(model) = model {
        for browser in &model.browsers.items {
            browser
                .holder
                .iter()
                .for_each(|holder| moment(&holder.since));
        }
        for request in model.requests.iter().flatten() {
            moment(&request.created_at);
        }
    }
    if let Some(detail) = &browsing.detail {
        detail.browser.checked_at.iter().for_each(|at| moment(at));
        detail
            .waiters
            .iter()
            .for_each(|waiter| moment(&waiter.since));
    }
    if let Some(model) = model {
        for session in model.newest.values() {
            browsers::last_used(session, now).hash(&mut digest);
        }
    }
    if let Some(detail) = &browsing.detail {
        for session in detail.recent.iter().chain(&browsing.older) {
            browsers::when(&session.started_at, now).hash(&mut digest);
        }
    }
    for check in swarm_checks.values() {
        check.age().hash(&mut digest);
    }
    digest.finish()
}

/// Settle adding an agent to a browser's `list`. A refusal stays with that
/// browser, in place while the browser is open, else as the notice too.
fn settle_browser_add(
    pane: &mut Pane,
    list: browsers::AddTo,
    result: Result<Applied, Failure>,
    started_seq: u64,
) {
    let pending = pane.browsing.pending_add(list).take();
    match result {
        Ok(Applied::Access(reply, note)) => {
            if let Some((browser_id, _)) = pending {
                pane.browsing.add_errors(list).remove(&browser_id);
            }
            pane.notice = pane
                .model
                .as_mut()
                .and_then(|model| settle(model, Ok(Applied::Access(reply, note)), started_seq));
        }
        Err(failure) => {
            let message = refusal(failure);
            if let Some((browser_id, agent_name)) = pending {
                let inline = pane.shown == Shown::Browsers && pane.browsing.is_open(&browser_id);
                pane.browsing
                    .add_errors(list)
                    .insert(browser_id, (agent_name, message.clone()));
                if inline {
                    pane.notice = None;
                } else {
                    pane.notice = Some(Notice {
                        text: message,
                        refused: true,
                    });
                }
            } else {
                pane.notice = Some(Notice {
                    text: message,
                    refused: true,
                });
            }
        }
        other => {
            pane.notice = pane
                .model
                .as_mut()
                .and_then(|model| settle(model, other, started_seq));
        }
    }
}

/// Apply a change's result to `model` as Core returned it, and say what
/// Core warned of or why it refused. A refusal changes nothing, so the
/// controls keep what Core holds.
fn settle(
    model: &mut model::Model,
    result: Result<Applied, Failure>,
    started_seq: u64,
) -> Option<Notice> {
    let refused = |failure| Notice {
        text: refusal(failure),
        refused: true,
    };
    let warning = match result {
        Err(failure) => return Some(refused(failure)),
        Ok(Applied::Access(reply, note)) => {
            model.apply_access_seq(*reply, started_seq);
            note
        }
        Ok(Applied::Placed(reply)) => {
            model.apply_placed(reply);
            None
        }
        Ok(Applied::GitHub(name, reply)) => {
            model.apply_github(&name, reply);
            None
        }
        // The bulk form was closed: the agents it was not done for, or may
        // have been, are said here instead.
        Ok(Applied::Bulk(results)) => {
            model.apply_bulk_seq(&results, started_seq);
            let (unknown, refused): (Vec<_>, Vec<_>) = results
                .iter()
                .filter(|result| !result.ok || result.error.is_some())
                .partition(|result| {
                    result.error.as_ref().is_some_and(|error| {
                        model::outcome_unknown(error) || error.code == "registered_again"
                    })
                });
            let names = |results: Vec<&BulkResult>| {
                let names: Vec<&str> = results.iter().map(|r| r.agent.as_str()).collect();
                names.join(", ")
            };
            let mut said = Vec::new();
            if !refused.is_empty() {
                said.push(format!(
                    "The bulk edit was not done for {}.",
                    names(refused)
                ));
            }
            if !unknown.is_empty() {
                said.push(format!(
                    "Whether the bulk edit was made for {} is not known; their access is shown \
                     read-only until it is read again.",
                    names(unknown)
                ));
            }
            if !said.is_empty() {
                return Some(Notice {
                    text: said.join(" "),
                    refused: true,
                });
            }
            None
        }
        Ok(Applied::Browser(_) | Applied::Released(..) | Applied::Settled) => None,
    };
    warning.map(|text| Notice {
        text,
        refused: false,
    })
}

/// What the pane says when a read fails, over the records still drawn.
fn failure(error: Error) -> String {
    match error {
        Error::Unavailable => {
            "Agent Interface Core is not answering. Showing the last data read.".into()
        }
        _ => format!(
            "{} Showing the last data read.",
            agent_interface_roster::views::UNAVAILABLE
        ),
    }
}

/// What the pane says for a change Core did not make: its own message,
/// or what is known when it gave none.
pub(in crate::desktop) fn refusal(failure: Failure) -> String {
    match failure {
        Failure::Refused(refused) => refused_words(refused),
        Failure::Stale(current) => stale(&current.name, current.complete().then_some(&[])).message,
        Failure::StalePolicies(_) => {
            "A browser's limits changed elsewhere, so the switch was not made.".into()
        }
        Failure::StaleSites => {
            "Who may use a browser's sites changed elsewhere, so the change was not made.".into()
        }
        Failure::Connection(Error::Refused(status)) => {
            format!("Agent Interface Core did not make the change (HTTP {status}).")
        }
        Failure::Connection(Error::Unavailable) => {
            "Agent Interface Core did not answer, so the change may not have been made.".into()
        }
        Failure::Connection(Error::Invalid) => {
            "This change cannot be sent to Agent Interface Core.".into()
        }
        Failure::Connection(error) => {
            format!("Agent Interface Core did not make the change ({error:?}).")
        }
    }
}

/// Core's code for a path outside the profile's Dedicated Workspace Root. Its
/// message names a field of the request, so the pane says it in words of its own.
const OUTSIDE_ROOT: &str = "outside_workspace_root";

/// How such a folder is granted, said only by a form that offers it.
const WITH_EXTERNAL: &str = " It can only be granted for reading, with External, read-only.";

/// Why adding a grant to the agent itself in the form `slot` was refused.
fn add_refusal(slot: Slot, failure: Failure) -> String {
    let outside = matches!(&failure, Failure::Refused(refused) if refused.code == OUTSIDE_ROOT);
    let mut words = refusal(failure);
    if outside && slot == Slot::Folder {
        words.push_str(WITH_EXTERNAL);
    }
    words
}

/// What the person reads of a revocation Core did not say is done:
/// pending, with why, or not confirmed yet. None once it is done.
fn unconfirmed(revocation: &Revocation) -> Option<String> {
    let reason = revocation.reason.as_deref();
    match (revocation.status, reason) {
        (RevocationStatus::Done, _) => None,
        (RevocationStatus::Pending, Some(reason)) => Some(format!("Revocation pending: {reason}")),
        (RevocationStatus::Pending, None) => Some("Revocation pending.".to_owned()),
        (RevocationStatus::Unknown, Some(reason)) => {
            Some(format!("Revocation not confirmed yet: {reason}"))
        }
        (RevocationStatus::Unknown, None) => Some("Revocation not confirmed yet.".to_owned()),
    }
}

/// A refusal in plain words: what this version knows of its code, else
/// Core's own message.
fn refused_words(refused: Refusal) -> String {
    let Refusal {
        code,
        message,
        reason,
        capability,
        reasons,
    } = refused;
    match (code.as_str(), reason) {
        ("outside_authority", Some(AuthorityReason::MissingCapability)) => {
            match capability.as_deref().and_then(model::capability) {
                Some(capability) => format!(
                    "Not allowed without the {} capability.",
                    model::capability_label(capability)
                ),
                None => "Not allowed without a capability this needs.".into(),
            }
        }
        ("outside_authority", Some(AuthorityReason::OutsideTargetScope)) => {
            "Not allowed: that agent is outside the scope this change is made in.".into()
        }
        ("outside_authority", Some(AuthorityReason::SelfModification)) => {
            "Not allowed: an agent can't change its own access, grants or mode.".into()
        }
        ("outside_authority", Some(AuthorityReason::PeerOrHigherRole)) => {
            "Not allowed: an agent can't appoint or manage an agent of its own role or above."
                .into()
        }
        ("outside_authority", Some(AuthorityReason::RootOwnerOnly)) => {
            "Only the profile's owner can change this.".into()
        }
        (OUTSIDE_ROOT, _) => {
            "That file or folder is not inside the profile's Dedicated Workspace Root.".into()
        }
        ("invalid_request", _) => format!(
            "Agent Interface Core can't take this change: {}.",
            message.trim_end_matches('.')
        ),
        ("machine_not_found", _) => "That machine is no longer in this profile.".into(),
        ("machine_unreachable", _) => {
            "That machine can't be reached now, so nothing was changed. Try again when it is \
             online."
                .into()
        }
        ("mode_incompatible", _) if !reasons.is_empty() => {
            format!("This mode can't be used: {}", reasons.join(" "))
        }
        _ => message,
    }
}

/// The refusal a change meets when the agent's record changed first:
/// what changed in `parts`, and that the record now shows it.
fn stale(agent: &str, parts: Option<&[&str]>) -> Refusal {
    let what = match parts {
        None | Some([]) => String::new(),
        Some([one]) => format!(" ({one})"),
        Some([rest @ .., last]) => format!(" ({} and {last})", rest.join(", ")),
    };
    // Without its own readable record, it can only be shown read-only.
    let shown = match parts {
        Some(_) => "It shows the record as it is now",
        None => "It is read-only here until a fresh read",
    };
    Refusal {
        code: "stale_revision".into(),
        message: format!(
            "{agent}'s access changed before this change was made{what}. {shown}, and nothing \
             typed was lost."
        ),
        reason: None,
        capability: None,
        reasons: Vec::new(),
    }
}

/// A bulk reply with no single row for `agent`: whether its edit was made
/// is not known.
fn unanswered(agent: &str) -> Refusal {
    Refusal {
        code: "outcome_unknown".into(),
        message: format!(
            "Agent Interface Core's reply did not say how the edit went for {agent}, so it may have \
             been made. Its access is shown read-only until it is read again."
        ),
        reason: None,
        capability: None,
        reasons: Vec::new(),
    }
}

/// Why a change's reply is not shown: the agent it was made for was
/// forgotten, and another registered under its name, while it was sent.
fn registered_again(agent: &str) -> Refusal {
    Refusal {
        code: "registered_again".into(),
        message: format!(
            "{agent} was registered again while this change was sent, so it may not apply to \
             the agent shown now. Its access is read again."
        ),
        reason: None,
        capability: None,
        reasons: Vec::new(),
    }
}

/// A band at the bottom of the pane, for a read that failed.
fn band(message: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex_shrink_0()
            .px(px(t.space.s12))
            .py(px(t.space.s6))
            .bg(c.attention_soft)
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.attention_text),
        &t.text.meta,
    )
    .child(message)
}

impl gpui::EventEmitter<super::WatchBrowser> for Pane {}
impl gpui::EventEmitter<super::KeysBack> for Pane {}

impl BrowserStream {
    /// Follow `browser.changed`, `browser.request.changed` and
    /// `agent.access` on an I/O worker of its own while the pane lives: a
    /// browser's change replaces it in the list, or drops a deleted one, and
    /// the pane reads again, which reads the shown browser and the requests
    /// anew; an agent's newer record is read and applied.
    fn start(connection: Connection, cx: &mut Context<Pane>) -> Self {
        let (live, mut changes) = crate::desktop::connections::follow_stream(
            "access browsers stream",
            "access_browsers_stream",
            Duration::from_secs(2),
            move |following, sender| {
                connection.watch_access_with_cancel(following, &mut |change| {
                    let _ = sender.unbounded_send(change);
                })
            },
        );
        let task = cx.spawn(async move |this, cx| {
            while let Some(change) = changes.next().await {
                let applied = this.update(cx, |pane, cx| pane.pushed(change, cx));
                if applied.is_err() {
                    break;
                }
            }
        });
        Self {
            live,
            _changes: task,
        }
    }
}

impl Pane {
    /// Take a change the service pushed: the list is read again after any
    /// but an agent's record, which is read alone when it is newer.
    fn pushed(&mut self, change: served::Change, cx: &mut Context<Self>) {
        match change {
            served::Change::Changed { id, browser, .. } => {
                if let Some(model) = self.model.as_mut() {
                    match browser {
                        Some(browser) => model.apply_browser(*browser),
                        None => {
                            model.remove_browser(&id);
                            self.browsing.forget_detail(&id);
                        }
                    }
                }
                // A list read begun before this shows the browser as it was,
                // its hold too: that read is dropped for the one that follows.
                self.browsers_changed += 1;
                self.end_watch_of_a_hold_ended();
            }
            // Only a newer record is read, and the chosen agent's
            // at the same revision too, as its launch settings
            // can change without a new one. The poll keeps
            // the rest of the list.
            served::Change::Access { agent, revision } => {
                let same =
                    self.has_launch_settings() && self.selected.as_deref() == Some(agent.as_str());
                if self
                    .model
                    .as_ref()
                    .and_then(|model| model.agent(&agent))
                    .is_some_and(|shown| {
                        shown.access.revision < revision
                            || (same && shown.access.revision == revision)
                    })
                {
                    self.read_record_again(agent, cx);
                }
                return;
            }
            // Read again with the list.
            served::Change::Requests { .. } => {}
            // Events may have been missed: the chosen agent's
            // record is read again with the list.
            served::Change::Read => {
                if let Some(name) = self.selected.clone() {
                    self.read_record_again(name, cx);
                }
                // A browser deleted and made again under its ID
                // meanwhile starts its sites revision over.
                if let Some(model) = self.model.as_mut() {
                    model.sites.clear();
                }
                self.browsers_changed += 1;
                if let Some(id) = self.browsing.detail.as_ref().map(|d| d.browser.id.clone()) {
                    self.browsing.forget_detail(&id);
                }
            }
        }
        self.newest_due = true;
        self.keep_new(cx);
        self.read(cx);
        // Kept while hidden and drawn on show.
        if self.visible.get() {
            cx.notify();
        }
    }
}

impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.settle_swarm_checks();
        let now = chrono::Local::now().fixed_offset();
        self.drawn_ages = Some(age_digest(
            self.model.as_ref(),
            &self.browsing,
            &self.swarm_checks,
            &now,
        ));
        super::selection::blocks(self, cx, |cx| self.content(cx))
            .child(super::selection::events(cx))
    }
}

impl Pane {
    fn content(&self, cx: &mut Context<Self>) -> Div {
        let c = colors();
        let body = match (&self.model, self.shown) {
            // Nothing read yet: the header alone.
            (None, _) => div()
                .flex_1()
                .flex()
                .flex_col()
                .child(ui::quick_header("Access"))
                .child(match &self.error {
                    Some(error) => ui::empty_state(
                        ui::empty_tile("shield", c.selected, c.muted),
                        "Access unavailable",
                        super::selection::text(self, error, cx),
                    ),
                    None => div().flex_1(),
                }),
            (Some(_), Shown::Agents) => self.agents_view(cx),
            (Some(_), Shown::Browsers) => self.browsers_view(cx),
            (Some(_), Shown::GitHub) => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.header("Access", cx))
                .children(self.notice_band(cx))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .capture_any_mouse_down(cx.listener(|pane, _, _, cx| {
                            pane.selection.borrow_mut().clear();
                            cx.notify();
                        }))
                        .child(self.github.clone()),
                ),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            // Whatever the person presses next, a Watch still being read
            // must not close Access under it.
            .capture_any_mouse_down(cx.listener(|pane, _, _, _| {
                pane.browsing.watch_asked += 1;
            }))
            .child(body)
            .children(
                self.error
                    .clone()
                    .filter(|_| self.model.is_some())
                    .map(|error| {
                        band(super::selection::text(self, &error, cx)).capture_any_mouse_down(
                            cx.listener(|pane, _, _, cx| pane.clear_github_selection(cx)),
                        )
                    }),
            )
    }
}

/// A section of a detail panel: its uppercase label and note, then its card.
fn section(label: &'static str, note: Option<String>, card: Div) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .flex_col()
        .gap(px(t.space.s6))
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(t.space.s8))
                .px(px(t.space.s2))
                .child(ui::text(div().text_color(c.muted), &t.text.label).child(label))
                .children(
                    note.map(|note| ui::text(div().text_color(c.muted), &t.text.meta).child(note)),
                ),
        )
        .child(card)
}

/// The lines an agent's row shows when it opens in place: flat, each
/// separated from the one above by a hairline.
fn fold_card() -> Div {
    div().flex().flex_shrink_0().flex_col()
}

/// A muted sentence under an opened row's lines.
fn fold_note(note: &'static str) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .pt(px(t.space.s6))
            .pl(px(t.space.s12))
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(note)
}

/// One line on a section's card, separated from the line above by a hairline.
/// What does not fit a narrow pane goes on below, so no control is cut off.
fn line(first: bool) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .flex_shrink_0()
            .flex_wrap()
            .items_center()
            .gap_x(px(t.space.s10))
            .gap_y(px(t.space.s6))
            .min_h(px(t.size.group_row))
            .py(px(t.space.s4))
            .pl(px(t.space.s12))
            .pr(px(t.space.s8))
            .whitespace_nowrap()
            .text_color(c.text_2)
            .when(!first, |el| {
                el.border_t(px(t.size.hairline)).border_color(c.line)
            }),
        &t.text.row,
    )
}

/// An inline refusal message inside a form or card.
pub(super) fn inline_error(message: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .items_start()
            .gap(px(t.space.s6))
            .text_color(c.attention_text),
        &t.text.meta,
    )
    .child(ui::icon("triangle-alert", t.size.icon - 2.0, c.attention_text).mt(px(t.space.s2)))
    .child(div().flex_1().min_w_0().child(message))
}

fn should_start_initial_read(visible: bool, reading: bool, has_result: bool) -> bool {
    visible && !reading && !has_result
}
