//! Reusable pieces of the chrome, drawn only from the design tokens.
//!
//! Views compose these rather than styling elements themselves, so a change
//! to `assets/design/tokens.toml` reaches every use. `DESIGN.md` lists
//! each component and its states.

use std::cell::Cell;

use gpui::{
    AnyElement, Bounds, BoxShadow, Div, Pixels, Rgba, SharedString, Stateful, Svg, WindowId, div,
    point, prelude::*, px, relative, svg,
};

use super::{
    design::{TextStyle, colors, tokens},
    icons,
};

pub(super) mod cards;
mod conversation;
mod interactions;
mod reveal;
mod scrolls;
mod stops;
#[cfg(test)]
mod tests;
mod views;
pub use cards::*;
use cards::{card_selected, review_pulse_mark, script_cursor_mark, turning_arc};
pub use conversation::*;
pub use interactions::*;
pub use reveal::Reveal;
pub use scrolls::*;
pub use stops::{Stops, button_focus, field_focus, stop_apart, stop_field, stop_quiet, stop_row};
pub use views::*;

/// Apply a type style.
pub fn text<E: Styled>(element: E, style: &TextStyle) -> E {
    element.text_size(style.size()).font_weight(style.weight())
}

/// Single-line monospaced text, ellipsized when it does not fit.
pub fn mono(text: impl Into<SharedString>) -> Div {
    mono_with(text.into())
}

/// [`mono`] for text already styled, such as with its matched letters marked.
pub fn mono_with(text: impl IntoElement) -> Div {
    div()
        .font_family(tokens().font.mono.clone())
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(text)
}

/// An icon in one colour.
pub fn icon(name: &str, size: f32, color: Rgba) -> Svg {
    svg()
        .path(icons::path(name))
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

/// The tick of the one chosen, on a menu or a pane. On an accent fill it is
/// an [`icon`] in `on_accent`.
pub fn tick(size: f32) -> Svg {
    icon("check", size, colors().accent_text)
}

/// A square button showing one icon.
pub fn icon_button(id: impl Into<SharedString>, name: &str) -> Stateful<Div> {
    icon_button_if(true, id, name)
}

/// An [`icon_button`] that is `ready` or not, as [`button_if`].
pub fn icon_button_if(ready: bool, id: impl Into<SharedString>, name: &str) -> Stateful<Div> {
    let c = colors();
    icon_button_on(ready, id, name, c.muted, c.selected)
}

/// [`icon_button`] with its icon in `color`, as when it is on.
pub fn icon_button_in(id: impl Into<SharedString>, name: &str, color: Rgba) -> Stateful<Div> {
    icon_button_on(true, id, name, color, colors().selected)
}

/// An [`icon_button`] in the navigation panel, washed on hover; `strong`
/// inside the workspace block, which is itself washed on hover.
pub fn nav_icon_button(id: impl Into<SharedString>, name: &str, strong: bool) -> Stateful<Div> {
    icon_button_on(true, id, name, colors().muted, wash(strong))
}

fn icon_button_on(
    ready: bool,
    id: impl Into<SharedString>,
    name: &str,
    color: Rgba,
    hover: Rgba,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let button = div()
        .id(id.into())
        .flex_shrink_0()
        .size(px(t.size.icon_button))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(t.radius.icon_button))
        .when(ready, |el| el.cursor_pointer())
        .when(!ready, |el| el.cursor_default())
        .text_color(c.muted)
        // As in `choice_pill`: always registered, so the hover stays tracked.
        .hover(move |el| {
            if ready {
                el.bg(hover).text_color(colors().text)
            } else {
                el
            }
        })
        .child(icon(name, t.size.icon, color));
    if ready { stop_quiet(button) } else { button }
}

/// A list row on a surface: rounded, filled when selected or hovered.
pub fn row(id: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    let c = colors();
    row_filled(id, selected, c.selected, c.hover)
}

/// A [`row`] in the navigation panel, which sits on the window: its fills
/// are washes of the text colour, so they read on any theme's window.
pub fn nav_row(id: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    row_filled(id, selected, wash(true), wash(false))
}

