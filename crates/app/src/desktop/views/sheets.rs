//! Native read-only spreadsheets with contextual feedback. Agents own edits;
//! immutable displayed revisions and feedback retries remain pinned in this pane.

use super::conversation::{Conversation, ConversationEvent};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};
use agent_interface_roster::{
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

pub(super) struct Sheets {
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
    /// A left-button press on a cell is extending the selection.
    dragging: bool,
    /// Which copy the "Copied" indicator belongs to, and whether it shows.
    copied: (usize, bool),
    /// The open workbook's conversation.
    conversation: Entity<Conversation>,
    /// Each workbook's conversation, by workbook identity, so a thread never
    /// moves to another workbook or recipient.
    conversations: std::collections::HashMap<String, Entity<Conversation>>,
    /// The message whose request is pending, and its conversation.
    message: Option<(Entity<Conversation>, usize)>,
    export_open: bool,
    /// Shares the open workbook's revision with a connected profile.
    share: Entity<super::share_menu::ShareMenu>,
    pending: Option<Prepared>,
    pending_uncertain: bool,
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

/// Whether the first shelf page Backbone lists, most recently changed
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
        let conversation = cx.new(|cx| {
            Conversation::delivered_by_owner("about this sheet", visible.clone(), window, cx)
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
        let share = cx.new(|_| super::share_menu::ShareMenu::new(source.0.clone()));
        let mut state = Self {
            focus: cx.focus_handle(),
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
            dragging: false,
            copied: (0, false),
            conversation,
            conversations: std::collections::HashMap::new(),
            message: None,
            export_open: false,
            share,
            pending: None,
            pending_uncertain: false,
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

    /// Its pane shows again: read the shelf if it never was, then draw.
    pub(super) fn wake(&mut self, cx: &mut Context<Self>) {
        if self.shelf_reads == 0 {
            self.catalog(cx);
        }
        cx.notify();
    }
    /// Whether its section is selected; another section's drop its clock,
    /// and selecting it again draws it afresh.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        if !shown {
            // A Share menu left open does not reopen on return.
            self.share.update(cx, |share, cx| {
                share.dismiss(cx);
            });
            // A link waiting on the shelf's first read opens nothing later.
            self.linked = None;
            self.asking = None;
            self.clock = super::Clock::default();
            self.conversation
                .update(cx, |conversation, _| conversation.rest());
        }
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
    /// Whether the pane may close this view: no feedback draft and no
    /// feedback request still waiting for its answer. Says why when not.
    pub fn can_leave(&mut self, cx: &mut Context<Self>) -> bool {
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
            }
        } else {
            self.back(cx);
        }
        cx.notify();
        true
    }

    /// Back from a workbook to the shelf, as its Back button goes.
    pub fn back(&mut self, cx: &mut Context<Self>) {
        self.export_open = false;
        if self.clean(cx) {
            self.catalog(cx);
        }
    }

    fn clean(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.conversation.read(cx).draft(cx).is_empty() {
            self.fail(
                "Send or clear the feedback draft before changing the workbook or revision.",
                cx,
            );
            return false;
        }
        !self.busy && self.pending.is_none()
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
                if s.shown && s.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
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
        true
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
                    Err(e) => s.fail(e.message(), cx),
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
            let Ok(Some((same, client))) =
                this.update(cx, |s, _| first.ok().filter(|_| current(s)))
            else {
                let _ = this.update(cx, |s, _| s.polling = false);
                return;
            };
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
                    Err(_) => {
                        let _ = this.update(cx, |s, _| s.polling = false);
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
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |s, cx| {
                s.busy = false;
                if s.follow_link(cx) {
                    return;
                }
                match result {
                    Ok(open) => {
                        // A draft must never acquire a different revision or page context.
                        if !s.conversation.read(cx).draft(cx).is_empty() {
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
                    }
                    Err(e) => s.error = Some(e.message().into()),
                }
                if s.shown && s.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }
    fn latest(&mut self, cx: &mut Context<Self>) {
        if !self.conversation.read(cx).draft(cx).is_empty() {
            self.fail(
                "Send or clear the feedback draft before changing the revision.",
                cx,
            );
            return;
        }
        if self.busy || self.pending.is_some() {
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
                    Err(e) => s.fail(e.message(), cx),
                }
            });
        })
        .detach();
    }
    /// Whether the cell was selected; it is refused while busy or pending.
    fn select(&mut self, row: usize, column: usize, extend: bool, cx: &mut Context<Self>) -> bool {
        if self.busy {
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
        self.selection = Some(selection);
        cx.notify();
        true
    }
    /// Select whole columns (or rows) of the displayed cells from their
    /// headers, extending from the selection's anchor with Shift.
    fn select_line(&mut self, column: bool, index: usize, extend: bool, cx: &mut Context<Self>) {
        if self.busy || self.pending.is_some() {
            return;
        }
        let Some(open) = &self.open else {
            return;
        };
        let (rows, columns) = (open.grid.rows.len(), open.grid.columns.len());
        if let Some(selection) =
            line_selection(self.selection, column, index, extend, rows, columns)
        {
            self.selection = Some(selection);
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
        cx.subscribe(conversation, |s, conversation, event, cx| match *event {
            ConversationEvent::Send(index) => s.send_feedback(conversation, index, cx),
            ConversationEvent::Retry(index) => {
                let same = s
                    .message
                    .as_ref()
                    .is_some_and(|(pending, at)| *pending == conversation && *at == index);
                if let Some(request) = s.pending.clone().filter(|_| same) {
                    s.submit(request, conversation, index, cx);
                }
            }
        })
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
        conversation.update(cx, |c, cx| c.resending(index, cx));
        self.pending = Some(request.clone());
        self.message = Some((conversation.clone(), index));
        self.begin(cx);
        let work = cx
            .background_executor()
            .spawn(async move { client.submit(&request) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |s, cx| {
                s.busy = false;
                match result {
                    Ok(receipt) => {
                        s.pending = None;
                        s.pending_uncertain = false;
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
                    Err(error) => {
                        let outcome =
                            feedback_error(&mut s.pending, &mut s.pending_uncertain, &error);
                        conversation.update(cx, |c, cx| c.complete(index, outcome, cx));
                    }
                }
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
    *uncertain = unresolved_mutation(*uncertain, error);
    if *uncertain {
        Outcome::Unknown(error.message().into())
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
fn new_id() -> Id {
    Id::parse(uuid::Uuid::now_v7().simple().to_string()).expect("UUID format")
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

impl Render for Sheets {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::Clock::begin();
        let drawn = self.draw(window, cx).into_any_element();
        self.clock.end(self.visible.clone(), cx);
        drawn
    }
}

impl Sheets {
    fn draw(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(open) = &self.open {
            let sheet = seen_keys(&open.record, self.source.identity())[1].clone();
            if !self.conversations.contains_key(&sheet) {
                let conversation = cx.new(|cx| {
                    Conversation::delivered_by_owner(
                        "about this sheet",
                        self.visible.clone(),
                        window,
                        cx,
                    )
                });
                self._inputs.push(Self::watch(&conversation, cx));
                self.conversations.insert(sheet.clone(), conversation);
            }
            let shown = self.conversations[&sheet].clone();
            if shown != self.conversation {
                // The workbook left keeps its thread, but not its clock.
                std::mem::replace(&mut self.conversation, shown)
                    .update(cx, |conversation, _| conversation.rest());
            }
            // Its revision history covers the thread.
            if self.history.is_some() {
                self.conversation
                    .update(cx, |conversation, _| conversation.rest());
            }
        } else {
            // The shelf shows no thread.
            self.conversation
                .update(cx, |conversation, _| conversation.rest());
        }
        let frozen = self.busy || self.pending.is_some();
        let (agent, anchor) = self
            .open
            .as_ref()
            .map(|open| (open.record.author_name.clone(), self.anchor(open)))
            .unwrap_or_default();
        self.conversation.update(cx, |conversation, cx| {
            conversation.set_context(agent, anchor, frozen, cx)
        });
        let (t, c) = (tokens(), colors());
        div()
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(|s, _: &crate::desktop::Copy, window, cx| {
                if s.focus.is_focused(window) && s.history.is_none() && s.open.is_some() {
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
            .children(self.toolbar(cx))
            .when_some(self.feedback_receipt.clone(), |e, receipt| {
                e.child(self.feedback_receipt_controls(&receipt, cx))
            })
            .when(self.busy, |e| {
                e.child(
                    ui::text(div().px(px(t.space.s12)).text_color(c.muted), &t.text.meta)
                        .child("Working…"),
                )
            })
            .when_some(self.error.clone(), |e, message| {
                e.child(
                    ui::text(
                        div().p(px(t.space.s8)).text_color(c.attention_text),
                        &t.text.meta,
                    )
                    .child(message),
                )
            })
            .when_some(self.notice.clone(), |e, message| {
                e.child(
                    ui::text(div().p(px(t.space.s8)).text_color(c.muted), &t.text.meta)
                        .child(message),
                )
            })
            .child(if self.open.is_some() {
                self.workbook(cx)
            } else {
                self.catalog_body(window, cx)
            })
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
            Outcome::Refused("Nothing changed. Use Edit to send it again.".into())
        );
        assert_eq!(requests.try_recv().unwrap(), original);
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

    mod view_tests {
        use super::*;
        use crate::desktop::views::{
            Section, archive, listing, pins, seen,
            test_backbone::{BoundViewHarness, FakeReply},
        };
        use gpui::{Keystroke, Modifiers};
        use serde_json::{Value, json};

        fn sheets_api_fixture() -> Value {
            serde_json::from_str(include_str!(
                "../../../../roster/tests/fixtures/sheets-api.json"
            ))
            .expect("parse sheets-api fixture")
        }

        fn sheet_description_fixture() -> Value {
            serde_json::from_str(include_str!(
                "../../../../roster/src/views/fixtures/sheet-description.json"
            ))
            .expect("parse sheet-description fixture")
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
            setup: impl FnOnce(&crate::desktop::views::test_backbone::FakeBackbone),
            cx: &mut gpui::TestAppContext,
        ) -> BoundViewHarness {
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
            harness.wait_until(|pane, cx| {
                pane.sheets
                    .as_ref()
                    .is_some_and(|s| !s.read(cx).busy && s.read(cx).open.is_some())
            });
            harness.draw();
        }

        #[gpui::test]
        fn sheets_shelf_loads_catalog_from_api_sheets(cx: &mut gpui::TestAppContext) {
            let fixture = sheets_api_fixture();
            let second = sheet_description_fixture();
            let list_body = json!({
                "items": [fixture["list"]["items"][0].clone(), second],
                "next_cursor": null
            });
            let harness = open_sheets_shelf(
                "sheets-shelf-load",
                move |backbone| {
                    backbone.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                },
                cx,
            );
            let titles: Vec<String> = harness.read(|pane, cx| {
                pane.sheets
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .catalog
                    .iter()
                    .map(|r| r.title.clone())
                    .collect()
            });
            assert_eq!(titles, vec!["Opportunity tracker", "Opportunity tracker"]);
            assert!(harness.read(|pane, cx| {
                pane.sheets.as_ref().unwrap().read(cx).catalog[1]
                    .description
                    .as_deref()
                    == Some("Every open opportunity, with its owner and next step.")
            }));
            harness.finish();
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
                move |backbone| {
                    backbone.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    backbone.route("GET", &preview_path, FakeReply::ok(preview));
                },
                cx,
            );

            let since = harness.backbone.requests().len();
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
        fn archiving_sheet_hides_it_from_shelf_until_restored(cx: &mut gpui::TestAppContext) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let mut harness = open_sheets_shelf(
                "sheets-archive-restore",
                move |backbone| {
                    backbone.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                },
                cx,
            );
            let origin = harness.read(|pane, cx| {
                seen::origin_key(pane.sheets.as_ref().unwrap().read(cx).source.identity())
            });

            // Opening the archive question then pressing Escape cancels without archiving.
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    s.asking = Some((sheet_id.into(), "Opportunity tracker".into()));
                    assert!(s.escape(cx));
                });
            });
            harness.draw();
            assert!(!archive::lookup(&origin, |a| a.has(archive::Kind::Sheet, sheet_id)));

            // Archiving removes it from the active table and shows it under Archived.
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    archive::set(
                        s.source.identity(),
                        archive::Kind::Sheet,
                        sheet_id,
                        true,
                        cx,
                    );
                });
            });
            harness.draw();
            assert!(archive::lookup(&origin, |a| a.has(archive::Kind::Sheet, sheet_id)));
            assert!(harness.read(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                listing::show(&s.entries(), &s.list).rows.is_empty()
            }));

            // Restoring returns it to the active shelf.
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    archive::set(
                        s.source.identity(),
                        archive::Kind::Sheet,
                        sheet_id,
                        false,
                        cx,
                    );
                });
            });
            harness.draw();
            assert!(!archive::lookup(&origin, |a| a.has(archive::Kind::Sheet, sheet_id)));
            assert_eq!(
                harness.read(|pane, cx| {
                    let s = pane.sheets.as_ref().unwrap().read(cx);
                    listing::show(&s.entries(), &s.list).rows.len()
                }),
                1
            );

            harness.finish();
        }

        #[gpui::test]
        fn sheets_search_filters_catalog_entries(cx: &mut gpui::TestAppContext) {
            let fixture = sheets_api_fixture();
            let mut second = sheet_description_fixture();
            second["title"] = json!("Quarterly budget");
            let list_body = json!({
                "items": [fixture["list"]["items"][0].clone(), second],
                "next_cursor": null
            });
            let mut harness = open_sheets_shelf(
                "sheets-catalog-filter",
                move |backbone| {
                    backbone.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                },
                cx,
            );
            harness.update(|pane, _, cx| {
                let search = pane.sheets.as_ref().unwrap().read(cx).search.clone();
                search.update(cx, |field, cx| field.set_value("budget", cx));
            });
            harness.draw();

            let visible_titles: Vec<String> = harness.read(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                let entries = s.entries();
                let shown = listing::show(&entries, &s.list);
                shown
                    .rows
                    .iter()
                    .map(|&i| entries[i].title.clone())
                    .collect()
            });
            assert_eq!(visible_titles, vec!["Quarterly budget"]);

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
                move |backbone| {
                    backbone.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    backbone.route("GET", &range_path, FakeReply::ok(range));
                },
                cx,
            );
            let since = harness.backbone.requests().len();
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
                move |backbone| {
                    backbone.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    backbone.route("GET", &path1, FakeReply::ok(range1));
                    backbone.route("GET", &path2, FakeReply::ok(range2));
                },
                cx,
            );
            open_first_workbook(&mut harness);

            let since = harness.backbone.requests().len();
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

        #[gpui::test]
        fn sheet_row_column_paging_tracks_page_trail(cx: &mut gpui::TestAppContext) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_id = "c861dbc9e9d246db8da8c36058eee229";
            let tab_id = "dd01fcfa08e254d49cdd3d91819966ed";

            let make_page =
                |row_offset: usize, row_count: usize, col_offset: usize, col_count: usize| {
                    let rows: Vec<Value> = (0..row_count)
                        .map(|i| {
                            let idx = row_offset + i + 1;
                            json!({
                                "row_id": format!("{idx:032x}"),
                                "index": idx
                            })
                        })
                        .collect();
                    let columns: Vec<Value> = (0..col_count)
                        .map(|i| {
                            let idx = col_offset + i + 1;
                            json!({
                                "column_id": format!("{:032x}", 0x1000 + idx),
                                "index": idx
                            })
                        })
                        .collect();
                    let next_row = (row_offset + row_count < 42).then_some(row_offset + row_count);
                    json!({
                        "sheet_id": sheet_id,
                        "revision_id": rev_id,
                        "tab_id": tab_id,
                        "order": "view",
                        "total_rows": 42,
                        "total_columns": 14,
                        "rows": rows,
                        "columns": columns,
                        "cells": [],
                        "next_row_offset": next_row
                    })
                };

            let p0 = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_id}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );
            let p1 = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_id}&row_offset=40&row_limit=40&column_offset=12&column_limit=12&order=view"
            );
            let expected_p1 = p1.clone();
            let expected_p0 = p0.clone();

            let mut harness = open_sheets_shelf(
                "sheets-page-trail",
                move |backbone| {
                    backbone.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    backbone.route("GET", &p0, FakeReply::ok(make_page(0, 40, 0, 12)));
                    backbone.route("GET", &p1, FakeReply::ok(make_page(40, 2, 12, 2)));
                },
                cx,
            );
            open_first_workbook(&mut harness);

            let since = harness.backbone.requests().len();
            harness.update(|pane, _, cx| {
                pane.sheets
                    .clone()
                    .unwrap()
                    .update(cx, |s, cx| s.navigate(40, 12, cx));
            });
            harness.drive_until_request(since, "GET", &expected_p1);
            harness.wait_until(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                !s.busy && s.open.as_ref().is_some_and(|o| o.query.row_offset == 40)
            });
            harness.draw();
            assert_eq!(
                harness.read(|pane, cx| {
                    let open = pane
                        .sheets
                        .as_ref()
                        .unwrap()
                        .read(cx)
                        .open
                        .as_ref()
                        .unwrap();
                    (open.pages.rows.clone(), open.pages.columns.clone())
                }),
                (vec![0], vec![0])
            );

            let since = harness.backbone.requests().len();
            harness.update(|pane, _, cx| {
                pane.sheets
                    .clone()
                    .unwrap()
                    .update(cx, |s, cx| s.navigate(0, 0, cx));
            });
            harness.drive_until_request(since, "GET", &expected_p0);
            harness.wait_until(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                !s.busy && s.open.as_ref().is_some_and(|o| o.query.row_offset == 0)
            });
            assert_eq!(
                harness.read(|pane, cx| {
                    let open = pane
                        .sheets
                        .as_ref()
                        .unwrap()
                        .read(cx)
                        .open
                        .as_ref()
                        .unwrap();
                    (open.pages.rows.clone(), open.pages.columns.clone())
                }),
                (Vec::<usize>::new(), Vec::<usize>::new())
            );

            harness.finish();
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
                move |backbone| {
                    backbone.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    backbone.route("GET", &range_path, FakeReply::ok(range));
                },
                cx,
            );
            open_first_workbook(&mut harness);

            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    assert!(s.select(0, 0, false, cx));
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
        fn sheet_revision_history_paginates_across_cursors(cx: &mut gpui::TestAppContext) {
            let fixture = sheets_api_fixture();
            let list_body = fixture["list"].clone();
            let range = view_range_from_fixture(&fixture);
            let sheet_id = "674071ef70e145c9ba59e9d4a9fae63a";
            let rev_id = "c861dbc9e9d246db8da8c36058eee229";
            let tab_id = "dd01fcfa08e254d49cdd3d91819966ed";
            let range_path = format!(
                "/api/sheets/{sheet_id}/tabs/{tab_id}/range?revision_id={rev_id}&row_offset=0&row_limit=40&column_offset=0&column_limit=12&order=view"
            );
            let mut page1 = fixture["history"].clone();
            page1["next_cursor"] = json!("cur-rev-2");
            let mut page2 = fixture["history"].clone();
            page2["items"][0]["revision_id"] = json!("11111111111111111111111111111111");
            page2["next_cursor"] = json!(null);

            let h1 = format!("/api/sheets/{sheet_id}/revisions?limit=50");
            let h2 = format!("/api/sheets/{sheet_id}/revisions?limit=50&cursor=cur-rev-2");
            let expected_h1 = h1.clone();
            let expected_h2 = h2.clone();

            let mut harness = open_sheets_shelf(
                "sheets-history-pages",
                move |backbone| {
                    backbone.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    backbone.route("GET", &range_path, FakeReply::ok(range));
                    backbone.route("GET", &h1, FakeReply::ok(page1));
                    backbone.route("GET", &h2, FakeReply::ok(page2));
                },
                cx,
            );
            open_first_workbook(&mut harness);

            let since = harness.backbone.requests().len();
            harness.update(|pane, _, cx| {
                pane.sheets
                    .clone()
                    .unwrap()
                    .update(cx, |s, cx| s.load_history(None, cx));
            });
            harness.drive_until_request(since, "GET", &expected_h1);
            harness.wait_until(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                !s.busy && s.history.is_some()
            });
            harness.draw();

            let since = harness.backbone.requests().len();
            harness.update(|pane, _, cx| {
                pane.sheets
                    .clone()
                    .unwrap()
                    .update(cx, |s, cx| s.load_history(Some("cur-rev-2".into()), cx));
            });
            harness.drive_until_request(since, "GET", &expected_h2);
            harness.wait_until(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                !s.busy && s.history_cursor.as_deref() == Some("cur-rev-2")
            });
            harness.draw();
            assert_eq!(
                harness.read(|pane, cx| pane
                    .sheets
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .history_cursors
                    .clone()),
                vec![None]
            );

            // Stepping back pops the cursor trail back to the first page.
            let since = harness.backbone.requests().len();
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    let prev = s.history_cursors.last().cloned().unwrap();
                    s.load_history(prev, cx);
                });
            });
            harness.drive_until_request(since, "GET", &expected_h1);
            harness.wait_until(|pane, cx| {
                let s = pane.sheets.as_ref().unwrap().read(cx);
                !s.busy && s.history_cursor.is_none()
            });
            assert!(harness.read(|pane, cx| {
                pane.sheets
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .history_cursors
                    .is_empty()
            }));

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
                move |backbone| {
                    backbone.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    backbone.route("GET", &range_path, FakeReply::ok(range));
                    backbone.route("POST", &feedback_path, FakeReply::ok(feedback_reply));
                },
                cx,
            );
            open_first_workbook(&mut harness);

            let since = harness.backbone.requests().len();
            harness.update(|pane, _, cx| {
                let sheets = pane.sheets.clone().unwrap();
                sheets.update(cx, |s, cx| {
                    assert!(s.select(1, 0, false, cx));
                    let conv = s.conversation.clone();
                    conv.update(cx, |c, cx| c.submit_draft("Please verify this stage", cx));
                });
            });
            let req = harness.drive_until_request(since, "POST", &expected_feedback_path);
            let body: Value = serde_json::from_slice(&req.body).expect("feedback json");
            assert_eq!(body["observed_revision_id"], json!(rev_id));
            assert_eq!(body["text"], json!("Please verify this stage"));
            assert_eq!(body["anchor"]["tab_id"], json!(tab_id));
            assert_eq!(
                body["anchor"]["row_ids"],
                json!(["754a529cad9b5ddcbf68287f2fc35f14"])
            );
            assert!(req.header("x-backbone-request-id").is_some());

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
                move |backbone| {
                    backbone.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    backbone.route("GET", &range_path, FakeReply::ok(range));
                    backbone.route(
                        "POST",
                        &feedback_path,
                        FakeReply::json(422, json!({ "detail": { "code": "invalid" } })),
                    );
                },
                cx,
            );
            open_first_workbook(&mut harness);

            let since = harness.backbone.requests().len();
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
                s.pending.is_none() && !s.pending_uncertain && s.feedback_receipt.is_none()
            }));

            harness.finish();
        }

        #[gpui::test]
        fn sheet_feedback_unknown_outcome_blocks_leaving_sheets(cx: &mut gpui::TestAppContext) {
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
                "sheets-feedback-unknown",
                move |backbone| {
                    backbone.route("GET", "/api/sheets?limit=50", FakeReply::ok(list_body));
                    backbone.route("GET", &range_path, FakeReply::ok(range));
                    backbone.route(
                        "POST",
                        &feedback_path,
                        FakeReply::json(500, json!({ "detail": "internal" })),
                    );
                },
                cx,
            );
            open_first_workbook(&mut harness);

            let since = harness.backbone.requests().len();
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

            harness.finish();
        }
    }
}
