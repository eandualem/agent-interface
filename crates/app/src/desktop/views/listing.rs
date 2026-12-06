//! What the Documents and Sheets lists share: pinned items as cards on a
//! grid, everything else in one table under a toolbar that searches and
//! filters it, and the archive the person keeps by hand.
//!
//! Nothing here is hidden or archived because of its age; only the person
//! moves an item to the archive, and restoring it brings it back as it was.

use std::{cell::Cell, rc::Rc};

use gpui::{
    AnyElement, Div, Entity, IntoElement, ParentElement, ScrollHandle, SharedString, Stateful,
    Styled, canvas, div, prelude::*, px,
};

use crate::desktop::{
    components::{self as ui, icon, text},
    design::{colors, tokens},
    name::NameField,
};

/// A column the table can be sorted by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Column {
    /// The title, A to Z first.
    Title,
    /// Who wrote or keeps it, A to Z first.
    Who,
    /// A sheet's rows, most first.
    Rows,
    /// When it last changed, newest first.
    At,
}

impl Column {
    /// The arrow a header shows while it sorts: up for ascending.
    fn arrow(self, reversed: bool) -> &'static str {
        let ascending = match self {
            // A to Z, and youngest first, read as ascending.
            Self::Title | Self::Who | Self::At => !reversed,
            Self::Rows => reversed,
        };
        if ascending { "↑" } else { "↓" }
    }
}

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
    /// When it last changed, in seconds since the epoch.
    pub at: f64,
    /// "new" or "updated" until it is opened.
    pub tag: Option<&'static str>,
    pub pinned: bool,
    pub archived: bool,
    /// A sheet's rows.
    pub rows: Option<usize>,
    /// What else the search matches, beside the title, who and line.
    pub about: String,
    /// What it is about in one line, as its author wrote it: a document's
    /// summary or a workbook's description.
    pub line: Option<String>,
}

/// What the person chose to see.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Filter {
    pub query: String,
    /// One author's items only.
    pub agent: Option<Agent>,
    /// Only new or updated items.
    pub changed: bool,
    /// The archived items instead of the others.
    pub archived: bool,
    /// The column sorted by, and whether against its first direction; none
    /// for the default, newest first.
    pub sort: Option<(Column, bool)>,
    /// The item the keyboard is on, by its key.
    pub cursor: Option<String>,
}

/// An author in the toolbar: its stable ID, and the name its chip shows.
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

impl Filter {
    /// A header's click: off, its first direction, the other, then off.
    pub fn cycle(&mut self, column: Column) {
        self.sort = match self.sort {
            Some((current, false)) if current == column => Some((column, true)),
            Some((current, true)) if current == column => None,
            _ => Some((column, false)),
        };
    }

    /// Whether `entry` passes; `query` is the search, trimmed and lower
    /// case, made once for the whole list.
    fn matches(&self, entry: &Entry, query: &str) -> bool {
        self.agent
            .as_ref()
            .is_none_or(|agent| agent.id == entry.author)
            && (!self.changed || entry.tag.is_some())
            && (query.is_empty()
                || [&entry.title, &entry.who, &entry.about]
                    .into_iter()
                    .chain(&entry.line)
                    .any(|field| field.to_lowercase().contains(query)))
    }

    fn filtered(&self) -> bool {
        !self.query.trim().is_empty() || self.agent.is_some() || self.changed
    }
}

/// Which entries go where, by index into the entries.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Shown {
    /// Cards, in the table's order. None in the archived view.
    pub pinned: Vec<usize>,
    /// Table rows, filtered and sorted.
    pub rows: Vec<usize>,
    /// How many the table holds before its filters.
    pub total: usize,
    /// Each agent in the table before its filters, with a count, by name.
    pub agents: Vec<(Agent, usize)>,
    /// How many in the table before its filters are new or updated.
    pub changed: usize,
    /// How many are archived.
    pub archived: usize,
    /// Whether a filter or the search narrowed the table.
    pub filtered: bool,
}

