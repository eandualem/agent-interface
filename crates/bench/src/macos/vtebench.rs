//! vtebench, gate 2's second measurement
//! (`BENCHMARKING.md`).
//!
//! Each run starts a new window of one target, whose tmux pane runs vtebench
//! from a checkout at a pinned commit, on the gate's patched copy of its
//! benchmarks, once the harness releases it. For each sample, vtebench times
//! how long its writes of one benchmark to the pane block, and it writes every
//! sample to a `.dat` file the harness reads.
//!
//! These are not display times. tmux keeps reading a pane that an ordinary
//! client shows, and discards the output that client cannot keep up with, but
//! a control client that falls behind stops tmux reading the pane. So with
//! Ghostty running tmux the times are mostly tmux's, and with the app they are
//! the slower of tmux and the app.

use std::fmt::Write;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use super::capture::CaptureStats;
use super::report::{Window, ms};
use super::targets::{self, CHECK_EVERY, Programs, Target};
use crate::options::Options;
use crate::record;
use crate::stats::{self, Summary};

/// The vtebench commit the gate runs: the newest on its default branch, from
/// January 2025.
pub const COMMIT: &str = "ead80032e57dee2e75f0b51f2ea67528647d9944";
/// The benchmarks vtebench has at [`COMMIT`], in the order it runs them: the
/// gate's vtebench cases.
pub const CASES: [&str; 12] = [
    "cursor_motion",
    "dense_cells",
    "light_cells",
    "medium_cells",
    "scrolling",
    "scrolling_bottom_region",
    "scrolling_bottom_small_region",
    "scrolling_fullscreen",
    "scrolling_top_region",
    "scrolling_top_small_region",
    "sync_medium_cells",
    "unicode",
];
/// vtebench's release build, in the checkout.
const BINARY: &str = "target/release/vtebench";
/// The line that finds the pane's terminal in seven of vtebench's scripts at
/// [`COMMIT`]. On macOS, `ps` pads the terminal's name with spaces, so the
/// path names no file and `tput` reads no size from it.
const TTY_LINE: &str = r#"tty="/dev/$(ps -o tty= -p $$)""#;
/// [`TTY_LINE`] as the gate runs it, without the padding.
const TTY_FIXED: &str = r#"tty="/dev/$(ps -o tty= -p $$ | tr -d ' ')""#;
/// How many lines of the benchmarks at [`COMMIT`] are [`TTY_LINE`]: one in
/// each of those seven scripts.
const TTY_LINES: usize = 7;
/// The coverage a whole-gate result needs: runs per target, so that each
/// target runs both first and second.
const REQUIRED_RUNS: usize = 2;
/// The coverage a whole-gate result needs: bytes per sample. vtebench
/// truncates each sample to whole milliseconds, and a sample this large
/// takes at least 50 ms below 167 MB/s, which keeps that error under 2%.
const REQUIRED_BYTES: usize = 8_388_608;
/// The coverage a whole-gate result needs: seconds of samples per case.
const REQUIRED_SECS: u64 = 10;
/// How much longer than its seconds of samples one case may take: loading
/// its scripts, its warm-up sample and the sample that runs past the end.
const CASE_MARGIN: Duration = Duration::from_secs(60);

/// The pane's script. It waits on the FIFO `$1`, then runs vtebench `$2` on
/// the benchmarks in the directory `$3`, the gate's copy, with `$5` bytes per
/// sample and `$6` seconds per case, writing its samples to `$4.part` and its
/// errors to `$4.err`. It then writes vtebench's exit status to `$4.status`
/// and renames the samples to `$4`, the file the harness waits for. The part
/// file is made first, so `$4` appears even if vtebench writes nothing.
/// vtebench runs in `$3` with a relative benchmark path because some of its
/// scripts find their data with an unquoted `dirname $0`. The pane's size,
/// read from its terminal, goes to `LINES` and `COLUMNS`: the scripts' `tput`
/// runs with its output in a pipe, and without them reports 80×24 on macOS.
const SCRIPT: &str = r#"read -r _ < "$1"
: > "$4.part"
size=$(stty size) && export LINES="${size% *}" COLUMNS="${size#* }" &&
cd "$3" && "$2" -b benchmarks --dat "$4.part" --silent --min-bytes "$5" --max-secs "$6" 2> "$4.err"
echo "$?" > "$4.status"
mv "$4.part" "$4"
exec sleep 86400
"#;

