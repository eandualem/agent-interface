//! Where a system web view stands: over its pane, under the app's menus and
//! panels, within the rounded corners of the pane's card. What the view shows
//! is not known here.

use gpui::{Bounds, Pixels, Window};

#[cfg(target_os = "linux")]
thread_local! {
    static LIVE_VIEWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether any view is neither parked nor gone.
#[cfg(target_os = "linux")]
pub(super) fn any_live() -> bool {
    LIVE_VIEWS.with(|count| count.get() != 0)
}

/// A page's view, and whether it is parked: a parked view is not live.
#[cfg(any(target_os = "macos", target_os = "linux"))]
struct NativeView(Option<wry::WebView>, Parked);

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl NativeView {
    fn new(view: wry::WebView, parked: Parked) -> Self {
        #[cfg(target_os = "linux")]
        LIVE_VIEWS.with(|count| count.set(count.get() + 1));
        Self(Some(view), parked)
    }

    /// Hide or show it again for its parking.
    fn park(&self, parked: bool) {
        if self.1.get() != parked {
            self.1.set(parked);
            #[cfg(target_os = "linux")]
            LIVE_VIEWS.with(|count| {
                count.set(if parked {
                    count.get() - 1
                } else {
                    count.get() + 1
                })
            });
        }
    }
}

/// Whether a surface's page is parked, which its focus notifications read.
pub(super) type Parked = std::rc::Rc<std::cell::Cell<bool>>;

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl std::ops::Deref for NativeView {
    type Target = wry::WebView;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("view is present until teardown")
    }
}

/// GDK may process queued property changes after GPUI closes a foreign X11
/// parent. Immediate destruction, later main-loop dispatch and a late resize,
/// show, hide or focus can then encounter BadWindow; none should terminate
/// unrelated native windows.
#[cfg(target_os = "linux")]
pub(super) struct LinuxXErrorTrap {
    display: Option<gdkx11::X11Display>,
    event: &'static str,
}

#[cfg(target_os = "linux")]
impl LinuxXErrorTrap {
    pub fn new(event: &'static str) -> Self {
        use gtk::prelude::Cast;
        let display = gtk::gdk::Display::default()
            .and_then(|display| display.downcast::<gdkx11::X11Display>().ok());
        if let Some(display) = &display {
            display.error_trap_push();
        }
        Self { display, event }
    }
}

