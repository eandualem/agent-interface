//! What the system says of the trial's own window: whether it can be seen,
//! and a picture of it with whatever layers lie in it.

use std::{ffi::c_void, path::Path};

use objc2::{
    encode::{Encoding, RefEncode},
    msg_send,
    rc::Retained,
    runtime::AnyObject,
};
use objc2_app_kit::NSView;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSData, NSDictionary, NSString};
use raw_window_handle::RawWindowHandle;

/// The system's picture.
#[repr(C)]
struct CGImage([u8; 0]);

// SAFETY: this is how the system's headers name the type.
unsafe impl RefEncode for CGImage {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGImage", &[]));
}

type Allowed = unsafe extern "C-unwind" fn() -> bool;
type Take = unsafe extern "C-unwind" fn(CGRect, u32, u32, u32) -> *mut CGImage;

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, name: *const std::ffi::c_char) -> *mut c_void;
    fn CFRelease(object: *mut c_void);
}

/// `RTLD_DEFAULT`: anywhere in this process.
const ANYWHERE: *mut c_void = -2_isize as *mut c_void;
/// `kCGWindowListOptionIncludingWindow`.
const THIS_ONE: u32 = 1 << 3;
/// `kCGWindowImageBoundsIgnoreFraming`.
const NO_SHADOW: u32 = 1;
/// `NSBitmapImageFileTypePNG`.
const PNG: usize = 4;

/// `NSWindowOcclusionStateVisible`.
const VISIBLE: usize = 1 << 1;

/// The system's window behind `window`.
fn native(window: RawWindowHandle) -> Result<Retained<AnyObject>, String> {
    let RawWindowHandle::AppKit(handle) = window else {
        return Err("not a window of AppKit".into());
    };
    // SAFETY: the handle names a view of an open window and this is the main
    // thread.
    let window: Option<Retained<AnyObject>> = unsafe {
        let view: &NSView = handle.ns_view.cast().as_ref();
        msg_send![view, window]
    };
    window.ok_or_else(|| "the view has no window".into())
}

/// Whether any part of `window` can be seen: not covered whole, and the
/// display neither asleep nor locked.
pub(super) fn visible(window: RawWindowHandle) -> Result<bool, String> {
    let window = native(window)?;
    // SAFETY: a window answers this with its option set, on the main thread.
    let state: usize = unsafe { msg_send![&*window, occlusionState] };
    Ok(state & VISIBLE != 0)
}

/// Save `window` as PNG at `path`. Only this process's own window is read,
/// and only where the system already lets this process: it never asks the
/// person. Newer systems may no longer offer it.
pub(super) fn save(window: RawWindowHandle, path: &Path) -> Result<(), String> {
    let window = native(window)?;
    // SAFETY: this is the main thread; the function has had this signature since macOS 10.5, and what
    // it returns is released once, after its last use.
    unsafe {
        let number: isize = msg_send![&*window, windowNumber];
        let allowed = dlsym(ANYWHERE, c"CGPreflightScreenCaptureAccess".as_ptr());
        if allowed.is_null() || !std::mem::transmute::<*mut c_void, Allowed>(allowed)() {
            return Err("this process may not take one, and does not ask to".into());
        }
        let take = dlsym(ANYWHERE, c"CGWindowListCreateImage".as_ptr());
        if take.is_null() {
            return Err("this system no longer gives a window's picture".into());
        }
        let take = std::mem::transmute::<*mut c_void, Take>(take);
        // `CGRectNull`: as large as the window.
        let whole = CGRect::new(
            CGPoint::new(f64::INFINITY, f64::INFINITY),
            CGSize::new(0.0, 0.0),
        );
        let image = take(whole, THIS_ONE, number as u32, NO_SHADOW);
        if image.is_null() {
            return Err("the system gave no picture".into());
        }
        let made: *mut AnyObject = msg_send![objc2::class!(NSBitmapImageRep), alloc];
        let made: *mut AnyObject = msg_send![made, initWithCGImage: image];
        CFRelease(image.cast());
        let made = Retained::from_raw(made).ok_or("the picture was not taken over")?;
        let none = NSDictionary::<NSString, AnyObject>::new();
        let data: Option<Retained<NSData>> =
            msg_send![&*made, representationUsingType: PNG, properties: &*none];
        let data = data.ok_or("the picture was not written")?;
        std::fs::write(path, data.to_vec()).map_err(|error| error.to_string())
    }
}
