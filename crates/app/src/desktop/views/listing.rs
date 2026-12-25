//! What the Documents and Sheets lists share: a column at the left that
//! searches the list and picks a shelf or a writer, pinned items as cards,
//! then every other item on one line, grouped by the day it last changed.
//!
//! Nothing here is hidden or archived because of its age; only the person
//! moves an item to the archive, and restoring it brings it back as it was.

use crate::desktop::components::Scrolling as _;
use std::{cell::Cell, collections::HashMap, rc::Rc};

use chrono::{DateTime, Datelike, Local as Zone, NaiveDate, TimeZone};
use gpui::{
    AnyElement, Context, Div, Entity, IntoElement, ParentElement, ScrollHandle, SharedString,
    Stateful, Styled, canvas, div, prelude::*, px, relative,
};

use super::selection::{Selectable, row_text};
use crate::desktop::{
    components::{self as ui, icon, text},
    design::{colors, tokens, with_lifted},
    name::NameField,
};

/// One document or workbook as the list shows it.
#[derive(Clone, Debug)]
pub(super) struct Entry {
    /// Its stable identity: a document ID or a sheet ID.
    pub key: String,
    pub title: String,
    /// The agent that wrote or keeps it, by name.
    pub who: String,
    /// That author's stable ID: two authors who had the same name at
    /// different times stay apart.
    pub author: String,
    /// Further agents of this item, each with their own time.
    pub others: Vec<(Agent, f64)>,
    /// When it last changed, in seconds since the epoch; 0 when unknown.
    pub at: f64,
    /// "new" or "updated" until it is opened.
    pub tag: Option<&'static str>,
    /// Whether this item is actively being changed.
    pub active: bool,
    pub pinned: bool,
    pub archived: bool,
    /// A sheet's rows.
    pub rows: Option<usize>,
    /// What else the search matches, beside the title, who and line.
    pub about: String,
    /// What it is about in one line, as its author wrote it: a document's
    /// summary or a workbook's description.
    pub line: Option<String>,
    /// What the tip on its time says after the exact time: a document's
    /// correction, a workbook's rows and tabs.
    pub detail: String,
}

/// Which of the list's items show, before the search and the writer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Shelf {
    /// Every item not archived.
    #[default]
    All,
    /// Those not opened since they were published or changed.
    Changed,
    /// Those the person archived.
    Archived,
}

/// The order of the list's rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Sort {
    /// Newest first, grouped by day.
    #[default]
    Newest,
    Title,
    Writer,
    /// A sheet's rows, most first.
    Rows,
}

impl Sort {
    /// Its name in the sort menu, `reversed` or not.
    fn label(self, reversed: bool) -> &'static str {
        match (self, reversed) {
            (Self::Newest, false) => "Newest first",
            (Self::Newest, true) => "Oldest first",
            (Self::Title, false) => "Title A–Z",
            (Self::Title, true) => "Title Z–A",
            (Self::Writer, false) => "Writer A–Z",
            (Self::Writer, true) => "Writer Z–A",
            (Self::Rows, false) => "Most rows",
            (Self::Rows, true) => "Fewest rows",
        }
    }
}

/// A menu the list opens over itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Menu {
    Sort,
    /// The shelves and writers, in a pane too narrow for their column.
    Choices,
}

/// What the person chose to see.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Filter {
    pub query: String,
    /// One author's items only.
    pub agent: Option<Agent>,
    pub shelf: Shelf,
    /// The order, and whether against its first direction.
    pub sort: (Sort, bool),
    /// The item the keyboard is on, by its key.
    pub cursor: Option<String>,
    /// The menu open over the list.
    pub menu: Option<Menu>,
    /// The menu a press outside just closed, so that press does not open it
    /// again on its button.
    dismissed: Option<(Menu, std::time::Instant)>,
}

/// A writer in the list's column: its stable ID, and the name it shows.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Agent {
    pub name: String,
    pub id: String,
}

impl Agent {
    pub(super) fn of(entry: &Entry) -> Self {
        Self {
            name: entry.who.clone(),
            id: entry.author.clone(),
        }
    }
}

/// A choice in the list's column.
#[derive(Clone, Debug)]
pub(super) enum Pick {
    Shelf(Shelf),
    Writer(Agent),
}

impl Filter {
    /// A shelf clears the writer; a writer, picked again, is cleared, and
    /// shows from every item not archived. The search stays.
    pub fn pick(&mut self, pick: Pick) {
        match pick {
            Pick::Shelf(shelf) => {
                self.shelf = shelf;
                self.agent = None;
            }
            Pick::Writer(agent) => {
                let again = self
                    .agent
                    .as_ref()
                    .is_some_and(|chosen| chosen.id == agent.id);
                self.agent = (!again).then_some(agent);
                self.shelf = Shelf::All;
            }
        }
        self.cursor = None;
        self.menu = None;
    }

    /// Order by `sort`; the one in use, picked again, turns around.
    pub fn order_by(&mut self, sort: Sort) {
        self.sort = (sort, self.sort.0 == sort && !self.sort.1);
        self.menu = None;
    }

    /// Open `menu`, or close it when it is open.
    pub fn toggle(&mut self, menu: Menu) {
        let dismissed = ui::just_dismissed(&mut self.dismissed, menu);
        self.menu = (self.menu != Some(menu) && !dismissed).then_some(menu);
    }

    /// Close the menu after a press outside it.
    pub fn close(&mut self) {
        if let Some(menu) = self.menu.take() {
            self.dismissed = Some((menu, std::time::Instant::now()));
        }
    }

    /// Start another list: no search, writer, shelf or menu. The order
    /// stays.
    pub fn reset(&mut self) {
        *self = Self {
            sort: self.sort,
            ..Self::default()
        };
    }

    /// A wide list draws no choices button: a choices menu opened while
    /// it was slim goes with it, or it would take the keys unseen.
    fn widen(&mut self) {
        if self.menu == Some(Menu::Choices) {
            self.menu = None;
        }
    }

    /// Give an open menu the keys first: Escape closes it, and no other key
    /// reaches the list under it. Whether it took `key`.
    pub fn menu_key(&mut self, key: &gpui::Keystroke) -> bool {
        if self.menu.is_none() || key.modifiers.modified() {
            return false;
        }
        if key.key == "escape" {
            self.menu = None;
        }
        true
    }

    /// Whether `agent` is the writer chosen.
    pub fn chose(&self, agent: &Agent) -> bool {
        self.agent
            .as_ref()
            .is_some_and(|chosen| chosen.id == agent.id)
    }

    /// Whether `entry` passes the shelf, the writer and `query`, the search
    /// trimmed and in lower case.
    fn passes(&self, entry: &Entry, query: &str) -> bool {
        entry.archived == (self.shelf == Shelf::Archived)
            && (self.shelf != Shelf::Changed || entry.tag.is_some() || entry.active)
            && self.agent.as_ref().is_none_or(|agent| {
                (!entry.author.is_empty() && agent.id == entry.author)
                    || entry.others.iter().any(|(other, _)| other.id == agent.id)
            })
            && (query.is_empty()
                || [&entry.title, &entry.who, &entry.about]
                    .into_iter()
                    .chain(&entry.line)
                    .any(|field| field.to_lowercase().contains(query)))
    }
}

/// Which entries go where, by index into the entries.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Shown {
    /// Cards: only on every item, while nothing is searched.
    pub pinned: Vec<usize>,
    /// The other items in order, under each group's heading; one group
    /// with no heading unless newest first.
    pub groups: Vec<(String, Vec<usize>)>,
    /// Every writer of an item not archived, with their latest, newest
    /// first; the one chosen stays even with nothing, so it can be cleared.
    pub writers: Vec<(Agent, f64)>,
    /// Whether an item not archived is new or updated.
    pub changed: bool,
    /// How many are archived.
    pub archived: usize,
}