/// How vtebench runs.
pub struct Settings {
    /// The checkout, as an absolute path: the pane does not run in this
    /// program's working directory.
    pub dir: PathBuf,
    /// Runs per target.
    pub runs: usize,
    /// vtebench's `--min-bytes`: each sample writes at least this many bytes.
    pub bytes: usize,
    /// vtebench's `--max-secs`: how long each case takes samples.
    pub secs: u64,
}

impl Settings {
    /// Reads `--vtebench DIR`, `--vtebench-runs N` (2), `--vtebench-bytes
    /// BYTES` (8388608) and `--vtebench-secs S` (10), and checks the
    /// checkout. Returns `None` without `--vtebench`.
    pub fn from_options(options: &Options) -> Result<Option<Self>, String> {
        let Ok(dir) = options.required("vtebench") else {
            return Ok(None);
        };
        let settings = Self {
            dir: checkout(Path::new(dir))?,
            runs: options.get("vtebench-runs", REQUIRED_RUNS)?,
            bytes: options.get("vtebench-bytes", REQUIRED_BYTES)?,
            secs: options.get("vtebench-secs", REQUIRED_SECS)?,
        };
        if settings.runs == 0 || settings.bytes == 0 || settings.secs == 0 {
            return Err(
                "--vtebench-runs, --vtebench-bytes and --vtebench-secs must not be 0".to_owned(),
            );
        }
        Ok(Some(settings))
    }
}

