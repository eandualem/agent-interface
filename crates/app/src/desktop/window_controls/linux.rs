//! Own opaque X11 captions even when the WM lacks GTK shadow extensions.
//!
//! GPUI requires both a compositor and `_GTK_FRAME_EXTENTS` before requesting
//! client decorations. WSLg's XWM does not advertise that combination, but it
//! honors Motif decoration hints. Our opaque frame has no external shadow.

use gpui::{App, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use x11rb::{
    connection::Connection,
    protocol::{
        randr::{ConnectionExt as _, MonitorInfo},
        xproto::{Atom, ConfigureWindowAux, ConnectionExt, PropMode},
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

use super::{DisplayBounds, centered_position};

struct Caption {
    connection: RustConnection,
    window: u32,
    variant: Atom,
    utf8: Atom,
    light: Option<bool>,
}

impl Caption {
    fn new(window: &Window) -> Result<Self, Box<dyn std::error::Error>> {
        let window = match HasWindowHandle::window_handle(window)?.as_raw() {
            RawWindowHandle::Xcb(handle) => handle.window.get(),
            RawWindowHandle::Xlib(handle) => u32::try_from(handle.window)?,
            _ => return Err("caption requires an X11 window".into()),
        };
        let (connection, _) = x11rb::connect(None)?;
        let motif = connection
            .intern_atom(false, b"_MOTIF_WM_HINTS")?
            .reply()?
            .atom;
        let variant = connection
            .intern_atom(false, b"_GTK_THEME_VARIANT")?
            .reply()?
            .atom;
        let utf8 = connection.intern_atom(false, b"UTF8_STRING")?.reply()?.atom;
        // Only the decorations field is set: no override-redirect, no change
        // to window-manager ownership, focus, stacking or allowed functions.
        connection
            .change_property32(PropMode::REPLACE, window, motif, motif, &[2, 0, 0, 0, 0])?
            .check()?;
        connection.flush()?;
        Ok(Self {
            connection,
            window,
            variant,
            utf8,
            light: None,
        })
    }

    fn theme(&mut self, light: bool) {
        if self.light == Some(light) {
            return;
        }
        let variant = if light {
            b"light".as_slice()
        } else {
            b"dark".as_slice()
        };
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            self.connection
                .change_property8(
                    PropMode::REPLACE,
                    self.window,
                    self.variant,
                    self.utf8,
                    variant,
                )?
                .check()?;
            self.connection.flush()?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.light = Some(light);
                let _ = self.connection.flush();
            }
            Err(error) => tracing::debug!(event = "caption_theme_failed", %error),
        }
    }
}

pub(super) fn caption(window: &mut Window, cx: &mut App) -> bool {
    let state = window.use_state(cx, |window, _| match Caption::new(window) {
        Ok(caption) => Some(caption),
        Err(error) => {
            tracing::warn!(event = "client_caption_unavailable", %error);
            None
        }
    });
    state.update(cx, |caption, _| {
        if let Some(caption) = caption {
            caption.theme(crate::desktop::design::is_light());
            true
        } else {
            false
        }
    })
}

/// Center an X11 window on its current monitor after a resize. Wayland and
/// non-X11 windows are ignored with a debug record.
pub(super) fn center(window: &Window) {
    if let Err(error) = center_x11(window) {
        tracing::debug!(event = "center_window_unavailable", %error);
    }
}

fn monitor_bounds(monitor: &MonitorInfo) -> DisplayBounds {
    DisplayBounds {
        x: i32::from(monitor.x),
        y: i32::from(monitor.y),
        width: u32::from(monitor.width),
        height: u32::from(monitor.height),
    }
}

fn center_x11(window: &Window) -> Result<(), Box<dyn std::error::Error>> {
    let window = match HasWindowHandle::window_handle(window)?.as_raw() {
        RawWindowHandle::Xcb(handle) => handle.window.get(),
        RawWindowHandle::Xlib(handle) => u32::try_from(handle.window)?,
        _ => return Err("centering requires an X11 window".into()),
    };
    let (connection, screen) = x11rb::connect(None)?;
    let root = connection
        .setup()
        .roots
        .get(screen)
        .ok_or("X11 screen is missing")?
        .root;
    let root_geometry = connection.get_geometry(root)?.reply()?;
    let geometry = connection.get_geometry(window)?.reply()?;
    let origin = connection
        .translate_coordinates(window, root, 0, 0)?
        .reply()?;
    let center_x = i64::from(origin.dst_x) + i64::from(geometry.width) / 2;
    let center_y = i64::from(origin.dst_y) + i64::from(geometry.height) / 2;
    let monitors = match connection.randr_get_monitors(root, true) {
        Ok(cookie) => cookie
            .reply()
            .map(|reply| reply.monitors)
            .unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let fallback = DisplayBounds {
        x: 0,
        y: 0,
        width: u32::from(root_geometry.width),
        height: u32::from(root_geometry.height),
    };
    let display = monitors
        .iter()
        .map(monitor_bounds)
        .find(|bounds| bounds.contains(center_x, center_y))
        .or_else(|| {
            monitors
                .iter()
                .find(|monitor| monitor.primary)
                .map(monitor_bounds)
        })
        .or_else(|| monitors.first().map(monitor_bounds))
        .unwrap_or(fallback);
    let (x, y) = centered_position(
        display,
        u32::from(geometry.width),
        u32::from(geometry.height),
    );
    connection.configure_window(window, &ConfigureWindowAux::new().x(x).y(y))?;
    connection.flush()?;
    Ok(())
}
