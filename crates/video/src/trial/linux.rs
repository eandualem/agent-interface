//! What the trial does on Linux: one measurement a process, one after
//! another. GPUI draws no surfaces here, so every picture of a video goes into
//! its atlas as a new image; `draw` measures what that alone costs.

use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::Path,
    process::Command,
    rc::Rc,
    sync::{Arc, OnceLock, mpsc},
};

mod clips;

pub use clips::{Clip, write};

use super::{
    Picture, SlowFile, Stage, Told, Turned, Usage,
    alone::{alone, ms, named},
    picture,
    runs::{RATE, SECONDS, each, measure, megabytes, opened, own},
    usage::window_thread,
};
use crate::linux::Frame;
pub use crate::linux::{Player, State, clock};

/// How long a window draws before it is measured.
const SETTLE: f64 = 2.0;

/// The size of a picture for whatever does not compare them.
pub(super) const USUAL: &str = "1280x720";

/// Makes what the window draws of a width, a height and a picture's BGRA.
pub type Make = fn(usize, usize, Vec<u8>) -> Rc<dyn Any>;

static MAKE: OnceLock<Make> = OnceLock::new();

/// A picture as the window draws it.
#[derive(Clone)]
pub struct Buffer {
    /// What [`Make`] made of it.
    pub image: Rc<dyn Any>,
    size: (usize, usize),
    number: u32,
    /// The red patch, in blue, green and red.
    patch: [u8; 3],
}

/// Nothing shows a video past the window's drawing here.
pub(super) enum Under {}

/// A player of `file` whose pictures have the size `drawn` names.
pub(super) fn player(
    stage: &Stage<Buffer>,
    drawn: &str,
    file: Arc<SlowFile>,
) -> Result<(Rc<Player>, Option<Under>), String> {
    let size = drawn
        .split_once('x')
        .and_then(|(width, height)| Some((width.parse().ok()?, height.parse().ok()?)));
    let size = size.ok_or_else(|| format!("no such size: {drawn}"))?;
    let player = Player::new(file, size, stage.wake.clone());
    Ok((Rc::new(player), None))
}

pub(super) fn buffer(frame: Frame) -> Buffer {
    made(frame.size, frame.bytes)
}

fn made(size: (usize, usize), bytes: Vec<u8>) -> Buffer {
    let make = MAKE.get().expect("set before the first picture");
    Buffer {
        size,
        number: picture::number(size.0, 4, &bytes, size.0 * 4),
        patch: picture::patch(size.0, &bytes),
        image: make(size.0, size.1, bytes),
    }
}

/// What the picture in the window holds: its number, and the rest in words.
pub(super) fn seen(stage: &Stage<Buffer>) -> Result<Told, String> {
    let picture = stage.picture.borrow();
    let picture = picture.as_ref().ok_or("no picture in the window")?;
    Ok(Told {
        number: picture.number,
        told: format!(
            "{}x{} BGRA, red patch {:?} (blue, green, red; [0, 0, 255] is right)",
            picture.size.0, picture.size.1, picture.patch
        ),
    })
}

/// What GStreamer plays it with.
pub(super) fn parts(player: &Player) -> String {
    format!(
        "decoded by {}; into {}; no decoder for: {}",
        player.parts("Codec/Decoder").join(", "),
        player.parts("Sink").join(", "),
        match player.missing() {
            missing if missing.is_empty() => "nothing it holds".into(),
            missing => missing.join("; "),
        }
    )
}

/// Save a picture of the display, which shows the window alone.
pub(super) fn save(_: &Stage<Buffer>, path: &Path) -> Result<(), String> {
    let taken = Command::new("import")
        .args(["-window", "root"])
        .arg(path)
        .status();
    match taken {
        Ok(status) if status.success() => Ok(()),
        other => Err(format!("{other:?}")),
    }
}

