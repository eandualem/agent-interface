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

    #[cfg(test)]
    pub(super) fn served_html(&self) -> Option<&str> {
        self.page().map(|html| html.as_str())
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
    // A copy kept from a peer's share is shown with no code read here.
    let mut folders = Vec::new();
    if document.metadata.origin.is_none() {
        folders = (pane.folders)(cx);
        folders.extend(pane.agents.folders());
    }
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
    let chat = pane
        .conversation
        .clone()
        .map(|conversation| conversation.update(cx, |c, cx| c.toggle_button(cx)));
    let controls = ui::toolbar_end()
        .debug_selector(|| "document-header-controls".into())
        .min_w_0()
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
        .children(super::share_menu::origin_line(metadata.origin.as_ref()))
        .children(pane.share.clone())
        .child(
            ui::chip(
                "document-author",
                format!("More from {}", metadata.author()),
                false,
            )
            .debug_selector(|| "document-author".into())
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
            ui::icon_button("document-refresh", "refresh-cw")
                .debug_selector(|| "document-refresh".into())
                .on_click(cx.listener(|pane, _, _, cx| {
                    // Read again from Git as well: commits may have arrived.
                    pane.documents.clear();
                    pane.refetch(false, cx);
                    watch_unread(pane, cx);
                })),
        )
        .children(chat);
    let newer = next.map(|next| {
        let newer = revision_of(metadata, next);
        ui::column_strip(
            div()
                .flex()
                .flex_wrap()
                .flex_shrink_0()
                .items_center()
                .gap_x(px(t.space.s8))
                .gap_y(px(t.space.s4))
                .min_h(px(t.size.view_toolbar))
                .py(px(t.space.s6))
                .bg(c.accent_soft)
                .border_b(px(t.size.hairline))
                .border_color(ui::rule())
                .child(ui::icon("history", t.size.icon, c.accent_text))
                .child(
                    ui::text(
                        div()
                            .flex_grow(1.)
                            .flex_basis(px(t.size.toolbar_title))
                            .min_w_0()
                            .text_color(c.text),
                        &t.text.body,
                    )
                    .child("You're reading an earlier revision. A newer one is published."),
                )
                .child(ui::link(
                    div()
                        .id("document-newer")
                        .flex_shrink_0()
                        .px(px(t.space.s8))
                        .child("Open newer revision →")
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            open(pane, newer.clone(), cx);
                        })),
                )),
        )
    });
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
    } else if let Some(html) = pane.documents.page() {
        super::artifact_web::canvas(
            pane.documents.surface.clone(),
            html.clone(),
            content_policy(metadata),
            cx,
            move |notice, entity, cx| {
                let _ = entity.update(cx, |pane, cx| match notice {
                    Notice::Focus => cx.emit(ViewEvent::Focus),
                    Notice::Loaded => picture(pane, id, cx),
                });
            },
            move |pane, error, cx| {
                if selected(pane).is_some_and(|metadata| metadata.id == id) {
                    pane.documents.surface.borrow_mut().clear();
                    pane.documents.error = Some(error);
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
        .children(newer)
        .child(div().flex_1().min_h_0().child(body));
    let page = div()
        .size_full()
        .flex()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .child(content),
        )
        .children(pane.conversation.clone());
    super::reports::column_bar_frame(pane, controls, page, cx)
}

#[cfg(test)]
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
            html: Arc::new(html.to_owned()),
        }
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
        /// own and with its code pointers as they came, where the profile's
        /// own Document runs its scripts and shows the code they point to.
        #[gpui::test]
        fn a_kept_peer_copy_runs_no_scripts_and_reads_no_code_here(cx: &mut gpui::TestAppContext) {
            use agent_interface_roster::{origin::Origin, profiles::peers::Generation};

            let checkout = tempfile::tempdir().unwrap();
            let (_, commit) = crate::code_figures::repository(
                checkout.path(),
                "https://github.com/Owner/Name.git",
            );
            let html = format!(
                r#"<figure data-agent-interface-code="1" data-repo="owner/name" data-commit="{commit}" data-path="a.txt" data-lines="2"></figure>"#
            );
            let own = document(1, &html);
            let mut peer = document(2, &html);
            peer.metadata.origin = Some(Origin::Share {
                connection: Generation {
                    peer_id: "peer".into(),
                    generation: "1".into(),
                },
                share_id: "share".into(),
                peer_name: None,
            });
            let mut harness =
                BoundViewHarness::open_section("doc-peer-copy", Section::Documents, |_| {}, cx);
            let mut served = Vec::new();
            for document in [&own, &peer] {
                let folder = checkout.path().to_owned();
                harness.update(|pane, _, cx| {
                    pane.folders = std::rc::Rc::new(move |_| vec![folder.clone()]);
                    pane.occlude_web(true, cx);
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
                served.push(harness.read(|pane, _| {
                    (
                        pane.documents.page().unwrap().to_string(),
                        pane.documents.surface.borrow().policy().unwrap(),
                    )
                }));
            }

            let [(own_page, own_policy), (peer_page, peer_policy)] = &served[..] else {
                unreachable!();
            };
            assert!(own_page.contains("<summary>a.txt · lines 2–2</summary>"));
            assert_eq!(peer_page, &html);
            let scripted = "script-src 'unsafe-inline' 'unsafe-eval' data: blob:;";
            assert!(own_policy.contains(scripted) && own_policy.contains("worker-src blob:;"));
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
                    core.route(
                        "GET",
                        &format!("/api/documents/{rev_id}"),
                        FakeReply::ok(doc),
                    );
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
                pane.occlude_web(true, cx);
                open(pane, meta.clone(), cx);
            });
            harness.drive_until_request(since, "GET", &format!("/api/documents/{rev_id}"));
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
                    .is_some_and(|h| h.contains("How the queue works"))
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
                    core.route("GET", "/api/documents/42", FakeReply::ok(rev42));
                    core.route("GET", "/api/documents/41", FakeReply::ok(rev41));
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
                pane.occlude_web(true, cx);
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
            harness.drive_until_request(since, "GET", "/api/documents/41");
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
                    core.route("GET", "/api/documents/41", FakeReply::ok(doc));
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
                pane.occlude_web(true, cx);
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
                    core.route(
                        "GET",
                        &format!("/api/documents/{rev_id}"),
                        FakeReply::ok(doc),
                    );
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
                list_bar.origin.x > px(0.0),
                "list bar should be centered on a 1600px viewport: {list_bar:?}"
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
                pane.occlude_web(true, cx);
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
                .debug_bounds("reports-bar")
                .expect("opened document bar bounds");
            let controls = harness
                .visual
                .debug_bounds("document-header-controls")
                .expect("elevated document header controls");
            let author = harness
                .visual
                .debug_bounds("document-author")
                .expect("More from author chip");
            let refresh = harness
                .visual
                .debug_bounds("document-refresh")
                .expect("document refresh button");
            let docs_tab = harness
                .visual
                .debug_bounds("reports-Documents")
                .expect("Documents top-bar tab");

            assert_eq!(
                open_bar.origin.x, list_bar.origin.x,
                "opened document bar should match Documents list centering"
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
                author.origin.y >= open_bar.origin.y && refresh.bottom() <= open_bar.bottom(),
                "author and refresh controls should sit inside the top bar"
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
                    core.route(
                        "GET",
                        &format!("/api/documents/{rev_id}"),
                        FakeReply::ok(doc),
                    );
                },
                |pane, window, cx| {
                    pane.occlude_web(true, cx);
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
            harness.drive_until_request(0, "GET", "/api/documents/41");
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
    }
}
