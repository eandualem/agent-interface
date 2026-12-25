//! How WebKitGTK gets the page and the file.
//!
//! It takes the length of an answer for the length of the file, so every
//! request gets all it asks for, as a stream: a pipe that a thread of its own
//! keeps full out of the reads. GLib reads a pipe on the interface's thread as
//! soon as something is in it. Any other stream it reads on another thread,
//! 8 KiB for each turn our loop gives GTK, which is too slow for a video.

use std::{
    io::{self, Write as _},
    ops::Range,
    os::fd::IntoRawFd as _,
    sync::mpsc::{self, Sender},
};

use gpui::{App, Window};
use gtk::{
    gio,
    glib::{self, Propagation, object::IsA},
    prelude::WidgetExt as _,
};
use soup::{MessageHeaders, MessageHeadersType};
use webkit2gtk::{
    SecurityManagerExt as _, URISchemeRequest, URISchemeRequestExt as _, URISchemeResponse,
    URISchemeResponseExt as _, WebContextExt as _, WebViewExt as _,
};
use wry::{WebView, WebViewBuilder, WebViewExtUnix as _};

use super::{super::Told, ADDRESS, Ask, PAGE, POLICY, Page, SCHEME, asked};
use crate::desktop::views::artifact_web::{
    linux_dispatch, linux_sandbox_error, linux_shortcut, restrict_linux,
};

/// The first WebKitGTK whose player takes a scheme of ours.
const NEEDED: [u32; 3] = [2, 54, 5];

/// How much of the file is asked for at once: what one read of it brings.
const PIECE: u64 = 1024 * 1024;

const SCRIPT: &str = include_str!("../../../../../../assets/video/linux.js");

/// The version decides, not the system: a distribution may update it.
pub(super) fn lacks() -> Option<String> {
    let version = wry::webview_version().ok()?;
    if !suffices(&version) {
        return Some(format!(
            "Playing videos needs WebKitGTK 2.54.5 or later. This system has {version}."
        ));
    }
    linux_sandbox_error()
}

fn suffices(version: &str) -> bool {
    let mut parts = version
        .split('.')
        .map(|part| part.parse::<u32>().unwrap_or(0));
    [(); 3].map(|()| parts.next().unwrap_or(0)) >= NEEDED
}

/// Make the view, closed as a Document's is, and only then load the page.
pub(super) fn make(
    page: &Page,
    builder: WebViewBuilder<'_>,
    window: &Window,
    cx: &App,
) -> Result<WebView, String> {
    let host =
        agent_interface_webview_host::XlibWindow::new(window).map_err(|error| error.to_string())?;
    let view = builder
        .with_initialization_script(SCRIPT)
        .build_as_child(&host)
        .map_err(|error| error.to_string())?;
    let native = view.webview();
    restrict_linux(&native)?;
    let ended = page.tell.clone();
    native.connect_web_process_terminated(move |_, _| {
        let _ = ended.unbounded_send(Told::Gone);
    });
    let on_key = linux_dispatch(window, cx);
    native.connect_key_press_event(move |_, event| {
        if linux_shortcut(event).is_some_and(&on_key) {
            Propagation::Stop
        } else {
            Propagation::Proceed
        }
    });
    serve(page, &native)?;
    view.load_url(ADDRESS).map_err(|error| error.to_string())?;
    Ok(view)
}

/// The page as WebKitGTK gets it. It chooses once, as it meets the source,
/// whether to keep the whole file in memory: it does with `auto`, and with a
/// video that is told to play before its metadata is there.
fn html() -> String {
    PAGE.replace(
        r#"src="clip://video/file" preload="auto""#,
        r#"preload="metadata" src="clip://video/file""#,
    )
}

/// Serve the page and the file on the context that `native` has to itself.
fn serve(page: &Page, native: &webkit2gtk::WebView) -> Result<(), String> {
    let context = native.context().ok_or("WebKitGTK context is unavailable")?;
    let manager = context
        .security_manager()
        .ok_or("WebKitGTK does not take schemes here")?;
    manager.register_uri_scheme_as_secure(SCHEME);
    let (size, asks) = (page.size, page.asks.clone());
    context.register_uri_scheme(SCHEME, move |request| {
        let whole = |status: u32, kind: &str, headers: &[(&str, &str)], body: &str| {
            let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from(body.as_bytes()));
            answer(request, status, kind, headers, &stream, body.len() as u64);
        };
        match request.path().as_deref() {
            Some("/") => whole(
                200,
                "text/html; charset=utf-8",
                &[("Content-Security-Policy", POLICY)],
                &html(),
            ),
            Some("/file") => {
                let header = request.http_headers().and_then(|all| all.one("Range"));
                // As a stream the whole file comes in one answer, however
                // long it is.
                let range = match header.as_deref() {
                    None => Some(0..size),
                    header => asked(header, size),
                };
                let Some(Range { start, end }) = range else {
                    return whole(416, "text/plain", &[], "");
                };
                let stream = match piped(start..end, asks.clone()) {
                    Ok(stream) => stream,
                    Err(error) => {
                        tracing::warn!(event = "video_pipe_failed", %error);
                        return whole(500, "text/plain", &[], "");
                    }
                };
                // It closes the pipe, which ends the thread.
                let stream: gio::UnixInputStream = glib::Object::builder()
                    .property("fd", stream.into_raw_fd())
                    .property("close-fd", true)
                    .build();
                let part = format!("bytes {start}-{}/{size}", end - 1);
                let headers = [("Accept-Ranges", "bytes"), ("Content-Range", part.as_str())];
                let (status, headers) = match header {
                    None => (200, &headers[..1]),
                    Some(_) => (206, &headers[..]),
                };
                answer(request, status, "video/mp4", headers, &stream, end - start);
            }
            _ => whole(404, "text/plain", &[], ""),
        }
    });
    Ok(())
}

