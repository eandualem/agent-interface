//! Unit tests for the desktop browser and layout workflows.

use super::*;
use crate::library::Update;
use agent_interface_model::Direction;
use agent_interface_store::{Document, Error, Store};

pub(super) const UPDATING: &str = "Agent Interface Core is being updated or restarted on this machine and comes back by itself; try again in a moment";

/// Setup reaches the service while Core is being replaced.
pub(super) fn upgrading(action: &str, id: &str) -> serde_json::Value {
    serde_json::json!({
        "schema_version": 4, "request_id": id, "seq": 2, "type": "result",
        "action": action, "status": "action_required", "code": "upgrade_in_progress",
        "message": UPDATING, "data": {}, "completed_steps": ["preflight"], "retry": "same_request",
    })
}

/// Write an executable test script at `dir/{name}` without this process holding
/// the target open for writing.
///
/// Executing a file that any process holds open for writing fails on Linux with
/// ETXTBSY, and a child another test thread forks while this one writes inherits
/// the descriptor. Writing a sibling `.sh` file and copying it with `/bin/cp`
/// keeps the executed file out of this process's write descriptors.
pub(in crate::desktop) fn write_test_script(
    dir: &std::path::Path,
    name: &str,
    body: &str,
) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let source = dir.join(format!("{name}.sh"));
    std::fs::write(&source, body).unwrap();
    let target = dir.join(name);
    let copied = std::process::Command::new("/bin/cp")
        .arg(&source)
        .arg(&target)
        .status()
        .unwrap();
    assert!(copied.success());
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
    target
}

std::thread_local! {
    static DRAWS: std::cell::RefCell<HashMap<gpui::EntityId, usize>> = Default::default();
}

/// Click `selector` and draw what that shows, without running what it sends: no
/// background work begins, let alone ends, before the next click or key.
#[track_caller]
pub(in crate::desktop) fn click_unanswered(
    selector: &'static str,
    cx: &mut gpui::VisualTestContext,
) {
    let position = cx.debug_bounds(selector).expect(selector).center();
    let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.update(|window, cx| {
        let down = gpui::MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        };
        window.dispatch_event(gpui::PlatformInput::MouseDown(down), cx);
        let up = gpui::MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        };
        window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
        window.refresh();
    });
}

/// Count one drawing of a window or pane, for [`draws`].
pub(in crate::desktop) fn count_draw(view: gpui::EntityId) {
    DRAWS.with_borrow_mut(|draws| *draws.entry(view).or_default() += 1);
}

/// How often `view` was drawn in this test, not counting frames that reused
/// what was drawn before.
pub(in crate::desktop) fn draws(view: gpui::EntityId) -> usize {
    DRAWS.with_borrow(|draws| draws.get(&view).copied().unwrap_or(0))
}

std::thread_local! {
    static PLANS: std::cell::RefCell<Option<gpui::ScrollHandle>> = Default::default();
}

/// Note the list in which a sign-in asks for a plan, for [`plans_in_sight`].
pub(in crate::desktop) fn note_plans(list: &gpui::ScrollHandle) {
    PLANS.set(Some(list.clone()));
}

/// Forget the list noted: it may be gone from the window by now.
pub(in crate::desktop) fn forget_plans() {
    PLANS.set(None);
}

/// How many plans the list last noted in this test shows, whole or in part.
/// Pictures ask it: their context can't say where an element was drawn.
pub(in crate::desktop) fn plans_in_sight() -> usize {
    PLANS.with_borrow(|list| {
        let Some(list) = list else { return 0 };
        let (shown, moved) = (list.bounds(), list.offset().y);
        (0..)
            .map_while(|row| list.bounds_for_item(row))
            .filter(|row| row.top() + moved < shown.bottom() && row.bottom() + moved > shown.top())
            .count()
    })
}

/// One API request captured by [`FakeCore`] (excluding auto-served
/// `/health`, `/api/profile`, and `/api/stream*` boilerplate requests).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::desktop) struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub headers: std::collections::HashMap<String, String>,
    pub body: Vec<u8>,
}

impl RecordedRequest {
    /// Case-insensitive header lookup, trimmed of surrounding whitespace.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    /// Decode the request body as JSON.
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|error| {
            panic!(
                "expected JSON body for {} {}, got {:?}: {error}",
                self.method,
                self.path,
                String::from_utf8_lossy(&self.body)
            )
        })
    }
}

/// One canned HTTP response served by [`FakeCore`].
#[derive(Clone, Debug)]
pub(in crate::desktop) struct FakeReply {
    pub status: u16,
    pub body: String,
    /// Sent in place of `body`: one that is no text, such as a picture.
    bytes: Option<Vec<u8>>,
}

impl FakeReply {
    pub fn ok(body: impl std::borrow::Borrow<serde_json::Value>) -> Self {
        Self::json(200, body)
    }

    pub fn json(status: u16, body: impl std::borrow::Borrow<serde_json::Value>) -> Self {
        Self {
            status,
            body: body.borrow().to_string(),
            bytes: None,
        }
    }

