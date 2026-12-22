//! The Browser view: a live picture of an agent's browser that the person can
//! use as a browser.
//!
//! The view exists while its pane is shown. It holds a [`Stream`] only then,
//! so a hidden or closed view receives no frames and sends no input. Clicks,
//! drags and the wheel in the frame reach the page at the same spot; once a
//! click in the frame gives the view the keyboard, keys and text reach it
//! too. Open in Chrome brings the agent's own window forward, or opens the
//! page's address in the person's Chrome when the agent's browser has no
//! window. The pane is saved as an empty pane, so a Browser view is not
//! restored.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    ops::Range,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use futures::{StreamExt, channel::mpsc};
use gpui::{
    Bounds, Context, Corners, DispatchPhase, ElementInputHandler, EntityInputHandler, FocusHandle,
    HitboxBehavior, KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollDelta, ScrollWheelEvent, SharedString, Size,
    Task, UTF16Selection, Window, canvas, div, prelude::*, px,
};

use super::{
    components as ui,
    design::{colors, tokens},
};
use agent_interface_roster::profiles::agent_browser::BrowserPage;

use crate::agent_browser::{
    self, Session, Viewport,
    stream::{ALT, Button, CTRL, Frame, Input, Key, KeyKind, META, Pointer, SHIFT, State, Stream},
};

pub(super) struct BrowserView {
    pub agent: String,
    /// The agent's session, or none once it has ended.
    session: Option<Session>,
    /// The name of the browser Agent Interface Core runs that this view watches,
    /// through the DevTools endpoint Core gives the owner; none for an
    /// agent's session.
    watched: Option<String>,
    stream: Option<Stream>,
    /// The frame on screen.
    frame: Option<Frame>,
    /// Frames of an earlier session, to release when the view next paints.
    retired: Vec<Frame>,
    /// Whether the browser has a window to bring forward; none while unknown.
    window: Option<agent_browser::Window>,
    /// Whether the stream has been live since its last connection began.
    live: bool,
    /// The newest look for the window; a newer look replaces and cancels it,
    /// so an earlier answer never overwrites a later one.
    probe: Option<Task<()>>,
    /// Set while a wake from the stream waits to be taken.
    woken: Arc<AtomicBool>,
    wake: mpsc::UnboundedSender<()>,
    _woken: Task<()>,
    /// The size in points the page was last drawn in, and the window's scale.
    area: Rc<Cell<Option<(f32, f32, f32)>>>,
    /// The viewport last set for each page, shared with every view.
    shapes: Shapes,
    /// When to give the agent's browser the pane's size, and the wait for it.
    settle: Settle,
    fitting: Option<Task<()>>,
    /// Whether the page's first frame has asked for the pane's size.
    attached: bool,
    /// Whether a failed resize has been logged.
    fit_failed: bool,
    /// Tells this view from others in `shapes`.
    id: u64,
    /// Holds the keyboard while the person uses the page.
    focus: FocusHandle,
    /// The mouse as the page last heard of it.
    pointing: Pointing,
    /// The printable keystroke just pressed, whose text the input handler
    /// brings next.
    typed: Option<(Keystroke, bool)>,
    /// The text an input method is composing.
    marked: Option<String>,
    /// The page point the person last pressed, near which the input method
    /// shows its window.
    caret: Option<(f32, f32)>,
    /// The agent's clean browser this view watches.
    clean: Option<CleanView>,
}

/// What a view of an agent's clean browser shows of it.
struct CleanView {
    browser: Clean,
    /// Set once the service records it closed.
    ended: bool,
}

impl BrowserView {
    pub fn new(
        agent: String,
        session: Option<Session>,
        shapes: Shapes,
        cx: &mut Context<Self>,
    ) -> Self {
        let (wake, mut wakes) = mpsc::unbounded();
        let woken = Arc::new(AtomicBool::new(false));
        let taken = woken.clone();
        let task = cx.spawn(async move |this, cx| {
            while wakes.next().await.is_some() {
                taken.store(false, Ordering::Relaxed);
                if this.update(cx, |view, cx| view.woke(cx)).is_err() {
                    break;
                }
            }
        });
        let mut view = Self {
            agent,
            session: None,
            watched: None,
            stream: None,
            frame: None,
            retired: Vec::new(),
            window: None,
            live: false,
            probe: None,
            woken,
            wake,
            _woken: task,
            area: Rc::default(),
            shapes,
            settle: Settle::default(),
            fitting: None,
            attached: false,
            fit_failed: false,
            id: {
                static VIEWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                VIEWS.fetch_add(1, Ordering::Relaxed)
            },
            focus: cx.focus_handle(),
            pointing: Pointing::default(),
            typed: None,
            marked: None,
            caret: None,
            clean: None,
        };
        view.set_session(session, cx);
        view
    }

    /// A view, under `key`, of the browser `name` Agent Interface Core runs,
    /// through the DevTools `endpoint` it gives the owner: its page `target`
    /// when one is named, else its first page; with `strict`, that page
    /// only. Core sizes and shows its window, so this view does neither.
    pub fn watching(
        key: String,
        name: String,
        endpoint: String,
        (target, strict): (Option<String>, bool),
        shapes: Shapes,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::new(key, None, shapes, cx);
        view.watched = Some(name);
        let (wake, woken) = (view.wake.clone(), view.woken.clone());
        view.stream = Some(Stream::open_endpoint(endpoint, target, strict, move || {
            if !woken.swap(true, Ordering::Relaxed) {
                let _ = wake.unbounded_send(());
            }
        }));
        view
    }

    /// Make this view one of `browser`, an agent's clean browser.
    pub fn set_clean(&mut self, browser: Clean) {
        self.clean = Some(CleanView {
            browser,
            ended: false,
        });
    }

    /// The service records its clean browser closed: the view stops
    /// watching it and says so.
    pub fn end(&mut self, cx: &mut Context<Self>) {
        match &mut self.clean {
            Some(clean) => clean.ended = true,
            // A browser the service runs for a hold that ended.
            None if self.watched.is_some() => {}
            None => return,
        }
        self.stream = None;
        self.retired.extend(self.frame.take());
        cx.notify();
    }

    /// Follow the session as discovery last found it.
    pub fn set_session(&mut self, session: Option<Session>, cx: &mut Context<Self>) {
        if self.session == session || self.watched.is_some() {
            return;
        }
        let page = |session: &Option<Session>| session.as_ref().map(|s| (s.pid, s.target.clone()));
        let same_page = page(&self.session) == page(&session);
        if !same_page {
            // A new browser or tab never shows the picture of the one before it.
            self.retired.extend(self.frame.take());
            self.stream = session
                .as_ref()
                .and_then(|session| Some((session.pid, session.target.clone()?)))
                .map(|(daemon, target)| {
                    let (wake, woken) = (self.wake.clone(), self.woken.clone());
                    Stream::open(daemon, target, move || {
                        if !woken.swap(true, Ordering::Relaxed) {
                            let _ = wake.unbounded_send(());
                        }
                    })
                });
            self.window = None;
            self.live = false;
            self.attached = false;
            // Nothing the person did in the old page belongs to the new one.
            self.pointing = Pointing::default();
            (self.typed, self.marked, self.caret) = (None, None, None);
            if let Some(pid) = session.as_ref().map(|session| session.pid) {
                self.check_window(pid, false, None, cx);
            }
        } else if
        // Only a missing window can change for the same daemon.
        matches!(self.window, None | Some(agent_browser::Window::NotStarted))
            && let Some(pid) = session.as_ref().map(|session| session.pid)
        {
            // The daemon may have started its Chrome since the last look.
            self.check_window(pid, false, None, cx);
        }
        self.session = session;
        cx.notify();
    }

    /// Something new came from the stream. Its first frames after a
    /// connection mean the daemon's Chrome is running, so look for its
    /// window again if none was found.
    fn woke(&mut self, cx: &mut Context<Self>) {
        let live = self.stream.as_ref().map(Stream::state) == Some(State::Live);
        if live
            && !self.live
            // Only a missing window can change for the same daemon.
            && matches!(self.window, None | Some(agent_browser::Window::NotStarted))
            && let Some(pid) = self.session.as_ref().map(|session| session.pid)
        {
            self.check_window(pid, false, None, cx);
        }
        self.live = live;
        cx.notify();
    }

    /// The page's title as the stream last reported it.
    pub fn title(&self) -> Option<String> {
        self.stream.as_ref()?.page().1
    }

    /// The page's current address: as Chrome lists it, else as agent-browser
    /// last recorded it.
    fn address(&self) -> Option<String> {
        let (listed, _) = self.stream.as_ref().map(Stream::page).unwrap_or_default();
        listed.or_else(|| self.session.as_ref()?.address.clone())
    }

    /// Give the agent's browser this pane's size once the pane holds still:
    /// the view shows a page for the first time, was resized, or, with
    /// `chosen`, was chosen, which makes it the view that sizes the browser.
    pub fn claim(&mut self, chosen: bool, cx: &mut Context<Self>) {
        if chosen && let Some(session) = &self.session {
            self.shapes.choose(session.pid, self.id);
        }
        self.settle.moved(Instant::now());
        self.fitting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = this.update(cx, |view, cx| view.fit(cx));
        }));
    }

    /// Set the agent's viewport to the pane's size in points, at the window's
    /// scale, unless the page has it already.
    fn fit(&mut self, cx: &mut Context<Self>) {
        if !self.settle.due(Instant::now()) {
            return;
        }
        if self.watched.is_some() {
            self.limit_frames();
            return;
        }
        if !sizable(self.window) {
            return;
        }
        let (Some((across, down, scale)), Some(session)) = (self.area.get(), &self.session) else {
            return;
        };
        let Some(target) = session.target.clone() else {
            return;
        };
        if !self.shapes.may(session.pid, self.id) {
            return;
        }
        let (page, viewport) = ((session.pid, target), viewport((across, down), scale));
        let shown = self.frame.as_ref().map(|frame| (frame.width, frame.height));
        if !self.shapes.needed(&page, viewport, shown) || !self.shapes.start(&page, viewport) {
            return;
        }
        let (session, shapes) = (session.clone(), self.shapes.clone());
        cx.spawn(async move |this, cx| {
            let mut viewport = viewport;
            loop {
                let (asked, size) = (session.clone(), viewport);
                let set = cx
                    .background_executor()
                    .spawn(async move { agent_browser::set_viewport(&asked, size) })
                    .await;
                match &set {
                    // The session ended since discovery last looked.
                    Err(error) if error.kind() == std::io::ErrorKind::NotConnected => {
                        tracing::debug!(event = "browser_viewport_ended", %error, "Agent browser ended before its resize");
                    }
                    Err(error) => {
                        let _ = this.update(cx, |view, _| {
                            if !std::mem::replace(&mut view.fit_failed, true) {
                                tracing::warn!(event = "browser_viewport_failed", %error, "Agent browser not resized");
                            }
                        });
                    }
                    Ok(()) => {}
                }
                match shapes.ended(&page, viewport, set.is_ok()) {
                    Some(next) => viewport = next,
                    None => break,
                }
            }
        })
        .detach();
    }

    /// Ask a browser Core runs for frames of the size the pane draws them
    /// at, in the screen's pixels. The stream restarts only for another size.
    fn limit_frames(&self) {
        let (Some((across, down, scale)), Some(frame), Some(stream)) =
            (self.area.get(), &self.frame, &self.stream)
        else {
            return;
        };
        let page = frame.page();
        let (width, height) = limit(room((across, down), scale, page, frame.scale), page);
        // Folded away: frames of no size are not worth asking for.
        if width > 0 && height > 0 {
            stream.limit((width, height));
        }
    }

    /// The frames holding a texture, to release when the view goes.
    pub fn take_shown(&mut self) -> Vec<Frame> {
        self.retired.drain(..).chain(self.frame.take()).collect()
    }

    /// Learn whether the daemon `pid`'s browser has a window, and bring it
    /// forward when `open` asks for that, or open `address`, the page's
    /// address when the person clicked, when it has none.
    fn check_window(
        &mut self,
        pid: u32,
        open: bool,
        address: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let found = cx
            .background_executor()
            .spawn(async move { agent_browser::window(pid) });
        self.probe = Some(cx.spawn(async move |this, cx| {
            let window = found.await;
            let _ = this.update(cx, |view, cx| {
                if view.session.as_ref().map(|session| session.pid) != Some(pid) {
                    return;
                }
                #[cfg(target_os = "macos")]
                if open {
                    match window {
                        agent_browser::Window::Shown(chrome) => {
                            agent_browser::bring_forward(chrome);
                        }
                        // Without a window, the person's own Chrome shows the
                        // page, unless the agent's Chrome may be using its profile.
                        agent_browser::Window::Headless { own_profile: true } => {
                            if let Some(address) = address {
                                cx.background_executor()
                                    .spawn(async move { agent_browser::open_in_chrome(&address) })
                                    .detach();
                            }
                        }
                        agent_browser::Window::Headless { own_profile: false }
                        | agent_browser::Window::NotStarted => {}
                    }
                }
                #[cfg(not(target_os = "macos"))]
                let _ = (open, address);
                // A browser the daemon started may now be given the pane's
                // size, which its page's first frame may have asked for.
                if !sizable(view.window) && sizable(Some(window)) {
                    view.claim(false, cx);
                }
                view.window = Some(window);
                cx.notify();
            });
        }));
    }

    /// This view is the one chosen: it sizes its browser, also one started
    /// anew under another daemon.
    pub fn chosen(&mut self) {
        if let Some(session) = &self.session {
            self.shapes.choose(session.pid, self.id);
        }
    }

    /// Whether the view draws the page live, as its frame, now, so it takes
    /// input: a hidden page's screenshot takes none, nor does a picture kept
    /// from an earlier connection until Chrome sends a frame on this one.
    fn showing(&self) -> bool {
        (self.session.is_some() || self.watched.is_some())
            && self.frame.is_some()
            && self
                .stream
                .as_ref()
                .is_some_and(|stream| !stream.still() && matches!(stream.state(), State::Live))
    }

    /// Whether the page watched strictly is no longer in its browser.
    fn page_closed(&self) -> bool {
        self.stream
            .as_ref()
            .is_some_and(|stream| stream.state() == State::Closed)
    }

    /// Send `input` to the page shown, if one is.
    /// A release, as one the pointer's state makes up, goes even to a
    /// view-only page, so it holds no button once it shows.
    fn send(&self, input: Input) {
        if (self.showing() || matches!(input, Input::Released(_)))
            && let Some(stream) = &self.stream
        {
            stream.send(input);
        }
    }

    /// Whether the view has the keyboard.
    pub fn has_focus(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    /// Whether an input method is composing text for the page.
    pub fn composing(&self) -> bool {
        self.marked.is_some()
    }

    /// A press at `at`, the page point under it, or beside the frame.
    fn pressed(&mut self, event: &MouseDownEvent, at: Option<(f32, f32)>) {
        let (Some(at), Some(button)) = (at, pressable(event.button, &event.modifiers)) else {
            return;
        };
        if !self.showing() {
            return;
        }
        self.caret = Some(at);
        let pressed = self.pointing.press(at, button, event.click_count);
        self.send(pressed);
    }

    /// A release, wherever it is, of a button pressed in the frame.
    fn released(&mut self, event: &MouseUpEvent, at: Option<(f32, f32)>) {
        let (Some(at), Some(button)) = (at, button(event.button)) else {
            return;
        };
        // Sent even while the page can't be reached, so the next connection
        // still releases the button in the page.
        if let Some(released) = self.pointing.release(at, button, event.click_count)
            && let Some(stream) = &self.stream
        {
            stream.send(released);
        }
    }

    /// A move, at the page point `at` or beside the frame.
    fn moved(&mut self, event: &MouseMoveEvent, at: Option<(f32, f32)>) {
        let pressed = event.pressed_button.is_some();
        for input in self
            .pointing
            .moved(at, pressed, mouse_modifiers(&event.modifiers))
        {
            self.send(input);
        }
    }

    /// Keys for the page while the view has the keyboard. App shortcuts ran
    /// before this, and a printable key waits for its text.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.typed = None;
        // Without a page shown, keys stay the app's; while an input method
        // composes, they are its own.
        if !window.is_window_active() || !self.showing() || self.marked.is_some() {
            return;
        }
        let keystroke = &event.keystroke;
        // A key the app or its menu acts on is never also the page's: its
        // binding or workspace command ran before this and may have let the
        // key go on, as Copy does.
        let owned = || {
            !cx.key_bindings()
                .borrow()
                .all_bindings_for_input(std::slice::from_ref(keystroke))
                .is_empty()
                || super::shortcuts::command_for(keystroke).is_some()
                || super::shortcuts::numbered(keystroke).is_some()
        };
        match key_press(keystroke, event.is_held, cfg!(target_os = "macos")) {
            Press::Send(_) if owned() => {}
            Press::Send(keys) => {
                for key in keys {
                    self.send(Input::Key(key));
                }
                // The app's own Cmd keys are never sent, so none acts twice.
                if !goes_on(keystroke, cfg!(target_os = "macos")) {
                    cx.stop_propagation();
                }
            }
            Press::Type => self.typed = Some((event.keystroke.clone(), event.is_held)),
            Press::Pass => {}
        }
    }

    /// Select All, from its shortcut or the Edit menu, selects in the page.
    fn select_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shortcut = if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        };
        let keystroke = Keystroke::parse(shortcut).expect("select all");
        match key_press(&keystroke, false, cfg!(target_os = "macos")) {
            Press::Send(keys) if window.is_window_active() && self.showing() => {
                for key in keys {
                    self.send(Input::Key(key));
                }
            }
            _ => cx.propagate(),
        }
    }

    /// Why Open in Chrome cannot be used now, if it cannot. `address` is the
    /// page's current address.
    fn open_refused(&self, address: Option<&str>) -> Option<&'static str> {
        refusal(self.session.is_none(), self.window, address)
    }
}

