//! What a frame takes that shows a block of code, in one colour and in the
//! colours of its language, with the real fonts of the system but without a
//! screen, so without the time of the graphics card:
//!
//! ```sh
//! cargo test --release -p agent-interface-app -- --exact \
//!     desktop::views::markdown::bench::frames --ignored --nocapture
//! ```
//!
//! The colours may add at most 1 ms in 99 of 100 cases to a frame of a text
//! that did not change, and 4 ms to the first one of a new text, to a page of a
//! chat before it is drawn, and to a selection in one line of 16 KB.

use std::{cell::Cell, hint::black_box, sync::Arc, time::Instant};

use gpui::{
    AnyWindowHandle, App, Entity, HeadlessAppContext, MouseButton, MouseDownEvent, MouseMoveEvent,
    PlatformInput, PlatformTextSystem, ScrollDelta, ScrollHandle, ScrollWheelEvent, Window, canvas,
    point, size,
};

use super::{selection::Selection, *};

type Line = fn(usize) -> String;

/// A name of six letters, another one for each number below 512,000.
fn name(n: usize) -> String {
    [6400, 80, 1]
        .into_iter()
        .flat_map(|part| {
            let syllable = n / part % 80;
            [b"bdfghklmnprstvwz"[syllable / 5], b"aeiou"[syllable % 5]]
        })
        .map(char::from)
        .collect()
}

/// A line of Rust. No two are the same, or the second would be shaped already.
/// Each tenth is as long, and one in ten is too long for the page.
fn rust(n: usize) -> String {
    let (name, few) = (name(n), 10 + n % 90);
    match n % 10 {
        0 => format!("/// What {name} does when it has come to its quay.\n"),
        1 => format!("pub fn {name}(from: &Quay, to: &mut Quay) -> Result<Ferry, Error> {{\n"),
        2 => format!(
            "    let {name} = harbour.quays().iter().find(|quay| quay.seats() > {few}).ok_or_else(|| Error::NoQuay(\"{name}\"))?;\n"
        ),
        3 => format!("    if {name}.seats() < {few} && !{name}.is_full() {{\n"),
        4 => format!("        return Err(Error::Full {{ ferry: \"{name}\", seats: {few} }});\n"),
        5 => format!("    }} // {name}\n"),
        6 => format!("    for boat in from.{name}().iter().take({few}) {{ to.push(boat); }}\n"),
        7 => format!("    // The boats that wait for {name}, {few} of them at most.\n"),
        8 => format!("    Ok(Ferry {{ {name}, left: Instant::now(), seats: {few} }})\n"),
        _ => format!("}} // {name}\n"),
    }
}

/// The same for TypeScript.
fn typescript(n: usize) -> String {
    let (name, few) = (name(n), 10 + n % 90);
    match n % 10 {
        0 => format!("/** What {name} does when it has come to its quay. */\n"),
        1 => format!("export async function {name}(from: Quay): Promise<Ferry | null> {{\n"),
        2 => format!("  const {name} = await harbour.next({{ seats: {few}, by: \"{name}\" }});\n"),
        3 => format!("  if (!{name} || {name}.seats < {few}) {{\n"),
        4 => format!("    throw new Error(`No seats on ${{{name}.name}} for {few}`);\n"),
        5 => format!("  }} // {name}\n"),
        6 => format!(
            "  const names = from.{name}.filter((boat) => boat.seats > {few}).map((boat) => boat.name.trim()).join(\", \");\n"
        ),
        7 => format!("  // The boats that wait for {name}, {few} of them at most.\n"),
        8 => format!("  return {{ ...{name}, names, left: Date.now() - {few} }};\n"),
        _ => format!("}} // {name}\n"),
    }
}

/// How many of these lines are at most so many bytes.
fn fit(line: Line, most: usize) -> usize {
    let sizes = (0..).scan(0, |size, n| {
        *size += line(n).len();
        Some(*size)
    });
    sizes.take_while(|size| *size <= most).count()
}

/// A block of code between paragraphs that are there to scroll.
fn text(fence: &str, line: Line, lines: Range<usize>) -> String {
    let words = |first: usize| -> String {
        let names = (first..first + 8).map(name);
        names
            .map(|name| format!("The ferry {name} leaves when all have come on board.\n\n"))
            .collect()
    };
    let (above, below) = (words(300_000 + lines.start), words(300_008 + lines.start));
    let code: String = lines.map(line).collect();
    format!("{above}```{fence}\n{code}```\n\n{below}")
}

