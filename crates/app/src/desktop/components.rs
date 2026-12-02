//! Reusable pieces of the chrome, drawn only from the design tokens.
//!
//! Views compose these rather than styling elements themselves, so a change
//! to `assets/design/tokens.toml` reaches every use. `DESIGN.md` lists
//! each component and its states.

use gpui::{
    Animation, AnimationExt, AnyElement, BoxShadow, Div, Rgba, SharedString, Stateful, Svg,
    Transformation, div, percentage, point, prelude::*, px, relative, svg,
};

use std::{
    cell::RefCell,
    collections::HashSet,
    sync::atomic::{AtomicU32, Ordering},
};

use super::{
    design::{TextStyle, colors, tokens},
    icons,
};

mod interactions;
mod reveal;
pub use interactions::*;
pub use reveal::Reveal;

/// Apply a type style.
pub fn text<E: Styled>(element: E, style: &TextStyle) -> E {
    element.text_size(style.size()).font_weight(style.weight())
}

/// Single-line monospaced text, ellipsized when it does not fit.
pub fn mono(text: impl Into<SharedString>) -> Div {
    div()
        .font_family(tokens().font.mono.clone())
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text.into())
}

/// An icon in one colour.
pub fn icon(name: &str, size: f32, color: Rgba) -> Svg {
    svg()
        .path(icons::path(name))
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

/// A square button showing one icon.
pub fn icon_button(id: impl Into<SharedString>, name: &str) -> Stateful<Div> {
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
        .text_color(c.muted)
        .hover(|el| el.bg(colors().selected).text_color(colors().text))
        .child(icon(name, t.size.icon, c.muted))
}

/// A list row in the panel: rounded, filled when selected or hovered.
pub fn row(id: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .h(px(t.size.row))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .overflow_hidden()
            .whitespace_nowrap()
            .cursor_pointer(),
        &t.text.row,
    )
    .when(selected, |el| el.bg(c.selected))
    .when(!selected, |el| el.hover(|el| el.bg(colors().hover)))
}

/// An uppercase section label with an optional trailing control.
pub fn section(label: &'static str) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .h(px(t.size.section_label))
            .pl(px(t.space.s18))
            .pr(px(t.space.s10))
            .text_color(c.muted),
        &t.text.label,
    )
    .child(label)
}

/// A key or shortcut in a keycap.
pub fn keycap(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .px(px(t.space.s4))
            .h(px(t.size.keycap))
            .flex()
            .items_center()
            .rounded(px(t.radius.key))
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .bg(c.field)
            .font_family(t.font.mono.clone())
            .text_color(c.text_2),
        &t.text.key,
    )
    .child(label.into())
}

/// A key in the mono key style without a cap, as shown at a row's end.
pub fn key_hint(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .font_family(t.font.mono.clone())
            .text_color(c.muted),
        &t.text.key,
    )
    .child(label.into())
}

/// The kinds of text button.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Primary,
    Secondary,
    Danger,
}

/// A text button.
pub fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    kind: Button,
) -> Stateful<Div> {
    button_frame(id, kind).child(label.into())
}

fn button_frame(id: impl Into<SharedString>, kind: Button) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let base = text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.button))
            .px(px(t.space.s14))
            .rounded(px(t.radius.row))
            .cursor_pointer(),
        &t.text.row,
    );
    match kind {
        Button::Primary => base
            .bg(c.accent)
            .text_color(c.on_accent)
            .font_weight(t.text.row_selected.weight()),
        Button::Secondary => base
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .text_color(c.text)
            .hover(|el| el.bg(colors().hover)),
        Button::Danger => base
            .text_color(c.attention_text)
            .hover(|el| el.bg(colors().attention_soft)),
    }
}

/// How round a profile's mark is: its corner radius as a share of its size.
pub const PROFILE_MARK_ROUND: f32 = 0.3;

/// A profile's mark: the first letter of its name on a neutral tile.
pub fn profile_mark(name: &str, size: f32) -> Div {
    let (t, c) = (tokens(), colors());
    let letter = name
        .trim()
        .chars()
        .next()
        .map_or_else(|| "?".to_owned(), |ch| ch.to_uppercase().collect());
    text(
        div()
            .flex_shrink_0()
            .size(px(size))
            .rounded(px(size * PROFILE_MARK_ROUND))
            .flex()
            .items_center()
            .justify_center()
            .font_weight(t.text.row_selected.weight()),
        &t.text.meta,
    )
    .bg(c.selected)
    .border(px(t.size.hairline))
    .border_color(c.line_strong)
    .text_color(c.text_2)
    .child(letter)
}

/// A small filled dot, such as the needs-you mark on a tab or slot.
pub fn dot(color: Rgba) -> Div {
    let t = tokens();
    div()
        .flex_shrink_0()
        .size(px(t.size.dot))
        .rounded_full()
        .bg(color)
}

/// The frame of a popover menu.
pub fn menu() -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_col()
            .min_w(px(t.size.popover_min_width))
            .p(px(t.size.popover_padding))
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .rounded(px(t.radius.popover))
            .shadow(vec![BoxShadow {
                color: c.shadow.into(),
                offset: point(px(0.0), px(t.size.popover_shadow_offset)),
                blur_radius: px(t.size.popover_shadow_blur),
                spread_radius: px(0.0),
                inset: false,
            }])
            .font_family(t.font.ui.clone())
            .text_color(c.text),
        &t.text.row,
    )
}

/// A menu choice: a mark or icon slot, the label, and a key or value.
pub fn menu_item(
    id: impl Into<SharedString>,
    mark: Option<Svg>,
    label: impl Into<SharedString>,
    right: Option<String>,
) -> Stateful<Div> {
    let t = tokens();
    div()
        .id(id.into())
        .flex()
        .items_center()
        .gap(px(t.space.s10))
        .h(px(t.size.row))
        .px(px(t.space.s10))
        .rounded(px(t.radius.menu_item))
        .cursor_pointer()
        .hover(|el| el.bg(colors().selected))
        .child(div().w(px(t.size.icon)).flex_shrink_0().children(mark))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(label.into()),
        )
        .children(right.map(key_hint))
}

/// A heading inside a menu.
pub fn menu_heading(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .h(px(t.size.menu_heading))
            .px(px(t.space.s10))
            .flex()
            .items_center()
            .text_color(c.muted),
        &t.text.label,
    )
    .child(label.into())
}

/// A rule between menu groups.
pub fn menu_rule() -> Div {
    let (t, c) = (tokens(), colors());
    div().my(px(t.space.s4)).h(px(t.size.hairline)).bg(c.line)
}

pub use super::agent_status::AgentState;

/// Shared colour for an agent state, independent of the surrounding layout.
pub fn agent_color(state: AgentState) -> Rgba {
    let c = colors();
    match state {
        AgentState::NeedsYou | AgentState::Blocked => c.attention_text,
        AgentState::Working | AgentState::Starting => c.accent_text,
        _ => c.muted,
    }
}

/// The same symbol and label wherever a current agent status is shown.
pub fn agent_status(status: &super::agent_status::Status) -> Div {
    let t = tokens();
    div()
        .flex()
        .items_center()
        .gap(px(t.space.s6))
        .child(agent_symbol(shown_state(status.state, status.stale)))
        .child(agent_status_text(status))
}

/// A status label for rows that place the symbol beside the agent's name.
pub fn agent_status_text(status: &super::agent_status::Status) -> Div {
    div()
        .text_color(if status.stale {
            colors().attention_text
        } else {
            agent_color(status.state)
        })
        .child(status.label.clone())
}

/// An agent's state symbol: shape first, colour second.
pub fn agent_symbol(state: AgentState) -> Div {
    let (t, c) = (tokens(), colors());
    let size = t.size.agent_symbol;
    let frame = div()
        .flex_shrink_0()
        .size(px(size))
        .relative()
        .flex()
        .items_center()
        .justify_center();
    let mark = |glyph: &'static str, color: Rgba| {
        text(div().text_color(color), &t.text.key)
            .font_weight(gpui::FontWeight::BOLD)
            .child(glyph)
    };
    match state {
        AgentState::NeedsYou | AgentState::Blocked => frame
            .rounded_full()
            .bg(c.attention)
            .child(mark("!", c.on_attention)),
        AgentState::Working | AgentState::Starting => frame
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .border(px(t.size.minimap_stroke * 1.5))
                    .border_color(c.accent_soft),
            )
            .child(turning_arc(size))
            .child(icon("agent-play", size, c.accent)),
        AgentState::Idle => frame.child(
            div()
                .size(px(size - t.space.s4))
                .rounded_full()
                .border(px(t.size.minimap_stroke * 1.5))
                .border_color(c.faint),
        ),
        AgentState::Offline => frame.child(
            div()
                .w(px(t.space.s8))
                .h(px(t.size.hairline + 0.5))
                .bg(c.faint),
        ),
        AgentState::Unknown | AgentState::Unavailable => frame
            .rounded_full()
            .border(px(t.size.minimap_stroke * 1.5))
            .border_dashed()
            .border_color(c.muted)
            .child(mark("?", c.muted)),
    }
}

/// A review run's mark, the size of [`agent_symbol`]. Running, it turns as a
/// working agent does, with a dot at its centre in place of the play mark;
/// queued, it is a still faint ring and dot.
pub fn review_symbol(running: bool) -> Div {
    let (t, c) = (tokens(), colors());
    let size = t.size.agent_symbol;
    let frame = div()
        .flex_shrink_0()
        .size(px(size))
        .relative()
        .flex()
        .items_center()
        .justify_center();
    let centre = |color: Rgba| div().size(px(t.space.s4)).rounded_full().bg(color);
    if running {
        frame
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded_full()
                    .border(px(t.size.minimap_stroke * 1.5))
                    .border_color(c.accent_soft),
            )
            .child(turning_arc(size))
            .child(centre(c.accent))
    } else {
        frame
            .child(
                div()
                    .absolute()
                    .inset(px(t.space.s2))
                    .rounded_full()
                    .border(px(t.size.minimap_stroke * 1.5))
                    .border_color(c.faint),
            )
            .child(centre(c.faint))
    }
}

/// The still review mark in an agent's glance counts: a ring with a dot.
fn review_mark(color: Rgba) -> Div {
    let t = tokens();
    let size = t.size.glance_icon;
    div()
        .flex_shrink_0()
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(size - t.space.s2))
                .rounded_full()
                .border(px(t.size.minimap_stroke * 1.25))
                .border_color(color)
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(t.space.s2 + 1.0)).rounded_full().bg(color)),
        )
}

