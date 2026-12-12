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
use gpui::{Context, Entity, ScrollHandle, Subscription, Task, Window, prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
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

    fn read(&self, since: &str, until: &str, agent: Option<&str>) -> Result<Snapshot, Error> {
        api::Client::new(self.connection().clone()).read(since, until, agent)
    }

    fn detail(&self, id: &str) -> Result<Interaction, Error> {
        api::Client::new(self.connection().clone()).detail(id)
    }

    /// The answer a message links to, as a one-record page.
    pub fn answer(
        &self,
        id: u64,
    ) -> Result<agent_interface_roster::views::ReportPage, &'static str> {
        use agent_interface_roster::views::{self, content};
        content::read(self.connection(), &views::Request::Response(id), &|| true)
            .result
            .and_then(|data| match data {
                content::Data::Reports(page) => Ok(page),
                content::Data::Document(_)
                | content::Data::Team(_)
                | content::Data::Tags(_)
                | content::Data::Policies(_)
                | content::Data::Skills(_)
                | content::Data::Usage(_)
                | content::Data::Activity(_)
                | content::Data::Decisions(_) => Err(content::Error::Content(views::UNREADABLE)),
            })
            .map_err(|error| match error {
                content::Error::Content(message) => message,
                content::Error::Connection(
                    agent_interface_roster::profiles::Error::BindingRequired
                    | agent_interface_roster::profiles::Error::BindingMismatch,
                ) => "The original profile binding was refused.",
                _ => "Agent Backbone could not provide the linked record.",
            })
    }
}

pub(super) struct Interactions {
    agents: crate::desktop::agent_status::LiveAgents,
    source: Source,
    visible: Rc<Cell<bool>>,
    shown: bool,
    snapshot: Option<Snapshot>,
    error: Option<Error>,
    pending: Option<(Snapshot, TimeWindow, usize)>,
    reading: bool,
    dirty: bool,
    generation: u64,
    window: TimeWindow,
    agent: Option<String>,
    card: Option<String>,
    selected: Option<Interaction>,
    detail_error: Option<Error>,
    link_error: Option<&'static str>,
    link_generation: u64,
    detail_generation: u64,
    detail_reading: bool,
    detail_dirty: Option<String>,
    /// The selected interaction whose detail a read found updated while
    /// the view was hidden, read again once it shows.
    detail_owed: Option<String>,
    direction: Direction,
    peer: Option<String>,
    peer_menu: bool,
    menu_at: Option<gpui::Point<gpui::Pixels>>,
    origin: Rc<Cell<gpui::Point<gpui::Pixels>>>,
    expanded: HashSet<String>,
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
    conversations: HashMap<String, Entity<Conversation>>,
    conversation: Option<Entity<Conversation>>,
    /// Redraws the view when a time or day label it shows changes.
    clock: super::Clock,
    /// Shown as a quick view, where it draws its own header and, wide
    /// enough, its agents, messages and the open message side by side.
    pub(super) quick: bool,
    /// The quick view's agent search.
    find: Entity<NameField>,
    /// The last agents' summary read, kept while the next read is on its
    /// way so the quick view's agent column stays in place.
    roster: Option<api::Summary>,
    _poll: Task<()>,
    subscriptions: Vec<Subscription>,
}

