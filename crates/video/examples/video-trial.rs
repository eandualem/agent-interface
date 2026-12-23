//! Compares ways to play a video in a window of the app's own drawing: how
//! evenly pictures come, how soon the first one is there, how exact a seek
//! is, and what it costs. Benchmark scaffolding, not product UI.
//!
//! `video-trial OUT [VP9]` writes its clips and pictures into the folder OUT
//! and runs every measurement in a process of its own; VP9 is the folder with
//! what `video-clips` made. It opens windows, which must stay in sight. It is
//! silent unless `VIDEO_TRIAL_SOUND` is set. Linux makes its own VP9 clips
//! and takes OUT from `BENCH_OUT` too.

use std::{rc::Rc, sync::Arc};

use agent_interface_video::trial::{PANE, Stage};
use futures::StreamExt;
use gpui::{
    ActivationPolicy, AnyElement, App, AppContext, Bounds, Context, IntoElement, ParentElement,
    Render, Styled, TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds,
    WindowOptions, canvas, div, px, rgb, size,
};
use gpui_platform::application;
use raw_window_handle::HasWindowHandle;

fn main() {
    let words: Vec<String> = std::env::args().skip(1).collect();
    system::main(words);
}

/// What differs between the systems a trial's window runs on.
struct System<P> {
    clock: fn() -> f64,
    show: fn(&P) -> AnyElement,
    /// Lets go of a picture that stood in the window, given the one that
    /// stands there now.
    let_go: fn(P, Option<&P>, &mut Window),
}

/// A trial's window.
struct Trial<P: 'static> {
    stage: Rc<Stage<P>>,
    system: System<P>,
    /// Whether the next display turn is already asked for.
    asked: bool,
    see_through: bool,
}

impl<P: 'static> Trial<P> {
    fn turn(&mut self, display: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (draw, again) = self.stage.turn(display);
        if draw {
            cx.notify();
        }
        if again && !std::mem::replace(&mut self.asked, true) {
            let this = cx.weak_entity();
            window.on_next_frame(move |window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.asked = false;
                    this.turn(true, window, cx);
                });
            });
        }
    }
}

impl<P: 'static> Render for Trial<P> {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        for old in self.stage.old.take() {
            (self.system.let_go)(old, self.stage.picture.borrow().as_ref(), window);
        }
        let (x, y, width, height) = PANE;
        let place = |element: gpui::Div| {
            element
                .absolute()
                .left(px(x as f32))
                .top(px(y as f32))
                .w(px(width as f32))
                .h(px(height as f32))
        };
        let picture = self.stage.picture.borrow().as_ref().map(self.system.show);
        let mut pane = place(div()).children(picture);
        if !self.see_through {
            pane = pane.bg(rgb(0x101010));
        }
        let menu = self.stage.menu().then(|| {
            div()
                .absolute()
                .left(px(180.0))
                .top(px(160.0))
                .w(px(320.0))
                .p_2()
                .rounded_lg()
                .border_1()
                .border_color(rgb(0x505050))
                .bg(rgb(0x202020))
                .text_color(rgb(0xf0f0f0))
                .children(
                    ["Play from here", "Copy the moment", "Open in a window"]
                        .map(|line| div().p_2().child(line)),
                )
        });
        let stage = self.stage.clone();
        div()
            .size_full()
            .child(
                div()
                    .h(px(y as f32))
                    .w_full()
                    .p_2()
                    .bg(rgb(0x181818))
                    .text_color(rgb(0xc0c0c0))
                    .child("Video trial"),
            )
            .child(pane)
            .children(menu)
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, (), _, _| stage.painted.borrow_mut().push((stage.clock)()),
                )
                .absolute()
                .size_0(),
            )
    }
}

