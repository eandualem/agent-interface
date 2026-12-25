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
//!
//! `letters` beside `frames` types at the caret, as the input method does. After each
//! letter the whole file is compared, counted and coloured before the next one, so there
//! are fewer of them, and each series ends in time also where that takes long.
//!
//! On Linux the wide characters are drawn with Noto Sans CJK from the folder
//! that `AI_TEST_FONTS` names. Without it they may all be boxes.

use std::{
    iter,
    sync::Arc,
    time::{Duration, Instant},
};

use agent_interface_code_text::{
    rows::Row,
    text::{Selection, Text},
};
use gpui::{
    AnyWindowHandle, EntityInputHandler, HeadlessAppContext, MouseMoveEvent, PlatformInput,
    PlatformTextSystem, ScrollDelta, WindowHandle, point, size,
};

use super::{
    lines::{Side, Stretch, width},
    tests::compared,
    *,
};
use crate::desktop::components::has_thumb;

mod missing;

const SAMPLES: usize = 1000;

/// Fewer where the background has to come to its end after each one.
const SWITCHES: usize = 50;

/// And where a letter is typed.
const LETTERS: usize = 200;

/// None comes after a series has run for this long.
const SERIES: Duration = Duration::from_secs(40);

/// Of fewer samples only the slowest is said, and not the 99th of 100.
const HUNDRED: usize = 100;

/// The size of the pane, in pixels.
const SIZES: [(f32, f32); 2] = [(900.0, 1000.0), (1700.0, 1100.0)];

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

/// The characters of a Japanese sentence, 47 different ones.
fn japanese() -> Vec<char> {
    "春の海を渡る船が朝の港に着くと、町の人々は荷物を持って集まり、\
     遠い国から来た手紙と新しい本を読みながら、次の便を静かに待っていた。"
        .chars()
        .collect()
}

/// As many different Chinese characters as a long text has, and as many signs
/// between them: one in ten.
fn chinese() -> Vec<char> {
    let signs = "、。，「」".chars().cycle().take(170);
    let characters = ('\u{4e00}'..).step_by(10).take(1500);
    characters.chain(signs).collect()
}

