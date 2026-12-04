//! The generator's other activities (`agent-output --activity`): build and
//! test output, a growing log, a process monitor's full redraws and a
//! scrollback fill.
//!
//! Build, log and scrollback output scroll on the normal screen under a
//! status row that is rewritten in place after each batch of lines, as a
//! build tool's progress line is. The process monitor redraws the alternate
//! screen. Each shows the fresh-paint marker at the start of its bottom row,
//! so a narrow pane cuts the text after it rather than the marker; a row too
//! narrow for the whole marker leaves it out. Every activity is
//! deterministic from its seed.

use std::io::Write as _;

use crate::agent_output::{ALT_ENTER, ALT_LEAVE, Activity, painted};
use crate::payload::{self, Kind, Rng};

/// The activity names `--activity` takes, besides `agent`.
pub const NAMES: [&str; 4] = ["build", "log", "top", "scrollback"];

/// The frame rate an activity draws at by default.
pub fn default_fps(name: &str, accelerated: bool) -> f64 {
    match (name, accelerated) {
        // A process monitor refreshes about twice a second.
        ("top", false) => 2.0,
        ("top", true) => 60.0,
        (_, false) => 30.0,
        (_, true) => 120.0,
    }
}

/// Returns activity `name`, drawing `fps` frames a second.
pub fn new(
    name: &str,
    seed: u64,
    accelerated: bool,
    fps: f64,
    cols: usize,
    rows: usize,
) -> Result<Box<dyn Activity>, String> {
    let pick = |realistic: f64, fast: f64| if accelerated { fast } else { realistic };
    let status = Status::new(cols);
    let rng = Rng(seed);
    Ok(match name {
        "build" => Box::new(Build {
            rng,
            status,
            lines: Lines::new(pick(30.0, 3_000.0), fps),
            stage: Stage::Compile,
            step: 0,
            total: 0,
            current: String::new(),
        }),
        "log" => Box::new(Log {
            rng,
            status,
            lines: Lines::new(pick(20.0, 3_000.0), fps),
            written: 0,
            burst_left: 0,
            fps,
        }),
        "top" => Box::new(Top::new(rng, cols, rows)),
        "scrollback" => {
            let mut text = payload::generate(Kind::Ascii, seed, 1 << 20);
            text.truncate(text.len() - payload::TAIL.len());
            Box::new(Scrollback {
                text,
                at: 0,
                status,
                lines: Lines::new(pick(2_000.0, 100_000.0), fps),
                written: 0,
                total: 100_000,
            })
        }
        other => return Err(format!("--activity: cannot use {other:?}")),
    })
}

/// How many lines each frame writes, for a steady rate per second.
struct Lines {
    per_frame: f64,
    owed: f64,
}

impl Lines {
    fn new(per_second: f64, fps: f64) -> Self {
        Self {
            per_frame: per_second / fps,
            owed: 0.0,
        }
    }

    /// The lines due this frame, `factor` times the usual rate.
    fn due(&mut self, factor: f64) -> usize {
        self.owed += self.per_frame * factor;
        let due = self.owed.floor();
        self.owed -= due;
        due as usize
    }
}

/// The status row under scrolling output, with the marker.
struct Status {
    cols: usize,
    marker: Option<String>,
}

impl Status {
    fn new(cols: usize) -> Self {
        Self { cols, marker: None }
    }

    fn mark(&mut self, line: &str) {
        let request = line.trim();
        if !request.is_empty() {
            self.marker = Some(painted(request));
        }
    }

    /// Clears the status row, so lines written next replace it.
    fn clear(out: &mut Vec<u8>) {
        out.extend_from_slice(b"\r\x1b[0m\x1b[K");
    }

    /// Writes the status row: the marker, then `text`, cut short of the last
    /// column so the cursor stays on the row.
    fn write(&self, out: &mut Vec<u8>, text: &str) {
        let width = self.cols.saturating_sub(1);
        let row = format!("{}{text}", marked(self.marker.as_deref(), width));
        let row: String = row.chars().take(width).collect();
        let _ = write!(out, "\x1b[0;1m{row}\x1b[0m");
    }
}

/// `mark MARKER  ` to start a row of `width` columns, or nothing when there
/// is no marker or the row cannot hold it whole.
fn marked(marker: Option<&str>, width: usize) -> String {
    marker
        .map(|marker| format!("mark {marker}  "))
        .filter(|start| start.chars().count() <= width)
        .unwrap_or_default()
}

fn word(rng: &mut Rng) -> String {
    let mut bytes = Vec::new();
    payload::push_word(rng, &mut bytes);
    String::from_utf8(bytes).expect("words are ASCII")
}

fn words(rng: &mut Rng, count: usize) -> String {
    (0..count).map(|_| word(rng)).collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Compile,
    Test,
}

