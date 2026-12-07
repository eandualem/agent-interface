//! Keeping a keyboard-focused control in view.
//!
//! GPUI moves focus without scrolling, so Tab can land on a control that is
//! scrolled out of sight. A view records the focus move with
//! [`Reveal::focus_moved`] and gives each control in a scrolling element a
//! [`Reveal::within`] layer; the layer of the control that took focus scrolls
//! it into view the next time it is drawn.

use gpui::{
    App, Bounds, Canvas, FocusHandle, Pixels, ScrollHandle, Styled, WeakFocusHandle, Window,
    canvas, point, px,
};
use std::{cell::RefCell, rc::Rc};

use super::tokens;

/// The control a keyboard focus move landed on, until it is in view.
#[derive(Clone, Default)]
pub struct Reveal(Rc<RefCell<Option<WeakFocusHandle>>>);

impl Reveal {
    /// Call after moving focus by keyboard: the control that now has focus
    /// scrolls into view when next drawn.
    pub fn focus_moved(&self, window: &Window, cx: &App) {
        *self.0.borrow_mut() = window.focused(cx).map(|focus| focus.downgrade());
    }

    /// Forget a focus move no layer took, as when focus went to a control
    /// outside the scrolling elements, so a later focus on a control with a
    /// layer, such as by a click, does not scroll. Call once a frame after
    /// the layers' prepaint, as from a paint callback.
    pub fn expire(&self) {
        self.0.borrow_mut().take();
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
                if !pending
                    .borrow()
                    .as_ref()
                    .is_some_and(|moved| *moved == focus)
                {
                    return;
                }
                pending.take();
                // A little room around the control keeps its border and
                // focus ring, outside the layer's box, in view too.
                let shown = bounds.dilate(px(tokens().space.s4));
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
                    // The scrolling elements have placed their children for
                    // this frame already; the next one draws them moved.
                    window.request_animation_frame();
                }
            },
            |_, (), _, _| (),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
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
    use gpui::size;

    fn rows(top: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(0.0), px(top)), size(px(100.0), px(height)))
    }

    #[test]
    fn a_control_focused_out_of_view_scrolls_the_least_distance_into_it() {
        // A 300 px thread at y 100, scrolled 500 px down a 1000 px range.
        let viewport = rows(100.0, 300.0);
        let (offset, max) = (px(-500.0), px(1000.0));
        // Above: its top comes to the viewport's top.
        assert_eq!(
            shown_offset(viewport, rows(40.0, 20.0), offset, max),
            px(-440.0)
        );
        // Below: its bottom comes to the viewport's bottom.
        assert_eq!(
            shown_offset(viewport, rows(420.0, 20.0), offset, max),
            px(-540.0)
        );
        // Taller than the viewport and starting below it: its top shows.
        assert_eq!(
            shown_offset(viewport, rows(380.0, 400.0), offset, max),
            px(-780.0)
        );
        // In view: nothing moves.
        assert_eq!(
            shown_offset(viewport, rows(200.0, 20.0), offset, max),
            offset
        );
        // Never past either end.
        assert_eq!(
            shown_offset(viewport, rows(-900.0, 20.0), offset, max),
            px(0.0)
        );
        assert_eq!(
            shown_offset(viewport, rows(1200.0, 20.0), offset, max),
            px(-1000.0)
        );
    }

    #[test]
    fn a_control_in_a_list_inside_a_thread_comes_into_both_views() {
        // A 300 px thread at y 100, at its bottom (offset -500 of 500), and
        // inside it a 200 px list at y 380, at its top, that runs on below
        // the thread's bottom edge.
        let thread = (rows(100.0, 300.0), px(-500.0), px(500.0));
        let list = (rows(380.0, 200.0), px(0.0), px(400.0));
        // The list's first row is in the list's view, so the list stays;
        // it is below the thread's, but the thread is at its end already.
        assert_eq!(
            nested_offsets(rows(390.0, 30.0), &[list, thread]),
            vec![px(0.0), px(-500.0)]
        );
        // With room left in the thread, the thread brings the row up.
        let thread = (rows(100.0, 300.0), px(-200.0), px(500.0));
        assert_eq!(
            nested_offsets(rows(390.0, 30.0), &[list, thread]),
            vec![px(0.0), px(-220.0)]
        );
        // A row below the list's view: the list scrolls it to the list's
        // bottom (580), then the thread scrolls that into its own view.
        assert_eq!(
            nested_offsets(rows(600.0, 30.0), &[list, thread]),
            vec![px(-50.0), px(-380.0)]
        );
    }
}