/// Checks that `dir` is a vtebench checkout at [`COMMIT`], with no changes
/// and with its release build, and returns its absolute path.
fn checkout(dir: &Path) -> Result<PathBuf, String> {
    let how = format!(
        "check out vtebench commit {COMMIT} and build it with `cargo build --release --locked`, \
         as BENCHMARKING.md describes"
    );
    let dir = fs::canonicalize(dir)
        .map_err(|error| format!("--vtebench {}: {error}; {how}", dir.display()))?;
    let git = |args: &[&str]| -> Result<String, String> {
        let output = Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(args)
            .output()
            .map_err(|error| format!("git: {error}"))?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        } else {
            Err(format!(
                "--vtebench {}: git {} failed: {}; {how}",
                dir.display(),
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    };
    let head = git(&["rev-parse", "HEAD"])?;
    if head != COMMIT {
        return Err(format!(
            "--vtebench {}: the checkout is at {head}, not {COMMIT}; {how}",
            dir.display()
        ));
    }
    if !git(&["status", "--porcelain"])?.is_empty() {
        return Err(format!(
            "--vtebench {}: the checkout has changes; {how}",
            dir.display()
        ));
    }
    if !dir.join(BINARY).is_file() {
        return Err(format!(
            "--vtebench {}: there is no {BINARY}; {how}",
            dir.display()
        ));
    }
    Ok(dir)
}

/// Copies the `benchmarks` directory of `checkout` into `work`, with each
/// [`TTY_LINE`] changed to [`TTY_FIXED`] and nothing else changed, and returns
/// the directory that holds the copy, in which vtebench runs. Fails unless
/// exactly [`TTY_LINES`] lines changed, so that a different pin, or a change
/// to those scripts, is caught.
pub fn prepare(checkout: &Path, work: &Path) -> Result<PathBuf, String> {
    let root = work.join("vtebench");
    fs::create_dir(&root).map_err(|error| format!("{}: {error}", root.display()))?;
    let benchmarks = checkout.join("benchmarks");
    let changed = copy(&benchmarks, &root.join("benchmarks"))?;
    if changed != TTY_LINES {
        return Err(format!(
            "{}: {changed} line(s) are `{TTY_LINE}`, where commit {COMMIT} has {TTY_LINES}; \
             the gate changes exactly those (BENCHMARKING.md)",
            benchmarks.display()
        ));
    }
    Ok(root)
}

/// Copies the directory `from` to `to`, which must not exist yet, keeping
/// symbolic links as links and the permissions of every file, with each line
/// that is [`TTY_LINE`] changed to [`TTY_FIXED`]. Returns how many lines
/// changed.
fn copy(from: &Path, to: &Path) -> Result<usize, String> {
    let failed = |path: &Path, error: std::io::Error| format!("{}: {error}", path.display());
    fs::create_dir(to).map_err(|error| failed(to, error))?;
    let mut changed = 0;
    for entry in fs::read_dir(from).map_err(|error| failed(from, error))? {
        let entry = entry.map_err(|error| failed(from, error))?;
        let (path, copied) = (entry.path(), to.join(entry.file_name()));
        let kind = entry.file_type().map_err(|error| failed(&path, error))?;
        if kind.is_symlink() {
            let link = fs::read_link(&path).map_err(|error| failed(&path, error))?;
            symlink(link, &copied).map_err(|error| failed(&copied, error))?;
        } else if kind.is_dir() {
            changed += copy(&path, &copied)?;
        } else if kind.is_file() {
            let (bytes, count) = patch(&fs::read(&path).map_err(|error| failed(&path, error))?);
            fs::write(&copied, bytes).map_err(|error| failed(&copied, error))?;
            let permissions = entry
                .metadata()
                .map_err(|error| failed(&path, error))?
                .permissions();
            fs::set_permissions(&copied, permissions).map_err(|error| failed(&copied, error))?;
            changed += count;
        } else {
            return Err(format!(
                "{}: not a file, directory or symbolic link",
                path.display()
            ));
        }
    }
    Ok(changed)
}

/// Returns `bytes` with each line that is [`TTY_LINE`] changed to
/// [`TTY_FIXED`], and how many changed. Every other byte stays as it was.
fn patch(bytes: &[u8]) -> (Vec<u8>, usize) {
    let mut changed = 0;
    let lines: Vec<&[u8]> = bytes
        .split(|&byte| byte == b'\n')
        .map(|line| {
            if line == TTY_LINE.as_bytes() {
                changed += 1;
                TTY_FIXED.as_bytes()
            } else {
                line
            }
        })
        .collect();
    (lines.join(&b'\n'), changed)
}

/// A case's name and its samples, in milliseconds.
pub type Case = (String, Vec<u64>);

/// One vtebench run in one target.
pub struct Run {
    /// The target that drew the pane.
    pub target: Target,
    /// The run's number, from 1.
    pub run: usize,
    /// The samples of each case vtebench ran, in its order.
    pub cases: Vec<Case>,
    /// The window, which is not captured.
    pub window: Window,
}

/// Runs vtebench once in a new window of `target`, and returns its samples.
/// `root` holds the benchmarks [`prepare`] copied, `work` is a private
/// directory, and `run` counts from 1.
pub fn measure(
    target: Target,
    programs: &Programs,
    settings: &Settings,
    root: &Path,
    work: &Path,
    run: usize,
) -> Result<Run, String> {
    let script = work.join("vtebench.sh");
    fs::write(&script, SCRIPT).map_err(|error| error.to_string())?;
    let name = format!("vtebench-{}-{run}", target.name());
    let fifo = work.join(&name);
    let _ = fs::remove_file(&fifo);
    let made = Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .map_err(|error| error.to_string())?;
    if !made.success() {
        return Err("mkfifo failed".to_owned());
    }
    let dat = work.join(format!("{name}.dat"));
    // A run of the same name, with a target listed twice, must not leave its
    // samples for this one.
    for path in [dat.clone(), beside(&dat, ".status"), beside(&dat, ".err")] {
        let _ = fs::remove_file(path);
    }
    let command = format!(
        "exec sh {} {} {} {} {} {} {}",
        targets::shell_word(&script),
        targets::shell_word(&fifo),
        targets::shell_word(&settings.dir.join(BINARY)),
        targets::shell_word(root),
        targets::shell_word(&dat),
        settings.bytes,
        settings.secs
    );
    let server = targets::session(&command, work).map_err(|error| error.to_string())?;
    let running = targets::start(target, programs, Some(&server), "", work)?;
    // As in the marker probe, the window settles before the release.
    running.wait_visible(Duration::from_millis(300))?;

    record::release(&fifo).map_err(|error| error.to_string())?;
    let timeout = (Duration::from_secs(settings.secs) + CASE_MARGIN) * CASES.len() as u32;
    let deadline = Instant::now() + timeout;
    // A window that stops being visible stops drawing, which voids the run,
    // so it is checked until vtebench has finished.
    while !dat.exists() {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(format!(
                "{}: vtebench did not finish within {} s",
                target.name(),
                timeout.as_secs()
            ));
        }
        thread::sleep(left.min(CHECK_EVERY));
        running.check_visible()?;
    }
    let after = running.check_visible()?;
    let window = Window::new(target, &running, CaptureStats::default(), after);
    running.stop();
    drop(server);
    let cases = results(&dat).map_err(|error| format!("{}: {error}", target.name()))?;
    Ok(Run {
        target,
        run,
        cases,
        window,
    })
}

/// Reads a finished run's samples from `dat`, once the pane's script has
/// renamed them to it, after checking the exit status and the errors it wrote
/// beside them. vtebench exits successfully even when it cannot write its
/// samples, so anything it wrote to standard error fails the run.
fn results(dat: &Path) -> Result<Vec<Case>, String> {
    let status = fs::read_to_string(beside(dat, ".status"))
        .map_err(|error| format!("vtebench's exit status: {error}"))?;
    if status.trim() != "0" {
        return Err(format!("vtebench exited with status {}", status.trim()));
    }
    let errors = fs::read_to_string(beside(dat, ".err"))
        .map_err(|error| format!("vtebench's errors: {error}"))?;
    if !errors.trim().is_empty() {
        return Err(format!("vtebench reported: {}", errors.trim()));
    }
    parse(&fs::read_to_string(dat).map_err(|error| format!("{}: {error}", dat.display()))?)
}

/// Returns the path of the file beside `dat` whose name adds `suffix`.
fn beside(dat: &Path, suffix: &str) -> PathBuf {
    let mut path = dat.as_os_str().to_owned();
    path.push(suffix);
    PathBuf::from(path)
}

/// Parses vtebench's `.dat` file: a line of benchmark names, then a line per
/// sample with a column per benchmark, holding the sample in whole
/// milliseconds, or `_` once that benchmark has no more samples. Each name
/// and value is followed by a space.
fn parse(text: &str) -> Result<Vec<Case>, String> {
    let mut lines = text.lines();
    let mut cases: Vec<Case> = lines
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .map(|name| (name.to_owned(), Vec::new()))
        .collect();
    if cases.is_empty() {
        return Err("vtebench's .dat file names no benchmark".to_owned());
    }
    let mut ended = vec![false; cases.len()];
    for (index, line) in lines.enumerate() {
        let number = index + 2;
        let values: Vec<&str> = line.split_whitespace().collect();
        if values.len() != cases.len() {
            return Err(format!(
                "vtebench's .dat file, line {number}: {} values for {} benchmarks",
                values.len(),
                cases.len()
            ));
        }
        for (column, value) in values.into_iter().enumerate() {
            if value == "_" {
                ended[column] = true;
                continue;
            }
            let (name, samples) = &mut cases[column];
            let sample = value
                .parse()
                .ok()
                .filter(|_| !ended[column])
                .ok_or_else(|| {
                    format!("vtebench's .dat file, line {number}: cannot use {value:?} for {name}")
                })?;
            samples.push(sample);
        }
    }
    Ok(cases)
}

/// Returns every sample of `case` in `target`'s runs, summarised, with how
/// many there are.
fn pooled(runs: &[Run], case: &str, target: Target) -> Option<(usize, Summary)> {
    let samples: Vec<Duration> = runs
        .iter()
        .filter(|run| run.target == target)
        .flat_map(|run| run.cases.iter().filter(|(name, _)| name == case))
        .flat_map(|(_, samples)| samples.iter().copied().map(Duration::from_millis))
        .collect();
    (!samples.is_empty()).then(|| (samples.len(), stats::summarize(&samples)))
}

/// Returns the app's median rate in `case` as a multiple of Ghostty with
/// tmux's, or why it cannot be had. Both write the same bytes per sample, so
/// it is Ghostty with tmux's median time divided by the app's.
fn ratio(runs: &[Run], case: &str) -> Result<f64, &'static str> {
    let (Some((_, app)), Some((_, ghostty))) = (
        pooled(runs, case, Target::App),
        pooled(runs, case, Target::GhosttyTmux),
    ) else {
        return Err("the app and Ghostty with tmux were not both measured");
    };
    if app.median.is_zero() || ghostty.median.is_zero() {
        return Err("a median of 0 ms is below vtebench's resolution");
    }
    Ok(ghostty.median.as_nanos() as f64 / app.median.as_nanos() as f64)
}

