//! Turns what AVFoundation reports into wakes, so nothing has to ask it
//! again and again.

use std::{
    ffi::c_void,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use objc2::{
    AnyThread, DefinedClass, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, NSObjectProtocol},
};
use objc2_foundation::{
    NSKeyValueObservingOptions, NSObject, NSObjectNSKeyValueObserverRegistration, NSString,
};

use super::Wake;

/// What of an item is followed: whether it can play, and whether it has the
/// bytes to go on or takes no more of them.
const FOLLOWED: [&str; 3] = ["status", "playbackLikelyToKeepUp", "playbackBufferFull"];

pub(super) struct State {
    wake: Wake,
    calls: Arc<AtomicU64>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `Watcher` does
    // not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = State]
    pub(super) struct Watcher;

    unsafe impl NSObjectProtocol for Watcher {}

    impl Watcher {
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn changed(
            &self,
            _key: Option<&NSString>,
            _object: Option<&AnyObject>,
            _change: Option<&AnyObject>,
            _context: *mut c_void,
        ) {
            self.ivars().calls.fetch_add(1, Ordering::Relaxed);
            (self.ivars().wake)();
        }
    }
);

impl Watcher {
    pub(super) fn new(wake: Wake, calls: Arc<AtomicU64>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(State { wake, calls });
        // SAFETY: `init` is NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }

    /// Wake whenever `item` changes. [`Self::leave`] must come before either
    /// of the two goes.
    pub(super) fn follow(&self, item: &NSObject) {
        for key in FOLLOWED {
            // SAFETY: the class answers `observeValueForKeyPath`, and no
            // context is passed.
            unsafe {
                item.addObserver_forKeyPath_options_context(
                    self,
                    &NSString::from_str(key),
                    NSKeyValueObservingOptions::empty(),
                    ptr::null_mut(),
                );
            }
        }
    }

    pub(super) fn leave(&self, item: &NSObject) {
        for key in FOLLOWED {
            // SAFETY: `follow` added this observer for each of the keys.
            unsafe { item.removeObserver_forKeyPath(self, &NSString::from_str(key)) };
        }
    }
}
