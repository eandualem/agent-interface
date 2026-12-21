//! What the Documents and Sheets lists share: pinned items as cards on a
//! grid, everything else in one table under a toolbar that searches and
//! filters it, and the archive the person keeps by hand.
//!
//! Nothing here is hidden or archived because of its age; only the person
//! moves an item to the archive, and restoring it brings it back as it was.

use std::{cell::Cell, collections::HashMap, rc::Rc};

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
    /// Every agent has its chip, not only the few with the most items.
    pub every_agent: bool,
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
    let mut index: HashMap<&str, usize> = HashMap::new();
    for &i in &rest {
        let entry = &entries[i];
        let slot = *index.entry(entry.author.as_str()).or_insert_with(|| {
            let slot = agents.len();
            agents.push((Agent::of(entry), 0));
            slot
        });
        agents[slot].1 += 1;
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

    /// The agents whose chips the toolbar shows, by name, and how many more
    /// it folds into one chip. Past [`AGENT_CHIPS`] and one to spare, only
    /// the agents with the most items show, and always the one chosen, so a
    /// long roster keeps the toolbar on one row.
    pub fn chips(&self, filter: &Filter) -> (Vec<&(Agent, usize)>, usize) {
        if filter.every_agent || self.agents.len() <= AGENT_CHIPS + 1 {
            return (self.agents.iter().collect(), 0);
        }
        let mut most: Vec<&(Agent, usize)> = self.agents.iter().collect();
        // Stable: agents with as many items stay in name order.
        most.sort_by_key(|agent| std::cmp::Reverse(agent.1));
        most.truncate(AGENT_CHIPS);
        let shown: Vec<&(Agent, usize)> = self
            .agents
            .iter()
            .filter(|listed| {
                most.iter().any(|kept| kept.0 == listed.0)
                    || filter.agent.as_ref() == Some(&listed.0)
            })
            .collect();
        let folded = self.agents.len() - shown.len();
        (shown, folded)
    }
}

/// The most agents with a chip of their own before the rest fold into one.
pub(super) const AGENT_CHIPS: usize = 4;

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

    /// Back to the top, for another page of the list.
    pub(super) fn to_top(&self) {
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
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
        .border_color(if focused {
            ui::rule_strong()
        } else {
            ui::rule()
        })
        .hover(|el| el.border_color(ui::rule_strong()))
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
        .children(tag.map(self::tag))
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
        .hover(|el| el.bg(ui::rule_strong()))
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(label)).into())
        .child(icon(name, t.size.icon, c.text_2))
}

/// A row's Who cell: who it is from, cut short to fit.
pub(super) fn who_cell(who: String) -> Div {
    let t = tokens();
    Part::Who.frame().child(
        text(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .font_family(t.font.mono.clone()),
            &t.text.status,
        )
        .child(who),
    )
}

/// A row's When cell: how long ago `at` was.
pub(super) fn when_cell(at: f64) -> Div {
    Part::When
        .frame()
        .child(text(div(), &tokens().text.status).child(age(at)))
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
        .border_color(ui::rule())
        .overflow_hidden()
}

/// The toolbar's frame.
pub(super) fn toolbar() -> Div {
    let t = tokens();
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(t.space.s8))
        .py(px(t.space.s8))
        .pl(px(t.space.s12))
        .pr(px(t.space.s10))
        .border_b(px(t.size.hairline))
        .border_color(ui::rule())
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

/// The search field first in a list's toolbar: from half its width, so the
/// list's buttons can stay beside it in a narrow list, up to all of it
/// where there is room.
pub(super) fn toolbar_search(
    field: &Entity<NameField>,
    hint: &'static str,
    focused: bool,
    reveal: &Reveal,
    cx: &gpui::App,
) -> Div {
    let t = tokens();
    search(field, hint, focused, reveal, cx)
        .flex_grow(1.)
        .flex_basis(px(t.size.list_search / 2.0))
        .max_w(px(t.size.list_search))
}

/// The toolbar's filter chips. Sized to their natural width, they take a
/// line of their own when the search beside them leaves too little room,
/// and wrap within it, instead of stacking one chip per line.
pub(super) fn chips() -> Div {
    div()
        .flex_auto()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(tokens().space.s6))
}