/// How a vtebench case compares with the gate's limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The app's rate is at least the limit.
    Passes,
    /// The app's rate is below the limit.
    Fails,
    /// The case cannot be judged from these runs.
    Undecided,
}

/// Judges every case: the app's median rate must be at least `limit` times
/// Ghostty with tmux's. vtebench's times are not display times, so the
/// camera rule of the marker probe does not apply. Returns each case's
/// outcome with its line for the report.
pub fn judge(runs: &[Run], limit: f64) -> Vec<(Outcome, String)> {
    CASES
        .iter()
        .map(|&case| match ratio(runs, case) {
            Ok(ratio) => {
                let (outcome, word) = if ratio >= limit {
                    (Outcome::Passes, "passes")
                } else {
                    (Outcome::Fails, "fails")
                };
                let line = format!(
                    "vtebench {case}: the app's median rate is {ratio:.2} times Ghostty with \
                     tmux's (needs {limit}): {word}"
                );
                (outcome, line)
            }
            Err(why) => (
                Outcome::Undecided,
                format!("vtebench {case}: not decided, {why}"),
            ),
        })
        .collect()
}

/// Lists what the vtebench runs left out of the coverage a whole-gate result
/// needs: any run at all without `settings`, fewer runs, bytes or seconds
/// than the gate's, and every case missing from a run's output, as vtebench
/// leaves out a benchmark whose script printed nothing.
pub fn missing(settings: Option<&Settings>, runs: &[Run]) -> Vec<String> {
    let Some(settings) = settings else {
        return vec!["vtebench not run".to_owned()];
    };
    let mut missing = Vec::new();
    if settings.runs < REQUIRED_RUNS {
        missing.push(format!(
            "vtebench: {} run(s) per target, needs {REQUIRED_RUNS}",
            settings.runs
        ));
    }
    if settings.bytes < REQUIRED_BYTES {
        missing.push(format!(
            "vtebench: {} bytes per sample, needs {REQUIRED_BYTES}",
            settings.bytes
        ));
    }
    if settings.secs < REQUIRED_SECS {
        missing.push(format!(
            "vtebench: {} s per case, needs {REQUIRED_SECS}",
            settings.secs
        ));
    }
    for case in CASES {
        let without: Vec<String> = runs
            .iter()
            .filter(|run| {
                !run.cases
                    .iter()
                    .any(|(name, samples)| name == case && !samples.is_empty())
            })
            .map(|run| format!("{} run {}", run.target.name(), run.run))
            .collect();
        if !without.is_empty() {
            missing.push(format!(
                "vtebench {case} missing from {}",
                without.join(", ")
            ));
        }
    }
    missing
}

