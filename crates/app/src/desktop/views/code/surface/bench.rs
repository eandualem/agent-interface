//! What a frame takes from the wheel or a typed letter until it is drawn, with
//! the real fonts of the system but without a screen, so without the time of
//! the graphics card:
//!
//! ```sh
//! cargo test --release -p agent-interface-app -- --exact \
//!     desktop::views::code::surface::bench::frames --ignored --nocapture
//! ```
//!
//! A warm frame, after a small step or a letter, is to take less than 4 ms in
//! 99 of 100 cases. A jump to lines that were never shown is cold.
//!
//! Where a frame finds that the strip of the sideways thumb has to come or go, or
//! that the text stands past its end, the view asks for a second one. Both are in
//! the time then, as nobody sees the file as it is before that, and the table says
//! how often it was so. Any other frame that comes twice stops the run.

use std::{sync::Arc, time::Instant};

use agent_interface_code_text::{
    rows::Row,
    text::{Selection, Text},
};
use gpui::{
    AnyWindowHandle, EntityInputHandler, HeadlessAppContext, PlatformInput, PlatformTextSystem,
    ScrollDelta, WindowHandle, point, size,
};

use super::{
    lines::{Side, Stretch, width},
    tests::compared,
    *,
};
use crate::desktop::components::has_thumb;

const SAMPLES: usize = 1000;

/// Fewer where the background has to come to its end after each one.
const SWITCHES: usize = 50;

/// Lines as code has them: short and long ones, no two of them the same. Every
/// `every`th is another one.
fn code(lines: usize, every: usize) -> String {
    (0..lines)
        .map(|n| match n % 9 {
            _ if every > 0 && n % every == 0 => format!("    let quay_{n} = harbour.next();\n"),
            0 => format!("}} // {n}\n"),
            1 => "\n".to_owned(),
            2 => format!("/// What the ferry {n} does when it has come to its quay.\n"),
            3 => format!("pub fn cross_{n}(from: &Quay, to: &Quay) -> Result<Ferry, Error> {{\n"),
            _ => format!(
                "    let ferry_{n} = quay.crossing({}, \"n\")?.wait(Some(&{n}));\n",
                n * 7
            ),
        })
        .collect()
}

/// Lines of 4,800 wide characters each. They come in an order of their own
/// everywhere, or a piece would look like one that is shaped already.
fn wide(lines: usize) -> String {
    let common: Vec<char> = "春の海を渡る船が朝の港に着くと、町の人々は荷物を持って集まり、\
                             遠い国から来た手紙と新しい本を読みながら、次の便を静かに待っていた。"
        .chars()
        .collect();
    let mut state = 1_u32;
    let mut any = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        common[(state >> 16) as usize % common.len()]
    };
    (0..lines)
        .map(|n| {
            let words: String = (0..4800).map(|_| any()).collect();
            format!("// {n} {words}\n")
        })
        .collect()
}

/// What the view asks for a second frame for, if the first one changes it.
#[derive(Clone, Copy, Debug)]
struct Sideways {
    has_strip: bool,
    /// Where the text was scrolled to, and the most it can be.
    across: f64,
    most: f64,
}

/// The time of a sample and, where it took two frames, which one it was and what
/// changed in the first.
type Sample = (f64, Option<String>);

/// The times, the shortest first, and what to say of the second frames.
fn sorted(samples: Vec<Sample>) -> (Vec<f64>, String) {
    let (mut times, twice): (Vec<f64>, Vec<_>) = samples.into_iter().unzip();
    times.sort_by(f64::total_cmp);
    let twice: Vec<String> = twice.into_iter().flatten().collect();
    let said = match twice.first() {
        Some(first) => format!("{} with two frames, first {first}", twice.len()),
        None => "none with two frames".to_owned(),
    };
    (times, said)
}

struct Bench {
    cx: HeadlessAppContext,
    window: WindowHandle<Surface>,
}

impl Bench {
    /// The file in a window of its own, drawn once.
    fn new(fonts: &Arc<dyn PlatformTextSystem>, (width, height): (f32, f32), open: Open) -> Self {
        let mut cx = HeadlessAppContext::with_platform(fonts.clone(), Arc::new(()), || Ok(None));
        let window = cx
            .open_window(size(px(width), px(height)), |_, cx| {
                cx.new(|cx| Surface::new(open, cx))
            })
            .unwrap();
        cx.run_until_parked();
        Self { cx, window }
    }