/// The machine an agent runs on, beside its name when that is another
/// machine. Offline or gone from the profile, it reads `name · offline` in
/// the attention colour.
pub fn machine_tag(name: &str, offline: bool) -> Div {
    let (t, c) = (tokens(), colors());
    let color = if offline { c.attention_text } else { c.muted };
    let label = if offline {
        format!("{name} · offline")
    } else {
        name.to_owned()
    };
    text(
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .px(px(t.space.s4 + 1.0))
            .h(px(t.size.keycap))
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .rounded(px(t.radius.key))
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .font_family(t.font.mono.clone())
            .text_color(color),
        &t.text.key,
    )
    .child(icon("server", t.size.keycap - t.space.s6, color))
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .child(label),
    )
}

/// Keep each icon and its number together when space runs out.
fn count_line() -> Div {
    let t = tokens();
    let line = t.size.keycap;
    text(
        // One line that wraps what does not fit onto a second, hidden
        // line: an item that does not fit goes whole, the last first.
        // The empty first item lets the first count go too.
        div()
            .min_w_0()
            .h(px(line))
            .overflow_hidden()
            .flex()
            .flex_wrap()
            .justify_end()
            .whitespace_nowrap(),
        &t.text.meta,
    )
    .child(div().w(px(0.)).h(px(line)))
}

fn count_item(mark: impl IntoElement, number: Option<String>, color: Rgba) -> Div {
    let t = tokens();
    div()
        .flex_shrink_0()
        .h(px(t.size.keycap))
        .pl(px(t.space.s8))
        .flex()
        .items_center()
        .gap(px(t.space.s2 + 1.0))
        .text_color(color)
        .child(mark)
        .children(number)
}

/// The agent's own running and queued runs, shown as separate whole items.
pub fn sidebar_run_counts(counts: agent_interface_roster::Background) -> Div {
    let (t, c) = (tokens(), colors());
    let items = [
        (counts.running, "agent-play", c.accent_text),
        (counts.queued, "clock", c.muted),
    ];
    count_line()
        .max_w(relative(0.55))
        .children(
            items
                .into_iter()
                .filter(|(n, _, _)| *n > 0)
                .map(|(n, glyph, color)| {
                    count_item(
                        icon(glyph, t.size.glance_icon, color),
                        Some(n.to_string()),
                        color,
                    )
                }),
        )
}

/// What an agent's row counts of everything under it: each item an icon and
/// a number, drawn open or folded. Where the row is too narrow, whole items
/// give way, browsers first and reviews last; a number is never cut.
pub fn glance_counts(counts: &super::agent_groups::Counts) -> Option<Div> {
    use super::agent_groups::{Glance, Tone};
    let (t, c) = (tokens(), colors());
    let items = counts.items();
    if items.is_empty() {
        return None;
    }
    let size = t.size.glance_icon;
    Some(
        count_line().children(items.into_iter().map(|(glance, number, tone)| {
            let color = match tone {
                Tone::Muted => c.muted,
                Tone::Accent => c.accent_text,
                Tone::Attention => c.attention_text,
            };
            let mark = match glance {
                Glance::Reviews => review_mark(color).into_any_element(),
                Glance::Members => icon("users", size, color).into_any_element(),
                Glance::Browsers => icon("globe", size, color).into_any_element(),
            };
            count_item(mark, number.map(|n| n.to_string()), color)
        })),
    )
}

/// A tab's layout thumbnail: one frame, split once or more.
pub fn minimap(panes: usize, color: Rgba) -> Div {
    let t = tokens();
    let line = |vertical: bool| {
        let el = div().flex_shrink_0().bg(color);
        if vertical {
            el.w(px(t.size.minimap_stroke)).h_full()
        } else {
            el.h(px(t.size.minimap_stroke)).w_full()
        }
    };
    let frame = div()
        .flex_shrink_0()
        .w(px(t.size.minimap_width))
        .h(px(t.size.minimap_height))
        .rounded(px(t.radius.key / 2.0))
        .border(px(t.size.minimap_stroke))
        .border_color(color)
        .flex();
    match panes {
        0 | 1 => frame,
        2 => frame
            .child(div().flex_1())
            .child(line(true))
            .child(div().flex_1()),
        _ => frame.child(div().flex_1()).child(line(true)).child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .child(div().flex_1())
                .child(line(false))
                .child(div().flex_1()),
        ),
    }
}

/// An icon tile above an empty or error message.
pub fn empty_tile(name: &str, fill: Rgba, color: Rgba) -> Div {
    let t = tokens();
    div()
        .flex_shrink_0()
        .size(px(t.size.empty_icon))
        .rounded(px(t.radius.popover))
        .bg(fill)
        .flex()
        .items_center()
        .justify_center()
        .child(icon(name, t.size.icon_large + t.space.s2, color))
}

/// A centred empty or error state: tile, title, explanation, actions.
pub fn empty_state(tile: Div, title: impl Into<SharedString>, body: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(t.space.s10))
        .p(px(t.space.s24))
        .text_center()
        .child(tile)
        .child(text(div().text_color(c.text), &t.text.empty_title).child(title.into()))
        .child(
            text(
                div().max_w(px(t.size.empty_width)).text_color(c.muted),
                &t.text.body,
            )
            .child(body),
        )
}

/// A text field's frame, outlined in the accent while it has focus.
pub fn field_frame(focused: bool) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.jump_field))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .bg(c.field)
            .border(px(t.size.hairline))
            .text_color(c.muted),
        &t.text.body,
    )
    .when(focused, |el| el.border_color(c.accent))
    .when(!focused, |el| el.border_color(c.line))
}

// ---------------------------------------------------------------- shared panel and chooser rows
//
// What the panel and the new pane both draw: the agents tree's lines and how
// they nest, the slot beside a row's text, and a one-line tooltip. Each view
// keeps its own frames, handlers and selection.

/// A tooltip: one line, or wrapped to its `max_width` when it has one.
pub struct Tip {
    text: SharedString,
    max_width: Option<f32>,
}

impl Tip {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            max_width: None,
        }
    }

    /// The same tip, wrapped to at most `width`.
    pub fn max_width(self, width: f32) -> Self {
        Self {
            max_width: Some(width),
            ..self
        }
    }
}

impl Render for Tip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        menu()
            .when_some(self.max_width, |el, width| el.max_w(px(width)))
            .child(self.text.clone())
    }
}

/// A slot the size of an agent symbol, holding `child` at its centre.
pub fn symbol_slot(child: impl IntoElement) -> Div {
    div()
        .flex_shrink_0()
        .size(px(tokens().size.agent_symbol))
        .flex()
        .items_center()
        .justify_center()
        .child(child)
}

/// A 14 px icon in the place of a 16 px agent symbol.
pub fn icon_slot(name: &str) -> Div {
    let (t, c) = (tokens(), colors());
    symbol_slot(icon(name, t.size.icon, c.muted))
}

/// The state an agent's symbol shows: a stale one shows as Unknown, never
/// as current.
pub fn shown_state(state: AgentState, stale: bool) -> AgentState {
    if stale { AgentState::Unknown } else { state }
}

/// A row of the agents tree, indented one level for each `depth`, with a
/// hairline per level joining it to the symbol of the row it sits under.
/// `lead` is what a top-level row has before its symbol besides its
/// padding, such as a chevron's slot. The first `continued` levels' lines
/// go on from the row above, up through the list's `gap`; the others start
/// at this row's top.
pub fn nested(
    depth: usize,
    row: AnyElement,
    lead: f32,
    (gap, continued): (f32, usize),
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    if depth == 0 {
        return row;
    }
    let mut wrapper = div().relative().flex_shrink_0();
    let mut at = 0.0;
    for level in 1..=depth {
        // Under the symbol's middle.
        let lead = t.space.s10 + t.size.agent_symbol / 2.0 - t.size.hairline
            + if level == 1 { lead } else { 0.0 };
        wrapper = wrapper.child(
            div()
                .absolute()
                .top(px(if level <= continued { -gap } else { 0.0 }))
                .bottom_0()
                .left(px(at + lead))
                .w(px(t.size.hairline))
                .bg(c.line_strong),
        );
        at += lead + t.space.s4 + t.size.hairline;
    }
    wrapper.pl(px(at)).child(row).into_any_element()
}

/// A review, browser or swarm line of the agents tree: its symbol, and its
/// label in its colour, which each view lays out beside its own meta. An
/// agent's and a member's rows differ by view, so they have none here.
pub fn tree_line(line: &super::agent_groups::Row) -> Option<(Div, Div)> {
    use super::agent_groups::Row;
    let c = colors();
    let label = |label: &str, color: Rgba| div().text_color(color).child(label.to_owned());
    match line {
        Row::Review { review, .. } => Some((
            review_symbol(review.running),
            label(
                &review.reviewer,
                if review.running { c.text } else { c.muted },
            ),
        )),
        Row::Browser { label: host, .. } => Some((icon_slot("globe"), label(host, c.text_2))),
        Row::Swarm { name, .. } => Some((icon_slot("users"), label(name, c.text_2))),
        Row::Agent { .. } | Row::Member { .. } => None,
    }
}

// ---------------------------------------------------------------- live note and menu dismissal
//
// What the Access and Connections views share outside their own layouts:
// the header note saying when their records were read, and the guard that
// keeps a press outside a menu from opening it again on its own button.

/// A "● live from Agent Backbone · read 10:31" note for the right of a
/// view's header, for records read at `at`; [`live_note`] has no time.
pub fn live_read_note(at: &str) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .text_color(c.muted)
            .child(dot(c.ok))
            .child(format!("live from Agent Backbone · read {at}")),
        &t.text.meta,
    )
}

/// How long after a press outside closes a menu that press may still reach
/// the menu's own button as a click.
const MENU_DISMISS: std::time::Duration = std::time::Duration::from_millis(400);

/// Whether a press outside closed `menu` a moment ago, so the same press,
/// reaching its button as a click, only closes it. The record is taken.
pub fn just_dismissed<M: PartialEq>(
    dismissed: &mut Option<(M, std::time::Instant)>,
    menu: M,
) -> bool {
    dismissed
        .take()
        .is_some_and(|(closed, at)| closed == menu && at.elapsed() < MENU_DISMISS)
}

// ---------------------------------------------------------------- views
//
// The pieces Backbone views are built from. Each view composes these, so a
// view never styles its own headings, controls, bars or footers.

/// A view's 28 px header: its icon in the accent and its title. Callers add
/// the subtitle and any controls on the right.
pub fn view_header(name: &str, title: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .cursor(gpui::CursorStyle::OpenHand)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.pane_header))
            .px(px(t.space.s12))
            .border_b(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.muted)
            .overflow_hidden()
            .whitespace_nowrap(),
        &t.text.status,
    )
    .child(icon(name, t.size.icon - 1.0, c.accent))
    .child(
        div()
            .text_color(c.text)
            .font_weight(t.text.row_selected.weight())
            .child(title.into()),
    )
}

