//! The plain window a player stands in.

use std::ptr::NonNull;

use objc2::{MainThreadMarker, MainThreadOnly, rc::Retained};
use objc2_app_kit::{
    NSBackingStoreType, NSFloatingWindowLevel, NSView, NSWindow, NSWindowOcclusionState,
    NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use wry::raw_window_handle::{
    AppKitWindowHandle, HandleError, HasWindowHandle, RawWindowHandle, WindowHandle,
};

/// The picture's width and height, in points.
pub const SIZE: (f64, f64) = (1280.0, 720.0);

pub struct Window {
    window: Retained<NSWindow>,
    content: Retained<NSView>,
}

impl Window {
    /// Open it above all others: a covered window's player saves its work.
    pub fn open(main: MainThreadMarker) -> Self {
        let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(SIZE.0, SIZE.1));
        // SAFETY: the designated initializer with a plain rectangle. The
        // window is not released when closed, so `Retained` alone owns it.
        let window = unsafe {
            let window = NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(main),
                frame,
                NSWindowStyleMask::Titled,
                NSBackingStoreType::Buffered,
                false,
            );
            window.setReleasedWhenClosed(false);
            window
        };
        window.setTitle(&NSString::from_str("Video trial"));
        window.setLevel(NSFloatingWindowLevel);
        window.center();
        window.orderFrontRegardless();
        let content = window.contentView().expect("a window's content view");
        Self { window, content }
    }

    /// The view a player's own view goes into.
    pub fn content(&self) -> &NSView {
        &self.content
    }

    /// Whether some of it can be seen: not behind others, nor on a display
    /// that is asleep or locked.
    pub fn visible(&self) -> bool {
        self.window
            .occlusionState()
            .contains(NSWindowOcclusionState::Visible)
    }

    /// The display it is on.
    pub fn display(&self) -> String {
        let scale = self.window.backingScaleFactor();
        match self.window.screen() {
            Some(screen) => format!("{} Hz at most, {scale}x", screen.maximumFramesPerSecond()),
            None => "none".to_owned(),
        }
    }
}

impl HasWindowHandle for Window {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let view = NonNull::from(&*self.content).cast();
        let handle = RawWindowHandle::AppKit(AppKitWindowHandle::new(view));
        // SAFETY: `self` keeps the view alive for as long as it is borrowed.
        Ok(unsafe { WindowHandle::borrow_raw(handle) })
    }
}