/// What the header shows of an agent's clean browser: since when it is
/// open, or that it closed. The agent alone opens and closes it, always
/// headless, so the header says nothing of either.
fn clean_header(clean: &CleanView) -> Vec<gpui::AnyElement> {
    if clean.ended {
        return vec![ui::tag("Closed", ui::Tone::Quiet).into_any_element()];
    }
    clean
        .browser
        .started_at
        .as_deref()
        .and_then(since)
        .map(|since| {
            div()
                .flex_shrink_0()
                .text_color(colors().muted)
                .child(since)
                .into_any_element()
        })
        .into_iter()
        .collect()
}

/// The header's mark on a page hidden behind the one its agent uses: its
/// picture is a screenshot, and the page takes no input until it shows.
fn view_only(stale: bool) -> impl IntoElement {
    let (id, label, tone, tip) = if stale {
        (
            "browser-refresh-failed",
            "View only · Refresh failed",
            ui::Tone::Attention,
            "The picture may be out of date. The app is trying to refresh it.",
        )
    } else {
        (
            "browser-view-only",
            "View only",
            ui::Tone::Quiet,
            "The agent is using another page. This picture refreshes every second. You can use the page once it shows live.",
        )
    };
    div()
        .id(id)
        .flex_shrink_0()
        .child(ui::tag(label, tone))
        .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip)).into())
}

/// When a browser opened, as `since 10:12` today and `since 6 Dec` before.
fn since(at: &str) -> Option<String> {
    let at = chrono::DateTime::parse_from_rfc3339(at)
        .ok()?
        .with_timezone(&chrono::Local);
    let today = chrono::Local::now().date_naive();
    Some(if at.date_naive() == today {
        format!("since {}", at.format("%-H:%M"))
    } else {
        format!("since {}", at.format("%-d %b"))
    })
}

/// Why Open in Chrome cannot be used, if it cannot: `ended` once the browser
/// has ended, `window` once known, and `address` the page's current address.
fn refusal(
    ended: bool,
    window: Option<agent_browser::Window>,
    address: Option<&str>,
) -> Option<&'static str> {
    use agent_browser::Window;
    if cfg!(not(target_os = "macos")) {
        return Some("Not available on Linux yet");
    }
    match window {
        _ if ended => Some("The browser ended"),
        None => Some("Looking for its window…"),
        // Opening it could reach the agent's Chrome instead of the person's.
        Some(Window::Headless { own_profile: false }) => {
            Some("This browser has no profile of its own")
        }
        Some(Window::Headless { .. }) if address.and_then(agent_browser::web_address).is_none() => {
            Some("This page has no web address to open")
        }
        Some(Window::Headless { .. } | Window::Shown(_)) => None,
        Some(Window::NotStarted) => {
            Some("agent-browser did not open this browser, so its window can't be found")
        }
    }
}

impl Drop for BrowserView {
    fn drop(&mut self) {
        self.shapes.release(self.id);
    }
}

impl Render for BrowserView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        for old in self.retired.drain(..) {
            let _ = window.drop_image(old.image);
        }
        if let Some(frame) = self.stream.as_ref().and_then(Stream::take_frame) {
            let page = frame.page();
            if let Some(old) = self.frame.replace(frame) {
                // A page that changed size may be drawn at another.
                if self.watched.is_some() && old.page() != page {
                    self.claim(false, cx);
                }
                let _ = window.drop_image(old.image);
            }
        }
        // A closed page's picture is never drawn again.
        if self.page_closed()
            && let Some(old) = self.frame.take()
        {
            let _ = window.drop_image(old.image);
        }
        if !self.attached && self.frame.is_some() {
            self.attached = true;
            self.claim(false, cx);
        }
        let focused = self.focus.is_focused(window);
        let live = window.is_window_active() && self.showing();
        // A key or composition begun before the keyboard or page went is over.
        if !(focused && live) {
            (self.typed, self.marked) = (None, None);
        }
        if let Some(stream) = &self.stream {
            stream.set_focused(focused && live);
            if !live {
                stream.set_hovered(false);
            }
        }
        let address = self.address();
        let site = site_name(self.title().as_deref(), address.as_deref());
        let refused = self.open_refused(address.as_deref());
        let pid = self.session.as_ref().map(|session| session.pid);
        let open = ui::button(
            SharedString::from(format!("browser-open-{}", self.agent)),
            "Open in Chrome",
            ui::Button::Secondary,
        )
        .child(ui::icon("arrow-up-right", t.size.icon - 2.0, c.muted))
        .when_some(refused, |button, why| {
            button
                .opacity(0.5)
                .cursor_default()
                .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(why)).into())
        })
        .when_some(pid.filter(|_| refused.is_none()), |button, pid| {
            button.on_click(cx.listener(move |view, _, _, cx| {
                // Look again: the browser may have been started anew.
                let address = view.address();
                view.check_window(pid, true, address, cx);
            }))
        });
        let named = |name: String| {
            div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(name)
        };
        // The names give way before Open in Chrome, and a long title before
        // the agent's name.
        let names = div()
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .items_center()
            .gap(px(t.space.s8))
            .child("·")
            .child(
                named(self.watched.clone().unwrap_or_else(|| self.agent.clone())).flex_shrink_0(),
            )
            .when_some(site, |names, site| names.child("·").child(named(site)));
        let stale = self.stream.as_ref().is_some_and(Stream::stale_picture);
        let header = ui::view_header("globe", "Browser")
            .child(names)
            // Core's own browser is shown to the person from the Access quick view.
            .when(self.watched.is_none(), |header| header.child(open))
            .when(self.stream.as_ref().is_some_and(Stream::still), |header| {
                header.child(view_only(stale))
            })
            .when_some(self.clean.as_ref(), |header, clean| {
                header.children(clean_header(clean))
            });
        let quiet = |text: &'static str| {
            ui::text(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(c.muted),
                &t.text.body,
            )
            // Without the page, a press does not give the view the keyboard;
            // anything drawn over this keeps its own.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .child(text)
        };
        let state = self.stream.as_ref().map(Stream::state);
        let ended = self.clean.as_ref().is_some_and(|clean| clean.ended);
        let body = match (&self.session, &self.frame, state) {
            _ if ended => quiet("The agent's browser was closed.").into_any_element(),
            (None, _, _) if self.watched.is_none() => {
                quiet("The browser ended.").into_any_element()
            }
            // Watched through the service, which gave its hold's endpoint.
            (_, _, None) if self.watched.is_some() => {
                quiet("The agent no longer holds this browser.").into_any_element()
            }
            (_, _, None) => quiet("This browser has no page yet.").into_any_element(),
            (_, _, Some(State::Unreachable)) => {
                quiet("Can't reach the browser's page. Trying again…").into_any_element()
            }
            (_, _, Some(State::Closed)) => quiet("This page was closed.").into_any_element(),
            (_, None, _) if stale => {
                quiet("Couldn't refresh the picture. Trying again…").into_any_element()
            }
            // The whole page, as large as `room` lets it be.
            (_, Some(frame), _) => {
                let (image, page, browser) = (frame.image.clone(), frame.page(), frame.scale);
                let pixels = image.size(0).map(|side| i32::from(side) as f32);
                let (drawn, entity) = (self.area.clone(), cx.entity());
                let (view, focus) = (entity.downgrade(), self.focus.clone());
                let ring = focused.then_some(c.focus);
                canvas(
                    move |area, window, _| {
                        let band = window.insert_hitbox(area, HitboxBehavior::Normal);
                        let scale = window.scale_factor();
                        let area = snapped(area, scale);
                        let shown = placed(pixels, area, scale, page, browser);
                        (
                            area,
                            shown,
                            band,
                            window.insert_hitbox(shown, HitboxBehavior::Normal),
                        )
                    },
                    move |_, (area, shown, band, hitbox), window, cx| {
                        let (across, down) = points(area.size);
                        let size = (across, down, window.scale_factor());
                        if drawn.replace(Some(size)) != Some(size) {
                            let view = view.clone();
                            cx.defer(move |cx| {
                                let _ = view.update(cx, |view, cx| view.claim(false, cx));
                            });
                        }
                        let _ =
                            window.paint_image(shown, shown, Corners::default(), image, 0, false);
                        if let Some(ring) = ring {
                            window.paint_quad(gpui::outline(shown, ring, gpui::BorderStyle::Solid));
                        }
                        window.handle_input(
                            &focus,
                            // The page shows no text the accent menu could
                            // edit, so a held key repeats, as in a browser.
                            super::zoom::repeating_input(ElementInputHandler::new(shown, entity)),
                            cx,
                        );
                        listen(window, view, &focus, band, shown, page, hitbox);
                    },
                )
                .size_full()
                .into_any_element()
            }
            (_, None, Some(State::Connecting)) => {
                quiet("Connecting to the browser…").into_any_element()
            }
            (_, None, _) => quiet("Waiting for the page…").into_any_element(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(c.surface)
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::key_down))
                    .on_action(cx.listener(|view, _: &super::SelectAll, window, cx| {
                        view.select_all(window, cx);
                    }))
                    .child(body),
            )
    }
}

