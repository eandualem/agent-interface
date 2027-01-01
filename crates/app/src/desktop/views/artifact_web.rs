//! The system-webview boundary. No terminal, layout, storage or Core access.

use std::{
    io,
    ops::Range,
    sync::{Arc, Mutex},
};

use agent_interface_roster::views::DocumentBody;
use gpui::{Bounds, Pixels, Window};

#[cfg(any(target_os = "macos", target_os = "linux"))]
use super::web_placing::Place;
use super::web_placing::Placing;
#[cfg(target_os = "linux")]
use super::web_placing::{LinuxXErrorTrap, dispatch};
#[cfg(target_os = "linux")]
pub(in crate::desktop) use super::web_placing::{dispatch::window_shown, window_of_focused_page};
pub(in crate::desktop) use super::web_placing::{forget_cards, note_card};
#[cfg(target_os = "linux")]
use crate::desktop::held;
use crate::view::find::Step;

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
}

/// What a page tells its pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Notice {
    /// It was pressed, so it has the keyboard.
    Focus,
    /// WebView `generation` finished loading its page.
    Loaded(u64),
    /// The reader's observer saw a figure enter the prefetch margin.
    Figures(u64),
    /// WebView `generation` asks for a video with this word, which authored
    /// code may have said.
    Open(u64, String),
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
    on_notice: impl Fn(Notice, gpui::AnyWindowHandle, &gpui::WeakEntity<V>, &mut gpui::AsyncApp)
    + 'static,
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
            let handle = window.window_handle();
            let overlay = match (menu.take(), chat.take()) {
                (Some(menu), Some(chat)) => Some(menu.union(&chat)),
                (menu, chat) => menu.or(chat),
            };
            surface.borrow_mut().placing.set_menu(overlay);
            let painted = surface.borrow_mut().paint(
                bounds,
                window,
                cx,
                &page,
                policy,
                figure_script.as_deref(),
                &theme,
                move |notice| on_notice(notice, handle, &focus_entity, &mut async_cx.borrow_mut()),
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
    /// The scripts asked of the page, each with its answer to give: a test's page
    /// has no view.
    #[cfg(test)]
    #[allow(clippy::type_complexity)]
    pub figure_calls:
        Option<std::cell::RefCell<Vec<(String, futures::channel::oneshot::Sender<String>)>>>,
    /// Its view and where that stands.
    pub placing: Placing,
    /// The page zoom, including any difference between GPUI and GTK display scale.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    zoom: f32,
    /// The theme script the page last ran.
    theme: Option<std::rc::Rc<str>>,
    /// The content policy its page is served with, once one is painted.
    policy: Option<&'static str>,
    /// Monotonic counter incremented on every WebView creation and `clear()`,
    /// isolating lazy figure polls, results, and card pictures across rebuilds.
    page_generation: u64,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    failure: std::rc::Rc<std::cell::RefCell<Option<String>>>,
}