/// A back button: a chevron and where it returns to.
pub fn back_button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.chip + t.space.s4))
            .pl(px(t.space.s6))
            .pr(px(t.space.s8 + 1.0))
            .rounded(px(t.radius.icon_button))
            .bg(c.hover)
            .text_color(c.text_2)
            .cursor_pointer()
            .hover(|el| el.bg(colors().selected)),
        &t.text.status,
    )
    .child(icon("chevron-left", t.size.icon - 1.0, c.text_2))
    .child(label.into())
}

/// A rounded tag, such as a skill's or agent's tag.
pub fn pill(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .px(px(t.space.s6 + 1.0))
            .rounded(px(t.radius.pill))
            .bg(c.selected)
            .text_color(c.text_2),
        &t.text.meta,
    )
    .child(label.into())
}

/// How a [`tag`] pill reads: what delivers a thing to an agent.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Everyone, or a plain fact such as a CLI: neutral fill.
    Plain,
    /// A tag: the accent tint.
    Tag,
    /// Given by name, or otherwise secondary: an outline only.
    Quiet,
    /// Waiting on the person: the attention tint.
    Attention,
    /// Finished: an outline with the text in `ok`.
    Done,
}

/// A pill naming how something is delivered: `all`, a tag, `direct`.
pub fn tag(label: impl Into<SharedString>, tone: Tone) -> Div {
    let (t, c) = (tokens(), colors());
    let pill = text(
        div()
            .flex_shrink_0()
            .px(px(t.space.s6 + 1.0))
            .rounded(px(t.radius.pill))
            .border(px(t.size.hairline))
            .whitespace_nowrap(),
        &t.text.meta,
    );
    match tone {
        Tone::Plain => pill
            .bg(c.selected)
            .border_color(c.selected)
            .text_color(c.text),
        Tone::Tag => pill
            .bg(c.accent_soft)
            .border_color(gpui::transparent_black())
            .text_color(c.accent_text),
        Tone::Quiet => pill.border_color(c.line_strong).text_color(c.muted),
        Tone::Attention => pill
            .bg(c.attention_soft)
            .border_color(gpui::transparent_black())
            .text_color(c.attention_text),
        Tone::Done => pill.border_color(c.line_strong).text_color(c.ok),
    }
    .child(label.into())
}

/// A tag's card: the tag and how many agents carry it on the left, and
/// labelled lines of what it brings on the right. `lines` pairs a label with
/// mono names; an empty list shows a dash.
pub fn tag_card(
    id: impl Into<SharedString>,
    tag_pill: Div,
    carried: impl Into<SharedString>,
    lines: &[(&'static str, Vec<String>)],
    special: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let mut right = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(t.space.s6));
    for (label, names) in lines {
        right = right.child(
            div()
                .flex()
                .items_baseline()
                .gap(px(t.space.s8))
                .child(
                    text(
                        div()
                            .flex_shrink_0()
                            .w(px(t.size.view_choice + t.space.s6))
                            .text_color(c.muted),
                        &t.text.label,
                    )
                    .child(*label),
                )
                .child(
                    text(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .gap_x(px(t.space.s10))
                            .gap_y(px(t.space.s4))
                            .font_family(t.font.mono.clone())
                            .text_color(if names.is_empty() { c.muted } else { c.text_2 }),
                        &t.text.meta,
                    )
                    .when(names.is_empty(), |el| el.child("—"))
                    .children(names.iter().map(|name| div().child(name.clone()))),
                ),
        );
    }
    div()
        .id(id.into())
        .flex()
        .flex_shrink_0()
        .gap(px(t.space.s14))
        .px(px(t.space.s12))
        .py(px(t.space.s10 + 1.0))
        .rounded(px(t.radius.slot))
        .border(px(t.size.hairline))
        .border_color(c.line_strong)
        .when(special, |el| el.bg(c.panel))
        .cursor_pointer()
        .hover(|el| el.bg(colors().hover))
        .child(
            div()
                .flex_shrink_0()
                .w(px(t.size.tag_card_label))
                .flex()
                .flex_col()
                .items_start()
                .gap(px(t.space.s4))
                .child(tag_pill)
                .child(text(div().text_color(c.muted), &t.text.meta).child(carried.into())),
        )
        .child(right)
}

// ---------------------------------------------------------------- grouped lists
//
// How a view lays out a list people browse: a padded page, major sections
// with a title, subgroups with a small label, and rows on rounded cards. A
// row holds one line; longer text belongs in the reader.

/// The scrolling page of a grouped list: padded, with a centred column no
/// wider than reads well. Add sections to the returned column.
pub fn grouped_page(id: impl Into<SharedString>, column: Div) -> Stateful<Div> {
    let t = tokens();
    div()
        .id(id.into())
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(t.space.s20))
        .pt(px(t.space.s8))
        .pb(px(t.space.s24))
        .flex()
        // The column keeps its own height so the page can scroll through it.
        .items_start()
        .justify_center()
        .child(
            column
                .w_full()
                .max_w(px(t.size.grouped_width))
                .flex()
                .flex_col(),
        )
}

/// A major section of a grouped list: its title and, under it, one line
/// saying what the section holds.
pub fn group_title(title: impl Into<SharedString>, note: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    let note: SharedString = note.into();
    div()
        .flex()
        .flex_shrink_0()
        .flex_col()
        .gap(px(t.space.s2))
        .px(px(t.space.s4))
        .pt(px(t.space.s20))
        .pb(px(t.space.s8))
        .child(text(div().text_color(c.text), &t.text.group_title).child(title.into()))
        .when(!note.is_empty(), |el| {
            el.child(text(div().text_color(c.muted), &t.text.status).child(note))
        })
}

/// A subgroup's label above its card: a label, which may be a pill, and a
/// note after it.
pub fn group_label(label: impl IntoElement, note: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .px(px(t.space.s4))
            .pt(px(t.space.s12))
            .pb(px(t.space.s6))
            .text_color(c.muted)
            .overflow_hidden()
            .whitespace_nowrap(),
        &t.text.status,
    )
    .child(label)
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .child(note.into()),
    )
}

/// The rounded card a subgroup's rows sit on.
pub fn group_card() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .flex_col()
        .rounded(px(t.radius.popover))
        .bg(c.panel)
        .border(px(t.size.hairline))
        .border_color(c.line)
        .overflow_hidden()
}

/// One line on a [`group_card`]: an optional leading mark, a name, what it
/// says on the right and a chevron. Rows after the first are separated by a
/// hairline.
pub fn group_row(
    id: impl Into<SharedString>,
    first: bool,
    leading: Option<AnyElement>,
    name: impl Into<SharedString>,
    trailing: impl IntoElement,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .h(px(t.size.group_row))
            .px(px(t.space.s14))
            .when(!first, |el| {
                el.border_t(px(t.size.hairline)).border_color(c.line)
            })
            .cursor_pointer()
            .hover(|el| el.bg(colors().hover)),
        &t.text.row,
    )
    .children(leading)
    .child(
        div()
            .flex_shrink_0()
            .max_w(relative(0.6))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .font_family(t.font.mono.clone())
            .text_color(c.text)
            .child(name.into()),
    )
    .child(
        text(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .justify_end()
                .items_center()
                .gap(px(t.space.s6))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_color(c.muted),
            &t.text.meta,
        )
        .child(trailing),
    )
    .child(icon("chevron-right", t.size.icon - 2.0, c.faint))
}

/// A quiet line inside a grouped list, for what a section does not list.
pub fn group_note(note: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .px(px(t.space.s4))
            .py(px(t.space.s6))
            .text_color(c.muted),
        &t.text.status,
    )
    .child(note.into())
}

/// A round tile holding a position, such as a policy's place in a brief.
pub fn number_tile(number: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .size(px(t.size.chip))
            .rounded_full()
            .bg(c.hover)
            .flex()
            .items_center()
            .justify_center()
            .font_family(t.font.mono.clone())
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(number.into())
}

/// A tinted panel holding a document's or agent's summary.
pub fn info_card() -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .flex_col()
            .gap(px(t.space.s10))
            .px(px(t.space.s14))
            .py(px(t.space.s12))
            .rounded(px(t.radius.slot))
            .bg(c.panel)
            .border(px(t.size.hairline))
            .border_color(c.line),
        &t.text.status,
    )
}

/// A view's section heading: an uppercase label, and a note on the right.
pub fn view_heading(label: impl Into<SharedString>, note: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_end()
            .justify_between()
            .gap(px(t.space.s8))
            .h(px(t.size.pane_header))
            .px(px(t.space.s8))
            .pb(px(t.space.s6))
            .text_color(c.muted),
        &t.text.label,
    )
    .child(label.into())
    .child(text(div().overflow_hidden().whitespace_nowrap(), &t.text.meta).child(note.into()))
}

/// The row of controls under a view's header.
pub fn view_toolbar() -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.view_toolbar))
            .px(px(t.space.s12))
            .border_b(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.muted),
        &t.text.status,
    )
}

/// A view's bottom row: keys with what they do, then a note on the right.
pub fn view_footer(hints: &[(&'static str, &'static str)], note: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    let mut footer = text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s16))
            .h(px(t.size.view_footer))
            .px(px(t.space.s14))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.muted)
            .overflow_hidden()
            .whitespace_nowrap(),
        &t.text.meta,
    );
    for (key, action) in hints {
        footer = footer.child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s4))
                .child(key_hint(*key).text_color(c.text_2))
                .child(*action),
        );
    }
    footer.child(div().flex_1()).child(note.into())
}

/// A pill that filters a list; filled while it is on.
pub fn chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.size.chip))
            .px(px(t.space.s10))
            .rounded(px(t.radius.pill))
            .border(px(t.size.hairline))
            .cursor_pointer(),
        &t.text.meta,
    )
    .when(on, |el| {
        el.bg(c.selected)
            .border_color(c.selected)
            .text_color(c.text)
    })
    .when(!on, |el| {
        el.border_color(c.line_strong)
            .text_color(c.muted)
            .hover(|el| el.text_color(colors().text))
    })
    .child(label.into())
}

/// The frame of a segmented control; its children are [`segment`]s.
pub fn segments() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .gap(px(t.size.hairline))
        .p(px(t.space.s2))
        .rounded(px(t.radius.icon_button))
        .bg(c.panel)
}

/// One choice in a segmented control.
pub fn segment(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex()
            .items_center()
            .h(px(t.size.chip - t.space.s4))
            .px(px(t.space.s10))
            .rounded(px(t.radius.key))
            .cursor_pointer(),
        &t.text.meta,
    )
    .when(on, |el| el.bg(c.selected).text_color(c.text))
    .when(!on, |el| {
        el.text_color(c.muted)
            .hover(|el| el.text_color(colors().text))
    })
    .child(label.into())
}

/// An on and off switch: the accent track with the knob at the end when on.
pub fn switch(id: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex_shrink_0()
        .w(px(t.size.slot + t.space.s4))
        .h(px(t.space.s20))
        .p(px(t.space.s2))
        .rounded_full()
        .flex()
        .cursor_pointer()
        .when(on, |el| el.justify_end().bg(c.accent))
        .when(!on, |el| el.bg(c.line_strong))
        .child(div().size(px(t.space.s16)).rounded_full().bg(gpui::white()))
}

