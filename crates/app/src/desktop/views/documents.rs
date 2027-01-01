//! Native navigation around an isolated, explicitly loaded document revision.

pub(super) mod find;
mod media;
mod more;
mod outline;
mod versions;
mod video;

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use agent_interface_roster::{
    videos::{Client, Record, Source},
    views::{
        DocumentBody, DocumentHead, DocumentMetadata, DocumentRevision, DocumentVersion,
        ReportContent, ReportItem, ReportQuery, content,
    },
};
use gpui::{AnyElement, Context, SharedString, Task, Window, div, prelude::*, px};

use super::{
    ViewEvent, ViewPane,
    artifact_web::{Notice, Page, PageSource, Patch, Surface},
    reading::page_colours,
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// A revision as served: its ID and the digest of its stored HTML.
type Revision = (u64, String);

fn revision(metadata: &DocumentMetadata) -> Revision {
    (metadata.id, metadata.content_sha256.clone())
}

#[derive(Default)]
pub(super) struct State {
    /// Metadata of the currently loaded revision; the raw HTML body is owned
    /// only by the in-flight transform worker or `served`, never duplicated here.
    pub loaded: Option<DocumentMetadata>,
    /// The page served for a revision: verified body (memory or staged file)
    /// plus sorted patches and pre-built reply bytes for initial load.
    served: Option<(Revision, Page)>,
    /// Lazy per-figure table, serial worker, and visibility polling for `served`.
    figures: Option<Figures>,
    /// The work scanning a revision's page.
    serving: Option<Serving>,
    pub surface: Rc<RefCell<Surface>>,
    pub error: Option<String>,
    /// Error from the last explicit Document detail read or Refresh.
    /// Cleared only by an explicit read `Ok`, `State::clear()`, or
    /// `refetch(clear = true)` — never by a lightweight history check.
    pub exact_error: Option<&'static str>,
    /// Error from the last lightweight history check; cleared on any healthy
    /// history check so displayed `pane.error` derives from
    /// `feed_error.or(history_error).or(exact_error)` and automatically restores an underlying
    /// exact-read error once a transient or binding-refusal history error clears.
    pub history_error: Option<&'static str>,
    /// Error from the last Reports feed read under an open Document too
    /// large to read, whose feed still polls. Shown first, as a feed read
    /// shows it, so a history check never replaces it.
    pub feed_error: Option<&'static str>,
    /// Whether a parked reveal still needs a healthy history check to confirm
    /// the open revision (retained across transient reveal-history failures so
    /// the next healthy poll still triggers exact validation on older revisions).
    pub pending_reveal_validation: bool,
    /// The open document's newest revision, when newer than the one read.
    newest: Option<u64>,
    /// The check for a newer revision of the open document, by its ID.
    watching: Option<(String, Task<()>)>,
    /// Revisions read as too large to open, by ID, with the metadata they
    /// were read with. Kept while the pane lives, so none is read again.
    too_large: std::collections::HashMap<u64, DocumentMetadata>,
    /// The picture being taken of the open page for its card.
    picturing: Option<Task<()>>,
    /// The Versions menu, while it is open.
    versions: Option<versions::Menu>,
    /// When a press outside closed the Versions menu, so that press does not
    /// open it again on its button.
    versions_dismissed: Option<((), Instant)>,
    /// Whether the More menu is open.
    more: bool,
    /// When a press outside closed the More menu, so that press does not
    /// open it again on its button.
    more_dismissed: Option<((), Instant)>,
    /// The headings of the page served, read as it was made.
    headings: Vec<outline::Heading>,
    /// Whether the Headings menu is open.
    outline: bool,
    /// When a press outside closed the Headings menu, so that press does not
    /// open it again on its button.
    outline_dismissed: Option<((), Instant)>,
    /// The bar that finds text in the page, once it was opened over one.
    find: Option<find::Bar>,
    /// The document whose history could not be read on this visit, by ID:
    /// its bar keeps the older and newer arrows until it is opened again or
    /// read again.
    unversioned: Option<String>,
    /// The newest revision known of a document, by its ID: from the check
    /// for a newer one, its history, or the newest read. Kept across its
    /// revisions, so "Show the newest" goes straight to it, shown with its
    /// own date and writer while it is read.
    head: Option<(String, DocumentVersion)>,
    /// The height under the reader's bar, for the bar's menus.
    pub(super) room: super::reader_bar::Room,
}

/// The work scanning a revision's page. Dropping it stops the scan at its
/// next check.
struct Serving {
    revision: Revision,
    until: crate::code_figures::Until,
    _waiting: Task<()>,
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.until.cancel();
    }
}