fn row_filled(
    id: impl Into<SharedString>,
    selected: bool,
    fill: Rgba,
    hover: Rgba,
) -> Stateful<Div> {
    let t = tokens();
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
    .when(selected, |el| el.bg(fill))
    .when(!selected, |el| el.hover(move |el| el.bg(hover)))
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
    /// Small and filled with a wash of the text, as in Settings.
    Quiet,
    Danger,
}

/// A text button.
pub fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    kind: Button,
) -> Stateful<Div> {
    button_if(true, id, label, kind)
}

/// The button to the guide that starts a profile's first agent.
pub fn start_orchestrator(kind: Button) -> Stateful<Div> {
    button("start-orchestrator", "Start your orchestrator", kind)
        .debug_selector(|| "start-orchestrator".into())
}

/// A [`button`] that can be pressed only while it is `ready`. While it is
/// not, it looks off ([`button_off`]) and does not answer the pointer; the
/// caller leaves out what a press does. One whose words say that work goes
/// on is not off: it takes [`button_frame`].
pub fn button_if(
    ready: bool,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    kind: Button,
) -> Stateful<Div> {
    button_frame(ready, id, kind)
        .when(!ready, |el| button_off(el, kind))
        .child(label.into())
}

/// A text button led by an icon: muted on a Secondary button, in the
/// button's own colour otherwise.
pub fn icon_label_button(
    id: impl Into<SharedString>,
    name: &'static str,
    label: impl Into<SharedString>,
    kind: Button,
) -> Stateful<Div> {
    icon_label_button_if(true, id, name, label, kind)
}

/// An [`icon_label_button`] that is `ready` or not, as [`button_if`].
pub fn icon_label_button_if(
    ready: bool,
    id: impl Into<SharedString>,
    name: &'static str,
    label: impl Into<SharedString>,
    kind: Button,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let tint = match kind {
        _ if !ready => c.faint,
        Button::Primary => c.on_accent,
        Button::Secondary | Button::Quiet => c.muted,
        Button::Danger => c.attention_text,
    };
    button_frame(ready, id, kind)
        .when(!ready, |el| button_off(el, kind))
        .child(icon(name, t.size.icon, tint))
        .child(label.into())
}

/// The look of a button that is off: a hairline around `faint` words, no
/// fill. A Danger button has no edge and gets none. On a popover the line
/// would be lost: a place there draws it in `menu_line`.
pub(super) fn button_off(button: Stateful<Div>, kind: Button) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let line = t.size.hairline;
    // The line is taken from the padding, so the button keeps its size.
    let edged = |button: Stateful<Div>, padding: f32| {
        button
            .px(px(padding - line))
            .border(px(line))
            .border_color(c.line_strong)
    };
    let button = button.bg(gpui::transparent_black()).text_color(c.faint);
    match kind {
        Button::Primary => edged(button, t.space.s14),
        Button::Quiet => edged(button, t.space.s10),
        Button::Secondary | Button::Danger => button,
    }
}

