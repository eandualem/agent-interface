//! GPUI test-window helpers over the shared [`crate::desktop::tests::FakeBackbone`].

use std::{
    rc::Rc,
    thread,
    time::{Duration, Instant},
};

use gpui::{VisualTestContext, WindowHandle};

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
