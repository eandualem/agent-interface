//! What a case does, step after step, on a thread that may wait. It returns
//! the lines to print: a name and a value each.

use std::{
    path::Path,
    sync::{
        PoisonError,
        mpsc::{self, Receiver, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

use super::{
    Counts, Event, Process, Told,
    machine::{Ticks, Usage},
    on_stage, web,
};
use crate::{
    plan::{Case, Kind, PLAYED, Player, TIMES},
    source::{self, Log, Source},
};

/// The longest wait for anything a player tells.
const PATIENCE: Duration = Duration::from_secs(8);
/// How often memory is read while a clip plays.
const SAMPLE: Duration = Duration::from_millis(250);
/// How many of a clip's reads are printed.
const READS: usize = 12;
/// Fewer frames than this part of those due were not counted, but missed by
/// the counter: WebKit fills it once a second and not at first.
const COUNTED: f64 = 0.8;
/// Places in the two minutes of `long`, in seconds, each far from the last
/// and between key frames, which stand at every second one.
const PLACES: [f64; 10] = [61.3, 12.7, 97.1, 33.9, 110.5, 5.3, 78.7, 45.1, 118.3, 23.5];

pub fn run(case: &Case, clip: &Path) -> Result<Vec<String>, String> {
    if case.kind == Kind::Idle {
        return idle();
    }
    let until = Instant::now() + Duration::from_secs(3);
    while !seen()? {
        if Instant::now() >= until {
            return Err("the window can't be seen: is the display on and unlocked?".to_owned());
        }
        thread::sleep(Duration::from_millis(50));
    }
    let mut lines = vec![format!(
        "display {}",
        on_stage(|stage| stage.window.display())?
    )];
    match case.kind {
        Kind::Idle => {}
        Kind::Cold => first(case, clip, &mut lines)?,
        Kind::Warm => {
            // What only the first one pays is the cold case's.
            first(case, clip, &mut Vec::new())?;
            for _ in 0..TIMES {
                first(case, clip, &mut lines)?;
            }
        }
        Kind::Play => play(case, clip, &mut lines)?,
        Kind::Seek => seek(case, clip, &mut lines)?,
    }
    if !seen()? {
        return Err("the window was covered meanwhile".to_owned());
    }
    Ok(lines)
}

fn seen() -> Result<bool, String> {
    on_stage(|stage| stage.window.visible())
}

/// Wait until the machine is quiet, then say how busy it still is.
fn idle() -> Result<Vec<String>, String> {
    let busy = |seconds| {
        let before = Ticks::now().ok_or("macOS doesn't say how busy it is")?;
        thread::sleep(Duration::from_secs(seconds));
        Ticks::busy_since(before).ok_or("macOS doesn't say how busy it is")
    };
    // Half a core for two seconds in a row; half a minute at most.
    let mut quiet = 0;
    for _ in 0..30 {
        quiet = if busy(1)? < 50.0 { quiet + 1 } else { 0 };
        if quiet == 2 {
            break;
        }
    }
    let mut lines = vec![format!("machine {:.1}", busy(4)?)];
    if quiet < 2 {
        lines.push("quiet it did not become quiet".to_owned());
    }
    Ok(lines)
}

/// One open clip and what its player tells.
struct Open {
    /// Just before the player was made.
    at: Instant,
    told: Receiver<Told>,
    log: Log,
}

impl Open {
    fn new(case: &Case, clip: &Path, picture: bool) -> Result<Self, String> {
        let (tell, told) = mpsc::channel();
        let log = Log::default();
        let (case, clip, reads) = (*case, clip.to_owned(), log.clone());
        let at = on_stage(move |stage| {
            let at = Instant::now();
            let source = Source::open(&clip, case.piece * 1024 * 1024, reads)
                .map_err(|error| error.to_string())?;
            stage.player = Some(match case.player {
                Player::Web => Box::new(web::Web::open(&stage.window, source, picture, tell)?),
            });
            Ok::<_, String>(at)
        })??;
        Ok(Self { at, told, log })
    }

    /// Wait for what `take` takes; it comes with the moment it was told.
    fn wait<T>(
        &self,
        what: &str,
        take: impl Fn(Event) -> Option<T>,
    ) -> Result<(Instant, T), String> {
        let until = Instant::now() + PATIENCE;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match self.told.recv_timeout(left) {
                Ok((_, Event::Failed(why))) => return Err(why),
                Ok((at, event)) => {
                    if let Some(taken) = take(event) {
                        return Ok((at, taken));
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    return Err(format!(
                        "no {what} within {} s; {}",
                        PATIENCE.as_secs(),
                        self.reads()
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => return Err("the player is gone".to_owned()),
            }
        }
    }

    fn counts(&self) -> Result<(Instant, Counts), String> {
        with_player(|player| player.count())?;
        self.wait("count of frames", |event| match event {
            Event::Counts(counts) => Some(counts),
            _ => None,
        })
    }

    fn reads(&self) -> String {
        source::summary(&self.log.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        let _ = on_stage(|stage| stage.player = None);
    }
}

fn with_player(
    work: impl FnOnce(&dyn super::Player) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    on_stage(|stage| match &stage.player {
        Some(player) => work(&**player),
        None => Err("no clip is open".to_owned()),
    })?
}

/// From opening a clip to its first picture.
fn first(case: &Case, clip: &Path, lines: &mut Vec<String>) -> Result<(), String> {
    let open = Open::new(case, clip, true)?;
    let (at, ()) = open.wait("picture", |event| {
        matches!(event, Event::Picture).then_some(())
    })?;
    lines.push(format!("picture {:.1}", milliseconds(open.at, at)));
    if case.kind == Kind::Cold {
        lines.push(format!("reads {}", open.reads()));
        let log = open.log.lock().unwrap_or_else(PoisonError::into_inner);
        lines.extend(log.iter().take(READS).map(|read| {
            format!(
                "read {:>5} ms  asked {}-{}  got {}-{}",
                read.at.as_millis(),
                read.asked.start,
                read.asked.end - 1,
                read.given.start,
                read.given.end - 1
            )
        }));
    }
    Ok(())
}

/// Ten seconds of a clip: its frames, its pace, and what that costs.
fn play(case: &Case, clip: &Path, lines: &mut Vec<String>) -> Result<(), String> {
    let open = Open::new(case, clip, false)?;
    open.wait("playing", |event| {
        matches!(event, Event::Playing).then_some(())
    })?;
    let mut works = Works::new()?;
    let ticks = Ticks::now();
    let began = Instant::now();
    // Asked for once a second from the start on, whoever plays: WebKit
    // begins to count when it is first asked.
    let (first_at, first) = open.counts()?;
    let (mut last_at, mut last, mut kept) = (first_at, first, first);
    for second in 1..=PLAYED {
        works.sample_until(began + Duration::from_secs(second));
        (last_at, last) = open.counts()?;
        let total = |counts: &Counts| counts.frames.map(|frames| frames.total);
        if total(&last) > total(&kept) {
            kept = last;
        }
    }
    let machine = ticks.and_then(Ticks::busy_since);
    let cpu = works.cpu(began.elapsed());

    let due = case.clip.rate * kept.at;
    lines.push(match kept.frames {
        Some(frames) if frames.total as f64 >= COUNTED * due => {
            format!("frames {} of {}", frames.dropped, frames.total)
        }
        Some(frames) => format!(
            "frames not available: {} counted of {due:.0} due",
            frames.total
        ),
        None => "frames not available".to_owned(),
    });
    lines.push(format!(
        "time {:.2} s of the clip in {:.2} s",
        last.at - first.at,
        last_at.duration_since(first_at).as_secs_f64()
    ));
    if let Some(machine) = machine {
        lines.push(format!("machine {machine:.1}"));
    }
    lines.push(format!("cpu {cpu}"));
    lines.push(format!("memory {}", works.memory()));
    lines.push(format!("reads {}", open.reads()));
    Ok(())
}

/// Ten exact places, one after another, in a clip that stands still.
fn seek(case: &Case, clip: &Path, lines: &mut Vec<String>) -> Result<(), String> {
    let open = Open::new(case, clip, true)?;
    open.wait("picture", |event| {
        matches!(event, Event::Picture).then_some(())
    })?;
    with_player(|player| player.pause())?;
    let mut works = Works::new()?;
    for place in PLACES {
        let asked = Instant::now();
        with_player(move |player| player.seek(place))?;
        let (at, ()) = open.wait("place", |event| {
            matches!(event, Event::Seeked).then_some(())
        })?;
        lines.push(format!("seek {:.1}", milliseconds(asked, at)));
        works.sample();
    }
    works.sample_until(Instant::now() + Duration::from_secs(1));
    lines.push(format!("memory {}", works.memory()));
    lines.push(format!("reads {}", open.reads()));
    Ok(())
}

fn milliseconds(from: Instant, to: Instant) -> f64 {
    to.saturating_duration_since(from).as_secs_f64() * 1000.0
}

/// The processes a player works in, this one first, and what they use.
struct Works {
    /// Each with its use at the start; nothing when it can't be read.
    processes: Vec<(Process, Option<Usage>)>,
    /// The memory of all of them, the most and the last, in bytes.
    most: u64,
    last: u64,
}

impl Works {
    fn new() -> Result<Self, String> {
        let mut processes = vec![Process {
            name: "this one",
            id: i32::try_from(std::process::id()).ok(),
        }];
        processes.extend(on_stage(|stage| {
            stage
                .player
                .as_ref()
                .map(|player| player.processes())
                .unwrap_or_default()
        })?);
        let processes = processes
            .into_iter()
            .map(|process| {
                let usage = process.id.and_then(Usage::of);
                (process, usage)
            })
            .collect();
        let mut works = Self {
            processes,
            most: 0,
            last: 0,
        };
        works.sample();
        Ok(works)
    }

    fn sample(&mut self) {
        self.last = self
            .processes
            .iter()
            .filter_map(|(process, _)| Usage::of(process.id?))
            .map(|usage| usage.memory)
            .sum();
        self.most = self.most.max(self.last);
    }

    fn sample_until(&mut self, until: Instant) {
        loop {
            self.sample();
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            thread::sleep(left.min(SAMPLE));
        }
    }

    /// What each used of one core over `time`, since the start.
    fn cpu(&self, time: Duration) -> String {
        let each: Vec<String> = self
            .processes
            .iter()
            .map(|(process, before)| {
                let used = before
                    .zip(process.id.and_then(Usage::of))
                    .map(|(before, now)| now.cpu.saturating_sub(before.cpu));
                match used {
                    Some(used) => {
                        let share = used.as_secs_f64() / time.as_secs_f64() * 100.0;
                        format!("{} {share:.0}%", process.name)
                    }
                    None => format!("{} not available", process.name),
                }
            })
            .collect();
        each.join(", ")
    }

    fn memory(&self) -> String {
        let mebibytes = |bytes| bytes as f64 / 1_048_576.0;
        let missing: Vec<&str> = self
            .processes
            .iter()
            .filter(|(_, usage)| usage.is_none())
            .map(|(process, _)| process.name)
            .collect();
        let without = if missing.is_empty() {
            String::new()
        } else {
            format!(", without {}", missing.join(" and "))
        };
        format!(
            "{:.0} MiB at most, {:.0} MiB at the end{without}",
            mebibytes(self.most),
            mebibytes(self.last)
        )
    }
}
