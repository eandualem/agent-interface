//! Native navigation around an isolated, explicitly loaded document revision.

use std::{
    cell::RefCell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use agent_interface_roster::views::{
    DocumentHead, DocumentMetadata, DocumentRevision, ReportContent, ReportItem, ReportQuery,
    content,
};
use gpui::{AnyElement, Context, SharedString, Task, div, prelude::*, px};

use super::{
    ViewEvent, ViewPane,
    artifact_web::{Notice, Surface},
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
    /// The page served for a revision: with views of Git diffs and code in
    /// place of its pointers, once Git has been read.
    served: Option<(Revision, Arc<String>)>,
    /// The work making a revision's page.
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
}

/// The work making a revision's page. Dropping it stops the work, Git
/// included, at its next check.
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

impl State {
    pub fn clear(&mut self) {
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
    }

    /// Load `metadata`, and say whether its page has yet to be made. A
    /// changed revision drops the last one's page and its work at once; the
    /// same revision read again keeps them.
    fn load(&mut self, metadata: &DocumentMetadata) -> bool {
        let key = revision(metadata);
        self.loaded = Some(metadata.clone());
        let known = |entry: Option<&Revision>| entry == Some(&key);
        if known(self.served.as_ref().map(|(served, _)| served))
            || known(self.serving.as_ref().map(|serving| &serving.revision))
        {
            return false;
        }
        if self.served.take().is_some() {
            self.surface.borrow_mut().clear();
        }
        self.serving = None;
        true
    }

    /// Serve `page` for `key`, if that revision is still the one loaded.
    fn finish(&mut self, key: Revision, page: Arc<String>) -> bool {
        if self.loaded.as_ref().map(revision) != Some(key.clone()) {
            return false;
        }
        self.surface.borrow_mut().clear();
        self.served = Some((key, page));
        true
    }

    /// The page to show: the one served for the revision loaded.
    fn page(&self) -> Option<&Arc<String>> {
        let (key, page) = self.served.as_ref()?;
        (self.loaded.as_ref().map(revision).as_ref() == Some(key)).then_some(page)
    }
}

/// How long a loaded page is left to draw itself before its picture is
/// taken, and how long until another try when it was hidden or covered.
const PICTURE_AFTER: Duration = Duration::from_millis(700);

/// How many times a page's picture is tried.
const PICTURE_TRIES: usize = 3;

/// Take a picture of revision `id`'s page, now loaded, for its document's
/// card. A page loaded again starts over.
fn picture(pane: &mut ViewPane, id: u64, cx: &mut Context<ViewPane>) {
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
    pane.documents.picturing = Some(cx.spawn(async move |pane, cx| {
        for _ in 0..PICTURE_TRIES {
            cx.background_executor().timer(PICTURE_AFTER).await;
            // Scrolled already: the card keeps the picture of the top it has.
            let Ok(asked) = pane.update(cx, |pane, _| pane.documents.surface.borrow().scrolled())
            else {
                return;
            };
            let Some(asked) = asked else {
                continue;
            };
            if asked.await.unwrap_or(true) {
                return;
            }
            let Ok(shot) = pane.update(cx, |pane, _| {
                let open = pane.documents.page().is_some()
                    && pane
                        .documents
                        .loaded
                        .as_ref()
                        .is_some_and(|open| revision(open) == revision(&metadata));
                open.then(|| pane.documents.surface.borrow().picture())
            }) else {
                return;
            };
            // Another revision is open now: its own load pictures it.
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
            // Kept apart from the reader: leaving the page now must not
            // stop the lists hearing of the picture, or the replaced ones
            // being let go.
            let kept = cx
                .background_executor()
                .spawn(async move { super::pictures::keep(&origin, &metadata, &png) });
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

/// How long a Document waits for Git before it is served as stored.
const GIT_WAIT: Duration = Duration::from_secs(8);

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
        Err(error) if validating_reveal => HistoryOutcome::Failed(super::source::message(error)),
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
            let read = cx
                .background_executor()
                .spawn(async move { content::newest_document_head(&c, &id) })
                .await;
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
                let validating_reveal = pane.documents.pending_reveal_validation;
                let outcome = reconcile_history(&shown, read, validating_reveal);
                let (changed, needs_refetch) = apply_history_outcome(
                    &mut pane.documents,
                    &mut pane.reports.open,
                    &mut pane.error,
                    &mut pane.read_at,
                    outcome,
                );
                if should_dispatch_refetch(needs_refetch, document_source_parked(pane)) {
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

/// Whether reveal should arm `pending_reveal_validation` and run an immediate
/// history check: only when the Document source is parked (satisfied). When an
/// exact read is already in flight or was unsatisfied, `set_active(true)` has
/// already started a fresh exact Document read and we must not abort and
/// restart it via `NeedsExactValidation`.
fn should_validate_reveal(source_parked: bool) -> bool {
    source_parked
}

fn should_dispatch_refetch(needs_refetch: bool, source_parked: bool) -> bool {
    needs_refetch && source_parked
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
        let parked = should_validate_reveal(document_source_parked(pane));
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
}

/// Load `document` and, when it is a revision not yet served, make its page
/// on a thread of its own once Git has been read for its pointers, or serve
/// it as stored after [`GIT_WAIT`].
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
    let html = document.html.clone();
    // Workspace folders first, so many agents cannot use up the folders read.
    let mut folders = (pane.folders)(cx);
    folders.extend(pane.agents.folders());
    let (done, served) = futures::channel::oneshot::channel();
    let stored = html.clone();
    let until = crate::code_figures::Until::new(Instant::now() + GIT_WAIT);
    let worker = until.clone();
    // Without the thread the sender is dropped, and the page is served as stored.
    let _ = std::thread::Builder::new()
        .name("document code".into())
        .spawn(move || {
            let _ = done.send(crate::code_figures::transform(&stored, &folders, &worker));
        });
    let made = key.clone();
    let task = cx.spawn(async move |pane, cx| {
        let wait = std::pin::pin!(cx.background_executor().timer(GIT_WAIT));
        // A late answer is dropped; what it read stays cached for next time.
        let served: Arc<String> = match futures::future::select(served, wait).await {
            futures::future::Either::Left((Ok(Some(page)), _)) => Arc::new(page),
            _ => html,
        };
        let _ = pane.update(cx, |pane, cx| {
            // Hidden, the page is kept and drawn on show.
            if pane.documents.finish(made, served) && pane.visible.get() {
                cx.notify();
            }
        });
    });
    pane.documents.serving = Some(Serving {
        revision: key,
        until,
        _waiting: task,
    });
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
/// not on it, so the list can show it at the top. A document Backbone no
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
        unlisted
            .into_iter()
            .map(|known| {
                let read = content::newest_document(&connection, &known);
                (known.document_id, read)
            })
            .collect::<Vec<_>>()
    });
    cx.spawn(async move |pane, cx| {
        let reads = reads.await;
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
    let item = item(metadata);
    if let Some(connection) = &pane.connection {
        super::seen::mark(&item, connection.identity(), cx);
    }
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

/// Revision `to` of `metadata`'s Document, to open. Its size and
/// neighbours are its own: unknown until read, which checks them.
fn revision_of(metadata: &DocumentMetadata, to: u64) -> DocumentMetadata {
    let mut revision = metadata.clone();
    revision.id = to;
    revision.content_bytes = 0;
    revision.supersedes_id = None;
    revision.superseded_by = None;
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

pub(super) fn reader(pane: &ViewPane, cx: &mut Context<ViewPane>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let selected_meta = selected(pane).expect("selected document reader");
    let metadata = pane.documents.loaded.as_ref().unwrap_or(selected_meta);
    let id = metadata.id;
    if let Some(share) = &pane.share {
        let shown = super::share_menu::Shown::Document { revision_id: id };
        share.update(cx, |share, cx| share.show(Some(shown), cx));
    }
    let next = next_revision(metadata, pane.documents.newest);
    let author_id = metadata.author_id.clone();
    let toolbar = ui::view_toolbar()
        .child(
            ui::back_button("documents-back", "Documents").on_click(cx.listener(
                |pane, _, _, cx| {
                    pane.documents.clear();
                    pane.reports.open = None;
                    pane.refetch(true, cx);
                },
            )),
        )
        .child(
            ui::text(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c.text),
                &t.text.row_selected,
            )
            .child(metadata.title.clone()),
        )
        .child(ui::revision_stepper(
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
        .child(div().flex_1())
        .children(super::share_menu::origin_line(metadata.origin.as_ref()))
        .children(pane.share.clone())
        .child(
            ui::chip(
                "document-author",
                format!("More from {}", metadata.author()),
                false,
            )
            .on_click(cx.listener(move |pane, _, _, cx| {
                pane.documents.clear();
                pane.reports.open = None;
                pane.reports.agent = None;
                // The list then shows one author: no agent chip narrows it.
                pane.reports.list.agent = None;
                pane.reports.list.cursor = None;
                pane.reports.list.archived = false;
                pane.reports.query = ReportQuery::Documents(None, Some(author_id.clone()));
                pane.reports.previous.clear();
                pane.refetch(true, cx);
            })),
        )
        .child(
            ui::icon_button("document-refresh", "refresh-cw").on_click(cx.listener(
                |pane, _, _, cx| {
                    // Read again from Git as well: commits may have arrived.
                    pane.documents.clear();
                    pane.refetch(false, cx);
                    watch_unread(pane, cx);
                },
            )),
        );
    let newer = next.map(|next| {
        let newer = revision_of(metadata, next);
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.view_toolbar))
            .pl(px(t.space.s16))
            .pr(px(t.space.s10))
            .bg(c.accent_soft)
            .border_b(px(t.size.hairline))
            .border_color(ui::rule())
            .child(ui::icon("history", t.size.icon, c.accent_text))
            .child(
                ui::text(div().flex_1().min_w_0().text_color(c.text), &t.text.body)
                    .child("You're reading an earlier revision. A newer one is published."),
            )
            .child(ui::link(
                div()
                    .id("document-newer")
                    .px(px(t.space.s8))
                    .child("Open newer revision →")
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        open(pane, newer.clone(), cx);
                    })),
            ))
    });
    let body = if !metadata.openable() {
        div()
            .p(px(t.space.s16))
            .text_color(c.attention_text)
            .child(too_large(metadata.content_bytes))
            .into_any_element()
    } else if let Some(error) = &pane.documents.error {
        div()
            .p(px(t.space.s16))
            .text_color(c.attention_text)
            .child(error.clone())
            .into_any_element()
    } else if let Some(html) = pane.documents.page() {
        let surface = pane.documents.surface.clone();
        let html = html.clone();
        let theme = super::reading::document_script();
        let entity = cx.entity().downgrade();
        let focus_entity = entity.clone();
        let async_cx = Rc::new(RefCell::new(cx.to_async()));
        gpui::canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                let focus_entity = focus_entity.clone();
                let async_cx = async_cx.clone();
                if let Err(error) =
                    surface
                        .borrow_mut()
                        .paint(bounds, window, cx, &html, &theme, move |notice| {
                            let _ = focus_entity.update(&mut *async_cx.borrow_mut(), |pane, cx| {
                                match notice {
                                    Notice::Focus => cx.emit(ViewEvent::Focus),
                                    Notice::Loaded => picture(pane, id, cx),
                                }
                            });
                        })
                {
                    cx.defer(move |cx| {
                        let _ = entity.update(cx, |pane, cx| {
                            if selected(pane).is_some_and(|metadata| metadata.id == id) {
                                pane.documents.surface.borrow_mut().clear();
                                pane.documents.error = Some(error);
                                cx.notify();
                            }
                        });
                    });
                }
            },
        )
        .size_full()
        .into_any_element()
    } else {
        div()
            .p(px(t.space.s16))
            // A loaded revision is being read from Git: a failed poll's stale
            // error is not about it.
            .child(match pane.documents.loaded {
                Some(_) => "Reading document…",
                None => pane.error.unwrap_or("Reading document…"),
            })
            .into_any_element()
    };
    let content = div()
        .size_full()
        .flex()
        .flex_col()
        .child(
            ui::text(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s6))
                    .h(px(t.size.pane_header))
                    .px(px(t.space.s16))
                    .border_b(px(t.size.hairline))
                    .border_color(ui::rule())
                    .text_color(c.muted),
                &t.text.meta,
            )
            .child(super::mono(metadata.author().to_owned()).text_color(c.text_2))
            .child(SharedString::from(format!(
                "· {} · revision #{id}{}",
                super::reports::when(&metadata.created_at),
                metadata
                    .supersedes_id
                    .map(|older| format!(" · replaces #{older}"))
                    .unwrap_or_default()
            ))),
        )
        .children(newer)
        .child(div().flex_1().min_h_0().child(body));
    super::reports::reader_frame(pane, toolbar, content, cx)
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_document_too_large_to_open_says_how_large_and_what_to_do() {
        let text = super::too_large(40 * 1024 * 1024 + 1);
        assert!(text.starts_with("This document is 41 MB, more than the 32 MB"));
        assert!(text.ends_with("Update Agent Interface to read it."));
    }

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
            html: Arc::new(html.to_owned()),
        }
    }

    #[test]
    fn another_revision_of_one_too_large_opens_as_its_own() {
        let mut large = document(5, "<p>a</p>").metadata;
        large.content_bytes = 40 * 1024 * 1024;
        large.supersedes_id = Some(4);
        large.superseded_by = Some(6);
        assert!(!large.openable());
        let newer = revision_of(&large, 6);
        assert_eq!(newer.id, 6);
        assert!(newer.openable());
        assert_eq!((newer.supersedes_id, newer.superseded_by), (None, None));
    }

    #[test]
    fn a_revision_read_as_too_large_shows_its_size_and_links_and_is_not_read_again() {
        let mut large = document(5, "").metadata;
        large.content_bytes = 40 * 1024 * 1024;
        large.supersedes_id = Some(4);
        large.superseded_by = Some(6);
        let read = DocumentRevision {
            metadata: large.clone(),
            html: Arc::new(String::new()),
        };
        // Opened with its size unknown, as a pin brought up to it is.
        let mut reports = super::super::reports::State::default();
        reports.open = Some(item(revision_of(&large, 5)));
        let document = agent_interface_roster::views::Request::Document(5);
        assert_eq!(super::super::reports_request(&reports), document);
        let mut documents = State::default();
        keep_too_large(&mut documents, &mut reports, &read);
        assert_eq!(documents.loaded.as_ref().unwrap(), &large);
        assert!(documents.page().is_none() && documents.serving.is_none());
        assert_eq!(
            reports.open.as_ref().map(|open| &open.content),
            Some(&ReportContent::Document(large.clone()))
        );
        assert_ne!(super::super::reports_request(&reports), document);
        // Back a revision with the stepper, then forward again: the newer
        // one's size is unknown to the stepper, but not to the pane.
        select(&mut documents, &mut reports, item(revision_of(&large, 4)));
        assert_eq!(
            super::super::reports_request(&reports),
            agent_interface_roster::views::Request::Document(4)
        );
        let older = reports.open.clone().unwrap();
        let ReportContent::Document(older) = older.content else {
            panic!("a document");
        };
        select(&mut documents, &mut reports, item(revision_of(&older, 5)));
        assert_ne!(super::super::reports_request(&reports), document);
        // Back to the list, then its pinned card, as last listed, size unknown.
        super::super::leave(&mut documents, &mut reports);
        select(&mut documents, &mut reports, item(revision_of(&large, 5)));
        assert_ne!(super::super::reports_request(&reports), document);
        assert_eq!(reports.open, Some(item(large)));
    }

    #[test]
    fn a_revision_listed_as_too_large_is_not_read_when_stepped_back_to() {
        let mut large = document(5, "").metadata;
        large.content_bytes = 40 * 1024 * 1024;
        large.supersedes_id = Some(4);
        let mut older = document(4, "<p>a</p>").metadata;
        older.author_id = "c".repeat(32);
        older.author_name = "earlier".into();
        older.superseded_by = Some(5);
        let (mut documents, mut reports) =
            (State::default(), super::super::reports::State::default());
        // Opened from the list or a pin that knows its size: never read.
        select(&mut documents, &mut reports, item(large.clone()));
        let document = agent_interface_roster::views::Request::Document(5);
        assert_ne!(super::super::reports_request(&reports), document);
        select(&mut documents, &mut reports, item(older.clone()));
        // Forward from the older revision, whose author and date it carries.
        select(&mut documents, &mut reports, item(revision_of(&older, 5)));
        assert_ne!(super::super::reports_request(&reports), document);
        assert_eq!(reports.open, Some(item(large)));
    }

    #[test]
    fn a_newer_revision_found_by_the_check_is_the_next_one() {
        let mut read = document(7, "<p>a</p>").metadata;
        assert_eq!(next_revision(&read, None), None);
        // The check found a newer revision: the notice and stepper open it.
        assert_eq!(next_revision(&read, Some(9)), Some(9));
        // The one read, or an older one, is not newer.
        assert_eq!(next_revision(&read, Some(7)), None);
        // A known correction is the direct next revision.
        read.superseded_by = Some(8);
        assert_eq!(next_revision(&read, Some(9)), Some(8));
    }

    #[test]
    fn a_changed_document_never_shows_the_last_page() {
        let mut state = State::default();
        let (one, two) = (document(1, "<p>one</p>"), document(2, "<p>two</p>"));
        assert!(state.load(&one.metadata));
        assert!(state.finish(revision(&one.metadata), Arc::new("first".into())));
        assert_eq!(state.page().map(|page| page.as_str()), Some("first"));
        assert!(state.load(&two.metadata));
        assert_eq!(state.page(), None);
        // A late page for the first revision is not served for the second.
        assert!(!state.finish(revision(&one.metadata), Arc::new("first".into())));
        assert_eq!(state.page(), None);
    }

    fn serving(document: &DocumentRevision) -> Serving {
        Serving {
            revision: revision(&document.metadata),
            until: crate::code_figures::Until::new(Instant::now() + GIT_WAIT),
            _waiting: Task::ready(()),
        }
    }

    #[test]
    fn the_same_revision_read_again_keeps_its_work() {
        let mut state = State::default();
        let one = document(1, "<p>one</p>");
        assert!(state.load(&one.metadata));
        state.serving = Some(serving(&one));
        assert!(!state.load(&one.metadata));
        assert!(state.finish(revision(&one.metadata), Arc::new("first".into())));
        assert!(!state.load(&one.metadata));
        assert_eq!(state.page().map(|page| page.as_str()), Some("first"));
    }

    #[test]
    fn refresh_makes_the_same_revision_page_again() {
        let mut state = State::default();
        let one = document(1, "<p>one</p>");
        assert!(state.load(&one.metadata));
        assert!(state.finish(revision(&one.metadata), Arc::new("first".into())));
        // A poll or a pane shown again keeps the page.
        assert!(!state.load(&one.metadata));
        // Refresh clears first, so the page is made again.
        state.clear();
        assert!(state.load(&one.metadata));
    }

    #[test]
    fn leaving_the_reader_stops_the_work_and_drops_its_page() {
        let mut state = State::default();
        let (one, two) = (document(1, "<p>one</p>"), document(2, "<p>two</p>"));
        assert!(state.load(&one.metadata));
        let work = serving(&one);
        let until = work.until.clone();
        state.serving = Some(work);
        // Another revision stops the last one's work.
        assert!(state.load(&two.metadata));
        assert!(until.passed());
        // Leaving stops the work, Git included (code_figures' tests cancel a
        // running transform).
        state.serving = Some(serving(&two));
        let until = state.serving.as_ref().unwrap().until.clone();
        assert!(!until.passed());
        state.clear();
        assert!(until.passed() && state.serving.is_none());
        assert!(!state.finish(revision(&one.metadata), Arc::new("late".into())));
        assert_eq!(state.page(), None);
    }

    #[test]
    fn in_flight_pin_check_replays_immediately_on_reveal_and_skips_when_rehidden() {
        use crate::roster::content::tests::{Reply, provider};

        // Drives the in-flight overlap state transitions and scripted revision
        // checks synchronously without spawning background worker threads.
        let known = document(1, "<p>v1</p>").metadata;
        let path = format!("/api/documents/{}/revisions?limit=1", known.document_id);
        let rev = |id: u64| {
            serde_json::json!({
                "items": [{
                    "revision_id": id.to_string(),
                    "created_at": "2026-11-01T00:00:00Z",
                    "author_name": "writer",
                    "agent_name": null
                }]
            })
        };
        let (_dir, conn, server) = provider(
            "a",
            vec![Reply::ok(&path, rev(1)), Reply::ok(&path, rev(2))],
        );
        let (mut pin_check, mut pin_checks, mut pin_check_again) = (None, 0u64, false);

        // 1. Start pin check #1.
        let check1 =
            begin_pin_check(&mut pin_check, &mut pin_checks, &mut pin_check_again).unwrap();

        // Reveal while pin check #1 is in flight queues a replacement check.
        assert!(begin_pin_check(&mut pin_check, &mut pin_checks, &mut pin_check_again).is_none());
        assert!(pin_check_again);

        let r1 = content::newest_document(&conn, &known).unwrap().unwrap();
        assert_eq!(r1.id, 1);
        assert!(finish_pin_check(
            &mut pin_check,
            &mut pin_check_again,
            check1,
            true
        ));
        assert!(pin_check.is_none());
        assert!(!pin_check_again);

        // 2. Replacement pin check #2 launches immediately on completion.
        let check2 =
            begin_pin_check(&mut pin_check, &mut pin_checks, &mut pin_check_again).unwrap();
        assert_ne!(check1, check2);

        // Rapid show->hide before completion drops the queued follow-up.
        assert!(begin_pin_check(&mut pin_check, &mut pin_checks, &mut pin_check_again).is_none());
        assert!(pin_check_again);
        let r2 = content::newest_document(&conn, &known).unwrap().unwrap();
        assert_eq!(r2.id, 2);
        assert!(!finish_pin_check(
            &mut pin_check,
            &mut pin_check_again,
            check2,
            false
        ));
        assert!(pin_check.is_none());
        assert!(!pin_check_again);

        server.join().unwrap();
    }

    fn head(id: u64, author_name: &str, agent_name: Option<&str>) -> DocumentHead {
        DocumentHead {
            id,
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
        // A too-large revision never triggers an HTML refetch even on reveal.
        let mut too_large = document(7, "").metadata;
        too_large.content_bytes = agent_interface_roster::views::DOCUMENT_HTML_LIMIT + 1;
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
    fn a_good_history_check_keeps_a_feed_error_shown() {
        use agent_interface_roster::views::UNAVAILABLE;

        let mut large = document(7, "").metadata;
        large.content_bytes = agent_interface_roster::views::DOCUMENT_HTML_LIMIT + 1;
        let mut state = State {
            feed_error: Some(UNAVAILABLE),
            ..Default::default()
        };
        let (mut pane_error, mut read_at) = (Some(UNAVAILABLE), None);
        let healthy = reconcile_history(&large, Ok(Some(head(7, "worker", None))), false);
        let (changed, _) = apply_history_outcome(
            &mut state,
            &mut None,
            &mut pane_error,
            &mut read_at,
            healthy,
        );
        assert!(!changed);
        assert_eq!(pane_error, Some(UNAVAILABLE));
        assert!(read_at.is_none());
        // A failing history check does not replace it either.
        let (changed, _) = apply_history_outcome(
            &mut state,
            &mut None,
            &mut pane_error,
            &mut read_at,
            HistoryOutcome::Failed(agent_interface_roster::views::DOCUMENT_NOT_FOUND),
        );
        assert!(!changed);
        assert_eq!(pane_error, Some(UNAVAILABLE));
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
    fn parked_reveal_refreshes_mutable_author_metadata_without_body_refetch() {
        let rev = document(7, "<p>32MB body</p>");
        let mut state = State::default();
        assert!(state.load(&rev.metadata));
        let served_page = Arc::new("<p>rendered 32MB body</p>".to_owned());
        assert!(state.finish(revision(&rev.metadata), served_page.clone()));
        state.pending_reveal_validation = true;

        let mut open_record = Some(ReportItem {
            id: 7,
            author: rev.metadata.author().to_owned(),
            author_id: Some(rev.metadata.author_id.clone()),
            registered: false,
            created_at: rev.metadata.created_at.clone(),
            conversation_id: None,
            content: ReportContent::Document(rev.metadata.clone()),
        });
        let mut pane_error = None;
        let mut read_at = None;

        // Author renamed from "worker" to "renamed-agent" and active agent_name cleared (forgotten).
        let outcome = reconcile_history(
            state.loaded.as_ref().unwrap(),
            Ok(Some(head(7, "renamed-agent", None))),
            state.pending_reveal_validation,
        );
        let (changed, needs_refetch) = apply_history_outcome(
            &mut state,
            &mut open_record,
            &mut pane_error,
            &mut read_at,
            outcome,
        );
        assert!(changed);
        assert!(!needs_refetch);
        assert!(!state.pending_reveal_validation);
        let loaded = state.loaded.as_ref().unwrap();
        assert_eq!(loaded.author_name, "renamed-agent");
        assert_eq!(loaded.agent_name, None);
        // Served HTML page stays parked in place without refetching or re-rendering.
        assert!(Arc::ptr_eq(state.page().unwrap(), &served_page));
        // Open record stays synced too.
        let Some(ReportItem {
            author,
            content: ReportContent::Document(open_meta),
            ..
        }) = &open_record
        else {
            panic!("open document record");
        };
        assert_eq!(author, "renamed-agent");
        assert_eq!(open_meta.author_name, "renamed-agent");
        assert_eq!(open_meta.agent_name, None);
    }

    #[test]
    fn reveal_does_not_arm_validation_or_refetch_while_exact_read_is_unsatisfied() {
        assert!(should_validate_reveal(true));
        assert!(!should_validate_reveal(false));
        assert!(should_dispatch_refetch(true, true));
        assert!(!should_dispatch_refetch(true, false));
        assert!(!should_dispatch_refetch(false, true));
    }
}

#[cfg(test)]
#[path = "perf_r2_load2.rs"]
mod perf_r2_load2;