/// Place `entries` under `filter`, grouped by day as seen on `today`.
pub(super) fn show(entries: &[Entry], filter: &Filter, today: NaiveDate) -> Shown {
    let query = filter.query.trim().to_lowercase();
    let mut matched: Vec<usize> = (0..entries.len())
        .filter(|&i| filter.passes(&entries[i], &query))
        .collect();
    let (sort, reversed) = filter.sort;
    // Names compare without case; each is lowered once, not per comparison.
    let names: Vec<String> = match sort {
        Sort::Title => entries.iter().map(|e| e.title.to_lowercase()).collect(),
        Sort::Writer => entries.iter().map(|e| e.who.to_lowercase()).collect(),
        Sort::Newest | Sort::Rows => Vec::new(),
    };
    matched.sort_by(|&ia, &ib| {
        let (a, b) = (&entries[ia], &entries[ib]);
        let newest = b.at.total_cmp(&a.at).then_with(|| a.key.cmp(&b.key));
        let first = match sort {
            Sort::Newest => newest,
            Sort::Title | Sort::Writer => names[ia].cmp(&names[ib]),
            Sort::Rows => b.rows.cmp(&a.rows),
        };
        (if reversed { first.reverse() } else { first }).then(newest)
    });
    let cards = filter.shelf == Shelf::All && query.is_empty();
    let (pinned, rest): (Vec<usize>, Vec<usize>) = matched
        .into_iter()
        .partition(|&i| cards && entries[i].pinned);
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for i in rest {
        let heading = match sort {
            Sort::Newest => day(entries[i].at, today),
            _ => String::new(),
        };
        match groups.last_mut() {
            Some((last, rows)) if *last == heading => rows.push(i),
            _ => groups.push((heading, vec![i])),
        }
    }
    let mut writers: Vec<(Agent, f64)> = Vec::new();
    let mut index: HashMap<&str, usize> = HashMap::new();
    for entry in entries.iter().filter(|entry| !entry.archived) {
        let primary = if entry.author.is_empty() {
            None
        } else {
            Some((Agent::of(entry), entry.author.as_str(), entry.at))
        };
        let all = primary.into_iter().chain(
            entry
                .others
                .iter()
                .filter(|(agent, _)| !agent.id.is_empty())
                .map(|(agent, at)| (agent.clone(), agent.id.as_str(), *at)),
        );
        for (agent, id, at) in all {
            match index.get(id) {
                // The name a writer has now is the one on its latest item.
                Some(&slot) if at > writers[slot].1 => {
                    writers[slot] = (agent, at);
                }
                Some(_) => {}
                None => {
                    index.insert(id, writers.len());
                    writers.push((agent, at));
                }
            }
        }
    }
    writers.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    if let Some(agent) = &filter.agent
        && !writers.iter().any(|(listed, _)| listed.id == agent.id)
    {
        writers.push((agent.clone(), 0.0));
    }
    Shown {
        pinned,
        groups,
        writers,
        changed: entries
            .iter()
            .any(|e| !e.archived && (e.tag.is_some() || e.active)),
        archived: entries.iter().filter(|e| e.archived).count(),
    }
}

impl Shown {
    /// Cards, then rows: the order the keyboard moves in.
    pub fn order(&self) -> impl Iterator<Item = usize> + '_ {
        self.pinned
            .iter()
            .chain(self.groups.iter().flat_map(|(_, rows)| rows))
            .copied()
    }

    /// What the list says when it shows nothing; `none_yet` when there is
    /// nothing at all.
    pub fn nothing(&self, filter: &Filter, none_yet: &'static str) -> &'static str {
        if !filter.query.trim().is_empty() || filter.agent.is_some() {
            return "Nothing matches";
        }
        match filter.shelf {
            Shelf::Archived => "Nothing archived",
            Shelf::Changed => "All read",
            Shelf::All if self.archived > 0 => "All archived",
            Shelf::All => none_yet,
        }
    }

    /// Whether it shows nothing.
    pub fn is_empty(&self) -> bool {
        self.pinned.is_empty() && self.groups.is_empty()
    }
}

/// The key `by` places from `cursor` in `order`; from nothing, the first
/// (or, going up, the last). It stops at either end.
pub(super) fn step(order: &[&str], cursor: Option<&str>, by: isize) -> Option<String> {
    let last = order.len().checked_sub(1)?;
    let at = match cursor.and_then(|cursor| order.iter().position(|key| *key == cursor)) {
        Some(at) => at.saturating_add_signed(by).min(last),
        None if by < 0 => last,
        None => 0,
    };
    Some(order[at].to_owned())
}

// ---------------------------------------------------------------- times

/// Today in the local calendar. The view is drawn again at midnight, when
/// its day groups and times turn.
pub(super) fn today() -> NaiveDate {
    super::clock::rolls_in(super::clock::Local::now().until_midnight());
    Zone::now().date_naive()
}

fn local(at: f64) -> Option<DateTime<Zone>> {
    (at > 0.0)
        .then(|| Zone.timestamp_opt(at as i64, 0).single())
        .flatten()
}

/// The group an item changed `at` falls in, seen on `today`: "Today",
/// "Yesterday", "Last week", "Earlier in December", "November",
/// "November 2025"; none when the time is unknown.
pub(super) fn day(at: f64, today: NaiveDate) -> String {
    let Some(when) = local(at) else {
        return String::new();
    };
    let date = when.date_naive();
    match (today - date).num_days() {
        ..=0 => "Today".into(),
        1 => "Yesterday".into(),
        2..=7 => "Last week".into(),
        _ if (date.year(), date.month()) == (today.year(), today.month()) => {
            format!("Earlier in {}", when.format("%B"))
        }
        _ if date.year() == today.year() => when.format("%B").to_string(),
        _ => when.format("%B %Y").to_string(),
    }
}

/// When `at` was, as a row says it: the time up to yesterday, then the
/// day, with the year once it is another year's.
pub(super) fn stamp(at: f64, today: NaiveDate) -> String {
    let Some(when) = local(at) else {
        return String::new();
    };
    let date = when.date_naive();
    if (today - date).num_days() <= 1 {
        when.format("%H:%M").to_string()
    } else if date.year() == today.year() {
        when.format("%-d %b").to_string()
    } else {
        when.format("%-d %b %Y").to_string()
    }
}

/// When a version was kept, as the reader's Versions say it: "Today, 04:48",
/// "Yesterday, 21:26", then the day as a row says it.
pub(super) fn version_stamp(at: f64, today: NaiveDate) -> String {
    let Some(when) = local(at) else {
        return String::new();
    };
    match (today - when.date_naive()).num_days() {
        ..=0 => format!("Today, {}", when.format("%H:%M")),
        1 => format!("Yesterday, {}", when.format("%H:%M")),
        _ => stamp(at, today),
    }
}

/// The exact time of `at`, for a time's tip.
pub(super) fn exact(at: f64) -> String {
    local(at).map_or_else(String::new, |when| {
        when.format("%-d %B %Y, %H:%M").to_string()
    })
}

/// The age of `at` as a list says it: "4 h ago", "yesterday", "3 weeks ago".
pub(super) fn age(at: f64) -> String {
    if at <= 0.0 {
        return String::new();
    }
    // Keeps the label turning as it ages.
    let _ = super::since(Some(at));
    worded(agent_interface_roster::views::now() as f64 - at)
}

/// An age of `seconds` in words, in the one unit that reads best.
fn worded(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    let days = seconds / 86_400;
    let count = |n: u64, one: &str, many: &str| {
        if n == 1 {
            format!("1 {one} ago")
        } else {
            format!("{n} {many} ago")
        }
    };
    match seconds {
        0..60 => "just now".into(),
        60..3_600 => format!("{} min ago", seconds / 60),
        3_600..86_400 => format!("{} h ago", seconds / 3_600),
        _ if days == 1 => "yesterday".into(),
        _ if days < 14 => format!("{days} days ago"),
        _ if days < 60 => format!("{} weeks ago", days / 7),
        _ if days < 365 => format!("{} months ago", days / 30),
        _ => count(days / 365, "year", "years"),
    }
}

// ---------------------------------------------------------------- measuring

/// The width a list was last drawn at, so the next frame can lay it out
/// for it.
#[derive(Clone, Default)]
pub(super) struct Width(Rc<Cell<f32>>);

impl Width {
    /// The width last drawn at; 0 before the first frame.
    pub(super) fn get(&self) -> f32 {
        self.0.get()
    }

    /// Whether the list is too narrow for its column: the shelves and
    /// writers then open from a button over the list, and cards lie on
    /// their side.
    pub(super) fn slim(&self) -> bool {
        let width = self.0.get();
        width > 0.0 && width < tokens().size.list_slim
    }

    /// Whether a slim list is too narrow for a card's picture beside its
    /// words, so its cards leave the picture out.
    pub(super) fn bare(&self) -> bool {
        self.slim() && self.get() < tokens().size.list_slim_bare
    }

    /// How many cards a row of the list's page holds: `wide`, or, on their
    /// side in a slim list, two where two fit their title, writer and date,
    /// else one.
    pub(super) fn columns(&self, wide: usize) -> usize {
        if !self.slim() {
            wide
        } else if self.get() >= tokens().size.list_slim_pair {
            2
        } else {
            1
        }
    }
}

/// Records the width it is drawn at into `width`, and on the next frame
/// when it changed redraws `owner`.
pub(super) fn measure<V: 'static>(width: &Width, owner: &Entity<V>) -> impl IntoElement {
    measure_then(width, owner, |_| {})
}

