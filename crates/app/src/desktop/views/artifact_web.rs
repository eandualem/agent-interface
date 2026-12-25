//! The system-webview boundary. No terminal, layout, storage or Core access.

use std::{
    io,
    ops::Range,
    sync::{Arc, Mutex},
};

use agent_interface_roster::views::DocumentBody;
use gpui::{Bounds, Pixels, Window};

/// One replacement or insertion applied to a Document's original HTML bytes
/// when assembling a WebView reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Patch {
    /// Replace `range` with `data:<media_type>;base64,<encoded asset bytes>`
    /// streamed from `StagedDocument::assets()[asset_index]`.
    Asset {
        range: Range<u64>,
        asset_index: usize,
        media_type: &'static str,
    },
    /// Insert or replace `range` with literal UTF-8 bytes (inert figure
    /// markers, and later media lines).
    Text { range: Range<u64>, text: String },
}

impl Patch {
    fn range(&self) -> Range<u64> {
        match self {
            Self::Asset { range, .. } | Self::Text { range, .. } => range.clone(),
        }
    }
}

/// Verified Document body plus sorted patches used to assemble reply bytes
/// off the UI thread (or on the UI thread only when the page reloads itself).
#[derive(Debug)]
pub(super) struct PageSource {
    body: DocumentBody,
    patches: Vec<Patch>,
}

impl PageSource {
    pub fn new(body: DocumentBody, mut patches: Vec<Patch>) -> Self {
        patches.sort_by_key(|patch| {
            let range = patch.range();
            (range.start, range.end)
        });
        Self { body, patches }
    }

    pub fn render_bytes(&self) -> io::Result<Vec<u8>> {
        self.render_bytes_checked(&|| true)?
            .ok_or_else(|| io::Error::other("page render cancelled"))
    }

    /// The Document as a file of its own: its stored HTML with its assets
    /// written in, and none of the reader's own markers.
    fn file_bytes(&self) -> io::Result<Vec<u8>> {
        let assets = self
            .patches
            .iter()
            .filter(|patch| matches!(patch, Patch::Asset { .. }))
            .cloned()
            .collect();
        Self::new(self.body.clone(), assets).render_bytes()
    }

    /// Assemble the complete UTF-8 HTML reply bytes, checking `live()` between
    /// chunks with no time limit. Returns `Ok(None)` when `live()` turns false.
    pub fn render_bytes_checked(&self, live: &dyn Fn() -> bool) -> io::Result<Option<Vec<u8>>> {
        let html_len = match &self.body {
            DocumentBody::Memory(html) => html.len() as u64,
            DocumentBody::Staged(staged) => staged.html_len(),
        };
        self.render_range(0..html_len, live)
    }

    /// The part of the page written from `within`, with the patches inside it.
    pub fn render_range(
        &self,
        within: Range<u64>,
        live: &dyn Fn() -> bool,
    ) -> io::Result<Option<Vec<u8>>> {
        if !live() {
            return Ok(None);
        }
        // Sorted and apart, so the patches inside are one run of them.
        let first = self
            .patches
            .partition_point(|patch| patch.range().end < within.start);
        let patches = &self.patches[first..];
        let count = patches.partition_point(|patch| patch.range().start <= within.end);
        let patches = &patches[..count];
        let mut total = within.end - within.start;
        let mut prev_end = within.start;
        for patch in patches {
            let range = patch.range();
            if range.start > range.end || range.start < prev_end || range.end > within.end {
                return Err(io::Error::other("invalid page patch range"));
            }
            prev_end = range.end;
            let removed = range.end - range.start;
            let added = match patch {
                Patch::Asset {
                    asset_index,
                    media_type,
                    ..
                } => {
                    let DocumentBody::Staged(staged) = &self.body else {
                        return Err(io::Error::other("asset patch requires staged body"));
                    };
                    let asset = staged
                        .assets()
                        .get(*asset_index)
                        .ok_or_else(|| io::Error::other("invalid asset index"))?;
                    let encoded = asset
                        .len
                        .div_ceil(3)
                        .checked_mul(4)
                        .ok_or_else(|| io::Error::other("asset base64 size overflow"))?;
                    ("data:".len() + media_type.len() + ";base64,".len()) as u64 + encoded
                }
                Patch::Text { text, .. } => text.len() as u64,
            };
            total = total
                .checked_sub(removed)
                .and_then(|n| n.checked_add(added))
                .ok_or_else(|| io::Error::other("page size overflow"))?;
        }

        let capacity = usize::try_from(total)
            .map_err(|_| io::Error::other("page exceeds addressable memory"))?;
        let mut out = Vec::new();
        out.try_reserve_exact(capacity)
            .map_err(|_| io::Error::other("insufficient memory for document page"))?;

        let mut buf = match &self.body {
            DocumentBody::Memory(_) => Vec::new(),
            DocumentBody::Staged(_) => vec![0u8; 64 * 1024],
        };
        let append_original =
            |from: u64, to: u64, out: &mut Vec<u8>, buf: &mut [u8]| -> io::Result<bool> {
                match &self.body {
                    DocumentBody::Memory(html) => {
                        if !live() {
                            return Ok(false);
                        }
                        out.extend_from_slice(&html.as_bytes()[from as usize..to as usize]);
                        Ok(true)
                    }
                    DocumentBody::Staged(staged) => {
                        let mut pos = from;
                        while pos < to {
                            if !live() {
                                return Ok(false);
                            }
                            let want = (to - pos).min(buf.len() as u64) as usize;
                            staged.read_exact_at(pos, &mut buf[..want])?;
                            out.extend_from_slice(&buf[..want]);
                            pos += want as u64;
                        }
                        Ok(true)
                    }
                }
            };

        let mut cursor = within.start;
        for patch in patches {
            if !live() {
                return Ok(None);
            }
            let range = patch.range();
            if !append_original(cursor, range.start, &mut out, &mut buf)? {
                return Ok(None);
            }
            match patch {
                Patch::Asset {
                    asset_index,
                    media_type,
                    ..
                } => {
                    let DocumentBody::Staged(staged) = &self.body else {
                        return Err(io::Error::other("asset patch requires staged body"));
                    };
                    out.extend_from_slice(b"data:");
                    out.extend_from_slice(media_type.as_bytes());
                    out.extend_from_slice(b";base64,");
                    if !staged.read_asset_base64(*asset_index, &mut out, live)? {
                        return Ok(None);
                    }
                }
                Patch::Text { text, .. } => {
                    out.extend_from_slice(text.as_bytes());
                }
            }
            cursor = range.end;
        }
        if !append_original(cursor, within.end, &mut out, &mut buf)? {
            return Ok(None);
        }
        Ok(Some(out))
    }
}

/// A Document page ready for [`Surface`].
///
/// The initial reply bytes are built off the UI thread and taken once inside
/// the synchronous custom protocol handler so the UI thread never blocks on
/// disk I/O or base64 encoding for initial loads or app-initiated rebuilds.
/// Only a reload started by the page itself (`location.reload()`) rebuilds
/// synchronously from `source`.
#[derive(Clone, Debug)]
pub(super) struct Page {
    source: Arc<PageSource>,
    initial: Arc<Mutex<Option<Vec<u8>>>>,
}

impl Page {
    pub fn new(source: Arc<PageSource>, initial_bytes: Vec<u8>) -> Self {
        Self {
            source,
            initial: Arc::new(Mutex::new(Some(initial_bytes))),
        }
    }

