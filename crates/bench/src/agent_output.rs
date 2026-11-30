//! `agent-output`: what an agent's terminal interface writes, for the stress
//! test (`BENCHMARKING.md`).
//!
//! It runs inside a pane and draws like a full-screen agent program. On the
//! alternate screen, each frame redraws the whole screen inside a
//! synchronized update (DEC mode 2026): a title row, a transcript of
//! coloured Markdown and code streamed in a word at a time, wide, combining
//! and emoji text, tool output arriving in bursts, a spinner and a status
//! row. Every so often it leaves the alternate screen for a moment, as an
//! agent does when it hands the terminal back, and then returns.
//!
//! The frames are a function of the seed, the rate and the pane's size, so
//! runs with the same ones write the same bytes in the same order. Only the
//! frames' timing and the fresh-paint marker vary.
//!
//! The fresh-paint marker: each line read from standard input is a request,
//! and the next frame, drawn at once, and every frame after it until the next
//! request show the marker [`painted`] derives from it on the bottom row. A
//! harness sends a unique token with `tmux send-keys -t PANE TOKEN Enter`
//! and watches for its marker on screen. The marker never contains the
//! token, so input echoed by the terminal can never pass for a fresh paint;
//! echo is also off while it runs. Blank lines are ignored. While the
//! alternate screen is left, a new marker is printed as a line.

use std::collections::VecDeque;
use std::io::{self, BufRead, IsTerminal, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::activities;
use crate::options::Options;
use crate::payload::{self, Rng};
use crate::producers;

/// Begin a synchronized update (DEC mode 2026).
pub const SYNC_BEGIN: &[u8] = b"\x1b[?2026h";
/// End a synchronized update.
pub const SYNC_END: &[u8] = b"\x1b[?2026l";
/// Enter the alternate screen and hide the cursor.
pub const ALT_ENTER: &[u8] = b"\x1b[?1049h\x1b[?25l";
/// Leave the alternate screen and show the cursor.
pub const ALT_LEAVE: &[u8] = b"\x1b[0m\x1b[?1049l\x1b[?25h";

const SPINNER: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

/// The smallest screen it draws for; a smaller pane wraps its rows.
const MIN_COLS: usize = 30;
const MIN_ROWS: usize = 6;
/// Finished transcript lines kept for redrawing: more than the longest
/// tool burst, so every burst line is written.
const KEPT_LINES: usize = 2_500;

/// How fast the output comes.
#[derive(Clone, Copy)]
pub struct Rate {
    /// Frames drawn per second.
    pub fps: f64,
    /// Columns of streamed text shown per second.
    columns_per_second: f64,
    /// Lines of output in one tool call's burst.
    burst: (usize, usize),
    /// Seconds spent thinking between blocks, with only the spinner moving.
    think: (f64, f64),
    /// Blocks written before leaving the alternate screen.
    blocks: (usize, usize),
    /// Seconds spent off the alternate screen each time.
    away: f64,
}

/// About the pace of an agent answering a person: a 30 Hz redraw, text at a
/// few hundred characters a second and tool output tens of lines at a time.
pub const REALISTIC: Rate = Rate {
    fps: 30.0,
    columns_per_second: 300.0,
    burst: (5, 80),
    think: (0.5, 3.0),
    blocks: (15, 30),
    away: 1.0,
};

/// The same output much faster: 120 Hz, text a screenful at a time and
/// bursts of hundreds to thousands of lines.
pub const ACCELERATED: Rate = Rate {
    fps: 120.0,
    columns_per_second: 20_000.0,
    burst: (200, 2_000),
    think: (0.0, 0.2),
    blocks: (15, 30),
    away: 0.25,
};

/// One kind of output the generator writes, a frame at a time: the agent
/// screen here, or one of [`activities`].
pub trait Activity {
    /// What to write before the first frame.
    fn start(&self) -> &'static [u8] {
        b""
    }

    /// What to write after the last frame.
    fn end(&self) -> &'static [u8] {
        b"\x1b[0m\n"
    }

    /// Moves on by one frame and appends what it draws to `out`.
    fn frame(&mut self, out: &mut Vec<u8>);

    /// Takes a marker request line from standard input.
    fn mark(&mut self, line: &str);

    fn resize(&mut self, cols: usize, rows: usize);
}

