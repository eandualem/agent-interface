//! A screencast of an agent's page, read from its Chrome, and the person's
//! input to it.
//!
//! The client connects to the page's DevTools endpoint on `127.0.0.1`, at the
//! port the agent's Chrome wrote in its own `DevToolsActivePort` file, and
//! asks it to screencast. For a browser Agent Interface Core runs, it connects to
//! the browser endpoint Core gives the owner instead and reaches the page
//! through it ([`endpoint`]): `Target.getTargets` lists the pages,
//! `Target.attachToTarget` attaches to one, and `Target.getTargetInfo` reads
//! its address and title. Chrome keeps a few frames in flight and sends more
//! only after the client acknowledges them. Frames put in the view's slot are
//! acknowledged when the view takes one to draw, together with those a newer
//! frame replaced, so a view that is not painting pauses Chrome after a few
//! frames instead of decoding a full-rate stream. Dropped frames, and those
//! that cannot be decoded, are acknowledged at once. The client asks Chrome to
//! keep the newest frame it holds back and send it at the next
//! acknowledgement (`sendLastFrame`). Frames come at the page's own pixel
//! size, with its size in CSS pixels, and are decoded off the UI thread into
//! one slot that the newest frame replaces, so nothing queues: each on a
//! thread of its own, so that input never waits for it.
//!
//! Frames are JPEG while the page moves or takes input, and PNG once it has
//! rested for `REST`, since JPEG dulls coloured text at any quality. After a
//! key it rests only `TYPING` later, or slow typing would change the tone of
//! the page twice with every key. The same
//! screencast restarts in the other format ([`Cast`]): as PNG when the rest
//! begins, and as JPEG right ahead of the input that ends it, or once frames
//! come fast or in the wrong order.
//!
//! To the page, the client sends seven methods only: `Page.startScreencast`,
//! `Page.screencastFrameAck`, `Page.stopScreencast` and, for a hidden page,
//! `Page.captureScreenshot`, and for what the person does in the view,
//! `Input.dispatchMouseEvent`, `Input.dispatchKeyEvent` and
//! `Input.insertText`. No script or emulation reaches the page. Input goes on the same connection, so it never waits
//! behind the agent's commands. At most one mouse move and [`TURNS`] wheel
//! turns wait for Chrome's answer: newer ones join the next one, also when moves
//! and turns interleave, so a fast trackpad never builds a backlog. Otherwise
//! the page's address and title are read from Chrome's target list. After some
//! navigations Chrome sends no frame of the new page until it changes again,
//! so when the address changes the client restarts the screencast once, which
//! sends the page as it is. Dropping the [`Stream`] stops the screencast.
//!
//! Over a browser endpoint the view can ask for frames no larger than it
//! draws them ([`Stream::limit`]): the screencast restarts with that
//! `maxWidth` and `maxHeight`, and Chrome scales frames down before it
//! encodes them. A page named strictly is never swapped for another: once
//! the browser no longer lists it the stream says it closed and stops.
//! Chrome sends no frames of a page in the background, behind the page its
//! agent uses, and says so with `Page.screencastVisibilityChanged`, when the
//! screencast starts and whenever it changes. While the page is hidden the
//! client shows a screenshot of it every `SHOT` instead, and the person's
//! input is dropped until the view draws a screencast frame again
//! ([`Stream::still`]). The same holds once a start of the screencast has
//! brought no picture in time ([`owed`], [`Stream::silent`]).

use std::{
    collections::{HashSet, VecDeque},
    io::{self, ErrorKind, Read, Write},
    net::{SocketAddr, TcpStream},
    os::unix::net::UnixStream,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use base64::Engine as _;
use gpui::RenderImage;
use rustix::{
    event::{PollFd, PollFlags, Timespec, poll},
    io::Errno,
};
use serde_json::Value;
use tungstenite::{Message, WebSocket, protocol::WebSocketConfig};

mod endpoint;
mod owed;

use owed::Owed;

/// Whether `endpoint` is a browser endpoint a stream can watch: one on this
/// machine's loopback, `ws://127.0.0.1:<port>/devtools/browser/<token>`.
/// Whatever opens a view by it asks this, so no view is opened on an
/// endpoint its stream refuses.
pub fn watchable(endpoint: &str) -> bool {
    endpoint::parse(endpoint).is_some()
}

/// JPEG quality of a moving page's frames and of the screenshots. 80 leaves
/// marks around letters; 95 looks the same on text but slows a moving page
/// (ARCHITECTURE.md).
const QUALITY: u32 = 90;
/// The largest WebSocket frame the client reads, as large as a whole message
/// may be. tungstenite's own 16 MiB would end the connection at the PNG of a
/// 2880x1800 page that hardly compresses, over 20 MB in base64.
const LARGEST: usize = 64 << 20;
/// How long a read waits at most, so that what is due at a time is done about
/// then. The view ends it sooner ([`Shared::ring`]).
const IDLE: Duration = Duration::from_millis(100);
/// How long a page has neither input nor a new frame before it rests.
const REST: Duration = Duration::from_millis(400);
/// How long after the last key or text a page rests at the soonest. Counted
/// from the key alone: a caret's blinks go on after it, and would put off a
/// longer `REST` for good.
const TYPING: Duration = Duration::from_secs(1);
/// Two frames closer than this, in seconds of Chrome's clock, are motion. A
/// caret blinks every half second, so it leaves the page at rest.
const MOTION: f64 = 0.25;
/// How long after Chrome refused a restart the client asks again, and for how
/// long it does so before it connects anew.
const AGAIN: Duration = Duration::from_millis(50);
const REFUSED: Duration = Duration::from_secs(1);
/// How long the client waits before it tries an unreachable page again.
const RETRY: Duration = Duration::from_secs(2);
/// How often the client reads the page's address and title.
const PAGE: Duration = Duration::from_secs(2);
/// How long the client waits for Chrome's target list.
const LISTING: Duration = Duration::from_millis(500);
/// The largest target list the client reads. Chrome's is a few kilobytes.
const LISTING_BYTES: usize = 1 << 20;
/// How long after the page's address changes a frame has to arrive before
/// the client restarts the screencast.
const REFRESH: Duration = Duration::from_millis(1500);
/// How long a mouse move or wheel turn waits for Chrome's answer before the
/// next is sent anyway.
const ANSWER: Duration = Duration::from_secs(1);
/// How many wheel turns wait for Chrome's answer at most. Chrome answers one
/// about two pictures after it, so a client that waits for each answer scrolls
/// at half the page's rate (ARCHITECTURE.md).
const TURNS: usize = 4;
/// How long after the last answer a swipe is over, so that one more turn,
/// without distance, ends its scroll in Chrome ([`Inputs::ended`]).
const SWIPE: Duration = Duration::from_millis(50);
/// How often a hidden page's screenshot is taken.
const SHOT: Duration = Duration::from_secs(1);
/// How long a screenshot is awaited before the page is connected to anew.
const SHOT_WAIT: Duration = Duration::from_secs(5);
/// Tolerate a transient capture failure before warning about an old picture.
const STALE_AFTER: u8 = 3;

/// The modifier keys held, as bits of the page's `modifiers`.
pub const ALT: u8 = 1;
pub const CTRL: u8 = 2;
pub const META: u8 = 4;
pub const SHIFT: u8 = 8;

/// A mouse button, as the page names it. The view sends only `Left`;
/// `Middle` and `Right` are groundwork for right-click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    None,
    Left,
    Middle,
    Right,
}

impl Button {
    fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Left => "left",
            Self::Middle => "middle",
            Self::Right => "right",
        }
    }

    /// Its bit in the buttons held.
    pub fn bit(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Left => 1,
            Self::Right => 2,
            Self::Middle => 4,
        }
    }
}

/// A mouse event at a point of the page, in CSS pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointer {
    pub x: f32,
    pub y: f32,
    /// The button pressed or released, or held during a move.
    pub button: Button,
    /// The bits of every button held.
    pub buttons: u8,
    pub clicks: usize,
    pub modifiers: u8,
}

/// How a key event reaches the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    /// A key that types its `text`.
    Down,
    /// A key that types nothing.
    RawDown,
    Up,
}

/// A key event, as the page receives it.
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub kind: KeyKind,
    /// The DOM `key` and `code`.
    pub key: String,
    pub code: &'static str,
    pub virtual_key: u32,
    pub text: Option<String>,
    pub modifiers: u8,
    pub repeat: bool,
    /// The editing commands Chrome runs for it, which Chrome on macOS does
    /// not find itself.
    pub commands: &'static [&'static str],
}

impl Key {
    /// The up event of this key's down event.
    pub fn up(&self) -> Self {
        Self {
            kind: KeyKind::Up,
            text: None,
            repeat: false,
            commands: &[],
            ..self.clone()
        }
    }
}

/// What the person did in the view, for the page.
#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    Pressed(Pointer),
    Released(Pointer),
    Moved(Pointer),
    /// A wheel turn at a point, by CSS pixels; positive scrolls down and right.
    Wheel {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        modifiers: u8,
    },
    Key(Key),
    /// Text an input method composed, inserted as it is.
    Text(String),
}

impl Input {
    fn message(&self) -> (&'static str, Value) {
        let mouse = |kind: &str, pointer: &Pointer| {
            serde_json::json!({
                "type": kind,
                "x": pointer.x,
                "y": pointer.y,
                "button": pointer.button.name(),
                "buttons": pointer.buttons,
                "clickCount": pointer.clicks,
                "modifiers": pointer.modifiers,
            })
        };
        match self {
            Self::Pressed(pointer) => ("Input.dispatchMouseEvent", mouse("mousePressed", pointer)),
            Self::Released(pointer) => {
                ("Input.dispatchMouseEvent", mouse("mouseReleased", pointer))
            }
            Self::Moved(pointer) => ("Input.dispatchMouseEvent", mouse("mouseMoved", pointer)),
            Self::Wheel {
                x,
                y,
                dx,
                dy,
                modifiers,
            } => (
                "Input.dispatchMouseEvent",
                serde_json::json!({
                    "type": "mouseWheel",
                    "x": x,
                    "y": y,
                    "deltaX": dx,
                    "deltaY": dy,
                    "modifiers": modifiers,
                }),
            ),
            Self::Key(key) => {
                let kind = match key.kind {
                    KeyKind::Down => "keyDown",
                    KeyKind::RawDown => "rawKeyDown",
                    KeyKind::Up => "keyUp",
                };
                let mut params = serde_json::json!({
                    "type": kind,
                    "key": key.key,
                    "code": key.code,
                    "windowsVirtualKeyCode": key.virtual_key,
                    "modifiers": key.modifiers,
                    "autoRepeat": key.repeat,
                });
                if let Some(text) = &key.text {
                    params["text"] = text.as_str().into();
                    params["unmodifiedText"] = text.as_str().into();
                }
                if !key.commands.is_empty() {
                    params["commands"] = key.commands.into();
                }
                ("Input.dispatchKeyEvent", params)
            }
            Self::Text(text) => ("Input.insertText", serde_json::json!({"text": text})),
        }
    }
}

/// Add `input` to the inputs waiting to be sent. Behind the last press,
/// release, key or text waiting, a move replaces the move waiting and a wheel
/// turn adds to the turn waiting, also when the other kind came between them,
/// so moving while scrolling leaves at most one of each; each turn keeps its
/// own point. Presses, releases, keys and text are never joined or reordered.
fn push(waiting: &mut VecDeque<Input>, input: Input) {
    let joinable = |input: &Input| matches!(input, Input::Moved(_) | Input::Wheel { .. });
    let tail = waiting
        .iter()
        .rposition(|waiting| !joinable(waiting))
        .map_or(0, |last| last + 1);
    for waiting in waiting.range_mut(tail..) {
        match (waiting, &input) {
            (Input::Moved(last), Input::Moved(newer)) => {
                *last = *newer;
                return;
            }
            (
                Input::Wheel {
                    x,
                    y,
                    dx,
                    dy,
                    modifiers,
                },
                Input::Wheel {
                    x: newer_x,
                    y: newer_y,
                    dx: more_x,
                    dy: more_y,
                    modifiers: newer_modifiers,
                },
            ) => {
                (*x, *y, *modifiers) = (*newer_x, *newer_y, *newer_modifiers);
                *dx += more_x;
                *dy += more_y;
                return;
            }
            _ => {}
        }
    }
    waiting.push_back(input);
}