/// The page's own input method: text the person types or composes goes to
/// the page; nothing of the page's text is read back.
impl EntityInputHandler for BrowserView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.marked.as_deref().map_or(0, utf16_len);
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_deref().map(|marked| 0..utf16_len(marked))
    }

    /// The input method accepts what it composed as it stands.
    fn unmark_text(&mut self, window: &mut Window, _: &mut Context<Self>) {
        let Some(marked) = self.marked.take() else {
            return;
        };
        if window.is_window_active() {
            self.send(Input::Text(marked));
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        let composed = self.marked.take().is_some();
        let typed = self.typed.take();
        if text.is_empty() || !window.is_window_active() {
            return;
        }
        for input in text_input(text, typed.as_ref(), composed) {
            self.send(input);
        }
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        self.typed = None;
        self.marked = (!text.is_empty()).then(|| text.to_owned());
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        shown: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let at = match (self.caret, &self.frame) {
            (Some(at), Some(frame)) => window_point(at, shown, frame.page()),
            _ => shown.origin,
        };
        Some(Bounds::new(at, gpui::size(px(1.), px(tokens().size.icon))))
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Send the mouse in the frame `shown`, of a page of `page` CSS pixels, to
/// the view for the next frame. A press in the frame gives the view the
/// keyboard; one beside it, in the rest of `area`, does not. While a button
/// pressed in the frame is held, moves and its release anywhere reach the
/// page at the frame's nearest edge.
fn listen(
    window: &mut Window,
    view: gpui::WeakEntity<BrowserView>,
    focus: &FocusHandle,
    band: gpui::Hitbox,
    shown: Bounds<Pixels>,
    page: (f32, f32),
    hitbox: gpui::Hitbox,
) {
    let point = move |position, held| page_point(position, shown, page, held);
    window.on_mouse_event({
        let (view, focus, hitbox) = (view.clone(), focus.clone(), hitbox.clone());
        move |event: &MouseDownEvent, phase, window, cx| {
            // This runs before the view's own focus on a press, which
            // `prevent_default` stops.
            if phase != DispatchPhase::Bubble {
                return;
            }
            if !hitbox.is_hovered(window) {
                // Beside the frame, in the pane's band, the view does not
                // take the keyboard; anything drawn over the band does.
                if band.is_hovered(window) {
                    window.prevent_default();
                }
                return;
            }
            window.prevent_default();
            // Only a press the page is sent takes the keyboard.
            if pressable(event.button, &event.modifiers).is_none() {
                return;
            }
            window.focus(&focus, cx);
            let at = point(event.position, false);
            let _ = view.update(cx, |view, _| {
                // A click with no move before it is over the page too.
                if let Some(stream) = &view.stream {
                    stream.set_hovered(true);
                }
                view.pressed(event, at);
            });
        }
    });
    window.on_mouse_event({
        let view = view.clone();
        move |event: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture {
                let at = point(event.position, true);
                let _ = view.update(cx, |view, _| view.released(event, at));
            }
        }
    });
    window.on_mouse_event({
        let (view, hitbox) = (view.clone(), hitbox.clone());
        move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let over = hitbox.is_hovered(window) && window.is_window_active();
            let _ = view.update(cx, |view, _| {
                let held = view.pointing.held != 0;
                let at = (held || over)
                    .then(|| point(event.position, held))
                    .flatten();
                if let Some(stream) = &view.stream {
                    stream.set_hovered(over);
                }
                view.moved(event, at);
            });
        }
    });
    window.on_mouse_event({
        let view = view.clone();
        move |event: &gpui::MouseExitEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            // The pointer left the window, from over the page or not.
            let _ = view.update(cx, |view, _| {
                if let Some(stream) = &view.stream {
                    stream.set_hovered(false);
                }
                let modifiers = mouse_modifiers(&event.modifiers);
                let left = view
                    .pointing
                    .moved(None, event.pressed_button.is_some(), modifiers);
                for input in left {
                    view.send(input);
                }
            });
        }
    });
    window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble
            || !hitbox.should_handle_scroll(window)
            || !window.is_window_active()
        {
            return;
        }
        let Some((x, y)) = point(event.position, false) else {
            return;
        };
        let (dx, dy) = wheel(event.delta, shown, page);
        let _ = view.update(cx, |view, _| {
            view.send(Input::Wheel {
                x,
                y,
                dx,
                dy,
                modifiers: modifiers(&event.modifiers) & SHIFT,
            });
        });
    });
}

/// The page point, in CSS pixels, at `position` in a frame of a page of
/// `page` CSS pixels drawn at `shown`: none beside the frame, unless `clamp`
/// brings it to the frame's nearest edge.
fn page_point(
    position: Point<Pixels>,
    shown: Bounds<Pixels>,
    page: (f32, f32),
    clamp: bool,
) -> Option<(f32, f32)> {
    let (width, height) = (f32::from(shown.size.width), f32::from(shown.size.height));
    if !(width > 0. && height > 0. && width.is_finite() && height.is_finite()) {
        return None;
    }
    let across = (f32::from(position.x) - f32::from(shown.origin.x)) / width;
    let down = (f32::from(position.y) - f32::from(shown.origin.y)) / height;
    if !clamp && !((0.0..1.0).contains(&across) && (0.0..1.0).contains(&down)) {
        return None;
    }
    Some((across.clamp(0., 1.) * page.0, down.clamp(0., 1.) * page.1))
}

/// Where the page point `at` is in the window: the inverse of [`page_point`].
/// A point beyond the page, kept from when it was larger, is at its edge.
fn window_point(at: (f32, f32), shown: Bounds<Pixels>, page: (f32, f32)) -> Point<Pixels> {
    shown.origin
        + gpui::point(
            shown.size.width * (at.0 / page.0).min(1.),
            shown.size.height * (at.1 / page.1).min(1.),
        )
}

/// A wheel turn's distance in the page's CSS pixels, positive down and
/// right: a trackpad's points scaled as the frame is, a wheel's lines at
/// Chrome's 40 pixels each.
fn wheel(delta: ScrollDelta, shown: Bounds<Pixels>, page: (f32, f32)) -> (f32, f32) {
    match delta {
        ScrollDelta::Pixels(points) => (
            -f32::from(points.x) * page.0 / f32::from(shown.size.width),
            -f32::from(points.y) * page.1 / f32::from(shown.size.height),
        ),
        ScrollDelta::Lines(lines) => (-lines.x * 40., -lines.y * 40.),
    }
}

/// The mouse as the page last heard of it: the buttons pressed in the frame,
/// as bits, and the last point and buttons sent. The view sends only the
/// left button (see [`button`]); the right and middle ones are tracked as
/// groundwork for right-click.
#[derive(Default)]
struct Pointing {
    held: u8,
    last: Option<(f32, f32, u8)>,
}

impl Pointing {
    /// The press of `button` at `at`, a point of the page.
    fn press(&mut self, at: (f32, f32), button: Button, clicks: usize) -> Input {
        self.held |= button.bit();
        self.last = Some((at.0, at.1, self.held));
        Input::Pressed(Pointer {
            x: at.0,
            y: at.1,
            button,
            buttons: self.held,
            clicks,
            modifiers: CLICK,
        })
    }

    /// The release of `button` at `at`, if it was pressed in the frame;
    /// the other buttons stay held.
    fn release(&mut self, at: (f32, f32), button: Button, clicks: usize) -> Option<Input> {
        if self.held & button.bit() == 0 {
            return None;
        }
        self.held &= !button.bit();
        self.last = Some((at.0, at.1, self.held));
        Some(Input::Released(Pointer {
            x: at.0,
            y: at.1,
            button,
            buttons: self.held,
            clicks,
            modifiers: CLICK,
        }))
    }

    /// A move to `at`, a point of the page, or beside the frame, with
    /// `pressed` when the platform reports a button down. Buttons released
    /// while no frame was drawn are released in the page first. A pointer
    /// that leaves the frame with no button held moves just outside the page,
    /// so its hover ends; a drag that began elsewhere is not the page's, and
    /// a point sent already is not sent again, as the platform repeats a
    /// drag held still.
    fn moved(&mut self, at: Option<(f32, f32)>, pressed: bool, modifiers: u8) -> Vec<Input> {
        let mut sent = Vec::new();
        if !pressed && self.held != 0 {
            let point = at.or(self.last.map(|(x, y, _)| (x, y))).unwrap_or_default();
            for button in [Button::Left, Button::Right, Button::Middle] {
                sent.extend(self.release(point, button, 1));
            }
        }
        let (x, y) = match at {
            Some(_) if self.held == 0 && pressed => return sent,
            Some(at) => at,
            None if self.held == 0 && self.last.is_some_and(|(x, y, _)| x >= 0. && y >= 0.) => {
                (-1., -1.)
            }
            None => return sent,
        };
        if self.last.replace((x, y, self.held)) == Some((x, y, self.held)) {
            return sent;
        }
        let button = [Button::Left, Button::Right, Button::Middle]
            .into_iter()
            .find(|button| self.held & button.bit() != 0)
            .unwrap_or(Button::None);
        sent.push(Input::Moved(Pointer {
            x,
            y,
            button,
            buttons: self.held,
            clicks: 0,
            modifiers,
        }));
        sent
    }
}

/// The page's name for a mouse button the view sends: the left one only. A
/// right or middle press could open Chrome's own menu, or a link in a new
/// tab, in a browser window the view never shows.
fn button(button: MouseButton) -> Option<Button> {
    (button == MouseButton::Left).then_some(Button::Left)
}

/// The button of a press the view sends: a left press without Ctrl or Cmd,
/// since a Ctrl-click is a right click on macOS and a Cmd- or Ctrl-click
/// opens a link in a new tab.
fn pressable(pressed: MouseButton, held: &Modifiers) -> Option<Button> {
    button(pressed).filter(|_| !(held.control || held.platform))
}

/// The modifier keys a press or release carries: none, since a Shift-click
/// opens a link in a new window and an Option-click downloads it, outside the
/// view. The wheel carries Shift only, which scrolls across.
const CLICK: u8 = 0;

/// The page's bits for the modifier keys held while the mouse moves: Shift
/// and Option only, as a press with Ctrl or Cmd is not sent.
fn mouse_modifiers(held: &Modifiers) -> u8 {
    modifiers(held) & (ALT | SHIFT)
}

/// The page's bits for the modifier keys held; Cmd is Meta.
fn modifiers(held: &Modifiers) -> u8 {
    [
        (held.alt, ALT),
        (held.control, CTRL),
        (held.platform, META),
        (held.shift, SHIFT),
    ]
    .into_iter()
    .filter(|(on, _)| *on)
    .fold(0, |bits, (_, bit)| bits | bit)
}

/// What a key press in the view does.
#[derive(Debug, PartialEq)]
enum Press {
    /// Its key down and up go to the page.
    Send([Key; 2]),
    /// A printable key, sent once the input handler brings its text, so an
    /// input method can compose it first.
    Type,
    /// The app's, or nothing the page is sent.
    Pass,
}

/// What `keystroke`, `held` down, does in the view, on macOS when `mac`:
/// named keys and combinations with Ctrl or Cmd go to the page, except the
/// clipboard's keys, which are not sent. Chrome on macOS runs no editing
/// command for Cmd-A, Cmd-Z or Cmd-Shift-Z by itself, so they carry theirs.
fn key_press(keystroke: &Keystroke, held: bool, mac: bool) -> Press {
    let held_down = &keystroke.modifiers;
    let pair = |kind, key: String, code, virtual_key, text, commands| {
        let down = Key {
            kind,
            key,
            code,
            virtual_key,
            text,
            modifiers: modifiers(held_down),
            repeat: held,
            commands,
        };
        let up = down.up();
        Press::Send([down, up])
    };
    let command = held_down.control || held_down.platform;
    if let Some((key, code, virtual_key, text)) = named(&keystroke.key) {
        // Enter types a line only without Ctrl or Cmd.
        let text = text.filter(|_| !command).map(str::to_owned);
        let kind = if text.is_some() {
            KeyKind::Down
        } else {
            KeyKind::RawDown
        };
        let commands = if mac { mac_editing(keystroke) } else { &[] };
        return pair(kind, key.to_owned(), code, virtual_key, text, commands);
    }
    if !command {
        let printable = keystroke
            .key_char
            .as_deref()
            .is_some_and(|text| !text.is_empty() && !text.chars().any(char::is_control));
        return if printable { Press::Type } else { Press::Pass };
    }
    let clipboard = if mac {
        held_down.platform
    } else {
        held_down.control
    };
    if clipboard && matches!(keystroke.key.as_str(), "c" | "v" | "x") {
        return Press::Pass;
    }
    let Some((code, virtual_key)) = physical(&keystroke.key) else {
        return Press::Pass;
    };
    let key = match keystroke.key.as_str() {
        "space" => " ".to_owned(),
        letter if held_down.shift && letter.len() == 1 => letter.to_ascii_uppercase(),
        key => key.to_owned(),
    };
    let commands = if mac { mac_editing(keystroke) } else { &[] };
    pair(KeyKind::RawDown, key, code, virtual_key, None, commands)
}

/// The editing command Chrome on macOS runs for `keystroke`, which it does
/// not find itself there: select all, undo and redo, moving by word with
/// Option and to the line's or document's ends with Cmd, Shift extending
/// the selection, and deleting by word or to the line's start; and the
/// system's Ctrl-A, Ctrl-E and Ctrl-K, to the line's ends and deleting to
/// its end, which reach Chrome only through key bindings a sent key skips.
fn mac_editing(keystroke: &Keystroke) -> &'static [&'static str] {
    let held = &keystroke.modifiers;
    if held.function {
        return &[];
    }
    let (option, command, shift) = (held.alt, held.platform, held.shift);
    if held.control {
        return match (keystroke.key.as_str(), option, command, shift) {
            ("a", false, false, false) => &["moveToBeginningOfParagraph"],
            ("e", false, false, false) => &["moveToEndOfParagraph"],
            ("k", false, false, false) => &["deleteToEndOfParagraph"],
            _ => &[],
        };
    }
    match (keystroke.key.as_str(), option, command, shift) {
        ("a", false, true, false) => &["selectAll"],
        ("z", false, true, false) => &["undo"],
        ("z", false, true, true) => &["redo"],
        ("left", true, false, false) => &["moveWordLeft"],
        ("left", true, false, true) => &["moveWordLeftAndModifySelection"],
        ("right", true, false, false) => &["moveWordRight"],
        ("right", true, false, true) => &["moveWordRightAndModifySelection"],
        ("left", false, true, false) => &["moveToBeginningOfLine"],
        ("left", false, true, true) => &["moveToBeginningOfLineAndModifySelection"],
        ("right", false, true, false) => &["moveToEndOfLine"],
        ("right", false, true, true) => &["moveToEndOfLineAndModifySelection"],
        ("up", false, true, false) => &["moveToBeginningOfDocument"],
        ("up", false, true, true) => &["moveToBeginningOfDocumentAndModifySelection"],
        ("down", false, true, false) => &["moveToEndOfDocument"],
        ("down", false, true, true) => &["moveToEndOfDocumentAndModifySelection"],
        ("backspace", true, false, false) => &["deleteWordBackward"],
        ("backspace", false, true, false) => &["deleteToBeginningOfLine"],
        ("delete", true, false, false) => &["deleteWordForward"],
        _ => &[],
    }
}

/// Whether a key sent to the page also goes on to the system: on macOS, a
/// Cmd key that types nothing, so its own key equivalents, as Cmd-`
/// switching windows, still work. Cmd-Enter, Cmd-Space and Cmd-Tab carry a
/// character, which a held key would also insert as text, so they stop here.
fn goes_on(keystroke: &Keystroke, mac: bool) -> bool {
    mac && keystroke.modifiers.platform && keystroke.key_char.is_none()
}

