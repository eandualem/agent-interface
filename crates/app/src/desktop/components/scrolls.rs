//! A scrolling area that shows it scrolls: a thin thumb at its edge whenever
//! more than fits is there, at the place the area is scrolled to.
//!
//! `scrolls_y` stands where `overflow_y_scroll` would, `scrolls_x` for the
//! other way, `scrolls_when` for an area that only sometimes scrolls.

use gpui::{
    AnyElement, App, Bounds, Div, Element, ElementId, GlobalElementId, InspectorElementId,
    InteractiveElement, Interactivity, IntoElement, LayoutId, ListState, ParentElement, Pixels,
    Point, ScrollHandle, Stateful, StatefulInteractiveElement, StyleRefinement, Styled, Window,
    canvas, fill, point, px, size,
};

use crate::desktop::design::{colors, tokens};

type Inner = Stateful<Div>;

/// See the module's words. Built by [`Scrolling`].
pub struct Scrolls {
    inner: Inner,
    handle: Option<ScrollHandle>,
    /// Whether it scrolls now: what overflows an area that does not has no
    /// thumb.
    on: bool,
    measured: Option<std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>>,
}

impl Scrolls {
    /// Record this box's outer bounds during prepaint, before scrolling
    /// shifts its children.
    pub fn measure(mut self, into: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>) -> Self {
        self.measured = Some(into);
        self
    }
}

/// An element with an id that can become a scrolling area.
pub trait Scrolling: Sized {
    fn scrolls_y(self) -> Scrolls;
    fn scrolls_x(self) -> Scrolls;
    /// Down the page while `on`; else it is laid out as it was.
    fn scrolls_when(self, on: bool) -> Scrolls;
}

impl Scrolling for Inner {
    fn scrolls_y(self) -> Scrolls {
        self.scrolls_when(true)
    }
    fn scrolls_x(self) -> Scrolls {
        Scrolls {
            inner: self.overflow_x_scroll(),
            handle: None,
            on: true,
            measured: None,
        }
    }
    fn scrolls_when(self, on: bool) -> Scrolls {
        Scrolls {
            inner: if on { self.overflow_y_scroll() } else { self },
            handle: None,
            on,
            measured: None,
        }
    }
}

impl Styled for Scrolls {
    fn style(&mut self) -> &mut StyleRefinement {
        self.inner.style()
    }
}
impl InteractiveElement for Scrolls {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.inner.interactivity()
    }
}
impl StatefulInteractiveElement for Scrolls {
    fn track_scroll(mut self, handle: &ScrollHandle) -> Self {
        self.handle = Some(handle.clone());
        self
    }
}
impl ParentElement for Scrolls {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.inner.extend(elements);
    }
}
impl IntoElement for Scrolls {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Scrolls {
    type RequestLayoutState = <Inner as Element>::RequestLayoutState;
    type PrepaintState = <Inner as Element>::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        Element::id(&self.inner)
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        self.inner.source_location()
    }
    fn a11y_role(&self) -> Option<gpui::accesskit::Role> {
        self.inner.a11y_role()
    }
    fn write_a11y_info(&self, node: &mut gpui::accesskit::Node) {
        self.inner.write_a11y_info(node);
    }
    fn a11y_synthetic_children(
        &mut self,
        prepaint: &mut Self::PrepaintState,
        builder: &mut gpui::A11ySubtreeBuilder,
    ) {
        Element::a11y_synthetic_children(&mut self.inner, prepaint, builder);
    }
    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        // Its owner's handle, or one kept as long as the area is drawn.
        if self.on
            && self.handle.is_none()
            && let Some(id) = id
        {
            self.handle = Some(window.with_element_state(id, |kept, _| {
                let handle: ScrollHandle = kept.unwrap_or_default();
                (handle.clone(), handle)
            }));
        }
        if let Some(handle) = &self.handle {
            let inner = std::mem::replace(&mut self.inner, gpui::div().id("moved"));
            self.inner = inner.track_scroll(handle);
        }
        self.inner.request_layout(id, inspector, window, cx)
    }
    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        if let Some(into) = &self.measured {
            into.set(Some(bounds));
        }
        self.inner
            .prepaint(id, inspector, bounds, state, window, cx)
    }
    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner
            .paint(id, inspector, bounds, state, prepaint, window, cx);
        if self.on
            && let Some(handle) = &self.handle
        {
            let at = handle.offset();
            paint_thumbs(bounds, point(-at.x, -at.y), handle.max_offset(), window);
        }
    }
}