/// The toolbar's chips and the list's own buttons, after its search. In a
/// compact list the buttons stay beside the search and the chips take the
/// line below, rather than leaving the buttons a line of their own.
pub(super) fn filters(toolbar: Div, chips: Div, buttons: Div, compact: bool) -> Div {
    if compact {
        toolbar.child(buttons).child(chips.w_full())
    } else {
        toolbar.child(chips).child(buttons)
    }
}

/// A filter in the toolbar with its count; in the accent while it is on.
pub(super) fn filter_chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    count: usize,
    on: bool,
) -> Stateful<Div> {
    let c = colors();
    chip_frame(id, on).child(label.into()).child(
        div()
            .text_color(if on { c.accent_text } else { c.muted })
            .child(count.to_string()),
    )
}

/// The chip the agents past the first few fold into: how many more there
/// are, or, once they all show, the way back to the few.
pub(super) fn fold_chip(id: impl Into<SharedString>, folded: usize) -> Stateful<Div> {
    chip_frame(id, false).child(if folded == 0 {
        "Fewer agents".to_owned()
    } else {
        format!("{folded} more")
    })
}

fn chip_frame(id: impl Into<SharedString>, on: bool) -> Stateful<Div> {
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
        el.border_color(ui::rule_strong())
            .text_color(c.text_2)
            .hover(|el| el.bg(colors().selected))
    })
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
            .border_color(ui::rule())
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
            .border_color(ui::rule_strong())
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
                .max_w(px(ui::column_inner()))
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

    fn entry(
        key: &str,
        title: &str,
        who: &str,
        author: &str,
        at: f64,
        pinned: bool,
        archived: bool,
    ) -> Entry {
        Entry {
            key: key.into(),
            title: title.into(),
            who: who.into(),
            author: author.into(),
            at,
            tag: None,
            pinned,
            archived,
            rows: None,
            about: String::new(),
            line: None,
        }
    }

    #[test]
    fn show_partitions_pinned_and_archived_sorts_filters_and_keeps_empty_selected_author_chip() {
        let mut e0 = entry("k0", "Beta Spec", "alice", "a1", 100.0, true, false);
        e0.tag = Some("new");
        let mut e1 = entry("k1", "alpha notes", "bob", "b1", 200.0, false, false);
        e1.rows = Some(10);
        e1.line = Some("contains searchword".into());
        let mut e2 = entry("k2", "Gamma", "alice", "a1", 300.0, false, false);
        e2.rows = Some(50);
        e2.tag = Some("updated");
        e2.about = "abouttag".into();
        let e3 = entry("k3", "Old Pinned Archive", "carol", "c1", 400.0, true, true);
        let entries = vec![e0, e1, e2, e3];

        // Default unarchived view: pinned card isolated, rows newest-first, archived counted separately.
        let mut filter = Filter::default();
        let shown = show(&entries, &filter);
        assert_eq!(shown.pinned, vec![0]);
        assert_eq!(shown.rows, vec![2, 1]);
        assert_eq!(shown.total, 2);
        assert_eq!(shown.changed, 1);
        assert_eq!(shown.archived, 1);
        assert_eq!(shown.order().collect::<Vec<_>>(), vec![0, 2, 1]);

        // Archived view puts even pinned archived entries in rows (never pinned cards).
        filter.archived = true;
        let arch = show(&entries, &filter);
        assert!(arch.pinned.is_empty());
        assert_eq!(arch.rows, vec![3]);

        // Sort cycling: off -> ascending -> descending -> default newest-first.
        filter.archived = false;
        filter.cycle(Column::Title);
        assert_eq!(show(&entries, &filter).rows, vec![1, 2]); // "alpha notes" < "Gamma" case-insensitively
        filter.cycle(Column::Title);
        assert_eq!(show(&entries, &filter).rows, vec![2, 1]);
        filter.cycle(Column::Title);
        assert_eq!(show(&entries, &filter).rows, vec![2, 1]);

        // Search matches across title, who, about, and summary line; changed filter isolates tagged rows.
        filter.query = "SEARCHWORD".into();
        assert_eq!(show(&entries, &filter).rows, vec![1]);
        filter.query = "abouttag".into();
        filter.changed = true;
        assert_eq!(show(&entries, &filter).rows, vec![2]);

        // Choosing an author with no table rows retains that author chip with count 0 so the filter can be cleared.
        filter.query.clear();
        filter.changed = false;
        filter.agent = Some(Agent {
            name: "ghost".into(),
            id: "g9".into(),
        });
        let empty = show(&entries, &filter);
        assert!(empty.rows.is_empty());
        assert!(
            empty
                .agents
                .iter()
                .any(|(agent, count)| agent.id == "g9" && *count == 0)
        );
    }

    #[test]
    fn chips_fold_past_limit_keeping_chosen_agent_and_step_clamps_navigation() {
        // 6 distinct authors (> AGENT_CHIPS + 1 = 5): top 4 by count show, plus any chosen low-count author.
        let mut entries = Vec::new();
        let counts = [
            ("a1", 5),
            ("a2", 4),
            ("a3", 3),
            ("a4", 2),
            ("a5", 1),
            ("a6", 1),
        ];
        for (idx, (id, n)) in counts.iter().enumerate() {
            for j in 0..*n {
                entries.push(entry(
                    &format!("{id}-{j}"),
                    "doc",
                    id,
                    id,
                    (idx * 10 + j) as f64,
                    false,
                    false,
                ));
            }
        }
        let mut filter = Filter::default();
        let shown = show(&entries, &filter);
        let (chips, folded) = shown.chips(&filter);
        fn chip_ids(chips: Vec<&(Agent, usize)>) -> Vec<&str> {
            chips
                .into_iter()
                .map(|(agent, _)| agent.id.as_str())
                .collect()
        }
        assert_eq!(chip_ids(chips), vec!["a1", "a2", "a3", "a4"]);
        assert_eq!(folded, 2);

        filter.agent = Some(Agent {
            name: "a6".into(),
            id: "a6".into(),
        });
        let (chips, folded) = shown.chips(&filter);
        assert_eq!(chip_ids(chips), vec!["a1", "a2", "a3", "a4", "a6"]);
        assert_eq!(folded, 1);

        filter.every_agent = true;
        let (chips, folded) = shown.chips(&filter);
        assert_eq!(chip_ids(chips), vec!["a1", "a2", "a3", "a4", "a5", "a6"]);
        assert_eq!(folded, 0);

        // step clamps at both ends and handles empty order and initial None cursor.
        let order = ["a", "b", "c"];
        assert_eq!(step(&[], None, 1), None);
        assert_eq!(step(&order, None, 1).as_deref(), Some("a"));
        assert_eq!(step(&order, None, -1).as_deref(), Some("c"));
        assert_eq!(step(&order, Some("a"), -5).as_deref(), Some("a"));
        assert_eq!(step(&order, Some("b"), 1).as_deref(), Some("c"));
        assert_eq!(step(&order, Some("c"), 5).as_deref(), Some("c"));
    }

    #[test]
    fn show_counts_authors_keeping_first_seen_name_and_sorted_order() {
        let entries = vec![
            entry("k1", "Older rename", "alice-old", "a1", 100.0, false, false),
            entry("k2", "Newer rename", "alice-new", "a1", 300.0, false, false),
            entry("k3", "Same name later", "dana", "d2", 250.0, false, false),
            entry("k4", "Same name earlier", "dana", "d1", 200.0, false, false),
            entry("k5", "Bob one", "bob", "b1", 150.0, false, false),
            entry("k6", "Bob two", "bob", "b1", 175.0, false, false),
            entry("k7", "Pinned other", "zoe", "z1", 500.0, true, false),
            entry(
                "k8",
                "Pinned same",
                "alice-pinned",
                "a1",
                600.0,
                true,
                false,
            ),
            entry("k9", "Archived", "yara", "y1", 700.0, false, true),
        ];

        let shown = show(&entries, &Filter::default());
        let agent = |name: &str, id: &str| Agent {
            name: name.into(),
            id: id.into(),
        };
        assert_eq!(
            shown.agents,
            vec![
                (agent("alice-new", "a1"), 2),
                (agent("bob", "b1"), 2),
                (agent("dana", "d1"), 1),
                (agent("dana", "d2"), 1),
            ]
        );
    }
}