#[cfg(target_os = "linux")]
impl Drop for LinuxXErrorTrap {
    fn drop(&mut self) {
        if let Some(display) = &self.display {
            let error = display.error_trap_pop();
            if error == 3 {
                tracing::debug!(
                    event = self.event,
                    code = error,
                    "document X window already closed"
                );
            } else if error != 0 {
                tracing::warn!(event = self.event, code = error);
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for NativeView {
    fn drop(&mut self) {
        let _trap = LinuxXErrorTrap::new("document_teardown_x_error");
        drop(self.0.take());
        if !self.1.get() {
            LIVE_VIEWS.with(|count| count.set(count.get() - 1));
        }
    }
}

/// Where a view is to stand in its window, in the system's coordinates.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) struct Place {
    bounds: Bounds<Pixels>,
    rect: wry::Rect,
    /// These per window coordinate.
    scale: f32,
    /// The bottom corners to round, left and right, and their radius.
    #[cfg(target_os = "macos")]
    corners: (bool, bool),
    #[cfg(target_os = "macos")]
    radius: f32,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Place {
    /// For a view over `bounds` of `window`.
    pub fn new(bounds: Bounds<Pixels>, window: &Window) -> Self {
        // The native view is laid over the card, so it would cover the
        // card's rounded bottom corners and their outline. macOS rounds
        // the view's own corners; Linux stops the view short of them.
        let here = window.window_handle().window_id();
        let corners = CARDS.with(|cards| {
            let cards = cards.borrow();
            let cards = cards.iter().filter(|((at, _), _)| *at == here);
            bottom_corners(bounds, cards.map(|(_, card)| *card))
        });
        let radius = {
            let t = crate::desktop::design::tokens();
            t.radius.pane - t.size.hairline
        };
        #[cfg(target_os = "linux")]
        let bounds = if corners != (false, false) {
            let mut inset = bounds;
            inset.size.height = (inset.size.height - gpui::px(radius)).max(gpui::px(0.));
            inset
        } else {
            bounds
        };
        // The child view sits outside GPUI, so it takes native
        // coordinates and zooms its page to the interface size.
        #[cfg(target_os = "macos")]
        let coordinate_scale = crate::desktop::zoom::factor();
        #[cfg(target_os = "linux")]
        let coordinate_scale = window.scale_factor();
        let bounds = Bounds::new(
            gpui::point(
                bounds.origin.x * coordinate_scale,
                bounds.origin.y * coordinate_scale,
            ),
            gpui::size(
                bounds.size.width * coordinate_scale,
                bounds.size.height * coordinate_scale,
            ),
        );
        #[cfg(target_os = "macos")]
        let rect = wry::Rect {
            position: wry::dpi::LogicalPosition::new(
                f64::from(f32::from(bounds.origin.x)),
                f64::from(f32::from(bounds.origin.y)),
            )
            .into(),
            size: wry::dpi::LogicalSize::new(
                f64::from(f32::from(bounds.size.width)),
                f64::from(f32::from(bounds.size.height)),
            )
            .into(),
        };
        #[cfg(target_os = "linux")]
        let rect = wry::Rect {
            position: wry::dpi::PhysicalPosition::new(
                f32::from(bounds.origin.x).round() as i32,
                f32::from(bounds.origin.y).round() as i32,
            )
            .into(),
            size: wry::dpi::PhysicalSize::new(
                f32::from(bounds.size.width).round().max(1.) as u32,
                f32::from(bounds.size.height).round().max(1.) as u32,
            )
            .into(),
        };
        Self {
            bounds,
            rect,
            scale: coordinate_scale,
            #[cfg(target_os = "macos")]
            corners,
            #[cfg(target_os = "macos")]
            radius: radius * coordinate_scale,
        }
    }

    pub fn rect(&self) -> wry::Rect {
        self.rect
    }
}

/// A web view and where it stands, until it is cleared.
#[derive(Default)]
pub(super) struct Placing {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    view: Option<NativeView>,
    bounds: Option<Bounds<Pixels>>,
    /// The bottom corners last rounded, left and right, and their radius.
    #[cfg(target_os = "macos")]
    rounded: Option<((bool, bool), f32)>,
    /// Whether the view's layer clipped before it was first rounded, to put
    /// back when its corners are square again.
    #[cfg(target_os = "macos")]
    clipped: Option<bool>,
    occluded: bool,
    /// What lies over part of the page, in the window, cut out of it.
    over: Option<Bounds<Pixels>>,
    /// The open bar menu's outer rectangle for this frame, united with `over`.
    menu: Option<Bounds<Pixels>>,
    /// The page's size and the part of it cut out, from its top-left, as
    /// last applied.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    hole: Option<(gpui::Size<Pixels>, Bounds<Pixels>)>,
    /// Hidden because the cut needed could not be made (an X server without
    /// XFixes 2 or input shapes, or one refusing it): the page would cover
    /// what lies over it.
    uncut: bool,
    /// The last shape asked for failed, so the one the server holds is not
    /// known: it is asked for again on each paint until one is made.
    stale: bool,
    /// Native coordinates per window coordinate, as last painted.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    scale: f32,
    /// Hidden while its pane is not laid out; shown again when painted.
    parked: Parked,
    /// Whether the page was given keyboard focus, by a press in it or by
    /// [`Self::focus`], since focus last went back to its window.
    focused: Parked,
    /// Whether a live WebView was visible on the previous paint; cleared on
    /// hide, park, occlusion, or `clear()` so reveal transitions are detected.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    was_shown: bool,
    /// The window it was put in, to tell when it is in another.
    #[cfg(target_os = "macos")]
    home: Option<usize>,
    /// Whether its page said that it fills the screen.
    filling: bool,
}

/// The window `view` is in now, as an address to compare.
#[cfg(target_os = "macos")]
fn window_of(view: &wry::WebView) -> Option<usize> {
    use wry::WebViewExtMacOS;
    let window = view.webview().window()?;
    Some(objc2::rc::Retained::as_ptr(&window) as usize)
}

impl Placing {
    /// The view, while there is one.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn view(&self) -> Option<&wry::WebView> {
        self.view.as_deref()
    }

    /// Whether its page is parked, for its notices to look at.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn parked(&self) -> Parked {
        self.parked.clone()
    }

    /// Whether its page has the keyboard, for its notices to set.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn focused(&self) -> Parked {
        self.focused.clone()
    }

    /// Whether the system has taken the view into a window of its own, as
    /// WebKit does while a page or a video fills the screen. It is left
    /// alone there, and nothing asked of it meanwhile is kept: a window asks
    /// all of it again as it draws, so it stands right once it is back.
    pub fn away(&self) -> bool {
        self.filling || self.elsewhere()
    }

    fn elsewhere(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            let now = self.view().and_then(window_of);
            now.zip(self.home).is_some_and(|(now, home)| now != home)
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// Whether the window it stands in is minimised, which GPUI does not tell
    /// apart from one that another covers.
    pub fn minimised(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            use wry::WebViewExtMacOS;
            self.view()
                .and_then(|view| view.webview().window())
                .is_some_and(|window| window.isMiniaturized())
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    /// The page is about to fill the screen: take off the view what its place
    /// put on it, the part cut out and the round corners, which it would
    /// keep there. The next paint after [`Self::land`] puts them on again.
    pub fn lift(&mut self) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(view) = &self.view {
            let _ = view.set_hole(None);
            self.hole = None;
        }
        #[cfg(target_os = "macos")]
        self.round((false, false), 0.);
        self.filling = true;
    }

    /// The page no longer fills the screen. Whether its view is back too,
    /// which takes the system a moment longer.
    pub fn land(&mut self) -> bool {
        self.filling = self.elsewhere();
        !self.filling
    }

    pub fn focus(&self) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if self.shown()
            && !self.away()
            && let Some(view) = &self.view
        {
            self.focused.set(true);
            #[cfg(target_os = "linux")]
            let _trap = LinuxXErrorTrap::new("document_update_x_error");
            let _ = view.focus();
        }
    }

    /// Whether the page is shown: not hidden under something, for a cut
    /// that failed, nor parked. Note that this defaults true before any
    /// WebView is created; use [`Self::has_live_view`] when a live WebView is
    /// required.
    pub fn shown(&self) -> bool {
        !self.occluded && !self.uncut && !self.parked.get()
    }

    /// Whether a native WebView currently exists and is shown.
    pub fn has_live_view(&self) -> bool {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            self.view.is_some() && self.shown()
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            false
        }
    }

