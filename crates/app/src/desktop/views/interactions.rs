//! Recorded interactions: list, row-aligned ledger, immutable reader and a
//! separate conversation. This entity owns selection and polls only while shown.

use super::{
    conversation::Conversation,
    selection::{self, Selectable, Selection},
};
use crate::desktop::name::NameField;
use agent_interface_roster::{
    interactions::{self as api, Actor, Error, Interaction, Snapshot},
    profiles::Connection,
    views::{epoch_seconds, now},
};
use gpui::{Context, Entity, ScrollHandle, SharedString, Subscription, Task, Window, prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

mod layout;
mod ledger;
mod observations;
mod reader;
mod render;
mod window;
use window::{Preset, TimeWindow};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Both,
    Sent,
    Received,
}

enum Pending {
    New {
        snapshot: Snapshot,
        window: TimeWindow,
        count: usize,
        at: std::time::Instant,
    },
    Reload {
        snapshot: Snapshot,
        window: TimeWindow,
        at: std::time::Instant,
    },
}

impl Pending {
    fn summary_key(&self) -> (bool, usize) {
        match self {
            Self::New { count, .. } => (false, *count),
            Self::Reload { .. } => (true, 0),
        }
    }
}

#[derive(Clone)]
pub(super) struct Source(pub Connection);

impl Source {
    pub fn belongs_to(&self, agents: &crate::desktop::agent_status::LiveAgents) -> bool {
        agents.belongs_to(self.connection().identity())
    }

    fn connection(&self) -> &Connection {
        &self.0
    }

    /// The key of the profile this history comes from.
    fn key(&self) -> String {
        super::seen::origin_key(self.connection().identity())
    }

    fn accepts(&self, snapshot: &Snapshot) -> bool {
        self.connection().identity() == snapshot.identity()
    }

    fn read_summary_while(
        &self,
        since: &str,
        until: &str,
        live: &(dyn Fn() -> bool + Sync),
    ) -> Result<(api::Summary, std::time::Instant), Error> {
        api::Client::new(self.connection().clone()).read_summary_while(since, until, live)
    }

    fn read_first_page_while(
        &self,
        since: &str,
        until: &str,
        agent: Option<&str>,
        reuse_summary: Option<(&api::Summary, std::time::Instant)>,
        live: &(dyn Fn() -> bool + Sync),
    ) -> Result<Snapshot, Error> {
        api::Client::new(self.connection().clone()).read_first_page_while(
            since,
            until,
            agent,
            reuse_summary,
            live,
        )
    }

    fn continue_snapshot_while(
        &self,
        since: &str,
        until: &str,
        agent: Option<&str>,
        snapshot: Snapshot,
        live: &(dyn Fn() -> bool + Sync),
    ) -> Result<Snapshot, Error> {
        api::Client::new(self.connection().clone())
            .continue_snapshot_while(since, until, agent, snapshot, live)
    }

    fn detail_while(
        &self,
        id: &str,
        live: &(dyn Fn() -> bool + Sync),
    ) -> Result<Interaction, Error> {
        api::Client::new(self.connection().clone()).detail_while(id, live)
    }

    /// The answer a message links to, as a one-record page.
    pub fn answer(
        &self,
        id: u64,
    ) -> Result<agent_interface_roster::views::ReportPage, AnswerError> {
        use agent_interface_roster::views::{self, content};
        content::read(self.connection(), &views::Request::Response(id), &|| true)
            .result
            .and_then(|data| match data {
                content::Data::Reports(page) => Ok(page),
                content::Data::Document(_)
                | content::Data::Team(_)
                | content::Data::Policies(_)
                | content::Data::Skills(_)
                | content::Data::Activity(_)
                | content::Data::Decisions(_) => Err(content::Error::Content(views::UNREADABLE)),
            })
            .map_err(|error| match error {
                content::Error::Content(message) => AnswerError::Message(message),
                content::Error::Connection(
                    agent_interface_roster::profiles::Error::BindingRequired
                    | agent_interface_roster::profiles::Error::BindingMismatch,
                ) => AnswerError::BindingRefused,
                _ => AnswerError::Message(
                    "Agent Interface Core could not provide the linked record.",
                ),
            })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AnswerError {
    BindingRefused,
    Message(&'static str),
}

impl AnswerError {
    fn message(self) -> &'static str {
        match self {
            Self::BindingRefused => "The original profile binding was refused.",
            Self::Message(message) => message,
        }
    }
}

#[derive(Clone, PartialEq)]
struct LedgerCacheKey {
    snapshot_rev: u64,
    expanded_rev: u64,
    agent: Option<String>,
    direction: Direction,
    peer: Option<String>,
    window: TimeWindow,
    local_day: (i32, u32, u32, i32),
    design_ptr: usize,
    // Runs with a swarm's members follow its live membership.
    swarms: Vec<agent_interface_roster::Swarm>,
}

struct LedgerCache {
    key: LedgerCacheKey,
    needs_midnight_roll: bool,
    filtered: Vec<usize>,
    filtered_pos: HashMap<String, usize>,
    id_to_index: HashMap<String, usize>,
    message_seconds: HashMap<i64, usize>,
    accepted_seconds: HashMap<i64, usize>,
    incoming_relations: HashMap<String, Vec<usize>>,
    rail: layout::Rail<ledger::Row>,
    spans: Vec<observations::Span>,
    bands: Vec<observations::Span>,
    hour_labels: Vec<(f32, f64)>,
    hidden_ticks: Vec<(f32, bool)>,
}

pub(super) struct Interactions {
    agents: crate::desktop::agent_status::LiveAgents,
    source: Source,
    visible: Rc<Cell<bool>>,
    shown: bool,
    snapshot: Option<Snapshot>,
    snapshot_at: Option<(TimeWindow, std::time::Instant)>,
    snapshot_rev: u64,
    expanded_rev: u64,
    ledger_cache: RefCell<Option<LedgerCache>>,
    error: Option<Error>,
    /// Whether any Interactions read (refresh, continuation, detail, or linked
    /// answer) has hit a profile binding refusal and has not yet been verified
    /// by a newer successful bound read.
    binding_refused: bool,
    /// Monotonic counter incremented on every genuine verified bound read so
    /// obsolete pre-verification refusals never override newer verifications
    /// while unverified stale refusals still invalidate pending activity.
    verified_seq: u64,
    pending: Option<Pending>,
    /// Owning `(generation, cancel_epoch)` of an active refresh worker, if any.
    reading: Option<(u64, u64)>,
    /// Owning `(generation, cancel_epoch)` of an active Stage 2 continuation
    /// worker, if any.
    continuing: Option<(u64, u64)>,
    /// Whether the currently displayed snapshot is only page 1 of a multi-page
    /// progressive load whose later history or state pages have not yet landed.
    incomplete_pages: bool,
    /// Whether the currently displayed snapshot is a truncated page 1 whose
    /// continuation cursor expired (`Error::Unreadable`) and needs an explicit
    /// full reload rather than new-message counting against the partial page.
    expired_snapshot: bool,
    generation: u64,
    /// Shared mirror of `generation` so background workers stop between page
    /// requests as soon as the user navigates away.
    live_generation: Arc<AtomicU64>,
    /// Shared mirror of actual pane visibility (`ViewPane::set_visible`).
    pane_visible: Arc<AtomicBool>,
    /// Monotonic epoch bumped whenever the pane hides so every in-flight
    /// worker stops immediately and cannot apply stale completions.
    cancel_epoch: Arc<AtomicU64>,
    window: TimeWindow,
    agent: Option<String>,
    card: Option<String>,
    selected: Option<Interaction>,
    detail_error: Option<Error>,
    link_error: Option<&'static str>,
    link_generation: u64,
    detail_generation: u64,
    /// Shared mirror of `detail_generation` so background detail evidence
    /// pagination stops as soon as the reader closes or changes selection.
    live_detail_generation: Arc<AtomicU64>,
    /// Owning `(detail_generation, cancel_epoch, interaction_id)` of an active
    /// detail read, if any.
    detail_reading: Option<(u64, u64, String)>,
    /// Requested interaction ID for the reader, tracked independently of
    /// `selected` so linked messages outside the loaded ledger still resume
    /// after hiding interrupts their detail fetch.
    detail_target: Option<String>,
    /// The selected interaction whose detail was deferred or interrupted while
    /// the view was hidden, read again once it shows.
    detail_owed: Option<String>,
    direction: Direction,
    peer: Option<String>,
    /// The chosen counterparty's name, kept with the choice: the window
    /// may hold none of its messages.
    peer_name: SharedString,
    peer_menu: bool,
    menu_at: Option<gpui::Point<gpui::Pixels>>,
    origin: Rc<Cell<gpui::Point<gpui::Pixels>>>,
    expanded: HashSet<String>,
    /// Swarms whose members show under them in the agents.
    swarms_open: HashSet<String>,
    back: Vec<(String, Option<Interaction>)>,
    /// The agent was opened from another view, which backing out returns to.
    return_on_back: bool,
    scroll: ScrollHandle,
    reveal: bool,
    width: Rc<Cell<f32>>,
    /// The width the ledger's rows were last drawn at.
    rows: super::listing::Width,
    custom: bool,
    custom_start: Entity<NameField>,
    custom_end: Entity<NameField>,
    custom_error: Option<&'static str>,
    technical: bool,
    hovered: Option<String>,
    ask_after_read: Option<String>,
    selection: RefCell<Selection>,
    conversations: super::conversation::RetainedConversations,
    conversation: Option<Entity<Conversation>>,
    /// Redraws the view when a time or day label it shows changes.
    clock: super::Clock,
    /// The agent search.
    find: Entity<NameField>,
    /// The last agents' summary read, kept while the next read is on its
    /// way so the agent column stays in place, and reused when switching
    /// agents within the same fresh window.
    roster: Option<api::Summary>,
    roster_at: Option<(TimeWindow, std::time::Instant)>,
    reuse_summary: bool,
    _poll: Task<()>,
    _fields: Vec<Subscription>,
}

/// An answer the selected message links to, asked to be opened.
pub(super) struct Answer {
    pub id: u64,
    pub request: u64,
    pub epoch: u64,
    pub verified_seq: u64,
    pub anchor: String,
}
impl gpui::EventEmitter<Answer> for Interactions {}

/// Backing out of the agent opened from another view goes back to that view.
pub struct Returned;

impl gpui::EventEmitter<Returned> for Interactions {}
impl gpui::EventEmitter<super::KeysBack> for Interactions {}

impl Selectable for Interactions {
    fn selection(&self) -> &RefCell<Selection> {
        &self.selection
    }
}

fn epoch(text: &str) -> f64 {
    epoch_seconds(text).unwrap_or(0.)
}
fn stamp(at: f64) -> String {
    chrono::DateTime::from_timestamp(at as i64, 0)
        .map(|t| t.to_rfc3339())
        .unwrap_or_default()
}
fn actor_name(actor: &Actor) -> &str {
    match actor.kind.as_str() {
        "owner" => "You",
        "unknown" => "sender not recorded",
        _ => &actor.name,
    }
}
fn actor_key(actor: &Actor) -> String {
    actor
        .id
        .clone()
        .unwrap_or_else(|| format!("{}:{}", actor.kind, actor.name_at_capture))
}
fn message_time(item: &Interaction) -> f64 {
    item.conversation_entry.as_ref().map_or_else(
        || epoch(&item.accepted_at),
        |entry| epoch(&entry.created_at),
    )
}
fn outgoing(item: &Interaction, agent: &str) -> bool {
    item.sender.id.as_deref() == Some(agent)
}
/// The running swarm `actor` works in: a live agent named as its member.
fn team<'a>(swarms: &'a [agent_interface_roster::Swarm], actor: &Actor) -> Option<&'a str> {
    if actor.kind != "agent" || actor.retired {
        return None;
    }
    swarms
        .iter()
        .find(|s| s.members.contains(&actor.name))
        .map(|s| s.name.as_str())
}
fn counterparty<'a>(item: &'a Interaction, agent: &str) -> &'a Actor {
    if outgoing(item, agent) {
        &item.recipient
    } else {
        &item.sender
    }
}

impl Interactions {
    /// Whether its menu is open, drawn.
    pub(in crate::desktop) fn menu_open(&self) -> bool {
        self.shown && (self.custom || self.peer_menu)
    }