/// The next input to send: none while the first waiting is a move or wheel
/// turn and as many of its kind as may do wait for Chrome's answer, so what
/// follows it waits too and nothing is reordered.
fn next(waiting: &mut VecDeque<Input>, moving: bool, wheeling: bool) -> Option<Input> {
    match waiting.front()? {
        Input::Moved(_) if moving => None,
        Input::Wheel { .. } if wheeling => None,
        _ => waiting.pop_front(),
    }
}

/// Whether frames are arriving.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Connecting,
    Live,
    /// The page could not be reached or closed the connection; the client
    /// tries again.
    Unreachable,
    /// The page watched strictly is no longer in its browser; the client
    /// stopped.
    Closed,
}

/// One decoded frame, ready to draw.
#[derive(Clone)]
pub struct Frame {
    /// What acknowledges it; none for a screenshot.
    id: Option<i64>,
    pub image: Arc<RenderImage>,
    /// The page's size in CSS pixels, which the frame shows.
    pub width: f32,
    pub height: f32,
    /// How many pixels its browser draws for a CSS pixel, however few a
    /// limited frame holds.
    pub scale: f32,
}

impl Frame {
    /// The page's size in CSS pixels.
    pub fn page(&self) -> (f32, f32) {
        (self.width, self.height)
    }
}

/// What the client last heard from the page.
#[derive(Default)]
struct Latest {
    state: State,
    /// The newest frame not yet taken.
    frame: Option<Frame>,
    /// Frames to acknowledge now.
    acks: Vec<i64>,
    /// Frames replaced before they were drawn, acknowledged when the view
    /// next takes one.
    replaced: Vec<i64>,
    address: Option<String>,
    title: Option<String>,
    /// The person's input waiting to be sent, oldest first.
    input: VecDeque<Input>,
    /// The largest frame the view asks for, in pixels; none for the page's
    /// own size. See [`Latest::asked`].
    limit: Option<(u32, u32)>,
    /// How many pixels the browser draws for a CSS pixel, read from the first
    /// live frame, which is never limited.
    scale: Option<f32>,
    /// Set once the page is hidden, while screenshots stand in for frames,
    /// until the view takes a screencast frame again.
    still: bool,
    /// Set while Chrome says the page is hidden: a frame that still comes
    /// is acknowledged and dropped.
    hidden: bool,
    /// The wait for the picture a start of the screencast brings.
    owed: Owed,
    /// Set once that is overdue, until the view takes a screencast frame or
    /// the page is hidden.
    silent: bool,
    /// Consecutive unusable captures since the view last took a picture.
    shot_failures: u8,
    /// How many frames have come, and which of them was shown last: one that
    /// came before it is outdated.
    arrived: u64,
    shown: u64,
    /// Changes when a connection begins or ends.
    connection: u64,
    /// Whether the screencast was last started as PNG.
    png: bool,
}

impl Latest {
    /// The limit to start the screencast with: none before the first live
    /// frame, whose whole size gives the browser's scale. The view may draw a
    /// hidden page's screenshot, and ask for its limit, before that.
    fn asked(&self) -> Option<(u32, u32)> {
        self.limit.filter(|_| self.scale.is_some())
    }
}

/// Tells the view that something new can be taken.
type Wake = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct Shared {
    latest: Mutex<Latest>,
    stop: AtomicBool,
    /// Ends the client's read, by its other end in [`Line`].
    bell: Option<UnixStream>,
}

impl Shared {
    /// Have the client look at once at what changed. Rung before its next
    /// read, it ends that one.
    fn ring(&self) {
        if let Some(mut bell) = self.bell.as_ref() {
            // It never waits: a full one rings already.
            let _ = bell.write(&[0]);
        }
    }
}

/// The connection to Chrome.
struct Line {
    stream: TcpStream,
    /// Once set, a read ends with `WouldBlock` when it rings or after `wait`,
    /// also in the middle of a message: tungstenite keeps what it has of one
    /// and goes on at the next read. Not during its handshake, which would
    /// fail.
    bell: Option<UnixStream>,
    wait: Duration,
}

impl Line {
    fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            bell: None,
            wait: IDLE,
        }
    }
}

impl Read for Line {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if let Some(mut bell) = self.bell.as_ref() {
            let mut ends = [
                PollFd::new(&self.stream, PollFlags::IN),
                PollFd::new(bell, PollFlags::IN),
            ];
            match poll(&mut ends, Timespec::try_from(self.wait).ok().as_ref()) {
                // A signal only ends the wait early.
                Ok(_) | Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
            let [came, rung] = ends.map(|end| !end.revents().is_empty());
            if rung {
                let _ = bell.read(&mut [0; 64]);
            }
            if rung || !came {
                return Err(ErrorKind::WouldBlock.into());
            }
        }
        self.stream.read(buffer)
    }
}

impl Write for Line {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// Every message the client sends.
enum Outgoing {
    /// Start the screencast, with frames no larger than the limit, as PNG or
    /// else JPEG.
    Start(Option<(u32, u32)>, bool),
    /// Take a screenshot of the page.
    Shot,
    /// A frame drawn or replaced.
    Ack(i64),
    Stop,
    Input(Input),
    /// Ask the browser for the page's address and title, over a browser
    /// endpoint.
    Listing(String),
}

impl Outgoing {
    /// The message with request id `id`, sent in the page's own `session`
    /// over a browser endpoint. A listing is the browser's to answer, so it
    /// goes outside any session.
    fn text(&self, id: u64, session: Option<&str>) -> String {
        if let Self::Listing(target) = self {
            return serde_json::json!({
                "id": id,
                "method": "Target.getTargetInfo",
                "params": {"targetId": target},
            })
            .to_string();
        }
        let (method, params) = match self {
            Self::Listing(_) => unreachable!("answered above"),
            Self::Input(input) => input.message(),
            Self::Start(limit, png) => {
                let mut params = if *png {
                    serde_json::json!({"format": "png"})
                } else {
                    serde_json::json!({"format": "jpeg", "quality": QUALITY})
                };
                params["everyNthFrame"] = 1.into();
                params["sendLastFrame"] = true.into();
                if let Some((width, height)) = limit {
                    params["maxWidth"] = (*width).into();
                    params["maxHeight"] = (*height).into();
                }
                ("Page.startScreencast", params)
            }
            Self::Shot => (
                "Page.captureScreenshot",
                serde_json::json!({"format": "jpeg", "quality": QUALITY}),
            ),
            Self::Ack(frame) => (
                "Page.screencastFrameAck",
                serde_json::json!({"sessionId": frame}),
            ),
            Self::Stop => ("Page.stopScreencast", serde_json::json!({})),
        };
        let mut message = serde_json::json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            message["sessionId"] = session.into();
        }
        message.to_string()
    }
}

/// A screencast of one page, running while the value lives.
pub struct Stream {
    shared: Arc<Shared>,
}

impl Stream {
    /// Watch the page `target` of the Chrome that the agent-browser daemon
    /// `daemon` started. `wake` is called from the client's thread whenever
    /// something new can be taken.
    pub fn open(daemon: u32, target: String, wake: impl Fn() + Send + Sync + 'static) -> Self {
        Self::open_on(
            Source::Port {
                // Once that Chrome has gone, another can take its port: never
                // watch a page of any Chrome but the one the daemon started.
                port: Box::new(move || super::devtools(daemon).map(|(port, id)| (port, Some(id)))),
                target: Box::new(move |_| Some(target.clone())),
            },
            wake,
        )
    }

    /// Watch a browser Agent Interface Core runs, through the browser endpoint
    /// `endpoint` it gives the owner, `ws://127.0.0.1:<port>/devtools/browser/<token>`:
    /// its page `target`, else its first page when there is none or the
    /// browser no longer lists it, found again before each connection.
    /// With `strict`, only `target` is watched, and the stream closes once
    /// the browser no longer lists it. Core's endpoint serves no `/json/*`
    /// listing and no page endpoint, so the page is found and attached to
    /// over the browser's own connection, and every message to it goes in
    /// that attachment's session.
    pub fn open_endpoint(
        endpoint: String,
        target: Option<String>,
        strict: bool,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        let source = Source::Endpoint {
            endpoint,
            target,
            strict,
        };
        Self::open_on(source, wake)
    }

    /// Watch the page `source` leads to, found again before each connection.
    fn open_on(source: Source, wake: impl Fn() + Send + Sync + 'static) -> Self {
        // Without a bell the client still looks every `IDLE`.
        let (bell, heard) = UnixStream::pair()
            .and_then(|(bell, heard)| bell.set_nonblocking(true).map(|()| (bell, heard)))
            .ok()
            .unzip();
        let shared = Arc::new(Shared {
            bell,
            ..Shared::default()
        });
        let worker = shared.clone();
        let wake: Wake = Arc::new(wake);
        let started = thread::Builder::new()
            .name("agent-browser-stream".into())
            .spawn(move || run(&source, &worker, heard.as_ref(), &wake));
        if started.is_err() {
            lock(&shared).state = State::Unreachable;
        }
        Self { shared }
    }

    pub fn state(&self) -> State {
        self.latest().state
    }

    /// The page's address and title, as Chrome last listed them.
    pub fn page(&self) -> (Option<String>, Option<String>) {
        let latest = self.latest();
        (latest.address.clone(), latest.title.clone())
    }

    /// The newest frame, to draw now. Taking it lets Chrome send the next.
    pub fn take_frame(&self) -> Option<Frame> {
        let mut latest = self.latest();
        let frame = latest.frame.take()?;
        let replaced = std::mem::take(&mut latest.replaced);
        latest.acks.extend(replaced);
        latest.acks.extend(frame.id);
        // A live frame drawn: the page shows, and takes input again.
        latest.still &= frame.id.is_none();
        latest.silent &= frame.id.is_none();
        latest.shot_failures = 0;
        drop(latest);
        self.shared.ring();
        Some(frame)
    }

    /// Send the person's `input` to the page, after what came before it.
    /// While the page is hidden or silent nothing is sent but a release: the
    /// picture may be old.
    pub fn send(&self, input: Input) {
        let mut latest = self.latest();
        if (latest.still || latest.silent) && !matches!(input, Input::Released(_)) {
            return;
        }
        push(&mut latest.input, input);
        drop(latest);
        self.shared.ring();
    }

    /// Ask for frames no larger than `limit` in pixels: Chrome fits the page
    /// in it, and never enlarges it. The screencast restarts for a new one,
    /// and the view keeps its frame until the next comes.
    pub fn limit(&self, limit: (u32, u32)) {
        self.latest().limit = Some(limit);
        self.shared.ring();
    }

    /// Whether the view sends no input: the page is hidden behind another,
    /// so the view shows a screenshot, or it is silent.
    pub fn still(&self) -> bool {
        let latest = self.latest();
        latest.still || latest.silent
    }

    /// Whether the picture shown may be out of date.
    pub fn stale_picture(&self) -> bool {
        let latest = self.latest();
        latest.silent || latest.still && latest.shot_failures >= STALE_AFTER
    }

    /// Whether the page shows but sends no picture where Chrome owes one. The
    /// client starts the screencast again until one comes, which ends this.
    pub fn silent(&self) -> bool {
        self.latest().silent
    }

    fn latest(&self) -> std::sync::MutexGuard<'_, Latest> {
        lock(&self.shared)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.ring();
    }
}

fn lock(shared: &Shared) -> std::sync::MutexGuard<'_, Latest> {
    shared
        .latest
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Where a stream finds the page it watches.
enum Source {
    /// A Chrome's own DevTools port, with the browser id it must lead to
    /// when that is known, and the page there to watch.
    Port {
        port: Box<dyn Fn() -> Option<(u16, Option<String>)> + Send>,
        target: Box<dyn Fn(u16) -> Option<String> + Send>,
    },
    /// The browser endpoint Agent Interface Core gives the owner, and the page to
    /// watch when it names one, only that one when `strict`.
    Endpoint {
        endpoint: String,
        target: Option<String>,
        strict: bool,
    },
}