/// [`measure`], calling `resized` on `owner` before it is redrawn.
pub(super) fn measure_then<V: 'static>(
    width: &Width,
    owner: &Entity<V>,
    resized: impl FnOnce(&mut V) + 'static,
) -> impl IntoElement {
    let measured = width.0.clone();
    let owner = owner.downgrade();
    canvas(
        move |bounds, window, _| {
            let width = f32::from(bounds.size.width);
            if (measured.get() - width).abs() >= 1.0 {
                measured.set(width);
                // A view notified while the window draws gets no frame of
                // its own: ask for the next one.
                let owner = owner.clone();
                window.on_next_frame(move |_, cx| {
                    if let Some(owner) = owner.upgrade() {
                        owner.update(cx, |view, cx| {
                            resized(view);
                            cx.notify();
                        });
                    }
                });
            }
        },
        |_, _, _, _| {},
    )
    // Without a place it would begin after the list's padding, and reach over
    // its end by as much, which is then there to scroll to.
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Keeps what the keyboard moved to in sight: the list's page scrolls just
/// enough to show the keyboard's item or the search, once per move.
#[derive(Clone, Default)]
pub(super) struct Reveal {
    scroll: ScrollHandle,
    pending: Rc<Cell<Option<Target>>>,
    /// How a [`Long`] page stood when last drawn, and how far down it the
    /// top of what was in sight was.
    stood: Rc<std::cell::RefCell<Option<(Stand, f64)>>>,
}

/// What a [`Reveal`] brings into sight.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Item,
    Search,
    Opened,
}

impl Reveal {
    /// Show the keyboard's item the next time it is drawn.
    pub(super) fn request(&self) {
        self.pending.set(Some(Target::Item));
    }

    /// The scroll its list tracks.
    pub(super) fn handle(&self) -> &ScrollHandle {
        &self.scroll
    }

    /// Back to the top, for another page of the list. A [`Long`] page keeps no
    /// place from before.
    pub(super) fn to_top(&self) {
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.stood.take();
    }

    /// Show what was just opened whole, or from its top, the next time it is
    /// drawn.
    pub(super) fn request_opened(&self) {
        self.pending.set(Some(Target::Opened));
    }

    /// Put inside what was just opened.
    pub(super) fn mark_opened(&self) -> impl IntoElement {
        self.marker(Target::Opened)
    }

    /// Show the search the next time it is drawn.
    pub(super) fn request_search(&self) {
        self.pending.set(Some(Target::Search));
    }

    /// Put inside the item that has the keyboard.
    pub(super) fn mark(&self) -> impl IntoElement {
        self.marker(Target::Item)
    }

    fn marker(&self, target: Target) -> impl IntoElement {
        let (scroll, pending) = (self.scroll.clone(), self.pending.clone());
        canvas(
            move |bounds, window, _| {
                if pending.get() != Some(target) {
                    return;
                }
                pending.set(None);
                let view = scroll.bounds();
                let margin = px(tokens().space.s12);
                let mut offset = scroll.offset();
                let above = view.top() - (bounds.top() - margin);
                let below = bounds.bottom() + margin - view.bottom();
                if above > px(0.) {
                    offset.y += above;
                } else if below > px(0.) && target == Target::Opened {
                    // Taller than the list, it starts at the top.
                    offset.y -= below.min(-above);
                } else if below > px(0.) {
                    offset.y -= below;
                } else {
                    return;
                }
                offset.y = offset.y.min(px(0.)).max(-scroll.max_offset().y);
                scroll.set_offset(offset);
                window.on_next_frame(|window, _| window.refresh());
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }
}

// ---------------------------------------------------------------- the frame

/// The list under its bar: `side`, its column, when the pane is wide enough,
/// beside `main`; measured into `width`. Widened, `list` loses a choices
/// menu.
pub(super) fn body<V: 'static>(
    width: &Width,
    owner: &Entity<V>,
    list: fn(&mut V) -> &mut Filter,
    side: Option<Div>,
    main: impl IntoElement,
) -> Div {
    let measured = width.clone();
    let resized = move |view: &mut V| {
        if !measured.slim() {
            list(view).widen();
        }
    };
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .flex()
        .child(measure_then(width, owner, resized))
        .children(side)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .child(main),
        )
}

/// The column at the list's left: its search, then `choices` under it,
/// scrolling on their own.
pub(super) fn side(search: Div, choices: Vec<AnyElement>) -> Div {
    let t = tokens();
    div()
        .flex_shrink_0()
        .w(px(t.size.list_side))
        .flex()
        .flex_col()
        .border_r(px(t.size.hairline))
        .border_color(ui::rule())
        .child(
            div()
                .flex_shrink_0()
                .pt(px(t.space.s12))
                .px(px(t.space.s12))
                .pb(px(t.space.s4))
                .child(search),
        )
        .child(
            div()
                .id("list-side")
                .flex_1()
                .min_h_0()
                .scrolls_y()
                .px(px(t.space.s12))
                .pt(px(t.space.s4))
                .pb(px(t.space.s20))
                .flex()
                .flex_col()
                .children(choices),
        )
}

/// In a slim list, its search in the bar, before the button that opens
/// the choices.
pub(super) fn slim_find(search: Div) -> Div {
    let t = tokens();
    div()
        .flex_shrink(1.)
        .w(px(t.size.list_slim_search))
        .min_w(px(t.size.list_slim_search / 2.0))
        .child(search)
}

/// The list's search field, with its hint while empty.
pub(super) fn find(
    field: &Entity<NameField>,
    hint: &'static str,
    focused: bool,
    cx: &gpui::App,
) -> Div {
    let (t, c) = (tokens(), colors());
    ui::field_frame(focused)
        .w_full()
        .child(icon("search", t.size.icon - 1.0, c.muted))
        .child(super::connections::hinted(field, hint, cx))
}

/// The search field of a list that keeps it in its own head, such as
/// Responses, with its hint while empty.
pub(super) fn search(
    field: &Entity<NameField>,
    hint: &'static str,
    focused: bool,
    reveal: &Reveal,
    cx: &gpui::App,
) -> Div {
    let (t, c) = (tokens(), colors());
    ui::field_frame(focused)
        .relative()
        .child(reveal.marker(Target::Search))
        .flex_shrink(1.)
        .w(px(t.size.list_search))
        .min_w(px(t.size.list_search / 2.0))
        .h(px(t.size.list_head - t.space.s6))
        .child(icon("search", t.size.icon - 1.0, c.muted))
        .child(super::connections::hinted(field, hint, cx))
}

/// A shelf or writer in the list's column, led by `glyph`.
pub(super) fn choice(
    id: impl Into<SharedString>,
    glyph: Option<&str>,
    label: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let tint = if selected { c.text } else { c.muted };
    ui::nav_row(id, selected)
        .gap(px(t.space.s8))
        .text_color(if selected { c.text } else { c.text_2 })
        .when(selected, |el| el.font_weight(t.text.row_selected.weight()))
        .children(glyph.map(|glyph| icon(glyph, t.size.icon, tint)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .child(label.into()),
        )
}

/// A writer in the list's column, with when they last wrote.
pub(super) fn writer(
    id: impl Into<SharedString>,
    agent: &Agent,
    at: f64,
    today: NaiveDate,
    selected: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    choice(id, None, agent.name.clone(), selected).child(
        text(
            div()
                .flex_shrink_0()
                .font_family(t.font.mono.clone())
                .font_weight(t.text.meta.weight())
                .text_color(c.muted),
            &t.text.meta,
        )
        .child(stamp(at, today)),
    )
}

/// A label over a part of the list's column.
pub(super) fn side_label(label: &'static str) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .h(px(t.size.row))
            .mt(px(t.space.s10))
            .pt(px(t.space.s8))
            .px(px(t.space.s10))
            .text_color(c.muted),
        &t.text.label,
    )
    .child(label.to_uppercase())
}

/// The button of a slim list that opens its shelves and writers, saying
/// which is chosen; `choices` while it is open.
pub(super) fn choices_button<V: 'static>(
    id: &'static str,
    label: impl Into<SharedString>,
    filter: &Filter,
    choices: Vec<AnyElement>,
    list: fn(&mut V) -> &mut Filter,
    cx: &mut Context<V>,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let mut button = text(
        div()
            .id(id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.chip + t.space.s6))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .border(px(t.size.hairline))
            .border_color(ui::rule_strong())
            .cursor_pointer()
            .whitespace_nowrap()
            .text_color(c.text)
            .hover(|el| el.bg(colors().hover)),
        &t.text.status,
    )
    .child(label.into())
    .child(icon("chevron-down", t.size.icon - 2.0, c.muted))
    .debug_selector(move || id.into())
    .on_click(cx.listener(move |view, _, _, cx| {
        list(view).toggle(Menu::Choices);
        cx.notify();
    }));
    if filter.menu == Some(Menu::Choices) {
        let menu = ui::menu()
            .absolute()
            .top(px(t.size.chip + t.space.s10))
            .right_0()
            .id(SharedString::from(format!("{id}-menu")))
            .occlude()
            .max_h(px(t.size.list_menu))
            .scrolls_y()
            .on_mouse_down_out(cx.listener(move |view, _, _, cx| {
                list(view).close();
                cx.notify();
            }))
            // A choice closes the menu; its press goes no further, or the
            // button under the menu would open it again.
            .on_click(|_, _, cx| cx.stop_propagation())
            .children(choices);
        button = button
            .relative()
            .child(gpui::deferred(menu).with_priority(1));
    }
    button
}

