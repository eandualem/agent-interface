//! The conversation beside an authored record. Every reader shows this one
//! component: a "Chat" button in its reader's toolbar that opens and closes a
//! card with a thread and a message box.
//!
//! When Agent Interface Core keeps the record's conversation, the thread is the
//! stored one: the owner's and agents' messages and the record's own events,
//! read every few seconds while the panel is shown. Messages go through
//! `roster::conversations` with a key that makes a retry safe.
//!
//! A record Core keeps no conversation for gets one-way messages: the
//! thread holds the messages sent from this pane, and a record's conversation
//! sends each once through `roster::feedback` with a reference to the record. A view
//! with its own delivery, such as Sheets, receives [`ConversationEvent`]s and
//! reports each outcome back with [`Conversation::complete`].

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use agent_interface_roster::{
    conversations::{self as stored, Kind},
    feedback::{self, Outcome},
    profiles::{Connection, Identity},
    views::{ReportContent, ReportItem},
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, ScrollHandle, SharedString, Subscription,
    Task, Window, prelude::*, px,
};

use super::selection::{Selectable, Selection};
use crate::desktop::name::{NameEvent, NameField, PastedImages};

mod attachments;
mod history;
mod images;
/// Image reading shared with Notes.
pub(in crate::desktop) use images::{
    Source as ImageSource, THUMBNAIL, load as load_image, read as read_image,
    sources as image_sources, still as image_still,
};
mod render;
#[cfg(test)]
mod tests;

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
    /// Core stored it; the thread shows the stored entry instead.
    Stored,
}

/// How a message went out; a retry goes the same way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Via {
    /// Core's conversation, which stores a request ID at most once.
    Stored,
    /// One-way feedback about the record.
    Feedback,
    /// The owning view's own delivery.
    Owner,
}

struct Message {
    /// Makes sending it again safe where Core keeps the conversation.
    request_id: String,
    /// `None` while waiting to learn whether Core keeps the conversation.
    via: Option<Via>,
    /// The agent chosen when it first went to Core; a retry keeps it.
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

/// Per-message key for cached parsed Markdown blocks in a [`Conversation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum BodyKey {
    Stored(u64),
    Local(usize),
}

/// Cached parsed Markdown blocks for one message: full text (parsed on demand)
/// and, for an owner's own message, its folded preview if the message exceeds
/// [`OWN_LINES`].
#[derive(Default)]
struct CachedBody {
    full: Option<Rc<Vec<super::markdown::Block>>>,
    folded: Option<Option<Rc<Vec<super::markdown::Block>>>>,
}

/// Default cap for retained [`Conversation`] maps per pane/view.
pub(super) const RETAINED_CONVERSATION_CAP: usize = 16;

/// Bounded LRU cache of retained [`Conversation`] entities (with optional
/// per-entry subscriptions). Never evicts a protected conversation (such as
/// the currently active one) or one with an unsent draft / in-flight message.
pub(super) struct RetainedConversations {
    cap: usize,
    entries: HashMap<String, (Entity<Conversation>, Option<Subscription>, u64)>,
    clock: u64,
}

