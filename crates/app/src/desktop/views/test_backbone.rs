//! GPUI test-window helpers over the shared [`crate::desktop::tests::FakeBackbone`].

use std::{
    cell::RefCell,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

use agent_interface_core::View;
use gpui::{VisualTestContext, WindowHandle};

use crate::desktop::agent_status::{LiveAgents, start_bound};

pub(super) use crate::desktop::tests::{FakeBackbone, FakeReply, RecordedRequest};

/// Bounded timeout used by deterministic view test waits.
pub(super) const TEST_TIMEOUT: Duration = Duration::from_secs(5);

/// Empty workspace folder callback for [`super::ViewPane`] tests.
pub(super) fn test_folders() -> super::Folders {
    Rc::new(|_| Vec::new())
}

/// Open a GPUI test window with `allow_parking()` enabled so real OS I/O worker
/// threads (`BoundContentSource`, `BoundRosterSource`, `BrowserStream`,
/// `join_requests::Requests`) can wake GPUI channels without tripping
/// `TestScheduler`'s single-thread determinism assertion.
pub(super) fn open_window<V: gpui::Render + 'static>(
    cx: &mut gpui::TestAppContext,
    build: impl FnOnce(&mut gpui::Window, &mut gpui::Context<V>) -> V,
) -> (WindowHandle<V>, VisualTestContext) {
    cx.executor().allow_parking();
    let window = cx.add_window(build);
    let visual = VisualTestContext::from_window(window.into(), cx);
    (window, visual)
}

/// Draw the test window and settle any frame-scheduled tasks.
pub(super) fn draw_window(visual: &mut VisualTestContext) {
    visual.refresh().expect("refresh test window");
    visual.run_until_parked();
}

/// Pump GPUI's `VisualTestContext` (which drives `TestDispatcher` tasks
/// spawned via `cx.background_executor()`) while waiting for a matching request
/// recorded by `backbone` from either GPUI tasks or OS worker threads.
pub(super) fn drive_until_request(
    backbone: &FakeBackbone,
    visual: &mut VisualTestContext,
    since: usize,
    method: &str,
    path: &str,
    timeout: Duration,
) -> RecordedRequest {
    let expected_method = method.to_ascii_uppercase();
    let deadline = Instant::now() + timeout;
    loop {
        visual.run_until_parked();
        let recorded = backbone.requests();
        if let Some(found) = recorded.get(since..).and_then(|slice| {
            slice
                .iter()
                .find(|req| req.method == expected_method && req.path == path)
                .cloned()
        }) {
            return found;
        }
        if Instant::now() >= deadline {
            let seen: Vec<String> = recorded
                .iter()
                .enumerate()
                .map(|(i, req)| format!("#{i} {} {}", req.method, req.path))
                .collect();
            panic!(
                "timed out after {timeout:?} waiting for {expected_method} {path} (since #{since}); recorded: {seen:?}"
            );
        }
        thread::yield_now();
    }
}

/// Pump GPUI's test executors until `ready` returns true, with a bounded timeout
/// and no `thread::sleep`.
pub(super) fn wait_until<V: gpui::Render + 'static>(
    visual: &mut VisualTestContext,
    window: WindowHandle<V>,
    timeout: Duration,
    mut ready: impl FnMut(&V, &gpui::App) -> bool,
) {
    let deadline = Instant::now() + timeout;
    loop {
        visual.run_until_parked();
        let done = window
            .read_with(visual, |view, cx| ready(view, cx))
            .expect("test window still open");
        if done {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {timeout:?} waiting for GPUI view condition"
        );
        thread::yield_now();
    }
}

/// Remove a GPUI test window cleanly so entities and tasks drop before
/// `#[gpui::test]` teardown runs `run_until_parked`.
pub(super) fn close_window<V: gpui::Render + 'static>(
    visual: &mut VisualTestContext,
    window: WindowHandle<V>,
) {
    let _ = window.update(visual, |_, window, _| window.remove_window());
    visual.run_until_parked();
}

