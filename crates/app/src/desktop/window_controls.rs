//! Theme-matched Linux captions and invisible resize hit areas.
//! Opaque X11 windows do not need a compositing manager to own their caption.

use gpui::{Decorations, Div, IntoElement, MouseButton, ResizeEdge, Window, div, prelude::*, px};

use super::{
    components as ui,
    design::{colors, tokens},
};

#[cfg(target_os = "linux")]
mod linux;

/// Set as a global, it makes a test's windows draw the app's own title bar:
/// they have no native window whose caption the app could take over.
#[cfg(test)]
pub(super) struct OwnCaption;

#[cfg(test)]
impl gpui::Global for OwnCaption {}

/// How tall the title bar is that the app draws itself at the top of `window`,
/// or 0 where it draws none. All else in the window starts under it.
pub(super) fn caption_height(window: &Window, _cx: &mut gpui::App) -> f32 {
    // A tiling window manager places and frames its windows itself.
    let tiling = tiling_window_manager();
    #[cfg(target_os = "linux")]
    let owned_caption = !tiling && linux::caption(window, _cx);
    #[cfg(not(target_os = "linux"))]
    let owned_caption = false;
    let client = !tiling
        && (owned_caption
            || (cfg!(target_os = "linux")
                && matches!(window.window_decorations(), Decorations::Client { .. })))
        && !window.is_fullscreen();
    #[cfg(test)]
    let client = client || _cx.has_global::<OwnCaption>();
    if client { tokens().size.titlebar } else { 0.0 }
}

pub(super) fn frame(
    content: impl IntoElement,
    title: &'static str,
    window: &mut Window,
    cx: &mut gpui::App,
) -> Div {
    let caption = caption_height(window, cx);
    let client = caption > 0.0;
    let (t, c) = (tokens(), colors());
    let mut frame = div().relative().size_full().flex().flex_col();
    if client {
        frame = frame.child(
            div()
                .id("window-caption")
                .debug_selector(|| "window-caption".into())
                .flex()
                .items_center()
                .flex_shrink_0()
                .h(px(caption))
                .pl(px(t.space.s12))
                .text_color(c.text_2)
                .font_family(t.font.ui.clone())
                .text_size(t.text.status.size())
                .on_mouse_down(MouseButton::Left, |event, window, _| {
                    if event.click_count == 2 {
                        window.zoom_window();
                    } else {
                        window.start_window_move();
                    }
                })
                .child(div().flex_1().child(title))
                .child(button("window-minimize", "minus", |_, window, _| {
                    window.minimize_window()
                }))
                .child(button(
                    "window-maximize",
                    if window.is_maximized() {
                        "layers"
                    } else {
                        "square"
                    },
                    |_, window, _| window.zoom_window(),
                ))
                .child(close_button()),
        );
    }
    frame = frame.child(div().flex_1().min_h_0().w_full().child(content));
    if client && !window.is_maximized() {
        // Client decorations also own edge resizing. Corners are painted last.
        for (id, edge) in [
            ("resize-top", ResizeEdge::Top),
            ("resize-bottom", ResizeEdge::Bottom),
            ("resize-left", ResizeEdge::Left),
            ("resize-right", ResizeEdge::Right),
            ("resize-top-left", ResizeEdge::TopLeft),
            ("resize-top-right", ResizeEdge::TopRight),
            ("resize-bottom-left", ResizeEdge::BottomLeft),
            ("resize-bottom-right", ResizeEdge::BottomRight),
        ] {
            let top = matches!(
                edge,
                ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight
            );
            let bottom = matches!(
                edge,
                ResizeEdge::Bottom | ResizeEdge::BottomLeft | ResizeEdge::BottomRight
            );
            let left = matches!(
                edge,
                ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft
            );
            let right = matches!(
                edge,
                ResizeEdge::Right | ResizeEdge::TopRight | ResizeEdge::BottomRight
            );
            frame = frame.child(
                div()
                    .id(id)
                    .absolute()
                    .when(top, |el| el.top_0())
                    .when(bottom, |el| el.bottom_0())
                    .when(left, |el| el.left_0())
                    .when(right, |el| el.right_0())
                    .when(top || bottom, |el| el.h(px(t.space.s4)))
                    .when(left || right, |el| el.w(px(t.space.s4)))
                    .when(!left && !right, |el| el.w_full())
                    .when(!top && !bottom, |el| el.h_full())
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        window.start_window_resize(edge);
                        cx.stop_propagation();
                    }),
            );
        }
    }
    frame
}