    pub fn focus_parent(&self) {
        if self.away() {
            return;
        }
        self.focused.set(false);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(view) = &self.view {
            #[cfg(target_os = "linux")]
            let _trap = LinuxXErrorTrap::new("document_update_x_error");
            let _ = view.focus_parent();
        }
    }

    /// Give focus back to the window only if the page may hold it: a hidden
    /// page in an inactive window must not pull focus to that window.
    pub fn release_focus(&self) {
        if self.focused.get() {
            #[cfg(target_os = "linux")]
            {
                let has = self.has_keyboard();
                eprintln!("check: focus is released, and GTK says the page has it: {has}");
                if !has && std::env::var_os("CHECK_CURE").is_some() {
                    self.focused.set(false);
                    return;
                }
            }
            self.focus_parent();
        }
    }

    /// Whether the keys go to the page now, as GTK knows it.
    #[cfg(target_os = "linux")]
    fn has_keyboard(&self) -> bool {
        use gtk::prelude::{Cast, GtkWindowExt, WidgetExt};
        use wry::WebViewExtUnix;
        self.view()
            .and_then(|view| view.webview().toplevel())
            .and_then(|window| window.downcast::<gtk::Window>().ok())
            .is_some_and(|window| window.has_toplevel_focus())
    }

    #[cfg(test)]
    pub(super) fn menu(&self) -> Option<Bounds<Pixels>> {
        self.menu
    }