/// Answer `request` with the `length` bytes that come out of `stream`.
fn answer(
    request: &URISchemeRequest,
    status: u32,
    kind: &str,
    headers: &[(&str, &str)],
    stream: &impl IsA<gio::InputStream>,
    length: u64,
) {
    let response = URISchemeResponse::new(stream, length as i64);
    response.set_status(status, None);
    response.set_content_type(kind);
    let all = MessageHeaders::new(MessageHeadersType::Response);
    for (name, value) in headers {
        all.append(name, value);
    }
    response.set_http_headers(all);
    request.finish_with_response(&response);
}

/// A pipe that a thread keeps full with `range` of the file. The thread ends
/// with the range, or when nobody reads the pipe or the file any more.
fn piped(range: Range<u64>, asks: Sender<Ask>) -> io::Result<io::PipeReader> {
    let (reader, writer) = io::pipe()?;
    std::thread::Builder::new()
        .name("video-pipe".into())
        .spawn(move || fill(writer, range, &asks))?;
    Ok(reader)
}

/// None when it ended before the range did.
fn fill(mut pipe: io::PipeWriter, range: Range<u64>, asks: &Sender<Ask>) -> Option<()> {
    let mut place = range.start;
    while place < range.end {
        let (tell, told) = mpsc::channel::<Vec<u8>>();
        let piece = place..range.end.min((place / PIECE + 1) * PIECE);
        let answer = Box::new(move |_: Range<u64>, bytes| {
            let _ = tell.send(bytes);
        });
        asks.send((piece, answer)).ok()?;
        let bytes = told.recv().ok()?;
        pipe.write_all(&bytes).ok()?;
        place += bytes.len() as u64;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use std::{io::Read as _, sync::mpsc::RecvTimeoutError, time::Duration};

    use super::{super::Word, *};

    #[test]
    fn a_webkitgtk_whose_player_takes_our_scheme_suffices() {
        for (version, enough) in [
            ("2.52.6", false),
            ("2.54.4", false),
            ("2.54.5", true),
            ("2.60.0", true),
            ("3.0.0", true),
        ] {
            assert_eq!(suffices(version), enough, "{version}");
        }
    }

    #[test]
    fn the_page_asks_for_the_metadata_alone_before_it_has_its_source() {
        let page = html();
        let metadata = page.find(r#"preload="metadata""#).unwrap();
        assert!(metadata < page.find("src=").unwrap(), "{page}");
        assert!(!page.contains("auto\""), "{page}");
    }

    #[test]
    fn every_word_the_script_says_is_heard() {
        assert!(SCRIPT.contains("tell('undecoded')") && SCRIPT.contains("tell(`length $"));
        assert_eq!(Word::parse("undecoded"), Some(Word::Undecoded));
        assert_eq!(Word::parse("length 12.5"), Some(Word::Length(12.5)));
        // A stream without an end, as WebKit takes some files to be.
        let endless = Some(Word::Length(f64::INFINITY));
        assert_eq!(Word::parse("length Infinity"), endless);
    }

    #[test]
    fn a_pipe_brings_its_range_and_its_thread_ends_when_it_is_closed_full() {
        let (asks, asked) = mpsc::channel::<Ask>();
        let give = |wait| {
            let (range, answer) = asked.recv_timeout(wait)?;
            let bytes = range.clone().map(|place| (place % 251) as u8).collect();
            answer(range.clone(), bytes);
            Ok::<_, RecvTimeoutError>(range)
        };
        let long = Duration::from_secs(10);

        let mut pipe = piped(PIECE - 3..PIECE + 2, asks.clone()).unwrap();
        assert_eq!(give(long), Ok(PIECE - 3..PIECE));
        assert_eq!(give(long), Ok(PIECE..PIECE + 2));
        let mut bytes = Vec::new();
        pipe.read_to_end(&mut bytes).unwrap();
        let sent: Vec<u8> = (PIECE - 3..PIECE + 2).map(|at| (at % 251) as u8).collect();
        assert_eq!(bytes, sent);

        // A pipe holds far less than a piece, so with the first in it the
        // thread waits there for a reader, and asks for no other.
        let mut pipe = piped(0..4 * PIECE, asks).unwrap();
        assert_eq!(give(long), Ok(0..PIECE));
        pipe.read_exact(&mut [0]).unwrap();
        let waits = Duration::from_millis(100);
        assert_eq!(give(waits), Err(RecvTimeoutError::Timeout));
        drop(pipe);
        // Its end lets go of the last sender.
        assert_eq!(give(long), Err(RecvTimeoutError::Disconnected));
    }
}
