//! The conversation beside an authored record. Every reader shows this one
//! component: a pill while closed, a card with a thread and a message box
//! while open.
//!
//! When Agent Backbone keeps the record's conversation, the thread is the
//! stored one: the owner's and agents' messages and the record's own events,
//! read every few seconds while the panel is shown. Messages go through
//! `roster::conversations` with a key that makes a retry safe.
//!
//! A record Backbone keeps no conversation for gets one-way messages: the
//! thread holds the messages sent from this pane, and a record's conversation
//! sends each once through `roster::feedback` with a reference to the record. A view
//! with its own delivery, such as Sheets, receives [`ConversationEvent`]s and
//! reports each outcome back with [`Conversation::complete`].

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use agent_interface_roster::{
    conversations::{self as stored, Author, Body, Kind},
    feedback::{self, Outcome},
    profiles::{Connection, Identity},
    views::{ReportContent, ReportItem},
};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, ScrollHandle, SharedString,
    Subscription, Task, Window, div, prelude::*, px,
};

use super::{
    clock::Local,
    markdown,
    selection::{self, Selectable, Selection},
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    name::{NameEvent, NameField, PastedImages},
    settings,
};

mod images;

/// What became of one message.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Delivery {
    Sending,
    Sent,
    /// Nothing was accepted; sending again is safe.
    NotSent(String),
    /// It may have arrived; sending again could repeat it.
    Unconfirmed(String),
    /// Not sent, and moved back into the composer to edit.
    Moved,
    /// Backbone stored it; the thread shows the stored entry instead.
    Stored,
}

/// How a message went out; a retry goes the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Via {
    /// Backbone's conversation, which stores a request ID at most once.
    Stored,
    /// One-way feedback about the record.
    Feedback,
    /// The owning view's own delivery.
    Owner,
}

struct Message {
    /// Makes sending it again safe where Backbone keeps the conversation.
    request_id: String,
    /// `None` while waiting to learn whether Backbone keeps the conversation.
    via: Option<Via>,
    /// The agent chosen when it first went to Backbone; a retry keeps it.
    recipient: Option<String>,
    text: String,
    /// What it referred to when it was written.
    anchor: Option<String>,
    stored_anchor: Option<stored::Anchor>,
    /// Images it carries, which go up before the message does.
    images: Vec<images::Picked>,
    at: f64,
    delivery: Delivery,
}

/// What a view with its own delivery is asked to do with message `index`.
pub(super) enum ConversationEvent {
    /// Send it for the first time.
    Send(usize),
    /// Send the same request again.
    Retry(usize),
}

impl EventEmitter<ConversationEvent> for Conversation {}

impl Selectable for Conversation {
    fn selection(&self) -> &RefCell<Selection> {
        &self.selection
    }
}

pub(super) struct Conversation {
    agents: crate::desktop::agent_status::LiveAgents,
    /// The record messages are about and where to send them; `None` when the
    /// owning view delivers them itself.
    record: Option<(ReportItem, feedback::Client)>,
    agent: String,
    about: &'static str,
    anchor: Option<String>,
    plan_anchor: Option<stored::Anchor>,
    /// Input is held while the owning view cannot accept a message.
    blocked: bool,
    field: Entity<NameField>,
    /// The document surface, which takes focus back when the panel closes.
    surface: Option<Rc<RefCell<super::artifact_web::Surface>>>,
    open: bool,
    /// The document whose panels share whether they are open, by its origin.
    document: Option<String>,
    /// A key asked to open or close the panel; done when it next renders.
    toggle_requested: bool,
    messages: Vec<Message>,
    /// Retains the reader's position; new replies follow only at the bottom.
    scroll: ScrollHandle,
    return_focus: Option<FocusHandle>,
    /// The conversation Backbone keeps, for a record that has one.
    stored: Option<Stored>,
    /// The view shows this conversation, so it reads Backbone.
    active: bool,
    /// Who the person chose to ask when no agent is responsible, and whom
    /// they may choose from besides the conversation's participants.
    recipient: Option<String>,
    candidates: Vec<String>,
    /// Message participants: captured registration ID and their role.
    interaction_roles: HashMap<String, (String, String)>,
    /// Why the latest read failed, shown while nothing has been read.
    read_error: Option<stored::Error>,
    /// Whether the pane holding it is visible.
    visible: Rc<Cell<bool>>,
    /// Where the open panel was last laid out, and its right edge while the
    /// person drags its left edge to resize it.
    bounds: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    resizing: Option<gpui::Pixels>,
    /// The message whose text was just copied, until its button rests.
    copied: Option<SharedString>,
    /// The person's long messages shown in full; the others are cut short.
    expanded: std::collections::HashSet<SharedString>,
    /// Text selected in the thread, and the focus that copies it.
    selection: RefCell<Selection>,
    thread_focus: FocusHandle,
    /// Redraws a thread drawn on its own when its day labels change.
    clock: super::Clock,
    /// The newest entry a frame painted at the bottom of the open thread,
    /// kept so a read marker that failed is asked again by the poll, which
    /// no longer redraws when nothing changed.
    painted: Option<u64>,
    /// Last presented `(draft_is_empty, can_send)` pair, so typing characters
    /// that keep both unchanged does not notify the conversation panel.
    presented_draft: (bool, bool),
    /// Images added to the draft, how many are still being read, and why
    /// the last one could not be.
    draft_images: Vec<images::Picked>,
    loading_images: usize,
    image_note: Option<String>,
    /// Images stored messages carry, by ID, read one at a time: the
    /// thread's newest, and older ones the person asked for, most recent
    /// last. `wanted_images` is what the thread keeps as last drawn.
    shown_images: HashMap<String, images::Shown>,
    reading_image: bool,
    requested_images: VecDeque<String>,
    wanted_images: HashSet<String>,
    /// The image shown at full size over the window, which opening counts,
    /// and its focus.
    viewing: Option<images::Viewing>,
    viewing_generation: u64,
    /// Whether the full view is being read, and the image chosen since,
    /// read next: one read at a time, only the latest choice waiting.
    viewer_reading: bool,
    viewer_next: Option<images::Original>,
    /// Images no longer drawn, such as a full view closed without the
    /// window, to release from its atlas when it can.
    retired: Vec<Arc<gpui::RenderImage>>,
    viewer_focus: FocusHandle,
    /// The window it draws in, which an image may cover.
    window_id: gpui::WindowId,
    /// The latest batch of images being added; each waits for the one
    /// before, so images land in the order they were added.
    attaching: Option<Task<()>>,
    _poll: Option<Task<()>>,
    _input: Subscription,
    _paste: Subscription,
    _viewer_blur: Subscription,
    _release: Subscription,
    _sends: Subscription,
}

/// The windows an image covers in this frame. No thread behind one counts
/// as read until it closes.
#[derive(Default)]
pub struct ImageCover(HashSet<gpui::WindowId>);

impl gpui::Global for ImageCover {}

impl ImageCover {
    /// Note whether an image covers `window`; a window that goes passes `false`.
    pub fn set(window: gpui::WindowId, covered: bool, cx: &mut App) {
        let cover = &mut cx.default_global::<Self>().0;
        if covered {
            cover.insert(window);
        } else {
            cover.remove(&window);
        }
    }

    /// Whether an image covers `window`.
    pub fn covers(window: gpui::WindowId, cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|cover| cover.0.contains(&window))
    }
}

/// Messages with images going up, by the conversation they post to. Every
/// view of that conversation waits for them, so no later message overtakes.
#[derive(Default)]
struct ImageSends(HashMap<Thread, usize>);

/// A conversation on its Backbone, as [`stored::Client::thread`] names it.
type Thread = (Identity, Kind, String);

impl gpui::Global for ImageSends {}

impl ImageSends {
    fn begin(&mut self, thread: Thread) {
        *self.0.entry(thread).or_default() += 1;
    }

    fn end(&mut self, thread: &Thread) {
        if let Some(sending) = self.0.get_mut(thread) {
            *sending -= 1;
            if *sending == 0 {
                self.0.remove(thread);
            }
        }
    }

    fn busy(&self, thread: &Thread) -> bool {
        self.0.contains_key(thread)
    }
}

/// The newest images a thread keeps thumbnails of, and how many older ones
/// the person asked to see besides; others are read when chosen.
const SHOWN_IMAGES: usize = 48;
const REQUESTED_IMAGES: usize = 8;

/// A conversation as Backbone keeps it.
struct Stored {
    /// The profile the record came from; requests go nowhere else.
    bound: stored::Client,
    kind: Kind,
    /// `None` until Backbone first answers; `Some(false)` when it keeps none.
    supported: Option<bool>,
    /// The newest page, read again on each poll, plus entries a send returned.
    page: Option<stored::Conversation>,
    /// The entries Backbone itself last returned for the newest page.
    fetched: Vec<u64>,
    /// Older entries loaded on request, oldest first, and where to continue.
    earlier: Vec<stored::Entry>,
    earlier_cursor: Option<String>,
    /// The read marker when the panel opened; the "new" divider follows it.
    divider: Option<u64>,
    reading: bool,
    /// A refresh requested while a read was already in flight, replayed on
    /// completion if the conversation is still shown.
    pending_refresh: bool,
    /// When the newest page was last asked for.
    read_at: Option<std::time::Instant>,
    /// The marker being asked for, so a poll does not ask again meanwhile.
    marking: Option<u64>,
    /// A failed acknowledgement waits for the next polling interval.
    mark_at: Option<std::time::Instant>,
    /// Redeliveries by entry, followed until a fresh read shows them settled.
    redelivery: HashMap<u64, Redelivery>,
    /// Where the next batch of older entries to re-read starts.
    turn: usize,
}

impl Stored {
    fn live(&self) -> bool {
        self.supported == Some(true)
    }

    /// Reserve a read if idle, or record a follow-up refresh if one is already
    /// in flight. Returns `true` when the caller should launch a new request.
    fn begin_refresh(&mut self) -> bool {
        if self.supported == Some(false) {
            self.pending_refresh = false;
            return false;
        }
        if self.reading {
            self.pending_refresh = true;
            return false;
        }
        self.reading = true;
        self.pending_refresh = false;
        true
    }

    /// Complete the in-flight read and say whether a queued reveal refresh
    /// should launch immediately while the conversation is still shown.
    fn finish_refresh(&mut self, still_shown: bool) -> bool {
        self.reading = false;
        let pending = std::mem::take(&mut self.pending_refresh);
        pending && still_shown && self.supported != Some(false)
    }

    /// The newest entry Backbone returned; one a send added may be newer
    /// than replies not yet read.
    fn last(&self) -> Option<u64> {
        self.fetched.iter().copied().max()
    }

