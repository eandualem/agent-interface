//! The colours of `syntect` beside those of our own lexers:
//! `cargo run --release --example library`, or one part of it, as in
//! `cargo run --release --example library -- long`.
//!
//! The texts are made up. Nothing is timed while something else runs. What
//! has to start anew or may never end is done in a process of its own.

mod shared;

use std::{
    env, fs,
    hint::black_box,
    io::{BufRead, BufReader},
    ops::Range,
    path::{Path, PathBuf},
    process::{Command, Stdio, exit},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

use agent_interface_code_text::colour::{Class, Kind, Language, Sink, State, library};

use shared::{MARKDOWN, RUST, SCRIPT, YAML, repeated, time};

const PYTHON: &str = r#"@app.route("/quay/<name>")
class Ferry(Vessel):
    """A crossing, and back."""

    LIMIT = 40

    async def arrive(self, now: float = 1.5) -> bool:
        left = self.path["to"].count(b"-") // 2  # Half of it.
        if left == 0 or now is None:
            return False
        note = f"{self.name!r} waits {left:>3} min"
        return await self.board(note, late=[x for x in range(left)])

"#;

const JSON: &str = r#"  {
    "quay": "the \"north\" one",
    "open": true,
    "berths": [6, -7.5e2, null],
    "ferry": { "since": "2026-01-02", "at": [1, 2] }
  },
"#;

struct Sample {
    name: &'static str,
    language: Language,
    /// What stands before the units.
    head: &'static str,
    unit: &'static str,
}

static SAMPLES: [Sample; 6] = [
    sample("Rust", Language::Rust, "", RUST),
    sample("TypeScript", Language::TypeScript, "", SCRIPT),
    sample("Markdown", Language::Markdown, "", MARKDOWN),
    sample("YAML", Language::Yaml, "", YAML),
    sample("Python", Language::Python, "", PYTHON),
    sample("JSON", Language::Json, "[\n", JSON),
];

const fn sample(
    name: &'static str,
    language: Language,
    head: &'static str,
    unit: &'static str,
) -> Sample {
    Sample {
        name,
        language,
        head,
        unit,
    }
}

impl Sample {
    /// So many lines of it.
    fn text(&self, lines: usize) -> String {
        let units = lines.div_ceil(self.unit.lines().count());
        let text = format!("{}{}", self.head, self.unit.repeat(units));
        text.split_inclusive('\n').take(lines).collect()
    }
}

/// The texts that people wrote, which say how many states there really are.
const REAL: [(&str, Language); 2] = [
    ("the sources of this crate", Language::Rust),
    ("ARCHITECTURE.md", Language::Markdown),
];

/// How many texts are read as a whole.
const TEXTS: usize = SAMPLES.len() + REAL.len();

/// One of them by its number: a sample, as long as is affordable, or a real
/// one as it is.
fn text<W: Way>(number: usize) -> (&'static str, Language, String) {
    if let Some(sample) = SAMPLES.get(number) {
        return (
            sample.name,
            sample.language,
            sample.text(affordable::<W>(sample)),
        );
    }
    let (name, language) = REAL[number - SAMPLES.len()];
    let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = vec![folder.join("../..").join(name)];
    if language == Language::Rust {
        files.clear();
        sources(&folder.join("src"), &mut files);
        files.sort();
    }
    let texts = files
        .iter()
        .map(|file| fs::read_to_string(file).expect("a file of the checkout"));
    (name, language, texts.collect())
}

/// Every file of Rust in a folder and those in it.
fn sources(folder: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).expect("a folder of the checkout") {
        let path = entry.expect("what is in it").path();
        if path.is_dir() {
            sources(&path, files);
        } else if path.extension().is_some_and(|ending| ending == "rs") {
            files.push(path);
        }
    }
}

/// One of the two ways to read a line.
trait Way {
    const NAME: &'static str;
    type State: Clone + PartialEq;

    fn start(language: Language) -> Self::State;

    /// Read a line, with its line feed. `below` is what follows it.
    fn line(
        language: Language,
        state: &mut Self::State,
        line: &str,
        below: &str,
        out: &mut impl Sink,
    );
}

struct Ours;

impl Way for Ours {
    const NAME: &'static str = "ours";
    type State = State;

    fn start(_: Language) -> State {
        State::default()
    }