impl Surface {
    pub fn figures_live(&self) -> bool {
        #[cfg(test)]
        if self.figure_calls.is_some() {
            return self.placing.shown();
        }
        self.placing.has_live_view()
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
            if !self.figures_live() || self.page_generation != expected_generation {
                return None;
            }
            #[cfg(test)]
            if let Some(calls) = &self.figure_calls {
                let (send, receive) = futures::channel::oneshot::channel();
                calls.borrow_mut().push((script.to_owned(), send));
                return Some(receive);
            }
            let view = self.placing.view()?;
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

    /// Have the page show a place where `text` stands, selected, and answer whether
    /// there is one. Nothing is asked of a page that is not shown.
    pub fn find(
        &self,
        text: &str,
        step: Step,
    ) -> Option<futures::channel::oneshot::Receiver<String>> {
        let (back, here) = (step == Step::Above, step == Step::Here);
        let text = crate::code_figures::js_string(text);
        self.eval_figure_with_callback(
            self.page_generation,
            &format!("window.{FIND_NAME}({text},{back},{here})"),
        )
    }

    /// Scroll the page to its heading `index`, counted among its `h1` to
    /// `h6` in order, by a script of the reader's own: the page is told one
    /// number and tells nothing back.
    pub fn show_heading(&self, index: usize) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if let Some(view) = self.placing.view() {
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
        if !self.placing.shown() || self.placing.focused().get() {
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
        if let Some(view) = self.placing.view() {
            let _trap = LinuxXErrorTrap::new("document_update_x_error");
            // The body's overflow is the page's while the root has none.
            let _ = view.evaluate_script(&format!(
                "(function(){{var body=document.body,flow=getComputedStyle(document.documentElement).overflowY;if(flow==='visible'&&body)flow=getComputedStyle(body).overflowY;if(flow==='hidden'||flow==='clip')return;var line=40,page=Math.max(innerHeight*0.8,innerHeight-line),all=1e7;scrollBy({{top:{by},behavior:'instant'}});}})()"
            ));
        }
        true
    }

    /// The content policy its page is served with, once one is painted.
    #[cfg(test)]
    pub fn policy(&self) -> Option<&'static str> {
        self.policy
    }

    /// Hide the page, keeping it with its scroll, and pause the videos and sounds
    /// in it: put away, they would be heard with no controls anywhere. The
    /// page's own code can still start them again.
    pub fn park(&mut self) {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if !self.placing.away()
            && !self.placing.parked().get()
            && let Some(view) = self.placing.view()
        {
            const PAUSE: &str =
                "document.querySelectorAll('video, audio').forEach((media) => media.pause())";
            if let Err(error) = view.evaluate_script(PAUSE) {
                tracing::warn!(event = "document_pause_failed", %error);
            }
        }
        self.placing.park();
    }

    pub fn clear(&mut self) {
        self.page_generation = self.page_generation.wrapping_add(1);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            self.failure = Default::default();
        }
        self.placing.clear();
        self.theme = None;
        self.policy = None;
    }