impl Activity for Agent {
    fn start(&self) -> &'static [u8] {
        ALT_ENTER
    }

    fn end(&self) -> &'static [u8] {
        b"\x1b[?2026l\x1b[0m\x1b[?1049l\x1b[?25h"
    }

    fn frame(&mut self, out: &mut Vec<u8>) {
        Agent::frame(self, out);
    }

    fn mark(&mut self, line: &str) {
        Agent::mark(self, line);
    }

    fn resize(&mut self, cols: usize, rows: usize) {
        Agent::resize(self, cols, rows);
    }
}

/// `agent-output`: draws `--activity` output until `--seconds` pass, or
/// until it is stopped when `--seconds` is 0, the default.
pub fn run(options: &Options) -> Result<(), String> {
    let accelerated = match options.get("rate", String::from("realistic"))?.as_str() {
        "realistic" => false,
        "accelerated" => true,
        other => return Err(format!("--rate: cannot use {other:?}")),
    };
    let rate = if accelerated { ACCELERATED } else { REALISTIC };
    let name: String = options.get("activity", String::from("agent"))?;
    let default_fps = if name == "agent" {
        rate.fps
    } else {
        activities::default_fps(&name, accelerated)
    };
    let fps: f64 = options.get("fps", default_fps)?;
    let bytes_per_second: f64 = options.get("bytes-per-second", 0.0)?;
    let seconds: f64 = options.get("seconds", 0.0)?;
    for (name, value) in [
        ("fps", fps),
        ("bytes-per-second", bytes_per_second),
        ("seconds", seconds),
    ] {
        if !(value.is_finite() && value >= 0.0) {
            return Err(format!("--{name}: cannot use {value}"));
        }
    }
    let fixed_cols: usize = options.get("cols", 0)?;
    let fixed_rows: usize = options.get("rows", 0)?;
    let size = |measured: Option<(usize, usize)>| {
        let (cols, rows) = measured.unwrap_or((80, 24));
        (
            if fixed_cols > 0 { fixed_cols } else { cols },
            if fixed_rows > 0 { fixed_rows } else { rows },
        )
    };
    let (cols, rows) = size(producers::terminal_size());
    let resized = Arc::new(AtomicBool::new(false));
    signal_hook::flag::register(signal_hook::consts::SIGWINCH, Arc::clone(&resized))
        .map_err(|error| format!("cannot watch for resizes: {error}"))?;
    let marks = read_marks();
    let echo = Echo::off();
    // `--fps 0` draws as fast as the pane takes it; the content still moves
    // on at the rate's own frame rate.
    let model_fps = if fps > 0.0 { fps } else { default_fps };
    let seed = options.get("seed", 1)?;
    let mut agent: Box<dyn Activity> = if name == "agent" {
        Box::new(Agent::new(seed, rate, model_fps, cols, rows))
    } else {
        activities::new(&name, seed, accelerated, model_fps, cols, rows)?
    };
    let interval = (fps > 0.0).then(|| Duration::from_secs_f64(1.0 / fps));
    let start = Instant::now();
    let end = (seconds > 0.0).then(|| start + Duration::from_secs_f64(seconds));
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut frame = agent.start().to_vec();
    let mut next = start;
    let mut written = 0u64;
    let result = loop {
        if resized.swap(false, Ordering::Relaxed) {
            let (cols, rows) = size(producers::terminal_size());
            agent.resize(cols, rows);
        }
        agent.frame(&mut frame);
        if let Err(error) = out.write_all(&frame).and_then(|()| out.flush()) {
            break Err(error.to_string());
        }
        written += frame.len() as u64;
        frame.clear();
        let now = Instant::now();
        if end.is_some_and(|end| now >= end) {
            break Ok(());
        }
        // The next frame is due at the frame rate, later if that would pass
        // the byte rate, and at once if it is already late.
        next = interval.map_or(now, |interval| (next + interval).max(now));
        if bytes_per_second > 0.0 {
            next = next.max(start + Duration::from_secs_f64(written as f64 / bytes_per_second));
        }
        if let Some(end) = end {
            next = next.min(end);
        }
        let wait = next.saturating_duration_since(now);
        match marks.recv_timeout(wait) {
            Ok(text) => agent.mark(&text),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // Standard input has ended, so no more markers can come.
            Err(mpsc::RecvTimeoutError::Disconnected) => thread::sleep(wait),
        }
    };
    let _ = out.write_all(agent.end());
    let _ = out.flush();
    drop(echo);
    result
}