    /// Take a newly read newest page, keeping the thread continuous: entries
    /// it no longer holds move to the earlier ones. When it shares nothing
    /// with the last page, entries may have been skipped, so earlier entries
    /// are dropped and paging continues from the new page.
    fn receive(&mut self, mut page: stored::Conversation) {
        // A send accepted after this page was read added an entry it lacks.
        let newest = page.entries.iter().map(|entry| entry.id).max().unwrap_or(0);
        let mut sent: Vec<stored::Entry> = self
            .page
            .as_ref()
            .map(|old| {
                old.entries
                    .iter()
                    .filter(|entry| entry.id > newest && !self.fetched.contains(&entry.id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        match self.page.take() {
            Some(old) if !page.entries.is_empty() => {
                // Only what Backbone returned shows continuity, not entries a
                // send added since.
                let overlap = page
                    .entries
                    .iter()
                    .any(|entry| self.fetched.contains(&entry.id));
                if overlap || page.older.is_none() {
                    let first = page.entries.iter().map(|entry| entry.id).min();
                    self.earlier.extend(
                        old.entries
                            .into_iter()
                            .filter(|entry| first.is_some_and(|first| entry.id < first)),
                    );
                    self.earlier.sort_by_key(|entry| entry.id);
                    self.earlier.dedup_by_key(|entry| entry.id);
                } else {
                    self.earlier.clear();
                    self.earlier_cursor = page.older.clone();
                }
            }
            Some(_) => {}
            None => self.earlier_cursor = page.older.clone(),
        }
        self.fetched = page.entries.iter().map(|entry| entry.id).collect();
        page.entries.append(&mut sent);
        self.page = Some(page);
    }

    /// Older owner messages whose delivery may still change, at most 50:
    /// the newest page does not hold them, so they are read by ID.
    /// Those with an unanswered redelivery count too. With more than 50, each
    /// poll takes the next 50 in turn.
    fn unsettled(&mut self) -> Vec<u64> {
        let all: Vec<u64> = self
            .earlier
            .iter()
            .filter(|entry| {
                self.redelivery.contains_key(&entry.id)
                    || matches!(
                        entry.body,
                        Body::Message {
                            delivery: Some(stored::Delivery::Pending | stored::Delivery::Held),
                            ..
                        }
                    )
            })
            .map(|entry| entry.id)
            .collect();
        if all.len() <= 50 {
            return all;
        }
        let start = self.turn % all.len();
        self.turn = start + 50;
        all.iter().cycle().skip(start).take(50).copied().collect()
    }

    /// Apply older entries returned by a poll in a single pass over stored
    /// history while recording every returned ID. Duplicate IDs in `older`
    /// take the last returned entry; matching entries prefer `earlier` before
    /// `page` (matching [`Self::entry_mut`]).
    fn apply_older(
        &mut self,
        older: impl IntoIterator<Item = stored::Entry>,
        returned: &mut Vec<u64>,
    ) {
        let mut updates: HashMap<u64, stored::Entry> = HashMap::new();
        let mut min_id = u64::MAX;
        let mut max_id = 0u64;
        for entry in older {
            let id = entry.id;
            returned.push(id);
            min_id = min_id.min(id);
            max_id = max_id.max(id);
            updates.insert(id, entry);
        }
        if updates.is_empty() {
            return;
        }
        for slot in self.earlier.iter_mut().chain(
            self.page
                .iter_mut()
                .flat_map(|page| page.entries.iter_mut()),
        ) {
            if slot.id < min_id || slot.id > max_id {
                continue;
            }
            if let Some(entry) = updates.remove(&slot.id) {
                *slot = entry;
                if updates.is_empty() {
                    break;
                }
            }
        }
    }

    /// After a read that began at `started` and returned `returned`: forget
    /// redeliveries queued before it whose entries it returned, since it shows
    /// their state. A later read that sees the entry recover also settles an
    /// unconfirmed retry. Notes disappear once the shown entry stops failing.
    fn settle(&mut self, started: std::time::Instant, returned: &[u64]) {
        if self.redelivery.is_empty() {
            return;
        }
        let returned_set: std::collections::HashSet<u64> = returned.iter().copied().collect();
        self.redelivery.retain(|id, state| {
            !matches!(state, Redelivery::Queued(at) if *at < started && returned_set.contains(id))
        });
        let mut noted: std::collections::HashSet<u64> = std::collections::HashSet::new();
        let mut min_id = u64::MAX;
        let mut max_id = 0u64;
        for (&id, state) in &self.redelivery {
            if matches!(state, Redelivery::Note(_))
                || matches!(state, Redelivery::Unconfirmed { since, .. } if *since < started && returned_set.contains(&id))
            {
                min_id = min_id.min(id);
                max_id = max_id.max(id);
                noted.insert(id);
            }
        }
        if noted.is_empty() {
            return;
        }
        for entry in self
            .earlier
            .iter()
            .chain(self.page.iter().flat_map(|page| page.entries.iter()))
        {
            if entry.id < min_id || entry.id > max_id {
                continue;
            }
            if noted.remove(&entry.id) {
                use stored::Delivery::{Delivered, Failed, Held, Pending};
                let delivery = match &entry.body {
                    Body::Message { delivery, .. } => *delivery,
                    _ => None,
                };
                let settled = match self.redelivery.get(&entry.id) {
                    Some(Redelivery::Unconfirmed { .. }) => {
                        matches!(delivery, Some(Pending | Held | Delivered))
                    }
                    _ => delivery != Some(Failed),
                };
                if settled {
                    self.redelivery.remove(&entry.id);
                }
                if noted.is_empty() {
                    break;
                }
            }
        }
    }

    /// The shown copy of entry `id`, wherever it was loaded.
    fn entry_mut(&mut self, id: u64) -> Option<&mut stored::Entry> {
        self.earlier
            .iter_mut()
            .chain(
                self.page
                    .iter_mut()
                    .flat_map(|page| page.entries.iter_mut()),
            )
            .find(|entry| entry.id == id)
    }
}

/// A redelivery the panel follows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Redelivery {
    /// Asked; no answer yet.
    Asking,
    /// Backbone queued it at this time; a read from before then may still
    /// say failed, so only a later one settles it.
    Queued(std::time::Instant),
    /// No confirmed answer. A retry repeats this entry's exact request.
    Unconfirmed {
        request: String,
        since: std::time::Instant,
        refusal: Option<String>,
    },
    /// What Backbone said when it did not queue it.
    Note(String),
}

impl Redelivery {
    fn begin(states: &mut HashMap<u64, Self>, entry: u64) -> Option<(String, bool)> {
        let request = match states.get(&entry) {
            Some(Self::Asking | Self::Queued(_)) => return None,
            Some(Self::Unconfirmed { request, .. }) => (request.clone(), true),
            _ => (uuid::Uuid::now_v7().simple().to_string(), false),
        };
        states.insert(entry, Self::Asking);
        Some(request)
    }

    fn send(
        target: &stored::Client,
        entry: u64,
        request: String,
        previously_unconfirmed: bool,
    ) -> (Self, Option<Box<stored::Entry>>) {
        let refusal = match target.redeliver(entry, &request) {
            stored::Outcome::Accepted(entry) => {
                return (Self::Queued(std::time::Instant::now()), Some(entry));
            }
            stored::Outcome::AlreadyPending => {
                return (Self::Queued(std::time::Instant::now()), None);
            }
            stored::Outcome::Conflict => {
                return (
                    Self::Note("Agent Backbone did not take the retry. Try again.".into()),
                    None,
                );
            }
            // A refusal of this replay cannot settle the earlier attempt.
            stored::Outcome::Refused { message, .. } if previously_unconfirmed => Some(message),
            stored::Outcome::Refused { message, .. } => return (Self::Note(message), None),
            stored::Outcome::Unknown => None,
        };
        (
            Self::Unconfirmed {
                request,
                since: std::time::Instant::now(),
                refusal,
            },
            None,
        )
    }
}

thread_local! {
    /// The documents whose conversation panel was last left open, by origin.
    static PANELS: RefCell<std::collections::HashSet<String>> = RefCell::default();
}

/// A document on its origin, whatever the revision.
fn document_key(origin: &agent_interface_roster::profiles::Identity, document: &str) -> String {
    format!("{}\n{document}", super::seen::origin_key(origin))
}

/// Whether the document's conversation panel was last left open.
fn panel_left_open(document: &str) -> bool {
    PANELS.with(|panels| panels.borrow().contains(document))
}

fn leave_panel(document: &str, open: bool) {
    PANELS.with(|panels| {
        let mut panels = panels.borrow_mut();
        if open {
            panels.insert(document.to_owned());
        } else {
            panels.remove(document);
        }
    });
}

/// How many lines of the person's own message show before it is cut short.
const OWN_LINES: usize = 6;
/// How many characters fit one of those lines in the narrowest card.
const OWN_LINE_CHARS: usize = 32;

/// How often the shown conversation is read: often while open, for its
/// replies, and slowly while closed, for the pill's count.
const OPEN_POLL: Duration = Duration::from_secs(5);
const CLOSED_POLL: Duration = Duration::from_secs(25);

fn stored_spinner_id(entry_id: u64, occurrence: usize) -> SharedString {
    if occurrence == 0 {
        SharedString::from(format!("sending-stored-{entry_id}"))
    } else {
        SharedString::from(format!("sending-stored-{entry_id}-{occurrence}"))
    }
}

fn poll_interval(shown: bool, open: bool, supported: Option<bool>) -> Option<Duration> {
    if !shown || supported == Some(false) {
        return None;
    }
    Some(if open { OPEN_POLL } else { CLOSED_POLL })
}

/// Time until the next poll tick given the cadence and how long ago the last
/// read started. If an off-cycle read landed less than `due` ago, sleep only
/// the remaining time rather than a full second interval; if a read is already
/// due (or none has run yet), sleep `due` after requesting it.
fn next_poll_wait(due: Duration, elapsed: Option<Duration>) -> Duration {
    match elapsed {
        Some(elapsed) if elapsed < due => due.saturating_sub(elapsed),
        _ => due,
    }
}

/// A recorded artifact link, already bound to the provider which supplied it.
pub(super) struct ReferenceTarget {
    pub connection: Connection,
    pub kind: Kind,
    pub id: String,
}

impl ReferenceTarget {
    pub fn bound_client(&self) -> Result<stored::Client, stored::Error> {
        stored::Client::new(
            self.connection.clone(),
            self.connection.identity(),
            self.kind,
            self.id.clone(),
        )
    }
}

impl Conversation {
    /// The conversation about an authored record, sent to its author.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        agents: crate::desktop::agent_status::LiveAgents,
        item: ReportItem,
        connection: Connection,
        surface: Rc<RefCell<super::artifact_web::Surface>>,
        visible: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut conversation = Self::create(subject(&item), window, cx);
        conversation.agents = agents;
        conversation.visible = visible;
        conversation.agent = item.author.clone();
        conversation.anchor = Some(format!("#{}", item.id));
        let feedback =
            feedback::Client::new(connection.clone(), connection.identity(), item.clone())
                .expect("original record binding");
        if let Some((kind, id)) = item.conversation() {
            // Every revision of a document, in any pane, opens as its
            // panel was last left: see `follow_panel`.
            if kind == Kind::Document {
                conversation.document = Some(document_key(connection.identity(), &id));
            }
            let origin = connection.identity().clone();
            let bound = match stored::Client::new(connection, &origin, kind, id) {
                Ok(client) => client,
                Err(error) => {
                    conversation.read_error = Some(error);
                    conversation.blocked = true;
                    return conversation;
                }
            };
            conversation.stored = Some(Stored {
                bound,
                kind,
                supported: None,
                page: None,
                fetched: Vec::new(),
                earlier: Vec::new(),
                earlier_cursor: None,
                divider: None,
                reading: false,
                pending_refresh: false,
                read_at: None,
                marking: None,
                mark_at: None,
                redelivery: HashMap::new(),
                turn: 0,
            });
            conversation.start_polling(cx);
        }
        conversation.record = Some((item, feedback));
        conversation.surface = Some(surface);
        conversation
    }

    /// A plan conversation retains the provider, author and observed step.
    pub fn about_plan(
        target: &super::plans::ConversationTarget,
        visible: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut conversation = Self::create("about this plan", window, cx);
        conversation.visible = visible;
        conversation.agent = target.agent.clone();
        conversation.anchor = target.anchor.label.clone();
        conversation.plan_anchor = Some(target.anchor.clone());
        conversation.open = true;
        let bound = match target.bound_client() {
            Ok(client) => client,
            Err(error) => {
                conversation.read_error = Some(error);
                conversation.blocked = true;
                return conversation;
            }
        };
        conversation.stored = Some(Stored {
            bound,
            kind: Kind::Plan,
            supported: None,
            page: None,
            fetched: Vec::new(),
            earlier: Vec::new(),
            earlier_cursor: None,
            divider: None,
            reading: false,
            pending_refresh: false,
            read_at: None,
            marking: None,
            mark_at: None,
            redelivery: HashMap::new(),
            turn: 0,
        });
        conversation.start_polling(cx);
        conversation
    }

    /// Open the discussion named by an explicit recorded link.
    pub fn about_reference(
        target: ReferenceTarget,
        visible: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let about = match target.kind {
            Kind::Document => "about this document",
            Kind::Sheet => "about this sheet",
            Kind::Response => "about this answer",
            Kind::Report => "about this report",
            Kind::Plan => "about this plan",
            Kind::Skill => "about this skill",
            Kind::Policy => "about this policy",
            Kind::Interaction => "about this message",
        };
        let mut conversation = Self::create(about, window, cx);
        conversation.visible = visible;
        conversation.open = true;
        conversation.anchor = Some(format!("{} {}", target.kind.name(), target.id));
        let bound = match target.bound_client() {
            Ok(client) => client,
            Err(error) => {
                conversation.read_error = Some(error);
                conversation.blocked = true;
                return conversation;
            }
        };
        conversation.stored = Some(Stored {
            bound,
            kind: target.kind,
            supported: None,
            page: None,
            fetched: vec![],
            earlier: vec![],
            earlier_cursor: None,
            divider: None,
            reading: false,
            pending_refresh: false,
            read_at: None,
            marking: None,
            mark_at: None,
            redelivery: HashMap::new(),
            turn: 0,
        });
        conversation.start_polling(cx);
        conversation
    }

    /// Keep a shared library discussion anchored to the snapshot actually read.
    pub fn about_snapshot(
        snapshot: &agent_interface_roster::library_snapshots::Snapshot,
        candidates: Vec<String>,
        visible: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let kind = match snapshot.artifact.kind() {
            agent_interface_roster::library_snapshots::Kind::Skill => Kind::Skill,
            agent_interface_roster::library_snapshots::Kind::Policy => Kind::Policy,
        };
        let target = ReferenceTarget {
            connection: snapshot.artifact.connection().clone(),
            kind,
            id: snapshot.artifact.id().to_owned(),
        };
        let mut conversation = Self::about_reference(target, visible, window, cx);
        conversation.open = false;
        conversation.candidates = candidates;
        conversation.plan_anchor = Some(stored::Anchor {
            revision_id: Some(snapshot.revision_id.clone()),
            label: Some(snapshot.label.clone()),
            ..Default::default()
        });
        conversation
    }

    /// Discussion stays anchored to the original message, independently of the ledger window.
    #[allow(clippy::too_many_arguments)]
    pub fn about_interaction(
        item: &agent_interface_roster::interactions::Interaction,
        focus: &str,
        target: ReferenceTarget,
        visible: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut conversation = Self::create("about this message", window, cx);
        conversation.visible = visible;
        conversation.open = true;
        conversation.anchor = Some(format!("{} → {}", item.sender.name, item.recipient.name));
        for actor in &item.conversation.recipients {
            if actor.kind != "agent" || actor.retired {
                continue;
            }
            let Some(id) = actor.id.clone() else {
                continue;
            };
            let role = if actor.id == item.sender.id {
                "sent it"
            } else if item.status.delivered {
                "received it"
            } else {
                "was sent it"
            };
            conversation
                .interaction_roles
                .insert(actor.name.clone(), (id, role.into()));
            conversation.candidates.push(actor.name.clone());
        }
        conversation.recipient = interaction_recipient(
            &conversation.candidates,
            &conversation.interaction_roles,
            focus,
        );
        conversation.plan_anchor = Some(stored::Anchor {
            revision_id: Some(item.id.clone()),
            label: conversation.anchor.clone(),
            ..Default::default()
        });
        let bound = match target.bound_client() {
            Ok(client) => client,
            Err(error) => {
                conversation.read_error = Some(error);
                conversation.blocked = true;
                return conversation;
            }
        };
        conversation.stored = Some(Stored {
            bound,
            kind: Kind::Interaction,
            supported: None,
            page: None,
            fetched: Vec::new(),
            earlier: Vec::new(),
            earlier_cursor: None,
            divider: None,
            reading: false,
            pending_refresh: false,
            read_at: None,
            marking: None,
            mark_at: None,
            redelivery: HashMap::new(),
            turn: 0,
        });
        conversation.start_polling(cx);
        conversation
    }

    fn start_polling(&mut self, cx: &mut Context<Self>) {
        if self.poll_interval().is_none() {
            self._poll = None;
            return;
        }
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(Some(wait)) = this.update(cx, |conversation, cx| {
                    let wait = conversation.poll(cx);
                    if wait.is_none() {
                        conversation._poll = None;
                    }
                    wait
                }) else {
                    break;
                };
                cx.background_executor().timer(wait).await;
            }
        }));
    }

    /// Keep the observed plans reachable while a draft or delivery needs work.
    pub fn holds_plan(&self, cx: &App) -> bool {
        self.plan_anchor.is_some() && (!self.draft(cx).is_empty() || !self.disposable())
    }

    /// No message is still sending or awaiting a retry.
    fn disposable(&self) -> bool {
        self.messages.iter().all(|message| {
            !matches!(
                message.delivery,
                Delivery::Sending | Delivery::NotSent(_) | Delivery::Unconfirmed(_)
            )
        })
    }

    /// Nobody answers unless the person names someone: Backbone names no
    /// maintainer, or the one it names has retired.
    fn needs_recipient(&self) -> bool {
        if self
            .stored
            .as_ref()
            .is_some_and(|s| s.kind == Kind::Interaction)
        {
            return true;
        }
        self.stored
            .as_ref()
            .and_then(|stored| stored.page.as_ref())
            .is_some_and(|page| {
                page.responsible.name.is_empty() || page.responsible.status != "active"
            })
    }

    /// Whom the person may ask: the conversation's participants, then the
    /// candidates the view offered, each once.
    fn askable(&self) -> Vec<String> {
        if self
            .stored
            .as_ref()
            .is_some_and(|s| s.kind == Kind::Interaction)
        {
            return self.candidates.clone();
        }
        let mut names: Vec<String> = self
            .stored
            .as_ref()
            .and_then(|stored| stored.page.as_ref())
            .map(|page| {
                page.participants
                    .iter()
                    .filter(|participant| {
                        participant.status == "active" && !participant.name.is_empty()
                    })
                    .map(|participant| participant.name.clone())
                    .collect()
            })
            .unwrap_or_default();
        for name in &self.candidates {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        names
    }

    /// A conversation whose owning view delivers each message, in a pane
    /// that can be seen while `visible`.
    pub fn delivered_by_owner(
        about: &'static str,
        visible: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut conversation = Self::create(about, window, cx);
        conversation.visible = visible;
        conversation
    }

    fn create(about: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| NameField::chat(window, cx));
        let input = cx.subscribe_in(
            &field,
            window,
            |conversation, _, event, window, cx| match event {
                NameEvent::Save => conversation.send(cx),
                NameEvent::Cancel => conversation.close(window, cx),
                NameEvent::Changed(_) => {
                    let state = conversation.draft_state(cx);
                    if state != conversation.presented_draft {
                        conversation.presented_draft = state;
                        cx.notify();
                    }
                }
            },
        );
        // Only what the draft has room for is copied from the clipboard.
        let paste = cx.subscribe(&field, |conversation, _, PastedImages(item), cx| {
            if !conversation.attachable() {
                return;
            }
            match conversation.image_room() {
                0 => {
                    let most = stored::IMAGES_PER_MESSAGE;
                    conversation.image_note = Some(format!("A message can carry {most} images."));
                    cx.notify();
                }
                room => conversation.attach(images::sources(item, room + 1), cx),
            }
        });
        let viewer_focus = cx.focus_handle();
        // Focus moved elsewhere, such as to another pane, closes the full
        // view, which would otherwise cover the window and miss Escape.
        let viewer_blur = cx.on_blur(&viewer_focus, window, |conversation, window, cx| {
            conversation.release_view(window);
            // Told while the window draws, the view would not be drawn again.
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        });
        // GPUI keeps an image's pixels until told to drop them.
        let release = cx.on_release_in(window, |conversation, window, _| {
            conversation.release_images(window)
        });
        // Another view's images done going up may let this one send.
        let sends = cx.observe_global::<ImageSends>(|conversation, cx| conversation.redraw(cx));
        Self {
            agents: crate::desktop::agent_status::LiveAgents::default(),
            record: None,
            agent: String::new(),
            about,
            anchor: None,
            plan_anchor: None,
            blocked: false,
            field,
            surface: None,
            open: false,
            document: None,
            toggle_requested: false,
            messages: Vec::new(),
            scroll: ScrollHandle::new(),
            return_focus: None,
            stored: None,
            active: false,
            recipient: None,
            candidates: Vec::new(),
            interaction_roles: HashMap::new(),
            read_error: None,
            visible: Rc::new(Cell::new(true)),
            bounds: Rc::new(Cell::new(None)),
            resizing: None,
            copied: None,
            expanded: std::collections::HashSet::new(),
            selection: RefCell::default(),
            thread_focus: cx.focus_handle(),
            clock: super::Clock::default(),
            painted: None,
            presented_draft: (true, false),
            draft_images: Vec::new(),
            loading_images: 0,
            image_note: None,
            shown_images: HashMap::new(),
            reading_image: false,
            requested_images: VecDeque::new(),
            wanted_images: HashSet::new(),
            viewing: None,
            viewing_generation: 0,
            viewer_reading: false,
            viewer_next: None,
            retired: Vec::new(),
            viewer_focus,
            window_id: window.window_handle().window_id(),
            attaching: None,
            _poll: None,
            _input: input,
            _paste: paste,
            _viewer_blur: viewer_blur,
            _release: release,
            _sends: sends,
        }
    }

    /// Who receives messages, what they refer to, and whether input is held.
    pub fn set_context(
        &mut self,
        agent: String,
        anchor: Option<String>,
        blocked: bool,
        cx: &mut Context<Self>,
    ) {
        if self.agent != agent || self.anchor != anchor || self.blocked != blocked {
            self.agent = agent;
            self.anchor = anchor;
            self.hold(blocked, true, cx);
        }
    }

    /// Hold or release input at once, before the owning view next renders,
    /// redrawing only if `shown`; otherwise the owner draws it when it shows.
    pub fn hold(&mut self, blocked: bool, shown: bool, cx: &mut Context<Self>) {
        self.blocked = blocked;
        self.field
            .update(cx, |field, _| field.set_read_only(blocked));
        if shown {
            cx.notify();
        }
    }

    /// The unsent draft.
    pub fn draft<'a>(&'a self, cx: &'a App) -> &'a str {
        self.field.read(cx).value()
    }

    /// The text of message `index`.
    pub fn text(&self, index: usize) -> &str {
        &self.messages[index].text
    }

    /// Message `index` is being sent again by the owning view.
    pub fn resending(&mut self, index: usize, cx: &mut Context<Self>) {
        self.messages[index].delivery = Delivery::Sending;
        cx.notify();
    }

    /// What became of message `index`, as the owning view's delivery found.
    pub fn complete(&mut self, index: usize, outcome: Outcome, cx: &mut Context<Self>) {
        self.messages[index].delivery = match outcome {
            Outcome::Accepted(_) => Delivery::Sent,
            Outcome::Refused(reason) => Delivery::NotSent(reason),
            Outcome::Unknown(reason) => Delivery::Unconfirmed(reason),
        };
        self.redraw(cx);
    }

    /// Redraw while the pane holding it can be seen; hidden, what changed
    /// is kept and drawn when the pane shows.
    fn redraw(&self, cx: &mut Context<Self>) {
        if self.visible.get() {
            cx.notify();
        }
    }

    /// Whether the person can see this conversation; only a seen one reads
    /// Backbone or moves its read marker.
    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        let was = self.active;
        self.active = active;
        if !active {
            self.rest();
            self.release_hidden(cx);
        }
        if active && !was {
            self.refresh(cx);
            self.start_polling(cx);
        }
    }

    /// Drop the wake its day labels asked for, for a thread no longer shown;
    /// it asks again when it is drawn.
    pub fn rest(&mut self) {
        self.clock = super::Clock::default();
    }

    /// Read at once if the person can see this conversation, as its pane
    /// asks when it shows again, and restart its poll timer if it paused
    /// while hidden.
    pub fn read_now(&mut self, cx: &mut Context<Self>) {
        if self.shown() {
            self.refresh(cx);
            self.start_polling(cx);
        }
    }

    fn poll_interval(&self) -> Option<Duration> {
        let supported = self.stored.as_ref()?.supported;
        poll_interval(self.shown(), self.open, supported)
    }

    /// Read again if shown, and say when to look next; `None` stops polling
    /// while the conversation is inactive or hidden, until it is shown again,
    /// and once Backbone turns out to keep no conversations.
    /// Sleeps `OPEN_POLL` while open and `CLOSED_POLL` while closed; opening
    /// or revealing restarts the timer immediately.
    fn poll(&mut self, cx: &mut Context<Self>) -> Option<Duration> {
        let due = self.poll_interval()?;
        let elapsed = self.stored.as_ref()?.read_at.map(|at| at.elapsed());
        let sleep = next_poll_wait(due, elapsed);
        if elapsed.is_none_or(|elapsed| elapsed >= due) {
            self.refresh(cx);
        }
        if let Some(painted) = self.painted {
            self.mark_read(painted, cx);
        }
        Some(sleep)
    }

    /// The person can see this conversation's pill or panel.
    fn shown(&self) -> bool {
        self.active && self.visible.get()
    }

    fn stored_live(&self) -> bool {
        self.stored.as_ref().is_some_and(Stored::live)
    }

    /// The request's target: the record's profile, kind and identity.
    fn target(&self) -> Option<stored::Client> {
        Some(self.stored.as_ref()?.bound.clone())
    }

    /// Read the newest page on an I/O worker.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.target() else {
            return;
        };
        let Some(stored) = self.stored.as_mut() else {
            return;
        };
        if !stored.begin_refresh() {
            return;
        }
        let started = std::time::Instant::now();
        stored.read_at = Some(started);
        let unsettled = stored.unsettled();
        let worker = cx.background_executor().spawn(async move {
            let mut newest = target.show(&stored::Page::Newest);
            let older = (!unsettled.is_empty() && newest.is_ok())
                .then(|| target.show(&stored::Page::Entries(unsettled)));
            if let Some(Err(error @ stored::Error::Connection(_))) = older.as_ref() {
                newest = Err(*error);
            }
            (newest, older)
        });
        cx.spawn(async move |this, cx| {
            let (result, older) = worker.await;
            let _ = this.update(cx, |conversation, cx| {
                let shown = conversation.shown();
                let seen = conversation.open && shown;
                let before = conversation.drawn();
                let Some(stored) = conversation.stored.as_mut() else {
                    return;
                };
                let mut failure = None;
                conversation.read_error = result.as_ref().err().copied();
                match result {
                    Ok(page) => {
                        stored.supported = Some(true);
                        if seen && stored.divider.is_none() {
                            stored.divider = Some(page.read_through.unwrap_or_default());
                        }
                        let mut returned: Vec<u64> =
                            page.entries.iter().map(|entry| entry.id).collect();
                        stored.receive(page);
                        stored.apply_older(
                            older
                                .and_then(Result::ok)
                                .into_iter()
                                .flat_map(|page| page.entries),
                            &mut returned,
                        );
                        stored.settle(started, &returned);
                    }
                    // A record Backbone has no conversation for keeps the
                    // one-way messages.
                    Err(stored::Error::UnknownArtifact) => {
                        stored.supported = Some(false);
                    }
                    // Keep the last page while Backbone is briefly unavailable.
                    Err(error) => failure = Some(error),
                }
                let follow_up = stored.finish_refresh(shown);
                conversation.route_waiting(failure, cx);
                // A poll that brings nothing new does not redraw, nor one
                // landing while it cannot be seen, which showing draws.
                if conversation.drawn() != before && conversation.shown() {
                    cx.notify();
                }
                if follow_up {
                    conversation.refresh(cx);
                }
            });
        })
        .detach();
    }

    /// What the thread draws from its reads, to tell whether one changed it.
    fn drawn(&self) -> impl PartialEq + use<> {
        (
            self.stored.as_ref().map(|stored| {
                (
                    stored.supported,
                    stored.page.clone(),
                    stored.earlier.clone(),
                    stored.divider,
                    stored.redelivery.clone(),
                )
            }),
            self.read_error,
            self.messages
                .iter()
                .map(|message| message.delivery.clone())
                .collect::<Vec<_>>(),
        )
    }

    /// Send the messages written before Backbone first answered, now that it
    /// has; with no answer they are not sent, and Retry asks again.
    fn route_waiting(&mut self, failure: Option<stored::Error>, cx: &mut Context<Self>) {
        let supported = self.stored.as_ref().and_then(|stored| stored.supported);
        let waiting: Vec<usize> = (0..self.messages.len())
            .filter(|&index| {
                let message = &self.messages[index];
                message.via.is_none() && message.delivery == Delivery::Sending
            })
            .collect();
        for index in waiting {
            match waiting_send(supported, failure) {
                Waiting::Post => self.post(index, cx),
                Waiting::Route => self.route(index, cx),
                Waiting::NotSent(reason) => {
                    self.messages[index].delivery = Delivery::NotSent(reason)
                }
            }
        }
    }

    /// Load the page before the oldest entry shown.
    fn load_earlier(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.target() else {
            return;
        };
        let Some(stored) = self.stored.as_mut().filter(|stored| !stored.reading) else {
            return;
        };
        let Some(cursor) = stored.earlier_cursor.clone() else {
            return;
        };
        stored.reading = true;
        let worker = cx
            .background_executor()
            .spawn(async move { target.show(&stored::Page::Before(cursor)) });
        cx.spawn(async move |this, cx| {
            let result = worker.await;
            let _ = this.update(cx, |conversation, cx| {
                let shown = conversation.shown();
                let Some(stored) = conversation.stored.as_mut() else {
                    return;
                };
                if let Err(error @ stored::Error::Connection(_)) = &result {
                    conversation.read_error = Some(*error);
                }
                if let Ok(page) = result {
                    let mut entries = page.entries;
                    entries.append(&mut stored.earlier);
                    // A retry can return an entry already in the older page.
                    entries.sort_by_key(|entry| entry.id);
                    entries.dedup_by_key(|entry| entry.id);
                    stored.earlier = entries;
                    stored.earlier_cursor = page.older;
                }
                let follow_up = stored.finish_refresh(shown);
                if shown {
                    cx.notify();
                }
                if follow_up {
                    conversation.refresh(cx);
                }
            });
        })
        .detach();
    }

    /// A painted frame reached this entry; never include a later poll.
    fn mark_read(&mut self, painted_last: u64, cx: &mut Context<Self>) {
        let covered = self.viewing.is_some() || ImageCover::covers(self.window_id, cx);
        if !(self.open && self.shown()) || covered {
            return;
        }
        self.painted = self.painted.max(Some(painted_last));
        let target = self.target();
        let Some(stored) = self.stored.as_mut() else {
            return;
        };
        if !read_marker_due(stored.mark_at, std::time::Instant::now()) {
            return;
        }
        let (Some(last), Some(page)) = (stored.last(), stored.page.as_ref()) else {
            return;
        };
        let last = last.min(painted_last);
        if page.read_through.is_some_and(|read| read >= last) || stored.marking >= Some(last) {
            return;
        }
        stored.marking = Some(last);
        stored.mark_at = Some(std::time::Instant::now());
        let target = target.expect("stored conversation");
        let worker = cx
            .background_executor()
            .spawn(async move { target.read(last) });
        cx.spawn(async move |this, cx| {
            let counts = worker.await;
            let _ = this.update(cx, |conversation, cx| {
                let before = conversation.drawn();
                let Some(stored) = conversation.stored.as_mut() else {
                    return;
                };
                if let Err(error @ stored::Error::Connection(_)) = &counts {
                    conversation.read_error = Some(*error);
                }
                // A later request owns the marker; a failed one may be asked again.
                if stored.marking == Some(last) {
                    stored.marking = None;
                }
                if let (Ok(counts), Some(page)) = (counts, stored.page.as_mut()) {
                    page.read_through = Some(counts.read_through);
                    page.unread = counts.unread;
                    page.total = counts.total;
                }
                if conversation.drawn() != before && conversation.shown() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Store message `index` in Backbone's conversation, on an I/O worker.
    fn post(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(target) = self.target() else {
            return;
        };
        let chosen = self.recipient.clone().filter(|_| self.needs_recipient());
        let message = &mut self.messages[index];
        // A retry reuses the request, so it keeps the first recipient too.
        if message.via != Some(Via::Stored) {
            message.recipient = chosen.map(|name| {
                self.interaction_roles
                    .get(&name)
                    .map_or(name.clone(), |(id, _)| id.clone())
            });
        }
        let recipient = message.recipient.clone();
        message.via = Some(Via::Stored);
        // A refused retry says nothing about an earlier attempt that may have
        // been stored.
        let uncertain = matches!(message.delivery, Delivery::Unconfirmed(_));
        message.delivery = Delivery::Sending;
        let mut request = stored::Message {
            request_id: message.request_id.clone(),
            text: message.text.clone(),
            recipient,
            anchor: message.stored_anchor.clone(),
            attachments: Vec::new(),
        };
        // Each image goes up once; the message then names them all.
        let mut kept: Vec<Option<String>> = message
            .images
            .iter()
            .map(|picked| picked.uploaded.clone())
            .collect();
        let uploads: Vec<(usize, &'static str, Arc<Vec<u8>>)> = message
            .images
            .iter()
            .enumerate()
            .filter(|(_, picked)| picked.uploaded.is_none())
            .map(|(at, picked)| (at, picked.media_type, picked.bytes.clone()))
            .collect();
        let sending = (!message.images.is_empty()).then(|| target.thread());
        if let Some(thread) = &sending {
            cx.default_global::<ImageSends>().begin(thread.clone());
        }
        let worker = cx.background_executor().spawn(async move {
            for (at, media_type, bytes) in uploads {
                match target.upload(media_type, bytes.to_vec()) {
                    stored::Upload::Kept(id) => kept[at] = Some(id),
                    // The message was never posted, so nothing was sent.
                    stored::Upload::Refused(why) => return (kept, Err(why)),
                    stored::Upload::Unknown => {
                        return (
                            kept,
                            Err("An image did not finish uploading. Nothing was sent.".into()),
                        );
                    }
                }
            }
            request.attachments = kept.iter().flatten().cloned().collect();
            let outcome = target.send(&request);
            (kept, Ok(outcome))
        });
        cx.spawn(async move |this, cx| {
            let (kept, outcome) = worker.await;
            // Settled in the same turn as the message, even if this view went.
            if let Some(thread) = sending {
                cx.update(|cx| cx.default_global::<ImageSends>().end(&thread));
            }
            let _ = this.update(cx, |conversation, cx| {
                for (picked, id) in conversation.messages[index].images.iter_mut().zip(kept) {
                    picked.uploaded = id;
                }
                let outcome = match outcome {
                    Ok(outcome) => outcome,
                    Err(why) => {
                        conversation.messages[index].delivery = Delivery::NotSent(why);
                        conversation.redraw(cx);
                        return;
                    }
                };
                conversation.messages[index].delivery = match outcome {
                    stored::Outcome::Accepted(entry) => {
                        // Its thumbnails are already here, so nothing reads them
                        // back; the stored entry shows them, and the bytes go.
                        let sent = std::mem::take(&mut conversation.messages[index].images);
                        for picked in sent {
                            if let Some(id) = picked.uploaded {
                                // One drawn already, read back meanwhile, stays.
                                match conversation.shown_images.get(&id) {
                                    Some(images::Shown::Ready(_)) => {
                                        conversation.retired.push(picked.thumbnail)
                                    }
                                    _ => {
                                        conversation
                                            .shown_images
                                            .insert(id, images::Shown::Ready(picked.thumbnail));
                                    }
                                }
                            }
                        }
                        conversation.add_entry(*entry);
                        // A closed or hidden thread keeps none; it reads them when shown.
                        if !conversation.open || !conversation.shown() {
                            conversation.release_hidden(cx);
                        }
                        Delivery::Stored
                    }
                    stored::Outcome::Refused { error, message } => refused(
                        &mut conversation.messages[index],
                        &error,
                        message,
                        uncertain,
                    ),
                    // Nothing was stored under this ID, so sending again takes a new one.
                    stored::Outcome::Conflict => {
                        conversation.messages[index].request_id =
                            uuid::Uuid::now_v7().simple().to_string();
                        Delivery::NotSent(
                            "Agent Backbone did not take it. Nothing was sent.".into(),
                        )
                    }
                    stored::Outcome::AlreadyPending | stored::Outcome::Unknown => {
                        Delivery::Unconfirmed("Agent Backbone did not confirm it.".into())
                    }
                };
                conversation.redraw(cx);
            });
        })
        .detach();
        self.redraw(cx);
    }

    /// Queue a stored message whose delivery failed again; the entry stays one.
    fn redeliver(&mut self, entry: u64, cx: &mut Context<Self>) {
        let Some(target) = self.target() else {
            return;
        };
        let Some(stored) = self.stored.as_mut() else {
            return;
        };
        let Some((request, previously_unconfirmed)) =
            Redelivery::begin(&mut stored.redelivery, entry)
        else {
            return;
        };
        let worker = cx.background_executor().spawn(async move {
            Redelivery::send(&target, entry, request, previously_unconfirmed)
        });
        cx.spawn(async move |this, cx| {
            let (state, accepted) = worker.await;
            let _ = this.update(cx, |conversation, cx| {
                if let Some(accepted) = accepted {
                    conversation.add_entry(*accepted);
                }
                if let Some(stored) = conversation.stored.as_mut() {
                    stored.redelivery.insert(entry, state);
                }
                conversation.redraw(cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Put an entry Backbone returned in its place, replacing the shown copy.
    fn add_entry(&mut self, entry: stored::Entry) {
        let Some(stored) = self.stored.as_mut() else {
            return;
        };
        if let Some(shown) = stored.entry_mut(entry.id) {
            *shown = entry;
        } else if let Some(page) = stored.page.as_mut() {
            page.entries.push(entry);
            page.entries.sort_by_key(|entry| entry.id);
        }
    }

    /// Whether the expanded discussion currently occupies its panel width.
    pub fn panel_is_open(&self) -> bool {
        self.open
    }

    /// Reopen a retained discussion without replacing its draft or anchor.
    pub fn open_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open {
            self.toggle(window, cx);
        }
    }

    /// Reader shortcuts must not consume typing or navigation in this thread.
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.thread_focus.contains_focused(window, cx)
            || self.field.read(cx).focus.is_focused(window)
    }

    /// Open or close the panel from a key, which has no window to focus with.
    pub fn request_toggle(&mut self, cx: &mut Context<Self>) {
        self.toggle_requested = true;
        cx.notify();
    }

    fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            self.close(window, cx);
        } else {
            self.return_focus = window.focused(cx);
            self.open = true;
            if let Some(stored) = &mut self.stored {
                stored.divider = stored
                    .page
                    .as_ref()
                    .map(|page| page.read_through.unwrap_or_default());
            }
            self.scroll = ScrollHandle::new();
            self.refresh(cx);
            self.start_polling(cx);
            let focus = self.field.read(cx).focus.clone();
            window.focus(&focus, cx);
            self.remember_panel();
            cx.notify();
        }
    }

    /// Open or close a document's panel as it was last left, before its
    /// reader shows it; a draft and the thread stay as they are. It leaves
    /// keyboard focus where it is: the reader may be in a pane not in use.
    /// Returns `true` when it already requested a refresh for the shown thread.
    pub fn follow_panel(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(document) = &self.document else {
            return false;
        };
        let open = panel_left_open(document);
        if open == self.open {
            return false;
        }
        self.open = open;
        self.return_focus = None;
        if !open {
            // A closed panel keeps its draft but none of its pixels.
            self.release_hidden(cx);
        }
        self.viewing = None;
        if let Some(stored) = &mut self.stored {
            stored.divider = open
                .then(|| {
                    stored
                        .page
                        .as_ref()
                        .map(|page| page.read_through.unwrap_or_default())
                })
                .flatten();
        }
        let mut refreshed = false;
        if open {
            self.scroll = ScrollHandle::new();
            if self.shown() {
                self.refresh(cx);
                refreshed = true;
            }
        }
        if self.shown() {
            self.start_polling(cx);
        }
        cx.notify();
        refreshed
    }

    /// Note whether this document's panel is open, for its other panels.
    fn remember_panel(&self) {
        if let Some(document) = &self.document {
            leave_panel(document, self.open);
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        self.release_hidden(cx);
        self.remember_panel();
        if let Some(stored) = &mut self.stored {
            stored.divider = None;
        }
        match self.return_focus.take() {
            Some(focus) => window.focus(&focus, cx),
            None => window.blur(cx),
        }
        if let Some(surface) = &self.surface {
            surface.borrow().focus();
        }
        cx.notify();
    }

    fn draft_state(&self, cx: &gpui::App) -> (bool, bool) {
        (self.draft(cx).is_empty(), self.can_send(cx))
    }

    fn can_send(&self, cx: &gpui::App) -> bool {
        let field = self.field.read(cx);
        // A skill or policy sends only once Backbone has its conversation.
        let ready = self.stored.as_ref().is_none_or(|stored| {
            (self.record.is_some() && !matches!(stored.kind, Kind::Plan | Kind::Interaction))
                || stored.live()
        });
        ready
            && !self.blocked
            && !field.composing()
            && !field.value().trim().is_empty()
            && (self.recipient.is_some() || !self.needs_recipient())
            && self.images_busy(cx).is_none()
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if !self.can_send(cx) {
            return;
        }
        let text = self.field.read(cx).value().to_owned();
        self.field.update(cx, |field, cx| field.clear(cx));
        let images = std::mem::take(&mut self.draft_images);
        self.image_note = None;
        self.presented_draft = self.draft_state(cx);
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |now| now.as_secs_f64());
        self.messages.push(Message {
            request_id: uuid::Uuid::now_v7().simple().to_string(),
            via: None,
            recipient: None,
            text,
            anchor: self.anchor.clone(),
            stored_anchor: self.plan_anchor.clone().or_else(|| {
                self.record.as_ref().map(|(item, _)| stored::Anchor {
                    revision_id: Some(item.id.to_string()),
                    label: self.anchor.clone(),
                    ..stored::Anchor::default()
                })
            }),
            images,
            at,
            delivery: Delivery::Sending,
        });
        let index = self.messages.len() - 1;
        self.route(index, cx);
    }

    /// Send message `index` the way this conversation sends; until Backbone
    /// first answers it waits, so a message is never sent both ways.
    fn route(&mut self, index: usize, cx: &mut Context<Self>) {
        match self.stored.as_ref().map(|stored| stored.supported) {
            Some(Some(true)) => self.post(index, cx),
            Some(None) => {
                self.messages[index].delivery = Delivery::Sending;
                self.refresh(cx);
                cx.notify();
            }
            _ if self.record.is_some() => self.deliver(index, cx),
            _ if self.plan_anchor.is_some() => {
                let what = match self.stored.as_ref().map(|stored| stored.kind) {
                    Some(Kind::Interaction) => "message discussion",
                    Some(Kind::Skill) => "skill discussion",
                    Some(Kind::Policy) => "policy discussion",
                    _ => "plan conversation",
                };
                self.messages[index].delivery = Delivery::NotSent(format!(
                    "Agent Backbone could not open this {what}. Nothing was sent."
                ));
                self.redraw(cx);
            }
            _ => {
                self.messages[index].via = Some(Via::Owner);
                cx.emit(ConversationEvent::Send(index));
                self.redraw(cx);
            }
        }
    }

    /// Send message `index` again the way it first went: through Backbone's
    /// conversation with the same key, which it stores at most once; as
    /// feedback when nothing was accepted; or as an owning view's same saved
    /// request when the outcome was unknown. An owning view's refused message
    /// is edited and sent anew, since its context may have changed. One that
    /// never went out is sent as a new message would be.
    /// Nothing is retried while an earlier message's images go up, which
    /// it must not overtake.
    fn retry(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.sending_images(cx) {
            return;
        }
        let message = &self.messages[index];
        match (message.via, &message.delivery) {
            (Some(Via::Stored), Delivery::NotSent(_) | Delivery::Unconfirmed(_)) => {
                self.post(index, cx)
            }
            (Some(Via::Feedback), Delivery::NotSent(_)) => self.deliver(index, cx),
            (Some(Via::Owner), Delivery::Unconfirmed(_)) => {
                cx.emit(ConversationEvent::Retry(index))
            }
            (None, Delivery::NotSent(_)) => self.route(index, cx),
            _ => {}
        }
    }

    /// Move a message that was not sent back into an empty composer.
    fn edit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.blocked
            || !self.draft(cx).is_empty()
            || !self.draft_images.is_empty()
            || self.loading_images > 0
            || !matches!(self.messages[index].delivery, Delivery::NotSent(_))
        {
            return;
        }
        let text = self.messages[index].text.clone();
        self.draft_images = std::mem::take(&mut self.messages[index].images);
        self.messages[index].delivery = Delivery::Moved;
        self.field
            .update(cx, |field, cx| field.set_value(&text, cx));
        let focus = self.field.read(cx).focus.clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Send message `index` once, on the feedback thread.
    fn deliver(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(target) = self.record.as_ref().map(|(_, target)| target.clone()) else {
            return;
        };
        let message = &mut self.messages[index];
        message.via = Some(Via::Feedback);
        if !message.images.is_empty() {
            message.delivery = Delivery::NotSent(
                "Images go only into a conversation Agent Backbone keeps. Nothing was sent.".into(),
            );
            self.redraw(cx);
            return;
        }
        message.delivery = Delivery::Sending;
        let text = message.text.clone();
        let (sender, worker) = futures::channel::oneshot::channel();
        let queued = feedback_worker().is_some_and(|queue| {
            queue
                .send(Box::new(move || {
                    let started = std::time::Instant::now();
                    let outcome = target.send(&text);
                    let result = match &outcome {
                        Outcome::Accepted(_) => "accepted",
                        Outcome::Refused(_) => "refused",
                        Outcome::Unknown(_) => "unknown",
                    };
                    tracing::debug!(
                        event = "feedback_finished",
                        result,
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "Feedback submission finished"
                    );
                    let _ = sender.send(outcome);
                }))
                .is_ok()
        });
        cx.spawn(async move |this, cx| {
            let outcome = match queued {
                // Never started: nothing was sent.
                false => Outcome::Refused("Could not start sending. Try again.".into()),
                true => worker.await.unwrap_or_else(|_| {
                    Outcome::Unknown(
                        "The send did not finish. Check with the author before sending again."
                            .into(),
                    )
                }),
            };
            let _ = this.update(cx, |conversation, cx| {
                conversation.complete(index, outcome, cx)
            });
        })
        .detach();
        self.redraw(cx);
    }
}

impl Conversation {
    /// Whether the person may add images: in a Document's conversation that
    /// Backbone keeps, which stores them with the message.
    fn attachable(&self) -> bool {
        !self.blocked
            && self.stored.as_ref().is_some_and(|stored| {
                stored.kind == Kind::Document && stored.supported == Some(true)
            })
    }

    /// Why Send waits for images, if it does: some are still being read, or
    /// an earlier message's are still going up, which its later messages
    /// must not overtake.
    fn images_busy(&self, cx: &App) -> Option<&'static str> {
        images_busy(self.loading_images, self.sending_images(cx))
    }

    /// Whether a message's images are going up to this conversation, from
    /// this view or another of it.
    fn sending_images(&self, cx: &App) -> bool {
        self.target().is_some_and(|target| {
            cx.try_global::<ImageSends>()
                .is_some_and(|sends| sends.busy(&target.thread()))
        })
    }

    /// Add images from `sources` to the draft, up to a message's most.
    fn attach(&mut self, sources: Vec<images::Source>, cx: &mut Context<Self>) {
        if !self.attachable() || sources.is_empty() {
            return;
        }
        let most = stored::IMAGES_PER_MESSAGE;
        let room = self.image_room();
        self.image_note =
            (sources.len() > room).then(|| format!("A message can carry {most} images."));
        let sources: Vec<images::Source> = sources.into_iter().take(room).collect();
        if sources.is_empty() {
            cx.notify();
            return;
        }
        self.loading_images += sources.len();
        let count = sources.len();
        // Each batch is decoded after the one before, so separate pastes
        // never decode more at once than one choice of files does.
        let executor = cx.background_executor().clone();
        let earlier = self.attaching.take();
        self.attaching = Some(cx.spawn(async move |this, cx| {
            if let Some(earlier) = earlier {
                earlier.await;
            }
            let loaded = executor
                .spawn(async move { sources.into_iter().map(images::load).collect::<Vec<_>>() })
                .await;
            let _ = this.update(cx, |conversation, cx| {
                conversation.loading_images = conversation.loading_images.saturating_sub(count);
                for picked in loaded {
                    match picked {
                        Ok(_) if conversation.draft_images.len() >= most => {
                            conversation.image_note =
                                Some(format!("A message can carry {most} images."));
                        }
                        Ok(picked) => conversation.draft_images.push(picked),
                        Err(why) => conversation.image_note = Some(why),
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Ask for image files to add to the draft.
    fn choose_images(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let _ = this.update(cx, |conversation, cx| {
                let sources = paths.into_iter().map(images::Source::File).collect();
                conversation.attach(sources, cx);
            });
        })
        .detach();
    }

    /// How many more images the draft can take.
    fn image_room(&self) -> usize {
        stored::IMAGES_PER_MESSAGE.saturating_sub(self.draft_images.len() + self.loading_images)
    }

    /// The images whose thumbnails the thread keeps: those the person
    /// asked for, latest first, then the thread's newest.
    fn wanted_images(&self) -> Vec<String> {
        let Some(stored) = self.stored.as_ref().filter(|stored| stored.live()) else {
            return Vec::new();
        };
        let held: Vec<&str> = stored
            .earlier
            .iter()
            .chain(stored.page.iter().flat_map(|page| &page.entries))
            .filter_map(|entry| match &entry.body {
                Body::Message { attachments, .. } => Some(attachments),
                _ => None,
            })
            .flatten()
            .rev()
            .map(|attachment| attachment.attachment_id.as_str())
            .collect();
        kept_images(&held, &self.requested_images)
    }

    /// Read image `id`'s thumbnail before others, as the person asked.
    fn request_image(&mut self, id: &str, cx: &mut Context<Self>) {
        self.requested_images.retain(|requested| requested != id);
        if self.requested_images.len() == REQUESTED_IMAGES {
            self.requested_images.pop_front();
        }
        self.requested_images.push_back(id.to_owned());
        self.wanted_images.insert(id.to_owned());
        if matches!(self.shown_images.get(id), Some(images::Shown::Failed)) {
            self.shown_images.remove(id);
        }
        self.read_images(cx);
        cx.notify();
    }

    /// Read the next image the thread keeps that isn't here yet, one at a
    /// time and only while the thread is in view, so a long thread never
    /// crowds Backbone's readers: those asked for first, then the newest,
    /// as the thread opens at its end. Only its thumbnail is kept.
    fn read_images(&mut self, cx: &mut Context<Self>) {
        if self.reading_image || !self.open || !self.shown() {
            return;
        }
        let wanted = self
            .wanted_images()
            .into_iter()
            .find(|id| !self.shown_images.contains_key(id));
        let (Some(id), Some(target)) = (wanted, self.target()) else {
            return;
        };
        self.shown_images.insert(id.clone(), images::Shown::Loading);
        self.reading_image = true;
        let read = id.clone();
        let worker = cx.background_executor().spawn(async move {
            let bytes = target.image(&read).ok()?;
            images::still(&bytes, images::THUMBNAIL)
        });
        cx.spawn(async move |this, cx| {
            let thumbnail = worker.await;
            let _ = this.update(cx, |conversation, cx| {
                conversation.reading_image = false;
                // Only into the place it was read for: a sent image's own
                // thumbnail may have taken it, drawn already, or the thread
                // let it go, hidden or moved on, meanwhile.
                if matches!(
                    conversation.shown_images.get(&id),
                    Some(images::Shown::Loading)
                ) {
                    conversation.shown_images.insert(
                        id,
                        thumbnail.map_or(images::Shown::Failed, images::Shown::Ready),
                    );
                }
                conversation.read_images(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Show `original` over the window, decoding it at a bounded size, and
    /// reading it from Backbone first if it is stored.
    fn open_image(
        &mut self,
        original: images::Original,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.release_view(window);
        self.viewing = Some(images::Viewing::Loading);
        self.viewing_generation += 1;
        self.viewer_next = Some(original);
        window.focus(&self.viewer_focus, cx);
        self.read_view(cx);
        cx.notify();
    }

    /// Read the image chosen for the full view, unless one is being read:
    /// then it waits, and only the latest choice is read after it.
    fn read_view(&mut self, cx: &mut Context<Self>) {
        if self.viewer_reading {
            return;
        }
        let Some(original) = self.viewer_next.take() else {
            return;
        };
        self.viewer_reading = true;
        let generation = self.viewing_generation;
        let target = self.target();
        let worker = cx.background_executor().spawn(async move {
            let bytes = match original {
                images::Original::Bytes(bytes) => bytes,
                images::Original::Stored(id) => Arc::new(target?.image(&id).ok()?),
            };
            images::still(&bytes, images::FULL)
        });
        cx.spawn(async move |this, cx| {
            let image = worker.await;
            let _ = this.update(cx, |conversation, cx| {
                conversation.viewer_reading = false;
                if conversation.viewing_generation == generation && conversation.viewing.is_some() {
                    conversation.viewing =
                        Some(image.map_or(images::Viewing::Failed, images::Viewing::Ready));
                    cx.notify();
                }
                conversation.read_view(cx);
            });
        })
        .detach();
    }

    /// Whether an image covers the window, so native pages must be hidden.
    pub fn covers_window(&self) -> bool {
        self.open && self.shown() && self.viewing.is_some()
    }

    /// Let go of the full view's pixels, in the window's atlas too, and of
    /// an image chosen but not yet read.
    fn release_view(&mut self, window: &mut Window) {
        self.viewer_next = None;
        if let Some(images::Viewing::Ready(image)) = self.viewing.take() {
            let _ = window.drop_image(image);
        }
        for image in self.retired.drain(..) {
            let _ = window.drop_image(image);
        }
    }

    /// Drop the thumbnails the thread no longer keeps, such as older ones
    /// or those after moving to another document, so they don't pile up.
    fn forget_images(&mut self, window: &mut Window) {
        if !self.stored_live() {
            return;
        }
        self.wanted_images = self.wanted_images().into_iter().collect();
        let gone: Vec<String> = self
            .shown_images
            .keys()
            .filter(|id| !self.wanted_images.contains(id.as_str()))
            .cloned()
            .collect();
        for id in gone {
            if let Some(images::Shown::Ready(image)) = self.shown_images.remove(&id) {
                let _ = window.drop_image(image);
            }
        }
    }

    /// Let go of a hidden conversation's pixels: they are read again when it
    /// shows. Released once the window is done drawing, so from it too.
    pub(super) fn release_hidden(&mut self, cx: &mut Context<Self>) {
        self.viewer_next = None;
        let viewed = match self.viewing.take() {
            Some(images::Viewing::Ready(image)) => Some(image),
            _ => None,
        };
        let released: Vec<Arc<gpui::RenderImage>> = std::mem::take(&mut self.shown_images)
            .into_values()
            .filter_map(|shown| match shown {
                images::Shown::Ready(image) => Some(image),
                _ => None,
            })
            .chain(self.retired.drain(..))
            .chain(viewed)
            .collect();
        if !released.is_empty() {
            cx.defer(move |cx| {
                for image in released {
                    cx.drop_image(image, None);
                }
            });
        }
    }

    /// Drop every image's pixels from the window, as the conversation goes.
    fn release_images(&mut self, window: &mut Window) {
        self.release_view(window);
        let thumbnails = std::mem::take(&mut self.shown_images)
            .into_values()
            .filter_map(|shown| match shown {
                images::Shown::Ready(image) => Some(image),
                _ => None,
            })
            .chain(self.draft_images.drain(..).map(|picked| picked.thumbnail))
            .chain(
                self.messages
                    .iter_mut()
                    .flat_map(|message| message.images.drain(..))
                    .map(|picked| picked.thumbnail),
            );
        for image in thumbnails {
            let _ = window.drop_image(image);
        }
    }

    /// Small copies of images, each opening its image full size; with
    /// `removable`, each has a button that takes it out of the draft. A
    /// stored image that could not be read is read again when chosen.
    fn thumbnails<'a>(
        &self,
        key: &str,
        pictures: impl Iterator<Item = (Option<&'a images::Shown>, images::Original)>,
        removable: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let side = px(t.size.send_button * if removable { 2.0 } else { 3.0 });
        let mut row = div().flex().flex_wrap().gap(px(t.space.s6));
        let mut any = false;
        for (at, (picture, original)) in pictures.enumerate() {
            any = true;
            let frame = div()
                .id(SharedString::from(format!("{key}-image-{at}")))
                .relative()
                .size(side)
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(t.radius.pane))
                .overflow_hidden()
                .border(px(t.size.hairline))
                .border_color(c.line_strong)
                .bg(c.surface);
            let frame = match picture {
                Some(images::Shown::Ready(image)) => frame
                    .cursor_pointer()
                    .role(gpui::accesskit::Role::Button)
                    .aria_label("Open image")
                    .child(
                        gpui::img(image.clone())
                            .size_full()
                            .object_fit(gpui::ObjectFit::Cover),
                    )
                    .on_click(cx.listener(move |conversation, _, window, cx| {
                        conversation.open_image(original.clone(), window, cx)
                    })),
                Some(images::Shown::Failed) => ui::text(frame, &t.text.meta)
                    .text_color(c.muted)
                    .text_center()
                    .cursor_pointer()
                    .role(gpui::accesskit::Role::Button)
                    .aria_label("Image not read. Try again")
                    .child("Try again")
                    .on_click(cx.listener(move |conversation, _, _, cx| {
                        if let images::Original::Stored(id) = &original {
                            conversation.request_image(id, cx);
                        }
                    })),
                None if matches!(&original, images::Original::Stored(id)
                    if !self.wanted_images.contains(id)) =>
                {
                    ui::text(frame, &t.text.meta)
                        .text_color(c.muted)
                        .text_center()
                        .cursor_pointer()
                        .role(gpui::accesskit::Role::Button)
                        .aria_label("Show image")
                        .child("Show image")
                        .on_click(cx.listener(move |conversation, _, _, cx| {
                            if let images::Original::Stored(id) = &original {
                                conversation.request_image(id, cx);
                            }
                        }))
                }
                _ => frame.child(ui::sending_spinner(SharedString::from(format!(
                    "{key}-image-{at}-reading"
                )))),
            };
            let frame = if removable {
                frame.child(
                    div()
                        .absolute()
                        .top(px(t.space.s2))
                        .right(px(t.space.s2))
                        .child(
                            ui::icon_button(SharedString::from(format!("{key}-remove-{at}")), "x")
                                .role(gpui::accesskit::Role::Button)
                                .aria_label("Remove image")
                                .bg(c.panel)
                                .on_click(cx.listener(move |conversation, _, window, cx| {
                                    if at < conversation.draft_images.len() {
                                        let removed = conversation.draft_images.remove(at);
                                        let _ = window.drop_image(removed.thumbnail);
                                    }
                                    conversation.image_note = None;
                                    cx.stop_propagation();
                                    cx.notify();
                                })),
                        ),
                )
            } else {
                frame
            };
            row = row.child(frame);
        }
        any.then_some(row)
    }

    /// The image the person opened, over the whole window; a click or
    /// Escape closes it. Native pages are hidden meanwhile (see
    /// [`Self::covers_window`]).
    fn viewer(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let viewing = self.viewing.as_ref()?;
        let (t, c) = (tokens(), colors());
        let size = window.viewport_size();
        let content = match viewing {
            images::Viewing::Ready(image) => gpui::img(image.clone())
                .size_full()
                .object_fit(gpui::ObjectFit::Contain)
                .into_any_element(),
            images::Viewing::Loading => {
                ui::sending_spinner("conversation-image-viewer-reading").into_any_element()
            }
            images::Viewing::Failed => ui::text(div().text_color(c.muted), &t.text.body)
                .child("The image could not be read.")
                .into_any_element(),
        };
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(gpui::point(px(0.), px(0.)))
                    .child(
                        div()
                            .id("conversation-image-viewer")
                            .track_focus(&self.viewer_focus)
                            .role(gpui::accesskit::Role::Dialog)
                            .aria_label("Image. Click or press Escape to close.")
                            .w(size.width)
                            .h(size.height)
                            .p(px(t.space.s28))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(gpui::Rgba {
                                a: 0.92,
                                ..c.ground
                            })
                            .occlude()
                            .cursor_pointer()
                            .child(content)
                            .on_click(cx.listener(|conversation, _, window, cx| {
                                conversation.close_viewer(window, cx)
                            }))
                            .on_key_down(cx.listener(
                                |conversation, event: &gpui::KeyDownEvent, window, cx| {
                                    if event.keystroke.key == "escape" {
                                        cx.stop_propagation();
                                        conversation.close_viewer(window, cx);
                                    }
                                },
                            )),
                    ),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }

    fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_view(window);
        let focus = self.field.read(cx).focus.clone();
        window.focus(&focus, cx);
        cx.notify();
    }
}

/// Why Send waits: images still being read (`loading`), or an earlier
/// message's images still going up (`sending`), which a later message must
/// not overtake.
fn images_busy(loading: usize, sending: bool) -> Option<&'static str> {
    if loading > 0 {
        Some("Adding images…")
    } else if sending {
        Some("Sending images…")
    } else {
        None
    }
}

/// The images a thread keeps thumbnails of, from those it `held`, newest
/// first: the ones `requested` still there, latest first, then the newest,
/// up to [`SHOWN_IMAGES`].
fn kept_images(held: &[&str], requested: &VecDeque<String>) -> Vec<String> {
    let mut kept: Vec<String> = requested
        .iter()
        .rev()
        .filter(|id| held.contains(&id.as_str()))
        .cloned()
        .collect();
    for id in held.iter().take(SHOWN_IMAGES) {
        if !kept.iter().any(|known| known == id) {
            kept.push((*id).to_owned());
        }
    }
    kept
}

/// What Backbone's refusal of `message` means for it. An image no longer
/// kept goes up again on a retry, which is then a new request: the refused
/// one named the old. Backbone answers a repeated request as it first did,
/// so that refusal says the message was never stored, even after an
/// unknown outcome (`uncertain`), which any other refusal leaves unknown.
fn refused(message: &mut Message, error: &str, why: String, uncertain: bool) -> Delivery {
    if error == "unknown_attachment" {
        upload_again(message);
        Delivery::NotSent(why)
    } else if uncertain {
        Delivery::Unconfirmed(why)
    } else {
        Delivery::NotSent(why)
    }
}

/// After Backbone refused `message` for naming an image it no longer
/// keeps: upload its images again, under a new request, since the refused
/// one named the old IDs.
fn upload_again(message: &mut Message) {
    for picked in &mut message.images {
        picked.uploaded = None;
    }
    message.request_id = uuid::Uuid::now_v7().simple().to_string();
}

/// A feedback send, run on [`feedback_worker`].
type FeedbackSend = Box<dyn FnOnce() + Send>;

/// The thread that sends feedback, one message at a time, or `None` when it
/// could not start. Verifying a Document's author can wait as long as
/// reading it, which would hold a shared background worker, and one thread
/// keeps slow sends from multiplying.
fn feedback_worker() -> Option<&'static std::sync::mpsc::Sender<FeedbackSend>> {
    static WORKER: std::sync::OnceLock<Option<std::sync::mpsc::Sender<FeedbackSend>>> =
        std::sync::OnceLock::new();
    WORKER
        .get_or_init(|| {
            let (queue, sends) = std::sync::mpsc::channel::<FeedbackSend>();
            std::thread::Builder::new()
                .name("feedback".into())
                .spawn(move || sends.into_iter().for_each(|send| send()))
                .ok()
                .map(|_| queue)
        })
        .as_ref()
}

/// What the conversation is about, as its header and composer name it.
fn subject(item: &ReportItem) -> &'static str {
    match item.content {
        ReportContent::Progress { .. } => "about this report",
        ReportContent::Response { .. } => "about this answer",
        ReportContent::Document(_) => "about this document",
    }
}

impl Conversation {
    /// The open panel's left edge, which drags to resize it, and a canvas
    /// that records where the panel is and follows the drag. The width is
    /// shared by every conversation and saved when the drag ends.
    fn resize_handle(&self, cx: &mut Context<Self>) -> [AnyElement; 2] {
        let t = tokens();
        let bounds = Rc::clone(&self.bounds);
        let entity = cx.entity().downgrade();
        let handle = div()
            .id("conversation-resize")
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(-t.space.s2))
            .w(px(t.space.s4))
            .cursor(gpui::CursorStyle::ResizeLeftRight)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|conversation, _: &gpui::MouseDownEvent, _, cx| {
                    conversation.resizing = conversation.bounds.get().map(|bounds| bounds.right());
                    cx.stop_propagation();
                }),
            );
        let tracker = gpui::canvas(
            move |area, _, _| bounds.set(Some(area)),
            move |_, (), window, _| {
                let moved = entity.clone();
                window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, window, cx| {
                    if phase != gpui::DispatchPhase::Capture {
                        return;
                    }
                    let _ = moved.update(cx, |conversation, cx| {
                        let Some(right) = conversation.resizing else {
                            return;
                        };
                        if !event.dragging() {
                            conversation.finish_resize();
                            return;
                        }
                        let widest = window.viewport_size().width * 0.75;
                        let width = (right - event.position.x).min(widest);
                        settings::set_conversation_width(f32::from(width).round().max(0.0) as u32);
                        cx.stop_propagation();
                        window.refresh();
                    });
                });
                let released = entity.clone();
                window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _, cx| {
                    if phase == gpui::DispatchPhase::Capture
                        && event.button == gpui::MouseButton::Left
                    {
                        let _ = released.update(cx, |conversation, _| {
                            if conversation.resizing.is_some() {
                                conversation.finish_resize();
                            }
                        });
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        [handle.into_any_element(), tracker.into_any_element()]
    }

    /// Keep the dragged width for later sessions.
    fn finish_resize(&mut self) {
        self.resizing = None;
        settings::save_in_background(settings::Settings::current(), |result| {
            if let Err(error) = result {
                tracing::warn!(%error, "Conversation width not saved");
            }
        });
    }

    /// The responsible agent's live status while it is registered and either
    /// working or waiting for the person.
    fn status(&self) -> Option<Rc<crate::desktop::agent_status::Status>> {
        let registered = if self.needs_recipient() {
            self.recipient.is_some()
        } else if let Some(page) = self
            .stored
            .as_ref()
            .and_then(|stored| stored.page.as_ref())
            .filter(|page| !page.responsible.name.is_empty())
        {
            page.responsible.status == "active"
        } else {
            self.record.as_ref().is_none_or(|(item, _)| item.registered)
        };
        Some(self.agents.get(&self.agent()))
            .filter(|status| registered && (status.state.working() || status.state.needs_you()))
    }

    /// Whether nobody has been chosen to ask yet.
    fn unchosen(&self) -> bool {
        self.needs_recipient() && self.recipient.is_none()
    }

    /// The closed conversation: a pill that opens it.
    fn pill(&self, cx: &mut Context<Self>) -> AnyElement {
        let agent = self.agent();
        let unread = self
            .stored
            .as_ref()
            .and_then(|stored| stored.page.as_ref())
            .map_or(0, |page| page.unread);
        let state = self
            .status()
            .map_or(ui::AgentState::Unknown, |status| status.state);
        let said = if unread > 0 {
            format!(", {unread} new")
        } else if state.needs_you() {
            ", needs you".to_owned()
        } else if state.working() {
            ", working".to_owned()
        } else {
            String::new()
        };
        let button = div()
            .id("conversation-open")
            .role(gpui::accesskit::Role::Button)
            .aria_label(if self.unchosen() {
                "Open the conversation".to_owned()
            } else {
                format!("Open the conversation with {agent}{said}")
            })
            .on_click(cx.listener(|conversation, _, window, cx| conversation.toggle(window, cx)));
        if self.unchosen() {
            ui::conversation_pill(button, "", "Ask", unread, state)
        } else {
            ui::conversation_pill(button, &agent, agent.clone(), unread, state)
        }
        .into_any_element()
    }

    /// The closed conversation's pill, which its reader places at the end of
    /// its toolbar or header: floating over the reader would cover the
    /// reader's own controls, or a document's system view.
    pub fn collapsed(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        (!self.open).then(|| self.pill(cx))
    }

    /// With nobody responsible, the agents the person can ask, one chosen.
    fn chooser(&self, cx: &mut Context<Self>) -> Option<gpui::Stateful<gpui::Div>> {
        if !self.needs_recipient() {
            return None;
        }
        let t = tokens();
        // Bounded so a large team never pushes the field out of the card.
        let mut row = div()
            .id("conversation-chooser")
            .role(gpui::accesskit::Role::RadioGroup)
            .aria_label("Who to ask")
            .max_h(px(t.size.chooser_height))
            .overflow_y_scroll()
            .flex()
            .flex_wrap()
            .gap(px(t.space.s6));
        for name in self.askable() {
            let chosen = self.recipient.as_deref() == Some(name.as_str());
            let label = self
                .interaction_roles
                .get(&name)
                .map_or(name.clone(), |(_, role)| format!("{name} · {role}"));
            row = row.child(
                ui::composer_choice(
                    SharedString::from(format!("conversation-ask-{name}")),
                    SharedString::from(label.clone()),
                    chosen,
                )
                .role(gpui::accesskit::Role::RadioButton)
                .aria_selected(chosen)
                .aria_label(label)
                .focusable()
                .focus_visible(|el| {
                    el.border(px(t.size.focus_ring))
                        .border_color(colors().focus)
                })
                .on_click(cx.listener(move |conversation, _, _, cx| {
                    conversation.recipient = Some(name.clone());
                    cx.notify();
                })),
            );
        }
        Some(row)
    }

    /// The agent the header names: the conversation's responsible agent once
    /// Backbone answers, else the record's author.
    fn agent(&self) -> String {
        if self.needs_recipient() {
            return self
                .recipient
                .clone()
                .unwrap_or_else(|| "Choose who to ask".to_owned());
        }
        self.stored
            .as_ref()
            .and_then(|stored| stored.page.as_ref())
            .map(|page| page.responsible.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.agent.clone())
    }

    /// Under a message: when it was written and a button that copies it,
    /// shown while the pointer is over the message unless `shown`.
    fn actions(
        &self,
        group: &SharedString,
        time: String,
        text: &str,
        own: bool,
        shown: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let done = self.copied.as_ref() == Some(group);
        // Out of sight until the pointer is over the message, or until Copy
        // has keyboard focus, which shows the button with its ring.
        let hidden = !(shown || done);
        let (pressed, activated) = (
            (text.to_owned(), group.clone()),
            (text.to_owned(), group.clone()),
        );
        let copy = ui::message_action(
            SharedString::from(format!("{group}-copy")),
            if done { "check" } else { "copy" },
        )
        .role(gpui::accesskit::Role::Button)
        .aria_label(if done { "Copied" } else { "Copy" })
        .focusable()
        .when(hidden, |el| {
            el.opacity(0.0)
                .group_hover(group.clone(), |style| style.opacity(1.0))
        })
        .focus_visible(|el| {
            el.opacity(1.0)
                .border(px(tokens().size.focus_ring))
                .border_color(colors().focus)
        })
        // On the press: the thread takes focus on a press and draws again,
        // which must not lose the click.
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(move |conversation, _, _, cx| {
                cx.stop_propagation();
                conversation.copy(&pressed.0, pressed.1.clone(), cx);
            }),
        )
        // From the keyboard or an assistive technology.
        .on_click(cx.listener(move |conversation, _, _, cx| {
            conversation.copy(&activated.0, activated.1.clone(), cx);
        }));
        let time = div().child(time).when(hidden, |el| {
            el.opacity(0.0)
                .group_hover(group.clone(), |style| style.opacity(1.0))
        });
        let meta = ui::message_meta();
        if own {
            meta.child(time).child(copy)
        } else {
            meta.child(copy).child(time)
        }
    }

    /// Copy a message's text and show a check on its button for a moment.
    fn copy(&mut self, text: &str, key: SharedString, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned()));
        self.copied = Some(key.clone());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |conversation, cx| {
                if conversation.copied.as_ref() == Some(&key) {
                    conversation.copied = None;
                    conversation.redraw(cx);
                }
            });
        })
        .detach();
    }

    /// The person's message in its bubble. A long one shows its start, with
    /// a link that shows the rest and one that folds it again. Only the text
    /// shown is drawn, so selection never reaches what is folded away.
    fn own_body(&self, group: &SharedString, text: &str, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let Some(start) = folded(text) else {
            return self.body(text, true, cx);
        };
        let open = self.expanded.contains(group);
        let key = group.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .min_w_0()
            .child(self.body(if open { text } else { &start }, true, cx))
            .child(
                ui::link(
                    div()
                        .id(SharedString::from(format!("{group}-expand")))
                        .role(gpui::accesskit::Role::Button)
                        .focusable()
                        .focus_visible(|el| el.underline().text_color(colors().text))
                        .child(if open { "Show less" } else { "Show more" })
                        .on_click(cx.listener(move |conversation, _, _, cx| {
                            if !conversation.expanded.remove(&key) {
                                conversation.expanded.insert(key.clone());
                            }
                            cx.notify();
                        })),
                )
                .text_color(c.muted),
            )
    }

    /// Whether the thread has anything to show.
    fn has_thread(&self) -> bool {
        self.stored
            .as_ref()
            .filter(|stored| stored.live())
            .is_some_and(|stored| {
                stored.earlier_cursor.is_some()
                    || !stored.earlier.is_empty()
                    || stored
                        .page
                        .as_ref()
                        .is_some_and(|page| !page.entries.is_empty())
            })
            || self
                .messages
                .iter()
                .any(|message| !matches!(message.delivery, Delivery::Moved | Delivery::Stored))
    }

    /// Backbone's entries in order, with the "new" divider and day dividers.
    fn entries(
        &self,
        now: Option<Local>,
        day: &mut Option<Local>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (t, c) = (tokens(), colors());
        let Some(stored) = self.stored.as_ref().filter(|stored| stored.live()) else {
            return Vec::new();
        };
        let entries: Vec<&stored::Entry> = stored
            .earlier
            .iter()
            .chain(stored.page.iter().flat_map(|page| &page.entries))
            .collect();
        let unseen = |entry: &stored::Entry| {
            stored.divider.is_some_and(|divider| entry.id > divider)
                && !matches!(entry.author, Author::Owner)
        };
        let new = entries.iter().filter(|entry| unseen(entry)).count();
        let mut first_new = entries.iter().position(|entry| unseen(entry));
        let reply = |entry: &stored::Entry| {
            !matches!(entry.author, Author::Owner) && matches!(entry.body, Body::Message { .. })
        };
        // The latest reply keeps its time and actions in view.
        let latest = entries.iter().rposition(|entry| reply(entry));
        let agent = self.agent();
        let mut out = Vec::new();
        if stored.earlier_cursor.is_some() {
            out.push(
                div()
                    .flex()
                    .flex_shrink_0()
                    .justify_center()
                    .py(px(t.space.s4))
                    .child(
                        ui::text(
                            div()
                                .id("conversation-earlier")
                                .flex()
                                .items_center()
                                .h(px(t.size.conversation_chip))
                                .px(px(t.space.s12))
                                .rounded_full()
                                .border(px(t.size.hairline))
                                .border_color(c.line_strong)
                                .text_color(c.text_2)
                                .cursor_pointer()
                                .hover(|el| el.bg(colors().selected)),
                            &t.text.meta,
                        )
                        .child("Earlier messages")
                        .on_click(
                            cx.listener(|conversation, _, _, cx| conversation.load_earlier(cx)),
                        ),
                    )
                    .into_any_element(),
            );
        }
        let mut seen_agent_reply = false;
        let mut seen_stored_ids: HashMap<u64, usize> = HashMap::new();
        for (at, entry) in entries.iter().enumerate() {
            let local = epoch(&entry.created_at).and_then(Local::at);
            if let (Some(local), Some(now)) = (local, now)
                && day.is_none_or(|day| !day.same_day(&local))
            {
                out.push(ui::thread_divider(local.day_name(&now), false).into_any_element());
                *day = Some(local);
            }
            if first_new == Some(at) {
                first_new = None;
                out.push(ui::thread_divider(format!("{new} new"), true).into_any_element());
            }
            let time = local.map(|local| local.time()).unwrap_or_default();
            let label = entry
                .anchor
                .as_ref()
                .and_then(|anchor| anchor.label.clone());
            out.push(match &entry.body {
                Body::Message {
                    text,
                    delivery,
                    attachments,
                    ..
                } => {
                    let id = entry.id;
                    let occurrence = {
                        let count = seen_stored_ids.entry(id).or_insert(0);
                        let current = *count;
                        *count += 1;
                        current
                    };
                    let group = SharedString::from(format!("conversation-entry-{id}"));
                    if matches!(entry.author, Author::Owner) {
                        let failed = *delivery == Some(stored::Delivery::Failed);
                        let redelivery = stored.redelivery.get(&id);
                        let meta = if failed
                            && matches!(
                                redelivery,
                                Some(Redelivery::Asking | Redelivery::Queued(_))
                            ) {
                            ui::message_meta()
                                .child(ui::sending_spinner(stored_spinner_id(id, occurrence)))
                                .child("Sending…")
                        } else if failed {
                            ui::message_meta()
                                .text_color(c.attention_text)
                                .child(match redelivery {
                                    Some(Redelivery::Unconfirmed {
                                        refusal: Some(why), ..
                                    }) => format!("Retry not confirmed: {why}"),
                                    Some(Redelivery::Unconfirmed { .. }) => {
                                        "Agent Backbone did not confirm the retry.".to_owned()
                                    }
                                    Some(Redelivery::Note(why)) => format!("Not sent: {why}"),
                                    _ => "Not sent".to_owned(),
                                })
                                .child(
                                    ui::link(
                                        div()
                                            .id(SharedString::from(format!(
                                                "conversation-redeliver-{id}"
                                            )))
                                            .underline()
                                            .child("Retry")
                                            .on_click(cx.listener(
                                                move |conversation, _, _, cx| {
                                                    conversation.redeliver(id, cx)
                                                },
                                            )),
                                    )
                                    .text_color(c.attention_text),
                                )
                        } else {
                            self.actions(&group, time, text, true, false, cx)
                        };
                        let pictures = self.thumbnails(
                            &group,
                            attachments.iter().map(|attachment| {
                                (
                                    self.shown_images.get(&attachment.attachment_id),
                                    images::Original::Stored(attachment.attachment_id.clone()),
                                )
                            }),
                            false,
                            cx,
                        );
                        let body = self.own_body(&group, text, cx);
                        let body = div()
                            .flex()
                            .flex_col()
                            .gap(px(t.space.s6))
                            .min_w_0()
                            .children(pictures)
                            .child(body);
                        ui::message_sent(
                            group,
                            label.map(ui::message_reference),
                            body,
                            failed,
                            meta,
                        )
                        .into_any_element()
                    } else {
                        let who = match &entry.author {
                            Author::Agent { name, .. } => name.as_str(),
                            _ => "Agent Backbone",
                        };
                        let meta = self
                            .actions(&group, time, text, false, latest == Some(at), cx)
                            .children(label.map(ui::anchor));
                        ui::message_reply(
                            group,
                            (who != agent).then_some(who),
                            self.body(text, false, cx),
                            meta,
                        )
                        .into_any_element()
                    }
                }
                Body::Revision { revision } => {
                    let changed: Vec<&str> = revision
                        .changed
                        .iter()
                        .map(|cell| cell.label.as_str())
                        .collect();
                    let mut subject = revision.label.clone();
                    if !changed.is_empty() {
                        subject.push_str(&format!(" · {}", changed.join(", ")));
                    }
                    ui::thread_pill(ui::thread_event(
                        ui::icon("history", t.size.icon - 2.0, c.muted),
                        "Published",
                        subject,
                        time,
                    ))
                    .into_any_element()
                }
                Body::Step { step } => {
                    let blocked = step.status == "blocked";
                    let (mark, happened) = match step.status.as_str() {
                        "in_progress" => ("corner-down-right", "Started"),
                        "done" => ("check", "Finished"),
                        "blocked" => ("info", "Blocked on"),
                        _ => ("clock", "Queued"),
                    };
                    ui::thread_event(
                        ui::icon(
                            mark,
                            t.size.icon - 2.0,
                            if blocked { c.attention_text } else { c.muted },
                        ),
                        happened,
                        step.title.clone(),
                        format!("· {time}"),
                    )
                    .py(px(t.space.s4))
                    .when(blocked, |el| el.text_color(c.attention_text))
                    .into_any_element()
                }
            });
            if stored.kind == Kind::Interaction
                && !seen_agent_reply
                && matches!(&entry.author, Author::Agent { .. })
                && matches!(&entry.body, Body::Message { .. })
            {
                seen_agent_reply = true;
                out.push(ui::interaction_after_note().into_any_element());
            }
        }
        out
    }

    /// A message's text as Markdown, selectable like a reader's: the person's
    /// in a bubble, an agent's as plain text with more air between lines.
    fn body(&self, text: &str, own: bool, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let look = markdown::Look {
            style: &t.text.doc_body,
            color: c.text,
            line_height: if own { 1.5 } else { 1.62 },
            gap: t.space.s8,
            compact: true,
        };
        markdown::render_in(&markdown::authored(text), &look, self, cx).min_w_0()
    }

    fn thread(&self, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let kind = self.about.trim_start_matches("about this ");
        let now = Local::now();
        let mut day: Option<Local> = None;
        if !self.has_thread() {
            let agent = self.agent();
            let note = if let Some(error) = self.read_error.filter(|error| {
                !self.stored_live() || matches!(error, stored::Error::Connection(_))
            }) {
                error.message().to_owned()
            } else if self.unchosen() {
                "Choose an agent below to enable Send. Your draft stays here while you choose."
                    .to_owned()
            } else if self.stored_live() {
                if self
                    .stored
                    .as_ref()
                    .is_some_and(|stored| stored.kind == Kind::Interaction)
                {
                    format!(
                        "Your questions and {agent}’s replies stay beside the original message. The original does not change."
                    )
                } else {
                    format!(
                        "Your messages, {agent}'s replies and the changes it publishes stay together beside this {kind}."
                    )
                }
            } else {
                format!("Messages you send here go to {agent} with a reference to this {kind}.")
            };
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(t.space.s6))
                .px(px(t.space.s28))
                .child(
                    ui::text(div().text_color(c.text), &t.text.empty_title).child(
                        if self.unchosen() {
                            "Choose who to ask"
                        } else {
                            "No messages yet"
                        },
                    ),
                )
                .child(
                    ui::text(
                        div()
                            .max_w(px(t.size.empty_width))
                            .text_center()
                            .line_height(gpui::relative(1.55))
                            .text_color(c.muted),
                        &t.text.body,
                    )
                    .child(note),
                )
                .into_any_element();
        }
        let entries = self.entries(now, &mut day, cx);
        // The handle still describes the previous frame here. Preserve an
        // older reading position, or follow the bottom through the new layout.
        if self.scroll.bounds().size.height <= px(0.)
            || at_latest(
                self.scroll.bounds().size.height,
                self.scroll.offset().y,
                self.scroll.max_offset().y,
            )
        {
            self.scroll.scroll_to_bottom();
        }
        let mut thread = div()
            .id("conversation-thread")
            .track_focus(&self.thread_focus)
            // A press in the thread takes focus from the composer, so the
            // copy and select-all keys act on the thread's text.
            .capture_any_mouse_down(cx.listener(|conversation, _, window, cx| {
                window.focus(&conversation.thread_focus, cx);
            }))
            .on_key_down(
                cx.listener(|conversation, event: &gpui::KeyDownEvent, _, cx| {
                    if conversation
                        .selection
                        .borrow_mut()
                        .key(&event.keystroke, cx)
                    {
                        cx.stop_propagation();
                    }
                }),
            )
            .on_action(
                cx.listener(|conversation, _: &crate::desktop::Copy, _, cx| {
                    conversation.selection.borrow().copy(cx);
                }),
            )
            .on_action(
                cx.listener(|conversation, _: &crate::desktop::SelectAll, _, cx| {
                    conversation.selection.borrow_mut().select_all();
                    cx.notify();
                }),
            )
            .track_scroll(&self.scroll)
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .px(px(t.space.s18))
            .pt(px(t.space.s16))
            .pb(px(t.space.s8))
            // A short thread rests on the message box, as a chat does.
            .child(div().flex_1())
            .children(entries);
        // A retry waits, like Send, while an earlier message's images go up.
        let retryable = !self.sending_images(cx);
        for (index, message) in self.messages.iter().enumerate() {
            if matches!(message.delivery, Delivery::Moved | Delivery::Stored) {
                continue;
            }
            let local = Local::at(message.at);
            if let (Some(local), Some(now)) = (local, now)
                && day.is_none_or(|day| !day.same_day(&local))
            {
                thread = thread.child(ui::thread_divider(local.day_name(&now), false));
                day = Some(local);
            }
            let time = local.map(|local| local.time()).unwrap_or_default();
            let group = SharedString::from(format!("conversation-local-{index}"));
            let action = |id: &str, label: &'static str| {
                ui::link(
                    div()
                        .id(SharedString::from(format!("conversation-{id}-{index}")))
                        .underline()
                        .child(label),
                )
            };
            let meta = match &message.delivery {
                Delivery::Moved | Delivery::Stored => continue,
                Delivery::Sending => ui::message_meta()
                    .child(ui::sending_spinner(SharedString::from(format!(
                        "sending-local-{}",
                        message.request_id
                    ))))
                    .child("Sending…"),
                Delivery::Sent => self.actions(&group, time, &message.text, true, false, cx),
                Delivery::NotSent(reason) => ui::message_meta()
                    .text_color(c.attention_text)
                    .child(SharedString::from(format!("Not sent: {reason}")))
                    .when(message.via != Some(Via::Owner) && retryable, |meta| {
                        meta.child(
                            action("retry", "Retry")
                                .text_color(c.attention_text)
                                .on_click(cx.listener(move |conversation, _, _, cx| {
                                    conversation.retry(index, cx)
                                })),
                        )
                    })
                    .child(
                        action("edit", "Edit")
                            .text_color(c.attention_text)
                            .on_click(cx.listener(move |conversation, _, window, cx| {
                                conversation.edit(index, window, cx)
                            })),
                    ),
                Delivery::Unconfirmed(reason) if message.via != Some(Via::Feedback) => {
                    ui::message_meta()
                        .child(SharedString::from(format!("Not confirmed: {reason}")))
                        .when(retryable, |meta| {
                            meta.child(action("retry", "Retry the same request").on_click(
                                cx.listener(move |conversation, _, _, cx| {
                                    conversation.retry(index, cx)
                                }),
                            ))
                        })
                }
                Delivery::Unconfirmed(reason) => {
                    ui::message_meta().child(SharedString::from(format!(
                        "Not confirmed: {reason} Ask {} before sending it again.",
                        self.agent
                    )))
                }
            };
            let shown: Vec<(images::Shown, images::Original)> = message
                .images
                .iter()
                .map(|picked| {
                    (
                        images::Shown::Ready(picked.thumbnail.clone()),
                        images::Original::Bytes(picked.bytes.clone()),
                    )
                })
                .collect();
            let pictures = self.thumbnails(
                &group,
                shown
                    .iter()
                    .map(|(shown, original)| (Some(shown), original.clone())),
                false,
                cx,
            );
            let body = self.own_body(&group, &message.text, cx);
            let body = div()
                .flex()
                .flex_col()
                .gap(px(t.space.s6))
                .min_w_0()
                .children(pictures)
                .child(body);
            thread = thread.child(ui::message_sent(
                group,
                message.anchor.clone().map(ui::message_reference),
                body,
                matches!(message.delivery, Delivery::NotSent(_)),
                meta,
            ));
        }
        let scroll = self.scroll.clone();
        let entity = cx.entity().downgrade();
        let last = self.stored.as_ref().and_then(|stored| {
            let painted_last = stored.last()?;
            let due = should_defer_mark_read(
                self.open,
                self.shown(),
                self.painted,
                painted_last,
                Some(painted_last),
                stored.page.as_ref().and_then(|page| page.read_through),
                stored.marking,
                stored.mark_at,
                std::time::Instant::now(),
            );
            due.then_some(painted_last)
        });
        div()
            .relative()
            .w_full()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(thread)
            .child(selection::events(cx))
            .child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, (), _, cx| {
                        // Paint runs after layout has applied scrolling. The
                        // captured ID belongs to this frame, not a future poll.
                        if let Some(last) = last
                            && at_latest(
                                scroll.bounds().size.height,
                                scroll.offset().y,
                                scroll.max_offset().y,
                            )
                        {
                            let entity = entity.clone();
                            cx.defer(move |cx| {
                                let _ = entity.update(cx, |conversation, cx| {
                                    conversation.mark_read(last, cx);
                                });
                            });
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .into_any_element()
    }
}

/// The start of a long message of the person's own: its first
/// [`OWN_LINES`] lines, at most [`OWN_LINE_CHARS`] characters a line, then
/// an ellipsis.
/// `None` when the whole message fits.
fn folded(text: &str) -> Option<String> {
    let text = text.trim_end();
    let lines = text
        .match_indices('\n')
        .nth(OWN_LINES - 1)
        .map_or(text.len(), |(at, _)| at);
    let chars = text
        .char_indices()
        .nth(OWN_LINES * OWN_LINE_CHARS)
        .map_or(text.len(), |(at, _)| at);
    let end = lines.min(chars);
    (end < text.len()).then(|| format!("{}…", text[..end].trim_end()))
}

fn read_marker_due(last_attempt: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    last_attempt.is_none_or(|at| now.saturating_duration_since(at) >= Duration::from_secs(5))
}

#[allow(clippy::too_many_arguments)]
fn should_defer_mark_read(
    open: bool,
    shown: bool,
    painted: Option<u64>,
    painted_last: u64,
    fetched_last: Option<u64>,
    read_through: Option<u64>,
    marking: Option<u64>,
    mark_at: Option<std::time::Instant>,
    now: std::time::Instant,
) -> bool {
    if !(open && shown) {
        return false;
    }
    if painted.is_none_or(|recorded| painted_last > recorded) {
        return true;
    }
    if !read_marker_due(mark_at, now) {
        return false;
    }
    let Some(fetched_last) = fetched_last else {
        return false;
    };
    let last = fetched_last.min(painted_last);
    !(read_through.is_some_and(|read| read >= last) || marking >= Some(last))
}

fn at_latest(height: gpui::Pixels, offset: gpui::Pixels, maximum: gpui::Pixels) -> bool {
    height > px(0.) && offset + maximum <= px(1.)
}

/// Seconds since the epoch for an RFC 3339 time.
fn epoch(text: &str) -> Option<f64> {
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.timestamp_millis() as f64 / 1000.0)
}

impl Render for Conversation {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Drawn after the view holding it, so it keeps its own day labels.
        super::Clock::begin();
        let drawn = self.panel(None, window, cx).into_any_element();
        self.clock.end(self.visible.clone(), cx);
        drawn
    }
}

impl Conversation {
    /// Draw the shared thread and composer with the reader's selected context.
    pub fn panel(
        &mut self,
        context: Option<AnyElement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if std::mem::take(&mut self.toggle_requested) {
            self.toggle(window, cx);
        }
        for image in self.retired.drain(..) {
            let _ = window.drop_image(image);
        }
        let t = tokens();
        if !self.open {
            return match context {
                // The context keeps its card; the pill sits beside it.
                Some(context) => ui::conversation_panel()
                    .child(
                        ui::conversation_card()
                            .flex_row()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .flex()
                                    .flex_col()
                                    .child(context),
                            )
                            .child(div().flex_shrink_0().p(px(t.space.s8)).child(self.pill(cx))),
                    )
                    .into_any_element(),
                // Its reader places the pill: see `collapsed`.
                None => div().into_any_element(),
            };
        }
        let can_send = self.can_send(cx);
        self.presented_draft = (self.draft(cx).is_empty(), can_send);
        self.forget_images(window);
        let attachable = self.attachable();
        self.field
            .update(cx, |field, _| field.take_images(attachable));
        self.read_images(cx);
        let agent = self.agent();
        let status = self.status().map(|status| {
            div().child(ui::agent_symbol(status.state)).child(
                ui::agent_status_text(&status)
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis(),
            )
        });
        let chooser = self.chooser(cx);
        let reference = self.anchor.clone().map(ui::composer_reference);
        let draft_images: Vec<(images::Shown, images::Original)> = self
            .draft_images
            .iter()
            .map(|picked| {
                (
                    images::Shown::Ready(picked.thumbnail.clone()),
                    images::Original::Bytes(picked.bytes.clone()),
                )
            })
            .collect();
        let pictures = self.thumbnails(
            "conversation-draft",
            draft_images
                .iter()
                .map(|(shown, original)| (Some(shown), original.clone())),
            true,
            cx,
        );
        let above = (chooser.is_some() || reference.is_some() || pictures.is_some()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.s6))
                .children(chooser)
                .children(reference.map(|reference| div().flex().child(reference)))
                .children(pictures)
        });
        let placeholder = if self.unchosen() {
            "Choose who to ask…".to_owned()
        } else if self.has_thread() {
            format!("Reply to {agent}…")
        } else {
            format!("Message {agent}…")
        };
        let alert =
            self.read_error
                .filter(|error| matches!(error, stored::Error::Connection(_)) && self.has_thread())
                .map(|error| {
                    ui::thread_alert(
                        error.message(),
                        div().id("conversation-reread").child("Try again").on_click(
                            cx.listener(|conversation, _, _, cx| conversation.refresh(cx)),
                        ),
                    )
                });
        let focused = self.field.read(cx).focus.is_focused(window);
        let card = ui::conversation_card()
            .child(ui::conversation_header(
                if self.unchosen() { "" } else { &agent },
                agent.clone(),
                status,
                ui::icon_button("conversation-close", "minus")
                    .role(gpui::accesskit::Role::Button)
                    .aria_label("Minimize conversation")
                    .on_click(
                        cx.listener(|conversation, _, window, cx| conversation.close(window, cx)),
                    ),
            ))
            .children(context)
            .child(loop {
                // As in a reader: a block that changed after earlier ones
                // were drawn clears the selection, so draw them again.
                self.selection.borrow_mut().begin();
                let thread = self.thread(cx);
                if !self.selection.borrow_mut().finish() {
                    break thread;
                }
            })
            .children(alert)
            .child(ui::composer(
                above,
                div()
                    .relative()
                    .text_size(t.text.doc_body.size())
                    .child(self.field.clone())
                    // The board's placeholder, until something is typed.
                    .when(self.draft(cx).is_empty(), |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .text_color(colors().muted)
                                .child(placeholder),
                        )
                    }),
                if self.blocked {
                    Some("Waiting to send".into())
                } else if let Some(busy) = self.images_busy(cx) {
                    Some(busy.into())
                } else {
                    self.image_note.clone().map(SharedString::from)
                },
                div()
                    .id("conversation-actions")
                    .flex()
                    .items_center()
                    .gap(px(t.space.s4))
                    .when(attachable, |actions| {
                        actions.child(
                            ui::icon_button("conversation-attach", "image-plus")
                                .role(gpui::accesskit::Role::Button)
                                .aria_label("Attach images")
                                .on_click(cx.listener(|conversation, _, _, cx| {
                                    conversation.choose_images(cx)
                                })),
                        )
                    })
                    .child(
                        ui::send_button("conversation-send", can_send)
                            .role(gpui::accesskit::Role::Button)
                            .aria_label("Send")
                            .on_click(cx.listener(|conversation, _, _, cx| conversation.send(cx))),
                    ),
                focused,
                self.blocked,
            ));
        let viewer = self.viewer(window, cx);
        ui::conversation_panel()
            .child(card)
            .children(viewer)
            // Last, so the edge is above the thread where they overlap.
            .children(self.resize_handle(cx))
            .into_any_element()
    }
}

