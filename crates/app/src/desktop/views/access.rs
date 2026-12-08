//! The Access pane: what each agent may reach, who is above whom, and the
//! requests for more. It reads Agent Backbone live and draws boards A (by
//! agent) and E (requests); every change goes to Backbone, and the pane shows
//! what Backbone returns, a refusal and its reason included.
use super::{NameEvent, NameField, colors, tokens, ui};
use agent_interface_roster::profiles::{
    Connection, Error,
    access::{
        Access, AgentAccess, Failure, Grant, Mode, Overview, Placed, Reach, Request, RequestPage,
        RequestState, Requests, Role, Source,
    },
    browsers::{self as served, Browsers, Create, Detail, Policies, Save, Session},
    github_identity::{AgentGitHub, Mode as GitHubMode},
};
use futures::StreamExt as _;
use gpui::{Context, Div, Entity, Render, Subscription, Task, Window, div, prelude::*, px};
use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    rc::Rc,
    time::Duration,
};

mod agents;
mod browsers;
mod model;
mod requests;

/// How often the pane reads Backbone again, as the other live views do.
const EVERY: Duration = Duration::from_secs(3);

/// What one read of the pane returns: the agents, the waiting requests, the
/// browsers and the shown browser's detail.
type Read = (
    Result<Overview, Error>,
    Result<RequestPage, Error>,
    Option<Browsers>,
    Option<Detail>,
);

/// Which of the pane's two views is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Agents,
    Requests,
    Browsers,
}

/// Which small menu is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Menu {
    Role,
    Superior,
    AgentFilter,
    /// A browser's More menu.
    BrowserMore,
    /// The agents a browser can be given to.
    BrowserUser,
    /// The agents that can be let give it out.
    BrowserGiver,
    /// The agents a new browser's sheet can offer besides its chips.
    BrowserAnother,
}

/// A thing being added to the chosen agent, with the access chosen for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Adding {
    Repository(Access),
    Folder(Access),
}

/// A change sent to Backbone.
#[derive(Clone, Debug)]
enum Change {
    Grant(String, Grant),
    Revoke(String, Grant),
    Mode(String, Mode),
    Place(String, Role, Option<String>),
    /// Set who an agent acts as on GitHub, or return it to the profile's
    /// default with none.
    GitHub(String, Option<GitHubMode>),
    /// Approve or refuse these requests, with the decider's note.
    Decide(Vec<i64>, bool, String),
    Browser(BrowserChange),
}

/// A change to a named browser, by its ID.
#[derive(Clone, Debug)]
enum BrowserChange {
    Create(Create),
    Show(String),
    Save(String, Save),
    Check(String),
    Policies(String, Policies),
    TakeBack(String),
    Delete(String),
    /// Set an agent's whole ceiling, with or without a browser.
    Ceiling(String, Vec<Grant>),
}

/// What Backbone returned for a change.
enum Applied {
    Access(AgentAccess),
    Placed(Placed),
    /// Who an agent acts as on GitHub now, by its name.
    GitHub(String, AgentGitHub),
    /// The requests decided, and why one after them was not.
    Decided(Vec<Request>, Option<Failure>),
    /// A browser as Backbone returned it.
    Browser(Box<Detail>),
    /// A browser taken back or deleted, by its ID and whether it was
    /// deleted.
    Released(String, bool),
}

/// A line at the top of the pane about the last change: a warning Backbone
/// served with it, or why it refused it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Notice {
    text: String,
    refused: bool,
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
    access: Access,
    text: String,
    error: Option<String>,
    generation: u64,
}

/// An in-flight request decision, bound to the note generation that submitted it.
struct DecidePending {
    card_key: i64,
    sent_ids: Vec<i64>,
    user_note: Option<String>,
    submit_gen: u64,
}

/// A saved request-note draft and/or inline refusal, together with the
/// request IDs that belonged to its card so a poll shifting the oldest ID
/// can migrate the draft cleanly.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct NoteDraft {
    pub ids: Vec<i64>,
    pub text: String,
    pub error: Option<String>,
}

