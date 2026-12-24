use std::{
    collections::HashMap,
    io::{self, Cursor, Read, Write},
    ops::Range,
    os::fd::IntoRawFd,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::JoinHandle,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use agent_interface_roster::{
    StreamCancel, media,
    profiles::Profile,
    videos::{Client, Query, Record, Source},
};
use gtk::{
    gio, glib,
    prelude::{Cast, ContainerExt, GtkWindowExt, IsA, WidgetExt},
};
use rustix::pipe;
use serde_json::{Value, json};
use wry::{
    RequestAsyncResponder, WebView, WebViewBuilder, WebViewBuilderExtUnix, WebViewExtUnix,
    http::{Request, Response},
};

const PAGE: &str = include_str!("../../app/assets/video/player.html");
const PLAYER: &str = include_str!("../../app/assets/video/player.js");
const TRIAL: &str = include_str!("trial.js");
const SOURCE: &str = r#"src="clip://video/file""#;
const PIECE: u64 = 1024 * 1024;

/// A range to read, and what becomes of the bytes. It is dropped when they can't be read.
type Ask = (Range<u64>, Box<dyn FnOnce(Range<u64>, Vec<u8>) + Send>);

/// What reaches the thread that owns GTK, from the page and from the reader.
enum Told {
    Bytes(u64, Range<u64>, Vec<u8>),
    /// The reader hangs, as it was asked to.
    Hangs,
    Unread(media::Error),
    /// The reader's thread is at its end.
    Ended,
    Said(Value),
}

fn say(name: &str, more: Value) {
    let clock = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let mut line = json!({"name": name, "unix": clock.as_secs_f64() * 1000.0});
    if let (Some(line), Value::Object(more)) = (line.as_object_mut(), more) {
        line.extend(more);
    }
    println!("{line}");
}

fn tell(teller: &Sender<Told>, told: Told) {
    let _ = teller.send(told);
    // GTK's own loop sleeps until something wakes it.
    glib::MainContext::default().wakeup();
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

/// As the app does around whatever may meet a window that has gone.
fn trapped<T>(work: impl FnOnce() -> T) -> T {
    let display = gtk::gdk::Display::default()
        .and_then(|display| display.downcast::<gdkx11::X11Display>().ok());
    if let Some(display) = &display {
        display.error_trap_push();
    }
    let done = work();
    if let Some(display) = &display {
        display.error_trap_pop();
    }
    done
}

/// Read what is asked for, until nobody can ask any more. From the place `hang` on, wait
/// until the read is cancelled.
fn read(
    client: &Client,
    record: &Record,
    asks: &Receiver<Ask>,
    cancel: &StreamCancel,
    hang: Option<u64>,
    teller: &Sender<Told>,
) -> Result<(), media::Error> {
    let mut blocks = client.file(record, cancel)?;
    for (asked, answer) in asks {
        if hang.is_some_and(|place| asked.start >= place) {
            tell(teller, Told::Hangs);
            while cancel.is_live() {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        let (given, bytes) = blocks.read(asked, cancel)?;
        answer(given, bytes);
    }
    Ok(())
}

/// The file from `place` to `end`, for a thread of GIO's that WebKit reads it on, 8 KiB at
/// a time. All of it comes, or an error.
struct Stream {
    /// Which request of WebKit's it answers.
    number: u64,
    ask: Sender<Ask>,
    place: u64,
    end: u64,
    kept: Cursor<Vec<u8>>,
}

impl Stream {
    /// The bytes from `place` to the end of its mebibyte.
    fn piece(&self) -> io::Result<Vec<u8>> {
        say("piece", json!({"of": self.number, "from": self.place}));
        let (answer, answered) = mpsc::channel();
        let piece = self.place..self.end.min((self.place / PIECE + 1) * PIECE);
        let answer = Box::new(move |_: Range<u64>, bytes| {
            let _ = answer.send(bytes);
        });
        let ended = || io::Error::other("the reader has ended");
        self.ask.send((piece, answer)).map_err(|_| ended())?;
        answered.recv().map_err(|_| ended())
    }

    /// Write all of it, until nobody reads the pipe any more.
    fn write(&mut self, mut pipe: io::PipeWriter) -> io::Result<()> {
        while self.place < self.end {
            let bytes = self.piece()?;
            pipe.write_all(&bytes)?;
            self.place += bytes.len() as u64;
        }
        Ok(())
    }
}

impl Read for Stream {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.kept.position() == self.kept.get_ref().len() as u64 && self.place < self.end {
            self.kept = Cursor::new(self.piece()?);
        }
        let read = self.kept.read(buffer)?;
        self.place += read as u64;
        Ok(read)
    }
}

/// How many threads write into a pipe.
static WRITERS: AtomicU64 = AtomicU64::new(0);

/// The same through a pipe that a thread keeps full. GIO reads it without a thread of its
/// own, on GTK's, as soon as there is something in it.
fn piped(mut stream: Stream) -> io::Result<gio::UnixInputStream> {
    let (end, writer) = io::pipe()?;
    let holds = pipe::fcntl_getpipe_size(&writer)?;
    say("a pipe", json!({"of": stream.number, "holds": holds}));
    WRITERS.fetch_add(1, Ordering::Relaxed);
    std::thread::spawn(move || {
        let why = stream.write(writer).err().map(|error| error.to_string());
        say(
            "written",
            json!({"of": stream.number, "to": stream.place, "why": why}),
        );
        WRITERS.fetch_sub(1, Ordering::Relaxed);
    });
    Ok(glib::Object::builder()
        .property("fd", end.into_raw_fd())
        .property("close-fd", true)
        .build())
}

/// Serve the page and the file on the view's own context, the file as a stream.
fn register(
    view: &WebView,
    way: String,
    page: String,
    policy: String,
    size: u64,
    ask: Sender<Ask>,
) {
    use webkit2gtk::{SecurityManagerExt, URISchemeRequestExt, WebContextExt, WebViewExt};
    let context = WebViewExt::context(&view.webview()).expect("a context");
    let manager = context.security_manager().expect("its manager");
    manager.register_uri_scheme_as_secure("clip");
    let last = AtomicU64::new(0);
    context.register_uri_scheme("clip", move |request| {
        let plain = |status, kind, headers: &[(&str, &str)], body: &str| {
            let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from(body.as_bytes()));
            finish(request, (status, kind, headers), &stream, body.len() as u64);
        };
        match request.path().as_deref() {
            Some("/") => plain(
                200,
                "text/html; charset=utf-8",
                &[("Content-Security-Policy", policy.as_str())],
                &page,
            ),
            Some("/file") => {
                let header = request.http_headers().and_then(|all| all.one("Range"));
                let range = match header.as_deref() {
                    None => Some(0..size),
                    header => asked(header, size),
                };
                let number = last.fetch_add(1, Ordering::Relaxed);
                say(
                    "asked for",
                    json!({"of": number, "range": header.as_deref()}),
                );
                let Some(Range { start, end }) = range else {
                    return plain(416, "text/plain", &[], "");
                };
                let stream = Stream {
                    number,
                    ask: ask.clone(),
                    place: start,
                    end,
                    kept: Cursor::default(),
                };
                let stream: gio::InputStream = match way.as_str() {
                    "stream" => gio::ReadInputStream::new(stream).upcast(),
                    _ => piped(stream).expect("a pipe").upcast(),
                };
                let part = format!("bytes {start}-{}/{size}", end - 1);
                let headers = [("Accept-Ranges", "bytes"), ("Content-Range", part.as_str())];
                let (status, headers) = match header {
                    None => (200, &headers[..1]),
                    Some(_) => (206, &headers[..]),
                };
                finish(
                    request,
                    (status, "video/mp4", headers),
                    &stream,
                    end - start,
                );
            }
            _ => plain(404, "text/plain", &[], ""),
        }
    });
}

fn finish(
    request: &webkit2gtk::URISchemeRequest,
    (status, kind, headers): (u32, &str, &[(&str, &str)]),
    stream: &impl IsA<gio::InputStream>,
    length: u64,
) {
    use webkit2gtk::{URISchemeRequestExt, URISchemeResponseExt};
    let response = webkit2gtk::URISchemeResponse::new(stream, length as i64);
    response.set_status(status, None);
    response.set_content_type(kind);
    let all = soup::MessageHeaders::new(soup::MessageHeadersType::Response);
    for (name, value) in headers {
        all.append(name, value);
    }
    response.set_http_headers(all);
    request.finish_with_response(&response);
}

/// As the player's page has it: the one range of a header, or the whole file when that
/// comes in one answer.
fn asked(header: Option<&str>, size: u64) -> Option<Range<u64>> {
    let Some(header) = header else {
        return (size <= media::Blocks::WHOLE).then_some(0..size);
    };
    let (first, last) = header.trim().strip_prefix("bytes=")?.split_once('-')?;
    let first = first.parse().ok()?;
    let end = match last {
        "" => size,
        last => last.parse::<u64>().ok()?.checked_add(1)?.min(size),
    };
    (first < end).then_some(first..end)
}

type Waiting = Arc<Mutex<HashMap<u64, (RequestAsyncResponder, bool)>>>;

/// Serve the page without its source, and the file in the ranges it fetches.
fn pieces(
    policy: String,
    size: u64,
    waiting: Waiting,
    ask: Sender<Ask>,
    teller: Sender<Told>,
) -> impl Fn(&str, Request<Vec<u8>>, RequestAsyncResponder) + 'static {
    let (page, last) = (PAGE.replace(SOURCE, ""), AtomicU64::new(0));
    move |_, request, answerer| {
        let plain = |status: u16| Response::builder().status(status);
        match request.uri().path() {
            "/" => answerer.respond(
                plain(200)
                    .header("Content-Type", "text/html; charset=utf-8")
                    .header("Content-Security-Policy", &policy)
                    .body(page.clone().into_bytes())
                    .unwrap(),
            ),
            "/file" => {
                let header = request.headers().get("range");
                let header = header.map(|header| header.to_str().unwrap_or_default());
                let Some(range) = asked(header, size) else {
                    say("refused a request", json!({"range": header}));
                    return answerer.respond(plain(416).body(Vec::new()).unwrap());
                };
                let number = last.fetch_add(1, Ordering::Relaxed);
                waiting
                    .lock()
                    .unwrap()
                    .insert(number, (answerer, header.is_some()));
                let teller = teller.clone();
                let answer = move |given, bytes| tell(&teller, Told::Bytes(number, given, bytes));
                let _ = ask.send((range, Box::new(answer)));
            }
            _ => answerer.respond(plain(404).body(Vec::new()).unwrap()),
        }
    }
}

struct Opened {
    view: WebView,
    size: u64,
    waiting: Waiting,
    cancel: StreamCancel,
    reader: JoinHandle<()>,
}

impl Opened {
    fn new(
        parent: &gtk::Box,
        way: &str,
        (client, record): (&Client, &Record),
        hang: Option<u64>,
        teller: &Sender<Told>,
    ) -> Self {
        let (ask, asks) = mpsc::channel::<Ask>();
        let cancel = StreamCancel::new();
        let reader = std::thread::spawn({
            let (client, record) = (client.clone(), record.clone());
            let (cancel, teller) = (cancel.clone(), teller.clone());
            move || {
                if let Err(error) = read(&client, &record, &asks, &cancel, hang, &teller) {
                    tell(&teller, Told::Unread(error));
                }
                tell(&teller, Told::Ended);
            }
        });
        assert!(PAGE.contains(SOURCE), "the player's page has changed");
        let policy = |more: &str| format!("default-src 'none'; style-src 'unsafe-inline'; {more}");
        let size = record.bytes;
        let about = json!({"way": way, "size": size, "hangs": hang.is_some(), "seconds": record.duration_ms as f64 / 1000.0});
        let waiting = Waiting::default();
        let said = teller.clone();
        let builder = WebViewBuilder::new()
            .with_focused(false)
            .with_incognito(true)
            .with_devtools(false)
            .with_clipboard(false)
            .with_navigation_handler(|address| address == "clip://video/")
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_permission_handler(|_| wry::PermissionResponse::Deny)
            .with_download_started_handler(|_, _| false)
            .with_initialization_script(PLAYER)
            .with_initialization_script(format!("const ABOUT = {about};\n{TRIAL}"))
            .with_ipc_handler(move |request: Request<String>| {
                let word = request.body();
                let word = serde_json::from_str(word).unwrap_or_else(|_| json!({"name": word}));
                let _ = said.send(Told::Said(word));
            });
        let view = if way != "data" {
            let view = builder.build_gtk(parent).expect("a web view");
            let policy = policy("media-src clip:");
            // What a way sets stands before the source, as WebKit chooses once for all.
            let about = match way {
                "metadata" | "whole" => r#"preload="metadata""#,
                "loop" => r#"preload="auto" loop"#,
                _ => r#"preload="auto""#,
            };
            let page = PAGE.replace(SOURCE, "").replace(r#"preload="auto""#, about);
            let page = page.replace("></video>", &format!(" {SOURCE}></video>"));
            assert!(page.contains(about) && page.contains(SOURCE), "{page}");
            register(&view, way.to_owned(), page, policy, size, ask);
            view
        } else {
            let policy = policy("media-src data:; connect-src clip:");
            let serve = pieces(policy, size, waiting.clone(), ask, teller.clone());
            builder
                .with_asynchronous_custom_protocol("clip".into(), serve)
                .build_gtk(parent)
                .expect("a web view")
        };
        configure(&view);
        view.load_url("clip://video/").expect("the page");
        Self {
            view,
            size,
            waiting,
            cancel,
            reader,
        }
    }

    /// As the player's page answers.
    fn answer(&self, number: u64, given: &Range<u64>, bytes: Vec<u8>) {
        let Some((answerer, ranged)) = self.waiting.lock().unwrap().remove(&number) else {
            return;
        };
        let mut response = Response::builder()
            .header("Content-Type", "video/mp4")
            .header("Accept-Ranges", "bytes");
        if ranged {
            let range = format!("bytes {}-{}/{}", given.start, given.end - 1, self.size);
            response = response.status(206).header("Content-Range", range);
        }
        answerer.respond(response.body(bytes).unwrap());
    }
}

/// What `configure_linux` of the app sets.
fn configure(view: &WebView) {
    use webkit2gtk::{HardwareAccelerationPolicy, SettingsExt, WebContextExt, WebViewExt};
    let native = view.webview();
    native.connect_web_process_terminated(|_, why| {
        say(
            "the page's process ended",
            json!({"why": format!("{why:?}")}),
        );
    });
    let context = WebViewExt::context(&native).expect("a context");
    assert!(context.is_sandbox_enabled(), "no sandbox");
    let settings = WebViewExt::settings(&native).expect("settings");
    settings.set_enable_webrtc(false);
    settings.set_enable_fullscreen(false);
    settings.set_enable_dns_prefetching(false);
    settings.set_enable_hyperlink_auditing(false);
    settings.set_allow_file_access_from_file_urls(false);
    settings.set_allow_universal_access_from_file_urls(false);
    settings.set_javascript_can_access_clipboard(false);
    settings.set_javascript_can_open_windows_automatically(false);
    if std::env::var_os("LIBGL_ALWAYS_SOFTWARE").is_some_and(|value| value == "1") {
        settings.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Never);
    }
}

/// The loop, and how long it kept the thread that would draw the app.
struct Turns {
    /// None for GTK's own loop.
    period: Option<Duration>,
    told: Receiver<Told>,
    last: Option<Instant>,
    longest: Duration,
    gap: Duration,
    count: u32,
    slow: u32,
}

impl Turns {
    fn busy(&mut self, begun: Instant) {
        let took = begun.elapsed();
        self.longest = self.longest.max(took);
        self.count += 1;
        self.slow += u32::from(took > Duration::from_millis(50));
    }

    /// Turn GTK until what `until` waits for was said, or `limit` has passed.
    fn follow(
        &mut self,
        opened: Option<&Opened>,
        limit: Duration,
        until: impl Fn(&str) -> bool,
    ) -> bool {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            let Some(period) = self.period else {
                gtk::main_iteration_do(true);
                while let Ok(told) = self.told.try_recv() {
                    if self.hear(told, opened, &until) {
                        return true;
                    }
                }
                continue;
            };
            // As `pump_linux`: this long without a page.
            let period = opened.map_or(Duration::from_millis(250), |_| period);
            let tick = Instant::now() + period;
            // What the reader has reaches the page at once, as in the app.
            while let Some(left) = tick.checked_duration_since(Instant::now()) {
                let Ok(told) = self.told.recv_timeout(left) else {
                    break;
                };
                if self.hear(told, opened, &until) {
                    return true;
                }
            }
            let begun = Instant::now();
            if let Some(last) = self.last.replace(begun) {
                self.gap = self.gap.max(begun - last);
            }
            trapped(|| {
                for _ in 0..64 {
                    if !gtk::events_pending() || begun.elapsed() >= Duration::from_millis(2) {
                        break;
                    }
                    gtk::main_iteration_do(false);
                }
            });
            self.busy(begun);
        }
        false
    }

    fn hear(&mut self, told: Told, opened: Option<&Opened>, until: &impl Fn(&str) -> bool) -> bool {
        match told {
            Told::Bytes(number, given, bytes) => {
                let begun = Instant::now();
                if let Some(opened) = opened {
                    opened.answer(number, &given, bytes);
                }
                self.busy(begun);
                false
            }
            Told::Hangs => until("hangs"),
            Told::Ended => until("ended"),
            Told::Unread(error) => {
                say("unread", json!({"why": format!("{error:?}")}));
                false
            }
            Told::Said(more) => {
                let name = more["name"].as_str().unwrap_or("nothing").to_owned();
                say(&name, more);
                until(&name)
            }
        }
    }

    /// Close as the app does, and say how long it took until the reader had ended too.
    fn close(&mut self, opened: Opened, name: &str) {
        say("closing", Value::Null);
        let begun = Instant::now();
        let Opened {
            view,
            cancel,
            reader,
            waiting,
            ..
        } = opened;
        cancel.stop();
        trapped(|| drop(view));
        drop(waiting);
        let view = ms(begun.elapsed());
        let ended = reader.is_finished()
            || self.follow(None, Duration::from_secs(4), |name| name == "ended");
        let took = ms(begun.elapsed());
        let writers = WRITERS.load(Ordering::Relaxed);
        say(
            name,
            json!({"view": view, "all": took, "reader": ended, "writers": writers}),
        );
    }
}