/// A short bar filled to `fraction` of its width.
pub fn meter(fraction: f32, color: Rgba) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex_1()
        .min_w_0()
        .h(px(t.size.meter))
        .rounded(px(t.size.meter / 2.0))
        .bg(c.selected)
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(gpui::relative(fraction.clamp(0.0, 1.0)))
                .rounded(px(t.size.meter / 2.0))
                .bg(color),
        )
}

/// A bar split into coloured parts by their shares of the whole.
pub fn stacked_meter(parts: &[(f32, Rgba)]) -> Div {
    let t = tokens();
    let total: f32 = parts.iter().map(|(share, _)| share.max(0.0)).sum();
    let mut bar = div()
        .flex()
        .w_full()
        .h(px(t.size.meter_large))
        .gap(px(t.space.s2))
        .rounded(px(t.size.meter_large / 2.0))
        .overflow_hidden();
    for (share, color) in parts {
        if *share > 0.0 && total > 0.0 {
            bar = bar.child(
                div()
                    .h_full()
                    .flex_grow(*share / total)
                    .flex_basis(px(0.0))
                    .bg(*color),
            );
        }
    }
    bar
}

/// A legend entry: a colour swatch, its label and its value.
pub fn legend(color: Rgba, label: impl Into<SharedString>, value: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .items_center()
        .gap(px(t.space.s6))
        .text_color(c.muted)
        .child(
            div()
                .size(px(t.size.dot + t.space.s2 + 1.0))
                .rounded(px(t.space.s2))
                .bg(color),
        )
        .child(label.into())
        .child(div().text_color(c.text).child(value.into()))
}

/// A small mono badge, such as the CLI an agent runs in.
pub fn badge(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .px(px(t.space.s4 + 1.0))
            .h(px(t.size.keycap))
            .flex()
            .items_center()
            .rounded(px(t.radius.key))
            .bg(c.hover)
            .font_family(t.font.mono.clone())
            .text_color(c.muted),
        &t.text.key,
    )
    .child(label.into())
}

/// The machine a thing is on: a server icon and its name in a small mono
/// badge.
pub fn machine_chip(name: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .px(px(t.space.s4 + 1.0))
            .h(px(t.size.keycap))
            .rounded(px(t.radius.key))
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .font_family(t.font.mono.clone())
            .text_color(c.muted),
        &t.text.key,
    )
    .child(icon("server", t.size.icon - 4.0, c.muted))
    .child(name.into())
}

/// An agent's mark: the first letter of its name, upper case, on a round
/// tint chosen from the name.
pub fn agent_mark(name: &str, size: f32) -> Div {
    let (t, c) = (tokens(), colors());
    let hash = name.bytes().fold(0u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    let tint = [c.info, c.violet, c.green, c.accent][hash as usize % 4];
    let letter = name
        .chars()
        .next()
        .map_or_else(|| "?".to_owned(), |ch| ch.to_uppercase().collect());
    text(
        div()
            .flex_shrink_0()
            .size(px(size))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(Rgba { a: 0.2, ..tint })
            .text_color(tint),
        if size < t.size.access_mark_large {
            &t.text.meta
        } else {
            &t.text.body
        },
    )
    .font_weight(t.text.label.weight())
    .child(letter)
}

/// A view's bottom row with a note on the left and another, in mono, on the
/// right, such as the command that shows the same thing.
pub fn note_footer(note: impl Into<SharedString>, aside: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s12))
            .h(px(t.size.view_footer))
            .px(px(t.space.s14))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.muted)
            .overflow_hidden()
            .whitespace_nowrap(),
        &t.text.meta,
    )
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .child(note.into()),
    )
    .child(text(div().font_family(t.font.mono.clone()), &t.text.key).child(aside.into()))
}

/// A row of the new-pane views list: a glyph tile, a label and description,
/// what it covers and its number key. Selected rows take the accent tile and
/// ring.
pub fn view_choice(
    id: impl Into<SharedString>,
    glyph: &'static str,
    label: impl Into<SharedString>,
    description: impl Into<SharedString>,
    scope: impl Into<SharedString>,
    key: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    choice_frame(id, selected)
        .h(px(t.size.view_choice))
        .gap(px(t.space.s12))
        .child(
            text(
                div()
                    .flex_shrink_0()
                    .size(px(t.size.view_tile))
                    .rounded(px(t.radius.row))
                    .bg(if selected { c.accent_soft } else { c.selected })
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(t.font.mono.clone())
                    .text_color(if selected { c.accent_text } else { c.text_2 }),
                &t.text.row,
            )
            .child(glyph),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s2))
                .child(text(div().text_color(c.text), &t.text.row_selected).child(label.into()))
                .child(
                    text(
                        div()
                            .text_color(c.muted)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis(),
                        &t.text.meta,
                    )
                    .child(description.into()),
                ),
        )
        .child(text(div().flex_shrink_0().text_color(c.muted), &t.text.meta).child(scope.into()))
        .child(choice_key(key))
}

/// The frame of a chooser row: transparent, or filled with the accent ring
/// when selected.
pub fn choice_frame(id: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s10))
        .h(px(t.size.choice_row))
        .px(px(t.space.s10))
        .rounded(px(t.radius.row))
        .relative()
        .cursor_pointer()
        .when(selected, |el| {
            el.bg(c.selected).child(selection_ring(t.radius.row, 0.0))
        })
        .when(!selected, |el| el.hover(|el| el.bg(colors().hover)))
}

/// A chooser row's number key, right-aligned.
pub fn choice_key(key: impl Into<SharedString>) -> Div {
    let t = tokens();
    key_hint(key)
        .w(px(t.size.agent_symbol))
        .flex()
        .justify_end()
}

/// One of the two buttons atop the new-pane chooser: an icon, a label and its
/// key. `on` shows it in the accent while its list is open.
pub fn choice_button(
    id: impl Into<SharedString>,
    name: &str,
    label: impl Into<SharedString>,
    key: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let color = if on { c.accent_text } else { c.text };
    text(
        div()
            .id(id.into())
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(t.space.s10))
            .h(px(t.size.choice_button))
            .px(px(t.space.s14))
            .rounded(px(t.radius.slot))
            .border(px(t.size.hairline))
            .cursor_pointer()
            .text_color(color),
        &t.text.workspace,
    )
    .font_weight(t.text.row_selected.weight())
    .when(on, |el| el.bg(c.accent_soft).border_color(c.focus))
    .when(!on, |el| {
        el.bg(c.field)
            .border_color(c.line_strong)
            .hover(|el| el.bg(colors().hover))
    })
    .child(icon(
        name,
        t.size.icon + 1.0,
        if on { c.accent_text } else { c.muted },
    ))
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .child(label.into()),
    )
    .child(key_hint(key).text_color(if on { c.accent_text } else { c.muted }))
}

/// The chooser's filter field frame.
pub fn filter_frame() -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.filter))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .bg(c.panel)
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .text_color(c.muted),
        &t.text.row,
    )
    .child(icon("search", t.size.icon, c.muted))
}

/// A centred row of keys and what they do, then a closing note.
pub fn hint_bar(hints: &[(&'static str, SharedString)], note: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    let mut bar = text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap(px(t.space.s16))
            .h(px(t.size.hint_bar))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.muted)
            .overflow_hidden()
            .whitespace_nowrap(),
        &t.text.meta,
    );
    for (key, action) in hints {
        bar = bar.child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s4))
                .child(key_hint(*key).text_color(c.text_2))
                .child(action.clone()),
        );
    }
    bar.child(note.into())
}

/// A label and its value, one line of an agent's facts.
pub fn fact(label: impl Into<SharedString>, value: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .gap(px(t.space.s12))
            .min_h(px(t.size.keycap + t.space.s4)),
        &t.text.body,
    )
    .child(
        div()
            .flex_shrink_0()
            .w(px(t.size.fact_label))
            .text_color(c.muted)
            .child(label.into()),
    )
    .child(div().flex_1().min_w_0().text_color(c.text_2).child(value))
}

// ---------------------------------------------------------------- records
//
// Authored records from Agent Backbone: the rows that list them and the
// pieces their readers are made of.

/// Where an agent stopped: a still accent ring around a square, the working
/// mark without its turning arc.
pub fn stopped_symbol() -> Div {
    let (t, c) = (tokens(), colors());
    let size = t.size.agent_symbol;
    div()
        .flex_shrink_0()
        .size(px(size))
        .rounded_full()
        .border(px(t.size.minimap_stroke * 1.5))
        .border_color(c.accent)
        .flex()
        .items_center()
        .justify_center()
        .child(div().size(px(size / 3.0)).rounded(px(1.0)).bg(c.accent))
}

/// A finished record's mark: an `ok` ring with a check. Other report states
/// use [`agent_symbol`].
pub fn done_symbol() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex_shrink_0()
        .size(px(t.size.agent_symbol))
        .rounded_full()
        .border(px(t.size.minimap_stroke * 1.5))
        .border_color(c.ok)
        .flex()
        .items_center()
        .justify_center()
        .child(icon("step-check", t.size.agent_symbol * 9.0 / 16.0, c.ok))
}

/// A "● live from Agent Backbone" note for the right of a view's header.
pub fn live_note() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .items_center()
        .gap(px(t.space.s8))
        .child(div().flex_1())
        .child(dot(c.ok))
        .child("live from Agent Backbone")
}

/// A selected row inside a card: the selected fill with an inset focus ring.
fn card_selected<E: Styled>(element: E) -> E {
    let (t, c) = (tokens(), colors());
    element.bg(c.selected).shadow(vec![BoxShadow {
        color: c.focus.into(),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(0.0),
        spread_radius: px(t.size.focus_ring),
        inset: true,
    }])
}

/// A record's age in the mono key style, right-aligned in its column.
fn age(label: impl Into<SharedString>) -> Div {
    let t = tokens();
    key_hint(label)
        .w(px(t.size.record_age))
        .flex()
        .justify_end()
}

/// One update on a [`group_card`]: its state mark, author, summary, a tag
/// for its state, its age and a chevron. An update the person has not opened
/// shows its summary in `text` at the selected weight.
#[allow(clippy::too_many_arguments)]
pub fn record_row(
    id: impl Into<SharedString>,
    first: bool,
    unseen: bool,
    mark: Div,
    who: impl Into<SharedString>,
    summary: impl Into<SharedString>,
    state: Div,
    ago: impl Into<SharedString>,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .h(px(t.size.group_row))
            .px(px(t.space.s14))
            .when(!first, |el| {
                el.border_t(px(t.size.hairline)).border_color(c.line)
            })
            .cursor_pointer()
            .text_color(c.text_2),
        &t.text.row,
    )
    .hover(|el| el.bg(colors().hover))
    .child(mark)
    .child(
        div()
            .flex_shrink_0()
            .w(px(t.size.record_who))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .font_family(t.font.mono.clone())
            .text_color(c.text)
            .child(who.into()),
    )
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .when(unseen, |el| {
                el.text_color(c.text)
                    .font_weight(t.text.row_selected.weight())
            })
            .child(summary.into()),
    )
    .child(state)
    .child(age(ago))
    .child(icon("chevron-right", t.size.icon - 2.0, c.faint))
}