    #[cfg(test)]
    pub fn from_memory(html: Arc<String>) -> Self {
        let bytes = html.as_bytes().to_vec();
        let source = Arc::new(PageSource::new(DocumentBody::Memory(html), Vec::new()));
        Self::new(source, bytes)
    }

    /// The Document as a file of its own, as [`PageSource::file_bytes`].
    pub fn file_bytes(&self) -> io::Result<Vec<u8>> {
        self.source.file_bytes()
    }

    /// Take the pre-built reply bytes on the first protocol request, or
    /// rebuild from `source` when the page itself initiates a reload.
    pub fn take_or_build(&self) -> Vec<u8> {
        if let Some(bytes) = self
            .initial
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            return bytes;
        }
        self.source.render_bytes().unwrap_or_default()
    }

    #[cfg(test)]
    pub(super) fn render_for_test(&self) -> String {
        if let Some(bytes) = self
            .initial
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            return String::from_utf8_lossy(bytes).into_owned();
        }
        String::from_utf8_lossy(&self.source.render_bytes().unwrap_or_default()).into_owned()
    }
}

#[cfg(target_os = "linux")]
thread_local! {
    static SANDBOX_ERROR: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static LIVE_VIEWS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The page pressed last, with its [`Surface::focused`] and its window.
    static PRESSED: std::cell::RefCell<
        Option<(std::rc::Weak<NativeView>, Parked, gpui::AnyWindowHandle)>,
    > = const { std::cell::RefCell::new(None) };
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
type Parked = std::rc::Rc<std::cell::Cell<bool>>;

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
struct LinuxXErrorTrap {
    display: Option<gdkx11::X11Display>,
    event: &'static str,
}

#[cfg(target_os = "linux")]
impl LinuxXErrorTrap {
    fn new(event: &'static str) -> Self {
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

/// What a page tells its pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Notice {
    /// It was pressed, so it has the keyboard.
    Focus,
    /// WebView `generation` finished loading its page.
    Loaded(u64),
}

/// The content policy a page is served with. A page with `scripts` may run
/// its own; one without runs none. The reader's own scripts, which the page
/// does not carry, run either way.
pub(super) fn content_policy(scripts: bool) -> &'static str {
    if scripts {
        "default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval' data: blob:; style-src 'unsafe-inline' data:; img-src data: blob:; font-src data:; media-src data: blob:; worker-src blob:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'"
    } else {
        "default-src 'none'; script-src 'none'; style-src 'unsafe-inline' data:; img-src data: blob:; font-src data:; media-src data: blob:; worker-src 'none'; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'"
    }
}

/// A canvas that paints `page` on `surface` in the reader's theme, served
/// with the content `policy` and optional `figure_script` installed at
/// document start before authored scripts. What the page tells its pane goes
/// to `on_notice`; a reveal of an existing figure-bearing page reaches
/// `on_reveal` and a failure to paint reaches `on_error` (both carrying the
/// surface `page_generation`) once the frame is drawn.
#[allow(clippy::too_many_arguments)]
pub(super) fn canvas<V: 'static>(
    surface: std::rc::Rc<std::cell::RefCell<Surface>>,
    menu: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    chat: std::rc::Rc<std::cell::Cell<Option<Bounds<Pixels>>>>,
    page: Page,
    policy: &'static str,
    figure_script: Option<std::sync::Arc<str>>,
    cx: &mut gpui::Context<V>,
    on_notice: impl Fn(Notice, &gpui::WeakEntity<V>, &mut gpui::AsyncApp) + 'static,
    on_reveal: impl FnOnce(&mut V, u64, &mut gpui::Context<V>) + 'static,
    on_error: impl FnOnce(&mut V, u64, String, &mut gpui::Context<V>) + 'static,
) -> gpui::Canvas<()> {
    let theme = super::reading::document_script();
    let entity = cx.entity().downgrade();
    let focus_entity = entity.clone();
    let async_cx = std::rc::Rc::new(std::cell::RefCell::new(cx.to_async()));
    gpui::canvas(
        |_, _, _| (),
        move |bounds, (), window, cx| {
            let focus_entity = focus_entity.clone();
            let async_cx = async_cx.clone();
            let overlay = match (menu.take(), chat.take()) {
                (Some(menu), Some(chat)) => Some(menu.union(&chat)),
                (menu, chat) => menu.or(chat),
            };
            surface.borrow_mut().set_menu(overlay);
            let painted = surface.borrow_mut().paint(
                bounds,
                window,
                cx,
                &page,
                policy,
                figure_script.as_deref(),
                &theme,
                move |notice| on_notice(notice, &focus_entity, &mut async_cx.borrow_mut()),
            );
            // `surface.borrow_mut()` is released before any deferred update.
            match painted {
                Ok(Some(revealed_generation)) => {
                    cx.defer(move |cx| {
                        let _ = entity.update(cx, |view, cx| {
                            on_reveal(view, revealed_generation, cx);
                        });
                    });
                }
                Ok(None) => {}
                Err((failed_generation, error)) => {
                    cx.defer(move |cx| {
                        let _ = entity.update(cx, |view, cx| {
                            on_error(view, failed_generation, error, cx);
                        });
                    });
                }
            }
        },
    )
}

#[derive(Default)]
pub(super) struct Surface {
    /// The page has no other owner: without it here, it is torn down at once. A
    /// weak pointer to it is upgraded for one question or one call, never kept.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    view: Option<std::rc::Rc<NativeView>>,
    bounds: Option<Bounds<Pixels>>,
    /// The page zoom, including any difference between GPUI and GTK display scale.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    zoom: f32,
    /// The theme script the page last ran.
    theme: Option<std::rc::Rc<str>>,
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
    /// The tooltip shown over the window, wherever it lies.
    pub(super) tip: Option<Bounds<Pixels>>,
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
    /// The content policy its page is served with, once one is painted.
    policy: Option<&'static str>,
    /// Hidden while its pane is not laid out; shown again when painted.
    parked: Parked,
    /// Whether the page was given keyboard focus, by a press in it or, on
    /// macOS, by [`Self::focus`], since focus last went back to its window or,
    /// on Linux, to another page pressed.
    focused: Parked,
    /// Monotonic counter incremented on every WebView creation and `clear()`,
    /// isolating lazy figure polls, results, and card pictures across rebuilds.
    page_generation: u64,
    /// Whether a live WebView was visible on the previous paint; cleared on
    /// hide, park, occlusion, or `clear()` so reveal transitions are detected.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    was_shown: bool,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    failure: std::rc::Rc<std::cell::RefCell<Option<String>>>,
}

