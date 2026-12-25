//! The head of a decision's card: who asks, about what and when.

use agent_interface_roster::views::decisions::Decision;
use gpui::{Context, SharedString, Stateful, div, prelude::*, px};

use super::{
    super::{ViewPane, selection::row_text},
    asked,
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// The head of `decision`'s card, which folds and opens it; a check once it
/// is `ready` to be sent.
pub(super) fn head(
    pane: &ViewPane,
    decision: &Decision,
    ready: bool,
    open: bool,
    cx: &Context<ViewPane>,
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
    ui::text(
        div()
            .id(SharedString::from(format!("waiting-fold-{id}")))
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .text_color(c.muted)
            .cursor_pointer(),
        &t.text.status,
    )
    .child(ui::agent_tile(who, t.size.decision_mark))
    .child(
        div()
            .debug_selector(|| format!("waiting-who-{id}"))
            .flex_shrink_0()
            .text_color(c.text)
            .font_weight(t.text.row_selected.weight())
            .child(row_text(pane, who, cx)),
    )
    .child(
        div()
            .debug_selector(|| format!("waiting-about-{id}"))
            .flex_1()
            .min_w_0()
            // Folded it is one line; opened, the whole subject.
            .when(!open, |el| el.overflow_hidden().whitespace_nowrap())
            .child(row_text(pane, &decision.about, cx)),
    )
    .children(ready.then(|| {
        div()
            .debug_selector(|| format!("waiting-ready-{id}"))
            .flex_shrink_0()
            .child(ui::icon("check", t.size.icon - 1.0, c.ok))
    }))
    .child(div().flex_shrink_0().child(asked(&decision.asked_at)))
    .child(ui::icon(
        if open {
            "chevron-down"
        } else {
            "chevron-right"
        },
        t.size.icon,
        c.muted,
    ))
    .on_click(fold)
}