/// Place `entries` under `filter`: pinned ones as cards, the rest in the
/// table, and archived ones only in the archived view.
pub(super) fn show(entries: &[Entry], filter: &Filter) -> Shown {
    let mut order: Vec<usize> = (0..entries.len())
        .filter(|&i| entries[i].archived == filter.archived)
        .collect();
    // Titles compare without case; each is lowered once, not per comparison.
    let titles: Vec<String> = match filter.sort {
        Some((Column::Title, _)) => entries.iter().map(|e| e.title.to_lowercase()).collect(),
        _ => Vec::new(),
    };
    let compare = |ia: usize, ib: usize| {
        let (a, b) = (&entries[ia], &entries[ib]);
        let newest = b.at.total_cmp(&a.at).then_with(|| a.key.cmp(&b.key));
        let Some((column, reversed)) = filter.sort else {
            return newest;
        };
        let first = match column {
            Column::Title => titles[ia].cmp(&titles[ib]),
            Column::Who => a.who.cmp(&b.who),
            Column::Rows => b.rows.cmp(&a.rows),
            Column::At => b.at.total_cmp(&a.at),
        };
        (if reversed { first.reverse() } else { first }).then(newest)
    };
    order.sort_by(|&a, &b| compare(a, b));
    let (pinned, rest): (Vec<usize>, Vec<usize>) = order
        .into_iter()
        .partition(|&i| !filter.archived && entries[i].pinned);
    let mut agents: Vec<(Agent, usize)> = Vec::new();
    for &i in &rest {
        match agents
            .iter_mut()
            .find(|(agent, _)| agent.id == entries[i].author)
        {
            Some((_, count)) => *count += 1,
            None => agents.push((Agent::of(&entries[i]), 1)),
        }
    }
    agents.sort();
    // A chosen agent with nothing left here keeps its chip, so the filter
    // that empties the table stays in sight and can be cleared.
    if let Some(agent) = &filter.agent
        && !agents.iter().any(|(listed, _)| listed.id == agent.id)
    {
        agents.push((agent.clone(), 0));
        agents.sort();
    }
    let query = filter.query.trim().to_lowercase();
    Shown {
        total: rest.len(),
        changed: rest.iter().filter(|&&i| entries[i].tag.is_some()).count(),
        archived: entries.iter().filter(|entry| entry.archived).count(),
        rows: rest
            .into_iter()
            .filter(|&i| filter.matches(&entries[i], &query))
            .collect(),
        pinned,
        agents,
        filtered: filter.filtered(),
    }
}

impl Shown {
    /// Cards, then rows: the order the keyboard moves in.
    pub fn order(&self) -> impl Iterator<Item = usize> + '_ {
        self.pinned.iter().chain(&self.rows).copied()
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

/// The age of `at` as a list says it: "4h ago".
pub(super) fn age(at: f64) -> String {
    let ago = super::since(Some(at).filter(|at| *at > 0.0));
    if ago.is_empty() {
        ago
    } else {
        format!("{ago} ago")
    }
}

// ---------------------------------------------------------------- drawing

/// A section's label: a bold word and a note after it.
pub(super) fn label(name: impl Into<SharedString>, note: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_baseline()
            .gap(px(t.space.s10))
            .pt(px(t.space.s20))
            .pb(px(t.space.s10))
            .text_color(c.muted)
            .overflow_hidden()
            .whitespace_nowrap(),
        &t.text.meta,
    )
    .child(
        text(div().text_color(c.text), &t.text.row_selected)
            .font_weight(t.text.workspace.weight())
            .child(name.into()),
    )
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .child(note.into()),
    )
}

/// The width the card grid was last drawn at, so the next frame can put as
/// many columns in it as fit.
#[derive(Clone, Default)]
pub(super) struct Width(Rc<Cell<f32>>);

impl Width {
    /// The width last drawn at; 0 before the first frame.
    pub(super) fn get(&self) -> f32 {
        self.0.get()
    }

    /// Whether the table is too narrow for its author and row-count columns,
    /// which it then leaves out so the title and actions keep their room.
    pub(super) fn compact(&self) -> bool {
        let width = self.0.get();
        width > 0.0 && width < tokens().size.list_compact
    }

    /// How many cards at least `list_card` wide fit in one row.
    fn columns(&self) -> usize {
        let (t, width) = (tokens(), self.0.get());
        let gap = t.space.s12;
        (((width + gap) / (t.size.list_card + gap)).floor() as usize).max(1)
    }
}

/// Records the width it is drawn at into `width`, and redraws `owner` on
/// the next frame when it changed.
pub(super) fn measure<V: 'static>(width: &Width, owner: &Entity<V>) -> impl IntoElement {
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
                        owner.update(cx, |_, cx| cx.notify());
                    }
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

/// Keeps what the keyboard moved to in sight: the list's page scrolls just
/// enough to show the keyboard's item or the search, once per move.
#[derive(Clone, Default)]
pub(super) struct Reveal {
    scroll: ScrollHandle,
    pending: Rc<Cell<Option<Target>>>,
}

