//! The system's player on macOS. AVFoundation reads the video through
//! [`Bytes`], decodes it and plays its sound; each picture is a buffer the
//! graphics card already holds, which GPUI's `surface` draws as it is.

mod loader;
mod watcher;

use std::{
    cell::{Cell, RefCell},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use block2::RcBlock;
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly,
    rc::Retained,
    runtime::{AnyObject, Bool, ProtocolObject},
};
use objc2_av_foundation::{
    AVPlayer, AVPlayerItem, AVPlayerItemStatus, AVPlayerItemVideoOutput, AVURLAsset,
    AVVideoColorPrimaries_ITU_R_709_2, AVVideoColorPrimariesKey, AVVideoColorPropertiesKey,
    AVVideoTransferFunction_ITU_R_709_2, AVVideoTransferFunctionKey,
    AVVideoYCbCrMatrix_ITU_R_601_4, AVVideoYCbCrMatrixKey,
};
use objc2_core_foundation::CFRetained;
use objc2_core_media::CMTime;
use objc2_core_video::{
    CVPixelBuffer, kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use objc2_foundation::{NSDictionary, NSNumber, NSObject, NSString, NSURL};
use objc2_quartz_core::CACurrentMediaTime;

use crate::Bytes;
use loader::Loader;
use watcher::Watcher;

/// Called from any thread when [`Player::settle`] has something to do.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// How the player shows its pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drawn {
    /// As buffers converted to the BT.601 matrix GPUI draws every buffer by.
    Matched,
    /// As buffers in the video's own matrix, which GPUI then draws with
    /// slightly wrong colours.
    Plain,
    /// By a layer of the system's own; [`Player::frame`] never has one.
    Layer,
}

/// Where the opened video stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Nothing is open: hidden, or never shown.
    Closed,
    /// Its first bytes are being read.
    Loading,
    /// It can play and show pictures.
    Ready,
    /// It cannot be played, in the system's words.
    Failed(String),
}

/// One decoded picture.
pub struct Frame {
    /// The picture.
    pub buffer: CFRetained<CVPixelBuffer>,
    /// The second of the video it belongs to.
    pub at: f64,
}

/// Everything that lives only while the video is open.
struct Open {
    item: Retained<AVPlayerItem>,
    output: Option<Retained<AVPlayerItemVideoOutput>>,
    loader: Retained<Loader>,
    watcher: Retained<Watcher>,
    /// A seek the system has not finished.
    seeking: Arc<AtomicBool>,
    /// Where the person asked to go while it was seeking.
    next: Cell<Option<f64>>,
    /// Whether the picture at the place it now has is still to come.
    owed: Cell<bool>,
}

impl Drop for Open {
    fn drop(&mut self) {
        let item: &NSObject = &self.item;
        self.watcher.leave(item);
        self.loader.cancel();
        // SAFETY: called on the thread that made them.
        unsafe {
            if let Some(output) = &self.output {
                self.item.removeOutput(output);
            }
        }
    }
}

/// Plays one video. It belongs to the main thread, as the system's player does.
pub struct Player {
    player: Retained<AVPlayer>,
    bytes: Arc<dyn Bytes>,
    drawn: Drawn,
    wake: Wake,
    /// How often the system called back.
    calls: Arc<AtomicU64>,
    /// Whether the person wants it to play.
    wants: Cell<bool>,
    /// Where to go on after it was hidden.
    place: Cell<f64>,
    open: RefCell<Option<Open>>,
}

fn time(seconds: f64) -> CMTime {
    // SAFETY: a plain calculation. The scale is a multiple of the usual
    // frame rates, 24 to 60.
    unsafe { CMTime::with_seconds(seconds, 90_000) }
}

pub(crate) fn dictionary(
    pairs: &[(&NSString, &AnyObject)],
) -> Retained<NSDictionary<NSString, AnyObject>> {
    let (keys, values): (Vec<_>, Vec<_>) = pairs.iter().copied().unzip();
    NSDictionary::from_slices(&keys, &values)
}

