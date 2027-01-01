use gpui::{
    Context, CursorStyle, Div, Modifiers, Pixels, Point, Render, Stateful, TestAppContext,
    VisualTestContext, Window, div, prelude::*,
};

use super::{
    Button, button_if, copy_reason, icon_button_if, menu_item_if, segment_if, text_action_if,
};

/// What can be `ready` or not, by name.
fn parts(ready: bool) -> [(&'static str, Stateful<Div>); 8] {
    let button = |name: &'static str, kind| (name, button_if(ready, name, "Apply", kind));
    [
        (
            "menu item",
            menu_item_if(ready, "item", None, "Rename", None),
        ),
        ("icon button", icon_button_if(ready, "icon", "x")),
        ("segment", segment_if(ready, "segment", "Write", false)),
        ("text action", text_action_if(ready, "action", "Retry")),
        button("primary", Button::Primary),
        button("secondary", Button::Secondary),
        button("quiet", Button::Quiet),
        button("danger", Button::Danger),
    ]
}

struct Parts {
    ready: bool,
}

impl Render for Parts {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().p_8().flex().flex_col().items_start().children(
            parts(self.ready).map(|(name, part)| part.debug_selector(move || name.into())),
        )
    }
}

/// Nothing beside a button moves when it goes off: its line is taken from
/// the padding.
#[gpui::test]
fn what_goes_off_keeps_its_size(cx: &mut TestAppContext) {
    let (shown, cx) = cx.add_window_view(|_, _| Parts { ready: true });
    let mut sizes = |ready| {
        shown.update(cx, |shown, cx| {
            shown.ready = ready;
            cx.notify();
        });
        cx.run_until_parked();
        parts(ready).map(|(name, _)| (name, cx.debug_bounds(name).unwrap().size))
    };
    assert_eq!(sizes(true), sizes(false));
}

/// Every fill and border of the window with the pointer at `at`.
fn painted(at: Point<Pixels>, cx: &mut VisualTestContext) -> String {
    cx.simulate_mouse_move(at, None, Modifiers::none());
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.update(|window, _| format!("{:?}", window.painted_quads()))
}

/// The ready ones show that an answer to the pointer would be seen here.
#[gpui::test]
fn only_what_is_ready_answers_the_pointer(cx: &mut TestAppContext) {
    let (shown, cx) = cx.add_window_view(|_, _| Parts { ready: true });
    for ready in [true, false] {
        shown.update(cx, |shown, cx| {
            shown.ready = ready;
            cx.notify();
        });
        for (name, mut part) in parts(ready) {
            let rest = painted(Point::default(), cx);
            let at = cx.debug_bounds(name).unwrap().center();
            // A primary button has no hover, only the hand.
            let answers = ready && name != "primary";
            assert_eq!(painted(at, cx) != rest, answers, "{name}, ready: {ready}");
            let hand = part.style().mouse_cursor == Some(CursorStyle::PointingHand);
            assert_eq!(hand, ready, "{name}, ready: {ready}");
        }
    }
}

struct Failed(Option<&'static str>);

impl Render for Failed {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .children(self.0.map(|why| copy_reason("why", "Copy", why)))
    }
}

/// Copied is wider than Copy. It holds for the reason that was copied, for as
/// long as that stands.
#[gpui::test]
fn a_reason_says_copied_until_another_stands_there_or_none(cx: &mut TestAppContext) {
    let (shown, cx) = cx.add_window_view(|_, _| Failed(None));
    let width = |why, cx: &mut VisualTestContext| {
        shown.update(cx, |shown, cx| {
            shown.0 = why;
            cx.notify();
        });
        cx.run_until_parked();
        cx.debug_bounds("why").map(|at| at.size.width)
    };
    let copy = |cx: &mut VisualTestContext| {
        let at = cx.debug_bounds("why").unwrap().center();
        cx.simulate_click(at, Modifiers::none());
        cx.run_until_parked();
    };
    let plain = width(Some("The disk is full."), cx);
    for between in [Some("It took too long."), None] {
        copy(cx);
        assert!(
            width(Some("The disk is full."), cx) > plain,
            "it was copied"
        );
        width(between, cx);
        assert_eq!(width(Some("The disk is full."), cx), plain, "{between:?}");
    }
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("The disk is full."));
}
