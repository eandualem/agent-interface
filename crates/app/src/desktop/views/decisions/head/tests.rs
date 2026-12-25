use gpui::{px, size};

use crate::desktop::views::{
    Section,
    test_core::{BoundViewHarness, FakeReply},
};

const DECISIONS: &str = include_str!("../../../../../../roster/src/views/fixtures/decisions.json");
const DECISION: &str = "019b0d4e000004017a108b203c40d5e6";
const WHO: &str = "waiting-who-019b0d4e000004017a108b203c40d5e6";
const ABOUT: &str = "waiting-about-019b0d4e000004017a108b203c40d5e6";

/// What a decision is about stands beside who asks, and under them, whole and
/// on one line, where the window has no room for it there. Folded, the head
/// stays one line.
#[gpui::test]
fn what_it_is_about_is_never_broken_by_letters(cx: &mut gpui::TestAppContext) {
    let mut h = BoundViewHarness::open_section(
        "dec-head",
        Section::Waiting,
        |core| core.route("GET", "/api/decisions", FakeReply::raw(200, DECISIONS)),
        cx,
    );
    h.wait_until(|pane, _| pane.waiting_decision_ids().is_some());
    for (width, open, under) in [
        (1200., true, false),
        (360., true, true),
        (360., false, false),
    ] {
        h.visual.simulate_resize(size(px(width), px(900.)));
        h.update(|pane, _, cx| {
            pane.reports.waiting.open.insert(DECISION.into(), open);
            cx.notify();
        });
        // The width is measured in one frame and laid out for in the next.
        for _ in 0..2 {
            h.draw();
            h.update(|_, window, cx| window.simulate_next_frame(cx));
        }
        h.draw();
        let who = h.visual.debug_bounds(WHO).unwrap();
        let about = h.visual.debug_bounds(ABOUT).unwrap();
        let lines = f32::from(about.size.height) / f32::from(who.size.height);
        assert!(
            (lines - 1.0).abs() < 0.1,
            "{lines} lines at {width}, open: {open}"
        );
        assert_eq!(about.top() >= who.bottom(), under, "at {width}, {open}");
    }
    h.finish();
}