/// A block of code that is one line, as JSON is often pasted.
fn json() -> String {
    let entry = |n| {
        let (name, few) = (name(n), 10 + n % 90);
        format!("{{\"name\":\"{name}\",\"seats\":{few},\"open\":true,\"quays\":[{few},2.5]}},")
    };
    let line: String = (0..COLOURED / entry(0).len() - 1).map(entry).collect();
    format!("```json\n[{line}null]\n```\n")
}

/// A view that shows one text below another, each as the readers do.
struct Page {
    /// How much of the code in each text is coloured.
    left: usize,
    texts: Vec<Vec<Block>>,
    selection: RefCell<Selection>,
    scroll: ScrollHandle,
    frames: Rc<Cell<usize>>,
    /// Whether the next frame gathers the words, as that of a chat does.
    gather: Cell<bool>,
    /// What gathering them took, in ms.
    gathered: Cell<f64>,
}

impl Page {
    /// Build each text once more, to learn its words.
    fn gather_words(&self, cx: &mut Context<Self>) {
        let start = Instant::now();
        for blocks in &self.texts {
            black_box(selection::words(self, || render(blocks, self, cx)));
        }
        self.gathered.set(start.elapsed().as_secs_f64() * 1e3);
    }
}

impl Selectable for Page {
    fn selection(&self) -> &RefCell<Selection> {
        &self.selection
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = &*self;
        if page.gather.take() {
            page.gather_words(cx);
        }
        let texts = selection::blocks(page, cx, |cx| {
            let texts = page.texts.iter().map(|blocks| render(blocks, page, cx));
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .children(texts)
        });
        let frames = page.frames.clone();
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .id("page")
                    .size_full()
                    .p(px(24.0))
                    .scrolls_y()
                    .track_scroll(&page.scroll)
                    .child(texts),
            )
            .child(selection::events(cx))
            .child(canvas(
                |_, _, _| (),
                move |_, (), _, _| frames.set(frames.get() + 1),
            ))
    }
}

struct Bench {
    page: Entity<Page>,
    window: AnyWindowHandle,
    scroll: ScrollHandle,
    frames: Rc<Cell<usize>>,
    /// Frames drawn beyond one for each sample.
    more: usize,
    /// Last, as nothing of it may be held when it goes.
    cx: HeadlessAppContext,
}

impl Bench {
    /// The texts in a window of their own, drawn once.
    fn new(fonts: &Arc<dyn PlatformTextSystem>, texts: &[String], left: usize) -> Self {
        let mut cx = HeadlessAppContext::with_platform(fonts.clone(), Arc::new(()), || Ok(None));
        let (scroll, frames) = (ScrollHandle::new(), Rc::new(Cell::new(0)));
        let page = cx.new(|_| Page {
            left,
            texts: parsed(texts, left),
            selection: RefCell::default(),
            scroll: scroll.clone(),
            frames: frames.clone(),
            gather: Cell::default(),
            gathered: Cell::default(),
        });
        let root = page.clone();
        let window = cx
            .open_window(size(px(760.0), px(700.0)), |_, _| root)
            .unwrap();
        cx.run_until_parked();
        Self {
            page,
            window: window.into(),
            scroll,
            frames,
            more: 0,
            cx,
        }
    }

    /// The lines, bytes and spans of its code.
    fn code(&self) -> [usize; 3] {
        self.page.read_with(&self.cx, |page, _| {
            let mut all = [0; 3];
            for block in page.texts.iter().flatten() {
                if let Block::Code(code) = block {
                    all[0] += code.text.lines().count();
                    all[1] += code.text.len();
                    all[2] += code.spans.len();
                }
            }
            all
        })
    }

    /// Time what `work` does and the frame that follows from it.
    fn sample(&mut self, work: impl FnOnce(&Entity<Page>, &mut Window, &mut App)) -> f64 {
        let time = self.timed(work);
        self.cx.run_until_parked();
        time
    }