/// The button in the bar that orders the list, and its menu while open;
/// `rows` offers the order by a sheet's rows.
pub(super) fn sort_button<V: 'static>(
    id: &'static str,
    filter: &Filter,
    rows: bool,
    list: fn(&mut V) -> &mut Filter,
    cx: &mut Context<V>,
) -> Stateful<Div> {
    let (sort, reversed) = filter.sort;
    let orders = [Sort::Newest, Sort::Title, Sort::Writer]
        .into_iter()
        .chain(rows.then_some(Sort::Rows))
        .map(|each| (each, each == sort && reversed))
        .collect();
    order_button(id, filter, orders, list, cx, move |view, (sort, _), _| {
        list(view).order_by(sort)
    })
}

/// [`sort_button`] offering `orders`, each a sort and whether against its
/// first direction; `pick` takes the one chosen.
pub(super) fn order_button<V: 'static>(
    id: &'static str,
    filter: &Filter,
    orders: Vec<(Sort, bool)>,
    list: fn(&mut V) -> &mut Filter,
    cx: &mut Context<V>,
    pick: impl Fn(&mut V, (Sort, bool), &mut Context<V>) + Clone + 'static,
) -> Stateful<Div> {
    let t = tokens();
    let label = filter.sort.0.label(filter.sort.1);
    let mut button = ui::icon_button(id, "arrow-up-down")
        .debug_selector(move || id.into())
        .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(label)).into())
        .on_click(cx.listener(move |view, _, _, cx| {
            list(view).toggle(Menu::Sort);
            cx.notify();
        }));
    if filter.menu == Some(Menu::Sort) {
        let mut menu = ui::menu()
            .absolute()
            .top(px(t.size.icon_button + t.space.s4))
            .right_0()
            .id(SharedString::from(format!("{id}-menu")))
            .occlude()
            .on_mouse_down_out(cx.listener(move |view, _, _, cx| {
                list(view).close();
                cx.notify();
            }));
        for order in orders {
            let (sort, reversed) = order;
            let pick = pick.clone();
            menu = menu.child(
                ui::menu_item(
                    SharedString::from(if reversed {
                        format!("{id}-{sort:?}-reversed")
                    } else {
                        format!("{id}-{sort:?}")
                    }),
                    (filter.sort == order).then(|| ui::tick(t.size.icon)),
                    sort.label(reversed),
                    None,
                )
                .debug_selector(move || sort.label(reversed).into())
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    pick(view, order, cx);
                    cx.notify();
                })),
            );
        }
        button = button
            .relative()
            .child(gpui::deferred(menu).with_priority(1));
    }
    button
}

/// A list's scrolling page, with the board's margins; narrower in a slim
/// list.
pub(super) fn page(
    id: &'static str,
    reveal: &Reveal,
    slim: bool,
) -> crate::desktop::components::Scrolls {
    let t = tokens();
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .scrolls_y()
        .track_scroll(&reveal.scroll)
        .pl(px(if slim { t.space.s18 } else { t.space.s24 }))
        .pr(px(if slim { t.space.s18 } else { t.space.s28 }))
        .pb(px(t.space.s24 + t.space.s16))
        .flex()
        .flex_col()
}

/// A heading over cards or rows: "Pinned", or a day's group. Without a
/// label it keeps the room.
pub(super) fn head(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .h(px(t.size.list_group))
            .flex()
            .items_end()
            .pl(px(t.space.s2))
            .pb(px(t.space.s6))
            .text_color(c.muted),
        &t.text.status,
    )
    .child(label.into())
}

/// How much smaller a card on its side, in a slim list, shows its page or
/// its rows, as the boards do.
pub(super) const SLIM_SCALE: f32 = 0.43;

/// The pinned cards on a grid of `wide` columns, or two or one in a slim list,
/// each card the same width, so a lone card never stretches across the row.
pub(super) fn grid(width: &Width, wide: usize, cards: Vec<AnyElement>) -> Div {
    let t = tokens();
    let columns = width.columns(wide);
    let mut grid = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(t.space.s14))
        .pb(px(t.space.s8));
    let mut cards = cards.into_iter().peekable();
    while cards.peek().is_some() {
        let mut row = div().flex().gap(px(t.space.s14));
        for _ in 0..columns {
            row = row.child(
                div().flex_1().min_w_0().flex().children(
                    cards
                        .next()
                        .map(|card| div().flex_1().min_w_0().child(card)),
                ),
            );
        }
        grid = grid.child(row);
    }
    grid
}

// ------------------------------------------------------------- a long page

/// How many cards stand under each heading of a [`Long`] page, none of them
/// empty, with what is needed to find a card among any number at once.
#[derive(Debug, Default)]
pub(super) struct Groups {
    /// How many cards stand before each group, then how many there are.
    cards: Vec<usize>,
    /// The same of lines, at the number of columns they were counted for.
    lines: std::cell::RefCell<(usize, Rc<[usize]>)>,
}

impl Groups {
    pub(super) fn new(cards: impl IntoIterator<Item = usize>) -> Self {
        let mut before = vec![0];
        before.extend(cards.into_iter().scan(0, |sum, cards| {
            *sum += cards;
            Some(*sum)
        }));
        Self {
            cards: before,
            lines: Default::default(),
        }
    }

    fn count(&self) -> usize {
        self.cards.len().saturating_sub(1)
    }

    /// How many lines stand before each group, then how many there are.
    fn lines(&self, columns: usize) -> Rc<[usize]> {
        let mut kept = self.lines.borrow_mut();
        if kept.0 != columns {
            let mut sum = 0;
            let after = self.cards.windows(2).map(|pair| {
                sum += (pair[1] - pair[0]).div_ceil(columns);
                sum
            });
            *kept = (columns, std::iter::once(0).chain(after).collect());
        }
        kept.1.clone()
    }

    /// Whether these are the groups of `old`, with or without more cards at
    /// their end.
    fn continues(&self, old: &Self) -> bool {
        let last = old.count();
        self.cards.starts_with(&old.cards[..last]) && self.cards.get(last) >= old.cards.get(last)
    }

    /// The group the card at `place` stands in.
    fn of(&self, place: usize) -> usize {
        self.cards.partition_point(|&before| before <= place) - 1
    }
}

/// Where the headings and cards of a page of cards stand at one width. Every
/// height is known without building anything, so a page of any length knows
/// its own height and what is in sight. In `f64`, so the last of a very long
/// page stands as exactly as the first.
#[derive(Clone, Debug)]
struct Stand {
    groups: Rc<Groups>,
    lines: Rc<[usize]>,
    columns: usize,
    /// A card's width and height.
    card: (f64, f64),
    /// Between two cards, either way.
    gap: f64,
    /// A heading's height.
    head: f64,
    /// The room under a group's last cards.
    foot: f64,
}

/// A part of a [`Long`] page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Piece {
    /// The heading of the group at this place.
    Head(usize),
    /// The card at this place among all of them.
    Card(usize),
}

impl Stand {
    fn new(groups: Rc<Groups>, columns: usize, height: fn(f32) -> f32, width: f32) -> Self {
        let t = tokens();
        let columns = columns.max(1);
        let gaps = t.space.s14 * (columns - 1) as f32;
        let card = ((width - gaps) / columns as f32).max(0.0);
        Self {
            lines: groups.lines(columns),
            groups,
            columns,
            card: (card.into(), height(card).into()),
            gap: t.space.s14.into(),
            head: t.size.list_group.into(),
            foot: t.space.s8.into(),
        }
    }

    /// Where the group at `place` starts; one past the last, where the page
    /// ends.
    fn top(&self, place: usize) -> f64 {
        let around = self.head - self.gap + self.foot;
        self.lines[place] as f64 * (self.card.1 + self.gap) + place as f64 * around
    }

    fn height(&self) -> f64 {
        self.top(self.groups.count())
    }

    /// Where the card at `place` stands: its left and top edge.
    fn card(&self, place: usize) -> (f64, f64) {
        let group = self.groups.of(place);
        let within = place - self.groups.cards[group];
        let (across, down) = (within % self.columns, within / self.columns);
        (
            across as f64 * (self.card.0 + self.gap),
            self.top(group) + self.head + down as f64 * (self.card.1 + self.gap),
        )
    }