/// Write the clips into `out`, then measure each case in a process of its
/// own.
pub fn every(out: &Path) -> Result<(), String> {
    println!(
        "Every number is of this machine: without a GPU its processor also does a GPU's part, \
         and other work on it takes time from all of them. It has neither AAC nor a hardware \
         decoder, so nothing here is about those."
    );
    println!("\n== empty");
    alone(&["empty".to_owned()])?;
    let clip = Clip {
        size: (1920, 1080),
        seconds: SECONDS.into(),
        bits: 12_000_000,
        h264: true,
        sound: true,
        index_first: true,
    };
    let vp9 = Clip {
        h264: false,
        ..clip
    };
    let large = |clip: Clip| Clip {
        size: (3840, 2160),
        bits: 45_000_000,
        ..clip
    };
    let last = Clip {
        index_first: false,
        ..clip
    };
    let clips = [
        ("1080p60-h264.mp4", clip),
        ("1080p60-h264-index-last.mp4", last),
        ("1080p60-vp9.webm", vp9),
        ("2160p60-h264.mp4", large(clip)),
        ("2160p60-vp9.webm", large(vp9)),
    ];
    let at = |name: &str| out.join(name).to_string_lossy().into_owned();
    // One after another: each encoder takes all the machine has.
    let mut failed = 0;
    for (name, clip) in clips {
        match write(&at(name), clip) {
            Ok(()) => println!("wrote {name}, {}", megabytes(&out.join(name))),
            Err(error) => {
                println!("FAILED to write {name}: {error}");
                failed += 1;
            }
        }
    }
    let (plain, last) = (at("1080p60-h264.mp4"), at("1080p60-h264-index-last.mp4"));
    let mut runs = vec![
        own(&["play", USUAL, &plain]),
        own(&["play", USUAL, &at("1080p60-vp9.webm")]),
        // The same pane on a display of twice the scale.
        own(&["play", "2560x1440", &plain]),
        own(&["play", USUAL, &at("2160p60-h264.mp4")]),
        own(&["play", USUAL, &at("2160p60-vp9.webm")]),
        own(&["still", &plain]),
        own(&["menu", USUAL, &plain, &at("menu.png")]),
    ];
    runs.extend(opened(&plain, &last));
    failed += each(&runs);
    for (name, _) in clips {
        let _ = std::fs::remove_file(out.join(name));
    }
    match failed {
        0 => Ok(()),
        _ => Err(format!("{failed} of its parts, named above")),
    }
}

/// Do the one measurement `words` name, on `stage`, whose pictures `make`
/// makes.
pub async fn one(stage: Rc<Stage<Buffer>>, words: Vec<String>, make: Make) -> Result<(), String> {
    MAKE.get_or_init(|| make);
    let known: Vec<&str> = words.iter().map(String::as_str).collect();
    let number = |word: &str| {
        word.parse::<usize>()
            .map_err(|_| format!("a number: {word}"))
    };
    match known[..] {
        ["draw", which, width, height, seconds, ref picture @ ..] => {
            let size = (number(width)?, number(height)?);
            let seconds = number(seconds)? as f64;
            let picture = picture.first().copied();
            draw(&stage, which == "new", size, seconds, picture).await
        }
        _ => measure(&stage, &words).await,
    }
}

