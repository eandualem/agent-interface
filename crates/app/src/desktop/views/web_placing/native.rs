//! The system web view that [`Placing`](super::Placing) stands: whether it is
//! live and whether it has the keyboard.

#[cfg(target_os = "linux")]
thread_local! {
    static LIVE_VIEWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The page pressed last, with its [`Placing::focused`](super::Placing::focused) and its window.
    static PRESSED: std::cell::RefCell<
        Option<(std::rc::Weak<NativeView>, Parked, gpui::AnyWindowHandle)>,
    > = const { std::cell::RefCell::new(None) };
}

/// Whether any view is neither parked nor gone.
#[cfg(target_os = "linux")]
pub(in crate::desktop::views) fn any_live() -> bool {
    LIVE_VIEWS.with(|count| count.get() != 0)
}

#[cfg(all(test, target_os = "linux"))]
pub(in crate::desktop::views) fn simulate_page(live: bool) {
    LIVE_VIEWS.with(|count| count.set(usize::from(live)));
}

/// A page's view, and whether it is parked: a parked view is not live.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) struct NativeView(Option<wry::WebView>, Parked);

#[cfg(any(target_os = "macos", target_os = "linux"))]
impl NativeView {
    pub fn new(view: wry::WebView, parked: Parked) -> Self {
        #[cfg(target_os = "linux")]
        LIVE_VIEWS.with(|count| count.set(count.get() + 1));
        Self(Some(view), parked)
    }

    /// Hide or show it again for its parking.
    pub fn park(&self, parked: bool) {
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
pub(in crate::desktop::views) type Parked = std::rc::Rc<std::cell::Cell<bool>>;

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
pub(in crate::desktop::views) struct LinuxXErrorTrap {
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
        // X hands the focus of a destroyed window up to its parent, here the page's
        // container, and once that is destroyed too, to nobody.
        if has_focus(self) {
            let _ = self.focus_parent();
        }
        drop(self.0.take());
        if !self.1.get() {
            LIVE_VIEWS.with(|count| count.set(count.get() - 1));
        }
    }
}

/// Whether the page in `view` gets the keys typed with the pointer over it. X
/// gives a key to the innermost window under the pointer that selects keys, up
/// to the one with the focus: a page whose windows do not leaves them to the app.
#[cfg(target_os = "linux")]
fn give_keys(view: &webkit2gtk::WebView, given: bool) {
    use gtk::gdk::EventMask;
    use gtk::prelude::WidgetExt;
    // X knows the toplevel's window alone, until GTK's X input method asks for
    // the view's own: GDK then makes that one too, with the keys noted for it.
    let toplevel = view.toplevel().and_then(|top| top.window());
    for window in toplevel.into_iter().chain(view.window()) {
        let mut events = window.events();
        events.set(
            EventMask::KEY_PRESS_MASK | EventMask::KEY_RELEASE_MASK,
            given,
        );
        if events != window.events() {
            window.set_events(events);
        }
    }
}

/// Leave the keys to the app again.
#[cfg(target_os = "linux")]
pub(super) fn take_keys(view: &NativeView) {
    use wry::WebViewExtUnix;
    give_keys(&view.webview(), false);
}

/// Leave the keys to the app until the page in `view` is pressed. The press
/// itself counts, not the page's notice of it: a busy page sends that late.
/// `focused` is set with it, so a page hidden in between gives them back. The
/// page pressed before loses both here, since GPUI does not hear this press. X's
/// focus is not touched: the press has just brought it to this page.
#[cfg(target_os = "linux")]
pub(super) fn give_keys_once_pressed(
    view: &std::rc::Rc<NativeView>,
    focused: Parked,
    window: gpui::AnyWindowHandle,
) {
    use gtk::prelude::WidgetExt;
    use wry::WebViewExtUnix;
    take_keys(view);
    let pressed = std::rc::Rc::downgrade(view);
    view.webview().connect_button_press_event(move |native, _| {
        let before = PRESSED.replace(Some((pressed.clone(), focused.clone(), window)));
        if let Some((before, its_focused, _)) = before
            && !std::rc::Rc::ptr_eq(&its_focused, &focused)
        {
            its_focused.set(false);
            if let Some(before) = before.upgrade() {
                take_keys(&before);
            }
        }
        focused.set(true);
        give_keys(native, true);
        gtk::glib::Propagation::Proceed
    });
}

/// WebKit can put the first responder on the page itself or a view inside it.
/// Ask its own window, even when another window is in front.
#[cfg(target_os = "macos")]
pub(super) fn has_focus(view: &NativeView) -> bool {
    use objc2_app_kit::NSView;
    use wry::WebViewExtMacOS;

    let web = view.webview();
    let Some(responder) = web.window().and_then(|window| window.firstResponder()) else {
        return false;
    };
    let page: &NSView = &web;
    responder
        .downcast_ref::<NSView>()
        .is_some_and(|first| std::ptr::eq(first, page) || first.isDescendantOf(page))
}

/// Whether the page in `view` has X's focus. X is asked, not GTK: that counts the
/// focus as gone while a window manager holds a key grab, as for Alt+F4, though X
/// leaves it at the page.
#[cfg(target_os = "linux")]
pub(super) fn has_focus(view: &NativeView) -> bool {
    use wry::WebViewExtUnix;
    let _trap = LinuxXErrorTrap::new("document_update_x_error");
    view.has_focus()
}

/// The window whose page has X's focus. The page holds it in a window of its own
/// that GPUI does not know, so to GPUI no window is the active one. None while
/// another program has the focus, whichever page was pressed last.
#[cfg(target_os = "linux")]
pub(in crate::desktop) fn window_of_focused_page() -> Option<gpui::AnyWindowHandle> {
    PRESSED.with_borrow(|pressed| {
        let (view, _, window) = pressed.as_ref()?;
        let view = view.upgrade()?;
        has_focus(&view).then_some(*window)
    })
}
