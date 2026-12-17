//! Theme-matched Linux captions and invisible resize hit areas.
//! Opaque X11 windows do not need a compositing manager to own their caption.

use gpui::{Decorations, Div, IntoElement, MouseButton, ResizeEdge, Window, div, prelude::*, px};

use super::{
    components as ui,
    design::{colors, tokens},
};

#[cfg(target_os = "linux")]
mod linux;

/// The root coordinates and extent of one display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DisplayBounds {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

impl DisplayBounds {
    fn contains(self, x: i64, y: i64) -> bool {
        x >= i64::from(self.x)
            && x < i64::from(self.x) + i64::from(self.width)
            && y >= i64::from(self.y)
            && y < i64::from(self.y) + i64::from(self.height)
    }
}

/// Center position on `display` for a window `window_width` by
/// `window_height`.
fn centered_position(display: DisplayBounds, window_width: u32, window_height: u32) -> (i32, i32) {
    let axis = |origin: i32, extent: u32, window_extent: u32| {
        let offset = (i64::from(extent) - i64::from(window_extent)) / 2;
        (i64::from(origin) + offset).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    };
    (
        axis(display.x, display.width, window_width),
        axis(display.y, display.height, window_height),
    )
}

/// Center a window on its display after a programmatic resize. A no-op where
/// the platform or window state does not support it.
pub(super) fn center_window(window: &Window) {
    if window.is_fullscreen() || window.is_maximized() || tiling_window_manager() {
        return;
    }
    #[cfg(target_os = "linux")]
    linux::center(window);
    #[cfg(not(target_os = "linux"))]
    let _ = window;
}

/// Whether the app draws the window's own caption and resize edges.
fn draws_client_chrome(
    chrome: bool,
    tiling: bool,
    owned_caption: bool,
    client_decorations: bool,
    fullscreen: bool,
) -> bool {
    chrome && !tiling && (owned_caption || client_decorations) && !fullscreen
}

pub(super) fn frame(
    content: impl IntoElement,
    title: &'static str,
    window: &mut Window,
    _cx: &mut gpui::App,
    chrome: bool,
) -> Div {
    // A tiling window manager places and frames its windows itself.
    let tiling = tiling_window_manager();
    #[cfg(target_os = "linux")]
    let owned_caption = !tiling && linux::caption(window, _cx);
    #[cfg(not(target_os = "linux"))]
    let owned_caption = false;
    let client_decorations = cfg!(target_os = "linux")
        && matches!(window.window_decorations(), Decorations::Client { .. });
    let client = draws_client_chrome(
        chrome,
        tiling,
        owned_caption,
        client_decorations,
        window.is_fullscreen(),
    );
    let (t, c) = (tokens(), colors());
    let mut frame = div().relative().size_full().flex().flex_col();
    if client {
        frame = frame.child(
            div()
                .id("window-caption")
                .flex()
                .items_center()
                .flex_shrink_0()
                .h(px(t.size.titlebar))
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
                .child(button("window-minimize", "minus", |window, _| {
                    window.minimize_window()
                }))
                .child(button(
                    "window-maximize",
                    if window.is_maximized() {
                        "layers"
                    } else {
                        "square"
                    },
                    |window, _| window.zoom_window(),
                ))
                .child(button("window-close", "x", |window, cx| {
                    // As Close Window does, so a window may keep unsaved work.
                    window.dispatch_action(Box::new(super::CloseWindow), cx)
                })),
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

fn button(
    id: &'static str,
    label: &'static str,
    action: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .h_full()
            .w(px(t.size.titlebar))
            .flex()
            .items_center()
            .justify_center()
            .text_color(c.text_2)
            .hover(|el| el.bg(ui::wash(true)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                action(window, cx);
                cx.stop_propagation();
            })
            .child(ui::icon(label, t.size.icon, c.text_2)),
        &t.text.body,
    )
}

#[cfg(test)]
mod tests {
    use super::{DisplayBounds, centered_position, draws_client_chrome, tiling_in};

    fn display(x: i32, y: i32, width: u32, height: u32) -> DisplayBounds {
        DisplayBounds {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_window_centers_on_its_screen_for_typical_sizes() {
        let screen = display(0, 0, 400, 300);
        assert_eq!(
            centered_position(display(0, 0, 1920, 1080), 460, 600),
            (730, 240)
        );
        assert_eq!(
            centered_position(display(0, 0, 2560, 1440), 460, 700),
            (1050, 370)
        );
        assert_eq!(
            centered_position(display(0, 0, 1366, 768), 460, 420),
            (453, 174)
        );
        // Larger than the screen offsets only as far as needed to center.
        assert_eq!(centered_position(screen, 460, 420), (-30, -60));
    }

    #[test]
    fn a_window_centers_on_a_secondary_monitor_with_an_offset_origin() {
        // The right monitor of a 3840x1080 dual-head desktop.
        let right = display(1920, 0, 1920, 1080);
        assert_eq!(centered_position(right, 460, 600), (2650, 240));
        // A monitor left of or above the root origin has negative coordinates.
        let left = display(-1920, -1080, 1920, 1080);
        assert_eq!(centered_position(left, 460, 600), (-1190, -840));
        assert!(left.contains(-1, -1));
        assert!(!left.contains(0, 0));
    }

    #[test]
    fn client_chrome_can_be_omitted_while_onboarding() {
        assert!(draws_client_chrome(true, false, true, true, false));
        assert!(draws_client_chrome(true, false, false, true, false));
        assert!(!draws_client_chrome(false, false, true, true, false));
        assert!(!draws_client_chrome(true, true, true, true, false));
        assert!(!draws_client_chrome(true, false, false, false, false));
        assert!(!draws_client_chrome(true, false, true, true, true));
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
