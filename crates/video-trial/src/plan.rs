//! What is run and in which order: each case as a child process, one at a
//! time, each with a time limit.

use std::{
    io::Read as _,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::report::Report;

/// How often a first picture is measured, in new processes and in one.
pub const TIMES: usize = 5;
/// How long a clip plays, in seconds.
pub const PLAYED: u64 = 10;

/// One of the clips `clips.sh` makes.
#[derive(Debug, PartialEq)]
pub struct Clip {
    pub name: &'static str,
    /// Its frames per second.
    pub rate: f64,
}

const HD30: Clip = Clip {
    name: "hd30",
    rate: 30.0,
};
/// The same with its index at the end of the file.
const HD30_END: Clip = Clip {
    name: "hd30-end",
    rate: 30.0,
};
const UHD60: Clip = Clip {
    name: "uhd60",
    rate: 60.0,
};
/// Two minutes, to seek in.
const LONG: Clip = Clip {
    name: "long",
    rate: 30.0,
};
const CLIPS: [&Clip; 4] = [&HD30, &HD30_END, &UHD60, &LONG];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Player {
    /// The web view that the app uses.
    Web,
    /// AVFoundation, without a web view.
    Native,
}

impl Player {
    const ALL: [Self; 2] = [Self::Web, Self::Native];

    pub fn word(self) -> &'static str {
        match self {
            Self::Web => "web",
            Self::Native => "native",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Nothing plays: what the machine does by itself.
    Idle,
    /// The first picture, in a new process.
    Cold,
    /// The first picture, again and again in one process.
    Warm,
    /// Playing on for a while.
    Play,
    /// Exact places far apart.
    Seek,
}

impl Kind {
    const ALL: [Self; 5] = [Self::Idle, Self::Cold, Self::Warm, Self::Play, Self::Seek];

    fn word(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Cold => "cold",
            Self::Warm => "warm",
            Self::Play => "play",
            Self::Seek => "seek",
        }
    }

    /// Longer than the case takes, with every wait in it at its longest.
    fn limit(self) -> Duration {
        Duration::from_secs(match self {
            Self::Cold => 20,
            Self::Idle => 60,
            Self::Warm => 75,
            Self::Seek => 100,
            Self::Play => 115,
        })
    }
}

/// One process of the trial.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Case {
    pub kind: Kind,
    pub player: Player,
    pub clip: &'static Clip,
    /// The most a read gives, in MiB.
    pub piece: u64,
}

impl Case {
    fn new(kind: Kind, player: Player, clip: &'static Clip, piece: u64) -> Self {
        Self {
            kind,
            player,
            clip,
            piece,
        }
    }

    fn words(self) -> [String; 4] {
        [
            self.kind.word().to_owned(),
            self.player.word().to_owned(),
            self.clip.name.to_owned(),
            self.piece.to_string(),
        ]
    }

    /// The case that `words` name.
    pub fn read([kind, player, clip, piece]: [&str; 4]) -> Option<Self> {
        Some(Self {
            kind: Kind::ALL.into_iter().find(|it| it.word() == kind)?,
            player: Player::ALL.into_iter().find(|it| it.word() == player)?,
            clip: CLIPS.into_iter().find(|it| it.name == clip)?,
            piece: piece.parse().ok().filter(|piece| *piece > 0)?,
        })
    }
}

/// What a case printed: a name and a value on each line.
pub type Facts = Vec<(String, String)>;

/// Run every case with the clips in `folder`, then print the table.
pub fn run(folder: &Path) -> Result<(), String> {
    for clip in CLIPS {
        let file = folder.join(clip.name).with_extension("mp4");
        if !file.is_file() {
            return Err(format!("no clip at {}", file.display()));
        }
    }
    let mut report = Report::default();
    let mut run = |case: Case| {
        eprintln!("{}", case.words().join(" "));
        let facts = child(case, folder);
        let went = facts.is_ok();
        report.add(case, facts);
        went
    };

    for (clip, piece) in [(&HD30, 1), (&HD30_END, 1), (&UHD60, 1), (&UHD60, 4)] {
        // One that fails is not tried again: each failure costs its limit.
        let mut players = Player::ALL.to_vec();
        for _ in 0..TIMES {
            players.retain(|player| run(Case::new(Kind::Cold, *player, clip, piece)));
        }
        for player in players {
            run(Case::new(Kind::Warm, player, clip, piece));
        }
    }
    // Beside each clip that plays, before it and after it.
    let idle = Case::new(Kind::Idle, Player::Web, &HD30, 1);
    for clip in [&HD30, &UHD60] {
        run(idle);
        // There and back, so that a machine that warms up or slows down
        // meanwhile does so for both.
        for player in Player::ALL.into_iter().chain(Player::ALL.into_iter().rev()) {
            run(Case::new(Kind::Play, player, clip, 1));
        }
    }
    run(idle);
    for player in Player::ALL {
        run(Case::new(Kind::Seek, player, &LONG, 1));
    }

    print!("{report}");
    if report.failed() {
        return Err("not every case went through; the table says which".to_owned());
    }
    Ok(())
}

/// Run `case` in a process of its own and read what it prints.
fn child(case: Case, folder: &Path) -> Result<Facts, String> {
    let program = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut child = Command::new(program)
        .arg("case")
        .args(case.words())
        .arg(folder)
        // Never written to: a case ends itself when this closes, so that
        // none is left behind when this program is stopped.
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;
    let mut output = child.stdout.take().expect("a piped output");
    let printed = thread::spawn(move || {
        let mut text = String::new();
        let _ = output.read_to_string(&mut text);
        text
    });
    let until = Instant::now() + case.kind.limit();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            break Some(status);
        }
        if Instant::now() >= until {
            // Not waited for yet, so the process is still this child.
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        thread::sleep(Duration::from_millis(20));
    };
    let printed = printed.join().unwrap_or_default();
    let facts: Facts = printed
        .lines()
        .filter_map(|line| line.split_once(' '))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    match status {
        Some(status) if status.success() => Ok(facts),
        Some(status) => Err(facts
            .into_iter()
            .find(|(name, _)| name == "failed")
            .map_or_else(|| format!("ended with {status}"), |(_, why)| why)),
        None => Err(format!("stopped after {} s", case.kind.limit().as_secs())),
    }
}