    fn line(language: Language, state: &mut State, line: &str, below: &str, out: &mut impl Sink) {
        let line = line.strip_suffix('\n').unwrap_or(line);
        *state = language.line(*state, line.as_bytes(), below.as_bytes(), out);
    }
}

struct Library;

impl Way for Library {
    const NAME: &'static str = "library";
    type State = library::State;

    fn start(language: Language) -> library::State {
        library::State::start(language)
    }

    fn line(_: Language, state: &mut library::State, line: &str, _: &str, out: &mut impl Sink) {
        state.line(line, out);
    }
}

/// Every span there was.
#[derive(Default, PartialEq)]
struct Seen(Vec<(Range<usize>, Class)>);

impl Sink for Seen {
    fn span(&mut self, range: Range<usize>, class: Class) {
        self.0.push((range, class));
    }

    fn name(&mut self, _: Range<usize>, _: Kind, _: usize) {}
}

/// Only what keeps the work from being left out.
struct Unseen;

impl Sink for Unseen {
    fn span(&mut self, range: Range<usize>, class: Class) {
        black_box((range, class));
    }

    fn name(&mut self, range: Range<usize>, kind: Kind, indent: usize) {
        black_box((range, kind, indent));
    }
}

/// Read a text, and show `each` the state after every line.
fn read<W: Way>(language: Language, text: &str, mut each: impl FnMut(&W::State)) {
    let mut state = W::start(language);
    let mut end = 0;
    for line in text.split_inclusive('\n') {
        end += line.len();
        W::line(language, &mut state, line, &text[end..], &mut Unseen);
        each(&state);
    }
}

/// The colours of one line that starts in `state`.
fn seen<W: Way>(language: Language, state: &mut W::State, line: &str) -> Seen {
    let mut seen = Seen::default();
    W::line(language, state, line, "", &mut seen);
    seen
}

fn milliseconds(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1e3
}

/// This program again, for one thing alone.
fn alone(arguments: &[&str]) -> Command {
    let mut command = Command::new(env::current_exe().expect("this program"));
    command.arg("alone").args(arguments);
    command
}

/// Have it done in a process of its own, which prints what it finds.
fn printed(arguments: &[&str]) {
    let ended = alone(arguments).status().expect("a process");
    assert!(ended.success(), "{arguments:?}: {ended}");
}

/// Load the syntaxes, and read a language for the first time.
fn cold(sample: &Sample) {
    let start = Instant::now();
    library::load();
    let loaded = milliseconds(start);
    let text = sample.text(50);
    let start = Instant::now();
    read::<Library>(sample.language, &text, |_| {});
    let first = milliseconds(start);
    let start = Instant::now();
    read::<Library>(sample.language, &text, |_| {});
    println!(
        "{}: syntaxes loaded in {loaded:.1} ms, 50 lines for the first time {first:.1} ms, again {:.2} ms",
        sample.name,
        milliseconds(start)
    );
}

/// Do it over and over, for half a second at the most but 200 times at least.
fn over_and_over(mut work: impl FnMut()) {
    let began = Instant::now();
    let mut rounds = 0;
    while rounds < 200 || (rounds < 1000 && began.elapsed().as_millis() < 500) {
        work();
        rounds += 1;
    }
}

/// 50 lines as a whole, and then each of them alone.
fn screen<W: Way>(sample: &Sample) {
    let text = sample.text(50);
    read::<W>(sample.language, &text, |_| {});
    let (mut screens, mut lines) = (Vec::new(), Vec::new());
    over_and_over(|| screens.push(time(1, || read::<W>(sample.language, &text, |_| {}))));
    over_and_over(|| {
        let mut state = W::start(sample.language);
        let mut end = 0;
        for line in text.split_inclusive('\n') {
            end += line.len();
            let below = &text[end..];
            lines.push(time(1, || {
                W::line(sample.language, &mut state, line, below, &mut Unseen);
            }));
        }
    });
    for (what, mut times) in [("50 lines", screens), ("one line", lines)] {
        times.sort_by(f64::total_cmp);
        println!(
            "{}, {}, {what}: {:.1} us, 99 of 100 under {:.1} us, slowest {:.1} us",
            sample.name,
            W::NAME,
            times[times.len() / 2],
            times[times.len() * 99 / 100],
            times[times.len() - 1]
        );
    }
}

