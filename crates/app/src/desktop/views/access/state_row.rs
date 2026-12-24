//! The row that says how one thing stands for the members of a swarm: a mark,
//! what it is about, a word at its end, and what there is to say below. It has
//! no words of its own and only lays out finished parts.
use crate::desktop::{components as ui, design::tokens};
use gpui::{Div, Rgba, div, prelude::*, px};

/// The least width of what a row is about, enough for a short name: with less
/// beside it, the word at the row's end goes below.
const NAME: f32 = 80.0;

/// A row of `about`, one or more parts side by side, with the pill `end` and
/// the lines `below`. Selectable texts are copied in the order they are made
/// in, so the caller makes the parts in this order too.
pub(super) fn state_row(
    mark: &'static str,
    tint: Rgba,
    about: impl IntoIterator<Item = Div>,
    end: Option<Div>,
    below: impl IntoIterator<Item = Div>,
) -> Div {
    let t = tokens();
    // What it is about wraps in the width its last word leaves, so that word
    // stands at the right of the first line, however long the rest is. Where
    // it leaves less than a short name needs, it goes below, at the right too.
    let head = div()
        .flex()
        .flex_wrap()
        .items_start()
        .gap_x(px(t.space.s10))
        .gap_y(px(t.space.s2))
        .child(
            div()
                .flex_1()
                .min_w(px(NAME))
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(t.space.s10))
                .gap_y(px(t.space.s2))
                .children(about),
        )
        .children(end.map(|end| end.ml_auto().min_w_0().max_w_full().whitespace_normal()));
    div()
        .flex()
        .flex_shrink_0()
        .items_start()
        .gap(px(t.space.s10))
        .px(px(t.space.s12))
        .py(px(t.space.s4))
        .child(ui::icon(mark, t.size.icon, tint).mt(px(t.space.s2)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s2))
                .child(head)
                .children(below),
        )
}
