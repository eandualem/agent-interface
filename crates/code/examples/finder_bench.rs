//! Compares ways to find a name or a path by a few letters. First the place
//! each gives the wanted answer in twenty real searches, 14 for a file of this
//! repository and 6 in Jump. Then the same for every file of this repository,
//! typed in three ways, so that nobody chose them. Then the time and the memory
//! one search takes among 1,000, 50,000 and 200,000 paths.

use std::{cmp::Reverse, hint::black_box, path::Path, process::Command, time::Instant};

use agent_interface_code::{finder, tree::FileTree};
use frizbee::{Config, Matcher, Pattern, SortStrategy};

/// Takes what is typed and all texts, and gives the places of those found, the
/// best first.
type Find = fn(&str, &[&str]) -> Vec<usize>;

/// The ways that are compared. A further one is one more line here.
const WAYS: &[(&str, Find)] = &[
    ("contains", contains),
    ("ladder", |typed, texts| {
        finder::rank(typed, texts.iter().copied())
    }),
    ("frizbee", |typed, texts| fuzzy(typed, texts, false)),
    ("frizbee with typos", |typed, texts| {
        fuzzy(typed, texts, true)
    }),
];

/// What Jump does today: all that hold the whole text, in the order given.
fn contains(typed: &str, texts: &[&str]) -> Vec<usize> {
    let typed = typed.to_lowercase();
    (0..texts.len())
        .filter(|&at| texts[at].to_lowercase().contains(&typed))
        .collect()
}

/// What the library `frizbee` finds, set up as its documentation shows and not
/// fitted to the searches below: what is typed is parted at spaces, and the rest
/// is its default, with which it measures itself on the paths of Chromium. So
/// the letters may stand apart, and a capital typed asks for a capital. With
/// `typos` each part may miss one letter in four, as in its example.
///
/// Those with the same score are put in order as `finder::rank` does it, by the
/// whole name, then by the number of folders, then as given.
fn fuzzy(typed: &str, texts: &[&str], typos: bool) -> Vec<usize> {
    let mut patterns = Pattern::parse_query(typed);
    if typos {
        for pattern in &mut patterns {
            pattern.config.max_typos = Some((pattern.needle.len() / 4) as u16);
        }
    }
    // Not sorted by the library, since that knows nothing but the score.
    let config = Config::default().sort(SortStrategy::IndexAsc);
    let hits = Matcher::from_patterns(&patterns, &config).match_list(texts);
    let parts: Vec<_> = typed
        .split(|c: char| c.is_whitespace() || c == '/')
        .filter(|part| !part.is_empty())
        .collect();
    let mut found: Vec<_> = hits
        .into_iter()
        .map(|hit| {
            let at = hit.index as usize;
            let name = texts[at].rsplit('/').next().expect("a name");
            let short = name.split('.').next().expect("a start");
            let whole = parts
                .iter()
                .any(|part| part.eq_ignore_ascii_case(name) || part.eq_ignore_ascii_case(short));
            let folders = texts[at].matches('/').count();
            (Reverse(hit.score), !whole, folders, at)
        })
        .collect();
    found.sort_by_key(|&(score, longer, folders, _)| (score, longer, folders));
    found.into_iter().map(|(.., at)| at).collect()
}

/// What a person types, the answer they want, and the last place at which it
/// is still good enough.
type Search = (&'static str, &'static str, usize);

const FILE_SEARCHES: &[Search] = &[
    ("jump.rs", "crates/app/src/desktop/jump.rs", 1),
    ("onboar", "crates/app/src/desktop/onboarding.rs", 3),
    (
        "isolation",
        "crates/app/src/desktop/terminal/profile_isolation_tests.rs",
        1,
    ),
    ("code/watch", "crates/code/src/watch.rs", 3),
    (
        "scenarios/mod",
        "crates/app/src/desktop/scenarios/mod.rs",
        1,
    ),
    ("undo tests", "crates/code-text/src/undo/tests.rs", 3),
    (
        "new_pane/render.rs",
        "crates/app/src/desktop/new_pane/render.rs",
        1,
    ),
    (
        "pit",
        "crates/app/src/desktop/terminal/profile_isolation_tests.rs",
        5,
    ),
    ("shorcuts", "crates/app/src/desktop/shortcuts.rs", 3),
    ("ARCH", "ARCHITECTURE.md", 1),
    ("theme ed", "crates/app/src/desktop/theme_editor.rs", 3),
    ("Cargo.toml", "Cargo.toml", 1),
    ("ci.yml", ".github/workflows/ci.yml", 1),
    ("repositroy", "crates/code/src/repository.rs", 5),
];

const JUMP_SEARCHES: &[Search] = &[
    ("rel notes", "Release notes", 3),
    ("set", "Settings", 1),
    ("lint", "lint-bot", 1),
    ("split r", "Split right", 1),
    ("new ws", "New workspace", 3),
    ("browsers", "Access", 1),
];