    /// [`Bench::sample`] without what the app does after the frame.
    fn timed(&mut self, work: impl FnOnce(&Entity<Page>, &mut Window, &mut App)) -> f64 {
        let before = self.frames.get();
        let start = Instant::now();
        let page = &self.page;
        self.cx
            .update_window(self.window, |_, window, cx| work(page, window, cx))
            .unwrap();
        let time = start.elapsed().as_secs_f64() * 1e3;
        let drawn = self.frames.get() - before;
        assert!(drawn > 0, "nothing was drawn");
        self.more += drawn - 1;
        time
    }

    fn send(&mut self, event: PlatformInput) -> f64 {
        self.sample(|_, window, cx| {
            window.dispatch_event(event, cx);
        })
    }

    fn wheel(&mut self, down: f32) -> f64 {
        self.send(PlatformInput::ScrollWheel(ScrollWheelEvent {
            position: point(px(300.0), px(200.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-down))),
            ..Default::default()
        }))
    }

    /// Other texts in place of those before. A chat builds a new message once
    /// more, to learn its words; other readers do not, so for them this is at
    /// worst too much.
    fn show(&mut self, texts: &[String]) -> f64 {
        let time = self.sample(|page, _, cx| {
            page.update(cx, |page, cx| {
                page.texts = parsed(texts, page.left);
                let page = &*page;
                for blocks in &page.texts {
                    black_box(selection::words(page, || render(blocks, page, cx)));
                }
                cx.notify();
            });
        });
        let left = self.page.read_with(&self.cx, |page, _| page.left);
        assert_eq!(self.code()[2] > 0, left > 0, "over the limit");
        time
    }

    /// [`Bench::show`] in parts, with the words gathered within the frame or,
    /// as there, before it: the whole time, parsing, the words and the rest, in
    /// ms. Where [`linux`] tells more, also the page faults, the ms of waiting
    /// and the MiB before and after.
    fn first(&mut self, texts: &[String], within: bool) -> Vec<f64> {
        let mut parsing = 0.0;
        let before = linux();
        let time = self.timed(|page, _, cx| {
            page.update(cx, |page, cx| {
                let start = Instant::now();
                page.texts = parsed(texts, page.left);
                parsing = start.elapsed().as_secs_f64() * 1e3;
                if within {
                    page.gather.set(true);
                } else {
                    page.gather_words(cx);
                }
                cx.notify();
            });
        });
        let after = linux();
        self.cx.run_until_parked();
        let (coloured, words) = self
            .page
            .read_with(&self.cx, |page, _| (page.left > 0, page.gathered.take()));
        assert!(words > 0.0, "no words were gathered");
        assert_eq!(self.code()[2] > 0, coloured, "over the limit");
        let mut frame = vec![time, parsing, words, time - parsing - words];
        if let Some((before, after)) = before.zip(after) {
            let [faults, waited, held] = before;
            frame.extend([after[0] - faults, after[1] - waited, held, after[2]]);
        }
        frame
    }

    /// Time what a chat does once for every message of a page, also those out
    /// of sight, before it draws the first.
    fn learn(&mut self, texts: &[String]) -> f64 {
        self.page.update(&mut self.cx, |page, cx| {
            let page = &*page;
            let start = Instant::now();
            for text in texts {
                let blocks = parse_with(text, false, page.left);
                black_box(selection::words(page, || render(&blocks, page, cx)));
            }
            start.elapsed().as_secs_f64() * 1e3
        })
    }
}

fn parsed(texts: &[String], left: usize) -> Vec<Vec<Block>> {
    let texts = texts.iter();
    texts.map(|text| parse_with(text, false, left)).collect()
}

/// The texts on a plain page and on a coloured one.
fn both(
    fonts: &Arc<dyn PlatformTextSystem>,
    what: &str,
    texts: &[String],
    left: usize,
) -> [Bench; 2] {
    let pages = [0, left].map(|left| Bench::new(fonts, texts, left));
    println!("{what}: {}", holds(&pages));
    pages
}

/// What the two pages hold, which is the same but for the colours.
fn holds(pages: &[Bench; 2]) -> String {
    let [plain, coloured] = pages.each_ref().map(Bench::code);
    assert_eq!(plain, [coloured[0], coloured[1], 0]);
    assert!(coloured[2] > 0, "over the limit");
    let [lines, bytes, spans] = coloured;
    format!("{lines} lines, {bytes} bytes and {spans} spans of code")
}