/// One answer on a [`group_card`]: who answered, the question over how the
/// answer begins, an optional tag, its age and a chevron. An answer the person
/// has not opened shows its question in `text` at the selected weight.
#[allow(clippy::too_many_arguments)]
pub fn question_row(
    id: impl Into<SharedString>,
    first: bool,
    unseen: bool,
    who: impl Into<SharedString>,
    question: impl Into<SharedString>,
    answer: impl Into<SharedString>,
    note: Option<Div>,
    ago: impl Into<SharedString>,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let line = || {
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
    };
    div()
        .id(id.into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s10))
        .h(px(t.size.question_row))
        .px(px(t.space.s14))
        .when(!first, |el| {
            el.border_t(px(t.size.hairline)).border_color(c.line)
        })
        .cursor_pointer()
        .hover(|el| el.bg(colors().hover))
        .child(unseen_mark(unseen))
        .child(
            text(
                line()
                    .flex_shrink_0()
                    .w(px(t.size.record_who))
                    .font_family(t.font.mono.clone())
                    .text_color(c.text),
                &t.text.row,
            )
            .child(who.into()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s2))
                .child(
                    text(
                        line().text_color(if unseen { c.text } else { c.text_2 }),
                        if unseen {
                            &t.text.row_selected
                        } else {
                            &t.text.row
                        },
                    )
                    .child(question.into()),
                )
                .child(text(line().text_color(c.muted), &t.text.status).child(answer.into())),
        )
        .children(note)
        .child(age(ago))
        .child(icon("chevron-right", t.size.icon - 2.0, c.faint))
}

/// A record the person has not opened: an accent dot; otherwise the same
/// space left empty, so rows stay aligned.
pub fn unseen_mark(unseen: bool) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex_shrink_0()
        .size(px(t.size.dot))
        .rounded_full()
        .when(unseen, |el| el.bg(c.accent))
}

/// A row of [`shelf_card`]s, three to a line.
pub fn shelf() -> Div {
    let t = tokens();
    div()
        .grid()
        .grid_cols(3)
        .gap(px(t.space.s10))
        .flex_shrink_0()
}

/// A document or workbook on a shelf: its icon on a tile and its tags, the title on up to two
/// lines, and the author, age and size at the bottom.
pub fn shelf_card(
    id: impl Into<SharedString>,
    name: &str,
    tags: Vec<AnyElement>,
    title: impl Into<SharedString>,
    who: impl Into<SharedString>,
    ago: impl Into<SharedString>,
    size: impl Into<SharedString>,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex()
        .flex_col()
        .gap(px(t.space.s10))
        .min_h(px(t.size.shelf_card))
        .p(px(t.space.s14))
        .rounded(px(t.radius.popover))
        .bg(c.panel)
        .border(px(t.size.hairline))
        .border_color(c.line)
        .relative()
        .cursor_pointer()
        .hover(|el| el.bg(colors().hover))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    div()
                        .flex_shrink_0()
                        .size(px(t.size.view_tile))
                        .rounded(px(t.radius.row))
                        .bg(c.selected)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(name, t.size.icon, c.text_2)),
                )
                .child(div().flex_1())
                .children(tags),
        )
        .child(text(div().text_color(c.text).line_clamp(2), &t.text.workspace).child(title.into()))
        .child(
            text(
                div()
                    .mt_auto()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .text_color(c.muted),
                &t.text.meta,
            )
            .child(
                div()
                    .font_family(t.font.mono.clone())
                    .text_color(c.text_2)
                    .child(who.into()),
            )
            .child("·")
            .child(ago.into())
            .child(div().flex_1())
            .child(key_hint(size)),
        )
}

/// A shelf card's pin: in the accent while pinned. A click on it does not
/// open the card.
pub fn pin_button(id: impl Into<SharedString>, pinned: bool) -> Stateful<Div> {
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
        .hover(|el| el.bg(colors().selected))
        // The card does not take a press that starts here, even if the
        // pointer leaves the pin before it is released.
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(icon(
            "pin",
            t.size.icon,
            if pinned { c.accent_text } else { c.muted },
        ))
}

// A plan: one card per agent on the list, its steps on a track and what
// they wait on as short tags; an opened plan draws the same steps as a graph.

/// Where a step stands in its plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Done,
    /// Being worked on now.
    Now,
    /// Where the agent stopped: the step it was on while it is not working.
    Stopped,
    /// Waiting on someone or something.
    Waits,
    /// Still to come.
    Ahead,
}

/// A step's mark: a check in `ok` once done, the turning arc while now, a
/// still accent ring with a square where the agent stopped, a faint ring
/// ahead, and "!" on the attention fill while it waits.
pub fn step_dot(step: Step) -> Div {
    let (t, c) = (tokens(), colors());
    let size = t.size.plan_dot;
    let frame = div()
        .flex_shrink_0()
        .size(px(size))
        .relative()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center();
    let ring = |frame: Div, color| {
        frame
            .border(px(t.size.minimap_stroke * 1.5))
            .border_color(color)
    };
    match step {
        Step::Done => ring(frame, c.ok).child(icon("step-check", size * 2.0 / 3.0, c.ok)),
        Step::Now => ring(frame, c.accent_soft).child(turning_arc(size)),
        Step::Stopped => {
            ring(frame, c.accent).child(div().size(px(size / 3.0)).rounded(px(1.0)).bg(c.accent))
        }
        Step::Ahead => ring(frame, c.faint),
        Step::Waits => frame.bg(c.attention).child(
            text(
                div()
                    .font_family(t.font.mono.clone())
                    .text_color(c.on_attention),
                &t.text.step_mark,
            )
            .child("!"),
        ),
    }
}

/// The accent arc that turns around a working mark of `size`.
fn turning_arc(size: f32) -> Div {
    let turn = ARC_STEP.load(Ordering::Relaxed) as f32 / ARC_STEPS as f32;
    div()
        .absolute()
        .inset_0()
        .child(
            icon("agent-arc", size, colors().accent)
                .with_transformation(Transformation::rotate(percentage(turn))),
        )
        .child(gpui::canvas(
            |_, window, cx| {
                if window.visibility() == gpui::WindowVisibility::Visible && !cx.reduce_motion() {
                    turn_arcs_in(window.current_view(), cx);
                }
            },
            |_, _, _, _| (),
        ))
}

/// Positions in one turn of the working-agent arc.
const ARC_STEPS: u32 = 24;
static ARC_STEP: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// Views that drew a working-agent arc, and whether the clock is running.
    static ARC_VIEWS: RefCell<(HashSet<gpui::EntityId>, bool)> = RefCell::default();
}

/// Keep the arc in `view` turning. A frame-driven animation redraws its view
/// and every ancestor at the display's refresh rate, which for an arc in the
/// sidebar is the whole window; this clock moves the arc one position at a
/// time and wakes only the views that show one. It stops when none does.
fn turn_arcs_in(view: gpui::EntityId, cx: &mut gpui::App) {
    let start = ARC_VIEWS.with_borrow_mut(|(views, running)| {
        views.insert(view);
        !std::mem::replace(running, true)
    });
    if !start {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            // Read each time: a theme can change the timing while it runs.
            let step = std::time::Duration::from_millis(
                (tokens().motion.spinner_ms / ARC_STEPS as f32) as u64,
            );
            cx.background_executor().timer(step).await;
            let views = ARC_VIEWS.with_borrow_mut(|(views, running)| {
                *running = !views.is_empty();
                std::mem::take(views)
            });
            if views.is_empty() {
                break;
            }
            ARC_STEP.store(
                (ARC_STEP.load(Ordering::Relaxed) + 1) % ARC_STEPS,
                Ordering::Relaxed,
            );
            cx.update(|cx| views.into_iter().for_each(|view| cx.notify(view)));
        }
    })
    .detach();
}

/// One step on a plan card's track: its mark and name, done in `muted`, now
/// on the accent tint, stopped in `accent_text`, ahead in `text_2`, waiting
/// in a dashed attention outline, and ringed while selected. A long name ends
/// in an ellipsis rather than wrapping the track.
pub fn plan_step(label: impl Into<SharedString>, step: Step, selected: bool) -> Div {
    let (t, c) = (tokens(), colors());
    let pill = text(
        div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.plan_step))
            .pl(px(t.space.s6))
            .pr(px(t.space.s8 + 1.0))
            .rounded(px(t.size.plan_step / 2.0))
            .border(px(t.size.hairline))
            .border_color(gpui::transparent_black())
            .relative()
            .cursor_pointer(),
        &t.text.status,
    );
    let pill = match step {
        Step::Done => pill.text_color(c.muted),
        Step::Now => pill
            .bg(c.accent_soft)
            .text_color(c.accent_text)
            .font_weight(t.text.row_selected.weight()),
        Step::Stopped => pill
            .border_color(c.accent)
            .text_color(c.accent_text)
            .font_weight(t.text.row_selected.weight()),
        Step::Ahead => pill.text_color(c.text_2),
        Step::Waits => pill
            .border_dashed()
            .border_color(c.attention)
            .text_color(c.attention_text),
    };
    pill.child(step_dot(step))
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(label.into()),
        )
        .when(selected, |el| {
            el.child(selection_ring(t.size.plan_step / 2.0, t.size.hairline))
        })
}

/// The line from one step on a track to the next: `muted` once the step
/// before it is done, else `line_strong`.
pub fn plan_link(done: bool) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex_1()
        .min_w(px(t.space.s10))
        .h(px(t.size.hairline))
        .bg(if done { c.muted } else { c.line_strong })
}

/// What a step waits on, under a card's track: who in bold, then what, then
/// the step it holds, such as "**You** · scope decision → Publish". Waiting
/// on the person takes the attention tint.
pub fn waits_tag(
    who: impl Into<SharedString>,
    what: Option<SharedString>,
    step: impl Into<SharedString>,
    you: bool,
) -> Div {
    let (t, c) = (tokens(), colors());
    let tag = text(
        div()
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(t.space.s4 + 1.0))
            .h(px(t.size.plan_tag))
            .px(px(t.space.s8))
            .rounded(px(t.radius.pill))
            .border(px(t.size.hairline))
            .whitespace_nowrap()
            .overflow_hidden(),
        &t.text.meta,
    );
    let (tag, strong) = if you {
        (
            tag.bg(c.attention_soft)
                .border_color(gpui::transparent_black())
                .text_color(c.attention_text),
            c.attention_text,
        )
    } else {
        (
            tag.border_color(c.line_strong).text_color(c.muted),
            c.text_2,
        )
    };
    let mut said = String::new();
    if let Some(what) = what {
        said.push_str(" · ");
        said.push_str(&what);
    }
    said.push_str(" → ");
    said.push_str(&step.into());
    tag.child(
        div()
            .flex_shrink_0()
            .font_weight(t.text.row_selected.weight())
            .text_color(strong)
            .child(who.into()),
    )
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .child(said),
    )
}