    pub fn raw(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            body: body.into(),
            bytes: None,
        }
    }

    /// No answer: the connection closes, as when Core restarts.
    pub fn none() -> Self {
        Self::raw(0, "")
    }

    pub fn bytes(body: Vec<u8>) -> Self {
        Self {
            status: 200,
            body: String::new(),
            bytes: Some(body),
        }
    }

    /// The digest of the bytes it sends, which it names as their version.
    pub fn digest(&self) -> Option<String> {
        use sha2::{Digest, Sha256};
        let bytes = self.bytes.as_deref()?;
        Some(format!("{:x}", Sha256::digest(bytes)))
    }

    fn write(&self, stream: &mut std::os::unix::net::UnixStream) -> std::io::Result<()> {
        use agent_interface_test_support::unix_http;
        if self.status == 0 {
            return Ok(());
        }
        let body = self.bytes.as_deref().unwrap_or(self.body.as_bytes());
        unix_http::write_bytes(stream, self.status, self.digest().as_deref(), body)
    }

    pub fn refused(status: u16, code: &str, message: &str) -> Self {
        Self::json(
            status,
            serde_json::json!({"detail": {"code": code, "message": message}}),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct RouteKey {
    method: String,
    path: String,
}

impl RouteKey {
    fn new(method: &str, path: &str) -> Self {
        Self {
            method: method.to_ascii_uppercase(),
            path: path.to_owned(),
        }
    }
}

struct RemoteTerminalConfig {
    agent: String,
    access: String,
    cols: u16,
    rows: u16,
    initial_output: Vec<u8>,
    received: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
}

type RouteHandler = std::sync::Arc<dyn Fn(&RecordedRequest) -> FakeReply + Send + Sync + 'static>;
type ReplyGate = std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>;

/// Handle to a one-shot [`FakeCore`] reply that blocks on its own server thread
/// until released, allowing other requests to proceed concurrently.
pub(in crate::desktop) struct HeldReply {
    arrived: std::sync::mpsc::Receiver<()>,
    gate: ReplyGate,
}

impl HeldReply {
    /// Wait until [`FakeCore`] has accepted the matching request.
    pub fn wait_arrived(&self) {
        self.arrived
            .recv_timeout(FakeCore::WAIT_TIMEOUT)
            .expect("timed out waiting for held FakeCore request to arrive");
    }

    /// Release the held response so the client receives it.
    pub fn release(self) {
        self.wake();
    }

    fn wake(&self) {
        let (lock, condvar) = &*self.gate;
        let mut released = lock.lock().expect("lock held reply gate");
        if !*released {
            *released = true;
            condvar.notify_all();
        }
    }
}

impl Drop for HeldReply {
    fn drop(&mut self) {
        self.wake();
    }
}

enum QueuedReply {
    Immediate(FakeReply, Vec<(&'static str, FakeReply)>),
    Held {
        reply: FakeReply,
        arrived: std::sync::mpsc::Sender<()>,
        gate: ReplyGate,
    },
}

#[derive(Default)]
struct ServerState {
    routes: std::collections::HashMap<RouteKey, FakeReply>,
    route_fns: std::collections::HashMap<RouteKey, RouteHandler>,
    prefixes: Vec<(String, String, FakeReply)>,
    queues: std::collections::HashMap<RouteKey, std::collections::VecDeque<QueuedReply>>,
    held_gates: Vec<ReplyGate>,
    recorded: Vec<RecordedRequest>,
    /// Whether the profile's home is away, which every request is then told.
    away: bool,
    peer_stream: bool,
    manual_hello: Option<String>,
    remote_terminals: std::collections::HashMap<String, RemoteTerminalConfig>,
    /// Who has each name now, by registration, where a test says so.
    registered: std::collections::HashMap<String, Option<String>>,
}

/// One thing the held peer streams do after their hello.
struct PeerFrame {
    /// The path of the streams it is for; none for all of them.
    path: Option<String>,
    /// What they send; none ends them.
    text: Option<String>,
}

impl PeerFrame {
    fn is_for(&self, path: &str) -> bool {
        self.path.as_deref().is_none_or(|only| only == path)
    }
}

/// What the held peer streams do after their hello, and whether they stop.
#[derive(Default)]
struct PeerStreams {
    frames: Vec<PeerFrame>,
    closed_by_client: Vec<String>,
    stopped: bool,
}

impl PeerStreams {
    /// Where a stream opened now with `path` starts: after the last end of
    /// such streams, so that one opened again repeats nothing.
    fn start(&self, path: &str) -> usize {
        self.frames
            .iter()
            .rposition(|frame| frame.text.is_none() && frame.is_for(path))
            .map_or(0, |end| end + 1)
    }
}

/// Route-table HTTP-over-Unix-socket fake Agent Interface Core server for desktop tests.
///
/// Automatically serves `GET /health`, `GET /api/profile`, the same home, and default 404
/// `GET /api/stream*` unless explicitly routed, enqueued, or enabled via
/// [`Self::enable_peer_stream`]. Default boilerplate replies are excluded from
/// [`Self::requests`], whereas an enabled held peer stream and unmatched 404
/// requests are recorded.
pub(in crate::desktop) struct FakeCore {
    socket_path: PathBuf,
    profile_id: String,
    identity: serde_json::Value,
    profile: agent_interface_roster::profiles::Profile,
    connection: agent_interface_roster::profiles::Connection,
    shared: std::sync::Arc<(std::sync::Mutex<ServerState>, std::sync::Condvar)>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    peer_streams: std::sync::Arc<(std::sync::Mutex<PeerStreams>, std::sync::Condvar)>,
    sse_threads: std::sync::Arc<std::sync::Mutex<Vec<std::thread::JoinHandle<()>>>>,
    upgraded_sockets: std::sync::Arc<std::sync::Mutex<Vec<std::os::unix::net::UnixStream>>>,
    server: Option<std::thread::JoinHandle<()>>,
    _dir: tempfile::TempDir,
}

impl FakeCore {
    const WAIT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
    const MAX_BODY_BYTES: usize = 1024 * 1024;

    pub fn start(label: &str) -> Self {
        Self::start_with_tmux(label, None)
    }

    /// One whose `GET /api/profile` lists `capabilities`.
    pub fn start_listing(label: &str, capabilities: &[&str]) -> Self {
        Self::start_with(label, None, capabilities)
    }

    pub fn start_with_tmux(label: &str, tmux_socket: Option<PathBuf>) -> Self {
        Self::start_with(label, tmux_socket, &[])
    }

    pub fn start_with(label: &str, tmux_socket: Option<PathBuf>, capabilities: &[&str]) -> Self {
        use agent_interface_roster::profiles::{MINIMUM_CORE, Profile};
        use agent_interface_test_support::unix_http;
        use serde_json::json;
        use std::sync::{
            Arc, Condvar, Mutex,
            atomic::{AtomicBool, Ordering},
        };

        let dir = tempfile::tempdir().expect("create fake core tempdir");
        let (socket_path, listener) =
            unix_http::bind_private(dir.path(), "api.sock").expect("bind fake core socket");
        let profile_id = format!("profile-{label}");
        let version = MINIMUM_CORE.to_string();
        let identity = json!({
            "protocol_version": 2,
            "core_version": version,
            "profile_id": profile_id,
            "display_name": label,
            "instance_id": format!("instance-{label}"),
            "machine": {"id": format!("machine-{label}"), "name": "laptop"},
            "home": true,
            "capabilities": capabilities,
        });
        let tmux_socket = tmux_socket.unwrap_or_else(|| dir.path().join("tmux.sock"));
        let entry = json!({
            "state": "serving",
            "protocol_version": 2,
            "core_version": identity["core_version"],
            "profile_id": identity["profile_id"],
            "display_name": label,
            "instance_id": identity["instance_id"],
            "machine": identity["machine"],
            "home": true,
            "socket": socket_path,
            "tmux_socket": tmux_socket,
            "credential_reference": {"type": "socket"},
        });
        let profile = Profile::parse(&serde_json::to_vec(&entry).expect("serialize fake profile"))
            .expect("parse fake profile");

        let shared = Arc::new((Mutex::new(ServerState::default()), Condvar::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let peer_streams = Arc::new((Mutex::new(PeerStreams::default()), Condvar::new()));
        let sse_threads = Arc::new(Mutex::new(Vec::new()));
        let upgraded_sockets = Arc::new(Mutex::new(Vec::new()));
        let ctx = ServeContext {
            shared: Arc::clone(&shared),
            stop: Arc::clone(&stop),
            peer_streams: Arc::clone(&peer_streams),
            sse_threads: Arc::clone(&sse_threads),
            upgraded_sockets: Arc::clone(&upgraded_sockets),
            identity_body: identity.to_string(),
            health_body: json!({
                "version": MINIMUM_CORE.to_string(),
                "started": "2026-12-24T23:36:30.917857248Z",
            })
            .to_string(),
        };

        let server = std::thread::Builder::new()
            .name(format!("fake-core-{label}"))
            .spawn(move || serve_loop(listener, ctx))
            .expect("spawn fake core server");

        struct ConnectGuard<'a> {
            socket_path: &'a std::path::Path,
            stop: &'a AtomicBool,
            server: Option<std::thread::JoinHandle<()>>,
        }
        impl Drop for ConnectGuard<'_> {
            fn drop(&mut self) {
                if let Some(handle) = self.server.take() {
                    self.stop.store(true, Ordering::Release);
                    let _ = std::os::unix::net::UnixStream::connect(self.socket_path);
                    let _ = handle.join();
                }
            }
        }
        let mut guard = ConnectGuard {
            socket_path: &socket_path,
            stop: &stop,
            server: Some(server),
        };
        let connection = profile.connect().expect("connect to fake core");
        let server = guard.server.take();
        drop(guard);
        debug_assert!(!stop.load(Ordering::Acquire));

        Self {
            socket_path,
            profile_id,
            identity,
            profile,
            connection,
            shared,
            stop,
            peer_streams,
            sse_threads,
            upgraded_sockets,
            server,
            _dir: dir,
        }
    }

    /// Upgrade `POST /api/terminals/open` for `agent` to `101 Switching Protocols`
    /// (`agent-interface-terminal-v1`), sending `opened`, `output`, and `repaint_end`, and
    /// returning a shared buffer of every NDJSON client frame received on the stream.
    /// With no `initial_output` it sends only `opened`, and its screen comes with
    /// [`Self::repaint_remote_terminal`].
    pub fn enable_remote_terminal(
        &self,
        agent: &str,
        access: &str,
        cols: u16,
        rows: u16,
        initial_output: Vec<u8>,
    ) -> std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>> {
        let received = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut state = self.shared.0.lock().expect("lock fake core state");
        state.remote_terminals.insert(
            agent.to_owned(),
            RemoteTerminalConfig {
                agent: agent.to_owned(),
                access: access.to_owned(),
                cols,
                rows,
                initial_output,
                received: std::sync::Arc::clone(&received),
            },
        );
        received
    }

    /// Send the open terminal its screen, up to the repaint's end. Only for one
    /// that has had none yet: a second end breaks the protocol, and the app
    /// gives up the connection. More output comes with
    /// [`Self::print_to_remote_terminal`].
    pub fn repaint_remote_terminal(&self, output: &[u8]) {
        self.send_to_remote_terminal(&repaint_frames(output));
    }

    /// Print `output` to the open terminal, whose screen has been sent.
    pub fn print_to_remote_terminal(&self, output: &[u8]) {
        self.send_to_remote_terminal(&output_frame(output));
    }

    /// Give the open terminal another size, as Core does once it is asked.
    pub fn resize_remote_terminal(&self, cols: u64, rows: u64) {
        let resized = serde_json::json!({"type": "resized", "cols": cols, "rows": rows});
        self.send_to_remote_terminal(&format!("{resized}\n"));
    }

    fn send_to_remote_terminal(&self, frames: &str) {
        use std::io::Write;
        let mut streams = self.upgraded_sockets.lock().unwrap();
        let stream = streams.last_mut().expect("open terminal");
        stream.write_all(frames.as_bytes()).unwrap();
    }

    pub fn end_remote_terminal(&self, reason: &str) {
        use std::io::Write;
        let mut streams = self.upgraded_sockets.lock().unwrap();
        let stream = streams.last_mut().expect("open terminal");
        writeln!(
            stream,
            "{}",
            serde_json::json!({"type":"ended", "reason":reason})
        )
        .unwrap();
    }

    /// End the open terminal as `agent`'s process exits. Later opens find no
    /// session until [`Self::enable_remote_terminal`].
    pub fn stop_remote_terminal(&self, agent: &str) {
        self.withdraw_remote_terminal(agent);
        self.end_remote_terminal("process_exited");
    }

    /// Answer later opens of `agent` as routed, or that it has no session. The
    /// open terminal stays.
    pub fn withdraw_remote_terminal(&self, agent: &str) {
        let mut state = self.shared.0.lock().expect("lock fake core state");
        state.remote_terminals.remove(agent);
    }

    /// From now on the name `agent` is that of the agent registered as
    /// `registration`, or nobody's. Opens expecting another registration are
    /// refused with `registration_changed`, as Core does.
    pub fn register(&self, agent: &str, registration: Option<&str>) {
        let mut state = self.shared.0.lock().expect("lock fake core state");
        let registration = registration.map(str::to_owned);
        state.registered.insert(agent.to_owned(), registration);
    }

    /// Tell the open terminal that output was lost, with no repaint after it.
    pub fn drop_remote_output_without_repaint(&self) {
        use std::io::Write;
        let mut streams = self.upgraded_sockets.lock().unwrap();
        let stream = streams.last_mut().expect("open terminal");
        writeln!(stream, "{}", serde_json::json!({"type":"dropped"})).unwrap();
    }

    pub fn connection(&self) -> agent_interface_roster::profiles::Connection {
        self.connection.clone()
    }

    pub fn profile(&self) -> agent_interface_roster::profiles::Profile {
        self.profile.clone()
    }

    pub fn profile_id(&self) -> &str {
        &self.profile_id
    }

    pub fn socket_path(&self) -> &std::path::Path {
        &self.socket_path
    }

    pub fn identity_json(&self) -> serde_json::Value {
        self.identity.clone()
    }

    /// Standing reply served on every matching `(method, path)` request when no
    /// one-shot reply is queued for that key.
    pub fn route(&self, method: &str, path: &str, reply: FakeReply) {
        let key = RouteKey::new(method, path);
        let mut state = self.shared.0.lock().expect("lock fake core state");
        state.route_fns.remove(&key);
        state.routes.insert(key, reply);
    }

    /// Route a streamed Document revision (`GET /api/documents/{id}/manifest?limit=200`
    /// and `GET /api/documents/{id}/html`) from a document fixture JSON object.
    /// Also routes `GET /api/documents/{id}` when `origin` is present (peer share).
    pub fn route_document(&self, id: u64, doc: impl std::borrow::Borrow<serde_json::Value>) {
        let doc = doc.borrow();
        let html = doc["html"].as_str().unwrap_or_default().as_bytes().to_vec();
        let mut record = doc.clone();
        if let Some(map) = record.as_object_mut() {
            map.remove("html");
            map.remove("assets");
            map.entry("assets_count")
                .or_insert_with(|| serde_json::json!(0));
            map.entry("assets_bytes")
                .or_insert_with(|| serde_json::json!(0));
        }
        let manifest = serde_json::json!({
            "record": record,
            "media": [],
            "assets": [],
            "next_after": null,
        });
        self.route(
            "GET",
            &format!("/api/documents/{id}/manifest?limit=200"),
            FakeReply::ok(manifest),
        );
        self.route(
            "GET",
            &format!("/api/documents/{id}/html"),
            FakeReply::bytes(html),
        );
        if doc.get("origin").is_some_and(|v| !v.is_null()) {
            self.route("GET", &format!("/api/documents/{id}"), FakeReply::ok(doc));
        }
    }

    /// Take the standing reply of [`Self::route`] away again.
    pub fn unroute(&self, method: &str, path: &str) {
        let mut state = self.shared.0.lock().expect("lock fake core state");
        state.routes.remove(&RouteKey::new(method, path));
    }

    /// Dynamic handler invoked for every matching `(method, path)` request when
    /// no one-shot reply is queued for that key. Runs without holding the server
    /// state mutex and completes before the request is recorded / condvar-notified.
    pub fn route_fn(
        &self,
        method: &str,
        path: &str,
        handler: impl Fn(&RecordedRequest) -> FakeReply + Send + Sync + 'static,
    ) {
        let key = RouteKey::new(method, path);
        let mut state = self.shared.0.lock().expect("lock fake core state");
        state.routes.remove(&key);
        state.route_fns.insert(key, std::sync::Arc::new(handler));
    }

    /// Standing reply served for `(method, path)` when no queued or exact route
    /// matches, selecting the longest matching prefix. Re-routing the same
    /// `(method, prefix)` updates its reply in place.
    pub fn route_prefix(&self, method: &str, prefix: &str, reply: FakeReply) {
        let method = method.to_ascii_uppercase();
        let mut state = self.shared.0.lock().expect("lock fake core state");
        if let Some(slot) = state
            .prefixes
            .iter_mut()
            .find(|(m, p, _)| *m == method && *p == prefix)
        {
            slot.2 = reply;
        } else {
            state.prefixes.push((method, prefix.to_owned(), reply));
        }
    }

    /// Answer `GET /api/stream*` with an HTTP 200 `text/event-stream` hello event
    /// held open on a stoppable thread until [`FakeCore`] drops.
    pub fn enable_peer_stream(&self) {
        let mut state = self.shared.0.lock().expect("lock fake core state");
        state.peer_stream = true;
    }

    /// Hold this stream open before its hello until sent with push_event_on.
    pub fn delay_hello(&self, path: &str) {
        self.enable_peer_stream();
        self.shared.0.lock().unwrap().manual_hello = Some(path.into());
    }

    /// Move the profile's home away, which ends the held streams, or bring it back.
    pub fn set_away(&self, away: bool) {
        self.shared.0.lock().expect("lock fake core state").away = away;
        if away {
            self.push_frame(None, None);
        }
    }

    /// Send an event on the held peer streams; one opened later sends it
    /// after its hello.
    pub fn push_event(&self, kind: &str, data: &serde_json::Value) {
        self.push_frame(None, Some(format!("event: {kind}\ndata: {data}\n\n")));
    }

    /// [`Self::push_event`] on the streams opened with `path` alone.
    pub fn push_event_on(&self, path: &str, kind: &str, data: &serde_json::Value) {
        self.push_frame(Some(path), Some(format!("event: {kind}\ndata: {data}\n\n")));
    }

    /// End the held peer streams opened with `path`. One opened later sends
    /// nothing from before.
    pub fn end_streams(&self, path: &str) {
        self.push_frame(Some(path), None);
    }

    /// Probe the held connection with SSE comments until a write observes
    /// that the client closed its end. Never close it from the server.
    pub fn wait_for_client_close(&self, path: &str) {
        let until = std::time::Instant::now() + Self::WAIT_TIMEOUT;
        loop {
            let mut streams = self.peer_streams.0.lock().unwrap();
            if streams.closed_by_client.iter().any(|p| p == path) {
                return;
            }
            assert!(std::time::Instant::now() < until, "stream still open");
            streams.frames.push(PeerFrame {
                path: Some(path.into()),
                text: Some(": probe\n\n".into()),
            });
            self.peer_streams.1.notify_all();
            drop(streams);
            std::thread::yield_now();
        }
    }

    fn push_frame(&self, path: Option<&str>, text: Option<String>) {
        let mut streams = self.peer_streams.0.lock().expect("lock fake core streams");
        streams.frames.push(PeerFrame {
            path: path.map(str::to_owned),
            text,
        });
        self.peer_streams.1.notify_all();
    }

    /// One-shot reply consumed in FIFO order before any standing route for the
    /// same `(method, path)` key.
    pub fn enqueue(&self, method: &str, path: &str, reply: FakeReply) {
        self.enqueue_with_gets(method, path, reply, Vec::new());
    }

    /// Replace these standing GET replies when the request arrives, so a
    /// concurrent reader cannot see a change before the client sends it.
    pub fn enqueue_with_gets(
        &self,
        method: &str,
        path: &str,
        reply: FakeReply,
        gets: Vec<(&'static str, FakeReply)>,
    ) {
        let mut state = self.shared.0.lock().expect("lock fake core state");
        state
            .queues
            .entry(RouteKey::new(method, path))
            .or_default()
            .push_back(QueuedReply::Immediate(reply, gets));
    }

    /// One-shot reply held on its own server thread until [`HeldReply::release`]
    /// is called, so subsequent requests to [`FakeCore`] are not blocked.
    pub fn enqueue_held(&self, method: &str, path: &str, reply: FakeReply) -> HeldReply {
        let (arrived_tx, arrived_rx) = std::sync::mpsc::channel();
        let gate = std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let mut state = self.shared.0.lock().expect("lock fake core state");
        state.held_gates.push(std::sync::Arc::clone(&gate));
        state
            .queues
            .entry(RouteKey::new(method, path))
            .or_default()
            .push_back(QueuedReply::Held {
                reply,
                arrived: arrived_tx,
                gate: std::sync::Arc::clone(&gate),
            });
        HeldReply {
            arrived: arrived_rx,
            gate,
        }
    }

    /// Snapshot of all non-boilerplate requests recorded so far.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.shared
            .0
            .lock()
            .expect("lock fake core state")
            .recorded
            .clone()
    }

    /// Current index into recorded requests; pass to [`Self::wait_for_request`]
    /// to wait only for requests arriving after this point.
    pub fn request_cursor(&self) -> usize {
        self.shared
            .0
            .lock()
            .expect("lock fake core state")
            .recorded
            .len()
    }

    /// Wait via condvar up to a fixed generous timeout for a matching request at
    /// or after `since`.
    pub fn wait_for_request(&self, since: usize, method: &str, path: &str) -> RecordedRequest {
        let expected_method = method.to_ascii_uppercase();
        let deadline = std::time::Instant::now() + Self::WAIT_TIMEOUT;
        let (lock, condvar) = &*self.shared;
        let mut state = lock.lock().expect("lock fake core state");
        loop {
            if let Some(found) = state.recorded.get(since..).and_then(|slice| {
                slice
                    .iter()
                    .find(|req| req.method == expected_method && req.path == path)
                    .cloned()
            }) {
                return found;
            }
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
                let seen: Vec<String> = state
                    .recorded
                    .iter()
                    .enumerate()
                    .map(|(i, req)| format!("#{i} {} {}", req.method, req.path))
                    .collect();
                panic!(
                    "timed out after {:?} waiting for {expected_method} {path} (since #{since}); recorded: {seen:?}",
                    Self::WAIT_TIMEOUT
                );
            };
            let (next_state, _) = condvar
                .wait_timeout(state, remaining)
                .expect("wait on fake core condvar");
            state = next_state;
        }
    }
}

impl Drop for FakeCore {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        {
            let mut streams = self.peer_streams.0.lock().expect("lock fake core streams");
            streams.stopped = true;
            self.peer_streams.1.notify_all();
        }
        let _ = std::os::unix::net::UnixStream::connect(&self.socket_path);
        if let Some(handle) = self.server.take() {
            let _ = handle.join();
        }
        for sock in std::mem::take(
            &mut *self
                .upgraded_sockets
                .lock()
                .expect("lock fake core upgraded sockets"),
        ) {
            let _ = sock.shutdown(std::net::Shutdown::Both);
        }
        for gate in std::mem::take(
            &mut self
                .shared
                .0
                .lock()
                .expect("lock fake core state")
                .held_gates,
        ) {
            let (lock, condvar) = &*gate;
            let mut released = lock.lock().expect("lock held reply gate");
            *released = true;
            condvar.notify_all();
        }
        let threads: Vec<_> =
            std::mem::take(&mut *self.sse_threads.lock().expect("lock fake core sse threads"));
        for handle in threads {
            let _ = handle.join();
        }
    }
}

struct ServeContext {
    shared: std::sync::Arc<(std::sync::Mutex<ServerState>, std::sync::Condvar)>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    peer_streams: std::sync::Arc<(std::sync::Mutex<PeerStreams>, std::sync::Condvar)>,
    sse_threads: std::sync::Arc<std::sync::Mutex<Vec<std::thread::JoinHandle<()>>>>,
    upgraded_sockets: std::sync::Arc<std::sync::Mutex<Vec<std::os::unix::net::UnixStream>>>,
    identity_body: String,
    health_body: String,
}

fn serve_loop(listener: std::os::unix::net::UnixListener, ctx: ServeContext) {
    use agent_interface_test_support::unix_http;
    use std::io;
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    while !ctx.stop.load(Ordering::Acquire) {
        let stream = match unix_http::accept_until(
            &listener,
            Instant::now() + Duration::from_secs(1),
            "fake core request",
        ) {
            Ok(stream) => stream,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::InvalidInput
                        | io::ErrorKind::BrokenPipe
                ) =>
            {
                continue;
            }
            Err(_) => break,
        };
        if ctx.stop.load(Ordering::Acquire) {
            break;
        }
        handle_connection(stream, &ctx);
    }
}

/// The frame of what a remote terminal prints.
fn output_frame(output: &[u8]) -> String {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let data = STANDARD.encode(output);
    let output = serde_json::json!({"type": "output", "data_b64": data});
    format!("{output}\n")
}

/// The frames of a remote terminal's whole screen.
fn repaint_frames(output: &[u8]) -> String {
    format!("{}{{\"type\":\"repaint_end\"}}\n", output_frame(output))
}

fn handle_connection(mut stream: std::os::unix::net::UnixStream, ctx: &ServeContext) {
    let shared = &ctx.shared;
    let peer_streams = &ctx.peer_streams;
    let sse_threads = &ctx.sse_threads;
    let upgraded_sockets = &ctx.upgraded_sockets;
    let identity_body = ctx.identity_body.as_str();
    let health_body = ctx.health_body.as_str();
    use agent_interface_test_support::unix_http;
    use std::io::{BufRead, BufReader, Write};

    let Ok(raw_headers) = unix_http::read_headers(&mut stream) else {
        return;
    };
    let lower_headers = raw_headers.to_ascii_lowercase();
    let Ok(body) = unix_http::read_body(&mut stream, &lower_headers, FakeCore::MAX_BODY_BYTES)
    else {
        return;
    };
    let Some((method, path, headers)) = parse_request(&raw_headers) else {
        return;
    };

    enum Action {
        Reply(FakeReply),
        Held {
            reply: FakeReply,
            arrived: std::sync::mpsc::Sender<()>,
            gate: ReplyGate,
        },
        Dynamic(RouteHandler),
        HoldPeerStream(String, bool),
        UpgradeRemoteTerminal {
            agent: String,
            access: String,
            cols: u16,
            rows: u16,
            initial_output: Vec<u8>,
            received: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
        },
    }

    let recorded = RecordedRequest {
        method,
        path,
        headers,
        body,
    };

    let (action, defer_record) = {
        let (lock, condvar) = &**shared;
        let mut state = lock.lock().expect("lock fake core state");
        // The roster asks for the running swarms only; a route names the bare list.
        let path = recorded.path.split("?ended_since=").next();
        let key = RouteKey::new(&recorded.method, path.unwrap_or_default());
        let opens = key.method == "POST" && key.path == "/api/terminals/open";
        let changed = opens
            && serde_json::from_slice::<serde_json::Value>(&recorded.body).is_ok_and(|open| {
                let named = open["agent"].as_str().and_then(|a| state.registered.get(a));
                let expected = open["expected_registration_id"].as_str();
                expected.is_some() && named.is_some_and(|now| now.as_deref() != expected)
            });
        let remote_upgrade = if opens && !changed {
            serde_json::from_slice::<serde_json::Value>(&recorded.body)
                .ok()
                .and_then(|v| v["agent"].as_str().map(str::to_owned))
                .and_then(|agent| state.remote_terminals.get(&agent))
                .map(|cfg| Action::UpgradeRemoteTerminal {
                    agent: cfg.agent.clone(),
                    access: cfg.access.clone(),
                    cols: cfg.cols,
                    rows: cfg.rows,
                    initial_output: cfg.initial_output.clone(),
                    received: std::sync::Arc::clone(&cfg.received),
                })
        } else {
            None
        };
        let (action, is_boilerplate) = if state.away {
            let reply = FakeReply::refused(503, "home_moving", "The home is moving.");
            (Action::Reply(reply), false)
        } else if changed {
            let said = "The agent's registration changed.";
            let reply = FakeReply::refused(409, "registration_changed", said);
            (Action::Reply(reply), false)
        } else if let Some(upgrade) = remote_upgrade {
            (upgrade, false)
        } else if let Some(queued) = state.queues.get_mut(&key).and_then(|q| q.pop_front()) {
            let action = match queued {
                QueuedReply::Immediate(reply, gets) => {
                    for (path, get) in gets {
                        let key = RouteKey::new("GET", path);
                        state.route_fns.remove(&key);
                        state.routes.insert(key, get);
                    }
                    Action::Reply(reply)
                }
                QueuedReply::Held {
                    reply,
                    arrived,
                    gate,
                } => Action::Held {
                    reply,
                    arrived,
                    gate,
                },
            };
            (action, false)
        } else if let Some(handler) = state.route_fns.get(&key).cloned() {
            (Action::Dynamic(handler), false)
        } else if let Some(exact) = state.routes.get(&key).cloned() {
            (Action::Reply(exact), false)
        } else if let Some(prefix_reply) = state
            .prefixes
            .iter()
            .filter(|(m, p, _)| *m == key.method && key.path.starts_with(p.as_str()))
            .max_by_key(|(_, p, _)| p.len())
            .map(|(_, _, r)| r.clone())
        {
            (Action::Reply(prefix_reply), false)
        } else if key.method == "GET"
            && matches!(key.path.as_str(), "/api/profile" | "/api/profile/home")
        {
            (Action::Reply(FakeReply::raw(200, identity_body)), true)
        } else if key.method == "GET" && key.path == "/health" {
            (Action::Reply(FakeReply::raw(200, health_body)), true)
        } else if key.method == "GET"
            && (key.path == "/api/stream" || key.path.starts_with("/api/stream?"))
        {
            if state.peer_stream {
                (
                    Action::HoldPeerStream(
                        key.path.clone(),
                        state.manual_hello.as_ref() != Some(&key.path),
                    ),
                    false,
                )
            } else {
                (Action::Reply(FakeReply::raw(404, "")), true)
            }
        } else if opens {
            // As the service answers for an agent without a session.
            let reply = FakeReply::refused(404, "not_found", "The agent has no running session.");
            (Action::Reply(reply), false)
        } else {
            (Action::Reply(FakeReply::raw(404, "")), false)
        };

        let defer_record = matches!(action, Action::Dynamic(_));
        if !is_boilerplate && !defer_record {
            state.recorded.push(recorded.clone());
            condvar.notify_all();
        }
        (action, defer_record)
    };

    let action = match action {
        Action::Dynamic(handler) => {
            let reply = handler(&recorded);
            if defer_record {
                let (lock, condvar) = &**shared;
                let mut state = lock.lock().expect("lock fake core state");
                state.recorded.push(recorded);
                condvar.notify_all();
            }
            Action::Reply(reply)
        }
        other => other,
    };

    match action {
        Action::Dynamic(_) => unreachable!("dynamic handler already resolved"),
        Action::Reply(reply) => {
            let _ = reply.write(&mut stream);
            drop(stream);
        }
        Action::Held {
            reply,
            arrived,
            gate,
        } => {
            if let Ok(handle) = std::thread::Builder::new()
                .name("fake-held-reply".into())
                .spawn(move || {
                    let _ = arrived.send(());
                    let (lock, condvar) = &*gate;
                    let mut released = lock.lock().expect("lock held reply gate");
                    while !*released {
                        released = condvar.wait(released).expect("wait on held reply gate");
                    }
                    let _ = reply.write(&mut stream);
                    drop(stream);
                })
            {
                sse_threads
                    .lock()
                    .expect("lock fake core sse threads")
                    .push(handle);
            }
        }
        Action::UpgradeRemoteTerminal {
            agent,
            access,
            cols,
            rows,
            initial_output,
            received,
        } => {
            // Nobody types for as long as they like. The limit is for requests.
            let _ = stream.set_read_timeout(None);
            if let Ok(closer) = stream.try_clone() {
                upgraded_sockets
                    .lock()
                    .expect("lock fake core upgraded sockets")
                    .push(closer);
            }
            let opened = serde_json::json!({
                "type": "opened",
                "agent": agent,
                "access": access,
                "cols": cols,
                "rows": rows,
            });
            let screen = if initial_output.is_empty() {
                String::new()
            } else {
                repaint_frames(&initial_output)
            };
            let payload = format!(
                "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: agent-interface-terminal-v1\r\n\r\n{opened}\n{screen}"
            );
            // Written beside the requests: the app asks who answers before it reads
            // on, and a long screen waits for that where the socket holds little.
            if let Ok(handle) = std::thread::Builder::new()
                .name("fake-remote-terminal".into())
                .spawn(move || {
                    let _ = stream.write_all(payload.as_bytes());
                    let _ = stream.flush();
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    while let Ok(n) = reader.read_line(&mut line) {
                        if n == 0 {
                            break;
                        }
                        if let Ok(frame) = serde_json::from_str::<serde_json::Value>(&line) {
                            received
                                .lock()
                                .expect("lock remote terminal received frames")
                                .push(frame);
                        }
                        line.clear();
                    }
                })
            {
                sse_threads
                    .lock()
                    .expect("lock fake core sse threads")
                    .push(handle);
            }
        }
        Action::HoldPeerStream(path, hello) => {
            let streams = std::sync::Arc::clone(peer_streams);
            let mut sent = streams
                .0
                .lock()
                .expect("lock fake core streams")
                .start(&path);
            if let Ok(handle) = std::thread::Builder::new()
                .name("fake-peer-sse".into())
                .spawn(move || {
                    let _ = stream.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n",
                    );
                    if hello {
                        let _ = stream.write_all(b"event: hello\ndata: {\"cursor\":\"c1\"}\n\n");
                    }
                    let _ = stream.flush();
                    let mut held = streams.0.lock().expect("lock fake core streams");
                    while !held.stopped {
                        for frame in held.frames[sent..].iter().filter(|frame| frame.is_for(&path)) {
                            let Some(text) = &frame.text else {
                                return;
                            };
                            if stream.write_all(text.as_bytes()).is_err() {
                                held.closed_by_client.push(path.clone());
                                return;
                            }
                        }
                        sent = held.frames.len();
                        held = streams.1.wait(held).expect("wait on fake core streams");
                    }
                })
            {
                sse_threads
                    .lock()
                    .expect("lock fake core sse threads")
                    .push(handle);
            }
        }
    }
}