/// Shared harness for [`super::ViewPane`] GPUI tests backed by [`FakeBackbone`].
/// Owns the fake server, bound roster source, GPUI window, captured [`super::ViewEvent`]s,
/// and deterministic teardown in [`Self::finish`].
pub(super) struct BoundViewHarness {
    pub backbone: FakeBackbone,
    agents: LiveAgents,
    pub window: WindowHandle<super::ViewPane>,
    pub visual: VisualTestContext,
    pub events: Rc<RefCell<Vec<super::ViewEvent>>>,
}

impl BoundViewHarness {
    /// Start a fake Backbone with `setup` routes, open a bound [`super::ViewPane`] for `view`,
    /// run `configure` before activating visibility, subscribe to its [`super::ViewEvent`]s,
    /// and activate visibility.
    fn open_configured(
        label: &str,
        view: View,
        setup: impl FnOnce(&FakeBackbone),
        configure: impl FnOnce(
            &mut super::ViewPane,
            &mut gpui::Window,
            &mut gpui::Context<super::ViewPane>,
        ),
        cx: &mut gpui::TestAppContext,
    ) -> Self {
        let backbone = FakeBackbone::start(label);
        backbone.route(
            "GET",
            "/api/agents",
            FakeReply::ok(serde_json::json!({ "items": [], "agents": [] })),
        );
        backbone.route(
            "GET",
            "/api/join-requests",
            FakeReply::ok(serde_json::json!({ "items": [] })),
        );
        setup(&backbone);
        let connection = backbone.connection();
        let agents_slot: Rc<RefCell<Option<LiveAgents>>> = Rc::new(RefCell::new(None));
        let agents_out = agents_slot.clone();
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        let (window, mut visual) = open_window(cx, move |window, cx| {
            let agents = start_bound(connection.clone(), cx).expect("bound agents");
            *agents_out.borrow_mut() = Some(agents.clone());
            let mut pane = super::ViewPane::new_bound(
                view,
                connection,
                None,
                agents,
                test_folders(),
                window,
                cx,
            );
            let entity = cx.entity();
            cx.subscribe(&entity, move |_, _, event: &super::ViewEvent, _| {
                sink.borrow_mut().push(match event {
                    super::ViewEvent::OpenBeside(view) => {
                        super::ViewEvent::OpenBeside(view.clone())
                    }
                    super::ViewEvent::OpenLinkBeside(link) => {
                        super::ViewEvent::OpenLinkBeside(link.clone())
                    }
                    super::ViewEvent::RunView(name) => super::ViewEvent::RunView(name.clone()),
                    super::ViewEvent::Focus => super::ViewEvent::Focus,
                    super::ViewEvent::WatchBrowser(watch) => {
                        super::ViewEvent::WatchBrowser(watch.clone())
                    }
                    super::ViewEvent::Leave => super::ViewEvent::Leave,
                });
            })
            .detach();
            configure(&mut pane, window, cx);
            pane
        });
        let agents = agents_slot.borrow_mut().take().expect("agents initialized");
        window
            .update(&mut visual, |pane, _, cx| {
                let _ = pane.set_visible(true, false, cx);
                pane.wake(cx);
            })
            .expect("activate view pane");
        Self {
            backbone,
            agents,
            window,
            visual,
            events,
        }
    }

    /// Start a fake Backbone with `setup` routes, open a bound [`super::ViewPane`] for `view`,
    /// subscribe to its [`super::ViewEvent`]s, and activate visibility.
    pub fn open(
        label: &str,
        view: View,
        setup: impl FnOnce(&FakeBackbone),
        cx: &mut gpui::TestAppContext,
    ) -> Self {
        Self::open_configured(label, view, setup, |_, _, _| {}, cx)
    }

