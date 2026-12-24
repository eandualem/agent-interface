//! The clip in AVFoundation, without a web view: an `AVPlayer` that draws
//! into a layer of its own, and gets the file by ranges through a resource
//! loader.

use std::{
    ffi::c_void,
    ops::Range,
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::Sender,
    },
    time::Instant,
};

use block2::RcBlock;
use dispatch2::{DispatchQueue, MainThreadBound};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject},
    sel,
};
use objc2_app_kit::NSView;
use objc2_av_foundation::{
    AVAssetResourceLoader, AVAssetResourceLoaderDelegate, AVAssetResourceLoadingDataRequest,
    AVAssetResourceLoadingRequest, AVPlayer, AVPlayerItem, AVPlayerItemStatus, AVPlayerLayer,
    AVPlayerTimeControlStatus, AVURLAsset, NSValueAVFoundationExtensions,
};
use objc2_core_media::CMTime;
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSError, NSKeyValueObservingOptions,
    NSObjectNSKeyValueObserverRegistration, NSPOSIXErrorDomain, NSPoint, NSRect, NSSize, NSString,
    NSURL, NSValue, ns_string,
};

use super::{Counts, Event, Frames, Player, Process, Told, unlisted, window};
use crate::source::{Give, Source};

pub struct Native {
    view: Retained<NSView>,
    layer: Retained<AVPlayerLayer>,
    player: Retained<AVPlayer>,
    item: Retained<AVPlayerItem>,
    source: Arc<Source>,
    tell: Sender<Told>,
    observer: Retained<Observer>,
    /// What the player calls when the first second was played.
    second: Retained<AnyObject>,
    /// The asset doesn't keep it alive.
    _loader: Retained<Loader>,
}

impl Native {
    /// Open the clip and play it.
    pub fn open(
        window: &window::Window,
        source: Source,
        tell: Sender<Told>,
    ) -> Result<Self, String> {
        let main = window.content().mtm();
        let source = Arc::new(source);
        let loader = Loader::new(source.clone(), main);
        // A scheme AVFoundation doesn't know, so that it asks the loader.
        let url = NSURL::URLWithString(ns_string!("trial://clip/clip.mp4"))
            .ok_or("macOS doesn't take the clip's address")?;
        let heard = tell.clone();
        let played = RcBlock::new(move || {
            let _ = heard.send((Instant::now(), Event::Second));
        });
        // SAFETY: all of it on the main thread, with live objects. The loader
        // and the observer live in `Self`, which stops observing in `drop`.
        let (item, player, layer, observer, second) = unsafe {
            let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
            asset.resourceLoader().setDelegate_queue(
                Some(ProtocolObject::from_ref(&*loader)),
                Some(DispatchQueue::main()),
            );
            let item = AVPlayerItem::playerItemWithAsset(&asset, main);
            let player = AVPlayer::new(main);
            // Decoded as always, but not heard.
            player.setVolume(0.0);
            // Apple asks for this where a delegate loads the media: what the
            // player foresees of its loading is wrong then, and it may wait
            // for nothing.
            player.setAutomaticallyWaitsToMinimizeStalling(false);
            let layer = AVPlayerLayer::playerLayerWithPlayer(Some(&player));
            let observer = Observer::new(Watch {
                tell: tell.clone(),
                layer: layer.clone(),
                player: player.clone(),
                played: AtomicBool::new(false),
            });
            for (object, name) in observed(&layer, &player, &item) {
                object.addObserver_forKeyPath_options_context(
                    &observer,
                    name,
                    NSKeyValueObservingOptions::New,
                    ptr::null_mut(),
                );
            }
            let second = player.addBoundaryTimeObserverForTimes_queue_usingBlock(
                &NSArray::from_retained_slice(&[NSValue::valueWithCMTime(CMTime::new(1, 1))]),
                Some(DispatchQueue::main()),
                &played,
            );
            (item, player, layer, observer, second)
        };
        let view = NSView::initWithFrame(
            NSView::alloc(main),
            NSRect::new(
                NSPoint::new(0.0, 0.0),
                NSSize::new(window::SIZE.0, window::SIZE.1),
            ),
        );
        view.setLayer(Some(&layer));
        view.setWantsLayer(true);
        window.content().addSubview(&view);
        // Only now does it load anything: all that is told is observed.
        // SAFETY: on the main thread, with an item no other player has.
        unsafe {
            player.replaceCurrentItemWithPlayerItem(Some(&item));
            player.play();
        }
        Ok(Self {
            view,
            layer,
            player,
            item,
            source,
            tell,
            observer,
            second,
            _loader: loader,
        })
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        self.source.close();
        // SAFETY: on the main thread, and `open` registered each of them.
        unsafe {
            self.player.removeTimeObserver(&self.second);
            for (object, name) in observed(&self.layer, &self.player, &self.item) {
                object.removeObserver_forKeyPath(&self.observer, name);
            }
            self.player.pause();
            self.player.replaceCurrentItemWithPlayerItem(None);
        }
        self.view.removeFromSuperview();
    }
}