fn parse_request(
    raw_headers: &str,
) -> Option<(String, String, std::collections::HashMap<String, String>)> {
    let mut lines = raw_headers.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_ascii_uppercase();
    let path = parts.next()?.to_owned();
    let mut headers = std::collections::HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    Some((method, path, headers))
}

#[test]
fn close_pane_preserves_siblings_and_rejects_a_refreshed_target() {
    let directory = tempfile::tempdir().unwrap();
    drop(Store::open_or_create(directory.path()).unwrap());
    let mut store = Store::open_existing_writable(directory.path()).unwrap();
    let mut base = store.load().unwrap();
    let mut model = base.model().clone();
    model.add_tab(None, "/work".into(), true);
    let first = model.pane().unwrap().clone();
    model.split(Direction::Right, "/work".into(), true);
    let closing = model.pane().unwrap().clone();
    assert!(!store.save(&mut base, &model).unwrap().conflict);
    let mut layout = WindowLayout::new(store.load().unwrap());
    let workspace = model.selected.clone();
    let tab = model.tab().unwrap().id.clone();
    let (mut base, proposed) = close_pane_proposal(&layout, &workspace, &tab, &closing).unwrap();
    assert_eq!(layout.model().tab().unwrap().tree.leaves().len(), 2);
    let result = store.save(&mut base, &proposed).unwrap();
    layout.saved(base, &result);
    assert_eq!(layout.model().tab().unwrap().id, tab);
    assert_eq!(layout.model().pane(), Some(&first));
    assert_eq!(store.load().unwrap().model().pane(), Some(&first));
    assert!(close_pane_proposal(&layout, &workspace, &tab, &closing).is_none());
    let (_, proposed) = close_pane_proposal(&layout, &workspace, &tab, &first).unwrap();
    assert!(
        proposed.tab().is_none(),
        "closing the final pane closes its tab"
    );
}