/// Open a window, do what `script` says on its stage, and end the process.
fn run<P, F>(system: System<P>, see_through: bool, script: impl FnOnce(Rc<Stage<P>>) -> F + 'static)
where
    P: 'static,
    F: Future<Output = Result<(), String>> + 'static,
{
    application().run(move |cx: &mut App| {
        // It opens in front without taking the focus from another app.
        cx.set_activation_policy(ActivationPolicy::Accessory);
        let (_, y, width, height) = PANE;
        let content = size(px(width as f32), px((y + height) as f32));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, content, cx))),
            titlebar: Some(TitlebarOptions {
                title: Some("Agent Interface video trial".into()),
                ..Default::default()
            }),
            focus: false,
            // GPUI else draws a window without focus 30 times a second.
            inactive_frame_interval: None,
            is_resizable: false,
            window_background: if see_through {
                WindowBackgroundAppearance::Transparent
            } else {
                WindowBackgroundAppearance::Opaque
            },
            ..Default::default()
        };
        let opened = cx.open_window(options, |window, cx| {
            let (wake, mut woken) = futures::channel::mpsc::unbounded();
            let timers = cx.background_executor().clone();
            let stage = Stage::new(
                system.clock,
                Arc::new(move || {
                    let _ = wake.unbounded_send(());
                }),
                Box::new(move |time| Box::pin(timers.timer(time))),
            );
            stage.window.set(
                HasWindowHandle::window_handle(window)
                    .ok()
                    .map(|handle| handle.as_raw()),
            );
            println!(
                "  a pane of {}x{} points at a scale of {}",
                PANE.2,
                PANE.3,
                window.scale_factor()
            );
            if let Some(card) = window.gpu_specs() {
                println!(
                    "  drawn by {}, {} {}{}",
                    card.device_name,
                    card.driver_name,
                    card.driver_info,
                    if card.is_software_emulated {
                        ": the processor, no GPU"
                    } else {
                        ""
                    }
                );
            }
            let done = script(stage.clone());
            cx.new(|cx: &mut Context<Trial<P>>| {
                cx.spawn_in(window, async move |this, cx| {
                    while woken.next().await.is_some() {
                        let _ = this.update_in(cx, |this, window, cx| this.turn(false, window, cx));
                    }
                })
                .detach();
                cx.spawn(async move |_, cx| {
                    let ended = done.await;
                    if let Err(why) = &ended {
                        println!("  FAILED: {why}");
                    }
                    // Quitting ends the process with 0 on some systems.
                    if ended.is_err() {
                        std::process::exit(1);
                    }
                    cx.update(|cx| cx.quit());
                })
                .detach();
                Trial {
                    stage,
                    system,
                    asked: false,
                    see_through,
                }
            })
        });
        if let Err(error) = opened {
            println!("  FAILED to open a window: {error}");
            std::process::exit(1);
        }
    });
}

#[cfg(target_os = "macos")]
mod system {
    use std::path::{Path, PathBuf};

    use agent_interface_video::{
        mac::clock,
        trial::mac::{Buffer, every, one},
    };
    use gpui::{IntoElement, Styled, surface};

    pub fn main(words: Vec<String>) {
        match &words[..] {
            [first, rest @ ..] if first == "one" => {
                let words = rest.to_vec();
                let see_through = words.iter().any(|word| word == "layer");
                let show =
                    |picture: &Buffer| surface(picture.clone()).size_full().into_any_element();
                let system = super::System {
                    clock,
                    show,
                    let_go: |_, _, _| (),
                };
                super::run(system, see_through, |stage| one(stage, words));
            }
            [out, vp9 @ ..] if vp9.len() < 2 => {
                let whole = |path: &String| -> PathBuf {
                    std::path::absolute(Path::new(path)).expect("a path")
                };
                let out = whole(out);
                std::fs::create_dir_all(&out).expect("the folder OUT");
                if let Err(error) = every(&out, vp9.first().map(whole).as_deref()) {
                    println!("\nFAILED: {error}");
                    std::process::exit(1);
                }
            }
            _ => println!("usage: video-trial OUT [VP9]"),
        }
    }
}

#[cfg(target_os = "linux")]
mod system {
    use std::{path::Path, rc::Rc, sync::Arc};

    use agent_interface_video::{
        linux::clock,
        trial::linux::{Buffer, Make, every, one},
    };
    use gpui::{IntoElement, RenderImage, Styled, img};

    fn image(picture: &Buffer) -> Arc<RenderImage> {
        let image = picture.image.downcast_ref::<Arc<RenderImage>>();
        image.expect("an image this made").clone()
    }

    pub fn main(words: Vec<String>) {
        let result = match &words[..] {
            [first, rest @ ..] if first == "one" => {
                let words = rest.to_vec();
                let show = |picture: &Buffer| img(image(picture)).size_full().into_any_element();
                let system = super::System {
                    clock,
                    show,
                    // GPUI keeps an image on the graphics card until told.
                    let_go: |old, stands, window| {
                        let old = image(&old);
                        if stands.is_none_or(|stands| !Arc::ptr_eq(&image(stands), &old)) {
                            let _ = window.drop_image(old);
                        }
                    },
                };
                let make: Make = |width, height, bytes| {
                    let pixels = image::RgbaImage::from_raw(width as u32, height as u32, bytes);
                    let pixels = pixels.expect("four bytes for each pixel");
                    Rc::new(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
                };
                return super::run(system, false, move |stage| one(stage, words, make));
            }
            [out] => every(Path::new(out)),
            // The build runner passes no words.
            _ => match std::env::var("BENCH_OUT") {
                Ok(out) => every(Path::new(&out)),
                Err(_) => Err("usage: video-trial OUT".into()),
            },
        };
        if let Err(error) = result {
            println!("\nFAILED: {error}");
            std::process::exit(1);
        }
    }
}