/// The tabs, panes and agents Jump lists with nothing typed. It looks in each
/// group alone, and the groups keep their order.
const JUMP: [&[&str]; 3] = [
    &[
        "Release checklist",
        "API",
        "Browsers",
        "Release notes",
        "Style guide",
    ],
    &[
        "release-build",
        "api-shell",
        "api-logs",
        "browser-tests",
        "notes-preview",
        "style-check",
    ],
    &[
        "lint-bot",
        "api-helper",
        "doc-review",
        "lint-helper",
        "release-bot",
    ],
];

/// The commands, Jump's last group. `Browsers` is another word for Access.
const COMMANDS: &[&str] = &[
    "Connections",
    "Access",
    "Browsers",
    "New tab",
    "Split right",
    "Split below",
    "New workspace",
    "Settings",
];

/// Words as they stand in the names of source files.
const WORDS: [&str; 40] = [
    "access", "agent", "attach", "blob", "browser", "cache", "changes", "client", "code", "config",
    "desk", "diff", "editor", "event", "finder", "frame", "git", "handle", "index", "input",
    "layout", "list", "matcher", "model", "notes", "pane", "parser", "profile", "render", "search",
    "session", "store", "tab", "terminal", "tests", "theme", "tree", "view", "watch", "window",
];

/// A letter in every path, a word, two parts, and what is nowhere.
const TIMED: [&str; 4] = ["s", "search", "code tests", "zqx"];

/// How many paths, and how often each search among them is timed. All of it
/// takes about a minute.
const SIZES: [(usize, usize); 3] = [(1_000, 1_000), (50_000, 200), (200_000, 50)];

fn main() {
    let listed = tracked();
    let by_git: Vec<_> = listed.iter().map(String::as_str).collect();
    // The app has the paths from the tree, which puts folders before files.
    let tree = FileTree::from_paths(listed.clone());
    let by_tree: Vec<_> = tree.files().collect();
    for (order, files) in [("Git", &by_git), ("the tree", &by_tree)] {
        println!("{} files in the order of {order}", files.len());
        places(FILE_SEARCHES, |find, typed| {
            let found = find(typed, files);
            found.into_iter().map(|at| files[at]).collect()
        });
    }
    println!("Jump");
    places(JUMP_SEARCHES, jump);
    println!("every file in the order of the tree");
    every(&by_tree);

    for (count, runs) in SIZES {
        let tree = FileTree::from_paths(made(count));
        let paths: Vec<_> = tree.files().collect();
        assert_eq!(paths.len(), count, "no path is there twice");
        println!("{count} paths, each search timed {runs} times");
        for typed in TIMED {
            for (way, find) in WAYS {
                cost(way, *find, typed, &paths, runs);
            }
        }
    }
}

/// The files Git has of this repository, in its order.
fn tracked() -> Vec<String> {
    let top = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new("git")
        .arg("-C")
        .arg(top)
        .args(["ls-files", "-z"])
        .output()
        .expect("git runs");
    assert!(output.status.success(), "git lists the files");
    let listed = String::from_utf8(output.stdout).expect("names in UTF-8");
    listed.split_terminator('\0').map(str::to_owned).collect()
}

/// As many paths as asked for, each another one.
fn made(count: usize) -> Vec<String> {
    let base = WORDS.len();
    let path = |number: usize| {
        // By a prime, so that neighbours differ in every word.
        let mixed = number * 1_000_003 % base.pow(4);
        let [a, b, c, d] = [3, 2, 1, 0].map(|digit| WORDS[mixed / base.pow(digit) % base]);
        // Seven does not divide the number of words, so each comes in every form.
        match mixed % 7 {
            0 | 1 => format!("crates/{a}/src/{b}/{c}_{d}.rs"),
            2 | 3 => format!("crates/{a}/src/desktop/views/{b}/{c}/{d}.rs"),
            4 | 5 => format!("packages/{a}-{b}/src/{c}/{d}.test.ts"),
            _ => format!("docs/{a}/{b}-{c}-{d}.md"),
        }
    };
    (0..count).map(path).collect()
}

/// Print where each way puts the wanted answers.
fn places<'a>(searches: &[Search], hits: impl Fn(Find, &str) -> Vec<&'a str>) {
    for (typed, wanted, last) in searches {
        print!("  {typed:?}, wanted within {last}:");
        for (way, find) in WAYS {
            let found = hits(*find, typed);
            match found.iter().position(|text| text == wanted) {
                Some(at) => print!("  {way} {} of {}", at + 1, found.len()),
                None => print!("  {way} not among {}", found.len()),
            }
        }
        println!();
    }
}

