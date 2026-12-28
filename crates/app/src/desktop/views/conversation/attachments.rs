//! Image attachments, thumbnail loading, and full-size viewer for a conversation.

use std::{collections::VecDeque, sync::Arc};

use agent_interface_roster::conversations::{self as stored, Body, Kind};
use gpui::{AnyElement, App, Context, FocusHandle, SharedString, Window, div, prelude::*, px};

use super::{Conversation, ImageSends, REQUESTED_IMAGES, SHOWN_IMAGES, images};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    notes::NoteDrag,
};

impl Conversation {
    /// Whether the person may add images: in a Document's conversation that
    /// Core keeps, which stores them with the message.
    pub(super) fn attachable(&self) -> bool {
        !self.blocked
            && self.stored.as_ref().is_some_and(|stored| {
                stored.kind == Kind::Document && stored.supported == Some(true)
            })
    }

    /// Why Send waits for images, if it does: some are still being read, or
    /// an earlier message's are still going up, which its later messages
    /// must not overtake.
    pub(super) fn images_busy(&self, cx: &App) -> Option<&'static str> {
        images_busy(self.loading_images, self.sending_images(cx))
    }

    /// Whether a message's images are going up to this conversation, from
    /// this view or another of it.
    pub(super) fn sending_images(&self, cx: &App) -> bool {
        self.target().is_some_and(|target| {
            cx.try_global::<ImageSends>()
                .is_some_and(|sends| sends.busy(&target.thread()))
        })
    }

    /// Add images from `sources` to the draft, up to a message's most.
    pub(super) fn attach(&mut self, sources: Vec<images::Source>, cx: &mut Context<Self>) {
        if !self.attachable() || sources.is_empty() {
            return;
        }
        let most = stored::IMAGES_PER_MESSAGE;
        let room = self.image_room();
        self.image_note =
            (sources.len() > room).then(|| format!("A message can carry {most} images."));
        let sources: Vec<images::Source> = sources.into_iter().take(room).collect();
        if sources.is_empty() {
            cx.notify();
            return;
        }
        self.loading_images += sources.len();
        let count = sources.len();
        // Each batch is decoded after the one before, so separate pastes
        // never decode more at once than one choice of files does.
        let executor = cx.background_executor().clone();
        let earlier = self.attaching.take();
        self.attaching = Some(cx.spawn(async move |this, cx| {
            if let Some(earlier) = earlier {
                earlier.await;
            }
            let loaded = executor
                .spawn(async move { sources.into_iter().map(images::load).collect::<Vec<_>>() })
                .await;
            let _ = this.update(cx, |conversation, cx| {
                conversation.loading_images = conversation.loading_images.saturating_sub(count);
                // Sync before pushing newly loaded pictures so they do not
                // cancel out another pane's picture with the same label (such
                // as "pasted image") when subtracting live local images.
                conversation.sync_draft(cx);
                for picked in loaded {
                    match picked {
                        Ok(_) if conversation.draft_images.len() >= most => {
                            conversation.image_note =
                                Some(format!("A message can carry {most} images."));
                        }
                        Ok(picked) => conversation.draft_images.push(picked),
                        Err(why) => conversation.image_note = Some(why),
                    }
                }
                conversation.persist_draft_images(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Add image files dropped on the conversation to the draft.
    pub(super) fn drop_images(
        &mut self,
        paths: &gpui::ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.attachable() {
            return;
        }
        let sources = paths.paths().iter().cloned().map(images::Source::File);
        self.attach(sources.collect(), cx);
        window.prevent_default();
        cx.stop_propagation();
    }

    /// Put a note dragged from the pad into the draft, where the caret is.
    pub(super) fn drop_note(
        &mut self,
        drag: &NoteDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.blocked {
            return;
        }
        // Its images go along as attachments when all of them fit; else
        // each stands in the text as its file's path, as in a terminal.
        let fits = |files: &Vec<_>| {
            files.is_empty() || self.attachable() && files.len() <= self.image_room()
        };
        let Some((text, files)) = drag
            .chat()
            .filter(|(_, files)| fits(files))
            .or_else(|| Some((drag.text()?, Vec::new())))
        else {
            return;
        };
        self.field.update(cx, |field, cx| field.insert(&text, cx));
        // In the order they stand in it.
        self.attach(files.into_iter().map(images::Source::File).collect(), cx);
        drag.pasted(window, cx);
        let focus = self.field.read(cx).focus.clone();
        window.focus(&focus, cx);
    }

    /// Ask for image files to add to the draft.
    pub(super) fn choose_images(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let _ = this.update(cx, |conversation, cx| {
                let sources = paths.into_iter().map(images::Source::File).collect();
                conversation.attach(sources, cx);
            });
        })
        .detach();
    }

    /// How many more images the draft can take.
    pub(super) fn image_room(&self) -> usize {
        stored::IMAGES_PER_MESSAGE.saturating_sub(self.draft_images.len() + self.loading_images)
    }

    /// The images whose thumbnails the thread keeps: those the person
    /// asked for, latest first, then the thread's newest.
    pub(super) fn wanted_images(&self) -> Vec<String> {
        let Some(stored) = self.stored.as_ref().filter(|stored| stored.live()) else {
            return Vec::new();
        };
        let held: Vec<&str> = stored
            .earlier
            .iter()
            .chain(stored.page.iter().flat_map(|page| &page.entries))
            .filter_map(|entry| match &entry.body {
                Body::Message { attachments, .. } => Some(attachments),
                _ => None,
            })
            .flatten()
            .rev()
            .map(|attachment| attachment.attachment_id.as_str())
            .collect();
        kept_images(&held, &self.requested_images)
    }

    /// Read image `id`'s thumbnail before others, as the person asked.
    pub(super) fn request_image(&mut self, id: &str, cx: &mut Context<Self>) {
        self.requested_images.retain(|requested| requested != id);
        if self.requested_images.len() == REQUESTED_IMAGES {
            self.requested_images.pop_front();
        }
        self.requested_images.push_back(id.to_owned());
        self.wanted_images.insert(id.to_owned());
        self.images_refused = false;
        if matches!(self.shown_images.get(id), Some(images::Shown::Failed)) {
            self.shown_images.remove(id);
        }
        self.read_images(cx);
        cx.notify();
    }

    /// Read the next image the thread keeps that isn't here yet, one at a
    /// time and only while the thread is in view, so a long thread never
    /// crowds Core's readers: those asked for first, then the newest,
    /// as the thread opens at its end. Only its thumbnail is kept.
    pub(super) fn read_images(&mut self, cx: &mut Context<Self>) {
        if self.reading_image || self.images_refused || !self.open || !self.shown() {
            return;
        }
        let wanted = self
            .wanted_images()
            .into_iter()
            .find(|id| !self.shown_images.contains_key(id));
        let (Some(id), Some(target)) = (wanted, self.target()) else {
            return;
        };
        self.shown_images.insert(id.clone(), images::Shown::Loading);
        self.reading_image = true;
        let read = id.clone();
        let worker = cx.background_executor().spawn(async move {
            match target.image(&read) {
                Ok(bytes) => Ok(images::still(&bytes, images::THUMBNAIL)),
                Err(error) if error.home_is_away() => Err(error),
                Err(_) => Ok(None),
            }
        });
        cx.spawn(async move |this, cx| {
            let thumbnail = worker.await;
            let _ = this.update(cx, |conversation, cx| {
                conversation.reading_image = false;
                // The profile's home is away: neither this one nor another is asked
                // for until Core gives the messages again.
                let Ok(thumbnail) = thumbnail else {
                    conversation.images_refused = true;
                    if matches!(
                        conversation.shown_images.get(&id),
                        Some(images::Shown::Loading)
                    ) {
                        conversation.shown_images.remove(&id);
                    }
                    cx.notify();
                    return;
                };
                // Only into the place it was read for: a sent image's own
                // thumbnail may have taken it, drawn already, or the thread
                // let it go, hidden or moved on, meanwhile.
                if matches!(
                    conversation.shown_images.get(&id),
                    Some(images::Shown::Loading)
                ) {
                    conversation.shown_images.insert(
                        id,
                        thumbnail.map_or(images::Shown::Failed, images::Shown::Ready),
                    );
                }
                conversation.read_images(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Show `original` over the window, decoding it at a bounded size, and
    /// reading it from Core first if it is stored.
    pub(super) fn open_image(
        &mut self,
        original: images::Original,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.release_view(window);
        self.viewing = Some(images::Shown::Loading);
        self.viewing_generation += 1;
        self.viewer_next = Some(original);
        window.focus(&self.viewer_focus, cx);
        self.read_view(cx);
        cx.notify();
    }

    /// Read the image chosen for the full view, unless one is being read:
    /// then it waits, and only the latest choice is read after it.
    pub(super) fn read_view(&mut self, cx: &mut Context<Self>) {
        if self.viewer_reading {
            return;
        }
        let Some(original) = self.viewer_next.take() else {
            return;
        };
        self.viewer_reading = true;
        let generation = self.viewing_generation;
        let target = self.target();
        let worker = cx.background_executor().spawn(async move {
            let bytes = match original {
                images::Original::Bytes(bytes) => bytes,
                images::Original::Stored(id) => Arc::new(target?.image(&id).ok()?),
            };
            images::still(&bytes, images::FULL)
        });
        cx.spawn(async move |this, cx| {
            let image = worker.await;
            let _ = this.update(cx, |conversation, cx| {
                conversation.viewer_reading = false;
                if conversation.viewing_generation == generation && conversation.viewing.is_some() {
                    conversation.viewing =
                        Some(image.map_or(images::Shown::Failed, images::Shown::Ready));
                    cx.notify();
                }
                conversation.read_view(cx);
            });
        })
        .detach();
    }

    /// Whether an image covers the window, so native pages must be hidden.
    pub fn covers_window(&self) -> bool {
        self.open && self.shown() && self.viewing.is_some()
    }

    /// Let go of the full view's pixels, in the window's atlas too, and of
    /// an image chosen but not yet read.
    pub(super) fn release_view(&mut self, window: &mut Window) {
        self.viewer_next = None;
        if let Some(images::Shown::Ready(image)) = self.viewing.take() {
            let _ = window.drop_image(image);
        }
        for image in self.retired.drain(..) {
            let _ = window.drop_image(image);
        }
    }

    /// Drop the thumbnails the thread no longer keeps, such as older ones
    /// or those after moving to another document, so they don't pile up.
    pub(super) fn forget_images(&mut self, window: &mut Window) {
        if !self.stored_live() {
            return;
        }
        self.wanted_images = self.wanted_images().into_iter().collect();
        let gone: Vec<String> = self
            .shown_images
            .keys()
            .filter(|id| !self.wanted_images.contains(id.as_str()))
            .cloned()
            .collect();
        for id in gone {
            if let Some(images::Shown::Ready(image)) = self.shown_images.remove(&id) {
                let _ = window.drop_image(image);
            }
        }
    }

    /// Let go of a hidden conversation's pixels: they are read again when it
    /// shows. Released once the window is done drawing, so from it too.
    pub(in super::super) fn release_hidden(&mut self, cx: &mut Context<Self>) {
        self.viewer_next = None;
        let viewed = match self.viewing.take() {
            Some(images::Shown::Ready(image)) => Some(image),
            _ => None,
        };
        let released: Vec<Arc<gpui::RenderImage>> = std::mem::take(&mut self.shown_images)
            .into_values()
            .filter_map(|shown| match shown {
                images::Shown::Ready(image) => Some(image),
                _ => None,
            })
            .chain(self.retired.drain(..))
            .chain(viewed)
            .collect();
        if !released.is_empty() {
            cx.defer(move |cx| {
                for image in released {
                    cx.drop_image(image, None);
                }
            });
        }
    }

    /// Drop every image's pixels from the window, as the conversation goes.
    pub(super) fn release_images(&mut self, window: &mut Window) {
        self.release_view(window);
        let thumbnails = std::mem::take(&mut self.shown_images)
            .into_values()
            .filter_map(|shown| match shown {
                images::Shown::Ready(image) => Some(image),
                _ => None,
            })
            .chain(self.draft_images.drain(..).map(|picked| picked.thumbnail))
            .chain(
                self.messages
                    .iter_mut()
                    .flat_map(|message| message.images.drain(..))
                    .map(|picked| picked.thumbnail),
            );
        for image in thumbnails {
            let _ = window.drop_image(image);
        }
    }

    /// Small copies of images, each opening its image full size; with
    /// `removable`, each has a button that takes it out of the draft. A
    /// stored image that could not be read is read again when chosen.
    pub(super) fn thumbnails<'a>(
        &self,
        key: &str,
        pictures: impl Iterator<Item = (Option<&'a images::Shown>, images::Original)>,
        removable: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let side = px(t.size.send_button * if removable { 2.0 } else { 3.0 });
        let mut row = div().flex().flex_wrap().gap(px(t.space.s6));
        let mut any = false;
        for (at, (picture, original)) in pictures.enumerate() {
            any = true;
            let frame = div()
                .id(SharedString::from(format!("{key}-image-{at}")))
                .relative()
                .size(side)
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(t.radius.pane))
                .overflow_hidden()
                .border(px(t.size.hairline))
                .border_color(c.line_strong)
                .bg(c.surface);
            let frame = match picture {
                Some(images::Shown::Ready(image)) => frame
                    .cursor_pointer()
                    .role(gpui::accesskit::Role::Button)
                    .aria_label("Open image")
                    .child(
                        gpui::img(image.clone())
                            .size_full()
                            .object_fit(gpui::ObjectFit::Cover),
                    )
                    .on_click(cx.listener(move |conversation, _, window, cx| {
                        conversation.open_image(original.clone(), window, cx)
                    })),
                Some(images::Shown::Failed) => ui::text(frame, &t.text.meta)
                    .text_color(c.muted)
                    .text_center()
                    .cursor_pointer()
                    .role(gpui::accesskit::Role::Button)
                    .aria_label("Image not read. Try again")
                    .child("Try again")
                    .on_click(cx.listener(move |conversation, _, _, cx| {
                        if let images::Original::Stored(id) = &original {
                            conversation.request_image(id, cx);
                        }
                    })),
                None if matches!(&original, images::Original::Stored(id)
                    if !self.wanted_images.contains(id)) =>
                {
                    ui::text(frame, &t.text.meta)
                        .text_color(c.muted)
                        .text_center()
                        .cursor_pointer()
                        .role(gpui::accesskit::Role::Button)
                        .aria_label("Show image")
                        .child("Show image")
                        .on_click(cx.listener(move |conversation, _, _, cx| {
                            if let images::Original::Stored(id) = &original {
                                conversation.request_image(id, cx);
                            }
                        }))
                }
                _ => frame.child(ui::sending_spinner(SharedString::from(format!(
                    "{key}-image-{at}-reading"
                )))),
            };
            let frame = if removable {
                frame.child(
                    div()
                        .absolute()
                        .top(px(t.space.s2))
                        .right(px(t.space.s2))
                        .child(
                            ui::icon_button(SharedString::from(format!("{key}-remove-{at}")), "x")
                                .role(gpui::accesskit::Role::Button)
                                .aria_label("Remove image")
                                .bg(c.panel)
                                .on_click(cx.listener(move |conversation, _, window, cx| {
                                    if at < conversation.draft_images.len() {
                                        let removed = conversation.draft_images.remove(at);
                                        let _ = window.drop_image(removed.thumbnail);
                                    }
                                    conversation.image_note = None;
                                    conversation.persist_draft_images(cx);
                                    cx.stop_propagation();
                                    cx.notify();
                                })),
                        ),
                )
            } else {
                frame
            };
            row = row.child(frame);
        }
        any.then_some(row)
    }

    /// The image the person opened. Native pages are hidden meanwhile (see
    /// [`Self::covers_window`]).
    pub(super) fn viewer(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(viewer(
            "conversation-image-viewer",
            self.viewing.as_ref()?,
            &self.viewer_focus,
            Self::close_viewer,
            window,
            cx,
        ))
    }

    pub(super) fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_view(window);
        let focus = self.field.read(cx).focus.clone();
        window.focus(&focus, cx);
        cx.notify();
    }
}

/// `viewing` over the whole window, as the element `id`; a click or Escape
/// runs `close`. Whoever draws it gives `focus` the keys.
pub(in crate::desktop::views) fn viewer<V: 'static>(
    id: &'static str,
    viewing: &images::Shown,
    focus: &FocusHandle,
    close: fn(&mut V, &mut Window, &mut Context<V>),
    window: &Window,
    cx: &Context<V>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let size = window.viewport_size();
    let content = match viewing {
        images::Shown::Ready(image) => gpui::img(image.clone())
            .size_full()
            .object_fit(gpui::ObjectFit::Contain)
            .into_any_element(),
        images::Shown::Loading => {
            ui::sending_spinner(SharedString::from(format!("{id}-reading"))).into_any_element()
        }
        images::Shown::Failed => ui::text(div().text_color(c.muted), &t.text.body)
            .child("The image could not be read.")
            .into_any_element(),
    };
    gpui::deferred(
        gpui::anchored()
            .position(gpui::point(px(0.), px(0.)))
            .child(
                div()
                    .id(id)
                    .track_focus(focus)
                    .role(gpui::accesskit::Role::Dialog)
                    .aria_label("Image. Click or press Escape to close.")
                    .w(size.width)
                    .h(size.height)
                    .p(px(t.space.s28))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(gpui::Rgba {
                        a: 0.92,
                        ..c.ground
                    })
                    .occlude()
                    .cursor_pointer()
                    .child(content)
                    .on_click(cx.listener(move |view, _, window, cx| close(view, window, cx)))
                    .on_key_down(cx.listener(
                        move |view, event: &gpui::KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                cx.stop_propagation();
                                close(view, window, cx);
                            }
                        },
                    )),
            ),
    )
    .with_priority(2)
    .into_any_element()
}

/// Why Send waits: images still being read (`loading`), or an earlier
/// message's images still going up (`sending`), which a later message must
/// not overtake.
pub(super) fn images_busy(loading: usize, sending: bool) -> Option<&'static str> {
    if loading > 0 {
        Some("Adding images…")
    } else if sending {
        Some("Sending images…")
    } else {
        None
    }
}

/// The images a thread keeps thumbnails of, from those it `held`, newest
/// first: the ones `requested` still there, latest first, then the newest,
/// up to [`SHOWN_IMAGES`].
pub(super) fn kept_images(held: &[&str], requested: &VecDeque<String>) -> Vec<String> {
    let mut kept: Vec<String> = requested
        .iter()
        .rev()
        .filter(|id| held.contains(&id.as_str()))
        .cloned()
        .collect();
    for id in held.iter().take(SHOWN_IMAGES) {
        if !kept.iter().any(|known| known == id) {
            kept.push((*id).to_owned());
        }
    }
    kept
}