/// What becomes of a message written before Backbone first answered.
#[derive(Debug, PartialEq, Eq)]
enum Waiting {
    /// Into the record's stored conversation.
    Post,
    /// One-way, for a record Backbone keeps no conversation for.
    Route,
    /// Not sent, for this reason; Retry asks again.
    NotSent(String),
}

/// A message waits for the first read: `supported` is what it said about the
/// record's conversation, `failure` why it did not answer. A read that failed
/// sends nothing, and never reroutes the message.
fn waiting_send(supported: Option<bool>, failure: Option<stored::Error>) -> Waiting {
    if let Some(error @ stored::Error::Connection(_)) = failure {
        return Waiting::NotSent(format!("{} Nothing was sent.", error.message()));
    }
    match (supported, failure) {
        (Some(true), _) => Waiting::Post,
        (Some(false), _) => Waiting::Route,
        (None, Some(error)) => Waiting::NotSent(format!("{} Nothing was sent.", error.message())),
        (None, None) => Waiting::NotSent("Agent Backbone did not answer. Nothing was sent.".into()),
    }
}

/// Start with the agent whose interactions the owner opened, regardless of
/// message direction. Only eligible recorded participants may receive a question.
fn interaction_recipient(
    candidates: &[String],
    roles: &HashMap<String, (String, String)>,
    focus: &str,
) -> Option<String> {
    candidates
        .iter()
        .find(|name| roles.get(*name).is_some_and(|(id, _)| id == focus))
        .or_else(|| (candidates.len() == 1).then(|| &candidates[0]))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_long_messages_of_your_own_are_folded() {
        assert_eq!(folded("short\n\nstill short\n"), None);
        let lines = "line\n".repeat(OWN_LINES + 2);
        assert_eq!(
            folded(&lines),
            Some(format!("{}…", "line\n".repeat(OWN_LINES).trim_end()))
        );
        let long = "é".repeat(OWN_LINES * OWN_LINE_CHARS + 1);
        assert_eq!(
            folded(&long),
            Some(format!("{}…", "é".repeat(OWN_LINES * OWN_LINE_CHARS)))
        );
    }

    #[test]
    fn interaction_recipient_follows_focused_identity_in_either_direction() {
        let candidates = vec!["sender renamed".into(), "receiver renamed".into()];
        let roles = HashMap::from([
            (
                "sender renamed".into(),
                ("sender-id".into(), "sent it".into()),
            ),
            (
                "receiver renamed".into(),
                ("receiver-id".into(), "received it".into()),
            ),
        ]);
        assert_eq!(
            interaction_recipient(&candidates, &roles, "sender-id"),
            Some("sender renamed".into())
        );
        assert_eq!(
            interaction_recipient(&candidates, &roles, "receiver-id"),
            Some("receiver renamed".into())
        );
        assert_eq!(
            interaction_recipient(&candidates, &roles, "unavailable-id"),
            None
        );
        assert_eq!(
            interaction_recipient(&candidates[..1], &roles, "unavailable-id"),
            Some("sender renamed".into())
        );
        assert_eq!(interaction_recipient(&[], &roles, "receiver-id"), None);
    }

    #[test]
    fn failed_read_receipts_wait_for_the_poll_interval_despite_repaints() {
        let attempt = std::time::Instant::now();
        assert!(read_marker_due(None, attempt));
        for frame in 0..300 {
            assert!(!read_marker_due(
                Some(attempt),
                attempt + Duration::from_millis(frame * 16),
            ));
        }
        assert!(read_marker_due(
            Some(attempt),
            attempt + Duration::from_secs(5)
        ));
    }

    #[test]
    fn arrivals_are_unread_until_the_scrolled_view_reaches_them() {
        // A 300px panel is following a 900px thread. Another 100px reply
        // arrives: the old offset must not qualify for a read receipt.
        assert!(at_latest(px(300.), px(-600.), px(600.)));
        assert!(!at_latest(px(300.), px(-600.), px(700.)));
        assert!(at_latest(px(300.), px(-700.), px(700.)));
        // A reader back in history, and a panel not yet laid out, cannot
        // acknowledge the newest entry. Short threads need no scrolling.
        assert!(!at_latest(px(300.), px(-200.), px(700.)));
        assert!(!at_latest(px(0.), px(0.), px(0.)));
        assert!(at_latest(px(300.), px(0.), px(0.)));
    }

    #[test]
    fn a_failed_first_read_leaves_a_waiting_message_unsent() {
        // A 404 that isn't the service's not_found is an error: nothing is
        // sent, and the message is not rerouted one-way.
        let error = stored::Error::Unavailable;
        assert_eq!(
            waiting_send(None, Some(error)),
            Waiting::NotSent(format!("{} Nothing was sent.", error.message()))
        );
        // Only a record Backbone keeps no conversation for goes one-way.
        assert_eq!(waiting_send(Some(false), None), Waiting::Route);
        assert_eq!(waiting_send(Some(true), None), Waiting::Post);
    }

    #[test]
    fn stored_times_read_as_seconds_since_the_epoch() {
        assert_eq!(epoch("1970-01-01T00:01:00.5Z"), Some(60.5));
        assert_eq!(epoch("2026-10-27T14:41:03+02:00"), Some(1_793_104_863.0));
        assert_eq!(epoch("yesterday"), None);
    }

    fn with_image(delivery: Delivery) -> Message {
        let mut png = Vec::new();
        image::DynamicImage::new_rgba8(2, 2)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let picked = images::load(images::Source::Bytes(png)).unwrap();
        Message {
            request_id: "first".into(),
            via: Some(Via::Stored),
            recipient: None,
            text: "See this".into(),
            anchor: None,
            stored_anchor: None,
            images: vec![images::Picked {
                uploaded: Some("kept".into()),
                ..picked
            }],
            at: 0.0,
            delivery,
        }
    }

    #[test]
    fn send_waits_for_images_being_read_or_going_up() {
        assert_eq!(images_busy(1, false), Some("Adding images…"));
        assert_eq!(images_busy(0, true), Some("Sending images…"));
        assert_eq!(images_busy(0, false), None);
    }

    #[test]
    fn every_view_of_a_conversation_waits_for_its_images() {
        use crate::roster::content::tests::provider;

        let (_dir, connection, _server) = provider("a", Vec::new());
        let origin = connection.identity().clone();
        let client = |id: &str| {
            stored::Client::new(connection.clone(), &origin, Kind::Document, id.into()).unwrap()
        };
        // Two views of one revision's conversation name the same thread.
        let (one, other, elsewhere) = (
            client("d").thread(),
            client("d").thread(),
            client("e").thread(),
        );
        let mut sends = ImageSends::default();
        sends.begin(one.clone());
        sends.begin(one.clone());
        assert!(sends.busy(&other) && !sends.busy(&elsewhere));
        sends.end(&one);
        assert!(sends.busy(&other));
        sends.end(&one);
        assert!(!sends.busy(&other));
    }

    #[test]
    fn an_image_backbone_lost_goes_up_again_under_a_new_request() {
        let mut message = with_image(Delivery::NotSent("lost".into()));
        upload_again(&mut message);
        assert_eq!(message.images[0].uploaded, None);
        assert_ne!(message.request_id, "first");
        // Even after an unknown outcome: that refusal says nothing was stored.
        let mut message = with_image(Delivery::Unconfirmed("lost".into()));
        let delivery = refused(&mut message, "unknown_attachment", "gone".into(), true);
        assert_eq!(delivery, Delivery::NotSent("gone".into()));
        assert_eq!(message.images[0].uploaded, None);
        // Any other refusal after an unknown outcome stays unknown, same request.
        let mut message = with_image(Delivery::Unconfirmed("lost".into()));
        let delivery = refused(&mut message, "rate_limited", "later".into(), true);
        assert_eq!(delivery, Delivery::Unconfirmed("later".into()));
        assert_eq!(message.request_id, "first");
    }

    #[test]
    fn a_thread_keeps_thumbnails_of_its_newest_images_and_those_asked_for() {
        let ids: Vec<String> = (0..60).map(|n| format!("i{n}")).collect();
        let held: Vec<&str> = ids.iter().rev().map(String::as_str).collect();
        let kept = kept_images(&held, &VecDeque::new());
        assert_eq!(kept.len(), SHOWN_IMAGES);
        assert_eq!(
            (kept[0].as_str(), kept[SHOWN_IMAGES - 1].as_str()),
            ("i59", "i12")
        );
        // Older images asked for come first, latest first; gone ones drop.
        let requested = VecDeque::from(["i0".to_owned(), "gone".to_owned(), "i3".to_owned()]);
        let kept = kept_images(&held, &requested);
        assert_eq!(&kept[..3], ["i3", "i0", "i59"]);
        assert_eq!(kept.len(), SHOWN_IMAGES + 2);
    }

    fn page(ids: &[u64], older: Option<&str>) -> stored::Conversation {
        let entries: Vec<_> = ids
            .iter()
            .map(|id| {
                serde_json::json!({"id": id, "kind": "message", "created_at": "2026-10-27T14:00:00Z",
                    "author": {"type": "owner"}, "text": "hi"})
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "kind": "report", "artifact_id": "1",
            "responsible": {"agent_id": "a", "name": "builder", "status": "active"},
            "total": 0, "unread": 0, "read_through": null,
            "entries": entries, "older": older, "newer": null
        }))
        .unwrap()
    }

    #[test]
    fn a_documents_panel_opens_as_it_was_left_in_every_revision() {
        let (_directory, connection, server) = crate::roster::content::tests::provider("a", vec![]);
        server.join().unwrap();
        let revision = |id: u64| {
            super::super::documents::item(agent_interface_roster::views::DocumentMetadata {
                id,
                document_id: "a".repeat(32),
                author_id: "b".repeat(32),
                author_name: "worker".into(),
                agent_name: None,
                title: "Title".into(),
                created_at: "2026-11-19T00:00:00Z".into(),
                content_bytes: 0,
                content_sha256: format!("{id:0>64}"),
                supersedes_id: None,
                superseded_by: None,
            })
        };
        let key = |item: ReportItem| {
            let (kind, id) = item.conversation().unwrap();
            assert_eq!(kind, Kind::Document);
            document_key(connection.identity(), &id)
        };
        let (first, newer) = (key(revision(1)), key(revision(2)));
        assert_eq!(first, newer);
        assert!(!panel_left_open(&newer));
        leave_panel(&first, true);
        assert!(panel_left_open(&newer));
        leave_panel(&newer, false);
        assert!(!panel_left_open(&first));
    }

    #[test]
    fn redelivery_repeats_only_the_unconfirmed_entrys_request() {
        use crate::roster::content::tests::{Reply, provider};
        use serde_json::json;

        let (capture, requests) = std::sync::mpsc::channel();
        let reply = |entry, status, body| Reply {
            capture: Some(capture.clone()),
            ..Reply::post(
                &format!("/api/conversations/report/1/messages/{entry}/redeliver"),
                status,
                body,
            )
        };
        let rate_limited =
            json!({"result":"refused","error":"rate_limited","message":"Try again later."});
        let (_dir, connection, server) = provider(
            "a",
            vec![
                Reply {
                    drop_reply: true,
                    ..reply(1, 200, json!(null))
                },
                reply(2, 429, rate_limited.clone()),
                reply(2, 200, json!({"result": "already_pending"})),
                reply(1, 429, rate_limited),
                reply(1, 409, json!({"detail": {"code": "request_conflict"}})),
                reply(1, 200, json!({"result": "already_pending"})),
            ],
        );
        let client = stored::Client::new(
            connection.clone(),
            connection.identity(),
            Kind::Report,
            "1".into(),
        )
        .unwrap();
        let mut states = HashMap::new();
        let attempt = |states: &mut HashMap<_, _>, entry| {
            let (id, previously_unconfirmed) = Redelivery::begin(states, entry).unwrap();
            assert!(Redelivery::begin(states, entry).is_none());
            let (state, _) = Redelivery::send(&client, entry, id, previously_unconfirmed);
            states.insert(entry, state);
            requests.try_recv().unwrap()
        };

        let original = attempt(&mut states, 1);
        assert!(matches!(states[&1], Redelivery::Unconfirmed { .. }));
        assert_eq!(original.1, b"{}");
        let refused_first = attempt(&mut states, 2);
        assert_ne!(refused_first.0, original.0);
        assert_eq!(states[&2], Redelivery::Note("Try again later.".into()));
        assert_ne!(attempt(&mut states, 2).0, refused_first.0);
        assert_eq!(attempt(&mut states, 1), original);
        assert!(
            matches!(&states[&1], Redelivery::Unconfirmed { refusal: Some(why), .. } if why == "Try again later.")
        );
        assert_eq!(attempt(&mut states, 1), original);
        assert!(matches!(states[&1], Redelivery::Note(_)));
        assert_ne!(attempt(&mut states, 1).0, original.0);
        assert!(matches!(states[&1], Redelivery::Queued(_)));
        server.join().unwrap();
    }

    #[test]
    fn polling_keeps_the_thread_continuous() {
        let (_directory, connection, server) = crate::roster::content::tests::provider("a", vec![]);
        server.join().unwrap();
        let origin = connection.identity().clone();
        let mut stored = Stored {
            bound: stored::Client::new(connection, &origin, Kind::Report, "1".into()).unwrap(),
            kind: Kind::Report,
            supported: Some(true),
            page: None,
            fetched: Vec::new(),
            earlier: Vec::new(),
            earlier_cursor: None,
            divider: None,
            reading: false,
            pending_refresh: false,
            read_at: None,
            marking: None,
            mark_at: None,
            redelivery: HashMap::new(),
            turn: 0,
        };
        let ids = |entries: &[stored::Entry]| entries.iter().map(|e| e.id).collect::<Vec<_>>();
        stored.receive(page(&[2, 3, 4], Some("before-2")));
        // The newest page moved on by one: entry 2 joins the earlier ones and
        // paging still continues from before it.
        stored.receive(page(&[3, 4, 5], Some("before-3")));
        assert_eq!(ids(&stored.earlier), [2]);
        assert_eq!(stored.earlier_cursor.as_deref(), Some("before-2"));
        // Nothing shared: entries in between may be missing, so start again.
        stored.receive(page(&[9, 10], Some("before-9")));
        assert!(stored.earlier.is_empty());
        assert_eq!(stored.earlier_cursor.as_deref(), Some("before-9"));
        assert_eq!(stored.entry_mut(10).map(|e| e.id), Some(10));
        // An entry a send added survives a poll read before it, and does not
        // stand in for continuity.
        stored
            .page
            .as_mut()
            .unwrap()
            .entries
            .push(page(&[11], None).entries.remove(0));
        stored.receive(page(&[9, 10], Some("before-9")));
        assert_eq!(ids(&stored.page.as_ref().unwrap().entries), [9, 10, 11]);
        // The read marker stops at what Backbone returned, not the sent entry.
        assert_eq!(stored.last(), Some(10));
        // More than 50 older messages awaiting delivery are checked in turns.
        stored.earlier = (1..=60)
            .map(|id| {
                serde_json::from_value(serde_json::json!({"id": id, "kind": "message",
                    "created_at": "2026-10-27T14:00:00Z", "author": {"type": "owner"},
                    "text": "hi", "delivery": "pending"}))
                .unwrap()
            })
            .collect();
        let first = stored.unsettled();
        let second = stored.unsettled();
        assert_eq!((first.len(), first[0], second[0]), (50, 1, 51));
        assert!(second.contains(&60));
        stored
            .page
            .as_mut()
            .unwrap()
            .entries
            .push(page(&[30], None).entries.remove(0));
        stored.receive(page(&[29, 30], Some("before-29")));
        assert_eq!(stored.earlier_cursor.as_deref(), Some("before-29"));
    }

    #[test]
    fn apply_older_and_settle_preserve_precedence_and_missing_notes() {
        let (_directory, connection, server) = crate::roster::content::tests::provider("a", vec![]);
        server.join().unwrap();
        let origin = connection.identity().clone();
        let make_entry = |id: u64, text: &str, delivery: &str| -> stored::Entry {
            serde_json::from_value(serde_json::json!({
                "id": id,
                "kind": "message",
                "created_at": "2026-10-27T14:00:00Z",
                "author": {"type": "owner"},
                "text": text,
                "delivery": delivery,
            }))
            .unwrap()
        };

        let now = std::time::Instant::now();
        let before = now.checked_sub(Duration::from_secs(10)).unwrap();
        let after = now + Duration::from_secs(10);

        let unconfirmed = |since| Redelivery::Unconfirmed {
            request: "saved".into(),
            since,
            refusal: None,
        };
        let mut initial_page = page(&[], None);
        initial_page.entries = vec![
            make_entry(2, "page-dup-2", "failed"),
            make_entry(10, "page-10", "delivered"),
            make_entry(11, "page-11", "delivered"),
            make_entry(12, "page-12", "failed"),
            make_entry(13, "page-13", "future-status"),
        ];
        let mut stored = Stored {
            bound: stored::Client::new(connection, &origin, Kind::Report, "1".into()).unwrap(),
            kind: Kind::Report,
            supported: Some(true),
            page: Some(initial_page),
            fetched: vec![2, 10],
            earlier: vec![
                make_entry(1, "earlier-1", "failed"),
                make_entry(2, "earlier-dup-2", "failed"),
                make_entry(3, "earlier-3", "failed"),
            ],
            earlier_cursor: None,
            divider: None,
            reading: false,
            pending_refresh: false,
            read_at: None,
            marking: None,
            mark_at: None,
            redelivery: HashMap::from([
                (1, Redelivery::Note("still failed".into())),
                (2, Redelivery::Note("delivered now".into())),
                (99, Redelivery::Note("not loaded".into())),
                (3, Redelivery::Queued(before)),
                (4, Redelivery::Queued(before)), // missing from stored, present in older -> settles!
                (5, Redelivery::Queued(after)),  // queued after read started -> kept!
                (10, unconfirmed(before)),
                (11, unconfirmed(after)),
                (12, unconfirmed(before)),
                (13, unconfirmed(before)),
            ]),
            turn: 0,
        };

        let older = vec![
            make_entry(2, "first-dup-update", "failed"),
            make_entry(2, "last-dup-update", "delivered"),
            make_entry(3, "settled-3", "delivered"),
            make_entry(4, "not-in-stored-4", "delivered"),
            make_entry(5, "after-start-5", "delivered"),
        ];
        let mut returned = vec![10, 11, 12, 13];
        stored.apply_older(older, &mut returned);
        stored.settle(now, &returned);

        // Last returned entry wins for ID 2, and updates `earlier` (first match) leaving `page` untouched.
        assert!(matches!(
            &stored.earlier[1].body,
            Body::Message { text, delivery: Some(stored::Delivery::Delivered), .. }
                if text == "last-dup-update"
        ));
        assert!(matches!(
            &stored.page.as_ref().unwrap().entries[0].body,
            Body::Message { text, delivery: Some(stored::Delivery::Failed), .. }
                if text == "page-dup-2"
        ));
        // Still-failed note (1), missing-entry note (99), and post-start queued (5) remain;
        // delivered note (2), pre-start queued (3), and missing-from-stored queued (4) are removed.
        assert_eq!(
            stored.redelivery.get(&1),
            Some(&Redelivery::Note("still failed".into()))
        );
        assert!(!stored.redelivery.contains_key(&2));
        assert!(!stored.redelivery.contains_key(&3));
        assert!(!stored.redelivery.contains_key(&4));
        assert_eq!(stored.redelivery.get(&5), Some(&Redelivery::Queued(after)));
        assert!(!stored.redelivery.contains_key(&10));
        assert_eq!(stored.redelivery.get(&11), Some(&unconfirmed(after)));
        assert_eq!(stored.redelivery.get(&12), Some(&unconfirmed(before)));
        assert_eq!(stored.redelivery.get(&13), Some(&unconfirmed(before)));
        assert_eq!(
            stored.redelivery.get(&99),
            Some(&Redelivery::Note("not loaded".into()))
        );
    }

    #[test]
    fn should_defer_mark_read_preserves_new_watermarks_and_suppresses_noops() {
        let now = std::time::Instant::now();
        let recent = now.checked_sub(Duration::from_secs(1));
        let expired = now.checked_sub(Duration::from_secs(10));

        // Closed or hidden never defers.
        assert!(!should_defer_mark_read(
            false,
            true,
            None,
            10,
            Some(10),
            None,
            None,
            None,
            now
        ));
        assert!(!should_defer_mark_read(
            true,
            false,
            None,
            10,
            Some(10),
            None,
            None,
            None,
            now
        ));

        // Newly painted higher ID ALWAYS defers even during cooldown or in-flight marking,
        // so the higher painted watermark is never lost.
        assert!(should_defer_mark_read(
            true,
            true,
            None,
            10,
            Some(10),
            Some(10),
            Some(10),
            recent,
            now
        ));
        assert!(should_defer_mark_read(
            true,
            true,
            Some(9),
            10,
            Some(10),
            Some(9),
            Some(9),
            recent,
            now
        ));

        // Already recorded watermark suppresses defer when throttled, acknowledged, or in flight.
        assert!(!should_defer_mark_read(
            true,
            true,
            Some(10),
            10,
            Some(10),
            Some(5),
            None,
            recent,
            now
        ));
        assert!(!should_defer_mark_read(
            true,
            true,
            Some(10),
            10,
            Some(10),
            Some(10),
            None,
            expired,
            now
        ));
        assert!(!should_defer_mark_read(
            true,
            true,
            Some(10),
            10,
            Some(10),
            Some(5),
            Some(10),
            expired,
            now
        ));

        // Already recorded watermark retries once cooldown expires and entry is still unacked and not in flight.
        assert!(should_defer_mark_read(
            true,
            true,
            Some(10),
            10,
            Some(10),
            Some(5),
            None,
            expired,
            now
        ));
    }

    #[test]
    fn poll_interval_pauses_while_hidden_and_slows_when_closed() {
        // Hidden or inactive conversations pause polling completely until woken.
        assert_eq!(poll_interval(false, true, Some(true)), None);
        assert_eq!(poll_interval(false, false, Some(true)), None);
        assert_eq!(poll_interval(false, true, None), None);
        // Unsupported conversations never poll even when shown.
        assert_eq!(poll_interval(true, true, Some(false)), None);
        assert_eq!(poll_interval(true, false, Some(false)), None);
        // Shown + closed sleeps CLOSED_POLL (25s); shown + open sleeps OPEN_POLL (5s).
        assert_eq!(poll_interval(true, false, Some(true)), Some(CLOSED_POLL));
        assert_eq!(poll_interval(true, false, None), Some(CLOSED_POLL));
        assert_eq!(poll_interval(true, true, Some(true)), Some(OPEN_POLL));
        assert_eq!(poll_interval(true, true, None), Some(OPEN_POLL));
    }

    #[test]
    fn duplicate_failed_stored_entries_get_distinct_spinner_ids_for_same_logical_id() {
        let mut seen = HashMap::new();
        let next = |seen: &mut HashMap<u64, usize>, id: u64| {
            let count = seen.entry(id).or_insert(0);
            let occ = *count;
            *count += 1;
            stored_spinner_id(id, occ)
        };
        let first = next(&mut seen, 42);
        let duplicate = next(&mut seen, 42);
        let third = next(&mut seen, 42);
        let other = next(&mut seen, 99);
        assert_eq!(first, SharedString::from("sending-stored-42"));
        assert_eq!(duplicate, SharedString::from("sending-stored-42-1"));
        assert_eq!(third, SharedString::from("sending-stored-42-2"));
        assert_eq!(other, SharedString::from("sending-stored-99"));
        assert_ne!(first, duplicate);
        assert_ne!(duplicate, third);
    }

    #[test]
    fn in_flight_refresh_replays_immediately_on_reveal_including_closed_and_rapid_hide() {
        use crate::roster::content::tests::{Reply, provider};
        use std::sync::mpsc;

        let conv = |entries: serde_json::Value| {
            serde_json::json!({
                "kind": "report",
                "artifact_id": "1",
                "responsible": {"agent_id": "a1", "name": "worker", "status": "active"},
                "total": entries.as_array().map_or(0, Vec::len),
                "unread": entries.as_array().map_or(0, Vec::len),
                "entries": entries,
                "older": null
            })
        };
        let entry = |id: u64, text: &str| {
            serde_json::json!({
                "id": id,
                "kind": "message",
                "created_at": "2026-10-27T14:00:00Z",
                "author": {"type": "owner"},
                "text": text
            })
        };

        let (arrived1, reading1) = mpsc::channel();
        let (release1, delayed1) = mpsc::channel();
        let (arrived2, reading2) = mpsc::channel();
        let (release2, delayed2) = mpsc::channel();
        let (_dir, connection, server) = provider(
            "a",
            vec![
                Reply {
                    delay: Some((arrived1, delayed1)),
                    ..Reply::ok(
                        "/api/conversations/report/1?limit=50",
                        conv(serde_json::json!([entry(1, "stale")])),
                    )
                },
                Reply {
                    delay: Some((arrived2, delayed2)),
                    ..Reply::ok(
                        "/api/conversations/report/1?limit=50",
                        conv(serde_json::json!([entry(1, "stale"), entry(2, "fresh")])),
                    )
                },
            ],
        );

        let origin = connection.identity().clone();
        let mut stored = Stored {
            bound: stored::Client::new(connection, &origin, Kind::Report, "1".into()).unwrap(),
            kind: Kind::Report,
            supported: Some(true),
            page: None,
            fetched: Vec::new(),
            earlier: Vec::new(),
            earlier_cursor: None,
            divider: None,
            reading: false,
            pending_refresh: false,
            read_at: None,
            marking: None,
            mark_at: None,
            redelivery: HashMap::new(),
            turn: 0,
        };

        // 1. Start read #1 while shown (even when the panel is closed — 25s cadence).
        assert_eq!(
            poll_interval(true, false, stored.supported),
            Some(CLOSED_POLL)
        );
        assert!(stored.begin_refresh());
        let client1 = stored.bound.clone();
        let worker1 = std::thread::spawn(move || client1.show(&stored::Page::Newest));
        reading1.recv_timeout(Duration::from_secs(5)).unwrap();

        // Hide the pane while read #1 is in flight, then reveal before read #1 lands.
        assert_eq!(poll_interval(false, false, stored.supported), None);
        // Reveal calls refresh() while reading == true -> queues pending_refresh instead of dropping it!
        assert!(!stored.begin_refresh());
        assert!(stored.pending_refresh);

        // Delayed response #1 lands while still shown: finish_refresh MUST request immediate replacement!
        release1.send(()).unwrap();
        let page1 = worker1.join().unwrap().unwrap();
        stored.receive(page1);
        assert!(stored.finish_refresh(true));
        assert!(!stored.reading);
        assert!(!stored.pending_refresh);

        // 2. Replacement read #2 launches immediately without waiting CLOSED_POLL (25s).
        assert!(stored.begin_refresh());
        let client2 = stored.bound.clone();
        let worker2 = std::thread::spawn(move || client2.show(&stored::Page::Newest));
        reading2.recv_timeout(Duration::from_secs(5)).unwrap();

        // Rapid hide -> show -> hide while read #2 is in flight: pending_refresh is queued
        // during the brief reveal, then discarded on completion because the pane is hidden again.
        assert!(!stored.begin_refresh());
        assert!(stored.pending_refresh);
        release2.send(()).unwrap();
        let page2 = worker2.join().unwrap().unwrap();
        stored.receive(page2);
        assert_eq!(stored.fetched, [1, 2]);
        assert!(!stored.finish_refresh(false));
        assert!(!stored.pending_refresh);

        server.join().unwrap();
    }

    #[test]
    fn next_poll_wait_sleeps_only_remaining_time_after_off_cycle_read() {
        // Closed conversation (25s cadence) with an off-cycle read 10s ago sleeps only
        // the remaining 15s instead of another full 25s.
        assert_eq!(
            next_poll_wait(CLOSED_POLL, Some(Duration::from_secs(10))),
            Duration::from_secs(15)
        );
        // Replay read 2s before the next tick sleeps only 2s until the 25s mark.
        assert_eq!(
            next_poll_wait(CLOSED_POLL, Some(Duration::from_secs(23))),
            Duration::from_secs(2)
        );
        // Once due or overdue (or before any read), sleep a full cadence (never zero-spin).
        assert_eq!(next_poll_wait(CLOSED_POLL, Some(CLOSED_POLL)), CLOSED_POLL);
        assert_eq!(
            next_poll_wait(CLOSED_POLL, Some(CLOSED_POLL + Duration::from_secs(5))),
            CLOSED_POLL
        );
        assert_eq!(next_poll_wait(CLOSED_POLL, None), CLOSED_POLL);
        assert_eq!(
            next_poll_wait(OPEN_POLL, Some(Duration::from_secs(3))),
            Duration::from_secs(2)
        );
    }

    #[test]
    fn follow_panel_and_read_now_issue_single_refresh_while_preserving_pre_reveal_replay() {
        use crate::roster::content::tests::provider;

        let (_dir, connection, server) = provider("a", Vec::new());
        let origin = connection.identity().clone();
        let mut stored = Stored {
            bound: stored::Client::new(connection, &origin, Kind::Report, "1".into()).unwrap(),
            kind: Kind::Report,
            supported: Some(true),
            page: None,
            fetched: Vec::new(),
            earlier: Vec::new(),
            earlier_cursor: None,
            divider: None,
            reading: false,
            pending_refresh: false,
            read_at: None,
            marking: None,
            mark_at: None,
            redelivery: HashMap::new(),
            turn: 0,
        };

        // Helper matching ViewPane::wake: follow_panel refreshes when opening a shown panel
        // (returning true), and read_now runs only when follow_panel did not already refresh.
        let simulate_reveal = |stored: &mut Stored, panel_opened: bool| -> (bool, bool) {
            let mut started = false;
            let follow_refreshed = if panel_opened {
                started = stored.begin_refresh();
                true
            } else {
                false
            };
            if !follow_refreshed {
                started = stored.begin_refresh();
            }
            (follow_refreshed, started)
        };

        // Case 1: Idle reveal with panel newly opened in another pane -> single refresh, no replay.
        let (follow_refreshed, started) = simulate_reveal(&mut stored, true);
        assert!(follow_refreshed);
        assert!(started);
        assert!(stored.reading);
        assert!(!stored.pending_refresh);
        assert!(!stored.finish_refresh(true));

        // Case 2: Pre-reveal read already in flight, then reveal with panel newly opened ->
        // follow_panel queues pending_refresh and completion immediately replays once.
        assert!(stored.begin_refresh());
        let (follow_refreshed, started) = simulate_reveal(&mut stored, true);
        assert!(follow_refreshed);
        assert!(!started);
        assert!(stored.pending_refresh);
        assert!(stored.finish_refresh(true));
        assert!(!stored.pending_refresh);

        // Case 3: Idle reveal with panel state unchanged -> follow_panel returns false,
        // read_now starts the single refresh, and completion does not replay.
        let (follow_refreshed, started) = simulate_reveal(&mut stored, false);
        assert!(!follow_refreshed);
        assert!(started);
        assert!(!stored.pending_refresh);
        assert!(!stored.finish_refresh(true));

        server.join().unwrap();
    }
}
