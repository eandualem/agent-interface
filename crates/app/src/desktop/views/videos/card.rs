//! A video's card in the list.

use gpui::{Context, SharedString, Window, div, prelude::*, px};

use super::{Spot, Videos, entry, listing, selection, stills};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

impl Videos {
    /// A video's card: its still with its length, its title with a dot while
    /// it is new, then who made it and when. A title too long for it is
    /// whole in its tip. Only the still has a shape: the pointer strengthens
    /// its edge, and the keyboard's card has the ring of a selected one round
    /// it, on the page's ground: the ring is half see-through, and over a
    /// bright still it would be gone.
    pub(super) fn card(
        &mut self,
        place: usize,
        Spot { width, near }: Spot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (t, c) = (tokens(), colors());
        if near {
            self.built = self.built.max(place + 1);
        }
        let record = self.held.records[place].clone();
        let opened = record.clone();
        let entry = &entry(&record, self.new.contains(&record.video_id));
        let focused = self.list.cursor.as_deref() == Some(entry.key.as_str());
        let side = (width * window.scale_factor()).ceil() as u32;
        let still = if near {
            self.stills.want(&record, side)
        } else {
            stills::Still::Awaited
        };
        let card = SharedString::from(format!("video-card-{}", entry.key));
        let corner = px(t.radius.card);
        // Laid over the still, so it takes no room from the picture.
        let edge = div()
            .absolute()
            .inset_0()
            .rounded(corner)
            .border(px(t.size.hairline))
            .border_color(ui::rule())
            .group_hover(card.clone(), |el| el.border_color(ui::rule_strong()));
        let picture = div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(listing::page_ground())
            .rounded(corner)
            .map(|el| match still {
                stills::Still::Shown(image) => el.child(
                    gpui::img(image)
                        .size_full()
                        .rounded(corner)
                        .object_fit(gpui::ObjectFit::Contain),
                ),
                stills::Still::Awaited => el,
                stills::Still::Unreadable => el.child(ui::icon("film", t.size.icon_large, c.muted)),
            })
            .child(
                ui::text(
                    div()
                        .absolute()
                        .right(px(t.space.s8))
                        .bottom(px(t.space.s8))
                        .flex()
                        .items_center()
                        .h(px(t.size.chip - t.space.s4))
                        .px(px(t.space.s6))
                        .rounded(px(t.radius.key))
                        .bg(ui::over_picture())
                        .text_color(c.text),
                    &t.text.meta,
                )
                .child(length(record.duration_ms)),
            )
            .child(edge)
            .children(focused.then(|| ui::selection_ring(t.radius.card + t.space.s4, t.space.s4)));
        self.selection
            .borrow_mut()
            .resume(self.first_word + 2 * place);
        let title = ui::text(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_color(c.text),
            &t.text.row_selected,
        )
        .child(selection::row_text(self, &entry.title, cx));
        let dot = entry.tag.map_or(0.0, |_| t.size.dot + t.space.s8);
        let whole = (title_width(&entry.title, window) > width - dot)
            .then(|| SharedString::from(entry.title.clone()));
        let words = div()
            .flex_shrink_0()
            .h(px(t.size.list_video_words))
            .flex()
            .flex_col()
            .pt(px(t.space.s6))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .children(entry.tag.map(|_| ui::dot(c.accent)))
                    .child(title.id("title").when_some(whole, |el, whole| {
                        el.tooltip(move |_, cx| {
                            cx.new(|_| {
                                ui::Tip::new(whole.clone()).max_width(tokens().size.list_tip)
                            })
                            .into()
                        })
                    })),
            )
            .child(
                ui::text(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .whitespace_nowrap()
                        .text_color(c.muted),
                    &t.text.status,
                )
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(selection::row_text(self, &entry.who, cx)),
                )
                .child(
                    ui::text(listing::time(entry, listing::today()), &t.text.status)
                        .font_family(t.font.ui.clone())
                        .ml_auto(),
                ),
            );
        div()
            .id(card.clone())
            .group(card)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .cursor_pointer()
            .children(focused.then(|| self.reveal.mark()))
            .child(picture)
            .child(words)
            .on_click(
                cx.listener(move |view, event: &gpui::ClickEvent, window, cx| {
                    if !view.selection.borrow().dragged(event) {
                        view.open(opened.clone(), true, window, cx);
                    }
                }),
            )
    }
}

/// A card's height at its width: a still of 16 to 9 over its words.
pub(super) fn height(width: f32) -> f32 {
    (width * 9.0 / 16.0).round() + tokens().size.list_video_words
}

/// How wide `title` is on a card, whole.
fn title_width(title: &str, window: &Window) -> f32 {
    let style = &tokens().text.row_selected;
    let mut run = window.text_style().to_run(title.len());
    run.font.weight = style.weight();
    window
        .text_system()
        .shape_line(title.to_owned().into(), style.size(), &[run], None)
        .width
        .into()
}

/// A length as a clock shows it: `0:09`, `12:30`, `1:02:03`.
pub(in crate::desktop::views) fn length(milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}
