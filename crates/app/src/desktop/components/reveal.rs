//! Keeping a keyboard-focused control in view.
//!
//! GPUI moves focus without scrolling, so Tab can land on a control that is
//! scrolled out of sight. A view records the focus move with
//! [`Reveal::focus_moved`] and gives each control in a scrolling element a
//! [`Reveal::within`] layer; the layer of the control that took focus scrolls
//! it into view the next time it is drawn.
//!
//! What a press brings can lie out of sight too, below a button that Enter
//! presses from anywhere. [`Reveal::answered`] and [`Reveal::answer`] do the
//! same for it.

use gpui::{
    App, Bounds, Canvas, FocusHandle, Pixels, ScrollHandle, Styled, WeakFocusHandle, Window,
    canvas, point, px,
};
use std::{cell::RefCell, rc::Rc};

use super::tokens;

/// What is to come into view.
enum Target {
    /// The control a keyboard focus move landed on.
    Focus(WeakFocusHandle),
    /// What came of a press, with the scroll offset it was shown at while more
    /// of it is still to come.
    Answer(Option<Pixels>),
}

/// What is to come into view, until it is.
#[derive(Clone, Default)]
pub struct Reveal(Rc<RefCell<Option<Target>>>);

impl Reveal {
    /// Call after moving focus by keyboard: the control that now has focus
    /// scrolls into view when next drawn.
    pub fn focus_moved(&self, window: &Window, cx: &App) {
        let focus = window.focused(cx).map(|focus| focus.downgrade());
        *self.0.borrow_mut() = focus.map(Target::Focus);
    }

    /// Forget a focus move no layer took, as when focus went to a control
    /// outside the scrolling elements, so a later focus on a control with a
    /// layer, such as by a click, does not scroll. Call once a frame after
    /// the layers' prepaint, as from a paint callback.
    pub fn expire(&self) {
        self.0.borrow_mut().take();
    }

    /// Call as a button is pressed by a key, or as what came of it is known:
    /// what lies under [`Reveal::answer`] scrolls into view when next drawn.
    pub fn answered(&self) {
        *self.0.borrow_mut() = Some(Target::Answer(None));
    }