/// A build and its tests, over and over: compiler lines with warnings, a
/// progress row, test results and a summary.
struct Build {
    rng: Rng,
    status: Status,
    lines: Lines,
    stage: Stage,
    step: usize,
    total: usize,
    current: String,
}

impl Build {
    fn line(&mut self, out: &mut Vec<u8>) {
        if self.step == self.total {
            self.step = 0;
            if self.total > 0 && self.stage == Stage::Test {
                let _ = writeln!(
                    out,
                    "\x1b[0mtest result: \x1b[32mok\x1b[0m. {} passed; 0 failed; 0 ignored; finished in {}.{:02}s",
                    self.total,
                    self.rng.range(1, 90),
                    self.rng.below(100)
                );
                self.stage = Stage::Compile;
            } else if self.total > 0 {
                let _ = writeln!(
                    out,
                    "\x1b[0;1;32m    Finished\x1b[0m `test` profile [unoptimized + debuginfo] target(s) in {}.{:02}s",
                    self.rng.range(1, 300),
                    self.rng.below(100)
                );
                self.stage = Stage::Test;
            }
            self.total = match self.stage {
                Stage::Compile => self.rng.range(150, 400),
                Stage::Test => self.rng.range(200, 2_000),
            };
            return;
        }
        self.step += 1;
        match self.stage {
            Stage::Compile => {
                self.current = word(&mut self.rng);
                let _ = writeln!(
                    out,
                    "\x1b[0;1;32m   Compiling\x1b[0m {} v{}.{}.{}",
                    self.current,
                    self.rng.below(3),
                    self.rng.below(40),
                    self.rng.below(20)
                );
                if self.rng.chance(5) {
                    let name = word(&mut self.rng);
                    let _ = write!(
                        out,
                        "\x1b[0;1;33mwarning\x1b[0;1m: unused variable: `{name}`\x1b[0m\n\
                         \x1b[0;1;34m  --> \x1b[0msrc/{}.rs:{}:{}\n\
                         \x1b[0;1;34m   |\x1b[0m\n\
                         \x1b[0;1;34m   = \x1b[0;1mnote\x1b[0m: {}\n",
                        self.current,
                        self.rng.range(1, 900),
                        self.rng.range(1, 80),
                        words(&mut self.rng, 6)
                    );
                }
            }
            Stage::Test => {
                let failed = self.rng.chance(1);
                let _ = writeln!(
                    out,
                    "\x1b[0mtest {}::{}::{} ... {}",
                    word(&mut self.rng),
                    word(&mut self.rng),
                    words(&mut self.rng, 3).replace(' ', "_"),
                    if failed {
                        "\x1b[31mFAILED\x1b[0m"
                    } else {
                        "\x1b[32mok\x1b[0m"
                    }
                );
            }
        }
    }
}

impl Activity for Build {
    fn frame(&mut self, out: &mut Vec<u8>) {
        Status::clear(out);
        for _ in 0..self.lines.due(1.0) {
            self.line(out);
        }
        let text = match self.stage {
            Stage::Compile => {
                let done = 25 * self.step / self.total.max(1);
                format!(
                    "    Building [{}>{}] {}/{}: {}",
                    "=".repeat(done),
                    " ".repeat(25 - done),
                    self.step,
                    self.total,
                    self.current
                )
            }
            Stage::Test => format!("     Running {}/{} tests", self.step, self.total),
        };
        self.status.write(out, &text);
    }

    fn mark(&mut self, line: &str) {
        self.status.mark(line);
    }

    fn resize(&mut self, cols: usize, _rows: usize) {
        self.status.cols = cols;
    }
}

/// A growing log, as `tail -f` shows it, with now and then a second of
/// twenty times the usual rate.
struct Log {
    rng: Rng,
    status: Status,
    lines: Lines,
    written: u64,
    burst_left: u64,
    fps: f64,
}

impl Activity for Log {
    fn frame(&mut self, out: &mut Vec<u8>) {
        Status::clear(out);
        if self.burst_left == 0 && self.rng.below(self.fps as usize * 20 + 1) == 0 {
            self.burst_left = self.fps as u64;
        }
        let factor = if self.burst_left > 0 {
            self.burst_left -= 1;
            20.0
        } else {
            1.0
        };
        for _ in 0..self.lines.due(factor) {
            // Ten lines a second of log time, from a fixed start, so the
            // timestamps follow the seed rather than the clock.
            let millis = self.written * 100;
            let (level, colour) = match self.rng.below(100) {
                0..=79 => ("INFO ", "32"),
                80..=89 => ("DEBUG", "34"),
                90..=96 => ("WARN ", "33"),
                _ => ("ERROR", "31"),
            };
            let count = self.rng.range(3, 14);
            let _ = writeln!(
                out,
                "\x1b[0;2m2026-01-01T{:02}:{:02}:{:02}.{:03}Z\x1b[0m \x1b[{colour}m{level}\x1b[0m \x1b[2m{}::{}:\x1b[0m {} {}={}",
                millis / 3_600_000 % 24,
                millis / 60_000 % 60,
                millis / 1_000 % 60,
                millis % 1_000,
                word(&mut self.rng),
                word(&mut self.rng),
                words(&mut self.rng, count),
                word(&mut self.rng),
                self.rng.below(100_000)
            );
            self.written += 1;
        }
        let text = format!("-- following, {} lines --", self.written);
        self.status.write(out, &text);
    }

