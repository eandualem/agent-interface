//! How WKWebView gets the page and the file: every request on the scheme is
//! answered whole, the file by the ranges it is asked for.

use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc::Sender},
};

use futures::channel::mpsc::UnboundedSender;
use gpui::{App, Window};
use wry::{
    RequestAsyncResponder, WebView, WebViewBuilder, WebViewBuilderExtDarwin as _,
    WebViewBuilderExtMacos as _, WebViewExtMacOS as _,
    http::{Request, Response},
};

use super::{super::Told, ADDRESS, Ask, PAGE, POLICY, Page, SCHEME, asked};

/// What the page asked for and has no answer to yet: who takes it, and
/// whether a range was asked for. An answerer holds the web view, so it stays
/// on the interface's thread; the thread that reads gets the number alone.
#[derive(Default)]
pub(super) struct Waiting {
    last: u64,
    asked: HashMap<u64, (RequestAsyncResponder, bool)>,
}

pub(super) type Answers = Arc<Mutex<Waiting>>;

impl Page {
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
}

fn lock(waiting: &Mutex<Waiting>) -> MutexGuard<'_, Waiting> {
    waiting.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Nothing is missing here to play a video.
pub(super) fn lacks() -> Option<String> {
    None
}

/// Answer a request with the page, or have the file read for it.
fn serve(
    request: &Request<Vec<u8>>,
    answerer: RequestAsyncResponder,
    size: u64,
    asks: &Sender<Ask>,
    waiting: &Mutex<Waiting>,
    tell: &UnboundedSender<Told>,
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
            let tell = tell.clone();
            let answer = Box::new(move |given: Range<u64>, bytes| {
                let _ = tell.unbounded_send(Told::Bytes(number, given, bytes));
            });
            // Nobody hears it only after saying why, which ends the player.
            let _ = asks.send((range, answer));
        }
        _ => answerer.respond(refused(404)),
    }
}

/// Make the view, closed as a Document's is, and only then load the page.
pub(super) fn make<'a>(
    page: &Page,
    builder: WebViewBuilder<'a>,
    window: &'a Window,
    _: &App,
) -> Result<WebView, String> {
    let (size, asks, waiting) = (page.size, page.asks.clone(), page.waiting.clone());
    let (tell, ended) = (page.tell.clone(), page.tell.clone());
    let view = builder
        .with_asynchronous_custom_protocol(SCHEME.into(), move |_, request, answerer| {
            serve(&request, answerer, size, &asks, &waiting, &tell);
        })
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