/// What looking for the page found.
enum Found {
    Connected(Box<Connected>),
    /// The page named strictly is not in its browser.
    Gone,
    /// The page or its browser could not be reached.
    Unreachable,
}

/// How a connection reaches its page.
enum Over {
    /// The page's own endpoint on the DevTools port.
    Page { port: u16 },
    /// The browser's endpoint, in the session of an attachment to the page.
    Browser { session: String },
}

/// A connection to the page `target`.
struct Connected {
    socket: WebSocket<Line>,
    over: Over,
    target: String,
}

impl Source {
    fn connect(&self) -> Found {
        match self {
            Self::Port { .. } => self.port().map_or(Found::Unreachable, |connected| {
                Found::Connected(Box::new(connected))
            }),
            Self::Endpoint {
                endpoint,
                target,
                strict,
            } => endpoint::attach(endpoint, target.as_deref(), *strict),
        }
    }

    /// Whether a page closing ends the stream.
    fn strict(&self) -> bool {
        matches!(self, Self::Endpoint { strict: true, .. })
    }

    fn port(&self) -> Option<Connected> {
        match self {
            Self::Endpoint { .. } => None,
            Self::Port { port, target } => {
                // Asked again once connected: the Chrome could have gone, and
                // another taken its port, between the first answer and the
                // connection. Nothing is sent on a connection until then.
                let (port, chrome) = port()?;
                if !same(port, chrome.as_deref()) {
                    return None;
                }
                let target = target(port)?;
                let socket = connect(port, &target)?;
                same(port, chrome.as_deref()).then_some(Connected {
                    socket,
                    over: Over::Page { port },
                    target,
                })
            }
        }
    }
}

fn run(source: &Source, shared: &Arc<Shared>, bell: Option<&UnixStream>, wake: &Wake) {
    while !shared.stop.load(Ordering::Relaxed) {
        match source.connect() {
            Found::Connected(connected) => {
                let Connected {
                    mut socket,
                    over,
                    target,
                } = *connected;
                socket.get_mut().bell = bell.and_then(|bell| bell.try_clone().ok());
                restart(shared);
                wake();
                let ended = watch(&mut socket, &over, &target, shared, wake);
                let _ = socket.close(None);
                let _ = socket.flush();
                // The page is there, or a page named strictly may have
                // closed: look again at once, and the view keeps its picture
                // unless that fails.
                if ended == Ended::RestartRefused || ended == Ended::Detached && source.strict() {
                    continue;
                }
            }
            Found::Gone => {
                let mut latest = lock(shared);
                latest.frame = None;
                (latest.still, latest.silent) = (false, false);
                reset(&mut latest, State::Closed);
                drop(latest);
                wake();
                return;
            }
            Found::Unreachable => {}
        }
        if shared.stop.load(Ordering::Relaxed) {
            return;
        }
        let mut latest = lock(shared);
        latest.owed.stop();
        reset(&mut latest, State::Unreachable);
        drop(latest);
        wake();
        let mut waited = Duration::ZERO;
        while waited < RETRY && !shared.stop.load(Ordering::Relaxed) {
            thread::sleep(IDLE);
            waited += IDLE;
        }
    }
}

/// Start a new connection: a frame from the previous one is neither drawn
/// nor acknowledged on it, and input given before it is not sent, except a
/// mouse release. A hidden page stays view-only until a live frame is drawn;
/// whether it is hidden still is the new connection's to say.
fn restart(shared: &Shared) {
    let mut latest = lock(shared);
    latest.frame = None;
    latest.hidden = false;
    latest.png = false;
    reset(&mut latest, State::Connecting);
}

/// The page went into the background: from now on its picture may be old,
/// so the person's input, but a release, is dropped, and a frame not drawn
/// yet is not drawn: only one sent once the page shows again ends this.
fn hide(latest: &mut Latest) {
    latest.still = true;
    latest.hidden = true;
    // Screenshots stand in for its frames. The picture of a silent page is no
    // newer for that: the warning stays until another one is drawn.
    if std::mem::take(&mut latest.silent) {
        latest.shot_failures = STALE_AFTER;
    }
    // Nor one still being decoded.
    latest.shown = latest.arrived;
    latest
        .input
        .retain(|input| matches!(input, Input::Released(_)));
    if let Some(frame) = latest.frame.take_if(|frame| frame.id.is_some()) {
        latest.acks.extend(frame.id);
    }
}

/// Whether the picture the screencast owes has just become overdue: from now
/// on the one shown may be old, so the person's input, but a release, is
/// dropped. The time counts only while the page shows and the view has taken
/// the frame before.
fn falls_silent(latest: &mut Latest, now: Instant) -> bool {
    if latest.hidden || latest.frame.is_some() {
        latest.owed.rest(now);
        return false;
    }
    if latest.silent || !latest.owed.overdue(now) {
        return false;
    }
    latest.silent = true;
    latest
        .input
        .retain(|input| matches!(input, Input::Released(_)));
    true
}

/// The page shows, as Chrome also says after each start. If it was hidden,
/// a frame that came meanwhile and is still being decoded is not drawn: it
/// was sent before Chrome hid the page.
fn unhide(latest: &mut Latest) {
    if std::mem::take(&mut latest.hidden) {
        latest.shown = latest.arrived;
        latest.owed.shows(Instant::now());
    }
}

/// The screenshots asked for on one connection.
#[derive(Default)]
struct Shots {
    /// The one not answered yet, and when it was asked for: an answer to
    /// it, even a refusal, is never the screencast's.
    awaited: Option<(u64, Instant)>,
}

/// Leave a connection in `state`: nothing it left is acknowledged, and
/// input given before is not sent, except a mouse release: the page keeps a
/// button pressed across the client's connections until it hears one.
fn reset(latest: &mut Latest, state: State) {
    latest.state = state;
    latest.connection += 1;
    latest.acks.clear();
    latest.replaced.clear();
    latest
        .input
        .retain(|input| matches!(input, Input::Released(_)));
}

/// A local TCP connection to `port`, waiting at most `RETRY` for each read.
fn local(port: u16) -> Option<TcpStream> {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let stream = TcpStream::connect_timeout(&address, RETRY).ok()?;
    stream.set_read_timeout(Some(RETRY)).ok()?;
    Some(stream)
}