#[test]
fn detaching_and_closing_a_tab_apply_only_after_saving() {
    let directory = tempfile::tempdir().unwrap();
    drop(Store::open_or_create(directory.path()).unwrap());
    let mut store = Store::open_existing_writable(directory.path()).unwrap();
    let mut base = store.load().unwrap();
    let mut model = base.model().clone();
    model.add_tab(None, "/work".into(), true);
    model.attach(Some(Attachment {
        remote_profile: None,
        session: "worker".into(),
        source_socket: Some("/fixture/source".into()),
    }));
    assert!(!store.save(&mut base, &model).unwrap().conflict);
    let mut layout = WindowLayout::new(store.load().unwrap());
    let target = Target {
        connection: None,
        leaf: layout.model().pane().unwrap().clone(),
        directory: Some(directory.path().into()),
        source: Ok("/fixture/source".into()),
    };
    let (mut base, mut proposed) = layout.save_snapshot();
    assert!(target.detach_from(&mut proposed));
    assert!(layout.model().pane().unwrap().attachment.is_some());
    let result = store.save(&mut base, &proposed).unwrap();
    layout.saved(base, &result);
    assert!(layout.model().pane().unwrap().empty);
    assert!(store.load().unwrap().model().pane().unwrap().empty);
    let (mut base, mut proposed) = layout.save_snapshot();
    assert!(proposed.close_tab());
    assert!(layout.model().tab().is_some());
    let result = store.save(&mut base, &proposed).unwrap();
    layout.saved(base, &result);
    assert!(layout.model().tab().is_none());
    assert_eq!(layout.model().workspaces.len(), 1);
    assert!(store.load().unwrap().model().tab().is_none());
}