/// What a [`Reveal`] brings into sight.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Item,
    Search,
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

    /// Back to the top, for another page of the list.
    pub(super) fn to_top(&self) {
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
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
                if bounds.top() - margin < view.top() {
                    offset.y += view.top() - (bounds.top() - margin);
                } else if bounds.bottom() + margin > view.bottom() {
                    offset.y -= bounds.bottom() + margin - view.bottom();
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

/// The pinned cards on a grid: as many columns as fit, each card the same
/// width, so a lone card never stretches across the row. The table below
/// measures the width.
pub(super) fn grid(width: &Width, cards: Vec<AnyElement>) -> impl IntoElement {
    let t = tokens();
    let columns = width.columns();
    let mut grid = div()
        .relative()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(t.space.s12));
    let mut cards = cards.into_iter().peekable();
    while cards.peek().is_some() {
        let mut row = div().flex().gap(px(t.space.s12));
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

/// A card's frame. Its pin and archive show over the top right corner while
/// the pointer is on it or it has the keyboard.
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
        .rounded(px(t.radius.popover))
        .bg(c.panel)
        .border(px(t.size.hairline))
        .border_color(if focused { c.line_strong } else { c.line })
        .hover(|el| el.border_color(colors().line_strong))
        .cursor_pointer()
        .overflow_hidden()
}

/// A card's title on up to two lines, and its new or updated tag.
pub(super) fn card_head(title: impl Into<SharedString>, tag: Option<&'static str>) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .items_start()
        .gap(px(t.space.s8))
        .child(
            text(
                div().flex_1().min_w_0().text_color(c.text).line_clamp(2),
                &t.text.card_title,
            )
            .child(title.into()),
        )
        .children(tag.map(|tag| ui::tag(tag, ui::Tone::Tag)))
}

/// An author's one-line text as one line: its whitespace collapsed, and
/// none when it is blank.
pub(super) fn one_line(text: Option<&str>) -> Option<String> {
    let line = text?.split_whitespace().collect::<Vec<_>>().join(" ");
    (!line.is_empty()).then_some(line)
}

/// A card's line under its title: what the item is about, on up to two
/// lines, when its author wrote it.
pub(super) fn card_line(entry: &Entry) -> Option<Div> {
    let (t, c) = (tokens(), colors());
    let line = entry.line.as_ref()?;
    Some(text(div().text_color(c.text_2).line_clamp(2), &t.text.status).child(line.clone()))
}

/// A card's last line: who, a dot, when, then `aside` on the right.
pub(super) fn byline(
    who: impl Into<SharedString>,
    when: impl Into<SharedString>,
    aside: impl IntoIterator<Item = AnyElement>,
) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .mt_auto()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .text_color(c.muted)
            .whitespace_nowrap()
            .overflow_hidden(),
        &t.text.meta,
    )
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .font_family(t.font.mono.clone())
            .text_color(c.text_2)
            .child(who.into()),
    )
    .child("·")
    .child(when.into())
    .child(div().flex_1())
    .children(aside)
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
        .hover(|el| el.bg(colors().line_strong))
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(label)).into())
        .child(icon(name, t.size.icon, c.text_2))
}

/// Pin and archive over a card's corner: hidden, and taking no room,
/// until the card is hovered or has the keyboard.
pub(super) fn card_actions(group: SharedString, focused: bool, actions: Vec<Stateful<Div>>) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .absolute()
        .top(px(t.space.s8))
        .right(px(t.space.s8))
        .flex()
        .gap(px(t.space.s2))
        .p(px(t.space.s2))
        .rounded(px(t.radius.slot))
        .bg(c.selected)
        .border(px(t.space.s2))
        .border_color(c.panel)
        .when(!focused, |el| {
            el.invisible().group_hover(group, |style| style.visible())
        })
        .children(actions)
}

/// The table's frame: the toolbar as its first row, then the header and the
/// rows, or an empty state.
pub(super) fn table<V: 'static>(width: &Width, owner: &Entity<V>) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .relative()
        .child(measure(width, owner))
        .flex()
        .flex_col()
        .flex_shrink_0()
        .rounded(px(t.radius.popover))
        .bg(c.panel)
        .border(px(t.size.hairline))
        .border_color(c.line)
        .overflow_hidden()
}

