//! The system's player on Linux. GStreamer reads the video through
//! [`Bytes`], decodes it, scales each picture to the pane and plays the
//! sound; its pictures wait here a moment before they are due, so each can go
//! to the display turn it belongs to.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

use gstreamer::{self as gst, ClockTime, MessageView, glib, prelude::*};
use gstreamer_app::{AppSink, AppSinkCallbacks, AppSrc, AppSrcCallbacks, AppStreamType};

use crate::Bytes;

/// Called from any thread when [`Player::settle`] has something to do.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// How long before it is due a picture comes, in nanoseconds: over two
/// turns of a display with 60 a second.
const AHEAD: i64 = 40_000_000;

/// The next read's number, over all videos.
static NEXT: AtomicU64 = AtomicU64::new(1);

/// Where the opened video stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Nothing is open: hidden, or never shown.
    Closed,
    /// Its first bytes are being read.
    Loading,
    /// It can play and show pictures.
    Ready,
    /// It cannot be played, in GStreamer's words.
    Failed(String),
}

/// One decoded picture, as BGRA.
pub struct Frame {
    /// Four bytes for each pixel, row after row.
    pub bytes: Vec<u8>,
    /// Its width and height.
    pub size: (usize, usize),
    /// The second of the video it belongs to.
    pub at: f64,
}

/// A picture that waits for its turn.
struct Waiting {
    frame: Frame,
    /// Its time in the file, and when it is due in the pipeline's time.
    stamp: ClockTime,
    due: ClockTime,
}

#[derive(Default)]
struct Now {
    waiting: VecDeque<Waiting>,
    /// The time in the file of the picture that came last: the one a pause
    /// or a seek shows comes once more when it plays on.
    last: Option<ClockTime>,
    ready: bool,
    seeking: bool,
    /// Whether what stood before the seek is gone, so the next word that all
    /// is ready is about the new place.
    flushed: bool,
    ended: bool,
    failed: Option<String>,
    missing: Vec<String>,
}

/// The one read that runs; GStreamer waits for it before it asks again.
#[derive(Default)]
struct Reading {
    /// Nothing may begin any more.
    closed: bool,
    id: Option<u64>,
    /// Where the next one begins.
    at: u64,
}

/// What GStreamer's threads share with the player.
struct Shared {
    bytes: Arc<dyn Bytes>,
    size: (usize, usize),
    wake: Wake,
    calls: Arc<AtomicU64>,
    now: Mutex<Now>,
    reading: Mutex<Reading>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn now(&self) -> MutexGuard<'_, Now> {
        lock(&self.now)
    }

    fn called(&self) {
        self.calls.fetch_add(1, Ordering::Relaxed);
    }

    /// End the read that runs. GStreamer waits for it before a seek or its
    /// end, so this comes first.
    fn cancel(&self, close: bool) {
        let mut reading = lock(&self.reading);
        reading.closed |= close;
        if let Some(id) = reading.id {
            self.bytes.cancel(id);
        }
    }

    /// Hand on the next `length` bytes in one piece, as GStreamer wants them
    /// from a file it may read anywhere.
    fn read(&self, source: &AppSrc, length: u64) {
        self.called();
        let (id, range) = {
            let mut reading = lock(&self.reading);
            if reading.closed {
                return;
            }
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            reading.id = Some(id);
            let end = reading.at.saturating_add(length).min(self.bytes.size());
            (id, reading.at.min(end)..end)
        };
        let whole = (range.end - range.start) as usize;
        if whole == 0 {
            lock(&self.reading).id = None;
            let _ = source.end_of_stream();
            return;
        }
        let mut bytes = Vec::with_capacity(whole);
        let result = self.bytes.read(id, range.clone(), &mut |piece| {
            bytes.extend_from_slice(piece);
            true
        });
        {
            let mut reading = lock(&self.reading);
            reading.id = None;
            if bytes.len() == whole {
                reading.at = range.end;
            }
        }
        if let Err(why) = result {
            gst::element_error!(source, gst::ResourceError::Read, ("{why}"));
            let _ = source.end_of_stream();
        } else if bytes.len() == whole {
            let _ = source.push_buffer(gst::Buffer::from_mut_slice(bytes));
        }
        // Else it was cancelled, and what cancelled it lets the reader go.
    }

    /// Keep a picture until its turn.
    fn picture(&self, sample: &gst::Sample) -> Option<()> {
        self.called();
        let buffer = sample.buffer()?;
        let segment = sample.segment()?.downcast_ref::<ClockTime>()?;
        let stamp = buffer.pts()?;
        if self.now().last == Some(stamp) {
            return None;
        }
        let bytes = buffer.map_readable().ok()?.to_vec();
        let waiting = Waiting {
            frame: Frame {
                bytes,
                size: self.size,
                at: seconds(segment.to_stream_time(stamp)?),
            },
            stamp,
            due: segment.to_running_time(stamp)?,
        };
        let mut now = self.now();
        now.last = Some(waiting.stamp);
        now.waiting.push_back(waiting);
        Some(())
    }

    fn message(&self, message: &gst::Message) {
        let mut now = self.now();
        match message.view() {
            MessageView::AsyncDone(_) => {
                now.ready = true;
                now.seeking &= !now.flushed;
            }
            MessageView::Eos(_) => now.ended = true,
            MessageView::Error(error) => {
                let more = error.debug().unwrap_or_default();
                now.failed
                    .get_or_insert_with(|| format!("{} ({more})", error.error()));
            }
            MessageView::Element(element) => {
                let missing = element
                    .structure()
                    .filter(|told| told.name() == "missing-plugin");
                match missing {
                    Some(told) => now.missing.push(told.to_string()),
                    None => return,
                }
            }
            _ => return,
        }
        drop(now);
        self.called();
        (self.wake)();
    }
}

