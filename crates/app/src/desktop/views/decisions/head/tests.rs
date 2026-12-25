use gpui::{Modifiers, MouseButton, point, px, size};

use crate::desktop::views::{
    Section,
    test_core::{BoundViewHarness, FakeReply},
};

const DECISIONS: &str = include_str!("../../../../../../roster/src/views/fixtures/decisions.json");
const DECISION: &str = "019b0d4e000004017a108b203c40d5e6";
const WHO: &str = "waiting-who-019b0d4e000004017a108b203c40d5e6";
const ABOUT: &str = "waiting-about-019b0d4e000004017a108b203c40d5e6";

/// The queue in a window `width` wide, its first card open or folded, drawn
/// until its head knows its width.
fn shown(h: &mut BoundViewHarness, width: f32, open: bool) {
    h.visual.simulate_resize(size(px(width), px(900.)));
    h.update(|pane, _, cx| {
        pane.reports.waiting.open.insert(DECISION.into(), open);
        cx.notify();
    });
    // The width is measured in one frame and laid out for in the next.
    for _ in 0..2 {
        h.draw();
        // Not through the pane, which the frame itself updates.
        h.visual.update(|window, cx| window.simulate_next_frame(cx));
    }
    h.draw();
}

fn open(label: &str, cx: &mut gpui::TestAppContext) -> BoundViewHarness {
    let mut h = BoundViewHarness::open_section(
        label,
        Section::Waiting,
        |core| core.route("GET", "/api/decisions", FakeReply::raw(200, DECISIONS)),
        cx,
    );
    h.wait_until(|pane, _| pane.waiting_decision_ids().is_some());
    h
}

/// What a decision is about stands beside who asks, and under them, whole and
/// on one line, where the window has no room for it there. Folded, the head
/// stays one line.
#[gpui::test]
fn what_it_is_about_is_never_broken_by_letters(cx: &mut gpui::TestAppContext) {
    let mut h = open("dec-head", cx);
    for (width, open, under) in [
        (1200., true, false),
        (360., true, true),
        (360., false, false),
    ] {
        shown(&mut h, width, open);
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

/// A drag from who asks to the end of what it is about takes both, in the
/// order they are read, beside each other and under each other.
#[gpui::test]
fn a_drag_over_the_head_takes_the_name_and_then_the_subject(cx: &mut gpui::TestAppContext) {
    let mut h = open("dec-head-drag", cx);
    for width in [1200., 360.] {
        shown(&mut h, width, true);
        let who = h.visual.debug_bounds(WHO).unwrap();
        let about = h.visual.debug_bounds(ABOUT).unwrap();
        let (left, none) = (MouseButton::Left, Modifiers::none());
        let from = point(who.left() + px(1.), who.center().y);
        let to = point(about.right() - px(1.), about.center().y);
        h.visual.simulate_mouse_down(from, left, none);
        h.visual.simulate_mouse_move(to, left, none);
        h.visual.simulate_mouse_up(to, left, none);
        let taken = h.read(|pane, _| pane.selection.borrow().selected());
        assert_eq!(taken, "orchestrator\n\nthe app's release", "at {width}");
    }
    h.finish();
}

/// What listens for the end of a drag has no size of its own, and hears it
/// wherever it is. A press on the same words still folds the card.
#[gpui::test]
fn a_drag_that_ends_outside_the_view_is_a_selection_and_a_press_still_folds(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = open("dec-head-outside", cx);
    shown(&mut h, 1200., true);
    let folded = |h: &mut BoundViewHarness| {
        h.draw();
        h.read(|pane, _| pane.reports.waiting.open.get(DECISION) == Some(&false))
    };
    let who = h.visual.debug_bounds(WHO).unwrap();
    let (left, none) = (MouseButton::Left, Modifiers::none());
    let from = point(who.left() + px(1.), who.center().y);
    let outside = point(px(1260.), px(960.));
    h.visual.simulate_mouse_down(from, left, none);
    h.visual.simulate_mouse_move(outside, left, none);
    h.visual.simulate_mouse_up(outside, left, none);
    let taken = h.read(|pane, _| pane.selection.borrow().selected());
    assert!(
        taken.starts_with("orchestrator\n\nthe app's release"),
        "{taken}"
    );
    // The button is up: what the pointer does now changes nothing.
    h.visual.simulate_mouse_move(who.center(), None, none);
    assert_eq!(h.read(|pane, _| pane.selection.borrow().selected()), taken);
    assert!(!folded(&mut h), "the drag was taken for a press");

    h.visual.simulate_click(who.center(), none);
    assert!(folded(&mut h));
    h.finish();
}
