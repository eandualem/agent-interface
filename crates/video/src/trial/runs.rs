//! The measurements themselves, the same on both systems.

use std::{cell::RefCell, collections::BTreeMap, path::Path, rc::Rc, sync::Arc, time::Duration};

use super::{
    SlowFile, Speed, Stage, Turned, Usage,
    alone::{alone, ms, named},
    here::{Buffer, Player, State, USUAL, Under, buffer, clock, parts, player, save, seen},
};

/// Pictures a second in every clip.
pub const RATE: u32 = 60;
/// How long the clips are, but for the long one.
pub const SECONDS: u32 = 12;
/// How long a clip plays before it is measured.
const SETTLE: f64 = 2.0;

/// Do each of `runs` in a process of its own; how many failed.
pub fn each(runs: &[Vec<String>]) -> usize {
    let mut failed = 0;
    for words in runs {
        println!("\n== {}", named(words));
        if let Err(error) = alone(words) {
            println!("FAILED: {error}");
            failed += 1;
        }
    }
    failed
}

/// One measurement's words.
pub fn own(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

/// How soon the first picture comes and how exact a seek is, with each of
/// three readers, for the files `plain` and `last`, whose index is at the end.
pub fn opened(plain: &str, last: &str) -> Vec<Vec<String>> {
    [("0", "0"), ("5", "0"), ("30", "20000000")]
        .into_iter()
        .flat_map(|(wait, bits)| [plain, last].map(|file| own(&["open", file, wait, bits])))
        .collect()
}

/// A file's size, to read.
pub fn megabytes(path: &Path) -> String {
    let size = std::fs::metadata(path).map_or(0, |about| about.len());
    format!("{:.1} MB", size as f64 / 1e6)
}

/// The type a file's name ends in.
pub fn media_type(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()? {
        "mp4" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        _ => None,
    }
}

/// Do the one measurement `words` name that both systems have.
pub async fn measure(stage: &Rc<Stage<Buffer>>, words: &[String]) -> Result<(), String> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let at_once = Speed::default();
    match words[..] {
        ["empty"] => empty(stage).await,
        ["play", drawn, file] => play(stage, drawn, file).await,
        ["still", file] => still(stage, file).await,
        ["long", file] => long(stage, file).await,
        ["open", file, wait, bits] => {
            let wait = wait.parse().map_err(|_| "the wait is a number")?;
            let bits: u64 = bits.parse().map_err(|_| "the rate is a number")?;
            let speed = Speed {
                wait: Duration::from_millis(wait),
                rate: (bits > 0).then_some(bits / 8),
            };
            open(stage, file, speed).await
        }
        ["menu", drawn, file, picture] => {
            let show = Show::new(stage, drawn, file, at_once)?;
            menu(&show, Path::new(picture)).await
        }
        _ => Err(format!("no such measurement: {words:?}")),
    }
}

/// One picture taken from the player.
#[derive(Clone, Copy)]
struct Taken {
    /// When.
    clock: f64,
    /// When the display was to show it.
    target: f64,
    /// Its own time in the video.
    at: f64,
    /// Where the player's clock, which follows the sound, stood.
    now: f64,
}

/// A player on a stage.
pub struct Show {
    stage: Rc<Stage<Buffer>>,
    /// Its player.
    pub player: Rc<Player>,
    file: Arc<SlowFile>,
    taken: Rc<RefCell<Vec<Taken>>>,
    /// What shows the video without the window's drawing, in its run.
    under: Option<Under>,
}

impl Show {
    /// Get `file` ready to be shown the way `drawn` names.
    pub fn new(
        stage: &Rc<Stage<Buffer>>,
        drawn: &str,
        file: &str,
        speed: Speed,
    ) -> Result<Self, String> {
        let path = Path::new(file);
        let kind = media_type(path).ok_or("neither MP4 nor WebM")?;
        let file = SlowFile::open(path, kind, speed).map_err(|error| error.to_string())?;
        let file = Arc::new(file);
        let (player, under) = player(stage, drawn, file.clone())?;
        let sound = std::env::var_os("VIDEO_TRIAL_SOUND").is_some();
        player.volume(if sound { 1.0 } else { 0.0 });
        let itself = under.is_some();
        let taken = Rc::<RefCell<Vec<Taken>>>::default();
        stage.follow({
            let (player, taken) = (player.clone(), taken.clone());
            move |target| {
                player.settle();
                let frame = player.moving().then(|| player.frame(target)).flatten();
                if let Some(frame) = &frame {
                    taken.borrow_mut().push(Taken {
                        clock: clock(),
                        target,
                        at: frame.at,
                        now: player.now(),
                    });
                }
                Turned {
                    picture: frame.map(buffer),
                    again: !itself && player.moving(),
                }
            }
        });
        Ok(Self {
            stage: stage.clone(),
            player,
            file,
            taken,
            under,
        })
    }