/// Sends each line of standard input to the receiver it returns.
fn read_marks() -> mpsc::Receiver<String> {
    let (send, marks) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if send.send(line).is_err() {
                break;
            }
        }
    });
    marks
}

/// Terminal echo, turned off so markers sent as input are not drawn, and on
/// again when this is dropped.
struct Echo(bool);

impl Echo {
    fn off() -> Self {
        Self(io::stdin().is_terminal() && stty("-echo"))
    }
}

impl Drop for Echo {
    fn drop(&mut self) {
        if self.0 {
            stty("echo");
        }
    }
}

/// Runs `stty setting` on standard input and returns whether it succeeded.
fn stty(setting: &str) -> bool {
    Command::new("stty")
        .arg(setting)
        .stdin(Stdio::inherit())
        .status()
        .is_ok_and(|status| status.success())
}

/// How a piece of the transcript looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    Plain,
    Bold,
    Heading,
    Inline,
    Keyword,
    Literal,
    Number,
    Comment,
    Gutter,
    Tool,
    Dim,
    Prompt,
    Fence,
}

impl Style {
    /// The SGR parameters, each starting from the default style.
    fn sgr(self) -> &'static str {
        match self {
            Style::Plain => "0",
            Style::Bold => "0;1",
            Style::Heading => "0;1;38;5;75",
            Style::Inline => "0;38;5;180;48;5;236",
            Style::Keyword => "0;38;5;170",
            Style::Literal => "0;38;5;114",
            Style::Number => "0;38;5;215",
            Style::Comment => "0;3;38;5;244",
            Style::Gutter => "0;38;5;240",
            Style::Tool => "0;1;38;2;80;200;120",
            Style::Dim => "0;2",
            Style::Prompt => "0;38;5;250;48;5;235",
            Style::Fence => "0;38;5;244",
        }
    }
}

/// A piece of text that is never split across rows.
#[derive(Debug, PartialEq, Eq)]
struct Token {
    text: String,
    /// The columns it takes.
    width: usize,
    style: Style,
    /// Whether a space comes before it, unless it starts a row.
    space: bool,
}

type Line = Vec<Token>;

/// A token of characters one column wide each.
fn narrow(text: &str, style: Style, space: bool) -> Token {
    Token {
        text: text.to_owned(),
        width: text.chars().count(),
        style,
        space,
    }
}

/// A token from one of the payload generators, which return the width.
fn generated(
    rng: &mut Rng,
    push: fn(&mut Rng, &mut Vec<u8>) -> usize,
    style: Style,
    space: bool,
) -> Token {
    let mut bytes = Vec::new();
    let width = push(rng, &mut bytes);
    Token {
        text: String::from_utf8(bytes).expect("generated text is UTF-8"),
        width,
        style,
        space,
    }
}

fn number(rng: &mut Rng, style: Style, space: bool) -> Token {
    narrow(&rng.below(100_000).to_string(), style, space)
}

/// A word of Markdown prose: mostly plain, some bold, some inline code and
/// some multilingual text with wide, combining and emoji characters.
fn prose_word(rng: &mut Rng) -> Token {
    match rng.below(100) {
        0..=69 => generated(rng, payload::push_word, Style::Plain, true),
        70..=77 => generated(rng, payload::push_word, Style::Bold, true),
        78..=85 => {
            let word = generated(rng, payload::push_word, Style::Inline, true);
            narrow(&format!("`{}`", word.text), Style::Inline, true)
        }
        _ => generated(rng, payload::push_unicode_segment, Style::Plain, true),
    }
}