/// A button's frame, for what the caller puts in it. While it is not
/// `ready` it does not answer the pointer; it looks the same.
pub(super) fn button_frame(
    ready: bool,
    id: impl Into<SharedString>,
    kind: Button,
) -> Stateful<Div> {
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
            .when(ready, |el| el.cursor_pointer())
            .when(!ready, |el| el.cursor_default()),
        &t.text.row,
    );
    // As in `choice_pill`: a hover is registered when not ready too, so it
    // stays tracked.
    let frame = match kind {
        Button::Primary => base
            .bg(c.accent)
            .text_color(c.on_accent)
            .font_weight(t.text.row_selected.weight()),
        Button::Secondary => base
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .text_color(c.text)
            // A hover replaces the fill, so the wash is laid over it here.
            .hover(|el| {
                if ready {
                    el.bg(over(wash(true), colors().field))
                } else {
                    el
                }
            }),
        Button::Quiet => text(
            base.h(px(t.size.button - t.space.s4))
                .px(px(t.space.s10))
                .gap(px(t.space.s6))
                .bg(Rgba { a: 0.08, ..c.text })
                .text_color(c.text)
                .hover(|el| {
                    if ready {
                        el.bg(Rgba {
                            a: 0.12,
                            ..colors().text
                        })
                    } else {
                        el
                    }
                }),
            &t.text.body,
        ),
        Button::Danger => base.text_color(c.attention_text).hover(|el| {
            if ready {
                el.bg(colors().attention_soft)
            } else {
                el
            }
        }),
    };
    // On the accent the ring's own colour, the accent too, would not show.
    match (ready, kind) {
        (false, _) => frame,
        (true, Button::Primary) => stops::stop(frame, c.on_accent),
        (true, _) => stop_quiet(frame),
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

/// A count, with a plus when there may be more than was counted.
pub fn count_label(count: usize, more: bool) -> String {
    format!("{count}{}", if more { "+" } else { "" })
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

/// The shadow a popover casts.
pub fn popover_shadow() -> Vec<BoxShadow> {
    let (t, c) = (tokens(), colors());
    vec![BoxShadow {
        color: c.shadow.into(),
        offset: point(px(0.0), px(t.size.popover_shadow_offset)),
        blur_radius: px(t.size.popover_shadow_blur),
        spread_radius: px(0.0),
        inset: false,
    }]
}

/// `from` moved `t` of the way to `to`, opaque.
pub fn mix(from: Rgba, to: Rgba, t: f32) -> Rgba {
    let part = |from: f32, to: f32| from + (to - from) * t;
    Rgba {
        r: part(from.r, to.r),
        g: part(from.g, to.g),
        b: part(from.b, to.b),
        a: 1.0,
    }
}

/// The window's colour `at` (0 at the top, 1 at the foot) of its height:
/// `chrome`, fading `chrome_fade` of the way toward `accent` at the foot.
pub fn window_at(at: f32) -> Rgba {
    let c = colors();
    mix(c.chrome, c.accent, c.chrome_fade * at.clamp(0.0, 1.0))
}

/// The window behind the navigation panel, the panes and the status row.
pub fn window_fill() -> gpui::Background {
    gpui::linear_gradient(
        180.0,
        gpui::linear_color_stop(window_at(0.0), 0.0),
        gpui::linear_color_stop(window_at(1.0), 1.0),
    )
}

/// The text colour laid over the window: `wash` for hover in the navigation
/// panel, `wash_strong` for its selection and keycaps.
pub fn wash(strong: bool) -> Rgba {
    let c = colors();
    Rgba {
        a: if strong { c.wash_strong } else { c.wash },
        ..c.text
    }
}

/// `top` laid over `under` as one colour. It is as opaque as the two are
/// together, so on any ground it looks as they do one after the other.
pub fn over(top: Rgba, under: Rgba) -> Rgba {
    let below = under.a * (1.0 - top.a);
    let a = top.a + below;
    if a <= 0.0 {
        return under;
    }
    let mix = |t: f32, u: f32| (t * top.a + u * below) / a;
    Rgba {
        r: mix(top.r, under.r),
        g: mix(top.g, under.g),
        b: mix(top.b, under.b),
        a,
    }
}

/// The frame of a popover menu.
pub fn menu() -> Div {
    let (t, c) = (tokens(), super::design::with_lifted(colors));
    text(
        div()
            .flex()
            .flex_col()
            .min_w(px(t.size.popover_min_width))
            .p(px(t.size.menu_padding))
            .bg(c.menu)
            .border(px(t.size.hairline))
            .border_color(c.menu_line)
            .rounded(px(t.radius.popover))
            .shadow(popover_shadow())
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
    menu_item_if(true, id, mark, label, right)
}

/// A [`menu_item`] that can be chosen only while it is `ready`. While it is
/// not, it does not answer the pointer; the caller dims it and leaves out
/// what a press does.
pub fn menu_item_if(
    ready: bool,
    id: impl Into<SharedString>,
    mark: Option<Svg>,
    label: impl Into<SharedString>,
    right: Option<String>,
) -> Stateful<Div> {
    let t = tokens();
    let item = div()
        .id(id.into())
        .flex()
        .items_center()
        .gap(px(t.space.s10))
        .h(px(t.size.menu_row))
        .px(px(t.space.s8))
        .rounded(px(t.radius.menu_item))
        .when(ready, |el| el.cursor_pointer())
        .when(!ready, |el| el.cursor_default())
        // As in `choice_pill`: always registered, so the hover stays tracked.
        .hover(|el| if ready { el.bg(wash(true)) } else { el })
        .child(
            div()
                .w(px(t.size.icon_large))
                .flex_shrink_0()
                .flex()
                .justify_center()
                .children(mark.map(|mark| mark.size(px(t.size.menu_icon)))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(label.into()),
        )
        .children(right.map(key_hint));
    if ready { stop_quiet(item) } else { item }
}

/// Restart in an agent's menus: its conversation ends, or goes on.
pub const RESTART_NEW: &str = "Restart (new session)";
pub const RESTART_RESUME: &str = "Restart (resume)";

/// A menu about one item keeps its name in sentence case beside its status.
pub fn menu_subject(name: impl Into<SharedString>, detail: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .items_center()
        .gap(px(t.space.s8))
        .h(px(t.size.menu_row))
        .px(px(t.space.s8))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .max_w(px(t.size.popover_min_width))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(name.into()),
        )
        .child(text(div().flex_shrink_0().text_color(c.muted), &t.text.meta).child(detail))
}

/// A section heading inside a menu, its words at the foot, over what it
/// heads.
pub fn menu_heading(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .h(px(t.size.menu_heading))
            .px(px(t.space.s8))
            .pb(px(t.size.menu_heading_foot))
            .flex()
            .items_end()
            .text_color(c.muted),
        &t.text.label,
    )
    .child(label.into())
}

/// A rule between menu groups, in the colour of the menu's edge.
pub fn menu_rule() -> Div {
    let t = tokens();
    let line = super::design::with_lifted(colors).menu_line;
    div().my(px(t.space.s4)).h(px(t.size.hairline)).bg(line)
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
    // Squeezed, it ends in an ellipsis rather than running past its row.
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_color(if status.stale {
            colors().attention_text
        } else {
            agent_color(status.state)
        })
        .child(status.label.clone())
}

/// An agent's state symbol: shape first, colour second.
pub fn agent_symbol(state: AgentState) -> Div {
    agent_symbol_in(state, tokens().size.agent_symbol)
}

/// [`agent_symbol`], `size` wide, such as beside a line smaller than a row.
pub fn agent_symbol_in(state: AgentState, size: f32) -> Div {
    let (t, c) = (tokens(), colors());
    let frame = div()
        .flex_shrink_0()
        .size(px(size))
        .relative()
        .flex()
        .items_center()
        .justify_center();
    let mark = |glyph: &'static str, color: Rgba| {
        text(div().text_color(color), &t.text.key)
            .text_size(px(t.text.key.size * size / t.size.agent_symbol))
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

/// An agent waiting on its own runs: a still ring with pause bars.
pub fn waiting_symbol() -> Div {
    let (t, c) = (tokens(), colors());
    let size = t.size.agent_symbol;
    let bar = || {
        div()
            .w(px(t.space.s2))
            .h(px(t.space.s6))
            .rounded(px(1.0))
            .bg(c.accent)
    };
    div()
        .flex_shrink_0()
        .size(px(size))
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(t.space.s2))
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded_full()
                .border(px(t.size.minimap_stroke * 1.5))
                .border_color(c.accent)
                .opacity(0.55),
        )
        .child(bar())
        .child(bar())
}

/// A script running under an agent: a prompt and a blinking cursor.
pub fn script_symbol() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex_shrink_0()
        .size(px(t.size.agent_symbol))
        .flex()
        .items_center()
        .child(icon("chevron-right", t.size.run_mark, c.accent))
        .child(script_cursor_mark(
            t.space.s4 + 1.0,
            t.size.run_mark - t.space.s2,
            c.accent,
        ))
}