/// The same frames of the plain and the coloured page in turns, so that what
/// else the machine does meets both.
fn compare(
    what: &str,
    samples: usize,
    pages: &mut [Bench; 2],
    mut frame: impl FnMut(&mut Bench, usize) -> f64,
) {
    let mut times = [Vec::new(), Vec::new()];
    for n in 0..samples {
        for side in [n % 2, 1 - n % 2] {
            times[side].push(frame(&mut pages[side], n));
        }
    }
    // Frame by frame, or the few that cost more are lost among other slow ones.
    let pairs = times[0].iter().zip(&times[1]);
    let mut added: Vec<f64> = pairs.map(|(plain, coloured)| coloured - plain).collect();
    let sorted = |times: &mut [f64], parts: [usize; 3]| {
        times.sort_by(f64::total_cmp);
        parts.map(|part| times[samples * part / 100 - 1])
    };
    let [plain, coloured] = times.map(|mut times| sorted(&mut times, [50, 99, 100]));
    let added = sorted(&mut added, [50, 99, 1]);
    println!(
        "  {what}: plain {:.2}, {:.2}, {:.2}; coloured {:.2}, {:.2}, {:.2}; added {:+.2}, {:+.2}, {:+.2}",
        plain[0],
        plain[1],
        plain[2],
        coloured[0],
        coloured[1],
        coloured[2],
        added[0],
        added[1],
        added[2]
    );
    let more = pages
        .each_mut()
        .map(|bench| std::mem::take(&mut bench.more));
    if more != [0, 0] {
        println!("    frames drawn beyond one a sample: {more:?}");
    }
}

/// Down for 40 frames and up again.
fn scroll(samples: usize, pages: &mut [Bench; 2]) {
    assert!(pages[0].scroll.max_offset().y > px(500.0));
    compare("a small scroll", samples, pages, |bench, n| {
        bench.wheel(if n / 40 % 2 == 0 { 12.5 } else { -12.5 })
    });
}

/// From the top of the page to what is in sight halfway down. The end stops
/// anywhere in a word and is on another line each time, or the text would be
/// shaped already.
fn drag(samples: usize, pages: &mut [Bench; 2]) {
    for bench in pages.iter_mut() {
        if bench.scroll.offset().y != px(0.0) {
            bench.wheel(-1e6);
        }
        bench.send(PlatformInput::MouseDown(MouseDownEvent {
            position: point(px(300.0), px(42.0)),
            click_count: 1,
            ..Default::default()
        }));
        bench.wheel(f32::from(bench.scroll.max_offset().y) / 2.0);
    }
    compare("a selection dragged", samples, pages, |bench, n| {
        bench.send(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(
                px((100 + n * 37 % 400) as f32),
                px((50 + n * 53 % 600) as f32),
            ),
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        }))
    });
}