fn words(rng: &mut Rng, line: &mut Line, count: usize, word: fn(&mut Rng) -> Token) {
    for _ in 0..count {
        line.push(word(rng));
    }
}

const KEYWORDS: &[&str] = &[
    "fn", "let", "mut", "match", "if", "else", "return", "pub", "impl", "use", "for", "in",
    "while", "struct", "enum", "async", "await", "const",
];
const PUNCTUATION: &[&str] = &[
    "(", ")", "{", "}", ";", "=", "->", "::", "&", ",", "=>", "?",
];

fn code_token(rng: &mut Rng) -> Token {
    match rng.below(10) {
        0 | 1 => narrow(rng.pick(KEYWORDS), Style::Keyword, true),
        2..=4 | 9 => generated(rng, payload::push_word, Style::Plain, true),
        5 | 6 => narrow(rng.pick(PUNCTUATION), Style::Plain, true),
        7 => {
            let word = generated(rng, payload::push_word, Style::Literal, true);
            narrow(&format!("\"{}\"", word.text), Style::Literal, true)
        }
        _ => number(rng, Style::Number, true),
    }
}

/// A word of tool output: words, numbers and source locations.
fn output_word(rng: &mut Rng) -> Token {
    match rng.below(10) {
        0..=6 => generated(rng, payload::push_word, Style::Dim, true),
        7 | 8 => number(rng, Style::Dim, true),
        _ => {
            let file = generated(rng, payload::push_word, Style::Dim, true);
            let place = format!(
                "src/{}.rs:{}:{}",
                file.text,
                rng.range(1, 900),
                rng.range(1, 80)
            );
            narrow(&place, Style::Dim, true)
        }
    }
}

/// One step of the conversation the transcript shows.
struct Block {
    lines: Vec<Line>,
    /// Shown a word at a time, rather than all at once.
    streamed: bool,
    /// What the spinner says the agent is doing.
    verb: &'static str,
}

fn block(rng: &mut Rng, burst: (usize, usize)) -> Block {
    let mut lines = Vec::new();
    let (streamed, verb) = match rng.below(100) {
        0..=14 => {
            let mut prompt = vec![narrow("›", Style::Prompt, false)];
            let count = rng.range(4, 30);
            words(rng, &mut prompt, count, |rng| {
                let mut word = prose_word(rng);
                word.style = Style::Prompt;
                word
            });
            lines.push(prompt);
            (false, "Reading")
        }
        15..=54 => {
            if rng.chance(40) {
                let mut heading = vec![narrow("##", Style::Heading, false)];
                let count = rng.range(2, 6);
                words(rng, &mut heading, count, |rng| {
                    generated(rng, payload::push_word, Style::Heading, true)
                });
                lines.push(heading);
                lines.push(Vec::new());
            }
            for _ in 0..rng.range(1, 3) {
                let mut paragraph = Vec::new();
                let count = rng.range(12, 70);
                words(rng, &mut paragraph, count, prose_word);
                paragraph[0].space = false;
                lines.push(paragraph);
                lines.push(Vec::new());
            }
            if rng.chance(40) {
                for _ in 0..rng.range(2, 5) {
                    let mut item = vec![narrow("  •", Style::Plain, false)];
                    let count = rng.range(3, 16);
                    words(rng, &mut item, count, prose_word);
                    lines.push(item);
                }
                lines.push(Vec::new());
            }
            (true, "Writing")
        }
        55..=74 => {
            lines.push(vec![narrow("```rust", Style::Fence, false)]);
            for line_number in 1..=rng.range(4, 30) {
                let mut line = vec![narrow(&format!("{line_number:>4} "), Style::Gutter, false)];
                let indent = 4 * rng.below(4);
                if indent > 0 {
                    line.push(narrow(&" ".repeat(indent), Style::Plain, false));
                }
                for index in 0..rng.range(2, 12) {
                    let mut token = code_token(rng);
                    token.space = index > 0;
                    line.push(token);
                }
                if rng.chance(15) {
                    line.push(narrow("//", Style::Comment, true));
                    for _ in 0..rng.range(2, 8) {
                        line.push(generated(rng, payload::push_word, Style::Comment, true));
                    }
                }
                lines.push(line);
            }
            lines.push(vec![narrow("```", Style::Fence, false)]);
            lines.push(Vec::new());
            (true, "Writing")
        }
        _ => {
            let tool = *rng.pick(&["Bash", "Read", "Grep", "Edit", "Search"]);
            let mut call = vec![
                narrow("⏺", Style::Tool, false),
                narrow(tool, Style::Bold, true),
                narrow("(", Style::Plain, true),
            ];
            let count = rng.range(1, 6);
            words(rng, &mut call, count, |rng| {
                generated(rng, payload::push_word, Style::Plain, true)
            });
            call.push(narrow(")", Style::Plain, true));
            lines.push(call);
            for index in 0..rng.range(burst.0, burst.1) {
                let lead = if index == 0 { "  ⎿" } else { "   " };
                let mut line = vec![narrow(lead, Style::Dim, false)];
                let count = rng.range(3, 15);
                words(rng, &mut line, count, output_word);
                lines.push(line);
            }
            lines.push(Vec::new());
            (false, "Running")
        }
    };
    Block {
        lines,
        streamed,
        verb,
    }
}

