//! How the pictures of a decision are drawn: an image in its frame, and a
//! Video. Drawing only looks up what was read.

use agent_interface_roster::views::decisions::{Block, Link, LinkState, Target, pictures::Source};
use gpui::{AnyElement, Context, MouseButton, SharedString, div, prelude::*, px};

use super::{
    super::{
        super::{ViewPane, selection::text as selectable},
        open_link,
        queue::act,
    },
    Held, open, picture,
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// A picture block: its frame with what it shows under it, or, for one known
/// not to be shown here, the way to its Document. `key` names the block.
pub(in crate::desktop::views::decisions) fn image(
    pane: &ViewPane,
    key: &str,
    block: &Block,
    cx: &Context<ViewPane>,
) -> AnyElement {
    let Block::Image {
        document_id, text, ..
    } = block
    else {
        return div().into_any_element();
    };
    let t = tokens();
    let column = div().flex().flex_col().gap(px(t.space.s8));
    let words = div().child(selectable(pane, text, cx));
    let document = to_document(key, document_id, cx);
    match picture(block) {
        Some((source, bytes)) => column
            .child(frame(pane, key, source, bytes, text, document, cx))
            .child(words),
        None => column.child(words).child(div().flex().child(document)),
    }
    .into_any_element()
}

/// The way to the Document a picture is in, for one that is not shown here.
fn to_document(key: &str, document_id: &str, cx: &Context<ViewPane>) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let link = Link {
        target: Target::Document {
            document_id: document_id.to_owned(),
        },
        title: "Document".into(),
        state: LinkState::Found,
    };
    let id = SharedString::from(format!("waiting-image-document-{key}"));
    act(id.clone())
        .debug_selector(move || id.to_string())
        .text_color(c.info)
        .child(ui::icon("file-text", t.size.icon - 1.0, c.info))
        .child("Open its Document")
        .on_click(cx.listener(move |pane, _, window, cx| open_link(pane, &link, window, cx)))
}

/// The room a picture has, as tall before it is read as after: the picture
/// once it is there, its edge around the picture alone, and until then, or
/// when it can't be shown, a quiet ground across the text.
fn frame(
    pane: &ViewPane,
    key: &str,
    source: Source,
    bytes: u64,
    text: &str,
    document: gpui::Stateful<gpui::Div>,
    cx: &Context<ViewPane>,
) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let id = SharedString::from(format!("waiting-image-{key}"));
    let ground = || {
        ui::text(
            div()
                .size_full()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_center()
                .content_center()
                .gap_x(px(t.space.s10))
                .px(px(t.space.s16))
                .rounded(px(t.radius.slot))
                .bg(c.field)
                .border(px(t.size.hairline))
                .border_color(ui::rule())
                .text_color(c.muted),
            &t.text.status,
        )
    };
    let inside = match pane.reports.waiting.pictures.held.get(&source) {
        None => ground().into_any_element(),
        Some(Held::Gone) => ground()
            .child(selectable(pane, "The picture is no longer there.", cx))
            .into_any_element(),
        Some(Held::Unshown) => ground()
            .child(selectable(pane, "This picture can't be shown here.", cx))
            .child(document)
            .into_any_element(),
        Some(Held::Failed) => {
            let again = SharedString::from(format!("waiting-image-again-{key}"));
            ground()
                .child(selectable(pane, "The picture could not be read.", cx))
                .child(
                    act(again.clone())
                        .debug_selector(move || again.to_string())
                        .text_color(c.text)
                        .child("Try again")
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.reports.waiting.pictures.held.remove(&source);
                            cx.notify();
                        })),
                )
                .into_any_element()
        }
        Some(Held::Shown { image, size, .. }) => div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            // As wide as it is drawn at most; narrower, it keeps its shape.
            .w(size.width)
            .max_w_full()
            .aspect_ratio(size.width / size.height)
            .rounded(px(t.radius.slot))
            .border(px(t.size.hairline))
            .border_color(ui::rule())
            .cursor_pointer()
            .role(gpui::accesskit::Role::Button)
            .aria_label(format!("Open picture: {text}"))
            .child(
                gpui::img(image.clone())
                    .size_full()
                    .rounded(px(t.radius.slot - t.size.hairline))
                    .object_fit(gpui::ObjectFit::Cover),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|pane, _, _, _| {
                    let pictures = &mut pane.reports.waiting.pictures;
                    pictures.pressed = pictures.writing.clone();
                }),
            )
            .on_click(
                cx.listener(move |pane, event: &gpui::ClickEvent, window, cx| {
                    if !pane.selection.borrow().dragged(event) {
                        open(pane, source.clone(), bytes, window, cx);
                    }
                }),
            )
            .into_any_element(),
    };
    div()
        .flex_shrink_0()
        .w_full()
        .h(px(t.size.decision_picture))
        .flex()
        .flex_col()
        .items_start()
        .child(inside)
}

/// A Video block: its title and length, with what it shows under them.
pub(in crate::desktop::views::decisions) fn video(
    pane: &ViewPane,
    block: &Block,
    cx: &Context<ViewPane>,
) -> AnyElement {
    let Block::Video {
        title,
        state,
        duration_ms,
        text,
        ..
    } = block
    else {
        return div().into_any_element();
    };
    let (t, c) = (tokens(), colors());
    let missing = *state == LinkState::Missing;
    let named = if missing {
        format!("{title} (no longer found)")
    } else {
        format!("{title} · {}", length(*duration_ms))
    };
    div()
        .flex()
        .flex_col()
        .gap(px(t.space.s4))
        .child(
            div()
                .flex()
                .gap(px(t.space.s6))
                .text_color(if missing { c.muted } else { c.text })
                // On the first line of a title that wraps.
                .child(ui::icon("film", t.size.icon - 1.0, c.muted).mt(px(t.space.s4)))
                .child(selectable(pane, &named, cx).min_w_0()),
        )
        .child(div().child(selectable(pane, text, cx)))
        .into_any_element()
}

/// A length as a clock shows it: `0:09`, `12:30`, `1:02:03`.
fn length(milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}