#[test]
#[ignore = "a --release timing benchmark with the fonts of the system"]
fn frames() {
    #[cfg(target_os = "linux")]
    let platform = gpui_linux::linux_platform(gpui::WindowingModes::HEADLESS);
    #[cfg(target_os = "linux")]
    let fonts = platform.text_system();
    #[cfg(target_os = "macos")]
    let fonts: Arc<dyn PlatformTextSystem> = Arc::new(gpui_apple::AppleTextSystem::new());
    let start = Instant::now();

    // Without real fonts every letter is as wide, and colours cost nothing.
    let system = gpui::TextSystem::new(fonts.clone());
    for family in [&tokens().font.ui, &tokens().font.mono] {
        let font = system.resolve_font(&gpui::font(family.clone()));
        let found = system.get_font_for_id(font).map(|font| font.family);
        let [i, m] = ['i', 'm'].map(|letter| system.advance(font, px(12.0), letter).unwrap());
        println!(
            "font {family}: {found:?}, i {:?} and m {:?} wide",
            i.width, m.width
        );
    }

    println!("milliseconds a frame: the middle one, 99th of 100, the slowest");
    println!("added to the same frame by the colours: the middle one, 99th of 100, the 1st");
    let languages: [(&str, Line); 2] = [("rust", rust), ("ts", typescript)];
    for (fence, line) in languages {
        // Whole tens of lines have the same size wherever they start, so they
        // stay under the limit. The last one is over it, to see how the time
        // grows.
        for (lines, left, samples) in [
            (50, COLOURED, 500),
            (fit(line, COLOURED) / 10 * 10, COLOURED, 500),
            (1000, usize::MAX, 100),
        ] {
            let all = [text(fence, line, 0..lines)];
            let mut pages = both(&fonts, fence, &all, left);
            compare("parsed, not drawn", samples, &mut pages, |bench, _| {
                bench.learn(&all)
            });
            compare("nothing changed", samples, &mut pages, |bench, _| {
                bench.sample(|page, _, cx| page.update(cx, |_, cx| cx.notify()))
            });
            scroll(samples, &mut pages);
            drag(samples, &mut pages);
            // Another line comes last each time.
            compare("a line more", samples, &mut pages, |bench, n| {
                bench.show(&[text(fence, line, n..n + lines - 1)]);
                bench.show(&[text(fence, line, n..n + lines)])
            });
            compare("the first frame", samples, &mut pages, |bench, n| {
                let first = (n + 1) * lines;
                bench.show(&[text(fence, line, first..first + lines)])
            });
            println!("  at last {}", holds(&pages));
        }
    }

    // Each text has its own limit. Those of a page have no line in common.
    let many = |texts: Range<usize>, bytes: usize| -> Vec<String> {
        let one = |n: usize| {
            let (fence, line) = languages[n % 2];
            text(fence, line, n * 80..n * 80 + fit(line, bytes))
        };
        texts.map(one).collect()
    };
    let review = many(0..8, 2 * 1024);
    let mut pages = both(&fonts, "a review of 8 texts", &review, COLOURED);
    scroll(500, &mut pages);

    let chat = many(0..25, 4 * 1024);
    let mut pages = both(&fonts, "a chat of 25 messages", &chat, COLOURED);
    compare("all parsed, not drawn", 500, &mut pages, |bench, n| {
        bench.learn(&many((n + 1) * 25..(n + 2) * 25, 4 * 1024))
    });

    let mut pages = both(&fonts, "one line of JSON", &[json()], COLOURED);
    drag(500, &mut pages);
    println!("all of it took {:.0} s", start.elapsed().as_secs_f64());
}

/// The page faults of this thread so far, the ms it was ready but had to wait
/// for a processor, and the MiB the process holds, in pages of 4 KiB.
fn linux() -> Option<[f64; 3]> {
    let read = |file: &str| std::fs::read_to_string(format!("/proc/{file}")).ok();
    let field =
        |text: &str, n: usize| -> Option<f64> { text.split_whitespace().nth(n)?.parse().ok() };
    let stat = read("thread-self/stat")?;
    // Behind the name of the thread, which may hold blanks.
    let stat = stat.rsplit_once(')')?.1;
    let faults = field(stat, 7)? + field(stat, 9)?;
    let waited = field(&read("thread-self/schedstat")?, 1)? / 1e6;
    let held = field(&read("self/statm")?, 1)? / 256.0;
    Some([faults, waited, held])
}

/// What [`Bench::first`] measured, in words.
fn told(frame: &[f64]) -> String {
    let [whole, parsing, words, rest] = [0, 1, 2, 3].map(|part| frame[part]);
    let times =
        format!("{whole:.2} whole, {parsing:.2} parsing, {words:.2} words, {rest:.2} the rest");
    let &[faults, waited, before, after] = &frame[4..] else {
        return times;
    };
    format!("{times}; {faults} faults, {waited:.2} waiting, {before:.1} to {after:.1} MiB")
}

/// Frames of both pages in turns, as in [`compare`], but in parts.
fn in_parts(
    samples: usize,
    pages: &mut [Bench; 2],
    mut frame: impl FnMut(&mut Bench, usize) -> Vec<f64>,
) -> [Vec<Vec<f64>>; 2] {
    let mut frames = [Vec::new(), Vec::new()];
    for n in 0..samples {
        for side in [n % 2, 1 - n % 2] {
            frames[side].push(frame(&mut pages[side], n));
        }
    }
    frames
}

