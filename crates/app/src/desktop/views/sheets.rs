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
                    Ok(Accepted::Feedback(receipt)) => {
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
    fn fixture_page(label: &str) -> serde_json::Value {
        let mut fixture: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../roster/tests/fixtures/sheets-api.json"
        )))
        .unwrap();
        fixture["list"]["items"][0]["title"] = label.into();
        fixture["list"]["next_cursor"] = serde_json::Value::Null;
        fixture["list"].clone()
    }

    #[test]
    fn a_new_or_changed_workbook_on_the_first_page_reads_the_shelf_again() {
        let page = |value| -> Page { serde_json::from_value(value).unwrap() };
        let first = page(fixture_page("a"));
        assert!(same_shelf(&first.items, &first));
        // A workbook the shelf does not have yet.
        assert!(!same_shelf(&[], &first));
        // A newer revision of one it has.
        let mut changed = fixture_page("a");
        let revision = changed["items"][0]["revision_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let last = if revision.ends_with('0') { "1" } else { "0" };
        changed["items"][0]["revision_id"] =
            format!("{}{last}", &revision[..revision.len() - 1]).into();
        assert!(!same_shelf(&first.items, &page(changed)));
        // A whole shelf on one page that no longer lists a workbook.
        let mut shelf = first.items.clone();
        shelf.push(first.items[0].clone());
        assert!(!same_shelf(&shelf, &first));
    }

    #[test]
    fn shelf_refresh_retains_original_connection_and_profile_scoped_keys() {
        use crate::roster::content::tests::{Reply, provider};
        use std::{sync::mpsc, time::Duration};
        let (arrived, reading) = mpsc::channel();
        let (release, delayed) = mpsc::channel();
        let (_dir_a, a, server_a) = provider(
            "a",
            vec![
                Reply {
                    delay: Some((arrived, delayed)),
                    ..Reply::ok("/api/sheets?limit=50", fixture_page("a"))
                },
                Reply::ok("/api/sheets?limit=50", fixture_page("a-refresh")),
            ],
        );
        let (_dir_b, b, server_b) = provider(
            "b",
            vec![Reply::ok("/api/sheets?limit=50", fixture_page("b"))],
        );
        let origin_a = a.identity().clone();
        let source_a = Source(a.clone());
        let source_b = Source(b);
        assert!(!source_a.belongs_to(&crate::desktop::agent_status::LiveAgents::default()));
        let worker = std::thread::spawn({
            let source_a = source_a.clone();
            move || source_a.connect().list_all().unwrap()
        });
        reading.recv_timeout(Duration::from_secs(5)).unwrap();
        let records_b = source_b.connect().list_all().unwrap();
        release.send(()).unwrap();
        let records_a = worker.join().unwrap();
        assert_eq!(records_a[0].title, "a");
        assert_eq!(records_b[0].title, "b");
        assert_eq!(records_a[0].sheet_id, records_b[0].sheet_id);
        assert_eq!(source_a.connect().identity(), &origin_a);
        assert_eq!(source_a.connect().list_all().unwrap()[0].title, "a-refresh");
        let keys_a = seen_keys(&records_a[0], source_a.identity());
        assert_ne!(keys_a, seen_keys(&records_b[0], source_b.identity()));
        let restored = Identity {
            lifecycle_id: "replacement".into(),
            ..origin_a
        };
        assert_ne!(keys_a, seen_keys(&records_a[0], &restored));
        server_a.join().unwrap();
        server_b.join().unwrap();
    }

    #[test]
    fn successful_cursor_transitions_preserve_retry_routes_and_restart_cleanly() {
        let (first, second, third) = (None, Some("page2".into()), Some("page3".into()));
        let mut trail = Vec::new();
        commit_cursor(&mut trail, &first, &second);
        assert_eq!(trail.last(), Some(&None));
        // A failed read leaves the displayed cursor and trail untouched; retry
        // uses the same target without consuming or duplicating a boundary.
        let retry = trail.last().cloned();
        assert_eq!(retry, Some(first.clone()));
        commit_cursor(&mut trail, &second, &third);
        assert_eq!(trail.last(), Some(&second));
        commit_cursor(&mut trail, &third, &second);
        assert_eq!(trail, vec![None]);
        commit_cursor(&mut trail, &second, &first);
        assert!(trail.is_empty());
        commit_cursor(&mut trail, &first, &second);
        commit_cursor(&mut trail, &second, &third);
        commit_cursor(&mut trail, &third, &first);
        assert!(
            trail.is_empty(),
            "All Sheets and fresh History start at page one"
        );
    }
    #[test]
    fn shrinking_pages_return_to_the_actual_previous_boundary() {
        let trail = PageTrail::default()
            .moved((0, 0), (20, 0))
            .moved((20, 0), (40, 0));
        assert_eq!(trail.rows.last(), Some(&20));
        let trail = trail.moved((40, 0), (20, 0));
        assert_eq!(trail.rows.last(), Some(&0));
        let trail = trail.moved((20, 0), (20, 6)).moved((20, 6), (20, 9));
        assert_eq!(trail.columns.last(), Some(&6));
        assert_eq!(trail.rows.last(), Some(&0));
        let trail = trail.moved((20, 9), (20, 6)).moved((20, 6), (0, 6));
        assert!(trail.rows.is_empty());
        assert_eq!(trail.columns.last(), Some(&0));
    }
    #[test]
    fn selection_and_a1_labels_use_canonical_indices() {
        assert_eq!(column_name(1), "A");
        assert_eq!(column_name(26), "Z");
        assert_eq!(column_name(27), "AA");
        assert_eq!(column_name(256), "IV");
        let selection = Selection {
            anchor: (5, 4),
            end: (2, 1),
        };
        assert!(selection.contains(3, 2));
        assert!(!selection.contains(1, 2));
        assert_eq!(
            selection_label("Runs", &[2, 3, 4], &[1, 2]).as_deref(),
            Some("Runs!A2:B4")
        );
        assert_eq!(
            selection_label("Runs", &[2, 1], &[2, 1]).as_deref(),
            Some("Runs!A1:B2")
        );
        assert_eq!(
            selection_label("Runs", &[2, 5], &[1]).as_deref(),
            Some("Runs: 2 selected cells")
        );
        assert_eq!(
            selection_label("Runs", &[5, 2], &[1]).as_deref(),
            Some("Runs: 2 selected cells")
        );
        assert_eq!(
            selection_label("Runs", &[2], &[3, 1]).as_deref(),
            Some("Runs: 2 selected cells")
        );
    }
    #[test]
    fn headers_select_whole_columns_and_rows_and_shift_extends_them() {
        let column = line_selection(None, true, 2, false, 5, 4).unwrap();
        assert_eq!(column.bounds(), (0..=4, 2..=2));
        let columns = line_selection(Some(column), true, 0, true, 5, 4).unwrap();
        assert_eq!(columns.bounds(), (0..=4, 0..=2));
        let row = line_selection(Some(columns), false, 3, false, 5, 4).unwrap();
        assert_eq!(row.bounds(), (3..=3, 0..=3));
        let rows = line_selection(Some(row), false, 1, true, 5, 4).unwrap();
        assert_eq!(rows.bounds(), (1..=3, 0..=3));
        assert!(line_selection(None, true, 4, false, 5, 4).is_none());
        assert!(line_selection(None, false, 0, false, 0, 4).is_none());
    }
    #[test]
    fn keyboard_columns_remain_visible_in_both_directions() {
        assert_eq!(reveal_column(px(0.), px(400.), 0), px(0.));
        let right = reveal_column(px(0.), px(400.), 3);
        assert_eq!(right, px(-280.));
        assert_eq!(reveal_column(right, px(400.), 3), right);
        assert_eq!(reveal_column(right, px(400.), 0), px(-40.));
        assert_eq!(reveal_column(px(0.), px(80.), 2), px(-360.));
        assert_eq!(reveal_column(px(0.), px(0.), 2), px(0.));
    }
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
        assert!(matches!(
            client.submit(&send(Some(selection))),
            Ok(Accepted::Feedback(_))
        ));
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
}