    /// Open `View::Reports` directly onto `section` before starting visibility polling.
    pub fn open_section(
        label: &str,
        section: super::Section,
        setup: impl FnOnce(&FakeBackbone),
        cx: &mut gpui::TestAppContext,
    ) -> Self {
        Self::open_configured(
            label,
            View::of(agent_interface_core::ViewKind::Reports),
            setup,
            move |pane, window, cx| pane.open_section(section, window, cx),
            cx,
        )
    }

    pub fn draw(&mut self) {
        draw_window(&mut self.visual);
    }

    pub fn update<R>(
        &mut self,
        f: impl FnOnce(
            &mut super::ViewPane,
            &mut gpui::Window,
            &mut gpui::Context<super::ViewPane>,
        ) -> R,
    ) -> R {
        self.window
            .update(&mut self.visual, f)
            .expect("test window open")
    }

    pub fn read<R>(&self, f: impl FnOnce(&super::ViewPane, &gpui::App) -> R) -> R {
        self.window
            .read_with(&self.visual, f)
            .expect("test window open")
    }

    pub fn wait_until(&mut self, mut ready: impl FnMut(&super::ViewPane, &gpui::App) -> bool) {
        let deadline = Instant::now() + TEST_TIMEOUT;
        loop {
            self.visual.run_until_parked();
            let done = self
                .window
                .read_with(&self.visual, |view, cx| ready(view, cx))
                .expect("test window still open");
            if done {
                return;
            }
            if Instant::now() >= deadline {
                let error = self.read(|pane, _| pane.error);
                let seen: Vec<String> = self
                    .backbone
                    .requests()
                    .into_iter()
                    .map(|req| format!("{} {}", req.method, req.path))
                    .collect();
                panic!(
                    "timed out after {TEST_TIMEOUT:?} waiting for ViewPane condition; pane.error={error:?}; recorded={seen:?}"
                );
            }
            thread::yield_now();
        }
    }

    pub fn drive_until_request(
        &mut self,
        since: usize,
        method: &str,
        path: &str,
    ) -> RecordedRequest {
        drive_until_request(
            &self.backbone,
            &mut self.visual,
            since,
            method,
            path,
            TEST_TIMEOUT,
        )
    }

    /// Stop polling, remove the window, drop background roster workers, and shut down
    /// the fake Backbone server before `#[gpui::test]` teardown runs `run_until_parked`.
    pub fn finish(mut self) {
        let _ = self.window.update(&mut self.visual, |pane, _, cx| {
            let _ = pane.set_visible(false, true, cx);
        });
        close_window(&mut self.visual, self.window);
        drop(self.agents);
        self.visual.run_until_parked();
        drop(self.backbone);
    }
}

#[derive(Default)]
struct StreamState {
    exact: std::collections::HashMap<(String, String), FakeReply>,
    prefixes: Vec<(String, String, FakeReply)>,
    recorded: Vec<RecordedRequest>,
    peer_stream: bool,
}

/// Prefix-routing and SSE-capable fake Agent Backbone server for views with
/// dynamic timestamp query strings (Usage, Interactions, Activity) or live
/// peer SSE invalidation streams (Connections).
pub(super) struct StreamBackbone {
    socket_path: std::path::PathBuf,
    connection: agent_interface_roster::profiles::Connection,
    shared: std::sync::Arc<std::sync::Mutex<StreamState>>,
    stop: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    server: Option<thread::JoinHandle<()>>,
    sse_threads: std::sync::Arc<std::sync::Mutex<Vec<thread::JoinHandle<()>>>>,
    _dir: tempfile::TempDir,
}