/// What the colours added to each of these frames and its number, the least
/// first.
fn increases(what: &str, frames: &[Vec<Vec<f64>>; 2]) -> Vec<(f64, usize)> {
    let pairs = frames[0].iter().zip(&frames[1]);
    let increases = pairs.map(|(plain, coloured)| coloured[0] - plain[0]);
    let mut added: Vec<(f64, usize)> = increases.zip(0..).collect();
    added.sort_by(|a, b| a.0.total_cmp(&b.0));
    let samples = added.len();
    let [middle, most, least] = [50, 99, 1].map(|part| added[samples * part / 100 - 1].0);
    let over = added.iter().filter(|(added, _)| *added > 4.0).count();
    println!(
        "  {what}: added {middle:+.2}, {most:+.2}, {least:+.2}; {over} of {samples} over 4 ms"
    );
    added
}

/// Why a few first frames take much longer with colours. [`Bench::show`]
/// gathers the words before the frame, where GPUI never frees what is built. A
/// chat does so within it. That way comes first and again last, when all that
/// was not freed is still there.
///
/// The slow frames came late in [`frames`], so its steps from the scrolling on
/// come before the first frames here too, on the same pages. They gather the
/// words where their round does. What gathers them before the frame in every
/// round, [`Bench::learn`], is left out.
#[test]
#[ignore = "a --release timing benchmark with the fonts of the system"]
fn first_frames() {
    #[cfg(target_os = "linux")]
    let platform = gpui_linux::linux_platform(gpui::WindowingModes::HEADLESS);
    #[cfg(target_os = "linux")]
    let fonts = platform.text_system();
    #[cfg(target_os = "macos")]
    let fonts: Arc<dyn PlatformTextSystem> = Arc::new(gpui_apple::AppleTextSystem::new());
    let start = Instant::now();
    let held = |when: &str| {
        if let Some([.., held]) = linux() {
            println!("  the process holds {held:.1} MiB {when}");
        }
    };

    let samples = 500;
    let sides = ["plain", "coloured"];
    let languages: [(&str, Line); 2] = [("rust", rust), ("ts", typescript)];
    println!("milliseconds a frame; added by the colours: the middle one, 99th of 100, the 1st");
    for (round, within) in [(1, true), (2, false), (3, true)] {
        let place = if within { "within" } else { "before" };
        println!("round {round}, the words gathered {place} the frame");
        for (fence, line) in languages {
            let lines = fit(line, COLOURED) / 10 * 10;
            let mut pages = both(&fonts, fence, &[text(fence, line, 0..lines)], COLOURED);
            held("at the start");
            scroll(samples, &mut pages);
            drag(samples, &mut pages);
            let more = in_parts(samples, &mut pages, |bench, n| {
                bench.first(&[text(fence, line, n..n + lines - 1)], within);
                bench.first(&[text(fence, line, n..n + lines)], within)
            });
            increases("a line more", &more);

            held("before the first frames");
            let frames = in_parts(samples, &mut pages, |bench, n| {
                let first = (n + 1) * lines;
                bench.first(&[text(fence, line, first..first + lines)], within)
            });
            held("after them");
            let added = increases("the first frame", &frames);

            println!("  the largest increases");
            for (added, n) in added.iter().rev().take(10) {
                println!("    sample {n}: {added:+.2}");
                for (side, frames) in sides.iter().zip(&frames) {
                    println!("      {side}: {}", told(&frames[*n]));
                }
            }
            for (side, frames) in sides.iter().zip(&frames) {
                let middle = |part: usize| {
                    let mut all: Vec<f64> = frames.iter().map(|frame| frame[part]).collect();
                    all.sort_by(f64::total_cmp);
                    all[samples / 2 - 1]
                };
                let middle: Vec<f64> = (0..frames[0].len()).map(middle).collect();
                println!("  {side}, the middle of each: {}", told(&middle));
                let mut slowest: Vec<usize> = (0..samples).collect();
                slowest.sort_by(|a, b| frames[*b][0].total_cmp(&frames[*a][0]));
                for n in &slowest[..10] {
                    println!("    sample {n}: {}", told(&frames[*n]));
                }
            }
            let more = pages.each_ref().map(|bench| bench.more);
            println!(
                "  at last {}; frames beyond one a sample: {more:?}",
                holds(&pages)
            );
        }
    }
    println!("all of it took {:.0} s", start.elapsed().as_secs_f64());
}