fn seconds(time: ClockTime) -> f64 {
    time.nseconds() as f64 / 1e9
}

fn time(seconds: f64) -> ClockTime {
    ClockTime::from_nseconds((seconds.max(0.0) * 1e9) as u64)
}

/// Everything that lives only while the video is open.
struct Open {
    pipeline: gst::Element,
    shared: Arc<Shared>,
    /// Whether it was told to play.
    playing: Cell<bool>,
    /// Where the person asked to go while it could not go there yet.
    next: Cell<Option<f64>>,
    /// Whether the picture at the place it now has is still to come.
    owed: Cell<bool>,
}

impl Drop for Open {
    fn drop(&mut self) {
        self.shared.cancel(true);
        if let Some(bus) = self.pipeline.bus() {
            bus.unset_sync_handler();
        }
        // It waits for its threads, which the window must not.
        self.pipeline.call_async(|pipeline| {
            let _ = pipeline.set_state(gst::State::Null);
        });
    }
}

/// Plays one video. It belongs to the window's thread.
pub struct Player {
    bytes: Arc<dyn Bytes>,
    /// The width and height it scales every picture to.
    size: (usize, usize),
    wake: Wake,
    /// How often GStreamer called back.
    calls: Arc<AtomicU64>,
    /// Whether the person wants it to play.
    wants: Cell<bool>,
    volume: Cell<f64>,
    /// Where to go on after it was hidden.
    place: Cell<f64>,
    open: RefCell<Option<Open>>,
    /// Why it could not even be opened.
    refused: RefCell<Option<String>>,
}

impl Player {
    /// A closed player of `bytes`, whose pictures have `size` pixels;
    /// [`Self::show`] opens it.
    pub fn new(bytes: Arc<dyn Bytes>, size: (usize, usize), wake: Wake) -> Self {
        Self {
            bytes,
            size,
            wake,
            calls: Arc::default(),
            wants: Cell::new(false),
            volume: Cell::new(1.0),
            place: Cell::new(0.0),
            open: RefCell::new(None),
            refused: RefCell::default(),
        }
    }

    /// Open the video where it was hidden, at its start the first time.
    pub fn show(&self) {
        if self.open.borrow().is_some() {
            return;
        }
        match self.opened() {
            Ok(open) => {
                *self.open.borrow_mut() = Some(open);
                self.refused.take();
            }
            Err(error) => {
                *self.refused.borrow_mut() = Some(error.to_string());
                (self.wake)();
            }
        }
    }

