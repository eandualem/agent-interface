//! The Videos list with invented videos: how long a frame takes on the
//! processor at 1,000 to 50,000 of them, and pictures of it. Benchmark
//! scaffolding, not product UI (`BENCHMARKING.md`).
//!
//! Without arguments it runs each measurement in a process of its own, then
//! draws the pictures into the folder `BENCH_OUT` names, if it is set; those
//! need ImageMagick's `import`. It opens windows, so it needs a display.
//!
//! A frame's time is the processor's part alone: building, laying out and
//! painting the window's scene. It says nothing of frames per second on a
//! screen, which the graphics card has a part in.

use std::{
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

use agent_interface_app::desktop::{Look, Setup, Step, videos_trial};
use agent_interface_roster::{
    StreamCancel,
    videos::{Authors, Error, Fake, Page, Query, Record, Source, Still},
};
use chrono::{Duration as Days, Local, SecondsFormat, Utc};

/// One frame at 60 a second.
const FRAME: Duration = Duration::from_micros(16_667);

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words[..] {
        [] => every(),
        ["scroll", how, videos] => scroll(videos.parse().expect("a number"), how),
        ["picture", theme, width, out] => {
            picture(theme, width.parse().expect("a width"), out.to_owned())
        }
        _ => panic!("usage: videos-list [scroll fast|slow|bare|all N | picture THEME WIDTH FILE]"),
    }
}

fn every() {
    let program = std::env::current_exe().expect("this program");
    let mut failed = 0;
    let mut run = |arguments: &[&str]| {
        let status = Command::new(&program).args(arguments).status();
        if !status.is_ok_and(|status| status.success()) {
            println!("failed: {arguments:?}");
            failed += 1;
        }
    };
    println!("Times are to build and paint a frame's scene, not to present it.");
    println!(
        "Stills are counted by their pixels. Their payload on the graphics card is about \
         the same again; what its atlas takes for it is more and is not measured."
    );
    for (how, videos) in [
        ("fast", "1000"),
        ("fast", "10000"),
        ("fast", "50000"),
        ("slow", "10000"),
        ("bare", "10000"),
        ("all", "10000"),
    ] {
        run(&["scroll", how, videos]);
    }
    if let Ok(out) = std::env::var("BENCH_OUT") {
        for theme in ["dark", "light"] {
            for (name, width) in [("wide", "1430"), ("slim", "800"), ("narrow", "480")] {
                run(&["picture", theme, width, &format!("{out}/{name}-{theme}")]);
            }
        }
    }
    if failed > 0 {
        println!("{failed} runs FAILED");
        std::process::exit(1);
    }
}

/// Invented videos, the newest a few minutes old, about twelve a day.
fn videos(count: usize, stills: bool) -> Fake {
    const MADE: [&str; 6] = [
        "Folding a paper boat",
        "How the tide clock counts",
        "Three ways across the river",
        "A kite, from sketch to sky",
        "What the lighthouse sees in an hour, and why its lamp turns the way it does",
        "Sorting pebbles",
    ];
    const BY: [&str; 5] = ["harbour", "north-star", "mapmaker", "tinker", "weather"];
    let now = Utc::now();
    let digest = |seed: usize| format!("{seed:064x}");
    let records = (0..count)
        .map(|i| {
            let by = i * 7 % 11 % BY.len();
            Record {
                id: (count - i) as u64,
                video_id: format!("{i:032x}"),
                number: 1,
                author_id: format!("{by:032x}"),
                author_name: BY[by].into(),
                agent_name: Some(BY[by].into()),
                title: format!("{} {}", MADE[i * 5 % 7 % MADE.len()], count - i),
                created_at: (now - Days::minutes(5 + 117 * i as i64))
                    .to_rfc3339_opts(SecondsFormat::Secs, true),
                duration_ms: 9_000 + (i as u64 * 7_919) % 400_000,
                width: 1920,
                height: 1080,
                media_type: "video/mp4".into(),
                bytes: 4_000_000,
                sha256: digest(i),
                still: (stills && i % 9 != 4).then(|| Still {
                    media_type: "image/jpeg".into(),
                    bytes: 60_000,
                    sha256: digest(i),
                }),
                supersedes_id: None,
                superseded_by: None,
            }
        })
        .collect();
    Fake::new(records, |record| Some(still(record.id as u32)))
}