/// Returns the report's vtebench section: the settings, and for each case
/// each target's samples, pooled over its runs, and the app's rate against
/// Ghostty with tmux's.
pub fn section(settings: &Settings, targets: &[Target], runs: &[Run]) -> String {
    let mut out = format!(
        "\n## vtebench\n\n\
         vtebench at commit `{COMMIT}`, run {} time(s) per target with `--min-bytes {} \
         --max-secs {}`, each time on a new private server and in a new window. A sample is \
         how long one case's writes to the pane blocked, in whole milliseconds; each target's \
         samples are pooled over its runs. With Ghostty running tmux, tmux keeps reading the \
         pane however far Ghostty falls behind, so those times are mostly tmux's own \
         (BENCHMARKING.md). The ratio is Ghostty with tmux's median time divided by \
         the app's: the app's rate as a multiple of Ghostty with tmux's. These windows are not \
         captured, so the windows table shows no frames for them.\n\n| Case |",
        settings.runs, settings.bytes, settings.secs
    );
    for target in targets {
        let _ = write!(
            out,
            " {0} samples | {0} median ms | {0} p95 ms |",
            target.name()
        );
    }
    out.push_str(" Ratio |\n| --- |");
    for _ in targets {
        out.push_str(" --- | --- | --- |");
    }
    out.push_str(" --- |\n");
    for case in CASES {
        let _ = write!(out, "| {case} |");
        for &target in targets {
            let _ = match pooled(runs, case, target) {
                Some((count, s)) => {
                    write!(out, " {count} | {:.1} | {:.1} |", ms(s.median), ms(s.p95))
                }
                None => write!(out, " 0 | - | - |"),
            };
        }
        let ratio = ratio(runs, case).map_or("-".to_owned(), |ratio| format!("{ratio:.2}"));
        let _ = writeln!(out, " {ratio} |");
    }
    out
}

/// Returns `vtebench.tsv`: every sample of every run, one per line.
pub fn tsv(runs: &[Run]) -> String {
    let mut out = String::from("case\ttarget\trun\tsample\tmilliseconds\n");
    for run in runs {
        for (case, samples) in &run.cases {
            for (index, sample) in samples.iter().enumerate() {
                let _ = writeln!(
                    out,
                    "{case}\t{}\t{}\t{}\t{sample}",
                    run.target.name(),
                    run.run,
                    index + 1
                );
            }
        }
    }
    out
}