    #[cfg(test)]
    pub(super) fn set_focused_for_test(&self, focused: bool) {
        self.focused.set(focused);
    }

    #[cfg(test)]
    pub(super) fn is_focused_for_test(&self) -> bool {
        self.focused.get()
    }

    /// Let go of the view and forget where it stood.
    pub fn clear(&mut self) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            self.was_shown = false;
        }
        self.release_focus();
        // Not done above for a view that is away.
        self.focused.set(false);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            self.view = None;
        }
        self.bounds = None;
        self.menu = None;
        self.uncut = false;
        self.stale = false;
        self.filling = false;
        self.parked.set(false);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            self.hole = None;
        }
        #[cfg(target_os = "macos")]
        {
            self.rounded = None;
            self.clipped = None;
            self.home = None;
        }
    }

    /// Hide the page, keeping it with its scroll, while its pane is not laid
    /// out; the next paint shows it again.
    pub fn park(&mut self) {
        if self.away() {
            return;
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            self.was_shown = false;
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if !self.parked.get()
            && let Some(view) = &self.view
        {
            self.release_focus();
            #[cfg(target_os = "linux")]
            let _trap = LinuxXErrorTrap::new("document_update_x_error");
            let _ = view.set_visible(false);
            view.park(true);
        }
    }

    /// Hide the page while something is over it, or show it again. Returns
    /// whether it is shown again, so its pane draws it: a page never made
    /// while hidden is made only by a paint.
    pub fn occlude(&mut self, occluded: bool) -> bool {
        if self.away() {
            return false;
        }
        let shown = self.occluded && !occluded;
        if self.occluded != occluded {
            self.occluded = occluded;
            if occluded {
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                {
                    self.was_shown = false;
                }
                self.release_focus();
            }
            // A hidden page is not cut: it gets the cut before it shows.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            self.apply_hole();
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if !self.parked.get()
                && let Some(view) = &self.view
            {
                #[cfg(target_os = "linux")]
                let _trap = LinuxXErrorTrap::new("document_update_x_error");
                let _ = view.set_visible(!occluded && !self.uncut);
            }
        }
        shown
    }

    /// Cut what lies `over` part of the page, in the window, out of it, so
    /// that it shows and takes the pointer there while the rest of the page
    /// stays; `None` gives the whole page back.
    pub fn cut(&mut self, over: Option<Bounds<Pixels>>) {
        self.over = over;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        self.apply_hole();
    }

    /// Record the open bar menu's rectangle for this frame, releasing page
    /// focus when a menu opens so Escape and reader keys stay with it.
    pub fn set_menu(&mut self, menu: Option<Bounds<Pixels>>) {
        if self.menu.is_none() && menu.is_some() {
            self.release_focus();
        }
        self.menu = menu;
    }

    /// The single window rectangle cut out of the page: `over`, `menu`, or
    /// the rectangle spanning both.
    pub(super) fn cut_bounds(&self) -> Option<Bounds<Pixels>> {
        match (self.over, self.menu) {
            (Some(over), Some(menu)) => Some(over.union(&menu)),
            (over, menu) => over.or(menu),
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn apply_hole(&mut self) {
        // A hidden page is cut when shown again: moving a panel over hidden
        // pages costs nothing a frame.
        if self.occluded || self.parked.get() || self.away() {
            return;
        }
        let (Some(view), Some(page)) = (&self.view, self.bounds) else {
            return;
        };
        let scale = self.scale;
        // The cut is made against the rounded page's size: a page sized again
        // needs it again, even with the hole where it was.
        let cut = self.cut_bounds().and_then(|over| {
            let over = Bounds::new(
                gpui::point(over.origin.x * scale, over.origin.y * scale),
                gpui::size(over.size.width * scale, over.size.height * scale),
            );
            page_hole(page, over)
        });
        if self.hole == cut && !self.stale {
            return;
        }
        let rect = cut.map(|(_, hole)| {
            #[cfg(target_os = "macos")]
            let rect = wry::Rect {
                position: wry::dpi::LogicalPosition::new(
                    f64::from(f32::from(hole.origin.x)),
                    f64::from(f32::from(hole.origin.y)),
                )
                .into(),
                size: wry::dpi::LogicalSize::new(
                    f64::from(f32::from(hole.size.width)),
                    f64::from(f32::from(hole.size.height)),
                )
                .into(),
            };
            #[cfg(target_os = "linux")]
            let rect = wry::Rect {
                position: wry::dpi::PhysicalPosition::new(
                    f32::from(hole.origin.x).round() as i32,
                    f32::from(hole.origin.y).round() as i32,
                )
                .into(),
                size: wry::dpi::PhysicalSize::new(
                    f32::from(hole.size.width).round() as u32,
                    f32::from(hole.size.height).round() as u32,
                )
                .into(),
            };
            rect
        });
        #[cfg(target_os = "linux")]
        let _trap = LinuxXErrorTrap::new("document_update_x_error");
        let failed = view.set_hole(rect).err();
        // Only a shape the server took is kept: a failed one is tried again
        // on the next paint.
        if failed.is_none() {
            self.hole = cut;
        }
        self.stale = failed.is_some();
        // A page that cannot be cut is hidden while something lies over it,
        // as before pages were cut, and shown again once nothing does.
        let uncut = failed.is_some() && cut.is_some();
        if self.uncut != uncut {
            if let Some(error) = failed.filter(|_| uncut) {
                tracing::warn!(event = "document_cut_failed", %error);
                self.release_focus();
            }
            if uncut {
                self.was_shown = false;
            }
            self.uncut = uncut;
            let _ = view.set_visible(!uncut);
        }
    }

    /// Whether a view was visible after the last paint.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn was_shown(&self) -> bool {
        self.was_shown
    }

    /// Whether a view is to be made at `place`: there is none, nothing hides
    /// it and it has room.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn wants_view(&self, place: &Place) -> bool {
        self.view.is_none()
            && !self.occluded
            && place.bounds.size.width > gpui::px(0.)
            && place.bounds.size.height > gpui::px(0.)
    }

    /// Take `view`, made at its place.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn put(&mut self, view: wry::WebView) {
        #[cfg(target_os = "macos")]
        {
            self.home = window_of(&view);
        }
        self.view = Some(NativeView::new(view, self.parked.clone()));
    }

    /// Whether a paint at `place` moves the view or shows it again.
    #[cfg(target_os = "linux")]
    pub fn changes(&self, place: &Place) -> bool {
        self.bounds != Some(place.bounds) || (self.parked.get() && !self.occluded)
    }

    /// Move the view to `place` when it stands elsewhere.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn move_to(&self, place: &Place) -> Result<(), String> {
        if self.bounds != Some(place.bounds)
            && !self.away()
            && let Some(view) = &self.view
        {
            view.set_bounds(place.rect)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    /// In place again: show a parked page, cut where it now stands before it
    /// is mapped.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn unpark(&mut self, place: &Place) -> Result<(), String> {
        if self.parked.get()
            && !self.occluded
            && !self.away()
            && let Some(view) = &self.view
        {
            view.park(false);
            self.bounds = Some(place.bounds);
            self.scale = place.scale;
            self.apply_hole();
            if let Some(view) = &self.view {
                view.set_visible(!self.uncut)
                    .map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    }

    /// End a paint at `place`: round the view and cut it there.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub fn settle(&mut self, place: &Place) {
        if self.away() {
            return;
        }
        #[cfg(target_os = "macos")]
        self.round(place.corners, place.radius);
        self.bounds = Some(place.bounds);
        self.scale = place.scale;
        self.apply_hole();
        self.was_shown = self.has_live_view();
    }

    #[cfg(target_os = "macos")]
    fn round(&mut self, corners: (bool, bool), radius: f32) {
        if let Some(view) = &self.view {
            let rounded = (corners, radius);
            // A view never rounded needs nothing for square corners; a
            // rounded one is undone. Only a change the layer took is kept.
            let square = |rounded: Option<((bool, bool), f32)>| {
                rounded.is_none_or(|(corners, _)| corners == (false, false))
            };
            if corners == (false, false) && square(self.rounded) {
                self.rounded = Some(rounded);
            } else if self.rounded != Some(rounded) {
                use wry::WebViewExtMacOS;
                let webview = view.webview();
                let object: &objc2::runtime::AnyObject = &webview;
                let restore = self.clipped.unwrap_or(false);
                if let Some(before) = agent_interface_webview_host::round_bottom_corners(
                    object,
                    corners,
                    f64::from(rounded.1),
                    restore,
                ) {
                    // Remember the clipping from before the first
                    // rounding; squared again, the layer has it back.
                    if corners == (false, false) {
                        self.clipped = None;
                    } else if square(self.rounded) {
                        self.clipped = Some(before);
                    }
                    self.rounded = Some(rounded);
                }
            }
        }
    }
}