    /// The first group that ends past `top`; one past the last when none does.
    fn group_past(&self, top: f64) -> usize {
        let (mut low, mut high) = (0, self.groups.count());
        while low < high {
            let middle = low + (high - low) / 2;
            if self.top(middle + 1) > top {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        low
    }

    /// How far down this page is what stood `top` down it as `old`, at
    /// another width or number of columns: the first card in sight stays
    /// there, with as much of it scrolled past. More cards may have come at
    /// the end meanwhile.
    fn same_place(&self, old: &Self, top: f64) -> f64 {
        let group = old.group_past(top);
        if top <= 0.0 || group >= old.groups.count() || !self.groups.continues(&old.groups) {
            return top;
        }
        let (first, end) = (old.groups.cards[group], old.groups.cards[group + 1]);
        let under = old.top(group) + old.head;
        let line = ((top - under + old.gap) / (old.card.1 + old.gap))
            .floor()
            .max(0.0) as usize;
        let card = (first + line * old.columns).min(end - 1);
        let past = top - old.card(card).1;
        // A heading or a gap above the card is as high at any width.
        let part = if past > 0.0 {
            self.card.1 / old.card.1
        } else {
            1.0
        };
        self.card(card).1 + past * part
    }

    /// What lies between `top` and `bottom`, each with the left and top edge
    /// it stands at.
    fn between(&self, top: f64, bottom: f64) -> Vec<(Piece, f64, f64)> {
        let mut found = Vec::new();
        let line = self.card.1 + self.gap;
        for place in self.group_past(top)..self.groups.count() {
            let start = self.top(place);
            if start >= bottom {
                break;
            }
            let under = start + self.head;
            if under > top {
                found.push((Piece::Head(place), 0.0, start));
            }
            let (first, end) = (self.groups.cards[place], self.groups.cards[place + 1]);
            let from = ((top - under + self.gap) / line).floor().max(0.0) as usize;
            let to = ((bottom - under) / line).ceil().max(0.0) as usize;
            for card in first + from * self.columns..end.min(first + to * self.columns) {
                let (left, down) = self.card(card);
                found.push((Piece::Card(card), left, down));
            }
        }
        found
    }
}

/// The card a line below `at`, or above it when `up`, in groups standing
/// `columns` wide: under or over it, or the nearest to that a shorter line
/// has. At either end it stays.
pub(super) fn step_line(groups: &Groups, columns: usize, at: usize, up: bool) -> usize {
    let columns = columns.max(1);
    let place = groups.of(at);
    let (first, end) = (groups.cards[place], groups.cards[place + 1]);
    let across = (at - first) % columns;
    if up {
        if at - first >= columns {
            at - columns
        } else if place > 0 {
            let over = groups.cards[place - 1];
            let last = first - 1;
            (over + (last - over) / columns * columns + across).min(last)
        } else {
            at
        }
    } else if (at - first) / columns < (end - 1 - first) / columns {
        (at + columns).min(end - 1)
    } else if place + 1 < groups.count() {
        (end + across).min(groups.cards[place + 2] - 1)
    } else {
        at
    }
}

/// Where a [`Piece`] is built.
#[derive(Clone, Copy, Debug)]
pub(super) struct Spot {
    /// How wide it is, in points.
    pub width: f32,
    /// Whether it is in or near sight. The keyboard's card elsewhere is
    /// built only to be scrolled to: it should read nothing.
    pub near: bool,
}

/// Builds a [`Piece`].
type Build = dyn Fn((Piece, Spot), &mut gpui::Window, &mut gpui::App) -> AnyElement;

/// A page of cards of any number, each group under its heading: it takes the
/// room of them all and builds only what is in or near sight. It lies in a
/// [`page`], which scrolls it as it does any list.
pub(super) struct Long {
    reveal: Reveal,
    groups: Rc<Groups>,
    columns: usize,
    height: fn(f32) -> f32,
    reach: f32,
    also: Option<usize>,
    build: Box<Build>,
}

/// A [`Long`] page of `groups` standing `columns` wide; `height` is a card's
/// at its width. It builds what is in sight, then `reach` times that above and
/// below, and the card at `also`, which the keyboard is on, so that
/// [`Reveal::mark`] in it can bring it into sight. Through a change of width or
/// columns the first card in sight stays. `reveal` is its [`page`]'s.
pub(super) fn long(
    reveal: &Reveal,
    groups: Rc<Groups>,
    columns: usize,
    height: fn(f32) -> f32,
    reach: f32,
    also: Option<usize>,
    build: impl Fn((Piece, Spot), &mut gpui::Window, &mut gpui::App) -> AnyElement + 'static,
) -> Long {
    Long {
        reveal: reveal.clone(),
        groups,
        columns,
        height,
        reach,
        also,
        build: Box::new(build),
    }
}

impl IntoElement for Long {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl gpui::Element for Long {
    type RequestLayoutState = ();
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut gpui::Window,
        _: &mut gpui::App,
    ) -> (gpui::LayoutId, ()) {
        let (groups, columns, height) = (self.groups.clone(), self.columns, self.height);
        let style = gpui::Style {
            size: gpui::size(relative(1.).into(), gpui::Length::Auto),
            flex_shrink: 0.,
            ..Default::default()
        };
        let layout = window.request_measured_layout(style, move |known, room, _, _| {
            let width = known.width.unwrap_or(match room.width {
                gpui::AvailableSpace::Definite(width) => width,
                _ => px(0.),
            });
            let stand = Stand::new(groups.clone(), columns, height, width.into());
            gpui::size(width, px(stand.height() as f32))
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        _: &mut (),
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Vec<AnyElement> {
        let width = f32::from(bounds.size.width);
        let stand = Stand::new(self.groups.clone(), self.columns, self.height, width);
        let sight = window.content_mask().bounds;
        let mut start = f64::from(f32::from(bounds.top()));
        let sight_top = f64::from(f32::from(sight.top()));
        let before = self.reveal.stood.take();
        if let Some((old, top)) = before
            && (old.card, old.columns) != (stand.card, stand.columns)
        {
            // This frame is already drawn there: the page has moved its
            // children by the old offset, and `start` makes up for it.
            let scroll = &self.reveal.scroll;
            let offset = scroll.offset();
            let moved = start - sight_top + stand.same_place(&old, top);
            let to = (offset.y - px(moved as f32))
                .min(px(0.))
                .max(-scroll.max_offset().y);
            start += f64::from(f32::from(to - offset.y));
            scroll.set_offset(gpui::point(offset.x, to));
        }
        let near = f64::from(f32::from(sight.size.height) * self.reach);
        let top = sight_top - start;
        let bottom = f64::from(f32::from(sight.bottom())) - start;
        // What is in sight comes first: so does what it reads.
        let mut pieces = stand.between(top, bottom);
        let seen: std::collections::HashSet<Piece> =
            pieces.iter().map(|&(piece, _, _)| piece).collect();
        let around = stand.between(top - near, bottom + near);
        pieces.extend(
            around
                .into_iter()
                .filter(|(piece, _, _)| !seen.contains(piece)),
        );
        if let Some(also) = self.also
            && !pieces
                .iter()
                .any(|&(piece, _, _)| piece == Piece::Card(also))
        {
            let (left, down) = stand.card(also);
            pieces.push((Piece::Card(also), left, down));
        }
        *self.reveal.stood.borrow_mut() = Some((stand.clone(), top));
        pieces
            .into_iter()
            .map(|(piece, left, down)| {
                let (wide, tall) = match piece {
                    Piece::Head(_) => (width, stand.head as f32),
                    Piece::Card(_) => (stand.card.0 as f32, stand.card.1 as f32),
                };
                let spot = Spot {
                    width: wide,
                    near: down < bottom + near && down + f64::from(tall) > top - near,
                };
                let mut built = (self.build)((piece, spot), window, cx);
                let room = gpui::size(px(wide), px(tall)).map(gpui::AvailableSpace::Definite);
                built.layout_as_root(room, window, cx);
                let origin =
                    gpui::point(bounds.left() + px(left as f32), px((start + down) as f32));
                built.prepaint_at(origin, window, cx);
                built
            })
            .collect()
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<gpui::Pixels>,
        _: &mut (),
        built: &mut Vec<AnyElement>,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) {
        for piece in built {
            piece.paint(window, cx);
        }
    }
}

/// The card holding a group's rows.
pub(super) fn rows(rows: Vec<AnyElement>) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .rounded(px(t.radius.popover))
        .border(px(t.size.hairline))
        .border_color(ui::rule())
        .bg(c.raised)
        .overflow_hidden()
        .children(rows)
}

/// A row's frame: a rule above it unless `first`, and a ground while the
/// pointer is on it or it has the keyboard.
pub(super) fn row(id: impl Into<SharedString>, focused: bool, first: bool) -> Stateful<Div> {
    let t = tokens();
    let id: SharedString = id.into();
    text(
        div()
            .id(id.clone())
            .group(id)
            .relative()
            .flex()
            .items_center()
            .gap(px(t.space.s10))
            .h(px(t.size.list_row))
            .pl(px(t.space.s16))
            .pr(px(t.space.s14))
            .whitespace_nowrap()
            .when(!first, |el| {
                el.border_t(px(t.size.hairline)).border_color(ui::rule())
            })
            .cursor_pointer()
            .when(focused, |el| el.bg(lit()))
            .hover(|el| el.bg(lit())),
        &t.text.row,
    )
}

/// The ground of a row, or a card, under the pointer or the keyboard.
fn lit() -> gpui::Rgba {
    colors().raised_hover
}

/// A card title's line height, as the boards set it: lower than text's own,
/// so two lines leave the footer its room.
pub(super) const TITLE_LEADING: f32 = 1.4;

/// The ground of a document card's cover, where its page is pictured: the
/// page's, a step off the card's.
pub(super) fn page_ground() -> gpui::Rgba {
    let c = colors();
    if crate::desktop::design::is_light() {
        c.surface
    } else {
        c.selected
    }
}

/// The title of a row's line, selectable in `view`.
pub(super) fn line_title<V: Selectable>(view: &V, entry: &Entry, cx: &Context<V>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    div()
        .min_w_0()
        .overflow_hidden()
        .text_ellipsis()
        .max_w(relative(0.74))
        .text_color(c.text)
        .when(entry.tag.is_some() || entry.active, |el| {
            el.font_weight(t.text.row_selected.weight())
        })
        .child(row_text(view, &entry.title, cx))
        .into_any_element()
}

/// What follows a row's title: its tag, what it is about, its writer unless
/// `writer` is off, and when it changed.
pub(super) fn line_tail<V: Selectable>(
    view: &V,
    entry: &Entry,
    today: NaiveDate,
    writer: bool,
    cx: &Context<V>,
) -> Vec<AnyElement> {
    let (t, c) = (tokens(), colors());
    let cut = || div().min_w_0().overflow_hidden().text_ellipsis();
    let mut tail: Vec<AnyElement> = entry
        .tag
        .map(|label| tag(label).into_any_element())
        .into_iter()
        .collect();
    tail.push(
        cut()
            .flex_1()
            .text_color(c.muted)
            .children(entry.line.as_deref().map(|line| row_text(view, line, cx)))
            .into_any_element(),
    );
    if writer {
        tail.push(
            cut()
                .flex_shrink_0()
                .w(px(t.size.list_who))
                .pl(px(t.space.s12))
                .text_color(c.text_2)
                .child(row_text(view, &entry.who, cx))
                .into_any_element(),
        );
    }
    tail.push(
        div()
            .flex_shrink_0()
            .w(px(t.size.list_when))
            .flex()
            .justify_end()
            .child(time(entry, today))
            .into_any_element(),
    );
    tail
}

/// A row's line: its title and tag, what it is about, its writer unless
/// `writer` is off, and when it changed. Its words can be selected in
/// `view`; a press that only clicks still reaches the row.
pub(super) fn line<V: Selectable>(
    view: &V,
    entry: &Entry,
    today: NaiveDate,
    writer: bool,
    cx: &Context<V>,
) -> Vec<AnyElement> {
    let mut line = vec![line_title(view, entry, cx)];
    line.extend(line_tail(view, entry, today, writer, cx));
    line
}

/// When an item changed, with the exact time, its detail and what it is
/// about in a tip: a card shows no line of what it is about.
pub(super) fn time(entry: &Entry, today: NaiveDate) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let when = [exact(entry.at), entry.detail.clone()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let tip = SharedString::from(
        [Some(when), entry.line.clone()]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
    );
    text(
        div()
            .id(SharedString::from(format!("list-when-{}", entry.key)))
            .flex_shrink_0()
            .font_family(t.font.mono.clone())
            .text_color(c.muted),
        &t.text.meta,
    )
    .when(!tip.is_empty(), |el| {
        el.tooltip(move |_, cx| {
            cx.new(|_| ui::Tip::new(tip.clone()).max_width(tokens().size.list_tip))
                .into()
        })
    })
    .child(stamp(entry.at, today))
}

/// A card's last line: who, which can be selected in `view`, the tag
/// unless the card shows it by its title, and when.
pub(super) fn footer<V: Selectable>(
    view: &V,
    entry: &Entry,
    today: NaiveDate,
    tagged: bool,
    cx: &Context<V>,
) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .whitespace_nowrap()
            .text_color(c.muted),
        &t.text.status,
    )
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .child(row_text(view, &entry.who, cx)),
    )
    .children(entry.tag.filter(|_| tagged).map(tag))
    .child(time(entry, today).ml_auto())
}

/// A card's frame.
pub(super) fn card(id: impl Into<SharedString>, focused: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let id: SharedString = id.into();
    div()
        .id(id.clone())
        .group(id)
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .rounded(px(t.radius.card))
        .bg(if focused { lit() } else { c.raised })
        .border(px(t.size.hairline))
        .border_color(if focused {
            ui::rule_strong()
        } else {
            ui::card_edge(c, crate::desktop::design::is_light())
        })
        .hover(|el| el.bg(lit()).border_color(ui::rule_strong()))
        .cursor_pointer()
        .overflow_hidden()
}

/// A card's or row's actions over its top right corner, on a menu's ground:
/// hidden, and taking no room, until it is hovered or has the keyboard.
pub(super) fn overlay(
    group: SharedString,
    focused: bool,
    actions: Vec<Stateful<Div>>,
    card: bool,
) -> Div {
    let t = tokens();
    let lifted = with_lifted(colors);
    div()
        .absolute()
        .top(px(if card { t.space.s8 } else { t.space.s4 }))
        .right(px(t.space.s8))
        .flex()
        .gap(px(t.space.s2))
        .p(px(t.space.s2))
        .rounded(px(t.radius.row))
        .bg(lifted.surface)
        .border(px(t.size.hairline))
        .border_color(lifted.line)
        .when(!focused, |el| {
            el.invisible().group_hover(group, |style| style.visible())
        })
        .children(actions)
}

/// "new" or "updated" on an item not opened since: a small accent tint,
/// squarer than a pill so it reads as a mark on the title and not a button.
pub(super) fn tag(label: &'static str) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .h(px(t.size.chip - t.space.s4))
            .px(px(t.space.s6))
            .rounded(px(t.radius.key))
            .bg(c.accent_soft)
            .text_color(c.accent_text)
            .whitespace_nowrap(),
        &t.text.meta,
    )
    .font_weight(t.text.row_selected.weight())
    .child(label)
}

