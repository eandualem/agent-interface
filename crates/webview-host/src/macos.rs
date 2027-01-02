/// CSP does not govern WebRTC sockets. Disable peer connections in the native
/// preferences before any authored script can run. Fail closed if WebKit no
/// longer exposes this SPI; a JavaScript override would not be a security boundary.
pub fn artifact_configuration()
-> Result<objc2::rc::Retained<objc2_web_kit::WKWebViewConfiguration>, String> {
    use objc2::{MainThreadMarker, msg_send, runtime::NSObjectProtocol, sel};
    use objc2_web_kit::{WKWebViewConfiguration, WKWebsiteDataStore};
    let main = MainThreadMarker::new().ok_or("HTML configuration requires the main thread")?;
    // SAFETY: WebKit objects are owned and used on the main thread. The checked
    // selectors have BOOL getter/setter signatures in WKPreferencesPrivate.h.
    unsafe {
        let configuration = WKWebViewConfiguration::new(main);
        let preferences = configuration.preferences();
        if !preferences.respondsToSelector(sel!(_setPeerConnectionEnabled:))
            || !preferences.respondsToSelector(sel!(_peerConnectionEnabled))
        {
            return Err("This WebKit version cannot isolate document networking".into());
        }
        let _: () = msg_send![&*preferences, _setPeerConnectionEnabled: false];
        let enabled: bool = msg_send![&*preferences, _peerConnectionEnabled];
        if enabled {
            return Err("WebKit could not disable document peer connections".into());
        }
        // Wry preserves the data store of a supplied configuration, so explicitly
        // retain the ephemeral session that with_incognito normally selects.
        configuration.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(main));
        Ok(configuration)
    }
}

/// Take picture-in-picture away from the videos of a web view, whose picture
/// would leave the app. Wry allows it in every view, and WebKit's controls show
/// a button for it then, without looking at `disablepictureinpicture`. `view`
/// is the `WKWebView`, before its page is loaded. A WebKit without the setting
/// keeps the button, and a view without a configuration is left alone.
pub fn refuse_picture_in_picture(view: &objc2::runtime::AnyObject) {
    use objc2::{MainThreadMarker, msg_send, rc::Retained, runtime::NSObjectProtocol, sel};
    use objc2_web_kit::WKWebViewConfiguration;
    if MainThreadMarker::new().is_none() {
        return;
    }
    // SAFETY: on the main thread that owns the view. Both selectors are checked
    // before the call. A WKWebView hands out a copy of its configuration, whose
    // preferences are the view's own, and the setter takes a BOOL in
    // WKPreferencesPrivate.h.
    unsafe {
        let responds: bool = msg_send![view, respondsToSelector: sel!(configuration)];
        if !responds {
            return;
        }
        let configuration: Retained<WKWebViewConfiguration> = msg_send![view, configuration];
        let preferences = configuration.preferences();
        if preferences.respondsToSelector(sel!(_setAllowsPictureInPictureMediaPlayback:)) {
            let _: () = msg_send![&*preferences, _setAllowsPictureInPictureMediaPlayback: false];
        }
    }
}

/// Round the bottom corners `(left, right)` of a document's web view by
/// `radius` points, clipping its page to them, so the view stays inside the
/// rounded pane it is laid over. `view` is the web view's `NSView`. With
/// neither corner, it undoes an earlier rounding and sets the layer's
/// clipping back to `clipped`, what it was before. Returns whether the layer
/// clipped before this call, or `None` when the layer could not be reached.
pub fn round_bottom_corners(
    view: &objc2::runtime::AnyObject,
    (left, right): (bool, bool),
    radius: f64,
    clipped: bool,
) -> Option<bool> {
    use objc2::{MainThreadMarker, msg_send, runtime::AnyObject, sel};
    MainThreadMarker::new()?;
    // SAFETY: on the main thread that owns the view. `setWantsLayer:` and
    // `layer` are NSView methods, checked before the call; the rest are
    // CALayer properties with these types.
    unsafe {
        let responds: bool = msg_send![view, respondsToSelector: sel!(setWantsLayer:)];
        if !responds {
            return None;
        }
        let _: () = msg_send![view, setWantsLayer: true];
        let layer: *mut AnyObject = msg_send![view, layer];
        let layer = layer.as_ref()?;
        let before: bool = msg_send![layer, masksToBounds];
        if !left && !right {
            // Back to a square layer that clips as it did before rounding.
            let _: () = msg_send![layer, setCornerRadius: 0.0f64];
            let _: () = msg_send![layer, setMaskedCorners: 15usize];
            let _: () = msg_send![layer, setMasksToBounds: clipped];
            return Some(before);
        }
        // CACornerMask: MinX-MinY 1, MaxX-MinY 2, MinX-MaxY 4, MaxX-MaxY 8,
        // in the layer's own coordinates. Unflipped, the window's y grows
        // upward and MinY is the bottom. Whether the layer is drawn flipped
        // depends on it and every layer above it, which `contentsAreFlipped`
        // accounts for; the layer's own `geometryFlipped` alone does not.
        let flipped: bool = msg_send![layer, contentsAreFlipped];
        let (min_x, max_x): (usize, usize) = if flipped { (4, 8) } else { (1, 2) };
        let mask = (if left { min_x } else { 0 }) | (if right { max_x } else { 0 });
        let _: () = msg_send![layer, setMaskedCorners: mask];
        let _: () = msg_send![layer, setCornerRadius: radius];
        let _: () = msg_send![layer, setMasksToBounds: true];
        Some(before)
    }
}