    pub fn new(
        source: Source,
        visible: Rc<Cell<bool>>,
        agents: crate::desktop::agent_status::LiveAgents,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let period = TimeWindow::new(Preset::SevenHours, now() as f64);
        // Building the hidden range fields must not take keyboard focus.
        let previous = window.focused(cx);
        let custom_start = cx.new(|cx| {
            NameField::new(
                &super::clock::Local::at(period.start)
                    .map(|t| t.input())
                    .unwrap_or_default(),
                window,
                cx,
            )
            .without_cancel_on_blur()
        });
        let custom_end = cx.new(|cx| {
            NameField::new(
                &super::clock::Local::at(period.end)
                    .map(|t| t.input())
                    .unwrap_or_default(),
                window,
                cx,
            )
            .without_cancel_on_blur()
        });
        let find = cx.new(|cx| NameField::bare_filter(window, cx));
        match previous {
            Some(previous) => window.focus(&previous, cx),
            None => window.blur(cx),
        }
        let range_field = |field: &Entity<NameField>, cx: &mut Context<Self>| {
            cx.subscribe(field, |view, _, event, cx| match event {
                // Escape in a custom range field closes the popover and returns keys.
                crate::desktop::name::NameEvent::Cancel => {
                    view.custom = false;
                    cx.emit(super::KeysBack);
                    cx.notify();
                }
                crate::desktop::name::NameEvent::Save => {
                    view.apply_custom(cx);
                    if !view.custom {
                        cx.emit(super::KeysBack);
                    }
                }
                crate::desktop::name::NameEvent::Changed(_) => {}
            })
        };
        let fields = vec![
            cx.subscribe(&find, |_, _, event, cx| match event {
                crate::desktop::name::NameEvent::Changed(_) => cx.notify(),
                // Escape leaves the search: the keys go back to the view.
                crate::desktop::name::NameEvent::Cancel => cx.emit(super::KeysBack),
                _ => {}
            }),
            range_field(&custom_start, cx),
            range_field(&custom_end, cx),
        ];
        let poll = cx.spawn(async move |this, cx| {
            loop {
                if this
                    .update(cx, |this, cx| {
                        if this.shown && this.visible.get() {
                            this.refresh(cx);
                        }
                    })
                    .is_err()
                {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_secs(20))
                    .await;
            }
        });
        let pane_visible = Arc::new(AtomicBool::new(visible.get()));
        Self {
            agents,
            source,
            visible,
            shown: true,
            snapshot: None,
            snapshot_at: None,
            snapshot_rev: 0,
            expanded_rev: 0,
            ledger_cache: RefCell::new(None),
            error: None,
            binding_refused: false,
            verified_seq: 0,
            pending: None,
            reading: None,
            continuing: None,
            incomplete_pages: false,
            expired_snapshot: false,
            generation: 0,
            live_generation: Arc::new(AtomicU64::new(0)),
            pane_visible,
            cancel_epoch: Arc::new(AtomicU64::new(0)),
            window: period,
            agent: None,
            card: None,
            selected: None,
            detail_error: None,
            link_error: None,
            link_generation: 0,
            detail_generation: 0,
            live_detail_generation: Arc::new(AtomicU64::new(0)),
            detail_reading: None,
            detail_target: None,
            detail_owed: None,
            direction: Direction::Both,
            peer: None,
            peer_name: SharedString::default(),
            peer_menu: false,
            menu_at: None,
            origin: Rc::new(Cell::new(gpui::point(gpui::px(0.), gpui::px(0.)))),
            expanded: HashSet::new(),
            swarms_open: HashSet::new(),
            back: vec![],
            return_on_back: false,
            scroll: ScrollHandle::new(),
            reveal: false,
            width: Rc::new(Cell::new(0.)),
            rows: super::listing::Width::default(),
            custom: false,
            custom_start,
            custom_end,
            custom_error: None,
            technical: false,
            hovered: None,
            ask_after_read: None,
            selection: RefCell::default(),
            conversations: super::conversation::RetainedConversations::new(
                super::conversation::RETAINED_CONVERSATION_CAP,
            ),
            conversation: None,
            clock: super::Clock::default(),
            find,
            roster: None,
            roster_at: None,
            reuse_summary: false,
            _poll: poll,
            _fields: fields,
        }
    }

    /// Let go of its conversations' images, as its pane leaves the layout.
    pub fn release_images(&mut self, cx: &mut Context<Self>) {
        for conversation in self.conversations.values() {
            conversation.update(cx, |conversation, cx| conversation.release_hidden(cx));
        }
    }

    /// Whether its open conversation shows an image over the window.
    pub fn covers_window(&self, cx: &gpui::App) -> bool {
        self.shown
            && self
                .conversation
                .as_ref()
                .is_some_and(|conversation| conversation.read(cx).covers_window())
    }