/// A picture of 1280 by 720: a ground of two colours with a few discs.
fn still(seed: u32) -> Vec<u8> {
    let (width, height) = (1280u32, 720u32);
    let hue = |shift: u32| (seed.wrapping_mul(2_654_435_761).rotate_left(shift) & 0x7f) as u8;
    let picture = image::RgbImage::from_fn(width, height, |x, y| {
        let mut pixel = [
            hue(3) / 2 + (x * 60 / width) as u8,
            hue(11) / 2 + (y * 60 / height) as u8,
            30 + hue(19) / 2,
        ];
        for disc in 0..4 {
            let (cx, cy) = (160 + disc * 320, 200 + u32::from(hue(disc * 5)) * 2);
            if x.abs_diff(cx).pow(2) + y.abs_diff(cy).pow(2) < 90 * 90 {
                pixel = [230 - hue(disc) / 2, 150 + hue(disc + 7) / 2, 90];
            }
        }
        image::Rgb(pixel)
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    picture
        .write_to(&mut bytes, image::ImageFormat::Jpeg)
        .expect("a still is written");
    bytes.into_inner()
}

/// The most memory this process ever took in MB, on Linux.
fn peak() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))?;
    let kilobytes: f64 = line.split_whitespace().next()?.parse().ok()?;
    Some(kilobytes * 1024.0 / 1e6)
}

/// This process's memory in MB, on Linux.
fn memory() -> Option<f64> {
    let pages = std::fs::read_to_string("/proc/self/statm").ok()?;
    let held: f64 = pages.split_whitespace().nth(1)?.parse().ok()?;
    Some(held * 4096.0 / 1e6)
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1e3
}

fn report(name: &str, mut times: Vec<Duration>) {
    if times.is_empty() {
        return;
    }
    times.sort_unstable();
    let at = |part: f64| times[((times.len() - 1) as f64 * part).round() as usize];
    println!(
        "  {name}: {} frames, build and paint p50 {:.2} ms, p95 {:.2} ms, max {:.2} ms",
        times.len(),
        ms(at(0.5)),
        ms(at(0.95)),
        ms(at(1.0)),
    );
}

/// A source that takes its time, as one over a network or on a busy machine.
struct Slow {
    source: Fake,
    page: Duration,
    still: Duration,
}

impl Source for Slow {
    fn list(
        &self,
        query: &Query,
        before: Option<u64>,
        limit: usize,
        cancel: &StreamCancel,
    ) -> Result<Page, Error> {
        std::thread::sleep(self.page);
        self.source.list(query, before, limit, cancel)
    }

    fn authors(&self, cancel: &StreamCancel) -> Result<Authors, Error> {
        self.source.authors(cancel)
    }

    fn still(&self, record: &Record, cancel: &StreamCancel) -> Result<Vec<u8>, Error> {
        std::thread::sleep(self.still);
        self.source.still(record, cancel)
    }
}

/// What is done to the list, one after the other.
#[derive(Clone, Copy)]
enum Run {
    /// To the end again and again until every page is held, as someone who
    /// drags the thumb there does.
    End,
    /// So many turns of the wheel, so many points each, from the top.
    Wheel(usize, f32),
    /// Everywhere, at once.
    Jumps(usize),
}

impl Run {
    fn name(self) -> String {
        match self {
            Self::End => "to the end, page after page".into(),
            Self::Wheel(turns, by) => format!("{turns} turns of the wheel, {by} points each"),
            Self::Jumps(jumps) => format!("{jumps} jumps over the whole list"),
        }
    }
}