/// The colour of the first word in a fence, by the fence's name and by what
/// it stands in.
fn fences<W: Way>() {
    let fences = [
        ("rust", "", "let a = 1;"),
        ("yaml", "", "a: 1"),
        ("toml", "", "a = 1"),
        ("js", "", "const a = 1;"),
        ("tsx", "", "const a = <b>c</b>;"),
        ("jsx", "", "const a = <b>c</b>;"),
        ("shell", "", "if true; then a; fi"),
        ("md", "", "# A"),
        ("rust,ignore", "", "let a = 1;"),
        ("yaml", "> ", "a: 1"),
        ("yaml", "- ", "a: 1"),
    ];
    let mut state = W::start(Language::Markdown);
    let mut read = |line: String| seen::<W>(Language::Markdown, &mut state, &line);
    for (name, mark, code) in fences {
        // A list is only marked where it starts.
        let inside = if mark == "- " { "  " } else { mark };
        read(format!("{mark}```{name}\n"));
        let coloured = read(format!("{inside}{code}\n"));
        let mut spans = coloured.0.iter();
        let first = spans.find(|(range, _)| range.contains(&inside.len()));
        let class = first.map_or("no colour".into(), |(_, class)| format!("{class:?}"));
        println!("{mark}```{name}, {}: {class}", W::NAME);
        read(format!("{inside}```\n"));
        read("\n".into());
    }
}

/// How many lines are read: 200,000, or 20,000 where so many would take over
/// three seconds.
fn affordable<W: Way>(sample: &Sample) -> usize {
    let text = sample.text(2_000);
    let took = time(3, || read::<W>(sample.language, &text, |_| {}));
    if took * 100.0 > 3e6 { 20_000 } else { 200_000 }
}

fn whole<W: Way>(number: usize) {
    let (name, language, text) = text::<W>(number);
    let mut took = time(1, || read::<W>(language, &text, |_| {}));
    if took < 2e6 {
        took = time(3, || read::<W>(language, &text, |_| {}));
    }
    println!(
        "{name}, {}, {} lines: {:.1} ms, {:.2} MB/s",
        W::NAME,
        text.lines().count(),
        took / 1e3,
        text.len() as f64 / took
    );
}

/// How far a text is read again after something was typed at its start: until
/// a line starts in the state it had before.
fn edits<W: Way>(sample: &Sample) {
    const MOST: usize = 20_000;
    let text = sample.text(MOST);
    read::<W>(sample.language, &sample.text(100), |_| {});
    for (what, typed) in [("a letter", "x"), ("a line feed", "\n"), ("/*", "/*")] {
        let again = || {
            let mut took = Duration::ZERO;
            let mut before = W::start(sample.language);
            let mut state = before.clone();
            let mut read = |state: &mut W::State, line: &str, below: &str| {
                let start = Instant::now();
                W::line(sample.language, state, line, below, &mut Unseen);
                took += start.elapsed();
            };
            if typed == "\n" {
                read(&mut state, typed, &text);
            }
            let mut end = 0;
            let mut same = None;
            for (number, line) in text.split_inclusive('\n').enumerate() {
                end += line.len();
                let below = &text[end..];
                if number == 0 && typed != "\n" {
                    read(&mut state, &format!("{typed}{line}"), below);
                } else {
                    read(&mut state, line, below);
                }
                W::line(sample.language, &mut before, line, below, &mut Unseen);
                if state == before {
                    same = Some(number + 1 + usize::from(typed == "\n"));
                    break;
                }
            }
            (took.as_secs_f64() * 1e6, same)
        };
        let mut rounds = vec![again()];
        while rounds.len() < 9 && rounds[0].0 < 1e5 {
            rounds.push(again());
        }
        rounds.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (took, same) = rounds[rounds.len() / 2];
        let lines = same.map_or(format!("all {MOST} lines, never as before"), |lines| {
            format!("{lines} lines")
        });
        println!(
            "{}, {}, {what} typed in line 0: {lines} read again, {took:.1} us",
            sample.name,
            W::NAME
        );
    }
}

/// What this process holds in memory, in kB. Only Linux says so.
fn held() -> Option<usize> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let held = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?;
    held.split_whitespace().next()?.parse().ok()
}