    /// Propagate actual pane visibility from [`super::ViewPane::set_visible`]
    /// so hiding a quick view or window cancels every active refresh and
    /// pagination worker immediately.
    pub(super) fn set_pane_visible(&self, visible: bool) {
        let was_visible = self.pane_visible.swap(visible, Ordering::AcqRel);
        if !visible && was_visible {
            self.cancel_epoch.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// Whether any open or cached conversation holds unfinished state (an
    /// unsent draft, unconfirmed send/redelivery, or pane-local messages).
    pub(super) fn has_retained_conversations(&self, cx: &gpui::App) -> bool {
        self.conversation
            .as_ref()
            .is_some_and(|conversation| conversation.read(cx).keep_for_eviction(cx))
            || self
                .conversations
                .values()
                .any(|conversation| conversation.read(cx).keep_for_eviction(cx))
    }

    #[cfg(test)]
    pub(super) fn open_draft_for_test(
        &mut self,
        id: &str,
        draft: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_reference(
            agent_interface_roster::conversations::Kind::Interaction,
            id.to_owned(),
            window,
            cx,
        );
        if let Some(conversation) = self.conversation.clone() {
            conversation.update(cx, |conversation, cx| {
                conversation.set_draft_for_test(draft, cx);
            });
        }
    }

    #[cfg(test)]
    pub(super) fn draft_for_test(&self, cx: &gpui::App) -> Option<String> {
        self.conversation
            .as_ref()
            .map(|conversation| conversation.read(cx).draft(cx).to_owned())
    }

    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        let returning = shown && !self.shown;
        let leaving = !shown && self.shown;
        self.shown = shown;
        if leaving {
            // Left another way, it no longer goes back by itself.
            self.return_on_back = false;
            self.custom = false;
            self.peer_menu = false;
            self.link_generation += 1;
            // Selected again, it is drawn afresh and asks again.
            self.clock = super::Clock::default();
            // Stop any active refresh, continuation, or detail pagination while
            // hidden; showing resumes it.
            if self.is_reading() || self.is_continuing() {
                self.bump_generation();
                self.reading = None;
                self.continuing = None;
            }
            if let Some((generation, _, id)) = self.detail_reading.take()
                && generation == self.detail_generation
            {
                self.bump_detail_generation();
                self.detail_owed = Some(id);
            }
        }
        if let Some(conversation) = &self.conversation {
            conversation.update(cx, |c, cx| c.set_active(shown, cx));
        }
        if returning {
            self.auto_select_split(cx);
            if self.visible.get() {
                self.refresh(cx);
                self.pay_detail(cx);
            }
        }
    }

    fn detail_target_matches(&self, id: &str) -> bool {
        self.detail_target.as_deref() == Some(id)
            || self
                .selected
                .as_ref()
                .is_some_and(|selected| selected.id == id)
    }

    /// Read the detail a hidden read found updated or hiding/refusal
    /// interrupted, if it is still the one requested.
    fn pay_detail(&mut self, cx: &mut Context<Self>) {
        if self.binding_refused || !self.shown || !self.visible.get() {
            return;
        }
        let interrupted = self
            .detail_reading
            .as_ref()
            .filter(|(g, e, _)| {
                *g == self.detail_generation && *e != self.cancel_epoch.load(Ordering::Acquire)
            })
            .map(|(_, _, id)| id.clone());
        if let Some(id) = self.detail_owed.take().or(interrupted)
            && self.detail_target_matches(&id)
        {
            self.load_detail(id, cx);
        }
    }

    fn open_answer(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(selected) = &self.selected else {
            return;
        };
        self.link_generation += 1;
        self.link_error = None;
        cx.emit(Answer {
            id,
            request: self.link_generation,
            epoch: self.cancel_epoch.load(Ordering::Acquire),
            verified_seq: self.verified_seq,
            anchor: selected.id.clone(),
        });
    }

    pub(super) fn link_verified(&mut self, cx: &mut Context<Self>) {
        if self.clear_binding_refusal() && self.shown && self.visible.get() {
            cx.notify();
        }
    }

    pub(super) fn link_failed(
        &mut self,
        error: AnswerError,
        request: u64,
        epoch: u64,
        anchor: &str,
        verified_seq: u64,
        cx: &mut Context<Self>,
    ) {
        let selected = self.is_selected(anchor, request, epoch);
        let refused =
            error == AnswerError::BindingRefused && (selected || verified_seq == self.verified_seq);
        if refused {
            self.record_binding_refusal();
        }
        if selected {
            self.link_error = Some(error.message());
        }
        if (selected || refused) && self.shown && self.visible.get() {
            cx.notify();
        }
    }

    pub fn is_selected(&self, id: &str, request: u64, epoch: u64) -> bool {
        request == self.link_generation
            && epoch == self.cancel_epoch.load(Ordering::Acquire)
            && self.selected.as_ref().is_some_and(|m| m.id == id)
    }

    fn open_discussion(&mut self, id: String, cx: &mut Context<Self>) {
        self.choose(id.clone(), cx);
        self.ask_after_read = Some(id);
    }

    fn bump_generation(&mut self) {
        self.generation += 1;
        self.live_generation
            .store(self.generation, Ordering::Release);
    }

    fn bump_detail_generation(&mut self) {
        self.detail_generation += 1;
        self.live_detail_generation
            .store(self.detail_generation, Ordering::Release);
    }

    fn record_binding_refusal(&mut self) {
        self.binding_refused = true;
        self.pending = None;
        self.bump_generation();
        self.link_generation += 1;
        self.reading = None;
        self.continuing = None;
        if let Some((generation, _, id)) = self.detail_reading.take()
            && generation == self.detail_generation
            && self.detail_target_matches(&id)
        {
            self.detail_owed = Some(id);
        }
        self.bump_detail_generation();
    }

    fn clear_binding_refusal(&mut self) -> bool {
        self.verified_seq = self.verified_seq.wrapping_add(1);
        self.binding_refused = false;
        let mut cleared = false;
        if self.error.is_some_and(is_binding_refusal) {
            self.error = None;
            cleared = true;
        }
        if self.detail_error.is_some_and(is_binding_refusal) {
            self.detail_error = None;
            cleared = true;
        }
        if self.link_error == Some(AnswerError::BindingRefused.message()) {
            self.link_error = None;
            cleared = true;
        }
        cleared
    }

    fn changed(&mut self, reuse_summary: bool, cx: &mut Context<Self>) {
        self.bump_generation();
        self.link_generation += 1;
        self.reading = None;
        self.continuing = None;
        self.incomplete_pages = false;
        self.expired_snapshot = false;
        if let Some(snapshot) = self.snapshot.take() {
            self.snapshot_rev = self.snapshot_rev.wrapping_add(1);
            self.roster = Some(snapshot.summary);
            self.roster_at = self.snapshot_at.take();
        }
        self.reuse_summary = reuse_summary;
        self.pending = None;
        self.error = None;
        self.refresh(cx);
        cx.notify();
    }

    fn is_reading(&self) -> bool {
        self.reading == Some((self.generation, self.cancel_epoch.load(Ordering::Acquire)))
    }

    pub(super) fn is_continuing(&self) -> bool {
        self.continuing == Some((self.generation, self.cancel_epoch.load(Ordering::Acquire)))
    }

    pub(super) fn is_loading_more(&self) -> bool {
        self.is_continuing() || self.incomplete_pages || self.expired_snapshot
    }

    fn reconcile_selected(&mut self, fresh: &Snapshot, cx: &mut Context<Self>) {
        let updated = self
            .selected
            .as_ref()
            .and_then(|selected| {
                fresh.history.as_ref()?.items.iter().find(|item| {
                    item.id == selected.id
                        && (item.last_event_at != selected.last_event_at
                            || item.status != selected.status)
                })
            })
            .map(|item| item.id.clone());
        // Hidden, the detail is owed until it shows.
        if let Some(id) = updated {
            if self.shown && self.visible.get() {
                self.load_detail(id, cx);
            } else {
                self.detail_owed = Some(id);
            }
        }
    }

    fn auto_select_split(&mut self, cx: &mut Context<Self>) {
        if self.shown
            && self.visible.get()
            && !self.binding_refused
            && self.error.is_none()
            && self.snapshot.is_some()
            && self.split()
            && self.agent.is_none()
            && let Some(id) = render::led(self)
                .first()
                .and_then(|lead| lead.agent.agent.id.clone())
        {
            self.open_agent(id, cx);
        }
    }

    /// Read again now that its pane shows, with the open conversation.
    pub(super) fn wake(&mut self, cx: &mut Context<Self>) {
        self.auto_select_split(cx);
        self.refresh(cx);
        self.pay_detail(cx);
        if let Some(conversation) = &self.conversation {
            conversation.update(cx, |conversation, cx| conversation.read_now(cx));
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.shown || !self.visible.get() || self.is_reading() || self.is_continuing() {
            return;
        }
        // When an earlier progressive load deferred or failed to finish its
        // later pages, retry continuation from the retained first page and
        // original snapshot token so newer messages can never be silently
        // inserted into it.
        if self.incomplete_pages
            && let Some(seed) = self.snapshot.clone()
        {
            self.spawn_continue(self.generation, self.window, seed, cx);
            return;
        }
        let generation = self.generation;
        let epoch = self.cancel_epoch.load(Ordering::Acquire);
        let start_verified = self.verified_seq;
        let expired_snapshot = self.expired_snapshot;
        self.reading = Some((generation, epoch));
        let pane_visible = Arc::clone(&self.pane_visible);
        let live_generation = Arc::clone(&self.live_generation);
        let cancel_epoch = Arc::clone(&self.cancel_epoch);
        let agent = self.agent.clone();
        let requested = if self.snapshot.is_some() {
            self.window.at(now() as f64)
        } else {
            self.window
        };
        let reuse_summary = if std::mem::take(&mut self.reuse_summary)
            && agent.is_some()
            && self.snapshot.is_none()
            && let Some((w, at)) = self.roster_at
            && w == requested
            && at.elapsed() < Duration::from_secs(20)
        {
            self.roster.clone().map(|summary| (summary, at))
        } else {
            None
        };
        let frozen = self.snapshot.as_ref().map(|snapshot| {
            (
                self.window,
                snapshot_message_ids(snapshot)
                    .map(str::to_owned)
                    .collect::<HashSet<_>>(),
            )
        });
        let source = self.source.clone();
        let worker = crate::desktop::profile_reads::owned(cx, &self.source.0, move || {
            let live = || {
                pane_visible.load(Ordering::Acquire)
                    && live_generation.load(Ordering::Acquire) == generation
                    && cancel_epoch.load(Ordering::Acquire) == epoch
            };
            let read_first =
                |period: TimeWindow, reuse: Option<(&api::Summary, std::time::Instant)>| {
                    source.read_first_page_while(
                        &stamp(period.start),
                        &stamp(period.end),
                        agent.as_deref(),
                        reuse,
                        &live,
                    )
                };
            let read_complete =
                |period: TimeWindow, reuse: Option<(&api::Summary, std::time::Instant)>| {
                    let first = read_first(period, reuse)?;
                    let full = source.continue_snapshot_while(
                        &stamp(period.start),
                        &stamp(period.end),
                        agent.as_deref(),
                        first,
                        &live,
                    )?;
                    if !live() {
                        return Err(Error::Unavailable);
                    }
                    Ok(full)
                };
            if let Some((frozen_window, ids)) = frozen {
                if expired_snapshot || frozen_window == requested {
                    return read_complete(frozen_window, None)
                        .map(|snapshot| (snapshot, frozen_window, false));
                }
                // Probe only the lightweight summary for `requested` first so
                // quiet rolling polls never fetch and discard 20+20 pages of
                // history and state spans before refreshing `frozen_window`.
                let (probe, probe_at) = source.read_summary_while(
                    &stamp(requested.start),
                    &stamp(requested.end),
                    &live,
                )?;
                let probe_quiet = !probe.coverage.truncated
                    && match agent.as_deref() {
                        None => {
                            !probe.items.iter().any(|item| item.ticks_truncated)
                                && probe.items.iter().all(|item| {
                                    item.ticks
                                        .iter()
                                        .all(|tick| ids.contains(tick.interaction_id.as_str()))
                                })
                        }
                        Some(agent_id) => match probe
                            .items
                            .iter()
                            .find(|item| item.agent.id.as_deref() == Some(agent_id))
                        {
                            None => true,
                            Some(item) => {
                                !item.ticks_truncated
                                    && item
                                        .ticks
                                        .iter()
                                        .all(|tick| ids.contains(tick.interaction_id.as_str()))
                            }
                        },
                    };
                if probe_quiet {
                    // Preserve the displayed frozen window until new activity
                    // arrives, refreshing delivery and state evidence for it.
                    return read_complete(frozen_window, None)
                        .map(|snapshot| (snapshot, frozen_window, false));
                }
                let latest = read_complete(requested, Some((&probe, probe_at)))?;
                if snapshot_message_ids(&latest).all(|id| ids.contains(id)) {
                    return read_complete(frozen_window, None)
                        .map(|snapshot| (snapshot, frozen_window, false));
                }
                return Ok((latest, requested, false));
            }
            let reuse_ref = reuse_summary.as_ref().map(|(summary, at)| (summary, *at));
            let first = read_first(requested, reuse_ref)?;
            let has_more = first
                .history
                .as_ref()
                .is_some_and(|page| page.next_cursor.is_some())
                || first
                    .states
                    .as_ref()
                    .is_some_and(|page| page.next_cursor.is_some());
            Ok((first, requested, has_more))
        });
        cx.spawn(async move |this, cx| {
            let result = worker.await.unwrap_or(Err(Error::Unavailable));
            let _ = this.update(cx, |this, cx| {
                if this.reading == Some((generation, epoch)) {
                    this.reading = None;
                }
                let current = generation == this.generation
                    && epoch == this.cancel_epoch.load(Ordering::Acquire);
                if let Err(error) = result
                    && is_binding_refusal(error)
                {
                    if current || start_verified == this.verified_seq {
                        this.record_binding_refusal();
                        if current {
                            this.error = Some(error);
                        }
                        if this.shown && this.visible.get() {
                            cx.notify();
                        }
                    }
                    return;
                }
                let before_pending = this.pending.as_ref().map(Pending::summary_key);
                let before_error = this.error;
                let before_window = this.window;
                if !current {
                    return;
                }
                let mut snapshot_changed = false;
                let mut accepted_ok = false;
                let mut cleared_refusal = false;
                let mut continue_from: Option<(Snapshot, TimeWindow)> = None;
                match result {
                    Ok((mut fresh, requested, has_more)) => {
                        if !this.source.accepts(&fresh) {
                            this.error = Some(Error::Unavailable);
                            if this.shown && this.visible.get() {
                                cx.notify();
                            }
                            return;
                        }
                        accepted_ok = true;
                        cleared_refusal = this.clear_binding_refusal();
                        if fresh.state_error.is_some() {
                            fresh.states = this
                                .snapshot
                                .as_ref()
                                .and_then(|previous| previous.states.clone());
                        }
                        let summary_at = fresh.summary_fetched_at();
                        if this.snapshot.is_some() && this.expired_snapshot {
                            this.pending = Some(Pending::Reload {
                                snapshot: fresh,
                                window: requested,
                                at: summary_at,
                            });
                        } else {
                            let count = this.new_count(&fresh);
                            if this.snapshot.is_some() && count > 0 {
                                this.pending = Some(Pending::New {
                                    snapshot: fresh,
                                    window: requested,
                                    count,
                                    at: summary_at,
                                });
                            } else {
                                this.reconcile_selected(&fresh, cx);
                                if has_more {
                                    continue_from = Some((fresh.clone(), requested));
                                }
                                let old = this.snapshot.replace(fresh);
                                this.snapshot_at = Some((requested, summary_at));
                                this.incomplete_pages = has_more;
                                this.expired_snapshot = false;
                                this.snapshot_rev = this.snapshot_rev.wrapping_add(1);
                                snapshot_changed =
                                    !snapshot_drawn_eq(old.as_ref(), this.snapshot.as_ref());
                                if this.selected.is_none() {
                                    this.window = requested;
                                }
                            }
                        }
                        this.error = None;
                    }
                    Err(error) => {
                        if is_binding_refusal(error) {
                            this.record_binding_refusal();
                        }
                        this.error = shown_error(error);
                    }
                }
                let after_pending = this.pending.as_ref().map(Pending::summary_key);
                let changed = snapshot_changed
                    || cleared_refusal
                    || (after_pending, this.error, this.window)
                        != (before_pending, before_error, before_window);
                if accepted_ok
                    && this.shown
                    && this.visible.get()
                    && this.agent.is_none()
                    && this.split()
                {
                    this.auto_select_split(cx);
                } else if this.shown
                    && this.visible.get()
                    && let Some((seed, period)) = continue_from
                {
                    this.spawn_continue(generation, period, seed, cx);
                }
                if accepted_ok {
                    this.pay_detail(cx);
                }
                // A read that brings nothing new does not redraw, nor one
                // landing while hidden, which showing draws.
                if changed && this.shown && this.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn spawn_continue(
        &mut self,
        generation: u64,
        period: TimeWindow,
        seed: Snapshot,
        cx: &mut Context<Self>,
    ) {
        let epoch = self.cancel_epoch.load(Ordering::Acquire);
        let start_verified = self.verified_seq;
        let continued_history = seed
            .history
            .as_ref()
            .is_some_and(|page| page.next_cursor.is_some());
        let continued_states = seed
            .states
            .as_ref()
            .is_some_and(|page| page.next_cursor.is_some());
        self.continuing = Some((generation, epoch));
        let source = self.source.clone();
        let agent = self.agent.clone();
        let pane_visible = Arc::clone(&self.pane_visible);
        let live_generation = Arc::clone(&self.live_generation);
        let cancel_epoch = Arc::clone(&self.cancel_epoch);
        let worker = crate::desktop::profile_reads::owned(cx, &self.source.0, move || {
            source.continue_snapshot_while(
                &stamp(period.start),
                &stamp(period.end),
                agent.as_deref(),
                seed,
                &|| {
                    pane_visible.load(Ordering::Acquire)
                        && live_generation.load(Ordering::Acquire) == generation
                        && cancel_epoch.load(Ordering::Acquire) == epoch
                },
            )
        });
        cx.spawn(async move |this, cx| {
            let result = worker.await.unwrap_or(Err(Error::Unavailable));
            let _ = this.update(cx, |this, cx| {
                if this.continuing == Some((generation, epoch)) {
                    this.continuing = None;
                }
                let current = generation == this.generation
                    && epoch == this.cancel_epoch.load(Ordering::Acquire);
                if let Err(error) = result
                    && is_binding_refusal(error)
                {
                    if current || start_verified == this.verified_seq {
                        this.record_binding_refusal();
                        if current {
                            this.error = Some(error);
                        }
                        if this.shown && this.visible.get() {
                            cx.notify();
                        }
                    }
                    return;
                }
                if !current {
                    return;
                }
                match result {
                    Ok(mut full) => {
                        if !this.source.accepts(&full) {
                            return;
                        }
                        let verified =
                            continued_history || (continued_states && full.state_error.is_none());
                        let cleared_refusal = if verified {
                            this.clear_binding_refusal()
                        } else {
                            false
                        };
                        if full.state_error.is_some() {
                            full.states = this
                                .snapshot
                                .as_ref()
                                .and_then(|previous| previous.states.clone());
                        }
                        this.reconcile_selected(&full, cx);
                        if verified {
                            this.pay_detail(cx);
                        }
                        let old = this.snapshot.replace(full);
                        this.incomplete_pages = false;
                        this.expired_snapshot = false;
                        let cleared_error =
                            if verified || !this.error.is_some_and(is_binding_refusal) {
                                this.error.take().is_some()
                            } else {
                                false
                            };
                        let had_error = cleared_refusal || cleared_error;
                        this.snapshot_rev = this.snapshot_rev.wrapping_add(1);
                        let auto_selected = if this.shown
                            && this.visible.get()
                            && this.agent.is_none()
                            && this.split()
                        {
                            this.auto_select_split(cx);
                            this.agent.is_some()
                        } else {
                            false
                        };
                        if !auto_selected
                            && (!snapshot_drawn_eq(old.as_ref(), this.snapshot.as_ref())
                                || this.reveal
                                || had_error)
                            && this.shown
                            && this.visible.get()
                        {
                            cx.notify();
                        }
                    }
                    Err(error) => {
                        if is_binding_refusal(error) {
                            this.record_binding_refusal();
                        }
                        // A rejected cursor (422 -> Unreadable, e.g. after a
                        // Core restart regenerated cursor signing keys)
                        // cannot succeed by retrying the same cursor forever:
                        // mark the retained page truncated and expired so
                        // subsequent polls offer an explicit full reload
                        // without manufacturing false new-message counts.
                        if error == Error::Unreadable {
                            this.incomplete_pages = false;
                            this.expired_snapshot = true;
                            if let Some(snapshot) = this.snapshot.as_mut() {
                                if let Some(history) = snapshot.history.as_mut()
                                    && history.next_cursor.is_some()
                                {
                                    history.coverage.truncated = true;
                                    history.next_cursor = None;
                                }
                                if let Some(states) = snapshot.states.as_mut()
                                    && states.next_cursor.is_some()
                                {
                                    states.next_cursor = None;
                                }
                                this.snapshot_rev = this.snapshot_rev.wrapping_add(1);
                            }
                        }
                        this.error = shown_error(error);
                        if this.shown && this.visible.get() {
                            cx.notify();
                        }
                    }
                }
            });
        })
        .detach();
    }

    fn new_count(&self, fresh: &Snapshot) -> usize {
        let Some(old) = &self.snapshot else {
            return 0;
        };
        if old.identity() != fresh.identity() {
            return 0;
        }
        let ids: HashSet<&str> = snapshot_message_ids(old).collect();
        let fresh_ids: HashSet<&str> = snapshot_message_ids(fresh).collect();
        fresh_ids.difference(&ids).count()
    }

    fn accept_new(&mut self, cx: &mut Context<Self>) {
        if self.binding_refused {
            self.pending = None;
            return;
        }
        if let Some(pending) = self.pending.take() {
            let (snapshot, window, at) = match pending {
                Pending::New {
                    snapshot,
                    window,
                    at,
                    ..
                }
                | Pending::Reload {
                    snapshot,
                    window,
                    at,
                } => (snapshot, window, at),
            };
            // Invalidate any in-flight poll that captured the previous window
            // and message IDs so it cannot overwrite the accepted snapshot.
            self.bump_generation();
            self.reading = None;
            self.continuing = None;
            let selected = self.selected.as_ref().map(|item| item.id.clone());
            self.snapshot = Some(snapshot);
            self.snapshot_at = Some((window, at));
            self.incomplete_pages = false;
            self.expired_snapshot = false;
            self.error = None;
            self.snapshot_rev = self.snapshot_rev.wrapping_add(1);
            self.window = window;
            if let Some(id) = selected {
                self.load_detail(id, cx);
            }
            if self.agent.is_none() && self.split() {
                self.auto_select_split(cx);
            }
            // Keep scroll and the opened record untouched.
            cx.notify();
        }
    }

    fn change_window(&mut self, preset: Preset, cx: &mut Context<Self>) {
        if preset == Preset::Custom {
            self.custom = !self.custom;
            self.peer_menu = false;
            cx.notify();
            return;
        }
        self.window = TimeWindow::new(preset, now() as f64);
        self.custom = false;
        self.changed(false, cx);
    }

    fn apply_custom(&mut self, cx: &mut Context<Self>) {
        let history = self
            .snapshot
            .as_ref()
            .and_then(|s| s.summary.coverage.retained_from.as_deref())
            .map(epoch);
        match TimeWindow::custom(
            self.custom_start.read(cx).value(),
            self.custom_end.read(cx).value(),
            history,
        ) {
            Ok(window) => {
                self.window = window;
                self.custom = false;
                self.custom_error = None;
                self.changed(false, cx);
            }
            Err(error) => {
                self.custom_error = Some(error);
                cx.notify();
            }
        }
    }

    pub(super) fn open_agent(&mut self, id: String, cx: &mut Context<Self>) {
        self.return_on_back = false;
        self.bump_detail_generation();
        self.detail_reading = None;
        self.detail_target = None;
        self.detail_owed = None;
        self.detail_error = None;
        self.agent = Some(id);
        self.selected = None;
        self.back.clear();
        self.direction = Direction::Both;
        self.peer = None;
        self.expanded.clear();
        self.expanded_rev = self.expanded_rev.wrapping_add(1);
        self.scroll = ScrollHandle::new();
        self.close_conversation(cx);
        self.changed(true, cx);
    }

    /// Open agent `id`, opened from another view: backing out of it goes back
    /// to that view, by [`Returned`].
    pub(super) fn open_agent_returning(&mut self, id: String, cx: &mut Context<Self>) {
        self.open_agent(id, cx);
        self.return_on_back = true;
    }

    /// Hide it for a record it links to: backing out of the record comes
    /// back here, and from here still to the view that opened it.
    pub(super) fn hide_for_record(&mut self, cx: &mut Context<Self>) {
        let returning = self.return_on_back;
        self.set_shown(false, cx);
        self.return_on_back = returning;
    }

    fn close_conversation(&mut self, cx: &mut Context<Self>) {
        if let Some(c) = self.conversation.take() {
            c.update(cx, |c, cx| c.set_active(false, cx));
        }
    }

    fn go_back(&mut self, cx: &mut Context<Self>) {
        if !self.split() && self.selected.is_some() {
            self.close_message(cx);
            return;
        }
        self.back_agent(cx);
    }

    fn close_message(&mut self, cx: &mut Context<Self>) {
        self.bump_detail_generation();
        self.detail_reading = None;
        self.detail_target = None;
        self.detail_owed = None;
        self.detail_error = None;
        self.close_conversation(cx);
        self.selected = None;
        cx.notify();
    }

    /// Whether it is wide enough for its agents, messages and the open
    /// message side by side. An open message needs room for the messages
    /// and its own least width; narrower, it takes the view alone.
    fn split(&self) -> bool {
        let size = &crate::desktop::design::tokens().size;
        let least = if self.selected.is_some() {
            size.quick_messages + size.quick_reader
        } else {
            size.quick_split
        };
        self.width.get() >= least
    }

    fn back_agent(&mut self, cx: &mut Context<Self>) {
        self.bump_detail_generation();
        self.detail_reading = None;
        self.detail_owed = None;
        self.detail_error = None;
        self.link_error = None;
        self.close_conversation(cx);
        self.scroll = ScrollHandle::new();
        if let Some((agent, selected)) = self.back.pop() {
            self.agent = Some(agent);
            self.detail_target = selected.as_ref().map(|item| item.id.clone());
            self.selected = selected;
            self.reveal = true;
        } else {
            self.card = self.agent.take();
            self.detail_target = None;
            self.selected = None;
        }
        self.direction = Direction::Both;
        self.peer = None;
        let reuse = self.agent.is_some();
        self.changed(reuse, cx);
        if self.agent.is_none() && std::mem::take(&mut self.return_on_back) {
            cx.emit(Returned);
        }
    }

    fn discussion_open(&self, cx: &gpui::App) -> bool {
        self.conversation
            .as_ref()
            .is_some_and(|c| c.read(cx).panel_is_open())
    }

    fn spans(&self, agent: &str) -> Vec<observations::Span> {
        self.snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.states.as_ref())
            .map(|page| {
                page.items
                    .iter()
                    .filter(|span| span.agent_id == agent)
                    .map(|span| observations::Span {
                        start: epoch(&span.since),
                        end: epoch(&span.until),
                        state: crate::desktop::components::Observation::from_state(&span.state),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn items(&self) -> &[Interaction] {
        self.snapshot
            .as_ref()
            .and_then(|s| s.history.as_ref())
            .map(|p| p.items.as_slice())
            .unwrap_or_default()
    }

    fn ledger_cache_key(&self) -> LedgerCacheKey {
        LedgerCacheKey {
            snapshot_rev: self.snapshot_rev,
            expanded_rev: self.expanded_rev,
            agent: self.agent.clone(),
            direction: self.direction,
            peer: self.peer.clone(),
            window: self.window,
            local_day: super::clock::local_day_key(),
            design_ptr: crate::desktop::design::tokens() as *const _ as usize,
            swarms: self.agents.swarms(),
        }
    }

    fn with_ledger_cache<R>(&self, f: impl FnOnce(&LedgerCache) -> R) -> R {
        let key = self.ledger_cache_key();
        let rebuild = self
            .ledger_cache
            .borrow()
            .as_ref()
            .is_none_or(|cache| cache.key != key);
        if rebuild {
            let built = self.build_ledger_cache(key);
            *self.ledger_cache.borrow_mut() = Some(built);
        }
        let guard = self.ledger_cache.borrow();
        let cache = guard.as_ref().expect("ledger cache populated");
        // Cache hits skip ledger::build, so re-register the local midnight roll
        // deadline whenever cached group labels depend on Today/Yesterday.
        if !rebuild && cache.needs_midnight_roll {
            super::clock::rolls_in(super::clock::Local::now().until_midnight());
        }
        f(cache)
    }

    fn build_ledger_cache(&self, key: LedgerCacheKey) -> LedgerCache {
        let items = self.items();
        let agent = self.agent.as_deref().unwrap_or_default();
        let accepted_epochs: Vec<f64> = items.iter().map(|item| epoch(&item.accepted_at)).collect();
        let message_epochs: Vec<f64> = items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                item.conversation_entry
                    .as_ref()
                    .map_or(accepted_epochs[i], |entry| epoch(&entry.created_at))
            })
            .collect();

        let mut filtered: Vec<usize> = if self.agent.is_some() {
            items
                .iter()
                .enumerate()
                .filter(|(_, item)| {
                    (self.direction == Direction::Both
                        || (self.direction == Direction::Sent) == outgoing(item, agent))
                        && self
                            .peer
                            .as_ref()
                            .is_none_or(|peer| *peer == actor_key(counterparty(item, agent)))
                })
                .map(|(i, _)| i)
                .collect()
        } else {
            Vec::new()
        };
        filtered.sort_by(|a, b| {
            accepted_epochs[*b]
                .total_cmp(&accepted_epochs[*a])
                .then(a.cmp(b))
        });

        let mut filtered_pos = HashMap::with_capacity(filtered.len());
        let mut visible_ids = HashSet::with_capacity(filtered.len());
        for (pos, &idx) in filtered.iter().enumerate() {
            filtered_pos.insert(items[idx].id.clone(), pos);
            visible_ids.insert(idx);
        }

        let mut id_to_index = HashMap::with_capacity(items.len());
        let mut message_seconds = HashMap::<i64, usize>::new();
        let mut accepted_seconds = HashMap::<i64, usize>::new();
        let mut incoming_relations: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, item) in items.iter().enumerate() {
            id_to_index.insert(item.id.clone(), idx);
            *message_seconds
                .entry(message_epochs[idx].floor() as i64)
                .or_default() += 1;
            *accepted_seconds
                .entry(accepted_epochs[idx].floor() as i64)
                .or_default() += 1;
            for relation in &item.relations {
                let source = relation
                    .source_interaction_id
                    .as_deref()
                    .unwrap_or(&item.id);
                if source != relation.target.id
                    && matches!(
                        relation.target.kind.as_str(),
                        "interaction" | "owner_request"
                    )
                {
                    let list = incoming_relations
                        .entry(relation.target.id.clone())
                        .or_default();
                    if list.last().copied() != Some(idx) {
                        list.push(idx);
                    }
                }
                if let Some(src) = relation.source_interaction_id.as_deref()
                    && src != item.id
                {
                    let list = incoming_relations.entry(src.to_owned()).or_default();
                    if list.last().copied() != Some(idx) {
                        list.push(idx);
                    }
                }
            }
        }

        let events: Vec<_> = filtered
            .iter()
            .map(|&i| {
                let item = &items[i];
                ledger::Event {
                    index: i,
                    id: item.id.clone(),
                    at: message_epochs[i],
                    peer: {
                        let peer = counterparty(item, agent);
                        if let Some(team) = team(&key.swarms, peer) {
                            format!("swarm:{team}")
                        } else if peer.kind == "owner"
                            || (peer.kind == "agent" && peer.id.is_some())
                        {
                            actor_key(peer)
                        } else {
                            format!("unattributed-{}", item.id)
                        }
                    },
                    conversation: item
                        .conversation_entry
                        .as_ref()
                        .filter(|entry| {
                            entry.kind == "interaction" && entry.entry_kind == "message"
                        })
                        .and_then(|entry| entry.anchored_interaction_id.clone()),
                }
            })
            .collect();

        let history = self
            .snapshot
            .as_ref()
            .and_then(|s| s.summary.coverage.retained_from.as_deref())
            .map(epoch);
        let quiet_intervals = if self.direction == Direction::Both && self.peer.is_none() {
            self.snapshot
                .as_ref()
                .and_then(|s| s.history.as_ref())
                .filter(|page| !page.coverage.truncated && page.next_cursor.is_none())
                .map(|page| {
                    page.coverage
                        .message_intervals
                        .iter()
                        .filter(|interval| {
                            interval.completeness == "complete_within_declared_scope"
                        })
                        .map(|interval| (epoch(&interval.since), epoch(&interval.until)))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let occupied: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let settled = item.status.delivered
                    || matches!(
                        item.status.value.as_str(),
                        "failed" | "cancelled" | "expired" | "not_taken" | "registration_retired"
                    );
                (
                    accepted_epochs[i],
                    if settled {
                        epoch(&item.last_event_at)
                    } else {
                        self.window.end
                    },
                )
            })
            .collect();
        let quiet_intervals = ledger::unoccupied(&quiet_intervals, &occupied);
        let (rail, needs_midnight_roll) = super::clock::observe_rolls(|| {
            ledger::build(
                &events,
                self.window,
                history,
                &quiet_intervals,
                &self.expanded,
            )
        });
        let spans = self.spans(agent);
        let lo = history.unwrap_or(self.window.start).max(self.window.start);
        let bands = observations::normalize(&spans, lo, self.window.end);

        let t = crate::desktop::design::tokens();
        let mut hour_labels = vec![
            (t.space.s8, self.window.end),
            (rail.height - t.size.interaction_edge_row / 2., lo),
        ];
        let mut label_texts = vec![render::time(self.window.end), render::time(lo)];
        let mut hour = super::clock::Local::at(lo)
            .map(|local| local.hour_start() + 3600.)
            .unwrap_or(lo);
        let step = ((self.window.end - lo) / 2000. / 3600.).ceil().max(1.) * 3600.;
        while hour < self.window.end {
            let y = rail.upper(hour);
            let label = render::time(hour);
            if hour_labels
                .iter()
                .zip(&label_texts)
                .all(|((other, _), other_text)| {
                    (other - y).abs() >= t.space.s20 && *other_text != label
                })
            {
                hour_labels.push((y, hour));
                label_texts.push(label);
            }
            hour += step;
        }

        let hidden_ticks: Vec<(f32, bool)> = items
            .iter()
            .enumerate()
            .filter(|(i, _)| !visible_ids.contains(i))
            .map(|(i, item)| {
                (
                    rail.upper(accepted_epochs[i].max(lo)),
                    outgoing(item, agent),
                )
            })
            .collect();

        LedgerCache {
            key,
            needs_midnight_roll,
            filtered,
            filtered_pos,
            id_to_index,
            message_seconds,
            accepted_seconds,
            incoming_relations,
            rail,
            spans,
            bands,
            hour_labels,
            hidden_ticks,
        }
    }

    fn toggle_expanded(&mut self, key: String, member_ids: Vec<String>, cx: &mut Context<Self>) {
        let mut removed = self.expanded.remove(&key);
        for id in &member_ids {
            removed |= self.expanded.remove(id);
        }
        if !removed {
            self.expanded.insert(key);
        }
        self.expanded_rev = self.expanded_rev.wrapping_add(1);
        cx.notify();
    }

    fn choose(&mut self, id: String, cx: &mut Context<Self>) {
        // The run it belongs to opens with it.
        if self.expanded.insert(id.clone()) {
            self.expanded_rev = self.expanded_rev.wrapping_add(1);
        }
        // Its row may be out of sight, opened now or long ago.
        self.reveal = true;
        self.link_generation += 1;
        self.selected = self.items().iter().find(|i| i.id == id).cloned();
        self.ask_after_read = None;
        self.link_error = None;
        self.close_conversation(cx);
        self.technical = false;
        self.detail_error = None;
        self.load_detail(id, cx);
        cx.notify();
    }

    #[cfg(test)]
    fn is_detail_reading(&self) -> bool {
        self.detail_reading.as_ref().is_some_and(|(g, e, _)| {
            *g == self.detail_generation && *e == self.cancel_epoch.load(Ordering::Acquire)
        })
    }

    fn load_detail(&mut self, id: String, cx: &mut Context<Self>) {
        self.detail_target = Some(id.clone());
        if !self.shown || !self.visible.get() {
            self.detail_owed = Some(id);
            return;
        }
        self.bump_detail_generation();
        self.detail_owed = None;
        let generation = self.detail_generation;
        let epoch = self.cancel_epoch.load(Ordering::Acquire);
        let start_verified = self.verified_seq;
        // The reader remains usable while changed() clears the ledger snapshot:
        // its source survives that refresh.
        self.detail_reading = Some((generation, epoch, id.clone()));
        let source = self.source.clone();
        let pane_visible = Arc::clone(&self.pane_visible);
        let live_detail_generation = Arc::clone(&self.live_detail_generation);
        let cancel_epoch = Arc::clone(&self.cancel_epoch);
        let request_id = id.clone();
        let worker = cx.background_executor().spawn(async move {
            source.detail_while(&request_id, &|| {
                pane_visible.load(Ordering::Acquire)
                    && live_detail_generation.load(Ordering::Acquire) == generation
                    && cancel_epoch.load(Ordering::Acquire) == epoch
            })
        });
        cx.spawn(async move |this, cx| {
            let result = worker.await;
            let _ = this.update(cx, |this, cx| {
                this.finish_detail(id, generation, epoch, start_verified, result, cx);
            });
        })
        .detach();
        if self.shown && self.visible.get() {
            cx.notify();
        }
    }

    fn finish_detail(
        &mut self,
        id: String,
        generation: u64,
        epoch: u64,
        start_verified: u64,
        result: Result<Interaction, Error>,
        cx: &mut Context<Self>,
    ) {
        if self
            .detail_reading
            .as_ref()
            .is_some_and(|(g, e, _)| *g == generation && *e == epoch)
        {
            self.detail_reading = None;
        }
        let current = generation == self.detail_generation
            && epoch == self.cancel_epoch.load(Ordering::Acquire);
        if let Err(error) = result
            && is_binding_refusal(error)
        {
            if current || start_verified == self.verified_seq {
                self.record_binding_refusal();
                if current {
                    self.detail_error = Some(error);
                    if self.detail_target_matches(&id) {
                        self.detail_owed = Some(id);
                    }
                }
                if self.shown && self.visible.get() {
                    cx.notify();
                }
            }
            return;
        }
        if !current {
            // Interrupted by hiding while the same record remained requested:
            // resume when visible or record it as owed for wake().
            if generation == self.detail_generation && self.detail_target_matches(&id) {
                if self.shown && self.visible.get() && !self.binding_refused {
                    self.load_detail(id, cx);
                } else {
                    self.detail_owed = Some(id);
                }
            }
            return;
        }
        match result {
            Ok(item) => {
                self.clear_binding_refusal();
                self.detail_error = None;
                self.selected = Some(item);
            }
            Err(error) => {
                self.detail_error = shown_error(error);
                // Read with the next answer, once the profile's home is back.
                if self.detail_error.is_none() && self.detail_target_matches(&id) {
                    self.detail_owed = Some(id);
                }
            }
        }
        if self.shown && self.visible.get() {
            cx.notify();
        }
    }

    fn pivot(&mut self, cx: &mut Context<Self>) {
        let (Some(item), Some(agent)) = (&self.selected, &self.agent) else {
            return;
        };
        let peer = counterparty(item, agent);
        if peer.kind != "agent" {
            return;
        }
        let Some(id) = peer.id.clone() else {
            return;
        };
        self.back.push((agent.clone(), self.selected.clone()));
        self.agent = Some(id);
        self.scroll = ScrollHandle::new();
        self.direction = Direction::Both;
        self.peer = None;
        self.reveal = true;
        self.close_conversation(cx);
        self.changed(true, cx);
    }

    fn open_reference(
        &mut self,
        kind: agent_interface_roster::conversations::Kind,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = format!("{}\n{}\n{}", self.source.key(), kind.name(), id);
        let visible = self.visible.clone();
        self.open_conversation(
            key,
            move |connection, window, cx| {
                let target = super::conversation::ReferenceTarget {
                    kind,
                    id,
                    connection: connection.clone(),
                };
                Conversation::about_reference(target, visible, window, cx)
            },
            window,
            cx,
        );
    }

    fn ask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.selected.clone().filter(|_| self.snapshot.is_some()) else {
            return;
        };
        if !item.conversation.supported {
            return;
        }
        let key = format!("{}\n{}", self.source.key(), item.id);
        let target = super::conversation::ReferenceTarget {
            kind: agent_interface_roster::conversations::Kind::Interaction,
            id: item.id.clone(),
            connection: self.source.connection().clone(),
        };
        let visible = self.visible.clone();
        let focus = self.agent.clone().unwrap_or_default();
        self.open_conversation(
            key,
            move |_, window, cx| {
                Conversation::about_interaction(&item, &focus, target, visible, window, cx)
            },
            window,
            cx,
        );
    }

    /// Open the conversation kept under `key`, made by `build` from the
    /// source's connection the first time.
    fn open_conversation(
        &mut self,
        key: String,
        build: impl FnOnce(&Connection, &mut Window, &mut Context<Conversation>) -> Conversation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let conversation = if let Some(c) = self.conversations.get(&key, |_| false, cx) {
            c
        } else {
            let c = cx.new(|cx| build(self.source.connection(), window, cx));
            let sub = cx.observe(&c, |_, _, cx| cx.notify());
            let keep = c.clone();
            self.conversations
                .insert(key, c.clone(), Some(sub), |entity| *entity == keep, cx);
            c
        };
        self.close_conversation(cx);
        conversation.update(cx, |c, cx| {
            c.set_active(true, cx);
            c.open_panel(window, cx);
        });
        self.conversation = Some(conversation);
        cx.notify();
    }

    pub fn key(
        &mut self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if key.key == "escape" && (self.custom || self.peer_menu) {
            self.custom = false;
            self.peer_menu = false;
            cx.notify();
            return true;
        }
        if self.custom_start.read(cx).focus.is_focused(window)
            || self.custom_end.read(cx).focus.is_focused(window)
            || self.find.read(cx).focus.is_focused(window)
            || self
                .conversation
                .as_ref()
                .is_some_and(|c| c.read(cx).has_focus(window, cx))
        {
            return false;
        }
        if self.selection.borrow_mut().key(key, cx) {
            return true;
        }
        if key.modifiers.alt
            && !key.modifiers.control
            && !key.modifiers.platform
            && let Ok(n) = key.key.parse::<usize>()
            && (1..=4).contains(&n)
        {
            self.change_window(Preset::ALL[n - 1], cx);
            return true;
        }
        if key.modifiers.modified() {
            return false;
        }
        match key.key.as_str() {
            // At the top, Escape is the pane's: it leaves the view.
            "escape" if self.agent.is_none() && !(!self.split() && self.selected.is_some()) => {
                return false;
            }
            // Side by side, Escape closes the open message, then goes back
            // to the view that opened this one, else leaves.
            "escape" if self.split() => {
                if self.selected.is_some() {
                    self.close_message(cx);
                } else if self.return_on_back {
                    self.back_agent(cx);
                } else {
                    return false;
                }
            }
            "escape" => self.go_back(cx),
            "p" => self.pivot(cx),
            "up" | "down" | "[" | "]" => {
                let delta = if matches!(key.key.as_str(), "up" | "[") {
                    -1
                } else {
                    1
                };
                if self.agent.is_none() {
                    let agents = render::ordered(self);
                    let pos = agents.iter().position(|a| a.agent.id == self.card);
                    let n = step(pos, delta, agents.len());
                    self.card = agents.get(n).and_then(|a| a.agent.id.clone());
                    cx.notify();
                } else {
                    let next_id = self.with_ledger_cache(|cache| {
                        let pos = self
                            .selected
                            .as_ref()
                            .and_then(|s| cache.filtered_pos.get(&s.id).copied());
                        let n = step(pos, delta, cache.filtered.len());
                        cache
                            .filtered
                            .get(n)
                            .map(|&idx| self.items()[idx].id.clone())
                    });
                    if let Some(id) = next_id {
                        self.choose(id, cx);
                    }
                }
            }
            "enter" => {
                if let Some(id) = self.card.clone().filter(|_| self.agent.is_none()) {
                    self.open_agent(id, cx);
                } else if self.selected.is_none()
                    && let Some(id) = self.with_ledger_cache(|cache| {
                        cache
                            .filtered
                            .first()
                            .map(|&idx| self.items()[idx].id.clone())
                    })
                {
                    self.choose(id, cx);
                }
            }
            _ => return false,
        }
        true
    }
}

/// What the pane says of a failed read: nothing while the profile's home is
/// away, which the profile's line says.
fn shown_error(error: Error) -> Option<Error> {
    (!matches!(error, Error::Connection(error) if error.home_is_away())).then_some(error)
}

fn is_binding_refusal(error: Error) -> bool {
    matches!(
        error,
        Error::Connection(
            agent_interface_roster::profiles::Error::BindingRequired
                | agent_interface_roster::profiles::Error::BindingMismatch
        )
    )
}

fn step(position: Option<usize>, delta: isize, count: usize) -> usize {
    position.map_or(0, |pos| {
        (pos as isize + delta).clamp(0, count.saturating_sub(1) as isize) as usize
    })
}

fn coverage_drawn_eq(a: &api::Coverage, b: &api::Coverage) -> bool {
    a.since == b.since
        && a.until == b.until
        && a.capture_started_at == b.capture_started_at
        && a.retained_from == b.retained_from
        && a.body_retained_from == b.body_retained_from
        && a.completeness == b.completeness
        && a.reasons == b.reasons
        && a.declared_scope == b.declared_scope
        && a.truncated == b.truncated
        && a.state_history == b.state_history
        && a.message_intervals == b.message_intervals
        && a.quiet_scope == b.quiet_scope
}

fn summary_drawn_eq(a: &api::Summary, b: &api::Summary) -> bool {
    a.schema_version == b.schema_version
        && a.items == b.items
        && coverage_drawn_eq(&a.coverage, &b.coverage)
        && a.conversation_supported == b.conversation_supported
}

fn history_drawn_eq(a: &api::InteractionPage, b: &api::InteractionPage) -> bool {
    a.schema_version == b.schema_version
        && a.items == b.items
        && a.next_cursor == b.next_cursor
        && coverage_drawn_eq(&a.coverage, &b.coverage)
}

fn span_drawn_eq(a: &api::ObservedStateSpan, b: &api::ObservedStateSpan) -> bool {
    a.id == b.id
        && a.agent_id == b.agent_id
        && a.name_at_observation == b.name_at_observation
        && a.since == b.since
        && a.until == b.until
        && a.state == b.state
        && a.reason == b.reason
        && a.first_observed_at == b.first_observed_at
        && a.basis == b.basis
        && a.time_basis == b.time_basis
        && a.evidence == b.evidence
}

fn states_drawn_eq(a: &api::StateSpanPage, b: &api::StateSpanPage) -> bool {
    a.schema_version == b.schema_version
        && a.coverage == b.coverage
        && a.next_cursor == b.next_cursor
        && a.items.len() == b.items.len()
        && a.items
            .iter()
            .zip(&b.items)
            .all(|(x, y)| span_drawn_eq(x, y))
}

/// Compare what two snapshots draw without cloning them, ignoring server
/// snapshot tokens, coverage computation time, and span observation bookkeeping.
fn snapshot_drawn_eq(a: Option<&Snapshot>, b: Option<&Snapshot>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            summary_drawn_eq(&a.summary, &b.summary)
                && match (&a.history, &b.history) {
                    (None, None) => true,
                    (Some(x), Some(y)) => history_drawn_eq(x, y),
                    _ => false,
                }
                && match (&a.states, &b.states) {
                    (None, None) => true,
                    (Some(x), Some(y)) => states_drawn_eq(x, y),
                    _ => false,
                }
                && a.state_error == b.state_error
        }
        _ => false,
    }
}

fn snapshot_message_ids(snapshot: &Snapshot) -> Box<dyn Iterator<Item = &str> + '_> {
    if let Some(history) = &snapshot.history {
        Box::new(history.items.iter().map(|item| item.id.as_str()))
    } else {
        Box::new(
            snapshot
                .summary
                .items
                .iter()
                .flat_map(|agent| agent.ticks.iter().map(|tick| tick.interaction_id.as_str())),
        )
    }
}

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests {
    use super::*;
    use crate::desktop::views::{
        Section,
        test_core::{BoundViewHarness, FakeCore, FakeReply},
    };
    use agent_interface_roster::views::epoch_seconds;
    use serde_json::Value;

    fn query_span_seconds(path: &str) -> f64 {
        let query = path.split_once('?').expect("query string").1;
        let mut since = None;
        let mut until = None;
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                let decoded = v
                    .replace("%3A", ":")
                    .replace("%3a", ":")
                    .replace("%2B", "+")
                    .replace("%2b", "+");
                match k {
                    "since" => since = Some(epoch_seconds(&decoded).expect("valid since")),
                    "until" => until = Some(epoch_seconds(&decoded).expect("valid until")),
                    _ => {}
                }
            }
        }
        until.expect("until param") - since.expect("since param")
    }

    fn summary_fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../../../roster/tests/fixtures/interactions/summary.json"
        ))
        .expect("interactions summary fixture")
    }

