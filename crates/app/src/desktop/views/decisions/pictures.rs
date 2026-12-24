//! The pictures of the decisions that are open: read and decoded away from
//! the interface thread before the card draws them, in a frame whose height
//! never changes, and let go of with the card. A press shows one over the
//! whole window.

use std::{collections::HashMap, io::Cursor, sync::Arc};

use agent_interface_roster::{
    StreamCancel,
    profiles::Connection,
    views::decisions::{
        Block, Decision, DecisionState, Link, LinkState, Target,
        pictures::{BYTES_LIMIT, Source, Unread, read},
    },
};
use futures::channel::oneshot;
use gpui::{
    AnyElement, App, Context, FocusHandle, MouseButton, Pixels, RenderImage, SharedString, Size,
    Subscription, Task, Window, div, prelude::*, px, size,
};

use super::{
    super::{
        Data, Shown as Section, ViewPane,
        conversation::{FULL_IMAGE, ShownImage, image_viewer},
        image_still,
        selection::text as selectable,
    },
    open_link,
    queue::act,
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

#[cfg(all(test, debug_assertions))]
mod tests;

/// How many are read and decoded at once.
const AT_ONCE: usize = 2;

/// What the frame of a picture holds.
enum Held {
    Shown {
        image: Arc<RenderImage>,
        /// How large it is drawn where there is room.
        size: Size<Pixels>,
        /// The pixels to a point it was decoded for.
        scale: f32,
    },
    Gone,
    /// Read, and not a picture this app can draw.
    Unshown,
    /// Not read; another try may.
    Failed,
}

struct Reading {
    cancel: StreamCancel,
    _task: Task<()>,
}

/// The picture shown over the whole window. It is drawn whenever it is set:
/// native pages hide for it.
struct Viewing {
    source: Source,
    shown: ShownImage,
    focus: FocusHandle,
    back: Back,
    cancel: StreamCancel,
    _blur: Subscription,
    _task: Task<()>,
}

/// Where the keys go back to when the large view closes.
struct Back {
    /// The decision whose note had them.
    note: Option<String>,
    /// What had them otherwise.
    other: Option<FocusHandle>,
}

impl Back {
    fn give(self, pane: &ViewPane, window: &mut Window, cx: &mut App) {
        let note = self
            .note
            .and_then(|id| pane.reports.waiting.notes.get(&id))
            .map(|note| note.read(cx).focus.clone());
        if let Some(focus) = note.or(self.other) {
            window.focus(&focus, cx);
        }
    }
}

#[derive(Default)]
pub(in crate::desktop::views) struct Pictures {
    held: HashMap<Source, Held>,
    /// Those being read. One cancelled stays until its read ended, as it
    /// still takes one of [`AT_ONCE`].
    reading: HashMap<Source, Reading>,
    viewing: Option<Viewing>,
    /// The decision whose note had the keys when the pane was last drawn. A
    /// press anywhere in a pane takes them before the picture pressed is told.
    writing: Option<String>,
    /// The same when a picture was pressed.
    pressed: Option<String>,
}

impl Pictures {
    fn is_empty(&self) -> bool {
        self.held.is_empty() && self.reading.is_empty() && self.viewing.is_none()
    }

    /// Keep what a read gave. A picture that could not be read again larger
    /// stays as it is. Returns the image it replaces.
    fn keep(&mut self, source: Source, new: Held, at: f32) -> Option<Arc<RenderImage>> {
        if !matches!(new, Held::Shown { .. })
            && let Some(Held::Shown { scale, .. }) = self.held.get_mut(&source)
        {
            *scale = at;
            return None;
        }
        match self.held.insert(source, new) {
            Some(Held::Shown { image, .. }) => Some(image),
            _ => None,
        }
    }

    /// Close the large view: its image, to let go of, and where the keys go.
    fn put_away(&mut self) -> Option<(Option<Arc<RenderImage>>, Back)> {
        let viewing = self.viewing.take()?;
        viewing.cancel.stop();
        let image = match viewing.shown {
            ShownImage::Ready(image) => Some(image),
            _ => None,
        };
        Some((image, viewing.back))
    }

    /// Stop every read and let go of every picture.
    pub(in crate::desktop::views) fn release(&mut self, cx: &mut App) {
        let mut old = std::mem::take(self);
        for reading in old.reading.values() {
            reading.cancel.stop();
        }
        let large = old.put_away().and_then(|(image, _)| image);
        let small = old.held.into_values().filter_map(|held| match held {
            Held::Shown { image, .. } => Some(image),
            _ => None,
        });
        let_go(small.chain(large).collect(), cx);
    }
}

/// Take `images` off the graphics card too, once no window is drawing.
fn let_go(images: Vec<Arc<RenderImage>>, cx: &mut App) {
    if images.is_empty() {
        return;
    }
    cx.defer(move |cx| {
        for image in images {
            cx.drop_image(image, None);
        }
    });
}

/// Whether the pane shows Waiting on You, the queue or the history.
fn on_waiting(pane: &ViewPane) -> bool {
    pane.view.kind == agent_interface_model::ViewKind::Reports
        && pane.shown == Section::Records
        && pane.reports.open.is_none()
        && pane.reports.query == agent_interface_roster::views::ReportQuery::Waiting
}

/// Whether a picture covers the window, so native pages must be hidden.
pub(in crate::desktop::views) fn cover(pane: &ViewPane) -> bool {
    on_waiting(pane) && pane.reports.waiting.pictures.viewing.is_some()
}

/// Where the bytes of `block`'s picture are and how many they are said to
/// be; none for a block without one, or with one known not to be shown here.
fn picture(block: &Block) -> Option<(Source, u64)> {
    match block {
        Block::Image {
            revision_id,
            media_id,
            media_type,
            bytes,
            ..
        } if *bytes <= BYTES_LIMIT
            && matches!(
                media_type.as_str(),
                "image/png" | "image/jpeg" | "image/gif" | "image/webp"
            ) =>
        {
            let source = Source::Document {
                revision_id: *revision_id,
                media_id: media_id.clone(),
            };
            Some((source, *bytes))
        }
        _ => None,
    }
}

/// The pictures of the decisions open in the pane, each once, in the order
/// they stand.
fn wanted(pane: &ViewPane) -> Vec<(Source, u64)> {
    let Some(Data::Decisions(page)) = pane.data.as_ref().filter(|_| on_waiting(pane)) else {
        return Vec::new();
    };
    let waiting = &pane.reports.waiting;
    let shown: Vec<&Decision> = if waiting.history {
        let shown = |d: &&Decision| waiting.shown.as_ref() == Some(&d.decision_id);
        page.items.iter().filter(shown).collect()
    } else {
        let open = page.items.iter().filter(|d| d.state == DecisionState::Open);
        open.enumerate()
            .filter(|(at, d)| {
                waiting.unfolded(&d.decision_id, *at)
                    && !waiting.context_hidden.contains(&d.decision_id)
            })
            .map(|(_, d)| d)
            .collect()
    };
    let mut wants: Vec<(Source, u64)> = Vec::new();
    for want in shown.iter().flat_map(|d| &d.details).filter_map(picture) {
        if !wants.iter().any(|(source, _)| *source == want.0) {
            wants.push(want);
        }
    }
    wants
}

/// Before the pane is drawn: start reading the pictures it is about to show,
/// and stop reading and let go of those it no longer does. A picture never
/// changes, so one held is not read again however often the queue is.
pub(in crate::desktop::views) fn settle(
    pane: &mut ViewPane,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) {
    let wants = wanted(pane);
    if wants.is_empty() && pane.reports.waiting.pictures.is_empty() {
        return;
    }
    let writing = pane
        .reports
        .waiting
        .notes
        .iter()
        .find(|(_, note)| note.read(cx).focus.is_focused(window))
        .map(|(id, _)| id.clone());
    let connection = pane.connection.clone();
    let pictures = &mut pane.reports.waiting.pictures;
    pictures.writing = writing;
    let wanted = |source: &Source| wants.iter().any(|(want, _)| want == source);
    let mut gone = Vec::new();
    // Its decision left, was folded or changed its picture.
    if pictures
        .viewing
        .as_ref()
        .is_some_and(|viewing| !wanted(&viewing.source))
        && let Some((image, back)) = pictures.put_away()
    {
        gone.extend(image);
        // The window is drawn again with its native pages.
        cx.on_next_frame(window, move |pane, window, cx| {
            if window.focused(cx).is_none() {
                back.give(pane, window, cx);
            }
            cx.notify();
        });
    }
    pictures.held.retain(|source, held| {
        let keep = wanted(source);
        if !keep && let Held::Shown { image, .. } = held {
            gone.push(image.clone());
        }
        keep
    });
    for (source, reading) in &pictures.reading {
        if !wanted(source) {
            reading.cancel.stop();
        }
    }
    let_go(gone, cx);
    let Some(connection) = connection else {
        return;
    };
    let scale = window.scale_factor();
    for (source, bytes) in wants {
        if pictures.reading.len() >= AT_ONCE {
            break;
        }
        let known = pictures.held.get(&source).is_some_and(|held| match held {
            Held::Shown { scale: at, .. } => *at >= scale,
            _ => true,
        });
        if known || pictures.reading.contains_key(&source) {
            continue;
        }
        let cancel = StreamCancel::new();
        let read = apart({
            let (connection, source, cancel) = (connection.clone(), source.clone(), cancel.clone());
            move || load(&connection, &source, bytes, scale, &cancel)
        });
        let task = cx.spawn({
            let (source, cancel) = (source.clone(), cancel.clone());
            async move |pane, cx| {
                let held = read.await.unwrap_or(Held::Failed);
                let _ = pane.update(cx, |pane, cx| {
                    let pictures = &mut pane.reports.waiting.pictures;
                    pictures.reading.remove(&source);
                    // Cancelled, it only makes room for the next.
                    if cancel.is_live() {
                        let old = pictures.keep(source, held, scale);
                        let_go(old.into_iter().collect(), cx);
                    }
                    cx.notify();
                });
            }
        });
        pictures.reading.insert(
            source,
            Reading {
                cancel,
                _task: task,
            },
        );
    }
}

/// Run `read` on a thread of its own, as Videos reads: it blocks until Core
/// answers or it is cancelled, and a Core that hangs must not keep the
/// workers every view shares.
fn apart<T: Send + 'static>(
    read: impl FnOnce() -> Option<T> + Send + 'static,
) -> impl Future<Output = Option<T>> {
    let (tell, told) = oneshot::channel();
    let started = std::thread::Builder::new()
        .name("decision-picture".into())
        .spawn(move || {
            let _ = tell.send(read());
        });
    if let Err(error) = started {
        tracing::warn!(%error, "Could not start a read of a decision's picture");
    }
    async move { told.await.ok().flatten() }
}