/// A review run's mark, the size of [`agent_symbol`]. Running, a dot pulses
/// inside a faint ring; queued, it is a still faint ring and dot.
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
                    .inset(px(1.0))
                    .rounded_full()
                    .border(px(t.size.minimap_stroke * 1.5))
                    .border_color(c.accent_soft),
            )
            .child(review_pulse_mark(t.space.s6, c.accent))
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

/// The still review mark, such as in an agent's glance counts: a ring with
/// a dot, `size` wide.
pub fn review_mark(color: Rgba, size: f32) -> Div {
    let t = tokens();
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

/// What an agent's row counts of everything under it, drawn open or folded:
/// each item an icon and a number, its own background runs last. An item keeps
/// its width, so on a line that wraps it shows whole or not at all.
pub fn glance_items(
    counts: &super::agent_groups::Counts,
    runs: Option<agent_interface_roster::Background>,
) -> Vec<Div> {
    use super::agent_groups::{Glance, Tone};
    let (t, c) = (tokens(), colors());
    let size = t.size.glance_icon;
    counts
        .items(runs)
        .into_iter()
        .map(|(glance, number, tone)| {
            let color = match tone {
                Tone::Muted => c.muted,
                Tone::Accent => c.accent_text,
                Tone::Attention => c.attention_text,
            };
            let mark = match glance {
                Glance::Reviews => review_mark(color, size).into_any_element(),
                Glance::Members => icon("users", size, color).into_any_element(),
                Glance::Running => icon("agent-play", size, color).into_any_element(),
                Glance::Queued => icon("clock", size, color).into_any_element(),
                Glance::Browsers => icon("globe", size, color).into_any_element(),
            };
            text(
                div()
                    .flex_shrink_0()
                    .h(px(t.size.keycap))
                    .pl(px(t.space.s8))
                    .flex()
                    .items_center()
                    .gap(px(t.space.s4))
                    .whitespace_nowrap()
                    .text_color(color),
                &t.text.status,
            )
            .child(mark)
            .children(number.map(|number| number.to_string()))
        })
        .collect()
}

/// The [`glance_items`] of a row that gives them a place of their own. Where
/// it is too narrow, whole items give way from the end.
pub fn glance_counts(counts: &super::agent_groups::Counts) -> Option<Div> {
    let items = glance_items(counts, None);
    if items.is_empty() {
        return None;
    }
    let line = tokens().size.keycap;
    Some(
        // One line that wraps what does not fit onto a second, hidden line:
        // an item that does not fit goes whole, the last first. The empty
        // first item lets the first count go too.
        div()
            .min_w_0()
            .h(px(line))
            .overflow_hidden()
            .flex()
            .flex_wrap()
            .justify_end()
            .child(div().w(px(0.)).h(px(line)))
            .children(items),
    )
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
        // As wide as its words, not as a menu is at least.
        over_pages(menu().min_w_0())
            .debug_selector(|| self.text.to_string())
            .when_some(self.max_width, |el, width| el.max_w(px(width)))
            .child(self.text.clone())
    }
}