    /// Wait for the first picture after `since`: when it was painted, and
    /// what it was.
    pub async fn picture(&self, since: f64) -> Result<(f64, Taken), String> {
        loop {
            if let State::Failed(why) = self.player.state() {
                return Err(format!("it cannot be played: {why}"));
            }
            let taken = self
                .taken
                .borrow()
                .iter()
                .copied()
                .find(|t| t.clock >= since);
            if let Some(taken) = taken {
                let painted = self.stage.painted.borrow();
                if let Some(at) = painted.iter().copied().find(|at| *at >= taken.clock) {
                    return Ok((at, taken));
                }
            }
            if clock() - since > 15.0 {
                return Err(format!(
                    "no picture within 15 s; the player says {:?}, after {} display turns; \
                     none means the window is covered or the display asleep",
                    self.player.state(),
                    self.stage.turns.borrow().len()
                ));
            }
            self.stage.sleep(0.005).await;
        }
    }

    /// Wait until it can play, for a layer, which gives no pictures.
    async fn ready(&self) -> Result<(), String> {
        let since = clock();
        while self.player.state() != State::Ready {
            if let State::Failed(why) = self.player.state() {
                return Err(format!("it cannot be played: {why}"));
            }
            if clock() - since > 15.0 {
                return Err("not ready within 15 s".into());
            }
            self.stage.sleep(0.005).await;
        }
        Ok(())
    }

    /// The reads that began before `before` seconds after `opened`.
    fn reads(&self, before: f64) -> String {
        let reads = self.file.reads();
        let first: Vec<_> = reads
            .iter()
            .filter(|read| read.at.as_secs_f64() <= before)
            .collect();
        let given: u64 = first.iter().map(|read| read.given).sum();
        let places: Vec<String> = first
            .iter()
            .take(12)
            .map(|read| {
                format!(
                    "{}+{}{}",
                    read.asked.start,
                    read.given,
                    if read.cut { " cut" } else { "" }
                )
            })
            .collect();
        format!(
            "{} reads, {given} bytes by now, from: {}",
            first.len(),
            places.join(", ")
        )
    }
}

/// What the window alone costs.
async fn empty(stage: &Stage<Buffer>) -> Result<(), String> {
    stage.sleep(SETTLE).await;
    let (before, painted) = (Usage::now(), stage.painted.borrow().len());
    stage.sleep(8.0).await;
    println!("  {}", Usage::now().since(&before));
    println!("  painted {} times", stage.painted.borrow().len() - painted);
    Ok(())
}

/// How evenly the pictures of `file` come, and what that costs.
pub async fn play(stage: &Rc<Stage<Buffer>>, drawn: &str, file: &str) -> Result<(), String> {
    let show = Show::new(stage, drawn, file, Speed::default())?;
    let asked = clock();
    show.player.play();
    show.player.show();
    if show.under.is_some() {
        show.ready().await?;
    } else {
        let (painted, _) = show.picture(asked).await?;
        println!("  first picture painted after {}", ms(painted - asked));
        let shown = seen(stage)?;
        println!("  {}", shown.told);
        println!("  {}", parts(&show.player));
    }
    stage.sleep(SETTLE).await;
    let length = show.player.length().unwrap_or(0.0);
    let left = length - show.player.now() - 0.5;
    let (before, from) = (Usage::now(), clock());
    stage.sleep(left.clamp(1.0, 8.0)).await;
    let until = clock();
    println!(
        "  {:.1} s of {length:.1} s: {}",
        until - from,
        Usage::now().since(&before)
    );
    if show.under.is_some() {
        println!("  a layer says nothing of the pictures it shows; watch it for smoothness");
    } else {
        smooth(&show, from, until);
    }
    let (reads, played) = (show.file.reads(), show.player.now());
    let given: u64 = reads.iter().map(|read| read.given).sum();
    println!(
        "  {} reads, {:.1} MB of {}, at {played:.1} s",
        reads.len(),
        given as f64 / 1e6,
        megabytes(Path::new(file)),
    );
    show.player.hide();
    Ok(())
}

