//! What the trial does on Linux: one measurement a process, one after
//! another. GPUI draws no surfaces here, so every picture of a video would go
//! into its atlas as a new image; first of all this measures what that costs.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::Path,
    process::Command,
    rc::Rc,
    sync::{OnceLock, mpsc},
    time::Instant,
};

use super::{
    Picture, Stage, Turned, Usage,
    alone::{alone, ms, named},
    usage::window_thread,
};

/// How long a window draws before it is measured.
const SETTLE: f64 = 2.0;
/// How long it is measured.
const LENGTH: f64 = 8.0;

/// The seconds since the first call.
pub fn clock() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Measure each case in a process of its own; pictures go into `out`.
pub fn every(out: &Path) -> Result<(), String> {
    println!(
        "Every number is of this machine: without a GPU its processor also does a GPU's part, \
         and other work on it takes time from all of them."
    );
    let picture = out.join("draw.png").to_string_lossy().into_owned();
    let runs = [
        "empty".to_owned(),
        // The same image over and over, then a new one each time: the
        // difference is what a video would cost.
        "draw same 1280 720 8".to_owned(),
        format!("draw new 1280 720 8 {picture}"),
        // The same pane on a display of twice the scale.
        "draw same 2560 1440 8".to_owned(),
        "draw new 2560 1440 8".to_owned(),
        // Whether the old images are really let go of.
        "draw new 1280 720 60".to_owned(),
    ];
    let mut failed = 0;
    for run in runs {
        let words: Vec<String> = run.split(' ').map(str::to_owned).collect();
        println!("\n== {}", named(&words));
        if let Err(error) = alone(&words) {
            println!("FAILED: {error}");
            failed += 1;
        }
    }
    match failed {
        0 => Ok(()),
        _ => Err(format!("{failed} of its parts, named above")),
    }
}

/// Do the one measurement `words` name, on `stage`. `image` makes what the
/// window draws of a width, a height and the BGRA bytes of a picture.
pub async fn one<P: Clone + 'static>(
    stage: Rc<Stage<P>>,
    words: Vec<String>,
    image: fn(usize, usize, Vec<u8>) -> P,
) -> Result<(), String> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let number = |word: &str| {
        word.parse::<usize>()
            .map_err(|_| format!("a number: {word}"))
    };
    match words[..] {
        ["empty"] => {
            stage.sleep(SETTLE).await;
            let (before, painted) = (Usage::now(), stage.painted.borrow().len());
            stage.sleep(LENGTH).await;
            println!("  {}", Usage::now().since(&before));
            println!("  painted {} times", stage.painted.borrow().len() - painted);
            Ok(())
        }
        ["draw", which, width, height, seconds, ref picture @ ..] => {
            let size = (number(width)?, number(height)?);
            let seconds = number(seconds)? as f64;
            draw(
                &stage,
                which == "new",
                size,
                seconds,
                picture.first().copied(),
                image,
            )
            .await
        }
        _ => Err(format!("no such measurement: {words:?}")),
    }
}

/// Draw a picture of `size` at every display turn: always the same, or a new
/// one each time, as a video's would be.
async fn draw<P: Clone + 'static>(
    stage: &Rc<Stage<P>>,
    new: bool,
    size: (usize, usize),
    seconds: f64,
    picture: Option<&str>,
    image: fn(usize, usize, Vec<u8>) -> P,
) -> Result<(), String> {
    // They are made on another thread, as a decoder's would be, so the
    // window's thread is measured without that.
    let (made, pictures) = mpsc::sync_channel::<Vec<u8>>(2);
    std::thread::spawn(move || {
        let drawn: Vec<Vec<u8>> = (0..4).map(|number| grey(size, number)).collect();
        for next in drawn.iter().cycle() {
            if made.send(next.clone()).is_err() {
                return;
            }
        }
    });
    let first = pictures.recv().map_err(|error| error.to_string())?;
    let held = image(size.0, size.1, first);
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
                picture.map(|bytes| image(size.0, size.1, bytes))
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
        let taken = Command::new("import")
            .args(["-window", "root", file])
            .status();
        match taken {
            Ok(status) if status.success() => {
                println!("  SEE THE PICTURE {}", named(&[file.into()]))
            }
            other => return Err(format!("no picture of the window: {other:?}")),
        }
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