fn scroll(count: usize, how: &str) {
    let (build_all, slow) = (how == "all", how == "slow");
    // Cards are compared without stills: every card built would ask for
    // every still, and that would be measured instead.
    let stills = !build_all && how != "bare";
    println!(
        "{count} videos, {}, {}, {}",
        if build_all {
            "every card built"
        } else {
            "windowed"
        },
        if stills { "stills" } else { "no stills" },
        if slow {
            "30 ms a page and 20 ms a still"
        } else {
            "answered at once"
        },
    );
    let wait = |ms: u64| Duration::from_millis(if slow { ms } else { 0 });
    let source = Arc::new(Slow {
        source: videos(count, stills),
        page: wait(30),
        still: wait(20),
    });
    let (opened, before) = (Instant::now(), memory());
    let mut runs = vec![Run::End];
    // The same way with every card built and without.
    if !stills {
        runs.push(Run::Wheel(15, 120.0));
    }
    if !build_all {
        // The same place at any length: what a frame costs there must not
        // grow with the list.
        runs.extend([
            Run::Wheel(300, 120.0),
            Run::Wheel(200, 1_500.0),
            Run::Jumps(100),
        ]);
    }
    let mut runs = runs.into_iter();
    let mut run = runs.next();
    let (mut turn, mut shown, mut times) = (0, false, Vec::new());
    let step = move |look: &Look| {
        if look.videos == 0 {
            return Step::Wait(Duration::from_millis(1));
        }
        if !std::mem::replace(&mut shown, true) {
            println!(
                "  first cards {:.0} ms after the start",
                ms(opened.elapsed())
            );
        }
        let Some(now) = run else {
            println!("  peak memory {:.0} MB", peak().unwrap_or(f64::NAN));
            return Step::End;
        };
        // The draw before the first turn belongs to the run before.
        if turn > 0 {
            times.push(look.draw);
        }
        turn += 1;
        let next = match now {
            Run::End if !look.whole => Some(Step::Draw(look.end, FRAME)),
            Run::Wheel(turns, by) if turn <= turns => Some(Step::Wheel(by, FRAME)),
            Run::Jumps(jumps) if turn <= jumps => Some(Step::Draw(
                look.end * ((turn * 61) % 100) as f32 / 100.0,
                FRAME,
            )),
            _ => None,
        };
        next.unwrap_or_else(|| {
            report(&now.name(), std::mem::take(&mut times));
            println!(
                "    stopped at {:.0} of {:.0}; stills near sight {:.1} MB, others kept {:.1} MB \
                 ({} in all), read {}, cancelled {}",
                look.at,
                look.end,
                look.stills.2 as f64 / 1e6,
                (look.stills.1 - look.stills.2) as f64 / 1e6,
                look.stills.0,
                look.read.0,
                look.read.1,
            );
            if matches!(now, Run::End) {
                let grown = memory().zip(before).map(|(now, before)| now - before);
                println!(
                    "    every page held after {:.1} s, memory grown by {:.0} MB",
                    opened.elapsed().as_secs_f64(),
                    grown.unwrap_or(f64::NAN),
                );
            }
            (run, turn) = (runs.next(), 0);
            Step::Draw(0.0, Duration::from_millis(200))
        })
    };
    let setup = Setup {
        theme: "dark".into(),
        size: (1430.0, 1000.0),
        build_all,
        new: |_| false,
    };
    videos_trial(source, setup, step);
}

/// The list from its top, with the menu of its order open, further down with
/// the keyboard on a card, searched and searched for nothing.
fn picture(theme: &str, width: f32, out: String) {
    let height = 1000.0;
    let shoot = move |name: &str| {
        let area = format!("{width}x{height}+0+0");
        let file = format!("{out}-{name}.png");
        let taken = Command::new("import")
            .args(["-window", "root", "-crop", &area, &file])
            .status();
        assert!(taken.is_ok_and(|status| status.success()), "no {file}");
        println!("{file}");
    };
    let mut steps = 0;
    let mut quiet = 0;
    let step = move |look: &Look| {
        // Draw until nothing is read any more, and a little longer, so the
        // window shows what was drawn.
        quiet = if look.reading > 0 || look.paging {
            0
        } else {
            quiet + 1
        };
        // Between key presses nothing is pictured.
        if quiet < if (4..9).contains(&steps) { 1 } else { 10 } {
            return Step::Wait(Duration::from_millis(40));
        }
        quiet = 0;
        steps += 1;
        match steps {
            1 => Step::Mark,
            2 => {
                shoot("top");
                Step::Menu
            }
            3 => {
                shoot("order");
                Step::Menu
            }
            4..=9 => Step::Key("down"),
            10 => {
                shoot("keys");
                Step::Search("kite".into())
            }
            11 => {
                shoot("search");
                Step::Search("submarine".into())
            }
            _ => {
                shoot("nothing");
                Step::End
            }
        }
    };
    let setup = Setup {
        theme: theme.into(),
        size: (width, height),
        build_all: false,
        new: |place| place < 5,
    };
    println!("pictures at {}", Local::now().format("%H:%M"));
    videos_trial(Arc::new(videos(3_000, true)), setup, step);
}