/// What text the input handler brings sends: the text of the printable key
/// just pressed, `typed`, as that key, so the page sees it pressed and
/// typed; text an input method `composed`, or any other, inserted as it is.
fn text_input(text: &str, typed: Option<&(Keystroke, bool)>, composed: bool) -> Vec<Input> {
    match typed {
        Some((keystroke, held)) if !composed && keystroke.key_char.as_deref() == Some(text) => {
            let (code, virtual_key) = physical(&keystroke.key).unwrap_or(("", 0));
            let down = Key {
                kind: KeyKind::Down,
                key: text.to_owned(),
                code,
                virtual_key,
                text: Some(text.to_owned()),
                modifiers: modifiers(&keystroke.modifiers),
                repeat: *held,
                commands: &[],
            };
            let up = down.up();
            vec![Input::Key(down), Input::Key(up)]
        }
        _ => vec![Input::Text(text.to_owned())],
    }
}

/// A named key's DOM key and code, its virtual key code, and the text it
/// types.
fn named(key: &str) -> Option<(&'static str, &'static str, u32, Option<&'static str>)> {
    let (name, virtual_key, text) = match key {
        "enter" => ("Enter", 13, Some("\r")),
        "tab" => ("Tab", 9, None),
        "backspace" => ("Backspace", 8, None),
        "delete" => ("Delete", 46, None),
        "escape" => ("Escape", 27, None),
        "insert" => ("Insert", 45, None),
        "up" => ("ArrowUp", 38, None),
        "down" => ("ArrowDown", 40, None),
        "left" => ("ArrowLeft", 37, None),
        "right" => ("ArrowRight", 39, None),
        "home" => ("Home", 36, None),
        "end" => ("End", 35, None),
        "pageup" => ("PageUp", 33, None),
        "pagedown" => ("PageDown", 34, None),
        "f1" => ("F1", 112, None),
        "f2" => ("F2", 113, None),
        "f3" => ("F3", 114, None),
        "f4" => ("F4", 115, None),
        "f5" => ("F5", 116, None),
        "f6" => ("F6", 117, None),
        "f7" => ("F7", 118, None),
        "f8" => ("F8", 119, None),
        "f9" => ("F9", 120, None),
        "f10" => ("F10", 121, None),
        "f11" => ("F11", 122, None),
        "f12" => ("F12", 123, None),
        _ => return None,
    };
    Some((name, name, virtual_key, text))
}

/// The DOM code and virtual key code of the key that types `key` on a US
/// layout, shifted or not.
fn physical(key: &str) -> Option<(&'static str, u32)> {
    const LETTERS: [&str; 26] = [
        "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK",
        "KeyL", "KeyM", "KeyN", "KeyO", "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV",
        "KeyW", "KeyX", "KeyY", "KeyZ",
    ];
    const DIGITS: [&str; 10] = [
        "Digit0", "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8",
        "Digit9",
    ];
    let mut chars = key.chars();
    let (Some(char), None) = (chars.next(), chars.next()) else {
        return (key == "space").then_some(("Space", 32));
    };
    let digit = |digit: u8| (DIGITS[usize::from(digit)], 48 + u32::from(digit));
    Some(match char.to_ascii_lowercase() {
        letter @ 'a'..='z' => {
            let index = letter as u8 - b'a';
            (LETTERS[usize::from(index)], 65 + u32::from(index))
        }
        number @ '0'..='9' => digit(number as u8 - b'0'),
        ')' => digit(0),
        '!' => digit(1),
        '@' => digit(2),
        '#' => digit(3),
        '$' => digit(4),
        '%' => digit(5),
        '^' => digit(6),
        '&' => digit(7),
        '*' => digit(8),
        '(' => digit(9),
        ' ' => ("Space", 32),
        '`' | '~' => ("Backquote", 192),
        '-' | '_' => ("Minus", 189),
        '=' | '+' => ("Equal", 187),
        '[' | '{' => ("BracketLeft", 219),
        ']' | '}' => ("BracketRight", 221),
        '\\' | '|' => ("Backslash", 220),
        ';' | ':' => ("Semicolon", 186),
        '\'' | '"' => ("Quote", 222),
        ',' | '<' => ("Comma", 188),
        '.' | '>' => ("Period", 190),
        '/' | '?' => ("Slash", 191),
        _ => return None,
    })
}

/// How long a pane's size holds before the agent's browser takes it.
const SETTLE: Duration = Duration::from_millis(300);

/// The viewport that shows a page at one CSS pixel per point in `area`, the
/// width and height in points it is drawn in, at the window's `scale`.
fn viewport(area: (f32, f32), scale: f32) -> Viewport {
    let side = |points: f32, least: f32| points.round().clamp(least, 4096.) as u32;
    Viewport {
        width: side(area.0, 320.),
        height: side(area.1, 240.),
        scale,
    }
}

/// Whether the agent's browser may be given the pane's size: only one its
/// daemon started. One agent-browser attached to may be the person's own.
fn sizable(window: Option<agent_browser::Window>) -> bool {
    matches!(
        window,
        Some(agent_browser::Window::Headless { .. } | agent_browser::Window::Shown(_))
    )
}

/// Which view sizes each agent's browser, and the viewport set for each of
/// its pages, shared by every view.
#[derive(Clone, Default)]
pub(super) struct Shapes(Rc<RefCell<Record>>);

#[derive(Default)]
struct Record {
    /// The view that sizes each browser, by its daemon: the view chosen
    /// last, as tmux sizes a window for its latest client.
    owners: HashMap<u32, u64>,
    /// Each page, by its browser's daemon and its tab.
    pages: HashMap<(u32, String), Page>,
}

#[derive(Default)]
struct Page {
    /// The viewport last set.
    set: Option<Viewport>,
    /// Whether a command is running, and the viewport to send after it.
    sending: bool,
    next: Option<Viewport>,
}

impl Shapes {
    /// `view` was chosen: it sizes the browser of `daemon` from now on.
    fn choose(&self, daemon: u32, view: u64) {
        self.0.borrow_mut().owners.insert(daemon, view);
    }

    /// `view` has gone: the browsers it sized go to the next view to ask.
    fn release(&self, view: u64) {
        self.0.borrow_mut().owners.retain(|_, owner| *owner != view);
    }

    /// Whether `view` sizes the browser of `daemon`: the view chosen last,
    /// or the first to ask while none has been chosen.
    fn may(&self, daemon: u32, view: u64) -> bool {
        *self.0.borrow_mut().owners.entry(daemon).or_insert(view) == view
    }

    /// Whether `page`, showing a page of `shown` CSS pixels, needs
    /// `viewport`: a command is running, the last one set differs, or the
    /// page shows another size.
    fn needed(&self, page: &(u32, String), viewport: Viewport, shown: Option<(f32, f32)>) -> bool {
        let record = self.0.borrow();
        let page = record.pages.get(page);
        // While a command runs, the newest size waits behind it, whatever it
        // is: the size before it may be wanted back.
        if page.is_some_and(|page| page.sending) {
            return true;
        }
        let set = page.and_then(|page| page.set);
        let size = shown.map(|(width, height)| (width.round() as u32, height.round() as u32));
        set != Some(viewport) || size != Some((viewport.width, viewport.height))
    }

    /// Whether to send `viewport` for `page` now; while a command runs, it is
    /// sent after that one instead.
    fn start(&self, page: &(u32, String), viewport: Viewport) -> bool {
        let mut record = self.0.borrow_mut();
        let page = record.pages.entry(page.clone()).or_default();
        if page.sending {
            page.next = Some(viewport);
            return false;
        }
        page.sending = true;
        true
    }

    /// The command that sent `viewport` for `page` ended, having `set` it or
    /// not. Returns the viewport to send next, if another is waiting.
    fn ended(&self, page: &(u32, String), viewport: Viewport, set: bool) -> Option<Viewport> {
        let mut record = self.0.borrow_mut();
        let page = record.pages.entry(page.clone()).or_default();
        // A command that failed or timed out may still have taken effect, so
        // the size is then unknown.
        page.set = set.then_some(viewport);
        page.sending = false;
        let next = page.next.take().filter(|next| page.set != Some(*next))?;
        page.sending = true;
        Some(next)
    }
}

/// When a view's pane has held still long enough to give the agent's browser
/// its size. The view exists only while its pane is shown, so a hidden pane
/// asks for nothing.
#[derive(Default)]
struct Settle {
    /// When the pane last moved, until its size is due.
    since: Option<Instant>,
}

impl Settle {
    fn moved(&mut self, now: Instant) {
        self.since = Some(now);
    }

    /// Whether the size is due now: once per stillness.
    fn due(&mut self, now: Instant) -> bool {
        let due = self
            .since
            .is_some_and(|at| now.duration_since(at) >= SETTLE);
        if due {
            self.since = None;
        }
        due
    }
}

/// The most `page` is drawn at in `area`, a width and height in points, on a
/// screen of `scale`: in the screen's pixels. A page whose `browser` draws
/// above 1x is sharp at its own size and is never enlarged beyond it, nor
/// drawn above one point per CSS pixel, as a browser at 100%. A 1x page fills
/// the area.
fn room(area: (f32, f32), scale: f32, page: (f32, f32), browser: f32) -> (u32, u32) {
    let side = |points: f32, css: f32| {
        let own = if browser > 1. {
            css * browser.min(scale)
        } else {
            f32::INFINITY
        };
        (points * scale).min(own).round() as u32
    };
    (side(area.0, page.0), side(area.1, page.1))
}

/// The largest frame to ask for of `page` in `room`: the side that decides its
/// size as it is, and the other as the page's proportions give it, so that room
/// the page leaves free asks for nothing new. That side is rounded up: rounded
/// down, it would decide, and cost the frame a pixel of the first.
fn limit(room: (u32, u32), page: (f32, f32)) -> (u32, u32) {
    let (across, down) = (room.0 as f32, room.1 as f32);
    if across * page.1 <= down * page.0 {
        (room.0, (across * page.1 / page.0).ceil() as u32)
    } else {
        ((down * page.0 / page.1).ceil() as u32, room.1)
    }
}

/// The size in points a frame of `pixels` is drawn at in `room`, both in the
/// pixels of a screen of `scale`: whole, in its own proportions and as large
/// as fits. A frame that fills the room but for a pixel, as when Chrome or the
/// page's size in points rounded a side, is drawn at its own size: scaled by
/// that pixel, all of it would blur. One a pixel too large loses that pixel's
/// edge to the pane's.
fn fit(pixels: Size<f32>, room: (u32, u32), scale: f32) -> Size<Pixels> {
    let (across, down) = (room.0 as f32, room.1 as f32);
    let (width, height) = (across - pixels.width, down - pixels.height);
    let by = if width.min(height).abs() <= 1. {
        1.
    } else {
        (across / pixels.width).min(down / pixels.height)
    };
    pixels.map(|side| px((side * by).round() / scale))
}

/// Where a frame of `pixels` is drawn in `area`, whose edges are on whole
/// pixels of a screen of `scale`: at its top, and centred across it to the
/// whole pixel, as between two pixels all of it would blur. A pixel left over
/// falls to the right, so a frame that fills the area but for one stays at its
/// edge.
fn placed(
    pixels: Size<f32>,
    area: Bounds<Pixels>,
    scale: f32,
    page: (f32, f32),
    browser: f32,
) -> Bounds<Pixels> {
    let size = fit(pixels, room(points(area.size), scale, page, browser), scale);
    let free = (f32::from(area.size.width - size.width) * scale).round();
    let left = px((free / 2.).floor().max(0.) / scale);
    Bounds::new(area.origin + gpui::point(left, px(0.)), size)
}

/// `area` between the whole pixels of a screen of `scale` its edges are drawn
/// at. The renderer rounds each edge, a half towards zero, so the size comes
/// from the edges: rounded by itself, it could be a pixel out.
fn snapped(area: Bounds<Pixels>, scale: f32) -> Bounds<Pixels> {
    let snap = |corner: Point<Pixels>| {
        corner.map(|side| px((f32::from(side) * scale - 0.5).ceil() / scale))
    };
    Bounds::from_corners(snap(area.origin), snap(area.bottom_right()))
}

fn points(size: Size<Pixels>) -> (f32, f32) {
    (f32::from(size.width), f32::from(size.height))
}

/// What the header names the page by: its title, else its address's host.
fn site_name(title: Option<&str>, address: Option<&str>) -> Option<String> {
    let title = title.map(str::trim).filter(|title| !title.is_empty());
    title.or_else(|| host(address?)).map(str::to_owned)
}

/// The host of `address`, without its user, port, path, query or fragment.
fn host(address: &str) -> Option<&str> {
    let (_, rest) = address.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let authority = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = match authority.find(']') {
        // An IPv6 address keeps its brackets.
        Some(end) if authority.starts_with('[') => &authority[..=end],
        _ => authority.split(':').next()?,
    };
    (!host.is_empty()).then_some(host)
}

/// How often discovery looks for sessions.
const DISCOVERY: std::time::Duration = std::time::Duration::from_secs(2);

/// A browser Agent Interface Core runs, as a Browser pane watches it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Watched {
    /// Its name for people.
    pub name: String,
    /// The DevTools endpoint Core gives the owner.
    pub endpoint: String,
    /// The agent-browser session its holder drives it with, whose tab the
    /// view shows.
    pub session: Option<String>,
    /// The page to show, when the service names one.
    pub target: Option<String>,
    /// Whether only `target` is shown, as the person chose it: once it
    /// closes the view says so rather than show another page.
    pub strict: bool,
    /// The agent whose clean browser it is; none for a named browser.
    pub clean: Option<Clean>,
    /// Set once the service records its clean browser closed, or the hold
    /// watched ended: a view of it says so and watches nothing.
    pub ended: bool,
    /// The hold watched of a signed-in browser an agent holds: the
    /// browser's ID and since when. Its endpoint is that hold's alone.
    pub hold: Option<(String, String)>,
    /// The read of the held browsers after which their list says whether
    /// this hold is still there: one begun before the hold was seen, in
    /// Access, may not list it yet.
    pub listed_after: u64,
}

/// An agent's clean browser, as the service last read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Clean {
    /// The profile the agent is in.
    pub profile: String,
    /// The agent.
    pub agent: String,
    /// When it opened, in RFC 3339.
    pub started_at: Option<String>,
}

/// A workspace's clean browsers on record by agent: none while a profile's
/// roster is unread; `bound` when the workspace has a profile.
pub(super) struct BrowserRecords {
    recorded: Option<HashMap<String, agent_interface_roster::AgentBrowserLink>>,
    bound: bool,
}

impl BrowserRecords {
    /// `agent`'s clean browser on record.
    pub(super) fn link(&self, agent: &str) -> Option<&agent_interface_roster::AgentBrowserLink> {
        self.recorded.as_ref()?.get(agent)
    }