#[test]
fn an_attachment_proposal_is_displayed_only_after_a_successful_save() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("layouts.db");
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute_batch("CREATE TABLE terminal_layout (id INTEGER PRIMARY KEY, value TEXT)")
        .unwrap();
    let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[{"id":"000000000002","name":"Tab","tree":{"id":"000000000003","direction":"right","first":{"id":"000000000004","agent":null,"empty":true,"cwd":"/tmp","extension":"keep"},"second":{"id":"000000000005","agent":null,"cwd":"/tmp"}},"focus":"000000000004"}],"selected":"000000000002"}],"selected":"000000000001","focus":false}"#;
    connection
        .execute("INSERT INTO terminal_layout VALUES (1, ?1)", [raw])
        .unwrap();
    let mut store = Store::open_existing_writable(directory.path()).unwrap();
    let mut window = WindowLayout::new(store.load().unwrap());
    let destination = AttachmentEdit::capture(window.model()).unwrap();
    window.model_mut().next_pane(1);
    assert_ne!(window.model().pane().unwrap().id, destination.pane);
    let (mut base, proposed) = destination
        .propose(
            &mut window,
            Attachment {
                remote_profile: None,
                session: "worker".into(),
                source_socket: Some("/fixture/source".into()),
            },
        )
        .unwrap();
    assert_eq!(window.model().pane().unwrap().id, destination.pane);
    assert!(
        window.model().pane().unwrap().empty,
        "pre-commit display retains the existing model"
    );
    // An invalid peer document makes saving fail without exposing the proposal.
    connection
        .execute("UPDATE terminal_layout SET value = '{}'", [])
        .unwrap();
    assert!(store.save(&mut base, &proposed).is_err());
    assert!(window.model().pane().unwrap().empty);
    connection
        .execute("UPDATE terminal_layout SET value = ?1", [raw])
        .unwrap();
    let result = store.save(&mut base, &proposed).unwrap();
    assert!(window.model().pane().unwrap().empty);
    assert!(window.saved(base, &result));
    assert_eq!(
        window
            .model()
            .pane()
            .unwrap()
            .attachment
            .as_ref()
            .unwrap()
            .session,
        "worker"
    );
    let saved = store.load().unwrap();
    assert!(saved.raw_json().contains("\"extension\":\"keep\""));
    assert!(!saved.raw_json().contains("\"empty\""));

    // Returning to the captured shell preserves the attachment until commit,
    // even after focus moves, and never redirects to a different pane.
    let menu = TabMenu {
        origin: None,
        ticket: Rc::new(()),
        workspace: window.model().selected.clone(),
        tab: window.model().tab().unwrap().clone(),
        shell: window.model().attachment_target(),
    };
    let attached = window.model().pane().unwrap().clone();
    window.model_mut().next_pane(1);
    let (mut shell_base, shell_model) = menu.shell_proposal(&mut window).unwrap();
    assert_eq!(window.model().pane().unwrap(), &attached);
    assert_eq!(shell_model.pane().unwrap().attachment, None);
    assert_eq!(shell_model.pane().unwrap().id, attached.id);
    assert_eq!(shell_model.pane().unwrap().cwd, attached.cwd);
    let shell_result = store.save(&mut shell_base, &shell_model).unwrap();
    assert_eq!(window.model().pane().unwrap(), &attached);
    assert!(window.saved(shell_base, &shell_result));
    assert_eq!(window.model().pane().unwrap().attachment, None);
    assert!(menu.shell_proposal(&mut window).is_none());
    assert!(
        store
            .load()
            .unwrap()
            .raw_json()
            .contains("\"extension\":\"keep\"")
    );
    let (mut base, mut restored) = window.save_snapshot();
    restored.attach(attached.attachment);
    let result = store.save(&mut base, &restored).unwrap();
    window.saved(base, &result);

    // A later conflict adopts the peer attachment, never the rejected choice.
    let destination = AttachmentEdit::capture(window.model()).unwrap();
    let (mut base, mut proposed) = window.save_snapshot();
    destination.apply(
        &mut proposed,
        Attachment {
            remote_profile: None,
            session: "local".into(),
            source_socket: Some("/fixture/source".into()),
        },
    );
    let mut peer = store.load().unwrap();
    let mut peer_model = peer.model().clone();
    peer_model.attach(Some(Attachment {
        remote_profile: None,
        session: "peer".into(),
        source_socket: Some("/fixture/source".into()),
    }));
    assert!(!store.save(&mut peer, &peer_model).unwrap().conflict);
    let result = store.save(&mut base, &proposed).unwrap();
    assert!(result.conflict);
    assert_eq!(
        window
            .model()
            .pane()
            .unwrap()
            .attachment
            .as_ref()
            .unwrap()
            .session,
        "worker"
    );
    assert!(window.saved(base, &result));
    assert_eq!(
        window
            .model()
            .pane()
            .unwrap()
            .attachment
            .as_ref()
            .unwrap()
            .session,
        "peer"
    );
}

