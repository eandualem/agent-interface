//! How the pictures of a decision are drawn: an image in its frame, and a
//! Video. Drawing only looks up what was read.

use agent_interface_roster::views::decisions::{Block, Link, LinkState, Target, pictures::Source};
use gpui::{AnyElement, Context, MouseButton, SharedString, div, prelude::*, px, relative};

use super::{
    super::{
        super::{ViewPane, selection::text as selectable},
        open_link, opens,
        queue::act,
    },
    Held, open, picture,
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// How wide the room of a picture is for its height, until it is as tall as
/// it gets.
const ROOM: f32 = 4.0 / 3.0;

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

/// The room a picture has, as wide as the text and as tall as that width
/// allows, before it is read as after: the picture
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
    let t = tokens();
    let id = SharedString::from(format!("waiting-image-{key}"));
    let inside = match pane.reports.waiting.pictures.held.get(&source) {
        Some(Held::Shown { image, size, .. }) => div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            // Narrower, it keeps its shape: no wider than the room, nor than
            // it may be to be no taller.
            .flex_shrink_0()
            .w(size.width)
            .max_w(relative((size.width / size.height / ROOM).min(1.0)))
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
        held => without(pane, key, source, held, cx, |ground| {
            ground
                .child(selectable(pane, "This picture can't be shown here.", cx))
                .child(document)
        })
        .into_any_element(),
    };
    div()
        .relative()
        .flex_shrink_0()
        .w_full()
        .max_h(px(t.size.decision_picture))
        .overflow_hidden()
        .child(height_of(ROOM))
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .items_start()
                // At its foot: what it shows stands right under it.
                .justify_end()
                .child(inside),
        )
}

/// Gives what it stands in the height that goes with its width at `shape`,
/// width by height. With the shape on that element itself, the column around
/// it would be measured with the height of its full width, and stay open by
/// the difference where it is drawn narrower.
fn height_of(shape: f32) -> gpui::Div {
    div().w_full().aspect_ratio(shape)
}

/// The quiet ground where a picture is not, or not yet.
fn ground() -> gpui::Div {
    let (t, c) = (tokens(), colors());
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
}

/// What stands in the place of the picture at `source`, which is not `held`
/// to be drawn: nothing while it is read, else why, with Try again where
/// that can help. `unshown` says it of one that can't be drawn here.
fn without(
    pane: &ViewPane,
    key: &str,
    source: Source,
    held: Option<&Held>,
    cx: &Context<ViewPane>,
    unshown: impl FnOnce(gpui::Div) -> gpui::Div,
) -> gpui::Div {
    match held {
        None => ground(),
        Some(Held::Gone) => ground().child(selectable(pane, "The picture is no longer there.", cx)),
        Some(Held::Failed) => {
            let again = SharedString::from(format!("waiting-image-again-{key}"));
            ground()
                .child(selectable(pane, "The picture could not be read.", cx))
                .child(
                    act(again.clone())
                        .debug_selector(move || again.to_string())
                        .text_color(colors().text)
                        .child("Try again")
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            // Not a press on the Video it stands for too.
                            cx.stop_propagation();
                            pane.reports.waiting.pictures.held.remove(&source);
                            cx.notify();
                        })),
                )
        }
        Some(Held::Unshown | Held::Shown { .. }) => unshown(ground()),
    }
}

/// A Video block: its still with its length, and a play mark where the app
/// can open it, then its title and what it shows. The still's room has the
/// Video's own shape from the first draw. One no longer found is its title
/// and words alone.
pub(in crate::desktop::views::decisions) fn video(
    pane: &ViewPane,
    key: &str,
    block: &Block,
    cx: &Context<ViewPane>,
) -> AnyElement {
    let Block::Video {
        video_id,
        revision_id,
        title,
        state,
        duration_ms,
        width,
        height,
        text,
        ..
    } = block
    else {
        return div().into_any_element();
    };
    let (t, c) = (tokens(), colors());
    let missing = *state == LinkState::Missing;
    let screen = (!missing).then(|| {
        let (across, down) = match (*width, *height) {
            (0, _) | (_, 0) => (1920.0, 1080.0),
            (width, height) => (width as f32, height as f32),
        };
        // Never larger than the Video itself.
        let fit = (t.size.decision_prose / across)
            .min(t.size.decision_picture / down)
            .min(1.0);
        let source = picture(block).map(|(source, _)| source);
        let held = source
            .as_ref()
            .and_then(|source| pane.reports.waiting.pictures.held.get(source));
        let film = |ground: gpui::Div| ground.child(ui::icon("film", t.size.icon_large, c.muted));
        let still = match (held, source) {
            (Some(Held::Shown { image, .. }), _) => ground().p_0().child(
                gpui::img(image.clone())
                    .size_full()
                    .rounded(px(t.radius.slot - t.size.hairline))
                    .object_fit(gpui::ObjectFit::Contain),
            ),
            (held, Some(source)) => without(pane, key, source, held, cx, film),
            (_, None) => film(ground()),
        };
        let link = Link {
            target: Target::Video {
                video_id: video_id.clone(),
                revision_id: Some(*revision_id),
            },
            title: title.clone(),
            state: *state,
        };
        let opens = opens(&link.target);
        // Only where a press plays something.
        let play = (opens && matches!(held, Some(Held::Shown { .. }))).then(|| {
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(t.size.decision_play))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(ui::over_picture())
                        .child(ui::icon("agent-play", t.size.decision_play, c.text)),
                )
        });
        let long = ui::text(
            div()
                .absolute()
                .right(px(t.space.s8))
                .bottom(px(t.space.s8))
                .px(px(t.space.s6))
                .rounded(px(t.radius.key))
                .bg(ui::over_picture())
                .text_color(c.text),
            &t.text.meta,
        )
        .child(length(*duration_ms));
        let id = SharedString::from(format!("waiting-video-{key}"));
        div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            .relative()
            .flex_shrink_0()
            .w_full()
            .max_w(px(across * fit))
            .child(height_of(across / down))
            .child(div().absolute().inset_0().child(still))
            .children(play)
            .child(long)
            .when(opens, |el| {
                el.cursor_pointer()
                    .role(gpui::accesskit::Role::Button)
                    .aria_label(format!("Open Video: {title}"))
                    .on_click(
                        cx.listener(move |pane, event: &gpui::ClickEvent, window, cx| {
                            if !pane.selection.borrow().dragged(event) {
                                open_link(pane, &link, window, cx);
                            }
                        }),
                    )
            })
    });
    let named = if missing {
        format!("{title} (no longer found)")
    } else {
        title.clone()
    };
    div()
        .flex()
        .flex_col()
        .gap(px(t.space.s8))
        .children(screen)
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