/// An author's one-line text as one line: its whitespace collapsed, and
/// none when it is blank.
pub(super) fn one_line(text: Option<&str>) -> Option<String> {
    let line = text?.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then_some(line)
}

/// A small icon button that a press on does not reach the card or row
/// under it.
pub(super) fn action(
    id: impl Into<SharedString>,
    name: &str,
    label: &'static str,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex_shrink_0()
        .size(px(t.size.icon_button))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.radius.icon_button))
        .cursor_pointer()
        // On the overlay, which has a menu's ground.
        .hover(|el| el.bg(with_lifted(colors).hover))
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(label)).into())
        .child(icon(name, t.size.icon - 1.0, c.text_2))
}

/// Pin, or Unpin when `pinned`, for the `kind` item `id` shown in `place`.
pub(super) fn pin_action(kind: &str, place: &str, id: &str, pinned: bool) -> Stateful<Div> {
    if pinned {
        action(
            SharedString::from(format!("{kind}-{place}-unpin-{id}")),
            "pin-off",
            "Unpin",
        )
    } else {
        action(
            SharedString::from(format!("{kind}-{place}-pin-{id}")),
            "pin",
            "Pin",
        )
    }
}

/// Restore, on an archived item.
pub(super) fn restore_action(kind: &str, place: &str, id: &str) -> Stateful<Div> {
    action(
        SharedString::from(format!("{kind}-{place}-restore-{id}")),
        "archive-restore",
        "Restore",
    )
}

/// The line a list shows when it shows nothing.
pub(super) fn nothing(line: &'static str) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .pt(px(t.size.list_empty))
            .px(px(t.space.s24))
            .flex()
            .justify_center()
            .text_color(c.muted),
        &t.text.row,
    )
    .child(line)
}

/// An empty state: a title and one line.
pub(super) fn empty(title: impl Into<SharedString>, line: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(t.space.s6))
        .py(px(t.space.s24 * 2.0))
        .px(px(t.space.s16))
        .text_center()
        .child(text(div().text_color(c.text), &t.text.empty_title).child(title.into()))
        .child(
            text(
                div().max_w(px(t.size.empty_width)).text_color(c.muted),
                &t.text.row,
            )
            .child(line.into()),
        )
}

/// A list's scrolling page with `note` kept over its bottom edge, where
/// it stays in sight however far the list is scrolled.
pub(super) fn over_bottom(page: impl IntoElement, note: Option<Stateful<Div>>) -> Div {
    let t = tokens();
    div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .relative()
        .child(page)
        .children(note.map(|note| {
            div()
                .absolute()
                .bottom(px(t.space.s12))
                .left_0()
                .right_0()
                .px(px(t.space.s20))
                .flex()
                .justify_center()
                .child(note)
        }))
}

/// The note after an archive, with Undo.
pub(super) fn archived_note(title: &str, undo: Stateful<Div>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id("list-archived-note")
            // A press on the note never reaches the row under it.
            .occlude()
            .w_full()
            .max_w(px(t.size.list_note))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .py(px(t.space.s8))
            .pl(px(t.space.s12))
            .pr(px(t.space.s8))
            .rounded(px(t.radius.slot))
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(ui::rule_strong())
            .shadow(vec![gpui::BoxShadow {
                color: c.shadow.into(),
                offset: gpui::point(px(0.), px(t.space.s8)),
                blur_radius: px(t.space.s24),
                spread_radius: px(0.),
                inset: false,
            }]),
        &t.text.row,
    )
    .child(icon("archive", t.size.icon, c.text_2))
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .text_color(c.text)
            .child(format!("Archived “{title}”")),
    )
    .child(
        undo.flex()
            .items_center()
            .h(px(t.size.icon_button + t.space.s2))
            .px(px(t.space.s10))
            .rounded(px(t.radius.icon_button))
            .cursor_pointer()
            .text_color(c.accent_text)
            .font_weight(t.text.workspace.weight())
            .hover(|el| el.bg(colors().selected))
            .child("Undo"),
    )
}

