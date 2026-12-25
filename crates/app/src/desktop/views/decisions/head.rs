//! The head of a decision's card: who asks, about what and when.

use agent_interface_roster::views::decisions::Decision;
use gpui::{Context, SharedString, Stateful, Window, div, prelude::*, px};

use super::{
    super::{ViewPane, listing, selection::row_text},
    asked,
};
use crate::desktop::{
    components as ui,
    design::{TextStyle, colors, tokens},
};

#[cfg(all(test, debug_assertions))]
mod tests;

/// The head of `decision`'s card, which folds and opens it; a check once it
/// is `ready` to be sent. What the decision is about stands beside who asks,
/// and on an open card with no room for all of it there on a line of its own
/// under them.
pub(super) fn head(
    pane: &ViewPane,
    decision: &Decision,
    ready: bool,
    open: bool,
    window: &Window,
    cx: &mut Context<ViewPane>,
) -> Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let id = decision.decision_id.clone();
    let who = decision.asked_by.name();
    let fold = {
        let id = id.clone();
        cx.listener(move |pane, event: &gpui::ClickEvent, _, cx| {
            if pane.selection.borrow().dragged(event) {
                return;
            }
            pane.reports.waiting.open.insert(id.clone(), !open);
            cx.notify();
        })
    };
    let when = asked(&decision.asked_at);
    let gap = t.space.s8;
    let check = t.size.icon - 1.0;
    // All of it on one line, a gap between two parts. The check has its room
    // before it is there: an answer picked must not move the options.
    let whole = t.size.decision_mark
        + gap
        + text_width(who, &t.text.row_selected, window)
        + gap
        + text_width(&decision.about, &t.text.status, window)
        + gap
        + check
        + gap
        + text_width(&when, &t.text.status, window)
        + gap
        + t.size.icon;
    // 0 before the first frame, which measures it.
    let room = pane.reports.waiting.head.get();
    let under = open && room > 0.0 && whole > room;
    // Text is selected in the order it is built: the name first.
    let name = div()
        .debug_selector(|| format!("waiting-who-{id}"))
        .flex_shrink_0()
        .text_color(c.text)
        .font_weight(t.text.row_selected.weight())
        .child(row_text(pane, who, cx));
    let about = div()
        .debug_selector(|| format!("waiting-about-{id}"))
        // Folded it is one line; opened, the whole subject.
        .when(!open, |el| el.overflow_hidden().whitespace_nowrap())
        .child(row_text(pane, &decision.about, cx));
    let (beside, below) = if under {
        (div().flex_1(), Some(about))
    } else {
        (about.flex_1().min_w_0(), None)
    };
    let line = div()
        .flex()
        .items_center()
        .gap(px(gap))
        .child(ui::agent_tile(who, t.size.decision_mark))
        .child(name)
        .child(beside)
        .children(ready.then(|| {
            div()
                .debug_selector(|| format!("waiting-ready-{id}"))
                .flex_shrink_0()
                .child(ui::icon("check", check, c.ok))
        }))
        .child(div().flex_shrink_0().child(when))
        .child(ui::icon(
            if open {
                "chevron-down"
            } else {
                "chevron-right"
            },
            t.size.icon,
            c.muted,
        ));
    ui::text(
        div()
            .id(SharedString::from(format!("waiting-fold-{id}")))
            .relative()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .text_color(c.muted)
            .cursor_pointer(),
        &t.text.status,
    )
    .child(listing::measure(&pane.reports.waiting.head, &cx.entity()))
    .child(line)
    .children(below)
    .on_click(fold)
}

/// How wide `text` is on one line, at the size of the head and in the weight
/// of `style`.
fn text_width(text: &str, style: &TextStyle, window: &Window) -> f32 {
    let mut run = window.text_style().to_run(text.len());
    run.font.weight = style.weight();
    let size = tokens().text.status.size();
    let line = window
        .text_system()
        .shape_line(text.to_owned().into(), size, &[run], None);
    f32::from(line.width).ceil()
}