pub(super) struct Pane {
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
    /// A read asked for while one was under way, made when it ends.
    again: bool,
    /// How many change replies have been applied, so a read that started
    /// before one is not shown over it.
    writes: u64,
    /// Whether a page of decided requests is being read.
    reading_decided: bool,
    shown: Shown,
    filter: model::Filter,
    query: Entity<NameField>,
    /// The chosen agent, by name.
    selected: Option<String>,
    /// Swarms shown with their members.
    open_swarms: HashSet<String>,
    /// Whether every main agent is listed, not only the first few.
    all_main: bool,
    /// This profile's name, for the header.
    profile_name: Option<String>,
    menu: Option<Menu>,
    adding: Option<Adding>,
    add_field: Entity<NameField>,
    /// Inline refusal for the open add-repository/folder form.
    add_error: Option<String>,
    /// Saved add-repository/folder drafts keyed by `(agent_name, is_repo)`.
    add_drafts: HashMap<(String, bool), AddDraft>,
    /// The in-flight add change.
    add_pending: Option<AddPending>,
    /// Monotonic counter distinguishing add submissions and explicit cancels.
    add_generation: u64,
    /// Generation of the currently open add-repository/folder draft (0 when closed).
    pub(super) active_add_gen: u64,
    /// Last explicit cancel generation per `(agent_name, is_repo)` slot.
    add_cancelled_gen: HashMap<(String, bool), u64>,
    /// The control whose change is under way; one change at a time.
    sending: Option<String>,
    notice: Option<Notice>,
    tab: requests::Tab,
    /// The agent whose requests are listed; none for all agents.
    agent_filter: Option<String>,
    /// The `before` that reads older decided requests, when there are more.
    decided_before: Option<i64>,
    /// The request card the keys act on, by its first request's ID.
    card: Option<i64>,
    /// The request card whose note is open.
    noting: Option<i64>,
    note_field: Entity<NameField>,
    /// Saved note drafts and inline refusals per waiting card key.
    note_drafts: HashMap<i64, NoteDraft>,
    /// Monotonic counter distinguishing decision submissions and explicit note cancels.
    note_generation: u64,
    /// Last explicit cancel generation per individual request ID.
    note_cancelled_gen: HashMap<i64, u64>,
    /// The in-flight request decision.
    decide_pending: Option<DecidePending>,
    /// Counters suppressing async `NameEvent::Changed` from programmatic `set_value`.
    suppress_add_changes: usize,
    suppress_note_changes: usize,
    suppress_browser_changes: usize,
    /// What had focus before the add or note field took it, to give it back.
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
    /// The new browser's name and address.
    name_field: Entity<NameField>,
    opens_field: Entity<NameField>,
    _poll: Option<Task<()>>,
    _stream: BrowserStream,
    _fields: [Subscription; 5],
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

impl Pane {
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
        let note_field = field(window, cx);
        let name_field = cx.new(|cx| NameField::bare("", window, cx));
        let opens_field = cx.new(|cx| NameField::bare("", window, cx));
        let changed = cx.subscribe(&query, |_, _, event: &NameEvent, cx| {
            if matches!(event, NameEvent::Changed(_)) {
                cx.notify();
            }
        });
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
        // Enter keeps the note for Approve or Refuse; Escape drops it.
        let noted = cx.subscribe_in(
            &note_field,
            window,
            |pane, _, event: &NameEvent, window, cx| match event {
                NameEvent::Cancel => {
                    pane.cancel_note(window, cx);
                }
                NameEvent::Save => {
                    pane.save_note_draft(cx);
                    pane.leave_field(window, cx);
                }
                NameEvent::Changed(_) => {
                    if pane.suppress_note_changes > 0 {
                        pane.suppress_note_changes -= 1;
                        cx.notify();
                        return;
                    }
                    if let Some(key) = pane.noting {
                        let text = pane.note_field.read(cx).value().to_owned();
                        if text.is_empty() {
                            pane.note_drafts.remove(&key);
                        } else {
                            let ids = pane.ids_for_card_key(key);
                            pane.note_drafts.insert(
                                key,
                                NoteDraft {
                                    ids,
                                    text,
                                    error: None,
                                },
                            );
                        }
                    }
                    cx.notify();
                }
            },
        );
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
                        cx.notify();
                    }
                },
            )
        };
        let named = new_field(&name_field, window, cx);
        let opened = new_field(&opens_field, window, cx);
        let stream = BrowserStream::start(connection.clone(), cx);
        let mut pane = Self {
            connection,
            visible,
            agents,
            model: None,
            read_at: None,
            drawn_ages: None,
            error: None,
            reading: false,
            again: false,
            writes: 0,
            reading_decided: false,
            shown: Shown::Agents,
            filter: model::Filter::All,
            query,
            selected: None,
            open_swarms: HashSet::new(),
            all_main: false,
            profile_name: None,
            menu: None,
            adding: None,
            add_field,
            add_error: None,
            add_drafts: HashMap::new(),
            add_pending: None,
            add_generation: 0,
            active_add_gen: 0,
            add_cancelled_gen: HashMap::new(),
            sending: None,
            notice: None,
            tab: requests::Tab::Waiting,
            agent_filter: None,
            decided_before: None,
            card: None,
            noting: None,
            note_field,
            note_drafts: HashMap::new(),
            note_generation: 0,
            note_cancelled_gen: HashMap::new(),
            decide_pending: None,
            suppress_add_changes: 0,
            suppress_note_changes: 0,
            suppress_browser_changes: 0,
            return_focus: None,
            dismissed: None,
            browsing: browsers::Browsing::default(),
            newest_due: true,
            reading_newest: false,
            name_field,
            opens_field,
            _poll: None,
            _stream: stream,
            _fields: [changed, added, noted, named, opened],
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
                    pane.read(cx);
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
        self.read(cx);
        self.ensure_polling(cx);
        cx.notify();
    }

    /// Tell the pane its profile's name, which can arrive after it was made.
    /// Says whether it changed.
    pub(super) fn place(&mut self, name: Option<&str>) -> bool {
        let name = name.map(str::to_owned);
        let changed = self.profile_name != name;
        self.profile_name = name;
        changed
    }

    /// Read the agents and waiting requests, unless the pane is hidden. A
    /// read asked for while one is under way follows it, so a change's
    /// result is never left behind an older read.
    fn read(&mut self, cx: &mut Context<Self>) {
        if !self.visible.get() {
            return;
        }
        if self.reading {
            self.again = true;
            return;
        }
        self.reading = true;
        let writes = self.writes;
        let connection = self.connection.clone();
        let shown = self.browsing.shown_id(self.shown == Shown::Browsers);
        let requested_detail = shown.is_some();
        let read = cx.background_executor().spawn(async move {
            let overview = connection.access_overview();
            let pending = connection.access_requests(Requests::Pending);
            // Browsers only add to the pane, so their own failure keeps the
            // last ones read.
            let browsers = connection.browsers(None).ok();
            // The poll never checks a browser: a check closes a sign-in
            // window first, so only the person's Save or check does that.
            let detail = shown.and_then(|id| connection.browser(&id).ok());
            (overview, pending, browsers, detail)
        });
        cx.spawn(async move |this, cx| {
            let (overview, pending, browsers, detail): Read = read.await;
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
                if pane.writes != writes {
                    // Read before a change's reply was applied: the read that
                    // follows the change shows the newer state.
                    pane.again = true;
                } else if pane.model.is_none() {
                    match (overview, pending) {
                        (Ok(overview), Ok(pending)) => {
                            changed = true;
                            let model = pane.model.get_or_insert_with(Default::default);
                            model.overview = overview;
                            model.overview_fresh = true;
                            model.pending = pending.items;
                            model.pending_fresh = true;
                            if let Some(browsers) = browsers {
                                let complete = !browsers.incomplete;
                                model.browsers = browsers;
                                model.browsers_read = complete;
                            } else {
                                model.browsers_read = false;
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
                            pane.prune_note_drafts(cx);
                        }
                        (Err(error), _) | (_, Err(error)) => {
                            changed |= replace(&mut pane.browsing.detail_fresh, false);
                            pane.error = Some(failure(error));
                        }
                    }
                } else {
                    let mut read_error: Option<Error> = None;
                    let overview_ok = overview.is_ok();
                    let pending_ok = pending.is_ok();
                    if let Some(model) = pane.model.as_mut() {
                        match overview {
                            Ok(overview) => {
                                changed |= replace(&mut model.overview, overview);
                                changed |= replace(&mut model.overview_fresh, true);
                            }
                            Err(error) => {
                                changed |= replace(&mut model.overview_fresh, false);
                                read_error = Some(error);
                            }
                        }
                        match pending {
                            Ok(pending) => {
                                changed |= replace(&mut model.pending, pending.items);
                                changed |= replace(&mut model.pending_fresh, true);
                            }
                            Err(error) => {
                                changed |= replace(&mut model.pending_fresh, false);
                                if read_error.is_none() {
                                    read_error = Some(error);
                                }
                            }
                        }
                        if let Some(browsers) = browsers {
                            let complete = !browsers.incomplete;
                            changed |= replace(&mut model.browsers, browsers);
                            changed |= replace(&mut model.browsers_read, complete);
                        } else {
                            changed |= replace(&mut model.browsers_read, false);
                        }
                    }
                    if detail.is_some() {
                        changed |= pane.browsing.read(detail);
                    } else if requested_detail || (!overview_ok && !pending_ok) {
                        changed |= replace(&mut pane.browsing.detail_fresh, false);
                    }
                    if overview_ok || pending_ok {
                        pane.read_at = Some(chrono::Local::now().format("%H:%M").to_string());
                    }
                    pane.error = read_error.map(failure);
                    pane.keep_new(cx);
                    pane.keep_browser();
                    if overview_ok {
                        pane.keep_selection(cx);
                    }
                    if pending_ok {
                        pane.prune_note_drafts(cx);
                    }
                }
                if std::mem::take(&mut pane.again) {
                    pane.read(cx);
                }
                pane.read_newest(cx);
                let now = chrono::Local::now().fixed_offset();
                // A read that lands while hidden is kept and drawn on show.
                if pane.visible.get()
                    && (changed
                        || small(pane) != before
                        || pane.drawn_ages
                            != Some(age_digest(pane.model.as_ref(), &pane.browsing, &now)))
                {
                    cx.notify();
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

    /// Read decided requests: the newest page, or the page older than
    /// `before`, added below those already read.
    fn read_decided(&mut self, before: Option<i64>, cx: &mut Context<Self>) {
        if self.reading_decided {
            return;
        }
        self.reading_decided = true;
        let connection = self.connection.clone();
        let read = cx
            .background_executor()
            .spawn(async move { connection.access_requests(Requests::All { before }) });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |pane, cx| {
                pane.reading_decided = false;
                match result {
                    Ok(page) => {
                        let model = pane.model.get_or_insert_with(Default::default);
                        let decided = page
                            .items
                            .into_iter()
                            .filter(|r| r.state != RequestState::Pending);
                        match (&mut model.decided, before) {
                            // A request decided here may already lead the list.
                            (Some(read), Some(_)) => {
                                let mut next_placeholder =
                                    read.iter().map(|r| r.id).min().unwrap_or(0).min(0);
                                let older: Vec<Request> = decided
                                    .filter_map(|mut r| {
                                        if r.id <= 0 {
                                            next_placeholder = next_placeholder.saturating_sub(1);
                                            r.id = next_placeholder;
                                            Some(r)
                                        } else if read.iter().all(|shown| shown.id != r.id) {
                                            Some(r)
                                        } else {
                                            None
                                        }
                                    })
                                    .collect();
                                read.extend(older);
                            }
                            (read, _) => *read = Some(decided.collect()),
                        }
                        pane.decided_before = page.next_before_id.filter(|_| page.has_more);
                    }
                    Err(error) => pane.error = Some(failure(error)),
                }
                if pane.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Keep the chosen agent while it is listed; otherwise choose the first
    /// one the list shows.
    fn keep_selection(&mut self, cx: &mut Context<Self>) {
        let Some(model) = &self.model else { return };
        if self
            .selected
            .as_ref()
            .is_some_and(|name| model.agent(name).is_some())
        {
            return;
        }
        let groups = model::groups(&model.overview, model::Filter::All);
        // Main agents in the list's own order, those asking first.
        let (main, _) = model::by_attention(&groups.main, &model.pending, |name| {
            self.agents.get(name).online
        });
        self.newest_due = true;
        self.selected = groups
            .orchestrators
            .iter()
            .chain(&groups.coordinators)
            .chain(&main)
            .chain(&groups.reviewers)
            .chain(groups.swarms.iter().flat_map(|swarm| &swarm.members))
            .next()
            .map(|agent| agent.name.clone());
        self.adding = None;
        self.active_add_gen = 0;
        self.add_error = None;
        if self.shown == Shown::Agents {
            self.restore_add_draft_for_agent(cx);
        }
    }

    /// Send `change` to Backbone from the control `key`, unless another
    /// change is under way, then show what Backbone returned and read again.
    fn send(&mut self, key: String, change: Change, cx: &mut Context<Self>) {
        if self.sending.is_some() {
            return;
        }
        self.sending = Some(key);
        self.notice = None;
        self.menu = None;
        let connection = self.connection.clone();
        let sent = cx.background_executor().spawn(async move {
            match change {
                Change::Grant(name, grant) => connection.grant(&name, &grant).map(Applied::Access),
                Change::Revoke(name, grant) => {
                    connection.revoke(&name, &grant).map(Applied::Access)
                }
                Change::Mode(name, mode) => connection.set_mode(&name, mode).map(Applied::Access),
                Change::Place(name, role, superior) => connection
                    .place(&name, role, superior.as_deref())
                    .map(Applied::Placed),
                Change::GitHub(name, mode) => connection
                    .set_agent_github(&name, mode)
                    .map(|github| Applied::GitHub(name, github)),
                Change::Decide(ids, approve, note) => {
                    let mut decided = Vec::new();
                    for id in ids {
                        let reply = if approve {
                            connection.approve(id, &note)
                        } else {
                            connection.refuse(id, &note)
                        };
                        // What was decided before a refusal stays decided;
                        // the read that follows shows the rest still waiting.
                        match reply {
                            Ok(request) => decided.push(request),
                            Err(failure) if decided.is_empty() => return Err(failure),
                            Err(failure) => return Ok(Applied::Decided(decided, Some(failure))),
                        }
                    }
                    Ok(Applied::Decided(decided, None))
                }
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
                    BrowserChange::Policies(id, policies) => connection
                        .set_browser_policies(&id, &policies)
                        .map(|detail| Applied::Browser(Box::new(detail))),
                    BrowserChange::TakeBack(id) => connection
                        .take_back_browser(&id)
                        .map(|()| Applied::Released(id, false)),
                    BrowserChange::Delete(id) => connection
                        .delete_browser(&id)
                        .map(|()| Applied::Released(id, true)),
                    BrowserChange::Ceiling(name, ceiling) => {
                        connection.set_ceiling(&name, &ceiling).map(Applied::Access)
                    }
                },
            }
        });
        cx.spawn(async move |this, cx| {
            let result = sent.await;
            let _ = this.update(cx, |pane, cx| {
                let key = pane.sending.take().unwrap_or_default();
                let pending_draft = matches!(
                    key.as_str(),
                    "access-browser-create"
                        | "access-browser-save"
                        | "access-browser-cancel"
                        | "access-browser-window"
                )
                .then(|| pane.browsing.pending_browser_draft.take())
                .flatten();
                // A browser cancelled that is gone already is as good as
                // deleted.
                let result = match result {
                    Err(Failure::Refused { code, .. })
                        if key == "access-browser-cancel" && code == "not_found" =>
                    {
                        let gone = pane
                            .browsing
                            .new
                            .as_ref()
                            .filter(|new| Some(new.draft_id) == pending_draft)
                            .and_then(|new| new.id.clone());
                        Ok(Applied::Released(gone.unwrap_or_default(), true))
                    }
                    other => other,
                };
                if result.is_ok() {
                    pane.writes += 1;
                }
                if key == "access-add" {
                    let pending = pane.add_pending.take();
                    match result {
                        Ok(Applied::Access(reply)) => {
                            if let Some(AddPending {
                                agent,
                                adding: sent_adding,
                                sent_value,
                                submit_gen,
                                ..
                            }) = pending
                            {
                                let (is_repo, sent_access) = match sent_adding {
                                    Adding::Repository(access) => (true, access),
                                    Adding::Folder(access) => (false, access),
                                };
                                let cancelled = pane
                                    .add_cancelled_gen
                                    .get(&(agent.clone(), is_repo))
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
                                        pane.add_drafts.remove(&(agent, is_repo));
                                    } else if pane
                                        .add_drafts
                                        .get(&(agent.clone(), is_repo))
                                        .is_some_and(|draft| {
                                            draft.generation == submit_gen
                                                && draft.access == sent_access
                                                && draft.text.trim() == sent_value
                                        })
                                    {
                                        pane.add_drafts.remove(&(agent, is_repo));
                                    }
                                }
                            }
                            pane.notice = pane
                                .model
                                .as_mut()
                                .and_then(|model| settle(model, Ok(Applied::Access(reply))));
                        }
                        Err(failure) => {
                            let message = refusal(failure);
                            if let Some(AddPending {
                                agent,
                                adding: sent_adding,
                                sent_value,
                                raw_value,
                                submit_gen,
                            }) = pending
                            {
                                let (is_repo, sent_access) = match sent_adding {
                                    Adding::Repository(access) => (true, access),
                                    Adding::Folder(access) => (false, access),
                                };
                                let cancelled = pane
                                    .add_cancelled_gen
                                    .get(&(agent.clone(), is_repo))
                                    .is_some_and(|&cancel_gen| cancel_gen > submit_gen);
                                let active_same_slot = pane.shown == Shown::Agents
                                    && pane.selected.as_deref() == Some(agent.as_str())
                                    && pane.adding.is_some_and(|a| {
                                        matches!(a, Adding::Repository(_)) == is_repo
                                    });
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
                                            (agent, is_repo),
                                            AddDraft {
                                                access: sent_access,
                                                text: current_text,
                                                error: Some(message),
                                                generation: submit_gen,
                                            },
                                        );
                                        pane.notice = None;
                                    } else {
                                        pane.notice = Some(Notice {
                                            text: message,
                                            refused: true,
                                        });
                                    }
                                } else {
                                    let preserved =
                                        match pane.add_drafts.get(&(agent.clone(), is_repo)) {
                                            None => Some(raw_value),
                                            Some(draft)
                                                if draft.generation == submit_gen
                                                    && draft.access == sent_access
                                                    && draft.text.trim() == sent_value =>
                                            {
                                                Some(draft.text.clone())
                                            }
                                            Some(_) => None,
                                        };
                                    if let Some(kept_raw) = preserved {
                                        pane.add_drafts.insert(
                                            (agent, is_repo),
                                            AddDraft {
                                                access: sent_access,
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
                            pane.notice =
                                pane.model.as_mut().and_then(|model| settle(model, other));
                        }
                    }
                    pane.read(cx);
                    if pane.visible.get() {
                        cx.notify();
                    }
                    return;
                }
                if let Some(card_key) = key
                    .strip_prefix("access-decide-")
                    .and_then(|id| id.parse::<i64>().ok())
                {
                    let (sent_ids, user_note, submit_gen) = pane
                        .decide_pending
                        .take()
                        .filter(|pending| pending.card_key == card_key)
                        .map(|pending| (pending.sent_ids, pending.user_note, pending.submit_gen))
                        .unwrap_or_else(|| (vec![card_key], None, 0));
                    match result {
                        Ok(Applied::Decided(replies, None)) => {
                            pane.notice = pane.model.as_mut().and_then(|model| {
                                settle(model, Ok(Applied::Decided(replies, None)))
                            });
                            let remaining_on_card = pane.model.as_ref().is_some_and(|model| {
                                model::card_order(&model.pending, None).iter().any(|ids| {
                                    model::card_key(ids) == card_key
                                        || sent_ids.iter().any(|id| ids.contains(id))
                                        || pane.note_drafts.get(&card_key).is_some_and(|draft| {
                                            draft.ids.iter().any(|id| ids.contains(id))
                                        })
                                })
                            });
                            if !remaining_on_card {
                                pane.note_drafts.remove(&card_key);
                                if pane.noting == Some(card_key) {
                                    pane.noting = None;
                                    pane.note_field.update(cx, |field, cx| field.clear(cx));
                                }
                            } else if let Some(draft) = pane.note_drafts.get_mut(&card_key) {
                                draft.error = None;
                                if draft.text.is_empty() {
                                    pane.note_drafts.remove(&card_key);
                                }
                            }
                            pane.prune_note_drafts(cx);
                        }
                        Ok(Applied::Decided(replies, Some(failure))) => {
                            if let Some(model) = pane.model.as_mut() {
                                for reply in replies {
                                    model.apply_decided(reply);
                                }
                            }
                            pane.record_decide_failure(
                                card_key,
                                sent_ids,
                                user_note,
                                submit_gen,
                                refusal(failure),
                                cx,
                            );
                        }
                        Err(failure) => {
                            pane.record_decide_failure(
                                card_key,
                                sent_ids,
                                user_note,
                                submit_gen,
                                refusal(failure),
                                cx,
                            );
                        }
                        other => {
                            pane.notice =
                                pane.model.as_mut().and_then(|model| settle(model, other));
                        }
                    }
                    pane.read(cx);
                    if pane.visible.get() {
                        cx.notify();
                    }
                    return;
                }
                if key.starts_with("access-browser-user-add-") {
                    let pending = pane.browsing.pending_browser_user.take();
                    match result {
                        Ok(Applied::Access(reply)) => {
                            if let Some((browser_id, _)) = pending {
                                pane.browsing.user_add_error.remove(&browser_id);
                            }
                            pane.notice = pane
                                .model
                                .as_mut()
                                .and_then(|model| settle(model, Ok(Applied::Access(reply))));
                        }
                        Err(failure) => {
                            let message = refusal(failure);
                            if let Some((browser_id, agent_name)) = pending {
                                let inline = pane.shown == Shown::Browsers
                                    && pane.browsing.new.is_none()
                                    && pane.browsing.chosen.as_deref() == Some(browser_id.as_str());
                                pane.browsing
                                    .user_add_error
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
                            pane.notice =
                                pane.model.as_mut().and_then(|model| settle(model, other));
                        }
                    }
                    pane.read(cx);
                    if pane.visible.get() {
                        cx.notify();
                    }
                    return;
                }
                if key.starts_with("access-browser-giver-add-") {
                    let pending = pane.browsing.pending_browser_giver.take();
                    match result {
                        Ok(Applied::Access(reply)) => {
                            if let Some((browser_id, _)) = pending {
                                pane.browsing.giver_add_error.remove(&browser_id);
                            }
                            pane.notice = pane
                                .model
                                .as_mut()
                                .and_then(|model| settle(model, Ok(Applied::Access(reply))));
                        }
                        Err(failure) => {
                            let message = refusal(failure);
                            if let Some((browser_id, agent_name)) = pending {
                                let inline = pane.shown == Shown::Browsers
                                    && pane.browsing.new.is_none()
                                    && pane.browsing.chosen.as_deref() == Some(browser_id.as_str());
                                pane.browsing
                                    .giver_add_error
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
                            pane.notice =
                                pane.model.as_mut().and_then(|model| settle(model, other));
                        }
                    }
                    pane.read(cx);
                    if pane.visible.get() {
                        cx.notify();
                    }
                    return;
                }
                let deleted_id = (key == "access-browser-delete")
                    .then(|| pane.browsing.pending_browser_delete.take())
                    .flatten();
                // A browser's reply is shown in the browsers view itself.
                let unsettled = match result {
                    Ok(Applied::Browser(detail)) => {
                        pane.browsed(&key, *detail, pending_draft, cx);
                        None
                    }
                    Ok(Applied::Released(id, deleted)) => {
                        pane.released(&id, deleted, pending_draft, cx);
                        None
                    }
                    Err(failure) if key == "access-browser-delete" => {
                        let message = refusal(failure);
                        if let Some(deleted_id) = deleted_id {
                            if let Some(slot) = pane.browsing.deleting.get_mut(&deleted_id) {
                                *slot = Some(message.clone());
                            }
                            let inline = pane.shown == Shown::Browsers
                                && pane.browsing.new.is_none()
                                && pane.browsing.chosen.as_deref() == Some(deleted_id.as_str())
                                && pane.browsing.deleting.contains_key(&deleted_id);
                            if inline {
                                None
                            } else {
                                Some(Err(Failure::Refused {
                                    code: String::new(),
                                    message,
                                }))
                            }
                        } else {
                            Some(Err(Failure::Refused {
                                code: String::new(),
                                message,
                            }))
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
                pane.notice = match (unsettled, pane.model.as_mut()) {
                    (Some(result), Some(model)) => settle(model, result),
                    _ => None,
                };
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

    /// Programmatically set `note_field` without letting its async `Changed`
    /// event clear a restored inline error.
    fn set_note_field(&mut self, text: &str, cx: &mut Context<Self>) {
        self.suppress_note_changes += 1;
        self.note_field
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

    /// Save the currently open add-repository/folder draft under `(agent, is_repo)`.
    fn save_add_draft(&mut self, cx: &gpui::App) {
        let (Some(adding), Some(agent)) = (self.adding, self.selected.clone()) else {
            return;
        };
        let (is_repo, access) = match adding {
            Adding::Repository(access) => (true, access),
            Adding::Folder(access) => (false, access),
        };
        let text = self.add_field.read(cx).value().to_owned();
        if !text.is_empty() || self.add_error.is_some() {
            if self.active_add_gen == 0 {
                self.active_add_gen = self.next_add_generation();
            }
            self.add_drafts.insert(
                (agent, is_repo),
                AddDraft {
                    access,
                    text,
                    error: self.add_error.clone(),
                    generation: self.active_add_gen,
                },
            );
        } else {
            self.add_drafts.remove(&(agent, is_repo));
        }
    }

    /// Restore any saved add-repository/folder draft for the selected agent,
    /// preferring a draft with an inline error so failed submissions reappear
    /// immediately on return.
    fn restore_add_draft_for_agent(&mut self, cx: &mut Context<Self>) {
        let Some(agent) = self.selected.clone() else {
            return;
        };
        let repo = self.add_drafts.get(&(agent.clone(), true)).cloned();
        let folder = self.add_drafts.get(&(agent, false)).cloned();
        let chosen = match (repo, folder) {
            (Some(r), Some(f)) => {
                if f.error.is_some() && r.error.is_none() {
                    Some((false, f))
                } else {
                    Some((true, r))
                }
            }
            (Some(r), None) => Some((true, r)),
            (None, Some(f)) => Some((false, f)),
            (None, None) => None,
        };
        if let Some((is_repo, draft)) = chosen {
            self.adding = Some(if is_repo {
                Adding::Repository(draft.access)
            } else {
                Adding::Folder(draft.access)
            });
            self.active_add_gen = draft.generation;
            self.set_add_field(&draft.text, cx);
            self.add_error = draft.error;
        }
    }

    fn next_add_generation(&mut self) -> u64 {
        self.add_generation = self.add_generation.wrapping_add(1);
        self.add_generation
    }

    fn next_note_generation(&mut self) -> u64 {
        self.note_generation = self.note_generation.wrapping_add(1);
        self.note_generation
    }

    /// Explicitly drop the currently open add-repository/folder draft.
    fn cancel_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let (Some(adding), Some(agent)) = (self.adding.take(), self.selected.clone()) {
            let is_repo = matches!(adding, Adding::Repository(_));
            let cancel_gen = self.next_add_generation();
            self.add_cancelled_gen
                .insert((agent.clone(), is_repo), cancel_gen);
            self.add_drafts.remove(&(agent, is_repo));
        }
        self.active_add_gen = 0;
        self.add_error = None;
        self.add_field.update(cx, |field, cx| field.clear(cx));
        self.leave_field(window, cx);
    }

    fn ids_for_card_key(&self, key: i64) -> Vec<i64> {
        let Some(model) = &self.model else {
            return vec![key];
        };
        model::card_order(&model.pending, None)
            .into_iter()
            .find(|ids| model::card_key(ids) == key)
            .unwrap_or_else(|| vec![key])
    }

    /// Save the currently open request note draft under its card key.
    fn save_note_draft(&mut self, cx: &gpui::App) {
        let Some(key) = self.noting else { return };
        let text = self.note_field.read(cx).value().to_owned();
        let existing_err = self.note_drafts.get(&key).and_then(|d| d.error.clone());
        let ids = self.ids_for_card_key(key);
        if !text.is_empty() || existing_err.is_some() {
            self.note_drafts.insert(
                key,
                NoteDraft {
                    ids,
                    text,
                    error: existing_err,
                },
            );
        } else {
            self.note_drafts.remove(&key);
        }
    }

    /// Record a failed or partially failed request decision, migrating the
    /// target card key if any surviving request ID moved to a new oldest ID,
    /// without overwriting a newer or separately saved note draft or
    /// resurrecting a deliberately cancelled note.
    fn record_decide_failure(
        &mut self,
        card_key: i64,
        sent_ids: Vec<i64>,
        user_note: Option<String>,
        submit_gen: u64,
        message: String,
        cx: &mut Context<Self>,
    ) {
        let cancelled = sent_ids.iter().any(|id| {
            self.note_cancelled_gen
                .get(id)
                .is_some_and(|&g| g > submit_gen)
        });
        let current_cards = self
            .model
            .as_ref()
            .map(|m| model::card_order(&m.pending, None))
            .unwrap_or_default();
        let matched = current_cards.iter().find(|ids| {
            model::card_key(ids) == card_key || sent_ids.iter().any(|id| ids.contains(id))
        });
        let (target_key, target_ids) = match matched {
            Some(ids) => (model::card_key(ids), ids.clone()),
            None => (card_key, sent_ids),
        };
        let existing = self.note_drafts.get(&target_key).cloned().or_else(|| {
            (target_key != card_key)
                .then(|| self.note_drafts.get(&card_key).cloned())
                .flatten()
        });
        if self.noting == Some(card_key) && target_key != card_key {
            self.noting = Some(target_key);
        }
        if self.card == Some(card_key) && target_key != card_key {
            self.card = Some(target_key);
        }
        if target_key != card_key {
            self.note_drafts.remove(&card_key);
        }
        let mut attached_inline = true;
        if self.noting == Some(target_key) {
            let live_text = self.note_field.read(cx).value().to_owned();
            if (cancelled && !live_text.is_empty())
                || matches!(&user_note, Some(sent) if live_text != *sent)
            {
                if let Some(mut draft) = existing {
                    draft.ids = target_ids;
                    draft.text = live_text;
                    self.note_drafts.insert(target_key, draft);
                }
                attached_inline = false;
            } else {
                self.note_drafts.insert(
                    target_key,
                    NoteDraft {
                        ids: target_ids,
                        text: live_text,
                        error: Some(message.clone()),
                    },
                );
            }
        } else if let Some(mut draft) = existing {
            draft.ids = target_ids;
            if (cancelled && !draft.text.is_empty())
                || matches!(&user_note, Some(sent) if draft.text != *sent)
            {
                self.note_drafts.insert(target_key, draft);
                attached_inline = false;
            } else {
                draft.error = Some(message.clone());
                self.note_drafts.insert(target_key, draft);
            }
        } else {
            self.note_drafts.insert(
                target_key,
                NoteDraft {
                    ids: target_ids,
                    text: if cancelled {
                        String::new()
                    } else {
                        user_note.unwrap_or_default()
                    },
                    error: Some(message.clone()),
                },
            );
        }
        self.prune_note_drafts(cx);
        let inline = attached_inline
            && self.shown == Shown::Requests
            && self.tab == requests::Tab::Waiting
            && self
                .card_order()
                .iter()
                .any(|ids| model::card_key(ids) == target_key);
        if inline {
            self.notice = None;
        } else {
            self.notice = Some(Notice {
                text: message,
                refused: true,
            });
        }
    }

    /// Migrate saved note drafts when a grouped card's oldest ID shifts, and
    /// drop entries whose request IDs are all gone from `model.pending`.
    fn prune_note_drafts(&mut self, cx: &mut Context<Self>) {
        let Some(model) = &self.model else { return };
        let current_cards = model::card_order(&model.pending, None);
        let previous = std::mem::take(&mut self.note_drafts);
        let mut migrated: HashMap<i64, NoteDraft> = HashMap::with_capacity(previous.len());
        for (old_key, mut draft) in previous {
            let matched = current_cards
                .iter()
                .find(|ids| model::card_key(ids) == old_key)
                .or_else(|| {
                    current_cards.iter().find(|ids| {
                        ids.contains(&old_key) || draft.ids.iter().any(|id| ids.contains(id))
                    })
                });
            if let Some(card_ids) = matched {
                let new_key = model::card_key(card_ids);
                draft.ids = card_ids.clone();
                if self.noting == Some(old_key) {
                    self.noting = Some(new_key);
                }
                if self.card == Some(old_key) {
                    self.card = Some(new_key);
                }
                migrated
                    .entry(new_key)
                    .and_modify(|existing| {
                        if existing.text.is_empty() && !draft.text.is_empty() {
                            existing.text = draft.text.clone();
                        }
                        if existing.error.is_none() && draft.error.is_some() {
                            existing.error = draft.error.clone();
                        }
                    })
                    .or_insert(draft);
            } else if self.noting == Some(old_key) {
                self.noting = None;
                self.note_field.update(cx, |field, cx| field.clear(cx));
            }
        }
        self.note_drafts = migrated;
        if let Some(open_key) = self.noting
            && !current_cards
                .iter()
                .any(|ids| model::card_key(ids) == open_key)
        {
            self.noting = None;
            self.note_field.update(cx, |field, cx| field.clear(cx));
        }
    }

    /// Restore an open note field on Requests -> Waiting when returning to a
    /// visible card with non-empty saved user text. Error-only entries render
    /// inline without opening a note input.
    fn restore_note_draft(&mut self, cx: &mut Context<Self>) {
        if self.noting.is_some()
            || self.shown != Shown::Requests
            || self.tab != requests::Tab::Waiting
        {
            return;
        }
        let visible: Vec<i64> = self
            .card_order()
            .iter()
            .map(|ids| model::card_key(ids))
            .collect();
        let chosen = visible
            .iter()
            .copied()
            .find(|key| {
                self.note_drafts
                    .get(key)
                    .is_some_and(|d| !d.text.is_empty() && d.error.is_some())
            })
            .or_else(|| {
                visible.iter().copied().find(|key| {
                    self.note_drafts
                        .get(key)
                        .is_some_and(|d| !d.text.is_empty())
                })
            });
        if let Some(key) = chosen
            && let Some(text) = self.note_drafts.get(&key).map(|d| d.text.clone())
        {
            self.noting = Some(key);
            self.set_note_field(&text, cx);
        }
    }

    /// Explicitly drop the currently open request note draft.
    fn cancel_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = self.noting.take() {
            let cancel_gen = self.next_note_generation();
            let mut ids = self.ids_for_card_key(key);
            if let Some(draft) = self.note_drafts.remove(&key) {
                ids.extend(draft.ids);
            }
            ids.push(key);
            for id in ids {
                self.note_cancelled_gen.insert(id, cancel_gen);
            }
        }
        self.note_field.update(cx, |field, cx| field.clear(cx));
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
        if let Some((model, agent)) = self
            .model
            .as_ref()
            .and_then(|model| model.agent(&name).map(|agent| (model, agent)))
        {
            let local_error: Option<&'static str> = if agent
                .grants
                .iter()
                .any(|grant| matches!(grant, Grant::Unknown))
            {
                Some("This version can't change this.")
            } else {
                match adding {
                    Adding::Repository(_) => {
                        let readonly = agent.reach == Reach::Unknown
                            || agent.grants.iter().any(|grant| {
                                matches!(
                                    grant,
                                    Grant::Repository {
                                        repo,
                                        access: Access::Unknown,
                                    } if repo.eq_ignore_ascii_case(&value)
                                )
                            })
                            || model::github_rows(agent).iter().any(|row| {
                                row.repo.eq_ignore_ascii_case(&value)
                                    && (row.access == Access::Unknown
                                        || row.source == Source::Unknown)
                            });
                        readonly.then_some("This version can't change this.")
                    }
                    Adding::Folder(_) => {
                        let agent_id = agent
                            .machine
                            .as_ref()
                            .map(|m| m.id.trim())
                            .filter(|s| !s.is_empty());
                        let mut has_matching_unknown = false;
                        let mut has_unproven_different = false;
                        for grant in &agent.grants {
                            let Grant::Folder {
                                path,
                                machine,
                                access: Access::Unknown,
                                ..
                            } = grant
                            else {
                                continue;
                            };
                            if path != &value {
                                continue;
                            }
                            has_matching_unknown = true;
                            let grant_id =
                                machine.as_deref().map(str::trim).filter(|s| !s.is_empty());
                            let proven_different_machine = model.overview_fresh
                                && matches!((grant_id, agent_id), (Some(g), Some(a)) if g != a);
                            if !proven_different_machine {
                                has_unproven_different = true;
                            }
                        }
                        if has_matching_unknown && !model.overview_fresh {
                            Some("Waiting for a fresh read.")
                        } else if has_unproven_different {
                            Some("This version can't change this.")
                        } else {
                            None
                        }
                    }
                }
            };
            if let Some(message) = local_error {
                self.add_error = Some(message.into());
                self.save_add_draft(cx);
                cx.notify();
                return false;
            }
        }
        let grant = match adding {
            Adding::Repository(access) => Grant::Repository {
                repo: value.clone(),
                access,
            },
            Adding::Folder(access) => Grant::Folder {
                machine: None,
                machine_name: None,
                path: value.clone(),
                access,
            },
        };
        self.add_error = None;
        let submit_gen = self.next_add_generation();
        self.active_add_gen = submit_gen;
        self.save_add_draft(cx);
        self.add_pending = Some(AddPending {
            agent: name.clone(),
            adding,
            sent_value: value,
            raw_value,
            submit_gen,
        });
        self.send("access-add".into(), Change::Grant(name, grant), cx);
        true
    }

    /// Open the add field for `adding`, or change the access it will add.
    fn start_add(&mut self, adding: Adding, window: &mut Window, cx: &mut Context<Self>) {
        let same_kind = matches!(
            (self.adding, adding),
            (Some(Adding::Repository(_)), Adding::Repository(_))
                | (Some(Adding::Folder(_)), Adding::Folder(_))
        );
        if same_kind {
            self.add_error = None;
            self.adding = Some(adding);
            if self.active_add_gen == 0 {
                self.active_add_gen = self.next_add_generation();
            }
            self.save_add_draft(cx);
        } else {
            self.save_add_draft(cx);
            let is_repo = matches!(adding, Adding::Repository(_));
            if let Some(agent) = self.selected.clone()
                && let Some(draft) = self.add_drafts.get(&(agent, is_repo)).cloned()
            {
                self.adding = Some(if is_repo {
                    Adding::Repository(draft.access)
                } else {
                    Adding::Folder(draft.access)
                });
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
        window.focus(&field, cx);
        cx.notify();
    }

    /// Whether one of the pane's own fields has keyboard focus.
    fn in_field(&self, window: &Window, cx: &gpui::App) -> bool {
        [
            &self.add_field,
            &self.note_field,
            &self.name_field,
            &self.opens_field,
        ]
        .iter()
        .any(|field| field.read(cx).focus.is_focused(window))
    }

    /// Give focus back to what had it before a field took it. It is kept,
    /// as a kept note can be clicked into again without passing through
    /// [`Self::enter_field`].
    fn leave_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_field(window, cx)
            && let Some(focus) = self.return_focus.clone()
        {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    /// Show one of the pane's views, saving any open drafts before switching;
    /// the view already shown is drawn again with what changed.
    fn show(&mut self, shown: Shown, window: &mut Window, cx: &mut Context<Self>) {
        self.save_add_draft(cx);
        self.save_note_draft(cx);
        self.shown = shown;
        self.menu = None;
        self.noting = None;
        self.adding = None;
        self.active_add_gen = 0;
        self.add_error = None;
        match shown {
            Shown::Agents => self.restore_add_draft_for_agent(cx),
            Shown::Requests => self.restore_note_draft(cx),
            Shown::Browsers => {}
        }
        self.leave_field(window, cx);
        self.read(cx);
    }

    /// Keys while the pane is selected: Escape closes what is open or returns
    /// from the requests to the agents; in the requests, ↑↓ move between
    /// cards and a, r and n approve, refuse and open a note. Returns whether
    /// the key was one of them.
    pub(super) fn key(
        &mut self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if key.modifiers.modified() {
            return false;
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
            if self.menu.take().is_some() {
                cx.notify();
                return true;
            }
            if self.adding.is_some() {
                self.cancel_add(window, cx);
                return true;
            }
            if self.noting.is_some() {
                self.cancel_note(window, cx);
                return true;
            }
            match self.shown {
                Shown::Agents => return false,
                Shown::Browsers if self.browsing.new.is_some() => self.escape_new(window, cx),
                Shown::Requests | Shown::Browsers => {
                    self.show(Shown::Agents, window, cx);
                }
            }
            cx.notify();
            return true;
        }
        let typing = self.query.read(cx).focus.is_focused(window)
            || (self.adding.is_some() && self.add_field.read(cx).focus.is_focused(window))
            || (self.noting.is_some() && self.note_field.read(cx).focus.is_focused(window));
        if typing || self.shown != Shown::Requests || self.tab != requests::Tab::Waiting {
            return false;
        }
        let cards = self.card_order();
        let at = self
            .card
            .and_then(|card| cards.iter().position(|ids| model::card_key(ids) == card));
        match key.key.as_str() {
            "down" | "up" => {
                let next = match (at, key.key.as_str()) {
                    (None, _) => 0,
                    (Some(at), "down") => (at + 1).min(cards.len().saturating_sub(1)),
                    (Some(at), _) => at.saturating_sub(1),
                };
                self.card = cards.get(next).map(|ids| model::card_key(ids));
            }
            "a" | "r" => {
                let Some(ids) = at.and_then(|at| cards.get(at)).cloned() else {
                    return false;
                };
                if self.card_unreadable(&ids) {
                    return false;
                }
                self.decide(ids, key.key == "a", window, cx);
            }
            "n" => {
                let Some(ids) = at.and_then(|at| cards.get(at)) else {
                    return false;
                };
                if self.card_unreadable(ids) {
                    return false;
                }
                self.open_note(model::card_key(ids), window, cx);
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// Whether `ids` fails to verify against fresh, actionable pending
    /// requests: true if the model is unread, the pending list is stale,
    /// `ids` is empty, or any ID is non-positive, missing from
    /// `model.pending`, or not actionable.
    fn card_unreadable(&self, ids: &[i64]) -> bool {
        let Some(model) = &self.model else {
            return true;
        };
        !model.pending_fresh
            || ids.is_empty()
            || ids.iter().any(|id| {
                *id <= 0
                    || !model
                        .pending
                        .iter()
                        .any(|r| r.id == *id && model::request_actionable(r))
            })
    }

    /// The waiting requests the requests view lists, for its agent filter.
    fn listed_pending(&self) -> Vec<&Request> {
        self.model
            .iter()
            .flat_map(|model| &model.pending)
            .filter(|r| self.agent_filter.as_ref().is_none_or(|a| &r.agent == a))
            .collect()
    }

    /// The waiting cards in the order they are drawn, each by its requests'
    /// IDs.
    fn card_order(&self) -> Vec<Vec<i64>> {
        let pending = self.model.as_ref().map(|m| &m.pending[..]).unwrap_or(&[]);
        model::card_order(pending, self.agent_filter.as_deref())
    }

    /// Approve or refuse a card's requests, with its open or saved note.
    fn decide(
        &mut self,
        ids: Vec<i64>,
        approve: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_field(window, cx);
        let first = model::card_key(&ids);
        let (note, user_note) = if self.noting == Some(first) {
            let raw = self.note_field.read(cx).value().to_owned();
            let trimmed = raw.trim().to_owned();
            (trimmed, (!raw.is_empty()).then_some(raw))
        } else {
            let raw = self
                .note_drafts
                .get(&first)
                .map(|d| d.text.clone())
                .unwrap_or_default();
            let trimmed = raw.trim().to_owned();
            (trimmed, (!raw.is_empty()).then_some(raw))
        };
        self.decide_with(ids, approve, note, user_note, cx);
    }

    fn decide_with(
        &mut self,
        ids: Vec<i64>,
        approve: bool,
        note: String,
        user_note: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.sending.is_some() || self.card_unreadable(&ids) {
            return;
        }
        let first = model::card_key(&ids);
        self.card = Some(first);
        if let Some(draft) = self.note_drafts.get_mut(&first) {
            draft.error = None;
            draft.ids = ids.clone();
            if draft.text.is_empty() {
                self.note_drafts.remove(&first);
            }
        }
        let submit_gen = self.next_note_generation();
        self.decide_pending = Some(DecidePending {
            card_key: first,
            sent_ids: ids.clone(),
            user_note,
            submit_gen,
        });
        self.send(
            format!("access-decide-{first}"),
            Change::Decide(ids, approve, note),
            cx,
        );
    }

    /// Open the note under the card whose first request is `first`.
    fn open_note(&mut self, first: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.noting != Some(first) {
            self.save_note_draft(cx);
            let saved = self
                .note_drafts
                .get(&first)
                .map(|d| d.text.clone())
                .unwrap_or_default();
            self.set_note_field(&saved, cx);
        }
        self.noting = Some(first);
        self.card = Some(first);
        let field = self.note_field.read(cx).focus.clone();
        self.enter_field(field, window, cx);
    }

    /// "live from Agent Backbone · read 10:31", once something was read.
    fn live_note(&self) -> Option<Div> {
        let at = self.read_at.as_deref()?;
        Some(ui::live_read_note(at).flex_shrink_0())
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
            .child(ui::icon("triangle-alert", t.size.icon - 1.0, tint).mt(px(t.space.s4)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .py(px(t.space.s2))
                    .child(notice.text.clone()),
            )
            .child(
                ui::icon_button("access-notice-dismiss", "x").on_click(cx.listener(
                    |pane, _, _, cx| {
                        pane.notice = None;
                        cx.notify();
                    },
                )),
            ),
        )
    }
}

/// Put `value` in `slot`, saying whether it differs from what was there.
fn replace<T: PartialEq>(slot: &mut T, value: T) -> bool {
    let changed = *slot != value;
    *slot = value;
    changed
}

/// A digest of the labels the pane draws from the time now: a request's
/// "asked 12 minutes ago" and the oldest wait, a browser's last use and
/// what asks for it, and a session's "today" or "yesterday". A poll that
/// changes no record still draws when one of them changed.
fn age_digest(
    model: Option<&model::Model>,
    browsing: &browsers::Browsing,
    now: &chrono::DateTime<chrono::FixedOffset>,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut digest = std::hash::DefaultHasher::new();
    if let Some(model) = model {
        for request in &model.pending {
            model::asked(request, now, false).hash(&mut digest);
        }
        model::oldest_wait(&model.pending, now).hash(&mut digest);
        for session in model.newest.values() {
            browsers::last_used(session, now).hash(&mut digest);
        }
    }
    if let Some(detail) = &browsing.detail {
        for ask in &detail.requests {
            model::time(&ask.requested_at, now)
                .map(|at| model::age(&at, now))
                .hash(&mut digest);
        }
        for session in detail.recent.iter().chain(&browsing.older) {
            browsers::when(&session.started_at, now).hash(&mut digest);
        }
    }
    digest.finish()
}

/// Apply a change's result to `model` as Backbone returned it, and say what
/// Backbone warned of or why it refused. A refusal changes nothing, so the
/// controls keep what Backbone holds.
fn settle(model: &mut model::Model, result: Result<Applied, Failure>) -> Option<Notice> {
    let refused = |failure| Notice {
        text: refusal(failure),
        refused: true,
    };
    let warning = match result {
        Err(failure) => return Some(refused(failure)),
        Ok(Applied::Access(reply)) => {
            let warning = reply.warning.clone();
            model.apply_access(reply);
            warning
        }
        Ok(Applied::Placed(reply)) => {
            model.apply_placed(reply);
            None
        }
        Ok(Applied::GitHub(name, reply)) => {
            model.apply_github(&name, reply);
            None
        }
        Ok(Applied::Browser(_) | Applied::Released(..)) => None,
        Ok(Applied::Decided(replies, failure)) => {
            let warning = replies.iter().find_map(|r| r.warning.clone());
            for reply in replies {
                model.apply_decided(reply);
            }
            if let Some(failure) = failure {
                return Some(refused(failure));
            }
            warning
        }
    };
    warning.map(|text| Notice {
        text,
        refused: false,
    })
}

/// What the pane says when a read fails, over the records still drawn.
fn failure(error: Error) -> String {
    match error {
        Error::Unavailable => "Agent Backbone is not answering. Showing the last data read.".into(),
        _ => format!(
            "{} Showing the last data read.",
            agent_interface_roster::views::UNAVAILABLE
        ),
    }
}

/// What the pane says for a change Backbone did not make: its own message,
/// or what is known when it gave none.
fn refusal(failure: Failure) -> String {
    match failure {
        Failure::Refused { message, .. } => message,
        Failure::Connection(Error::Refused(status)) => {
            format!("Agent Backbone did not make the change (HTTP {status}).")
        }
        Failure::Connection(Error::Unavailable) => {
            "Agent Backbone did not answer, so the change may not have been made.".into()
        }
        Failure::Connection(Error::Invalid) => {
            "This change cannot be sent to Agent Backbone.".into()
        }
        Failure::Connection(error) => {
            format!("Agent Backbone did not make the change ({error:?}).")
        }
    }
}

/// A band at the bottom of the pane, for a read that failed.
fn band(message: String) -> Div {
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
impl gpui::EventEmitter<super::Leave> for Pane {}

impl BrowserStream {
    /// Follow `browser.changed` on an I/O worker of its own while the pane
    /// lives: a change replaces its browser in the list, or drops a deleted
    /// one, and the pane reads again, which reads the shown browser anew.
    fn start(connection: Connection, cx: &mut Context<Pane>) -> Self {
        let live = agent_interface_roster::StreamCancel::new();
        let (sender, mut changes) = futures::channel::mpsc::unbounded();
        let following = live.clone();
        let started = std::thread::Builder::new()
            .name("access browsers stream".into())
            .spawn(move || {
                while following.is_live() {
                    let ended = connection.watch_browsers_with_cancel(&following, &mut |change| {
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
            tracing::debug!(event = "access_browsers_stream", %error, "Browser stream did not start");
        }
        let task = cx.spawn(async move |this, cx| {
            while let Some(change) = changes.next().await {
                let applied = this.update(cx, |pane, cx| {
                    if let (served::Change::Changed { id, browser, .. }, Some(model)) =
                        (change, pane.model.as_mut())
                    {
                        match browser {
                            Some(browser) => model.apply_browser(*browser),
                            None => model.remove_browser(&id),
                        }
                    }
                    pane.newest_due = true;
                    pane.keep_new(cx);
                    pane.read(cx);
                    // Kept while hidden and drawn on show.
                    if pane.visible.get() {
                        cx.notify();
                    }
                });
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

impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = colors();
        let now = chrono::Local::now().fixed_offset();
        self.drawn_ages = Some(age_digest(self.model.as_ref(), &self.browsing, &now));
        let body = match (&self.model, self.shown) {
            // Nothing read yet: the header still offers a way out.
            (None, _) => div()
                .flex_1()
                .flex()
                .flex_col()
                .child(ui::view_header_led(
                    Some(
                        ui::icon_button("access-leave", "layout-grid")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(super::Leave))),
                    ),
                    "shield",
                    "Access",
                ))
                .child(match &self.error {
                    Some(error) => ui::empty_state(
                        ui::empty_tile("shield", c.selected, c.muted),
                        "Access unavailable",
                        error.clone(),
                    ),
                    None => div().flex_1(),
                }),
            (Some(_), Shown::Agents) => self.agents_view(cx),
            (Some(_), Shown::Requests) => self.requests_view(cx),
            (Some(_), Shown::Browsers) => self.browsers_view(cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(c.surface)
            .child(body)
            .children(
                self.error
                    .clone()
                    .filter(|_| self.model.is_some())
                    .map(band),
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

/// One line on a section's card, separated from the line above by a hairline.
fn line(first: bool) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .h(px(t.size.group_row))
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
fn inline_error(message: String) -> Div {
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