impl StreamBackbone {
    pub fn start(label: &str) -> Self {
        use agent_interface_roster::profiles::{MINIMUM_BACKBONE, Profile};
        use agent_interface_test_support::unix_http;
        use serde_json::json;
        use std::sync::{Arc, Condvar, Mutex};

        let dir = tempfile::tempdir().expect("create stream backbone tempdir");
        let (socket_path, listener) =
            unix_http::bind_private(dir.path(), "api.sock").expect("bind stream backbone socket");
        let profile_id = format!("profile-{label}");
        let version = MINIMUM_BACKBONE.to_string();
        let identity = json!({
            "protocol_version": 2,
            "backbone_version": version,
            "profile_id": profile_id,
            "display_name": label,
            "instance_id": format!("instance-{label}"),
            "machine": {"id": format!("machine-{label}"), "name": "laptop"},
            "home": true,
        });
        let entry = json!({
            "state": "serving",
            "protocol_version": 2,
            "backbone_version": identity["backbone_version"],
            "profile_id": identity["profile_id"],
            "display_name": label,
            "instance_id": identity["instance_id"],
            "machine": identity["machine"],
            "home": true,
            "socket": socket_path,
            "tmux_socket": dir.path().join("tmux.sock"),
            "credential_reference": {"type": "socket"},
        });
        let profile =
            Profile::parse(&serde_json::to_vec(&entry).expect("serialize stream profile"))
                .expect("parse stream profile");

        let shared = Arc::new(Mutex::new(StreamState::default()));
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let sse_threads = Arc::new(Mutex::new(Vec::new()));

        let server_shared = Arc::clone(&shared);
        let server_stop = Arc::clone(&stop);
        let server_sse = Arc::clone(&sse_threads);
        let identity_body = identity.to_string();
        let health_body = json!({"version": MINIMUM_BACKBONE.to_string()}).to_string();

        let server = thread::Builder::new()
            .name(format!("stream-backbone-{label}"))
            .spawn(move || {
                stream_serve_loop(
                    listener,
                    server_shared,
                    server_stop,
                    server_sse,
                    identity_body,
                    health_body,
                );
            })
            .expect("spawn stream backbone server");

        let connection = profile.connect().expect("connect to stream backbone");
        Self {
            socket_path,
            connection,
            shared,
            stop,
            server: Some(server),
            sse_threads,
            _dir: dir,
        }
    }

    pub fn connection(&self) -> agent_interface_roster::profiles::Connection {
        self.connection.clone()
    }

    pub fn enable_peer_stream(&self) {
        self.shared.lock().unwrap().peer_stream = true;
    }

    pub fn route(&self, method: &str, path: &str, reply: FakeReply) {
        self.shared
            .lock()
            .unwrap()
            .exact
            .insert((method.to_ascii_uppercase(), path.to_owned()), reply);
    }

    pub fn route_prefix(&self, method: &str, prefix: &str, reply: FakeReply) {
        let method = method.to_ascii_uppercase();
        let mut state = self.shared.lock().unwrap();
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

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.shared.lock().unwrap().recorded.clone()
    }
}

impl Drop for StreamBackbone {
    fn drop(&mut self) {
        {
            let mut stopped = self.stop.0.lock().unwrap();
            *stopped = true;
            self.stop.1.notify_all();
        }
        let _ = std::os::unix::net::UnixStream::connect(&self.socket_path);
        if let Some(handle) = self.server.take() {
            let _ = handle.join();
        }
        let threads: Vec<_> = std::mem::take(&mut *self.sse_threads.lock().unwrap());
        for handle in threads {
            let _ = handle.join();
        }
    }
}