impl Player for Native {
    fn pause(&self) -> Result<(), String> {
        // SAFETY: on the main thread.
        unsafe { self.player.pause() };
        Ok(())
    }

    fn seek(&self, place: f64) -> Result<(), String> {
        let tell = self.tell.clone();
        let done = RcBlock::new(move |arrived: Bool| {
            let event = if arrived.as_bool() {
                Event::Seeked
            } else {
                Event::Failed("the player gave up a seek".to_owned())
            };
            let _ = tell.send((Instant::now(), event));
        });
        // SAFETY: on the main thread, with valid times.
        unsafe {
            // As exact as a web view's `currentTime`.
            let exactly = CMTime::new(0, 1);
            self.player
                .seekToTime_toleranceBefore_toleranceAfter_completionHandler(
                    CMTime::with_seconds(place, 600),
                    exactly,
                    exactly,
                    &done,
                );
        }
        Ok(())
    }

    fn count(&self) -> Result<(), String> {
        // SAFETY: on the main thread.
        let at = unsafe { self.player.currentTime().seconds() };
        let counts = Counts {
            at,
            frames: frames(&self.layer),
        };
        let _ = self.tell.send((Instant::now(), Event::Counts(counts)));
        Ok(())
    }

    fn processes(&self) -> Vec<Process> {
        // It decodes in macOS's own services, which play for everyone.
        Vec::new()
    }
}

/// What the observer watches, by the names of the properties.
fn observed<'a>(
    layer: &'a AVPlayerLayer,
    player: &'a AVPlayer,
    item: &'a AVPlayerItem,
) -> [(&'a NSObject, &'static NSString); 3] {
    [
        (layer, ns_string!("readyForDisplay")),
        (player, ns_string!("timeControlStatus")),
        (item, ns_string!("status")),
    ]
}

/// The frames `layer` counted. AVFoundation keeps this counter to itself;
/// WebKit fills `getVideoPlaybackQuality` from the same one.
fn frames(layer: &AVPlayerLayer) -> Option<Frames> {
    // SAFETY: WebKit declares the first as an object and the others as
    // `unsigned long`. The object lives at least until this block of the main
    // queue ends.
    let (total, dropped): (usize, usize) = unsafe {
        let metrics: *const AnyObject = unlisted(layer, sel!(videoPerformanceMetrics))?;
        let metrics = metrics.as_ref()?;
        (
            unlisted(metrics, sel!(totalNumberOfVideoFrames))?,
            unlisted(metrics, sel!(numberOfDroppedVideoFrames))?,
        )
    };
    Some(Frames {
        total: total as u64,
        dropped: dropped as u64,
    })
}

/// What the observer needs to tell a change.
struct Watch {
    tell: Sender<Told>,
    layer: Retained<AVPlayerLayer>,
    player: Retained<AVPlayer>,
    /// Whether [`Event::Playing`] was told.
    played: AtomicBool,
}

define_class!(
    // SAFETY: `NSObject` asks nothing of a class made from it, and this one
    // doesn't implement `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Watch]
    struct Observer;

    impl Observer {
        // SAFETY: the types are those of `NSObject`'s own method.
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn changed(
            &self,
            _name: Option<&NSString>,
            object: Option<&AnyObject>,
            _change: Option<&NSDictionary>,
            _context: *mut c_void,
        ) {
            if let Some(object) = object {
                self.ivars().look(object);
            }
        }
    }
);

impl Observer {
    fn new(watch: Watch) -> Retained<Self> {
        let this = Self::alloc().set_ivars(watch);
        // SAFETY: `init` is how an `NSObject` begins.
        unsafe { msg_send![super(this), init] }
    }
}

impl Watch {
    fn tell(&self, event: Event) {
        let _ = self.tell.send((Instant::now(), event));
    }