#[test]
fn refresh_keeps_local_navigation_and_read_errors_keep_the_last_good_layout() {
    let path = std::path::Path::new("layouts.db");
    let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[{"id":"000000000002","name":"First","tree":{"id":"000000000003","agent":null},"focus":"000000000003"}],"selected":"000000000002"}],"selected":"000000000001","focus":false}"#;
    let base = Document::parse(raw.into(), path).unwrap();
    let mut saved = base.model().clone();
    saved.add_tab(Some("Second".into()), "/tmp".into(), true);
    let second = saved.tab().unwrap().id.clone();
    saved.choose_tab("000000000002");
    let mut browser = Browser::default();
    let mut other = Browser::default();
    for window in [&mut browser, &mut other] {
        window.apply(Update {
            document: Some(base.with_model(&saved, path).unwrap()),
            error: None,
        });
    }
    browser
        .layout
        .as_mut()
        .unwrap()
        .model_mut()
        .choose_tab(&second);
    let edit = saved.edit_workspace_name().unwrap();
    assert_eq!(
        edit.apply(&mut saved, "Updated workspace"),
        agent_interface_model::RenameOutcome::Applied
    );
    browser.apply(Update {
        document: Some(base.with_model(&saved, path).unwrap()),
        error: None,
    });
    let model = browser.layout.as_ref().unwrap().model();
    assert_eq!(model.workspace().unwrap().name, "Updated workspace");
    assert_eq!(model.tab().unwrap().id, second);
    assert_eq!(
        other.layout.as_ref().unwrap().model().tab().unwrap().id,
        "000000000002"
    );

    let before = model.clone();
    browser.apply(Update {
        document: None,
        error: Some(Error {
            path: path.into(),
            detail: "fixture read failure".into(),
        }),
    });
    assert_eq!(browser.layout.as_ref().unwrap().model(), &before);
    assert!(
        browser
            .error
            .as_ref()
            .unwrap()
            .contains("fixture read failure")
    );
    browser.apply(Update {
        document: Some(base.with_model(&saved, path).unwrap()),
        error: None,
    });
    assert!(browser.error.is_none());
    assert_eq!(
        browser.layout.as_ref().unwrap().model().tab().unwrap().id,
        second
    );
}