/// What the frame of the picture at `source` holds; none when cancelled.
fn load(
    connection: &Connection,
    source: &Source,
    bytes: u64,
    scale: f32,
    cancel: &StreamCancel,
) -> Option<Held> {
    Some(match read(connection, source, bytes, cancel) {
        Ok(encoded) => decode(&encoded, scale).unwrap_or(Held::Unshown),
        Err(Unread::Cancelled) => return None,
        Err(Unread::Gone) => Held::Gone,
        Err(Unread::TooLarge) => Held::Unshown,
        Err(Unread::Failed) => Held::Failed,
    })
}

/// `encoded` at the size its frame has room for, at `scale` pixels to a
/// point, and how large it is drawn: never larger than a point for each of
/// its own pixels.
fn decode(encoded: &[u8], scale: f32) -> Option<Held> {
    let (width, height) = image::ImageReader::new(Cursor::new(encoded))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    let long = width.max(height) as f32;
    let short = width.min(height).max(1) as f32;
    let t = tokens();
    let (across, down) = (t.size.decision_prose, t.size.decision_picture);
    // Its longest side when it lies: one that stands needs no more.
    let side = across.min(down * long / short) * scale;
    let image = image_still(encoded, side.ceil() as u32)?;
    let pixels = image.size(0);
    let (width, height) = (
        i32::from(pixels.width) as f32,
        i32::from(pixels.height) as f32,
    );
    let fit = (long / width.max(height))
        .min(across / width)
        .min(down / height);
    Some(Held::Shown {
        image,
        size: size(px(width * fit), px(height * fit)),
        scale,
    })
}