/// Columns a token takes in a row after `previous` tokens.
fn cost(token: &Token, previous: usize) -> usize {
    token.width + usize::from(token.space && previous > 0)
}

/// Splits `line` into rows of at most `cols` columns, between tokens; a
/// token wider than `cols` gets a row of its own.
fn wrap(line: &[Token], cols: usize) -> Vec<&[Token]> {
    let mut rows = Vec::new();
    let mut start = 0;
    let mut width = 0;
    for (index, token) in line.iter().enumerate() {
        let needed = cost(token, index - start);
        if index > start && width + needed > cols {
            rows.push(&line[start..index]);
            start = index;
            width = token.width;
        } else {
            width += needed;
        }
    }
    rows.push(&line[start..]);
    rows
}

enum Phase {
    /// Only the spinner moves, for this many more frames.
    Think(u64),
    /// `block` is shown up to its first `shown` columns.
    Stream {
        block: Vec<Line>,
        shown: usize,
        total: usize,
    },
    /// Off the alternate screen for this many more frames.
    Away(u64),
}

/// The agent's screen, which moves on one frame at a time.
pub struct Agent {
    rng: Rng,
    rate: Rate,
    /// The frame rate the content moves on at.
    fps: f64,
    seed: u64,
    cols: usize,
    rows: usize,
    frame: u64,
    /// Finished transcript lines, newest last.
    lines: VecDeque<Line>,
    phase: Phase,
    /// Blocks still to write before leaving the alternate screen.
    blocks_left: usize,
    verb: &'static str,
    block_frame: u64,
    /// Columns streamed so far; the spinner counts four to a token.
    streamed: u64,
    /// Lines of tool output just added, which the next frame scrolls
    /// through the transcript before redrawing it.
    scroll: usize,
    marker: Option<String>,
    /// A marker set since the last drawn frame.
    unshown: bool,
}

impl Agent {
    pub fn new(seed: u64, rate: Rate, fps: f64, cols: usize, rows: usize) -> Self {
        let mut rng = Rng(seed);
        let blocks_left = rng.range(rate.blocks.0, rate.blocks.1);
        let mut agent = Self {
            rng,
            rate,
            fps,
            seed,
            cols: 0,
            rows: 0,
            frame: 0,
            lines: VecDeque::new(),
            phase: Phase::Think(0),
            blocks_left,
            verb: "Thinking",
            block_frame: 0,
            streamed: 0,
            scroll: 0,
            marker: None,
            unshown: false,
        };
        agent.resize(cols, rows);
        agent
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.cols = cols.max(MIN_COLS);
        self.rows = rows.max(MIN_ROWS);
    }

