//! The clip in wry's web view: a page with one `<video>`, which gets the
//! file by ranges through a custom protocol.

use std::{
    sync::{Arc, mpsc::Sender},
    time::Instant,
};

use dispatch2::DispatchQueue;
use objc2::{
    msg_send,
    rc::Retained,
    runtime::{AnyObject, MessageReceiver as _, Sel},
    sel,
};
use wry::{
    Rect, RequestAsyncResponder, WebView, WebViewBuilder, WebViewBuilderExtDarwin as _,
    WebViewExtMacOS as _,
    dpi::{LogicalPosition, LogicalSize},
    http::{Request, Response},
};

use super::{Counts, Event, Frames, Player, Process, Told, window};
use crate::source::{self, Source};

const PAGE: &str = include_str!("web.html");
const POLICY: &str =
    "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; media-src trial:";

pub struct Web {
    view: WebView,
    source: Arc<Source>,
}

impl Web {
    /// Open the clip and play it. [`Event::Picture`] comes only with
    /// `picture`, since hearing of it costs the player work.
    pub fn open(
        window: &window::Window,
        source: Source,
        picture: bool,
        tell: Sender<Told>,
    ) -> Result<Self, String> {
        let source = Arc::new(source);
        let clip = source.clone();
        let ended = tell.clone();
        let page = if picture {
            "trial://clip/?picture"
        } else {
            "trial://clip/"
        };
        let view = WebViewBuilder::new()
            .with_bounds(Rect {
                position: LogicalPosition::new(0.0, 0.0).into(),
                size: LogicalSize::new(window::SIZE.0, window::SIZE.1).into(),
            })
            .with_incognito(true)
            .with_focused(false)
            .with_navigation_handler(|url| url.starts_with("trial://clip/"))
            .with_asynchronous_custom_protocol("trial".into(), move |_, request, responder| {
                match request.uri().path() {
                    "/clip.mp4" => answer(&clip, &request, responder),
                    "/" => responder.respond(
                        Response::builder()
                            .header("Content-Type", "text/html; charset=utf-8")
                            .header("Content-Security-Policy", POLICY)
                            .body(PAGE.as_bytes())
                            .expect("static headers"),
                    ),
                    _ => responder.respond(refused(404)),
                }
            })
            .with_ipc_handler(move |request| {
                let _ = tell.send((Instant::now(), event(request.body())));
            })
            .with_on_web_content_process_terminate_handler(move || {
                let why = "the web view's process ended".to_owned();
                let _ = ended.send((Instant::now(), Event::Failed(why)));
            })
            .with_url(page)
            .build_as_child(window)
            .map_err(|error| error.to_string())?;
        Ok(Self { view, source })
    }

    fn script(&self, script: &str) -> Result<(), String> {
        self.view
            .evaluate_script(script)
            .map_err(|error| error.to_string())
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        self.source.close();
    }
}

impl Player for Web {
    fn pause(&self) -> Result<(), String> {
        self.script("video.pause()")
    }

    fn seek(&self, place: f64) -> Result<(), String> {
        self.script(&format!("video.currentTime = {place}"))
    }

    fn count(&self) -> Result<(), String> {
        self.script("count()")
    }

    fn processes(&self) -> Vec<Process> {
        let view = self.view.webview();
        let view: &AnyObject = &view;
        // SAFETY: both are getters of WebKit's public interface that return
        // an object, called on the main thread.
        let store: Retained<AnyObject> = unsafe {
            let configuration: Retained<AnyObject> = msg_send![view, configuration];
            msg_send![&*configuration, websiteDataStore]
        };
        vec![
            Process {
                name: "web content",
                id: process(view, sel!(_webProcessIdentifier)),
            },
            Process {
                name: "web GPU",
                id: process(view, sel!(_gpuProcessIdentifier)),
            },
            Process {
                name: "web network",
                id: process(&store, sel!(_networkProcessIdentifier)),
            },
        ]
    }
}

/// The process ID that `getter` of `object` returns. WebKit keeps these
/// getters to itself, so one may be missing.
fn process(object: &AnyObject, getter: Sel) -> Option<i32> {
    // SAFETY: every object takes `respondsToSelector:`. The getter exists
    // then, and WebKit declares all of them as `pid_t` without arguments.
    let id: i32 = unsafe {
        let known: bool = msg_send![object, respondsToSelector: getter];
        if !known {
            return None;
        }
        object.send_message(getter, ())
    };
    (id > 0).then_some(id)
}

/// Answer a request for the clip with the first piece of the range it names.
fn answer(source: &Source, request: &Request<Vec<u8>>, responder: RequestAsyncResponder) {
    let size = source.size();
    let header = request.headers().get("range");
    let asked = match header {
        Some(header) => header
            .to_str()
            .ok()
            .and_then(|header| source::asked(header, size)),
        // Not one range of it but the clip: only the whole answers that.
        None => Some(0..size),
    };
    let Some(asked) = asked else {
        return responder.respond(refused(416));
    };
    let whole = header.is_none();
    source.read(asked, whole, move |read| {
        // The responder holds the view, which only the main thread may let
        // go of, so it goes there also when there is nothing to answer.
        DispatchQueue::main().exec_async(move || {
            let Some((given, bytes)) = read else {
                return responder.respond(refused(503));
            };
            let response = Response::builder()
                .header("Content-Type", "video/mp4")
                .header("Accept-Ranges", "bytes");
            let response = if whole {
                response
            } else {
                let range = format!("bytes {}-{}/{size}", given.start, given.end - 1);
                response.status(206).header("Content-Range", range)
            };
            responder.respond(response.body(bytes).expect("plain headers"));
        });
    });
}

fn refused(status: u16) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .body(Vec::new())
        .expect("a known status")
}

/// What a message of the page says.
fn event(message: &str) -> Event {
    let words: Vec<&str> = message.split(' ').collect();
    match words[..] {
        ["picture"] => Event::Picture,
        ["playing"] => Event::Playing,
        ["seeked"] => Event::Seeked,
        ["counts", at, total, dropped] => Event::Counts(Counts {
            at: at.parse().unwrap_or_default(),
            frames: total
                .parse()
                .ok()
                .zip(dropped.parse().ok())
                .map(|(total, dropped)| Frames { total, dropped }),
        }),
        _ => Event::Failed(format!("the page: {message}")),
    }
}