/// A plan's card on the list: hovered, and ringed while selected.
pub fn plan_card(id: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w_full()
        .gap(px(t.space.s8 + 1.0))
        .px(px(t.space.s14))
        .py(px(t.space.s12))
        .rounded(px(t.radius.popover))
        .bg(c.panel)
        .border(px(t.size.hairline))
        .border_color(c.line)
        .cursor_pointer()
        .relative()
        .hover(|el| el.bg(colors().hover))
        .when(selected, |el| {
            el.child(selection_ring(t.radius.popover, t.size.hairline))
        })
}

/// An agent tool to pick, on a card: a radio mark, or a turning arc while it
/// installs; its name; its state in a line under it, in `attention` when it
/// needs the person; and a trailing `action`, such as Install or Update.
/// Selected, it takes the accent tint and ring. The caller adds its click.
pub fn tool_card(
    id: impl Into<SharedString>,
    name: impl Into<SharedString>,
    state: impl Into<SharedString>,
    attention: bool,
    selected: bool,
    busy: bool,
    action: Option<&'static str>,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let id = id.into();
    div()
        .id(id.clone())
        .relative()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(t.space.s10))
        .h(px(t.size.choice_row + t.space.s16))
        .pl(px(t.space.s12))
        .pr(px(t.space.s8))
        .rounded(px(t.radius.slot))
        .border(px(t.size.hairline))
        .cursor_pointer()
        .when(selected, |card| {
            card.bg(c.accent_soft)
                .border_color(c.focus)
                .child(selection_ring(t.radius.slot, t.size.hairline))
        })
        .when(!selected, |card| {
            card.bg(c.field)
                .border_color(c.line_strong)
                .hover(|card| card.bg(colors().hover))
        })
        .child(if busy {
            spinner(format!("{id}-arc"), c.accent).into_any_element()
        } else {
            icon(
                if selected { "circle-check" } else { "circle" },
                t.size.icon_large,
                if selected { c.accent_text } else { c.muted },
            )
            .into_any_element()
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    text(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c.text),
                        &t.text.row_selected,
                    )
                    .child(name.into()),
                )
                .child(
                    text(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(if attention { c.attention_text } else { c.muted }),
                        &t.text.meta,
                    )
                    .child(state.into()),
                ),
        )
        .when_some(action, |card, label| {
            card.child(
                text(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .h(px(t.size.action))
                        .px(px(t.space.s8))
                        .rounded(px(t.radius.icon_button))
                        .border(px(t.size.hairline))
                        .border_color(c.line_strong)
                        .text_color(c.text),
                    &t.text.meta,
                )
                .child(label),
            )
        })
}

/// The ring around a selected row, card or node, drawn as an outline over
/// its `edge`-wide border: a shadow would show through a translucent fill,
/// and anything outside its bounds is clipped by a scrolling list.
pub fn selection_ring(radius: f32, edge: f32) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .absolute()
        .top(px(-edge))
        .left(px(-edge))
        .right(px(-edge))
        .bottom(px(-edge))
        .rounded(px(radius))
        .border(px(t.size.focus_ring))
        .border_color(c.focus)
}

/// A node of an opened plan's graph, at its place in the graph: a mark, a
/// key such as DONE or NOW, the step's name over at most two lines and a
/// short note. The caller positions it.
pub fn plan_node(
    id: impl Into<SharedString>,
    step: Step,
    key: impl Into<SharedString>,
    title: impl Into<SharedString>,
    note: Option<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let frame = text(
        div()
            .id(id.into())
            .absolute()
            .w(px(t.size.plan_node_width))
            .h(px(t.size.plan_node_height))
            .flex()
            .items_start()
            .gap(px(t.space.s8))
            .px(px(t.space.s12))
            .py(px(t.space.s10))
            .rounded(px(t.radius.popover))
            .border(px(t.size.hairline))
            .line_height(px(16.0))
            .cursor_pointer(),
        &t.text.body,
    );
    let (frame, mark, key_color) = match step {
        Step::Done => (
            frame.bg(c.panel).border_color(c.line).text_color(c.text_2),
            done_symbol(),
            c.ok,
        ),
        Step::Now => (
            frame
                .bg(c.accent_soft)
                .border(px(t.size.minimap_stroke * 1.5))
                .border_color(c.accent)
                .text_color(c.text),
            agent_symbol(AgentState::Working),
            c.accent_text,
        ),
        Step::Stopped => (
            frame
                .bg(c.surface)
                .border(px(t.size.minimap_stroke * 1.5))
                .border_color(c.accent)
                .text_color(c.text),
            stopped_symbol(),
            c.accent_text,
        ),
        Step::Ahead => (
            frame
                .bg(c.surface)
                .border_color(c.line_strong)
                .text_color(c.text),
            agent_symbol(AgentState::Idle),
            c.muted,
        ),
        Step::Waits => (
            frame
                .bg(c.attention_soft)
                .border_dashed()
                .border_color(c.attention)
                .text_color(c.text),
            agent_symbol(AgentState::NeedsYou),
            c.attention_text,
        ),
    };
    let mut words = div()
        .flex()
        .flex_col()
        .min_w_0()
        .child(
            text(div().text_color(key_color), &t.text.step_key)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(key.into()),
        )
        .child(
            div()
                .font_weight(t.text.workspace.weight())
                .line_clamp(2)
                .text_ellipsis()
                .child(title.into()),
        );
    if let Some(note) = note {
        words = words.child(
            text(div().text_color(c.muted), &t.text.meta)
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(note),
        );
    }
    frame.child(mark).child(words).when(selected, |el| {
        el.child(selection_ring(t.radius.popover, t.size.hairline))
    })
}

/// The arrow from one step of an opened plan's graph to the next: from
/// `(x, y)` rightwards for `length`, its head at the end, in `color`.
pub fn plan_edge(x: f32, y: f32, length: f32, color: Rgba) -> Div {
    let t = tokens();
    let (w, head) = (t.size.plan_edge, t.size.plan_arrow);
    div()
        .absolute()
        .left(px(x))
        .top(px(y - head / 2.0))
        .w(px(length))
        .h(px(head))
        .flex()
        .items_center()
        .child(div().flex_1().h(px(w)).bg(color))
        .child(icon("arrow-head", head, color))
}

// A reader's bar: the revision being read, and actions with a label.

/// An icon and a label that act, such as Copy values in a workbook's bar.
pub fn action(
    id: impl Into<SharedString>,
    name: &str,
    label: impl Into<SharedString>,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.action))
            .px(px(t.space.s8))
            .rounded(px(t.radius.icon_button))
            .text_color(c.text_2)
            .cursor_pointer()
            .hover(|el| el.bg(colors().selected).text_color(colors().text)),
        &t.text.status,
    )
    .child(icon(name, t.size.icon - 1.0, c.muted))
    .child(label.into())
}

/// One arrow of a [`revision_stepper`]; faded and inert when `enabled` is
/// false.
pub fn revision_step(id: impl Into<SharedString>, name: &str, enabled: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(t.size.revision_step))
        .rounded(px(t.radius.key + 1.0))
        .when(enabled, |el| {
            el.cursor_pointer().hover(|el| el.bg(colors().selected))
        })
        .when(!enabled, |el| el.opacity(0.35))
        .child(icon(name, t.size.icon - 1.0, c.text_2))
}

/// Which revision is being read, between its older and newer arrows, with
/// `latest` marked.
pub fn revision_stepper(
    older: Stateful<Div>,
    label: impl Into<SharedString>,
    latest: bool,
    newer: Stateful<Div>,
) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.revision_step + t.space.s4))
            .px(px(t.space.s2))
            .rounded(px(t.radius.row))
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .bg(c.field)
            .text_color(c.muted),
        &t.text.status,
    )
    .child(older)
    .child(
        text(
            div().font_family(t.font.mono.clone()).text_color(c.text),
            &t.text.meta,
        )
        .child(label.into()),
    )
    .when(latest, |el| el.child(tag("latest", Tone::Tag)))
    .child(newer)
}

/// The centred column of a record reader, no wider than reads well.
pub fn reader_column() -> Div {
    let t = tokens();
    div()
        .w_full()
        .max_w(px(t.size.reader_width))
        .flex()
        .flex_col()
}

/// An uppercase label in a reader, such as GOAL or YOU ASKED.
pub fn reader_label(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(div().flex_shrink_0().text_color(c.muted), &t.text.label).child(label.into())
}

/// A labelled section of a report: the label in its own column and the
/// body beside it, under a hairline.
pub fn reader_section(label: impl Into<SharedString>, body: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .gap(px(t.space.s16))
        .py(px(t.space.s14))
        .border_t(px(t.size.hairline))
        .border_color(c.line)
        .child(
            reader_label(label)
                .w(px(t.size.reader_label))
                .pt(px(t.space.s2 + 1.0)),
        )
        .child(
            text(
                div().flex_1().min_w_0().text_color(c.text),
                &t.text.doc_body,
            )
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .child(body),
        )
}

/// What a callout says about its record.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Callout {
    /// The person is needed: the attention tint, with a title.
    Attention,
    /// What follows from an answer: the accent tint, with an icon.
    Follows,
}

/// A tinted block inside a reader.
pub fn callout(kind: Callout, title: Option<&'static str>, content: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    let frame = div()
        .flex()
        .flex_shrink_0()
        .gap(px(t.space.s10))
        .px(px(t.space.s12))
        .py(px(t.space.s10))
        .rounded(px(t.radius.slot));
    let column = text(
        div().flex_1().min_w_0().text_color(c.text),
        &t.text.doc_body,
    )
    .flex()
    .flex_col()
    .gap(px(t.space.s6));
    match kind {
        Callout::Attention => frame.bg(c.attention_soft).child(
            column
                .children(title.map(|title| {
                    text(div().text_color(c.attention_text), &t.text.meta)
                        .font_weight(t.text.label.weight())
                        .child(title)
                }))
                .child(content),
        ),
        Callout::Follows => frame
            .bg(c.accent_soft)
            .child(div().pt(px(t.space.s2)).child(icon(
                "corner-down-right",
                t.size.icon,
                c.accent_text,
            )))
            .child(column.child(content)),
    }
}