    /// Whether the page is scrolled from its top, sent when the page
    /// answers: a picture taken then would show a part further down.
    /// Returns `None` while there is no page to ask.
    pub fn scrolled(&self) -> Option<futures::channel::oneshot::Receiver<bool>> {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let view = self.placing.view()?;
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
            if !self.placing.shown() {
                return None;
            }
            let view = self.placing.view()?;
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
        if let Some(view) = self.placing.view() {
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
        #[cfg(test)]
        if self.figure_calls.is_some() {
            return Ok(None);
        }
        // A page keeps the policy it was served with: for another, it is
        // made again.
        if self.policy != Some(policy) {
            if self.policy.is_some() {
                self.clear();
            }
            self.policy = Some(policy);
        }
        #[cfg(target_os = "linux")]
        if let Some(error) = linux_sandbox_error() {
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
            use wry::WebViewBuilder;
            #[cfg(target_os = "macos")]
            use wry::{WebViewBuilderExtDarwin, WebViewBuilderExtMacos};
            let place = Place::new(bounds, window);
            let was_shown = self.placing.was_shown();
            let mut created = false;
            if let Some(view) = self.placing.view() {
                let zoom = page_zoom(window, view);
                // Popping a trap can wait on the X server, so a frame that
                // changes nothing here sets none.
                #[cfg(target_os = "linux")]
                let _trap = (self.placing.changes(&place)
                    || self.zoom != zoom
                    || self.theme.as_ref() != Some(theme))
                .then(|| LinuxXErrorTrap::new("document_update_x_error"));
                self.placing
                    .move_to(&place)
                    .map_err(|error| (self.page_generation, error))?;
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
                self.placing
                    .unpark(&place)
                    .map_err(|error| (self.page_generation, error))?;
            } else if self.placing.wants_view(&place) {
                let body = page.clone();
                let on_notice = std::rc::Rc::new(on_notice);
                let on_loaded = on_notice.clone();
                #[cfg(target_os = "linux")]
                let on_key = linux_dispatch(window, cx);
                #[cfg(target_os = "linux")]
                let host = agent_interface_webview_host::XlibWindow::new(window)
                    .map_err(|error| (self.page_generation, error.to_string()))?;
                #[cfg(target_os = "linux")]
                let parent = &host;
                #[cfg(target_os = "macos")]
                let parent = window;
                self.page_generation = self.page_generation.wrapping_add(1);
                let generation = self.page_generation;
                // Independent of the poll/apply token, which also goes through
                // the video card's page-accessible IPC wrapper.
                let wake = figure_script.map(|_| format!("near:{}", uuid::Uuid::new_v4().simple()));
                let reader = figure_script
                    .zip(wake.as_ref())
                    .map(|(script, word)| format!(r#"{script}("{word}");"#));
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
                    .with_bounds(place.rect()).with_focused(false).with_incognito(true)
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
                    // Authored code can say two things: that the page was
                    // pressed, and which of its own videos to open. What the second may do is
                    // for `Notice::Open`'s hearer to decide.
                    .with_initialization_script("document.addEventListener('pointerdown',()=>window.ipc.postMessage('focus'),true);")
                    // A parked page's late notice must not take focus. On Linux
                    // the press itself set `focused`, and a notice counts only
                    // while that stands: one may come once the keyboard went
                    // elsewhere, or without a press.
                    .with_ipc_handler({
                        let parked = self.placing.parked();
                        #[cfg(target_os = "linux")]
                        let focused = self.placing.focused();
                        move |request| match request.body().as_str() {
                            _ if parked.get() => {}
                            word if wake.as_deref() == Some(word) => on_notice(Notice::Figures(generation)),
                            #[cfg(target_os = "linux")]
                            "focus" if focused.get() => on_notice(Notice::Focus),
                            #[cfg(target_os = "macos")]
                            "focus" => on_notice(Notice::Focus),
                            word if word.starts_with("open:") && word.len() <= 64 => on_notice(Notice::Open(generation, word.to_owned())),
                            _ => {}
                        }
                    })
                    .with_on_page_load_handler(move |event, _| { if matches!(event, wry::PageLoadEvent::Finished) { on_loaded(Notice::Loaded(generation)); } });
                let builder = builder.with_initialization_script(find_script());
                #[cfg(target_os = "linux")]
                let builder = builder.with_initialization_script(DIALOG_KEEPS_ESCAPE);
                let builder = if let Some(script) = reader {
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
                on_unused_escape(
                    &view,
                    linux_escape(self.placing.parked(), self.placing.focused(), window, cx),
                );
                #[cfg(target_os = "macos")]
                {
                    use wry::WebViewExtMacOS;
                    view.webview().refuse_drops();
                    agent_interface_webview_host::refuse_picture_in_picture(&view.webview());
                }
                // Load authored code only after native networking/file permissions
                // have been restricted, on both platforms.
                view.load_url("artifact://document/index.html")
                    .map_err(|error| (generation, error.to_string()))?;
                let zoom = page_zoom(window, &view);
                view.zoom(f64::from(zoom))
                    .map_err(|error| (generation, error.to_string()))?;
                self.zoom = zoom;
                self.placing.put(view, window);
                created = true;
            }
            self.theme = Some(theme.clone());
            self.placing.settle(&place);
            let now_shown = self.placing.has_live_view();
            Ok((!created && !was_shown && now_shown).then_some(self.page_generation))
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

/// The web surface starts with the same reading background as native readers.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn background() -> wry::RGBA {
    rgba(crate::desktop::design::colors().surface)
}

/// `color`, opaque, as a web view takes it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn rgba(color: gpui::Rgba) -> wry::RGBA {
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
    pump_with(cx, dispatch_linux).detach();
}

#[cfg(target_os = "linux")]
pub(super) fn pump_with(cx: &mut gpui::App, dispatch: impl Fn() + 'static) -> gpui::Task<()> {
    let executor = cx.background_executor().clone();
    cx.spawn(async move |_| {
        loop {
            let resume = dispatch::idle_wait();
            let delay = if resume.is_some() { 250 } else { 16 };
            let timer = executor.timer(std::time::Duration::from_millis(delay));
            if let Some(resume) = resume {
                let _ = futures::future::select(std::pin::pin!(timer), resume).await;
            } else {
                timer.await;
            }
            dispatch();
        }
    })
}

#[cfg(target_os = "linux")]
fn dispatch_linux() {
    // Bound each dispatch so a busy page cannot starve GPUI. Dispatch
    // outside App::update: focus notifications may update a GPUI entity.
    let _trap = LinuxXErrorTrap::new("document_dispatch_x_error");
    let started = std::time::Instant::now();
    for _ in 0..64 {
        if !gtk::events_pending() || started.elapsed() >= std::time::Duration::from_millis(2) {
            break;
        }
        gtk::main_iteration_do(false);
    }
}

/// Why no page can be shown here, when WebKit's sandbox does not work.
#[cfg(target_os = "linux")]
pub(super) fn linux_sandbox_error() -> Option<String> {
    SANDBOX_ERROR.with(|error| error.borrow().clone())
}

/// Gives `window` a key pressed in a page, and tells whether it had a use for it.
#[cfg(target_os = "linux")]
pub(in crate::desktop) fn linux_dispatch(
    window: &Window,
    cx: &gpui::App,
) -> impl Fn(gpui::Keystroke) -> bool + use<> {
    let handle = window.window_handle();
    let context = std::cell::RefCell::new(cx.to_async());
    move |key| key_from_page(handle, key, false, &mut context.borrow_mut())
}

/// Gives `window` each Escape that a page of it has no use for, told whether it is a
/// repeat. A page that is slow to answer hands one on late: it counts only while the page
/// is not `parked` and still `focused`, or it would act on what came after it.
#[cfg(target_os = "linux")]
pub(in crate::desktop) fn linux_escape(
    parked: std::rc::Rc<std::cell::Cell<bool>>,
    focused: std::rc::Rc<std::cell::Cell<bool>>,
    window: &Window,
    cx: &gpui::App,
) -> impl Fn(bool) + use<> {
    let handle = window.window_handle();
    let context = cx.to_async();
    move |is_held| {
        let (parked, focused) = (parked.clone(), focused.clone());
        // The app may close the page's view, so only after WebKit's own call.
        context
            .spawn(async move |cx| {
                if !parked.get() && focused.get() {
                    let escape = gpui::Keystroke {
                        key: "escape".into(),
                        ..Default::default()
                    };
                    key_from_page(handle, escape, is_held, cx);
                }
            })
            .detach();
    }
}

/// Gives the window of `handle` a key from a page of it, `is_held` if it is a repeat, and
/// tells whether the window had a use for it. It acts in the pane of that page.
#[cfg(target_os = "linux")]
fn key_from_page(
    handle: gpui::AnyWindowHandle,
    key: gpui::Keystroke,
    is_held: bool,
    cx: &mut gpui::AsyncApp,
) -> bool {
    handle
        .update(cx, |root, window, cx| {
            if let Ok(browser) = root.downcast::<crate::desktop::Browser>() {
                browser.update(cx, |browser, cx| browser.choose_pressed_page(window, cx));
            }
            held::from_page(key, is_held, window, cx)
        })
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn configure_linux(
    view: &wry::WebView,
    on_key: impl Fn(gpui::Keystroke) -> bool + 'static,
    on_error: impl Fn(String) + 'static,
) -> Result<(), String> {
    use gtk::prelude::WidgetExt;
    use webkit2gtk::{FileChooserRequestExt, WebViewExt};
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
    restrict_linux(&native)?;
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
    Ok(())
}

/// Close `native` to all but what it is served, before it loads anything.
#[cfg(target_os = "linux")]
pub(super) fn restrict_linux(native: &webkit2gtk::WebView) -> Result<(), String> {
    use webkit2gtk::{SettingsExt, WebContextExt, WebViewExt};
    let context = native.context().ok_or("WebKitGTK context is unavailable")?;
    // The pinned Wry context enables this before constructing any WebView.
    if !context.is_sandbox_enabled() {
        return Err("WebKitGTK could not enable the document process sandbox".into());
    }
    let settings = WebViewExt::settings(native).ok_or("WebKitGTK settings are unavailable")?;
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
    // WebKit's software path works in Xvfb and WSL without a GPU. The main
    // application's native terminal renderer retains its existing GPU policy.
    if std::env::var_os("LIBGL_ALWAYS_SOFTWARE").is_some_and(|value| value == "1") {
        settings.set_hardware_acceleration_policy(webkit2gtk::HardwareAccelerationPolicy::Never);
    }
    show_what_is_drawn(native);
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

/// What the page's own code can't take away: it may well have a function named `find`.
const FIND_NAME: &str = "__agentInterfaceFind";

/// Runs at a page's start. WebKit's own search selects what it finds and scrolls
/// there, past the page's end on at its beginning. Its words are compared as a
/// reader sees them, whatever marks up their letters; capitals make no difference.
/// A search for what is typed stays at the place shown while that still fits.
fn find_script() -> String {
    format!(
        "{{
  const find = window.find.bind(window), selected = document.getSelection.bind(document);
  Object.defineProperty(window, '{FIND_NAME}', {{ value: (text, back, here) => {{
    const selection = selected();
    if (here && selection.rangeCount) selection.collapseToStart();
    return text !== '' && find(text, false, back, true);
  }} }});
}}"
    )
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
/// it. It is told whether that is a repeat of an Escape held on. An Escape that ended a
/// word of an input method is not one of them. WebKit
/// passes one its page did not use to the view's parent, inside a call of its
/// own: `on_escape` must not drop the view.
#[cfg(target_os = "linux")]
fn on_unused_escape(view: &wry::WebView, on_escape: impl Fn(bool) + 'static) {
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
    let escapes = std::rc::Rc::new(std::cell::RefCell::new(held::PageEscapes::default()));
    view.connect_key_press_event({
        let escapes = escapes.clone();
        move |_, event| {
            if event.keyval() == Escape {
                escapes.borrow_mut().press(event.time());
            }
            gtk::glib::Propagation::Proceed
        }
    });
    view.connect_key_release_event({
        let escapes = escapes.clone();
        move |_, event| {
            if event.keyval() == Escape {
                escapes.borrow_mut().let_go(event.time());
            }
            gtk::glib::Propagation::Proceed
        }
    });
    view.connect_focus_in_event({
        let escapes = escapes.clone();
        move |_, _| {
            escapes.borrow_mut().arrived();
            gtk::glib::Propagation::Proceed
        }
    });
    parent.connect_key_press_event(move |_, event| {
        let modifiers =
            M::SHIFT_MASK | M::CONTROL_MASK | M::MOD1_MASK | M::SUPER_MASK | M::META_MASK;
        if event.keyval() != Escape || event.state().intersects(modifiers) {
            return gtk::glib::Propagation::Proceed;
        }
        let ended_a_word = written
            .take()
            .is_some_and(|at| at.wrapping_sub(event.time()) as i32 >= 0);
        let is_held = escapes.borrow_mut().was_held(event.time());
        if !ended_a_word {
            on_escape(is_held);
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
pub(super) fn linux_shortcut(event: &gtk::gdk::EventKey) -> Option<gpui::Keystroke> {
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
pub(super) fn page_zoom(window: &Window, view: &wry::WebView) -> f32 {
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

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn idle_web_hidden_window_slows_dispatch_and_show_interrupts_wait(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::desktop::tests::BrowserHarness;
        use std::{cell::Cell, rc::Rc, time::Duration};

        let (h, mut visual) = BrowserHarness::start(None, true, Default::default(), cx);
        let wakes = Rc::new(Cell::new(0));
        let counter = wakes.clone();
        let parked = Rc::new(Cell::new(false));
        let task = h
            .window
            .update(&mut visual, |browser, window, cx| {
                dispatch::register(window.window_handle().window_id(), true, parked.clone());
                browser.window_shown(gpui::WindowVisibility::Hidden, window, cx);
                pump_with(cx, move || counter.set(counter.get() + 1))
            })
            .unwrap();
        visual.run_until_parked();
        // Another window with only a parked page must not speed up the loop.
        let other = Rc::new(Cell::new(true));
        dispatch::register(gpui::WindowId::from(42u64), true, other.clone());
        for _ in 0..100 {
            visual.executor().advance_clock(Duration::from_millis(10));
            visual.run_until_parked();
        }
        assert_eq!(wakes.get(), 4, "one second with a retained page");
        h.window
            .update(&mut visual, |browser, window, cx| {
                browser.window_shown(gpui::WindowVisibility::Visible, window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        assert_eq!(wakes.get(), 5, "resume without advancing the clock");
        visual.executor().advance_clock(Duration::from_millis(16));
        visual.run_until_parked();
        assert_eq!(wakes.get(), 6);
        drop(task);
        dispatch::forget(&parked);
        dispatch::forget(&other);
        h.close(&mut visual);
    }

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
                assert!(!surface.placing.has_live_view());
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
}