/// The thumbs of an area scrolled `at` of `most`, down and sideways, for one
/// that keeps its own place. To be called after what is in it is painted.
pub fn paint_thumbs(
    bounds: Bounds<Pixels>,
    at: Point<Pixels>,
    most: Point<Pixels>,
    window: &mut Window,
) {
    let width = px(tokens().size.scroll_thumb);
    if let Some((start, length)) = thumb(bounds.size.height, at.y, most.y) {
        let origin = point(bounds.right() - width, bounds.top() + start);
        draw(Bounds::new(origin, size(width, length)), window);
    }
    if let Some((start, length)) = thumb(bounds.size.width, at.x, most.x) {
        let origin = point(bounds.left() + start, bounds.bottom() - width);
        draw(Bounds::new(origin, size(length, width)), window);
    }
}

/// The same thumb for a virtual list, laid over the relatively placed box the
/// list fills.
pub fn list_thumb(list: ListState) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let (at, most) = (
                list.scroll_px_offset_for_scrollbar().y,
                list.max_offset_for_scrollbar().y,
            );
            let width = px(tokens().size.scroll_thumb);
            if let Some((start, length)) = thumb(bounds.size.height, -at, most) {
                let origin = point(bounds.right() - width, bounds.top() + start);
                draw(Bounds::new(origin, size(width, length)), window);
            }
        },
    )
    .absolute()
    .inset_0()
}

/// The thumb of an area wider than the pane it scrolls in, whose own edge may
/// be out of sight: at the right edge of the relatively placed box around it.
pub fn edge_thumb(handle: ScrollHandle) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let area = handle.bounds();
            let width = px(tokens().size.scroll_thumb);
            let (at, most) = (handle.offset().y, handle.max_offset().y);
            if let Some((start, length)) = thumb(area.size.height, -at, most) {
                let origin = point(bounds.right() - width, area.top() + start);
                draw(Bounds::new(origin, size(width, length)), window);
            }
        },
    )
    .absolute()
    .inset_0()
}

/// Whether an area that can be scrolled this far has a thumb.
pub fn has_thumb(most: Pixels) -> bool {
    // Less than a pixel over is rounding, not something to scroll to.
    most >= px(1.0)
}

/// Where the thumb starts and how long it is, in an area `shown` long,
/// scrolled `at` of `most`; none while everything fits.
fn thumb(shown: Pixels, at: Pixels, most: Pixels) -> Option<(Pixels, Pixels)> {
    if !has_thumb(most) || shown <= px(0.0) {
        return None;
    }
    let length = (shown * (shown / (shown + most)))
        .max(px(tokens().space.s24))
        .min(shown);
    let at = at.clamp(px(0.0), most);
    Some(((shown - length) * (at / most), length))
}

fn draw(bounds: Bounds<Pixels>, window: &mut Window) {
    let mut colour = colors().text;
    colour.a *= colors().thumb;
    let radius = bounds.size.width.min(bounds.size.height) / 2.0;
    window.paint_quad(fill(bounds, colour).corner_radii(radius));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thumb_shows_only_past_the_edge_and_reaches_both_ends() {
        assert_eq!(thumb(px(200.0), px(0.0), px(0.0)), None);
        let (top, length) = thumb(px(200.0), px(0.0), px(200.0)).unwrap();
        assert_eq!((top, length), (px(0.0), px(100.0)));
        let (end, length) = thumb(px(200.0), px(200.0), px(200.0)).unwrap();
        assert_eq!(end + length, px(200.0));
        // Pulled past either end, it stays inside.
        assert_eq!(thumb(px(200.0), px(-50.0), px(200.0)).unwrap().0, px(0.0));
    }
}