/// `button` with `tip`, as long as the menu it opens is closed: over an open
/// one the tip would hide its rows. Without it GPUI also drops a tip that is
/// still waiting to be shown when the button is pressed.
pub fn menu_tip(
    button: Stateful<Div>,
    tip: impl Into<SharedString>,
    menu_open: bool,
) -> Stateful<Div> {
    let tip = tip.into();
    button.when(!menu_open, |el| {
        el.tooltip(move |_, cx| cx.new(|_| Tip::new(tip.clone())).into())
    })
}

thread_local! {
    /// Where the tip of the window being drawn lies.
    static TIP: Cell<Option<(WindowId, Bounds<Pixels>)>> = const { Cell::new(None) };
}

/// A tooltip's `card`, noting where it lies so that the web pages under it
/// are cut there. GPUI lays a tooltip out after its window and before it
/// paints either, so the window finds it (`take_tip`) in the same frame.
pub fn over_pages(card: Div) -> Div {
    card.child(
        gpui::canvas(
            |bounds, window, _| {
                TIP.set(Some((window.window_handle().window_id(), bounds)));
            },
            |_, (), _, _| {},
        )
        // Over its border too, so the whole card is cut out.
        .absolute()
        .inset(px(-tokens().size.hairline)),
    )
}

/// Where the tooltip shown in `window` lies in this frame, asked as the
/// window paints.
pub fn take_tip(window: &gpui::Window) -> Option<Bounds<Pixels>> {
    let (at, bounds) = TIP.take()?;
    (at == window.window_handle().window_id()).then_some(bounds)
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
    let t = tokens();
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
                .bg(rule_strong()),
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
            if review.running && !review.review {
                script_symbol()
            } else {
                review_symbol(review.running)
            },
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

/// A "● live from Agent Interface Core · read 10:31" note for the right of a
/// view's header, for records read at `at`.
pub fn live_read_note(at: &str) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .text_color(c.muted)
            .child(dot(c.ok))
            // Cut to fit, its end gives way to an ellipsis.
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(format!("live from Agent Interface Core · read {at}")),
            ),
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
