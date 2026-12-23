//! Measures the search in all files of a worktree of 50,000 files of about 100
//! lines: the time to the first answer, of the whole search and from a cancel
//! to its end, for a rare word, a frequent one, one on nearly every line and a
//! regular expression. The files were just written, so they come from memory.

use std::{
    fmt::Write as _,
    fs::{self, File},
    path::Path,
    thread,
    time::{Duration, Instant},
};

use agent_interface_code::{
    Until, changes,
    matcher::{Matcher, Query},
    search::{self, End},
    tree::FileTree,
};

const FILES: usize = 50_000;
const RUNS: usize = 5;

fn main() {
    let root = tempfile::tempdir().expect("a folder for the worktree");
    let top = root.path().canonicalize().expect("its real path");
    let mut bytes = 0;
    let mut paths = Vec::with_capacity(FILES);
    for number in 0..FILES {
        let folder = format!("d{}/s{}", number % 100, number / 100 % 50);
        if number < 5_000 {
            fs::create_dir_all(top.join(&folder)).expect("a folder");
        }
        let (path, text) = (format!("{folder}/f{number}.rs"), text(number));
        fs::write(top.join(&path), &text).expect("a file");
        bytes += text.len();
        paths.push(path);
    }
    println!("{FILES} files, {} MB", bytes / 1_000_000);

    let tree = FileTree::from_paths(paths);
    let start = Instant::now();
    let paths: Vec<_> = tree.files().map(str::to_owned).collect();
    println!("their paths from the tree: {:.1} ms", ms(start.elapsed()));
    opening(&top, &paths);

    let word = |text: &str| Query {
        text: text.to_owned(),
        ..Query::default()
    };
    let expression = Query {
        regex: true,
        ..word(r"\w+_(rare|scarce)\(\d+\)")
    };
    for (what, query) in [
        ("a rare word", word("very_rare")),
        ("a frequent word", word("frequent")),
        ("a word on nearly every line", word("value")),
        ("a regular expression", expression),
    ] {
        let matcher = Matcher::new(&query).expect("a right expression");
        whole(what, &top, &paths, &matcher);
        cancelled(&top, &paths, &matcher);
    }
}

/// 100 lines as in source code. Every seventh file holds `frequent` once, and
/// five in different folders hold `very_rare`.
fn text(number: usize) -> String {
    let mut text = String::new();
    for line in 0..100 {
        let _ = match line {
            50 if number % 9_973 == 4_321 => writeln!(text, "    very_rare({number});"),
            60 if number.is_multiple_of(7) => writeln!(text, "    // This one is frequent."),
            _ if line % 10 == 0 => writeln!(text),
            _ => writeln!(text, "    let value_{line} = service({number}, other);"),
        };
    }
    text
}

/// What the check of each part of a path costs beside opening the file alone.
fn opening(top: &Path, paths: &[String]) {
    for run in ["first", "again"] {
        let start = Instant::now();
        for path in paths {
            File::open(top.join(path)).expect("a file");
        }
        let plain = start.elapsed();
        let start = Instant::now();
        for path in paths {
            changes::open_inside_worktree(top, path).expect("a file");
        }
        println!(
            "opening all on one thread, {run}: {:.0} ms, with every part of the path checked \
             {:.0} ms",
            ms(plain),
            ms(start.elapsed())
        );
    }
}

fn whole(what: &str, top: &Path, paths: &[String], matcher: &Matcher) {
    let (mut firsts, mut wholes) = (Vec::new(), Vec::new());
    let mut last = (0, End::Stopped);
    for _ in 0..RUNS {
        let (mut first, mut lines) = (None, 0);
        let start = Instant::now();
        let end = search::search(top, paths, matcher, &until(), |file| {
            first.get_or_insert_with(|| start.elapsed());
            lines += file.lines.len();
        });
        wholes.push(ms(start.elapsed()));
        firsts.push(ms(first.expect("something is found")));
        last = (lines, end);
    }
    let (lines, end) = last;
    println!(
        "{what}: first answer {}, whole search {}, {lines} lines, {end:?}",
        spread(firsts),
        spread(wholes)
    );
}

/// Cancel at different moments, and say how long the search then still took.
fn cancelled(top: &Path, paths: &[String], matcher: &Matcher) {
    let mut taken = Vec::new();
    for turn in 1..=10 {
        let until = until();
        let (end, ended, asked) = thread::scope(|scope| {
            let asked = scope.spawn(|| {
                thread::sleep(Duration::from_millis(turn * 5));
                let asked = Instant::now();
                until.cancel();
                asked
            });
            let end = search::search(top, paths, matcher, &until, |_| {});
            (end, Instant::now(), asked.join().expect("it cancels"))
        });
        if end == End::Stopped {
            taken.push(ms(ended.saturating_duration_since(asked)));
        }
    }
    if taken.is_empty() {
        println!("  it had always ended before it was cancelled");
    } else {
        println!("  from cancel to end {}", spread(taken));
    }
}

fn until() -> Until {
    Until::new(Instant::now() + Duration::from_secs(30))
}

fn spread(mut taken: Vec<f64>) -> String {
    taken.sort_by(f64::total_cmp);
    let (middle, most) = (taken[taken.len() / 2], taken[taken.len() - 1]);
    format!("{middle:.1} ms, at most {most:.1} ms")
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}