    /// How `agent`'s Browser opens: as the clean browser on record for it;
    /// from the sessions found here when the roster is read and records
    /// none for the agent or under its name, or when the workspace has no
    /// profile; and not at all while a profile's roster is unread.
    pub(super) fn route(&self, agent: &str) -> Option<BrowserRoute> {
        match &self.recorded {
            Some(recorded) if recorded.contains_key(agent) => Some(BrowserRoute::Clean),
            // Another agent's clean browser holds that session.
            Some(recorded) if recorded.values().any(|link| link.session == agent) => None,
            Some(_) => Some(BrowserRoute::Session),
            None if self.bound => None,
            None => Some(BrowserRoute::Session),
        }
    }
}

/// Where an agent's Browser opens from: see [`BrowserRecords::route`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BrowserRoute {
    /// The clean browser the service records.
    Clean,
    /// An agent-browser session found on this machine.
    Session,
}

/// The key a Browser pane holds for `agent`'s clean browser in `profile`.
fn clean_key(profile: &str, agent: &str) -> String {
    format!("agent-browser:{profile}/{agent}")
}

/// The key a Browser pane holds for the named browser `id` of `profile`:
/// their IDs are only unique within a profile.
fn named_key(profile: &str, id: &str) -> String {
    format!("named-browser:{profile}/{id}")
}

/// The key the pages of the named browser `id` of `profile` are kept
/// under while it is held since `since`: the next hold's are its own.
fn held_pages_key(profile: &str, id: &str, since: &str) -> String {
    format!("{}@{since}", named_key(profile, id))
}

/// A browser whose rows the agents panel lists, so its pages are read.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Listed {
    /// This agent's clean browser.
    Clean(String),
    /// The signed-in browser with this ID, as an agent holds it since
    /// this time.
    Held(String, String),
}

impl Listed {
    /// The key a Browser pane holds for it in `profile`.
    fn key(&self, profile: &str) -> String {
        match self {
            Self::Clean(agent) => clean_key(profile, agent),
            Self::Held(id, since) => held_pages_key(profile, id, since),
        }
    }
}

/// What counts the asks to show a browser in the empty pane `pane`, as its
/// chooser asks, else where a browser is shown by itself: no agent or
/// browser is named so.
pub(super) fn asker(pane: Option<&str>) -> String {
    format!("\0{}", pane.unwrap_or_default())
}

/// What a page's row says: its title, else its address's host, else its
/// address.
fn page_label(page: &BrowserPage) -> String {
    [
        page.title.as_str(),
        host(&page.url).unwrap_or_default(),
        page.url.as_str(),
    ]
    .into_iter()
    .find(|label| !label.trim().is_empty())
    .unwrap_or("Browser")
    .to_owned()
}

/// Whether `leaf` is an empty pane, the only kind a Browser view takes.
fn holds_nothing(leaf: &agent_interface_model::Leaf) -> bool {
    leaf.empty && leaf.attachment.is_none() && leaf.view.is_none()
}

