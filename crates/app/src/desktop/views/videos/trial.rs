//! A window with the Videos list alone, for its benchmark and pictures
//! (`examples/videos-list.rs`).

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use agent_interface_roster::videos::Source;
use gpui::{
    AppContext as _, Bounds, Context, Entity, Render, Window, WindowBounds, WindowOptions, div,
    point, prelude::*, px, size,
};

use super::super::reports::{Reach, bar_frame};
use super::{Next, Videos, listing::Menu};
use crate::desktop::{
    design::{colors, tokens},
    icons, settings, zoom,
};

/// The window to open.
pub struct Setup {
    /// A theme's name, such as `dark`.
    pub theme: String,
    /// Its width and height in points.
    pub size: (f32, f32),
    /// Build every card at each draw, as a list that is not windowed does.
    pub build_all: bool,
    /// Whether the video at a place, newest first, is new.
    pub new: fn(usize) -> bool,
}

/// What the list holds before a step.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    /// How long the last step's draw took on the processor: building,
    /// laying out and painting the window's scene, without the graphics
    /// card's part.
    pub draw: Duration,
    /// How many videos are held.
    pub videos: usize,
    /// Whether a page is being read.
    pub paging: bool,
    /// Whether the last page is held.
    pub whole: bool,
    /// How far down the list is scrolled, and how far it goes, in points.
    pub at: f32,
    /// See [`Self::at`].
    pub end: f32,
    /// Stills kept, their bytes of pixels, and those of them in or near
    /// sight.
    pub stills: (usize, usize, usize),
    /// Stills being read now.
    pub reading: usize,
    /// Stills read, and reads cancelled, so far.
    pub read: (usize, usize),
}

/// What to do next.
pub enum Step {
    /// Scroll so far down, draw, and wait for so long.
    Draw(f32, Duration),
    /// Turn the wheel so far down over the middle of the cards, draw, and
    /// wait for so long.
    Wheel(f32, Duration),
    /// Say that videos were published or corrected.
    Changed,
    /// Draw again after so long.
    Wait(Duration),
    /// Mark the videos held as [`Setup::new`] says.
    Mark,
    /// Open the menu that orders the list, or close it.
    Menu,
    /// Search for this.
    Search(String),
    /// Press this key, such as `down`.
    Key(&'static str),
    /// Close the window.
    End,
}

pub(super) struct Stage(pub(super) Entity<Videos>);

impl Render for Stage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let controls = self
            .0
            .update(cx, |videos, cx| videos.header_controls(window, cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(c.surface)
            .text_color(c.text)
            .font_family(t.font.ui.clone())
            .text_size(t.text.row.size())
            .child(bar_frame(div().child(controls), Reach::Column, None))
            .child(div().flex_1().min_h_0().child(self.0.clone()))
    }
}

/// Open the list on `source` and take the steps `step` names until it ends.
pub fn run(source: Arc<dyn Source>, setup: Setup, mut step: impl FnMut(&Look) -> Step + 'static) {
    let application = gpui::Application::with_platform(zoom::platform());
    application.with_assets(icons::Assets).run(move |cx| {
        settings::Settings {
            theme: setup.theme.clone(),
            ..Default::default()
        }
        .apply();
        let bounds = Bounds::new(
            point(px(0.), px(0.)),
            size(px(setup.size.0), px(setup.size.1)),
        );
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        let mut list = None;
        let window = cx
            .open_window(options, |window, cx| {
                let videos = cx.new(|cx| Videos::new(source, window, cx));
                if setup.build_all {
                    // Past any list's end, and still a number to count with.
                    videos.update(cx, |videos, _| videos.reach = 1e6);
                }
                list = Some(videos.clone());
                cx.new(|_| Stage(videos))
            })
            .expect("a window opens");
        let videos = list.expect("the window made its list");
        cx.spawn(async move |cx| {
            let mut took = Duration::ZERO;
            loop {
                let next = videos.read_with(cx, |videos, _| step(&look(videos, took)));
                let mut wait = Duration::from_millis(1);
                // Not `window.update`: that holds the stage, which a draw
                // needs.
                let done = cx.update_window(window.into(), |_, window, cx| {
                    match next {
                        Step::Draw(to, after) => {
                            wait = after;
                            videos.update(cx, |videos, cx| {
                                let to = point(px(0.), px(-to));
                                videos.reveal.handle().set_offset(to);
                                cx.notify();
                            });
                        }
                        Step::Wheel(down, after) => {
                            wait = after;
                            let area = videos.read(cx).reveal.handle().bounds();
                            let turned = gpui::ScrollWheelEvent {
                                position: area.center(),
                                delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-down))),
                                ..Default::default()
                            };
                            window.dispatch_event(gpui::PlatformInput::ScrollWheel(turned), cx);
                        }
                        Step::Changed => videos.update(cx, |videos, cx| videos.changed(cx)),
                        Step::Wait(after) => wait = after,
                        Step::Mark => videos.update(cx, |videos, cx| {
                            videos.new = videos
                                .held
                                .records
                                .iter()
                                .enumerate()
                                .filter(|(place, _)| (setup.new)(*place))
                                .map(|(_, record)| record.video_id.clone())
                                .collect();
                            cx.notify();
                        }),
                        Step::Menu => videos.update(cx, |videos, cx| {
                            videos.list.toggle(Menu::Sort);
                            cx.notify();
                        }),
                        Step::Search(query) => videos.update(cx, |videos, cx| {
                            videos.list.query = query;
                            videos.ask(cx);
                        }),
                        Step::Key(key) => videos.update(cx, |videos, cx| {
                            let key = gpui::Keystroke::parse(key).expect("a key");
                            videos.key(&key, window, cx);
                        }),
                        Step::End => return true,
                    }
                    let started = Instant::now();
                    window.draw(cx).clear(cx);
                    took = started.elapsed();
                    // The next frame of the window itself shows the same.
                    window.refresh();
                    false
                });
                if done.expect("the window stays open until the end") {
                    cx.update(|cx| cx.quit());
                    return;
                }
                cx.background_executor().timer(wait).await;
            }
        })
        .detach();
    });
}

fn look(videos: &Videos, draw: Duration) -> Look {
    let count = videos.stills.count();
    Look {
        draw,
        videos: videos.held.records.len(),
        paging: videos.reading.is_some(),
        whole: videos.next == Next::End,
        at: -f32::from(videos.reveal.handle().offset().y),
        end: videos.reveal.handle().max_offset().y.into(),
        stills: (count.held, count.bytes, count.near),
        reading: count.reading,
        read: (count.loaded, count.cancelled),
    }
}