    /// An invisible layer over a relatively positioned answer, its button on
    /// top, inside the scrolling element `scroll` tracks. It scrolls the least
    /// distance that shows all of it, or as much as fits from the button on.
    /// While `more` is to come it stays in view as it grows, until the person
    /// scrolls away.
    pub fn answer(&self, more: bool, scroll: &ScrollHandle) -> Canvas<()> {
        let (pending, scroll) = (self.0.clone(), scroll.clone());
        canvas(
            move |bounds, window, _| {
                let shown_at = match &*pending.borrow() {
                    Some(Target::Answer(at)) => *at,
                    _ => return,
                };
                // GPUI scrolls back by itself where the content gets shorter.
                let left = shown_at.is_some_and(|at| {
                    let at = at.clamp(-scroll.max_offset().y, px(0.0));
                    (at - scroll.offset().y).abs() >= px(1.0)
                });
                if !left {
                    show(bounds, std::slice::from_ref(&scroll), window);
                }
                *pending.borrow_mut() =
                    (more && !left).then(|| Target::Answer(Some(scroll.offset().y)));
            },
            |_, (), _, _| (),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// An invisible layer for a relatively positioned control that tracks
    /// `focus`, inside the scrolling element `scroll` tracks. When a focus
    /// move lands on the control, it scrolls the least distance that shows
    /// the control.
    pub fn within(&self, focus: &FocusHandle, scroll: &ScrollHandle) -> Canvas<()> {
        self.layer(focus, vec![scroll.clone()])
    }

    /// As [`Reveal::within`], for a control inside the scrolling element
    /// `inner` tracks, which itself sits inside the one `outer` tracks: the
    /// inner element scrolls the control into its view first, then the
    /// outer one scrolls it into the window's.
    pub fn within_nested(
        &self,
        focus: &FocusHandle,
        inner: &ScrollHandle,
        outer: &ScrollHandle,
    ) -> Canvas<()> {
        self.layer(focus, vec![inner.clone(), outer.clone()])
    }

    /// The layer for a control inside `scrolls`, innermost first.
    fn layer(&self, focus: &FocusHandle, scrolls: Vec<ScrollHandle>) -> Canvas<()> {
        let (pending, focus) = (self.0.clone(), focus.clone());
        canvas(
            move |bounds, window, _| {
                if !matches!(&*pending.borrow(), Some(Target::Focus(moved)) if *moved == focus) {
                    return;
                }
                pending.take();
                show(bounds, &scrolls, window);
            },
            |_, (), _, _| (),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

/// Scroll `scrolls`, innermost first, the least distance that shows `item`.
fn show(item: Bounds<Pixels>, scrolls: &[ScrollHandle], window: &Window) {
    // A little room around it keeps a control's border and focus ring,
    // outside the layer's box, in view too.
    let shown = item.dilate(px(tokens().space.s4));
    let views: Vec<_> = scrolls
        .iter()
        .map(|scroll| (scroll.bounds(), scroll.offset().y, scroll.max_offset().y))
        .collect();
    let mut moved = false;
    for (scroll, y) in scrolls.iter().zip(nested_offsets(shown, &views)) {
        let offset = scroll.offset();
        if y != offset.y {
            scroll.set_offset(point(offset.x, y));
            moved = true;
        }
    }
    if moved {
        // The scrolling elements have placed their children for this frame
        // already; the next one draws them moved.
        window.request_animation_frame();
    }
}

/// The offsets that show `item` through nested scrolling elements, each
/// given as its viewport, offset and maximum, innermost first: each element
/// scrolls the least distance that shows the item where the elements inside
/// it have moved it.
fn nested_offsets(
    mut item: Bounds<Pixels>,
    views: &[(Bounds<Pixels>, Pixels, Pixels)],
) -> Vec<Pixels> {
    views
        .iter()
        .map(|&(viewport, offset, max)| {
            let y = shown_offset(viewport, item, offset, max);
            item.origin.y += y - offset;
            y
        })
        .collect()
}

/// The vertical scroll offset that shows `item` in `viewport`, from the
/// current `offset`, which is zero at the top and `-max` at the bottom: the
/// item's top when it is above the viewport or taller than it, its bottom
/// when it is below, and no change when it is in view.
fn shown_offset(
    viewport: Bounds<Pixels>,
    item: Bounds<Pixels>,
    offset: Pixels,
    max: Pixels,
) -> Pixels {
    let y = if item.top() < viewport.top()
        || (item.bottom() > viewport.bottom() && item.size.height > viewport.size.height)
    {
        offset + viewport.top() - item.top()
    } else if item.bottom() > viewport.bottom() {
        offset - (item.bottom() - viewport.bottom())
    } else {
        offset
    };
    y.clamp(-max, px(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, IntoElement, Render, ScrollDelta, ScrollWheelEvent, div, prelude::*};

    /// A page 400 tall whose answer, `tall` and not whole yet, stands below its
    /// edge.
    #[derive(Default)]
    struct Page {
        answer: Reveal,
        scroll: ScrollHandle,
        tall: f32,
    }

    impl Render for Page {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("page")
                .w(px(400.))
                .h(px(400.))
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(div().h(px(1000.)))
                .child(
                    div()
                        .relative()
                        .h(px(self.tall))
                        .child(self.answer.answer(true, &self.scroll)),
                )
        }
    }

    #[gpui::test]
    fn an_answer_still_to_come_is_followed_until_the_person_scrolls(cx: &mut gpui::TestAppContext) {
        let (page, cx) = cx.add_window_view(|_, _| Page::default());
        // The answer gets `tall`; where the page then is scrolled to.
        let grow = |tall: f32, cx: &mut gpui::VisualTestContext| {
            page.update(cx, |page, cx| {
                page.tall = tall;
                cx.notify();
            });
            for _ in 0..3 {
                cx.run_until_parked();
                cx.update(|window, _| window.refresh());
            }
            cx.run_until_parked();
            page.read_with(cx, |page, _| page.scroll.offset().y)
        };
        assert_eq!(grow(100., cx), px(0.), "nothing was pressed");

        page.read_with(cx, |page, _| page.answer.answered());
        assert_eq!(grow(200., cx), px(-800.));
        // Shorter, GPUI scrolls back by itself, which is no person.
        assert_eq!(grow(50., cx), px(-650.));
        assert_eq!(grow(300., cx), px(-900.));

        cx.simulate_event(ScrollWheelEvent {
            position: point(px(200.), px(200.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(300.))),
            ..Default::default()
        });
        assert_eq!(grow(300., cx), px(-600.));
        assert_eq!(grow(350., cx), px(-600.), "the person was pulled back");
    }
}