    /// Look at the view. This is no update, at the end of which a frame that still
    /// waits would be drawn.
    fn with<R>(&self, read: impl FnOnce(&Surface) -> R) -> R {
        self.window
            .read_with(&self.cx, |surface, _| read(surface))
            .unwrap()
    }

    fn sideways(&self) -> Sideways {
        self.with(|surface| Sideways {
            has_strip: has_thumb(px(surface.last.across as f32)),
            across: surface.across,
            most: surface.last.across,
        })
    }

    /// How often something was shaped, and how many frames there were.
    fn counts(&self) -> (usize, usize) {
        self.with(|surface| {
            let lines = surface.lines.as_ref().unwrap();
            (lines.shapes, lines.frames)
        })
    }

    fn wheel(&mut self, across: f64, down: f64) {
        let window: AnyWindowHandle = self.window.into();
        let event = PlatformInput::ScrollWheel(ScrollWheelEvent {
            position: point(px(300.0), px(200.0)),
            delta: ScrollDelta::Pixels(point(px(-across as f32), px(-down as f32))),
            ..Default::default()
        });
        self.cx
            .update_window(window, |_, window, cx| {
                window.dispatch_event(event, cx);
            })
            .unwrap();
    }

    /// Time what `work` does and the frame that follows from it, or both of them.
    /// They are drawn at the end of the update that asks for them.
    fn sample(&mut self, n: usize, work: impl FnOnce(&mut Self)) -> Sample {
        let (before, (_, drawn)) = (self.sideways(), self.counts());
        let start = Instant::now();
        work(self);
        let window: AnyWindowHandle = self.window.into();
        self.cx
            .update_window(window, |_, window, cx| {
                window.simulate_next_frame(cx);
            })
            .unwrap();
        let time = start.elapsed().as_secs_f64() * 1e3;
        let (after, frames) = (self.sideways(), self.counts().1 - drawn);
        let is_held_back = after.across > after.most && after.most != before.most;
        let may_be_two = before.has_strip != after.has_strip || is_held_back;
        let what = format!("sample {n}, {before:?}, then {after:?}");
        assert!(
            frames == 1 || frames == 2 && may_be_two,
            "{frames} frames in {what}"
        );
        self.cx.run_until_parked();
        (time, (frames == 2).then_some(what))
    }

    fn samples(&mut self, what: &str, mut work: impl FnMut(&mut Self, usize)) {
        let (before, _) = self.counts();
        let samples = (0..SAMPLES)
            .map(|n| self.sample(n, |bench| work(bench, n)))
            .collect();
        let shapes = (self.counts().0 - before) as f64 / SAMPLES as f64;
        let (times, twice) = sorted(samples);
        let at = |part: usize| times[(SAMPLES * part / 100).min(SAMPLES - 1)];
        println!(
            "  {what}: {:.2}, 99th {:.2}, slowest {:.2}; {shapes:.1} shaped a sample; {twice}",
            at(50),
            at(99),
            at(100)
        );
    }

    /// Steps down, and back up from the end, so that each one moves.
    fn down(&mut self, what: &str, step: f64) {
        self.steps(what, (0.0, step), |surface| {
            surface.open.place().scrolled(&surface.walk())
        });
    }

    fn across(&mut self, what: &str, step: f64) {
        self.steps(what, (step, 0.0), |surface| {
            (surface.across, surface.last.across)
        });
    }

    fn steps(&mut self, what: &str, step: (f64, f64), at: fn(&Surface) -> (f64, f64)) {
        let long = step.0 + step.1;
        let (mut now, most) = self.with(at);
        assert!(most > 2.0 * long, "{what}: only {most} to scroll");
        let mut way = 1.0;
        self.samples(what, |bench, _| {
            if !(0.0..=most).contains(&(now + way * long)) {
                way = -way;
            }
            now += way * long;
            bench.wheel(way * step.0, way * step.1);
        });
    }

