//! GPUI test-window helpers over the shared [`crate::desktop::tests::FakeCore`].

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

use agent_interface_model::View;
use gpui::{VisualTestContext, WindowHandle};

use crate::desktop::agent_status::{LiveAgents, start_bound};

pub(super) use crate::desktop::tests::{FakeCore, FakeReply, RecordedRequest};

/// Bounded timeout used by deterministic view test waits.
pub(super) const TEST_TIMEOUT: Duration = Duration::from_secs(5);

/// Count the changes an entity announces, independently of window repaints.
pub(super) fn notifications<T: 'static>(
    entity: &gpui::Entity<T>,
    cx: &mut gpui::App,
) -> Rc<Cell<usize>> {
    let count = Rc::new(Cell::new(0));
    let seen = count.clone();
    cx.observe(entity, move |_, _| seen.set(seen.get() + 1))
        .detach();
    count
}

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
    visual.update(|window, _| window.refresh());
    visual.run_until_parked();
}

fn drive_until_matching(
    core: &FakeCore,
    visual: &mut VisualTestContext,
    since: usize,
    method: &str,
    description: &str,
    timeout: Duration,
    mut matches_path: impl FnMut(&str) -> bool,
) -> RecordedRequest {
    let expected_method = method.to_ascii_uppercase();
    let deadline = Instant::now() + timeout;
    loop {
        visual.run_until_parked();
        let recorded = core.requests();
        if let Some(found) = recorded.get(since..).and_then(|slice| {
            slice
                .iter()
                .find(|req| req.method == expected_method && matches_path(&req.path))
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
                "timed out after {timeout:?} waiting for {expected_method} {description} (since #{since}); recorded: {seen:?}"
            );
        }
        thread::yield_now();
    }
}