/// The toolbar's frame.
pub(super) fn toolbar() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(t.space.s8))
        .py(px(t.space.s8))
        .pl(px(t.space.s12))
        .pr(px(t.space.s10))
        .border_b(px(t.size.hairline))
        .border_color(c.line)
}

/// The search field, with its hint while empty.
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

/// A filter in the toolbar with its count; in the accent while it is on.
pub(super) fn filter_chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    count: usize,
    on: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.chip + t.space.s2))
            .px(px(t.space.s8))
            .rounded(px(t.radius.pill))
            .border(px(t.size.hairline))
            .cursor_pointer(),
        &t.text.status,
    )
    .when(on, |el| {
        el.bg(c.accent_soft)
            .border_color(c.focus)
            .text_color(c.accent_text)
    })
    .when(!on, |el| {
        el.border_color(c.line_strong)
            .text_color(c.text_2)
            .hover(|el| el.bg(colors().selected))
    })
    .child(label.into())
    .child(
        div()
            .text_color(if on { c.accent_text } else { c.muted })
            .child(count.to_string()),
    )
}

/// "N archived" at the toolbar's right; filled while the archived view shows.
pub(super) fn archived_button(
    id: impl Into<SharedString>,
    count: usize,
    on: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .ml_auto()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.list_head - t.space.s6))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .cursor_pointer()
            .text_color(if on { c.text } else { c.muted })
            .when(on, |el| el.bg(c.selected))
            .hover(|el| el.text_color(colors().text)),
        &t.text.status,
    )
    .child(icon(
        "archive",
        t.size.icon - 1.0,
        if on { c.text } else { c.muted },
    ))
    .child(format!("{count} archived"))
}

/// One column of a table row or its header.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Part {
    /// The title: takes the rest of the width.
    Name,
    Who,
    Rows,
    When,
    Actions,
}

impl Part {
    /// A cell's frame.
    pub(super) fn frame(self) -> Div {
        let t = tokens();
        let fixed = |width: f32| div().flex_shrink_0().w(px(width)).min_w_0().flex();
        match self {
            Self::Name => div().flex_1().min_w_0().flex(),
            Self::Who => fixed(t.size.list_who),
            Self::Rows => fixed(t.size.list_rows).justify_end(),
            Self::When => fixed(t.size.list_when),
            Self::Actions => fixed(t.size.list_actions).justify_end(),
        }
    }
}

/// A table row's frame: a hairline above it, and a ground while the
/// pointer is on it or it has the keyboard.
pub(super) fn row(id: impl Into<SharedString>, focused: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let id: SharedString = id.into();
    text(
        div()
            .id(id.clone())
            .group(id)
            .relative()
            .flex()
            .items_center()
            .gap(px(t.space.s14))
            .min_h(px(t.size.list_row))
            .pl(px(t.space.s14))
            .pr(px(t.space.s10))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .cursor_pointer()
            .text_color(c.text_2)
            .when(focused, |el| el.bg(c.hover))
            .hover(|el| el.bg(colors().hover)),
        &t.text.row,
    )
}

/// The header row: each sortable column's name, with an arrow while it sorts.
pub(super) fn header_row() -> Div {
    let t = tokens();
    div()
        .flex()
        .items_center()
        .gap(px(t.space.s14))
        .min_h(px(t.size.list_head))
        .pl(px(t.space.s14))
        .pr(px(t.space.s10))
}

/// A column's sort button.
pub(super) fn header(
    id: impl Into<SharedString>,
    name: &'static str,
    column: Column,
    sort: Option<(Column, bool)>,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let on = sort.filter(|(sorted, _)| *sorted == column);
    text(
        div()
            .id(id.into())
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .h(px(t.size.chip + t.space.s2))
            .px(px(t.space.s4))
            .ml(px(-t.space.s4))
            .rounded(px(t.radius.key))
            .cursor_pointer()
            .text_color(if on.is_some() { c.text } else { c.muted })
            .hover(|el| el.text_color(colors().text).bg(colors().selected)),
        &t.text.label,
    )
    .child(name)
    .children(on.map(|(column, reversed)| column.arrow(reversed)))
}

/// A row's quiet line after its title.
pub(super) fn quiet(line: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .text_color(c.muted),
        &t.text.status,
    )
    .child(line.into())
}

/// A row's title.
pub(super) fn row_title(title: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink(1.)
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .text_color(c.text),
        &t.text.row_selected,
    )
    .child(title.into())
}

