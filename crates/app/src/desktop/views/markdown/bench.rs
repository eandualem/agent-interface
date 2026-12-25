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
    /// Whether the next frame gathers the words of the texts, before it draws.
    gather: Cell<bool>,
    /// Texts that the next frame parses for their words only.
    learn: Cell<Vec<String>>,
    /// The ms that took.
    learned: Cell<f64>,
}

impl Page {
    /// Build a text once more to learn its words. Only within a frame, as in a
    /// chat: GPUI never frees what is built outside one, and while that piled up
    /// a few coloured frames took 4 to 16 ms longer than plain ones.
    fn gather_words(&self, blocks: &[Block], cx: &mut Context<Self>) {
        black_box(selection::words(self, || render(blocks, self, cx)));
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
            for blocks in &page.texts {
                page.gather_words(blocks, cx);
            }
        }
        let learn = page.learn.take();
        if !learn.is_empty() {
            let start = Instant::now();
            for text in &learn {
                page.gather_words(&parse_with(text, false, page.left), cx);
            }
            page.learned.set(start.elapsed().as_secs_f64() * 1e3);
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
            learn: Cell::default(),
            learned: Cell::default(),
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
        self.cx.run_until_parked();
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
                page.gather.set(true);
                cx.notify();
            });
        });
        let left = self.page.read_with(&self.cx, |page, _| page.left);
        assert_eq!(self.code()[2] > 0, left > 0, "over the limit");
        time
    }

    /// Time what a chat does once for every message of a page, also those out
    /// of sight, before it draws the first. The rest of that frame does not count.
    fn learn(&mut self, texts: &[String]) -> f64 {
        self.sample(|page, _, cx| {
            page.update(cx, |page, cx| {
                page.learn.set(texts.to_vec());
                cx.notify();
            });
        });
        let time = self.page.read_with(&self.cx, |page, _| page.learned.take());
        assert!(time > 0.0, "nothing was learned");
        time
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
            // No line of those above comes again, or it would be shaped already.
            compare("the first frame", samples, &mut pages, |bench, n| {
                let first = samples + (n + 1) * lines;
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