    /// Tell what is new after a change of an `observed` object.
    fn look(&self, object: &AnyObject) {
        // SAFETY: the player and its item tell on the main queue. Apple doesn't
        // say where the layer does; from macOS 13 on all of this may be called
        // on any thread.
        unsafe {
            if let Some(item) = object.downcast_ref::<AVPlayerItem>() {
                if item.status() == AVPlayerItemStatus::Failed {
                    self.tell(Event::Failed(item.error().map_or_else(
                        || "the player doesn't say why it failed".to_owned(),
                        |error| error.localizedDescription().to_string(),
                    )));
                }
                return;
            }
            if !self.layer.isReadyForDisplay() {
                return;
            }
            let picture = object.downcast_ref::<AVPlayerLayer>().is_some();
            if picture {
                self.tell(Event::Picture);
            }
            // It may say that it plays while it has no picture yet. A web
            // view's `playing` means that there is one, so this does too,
            // whichever of the two comes last.
            let status = self.player.timeControlStatus();
            if status == AVPlayerTimeControlStatus::Playing {
                self.played.store(true, Ordering::SeqCst);
                self.tell(Event::Playing);
            } else if picture
                && status == AVPlayerTimeControlStatus::Paused
                && !self.played.load(Ordering::SeqCst)
            {
                // The first `play` came before there was any data, and Apple
                // doesn't promise that it counts then. Once the clip played,
                // a pause is the case's own. This may call the observer
                // again before it returns.
                self.player.play();
            }
        }
    }
}

define_class!(
    // SAFETY: as for the observer.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Arc<Source>]
    struct Loader;

    // SAFETY: it asks nothing.
    unsafe impl NSObjectProtocol for Loader {}

    // SAFETY: the types are the protocol's.
    unsafe impl AVAssetResourceLoaderDelegate for Loader {
        #[unsafe(method(resourceLoader:shouldWaitForLoadingOfRequestedResource:))]
        fn requested(
            &self,
            _loader: &AVAssetResourceLoader,
            request: &AVAssetResourceLoadingRequest,
        ) -> bool {
            answer(self.ivars(), request, self.mtm());
            true
        }
    }
);

impl Loader {
    fn new(source: Arc<Source>, main: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(main).set_ivars(source);
        // SAFETY: `init` is how an `NSObject` begins.
        unsafe { msg_send![super(this), init] }
    }
}

/// A request that is being answered.
struct Loading {
    request: Retained<AVAssetResourceLoadingRequest>,
    data: Retained<AVAssetResourceLoadingDataRequest>,
    /// What it has not got yet.
    left: Range<u64>,
}

/// Answer `request` with all that it asks for.
fn answer(source: &Arc<Source>, request: &AVAssetResourceLoadingRequest, main: MainThreadMarker) {
    let size = source.size();
    // SAFETY: on the delegate's queue, with a request that waits for this.
    let data = unsafe {
        if let Some(about) = request.contentInformationRequest() {
            about.setContentType(Some(ns_string!("public.mpeg-4")));
            about.setContentLength(i64::try_from(size).unwrap_or(i64::MAX));
            about.setByteRangeAccessSupported(true);
        }
        request.dataRequest()
    };
    let left = data.as_ref().map_or(0..0, |data| {
        // SAFETY: getters, on the delegate's queue.
        let (start, length, to_end) = unsafe {
            (
                data.requestedOffset(),
                data.requestedLength(),
                data.requestsAllDataToEndOfResource(),
            )
        };
        let start = u64::try_from(start).unwrap_or(size);
        let length = u64::try_from(length).unwrap_or_default();
        let end = if to_end {
            size
        } else {
            start.saturating_add(length).min(size)
        };
        start..end
    });
    match data {
        Some(data) if !left.is_empty() => {
            let request = request.retain();
            let loading = Loading {
                request,
                data,
                left,
            };
            go_on(source.clone(), loading, Give::Piece, main);
        }
        // SAFETY: on the delegate's queue; nothing more is to be given.
        _ => unsafe { request.finishLoading() },
    }
}

/// Give `loading` its next piece, and so on to the end of what it asks for:
/// to finish it after one piece would say that the file ends there. The main
/// thread does other things between two pieces, so a request that is
/// cancelled meanwhile gets no more.
fn go_on(source: Arc<Source>, loading: Loading, give: Give, main: MainThreadMarker) {
    let asked = loading.left.clone();
    let loading = MainThreadBound::new(loading, main);
    let again = source.clone();
    source.read(asked, give, move |read| {
        DispatchQueue::main().exec_async(move || {
            let main = MainThreadMarker::new().expect("the main queue's thread");
            let mut loading = loading.into_inner(main);
            // SAFETY: on the delegate's queue, with a request that is neither
            // cancelled nor finished.
            unsafe {
                if loading.request.isCancelled() {
                    return;
                }
                let Some((given, bytes)) = read else {
                    let error = NSError::new(libc::EIO as isize, NSPOSIXErrorDomain);
                    return loading.request.finishLoadingWithError(Some(&error));
                };
                loading.data.respondWithData(&NSData::from_vec(bytes));
                loading.left.start = given.end;
                if loading.left.is_empty() {
                    return loading.request.finishLoading();
                }
            }
            go_on(again, loading, Give::NextPiece, main);
        });
    });
}
