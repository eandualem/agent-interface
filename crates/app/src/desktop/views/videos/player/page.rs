//! The page a video plays in: one `<video>` with WebKit's own controls in a
//! system web view, which gets the file by ranges on a scheme of its own.
//!
//! It is as closed as a Document's page: its policy lets it have that file
//! and nothing else, it runs no script but ours, keeps nothing and goes
//! nowhere. How the system's web view is made and gets the file differs, so
//! each system has that in a file of its own.

use std::{cell::Cell, ops::Range, sync::mpsc::Sender};

use agent_interface_roster::media::Blocks;
use futures::channel::mpsc::UnboundedSender;
use gpui::{App, Bounds, Pixels, Window};
use wry::{WebView, WebViewBuilder};

use super::Told;
#[cfg(target_os = "linux")]
use crate::desktop::views::web_placing::LinuxXErrorTrap;
use crate::desktop::views::{
    artifact_web::{page_zoom, rgba},
    listing,
    web_placing::{Place, Placing},
};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as system;

const SCHEME: &str = "clip";
const ADDRESS: &str = "clip://video/";
const PAGE: &str = include_str!("../../../../../assets/video/player.html");
const SCRIPT: &str = include_str!("../../../../../assets/video/player.js");
const POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; media-src clip:";

/// Start the video. That the page may refuse is no error: the person has the
/// controls.
pub(super) const PLAY: &str = "document.querySelector('video').play().catch(() => {}); 0";

pub(super) const PAUSE: &str = "document.querySelector('video')?.pause()";

/// Have the video stand paused at `seconds`. WebKit drops a time it is given
/// before it has the metadata, so the page waits for that.
pub(super) fn stand_at(seconds: f64) -> String {
    format!(
        "(video => {{
          const move = () => {{ video.pause(); video.currentTime = {seconds}; }};
          if (video.readyState) move();
          else video.addEventListener('loadedmetadata', move, {{ once: true }});
        }})(document.querySelector('video')); 0"
    )
}

/// A range of the file the page asks for, and who gets its bytes, with the
/// range they are, on the thread that reads. Nobody does once that has ended.
pub(super) type Ask = (Range<u64>, Box<dyn FnOnce(Range<u64>, Vec<u8>) + Send>);

/// All that a page can say.
#[derive(Clone, Copy, Debug, PartialEq)]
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
    /// It stands at this many seconds, or moves there.
    At(f64),
    /// WebKitGTK found the video in the file and takes it to be this many
    /// seconds long.
    Length(f64),
    /// WebKitGTK has no decoder for the video.
    Undecoded,
    /// The stream needs GTK dispatch, including while it buffers.
    #[cfg(target_os = "linux")]
    Playback(bool),
}

impl Word {
    pub(super) fn parse(word: &str) -> Option<Self> {
        Some(match word {
            "pressed" => Self::Pressed,
            "escape" => Self::Escape,
            "full" => Self::Full,
            "inline" => Self::Inline,
            "failed" => Self::Failed,
            "undecoded" => Self::Undecoded,
            #[cfg(target_os = "linux")]
            "play" => Self::Playback(true),
            #[cfg(target_os = "linux")]
            "pause" | "ended" => Self::Playback(false),
            _ => {
                if let Some(at) = word.strip_prefix("at ") {
                    let at = at.parse().ok();
                    return at
                        .filter(|at: &f64| at.is_finite() && *at >= 0.)
                        .map(Self::At);
                }
                Self::Length(word.strip_prefix("length ")?.parse().ok()?)
            }
        })
    }
}

/// What this system lacks to play a video, for the person who opens one.
pub(in crate::desktop::views::videos) fn lacks() -> Option<String> {
    system::lacks()
}

/// A page and what it needs to be made, before and after its view is.
pub(super) struct Page {
    /// The file's length.
    size: u64,
    asks: Sender<Ask>,
    #[cfg(target_os = "macos")]
    waiting: macos::Answers,
    tell: UnboundedSender<Told>,
    zoom: Cell<f32>,
    ground: Cell<wry::RGBA>,
}

impl Page {
    pub fn new(size: u64, asks: Sender<Ask>, tell: UnboundedSender<Told>) -> Self {
        Self {
            size,
            asks,
            #[cfg(target_os = "macos")]
            waiting: Default::default(),
            tell,
            zoom: Default::default(),
            ground: Default::default(),
        }
    }

    /// Put the page over `bounds`, made when there is none yet.
    pub fn paint(&self, placing: &mut Placing, bounds: Bounds<Pixels>, window: &Window, cx: &App) {
        if let Err(error) = self.place(placing, bounds, window, cx) {
            tracing::warn!(event = "video_page_failed", %error);
            let _ = self.tell.unbounded_send(Told::Gone);
        }
    }

    fn place(
        &self,
        placing: &mut Placing,
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &App,
    ) -> Result<(), String> {
        let place = Place::new(bounds, window);
        let ground = rgba(listing::page_ground());
        if let Some(view) = placing.view() {
            // As for a Document: popping a trap can wait on the X server, so
            // a frame that changes nothing here sets none.
            #[cfg(target_os = "linux")]
            let _trap = (placing.changes(&place)
                || self.zoom.get() != page_zoom(window, view)
                || self.ground.get() != ground)
                .then(|| LinuxXErrorTrap::new("video_update_x_error"));
            self.dress(view, ground, window)?;
            placing.move_to(&place)?;
            placing.unpark(&place)?;
        } else if placing.wants_view(&place) {
            let view = system::make(self, self.builder(&place, ground), window, cx)?;
            self.ground.set(ground);
            self.dress(&view, ground, window)?;
            placing.put(view, window);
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
        let (said, loaded) = (self.tell.clone(), self.tell.clone());
        WebViewBuilder::new()
            .with_bounds(place.rect())
            .with_focused(false)
            .with_incognito(true)
            .with_background_color(ground)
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
        assert!(SCRIPT.contains("tell(`at $"));
        #[cfg(target_os = "macos")]
        assert_eq!(Word::parse("play"), None);
    }

    #[test]
    fn a_time_is_a_finite_number_from_0_on() {
        for (word, at) in [("at 0", 0.), ("at 12.345678", 12.345678), ("at 1e-7", 1e-7)] {
            assert_eq!(Word::parse(word), Some(Word::At(at)), "{word}");
        }
        for word in [
            "at",
            "at ",
            "at -1",
            "at NaN",
            "at Infinity",
            "at 1 2",
            "at x",
        ] {
            assert_eq!(Word::parse(word), None, "{word}");
        }
    }
}