/// Pump GPUI's `VisualTestContext` (which drives `TestDispatcher` tasks
/// spawned via `cx.background_executor()`) while waiting for a matching request
/// recorded by `agent-interface` from either GPUI tasks or OS worker threads.
pub(super) fn drive_until_request(
    core: &FakeCore,
    visual: &mut VisualTestContext,
    since: usize,
    method: &str,
    path: &str,
    timeout: Duration,
) -> RecordedRequest {
    drive_until_matching(core, visual, since, method, path, timeout, |actual| {
        actual == path
    })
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

/// Shared harness for [`super::ViewPane`] GPUI tests backed by [`FakeCore`].
/// Owns the fake server, bound roster source, GPUI window, captured [`super::ViewEvent`]s,
/// and deterministic teardown in [`Self::finish`].
pub(super) struct BoundViewHarness {
    pub core: FakeCore,
    agents: LiveAgents,
    pub window: WindowHandle<super::ViewPane>,
    pub visual: VisualTestContext,
    pub events: Rc<RefCell<Vec<super::ViewEvent>>>,
}

impl BoundViewHarness {
    /// Start a fake Core with `setup` routes, open a bound [`super::ViewPane`] for `view`,
    /// run `configure` before activating visibility, subscribe to its [`super::ViewEvent`]s,
    /// and activate visibility.
    pub fn open_configured(
        label: &str,
        view: View,
        setup: impl FnOnce(&FakeCore),
        configure: impl FnOnce(
            &mut super::ViewPane,
            &mut gpui::Window,
            &mut gpui::Context<super::ViewPane>,
        ),
        cx: &mut gpui::TestAppContext,
    ) -> Self {
        Self::open_on(FakeCore::start(label), view, setup, configure, cx)
    }

    /// [`Self::open_configured`] on a fake Core already started.
    pub fn open_on(
        core: FakeCore,
        view: View,
        setup: impl FnOnce(&FakeCore),
        configure: impl FnOnce(
            &mut super::ViewPane,
            &mut gpui::Window,
            &mut gpui::Context<super::ViewPane>,
        ),
        cx: &mut gpui::TestAppContext,
    ) -> Self {
        core.route(
            "GET",
            "/api/agents",
            FakeReply::ok(serde_json::json!({ "items": [], "agents": [] })),
        );
        core.route(
            "GET",
            "/api/profile/join-requests",
            FakeReply::ok(serde_json::json!({ "items": [] })),
        );
        // No CLI needs a sign-in unless a test says one does.
        core.route(
            "GET",
            "/api/profile/auth-migration",
            FakeReply::ok(serde_json::json!({ "revision": 1, "entries": [] })),
        );
        setup(&core);
        let connection = core.connection();
        let agents_slot: Rc<RefCell<Option<LiveAgents>>> = Rc::new(RefCell::new(None));
        let agents_out = agents_slot.clone();
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink = events.clone();
        let (window, mut visual) = open_window(cx, move |window, cx| {
            let agents = start_bound(connection.clone(), cx).expect("bound agents");
            *agents_out.borrow_mut() = Some(agents.clone());
            let mut pane =
                super::ViewPane::new_bound(view, connection, agents, test_folders(), window, cx);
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
                    super::ViewEvent::Connect => super::ViewEvent::Connect,
                    super::ViewEvent::Feed => super::ViewEvent::Feed,
                    super::ViewEvent::Decide(decision) => {
                        super::ViewEvent::Decide(decision.clone())
                    }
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
            core,
            agents,
            window,
            visual,
            events,
        }
    }

    #[cfg(debug_assertions)]
    pub fn open_skills(
        view: View,
        modern: bool,
        setup: impl FnOnce(&FakeCore, &mut serde_json::Value),
        cx: &mut gpui::TestAppContext,
    ) -> Self {
        let quick = !view.opens_in_pane();
        let capabilities: &[&str] = if modern { &["runtime_skills_v1"] } else { &[] };
        Self::open_on(
            FakeCore::start_listing("runtime-skills", capabilities),
            view,
            |core| {
                let mut preview = serde_json::from_str(include_str!(
                    "../../../../roster/src/views/fixtures/skills-preview-runtime-skills.json"
                ))
                .unwrap();
                setup(core, &mut preview);
                core.route("GET", "/api/skills/preview/builder", FakeReply::ok(preview));
                core.route(
                    "GET",
                    "/api/skills",
                    FakeReply::ok(serde_json::json!({"items":[]})),
                );
            },
            move |pane, _, cx| {
                if quick {
                    pane.make_quick(cx);
                }
            },
            cx,
        )
    }

    /// Start a fake Core with `setup` routes, open a bound [`super::ViewPane`] for `view`,
    /// subscribe to its [`super::ViewEvent`]s, and activate visibility.
    /// Views that only open from the status row are configured as quick views.
    pub fn open(
        label: &str,
        view: View,
        setup: impl FnOnce(&FakeCore),
        cx: &mut gpui::TestAppContext,
    ) -> Self {
        let quick = !view.opens_in_pane();
        Self::open_configured(
            label,
            view,
            setup,
            move |pane, _, cx| {
                if quick {
                    pane.make_quick(cx);
                }
            },
            cx,
        )
    }

    /// Open `View::Reports` directly onto `section` before starting visibility polling.
    pub fn open_section(
        label: &str,
        section: super::Section,
        setup: impl FnOnce(&FakeCore),
        cx: &mut gpui::TestAppContext,
    ) -> Self {
        Self::open_section_on(FakeCore::start(label), section, setup, cx)
    }

    /// [`Self::open_section`] on a fake Core already started.
    pub fn open_section_on(
        core: FakeCore,
        section: super::Section,
        setup: impl FnOnce(&FakeCore),
        cx: &mut gpui::TestAppContext,
    ) -> Self {
        Self::open_on(
            core,
            View::of(agent_interface_model::ViewKind::Reports),
            setup,
            move |pane, window, cx| {
                // Only documents and sheets open in a pane; the rest are quick
                // views of the status row, as the app opens them.
                if !section.opens_in_pane() {
                    pane.make_quick(cx);
                }
                pane.open_section(section, window, cx)
            },
            cx,
        )
    }

    pub fn draw(&mut self) {
        draw_window(&mut self.visual);
    }

    /// Click the middle of the element drawn under `selector`, then draw.
    #[cfg(debug_assertions)]
    pub fn click(&mut self, selector: &'static str) {
        let at = self.visual.debug_bounds(selector).expect(selector).center();
        self.visual.simulate_click(at, gpui::Modifiers::none());
        self.draw();
    }

    /// Rest the pointer on the middle of the element drawn under `selector`
    /// until a tip is due, then draw.
    #[cfg(debug_assertions)]
    pub fn rest_on(&mut self, selector: &'static str) {
        let at = self.visual.debug_bounds(selector).expect(selector).center();
        self.visual
            .simulate_mouse_move(at, None, gpui::Modifiers::none());
        self.visual
            .executor()
            .advance_clock(Duration::from_millis(500));
        self.draw();
    }

    /// How many POST requests arrived at or after `since`.
    #[cfg(debug_assertions)]
    pub fn posts(&self, since: usize) -> usize {
        let requests = self.core.requests().split_off(since);
        requests.iter().filter(|req| req.method == "POST").count()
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

    pub fn wait_until(&mut self, ready: impl FnMut(&super::ViewPane, &gpui::App) -> bool) {
        wait_until(&mut self.visual, self.window, TEST_TIMEOUT, ready);
    }

    pub fn drive_until_request(
        &mut self,
        since: usize,
        method: &str,
        path: &str,
    ) -> RecordedRequest {
        drive_until_request(
            &self.core,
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
            &self.core,
            &mut self.visual,
            since,
            method,
            prefix,
            TEST_TIMEOUT,
        )
    }

    /// What Select All and Copy take from the view as it was last drawn.
    pub fn copy_all(&mut self) -> String {
        let before = gpui::ClipboardItem::new_string("before".into());
        self.visual.write_to_clipboard(before);
        for key in ["secondary-a", "secondary-c"] {
            let key = gpui::Keystroke::parse(key).unwrap();
            self.update(|pane, window, cx| pane.key(&key, window, cx));
        }
        let item = self.visual.read_from_clipboard();
        item.and_then(|item| item.text()).unwrap_or_default()
    }

    /// [`Self::copy_all`] with the list beside what is open, then in one
    /// column, where the view stays.
    pub fn copy_both(&mut self) -> [String; 2] {
        [(1400., true), (480., false)].map(|(width, split)| {
            let size = gpui::size(gpui::px(width), gpui::px(900.));
            self.visual.simulate_resize(size);
            self.draw();
            self.draw();
            assert_eq!(self.read(|pane, _| pane.split_shown()), split);
            self.copy_all()
        })
    }

    /// Stop polling, remove the window, drop background roster workers, and shut down
    /// the fake Core server before `#[gpui::test]` teardown runs `run_until_parked`.
    pub fn finish(mut self) {
        let _ = self.window.update(&mut self.visual, |pane, _, cx| {
            let _ = pane.set_visible(false, true, cx);
        });
        close_window(&mut self.visual, self.window);
        drop(self.agents);
        self.visual.run_until_parked();
        drop(self.core);
    }
}

/// Pump GPUI's `VisualTestContext` while waiting for a recorded request whose
/// path starts with `prefix` at or after `since`.
pub(super) fn drive_until_request_prefix(
    core: &FakeCore,
    visual: &mut VisualTestContext,
    since: usize,
    method: &str,
    prefix: &str,
    timeout: Duration,
) -> RecordedRequest {
    drive_until_matching(
        core,
        visual,
        since,
        method,
        &format!("{prefix}*"),
        timeout,
        |actual| actual.starts_with(prefix),
    )
}