pub fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [ready, way, period, clip] = arguments.as_slice() else {
        panic!("READY WAY LOOP CLIP");
    };
    let ready: Value = serde_json::from_slice(&std::fs::read(ready).unwrap()).unwrap();
    let home = ready["environment"]["HOME"].as_str().unwrap();
    let shown = Command::new(format!("{home}/.local/bin/agent-interface"))
        .args(["profiles", "show", "--json", "--", "0a1b2c3d4e5f"])
        .output()
        .unwrap();
    let connection = Profile::parse(&shown.stdout).unwrap().connect().unwrap();
    let client = Client::bound(connection);
    let ends = format!("/{clip}.mp4");
    let clips = ready["videos"].as_array().unwrap();
    let clip = clips
        .iter()
        .find(|video| video["file"].as_str().unwrap().ends_with(&ends))
        .expect("the clip");
    let id = clip["id"].as_u64();
    let page = client.list(&Query::default(), None, 50, &StreamCancel::new());
    let mut records = page.unwrap().items.into_iter();
    let record = records.find(|record| Some(record.id) == id).unwrap();

    gtk::gdk::set_allowed_backends("x11");
    gtk::init().unwrap();
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_default_size(960, 600);
    let parent = gtk::Box::new(gtk::Orientation::Vertical, 0);
    window.add(&parent);
    window.show_all();
    let (teller, told) = mpsc::channel();
    let mut turns = Turns {
        period: period.parse().ok().map(Duration::from_millis),
        told,
        last: None,
        longest: Duration::ZERO,
        gap: Duration::ZERO,
        count: 0,
        slow: 0,
    };
    // So that the limits below are seen in GTK's own loop too.
    glib::timeout_add_local(Duration::from_millis(100), || glib::ControlFlow::Continue);
    let webkit = wry::webview_version().unwrap();
    say(
        "ready",
        json!({"webkit": webkit, "bytes": record.bytes, "title": record.title}),
    );
    turns.follow(None, Duration::from_millis(800), |_| false);

    say("opening", Value::Null);
    let opened = Opened::new(&parent, way, (&client, &record), None, &teller);
    (turns.last, turns.longest, turns.gap) = (None, Duration::ZERO, Duration::ZERO);
    (turns.count, turns.slow) = (0, 0);
    let done = |name: &str| matches!(name, "measured" | "broken" | "the page's process ended");
    if !turns.follow(Some(&opened), Duration::from_secs(120), done) {
        say(
            "broken",
            json!({"why": "it did not come to its end within 120 s"}),
        );
    }
    say(
        "turns",
        json!({"longest": ms(turns.longest), "gap": ms(turns.gap), "count": turns.count, "over 50 ms": turns.slow}),
    );
    let piped = !matches!(way.as_str(), "data" | "stream");
    if piped {
        // Asked for a part it has not, and then not read: the pipe is full when it closes.
        let video = "document.querySelector('video')";
        let script = format!("{video}.pause(); {video}.currentTime = {video}.duration * 0.2");
        let _ = opened.view.evaluate_script(&script);
        turns.follow(Some(&opened), Duration::from_millis(600), |_| false);
        std::thread::sleep(Duration::from_millis(300));
        let writers = WRITERS.load(Ordering::Relaxed);
        say("a full pipe", json!({"writers": writers}));
    }
    turns.close(opened, "closed");
    if way == "data" {
        return;
    }
    // Memory is looked at 2 and 5 s after closing.
    turns.follow(None, Duration::from_millis(5500), |_| false);
    if piped {
        let writers = WRITERS.load(Ordering::Relaxed);
        return say("end", json!({"writers": writers}));
    }

    let hang = Some(3 * 1024 * 1024);
    let opened = Opened::new(&parent, way, (&client, &record), hang, &teller);
    let hangs = turns.follow(Some(&opened), Duration::from_secs(10), |name| {
        name == "hangs"
    });
    say("the reader hangs", json!({"it": hangs}));
    let _ = opened
        .view
        .evaluate_script("document.querySelector('video').currentTime = 30");
    turns.follow(Some(&opened), Duration::from_millis(400), |_| false);
    turns.close(opened, "closed while it hangs");
    turns.follow(None, Duration::from_millis(1500), |_| false);
    say("end", Value::Null);
}
