//! A screen the keyboard goes through alone: Tab and Shift+Tab reach every
//! button and field drawn for it, in the order they stand, and never leave it.
//!
//! GPUI has the tab stops, and presses a focused button on Enter and Space. It
//! walks the whole window though, also what lies under the screen, and scrolls
//! nothing. So a screen owns [`Stops`] and builds itself in [`Stops::draw`]:
//! the ready buttons made meanwhile are stops with a focus ring, and scroll into
//! view as Tab lands on them. Buttons made anywhere else stay as they are. Views
//! inside a screen build themselves later than it: [`Stops::around`] reaches
//! those too, with their fields.

use super::{Reveal, colors, tokens};
use crate::desktop::held;
use gpui::{
    AbsoluteLength, AnyElement, App, BorderStyle, Bounds, Canvas, Context, Corners, Div, Edges,
    Element, ElementId, FocusHandle, GlobalElementId, InspectorElementId, LayoutId, Pixels, Rgba,
    ScrollHandle, Stateful, Window, canvas, prelude::*, px,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

/// More new buttons than one frame of a screen brings: Settings' shortcuts are
/// the most.
const SPARE: usize = 128;

thread_local! {
    static SCREEN: RefCell<Option<Stops>> = const { RefCell::new(None) };
}

/// One screen's stops: made once, and kept by the view that draws it.
#[derive(Clone, Default)]
pub struct Stops {
    reveal: Reveal,
    /// Tracked by what scrolls the screen.
    pub scroll: ScrollHandle,
    outer: Option<ScrollHandle>,
    handles: Rc<RefCell<HashMap<ElementId, FocusHandle>>>,
    /// The field whose input method is composing, and so has its keys.
    composing: Rc<RefCell<Option<FocusHandle>>>,
    /// Handles for buttons not drawn before: these are made without an app.
    spare: Rc<RefCell<Vec<FocusHandle>>>,
}

impl Stops {
    /// Build the screen's elements with `draw`.
    pub fn draw<V, R>(&self, cx: &mut Context<V>, draw: impl FnOnce(&mut Context<V>) -> R) -> R {
        let _screen = self.enter(cx);
        draw(cx)
    }

    /// `child` as the screen, with every view and field drawn inside it.
    pub fn around(self, child: impl IntoElement) -> Around {
        Around {
            stops: self,
            child: child.into_any_element(),
        }
    }

    /// Buttons made until this is dropped are the screen's.
    fn enter(&self, cx: &App) -> Entered {
        self.spare
            .borrow_mut()
            .resize_with(SPARE, || cx.focus_handle().tab_stop(true));
        Entered(SCREEN.replace(Some(self.clone())))
    }

    /// The same screen where `scroll` scrolls it, and nothing around that. One
    /// that tracks nothing is for what never scrolls.
    pub fn scrolled_by(&self, scroll: &ScrollHandle) -> Self {
        Self {
            scroll: scroll.clone(),
            outer: None,
            ..self.clone()
        }
    }

    /// A scrolling panel in the same screen. Tab still goes through the
    /// whole screen, bringing the focused button into both viewports.
    pub fn nested(&self, inner: &ScrollHandle) -> Self {
        Self {
            scroll: inner.clone(),
            outer: Some(self.scroll.clone()),
            ..self.clone()
        }
    }

    fn layer(&self, focus: &FocusHandle) -> gpui::Canvas<()> {
        match &self.outer {
            Some(outer) => self.reveal.within_nested(focus, &self.scroll, outer),
            None => self.reveal.within(focus, &self.scroll),
        }
    }

    /// Tab and Shift+Tab go to the next stop inside `screen`. False for any
    /// other key, and while the field that has the keys is composing.
    pub fn key<V>(
        &self,
        event: &gpui::KeyDownEvent,
        screen: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> bool {
        let key = &event.keystroke;
        let back = key.modifiers.shift;
        if key.key != "tab" || key.modifiers.number_of_modifiers() != u8::from(back) {
            return false;
        }
        let composing = self.composing.borrow().clone();
        if composing.is_some_and(|field| field.is_focused(window)) {
            return false;
        }
        let before = window.focused(cx);
        // The window's other stops are passed over. Each is met once at most.
        for _ in 0..1000 {
            if back {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            let now = window.focused(cx);
            if screen.contains_focused(window, cx) && !screen.is_focused(window) {
                self.focus_moved(window, cx);
                return true;
            }
            if now.is_none() || now == before {
                break;
            }
        }
        if let Some(before) = before {
            window.focus(&before, cx);
        }
        true
    }

    /// Give the button `id` the keys, as where what it opened closes.
    pub fn focus(&self, id: impl Into<ElementId>, window: &mut Window, cx: &mut App) {
        let button = self.handles.borrow().get(&id.into()).cloned();
        if let Some(button) = button {
            window.focus(&button, cx);
        }
    }

    /// A field can take the keys as it opens, without a Tab.
    pub fn focus_moved(&self, window: &Window, cx: &gpui::App) {
        self.reveal.focus_moved(window, cx);
    }

    /// Whether the screen is to drop `event`: a key still held from the screen
    /// before is no answer to this one. A held Space only where a button has the
    /// keys, which it would press as it is let go.
    pub fn drops(&self, event: &gpui::KeyDownEvent, window: &Window) -> bool {
        let answers = match event.keystroke.key.as_str() {
            "enter" | "escape" => true,
            "space" => self.on_button(window),
            _ => false,
        };
        answers && held::is_held(event)
    }

    /// As [`Stops::drops`], for a screen whose fields take a held key: it drops
    /// only what would press the button that has the keys.
    pub fn drops_press(&self, event: &gpui::KeyDownEvent, window: &Window) -> bool {
        matches!(event.keystroke.key.as_str(), "enter" | "space")
            && self.on_button(window)
            && held::is_held(event)
    }

    fn on_button(&self, window: &Window) -> bool {
        let handles = self.handles.borrow();
        handles.values().any(|button| button.is_focused(window))
    }

    /// The button that has the keys, by its ID.
    #[cfg(test)]
    pub fn pressed_next(&self, window: &Window) -> Option<String> {
        let handles = self.handles.borrow();
        let mut ids = handles.iter();
        ids.find_map(|(id, button)| button.is_focused(window).then(|| id.to_string()))
    }

    fn handle(&self, id: ElementId) -> Option<FocusHandle> {
        let mut handles = self.handles.borrow_mut();
        if let Some(handle) = handles.get(&id) {
            return Some(handle.clone());
        }
        let handle = self.spare.borrow_mut().pop()?;
        handles.insert(id, handle.clone());
        Some(handle)
    }
}

/// The screen before, put back on the way out, also if drawing unwinds.
struct Entered(Option<Stops>);

impl Drop for Entered {
    fn drop(&mut self) {
        SCREEN.set(self.0.take());
    }
}

/// What [`Stops::around`] makes: views draw as they are laid out, lists as they
/// are placed.
pub struct Around {
    stops: Stops,
    child: AnyElement,
}

impl IntoElement for Around {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Around {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let _screen = self.stops.enter(cx);
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let _screen = self.stops.enter(cx);
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

/// `control`, which acts when pressed, as a stop of the screen being drawn, its
/// focus ring in `ring`. Outside such a screen it is returned as it is. Call it
/// once the control has its corners and border, which the ring follows.
pub fn stop(mut control: Stateful<Div>, ring: Rgba) -> Stateful<Div> {
    let bare = control.style().corner_radii.top_left.is_none();
    stop_with(control, ring, if bare { Ring::Outside } else { Ring::Edge })
}

/// As [`stop_quiet`], its ring a step outside the control, for one whose own
/// look leaves no room for it, as a switch's track.
pub fn stop_apart(control: Stateful<Div>) -> Stateful<Div> {
    stop_with(control, colors().focus, Ring::Outside)
}

/// As [`stop_quiet`], its ring a little inside the control, for a row that fills
/// its card from edge to edge: the card cuts off what stands outside.
pub fn stop_row(control: Stateful<Div>) -> Stateful<Div> {
    stop_with(control, colors().focus, Ring::Inside)
}

/// Where a control's focus ring stands.
enum Ring {
    Edge,
    Outside,
    Inside,
}

fn stop_with(mut control: Stateful<Div>, ring: Rgba, place: Ring) -> Stateful<Div> {
    let Some(stops) = SCREEN.with_borrow(Clone::clone) else {
        return control;
    };
    let id = control.interactivity().element_id.clone();
    let Some(focus) = id.and_then(|id| stops.handle(id)) else {
        return control;
    };
    let ring = ring_over(&mut control, &focus, ring, place);
    control
        .track_focus(&focus)
        .relative()
        .child(stops.layer(&focus))
        .child(ring)
}

/// The ring around `control` while the keyboard has put the keys there, drawn
/// over its edge: a border of its own would move what stands in and beside it.
/// Text without a frame has no corners either: there it stands outside, and not in
/// the letters.
fn ring_over(
    control: &mut Stateful<Div>,
    focus: &FocusHandle,
    color: Rgba,
    place: Ring,
) -> Canvas<()> {
    let t = tokens();
    let style = control.style();
    let radius = style.corner_radii.top_left;
    let step = match place {
        Ring::Edge => 0.0,
        Ring::Outside => t.space.s4,
        Ring::Inside => -t.space.s2,
    };
    let (step, bare) = (px(step), px(t.radius.icon_button - step));
    let border = style.border_widths.clone();
    let focus = focus.clone();
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            if !focus.is_focused(window) || !window.last_input_was_keyboard() {
                return;
            }
            let rem = window.rem_size();
            let length = |length: Option<AbsoluteLength>| {
                length.map_or(px(0.0), |length| length.to_pixels(rem))
            };
            // The layer lies inside the control's border.
            let bounds = bounds.extend(Edges {
                top: length(border.top) + step,
                right: length(border.right) + step,
                bottom: length(border.bottom) + step,
                left: length(border.left) + step,
            });
            let radius = radius.map_or(bare, |radius| length(Some(radius))) + step;
            let corners = Corners::all(radius).clamp_radii_for_quad_size(bounds.size);
            window.paint_quad(
                gpui::outline(bounds, color, BorderStyle::Solid)
                    .corner_radii(corners)
                    .border_widths(px(tokens().size.focus_ring)),
            );
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// The ring of a control that isn't filled with the accent, which is the ring's
/// own colour.
pub fn stop_quiet(control: Stateful<Div>) -> Stateful<Div> {
    stop(control, colors().focus)
}

/// The frame of a field, whose own `focus` is a stop, scrolling into view as a
/// button does.
pub fn stop_field<E: Styled + ParentElement>(frame: E, focus: &FocusHandle) -> E {
    match SCREEN.with_borrow(Clone::clone) {
        Some(stops) => frame.relative().child(stops.layer(focus)),
        None => frame,
    }
}

/// What a field tracks for its `focus`: a stop where [`Stops::around`] draws it.
/// While it is `composing`, Tab stays with its input method.
pub fn field_focus(focus: &FocusHandle, composing: bool) -> FocusHandle {
    let screen = SCREEN.with_borrow(Clone::clone);
    if let Some(stops) = &screen {
        let mut field = stops.composing.borrow_mut();
        if composing {
            *field = Some(focus.clone());
        } else if field.as_ref() == Some(focus) {
            *field = None;
        }
    }
    focus.clone().tab_stop(focus.tab_stop || screen.is_some())
}

/// What the button `id` of the screen being drawn tracks, to give it the keys
/// back when what it opened closes.
pub fn button_focus(id: impl Into<ElementId>) -> Option<FocusHandle> {
    SCREEN
        .with_borrow(Clone::clone)
        .and_then(|stops| stops.handle(id.into()))
}
