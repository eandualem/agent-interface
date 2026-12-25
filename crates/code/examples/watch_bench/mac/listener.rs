//! The driver's end of the process that has the watch.

use std::{
    ffi::OsStr,
    fmt::{self, Display},
    io::{BufRead as _, BufReader, Write as _},
    path::Path,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    thread,
    time::Duration,
};

use super::{hex, system::now};

/// After this long without a call no more is expected.
pub const QUIET: Duration = Duration::from_millis(150);
/// What is not told by then is lost.
pub const CALL: Duration = Duration::from_secs(5);
const FIRST_CALL: Duration = Duration::from_secs(30);

/// What a call has to be about.
pub enum What {
    /// Everything counts as changed.
    All,
    Git,
    /// A file or folder, relative to the top.
    At(String),
}

/// How a call was about it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum How {
    Exact,
    /// By a folder it lies in.
    Ancestor,
    All,
}

/// What the process has used since it began. None where it cannot be read.
#[derive(Clone, Copy)]
pub struct Used {
    /// Processor time in milliseconds, without that of Git.
    pub own: Option<f64>,
    pub git: Option<f64>,
    /// Megabytes of memory.
    pub held: Option<f64>,
    pub most: Option<f64>,
    /// How many times Git ran.
    pub runs: u64,
}

pub struct Counts {
    pub calls: u64,
    /// Those that say `all`.
    pub alls: u64,
    /// Those less than 40 ms after the one before.
    pub close: u64,
}

pub struct Listener {
    process: Child,
    questions: ChildStdin,
    answers: BufReader<ChildStdout>,
}

impl Display for What {
    fn fmt(&self, to: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::All => write!(to, "all"),
            Self::Git => write!(to, "git"),
            Self::At(path) => write!(to, "at {path}"),
        }
    }
}

impl Listener {
    /// The process, which watches nothing yet.
    pub fn new(program: &Path, top: &Path) -> Self {
        let mut process = Command::new(program)
            .arg("--worker")
            .arg(top)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the program that watches");
        let questions = process.stdin.take().expect("its input");
        let answers = BufReader::new(process.stdout.take().expect("its output"));
        Self {
            process,
            questions,
            answers,
        }
    }

    /// Start the watch and wait until all is watched. Says how many milliseconds
    /// the start took to return, and how many went by until the first call.
    pub fn start(&mut self) -> (f64, f64) {
        let [before, after] = self.numbers("start");
        let end = after + FIRST_CALL.as_nanos() as u64;
        let first = self.wait(&What::All, before, end);
        let (_, first) = first.expect("a first call within 30 seconds");
        self.quiet();
        (millis(before, after), millis(before, first))
    }

    pub fn ask(&mut self, question: impl Display) -> String {
        writeln!(self.questions, "{question}").expect("the process that watches is there");
        let mut line = String::new();
        self.answers.read_line(&mut line).expect("its answer");
        assert!(line.ends_with('\n'), "the process that watches has ended");
        line.trim_end().to_owned()
    }

    fn numbers<const N: usize>(&mut self, question: &str) -> [u64; N] {
        let answer = self.ask(question);
        let numbers = answer.split(' ').map(str::parse::<u64>);
        let numbers: Result<Vec<u64>, _> = numbers.collect();
        let numbers = numbers.ok().and_then(|numbers| numbers.try_into().ok());
        numbers.unwrap_or_else(|| panic!("{question}: {answer}"))
    }

    /// The first call about `what` from `since` until just before `until`.
    pub fn covered(&mut self, what: &What, since: u64, until: u64) -> Option<(How, u64)> {
        let answer = self.ask(format_args!("covers {since} {until} {what}"));
        let (how, at) = answer.split_once(' ')?;
        let how = match how {
            "exact" => How::Exact,
            "ancestor" => How::Ancestor,
            "all" => How::All,
            _ => panic!("{answer}"),
        };
        Some((how, at.parse().expect("a time")))
    }

    /// The same, waiting for it until then.
    pub fn wait(&mut self, what: &What, since: u64, until: u64) -> Option<(How, u64)> {
        loop {
            let covered = self.covered(what, since, until);
            if covered.is_some() || now() >= until {
                return covered;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Wait until no call has come for a while.
    pub fn quiet(&mut self) {
        let from = now();
        loop {
            let [last] = self.numbers("last");
            let end = last.max(from) + QUIET.as_nanos() as u64;
            let Some(left) = end.checked_sub(now()).filter(|left| *left > 0) else {
                return;
            };
            thread::sleep(Duration::from_nanos(left));
        }
    }

    pub fn forget(&mut self) {
        self.ask("forget");
    }

    pub fn counts(&mut self) -> Counts {
        let [calls, alls, close] = self.numbers("counts");
        Counts { calls, alls, close }
    }

    /// How many calls were about more than the file at `path`.
    pub fn calls_besides(&mut self, path: &str) -> u64 {
        let [calls] = self.numbers(&format!("besides {path}"));
        calls
    }

    /// The names told from `since` until just before `until` of what lies in
    /// `folder`, in hexadecimal digits.
    pub fn named(&mut self, folder: &str, since: u64, until: u64) -> String {
        self.ask(format_args!("named {since} {until} {folder}"))
    }

    /// Whether a call between two times has this very path, and not only a folder
    /// it lies in or `all`.
    pub fn is_named(&mut self, path: &str, since: u64, until: u64) -> bool {
        let (folder, name) = path.rsplit_once('/').expect("a file in a folder");
        let name = hex(OsStr::new(name));
        let told = self.named(folder, since, until);
        told.split(' ').any(|told| told == name)
    }

    pub fn used(&mut self) -> Used {
        let answer = self.ask("used");
        let values: Vec<Option<f64>> = answer.split(' ').map(|text| text.parse().ok()).collect();
        let [own, git, held, most, runs] = values[..] else {
            panic!("used: {answer}");
        };
        let part = |value: Option<f64>, of: f64| value.map(|value| value / of);
        Used {
            own: part(own, 1_000.0),
            git: part(git, 1_000.0),
            held: part(held, 1_000_000.0),
            most: part(most, 1_000_000.0),
            runs: runs.unwrap_or_default() as u64,
        }
    }

    /// Let it end, which it does when there are no more questions.
    pub fn end(self) {
        drop(self.questions);
        let mut process = self.process;
        let ended = process.wait().expect("the end of the process that watches");
        assert!(ended.success(), "the process that watches: {ended}");
    }
}

pub fn millis(from: u64, to: u64) -> f64 {
    to.saturating_sub(from) as f64 / 1_000_000.0
}