fn output(drawn: Drawn) -> Option<Retained<AVPlayerItemVideoOutput>> {
    if drawn == Drawn::Layer {
        return None;
    }
    let format = NSNumber::new_u32(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
    let yes = NSNumber::new_bool(true);
    // SAFETY: constants of the system's frameworks, there since macOS 10.13,
    // and settings of the types their documentation gives.
    unsafe {
        let mut settings: Vec<(&NSString, &AnyObject)> = vec![
            (kCVPixelBufferPixelFormatTypeKey.as_ref(), &format),
            (kCVPixelBufferMetalCompatibilityKey.as_ref(), &yes),
        ];
        let colours = dictionary(&[
            (
                AVVideoColorPrimariesKey?,
                AVVideoColorPrimaries_ITU_R_709_2?,
            ),
            (
                AVVideoTransferFunctionKey?,
                AVVideoTransferFunction_ITU_R_709_2?,
            ),
            (AVVideoYCbCrMatrixKey?, AVVideoYCbCrMatrix_ITU_R_601_4?),
        ]);
        if drawn == Drawn::Matched {
            settings.push((AVVideoColorPropertiesKey?, &colours));
        }
        let output = AVPlayerItemVideoOutput::initWithOutputSettings(
            AVPlayerItemVideoOutput::alloc(),
            Some(&dictionary(&settings)),
        );
        output.setSuppressesPlayerRendering(true);
        Some(output)
    }
}

impl Player {
    /// A closed player of `bytes`; [`Self::show`] opens it.
    ///
    /// # Panics
    ///
    /// Anywhere but on the main thread.
    pub fn new(bytes: Arc<dyn Bytes>, drawn: Drawn, wake: Wake) -> Self {
        let main = MainThreadMarker::new().expect("a player is made on the main thread");
        // SAFETY: made and used on the main thread.
        let player = unsafe {
            let player = AVPlayer::new(main);
            // The system would wait for more bytes than it needs to begin.
            player.setAutomaticallyWaitsToMinimizeStalling(false);
            player
        };
        Self {
            player,
            bytes,
            drawn,
            wake,
            calls: Arc::default(),
            wants: Cell::new(false),
            place: Cell::new(0.0),
            open: RefCell::new(None),
        }
    }

    /// Open the video where it was hidden, at its start the first time.
    pub fn show(&self) {
        if self.open.borrow().is_some() {
            return;
        }
        let calls = &self.calls;
        let loader = Loader::new(self.bytes.clone(), calls.clone());
        let watcher = Watcher::new(self.wake.clone(), calls.clone());
        let output = output(self.drawn);
        // The scheme is not the system's, so it asks the loader for all bytes.
        let url = NSURL::URLWithString(&NSString::from_str("agent-interface-video://video"))
            .expect("a constant address");
        // SAFETY: the loader and the watcher stay alive in `Open`, which
        // takes them out again before it goes.
        let item = unsafe {
            let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
            asset.resourceLoader().setDelegate_queue(
                Some(ProtocolObject::from_ref(&*loader)),
                Some(&loader.ivars().queue),
            );
            let item = AVPlayerItem::initWithAsset(AVPlayerItem::alloc(self.player.mtm()), &asset);
            watcher.follow(&item);
            if let Some(output) = &output {
                item.addOutput(output);
            }
            item
        };
        *self.open.borrow_mut() = Some(Open {
            item,
            output,
            loader,
            watcher,
            seeking: Arc::default(),
            next: Cell::new(None),
            owed: Cell::new(true),
        });
        // SAFETY: the item is new and belongs to no other player.
        unsafe {
            let open = self.open.borrow();
            let item = open.as_ref().map(|open| &*open.item);
            self.player.replaceCurrentItemWithPlayerItem(item);
            if self.wants.get() && self.place.get() == 0.0 {
                self.player.setRate(1.0);
            }
        }
        if self.place.get() > 0.0 {
            self.seek(self.place.get());
        }
    }

    /// Close the video and end all its reads, keeping its place.
    pub fn hide(&self) {
        if self.open.borrow().is_none() {
            return;
        }
        if !self.seeking() {
            self.place.set(self.now());
        }
        // SAFETY: on the player's own thread.
        unsafe { self.player.replaceCurrentItemWithPlayerItem(None) };
        self.open.borrow_mut().take();
    }

    /// Play, or go on once it can.
    pub fn play(&self) {
        self.wants.set(true);
        // SAFETY: on the player's own thread.
        unsafe { self.player.setRate(1.0) };
    }

    /// Stop where it is.
    pub fn pause(&self) {
        self.wants.set(false);
        // SAFETY: on the player's own thread.
        unsafe { self.player.pause() };
    }

    /// How loud it is, 0 to 1.
    pub fn volume(&self, volume: f32) {
        // SAFETY: on the player's own thread.
        unsafe { self.player.setVolume(volume) };
    }

    /// Go to exactly `to` seconds. While one seek runs, only the newest of
    /// the places asked for follows it.
    pub fn seek(&self, to: f64) {
        self.place.set(to);
        let open = self.open.borrow();
        let Some(open) = open.as_ref() else { return };
        open.owed.set(true);
        // The system takes no seek before the video can play.
        if self.state() != State::Ready || open.seeking.load(Ordering::Acquire) {
            open.next.set(Some(to));
            return;
        }
        // A place asked for earlier must not follow this one.
        open.next.set(None);
        open.seeking.store(true, Ordering::Release);
        let (seeking, wake) = (open.seeking.clone(), self.wake.clone());
        let calls = self.calls.clone();
        let done = RcBlock::new(move |_: Bool| {
            calls.fetch_add(1, Ordering::Relaxed);
            seeking.store(false, Ordering::Release);
            wake();
        });
        // SAFETY: the block holds only what may go to another thread.
        unsafe {
            self.player
                .seekToTime_toleranceBefore_toleranceAfter_completionHandler(
                    time(to),
                    time(0.0),
                    time(0.0),
                    &done,
                );
        }
    }

    /// Do what a wake asked for: follow with a newer seek, or play on after
    /// the bytes ran out.
    pub fn settle(&self) {
        if self.state() != State::Ready {
            return;
        }
        let next = {
            let open = self.open.borrow();
            let Some(open) = open.as_ref() else { return };
            if open.seeking.load(Ordering::Acquire) {
                return;
            }
            open.next.take()
        };
        if let Some(to) = next {
            return self.seek(to);
        }
        if self.wants.get() {
            let open = self.open.borrow();
            let item = open.as_ref().map(|open| &open.item);
            // SAFETY: on the player's own thread.
            unsafe {
                if self.player.rate() == 0.0
                    // A full buffer brings no more bytes, so the system may
                    // never call that enough to keep up.
                    && item.is_some_and(|item| {
                        item.isPlaybackLikelyToKeepUp() || item.isPlaybackBufferFull()
                    })
                {
                    if self.ended() {
                        self.wants.set(false);
                    } else {
                        self.player.setRate(1.0);
                    }
                }
            }
        }
    }

    /// Whether it is on its way to a place asked for.
    pub fn seeking(&self) -> bool {
        self.open
            .borrow()
            .as_ref()
            .is_some_and(|open| open.next.get().is_some() || open.seeking.load(Ordering::Acquire))
    }

    fn ended(&self) -> bool {
        self.length().is_some_and(|length| self.now() >= length)
    }

    /// The picture to draw at `target`, in the seconds of the display link's
    /// clock ([`clock`]); `None` while the one drawn last still stands.
    pub fn frame(&self, target: f64) -> Option<Frame> {
        let open = self.open.borrow();
        let open = open.as_ref()?;
        if self.seeking() {
            return None;
        }
        let output = open.output.as_ref()?;
        // SAFETY: on the player's own thread; `shown` outlives the call.
        unsafe {
            let at = if self.player.rate() > 0.0 {
                output.itemTimeForHostTime(target)
            } else {
                open.item.currentTime()
            };
            if !output.hasNewPixelBufferForItemTime(at) {
                return None;
            }
            let mut shown = at;
            let buffer = output.copyPixelBufferForItemTime_itemTimeForDisplay(at, &mut shown)?;
            open.owed.set(false);
            Some(Frame {
                buffer: buffer.into(),
                at: shown.seconds(),
            })
        }
    }

    /// Whether the next display turn may bring a picture. While this is
    /// `false` nothing needs to be drawn until a wake.
    pub fn moving(&self) -> bool {
        let open = self.open.borrow();
        // SAFETY: on the player's own thread.
        open.as_ref().is_some_and(|open| {
            // A layer owes no picture: it draws by itself.
            (open.output.is_some() && open.owed.get() && !self.seeking())
                || unsafe { self.player.rate() } > 0.0
        }) && self.state() == State::Ready
    }

    /// Where the opened video stands.
    pub fn state(&self) -> State {
        let open = self.open.borrow();
        let Some(open) = open.as_ref() else {
            return State::Closed;
        };
        // SAFETY: on the player's own thread.
        unsafe {
            match open.item.status() {
                AVPlayerItemStatus::ReadyToPlay => State::Ready,
                AVPlayerItemStatus::Failed => State::Failed(
                    open.item
                        .error()
                        .map_or_else(|| "no reason given".into(), |error| format!("{error:?}")),
                ),
                _ => State::Loading,
            }
        }
    }

    /// The second it is at.
    pub fn now(&self) -> f64 {
        let open = self.open.borrow();
        match open.as_ref() {
            // SAFETY: on the player's own thread.
            Some(open) if self.state() == State::Ready => unsafe {
                open.item.currentTime().seconds()
            },
            _ => self.place.get(),
        }
    }

    /// How long the video is, once that is known.
    pub fn length(&self) -> Option<f64> {
        let open = self.open.borrow();
        // SAFETY: on the player's own thread.
        let length = unsafe { open.as_ref()?.item.duration().seconds() };
        length.is_finite().then_some(length)
    }

    /// How often the system called back so far.
    pub fn calls(&self) -> u64 {
        self.calls.load(Ordering::Relaxed)
    }

    /// The system's own player, for a layer that draws it.
    #[doc(hidden)]
    pub fn native(&self) -> &AVPlayer {
        &self.player
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.hide();
    }
}

/// The clock of the display link, in seconds.
pub fn clock() -> f64 {
    CACurrentMediaTime()
}

/// Let the system decode VP9, where it has a decoder for it. Without this it
/// takes no VP9 at all.
pub fn allow_vp9() {
    #[link(name = "VideoToolbox", kind = "framework")]
    unsafe extern "C" {
        fn VTRegisterSupplementalVideoDecoderIfAvailable(codec: u32);
    }
    // SAFETY: there since macOS 11, the oldest the app runs on, and it takes
    // any codec.
    unsafe { VTRegisterSupplementalVideoDecoderIfAvailable(u32::from_be_bytes(*b"vp09")) }
}

/// Whether the system says it plays `media_type`, which may name codecs.
pub fn playable(media_type: &str) -> bool {
    // SAFETY: takes any text.
    unsafe { AVURLAsset::isPlayableExtendedMIMEType(&NSString::from_str(media_type)) }
}