/// A notice above a record, such as a correction: an icon, what happened and
/// an action on the right.
pub fn notice(name: &str, message: impl Into<SharedString>, action: Option<Stateful<Div>>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .px(px(t.space.s12))
            .py(px(t.space.s8 + 1.0))
            .rounded(px(t.radius.slot))
            .bg(c.panel)
            .border(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.text_2),
        &t.text.body,
    )
    .child(icon(name, t.size.icon, c.accent))
    .child(div().flex_1().min_w_0().child(message.into()))
    .children(action.map(link))
}

/// Accent text that acts, such as "Retry" or "Read correction →".
pub fn link(element: Stateful<Div>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        element
            .flex_shrink_0()
            .cursor_pointer()
            .text_color(c.accent_text),
        &t.text.status,
    )
}

/// An authored link in a report, on one line: its title, and where it
/// leads on the right in `muted`.
pub fn reference(
    id: impl Into<SharedString>,
    title: impl Into<SharedString>,
    target: impl Into<SharedString>,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .h(px(t.size.reference_row))
            .px(px(t.space.s12))
            .rounded(px(t.radius.row))
            .bg(c.panel)
            .border(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.text)
            .cursor_pointer()
            .hover(|el| el.bg(colors().hover)),
        &t.text.body,
    )
    .child(icon("link-2", t.size.icon, c.muted))
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(title.into()),
    )
    .child(
        text(div().flex_shrink_0().text_color(c.muted), &t.text.meta)
            .whitespace_nowrap()
            .child(target.into()),
    )
}

// ---------------------------------------------------------------- conversation
//
// One conversation beside every authored thing a person can talk about. The
// pieces stay the same whatever the conversation is about; only the reference
// changes.

/// An agent's mark in a conversation: the first letter of its name on a soft
/// tint chosen from the name, or a message icon when nobody is named.
pub fn conversation_avatar(name: &str, size: f32, round: bool) -> Div {
    let (t, c) = (tokens(), colors());
    let hash = name.bytes().fold(0u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    let tint = [c.info, c.violet, c.green][hash as usize % 3];
    let tile = div()
        .flex_shrink_0()
        .size(px(size))
        .rounded(px(if round { size / 2.0 } else { size / 3.0 }))
        .flex()
        .items_center()
        .justify_center();
    match name.chars().next() {
        Some(letter) => text(
            tile.bg(Rgba { a: 0.14, ..tint })
                .font_family(t.font.mono.clone())
                .text_color(tint),
            if size < t.size.conversation_avatar {
                &t.text.key
            } else {
                &t.text.meta
            },
        )
        .font_weight(t.text.label.weight())
        .child(letter.to_lowercase().to_string()),
        None => tile
            .bg(c.selected)
            .child(icon("message-square", size / 2.0, c.text_2)),
    }
}

/// A closed conversation: a pill that opens it, with the agent's mark and
/// name, then how many replies are new or the agent's state. It sits at the
/// end of its reader's toolbar or header.
pub fn conversation_pill(
    button: Stateful<Div>,
    agent: &str,
    label: impl Into<SharedString>,
    unread: u64,
    state: AgentState,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let height = t.size.icon_button;
    // The mark sits the same distance from the pill's top, bottom and left.
    let inset = t.space.s2 + 1.0;
    let badge = height - 2.0 * (inset + t.space.s2 + 1.0);
    let tail = if unread > 0 {
        Some(
            text(
                div()
                    .flex_shrink_0()
                    .min_w(px(badge))
                    .h(px(badge))
                    .px(px(t.space.s6))
                    .rounded_full()
                    .bg(c.accent)
                    .text_color(c.on_accent)
                    .flex()
                    .items_center()
                    .justify_center(),
                &t.text.label,
            )
            .font_weight(gpui::FontWeight::BOLD)
            .child(unread.to_string()),
        )
    } else if state.working() || state.needs_you() {
        Some(agent_symbol(state))
    } else {
        None
    };
    text(
        button
            .flex()
            .min_w_0()
            .max_w(px(t.size.conversation_width / 2.0))
            .items_center()
            .gap(px(t.space.s6))
            .h(px(height))
            .pl(px(inset))
            .pr(px(if tail.is_some() {
                inset + t.space.s2
            } else {
                t.space.s10
            }))
            .rounded_full()
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(if state.needs_you() && unread == 0 {
                c.attention
            } else {
                c.line_strong
            })
            .cursor_pointer()
            .hover(|el| el.bg(colors().selected))
            .font_family(t.font.mono.clone())
            .text_color(c.text),
        &t.text.status,
    )
    .child(conversation_avatar(agent, height - 2.0 * inset, true))
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(label.into()),
    )
    .children(tail)
}

/// Resolve the shared panel's width for responsive sibling layout.
pub fn conversation_panel_width(available: f32) -> f32 {
    super::settings::conversation_width()
        .map_or(available * 0.38, |width| width as f32)
        .max(tokens().size.conversation_width)
        .min(available * 0.75)
}

/// Where an open conversation sits beside a reader: the width it was dragged
/// to, else a share of the reader, never narrower than `conversation_width`.
/// It holds a [`conversation_card`], inset from the reader's edges.
pub fn conversation_panel() -> Div {
    let t = tokens();
    div()
        .relative()
        .flex_shrink_0()
        .map(|panel| match super::settings::conversation_width() {
            Some(width) => panel.w(px(width as f32)),
            None => panel.w(gpui::relative(0.38)),
        })
        .min_w(px(t.size.conversation_width))
        .max_w(gpui::relative(0.75))
        .h_full()
        .min_h_0()
        .flex()
        .flex_col()
        .py(px(t.space.s8))
        .pr(px(t.space.s8))
}

/// The card an open conversation is drawn on.
pub fn conversation_card() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .w_full()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(t.radius.card))
        .border(px(t.size.hairline))
        .border_color(c.line_strong)
        .bg(c.panel)
        .shadow(vec![BoxShadow {
            color: c.shadow.into(),
            offset: point(px(0.0), px(t.size.popover_shadow_offset)),
            blur_radius: px(t.size.popover_shadow_blur),
            spread_radius: px(0.0),
            inset: false,
        }])
}

/// The top of an open conversation: the agent's mark and name, its state
/// while it works or needs the person, and the button that minimizes it.
pub fn conversation_header(
    agent: &str,
    label: impl Into<SharedString>,
    status: Option<Div>,
    minimize: Stateful<Div>,
) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s8))
        .h(px(t.size.conversation_header))
        .pl(px(t.space.s12))
        .pr(px(t.space.s8))
        .border_b(px(t.size.hairline))
        .border_color(c.line)
        .child(conversation_avatar(
            agent,
            t.size.conversation_avatar,
            false,
        ))
        .child(
            text(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(t.font.mono.clone())
                    .text_color(c.text),
                &t.text.body,
            )
            .child(label.into()),
        )
        .children(status.map(|status| {
            text(
                status.flex().min_w_0().items_center().gap(px(t.space.s4)),
                &t.text.meta,
            )
        }))
        .child(div().flex_1())
        .child(minimize)
}

/// A marker across a thread: a day, centred, or how many messages are new
/// (`new`), in the accent between two rules.
pub fn thread_divider(label: impl Into<SharedString>, new: bool) -> Div {
    let (t, c) = (tokens(), colors());
    let rule = || div().flex_1().h(px(t.size.hairline)).bg(c.focus);
    let row = text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap(px(t.space.s10))
            .py(px(t.space.s4))
            .text_color(if new { c.accent_text } else { c.muted }),
        &t.text.label,
    );
    if new {
        row.child(rule()).child(label.into()).child(rule())
    } else {
        row.child(label.into())
    }
}

/// Something the artifact did, in its thread: an icon, what happened and
/// what it happened to, as one muted line. [`thread_pill`] frames it.
pub fn thread_event(
    mark: impl IntoElement,
    happened: impl Into<SharedString>,
    subject: impl Into<SharedString>,
    time: impl Into<SharedString>,
) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .min_w_0()
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(mark)
    .child(div().flex_shrink_0().child(happened.into()))
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(c.text_2)
            .child(subject.into()),
    )
    .child(div().flex_shrink_0().child(time.into()))
}

/// A published revision in a thread: its event line in a centred pill.
pub fn thread_pill(event: Div) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .justify_center()
        .py(px(t.space.s4))
        .child(
            event
                .h(px(t.size.conversation_chip))
                .max_w_full()
                .px(px(t.space.s10))
                .rounded_full()
                .border(px(t.size.hairline))
                .border_color(c.line),
        )
}

/// Above the message box when Backbone stopped answering: what the thread
/// still shows, and a way to ask again.
pub fn thread_alert(message: impl Into<SharedString>, retry: Stateful<Div>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .min_h(px(t.size.button))
            .mx(px(t.space.s12))
            .mb(px(t.space.s8))
            .px(px(t.space.s10))
            .py(px(t.space.s6))
            .rounded(px(t.radius.pane))
            .bg(c.attention_soft)
            .text_color(c.text),
        &t.text.meta,
    )
    .child(icon("unplug", t.size.icon - 2.0, c.attention_text))
    .child(div().flex_1().min_w_0().child(message.into()))
    .child(link(retry.underline()).text_color(c.attention_text))
}

/// The small line under a message: its state, or its time and actions.
pub fn message_meta() -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(t.space.s6))
            .min_h(px(t.size.anchor))
            .text_color(c.muted),
        &t.text.label,
    )
    .font_weight(t.text.meta.weight())
}

/// A square button for one action under a message, such as Copy.
pub fn message_action(id: impl Into<SharedString>, name: &str) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex_shrink_0()
        .size(px(t.size.anchor))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.radius.key))
        .cursor_pointer()
        .hover(|el| el.bg(colors().selected))
        .child(icon(name, t.size.icon - 2.0, c.muted))
}

/// The person's message: a bubble on the right on `selected`, with what it
/// refers to atop it; one that was not sent has a dashed `attention` outline
/// instead. `meta` goes under it.
pub fn message_sent(
    group: impl Into<SharedString>,
    reference: Option<Div>,
    body: impl IntoElement,
    failed: bool,
    meta: Div,
) -> Div {
    let (t, c) = (tokens(), colors());
    let bubble = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s4))
        .min_w_0()
        .max_w_full()
        .px(px(t.space.s12 + 1.0))
        .py(px(t.space.s8))
        .rounded(px(t.radius.bubble))
        .rounded_br(px(t.radius.icon_button))
        .children(reference)
        .child(body);
    div()
        .group(group.into())
        .flex()
        .flex_shrink_0()
        .flex_col()
        .items_end()
        .gap(px(t.space.s2))
        .self_end()
        .max_w(relative(0.86))
        .child(if failed {
            bubble
                .border(px(t.size.hairline))
                .border_dashed()
                .border_color(c.attention)
        } else {
            bubble.bg(c.selected)
        })
        .child(meta)
}