/// The states of a text, kept only where they change.
fn memory<W: Way>(number: usize) {
    // More than this is not compared.
    const DISTINCT: usize = 1_000;
    let (name, language, text) = text::<W>(number);
    let before = held();
    let mut states = vec![(0, W::start(language))];
    let mut line = 0;
    read::<W>(language, &text, |state| {
        line += 1;
        if states.last().is_none_or(|(_, last)| last != state) {
            states.push((line, state.clone()));
        }
    });
    let after = held();
    let mut distinct: Vec<&W::State> = Vec::new();
    for (_, state) in &states {
        if distinct.len() < DISTINCT && !distinct.contains(&state) {
            distinct.push(state);
        }
    }
    let held = match (before, after) {
        (Some(before), Some(after)) => format!("VmRSS {before} kB before, {after} kB after"),
        _ => "VmRSS only on Linux".into(),
    };
    println!(
        "{name}, {}, {line} lines: {} states kept, {}{} distinct, {held}",
        W::NAME,
        states.len(),
        if distinct.len() < DISTINCT {
            ""
        } else {
            "at least "
        },
        distinct.len()
    );
}

/// A long line, and a usual one to read after it.
struct Long {
    name: &'static str,
    language: Language,
    before: &'static str,
    unit: &'static str,
    after: &'static str,
    usual: &'static str,
    /// Whether a line of 1 MiB is read too.
    longest: bool,
}

static LONG: [Long; 6] = [
    Long {
        name: "minified JavaScript",
        language: Language::Script,
        before: "",
        unit: "let a=b(\"c\")/2;",
        after: "",
        usual: "const d = \"e\"; // f\n",
        longest: true,
    },
    Long {
        name: "a flat JSON array",
        language: Language::Json,
        before: "[",
        unit: "12,\"ab\",",
        after: "0]",
        usual: "{ \"a\": 1 }\n",
        longest: true,
    },
    Long {
        name: "raw strings of Rust",
        language: Language::Rust,
        before: "",
        unit: "r#\"x\"#,",
        after: "",
        usual: "let d = \"e\"; // f\n",
        longest: false,
    },
    Long {
        name: "code in Markdown",
        language: Language::Markdown,
        before: "",
        unit: "`a` ",
        after: "",
        usual: "A *b* `c`\n",
        longest: false,
    },
    Long {
        name: "one plain value of YAML",
        language: Language::Yaml,
        before: "",
        unit: "QSBmZXJyeSBvbiB0aW1l",
        after: "",
        usual: "a: 1 # b\n",
        longest: false,
    },
    Long {
        name: "one word of a shell",
        language: Language::Shell,
        before: "",
        unit: "QSBmZXJyeSBvbiB0aW1l",
        after: "",
        usual: "if true; then # a\n",
        longest: false,
    },
];

impl Long {
    fn line(&self, kibibytes: usize) -> String {
        let units = repeated(self.unit, kibibytes << 10);
        format!("{}{units}{}\n", self.before, self.after)
    }
}

/// Read one long line, and say how long that took and whether a usual line
/// after it looks as it does alone. A first line of output says that all it
/// needs is loaded.
fn long<W: Way>(case: &Long, kibibytes: usize) {
    let start = || W::start(case.language);
    let usual = seen::<W>(case.language, &mut start(), case.usual);
    seen::<W>(case.language, &mut start(), &case.line(1));
    let line = case.line(kibibytes);
    println!("ready");
    let mut state = start();
    let began = Instant::now();
    W::line(case.language, &mut state, &line, case.usual, &mut Unseen);
    let took = milliseconds(began);
    let same = seen::<W>(case.language, &mut state, case.usual) == usual;
    println!("{took:.2} {same}");
}