/// Whether `target` can name a page: Chrome's ids are hexadecimal, so
/// nothing in one can lead the address to another endpoint.
fn page_id(target: &str) -> bool {
    !target.is_empty() && target.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// How large a frame a connection to Chrome takes.
fn sizes() -> WebSocketConfig {
    WebSocketConfig::default().max_frame_size(Some(LARGEST))
}

fn connect(port: u16, target: &str) -> Option<WebSocket<Line>> {
    if !page_id(target) {
        return None;
    }
    let stream = local(port)?;
    stream.set_nodelay(true).ok()?;
    let url = format!("ws://127.0.0.1:{port}/devtools/page/{target}");
    let line = Line::new(stream);
    let (socket, _) = tungstenite::client::client_with_config(url, line, Some(sizes())).ok()?;
    socket.get_ref().stream.set_read_timeout(Some(IDLE)).ok()?;
    Some(socket)
}

/// How watching a page over one connection ended.
#[derive(Debug, PartialEq, Eq)]
enum Ended {
    /// Chrome refused the client's own restart for `REFUSED`.
    RestartRefused,
    /// The page closed or the browser ended the attachment to it.
    Detached,
    /// The view went, or the page refused or closed the connection.
    Lost,
}

/// The screencast of one connection: JPEG while the page moves or takes
/// input, PNG while it rests.
struct Cast {
    /// The request that started it last.
    id: u64,
    limit: Option<(u32, u32)>,
    /// Whether it was last started as PNG.
    png: bool,
    /// Whether the page rests, so that it should be PNG.
    rests: bool,
    /// When the last input was sent or the last frame came.
    moved: Instant,
    /// When the last key or text was sent.
    typed: Option<Instant>,
    /// Chrome's time of the first frame since the last start, once it came. It
    /// is sent for the start, not because the page changed.
    first: Option<f64>,
    /// Chrome's time of the last frame after that one.
    drawn: Option<f64>,
    /// Whether the last start was a restart.
    restarted: bool,
    /// When Chrome first refused a start since the last frame, and when to
    /// start again.
    refused: Option<Instant>,
    again: Option<Instant>,
}

impl Cast {
    /// Just started by request `id`, as JPEG.
    fn new(id: u64, limit: Option<(u32, u32)>, now: Instant) -> Self {
        Self {
            id,
            limit,
            png: false,
            rests: false,
            moved: now,
            typed: None,
            first: None,
            drawn: None,
            restarted: false,
            refused: None,
            again: None,
        }
    }

    /// When the page rests if nothing more happens.
    fn rest_at(&self) -> Instant {
        let rest = self.moved + REST;
        self.typed.map_or(rest, |typed| rest.max(typed + TYPING))
    }

    /// Let the page rest once it is time.
    fn settle(&mut self, now: Instant) {
        self.rests |= self.first.is_some() && now >= self.rest_at();
    }

    /// How long a read may wait at `now`: until the page may rest or a refused
    /// start is asked for again, at most `IDLE`.
    fn wait(&self, now: Instant) -> Duration {
        let rest = (!self.rests && self.first.is_some()).then_some(self.rest_at());
        self.again
            .or(rest)
            // A rest already due waits for the view, which rings.
            .filter(|due| *due > now)
            .map_or(IDLE, |due| IDLE.min(due - now))
    }

    /// `input` is about to be sent. A move with no button held is no reason
    /// to expect a change.
    fn touched(&mut self, input: &Input, now: Instant) {
        if !matches!(input, Input::Moved(pointer) if pointer.buttons == 0) {
            self.rests = false;
            self.moved = now;
        }
        if matches!(input, Input::Key(_) | Input::Text(_)) {
            self.typed = Some(now);
        }
    }

    /// A frame came in the format asked for, sent `at` by Chrome's clock.
    fn came(&mut self, at: f64, now: Instant) {
        self.moved = now;
        self.refused = None;
        let Some(first) = self.first else {
            self.first = Some(at);
            return;
        };
        // Chrome encodes frames side by side, so a small one can arrive before
        // a large one taken earlier: an old picture came last, and stays if the
        // page stands still. The next start brings the page as it is.
        let late = at > 0.0 && at < first;
        let fast = self
            .drawn
            .replace(at)
            .is_some_and(|last| at - last < MOTION);
        if late || fast {
            self.rests = false;
        }
    }

    /// Chrome refused request `id`: how the connection ends, if it does. A
    /// page that took the first start refuses another only for a moment, as
    /// the next page takes over, so it is asked again, as JPEG.
    fn refused(&mut self, id: Option<u64>, now: Instant) -> Option<Ended> {
        let Some(id) = id.filter(|id| self.restarted && *id <= self.id) else {
            return Some(Ended::Lost);
        };
        // One before the last start no longer matters.
        if id == self.id {
            if now.duration_since(*self.refused.get_or_insert(now)) >= REFUSED {
                return Some(Ended::RestartRefused);
            }
            self.rests = false;
            self.again = Some(now + AGAIN);
        }
        None
    }

    /// Whether the page began or ended a rest since the last start.
    fn outdated(&self) -> bool {
        self.rests != self.png
    }

    /// Stop and start the screencast with `limit`, in the format the page
    /// needs now. Whether both could be sent.
    fn restart(
        &mut self,
        limit: Option<(u32, u32)>,
        shared: &Shared,
        mut send: impl FnMut(Outgoing) -> Option<u64>,
    ) -> bool {
        lock(shared).png = self.rests;
        let started = send(Outgoing::Stop).and_then(|_| send(Outgoing::Start(limit, self.rests)));
        let Some(id) = started else {
            return false;
        };
        lock(shared).owed.started(Instant::now());
        *self = Self {
            png: self.rests,
            rests: self.rests,
            restarted: true,
            typed: self.typed,
            refused: self.refused,
            ..Self::new(id, limit, self.moved)
        };
        true
    }
}

fn watch(
    socket: &mut WebSocket<Line>,
    over: &Over,
    target: &str,
    shared: &Arc<Shared>,
    wake: &Wake,
) -> Ended {
    let session = match over {
        Over::Page { .. } => None,
        Over::Browser { session } => Some(session.as_str()),
    };
    let mut sent = 0;
    let mut send = |socket: &mut WebSocket<Line>, message: Outgoing| {
        sent += 1;
        socket
            .send(Message::text(message.text(sent, session)))
            .is_ok()
            .then_some(sent)
    };
    // The browser's answer awaited to the latest listing, over a browser
    // endpoint.
    let mut listing: Option<u64> = None;
    // A view that went while this connected asks for nothing.
    let limit = lock(shared).asked();
    if shared.stop.load(Ordering::Relaxed) {
        return Ended::Lost;
    }
    let Some(id) = send(socket, Outgoing::Start(limit, false)) else {
        return Ended::Lost;
    };
    lock(shared).owed.started(Instant::now());
    let mut cast = Cast::new(id, limit, Instant::now());
    // While Chrome says the page is hidden, when its next screenshot is due.
    let mut hidden: Option<Instant> = None;
    let mut shots = Shots::default();
    let mut inputs = Inputs::default();
    // The last wheel turn, without its distance.
    let mut turned: Option<Input> = None;
    let mut listed: Option<Instant> = None;
    let mut refresh = Refresh::default();
    loop {
        if shared.stop.load(Ordering::Relaxed) {
            send(socket, Outgoing::Stop);
            return Ended::Lost;
        }
        let (wanted, idle, input) = {
            let latest = lock(shared);
            (
                latest.asked(),
                latest.frame.is_none(),
                !latest.input.is_empty(),
            )
        };
        let now = Instant::now();
        if falls_silent(&mut lock(shared), now) {
            // Nor does the page get the turn that ends a scroll.
            (inputs.open, inputs.quiet) = (false, None);
            wake();
        }
        // Neither a hidden page nor a view that is not painting needs a PNG,
        // and input about to be sent would end the rest at once.
        if idle && !input && hidden.is_none() {
            cast.settle(now);
        }
        let due = match cast.again {
            Some(at) => now >= at,
            None => {
                refresh.due(now)
                    || wanted != cast.limit
                    || cast.outdated()
                    || lock(shared).owed.asks_again(now)
            }
        };
        if due && !cast.restart(wanted, shared, |message| send(socket, message)) {
            return Ended::Lost;
        }
        // A page that does not answer its screenshot is connected to anew,
        // so unanswered requests never pile up.
        if shots
            .awaited
            .is_some_and(|(_, at)| now.duration_since(at) >= SHOT_WAIT)
        {
            // The reconnect wakes the view. Keep the warning until a
            // picture actually replaces the one it may still be showing.
            let mut latest = lock(shared);
            if latest.hidden {
                latest.shot_failures = STALE_AFTER;
            }
            return Ended::Lost;
        }
        // One screenshot at a time, and none while the view leaves a picture
        // untaken: it is not painting.
        if let Some(due) = &mut hidden
            && now >= *due
            && idle
            && shots.awaited.is_none()
        {
            *due = now + SHOT;
            match send(socket, Outgoing::Shot) {
                Some(id) => shots.awaited = Some((id, now)),
                None => return Ended::Lost,
            }
        }
        if listed.is_none_or(|at| at.elapsed() >= PAGE) {
            listed = Some(Instant::now());
            match over {
                Over::Page { port } => {
                    // Unlisted, the view shows the address agent-browser
                    // recorded, which follows navigation; a stale listed one
                    // would not.
                    let (address, title) = page(*port, target).unwrap_or_default();
                    show_page(address, title, &mut refresh, shared, wake);
                }
                Over::Browser { .. } => match send(socket, Outgoing::Listing(target.to_owned())) {
                    Some(id) => listing = Some(id),
                    None => return Ended::Lost,
                },
            }
        }
        let acks = std::mem::take(&mut lock(shared).acks);
        for frame in acks {
            if send(socket, Outgoing::Ack(frame)).is_none() {
                return Ended::Lost;
            }
        }
        let now = Instant::now();
        loop {
            let (moving, wheeling) = inputs.in_flight(now);
            let Some(input) = next(&mut lock(shared).input, moving, wheeling) else {
                break;
            };
            let kind = match input {
                Input::Moved(_) => Some(Pending::Move),
                Input::Wheel {
                    x, y, modifiers, ..
                } => {
                    turned = Some(Input::Wheel {
                        x,
                        y,
                        dx: 0.,
                        dy: 0.,
                        modifiers,
                    });
                    Some(Pending::Wheel)
                }
                _ => None,
            };
            // The input that ends a rest goes right behind the switch to
            // JPEG, so what it changes comes as JPEG already.
            cast.touched(&input, now);
            let ready = !cast.outdated()
                || cast.restart(cast.limit, shared, |message| send(socket, message));
            let sent = if ready {
                send(socket, Outgoing::Input(input.clone()))
            } else {
                None
            };
            let Some(id) = sent else {
                // A release that could not be sent waits for the next
                // connection, which keeps it.
                if matches!(input, Input::Released(_)) {
                    lock(shared).input.push_front(input);
                }
                return Ended::Lost;
            };
            inputs.sent(id, kind, now);
        }
        let more = lock(shared)
            .input
            .iter()
            .any(|input| matches!(input, Input::Wheel { .. }));
        // It moves nothing, so it is no reason to put off the page's rest.
        if inputs.ended(more, now)
            && let Some(turn) = turned.take()
        {
            let Some(id) = send(socket, Outgoing::Input(turn)) else {
                return Ended::Lost;
            };
            inputs.sent(id, Some(Pending::Wheel), now);
        }
        let now = Instant::now();
        socket.get_mut().wait = cast.wait(now).min(inputs.wait(now));
        match socket.read() {
            Ok(Message::Text(text)) => match endpoint::route(&text, session, target, listing) {
                endpoint::Routed::Page => match receive(&text, shared, &mut inputs, &mut shots) {
                    Received::Frame(frame) => {
                        cast.came(frame.at(), Instant::now());
                        let (id, shared, wake) = (frame.id, shared.clone(), wake.clone());
                        let undrawn = shared.clone();
                        let decoding = thread::Builder::new()
                            .name("agent-browser-frame".into())
                            .spawn(move || {
                                let new = frame.show(&shared);
                                // It may be acknowledged already, and the
                                // first one tells the scale a limit waits for.
                                shared.ring();
                                if new {
                                    wake();
                                }
                            });
                        if decoding.is_err() {
                            lock(&undrawn).acks.push(id);
                        }
                    }
                    Received::Shot | Received::Stale => wake(),
                    Received::Shown(true) => {
                        hidden = None;
                        unhide(&mut lock(shared));
                    }
                    Received::Shown(false) => {
                        hidden.get_or_insert_with(Instant::now);
                        cast.rests = false;
                        // Another page may show next: it gets no turn that
                        // ends a scroll of this one.
                        (inputs.open, inputs.quiet) = (false, None);
                        hide(&mut lock(shared));
                        wake();
                    }
                    Received::Nothing => {}
                    Received::Refused(id) => {
                        if let Some(ended) = cast.refused(id, Instant::now()) {
                            return ended;
                        }
                    }
                },
                endpoint::Routed::Listed(address, title) => {
                    listing = None;
                    show_page(address, title, &mut refresh, shared, wake);
                }
                endpoint::Routed::Detached => return Ended::Detached,
                endpoint::Routed::Other => {}
            },
            Ok(Message::Close(_)) => return Ended::Lost,
            Ok(_) => {}
            Err(tungstenite::Error::Io(error))
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                // Answer a ping that arrived during the wait.
                if let Err(tungstenite::Error::Io(error)) = socket.flush()
                    && !matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
                {
                    return Ended::Lost;
                }
            }
            Err(_) => return Ended::Lost,
        }
    }
}

/// The page's address and title as just listed: shown when they changed.
fn show_page(
    address: Option<String>,
    title: Option<String>,
    refresh: &mut Refresh,
    shared: &Shared,
    wake: &Wake,
) {
    refresh.listed(address.as_deref(), Instant::now());
    let mut latest = lock(shared);
    if (&latest.address, &latest.title) != (&address, &title) {
        (latest.address, latest.title) = (address, title);
        drop(latest);
        wake();
    }
}

/// When to restart the screencast: once, `REFRESH` after the listing shows a
/// new address. A frame does not cancel it, since it may still be the old
/// page's. A page that keeps its address is never restarted, however long
/// it sends nothing.
#[derive(Default)]
struct Refresh {
    /// The address Chrome last listed.
    address: Option<String>,
    /// When the address changed, until the restart is due.
    changed: Option<Instant>,
}

impl Refresh {
    /// Chrome listed `address`; none when the list could not be read.
    fn listed(&mut self, address: Option<&str>, now: Instant) {
        let Some(address) = address else {
            return;
        };
        if self.address.as_deref() != Some(address) {
            // The first address is no change: a new screencast sends a frame.
            if self.address.is_some() {
                self.changed = Some(now);
            }
            self.address = Some(address.to_owned());
        }
    }

    /// Whether to restart now. Each change restarts at most once.
    fn due(&mut self, now: Instant) -> bool {
        let due = self
            .changed
            .is_some_and(|at| now.duration_since(at) >= REFRESH);
        if due {
            self.changed = None;
        }
        due
    }
}

/// Which kind of input waits for Chrome's answer before the next of its kind.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    Move,
    Wheel,
}

/// The input requests Chrome has not answered.
#[derive(Default)]
struct Inputs {
    unanswered: HashSet<u64>,
    /// The mouse move sent last and the wheel turns, until answered or `ANSWER`
    /// has passed.
    moving: Option<(u64, Instant)>,
    wheeling: Vec<(u64, Instant)>,
    /// Whether two turns were under way together since a scroll was ended.
    /// Chrome may then keep the scroll open: the page does not snap or say
    /// `scrollend`, and the next turn still moves what the last one did.
    open: bool,
    /// Since when no turn has been under way or waiting.
    quiet: Option<Instant>,
    /// Whether a refused input has been logged.
    refused: bool,
}

impl Inputs {
    fn sent(&mut self, id: u64, kind: Option<Pending>, now: Instant) {
        self.unanswered.insert(id);
        match kind {
            Some(Pending::Move) => self.moving = Some((id, now)),
            Some(Pending::Wheel) => {
                self.wheeling.push((id, now));
                self.open |= self.wheeling.len() > 1;
            }
            None => {}
        }
    }

    /// Whether a move, and as many wheel turns as may, wait for Chrome's answer
    /// at `now`.
    fn in_flight(&mut self, now: Instant) -> (bool, bool) {
        let waits = |(_, at): &(u64, Instant)| now.duration_since(*at) < ANSWER;
        self.moving = self.moving.filter(waits);
        self.wheeling.retain(waits);
        (self.moving.is_some(), self.wheeling.len() >= TURNS)
    }

    /// Whether a swipe has just ended that Chrome may keep open, and its scroll
    /// is to be ended by a turn without distance. `more` turns waiting go first.
    fn ended(&mut self, more: bool, now: Instant) -> bool {
        if !self.open || more || !self.wheeling.is_empty() {
            self.quiet = None;
            return false;
        }
        if now.duration_since(*self.quiet.get_or_insert(now)) < SWIPE {
            return false;
        }
        (self.open, self.quiet) = (false, None);
        true
    }

    /// How long a read may wait at `now` before a swipe may have ended.
    fn wait(&self, now: Instant) -> Duration {
        self.quiet.map_or(IDLE, |since| {
            (since + SWIPE).saturating_duration_since(now).min(IDLE)
        })
    }

    /// Chrome answered request `id`: whether it was an input request.
    fn answered(&mut self, id: u64) -> bool {
        self.moving = self.moving.filter(|(sent, _)| *sent != id);
        self.wheeling.retain(|(sent, _)| *sent != id);
        self.unanswered.remove(&id)
    }
}

/// What one message from Chrome did.
#[derive(Debug, PartialEq)]
enum Received {
    /// A screencast frame came. It is decoded on a thread of its own, so input
    /// never waits for that.
    Frame(Arrived),
    /// The screenshot asked for came, to show while the page is hidden.
    Shot,
    /// Repeated failures mean the picture can no longer be trusted.
    Stale,
    /// Chrome says whether the page shows or is hidden behind another.
    Shown(bool),
    Nothing,
    /// Chrome refused this request to the screencast, as for a page that has
    /// closed.
    Refused(Option<u64>),
}