/// Whether a tiling window manager, such as Hyprland, Sway, i3, niri or
/// river, runs the desktop. It gives windows no minimize or maximize and
/// frames them itself, so the app draws no caption of its own there.
pub(super) fn tiling_window_manager() -> bool {
    static TILING: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        cfg!(target_os = "linux") && tiling_in(|name| std::env::var(name).ok())
    });
    *TILING
}

/// The desktop's own names first (`XDG_CURRENT_DESKTOP` may list several);
/// a window manager that sets none, as i3 doesn't, is known by its IPC socket.
fn tiling_in(var: impl Fn(&str) -> Option<String>) -> bool {
    const TILING: [&str; 15] = [
        "hyprland",
        "sway",
        "i3",
        "niri",
        "river",
        "qtile",
        "bspwm",
        "dwm",
        "dwl",
        "awesome",
        "xmonad",
        "herbstluftwm",
        "leftwm",
        "spectrwm",
        "miracle-wm",
    ];
    const SOCKETS: [&str; 4] = [
        "HYPRLAND_INSTANCE_SIGNATURE",
        "SWAYSOCK",
        "I3SOCK",
        "NIRI_SOCKET",
    ];
    let set = |name: &str| var(name).filter(|value| !value.trim().is_empty());
    match set("XDG_CURRENT_DESKTOP") {
        Some(desktops) => desktops
            .split(':')
            .any(|desktop| TILING.contains(&desktop.trim().to_ascii_lowercase().as_str())),
        None => SOCKETS.iter().any(|socket| set(socket).is_some()),
    }
}

fn close_button() -> impl IntoElement {
    // As Close Window does, so a window may keep unsaved work: it may ask on
    // the first request, which the second of a double click does not answer.
    let close = ui::fresh_click(|_, window, cx| {
        window.dispatch_action(Box::new(super::CloseWindow), cx);
    });
    button("window-close", "x", close)
}

fn button(
    id: &'static str,
    label: &'static str,
    action: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .debug_selector(|| id.into())
            .h_full()
            .w(px(t.size.titlebar))
            .flex()
            .items_center()
            .justify_center()
            .text_color(c.text_2)
            .hover(|el| el.bg(ui::wash(true)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |event, window, cx| {
                action(event, window, cx);
                cx.stop_propagation();
            })
            .child(ui::icon(label, t.size.icon, c.text_2)),
        &t.text.body,
    )
}

#[cfg(test)]
mod tests {
    use super::tiling_in;

    /// A window may answer the first request to close with a question, such as
    /// about an unsaved theme, and closes on the second.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_double_click_on_a_windows_x_asks_once_to_close_it(cx: &mut gpui::TestAppContext) {
        use crate::desktop::{CloseWindow, scenarios::press};
        use gpui::{ParentElement as _, Styled as _};
        struct Caption;
        impl gpui::Render for Caption {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                gpui::div().h(gpui::px(40.0)).child(super::close_button())
            }
        }
        let asked = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = asked.clone();
        cx.update(|cx| {
            cx.on_action(move |_: &CloseWindow, _| count.set(count.get() + 1));
        });
        let (_, cx) = cx.add_window_view(|_, _| Caption);
        cx.refresh().unwrap();
        let at = cx.debug_bounds("window-close").unwrap().center();
        press(cx, at, 1);
        press(cx, at, 2);
        assert_eq!(asked.get(), 1, "the second press is no request");
        press(cx, at, 1);
        assert_eq!(asked.get(), 2, "a press of its own is");
    }

    fn tiling(pairs: &[(&str, &str)]) -> bool {
        tiling_in(|name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn a_tiling_window_manager_is_known_by_its_desktop_name_or_its_socket() {
        assert!(tiling(&[("XDG_CURRENT_DESKTOP", "Hyprland")]));
        assert!(tiling(&[("XDG_CURRENT_DESKTOP", "sway")]));
        assert!(tiling(&[("XDG_CURRENT_DESKTOP", "niri")]));
        assert!(tiling(&[("I3SOCK", "/run/user/1000/i3/ipc-socket.1")]));
        // A floating desktop's name wins over a socket left in the environment.
        assert!(!tiling(&[
            ("XDG_CURRENT_DESKTOP", "ubuntu:GNOME"),
            ("SWAYSOCK", "/run/user/1000/sway-ipc.sock")
        ]));
        assert!(!tiling(&[("XDG_CURRENT_DESKTOP", "KDE")]));
        assert!(!tiling(&[("XDG_CURRENT_DESKTOP", "XFCE")]));
        assert!(!tiling(&[]));
    }
}