fn stream_serve_loop(
    listener: std::os::unix::net::UnixListener,
    shared: std::sync::Arc<std::sync::Mutex<StreamState>>,
    stop: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    sse_threads: std::sync::Arc<std::sync::Mutex<Vec<thread::JoinHandle<()>>>>,
    identity_body: String,
    health_body: String,
) {
    use agent_interface_test_support::unix_http;
    use std::io::{self, Write};

    while !*stop.0.lock().unwrap() {
        let mut stream = match unix_http::accept_until(
            &listener,
            Instant::now() + Duration::from_secs(1),
            "stream backbone request",
        ) {
            Ok(stream) => stream,
            Err(error) if error.kind() == io::ErrorKind::TimedOut => continue,
            Err(_) => break,
        };
        if *stop.0.lock().unwrap() {
            break;
        }
        let Ok(raw_headers) = unix_http::read_headers(&mut stream) else {
            continue;
        };
        let lower_headers = raw_headers.to_ascii_lowercase();
        let Ok(body) = unix_http::read_body(&mut stream, &lower_headers, 1024 * 1024) else {
            continue;
        };
        let Some((method, path, headers)) = parse_http_headers(&raw_headers) else {
            continue;
        };
        let peer_stream_request = method == "GET"
            && path.starts_with("/api/stream")
            && shared.lock().unwrap().peer_stream;
        if peer_stream_request {
            let stop_sse = std::sync::Arc::clone(&stop);
            if let Ok(handle) = thread::Builder::new().name("fake-peer-sse".into()).spawn(move || {
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\nevent: hello\ndata: {\"cursor\":\"c1\"}\n\n",
                );
                let _ = stream.flush();
                let mut guard = stop_sse.0.lock().unwrap();
                while !*guard {
                    guard = stop_sse.1.wait(guard).unwrap();
                }
            }) {
                sse_threads.lock().unwrap().push(handle);
            }
            continue;
        }

        let (reply, is_boilerplate) = {
            let state = shared.lock().unwrap();
            let key = (method.clone(), path.clone());
            if let Some(exact) = state.exact.get(&key).cloned() {
                (exact, false)
            } else if let Some(prefix_reply) = state
                .prefixes
                .iter()
                .filter(|(m, p, _)| *m == method && path.starts_with(p.as_str()))
                .max_by_key(|(_, p, _)| p.len())
                .map(|(_, _, r)| r.clone())
            {
                (prefix_reply, false)
            } else if method == "GET" && path == "/api/profile" {
                (FakeReply::raw(200, &identity_body), true)
            } else if method == "GET" && path == "/health" {
                (FakeReply::raw(200, &health_body), true)
            } else if method == "GET" && (path == "/api/stream" || path.starts_with("/api/stream?"))
            {
                (FakeReply::raw(404, ""), true)
            } else {
                (FakeReply::raw(404, ""), false)
            }
        };

        let _ = unix_http::write_response(&mut stream, reply.status, &reply.body);
        drop(stream);

        if !is_boilerplate {
            shared.lock().unwrap().recorded.push(RecordedRequest {
                method,
                path,
                headers,
                body,
            });
        }
    }
}