/// Take in one message from Chrome. A refused input request is logged once
/// and leaves the screencast as it is, as does a refused screenshot. The
/// answer to the screenshot awaited is shown while Chrome still says the
/// page is hidden.
fn receive(text: &str, shared: &Shared, inputs: &mut Inputs, shots: &mut Shots) -> Received {
    let Ok(mut message) = serde_json::from_str::<Value>(text) else {
        return Received::Nothing;
    };
    let id = message.get("id").and_then(Value::as_u64);
    if shots
        .awaited
        .take_if(|(awaited, _)| Some(*awaited) == id)
        .is_some()
    {
        let taken = message["result"]["data"]
            .as_str()
            .and_then(|data| decode(None, data, &Value::Null));
        let mut latest = lock(shared);
        return match taken {
            // A screenshot answered once the page shows would replace the
            // live frame that follows.
            Some(mut taken) if latest.hidden => {
                // A screenshot does not say the page's size: it holds every
                // pixel the browser draws.
                if let Some(scale) = latest.scale {
                    taken.scale = scale;
                    taken.width /= scale;
                    taken.height /= scale;
                }
                if let Some(replaced) = latest.frame.replace(taken).and_then(|frame| frame.id) {
                    latest.replaced.push(replaced);
                }
                Received::Shot
            }
            None if latest.hidden && latest.shot_failures < STALE_AFTER => {
                latest.shot_failures += 1;
                if latest.shot_failures == STALE_AFTER {
                    Received::Stale
                } else {
                    Received::Nothing
                }
            }
            _ => Received::Nothing,
        };
    }
    let input = id.is_some_and(|id| inputs.answered(id));
    if let Some(error) = message.get("error") {
        if !input {
            return Received::Refused(id);
        }
        if !std::mem::replace(&mut inputs.refused, true) {
            tracing::warn!(event = "browser_input_refused", %error, "Agent browser refused input");
        }
        return Received::Nothing;
    }
    let params = &message["params"];
    match message.get("method").and_then(Value::as_str) {
        Some("Page.screencastFrame") => {}
        Some("Page.screencastVisibilityChanged") => {
            return params
                .get("visible")
                .and_then(Value::as_bool)
                .map_or(Received::Nothing, Received::Shown);
        }
        _ => return Received::Nothing,
    }
    let Some(id) = params.get("sessionId").and_then(Value::as_i64) else {
        return Received::Nothing;
    };
    let mut params = message["params"].take();
    let (frame, png) = {
        let mut latest = lock(shared);
        latest.arrived += 1;
        let frame = Arrived {
            id,
            data: match params["data"].take() {
                Value::String(data) => data,
                _ => String::new(),
            },
            metadata: params["metadata"].take(),
            turn: latest.arrived,
            start: latest.owed.start(),
            connection: latest.connection,
        };
        (frame, latest.png)
    };
    // Sent before Chrome was asked for the other format: a newer picture is on
    // its way, whose place this one must not take.
    if frame.png() != png {
        lock(shared).acks.push(id);
        return Received::Nothing;
    }
    Received::Frame(frame)
}

/// A screencast frame as it came.
#[derive(Debug, PartialEq)]
struct Arrived {
    id: i64,
    data: String,
    metadata: Value,
    /// Its place among the frames that came.
    turn: u64,
    /// The start it came after.
    start: u64,
    connection: u64,
}

impl Arrived {
    /// Whether it is a PNG, by the first bytes of one in base64.
    fn png(&self) -> bool {
        self.data.starts_with("iVBOR")
    }

    /// When Chrome sent it, in seconds; 0 when it does not say.
    fn at(&self) -> f64 {
        self.metadata["timestamp"].as_f64().unwrap_or_default()
    }

    /// Decode it and hand it to the view, unless a newer frame was handed
    /// over meanwhile. Whether the view has something new to take or say.
    fn show(self, shared: &Shared) -> bool {
        let frame = decode(Some(self.id), &self.data, &self.metadata);
        let mut latest = lock(shared);
        if latest.connection != self.connection {
            return false;
        }
        latest.state = State::Live;
        let frame = frame.map(|frame| Frame {
            scale: *latest.scale.get_or_insert(frame.scale),
            ..frame
        });
        match frame {
            // One that comes while the page is hidden was sent before Chrome
            // hid it: it may be the last one to show.
            Some(frame) if !latest.hidden && self.turn > latest.shown => {
                latest.shown = self.turn;
                latest.owed.shown(self.start, Instant::now());
                // A newer frame replaces one that was never drawn. Its
                // acknowledgement waits for the view to take a frame, so
                // Chrome pauses while the view is not painting.
                if let Some(replaced) = latest.frame.replace(frame).and_then(|frame| frame.id) {
                    latest.replaced.push(replaced);
                }
            }
            // A frame that is not drawn is acknowledged at once.
            _ => latest.acks.push(self.id),
        }
        !latest.hidden
    }
}

/// A frame's JPEG or PNG, decoded into the BGRA pixels the renderer draws,
/// with the page's CSS size from its `metadata`, else its own size.
fn decode(id: Option<i64>, data: &str, metadata: &Value) -> Option<Frame> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    let format = image::guess_format(&bytes)
        .ok()
        .filter(|format| matches!(format, image::ImageFormat::Jpeg | image::ImageFormat::Png))?;
    let mut pixels = image::load_from_memory_with_format(&bytes, format)
        .ok()?
        .into_rgba8();
    let css = |key: &str, pixels: u32| {
        metadata
            .get(key)
            .and_then(Value::as_f64)
            .map(|size| size as f32)
            .filter(|size| size.is_finite() && *size > 0.0)
            .unwrap_or(pixels as f32)
    };
    let (width, height) = (
        css("deviceWidth", pixels.width()),
        css("deviceHeight", pixels.height()),
    );
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    let scale = pixels.width() as f32 / width;
    Some(Frame {
        id,
        image: Arc::new(RenderImage::new([image::Frame::new(pixels)])),
        width,
        height,
        scale,
    })
}

/// The first page in Chrome's target list.
fn first_page(targets: &[Value]) -> Option<String> {
    targets
        .iter()
        .find(|listed| listed.get("type").and_then(Value::as_str) == Some("page"))
        .and_then(|listed| Some(listed.get("id")?.as_str()?.to_owned()))
}

/// The address and title of the page `target`, from Chrome's target list.
fn page(port: u16, target: &str) -> Option<(Option<String>, Option<String>)> {
    found(&targets(port)?, target)
}

/// Chrome's target list.
fn targets(port: u16) -> Option<Vec<Value>> {
    get(port, "/json/list")
}

/// Whether DevTools port `port` still leads to the Chrome `chrome`, when one
/// is named (from `GET /json/version`).
fn same(port: u16, chrome: Option<&str>) -> bool {
    chrome.is_none_or(|chrome| {
        get(port, "/json/version")
            .and_then(|version| browser_in(&version))
            .as_deref()
            == Some(chrome)
    })
}

/// The browser id in a `GET /json/version` answer: the last part of its
/// `webSocketDebuggerUrl`, `ws://…/devtools/browser/<id>`.
fn browser_in(version: &Value) -> Option<String> {
    let endpoint = version.get("webSocketDebuggerUrl")?.as_str()?;
    let (_, id) = endpoint.rsplit_once("/devtools/browser/")?;
    (!id.is_empty()).then(|| id.to_owned())
}

/// Chrome's JSON answer to `GET path`.
fn get<T: serde::de::DeserializeOwned>(port: u16, path: &str) -> Option<T> {
    let mut stream = local(port)?;
    // Frames wait while this reads, so it gives up soon, however slowly an
    // answer comes.
    let until = Instant::now() + LISTING;
    let request =
        format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).ok()?;
    // Chrome keeps the connection open, so read only the stated length.
    let mut response = Vec::new();
    let mut chunk = [0; 16 * 1024];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        stream.set_read_timeout(Some(left)).ok()?;
        let read = stream.read(&mut chunk).ok().filter(|read| *read > 0)?;
        response.extend_from_slice(&chunk[..read]);
        if response.len() > 2 * LISTING_BYTES {
            return None;
        }
        if let Some(listed) = listed(&response) {
            return listed;
        }
    }
}

/// The JSON in a response from Chrome, such as the targets of `GET
/// /json/list`, or `None` while the response is still incomplete;
/// `Some(None)` for one that is not that JSON or is larger than
/// `LISTING_BYTES`.
fn listed<T: serde::de::DeserializeOwned>(response: &[u8]) -> Option<Option<T>> {
    let end = response.windows(4).position(|bytes| bytes == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&response[..end]);
    let Some(length) = head.lines().find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("content-length")
            .then(|| value.trim().parse::<usize>().ok())?
    }) else {
        return Some(None);
    };
    let Some(stop) = (end + 4)
        .checked_add(length)
        .filter(|_| length <= LISTING_BYTES)
    else {
        return Some(None);
    };
    let body = response.get(end + 4..stop)?;
    Some(serde_json::from_slice::<T>(body).ok())
}

/// The address and title of the page `target` in `targets`.
fn found(targets: &[Value], target: &str) -> Option<(Option<String>, Option<String>)> {
    targets
        .iter()
        .find(|listed| listed.get("id").and_then(Value::as_str) == Some(target))
        .map(|listed| {
            let text = |key: &str| {
                listed
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned)
            };
            (text("url"), text("title"))
        })
}

#[cfg(all(test, not(feature = "skip-shell-tests")))]
mod tests {
    use super::*;
    use std::{net::TcpListener, sync::mpsc};

    fn jpeg() -> String {
        sized(4, 2)
    }

    fn sized(width: u32, height: u32) -> String {
        picture(width, height, image::ImageFormat::Jpeg)
    }