/// A question over the list, with its two buttons: the one before a
/// workbook is archived.
pub(super) fn question(
    title: impl Into<SharedString>,
    body: &'static str,
    cancel: Stateful<Div>,
    confirm: Stateful<Div>,
) -> crate::desktop::components::Scrolls {
    let (t, c) = (tokens(), colors());
    // Over the whole list, so nothing behind the question takes a click
    // while it is open.
    div()
        .id("list-question-cover")
        .occlude()
        .absolute()
        .inset_0()
        // In a short pane the question scrolls, so its buttons stay
        // reachable.
        .scrolls_y()
        .pt(px(t.space.s24))
        .pb(px(t.space.s24))
        .px(px(t.space.s16))
        .flex()
        .items_start()
        .justify_center()
        .child(
            div()
                .id("list-question")
                .occlude()
                .w_full()
                .max_w(px(t.size.list_dialog))
                .flex()
                .flex_col()
                .gap(px(t.space.s10))
                .p(px(t.space.s16))
                .rounded(px(t.radius.popover))
                .bg(c.field)
                .border(px(t.size.hairline))
                .border_color(ui::rule_strong())
                .shadow(ui::popover_shadow())
                .child(text(div().text_color(c.text), &t.text.empty_title).child(title.into()))
                .child(text(div().text_color(c.text_2), &t.text.row).child(body))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(t.space.s8))
                        .pt(px(t.space.s2))
                        .child(cancel)
                        .child(confirm),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A list that scrolls, 400 wide and tall, with little in it.
    #[derive(Default)]
    struct Padded {
        width: Width,
        scroll: gpui::ScrollHandle,
    }

    impl Render for Padded {
        fn render(&mut self, _: &mut gpui::Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("padded")
                .relative()
                .w(px(400.))
                .h(px(400.))
                .px(px(24.))
                .pt(px(14.))
                .overflow_scroll()
                .track_scroll(&self.scroll)
                .child(measure(&self.width, &cx.entity()))
                .child(div().h(px(100.)))
        }
    }

    #[gpui::test]
    fn measuring_a_list_that_fits_gives_it_nothing_to_scroll(cx: &mut gpui::TestAppContext) {
        let (list, cx) = cx.add_window_view(|_, _| Padded::default());
        cx.run_until_parked();
        list.read_with(cx, |list, _| {
            // All of the list, its padding too.
            assert_eq!(list.width.0.get(), 400.);
            assert_eq!(list.scroll.max_offset(), gpui::Point::default());
        });
    }

    /// Cards 100 wide and 50 tall, two to a line, ten apart, under headings
    /// of 20, with 5 under a group.
    fn stand(groups: &[usize]) -> Stand {
        let groups = Rc::new(Groups::new(groups.iter().copied()));
        Stand {
            lines: groups.lines(2),
            groups,
            columns: 2,
            card: (100.0, 50.0),
            gap: 10.0,
            head: 20.0,
            foot: 5.0,
        }
    }

    #[test]
    fn a_long_page_finds_what_is_in_sight_by_its_known_heights() {
        // Two lines, then one: 135 and 75.
        let page = stand(&[3, 2]);
        assert_eq!(page.height(), 210.0);
        assert_eq!(
            page.between(0.0, 210.0),
            [
                (Piece::Head(0), 0.0, 0.0),
                (Piece::Card(0), 0.0, 20.0),
                (Piece::Card(1), 110.0, 20.0),
                (Piece::Card(2), 0.0, 80.0),
                (Piece::Head(1), 0.0, 135.0),
                (Piece::Card(3), 0.0, 155.0),
                (Piece::Card(4), 110.0, 155.0),
            ]
        );
        // The first line and its heading are above, the last group below.
        assert_eq!(page.between(71.0, 134.0), [(Piece::Card(2), 0.0, 80.0)]);
        assert!(page.between(500.0, 600.0).is_empty());
        assert_eq!(stand(&[]).height(), 0.0);
        assert!(stand(&[]).between(0.0, 100.0).is_empty());
    }

    #[test]
    fn a_long_page_finds_as_few_at_its_end_as_at_its_start() {
        let page = stand(&[2; 50_000]);
        let end = page.height();
        let last = page.between(end - 150.0, end);
        let places: Vec<Piece> = last.iter().map(|&(piece, _, _)| piece).collect();
        assert_eq!(
            places,
            [
                Piece::Head(49_998),
                Piece::Card(99_996),
                Piece::Card(99_997),
                Piece::Head(49_999),
                Piece::Card(99_998),
                Piece::Card(99_999),
            ]
        );
    }

    #[test]
    fn another_width_or_number_of_columns_keeps_the_first_card_in_sight() {
        let old = stand(&[3, 40]);
        let mut new = Stand {
            card: (60.0, 30.0),
            columns: 3,
            lines: old.groups.lines(3),
            ..old.clone()
        };
        // Half of the line that starts with card 13 is past the top.
        let top = old.card(13).1 + 25.0;
        assert_eq!(new.same_place(&old, top), new.card(13).1 + 15.0);
        // In a gap, or on a heading, it is as far above the card.
        let top = old.card(3).1 - 4.0;
        assert_eq!(new.same_place(&old, top), new.card(3).1 - 4.0);
        assert_eq!(new.same_place(&old, 0.0), 0.0);
        // A page of more cards came meanwhile, some of them of the last day.
        let top = old.card(13).1 + 25.0;
        new.groups = Rc::new(Groups::new([3, 60, 7]));
        new.lines = new.groups.lines(3);
        assert_eq!(new.same_place(&old, top), new.card(13).1 + 15.0);
        // Another list has no such card.
        for other in [vec![1], vec![3, 39, 9], vec![4, 60]] {
            new.groups = Rc::new(Groups::new(other));
            assert_eq!(new.same_place(&old, 300.0), 300.0);
        }
    }

    #[test]
    fn a_line_up_or_down_keeps_its_column_across_groups() {
        // Lines: 0 1 2 | 3 4 || 5 || 6 7 8
        let groups = Groups::new([5, 1, 3]);
        let down = |at| step_line(&groups, 3, at, false);
        let up = |at| step_line(&groups, 3, at, true);
        assert_eq!([0, 2, 4, 5, 7].map(down), [3, 4, 5, 6, 7]);
        assert_eq!([8, 6, 5, 4, 1].map(up), [5, 5, 3, 1, 1]);
    }

    #[test]
    fn a_slim_list_stands_its_cards_one_to_a_row_when_two_would_not_fit() {
        let columns = |at: f32| Width(Rc::new(Cell::new(at))).columns(4);
        assert_eq!(columns(437.0), 1);
        assert_eq!(columns(800.0), 2);
        assert_eq!(columns(1000.0), 4);
        assert_eq!(columns(0.0), 4, "not yet measured");
        let bare = |at: f32| Width(Rc::new(Cell::new(at))).bare();
        assert!(bare(300.0) && !bare(437.0) && !bare(0.0));
    }

    fn entry(key: &str, title: &str, author: &str, at: f64, pinned: bool, archived: bool) -> Entry {
        Entry {
            key: key.into(),
            title: title.into(),
            who: author.into(),
            author: author.into(),
            others: Vec::new(),
            at,
            tag: None,
            active: false,
            pinned,
            archived,
            rows: None,
            about: String::new(),
            line: None,
            detail: String::new(),
        }
    }

    /// Seconds since the epoch of a local time.
    fn at(year: i32, month: u32, day: u32, hour: u32) -> f64 {
        Zone.with_ymd_and_hms(year, month, day, hour, 0, 0)
            .single()
            .expect("an unambiguous local time")
            .timestamp() as f64
    }

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 22).unwrap()
    }

    #[test]
    fn days_group_and_stamp_as_the_list_reads_them() {
        let today = today();
        for (when, group, stamped) in [
            (at(2026, 12, 22, 9), "Today", "09:00"),
            (at(2026, 12, 21, 23), "Yesterday", "23:00"),
            (at(2026, 12, 15, 9), "Last week", "15 Dec"),
            (at(2026, 12, 3, 9), "Earlier in December", "3 Dec"),
            (at(2026, 11, 30, 9), "November", "30 Nov"),
            (at(2025, 12, 30, 9), "December 2025", "30 Dec 2025"),
            (0.0, "", ""),
        ] {
            assert_eq!(
                (day(when, today).as_str(), stamp(when, today).as_str()),
                (group, stamped)
            );
        }
        for (when, version) in [
            (at(2026, 12, 22, 4), "Today, 04:00"),
            (at(2026, 12, 21, 21), "Yesterday, 21:00"),
            (at(2026, 12, 18, 9), "18 Dec"),
        ] {
            assert_eq!(version_stamp(when, today), version);
        }
    }

    #[test]
    fn pins_take_part_in_search_writer_and_shelves() {
        let today = today();
        let mut pinned = entry(
            "p",
            "Pinned plan",
            "alice",
            at(2026, 12, 22, 8),
            true,
            false,
        );
        pinned.tag = Some("updated");
        let mut entries = vec![
            pinned,
            entry("a", "Alpha", "bob", at(2026, 12, 22, 9), false, false),
            entry("b", "Beta", "alice", at(2026, 12, 20, 9), false, false),
            entry("c", "Gone", "carol", at(2026, 12, 21, 9), true, true),
        ];
        entries[2].line = Some("a searchword here".into());
        let mut filter = Filter::default();

        // Every item: the pin as a card, the rest by day, newest first.
        let shown = show(&entries, &filter, today);
        assert_eq!(shown.pinned, vec![0]);
        assert_eq!(
            shown.groups,
            vec![("Today".into(), vec![1]), ("Last week".into(), vec![2])]
        );
        assert_eq!(shown.order().collect::<Vec<_>>(), vec![0, 1, 2]);
        assert!(shown.changed);
        assert_eq!(shown.archived, 1);
        // Writers newest first, pinned items counted, archived ones not.
        let names: Vec<&str> = shown.writers.iter().map(|(a, _)| a.id.as_str()).collect();
        assert_eq!(names, vec!["bob", "alice"]);

        // A search makes the pin an ordinary row among the matches.
        filter.query = "  PLAN ".into();
        let shown = show(&entries, &filter, today);
        assert!(shown.pinned.is_empty());
        assert_eq!(shown.order().collect::<Vec<_>>(), vec![0]);
        filter.query = "searchword".into();
        assert_eq!(
            show(&entries, &filter, today).order().collect::<Vec<_>>(),
            vec![2]
        );

        // A writer keeps its pins as cards; the shelf of new items holds the pin.
        filter.query.clear();
        filter.pick(Pick::Writer(Agent::of(&entries[0])));
        let shown = show(&entries, &filter, today);
        assert_eq!((shown.pinned.clone(), shown.order().count()), (vec![0], 2));
        filter.pick(Pick::Shelf(Shelf::Changed));
        assert_eq!(filter.agent, None);
        assert_eq!(
            show(&entries, &filter, today).order().collect::<Vec<_>>(),
            vec![0]
        );

        // The archive shows only archived items, pinned or not, as rows.
        filter.pick(Pick::Shelf(Shelf::Archived));
        let shown = show(&entries, &filter, today);
        assert_eq!(
            (shown.pinned.is_empty(), shown.order().collect::<Vec<_>>()),
            (true, vec![3])
        );
    }

    #[test]
    fn a_writer_picked_again_clears_and_a_chosen_writer_with_nothing_stays() {
        let today = today();
        let entries = vec![entry(
            "a",
            "Alpha",
            "bob",
            at(2026, 12, 22, 9),
            false,
            false,
        )];
        let ghost = Agent {
            name: "ghost".into(),
            id: "g9".into(),
        };
        let mut filter = Filter {
            shelf: Shelf::Archived,
            ..Filter::default()
        };
        filter.pick(Pick::Writer(ghost.clone()));
        assert_eq!(filter.shelf, Shelf::All);
        let shown = show(&entries, &filter, today);
        assert!(shown.is_empty());
        assert_eq!(shown.writers.last(), Some(&(ghost.clone(), 0.0)));
        filter.pick(Pick::Writer(ghost));
        assert_eq!(filter.agent, None);
    }

    #[test]
    fn sorting_again_turns_the_order_around_in_one_group() {
        let today = today();
        let mut entries = vec![
            entry("a", "beta", "bob", at(2026, 12, 22, 9), false, false),
            entry("b", "Alpha", "alice", at(2026, 12, 1, 9), false, false),
        ];
        entries[0].rows = Some(3);
        entries[1].rows = Some(9);
        let mut filter = Filter::default();
        filter.order_by(Sort::Title);
        assert_eq!(
            show(&entries, &filter, today).groups,
            vec![(String::new(), vec![1, 0])]
        );
        filter.order_by(Sort::Title);
        assert_eq!(
            show(&entries, &filter, today).groups,
            vec![(String::new(), vec![0, 1])]
        );
        filter.order_by(Sort::Rows);
        assert_eq!(
            show(&entries, &filter, today).groups,
            vec![(String::new(), vec![1, 0])]
        );
    }

    #[test]
    fn an_open_menu_takes_the_keys_and_another_list_starts_afresh() {
        let key = |name: &str| gpui::Keystroke {
            key: name.into(),
            ..Default::default()
        };
        let mut filter = Filter {
            query: "plan".into(),
            shelf: Shelf::Archived,
            ..Filter::default()
        };
        filter.order_by(Sort::Title);
        assert!(!filter.menu_key(&key("e")));
        filter.toggle(Menu::Sort);
        assert!(filter.menu_key(&key("e")));
        filter.widen();
        assert_eq!(filter.menu, Some(Menu::Sort));
        assert!(filter.menu_key(&key("escape")));
        assert_eq!(filter.menu, None);
        // Widened, the list draws no choices button: its menu takes no keys.
        filter.toggle(Menu::Choices);
        filter.widen();
        assert!(!filter.menu_key(&key("e")));

        filter.reset();
        let order = Filter {
            sort: (Sort::Title, false),
            ..Filter::default()
        };
        assert_eq!(filter, order);
    }

    #[test]
    fn step_stops_at_either_end() {
        let order = ["a", "b", "c"];
        assert_eq!(step(&[], None, 1), None);
        assert_eq!(step(&order, None, 1).as_deref(), Some("a"));
        assert_eq!(step(&order, None, -1).as_deref(), Some("c"));
        assert_eq!(step(&order, Some("a"), -5).as_deref(), Some("a"));
        assert_eq!(step(&order, Some("c"), 5).as_deref(), Some("c"));
    }

    #[test]
    fn other_agents_are_listed_once_and_find_their_item() {
        let today = today();
        let alice = Agent {
            name: "alice".into(),
            id: "alice".into(),
        };
        let bob = Agent {
            name: "bob".into(),
            id: "bob".into(),
        };
        let carol = Agent {
            name: "carol".into(),
            id: "carol".into(),
        };
        let t1 = at(2026, 12, 22, 8);
        let t2 = at(2026, 12, 22, 10);
        let t3 = at(2026, 12, 22, 9);

        let mut shared = entry("shared", "Shared", "alice", t1, false, false);
        shared.others = vec![(bob.clone(), t2)];
        let mut multi = entry("multi", "Multi", "", t3, false, false);
        multi.who = "carol, bob".into();
        multi.others = vec![(carol.clone(), t3), (bob.clone(), t1)];
        let mut solo = entry("solo", "Solo", "", t1, false, false);
        solo.who.clear();
        let entries = vec![shared, multi, solo];

        let shown = show(&entries, &Filter::default(), today);
        assert_eq!(shown.order().collect::<Vec<_>>(), vec![1, 0, 2]);
        assert_eq!(
            shown.writers,
            vec![(bob.clone(), t2), (carol.clone(), t3), (alice.clone(), t1)]
        );

        let mut filter = Filter::default();
        filter.pick(Pick::Writer(alice));
        assert_eq!(
            show(&entries, &filter, today).order().collect::<Vec<_>>(),
            vec![0]
        );
        filter.pick(Pick::Writer(bob));
        assert_eq!(
            show(&entries, &filter, today).order().collect::<Vec<_>>(),
            vec![1, 0]
        );
        filter.pick(Pick::Writer(carol));
        assert_eq!(
            show(&entries, &filter, today).order().collect::<Vec<_>>(),
            vec![1]
        );
    }

    #[test]
    fn active_item_without_tag_appears_on_changed_shelf() {
        let today = today();
        let mut active = entry("a", "Active", "alice", at(2026, 12, 22, 9), false, false);
        active.active = true;
        let idle = entry("b", "Idle", "bob", at(2026, 12, 22, 8), false, false);
        let mut archived_active = entry("c", "Old", "carol", at(2026, 12, 21, 9), false, true);
        archived_active.active = true;

        let entries = vec![active, idle.clone(), archived_active.clone()];
        let shown = show(&entries, &Filter::default(), today);
        assert!(shown.changed);

        let mut changed = Filter::default();
        changed.pick(Pick::Shelf(Shelf::Changed));
        assert_eq!(
            show(&entries, &changed, today).order().collect::<Vec<_>>(),
            vec![0]
        );

        let without_active = vec![idle, archived_active];
        assert!(!show(&without_active, &Filter::default(), today).changed);
        assert!(show(&without_active, &changed, today).is_empty());
    }
}
