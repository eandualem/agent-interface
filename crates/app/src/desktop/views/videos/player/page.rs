//! The page a video plays in: one `<video>` with WebKit's own controls in a
//! system web view, which gets the file by ranges on a scheme of its own.
//!
//! It is as closed as a Document's page: its policy lets it have that file
//! and nothing else, it runs no script but ours, keeps nothing and goes
//! nowhere. It is made on macOS only.

use std::{
    cell::Cell,
    collections::HashMap,
    ops::Range,
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc::Sender},
};

use agent_interface_roster::media::Blocks;
use futures::channel::mpsc::UnboundedSender;
use gpui::{Bounds, Pixels, Window};
use wry::{
    RequestAsyncResponder, WebView, WebViewBuilder,
    http::{Request, Response},
};

use super::Told;
use crate::desktop::views::{
    artifact_web::{page_zoom, rgba},
    listing,
    web_placing::{Place, Placing},
};

const SCHEME: &str = "clip";
const ADDRESS: &str = "clip://video/";
const PAGE: &str = include_str!("../../../../../assets/video/player.html");
const SCRIPT: &str = include_str!("../../../../../assets/video/player.js");
const POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; media-src clip:";

/// Start the video. That the page may refuse is no error: the person has the
/// controls.
pub(super) const PLAY: &str = "document.querySelector('video').play().catch(() => {}); 0";

pub(super) const PAUSE: &str = "document.querySelector('video')?.pause()";

/// The number a page's question for a range of the file has, and the range.
pub(super) type Ask = (u64, Range<u64>);

/// All that a page can say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Word {
    /// It was pressed, so it has the keyboard.
    Pressed,
    /// Escape was pressed in it while it did not fill the screen.
    Escape,
    /// It fills the screen.
    Full,
    /// It does not any more.
    Inline,
    /// The video cannot be played.
    Failed,
}

impl Word {
    fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "pressed" => Self::Pressed,
            "escape" => Self::Escape,
            "full" => Self::Full,
            "inline" => Self::Inline,
            "failed" => Self::Failed,
            _ => return None,
        })
    }
}

/// What the page asked for and has no answer to yet: who takes it, and
/// whether a range was asked for. An answerer holds the web view, so it stays
/// on the interface's thread; the thread that reads gets the number alone.
#[derive(Default)]
struct Waiting {
    last: u64,
    asked: HashMap<u64, (RequestAsyncResponder, bool)>,
}

/// A page and what it needs to be made, before and after its view is.
pub(super) struct Page {
    /// The file's length.
    size: u64,
    asks: Sender<Ask>,
    waiting: Arc<Mutex<Waiting>>,
    tell: UnboundedSender<Told>,
    zoom: Cell<f32>,
    ground: Cell<wry::RGBA>,
}

impl Page {
    pub fn new(size: u64, asks: Sender<Ask>, tell: UnboundedSender<Told>) -> Self {
        Self {
            size,
            asks,
            waiting: Default::default(),
            tell,
            zoom: Default::default(),
            ground: Default::default(),
        }
    }

    /// Give the page the bytes it asked for under `number`.
    pub fn answer(&self, number: u64, given: &Range<u64>, bytes: Vec<u8>) {
        let Some((answerer, ranged)) = lock(&self.waiting).asked.remove(&number) else {
            return;
        };
        let mut response = Response::builder()
            .header("Content-Type", "video/mp4")
            .header("Accept-Ranges", "bytes");
        if ranged {
            let range = format!("bytes {}-{}/{}", given.start, given.end - 1, self.size);
            response = response.status(206).header("Content-Range", range);
        }
        answerer.respond(response.body(bytes).expect("plain headers"));
    }

    /// Put the page over `bounds`, made when there is none yet.
    pub fn paint(&self, placing: &mut Placing, bounds: Bounds<Pixels>, window: &Window) {
        if let Err(error) = self.place(placing, bounds, window) {
            tracing::warn!(event = "video_page_failed", %error);
            let _ = self.tell.unbounded_send(Told::Gone);
        }
    }

    fn place(
        &self,
        placing: &mut Placing,
        bounds: Bounds<Pixels>,
        window: &Window,
    ) -> Result<(), String> {
        let place = Place::new(bounds, window);
        let ground = rgba(listing::page_ground());
        if let Some(view) = placing.view() {
            self.dress(view, ground, window)?;
            placing.move_to(&place)?;
            placing.unpark(&place)?;
        } else if placing.wants_view(&place) {
            let view = make(self.builder(&place, ground), &self.tell, window)?;
            self.ground.set(ground);
            self.dress(&view, ground, window)?;
            placing.put(view);
        }
        placing.settle(&place);
        Ok(())
    }

