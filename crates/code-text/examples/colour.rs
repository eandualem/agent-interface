//! How long colouring takes: `cargo run --release --example colour`.
//!
//! The text is made up. Each time is the middle one of several rounds.

use std::{hint::black_box, ops::Range, sync::atomic::AtomicBool, time::Instant};

use agent_interface_code_text::{
    colour::{AHEAD, Class, Kind, Language, Place, Sink, State},
    coloured::{Coloured, Name},
    columns::{self, Columns},
    text::Text,
};

const RUST: &str = r##"/// How far the ferry is from `quay`, in metres.
#[derive(Clone, Debug, PartialEq)]
pub struct Ferry<'a> {
    name: &'a str,
    speed: f32,
}

impl<'a> Ferry<'a> {
    pub fn arrives(&self, quay: &Quay, now: u64) -> Option<u64> {
        let left = quay.distance.checked_sub(self.speed as u64 * now)?;
        if left == 0 || self.name.starts_with("north \"wind\"") {
            return None; // Already there.
        }
        /* A slow crossing counts double. */
        Some(now + left.max(MIN_CROSSING) * 2 + 0x1f)
    }
}
"##;

const SCRIPT: &str = r#"import { quay } from "./quay";

/** A crossing on the board. */
export class Crossing extends Row<Ferry> {
  private readonly label = `to ${this.quay.name ?? "nowhere"}`;

  async arrive(now: number): Promise<boolean> {
    const left = this.path.replace(/[^\d]+/g, "").length / 2;
    if (left === 0 || now > 1.5e3) return false; // Too late.
    return await this.board({ label: this.label, left });
  }
}
"#;

const MARKDOWN: &str = "## The `north` quay