/// An answer the selected message links to, asked to be opened.
pub(super) struct Answer {
    pub id: u64,
    pub request: u64,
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
        });
        let custom_end = cx.new(|cx| {
            NameField::new(
                &super::clock::Local::at(period.end)
                    .map(|t| t.input())
                    .unwrap_or_default(),
                window,
                cx,
            )
        });
        let find = cx.new(|cx| NameField::bare_filter(window, cx));
        match previous {
            Some(previous) => window.focus(&previous, cx),
            None => window.blur(cx),
        }
        let searched = cx.subscribe(&find, |_, _, event, cx| match event {
            crate::desktop::name::NameEvent::Changed(_) => cx.notify(),
            // Escape leaves the search: the keys go back to the view.
            crate::desktop::name::NameEvent::Cancel => cx.emit(super::KeysBack),
            _ => {}
        });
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
        Self {
            agents,
            source,
            visible,
            shown: true,
            snapshot: None,
            error: None,
            pending: None,
            reading: false,
            dirty: false,
            generation: 0,
            window: period,
            agent: None,
            card: None,
            selected: None,
            detail_error: None,
            link_error: None,
            link_generation: 0,
            detail_generation: 0,
            detail_reading: false,
            detail_dirty: None,
            detail_owed: None,
            direction: Direction::Both,
            peer: None,
            peer_menu: false,
            menu_at: None,
            origin: Rc::new(Cell::new(gpui::point(gpui::px(0.), gpui::px(0.)))),
            expanded: HashSet::new(),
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
            conversations: HashMap::new(),
            conversation: None,
            clock: super::Clock::default(),
            quick: false,
            find,
            roster: None,
            _poll: poll,
            subscriptions: vec![searched],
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

    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        let returning = shown && !self.shown;
        let leaving = !shown && self.shown;
        self.shown = shown;
        if leaving {
            // Left another way, it no longer goes back by itself.
            self.return_on_back = false;
            self.custom = false;
            self.peer_menu = false;
            // Selected again, it is drawn afresh and asks again.
            self.clock = super::Clock::default();
        }
        if let Some(conversation) = &self.conversation {
            conversation.update(cx, |c, cx| c.set_active(shown, cx));
        }
        if returning {
            self.refresh(cx);
            self.pay_detail(cx);
        }
    }

    /// Read the detail a hidden read found updated, if it is still the
    /// one selected.
    fn pay_detail(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.detail_owed.take()
            && self.visible.get()
            && self
                .selected
                .as_ref()
                .is_some_and(|selected| selected.id == id)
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
            anchor: selected.id.clone(),
        });
    }

    pub fn link_failed(&mut self, error: &'static str, cx: &mut Context<Self>) {
        self.link_error = Some(error);
        if self.shown && self.visible.get() {
            cx.notify();
        }
    }

    pub fn is_selected(&self, id: &str, request: u64) -> bool {
        request == self.link_generation && self.selected.as_ref().is_some_and(|m| m.id == id)
    }

    fn open_discussion(&mut self, id: String, cx: &mut Context<Self>) {
        self.choose(id.clone(), cx);
        self.ask_after_read = Some(id);
    }

    pub fn is_open(&self) -> bool {
        self.agent.is_some()
    }

    /// Whether one of its conversations has a draft or a message not yet
    /// delivered.
    pub(super) fn unfinished(&self, cx: &gpui::App) -> bool {
        self.conversations
            .values()
            .any(|conversation| conversation.read(cx).unfinished(cx))
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.link_generation += 1;
        if let Some(snapshot) = self.snapshot.take() {
            self.roster = Some(snapshot.summary);
        }
        self.pending = None;
        self.error = None;
        self.dirty = true;
        self.refresh(cx);
        cx.notify();
    }

    /// Read again now that its pane shows, with the open conversation.
    pub(super) fn wake(&mut self, cx: &mut Context<Self>) {
        self.refresh(cx);
        self.pay_detail(cx);
        if let Some(conversation) = &self.conversation {
            conversation.update(cx, |conversation, cx| conversation.read_now(cx));
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            return;
        }
        self.reading = true;
        self.dirty = false;
        let generation = self.generation;
        let agent = self.agent.clone();
        let requested = if self.snapshot.is_some() {
            self.window.at(now() as f64)
        } else {
            self.window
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
        let worker = cx.background_executor().spawn(async move {
            let read = |period: TimeWindow| {
                source.read(&stamp(period.start), &stamp(period.end), agent.as_deref())
            };
            let latest = read(requested)?;
            if let Some((frozen, ids)) = frozen
                && frozen != requested
                && snapshot_message_ids(&latest).all(|id| ids.contains(id))
            {
                // Refresh delivery/state evidence for the displayed window.
                // Merely aging out cannot remove rows or move the reading position.
                return read(frozen).map(|snapshot| (snapshot, frozen));
            }
            Ok((latest, requested))
        });
        cx.spawn(async move |this, cx| {
            let result = worker.await;
            let _ = this.update(cx, |this, cx| {
                this.reading = false;
                let before = this.drawn();
                if generation != this.generation {
                    if this.shown && this.visible.get() {
                        this.refresh(cx);
                    }
                    return;
                }
                match result {
                    Ok((mut fresh, requested)) => {
                        if !this.source.accepts(&fresh) {
                            this.error = Some(Error::Unavailable);
                            if this.shown && this.visible.get() {
                                cx.notify();
                            }
                            return;
                        }
                        if fresh.state_error.is_some() {
                            fresh.states = this
                                .snapshot
                                .as_ref()
                                .and_then(|previous| previous.states.clone());
                        }
                        let count = this.new_count(&fresh);
                        if this.snapshot.is_some() && count > 0 {
                            this.pending = Some((fresh, requested, count));
                        } else {
                            let updated = this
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
                            this.snapshot = Some(fresh);
                            // Hidden, the detail is owed until it shows.
                            if let Some(id) = updated {
                                if this.shown && this.visible.get() {
                                    this.load_detail(id, cx);
                                } else {
                                    this.detail_owed = Some(id);
                                }
                            }
                            if this.selected.is_none() {
                                this.window = requested;
                            }
                        }
                        this.error = None;
                    }
                    Err(error) => this.error = Some(error),
                }
                if this.dirty && this.shown && this.visible.get() {
                    this.refresh(cx);
                }
                // A read that brings nothing new does not redraw, nor one
                // landing while hidden, which showing draws.
                if this.drawn() != before && this.shown && this.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// What the view draws from its reads, to tell whether one changed it:
    /// not the server's snapshot tokens, when it computed coverage, or each
    /// state span's observation bookkeeping, which change on every read;
    /// of newer messages waiting, only how many.
    fn drawn(&self) -> impl PartialEq + use<> {
        (
            self.snapshot.as_ref().map(|snapshot| {
                let mut summary = snapshot.summary.clone();
                summary.snapshot.clear();
                summary.coverage.as_of.clear();
                let history = snapshot.history.clone().map(|mut page| {
                    page.snapshot.clear();
                    page.coverage.as_of.clear();
                    page
                });
                let states = snapshot.states.clone().map(|mut page| {
                    page.snapshot.clear();
                    for span in &mut page.items {
                        span.last_observed_at.clear();
                        span.observation_ids.clear();
                    }
                    page
                });
                (summary, history, states, snapshot.state_error)
            }),
            self.pending.as_ref().map(|(_, _, count)| *count),
            self.error,
            self.window,
        )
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
        if let Some((snapshot, window, _)) = self.pending.take() {
            let selected = self.selected.as_ref().map(|item| item.id.clone());
            self.snapshot = Some(snapshot);
            self.window = window;
            if let Some(id) = selected {
                self.load_detail(id, cx);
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
        self.changed(cx);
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
                self.changed(cx);
            }
            Err(error) => {
                self.custom_error = Some(error);
                cx.notify();
            }
        }
    }

    pub(super) fn open_agent(&mut self, id: String, cx: &mut Context<Self>) {
        self.return_on_back = false;
        self.detail_generation += 1;
        self.detail_dirty = None;
        self.detail_error = None;
        self.agent = Some(id);
        self.selected = None;
        self.back.clear();
        self.direction = Direction::Both;
        self.peer = None;
        self.expanded.clear();
        self.scroll = ScrollHandle::new();
        self.close_conversation(cx);
        self.changed(cx);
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
        if self.narrow_reader(cx) && self.selected.is_some() {
            self.close_message(cx);
            return;
        }
        self.back_agent(cx);
    }

    fn close_message(&mut self, cx: &mut Context<Self>) {
        self.detail_generation += 1;
        self.detail_dirty = None;
        self.detail_error = None;
        self.close_conversation(cx);
        self.selected = None;
        // Its text is no longer drawn: nothing of it stays to copy.
        *self.selection.borrow_mut() = Selection::default();
        cx.notify();
    }

    /// Whether it shows as a quick view wide enough for its agents, messages
    /// and the open message side by side.
    fn split(&self) -> bool {
        self.quick && self.width.get() >= crate::desktop::design::tokens().size.quick_split
    }

    fn back_agent(&mut self, cx: &mut Context<Self>) {
        self.detail_generation += 1;
        self.detail_dirty = None;
        self.detail_error = None;
        self.link_error = None;
        self.close_conversation(cx);
        self.scroll = ScrollHandle::new();
        if let Some((agent, selected)) = self.back.pop() {
            self.agent = Some(agent);
            self.selected = selected;
            self.reveal = true;
        } else {
            self.card = self.agent.take();
            self.selected = None;
        }
        self.direction = Direction::Both;
        self.peer = None;
        self.changed(cx);
        if self.agent.is_none() && std::mem::take(&mut self.return_on_back) {
            cx.emit(Returned);
        }
    }

    fn discussion_open(&self, cx: &gpui::App) -> bool {
        self.conversation
            .as_ref()
            .is_some_and(|c| c.read(cx).panel_is_open())
    }

    fn narrow_reader(&self, cx: &gpui::App) -> bool {
        use crate::desktop::{components as ui, design::tokens};
        // Side by side, the open message always has its column.
        if self.split() {
            return false;
        }
        let t = tokens();
        let open = self.discussion_open(cx);
        // A closed discussion is only its Chat word in the reader's toolbar and takes no width.
        let discussion = if open {
            ui::conversation_panel_width(self.width.get())
        } else {
            0.
        };
        // Reserve the rail, padding, direction/chevron, five column gaps,
        // fixed metadata and a readable preview the width of an actor column.
        let ledger = t.size.interaction_rail
            + t.size.interaction_gutter
            + 4. * t.space.s14
            + 2. * t.size.icon
            + 5. * t.space.s10
            + t.size.interaction_time
            + 2. * t.size.interaction_who
            + t.size.interaction_status;
        let reader = if open {
            t.size.interaction_reader_chat
        } else {
            t.size.interaction_reader
        };
        !layout::split_fits(
            self.width.get(),
            t.size.interaction_split,
            reader,
            discussion,
            ledger,
        )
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

    fn filtered(&self) -> Vec<usize> {
        let Some(agent) = &self.agent else {
            return vec![];
        };
        let mut indexes: Vec<_> = self
            .items()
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
            .collect();
        indexes.sort_by(|a, b| {
            epoch(&self.items()[*b].accepted_at)
                .total_cmp(&epoch(&self.items()[*a].accepted_at))
                .then(a.cmp(b))
        });
        indexes
    }

    #[cfg(test)]
    pub(super) fn summary_ready(&self) -> bool {
        !self.reading && self.snapshot.is_some()
    }

    #[cfg(test)]
    pub(super) fn has_history(&self) -> bool {
        !self.reading
            && self
                .snapshot
                .as_ref()
                .and_then(|s| s.history.as_ref())
                .is_some_and(|h| !h.items.is_empty())
    }

    #[cfg(test)]
    pub(super) fn choose_for_test(&mut self, id: String, cx: &mut Context<Self>) {
        self.choose(id, cx);
    }

    #[cfg(test)]
    pub(super) fn open_place(&self) -> (Option<String>, Option<String>) {
        if self.detail_reading {
            return (self.agent.clone(), None);
        }
        (
            self.agent.clone(),
            self.selected.as_ref().map(|item| item.id.clone()),
        )
    }

    #[cfg(test)]
    pub(super) fn open_detail_body(&self) -> Option<String> {
        if self.detail_reading || self.detail_error.is_some() {
            return None;
        }
        self.selected.as_ref()?.body.text.clone()
    }

    fn choose(&mut self, id: String, cx: &mut Context<Self>) {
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

    fn load_detail(&mut self, id: String, cx: &mut Context<Self>) {
        self.detail_generation += 1;
        if self.detail_reading {
            self.detail_dirty = Some(id);
            return;
        }
        let generation = self.detail_generation;
        // The reader remains usable while changed() clears the ledger snapshot:
        // its source survives that refresh.
        self.detail_reading = true;
        let source = self.source.clone();
        let worker = cx
            .background_executor()
            .spawn(async move { source.detail(&id) });
        cx.spawn(async move |this, cx| {
            let result = worker.await;
            let _ = this.update(cx, |this, cx| {
                this.detail_reading = false;
                if generation != this.detail_generation {
                    if let Some(id) = this.detail_dirty.take() {
                        // Hidden, the newer detail is owed until it shows.
                        if this.shown && this.visible.get() {
                            this.load_detail(id, cx);
                        } else {
                            this.detail_owed = Some(id);
                        }
                    }
                    return;
                }
                match result {
                    Ok(item) => this.selected = Some(item),
                    Err(error) => this.detail_error = Some(error),
                }
                if this.shown && this.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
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
        self.changed(cx);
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
        let conversation = if let Some(c) = self.conversations.get(&key) {
            c.clone()
        } else {
            let c = cx.new(|cx| build(self.source.connection(), window, cx));
            self.subscriptions
                .push(cx.observe(&c, |_, _, cx| cx.notify()));
            self.conversations.insert(key, c.clone());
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
        if key.modifiers.alt && !key.modifiers.control && !key.modifiers.platform {
            if let Ok(n) = key.key.parse::<usize>()
                && (1..=4).contains(&n)
            {
                self.change_window(Preset::ALL[n - 1], cx);
                return true;
            }
            if key.key == "enter" {
                self.ask(window, cx);
                return true;
            }
        }
        if key.modifiers.modified() {
            return false;
        }
        match key.key.as_str() {
            // At the top, Escape is the pane's: it leaves the view.
            "escape"
                if self.agent.is_none() && !(self.narrow_reader(cx) && self.selected.is_some()) =>
            {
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
                    let ids: Vec<_> = self
                        .filtered()
                        .iter()
                        .map(|i| self.items()[*i].id.clone())
                        .collect();
                    let pos = ids
                        .iter()
                        .position(|id| self.selected.as_ref().is_some_and(|s| s.id == *id));
                    let n = step(pos, delta, ids.len());
                    if let Some(id) = ids.get(n) {
                        self.choose(id.clone(), cx);
                    }
                }
            }
            "enter" => {
                if let Some(id) = self.card.clone().filter(|_| self.agent.is_none()) {
                    self.open_agent(id, cx);
                } else if self.selected.is_none()
                    && let Some(index) = self.filtered().first()
                {
                    self.choose(self.items()[*index].id.clone(), cx);
                }
            }
            _ => return false,
        }
        true
    }
}

fn step(position: Option<usize>, delta: isize, count: usize) -> usize {
    position.map_or(0, |pos| {
        (pos as isize + delta).clamp(0, count.saturating_sub(1) as isize) as usize
    })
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::views::{
        Section,
        test_backbone::{BoundViewHarness, FakeBackbone, FakeReply},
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
        setup: impl FnOnce(&FakeBackbone),
        cx: &mut gpui::TestAppContext,
    ) -> BoundViewHarness {
        let mut harness = BoundViewHarness::open_section(
            label,
            Section::Interactions,
            move |backbone| {
                backbone.route_prefix(
                    "GET",
                    "/api/interactions/summary?",
                    FakeReply::ok(summary_fixture()),
                );
                backbone.route_prefix(
                    "GET",
                    "/api/interactions?",
                    FakeReply::ok(history_fixture()),
                );
                backbone.route_prefix(
                    "GET",
                    "/api/interactions/state-spans?",
                    FakeReply::ok(state_spans_fixture()),
                );
                backbone.route(
                    "GET",
                    "/api/interactions/11111111111111111111111111111111",
                    FakeReply::ok(detail_fixture()),
                );
                setup(backbone);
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
                !v.reading && (v.snapshot.is_some() || v.error.is_some())
            })
        });
        harness.draw();
        harness
    }

    #[gpui::test]
    fn opening_agent_in_interactions_loads_ledger_history(cx: &mut gpui::TestAppContext) {
        let mut harness = open_interactions("inter-agent-ledger", |_| {}, cx);
        let expected_snapshot = summary_fixture()["snapshot"].as_str().unwrap().to_owned();
        let since = harness.backbone.requests().len();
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
                !v.reading
                    && v.snapshot
                        .as_ref()
                        .and_then(|s| s.history.as_ref())
                        .is_some_and(|h| !h.items.is_empty())
            })
        });
        harness.draw();
        harness.finish();
    }

    #[gpui::test]
    fn selecting_interaction_fetches_detail_into_reader(cx: &mut gpui::TestAppContext) {
        let mut harness = open_interactions("inter-select-detail", |_| {}, cx);
        let agent_since = harness.backbone.requests().len();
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

        let since = harness.backbone.requests().len();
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
            !v.detail_reading && v.selected.is_some()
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
    fn changing_interactions_window_preset_refetches_wider_range(cx: &mut gpui::TestAppContext) {
        let mut harness = open_interactions("inter-window-preset", |_| {}, cx);
        let initial_req =
            harness.drive_until_request_prefix(0, "GET", "/api/interactions/summary?");
        assert_eq!(query_span_seconds(&initial_req.path), 25_200.0);
        let initial_start =
            harness.read(|pane, cx| pane.interactions.as_ref().unwrap().read(cx).window.start);

        let since = harness.backbone.requests().len();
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
            !v.reading && v.snapshot.is_some()
        });
        harness.draw();
        let wider_start =
            harness.read(|pane, cx| pane.interactions.as_ref().unwrap().read(cx).window.start);
        assert!(wider_start < initial_start);
        harness.finish();
    }

    #[gpui::test]
    fn interactions_forbidden_response_surfaces_error_state(cx: &mut gpui::TestAppContext) {
        let harness = open_interactions(
            "inter-forbidden",
            |backbone| {
                backbone.route_prefix("GET", "/api/interactions/summary?", FakeReply::raw(403, ""));
            },
            cx,
        );
        assert_eq!(
            harness.read(|pane, cx| pane.interactions.as_ref().unwrap().read(cx).error),
            Some(Error::Forbidden)
        );
        harness.finish();
    }
}