impl Surface {
    pub fn focus(&self) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if self.shown()
            && let Some(view) = &self.view
        {
            // On Linux this moves GTK's focus alone: X gives the page no key
            // until it is pressed.
            #[cfg(target_os = "macos")]
            self.focused.set(true);
            #[cfg(target_os = "linux")]
            let _trap = LinuxXErrorTrap::new("document_update_x_error");
            let _ = view.focus();
        }
    }

    /// Whether the page has the keyboard by a press in it, and is still shown.
    #[cfg(target_os = "linux")]
    pub fn pressed(&self) -> bool {
        self.focused.get() && self.shown()
    }

    /// Give a [pressed](Self::pressed) page X's focus again: its window came
    /// back in front, and only the window was given the focus.
    #[cfg(target_os = "linux")]
    pub fn focus_again(&self) {
        if let Some(view) = &self.view {
            use wry::WebViewExtUnix;
            let _trap = LinuxXErrorTrap::new("document_update_x_error");
            let _ = view.focus_window();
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

    /// The current WebView page generation, incremented on every creation and
    /// [`Self::clear`].
    pub fn page_generation(&self) -> u64 {
        self.page_generation
    }

    /// Evaluate a lazy-figure script (poll or apply) against the live, shown
    /// WebView of `expected_generation` via `evaluate_script_with_callback`.
    pub fn eval_figure_with_callback(
        &self,
        expected_generation: u64,
        script: &str,
    ) -> Option<futures::channel::oneshot::Receiver<String>> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            if !self.has_live_view() || self.page_generation != expected_generation {
                return None;
            }
            let view = self.view.as_ref()?;
            let (send, receive) = futures::channel::oneshot::channel();
            let send = std::sync::Mutex::new(Some(send));
            #[cfg(target_os = "linux")]
            let _trap = LinuxXErrorTrap::new("document_figure_eval_x_error");
            view.evaluate_script_with_callback(script, move |reply| {
                if let Some(send) = send.lock().ok().and_then(|mut send| send.take()) {
                    let _ = send.send(reply);
                }
            })
            .ok()
            .map(|()| receive)
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = (expected_generation, script);
            None
        }
    }

    /// Scroll the page to its heading `index`, counted among its `h1` to
    /// `h6` in order, by a script of the reader's own: the page is told one
    /// number and tells nothing back.
    pub fn show_heading(&self, index: usize) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(view) = &self.view {
            #[cfg(target_os = "linux")]
            let _trap = LinuxXErrorTrap::new("document_update_x_error");
            let _ = view.evaluate_script(&format!(
                "(function(i){{var h=document.querySelectorAll('h1,h2,h3,h4,h5,h6')[i];if(h)h.scrollIntoView({{block:'start'}});}})({index})"
            ));
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let _ = index;
    }

    /// Scroll the page by `key` as WebKit does once the page is pressed, by a
    /// script of the reader's own: the page tells nothing back. One whose style
    /// locks it stays, as does one that scrolls in an element of its own.
    /// Returns whether it took `key`: not from a hidden page, nor from one
    /// pressed, which has the keyboard.
    #[cfg(target_os = "linux")]
    pub fn scroll(&self, key: &gpui::Keystroke) -> bool {
        if !self.shown() || self.focused.get() {
            return false;
        }
        let mods = key.modifiers;
        if mods.control || mods.alt || mods.platform || (mods.shift && key.key != "space") {
            return false;
        }
        let by = match key.key.as_str() {
            "up" => "-line",
            "down" => "line",
            "space" if mods.shift => "-page",
            "pageup" => "-page",
            "space" | "pagedown" => "page",
            "home" => "-all",
            "end" => "all",
            _ => return false,
        };
        if let Some(view) = &self.view {
            let _trap = LinuxXErrorTrap::new("document_update_x_error");
            // The body's overflow is the page's while the root has none.
            let _ = view.evaluate_script(&format!(
                "(function(){{var body=document.body,flow=getComputedStyle(document.documentElement).overflowY;if(flow==='visible'&&body)flow=getComputedStyle(body).overflowY;if(flow==='hidden'||flow==='clip')return;var line=40,page=Math.max(innerHeight*0.8,innerHeight-line),all=1e7;scrollBy({{top:{by},behavior:'instant'}});}})()"
            ));
        }
        true
    }

    pub fn focus_parent(&self) {
        self.focused.set(false);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(view) = &self.view {
            #[cfg(target_os = "linux")]
            let _trap = LinuxXErrorTrap::new("document_update_x_error");
            #[cfg(target_os = "linux")]
            take_keys(view);
            let _ = view.focus_parent();
        }
    }

    /// Take the keyboard back from the page if it was pressed. On Linux a page
    /// stays pressed while another window is in front, another program's too: its
    /// own window gets X's focus from the page alone, never from that one.
    pub fn release_focus(&self) {
        if !self.focused.replace(false) {
            return;
        }
        #[cfg(target_os = "linux")]
        if let Some(view) = &self.view
            && !has_focus(view)
        {
            let _trap = LinuxXErrorTrap::new("document_update_x_error");
            take_keys(view);
            return;
        }
        self.focus_parent();
    }

    /// The content policy its page is served with, once one is painted.
    #[cfg(test)]
    pub fn policy(&self) -> Option<&'static str> {
        self.policy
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

    pub fn clear(&mut self) {
        self.page_generation = self.page_generation.wrapping_add(1);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            self.was_shown = false;
            self.failure = Default::default();
        }
        self.release_focus();
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            self.view = None;
        }
        self.bounds = None;
        self.theme = None;
        self.policy = None;
        self.menu = None;
        self.uncut = false;
        self.stale = false;
        self.parked.set(false);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            self.hole = None;
        }
        #[cfg(target_os = "macos")]
        {
            self.rounded = None;
            self.clipped = None;
        }
    }

    /// Hide the page, keeping it with its scroll, while its pane is not laid
    /// out; the next paint shows it again.
    pub fn park(&mut self) {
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

    /// Cut the `tip` shown over the window in this frame out of the page,
    /// where it lies over it. Told as the window paints, after its panes.
    pub fn cut_tip(&mut self, tip: Option<Bounds<Pixels>>) {
        if self.tip != tip {
            self.tip = tip;
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            self.apply_hole();
        }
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
        if self.occluded || self.parked.get() {
            return;
        }
        let (Some(view), Some(page)) = (&self.view, self.bounds) else {
            return;
        };
        let scale = self.scale;
        // The cut is made against the rounded page's size: a page sized again
        // needs it again, even with the hole where it was.
        let native = |over: Bounds<Pixels>| {
            Bounds::new(
                gpui::point(over.origin.x * scale, over.origin.y * scale),
                gpui::size(over.size.width * scale, over.size.height * scale),
            )
        };
        let cut = hole_with_tip(page, self.cut_bounds().map(native), self.tip.map(native));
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

    /// Whether the page is scrolled from its top, sent when the page
    /// answers: a picture taken then would show a part further down.
    /// Returns `None` while there is no page to ask.
    pub fn scrolled(&self) -> Option<futures::channel::oneshot::Receiver<bool>> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let view = self.view.as_ref()?;
            let (send, receive) = futures::channel::oneshot::channel();
            let send = std::sync::Mutex::new(Some(send));
            #[cfg(target_os = "linux")]
            let _trap = LinuxXErrorTrap::new("document_scroll_x_error");
            view.evaluate_script_with_callback(
                "Math.max(window.scrollY || 0, (document.scrollingElement || {}).scrollTop || 0)",
                move |offset| {
                    // An answer that is not a number counts as scrolled: the
                    // picture is skipped rather than taken of the wrong part.
                    let scrolled = offset.trim().parse::<f64>().map_or(true, |at| at > 0.5);
                    if let Some(send) = send.lock().ok().and_then(|mut send| send.take()) {
                        let _ = send.send(scrolled);
                    }
                },
            )
            .ok()
            .map(|()| receive)
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        None
    }

    /// Take a picture of the top of the page as it shows now: a PNG
    /// [`pictures::WIDTH`](super::pictures::WIDTH) points wide, sent when it
    /// is ready, or `None` sent when it could not be made. Returns `None`
    /// while there is nothing to picture: no page yet, or one hidden or
    /// covered.
    pub fn picture(&self) -> Option<futures::channel::oneshot::Receiver<Option<Vec<u8>>>> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use super::pictures::{RATIO, WIDTH};
            if !self.shown() {
                return None;
            }
            let view = self.view.as_ref()?;
            let (send, receive) = futures::channel::oneshot::channel();
            let done = move |png| {
                let _ = send.send(png);
            };
            #[cfg(target_os = "macos")]
            {
                use wry::WebViewExtMacOS;
                let webview = view.webview();
                let object: &objc2::runtime::AnyObject = &webview;
                agent_interface_webview_host::page_picture(
                    object,
                    f64::from(WIDTH),
                    f64::from(RATIO),
                    done,
                )
                .then_some(receive)
            }
            #[cfg(target_os = "linux")]
            {
                use webkit2gtk::{SnapshotOptions, SnapshotRegion, WebViewExt};
                use wry::WebViewExtUnix;
                let _trap = LinuxXErrorTrap::new("document_picture_x_error");
                let native = view.webview();
                let shown = gtk::prelude::WidgetExt::allocated_width(&native);
                native.snapshot(
                    SnapshotRegion::Visible,
                    SnapshotOptions::NONE,
                    gtk::gio::Cancellable::NONE,
                    move |page| {
                        done(page.ok().and_then(|page| {
                            linux_png(&page, shown, WIDTH.round() as i32, f64::from(RATIO))
                        }));
                    },
                );
                Some(receive)
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        None
    }

    /// Lay the page's own ground under it, after WebKit has laid one: on Linux
    /// it puts its own white or near-black there each time a page turns light
    /// or dark, and the scroll bar's track shows it. Called once a page has
    /// loaded and each time it gets another theme.
    pub fn ground_last(&self) {
        #[cfg(target_os = "linux")]
        if let Some(view) = &self.view {
            use gtk::prelude::ObjectExt;
            use webkit2gtk::WebViewExt;
            use wry::WebViewExtUnix;
            // The theme's, as the page has it, also in a quick view.
            let ground = crate::desktop::design::tokens().colors.surface;
            let native = view.webview();
            let page = native.downgrade();
            // Reading the page's style has WebKit work it out, and so lay its
            // ground, before the answer comes.
            native.run_javascript(
                "getComputedStyle(document.documentElement).colorScheme",
                gtk::gio::Cancellable::NONE,
                move |_| {
                    let Some(page) = page.upgrade() else {
                        return;
                    };
                    // WebKit passes over the colour it was last given, also
                    // when it has laid its own since: one beside it goes first.
                    let step = 1. / 255.;
                    let beside = if ground.r > 0.5 { -step } else { step };
                    for red in [ground.r + beside, ground.r] {
                        page.set_background_color(&gtk::gdk::RGBA::new(
                            f64::from(red),
                            f64::from(ground.g),
                            f64::from(ground.b),
                            1.,
                        ));
                    }
                },
            );
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn failure_handler(&self, cx: &gpui::App) -> impl Fn(String) + use<> {
        let failure = std::rc::Rc::downgrade(&self.failure);
        let context = cx.to_async();
        move |message| {
            if let Some(failure) = failure.upgrade() {
                *failure.borrow_mut() = Some(message);
                // Repaint after returning from the native callback; the next
                // paint uses the existing native error UI and releases this view.
                context.spawn(async move |cx| cx.refresh()).detach();
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn paint(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &gpui::App,
        page: &Page,
        policy: &'static str,
        figure_script: Option<&str>,
        theme: &std::rc::Rc<str>,
        on_notice: impl Fn(Notice) + 'static,
    ) -> Result<Option<u64>, (u64, String)> {
        // A page keeps the policy it was served with: for another, it is
        // made again.
        if self.policy != Some(policy) {
            if self.policy.is_some() {
                self.clear();
            }
            self.policy = Some(policy);
        }
        #[cfg(target_os = "linux")]
        if let Some(error) = SANDBOX_ERROR.with(|error| error.borrow().clone()) {
            return Err((self.page_generation, error));
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(error) = self.failure.borrow().clone() {
            return Err((self.page_generation, error));
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let _ = cx;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            use wry::{Rect, WebViewBuilder};
            #[cfg(target_os = "macos")]
            use wry::{WebViewBuilderExtDarwin, WebViewBuilderExtMacos};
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
            let rect = Rect {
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
            let rect = Rect {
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
            let was_shown = self.was_shown;
            let mut created = false;
            if let Some(view) = &self.view {
                let zoom = page_zoom(window, view);
                // Popping a trap can wait on the X server, so a frame that
                // changes nothing here sets none.
                #[cfg(target_os = "linux")]
                let _trap = (self.bounds != Some(bounds)
                    || self.zoom != zoom
                    || self.theme.as_ref() != Some(theme)
                    || (self.parked.get() && !self.occluded))
                    .then(|| LinuxXErrorTrap::new("document_update_x_error"));
                if self.bounds != Some(bounds) {
                    view.set_bounds(rect)
                        .map_err(|error| (self.page_generation, error.to_string()))?;
                }
                if self.zoom != zoom {
                    view.zoom(f64::from(zoom))
                        .map_err(|error| (self.page_generation, error.to_string()))?;
                }
                self.zoom = zoom;
                if self.theme.as_ref() != Some(theme) {
                    view.set_background_color(background())
                        .map_err(|error| (self.page_generation, error.to_string()))?;
                    view.evaluate_script(theme)
                        .map_err(|error| (self.page_generation, error.to_string()))?;
                    self.ground_last();
                }
                // In place again: show a parked page, cut where it now
                // stands before it is mapped.
                if self.parked.get() && !self.occluded {
                    view.park(false);
                    self.bounds = Some(bounds);
                    self.scale = coordinate_scale;
                    self.apply_hole();
                    if let Some(view) = &self.view {
                        view.set_visible(!self.uncut)
                            .map_err(|error| (self.page_generation, error.to_string()))?;
                    }
                }
            } else if !self.occluded
                && bounds.size.width > gpui::px(0.)
                && bounds.size.height > gpui::px(0.)
            {
                let body = page.clone();
                let on_notice = std::rc::Rc::new(on_notice);
                let on_loaded = on_notice.clone();
                #[cfg(target_os = "linux")]
                let on_key = {
                    let handle = window.window_handle();
                    let context = std::cell::RefCell::new(cx.to_async());
                    move |key| {
                        handle
                            .update(&mut *context.borrow_mut(), |_, window, cx| {
                                window.dispatch_keystroke(key, cx)
                            })
                            .unwrap_or(false)
                    }
                };
                #[cfg(target_os = "linux")]
                let host = agent_interface_webview_host::XlibWindow::new(window)
                    .map_err(|error| (self.page_generation, error.to_string()))?;
                #[cfg(target_os = "linux")]
                let parent = &host;
                #[cfg(target_os = "macos")]
                let parent = window;
                self.page_generation = self.page_generation.wrapping_add(1);
                let generation = self.page_generation;
                let builder = WebViewBuilder::new();
                #[cfg(target_os = "macos")]
                let builder = builder
                    .with_webview_configuration(
                        agent_interface_webview_host::artifact_configuration()
                            .map_err(|error| (generation, error))?,
                    )
                    .with_on_web_content_process_terminate_handler({
                        let on_error = self.failure_handler(cx);
                        move || on_error(web_process_terminated_message())
                    });
                let builder = builder
                    .with_bounds(rect).with_focused(false).with_incognito(true)
                    .with_background_color(background())
                    .with_custom_protocol("artifact".into(), move |_, request| {
                        let valid = request.uri().host() == Some("document") && request.uri().path() == "/index.html";
                        wry::http::Response::builder().status(if valid { 200 } else { 404 })
                            .header("Content-Type", "text/html; charset=utf-8")
                            .header("Content-Security-Policy", policy)
                            .body(if valid { body.take_or_build() } else { Vec::new() }.into()).expect("static response headers")
                    })
                    .with_devtools(false).with_clipboard(false)
                    .with_navigation_handler(|url| url == "artifact://document/index.html" || url.starts_with("artifact://document/index.html#"))
                    .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
                    .with_permission_handler(|_| wry::PermissionResponse::Deny)
                    .with_download_started_handler(|_, _| false)
                    // The only bridge is a focus notification, never a command channel.
                    .with_initialization_script("document.addEventListener('pointerdown',()=>window.ipc.postMessage('focus'),true);")
                    // A parked page's late notice must not take focus. On Linux
                    // the press itself set `focused`, and a notice counts only
                    // while that stands: one may come once the keyboard went
                    // elsewhere, or without a press.
                    .with_ipc_handler({ let parked = self.parked.clone(); let focused = self.focused.clone(); move |request| { if request.body() == "focus" && !parked.get() { #[cfg(target_os = "macos")] focused.set(true); if focused.get() { on_notice(Notice::Focus); } } } })
                    .with_on_page_load_handler(move |event, _| { if matches!(event, wry::PageLoadEvent::Finished) { on_loaded(Notice::Loaded(generation)); } });
                #[cfg(target_os = "linux")]
                let builder = builder.with_initialization_script(DIALOG_KEEPS_ESCAPE);
                let builder = if let Some(script) = figure_script {
                    builder.with_initialization_script(script)
                } else {
                    builder
                };
                let view = builder
                    .with_initialization_script(&**theme)
                    .build_as_child(parent)
                    .map_err(|error| (generation, error.to_string()))?;
                #[cfg(target_os = "linux")]
                configure_linux(&view, on_key, self.failure_handler(cx))
                    .map_err(|error| (generation, error))?;
                #[cfg(target_os = "linux")]
                on_unused_escape(&view, {
                    let handle = window.window_handle();
                    let context = cx.to_async();
                    let parked = self.parked.clone();
                    move || {
                        let parked = parked.clone();
                        // The app may close this view, so only after WebKit's
                        // own call; a late key must not act on another tab.
                        context
                            .spawn(async move |cx| {
                                if !parked.get() {
                                    let escape = gpui::Keystroke {
                                        key: "escape".into(),
                                        ..Default::default()
                                    };
                                    let _ = handle.update(cx, |_, window, cx| {
                                        window.dispatch_keystroke(escape, cx)
                                    });
                                }
                            })
                            .detach();
                    }
                });
                #[cfg(target_os = "macos")]
                {
                    use wry::WebViewExtMacOS;
                    view.webview().refuse_drops();
                }
                // Load authored code only after native networking/file permissions
                // have been restricted, on both platforms.
                view.load_url("artifact://document/index.html")
                    .map_err(|error| (generation, error.to_string()))?;
                let zoom = page_zoom(window, &view);
                view.zoom(f64::from(zoom))
                    .map_err(|error| (generation, error.to_string()))?;
                self.zoom = zoom;
                let view = std::rc::Rc::new(NativeView::new(view, self.parked.clone()));
                #[cfg(target_os = "linux")]
                give_keys_once_pressed(&view, self.focused.clone(), window.window_handle());
                self.view = Some(view);
                created = true;
            }
            #[cfg(target_os = "macos")]
            if let Some(view) = &self.view {
                let rounded = (corners, radius * coordinate_scale);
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
            self.bounds = Some(bounds);
            self.scale = coordinate_scale;
            self.theme = Some(theme.clone());
            self.apply_hole();
            let now_shown = self.has_live_view();
            self.was_shown = now_shown;
            Ok(
                (figure_script.is_some() && !created && !was_shown && now_shown)
                    .then_some(self.page_generation),
            )
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            let _ = (
                bounds,
                window,
                page,
                policy,
                figure_script,
                theme,
                on_notice,
            );
            Err((
                self.page_generation,
                "HTML rendering is unavailable on this platform.".into(),
            ))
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

/// What [`page_hole`] cuts out of `page` for what lies `over` it and for the
/// `tip` shown in the window: the one rectangle spanning both. One of them
/// beside the page widens no cut.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn hole_with_tip(
    page: Bounds<Pixels>,
    over: Option<Bounds<Pixels>>,
    tip: Option<Bounds<Pixels>>,
) -> Option<(gpui::Size<Pixels>, Bounds<Pixels>)> {
    let over = (over.into_iter().chain(tip))
        .filter(|over| page_hole(page, *over).is_some())
        .reduce(|a, b| a.union(&b))?;
    page_hole(page, over)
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

/// The web surface starts with the same reading background as native readers.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn background() -> wry::RGBA {
    let color = crate::desktop::design::colors().surface;
    (
        (color.r * 255.).round() as u8,
        (color.g * 255.).round() as u8,
        (color.b * 255.).round() as u8,
        255,
    )
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn web_process_terminated_message() -> String {
    #[cfg(target_os = "linux")]
    {
        "The document renderer stopped. Reopen the document to try again; if this repeats, check Linux sandbox support in the installation guide.".into()
    }
    #[cfg(target_os = "macos")]
    {
        "The document renderer stopped. Reopen the document to try again.".into()
    }
}

/// GTK shares the main thread with GPUI, but never owns the application loop.
#[cfg(target_os = "linux")]
pub(in crate::desktop) fn initialize_linux() -> Result<(), String> {
    gtk::gdk::set_allowed_backends("x11");
    gtk::init().map_err(|error| {
        format!("the workspace browser requires a graphical desktop (X11 or XWayland): {error}")
    })?;
    // A sandbox failure must not take away native terminals or other views.
    SANDBOX_ERROR.with(|error| *error.borrow_mut() = probe_linux_sandbox().err());
    Ok(())
}

#[cfg(target_os = "linux")]
pub(in crate::desktop) fn pump_linux(cx: &mut gpui::App) {
    let executor = cx.background_executor().clone();
    cx.spawn(async move |_| {
        loop {
            let delay = LIVE_VIEWS.with(|count| if count.get() == 0 { 250 } else { 16 });
            executor
                .timer(std::time::Duration::from_millis(delay))
                .await;
            // Bound each dispatch so a busy page cannot starve GPUI. Dispatch
            // outside App::update: focus notifications may update a GPUI entity.
            let _trap = LinuxXErrorTrap::new("document_dispatch_x_error");
            let started = std::time::Instant::now();
            for _ in 0..64 {
                if !gtk::events_pending()
                    || started.elapsed() >= std::time::Duration::from_millis(2)
                {
                    break;
                }
                gtk::main_iteration_do(false);
            }
        }
    })
    .detach();
}

#[cfg(target_os = "linux")]
fn configure_linux(
    view: &wry::WebView,
    on_key: impl Fn(gpui::Keystroke) -> bool + 'static,
    on_error: impl Fn(String) + 'static,
) -> Result<(), String> {
    use gtk::prelude::WidgetExt;
    use webkit2gtk::{FileChooserRequestExt, SettingsExt, WebContextExt, WebViewExt};
    use wry::WebViewExtUnix;
    let native = view.webview();
    let on_error = std::rc::Rc::new(on_error);
    let failed_load = on_error.clone();
    native.connect_load_failed(move |_, _, uri, _| {
        if uri == "artifact://document/index.html" {
            failed_load(
                "The document renderer could not load this page. Reopen the document to try again."
                    .into(),
            );
        }
        true
    });
    native.connect_web_process_terminated(move |_, _| {
        on_error(web_process_terminated_message());
    });
    let context = native.context().ok_or("WebKitGTK context is unavailable")?;
    // The pinned Wry context enables this before constructing any WebView.
    if !context.is_sandbox_enabled() {
        return Err("WebKitGTK could not enable the document process sandbox".into());
    }
    let settings = WebViewExt::settings(&native).ok_or("WebKitGTK settings are unavailable")?;
    // CSP does not cover WebRTC sockets. Disable them natively, before load_url.
    settings.set_enable_webrtc(false);
    if settings.enables_webrtc() {
        return Err("WebKitGTK could not disable document peer connections".into());
    }
    settings.set_enable_fullscreen(false);
    settings.set_enable_dns_prefetching(false);
    settings.set_enable_hyperlink_auditing(false);
    settings.set_allow_file_access_from_file_urls(false);
    settings.set_allow_universal_access_from_file_urls(false);
    settings.set_javascript_can_access_clipboard(false);
    settings.set_javascript_can_open_windows_automatically(false);
    // Native key events may invoke configured app shortcuts. This is separate
    // from the page IPC, which accepts focus notifications only. Ordinary page
    // typing, text selection and copy/paste stay with WebKit.
    native.connect_key_press_event(move |_, event| {
        let Some(key) = linux_shortcut(event) else {
            return gtk::glib::Propagation::Proceed;
        };
        if on_key(key) {
            gtk::glib::Propagation::Stop
        } else {
            gtk::glib::Propagation::Proceed
        }
    });
    native.connect_run_file_chooser(|_, request| {
        request.cancel();
        true
    });
    // WebKit's software path works in Xvfb and WSL without a GPU. The main
    // application's native terminal renderer retains its existing GPU policy.
    if std::env::var_os("LIBGL_ALWAYS_SOFTWARE").is_some_and(|value| value == "1") {
        settings.set_hardware_acceleration_policy(webkit2gtk::HardwareAccelerationPolicy::Never);
    }
    show_what_is_drawn(&native);
    Ok(())
}

/// Flush what WebKit has drawn when the view has a window of X's own. Without
/// acceleration cairo keeps the picture in X's shared memory until a flush, and GDK
/// flushes for a toplevel alone. GTK's X input method makes the view's window one of
/// X's: letters typed into the page then stayed unseen until its size changed, as they
/// do in a plain GTK window with WebKitGTK. It does so at a press, so each draw asks.
#[cfg(target_os = "linux")]
fn show_what_is_drawn(native: &webkit2gtk::WebView) {
    use gtk::prelude::{ObjectExt, ToValue, WidgetExt};
    // After WebKit's own handler. GDK gives a draw in such a window no surface in
    // between: the context's target is the one that cairo keeps the picture for.
    native.connect_local("draw", true, |values| {
        if let [view, context] = values
            && let Ok(view) = view.get::<gtk::Widget>()
            && view.window().is_some_and(|own| own.has_native())
            && let Ok(context) = context.get::<gtk::cairo::Context>()
        {
            context.target().flush();
        }
        Some(false.to_value())
    });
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
fn take_keys(view: &NativeView) {
    use wry::WebViewExtUnix;
    give_keys(&view.webview(), false);
}

/// Leave the keys to the app until the page in `view` is pressed. The press
/// itself counts, not the page's notice of it: a busy page sends that late.
/// `focused` is set with it, so a page hidden in between gives them back. The
/// page pressed before loses both here, since GPUI does not hear this press. X's
/// focus is not touched: the press has just brought it to this page.
#[cfg(target_os = "linux")]
fn give_keys_once_pressed(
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

/// Whether the page in `view` has X's focus. X is asked, not GTK: that counts the
/// focus as gone while a window manager holds a key grab, as for Alt+F4, though X
/// leaves it at the page.
#[cfg(target_os = "linux")]
fn has_focus(view: &NativeView) -> bool {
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

/// Runs at a page's start, before any listener of its own. WebKit closes an
/// open dialog or popover on Escape but calls the key unused, so
/// `on_unused_escape` would hear it too. WebKit sends a keypress next, and one
/// prevented makes the key used. A page can only keep its Escape with this, as
/// it can by preventing the key; it tells the app nothing.
#[cfg(target_os = "linux")]
const DIALOG_KEEPS_ESCAPE: &str = "{
  let closes = false;
  addEventListener('keydown', (event) => {
    closes = event.key === 'Escape' && (document.querySelector('dialog:modal') !== null
      || [...document.querySelectorAll(':popover-open')].some((open) => open.popover !== 'manual'));
  }, true);
  addEventListener('keypress', (event) => {
    if (closes && event.key === 'Escape') event.preventDefault();
  }, true);
}";

/// Call `on_escape` for each plain Escape the page in `view` leaves unused: a
/// pressed page has the keyboard, and with it the key that leads back out of
/// it. An Escape that ended a word of an input method is not one of them. WebKit
/// passes one its page did not use to the view's parent, inside a call of its
/// own: `on_escape` must not drop the view.
#[cfg(target_os = "linux")]
fn on_unused_escape(view: &wry::WebView, on_escape: impl Fn() + 'static) {
    use gtk::gdk::{ModifierType as M, keys::constants::Escape};
    use gtk::prelude::WidgetExt;
    use webkit2gtk::{InputMethodContextExt, WebViewExt};
    use wry::WebViewExtUnix;
    let view = view.webview();
    let Some(parent) = view.parent() else {
        return;
    };
    // An input method writes the word and then hands on the Escape that ended it, so text
    // no older than an Escape means that this one ended a word. At worst one Escape too
    // many stays with the page, as each text keeps only one. Noted is text outside of any
    // event, as over D-Bus, and an Escape's own. A letter's belongs to its own key: noted,
    // it would keep an ordinary Escape typed before it into a page that is slow to answer.
    let written = std::rc::Rc::new(std::cell::Cell::new(None::<u32>));
    if let Some(input) = view.input_method_context() {
        let written = written.clone();
        input.connect_committed(move |_, _| {
            let at = match gtk::current_event_time() {
                // The clock of X's own times: milliseconds, and wrapping as they do.
                0 => (gtk::glib::monotonic_time() / 1000) as u32,
                at if gtk::current_event().and_then(|event| event.keyval()) == Some(*Escape) => at,
                _ => return,
            };
            written.set(Some(at));
        });
    }
    parent.connect_key_press_event(move |_, event| {
        let modifiers =
            M::SHIFT_MASK | M::CONTROL_MASK | M::MOD1_MASK | M::SUPER_MASK | M::META_MASK;
        if event.keyval() != Escape || event.state().intersects(modifiers) {
            return gtk::glib::Propagation::Proceed;
        }
        let ended_a_word = written
            .take()
            .is_some_and(|at| at.wrapping_sub(event.time()) as i32 >= 0);
        if !ended_a_word {
            on_escape();
        }
        gtk::glib::Propagation::Stop
    });
}

/// The top of `page`, a snapshot of a view `shown` units wide, as a PNG at
/// most `width` pixels wide and `ratio` times as high.
#[cfg(target_os = "linux")]
fn linux_png(page: &gtk::cairo::Surface, shown: i32, width: i32, ratio: f64) -> Option<Vec<u8>> {
    use gtk::cairo::{Context, Filter, Format, ImageSurface};
    // The snapshot's own width in the units it is drawn in, when it says:
    // on a dense screen its pixels may or may not be scaled to the view's.
    let shown = ImageSurface::try_from(page.clone())
        .ok()
        .map(|image| (f64::from(image.width()) / page.device_scale().0).round() as i32)
        .unwrap_or(shown);
    if shown < 1 {
        return None;
    }
    let width = width.min(shown).max(1);
    let height = ((f64::from(width) * ratio).round() as i32).max(1);
    let mut top = ImageSurface::create(Format::Rgb24, width, height).ok()?;
    {
        let context = Context::new(&top).ok()?;
        // A page shorter than the picture leaves the reading ground under it.
        let (red, green, blue, _) = background();
        context.set_source_rgb(
            f64::from(red) / 255.,
            f64::from(green) / 255.,
            f64::from(blue) / 255.,
        );
        context.paint().ok()?;
        let scale = f64::from(width) / f64::from(shown);
        context.scale(scale, scale);
        context.set_source_surface(page, 0., 0.).ok()?;
        context.source().set_filter(Filter::Good);
        context.paint().ok()?;
    }
    top.flush();
    let stride = usize::try_from(top.stride()).ok()?;
    let (width, height) = (width as usize, height as usize);
    let mut pixels = Vec::with_capacity(width * height * 3);
    {
        let data = top.data().ok()?;
        for row in data.chunks(stride).take(height) {
            for pixel in row[..width * 4].as_chunks::<4>().0 {
                // Cairo keeps each pixel as one native-endian 0x00RRGGBB.
                let [_, red, green, blue] = u32::from_ne_bytes(*pixel).to_be_bytes();
                pixels.extend_from_slice(&[red, green, blue]);
            }
        }
    }
    let image = image::RgbImage::from_raw(width as u32, height as u32, pixels)?;
    let mut png = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(png)
}

#[cfg(target_os = "linux")]
fn linux_shortcut(event: &gtk::gdk::EventKey) -> Option<gpui::Keystroke> {
    use gtk::gdk::{Keymap, ModifierType as M, keys::Key};
    let state = event.state();
    let keyval = gtk::gdk::Display::default()
        .and_then(|display| Keymap::for_display(&display))
        .and_then(|map| {
            map.translate_keyboard_state(
                event.hardware_keycode().into(),
                state & !M::SHIFT_MASK,
                event.group().into(),
            )
        })
        .map_or(event.keyval(), |(key, ..)| Key::from(key));
    let key = match keyval.name()?.as_str() {
        "Return" | "KP_Enter" => "enter".into(),
        "Tab" | "ISO_Left_Tab" => "tab".into(),
        "Escape" => "escape".into(),
        "Left" | "KP_Left" => "left".into(),
        "Right" | "KP_Right" => "right".into(),
        "Up" | "KP_Up" => "up".into(),
        "Down" | "KP_Down" => "down".into(),
        "Page_Up" | "Prior" | "KP_Page_Up" | "KP_Prior" => "pageup".into(),
        "Page_Down" | "Next" | "KP_Page_Down" | "KP_Next" => "pagedown".into(),
        "Home" | "KP_Home" => "home".into(),
        "End" | "KP_End" => "end".into(),
        "BackSpace" => "backspace".into(),
        "Delete" | "KP_Delete" => "delete".into(),
        "Insert" | "KP_Insert" => "insert".into(),
        "space" | "KP_Space" => "space".into(),
        name if name.strip_prefix('F').is_some_and(|number| {
            number
                .parse::<u8>()
                .is_ok_and(|number| (1..=35).contains(&number))
        }) =>
        {
            name.to_ascii_lowercase()
        }
        _ => keyval.to_unicode()?.to_lowercase().to_string(),
    };
    let key = gpui::Keystroke {
        modifiers: gpui::Modifiers {
            control: state.contains(M::CONTROL_MASK),
            alt: state.contains(M::MOD1_MASK),
            shift: state.contains(M::SHIFT_MASK),
            platform: state.intersects(M::SUPER_MASK | M::META_MASK),
            ..Default::default()
        },
        key,
        key_char: None,
    };
    let fixed = ["cmd-q", "cmd-n", "cmd-o", "cmd-,"].iter().any(|chord| {
        gpui::Keystroke::parse(crate::desktop::shortcuts::platform_key(chord))
            .is_ok_and(|binding| binding.key == key.key && binding.modifiers == key.modifiers)
    });
    (fixed
        || crate::desktop::shortcuts::numbered(&key).is_some()
        || crate::desktop::shortcuts::command_for(&key).is_some())
    .then_some(key)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn page_zoom(window: &Window, view: &wry::WebView) -> f32 {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::WidgetExt;
        use wry::WebViewExtUnix;
        let webview = view.webview();
        // WebKitGTK draws at the widget's scale times the screen's text
        // resolution over 96 dpi: with `Xft.dpi` and no `GDK_SCALE`, as on
        // i3, it already doubles a page on a 2x screen.
        let text = webview
            .screen()
            .map(|screen| screen.resolution())
            .filter(|dpi| *dpi > 0.)
            .map_or(1., |dpi| dpi / 96.) as f32;
        window.scale_factor() / (webview.scale_factor().max(1) as f32 * text)
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (window, view);
        crate::desktop::zoom::factor()
    }
}

/// WebKitGTK can abort the host when bubblewrap cannot create its namespaces.
/// Probe once, before any web view, with a short deadline and no host writes.
#[cfg(target_os = "linux")]
fn probe_linux_sandbox() -> Result<(), String> {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    if std::env::var_os("WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS")
        .is_some_and(|value| value == "1")
    {
        return Err("Documents require the WebKit sandbox. Remove WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS from the launch environment and reopen the app.".into());
    }
    let unavailable = || {
        "The document sandbox could not start. Run the installer to configure Linux sandbox support, then reopen the app. Containers must allow nested user namespaces.".to_owned()
    };
    let mut child = Command::new("/usr/bin/bwrap")
        .args([
            "--ro-bind",
            "/",
            "/",
            "--proc",
            "/proc",
            "--dev",
            "/dev",
            "--unshare-all",
            "--",
            "/bin/true",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| unavailable())?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    Ok(())
                } else {
                    Err(unavailable())
                };
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(unavailable());
            }
        }
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;
    use gpui::{Context, IntoElement, Render, div};

    struct TestView;
    impl Render for TestView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[gpui::test]
    fn termination_failure_surfaces_on_paint_clears_and_isolates_stale_callbacks(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = cx.add_window(|_, _| TestView);
        let mut surface = Surface::default();
        let bounds = Bounds::new(
            gpui::point(gpui::px(0.), gpui::px(0.)),
            gpui::size(gpui::px(0.), gpui::px(0.)),
        );
        let page = Page::from_memory(std::sync::Arc::new("<p>doc</p>".to_owned()));
        let policy = content_policy(false);
        let theme: std::rc::Rc<str> = std::rc::Rc::from("");

        let first_handler = window
            .update(cx, |_, window, cx| {
                assert_eq!(
                    surface
                        .paint(bounds, window, cx, &page, policy, None, &theme, |_| {})
                        .unwrap(),
                    None
                );
                surface.failure_handler(cx)
            })
            .unwrap();

        let expected = web_process_terminated_message();
        first_handler(expected.clone());
        cx.run_until_parked();

        window
            .update(cx, |_, window, cx| {
                let (failed_gen, error) = surface
                    .paint(bounds, window, cx, &page, policy, None, &theme, |_| {})
                    .unwrap_err();
                assert_eq!(failed_gen, surface.page_generation());
                assert_eq!(error, expected);
                #[cfg(target_os = "macos")]
                assert!(!error.contains("Linux"));
                #[cfg(target_os = "linux")]
                assert!(error.contains("Linux sandbox support"));

                // Clearing advances page_generation, resets the failure slot for
                // a reopened view, and isolates late callbacks from the prior view.
                let before_gen = surface.page_generation();
                assert!(!surface.has_live_view());
                assert!(surface.eval_figure_with_callback(before_gen, "0").is_none());
                surface.clear();
                assert_ne!(surface.page_generation(), before_gen);
                first_handler("stale callback".into());
                assert_eq!(
                    surface
                        .paint(bounds, window, cx, &page, policy, None, &theme, |_| {})
                        .unwrap(),
                    None
                );

                let second_handler = surface.failure_handler(cx);
                second_handler(expected.clone());
                let (second_gen, second_error) = surface
                    .paint(bounds, window, cx, &page, policy, None, &theme, |_| {})
                    .unwrap_err();
                assert_eq!(second_gen, surface.page_generation());
                assert_eq!(second_error, expected);
            })
            .unwrap();
        cx.run_until_parked();
    }

    #[test]
    fn page_takes_prebuilt_bytes_once_and_rebuilds_staged_and_memory_bodies_in_order() {
        use agent_interface_roster::views::{StagedAsset, StagedDocument};
        use std::io::Write;

        // Memory body with text patch.
        let mem_source = Arc::new(PageSource::new(
            DocumentBody::Memory(Arc::new("<pre>1</pre>".into())),
            vec![Patch::Text {
                range: 4..4,
                text: r#" data-m="0""#.into(),
            }],
        ));
        let mem_bytes = mem_source.render_bytes().unwrap();
        assert_eq!(mem_bytes, br#"<pre data-m="0">1</pre>"#);
        let mem_page = Page::new(mem_source, mem_bytes.clone());
        assert_eq!(mem_page.take_or_build(), mem_bytes);
        // Simulated page-initiated reload rebuilds identical bytes from source.
        assert_eq!(mem_page.take_or_build(), mem_bytes);

        // Staged file body with both an asset replacement and a figure marker patch.
        let dir = tempfile::tempdir().unwrap();
        let html = b"<img src='{{asset:a.png}}'><pre>ok</pre>";
        let asset_raw = b"PNGDATA!";
        let mut file = tempfile::tempfile_in(dir.path()).unwrap();
        file.write_all(html).unwrap();
        file.write_all(asset_raw).unwrap();
        let staged = StagedDocument::from_file(
            file,
            html.len() as u64,
            vec![StagedAsset {
                name: "a.png".into(),
                offset: html.len() as u64,
                len: asset_raw.len() as u64,
            }],
            Vec::new(),
            &|| true,
        )
        .unwrap();
        let asset_ref = staged.asset_refs()[0].clone();
        let pre_gt = html.windows(5).position(|w| w == b"<pre>").unwrap() + 4;
        assert_eq!(html[pre_gt], b'>');
        let staged_source = Arc::new(PageSource::new(
            DocumentBody::Staged(Arc::new(staged)),
            vec![
                Patch::Text {
                    range: (pre_gt as u64)..(pre_gt as u64),
                    text: r#" data-f="0""#.into(),
                },
                Patch::Asset {
                    range: asset_ref.range,
                    asset_index: asset_ref.asset_index,
                    media_type: asset_ref.media_type,
                },
            ],
        ));
        let built = staged_source.render_bytes().unwrap();
        use base64::Engine as _;
        let expected = format!(
            r#"<img src='data:image/png;base64,{}'><pre data-f="0">ok</pre>"#,
            base64::engine::general_purpose::STANDARD.encode(asset_raw)
        );
        assert_eq!(String::from_utf8(built.clone()).unwrap(), expected);

        let page = Page::new(staged_source, built.clone());
        assert_eq!(page.take_or_build(), built);
        assert_eq!(page.take_or_build(), built);
        // Saved as a file: the asset written in, the figure marker left out.
        let file = format!(
            r#"<img src='data:image/png;base64,{}'><pre>ok</pre>"#,
            base64::engine::general_purpose::STANDARD.encode(asset_raw)
        );
        assert_eq!(String::from_utf8(page.file_bytes().unwrap()).unwrap(), file);

        // Out-of-order / overlapping and out-of-range patches fail cleanly instead of skipping.
        let bad_overlap = PageSource::new(
            DocumentBody::Memory(Arc::new("abcdef".into())),
            vec![
                Patch::Text {
                    range: 1..4,
                    text: "X".into(),
                },
                Patch::Text {
                    range: 2..5,
                    text: "Y".into(),
                },
            ],
        );
        assert!(bad_overlap.render_bytes().is_err());
        let bad_oob = PageSource::new(
            DocumentBody::Memory(Arc::new("abc".into())),
            vec![Patch::Text {
                range: 0..10,
                text: "X".into(),
            }],
        );
        assert!(bad_oob.render_bytes().is_err());
    }

    #[test]
    fn cut_bounds_unites_over_and_menu_into_one_rectangle() {
        use gpui::{point, px, size};

        let mut surface = Surface::default();
        assert_eq!(surface.cut_bounds(), None);
        let over = Bounds::new(point(px(10.), px(20.)), size(px(100.), px(80.)));
        let menu = Bounds::new(point(px(200.), px(40.)), size(px(120.), px(160.)));
        surface.over = Some(over);
        assert_eq!(surface.cut_bounds(), Some(over));
        surface.set_menu(Some(menu));
        assert_eq!(surface.cut_bounds(), Some(over.union(&menu)));
        surface.set_menu(None);
        assert_eq!(surface.cut_bounds(), Some(over));
        surface.over = None;
        assert_eq!(surface.cut_bounds(), None);
    }

    #[test]
    fn a_tip_is_cut_out_of_the_page_it_reaches_and_of_no_other() {
        use gpui::{point, px, size};

        let hole = |x, y, w, h| {
            let hole = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
            Some((size(px(600.), px(800.)), hole))
        };
        let page = Bounds::new(point(px(700.), px(60.)), size(px(600.), px(800.)));
        let menu = Bounds::new(point(px(1200.), px(60.)), size(px(80.), px(100.)));
        // From a pane's header at the left, over the page's top left corner.
        let reaching = Bounds::new(point(px(660.), px(40.)), size(px(240.), px(70.)));
        let beside = Bounds::new(point(px(100.), px(400.)), size(px(240.), px(70.)));
        assert_eq!(hole_with_tip(page, None, None), None);
        assert_eq!(
            hole_with_tip(page, None, Some(reaching)),
            hole(0., 0., 200., 50.)
        );
        assert_eq!(hole_with_tip(page, None, Some(beside)), None);
        assert_eq!(
            hole_with_tip(page, Some(menu), Some(beside)),
            hole(500., 0., 80., 100.)
        );
        assert_eq!(
            hole_with_tip(page, Some(menu), Some(reaching)),
            hole(0., 0., 580., 100.)
        );
        // Every page is told of a quick view, also of one over another pane.
        assert_eq!(
            hole_with_tip(page, Some(beside), Some(reaching)),
            hole(0., 0., 200., 50.)
        );
    }

    #[test]
    fn page_hole_reaches_rounded_edges_and_keeps_inner_menu_fraction() {
        use gpui::{point, px, size};

        let page = Bounds::new(point(px(1.25), px(56.25)), size(px(517.5), px(841.25)));
        let rounded_size = size(px(518.), px(841.));
        assert_eq!(
            page_hole(page, page),
            Some((
                rounded_size,
                Bounds::new(point(px(0.), px(0.)), rounded_size)
            ))
        );

        let menu = Bounds::new(point(px(100.25), px(80.5)), size(px(180.75), px(220.25)));
        assert_eq!(
            page_hole(page, menu),
            Some((
                rounded_size,
                Bounds::new(point(px(99.25), px(24.5)), size(px(180.75), px(220.25))),
            ))
        );
    }
}