    fn opened(&self) -> Result<Open, glib::Error> {
        gst::init()?;
        let shared = Arc::new(Shared {
            bytes: self.bytes.clone(),
            size: self.size,
            wake: self.wake.clone(),
            calls: self.calls.clone(),
            now: Mutex::default(),
            reading: Mutex::default(),
        });
        let (width, height) = self.size;
        // Scaling first leaves the fewest pixels to convert.
        let pictures = gst::parse_bin_from_description(
            &format!(
                "videoscale ! videoconvert ! video/x-raw,format=BGRA,width={width},\
                 height={height},pixel-aspect-ratio=1/1 ! appsink name=pictures"
            ),
            true,
        )?;
        let sink = pictures.by_name("pictures");
        let sink = sink.and_then(|sink| sink.downcast::<AppSink>().ok());
        let sink = sink.expect("the sink just named");
        sink.set_ts_offset(-AHEAD);
        // One that comes too late for its turn is not worth its conversion.
        sink.set_max_lateness(AHEAD);
        sink.set_qos(true);
        sink.set_enable_last_sample(false);
        let (first, next) = (shared.clone(), shared.clone());
        let failed = |_: glib::BoolError| gst::FlowError::Flushing;
        sink.set_callbacks(
            AppSinkCallbacks::builder()
                .new_preroll(move |sink| {
                    first.picture(&sink.pull_preroll().map_err(failed)?);
                    Ok(gst::FlowSuccess::Ok)
                })
                .new_sample(move |sink| {
                    next.picture(&sink.pull_sample().map_err(failed)?);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        // Between this and the next picture lies a seek.
        let flushed = shared.clone();
        let pad = sink.static_pad("sink").expect("a sink has one");
        pad.add_probe(gst::PadProbeType::EVENT_FLUSH, move |_, info| {
            if let Some(gst::PadProbeData::Event(event)) = &info.data
                && event.type_() == gst::EventType::FlushStop
            {
                let mut now = flushed.now();
                now.waiting.clear();
                (now.last, now.ended, now.flushed) = (None, false, true);
            }
            gst::PadProbeReturn::Ok
        });

        let pipeline = gst::ElementFactory::make("playbin")
            .property("uri", "appsrc://")
            .property("video-sink", &pictures)
            .property("volume", self.volume.get())
            .build()
            .map_err(|error| glib::Error::new(gst::CoreError::MissingPlugin, &error.to_string()))?;
        pipeline.set_property_from_str("flags", "video+audio+soft-volume+deinterlace");
        let reader = shared.clone();
        pipeline.connect("source-setup", false, move |values| {
            let source = values.get(1)?.get::<gst::Element>().ok()?;
            let source = source.downcast::<AppSrc>().ok()?;
            source.set_format(gst::Format::Bytes);
            source.set_stream_type(AppStreamType::RandomAccess);
            source.set_size(reader.bytes.size() as i64);
            let (data, place) = (reader.clone(), reader.clone());
            source.set_callbacks(
                AppSrcCallbacks::builder()
                    .need_data(move |source, length| data.read(source, length.into()))
                    .seek_data(move |_, at| {
                        lock(&place.reading).at = at;
                        true
                    })
                    .build(),
            );
            None
        });
        let told = shared.clone();
        let bus = pipeline.bus().expect("playbin has a bus");
        bus.set_sync_handler(move |_, message| {
            told.message(message);
            gst::BusSyncReply::Drop
        });
        let place = Some(self.place.get()).filter(|place| *place > 0.0);
        let open = Open {
            pipeline,
            shared,
            playing: Cell::new(self.wants.get() && place.is_none()),
            next: Cell::new(place),
            owed: Cell::new(true),
        };
        open.set();
        Ok(open)
    }

    /// Close the video and end its read, keeping its place.
    pub fn hide(&self) {
        if self.open.borrow().is_none() {
            return;
        }
        if !self.seeking() {
            self.place.set(self.now());
        }
        self.open.borrow_mut().take();
    }

    /// Play, or go on once it can.
    pub fn play(&self) {
        self.wants.set(true);
        self.settle();
    }

    /// Stop where it is.
    pub fn pause(&self) {
        self.wants.set(false);
        if let Some(open) = self.open.borrow().as_ref()
            && open.playing.replace(false)
        {
            open.set();
        }
    }

    /// How loud it is, 0 to 1.
    pub fn volume(&self, volume: f32) {
        self.volume.set(volume.into());
        if let Some(open) = self.open.borrow().as_ref() {
            open.pipeline.set_property("volume", self.volume.get());
        }
    }

    /// Go to exactly `to` seconds. While one seek runs, only the newest of
    /// the places asked for follows it.
    pub fn seek(&self, to: f64) {
        self.place.set(to);
        if let Some(open) = self.open.borrow().as_ref() {
            open.owed.set(true);
            open.next.set(Some(to));
        }
        self.settle();
    }

    /// Do what a wake asked for: go to the place asked for last, and play
    /// once nothing is in the way.
    pub fn settle(&self) {
        let open = self.open.borrow();
        let Some(open) = open.as_ref() else { return };
        if self.state() != State::Ready {
            return;
        }
        let ended = {
            let mut now = open.shared.now();
            if now.seeking {
                return;
            }
            if let Some(to) = open.next.take() {
                (now.seeking, now.flushed) = (true, false);
                drop(now);
                open.shared.cancel(false);
                let shared = open.shared.clone();
                // It waits for the reader, which the window must not.
                open.pipeline.call_async(move |pipeline| {
                    let flags = gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE;
                    if let Err(error) = pipeline.seek_simple(flags, time(to)) {
                        let mut now = shared.now();
                        now.seeking = false;
                        now.failed.get_or_insert_with(|| error.to_string());
                        drop(now);
                        (shared.wake)();
                    }
                });
                return;
            }
            now.ended && now.waiting.is_empty()
        };
        if ended {
            self.wants.set(false);
            if open.playing.replace(false) {
                open.set();
            }
        } else if self.wants.get() && !open.playing.replace(true) {
            open.set();
        }
    }

    /// Whether it is on its way to a place asked for.
    pub fn seeking(&self) -> bool {
        self.open
            .borrow()
            .as_ref()
            .is_some_and(|open| open.next.get().is_some() || open.shared.now().seeking)
    }

    /// The picture to draw at `target`, in the seconds of [`clock`]; `None`
    /// while the one drawn last still stands.
    pub fn frame(&self, target: f64) -> Option<Frame> {
        let open = self.open.borrow();
        let open = open.as_ref()?;
        if self.seeking() {
            return None;
        }
        let mut now = open.shared.now();
        if open.owed.get() {
            let first = now.waiting.pop_front()?;
            open.owed.set(false);
            return Some(first.frame);
        }
        if !open.playing.get() {
            return None;
        }
        let target = open.pipeline.current_running_time()? + time(target - clock());
        let due = now.waiting.iter().take_while(|next| next.due <= target);
        let due = due.count();
        now.waiting.drain(..due).last().map(|next| next.frame)
    }

    /// Whether the next display turn may bring a picture. While this is
    /// `false` nothing needs to be drawn until a wake.
    pub fn moving(&self) -> bool {
        let open = self.open.borrow();
        let Some(open) = open.as_ref() else {
            return false;
        };
        if self.state() != State::Ready || self.seeking() {
            return false;
        }
        let now = open.shared.now();
        if open.owed.get() {
            !now.waiting.is_empty()
        } else {
            open.playing.get() && !(now.ended && now.waiting.is_empty())
        }
    }

    /// Where the opened video stands.
    pub fn state(&self) -> State {
        if let Some(why) = self.refused.borrow().as_ref() {
            return State::Failed(why.clone());
        }
        let open = self.open.borrow();
        let Some(open) = open.as_ref() else {
            return State::Closed;
        };
        let now = open.shared.now();
        match &now.failed {
            Some(why) => State::Failed(why.clone()),
            None if now.ready => State::Ready,
            None => State::Loading,
        }
    }

    /// The second it is at.
    pub fn now(&self) -> f64 {
        let open = self.open.borrow();
        let place = open
            .as_ref()
            .filter(|_| self.state() == State::Ready && !self.seeking())
            .and_then(|open| open.pipeline.query_position::<ClockTime>());
        place.map_or(self.place.get(), seconds)
    }

    /// How long the video is, once that is known.
    pub fn length(&self) -> Option<f64> {
        let open = self.open.borrow();
        open.as_ref()?
            .pipeline
            .query_duration::<ClockTime>()
            .map(seconds)
    }

    /// How often GStreamer called back so far.
    pub fn calls(&self) -> u64 {
        self.calls.load(Ordering::Relaxed)
    }

    /// What GStreamer has no decoder for, in its own words. The rest of the
    /// video may play all the same.
    pub fn missing(&self) -> Vec<String> {
        let open = self.open.borrow();
        let open = open.as_ref();
        open.map_or_else(Vec::new, |open| open.shared.now().missing.clone())
    }

    /// The names of the parts GStreamer chose, by the word in their class,
    /// such as `Decoder`.
    #[doc(hidden)]
    pub fn parts(&self, class: &str) -> Vec<String> {
        let open = self.open.borrow();
        let bin = open
            .as_ref()
            .and_then(|open| open.pipeline.downcast_ref::<gst::Bin>());
        let Some(bin) = bin else { return Vec::new() };
        bin.iterate_recurse()
            .into_iter()
            .flatten()
            .filter_map(|part| part.factory())
            .filter(|kind| {
                kind.metadata("klass")
                    .is_some_and(|told| told.contains(class))
            })
            .map(|kind| kind.name().to_string())
            .collect()
    }
}

impl Open {
    fn set(&self) {
        let state = if self.playing.get() {
            gst::State::Playing
        } else {
            gst::State::Paused
        };
        if self.pipeline.set_state(state).is_err() {
            // What went wrong came as a message, if there was a word for it.
            let mut now = self.shared.now();
            now.failed.get_or_insert_with(|| "it did not start".into());
        }
        (self.shared.wake)();
    }
}

/// The clock of the window's turns, in seconds.
pub fn clock() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}
