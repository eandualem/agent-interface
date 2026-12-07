//! The reader every view opens a skill or a policy in: the list is replaced
//! by the document, with a back button saying where it returns to, the
//! document's place in that list, a button that copies its Markdown, a
//! summary card and the rendered text. Esc and `[` `]` do the same from the
//! keyboard.

use gpui::{AnyElement, Context, Div, div, prelude::*, px};

use super::{ViewPane, markdown, mono, selection};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// A document's text, as far as it has been read.
pub(super) enum Text<'a> {
    Loading,
    Failed(&'static str),
    /// No text, on purpose: a quiet line in its place, not an error.
    Note(&'static str),
    Ready(&'a std::sync::Arc<str>),
}

/// One open document.
pub(super) struct Page<'a> {
    /// Where the back button returns to, such as "Skills".
    pub back: String,
    /// The document's name, beside the back button.
    pub name: String,
    /// Its place in the list that opened it, and that list's length.
    pub at: Option<usize>,
    pub count: usize,
    /// What it is and who receives it.
    pub card: Div,
    pub text: Text<'a>,
    /// What the place says instead of a number, for a document the list
    /// opens and does not count, such as the base brief among the policies.
    pub apart: Option<&'static str>,
    /// For a brief's frame: its own words around the place it takes
    /// policies at, drawn with that place marked instead of as its text.
    pub frame: Option<Frame<'a>>,
}

/// A brief's frame, apart at the place its policies go.
pub(super) struct Frame<'a> {
    /// Its own words before and after that place; either may be blank.
    pub before: &'a str,
    pub after: &'a str,
    /// What goes there, and which.
    pub place: &'static str,
    pub note: &'static str,
}

/// A frame as the reader draws it: its words, with the place its policies
/// take marked between them.
fn framed(frame: &Frame<'_>, pane: &ViewPane, cx: &mut Context<ViewPane>) -> Div {
    let (t, c) = (tokens(), colors());
    let words = |text: &str, cx: &mut Context<ViewPane>| {
        (!text.trim().is_empty()).then(|| markdown::render(&markdown::document(text), pane, cx))
    };
    let before = words(frame.before, cx);
    let after = words(frame.after, cx);
    let bare = before.is_none() && after.is_none();
    let place = ui::callout(
        ui::Callout::Follows,
        None,
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s2))
            .child(selection::text(pane, frame.place, cx))
            .child(
                ui::text(div().text_color(c.muted), &t.text.meta)
                    .child(selection::text(pane, frame.note, cx)),
            ),
    );
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(t.space.s12))
        .when(bare, |column| {
            column.child(
                ui::text(div().text_color(c.text_2), &t.text.doc_body).child(selection::text(
                    pane,
                    "This brief has no words of its own, so an agent's brief is its policies alone.",
                    cx,
                )),
            )
        })
        .children(before)
        .child(place)
        .children(after)
}

/// The view's header, then the reader in place of its list.
pub(super) fn render(
    pane: &ViewPane,
    header: Div,
    page: Page<'_>,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    // Copy exactly what was read.
    let source = match page.text {
        Text::Ready(text) => Some(text.clone()),
        _ => None,
    };
    let copy = source.map(|source| {
        ui::button(
            "reader-copy",
            if pane.copied {
                "Copied"
            } else {
                "Copy Markdown"
            },
            ui::Button::Secondary,
        )
        .child(ui::icon(
            if pane.copied { "check" } else { "copy" },
            t.size.icon,
            c.muted,
        ))
        .on_click(cx.listener(move |pane, _, _, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(source.to_string()));
            pane.copied = true;
            cx.notify();
            cx.spawn(async |pane, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1500))
                    .await;
                let _ = pane.update(cx, |pane, cx| {
                    pane.copied = false;
                    if pane.visible.get() {
                        cx.notify();
                    }
                });
            })
            .detach();
        }))
    });
    let step = |id: &'static str, icon: &'static str, by: isize, cx: &mut Context<ViewPane>| {
        ui::icon_button(id, icon).on_click(cx.listener(move |pane, _, _, cx| pane.step(by, cx)))
    };
    let bar = div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s8))
        .h(px(t.size.row + t.space.s10))
        .px(px(t.space.s10))
        .border_b(px(t.size.hairline))
        .border_color(ui::rule())
        .child(
            ui::back_button("reader-back", page.back).on_click(cx.listener(|pane, _, _, cx| {
                pane.close(cx);
            })),
        )
        .child(mono(page.name).min_w_0().text_color(c.text))
        .child(div().flex_1())
        .child(step("reader-previous", "chevron-up", -1, cx))
        .child(
            ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.status).child(
                match (page.apart, page.at) {
                    (Some(apart), _) => apart.into(),
                    (None, Some(at)) => format!("{} of {}", at + 1, page.count),
                    (None, None) => "not in this list".into(),
                },
            ),
        )
        .child(step("reader-next", "chevron-down", 1, cx))
        .children(copy)
        .children(
            pane.conversation
                .clone()
                .and_then(|conversation| conversation.update(cx, |c, cx| c.collapsed(cx))),
        );
    let content: AnyElement = match page.text {
        Text::Loading => ui::text(div().text_color(c.muted), &t.text.body)
            .child("Reading…")
            .into_any_element(),
        Text::Failed(error) => ui::text(div().text_color(c.attention_text), &t.text.body)
            .child(error)
            .into_any_element(),
        Text::Note(note) => ui::text(div().text_color(c.muted), &t.text.body)
            .child(note)
            .into_any_element(),
        Text::Ready(text) => match &page.frame {
            Some(frame) => framed(frame, pane, cx).into_any_element(),
            None => div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(t.space.s12))
                .child(markdown::render(&markdown::document(text), pane, cx))
                .into_any_element(),
        },
    };
    let body = div()
        .id("reader-page")
        .w_full()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .gap(px(t.space.s16))
        .overflow_y_scroll()
        .px(px(t.space.s24))
        .py(px(t.space.s20))
        .child(page.card)
        .child(content);
    let mut hints = vec![("esc", "back"), ("[ ]", "previous, next")];
    if pane.conversation.is_some() {
        hints.push(("C", "conversation"));
    }
    let footer = ui::view_footer(&hints, "read-only");
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(header)
        .child(bar)
        .child(
            div()
                .w_full()
                .flex_1()
                .min_h_0()
                .flex()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(body)
                        .child(footer),
                )
                .children(pane.conversation.clone()),
        )
        .into_any_element()
}