/// How evenly the pictures between two moments came.
fn smooth(show: &Show, from: f64, until: f64) {
    let within = |at: f64| (from..until).contains(&at);
    let turns = show.stage.turns.borrow();
    let turns = turns.iter().filter(|at| within(**at)).count();
    let painted = show.stage.painted.borrow();
    let painted = painted.iter().filter(|at| within(**at)).count();
    let period = show.stage.period().unwrap_or(f64::NAN);
    let taken = show.taken.borrow();
    let taken: Vec<Taken> = taken.iter().copied().filter(|t| within(t.clock)).collect();
    let number = |taken: &Taken| (taken.at * f64::from(RATE)).round() as i64;
    let (mut skipped, mut again) = (0, 0);
    let mut gaps = BTreeMap::<i64, usize>::new();
    for pair in taken.windows(2) {
        match number(&pair[1]) - number(&pair[0]) {
            step if step > 1 => skipped += step - 1,
            step if step < 1 => again += 1,
            _ => {}
        }
        let gap = ((pair[1].target - pair[0].target) / period).round() as i64;
        *gaps.entry(gap).or_default() += 1;
    }
    println!(
        "  {} pictures in {:.1} s, {skipped} skipped, {again} not newer; painted {painted} times \
         in {turns} display turns of {}",
        taken.len(),
        until - from,
        ms(period),
    );
    let gaps: Vec<String> = gaps
        .iter()
        .map(|(gap, count)| format!("{gap} turns: {count}"))
        .collect();
    println!("  from one picture to the next: {}", gaps.join(", "));
    // The player's clock is the sound's. Where it will stand when the display
    // shows the picture, against the picture's own time.
    let mut late: Vec<f64> = taken
        .iter()
        .map(|taken| taken.now + (taken.target - taken.clock) - taken.at)
        .collect();
    late.sort_by(f64::total_cmp);
    if let (Some(least), Some(most)) = (late.first(), late.last()) {
        println!(
            "  picture behind the player's clock at the next display turn: {} to {}, median {}; \
             the loudspeaker's own delay is not measured",
            ms(*least),
            ms(*most),
            ms(late[late.len() / 2]),
        );
    }
}

/// Whether the system stops reading a long file it does not play yet.
async fn long(stage: &Rc<Stage<Buffer>>, file: &str) -> Result<(), String> {
    let show = Show::new(stage, USUAL, file, Speed::default())?;
    let given = || -> u64 { show.file.reads().iter().map(|read| read.given).sum() };
    let asked = clock();
    show.player.play();
    show.player.show();
    show.picture(asked).await?;
    stage.sleep(8.0).await;
    show.player.pause();
    let (played, at_pause) = (show.player.now(), given());
    stage.sleep(8.0).await;
    let size = std::fs::metadata(file).map_or(0, |about| about.len()) as f64;
    let length = show.player.length().unwrap_or(f64::NAN);
    println!(
        "  played {played:.1} s of {length:.1} s, which hold about {:.1} MB of {:.1} MB; read \
         {:.1} MB at the pause and {:.1} MB 8 s later",
        size * played / length / 1e6,
        size / 1e6,
        at_pause as f64 / 1e6,
        given() as f64 / 1e6,
    );
    for read in show.file.reads() {
        println!(
            "    at {:.3} s: from {}, {} asked, {} read{}",
            read.at.as_secs_f64(),
            read.asked.start,
            read.asked.end - read.asked.start,
            read.given,
            if read.cut { ", not to its end" } else { "" }
        );
    }
    show.player.hide();
    Ok(())
}