/// Enable cross-thread wakes from real OS threads (e.g. background saves,
/// `input_queue`, or FakeCore-backed workers).
///
/// Calling `allow_parking()` sets `gpui-pre-scheduler`'s `parking_allowed_once`
/// flag, which disables cross-thread `assert_correct_thread`, while immediately
/// calling `forbid_parking()` keeps `run_until_parked()` draining runnable work
/// without advancing simulated time.
pub(crate) fn allow_external_wakes(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    cx.executor().forbid_parking();
}

/// Whether the button `selector` was last drawn with a fill of its own, as one
/// that is ready has. One that is off has none, only what it lies on.
pub(crate) fn is_filled(selector: &'static str, cx: &mut gpui::VisualTestContext) -> bool {
    let button = cx.debug_bounds(selector).expect(selector);
    cx.update(|window, _| {
        let scale = window.scale_factor();
        let middle = button.center().scale(scale);
        // What it lies on reaches past its corner.
        let outside = (button.origin - gpui::point(gpui::px(2.0), gpui::px(2.0))).scale(scale);
        window.painted_quads().iter().any(|quad| {
            quad.bounds.contains(&middle)
                && !quad.bounds.contains(&outside)
                && quad.background.as_solid().is_some_and(|fill| fill.a > 0.0)
        })
    })
}