/// One serial request sent to the off-thread figure worker.
type FigureJob = (
    usize,
    futures::channel::oneshot::Sender<crate::code_figures::Rendered>,
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GenerationGate {
    /// Callback belongs to an older/replaced generation: ignore without touching state.
    Stale,
    /// Same generation, all figures retired or no observable nodes remain.
    Done,
    /// Same generation, but pane is hidden, parked, or occluded.
    Hidden,
    /// Same generation, visible, live view, unresolved work remains.
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PollAction {
    Done,
    Work,
    WaitForObserver,
    Sleep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ApplyOutcome {
    /// Normal callback received and unresolved figures remain.
    Continue,
    /// Callback timed out or dropped: retire dispatched ID, clear unattempted
    /// batch, and require a fresh lightweight poll before resolving more work.
    Repoll,
    /// Done, paused on hide, or stale generation.
    Stop,
}

/// Per-revision lazy figure state owned by `documents::State`.
struct Figures {
    prepared: Arc<crate::code_figures::Prepared>,
    /// Candidate local folders for Git pointers (empty for peer shares).
    folders: Vec<PathBuf>,
    /// Where the videos it names are read (none for peer shares).
    videos: Option<Arc<dyn Source>>,
    /// The videos that the cards on the page of `generation` open, by figure.
    cards: HashMap<usize, Arc<Record>>,
    /// Active WebView page generation this lazy state is bound to.
    generation: Option<u64>,
    /// Per-figure attempt flags for `generation` (at most one attempt each).
    attempted: Vec<bool>,
    /// Count of retired figures (applied, failed apply, or marked unchanged).
    retired: usize,
    /// True once the renderer reports `PollReply::Done` (zero observable nodes
    /// remaining in the DOM, e.g. template-only markers or all detached).
    terminal: bool,
    /// Remaining figures from the first visible batch (`None` before first
    /// batch or `Done`) for top-card picture gating.
    initial_pending: Option<usize>,
    /// Unprocessed IDs from the most recent poll batch (still unattempted so
    /// they remain eligible across hide/reveal or timeout repoll).
    queued: VecDeque<usize>,
    /// Single already-resolved result retained across hide/reveal for `generation`.
    pending: Option<(usize, crate::code_figures::Rendered)>,
    /// Shared cancellation flag for the single serial off-thread worker.
    cancel: Arc<AtomicBool>,
    /// Lazily spawned serial worker for `generation` (reused across hide/reveal;
    /// cancelled and dropped on clear, close, revision replace, completion, or rebuild).
    worker: Option<std::sync::mpsc::Sender<FigureJob>>,
    /// Active GPUI serial poll/resolve/apply task (only while shown and unresolved).
    polling: Option<Task<()>>,
    /// A notice or reveal may arrive between an empty read and its callback.
    wake_pending: bool,
}

impl Figures {
    fn new(
        prepared: Arc<crate::code_figures::Prepared>,
        folders: Vec<PathBuf>,
        videos: Option<Arc<dyn Source>>,
    ) -> Self {
        let len = prepared.count();
        Self {
            prepared,
            folders,
            videos,
            cards: HashMap::new(),
            generation: None,
            attempted: vec![false; len],
            retired: 0,
            terminal: false,
            initial_pending: None,
            queued: VecDeque::new(),
            pending: None,
            cancel: Arc::new(AtomicBool::new(false)),
            worker: None,
            polling: None,
            wake_pending: false,
        }
    }

    /// Bind this page's lazy state to a freshly loaded WebView generation
    /// (including a same-revision rebuild after a renderer crash).
    fn bind_generation(&mut self, generation: u64) {
        self.stop_all();
        self.generation = Some(generation);
        self.cards.clear();
        self.attempted.fill(false);
        self.retired = 0;
        self.terminal = false;
        self.initial_pending = None;
    }

    /// Pause polling on hide/park/occlusion while preserving the single serial
    /// worker, any single `pending` resolved result, and unattempted `queued`
    /// IDs so reveal resumes cleanly with no repeated Git or overlapping workers.
    fn pause_polling(&mut self) {
        self.polling = None;
    }

    /// Stop polling, drop any pending result, and cancel the serial worker
    /// (used on clear, close, revision replace, crash rebuild, or completion).
    fn stop_all(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.worker = None;
        self.polling = None;
        self.wake_pending = false;
        self.pending = None;
        self.queued.clear();
    }

    fn has_unresolved(&self) -> bool {
        !self.terminal && self.retired < self.prepared.count()
    }

    /// Start one driver or let the existing one know its next empty reply
    /// may predate the wake. Never interrupt a worker read or start a second.
    fn request_wake(&mut self, visible: bool, live: bool, surface_generation: u64) -> bool {
        if !visible
            || !live
            || self.generation != Some(surface_generation)
            || !self.has_unresolved()
        {
            return false;
        }
        self.wake_pending = self.polling.is_some();
        !self.wake_pending
    }

    /// The video that the page of `generation` asks for with `word`: only one
    /// whose card it has, and only while it is the page shown.
    fn asked(
        &self,
        word: &str,
        generation: u64,
        surface_generation: u64,
        live: bool,
    ) -> Option<Arc<Record>> {
        let shown = live && generation == surface_generation;
        let card = self.prepared.opens(word)?;
        (shown && self.generation == Some(generation))
            .then(|| self.cards.get(&card).cloned())
            .flatten()
    }

    fn initial_wait_pending(&self, generation: u64) -> bool {
        self.generation == Some(generation)
            && self.has_unresolved()
            && self.initial_pending != Some(0)
    }

    /// Lazily spawn the single serial off-thread worker for the active
    /// generation when first needed, reusing it across hide/reveal.
    fn ensure_worker(&mut self) -> Option<std::sync::mpsc::Sender<FigureJob>> {
        if let Some(worker) = &self.worker {
            return Some(worker.clone());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let (work_tx, work_rx) = std::sync::mpsc::channel::<FigureJob>();
        let prepared = Arc::clone(&self.prepared);
        let folders = self.folders.clone();
        let videos = self.videos.clone();
        let worker_cancel = Arc::clone(&cancel);
        std::thread::Builder::new()
            .name("document figures".into())
            .spawn(move || {
                let mut resolver =
                    crate::code_figures::Resolver::new(Arc::clone(&prepared), folders);
                while let Ok((id, reply_tx)) = work_rx.recv() {
                    if worker_cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let until = crate::code_figures::Until::with_cancel(
                        Instant::now() + FIGURE_WAIT,
                        Arc::clone(&worker_cancel),
                    );
                    let rendered = match prepared.video(id) {
                        Some((id, caption)) => video::card(id, caption, videos.as_deref(), &until),
                        None => resolver.resolve(id, &until),
                    };
                    if worker_cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let _ = reply_tx.send(rendered);
                }
            })
            .ok()?;
        self.cancel = cancel;
        self.worker = Some(work_tx.clone());
        Some(work_tx)
    }

    /// Pop the next unattempted ID from the bounded poll batch and mark it
    /// attempted so at most one worker request runs at a time.
    fn pop_next_id(&mut self) -> Option<usize> {
        while let Some(id) = self.queued.pop_front() {
            if id < self.attempted.len() && !self.attempted[id] {
                self.attempted[id] = true;
                return Some(id);
            }
        }
        None
    }

    /// Retire `id` once after an apply round-trip. A normal callback continues
    /// draining the batch; a timeout or dropped callback clears the remaining
    /// unattempted batch so a fresh lightweight poll must succeed before
    /// resolving another payload.
    fn finish_apply(&mut self, id: usize, stalled: bool) -> ApplyOutcome {
        if id < self.attempted.len() {
            self.attempted[id] = true;
        }
        if let Some(left) = &mut self.initial_pending {
            *left = left.saturating_sub(1);
        }
        self.retired = self.retired.saturating_add(1).min(self.prepared.count());
        if !self.has_unresolved() {
            return ApplyOutcome::Stop;
        }
        if stalled {
            self.queued.clear();
            return ApplyOutcome::Repoll;
        }
        ApplyOutcome::Continue
    }

    /// Process a parsed renderer poll reply.
    fn handle_poll_reply(&mut self, reply: crate::code_figures::PollReply) -> PollAction {
        match reply {
            crate::code_figures::PollReply::Done => {
                self.terminal = true;
                self.initial_pending = Some(0);
                self.queued.clear();
                PollAction::Done
            }
            crate::code_figures::PollReply::Ids(ids) => {
                let mut added = 0usize;
                for id in ids {
                    if self.queued.len() >= crate::code_figures::POLL_BATCH_LIMIT {
                        break;
                    }
                    if id < self.attempted.len()
                        && !self.attempted[id]
                        && !self.queued.contains(&id)
                    {
                        self.queued.push_back(id);
                        added += 1;
                    }
                }
                if self.initial_pending.is_none() {
                    self.initial_pending = Some(added);
                }
                if added > 0 {
                    PollAction::Work
                } else {
                    PollAction::Sleep
                }
            }
            crate::code_figures::PollReply::Empty if self.wake_pending => PollAction::Work,
            crate::code_figures::PollReply::Empty => PollAction::WaitForObserver,
            crate::code_figures::PollReply::Retry | crate::code_figures::PollReply::Invalid => {
                PollAction::Sleep
            }
        }
    }
}

impl Drop for Figures {
    fn drop(&mut self) {
        self.stop_all();
    }
}

impl State {
    /// Whether a menu of the reader's bar is open over its page.
    pub fn menu_open(&self) -> bool {
        self.versions.is_some() || self.more || self.outline
    }

    #[cfg(test)]
    pub(super) fn open_more_for_test(&mut self) {
        self.more = true;
    }

    pub fn clear(&mut self) {
        self.figures = None;
        self.surface.borrow_mut().clear();
        self.loaded = None;
        self.served = None;
        self.serving = None;
        self.error = None;
        self.exact_error = None;
        self.history_error = None;
        self.feed_error = None;
        self.pending_reveal_validation = false;
        self.newest = None;
        self.watching = None;
        self.picturing = None;
        // The page under it is shown again as the reader next draws.
        self.versions = None;
        self.more = false;
        self.outline = false;
    }

    /// Clear a prior render error and drop any consumed served page so the
    /// next `load()` + `serve()` rebuilds reply bytes off the UI thread.
    pub(super) fn take_error(&mut self) -> bool {
        if self.error.take().is_some() {
            self.served = None;
            true
        } else {
            false
        }
    }

    /// Know `version` of `document` as its newest, unless a newer one is
    /// known already: a check answered late never lowers it, and the same
    /// revision brings its date and writer up to date.
    fn know_head(&mut self, document: &str, version: DocumentVersion) {
        let newer = match &self.head {
            Some((known, head)) => known != document || head.id <= version.id,
            None => true,
        };
        if newer {
            self.head = Some((document.to_owned(), version));
        }
    }

    /// Load `metadata`, and say whether its page has yet to be made. A
    /// changed revision drops the last one's page and its work at once; the
    /// same revision read again keeps them.
    fn load(&mut self, metadata: &DocumentMetadata) -> bool {
        let key = revision(metadata);
        self.loaded = Some(metadata.clone());
        self.know_head(
            &metadata.document_id,
            DocumentVersion {
                id: metadata.id,
                created_at: metadata.created_at.clone(),
                author_name: metadata.author_name.clone(),
                agent_name: metadata.agent_name.clone(),
            },
        );
        let known = |entry: Option<&Revision>| entry == Some(&key);
        if known(self.served.as_ref().map(|(served, _)| served))
            || known(self.serving.as_ref().map(|serving| &serving.revision))
        {
            return false;
        }
        self.figures = None;
        if self.served.take().is_some() {
            self.surface.borrow_mut().clear();
        }
        self.serving = None;
        true
    }

    /// Serve `page` for `key`, if that revision is still the one loaded.
    fn finish(
        &mut self,
        key: Revision,
        page: Page,
        figures: Option<Figures>,
        headings: Vec<outline::Heading>,
    ) -> bool {
        if self.loaded.as_ref().map(revision) != Some(key.clone()) {
            return false;
        }
        self.serving = None;
        self.figures = None;
        self.surface.borrow_mut().clear();
        self.served = Some((key, page));
        self.figures = figures;
        self.headings = headings;
        true
    }

    /// The headings of the page shown, none while it failed.
    fn headings(&self) -> &[outline::Heading] {
        if self.page().is_some() && self.error.is_none() {
            &self.headings
        } else {
            &[]
        }
    }

    /// The page to show: the one served for the revision loaded.
    fn page(&self) -> Option<&Page> {
        let (key, page) = self.served.as_ref()?;
        (self.loaded.as_ref().map(revision).as_ref() == Some(key)).then_some(page)
    }

    fn figure_script(&self) -> Option<Arc<str>> {
        self.figures
            .as_ref()
            .map(|figures| figures.prepared.init_script())
    }

    #[cfg(test)]
    pub(super) fn served_html(&self) -> Option<String> {
        self.page().map(Page::render_for_test)
    }
}

/// How long a loaded page is left to draw itself before its picture is
/// taken, and how long until another try when it was hidden or covered.
const PICTURE_AFTER: Duration = Duration::from_millis(700);

/// Maximum extra wait for initial visible lazy figures to finish before taking
/// the top-card picture (unmeasured bound; avoids indefinite picture delay when
/// a Git figure is slow while letting fast initial figures appear in cards).
const PICTURE_FIGURE_WAIT: Duration = Duration::from_secs(2);

/// Polling step while waiting for initial visible figures before a card picture.
const PICTURE_FIGURE_STEP: Duration = Duration::from_millis(100);

/// How many times a page's picture is tried.
const PICTURE_TRIES: usize = 3;

/// Take a picture of revision `id`'s page at WebView `generation`, now loaded,
/// for its document's card. A page loaded or rebuilt again starts over.
fn picture(pane: &mut ViewPane, id: u64, generation: u64, cx: &mut Context<ViewPane>) {
    // The revision as read, never the list entry it was opened from: a
    // revision stepped to carries its neighbour's digest until read.
    let Some(metadata) = pane
        .documents
        .loaded
        .as_ref()
        .filter(|metadata| metadata.id == id)
        .cloned()
    else {
        return;
    };
    let Some(origin) = pane
        .connection
        .as_ref()
        .map(|connection| super::seen::origin_key(connection.identity()))
    else {
        return;
    };
    // The page's as it loaded: a change of theme from here on drops the picture.
    let colours = page_colours();
    pane.documents.picturing = Some(cx.spawn(async move |pane, cx| {
        for attempt in 0..PICTURE_TRIES {
            cx.background_executor().timer(PICTURE_AFTER).await;
            if attempt == 0 {
                let figure_deadline = Instant::now() + PICTURE_FIGURE_WAIT;
                while Instant::now() < figure_deadline {
                    let Ok(keep_waiting) = pane.update(cx, |pane, _| {
                        let surface = pane.documents.surface.borrow();
                        if surface.page_generation() != generation {
                            return None;
                        }
                        let pending = pane
                            .documents
                            .figures
                            .as_ref()
                            .is_some_and(|f| f.initial_wait_pending(generation));
                        Some(pending)
                    }) else {
                        return;
                    };
                    match keep_waiting {
                        Some(true) => {
                            cx.background_executor().timer(PICTURE_FIGURE_STEP).await;
                        }
                        Some(false) => break,
                        None => return,
                    }
                }
            }
            // Scrolled already: the card keeps the picture of the top it has.
            let Ok(asked) = pane.update(cx, |pane, _| {
                let surface = pane.documents.surface.borrow();
                if surface.page_generation() != generation {
                    return None;
                }
                Some(surface.scrolled())
            }) else {
                return;
            };
            let Some(asked) = asked else {
                return;
            };
            let Some(asked) = asked else {
                continue;
            };
            if asked.await.unwrap_or(true) {
                return;
            }
            let Ok(shot) = pane.update(cx, |pane, _| {
                let surface = pane.documents.surface.borrow();
                let open = surface.page_generation() == generation
                    && pane.documents.page().is_some()
                    && pane
                        .documents
                        .loaded
                        .as_ref()
                        .is_some_and(|open| revision(open) == revision(&metadata));
                open.then(|| surface.picture())
            }) else {
                return;
            };
            // Another revision or generation is open now: its own load pictures it.
            let Some(shot) = shot else {
                return;
            };
            // Hidden or covered now: try once it may be back.
            let Some(shot) = shot else {
                continue;
            };
            let Ok(Some(png)) = shot.await else {
                tracing::warn!(
                    event = "picture_failed",
                    "Could not picture a document's page"
                );
                return;
            };
            // Verify neither generation nor theme changed since the load.
            let Ok(still_current) = pane.update(cx, |pane, _| {
                page_colours() == colours
                    && pane.documents.surface.borrow().page_generation() == generation
                    && pane
                        .documents
                        .loaded
                        .as_ref()
                        .is_some_and(|open| revision(open) == revision(&metadata))
            }) else {
                return;
            };
            if !still_current {
                return;
            }
            // Kept apart from the reader: leaving the page now must not
            // stop the lists hearing of the picture, or the replaced ones
            // being let go.
            let kept = cx
                .background_executor()
                .spawn(async move { super::pictures::keep(&origin, &metadata, colours, &png) });
            cx.spawn(async move |cx| {
                if let Some(gone) = kept.await {
                    cx.update(|cx| super::pictures::taken(gone, cx));
                }
            })
            .detach();
            return;
        }
    }));
}

/// How long each initial off-thread scan (figures, then media lines) waits
/// before leaving that pass's markup as stored.
const SCAN_WAIT: Duration = Duration::from_secs(8);

/// Per-figure resolution deadline on the serial off-thread worker (unmeasured
/// per-figure guard so one stalled figure never starves subsequent figures).
const FIGURE_WAIT: Duration = Duration::from_secs(8);

/// Retry only for loading, unavailable observation, or failed evaluations.
const FIGURE_POLL_INTERVAL: Duration = Duration::from_millis(120);

/// Safety timeout for a single `evaluate_script_with_callback` poll or apply
/// round-trip in case a torn-down WebView drops its callback (unmeasured guard).
const FIGURE_EVAL_TIMEOUT: Duration = Duration::from_secs(2);

enum NextStep {
    Stop,
    Ready {
        id: usize,
        rendered: crate::code_figures::Rendered,
    },
    Resolve {
        id: usize,
        worker: std::sync::mpsc::Sender<FigureJob>,
    },
    Poll(futures::channel::oneshot::Receiver<String>),
}

/// Evaluate whether a callback for `expected_generation` may proceed.
/// Always rejects stale generations FIRST without mutating replacement work.
fn gate_figures(pane: &ViewPane, expected_generation: u64) -> GenerationGate {
    let surface_gen = pane.documents.surface.borrow().page_generation();
    let Some(figures) = &pane.documents.figures else {
        return GenerationGate::Stale;
    };
    if figures.generation != Some(expected_generation) || surface_gen != expected_generation {
        return GenerationGate::Stale;
    }
    if !figures.has_unresolved() {
        return GenerationGate::Done;
    }
    let live = pane.documents.surface.borrow().figures_live();
    if !pane.visible.get() || !live {
        return GenerationGate::Hidden;
    }
    GenerationGate::Active
}

/// Evaluate whether the active driver for `expected_generation` may proceed
/// and apply its lifecycle cleanup (never touching a newer generation).
fn driver_gate(pane: &mut ViewPane, expected_generation: u64) -> GenerationGate {
    let gate = gate_figures(pane, expected_generation);
    match gate {
        GenerationGate::Done => {
            if let Some(figures) = &mut pane.documents.figures {
                figures.stop_all();
            }
        }
        GenerationGate::Hidden => {
            if let Some(figures) = &mut pane.documents.figures {
                figures.pause_polling();
            }
        }
        GenerationGate::Stale | GenerationGate::Active => {}
    }
    gate
}

fn on_page_loaded(pane: &mut ViewPane, id: u64, generation: u64, cx: &mut Context<ViewPane>) {
    if pane.documents.surface.borrow().page_generation() != generation {
        return;
    }
    if !pane
        .documents
        .loaded
        .as_ref()
        .is_some_and(|metadata| metadata.id == id)
    {
        return;
    }
    if let Some(figures) = &mut pane.documents.figures {
        figures.bind_generation(generation);
    }
    pane.documents.surface.borrow().ground_last();
    find::page_loaded(pane, cx);
    arm_figures(pane, cx);
    picture(pane, id, generation, cx);
}

/// The page is in sight again. Hidden, it was asked nothing.
fn page_shown(pane: &mut ViewPane, generation: u64, cx: &mut Context<ViewPane>) {
    if pane.documents.surface.borrow().page_generation() == generation {
        find::page_shown(pane, cx);
        arm_figures(pane, cx);
    }
}

fn wake_figures(pane: &mut ViewPane, generation: u64, cx: &mut Context<ViewPane>) {
    if pane.documents.surface.borrow().page_generation() == generation {
        arm_figures(pane, cx);
    }
}

fn arm_figures(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    let (generation, live) = {
        let surface = pane.documents.surface.borrow();
        (surface.page_generation(), surface.figures_live())
    };
    let visible = pane.visible.get();
    let Some(figures) = &mut pane.documents.figures else {
        return;
    };
    if !figures.request_wake(visible, live, generation) {
        return;
    }
    let poll_script = figures.prepared.poll_script().to_owned();
    let count = figures.prepared.count();

    let task = cx.spawn(async move |pane, cx| {
        loop {
            // 1. Pick the next serial unit of work: a single preserved ready
            // result, the next queued ID to resolve off-thread, or a poll.
            let step = match pane.update(cx, |pane, _| match driver_gate(pane, generation) {
                GenerationGate::Stale | GenerationGate::Done | GenerationGate::Hidden => {
                    NextStep::Stop
                }
                GenerationGate::Active => {
                    if let Some(figures) = &mut pane.documents.figures {
                        if let Some((id, rendered)) = figures.pending.take() {
                            return NextStep::Ready { id, rendered };
                        }
                        if let Some(id) = figures.pop_next_id() {
                            if let Some(worker) = figures.ensure_worker() {
                                return NextStep::Resolve { id, worker };
                            }
                            if let Some(flag) = figures.attempted.get_mut(id) {
                                *flag = false;
                            }
                            figures.pause_polling();
                            return NextStep::Stop;
                        }
                        figures.wake_pending = false;
                    }
                    // Release `surface.borrow()` before any mutable `pane` access.
                    let poll_rx = pane
                        .documents
                        .surface
                        .borrow()
                        .eval_figure_with_callback(generation, &poll_script);
                    match poll_rx {
                        Some(rx) => NextStep::Poll(rx),
                        None => {
                            if let Some(figures) = &mut pane.documents.figures {
                                figures.pause_polling();
                            }
                            NextStep::Stop
                        }
                    }
                }
            }) {
                Ok(step) => step,
                Err(_) => return,
            };

            let (id, rendered) = match step {
                NextStep::Stop => return,
                NextStep::Ready { id, rendered } => (id, rendered),
                NextStep::Resolve { id, worker } => {
                    let (reply_tx, reply_rx) = futures::channel::oneshot::channel();
                    let rendered = if worker.send((id, reply_tx)).is_ok() {
                        reply_rx.await.ok()
                    } else {
                        None
                    };
                    let Some(rendered) = rendered else {
                        let _ = pane.update(cx, |pane, _| {
                            if matches!(
                                gate_figures(pane, generation),
                                GenerationGate::Active | GenerationGate::Hidden
                            ) && let Some(figures) = &mut pane.documents.figures
                            {
                                if let Some(flag) = figures.attempted.get_mut(id) {
                                    *flag = false;
                                }
                                figures.stop_all();
                            }
                        });
                        return;
                    };
                    (id, rendered)
                }
                NextStep::Poll(poll_rx) => {
                    let wait = std::pin::pin!(cx.background_executor().timer(FIGURE_EVAL_TIMEOUT));
                    let raw = match futures::future::select(poll_rx, wait).await {
                        futures::future::Either::Left((Ok(raw), _)) => Some(raw),
                        _ => None,
                    };
                    let action =
                        match pane.update(cx, |pane, _| match driver_gate(pane, generation) {
                            GenerationGate::Stale
                            | GenerationGate::Done
                            | GenerationGate::Hidden => PollAction::Done,
                            GenerationGate::Active => {
                                let Some(raw) = raw else {
                                    return PollAction::Sleep;
                                };
                                let reply = crate::code_figures::parse_poll_reply(&raw, count);
                                let Some(figures) = &mut pane.documents.figures else {
                                    return PollAction::Done;
                                };
                                let action = figures.handle_poll_reply(reply);
                                if action == PollAction::Done {
                                    figures.stop_all();
                                } else if action == PollAction::WaitForObserver {
                                    figures.pause_polling();
                                }
                                action
                            }
                        }) {
                            Ok(action) => action,
                            Err(_) => return,
                        };
                    match action {
                        PollAction::Done | PollAction::WaitForObserver => return,
                        PollAction::Work => continue,
                        PollAction::Sleep => {
                            cx.background_executor().timer(FIGURE_POLL_INTERVAL).await;
                            continue;
                        }
                    }
                }
            };

            match apply_one_figure(&pane, generation, id, rendered, cx).await {
                ApplyOutcome::Continue => {}
                ApplyOutcome::Repoll => {
                    cx.background_executor().timer(FIGURE_POLL_INTERVAL).await;
                }
                ApplyOutcome::Stop => return,
            }
        }
    });
    if let Some(figures) = &mut pane.documents.figures
        && figures.generation == Some(generation)
    {
        figures.polling = Some(task);
    }
}

/// Apply one resolved figure to `generation` via `evaluate_script_with_callback`,
/// awaiting its callback or timeout before returning so at most one payload is
/// dispatched at a time. Never mutates a newer generation; parks the single
/// result on hide for reveal.
async fn apply_one_figure(
    pane: &gpui::WeakEntity<ViewPane>,
    generation: u64,
    id: usize,
    rendered: crate::code_figures::Rendered,
    cx: &mut gpui::AsyncApp,
) -> ApplyOutcome {
    enum ApplyStart {
        Stop,
        Wait(futures::channel::oneshot::Receiver<String>),
    }

    let start = match pane.update(cx, |pane, _| match driver_gate(pane, generation) {
        GenerationGate::Stale | GenerationGate::Done => ApplyStart::Stop,
        GenerationGate::Hidden => {
            if let Some(figures) = &mut pane.documents.figures {
                figures.pending = Some((id, rendered));
            }
            ApplyStart::Stop
        }
        GenerationGate::Active => {
            let script = match &mut pane.documents.figures {
                Some(figures) => {
                    if let crate::code_figures::Rendered::Video { record, .. } = &rendered {
                        figures.cards.insert(id, Arc::clone(record));
                    }
                    figures.prepared.apply_script(id, &rendered)
                }
                None => return ApplyStart::Stop,
            };
            // Drop `surface.borrow()` before any mutable `pane` access.
            let eval_rx = pane
                .documents
                .surface
                .borrow()
                .eval_figure_with_callback(generation, &script);
            match eval_rx {
                Some(rx) => ApplyStart::Wait(rx),
                None => {
                    if let Some(figures) = &mut pane.documents.figures {
                        figures.pending = Some((id, rendered));
                        figures.pause_polling();
                    }
                    ApplyStart::Stop
                }
            }
        }
    }) {
        Ok(start) => start,
        Err(_) => return ApplyOutcome::Stop,
    };

    let ApplyStart::Wait(eval_rx) = start else {
        return ApplyOutcome::Stop;
    };

    let wait = std::pin::pin!(cx.background_executor().timer(FIGURE_EVAL_TIMEOUT));
    let stalled = !matches!(
        futures::future::select(eval_rx, wait).await,
        futures::future::Either::Left((Ok(_), _))
    );

    pane.update(cx, |pane, _| match driver_gate(pane, generation) {
        GenerationGate::Stale | GenerationGate::Done => ApplyOutcome::Stop,
        gate @ (GenerationGate::Hidden | GenerationGate::Active) => {
            let Some(figures) = &mut pane.documents.figures else {
                return ApplyOutcome::Stop;
            };
            let outcome = figures.finish_apply(id, stalled);
            if outcome == ApplyOutcome::Stop {
                figures.stop_all();
            }
            if gate == GenerationGate::Hidden {
                ApplyOutcome::Stop
            } else {
                outcome
            }
        }
    })
    .unwrap_or(ApplyOutcome::Stop)
}

/// Whether the pane shows its loaded Document, with no video in its place.
fn in_front(pane: &ViewPane, cx: &gpui::App) -> bool {
    let loaded = pane.documents.loaded.as_ref().map(|metadata| metadata.id);
    pane.visible.get()
        && pane.shown == super::Shown::Records
        && loaded.is_some()
        && selected(pane).map(|metadata| metadata.id) == loaded
        && pane.videos_shown(cx).is_none()
}

/// Whether the Document is [in front](in_front) with no menu or Chat over it, and
/// nobody writes in the Chat beside it or the find bar, which a video puts away.
fn on_top(pane: &ViewPane, window: &Window, cx: &gpui::App) -> bool {
    let documents = &pane.documents;
    let menu = documents.menu_open()
        || pane.menu_open(cx)
        || pane.share.as_ref().is_some_and(|s| s.read(cx).is_open());
    // A person's press on the page has taken the keys from the Chat before the
    // page asks for anything.
    let chat = pane.conversation.as_ref().is_some_and(|chat| {
        let chat = chat.read(cx);
        chat.panel_is_open() && (chat.covers() || chat.has_focus(window, cx))
    });
    in_front(pane, cx) && !menu && !chat && !find::has_keys(pane, window, cx)
}

/// Open the video the page of `generation` asks for with `word` in its place.
/// The page's own code may be what asks, so it gets no more than that: one of
/// the videos it shows a card of, paused, while nothing else is open here.
fn open_video(
    pane: &mut ViewPane,
    generation: u64,
    word: &str,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) {
    let documents = &pane.documents;
    let asked = documents.figures.as_ref().and_then(|figures| {
        let surface = documents.surface.borrow();
        let live = surface.placing.has_live_view();
        figures.asked(word, generation, surface.page_generation(), live)
    });
    if let Some(record) = asked.filter(|_| on_top(pane, window, cx))
        && let Some(videos) = pane.videos(window, cx)
    {
        // Kept under it at its place, until the reader draws it again.
        pane.documents.surface.borrow_mut().park();
        videos.update(cx, |videos, cx| videos.open(record, false, window, cx));
    }
}

/// How often an open Document checks for a newer revision while it can be seen.
const NEWER_EVERY: Duration = Duration::from_secs(3);

/// The revision after the one read: its known correction, or else a newer
/// revision the check found.
fn next_revision(metadata: &DocumentMetadata, newest: Option<u64>) -> Option<u64> {
    metadata
        .superseded_by
        .or(newest.filter(|newest| *newest > metadata.id))
}

/// Outcome of reconciling a lightweight document history check against an open
/// Document revision.
#[derive(Clone, Debug, PartialEq, Eq)]
enum HistoryOutcome {
    /// Lightweight history check returned the document's newest revision.
    /// `exact` is true when `head.id == shown.id`, proving the shown revision
    /// itself still exists and carrying its current mutable author names.
    Confirmed {
        newest: Option<u64>,
        exact: bool,
        author: Option<(String, Option<String>)>,
    },
    /// On reveal of an older openable revision, `revisions?limit=1` returned a
    /// different revision ID and therefore cannot prove this pinned older
    /// revision still exists; re-validate via the exact revision endpoint.
    NeedsExactValidation { newest: Option<u64> },
    /// Surface a typed banner error: any error on reveal validation, or a
    /// definitive missing-document / binding-refusal failure on periodic polls.
    Failed(&'static str),
    /// Transient periodic history check failure ignored while already visible.
    Ignored,
}

fn reconcile_history(
    shown: &DocumentMetadata,
    read: Result<Option<DocumentHead>, content::Error>,
    validating_reveal: bool,
) -> HistoryOutcome {
    use agent_interface_roster::profiles::Error as ProfileError;
    match read {
        Ok(Some(head)) => {
            let newer = (head.id > shown.id).then_some(head.id);
            if validating_reveal && shown.openable() && head.id != shown.id {
                HistoryOutcome::NeedsExactValidation { newest: newer }
            } else {
                let exact = head.id == shown.id;
                let author = exact.then_some((head.author_name, head.agent_name));
                HistoryOutcome::Confirmed {
                    newest: newer,
                    exact,
                    author,
                }
            }
        }
        Ok(None) => HistoryOutcome::Failed(agent_interface_roster::views::DOCUMENT_NOT_FOUND),
        Err(
            error @ content::Error::Connection(
                ProfileError::BindingRequired | ProfileError::BindingMismatch,
            ),
        ) => HistoryOutcome::Failed(super::source::message(error)),
        Err(error) if validating_reveal && !error.home_is_away() => {
            HistoryOutcome::Failed(super::source::message(error))
        }
        Err(_) => HistoryOutcome::Ignored,
    }
}

/// Apply a [`HistoryOutcome`] to document state, optional open report record,
/// and the pane's error banner. Returns `(changed, needs_refetch)`.
fn apply_history_outcome(
    state: &mut State,
    open_record: &mut Option<ReportItem>,
    pane_error: &mut Option<&'static str>,
    read_at: &mut Option<Instant>,
    outcome: HistoryOutcome,
) -> (bool, bool) {
    match outcome {
        HistoryOutcome::Confirmed {
            newest,
            exact,
            author,
        } => {
            let mut changed = false;
            state.pending_reveal_validation = false;
            state.history_error = None;
            if state.newest != newest {
                state.newest = newest;
                changed = true;
            }
            if exact && let Some((author_name, agent_name)) = author {
                if let Some(loaded) = &mut state.loaded
                    && (loaded.author_name != author_name || loaded.agent_name != agent_name)
                {
                    loaded.author_name = author_name.clone();
                    loaded.agent_name = agent_name.clone();
                    changed = true;
                }
                if let Some(open) = open_record
                    && let ReportContent::Document(meta) = &mut open.content
                    && state
                        .loaded
                        .as_ref()
                        .is_none_or(|loaded| loaded.id == meta.id)
                    && (meta.author_name != author_name || meta.agent_name != agent_name)
                {
                    meta.author_name = author_name;
                    meta.agent_name = agent_name;
                    open.author = meta.author().to_owned();
                    changed = true;
                }
            }
            let next_error = state
                .feed_error
                .or(state.history_error)
                .or(state.exact_error);
            if *pane_error != next_error {
                *pane_error = next_error;
                changed = true;
            }
            if exact && pane_error.is_none() {
                *read_at = Some(Instant::now());
            }
            (changed, false)
        }
        HistoryOutcome::NeedsExactValidation { newest } => {
            let mut changed = false;
            state.pending_reveal_validation = false;
            state.history_error = None;
            if state.newest != newest {
                state.newest = newest;
                changed = true;
            }
            let next_error = state
                .feed_error
                .or(state.history_error)
                .or(state.exact_error);
            if *pane_error != next_error {
                *pane_error = next_error;
                changed = true;
            }
            (changed, true)
        }
        HistoryOutcome::Failed(message) => {
            state.history_error = Some(message);
            let next_error = state
                .feed_error
                .or(state.history_error)
                .or(state.exact_error);
            let changed = *pane_error != next_error;
            *pane_error = next_error;
            (changed, false)
        }
        HistoryOutcome::Ignored => (false, false),
    }
}

/// While `document_id` is open, check its metadata-only history for a newer
/// revision every [`NEWER_EVERY`] the pane can be seen. Its HTML is read
/// only when the person opens that revision. Hidden panes pause their watch
/// timer and resume via [`wake`].
fn watch(pane: &mut ViewPane, document_id: &str, immediate: bool, cx: &mut Context<ViewPane>) {
    if !pane.visible.get() {
        return;
    }
    if !immediate
        && pane
            .documents
            .watching
            .as_ref()
            .is_some_and(|(watched, _)| watched == document_id)
    {
        return;
    }
    let Some(connection) = pane.connection.clone() else {
        return;
    };
    let watched = document_id.to_owned();
    let task = cx.spawn(async move |pane, cx| {
        let mut first = immediate;
        loop {
            if !first {
                cx.background_executor().timer(NEWER_EVERY).await;
            }
            first = false;
            let Ok(visible) = pane.update(cx, |pane, _| {
                if !pane.visible.get() {
                    pane.documents.watching = None;
                    return false;
                }
                true
            }) else {
                return;
            };
            if !visible {
                return;
            }
            let (c, id) = (connection.clone(), watched.clone());
            let read = crate::desktop::profile_reads::read(
                cx.background_executor(),
                &connection,
                move || content::newest_document_head(&c, &id),
            )
            .await
            .unwrap_or(Err(content::Error::Connection(
                agent_interface_roster::profiles::Error::Unavailable,
            )));
            let updated = pane.update(cx, |pane, cx| {
                // One too large to open is shown from its record, unread.
                let Some(shown) = pane
                    .documents
                    .loaded
                    .as_ref()
                    .or_else(|| selected(pane))
                    .cloned()
                else {
                    return;
                };
                if shown.document_id != watched {
                    return;
                }
                if let Ok(Some(head)) = &read {
                    let version = DocumentVersion {
                        id: head.id,
                        created_at: head.created_at.clone(),
                        author_name: head.author_name.clone(),
                        agent_name: head.agent_name.clone(),
                    };
                    pane.documents.know_head(&watched, version);
                }
                let validating_reveal = pane.documents.pending_reveal_validation;
                let outcome = reconcile_history(&shown, read, validating_reveal);
                let (changed, needs_refetch) = apply_history_outcome(
                    &mut pane.documents,
                    &mut pane.reports.open,
                    &mut pane.error,
                    &mut pane.read_at,
                    outcome,
                );
                if needs_refetch && document_source_parked(pane) {
                    pane.refetch(false, cx);
                }
                if changed && pane.visible.get() {
                    cx.notify();
                }
            });
            if updated.is_err() {
                return;
            }
        }
    });
    pane.documents.watching = Some((document_id.to_owned(), task));
}

fn document_source_parked(pane: &ViewPane) -> bool {
    pane.source
        .as_ref()
        .is_some_and(super::source::Source::is_explicit_satisfied)
}

/// Resume document revision watching and refresh pinned documents immediately
/// when a hidden pane becomes visible again.
pub(super) fn wake(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    if !pane.visible.get() {
        return;
    }
    if let Some(document_id) = pane
        .documents
        .loaded
        .as_ref()
        .map(|meta| meta.document_id.clone())
    {
        // Reveal arms `pending_reveal_validation` and runs an immediate
        // history check only when the Document source is parked (satisfied).
        // When an exact read is already in flight or was unsatisfied,
        // `set_active(true)` has already started a fresh exact Document read
        // and we must not abort and restart it via `NeedsExactValidation`.
        let parked = document_source_parked(pane);
        if parked {
            pane.documents.pending_reveal_validation = true;
        }
        watch(pane, &document_id, parked, cx);
    } else {
        watch_unread(pane, cx);
    }
    if pane.shown == super::Shown::Records && pane.reports.open.is_none() {
        check_pins(pane, cx);
    }
    arm_figures(pane, cx);
}

/// A page made, with its figures and its headings.
type Built = (
    Page,
    Option<crate::code_figures::Prepared>,
    Vec<outline::Heading>,
);

/// Off-thread page builder:
/// 1. Figure scan bounded by `figure_until` (`SCAN_WAIT`, or cancel).
/// 2. Media-reference tokenization bounded by a fresh `SCAN_WAIT` sharing the
///    same cancel flag; timeout leaves every media reference as written without
///    affecting assets or figures.
/// 3. Page assembly applying every validated staged asset replacement plus any
///    figure markers and media patches, bounded only by `figure_until.is_cancelled()`
///    (never by either scan deadline).
/// 4. The page's headings, read from what it shows, bounded as assembly is.
fn build_page(
    body: DocumentBody,
    allow_git: bool,
    figure_until: &crate::code_figures::Until,
) -> Option<Result<Built, String>> {
    let mut prepared = crate::code_figures::prepare_body(&body, allow_git, figure_until);
    if figure_until.is_cancelled() {
        return None;
    }
    let mut patches = Vec::new();
    if let DocumentBody::Staged(staged) = &body {
        for reference in staged.asset_refs() {
            patches.push(Patch::Asset {
                range: reference.range.clone(),
                asset_index: reference.asset_index,
                media_type: reference.media_type,
            });
        }
        patches.extend(media::patches(staged, &figure_until.renewed(SCAN_WAIT)));
    }
    if let Some(prepared) = &prepared {
        for (at, text) in prepared.markers() {
            let pos = *at as u64;
            patches.push(Patch::Text {
                range: pos..pos,
                text: text.clone(),
            });
        }
    }
    let source = Arc::new(PageSource::new(body, patches));
    let bytes = match source.render_bytes_checked(&|| !figure_until.is_cancelled()) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return None,
        Err(_) => {
            return Some(Err(
                agent_interface_roster::views::DOCUMENT_TEMP_FAILED.into()
            ));
        }
    };
    if let Some(prepared) = &mut prepared {
        prepared.render_captions(|range| {
            let range = range.start as u64..range.end as u64;
            let caption = source.render_range(range, &|| !figure_until.is_cancelled());
            String::from_utf8(caption.ok()??).ok()
        });
    }
    let headings = outline::headings(&String::from_utf8_lossy(&bytes), &|| {
        !figure_until.is_cancelled()
    })?;
    Some(Ok((Page::new(source, bytes), prepared, headings)))
}

/// Load `document` and, when it is a revision not yet served, scan its HTML
/// for eligible Git pointers and tagged JSON blocks off the UI thread (bounded
/// by [`SCAN_WAIT`]) and assemble the page's reply bytes (including every
/// staged asset, with no time limit) off the UI thread before painting.
pub(super) fn serve(pane: &mut ViewPane, document: &DocumentRevision, cx: &mut Context<ViewPane>) {
    watch(pane, &document.metadata.document_id, false, cx);
    if let Some(connection) = &pane.connection {
        super::pins::keep_document(connection.identity(), &document.metadata, true);
    }
    if !document.metadata.openable() {
        keep_too_large(&mut pane.documents, &mut pane.reports, document);
        pane.refetch(false, cx);
        return;
    }
    if !pane.documents.load(&document.metadata) {
        return;
    }
    let key = revision(&document.metadata);
    let body = document.html.clone();
    // Workspace folders first, so many agents cannot use up the folders read.
    // A copy kept from a peer's share is shown with no code or video read here.
    let allow_git = document.metadata.origin.is_none();
    let mut folders = Vec::new();
    let mut videos = None;
    if allow_git {
        videos = pane
            .connection
            .clone()
            .map(|connection| Arc::new(Client::bound(connection)) as Arc<dyn Source>);
        folders = (pane.folders)(cx);
        folders.extend(pane.agents.folders());
    }
    let (done, scanned) = futures::channel::oneshot::channel();
    let until = crate::code_figures::Until::new(Instant::now() + SCAN_WAIT);
    let worker = until.clone();
    let spawned = std::thread::Builder::new()
        .name("document scan".into())
        .spawn(move || {
            let _ = done.send(build_page(body, allow_git, &worker));
        });
    if spawned.is_err() {
        pane.documents.error = Some(agent_interface_roster::views::DOCUMENT_TEMP_FAILED.into());
        return;
    }
    let made = key.clone();
    let task = cx.spawn(async move |pane, cx| {
        let result = match scanned.await {
            Ok(Some(result)) => result,
            Ok(None) => return,
            Err(_) => Err(agent_interface_roster::views::DOCUMENT_TEMP_FAILED.into()),
        };
        let _ = pane.update(cx, |pane, cx| match result {
            Ok((page, prepared, headings)) => {
                let figures =
                    prepared.map(|prepared| Figures::new(Arc::new(prepared), folders, videos));
                // Hidden, the page is kept and drawn on show.
                if pane.documents.finish(made, page, figures, headings) && pane.visible.get() {
                    cx.notify();
                }
            }
            Err(error) => {
                if pane.documents.loaded.as_ref().map(revision) == Some(made) {
                    pane.documents.serving = None;
                    pane.documents.error = Some(error);
                    if pane.visible.get() {
                        cx.notify();
                    }
                }
            }
        });
    });
    pane.documents.serving = Some(Serving {
        revision: key,
        until,
        _waiting: task,
    });
}

/// The content policy a revision's page is served with: a copy kept from a
/// peer's share runs none of its own scripts.
fn content_policy(metadata: &DocumentMetadata) -> &'static str {
    super::artifact_web::content_policy(metadata.origin.is_none())
}

/// Show `document`, too large to open, with its read size and revision
/// links. It has no page to make, and open as its read metadata, it is not
/// read again, here or when opened again.
fn keep_too_large(
    documents: &mut State,
    reports: &mut super::reports::State,
    document: &DocumentRevision,
) {
    documents.load(&document.metadata);
    documents
        .too_large
        .insert(document.metadata.id, document.metadata.clone());
    reports.open = Some(item(document.metadata.clone()));
}

/// Make `open` the open record, dropping the last Document's page. A
/// revision known to be too large to open is remembered, and opened again
/// as it was last known, so its HTML is never read.
pub(super) fn select(
    documents: &mut State,
    reports: &mut super::reports::State,
    mut open: ReportItem,
) {
    let document_id = |open: &ReportItem| match &open.content {
        ReportContent::Document(metadata) => Some(metadata.document_id.clone()),
        _ => None,
    };
    // Another document, or this one opened again, reads its history again.
    if reports.open.as_ref().and_then(document_id) != document_id(&open) {
        documents.unversioned = None;
    }
    documents.clear();
    if let ReportContent::Document(metadata) = &open.content {
        if !metadata.openable() {
            documents.too_large.insert(metadata.id, metadata.clone());
        } else if let Some(known) = documents.too_large.get(&metadata.id) {
            // Its author and date too, not those of the revision stepped from.
            open = item(known.clone());
        }
    }
    reports.open = Some(open);
}

/// Watch the open Document for a newer revision when no read of its HTML
/// will: one known too large to open.
pub(super) fn watch_unread(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    if let Some(document_id) = selected(pane)
        .filter(|metadata| !metadata.openable())
        .map(|metadata| metadata.document_id.clone())
    {
        watch(pane, &document_id, true, cx);
    }
}

/// Close a menu of the reader's bar. Whether one was open.
pub(super) fn close_menu(pane: &mut ViewPane, cx: &mut Context<ViewPane>) -> bool {
    let versions = versions::close(pane, cx);
    let outline = outline::close(pane, cx);
    more::close(pane, cx) || versions || outline
}

pub(super) fn selected(pane: &ViewPane) -> Option<&DocumentMetadata> {
    match &pane.reports.open.as_ref()?.content {
        ReportContent::Document(metadata) => Some(metadata),
        _ => None,
    }
}

/// The list entry of the revision `metadata` describes.
pub(super) fn item(metadata: DocumentMetadata) -> ReportItem {
    ReportItem {
        id: metadata.id,
        author: metadata.author().to_owned(),
        author_id: Some(metadata.author_id.clone()),
        registered: false,
        created_at: metadata.created_at.clone(),
        conversation_id: None,
        content: ReportContent::Document(metadata),
    }
}

fn begin_pin_check(
    pin_check: &mut Option<u64>,
    pin_checks: &mut u64,
    pin_check_again: &mut bool,
) -> Option<u64> {
    if pin_check.is_some() {
        *pin_check_again = true;
        return None;
    }
    *pin_check_again = false;
    *pin_checks += 1;
    let check = *pin_checks;
    *pin_check = Some(check);
    Some(check)
}

fn finish_pin_check(
    pin_check: &mut Option<u64>,
    pin_check_again: &mut bool,
    check: u64,
    can_recheck: bool,
) -> bool {
    if *pin_check != Some(check) {
        return false;
    }
    *pin_check = None;
    std::mem::take(pin_check_again) && can_recheck
}

/// After the Documents list's first page is read: keep what it shows of
/// pinned documents, and read the newest revision of each pinned document
/// not on it, so the list can show it at the top. A document Core no
/// longer has loses its pin; one that cannot be read now is left out.
pub(super) fn check_pins(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    if !pane.visible.get() {
        return;
    }
    let (Some(connection), Some(super::Data::Reports(page))) = (&pane.connection, &pane.data)
    else {
        return;
    };
    if pane.error.is_some() || !matches!(pane.reports.query, ReportQuery::Documents(None, _)) {
        return;
    }
    if pane.reports.pin_check.is_some() {
        pane.reports.pin_check_again = true;
        return;
    }
    pane.reports.pin_check_again = false;
    let origin = connection.identity().clone();
    let mut listed = std::collections::HashSet::new();
    for item in &page.items {
        if let ReportContent::Document(metadata) = &item.content {
            super::pins::keep_document(&origin, metadata, true);
            listed.insert(metadata.document_id.clone());
        }
    }
    // Only pins the list could show: an author's list shows only theirs.
    let author = match &pane.reports.query {
        ReportQuery::Documents(_, author) => author.clone(),
        _ => None,
    };
    let unlisted: Vec<_> = super::pins::documents(&origin)
        .into_iter()
        .filter(|metadata| !listed.contains(&metadata.document_id))
        .filter(|metadata| author.as_ref().is_none_or(|a| *a == metadata.author_id))
        .collect();
    if unlisted.is_empty() {
        show_pins(pane, Vec::new(), cx);
        return;
    }
    let Some(check) = begin_pin_check(
        &mut pane.reports.pin_check,
        &mut pane.reports.pin_checks,
        &mut pane.reports.pin_check_again,
    ) else {
        return;
    };
    let connection = connection.clone();
    let reads = cx.background_executor().spawn(async move {
        let is_refusal = |error: &content::Error| {
            matches!(
                error,
                content::Error::Connection(
                    agent_interface_roster::profiles::Error::BindingRequired
                        | agent_interface_roster::profiles::Error::BindingMismatch,
                )
            )
        };
        if unlisted.len() <= 1 {
            let mut refusal = None;
            let results = unlisted
                .into_iter()
                .map(|known| {
                    let read = content::newest_document(&connection, &known);
                    if let Err(error) = &read
                        && is_refusal(error)
                    {
                        refusal = Some(*error);
                    }
                    (known.document_id, read)
                })
                .collect::<Vec<_>>();
            return (refusal, results);
        }
        // Bound parallel pin checks to 4 workers so pinned documents resolve
        // in parallel without flooding the Core socket. Any worker seeing
        // a binding refusal records it immediately and stops further reads.
        let refusal = std::sync::Mutex::new(None::<content::Error>);
        let workers = unlisted.len().min(4);
        let chunk_size = unlisted.len().div_ceil(workers);
        let results = std::thread::scope(|scope| {
            let chunks: Vec<_> = unlisted.chunks(chunk_size).collect();
            let handles: Vec<_> = chunks
                .iter()
                .copied()
                .map(|chunk| {
                    let conn = &connection;
                    let refusal = &refusal;
                    scope.spawn(move || {
                        let mut out = Vec::with_capacity(chunk.len());
                        for known in chunk {
                            if refusal.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                                break;
                            }
                            let read = content::newest_document(conn, known);
                            if let Err(error) = &read
                                && is_refusal(error)
                            {
                                let mut slot = refusal.lock().unwrap_or_else(|e| e.into_inner());
                                if slot.is_none() {
                                    *slot = Some(*error);
                                }
                                out.push((known.document_id.clone(), read));
                                break;
                            }
                            out.push((known.document_id.clone(), read));
                        }
                        out
                    })
                })
                .collect();
            let mut all = Vec::with_capacity(unlisted.len());
            for (chunk, handle) in chunks.into_iter().zip(handles) {
                match handle.join() {
                    Ok(part) => all.extend(part),
                    Err(_) => {
                        for known in chunk {
                            all.push((
                                known.document_id.clone(),
                                Err(content::Error::Content(
                                    agent_interface_roster::views::UNAVAILABLE,
                                )),
                            ));
                        }
                    }
                }
            }
            all
        });
        let refusal = *refusal.lock().unwrap_or_else(|e| e.into_inner());
        (refusal, results)
    });
    cx.spawn(async move |pane, cx| {
        let (refusal, reads) = reads.await;
        let _ = pane.update(cx, |pane, cx| {
            // A check a list read has since replaced is dropped.
            if pane.reports.pin_check != Some(check) {
                return;
            }
            let can_recheck = pane.visible.get()
                && pane.shown == super::Shown::Records
                && pane.reports.open.is_none();
            let replay = finish_pin_check(
                &mut pane.reports.pin_check,
                &mut pane.reports.pin_check_again,
                check,
                can_recheck,
            );
            // A binding refusal anywhere in the batch invalidates the check:
            // surface it immediately without forgetting pins or replaying.
            if let Some(refusal) = refusal {
                pane.error = Some(super::source::message(refusal));
                if pane.visible.get() {
                    cx.notify();
                }
                return;
            }
            let mut shown = Vec::new();
            for (document_id, read) in reads {
                match read {
                    Ok(Some(metadata)) => {
                        super::pins::keep_document(&origin, &metadata, false);
                        shown.push(metadata);
                    }
                    Ok(None) => super::pins::forget_document(&origin, &document_id, cx),
                    // Not read now: shown as last read, if it was.
                    Err(_) => shown.extend(
                        pane.reports
                            .pinned
                            .iter()
                            .find(|metadata| metadata.document_id == document_id)
                            .cloned(),
                    ),
                }
            }
            show_pins(pane, shown, cx);
            if replay {
                check_pins(pane, cx);
            }
        });
    })
    .detach();
}

fn show_pins(pane: &mut ViewPane, shown: Vec<DocumentMetadata>, cx: &mut Context<ViewPane>) {
    if pane.reports.pinned != shown {
        pane.reports.pinned = shown;
        if pane.visible.get() {
            cx.notify();
        }
    }
}

pub(super) fn open(pane: &mut ViewPane, metadata: DocumentMetadata, cx: &mut Context<ViewPane>) {
    pane.reports.waiting.drop_links();
    let item = item(metadata);
    if let Some(connection) = &pane.connection {
        super::seen::mark(&item, connection.identity(), cx);
    }
    pane.leave_videos(cx);
    select(&mut pane.documents, &mut pane.reports, item);
    pane.refetch(false, cx);
    watch_unread(pane, cx);
}

/// An arrow of the reader's revision stepper, opening revision `to`; inert
/// at either end.
fn revision_step(
    metadata: &DocumentMetadata,
    id: &'static str,
    icon: &str,
    to: Option<u64>,
    cx: &mut Context<ViewPane>,
) -> gpui::Stateful<gpui::Div> {
    let step = ui::revision_step(id, icon, to.is_some());
    let Some(to) = to else {
        return step;
    };
    let revision = revision_of(metadata, to);
    step.on_click(cx.listener(move |pane, _, _, cx| open(pane, revision.clone(), cx)))
}

/// Revision `to` of `metadata`'s Document, to open. Its date, size and
/// neighbours are its own: unknown until read, which checks them.
fn revision_of(metadata: &DocumentMetadata, to: u64) -> DocumentMetadata {
    let mut revision = metadata.clone();
    revision.id = to;
    revision.created_at = String::new();
    revision.content_bytes = 0;
    revision.supersedes_id = None;
    revision.superseded_by = None;
    revision
}

/// Revision `version` of `metadata`'s Document, to open, shown with its own
/// date and writer while it is read.
fn revision_at(metadata: &DocumentMetadata, version: &DocumentVersion) -> DocumentMetadata {
    let mut revision = revision_of(metadata, version.id);
    revision.created_at = version.created_at.clone();
    revision.author_name = version.author_name.clone();
    revision.agent_name = version.agent_name.clone();
    revision
}

/// Why a Document larger than this app opens is not shown.
fn too_large(bytes: usize) -> String {
    const MB: usize = 1024 * 1024;
    format!(
        "This document is {} MB, more than the {} MB this version of Agent Interface opens. Update Agent Interface to read it.",
        bytes.div_ceil(MB),
        agent_interface_roster::views::DOCUMENT_HTML_LIMIT / MB
    )
}

/// Save the revision read as a file where the person chooses: its stored
/// HTML with its pictures written in. Why it could not be saved shows
/// beside Share.
pub(super) fn save(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    let (Some(page), Some(metadata)) = (pane.documents.page(), pane.documents.loaded.as_ref())
    else {
        return;
    };
    let page = page.clone();
    let shown = super::share_menu::Shown::Document {
        revision_id: metadata.id,
    };
    let directory = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let picker = cx.prompt_for_new_path(&directory, Some(&file_name(&metadata.title)));
    cx.spawn(async move |pane, cx| {
        let written = match picker.await {
            Ok(Ok(Some(path))) => {
                let write = async move { write_file(&page, &path) };
                cx.background_executor().spawn(write).await
            }
            Ok(Ok(None)) => return,
            _ => Err("Could not open the save dialog."),
        };
        if let Err(why) = written {
            let _ = pane.update(cx, |pane, cx| {
                if let Some(share) = &pane.share {
                    share.update(cx, |share, cx| share.not_saved(shown, why.into(), cx));
                }
            });
        }
    })
    .detach();
}

/// A file name for a Document titled `title`, with nothing in it a folder
/// or a file system would read otherwise.
fn file_name(title: &str) -> String {
    let name: String = title
        .chars()
        .map(|ch| {
            if ch.is_control() || "/\\:*?\"<>|".contains(ch) {
                ' '
            } else {
                ch
            }
        })
        .collect();
    let name = name.trim().trim_start_matches('.').trim();
    format!("{}.html", if name.is_empty() { "document" } else { name })
}

/// Write `page` as a file at `path`, whole or not at all.
fn write_file(page: &Page, path: &Path) -> Result<(), &'static str> {
    use std::io::Write;
    const FAILED: &str = "Could not save the file.";
    let bytes = page.file_bytes().map_err(|_| FAILED)?;
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().ok_or(FAILED)?).map_err(|_| FAILED)?;
    file.write_all(&bytes).map_err(|_| FAILED)?;
    file.persist(path).map_err(|_| FAILED)?;
    Ok(())
}