    fn mark(&mut self, line: &str) {
        self.status.mark(line);
    }

    fn resize(&mut self, cols: usize, _rows: usize) {
        self.status.cols = cols;
    }
}

/// A process monitor: CPU and memory meters and a sorted process table,
/// redrawn in full every frame.
struct Top {
    rng: Rng,
    cols: usize,
    rows: usize,
    frame: u64,
    cpus: Vec<usize>,
    /// Each process's name and CPU use in tenths of a percent.
    processes: Vec<(String, usize)>,
    marker: Option<String>,
}

impl Top {
    fn new(mut rng: Rng, cols: usize, rows: usize) -> Self {
        let processes = (0..200).map(|_| (word(&mut rng), rng.below(400))).collect();
        let mut top = Self {
            rng,
            cols: 0,
            rows: 0,
            frame: 0,
            cpus: vec![0; 8],
            processes,
            marker: None,
        };
        top.resize(cols, rows);
        top
    }

    fn row(&self, out: &mut Vec<u8>, row: usize, sgr: &str, text: &str) {
        let text: String = text.chars().take(self.cols).collect();
        let _ = write!(out, "\x1b[{row};1H\x1b[{sgr}m{text}\x1b[0m\x1b[K");
    }

    fn meter(&self, label: &str, fraction: usize, tail: &str) -> String {
        let width = (self.cols / 2)
            .saturating_sub(label.len() + tail.len() + 4)
            .max(1);
        let bars = width * fraction.min(1_000) / 1_000;
        format!(
            "{label}[{}{}{tail}]",
            "|".repeat(bars),
            " ".repeat(width - bars)
        )
    }
}

impl Activity for Top {
    fn start(&self) -> &'static [u8] {
        ALT_ENTER
    }

    fn end(&self) -> &'static [u8] {
        ALT_LEAVE
    }

    fn frame(&mut self, out: &mut Vec<u8>) {
        self.frame += 1;
        for cpu in &mut self.cpus {
            *cpu = (*cpu + self.rng.below(200)).saturating_sub(self.rng.below(200)) % 1_000;
        }
        for process in &mut self.processes {
            process.1 = (process.1 + self.rng.below(60)).saturating_sub(self.rng.below(60)) % 1_000;
        }
        let mut sorted: Vec<&(String, usize)> = self.processes.iter().collect();
        sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut row = 1;
        for pair in self.cpus.chunks(2) {
            let left = self.meter(
                &format!("{:>3}", row * 2 - 1),
                pair[0],
                &format!("{:5.1}%", pair[0] as f64 / 10.0),
            );
            let right = self.meter(
                &format!("{:>3}", row * 2),
                pair[1],
                &format!("{:5.1}%", pair[1] as f64 / 10.0),
            );
            self.row(out, row, "0;32", &format!("{left} {right}"));
            row += 1;
        }
        let memory = self.meter("  Mem", 600, " 9.61G/16.0G");
        self.row(out, row, "0;36", &memory);
        let load = self.cpus.iter().sum::<usize>() as f64 / 1_000.0;
        let tasks = format!(
            "  Tasks: {}, {} thr; {} running   Load average: {load:.2}   Uptime: {}s",
            self.processes.len(),
            self.processes.len() * 9,
            self.rng.range(1, 9),
            self.frame
        );
        self.row(out, row + 1, "0", &tasks);
        self.row(
            out,
            row + 3,
            "0;30;42",
            &format!(
                "{:<w$}",
                "    PID USER       PRI  NI  VIRT   RES S  CPU%  MEM%   TIME+  Command",
                w = self.cols
            ),
        );
        let first = row + 4;
        for (index, (name, cpu)) in sorted.iter().enumerate() {
            let at = first + index;
            if at >= self.rows {
                break;
            }
            let sgr = if index == 0 { "0;30;46" } else { "0" };
            let text = format!(
                "{:>7} user        20   0 {:>4}M {:>4}M {} {:5.1} {:5.1} {:>3}:{:02}.{:02} {name}",
                1_000 + index * 7,
                self.rng.range(100, 9_000),
                self.rng.range(10, 900),
                if *cpu > 500 { 'R' } else { 'S' },
                *cpu as f64 / 10.0,
                (*cpu % 97) as f64 / 10.0,
                self.frame / 60,
                self.frame % 60,
                self.rng.below(100)
            );
            self.row(out, at, sgr, &format!("{text:<w$}", w = self.cols));
        }
        let marker = marked(self.marker.as_deref(), self.cols);
        self.row(
            out,
            self.rows,
            "0",
            &format!(
                "{marker}F1Help  F2Setup  F3Search  F4Filter  F5Tree  F6Sort  F9Kill  F10Quit"
            ),
        );
    }

    fn mark(&mut self, line: &str) {
        let request = line.trim();
        if !request.is_empty() {
            self.marker = Some(painted(request));
        }
    }

    fn resize(&mut self, cols: usize, rows: usize) {
        self.cols = cols.max(40);
        self.rows = rows.max(12);
    }
}

