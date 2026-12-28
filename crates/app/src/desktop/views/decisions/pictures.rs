//! The pictures of the decisions that are open, images and the stills of
//! Videos: read and decoded away from the interface thread before the card
//! draws them, and let go of with it. A press shows an image over the whole
//! window.

use std::{collections::HashMap, io::Cursor, sync::Arc};

use agent_interface_roster::{
    StreamCancel,
    profiles::Connection,
    views::decisions::{
        Block, Decision, DecisionState, LinkState,
        pictures::{BYTES_LIMIT, Source, Unread, read},
    },
};
use futures::channel::oneshot;
use gpui::{
    AnyElement, App, Context, FocusHandle, Pixels, RenderImage, Size, Subscription, Task, Window,
    px, size,
};

use super::super::{
    Data, Shown as Section, ViewPane,
    conversation::{FULL_IMAGE, ShownImage, image_viewer},
    image_still,
};
use crate::desktop::design::tokens;

mod draw;
#[cfg(all(test, debug_assertions))]
mod tests;

pub(super) use draw::{image, video};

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
    /// The profile's home was away. Drawn as one still read, and read again
    /// with [`answered`].
    Away,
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
        } if *bytes <= BYTES_LIMIT && drawable(media_type) => {
            let source = Source::Document {
                revision_id: *revision_id,
                media_id: media_id.clone(),
            };
            Some((source, *bytes))
        }
        Block::Video {
            video_id,
            revision_id,
            state,
            still: Some(still),
            ..
        } if *state != LinkState::Missing
            && still.bytes <= BYTES_LIMIT
            && drawable(&still.media_type) =>
        {
            let source = Source::Still {
                video_id: video_id.clone(),
                revision_id: *revision_id,
                sha256: still.sha256.clone(),
            };
            Some((source, still.bytes))
        }
        _ => None,
    }
}

/// Whether the app decodes pictures of `media_type`.
fn drawable(media_type: &str) -> bool {
    matches!(
        media_type,
        "image/png" | "image/jpeg" | "image/gif" | "image/webp"
    )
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
            .filter(|(at, d)| waiting.unfolded(&d.decision_id, *at))
            .map(|(_, d)| d)
            .collect()
    };
    let mut wants: Vec<(Source, u64)> = Vec::new();
    for decision in shown {
        // What shows an option stands on it, with the context hidden too.
        let hidden = !waiting.history && waiting.context_hidden.contains(&decision.decision_id);
        for block in &decision.details {
            if hidden && decision.option_of(block).is_none() {
                continue;
            }
            if let Some(want) = picture(block)
                && !wants.iter().any(|(source, _)| *source == want.0)
            {
                wants.push(want);
            }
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
    let closes = pictures
        .viewing
        .as_ref()
        .filter(|viewing| !wanted(&viewing.source))
        .map(|viewing| viewing.focus.is_focused(window));
    if let Some(keyed) = closes
        && let Some((image, back)) = pictures.put_away()
    {
        gone.extend(image);
        // The window is drawn again with its native pages. The keys it had
        // go back over whatever took them as the view went.
        cx.on_next_frame(window, move |pane, window, cx| {
            if keyed {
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

/// Core gave the decisions, so the pictures it refused because the profile's
/// home was away are read again when the pane is drawn next.
pub(in crate::desktop::views) fn answered(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    let held = &mut pane.reports.waiting.pictures.held;
    let before = held.len();
    held.retain(|_, held| !matches!(held, Held::Away));
    if held.len() != before && pane.visible.get() {
        cx.notify();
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
        Err(Unread::HomeAway) => Held::Away,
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
