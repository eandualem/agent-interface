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

    pub fn drive_until_request_prefix(
        &mut self,
        since: usize,
        method: &str,
        prefix: &str,
    ) -> RecordedRequest {
        drive_until_request_prefix(
            &self.backbone,
            &mut self.visual,
            since,
            method,
            prefix,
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

/// Pump GPUI's `VisualTestContext` while waiting for a recorded request whose
/// path starts with `prefix` at or after `since`.
pub(super) fn drive_until_request_prefix(
    backbone: &FakeBackbone,
    visual: &mut VisualTestContext,
    since: usize,
    method: &str,
    prefix: &str,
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
                "timed out after {timeout:?} waiting for {expected_method} {prefix}* (since #{since}); recorded: {seen:?}"
            );
        }
        thread::yield_now();
    }
}
