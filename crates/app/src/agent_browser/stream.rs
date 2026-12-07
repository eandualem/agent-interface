//! A screencast of an agent's page, read from its Chrome, and the person's
//! input to it.
//!
//! The client connects to the page's DevTools endpoint on `127.0.0.1`, at the
//! port the agent's Chrome wrote in its own `DevToolsActivePort` file, and
//! asks it to screencast. For a browser Agent Backbone runs, it connects to
//! the browser endpoint Backbone gives the owner instead and reaches the page
//! through it ([`endpoint`]): `Target.getTargets` lists the pages,
//! `Target.attachToTarget` attaches to one, and `Target.getTargetInfo` reads
//! its address and title. Chrome keeps a few frames in flight and sends more
//! only after the client acknowledges them. The client acknowledges frames
//! only when the view takes one to draw, then also those a newer frame
//! replaced, so a view that is not painting pauses Chrome after a few frames
//! instead of decoding a full-rate stream. A frame that cannot be decoded is
//! acknowledged at once. Frames come at the page's own pixel
//! size, with its size in CSS pixels, and are decoded on the client's own
//! thread into one slot that the newest frame replaces, so nothing queues.
//! To the page, the client sends six methods only: `Page.startScreencast`,
//! `Page.screencastFrameAck` and `Page.stopScreencast`, and for what the
//! person does in the view, `Input.dispatchMouseEvent`,
//! `Input.dispatchKeyEvent` and `Input.insertText`. No script or emulation
//! reaches the page. Input goes on the same connection, so it never waits
//! behind the agent's commands. At most one mouse move and one wheel turn
//! wait for Chrome's answer: newer ones join the one waiting, also when moves
//! and turns interleave, so a fast trackpad never builds a backlog. Otherwise
//! the page's address and title are read from Chrome's target list. After some
//! navigations Chrome sends no frame of the new page until it changes again,
//! so when the address changes the client restarts the screencast once, which
//! sends the page as it is. Dropping the [`Stream`] stops the screencast.