/// A pane card in a window: windows of one library show the same panes.
type CardKey = (gpui::WindowId, String);

thread_local! {
    /// The inside of each pane card, by window and pane, as last laid out.
    static CARDS: std::cell::RefCell<std::collections::HashMap<CardKey, Bounds<Pixels>>> =
        Default::default();
}

/// Forget `window`'s pane cards before it lays them out again.
pub(in crate::desktop) fn forget_cards(window: &Window) {
    let here = window.window_handle().window_id();
    CARDS.with(|cards| cards.borrow_mut().retain(|(at, _), _| *at != here));
}

/// Note the inside of pane `id`'s card in `window`, within its border, so a
/// web view in it knows where the card's rounded corners are.
pub(in crate::desktop) fn note_card(window: &Window, id: &str, inside: Bounds<Pixels>) {
    let key = (window.window_handle().window_id(), id.to_owned());
    CARDS.with(|cards| {
        cards.borrow_mut().insert(key, inside);
    });
}

/// The rounded page's size and the part of it cut out by `over`, relative to
/// the rounded page's top-left. Wry places the page at whole points (pixels on
/// Linux), rounded; any edge of `over` that reaches the unrounded page's edge
/// goes to the rounded page's edge so a full-page cover leaves no strip. All
/// other edges stay where they are.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn page_hole(
    page: Bounds<Pixels>,
    over: Bounds<Pixels>,
) -> Option<(gpui::Size<Pixels>, Bounds<Pixels>)> {
    if over.size.width <= gpui::px(0.) || over.size.height <= gpui::px(0.) {
        return None;
    }
    let rounded = Bounds::new(
        gpui::point(page.origin.x.round(), page.origin.y.round()),
        gpui::size(page.size.width.round(), page.size.height.round()),
    );
    let tolerance = gpui::px(0.01);
    let left = if over.left() <= page.left() + tolerance {
        rounded.left()
    } else {
        over.left().max(rounded.left())
    };
    let top = if over.top() <= page.top() + tolerance {
        rounded.top()
    } else {
        over.top().max(rounded.top())
    };
    let right = if over.right() >= page.right() - tolerance {
        rounded.right()
    } else {
        over.right().min(rounded.right())
    };
    let bottom = if over.bottom() >= page.bottom() - tolerance {
        rounded.bottom()
    } else {
        over.bottom().min(rounded.bottom())
    };
    (left < right && top < bottom).then(|| {
        let hole = Bounds::new(
            gpui::point(left - rounded.left(), top - rounded.top()),
            gpui::size(right - left, bottom - top),
        );
        (rounded.size, hole)
    })
}

/// Which bottom corners of a view at `bounds` meet a bottom corner of one of
/// the pane `cards`' insides: left and right. A corner of anything smaller
/// than a card, such as a scrolled area, is not rounded.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn bottom_corners(
    bounds: Bounds<Pixels>,
    cards: impl IntoIterator<Item = Bounds<Pixels>>,
) -> (bool, bool) {
    let meets = |a: Pixels, b: Pixels| (a - b).abs() < gpui::px(1.);
    cards
        .into_iter()
        .fold((false, false), |(left, right), card| {
            let bottom = meets(bounds.bottom(), card.bottom());
            (
                left || (bottom && meets(bounds.left(), card.left())),
                right || (bottom && meets(bounds.right(), card.right())),
            )
        })
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests;