    fn history_fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../../../roster/tests/fixtures/interactions/history.json"
        ))
        .expect("interactions history fixture")
    }

    fn detail_fixture() -> Value {
        let mut detail: Value = serde_json::from_str(include_str!(
            "../../../../roster/tests/fixtures/interactions/detail.json"
        ))
        .expect("interactions detail fixture");
        detail["body"]["text"] =
            Value::String("Detail-only full body from /api/interactions/{id}.".into());
        detail
    }

    fn state_spans_fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../../../roster/tests/fixtures/interactions/state-spans.json"
        ))
        .expect("interactions state-spans fixture")
    }

    fn open_interactions(
        label: &str,
        setup: impl FnOnce(&FakeCore),
        cx: &mut gpui::TestAppContext,
    ) -> BoundViewHarness {
        let mut harness = BoundViewHarness::open_section(
            label,
            Section::Interactions,
            move |core| {
                core.route_prefix(
                    "GET",
                    "/api/interactions/summary?",
                    FakeReply::ok(summary_fixture()),
                );
                core.route_prefix(
                    "GET",
                    "/api/interactions?",
                    FakeReply::ok(history_fixture()),
                );
                core.route_prefix(
                    "GET",
                    "/api/interactions/state-spans?",
                    FakeReply::ok(state_spans_fixture()),
                );
                core.route(
                    "GET",
                    "/api/interactions/11111111111111111111111111111111",
                    FakeReply::ok(detail_fixture()),
                );
                setup(core);
            },
            cx,
        );
        let summary_req =
            harness.drive_until_request_prefix(0, "GET", "/api/interactions/summary?");
        assert!(
            summary_req
                .path
                .starts_with("/api/interactions/summary?since=")
        );
        assert!(summary_req.path.contains("&until="));
        harness.wait_until(|pane, cx| {
            pane.interactions.as_ref().is_some_and(|v| {
                let v = v.read(cx);
                !v.is_reading() && (v.snapshot.is_some() || v.error.is_some())
            })
        });
        harness.draw();
        harness
    }

    #[gpui::test]
    fn opening_agent_in_interactions_loads_ledger_history(cx: &mut gpui::TestAppContext) {
        let mut harness = open_interactions("inter-agent-ledger", |_| {}, cx);
        let expected_snapshot = summary_fixture()["snapshot"].as_str().unwrap().to_owned();
        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_agent("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), cx)
            });
        });
        let req = harness.drive_until_request_prefix(since, "GET", "/api/interactions?");
        assert!(req.path.starts_with("/api/interactions?since="));
        assert!(req.path.contains("&until="));
        assert!(
            req.path
                .contains("&agent_id=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        assert!(req.path.contains("&direction=both&limit=200"));
        assert!(
            req.path.contains(&format!("&snapshot={expected_snapshot}")),
            "expected summary snapshot in ledger query: {}",
            req.path
        );
        harness.wait_until(|pane, cx| {
            pane.interactions.as_ref().is_some_and(|v| {
                let v = v.read(cx);
                !v.is_reading()
                    && v.snapshot
                        .as_ref()
                        .and_then(|s| s.history.as_ref())
                        .is_some_and(|h| !h.items.is_empty())
            })
        });
        let after_requests = harness.core.requests();
        assert!(
            after_requests[since..]
                .iter()
                .all(|req| !req.path.starts_with("/api/interactions/summary?")),
            "open_agent on the same fresh window should reuse summary without refetching: {:?}",
            &after_requests[since..]
        );
        harness.draw();
        harness.finish();
    }

    #[gpui::test]
    fn selecting_interaction_fetches_detail_into_reader(cx: &mut gpui::TestAppContext) {
        let mut harness = open_interactions("inter-select-detail", |_| {}, cx);
        let agent_since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_agent("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), cx)
            });
        });
        let ledger_req =
            harness.drive_until_request_prefix(agent_since, "GET", "/api/interactions?");
        assert!(ledger_req.path.starts_with("/api/interactions?since="));
        assert!(
            ledger_req
                .path
                .contains("&agent_id=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
        );
        harness.wait_until(|pane, cx| {
            pane.interactions.as_ref().is_some_and(|v| {
                v.read(cx)
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.history.as_ref())
                    .is_some()
            })
        });

        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.choose("11111111111111111111111111111111".into(), cx)
            });
        });
        harness.drive_until_request(
            since,
            "GET",
            "/api/interactions/11111111111111111111111111111111",
        );
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_detail_reading() && v.selected.is_some()
        });
        harness.draw();
        assert_eq!(
            harness.read(|pane, cx| {
                pane.interactions
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .selected
                    .as_ref()
                    .unwrap()
                    .body
                    .text
                    .clone()
            }),
            Some("Detail-only full body from /api/interactions/{id}.".into())
        );
        harness.finish();
    }

    #[gpui::test]
    fn back_names_a_pivoted_agent_missing_from_the_summary(cx: &mut gpui::TestAppContext) {
        let mut harness = open_interactions("inter-back-name", |_| {}, cx);
        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_agent("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), cx)
            });
        });
        harness.drive_until_request_prefix(since, "GET", "/api/interactions?");
        harness.wait_until(|pane, cx| {
            pane.interactions.as_ref().is_some_and(|v| {
                v.read(cx)
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.history.as_ref())
                    .is_some()
            })
        });
        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.choose("11111111111111111111111111111111".into(), cx)
            });
        });
        harness.drive_until_request(
            since,
            "GET",
            "/api/interactions/11111111111111111111111111111111",
        );
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_detail_reading() && v.selected.is_some()
        });
        // Coordinator to researcher, absent from the summary, and back.
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.pivot(cx);
                v.pivot(cx);
            });
        });
        let back = harness.read(|pane, cx| {
            let view = pane.interactions.as_ref().unwrap().read(cx);
            render::back_name(view).to_owned()
        });
        assert_eq!(back, "researcher");
        harness.finish();
    }

    /// The smallest window leaves the view 320 wide.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn every_time_window_can_be_chosen_in_a_slim_view(cx: &mut gpui::TestAppContext) {
        let mut harness = open_interactions("inter-slim", |_| {}, cx);
        harness
            .visual
            .simulate_resize(gpui::size(gpui::px(320.), gpui::px(420.)));
        harness.draw();
        harness.draw();
        // The button that closes the view lies over the end.
        let end = gpui::px(320. - crate::desktop::design::tokens().size.quick_actions);
        for choice in [
            "interaction-window-0",
            "interaction-window-1",
            "interaction-window-2",
            "interaction-window-3",
        ] {
            let choice = harness.visual.debug_bounds(choice).unwrap();
            assert!(
                choice.left() >= gpui::px(0.) && choice.right() <= end,
                "{choice:?}"
            );
        }
        harness.click("interaction-window-3");
        assert!(harness.read(|pane, cx| pane.interactions.as_ref().unwrap().read(cx).custom));
        harness.finish();
    }

    #[gpui::test]
    fn changing_interactions_window_preset_refetches_wider_range(cx: &mut gpui::TestAppContext) {
        let mut harness = open_interactions("inter-window-preset", |_| {}, cx);
        let initial_req =
            harness.drive_until_request_prefix(0, "GET", "/api/interactions/summary?");
        assert_eq!(query_span_seconds(&initial_req.path), 25_200.0);
        let initial_start =
            harness.read(|pane, cx| pane.interactions.as_ref().unwrap().read(cx).window.start);
        // A counterparty chosen here stays clearable in a window where the
        // agent spoke only with another one.
        harness
            .visual
            .simulate_resize(gpui::size(gpui::px(1240.0), gpui::px(800.0)));
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_agent("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), cx)
            });
        });
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.items().is_empty()
        });
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, _| {
                v.peer = Some("owner".into());
                v.peer_name = "You".into();
            });
        });
        let mut other = history_fixture();
        other["items"]
            .as_array_mut()
            .unwrap()
            .retain(|m| m["id"] == "11111111111111111111111111111111");
        harness
            .core
            .route_prefix("GET", "/api/interactions?", FakeReply::ok(other));

        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            pane.interactions
                .clone()
                .unwrap()
                .update(cx, |v, cx| v.change_window(Preset::Day, cx));
        });
        let wider_req =
            harness.drive_until_request_prefix(since, "GET", "/api/interactions/summary?");
        assert!(
            wider_req
                .path
                .starts_with("/api/interactions/summary?since=")
        );
        assert!(wider_req.path.contains("&until="));
        assert_ne!(wider_req.path, initial_req.path);
        assert_eq!(query_span_seconds(&wider_req.path), 86_400.0);
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_reading() && v.snapshot.is_some()
        });
        harness.draw();
        let wider_start =
            harness.read(|pane, cx| pane.interactions.as_ref().unwrap().read(cx).window.start);
        assert!(wider_start < initial_start);
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_reading() && v.items().len() == 1
        });
        harness.draw();
        harness.draw();
        // Clicks need the debug build's element selectors.
        #[cfg(debug_assertions)]
        {
            harness.click("interaction-peers");
            harness.click("interaction-peer-all");
            harness.read(|pane, cx| {
                let v = pane.interactions.as_ref().unwrap().read(cx);
                assert!(v.peer.is_none());
                assert_eq!(v.with_ledger_cache(|cache| cache.filtered.len()), 1);
            });
        }
        harness.finish();
    }

    #[gpui::test]
    fn interactions_forbidden_response_surfaces_error_state(cx: &mut gpui::TestAppContext) {
        let harness = open_interactions(
            "inter-forbidden",
            |core| {
                core.route_prefix("GET", "/api/interactions/summary?", FakeReply::raw(403, ""));
            },
            cx,
        );
        assert_eq!(
            harness.read(|pane, cx| pane.interactions.as_ref().unwrap().read(cx).error),
            Some(Error::Forbidden)
        );
        harness.finish();
    }

    #[gpui::test]
    fn interactions_stay_while_the_home_moves_and_one_opened_is_read_after(
        cx: &mut gpui::TestAppContext,
    ) {
        const ID: &str = "11111111111111111111111111111111";
        let mut harness = open_interactions("inter-home-moves", |_| {}, cx);
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_agent("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), cx)
            });
        });
        let settled = |pane: &crate::desktop::views::ViewPane, cx: &gpui::App| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_reading() && !v.is_continuing() && !v.is_detail_reading() && v.snapshot.is_some()
        };
        harness.wait_until(settled);
        harness.core.set_away(true);
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.choose(ID.into(), cx);
                v.refresh(cx);
            });
        });
        harness.wait_until(settled);
        harness.read(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            assert_eq!((v.error, v.detail_error), (None, None));
            assert_eq!(v.detail_owed.as_deref(), Some(ID));
        });
        harness.core.set_away(false);
        let since = harness.core.request_cursor();
        harness.update(|pane, _, cx| {
            let interactions = pane.interactions.clone().unwrap();
            interactions.update(cx, |v, cx| v.refresh(cx));
        });
        harness.drive_until_request(since, "GET", &format!("/api/interactions/{ID}"));
        harness.finish();
    }

    #[gpui::test]
    fn detail_binding_refusal_clears_and_blocks_pending_activity(cx: &mut gpui::TestAppContext) {
        let mut harness = open_interactions("inter-detail-binding-refusal", |_| {}, cx);
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_agent("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), cx)
            });
        });
        harness.wait_until(|pane, cx| {
            pane.interactions.as_ref().is_some_and(|v| {
                let v = v.read(cx);
                !v.is_reading()
                    && v.snapshot
                        .as_ref()
                        .and_then(|s| s.history.as_ref())
                        .is_some()
            })
        });
        // Seed a pending snapshot and make detail return a profile binding mismatch.
        harness.core.route(
            "GET",
            "/api/interactions/11111111111111111111111111111111",
            FakeReply::raw(409, r#"{"detail":{"code":"binding_mismatch"}}"#),
        );
        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                let snap = v.snapshot.clone().unwrap();
                v.pending = Some(Pending::New {
                    snapshot: snap,
                    window: v.window,
                    count: 2,
                    at: std::time::Instant::now(),
                });
                v.choose("11111111111111111111111111111111".into(), cx);
            });
        });
        harness.drive_until_request(
            since,
            "GET",
            "/api/interactions/11111111111111111111111111111111",
        );
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_detail_reading() && v.detail_error.is_some()
        });
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                assert!(v.binding_refused);
                assert!(v.pending.is_none());
                assert_eq!(
                    v.detail_error,
                    Some(Error::Connection(
                        agent_interface_roster::profiles::Error::BindingMismatch
                    ))
                );
                // Even if pending were present, accept_new must refuse and clear it while refused.
                let snap = v.snapshot.clone().unwrap();
                let before_rev = v.snapshot_rev;
                v.pending = Some(Pending::New {
                    snapshot: snap,
                    window: v.window,
                    count: 1,
                    at: std::time::Instant::now(),
                });
                v.accept_new(cx);
                assert!(v.pending.is_none());
                assert_eq!(v.snapshot_rev, before_rev);
            });
        });
        harness.finish();
    }

    #[gpui::test]
    fn expired_cursor_offers_reload_without_fake_new_count_and_preserves_reveal(
        cx: &mut gpui::TestAppContext,
    ) {
        let summary = summary_fixture();
        let snapshot_token = summary["snapshot"].as_str().unwrap().to_owned();
        let mut page1 = history_fixture();
        page1["snapshot"] = Value::String(snapshot_token.clone());
        page1["next_cursor"] = Value::String("expired-cursor".into());
        let mut full_history = history_fixture();
        full_history["snapshot"] = Value::String(snapshot_token);
        let mut extra = full_history["items"][0].clone();
        extra["id"] = Value::String("99999999999999999999999999999999".into());
        extra["conversation"]["artifact_id"] =
            Value::String("99999999999999999999999999999999".into());
        full_history["items"].as_array_mut().unwrap().push(extra);

        let mut harness = open_interactions(
            "inter-expired-cursor",
            |core| {
                core.route_prefix("GET", "/api/interactions?", FakeReply::ok(page1));
            },
            cx,
        );
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_agent("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), cx);
                v.reveal = true;
            });
        });
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_reading() && !v.is_continuing() && v.expired_snapshot
        });
        harness.draw();
        harness.read(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            assert!(v.expired_snapshot);
            assert!(v.is_loading_more());
            assert!(v.reveal, "pending reveal must survive expired-cursor state");
        });

        harness
            .core
            .route_prefix("GET", "/api/interactions?", FakeReply::ok(full_history));
        harness.update(|pane, _, cx| {
            pane.interactions
                .clone()
                .unwrap()
                .update(cx, |v, cx| v.refresh(cx));
        });
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_reading() && v.pending.is_some()
        });
        harness.read(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            assert!(
                matches!(v.pending, Some(Pending::Reload { .. })),
                "expired-cursor recovery must offer Pending::Reload instead of a fake new count"
            );
            assert!(v.reveal);
        });
        harness.update(|pane, _, cx| {
            pane.interactions
                .clone()
                .unwrap()
                .update(cx, |v, cx| v.accept_new(cx));
        });
        harness.read(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            assert!(!v.expired_snapshot);
            assert!(v.pending.is_none());
            assert!(
                v.items()
                    .iter()
                    .any(|item| item.id == "99999999999999999999999999999999")
            );
        });
        harness.finish();
    }

    #[gpui::test]
    fn hiding_pane_cancels_active_interactions_and_wake_resumes_incomplete_snapshot(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut harness = open_interactions("inter-hide-cancel-wake", |_| {}, cx);
        let mut full_history = history_fixture();
        let expected_snapshot = summary_fixture()["snapshot"].as_str().unwrap().to_owned();
        full_history["snapshot"] = Value::String(expected_snapshot);
        let mut extra = full_history["items"][0].clone();
        extra["id"] = Value::String("88888888888888888888888888888888".into());
        extra["conversation"]["artifact_id"] =
            Value::String("88888888888888888888888888888888".into());
        full_history["items"] = serde_json::json!([extra]);

        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_agent("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), cx)
            });
        });
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_reading()
                && v.snapshot
                    .as_ref()
                    .and_then(|s| s.history.as_ref())
                    .is_some()
        });

        // Simulate an active continuation over a retained page-1 snapshot, then hide the pane.
        let epoch_before = harness.read(|pane, cx| {
            pane.interactions
                .as_ref()
                .unwrap()
                .read(cx)
                .cancel_epoch
                .load(Ordering::Acquire)
        });
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, _| {
                if let Some(history) = v.snapshot.as_mut().and_then(|s| s.history.as_mut()) {
                    history.next_cursor = Some("page-2".into());
                }
                v.incomplete_pages = true;
                v.continuing = Some((v.generation, epoch_before));
            });
            let _ = pane.set_visible(false, true, cx);
        });
        harness.read(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            assert!(!v.pane_visible.load(Ordering::Acquire));
            assert_eq!(v.cancel_epoch.load(Ordering::Acquire), epoch_before + 1);
            assert!(!v.is_continuing());
            assert!(v.incomplete_pages);
        });

        // Reopen the pane and wake: it must resume continuation from the retained cursor.
        harness
            .core
            .route_prefix("GET", "/api/interactions?", FakeReply::ok(full_history));
        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            let _ = pane.set_visible(true, false, cx);
            pane.wake(cx);
        });
        let req = harness.drive_until_request_prefix(since, "GET", "/api/interactions?");
        assert!(req.path.contains("cursor=page-2"), "path: {}", req.path);
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_continuing() && !v.incomplete_pages
        });
        harness.read(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            assert!(
                v.items()
                    .iter()
                    .any(|item| item.id == "88888888888888888888888888888888")
            );
        });
        harness.finish();
    }

    #[gpui::test]
    fn reopening_wide_interactions_auto_selects_agent_on_wake(cx: &mut gpui::TestAppContext) {
        let mut harness = open_interactions("inter-wide-wake", |_| {}, cx);
        let wide = crate::desktop::design::tokens().size.quick_split + 100.0;
        harness.update(|pane, _, cx| {
            let _ = pane.set_visible(false, true, cx);
            pane.interactions.clone().unwrap().update(cx, |v, _| {
                v.width.set(wide);
                v.agent = None;
            });
            let _ = pane.set_visible(true, false, cx);
            pane.wake(cx);
        });
        harness.read(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            assert_eq!(v.agent.as_deref(), Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
        });
        harness.finish();
    }

    #[gpui::test]
    fn an_open_message_takes_the_view_alone_without_room_beside_the_messages(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut harness = open_interactions("inter-open-alone", |_| {}, cx);
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_agent("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), cx)
            });
        });
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.items().is_empty()
        });
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, _| {
                let size = &crate::desktop::design::tokens().size;
                v.width.set(size.quick_split + 100.0);
                assert!(v.split());
                v.selected = v.items().first().cloned();
                assert!(!v.split());
                v.width.set(size.quick_messages + size.quick_reader);
                assert!(v.split());
            });
        });
        harness.finish();
    }

    /// A message of several lines opens on one line of its row.
    #[gpui::test]
    fn a_message_of_several_lines_keeps_its_row_to_one(cx: &mut gpui::TestAppContext) {
        let mut harness = open_interactions("inter-one-line", |_| {}, cx);
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_agent("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), cx)
            });
        });
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.items().is_empty()
        });
        let mut heights = |preview: &str| -> Vec<gpui::Pixels> {
            let ids = harness.update(|pane, _, cx| {
                pane.interactions.clone().unwrap().update(cx, |v, cx| {
                    let page = v.snapshot.as_mut().unwrap().history.as_mut().unwrap();
                    for item in &mut page.items {
                        item.preview = preview.into();
                    }
                    cx.notify();
                    page.items.iter().map(|i| i.id.clone()).collect::<Vec<_>>()
                })
            });
            harness.draw();
            ids.into_iter()
                .filter_map(|id| {
                    let drawn: &'static str = format!("interaction-preview-text-{id}").leak();
                    Some(harness.visual.debug_bounds(drawn)?.size.height)
                })
                .collect()
        };
        let one = heights("The fix is in.");
        assert!(!one.is_empty(), "no preview drawn");
        assert_eq!(
            heights("The fix is in.\n\n- One coder\n- Two reviewers"),
            one
        );
        harness.finish();
    }

    #[gpui::test]
    fn a_running_swarm_sits_under_the_agent_that_started_it(cx: &mut gpui::TestAppContext) {
        let mut harness = open_interactions("inter-swarm-rows", |_| {}, cx);
        let identity = harness.core.connection().identity().clone();
        let swarm = |name: &str, member: &str| agent_interface_roster::Swarm {
            name: name.into(),
            initiator: "writer".into(),
            members: vec![member.into()],
            integration: None,
        };
        let agents = crate::desktop::agent_status::LiveAgents::for_identity(
            identity,
            agent_interface_roster::Snapshot {
                swarms: vec![swarm("fix-7", "coordinator"), swarm("quiet-8", "scout")],
                swarms_read: true,
                ..Default::default()
            },
        );
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, _| {
                v.agents = agents;
                // A member that has not spoken yet, and an earlier writer
                // that was retired.
                let items = &mut v.snapshot.as_mut().unwrap().summary.items;
                let writer = items.iter().find(|a| a.agent.name == "writer").unwrap();
                let mut scout = writer.clone();
                scout.agent.name = "scout".into();
                scout.agent.id = Some("d".repeat(32));
                let mut retired = writer.clone();
                retired.agent.id = Some("e".repeat(32));
                retired.agent.retired = true;
                items.extend([scout, retired]);
                let led: Vec<_> = render::led(v)
                    .iter()
                    .map(|lead| {
                        let swarms: Vec<_> = lead
                            .swarms
                            .iter()
                            .map(|(s, members)| {
                                let names: Vec<_> =
                                    members.iter().map(|m| m.agent.name.as_str()).collect();
                                (s.name.clone(), names.join(" "))
                            })
                            .collect();
                        (lead.agent.agent.name.clone(), swarms)
                    })
                    .collect();
                // The member is listed under its swarm, not beside the agent
                // that started it; a quiet swarm leaves its member listed, and
                // only the live writer has the swarm.
                assert_eq!(
                    led,
                    vec![
                        ("scout".to_owned(), vec![]),
                        (
                            "writer".to_owned(),
                            vec![("fix-7".to_owned(), "coordinator".to_owned())]
                        ),
                        ("writer".to_owned(), vec![]),
                    ]
                );
            });
        });
        harness.draw();
        harness.finish();
    }

    #[gpui::test]
    fn too_narrow_for_both_a_discussion_takes_the_open_messages_place(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut harness = open_interactions("inter-narrow-discussion", |_| {}, cx);
        harness
            .visual
            .simulate_resize(gpui::size(gpui::px(600.0), gpui::px(800.0)));
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_agent("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), cx)
            });
        });
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.items().is_empty()
        });
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_discussion("11111111111111111111111111111111".into(), cx)
            });
        });
        harness.draw();
        harness.draw();
        let conversation = harness.read(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            assert!(!v.split());
            assert!(v.discussion_open(cx));
            let conversation = v.conversation.clone().unwrap();
            assert!(conversation.read(cx).fills, "the discussion fills the view");
            conversation
        });
        // Closing the discussion brings back the message it was about.
        harness.update(|_, _, cx| conversation.update(cx, |c, cx| c.request_toggle(cx)));
        harness.draw();
        harness.draw();
        harness.read(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            assert!(!v.discussion_open(cx));
            assert_eq!(
                v.selected.as_ref().map(|m| m.id.as_str()),
                Some("11111111111111111111111111111111")
            );
        });
        harness.finish();
    }

    #[gpui::test]
    fn stale_detail_and_link_binding_refusals_invalidate_pending_activity(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut harness = open_interactions("inter-stale-refusals", |_| {}, cx);
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_agent("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), cx)
            });
        });
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_reading()
                && v.snapshot
                    .as_ref()
                    .and_then(|s| s.history.as_ref())
                    .is_some()
        });

        // 1. Detail binding refusal arriving after close_message() still invalidates pending
        //    (deterministic completion without scheduler/timeout races).
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                let snap = v.snapshot.clone().unwrap();
                let generation = v.detail_generation + 1;
                let epoch = v.cancel_epoch.load(Ordering::Acquire);
                let start_verified = v.verified_seq;
                v.detail_generation = generation;
                v.pending = Some(Pending::New {
                    snapshot: snap,
                    window: v.window,
                    count: 1,
                    at: std::time::Instant::now(),
                });
                v.close_message(cx);
                // Before the delayed refusal arrives, refusal is not yet set and pending remains.
                assert!(!v.binding_refused);
                assert!(v.pending.is_some());
                v.finish_detail(
                    "11111111111111111111111111111111".into(),
                    generation,
                    epoch,
                    start_verified,
                    Err(Error::Connection(
                        agent_interface_roster::profiles::Error::BindingMismatch,
                    )),
                    cx,
                );
                assert!(v.binding_refused);
                assert!(v.pending.is_none());
            });
        });

        // 1b. A current detail refusal is still honored even if a concurrent poll advanced verified_seq.
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.clear_binding_refusal();
                let snap = v.snapshot.clone().unwrap();
                let generation = v.detail_generation;
                let epoch = v.cancel_epoch.load(Ordering::Acquire);
                let start_verified = v.verified_seq;
                // Simulate a concurrent poll completing and advancing verified_seq.
                v.clear_binding_refusal();
                v.pending = Some(Pending::New {
                    snapshot: snap,
                    window: v.window,
                    count: 2,
                    at: std::time::Instant::now(),
                });
                v.finish_detail(
                    "11111111111111111111111111111111".into(),
                    generation,
                    epoch,
                    start_verified,
                    Err(Error::Connection(
                        agent_interface_roster::profiles::Error::BindingMismatch,
                    )),
                    cx,
                );
                assert!(v.binding_refused);
                assert!(v.pending.is_none());
                assert_eq!(
                    v.detail_error,
                    Some(Error::Connection(
                        agent_interface_roster::profiles::Error::BindingMismatch
                    ))
                );
            });
        });

        // 2. Failed state-only continuation (transport error -> state_error) must NOT clear refusal
        //    or its visible binding-refusal diagnostic.
        harness.core.route_prefix(
            "GET",
            "/api/interactions/state-spans?",
            FakeReply::raw(500, ""),
        );
        let state_since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.error = Some(Error::Connection(
                    agent_interface_roster::profiles::Error::BindingMismatch,
                ));
                let mut seed = v.snapshot.clone().unwrap();
                if let Some(states) = seed.states.as_mut() {
                    states.next_cursor = Some("state-p2".into());
                }
                v.snapshot = Some(seed.clone());
                v.incomplete_pages = true;
                let generation = v.generation;
                let window = v.window;
                v.spawn_continue(generation, window, seed, cx);
            });
        });
        harness.drive_until_request_prefix(state_since, "GET", "/api/interactions/state-spans?");
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_continuing() && !v.incomplete_pages
        });
        harness.read(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            assert!(
                v.binding_refused,
                "failed state-only continuation must not clear binding_refused"
            );
            assert_eq!(
                v.error,
                Some(Error::Connection(
                    agent_interface_roster::profiles::Error::BindingMismatch
                ))
            );
        });

        // 3. Linked-answer binding refusal invalidates link_generation and clears pending even when deselected.
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.clear_binding_refusal();
                let snap = v.snapshot.clone().unwrap();
                let verified_seq = v.verified_seq;
                let link_gen = v.link_generation;
                v.pending = Some(Pending::New {
                    snapshot: snap,
                    window: v.window,
                    count: 3,
                    at: std::time::Instant::now(),
                });
                let epoch = v.cancel_epoch.load(Ordering::Acquire);
                v.link_failed(
                    AnswerError::BindingRefused,
                    999,
                    epoch,
                    "11111111111111111111111111111111",
                    verified_seq,
                    cx,
                );
                assert!(v.binding_refused);
                assert!(v.pending.is_none());
                assert!(v.link_generation > link_gen);
                // Hiding invalidates link ownership for any earlier visit's epoch.
                v.clear_binding_refusal();
                v.selected = v.items().first().cloned();
                let current_req = v.link_generation;
                let current_epoch = v.cancel_epoch.load(Ordering::Acquire);
                assert!(v.is_selected(
                    "11111111111111111111111111111111",
                    current_req,
                    current_epoch
                ));
                v.set_pane_visible(false);
                v.set_pane_visible(true);
                assert!(!v.is_selected(
                    "11111111111111111111111111111111",
                    current_req,
                    current_epoch
                ));
            });
        });
        harness.finish();
    }

    #[gpui::test]
    fn expired_cursor_recovery_preserves_frozen_window_and_hiding_resumes_detail_on_wake(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut harness = open_interactions("inter-expired-window-detail-wake", |_| {}, cx);
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_agent("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), cx)
            });
        });
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_reading()
                && v.snapshot
                    .as_ref()
                    .and_then(|s| s.history.as_ref())
                    .is_some()
        });

        // Shift the displayed relative window back by 60s and mark it expired;
        // recovery must fetch the original frozen window rather than advancing.
        let frozen_window = harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.window = TimeWindow::new(Preset::SevenHours, v.window.end - 60.0);
                v.expired_snapshot = true;
                let w = v.window;
                v.refresh(cx);
                w
            })
        });
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_reading() && v.pending.is_some()
        });
        harness.read(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            match &v.pending {
                Some(Pending::Reload { window, .. }) => assert_eq!(*window, frozen_window),
                other => panic!(
                    "expected Pending::Reload on frozen window, got {:?}",
                    other.as_ref().map(Pending::summary_key)
                ),
            }
        });

        // Hide while a linked-message detail (outside the loaded ledger, so
        // selected is still None) is in flight, then reopen and wake:
        // pay_detail must resume the interrupted detail fetch via detail_target.
        let mut outside = detail_fixture();
        outside["id"] = Value::String("77777777777777777777777777777777".into());
        outside["conversation"]["artifact_id"] =
            Value::String("77777777777777777777777777777777".into());
        harness.core.route(
            "GET",
            "/api/interactions/77777777777777777777777777777777",
            FakeReply::ok(outside),
        );
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, _| {
                let id = "77777777777777777777777777777777".to_owned();
                v.selected = None;
                v.detail_target = Some(id.clone());
                let epoch = v.cancel_epoch.load(Ordering::Acquire);
                v.detail_reading = Some((v.detail_generation, epoch, id));
            });
            let _ = pane.set_visible(false, true, cx);
        });
        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            let _ = pane.set_visible(true, false, cx);
            pane.wake(cx);
        });
        harness.drive_until_request(
            since,
            "GET",
            "/api/interactions/77777777777777777777777777777777",
        );
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_detail_reading()
                && v.selected.as_ref().map(|s| s.id.as_str())
                    == Some("77777777777777777777777777777777")
        });
        harness.finish();
    }

    #[gpui::test]
    fn find_guards_arrows_and_escape_in_find_or_custom_range_returns_focus(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut harness = open_interactions("inter-find-escape", |_| {}, cx);
        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            pane.interactions.clone().unwrap().update(cx, |v, cx| {
                v.open_agent("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), cx)
            });
        });
        harness.drive_until_request_prefix(since, "GET", "/api/interactions?");
        harness.wait_until(|pane, cx| {
            let v = pane.interactions.as_ref().unwrap().read(cx);
            !v.is_reading()
                && v.snapshot
                    .as_ref()
                    .and_then(|s| s.history.as_ref())
                    .is_some()
        });
        harness.draw();

        let focus_events = Rc::new(Cell::new(0usize));
        let counted = focus_events.clone();
        let _sub = harness.update(|_, _, cx| {
            cx.subscribe(
                &cx.entity(),
                move |_, _, event: &super::super::ViewEvent, _| {
                    if matches!(event, super::super::ViewEvent::Focus) {
                        counted.set(counted.get() + 1);
                    }
                },
            )
        });

        // Focusing `find` blocks arrow navigation and Escape returns focus to the view.
        let down = gpui::Keystroke::parse("down").unwrap();
        let handled = harness.update(|pane, window, cx| {
            let view = pane.interactions.clone().unwrap();
            let focus = view.read(cx).find.read(cx).focus.clone();
            window.focus(&focus, cx);
            view.update(cx, |v, cx| v.key(&down, window, cx))
        });
        assert!(
            !handled,
            "down arrow must not navigate while find is focused"
        );
        assert!(harness.read(|pane, cx| {
            pane.interactions
                .as_ref()
                .unwrap()
                .read(cx)
                .selected
                .is_none()
        }));

        harness.update(|pane, _, cx| {
            let find = pane.interactions.as_ref().unwrap().read(cx).find.clone();
            find.update(cx, |_, cx| cx.emit(crate::desktop::name::NameEvent::Cancel));
        });
        harness.visual.run_until_parked();
        assert_eq!(focus_events.get(), 1);

        // Moving focus between Start and End inside the custom range popover
        // must keep the popover open; Escape closes it and returns focus.
        // Activate the test window so GPUI actually fires on_blur callbacks.
        harness.update(|pane, window, cx| {
            window.activate_window();
            let view = pane.interactions.clone().unwrap();
            view.update(cx, |v, cx| {
                v.custom = true;
                cx.notify();
            });
            let start_focus = view.read(cx).custom_start.read(cx).focus.clone();
            window.focus(&start_focus, cx);
        });
        harness.draw();
        harness.visual.run_until_parked();
        harness.update(|pane, window, cx| {
            let view = pane.interactions.clone().unwrap();
            let end_focus = view.read(cx).custom_end.read(cx).focus.clone();
            window.focus(&end_focus, cx);
        });
        harness.draw();
        harness.visual.run_until_parked();
        assert!(
            harness.read(|pane, cx| pane.interactions.as_ref().unwrap().read(cx).custom),
            "moving focus from Start to End must not dismiss custom range popover"
        );
        assert_eq!(focus_events.get(), 1);

        harness.update(|pane, _, cx| {
            let end = pane
                .interactions
                .as_ref()
                .unwrap()
                .read(cx)
                .custom_end
                .clone();
            end.update(cx, |_, cx| cx.emit(crate::desktop::name::NameEvent::Cancel));
        });
        harness.visual.run_until_parked();
        assert!(harness.read(|pane, cx| !pane.interactions.as_ref().unwrap().read(cx).custom));
        assert_eq!(focus_events.get(), 2);

        harness.finish();
    }
}