pub(super) fn reader(
    pane: &ViewPane,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    // Drop any rectangle left by a menu or covering chat drawn while no page
    // canvas ran (still loading, error, or too large), before this frame's
    // prepaint.
    pane.documents.room.menu().set(None);
    pane.documents.room.chat().set(None);
    let (t, c) = (tokens(), colors());
    let selected_meta = selected(pane).expect("selected document reader");
    let metadata = pane.documents.loaded.as_ref().unwrap_or(selected_meta);
    let id = metadata.id;
    let narrow = super::reader_bar::narrow(pane);
    let saveable = pane.documents.page().is_some();
    if let Some(share) = &pane.share {
        let shown = super::share_menu::Shown::Document { revision_id: id };
        share.update(cx, |share, cx| {
            share.show(Some(shown), cx);
            share.set_narrow(narrow);
            share.set_saveable(saveable);
            share.set_room(&pane.documents.room);
        });
    }
    let next = next_revision(metadata, pane.documents.newest);
    // Only a newest revision that is known, straight to it: the arrows
    // step one at a time.
    let newest = pane
        .documents
        .head
        .as_ref()
        .filter(|(document, head)| *document == metadata.document_id && head.id > id)
        .map(|(_, head)| {
            let newest = revision_at(metadata, head);
            super::reader_bar::newest_pill("document-newest")
                .on_click(cx.listener(move |pane, _, _, cx| open(pane, newest.clone(), cx)))
        });
    let chat = pane
        .conversation
        .clone()
        .map(|conversation| conversation.update(cx, |c, cx| c.toggle_button(cx)));
    let controls = super::reader_bar::controls()
        .debug_selector(|| "document-header-controls".into())
        .min_w_0()
        .children(newest)
        .children(
            if pane.documents.unversioned.as_ref() == Some(&metadata.document_id) {
                Some(ui::revision_stepper(
                    revision_step(
                        metadata,
                        "document-revision-older",
                        "chevron-left",
                        metadata.supersedes_id,
                        cx,
                    ),
                    format!("rev #{id}"),
                    next.is_none(),
                    revision_step(
                        metadata,
                        "document-revision-newer",
                        "chevron-right",
                        next,
                        cx,
                    ),
                ))
            } else if narrow {
                // In More instead.
                None
            } else {
                Some(versions::control(pane, metadata, cx))
            },
        )
        .children(outline::control(pane, cx))
        .children(super::share_menu::origin_line(metadata.origin.as_ref()))
        .children(pane.share.clone())
        .child(more::control(pane, metadata, narrow, cx))
        .children(chat);
    let fallback = |text: SharedString, color: gpui::Rgba| {
        div()
            .w_full()
            .px(px(t.space.s24))
            .py(px(t.space.s16))
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(ui::column_inner()))
                    .text_color(color)
                    .child(text),
            )
            .into_any_element()
    };
    let body = if !metadata.openable() {
        fallback(too_large(metadata.content_bytes).into(), c.attention_text)
    } else if let Some(error) = &pane.documents.error {
        fallback(error.clone().into(), c.attention_text)
    } else if let Some(page) = pane.documents.page() {
        super::artifact_web::canvas(
            pane.documents.surface.clone(),
            pane.documents.room.menu(),
            pane.documents.room.chat(),
            page.clone(),
            content_policy(metadata),
            pane.documents.figure_script(),
            cx,
            move |notice, window, entity, cx| {
                let _ = match notice {
                    Notice::Focus => entity.update(cx, |_, cx| cx.emit(ViewEvent::Focus)),
                    Notice::Loaded(generation) => {
                        entity.update(cx, |pane, cx| on_page_loaded(pane, id, generation, cx))
                    }
                    Notice::Figures(generation) => {
                        entity.update(cx, |pane, cx| wake_figures(pane, generation, cx))
                    }
                    Notice::Open(generation, word) => window.update(cx, |_, window, cx| {
                        let _ = entity.update(cx, |pane, cx| {
                            open_video(pane, generation, &word, window, cx);
                        });
                    }),
                };
            },
            page_shown,
            move |pane, failed_generation, error, cx| {
                if selected(pane).is_some_and(|metadata| metadata.id == id)
                    && pane.documents.surface.borrow().page_generation() == failed_generation
                {
                    if let Some(figures) = &mut pane.documents.figures
                        && figures.generation == Some(failed_generation)
                    {
                        figures.stop_all();
                    }
                    pane.documents.surface.borrow_mut().clear();
                    pane.documents.error = Some(error);
                    outline::close(pane, cx);
                    cx.notify();
                }
            },
        )
        .size_full()
        .into_any_element()
    } else {
        // A loaded revision is being read from Git: a failed poll's stale
        // error is not about it.
        let message = match pane.documents.loaded {
            Some(_) => "Reading document…",
            None => pane.error.unwrap_or("Reading document…"),
        };
        fallback(message.into(), c.muted)
    };
    let content = div()
        .size_full()
        .flex()
        .flex_col()
        .children(find::row(pane, window, cx))
        .child(
            div()
                .debug_selector(|| "document-page-body".into())
                .flex_1()
                .min_h_0()
                .child(body),
        );
    let covering = pane
        .conversation
        .as_ref()
        .is_some_and(|conversation| conversation.read(cx).covers());
    if covering {
        find::leave_to_chat(pane, window, cx);
    }
    let measure = pane
        .conversation
        .as_ref()
        .map(|conversation| super::conversation::Conversation::measure_pane(conversation, cx));
    let chat_panel = pane.conversation.clone().map(|conversation| {
        if covering {
            div()
                .absolute()
                .inset_0()
                .flex()
                .child(conversation)
                .into_any_element()
        } else {
            conversation.into_any_element()
        }
    });
    let page = div()
        .relative()
        .size_full()
        .flex()
        .children(measure)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .child(content),
        )
        .children(chat_panel);
    let reader = super::reader_bar::Reader {
        title: metadata.title.clone(),
        writer: metadata.author().to_owned(),
        names: None,
        controls,
    };
    super::reader_bar::frame(pane, reader, page, cx)
}

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests {

    use super::*;

    fn document(id: u64, html: &str) -> DocumentRevision {
        DocumentRevision {
            metadata: DocumentMetadata {
                id,
                document_id: "a".repeat(32),
                author_id: "b".repeat(32),
                author_name: "worker".into(),
                agent_name: None,
                title: "Title".into(),
                created_at: "2026-11-19T00:00:00Z".into(),
                content_bytes: html.len(),
                content_sha256: format!("{id:0>64}"),
                supersedes_id: None,
                superseded_by: None,
                summary: None,
                origin: None,
            },
            html: DocumentBody::Memory(Arc::new(html.to_owned())),
        }
    }

    #[test]
    fn expired_figure_scan_still_shows_every_asset_and_staged_figures_match_memory() {
        use agent_interface_roster::views::{StagedAsset, StagedDocument};
        use std::io::Write;

        let dir = tempfile::tempdir().unwrap();
        let html = br#"<img src="{{asset:plot.png}}"><pre data-agent-interface-json="1">[1,2]</pre><img src="{{asset:plot.png}}">"#;
        let png = b"\x89PNGchart";
        let mut file = tempfile::tempfile_in(dir.path()).unwrap();
        file.write_all(html).unwrap();
        file.write_all(png).unwrap();
        let staged = Arc::new(
            StagedDocument::from_file(
                file,
                html.len() as u64,
                vec![StagedAsset {
                    name: "plot.png".into(),
                    offset: html.len() as u64,
                    len: png.len() as u64,
                }],
                Vec::new(),
                &|| true,
            )
            .unwrap(),
        );
        use base64::Engine as _;
        let data_url = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(png)
        );

        // 1. An already-expired figure scan deadline returns no figures, yet
        // every asset is still embedded because assets have no time limit.
        let expired = crate::code_figures::Until::new(Instant::now());
        let (page_expired, figures_expired, _) =
            build_page(DocumentBody::Staged(Arc::clone(&staged)), false, &expired)
                .expect("not cancelled")
                .expect("staged file readable");
        assert!(figures_expired.is_none());
        let rendered_expired = page_expired.render_for_test();
        assert_eq!(rendered_expired.matches(&data_url).count(), 2);
        assert!(!rendered_expired.contains("{{asset:plot.png}}"));

        // 2. A live deadline produces both figure markers and every asset in order.
        let live = crate::code_figures::Until::new(Instant::now() + Duration::from_secs(30));
        let (page_live, figures_live, _) =
            build_page(DocumentBody::Staged(Arc::clone(&staged)), false, &live)
                .expect("not cancelled")
                .expect("staged file readable");
        let prepared = figures_live.expect("json figure prepared");
        assert_eq!(prepared.count(), 1);
        let rendered_live = page_live.render_for_test();
        assert_eq!(rendered_live.matches(&data_url).count(), 2);
        assert!(rendered_live.contains(prepared.marker_attr()));

        // 3. Cancellation stops page building without producing a page.
        let cancelled = crate::code_figures::Until::new(Instant::now() + Duration::from_secs(30));
        cancelled.cancel();
        assert!(build_page(DocumentBody::Staged(staged), false, &cancelled).is_none());
    }

    #[test]
    fn build_page_combines_assets_figures_and_media_without_overlapping_patches() {
        use agent_interface_roster::{
            media::Descriptor,
            views::{StagedAsset, StagedDocument},
        };
        use std::io::Write;

        let commit = "0123456789abcdef0123456789abcdef01234567";
        let html = format!(
            r#"<figure data-agent-interface-code="1" data-repo="owner/name" data-commit="{commit}" data-path="src/a.rs"><figcaption>Clip: {{{{media:demo.webm}}}}</figcaption></figure><pre data-agent-interface-json="1">[1,2]</pre><video poster="{{{{asset:poster.png}}}}" src="{{{{media:demo.webm}}}}"><source src="{{{{asset:poster.png}}}}"></video>"#,
        );
        let png = b"\x89PNGposter";
        let dir = tempfile::tempdir().unwrap();
        let mut file = tempfile::tempfile_in(dir.path()).unwrap();
        file.write_all(html.as_bytes()).unwrap();
        file.write_all(png).unwrap();
        let staged = Arc::new(
            StagedDocument::from_file(
                file,
                html.len() as u64,
                vec![StagedAsset {
                    name: "poster.png".into(),
                    offset: html.len() as u64,
                    len: png.len() as u64,
                }],
                vec![Descriptor {
                    media_id: "019a7b20-1f00-7a52-8b13-6c4d2e9f0a17".into(),
                    name: "demo.webm".into(),
                    mime: "video/webm".into(),
                    size_bytes: 2 * 1024 * 1024,
                    version: "b".repeat(64),
                    availability: "offline".into(),
                }],
                &|| true,
            )
            .unwrap(),
        );

        let live = crate::code_figures::Until::new(Instant::now() + Duration::from_secs(30));
        let (page, prepared, _) = build_page(DocumentBody::Staged(staged), true, &live)
            .expect("not cancelled")
            .expect("no overlapping patches");
        let prepared = prepared.expect("code and json figures prepared");
        assert_eq!(prepared.count(), 2);
        // The view a figure resolves to keeps the caption the page shows.
        let caption = prepared.caption(0).unwrap();
        assert!(caption.starts_with("Clip: <span ") && caption.contains("demo.webm · 2.0 MB"));
        let rendered = page.render_for_test();
        assert_eq!(rendered.matches(prepared.marker_attr()).count(), 2);
        assert_eq!(rendered.matches("data:image/png;base64,").count(), 2);
        assert_eq!(
            rendered
                .matches("demo.webm · 2.0 MB · the machine holding it is offline")
                .count(),
            2
        );
        assert!(rendered.contains(
            r#"<video hidden style="display:none!important" poster="data:image/png;base64,"#
        ));
    }

    #[test]
    fn render_error_keeps_page_until_taken_then_rebuilds_same_revision() {
        let html = "<h1>One</h1><h1>Two</h1>";
        let doc = document(7, html);
        let mut state = State::default();
        assert!(state.load(&doc.metadata));
        assert!(state.finish(
            revision(&doc.metadata),
            Page::from_memory(Arc::new(html.into())),
            None,
            outline::headings(html, &|| true).unwrap(),
        ));
        assert_eq!(state.headings().len(), 2);
        assert!(!state.load(&doc.metadata));
        assert!(!state.take_error());
        assert!(state.page().is_some());

        // While a render error stands, the served page stays retained; once a
        // fresh read clears the error via `take_error`, `load` asks to rebuild
        // the same revision off the UI thread.
        state.error = Some("renderer stopped".into());
        assert!(state.page().is_some());
        assert!(state.headings().is_empty(), "no headings over the error");
        assert!(state.take_error());
        assert!(state.error.is_none());
        assert!(state.page().is_none());
        assert!(state.load(&doc.metadata));
    }

    fn head(id: u64, author_name: &str, agent_name: Option<&str>) -> DocumentHead {
        DocumentHead {
            id,
            created_at: "2026-12-22T09:00:00Z".into(),
            author_name: author_name.into(),
            agent_name: agent_name.map(str::to_owned),
        }
    }

    #[test]
    fn reconcile_history_surfaces_refusal_forbidden_missing_and_validates_older_revisions() {
        use agent_interface_roster::profiles::Error as ProfileError;
        use agent_interface_roster::views::{DOCUMENT_NOT_FOUND, UNAVAILABLE};

        let shown = document(7, "<p>ok</p>").metadata;
        // 1. Healthy reveal of the current revision confirms without detail refetch.
        assert_eq!(
            reconcile_history(&shown, Ok(Some(head(7, "worker", None))), true),
            HistoryOutcome::Confirmed {
                newest: None,
                exact: true,
                author: Some(("worker".into(), None)),
            }
        );
        // 2. Binding refusal surfaces the exact refusal banner wording on both
        // reveal and periodic polls.
        for validating_reveal in [true, false] {
            assert_eq!(
                reconcile_history(
                    &shown,
                    Err(content::Error::Connection(ProfileError::BindingMismatch)),
                    validating_reveal,
                ),
                HistoryOutcome::Failed(
                    "The original profile binding was refused. Reconnect to that profile."
                )
            );
            assert_eq!(
                reconcile_history(
                    &shown,
                    Err(content::Error::Connection(ProfileError::BindingRequired)),
                    validating_reveal,
                ),
                HistoryOutcome::Failed(
                    "The original profile binding was refused. Reconnect to that profile."
                )
            );
        }
        // 3. Forbidden / transient unreadable response surfaces on reveal, but
        // routine 3-second periodic polls ignore single transient failures.
        assert_eq!(
            reconcile_history(&shown, Err(content::Error::Content(UNAVAILABLE)), true),
            HistoryOutcome::Failed(UNAVAILABLE)
        );
        assert_eq!(
            reconcile_history(&shown, Err(content::Error::Content(UNAVAILABLE)), false),
            HistoryOutcome::Ignored
        );
        assert_eq!(
            reconcile_history(
                &shown,
                Err(content::Error::Connection(ProfileError::Unavailable)),
                false,
            ),
            HistoryOutcome::Ignored
        );
        // 4. Missing/deleted document (404 / empty history) surfaces DOCUMENT_NOT_FOUND.
        assert_eq!(
            reconcile_history(&shown, Ok(None), true),
            HistoryOutcome::Failed(DOCUMENT_NOT_FOUND)
        );
        // 5. Older revision on reveal triggers exact-revision validation while recording newer sibling.
        assert_eq!(
            reconcile_history(&shown, Ok(Some(head(9, "worker", None))), true),
            HistoryOutcome::NeedsExactValidation { newest: Some(9) }
        );
        // Periodic 3s poll while already visible only updates the newer-revision notice.
        assert_eq!(
            reconcile_history(&shown, Ok(Some(head(9, "worker", None))), false),
            HistoryOutcome::Confirmed {
                newest: Some(9),
                exact: false,
                author: None,
            }
        );
        // A large local Document still triggers exact validation on the streamed route,
        // while an oversized peer share stays unread.
        let mut too_large = document(7, "").metadata;
        too_large.content_bytes = agent_interface_roster::views::DOCUMENT_HTML_LIMIT + 1;
        assert_eq!(
            reconcile_history(&too_large, Ok(Some(head(9, "worker", None))), true),
            HistoryOutcome::NeedsExactValidation { newest: Some(9) }
        );
        too_large.origin = Some(agent_interface_roster::origin::Origin::Unknown);
        assert_eq!(
            reconcile_history(&too_large, Ok(Some(head(9, "worker", None))), true),
            HistoryOutcome::Confirmed {
                newest: Some(9),
                exact: false,
                author: None,
            }
        );
    }

    #[test]
    fn exact_404_restored_after_binding_refusal_recovery_and_failed_reveal_retries() {
        use agent_interface_roster::profiles::Error as ProfileError;
        use agent_interface_roster::views::{DOCUMENT_NOT_FOUND, UNAVAILABLE};

        let shown = document(7, "<p>older</p>").metadata;
        let mut state = State {
            loaded: Some(shown.clone()),
            exact_error: Some(DOCUMENT_NOT_FOUND),
            ..Default::default()
        };
        let mut open_record = None;
        let mut read_at: Option<Instant> = None;

        // (a) Rev 7 has an exact-read 404, then a later binding refusal occurs,
        // then binding recovers with head 9 -> clearing history_error restores
        // the rev 7 exact 404 banner instead of losing it or keeping the refusal.
        let mut pane_error = Some(DOCUMENT_NOT_FOUND);

        let refusal = reconcile_history(
            &shown,
            Err(content::Error::Connection(ProfileError::BindingMismatch)),
            false,
        );
        let (changed, needs_refetch) = apply_history_outcome(
            &mut state,
            &mut open_record,
            &mut pane_error,
            &mut read_at,
            refusal,
        );
        assert!(changed);
        assert!(!needs_refetch);
        assert_eq!(
            pane_error,
            Some("The original profile binding was refused. Reconnect to that profile.")
        );
        assert_eq!(state.exact_error, Some(DOCUMENT_NOT_FOUND));

        let recovery = reconcile_history(&shown, Ok(Some(head(9, "worker", None))), false);
        let (changed, needs_refetch) = apply_history_outcome(
            &mut state,
            &mut open_record,
            &mut pane_error,
            &mut read_at,
            recovery,
        );
        assert!(changed);
        assert!(!needs_refetch);
        assert_eq!(state.history_error, None);
        assert_eq!(state.exact_error, Some(DOCUMENT_NOT_FOUND));
        assert_eq!(pane_error, Some(DOCUMENT_NOT_FOUND));
        assert!(read_at.is_none());

        // (b) Rev 7 reveal hits a transient history failure -> pending_reveal_validation
        // stays true so the next healthy poll (head 9) triggers NeedsExactValidation.
        let mut reveal_state = State {
            loaded: Some(shown.clone()),
            pending_reveal_validation: true,
            ..Default::default()
        };
        let mut reveal_open = None;
        let mut reveal_error = None;
        let mut reveal_read_at = None;

        let transient = reconcile_history(
            &shown,
            Err(content::Error::Content(UNAVAILABLE)),
            reveal_state.pending_reveal_validation,
        );
        let (changed, needs_refetch) = apply_history_outcome(
            &mut reveal_state,
            &mut reveal_open,
            &mut reveal_error,
            &mut reveal_read_at,
            transient,
        );
        assert!(changed);
        assert!(!needs_refetch);
        assert_eq!(reveal_error, Some(UNAVAILABLE));
        assert!(reveal_state.pending_reveal_validation);

        let next_ok = reconcile_history(
            &shown,
            Ok(Some(head(9, "worker", None))),
            reveal_state.pending_reveal_validation,
        );
        assert_eq!(
            next_ok,
            HistoryOutcome::NeedsExactValidation { newest: Some(9) }
        );
        let (changed, needs_refetch) = apply_history_outcome(
            &mut reveal_state,
            &mut reveal_open,
            &mut reveal_error,
            &mut reveal_read_at,
            next_ok,
        );
        assert!(changed);
        assert!(needs_refetch);
        assert!(!reveal_state.pending_reveal_validation);
        assert_eq!(reveal_state.history_error, None);
        assert_eq!(reveal_error, None);
        assert_eq!(reveal_state.newest, Some(9));

        // Failed explicit Refresh on head rev 7 is also preserved across periodic polls.
        let mut head_state = State {
            loaded: Some(shown.clone()),
            exact_error: Some(UNAVAILABLE),
            ..Default::default()
        };
        let mut head_open = None;
        let mut head_error = Some(UNAVAILABLE);
        let mut head_read_at = None;
        let ok = reconcile_history(&shown, Ok(Some(head(7, "worker", None))), false);
        let (changed, needs_refetch) = apply_history_outcome(
            &mut head_state,
            &mut head_open,
            &mut head_error,
            &mut head_read_at,
            ok,
        );
        assert!(!changed);
        assert!(!needs_refetch);
        assert_eq!(head_error, Some(UNAVAILABLE));
        assert!(head_read_at.is_none());
    }

    #[test]
    fn a_page_opens_only_its_own_cards_and_only_while_it_is_shown() {
        let until = crate::code_figures::Until::new(Instant::now() + Duration::from_secs(30));
        let id = "0123456789abcdef0123456789abcdef";
        let html = format!(
            r#"<pre data-agent-interface-json="1">1</pre><figure data-agent-interface-video="1" data-video="{id}"></figure>"#
        );
        let prepared = Arc::new(crate::code_figures::prepare(&html, true, &until).unwrap());
        let mut figures = Figures::new(Arc::clone(&prepared), Vec::new(), None);
        figures.bind_generation(2);
        // Not yet applied, or without a button.
        assert_eq!(figures.asked(&prepared.word(1), 2, 2, true), None);
        let record = Arc::new(video::tests::record(id));
        figures.cards.insert(1, Arc::clone(&record));
        for (card, generation, surface, live, opens) in [
            (1, 2, 2, true, true),
            // Another kind of figure, and none at all.
            (0, 2, 2, true, false),
            (7, 2, 2, true, false),
            // A page that is gone, and one parked or hidden.
            (1, 1, 2, true, false),
            (1, 1, 1, true, false),
            (1, 2, 2, false, false),
        ] {
            let asked = figures.asked(&prepared.word(card), generation, surface, live);
            let case = format!("card {card}, page {generation} of {surface}, {live}");
            assert_eq!(asked.is_some(), opens, "{case}");
        }
        figures.bind_generation(3);
        assert_eq!(figures.asked(&prepared.word(1), 3, 3, true), None);
    }

    /// The pane has become too narrow for the page and its Chat. What is typed goes
    /// where it is seen.
    #[gpui::test]
    fn the_chat_over_a_find_bar_takes_its_keys(cx: &mut gpui::TestAppContext) {
        use super::super::{Section, test_core::BoundViewHarness};
        let mut harness =
            BoundViewHarness::open_section("doc-find-narrow", Section::Documents, |_| {}, cx);
        let own = document(1, "<p>Boats</p>");
        let wide = gpui::size(px(1200.), px(720.));
        harness.visual.simulate_resize(wide);
        harness.update(|pane, _, cx| {
            pane.stand_in_page_for_test();
            open(pane, own.metadata.clone(), cx);
            serve(pane, &own, cx);
        });
        harness.draw();
        harness.update(|pane, window, cx| {
            let chat = pane.conversation.clone().expect("its Chat");
            chat.update(cx, |chat, cx| chat.open_panel(window, cx));
        });
        harness.draw();
        harness.draw();
        assert!(harness.update(|pane, window, cx| pane.open_find(window, cx)));
        harness.draw();
        // Who has the keys: the bar, the Chat.
        let keys = |harness: &mut BoundViewHarness| {
            harness.update(|pane, window, cx| {
                let chat = pane.conversation.as_ref().unwrap().read(cx);
                assert!(chat.panel_is_open());
                (pane.finds(window, cx), chat.has_focus(window, cx))
            })
        };
        assert_eq!(keys(&mut harness), (true, false), "side by side");
        let narrow = gpui::size(px(414.), px(720.));
        harness.visual.simulate_resize(narrow);
        harness.draw();
        harness.draw();
        assert_eq!(keys(&mut harness), (false, true), "the Chat over the page");

        // It opens by itself with another revision, and the bar takes its place and its keys.
        let next = document(2, "<p>Ships</p>");
        harness.update(|pane, _, cx| {
            open(pane, next.metadata.clone(), cx);
            serve(pane, &next, cx);
        });
        harness.draw();
        harness.draw();
        harness.update(|pane, window, cx| {
            let chat = pane.conversation.clone().unwrap();
            chat.update(cx, |chat, cx| chat.take_keys(window, cx));
        });
        assert_eq!(keys(&mut harness), (false, true), "open again");
        let given = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = given.clone();
        harness.visual.update(|_, cx| {
            cx.on_action(move |_: &crate::desktop::GiveKeysBack, _| seen.set(true));
        });
        assert!(harness.update(|pane, window, cx| pane.open_find(window, cx)));
        harness.visual.run_until_parked();
        assert!(harness.update(|pane, window, cx| pane.finds(window, cx)));
        assert!(!given.get(), "the keys are taken from the bar again");
        harness.finish();
    }

    /// WebKit gives no answer to what it is asked before it has the page.
    #[gpui::test]
    fn text_typed_before_the_page_is_there_is_looked_for_then(cx: &mut gpui::TestAppContext) {
        use super::super::{Section, test_core::BoundViewHarness};
        let mut harness =
            BoundViewHarness::open_section("doc-find-early", Section::Documents, |_| {}, cx);
        let own = document(1, "<p>Boats</p>");
        harness.update(|pane, _, cx| {
            pane.stand_in_page_for_test();
            open(pane, own.metadata.clone(), cx);
            serve(pane, &own, cx);
        });
        harness.draw();
        let asked = |harness: &BoundViewHarness| {
            harness.read(|pane, _| {
                let surface = pane.documents.surface.borrow();
                surface.figure_calls.as_ref().unwrap().take()
            })
        };
        let loaded = |harness: &mut BoundViewHarness| {
            harness.update(|pane, _, cx| {
                let generation = pane.documents.surface.borrow().page_generation();
                on_page_loaded(pane, 1, generation, cx);
            });
            harness.visual.run_until_parked();
        };
        assert!(harness.update(|pane, window, cx| pane.open_find(window, cx)));
        harness.draw();
        loaded(&mut harness);
        let finds = |calls: &[(String, _)]| calls.iter().any(|(call, _)| call.contains("Find("));
        assert!(!finds(&asked(&harness)), "nothing is typed yet");

        harness.visual.simulate_input("boats");
        harness.visual.run_until_parked();
        // Dropped without a word.
        assert!(finds(&asked(&harness)));
        harness.visual.run_until_parked();
        loaded(&mut harness);
        let (last, answer) = asked(&harness).pop().expect("asked again");
        assert!(last.ends_with(r#"Find("boats",false,true)"#), "{last}");
        answer.send("true".into()).unwrap();
        harness.visual.run_until_parked();
        let found = harness.read(|pane, _| pane.documents.find.as_ref().unwrap().found());
        assert_eq!(found, Some(true));

        // Hidden, the page is asked nothing, and once as it is shown again.
        harness.update(|pane, _, _| pane.occlude_web(true));
        harness.visual.simulate_input("s");
        harness.visual.run_until_parked();
        assert!(!finds(&asked(&harness)), "asked while hidden");
        let found = harness.read(|pane, _| pane.documents.find.as_ref().unwrap().found());
        assert_eq!(found, None, "the answer was of another text");
        harness.update(|pane, _, _| pane.occlude_web(false));
        for (expected, case) in [(true, "typed while hidden"), (false, "asked already")] {
            harness.update(|pane, _, cx| {
                let generation = pane.documents.surface.borrow().page_generation();
                page_shown(pane, generation, cx);
            });
            assert_eq!(finds(&asked(&harness)), expected, "{case}");
        }
        harness.update(|pane, _, _| pane.occlude_web(true));
        for _ in 0.."boatss".len() {
            harness.visual.simulate_keystrokes("backspace");
        }
        let found = harness.read(|pane, _| pane.documents.find.as_ref().unwrap().found());
        assert_eq!(found, None, "nothing is looked for");

        // A step to the next place is made up for too.
        let shown = |harness: &mut BoundViewHarness| {
            harness.update(|pane, _, cx| {
                pane.occlude_web(false);
                let generation = pane.documents.surface.borrow().page_generation();
                page_shown(pane, generation, cx);
            });
            asked(harness).pop().map(|(call, _)| call)
        };
        shown(&mut harness);
        harness.visual.simulate_input("boats");
        harness.visual.run_until_parked();
        asked(&harness);
        harness.update(|pane, _, _| pane.occlude_web(true));
        harness.visual.simulate_keystrokes("enter");
        loaded(&mut harness);
        let call = shown(&mut harness).expect("asked again");
        assert!(call.ends_with(r#"Find("boats",false,false)"#), "{call}");
        harness.finish();
    }

    /// Back and Escape leave the Document open under it; another Document or
    /// section ends it. It has no web view here: it is refused as WebM.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_video_opened_from_a_document_goes_back_to_it(cx: &mut gpui::TestAppContext) {
        use super::super::{
            Section,
            test_core::{BoundViewHarness, FakeReply},
        };
        let mut harness = BoundViewHarness::open_section(
            "doc-video",
            Section::Documents,
            |core| {
                let none = serde_json::json!({"items": [], "has_more": false});
                core.route_prefix("GET", "/api/videos?", FakeReply::ok(none));
            },
            cx,
        );
        let own = document(1, "<p>Boats</p>");
        harness.update(|pane, _, cx| {
            open(pane, own.metadata.clone(), cx);
            serve(pane, &own, cx);
        });
        let on_top = |harness: &mut BoundViewHarness| {
            harness.update(|pane, window, cx| super::on_top(pane, window, cx))
        };
        let play = |harness: &mut BoundViewHarness| {
            harness.update(|pane, window, cx| {
                let record = Arc::new(video::tests::record("0123456789abcdef0123456789abcdef"));
                let videos = pane.videos(window, cx).unwrap();
                videos.update(cx, |videos, cx| videos.open(record, false, window, cx));
            });
            harness.draw();
            assert!(harness.read(|pane, cx| pane.open_video_title(cx)).is_some());
            // The Chat is the one about the video, by its key too.
            harness.update(|pane, window, cx| {
                assert!(pane.conversation.is_none());
                let chat = pane.videos.as_ref().unwrap().read(cx).chat().cloned();
                let chat = chat.expect("the video's Chat");
                for is_open in [true, false] {
                    let key = gpui::Keystroke::parse("c").unwrap();
                    assert!(pane.key(&key, window, cx));
                    assert_eq!(chat.read(cx).panel_is_open(), is_open);
                }
            });
            harness.draw();
            // Whatever the page says now changes nothing.
            assert!(!on_top(harness));
        };
        let left = |harness: &BoundViewHarness| {
            harness.read(|pane, cx| {
                let shown = selected(pane).map(|metadata| metadata.id);
                (pane.open_video_title(cx).is_none(), shown)
            })
        };
        assert!(on_top(&mut harness));
        harness.update(|pane, _, cx| pane.open_bar_menu_for_test(cx));
        assert!(!on_top(&mut harness));
        harness.update(|pane, _, cx| pane.close_bar_menu(cx));
        // Nor does it take the place of a find bar that somebody types into.
        harness.update(|pane, window, cx| {
            pane.stand_in_page_for_test();
            assert!(pane.open_find(window, cx));
        });
        assert!(!on_top(&mut harness), "a find bar is typed into");
        harness.update(|_, window, cx| window.blur(cx));
        assert!(on_top(&mut harness), "a find bar only stands there");
        harness.update(|pane, window, cx| {
            assert!(find::escape(pane, window, cx));
            pane.documents.surface.borrow_mut().figure_calls = None;
        });
        // Its Chat lies over a narrow page. Beside a wide one it only counts
        // while somebody writes in it.
        for (width, over) in [(414., true), (1200., false)] {
            harness
                .visual
                .simulate_resize(gpui::size(px(width), px(720.)));
            harness.draw();
            harness.update(|pane, window, cx| {
                let chat = pane.conversation.clone().expect("its Chat");
                chat.update(cx, |chat, cx| chat.open_panel(window, cx));
            });
            harness.draw();
            assert!(!on_top(&mut harness), "written in, {width} wide");
            harness.update(|_, window, cx| window.blur(cx));
            harness.draw();
            assert_eq!(on_top(&mut harness), !over, "open, {width} wide");
            harness.update(|pane, _, cx| {
                let chat = pane.conversation.clone().expect("its Chat");
                chat.update(cx, |chat, cx| chat.request_toggle(cx));
            });
            harness.draw();
            assert!(on_top(&mut harness), "closed, {width} wide");
        }
        play(&mut harness);
        harness.click("reader-back");
        assert_eq!(left(&harness), (true, Some(1)));
        assert!(on_top(&mut harness));
        play(&mut harness);
        let escape = gpui::Keystroke::parse("escape").unwrap();
        assert!(harness.update(|pane, window, cx| pane.key(&escape, window, cx)));
        assert_eq!(left(&harness), (true, Some(1)));

        play(&mut harness);
        harness.update(|pane, _, cx| open(pane, document(2, "").metadata, cx));
        assert_eq!(left(&harness), (true, Some(2)));
        play(&mut harness);
        harness.update(|pane, window, cx| pane.open_section(Section::Videos, window, cx));
        assert_eq!(left(&harness), (true, None));

        // The Escape after the video's closes the Document.
        harness.update(|pane, window, cx| {
            pane.open_section(Section::Documents, window, cx);
            open(pane, own.metadata.clone(), cx);
        });
        play(&mut harness);
        for shown in [Some(1), None] {
            assert!(harness.update(|pane, window, cx| pane.key(&escape, window, cx)));
            assert_eq!(left(&harness), (true, shown));
        }
        harness.finish();
    }

    #[test]
    fn lazy_figures_driver_decisions_and_timeout_repoll() {
        let html: String = (0..20)
            .map(|i| format!(r#"<pre data-agent-interface-json="1">{i}</pre>"#))
            .collect();
        let until = crate::code_figures::Until::new(Instant::now() + Duration::from_secs(30));
        let prepared = Arc::new(crate::code_figures::prepare(&html, false, &until).unwrap());
        let mut figures = Figures::new(prepared, Vec::new(), None);

        assert!(!figures.request_wake(true, true, 1));
        figures.bind_generation(1);
        assert!(figures.worker.is_none());
        assert!(!figures.request_wake(false, true, 1));
        assert!(!figures.request_wake(true, false, 1));
        assert!(!figures.request_wake(true, true, 2));
        assert!(figures.request_wake(true, true, 1));
        assert!(figures.initial_wait_pending(1));

        assert_eq!(
            figures.handle_poll_reply(crate::code_figures::PollReply::Empty),
            PollAction::WaitForObserver
        );
        assert_eq!(
            figures.handle_poll_reply(crate::code_figures::PollReply::Invalid),
            PollAction::Sleep
        );
        assert_eq!(
            figures.handle_poll_reply(crate::code_figures::PollReply::Ids((0..20).collect())),
            PollAction::Work
        );
        assert_eq!(figures.queued.len(), crate::code_figures::POLL_BATCH_LIMIT);
        assert!(figures.attempted.iter().all(|&a| !a));

        // Normal completion retires ID 0 once and keeps the remaining batch.
        assert_eq!(figures.pop_next_id(), Some(0));
        assert!(figures.attempted[0] && !figures.attempted[1]);
        assert_eq!(figures.finish_apply(0, false), ApplyOutcome::Continue);
        assert_eq!(figures.retired, 1);

        // Apply timeout/drop retires ID 1 once, clears the unattempted batch,
        // and blocks further dispatches until a fresh lightweight poll succeeds.
        assert_eq!(figures.pop_next_id(), Some(1));
        assert_eq!(figures.finish_apply(1, true), ApplyOutcome::Repoll);
        assert_eq!(figures.retired, 2);
        assert!(figures.attempted[1] && !figures.attempted[2]);
        assert_eq!(figures.pop_next_id(), None);

        // Fresh poll skips already-attempted IDs and resumes at ID 2.
        assert_eq!(
            figures.handle_poll_reply(crate::code_figures::PollReply::Ids((1..20).collect())),
            PollAction::Work
        );
        assert_eq!(figures.pop_next_id(), Some(2));

        // Rebind to generation 2 cancels prior generation and resets state.
        let gen1_cancel = Arc::clone(&figures.cancel);
        figures.bind_generation(2);
        assert!(gen1_cancel.load(Ordering::Relaxed));
        assert_eq!(figures.retired, 0);
        assert!(figures.attempted.iter().all(|&a| !a));
        assert_eq!(
            figures.handle_poll_reply(crate::code_figures::PollReply::Done),
            PollAction::Done
        );
        assert!(!figures.request_wake(true, true, 2));
        assert!(!figures.initial_wait_pending(2));
    }

    mod view_tests {
        use super::*;
        use crate::desktop::views::{
            Data, Opening, Section, pins, seen,
            test_core::{BoundViewHarness, FakeReply},
        };
        use agent_interface_roster::views::decisions::{Link, Target};
        use serde_json::{Value, json};
        use sha2::{Digest, Sha256};

        fn fixture_doc_41() -> Value {
            serde_json::from_str(include_str!(
                "../../../../roster/src/views/fixtures/document-summary.json"
            ))
            .expect("parse document-summary fixture")
        }

        fn revision_payload(
            id: u64,
            document_id: &str,
            title: &str,
            supersedes_id: Option<u64>,
            superseded_by: Option<u64>,
            html: &str,
        ) -> Value {
            let digest = format!("{:x}", Sha256::digest(html.as_bytes()));
            json!({
                "id": id,
                "document_id": document_id,
                "author_id": "019a7b201f007a528b136c4d2e9f0a17",
                "author_name": "builder",
                "agent_name": "builder",
                "title": title,
                "summary": "Revision summary.",
                "created_at": "2026-11-10T12:00:00Z",
                "content_bytes": html.len(),
                "content_sha256": digest,
                "supersedes_id": supersedes_id,
                "superseded_by": superseded_by,
                "html": html
            })
        }

        fn list_response(items: Vec<Value>) -> Value {
            json!({
                "items": items,
                "has_more": false,
                "next_before_id": null
            })
        }

        /// A copy kept from a peer's share is served with no scripts of its
        /// own and with its code pointers as they came (never touching Git),
        /// while still preparing tagged JSON blocks; the profile's own Document
        /// runs its scripts and prepares both Git and JSON figures lazily.
        #[gpui::test]
        fn a_kept_peer_copy_runs_no_scripts_and_reads_no_code_here(cx: &mut gpui::TestAppContext) {
            use agent_interface_roster::{origin::Origin, profiles::peers::Generation};

            let checkout = tempfile::tempdir().unwrap();
            let (_, commit) = crate::code_figures::repository(
                checkout.path(),
                "https://github.com/Owner/Name.git",
            );
            let git_only = format!(
                r#"<figure data-agent-interface-code="1" data-repo="owner/name" data-commit="{commit}" data-path="a.txt" data-lines="2"></figure>"#
            );
            let mixed = format!(r#"{git_only}<pre data-agent-interface-json="1">[1,2]</pre>"#);
            let share_origin = || {
                Some(Origin::Share {
                    connection: Generation {
                        peer_id: "peer".into(),
                        generation: "1".into(),
                    },
                    share_id: "share".into(),
                    peer_name: None,
                })
            };
            let own = document(1, &mixed);
            let mut peer_git_only = document(2, &git_only);
            peer_git_only.metadata.origin = share_origin();
            let mut peer_mixed = document(3, &mixed);
            peer_mixed.metadata.origin = share_origin();

            let mut harness =
                BoundViewHarness::open_section("doc-peer-copy", Section::Documents, |_| {}, cx);
            let mut served = Vec::new();
            for document in [&own, &peer_git_only, &peer_mixed] {
                let folder = checkout.path().to_owned();
                harness.update(|pane, _, cx| {
                    pane.folders = std::rc::Rc::new(move |_| vec![folder.clone()]);
                    pane.occlude_web(true);
                    select(
                        &mut pane.documents,
                        &mut pane.reports,
                        item(document.metadata.clone()),
                    );
                    serve(pane, document, cx);
                });
                harness.wait_until(|pane, _| pane.documents.page().is_some());
                // The reader paints the page: what its surface serves it with.
                harness.draw();
                harness.read(|pane, _| {
                    if let Some(figures) = &pane.documents.figures {
                        let kept = document.metadata.origin.is_some();
                        assert_eq!(figures.videos.is_none(), kept);
                    }
                });
                served.push(harness.read(|pane, _| {
                    let figure_info = pane
                        .documents
                        .figures
                        .as_ref()
                        .map(|f| (Arc::clone(&f.prepared), f.folders.clone()));
                    (
                        pane.documents.page().unwrap().render_for_test(),
                        pane.documents.surface.borrow().policy().unwrap(),
                        figure_info,
                    )
                }));
            }

            let [
                (own_page, own_policy, own_figures),
                (peer_git_page, peer_git_policy, peer_git_figures),
                (peer_mixed_page, peer_mixed_policy, peer_mixed_figures),
            ] = &served[..]
            else {
                unreachable!();
            };
            // Own document prepares both Git and JSON lazily with checkout folders.
            let (own_prepared, own_folders) = own_figures.as_ref().expect("own figures prepared");
            assert_eq!(own_prepared.count(), 2);
            assert!(!own_folders.is_empty());
            assert!(own_page.contains(own_prepared.marker_attr()));
            let until = crate::code_figures::Until::new(Instant::now() + Duration::from_secs(30));
            let mut own_resolver =
                crate::code_figures::Resolver::new(Arc::clone(own_prepared), own_folders.clone());
            assert!(matches!(
                own_resolver.resolve(0, &until),
                crate::code_figures::Rendered::Html(ref html)
                    if html.contains("<summary>a.txt · lines 2–2</summary>")
            ));
            assert!(matches!(
                own_resolver.resolve(1, &until),
                crate::code_figures::Rendered::Html(ref html) if html.contains("ai-json")
            ));

            // Peer share with Git pointers only prepares no lazy table at all.
            assert!(peer_git_figures.is_none());
            assert_eq!(peer_git_page, &git_only);

            // Peer share with Git + JSON prepares only JSON with empty folders and
            // leaves the Git pointer untouched while peer authored scripts stay off.
            let (peer_prepared, peer_folders) =
                peer_mixed_figures.as_ref().expect("peer json prepared");
            assert_eq!(peer_prepared.count(), 1);
            assert!(peer_folders.is_empty());
            assert!(peer_mixed_page.contains(&git_only));
            let mut peer_resolver =
                crate::code_figures::Resolver::new(Arc::clone(peer_prepared), peer_folders.clone());
            assert!(matches!(
                peer_resolver.resolve(0, &until),
                crate::code_figures::Rendered::Html(ref html) if html.contains("ai-json")
            ));

            let scripted = "script-src 'unsafe-inline' 'unsafe-eval' data: blob:;";
            assert!(own_policy.contains(scripted) && own_policy.contains("worker-src blob:;"));
            for peer_policy in [peer_git_policy, peer_mixed_policy] {
                assert!(
                    peer_policy.contains("script-src 'none';")
                        && peer_policy.contains("worker-src 'none';")
                );
                // Nothing else differs.
                assert_eq!(
                    peer_policy
                        .replace("script-src 'none';", scripted)
                        .replace("worker-src 'none';", "worker-src blob:;"),
                    *own_policy
                );
            }
            harness.finish();
        }

        #[gpui::test]
        fn opening_document_fetches_html_revision_into_reader(cx: &mut gpui::TestAppContext) {
            let doc = fixture_doc_41();
            let rev_id = doc["id"].as_u64().unwrap();
            let doc_id = doc["document_id"].as_str().unwrap().to_owned();
            let list_doc = doc.clone();
            let mut harness = BoundViewHarness::open_section(
                "doc-open-html",
                Section::Documents,
                move |core| {
                    core.route(
                        "GET",
                        "/api/documents?limit=100",
                        FakeReply::ok(list_response(vec![list_doc])),
                    );
                    core.route_document(rev_id, &doc);
                    core.route(
                        "GET",
                        &format!("/api/documents/{doc_id}/revisions?limit=1"),
                        FakeReply::ok(json!({
                            "items": [{
                                "revision_id": rev_id.to_string(),
                                "created_at": "2026-11-09T16:12:05Z",
                                "author_id": "019a7b201f007a528b136c4d2e9f0a17",
                                "author_name": "builder",
                                "agent_name": "builder"
                            }]
                        })),
                    );
                },
                cx,
            );
            harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Reports(_))));

            let since = harness.core.requests().len();
            let meta = harness.read(|pane, _| {
                let Some(Data::Reports(page)) = &pane.data else {
                    panic!("expected documents list");
                };
                match &page.items[0].content {
                    ReportContent::Document(meta) => meta.clone(),
                    _ => panic!("expected document item"),
                }
            });
            harness.update(|pane, _, cx| {
                // Keep native webview occluded in headless test windows so no OS WebView is spawned.
                pane.occlude_web(true);
                open(pane, meta.clone(), cx);
            });
            harness.drive_until_request(since, "GET", &format!("/api/documents/{rev_id}/html"));
            harness.wait_until(|pane, _| {
                pane.documents
                    .loaded
                    .as_ref()
                    .is_some_and(|m| m.id == rev_id)
                    && pane.documents.page().is_some()
            });
            harness.draw();

            let origin = harness
                .read(|pane, _| seen::origin_key(pane.connection.as_ref().unwrap().identity()));
            let (is_seen, _) = seen::lookup(&origin, |s| s.item(&item(meta)));
            assert!(is_seen, "opening a document should mark its revision seen");
            assert!(harness.read(|pane, _| {
                pane.documents
                    .page()
                    .is_some_and(|p| p.render_for_test().contains("How the queue works"))
            }));

            harness.finish();
        }

        #[gpui::test]
        fn stepping_to_older_document_revision_fetches_superseded_id(
            cx: &mut gpui::TestAppContext,
        ) {
            let doc_id = "019a7b2c5d107c3e9a412f6b8c0d1e23";
            let rev41 = fixture_doc_41();
            let rev42 = revision_payload(
                42,
                doc_id,
                "How the queue works",
                Some(41),
                None,
                "<h1>Queue v2</h1>\n",
            );
            let list_doc = rev42.clone();
            let mut harness = BoundViewHarness::open_section(
                "doc-step-older",
                Section::Documents,
                move |core| {
                    core.route(
                        "GET",
                        "/api/documents?limit=100",
                        FakeReply::ok(list_response(vec![list_doc])),
                    );
                    core.route_document(42, &rev42);
                    core.route_document(41, &rev41);
                    core.route(
                        "GET",
                        &format!("/api/documents/{doc_id}/revisions?limit=1"),
                        FakeReply::ok(json!({
                            "items": [{
                                "revision_id": "42",
                                "created_at": "2026-11-10T12:00:00Z",
                                "author_id": "019a7b201f007a528b136c4d2e9f0a17",
                                "author_name": "builder",
                                "agent_name": "builder"
                            }]
                        })),
                    );
                },
                cx,
            );
            harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Reports(_))));

            let meta42 = harness.read(|pane, _| match &pane.data {
                Some(Data::Reports(page)) => match &page.items[0].content {
                    ReportContent::Document(meta) => meta.clone(),
                    _ => panic!("expected document"),
                },
                _ => panic!("expected reports"),
            });
            harness.update(|pane, _, cx| {
                pane.occlude_web(true);
                open(pane, meta42, cx);
            });
            harness.wait_until(|pane, _| {
                pane.documents.loaded.as_ref().is_some_and(|m| m.id == 42)
                    && pane.documents.page().is_some()
            });
            harness.draw();

            let since = harness.core.requests().len();
            let older = harness.read(|pane, _| {
                let current = pane.documents.loaded.as_ref().expect("rev 42 loaded");
                let prev_id = current.supersedes_id.expect("rev 42 supersedes 41");
                revision_of(current, prev_id)
            });
            harness.update(|pane, _, cx| open(pane, older, cx));
            harness.drive_until_request(since, "GET", "/api/documents/41/html");
            harness.wait_until(|pane, _| {
                pane.documents.loaded.as_ref().is_some_and(|m| m.id == 41)
                    && pane.documents.page().is_some()
            });
            harness.draw();

            assert_eq!(
                harness.read(|pane, _| {
                    let loaded = pane.documents.loaded.as_ref().unwrap();
                    next_revision(loaded, pane.documents.newest)
                }),
                Some(42)
            );

            harness.finish();
        }

        #[gpui::test]
        fn idle_web_empty_near_set_stops_figure_requests(cx: &mut gpui::TestAppContext) {
            let mut h =
                BoundViewHarness::open_section("idle-figures", Section::Documents, |_| {}, cx);
            let surface = h.update(|pane, _, cx| {
                let html = r#"<pre data-agent-interface-json="1">[1]</pre>"#;
                let until =
                    crate::code_figures::Until::new(Instant::now() + Duration::from_secs(30));
                let prepared = crate::code_figures::prepare(html, false, &until).unwrap();
                let surface = pane.documents.surface.clone();
                surface.borrow_mut().figure_calls = Some(RefCell::default());
                let mut figures = Figures::new(Arc::new(prepared), Vec::new(), None);
                figures.bind_generation(surface.borrow().page_generation());
                pane.documents.figures = Some(figures);
                arm_figures(pane, cx);
                surface
            });
            h.visual.run_until_parked();
            let page = surface.borrow();
            let calls = page.figure_calls.as_ref().unwrap();
            assert_eq!(calls.borrow().len(), 1);
            calls
                .borrow_mut()
                .pop()
                .unwrap()
                .1
                .send(r#""""#.into())
                .unwrap();
            h.visual.run_until_parked();
            h.visual.executor().advance_clock(Duration::from_secs(1));
            h.visual.run_until_parked();
            assert_eq!(calls.borrow().len(), 0, "nothing came near");
            let generation = page.page_generation();
            drop(page);

            h.update(|pane, _, cx| {
                wake_figures(pane, generation.wrapping_sub(1), cx);
                assert!(pane.documents.figures.as_ref().unwrap().polling.is_none());
                pane.occlude_web(true);
                wake_figures(pane, generation, cx);
                assert!(pane.documents.figures.as_ref().unwrap().polling.is_none());
                pane.occlude_web(false);
                wake_figures(pane, generation, cx);
            });
            h.visual.run_until_parked();
            let page = surface.borrow();
            let calls = page.figure_calls.as_ref().unwrap();
            assert_eq!(calls.borrow().len(), 1, "reveal reads immediately");
            h.update(|pane, _, cx| {
                for _ in 0..100 {
                    wake_figures(pane, generation, cx);
                }
            });
            calls
                .borrow_mut()
                .pop()
                .unwrap()
                .1
                .send(r#""""#.into())
                .unwrap();
            h.visual.run_until_parked();
            assert_eq!(
                calls.borrow().len(),
                1,
                "coalesce wakes racing the empty reply"
            );
            calls
                .borrow_mut()
                .pop()
                .unwrap()
                .1
                .send(r#""""#.into())
                .unwrap();
            h.visual.run_until_parked();
            assert!(calls.borrow().is_empty());
            drop(page);
            h.finish();
        }

        #[gpui::test]
        fn lazy_figures_wake_while_driving_hidden_and_stale_generation(
            cx: &mut gpui::TestAppContext,
        ) {
            let mut harness = BoundViewHarness::open_section(
                "doc-lazy-figures-gate",
                Section::Documents,
                |_| {},
                cx,
            );
            let html = r#"<pre data-agent-interface-json="1">[1]</pre><pre data-agent-interface-json="1">[2]</pre>"#;
            let until = crate::code_figures::Until::new(Instant::now() + Duration::from_secs(30));
            let prepared = Arc::new(crate::code_figures::prepare(html, false, &until).unwrap());

            let done = Arc::new(AtomicBool::new(false));
            let stale_stopped = Arc::new(AtomicBool::new(false));
            let hidden_stopped = Arc::new(AtomicBool::new(false));
            let done_task = Arc::clone(&done);
            let stale_task = Arc::clone(&stale_stopped);
            let hidden_task = Arc::clone(&hidden_stopped);

            let (current_gen, cancel_before) = harness.update(|pane, _, cx| {
                pane.occlude_web(true);
                pane.documents.surface.borrow_mut().clear();
                let current_gen = pane.documents.surface.borrow().page_generation();
                let mut figures = Figures::new(Arc::clone(&prepared), Vec::new(), None);
                figures.bind_generation(current_gen);

                // External wake while occluded and driving must be a pure no-op:
                // it must not drop the active polling task or spawn a worker.
                let (keep_tx, keep_rx) = futures::channel::oneshot::channel::<()>();
                figures.polling = Some(cx.spawn(async move |_, _| {
                    let _ = keep_rx.await;
                }));
                pane.documents.figures = Some(figures);
                arm_figures(pane, cx);
                let figures = pane.documents.figures.as_mut().expect("figures intact");
                assert!(figures.polling.is_some());
                assert!(figures.worker.is_none());
                assert!(keep_tx.send(()).is_ok());
                figures.polling = None;

                // Spawn worker for current_gen and test stale + hidden apply paths.
                assert!(figures.ensure_worker().is_some());
                let cancel = Arc::clone(&figures.cancel);
                let stale_gen = current_gen.wrapping_sub(1);
                cx.spawn(async move |pane, cx| {
                    let stale = apply_one_figure(
                        &pane,
                        stale_gen,
                        0,
                        crate::code_figures::Rendered::Html("<div>stale</div>".into()),
                        cx,
                    )
                    .await;
                    stale_task.store(stale == ApplyOutcome::Stop, Ordering::Relaxed);
                    let hidden = apply_one_figure(
                        &pane,
                        current_gen,
                        0,
                        crate::code_figures::Rendered::Html("<div>ready</div>".into()),
                        cx,
                    )
                    .await;
                    hidden_task.store(hidden == ApplyOutcome::Stop, Ordering::Relaxed);
                    done_task.store(true, Ordering::Relaxed);
                })
                .detach();
                (current_gen, cancel)
            });

            harness.wait_until(|_, _| done.load(Ordering::Relaxed));
            assert!(stale_stopped.load(Ordering::Relaxed));
            assert!(hidden_stopped.load(Ordering::Relaxed));

            // Newer generation's worker stayed intact; hidden apply preserved
            // the single ready result without retiring it prematurely.
            harness.read(|pane, _| {
                let figures = pane.documents.figures.as_ref().expect("figures intact");
                assert_eq!(figures.generation, Some(current_gen));
                assert!(figures.worker.is_some());
                assert!(!cancel_before.load(Ordering::Relaxed));
                assert!(matches!(
                    figures.pending,
                    Some((0, crate::code_figures::Rendered::Html(_)))
                ));
                assert_eq!(figures.retired, 0);
                assert!(figures.attempted.iter().all(|&a| !a));
            });

            harness.finish();
        }

        #[gpui::test]
        fn closing_document_reader_returns_to_documents_list(cx: &mut gpui::TestAppContext) {
            let doc = fixture_doc_41();
            let doc_id = doc["document_id"].as_str().unwrap().to_owned();
            let list_doc = doc.clone();
            let mut harness = BoundViewHarness::open_section(
                "doc-close-reader",
                Section::Documents,
                move |core| {
                    core.route(
                        "GET",
                        "/api/documents?limit=100",
                        FakeReply::ok(list_response(vec![list_doc])),
                    );
                    core.route_document(41, &doc);
                    core.route(
                        "GET",
                        &format!("/api/documents/{doc_id}/revisions?limit=1"),
                        FakeReply::ok(json!({ "items": [] })),
                    );
                },
                cx,
            );
            harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Reports(_))));

            let meta = harness.read(|pane, _| match &pane.data {
                Some(Data::Reports(page)) => match &page.items[0].content {
                    ReportContent::Document(meta) => meta.clone(),
                    _ => panic!("expected document"),
                },
                _ => panic!("expected reports"),
            });
            harness.update(|pane, _, cx| {
                pane.occlude_web(true);
                open(pane, meta, cx);
            });
            harness.wait_until(|pane, _| pane.documents.loaded.is_some());
            harness.draw();

            let since = harness.core.requests().len();
            let escape = gpui::Keystroke::parse("escape").unwrap();
            harness.update(|pane, window, cx| assert!(pane.key(&escape, window, cx)));
            harness.drive_until_request(since, "GET", "/api/documents?limit=100");
            harness.wait_until(|pane, _| {
                pane.reports.open.is_none() && matches!(pane.data, Some(Data::Reports(_)))
            });
            harness.draw();

            assert!(harness.read(|pane, _| pane.documents.loaded.is_none()));
            harness.finish();
        }

        #[gpui::test]
        fn text_is_found_in_the_page_shown(cx: &mut gpui::TestAppContext) {
            let doc = fixture_doc_41();
            let doc_id = doc["document_id"].as_str().unwrap().to_owned();
            let list_doc = doc.clone();
            let mut harness = BoundViewHarness::open_section(
                "doc-find",
                Section::Documents,
                move |core| {
                    core.route(
                        "GET",
                        "/api/documents?limit=100",
                        FakeReply::ok(list_response(vec![list_doc])),
                    );
                    core.route_document(41, &doc);
                    core.route(
                        "GET",
                        &format!("/api/documents/{doc_id}/revisions?limit=1"),
                        FakeReply::ok(json!({ "items": [] })),
                    );
                },
                cx,
            );
            harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Reports(_))));
            let meta = harness.read(|pane, _| match &pane.data {
                Some(Data::Reports(page)) => match &page.items[0].content {
                    ReportContent::Document(meta) => meta.clone(),
                    _ => panic!("expected document"),
                },
                _ => panic!("expected reports"),
            });
            harness.update(|pane, window, cx| {
                assert!(!pane.open_find(window, cx), "a list has no page");
                pane.documents.surface.borrow_mut().figure_calls = Some(RefCell::default());
                open(pane, meta, cx);
            });
            harness.wait_until(|pane, _| pane.documents.page().is_some());
            harness.draw();
            assert!(harness.update(|pane, window, cx| pane.open_find(window, cx)));
            harness.draw();
            let bar = harness.visual.debug_bounds("find-in-document").unwrap();
            let page = harness.visual.debug_bounds("document-page-body").unwrap();
            assert!(bar.bottom() <= page.origin.y, "{bar:?} over {page:?}");

            // What the page is asked, by its last words, and its answers.
            let asked = |harness: &BoundViewHarness| {
                harness.read(|pane, _| {
                    let surface = pane.documents.surface.borrow();
                    surface.figure_calls.as_ref().unwrap().take()
                })
            };
            let found = |harness: &BoundViewHarness| {
                harness.read(|pane, _| pane.documents.find.as_ref().unwrap().found())
            };
            harness.visual.simulate_input("qu\"");
            harness.visual.run_until_parked();
            let mut calls = asked(&harness);
            let (last, answer) = calls.pop().unwrap();
            assert!(last.ends_with(r#"("qu\"",false,true)"#), "{last}");
            // An answer for less than what stands there by now says nothing.
            for (_, early) in calls {
                let _ = early.send("false".into());
            }
            harness.visual.run_until_parked();
            assert_eq!(found(&harness), None);
            answer.send("true".into()).unwrap();
            harness.visual.run_until_parked();
            assert_eq!(found(&harness), Some(true));
            for (key, step) in [
                ("enter", "false,false)"),
                ("shift-enter", "true,false)"),
                ("up", "true,false)"),
                ("down", "false,false)"),
            ] {
                harness.visual.simulate_keystrokes(key);
                harness.visual.run_until_parked();
                let (last, answer) = asked(&harness).pop().unwrap();
                assert!(last.ends_with(step), "{key}: {last}");
                answer.send("false".into()).unwrap();
            }
            harness.visual.run_until_parked();
            assert_eq!(found(&harness), Some(false));

            // The reader's Escape closes the bar before the Document.
            let escape = gpui::Keystroke::parse("escape").unwrap();
            assert!(harness.update(|pane, window, cx| pane.key(&escape, window, cx)));
            harness.draw();
            assert!(harness.visual.debug_bounds("find-in-document").is_none());
            assert!(harness.read(|pane, _| selected(pane).is_some()));

            // It goes with the page it was opened over.
            assert!(harness.update(|pane, window, cx| pane.open_find(window, cx)));
            harness.update(|pane, _, cx| {
                pane.documents.surface.borrow_mut().clear();
                cx.notify();
            });
            harness.draw();
            assert!(harness.visual.debug_bounds("find-in-document").is_none());
            harness.finish();
        }

        #[cfg(debug_assertions)]
        #[gpui::test]
        fn opened_document_elevates_controls_centers_bar_and_documents_tab_closes_reader(
            cx: &mut gpui::TestAppContext,
        ) {
            let doc = fixture_doc_41();
            let rev_id = doc["id"].as_u64().unwrap();
            let doc_id = doc["document_id"].as_str().unwrap().to_owned();
            let author_id = doc["author_id"].as_str().unwrap().to_owned();
            let filtered_path =
                format!("/api/documents?limit=100&before_id=42&author_id={author_id}");
            let list_doc = doc.clone();
            let filtered_doc = doc.clone();
            let filtered_route = filtered_path.clone();
            let mut harness = BoundViewHarness::open_section(
                "doc-header-cleanup",
                Section::Documents,
                move |core| {
                    core.route(
                        "GET",
                        "/api/documents?limit=100",
                        FakeReply::ok(list_response(vec![list_doc])),
                    );
                    core.route(
                        "GET",
                        &filtered_route,
                        FakeReply::ok(list_response(vec![filtered_doc])),
                    );
                    core.route_document(rev_id, &doc);
                    core.route(
                        "GET",
                        &format!("/api/documents/{doc_id}/revisions?limit=1"),
                        FakeReply::ok(json!({
                            "items": [{
                                "revision_id": rev_id.to_string(),
                                "created_at": "2026-11-09T16:12:05Z",
                                "author_id": "019a7b201f007a528b136c4d2e9f0a17",
                                "author_name": "builder",
                                "agent_name": "builder"
                            }]
                        })),
                    );
                },
                cx,
            );
            harness
                .visual
                .simulate_resize(gpui::size(px(1600.0), px(900.0)));
            harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Reports(_))));
            harness.draw();

            let list_bar = harness
                .visual
                .debug_bounds("reports-bar")
                .expect("Documents list bar bounds");
            assert!(
                list_bar.size.width > px(tokens().size.list_width),
                "list bar should span the 1600px pane, past the old column: {list_bar:?}"
            );

            let meta = harness.read(|pane, _| match &pane.data {
                Some(Data::Reports(page)) => match &page.items[0].content {
                    ReportContent::Document(meta) => meta.clone(),
                    _ => panic!("expected document"),
                },
                _ => panic!("expected reports"),
            });
            harness.update(|pane, _, cx| {
                pane.reports.query = ReportQuery::Documents(Some(42), Some(author_id.clone()));
                pane.reports
                    .previous
                    .push(ReportQuery::Documents(None, Some(author_id.clone())));
                pane.occlude_web(true);
                open(pane, meta, cx);
            });
            harness.wait_until(|pane, _| {
                pane.documents
                    .loaded
                    .as_ref()
                    .is_some_and(|m| m.id == rev_id)
                    && pane.documents.page().is_some()
            });
            harness.draw();

            let open_bar = harness
                .visual
                .debug_bounds("reader-bar")
                .expect("opened document bar bounds");
            let controls = harness
                .visual
                .debug_bounds("document-header-controls")
                .expect("elevated document header controls");
            let more = harness
                .visual
                .debug_bounds("document-more")
                .expect("More button");
            let docs_tab = harness
                .visual
                .debug_bounds("reader-back")
                .expect("Back to Documents in the reader bar");

            assert_eq!(
                open_bar.origin.x, list_bar.origin.x,
                "opened document bar should start where the Documents list's does"
            );
            assert_eq!(
                open_bar.size.width, list_bar.size.width,
                "opened document bar width should match Documents list width"
            );
            assert!(
                controls.origin.y >= open_bar.origin.y && controls.bottom() <= open_bar.bottom(),
                "document controls should sit inside the top bar: controls={controls:?} bar={open_bar:?}"
            );
            assert!(
                more.origin.y >= open_bar.origin.y && more.bottom() <= open_bar.bottom(),
                "More should sit inside the top bar"
            );

            let since = harness.core.requests().len();
            harness
                .visual
                .simulate_click(docs_tab.center(), gpui::Modifiers::none());
            harness.drive_until_request(since, "GET", &filtered_path);
            harness.wait_until(|pane, _| {
                pane.reports.open.is_none()
                    && pane.documents.loaded.is_none()
                    && matches!(pane.data, Some(Data::Reports(_)))
            });
            harness.draw();
            assert_eq!(
                harness.read(|pane, _| (pane.reports.query.clone(), pane.reports.previous.clone())),
                (
                    ReportQuery::Documents(Some(42), Some(author_id.clone())),
                    vec![ReportQuery::Documents(None, Some(author_id))]
                ),
                "clicking Documents while reading must preserve originating author filter and page history"
            );

            assert!(
                harness
                    .visual
                    .debug_bounds("document-header-controls")
                    .is_none(),
                "document header controls should disappear after returning to list"
            );
            harness.finish();
        }

        #[gpui::test]
        fn pinned_unlisted_document_fetches_newest_revision_metadata(
            cx: &mut gpui::TestAppContext,
        ) {
            let listed = fixture_doc_41();
            let unlisted_id = "019a7b2c5d107c3e9a412f6b8c0d1e88";
            let pinned_meta: DocumentMetadata = serde_json::from_value(revision_payload(
                10,
                unlisted_id,
                "Pinned older architecture note",
                None,
                None,
                "<p>v1</p>",
            ))
            .unwrap();

            let mut harness = BoundViewHarness::open_section(
                "doc-unlisted-pin",
                Section::Documents,
                move |core| {
                    core.route(
                        "GET",
                        "/api/documents?limit=100",
                        FakeReply::ok(list_response(vec![listed])),
                    );
                    core.route(
                        "GET",
                        &format!("/api/documents/{unlisted_id}/revisions?limit=1"),
                        FakeReply::ok(json!({
                            "items": [{
                                "revision_id": "15",
                                "created_at": "2026-11-11T09:00:00Z",
                                "author_id": "019a7b201f007a528b136c4d2e9f0a17",
                                "author_name": "builder",
                                "agent_name": "builder"
                            }]
                        })),
                    );
                },
                cx,
            );
            harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Reports(_))));

            // Pin a document that is absent from the first page, then trigger pin check.
            let since = harness.core.requests().len();
            harness.update(|pane, _, cx| {
                let origin = pane.connection.as_ref().unwrap().identity().clone();
                pins::toggle_document(&origin, &pinned_meta, cx);
                check_pins(pane, cx);
            });
            harness.drive_until_request(
                since,
                "GET",
                &format!("/api/documents/{unlisted_id}/revisions?limit=1"),
            );
            harness.wait_until(|pane, _| {
                pane.reports
                    .pinned
                    .iter()
                    .any(|m| m.document_id == unlisted_id && m.id == 15)
            });
            harness.draw();

            harness.finish();
        }

        #[gpui::test]
        fn opening_document_link_resolves_newest_revision_into_reader(
            cx: &mut gpui::TestAppContext,
        ) {
            let doc = fixture_doc_41();
            let doc_id = doc["document_id"].as_str().unwrap().to_owned();
            let rev_id = doc["id"].as_u64().unwrap();
            let view = agent_interface_model::View {
                kind: agent_interface_model::ViewKind::Reports,
                agent: None,
                section: None,
                registration_id: None,
                feed: Some(Section::Documents),
            };
            let mut harness = BoundViewHarness::open_configured(
                "doc-open-link",
                view,
                move |core| {
                    core.route(
                        "GET",
                        &format!("/api/documents/{doc_id}/revisions?limit=1"),
                        FakeReply::ok(json!({
                            "items": [{
                                "revision_id": rev_id.to_string(),
                                "created_at": "2026-11-09T16:12:05Z",
                                "author_id": "019a7b201f007a528b136c4d2e9f0a17",
                                "author_name": "builder",
                                "agent_name": "builder"
                            }]
                        })),
                    );
                    core.route_document(rev_id, &doc);
                },
                |pane, window, cx| {
                    pane.occlude_web(true);
                    pane.open_on(
                        Opening::Link(Link {
                            title: "How the queue works".into(),
                            target: Target::Document {
                                document_id: "019a7b2c5d107c3e9a412f6b8c0d1e23".into(),
                            },
                            state: Default::default(),
                        }),
                        window,
                        cx,
                    );
                },
                cx,
            );
            harness.drive_until_request(
                0,
                "GET",
                "/api/documents/019a7b2c5d107c3e9a412f6b8c0d1e23/revisions?limit=1",
            );
            harness.wait_until(|pane, _| {
                if let Some(failure) = pane.reports.waiting.link_failure() {
                    panic!(
                        "link failed unexpectedly: {failure:?} (error={:?})",
                        pane.error
                    );
                }
                pane.reports.open.is_some()
            });
            harness.drive_until_request(0, "GET", "/api/documents/41/html");
            harness.wait_until(|pane, _| {
                pane.documents.loaded.as_ref().is_some_and(|m| m.id == 41)
                    && pane.documents.page().is_some()
            });
            harness.draw();
            let requests = harness.core.requests();
            assert!(
                !requests.iter().any(|req| {
                    req.path.starts_with("/api/decisions")
                        || req.path.starts_with("/api/documents?")
                }),
                "a newly linked Documents pane must read neither decisions nor the documents list: {requests:?}"
            );

            harness.finish();
        }

        // `debug_bounds` is recorded only with debug assertions.
        #[cfg(debug_assertions)]
        #[gpui::test]
        fn bar_menus_cut_page_keep_bounds_on_scroll_and_release_focus(
            cx: &mut gpui::TestAppContext,
        ) {
            let doc_id = "019a7b2c5d107c3e9a412f6b8c0d1e23";
            let rev_id = 41u64;
            let mut html = String::from("<h1>Plan</h1>");
            for i in 1..=30 {
                html.push_str(&format!("<h2>Section {i}</h2><p>Body {i}</p>"));
            }
            let list_item = fixture_doc_41();
            let doc = revision_payload(rev_id, doc_id, "How the queue works", None, None, &html);
            let revisions_1 = json!({
                "items": [{
                    "revision_id": rev_id.to_string(),
                    "created_at": "2026-11-10T10:00:00Z",
                    "author_id": "019a7b201f007a528b136c4d2e9f0a17",
                    "author_name": "builder",
                    "agent_name": "builder",
                }],
                "has_more": false,
                "next_before_id": null,
            });
            let revisions_50 = revisions_1.clone();
            let mut harness = BoundViewHarness::open_section(
                "doc-bar-menus-cut",
                Section::Documents,
                move |core| {
                    core.route(
                        "GET",
                        "/api/documents?limit=100",
                        FakeReply::ok(list_response(vec![list_item])),
                    );
                    core.route_document(rev_id, &doc);
                    core.route(
                        "GET",
                        &format!("/api/documents/{doc_id}/revisions?limit=1"),
                        FakeReply::ok(revisions_1),
                    );
                    core.route(
                        "GET",
                        &format!("/api/documents/{doc_id}/revisions?limit=50"),
                        FakeReply::ok(revisions_50),
                    );
                },
                cx,
            );
            harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Reports(_))));
            let meta = harness.read(|pane, _| match &pane.data {
                Some(Data::Reports(page)) => match &page.items[0].content {
                    ReportContent::Document(meta) => meta.clone(),
                    _ => panic!("expected document"),
                },
                _ => panic!("expected reports"),
            });
            harness.update(|pane, _, cx| {
                pane.occlude_web(true);
                open(pane, meta, cx);
            });
            harness.wait_until(|pane, _| {
                pane.documents
                    .loaded
                    .as_ref()
                    .is_some_and(|m| m.id == rev_id)
                    && pane.documents.page().is_some()
            });
            harness.draw();

            let escape = gpui::Keystroke::parse("escape").unwrap();
            let check_menu = |harness: &mut BoundViewHarness,
                              name: &str,
                              open_fn: fn(&mut ViewPane, &mut Context<ViewPane>),
                              menu_selector: &'static str,
                              scroll_check: bool| {
                harness.update(|pane, _, cx| {
                    #[cfg(target_os = "linux")]
                    pane.documents
                        .surface
                        .borrow()
                        .placing
                        .set_focused_for_test(true);
                    open_fn(pane, cx);
                    // Unoccluded, opening the bar menu must keep the page shown.
                    pane.occlude_web(false);
                    assert!(
                        pane.page_shown(),
                        "{name}: opening bar menu must cut rather than occlude page"
                    );
                    // Keep native webview occluded during headless draw so no OS WebView spawns.
                    pane.occlude_web(true);
                });
                harness.draw();

                let drawn = harness
                    .visual
                    .debug_bounds(menu_selector)
                    .unwrap_or_else(|| panic!("{name}: missing debug bounds for {menu_selector}"));
                let recorded = harness.read(|pane, _| {
                    let s = pane.documents.surface.borrow();
                    #[cfg(target_os = "linux")]
                    assert!(
                        !s.placing.is_focused_for_test(),
                        "{name}: opening bar menu must release native page focus"
                    );
                    s.placing.menu()
                });
                assert_eq!(
                    recorded,
                    Some(drawn),
                    "{name}: Surface::menu should equal outer bounds of {menu_selector}"
                );

                if scroll_check {
                    let row_before = harness
                        .visual
                        .debug_bounds("document-heading-1")
                        .expect("Headings: missing first heading row bounds");
                    harness.visual.simulate_event(gpui::ScrollWheelEvent {
                        position: drawn.center(),
                        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-240.))),
                        ..Default::default()
                    });
                    harness.draw();
                    let row_after = harness
                        .visual
                        .debug_bounds("document-heading-1")
                        .expect("Headings: missing first heading row bounds after scroll");
                    assert!(
                        row_after.origin.y < row_before.origin.y,
                        "{name}: Headings list did not scroll: before={row_before:?} after={row_after:?}"
                    );
                    let after =
                        harness.read(|pane, _| pane.documents.surface.borrow().placing.menu());
                    assert_eq!(
                        after,
                        Some(drawn),
                        "{name}: scrolling Headings list must not move its cut rectangle"
                    );
                }

                // Escape closes the menu and the next frame clears Surface::menu.
                let handled = harness.update(|pane, window, cx| pane.key(&escape, window, cx));
                assert!(handled, "{name}: Escape should close open bar menu");
                harness.draw();
                assert_eq!(
                    harness.read(|pane, _| pane.documents.surface.borrow().placing.menu()),
                    None,
                    "{name}: closing bar menu must clear Surface::menu in the same frame"
                );
            };

            check_menu(
                &mut harness,
                "More",
                |pane, cx| {
                    pane.documents.more = true;
                    cx.notify();
                },
                "document-more-menu",
                false,
            );
            check_menu(
                &mut harness,
                "Headings",
                |pane, cx| {
                    pane.documents.outline = true;
                    cx.notify();
                },
                "document-outline-menu",
                true,
            );
            check_menu(
                &mut harness,
                "Versions",
                versions::toggle,
                "document-versions-menu",
                false,
            );
            check_menu(
                &mut harness,
                "Share",
                |pane, cx| {
                    if let Some(share) = pane.share.clone() {
                        share.update(cx, |share, cx| share.reopen_for_test(cx));
                    }
                },
                "share-popover",
                false,
            );

            // Page focus closes Share too, through close_bar_menu.
            harness.update(|pane, _, cx| {
                if let Some(share) = pane.share.clone() {
                    share.update(cx, |share, cx| share.reopen_for_test(cx));
                }
            });
            harness.draw();
            assert!(harness.read(|pane, cx| pane.has_bar_menu_open_for_test(cx)));
            assert!(harness.update(|pane, _, cx| pane.close_bar_menu(cx)));
            assert!(!harness.read(|pane, cx| pane.has_bar_menu_open_for_test(cx)));
            harness.draw();
            assert_eq!(
                harness.read(|pane, _| pane.documents.surface.borrow().placing.menu()),
                None,
                "close_bar_menu must close Share and clear Surface::menu"
            );

            harness.finish();
        }

        #[gpui::test]
        fn a_menu_closed_while_loading_clears_rooms_menu_slot(cx: &mut gpui::TestAppContext) {
            let list_item = fixture_doc_41();
            let mut harness = BoundViewHarness::open_section(
                "doc-menu-while-loading",
                Section::Documents,
                move |core| {
                    core.route(
                        "GET",
                        "/api/documents?limit=100",
                        FakeReply::ok(list_response(vec![list_item])),
                    );
                },
                cx,
            );
            harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Reports(_))));
            let meta = harness.read(|pane, _| match &pane.data {
                Some(Data::Reports(page)) => match &page.items[0].content {
                    ReportContent::Document(meta) => meta.clone(),
                    _ => panic!("expected document"),
                },
                _ => panic!("expected reports"),
            });

            // Simulate the reader showing "Reading document..." before the page arrives.
            harness.update(|pane, _, cx| {
                pane.occlude_web(true);
                pane.reports.open = Some(item(meta));
                pane.documents.more = true;
                cx.notify();
            });
            harness.draw();
            assert!(
                harness.read(|pane, _| pane.documents.room.menu().get().is_some()),
                "More drawn while loading should record its bounds in Room"
            );

            // Closing More while still loading (no page canvas) must clear Room's slot.
            harness.update(|pane, _, cx| more::close(pane, cx));
            harness.draw();
            assert_eq!(
                harness.read(|pane, _| pane.documents.room.menu().get()),
                None,
                "closing a menu while loading must clear Room's menu slot on the next reader build"
            );

            harness.finish();
        }

        // `debug_bounds` is recorded only with debug assertions.
        #[cfg(debug_assertions)]
        #[gpui::test]
        fn narrow_document_chat_covers_via_cutout_and_caps_side_by_side_width(
            cx: &mut gpui::TestAppContext,
        ) {
            let list_item = fixture_doc_41();
            let rev_id = list_item["id"].as_u64().unwrap();
            let doc_id = list_item["document_id"].as_str().unwrap().to_owned();
            let doc = revision_payload(
                rev_id,
                &doc_id,
                "Narrow Chat Spec",
                None,
                None,
                "<h1>Narrow</h1><p>Body text</p>",
            );
            let revisions = json!({
                "items": [{
                    "revision_id": rev_id.to_string(),
                    "created_at": "2026-11-10T10:00:00Z",
                    "author_id": "019a7b201f007a528b136c4d2e9f0a17",
                    "author_name": "builder",
                    "agent_name": "builder",
                }],
                "has_more": false,
                "next_before_id": null,
            });
            let revisions_50 = revisions.clone();
            let mut harness = BoundViewHarness::open_section(
                "doc-narrow-chat",
                Section::Documents,
                move |core| {
                    core.route(
                        "GET",
                        "/api/documents?limit=100",
                        FakeReply::ok(list_response(vec![list_item])),
                    );
                    core.route_document(rev_id, &doc);
                    core.route(
                        "GET",
                        &format!("/api/documents/{doc_id}/revisions?limit=1"),
                        FakeReply::ok(revisions),
                    );
                    core.route(
                        "GET",
                        &format!("/api/documents/{doc_id}/revisions?limit=50"),
                        FakeReply::ok(revisions_50),
                    );
                },
                cx,
            );
            harness.wait_until(|pane, _| matches!(pane.data, Some(Data::Reports(_))));
            let meta = harness.read(|pane, _| match &pane.data {
                Some(Data::Reports(page)) => match &page.items[0].content {
                    ReportContent::Document(meta) => meta.clone(),
                    _ => panic!("expected document"),
                },
                _ => panic!("expected reports"),
            });
            harness.update(|pane, _, cx| {
                pane.occlude_web(true);
                open(pane, meta, cx);
            });
            harness.wait_until(|pane, _| {
                pane.documents
                    .loaded
                    .as_ref()
                    .is_some_and(|m| m.id == rev_id)
                    && pane.documents.page().is_some()
            });

            // At 414 px (< 320 + 180): opening chat covers the page via cutout,
            // keeping the page's bounds identical to when chat is closed.
            harness
                .visual
                .simulate_resize(gpui::size(px(414.0), px(720.0)));
            harness.draw();
            harness.draw();
            let page_closed = harness
                .visual
                .debug_bounds("document-page-body")
                .expect("document page bounds while chat is closed");
            assert_eq!(
                harness.read(|pane, _| pane.documents.surface.borrow().placing.menu()),
                None,
                "closed covering chat must leave no cut"
            );

            harness.update(|pane, _, cx| {
                let conv = pane.conversation.clone().expect("document conversation");
                conv.update(cx, |c, cx| c.request_toggle(cx));
            });
            harness.draw();
            let page_open = harness
                .visual
                .debug_bounds("document-page-body")
                .expect("document page bounds while covering chat is open");
            let panel_open = harness
                .visual
                .debug_bounds("conversation-panel")
                .expect("covering conversation panel bounds");
            assert_eq!(
                page_open, page_closed,
                "covering chat must not resize the page underneath"
            );
            assert_eq!(
                harness.visual.debug_bounds("conversation-resize"),
                None,
                "covering chat must not draw a resize handle"
            );
            let cut = harness
                .read(|pane, _| pane.documents.surface.borrow().placing.menu())
                .expect("covering chat must record a cut rectangle");
            assert_eq!(
                cut, panel_open,
                "cut rectangle should match covering chat bounds"
            );
            assert!(
                cut.origin.x <= page_open.origin.x
                    && cut.origin.y <= page_open.origin.y
                    && cut.right() >= page_open.right()
                    && cut.bottom() >= page_open.bottom(),
                "covering chat cut {cut:?} must cover page {page_open:?}"
            );

            // With a bar menu also open, the cut spans both the chat and the menu.
            harness.update(|pane, _, cx| {
                pane.documents.more = true;
                cx.notify();
            });
            harness.draw();
            let menu_bounds = harness
                .visual
                .debug_bounds("document-more-menu")
                .expect("More menu bounds over covering chat");
            let cut_both = harness
                .read(|pane, _| pane.documents.surface.borrow().placing.menu())
                .expect("cut rectangle with both covering chat and More menu open");
            assert_eq!(
                cut_both,
                menu_bounds.union(&panel_open),
                "cut with bar menu and covering chat must cover both"
            );
            harness.update(|pane, _, cx| more::close(pane, cx));
            harness.draw();

            // Closing the chat clears the cut in the same frame.
            harness.update(|pane, _, cx| {
                let conv = pane.conversation.clone().expect("document conversation");
                conv.update(cx, |c, cx| c.request_toggle(cx));
            });
            harness.draw();
            assert_eq!(
                harness.read(|pane, _| pane.documents.surface.borrow().placing.menu()),
                None,
                "closing covering chat must remove the cut"
            );
            assert_eq!(
                harness
                    .visual
                    .debug_bounds("document-page-body")
                    .expect("page bounds after closing covering chat"),
                page_closed
            );

            // At 575 px (>= 500): side by side, drawn chat width capped at
            // min(0.75 * pane, pane - conversation_page_min) = 395 px, leaving
            // at least 180 px for the page without altering stored width.
            crate::desktop::settings::set_conversation_width(450);
            harness
                .visual
                .simulate_resize(gpui::size(px(575.0), px(720.0)));
            harness.update(|pane, _, cx| {
                let conv = pane.conversation.clone().expect("document conversation");
                conv.update(cx, |c, cx| c.request_toggle(cx));
            });
            harness.draw();
            harness.draw();
            let panel_575 = harness
                .visual
                .debug_bounds("conversation-panel")
                .expect("side-by-side chat bounds at 575 px");
            let page_575 = harness
                .visual
                .debug_bounds("document-page-body")
                .expect("page bounds at 575 px");
            assert!(
                panel_575.size.width <= px(395.0) + px(1.0),
                "chat at 575 px must be at most 395 px: {panel_575:?}"
            );
            assert!(
                page_575.size.width >= px(180.0) - px(1.0),
                "page at 575 px must keep at least 180 px: {page_575:?}"
            );
            assert!(
                panel_575.left() >= page_575.right() - px(1.0),
                "chat at 575 px should sit beside page: chat={panel_575:?} page={page_575:?}"
            );
            assert!(
                harness.visual.debug_bounds("conversation-resize").is_some(),
                "side-by-side chat at 575 px should keep its resize handle"
            );
            assert_eq!(
                harness.read(|pane, _| pane.documents.surface.borrow().placing.menu()),
                None,
                "side-by-side chat at 575 px must not record a cover cut"
            );
            assert_eq!(
                crate::desktop::settings::conversation_width(),
                Some(450),
                "capping drawn chat width must not overwrite stored conversation_width"
            );

            harness.finish();
        }
    }
}