use std::{
    collections::{HashSet, VecDeque},
    io::{ErrorKind, Read, Write},
    net::{SocketAddr, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use base64::Engine as _;
use gpui::RenderImage;
use serde_json::Value;
use tungstenite::{Message, WebSocket};

mod endpoint;

/// Whether `endpoint` is a browser endpoint a stream can watch: one on this
/// machine's loopback, `ws://127.0.0.1:<port>/devtools/browser/<token>`.
/// Whatever opens a view by it asks this, so no view is opened on an
/// endpoint its stream refuses.
pub fn watchable(endpoint: &str) -> bool {
    endpoint::parse(endpoint).is_some()
}

/// JPEG quality of the frames, agent-browser's own default.
const QUALITY: u32 = 80;
/// How long a read waits before the client checks for an acknowledgement
/// to send or a request to stop. Short, so the next frame is asked for soon
/// after the view draws one.
const POLL: Duration = Duration::from_millis(5);
/// How long a read waits while no frame waits to be drawn or acknowledged.
const IDLE: Duration = Duration::from_millis(100);
/// How long a read waits while the view has the keyboard but no input has
/// come lately: short enough that the first key after a pause leaves soon,
/// long enough that a view left focused does not wake the client 200 times a
/// second.
const FOCUSED: Duration = Duration::from_millis(20);
/// How long a waiting frame keeps reads short. A view that has not taken it
/// by then is not painting, so the client looks less often.
const EAGER: Duration = Duration::from_secs(1);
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
/// turn and one of its kind waits for Chrome's answer, so what follows it
/// waits too and nothing is reordered.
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
}

/// One decoded frame, ready to draw.
#[derive(Clone)]
pub struct Frame {
    /// What acknowledges it.
    id: i64,
    pub image: Arc<RenderImage>,
    /// The page's size in CSS pixels, which the frame shows.
    pub width: f32,
    pub height: f32,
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
    /// Whether the view took a frame since the client last looked.
    taken: bool,
    address: Option<String>,
    title: Option<String>,
    /// The person's input waiting to be sent, oldest first.
    input: VecDeque<Input>,
    /// When the view last gave input.
    input_at: Option<Instant>,
}

#[derive(Default)]
struct Shared {
    latest: Mutex<Latest>,
    stop: AtomicBool,
    /// Whether the view has the keyboard, so input may come at any moment.
    focused: AtomicBool,
    /// Whether the pointer is over the page in the view, so a click may.
    hovered: AtomicBool,
}

/// Every message the client sends.
enum Outgoing {
    Start,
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
            Self::Start => (
                "Page.startScreencast",
                serde_json::json!({"format": "jpeg", "quality": QUALITY, "everyNthFrame": 1}),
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
    pub fn open(daemon: u32, target: String, wake: impl Fn() + Send + 'static) -> Self {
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

    /// Watch a browser Agent Backbone runs, through the browser endpoint
    /// `endpoint` it gives the owner, `ws://127.0.0.1:<port>/devtools/browser/<token>`:
    /// its page `target`, else its first page when there is none or the
    /// browser no longer lists it, found again before each connection.
    /// Backbone's endpoint serves no `/json/*` listing and no page endpoint,
    /// so the page is found and attached to over the browser's own
    /// connection, and every message to it goes in that attachment's session.
    pub fn open_endpoint(
        endpoint: String,
        target: Option<String>,
        wake: impl Fn() + Send + 'static,
    ) -> Self {
        Self::open_on(Source::Endpoint { endpoint, target }, wake)
    }

    /// Watch the page `source` leads to, found again before each connection.
    fn open_on(source: Source, wake: impl Fn() + Send + 'static) -> Self {
        let shared = Arc::new(Shared::default());
        let worker = shared.clone();
        let started = thread::Builder::new()
            .name("agent-browser-stream".into())
            .spawn(move || run(&source, &worker, &wake));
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
        latest.acks.push(frame.id);
        latest.taken = true;
        Some(frame)
    }

    /// Send the person's `input` to the page, after what came before it.
    pub fn send(&self, input: Input) {
        let mut latest = self.latest();
        push(&mut latest.input, input);
        latest.input_at = Some(Instant::now());
    }

    /// Whether the view has the keyboard, so the client looks for input
    /// often.
    pub fn set_focused(&self, focused: bool) {
        self.shared.focused.store(focused, Ordering::Relaxed);
    }

    /// Whether the pointer is over the page in the view, so the client
    /// looks for input often.
    pub fn set_hovered(&self, hovered: bool) {
        self.shared.hovered.store(hovered, Ordering::Relaxed);
    }

    fn latest(&self) -> std::sync::MutexGuard<'_, Latest> {
        lock(&self.shared)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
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
    /// The browser endpoint Agent Backbone gives the owner, and the page to
    /// watch when it names one.
    Endpoint {
        endpoint: String,
        target: Option<String>,
    },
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
    socket: WebSocket<TcpStream>,
    over: Over,
    target: String,
}

impl Source {
    fn connect(&self) -> Option<Connected> {
        match self {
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
            Self::Endpoint { endpoint, target } => endpoint::attach(endpoint, target.as_deref()),
        }
    }
}

fn run(source: &Source, shared: &Shared, wake: &dyn Fn()) {
    while !shared.stop.load(Ordering::Relaxed) {
        if let Some(Connected {
            mut socket,
            over,
            target,
        }) = source.connect()
        {
            restart(shared);
            wake();
            let ended = watch(&mut socket, &over, &target, shared, wake);
            let _ = socket.close(None);
            let _ = socket.flush();
            // The page is there: connect again at once, and the view keeps
            // its picture unless that fails.
            if ended == Ended::RestartRefused {
                continue;
            }
        }
        if shared.stop.load(Ordering::Relaxed) {
            return;
        }
        reset(&mut lock(shared), State::Unreachable);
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
/// mouse release.
fn restart(shared: &Shared) {
    let mut latest = lock(shared);
    latest.frame = None;
    reset(&mut latest, State::Connecting);
}

/// Leave a connection in `state`: nothing it left is acknowledged, and
/// input given before is not sent, except a mouse release.
fn reset(latest: &mut Latest, state: State) {
    latest.state = state;
    latest.acks.clear();
    latest.replaced.clear();
    forget_input(&mut latest.input);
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

fn connect(port: u16, target: &str) -> Option<WebSocket<TcpStream>> {
    if !page_id(target) {
        return None;
    }
    let stream = local(port)?;
    stream.set_nodelay(true).ok()?;
    let url = format!("ws://127.0.0.1:{port}/devtools/page/{target}");
    let (socket, _) = tungstenite::client(url, stream).ok()?;
    socket.get_ref().set_read_timeout(Some(IDLE)).ok()?;
    Some(socket)
}

/// How watching a page over one connection ended.
#[derive(Debug, PartialEq, Eq)]
enum Ended {
    /// Chrome refused the client's own restart, as during a change of
    /// renderer.
    RestartRefused,
    /// The view went, or the page refused or closed the connection.
    Lost,
}

fn watch(
    socket: &mut WebSocket<TcpStream>,
    over: &Over,
    target: &str,
    shared: &Shared,
    wake: &dyn Fn(),
) -> Ended {
    let session = match over {
        Over::Page { .. } => None,
        Over::Browser { session } => Some(session.as_str()),
    };
    let mut sent = 0;
    let mut send = |socket: &mut WebSocket<TcpStream>, message: Outgoing| {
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
    if shared.stop.load(Ordering::Relaxed) || send(socket, Outgoing::Start).is_none() {
        return Ended::Lost;
    }
    let mut inputs = Inputs::default();
    let mut timeout = IDLE;
    let mut listed: Option<Instant> = None;
    let mut waiting_since: Option<Instant> = None;
    let mut refresh = Refresh::default();
    // Whether a restart was sent and no frame has come since.
    let mut restarting = false;
    loop {
        if shared.stop.load(Ordering::Relaxed) {
            send(socket, Outgoing::Stop);
            return Ended::Lost;
        }
        if refresh.due(Instant::now()) {
            if send(socket, Outgoing::Stop).is_none() || send(socket, Outgoing::Start).is_none() {
                return Ended::Lost;
            }
            restarting = true;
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
        let (acks, waiting, taken, input_at) = {
            let mut latest = lock(shared);
            (
                std::mem::take(&mut latest.acks),
                latest.frame.is_some(),
                std::mem::take(&mut latest.taken),
                latest.input_at,
            )
        };
        let wanted = read_wait(
            eager(&mut waiting_since, waiting, taken, Instant::now()),
            input_at.is_some_and(|at| at.elapsed() < EAGER) || inputs.waiting(),
            shared.focused.load(Ordering::Relaxed) || shared.hovered.load(Ordering::Relaxed),
        );
        if wanted != timeout {
            if socket.get_ref().set_read_timeout(Some(wanted)).is_err() {
                return Ended::Lost;
            }
            timeout = wanted;
        }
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
                Input::Wheel { .. } => Some(Pending::Wheel),
                _ => None,
            };
            let Some(id) = send(socket, Outgoing::Input(input.clone())) else {
                // A release that could not be sent waits for the next
                // connection, which keeps it.
                if matches!(input, Input::Released(_)) {
                    lock(shared).input.push_front(input);
                }
                return Ended::Lost;
            };
            inputs.sent(id, kind, now);
        }
        match socket.read() {
            Ok(Message::Text(text)) => match endpoint::route(&text, session, target, listing) {
                endpoint::Routed::Page => match receive(&text, shared, &mut inputs) {
                    Received::Changed => {
                        restarting = false;
                        wake();
                    }
                    Received::Nothing => {}
                    Received::Refused if restarting => return Ended::RestartRefused,
                    Received::Refused => return Ended::Lost,
                },
                endpoint::Routed::Listed(address, title) => {
                    listing = None;
                    show_page(address, title, &mut refresh, shared, wake);
                }
                endpoint::Routed::Detached => return Ended::Lost,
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
    wake: &dyn Fn(),
) {
    refresh.listed(address.as_deref(), Instant::now());
    let mut latest = lock(shared);
    if (&latest.address, &latest.title) != (&address, &title) {
        (latest.address, latest.title) = (address, title);
        drop(latest);
        wake();
    }
}

/// How long a read waits: `POLL` while a frame waits to be acknowledged or
/// input came within `EAGER` or waits for Chrome's answer, `FOCUSED` while
/// the view only has the keyboard or the pointer over the page, else `IDLE`.
fn read_wait(frames: bool, input: bool, focused: bool) -> Duration {
    if frames || input {
        POLL
    } else if focused {
        FOCUSED
    } else {
        IDLE
    }
}

/// Input given before a new connection is not sent on it, except a mouse
/// release: the page keeps a button pressed across the client's connections
/// until it hears one.
fn forget_input(waiting: &mut VecDeque<Input>) {
    waiting.retain(|input| matches!(input, Input::Released(_)));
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

/// Whether reads should be short: while a frame has waited for the view less
/// than `EAGER`, so its acknowledgement leaves soon after it is drawn. A view
/// that takes a frame is painting, so the wait starts again even when a newer
/// frame already waits.
fn eager(since: &mut Option<Instant>, waiting: bool, taken: bool, now: Instant) -> bool {
    if taken || !waiting {
        *since = None;
    }
    waiting && now.duration_since(*since.get_or_insert(now)) < EAGER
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
    /// The mouse move and wheel turn sent last, until answered or `ANSWER`
    /// has passed.
    moving: Option<(u64, Instant)>,
    wheeling: Option<(u64, Instant)>,
    /// Whether a refused input has been logged.
    refused: bool,
}

impl Inputs {
    fn sent(&mut self, id: u64, kind: Option<Pending>, now: Instant) {
        self.unanswered.insert(id);
        match kind {
            Some(Pending::Move) => self.moving = Some((id, now)),
            Some(Pending::Wheel) => self.wheeling = Some((id, now)),
            None => {}
        }
    }

    /// Whether a move and a wheel turn wait for Chrome's answer at `now`.
    fn in_flight(&mut self, now: Instant) -> (bool, bool) {
        let waits = |sent: &mut Option<(u64, Instant)>| {
            if sent.is_some_and(|(_, at)| now.duration_since(at) >= ANSWER) {
                *sent = None;
            }
            sent.is_some()
        };
        (waits(&mut self.moving), waits(&mut self.wheeling))
    }

    fn waiting(&self) -> bool {
        self.moving.is_some() || self.wheeling.is_some()
    }

    /// Chrome answered request `id`: whether it was an input request.
    fn answered(&mut self, id: u64) -> bool {
        for sent in [&mut self.moving, &mut self.wheeling] {
            if sent.is_some_and(|(sent, _)| sent == id) {
                *sent = None;
            }
        }
        self.unanswered.remove(&id)
    }
}

/// What one message from Chrome did.
#[derive(Debug, PartialEq, Eq)]
enum Received {
    /// It changed what the view shows.
    Changed,
    Nothing,
    /// Chrome refused the screencast, as for a page that has closed.
    Refused,
}

/// Take in one message from Chrome. A refused input request is logged once
/// and leaves the screencast as it is.
fn receive(text: &str, shared: &Shared, inputs: &mut Inputs) -> Received {
    let Ok(message) = serde_json::from_str::<Value>(text) else {
        return Received::Nothing;
    };
    let input = message
        .get("id")
        .and_then(Value::as_u64)
        .is_some_and(|id| inputs.answered(id));
    if let Some(error) = message.get("error") {
        if !input {
            return Received::Refused;
        }
        if !std::mem::replace(&mut inputs.refused, true) {
            tracing::warn!(event = "browser_input_refused", %error, "Agent browser refused input");
        }
        return Received::Nothing;
    }
    if message.get("method").and_then(Value::as_str) != Some("Page.screencastFrame") {
        return Received::Nothing;
    }
    let params = &message["params"];
    let Some(id) = params.get("sessionId").and_then(Value::as_i64) else {
        return Received::Nothing;
    };
    let frame = params
        .get("data")
        .and_then(Value::as_str)
        .and_then(|data| decode(id, data, &params["metadata"]));
    let mut latest = lock(shared);
    latest.state = State::Live;
    match frame {
        // A newer frame replaces one that was never drawn. Its
        // acknowledgement waits for the view to take a frame, so Chrome
        // pauses while the view is not painting.
        Some(frame) => {
            if let Some(replaced) = latest.frame.replace(frame) {
                latest.replaced.push(replaced.id);
            }
        }
        // A frame that cannot be drawn is acknowledged at once.
        None => latest.acks.push(id),
    }
    Received::Changed
}

/// A frame's JPEG, decoded into the BGRA pixels the renderer draws, with
/// the page's CSS size from its `metadata`.
fn decode(id: i64, data: &str, metadata: &Value) -> Option<Frame> {
    let jpeg = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    let mut pixels = image::load_from_memory_with_format(&jpeg, image::ImageFormat::Jpeg)
        .ok()?
        .into_rgba8();
    let css = |key: &str, pixels: u32| {
        metadata
            .get(key)
            .and_then(Value::as_f64)
            .filter(|size| *size > 0.0)
            .map_or(pixels as f32, |size| size as f32)
    };
    let (width, height) = (
        css("deviceWidth", pixels.width()),
        css("deviceHeight", pixels.height()),
    );
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Frame {
        id,
        image: Arc::new(RenderImage::new([image::Frame::new(pixels)])),
        width,
        height,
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
/// is named.
fn same(port: u16, chrome: Option<&str>) -> bool {
    chrome.is_none_or(|chrome| browser_id(port).as_deref() == Some(chrome))
}

/// The id of the Chrome at DevTools port `port`, from the browser endpoint
/// it gives in `GET /json/version`.
fn browser_id(port: u16) -> Option<String> {
    browser_in(&get(port, "/json/version")?)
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

/// Read the page `target` from a response to `GET /json/list`, or `None`
/// while the response is still incomplete. A page Chrome does not list, or a
/// response that is not a target list or is larger than `LISTING_BYTES`,
/// gives `Some(None)`.
#[cfg(test)]
fn listing(response: &[u8], target: &str) -> Option<Option<(Option<String>, Option<String>)>> {
    Some(listed::<Vec<Value>>(response)?.and_then(|targets| found(&targets, target)))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, sync::mpsc};

    fn jpeg() -> String {
        let mut bytes = Vec::new();
        image::RgbImage::new(4, 2)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Jpeg,
            )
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

    #[test]
    fn moves_and_wheel_turns_join_while_one_waits_and_nothing_is_reordered() {
        let mut waiting = VecDeque::new();
        for x in [1., 2., 3.] {
            push(&mut waiting, Input::Moved(pointer(x)));
        }
        // Only the newest move waits.
        assert_eq!(waiting, [Input::Moved(pointer(3.))]);
        push(&mut waiting, Input::Pressed(pointer(3.)));
        push(&mut waiting, Input::Moved(pointer(4.)));
        push(&mut waiting, wheel(4., 30.));
        push(&mut waiting, wheel(5., 12.5));
        assert_eq!(waiting.len(), 4);
        // The turns add up, at the newest point.
        assert_eq!(waiting.back(), Some(&wheel(5., 42.5)));
        // A move still unanswered holds the next move, and what follows it.
        assert_eq!(next(&mut waiting, true, false), None);
        assert_eq!(
            next(&mut waiting, false, true),
            Some(Input::Moved(pointer(3.)))
        );
        assert_eq!(
            next(&mut waiting, true, true),
            Some(Input::Pressed(pointer(3.)))
        );
        assert_eq!(next(&mut waiting, true, true), None);
        assert_eq!(
            next(&mut waiting, false, true),
            Some(Input::Moved(pointer(4.)))
        );
        assert_eq!(next(&mut waiting, false, true), None);
        assert_eq!(next(&mut waiting, false, false), Some(wheel(5., 42.5)));
    }

    #[test]
    fn moving_while_scrolling_leaves_one_move_and_one_turn_waiting() {
        let mut waiting = VecDeque::new();
        for (x, dy) in [(1., 10.), (2., 20.), (3., 30.)] {
            push(&mut waiting, Input::Moved(pointer(x)));
            push(&mut waiting, wheel(x, dy));
        }
        assert_eq!(waiting, [Input::Moved(pointer(3.)), wheel(3., 60.)]);
        // A release starts a new run: nothing behind it joins what came before.
        push(&mut waiting, Input::Released(pointer(3.)));
        push(&mut waiting, wheel(4., 5.));
        push(&mut waiting, Input::Moved(pointer(4.)));
        push(&mut waiting, wheel(5., 5.));
        assert_eq!(
            waiting,
            [
                Input::Moved(pointer(3.)),
                wheel(3., 60.),
                Input::Released(pointer(3.)),
                wheel(5., 10.),
                Input::Moved(pointer(4.)),
            ]
        );
    }

    #[test]
    fn a_move_waits_for_its_answer_or_for_a_second() {
        let (start, mut inputs) = (Instant::now(), Inputs::default());
        inputs.sent(7, Some(Pending::Move), start);
        inputs.sent(8, None, start);
        assert_eq!(inputs.in_flight(start), (true, false));
        assert!(inputs.answered(7));
        assert_eq!(inputs.in_flight(start), (false, false));
        inputs.sent(9, Some(Pending::Wheel), start);
        assert_eq!(inputs.in_flight(start + ANSWER), (false, false));
        // An answer to a screencast request is not an input's.
        assert!(!inputs.answered(1));
        assert!(inputs.answered(8));
    }

    #[test]
    fn a_refused_input_keeps_the_screencast() {
        let (shared, mut inputs) = (Shared::default(), Inputs::default());
        inputs.sent(5, None, Instant::now());
        let refusal = |id: u64| {
            serde_json::json!({"id": id, "error": {"code": -32602, "message": "Invalid parameters"}})
                .to_string()
        };
        assert_eq!(
            receive(&refusal(5), &shared, &mut inputs),
            Received::Nothing
        );
        // The screencast's own refusal still ends the connection.
        assert_eq!(
            receive(&refusal(1), &shared, &mut inputs),
            Received::Refused
        );
    }

    #[test]
    fn frames_arriving_faster_than_drawn_leave_only_the_newest() {
        let shared = Shared::default();
        let data = jpeg();
        for id in 1..=5 {
            assert_eq!(
                receive(&frame(id, &data), &shared, &mut Inputs::default()),
                Received::Changed
            );
        }
        let stream = Stream {
            shared: Arc::new(shared),
        };
        // Until the view takes one, Chrome hears nothing and pauses.
        assert!(stream.latest().acks.is_empty());
        let newest = stream.take_frame().expect("a frame to draw");
        assert_eq!(newest.id, 5);
        // Drawn at the page's CSS size, not its pixel size.
        assert_eq!((newest.width, newest.height), (2.0, 1.0));
        assert!(stream.take_frame().is_none());
        // Then every frame is acknowledged, so Chrome sends again.
        assert_eq!(stream.latest().acks, [1, 2, 3, 4, 5]);
    }

    #[test]
    fn the_page_is_read_from_a_listing_that_arrives_in_pieces() {
        let body = r#"[{"id":"OTHER","url":"https://example.org/","title":"Other"},{"id":"PAGE","url":"https://example.com/","title":"Café"}]"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let response = response.as_bytes();
        // Cut inside the two-byte "é": the listing waits for the rest.
        let cut = response.len() - body.len() + body.find('é').unwrap() + 1;
        assert_eq!(listing(&response[..cut], "PAGE"), None);
        assert_eq!(
            listing(response, "PAGE"),
            Some(Some((
                Some("https://example.com/".into()),
                Some("Café".into())
            )))
        );
        // A tab Chrome no longer lists leaves the address to agent-browser's.
        assert_eq!(listing(response, "GONE"), Some(None));
        // A stated length that overflows, or is far beyond any target list,
        // is refused rather than waited for.
        for length in [usize::MAX, LISTING_BYTES + 1] {
            let response = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n[]");
            assert_eq!(listing(response.as_bytes(), "PAGE"), Some(None));
        }
    }

    #[test]
    fn a_slow_answer_is_given_up_on_at_its_deadline() {
        // A listener that answers a byte at a time, for far longer than a
        // probe waits.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.read(&mut [0; 1024]);
            for byte in b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}" {
                if stream.write_all(&[*byte]).is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
        });
        let started = Instant::now();
        assert_eq!(get::<Value>(port, "/json/version"), None);
        assert!(started.elapsed() < LISTING * 3, "{:?}", started.elapsed());
        server.join().unwrap();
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
    // tungstenite's handshake callback returns its HTTP response as the error.
    #[allow(clippy::result_large_err)]
    fn a_page_behind_a_browser_endpoint_is_found_attached_and_watched_in_its_session() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sent, received) = mpsc::channel();
        let (acked, first_ack) = mpsc::channel();
        let (inserted, text_arrived) = mpsc::channel();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            // Nothing else is served on the port: a reconnection is refused.
            drop(listener);
            let mut path = String::new();
            let mut socket = tungstenite::accept_hdr(
                stream,
                |request: &tungstenite::handshake::server::Request, response| {
                    path = request.uri().to_string();
                    Ok(response)
                },
            )
            .unwrap();
            let data = jpeg();
            let in_session = |text: String, session: &str| {
                let mut message: Value = serde_json::from_str(&text).unwrap();
                message["sessionId"] = session.into();
                Message::text(message.to_string())
            };
            let mut messages = Vec::new();
            while let Ok(message) = socket.read() {
                let Message::Text(text) = message else {
                    if matches!(message, Message::Close(_)) {
                        break;
                    }
                    continue;
                };
                let message: Value = serde_json::from_str(&text).unwrap();
                let id = message["id"].clone();
                let answer = |result: Value| {
                    let mut answer = serde_json::json!({"id": id, "result": result});
                    if let Some(session) = message.get("sessionId") {
                        answer["sessionId"] = session.clone();
                    }
                    Message::text(answer.to_string())
                };
                match message["method"].as_str().unwrap() {
                    "Target.getTargets" => {
                        let _ = socket.send(answer(serde_json::json!({"targetInfos": [
                            {"targetId": "W", "type": "service_worker", "url": "", "title": ""},
                            {"targetId": "FIRST", "type": "page", "url": "https://first.example/", "title": "First"},
                            {"targetId": "PAGE", "type": "page", "url": "https://example.com/", "title": "Example"},
                        ]})));
                    }
                    "Target.attachToTarget" => {
                        // An event of the browser's comes before the answer.
                        let _ = socket.send(Message::text(
                            r#"{"method":"Target.targetCreated","params":{"targetInfo":{"targetId":"NEW"}}}"#,
                        ));
                        let _ = socket.send(answer(serde_json::json!({"sessionId": "S1"})));
                    }
                    "Page.startScreencast" => {
                        // A frame of another attachment's page is not this one's.
                        let _ = socket.send(in_session(frame(1, &data), "S2"));
                        let _ = socket.send(in_session(frame(2, &data), "S1"));
                        // Another attachment ending leaves this one: the
                        // input sent afterwards still arrives.
                        let _ = socket.send(Message::text(
                            r#"{"method":"Target.detachedFromTarget","params":{"sessionId":"S2"}}"#,
                        ));
                    }
                    "Target.getTargetInfo" => {
                        let _ = socket.send(answer(serde_json::json!({"targetInfo": {
                            "targetId": "PAGE", "type": "page",
                            "url": "https://example.com/", "title": "Example",
                        }})));
                    }
                    "Page.screencastFrameAck" => {
                        let _ = acked.send(());
                    }
                    "Input.insertText" => {
                        let _ = socket.send(answer(serde_json::json!({})));
                        let _ = inserted.send(());
                        // Its own attachment ending ends the connection.
                        let _ = socket.send(Message::text(
                            r#"{"method":"Target.detachedFromTarget","params":{"sessionId":"S1"}}"#,
                        ));
                    }
                    _ => {}
                }
                messages.push(message);
            }
            sent.send((path, messages)).unwrap();
        });

        let stream = Stream::open_endpoint(
            format!("ws://127.0.0.1:{port}/devtools/browser/6a1f0b2c-7d3e-4f59"),
            Some("PAGE".into()),
            || {},
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut drawn = Vec::new();
        while drawn.is_empty() || stream.page().0.is_none() {
            assert!(Instant::now() < deadline, "the page never delivered");
            drawn.extend(stream.take_frame().map(|frame| frame.id));
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(drawn, [2]);
        assert_eq!(
            stream.page(),
            (Some("https://example.com/".into()), Some("Example".into()))
        );
        first_ack
            .recv_timeout(Duration::from_secs(10))
            .expect("the client acknowledged a frame");
        stream.send(Input::Text("é".into()));
        text_arrived
            .recv_timeout(Duration::from_secs(10))
            .expect("the input arrived");
        let (path, messages) = received.recv_timeout(Duration::from_secs(10)).unwrap();
        server.join().unwrap();
        // The attachment ended and the endpoint is gone: the view says so.
        let deadline = Instant::now() + Duration::from_secs(10);
        while stream.state() != State::Unreachable {
            assert!(
                Instant::now() < deadline,
                "the ended attachment went unseen"
            );
            thread::sleep(Duration::from_millis(10));
        }
        drop(stream);

        assert_eq!(path, "/devtools/browser/6a1f0b2c-7d3e-4f59");
        let methods: Vec<&str> = messages
            .iter()
            .map(|message| message["method"].as_str().unwrap())
            .collect();
        assert_eq!(
            methods[..3],
            [
                "Target.getTargets",
                "Target.attachToTarget",
                "Page.startScreencast"
            ]
        );
        assert_eq!(messages[1]["params"]["targetId"], "PAGE");
        assert_eq!(messages[1]["params"]["flatten"], true);
        for message in &messages {
            let method = message["method"].as_str().unwrap();
            // The browser's own requests go outside any session; every
            // message to the page goes in the attachment's.
            let session = message.get("sessionId").and_then(Value::as_str);
            if method.starts_with("Target.") {
                assert_eq!(session, None, "{method}");
                if method == "Target.getTargetInfo" {
                    assert_eq!(message["params"]["targetId"], "PAGE");
                }
            } else {
                assert_eq!(session, Some("S1"), "{method}");
            }
        }
        let acks: Vec<&Value> = messages
            .iter()
            .filter(|message| message["method"] == "Page.screencastFrameAck")
            .map(|message| &message["params"]["sessionId"])
            .collect();
        assert_eq!(acks, [&Value::from(2)]);
        assert!(methods.contains(&"Input.insertText"));
    }

    #[test]
    fn without_a_listed_target_the_first_page_is_watched() {
        let targets: Vec<Value> = serde_json::from_str(
            r#"[{"id":"W","type":"service_worker"},{"id":"A","type":"page"},{"id":"B","type":"page"}]"#,
        )
        .unwrap();
        assert_eq!(first_page(&targets).as_deref(), Some("A"));
        assert!(found(&targets, "B").is_some() && found(&targets, "GONE").is_none());
        assert_eq!(first_page(&[]), None);
    }

    #[test]
    fn taking_a_frame_keeps_reads_short_while_newer_frames_wait() {
        let start = Instant::now();
        let mut since = None;
        assert!(eager(&mut since, true, false, start));
        // A frame left waiting past `EAGER`: the view is not painting.
        assert!(!eager(&mut since, true, false, start + EAGER));
        // The view took one and a newer frame waits already.
        assert!(eager(&mut since, true, true, start + EAGER));
        assert!(eager(&mut since, true, false, start + EAGER + POLL));
        assert!(!eager(&mut since, false, false, start + 2 * EAGER));
    }

    #[test]
    fn a_new_address_restarts_once() {
        let start = Instant::now();
        let mut refresh = Refresh::default();
        refresh.listed(Some("https://example.com/a"), start);
        // The first address, and the same one listed again, are no change.
        refresh.listed(Some("https://example.com/a"), start + PAGE);
        assert!(!refresh.due(start + PAGE + REFRESH));
        // A new address: one restart, not a second.
        let moved = start + 2 * PAGE;
        refresh.listed(Some("https://example.com/b"), moved);
        refresh.listed(None, moved + PAGE);
        assert!(!refresh.due(moved + REFRESH / 2));
        assert!(refresh.due(moved + REFRESH));
        refresh.listed(Some("https://example.com/b"), moved + PAGE);
        assert!(!refresh.due(moved + 2 * REFRESH));
    }

    /// How the fake Chrome answers the client's restart.
    #[derive(Clone, Copy, PartialEq)]
    enum Restart {
        Answered,
        Refused,
        /// Refused, and the page can't be reached afterwards.
        RefusedThenGone,
    }

    /// Watch a fake Chrome whose target list shows the page moving from `/a`
    /// to `/b`, with a frame of the old page just after the move, until
    /// `done` holds for the frames taken and the state. Returns each
    /// connection's methods, the frames taken and every state seen.
    // tungstenite's handshake returns its HTTP response as the error.
    #[allow(clippy::result_large_err)]
    fn watch_a_move(
        restart: Restart,
        done: impl Fn(&[i64], State) -> bool,
    ) -> (Vec<(usize, String)>, Vec<i64>, Vec<State>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (said, heard) = mpsc::channel();
        thread::spawn(move || {
            let (moved, old_frame) = mpsc::channel();
            let mut old_frame = Some(old_frame);
            let ids = Arc::new(std::sync::atomic::AtomicI64::new(0));
            let (mut listings, mut connections, mut open) = (0, 0, Vec::new());
            for mut stream in listener.incoming().flatten() {
                let mut head = [0; 9];
                let _ = stream.peek(&mut head);
                if &head == b"GET /json" {
                    let _ = stream.read(&mut [0; 1024]);
                    let address = if listings == 0 { "a" } else { "b" };
                    let body = format!(
                        r#"[{{"id":"PAGE","url":"https://example.com/{address}","title":"Example"}}]"#
                    );
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    if listings == 1 {
                        let _ = moved.send(());
                    }
                    listings += 1;
                    open.push(stream);
                    continue;
                }
                let connection = connections;
                connections += 1;
                if connection > 0 && restart == Restart::RefusedThenGone {
                    continue;
                }
                let (said, ids, old_frame) = (said.clone(), ids.clone(), old_frame.take());
                thread::spawn(move || {
                    let mut socket = tungstenite::accept(stream).unwrap();
                    socket
                        .get_ref()
                        .set_read_timeout(Some(Duration::from_millis(10)))
                        .unwrap();
                    let data = jpeg();
                    let send_frame = |socket: &mut WebSocket<TcpStream>| {
                        let id = ids.fetch_add(1, Ordering::Relaxed) + 1;
                        let _ = socket.send(Message::text(frame(id, &data)));
                    };
                    let mut stopped = false;
                    loop {
                        if old_frame
                            .as_ref()
                            .is_some_and(|moved| moved.try_recv().is_ok())
                        {
                            send_frame(&mut socket);
                        }
                        let text = match socket.read() {
                            Ok(Message::Text(text)) => text,
                            Ok(Message::Close(_)) => break,
                            Ok(_) => continue,
                            Err(tungstenite::Error::Io(error))
                                if error.kind() == ErrorKind::WouldBlock
                                    || error.kind() == ErrorKind::TimedOut =>
                            {
                                continue;
                            }
                            Err(_) => break,
                        };
                        let message: Value = serde_json::from_str(&text).unwrap();
                        let method = message["method"].as_str().unwrap().to_owned();
                        let _ = said.send((connection, method.clone()));
                        match method.as_str() {
                            "Page.stopScreencast" => stopped = true,
                            "Page.startScreencast" if stopped && restart != Restart::Answered => {
                                let refusal = serde_json::json!({
                                    "id": message["id"],
                                    "error": {"code": -32000, "message": "Not attached to an active page"},
                                });
                                let _ = socket.send(Message::text(refusal.to_string()));
                            }
                            "Page.startScreencast" => send_frame(&mut socket),
                            _ => {}
                        }
                    }
                });
            }
        });

        let stream = Stream::open_on(
            Source::Port {
                port: Box::new(move || Some((port, None))),
                target: Box::new(|_| Some("PAGE".into())),
            },
            || {},
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        let (mut taken, mut states) = (Vec::new(), Vec::new());
        while !done(&taken, stream.state()) {
            assert!(Instant::now() < deadline, "took {taken:?}, saw {states:?}");
            taken.extend(stream.take_frame().map(|frame| frame.id));
            states.push(stream.state());
            thread::sleep(Duration::from_millis(10));
        }
        let methods = heard
            .try_iter()
            .filter(|(_, method)| method != "Page.screencastFrameAck")
            .collect();
        (methods, taken, states)
    }

    fn methods(said: &[(usize, String)], connection: usize) -> Vec<&str> {
        said.iter()
            .filter(|(on, _)| *on == connection)
            .map(|(_, method)| method.as_str())
            .collect()
    }

    #[test]
    fn a_restart_stops_and_starts_the_screencast_and_it_goes_on() {
        // Frames 1, the first; 2, the old page's after the move; 3, the restart's.
        let (said, taken, _) = watch_a_move(Restart::Answered, |taken, _| taken.contains(&3));
        assert_eq!(
            methods(&said, 0),
            [
                "Page.startScreencast",
                "Page.stopScreencast",
                "Page.startScreencast"
            ]
        );
        assert!(methods(&said, 1).is_empty());
        assert!(taken.contains(&2), "the old page's frame came: {taken:?}");
    }

    #[test]
    fn a_refused_restart_reconnects_without_a_word() {
        // Frame 3 is the new connection's.
        let (said, _, states) = watch_a_move(Restart::Refused, |taken, _| taken.contains(&3));
        assert_eq!(methods(&said, 1).first(), Some(&"Page.startScreencast"));
        assert!(!states.contains(&State::Unreachable), "{states:?}");
    }

    #[test]
    fn a_failed_reconnect_after_a_refused_restart_says_so() {
        watch_a_move(Restart::RefusedThenGone, |_, state| {
            state == State::Unreachable
        });
    }

    #[test]
    fn a_new_connection_forgets_the_last_frame() {
        let shared = Shared::default();
        let data = jpeg();
        let mut inputs = Inputs::default();
        receive(&frame(1, &data), &shared, &mut inputs);
        receive(&frame(2, "not a picture"), &shared, &mut inputs);
        receive(&frame(3, &data), &shared, &mut inputs);
        {
            let latest = lock(&shared);
            // A frame that cannot be drawn is acknowledged at once.
            assert_eq!(latest.acks, [2]);
            assert_eq!(latest.replaced, [1]);
        }
        {
            let mut latest = lock(&shared);
            for input in [
                Input::Pressed(pointer(1.)),
                Input::Moved(pointer(2.)),
                Input::Released(pointer(2.)),
                Input::Text("a".into()),
            ] {
                push(&mut latest.input, input);
            }
        }
        restart(&shared);
        let latest = lock(&shared);
        assert!(latest.frame.is_none() && latest.acks.is_empty() && latest.replaced.is_empty());
        assert_eq!(latest.state, State::Connecting);
        // Only a release goes on to the new connection, so no button stays
        // pressed in the page.
        assert_eq!(latest.input, [Input::Released(pointer(2.))]);
    }

    #[test]
    fn a_view_left_focused_reads_less_often_than_one_in_use() {
        assert_eq!(read_wait(true, false, false), POLL);
        assert_eq!(read_wait(false, true, true), POLL);
        assert_eq!(read_wait(false, false, true), FOCUSED);
        assert_eq!(read_wait(false, false, false), IDLE);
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
        let key = |kind| Key {
            kind,
            key: "a".into(),
            code: "KeyA",
            virtual_key: 65,
            text: (kind == KeyKind::Down).then(|| "a".into()),
            modifiers: 0,
            repeat: false,
            commands: &[],
        };
        for input in [
            Input::Moved(pointer(5.)),
            Input::Pressed(pointer(5.)),
            Input::Released(pointer(5.)),
            wheel(5., 40.),
            Input::Key(key(KeyKind::Down)),
            Input::Key(key(KeyKind::Up)),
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