/// Fills the pane's history: log lines as fast as the rate allows until
/// `total` are written, then only the status row.
struct Scrollback {
    text: Vec<u8>,
    at: usize,
    status: Status,
    lines: Lines,
    written: usize,
    total: usize,
}

impl Activity for Scrollback {
    fn frame(&mut self, out: &mut Vec<u8>) {
        Status::clear(out);
        let due = self.lines.due(1.0).min(self.total - self.written);
        for _ in 0..due {
            let end = self.text[self.at..]
                .iter()
                .position(|&byte| byte == b'\n')
                .map_or(self.text.len(), |end| self.at + end + 1);
            out.extend_from_slice(&self.text[self.at..end]);
            self.at = if end >= self.text.len() { 0 } else { end };
            self.written += 1;
        }
        let text = format!("-- {} of {} lines written --", self.written, self.total);
        self.status.write(out, &text);
    }

    fn mark(&mut self, line: &str) {
        self.status.mark(line);
    }

    fn resize(&mut self, cols: usize, _rows: usize) {
        self.status.cols = cols;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(name: &str, seed: u64, count: usize) -> Vec<u8> {
        let mut activity = new(name, seed, true, 120.0, 100, 30).unwrap();
        let mut out = Vec::new();
        for _ in 0..count {
            activity.frame(&mut out);
        }
        out
    }

    #[test]
    fn every_activity_follows_its_seed() {
        for name in NAMES {
            let first = frames(name, 2, 300);
            assert_eq!(first, frames(name, 2, 300), "{name}");
            assert_ne!(first, frames(name, 3, 300), "{name}");
        }
        assert!(new("nothing", 1, false, 30.0, 80, 24).is_err());
    }

    /// The bottom row a frame of `name` draws in a pane `cols` wide.
    fn bottom_row(name: &str, cols: usize) -> String {
        let mut activity = new(name, 1, false, 30.0, cols, 30).unwrap();
        activity.mark("probe-3\n");
        let mut out = Vec::new();
        activity.frame(&mut out);
        let text = String::from_utf8(out).unwrap();
        // The last row, or what follows the last line end.
        match text.rfind("\x1b[30;1H") {
            Some(at) if name == "top" => text[at..].to_owned(),
            _ => text[text.rfind('\n').map_or(0, |at| at + 1)..].to_owned(),
        }
    }

    #[test]
    fn the_marker_starts_the_bottom_row_of_every_activity_in_a_narrow_pane() {
        let marker = format!("mark {}", painted("probe-3"));
        for name in NAMES {
            // A pane of a four- or five-pane tab is about 40 columns wide.
            for cols in [40, 60, 200] {
                let row = bottom_row(name, cols);
                assert!(row.contains(&marker), "{name} at {cols}: {row:?}");
            }
        }
    }

    #[test]
    fn a_row_too_narrow_for_the_marker_leaves_it_out() {
        assert_eq!(
            marked(Some("seen-0123456789abcdef"), 28),
            "mark seen-0123456789abcdef  "
        );
        assert_eq!(marked(Some("seen-0123456789abcdef"), 27), "");
        assert_eq!(marked(None, 80), "");
    }

    #[test]
    fn the_status_row_stays_short_of_the_last_column() {
        let mut status = Status::new(20);
        status.mark("x");
        let mut out = Vec::new();
        status.write(&mut out, "a long status row of text");
        let text = String::from_utf8(out).unwrap();
        let visible: String = text.replace("\x1b[0;1m", "").replace("\x1b[0m", "");
        assert_eq!(visible.chars().count(), 19);
    }

    #[test]
    fn scrollback_stops_at_its_total() {
        let mut activity = Scrollback {
            text: b"one\ntwo\n".to_vec(),
            at: 0,
            status: Status::new(80),
            lines: Lines::new(30.0, 1.0),
            written: 0,
            total: 50,
        };
        let mut out = Vec::new();
        for _ in 0..3 {
            activity.frame(&mut out);
        }
        assert_eq!(out.iter().filter(|&&byte| byte == b'\n').count(), 50);
    }
}