    /// Give `view` the interface's size and the theme's `ground`.
    fn dress(&self, view: &WebView, ground: wry::RGBA, window: &Window) -> Result<(), String> {
        let zoom = page_zoom(window, view);
        if self.zoom.replace(zoom) != zoom {
            view.zoom(f64::from(zoom))
                .map_err(|error| error.to_string())?;
        }
        if self.ground.replace(ground) != ground {
            view.set_background_color(ground)
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }

    fn builder<'a>(&self, place: &Place, ground: wry::RGBA) -> WebViewBuilder<'a> {
        let (size, asks, waiting) = (self.size, self.asks.clone(), self.waiting.clone());
        let (said, loaded) = (self.tell.clone(), self.tell.clone());
        WebViewBuilder::new()
            .with_bounds(place.rect())
            .with_focused(false)
            .with_incognito(true)
            .with_background_color(ground)
            .with_asynchronous_custom_protocol(SCHEME.into(), move |_, request, answerer| {
                serve(&request, answerer, size, &asks, &waiting);
            })
            .with_devtools(false)
            .with_clipboard(false)
            .with_navigation_handler(|address| address == ADDRESS)
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_permission_handler(|_| wry::PermissionResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_initialization_script(SCRIPT)
            .with_ipc_handler(move |request| {
                if let Some(word) = Word::parse(request.body()) {
                    let _ = said.unbounded_send(Told::Said(word));
                }
            })
            .with_on_page_load_handler(move |event, _| {
                if matches!(event, wry::PageLoadEvent::Finished) {
                    let _ = loaded.unbounded_send(Told::Loaded);
                }
            })
    }
}

fn lock(waiting: &Mutex<Waiting>) -> MutexGuard<'_, Waiting> {
    waiting.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Answer a request with the page, or have the file read for it.
fn serve(
    request: &Request<Vec<u8>>,
    answerer: RequestAsyncResponder,
    size: u64,
    asks: &Sender<Ask>,
    waiting: &Mutex<Waiting>,
) {
    let refused = |status: u16| {
        Response::builder()
            .status(status)
            .body(Vec::new())
            .expect("a known status")
    };
    match request.uri().path() {
        "/" => answerer.respond(
            Response::builder()
                .header("Content-Type", "text/html; charset=utf-8")
                .header("Content-Security-Policy", POLICY)
                .body(PAGE.as_bytes())
                .expect("static headers"),
        ),
        "/file" => {
            let header = request.headers().get("range");
            let header = header.map(|header| header.to_str().unwrap_or_default());
            let Some(range) = asked(header, size) else {
                return answerer.respond(refused(416));
            };
            let number = {
                let mut waiting = lock(waiting);
                waiting.last += 1;
                let number = waiting.last;
                waiting.asked.insert(number, (answerer, header.is_some()));
                number
            };
            // Nobody hears it only after saying why, which ends the player.
            let _ = asks.send((number, range));
        }
        _ => answerer.respond(refused(404)),
    }
}

/// What a request for the file, `size` bytes long, asks for: with a `Range`
/// header the one range it names, as media players send it; without one the
/// whole file, when that comes in one answer. A part must never look like the
/// whole.
fn asked(header: Option<&str>, size: u64) -> Option<Range<u64>> {
    let Some(header) = header else {
        return (size <= Blocks::WHOLE).then_some(0..size);
    };
    let (first, last) = header.trim().strip_prefix("bytes=")?.split_once('-')?;
    let first = first.parse().ok()?;
    let end = match last {
        "" => size,
        last => last.parse::<u64>().ok()?.checked_add(1)?.min(size),
    };
    (first < end).then_some(first..end)
}

/// Make the view, closed as a Document's is, and only then load the page.
#[cfg(target_os = "macos")]
fn make<'a>(
    builder: WebViewBuilder<'a>,
    tell: &UnboundedSender<Told>,
    window: &'a Window,
) -> Result<WebView, String> {
    use wry::{WebViewBuilderExtDarwin as _, WebViewBuilderExtMacos as _, WebViewExtMacOS as _};
    let ended = tell.clone();
    let view = builder
        .with_webview_configuration(agent_interface_webview_host::artifact_configuration()?)
        .with_on_web_content_process_terminate_handler(move || {
            let _ = ended.unbounded_send(Told::Gone);
        })
        .build_as_child(window)
        .map_err(|error| error.to_string())?;
    view.webview().refuse_drops();
    agent_interface_webview_host::refuse_picture_in_picture(&view.webview());
    view.load_url(ADDRESS).map_err(|error| error.to_string())?;
    Ok(view)
}

/// Not reached: opening a video is refused before.
#[cfg(not(target_os = "macos"))]
fn make(_: WebViewBuilder<'_>, _: &UnboundedSender<Told>, _: &Window) -> Result<WebView, String> {
    Err(format!("no page is made here for {ADDRESS}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_gets_one_range_and_without_one_only_a_file_that_comes_whole() {
        assert_eq!(asked(Some("bytes=0-1"), 100), Some(0..2));
        assert_eq!(asked(Some("bytes=40-"), 100), Some(40..100));
        assert_eq!(asked(Some("bytes=40-400"), 100), Some(40..100));
        for refused in ["", "bytes=100-", "bytes=5-4", "bytes=-5", "bytes=0-1,4-5"] {
            assert_eq!(asked(Some(refused), 100), None, "{refused}");
        }
        assert_eq!(asked(None, Blocks::WHOLE), Some(0..Blocks::WHOLE));
        assert_eq!(asked(None, Blocks::WHOLE + 1), None);
    }

    #[test]
    fn every_word_the_script_says_is_heard() {
        let said: Vec<&str> = SCRIPT
            .split('\'')
            .filter(|word| Word::parse(word).is_some())
            .collect();
        assert_eq!(said, ["full", "inline", "failed", "pressed", "escape"]);
        assert_eq!(Word::parse("play"), None);
    }
}