/// Print how well each way finds every one of `files`, typed as a person may
/// who knows the name, the folder too, or the folder above that one.
fn every(files: &[&str]) {
    let (mut names, mut folders, mut above) = (Vec::new(), Vec::new(), Vec::new());
    for &file in files {
        let mut steps = file.rsplit('/');
        let name = steps.next().expect("a name");
        // Up to the first point, so none for a name that begins with one.
        let short = name.split('.').next().filter(|short| !short.is_empty());
        let (folder, higher) = (steps.next(), steps.next());
        if let Some(short) = short {
            names.push((short.to_owned(), file));
        }
        if let Some(folder) = folder {
            folders.push((format!("{folder}/{name}"), file));
        }
        if let (Some(higher), Some(short)) = (higher, short) {
            above.push((format!("{higher}/{short}"), file));
        }
    }
    for (what, searches) in [
        ("name without its ending", names),
        ("folder/name", folders),
        ("folder above/name without its ending", above),
    ] {
        println!("  {what}, {} files", searches.len());
        for (way, find) in WAYS {
            let (mut first, mut near, mut missed, mut hits) = (0, 0, 0, 0);
            for (typed, wanted) in &searches {
                let found = find(typed, files);
                hits += found.len();
                match found.iter().position(|&at| files[at] == *wanted) {
                    Some(at) => {
                        first += usize::from(at == 0);
                        near += usize::from(at < 3);
                    }
                    None => missed += 1,
                }
            }
            let hits = hits as f64 / searches.len() as f64;
            println!("    {way}: first {first}, within 3 {near}, missed {missed}, {hits:.1} found");
        }
    }
}

/// What Jump would show with `find` in place of its own search.
fn jump(find: Find, typed: &str) -> Vec<&'static str> {
    let mut hits = Vec::new();
    for group in JUMP {
        hits.extend(find(typed, group).into_iter().map(|at| group[at]));
    }
    let mut commands = Vec::new();
    for at in find(typed, COMMANDS) {
        let command = match COMMANDS[at] {
            "Browsers" => "Access",
            command => command,
        };
        if !commands.contains(&command) {
            commands.push(command);
        }
    }
    hits.extend(commands);
    // As in Jump, the whole word for one of these puts it first.
    let command = match typed.to_lowercase().as_str() {
        "connections" => "Connections",
        "access" | "browsers" => "Access",
        _ => return hits,
    };
    hits.retain(|hit| *hit != command);
    hits.insert(0, command);
    hits
}

/// Print the time of one search, and the most memory it holds at a time with
/// its answer.
fn cost(way: &str, find: Find, typed: &str, paths: &[&str], runs: usize) {
    let mut taken = Vec::with_capacity(runs);
    for _ in 0..runs {
        let start = Instant::now();
        let found = black_box(find(black_box(typed), black_box(paths)));
        taken.push(start.elapsed().as_secs_f64() * 1000.0);
        drop(found);
    }
    taken.sort_by(f64::total_cmp);
    let (found, bytes) = memory::most(|| find(typed, paths).len());
    println!(
        "  {typed:?} {way}: {:.2} ms, at most {:.2} ms, {:.2} MB, {found} found",
        taken[runs / 2],
        taken[runs - 1],
        bytes as f64 / 1e6
    );
}

/// Counts the memory a search asks for. It does not while time is measured.
mod memory {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        sync::atomic::{AtomicBool, AtomicIsize, Ordering::Relaxed},
    };

    static COUNTS: AtomicBool = AtomicBool::new(false);
    static NOW: AtomicIsize = AtomicIsize::new(0);
    static MOST: AtomicIsize = AtomicIsize::new(0);

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    struct Counting;

    /// What `work` gives, and the most bytes that were held at a time in it.
    pub fn most<T>(work: impl FnOnce() -> T) -> (T, isize) {
        NOW.store(0, Relaxed);
        MOST.store(0, Relaxed);
        COUNTS.store(true, Relaxed);
        let given = work();
        COUNTS.store(false, Relaxed);
        (given, MOST.load(Relaxed))
    }

    fn count(bytes: isize) {
        if COUNTS.load(Relaxed) {
            let now = NOW.fetch_add(bytes, Relaxed) + bytes;
            MOST.fetch_max(now, Relaxed);
        }
    }

    // SAFETY: every call goes to the system's allocator just as it came.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            count(layout.size() as isize);
            // SAFETY: the caller holds to the same contract.
            unsafe { System.alloc(layout) }
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            count(layout.size() as isize);
            // SAFETY: the caller holds to the same contract.
            unsafe { System.alloc_zeroed(layout) }
        }

        unsafe fn realloc(&self, held: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            count(size as isize - layout.size() as isize);
            // SAFETY: the caller holds to the same contract.
            unsafe { System.realloc(held, layout, size) }
        }

        unsafe fn dealloc(&self, held: *mut u8, layout: Layout) {
            count(-(layout.size() as isize));
            // SAFETY: the caller holds to the same contract.
            unsafe { System.dealloc(held, layout) }
        }
    }
}