    /// "Wrap lines" in the menu of the bar, on and off again: the click, and all
    /// that is drawn until it is as it stays.
    fn switches(&mut self) {
        let mut samples = [Vec::new(), Vec::new()];
        for n in 0..2 * SWITCHES {
            let wraps = n % 2 == 0;
            samples[usize::from(wraps)].push(self.sample(n, |bench| {
                bench
                    .window
                    .update(&mut bench.cx, |surface, _, cx| {
                        surface.set_wrapped(wraps, cx);
                    })
                    .unwrap();
            }));
        }
        for (what, samples) in ["lines let go", "lines broken"].into_iter().zip(samples) {
            let (times, twice) = sorted(samples);
            let (middle, slowest) = (times[SWITCHES / 2], times[SWITCHES - 1]);
            println!("  {what}: {middle:.2}, slowest {slowest:.2} of {SWITCHES}; {twice}");
        }
    }

    /// A letter at the caret, as the input method brings it, in one line after
    /// another: in the middle of the view, or at the end of the line before that. A
    /// line that ends left of the view is none of them, as the view would go there.
    /// The lines typed in.
    fn letters(&mut self) -> Vec<usize> {
        let places = self.window.update(&mut self.cx, |surface, window, cx| {
            window.focus(&surface.focus, cx);
            surface.bring_caret(window, cx);
            let (sight, room) = (surface.sight(), width(surface.last.text.size.width));
            let across = surface.across.min(surface.last.across);
            let (open, lines) = (&surface.open, surface.lines.as_mut().unwrap());
            let mut places = Vec::new();
            for shown in &sight.lines {
                let (Row::Same { current, .. } | Row::Added { current, .. }) = shown.on else {
                    continue;
                };
                let stretch = Stretch::new(Side::Current, current, shown);
                let within = lines.byte_at(open, stretch, across + room / 2.0, window);
                let x = lines.x_of(open, stretch, within, window);
                if across == 0.0 || x > across + room / 3.0 {
                    places.push((current, within));
                }
            }
            places
        });
        let mut places: Vec<(usize, usize)> = places.unwrap();
        // Where changes are shown, each line typed in gets one more above it.
        places.truncate(places.len().div_ceil(2));
        self.samples("a letter typed at the caret", |bench, n| {
            bench
                .window
                .update(&mut bench.cx, |surface, window, cx| {
                    let (line, within) = places[n % places.len()];
                    let at = surface.open.text().start_of(line) + within;
                    let heights = surface.heights();
                    surface.open.select(heights, Selection::at(at));
                    surface.replace_text_in_range(None, "x", window, cx);
                })
                .unwrap();
        });
        places.into_iter().map(|(line, _)| line).collect()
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

    println!("milliseconds a sample, {SAMPLES} each: the middle one, 99th of 100, the slowest");
    let sizes = [(900.0, 1000.0), (1700.0, 1100.0)];
    for lines in [20_000, 200_000] {
        let (base, text) = (code(lines, 0), code(lines, 100));
        for mode in [Mode::Changed, Mode::Whole] {
            for size in sizes {
                println!("{lines} lines, {mode:?}, {size:?}");
                let open = compared(Text::new(&base), Text::new(&text), mode);
                let mut bench = Bench::new(&fonts, size, open);
                bench.letters();
                bench.down("small steps", 12.5);
                bench.down("jumps, cold", 1.1 * f64::from(size.1));
                bench.switches();
            }
        }
    }

    // One very long line, and a page of long lines in wide characters. Far
    // to the right, each line in sight shapes the pieces near its start too.
    // Going down, the one long line is in few of the frames: some 40 of the
    // small steps. So there only the 99th says what it takes.
    let long: String = (0..5_700).map(|n| format!("let a{n}=b({n});")).collect();
    let minified = code(100, 0) + &long + "\n" + &code(1000, 0);
    for (what, text) in [
        ("one line of 100000, down only the 99th counts", minified),
        ("wide characters", wide(1000)),
    ] {
        let size = sizes[1];
        println!("{what}, {size:?}");
        let open = compared(Text::new(&text), Text::new(&text), Mode::Whole);
        let mut bench = Bench::new(&fonts, size, open);
        // The long line comes into sight.
        bench.wheel(0.0, 1500.0);
        bench.across("sideways, small steps", 12.5);
        bench.across("sideways, jumps, cold", 1.1 * f64::from(size.0));
        let far = bench.with(|surface| 0.6 * surface.last.across - surface.across);
        bench.wheel(far, 0.0);
        // An edit has every line in sight read again, the long one as well.
        let typed = bench.letters();
        assert!(typed.contains(&100), "the long line is out of sight");
        bench.down("far to the right, small steps", 12.5);
        bench.down("far to the right, jumps, cold", 1.1 * f64::from(size.1));
    }
}
