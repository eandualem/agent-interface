//! What a frame takes that shows a block of code, in one colour and in the
//! colours of its language, with the real fonts of the system but without a
//! screen, so without the time of the graphics card:
//!
//! ```sh
//! cargo test --release -p agent-interface-app -- --exact \
//!     desktop::views::markdown::bench::frames --ignored --nocapture
//! ```
//!
//! With its colours, a frame of an unchanged text is to take at most 1 ms more
//! in 99 of 100 cases, and the first one of a new text at most 4 ms more.

use std::{cell::Cell, sync::Arc, time::Instant};

use gpui::{
    AnyWindowHandle, App, Entity, HeadlessAppContext, MouseButton, MouseDownEvent, MouseMoveEvent,
    PlatformInput, PlatformTextSystem, ScrollDelta, ScrollHandle, ScrollWheelEvent, Window, canvas,
    point, size,
};

use super::{selection::Selection, *};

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

/// A line of Rust. No two are the same, and each tenth is as long.
fn rust(n: usize) -> String {
    let (name, few) = (name(n), 10 + n % 90);
    match n % 10 {
        0 => format!("/// What {name} does when it has come to its quay.\n"),
        1 => format!("pub fn {name}(from: &Quay, to: &mut Quay) -> Result<Ferry, Error> {{\n"),
        2 => format!("    let {name} = harbour.next(Some({few})).ok_or(Error::NoFerry)?;\n"),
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
        6 => format!("  const names = from.{name}.filter((boat) => boat.seats > {few});\n"),
        7 => format!("  // The boats that wait for {name}, {few} of them at most.\n"),
        8 => format!("  return {{ ...{name}, names, left: Date.now() - {few} }};\n"),
        _ => format!("}} // {name}\n"),
    }
}

/// A block of code between paragraphs that are there to scroll.
fn text(fence: &str, line: fn(usize) -> String, lines: Range<usize>) -> String {
    let words = "The ferry leaves when all have come on board.\n\n".repeat(8);
    let code: String = lines.map(line).collect();
    format!("{words}```{fence}\n{code}```\n\n{words}")
}

/// A view that shows a text as the readers do.
struct Page {
    /// How much of its code is coloured.
    left: usize,
    blocks: Vec<Block>,
    selection: RefCell<Selection>,
    scroll: ScrollHandle,
    frames: Rc<Cell<usize>>,
}

impl Selectable for Page {
    fn selection(&self) -> &RefCell<Selection> {
        &self.selection
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = &*self;
        let text = selection::blocks(page, cx, |cx| render(&page.blocks, page, cx));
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
                    .child(text),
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
    /// The text in a window of its own, drawn once.
    fn new(fonts: &Arc<dyn PlatformTextSystem>, text: &str, left: usize) -> Self {
        let mut cx = HeadlessAppContext::with_platform(fonts.clone(), Arc::new(()), || Ok(None));
        let (scroll, frames) = (ScrollHandle::new(), Rc::new(Cell::new(0)));
        let page = cx.new(|_| Page {
            left,
            blocks: parse_with(text, false, left),
            selection: RefCell::default(),
            scroll: scroll.clone(),
            frames: frames.clone(),
        });
        let root = page.clone();
        let window = cx
            .open_window(size(px(900.0), px(700.0)), |_, _| root)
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

    fn spans(&self) -> usize {
        self.page.read_with(&self.cx, |page, _| {
            let spans = page.blocks.iter().map(|block| match block {
                Block::Code(code) => code.spans.len(),
                _ => 0,
            });
            spans.sum()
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

    fn drag(&mut self, x: usize, y: usize) -> f64 {
        self.send(PlatformInput::MouseMove(MouseMoveEvent {
            position: point(px(x as f32), px(y as f32)),
            pressed_button: Some(MouseButton::Left),
            ..Default::default()
        }))
    }

    /// Another text in place of the one before.
    fn show(&mut self, text: &str) -> f64 {
        self.sample(|page, _, cx| {
            page.update(cx, |page, cx| {
                page.blocks = parse_with(text, false, page.left);
                cx.notify();
            });
        })
    }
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
    let [plain, coloured] = times.map(|mut times| {
        times.sort_by(f64::total_cmp);
        [50, 99, 100].map(|part| times[(samples * part / 100).min(samples - 1)])
    });
    println!(
        "  {what}: plain {:.2}, {:.2}, {:.2}; coloured {:.2}, {:.2}, {:.2}; 99th {:+.2}",
        plain[0],
        plain[1],
        plain[2],
        coloured[0],
        coloured[1],
        coloured[2],
        coloured[1] - plain[1]
    );
    let more = pages
        .each_mut()
        .map(|bench| std::mem::take(&mut bench.more));
    if more != [0, 0] {
        println!("    frames drawn beyond one a sample: {more:?}");
    }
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

    println!("milliseconds a frame: the middle one, 99th of 100, the slowest");
    let languages: [(&str, fn(usize) -> String); 2] = [("rust", rust), ("ts", typescript)];
    for (fence, line) in languages {
        let sizes = (0..).scan(0, |size, n| {
            *size += line(n).len();
            Some(*size)
        });
        let most = sizes.take_while(|size| *size <= COLOURED).count();
        // The last one is over the limit, to see how the time grows.
        for (lines, left, samples) in [
            (50, COLOURED, 500),
            (most, COLOURED, 500),
            (1000, usize::MAX, 100),
        ] {
            let all = text(fence, line, 0..lines);
            let mut pages = [0, left].map(|left| Bench::new(&fonts, &all, left));
            let [plain, coloured] = pages.each_ref().map(Bench::spans);
            assert!(plain == 0 && coloured > 0);
            println!("{fence}, {lines} lines, {coloured} spans");

            compare("parsed, not drawn", samples, &mut pages, |bench, _| {
                let left = bench.page.read_with(&bench.cx, |page, _| page.left);
                let start = Instant::now();
                std::hint::black_box(parse_with(&all, false, left));
                start.elapsed().as_secs_f64() * 1e3
            });
            compare("nothing changed", samples, &mut pages, |bench, _| {
                bench.sample(|page, _, cx| page.update(cx, |_, cx| cx.notify()))
            });
            // Down for 40 frames and up again.
            assert!(pages[0].scroll.max_offset().y > px(500.0));
            compare("a small scroll", samples, &mut pages, |bench, n| {
                bench.wheel(if n / 40 % 2 == 0 { 12.5 } else { -12.5 })
            });
            // From the top of the text to what is in sight halfway down.
            for bench in &mut pages {
                bench.wheel(-1e6);
                bench.send(PlatformInput::MouseDown(MouseDownEvent {
                    position: point(px(300.0), px(40.0)),
                    click_count: 1,
                    ..Default::default()
                }));
                bench.wheel(f32::from(bench.scroll.max_offset().y) / 2.0);
            }
            compare("a selection dragged", samples, &mut pages, |bench, n| {
                bench.drag(100 + n * 37 % 400, 50 + n * 53 % 600)
            });
            let less = text(fence, line, 0..lines - 1);
            compare("a line more", samples, &mut pages, |bench, _| {
                bench.show(&less);
                bench.show(&all)
            });
            let step = lines.next_multiple_of(10);
            compare("the first frame", samples, &mut pages, |bench, n| {
                let first = (n + 1) * step;
                bench.show(&text(fence, line, first..first + lines))
            });
            // The last text was coloured too, so none was over the limit.
            let [plain, coloured] = pages.each_ref().map(Bench::spans);
            assert!(plain == 0 && coloured > 0);
        }
    }
}
