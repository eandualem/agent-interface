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
//! sends each once through `roster::feedback` with a reference to the record.
//! Sheets finishes the feedback an earlier version of the app left with an
//! unknown outcome: it receives [`ConversationEvent`]s for that message and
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
    profiles::{Connection, Identity, conversations::Change},
    views::{ReportContent, ReportItem},
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, SharedString, Subscription, Task, Window,
    prelude::*, px,
};

use super::selection::{Selectable, Selection};
use crate::desktop::{
    drafts::{
        self, DiscussionKey, DraftData, DraftKey, Origin, Outgoing, OutgoingPayload,
        RefusalSettlement,
    },
    name::{NameEvent, NameField, PastedImages},
};

mod attachments;
mod code;
mod history;
mod images;
mod news;
/// The large view of an image, shared with decisions.
pub(super) use attachments::viewer as image_viewer;
pub(super) use images::{FULL as FULL_IMAGE, Shown as ShownImage};
/// Image reading shared with Notes.
pub(in crate::desktop) use images::{
    Source as ImageSource, THUMBNAIL, jpeg as image_jpeg, load as load_image, read as read_image,
    sources as image_sources, still as image_still,
};
mod render;
#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests;
mod thread;
mod video;

pub(super) use render::toggle_pill;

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
    /// Already-uploaded Core attachment IDs restored across restart.
    restored_attachments: Vec<String>,
    /// Basename-only labels of images already uploaded before restart (kept
    /// separate from `dropped_images` so exact same-ID retry still works while
    /// Edit as new still warns which images were dropped).
    uploaded_image_labels: Vec<String>,
    /// Basename-only labels of images that could not be recovered on restart.
    dropped_images: Vec<String>,
    /// Whether this message ever had an unknown delivery outcome.
    was_uncertain: bool,
    /// Whether this message was drafted after an earlier uncertain attempt
    /// (separate from `was_uncertain` so a pre-POST refusal + Edit keeps the
    /// prior-attempt warning without turning this fresh message uncertain).
    prior_may_have_arrived: bool,
    /// Whether Core reported a request conflict after prior uncertainty,
    /// blocking any further retry of this request ID.
    replay_conflicted: bool,
    /// When this definitively refused message occupies the persisted outgoing
    /// slot alongside a newer draft, holds that persisted outgoing request ID.
    persisted_refused_id: Option<String>,
    /// Whether the shared outgoing record had it, so that it goes with that
    /// record while it is unconfirmed.
    follows_record: bool,
    /// Origin on which this message was first dispatched.
    origin: Option<Origin>,
    /// Guarded replay metadata for one-way `/api/messages` feedback fallback.
    feedback_expected_target: Option<String>,
    feedback_expected_body: Option<String>,
    feedback_item: Option<(u64, bool, String)>,
    /// Whether a per-message waiting entry exists in `drafts` under `request_id`.
    waiting_entry: bool,
    at: f64,
    delivery: Delivery,
}

impl Message {
    /// Whether the thread shows it: one moved back into the message box, or
    /// stored by Core, which the thread shows instead, it does not.
    fn is_shown(&self) -> bool {
        !matches!(self.delivery, Delivery::Moved | Delivery::Stored)
    }

    /// Whether a background send worker currently holds this waiting entry
    /// (uploading images, verifying feedback, or promoting before POST).
    fn waiting_worker_active(&self) -> bool {
        self.waiting_entry && self.via.is_some() && self.delivery == Delivery::Sending
    }

    fn local(
        request_id: String,
        via: Option<Via>,
        text: String,
        anchor: Option<String>,
        at: f64,
        delivery: Delivery,
    ) -> Self {
        Self {
            request_id,
            via,
            recipient: None,
            text,
            anchor,
            stored_anchor: None,
            images: Vec::new(),
            restored_attachments: Vec::new(),
            uploaded_image_labels: Vec::new(),
            dropped_images: Vec::new(),
            was_uncertain: false,
            prior_may_have_arrived: false,
            replay_conflicted: false,
            persisted_refused_id: None,
            follows_record: false,
            origin: None,
            feedback_expected_target: None,
            feedback_expected_body: None,
            feedback_item: None,
            waiting_entry: false,
            at,
            delivery,
        }
    }
}

/// What Sheets is asked to do with message `index`, feedback an earlier
/// version of the app left with an unknown outcome; what to show; or, of the
/// code view, to save.
pub(super) enum ConversationEvent {
    /// Send the same request again.
    Retry(usize),
    /// The person edited or discarded an uncertain owner-delivered message.
    ClearUncertain(usize),
    /// The person asked to see what a message points at: the cells, the place in code or
    /// the moment of a video.
    Show(stored::Anchor),
    /// The person asked to save the file, for the message to point at lines of it.
    Save,
}

/// Persisted draft binding for one allow-listed discussion surface.
#[derive(Clone)]
struct DraftBinding {
    /// What its drafts are kept under: the profile's ID, or for code
    /// [`drafts::code_store`].
    store: String,
    origin: Identity,
    key: DraftKey,
    revision_id: Option<String>,
    revision_label: Option<String>,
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

impl BodyKey {
    /// The hover group of its message, which names its elements too.
    fn group(self) -> SharedString {
        match self {
            Self::Stored(id) => format!("conversation-entry-{id}").into(),
            Self::Local(index) => format!("conversation-local-{index}").into(),
        }
    }
}

/// Cached parsed Markdown blocks for one message: full text (parsed on demand)
/// and, for an owner's own message, its folded preview if the message exceeds
/// [`OWN_LINES`].
#[derive(Default)]
struct CachedBody {
    full: Option<Rc<Vec<super::markdown::Block>>>,
    folded: Option<Option<Rc<Vec<super::markdown::Block>>>>,
    /// The selectable text of each, as drawn.
    full_words: Option<Rc<[Rc<super::selection::Words>]>>,
    folded_words: Option<Rc<[Rc<super::selection::Words>]>>,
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
    anchor: Option<String>,
    /// The anchor every message carries in a conversation not about a
    /// record, such as a snapshot's or a message's.
    fixed_anchor: Option<stored::Anchor>,
    /// What the owning view shows now, such as a workbook's selected cells,
    /// which a message written now points at.
    place: Option<stored::Anchor>,
    /// What only a conversation about code has.
    code: Option<code::About>,
    /// What only a conversation about a video has.
    video: Option<video::About>,
    /// Whether what a message points at can be shown: a recorded link opens the
    /// conversation alone, without the workbook or the video.
    shows_places: bool,
    /// Input is held while the owning view cannot accept a message.
    blocked: bool,
    field: Entity<NameField>,
    /// The document surface, which takes focus back when the panel closes.
    surface: Option<Rc<RefCell<super::artifact_web::Surface>>>,
    open: bool,
    /// The document or video whose panels share whether they are open, by its origin.
    document: Option<String>,
    /// A key asked to open or close the panel; done when it next renders.
    toggle_requested: bool,
    messages: Vec<Message>,
    /// The rows between its header and its message box. Retains the reader's
    /// position; new replies follow only at the bottom.
    thread: thread::Thread,
    /// Explicit view focus to return to when this conversation's toggle sits
    /// outside the owning view's focus scope (e.g. elevated Sheet header).
    default_return_focus: Option<FocusHandle>,
    return_focus: Option<FocusHandle>,
    /// The conversation Core keeps, for a record that has one.
    stored: Option<Stored>,
    /// The view shows this conversation, so it reads Core.
    active: bool,
    /// Who the person chose to ask when no agent is responsible, for code by
    /// the agent's ID, and whom they may choose from besides the conversation's
    /// participants.
    recipient: Option<String>,
    /// Whom a kept text was written to, while that agent can't be chosen.
    missing_recipient: Option<String>,
    candidates: Vec<String>,
    /// Message participants: captured registration ID and their role.
    interaction_roles: HashMap<String, (String, String)>,
    /// Why the latest read failed, shown while nothing has been read.
    read_error: Option<stored::Error>,
    /// An image was refused because the profile's home is away, and no messages
    /// were read since.
    images_refused: bool,
    /// Why the last read of an earlier page failed, until one works.
    earlier_error: Option<stored::Error>,
    /// Whether the pane holding it is visible.
    visible: Rc<Cell<bool>>,
    /// Where the open panel was last laid out, and its right edge while the
    /// person drags its left edge to resize it.
    bounds: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    resizing: Option<gpui::Pixels>,
    /// The width of the pane beside which the panel opens, which sets its
    /// width until it is dragged.
    pane: super::listing::Width,
    /// When set (documents only), the slot recording this panel's outer bounds
    /// during prepaint while it covers a narrow pane instead of sitting beside
    /// the page.
    cover: Option<Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>>,
    /// The panel was just made or opened: the first thread drawn with a New
    /// line scrolls it into sight, until a read finds nothing unread.
    reveal_new: bool,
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
    /// Around the agents to choose from, each of which takes the keys when it is pressed.
    chooser_focus: FocusHandle,
    /// Redraws a thread drawn on its own when its day labels change.
    clock: super::Clock,
    /// The newest entry a frame painted at the bottom of the open thread,
    /// kept so a read marker that failed is asked again by the poll, which
    /// no longer redraws when nothing changed.
    painted: Option<u64>,
    /// The message box lays its field across the box, its buttons under it.
    tall: bool,
    /// Last presented `(draft_is_empty, draft_is_blank, can_send)`, so typing
    /// characters that keep them unchanged does not notify the conversation panel.
    /// A blank draft has nothing but spaces.
    presented_draft: (bool, bool, bool),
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
    /// Local opt-in draft persistence binding for this discussion surface.
    draft_binding: Option<DraftBinding>,
    draft_edit_gen: u64,
    /// Whether the shared draft store held a draft for this binding as last
    /// written or synced here (tracks `keep_waiting`, which moves the draft
    /// into a waiting entry).
    draft_present: bool,
    /// Last draft text shared with the store (set when this composer saves or
    /// applies the store), used to extract only newly committed text when an
    /// IME composition ends after another pane updated the store.
    last_shared_text: String,
    /// Byte start and trailing byte count of the active IME marked range while
    /// composing, used to extract only the committed span when composition ends.
    composition_span: Option<(usize, usize)>,
    /// Exact text pushed by `set_value` during draft hydration so the deferred
    /// `NameEvent::Changed` it emits does not count as a new user edit.
    restored_text: Option<String>,
    /// Original `(revision_id, label)` the current draft was written against.
    draft_revision: Option<(Option<String>, String)>,
    /// Basename-only labels of images dropped across a prior restart, retained
    /// through subsequent text edits until the draft is sent or cleared.
    restored_dropped_images: Vec<String>,
    /// Notice naming attached images dropped across restart.
    dropped_images_notice: Option<String>,
    /// True when the current draft was edited from an uncertain prior attempt.
    prior_may_have_arrived: bool,
    _poll: Option<Task<()>>,
    /// The interval that timer last went by ([`Self::keep_pace`]).
    pace: Option<Duration>,
    /// Core's word that a conversation changed, once this one is first read.
    news: Option<(Entity<news::News>, Subscription)>,
    _input: Subscription,
    _paste: Subscription,
    _viewer_blur: Subscription,
    _release: Subscription,
    _sends: Subscription,
    _drafts: Subscription,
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
    /// Every entry held, oldest first.
    fn entries(&self) -> impl DoubleEndedIterator<Item = &stored::Entry> {
        self.earlier
            .iter()
            .chain(self.page.iter().flat_map(|page| &page.entries))
    }

    /// The entry at `at` among [`Self::entries`].
    fn entry_at(&self, at: usize) -> Option<&stored::Entry> {
        match at.checked_sub(self.earlier.len()) {
            Some(at) => self.page.as_ref()?.entries.get(at),
            None => self.earlier.get(at),
        }
    }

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

    /// Whether anyone but the person wrote past the divider: the New line
    /// shows.
    fn has_unseen(&self) -> bool {
        self.divider.is_some_and(|divider| {
            self.earlier
                .iter()
                .chain(self.page.iter().flat_map(|page| &page.entries))
                .any(|entry| entry.id > divider && !matches!(entry.author, stored::Author::Owner))
        })
    }