A *slow* crossing counts **double**, see [the board](https://quay.example/board).
- [x] Ask the harbour master
```rust
let left = quay.distance / 2; // Metres.
```
| Ferry | snake_case_name |
";

const YAML: &str = "# The board of one quay.
quay: &north
  name: It's the north quay
  open: true
  crossings: [6, 7.5, \"on demand\"]
  notice: |
    Mind the gap: it
    moves with the tide.
  berths:
    - ferry: *north
      since: 2026-01-02
";

#[derive(Default)]
struct Kept {
    spans: usize,
    names: usize,
}

impl Sink for Kept {
    fn span(&mut self, range: Range<usize>, class: Class) {
        self.spans += 1;
        black_box((range, class));
    }

    fn name(&mut self, range: Range<usize>, kind: Kind, indent: usize) {
        self.names += 1;
        black_box((range, kind, indent));
    }
}

/// `unit` over and over, up to `bytes`.
fn repeated(unit: &str, bytes: usize) -> String {
    unit.repeat(bytes.div_ceil(unit.len()))
}

/// The middle time of `rounds`, in microseconds.
fn time(rounds: usize, mut work: impl FnMut()) -> f64 {
    let mut times: Vec<f64> = (0..rounds)
        .map(|_| {
            let start = Instant::now();
            work();
            start.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    times.sort_by(f64::total_cmp);
    times[rounds / 2]
}

/// Colour all lines and return the state each starts in.
fn states(language: Language, text: &str) -> Vec<State> {
    let mut out = Kept::default();
    let mut state = State::default();
    let mut states = vec![state];
    let mut from = 0;
    for end in memchr::memchr_iter(b'\n', text.as_bytes()) {
        state = language.line(
            state,
            &text.as_bytes()[from..end],
            &text.as_bytes()[end + 1..],
            &mut out,
        );
        states.push(state);
        from = end + 1;
    }
    black_box(out.names + out.spans);
    states
}

/// What the background does for a text of 200,000 lines, and what an edit costs
/// before the next letter is drawn.
fn whole_text(name: &str, language: Language, unit: &str) {
    let source = repeated(unit, unit.len() * 200_000 / unit.lines().count());
    let cancel = AtomicBool::new(false);
    let text = Text::new(&source);
    let new = Coloured::new(language, &text);
    let first = time(9, || {
        black_box(new.read(&cancel));
    });
    println!(
        "{name}, a text of {} lines read: {:.2} ms",
        text.lines(),
        first / 1e3
    );
    let read = new.read(&cancel).expect("not cancelled");
    for (what, typed) in [
        ("a letter", "x"),
        ("a line", "\n"),
        ("a comment opened", "/*"),
    ] {
        let mut text = text.clone();
        let edited = text.edit(&[(0..0, typed)]);
        let mut follows: Vec<Coloured> = vec![read.clone(); 99];
        let moved = time(99, || follows.pop().expect("one a round").follow(&edited));
        let mut after = read.clone();
        after.follow(&edited);
        let again = time(9, || {
            black_box(after.read(&cancel));
        });
        println!(
            "  {what} in line 0: moved along {moved:.1} us, read again {:.2} ms",
            again / 1e3
        );
    }
    let middle = text.lines() / 2;
    let sight = time(99, || {
        for line in middle..middle + 50 {
            let bytes = 0..text.line(line).len();
            read.spans(line, bytes, &mut Kept::default());
        }
    });
    println!("  50 lines in sight coloured: {sight:.1} us");

    let mut out = Kept::default();
    let (mut kept, mut last, mut state) = (1, State::default(), State::default());
    for line in source.lines() {
        state = language.line(state, line.as_bytes(), b"", &mut out);
        kept += usize::from(state != last);
        last = state;
    }
    println!(
        "  held: {kept} states of {} bytes, {} names of {} bytes",
        size_of::<(usize, State)>(),
        out.names,
        size_of::<Name>()
    );
}

fn main() {
    whole_text("Rust", Language::Rust, RUST);
    whole_text("TypeScript", Language::TypeScript, SCRIPT);
    whole_text("Markdown", Language::Markdown, MARKDOWN);
    for (name, language, unit) in [
        ("Rust", Language::Rust, RUST),
        ("TypeScript", Language::TypeScript, SCRIPT),
        ("Markdown", Language::Markdown, MARKDOWN),
        ("YAML", Language::Yaml, YAML),
    ] {
        for megabytes in [1, 10] {
            let text = repeated(unit, megabytes << 20);
            let lines = memchr::memchr_iter(b'\n', text.as_bytes()).count();
            let took = time(9, || {
                black_box(states(language, &text));
            });
            println!(
                "{name}, whole file, {megabytes} MB, {lines} lines: {:.2} ms",
                took / 1e3
            );
        }
        let lines: Vec<&str> = unit.lines().collect();
        let took = time(99, || {
            for _ in 0..100 {
                for line in &lines {
                    let mut out = Kept::default();
                    language.line(State::default(), line.as_bytes(), b"", &mut out);
                    black_box(out.spans);
                }
            }
        });
        println!(
            "{name}, one line: {:.3} us",
            took / 100.0 / lines.len() as f64
        );
    }

    // A quote typed in line 3 changes the state of every line below it.
    let text = repeated(RUST, RUST.len() * 200_000 / RUST.lines().count());
    let third = text.match_indices('\n').nth(2).expect("a third line").0;
    let mut quoted = text.clone();
    quoted.insert(third, '"');
    let took = time(9, || {
        black_box(states(Language::Rust, &quoted));
    });
    println!(
        "a string opened in line 3 of {}: {:.2} ms",
        text.lines().count(),
        took / 1e3
    );

    // As many never stand in what is looked through for the end of one.
    let backticks: String = (1..60).map(|n| "`".repeat(n) + "a ").collect();
    for (name, language, unit) in [
        ("code", Language::Script, "let a=b(\"c\")/2;"),
        ("expressions that never close", Language::Script, "a=/[ "),
        ("one string", Language::Script, "'x"),
        ("stars that never close", Language::Markdown, "a *b "),
        ("brackets that never close", Language::Markdown, "a [b "),
        ("backticks that never close", Language::Markdown, &backticks),
        ("one value", Language::Yaml, "a b "),
    ] {
        let mut line = repeated(unit, 1 << 20);
        if name == "one string" {
            line = format!("'{}'", line.replace('\'', "x"));
        }
        let whole = time(9, || {
            let mut out = Kept::default();
            black_box(language.line(State::default(), line.as_bytes(), b"", &mut out));
        });
        let mut pieces = Vec::new();
        let (mut at, mut place) = (0, Place::start(State::default()));
        while at < line.len() {
            let window = &line.as_bytes()[at..line.len().min(at + 256 + AHEAD)];
            let start = Instant::now();
            at += language.piece(&mut place, window, b"", 256, &mut Kept::default());
            pieces.push(start.elapsed().as_secs_f64() * 1e6);
        }
        pieces.sort_by(f64::total_cmp);
        println!(
            "a line of 1 MB, {name}: whole {:.2} ms, 256 bytes of it {:.2} us, 99 of 100 under {:.2} us",
            whole / 1e3,
            pieces[pieces.len() / 2],
            pieces[pieces.len() * 99 / 100],
        );
    }

    for (name, unit) in [
        ("ASCII", "let a = b; "),
        ("tabs", "let\ta;"),
        ("wide", "漢字e\u{301} "),
    ] {
        let line = repeated(unit, 100_000);
        println!(
            "columns of a line of 100 kB, {name}: cut {:.1} us, only counted {:.1} us",
            time(99, || {
                black_box(Columns::of(&line));
            }),
            time(99, || {
                black_box(columns::width(&line));
            }),
        );
    }
}