/// What [`long`] says in a process of its own, or why it says nothing. The
/// line has five seconds. What comes before it has a limit of its own.
fn within_limit(arguments: &[&str]) -> Result<(f64, bool), String> {
    const READY: Duration = Duration::from_secs(20);
    const LIMIT: Duration = Duration::from_secs(5);
    let mut child = alone(arguments)
        .stdout(Stdio::piped())
        .spawn()
        .expect("a process");
    let out = BufReader::new(child.stdout.take().expect("its output"));
    let (send, lines) = mpsc::channel();
    let reader = thread::spawn(move || {
        for line in out.lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                return;
            }
        }
    });
    let within = |limit, late| lines.recv_timeout(limit).map_err(|error| (error, late));
    let said = within(READY, "not ready after 20 s, so never begun")
        .and_then(|_| within(LIMIT, "not done after 5 s, stopped"));
    if let Err((RecvTimeoutError::Timeout, _)) = said {
        let _ = child.kill();
    }
    let ended = child.wait().expect("the end of the process");
    reader.join().expect("all of its output");
    match said {
        Err((RecvTimeoutError::Timeout, late)) => Err(late.into()),
        _ if !ended.success() => Err(format!("FAILED, {ended}")),
        Err(_) => Err("FAILED, it ended without a result".into()),
        Ok(said) => said
            .split_once(' ')
            .and_then(|(took, same)| Some((took.parse().ok()?, same.parse().ok()?)))
            .ok_or_else(|| format!("FAILED, it said {said:?}")),
    }
}

fn long_lines(way: &str) {
    for (number, case) in LONG.iter().enumerate() {
        let mut before: Option<(usize, f64)> = None;
        for kibibytes in [4, 16, 200, 1024] {
            if kibibytes == 1024 && !case.longest {
                continue;
            }
            let what = format!("{}, {way}, {kibibytes} KiB in one line", case.name);
            if let Some((smaller, took)) = before.filter(|(_, took)| *took >= 1e3) {
                println!("{what}: skipped, {smaller} KiB took {took:.0} ms");
                break;
            }
            let arguments = ["long", way, &number.to_string(), &kibibytes.to_string()];
            let (took, same) = match within_limit(&arguments) {
                Ok(read) => read,
                Err(why) => {
                    println!("{what}: {why}");
                    break;
                }
            };
            let after = if same { "as alone" } else { "NOT as alone" };
            println!("{what}: {took:.2} ms, the line after it {after}");
            before = Some((kibibytes, took));
        }
    }
}

const PARTS: [&str; 6] = ["cold", "screen", "whole", "edits", "memory", "long"];

fn part(name: &str) {
    println!("\n{name}");
    match name {
        "screen" => {
            for sample in &SAMPLES {
                screen::<Ours>(sample);
                screen::<Library>(sample);
            }
            fences::<Ours>();
            fences::<Library>();
        }
        "whole" => {
            for number in 0..TEXTS {
                whole::<Ours>(number);
                whole::<Library>(number);
            }
        }
        "edits" => {
            for sample in &SAMPLES {
                edits::<Ours>(sample);
                edits::<Library>(sample);
            }
        }
        "long" => {
            long_lines(Ours::NAME);
            long_lines(Library::NAME);
        }
        "memory" => {
            for number in 0..TEXTS {
                printed(&[name, Ours::NAME, &number.to_string()]);
                printed(&[name, Library::NAME, &number.to_string()]);
            }
        }
        _ => {
            for number in 0..SAMPLES.len() {
                printed(&[name, &number.to_string()]);
            }
        }
    }
}

fn main() {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let number = |text: &str| -> usize { text.parse().expect("a number") };
    match arguments[..] {
        [] => {
            let took = PARTS.map(|name| {
                let start = Instant::now();
                part(name);
                start.elapsed().as_secs_f64()
            });
            println!("\nhow long each part took");
            for (name, took) in PARTS.iter().zip(took) {
                println!("{name}: {took:.1} s");
            }
            println!(
                "\nOurs also finds names (functions, types, headings) in its time, the library's side none. Between texts of different length compare only MB/s."
            );
        }
        [name] if PARTS.contains(&name) => part(name),
        ["alone", "cold", sample] => cold(&SAMPLES[number(sample)]),
        ["alone", "memory", way, text] => {
            if way == Ours::NAME {
                memory::<Ours>(number(text));
            } else {
                memory::<Library>(number(text));
            }
        }
        ["alone", "long", way, case, kibibytes] => {
            let (case, kibibytes) = (&LONG[number(case)], number(kibibytes));
            if way == Ours::NAME {
                long::<Ours>(case, kibibytes);
            } else {
                long::<Library>(case, kibibytes);
            }
        }
        _ => {
            eprintln!("one of {PARTS:?}, or nothing for all of them");
            exit(2);
        }
    }
}