impl super::Browser {
    /// Look for agent-browser sessions while the window is open, and read
    /// the pages of the clean browsers whose rows are listed.
    pub(super) fn watch_agent_browsers(&mut self, cx: &mut Context<Self>) {
        self._browser_pages = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(DISCOVERY).await;
                if this
                    .update(cx, |browser, cx| browser.read_browser_pages(false, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
        let Some(dir) = agent_browser::socket_dir() else {
            return;
        };
        self._agent_browsers = Some(cx.spawn(async move |this, cx| {
            loop {
                let read = dir.clone();
                let found = cx
                    .background_executor()
                    .spawn(async move { agent_browser::sessions(&read) })
                    .await;
                if this
                    .update(cx, |browser, cx| browser.found_agent_browsers(found, cx))
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(DISCOVERY).await;
            }
        }));
    }

    fn found_agent_browsers(&mut self, found: Vec<Session>, cx: &mut Context<Self>) {
        if self.agent_browsers == found {
            return;
        }
        for (id, view) in &self.browser_views {
            let chosen = self.browser_chosen.as_ref() == Some(id);
            view.update(cx, |view, cx| {
                let session = found.iter().find(|session| session.name == view.agent);
                view.set_session(session.cloned(), cx);
                if chosen {
                    view.chosen();
                }
            });
        }
        self.agent_browsers = found;
        cx.notify();
    }

    /// The running session of `agent`, a session with exactly its name.
    pub(super) fn agent_browser(&self, agent: &str) -> Option<&Session> {
        self.agent_browsers
            .iter()
            .find(|session| session.name == agent)
    }

    /// What a row shows for `session`: its page title when a view knows it,
    /// else its address.
    pub(super) fn agent_browser_label(&self, session: &Session, cx: &gpui::App) -> String {
        self.browser_views
            .values()
            .map(|view| view.read(cx))
            .find(|view| view.agent == session.name)
            .and_then(|view| view.title())
            .or_else(|| session.address.clone())
            .unwrap_or_else(|| "Browser".into())
    }

    /// What the agents panel shows for `session`: its page's host, else
    /// [`Self::agent_browser_label`].
    pub(super) fn agent_browser_host(&self, session: &Session, cx: &gpui::App) -> String {
        session
            .address
            .as_deref()
            .and_then(host)
            .map_or_else(|| self.agent_browser_label(session, cx), str::to_owned)
    }

    /// The rows of `agent`'s clean browser, open on this machine as `link`
    /// records it: one for each page as last read, else one for the browser.
    pub(super) fn clean_browser_rows(
        &self,
        agent: &str,
        link: &agent_interface_roster::AgentBrowserLink,
        cx: &gpui::App,
    ) -> Vec<(String, Option<String>)> {
        let pages = self
            .active_agents()
            .and_then(|agents| agents.profile_id())
            .and_then(|profile| self.browser_pages.get(&clean_key(profile, agent)))
            .and_then(Option::as_deref);
        match pages {
            Some([]) => vec![("Browser".to_owned(), None)],
            Some(pages) => pages
                .iter()
                .map(|page| (page_label(page), Some(page.id.clone())))
                .collect(),
            None => {
                let label = self.agent_browser(&link.session).map_or_else(
                    || "Browser".to_owned(),
                    |session| self.agent_browser_host(session, cx),
                );
                vec![(label, None)]
            }
        }
    }

    /// The rows of the signed-in browser `held`: one for each page as last
    /// read, named with the browser, else one for the browser.
    pub(super) fn held_browser_rows(
        &self,
        held: &super::site_requests::Held,
    ) -> Vec<(String, (String, String), Option<String>)> {
        let pages = self
            .active_agents()
            .and_then(|agents| agents.profile_id())
            .and_then(|profile| {
                self.browser_pages
                    .get(&held_pages_key(profile, &held.id, &held.since))
            })
            .and_then(Option::as_deref)
            .unwrap_or_default();
        let hold = (held.id.clone(), held.since.clone());
        if pages.is_empty() {
            return vec![(held.name.clone(), hold, None)];
        }
        pages
            .iter()
            .map(|page| {
                let label = format!("{} · {}", page_label(page), held.name);
                (label, hold.clone(), Some(page.id.clone()))
            })
            .collect()
    }

    /// Note the browsers whose rows `tree` lists, an agent's clean browser
    /// as `records` routes it or a signed-in one it holds, so their pages
    /// are read; one not read yet is read now.
    pub(super) fn listed_browsers(
        &mut self,
        tree: &[super::agent_groups::Row],
        records: &BrowserRecords,
        cx: &mut Context<Self>,
    ) {
        let mut listed: Vec<Listed> = tree
            .iter()
            .filter_map(|row| match row {
                super::agent_groups::Row::Browser {
                    named: Some((id, since)),
                    ..
                } => Some(Listed::Held(id.clone(), since.clone())),
                super::agent_groups::Row::Browser { agent, .. }
                    if records.route(agent) == Some(BrowserRoute::Clean) =>
                {
                    Some(Listed::Clean(agent.clone()))
                }
                _ => None,
            })
            .collect();
        listed.sort_unstable();
        listed.dedup();
        let keys: HashSet<String> = self
            .active_agents()
            .and_then(|agents| agents.profile_id())
            .map(|profile| listed.iter().map(|listed| listed.key(profile)).collect())
            .unwrap_or_default();
        // Pages no row lists are not kept, nor is what a read of them under
        // way finds, so a browser opened anew is read anew.
        self.browser_pages.retain(|key, _| keys.contains(key));
        for (key, asked) in &mut self.pages_reading {
            if !keys.contains(key) {
                *asked = 0;
            }
        }
        let unread = keys.iter().any(|key| {
            !self.browser_pages.contains_key(key) && !self.pages_reading.contains_key(key)
        });
        self.page_rows = listed;
        if unread {
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |browser, cx| browser.read_browser_pages(true, cx));
            })
            .detach();
        }
    }

    /// Read the pages of the browsers whose rows are listed, from the
    /// active workspace's profile, each on its own and one read at a time
    /// for each. What cannot be read keeps what was read before, or is
    /// unknown, and is read again on the next turn. With `unread`, only
    /// browsers not read yet are.
    fn read_browser_pages(&mut self, unread: bool, cx: &mut Context<Self>) {
        // A hidden window draws no rows: they are read once it shows.
        if self.window_hidden {
            return;
        }
        if self.page_rows.is_empty() {
            // No row lists them, as while the agents panel is hidden: what was
            // read may be another browser's once it shows again.
            self.browser_pages.clear();
            for asked in self.pages_reading.values_mut() {
                *asked = 0;
            }
            return;
        }
        let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        else {
            return;
        };
        let super::workspace_profiles::Route::Bound(connection) =
            self.workspace_profiles.route(space)
        else {
            return;
        };
        let profile = connection.identity().profile_id.clone();
        for listed in self.page_rows.clone() {
            let key = listed.key(&profile);
            if self.pages_reading.contains_key(&key)
                || (unread && self.browser_pages.contains_key(&key))
            {
                continue;
            }
            self.pages_asked += 1;
            let asked = self.pages_asked;
            self.pages_reading.insert(key.clone(), asked);
            let connection = connection.clone();
            cx.spawn(async move |this, cx| {
                let read = cx
                    .background_executor()
                    .spawn(async move {
                        let machine = &connection.identity().installation_id;
                        match listed {
                            Listed::Clean(agent) => connection
                                .agent_browser(&agent)
                                .map(|read| read.pages.filter(|_| read.open)),
                            // Another hold's pages are not this one's, nor
                            // are those of a browser of another machine.
                            Listed::Held(id, since) => connection.browser(&id).map(|read| {
                                let held = read.browser.id == id
                                    && &read.browser.machine == machine
                                    && read.holder.is_some_and(|holder| holder.since == since);
                                read.pages.filter(|_| held)
                            }),
                        }
                    })
                    .await;
                let _ = this.update(cx, |browser, cx| {
                    // No other read of it starts while this one is counted.
                    // Its row went meanwhile: what it found may be another
                    // browser's.
                    if browser.pages_reading.remove(&key) != Some(asked) {
                        return;
                    }
                    let pages = match read {
                        Ok(pages) => pages,
                        Err(error) => {
                            tracing::debug!(event = "browser_pages_failed", ?error);
                            browser.browser_pages.entry(key).or_insert(None);
                            return;
                        }
                    };
                    if browser.browser_pages.insert(key, pages.clone()) != Some(pages) {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// Show `agent`'s browser in the empty pane `pane`, as its chooser asked.
    pub(super) fn show_agent_browser_in(
        &mut self,
        pane: &str,
        agent: &str,
        cx: &mut Context<Self>,
    ) {
        if self.agent_browser(agent).is_some() {
            self.place_browser(pane, agent, cx);
        }
    }

    /// Make `pane` the Browser pane of `key` while it is still empty and no
    /// other browser's: a view never takes over another pane by itself.
    fn place_browser(&mut self, pane: &str, key: &str, cx: &mut Context<Self>) -> bool {
        let empty = self.layout.as_ref().is_some_and(|layout| {
            layout
                .model()
                .workspaces
                .iter()
                .flat_map(|space| &space.tabs)
                .flat_map(|tab| tab.tree.leaves())
                .any(|leaf| leaf.id == pane && holds_nothing(leaf))
        });
        if !empty || self.browser_panes.get(pane).is_some_and(|held| held != key) {
            return false;
        }
        self.browser_panes.insert(pane.to_owned(), key.to_owned());
        self.reset_focus = true;
        cx.notify();
        true
    }

    /// Keep a view for each shown Browser pane and none for any other: a
    /// hidden view closes its stream.
    pub(super) fn sync_browser_views(
        &mut self,
        drawn: &[agent_interface_model::Leaf],
        expanded: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.end_closed_clean_browsers(cx);
        self.end_let_go_browsers(cx);
        if let Some(model) = self.layout.as_ref().map(|layout| layout.model()) {
            // A pane opened by a save that has not landed is not in the model yet.
            let settled = !self.saving && self.pending_save.is_none();
            let leaves: Vec<_> = model
                .workspaces
                .iter()
                .flat_map(|space| &space.tabs)
                .flat_map(|tab| tab.tree.leaves())
                .collect();
            self.browser_panes.retain(|id, _| {
                leaves
                    .iter()
                    .find(|leaf| &leaf.id == id)
                    .map_or(!settled, |leaf| holds_nothing(leaf))
            });
        }
        // What no pane holds any longer is not watched.
        let panes = &self.browser_panes;
        self.watched_browsers
            .retain(|key, _| panes.values().any(|held| held == key));
        let shown: Vec<(String, String)> = drawn
            .iter()
            .filter(|leaf| holds_nothing(leaf) && expanded.is_none_or(|id| id == leaf.id))
            .filter_map(|leaf| Some((leaf.id.clone(), self.browser_panes.get(&leaf.id)?.clone())))
            .collect();
        let gone: Vec<String> = self
            .browser_views
            .iter()
            .filter(|(id, view)| {
                !shown
                    .iter()
                    .any(|(shown, agent)| shown == *id && &view.read(cx).agent == agent)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            if let Some(view) = self.browser_views.remove(&id) {
                for frame in view.update(cx, |view, _| view.take_shown()) {
                    let _ = window.drop_image(frame.image);
                }
            }
        }
        let mut created = Vec::new();
        for (id, agent) in shown {
            if !self.browser_views.contains_key(&id) {
                let shapes = self.browser_shapes.clone();
                let view = match self.watched_browsers.get(&agent) {
                    Some(watched) => {
                        let target = watched.target.clone().or_else(|| {
                            let session = watched.session.as_deref()?;
                            self.agent_browser(session)?.target.clone()
                        });
                        let target = (target, watched.strict);
                        let (name, endpoint) = (watched.name.clone(), watched.endpoint.clone());
                        let (clean, ended) = (watched.clean.clone(), watched.ended);
                        cx.new(|cx| {
                            let mut view = if ended {
                                // Closed: it says so, and nothing is watched.
                                let mut view = BrowserView::new(agent, None, shapes, cx);
                                view.watched = Some(name);
                                view
                            } else {
                                BrowserView::watching(agent, name, endpoint, target, shapes, cx)
                            };
                            if let Some(clean) = clean {
                                view.set_clean(clean);
                            }
                            if ended {
                                view.end(cx);
                            }
                            view
                        })
                    }
                    None => {
                        let session = self.agent_browser(&agent).cloned();
                        cx.new(|cx| BrowserView::new(agent, session, shapes, cx))
                    }
                };
                self.browser_views.insert(id.clone(), view);
                created.push(id);
            }
        }
        // The view chosen last gives its browser its size, as tmux sizes a
        // window for its latest client.
        let chosen = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().pane().map(|leaf| leaf.id.clone()))
            .filter(|id| self.browser_views.contains_key(id));
        // A view made anew for the chosen pane claims too.
        if chosen != self.browser_chosen || chosen.as_ref().is_some_and(|id| created.contains(id)) {
            if let Some(view) = chosen.as_ref().and_then(|id| self.browser_views.get(id)) {
                view.update(cx, |view, cx| view.claim(true, cx));
            }
            self.browser_chosen = chosen;
        }
    }

    /// Show a browser Agent Interface Core runs, through the DevTools endpoint it
    /// gives the owner, as an agent's browser is shown. A view of it at an
    /// earlier endpoint is made anew.
    /// The signed-in browsers on this machine that agents of the active
    /// workspace's profile hold.
    pub(super) fn held_browsers<'a>(&self, cx: &'a gpui::App) -> &'a [super::site_requests::Held] {
        self.layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .and_then(|space| self.site_requests.get(&space.id))
            .map_or(&[], |(_, requests, _)| requests.read(cx).held.as_slice())
    }

    /// Show the signed-in browser `id` that an agent of the active
    /// workspace's profile holds, through the DevTools endpoint the service
    /// gives the owner while its Chrome runs: in the empty pane `pane` when
    /// its chooser asked, else as an agent's browser is shown. It shows
    /// `page` when a row chose one, and only that page; else the page the
    /// service says its holder is on. Nothing is shown once the workspace or
    /// the library changed, or the agent let it go, while the service was
    /// asked, nor of another hold than the one chosen, held since `since`.
    pub(super) fn open_held_browser(
        &mut self,
        id: &str,
        since: &str,
        pane: Option<&str>,
        page: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(origin) = self.selected_navigation_origin() else {
            return;
        };
        if pane.is_some_and(|pane| !self.pane_origin_is_current(pane, Some(&origin))) {
            return;
        }
        let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        else {
            return;
        };
        let super::workspace_profiles::Route::Bound(connection) =
            self.workspace_profiles.route(space)
        else {
            return;
        };
        if !self
            .held_browsers(cx)
            .iter()
            .any(|held| held.id == id && held.since == since)
        {
            return;
        }
        let since = since.to_owned();
        let connection = connection.clone();
        let identity = connection.identity();
        let (profile, machine) = (
            identity.profile_id.clone(),
            identity.installation_id.clone(),
        );
        let (id, pane, page) = (
            id.to_owned(),
            pane.map(str::to_owned),
            page.map(str::to_owned),
        );
        let key = named_key(&profile, &id);
        let generation = self.library_generation;
        // A chooser's pane, or the sidebar, asks on its own, for any
        // browser: only its latest ask is answered. The browser's own count
        // says which ask of any is the latest.
        let asker = asker(pane.as_deref());
        let [ask, latest] = [asker.clone(), key.clone()].map(|key| {
            let ask = self.clean_asks.entry(key).or_default();
            *ask += 1;
            *ask
        });
        cx.spawn_in(window, async move |this, cx| {
            let asked = id.clone();
            let read = cx
                .background_executor()
                .spawn(async move { connection.browser(&asked) })
                .await;
            let _ = this.update_in(cx, |browser, window, cx| {
                // The person moved on, or asked again, or the hold ended or
                // became another's, while it was read.
                let current = browser.library_generation == generation
                    && browser.clean_asks.get(&asker) == Some(&ask)
                    && browser.selected_origin_is_current(Some(&origin))
                    && pane
                        .as_deref()
                        .is_none_or(|pane| browser.pane_origin_is_current(pane, Some(&origin)))
                    && browser
                        .held_browsers(cx)
                        .iter()
                        .any(|held| held.id == id && held.since == since);
                if !current {
                    return;
                }
                let detail = match read {
                    Ok(detail) => detail,
                    Err(error) => {
                        tracing::warn!(event = "held_browser_read_failed", ?error);
                        return;
                    }
                };
                // Only this browser, on this machine, in the hold asked for:
                // an endpoint is its machine's loopback and its hold's alone.
                let holder = detail.holder.filter(|holder| holder.since == since);
                let (true, Some(holder)) = (
                    detail.browser.id == id && detail.browser.machine == machine,
                    holder,
                ) else {
                    tracing::warn!(event = "held_browser_is_another");
                    return;
                };
                let Some(endpoint) = detail
                    .devtools
                    .filter(|devtools| agent_browser::watchable(devtools))
                else {
                    tracing::warn!(event = "held_browser_without_endpoint");
                    return;
                };
                // A chooser's answer read before a later ask changes no
                // choice: it shows the browser as it is now watched.
                let later = page.is_none() && browser.clean_asks.get(&key) != Some(&latest);
                if later
                    && let Some(watched) = browser.watched_browsers.get(&key).filter(|watched| {
                        !watched.ended
                            && watched
                                .hold
                                .as_ref()
                                .is_some_and(|(_, held)| held == &since)
                    })
                {
                    let watched = watched.clone();
                    browser.watch(key, watched, pane.as_deref(), window, cx);
                    return;
                }
                // Shown without a page, as a chooser shows it, it keeps the
                // page another pane chose while that page is still open.
                let chosen = page
                    .or_else(|| browser.kept_page(&key, &endpoint, detail.pages.as_deref(), cx));
                let watched = Watched {
                    name: detail.browser.name,
                    endpoint,
                    session: holder.agent_browser_session,
                    strict: chosen.is_some(),
                    target: chosen.or(detail.target),
                    clean: None,
                    ended: false,
                    hold: Some((id, since)),
                    listed_after: 0,
                };
                browser.watch(key, watched, pane.as_deref(), window, cx);
            });
        })
        .detach();
    }

    /// Watch `watch`, one of `profile`'s named browsers: their IDs are only
    /// unique within a profile.
    pub(super) fn watch_browser(
        &mut self,
        profile: &str,
        watch: &super::views::WatchBrowser,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = named_key(profile, &watch.id);
        // A hold the held browsers read here do not list yet is read for
        // again: only that read says whether it is still there.
        let listed_after = self
            .held_requests()
            .filter(|(of, _)| of == profile)
            .zip(watch.since.as_ref())
            .map_or(0, |((_, requests), since)| {
                requests.update(cx, |requests, cx| {
                    let listed = requests
                        .held
                        .iter()
                        .any(|held| held.id == watch.id && &held.since == since);
                    if listed {
                        return 0;
                    }
                    let asked = requests.asked;
                    requests.refresh(cx);
                    asked
                })
            });
        // It keeps the page a row chose while that page is still open, else
        // shows the page its holder is on.
        let chosen = self.kept_page(&key, &watch.endpoint, watch.pages.as_deref(), cx);
        let watched = Watched {
            name: watch.name.clone(),
            endpoint: watch.endpoint.clone(),
            session: watch.session.clone(),
            strict: chosen.is_some(),
            target: chosen.or_else(|| watch.target.clone()),
            clean: None,
            ended: false,
            hold: watch.since.clone().map(|since| (watch.id.clone(), since)),
            listed_after,
        };
        self.watch(key, watched, None, window, cx);
    }

    /// Show `watched` in the empty pane `place` when given, else in the
    /// Browser pane that holds `key`. A view of it at an earlier endpoint is
    /// made anew.
    fn watch(
        &mut self,
        key: String,
        watched: Watched,
        place: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Nothing changes where the browser cannot be placed: the pane was
        // taken meanwhile, or the library cannot save a new tab now.
        match place {
            Some(pane) if !self.place_browser(pane, &key, cx) => return,
            None if self.saving || self.save_failed => return,
            _ => {}
        }
        if self.watched_browsers.insert(key.clone(), watched.clone()) != Some(watched) {
            let stale: Vec<String> = self
                .browser_views
                .iter()
                .filter(|(_, view)| view.read(cx).agent == key)
                .map(|(id, _)| id.clone())
                .collect();
            for id in stale {
                if let Some(view) = self.browser_views.remove(&id) {
                    for frame in view.update(cx, |view, _| view.take_shown()) {
                        let _ = window.drop_image(frame.image);
                    }
                }
            }
        }
        if place.is_none() {
            self.open_agent_browser(&key, window, cx);
        }
    }

    /// The active workspace's clean browsers on record, read once, to
    /// route each agent's Browser by.
    pub(super) fn browser_records(&self) -> BrowserRecords {
        let bound = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .is_some_and(|space| space.profile_id.is_some());
        BrowserRecords {
            recorded: self
                .active_agents()
                .and_then(super::agent_status::LiveAgents::browsers)
                .map(|recorded| recorded.into_iter().collect()),
            bound,
        }
    }

    /// How `agent`'s Browser opens in the active workspace: see
    /// [`BrowserRecords::route`].
    pub(super) fn browser_route(&self, agent: &str) -> Option<BrowserRoute> {
        self.browser_records().route(agent)
    }

    /// The browsers a new pane offers, by agent, with what each shows. In a
    /// workspace with a profile: the clean browsers it records open on this
    /// machine, and the sessions found here in none it records as an agent's
    /// clean browser, but nothing until its roster is read. Elsewhere: the
    /// sessions found here.
    pub(super) fn chooser_browsers(&self, cx: &gpui::App) -> Vec<(String, String)> {
        let bound = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
            .is_some_and(|space| space.profile_id.is_some());
        let recorded = match self
            .active_agents()
            .and_then(super::agent_status::LiveAgents::browsers)
        {
            Some(recorded) => recorded,
            None if bound => return Vec::new(),
            None => Vec::new(),
        };
        let held: HashSet<&str> = recorded
            .iter()
            .flat_map(|(agent, link)| [agent.as_str(), link.session.as_str()])
            .collect();
        let mut shown: Vec<(String, String)> = recorded
            .iter()
            .filter(|(agent, link)| link.open && self.clean_browser_here(agent))
            .map(|(agent, link)| {
                let label = self.agent_browser(&link.session).map_or_else(
                    || "Browser".to_owned(),
                    |session| self.agent_browser_host(session, cx),
                );
                (agent.clone(), label)
            })
            .collect();
        shown.extend(
            self.agent_browsers
                .iter()
                .filter(|session| !held.contains(session.name.as_str()))
                .map(|session| (session.name.clone(), self.agent_browser_host(session, cx))),
        );
        shown.sort_by(|a, b| a.0.cmp(&b.0));
        shown
    }

    /// Whether `agent`'s clean browser, which runs on its machine, runs on
    /// this one as the active workspace's roster records it: the owner's
    /// DevTools endpoint is on that machine's loopback.
    pub(super) fn clean_browser_here(&self, agent: &str) -> bool {
        self.active_agents()
            .is_some_and(|agents| agents.runs_here(agent))
    }

    /// Whether the active workspace's roster records `agent`'s clean browser
    /// open on this machine: what opening it needs, before and after the
    /// service is asked.
    fn clean_browser_open_here(&self, agent: &str) -> bool {
        self.clean_browser_here(agent)
            && self
                .active_agents()
                .and_then(|agents| agents.browser_open(agent))
                == Some(true)
    }

    /// Show `agent`'s clean browser, which the active workspace's profile
    /// records open, through the DevTools endpoint the service gives the
    /// owner: its `page` only when one is chosen, else the page the agent
    /// last used; in the empty pane `pane` when its chooser asked, else as
    /// an agent's browser is shown. Only one on this machine can be
    /// reached, and nothing is shown once the workspace, its connection or
    /// the library changed while the service was asked.
    pub(super) fn open_clean_browser(
        &mut self,
        agent: &str,
        pane: Option<&str>,
        page: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(origin) = self.selected_navigation_origin() else {
            return;
        };
        if pane.is_some_and(|pane| !self.pane_origin_is_current(pane, Some(&origin)))
            || !self.clean_browser_open_here(agent)
        {
            return;
        }
        let Some(space) = self
            .layout
            .as_ref()
            .and_then(|layout| layout.model().workspace())
        else {
            return;
        };
        let super::workspace_profiles::Route::Bound(connection) =
            self.workspace_profiles.route(space)
        else {
            return;
        };
        let connection = connection.clone();
        let profile = connection.identity().profile_id.clone();
        let (agent, pane, page) = (
            agent.to_owned(),
            pane.map(str::to_owned),
            page.map(str::to_owned),
        );
        let generation = self.library_generation;
        // A chooser's pane, or the sidebar, asks on its own, for any
        // browser; the agent's own count says which ask of any is the latest.
        let asker = asker(pane.as_deref());
        let [ask, latest] = [asker.clone(), agent.clone()].map(|key| {
            let ask = self.clean_asks.entry(key).or_default();
            *ask += 1;
            *ask
        });
        cx.spawn_in(window, async move |this, cx| {
            let asked = agent.clone();
            let read = cx
                .background_executor()
                .spawn(async move { connection.agent_browser(&asked) })
                .await;
            let _ = this.update_in(cx, |browser, window, cx| {
                // The person moved on, or asked again, or the agent did, or
                // its browser closed, while it was read.
                let current = browser.library_generation == generation
                    && browser.clean_asks.get(&asker) == Some(&ask)
                    && browser.selected_origin_is_current(Some(&origin))
                    && pane
                        .as_deref()
                        .is_none_or(|pane| browser.pane_origin_is_current(pane, Some(&origin)))
                    && browser.clean_browser_open_here(&agent);
                if !current {
                    return;
                }
                let read = match read {
                    Ok(read) if read.open => read,
                    Ok(_) => return,
                    Err(error) => {
                        tracing::warn!(event = "clean_browser_read_failed", ?error);
                        return;
                    }
                };
                let Some(endpoint) = read
                    .devtools
                    .filter(|devtools| agent_browser::watchable(devtools))
                else {
                    return;
                };
                let key = clean_key(&profile, &agent);
                // A chooser's answer read before a later ask changes no
                // choice: it shows the browser as it is now watched.
                let later = page.is_none() && browser.clean_asks.get(&agent) != Some(&latest);
                if later
                    && let Some(watched) = browser
                        .watched_browsers
                        .get(&key)
                        .filter(|watched| !watched.ended)
                {
                    let watched = watched.clone();
                    browser.watch(key, watched, pane.as_deref(), window, cx);
                    return;
                }
                // Shown without a page, as a chooser shows it, it keeps the
                // page another pane chose while that page is still open.
                let chosen =
                    page.or_else(|| browser.kept_page(&key, &endpoint, read.pages.as_deref(), cx));
                let watched = Watched {
                    name: agent.clone(),
                    endpoint,
                    session: Some(read.session),
                    strict: chosen.is_some(),
                    target: chosen.or(read.target),
                    clean: Some(Clean {
                        profile: profile.clone(),
                        agent: agent.clone(),
                        started_at: read.started_at,
                    }),
                    ended: false,
                    hold: None,
                    listed_after: 0,
                };
                browser.watch(key, watched, pane.as_deref(), window, cx);
            });
        })
        .detach();
    }

    /// The page a person chose of the browser watched as `key`, while it is
    /// still that browser at `endpoint` and the page is open, among `pages`
    /// when the service lists them.
    fn kept_page(
        &self,
        key: &str,
        endpoint: &str,
        pages: Option<&[BrowserPage]>,
        cx: &gpui::App,
    ) -> Option<String> {
        let watched = self.watched_browsers.get(key)?;
        let target = watched.target.as_ref()?;
        let closed = self.browser_views.values().any(|view| {
            let view = view.read(cx);
            view.agent == key && view.page_closed()
        });
        (watched.strict
            && !watched.ended
            && !closed
            && watched.endpoint == endpoint
            && pages.is_none_or(|pages| pages.iter().any(|listed| &listed.id == target)))
        .then(|| target.clone())
    }

    /// Stop watching the browser held as `key`, an agent's clean browser or
    /// a signed-in one whose hold ended: its views say so, as does one made again while its pane holds it, and showing
    /// it anew reads it again.
    fn end_clean_browser(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(watched) = self.watched_browsers.get_mut(key) {
            watched.ended = true;
        }
        for view in self.browser_views.values() {
            if view.read(cx).agent == key {
                view.update(cx, |view, cx| view.end(cx));
            }
        }
    }

    /// The active workspace's profile and what reads its held browsers.
    fn held_requests(&self) -> Option<(String, gpui::Entity<super::site_requests::SiteRequests>)> {
        let space = self.layout.as_ref()?.model().workspace()?;
        let (_, requests, _) = self.site_requests.get(&space.id)?;
        let profile = self.active_agents()?.profile_id()?;
        Some((profile.to_owned(), requests.clone()))
    }

    /// End the signed-in browsers watched in a hold that the active
    /// workspace's profile, its held browsers read, no longer lists: the
    /// agent let it go, or it was taken back, and the endpoint watched was
    /// that hold's alone. Showing it anew reads the hold there is then.
    pub(super) fn end_let_go_browsers(&mut self, cx: &mut Context<Self>) {
        let Some((profile, requests)) = self.held_requests() else {
            return;
        };
        let requests = requests.read(cx);
        if !requests.held_read {
            return;
        }
        let gone: Vec<String> = self
            .watched_browsers
            .iter()
            .filter(|(key, watched)| {
                !watched.ended
                    && requests.held_as_of > watched.listed_after
                    && watched.hold.as_ref().is_some_and(|(id, since)| {
                        **key == named_key(&profile, id)
                            && !requests
                                .held
                                .iter()
                                .any(|held| &held.id == id && &held.since == since)
                    })
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in gone {
            self.end_clean_browser(&key, cx);
        }
    }

    /// End the clean browsers whose profile's roster, read, no longer
    /// records them open. One whose roster is not read here, or not read
    /// yet, or whose last read failed, is left as it is.
    fn end_closed_clean_browsers(&mut self, cx: &mut Context<Self>) {
        let closed: Vec<String> = self
            .watched_browsers
            .iter()
            .filter_map(|(key, watched)| {
                let clean = watched.clean.as_ref().filter(|_| !watched.ended)?;
                let mut read = self
                    .workspace_rosters
                    .values()
                    .map(|(_, agents)| agents)
                    .filter(|agents| agents.profile_id() == Some(clean.profile.as_str()))
                    .filter_map(|agents| agents.browser_open(&clean.agent))
                    .peekable();
                read.peek()?;
                let open = read.any(|open| open);
                (!open).then(|| key.clone())
            })
            .collect();
        for key in closed {
            self.end_clean_browser(&key, cx);
        }
    }

    /// Show `agent`'s browser: in its open Browser pane, else in a visible
    /// empty pane, else in a new tab.
    pub(super) fn open_agent_browser(
        &mut self,
        agent: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.saving || self.save_failed {
            return;
        }
        if let Some(update) = self
            .library
            .as_ref()
            .and_then(crate::library::Library::take_update)
        {
            self.apply(update);
        }
        let Some(layout) = &self.layout else {
            return;
        };
        let model = layout.model();
        let Some(space) = model.workspace() else {
            return;
        };
        let panes = &self.browser_panes;
        let existing = space.tabs.iter().find_map(|tab| {
            tab.tree
                .leaves()
                .into_iter()
                // A pane another writer filled is no longer this Browser pane.
                .find(|leaf| {
                    holds_nothing(leaf) && panes.get(&leaf.id).is_some_and(|shown| shown == agent)
                })
                .map(|leaf| (tab.id.clone(), leaf.id.clone()))
        });
        let free = |leaf: &&agent_interface_model::Leaf| {
            holds_nothing(leaf) && !panes.contains_key(&leaf.id)
        };
        let empty = model.tab().and_then(|tab| {
            model
                .pane()
                .filter(free)
                .or_else(|| {
                    (!model.focus_mode())
                        .then(|| tab.tree.leaves().into_iter().find(free))
                        .flatten()
                })
                .map(|leaf| leaf.id.clone())
        });
        self.close_menus();
        // Even to the pane it was begun from: opening a browser leaves a draft.
        self.draft = None;
        if let Some(focus) = &self.navigation {
            window.focus(focus, cx);
        }
        let layout = self.layout.as_mut().expect("checked above");
        if let Some((tab, leaf)) = existing {
            layout.navigate_mut(|model| {
                model.choose_tab(&tab);
                model.choose_pane(&leaf);
            });
        } else if let Some(leaf) = empty {
            layout.navigate_mut(|model| model.choose_pane(&leaf));
            self.browser_panes.insert(leaf, agent.to_owned());
        } else {
            let (base, mut proposed) = layout.save_snapshot();
            if !proposed.add_tab(Some("Browser".into()), "/".into(), true) {
                return;
            }
            let leaf = proposed.pane().expect("a new tab has a pane").id.clone();
            self.browser_panes.insert(leaf, agent.to_owned());
            self.creation_from = Some(super::Selection::capture(layout.model()));
            self.pending_save = Some((base, proposed));
            self.save(cx);
        }
        self.reset_focus = true;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn a_headless_page_opens_only_with_a_web_address_and_a_profile_of_its_own() {
        use agent_browser::Window;
        let own = Some(Window::Headless { own_profile: true });
        assert_eq!(refusal(false, own, Some("https://example.com/")), None);
        for address in [Some("chrome://newtab/"), Some("about:blank"), None] {
            assert_eq!(
                refusal(false, own, address),
                Some("This page has no web address to open")
            );
        }
        assert_eq!(
            refusal(
                false,
                Some(Window::Headless { own_profile: false }),
                Some("https://example.com/")
            ),
            Some("This browser has no profile of its own")
        );
    }

    #[test]
    fn frames_are_asked_at_the_size_they_are_drawn() {
        let page = (1440., 900.);
        // Its frames once Chrome has fitted the page in the room.
        let drawn = |browser: f32, across, down, scale| {
            let most = room((across, down), scale, page, browser);
            let by = browser.min((most.0 as f32 / page.0).min(most.1 as f32 / page.1));
            let frame = gpui::size((page.0 * by).round(), (page.1 * by).round());
            let shown = fit(frame, most, scale).map(|side| (f32::from(side) * scale).round());
            (shown.width as u32, shown.height as u32)
        };
        // Halves of a 2x screen: every pixel drawn is asked for, whichever
        // side binds, and a pane a little wider asks again.
        assert_eq!(room((1013., 700.), 2., page, 2.), (2026, 1400));
        assert_eq!(drawn(2., 1013., 700., 2.), (2026, 1266));
        assert_eq!(room((1020., 700.), 2., page, 2.), (2040, 1400));
        assert_eq!(drawn(2., 1013., 500., 2.), (1600, 1000));
        // Grown past the page, a 2x page stays at 100%, on a 1x screen too.
        assert_eq!(room((1800., 1200.), 2., page, 2.), (2880, 1800));
        assert_eq!(drawn(2., 1800., 1200., 2.), (2880, 1800));
        assert_eq!(drawn(2., 1800., 1200., 1.), (1440, 900));
        // Nor is it enlarged where a point is three pixels.
        assert_eq!(drawn(2., 1800., 1200., 3.), (2880, 1800));
        // A 1x page fills the pane.
        assert_eq!(drawn(1., 1800., 1200., 2.), (3600, 2250));
        // A folded pane has no room.
        assert_eq!(room((1013., 0.), 2., page, 2.).1, 0);
    }

    #[test]
    fn only_the_side_that_decides_the_size_asks_for_other_frames() {
        let page = (1440., 900.);
        let asked = |across, down| limit(room((across, down), 2., page, 2.), page);
        // The width decides: 1266.25 pixels high, rounded up.
        assert_eq!(asked(1013., 700.), (2026, 1267));
        assert_eq!(asked(1013., 701.), (2026, 1267));
        assert_eq!(asked(1014., 700.), (2028, 1268));
        // The height decides.
        assert_eq!(asked(1013., 500.), (1600, 1000));
        assert_eq!(asked(1014., 500.), (1600, 1000));
        assert_eq!(asked(1013., 501.), (1604, 1002));
        // At its own size, more room on either side asks for nothing.
        assert_eq!(asked(1800., 1200.), (2880, 1800));
        assert_eq!(asked(1900., 1300.), (2880, 1800));
    }

    #[test]
    fn a_frame_that_fills_the_room_covers_its_own_pixels() {
        // The screen's pixels it covers, from the pane's corner, as the
        // renderer rounds each edge.
        let covered = |width, height, room, scale: f32| {
            let size = fit(gpui::size(width, height), room, scale);
            let side = |start: f32, side: Pixels| {
                let (start, end) = (start / scale, start / scale + f32::from(side));
                (end * scale).round() - (start * scale).round()
            };
            (side(333., size.width), side(101., size.height))
        };
        for scale in [1., 1.25, 1.5, 2., 3.] {
            // Chrome rounded the height, 1266.25, or a pixel the other way.
            for height in [1266., 1267.] {
                assert_eq!(covered(2026., height, (2026, 1400), scale), (2026., height));
            }
            // A page of 401 points in a pane 400.5 wide: not blurred to fit.
            assert_eq!(covered(802., 2400., (801, 2400), scale), (802., 2400.));
            // A frame of another size, as while the pane moves, is fitted.
            assert_eq!(covered(2026., 1266., (1013, 900), scale), (1013., 633.));
        }
    }

    #[test]
    fn a_page_reaches_the_pixel_its_pane_ends_at() {
        // On a 2x screen, from pixel 202.5, drawn at 202, to 2229: 2027
        // pixels, though the pane's width alone rounds to 2026.
        let pane = Bounds::new(
            gpui::point(px(101.25), px(40.)),
            gpui::size(px(1013.25), px(700.)),
        );
        let area = snapped(pane, 2.);
        assert_eq!(area.origin.x, px(101.));
        let most = room(points(area.size), 2., (1440., 900.), 2.);
        assert_eq!(most, (2027, 1400));
        let shown = |width| placed(gpui::size(width, 1267.), area, 2., (1440., 900.), 2.);
        assert_eq!(shown(2027.).right(), px(2229. / 2.));
        // Rounded a pixel either way, it still starts at the pane's edge.
        for width in [2026., 2027., 2028.] {
            assert_eq!(shown(width).origin, area.origin);
        }
    }

    #[test]
    fn a_page_smaller_than_its_pane_is_centred_and_clicked_where_it_is_drawn() {
        let page = (1440., 900.);
        let clicked = |height, pixels, browser, x, y| {
            // On a 2x screen, 3601 pixels wide from pixel 202.
            let pane = Bounds::new(
                gpui::point(px(101.25), px(40.)),
                gpui::size(px(1800.25), px(height)),
            );
            let shown = placed(pixels, snapped(pane, 2.), 2., page, browser);
            page_point(gpui::point(px(x), px(y)), shown, page, false)
        };
        // A 2x page at its own 2880 pixels: of the 721 left over, 360 are to
        // its left.
        let sharp = |x, y| clicked(1200., gpui::size(2880., 1800.), 2., x, y);
        assert_eq!(sharp(280.5, 490.), None);
        assert_eq!(sharp(281., 40.), Some((0., 0.)));
        assert_eq!(sharp(1001., 490.), Some((720., 450.)));
        assert_eq!(sharp(1721., 490.), None);
        // A 1x page fills the pane's height, 2240 pixels wide, by the same rule.
        let filled = |x, y| clicked(700., gpui::size(1440., 900.), 1., x, y);
        assert_eq!(filled(440.5, 390.), None);
        assert_eq!(filled(441., 40.), Some((0., 0.)));
        assert_eq!(filled(1001., 390.), Some((720., 450.)));
        assert_eq!(filled(1561., 390.), None);
    }

    #[test]
    fn a_page_row_reads_its_title_else_its_host_else_its_address() {
        let page = |url: &str, title: &str| BrowserPage {
            id: "P".into(),
            url: url.into(),
            title: title.into(),
        };
        assert_eq!(
            page_label(&page("https://example.com/a", "Example")),
            "Example"
        );
        assert_eq!(
            page_label(&page("https://example.com/a", " ")),
            "example.com"
        );
        assert_eq!(page_label(&page("about:blank", "")), "about:blank");
        assert_eq!(page_label(&page("", "")), "Browser");
    }

    #[test]
    fn only_a_browser_the_daemon_started_is_resized() {
        use agent_browser::Window;
        assert!(sizable(Some(Window::Headless { own_profile: true })));
        assert!(sizable(Some(Window::Shown(11))));
        assert!(!sizable(Some(Window::NotStarted)));
        assert!(!sizable(None));
    }

    #[test]
    fn shapes_arbitrates_daemon_owner_and_hands_off_on_release() {
        let shapes = Shapes::default();
        assert!(shapes.may(42, 1));
        assert!(!shapes.may(42, 2));

        shapes.choose(42, 2);
        assert!(shapes.may(42, 2));
        assert!(!shapes.may(42, 1));

        shapes.release(2);
        assert!(shapes.may(42, 1));
        assert!(!shapes.may(42, 2));
    }

    #[test]
    fn shapes_needed_and_queue_skip_redundant_resize_and_coalesce_pending() {
        let shapes = Shapes::default();
        let page = (42_u32, "tab-1".to_owned());
        let vp1 = Viewport {
            width: 800,
            height: 600,
            scale: 2.0,
        };
        let vp2 = Viewport {
            width: 1024,
            height: 768,
            scale: 2.0,
        };
        let vp3 = Viewport {
            width: 1280,
            height: 900,
            scale: 2.0,
        };

        assert!(shapes.needed(&page, vp1, None));
        assert!(shapes.start(&page, vp1));
        // Multiple resizes queued while vp1 is in-flight coalesce to the latest (vp3).
        assert!(!shapes.start(&page, vp2));
        assert!(!shapes.start(&page, vp3));

        // Completing vp1 hands back only the coalesced vp3.
        assert_eq!(shapes.ended(&page, vp1, true), Some(vp3));
        // A failed/unconfirmed resize (set == false) leaves the size unknown so needed() stays true.
        assert_eq!(shapes.ended(&page, vp3, false), None);
        assert!(shapes.needed(&page, vp3, Some((1280.0, 900.0))));

        // Once confirmed (set == true), matching frames skip redundant resizes.
        assert!(shapes.start(&page, vp3));
        assert_eq!(shapes.ended(&page, vp3, true), None);
        assert!(!shapes.needed(&page, vp3, Some((1280.0, 900.0))));
        assert!(shapes.needed(&page, vp3, Some((800.0, 600.0))));
    }

    #[test]
    fn page_point_maps_frame_coordinates_and_clamps_only_when_dragging() {
        let shown = Bounds::new(
            gpui::point(px(10.0), px(20.0)),
            gpui::size(px(200.0), px(100.0)),
        );
        let page = (800.0, 400.0);

        assert_eq!(
            page_point(gpui::point(px(110.0), px(70.0)), shown, page, false),
            Some((400.0, 200.0))
        );
        // Outside frame returns None when not dragging, and clamps to edges when dragging.
        assert_eq!(
            page_point(gpui::point(px(0.0), px(150.0)), shown, page, false),
            None
        );
        assert_eq!(
            page_point(gpui::point(px(0.0), px(150.0)), shown, page, true),
            Some((0.0, 400.0))
        );
        // Zero-sized frame never maps.
        let empty = Bounds::new(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(0.0), px(100.0)),
        );
        assert_eq!(
            page_point(gpui::point(px(0.0), px(10.0)), empty, page, true),
            None
        );
    }

    #[test]
    fn pointing_deduplicates_moves_and_tracks_pressed_drag_state() {
        let mut pointing = Pointing::default();

        let press = pointing.press((50.0, 60.0), Button::Left, 1);
        assert!(matches!(
            press,
            Input::Pressed(Pointer { x, y, button: Button::Left, buttons, clicks: 1, .. })
                if x == 50.0 && y == 60.0 && buttons == Button::Left.bit()
        ));

        // Identical coordinates are deduplicated.
        assert!(pointing.moved(Some((50.0, 60.0)), true, 0).is_empty());

        let drag = pointing.moved(Some((70.0, 80.0)), true, SHIFT);
        assert_eq!(drag.len(), 1);
        assert!(matches!(
            drag[0],
            Input::Moved(Pointer { x, y, button: Button::Left, modifiers, .. })
                if x == 70.0 && y == 80.0 && modifiers == SHIFT
        ));
    }

    #[test]
    fn pointing_ignores_outside_drag_and_synthesizes_release_on_leave() {
        let mut pointing = Pointing::default();

        // A drag that started outside the frame is ignored.
        assert!(pointing.moved(Some((10.0, 10.0)), true, 0).is_empty());

        let _ = pointing.press((50.0, 60.0), Button::Left, 1);
        // Leaving with no button held synthesizes a release followed by off-page (-1, -1) hover end.
        let left = pointing.moved(None, false, 0);
        assert_eq!(left.len(), 2);
        assert!(matches!(
            left[0],
            Input::Released(Pointer {
                button: Button::Left,
                ..
            })
        ));
        assert!(matches!(
            left[1],
            Input::Moved(Pointer { x, y, button: Button::None, buttons: 0, .. })
                if x == -1.0 && y == -1.0
        ));
    }

    #[test]
    fn key_press_gates_ctrl_enter_clipboard_passthrough_and_mac_commands_by_platform() {
        let ctrl_enter = Keystroke::parse("ctrl-enter").unwrap();
        assert!(matches!(
            key_press(&ctrl_enter, false, false),
            Press::Send([down, _]) if down.kind == KeyKind::RawDown && down.text.is_none()
        ));

        // Clipboard keys pass through on each platform; macOS still sends ctrl-c to the page.
        assert_eq!(
            key_press(&Keystroke::parse("cmd-c").unwrap(), false, true),
            Press::Pass
        );
        assert!(matches!(
            key_press(&Keystroke::parse("ctrl-c").unwrap(), false, true),
            Press::Send([down, _]) if down.code == "KeyC" && down.modifiers == CTRL
        ));
        assert_eq!(
            key_press(&Keystroke::parse("ctrl-v").unwrap(), false, false),
            Press::Pass
        );

        // macOS editing chords carry explicit editing commands only when mac == true.
        assert!(matches!(
            key_press(&Keystroke::parse("ctrl-k").unwrap(), false, true),
            Press::Send([down, _]) if down.commands == ["deleteToEndOfParagraph"]
        ));
        assert!(matches!(
            key_press(&Keystroke::parse("ctrl-k").unwrap(), false, false),
            Press::Send([down, _]) if down.commands.is_empty()
        ));
    }

    #[test]
    fn text_input_sends_key_pair_for_typed_key_and_plain_text_for_ime_composed() {
        let mut ks = Keystroke::parse("a").unwrap();
        ks.key_char = Some("a".into());

        let typed = text_input("a", Some(&(ks.clone(), false)), false);
        assert_eq!(typed.len(), 2);
        assert!(matches!(
            &typed[0],
            Input::Key(Key { kind: KeyKind::Down, code: "KeyA", virtual_key: 65, text: Some(t), .. })
                if t == "a"
        ));
        assert!(matches!(
            &typed[1],
            Input::Key(Key {
                kind: KeyKind::Up,
                ..
            })
        ));

        // IME-composed text always sends plain Input::Text even if key_char matched.
        let composed = text_input("a", Some(&(ks, false)), true);
        assert_eq!(composed.len(), 1);
        assert!(matches!(&composed[0], Input::Text(t) if t == "a"));
    }

    #[gpui::test]
    fn entity_input_handler_tracks_utf16_marked_composition_and_clears_on_unmark(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = cx
            .add_window_view(|_, cx| BrowserView::new("coder".into(), None, Shapes::default(), cx));
        vcx.refresh().unwrap();

        view.update_in(vcx, |bv, window, cx| {
            // "a😀語" is 8 UTF-8 bytes but 4 UTF-16 code units (1 + 2 + 1).
            bv.typed = Some((Keystroke::parse("a").unwrap(), false));
            bv.replace_and_mark_text_in_range(None, "a😀語", None, window, cx);
            assert!(bv.typed.is_none());
            assert_eq!(bv.marked_text_range(window, cx), Some(0..4));
            let sel = bv.selected_text_range(false, window, cx).unwrap();
            assert_eq!(sel.range, 4..4);
            assert!(!sel.reversed);
            assert!(bv.composing());

            bv.unmark_text(window, cx);
            assert_eq!(bv.marked_text_range(window, cx), None);
            assert!(!bv.composing());
        });
    }

    #[gpui::test]
    fn entity_input_handler_clears_marked_composition_on_replace(cx: &mut gpui::TestAppContext) {
        let (view, vcx) = cx
            .add_window_view(|_, cx| BrowserView::new("coder".into(), None, Shapes::default(), cx));
        vcx.refresh().unwrap();

        view.update_in(vcx, |bv, window, cx| {
            bv.replace_and_mark_text_in_range(None, "😀", None, window, cx);
            assert_eq!(bv.marked_text_range(window, cx), Some(0..2));
            bv.replace_text_in_range(None, "😀語", window, cx);
            assert_eq!(bv.marked_text_range(window, cx), None);
            assert!(!bv.composing());
            assert!(bv.typed.is_none());
        });
    }

    #[gpui::test]
    fn unmark_text_drops_composition_without_sending_when_window_is_inactive(
        cx: &mut gpui::TestAppContext,
    ) {
        use base64::Engine;
        use std::{io::Cursor, net::TcpListener, sync::mpsc};
        use tungstenite::Message;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake cdp listener");
        let port = listener.local_addr().unwrap().port();
        let (text_tx, text_rx) = mpsc::channel();

        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut socket = tungstenite::accept(stream).unwrap();
            let mut jpeg = Cursor::new(Vec::new());
            image::RgbImage::new(1, 1)
                .write_to(&mut jpeg, image::ImageFormat::Jpeg)
                .unwrap();
            let frame = base64::engine::general_purpose::STANDARD.encode(jpeg.into_inner());

            while let Ok(msg) = socket.read() {
                if msg.is_close() {
                    break;
                }
                let Message::Text(text) = msg else { continue };
                let msg: serde_json::Value = serde_json::from_str(&text).unwrap();
                let id = msg["id"].as_u64().unwrap_or(0);
                let reply = match msg["method"].as_str() {
                    Some("Target.getTargets") => format!(
                        r#"{{"id":{id},"result":{{"targetInfos":[{{"targetId":"PAGE","type":"page"}}]}}}}"#
                    ),
                    Some("Target.attachToTarget") => {
                        format!(r#"{{"id":{id},"result":{{"sessionId":"S1"}}}}"#)
                    }
                    Some("Page.startScreencast") => format!(
                        r#"{{"method":"Page.screencastFrame","sessionId":"S1","params":{{"data":"{frame}","sessionId":1,"metadata":{{}}}}}}"#
                    ),
                    Some("Input.insertText") => {
                        if let Some(s) = msg["params"]["text"].as_str() {
                            let _ = text_tx.send(s.to_owned());
                        }
                        format!(r#"{{"id":{id},"sessionId":"S1","result":{{}}}}"#)
                    }
                    _ => continue,
                };
                let _ = socket.send(Message::text(reply));
            }
        });

        cx.executor().allow_parking();
        let url = format!("ws://127.0.0.1:{port}/devtools/browser/test");
        let window = cx.add_window(|_, cx| {
            let page = Some("PAGE".into());
            BrowserView::watching(
                "coder".into(),
                "Chrome".into(),
                url,
                (page, false),
                Shapes::default(),
                cx,
            )
        });
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.refresh().unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while !window.read_with(&vcx, |bv, _| bv.showing()).unwrap() {
            assert!(Instant::now() < deadline, "frame timed out");
            vcx.run_until_parked();
            std::thread::sleep(Duration::from_millis(10));
        }

        // Fresh GPUI test windows start inactive: unmark_text clears composition without sending.
        window
            .update(&mut vcx, |bv, window, cx| {
                assert!(!window.is_window_active());
                bv.replace_and_mark_text_in_range(None, "stale", None, window, cx);
                bv.unmark_text(window, cx);
                assert_eq!(bv.marked_text_range(window, cx), None);
                assert!(!bv.composing());
                window.activate_window();
            })
            .unwrap();
        vcx.run_until_parked();

        // Active window: FIFO ordering proves "stale" was never sent before "live".
        window
            .update(&mut vcx, |bv, window, cx| {
                assert!(window.is_window_active());
                bv.replace_and_mark_text_in_range(None, "live", None, window, cx);
                bv.unmark_text(window, cx);
                assert_eq!(bv.marked_text_range(window, cx), None);
            })
            .unwrap();

        let first = text_rx.recv_timeout(Duration::from_secs(5)).ok();
        assert_eq!(first.as_deref(), Some("live"));

        // The input method's window stays by the page point clicked when the
        // page is drawn elsewhere and larger, as in a pane made wider.
        window
            .update(&mut vcx, |bv, window, cx| {
                let shown = |left, side| {
                    Bounds::new(
                        gpui::point(px(left), px(40.)),
                        gpui::size(px(side), px(side)),
                    )
                };
                let click = MouseDownEvent {
                    button: MouseButton::Left,
                    position: gpui::point(px(125.), px(90.)),
                    click_count: 1,
                    ..Default::default()
                };
                let page = bv.frame.as_ref().unwrap().page();
                bv.pressed(
                    &click,
                    page_point(click.position, shown(100., 100.), page, false),
                );
                let mut at = |bv: &mut BrowserView, shown| {
                    bv.bounds_for_range(0..0, shown, window, cx).unwrap().origin
                };
                assert_eq!(at(bv, shown(100., 100.)), click.position);
                assert_eq!(at(bv, shown(200., 200.)), gpui::point(px(250.), px(140.)));
                // Laid out narrower than the point clicked, a quarter across.
                bv.frame.as_mut().unwrap().width = page.0 / 8.;
                assert_eq!(at(bv, shown(100., 100.)), gpui::point(px(200.), px(90.)));
            })
            .unwrap();

        let _ = window.update(&mut vcx, |_, window, _| window.remove_window());
        vcx.run_until_parked();
        let _ = server.join();
    }
}