    /// Takes the request `line`, as described in the module documentation.
    pub fn mark(&mut self, line: &str) {
        let request = line.trim();
        if !request.is_empty() {
            self.marker = Some(painted(request));
            self.unshown = true;
        }
    }

    fn frames(&self, seconds: f64) -> u64 {
        (seconds * self.fps).round() as u64
    }

    fn thinking(&mut self) -> Phase {
        let (low, high) = self.rate.think;
        let seconds = low + (high - low) * self.rng.below(1_000) as f64 / 1_000.0;
        self.verb = "Thinking";
        Phase::Think(self.frames(seconds))
    }

    /// Moves on by one frame and appends what it draws to `out`.
    pub fn frame(&mut self, out: &mut Vec<u8>) {
        self.frame += 1;
        if let Phase::Away(left) = &mut self.phase {
            if *left > 0 {
                *left -= 1;
                self.print_marker(out);
                return;
            }
            out.extend_from_slice(ALT_ENTER);
            self.blocks_left = self.rng.range(self.rate.blocks.0, self.rate.blocks.1);
            self.phase = self.thinking();
        } else {
            self.advance();
            if let Phase::Away(_) = self.phase {
                out.extend_from_slice(ALT_LEAVE);
                out.extend_from_slice(
                    format!("✓ agent-output stepped away at frame {}\n", self.frame).as_bytes(),
                );
                self.unshown = self.marker.is_some();
                self.print_marker(out);
                return;
            }
        }
        let scroll = std::mem::take(&mut self.scroll);
        self.draw(out, scroll);
        self.unshown = false;
    }

    fn print_marker(&mut self, out: &mut Vec<u8>) {
        if let (true, Some(marker)) = (self.unshown, &self.marker) {
            out.extend_from_slice(format!("mark {marker}\n").as_bytes());
            self.unshown = false;
        }
    }

    fn advance(&mut self) {
        match std::mem::replace(&mut self.phase, Phase::Think(0)) {
            Phase::Think(0) => self.start_block(),
            Phase::Think(left) => self.phase = Phase::Think(left - 1),
            Phase::Stream {
                block,
                shown,
                total,
            } => {
                let step = ((self.rate.columns_per_second / self.fps).round() as usize).max(1);
                let shown = shown + step;
                self.streamed += step as u64;
                if shown >= total {
                    self.finish_block(block);
                } else {
                    self.phase = Phase::Stream {
                        block,
                        shown,
                        total,
                    };
                }
            }
            Phase::Away(left) => self.phase = Phase::Away(left),
        }
    }

    fn start_block(&mut self) {
        let block = block(&mut self.rng, self.rate.burst);
        self.verb = block.verb;
        self.block_frame = self.frame;
        if block.streamed {
            let total = block
                .lines
                .iter()
                .flat_map(|line| line.iter().enumerate())
                .map(|(index, token)| cost(token, index))
                .sum();
            self.phase = Phase::Stream {
                block: block.lines,
                shown: 0,
                total,
            };
        } else {
            // Tool output reaches the terminal line by line, as a program's
            // would, not only the rows left on screen.
            self.scroll = block.lines.len();
            self.finish_block(block.lines);
        }
    }

    fn finish_block(&mut self, lines: Vec<Line>) {
        self.lines.extend(lines);
        while self.lines.len() > KEPT_LINES {
            self.lines.pop_front();
        }
        self.blocks_left = self.blocks_left.saturating_sub(1);
        self.phase = if self.blocks_left == 0 {
            Phase::Away(self.frames(self.rate.away))
        } else {
            self.thinking()
        };
    }

