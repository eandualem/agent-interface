//! The one bar over an opened document or sheet: the way back to its list,
//! its title and writer, then its own controls at the end. In a pane
//! narrower than the lists' slim width the way back is its arrow alone and
//! the writer goes, so the title keeps its room.

use gpui::{AnyElement, Context, SharedString, div, prelude::*, px};

use super::{Shown, ViewPane, listing, reports};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// What an opened document or sheet puts in its bar.
pub(super) struct Reader {
    pub title: String,
    pub writer: String,
    /// Its controls, at the bar's end.
    pub controls: gpui::Div,
}

/// Whether the pane is too narrow for the bar's full form.
pub(super) fn narrow(pane: &ViewPane) -> bool {
    pane.reports.width.slim()
}

/// The bar, then `content` under it. A quick view keeps its own header.
pub(super) fn frame(
    pane: &ViewPane,
    reader: Reader,
    content: impl IntoElement,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    if pane.quick {
        return reports::column_bar_frame(pane, reader.controls, content, cx);
    }
    let (t, c) = (tokens(), colors());
    let narrow = narrow(pane);
    let tip = SharedString::from(reader.title.clone());
    let title = ui::text(
        div()
            .id("reader-title")
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .text_color(c.text),
        &t.text.reader_title,
    )
    .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into())
    .child(reader.title);
    let writer = (!narrow).then(|| {
        ui::text(
            div()
                .flex_shrink_0()
                .ml(px(t.space.s4))
                .whitespace_nowrap()
                .text_color(c.muted),
            &t.text.status,
        )
        .child(reader.writer)
    });
    let bar = div()
        .debug_selector(|| "reader-bar".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.size.reader_gap))
        .h(px(t.size.quick_header))
        .px(px(t.space.s10))
        .border_b(px(t.size.hairline))
        .border_color(ui::rule())
        .whitespace_nowrap()
        .child(back(pane, narrow, cx))
        .child(title)
        .children(writer)
        .child(div().flex_1())
        .child(reader.controls.flex_shrink_0());
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .child(listing::measure(&pane.reports.width, &cx.entity(), |_| {}))
        .child(bar)
        .child(
            div()
                .w_full()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(content),
        )
        .into_any_element()
}

/// Back to the list the document or sheet was opened from: its arrow and
/// name, then a rule; its arrow alone when `narrow`.
fn back(pane: &ViewPane, narrow: bool, cx: &mut Context<ViewPane>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let list = if pane.shown == Shown::Sheets {
        "Sheets"
    } else {
        "Documents"
    };
    let button = div()
        .id("reader-back")
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(px(t.space.s4))
        .h(px(if narrow {
            t.size.reader_control
        } else {
            t.size.reader_back
        }))
        .rounded(px(t.radius.tab))
        .cursor_pointer()
        .text_color(c.muted)
        .hover(|el| el.bg(ui::wash(false)))
        .debug_selector(|| "reader-back".into())
        .child(ui::icon("chevron-left", t.size.icon + 1.0, c.muted))
        .on_click(cx.listener(|pane, _, window, cx| {
            if pane.shown == Shown::Sheets {
                if let Some(sheets) = pane.sheets.clone() {
                    sheets.update(cx, |s, cx| {
                        s.focus(window, cx);
                        s.back(cx);
                    });
                }
            } else {
                pane.leave_reader(cx);
            }
        }));
    let button = if narrow {
        button
            .w(px(t.size.reader_control))
            .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(list)).into())
    } else {
        button
            .pl(px(t.space.s6))
            .pr(px(t.space.s10))
            .child(ui::text(div(), &t.text.row).child(list))
    };
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .child(button)
        .when(!narrow, |el| {
            el.child(
                div()
                    .flex_shrink_0()
                    .w(px(t.size.hairline))
                    .h(px(t.space.s16))
                    .ml(px(t.size.reader_gap))
                    .mr(px(t.space.s6))
                    .bg(ui::rule_strong()),
            )
        })
}

/// "Show the newest", over an earlier version than the newest.
pub(super) fn newest_pill(id: &'static str) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.size.action))
            .px(px(t.space.s10))
            .rounded(px(t.radius.tab))
            .bg(c.accent_soft)
            .text_color(c.accent_text)
            .cursor_pointer()
            .debug_selector(move || id.into()),
        &t.text.status,
    )
    .font_weight(t.text.row_selected.weight())
    .child("Show the newest")
}