/// Let the window be made as small as `width` by `height` points, if it can't
/// be yet. It keeps the size it has.
pub fn lower_least_size(
    window: &impl raw_window_handle::HasWindowHandle,
    width: f64,
    height: f64,
) -> Result<(), raw_window_handle::HandleError> {
    use objc2::{MainThreadMarker, msg_send, runtime::AnyObject};
    use objc2_foundation::NSSize;
    use raw_window_handle::{HandleError, RawWindowHandle};
    let handle = window.window_handle()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return Err(HandleError::NotSupported);
    };
    MainThreadMarker::new().ok_or(HandleError::Unavailable)?;
    // SAFETY: on the main thread, and the borrowed handle keeps its NSView
    // alive. `window` is an NSView method, which gives nil for a view in no
    // window; `contentMinSize` is an NSWindow property of type NSSize.
    unsafe {
        let view = appkit.ns_view.cast::<AnyObject>();
        let window: *mut AnyObject = msg_send![view.as_ref(), window];
        let window = window.as_ref().ok_or(HandleError::Unavailable)?;
        let now: NSSize = msg_send![window, contentMinSize];
        let least = NSSize::new(now.width.min(width), now.height.min(height));
        let _: () = msg_send![window, setContentMinSize: least];
    }
    Ok(())
}

/// Take a picture of the top of a document's page as its web view shows it
/// now: the part `ratio` times as high as the view is wide, or the whole
/// view when it is shorter, as a PNG `width` points wide. `view` is the
/// `WKWebView`. `done` is called once on the main thread with the PNG, or
/// with `None` when WebKit made no picture. Returns whether a picture was
/// asked for; when not, `done` is never called.
pub fn page_picture(
    view: &objc2::runtime::AnyObject,
    width: f64,
    ratio: f64,
    done: impl FnOnce(Option<Vec<u8>>) + 'static,
) -> bool {
    use objc2::{MainThreadMarker, class, msg_send, rc::Retained, runtime::AnyObject, sel};
    use objc2_foundation::{NSNumber, NSPoint, NSRect, NSSize};
    if MainThreadMarker::new().is_none() {
        return false;
    }
    // SAFETY: on the main thread that owns the view. The selector is checked
    // before the call; `bounds` is an NSView method returning an NSRect;
    // WKSnapshotConfiguration's `rect` is an NSRect in the view's
    // coordinates and its `snapshotWidth` an NSNumber. The completion block
    // takes an NSImage and an NSError, either of which may be nil.
    unsafe {
        let responds: bool = msg_send![
            view,
            respondsToSelector: sel!(takeSnapshotWithConfiguration:completionHandler:)
        ];
        if !responds {
            return false;
        }
        let bounds: NSRect = msg_send![view, bounds];
        if bounds.size.width < 1. || bounds.size.height < 1. {
            return false;
        }
        let top = NSRect::new(
            NSPoint::new(0., 0.),
            NSSize::new(
                bounds.size.width,
                (bounds.size.width * ratio).min(bounds.size.height),
            ),
        );
        let configuration: Retained<AnyObject> = msg_send![class!(WKSnapshotConfiguration), new];
        let _: () = msg_send![&*configuration, setRect: top];
        let _: () = msg_send![&*configuration, setSnapshotWidth: &*NSNumber::new_f64(width)];
        let done = std::cell::Cell::new(Some(done));
        let block = block2::RcBlock::new(move |image: *mut AnyObject, _error: *mut AnyObject| {
            if let Some(done) = done.take() {
                done(image.as_ref().and_then(|image| png(image)));
            }
        });
        let _: () = msg_send![
            view,
            takeSnapshotWithConfiguration: &*configuration,
            completionHandler: &*block
        ];
        true
    }
}

/// `image`, an `NSImage`, as PNG bytes.
///
/// # Safety
/// `image` must be an `NSImage`, used on the main thread.
unsafe fn png(image: &objc2::runtime::AnyObject) -> Option<Vec<u8>> {
    use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
    use objc2_foundation::{NSData, NSDictionary, NSString};
    // SAFETY: `TIFFRepresentation` is an NSImage method returning NSData or
    // nil; `imageRepWithData:` and `representationUsingType:properties:` are
    // NSBitmapImageRep methods, the type an NSUInteger where 4 is PNG.
    unsafe {
        let tiff: Option<Retained<NSData>> = msg_send![image, TIFFRepresentation];
        let bitmap: Option<Retained<AnyObject>> =
            msg_send![class!(NSBitmapImageRep), imageRepWithData: &*tiff?];
        let properties = NSDictionary::<NSString, AnyObject>::new();
        let data: Option<Retained<NSData>> = msg_send![
            &*bitmap?,
            representationUsingType: 4usize,
            properties: &*properties
        ];
        Some(data?.to_vec())
    }
}