/// What a message refers to, atop its bubble: a revision, a section or cells.
pub fn message_reference(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s4 + 1.0))
            .min_w_0()
            .font_family(t.font.mono.clone())
            .text_color(c.accent_text),
        &t.text.label,
    )
    .font_weight(t.text.meta.weight())
    .child(icon("corner-down-right", t.size.icon - 3.0, c.muted))
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(label.into()),
    )
}

/// An agent's reply: plain text across the thread, with no bubble. `author`
/// names an agent other than the one the conversation is with. `meta` goes
/// under it.
pub fn message_reply(
    group: impl Into<SharedString>,
    author: Option<&str>,
    body: impl IntoElement,
    meta: Div,
) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .group(group.into())
        .w_full()
        .flex()
        .flex_shrink_0()
        .flex_col()
        .gap(px(t.space.s4))
        .children(author.map(|name| {
            text(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .font_family(t.font.mono.clone())
                    .text_color(c.text),
                &t.text.status,
            )
            .child(conversation_avatar(name, t.size.agent_symbol + 2.0, false))
            .child(SharedString::from(name.to_owned()))
        }))
        .child(body)
        .child(meta)
}

/// What a message refers to, such as a revision or a cell range.
pub fn anchor(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.size.anchor))
            .px(px(t.space.s6))
            .rounded(px(t.radius.key))
            .bg(c.accent_soft)
            .font_family(t.font.mono.clone())
            .text_color(c.accent_text),
        &t.text.key,
    )
    .font_weight(t.text.meta.weight())
    .child(label.into())
}

/// In the message box: what the next message will refer to.
pub fn composer_reference(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s4 + 1.0))
            .h(px(t.size.conversation_chip))
            .min_w_0()
            .max_w_full()
            .px(px(t.space.s8))
            .rounded(px(t.radius.slot))
            .bg(c.accent_soft)
            .font_family(t.font.mono.clone())
            .text_color(c.accent_text),
        &t.text.meta,
    )
    .child(icon("corner-down-right", t.size.icon - 2.0, c.accent_text))
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(label.into()),
    )
}

/// In the message box: one agent the person may ask, filled while chosen.
pub fn composer_choice(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    chosen: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.size.icon_button))
            .px(px(t.space.s8 + 1.0))
            .rounded_full()
            .border(px(t.size.hairline))
            .font_family(t.font.mono.clone())
            .cursor_pointer(),
        &t.text.label,
    )
    .font_weight(t.text.meta.weight())
    .when(chosen, |el| {
        el.bg(c.accent_soft)
            .border_color(c.focus)
            .text_color(c.accent_text)
    })
    .when(!chosen, |el| {
        el.border_color(c.line_strong)
            .text_color(c.text_2)
            .hover(|el| el.bg(colors().selected))
    })
    .child(label.into())
}

/// The message box at the bottom of a conversation: who to ask and what the
/// message refers to, the field, then a note and the send button. `focused`
/// rings it in the accent; `held` dims it while nothing can be sent.
pub fn composer(
    above: Option<Div>,
    field: impl IntoElement,
    note: Option<SharedString>,
    send: Stateful<Div>,
    focused: bool,
    held: bool,
) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(t.space.s12))
        .pb(px(t.space.s12))
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(t.space.s6))
                .p(px(t.space.s8))
                .rounded(px(t.radius.composer))
                .border(px(t.size.hairline))
                .map(|el| match (held, focused) {
                    (true, _) => el.bg(c.surface).border_color(c.line),
                    (false, true) => el.bg(c.field).border_color(c.focus).shadow(vec![BoxShadow {
                        color: c.focus_halo.into(),
                        offset: point(px(0.0), px(0.0)),
                        blur_radius: px(0.0),
                        spread_radius: px(t.size.focus_halo),
                        inset: false,
                    }]),
                    (false, false) => el.bg(c.field).border_color(c.line_strong),
                })
                .children(above)
                .child(div().px(px(t.space.s4)).pt(px(t.space.s4)).child(field))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .pl(px(t.space.s4))
                        .children(note.map(|note| {
                            text(div().min_w_0().text_color(c.muted), &t.text.label)
                                .font_weight(t.text.meta.weight())
                                .child(note)
                        }))
                        .child(div().flex_1())
                        .child(send),
                ),
        )
}

/// The composer's send button: the accent once there is something to send.
pub fn send_button(id: impl Into<SharedString>, enabled: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex_shrink_0()
        .size(px(t.size.send_button))
        .rounded(px(t.radius.pane))
        .flex()
        .items_center()
        .justify_center()
        .map(|el| {
            if enabled {
                el.bg(c.accent).cursor_pointer()
            } else {
                el.bg(c.selected)
            }
        })
        .child(icon(
            "send",
            t.size.icon + 1.0,
            if enabled { c.on_accent } else { c.faint },
        ))
}

/// A small spinner beside a message or action still under way, keyed by a
/// role and stable record ID so co-rendered spinners do not share animation state.
pub fn sending_spinner(id: impl Into<gpui::ElementId>) -> impl IntoElement {
    spinner(id, colors().accent)
}

/// Where a first-run screen's column starts in a window `height` tall: centred
/// on the tallest screen, but never under the title bar.
pub fn setup_top(height: f32) -> f32 {
    let t = tokens();
    ((height - t.size.setup_stage) / 2.0).max(t.size.titlebar + t.space.s12)
}

/// A first-run screen: the app's mark, a title and a line, centred in one
/// column that starts `top` from the stage's top, and the screen's body under
/// them. Every first-run and New profile screen is this shape, so the mark,
/// title and line never move between screens.
pub fn setup_stage(
    id: impl Into<SharedString>,
    top: f32,
    mark: impl IntoElement,
    title: impl IntoElement,
    line: impl IntoElement,
    body: impl IntoElement,
) -> Stateful<Div> {
    let t = tokens();
    div()
        .id(id.into())
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .items_center()
        .child(
            div()
                // As wide as the column, or the stage when it is narrower.
                .w_full()
                .max_w(px(t.size.setup_column))
                .mt(px(top))
                .pb(px(t.size.titlebar))
                .flex()
                .flex_col()
                .items_center()
                .child(mark)
                .child(div().w_full().mt(px(t.space.s16)).child(title))
                .child(div().w_full().mt(px(t.space.s6)).child(line))
                .child(div().w_full().mt(px(t.space.s24)).child(body)),
        )
}

/// A first-run screen's title, centred.
pub fn setup_title(title: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div().w_full().text_center().text_color(c.text),
        &t.text.scene_title,
    )
    .child(title.into())
}

/// A first-run screen's line under its title: centred, two lines at most.
pub fn setup_line(line: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div().w_full().text_center().text_color(c.muted),
        &t.text.scene_line,
    )
    .child(line.into())
}

/// A first-run screen's main button: the column's width, `setup_control`
/// tall. Off, it stays legible but does nothing; busy, it turns an arc.
pub fn setup_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    enabled: bool,
    busy: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let id = id.into();
    let frame = if busy {
        busy_button(id, label)
    } else if enabled {
        button(id, label, Button::Primary)
    } else {
        button(id, label, Button::Secondary)
            .bg(c.field)
            .text_color(c.muted)
            .cursor_default()
    };
    frame
        .w_full()
        .h(px(t.size.setup_control))
        .justify_center()
        .font_weight(t.text.row_selected.weight())
}

/// A text field's frame on a first-run screen: `setup_control` tall, in the
/// field colour, its border the accent while it has focus.
pub fn setup_field(focused: bool) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.setup_control))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(if focused { c.accent } else { c.line_strong }),
        &t.text.row,
    )
}

/// A quiet action: a few muted words that take the text colour and a hover
/// fill under the pointer, such as Change, More options or Skip.
pub fn text_action(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .h(px(t.size.revision_step))
            .px(px(t.space.s6))
            .rounded(px(t.radius.icon_button))
            .cursor_pointer()
            .text_color(c.muted)
            .hover(|el| el.bg(colors().hover).text_color(colors().text)),
        &t.text.meta,
    )
    .child(label.into())
}

/// A primary button that is working: the label stays at full contrast, a
/// turning arc says it is busy, and clicks do nothing.
pub fn busy_button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    let id = id.into();
    let spin = spinner(format!("{id}-arc"), colors().on_accent);
    button_frame(id, Button::Primary)
        .cursor_default()
        .pl(px(tokens().space.s10))
        .child(spin)
        .child(label.into())
}

fn spinner(id: impl Into<gpui::ElementId>, color: Rgba) -> Div {
    let t = tokens();
    let size = t.size.dot + t.space.s4;
    div()
        .size(px(size))
        .child(icon("agent-arc", size, color).with_animation(
            id,
            Animation::new(std::time::Duration::from_millis(t.motion.spinner_ms as u64)).repeat(),
            |arc, delta| arc.with_transformation(Transformation::rotate(percentage(delta))),
        ))
}

#[cfg(test)]
mod tests {
    use super::AgentState;

    #[test]
    fn reported_states_keep_distinct_labels_and_visual_categories() {
        assert_eq!(
            AgentState::from_runtime("waiting_for_human"),
            AgentState::NeedsYou
        );
        assert_eq!(AgentState::from_runtime("blocked"), AgentState::Blocked);
        assert_eq!(AgentState::from_runtime("busy"), AgentState::Working);
        assert_eq!(AgentState::from_runtime("starting"), AgentState::Starting);
        assert!(AgentState::Blocked.needs_you());
        assert!(AgentState::Starting.working());
        assert!(!AgentState::Idle.working());
        assert_eq!(AgentState::Blocked.word(), "blocked");
        assert_eq!(AgentState::Starting.word(), "starting");
        assert_eq!(AgentState::from_runtime("idle"), AgentState::Idle);
        assert_eq!(AgentState::from_runtime(""), AgentState::Unknown);
        assert_eq!(
            AgentState::from_runtime("something new"),
            AgentState::Unknown
        );
    }

    #[test]
    fn composer_and_sending_spinner_preserve_width_and_distinct_ids() {
        use gpui::{Length, Styled, div, relative};

        let mut frame = super::composer(
            None,
            div(),
            None,
            super::send_button("test-send", false),
            false,
            false,
        );
        assert_eq!(
            frame.style().size.width,
            Some(Length::Definite(relative(1.0)))
        );
        // Stored and local conversation spinners use disjoint namespaces even
        // when numeric/string keys match.
        let stored_id: gpui::ElementId =
            gpui::SharedString::from(format!("sending-stored-{}", 1u64)).into();
        let local_id: gpui::ElementId =
            gpui::SharedString::from(format!("sending-local-{}", "1")).into();
        let in_use_id: gpui::ElementId =
            gpui::SharedString::from(format!("browser-in-use-{}", "1")).into();
        let holder_id: gpui::ElementId =
            gpui::SharedString::from(format!("browser-holder-{}", "1")).into();
        assert_ne!(stored_id, local_id);
        assert_ne!(in_use_id, holder_id);
        let _ = super::sending_spinner(stored_id);
        let _ = super::sending_spinner(local_id);
    }
}
