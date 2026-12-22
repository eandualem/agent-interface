//! Native read-only spreadsheets with contextual feedback. Agents own edits;
//! immutable displayed revisions and feedback retries remain pinned in this pane.

use super::conversation::{
    Conversation, ConversationEvent, RETAINED_CONVERSATION_CAP, RetainedConversations,
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    drafts::{
        self, DiscussionKey, DraftKey, Origin, Outgoing, OutgoingPayload, PersistedSheetAnchor,
        ReplayCheck,
    },
};
use agent_interface_roster::{
    conversations::{
        Anchor as ConversationAnchor, Kind as ConversationKind,
        SheetAnchor as ConversationSheetAnchor,
    },
    feedback::Outcome,
    profiles::{Connection, Identity},
    sheets::{self as api, *},
};
use gpui::{
    Context, Entity, ScrollHandle, ScrollStrategy, SharedString, Subscription,
    UniformListScrollHandle, Window, div, prelude::*, px,
};
use std::path::PathBuf;
mod controls;
mod grid;

/// The first rows of a pinned workbook's first tab, for its card.
#[derive(Clone, Default)]
struct Preview {
    /// The tab's header row, when the tab has one and it is the first row.
    header: Option<Vec<String>>,
    rows: Vec<Vec<String>>,
}

/// A pinned workbook's first rows, for one revision.
enum PreviewRead {
    Reading,
    Shown(Preview),
    /// The read failed; it is tried again when the list is refreshed or the
    /// workbook changes, never on its own.
    Failed,
}

struct Open {
    record: Record,
    grid: Grid,
    query: RangeQuery,
    pages: PageTrail,
}
#[derive(Clone, Default)]
struct PageTrail {
    rows: Vec<usize>,
    columns: Vec<usize>,
}
impl PageTrail {
    fn move_axis(trail: &mut Vec<usize>, from: usize, to: usize) {
        if from == to {
            return;
        }
        if let Some(index) = trail.iter().position(|offset| *offset == to) {
            trail.truncate(index);
        } else if to > from {
            trail.push(from);
        } else {
            trail.clear();
        }
    }
    fn moved(mut self, from: (usize, usize), to: (usize, usize)) -> Self {
        Self::move_axis(&mut self.rows, from.0, to.0);
        Self::move_axis(&mut self.columns, from.1, to.1);
        self
    }
}
#[derive(Clone, Copy)]
struct Selection {
    anchor: (usize, usize),
    end: (usize, usize),
}
impl Selection {
    fn bounds(
        self,
    ) -> (
        std::ops::RangeInclusive<usize>,
        std::ops::RangeInclusive<usize>,
    ) {
        (
            self.anchor.0.min(self.end.0)..=self.anchor.0.max(self.end.0),
            self.anchor.1.min(self.end.1)..=self.anchor.1.max(self.end.1),
        )
    }
    fn contains(self, r: usize, c: usize) -> bool {
        let (rows, cols) = self.bounds();
        rows.contains(&r) && cols.contains(&c)
    }
}

/// A pane has one immutable source; refreshing never consults another profile.
#[derive(Clone)]
pub(super) struct Source(pub Connection);

impl Source {
    pub fn belongs_to(&self, agents: &crate::desktop::agent_status::LiveAgents) -> bool {
        agents.belongs_to(self.identity())
    }

    fn connect(&self) -> Client {
        Client::bound(self.0.clone())
    }

    fn identity(&self) -> &Identity {
        self.0.identity()
    }
}

impl gpui::EventEmitter<super::Leave> for Sheets {}

#[derive(Clone)]
struct PendingMeta {
    profile_id: String,
    key: DraftKey,
    outgoing: Outgoing,
    captured_draft_gen: Option<u64>,
}

enum SheetSubmitError {
    PersistFailed,
    Api(api::Error),
}

pub(super) struct Sheets {
    text_selection: std::cell::RefCell<super::selection::Selection>,
    window: gpui::AnyWindowHandle,
    focus: gpui::FocusHandle,
    rows_scroll: UniformListScrollHandle,
    columns_scroll: ScrollHandle,
    source: Source,
    client: Option<Client>,
    catalog: Vec<Record>,
    open: Option<Open>,
    history: Option<Page>,
    history_cursors: Vec<Option<String>>,
    history_cursor: Option<String>,
    selection: Option<Selection>,
    /// Cells a message points at, selected once their tab is read.
    showing: Option<ConversationSheetAnchor>,
    /// A left-button press on a cell is extending the selection.
    dragging: bool,
    /// Which copy the "Copied" indicator belongs to, and whether it shows.
    copied: (usize, bool),
    /// The open workbook's conversation.
    conversation: Entity<Conversation>,
    /// Each workbook's conversation, by workbook identity, so a thread never
    /// moves to another workbook or recipient (LRU-capped to bound memory).
    conversations: RetainedConversations,
    /// The message whose request is pending, and its conversation.
    message: Option<(Entity<Conversation>, usize)>,
    export_open: bool,
    export_dismissed: Option<((), std::time::Instant)>,
    /// Shares the open workbook's revision with a connected profile.
    pub(super) share: Entity<super::share_menu::ShareMenu>,
    pending: Option<Prepared>,
    pending_uncertain: bool,
    pending_meta: Option<PendingMeta>,
    feedback_receipt: Option<FeedbackReceipt>,
    /// Whether the pane holding it can be seen.
    visible: std::rc::Rc<std::cell::Cell<bool>>,
    /// Redraws the shelf when an age it shows changes.
    clock: super::Clock,
    /// Whether its section is selected in its pane.
    shown: bool,
    busy: bool,
    /// The shelf's own check for new workbooks is reading.
    polling: bool,
    /// Counts explicit shelf reads, so a check that began before one is dropped.
    shelf_reads: u64,
    /// When the whole shelf was last read: a change on a later page moves
    /// nothing on the first, so the check reads it all again past
    /// [`SHELF_WHOLE`].
    shelf_whole_at: Option<std::time::Instant>,
    /// Whether `error` says the last shelf read failed, which a check that
    /// reads the shelf clears.
    shelf_failed: bool,
    error: Option<String>,
    notice: Option<String>,
    /// What the list shows: its search, filters and sort.
    list: super::listing::Filter,
    /// The list's search field.
    search: Entity<crate::desktop::name::NameField>,
    /// The card grid's width, measured as it is drawn.
    width: super::listing::Width,
    /// Keeps the item the keyboard is on in sight.
    reveal: super::listing::Reveal,
    /// The workbook the archive question is about, and its title.
    asking: Option<(String, String)>,
    /// The workbook a link asked for before the shelf was first read.
    linked: Option<Id>,
    /// Pinned workbooks' first rows, by sheet and revision; `None` while read.
    previews: std::collections::HashMap<(String, String), PreviewRead>,
    _input: Subscription,
    _inputs: Vec<Subscription>,
    _poll: gpui::Task<()>,
}

/// How often the shown shelf checks for new and changed workbooks.
const SHELF_EVERY: std::time::Duration = std::time::Duration::from_secs(3);

/// How often the shown shelf is read whole, whatever its first page says.
const SHELF_WHOLE: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether the first shelf page Core lists, most recently changed
/// first, shows the workbooks and revisions already on the shelf.
fn same_shelf(shelf: &[Record], first: &Page) -> bool {
    first.items.len() <= shelf.len()
        && (first.next_cursor.is_some() || first.items.len() == shelf.len())
        && first.items.iter().zip(shelf).all(|(listed, shown)| {
            listed.sheet_id == shown.sheet_id
                && listed.revision_id == shown.revision_id
                && listed.agent_name == shown.agent_name
        })
}
impl Sheets {
    pub fn new(
        source: Source,
        visible: std::rc::Rc<std::cell::Cell<bool>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let conversation = cx.new(|cx| {
            Conversation::delivered_by_owner("about this sheet", visible.clone(), window, cx)
                .with_return_focus(focus.clone())
        });
        let input = Self::watch(&conversation, cx);
        // Its shelf marks which workbooks were opened; an open one does not,
        // nor one in a section or pane not shown.
        let opened = cx.observe_global::<super::seen::Opened>(|sheets: &mut Self, cx| {
            if sheets.shown && sheets.visible.get() && sheets.open.is_none() {
                cx.notify();
            }
        });
        let pinned = cx.observe_global::<super::pins::Pinned>(|sheets: &mut Self, cx| {
            if sheets.shown && sheets.visible.get() && sheets.open.is_none() {
                cx.notify();
            }
        });
        let archived = cx.observe_global::<super::archive::Archived>(|sheets: &mut Self, cx| {
            if sheets.shown && sheets.visible.get() && sheets.open.is_none() {
                cx.notify();
            }
        });
        let search = cx.new(|cx| crate::desktop::name::NameField::bare_filter(window, cx));
        let searched = cx.subscribe_in(
            &search,
            window,
            |sheets: &mut Self, _, event: &crate::desktop::name::NameEvent, window, cx| {
                match event {
                    crate::desktop::name::NameEvent::Changed(query) => {
                        sheets.list.query = query.clone();
                        cx.notify();
                    }
                    // Escape in the search gives the keys back to the list.
                    crate::desktop::name::NameEvent::Cancel => {
                        window.focus(&sheets.focus, cx);
                        cx.notify();
                    }
                    _ => {}
                }
            },
        );
        let poll = cx.spawn(async move |sheets, cx| {
            loop {
                cx.background_executor().timer(SHELF_EVERY).await;
                if sheets.update(cx, |sheets, cx| sheets.poll(cx)).is_err() {
                    return;
                }
            }
        });
        let share = cx
            .new(|_| super::share_menu::ShareMenu::new(source.0.clone()).with_focus(focus.clone()));
        let mut state = Self {
            text_selection: Default::default(),
            window: window.window_handle(),
            focus,
            rows_scroll: UniformListScrollHandle::new(),
            columns_scroll: ScrollHandle::new(),
            source,
            client: None,
            linked: None,
            catalog: Vec::new(),
            open: None,
            history: None,
            history_cursors: Vec::new(),
            history_cursor: None,
            selection: None,
            showing: None,
            dragging: false,
            copied: (0, false),
            conversation,
            conversations: RetainedConversations::new(RETAINED_CONVERSATION_CAP),
            message: None,
            export_open: false,
            export_dismissed: None,
            share,
            pending: None,
            pending_uncertain: false,
            pending_meta: None,
            feedback_receipt: None,
            visible,
            clock: super::Clock::default(),
            shown: true,
            busy: false,
            polling: false,
            shelf_reads: 0,
            shelf_whole_at: None,
            shelf_failed: false,
            error: None,
            notice: None,
            list: Default::default(),
            search,
            width: Default::default(),
            reveal: Default::default(),
            asking: None,
            previews: Default::default(),
            _input: input,
            _inputs: vec![opened, pinned, archived, searched],
            _poll: poll,
        };
        // Made in a hidden window, it reads the shelf once it shows.
        if state.visible.get() {
            state.catalog(cx);
        }
        state
    }

