//! The Videos list with invented videos: how long a frame takes on the
//! processor at 10,000 and 50,000 of them, and pictures of it. Benchmark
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
use agent_interface_roster::videos::{Fake, Record, Still};
use chrono::{Duration as Days, Local, SecondsFormat, Utc};

/// One frame at 60 a second.
const FRAME: Duration = Duration::from_micros(16_667);

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = arguments.iter().map(String::as_str).collect();
    match words[..] {
        [] => every(),
        ["scroll", videos] => scroll(videos.parse().expect("a number"), false),
        ["all", videos] => scroll(videos.parse().expect("a number"), true),
        ["picture", theme, width, out] => {
            picture(theme, width.parse().expect("a width"), out.to_owned())
        }
        _ => panic!("usage: videos-list [scroll N | all N | picture THEME WIDTH FILE]"),
    }
}

fn every() {
    let program = std::env::current_exe().expect("this program");
    let run = |arguments: &[&str]| {
        let status = Command::new(&program).args(arguments).status();
        if !status.is_ok_and(|status| status.success()) {
            println!("failed: {arguments:?}");
        }
    };
    run(&["scroll", "10000"]);
    run(&["scroll", "50000"]);
    run(&["all", "10000"]);
    if let Ok(out) = std::env::var("BENCH_OUT") {
        for theme in ["dark", "light"] {
            for (name, width) in [("wide", "1430"), ("slim", "800"), ("narrow", "480")] {
                run(&["picture", theme, width, &format!("{out}/{name}-{theme}")]);
            }
        }
    }
}

/// Invented videos, the newest a few minutes old, about twelve a day.
fn videos(count: usize) -> Fake {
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
                still: (i % 9 != 4).then(|| Still {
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

/// This process's memory in MB, on Linux.
fn memory() -> Option<f64> {
    let pages = std::fs::read_to_string("/proc/self/statm").ok()?;
    let held: f64 = pages.split_whitespace().nth(1)?.parse().ok()?;
    Some(held * 4096.0 / 1e6)
}

fn report(name: &str, mut times: Vec<Duration>) {
    if times.is_empty() {
        return;
    }
    times.sort_unstable();
    let at = |part: f64| times[((times.len() - 1) as f64 * part).round() as usize];
    let ms = |time: Duration| time.as_secs_f64() * 1e3;
    println!(
        "  {name}: {} frames, build and paint p50 {:.2} ms, p95 {:.2} ms, max {:.2} ms",
        times.len(),
        ms(at(0.5)),
        ms(at(0.95)),
        ms(at(1.0)),
    );
}

/// Read every page by scrolling to the end, then scroll: slowly as when
/// reading, in flings, and in jumps over the whole list.
fn scroll(count: usize, build_all: bool) {
    let how = if build_all {
        "every card built"
    } else {
        "windowed"
    };
    println!("{count} videos, {how}");
    let source = Arc::new(videos(count));
    let (opened, before) = (Instant::now(), memory());
    let mut first = None;
    let mut paging = Vec::new();
    // Name, frames, and points a frame.
    let mut scrolls = if build_all {
        vec![("120 points a frame", 15, 120.0)]
    } else {
        vec![
            ("120 points a frame", 400, 120.0),
            ("2,500 points a frame", 300, 2_500.0),
            ("jumps over the list", 100, -1.0),
        ]
    };
    scrolls.reverse();
    let mut now: Option<(&str, usize, f32)> = None;
    let mut times = Vec::new();
    let mut at = 0.0;
    let mut settled = false;
    let step = move |look: &Look| {
        if look.videos == 0 {
            return Step::Draw(0.0, Duration::from_millis(1));
        }
        if first.is_none() {
            first = Some(opened.elapsed());
            println!(
                "  first cards {:.0} ms after the start",
                opened.elapsed().as_secs_f64() * 1e3
            );
        }
        if !look.whole {
            paging.push(look.draw);
            return Step::Draw(look.end, Duration::from_millis(1));
        }
        if !settled {
            settled = true;
            report("while the pages are read", std::mem::take(&mut paging));
            let held = memory().zip(before).map(|(now, before)| now - before);
            println!(
                "  every page held {:.1} s after the start, memory grown by {:.0} MB",
                opened.elapsed().as_secs_f64(),
                held.unwrap_or(f64::NAN),
            );
            return Step::Draw(0.0, FRAME);
        }
        match &mut now {
            Some((_, left, by)) if *left > 0 => {
                // The first frame of a run is still the one before it.
                times.push(look.draw);
                *left -= 1;
                at = if *by < 0.0 {
                    look.end * ((*left * 61) % 100) as f32 / 100.0
                } else {
                    (at + *by) % look.end.max(1.0)
                };
                Step::Draw(at, FRAME)
            }
            ended => {
                if let Some((name, _, _)) = ended {
                    report(name, std::mem::take(&mut times));
                    println!(
                        "    stills kept {} ({:.1} MB), read {}, cancelled {}",
                        look.stills.0,
                        look.stills.1 as f64 / 1e6,
                        look.read.0,
                        look.read.1,
                    );
                }
                *ended = scrolls.pop();
                if ended.is_none() {
                    println!("  memory at the end {:.0} MB", memory().unwrap_or(f64::NAN));
                    return Step::End;
                }
                at = 0.0;
                Step::Draw(0.0, Duration::from_millis(300))
            }
        }
    };
    let setup = Setup {
        theme: "dark".into(),
        size: (1430.0, 1000.0),
        build_all,
        new: |_| false,
    };
    videos_trial(source, setup, step);
}

/// The list from its top, further down with the keyboard on a card, searched
/// and searched for nothing.
fn picture(theme: &str, width: f32, out: String) {
    let height = 1000.0;
    let shoot = move |name: &str| {
        let area = format!("{width}x{height}+0+0");
        let file = format!("{out}-{name}.png");
        let taken = Command::new("import")
            .args(["-window", "root", "-crop", &area, &file])
            .status();
        println!("{file}: {}", taken.is_ok_and(|status| status.success()));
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
        if quiet < if (2..7).contains(&steps) { 1 } else { 10 } {
            return Step::Wait(Duration::from_millis(40));
        }
        quiet = 0;
        steps += 1;
        match steps {
            1 => Step::Mark,
            2 => {
                shoot("top");
                Step::Key("down")
            }
            3..=7 => Step::Key("down"),
            8 => {
                shoot("keys");
                Step::Search("kite".into())
            }
            9 => {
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
    videos_trial(Arc::new(videos(3_000)), setup, step);
}