impl RetainedConversations {
    pub(super) fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            entries: HashMap::new(),
            clock: 0,
        }
    }

    pub(super) fn get(
        &mut self,
        key: &str,
        keep: impl Fn(&Entity<Conversation>) -> bool,
        cx: &mut App,
    ) -> Option<Entity<Conversation>> {
        let hit = {
            let entry = self.entries.get_mut(key)?;
            self.clock = self.clock.wrapping_add(1);
            entry.2 = self.clock;
            entry.0.clone()
        };
        if self.entries.len() > self.cap {
            self.trim(|entity| *entity == hit || keep(entity), cx);
        }
        Some(hit)
    }

    /// Insert `conversation` under `key`, then evict the least-recently-used
    /// evictable entries above `cap`. Evicted entries drop their subscriptions
    /// and are deactivated cleanly.
    pub(super) fn insert(
        &mut self,
        key: String,
        conversation: Entity<Conversation>,
        subscription: Option<Subscription>,
        keep: impl Fn(&Entity<Conversation>) -> bool,
        cx: &mut App,
    ) {
        self.clock = self.clock.wrapping_add(1);
        self.entries
            .insert(key, (conversation, subscription, self.clock));
        self.trim(keep, cx);
    }

    fn trim(&mut self, keep: impl Fn(&Entity<Conversation>) -> bool, cx: &mut App) {
        while self.entries.len() > self.cap {
            let Some(victim) = self
                .entries
                .iter()
                .filter(|(_, (entity, _, _))| {
                    !keep(entity) && !entity.read(cx).keep_for_eviction(cx)
                })
                .min_by_key(|(_, (_, _, used))| *used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some((evicted, _subscription, _)) = self.entries.remove(&victim) {
                evicted.update(cx, |conversation, cx| conversation.set_active(false, cx));
            }
        }
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &Entity<Conversation>> {
        self.entries.values().map(|(entity, _, _)| entity)
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

pub(super) struct Conversation {
    /// Its panel takes the whole place it is given, as in a quick view's
    /// column, rather than a share of a reader.
    pub(super) fills: bool,
    agents: crate::desktop::agent_status::LiveAgents,
    /// The record messages are about and where to send them; `None` when the
    /// owning view delivers them itself.
    record: Option<(ReportItem, feedback::Client)>,
    agent: String,
    about: &'static str,
    anchor: Option<String>,
    /// The anchor every message carries in a conversation not about a
    /// record, such as a snapshot's or a message's.
    fixed_anchor: Option<stored::Anchor>,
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
    /// Explicit view focus to return to when this conversation's toggle sits
    /// outside the owning view's focus scope (e.g. elevated Sheet header).
    default_return_focus: Option<FocusHandle>,
    return_focus: Option<FocusHandle>,
    /// The conversation Core keeps, for a record that has one.
    stored: Option<Stored>,
    /// The view shows this conversation, so it reads Core.
    active: bool,
    /// Who the person chose to ask when no agent is responsible, and whom
    /// they may choose from besides the conversation's participants.
    recipient: Option<String>,
    candidates: Vec<String>,
    /// Message participants: captured registration ID and their role.
    interaction_roles: HashMap<String, (String, String)>,
    /// Why the latest read failed, shown while nothing has been read.
    read_error: Option<stored::Error>,
    /// Why the last read of an earlier page failed, until one works.
    earlier_error: Option<stored::Error>,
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
    /// Per-message parsed Markdown AST cache, keyed by stored entry ID or local
    /// message index so unchanged messages neither re-parse nor re-hash on redraw.
    parsed_bodies: RefCell<HashMap<BodyKey, CachedBody>>,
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
    viewing: Option<images::Shown>,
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

/// The windows a quick view or Settings covers in this frame, each with the
/// visibility of the quick view's own pane when one covers it alone, and
/// where it lies when only part of the window is covered. No thread behind
/// the cover counts as read; one in that pane still does.
#[derive(Default)]
pub struct ReadCover(HashMap<gpui::WindowId, Cover>);

/// Where each panel over part of a window lies as last measured, none until
/// one is: asked when a read is decided, after the frame that measured it.
pub type Lies = Rc<dyn Fn() -> Vec<gpui::Bounds<gpui::Pixels>>>;

/// A quick view or Settings over a window: the visibility of the quick
/// view's own pane when it alone covers, and where it lies when it covers
/// only part of the window.
type Cover = (Option<Rc<Cell<bool>>>, Option<Lies>);

impl gpui::Global for ReadCover {}

impl ReadCover {
    /// Note whether a quick view or Settings covers `window`, the
    /// visibility of the quick view's pane when it alone covers, and the
    /// part of the window it covers, none for all of it; a window that goes
    /// passes `false`.
    pub fn set(
        window: gpui::WindowId,
        covered: bool,
        except: Option<Rc<Cell<bool>>>,
        over: Option<Lies>,
        cx: &mut App,
    ) {
        let covers = &mut cx.default_global::<Self>().0;
        if covered {
            covers.insert(window, (except, over));
        } else {
            covers.remove(&window);
        }
    }

    /// Whether a conversation in `window`, in the pane whose visibility is
    /// `visible`, whose thread was last drawn at `area`, is covered.
    pub fn covers(
        window: gpui::WindowId,
        visible: &Rc<Cell<bool>>,
        area: Option<gpui::Bounds<gpui::Pixels>>,
        cx: &App,
    ) -> bool {
        cx.try_global::<Self>()
            .and_then(|cover| cover.0.get(&window))
            .is_some_and(|(above, over)| {
                !above.as_ref().is_some_and(|pane| Rc::ptr_eq(pane, visible))
                    && over
                        .as_ref()
                        .map(|over| over())
                        .filter(|over| !over.is_empty())
                        .zip(area)
                        .is_none_or(|(over, area)| over.iter().any(|over| over.intersects(&area)))
            })
    }
}

/// Messages with images going up, by the conversation they post to. Every
/// view of that conversation waits for them, so no later message overtakes.
#[derive(Default)]
struct ImageSends(HashMap<Thread, usize>);

/// A conversation on its Core, as [`stored::Client::thread`] names it.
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

/// A conversation as Core keeps it.
struct Stored {
    /// The profile the record came from; requests go nowhere else.
    bound: stored::Client,
    kind: Kind,
    /// `None` until Core first answers; `Some(false)` when it keeps none.
    supported: Option<bool>,
    /// The newest page, read again on each poll, plus entries a send returned.
    page: Option<stored::Conversation>,
    /// The entries Core itself last returned for the newest page.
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
    /// Older unsettled entry IDs whose last by-ID refresh failed, with why.
    failed_older: BTreeMap<u64, stored::Error>,
    /// An explicit Try again asked the next refresh to prioritize failed IDs.
    prioritize_failed: bool,
}

impl Stored {
    fn new(bound: stored::Client, kind: Kind) -> Self {
        Self {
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
            failed_older: BTreeMap::new(),
            prioritize_failed: false,
        }
    }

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
}

/// A redelivery the panel follows.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Redelivery {
    /// Asked; no answer yet.
    Asking,
    /// Core queued it at this time; a read from before then may still
    /// say failed, so only a later one settles it.
    Queued(std::time::Instant),
    /// No confirmed answer. A retry repeats this entry's exact request.
    Unconfirmed {
        request: String,
        since: std::time::Instant,
        refusal: Option<String>,
    },
    /// What Core said when it did not queue it.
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
                    Self::Note("Agent Interface Core did not take the retry. Try again.".into()),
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
/// replies, and slowly while closed, for its button's count.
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
        conversation.anchor = Some(match item.content {
            ReportContent::Document(_) => format!("rev #{}", item.id),
            _ => format!("#{}", item.id),
        });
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
            conversation.stored = Some(Stored::new(bound, kind));
            conversation.start_polling(cx);
        }
        conversation.record = Some((item, feedback));
        conversation.surface = Some(surface);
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
        conversation.stored = Some(Stored::new(bound, target.kind));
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
        conversation.fixed_anchor = Some(stored::Anchor {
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
        conversation.fixed_anchor = Some(stored::Anchor {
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
        conversation.stored = Some(Stored::new(bound, Kind::Interaction));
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

    /// A draft, or a message still sending or awaiting a retry: closing
    /// the view that keeps this conversation would lose it.
    pub fn unfinished(&self, cx: &App) -> bool {
        !self.draft(cx).is_empty()
            || !self.draft_images.is_empty()
            || self.loading_images > 0
            || !self.disposable()
    }

    /// Whether LRU eviction must retain this conversation: an unfinished
    /// draft/send, an active or unconfirmed stored-message redelivery (whose
    /// request ID must be replayed on retry), or accepted pane-local messages
    /// (`Delivery::Sent`) that Core does not store and cannot reconstruct.
    pub(super) fn keep_for_eviction(&self, cx: &App) -> bool {
        self.unfinished(cx)
            || self.stored.as_ref().is_some_and(|stored| {
                stored.redelivery.values().any(|state| {
                    matches!(
                        state,
                        Redelivery::Asking | Redelivery::Queued(_) | Redelivery::Unconfirmed { .. }
                    )
                })
            })
            || self
                .messages
                .iter()
                .any(|message| message.delivery == Delivery::Sent)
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

    /// Nobody answers unless the person names someone: Core names no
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

    /// Pin the focus handle restored when this conversation closes (used when
    /// the elevated Chat toggle sits outside the owning view's focus scope).
    pub fn with_return_focus(mut self, focus: FocusHandle) -> Self {
        self.default_return_focus = Some(focus);
        self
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
            fills: false,
            agents: crate::desktop::agent_status::LiveAgents::default(),
            record: None,
            agent: String::new(),
            about,
            anchor: None,
            fixed_anchor: None,
            blocked: false,
            field,
            surface: None,
            open: false,
            document: None,
            toggle_requested: false,
            messages: Vec::new(),
            scroll: ScrollHandle::new(),
            default_return_focus: None,
            return_focus: None,
            stored: None,
            active: false,
            recipient: None,
            candidates: Vec::new(),
            interaction_roles: HashMap::new(),
            read_error: None,
            earlier_error: None,
            visible: Rc::new(Cell::new(true)),
            bounds: Rc::new(Cell::new(None)),
            resizing: None,
            copied: None,
            expanded: std::collections::HashSet::new(),
            parsed_bodies: RefCell::default(),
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

    #[cfg(test)]
    pub(super) fn set_draft_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| {
            field.set_value(text, cx);
        });
    }

    #[cfg(test)]
    pub(super) fn submit_draft(&mut self, text: &str, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| {
            field.set_value(text, cx);
            cx.emit(NameEvent::Save);
        });
    }

    #[cfg(test)]
    pub(super) fn not_sent_message(&self, index: usize) -> Option<&str> {
        match &self.messages.get(index)?.delivery {
            Delivery::NotSent(message) => Some(message.as_str()),
            _ => None,
        }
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
    /// Core or moves its read marker.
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
    /// and once Core turns out to keep no conversations.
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

    /// The person can see this conversation's button or panel.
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

    /// The error from any older unsettled entries whose by-ID refresh has not
    /// yet recovered.
    pub(super) fn older_refresh_error(&self) -> Option<stored::Error> {
        self.stored
            .as_ref()
            .filter(|stored| stored.live())
            .and_then(|stored| stored.failed_older.values().next().copied())
    }

    /// Re-read the conversation on an explicit retry, prioritizing any older
    /// entries whose by-ID refresh previously failed.
    pub(super) fn retry_refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(stored) = self.stored.as_mut() {
            stored.prioritize_failed = true;
        }
        self.refresh(cx);
    }

    /// Read the newest page on an I/O worker.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.target() else {
            return;
        };
        let before_older = self.older_refresh_error();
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
                .then(|| target.show(&stored::Page::Entries(unsettled.clone())));
            if let Some(Err(error @ stored::Error::Connection(_))) = older.as_ref() {
                newest = Err(*error);
            }
            (newest, older, unsettled)
        });
        cx.spawn(async move |this, cx| {
            let (result, older, unsettled) = worker.await;
            let _ = this.update(cx, |conversation, cx| {
                let shown = conversation.shown();
                let seen = conversation.open && shown;
                let before_error = conversation.read_error;
                let (before_supported, before_divider) = match conversation.stored.as_ref() {
                    Some(stored) => (stored.supported, stored.divider),
                    None => return,
                };
                let mut failure = None;
                let mut changed = false;
                let mut reset_earlier = false;
                let mut text_changed = Vec::new();
                conversation.read_error = result.as_ref().err().copied();
                let Some(stored) = conversation.stored.as_mut() else {
                    return;
                };
                if let Some(lookup) = &older {
                    match lookup {
                        Ok(_) => {
                            for id in &unsettled {
                                stored.failed_older.remove(id);
                            }
                        }
                        Err(error) => {
                            for id in &unsettled {
                                stored.failed_older.insert(*id, *error);
                            }
                        }
                    }
                }
                match result {
                    Ok(page) => {
                        stored.supported = Some(true);
                        if seen && stored.divider.is_none() {
                            stored.divider = Some(page.read_through.unwrap_or_default());
                        }
                        let mut returned: Vec<u64> =
                            page.entries.iter().map(|entry| entry.id).collect();
                        let received = stored.receive(page);
                        changed |= received.changed;
                        reset_earlier |= received.reset_earlier;
                        text_changed.extend(received.text_changed);
                        let (older_changed, older_text_changed) = stored.apply_older(
                            older
                                .and_then(Result::ok)
                                .into_iter()
                                .flat_map(|page| page.entries),
                            &mut returned,
                        );
                        changed |= older_changed;
                        text_changed.extend(older_text_changed);
                        changed |= stored.settle(started, &returned);
                        if reset_earlier {
                            stored.failed_older.clear();
                            stored.prioritize_failed = false;
                        }
                    }
                    // A record Core has no conversation for keeps the
                    // one-way messages.
                    Err(stored::Error::UnknownArtifact) => {
                        stored.supported = Some(false);
                        stored.failed_older.clear();
                        stored.prioritize_failed = false;
                    }
                    // Keep the last page while Core is briefly unavailable.
                    Err(error) => failure = Some(error),
                }
                let after_supported = stored.supported;
                let after_divider = stored.divider;
                let follow_up = stored.finish_refresh(shown);
                if reset_earlier {
                    conversation.earlier_error = None;
                    conversation.prune_stored_bodies();
                }
                if !text_changed.is_empty() {
                    conversation.invalidate_stored_bodies(&text_changed);
                }
                changed |= conversation.route_waiting(failure, cx);
                changed |= (conversation.read_error, conversation.older_refresh_error())
                    != (before_error, before_older)
                    || after_supported != before_supported
                    || after_divider != before_divider;
                // A poll that brings nothing new does not redraw, nor one
                // landing while it cannot be seen, which showing draws.
                if changed && conversation.shown() {
                    cx.notify();
                }
                if follow_up {
                    conversation.refresh(cx);
                }
            });
        })
        .detach();
    }

    /// Cached parsed Markdown blocks for `key`, parsing `text` once per entry.
    pub(super) fn blocks(&self, key: BodyKey, text: &str) -> Rc<Vec<super::markdown::Block>> {
        let mut cache = self.parsed_bodies.borrow_mut();
        let entry = cache.entry(key).or_default();
        if let Some(blocks) = &entry.full {
            return Rc::clone(blocks);
        }
        let blocks = super::markdown::authored(text);
        entry.full = Some(Rc::clone(&blocks));
        blocks
    }

    /// Cached folded preview blocks for a long owner message, or `None` when
    /// the whole message fits without folding.
    pub(super) fn folded_blocks(
        &self,
        key: BodyKey,
        text: &str,
    ) -> Option<Rc<Vec<super::markdown::Block>>> {
        let mut cache = self.parsed_bodies.borrow_mut();
        let entry = cache.entry(key).or_default();
        if let Some(cached) = &entry.folded {
            return cached.clone();
        }
        let blocks = folded(text).map(|start| super::markdown::authored(&start));
        entry.folded = Some(blocks.clone());
        blocks
    }

    fn invalidate_stored_bodies(&self, ids: &[u64]) {
        let mut cache = self.parsed_bodies.borrow_mut();
        for &id in ids {
            cache.remove(&BodyKey::Stored(id));
        }
    }

    fn prune_stored_bodies(&self) {
        let Some(stored) = self.stored.as_ref() else {
            return;
        };
        let keep: HashSet<u64> = stored
            .earlier
            .iter()
            .chain(stored.page.iter().flat_map(|page| page.entries.iter()))
            .map(|entry| entry.id)
            .collect();
        self.parsed_bodies.borrow_mut().retain(|key, _| match key {
            BodyKey::Stored(id) => keep.contains(id),
            BodyKey::Local(_) => true,
        });
    }

    /// Send the messages written before Core first answered, now that it
    /// has; with no answer they are not sent, and Retry asks again.
    /// Returns whether any message's drawn delivery state changed.
    fn route_waiting(&mut self, failure: Option<stored::Error>, cx: &mut Context<Self>) -> bool {
        let supported = self.stored.as_ref().and_then(|stored| stored.supported);
        let waiting: Vec<usize> = (0..self.messages.len())
            .filter(|&index| {
                let message = &self.messages[index];
                message.via.is_none() && message.delivery == Delivery::Sending
            })
            .collect();
        let mut changed = false;
        for index in waiting {
            match waiting_send(supported, failure) {
                Waiting::Post => self.post(index, cx),
                Waiting::Route => self.route(index, cx),
                Waiting::NotSent(reason) => {
                    self.messages[index].delivery = Delivery::NotSent(reason)
                }
            }
            if self.messages[index].delivery != Delivery::Sending {
                changed = true;
            }
        }
        changed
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
                conversation.earlier_error = result.as_ref().err().copied();
                let mut loaded_ids = Vec::new();
                if let Ok(page) = result {
                    loaded_ids.extend(page.entries.iter().map(|entry| entry.id));
                    let mut entries = page.entries;
                    entries.append(&mut stored.earlier);
                    // A retry can return an entry already in the older page.
                    entries.sort_by_key(|entry| entry.id);
                    entries.dedup_by_key(|entry| entry.id);
                    stored.earlier = entries;
                    stored.earlier_cursor = page.older;
                }
                let follow_up = stored.finish_refresh(shown);
                if !loaded_ids.is_empty() {
                    conversation.invalidate_stored_bodies(&loaded_ids);
                }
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
        // Where the thread was last painted, none before it is.
        let area = Some(self.scroll.bounds()).filter(|area| area.size.height > px(0.));
        let covered = self.viewing.is_some()
            || ImageCover::covers(self.window_id, cx)
            || ReadCover::covers(self.window_id, &self.visible, area, cx);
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
                let before_error = conversation.read_error;
                let Some(stored) = conversation.stored.as_mut() else {
                    return;
                };
                let before_counts = stored
                    .page
                    .as_ref()
                    .map(|page| (page.read_through, page.unread, page.total));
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
                let after_counts = stored
                    .page
                    .as_ref()
                    .map(|page| (page.read_through, page.unread, page.total));
                if (conversation.read_error != before_error || after_counts != before_counts)
                    && conversation.shown()
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Store message `index` in Core's conversation, on an I/O worker.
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
                        conversation
                            .parsed_bodies
                            .borrow_mut()
                            .remove(&BodyKey::Local(index));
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
                            "Agent Interface Core did not take it. Nothing was sent.".into(),
                        )
                    }
                    stored::Outcome::AlreadyPending | stored::Outcome::Unknown => {
                        Delivery::Unconfirmed("Agent Interface Core did not confirm it.".into())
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

    /// Put an entry Core returned in its place, replacing the shown copy.
    fn add_entry(&mut self, entry: stored::Entry) {
        let id = entry.id;
        let Some(stored) = self.stored.as_mut() else {
            return;
        };
        if let Some(shown) = stored.entry_mut(id) {
            *shown = entry;
        } else if let Some(page) = stored.page.as_mut() {
            page.entries.push(entry);
            page.entries.sort_by_key(|entry| entry.id);
        }
        self.parsed_bodies.borrow_mut().remove(&BodyKey::Stored(id));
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
            self.return_focus = self
                .default_return_focus
                .clone()
                .or_else(|| window.focused(cx));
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
        // Closed from its reader's toolbar, the keys stay where they are unless
        // an explicit view return focus is pinned for an elevated header control.
        let inside = self.has_focus(window, cx) || self.viewer_focus.is_focused(window);
        let pinned = self.default_return_focus.is_some();
        let target = self
            .return_focus
            .take()
            .or_else(|| self.default_return_focus.clone());
        match target {
            Some(focus) if inside || pinned => window.focus(&focus, cx),
            // Blurred, the window would take no shortcut until a click.
            None if inside => window.dispatch_action(Box::new(crate::desktop::GiveKeysBack), cx),
            _ => {}
        }
        if inside && let Some(surface) = &self.surface {
            surface.borrow().focus();
        }
        cx.notify();
    }

    fn draft_state(&self, cx: &gpui::App) -> (bool, bool) {
        (self.draft(cx).is_empty(), self.can_send(cx))
    }

    fn can_send(&self, cx: &gpui::App) -> bool {
        let field = self.field.read(cx);
        // A skill or policy sends only once Core has its conversation.
        let ready = self.stored.as_ref().is_none_or(|stored| {
            (self.record.is_some() && stored.kind != Kind::Interaction) || stored.live()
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
            stored_anchor: self.fixed_anchor.clone().or_else(|| {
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

    /// Send message `index` the way this conversation sends; until Core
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
            _ if self.fixed_anchor.is_some() => {
                let what = match self.stored.as_ref().map(|stored| stored.kind) {
                    Some(Kind::Interaction) => "message discussion",
                    Some(Kind::Skill) => "skill discussion",
                    Some(Kind::Policy) => "policy discussion",
                    _ => "conversation",
                };
                self.messages[index].delivery = Delivery::NotSent(format!(
                    "Agent Interface Core could not open this {what}. Nothing was sent."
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

    /// Send message `index` again the way it first went: through Core's
    /// conversation (retaining the original request ID on an uncertain replay
    /// so Core stores it at most once, and using the rotated request ID after a
    /// confirmed refusal); as feedback when nothing was accepted; or as an
    /// owning view's same saved request when the outcome was unknown. An owning
    /// view's refused message is edited and sent anew, since its context may
    /// have changed. One that never went out is sent as a new message would be.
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
        self.parsed_bodies
            .borrow_mut()
            .remove(&BodyKey::Local(index));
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
                "Images go only into a conversation Agent Interface Core keeps. Nothing was sent."
                    .into(),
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

/// What Core's refusal of `message` means for it. An image no longer
/// kept goes up again on a retry, which is then a new request: the refused
/// one named the old. Core answers a repeated request as it first did,
/// so that refusal says the message was never stored, even after an
/// unknown outcome (`uncertain`), which any other refusal leaves unknown.
fn refused(message: &mut Message, error: &str, why: String, uncertain: bool) -> Delivery {
    if error == "unknown_attachment" {
        upload_again(message);
        Delivery::NotSent(why)
    } else if uncertain {
        Delivery::Unconfirmed(why)
    } else {
        // Core would answer the same request with the same refusal, even
        // once its cause, such as too many requests, has passed.
        message.request_id = uuid::Uuid::now_v7().simple().to_string();
        Delivery::NotSent(why)
    }
}

/// After Core refused `message` for naming an image it no longer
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
        ReportContent::Response { .. } => "about this answer",
        ReportContent::Document(_) => "about this document",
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

/// What becomes of a message written before Core first answered.
#[derive(Debug, PartialEq, Eq)]
enum Waiting {
    /// Into the record's stored conversation.
    Post,
    /// One-way, for a record Core keeps no conversation for.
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
        (None, None) => {
            Waiting::NotSent("Agent Interface Core did not answer. Nothing was sent.".into())
        }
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