/// Lines of 4,800 wide characters each. They come in an order of their own
/// everywhere, or a piece would look like one that is shaped already.
fn wide(lines: usize, common: &[char]) -> String {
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

/// The fonts of the system.
fn fonts() -> Arc<dyn PlatformTextSystem> {
    #[cfg(target_os = "linux")]
    {
        gpui_linux::linux_platform(gpui::WindowingModes::HEADLESS).text_system()
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(gpui_apple::AppleTextSystem::new())
    }
}

/// The fonts for the wide characters: Noto Sans CJK alone, and with others that
/// have some of its signs, so that these are looked for in all of them.
fn wide_fonts(system: &Arc<dyn PlatformTextSystem>) -> [Arc<dyn PlatformTextSystem>; 2] {
    #[cfg(target_os = "linux")]
    if let (Some(noto), Some(others)) = (
        crate::cjk::sets(false).into_iter().nth(1),
        crate::cjk::with_narrow_signs().into_iter().nth(1),
    ) {
        return [noto, others];
    }
    [system.clone(), system.clone()]
}

/// One very long line, number 100 of its file, and a page of long lines in wide
/// characters.
fn long_files() -> [(&'static str, String); 2] {
    let long: String = (0..5_700).map(|n| format!("let a{n}=b({n});")).collect();
    let minified = code(100, 0) + &long + "\n" + &code(1000, 0);
    [
        ("one line of 100000, down only the 99th counts", minified),
        ("wide characters", wide(1000, &japanese())),
    ]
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

    /// How many words were measured alone.
    fn measured(&self) -> usize {
        self.with(|surface| surface.lines.as_ref().unwrap().alone.measured)
    }

    fn dispatch(&mut self, event: PlatformInput) {
        let window: AnyWindowHandle = self.window.into();
        self.cx
            .update_window(window, |_, window, cx| {
                window.dispatch_event(event, cx);
            })
            .unwrap();
    }

    fn wheel(&mut self, across: f64, down: f64) {
        self.dispatch(PlatformInput::ScrollWheel(ScrollWheelEvent {
            position: point(px(300.0), px(200.0)),
            delta: ScrollDelta::Pixels(point(px(-across as f32), px(-down as f32))),
            ..Default::default()
        }));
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

    /// As many samples as `most`, and what they took.
    fn samples(&mut self, what: &str, most: usize, mut work: impl FnMut(&mut Self, usize)) {
        let (shaped, _) = self.counts();
        let (begun, mut samples) = (Instant::now(), Vec::new());
        while samples.is_empty() || samples.len() < most && begun.elapsed() < SERIES {
            let n = samples.len();
            samples.push(self.sample(n, |bench| work(bench, n)));
        }
        let of = samples.len();
        let shapes = (self.counts().0 - shaped) as f64 / of as f64;
        let (times, twice) = sorted(samples);
        let ninety_ninth = match of {
            HUNDRED.. => format!("99th {:.2}, ", times[of * 99 / 100]),
            _ => String::new(),
        };
        let (middle, slowest) = (times[of / 2], times[of - 1]);
        println!(
            "  {what}: {middle:.2}, {ninety_ninth}slowest {slowest:.2} of {of}; \
             {shapes:.1} shaped a sample; {twice}"
        );
    }

    /// Steps down, and back up from the end, so that each one moves.
    fn down(&mut self, what: &str, step: f64) {
        self.steps(what, (0.0, step), how_far_down, Self::wheel);
    }

    fn across(&mut self, what: &str, step: f64) {
        let how_far = |surface: &Surface| (surface.across, surface.last.across);
        self.steps(what, (step, 0.0), how_far, Self::wheel);
    }

    /// Small steps down with the pointer over the code, where a change under it shows
    /// its button, and the same with the pointer beside the pane. Both scroll without
    /// the wheel, which would bring the pointer along.
    fn down_over_changes(&mut self) {
        for (what, x) in [
            ("small steps, the pointer over changes", 300.0),
            ("small steps, no pointer over the code", -10.0),
        ] {
            self.dispatch(PlatformInput::MouseMove(MouseMoveEvent {
                position: point(px(x), px(200.0)),
                pressed_button: None,
                modifiers: Default::default(),
            }));
            let mut with_button = 0;
            self.steps(what, (0.0, 12.5), how_far_down, |bench, _, down| {
                let last = bench.with(|surface| surface.last.back.is_some());
                with_button += usize::from(last);
                let scrolled = bench.window.update(&mut bench.cx, |surface, _, cx| {
                    surface.scroll(down, cx);
                });
                scrolled.unwrap();
            });
            println!("    {with_button} of these frames had the button");
        }
    }

    fn steps(
        &mut self,
        what: &str,
        step: (f64, f64),
        at: fn(&Surface) -> (f64, f64),
        mut go: impl FnMut(&mut Self, f64, f64),
    ) {
        let long = step.0 + step.1;
        let (mut now, most) = self.with(at);
        assert!(most > 2.0 * long, "{what}: only {most} to scroll");
        let mut way = 1.0;
        self.samples(what, SAMPLES, |bench, _| {
            if !(0.0..=most).contains(&(now + way * long)) {
                way = -way;
            }
            now += way * long;
            go(bench, way * step.0, way * step.1);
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

    /// A letter at the end of one line in sight after another. The lines typed
    /// in.
    fn letters(&mut self) -> Vec<usize> {
        let mut lines: Vec<usize> = self.with(|surface| {
            let sight = surface.sight();
            let lines = sight.lines.iter();
            lines
                .filter_map(|line| match line.on {
                    Row::Same { current, .. } | Row::Added { current, .. } => Some(current),
                    Row::Removed { .. } | Row::Fold(_) => None,
                })
                .collect()
        });
        // Where changes are shown, each line typed in gets one more above it.
        lines.truncate(lines.len() / 2);
        self.samples("a letter typed", LETTERS, |bench, n| {
            bench
                .window
                .update(&mut bench.cx, |surface, _, cx| {
                    surface.change(cx, |open, heights| {
                        let at = open.text().line(lines[n % lines.len()]).end;
                        let cursor = Selection {
                            anchor: at + 1,
                            head: at + 1,
                        };
                        open.edit(heights, &[(at..at, "x")], cursor);
                    });
                })
                .unwrap();
        });
        lines
    }

    /// Where to type, a line and a byte in it, one line in sight after another: in
    /// the middle of the view, or at the end of the line before that. A line that
    /// ends left of the view is none of them, as the view would go there.
    fn places(&mut self) -> Vec<(usize, usize)> {
        let places = self.window.update(&mut self.cx, |surface, window, _| {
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
        let mut places = places.unwrap();
        // Where changes are shown, each line typed in gets one more above it.
        places.truncate(places.len().div_ceil(2));
        places
    }

    /// Go sideways to the middle of a line that is in sight, by where that ends. How far
    /// the view can go says less: it counts wide characters as two columns each, and a
    /// font can draw them narrower.
    fn go_along(&mut self, line: usize) {
        let end = self.window.update(&mut self.cx, |surface, window, _| {
            let sight = surface.sight();
            let mut shown = sight.lines.iter();
            let shown = shown.find(|shown| match shown.on {
                Row::Same { current, .. } | Row::Added { current, .. } => current == line,
                Row::Removed { .. } | Row::Fold(_) => false,
            });
            let stretch = Stretch::new(Side::Current, line, shown.expect("it is in sight"));
            let lines = surface.lines.as_mut().unwrap();
            lines.x_of(&surface.open, stretch, stretch.end - stretch.start, window)
        });
        let end = end.unwrap();
        let (across, most) = self.with(|surface| (surface.across, surface.last.across));
        println!("  line {line} ends at {end:.0} pixels, and the view starts at most at {most:.0}");
        self.wheel(0.6 * end - across, 0.0);
    }

    /// Letters at the caret, as the input method brings them.
    fn typed(&mut self) {
        let focused = self.window.update(&mut self.cx, |surface, window, cx| {
            window.focus(&surface.focus, cx);
            surface.bring_caret(window, cx);
        });
        focused.unwrap();
        let places = self.places();
        self.samples("letters at the caret", LETTERS, |bench, n| {
            let typed = bench.window.update(&mut bench.cx, |surface, window, cx| {
                let (line, within) = places[n % places.len()];
                let at = surface.open.text().start_of(line) + within;
                let heights = surface.heights();
                surface.open.select(heights, Selection::at(at));
                surface.replace_text_in_range(None, "x", window, cx);
            });
            typed.unwrap();
        });
    }
}

/// The pixels above the view, and how many there can be.
fn how_far_down(surface: &Surface) -> (f64, f64) {
    surface.open.place().scrolled(&surface.walk())
}

#[test]
#[ignore = "a --release timing benchmark with the fonts of the system"]
fn frames() {
    let fonts = fonts();
    println!("milliseconds a sample: the middle one, 99th of 100, the slowest and of how many");
    for lines in [20_000, 200_000] {
        let (base, text) = (code(lines, 0), code(lines, 100));
        for mode in [Mode::Changed, Mode::Whole] {
            for size in SIZES {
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

    // Two rows of each three are of a change, so mostly one is under the pointer.
    println!("20000 lines, every other one changed, {:?}", SIZES[1]);
    let (base, text) = (code(20_000, 0), code(20_000, 2));
    let open = compared(Text::new(&base), Text::new(&text), Mode::Changed);
    Bench::new(&fonts, SIZES[1], open).down_over_changes();

    // Far to the right, each line in sight needs the widths of the pieces near its
    // start too. Going down, the one long line is in few of the frames: some 40 of
    // the small steps. So there only the 99th says what it takes.
    let [minified, japanese] = long_files();
    let [noto, others] = wide_fonts(&fonts);
    let other = "1500 Chinese characters, many fonts";
    for ((what, text), fonts) in [
        (minified, &fonts),
        (japanese, &noto),
        (("1500 Chinese characters", wide(1000, &chinese())), &noto),
        ((other, wide(1000, &chinese())), &others),
    ] {
        let size = SIZES[1];
        println!("{what}, {size:?}");
        let new = || {
            let open = compared(Text::new(&text), Text::new(&text), Mode::Whole);
            let mut bench = Bench::new(fonts, size, open);
            // The long line comes into sight.
            bench.wheel(0.0, 1500.0);
            bench
        };
        let far = |surface: &Surface| 0.6 * surface.last.across - surface.across;
        let page = 1.1 * f64::from(size.1);
        let and = |twice: Option<String>| twice.map_or("", |_| ", two frames");
        // Words that add up are measured when they are first met.
        let mut bench = new();
        let way = bench.with(far);
        print!("  the first jump far to the right, ten pages down (words measured):");
        let jumps = iter::once((way, 0.0)).chain([(0.0, page); 10]);
        for (n, (across, down)) in jumps.enumerate() {
            let before = bench.measured();
            let (time, twice) = bench.sample(n, |bench| bench.wheel(across, down));
            print!(" {time:.2} ({}{})", bench.measured() - before, and(twice));
        }
        println!();
        let mut bench = new();
        let (time, twice) = bench.sample(0, |bench| bench.wheel(12.5, 0.0));
        println!(
            "  the first small step to the right: {time:.2}{}",
            and(twice)
        );
        bench.across("sideways, small steps", 12.5);
        bench.across("sideways, jumps, cold", 1.1 * f64::from(size.0));
        let way = bench.with(far);
        bench.wheel(way, 0.0);
        // An edit has every line in sight read again, the long one as well.
        let typed = bench.letters();
        assert!(typed.contains(&100), "the long line is out of sight");
        bench.down("far to the right, small steps", 12.5);
        bench.down("far to the right, jumps, cold", page);
    }
}

/// To be run as `frames` is. Each of the two says what a series gave as soon as that is
/// over.
#[test]
#[ignore = "a --release timing benchmark with the fonts of the system"]
fn letters() {
    let fonts = fonts();
    println!("milliseconds a letter: the middle one, 99th of 100, the slowest and of how many");
    for lines in [20_000, 200_000] {
        let (base, text) = (code(lines, 0), code(lines, 100));
        for mode in [Mode::Changed, Mode::Whole] {
            for size in SIZES {
                println!("{lines} lines, {mode:?}, {size:?}");
                let open = compared(Text::new(&base), Text::new(&text), mode);
                Bench::new(&fonts, size, open).typed();
            }
        }
    }
    // Each line of wide characters is 14 KB long, in a page of them and by itself.
    let [minified, page] = long_files();
    let [noto, _] = wide_fonts(&fonts);
    let alone = code(100, 0) + &wide(1, &japanese()) + &code(1000, 0);
    for ((what, text), fonts) in [
        (minified, &fonts),
        (page, &noto),
        (("one line of 14 KB, wide characters", alone), &noto),
    ] {
        println!("{what}, {:?}", SIZES[1]);
        let open = compared(Text::new(&text), Text::new(&text), Mode::Whole);
        let mut bench = Bench::new(fonts, SIZES[1], open);
        // The long line comes into sight, and then its middle.
        bench.wheel(0.0, 1500.0);
        bench.go_along(100);
        let typed = bench.places();
        assert!(typed.iter().any(|(line, _)| *line == 100), "out of sight");
        bench.typed();
    }
}