/// Draw a picture of `size` at every display turn: always the same, or a new
/// one each time, as a video's would be.
async fn draw(
    stage: &Rc<Stage<Buffer>>,
    new: bool,
    size: (usize, usize),
    seconds: f64,
    picture: Option<&str>,
) -> Result<(), String> {
    // Their bytes are made on another thread, as a decoder's would be, so the
    // window's thread is measured without that.
    let (ready, pictures) = mpsc::sync_channel::<Vec<u8>>(2);
    std::thread::spawn(move || {
        let drawn: Vec<Vec<u8>> = (0..4).map(|number| grey(size, number)).collect();
        for next in drawn.iter().cycle() {
            if ready.send(next.clone()).is_err() {
                return;
            }
        }
    });
    let first = pictures.recv().map_err(|error| error.to_string())?;
    let held = made(size, first);
    // When a picture was taken, and how many turns had none.
    let taken = Rc::new(RefCell::new((Vec::<f64>::new(), 0)));
    let going = Rc::new(Cell::new(true));
    stage.follow({
        let (taken, going) = (taken.clone(), going.clone());
        move |_| {
            if !going.get() {
                return Turned {
                    picture: None,
                    again: false,
                };
            }
            let picture = if new {
                let picture = pictures.try_recv().ok();
                picture.map(|bytes| made(size, bytes))
            } else {
                Some(held.clone())
            };
            let mut taken = taken.borrow_mut();
            match picture {
                Some(_) => taken.0.push(clock()),
                None => taken.1 += 1,
            }
            Turned {
                picture,
                again: true,
            }
        }
    });
    stage.sleep(SETTLE).await;

    let none = taken.borrow().1;
    let (from, usage, thread) = (clock(), Usage::now(), window_thread());
    println!("  memory at the start: {}", memory());
    // Each time the same step, so a growth shows as one.
    let steps = (seconds / 15.0).ceil();
    for _ in 0..steps as usize {
        stage.sleep(seconds / steps).await;
        println!("  after {:.0} s: {}", clock() - from, memory());
    }
    let (until, thread) = (clock(), window_thread() - thread);
    let usage = Usage::now().since(&usage);
    let within = |at: f64| (from..until).contains(&at);
    let count = |times: &[f64]| times.iter().filter(|at| within(**at)).count();
    let painted = count(&stage.painted.borrow());
    let period = stage.period().unwrap_or(f64::NAN);
    let past = until - from;
    println!(
        "  painted {painted} times in {past:.1} s, {:.1} a second, in {} display turns of {}; \
         {} turns had no picture ready",
        painted as f64 / past,
        count(&stage.turns.borrow()),
        ms(period),
        taken.borrow().1 - none,
    );
    let mut gaps = BTreeMap::<i64, usize>::new();
    for pair in stage.painted.borrow().windows(2) {
        if within(pair[0]) && within(pair[1]) {
            let gap = ((pair[1] - pair[0]) * 60.0).round() as i64;
            *gaps.entry(gap).or_default() += 1;
        }
    }
    let gaps: Vec<String> = gaps
        .iter()
        .map(|(gap, count)| format!("{gap}: {count}"))
        .collect();
    println!(
        "  from one to the next, in 60ths of a second: {}",
        gaps.join(", ")
    );
    // From the turn that brought a picture to the end of painting it. What
    // GPUI hands to the GPU after that is in the thread's time only.
    let mut waits: Vec<f64> = {
        let (taken, painted) = (taken.borrow(), stage.painted.borrow());
        let mut painted = painted.iter().copied().peekable();
        let taken = taken.0.iter().filter(|at| within(**at));
        taken
            .filter_map(|at| {
                while painted.next_if(|time| time < at).is_some() {}
                Some(painted.peek()? - at)
            })
            .collect()
    };
    waits.sort_by(f64::total_cmp);
    if let (Some(median), Some(most)) = (waits.get(waits.len() / 2), waits.last()) {
        println!(
            "  from the picture to the end of its paint: median {}, most {}",
            ms(*median),
            ms(*most)
        );
    }
    println!(
        "  the window's thread: {:.1}% of one core, {} for each time painted",
        thread / past * 100.0,
        ms(thread / painted.max(1) as f64)
    );
    println!("  {usage}");
    if painted == 0 {
        return Err("nothing was painted".into());
    }

    if let Some(file) = picture {
        save(stage, Path::new(file))?;
        println!("  SEE THE PICTURE {}", named(&[file.into()]));
    }
    going.set(false);
    stage.sleep(1.0).await;
    let counts = || (stage.turns.borrow().len(), stage.painted.borrow().len());
    let before = counts();
    stage.sleep(2.0).await;
    let (turns, painted) = (counts().0 - before.0, counts().1 - before.1);
    println!("  at rest: {turns} display turns, painted {painted} times in 2 s");
    if (turns, painted) != (0, 0) {
        return Err("it does not rest".into());
    }
    Ok(())
}

/// The clip's picture `number` in grey, as BGRA.
fn grey((width, height): (usize, usize), number: u32) -> Vec<u8> {
    let (mut luma, mut chroma) = (vec![0; width * height], vec![0; width * height / 2]);
    Picture::new(width, height).draw(number, 0.5, (&mut luma, width), (&mut chroma, width));
    luma.iter().flat_map(|y| [*y, *y, *y, 255]).collect()
}

/// This process's memory now and at its most.
fn memory() -> String {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let of = |name: &str| {
        let line = status.lines().find_map(|line| line.strip_prefix(name));
        let kilobytes = line.and_then(|line| line.split_whitespace().next()?.parse::<f64>().ok());
        kilobytes.map_or(f64::NAN, |kilobytes| kilobytes * 1024.0 / 1e6)
    };
    format!("{:.0} MB, at most {:.0} MB", of("VmRSS:"), of("VmHWM:"))
}