/// Pin and archive at a row's end, shown while the row is hovered or has
/// the keyboard; their column keeps its width either way.
pub(super) fn row_actions(group: SharedString, focused: bool, actions: Vec<Stateful<Div>>) -> Div {
    let t = tokens();
    div()
        .flex()
        .gap(px(t.space.s2))
        .when(!focused, |el| {
            el.invisible().group_hover(group, |style| style.visible())
        })
        .children(actions)
}

/// Restore, on an archived row.
pub(super) fn restore(id: impl Into<SharedString>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex()
            .items_center()
            .h(px(t.size.icon_button + t.space.s2))
            .px(px(t.space.s8))
            .rounded(px(t.radius.icon_button))
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .cursor_pointer()
            .text_color(c.text)
            .hover(|el| el.bg(colors().selected))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation()),
        &t.text.status,
    )
    .child("Restore")
}

/// The table's empty state: a title and one line.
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

/// A list's scrolling page: one column as wide as the lists grow, with
/// the board's side margins.
pub(super) fn page(id: &'static str, column: Div, reveal: &Reveal) -> Stateful<Div> {
    let t = tokens();
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&reveal.scroll)
        .px(px(t.space.s24))
        .pt(px(t.space.s8))
        .pb(px(t.space.s24))
        .flex()
        .items_start()
        .justify_center()
        .child(
            column
                .w_full()
                .max_w(px(t.size.list_width))
                .flex()
                .flex_col(),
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

/// What an empty table says: why nothing shows, and what to do about it.
pub(super) fn empty_reason(
    shown: &Shown,
    archived: bool,
    noun: &'static str,
    nothing_yet: &'static str,
) -> (String, String) {
    if shown.filtered {
        (
            format!("No {noun} matches"),
            "Try another agent, or clear what you typed.".into(),
        )
    } else if archived {
        (
            "Nothing is archived".into(),
            format!("A {noun} comes here only when you archive it yourself."),
        )
    } else if !shown.pinned.is_empty() || shown.archived > 0 {
        match (shown.pinned.is_empty(), shown.archived > 0) {
            (false, false) => (
                "Everything is pinned".into(),
                format!("Each {noun} is in Pinned above."),
            ),
            (true, _) => (
                "Everything is archived".into(),
                "Restore any of them from Archived.".into(),
            ),
            (false, true) => (
                "Everything is pinned or archived".into(),
                format!("Each other {noun} is in Archived."),
            ),
        }
    } else {
        (format!("No {noun}s yet"), nothing_yet.into())
    }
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
            .border_color(c.line_strong)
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
) -> Stateful<Div> {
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
        .overflow_y_scroll()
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
                .border_color(c.line_strong)
                .shadow(vec![gpui::BoxShadow {
                    color: c.shadow.into(),
                    offset: gpui::point(px(0.), px(t.size.popover_shadow_offset)),
                    blur_radius: px(t.size.popover_shadow_blur),
                    spread_radius: px(0.),
                    inset: false,
                }])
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

    fn entry(key: &str, who: &str, at: f64) -> Entry {
        Entry {
            key: key.into(),
            title: key.to_uppercase(),
            who: who.into(),
            author: format!("id-{who}"),
            at,
            tag: None,
            pinned: false,
            archived: false,
            rows: None,
            about: String::new(),
            line: None,
        }
    }

    #[test]
    fn an_empty_table_says_why() {
        let shown = |filtered, pinned: Vec<usize>| Shown {
            pinned,
            filtered,
            ..Default::default()
        };
        let reason = |shown: &Shown, archived| empty_reason(shown, archived, "sheet", "Ask.").0;
        assert_eq!(reason(&shown(true, vec![]), true), "No sheet matches");
        assert_eq!(reason(&shown(false, vec![]), true), "Nothing is archived");
        assert_eq!(
            reason(&shown(false, vec![0]), false),
            "Everything is pinned"
        );
        assert_eq!(reason(&shown(false, vec![]), false), "No sheets yet");
        let archived = Shown {
            archived: 1,
            ..Default::default()
        };
        assert_eq!(reason(&archived, false), "Everything is archived");
    }

    #[test]
    fn an_authors_line_is_one_line_and_found_by_the_search() {
        assert_eq!(
            one_line(Some("  What it is\nabout,\tin  short. ")).as_deref(),
            Some("What it is about, in short.")
        );
        assert_eq!(one_line(Some(" \n ")), None);
        assert_eq!(one_line(None), None);
        let mut entries = vec![entry("a", "worker", 10.0), entry("b", "worker", 20.0)];
        entries[0].line = one_line(Some("The queue and what holds it"));
        let filter = Filter {
            query: "HOLDS".into(),
            ..Default::default()
        };
        let shown = show(&entries, &filter);
        assert_eq!(shown.rows, vec![0]);
    }

    #[test]
    fn a_chosen_agent_keeps_its_chip_when_nothing_of_it_is_left() {
        let entries = vec![entry("a", "worker", 10.0)];
        let filter = Filter {
            agent: Some(Agent {
                name: "gone".into(),
                id: "id-gone".into(),
            }),
            ..Default::default()
        };
        let shown = show(&entries, &filter);
        assert!(shown.rows.is_empty());
        assert!(
            shown
                .agents
                .iter()
                .any(|(agent, n)| agent.name == "gone" && *n == 0)
        );
    }

    #[test]
    fn pinned_lead_as_cards_archived_leave_and_counts_ignore_the_search() {
        let mut entries = vec![
            entry("a", "reviewer", 30.0),
            entry("b", "agent", 20.0),
            entry("c", "agent", 10.0),
            entry("d", "reviewer", 40.0),
        ];
        entries[0].pinned = true;
        entries[1].tag = Some("new");
        entries[3].archived = true;
        let mut filter = Filter {
            query: "c".into(),
            ..Filter::default()
        };
        let shown = show(&entries, &filter);
        assert_eq!(shown.pinned, vec![0]);
        assert_eq!(shown.rows, vec![2]);
        assert_eq!((shown.total, shown.changed, shown.archived), (2, 1, 1));
        assert_eq!(shown.agents, vec![(Agent::of(&entries[1]), 2)]);
        assert!(shown.filtered);
        // The archived view shows only archived ones, and no cards.
        filter = Filter {
            archived: true,
            ..Filter::default()
        };
        let shown = show(&entries, &filter);
        assert_eq!((shown.pinned.len(), shown.rows.clone()), (0, vec![3]));
        // An agent, then only the changed ones.
        filter = Filter {
            agent: Some(Agent::of(&entries[1])),
            changed: true,
            ..Filter::default()
        };
        assert_eq!(show(&entries, &filter).rows, vec![1]);
    }

    #[test]
    fn a_header_cycles_its_first_direction_the_other_then_off() {
        let entries = vec![
            entry("b", "x", 10.0),
            entry("a", "x", 30.0),
            entry("c", "x", 20.0),
        ];
        let mut filter = Filter::default();
        assert_eq!(show(&entries, &filter).rows, vec![1, 2, 0], "newest first");
        filter.cycle(Column::Title);
        assert_eq!(show(&entries, &filter).rows, vec![1, 0, 2]);
        assert_eq!(Column::Title.arrow(false), "↑");
        filter.cycle(Column::Title);
        assert_eq!(show(&entries, &filter).rows, vec![2, 0, 1]);
        filter.cycle(Column::Title);
        assert_eq!(filter.sort, None);
        filter.cycle(Column::Title);
        filter.cycle(Column::At);
        assert_eq!(filter.sort, Some((Column::At, false)));
    }

    #[test]
    fn the_keyboard_steps_through_cards_then_rows_and_stops_at_the_ends() {
        let order = ["a", "b", "c"];
        assert_eq!(step(&order, None, 1).as_deref(), Some("a"));
        assert_eq!(step(&order, None, -1).as_deref(), Some("c"));
        assert_eq!(step(&order, Some("b"), 1).as_deref(), Some("c"));
        assert_eq!(step(&order, Some("c"), 1).as_deref(), Some("c"));
        assert_eq!(step(&order, Some("a"), -1).as_deref(), Some("a"));
        assert_eq!(step(&order, Some("gone"), 1).as_deref(), Some("a"));
        assert_eq!(step(&[], None, 1), None);
    }

    #[test]
    fn rows_sort_most_first_then_fewest() {
        let mut entries = vec![entry("a", "x", 1.0), entry("b", "x", 2.0)];
        entries[0].rows = Some(5);
        entries[1].rows = Some(9);
        let mut filter = Filter::default();
        filter.cycle(Column::Rows);
        assert_eq!(show(&entries, &filter).rows, vec![1, 0]);
        assert_eq!(Column::Rows.arrow(false), "↓");
        filter.cycle(Column::Rows);
        assert_eq!(show(&entries, &filter).rows, vec![0, 1]);
    }
}