/// Paused, then hidden, then shown again.
async fn still(stage: &Rc<Stage<Buffer>>, file: &str) -> Result<(), String> {
    let show = Show::new(stage, USUAL, file, Speed::default())?;
    let asked = clock();
    show.player.play();
    show.player.show();
    show.picture(asked).await?;
    stage.sleep(SETTLE).await;
    for what in ["paused", "hidden"] {
        if what == "paused" {
            show.player.pause();
        } else {
            show.player.hide();
        }
        stage.sleep(1.0).await;
        let counts = || {
            (
                show.player.calls(),
                show.file.reads().len(),
                show.file.reads().iter().map(|read| read.given).sum::<u64>(),
                stage.turns.borrow().len(),
                stage.painted.borrow().len(),
            )
        };
        let (usage, before) = (Usage::now(), counts());
        stage.sleep(8.0).await;
        let (used, after) = (Usage::now().since(&usage), counts());
        println!("  {what}: {used}");
        println!(
            "    {} calls from the system, {} reads, {} bytes, {} display turns, {} times painted",
            after.0 - before.0,
            after.1 - before.1,
            after.2 - before.2,
            after.3 - before.3,
            after.4 - before.4,
        );
    }
    let place = show.player.now();
    let asked = clock();
    show.player.show();
    let (painted, taken) = show.picture(asked).await?;
    println!(
        "  shown again at {place:.3} s: picture of {:.3} s painted after {}",
        taken.at,
        ms(painted - asked)
    );
    show.player.hide();
    Ok(())
}

/// How soon the first picture is there, and how soon and how exactly each
/// place asked for.
async fn open(stage: &Rc<Stage<Buffer>>, file: &str, speed: Speed) -> Result<(), String> {
    println!(
        "  a reader that waits {:?} a read, {}",
        speed.wait,
        speed.rate.map_or("as fast as the disk".into(), |rate| {
            format!("{:.1} Mbit/s", rate as f64 * 8.0 / 1e6)
        })
    );
    for time in 0..5 {
        let show = Show::new(stage, USUAL, file, speed)?;
        let asked = clock();
        show.player.play();
        show.player.show();
        let (painted, _) = show.picture(asked).await?;
        println!(
            "  {}: first picture painted after {}",
            if time == 0 { "cold" } else { "again" },
            ms(painted - asked)
        );
        if time == 0 {
            println!("    {}", show.reads(painted - asked));
        }
        if time < 4 {
            show.player.hide();
            stage.sleep(0.3).await;
            continue;
        }
        stage.sleep(1.0).await;
        show.player.pause();
        stage.sleep(0.5).await;
        // Around a whole picture at 4 s, far away, the last one, the first.
        for number in [239, 240, 241, 570, 75, 466, RATE * SECONDS - 1, 0] {
            let asked = clock();
            // The middle of a picture, so rounding cannot pick its neighbour.
            let to = (f64::from(number) + 0.5) / f64::from(RATE);
            show.player.seek(to);
            let (painted, taken) = match show.picture(asked).await {
                Ok(found) => found,
                Err(why) => {
                    println!("  to {to:.4} s: {why}");
                    continue;
                }
            };
            let shows = seen(stage)?.number;
            println!(
                "  to {to:.4} s: picture of {:.4} s, number {shows} ({number} asked){}, painted \
                 after {}",
                taken.at,
                if shows == number { "" } else { " WRONG" },
                ms(painted - asked)
            );
            stage.sleep(0.2).await;
        }
        let given: u64 = show.file.reads().iter().map(|read| read.given).sum();
        println!(
            "  in all {} reads, {:.1} MB of {}",
            show.file.reads().len(),
            given as f64 / 1e6,
            megabytes(Path::new(file))
        );
        show.player.hide();
    }
    Ok(())
}

/// A menu opens and closes over the playing video.
async fn menu(show: &Show, picture: &Path) -> Result<(), String> {
    let stage = &show.stage;
    let asked = clock();
    show.player.play();
    show.player.show();
    show.ready().await?;
    stage.sleep(SETTLE).await;
    let from = clock();
    stage.set_menu(true);
    stage.sleep(1.5).await;
    let name = picture.file_name().unwrap_or_default().to_string_lossy();
    match save(stage, picture) {
        Ok(()) => println!("  menu over the video: SEE THE PICTURE {name}"),
        Err(why) => println!("  menu over the video: NOT SHOWN BY A PICTURE: {why}"),
    }
    println!(
        "  the menu stands from {:.1} s to {:.1} s after the start",
        from - asked,
        from - asked + 3.0
    );
    stage.sleep(1.5).await;
    stage.set_menu(false);
    stage.sleep(1.5).await;
    if show.under.is_none() {
        smooth(show, from, clock());
    }
    show.player.hide();
    Ok(())
}