    fn entry_key(&self, entry: u64) -> EntryKey {
        let (origin, kind, id) = self.bound.thread();
        (super::seen::origin_key(&origin), kind, id, entry)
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
    /// The request to send for `entry`, and whether an earlier attempt with it
    /// may have reached Core. `outstanding` is the one any pane still waits on;
    /// without it, this pane's own was settled in another.
    fn begin(
        states: &mut HashMap<u64, Self>,
        entry: u64,
        outstanding: Option<String>,
    ) -> Option<(String, bool)> {
        if let Some(Self::Asking | Self::Queued(_)) = states.get(&entry) {
            return None;
        }
        let request = match outstanding {
            Some(request) => (request, true),
            None => (uuid::Uuid::now_v7().simple().to_string(), false),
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
        let refusal = match target.redeliver(entry, &request, previously_unconfirmed) {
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

/// A stored entry on its origin: the same one in every pane that shows it.
type EntryKey = (String, Kind, String, u64);

/// One request for a redelivery, and what its attempts from all panes came to.
struct OpenRedelivery {
    request: String,
    /// When it was first sent.
    since: std::time::Instant,
    /// The attempts still without a reply.
    waiting: usize,
    /// Whether the reply to one was lost.
    lost: bool,
}

thread_local! {
    /// The request of each redelivery without a confirmed answer, so a retry
    /// from any pane repeats it.
    static REDELIVERIES: RefCell<HashMap<EntryKey, OpenRedelivery>> = RefCell::default();
    /// The documents whose conversation panel was last left open, by origin.
    static PANELS: RefCell<std::collections::HashSet<String>> = RefCell::default();
}

/// Record an attempt with `request` as begun.
fn open_redelivery(key: &EntryKey, request: &str) {
    REDELIVERIES.with_borrow_mut(|open| {
        let redelivery = open.entry(key.clone()).or_insert_with(|| OpenRedelivery {
            request: request.to_owned(),
            since: std::time::Instant::now(),
            waiting: 0,
            lost: false,
        });
        redelivery.waiting += 1;
    });
}

/// Record that an attempt with `request` ended as `state`, and forget the
/// request once that settles it, unless a newer one took its place. A refusal
/// settles only its own attempt; Core's conflict over a `repeated` request
/// comes back as a note and settles it.
fn close_redelivery(key: &EntryKey, request: &str, repeated: bool, state: &Redelivery) {
    REDELIVERIES.with_borrow_mut(|open| {
        let Some(redelivery) = open.get_mut(key).filter(|open| open.request == request) else {
            return;
        };
        redelivery.waiting = redelivery.waiting.saturating_sub(1);
        redelivery.lost |= matches!(state, Redelivery::Unconfirmed { refusal: None, .. });
        let settled = match state {
            Redelivery::Queued(_) => true,
            Redelivery::Note(_) if repeated => true,
            _ => redelivery.waiting == 0 && !redelivery.lost,
        };
        if settled {
            open.remove(key);
        }
    });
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
const OWN_LINES: usize = 4;
/// How many characters fit one of those lines in the narrowest card.
const OWN_LINE_CHARS: usize = 43;

/// Why a message that was not sent stays where it is.
const NEWER_DRAFT: &str =
    "A newer draft already exists; clear or send it before editing this message.";

/// How often the shown conversation is read: often while open, for its
/// replies, and slowly while closed, for its button's count, or while Core
/// announces its changes.
const OPEN_POLL: Duration = Duration::from_secs(5);
const CLOSED_POLL: Duration = Duration::from_secs(25);

fn stored_spinner_id(entry_id: u64, occurrence: usize) -> SharedString {
    if occurrence == 0 {
        SharedString::from(format!("sending-stored-{entry_id}"))
    } else {
        SharedString::from(format!("sending-stored-{entry_id}-{occurrence}"))
    }
}

fn poll_interval(
    shown: bool,
    open: bool,
    supported: Option<bool>,
    announced: bool,
) -> Option<Duration> {
    if !shown || supported == Some(false) {
        return None;
    }
    Some(if open && !announced {
        OPEN_POLL
    } else {
        CLOSED_POLL
    })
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
        let mut conversation = Self::create(window, cx);
        conversation.agents = agents;
        conversation.visible = visible;
        conversation.agent = item.author.clone();
        conversation.anchor = Some(match item.content {
            ReportContent::Document(_) => format!("rev #{}", item.id),
            _ => format!("#{}", item.id),
        });
        let origin = connection.identity().clone();
        let draft_key = match item.conversation() {
            Some((kind, id)) => DraftKey::Discussion(DiscussionKey::Artifact { kind, id }),
            None => DraftKey::Discussion(DiscussionKey::ResponseRecord {
                id: item.id,
                created_at: item.created_at.clone(),
            }),
        };
        let draft_binding = DraftBinding {
            store: origin.profile_id.clone(),
            origin: origin.clone(),
            key: draft_key,
            revision_id: Some(item.id.to_string()),
            revision_label: conversation.anchor.clone(),
        };
        let feedback =
            feedback::Client::new(connection.clone(), connection.identity(), item.clone())
                .expect("original record binding");
        if let Some((kind, id)) = item.conversation() {
            // Every revision of a document, in any pane, opens as its
            // panel was last left: see `follow_panel`.
            if kind == Kind::Document {
                conversation.document = Some(document_key(connection.identity(), &id));
            }
            let bound = match stored::Client::new(connection, &origin, kind, id) {
                Ok(client) => client,
                Err(error) => {
                    conversation.read_error = Some(error);
                    conversation.blocked = true;
                    conversation.attach_draft_binding(draft_binding, cx);
                    return conversation;
                }
            };
            conversation.stored = Some(Stored::new(bound, kind));
            conversation.start_polling(cx);
        }
        conversation.record = Some((item, feedback));
        conversation.surface = Some(surface);
        conversation.attach_draft_binding(draft_binding, cx);
        conversation
    }

    /// Open the discussion named by an explicit recorded link.
    pub fn about_reference(
        target: ReferenceTarget,
        visible: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::about_reference_with_revision(target, None, None, visible, window, cx)
    }

    fn about_reference_with_revision(
        target: ReferenceTarget,
        revision_id: Option<String>,
        revision_label: Option<String>,
        visible: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut conversation = Self::create(window, cx);
        conversation.visible = visible;
        conversation.open = true;
        conversation.anchor = Some(format!("{} {}", target.kind.name(), target.id));
        conversation.shows_places = false;
        if target.kind == Kind::Video {
            // No video stands anywhere here, but the draft may point at a moment.
            conversation.video = Some(video::About::new(Box::new(|_| None)));
        }
        let origin = target.connection.identity().clone();
        let draft_binding = DraftBinding {
            store: drafts::store_of(&origin.profile_id, target.kind),
            origin,
            key: DraftKey::Discussion(DiscussionKey::Artifact {
                kind: target.kind,
                id: target.id.clone(),
            }),
            revision_id,
            revision_label: revision_label.or_else(|| conversation.anchor.clone()),
        };
        let bound = match target.bound_client() {
            Ok(client) => client,
            Err(error) => {
                conversation.read_error = Some(error);
                conversation.blocked = true;
                conversation.attach_draft_binding(draft_binding, cx);
                return conversation;
            }
        };
        conversation.stored = Some(Stored::new(bound, target.kind));
        conversation.start_polling(cx);
        conversation.attach_draft_binding(draft_binding, cx);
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
        let mut conversation = Self::create(window, cx);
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
        let origin = target.connection.identity().clone();
        let draft_binding = DraftBinding {
            store: origin.profile_id.clone(),
            origin,
            key: DraftKey::Discussion(DiscussionKey::Artifact {
                kind: Kind::Interaction,
                id: item.id.clone(),
            }),
            revision_id: Some(item.id.clone()),
            revision_label: conversation.anchor.clone(),
        };
        let bound = match target.bound_client() {
            Ok(client) => client,
            Err(error) => {
                conversation.read_error = Some(error);
                conversation.blocked = true;
                conversation.attach_draft_binding(draft_binding, cx);
                return conversation;
            }
        };
        conversation.stored = Some(Stored::new(bound, Kind::Interaction));
        conversation.start_polling(cx);
        conversation.attach_draft_binding(draft_binding, cx);
        conversation
    }

    fn start_polling(&mut self, cx: &mut Context<Self>) {
        self.pace = self.poll_interval(cx);
        if self.pace.is_none() {
            self._poll = None;
            return;
        }
        self.follow_news(cx);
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
        self.has_draft(cx)
            || !self.draft_images.is_empty()
            || self.loading_images > 0
            || !self.disposable()
    }

    /// Whether its text is a draft. A hidden conversation keeps the one that
    /// another view sent or cleared since, until it shows again.
    fn has_draft(&self, cx: &App) -> bool {
        let field = self.field.read(cx);
        let kept = self.draft_binding.as_ref().is_none_or(|binding| {
            field.composing()
                || drafts::draft_state(&binding.store, &binding.key).1
                || !self.draft_present
        });
        kept && !self.draft(cx).is_empty()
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
        if self.is_choice_gone() {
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

    /// Record an open covering panel's outer bounds into `slot` when a
    /// document pane is too narrow to keep `conversation_page_min` beside it.
    pub(super) fn with_document_cover(
        mut self,
        slot: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    ) -> Self {
        self.cover = Some(slot);
        self
    }

    /// Open in a pane this wide, which its reader measures: known in the first frame, also
    /// of a conversation that is made to be opened at once.
    pub(super) fn in_pane(mut self, pane: super::listing::Width) -> Self {
        self.pane = pane;
        self
    }

    /// Minimum width a document page keeps beside this panel, or `None` for
    /// readers that always lay out side by side (such as Sheets).
    pub(super) fn page_min(&self) -> Option<f32> {
        self.cover
            .is_some()
            .then(|| crate::desktop::design::tokens().size.conversation_page_min)
    }

    /// Whether this conversation covers its pane instead of sitting beside the
    /// page: true once measured and narrower than `conversation_width + page_min`.
    pub(super) fn covers(&self) -> bool {
        let pane = self.pane.get();
        self.page_min().is_some_and(|min| {
            pane > 0.0 && pane < crate::desktop::design::tokens().size.conversation_width + min
        })
    }

    /// A conversation bound to no record yet, in a pane that can be seen
    /// while `visible`.
    pub fn unbound(visible: Rc<Cell<bool>>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut conversation = Self::create(window, cx);
        conversation.visible = visible;
        conversation
    }

    /// A workbook's conversation, the one Core keeps. Every Core this app
    /// accepts keeps one, so nothing is sent until Core has answered for it.
    pub fn about_sheet(
        agents: crate::desktop::agent_status::LiveAgents,
        connection: Connection,
        sheet: String,
        visible: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::kept(agents, connection, Kind::Sheet, sheet, visible, window, cx)
    }

    /// A video's conversation, the one Core keeps over all its versions. Each Core that
    /// has videos keeps them. In any pane it opens as its panel was last left. `now` says
    /// where the video stands as somebody begins to write.
    pub fn about_video(
        agents: crate::desktop::agent_status::LiveAgents,
        connection: Connection,
        video: String,
        now: video::Now,
        visible: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let key = document_key(connection.identity(), &video);
        let kind = Kind::Video;
        let mut conversation = Self::kept(agents, connection, kind, video, visible, window, cx);
        conversation.document = Some(key);
        conversation.video = Some(video::About::new(now));
        conversation
    }

    fn kept(
        agents: crate::desktop::agent_status::LiveAgents,
        connection: Connection,
        kind: Kind,
        id: String,
        visible: Rc<Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut conversation = Self::unbound(visible, window, cx);
        conversation.agents = agents;
        let origin = connection.identity().clone();
        if let Ok(bound) = stored::Client::new(connection, &origin, kind, id) {
            conversation.stored = Some(Stored::new(bound, kind));
        }
        conversation
    }

    fn create(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| NameField::chat(window, cx));
        let input = cx.subscribe_in(
            &field,
            window,
            |conversation, _, event, window, cx| match event {
                NameEvent::Save => conversation.send(cx),
                NameEvent::Cancel => conversation.escape(window, cx),
                NameEvent::Changed(value) => {
                    let marked = conversation.field.read(cx).marked_range();
                    let ended_composition = if let Some(marked) = marked {
                        conversation.composition_span =
                            Some((marked.start, value.len().saturating_sub(marked.end)));
                        None
                    } else {
                        conversation.composition_span.take()
                    };
                    if conversation.restored_text.as_deref() == Some(value.as_str()) {
                        conversation.restored_text = None;
                    } else {
                        conversation.restored_text = None;
                        if conversation.presented_draft.1 && !value.trim().is_empty() {
                            conversation.begin_writing(cx);
                        }
                        if conversation.composition_span.is_some() {
                            // Uncommitted IME text stays local to this composer.
                        } else if let Some(span) = ended_composition {
                            conversation.finish_composition(value, span, cx);
                        } else {
                            conversation.persist_draft(cx);
                        }
                    }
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
        // Release waiting entries this pane still owns when the entity drops,
        // including when its window closes (where `on_release_in` is dropped).
        cx.on_release(|conversation, cx| conversation.release_waiting(cx))
            .detach();
        // Another view's images done going up may let this one send.
        let sends = cx.observe_global::<ImageSends>(|conversation, cx| conversation.redraw(cx));
        // Another view on the same document changed or sent its shared draft.
        let drafts = cx.observe_global::<drafts::Changed>(|conversation, cx| {
            conversation.sync_shown(cx);
        });
        Self {
            fills: false,
            agents: crate::desktop::agent_status::LiveAgents::default(),
            record: None,
            agent: String::new(),
            anchor: None,
            fixed_anchor: None,
            place: None,
            code: None,
            video: None,
            shows_places: true,
            blocked: false,
            field,
            surface: None,
            open: false,
            document: None,
            toggle_requested: false,
            messages: Vec::new(),
            thread: thread::Thread::new(),
            default_return_focus: None,
            return_focus: None,
            stored: None,
            active: false,
            recipient: None,
            missing_recipient: None,
            candidates: Vec::new(),
            interaction_roles: HashMap::new(),
            read_error: None,
            images_refused: false,
            earlier_error: None,
            visible: Rc::new(Cell::new(true)),
            bounds: Rc::new(Cell::new(None)),
            resizing: None,
            pane: super::listing::Width::default(),
            cover: None,
            reveal_new: true,
            copied: None,
            expanded: std::collections::HashSet::new(),
            parsed_bodies: RefCell::default(),
            selection: RefCell::default(),
            thread_focus: cx.focus_handle(),
            chooser_focus: cx.focus_handle(),
            clock: super::Clock::default(),
            painted: None,
            tall: false,
            presented_draft: (true, true, false),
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
            draft_binding: None,
            draft_edit_gen: 0,
            draft_present: false,
            last_shared_text: String::new(),
            composition_span: None,
            restored_text: None,
            draft_revision: None,
            restored_dropped_images: Vec::new(),
            dropped_images_notice: None,
            prior_may_have_arrived: false,
            _poll: None,
            pace: None,
            news: None,
            _input: input,
            _paste: paste,
            _viewer_blur: viewer_blur,
            _release: release,
            _sends: sends,
            _drafts: drafts,
        }
    }

    /// Who receives messages, what they point at, and whether input is held.
    pub fn set_context(
        &mut self,
        agent: String,
        place: Option<stored::Anchor>,
        blocked: bool,
        cx: &mut Context<Self>,
    ) {
        if self.agent != agent || self.place != place || self.blocked != blocked {
            self.agent = agent;
            self.anchor = place.as_ref().and_then(|place| place.label.clone());
            self.place = place;
            self.hold(blocked, true, cx);
        }
    }

    /// Why a message can't point at what is selected: more cells than Core
    /// keeps with one.
    pub(super) fn place_note(&self) -> Option<String> {
        let sheet = self.place.as_ref()?.sheet.as_ref()?;
        let most = stored::CELLS_PER_MESSAGE;
        (sheet.row_ids.len().saturating_mul(sheet.column_ids.len()) > most)
            .then(|| format!("A message can point at {most} cells."))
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

    /// A message Core refused, waiting to be retried or discarded.
    #[cfg(test)]
    pub(super) fn add_not_sent_for_test(&mut self, text: &str) {
        self.messages.push(Message::local(
            "not-sent".into(),
            Some(Via::Stored),
            text.into(),
            None,
            0.0,
            Delivery::NotSent("Refused.".into()),
        ));
    }

    #[cfg(test)]
    pub(super) fn agents_for_test(&self) -> &crate::desktop::agent_status::LiveAgents {
        &self.agents
    }

    /// Whether Core keeps this conversation, once it answered, and the text
    /// of each stored message in its newest page.
    #[cfg(test)]
    pub(super) fn stored_for_test(&self) -> (Option<bool>, Vec<String>) {
        let Some(stored) = &self.stored else {
            return (None, Vec::new());
        };
        let texts = stored
            .page
            .iter()
            .flat_map(|page| &page.entries)
            .filter_map(|entry| match &entry.body {
                stored::Body::Message { text, .. } => Some(text.clone()),
                stored::Body::Revision { .. } => None,
            })
            .collect();
        (stored.supported, texts)
    }

    /// Bind an owner-delivered conversation (such as Sheets) to its stable
    /// artifact key and restore any persisted draft without overwriting an
    /// already-loaded in-memory draft.
    pub fn bind_owner_draft(
        &mut self,
        origin: Identity,
        kind: Kind,
        id: String,
        revision_id: Option<String>,
        revision_label: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let store = drafts::store_of(&origin.profile_id, kind);
        let same_key = self.draft_binding.as_ref().is_some_and(|existing| {
            existing.store == store
                && existing.key
                    == DraftKey::Discussion(DiscussionKey::Artifact {
                        kind,
                        id: id.clone(),
                    })
        });
        let binding = DraftBinding {
            store,
            origin,
            key: DraftKey::Discussion(DiscussionKey::Artifact { kind, id }),
            revision_id,
            revision_label,
        };
        if same_key {
            self.draft_binding = Some(binding);
            return;
        }
        self.attach_draft_binding(binding, cx);
    }

    /// Restore an uncertain owner-delivered message (Sheets) into the local
    /// thread if not already present, returning its message index.
    #[allow(clippy::too_many_arguments)]
    pub fn restore_owner_uncertain(
        &mut self,
        request_id: String,
        origin: Origin,
        observed_revision_id: String,
        observed_revision_label: String,
        text: String,
        anchor_label: Option<String>,
        replay_conflicted: bool,
        cx: &mut Context<Self>,
    ) -> usize {
        if let Some(existing) = self
            .messages
            .iter()
            .position(|m| m.request_id == request_id)
        {
            return existing;
        }
        let at = drafts::request_id_timestamp_ms(&request_id).map_or(0.0, |ms| ms as f64 / 1000.0);
        let mut msg = Message::local(
            request_id,
            Some(Via::Owner),
            text,
            anchor_label.or_else(|| Some(observed_revision_label.clone())),
            at,
            Delivery::Unconfirmed("May have been sent before the app closed.".into()),
        );
        msg.stored_anchor = Some(stored::Anchor {
            revision_id: Some(observed_revision_id),
            label: Some(observed_revision_label),
            ..stored::Anchor::default()
        });
        msg.was_uncertain = true;
        msg.replay_conflicted = replay_conflicted;
        msg.origin = Some(origin);
        self.messages.push(msg);
        cx.notify();
        self.messages.len() - 1
    }

    fn release_waiting(&mut self, cx: &mut App) {
        let Some(binding) = &self.draft_binding else {
            return;
        };
        let ids: Vec<String> = self
            .messages
            .iter()
            .filter(|m| m.waiting_entry && !m.waiting_worker_active())
            .map(|m| m.request_id.clone())
            .collect();
        if !ids.is_empty() {
            drafts::release_waiting(&binding.store, &binding.key, &ids, cx);
        }
    }

    fn attach_draft_binding(&mut self, binding: DraftBinding, cx: &mut Context<Self>) {
        self.draft_binding = Some(binding);
        self.restore_draft(cx);
    }

    fn restore_draft(&mut self, cx: &mut Context<Self>) {
        let Some(binding) = self.draft_binding.clone() else {
            return;
        };
        let record = drafts::get(&binding.store, &binding.key);
        self.apply_store_draft(record.as_ref(), cx);
        if let Some(outgoing) = record.and_then(|record| record.outgoing)
            && self.show_outgoing(outgoing, "May have been sent before the app closed.")
        {
            self.presented_draft = self.draft_state(cx);
        }
        self.restore_waiting(cx);
    }

    /// Give `outgoing`, the shared record of what was last sent from this
    /// discussion, a row when it was refused or not confirmed, as `unconfirmed`
    /// says then, and has none here. Whether it got one.
    fn show_outgoing(&mut self, outgoing: Outgoing, unconfirmed: &str) -> bool {
        let settled = outgoing.was_uncertain || outgoing.refused_reason.is_some();
        if !settled
            || self.messages.iter().any(|m| {
                m.delivery != Delivery::Moved
                    && (m.request_id == outgoing.request_id
                        || m.persisted_refused_id.as_deref() == Some(outgoing.request_id.as_str()))
            })
        {
            return false;
        }
        let at = drafts::request_id_timestamp_ms(&outgoing.request_id)
            .map_or(0.0, |ms| ms as f64 / 1000.0);
        let (msg_request_id, delivery, was_uncertain, persisted_refused_id) =
            match outgoing.refused_reason {
                Some(reason) => (
                    uuid::Uuid::now_v7().simple().to_string(),
                    Delivery::NotSent(reason),
                    false,
                    Some(outgoing.request_id),
                ),
                None => (
                    outgoing.request_id,
                    Delivery::Unconfirmed(unconfirmed.into()),
                    true,
                    None,
                ),
            };
        match outgoing.payload {
            OutgoingPayload::StoredConversation {
                text,
                recipient,
                anchor,
                anchor_label,
                attachments,
                uploaded_image_labels,
                dropped_images,
                ..
            } => {
                let mut msg = Message::local(
                    msg_request_id,
                    Some(Via::Stored),
                    text,
                    anchor_label,
                    at,
                    delivery,
                );
                msg.recipient = recipient;
                msg.stored_anchor = anchor;
                msg.restored_attachments = attachments;
                msg.uploaded_image_labels = uploaded_image_labels;
                msg.dropped_images = dropped_images;
                msg.was_uncertain = was_uncertain;
                msg.replay_conflicted = outgoing.replay_conflicted;
                msg.follows_record = true;
                msg.persisted_refused_id = persisted_refused_id;
                msg.origin = Some(outgoing.origin);
                self.messages.push(msg);
            }
            OutgoingPayload::FeedbackFallback {
                item_id,
                is_document,
                author_id,
                target_session,
                message,
                text,
                anchor_label,
            } => {
                let mut msg = Message::local(
                    msg_request_id,
                    Some(Via::Feedback),
                    text,
                    anchor_label.clone(),
                    at,
                    delivery,
                );
                msg.stored_anchor = Some(stored::Anchor {
                    revision_id: Some(item_id.to_string()),
                    label: anchor_label.or_else(|| Some(format!("rev #{item_id}"))),
                    ..stored::Anchor::default()
                });
                msg.was_uncertain = was_uncertain;
                msg.replay_conflicted = outgoing.replay_conflicted;
                msg.follows_record = true;
                msg.persisted_refused_id = persisted_refused_id;
                msg.origin = Some(outgoing.origin);
                msg.feedback_expected_target = Some(target_session);
                msg.feedback_expected_body = Some(message);
                msg.feedback_item = Some((item_id, is_document, author_id));
                self.messages.push(msg);
            }
            OutgoingPayload::SheetFeedback {
                observed_revision_id,
                text,
                anchor_label,
                ..
            } if persisted_refused_id.is_some() => {
                let mut msg = Message::local(
                    msg_request_id,
                    Some(Via::Owner),
                    text,
                    anchor_label,
                    at,
                    delivery,
                );
                msg.stored_anchor = Some(stored::Anchor {
                    revision_id: Some(observed_revision_id),
                    ..stored::Anchor::default()
                });
                msg.persisted_refused_id = persisted_refused_id;
                msg.origin = Some(outgoing.origin);
                self.messages.push(msg);
            }
            _ => return false,
        }
        true
    }

    /// Bring the rows of what was sent in line with its shared record, which
    /// other panes on this discussion settle too. One that a pane closed before
    /// it was refused has a row in none, and holds back the next message. One
    /// that was sent again, edited or discarded elsewhere is no longer this
    /// pane's to send. Whether a row came or went.
    fn sync_outgoing(&mut self, binding: &DraftBinding, cx: &mut Context<Self>) -> bool {
        // One on its way from here settles its own row.
        if self
            .messages
            .iter()
            .any(|message| message.delivery == Delivery::Sending && message.via.is_some())
        {
            return false;
        }
        let record = drafts::get(&binding.store, &binding.key);
        let outgoing = record.and_then(|record| record.outgoing);
        // Under one ID it can be refused, sent again and then unconfirmed.
        let held = outgoing
            .as_ref()
            .map(|outgoing| (&*outgoing.request_id, outgoing.refused_reason.is_some()));
        let mut gone = Vec::new();
        for (index, message) in self.messages.iter().enumerate() {
            let of = match message.delivery {
                Delivery::NotSent(_) => {
                    message.persisted_refused_id.as_deref().map(|id| (id, true))
                }
                Delivery::Unconfirmed(_) if message.follows_record => {
                    Some((&*message.request_id, false))
                }
                _ => None,
            };
            if of.is_some() && of != held {
                gone.push(index);
            }
        }
        for &index in &gone {
            self.take_row(index);
        }
        let came = outgoing.is_some_and(|outgoing| {
            self.show_outgoing(outgoing, "Agent Interface Core did not confirm it.")
        });
        let changed = came || !gone.is_empty();
        if changed {
            self.presented_draft = self.draft_state(cx);
        }
        changed
    }

    /// Take message `index` out of the thread; its place in the list stays.
    fn take_row(&mut self, index: usize) {
        self.messages[index].delivery = Delivery::Moved;
        self.drop_message_images(index);
        self.parsed_bodies
            .borrow_mut()
            .remove(&BodyKey::Local(index));
    }

    /// Restore any waiting entries for this discussion not owned by a living
    /// pane as `NotSent` rows, claiming living-pane ownership under one lock so
    /// a waiting row stands in one living pane at a time, keeping their request
    /// IDs and without doubling rows already present in `self.messages`.
    fn restore_waiting(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(binding) = self.draft_binding.clone() else {
            return false;
        };
        let entries = drafts::take_waiting(&binding.store, &binding.key);
        let mut added = false;
        for (request_id, record) in entries {
            let Some(outgoing) = record.outgoing else {
                continue;
            };
            if self.messages.iter().any(|m| {
                m.request_id == request_id
                    || m.persisted_refused_id.as_deref() == Some(request_id.as_str())
            }) {
                continue;
            }
            let at =
                drafts::request_id_timestamp_ms(&request_id).map_or(0.0, |ms| ms as f64 / 1000.0);
            let reason = drafts::WAITING_NOT_SENT_REASON.to_owned();
            match outgoing.payload {
                OutgoingPayload::StoredConversation {
                    text,
                    recipient,
                    anchor,
                    anchor_label,
                    dropped_images,
                    ..
                } => {
                    let mut msg = Message::local(
                        request_id,
                        None,
                        text,
                        anchor_label,
                        at,
                        Delivery::NotSent(reason),
                    );
                    msg.recipient = recipient;
                    msg.stored_anchor = anchor;
                    msg.dropped_images = dropped_images;
                    msg.waiting_entry = true;
                    msg.prior_may_have_arrived = record.prior_may_have_arrived;
                    msg.origin = Some(outgoing.origin);
                    self.messages.push(msg);
                    added = true;
                }
                OutgoingPayload::FeedbackFallback {
                    item_id,
                    text,
                    anchor_label,
                    ..
                } => {
                    let mut msg = Message::local(
                        request_id,
                        None,
                        text,
                        anchor_label.clone(),
                        at,
                        Delivery::NotSent(reason),
                    );
                    msg.stored_anchor = Some(stored::Anchor {
                        revision_id: Some(item_id.to_string()),
                        label: anchor_label.or_else(|| Some(format!("#{item_id}"))),
                        ..stored::Anchor::default()
                    });
                    msg.waiting_entry = true;
                    msg.prior_may_have_arrived = record.prior_may_have_arrived;
                    msg.origin = Some(outgoing.origin);
                    self.messages.push(msg);
                    added = true;
                }
                _ => {}
            }
        }
        if added {
            self.presented_draft = self.draft_state(cx);
        }
        added
    }

    /// Choose again whom a kept text was written to, saved as the agent's
    /// name or ID. One who can't be chosen any more leaves the choice open.
    fn restore_recipient(&mut self, saved: Option<String>) {
        let Some(saved) = saved else {
            return;
        };
        if self.code.is_some() {
            (self.recipient, self.missing_recipient) = (Some(saved), None);
            self.settle_recipient();
            return;
        }
        let interaction = self
            .stored
            .as_ref()
            .is_some_and(|s| s.kind == Kind::Interaction);
        self.recipient = if self.candidates.is_empty() && !interaction {
            Some(saved.clone())
        } else {
            self.candidates
                .iter()
                .find(|name| {
                    **name == saved
                        || self
                            .interaction_roles
                            .get(*name)
                            .is_some_and(|(id, _)| *id == saved)
                })
                .cloned()
        };
        self.missing_recipient = self.recipient.is_none().then_some(saved);
    }

    /// The chosen agent as it is saved and sent: its ID where one is known. One
    /// who can't be chosen any more stays named, so nobody else takes its place.
    fn saved_recipient(&self) -> Option<String> {
        match &self.recipient {
            Some(name) => Some(self.recipient_id(name)),
            None => self.missing_recipient.clone(),
        }
    }

    fn recipient_id(&self, name: &str) -> String {
        self.interaction_roles
            .get(name)
            .map_or_else(|| name.to_owned(), |(id, _)| id.clone())
    }

    /// The chosen agent as a message names it. One about code goes to whom the
    /// person chose though somebody is responsible; else that one is not named.
    fn addressee(&self) -> Option<String> {
        self.recipient
            .as_deref()
            .filter(|_| self.code.is_some() || self.needs_recipient())
            .map(|name| self.recipient_id(name))
    }

    /// Ask the agent `name`, as the person chose.
    fn choose(&mut self, name: &str, cx: &mut Context<Self>) {
        self.recipient = Some(self.choice(name));
        self.missing_recipient = None;
        self.persist_draft_metadata(cx);
        cx.notify();
    }

    fn persisted_dropped_images(&self) -> Vec<String> {
        let mut labels = self.restored_dropped_images.clone();
        for picked in &self.draft_images {
            labels.push(picked.label.clone());
        }
        labels
    }

    fn build_draft_data(&mut self, binding: &DraftBinding, text: String) -> DraftData {
        // Code has no revisions: its place stands for itself.
        if self.draft_revision.is_none() && self.code.is_none() {
            let label = binding
                .revision_label
                .clone()
                .or_else(|| self.anchor.clone())
                .or_else(|| binding.revision_id.clone());
            if let Some(label) = label {
                self.draft_revision = Some((binding.revision_id.clone(), label));
            }
        }
        let (revision_id, revision_label) = match &self.draft_revision {
            Some((id, label)) => (id.clone(), Some(label.clone())),
            None => (binding.revision_id.clone(), binding.revision_label.clone()),
        };
        DraftData::Discussion {
            text,
            revision_id,
            revision_label,
            recipient: self.saved_recipient(),
            dropped_images: self.persisted_dropped_images(),
            place: self.place_to_keep(self.moment().or(self.place.as_ref())),
        }
    }

    /// Apply `record`'s draft metadata, original revision, recipient, and
    /// dropped-image notices without touching the composer text field. Subtracts
    /// live local image labels (counting duplicates) so attached images held by
    /// this composer are not shown as missing or doubled on the next edit.
    fn apply_store_draft_metadata(&mut self, record: Option<&drafts::Record>) {
        self.composition_span = None;
        let (edit_gen, prior_may_have_arrived, draft) = match record {
            Some(record) => (
                record.edit_gen,
                record.prior_may_have_arrived,
                record.draft.as_ref(),
            ),
            None => (0, false, None),
        };
        self.draft_edit_gen = edit_gen;
        self.prior_may_have_arrived = prior_may_have_arrived;
        match draft {
            Some(DraftData::Discussion {
                text,
                revision_id,
                revision_label,
                recipient,
                dropped_images,
                place,
            }) => {
                self.draft_present = true;
                self.last_shared_text = text.clone();
                if recipient.is_some() {
                    self.restore_recipient(recipient.clone());
                } else {
                    self.missing_recipient = None;
                }
                self.draft_revision = revision_label
                    .clone()
                    .or_else(|| revision_id.clone())
                    .map(|label| (revision_id.clone(), label));
                self.put_place(place.as_deref().cloned());
                let mut local_counts: HashMap<&str, usize> = HashMap::new();
                for picked in &self.draft_images {
                    *local_counts.entry(picked.label.as_str()).or_default() += 1;
                }
                self.restored_dropped_images = dropped_images
                    .iter()
                    .filter(|label| {
                        if let Some(count) = local_counts.get_mut(label.as_str())
                            && *count > 0
                        {
                            *count -= 1;
                            false
                        } else {
                            true
                        }
                    })
                    .cloned()
                    .collect();
                self.dropped_images_notice =
                    drafts::dropped_images_notice(&self.restored_dropped_images);
            }
            _ => {
                self.draft_present = false;
                self.last_shared_text.clear();
                self.draft_revision = None;
                self.put_place(None);
                self.missing_recipient = None;
                self.restored_dropped_images.clear();
                self.dropped_images_notice = None;
            }
        }
    }

    /// Apply `record`'s draft text, original revision, recipient, and notices
    /// to this composer. Keeps local attached images and never moves focus or
    /// opens a closed chat.
    fn apply_store_draft(&mut self, record: Option<&drafts::Record>, cx: &mut Context<Self>) {
        self.apply_store_draft_metadata(record);
        let text = self.last_shared_text.clone();
        if self.draft(cx) != text.as_str() {
            if text.is_empty() {
                self.restored_text = None;
                self.field.update(cx, |field, cx| field.clear(cx));
            } else {
                self.restored_text = Some(text.clone());
                self.field
                    .update(cx, |field, cx| field.set_value(&text, cx));
            }
        }
        self.presented_draft = self.draft_state(cx);
    }

    /// Bring this composer in line with the shared draft store when another
    /// pane or revision edited, cleared, sent, or released a waiting message,
    /// and the rows with what became of the last one. Keeps local attached
    /// images and defers replacement while an IME is composing.
    pub(super) fn sync_draft(&mut self, cx: &mut Context<Self>) {
        let Some(binding) = self.draft_binding.clone() else {
            return;
        };
        let settled = self.sync_outgoing(&binding, cx);
        let rows = self.restore_waiting(cx) || settled;
        if drafts::draft_state_matches(
            &binding.store,
            &binding.key,
            self.draft_edit_gen,
            self.draft_present,
        ) {
            if rows {
                self.redraw(cx);
            }
            return;
        }
        if self.field.read(cx).composing() {
            if rows {
                self.redraw(cx);
            }
            return;
        }
        let record = drafts::get(&binding.store, &binding.key);
        self.apply_store_draft(record.as_ref(), cx);
        self.redraw(cx);
    }

    /// [`Self::sync_draft`] while the person can see it; it is done again when
    /// it shows.
    fn sync_shown(&mut self, cx: &mut Context<Self>) {
        if self.shown() {
            self.sync_draft(cx);
        }
    }

    /// Reconcile the composer when an IME composition ends: if the store did
    /// not change, save normally; otherwise take the store's draft when nothing
    /// changed in the field, keep the field in place when only non-text
    /// metadata changed in the store, or append the composed span onto the
    /// store's latest text.
    fn finish_composition(
        &mut self,
        value: &str,
        (start, trailing): (usize, usize),
        cx: &mut Context<Self>,
    ) {
        let Some(binding) = self.draft_binding.clone() else {
            return;
        };
        if drafts::draft_state_matches(
            &binding.store,
            &binding.key,
            self.draft_edit_gen,
            self.draft_present,
        ) {
            self.persist_draft(cx);
            return;
        }
        let record = drafts::get(&binding.store, &binding.key);
        if value == self.last_shared_text {
            self.apply_store_draft(record.as_ref(), cx);
            if !self.draft_images.is_empty() {
                self.persist_draft_images(cx);
            }
            self.redraw(cx);
            return;
        }
        let store_text = match record.as_ref().and_then(|r| r.draft.as_ref()) {
            Some(DraftData::Discussion { text, .. }) => text.as_str(),
            _ => "",
        };
        if store_text == self.last_shared_text {
            self.apply_store_draft_metadata(record.as_ref());
            self.persist_draft(cx);
            self.presented_draft = self.draft_state(cx);
            self.redraw(cx);
            return;
        }
        let added = value
            .len()
            .checked_sub(trailing)
            .and_then(|end| value.get(start..end))
            .unwrap_or("")
            .to_owned();
        if added.is_empty() {
            self.apply_store_draft(record.as_ref(), cx);
            if !self.draft_images.is_empty() {
                self.persist_draft_images(cx);
            }
            self.redraw(cx);
            return;
        }
        self.apply_store_draft_metadata(record.as_ref());
        let mut combined = self.last_shared_text.clone();
        combined.push_str(&added);
        if self.draft(cx) != combined.as_str() {
            self.restored_text = Some(combined.clone());
            self.field
                .update(cx, |field, cx| field.set_value(&combined, cx));
        }
        self.persist_draft(cx);
        self.presented_draft = self.draft_state(cx);
        self.redraw(cx);
    }

    /// Clear local and persisted draft state when the composer becomes empty.
    fn clear_empty_draft(&mut self, binding: &DraftBinding, cx: &mut Context<Self>) {
        self.draft_revision = None;
        self.put_moment(None);
        self.restored_dropped_images.clear();
        self.dropped_images_notice = None;
        self.prior_may_have_arrived = false;
        let prev_gen = self.draft_edit_gen;
        let prev_present = self.draft_present;
        if let Some(edit_gen) =
            drafts::clear_draft_if_gen(&binding.store, &binding.key, prev_gen, cx)
        {
            self.draft_edit_gen = edit_gen;
            self.draft_present = false;
            self.last_shared_text.clear();
        } else if prev_present {
            self.sync_draft(cx);
        }
    }

    /// Persist a genuine text edit in the composer against the expected store
    /// state `(draft_edit_gen, draft_present)` so a stale view never overwrites
    /// a newer edit or resurrects a cleared draft.
    pub(super) fn persist_draft(&mut self, cx: &mut Context<Self>) {
        if self.field.read(cx).composing() {
            return;
        }
        let Some(binding) = self.draft_binding.clone() else {
            return;
        };
        let text = self.field.read(cx).value().to_owned();
        if text.trim().is_empty() && self.draft_images.is_empty() {
            self.clear_empty_draft(&binding, cx);
            return;
        }
        let prev_gen = self.draft_edit_gen;
        let prev_present = self.draft_present;
        let data = self.build_draft_data(&binding, text.clone());
        if let Some(edit_gen) = drafts::save_draft_if_state(
            &binding.store,
            &binding.key,
            prev_gen,
            prev_present,
            data,
            cx,
        ) {
            self.draft_edit_gen = edit_gen;
            self.draft_present = true;
            self.last_shared_text = text;
        } else {
            self.sync_draft(cx);
        }
    }

    /// Update draft recipient metadata only while this pane holds the active
    /// non-empty draft at `draft_edit_gen`. Never writes or clears on an empty
    /// chooser click.
    pub(super) fn persist_draft_metadata(&mut self, cx: &mut Context<Self>) {
        if self.field.read(cx).composing() {
            return;
        }
        let Some(binding) = self.draft_binding.clone() else {
            return;
        };
        let text = self.field.read(cx).value().to_owned();
        if text.trim().is_empty()
            && self.draft_images.is_empty()
            && self.restored_dropped_images.is_empty()
        {
            return;
        }
        let prev_gen = self.draft_edit_gen;
        let data = self.build_draft_data(&binding, text.clone());
        if let Some(edit_gen) =
            drafts::save_draft_if_state(&binding.store, &binding.key, prev_gen, true, data, cx)
        {
            self.draft_edit_gen = edit_gen;
            self.draft_present = true;
            self.last_shared_text = text;
        }
    }

    /// Persist image attachment additions/removals gated on `draft_edit_gen` so
    /// a stale pane never clears or overwrites another pane's newer draft.
    pub(super) fn persist_draft_images(&mut self, cx: &mut Context<Self>) {
        if self.field.read(cx).composing() {
            return;
        }
        let Some(binding) = self.draft_binding.clone() else {
            return;
        };
        if !drafts::draft_state_matches(
            &binding.store,
            &binding.key,
            self.draft_edit_gen,
            self.draft_present,
        ) {
            return;
        }
        let text = self.field.read(cx).value().to_owned();
        if text.trim().is_empty() && self.draft_images.is_empty() {
            self.clear_empty_draft(&binding, cx);
            return;
        }
        let prev_gen = self.draft_edit_gen;
        let prev_present = self.draft_present;
        let data = self.build_draft_data(&binding, text.clone());
        if let Some(edit_gen) = drafts::save_draft_if_state(
            &binding.store,
            &binding.key,
            prev_gen,
            prev_present,
            data,
            cx,
        ) {
            self.draft_edit_gen = edit_gen;
            self.draft_present = true;
            self.last_shared_text = text;
        }
    }

    /// Whether an unresolved refused message occupies this conversation's
    /// single outgoing slot alongside a newer draft.
    pub(super) fn has_unresolved_refused(&self) -> bool {
        self.messages
            .iter()
            .any(|m| matches!(m.delivery, Delivery::NotSent(_)) && m.persisted_refused_id.is_some())
            || self
                .draft_binding
                .as_ref()
                .and_then(|b| drafts::get(&b.store, &b.key))
                .and_then(|r| r.outgoing)
                .is_some_and(|o| o.refused_reason.is_some())
    }

    /// Notice shown in the composer when the draft belongs to an earlier
    /// revision than the one currently displayed (no silent retarget).
    pub(super) fn draft_revision_mismatch(&self) -> Option<String> {
        let binding = self.draft_binding.as_ref()?;
        let (orig_id, orig_label) = self.draft_revision.as_ref()?;
        let differs = match (orig_id.as_deref(), binding.revision_id.as_deref()) {
            (Some(a), Some(b)) => a != b,
            _ => binding
                .revision_label
                .as_deref()
                .is_some_and(|curr| curr != orig_label.as_str()),
        };
        if !differs {
            return None;
        }
        let viewing = binding
            .revision_label
            .as_deref()
            .or(binding.revision_id.as_deref())
            .unwrap_or("another revision");
        Some(format!(
            "Draft written on {orig_label} (viewing {viewing})."
        ))
    }

    /// Why an unconfirmed message may not be blindly replayed verbatim.
    fn replay_block(&self, message: &Message) -> Option<String> {
        if !matches!(message.delivery, Delivery::Unconfirmed(_)) {
            return None;
        }
        if message.replay_conflicted {
            return Some(
                "May have been sent, and Agent Interface Core reported a conflict on this request ID. Check before editing and sending again."
                    .into(),
            );
        }
        if drafts::is_expired_idempotency(&message.request_id, drafts::now_ms()) {
            let around = drafts::send_time_label(&message.request_id)
                .map(|at| format!(" around {at}"))
                .unwrap_or_default();
            return Some(format!(
                "May have been sent{around}. More than 7 days have passed, so check the conversation near that time before sending again."
            ));
        }
        if let (Some(origin), Some(binding)) = (&message.origin, &self.draft_binding)
            && !origin.matches(&binding.origin)
        {
            return Some(
                "May have been sent on a different installation or profile lifecycle. Check the conversation before sending again."
                    .into(),
            );
        }
        if message.via == Some(Via::Stored) && self.stored.is_none() && self.code.is_none() {
            return Some(
                "May have been sent in a stored conversation. Open that conversation to check before sending again."
                    .into(),
            );
        }
        if message.via == Some(Via::Stored) && !message.dropped_images.is_empty() {
            let list = message.dropped_images.join(", ");
            return Some(format!(
                "May have been sent, and attached images were not recovered ({list}). Check the conversation before editing and sending again."
            ));
        }
        if message.via == Some(Via::Feedback)
            && let Some((item_id, is_doc, ref author_id)) = message.feedback_item
        {
            let matches_record = self.record.as_ref().is_some_and(|(item, _)| {
                item.id == item_id
                    && matches!(item.content, ReportContent::Document(_)) == is_doc
                    && item.author_id.as_deref() == Some(author_id.as_str())
            });
            if !matches_record {
                return Some(format!(
                    "May have been sent on rev #{item_id}. Reopen that revision or check with the author before sending again."
                ));
            }
        }
        None
    }

    /// Whether a definitively refused message came from a different
    /// installation or profile lifecycle, blocking direct retry (explicit Edit
    /// still lets the person send on the current binding).
    fn not_sent_origin_mismatch(&self, message: &Message) -> bool {
        matches!(message.delivery, Delivery::NotSent(_))
            && message
                .origin
                .as_ref()
                .zip(self.draft_binding.as_ref())
                .is_some_and(|(origin, binding)| !origin.matches(&binding.origin))
    }

    /// Apply a worker refusal settlement to local message `index` so Edit and
    /// Discard operate against the persisted refused slot.
    pub(super) fn apply_refusal_settlement(
        &mut self,
        index: usize,
        settlement: RefusalSettlement,
        sent_request_id: &str,
    ) {
        if settlement == RefusalSettlement::KeptRefusedOutgoing {
            self.messages[index].persisted_refused_id = Some(sent_request_id.to_owned());
        }
    }

    /// The preserved original revision ID and label captured when message
    /// `index` was submitted, if any.
    #[cfg(test)]
    pub fn preserved_revision(&self, index: usize) -> Option<(&str, Option<&str>)> {
        let anchor = self.messages[index].stored_anchor.as_ref()?;
        Some((anchor.revision_id.as_deref()?, anchor.label.as_deref()))
    }

    /// Complete an owner-delivered message that Core refused as a request
    /// conflict after prior uncertainty: stop retrying this ID while keeping
    /// the text and "may have been sent" for explicit Edit as new / Discard.
    pub fn complete_conflict_after_uncertain(
        &mut self,
        index: usize,
        reason: String,
        cx: &mut Context<Self>,
    ) {
        let message = &mut self.messages[index];
        message.was_uncertain = true;
        message.replay_conflicted = true;
        message.delivery = Delivery::Unconfirmed(reason);
        self.redraw(cx);
    }

    /// Message `index` is being sent again by the owning view.
    pub fn resending(&mut self, index: usize, cx: &mut Context<Self>) {
        self.messages[index].delivery = Delivery::Sending;
        cx.notify();
    }

    /// What became of message `index`, as the owning view's delivery found.
    pub fn complete(&mut self, index: usize, outcome: Outcome, cx: &mut Context<Self>) {
        let message = &mut self.messages[index];
        message.delivery = match outcome {
            Outcome::Accepted(_) => Delivery::Sent,
            Outcome::Refused(reason) if message.was_uncertain => Delivery::Unconfirmed(reason),
            Outcome::Refused(reason) => Delivery::NotSent(reason),
            Outcome::Unknown(reason) => {
                message.was_uncertain = true;
                Delivery::Unconfirmed(reason)
            }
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

    /// Whether its view shows this conversation; only one the person can
    /// see reads Core or moves its read marker, so one made active in a
    /// hidden pane reads when the pane shows ([`Self::read_now`]).
    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        let was = self.active;
        self.active = active;
        if !active {
            self.rest();
            self.release_hidden(cx);
        }
        if active && !was {
            if self.shown() {
                self.read_now(cx);
            } else {
                self.sync_draft(cx);
            }
        }
    }

    /// Drop the wake its day labels asked for, for a thread no longer shown;
    /// it asks again when it is drawn.
    fn rest(&mut self) {
        self.clock = super::Clock::default();
    }

    /// Read at once if the person can see this conversation, as its pane
    /// asks when it shows again, and restart its poll timer if it paused
    /// while hidden.
    pub fn read_now(&mut self, cx: &mut Context<Self>) {
        if self.shown() {
            self.sync_draft(cx);
            self.refresh(cx);
            self.start_polling(cx);
        }
    }

    fn poll_interval(&self, cx: &App) -> Option<Duration> {
        let Some(stored) = self.stored.as_ref() else {
            return self.is_to_register().then_some(OPEN_POLL);
        };
        // What a failed read missed is not announced again, nor what became
        // of a message as it left the newest page, nor that a read marker is
        // still to be moved, nor a worktree that Core is still to be told of: each is soon
        // looked at again.
        let announced = self.read_error.is_none()
            && !self.is_to_register()
            && stored.older_unsettled().next().is_none()
            && !self.marker_owed()
            && self
                .news
                .as_ref()
                .is_some_and(|(news, _)| news.read(cx).sure());
        poll_interval(self.shown(), self.open, stored.supported, announced)
    }

    /// Look sooner if the timer was set for longer than it now should be.
    fn keep_pace(&mut self, cx: &mut Context<Self>) {
        if self
            .poll_interval(cx)
            .is_some_and(|due| self.pace.is_some_and(|pace| due < pace))
        {
            self.start_polling(cx);
        }
    }

    /// Whether Core has yet to be told of an entry the person saw.
    fn marker_owed(&self) -> bool {
        let Some(stored) = self.stored.as_ref().filter(|_| self.open) else {
            return false;
        };
        let last = stored.last().min(self.painted);
        last.is_some()
            && stored
                .page
                .as_ref()
                .is_some_and(|page| page.read_through < last && stored.marking < last)
    }

    /// Hear of changes to this conversation as Core announces them.
    fn follow_news(&mut self, cx: &mut Context<Self>) {
        let (None, Some(stored)) = (&self.news, &self.stored) else {
            return;
        };
        let news = news::News::shared(stored.bound.connection(), cx);
        let heard = cx.subscribe(&news, |conversation, _, heard, cx| {
            conversation.hear(heard, cx);
        });
        self.news = Some((news, heard));
    }

    /// Read what was announced, if the person can see it; a hidden one is
    /// read as it shows ([`Self::read_now`]).
    fn hear(&mut self, heard: &news::Heard, cx: &mut Context<Self>) {
        let ours = match heard {
            // Read as often as without announcements from now on.
            news::Heard::Ended => return self.keep_pace(cx),
            news::Heard::Changed(Change::Read) => true,
            news::Heard::Changed(Change::Conversation { kind, artifact_id }) => {
                self.stored.as_ref().is_some_and(|stored| {
                    let (_, own, id) = stored.bound.thread();
                    own.name() == kind && id == *artifact_id
                })
            }
        };
        if ours && self.shown() {
            self.refresh(cx);
        }
    }

    /// Read again if shown, and say when to look next; `None` stops polling
    /// while the conversation is inactive or hidden, until it is shown again,
    /// and once Core turns out to keep no conversations.
    /// Sleeps `OPEN_POLL` while open and `CLOSED_POLL` while closed or while
    /// Core announces changes; opening or revealing restarts the timer
    /// immediately.
    fn poll(&mut self, cx: &mut Context<Self>) -> Option<Duration> {
        // The interval is settled here: until then nothing restarts this timer.
        self.pace = None;
        if let Some(painted) = self.painted {
            self.mark_read(painted, cx);
        }
        self.pace = self.poll_interval(cx);
        let due = self.pace?;
        let read_at = match &self.stored {
            Some(stored) => stored.read_at,
            None => self.code.as_ref()?.asked_at,
        };
        let elapsed = read_at.map(|at| at.elapsed());
        if elapsed.is_none_or(|elapsed| elapsed >= due) {
            self.refresh(cx);
        }
        Some(next_poll_wait(due, elapsed))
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
            .filter(|error| !error.home_is_away())
    }

    /// Why the last read failed, to show: not while the profile's home is away,
    /// which the profile's line says.
    fn shown_read_error(&self) -> Option<stored::Error> {
        self.read_error.filter(|error| !error.home_is_away())
    }

    /// Re-read the conversation on an explicit retry, prioritizing any older
    /// entries whose by-ID refresh previously failed.
    pub(super) fn retry_refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(stored) = self.stored.as_mut() {
            stored.prioritize_failed = true;
        }
        self.refresh(cx);
    }

    /// Read the newest page on an I/O worker. Core is told of the worktree of a
    /// conversation about code first, if it is still to be: that gives the ID to read by.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.register(cx);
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
        let worker =
            crate::desktop::profile_reads::owned(cx, stored.bound.connection(), move || {
                let mut newest = target.show(&stored::Page::Newest);
                let older = (!unsettled.is_empty() && newest.is_ok())
                    .then(|| target.show(&stored::Page::Entries(unsettled.clone())));
                if let Some(Err(error @ stored::Error::Connection(_))) = older.as_ref() {
                    newest = Err(*error);
                }
                (newest, older, unsettled)
            });
        cx.spawn(async move |this, cx| {
            let (result, older, unsettled) = worker.await.unwrap_or((
                Err(stored::Error::Connection(
                    agent_interface_roster::profiles::Error::Unavailable,
                )),
                None,
                Vec::new(),
            ));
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
                let read = result.is_ok();
                if read && std::mem::take(&mut conversation.images_refused) {
                    conversation.read_images(cx);
                }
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
                // Read through with no New line to show: the thread rests
                // at its foot, and a later reply does not move it. A failed
                // read says nothing of what is unread, so it keeps looking.
                if read && !follow_up && !stored.has_unseen() {
                    conversation.reveal_new = false;
                }
                if read {
                    conversation.settle_recipient();
                }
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
                conversation.keep_pace(cx);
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

    /// A message's selectable text as it is drawn now, folded or whole.
    fn words(
        &self,
        key: BodyKey,
        text: &str,
        own: bool,
        cx: &mut Context<Self>,
    ) -> Rc<[Rc<super::selection::Words>]> {
        let folded = own
            .then(|| self.folded_blocks(key, text))
            .flatten()
            .filter(|_| !self.expanded.contains(&key.group()));
        let is_folded = folded.is_some();
        let kept = self.parsed_bodies.borrow().get(&key).and_then(|body| {
            if is_folded {
                body.folded_words.clone()
            } else {
                body.full_words.clone()
            }
        });
        if let Some(words) = kept {
            return words;
        }
        let blocks = folded.unwrap_or_else(|| self.blocks(key, text));
        // Drawn once to learn it, so it is what drawing it registers.
        let words = super::selection::words(self, || self.render_blocks(&blocks, own, cx));
        let mut cache = self.parsed_bodies.borrow_mut();
        let body = cache.entry(key).or_default();
        if is_folded {
            body.folded_words = Some(Rc::clone(&words));
        } else {
            body.full_words = Some(Rc::clone(&words));
        }
        words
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
                Waiting::Post if self.is_held_back() => {
                    self.messages[index].delivery = Delivery::NotSent(code::GONE.into())
                }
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
        let started = std::time::Instant::now();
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
                    stored.settle(started, &loaded_ids);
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
                conversation.keep_pace(cx);
            });
        })
        .detach();
    }

    /// A painted frame reached this entry; never include a later poll.
    fn mark_read(&mut self, painted_last: u64, cx: &mut Context<Self>) {
        // Where the thread was last painted, none before it is.
        let area =
            Some(self.thread.list.viewport_bounds()).filter(|area| area.size.height > px(0.));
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
            return self.keep_pace(cx);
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
        let worker = crate::desktop::profile_reads::read(
            cx.background_executor(),
            stored.bound.connection(),
            move || target.read(last),
        );
        cx.spawn(async move |this, cx| {
            let counts = worker.await.unwrap_or(Err(stored::Error::Connection(
                agent_interface_roster::profiles::Error::Unavailable,
            )));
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
                conversation.keep_pace(cx);
            });
        })
        .detach();
    }

    /// Store message `index` in Core's conversation, on an I/O worker.
    fn post(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(target) = self.target() else {
            return;
        };
        if self.not_sent_origin_mismatch(&self.messages[index]) {
            self.messages[index].delivery = Delivery::NotSent(
                "Written on a different installation or profile lifecycle. Use Edit to send on the current connection, or Discard."
                    .into(),
            );
            self.redraw(cx);
            return;
        }
        if let Some(blocked) = self.replay_block(&self.messages[index]) {
            self.messages[index].delivery = Delivery::Unconfirmed(blocked);
            self.redraw(cx);
            return;
        }
        if self.messages[index].waiting_entry
            && self
                .messages
                .iter()
                .enumerate()
                .any(|(i, m)| i != index && m.waiting_worker_active())
        {
            self.messages[index].delivery = Delivery::NotSent(
                "An earlier submission for this draft is still pending or unconfirmed.".into(),
            );
            self.redraw(cx);
            return;
        }
        // One that names nobody was written to the agent responsible then.
        let chosen = self.addressee().filter(|_| self.needs_recipient());
        let binding = self.draft_binding.clone();
        let message = &mut self.messages[index];
        // A retry reuses the request, so it keeps the first recipient too.
        if message.recipient.is_none() && message.via != Some(Via::Stored) {
            message.recipient = chosen;
        }
        message.via = Some(Via::Stored);
        let recipient = message.recipient.clone();
        // A refused retry says nothing about an earlier attempt that may have
        // been stored.
        let uncertain =
            message.was_uncertain || matches!(message.delivery, Delivery::Unconfirmed(_));
        message.was_uncertain = uncertain;
        let (_, artifact_kind, artifact_id) = target.thread();
        let waiting_id = message.waiting_entry.then(|| message.request_id.clone());
        let request_id = if waiting_id.is_some()
            && drafts::is_expired_idempotency(&message.request_id, drafts::now_ms())
        {
            uuid::Uuid::now_v7().simple().to_string()
        } else {
            message.request_id.clone()
        };
        let sent_request_id = request_id.clone();
        let replace_refused_id = message.persisted_refused_id.clone();
        let anchor_label = message.anchor.clone();
        let restored_attachments = message.restored_attachments.clone();
        let existing_uploaded_labels = message.uploaded_image_labels.clone();
        let mut request = stored::Message {
            request_id: request_id.clone(),
            text: message.text.clone(),
            recipient: recipient.clone(),
            anchor: message.stored_anchor.clone(),
            attachments: Vec::new(),
        };
        let mut kept: Vec<Option<String>> = message
            .images
            .iter()
            .map(|picked| picked.uploaded.clone())
            .collect();
        let uploads: Vec<(usize, &'static str, Arc<Vec<u8>>, String)> = message
            .images
            .iter()
            .enumerate()
            .filter(|(_, picked)| picked.uploaded.is_none())
            .map(|(at, picked)| {
                (
                    at,
                    picked.media_type,
                    picked.bytes.clone(),
                    picked.upload_request_id.clone(),
                )
            })
            .collect();
        let unuploaded_labels: Vec<String> = message
            .images
            .iter()
            .filter(|picked| picked.uploaded.is_none())
            .map(|picked| picked.label.clone())
            .collect();
        let initial_uploaded_labels: Vec<String> = existing_uploaded_labels
            .iter()
            .cloned()
            .chain(
                message
                    .images
                    .iter()
                    .filter(|picked| picked.uploaded.is_some())
                    .map(|picked| picked.label.clone()),
            )
            .collect();
        let all_image_labels: Vec<String> = existing_uploaded_labels
            .into_iter()
            .chain(message.images.iter().map(|picked| picked.label.clone()))
            .collect();
        let persist_ctx = binding.as_ref().map(|b| {
            let origin = message
                .origin
                .clone()
                .unwrap_or_else(|| Origin::from_identity(&b.origin));
            (b.store.clone(), b.key.clone(), origin)
        });
        if let (Some((profile_id, key, origin)), Some(wid)) = (&persist_ctx, &waiting_id) {
            if let Err(why) = drafts::check_waiting_promotable(profile_id, key, wid) {
                message.delivery = Delivery::NotSent(why.into());
                // What stands in its way may have no row here yet.
                self.sync_draft(cx);
                self.redraw(cx);
                return;
            }
            message.origin = Some(origin.clone());
        } else if let Some((profile_id, key, origin)) = &persist_ctx {
            let initial_attachments: Vec<String> = restored_attachments
                .iter()
                .cloned()
                .chain(kept.iter().flatten().cloned())
                .collect();
            let outgoing = Outgoing {
                request_id: request_id.clone(),
                origin: origin.clone(),
                was_uncertain: uncertain,
                replay_conflicted: false,
                refused_reason: None,
                payload: OutgoingPayload::StoredConversation {
                    artifact_kind,
                    artifact_id: artifact_id.clone(),
                    text: request.text.clone(),
                    recipient: recipient.clone(),
                    anchor: request.anchor.clone(),
                    anchor_label: anchor_label.clone(),
                    attachments: initial_attachments,
                    uploaded_image_labels: initial_uploaded_labels,
                    dropped_images: unuploaded_labels,
                },
            };
            if !persist_outgoing(
                message,
                Some((profile_id, key, &outgoing)),
                replace_refused_id.as_deref(),
                uncertain,
            ) {
                self.redraw(cx);
                return;
            }
        }
        let has_persist = persist_ctx.is_some();
        let notify_now = has_persist && waiting_id.is_none();
        let release_on_drop = match (&persist_ctx, &waiting_id) {
            (Some((profile_id, key, _)), Some(wid)) => {
                Some((profile_id.clone(), key.clone(), wid.clone()))
            }
            _ => None,
        };
        message.delivery = Delivery::Sending;
        let sending = (!message.images.is_empty()).then(|| target.thread());
        if notify_now {
            drafts::notify_changed(cx);
        }
        if let Some(thread) = &sending {
            cx.default_global::<ImageSends>().begin(thread.clone());
        }
        let worker = cx.background_executor().spawn(async move {
            for (at, media_type, bytes, upload_request_id) in uploads {
                match target.upload(media_type, bytes.to_vec(), &upload_request_id) {
                    stored::Upload::Kept(id) => kept[at] = Some(id),
                    // The message was never posted, so nothing was sent.
                    stored::Upload::Refused(why) => {
                        let settlement = if waiting_id.is_none() {
                            persist_ctx.as_ref().map_or(
                                RefusalSettlement::Cleared,
                                |(profile_id, key, _)| {
                                    drafts::settle_refused_on_worker(
                                        profile_id,
                                        key,
                                        &request.request_id,
                                        None,
                                        Some(why.as_str()),
                                    )
                                },
                            )
                        } else {
                            RefusalSettlement::Cleared
                        };
                        return (kept, false, Err(why), settlement);
                    }
                    stored::Upload::Unknown => {
                        let why = "An image did not finish uploading. Nothing was sent.";
                        let settlement = if waiting_id.is_none() {
                            persist_ctx.as_ref().map_or(
                                RefusalSettlement::Cleared,
                                |(profile_id, key, _)| {
                                    drafts::settle_refused_on_worker(
                                        profile_id,
                                        key,
                                        &request.request_id,
                                        None,
                                        Some(why),
                                    )
                                },
                            )
                        } else {
                            RefusalSettlement::Cleared
                        };
                        return (kept, false, Err(why.into()), settlement);
                    }
                }
            }
            request.attachments = restored_attachments
                .into_iter()
                .chain(kept.iter().flatten().cloned())
                .collect();
            let mut promoted = false;
            // Durably promote or persist the exact outgoing payload and request ID before POST.
            if let Some((profile_id, key, origin)) = &persist_ctx {
                let final_payload = OutgoingPayload::StoredConversation {
                    artifact_kind,
                    artifact_id: artifact_id.clone(),
                    text: request.text.clone(),
                    recipient: recipient.clone(),
                    anchor: request.anchor.clone(),
                    anchor_label: anchor_label.clone(),
                    attachments: request.attachments.clone(),
                    uploaded_image_labels: all_image_labels.clone(),
                    dropped_images: Vec::new(),
                };
                if let Some(wid) = &waiting_id {
                    let final_outgoing = Outgoing {
                        request_id: request.request_id.clone(),
                        origin: origin.clone(),
                        was_uncertain: false,
                        replay_conflicted: false,
                        refused_reason: None,
                        payload: final_payload,
                    };
                    if let Err(why) = drafts::promote_waiting(profile_id, key, wid, final_outgoing)
                    {
                        return (kept, false, Err(why.into()), RefusalSettlement::Cleared);
                    }
                    promoted = true;
                } else {
                    drafts::update_outgoing_payload(
                        profile_id,
                        key,
                        &request.request_id,
                        final_payload.clone(),
                    );
                    if drafts::persist_before_send(
                        profile_id,
                        key,
                        &request.request_id,
                        &final_payload,
                    )
                    .is_err()
                    {
                        let why = drafts::not_saved(uncertain);
                        let settlement = drafts::settle_refused_on_worker(
                            profile_id,
                            key,
                            &request.request_id,
                            None,
                            Some(why),
                        );
                        return (kept, false, Err(why.into()), settlement);
                    }
                }
            }
            let outcome = target.send_attempt(&request, uncertain);
            // Settle directly against the shared store regardless of whether the pane stayed open.
            let mut settlement = RefusalSettlement::Cleared;
            if let Some((profile_id, key, _)) = &persist_ctx {
                match &outcome {
                    stored::Outcome::Accepted(_) => {
                        drafts::settle_accepted_on_worker(
                            profile_id,
                            key,
                            &request.request_id,
                            &[],
                        );
                    }
                    stored::Outcome::AlreadyPending | stored::Outcome::Unknown => {
                        drafts::settle_uncertain_on_worker(profile_id, key, &request.request_id);
                    }
                    stored::Outcome::Conflict if uncertain => {
                        drafts::settle_conflict_after_uncertain_on_worker(
                            profile_id,
                            key,
                            &request.request_id,
                        );
                    }
                    stored::Outcome::Conflict => {
                        settlement = drafts::settle_refused_on_worker(
                            profile_id,
                            key,
                            &request.request_id,
                            None,
                            Some("Agent Interface Core did not take it. Nothing was sent."),
                        );
                    }
                    stored::Outcome::Refused { .. } if uncertain => {
                        drafts::settle_uncertain_on_worker(profile_id, key, &request.request_id);
                    }
                    stored::Outcome::Refused { error, message } => {
                        if error == "unknown_attachment" && !all_image_labels.is_empty() {
                            drafts::update_outgoing_payload(
                                profile_id,
                                key,
                                &request.request_id,
                                OutgoingPayload::StoredConversation {
                                    artifact_kind,
                                    artifact_id,
                                    text: request.text.clone(),
                                    recipient,
                                    anchor: request.anchor.clone(),
                                    anchor_label,
                                    attachments: Vec::new(),
                                    uploaded_image_labels: Vec::new(),
                                    dropped_images: all_image_labels,
                                },
                            );
                        }
                        settlement = drafts::settle_refused_on_worker(
                            profile_id,
                            key,
                            &request.request_id,
                            None,
                            Some(message.as_str()),
                        );
                    }
                }
            }
            (kept, promoted, Ok(outcome), settlement)
        });
        cx.spawn(async move |this, cx| {
            let (kept, promoted, outcome, settlement) = worker.await;
            // Settled in the same turn as the message, even if this view went.
            if let Some(thread) = sending {
                cx.update(|cx| cx.default_global::<ImageSends>().end(&thread));
            }
            if has_persist {
                cx.update(drafts::notify_changed);
            }
            let updated = this.update(cx, |conversation, cx| {
                if promoted {
                    conversation.messages[index].waiting_entry = false;
                    conversation.messages[index].request_id = sent_request_id.clone();
                    conversation.messages[index].follows_record = true;
                }
                conversation.apply_refusal_settlement(index, settlement, &sent_request_id);
                for (picked, id) in conversation.messages[index].images.iter_mut().zip(kept) {
                    picked.uploaded = id;
                }
                let outcome = match outcome {
                    Ok(outcome) => outcome,
                    Err(why) => {
                        conversation.messages[index].delivery = if uncertain {
                            Delivery::Unconfirmed(why)
                        } else {
                            Delivery::NotSent(why)
                        };
                        if conversation.messages[index].waiting_entry
                            && let Some(binding) = &conversation.draft_binding
                        {
                            drafts::flush_profile_in_background(&binding.store, cx);
                        }
                        conversation.sync_shown(cx);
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
                        conversation.add_entry(*entry, cx);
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
                    // Never allocate a new request ID automatically after uncertainty.
                    stored::Outcome::Conflict if uncertain => {
                        conversation.messages[index].was_uncertain = true;
                        conversation.messages[index].replay_conflicted = true;
                        Delivery::Unconfirmed(
                            "Agent Interface Core reported a conflict on this request ID. Check the conversation before editing and sending again."
                                .into(),
                        )
                    }
                    // Nothing was stored under this ID, so sending again takes a new one.
                    stored::Outcome::Conflict => {
                        conversation.messages[index].request_id =
                            uuid::Uuid::now_v7().simple().to_string();
                        Delivery::NotSent(
                            "Agent Interface Core did not take it. Nothing was sent.".into(),
                        )
                    }
                    stored::Outcome::AlreadyPending | stored::Outcome::Unknown => {
                        conversation.messages[index].was_uncertain = true;
                        Delivery::Unconfirmed("Agent Interface Core did not confirm it.".into())
                    }
                };
                conversation.sync_shown(cx);
                conversation.redraw(cx);
            });
            if updated.is_err()
                && !promoted
                && let Some((profile_id, key, wid)) = release_on_drop
            {
                cx.update(|cx| {
                    drafts::release_waiting(&profile_id, &key, &[wid], cx);
                    drafts::flush_profile_in_background(&profile_id, cx);
                });
            }
        })
        .detach();
        self.redraw(cx);
    }

    /// Queue a stored message whose delivery failed again; the entry stays one.
    fn redeliver(&mut self, entry: u64, cx: &mut Context<Self>) {
        let Some(target) = self.target().filter(|_| !self.is_held_back()) else {
            return;
        };
        let Some(stored) = self.stored.as_mut() else {
            return;
        };
        let key = stored.entry_key(entry);
        let outstanding = REDELIVERIES
            .with_borrow(|open| open.get(&key).map(|redelivery| redelivery.request.clone()));
        let Some((request, previously_unconfirmed)) =
            Redelivery::begin(&mut stored.redelivery, entry, outstanding)
        else {
            return;
        };
        open_redelivery(&key, &request);
        let sent = request.clone();
        let worker = cx.background_executor().spawn(async move {
            Redelivery::send(&target, entry, request, previously_unconfirmed)
        });
        cx.spawn(async move |this, cx| {
            let (state, accepted) = worker.await;
            close_redelivery(&key, &sent, previously_unconfirmed, &state);
            let _ = this.update(cx, |conversation, cx| {
                if let Some(accepted) = accepted {
                    conversation.add_entry(*accepted, cx);
                }
                if let Some(stored) = conversation.stored.as_mut() {
                    stored.redelivery.insert(entry, state);
                }
                conversation.keep_pace(cx);
                conversation.redraw(cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Put an entry Core returned in its place, replacing the shown copy, and
    /// read it again: its delivery may have been announced and read before
    /// this older answer came.
    fn add_entry(&mut self, entry: stored::Entry, cx: &mut Context<Self>) {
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
        if self.shown() {
            self.refresh(cx);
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

    /// Give the message box the keyboard.
    pub(super) fn take_keys(&self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.field.read(cx).focus.clone();
        window.focus(&focus, cx);
    }

    /// Whether the keys are in the thread, on the agents to choose from or in the message
    /// box. Reader shortcuts must not consume typing or navigation there.
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.thread_focus.contains_focused(window, cx)
            || self.chooser_focus.contains_focused(window, cx)
            || self.field.read(cx).focus.is_focused(window)
    }

    /// Open or close the panel from a key, which has no window to focus with.
    pub fn request_toggle(&mut self, cx: &mut Context<Self>) {
        self.toggle_requested = true;
        cx.notify();
    }

    pub(super) fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            self.thread = thread::Thread::new();
            self.reveal_new = true;
            self.refresh(cx);
            self.start_polling(cx);
            self.take_keys(window, cx);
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
            self.thread = thread::Thread::new();
            self.reveal_new = true;
            if self.shown() {
                self.sync_draft(cx);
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

    /// An invisible layer filling the pane the panel opens beside, which
    /// records its width for the panel's own; the owner places it in that
    /// pane's relatively positioned row.
    pub(super) fn measure_pane(this: &Entity<Self>, cx: &App) -> impl IntoElement {
        super::listing::measure(&this.read(cx).pane, this)
    }

    /// Note whether this document's panel is open, for its other panels.
    fn remember_panel(&self) {
        if let Some(document) = &self.document {
            leave_panel(document, self.open);
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        self.stop_choosing(cx);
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
            surface.borrow().placing.focus();
        }
        cx.notify();
    }

    fn draft_state(&self, cx: &gpui::App) -> (bool, bool, bool) {
        let draft = self.draft(cx);
        let blank = draft.trim().is_empty();
        (draft.is_empty(), blank, self.can_send(cx))
    }

    fn can_send(&self, cx: &gpui::App) -> bool {
        let field = self.field.read(cx);
        // A workbook, skill or policy sends only once Core has its conversation.
        let ready = self.stored.as_ref().is_none_or(|stored| {
            (self.record.is_some() && stored.kind != Kind::Interaction) || stored.live()
        });
        ready
            && !self.is_held_back()
            && !self.blocked
            && self.place_note().is_none()
            && !self.has_unresolved_refused()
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
        let request_id = uuid::Uuid::now_v7().simple().to_string();
        // Written on what is shown now, it names that, such as a Sheet's
        // cells; only an older draft names its own revision.
        let current = self
            .draft_binding
            .as_ref()
            .and_then(|binding| binding.revision_id.clone());
        let kept = self.draft_revision.as_ref().map(|(_, label)| label.clone());
        let moment = self.moment().cloned();
        let anchor_label = match &self.draft_revision {
            _ if moment.is_some() => moment.as_ref().and_then(|moment| moment.label.clone()),
            Some((id, _)) if *id != current => kept,
            _ => self.anchor.clone().or(kept),
        };
        let stored_anchor = match &self.draft_revision {
            _ if moment.is_some() => moment,
            // A kept draft points at the revision it was written on; one
            // written on the workbook revision shown, at the cells shown.
            Some((orig_id, orig_label)) if self.place.is_none() || *orig_id != current => {
                Some(stored::Anchor {
                    revision_id: orig_id
                        .clone()
                        .or_else(|| {
                            self.fixed_anchor
                                .as_ref()
                                .and_then(|a| a.revision_id.clone())
                        })
                        .or_else(|| self.record.as_ref().map(|(item, _)| item.id.to_string())),
                    sheet: self.fixed_anchor.as_ref().and_then(|a| a.sheet.clone()),
                    label: Some(orig_label.clone()),
                    ..stored::Anchor::default()
                })
            }
            _ => self
                .fixed_anchor
                .clone()
                .or_else(|| self.place.clone())
                .or_else(|| {
                    self.record.as_ref().map(|(item, _)| stored::Anchor {
                        revision_id: Some(item.id.to_string()),
                        label: self.anchor.clone(),
                        ..stored::Anchor::default()
                    })
                }),
        };
        let recipient = self.addressee();
        let origin = self
            .draft_binding
            .as_ref()
            .map(|b| Origin::from_identity(&b.origin));
        let waiting_entry = if let Some(binding) = self.draft_binding.clone() {
            let stored = |artifact_kind, artifact_id| OutgoingPayload::StoredConversation {
                artifact_kind,
                artifact_id,
                text: text.clone(),
                recipient: recipient.clone(),
                anchor: stored_anchor.clone(),
                anchor_label: anchor_label.clone(),
                attachments: Vec::new(),
                uploaded_image_labels: Vec::new(),
                dropped_images: self
                    .draft_images
                    .iter()
                    .map(|picked| picked.label.clone())
                    .collect(),
            };
            let payload = match &binding.key {
                DraftKey::Discussion(DiscussionKey::Artifact { kind, id }) => {
                    stored(*kind, id.clone())
                }
                // Its key has no ID: that is the one Core gave.
                DraftKey::Discussion(DiscussionKey::Worktree { .. }) => {
                    let Some(target) = self.target() else {
                        return;
                    };
                    let (_, kind, id) = target.thread();
                    stored(kind, id)
                }
                DraftKey::Discussion(DiscussionKey::ResponseRecord { id, .. }) => {
                    let (is_document, author_id, target_session) = self
                        .record
                        .as_ref()
                        .map(|(item, _)| {
                            (
                                matches!(item.content, ReportContent::Document(_)),
                                item.author_id.clone().unwrap_or_default(),
                                item.author.clone(),
                            )
                        })
                        .unwrap_or_else(|| (false, String::new(), self.agent.clone()));
                    OutgoingPayload::FeedbackFallback {
                        item_id: *id,
                        is_document,
                        author_id,
                        target_session,
                        message: String::new(),
                        text: text.clone(),
                        anchor_label: anchor_label.clone(),
                    }
                }
                _ => return,
            };
            let waiting = Outgoing {
                request_id: request_id.clone(),
                origin: origin
                    .clone()
                    .unwrap_or_else(|| Origin::from_identity(&binding.origin)),
                was_uncertain: false,
                replay_conflicted: false,
                refused_reason: Some(drafts::WAITING_NOT_SENT_REASON.to_owned()),
                payload,
            };
            match drafts::keep_waiting(
                &binding.store,
                &binding.key,
                self.draft_edit_gen,
                self.draft_present,
                waiting,
                cx,
            ) {
                Ok(edit_gen) => {
                    self.draft_edit_gen = edit_gen;
                    self.draft_present = false;
                    true
                }
                Err(_) => {
                    self.sync_draft(cx);
                    return;
                }
            }
        } else {
            false
        };
        self.draft_revision = None;
        // The next message is mostly about the answer, not the same lines.
        self.put_place(None);
        self.stop_choosing(cx);
        self.restored_dropped_images.clear();
        self.dropped_images_notice = None;
        self.composition_span = None;
        self.last_shared_text.clear();
        let prior_may_have_arrived = std::mem::take(&mut self.prior_may_have_arrived);
        self.field.update(cx, |field, cx| field.clear(cx));
        let images = std::mem::take(&mut self.draft_images);
        self.image_note = None;
        self.presented_draft = self.draft_state(cx);
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |now| now.as_secs_f64());
        let mut msg = Message::local(request_id, None, text, anchor_label, at, Delivery::Sending);
        msg.recipient = recipient;
        msg.stored_anchor = stored_anchor;
        msg.images = images;
        msg.origin = origin;
        msg.prior_may_have_arrived = prior_may_have_arrived;
        msg.waiting_entry = waiting_entry;
        self.messages.push(msg);
        let index = self.messages.len() - 1;
        self.route(index, cx);
        if self.messages[index].waiting_entry
            && let Some(binding) = &self.draft_binding
        {
            drafts::flush_profile_in_background(&binding.store, cx);
        }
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
            _ => {
                let what = match self.stored.as_ref().map(|stored| stored.kind) {
                    Some(Kind::Interaction) => "message discussion",
                    Some(Kind::Skill) => "skill discussion",
                    Some(Kind::Policy) => "policy discussion",
                    Some(Kind::Sheet) => "workbook's conversation",
                    _ => "conversation",
                };
                self.messages[index].delivery = Delivery::NotSent(format!(
                    "Agent Interface Core could not open this {what}. Nothing was sent."
                ));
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
    /// Nothing is retried while it is not [`Self::retryable`].
    fn retry(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.retryable(cx) {
            return;
        }
        if self.not_sent_origin_mismatch(&self.messages[index]) {
            self.messages[index].delivery = Delivery::NotSent(
                "Written on a different installation or profile lifecycle. Use Edit to send on the current connection, or Discard."
                    .into(),
            );
            self.redraw(cx);
            return;
        }
        if let Some(blocked) = self.replay_block(&self.messages[index]) {
            self.messages[index].delivery = Delivery::Unconfirmed(blocked);
            self.redraw(cx);
            return;
        }
        if matches!(self.messages[index].delivery, Delivery::NotSent(_))
            && !self.messages[index].dropped_images.is_empty()
        {
            return;
        }
        let message = &self.messages[index];
        match (message.via, &message.delivery) {
            (Some(Via::Stored), Delivery::NotSent(_) | Delivery::Unconfirmed(_)) => {
                self.post(index, cx)
            }
            (Some(Via::Feedback), Delivery::NotSent(_) | Delivery::Unconfirmed(_)) => {
                self.deliver(index, cx)
            }
            (Some(Via::Owner), Delivery::Unconfirmed(_)) => {
                cx.emit(ConversationEvent::Retry(index))
            }
            (None, Delivery::NotSent(_)) => self.route(index, cx),
            _ => {}
        }
    }

    /// Whether a message may be sent again: not while an earlier one's images go
    /// up, which it must not overtake, nor while nothing can be sent.
    fn retryable(&self, cx: &App) -> bool {
        !self.sending_images(cx) && !self.is_held_back()
    }

    /// Whether nothing is in the composer, nor on its way there.
    fn composer_is_free(&self, cx: &gpui::App) -> bool {
        self.draft(cx).is_empty() && self.draft_images.is_empty() && self.loading_images == 0
    }

    /// Move a message that was not sent back into an empty composer.
    pub(super) fn edit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.blocked
            || !self.composer_is_free(cx)
            || !matches!(self.messages[index].delivery, Delivery::NotSent(_))
        {
            return;
        }
        if self.messages[index].waiting_entry
            && let Some(binding) = self.draft_binding.clone()
        {
            let text = self.messages[index].text.clone();
            let request_id = self.messages[index].request_id.clone();
            let orig_rev_id = self.messages[index]
                .stored_anchor
                .as_ref()
                .and_then(|a| a.revision_id.clone());
            let orig_label = self
                .version_of(index)
                .or_else(|| self.messages[index].anchor.clone());
            let place = self.place_of(index);
            let dropped: Vec<String> = self.messages[index]
                .dropped_images
                .iter()
                .chain(self.messages[index].uploaded_image_labels.iter())
                .cloned()
                .collect();
            let chosen = (self.recipient.clone(), self.missing_recipient.clone());
            self.restore_recipient(self.messages[index].recipient.clone());
            let draft_data = DraftData::Discussion {
                text: text.clone(),
                revision_id: orig_rev_id.clone().or_else(|| binding.revision_id.clone()),
                revision_label: orig_label
                    .clone()
                    .or_else(|| binding.revision_label.clone()),
                recipient: self.saved_recipient(),
                dropped_images: dropped
                    .iter()
                    .cloned()
                    .chain(self.messages[index].images.iter().map(|p| p.label.clone()))
                    .collect(),
                place: self.place_to_keep(place.as_ref()),
            };
            let has_draft = !text.trim().is_empty()
                || !dropped.is_empty()
                || !self.messages[index].images.is_empty();
            match drafts::edit_waiting(&binding.store, &binding.key, &request_id, draft_data, cx) {
                Ok((edit_gen, prior)) => {
                    self.draft_edit_gen = edit_gen;
                    self.draft_present = has_draft;
                    self.last_shared_text = if has_draft {
                        text.clone()
                    } else {
                        String::new()
                    };
                    self.prior_may_have_arrived =
                        prior || self.messages[index].prior_may_have_arrived;
                    self.messages[index].waiting_entry = false;
                }
                Err(why) => {
                    (self.recipient, self.missing_recipient) = chosen;
                    self.messages[index].delivery = Delivery::NotSent(why.into());
                    cx.notify();
                    return;
                }
            }
            self.draft_revision = orig_label.map(|label| (orig_rev_id, label));
            self.put_place(place);
            self.draft_images = std::mem::take(&mut self.messages[index].images);
            self.messages[index].dropped_images.clear();
            self.messages[index].uploaded_image_labels.clear();
            self.restored_dropped_images = dropped;
            self.dropped_images_notice =
                drafts::dropped_images_notice(&self.restored_dropped_images);
            self.messages[index].delivery = Delivery::Moved;
            self.parsed_bodies
                .borrow_mut()
                .remove(&BodyKey::Local(index));
            self.restored_text = Some(text.clone());
            self.field
                .update(cx, |field, cx| field.set_value(&text, cx));
            self.presented_draft = self.draft_state(cx);
            let focus = self.field.read(cx).focus.clone();
            window.focus(&focus, cx);
            cx.notify();
            return;
        }
        if let Some(refused_id) = self.messages[index].persisted_refused_id.clone()
            && let Some(binding) = &self.draft_binding
        {
            let profile_id = binding.store.clone();
            self.edit_refused(index, refused_id, profile_id, window, cx);
            return;
        }
        self.take_back(index, true, window, cx);
    }

    /// [`Self::edit`] of a message whose refusal is kept on disk. Another copy
    /// of the app may have sent it again, or have begun a newer draft, so what
    /// it wrote is taken over first.
    fn edit_refused(
        &mut self,
        index: usize,
        refused_id: String,
        profile_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let read = cx
            .background_executor()
            .spawn(async move { drafts::take_other_copies(&profile_id) });
        let keys = window.focused(cx);
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            // Other windows show drafts too, also if this one has closed.
            let app: &gpui::AsyncApp = cx;
            app.update(drafts::notify_changed);
            let _ = this.update_in(cx, |conversation, window, cx| {
                conversation.sync_draft(cx);
                let refused = conversation.messages.get(index).is_some_and(|message| {
                    matches!(message.delivery, Delivery::NotSent(_))
                        && message.persisted_refused_id.as_ref() == Some(&refused_id)
                });
                if conversation.blocked || !refused {
                    return;
                }
                let why = if read.is_err() {
                    "Your saved drafts could not be read, so it may have been sent from another copy of the app. Try Edit again."
                } else if !conversation.composer_is_free(cx) {
                    NEWER_DRAFT
                } else {
                    // The person may type elsewhere by now.
                    let stayed = conversation.open
                        && conversation.shown()
                        && window.focused(cx) == keys;
                    conversation.take_back(index, stayed, window, cx);
                    return;
                };
                conversation.messages[index].delivery = Delivery::NotSent(why.into());
                cx.notify();
            });
        })
        .detach();
    }

    /// Put message `index`, which was not sent, into the empty composer, with
    /// the keys if `focus` says so.
    fn take_back(
        &mut self,
        index: usize,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing_record = self
            .draft_binding
            .as_ref()
            .and_then(|binding| drafts::get(&binding.store, &binding.key));
        if let Some(record) = &existing_record
            && record.draft.is_some()
        {
            self.messages[index].delivery = Delivery::NotSent(NEWER_DRAFT.into());
            cx.notify();
            return;
        }
        if let Some(binding) = &self.draft_binding {
            if let Some(refused_id) = self.messages[index].persisted_refused_id.take()
                && !drafts::clear_refused(&binding.store, &binding.key, &refused_id, cx)
            {
                // Sent again or discarded elsewhere since: its text is no draft.
                self.take_row(index);
                cx.notify();
                return;
            }
            (self.draft_edit_gen, self.draft_present) = existing_record
                .as_ref()
                .map_or((0, false), |r| (r.edit_gen, r.draft.is_some()));
        }
        self.restore_recipient(self.messages[index].recipient.clone());
        let text = self.messages[index].text.clone();
        if self.messages[index].was_uncertain || self.messages[index].prior_may_have_arrived {
            self.prior_may_have_arrived = true;
        }
        if self.messages[index].via == Some(Via::Owner) {
            // Explicit Edit after a revision refusal or conflict deliberately
            // moves onto the currently displayed workbook revision while
            // preserving any prior-uncertainty warning.
            self.draft_revision = None;
        } else {
            let label = self.version_of(index);
            let label = label.or_else(|| self.messages[index].anchor.clone());
            self.draft_revision = label.map(|label| {
                (
                    self.messages[index]
                        .stored_anchor
                        .as_ref()
                        .and_then(|a| a.revision_id.clone()),
                    label,
                )
            });
        }
        self.put_place(self.place_of(index));
        self.draft_images = std::mem::take(&mut self.messages[index].images);
        let dropped: Vec<String> = std::mem::take(&mut self.messages[index].dropped_images)
            .into_iter()
            .chain(std::mem::take(
                &mut self.messages[index].uploaded_image_labels,
            ))
            .collect();
        self.restored_dropped_images = dropped;
        self.dropped_images_notice = drafts::dropped_images_notice(&self.restored_dropped_images);
        self.messages[index].delivery = Delivery::Moved;
        self.parsed_bodies
            .borrow_mut()
            .remove(&BodyKey::Local(index));
        self.restored_text = Some(text.clone());
        self.field
            .update(cx, |field, cx| field.set_value(&text, cx));
        self.persist_draft(cx);
        self.presented_draft = self.draft_state(cx);
        if focus {
            let field = self.field.read(cx).focus.clone();
            window.focus(&field, cx);
        }
        cx.notify();
    }

    /// Let go of a discarded message's images; its place in the list stays.
    fn drop_message_images(&mut self, index: usize) {
        let images = std::mem::take(&mut self.messages[index].images);
        self.retired
            .extend(images.into_iter().map(|picked| picked.thumbnail));
    }

    /// Explicitly discard a message that was not sent, removing any persisted
    /// waiting or refused outgoing record without touching a newer draft in
    /// the composer.
    pub(super) fn discard_not_sent(&mut self, index: usize, cx: &mut Context<Self>) {
        if !matches!(self.messages[index].delivery, Delivery::NotSent(_)) {
            return;
        }
        self.take_row(index);
        if let Some(binding) = &self.draft_binding {
            if self.messages[index].waiting_entry {
                self.messages[index].waiting_entry = false;
                let request_id = self.messages[index].request_id.clone();
                drafts::discard_waiting(&binding.store, &binding.key, &request_id, cx);
            } else if let Some(refused_id) = self.messages[index].persisted_refused_id.take() {
                drafts::clear_refused(&binding.store, &binding.key, &refused_id, cx);
            }
        }
        self.presented_draft = self.draft_state(cx);
        cx.notify();
    }

    /// Move an unconfirmed message into an empty composer to send as a new
    /// request ID, warning that the earlier attempt may have arrived.
    pub(super) fn edit_uncertain(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.blocked
            || !self.draft(cx).is_empty()
            || !self.draft_images.is_empty()
            || self.loading_images > 0
            || !matches!(self.messages[index].delivery, Delivery::Unconfirmed(_))
        {
            return;
        }
        let text = self.messages[index].text.clone();
        let request_id = self.messages[index].request_id.clone();
        let via = self.messages[index].via;
        let orig_rev_id = self.messages[index]
            .stored_anchor
            .as_ref()
            .and_then(|a| a.revision_id.clone());
        let stored_label = || self.messages[index].stored_anchor.as_ref()?.label.clone();
        let orig_label = self
            .version_of(index)
            .or_else(stored_label)
            .or_else(|| self.messages[index].anchor.clone());
        let place = self.place_of(index);
        let dropped: Vec<String> = self.messages[index]
            .dropped_images
            .iter()
            .chain(self.messages[index].uploaded_image_labels.iter())
            .cloned()
            .collect();
        let chosen = (self.recipient.clone(), self.missing_recipient.clone());
        self.restore_recipient(self.messages[index].recipient.clone());
        if let Some(binding) = self.draft_binding.clone() {
            let draft_data = DraftData::Discussion {
                text: text.clone(),
                revision_id: orig_rev_id.clone().or_else(|| binding.revision_id.clone()),
                revision_label: orig_label
                    .clone()
                    .or_else(|| binding.revision_label.clone()),
                recipient: self.saved_recipient(),
                dropped_images: dropped
                    .iter()
                    .cloned()
                    .chain(self.messages[index].images.iter().map(|p| p.label.clone()))
                    .collect(),
                place: self.place_to_keep(place.as_ref()),
            };
            let has_draft = !text.trim().is_empty()
                || !dropped.is_empty()
                || !self.messages[index].images.is_empty();
            match drafts::edit_uncertain(&binding.store, &binding.key, &request_id, draft_data, cx)
            {
                Ok(edit_gen) => {
                    self.draft_edit_gen = edit_gen;
                    self.draft_present = has_draft;
                    self.last_shared_text = if has_draft {
                        text.clone()
                    } else {
                        String::new()
                    };
                }
                Err(why) => {
                    (self.recipient, self.missing_recipient) = chosen;
                    self.messages[index].delivery = Delivery::Unconfirmed(why.into());
                    cx.notify();
                    return;
                }
            }
        }
        self.messages[index].dropped_images.clear();
        self.messages[index].uploaded_image_labels.clear();
        self.draft_images = std::mem::take(&mut self.messages[index].images);
        self.messages[index].delivery = Delivery::Moved;
        self.parsed_bodies
            .borrow_mut()
            .remove(&BodyKey::Local(index));
        self.prior_may_have_arrived = true;
        self.draft_revision = orig_label
            .or_else(|| orig_rev_id.clone())
            .map(|label| (orig_rev_id, label));
        self.put_place(place);
        self.restored_dropped_images = dropped;
        self.dropped_images_notice = drafts::dropped_images_notice(&self.restored_dropped_images);
        self.restored_text = Some(text.clone());
        self.field
            .update(cx, |field, cx| field.set_value(&text, cx));
        if via == Some(Via::Owner) {
            cx.emit(ConversationEvent::ClearUncertain(index));
        }
        self.presented_draft = self.draft_state(cx);
        let focus = self.field.read(cx).focus.clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Explicitly discard an unconfirmed message after the person has checked
    /// whether it arrived.
    pub(super) fn discard_uncertain(&mut self, index: usize, cx: &mut Context<Self>) {
        if !matches!(self.messages[index].delivery, Delivery::Unconfirmed(_)) {
            return;
        }
        let via = self.messages[index].via;
        let request_id = self.messages[index].request_id.clone();
        self.take_row(index);
        if let Some(binding) = &self.draft_binding {
            drafts::clear_outgoing(&binding.store, &binding.key, Some(&request_id), cx);
        }
        if via == Some(Via::Owner) {
            cx.emit(ConversationEvent::ClearUncertain(index));
        }
        cx.notify();
    }

    /// Send message `index` once, on the feedback thread.
    fn deliver(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some((item, target)) = self
            .record
            .as_ref()
            .map(|(item, target)| (item.clone(), target.clone()))
        else {
            return;
        };
        if self.not_sent_origin_mismatch(&self.messages[index]) {
            self.messages[index].delivery = Delivery::NotSent(
                "Written on a different installation or profile lifecycle. Use Edit to send on the current connection, or Discard."
                    .into(),
            );
            self.redraw(cx);
            return;
        }
        if let Some(blocked) = self.replay_block(&self.messages[index]) {
            self.messages[index].delivery = Delivery::Unconfirmed(blocked);
            self.redraw(cx);
            return;
        }
        if self.messages[index].waiting_entry
            && self
                .messages
                .iter()
                .enumerate()
                .any(|(i, m)| i != index && m.waiting_worker_active())
        {
            self.messages[index].delivery = Delivery::NotSent(
                "An earlier submission for this draft is still pending or unconfirmed.".into(),
            );
            self.redraw(cx);
            return;
        }
        // Refuse silent retargeting when a draft recovered from an earlier
        // revision would send one-way feedback referencing a newer revision.
        if let Some(orig_rev) = self.messages[index]
            .stored_anchor
            .as_ref()
            .and_then(|a| a.revision_id.as_deref())
            && orig_rev != item.id.to_string()
        {
            let label = self.messages[index]
                .anchor
                .clone()
                .unwrap_or_else(|| format!("rev #{orig_rev}"));
            self.messages[index].delivery = Delivery::NotSent(format!(
                "This draft was written on {label}. Reopen that revision before sending one-way feedback."
            ));
            self.redraw(cx);
            return;
        }
        let binding = self.draft_binding.clone();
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
        let uncertain =
            message.was_uncertain || matches!(message.delivery, Delivery::Unconfirmed(_));
        message.was_uncertain = uncertain;
        let waiting_id = message.waiting_entry.then(|| message.request_id.clone());
        let request_id = if waiting_id.is_some()
            && drafts::is_expired_idempotency(&message.request_id, drafts::now_ms())
        {
            uuid::Uuid::now_v7().simple().to_string()
        } else {
            message.request_id.clone()
        };
        let sent_request_id = request_id.clone();
        let replace_refused_id = message.persisted_refused_id.clone();
        let text = message.text.clone();
        let anchor_label = message.anchor.clone();
        let expected_target = message.feedback_expected_target.clone();
        let expected_body = message.feedback_expected_body.clone();
        let is_document = matches!(item.content, ReportContent::Document(_));
        let item_id = item.id;
        let author_id = item.author_id.clone().unwrap_or_default();
        let persist_ctx = binding.as_ref().map(|b| {
            let origin = message
                .origin
                .clone()
                .unwrap_or_else(|| Origin::from_identity(&b.origin));
            (b.store.clone(), b.key.clone(), origin)
        });
        if let (Some((profile_id, key, origin)), Some(wid)) = (&persist_ctx, &waiting_id) {
            if let Err(why) = drafts::check_waiting_promotable(profile_id, key, wid) {
                message.delivery = Delivery::NotSent(why.into());
                // What stands in its way may have no row here yet.
                self.sync_draft(cx);
                self.redraw(cx);
                return;
            }
            message.origin = Some(origin.clone());
            message.feedback_item = Some((item_id, is_document, author_id.clone()));
        } else if let Some((profile_id, key, origin)) = &persist_ctx {
            let initial_message = format!("{}\n\n{text}", feedback::reference(&item));
            let outgoing = Outgoing {
                request_id: request_id.clone(),
                origin: origin.clone(),
                was_uncertain: uncertain,
                replay_conflicted: false,
                refused_reason: None,
                payload: OutgoingPayload::FeedbackFallback {
                    item_id,
                    is_document,
                    author_id: author_id.clone(),
                    target_session: expected_target
                        .clone()
                        .unwrap_or_else(|| item.author.clone()),
                    message: expected_body.clone().unwrap_or(initial_message),
                    text: text.clone(),
                    anchor_label: anchor_label.clone(),
                },
            };
            message.feedback_item = Some((item_id, is_document, author_id.clone()));
            if !persist_outgoing(
                message,
                Some((profile_id, key, &outgoing)),
                replace_refused_id.as_deref(),
                uncertain,
            ) {
                self.redraw(cx);
                return;
            }
        }
        let has_persist = persist_ctx.is_some();
        let notify_now = has_persist && waiting_id.is_none();
        let release_on_drop = match (&persist_ctx, &waiting_id) {
            (Some((profile_id, key, _)), Some(wid)) => {
                Some((profile_id.clone(), key.clone(), wid.clone()))
            }
            _ => None,
        };
        message.delivery = Delivery::Sending;
        if notify_now {
            drafts::notify_changed(cx);
        }
        let fallback_settle = if waiting_id.is_none() {
            persist_ctx
                .as_ref()
                .map(|(p, k, _)| (p.clone(), k.clone(), request_id.clone()))
        } else {
            None
        };
        let (sender, worker) = futures::channel::oneshot::channel();
        let queued = feedback_worker().is_some_and(|queue| {
            queue
                .send(Box::new(move || {
                    let started = std::time::Instant::now();
                    let mut verified: Option<(String, String)> = None;
                    let mut promoted = false;
                    let outcome = target.send_with_request_id(
                        &text,
                        &request_id,
                        expected_target.as_deref(),
                        uncertain,
                        |verified_target, exact_message| {
                            if expected_body
                                .as_deref()
                                .is_some_and(|expected| expected != exact_message)
                            {
                                return Err(
                                    "The message payload changed since your earlier attempt. Check with the author before sending again."
                                        .into(),
                                );
                            }
                            verified = Some((verified_target.to_owned(), exact_message.to_owned()));
                            if let Some((profile_id, key, origin)) = &persist_ctx {
                                let final_payload = OutgoingPayload::FeedbackFallback {
                                    item_id,
                                    is_document,
                                    author_id: author_id.clone(),
                                    target_session: verified_target.to_owned(),
                                    message: exact_message.to_owned(),
                                    text: text.clone(),
                                    anchor_label: anchor_label.clone(),
                                };
                                if let Some(wid) = &waiting_id {
                                    let final_outgoing = Outgoing {
                                        request_id: request_id.clone(),
                                        origin: origin.clone(),
                                        was_uncertain: false,
                                        replay_conflicted: false,
                                        refused_reason: None,
                                        payload: final_payload,
                                    };
                                    drafts::promote_waiting(
                                        profile_id,
                                        key,
                                        wid,
                                        final_outgoing,
                                    )
                                    .map_err(str::to_owned)?;
                                    promoted = true;
                                } else {
                                    drafts::update_outgoing_payload(
                                        profile_id,
                                        key,
                                        &request_id,
                                        final_payload.clone(),
                                    );
                                    drafts::persist_before_send(
                                        profile_id,
                                        key,
                                        &request_id,
                                        &final_payload,
                                    )
                                    .map_err(|_| {
                                        drafts::not_saved(uncertain).to_owned()
                                    })?;
                                }
                            }
                            Ok(())
                        },
                    );
                    let mut settlement = RefusalSettlement::Cleared;
                    if (waiting_id.is_none() || promoted)
                        && let Some((profile_id, key, _)) = &persist_ctx
                    {
                        match &outcome {
                            Outcome::Accepted(_) => {
                                drafts::settle_accepted_on_worker(
                                    profile_id,
                                    key,
                                    &request_id,
                                    &[],
                                );
                            }
                            Outcome::Unknown(_) => {
                                drafts::settle_uncertain_on_worker(profile_id, key, &request_id);
                            }
                            Outcome::Refused(_) if uncertain => {
                                drafts::settle_uncertain_on_worker(profile_id, key, &request_id);
                            }
                            Outcome::Refused(why) => {
                                settlement = drafts::settle_refused_on_worker(
                                    profile_id,
                                    key,
                                    &request_id,
                                    None,
                                    Some(why.as_str()),
                                );
                            }
                        }
                    }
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
                    let _ = sender.send((outcome, verified, settlement, promoted));
                }))
                .is_ok()
        });
        // Never started: settled here, since no worker will.
        let unqueued = (!queued).then(|| {
            cx.background_executor().spawn(async move {
                match fallback_settle {
                    Some((profile_id, key, req_id)) => drafts::settle_refused_on_worker(
                        &profile_id,
                        &key,
                        &req_id,
                        None,
                        Some("Could not start sending. Try again."),
                    ),
                    None => RefusalSettlement::Cleared,
                }
            })
        });
        cx.spawn(async move |this, cx| {
            let (outcome, verified, settlement, promoted) = match unqueued {
                // Never started: nothing was sent.
                Some(settled) => (
                    Outcome::Refused("Could not start sending. Try again.".into()),
                    None,
                    settled.await,
                    false,
                ),
                None => worker.await.unwrap_or_else(|_| {
                    (
                        Outcome::Unknown(
                            "The send did not finish. Check with the author before sending again."
                                .into(),
                        ),
                        None,
                        RefusalSettlement::Cleared,
                        false,
                    )
                }),
            };
            if has_persist {
                cx.update(drafts::notify_changed);
            }
            let updated = this.update(cx, |conversation, cx| {
                if promoted {
                    conversation.messages[index].waiting_entry = false;
                    conversation.messages[index].request_id = sent_request_id.clone();
                    conversation.messages[index].follows_record = true;
                }
                conversation.apply_refusal_settlement(index, settlement, &sent_request_id);
                if !uncertain
                    && !conversation.messages[index].waiting_entry
                    && matches!(outcome, Outcome::Refused(_))
                {
                    conversation.messages[index].request_id =
                        uuid::Uuid::now_v7().simple().to_string();
                }
                if conversation.messages[index].waiting_entry
                    && matches!(outcome, Outcome::Refused(_))
                    && let Some(binding) = &conversation.draft_binding
                {
                    drafts::flush_profile_in_background(&binding.store, cx);
                }
                if let Some((verified_target, exact_message)) = verified {
                    conversation.messages[index].feedback_expected_target = Some(verified_target);
                    conversation.messages[index].feedback_expected_body = Some(exact_message);
                }
                conversation.complete(index, outcome, cx);
                conversation.sync_shown(cx);
            });
            if updated.is_err()
                && !promoted
                && let Some((profile_id, key, wid)) = release_on_drop
            {
                cx.update(|cx| {
                    drafts::release_waiting(&profile_id, &key, &[wid], cx);
                    drafts::flush_profile_in_background(&profile_id, cx);
                });
            }
        })
        .detach();
        self.redraw(cx);
    }
}

/// What Core's refusal of `message` means for it. An image no longer
/// kept goes up again on a retry, which is then a new request: the refused
/// one named the old. After an unknown outcome (`uncertain`) no refusal says
/// whether the first attempt was stored, so it stays unknown.
fn refused(message: &mut Message, error: &str, why: String, uncertain: bool) -> Delivery {
    if uncertain {
        message.was_uncertain = true;
        Delivery::Unconfirmed(why)
    } else if error == "unknown_attachment" {
        upload_again(message);
        Delivery::NotSent(why)
    } else {
        // Core would answer the same request with the same refusal, even
        // once its cause, such as too many requests, has passed.
        message.request_id = uuid::Uuid::now_v7().simple().to_string();
        Delivery::NotSent(why)
    }
}

/// After Core refused `message` for naming an image it no longer
/// keeps: upload its images again, under a new request, since the refused
/// one named the old IDs. Those restored after a restart have no bytes left
/// to upload, so they are dropped and named as such.
fn upload_again(message: &mut Message) {
    message.restored_attachments.clear();
    message
        .dropped_images
        .append(&mut message.uploaded_image_labels);
    for picked in &mut message.images {
        picked.uploaded = None;
        picked.upload_request_id = uuid::Uuid::now_v7().simple().to_string();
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

/// Record an outgoing message in draft storage before dispatch. Returns `false`
/// when persistence fails after setting `message.delivery`, so the caller can
/// redraw and abort the send.
fn persist_outgoing(
    message: &mut Message,
    persist_ctx: Option<(&str, &DraftKey, &Outgoing)>,
    replace_refused_id: Option<&str>,
    uncertain: bool,
) -> bool {
    let Some((profile_id, key, outgoing)) = persist_ctx else {
        return true;
    };
    message.origin = Some(outgoing.origin.clone());
    if let Err(why) = drafts::mark_outgoing_replacing_refused(
        profile_id,
        key,
        outgoing.clone(),
        replace_refused_id,
    ) {
        message.delivery = if uncertain {
            Delivery::Unconfirmed(why.into())
        } else {
            Delivery::NotSent(why.into())
        };
        return false;
    }
    message.persisted_refused_id = None;
    message.follows_record = true;
    true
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