/// Show the picture at `source` over the whole window.
fn open(
    pane: &mut ViewPane,
    source: Source,
    bytes: u64,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) {
    let Some(connection) = pane.connection.clone() else {
        return;
    };
    let focus = cx.focus_handle();
    // The keys went elsewhere, such as to another pane: it would otherwise
    // cover the window and miss Escape.
    let blur = cx.on_blur(&focus, window, |pane, window, cx| {
        if let Some((image, _)) = pane.reports.waiting.pictures.put_away() {
            let_go(image.into_iter().collect(), cx);
            // Told while the window draws, the view would not be drawn again.
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
    });
    let cancel = StreamCancel::new();
    let large = apart({
        let (source, cancel) = (source.clone(), cancel.clone());
        move || {
            let encoded = read(&connection, &source, bytes, &cancel).ok()?;
            image_still(&encoded, FULL_IMAGE)
        }
    });
    // Dropped with its view: what it reads always belongs to the one open.
    let task = cx.spawn(async move |pane, cx| {
        let image = large.await;
        let _ = pane.update(cx, |pane, cx| {
            if let Some(viewing) = &mut pane.reports.waiting.pictures.viewing {
                viewing.shown = image.map_or(ShownImage::Failed, ShownImage::Ready);
                cx.notify();
            }
        });
    });
    let other = window.focused(cx);
    window.focus(&focus, cx);
    let pictures = &mut pane.reports.waiting.pictures;
    pictures.viewing = Some(Viewing {
        source,
        shown: ShownImage::Loading,
        focus,
        back: Back {
            note: pictures.pressed.take(),
            other,
        },
        cancel,
        _blur: blur,
        _task: task,
    });
    cx.notify();
}

fn close(pane: &mut ViewPane, window: &mut Window, cx: &mut Context<ViewPane>) {
    if let Some((image, back)) = pane.reports.waiting.pictures.put_away() {
        let_go(image.into_iter().collect(), cx);
        back.give(pane, window, cx);
        cx.notify();
    }
}

/// The picture opened, over the whole window.
pub(super) fn viewer(
    pane: &ViewPane,
    window: &Window,
    cx: &Context<ViewPane>,
) -> Option<AnyElement> {
    let viewing = pane.reports.waiting.pictures.viewing.as_ref()?;
    Some(image_viewer(
        "waiting-image-viewer",
        &viewing.shown,
        &viewing.focus,
        close,
        window,
        cx,
    ))
}

/// A picture block: its frame with what it shows under it, or, for one known
/// not to be shown here, the way to its Document. `key` names the block.
pub(super) fn image(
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
pub(super) fn video(pane: &ViewPane, block: &Block, cx: &Context<ViewPane>) -> AnyElement {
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