fn parse_http_headers(
    raw: &str,
) -> Option<(String, String, std::collections::HashMap<String, String>)> {
    let mut lines = raw.split("\r\n");
    let mut parts = lines.next()?.split_whitespace();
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

/// Shared harness for [`super::ViewPane`] GPUI tests backed by [`StreamBackbone`].
pub(super) struct StreamViewHarness {
    pub backbone: StreamBackbone,
    agents: LiveAgents,
    pub window: WindowHandle<super::ViewPane>,
    pub visual: VisualTestContext,
}

impl StreamViewHarness {
    fn open_configured(
        label: &str,
        view: View,
        setup: impl FnOnce(&StreamBackbone),
        configure: impl FnOnce(
            &mut super::ViewPane,
            &mut gpui::Window,
            &mut gpui::Context<super::ViewPane>,
        ),
        cx: &mut gpui::TestAppContext,
    ) -> Self {
        let backbone = StreamBackbone::start(label);
        backbone.route(
            "GET",
            "/api/agents",
            FakeReply::ok(serde_json::json!({ "items": [], "agents": [] })),
        );
        backbone.route(
            "GET",
            "/api/join-requests",
            FakeReply::ok(serde_json::json!({ "items": [] })),
        );
        setup(&backbone);
        let connection = backbone.connection();
        let agents_slot: Rc<RefCell<Option<LiveAgents>>> = Rc::new(RefCell::new(None));
        let agents_out = agents_slot.clone();
        let (window, mut visual) = open_window(cx, move |window, cx| {
            let agents = start_bound(connection.clone(), cx).expect("bound agents");
            *agents_out.borrow_mut() = Some(agents.clone());
            let mut pane = super::ViewPane::new_bound(
                view,
                connection,
                None,
                agents,
                test_folders(),
                window,
                cx,
            );
            configure(&mut pane, window, cx);
            pane
        });
        let agents = agents_slot.borrow_mut().take().expect("agents initialized");
        window
            .update(&mut visual, |pane, _, cx| {
                let _ = pane.set_visible(true, false, cx);
                pane.wake(cx);
            })
            .expect("activate stream view pane");
        Self {
            backbone,
            agents,
            window,
            visual,
        }
    }

    pub fn open(
        label: &str,
        view: View,
        setup: impl FnOnce(&StreamBackbone),
        cx: &mut gpui::TestAppContext,
    ) -> Self {
        Self::open_configured(label, view, setup, |_, _, _| {}, cx)
    }

    pub fn open_section(
        label: &str,
        section: super::Section,
        setup: impl FnOnce(&StreamBackbone),
        cx: &mut gpui::TestAppContext,
    ) -> Self {
        Self::open_configured(
            label,
            View::of(agent_interface_core::ViewKind::Reports),
            setup,
            move |pane, window, cx| pane.open_section(section, window, cx),
            cx,
        )
    }

    pub fn draw(&mut self) {
        draw_window(&mut self.visual);
    }

    pub fn update<R>(
        &mut self,
        f: impl FnOnce(
            &mut super::ViewPane,
            &mut gpui::Window,
            &mut gpui::Context<super::ViewPane>,
        ) -> R,
    ) -> R {
        self.window
            .update(&mut self.visual, f)
            .expect("test window open")
    }

    pub fn read<R>(&self, f: impl FnOnce(&super::ViewPane, &gpui::App) -> R) -> R {
        self.window
            .read_with(&self.visual, f)
            .expect("test window open")
    }

    pub fn wait_until(&mut self, mut ready: impl FnMut(&super::ViewPane, &gpui::App) -> bool) {
        let deadline = Instant::now() + TEST_TIMEOUT;
        loop {
            self.visual.run_until_parked();
            let done = self
                .window
                .read_with(&self.visual, |view, cx| ready(view, cx))
                .expect("test window still open");
            if done {
                return;
            }
            if Instant::now() >= deadline {
                let error = self.read(|pane, _| pane.error);
                let seen: Vec<String> = self
                    .backbone
                    .requests()
                    .into_iter()
                    .map(|req| format!("{} {}", req.method, req.path))
                    .collect();
                panic!(
                    "timed out after {TEST_TIMEOUT:?} waiting for StreamViewPane condition; pane.error={error:?}; recorded={seen:?}"
                );
            }
            thread::yield_now();
        }
    }

    pub fn drive_until_prefix(
        &mut self,
        since: usize,
        method: &str,
        prefix: &str,
    ) -> RecordedRequest {
        let expected_method = method.to_ascii_uppercase();
        let deadline = Instant::now() + TEST_TIMEOUT;
        loop {
            self.visual.run_until_parked();
            let recorded = self.backbone.requests();
            if let Some(found) = recorded.get(since..).and_then(|slice| {
                slice
                    .iter()
                    .find(|req| req.method == expected_method && req.path.starts_with(prefix))
                    .cloned()
            }) {
                return found;
            }
            if Instant::now() >= deadline {
                let seen: Vec<String> = recorded
                    .iter()
                    .enumerate()
                    .map(|(i, req)| format!("#{i} {} {}", req.method, req.path))
                    .collect();
                panic!(
                    "timed out after {TEST_TIMEOUT:?} waiting for {expected_method} {prefix}* (since #{since}); recorded: {seen:?}"
                );
            }
            thread::yield_now();
        }
    }

    pub fn finish(mut self) {
        let _ = self.window.update(&mut self.visual, |pane, _, cx| {
            let _ = pane.set_visible(false, true, cx);
        });
        close_window(&mut self.visual, self.window);
        drop(self.agents);
        self.visual.run_until_parked();
        drop(self.backbone);
    }
}