/// Shared GPUI test harness mounting a real [`Browser`] backed by an isolated
/// [`Store`] tempdir and optional [`FakeCore`] + [`LiveAgents`].
/// Press and let go at `at`, with `between` in the middle and nothing drawn since.
pub(super) fn click_around(
    vcx: &mut gpui::VisualTestContext,
    at: gpui::Point<gpui::Pixels>,
    between: impl FnOnce(),
) {
    let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::none());
    vcx.simulate_mouse_move(at, None, modifiers);
    vcx.update(|window, cx| {
        let down = gpui::MouseDownEvent {
            button,
            position: at,
            modifiers,
            click_count: 1,
            first_mouse: false,
        };
        window.dispatch_event(gpui::PlatformInput::MouseDown(down), cx);
        between();
        let up = gpui::MouseUpEvent {
            button,
            position: at,
            modifiers,
            click_count: 1,
        };
        window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
    });
    vcx.run_until_parked();
}

pub(super) struct BrowserHarness {
    pub dir: tempfile::TempDir,
    pub server: Option<FakeCore>,
    pub agents: Option<super::agent_status::LiveAgents>,
    pub window: gpui::WindowHandle<Browser>,
}

impl BrowserHarness {
    pub fn start(
        bound_label: Option<&str>,
        empty_pane: bool,
        snapshot: agent_interface_roster::Snapshot,
        cx: &mut gpui::TestAppContext,
    ) -> (Self, gpui::VisualTestContext) {
        Self::start_on(bound_label.map(FakeCore::start), empty_pane, snapshot, cx)
    }

    /// [`Self::start`] on a fake Core already started.
    pub fn start_on(
        server: Option<FakeCore>,
        empty_pane: bool,
        snapshot: agent_interface_roster::Snapshot,
        cx: &mut gpui::TestAppContext,
    ) -> (Self, gpui::VisualTestContext) {
        // Browser saves on a background executor and starts a Library watcher
        // OS thread on completion; keeping parking allowed permits cross-thread
        // wakes without advancing repeating view timers during teardown.
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        drop(Store::open_or_create(dir.path()).unwrap());

        let server = server.inspect(|server| {
            server.route(
                "GET",
                "/api/agents",
                FakeReply::ok(serde_json::json!({ "items": [] })),
            );
            server.route(
                "GET",
                "/api/documents?limit=100",
                FakeReply::ok(serde_json::json!({
                    "items": [],
                    "has_more": false,
                    "next_before_id": null,
                })),
            );
            server.route(
                "GET",
                "/api/sheets?limit=50",
                FakeReply::ok(serde_json::json!({
                    "items": [],
                    "next_cursor": null,
                })),
            );
        });

        let mut store = Store::open_existing_writable(dir.path()).unwrap();
        let mut base = store.load().unwrap();
        let mut model = base.model().clone();
        model.add_tab(Some("First".into()), "/work".into(), empty_pane);
        if let Some(server) = &server {
            model.workspaces[0].profile_id = Some(server.profile_id().to_owned());
        }
        assert!(!store.save(&mut base, &model).unwrap().conflict);

        let mut browser = Browser {
            layout: Some(WindowLayout::new(store.load().unwrap())),
            directory: Some(dir.path().to_owned()),
            ..Default::default()
        };
        let mut agents_out = None;
        if let Some(server) = &server {
            let conn = server.connection();
            let space = browser.layout.as_ref().unwrap().model().workspaces[0].clone();
            assert!(browser.workspace_profiles.bind(&space, conn.clone()));
            let agents =
                super::agent_status::LiveAgents::for_identity(conn.identity().clone(), snapshot);
            browser
                .workspace_rosters
                .insert(space.id.clone(), (conn.connection_key(), agents.clone()));
            agents_out = Some(agents);
        }

        let window = cx.add_window(move |_, cx| {
            browser.navigation = Some(cx.focus_handle());
            browser
        });
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        vcx.refresh().unwrap();

        (
            Self {
                dir,
                server,
                agents: agents_out,
                window,
            },
            vcx,
        )
    }

    pub fn wait_until(&self, vcx: &mut gpui::VisualTestContext, check: impl Fn(&Browser) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            vcx.refresh().expect("Browser window refresh failed");
            if self.window.read_with(vcx, |b, _| check(b)).unwrap() {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for Browser"
            );
            std::thread::yield_now();
        }
    }

    pub fn wait_for_save(&self, vcx: &mut gpui::VisualTestContext) {
        self.wait_until(vcx, |b| !b.saving);
    }

    pub fn reload_model(&self) -> Layout {
        let store = Store::open_existing_writable(self.dir.path()).unwrap();
        store.load().unwrap().model().clone()
    }

    pub fn close(self, vcx: &mut gpui::VisualTestContext) {
        self.window
            .update(vcx, |browser, window, cx| {
                browser.stop_reader(cx);
                for (chooser, _) in browser.new_panes.values() {
                    chooser.update(cx, |chooser, cx| chooser.set_visible(false, cx));
                }
                browser.new_panes.clear();
                browser.views.clear();
                window.remove_window();
            })
            .expect("Browser window close update failed");
        vcx.run_until_parked();
        drop(self.server);
        drop(self.dir);
    }
}

#[gpui::test]
fn page_focus_event_closes_open_bar_menu(cx: &mut gpui::TestAppContext) {
    let (harness, mut vcx) = BrowserHarness::start(
        Some("bar-menu-page-focus"),
        true,
        agent_interface_roster::Snapshot::default(),
        cx,
    );
    let leaf = harness.reload_model().pane().unwrap().id.clone();
    harness
        .window
        .update(&mut vcx, |browser, window, cx| {
            let view = View {
                feed: Some(views::Section::Documents),
                ..View::of(agent_interface_model::ViewKind::Reports)
            };
            assert!(browser.open_view(&leaf, view, window, cx));
        })
        .unwrap();
    harness.wait_until(&mut vcx, |browser| browser.views.contains_key(&leaf));
    let view = harness
        .window
        .read_with(&vcx, |browser, _| browser.views[&leaf].0.clone())
        .unwrap();

    vcx.update(|_, cx| {
        view.update(cx, |pane, cx| {
            pane.occlude_web(false);
            pane.open_bar_menu_for_test(cx);
        });
    });
    vcx.run_until_parked();
    assert!(
        view.read_with(&vcx, |pane, cx| pane.has_bar_menu_open_for_test(cx)),
        "More should be open before page focus"
    );
    vcx.update(|_, cx| {
        view.update(cx, |_, cx| cx.emit(views::ViewEvent::Focus));
    });
    vcx.run_until_parked();
    assert!(
        !view.read_with(&vcx, |pane, cx| pane.has_bar_menu_open_for_test(cx)),
        "More should close when a shown page reports ViewEvent::Focus"
    );

    harness.close(&mut vcx);
}
