//! The worktrees of the open repository: at the foot of the files column, and in
//! the menu of the bar while that is away.

use std::path::Path;

use gpui::{Context, Div, SharedString, Stateful, canvas, div, prelude::*, px};

use super::{
    Code,
    files::{FILE_ROW_HEIGHT, Words, row_lead_size},
    open::Opened,
};
use crate::desktop::{
    components::{self as ui, Scrolling as _},
    design::{colors, tokens},
    views::listing,
};

/// Maximum number of worktree rows shown before the Worktrees section scrolls.
const MAX_VISIBLE_WORKTREES: usize = 5;

impl Code {
    /// Bottom Worktrees section: omitted when the repository has at most one
    /// non-missing worktree; otherwise shows up to five rows then scrolls, in
    /// the frozen order captured when the repository was opened (refreshed
    /// only when a worktree comes or goes).
    pub(super) fn worktrees_section(&self, open: &Opened, cx: &Context<Self>) -> Option<Div> {
        // Before a row is made, whose words would count without being drawn.
        if open.worktree_order.tops.len() <= 1 {
            return None;
        }
        let t = tokens();
        let tops = open.worktree_order.tops.iter();
        let rows: Vec<_> = tops
            .filter_map(|top| {
                let row = self.worktree_row(open, top, Words::Selectable, cx)?;
                Some(row.children((*top == open.top).then(|| into_sight(open))))
            })
            .collect();
        if rows.len() <= 1 {
            return None;
        }

        let max_list_h = MAX_VISIBLE_WORKTREES as f32 * FILE_ROW_HEIGHT;
        Some(
            div()
                .debug_selector(|| "code-worktrees-section".into())
                .flex_shrink_0()
                .border_t(px(t.size.hairline))
                .border_color(ui::rule())
                .pb(px(t.space.s8))
                .flex()
                .flex_col()
                .child(listing::side_label("Worktrees").mt(px(t.space.s2)))
                .child(
                    div()
                        .id("code-worktrees-list")
                        .w_full()
                        .max_h(px(max_list_h))
                        .scrolls_y()
                        .track_scroll(&open.worktrees_scroll)
                        .px(px(t.space.s6))
                        .flex()
                        .flex_col()
                        .children(rows),
                ),
        )
    }

    /// The row of one worktree, which opens it. `None` if it is gone by now.
    pub(super) fn worktree_row(
        &self,
        open: &Opened,
        top: &Path,
        words: Words,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let (t, c) = (tokens(), colors());
        let repos = self.repos.read(cx);
        let known = &repos.repo_state(&open.common)?.known.worktrees;
        let wt = known.iter().find(|wt| wt.top == top)?;
        let lead = row_lead_size();
        let selected = wt.top == open.top;
        let working = repos.is_worktree_working(&wt.top);
        let wt_error = repos.worktree_error(&open.common, &wt.top);
        let is_counted = wt_error.is_none() && wt.counts_known;
        let folder = wt.top.to_string_lossy();
        let tip = SharedString::from(match wt_error {
            Some(err) => format!("{folder}\n{err}"),
            None => folder.to_string(),
        });
        let common_key = open.common.to_string_lossy();
        let id = SharedString::from(format!("code-wt-{common_key}\0{folder}"));
        let (click_common, click_top) = (open.common.clone(), wt.top.clone());
        let name = wt.name.clone();
        let row = ui::text(
            div()
                .id(id)
                .relative()
                .flex_shrink_0()
                .h(px(FILE_ROW_HEIGHT))
                .px(px(t.space.s8))
                .rounded(px(t.radius.menu_item))
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                .whitespace_nowrap()
                .cursor_pointer()
                .when(selected, |el| {
                    el.bg(ui::wash(true))
                        .text_color(c.text)
                        .font_weight(t.text.row_selected.weight())
                })
                .when(!selected, |el| el.text_color(c.text_2))
                .hover(move |el| if selected { el } else { el.bg(ui::wash(false)) })
                .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into())
                .on_click(cx.listener(move |code, event, window, cx| {
                    let is_drag = code.text_selection.borrow().dragged(event);
                    if words == Words::Selectable && is_drag {
                        return;
                    }
                    code.open_worktree(click_common.clone(), click_top.clone(), cx);
                    if words == Words::Plain {
                        cx.stop_propagation();
                        code.close_menu(cx);
                        code.focus_file(window, cx);
                    }
                })),
            &t.text.row,
        )
        .child(
            div()
                .w(px(lead))
                .h(px(lead))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .children(working.then(|| ui::agent_symbol_in(ui::AgentState::Working, lead))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .debug_selector(move || format!("code-worktree-row-{name}"))
                .child(words.of(self, &wt.name, cx)),
        )
        // After the name, as a selection goes through the words in this order.
        .children(
            is_counted
                .then(|| words.counts(self, (wt.total_added, wt.total_removed), cx))
                .flatten(),
        );
        Some(row)
    }
}

/// Lies in the row of the open worktree and scrolls the section until all of it is
/// in sight, once.
fn into_sight(open: &Opened) -> impl IntoElement + use<> {
    let scroll = open.worktrees_scroll.clone();
    let pending = open.scroll_open_worktree.clone();
    canvas(
        move |bounds, window, _| {
            if !pending.get() {
                return;
            }
            pending.set(false);
            let view = scroll.bounds();
            if view.size.height <= px(0.0) {
                return;
            }
            let mut offset = scroll.offset();
            let above = view.top() - bounds.top();
            let below = bounds.bottom() - view.bottom();
            if above > px(0.0) {
                offset.y += above;
            } else if below > px(0.0) {
                offset.y -= below;
            } else {
                return;
            }
            offset.y = offset.y.min(px(0.0)).max(-scroll.max_offset().y);
            scroll.set_offset(offset);
            window.on_next_frame(|window, _| window.refresh());
        },
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}