    /// The transcript rows that fit the screen, oldest first.
    fn transcript(&self) -> Vec<&[Token]> {
        let height = self.rows - 3;
        // Logical lines, newest first: the part of the block streamed so
        // far, then the finished ones.
        let mut logical: Vec<&[Token]> = Vec::new();
        if let Phase::Stream { block, shown, .. } = &self.phase {
            let mut left = *shown;
            for line in block {
                let mut count = 0;
                while count < line.len() && cost(&line[count], count) <= left {
                    left -= cost(&line[count], count);
                    count += 1;
                }
                logical.push(&line[..count]);
                if count < line.len() {
                    break;
                }
            }
            logical.reverse();
        }
        let mut rows: Vec<&[Token]> = Vec::new();
        for line in logical
            .into_iter()
            .chain(self.lines.iter().rev().map(Vec::as_slice))
        {
            rows.extend(wrap(line, self.cols).into_iter().rev());
            if rows.len() >= height {
                break;
            }
        }
        rows.truncate(height);
        rows.reverse();
        rows
    }

    /// Writes the last `lines` transcript lines as scrolling output inside
    /// the transcript's rows, every one of them, as a scroll region scrolls.
    fn scroll_through(&self, out: &mut Vec<u8>, lines: usize) {
        if lines == 0 {
            return;
        }
        let bottom = self.rows - 2;
        out.extend_from_slice(format!("\x1b[2;{bottom}r").as_bytes());
        push_position(out, bottom);
        let start = self.lines.len().saturating_sub(lines);
        for line in self.lines.iter().skip(start) {
            for row in wrap(line, self.cols) {
                out.extend_from_slice(b"\r\n");
                for (index, token) in row.iter().enumerate() {
                    if token.space && index > 0 {
                        out.push(b' ');
                    }
                    out.extend_from_slice(format!("\x1b[{}m", token.style.sgr()).as_bytes());
                    out.extend_from_slice(token.text.as_bytes());
                }
                out.extend_from_slice(b"\x1b[0m\x1b[K");
            }
        }
        out.extend_from_slice(b"\x1b[r");
    }

    fn draw(&self, out: &mut Vec<u8>, scroll: usize) {
        out.extend_from_slice(SYNC_BEGIN);
        self.scroll_through(out, scroll);
        let title = format!(
            " agent-output · seed {} · {}x{}",
            self.seed, self.cols, self.rows
        );
        push_text_row(out, 1, "0;7", &title, self.cols, true);
        let transcript = self.transcript();
        for row in 0..self.rows - 3 {
            push_position(out, row + 2);
            if let Some(tokens) = transcript.get(row) {
                for (index, token) in tokens.iter().enumerate() {
                    if token.space && index > 0 {
                        out.push(b' ');
                    }
                    out.extend_from_slice(format!("\x1b[{}m", token.style.sgr()).as_bytes());
                    out.extend_from_slice(token.text.as_bytes());
                }
            }
            out.extend_from_slice(b"\x1b[0m\x1b[K");
        }
        let seconds = (self.frame - self.block_frame) as f64 / self.fps;
        let spinner = format!(
            "{} {}… ({seconds:.0}s · ↓ {} tokens · esc to interrupt)",
            SPINNER[(self.frame % 10) as usize],
            self.verb,
            self.streamed / 4
        );
        push_text_row(out, self.rows - 1, "0;38;5;209", &spinner, self.cols, false);
        let status = format!(
            " mark {} · frame {}",
            self.marker.as_deref().unwrap_or("-"),
            self.frame
        );
        push_text_row(out, self.rows, "0;2", &status, self.cols, false);
        out.extend_from_slice(SYNC_END);
    }
}

/// The marker drawn for the request `token`: `seen-` and the token's 64-bit
/// FNV-1a hash in hexadecimal.
pub fn painted(token: &str) -> String {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for &byte in token.as_bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3);
    }
    format!("seen-{hash:016x}")
}

fn push_position(out: &mut Vec<u8>, row: usize) {
    out.extend_from_slice(format!("\x1b[{row};1H").as_bytes());
}

