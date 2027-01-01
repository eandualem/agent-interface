//! Draws a view by Metal without a screen or a window server, for the pictures of
//! the main window and of single views. Both halves of the tests have it.

use std::{path::PathBuf, time::Duration};

#[cfg(target_os = "macos")]
use gpui::{AppContext as _, px, size};
use gpui::{HeadlessAppContext, WindowHandle};

use super::register_app_actions;
use crate::desktop::settings;

#[cfg(target_os = "macos")]
fn headless() -> HeadlessAppContext {
    HeadlessAppContext::with_platform(
        std::sync::Arc::new(gpui_apple::AppleTextSystem::new()),
        std::sync::Arc::new(crate::desktop::icons::Assets),
        gpui_platform::current_headless_renderer,
    )
}

#[cfg(not(target_os = "macos"))]
fn headless() -> HeadlessAppContext {
    panic!("pictures are drawn on macOS")
}

/// The folder `PICTURES` names, and an app that draws without a screen, in
/// the theme `THEME` names.
pub(super) fn studio() -> (PathBuf, HeadlessAppContext) {
    let out = PathBuf::from(std::env::var_os("PICTURES").expect("PICTURES names a folder"));
    std::fs::create_dir_all(&out).unwrap();
    let mut cx = headless();
    cx.allow_parking();
    settings::Settings {
        theme: std::env::var("THEME").unwrap_or_else(|_| "dark".into()),
        ..Default::default()
    }
    .apply();
    cx.update(register_app_actions);
    (out, cx)
}

/// Draw `window` until the replies, which come from real threads, have settled.
/// `step` runs before each frame. The app's own clock stands still meanwhile.
pub(super) fn settle<V: gpui::Render + 'static>(
    window: WindowHandle<V>,
    cx: &mut HeadlessAppContext,
    mut step: impl FnMut(&mut V, &mut gpui::Window, &mut gpui::Context<V>),
) {
    for _ in 0..15 {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(100));
        window
            .update(cx, |view, window, cx| {
                step(view, window, cx);
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        cx.capture_screenshot(window.into()).unwrap();
    }
}

/// Draw the view `build` makes, alone in a window `width` by `height`, into
/// the folder `PICTURES` names. `step` runs before each frame, to press what
/// the picture needs once it is there.
#[cfg(target_os = "macos")]
pub(in crate::desktop) fn draw<V: gpui::Render + 'static>(
    name: &str,
    (width, height): (f32, f32),
    build: impl FnOnce(&mut gpui::Window, &mut gpui::Context<V>) -> V,
    step: impl FnMut(&mut V, &mut gpui::Window, &mut gpui::Context<V>),
) {
    let (out, mut cx) = studio();
    let window = cx
        .open_window(size(px(width), px(height)), |window, cx| {
            cx.new(|cx| build(window, cx))
        })
        .unwrap();
    settle(window, &mut cx, step);
    let file = out.join(format!("{name}.png"));
    cx.capture_screenshot(window.into())
        .unwrap()
        .save(&file)
        .unwrap();
    println!("{}", file.display());
    window
        .update(&mut cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
}