    /// Its pane shows again: read the shelf if it never was, and the open
    /// workbook's conversation, then draw.
    pub(super) fn wake(&mut self, cx: &mut Context<Self>) {
        if self.shelf_reads == 0 {
            self.catalog(cx);
        }
        self.conversation
            .update(cx, |conversation, cx| conversation.read_now(cx));
        cx.notify();
    }
    /// Whether its section is selected; another section's drop its clock,
    /// and selecting it again draws it afresh.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        if !shown {
            // Neither menu left open reopens on return.
            self.export_open = false;
            self.share.update(cx, |share, cx| {
                share.dismiss(cx);
            });
            // A link waiting on the shelf's first read opens nothing later.
            self.linked = None;
            self.asking = None;
            self.clock = super::Clock::default();
        }
        self.sync_conversation(cx);
    }
    /// The outer pane may have taken focus on mouse-down before the notice did.
    pub(super) fn notice_key(&self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let mut selection = self.text_selection.borrow_mut();
        key.key == "c" && selection.has_selection() && selection.key(key, cx)
    }

    fn key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let command = if cfg!(target_os = "macos") {
            key.modifiers.platform
        } else {
            key.modifiers.control
        };
        if !self.focus.is_focused(window) {
            return;
        } else if key.key == "escape" && !key.modifiers.modified() {
            // Up one level; on the shelf, the view itself is left, but
            // never by a held key's repeats.
            if event.is_held {
                return;
            }
            if !self.escape(cx) {
                cx.emit(super::Leave);
            }
        } else if command && key.key == "c" && self.text_selection.borrow().has_selection() {
            self.text_selection.borrow().copy(cx);
        } else if self.history.is_some() {
            return;
        } else if self.open.is_none() {
            if !self.list_key(key, window, cx) {
                return;
            }
        } else if command && key.key == "c" {
            self.copy(cx);
        } else if let Some((open, selection)) = self.open.as_ref().zip(self.selection) {
            let (mut row, mut col) = selection.end;
            match key.key.as_str() {
                "up" => row = row.saturating_sub(1),
                "down" => row = (row + 1).min(open.grid.rows.len().saturating_sub(1)),
                "left" => col = col.saturating_sub(1),
                "right" | "tab" if !key.modifiers.shift => {
                    col = (col + 1).min(open.grid.columns.len().saturating_sub(1))
                }
                "right" => col = (col + 1).min(open.grid.columns.len().saturating_sub(1)),
                "tab" => col = col.saturating_sub(1),
                _ => return,
            }
            self.select(row, col, key.modifiers.shift && key.key != "tab", cx);
            if self
                .selection
                .is_some_and(|selected| selected.end == (row, col))
            {
                self.rows_scroll
                    .scroll_to_item(row, ScrollStrategy::Nearest);
                let mut offset = self.columns_scroll.offset();
                let width = self.columns_scroll.bounds().size.width;
                offset.x = reveal_column(offset.x, width, col);
                self.columns_scroll.set_offset(offset);
            }
        } else {
            return;
        }
        window.prevent_default();
        cx.stop_propagation();
    }
    /// Release an uncertain pending lock once its 7-day idempotency window has
    /// expired (or origin changed) while keeping the message, original text,
    /// and warning in the conversation so Edit as new and selection work.
    fn release_expired_pending(&mut self, cx: &mut Context<Self>) {
        if self.busy || !self.pending_uncertain || self.pending.is_none() {
            return;
        }
        let blocked = self.pending_meta.as_ref().is_some_and(|meta| {
            drafts::check_replay(&meta.outgoing, self.source.identity(), drafts::now_ms())
                != ReplayCheck::Allowed
        });
        if blocked {
            self.pending = None;
            self.pending_uncertain = false;
            self.pending_meta = None;
            self.sync_conversation(cx);
        }
    }

    /// Whether the pane may close this view: no feedback draft and no
    /// feedback request still waiting for its answer. Says why when not.
    pub fn can_leave(&mut self, cx: &mut Context<Self>) -> bool {
        self.release_expired_pending(cx);
        let message = if !self.conversation.read(cx).draft(cx).is_empty() {
            "Send or clear the feedback draft before leaving Sheets."
        } else if self.pending_uncertain {
            "Retry the feedback whose delivery is unknown before leaving Sheets."
        } else if self.pending.is_some() {
            "Wait for the feedback to be sent before leaving Sheets."
        } else {
            return true;
        };
        self.fail(message, cx);
        cx.notify();
        false
    }

    /// Up one level: the archive question closes; in an open workbook the
    /// export menu closes, then its revision history returns to the cells,
    /// then the workbook to the list. Returns false on the list, where there
    /// is no level to go up.
    pub fn escape(&mut self, cx: &mut Context<Self>) -> bool {
        // The archive question closes first, archiving nothing.
        if self.asking.take().is_some() {
            cx.notify();
            return true;
        }
        if !self.is_open() {
            return false;
        }
        if self.share.update(cx, |share, cx| share.dismiss(cx)) {
            return true;
        }
        if self.export_open {
            self.export_open = false;
        } else if self.history.is_some() {
            if !self.busy {
                self.history = None;
                self.sync_conversation(cx);
            }
        } else {
            self.back(cx);
        }
        cx.notify();
        true
    }

    /// Restore keyboard focus to the sheet view (for elevated top-bar actions
    /// that sit outside the view's focus-tracking element).
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
    }

    /// Back from a workbook to the shelf, as clicking Sheets in the top bar goes.
    pub fn back(&mut self, cx: &mut Context<Self>) {
        self.export_open = false;
        self.share.update(cx, |share, cx| {
            share.dismiss(cx);
        });
        if self.clean(cx) {
            self.catalog(cx);
        }
    }

    fn clean(&mut self, cx: &mut Context<Self>) -> bool {
        self.release_expired_pending(cx);
        if !self.conversation.read(cx).draft(cx).is_empty() {
            self.fail(
                "Send or clear the feedback draft before changing the workbook or revision.",
                cx,
            );
            return false;
        }
        if self.busy {
            return false;
        }
        if self.pending.is_some() {
            self.fail(
                "Retry the feedback whose delivery is unknown before doing anything else here.",
                cx,
            );
            return false;
        }
        true
    }
    fn fail(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.error = Some(message.into());
        // Kept while not shown; showing it draws it.
        if self.shown && self.visible.get() {
            cx.notify();
        }
    }
    fn begin(&mut self, cx: &mut Context<Self>) {
        // Block native input before yielding; waiting for render leaves an input gap.
        let shown = self.shown && self.visible.get();
        self.conversation
            .update(cx, |c, cx| c.hold(true, shown, cx));
        self.busy = true;
        self.error = None;
        self.shelf_failed = false;
        self.notice = None;
        if self.shown && self.visible.get() {
            cx.notify();
        }
    }
    fn catalog(&mut self, cx: &mut Context<Self>) {
        if !self.clean(cx) {
            return;
        }
        // The last feedback's receipt belongs to the workbook it was for.
        self.feedback_receipt = None;
        self.begin(cx);
        self.shelf_reads += 1;
        let source = self.source.clone();
        let work = cx.background_executor().spawn(async move {
            let client = source.connect();
            let records = client.list_all()?;
            Ok::<_, api::Error>((client, records))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |s, cx| {
                s.busy = false;
                match result {
                    Ok((client, records)) => {
                        s.client = Some(client);
                        s.shelf_failed = false;
                        s.shelf_whole_at = Some(std::time::Instant::now());
                        s.catalog = records;
                        s.open = None;
                        s.history = None;
                        s.history_cursors.clear();
                        s.history_cursor = None;
                        if let Some(sheet) = s.linked.take() {
                            s.open_linked(sheet, cx);
                        }
                    }
                    Err(e) => {
                        s.error = Some(e.message().into());
                        s.shelf_failed = true;
                        s.linked = None;
                    }
                }
                s.sync_conversation(cx);
                if s.shown && s.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }
    #[cfg(test)]
    pub(super) fn catalog_ready(&self) -> bool {
        !self.busy && !self.catalog.is_empty()
    }

    #[cfg(test)]
    pub(super) fn open_sheet_tab_for_test(
        &mut self,
        sheet_id: &str,
        tab_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(record) = self
            .catalog
            .iter()
            .find(|r| r.sheet_id.to_string() == sheet_id)
            .cloned()
        else {
            return false;
        };
        let tab = tab_id.and_then(Id::parse);
        self.open_record(record, tab, 0, 0, cx);
        true
    }

    #[cfg(test)]
    pub(super) fn select_open_tab_for_test(
        &mut self,
        tab_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(open) = &self.open else {
            return false;
        };
        let Some(id) = Id::parse(tab_id) else {
            return false;
        };
        self.open_record(open.record.clone(), Some(id), 0, 0, cx);
        true
    }

    #[cfg(test)]
    pub(super) fn open_place(&self) -> Option<(String, String)> {
        if self.busy {
            return None;
        }
        let open = self.open.as_ref()?;
        Some((
            open.record.sheet_id.to_string(),
            open.grid.tab_id.to_string(),
        ))
    }

    /// Open workbook `sheet_id` at its newest revision, as a link to it
    /// asks: once the shelf is first read, or now.
    pub(super) fn open_sheet(&mut self, sheet_id: &str, cx: &mut Context<Self>) {
        let Some(sheet) = Id::parse(sheet_id) else {
            return;
        };
        if self.client.is_some() {
            if self.busy {
                // The read under way gives way to it when it finishes.
                self.linked = Some(sheet);
            } else {
                self.open_linked(sheet, cx);
            }
        } else {
            // The shelf's first read opens it; after a failed one, a new
            // read starts here.
            self.linked = Some(sheet);
            if !self.busy {
                self.catalog(cx);
            }
        }
    }

    /// Open the workbook a link chose while a read was under way, instead
    /// of what that read brought; whether there was one.
    fn follow_link(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(sheet) = self.linked.take() else {
            return false;
        };
        self.open_linked(sheet, cx);
        // A draft or an unsent message keeps this sheet: the caller goes on.
        self.busy
    }

    fn open_linked(&mut self, sheet: Id, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if !self.clean(cx) {
            return;
        }
        self.begin(cx);
        let work = cx
            .background_executor()
            .spawn(async move { client.record(&sheet, None) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |s, cx| {
                s.busy = false;
                if s.follow_link(cx) {
                    return;
                }
                match result {
                    Ok(record) => s.open_record(record, None, 0, 0, cx),
                    Err(e) => {
                        s.sync_conversation(cx);
                        s.fail(e.message(), cx);
                    }
                }
            });
        })
        .detach();
    }

    /// While the shelf is shown and can be seen, read its first page and,
    /// when that differs from the shelf or [`SHELF_WHOLE`] has passed, the
    /// whole shelf again, leaving the rest of the pane as it is.
    fn poll(&mut self, cx: &mut Context<Self>) {
        if self.polling || !self.shelf_shown() {
            return;
        }
        self.polling = true;
        // Without a client the shelf's first read failed: this one retries it.
        let (client, source) = (self.client.clone(), self.source.clone());
        let shelf = self.catalog.clone();
        let reads = self.shelf_reads;
        let due = self
            .shelf_whole_at
            .is_none_or(|at| at.elapsed() >= SHELF_WHOLE);
        let first = cx.background_executor().spawn(async move {
            let client = client.unwrap_or_else(|| source.connect());
            // Due for a whole read, the first page tells nothing more.
            if due {
                return Ok::<_, api::Error>((false, client));
            }
            let first = client.list(None, None)?;
            Ok((same_shelf(&shelf, &first), client))
        });
        cx.spawn(async move |this, cx| {
            let first = first.await;
            // Only a shelf still shown, and not read meanwhile, reads on.
            let current = |s: &Self| s.shelf_shown() && s.shelf_reads == reads;
            let failed = |s: &mut Self, error: api::Error, cx: &mut Context<Self>| {
                s.polling = false;
                // Another message showing stays; a later check says this again.
                if current(s) && (s.shelf_failed || s.error.is_none()) {
                    s.shelf_failed = true;
                    s.fail(error.message(), cx);
                }
            };
            let (same, client) = match first {
                Ok(read) => read,
                Err(error) => {
                    let _ = this.update(cx, |s, cx| failed(s, error, cx));
                    return;
                }
            };
            if !this.read_with(cx, |s, _| current(s)).unwrap_or(false) {
                let _ = this.update(cx, |s, _| s.polling = false);
                return;
            }
            let records = if same {
                None
            } else {
                let reader = client.clone();
                match cx
                    .background_executor()
                    .spawn(async move { reader.list_all() })
                    .await
                {
                    Ok(records) => Some(records),
                    Err(error) => {
                        let _ = this.update(cx, |s, cx| failed(s, error, cx));
                        return;
                    }
                }
            };
            let _ = this.update(cx, |s, cx| {
                s.polling = false;
                if !current(s) {
                    return;
                }
                s.client.get_or_insert(client);
                // A failed shelf read says so until a read of it succeeds.
                let mut changed = std::mem::take(&mut s.shelf_failed) && s.error.take().is_some();
                if let Some(records) = records {
                    s.shelf_whole_at = Some(std::time::Instant::now());
                    s.catalog = records;
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }
    /// Whether the shelf is drawn and nothing else is reading.
    fn shelf_shown(&self) -> bool {
        self.shown
            && self.visible.get()
            && self.open.is_none()
            && self.history.is_none()
            && !self.busy
    }
    fn open_record(
        &mut self,
        record: Record,
        tab: Option<Id>,
        row: usize,
        column: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.clean(cx) {
            return;
        }
        self.asking = None;
        self.export_open = false;
        self.feedback_receipt = None;
        super::seen::mark_keys(&seen_keys(&record, self.source.identity()), cx);
        self.read_grid(record, tab, row, column, cx);
    }
    fn read_grid(
        &mut self,
        record: Record,
        tab: Option<Id>,
        row: usize,
        column: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(tab) = tab
            .filter(|id| record.tabs.iter().any(|t| &t.tab_id == id))
            .or_else(|| record.tabs.first().map(|t| t.tab_id.clone()))
        else {
            return;
        };
        let query = RangeQuery {
            sheet_id: record.sheet_id.clone(),
            revision_id: record.revision_id.clone(),
            tab_id: tab,
            row_offset: row,
            row_limit: 40,
            column_offset: column,
            column_limit: 12,
            order: Order::View,
        };
        let pages = self
            .open
            .as_ref()
            .filter(|old| {
                old.record.sheet_id == record.sheet_id
                    && old.record.revision_id == record.revision_id
                    && old.grid.tab_id == query.tab_id
            })
            .map(|old| {
                old.pages.clone().moved(
                    (old.query.row_offset, old.query.column_offset),
                    (row, column),
                )
            })
            .unwrap_or_default();
        self.begin(cx);
        let work = cx.background_executor().spawn(async move {
            let grid = client.range(&query)?;
            Ok::<_, api::Error>(Open {
                record,
                grid,
                query,
                pages,
            })
        });
        let window = self.window;
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = window.update(cx, |_, window, cx| {
                let _ = this.update(cx, |s, cx| {
                    s.busy = false;
                    let showing = s.showing.take();
                    if s.follow_link(cx) {
                        return;
                    }
                    match result {
                        Ok(open) => {
                            // A draft must never acquire a different revision or page context.
                            if !s.conversation.read(cx).draft(cx).is_empty() {
                                s.sync_conversation(cx);
                                s.fail(
                                    "The displayed revision was kept to preserve your feedback draft.",
                                    cx,
                                );
                                return;
                            }
                            s.open = Some(open);
                            s.selection = None;
                            s.rows_scroll = UniformListScrollHandle::new();
                            s.columns_scroll = ScrollHandle::new();
                            s.history = None;
                            s.history_cursors.clear();
                            s.history_cursor = None;
                            s.attach_conversation(window, cx);
                            if let Some(sheet) = showing {
                                s.select_anchor(&sheet, cx);
                            }
                        }
                        Err(e) => {
                            s.error = Some(e.message().into());
                            s.sync_conversation(cx);
                        }
                    }
                    if s.shown && s.visible.get() {
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }
    fn latest(&mut self, cx: &mut Context<Self>) {
        if !self.clean(cx) {
            return;
        }
        let Some((client, open)) = self.client.clone().zip(self.open.as_ref()) else {
            return;
        };
        let sheet = open.record.sheet_id.clone();
        let tab = open.grid.tab_id.clone();
        let row = open.query.row_offset;
        let col = open.query.column_offset;
        self.begin(cx);
        let work = cx
            .background_executor()
            .spawn(async move { client.record(&sheet, None) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |s, cx| {
                s.busy = false;
                if s.follow_link(cx) {
                    return;
                }
                match result {
                    Ok(record) => s.read_grid(record, Some(tab), row, col, cx),
                    Err(e) => {
                        s.sync_conversation(cx);
                        s.fail(e.message(), cx);
                    }
                }
            });
        })
        .detach();
    }
    /// Whether the cell was selected; it is refused while busy or pending.
    fn select(&mut self, row: usize, column: usize, extend: bool, cx: &mut Context<Self>) -> bool {
        self.release_expired_pending(cx);
        if self.busy {
            return false;
        }
        if self.pending.is_some() {
            self.fail(
                "Retry the feedback whose delivery is unknown before changing the selection.",
                cx,
            );
            return false;
        }
        let Some(open) = &self.open else {
            return false;
        };
        let Some(selection) = select_cell(
            &open.grid,
            self.pending.as_ref(),
            self.selection,
            (row, column),
            extend,
        ) else {
            return false;
        };
        self.text_selection.borrow_mut().clear();
        self.selection = Some(selection);
        self.sync_conversation(cx);
        cx.notify();
        true
    }
    /// Select whole columns (or rows) of the displayed cells from their
    /// headers, extending from the selection's anchor with Shift.
    fn select_line(&mut self, column: bool, index: usize, extend: bool, cx: &mut Context<Self>) {
        self.release_expired_pending(cx);
        if self.busy {
            return;
        }
        if self.pending.is_some() {
            self.fail(
                "Retry the feedback whose delivery is unknown before changing the selection.",
                cx,
            );
            return;
        }
        let Some(open) = &self.open else {
            return;
        };
        let (rows, columns) = (open.grid.rows.len(), open.grid.columns.len());
        if let Some(selection) =
            line_selection(self.selection, column, index, extend, rows, columns)
        {
            self.text_selection.borrow_mut().clear();
            self.selection = Some(selection);
            self.sync_conversation(cx);
            cx.notify();
        }
    }
    /// Show "Copied" briefly; a later copy keeps it up for its own while.
    fn flash_copied(&mut self, cx: &mut Context<Self>) {
        let copy = self.copied.0 + 1;
        self.copied = (copy, true);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |s, cx| {
                if s.copied.0 == copy {
                    s.copied.1 = false;
                    if s.shown && s.visible.get() {
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }
    /// Route a conversation's sends and retries to this view's delivery.
    fn watch(conversation: &Entity<Conversation>, cx: &mut Context<Self>) -> Subscription {
        cx.subscribe(conversation, |s, conversation, event, cx| match event {
            ConversationEvent::Send(index) => s.send_feedback(conversation, *index, cx),
            ConversationEvent::Retry(index) => {
                s.release_expired_pending(cx);
                let same = s
                    .message
                    .as_ref()
                    .is_some_and(|(pending, at)| *pending == conversation && at == index);
                if let Some(request) = s.pending.clone().filter(|_| same) {
                    s.submit(request, conversation, *index, cx);
                }
            }
            ConversationEvent::ClearUncertain(index) => {
                let same = s
                    .message
                    .as_ref()
                    .is_some_and(|(pending, at)| *pending == conversation && at == index);
                if same {
                    s.pending = None;
                    s.pending_uncertain = false;
                    s.message = None;
                    s.pending_meta = None;
                    s.sync_conversation(cx);
                    cx.notify();
                }
            }
            ConversationEvent::Show(anchor) => {
                if let Some(sheet) = &anchor.sheet {
                    s.show_anchor(sheet.clone(), cx);
                }
            }
        })
    }
    /// Select the cells a message points at, opening their tab first.
    fn show_anchor(&mut self, sheet: ConversationSheetAnchor, cx: &mut Context<Self>) {
        let Some(open) = &self.open else {
            return;
        };
        if open.grid.tab_id.to_string() == sheet.tab_id {
            self.select_anchor(&sheet, cx);
            return;
        }
        let Some(tab) = open
            .record
            .tabs
            .iter()
            .find(|tab| tab.tab_id.to_string() == sheet.tab_id)
            .map(|tab| tab.tab_id.clone())
        else {
            return;
        };
        let record = open.record.clone();
        if !self.clean(cx) {
            return;
        }
        self.showing = Some(sheet);
        self.open_record(record, Some(tab), 0, 0, cx);
    }
    /// Select the shown cells among `sheet`'s rows and columns; cells on
    /// another page are not found.
    fn select_anchor(&mut self, sheet: &ConversationSheetAnchor, cx: &mut Context<Self>) {
        self.release_expired_pending(cx);
        if self.busy {
            return;
        }
        if self.pending.is_some() {
            self.fail(
                "Retry the feedback whose delivery is unknown before changing the selection.",
                cx,
            );
            return;
        }
        let Some(open) = &self.open else {
            return;
        };
        let span = |found: Vec<usize>| Some((*found.iter().min()?, *found.iter().max()?));
        let rows = span(
            open.grid
                .rows
                .iter()
                .enumerate()
                .filter(|(_, row)| sheet.row_ids.contains(&row.row_id.to_string()))
                .map(|(at, _)| at)
                .collect(),
        );
        let columns = span(
            open.grid
                .columns
                .iter()
                .enumerate()
                .filter(|(_, column)| sheet.column_ids.contains(&column.column_id.to_string()))
                .map(|(at, _)| at)
                .collect(),
        );
        let Some(((top, bottom), (left, right))) = rows.zip(columns) else {
            return;
        };
        self.text_selection.borrow_mut().clear();
        self.selection = Some(Selection {
            anchor: (top, left),
            end: (bottom, right),
        });
        self.sync_conversation(cx);
        cx.notify();
    }
    fn submit(
        &mut self,
        request: Prepared,
        conversation: Entity<Conversation>,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        if self.busy {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let was_uncertain = self.pending_uncertain;
        let meta = self.pending_meta.clone();
        let sent_request_id = meta.as_ref().map(|m| m.outgoing.request_id.clone());
        if let Some(meta) = &meta
            && let Err(why) = drafts::mark_outgoing(
                &meta.profile_id,
                &meta.key,
                meta.outgoing.clone(),
                meta.captured_draft_gen,
            )
        {
            conversation.update(cx, |c, cx| {
                c.complete(index, Outcome::Refused(why.into()), cx)
            });
            return;
        }
        conversation.update(cx, |c, cx| c.resending(index, cx));
        self.pending = Some(request.clone());
        self.message = Some((conversation.clone(), index));
        self.begin(cx);
        let work = cx.background_executor().spawn(async move {
            if let Some(meta) = &meta
                && drafts::persist_before_send(
                    &meta.profile_id,
                    &meta.key,
                    &meta.outgoing.request_id,
                    &meta.outgoing.payload,
                )
                .is_err()
            {
                let settlement = drafts::settle_refused_on_worker(
                    &meta.profile_id,
                    &meta.key,
                    &meta.outgoing.request_id,
                    None,
                    Some(drafts::not_saved(was_uncertain)),
                );
                return (Err(SheetSubmitError::PersistFailed), settlement);
            }
            let result = client.submit(&request).map_err(SheetSubmitError::Api);
            let mut settlement = drafts::RefusalSettlement::Cleared;
            if let Some(meta) = &meta {
                match &result {
                    Ok(_) => drafts::settle_accepted_on_worker(
                        &meta.profile_id,
                        &meta.key,
                        &meta.outgoing.request_id,
                        &[],
                    ),
                    Err(SheetSubmitError::Api(error)) => {
                        if unresolved_mutation(was_uncertain, error) {
                            drafts::settle_uncertain_on_worker(
                                &meta.profile_id,
                                &meta.key,
                                &meta.outgoing.request_id,
                            );
                        } else if *error == api::Error::RequestConflict && was_uncertain {
                            // After prior uncertainty, RequestConflict keeps text
                            // and "may have been sent" across restart while
                            // stopping retries of this ID.
                            drafts::settle_conflict_after_uncertain_on_worker(
                                &meta.profile_id,
                                &meta.key,
                                &meta.outgoing.request_id,
                            );
                        } else {
                            settlement = drafts::settle_refused_on_worker(
                                &meta.profile_id,
                                &meta.key,
                                &meta.outgoing.request_id,
                                None,
                                Some(error.message()),
                            );
                        }
                    }
                    Err(SheetSubmitError::PersistFailed) => {}
                }
            }
            (result, settlement)
        });
        cx.spawn(async move |this, cx| {
            let (result, settlement) = work.await;
            let _ = this.update(cx, |s, cx| {
                s.busy = false;
                if let Some(req_id) = sent_request_id.as_deref() {
                    conversation.update(cx, |c, _| {
                        c.apply_refusal_settlement(index, settlement, req_id);
                    });
                }
                match result {
                    Ok(receipt) => {
                        s.pending = None;
                        s.pending_uncertain = false;
                        s.pending_meta = None;
                        conversation.update(cx, |c, cx| {
                            c.complete(
                                index,
                                Outcome::Accepted(receipt.delivery.message().into()),
                                cx,
                            )
                        });
                        s.notice = Some(receipt.delivery.message().into());
                        s.feedback_receipt = Some(receipt);
                    }
                    Err(SheetSubmitError::PersistFailed) => {
                        if !s.pending_uncertain {
                            s.pending = None;
                            s.pending_meta = None;
                        }
                        conversation.update(cx, |c, cx| {
                            c.complete(
                                index,
                                Outcome::Refused(drafts::not_saved(was_uncertain).into()),
                                cx,
                            )
                        });
                    }
                    Err(SheetSubmitError::Api(error)) => {
                        let prior_uncertain = s.pending_uncertain;
                        let outcome =
                            feedback_error(&mut s.pending, &mut s.pending_uncertain, &error);
                        if s.pending.is_none() {
                            s.pending_meta = None;
                        } else if let Some(meta) = &mut s.pending_meta {
                            meta.outgoing.was_uncertain = s.pending_uncertain;
                        }
                        if error == api::Error::RequestConflict && prior_uncertain {
                            let reason = match outcome {
                                Outcome::Unknown(msg) | Outcome::Refused(msg) => msg,
                                _ => error.message().into(),
                            };
                            conversation.update(cx, |c, cx| {
                                c.complete_conflict_after_uncertain(index, reason, cx)
                            });
                        } else {
                            conversation.update(cx, |c, cx| c.complete(index, outcome, cx));
                        }
                    }
                }
                // A link followed while this was sent opens now.
                if s.follow_link(cx) {
                    return;
                }
                s.sync_conversation(cx);
                // Kept while not shown; showing it draws it.
                if s.shown && s.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
impl Sheets {
    /// What a message written now points at: the shown revision, the
    /// selected cells by their stable identities, and their label.
    fn place(&self, open: &Open) -> Option<ConversationAnchor> {
        let sheet = match self.selection {
            Some(selection) => {
                let (rows, columns) = selection.bounds();
                Some(ConversationSheetAnchor {
                    tab_id: open.grid.tab_id.to_string(),
                    row_ids: open
                        .grid
                        .rows
                        .get(rows)?
                        .iter()
                        .map(|row| row.row_id.to_string())
                        .collect(),
                    column_ids: open
                        .grid
                        .columns
                        .get(columns)?
                        .iter()
                        .map(|column| column.column_id.to_string())
                        .collect(),
                })
            }
            None => None,
        };
        Some(ConversationAnchor {
            revision_id: Some(open.record.revision_id.to_string()),
            sheet,
            label: self.anchor(open),
        })
    }

    /// What a message refers to: the selected cells on their tab, such as
    /// `Runs!C4` or `Runs!B2:F9`, or the whole workbook without a selection.
    fn anchor(&self, open: &Open) -> Option<String> {
        let Some(selection) = self.selection else {
            return Some(format!("Whole workbook: {}", open.record.title));
        };
        let tab = open
            .record
            .tabs
            .iter()
            .find(|tab| tab.tab_id == open.grid.tab_id)?
            .name
            .clone();
        let (rows, columns) = selection.bounds();
        let rows: Vec<_> = open.grid.rows.get(rows)?.iter().map(|r| r.index).collect();
        let columns: Vec<_> = open
            .grid
            .columns
            .get(columns)?
            .iter()
            .map(|c| c.index)
            .collect();
        selection_label(&tab, &rows, &columns)
    }
}

fn selection_label(tab: &str, rows: &[usize], columns: &[usize]) -> Option<String> {
    let mut rows = rows.to_vec();
    let mut columns = columns.to_vec();
    rows.sort_unstable();
    columns.sort_unstable();
    let start = format!("{}{}", column_name(*columns.first()?), rows.first()?);
    let end = format!("{}{}", column_name(*columns.last()?), rows.last()?);
    let contiguous = |indices: &[usize]| {
        indices
            .windows(2)
            .all(|pair| pair[0].checked_add(1) == Some(pair[1]))
    };
    Some(if !contiguous(&rows) || !contiguous(&columns) {
        format!("{tab}: {} selected cells", rows.len() * columns.len())
    } else if start == end {
        format!("{tab}!{start}")
    } else {
        format!("{tab}!{start}:{end}")
    })
}

/// Keys for a workbook revision, then for the workbook across revisions.
fn seen_keys(record: &Record, origin: &Identity) -> [String; 2] {
    let prefix = format!("{}|", super::seen::origin_key(origin));
    [
        format!("{prefix}sheet|{}", record.revision_id),
        format!("{prefix}sheet-thing|{}", record.sheet_id),
    ]
}

fn feedback_error(
    pending: &mut Option<Prepared>,
    uncertain: &mut bool,
    error: &api::Error,
) -> Outcome {
    let was_uncertain = *uncertain;
    *uncertain = unresolved_mutation(was_uncertain, error);
    if *uncertain {
        Outcome::Unknown(error.message().into())
    } else if was_uncertain && *error == api::Error::RequestConflict {
        *pending = None;
        Outcome::Unknown(
            "May have been sent; Agent Interface Core reported a conflict on this request ID. Check the sheet, then Edit as new or Discard."
                .into(),
        )
    } else {
        *pending = None;
        Outcome::Refused(error.message().into())
    }
}

fn unresolved_mutation(previously_uncertain: bool, error: &api::Error) -> bool {
    *error != api::Error::RequestConflict && (previously_uncertain || *error == api::Error::Unknown)
}

fn select_cell(
    grid: &Grid,
    pending: Option<&Prepared>,
    previous: Option<Selection>,
    cell: (usize, usize),
    extend: bool,
) -> Option<Selection> {
    if pending.is_some() || cell.0 >= grid.rows.len() || cell.1 >= grid.columns.len() {
        return None;
    }
    Some(Selection {
        anchor: if extend {
            previous.map_or(cell, |selection| selection.anchor)
        } else {
            cell
        },
        end: cell,
    })
}
fn commit_cursor(trail: &mut Vec<Option<String>>, current: &Option<String>, next: &Option<String>) {
    if next.is_none() {
        trail.clear();
    } else if next != current {
        if let Some(index) = trail.iter().position(|cursor| cursor == next) {
            trail.truncate(index);
        } else {
            trail.push(current.clone());
        }
    }
}
#[cfg(test)]
fn new_id() -> Id {
    Id::parse(uuid::Uuid::now_v7().simple().to_string()).expect("UUID format")
}

fn short_revision_label(revision_id: &str) -> String {
    let tail = &revision_id[revision_id.len().saturating_sub(8)..];
    format!("rev …{tail}")
}
fn column_name(mut n: usize) -> String {
    let mut s = String::new();
    while n > 0 {
        n -= 1;
        s.insert(0, (b'A' + (n % 26) as u8) as char);
        n /= 26;
    }
    s
}

impl super::selection::Selectable for Sheets {
    fn selection(&self) -> &std::cell::RefCell<super::selection::Selection> {
        &self.text_selection
    }
}

impl Render for Sheets {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::Clock::begin();
        let drawn = loop {
            self.text_selection.borrow_mut().begin();
            let content = self.draw(window, cx).into_any_element();
            if !self.text_selection.borrow_mut().finish() {
                break content;
            }
        };
        self.clock.end(self.visible.clone(), cx);
        drawn
    }
}

impl Sheets {
    /// Attach or create the open workbook's conversation outside `render()`,
    /// resting the previously active workbook's conversation and enforcing the
    /// retained-conversation LRU cap.
    fn attach_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = &self.open {
            let sheet = seen_keys(&open.record, self.source.identity())[1].clone();
            let pending = self.message.as_ref().map(|(c, _)| c.clone());
            let shown = if let Some(existing) = self.conversations.get(
                &sheet,
                |entity| pending.as_ref().is_some_and(|pending| entity == pending),
                cx,
            ) {
                existing
            } else {
                let focus = self.focus.clone();
                let conversation = cx.new(|cx| {
                    Conversation::about_sheet(
                        self.source.0.clone(),
                        open.record.sheet_id.to_string(),
                        self.visible.clone(),
                        window,
                        cx,
                    )
                    .with_return_focus(focus)
                });
                let sub = Self::watch(&conversation, cx);
                let keep_new = conversation.clone();
                self.conversations.insert(
                    sheet,
                    conversation.clone(),
                    Some(sub),
                    |entity| {
                        *entity == keep_new
                            || pending.as_ref().is_some_and(|pending| entity == pending)
                    },
                    cx,
                );
                conversation
            };
            if shown != self.conversation {
                // The workbook left keeps its thread, but reads Core no more.
                std::mem::replace(&mut self.conversation, shown)
                    .update(cx, |conversation, cx| conversation.set_active(false, cx));
            }
            let identity = self.source.identity().clone();
            let sheet_id = open.record.sheet_id.to_string();
            let revision_id = open.record.revision_id.to_string();
            let rev_label = short_revision_label(&revision_id);
            self.conversation.update(cx, |conversation, cx| {
                conversation.bind_owner_draft(
                    identity.clone(),
                    ConversationKind::Sheet,
                    sheet_id.clone(),
                    Some(revision_id),
                    Some(rev_label),
                    cx,
                );
            });
            let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
                kind: ConversationKind::Sheet,
                id: sheet_id.clone(),
            });
            if self.pending.is_none()
                && let Some(record) = drafts::get(&identity.profile_id, &draft_key)
                && let Some(outgoing) = record.outgoing
                && outgoing.was_uncertain
                && let OutgoingPayload::SheetFeedback {
                    sheet_id: saved_sheet,
                    observed_revision_id,
                    text,
                    anchor,
                    anchor_label,
                } = outgoing.payload.clone()
            {
                let orig_label = short_revision_label(&observed_revision_id);
                let idx = self.conversation.update(cx, |c, cx| {
                    c.restore_owner_uncertain(
                        outgoing.request_id.clone(),
                        outgoing.origin.clone(),
                        observed_revision_id.clone(),
                        orig_label.clone(),
                        text.clone(),
                        anchor_label.clone(),
                        outgoing.replay_conflicted,
                        cx,
                    )
                });
                if !outgoing.replay_conflicted
                    && saved_sheet == sheet_id
                    && drafts::check_replay(&outgoing, &identity, drafts::now_ms())
                        == ReplayCheck::Allowed
                    && let Some(client) = &self.client
                    && let (Some(parsed_sheet), Some(parsed_req), Some(parsed_rev)) = (
                        Id::parse(&saved_sheet),
                        Id::parse(&outgoing.request_id),
                        Id::parse(&observed_revision_id),
                    )
                    && let Some(restored_anchor) = match &anchor {
                        Some(saved) => saved.to_anchor().map(Some),
                        None => Some(None),
                    }
                    && let Ok(prepared) = client.prepare_feedback(
                        &parsed_sheet,
                        &api::Feedback::operator(
                            parsed_req,
                            parsed_rev,
                            FeedbackKind::Feedback,
                            text.clone(),
                            restored_anchor,
                        ),
                    )
                {
                    self.pending = Some(prepared);
                    self.pending_uncertain = true;
                    self.message = Some((self.conversation.clone(), idx));
                    self.pending_meta = Some(PendingMeta {
                        profile_id: identity.profile_id,
                        key: draft_key,
                        outgoing,
                        captured_draft_gen: None,
                    });
                }
            }
        }
        self.sync_conversation(cx);
    }

    /// Keep the active conversation's reads, recipient, place, and read-only
    /// hold in sync with sheet state transitions (never called from `render()`).
    pub(super) fn sync_conversation(&mut self, cx: &mut Context<Self>) {
        // Only a workbook's cells, shown, read Core.
        let active = self.shown && self.open.is_some() && self.history.is_none();
        let frozen = self.busy || self.pending.is_some();
        let (agent, place) = self
            .open
            .as_ref()
            .map(|open| (open.record.author_name.clone(), self.place(open)))
            .unwrap_or_default();
        self.conversation.update(cx, |conversation, cx| {
            conversation.set_active(active, cx);
            conversation.set_context(agent, place, frozen, cx)
        });
    }

    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.release_expired_pending(cx);
        let (t, c) = (tokens(), colors());
        let body = if self.open.is_some() {
            let column = div()
                .debug_selector(|| "sheet-column".into())
                .w_full()
                .max_w(px(ui::column_inner()))
                .h_full()
                .min_h_0()
                .overflow_hidden()
                .flex()
                .flex_col()
                .when_some(self.feedback_receipt.clone(), |e, receipt| {
                    e.child(self.feedback_receipt_controls(&receipt, cx))
                })
                .when(self.busy, |e| {
                    let busy_text = if self.pending.is_some() {
                        "Sending feedback. Wait to change the selection."
                    } else {
                        "Working…"
                    };
                    e.child(
                        ui::text(
                            div().flex_shrink_0().py(px(t.space.s4)).text_color(c.muted),
                            &t.text.meta,
                        )
                        .child(busy_text),
                    )
                })
                .when_some(self.error.clone(), |e, message| {
                    e.child(
                        ui::text(
                            div()
                                .flex_shrink_0()
                                .py(px(t.space.s8))
                                .text_color(c.attention_text),
                            &t.text.meta,
                        )
                        .child(super::selection::text(self, &message, cx)),
                    )
                })
                .when_some(self.notice.clone(), |e, message| {
                    e.child(
                        ui::text(
                            div().flex_shrink_0().py(px(t.space.s8)).text_color(c.muted),
                            &t.text.meta,
                        )
                        .child(super::selection::text(self, &message, cx)),
                    )
                })
                .child(self.workbook(cx));
            let centered = div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .px(px(t.space.s24))
                .flex()
                .justify_center()
                .child(column);
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .child(centered)
                .when(self.history.is_none(), |el| {
                    el.child(self.conversation.clone())
                })
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .when(self.busy, |e| {
                    e.child(
                        ui::text(
                            div()
                                .flex_shrink_0()
                                .px(px(t.space.s12))
                                .text_color(c.muted),
                            &t.text.meta,
                        )
                        .child("Working…"),
                    )
                })
                .when_some(self.error.clone(), |e, message| {
                    e.child(
                        ui::text(
                            div()
                                .flex_shrink_0()
                                .p(px(t.space.s8))
                                .text_color(c.attention_text),
                            &t.text.meta,
                        )
                        .child(super::selection::text(self, &message, cx)),
                    )
                })
                .when_some(self.notice.clone(), |e, message| {
                    e.child(
                        ui::text(
                            div().flex_shrink_0().p(px(t.space.s8)).text_color(c.muted),
                            &t.text.meta,
                        )
                        .child(super::selection::text(self, &message, cx)),
                    )
                })
                .child(self.catalog_body(window, cx))
                .into_any_element()
        };
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(|s, _: &crate::desktop::Copy, window, cx| {
                if s.focus.is_focused(window) && s.text_selection.borrow().has_selection() {
                    s.text_selection.borrow().copy(cx);
                } else if s.focus.is_focused(window) && s.history.is_none() && s.open.is_some() {
                    s.copy(cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_key_down(
                cx.listener(|s, event: &gpui::KeyDownEvent, window, cx| s.key(event, window, cx)),
            )
            .flex()
            .flex_col()
            .bg(c.surface)
            .child(body)
            .child(super::selection::events(cx))
    }
}

fn line_selection(
    current: Option<Selection>,
    column: bool,
    index: usize,
    extend: bool,
    rows: usize,
    columns: usize,
) -> Option<Selection> {
    if rows == 0 || columns == 0 {
        return None;
    }
    let anchor = |axis: fn((usize, usize)) -> usize| {
        current
            .filter(|_| extend)
            .map_or(index, |selection| axis(selection.anchor))
    };
    if column {
        (index < columns).then(|| Selection {
            anchor: (0, anchor(|cell| cell.1)),
            end: (rows - 1, index),
        })
    } else {
        (index < rows).then(|| Selection {
            anchor: (anchor(|cell| cell.0), 0),
            end: (index, columns - 1),
        })
    }
}

// Grid columns are fixed-width; reveal the keyboard endpoint without moving
// an already visible cell. A narrow viewport aligns its leading edge.
fn reveal_column(offset: gpui::Pixels, viewport: gpui::Pixels, column: usize) -> gpui::Pixels {
    if viewport <= px(0.) {
        return offset;
    }
    let left = px(tokens().size.sheet_number + column as f32 * grid::CELL);
    let right = left + px(grid::CELL);
    if left + offset < px(0.) || viewport < px(grid::CELL) {
        -left
    } else if right + offset > viewport {
        viewport - right
    } else {
        offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conflicting_feedback_unlocks_selection_and_the_next_send_uses_a_new_request() {
        use crate::roster::content::tests::{Reply, provider};
        use serde_json::json;
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../roster/tests/fixtures/sheets-api.json"
        ))
        .unwrap();
        let record: Record = serde_json::from_value(fixture["list"]["items"][0].clone()).unwrap();
        let grid: Grid = serde_json::from_value(fixture["range"].clone()).unwrap();
        let (capture, requests) = std::sync::mpsc::channel();
        let reply = |status, body| Reply {
            capture: Some(capture.clone()),
            ..Reply::post(
                &format!("/api/sheets/{}/feedback", record.sheet_id),
                status,
                body,
            )
        };
        let (_dir, connection, server) = provider(
            "a",
            vec![
                Reply {
                    drop_reply: true,
                    ..reply(200, json!(null))
                },
                reply(409, json!({"detail":{"code":"request_conflict"}})),
                reply(200, fixture["feedback"].clone()),
            ],
        );
        let client = Client::bound(connection);
        let send = |selection| {
            controls::prepare_feedback(&client, &record, &grid, selection, "Check these cells")
                .unwrap()
        };
        let mut pending = Some(send(None));
        let mut uncertain = false;
        let err = client.submit(pending.as_ref().unwrap()).unwrap_err();
        assert!(matches!(
            feedback_error(&mut pending, &mut uncertain, &err),
            Outcome::Unknown(_)
        ));
        assert!(select_cell(&grid, pending.as_ref(), None, (0, 0), false).is_none());
        let original = requests.try_recv().unwrap();

        let err = client.submit(pending.as_ref().unwrap()).unwrap_err();
        assert_eq!(err, api::Error::RequestConflict);
        assert_eq!(
            feedback_error(&mut pending, &mut uncertain, &err),
            Outcome::Unknown(
                "May have been sent; Agent Interface Core reported a conflict on this request ID. Check the sheet, then Edit as new or Discard."
                    .into()
            )
        );
        assert_eq!(requests.try_recv().unwrap(), original);
        assert!(pending.is_none());
        assert!(!uncertain);
        let selection = select_cell(&grid, pending.as_ref(), None, (0, 0), false).unwrap();
        assert!(client.submit(&send(Some(selection))).is_ok());
        let (new_id, new_body) = requests.try_recv().unwrap();
        assert_ne!(new_id, original.0);
        let body: serde_json::Value = serde_json::from_slice(&new_body).unwrap();
        assert_eq!(body["anchor"]["row_ids"], json!([grid.rows[0].row_id]));
        assert_eq!(
            body["anchor"]["column_ids"],
            json!([grid.columns[0].column_id])
        );
        server.join().unwrap();
    }

    #[test]
    fn uncertain_feedback_retains_its_original_request() {
        assert!(unresolved_mutation(false, &api::Error::Unknown));
        assert!(unresolved_mutation(true, &api::Error::Refused(401)));
        assert!(unresolved_mutation(true, &api::Error::Unavailable));
        assert!(!unresolved_mutation(false, &api::Error::Refused(422)));
    }

    #[test]
    fn view_order_paging_label_and_header_row_id_heading_semantics() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../roster/tests/fixtures/sheets-api.json"
        ))
        .unwrap();
        let record: Record = serde_json::from_value(fixture["create"]["record"].clone()).unwrap();
        let mut grid: Grid = serde_json::from_value(fixture["range"].clone()).unwrap();
        grid.order = Order::View;
        grid.total_rows = 3;
        grid.rows = vec![grid.rows[0].clone(), grid.rows[3].clone()];
        grid.columns = vec![grid.columns[2].clone(), grid.columns[5].clone()];
        grid.next_row_offset = Some(2);
        let open = Open {
            query: RangeQuery {
                sheet_id: record.sheet_id.clone(),
                revision_id: record.revision_id.clone(),
                tab_id: grid.tab_id.clone(),
                row_offset: 0,
                row_limit: 200,
                column_offset: 0,
                column_limit: 100,
                order: Order::View,
            },
            record: record.clone(),
            grid: grid.clone(),
            pages: PageTrail::default(),
        };
        let label = grid::paging_label(&open);
        assert!(
            label.starts_with("rows 1–2 of 3"),
            "view-order paging label should count view positions (rows 1–2 of 3), got: {label}"
        );

        // Summary tab has header_row_id: null -> row 1 must not be styled as heading.
        let mut summary_grid = grid.clone();
        summary_grid.tab_id = record.tabs[1].tab_id.clone();
        let summary_open = Open {
            query: RangeQuery {
                tab_id: summary_grid.tab_id.clone(),
                ..open.query.clone()
            },
            record: record.clone(),
            grid: summary_grid.clone(),
            pages: PageTrail::default(),
        };
        assert!(
            !grid::is_heading_row(&summary_open, &summary_grid.rows[0]),
            "row 1 must not be heading when tab.view.header_row_id is null"
        );

        // Non-row-1 header_row_id marks that row as heading, not row 1.
        let mut non_row1_record = record;
        non_row1_record.tabs[0].view.header_row_id = Some(grid.rows[1].row_id.clone());
        let non_row1_open = Open {
            record: non_row1_record,
            ..open
        };
        assert!(!grid::is_heading_row(&non_row1_open, &grid.rows[0]));
        assert!(grid::is_heading_row(&non_row1_open, &grid.rows[1]));
    }

    mod view_tests {
        use super::*;
        use crate::desktop::views::{
            Section, pins, seen,
            test_core::{BoundViewHarness, FakeReply},
        };
        use gpui::{Keystroke, Modifiers};
        use serde_json::{Value, json};

        fn sheets_api_fixture() -> Value {
            serde_json::from_str(include_str!(
                "../../../../roster/tests/fixtures/sheets-api.json"
            ))
            .expect("parse sheets-api fixture")
        }

        fn view_range_from_fixture(fixture: &Value) -> Value {
            let mut range = fixture["range"].clone();
            range["order"] = json!("view");
            range
        }

        fn preview_range_from_fixture(fixture: &Value) -> Value {
            let mut range = view_range_from_fixture(fixture);
            let rows = range["rows"].as_array().unwrap()[..4].to_vec();
            let cols = range["columns"].as_array().unwrap()[..4].to_vec();
            let row_ids: std::collections::HashSet<&str> =
                rows.iter().map(|r| r["row_id"].as_str().unwrap()).collect();
            let col_ids: std::collections::HashSet<&str> = cols
                .iter()
                .map(|c| c["column_id"].as_str().unwrap())
                .collect();
            let cells: Vec<Value> = range["cells"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|cell| {
                    row_ids.contains(cell["row_id"].as_str().unwrap())
                        && col_ids.contains(cell["column_id"].as_str().unwrap())
                })
                .cloned()
                .collect();
            range["rows"] = Value::Array(rows);
            range["columns"] = Value::Array(cols);
            range["cells"] = Value::Array(cells);
            range["next_row_offset"] = json!(4);
            range
        }

        fn summary_tab_range(sheet_id: &str, revision_id: &str, tab_id: &str) -> Value {
            json!({
                "sheet_id": sheet_id,
                "revision_id": revision_id,
                "tab_id": tab_id,
                "order": "view",
                "total_rows": 1,
                "total_columns": 1,
                "rows": [{ "row_id": "11111111111111111111111111111111", "index": 1 }],
                "columns": [{ "column_id": "22222222222222222222222222222222", "index": 1 }],
                "cells": [{
                    "row_id": "11111111111111111111111111111111",
                    "column_id": "22222222222222222222222222222222",
                    "display": "42",
                    "input": { "kind": "number", "value": 42.0 },
                    "number_format": null,
                    "value": { "kind": "number", "value": 42.0 }
                }],
                "next_row_offset": null
            })
        }

        fn open_sheets_shelf(
            label: &str,
            setup: impl FnOnce(&crate::desktop::views::test_core::FakeCore),
            cx: &mut gpui::TestAppContext,
        ) -> BoundViewHarness {
            // A Core that keeps no sheet conversation unless a test says so.
            let setup = |core: &crate::desktop::views::test_core::FakeCore| {
                core.route_prefix(
                    "GET",
                    "/api/conversations/sheet/",
                    FakeReply::json(404, json!({ "detail": { "code": "not_found" } })),
                );
                setup(core);
            };
            let mut harness = BoundViewHarness::open_section(label, Section::Sheets, setup, cx);
            harness.wait_until(|pane, cx| {
                pane.sheets
                    .as_ref()
                    .is_some_and(|s| !s.read(cx).busy && !s.read(cx).catalog.is_empty())
            });
            harness.draw();
            harness
        }

        fn open_first_workbook(harness: &mut BoundViewHarness) {
            harness.update(|pane, window, cx| {
                let sheets = pane.sheets.clone().expect("sheets entity");
                sheets.update(cx, |s, cx| {
                    let down = Keystroke {
                        key: "down".into(),
                        modifiers: Modifiers::none(),
                        ..Default::default()
                    };
                    let enter = Keystroke {
                        key: "enter".into(),
                        modifiers: Modifiers::none(),
                        ..Default::default()
                    };
                    assert!(s.list_key(&down, window, cx));
                    assert!(s.list_key(&enter, window, cx));
                });
            });
            // Open, and Core has said whether it keeps the conversation.
            harness.wait_until(|pane, cx| {
                pane.sheets.as_ref().is_some_and(|s| {
                    let s = s.read(cx);
                    !s.busy
                        && s.open.is_some()
                        && s.conversation.read(cx).stored_for_test().0.is_some()
                })
            });
            harness.draw();
        }

        #[gpui::test]
        fn pinning_sheet_fetches_first_tab_preview_range(cx: &mut gpui::TestAppContext) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let preview = preview_range_from_fixture(&fixture);
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_id = "c861dbc9e9d246db8da8c36058eee229";
            let tab_id = "dd01fcfa08e254d49cdd3d91819966ed";
            let preview_path = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_id}&row_offset=0&row_limit=4&column_offset=0&column_limit=4&order=view"
            );
            let expected_path = preview_path.clone();

            let mut harness = open_sheets_shelf(
                "sheets-pin-preview",
                move |core| {
                    core.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    core.route("GET", &preview_path, FakeReply::ok(preview));
                },
                cx,
            );

            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    let down = Keystroke {
                        key: "down".into(),
                        modifiers: Modifiers::none(),
                        ..Default::default()
                    };
                    let pin = Keystroke {
                        key: "p".into(),
                        modifiers: Modifiers::none(),
                        ..Default::default()
                    };
                    assert!(s.list_key(&down, window, cx));
                    assert!(s.list_key(&pin, window, cx));
                });
            });
            harness.draw();
            harness.drive_until_request(since, "GET", &expected_path);
            harness.wait_until(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                matches!(
                    s.previews.get(&(sheet_id.into(), rev_id.into())),
                    Some(PreviewRead::Shown(_))
                )
            });
            harness.draw();

            let origin = harness.read(|pane, cx| {
                seen::origin_key(pane.sheets.as_ref().unwrap().read(cx).source.identity())
            });
            assert!(pins::lookup(&origin, |p| p.sheet(sheet_id)));
            let (header, rows) = harness.read(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                match s.previews.get(&(sheet_id.into(), rev_id.into())) {
                    Some(PreviewRead::Shown(preview)) => {
                        (preview.header.clone(), preview.rows.clone())
                    }
                    _ => panic!("expected loaded preview"),
                }
            });
            assert_eq!(
                header,
                Some(vec![
                    "Opportunity".into(),
                    "Stage".into(),
                    "Applied".into(),
                    "Initial response".into(),
                ])
            );
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[0][0], "Community demo");

            harness.finish();
        }

        #[gpui::test]
        fn opening_workbook_fetches_first_tab_range_into_grid(cx: &mut gpui::TestAppContext) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let range = view_range_from_fixture(&fixture);
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_id = "c861dbc9e9d246db8da8c36058eee229";
            let tab_id = "dd01fcfa08e254d49cdd3d91819966ed";
            let range_path = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_id}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );
            let expected_path = range_path.clone();

            let mut harness = open_sheets_shelf(
                "sheets-open-workbook",
                move |core| {
                    core.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    core.route("GET", &range_path, FakeReply::ok(range));
                },
                cx,
            );
            let since = harness.core.requests().len();
            open_first_workbook(&mut harness);
            harness.drive_until_request(since, "GET", &expected_path);

            let (rows, cols, seen_rev) = harness.read(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                let open = s.open.as_ref().expect("workbook open");
                let origin = seen::origin_key(s.source.identity());
                let (seen_rev, _) = seen::lookup(&origin, |seen| {
                    seen.sheet(&open.record.revision_id, &open.record.sheet_id)
                });
                (open.grid.rows.len(), open.grid.columns.len(), seen_rev)
            });
            assert_eq!((rows, cols), (5, 6));
            assert!(seen_rev);

            harness.finish();
        }

        #[gpui::test]
        fn switching_sheet_tab_fetches_selected_tab_range(cx: &mut gpui::TestAppContext) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let range1 = view_range_from_fixture(&fixture);
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_id = "c861dbc9e9d246db8da8c36058eee229";
            let tab1 = "dd01fcfa08e254d49cdd3d91819966ed";
            let tab2 = "ae6e262b083c5562b8a279943bb70ec6";
            let path1 = format!(
                "/api/sheets/{sheet_id}/tabs/{tab1}/range?revision_id={rev_id}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );
            let path2 = format!(
                "/api/sheets/{sheet_id}/tabs/{tab2}/range?revision_id={rev_id}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );
            let expected_path2 = path2.clone();
            let range2 = summary_tab_range(sheet_id, rev_id, tab2);

            let mut harness = open_sheets_shelf(
                "sheets-switch-tab",
                move |core| {
                    core.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    core.route("GET", &path1, FakeReply::ok(range1));
                    core.route("GET", &path2, FakeReply::ok(range2));
                },
                cx,
            );
            open_first_workbook(&mut harness);

            let since = harness.core.requests().len();
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    let record = s.open.as_ref().unwrap().record.clone();
                    let next_tab = record.tabs[1].tab_id.clone();
                    s.open_record(record, Some(next_tab), 0, 0, cx);
                });
            });
            harness.drive_until_request(since, "GET", &expected_path2);
            harness.wait_until(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                !s.busy
                    && s.open
                        .as_ref()
                        .is_some_and(|o| o.grid.tab_id.to_string() == tab2)
            });
            harness.draw();

            harness.finish();
        }

        #[test]
        fn page_trail_return_on_one_axis_preserves_the_other_axis_history() {
            let deeper = PageTrail::default()
                .moved((0, 0), (40, 12))
                .moved((40, 12), (80, 24));

            // Stepping back on rows truncates only the row trail; columns stay intact.
            let back = deeper.moved((80, 24), (40, 24));
            assert_eq!(back.rows, vec![0]);
            assert_eq!(back.columns, vec![0, 12]);

            // Returning to row 0 clears row history without dropping column history.
            let top = back.moved((40, 24), (0, 24));
            assert!(top.rows.is_empty());
            assert_eq!(top.columns, vec![0, 12]);
        }

        #[gpui::test]
        fn selecting_sheet_cells_copies_escaped_tsv_to_clipboard(cx: &mut gpui::TestAppContext) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let mut range = view_range_from_fixture(&fixture);
            // Put a formula-prefixed text value in row 1 col 1 to verify spreadsheet quote escaping.
            range["cells"][7]["display"] = json!("=CMD()");
            range["cells"][7]["value"] = json!({"kind": "text", "value": "=CMD()"});

            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_id = "c861dbc9e9d246db8da8c36058eee229";
            let tab_id = "dd01fcfa08e254d49cdd3d91819966ed";
            let range_path = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_id}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );

            let mut harness = open_sheets_shelf(
                "sheets-select-copy",
                move |core| {
                    core.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    core.route("GET", &range_path, FakeReply::ok(range));
                },
                cx,
            );
            open_first_workbook(&mut harness);
            harness.update(|pane, _, cx| {
                pane.sheets.as_ref().unwrap().update(cx, |s, cx| {
                    s.notice = Some("Read this notice".into());
                    cx.notify();
                });
            });
            harness.draw();
            harness.update(|pane, window, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.read(cx).text_selection.borrow_mut().select_all();
                assert!(pane.key(
                    &gpui::Keystroke {
                        modifiers: gpui::Modifiers::secondary_key(),
                        key: "c".into(),
                        ..Default::default()
                    },
                    window,
                    cx
                ));
                assert_eq!(
                    cx.read_from_clipboard()
                        .and_then(|item| item.text())
                        .as_deref(),
                    Some("Read this notice")
                );
                sheets.update(cx, |s, cx| {
                    assert!(s.select(0, 0, false, cx));
                    assert!(!s.text_selection.borrow().has_selection());
                    assert!(s.select(1, 1, true, cx));
                    s.copy(cx);
                });
            });
            harness.draw();

            let copied = harness.read(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                let anchor = s.anchor(s.open.as_ref().unwrap());
                let clip = cx.read_from_clipboard().and_then(|item| item.text());
                (anchor, clip, s.copied.1)
            });
            assert_eq!(copied.0.as_deref(), Some("Opportunities!A1:B2"));
            assert_eq!(
                copied.1.as_deref(),
                Some("Opportunity\tStage\nCommunity demo\t'=CMD()")
            );
            assert!(copied.2);

            harness.finish();
        }

        #[gpui::test]
        fn sheet_feedback_submission_records_accepted_receipt(cx: &mut gpui::TestAppContext) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let range = view_range_from_fixture(&fixture);
            let feedback_reply = fixture["feedback"].clone();
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_id = "c861dbc9e9d246db8da8c36058eee229";
            let tab_id = "dd01fcfa08e254d49cdd3d91819966ed";
            let range_path = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_id}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );
            let feedback_path = format!("/api/sheets/{sheet_id}/feedback");
            let expected_feedback_path = feedback_path.clone();

            let mut harness = open_sheets_shelf(
                "sheets-feedback-accept",
                move |core| {
                    core.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    core.route("GET", &range_path, FakeReply::ok(range));
                    core.route("POST", &feedback_path, FakeReply::ok(feedback_reply));
                },
                cx,
            );
            open_first_workbook(&mut harness);

            let since = harness.core.requests().len();
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    assert!(s.select(1, 0, false, cx));
                    let conv = s.conversation.clone();
                    conv.update(cx, |c, cx| c.submit_draft("Please verify this stage", cx));
                });
            });
            let req = harness.drive_until_request(since, "POST", &expected_feedback_path);
            // A Core that keeps no sheet conversation gets feedback instead.
            assert!(
                !harness.core.requests()[since..]
                    .iter()
                    .any(|r| r.method == "POST" && r.path.starts_with("/api/conversations/"))
            );
            let body: Value = serde_json::from_slice(&req.body).expect("feedback json");
            assert_eq!(body["observed_revision_id"], json!(rev_id));
            assert_eq!(body["text"], json!("Please verify this stage"));
            assert_eq!(body["anchor"]["tab_id"], json!(tab_id));
            assert_eq!(
                body["anchor"]["row_ids"],
                json!(["754a529cad9b5ddcbf68287f2fc35f14"])
            );
            assert!(req.header("x-agent-interface-request-id").is_some());

            harness.wait_until(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                !s.busy && s.feedback_receipt.is_some()
            });
            harness.draw();
            assert!(harness.read(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                s.pending.is_none() && !s.pending_uncertain
            }));

            harness.finish();
        }

        #[gpui::test]
        fn showing_a_message_selects_the_cells_it_points_at(cx: &mut gpui::TestAppContext) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let range = view_range_from_fixture(&fixture);
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_id = "c861dbc9e9d246db8da8c36058eee229";
            let tab_id = "dd01fcfa08e254d49cdd3d91819966ed";
            let range_path = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_id}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );
            let mut harness = open_sheets_shelf(
                "sheets-show-anchor",
                move |core| {
                    core.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    core.route("GET", &range_path, FakeReply::ok(range));
                },
                cx,
            );
            open_first_workbook(&mut harness);

            let label = harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                let anchor = sheets.update(cx, |s, cx| {
                    assert!(s.select(1, 0, false, cx));
                    assert!(s.select(2, 1, true, cx));
                    let anchor = s.place(s.open.as_ref().unwrap()).unwrap();
                    assert!(s.select(0, 0, false, cx));
                    anchor
                });
                let label = anchor.label.clone();
                let conversation = sheets.read(cx).conversation.clone();
                conversation.update(cx, |_, cx| cx.emit(ConversationEvent::Show(anchor)));
                label
            });
            let shown = harness.read(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                (
                    s.selection
                        .map(|selection| (selection.anchor, selection.end)),
                    s.anchor(s.open.as_ref().unwrap()),
                )
            });
            assert_eq!(shown.0, Some(((1, 0), (2, 1))));
            assert_eq!(shown.1, label);

            harness.finish();
        }

        #[gpui::test]
        fn a_message_about_cells_goes_once_to_the_stored_conversation_and_its_answer_shows(
            cx: &mut gpui::TestAppContext,
        ) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let range = view_range_from_fixture(&fixture);
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_id = "c861dbc9e9d246db8da8c36058eee229";
            let tab_id = "dd01fcfa08e254d49cdd3d91819966ed";
            let range_path = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_id}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );
            let base = format!("/api/conversations/sheet/{sheet_id}");
            let read_path = format!("{base}?limit=50");
            let messages_path = format!("{base}/messages");
            let page = |entries: Vec<Value>| {
                json!({
                    "kind": "sheet",
                    "artifact_id": sheet_id,
                    "responsible": {
                        "agent_id": "019a7b201f007a528b136c4d2e9f0a17",
                        "name": "builder",
                        "status": "active",
                        "responsible": true
                    },
                    "total": entries.len(),
                    "unread": 0,
                    "read_through": null,
                    "entries": entries,
                    "older": null
                })
            };
            let entry = |id: u64, owner: bool, text: &str| {
                let author = if owner {
                    json!({ "type": "owner" })
                } else {
                    json!({
                        "type": "agent",
                        "agent_id": "019a7b201f007a528b136c4d2e9f0a17",
                        "name": "builder"
                    })
                };
                json!({
                    "id": id,
                    "kind": "message",
                    "created_at": "2026-12-22T10:00:00Z",
                    "author": author,
                    "text": text
                })
            };
            let sent = entry(1, true, "Why this stage?");
            let answered = page(vec![sent.clone(), entry(2, false, "It closed last week.")]);
            let (setup_read, setup_messages) = (read_path.clone(), messages_path.clone());

            let mut harness = open_sheets_shelf(
                "sheets-stored-conversation",
                move |core| {
                    core.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    core.route("GET", &range_path, FakeReply::ok(range));
                    core.route("GET", &setup_read, FakeReply::ok(page(Vec::new())));
                    core.route(
                        "POST",
                        &setup_messages,
                        FakeReply::ok(json!({ "result": "accepted", "entry": sent })),
                    );
                },
                cx,
            );
            open_first_workbook(&mut harness);

            let since = harness.core.requests().len();
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    assert!(s.select(1, 0, false, cx));
                    let conv = s.conversation.clone();
                    conv.update(cx, |c, cx| c.submit_draft("Why this stage?", cx));
                });
            });
            let req = harness.drive_until_request(since, "POST", &messages_path);
            let body: Value = serde_json::from_slice(&req.body).expect("message json");
            assert_eq!(body["text"], json!("Why this stage?"));
            assert_eq!(body["anchor"]["revision_id"], json!(rev_id));
            assert_eq!(body["anchor"]["sheet"]["tab_id"], json!(tab_id));
            assert_eq!(
                body["anchor"]["sheet"]["row_ids"],
                json!(["754a529cad9b5ddcbf68287f2fc35f14"])
            );
            assert_eq!(
                body["anchor"]["sheet"]["column_ids"]
                    .as_array()
                    .map(Vec::len),
                Some(1)
            );
            assert!(
                body["anchor"]["label"]
                    .as_str()
                    .is_some_and(|label| label.starts_with("Opportunities!"))
            );

            // The author answers; the next read shows it.
            harness
                .core
                .route("GET", &read_path, FakeReply::ok(answered));
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    s.conversation.update(cx, |c, cx| c.read_now(cx));
                });
            });
            harness.wait_until(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                let (supported, texts) = s.conversation.read(cx).stored_for_test();
                supported == Some(true) && texts.iter().any(|text| text == "It closed last week.")
            });
            harness.draw();
            let requests = harness.core.requests();
            let posts = |path: &str| {
                requests[since..]
                    .iter()
                    .filter(|r| r.method == "POST" && r.path.ends_with(path))
                    .count()
            };
            assert_eq!(posts("/messages"), 1);
            assert_eq!(posts("/feedback"), 0);

            harness.finish();
        }

        #[gpui::test]
        fn sheet_feedback_refusal_clears_pending_state(cx: &mut gpui::TestAppContext) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let range = view_range_from_fixture(&fixture);
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_id = "c861dbc9e9d246db8da8c36058eee229";
            let tab_id = "dd01fcfa08e254d49cdd3d91819966ed";
            let range_path = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_id}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );
            let feedback_path = format!("/api/sheets/{sheet_id}/feedback");
            let expected_feedback_path = feedback_path.clone();

            let mut harness = open_sheets_shelf(
                "sheets-feedback-refused",
                move |core| {
                    core.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    core.route("GET", &range_path, FakeReply::ok(range));
                    core.route(
                        "POST",
                        &feedback_path,
                        FakeReply::json(422, json!({ "detail": { "code": "invalid" } })),
                    );
                },
                cx,
            );
            open_first_workbook(&mut harness);

            let since = harness.core.requests().len();
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    let conv = s.conversation.clone();
                    conv.update(cx, |c, cx| c.submit_draft("Bad feedback", cx));
                });
            });
            harness.drive_until_request(since, "POST", &expected_feedback_path);
            harness.wait_until(|pane, cx| !pane.sheets.as_ref().unwrap().read(cx).busy);
            harness.draw();

            assert!(harness.read(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                let conv = s.conversation.read(cx);
                s.pending.is_none()
                    && !s.pending_uncertain
                    && s.feedback_receipt.is_none()
                    && conv.not_sent_message(0) == Some(api::Error::Refused(422).message())
            }));

            // Propagated RefusalSettlement lets Edit accept the auto-restored draft
            // (not rejected as newer), and Discard removes it from disk cleanly.
            harness.update(|pane, window, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    s.conversation.update(cx, |c, cx| {
                        c.edit(0, window, cx);
                        assert_eq!(c.draft(cx), "Bad feedback");
                    });
                });
            });
            harness.draw();
            let since2 = harness.core.requests().len();
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    s.conversation
                        .update(cx, |c, cx| c.submit_draft("Bad feedback 2", cx));
                });
            });
            harness.drive_until_request(since2, "POST", &expected_feedback_path);
            harness.wait_until(|pane, cx| !pane.sheets.as_ref().unwrap().read(cx).busy);
            harness.draw();

            let profile_id = harness.core.profile_id().to_owned();
            let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
                kind: ConversationKind::Sheet,
                id: sheet_id.into(),
            });
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    s.conversation.update(cx, |c, cx| {
                        c.discard_not_sent(1, cx);
                    });
                });
            });
            harness.draw();
            drafts::reload_profile_for_test(&profile_id);
            assert!(
                drafts::get(&profile_id, &draft_key).is_none(),
                "Discard after 422 refusal must clear the auto-restored Sheet draft"
            );

            harness.finish();
        }

        /// A shelf that stops updating says so, and stops once it is read again.
        #[gpui::test]
        fn a_failed_background_check_marks_the_shelf_until_one_succeeds(
            cx: &mut gpui::TestAppContext,
        ) {
            const LIST: &str = "/api/sheets?limit=50";
            let list = sheets_api_fixture()["list"].clone();
            let first = list.clone();
            let mut harness = open_sheets_shelf(
                "sheets-poll-failed",
                move |core| core.route("GET", LIST, FakeReply::ok(first)),
                cx,
            );
            let mut check = |whole: bool, reply, earlier: Option<&str>| {
                harness.core.route("GET", LIST, reply);
                harness.update(|pane, _, cx| {
                    pane.sheets.clone().unwrap().update(cx, |s, cx| {
                        s.shelf_whole_at = (!whole).then(std::time::Instant::now);
                        if let Some(earlier) = earlier {
                            s.error = Some(earlier.into());
                        }
                        s.poll(cx);
                    });
                });
                harness.wait_until(|pane, cx| !pane.sheets.as_ref().unwrap().read(cx).polling);
                harness.read(|pane, cx| {
                    let s = pane.sheets.as_ref().unwrap().read(cx);
                    assert!(!s.catalog.is_empty());
                    (s.shelf_failed, s.error.clone())
                })
            };
            let failed = || FakeReply::raw(500, "");
            // The check of the first page, then the read of the whole shelf.
            for whole in [false, true] {
                let (marked, error) = check(whole, failed(), None);
                assert!(marked && error.is_some(), "{whole}");
                assert_eq!(check(whole, FakeReply::ok(&list), None), (false, None));
            }
            // Another message is not replaced.
            assert_eq!(
                check(false, failed(), Some("Earlier")),
                (false, Some("Earlier".into()))
            );
            harness.finish();
        }

        #[gpui::test]
        fn sheet_feedback_unknown_outcome_blocks_leaving_sheets(cx: &mut gpui::TestAppContext) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let range = view_range_from_fixture(&fixture);
            let feedback_reply = fixture["feedback"].clone();
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_id = "c861dbc9e9d246db8da8c36058eee229";
            let tab_id = "dd01fcfa08e254d49cdd3d91819966ed";
            let range_path = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_id}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );
            let feedback_path = format!("/api/sheets/{sheet_id}/feedback");
            let expected_feedback_path = feedback_path.clone();

            let mut harness = open_sheets_shelf(
                "sheets-feedback-unknown",
                move |core| {
                    core.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    core.route("GET", &range_path, FakeReply::ok(range));
                    core.enqueue(
                        "POST",
                        &feedback_path,
                        FakeReply::json(500, json!({ "detail": "internal" })),
                    );
                    core.route("POST", &feedback_path, FakeReply::ok(feedback_reply));
                },
                cx,
            );
            open_first_workbook(&mut harness);

            let since = harness.core.requests().len();
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    let conv = s.conversation.clone();
                    conv.update(cx, |c, cx| c.submit_draft("Uncertain feedback", cx));
                });
            });
            harness.drive_until_request(since, "POST", &expected_feedback_path);
            harness.wait_until(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                !s.busy && s.pending_uncertain
            });
            harness.draw();

            let can_leave = harness.update(|pane, _, cx| {
                pane.sheets
                    .clone()
                    .unwrap()
                    .update(cx, |s, cx| s.can_leave(cx))
            });
            assert!(!can_leave);
            assert_eq!(
                harness.read(|pane, cx| pane.sheets.as_ref().unwrap().read(cx).error.clone()),
                Some("Retry the feedback whose delivery is unknown before leaving Sheets.".into())
            );

            // Every other way out of the revision — and changing selection — says why it refuses.
            type Step = fn(&mut Sheets, &mut Context<Sheets>);
            let steps: [(&str, Step); 7] = [
                ("tab", |s, cx| {
                    let record = s.open.as_ref().unwrap().record.clone();
                    s.open_record(record, None, 0, 0, cx)
                }),
                ("history", |s, cx| s.load_history(None, cx)),
                ("back", |s, cx| s.back(cx)),
                ("export", |s, cx| s.export(Format::Csv, cx)),
                ("refresh", |s, cx| s.refresh(cx)),
                ("select", |s, cx| assert!(!s.select(0, 0, false, cx))),
                ("select_line", |s, cx| s.select_line(true, 0, false, cx)),
            ];
            for (label, step) in steps {
                let (said, busy, selection) = harness.update(|pane, _, cx| {
                    pane.sheets.clone().unwrap().update(cx, |s, cx| {
                        s.error = None;
                        step(s, cx);
                        (s.error.clone(), s.busy, s.selection)
                    })
                });
                assert!(!busy, "{label}");
                assert!(selection.is_none(), "{label}");
                assert!(
                    said.is_some_and(|said| said.starts_with("Retry the feedback")),
                    "{label}"
                );
            }

            // While busy sending, select and select_line leave selection unchanged
            // without setting a stale error, and retrying to success restores selection.
            let since = harness.core.requests().len();
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    let (conv, index) = s.message.clone().unwrap();
                    let request = s.pending.clone().unwrap();
                    s.submit(request, conv, index, cx);
                    assert!(!s.select(0, 0, false, cx));
                    s.select_line(false, 0, false, cx);
                    assert!(s.selection.is_none());
                    assert!(s.error.is_none());
                });
            });
            harness.drive_until_request(since, "POST", &expected_feedback_path);
            harness.wait_until(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                !s.busy && s.feedback_receipt.is_some()
            });
            harness.draw();
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    assert!(s.error.is_none());
                    assert!(s.select(0, 0, false, cx));
                });
            });

            harness.finish();
        }

        #[cfg(debug_assertions)]
        #[gpui::test]
        fn opened_sheet_elevates_controls_centers_column_and_sheets_tab_closes_workbook(
            cx: &mut gpui::TestAppContext,
        ) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let record_body = fixture["list"]["items"][0].clone();
            let range = view_range_from_fixture(&fixture);
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_id = "c861dbc9e9d246db8da8c36058eee229";
            let tab_id = "dd01fcfa08e254d49cdd3d91819966ed";
            let record_path = format!("/api/sheets/{sheet_id}");
            let range_path = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_id}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );
            let expected_range_path = range_path.clone();

            let mut harness = open_sheets_shelf(
                "sheets-header-cleanup",
                move |core| {
                    core.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    core.route("GET", &record_path, FakeReply::ok(record_body));
                    core.route("GET", &range_path, FakeReply::ok(range));
                },
                cx,
            );
            harness
                .visual
                .simulate_resize(gpui::size(px(1600.0), px(900.0)));
            harness.draw();

            let shelf_bar = harness
                .visual
                .debug_bounds("reports-bar")
                .expect("Sheets shelf bar bounds");
            assert!(
                shelf_bar.origin.x > px(0.0),
                "shelf bar should be centered on a 1600px viewport: {shelf_bar:?}"
            );

            open_first_workbook(&mut harness);

            let open_bar = harness
                .visual
                .debug_bounds("reports-bar")
                .expect("opened sheet bar bounds");
            let controls = harness
                .visual
                .debug_bounds("sheet-header-controls")
                .expect("elevated sheet header controls");
            let copy = harness
                .visual
                .debug_bounds("sheet-copy")
                .expect("Copy displayed values action");
            let export = harness
                .visual
                .debug_bounds("sheet-export")
                .expect("Export action");
            let column = harness
                .visual
                .debug_bounds("sheet-column")
                .expect("centered opened sheet column");
            let sheets_tab = harness
                .visual
                .debug_bounds("reports-Sheets")
                .expect("Sheets top-bar tab");

            assert_eq!(
                open_bar.origin.x, shelf_bar.origin.x,
                "opened sheet bar should match Sheets list centering"
            );
            assert_eq!(
                open_bar.size.width, shelf_bar.size.width,
                "opened sheet bar width should match Sheets list width"
            );
            assert!(
                controls.origin.y >= open_bar.origin.y && controls.bottom() <= open_bar.bottom(),
                "sheet controls should sit inside the top bar: controls={controls:?} bar={open_bar:?}"
            );
            assert!(
                copy.origin.y >= open_bar.origin.y && export.bottom() <= open_bar.bottom(),
                "copy and export actions should sit inside the top bar"
            );
            let t = tokens();
            let expected_left = open_bar.origin.x + px(t.space.s24);
            assert!(
                (f32::from(column.origin.x) - f32::from(expected_left)).abs() <= 1.0,
                "opened sheet column left edge should align with the centred column: column={column:?} bar={open_bar:?}"
            );
            assert!(
                (f32::from(column.size.width) - ui::column_inner()).abs() <= 1.0,
                "opened sheet column width should match ui::column_inner(): column={column:?}"
            );

            // Clicking an elevated header action (Copy) must keep Sheet keyboard
            // focus so grid arrow navigation keeps working immediately.
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| s.select(0, 0, false, cx));
            });
            harness.draw();
            // Blur before clicking Copy so the test proves the elevated action
            // restores Sheet focus even after pane mouse-down capture.
            harness.update(|_, window, cx| window.blur(cx));
            harness
                .visual
                .simulate_click(copy.center(), Modifiers::none());
            harness.draw();
            harness.visual.simulate_keystrokes("right");
            harness.draw();
            let selection =
                harness.read(|pane, cx| pane.sheets.as_ref().unwrap().read(cx).selection);
            assert_eq!(
                selection.map(|sel| sel.end),
                Some((0, 1)),
                "Right arrow should still move selection after clicking Copy"
            );

            // Refresh reads the workbook's newest revision.
            let refresh = harness
                .visual
                .debug_bounds("sheet-refresh")
                .expect("Refresh action");
            let since = harness.core.requests().len();
            harness
                .visual
                .simulate_click(refresh.center(), Modifiers::none());
            harness.drive_until_request(since, "GET", &format!("/api/sheets/{sheet_id}"));
            harness.drive_until_request(since, "GET", &expected_range_path);
            harness.wait_until(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                !s.busy && s.error.is_none() && s.is_open()
            });
            harness.draw();
            // Successful refresh clears selection; reselect (0, 1) before the Share focus check.
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| assert!(s.select(0, 1, false, cx)));
            });
            harness.draw();

            // Clicking Share and dismissing it with Escape must also preserve
            // Sheet keyboard focus so grid arrow navigation keeps working.
            harness.update(|pane, _, cx| {
                let conn = pane.connection.clone().unwrap();
                let overview: agent_interface_roster::profiles::peers::Overview =
                    serde_json::from_value(json!({
                        "local_id": format!("v1:{}", "0".repeat(64)),
                        "invitations": [],
                        "connections": [],
                        "pending_reviews": 0,
                        "pending_share_reviews": 0
                    }))
                    .unwrap();
                let inbox = crate::desktop::peer_inbox::Inbox::shared(&conn, cx);
                inbox.update(cx, |i, cx| {
                    i.summary = Some(std::sync::Arc::new(
                        crate::desktop::peer_inbox::Summary::from_overview(overview),
                    ));
                    cx.notify();
                });
            });
            harness.draw();
            let share_btn = harness
                .visual
                .debug_bounds("share-open")
                .expect("Share button in elevated Sheet header");
            // Blur before clicking Share so the test proves ShareMenu::with_focus
            // restores Sheet focus even after pane mouse-down capture.
            harness.update(|_, window, cx| window.blur(cx));
            harness
                .visual
                .simulate_click(share_btn.center(), Modifiers::none());
            harness.draw();
            harness.visual.simulate_keystrokes("escape");
            harness.draw();
            harness.visual.simulate_keystrokes("right");
            harness.draw();
            let selection =
                harness.read(|pane, cx| pane.sheets.as_ref().unwrap().read(cx).selection);
            assert_eq!(
                selection.map(|sel| sel.end),
                Some((0, 2)),
                "Right arrow should still move selection after Share + Escape"
            );

            // Opening elevated Chat and dismissing it with Escape (or toggling it
            // closed from the elevated button) must also restore Sheet focus so
            // grid arrow navigation keeps working immediately.
            let chat_btn = harness
                .visual
                .debug_bounds("conversation-open")
                .expect("Chat button in elevated Sheet header");
            harness.update(|_, window, cx| window.blur(cx));
            harness
                .visual
                .simulate_click(chat_btn.center(), Modifiers::none());
            harness.draw();
            harness.visual.simulate_keystrokes("escape");
            harness.draw();
            harness.visual.simulate_keystrokes("left");
            harness.draw();
            let selection =
                harness.read(|pane, cx| pane.sheets.as_ref().unwrap().read(cx).selection);
            assert_eq!(
                selection.map(|sel| sel.end),
                Some((0, 1)),
                "Left arrow should still move selection after elevated Chat + Escape"
            );

            // Toggling Chat closed by clicking the elevated Chat button again.
            let chat_btn = harness
                .visual
                .debug_bounds("conversation-open")
                .expect("Chat button before second toggle");
            harness
                .visual
                .simulate_click(chat_btn.center(), Modifiers::none());
            harness.draw();
            let chat_btn = harness
                .visual
                .debug_bounds("conversation-open")
                .expect("Chat button while open");
            harness.update(|_, window, cx| window.blur(cx));
            harness
                .visual
                .simulate_click(chat_btn.center(), Modifiers::none());
            harness.draw();
            harness.visual.simulate_keystrokes("right");
            harness.draw();
            let selection =
                harness.read(|pane, cx| pane.sheets.as_ref().unwrap().read(cx).selection);
            assert_eq!(
                selection.map(|sel| sel.end),
                Some((0, 2)),
                "Right arrow should still move selection after toggling elevated Chat closed"
            );

            let since = harness.core.requests().len();
            harness
                .visual
                .simulate_click(sheets_tab.center(), Modifiers::none());
            harness.drive_until_request(since, "GET", "/api/sheets?limit=50");
            harness.wait_until(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                !s.busy && !s.is_open()
            });
            harness.draw();

            assert!(
                harness
                    .visual
                    .debug_bounds("sheet-header-controls")
                    .is_none(),
                "sheet header controls should disappear after returning to shelf"
            );
            harness.finish();
        }

        #[cfg(debug_assertions)]
        #[gpui::test]
        fn clicking_sheets_tab_respects_unsent_feedback_draft(cx: &mut gpui::TestAppContext) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let range = view_range_from_fixture(&fixture);
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_id = "c861dbc9e9d246db8da8c36058eee229";
            let tab_id = "dd01fcfa08e254d49cdd3d91819966ed";
            let range_path = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_id}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );

            let mut harness = open_sheets_shelf(
                "sheets-tab-draft-guard",
                move |core| {
                    core.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    core.route("GET", &range_path, FakeReply::ok(range));
                },
                cx,
            );
            open_first_workbook(&mut harness);

            harness.update(|pane, window, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    s.select(0, 0, false, cx);
                    s.export_open = true;
                    let conv = s.conversation.clone();
                    conv.update(cx, |c, cx| c.set_draft_for_test("Unsent cell note", cx));
                });
                // Simulate pane mouse-down taking focus away before clicking Sheets.
                window.blur(cx);
            });
            harness.draw();

            let sheets_tab = harness
                .visual
                .debug_bounds("reports-Sheets")
                .expect("Sheets top-bar tab");
            harness
                .visual
                .simulate_click(sheets_tab.center(), Modifiers::none());
            harness.draw();

            let (is_open, export_open, error) = harness.read(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                (s.is_open(), s.export_open, s.error.clone())
            });
            assert!(
                is_open,
                "clicking Sheets must keep workbook open when a feedback draft exists"
            );
            assert!(
                !export_open,
                "single click on Sheets should dismiss an open Export menu while invoking back"
            );
            assert_eq!(
                error.as_deref(),
                Some("Send or clear the feedback draft before changing the workbook or revision.")
            );

            harness.visual.simulate_keystrokes("right");
            harness.draw();
            let selection =
                harness.read(|pane, cx| pane.sheets.as_ref().unwrap().read(cx).selection);
            assert_eq!(
                selection.map(|sel| sel.end),
                Some((0, 1)),
                "Right arrow should still move selection after refused Sheets navigation"
            );

            harness.finish();
        }

        #[cfg(debug_assertions)]
        #[gpui::test]
        fn narrow_opened_sheet_with_chat_keeps_tabs_visible_without_overflow(
            cx: &mut gpui::TestAppContext,
        ) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_id = "c861dbc9e9d246db8da8c36058eee229";
            let tab_id = "dd01fcfa08e254d49cdd3d91819966ed";
            let rows: Vec<Value> = (1..=40)
                .map(|i| json!({ "row_id": format!("{i:032x}"), "index": i }))
                .collect();
            let columns: Vec<Value> = (1..=12)
                .map(|i| json!({ "column_id": format!("{:032x}", 1000 + i), "index": i }))
                .collect();
            let range = json!({
                "sheet_id": sheet_id,
                "revision_id": rev_id,
                "tab_id": tab_id,
                "order": "view",
                "total_rows": 100,
                "total_columns": 24,
                "rows": rows,
                "columns": columns,
                "cells": [],
                "next_row_offset": 40
            });
            let range_path = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_id}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );

            let mut harness = open_sheets_shelf(
                "sheets-narrow-chat",
                move |core| {
                    core.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    core.route("GET", &range_path, FakeReply::ok(range));
                },
                cx,
            );
            open_first_workbook(&mut harness);

            harness
                .visual
                .simulate_resize(gpui::size(px(640.0), px(720.0)));
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    s.conversation.update(cx, |c, cx| c.request_toggle(cx));
                });
            });
            harness.draw();
            harness.draw();

            let column = harness
                .visual
                .debug_bounds("sheet-column")
                .expect("centered opened sheet column");
            let tabs = harness
                .visual
                .debug_bounds("sheet-tabs")
                .expect("workbook tab scroller");
            let paging = harness
                .visual
                .debug_bounds("sheet-paging")
                .expect("workbook paging controls");

            assert!(
                tabs.size.width >= px(tokens().size.toolbar_title),
                "workbook tabs must retain usable width in narrow pane with Chat open: tabs={tabs:?} column={column:?}"
            );
            assert!(
                tabs.right() <= column.right() + px(1.0)
                    && paging.right() <= column.right() + px(1.0),
                "sheet footer controls must not overflow into Chat: tabs={tabs:?} paging={paging:?} column={column:?}"
            );

            harness.finish();
        }

        #[gpui::test]
        fn restored_uncertain_sheet_from_rev_a_preserves_original_revision_on_rev_b_and_releases_expired_lock(
            cx: &mut gpui::TestAppContext,
        ) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let range_body = view_range_from_fixture(&fixture);
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_a = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
            let rev_b = "c861dbc9e9d246db8da8c36058eee229";
            let tab_id = "dd01fcfa08e254d49cdd3d91819966ed";
            let range_path = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_b}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );
            let label = "sheets-rev-a-to-b";
            let profile_id = format!("profile-{label}");
            let draft_key = DraftKey::Discussion(DiscussionKey::Artifact {
                kind: ConversationKind::Sheet,
                id: sheet_id.into(),
            });
            let recent_ts_ms = drafts::now_ms().saturating_sub(60_000);
            let req_id = format!("{recent_ts_ms:012x}70008000000000000000");

            let mut harness = open_sheets_shelf(
                label,
                move |core| {
                    core.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    core.route("GET", &range_path, FakeReply::ok(range_body));
                },
                cx,
            );
            // Persist an uncertain feedback written against rev A, then reload and open rev B.
            let identity = harness.core.connection().identity().clone();
            drafts::mark_outgoing(
                &profile_id,
                &draft_key,
                Outgoing {
                    request_id: req_id.clone(),
                    origin: Origin::from_identity(&identity),
                    was_uncertain: false,
                    replay_conflicted: false,
                    refused_reason: None,
                    payload: OutgoingPayload::SheetFeedback {
                        sheet_id: sheet_id.into(),
                        observed_revision_id: rev_a.into(),
                        text: "Check totals on rev A".into(),
                        anchor: None,
                        anchor_label: Some("Whole workbook: Q1".into()),
                    },
                },
                None,
            )
            .unwrap();
            drafts::reload_profile_for_test(&profile_id);
            open_first_workbook(&mut harness);

            // Simulate aging past 7 days while open: pending lock releases while message & rev A remain.
            let old_ts_ms = drafts::now_ms().saturating_sub(drafts::IDEMPOTENCY_WINDOW_MS + 60_000);
            let expired_id = format!("{old_ts_ms:012x}70008000000000000000");
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    assert!(s.pending.is_some() && s.pending_uncertain);
                    assert_eq!(
                        s.conversation.read(cx).preserved_revision(0),
                        Some((rev_a, Some("rev …aaaaaaaa")))
                    );
                    if let Some(meta) = &mut s.pending_meta {
                        meta.outgoing.request_id = expired_id.clone();
                    }
                    s.release_expired_pending(cx);
                    assert!(s.pending.is_none() && !s.pending_uncertain);
                });
            });
            harness.draw();

            // Edit as new carries rev A into the draft and refuses silent retarget onto rev B.
            let since = harness.core.requests().len();
            harness.update(|pane, window, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    s.conversation.update(cx, |c, cx| {
                        c.edit_uncertain(0, window, cx);
                        assert!(
                            c.draft_revision_mismatch()
                                .as_deref()
                                .is_some_and(|m| m.contains("rev …aaaaaaaa"))
                        );
                        c.submit_draft("Check totals on rev A", cx);
                    });
                });
            });
            harness.draw();
            let refused = harness.read(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                s.conversation
                    .read(cx)
                    .not_sent_message(1)
                    .map(str::to_owned)
            });
            assert!(
                refused
                    .as_deref()
                    .is_some_and(|m| m.contains("rev …aaaaaaaa")),
                "expected revision-mismatch refusal, got: {refused:?}"
            );
            assert!(
                !harness.core.requests()[since..]
                    .iter()
                    .any(|r| r.method == "POST" && r.path.ends_with("/feedback")),
                "rev A draft must not silently POST against rev B"
            );

            // Subsequent Edit moves onto rev B while preserving the prior-may-have-arrived warning.
            harness.update(|pane, window, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    s.conversation.update(cx, |c, cx| {
                        c.edit(1, window, cx);
                    });
                });
            });
            harness.draw();
            let (draft_after_edit, prior_warn, mismatch_after_edit) = harness.read(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                let c = s.conversation.read(cx);
                (
                    c.draft(cx).to_owned(),
                    c.prior_may_have_arrived(),
                    c.draft_revision_mismatch(),
                )
            });
            assert_eq!(draft_after_edit, "Check totals on rev A");
            assert!(
                prior_warn,
                "Edit after revision-mismatch refusal must preserve prior_may_have_arrived warning"
            );
            assert!(mismatch_after_edit.is_none());
            harness.finish();
        }
    }
}