    fn picture(width: u32, height: u32, format: image::ImageFormat) -> String {
        let mut bytes = Vec::new();
        image::RgbImage::new(width, height)
            .write_to(&mut std::io::Cursor::new(&mut bytes), format)
            .unwrap();
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn frame(id: i64, data: &str) -> String {
        serde_json::json!({
            "method": "Page.screencastFrame",
            "params": {
                "data": data,
                "sessionId": id,
                "metadata": {"deviceWidth": 2.0, "deviceHeight": 1.0, "pageScaleFactor": 1},
            },
        })
        .to_string()
    }

    fn pointer(x: f32) -> Pointer {
        Pointer {
            x,
            y: 10.,
            button: Button::Left,
            buttons: Button::Left.bit(),
            clicks: 1,
            modifiers: 0,
        }
    }

    fn wheel(x: f32, dy: f32) -> Input {
        Input::Wheel {
            x,
            y: 10.,
            dx: 0.,
            dy,
            modifiers: 0,
        }
    }

    fn key(kind: KeyKind) -> Input {
        Input::Key(Key {
            kind,
            key: "a".into(),
            code: "KeyA",
            virtual_key: 65,
            text: (kind == KeyKind::Down).then(|| "a".into()),
            modifiers: 0,
            repeat: false,
            commands: &[],
        })
    }

    #[test]
    fn only_the_named_chrome_is_watched_on_its_port() {
        let version: Value = serde_json::from_str(
            r#"{"webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/browser/NEW"}"#,
        )
        .unwrap();
        assert_eq!(browser_in(&version).as_deref(), Some("NEW"));
        assert_eq!(browser_in(&serde_json::json!({})), None);
        // A Chrome at a port that tells what it was asked. Its answers to
        // `/json/version` give the ids in turn, then the last one again. It
        // stops when dropped.
        struct Served {
            port: u16,
            stop: Arc<AtomicBool>,
            thread: Option<thread::JoinHandle<()>>,
        }
        impl Drop for Served {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::Relaxed);
                // Wake the accept loop to see it.
                let _ = std::net::TcpStream::connect(("127.0.0.1", self.port));
                if let Some(thread) = self.thread.take() {
                    let _ = thread.join();
                }
            }
        }
        let serve = |ids: &'static [&'static str]| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let (seen, requests) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let stopped = stop.clone();
            let thread = thread::spawn(move || {
                let mut versions = 0;
                for mut stream in listener.incoming().flatten() {
                    if stopped.load(Ordering::Relaxed) {
                        break;
                    }
                    // A client that sends nothing cannot hold the loop.
                    let _ = stream.set_read_timeout(Some(RETRY));
                    let mut head = [0; 32];
                    let mut peeked = 0;
                    // A request cut short is classed by what came.
                    let until = Instant::now() + RETRY;
                    while peeked < head.len() && Instant::now() < until {
                        match stream.peek(&mut head) {
                            Ok(0) | Err(_) => break,
                            Ok(read) if read == peeked => thread::sleep(Duration::from_millis(1)),
                            Ok(read) => peeked = read,
                        }
                    }
                    let head = String::from_utf8_lossy(&head[..peeked]).into_owned();
                    let body = if head.starts_with("GET /json/version ") {
                        let id = ids[versions.min(ids.len() - 1)];
                        versions += 1;
                        let _ = seen.send("version");
                        format!(
                            r#"{{"webSocketDebuggerUrl":"ws://127.0.0.1:{port}/devtools/browser/{id}"}}"#
                        )
                    } else if head.starts_with("GET /json/list ") {
                        let _ = seen.send("list");
                        r#"[{"id":"PAGE","type":"page"}]"#.to_owned()
                    } else if head.starts_with("GET /devtools/page/") {
                        let _ = seen.send("connect");
                        let seen = seen.clone();
                        let _ = stream.set_read_timeout(None);
                        thread::spawn(move || {
                            let Ok(mut socket) = tungstenite::accept(stream) else {
                                return;
                            };
                            while let Ok(message) = socket.read() {
                                if message
                                    .to_text()
                                    .unwrap_or("")
                                    .contains("Page.startScreencast")
                                {
                                    let _ = seen.send("screencast");
                                }
                            }
                        });
                        continue;
                    } else {
                        // Nothing a stream asks, such as the wake at drop.
                        continue;
                    };
                    let _ = stream.read(&mut [0; 1024]);
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                }
            });
            let served = Served {
                port,
                stop,
                thread: Some(thread),
            };
            (served, requests)
        };
        fn next(requests: &mpsc::Receiver<&'static str>) -> &'static str {
            requests.recv_timeout(RETRY * 3).unwrap()
        }
        fn several<const N: usize>(requests: &mpsc::Receiver<&'static str>) -> [&'static str; N] {
            std::array::from_fn(|_| next(requests))
        }
        // A stream of the page PAGE of the Chrome `id`, as the daemon's
        // `DevToolsActivePort` file names it.
        let watch = |port: u16, id: &'static str| {
            Stream::open_on(
                Source::Port {
                    port: Box::new(move || Some((port, Some(id.to_owned())))),
                    target: Box::new(|_| Some("PAGE".into())),
                },
                || {},
            )
        };
        // A Chrome that took the port answers with another id: the stream
        // opens no connection, and tries again later.
        let (served, requests) = serve(&["NEW"]);
        let _old = watch(served.port, "OLD");
        assert_eq!(several(&requests), ["version", "version"]);
        // The daemon's Chrome is watched once it still answers with its id
        // after the connection opens.
        let (served_new, requests) = serve(&["NEW"]);
        let _new = watch(served_new.port, "NEW");
        assert_eq!(several(&requests), ["version", "connect", "version"]);
        // The page's address is read again while it is watched, on its own
        // connection, so that can come before the screencast is heard;
        // nothing else can, and it is heard within a few seconds.
        let deadline = Instant::now() + RETRY * 3;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match requests.recv_timeout(left).unwrap() {
                "screencast" => break,
                seen => assert_eq!(seen, "list"),
            }
        }
        // Another Chrome took the port between the first answer and the
        // connection: nothing is sent on it, and the stream tries again.
        let (served_taken, requests) = serve(&["NEW", "OTHER"]);
        let _taken = watch(served_taken.port, "NEW");
        assert_eq!(
            several(&requests),
            ["version", "connect", "version", "version"]
        );
    }

    #[test]
    fn a_background_picture_recovers_after_refused_and_unreadable_captures() {
        let stream = Stream {
            shared: Arc::new(Shared::default()),
        };
        hide(&mut lock(&stream.shared));
        let mut inputs = Inputs::default();
        let mut capture = |reply: Value| {
            let mut shots = Shots {
                awaited: Some((1, Instant::now())),
            };
            receive(&reply.to_string(), &stream.shared, &mut inputs, &mut shots)
        };
        let refused = serde_json::json!({"id":1, "error":{"message":"No picture"}});
        assert_eq!(capture(refused.clone()), Received::Nothing);
        assert_eq!(
            capture(serde_json::json!({"id":1,"result":{"data":"?"}})),
            Received::Nothing
        );
        assert!(!stream.stale_picture());
        assert_eq!(capture(refused), Received::Stale);
        restart(&stream.shared);
        assert!(stream.stale_picture());
        hide(&mut lock(&stream.shared));
        assert_eq!(
            capture(serde_json::json!({"id":1,"result":{"data":jpeg()}})),
            Received::Shot
        );
        assert!(stream.take_frame().is_some());
        assert!(stream.still() && !stream.stale_picture());
    }

    #[test]
    fn a_page_keeps_its_size_and_scale_in_limited_frames_and_screenshots() {
        let stream = Stream {
            shared: Arc::new(Shared::default()),
        };
        let heard = |message: &str, awaited| {
            let mut shots = Shots { awaited };
            let heard = receive(message, &stream.shared, &mut Inputs::default(), &mut shots);
            if let Received::Frame(frame) = heard {
                frame.show(&stream.shared);
            }
            let taken = stream.take_frame().unwrap();
            (taken.page(), taken.scale)
        };
        let shot = serde_json::json!({"id": 1, "result": {"data": jpeg()}}).to_string();
        let awaited = Some((1, Instant::now()));
        // Hidden at first, a 2x page of 2x1 CSS pixels counts as 1x, and the
        // limit the view asks for waits for the live frame that tells.
        hide(&mut lock(&stream.shared));
        assert_eq!(heard(&shot, awaited), ((4., 2.), 1.));
        stream.limit((2, 1));
        assert_eq!(lock(&stream.shared).asked(), None);
        unhide(&mut lock(&stream.shared));
        assert_eq!(heard(&frame(1, &jpeg()), None), ((2., 1.), 2.));
        assert_eq!(lock(&stream.shared).asked(), Some((2, 1)));
        // Limited to half, then hidden, it stays the same page.
        assert_eq!(heard(&frame(2, &sized(2, 1)), None), ((2., 1.), 2.));
        hide(&mut lock(&stream.shared));
        assert_eq!(heard(&shot, awaited), ((2., 1.), 2.));
    }

    #[test]
    fn a_frame_decoded_too_late_is_never_drawn() {
        let stream = Stream {
            shared: Arc::new(Shared::default()),
        };
        let heard = |id, data: &str| {
            receive(
                &frame(id, data),
                &stream.shared,
                &mut Inputs::default(),
                &mut Shots::default(),
            )
        };
        let came = |id, data: &str| match heard(id, data) {
            Received::Frame(frame) => frame,
            other => panic!("{other:?}"),
        };
        let png = |id| came(id, &picture(4, 2, image::ImageFormat::Png));
        let drawn = || stream.take_frame().and_then(|frame| frame.id);
        let acks = || std::mem::take(&mut lock(&stream.shared).acks);
        lock(&stream.shared).png = true;
        assert!(png(1).show(&stream.shared));
        assert_eq!((drawn(), acks()), (Some(1), vec![1]));
        // A newer frame came while it was decoded, after input.
        let late = png(2);
        lock(&stream.shared).png = false;
        assert!(came(3, &jpeg()).show(&stream.shared));
        late.show(&stream.shared);
        assert_eq!((drawn(), acks()), (Some(3), vec![2, 3]));
        // The page was hidden, and shows again.
        lock(&stream.shared).png = true;
        let late = png(4);
        hide(&mut lock(&stream.shared));
        unhide(&mut lock(&stream.shared));
        late.show(&stream.shared);
        assert!(drawn().is_none() && stream.still());
        assert_eq!(acks(), [4]);
        // A JPEG that was still on its way is not drawn over the PNG.
        assert_eq!(heard(5, &jpeg()), Received::Nothing);
        assert_eq!((drawn(), acks()), (None, vec![5]));
        // Its connection ended: its number means nothing on the next.
        let late = png(6);
        restart(&stream.shared);
        assert!(!late.show(&stream.shared));
        assert_eq!((drawn(), acks()), (None, vec![]));
        assert_eq!(stream.state(), State::Connecting);
        // One that comes once JPEG is asked for is not even decoded.
        let png = picture(4, 2, image::ImageFormat::Png);
        assert_eq!(heard(7, &png), Received::Nothing);
        assert_eq!((drawn(), acks()), (None, vec![7]));
    }

    #[test]
    fn a_frame_that_came_while_the_page_was_hidden_is_not_drawn_once_it_shows() {
        let stream = Stream {
            shared: Arc::new(Shared::default()),
        };
        let came = |id| {
            let message = frame(id, &jpeg());
            let (mut inputs, mut shots) = (Inputs::default(), Shots::default());
            match receive(&message, &stream.shared, &mut inputs, &mut shots) {
                Received::Frame(frame) => frame,
                other => panic!("{other:?}"),
            }
        };
        let acks = || std::mem::take(&mut lock(&stream.shared).acks);
        hide(&mut lock(&stream.shared));
        let late = came(1);
        unhide(&mut lock(&stream.shared));
        late.show(&stream.shared);
        assert!(stream.take_frame().is_none() && stream.still());
        assert_eq!(acks(), [1]);
        // Chrome says that the page shows after each start too, which drops
        // no frame being decoded.
        let live = came(2);
        unhide(&mut lock(&stream.shared));
        live.show(&stream.shared);
        assert!(stream.take_frame().is_some() && !stream.still());
        assert_eq!(acks(), [2]);
    }

    #[test]
    fn a_page_rests_between_blinks_of_a_caret_and_moves_with_input_or_fast_frames() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let shared = Shared::default();
        let mut cast = Cast::new(1, None, start);
        let frame = |cast: &mut Cast, ms: u64| cast.came(ms as f64 / 1000., at(ms));
        let restart = |cast: &mut Cast| assert!(cast.restart(None, &shared, |_| Some(1)));
        // No rest before the first frame, nor sooner than 400 ms after it.
        cast.settle(at(900));
        assert!(!cast.rests);
        frame(&mut cast, 1000);
        cast.settle(at(1399));
        assert!(!cast.rests);
        cast.settle(at(1400));
        assert!(cast.outdated());
        restart(&mut cast);
        assert!(cast.png && !cast.outdated());
        // The frame the start brings comes just before a blink of the caret.
        for ms in [1450, 1500, 2000, 2500] {
            frame(&mut cast, ms);
            assert!(cast.rests, "{ms}");
        }
        // Only a move with no button held leaves it at rest.
        let mut bare = pointer(5.);
        bare.buttons = 0;
        cast.touched(&Input::Moved(bare), at(2600));
        assert!(cast.rests);
        cast.touched(&Input::Moved(pointer(5.)), at(2600));
        assert!(cast.outdated());
        restart(&mut cast);
        assert!(!cast.png);
        frame(&mut cast, 2650);
        cast.settle(at(3050));
        restart(&mut cast);
        // Frames that come fast end the rest without input.
        for ms in [3100, 3500, 3700] {
            assert!(cast.rests, "{ms}");
            frame(&mut cast, ms);
        }
        assert!(cast.outdated());
    }

    #[test]
    fn a_picture_older_than_the_first_after_a_start_ends_the_rest() {
        let shared = Shared::default();
        let now = Instant::now();
        // Whether the page still rests after the first two frames of a PNG
        // start, by Chrome's times of them.
        let rests = |first: f64, second: f64| {
            let mut cast = Cast::new(1, None, now);
            cast.came(20., now);
            cast.rests = true;
            assert!(cast.restart(None, &shared, |_| Some(2)));
            cast.came(first, now);
            cast.came(second, now);
            !cast.outdated()
        };
        // A caret blinks just after the start.
        assert!(rests(10., 10.05));
        // The page changed just after it, and the new picture came first.
        assert!(!rests(10.05, 10.));
        // Chrome does not say when it took the second.
        assert!(rests(10., 0.));
    }

    #[test]
    fn a_page_rests_a_second_after_the_last_key_though_its_caret_blinks() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let shared = Shared::default();
        let mut cast = Cast::new(1, None, start);
        let frame = |cast: &mut Cast, ms: u64| cast.came(ms as f64 / 1000., at(ms));
        let restart = |cast: &mut Cast| assert!(cast.restart(None, &shared, |_| Some(1)));
        frame(&mut cast, 0);
        cast.settle(at(400));
        restart(&mut cast);
        frame(&mut cast, 450);
        assert!(cast.png);
        // The first key ends the rest, and none begins between slow keys.
        for ms in [1000, 1500, 2000] {
            cast.settle(at(ms));
            assert_eq!(cast.rests, ms == 1000, "{ms}");
            cast.touched(&key(KeyKind::Down), at(ms));
            if cast.outdated() {
                restart(&mut cast);
            }
            frame(&mut cast, ms + 20);
        }
        // Nor for a second after the last, whose caret goes on blinking.
        frame(&mut cast, 2520);
        cast.settle(at(2999));
        assert!(!cast.png && !cast.outdated());
        cast.settle(at(3000));
        assert!(cast.outdated());
        restart(&mut cast);
        for ms in [3050, 3520, 4020] {
            frame(&mut cast, ms);
            cast.settle(at(ms));
            assert!(cast.png && !cast.outdated(), "{ms}");
        }
        // A wheel turn puts the rest off by 400 ms only.
        cast.touched(&wheel(5., 40.), at(5000));
        cast.settle(at(5399));
        assert!(!cast.rests);
        cast.settle(at(5400));
        assert!(cast.rests);
        // A click does not shorten the second after a text.
        cast.touched(&Input::Text("x".into()), at(6000));
        cast.touched(&Input::Pressed(pointer(5.)), at(6200));
        cast.settle(at(6999));
        assert!(!cast.rests);
        cast.settle(at(7000));
        assert!(cast.rests);
    }

    #[test]
    fn a_refused_png_is_followed_by_jpeg_and_the_first_input_after_a_rest_too() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sent, received) = mpsc::channel();
        // It takes one connection only, and refuses the first PNG as during a
        // navigation.
        thread::spawn(move || {
            let mut socket = tungstenite::accept(listener.accept().unwrap().0).unwrap();
            let mut frames = 0;
            let mut refused = false;
            while let Ok(Message::Text(text)) = socket.read() {
                let message: Value = serde_json::from_str(&text).unwrap();
                let method = message["method"].as_str().unwrap().to_owned();
                let format = message["params"]["format"].as_str().map(str::to_owned);
                if format.as_deref() == Some("png") && !std::mem::replace(&mut refused, true) {
                    let error = serde_json::json!({"code": -32000, "message": "Not attached"});
                    let answer = serde_json::json!({"id": message["id"], "error": error});
                    let _ = socket.send(Message::text(answer.to_string()));
                } else if let Some(format) = &format {
                    frames += 1;
                    let format = match format.as_str() {
                        "png" => image::ImageFormat::Png,
                        _ => image::ImageFormat::Jpeg,
                    };
                    let data = picture(4, 2, format);
                    let _ = socket.send(Message::text(frame(frames, &data)));
                }
                if method != "Page.screencastFrameAck" {
                    let _ = sent.send((method, format));
                }
            }
        });
        let stream = Stream::open_on(
            Source::Port {
                port: Box::new(move || Some((port, None))),
                target: Box::new(|_| Some("PAGE".into())),
            },
            || {},
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut heard = Vec::new();
        let mut typed = false;
        while heard
            .last()
            .is_none_or(|(method, _)| method != "Input.insertText")
        {
            assert!(Instant::now() < deadline, "{heard:?}");
            stream.take_frame();
            heard.extend(received.try_iter());
            let png = |(_, format): &&(String, Option<String>)| format.as_deref() == Some("png");
            if !typed && heard.iter().filter(png).count() == 2 {
                stream.send(Input::Text("x".into()));
                typed = true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let heard: Vec<_> = heard
            .iter()
            .map(|(method, format)| (method.as_str(), format.as_deref()))
            .collect();
        assert_eq!(
            heard,
            [
                ("Page.startScreencast", Some("jpeg")),
                ("Page.stopScreencast", None),
                ("Page.startScreencast", Some("png")),
                ("Page.stopScreencast", None),
                ("Page.startScreencast", Some("jpeg")),
                ("Page.stopScreencast", None),
                ("Page.startScreencast", Some("png")),
                ("Page.stopScreencast", None),
                ("Page.startScreencast", Some("jpeg")),
                ("Input.insertText", None),
            ]
        );
    }

    #[test]
    fn a_view_that_paints_again_ends_on_the_last_picture_of_a_page_at_rest() {
        const LAST: i64 = 6;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        // It sends as Chrome 159 does: no more than three frames before one
        // is acknowledged. It drops what the page draws meanwhile, or keeps
        // the newest for the next acknowledgement if asked to. The page
        // changes four times once it rests, all before an acknowledgement is
        // heard, as while the view does not paint. Before the rest, the
        // switch to PNG would bring the last picture anyway.
        thread::spawn(move || {
            let connection = listener.accept().unwrap().0;
            drop(listener);
            let mut socket = tungstenite::accept(connection).unwrap();
            let (mut picture_id, mut flying, mut kept) = (0, Vec::<i64>::new(), None);
            while let Ok(Message::Text(text)) = socket.read() {
                let message: Value = serde_json::from_str(&text).unwrap();
                let params = &message["params"];
                let mut format = image::ImageFormat::Png;
                let drawn = match message["method"].as_str().unwrap() {
                    "Page.startScreencast" => {
                        (flying, kept) = (Vec::new(), None);
                        if params["format"] == "jpeg" {
                            format = image::ImageFormat::Jpeg;
                            1
                        } else {
                            5
                        }
                    }
                    "Page.screencastFrameAck" => {
                        flying.retain(|id| params["sessionId"] != *id);
                        0
                    }
                    _ => 0,
                };
                let mut due: Vec<i64> = kept.take_if(|_| flying.len() < 3).into_iter().collect();
                for _ in 0..drawn {
                    picture_id += 1;
                    if flying.len() + due.len() < 3 {
                        due.push(picture_id);
                    } else if params["sendLastFrame"] == true {
                        kept = Some(picture_id);
                    }
                }
                for id in due {
                    flying.push(id);
                    let sent = frame(id, &picture(4, 2, format));
                    let mut sent: Value = serde_json::from_str(&sent).unwrap();
                    // A second apart by Chrome's clock: motion would end the
                    // rest, and the switches bring the last picture too.
                    sent["params"]["metadata"]["timestamp"] = id.into();
                    let _ = socket.send(Message::text(sent.to_string()));
                }
            }
        });
        let (wake, woken) = mpsc::channel();
        let stream = Stream::open_on(
            Source::Port {
                port: Box::new(move || Some((port, None))),
                target: Box::new(|_| Some("PAGE".into())),
            },
            move || {
                let _ = wake.send(());
            },
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut shown = None;
        while shown != Some(LAST) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(woken.recv_timeout(left).is_ok(), "stays on {shown:?}");
            shown = stream.take_frame().and_then(|frame| frame.id).or(shown);
        }
    }

    /// A page of its own that answers those starts of the screencast, counted
    /// from 1, that `answers` says, and draws once more when told to. With it
    /// the text it is given.
    fn page_answering(
        answers: impl Fn(i64) -> bool + Send + 'static,
    ) -> (Stream, mpsc::Receiver<String>, Arc<AtomicBool>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (typed, received) = mpsc::channel();
        let draw = Arc::new(AtomicBool::new(false));
        let drawing = draw.clone();
        thread::spawn(move || {
            let mut socket = tungstenite::accept(listener.accept().unwrap().0).unwrap();
            let wait = Some(Duration::from_millis(20));
            socket.get_ref().set_read_timeout(wait).unwrap();
            let (mut starts, mut format) = (0, image::ImageFormat::Jpeg);
            loop {
                let drawn = match socket.read() {
                    Ok(Message::Text(text)) => {
                        let message: Value = serde_json::from_str(&text).unwrap();
                        let params = &message["params"];
                        match message["method"].as_str().unwrap() {
                            "Page.startScreencast" => {
                                format = match params["format"].as_str() {
                                    Some("png") => image::ImageFormat::Png,
                                    _ => image::ImageFormat::Jpeg,
                                };
                                starts += 1;
                                answers(starts)
                            }
                            "Input.insertText" => {
                                let _ = typed.send(params["text"].as_str().unwrap().to_owned());
                                false
                            }
                            _ => false,
                        }
                    }
                    Ok(_) => false,
                    Err(tungstenite::Error::Io(error))
                        if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                    {
                        drawing.swap(false, Ordering::Relaxed)
                    }
                    Err(_) => return,
                };
                if drawn {
                    let sent = frame(starts, &picture(4, 2, format));
                    let _ = socket.send(Message::text(sent));
                }
            }
        });
        let stream = Stream::open_on(
            Source::Port {
                port: Box::new(move || Some((port, None))),
                target: Box::new(|_| Some("PAGE".into())),
            },
            || {},
        );
        (stream, received, draw)
    }

    /// Draw each of `streams`, as a view that paints does, until all of them
    /// say that their picture may be old, or none does.
    fn until_stale<const N: usize>(streams: [&Stream; N], stale: bool) {
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let said = streams.map(|stream| {
                stream.take_frame();
                stream.stale_picture()
            });
            if said == [stale; N] {
                return;
            }
            assert!(Instant::now() < deadline, "wanted {stale}, said {said:?}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// A start brings a picture even of a page that stands still. When none
    /// comes, the view has an old one or none at all: it says so, and what the
    /// person does to a page they don't see as it is goes nowhere, until a
    /// picture comes.
    #[test]
    fn a_page_that_answers_a_start_with_no_picture_takes_no_input_until_one_comes() {
        // Silent from the first start on, and from the one after a picture.
        let pages = [0, 1].map(|answered| page_answering(move |start| start <= answered));
        let streams = pages.each_ref().map(|(stream, ..)| stream);
        until_stale(streams, true);
        for (stream, _, draw) in &pages {
            stream.send(Input::Text("unseen".into()));
            draw.store(true, Ordering::Relaxed);
        }
        until_stale(streams, false);
        for (stream, received, _) in &pages {
            stream.send(Input::Text("seen".into()));
            let typed = received.recv_timeout(Duration::from_secs(5));
            assert_eq!(typed.as_deref(), Ok("seen"));
        }
    }

    /// A page that can be drawn again but stands still sends nothing by itself,
    /// and takes no input that would start the screencast. It comes back all
    /// the same, with nobody doing anything.
    #[test]
    fn a_silent_page_that_stands_still_comes_back_by_itself() {
        // Nothing for the first start or the one after it.
        let (stream, ..) = page_answering(|start| start > 2);
        until_stale([&stream], true);
        until_stale([&stream], false);
    }

    #[test]
    fn a_hidden_page_takes_no_input_until_a_live_frame_is_drawn() {
        let stream = Stream {
            shared: Arc::new(Shared::default()),
        };
        let mut inputs = Inputs::default();
        let shown = |visible: bool| {
            serde_json::json!({
                "method": "Page.screencastVisibilityChanged",
                "params": {"visible": visible},
            })
            .to_string()
        };
        assert_eq!(
            receive(
                &shown(false),
                &stream.shared,
                &mut inputs,
                &mut Shots::default()
            ),
            Received::Shown(false)
        );
        // A live frame not drawn yet is not drawn once the page is hidden,
        // nor one that comes after.
        lock(&stream.shared).frame = decode(Some(6), &jpeg(), &Value::Null);
        hide(&mut lock(&stream.shared));
        assert!(stream.take_frame().is_none());
        let show = |id, inputs: &mut Inputs| {
            let message = frame(id, &jpeg());
            match receive(&message, &stream.shared, inputs, &mut Shots::default()) {
                Received::Frame(frame) => frame.show(&stream.shared),
                other => panic!("{other:?}"),
            }
        };
        assert!(!show(8, &mut inputs));
        assert!(stream.take_frame().is_none());
        stream.send(Input::Text("x".into()));
        assert!(stream.still() && lock(&stream.shared).input.is_empty());
        // Reconnecting, or a screenshot drawn, leaves it view-only.
        restart(&stream.shared);
        lock(&stream.shared).frame = decode(None, &jpeg(), &Value::Null);
        assert!(stream.take_frame().is_some() && stream.still());
        assert_eq!(
            receive(
                &shown(true),
                &stream.shared,
                &mut inputs,
                &mut Shots::default()
            ),
            Received::Shown(true)
        );
        unhide(&mut lock(&stream.shared));
        lock(&stream.shared).frame = decode(Some(7), &jpeg(), &Value::Null);
        assert!(stream.take_frame().is_some() && !stream.still());
        stream.send(Input::Text("x".into()));
        assert_eq!(lock(&stream.shared).input.len(), 1);
        // A new connection's live frame is drawn, though the last one's page
        // was hidden when it ended.
        hide(&mut lock(&stream.shared));
        restart(&stream.shared);
        assert!(show(9, &mut inputs));
        assert!(stream.take_frame().is_some() && !stream.still());
        // A picture that may be old says so on, whatever hides its page.
        lock(&stream.shared).silent = true;
        hide(&mut lock(&stream.shared));
        assert!(stream.stale_picture() && !stream.silent());
    }

    #[test]
    fn wheel_turns_go_on_before_chrome_answers_and_then_join() {
        let (mut waiting, mut inputs) = (VecDeque::new(), Inputs::default());
        let now = Instant::now();
        let mut turn = |inputs: &mut Inputs, id: u64, dy: f32, now: Instant| {
            push(&mut waiting, wheel(5., dy));
            let (moving, wheeling) = inputs.in_flight(now);
            let sent = next(&mut waiting, moving, wheeling);
            if sent.is_some() {
                inputs.sent(id, Some(Pending::Wheel), now);
            }
            sent
        };
        for id in 0..TURNS as u64 {
            assert_eq!(turn(&mut inputs, id, 1., now), Some(wheel(5., 1.)));
        }
        // As many as may wait for an answer: the next ones become one turn,
        // which goes with any answer.
        assert_eq!(turn(&mut inputs, 10, 2., now), None);
        assert_eq!(turn(&mut inputs, 10, 3., now), None);
        assert!(inputs.answered(2));
        assert_eq!(turn(&mut inputs, 10, 4., now), Some(wheel(5., 9.)));
        assert_eq!(turn(&mut inputs, 11, 5., now), None);
        // Answers that never come hold nothing back for longer than `ANSWER`.
        assert_eq!(
            turn(&mut inputs, 11, 6., now + ANSWER),
            Some(wheel(5., 11.))
        );
    }

    #[test]
    fn a_swipe_of_turns_under_way_together_is_ended_once() {
        let (mut inputs, start) = (Inputs::default(), Instant::now());
        let at = |ms| start + Duration::from_millis(ms);
        let turn = |inputs: &mut Inputs, id| inputs.sent(id, Some(Pending::Wheel), start);
        // Turns one after another leave no scroll open.
        for id in 0..3 {
            turn(&mut inputs, id);
            assert!(inputs.answered(id));
            assert!(!inputs.ended(false, at(0)) && !inputs.ended(false, at(500)));
        }
        turn(&mut inputs, 3);
        turn(&mut inputs, 4);
        assert!(inputs.answered(3));
        assert!(!inputs.ended(false, at(500)), "one is still under way");
        assert!(inputs.answered(4));
        assert!(!inputs.ended(false, at(1000)));
        assert_eq!(inputs.wait(at(1020)), Duration::from_millis(30));
        // The swipe goes on: the time starts anew.
        assert!(!inputs.ended(true, at(1040)));
        assert!(!inputs.ended(false, at(1060)) && !inputs.ended(false, at(1109)));
        assert!(inputs.ended(false, at(1110)));
        // The turn that ends it needs no other.
        turn(&mut inputs, 5);
        assert!(inputs.answered(5));
        assert!(!inputs.ended(false, at(2000)) && !inputs.ended(false, at(3000)));
        assert_eq!(inputs.wait(at(3000)), IDLE);
    }

    #[test]
    fn a_ring_ends_a_read_and_a_message_half_read_goes_on() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let mut page = listener.accept().unwrap().0;
        let (bell, heard) = UnixStream::pair().unwrap();
        let shared = Shared {
            bell: Some(bell),
            ..Shared::default()
        };
        let line = Line {
            stream,
            bell: Some(heard),
            wait: RETRY * 10,
        };
        let role = tungstenite::protocol::Role::Client;
        let mut socket = WebSocket::from_raw_socket(line, role, None);
        let start = Instant::now();
        let mut ended = || {
            matches!(socket.read(), Err(tungstenite::Error::Io(error))
                if error.kind() == ErrorKind::WouldBlock)
        };
        page.write_all(b"\x81\x04pa").unwrap();
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(IDLE);
                shared.ring();
            });
            assert!(ended());
        });
        // Rung between the client's look and its read.
        shared.ring();
        assert!(ended());
        page.write_all(b"ge").unwrap();
        assert_eq!(socket.read().unwrap(), Message::text("page"));
        assert!(start.elapsed() < RETRY * 10);
    }

    #[test]
    fn one_turn_without_distance_follows_a_swipe_of_turns_under_way_together() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sent, turns) = mpsc::channel();
        let server = thread::spawn(move || {
            let mut socket = tungstenite::accept(listener.accept().unwrap().0).unwrap();
            // No target list, and no wait for one.
            thread::spawn(move || listener.incoming().for_each(drop));
            let live = Message::text(frame(1, &jpeg()));
            socket.send(live).unwrap();
            let mut held = Vec::new();
            while let Ok(message) = socket.read() {
                let Message::Text(text) = message else { break };
                let message: Value = serde_json::from_str(&text).unwrap();
                if message["params"]["type"] != "mouseWheel" {
                    continue;
                }
                let down = message["params"]["deltaY"].as_f64().unwrap();
                held.push(message["id"].clone());
                // The turn of 2 px is answered only with the one after it.
                if down != 2. {
                    for id in held.drain(..) {
                        let answer = serde_json::json!({"id": id, "result": {}});
                        socket.send(Message::text(answer.to_string())).unwrap();
                    }
                }
                sent.send(down).unwrap();
            }
        });
        let stream = Stream::open_on(
            Source::Port {
                port: Box::new(move || Some((port, None))),
                target: Box::new(|_| Some("PAGE".into())),
            },
            || {},
        );
        let next = || turns.recv_timeout(Duration::from_secs(10)).unwrap();
        let nothing = || turns.recv_timeout(SWIPE * 6).is_err();
        let deadline = Instant::now() + Duration::from_secs(10);
        while stream.take_frame().is_none() {
            assert!(Instant::now() < deadline, "the page never delivered");
            thread::sleep(Duration::from_millis(5));
        }
        stream.send(wheel(5., 1.));
        assert_eq!(next(), 1.);
        assert!(nothing(), "a turn answered alone ends its own scroll");
        stream.send(wheel(5., 2.));
        assert_eq!(next(), 2.);
        stream.send(wheel(5., 3.));
        assert_eq!((next(), next()), (3., 0.));
        assert!(nothing());
        drop(stream);
        server.join().unwrap();
    }

    #[test]
    fn only_a_page_id_reaches_the_address() {
        assert!(page_id("429D38A9FA3BEDB8E4D6258FAD43F481"));
        for target in ["", "../json/version", "PAGE?x=1", "PAGE/../x"] {
            assert!(!page_id(target), "{target}");
        }
    }

    #[test]
    // tungstenite's handshake callback returns its HTTP response as the error.
    #[allow(clippy::result_large_err)]
    fn the_client_only_screencasts_and_sends_input() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sent, received) = mpsc::channel();
        let (acked, first_ack) = mpsc::channel();
        let (inserted, text_arrived) = mpsc::channel();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut path = String::new();
            let mut socket = tungstenite::accept_hdr(
                stream,
                |request: &tungstenite::handshake::server::Request, response| {
                    path = request.uri().to_string();
                    Ok(response)
                },
            )
            .unwrap();
            // Answer the target list as Chrome does, keeping the connection open.
            thread::spawn(move || {
                let mut open = Vec::new();
                for mut stream in listener.incoming().flatten() {
                    let mut request = [0; 1024];
                    let _ = stream.read(&mut request);
                    let body = r#"[{"id":"PAGE","url":"https://example.com/","title":"Example"}]"#;
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    open.push(stream);
                }
            });
            let data = jpeg();
            for id in 1..=3 {
                socket.send(Message::text(frame(id, &data))).unwrap();
            }
            let mut messages = Vec::new();
            let mut refused = false;
            while let Ok(message) = socket.read() {
                match message {
                    Message::Text(text) => {
                        let message: Value = serde_json::from_str(&text).unwrap();
                        if message["method"] == "Page.screencastFrameAck" {
                            let _ = acked.send(());
                        }
                        // Answer input as Chrome does, refusing the first.
                        if message["method"]
                            .as_str()
                            .is_some_and(|method| method.starts_with("Input."))
                        {
                            let answer = if std::mem::replace(&mut refused, true) {
                                serde_json::json!({"id": message["id"], "result": {}})
                            } else {
                                serde_json::json!({"id": message["id"], "error": {"code": -32602, "message": "Invalid parameters"}})
                            };
                            let _ = socket.send(Message::text(answer.to_string()));
                            if message["method"] == "Input.insertText" {
                                let _ = inserted.send(());
                            }
                        }
                        messages.push(message);
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            sent.send((path, messages)).unwrap();
        });

        let stream = Stream::open_on(
            Source::Port {
                port: Box::new(move || Some((port, None))),
                target: Box::new(|_| Some("PAGE".into())),
            },
            || {},
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut drawn = false;
        while !drawn || stream.page().0.is_none() {
            assert!(Instant::now() < deadline, "the page never delivered");
            drawn |= stream.take_frame().is_some();
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            stream.page(),
            (Some("https://example.com/".into()), Some("Example".into()))
        );
        // Stop only once the page has heard an acknowledgement.
        first_ack
            .recv_timeout(Duration::from_secs(10))
            .expect("the client acknowledged a frame");
        // The person's input, the first refused: the rest still arrives on
        // the same connection.
        for input in [
            Input::Moved(pointer(5.)),
            Input::Pressed(pointer(5.)),
            Input::Released(pointer(5.)),
            wheel(5., 40.),
            key(KeyKind::Down),
            key(KeyKind::Up),
            Input::Text("é".into()),
        ] {
            stream.send(input);
        }
        text_arrived
            .recv_timeout(Duration::from_secs(10))
            .expect("the input arrived");
        drop(stream);
        let (path, messages) = received.recv_timeout(Duration::from_secs(10)).unwrap();
        server.join().unwrap();

        assert_eq!(path, "/devtools/page/PAGE");
        let methods: Vec<&str> = messages
            .iter()
            .map(|message| message["method"].as_str().unwrap())
            .collect();
        assert_eq!(methods.first(), Some(&"Page.startScreencast"));
        assert_eq!(methods.last(), Some(&"Page.stopScreencast"));
        for method in &methods {
            assert!(
                [
                    "Page.startScreencast",
                    "Page.screencastFrameAck",
                    "Page.stopScreencast",
                    "Input.dispatchMouseEvent",
                    "Input.dispatchKeyEvent",
                    "Input.insertText",
                ]
                .contains(method),
                "{method}"
            );
        }
        let input: Vec<(&str, &str)> = messages
            .iter()
            .filter(|message| message["method"].as_str().unwrap().starts_with("Input."))
            .map(|message| {
                let params = &message["params"];
                let kind = params["type"].as_str().or(params["text"].as_str()).unwrap();
                (message["method"].as_str().unwrap(), kind)
            })
            .collect();
        assert_eq!(
            input,
            [
                ("Input.dispatchMouseEvent", "mouseMoved"),
                ("Input.dispatchMouseEvent", "mousePressed"),
                ("Input.dispatchMouseEvent", "mouseReleased"),
                ("Input.dispatchMouseEvent", "mouseWheel"),
                ("Input.dispatchKeyEvent", "keyDown"),
                ("Input.dispatchKeyEvent", "keyUp"),
                ("Input.insertText", "é"),
            ]
        );
    }
}
