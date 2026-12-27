//! A screen the keyboard goes through alone: Tab and Shift+Tab reach every
//! button and field drawn for it, in the order they stand, and never leave it.
//!
//! GPUI has the tab stops, and presses a focused button on Enter and Space. It
//! walks the whole window though, also what lies under the screen, and scrolls
//! nothing. So a screen owns [`Stops`] and builds itself in [`Stops::draw`]:
//! the ready buttons made meanwhile are stops with a focus ring, and scroll into
//! view as Tab lands on them. Buttons made anywhere else stay as they are.

use super::{Reveal, colors, tokens};
use crate::desktop::held;
use gpui::{
    Context, Div, ElementId, FocusHandle, Rgba, ScrollHandle, Stateful, Window, prelude::*, px,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

/// More new buttons than one frame of a screen brings.
const SPARE: usize = 24;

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
    /// Handles for buttons not drawn before: these are made without an app.
    spare: Rc<RefCell<Vec<FocusHandle>>>,
}

impl Stops {
    /// Build the screen's elements with `draw`.
    pub fn draw<V, R>(&self, cx: &mut Context<V>, draw: impl FnOnce(&mut Context<V>) -> R) -> R {
        self.spare
            .borrow_mut()
            .resize_with(SPARE, || cx.focus_handle().tab_stop(true));
        // Put back on the way out, also if `draw` unwinds.
        struct Restore(Option<Stops>);
        impl Drop for Restore {
            fn drop(&mut self) {
                SCREEN.set(self.0.take());
            }
        }
        let _restore = Restore(SCREEN.replace(Some(self.clone())));
        draw(cx)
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
    /// other key.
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
            "space" => {
                let handles = self.handles.borrow();
                handles.values().any(|button| button.is_focused(window))
            }
            _ => false,
        };
        answers && held::is_held(event)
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

/// `control`, which acts when pressed, as a stop of the screen being drawn, its
/// focus ring in `ring`. Outside such a screen it is returned as it is.
pub fn stop(mut control: Stateful<Div>, ring: Rgba) -> Stateful<Div> {
    let Some(stops) = SCREEN.with_borrow(Clone::clone) else {
        return control;
    };
    let id = control.interactivity().element_id.clone();
    let Some(focus) = id.and_then(|id| stops.handle(id)) else {
        return control;
    };
    control
        .track_focus(&focus)
        .focus_visible(|el| el.border(px(tokens().size.focus_ring)).border_color(ring))
        .relative()
        .child(stops.layer(&focus))
}

/// The ring of a control that isn't filled with the accent, which is the ring's
/// own colour.
pub fn stop_quiet(control: Stateful<Div>) -> Stateful<Div> {
    stop(control, colors().focus)
}

/// The frame of a field, whose own `focus` is a stop, scrolling into view as a
/// button does.
pub fn stop_field(frame: Div, focus: &FocusHandle) -> Div {
    match SCREEN.with_borrow(Clone::clone) {
        Some(stops) => frame.relative().child(stops.layer(focus)),
        None => frame,
    }
}
