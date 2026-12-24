//! What embedding a document's web view needs from the system. On Linux: adapt
//! GPUI's XCB window identity to the Xlib identity WebKitGTK expects. On macOS:
//! configure, round and picture a `WKWebView`.
//! This crate owns no windows, connections, document content or application state.

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::{
    artifact_configuration, page_picture, refuse_picture_in_picture, round_bottom_corners,
};

use raw_window_handle::{
    HandleError, HasWindowHandle, RawWindowHandle, WindowHandle, XlibWindowHandle,
};

/// A borrowed X11 window, retaining the original handle's lifetime.
pub struct XlibWindow<'a>(WindowHandle<'a>);

impl<'a> XlibWindow<'a> {
    /// Borrow an XCB or Xlib window. Other window systems are rejected.
    pub fn new(window: &'a impl HasWindowHandle) -> Result<Self, HandleError> {
        let handle = window.window_handle()?;
        match handle.as_raw() {
            RawWindowHandle::Xcb(_) | RawWindowHandle::Xlib(_) => Ok(Self(handle)),
            _ => Err(HandleError::NotSupported),
        }
    }
}

impl HasWindowHandle for XlibWindow<'_> {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let raw = as_xlib(self.0.as_raw());
        // SAFETY: the source handle keeps the window alive for this borrow. Only
        // the representation of its XID changes; no pointer or connection is cast.
        Ok(unsafe { WindowHandle::borrow_raw(raw) })
    }
}

fn as_xlib(raw: RawWindowHandle) -> RawWindowHandle {
    match raw {
        RawWindowHandle::Xcb(xcb) => {
            // Both APIs identify the same server-side X11 window with its XID.
            let mut xlib = XlibWindowHandle::new(xcb.window.get().into());
            xlib.visual_id = xcb.visual_id.map_or(0, |id| id.get().into());
            RawWindowHandle::Xlib(xlib)
        }
        raw => raw,
    }
}