/// Draws `text`, whose characters are one column wide each, on `row`, cut
/// to `cols` and padded to them when `fill` is set.
fn push_text_row(out: &mut Vec<u8>, row: usize, sgr: &str, text: &str, cols: usize, fill: bool) {
    push_position(out, row);
    let text: String = text.chars().take(cols).collect();
    let pad = if fill { cols - text.chars().count() } else { 0 };
    out.extend_from_slice(format!("\x1b[{sgr}m{text}{}\x1b[0m\x1b[K", " ".repeat(pad)).as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(seed: u64, count: usize) -> Vec<Vec<u8>> {
        let mut agent = Agent::new(seed, ACCELERATED, ACCELERATED.fps, 80, 24);
        (0..count)
            .map(|_| {
                let mut frame = Vec::new();
                agent.frame(&mut frame);
                frame
            })
            .collect()
    }

    fn count(haystack: &[u8], needle: &[u8]) -> usize {
        haystack
            .windows(needle.len())
            .filter(|w| w == &needle)
            .count()
    }

    #[test]
    fn the_same_seed_writes_the_same_frames() {
        assert_eq!(frames(3, 2_000), frames(3, 2_000));
        assert_ne!(frames(3, 2_000), frames(4, 2_000));
    }

    #[test]
    fn each_drawn_frame_is_one_synchronized_update() {
        let all = frames(1, 3_000);
        let mut on_alternate = true;
        let mut drawn = 0;
        for frame in &all {
            assert_eq!(count(frame, SYNC_BEGIN), count(frame, SYNC_END));
            assert!(count(frame, SYNC_BEGIN) <= 1);
            if frame.starts_with(ALT_ENTER) {
                assert!(!on_alternate);
                on_alternate = true;
            }
            if frame.starts_with(ALT_LEAVE) {
                assert!(on_alternate);
                on_alternate = false;
            }
            if count(frame, SYNC_BEGIN) == 1 {
                assert!(on_alternate);
                assert!(frame.ends_with(SYNC_END));
                drawn += 1;
            }
        }
        let output = all.concat();
        assert!(count(&output, ALT_LEAVE) >= 2, "it leaves the screen");
        assert!(drawn > 2_000);
        // Wide, combining and emoji text all appear.
        let text = String::from_utf8(output).unwrap();
        assert!(text.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c)));
        assert!(text.chars().any(|c| ('\u{0300}'..='\u{036F}').contains(&c)));
        assert!(
            text.chars()
                .any(|c| ('\u{1F600}'..='\u{1F64F}').contains(&c))
        );
    }

    #[test]
    fn every_line_of_a_burst_reaches_the_terminal() {
        let mut agent = Agent::new(1, ACCELERATED, ACCELERATED.fps, 80, 24);
        let burst: Vec<Line> = (0..1_500)
            .map(|index| vec![narrow(&format!("burst-line-{index}"), Style::Dim, false)])
            .collect();
        agent.lines.extend(burst);
        agent.scroll = 1_500;
        let mut frame = Vec::new();
        agent.frame(&mut frame);
        let text = String::from_utf8(frame).unwrap();
        for index in [0, 750, 1_499] {
            assert!(text.contains(&format!("burst-line-{index}\x1b")), "{index}");
        }
        assert!(count(text.as_bytes(), b"\r\n") >= 1_500);
        assert!(text.ends_with("\x1b[?2026l"));
    }

    #[test]
    fn rows_fit_the_screen() {
        let mut agent = Agent::new(5, ACCELERATED, ACCELERATED.fps, 30, 10);
        for _ in 0..2_000 {
            agent.frame(&mut Vec::new());
            let rows = agent.transcript();
            assert!(rows.len() <= 7);
            for row in rows {
                let width: usize = row.iter().enumerate().map(|(i, t)| cost(t, i)).sum();
                assert!(width <= 30, "{row:?}");
            }
        }
    }

    #[test]
    fn a_marker_is_drawn_in_the_next_frame() {
        let mut agent = Agent::new(1, REALISTIC, REALISTIC.fps, 80, 24);
        agent.mark("probe-7\n");
        let marker = painted("probe-7");
        assert!(!marker.contains("probe-7"));
        assert_ne!(marker, painted("probe-8"));
        for _ in 0..3 {
            let mut frame = Vec::new();
            agent.frame(&mut frame);
            assert_eq!(count(&frame, format!(" mark {marker} ").as_bytes()), 1);
            // A blank line changes nothing.
            agent.mark(" ");
        }
    }
}
