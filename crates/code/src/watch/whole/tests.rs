use std::{
    path::PathBuf,
    process::Command,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use super::*;
use crate::{
    Until,
    git::{self, fixtures::git},
    place,
    watch::{
        MOST,
        tests::{QUIET, Repo, SOON, Told as Calls, named, wait_for},
    },
};

/// The start of a stream may first do this, with the number of the stream.
type Hook = Box<dyn Fn(usize) + Send + Sync>;

/// A system in the test's hand: its streams say what the test has them say.
struct Hand {
    streams: Mutex<Vec<Stream>>,
    /// The most folders it leaves out of a stream. With more it starts none.
    most: AtomicUsize,
    starting: OnceLock<Hook>,
}

struct Stream {
    roots: Vec<PathBuf>,
    excluded: Vec<PathBuf>,
    told: Told,
    runs: Arc<AtomicBool>,
}

struct Running(Arc<AtomicBool>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Hand {
    fn system() -> (Arc<Self>, Arc<System>) {
        Self::system_that_waits(Duration::ZERO)
    }

    fn system_that_waits(wait: Duration) -> (Arc<Self>, Arc<System>) {
        let hand = Arc::new(Self {
            streams: Mutex::default(),
            most: AtomicUsize::new(MOST_EXCLUDED),
            starting: OnceLock::new(),
        });
        let starts = Arc::clone(&hand);
        let system = System::new(wait, move |roots, excluded, told| {
            starts.start(roots, excluded, told)
        });
        (hand, system)
    }

    fn leaves_out_at_most(&self, most: usize) {
        self.most.store(most, Ordering::Release);
    }

    fn start(&self, roots: &[&Path], excluded: &[&Path], told: Told) -> io::Result<Box<dyn Send>> {
        // Of these a system may think what it likes, so none is to get one.
        let is_odd = excluded.iter().any(|path| !path.is_dir());
        if is_odd || excluded.len() > self.most.load(Ordering::Acquire) {
            return Err(io::Error::other("refused"));
        }
        let owned = |paths: &[&Path]| paths.iter().map(|path| path.to_path_buf()).collect();
        let runs = Arc::new(AtomicBool::new(true));
        let number = {
            let mut streams = lock(&self.streams);
            streams.push(Stream {
                roots: owned(roots),
                excluded: owned(excluded),
                told,
                runs: Arc::clone(&runs),
            });
            streams.len()
        };
        if let Some(hook) = self.starting.get() {
            hook(number);
        }
        Ok(Box::new(Running(runs)))
    }

    fn started(&self) -> usize {
        lock(&self.streams).len()
    }

    /// The stream with this number says `event`, also after its end.
    fn say(&self, number: usize, event: Event<'_>) {
        (lock(&self.streams)[number - 1].told)(event);
    }

    /// Something happened at `path`. Every stream that runs and hears it says so.
    fn changed(&self, path: &Path, folder: bool) {
        for stream in lock(&self.streams).iter() {
            let is_below = |folder: &PathBuf| path != folder && path.starts_with(folder);
            if stream.runs.load(Ordering::Acquire)
                && stream.roots.iter().any(|root| path.starts_with(root))
                && !stream.excluded.iter().any(is_below)
            {
                (stream.told)(Event::Changed { path, folder });
            }
        }
    }
}

/// A repository, and a `Watch` on it that has told `all` for the first time.
struct Case {
    told: Calls<Watch>,
    hand: Arc<Hand>,
    system: Arc<System>,
    repo: Repo,
}

impl Case {
    fn new() -> Self {
        Self::of(Repo::new())
    }

    fn of(repo: Repo) -> Self {
        let (hand, system) = Hand::system();
        Self::with(repo, hand, system)
    }

    fn with(repo: Repo, hand: Arc<Hand>, system: Arc<System>) -> Self {
        let told = start(&system, &repo.place());
        assert!(told.until(|told| told.all).all);
        assert!(told.watch.complete());
        Self {
            told,
            hand,
            system,
            repo,
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.repo.top.join(name)
    }

    /// Write a file and have it told.
    fn write(&self, name: &str, text: &str) {
        self.repo.write(name, text);
        self.hand.changed(&self.at(name), false);
    }

    /// Have it told that something happened to a folder.
    fn folder(&self, name: &str) {
        self.hand.changed(&self.at(name), true);
    }

    fn make(&self, name: &str) {
        fs::create_dir_all(self.at(name)).unwrap();
        self.folder(name);
    }

    fn remove(&self, name: &str) {
        fs::remove_dir_all(self.at(name)).unwrap();
        self.folder(name);
    }

    /// Run Git and have it told that the index changed.
    fn index(&self, args: &[&str]) {
        git(&self.repo.top, args);
        self.hand.changed(&self.at(".git/index"), false);
    }

    /// What the system leaves out of the stream with this number, but for Git's
    /// own store.
    fn left_out(&self, number: usize) -> Vec<PathBuf> {
        let streams = lock(&self.hand.streams);
        let excluded = &streams[number - 1].excluded;
        assert_eq!(excluded[0], self.at(".git/objects"));
        let relative = |path: &PathBuf| path.strip_prefix(&self.repo.top).unwrap().to_path_buf();
        excluded[1..].iter().map(relative).collect()
    }

    /// Nothing is told, and Git is not asked.
    fn assert_free(&self, what: impl FnOnce()) {
        let before = git::spawned_count();
        what();
        assert!(self.told.calls.recv_timeout(QUIET).is_err(), "it is told");
        assert_eq!(git::spawned_count(), before, "Git is asked");
    }

    /// Hold Git up at its next question, which is under way when this returns.
    /// It is about `held/file`.
    fn hold_git(&self) -> Held {
        let held = Held(self.at("held/.gitignore"));
        fs::create_dir(self.at("held")).unwrap();
        let made = Command::new("mkfifo").arg(&held.0).status();
        assert!(made.unwrap().success());
        let before = git::spawned_count();
        self.write("held/file", "text\n");
        wait_for("Git is asked", || git::spawned_count() > before);
        held
    }

    /// The next call says `all`, and none follows it.
    fn assert_one_all(&self) {
        let (_, first) = self.told.calls.recv_timeout(SOON).expect("a call");
        assert!(first.all, "{first:?}");
        self.assert_quiet();
    }

    fn assert_quiet(&self) {
        let calls = self.rest();
        assert!(calls.is_empty(), "{calls:?}");
    }

    /// All calls until there are no more for a while.
    fn rest(&self) -> Vec<Touched> {
        let mut calls = Vec::new();
        while let Ok((_, touched)) = self.told.calls.recv_timeout(QUIET) {
            calls.push(touched);
        }
        calls
    }
}

/// Rules without a writer. Git waits for one when it reads them.
struct Held(PathBuf);

impl Held {
    fn let_go(self) {
        // Returns once Git is there.
        let writer = fs::File::options().write(true).open(&self.0).unwrap();
        fs::remove_file(&self.0).unwrap();
        drop(writer);
    }
}

fn start(system: &Arc<System>, place: &Place) -> Calls<Watch> {
    Calls::with(|tell| Watch::start_in(system, place, tell))
}

#[test]
fn tells_each_change_to_a_file_and_asks_git_once() {
    let case = Case::new();
    case.write("src/main.rs", "fn main() { }\n");
    let first = case.told.until_named(&["src/main.rs"]);
    assert_eq!(first, named(&["src/main.rs"]));

    let before = git::spawned_count();
    for text in ["one\n", "two\n"] {
        case.write("src/main.rs", text);
        assert_eq!(case.told.until_named(&["src/main.rs"]), first);
    }
    assert_eq!(git::spawned_count(), before);
}

#[test]
fn a_new_folder_stands_for_what_is_in_it() {
    let case = Case::new();
    let before = git::spawned_count();
    // Paused, so that all of it is asked about at one go.
    case.told.watch.set_active(false);
    case.make("new/deep");
    case.folder("new");
    for number in 0..1_000 {
        let file = case.at(&format!("new/deep/{number}"));
        case.hand.changed(&file, false);
    }
    case.assert_quiet();
    case.told.watch.set_active(true);
    assert_eq!(case.told.until_named(&["new"]), named(&["new"]));
    case.assert_quiet();
    assert_eq!(git::spawned_count() - before, 1);
}

#[test]
fn a_build_costs_neither_git_nor_a_call() {
    let repo = Repo::new();
    repo.write("target/out", "");
    let case = Case::of(repo);
    let last = case.hand.started();
    assert_eq!(case.left_out(last), [Path::new("target")]);

    // Said all the same, as of a ninth folder it would be.
    case.assert_free(|| {
        for number in 0..5_000 {
            let path = case.at(&format!("target/debug/{number}"));
            case.hand.say(
                last,
                Event::Changed {
                    path: &path,
                    folder: false,
                },
            );
        }
    });
    // Cleaned and built again.
    case.assert_free(|| case.remove("target"));
    case.assert_free(|| {
        case.make("target");
        case.write("target/out", "text\n");
    });
    assert_eq!(case.hand.started(), last, "no other stream");
}

#[test]
fn a_start_and_changed_rules_ask_git_no_more_than_they_need() {
    let repo = Repo::new();
    repo.write("target/out", "");
    // Asked once for the whole process, so it is not to count here.
    let _ = git::global_excludes_file(&Until::new(Instant::now() + SOON));
    let before = git::spawned_count();
    let case = Case::of(repo);
    let start = git::spawned_count() - before;

    let before = git::spawned_count();
    case.write(".gitignore", "target/\n*.log\n*.tmp\n");
    case.told.until_named(&[".gitignore"]);
    let changed = git::spawned_count() - before;

    // Three questions find the folders to leave out: whether the repository names
    // rules of its own, what is ignored, and which of it as a whole folder. A
    // start asks them twice, as another stream takes over. A changed file is asked
    // about itself.
    assert_eq!([start, changed], [2 * 3, 3 + 1]);
}

#[test]
fn a_first_build_brings_one_stream_and_one_all() {
    let case = Case::new();
    let before = case.hand.started();
    case.make("target");
    case.assert_one_all();
    assert_eq!(case.hand.started(), before + 1);
    assert_eq!(case.left_out(before + 1), [Path::new("target")]);
    assert!(case.told.watch.complete());

    // The one before has a last word, and even that its root went.
    case.assert_free(|| {
        case.hand.say(before, Event::Root);
        case.hand.say(before, Event::Lost);
    });
    assert_eq!(case.hand.started(), before + 1);
    assert!(case.told.watch.complete());
}

#[test]
fn a_ninth_folder_is_left_out_by_us() {
    let repo = Repo::new();
    for number in 0..6 {
        repo.write(&format!("a/b/{number}/target/out"), "");
    }
    repo.write("target/out", "");
    let case = Case::of(repo);
    let last = case.hand.started();
    let left_out = case.left_out(last);
    assert_eq!(left_out.len(), MOST_EXCLUDED - 1);
    assert_eq!(left_out[0], Path::new("target"), "nearest to the top");

    case.make("z/target");
    case.assert_quiet();
    case.assert_free(|| case.write("z/target/out", "text\n"));
    assert_eq!(case.hand.started(), last);
}

#[test]
fn a_file_or_link_in_the_place_of_a_left_out_folder_counts() {
    for is_link in [false, true] {
        let repo = Repo::new();
        repo.write("target/out", "");
        let case = Case::of(repo);
        let last = case.hand.started();

        case.remove("target");
        if is_link {
            std::os::unix::fs::symlink("src", case.at("target")).unwrap();
        } else {
            fs::write(case.at("target"), "text\n").unwrap();
        }
        case.hand.changed(&case.at("target"), false);
        case.told.until_named(&["target"]);
        case.told.quiet();
        assert!(case.hand.started() > last);
        assert!(case.left_out(case.hand.started()).is_empty());
    }
}

#[test]
fn another_stream_gets_no_folder_that_is_gone() {
    let repo = Repo::new();
    repo.write("target/out", "");
    let case = Case::of(repo);
    case.assert_free(|| case.remove("target"));

    case.make("src/target");
    case.assert_one_all();
    assert!(case.told.watch.complete());
    let left_out = case.left_out(case.hand.started());
    assert_eq!(left_out, [Path::new("src/target")]);
}

#[test]
fn another_repository_is_ours_to_leave_out() {
    let repo = Repo::new();
    repo.write("other/file", "text\n");
    git(&repo.top.join("other"), &["init", "-q"]);
    let case = Case::of(repo);
    let last = case.hand.started();

    case.write("other/file", "other\n");
    case.hand.changed(&case.at("other/.git/index"), false);
    case.assert_quiet();
    case.assert_free(|| case.write("other/file", "third\n"));
    assert!(case.left_out(last).is_empty());

    case.remove("other/.git");
    assert_eq!(case.told.until_named(&["other"]), named(&["other"]));
    case.write("other/file", "fourth\n");
    assert_eq!(
        case.told.until_named(&["other/file"]),
        named(&["other/file"])
    );
}

#[test]
fn a_changed_index_asks_little_unless_it_tracks_what_was_left_out() {
    let repo = Repo::new();
    repo.write("target/kept/file", "text\n");
    repo.write("target/other/file", "text\n");
    let case = Case::of(repo);
    let last = case.hand.started();

    case.write("src/new.rs", "");
    case.told.until_named(&["src/new.rs"]);
    let before = git::spawned_count();
    case.index(&["add", "src/new.rs"]);
    let calls = case.rest();
    assert!(!calls.is_empty());
    assert!(calls.iter().all(|told| told.git && !told.all), "{calls:?}");
    // Not the list of everything ignored, which has Git walk the worktree.
    assert_eq!(git::spawned_count() - before, 1);
    assert_eq!(case.hand.started(), last);

    case.index(&["add", "-f", "target/kept/file"]);
    case.told.until_named(&["target/kept/file"]);
    case.told.quiet();
    case.write("target/other/file", "other\n");
    case.write("target/kept/file", "other\n");
    assert_eq!(
        case.told.until_named(&["target/kept/file"]),
        named(&["target/kept/file"])
    );
}

#[test]
fn what_is_ignored_no_more_is_told_and_heard() {
    let repo = Repo::new();
    repo.write("target/out", "");
    let case = Case::of(repo);
    let held = case.hold_git();

    // The folder stays left out until Git has answered.
    case.write(".gitignore", "*.log\n");
    assert!(case.told.until(|told| told.git).paths.is_empty());
    let early = case.at("target/early");
    let word = Event::Changed {
        path: &early,
        folder: false,
    };
    case.hand.say(case.hand.started(), word);
    case.assert_quiet();
    held.let_go();
    // The answer that was under way came of the old rules.
    case.told.until_named(&["held/file", "target/early"]);
    case.told.quiet();
    case.write("target/out", "text\n");
    assert_eq!(
        case.told.until_named(&["target/out"]),
        named(&["target/out"])
    );
}

#[test]
fn a_loss_while_git_is_asked_counts_as_everything_once() {
    let repo = Repo::new();
    repo.write("target/out", "");
    let case = Case::of(repo);
    let last = case.hand.started();
    let held = case.hold_git();

    // Also one in a folder that is left out has no path to look at.
    for _ in 0..3 {
        case.hand.say(last, Event::Lost);
    }
    case.told.until(|told| told.all);
    held.let_go();
    let calls = case.rest();
    assert!(calls.iter().all(|told| !told.all), "{calls:?}");
    assert!(case.told.watch.complete());
    assert_eq!(case.hand.started(), last);
}

#[test]
fn a_root_that_went_while_git_is_asked_begins_anew() {
    let case = Case::new();
    let last = case.hand.started();
    let held = case.hold_git();

    for _ in 0..3 {
        case.hand.say(last, Event::Root);
    }
    wait_for("it is not complete", || !case.told.watch.complete());
    // Nobody listens yet.
    case.assert_quiet();
    held.let_go();
    case.assert_one_all();
    assert!(case.told.watch.complete());
    assert_eq!(case.hand.started(), last + 1);

    // A late word finds nobody.
    case.assert_free(|| case.hand.say(last, Event::Root));
    assert!(case.told.watch.complete());
}

#[test]
fn a_replaced_worktree_has_rules_of_its_own() {
    let case = Case::new();
    case.write("run.log", "line\n");
    case.assert_quiet();

    let other = Repo::new();
    other.write(".gitignore", "");
    fs::rename(&case.repo.top, case.repo.outside("away")).unwrap();
    fs::rename(&other.top, &case.repo.top).unwrap();
    case.hand.say(case.hand.started(), Event::Root);
    case.told.until(|told| told.all);
    case.told.quiet();
    assert!(case.told.watch.complete());
    case.write("run.log", "line\n");
    assert_eq!(case.told.until_named(&["run.log"]), named(&["run.log"]));
}

#[test]
fn a_worktree_that_is_gone_is_told_once_and_found_when_it_is_back() {
    for paused in [false, true] {
        let case = Case::new();
        let watch = &case.told.watch;
        watch.set_active(!paused);
        fs::rename(&case.repo.top, case.repo.outside("away")).unwrap();
        case.hand.say(case.hand.started(), Event::Root);
        wait_for("it is not complete", || !watch.complete());
        if paused {
            case.assert_quiet();
            watch.set_active(true);
        }
        case.assert_one_all();
        assert!(watch.refused().is_some() && watch.refused().is_none());

        // It was told.
        watch.set_active(true);
        case.assert_quiet();
        assert!(!watch.complete());

        fs::rename(case.repo.outside("away"), &case.repo.top).unwrap();
        watch.set_active(true);
        case.told.until(|told| told.all);
        assert!(watch.complete());
    }
}

#[test]
fn a_refused_start_is_told_once_with_its_reason() {
    let repo = Repo::new();
    let (hand, system) = Hand::system();
    hand.leaves_out_at_most(0);
    let told = start(&system, &repo.place());
    told.until(|told| told.all);
    assert!(!told.watch.complete());
    assert_eq!(told.watch.refused().as_deref(), Some("refused"));
    told.watch.set_active(true);
    assert!(told.calls.recv_timeout(QUIET).is_err());
    assert_eq!(told.watch.refused(), None);

    hand.leaves_out_at_most(MOST_EXCLUDED);
    told.watch.set_active(true);
    told.until(|told| told.all);
    assert!(told.watch.complete());
}

#[test]
fn a_rule_that_changes_as_another_stream_starts_is_seen() {
    let repo = Repo::new();
    repo.write("target/out", "");
    let (hand, system) = Hand::system();
    let rules = repo.top.join(".gitignore");
    // The first stream has nothing to leave out, the second one `target/`.
    let hook = move |number: usize| {
        if number == 2 {
            fs::write(&rules, "*.log\n").unwrap();
        }
    };
    assert!(hand.starting.set(Box::new(hook)).is_ok());
    let case = Case::with(repo, hand, system);
    // One `all` stood for all of it.
    case.assert_quiet();

    case.write("target/out", "text\n");
    assert_eq!(
        case.told.until_named(&["target/out"]),
        named(&["target/out"])
    );
}

#[test]
fn a_paused_watch_keeps_names_until_there_are_too_many() {
    let case = Case::new();
    let watch = &case.told.watch;
    watch.set_active(false);
    case.write("src/main.rs", "fn main() { }\n");
    case.assert_quiet();
    watch.set_active(true);
    let main = case.told.until_named(&["src/main.rs"]);
    assert_eq!(main, named(&["src/main.rs"]));

    watch.set_active(false);
    for number in 0..=MOST {
        case.hand.changed(&case.at(&format!("src/{number}")), false);
    }
    case.assert_quiet();
    watch.set_active(true);
    case.assert_one_all();
}

#[test]
fn only_so_many_worktrees_are_watched_at_a_time() {
    let case = Case::new();
    let place = case.repo.place();
    let mut others: Vec<_> = (1..system::MOST_WATCHES)
        .map(|_| start(&case.system, &place))
        .collect();
    for other in &others {
        other.until(|told| told.all);
        assert!(other.watch.complete());
    }

    // Who is refused takes no place, however often it tries.
    let refused = start(&case.system, &place);
    refused.until(|told| told.all);
    refused.watch.set_active(true);
    assert!(refused.calls.recv_timeout(QUIET).is_err());
    assert!(!refused.watch.complete() && refused.watch.refused().is_some());

    drop(others.pop());
    refused.watch.set_active(true);
    refused.until(|told| told.all);
    assert!(refused.watch.complete());

    // Nor who finds a place but no stream.
    drop(others.pop());
    case.hand.leaves_out_at_most(0);
    let without = start(&case.system, &place);
    without.until(|told| told.all);
    assert_eq!(without.watch.refused().as_deref(), Some("refused"));
    case.hand.leaves_out_at_most(MOST_EXCLUDED);
    let last = start(&case.system, &place);
    last.until(|told| told.all);
    assert!(last.watch.complete());

    // An exchange needs no second place.
    case.make("target");
    case.told.until(|told| told.all);
    assert!(case.told.watch.complete());
}

#[test]
fn hears_of_git_where_it_lies_elsewhere() {
    let repo = Repo::new();
    let bare = repo.outside("bare.git");
    let bare_name = bare.to_str().unwrap();
    git(&repo.top, &["clone", "-q", "--bare", ".", bare_name]);
    // A worktree beside Git's folder, and one in it.
    for (linked, roots) in [(repo.outside("beside"), 2), (bare.join("within"), 1)] {
        git(&bare, &["worktree", "add", "-q", linked.to_str().unwrap()]);
        let place = place::find(&linked).unwrap();
        assert_eq!(place.common, bare);
        let (hand, system) = Hand::system();
        let told = start(&system, &place);
        told.until(|told| told.all);
        assert_eq!(lock(&hand.streams)[0].roots.len(), roots);

        hand.changed(&linked.join("src/main.rs"), false);
        let main = told.until_named(&["src/main.rs"]);
        assert_eq!(main, named(&["src/main.rs"]));
        for name in ["index.lock", "logs/HEAD"] {
            hand.changed(&place.git_dir.join(name), false);
        }
        assert!(told.calls.recv_timeout(QUIET).is_err());
        for name in ["index", "HEAD"] {
            hand.changed(&place.git_dir.join(name), false);
            assert!(told.until(|told| told.git).paths.is_empty());
            told.quiet();
        }

        fs::remove_dir_all(&linked).unwrap();
        hand.changed(&linked, true);
        hand.changed(&linked.join(".git"), false);
        told.until(|told| told.all || told.git);
        wait_for("it is not complete", || !told.watch.complete());
    }
}

#[test]
fn a_dropped_watch_leaves_nothing_behind() {
    let case = Case::new();
    let held = Arc::new(());
    let left = Arc::downgrade(&held);
    for paused in [false, true] {
        let held = Arc::clone(&held);
        let watch = Watch::start_in(&case.system, &case.repo.place(), move |_| {
            let _ = &held;
        });
        // It has a stream by then, and both threads.
        wait_for("it is complete", || watch.complete());
        watch.set_active(!paused);
    }
    drop(held);
    let end = Instant::now() + SOON;
    while left.strong_count() > 0 {
        assert!(Instant::now() < end, "what it held is let go of");
        thread::sleep(Duration::from_millis(5));
        // The test still holds what the streams would say.
        lock(&case.hand.streams).truncate(1);
    }
}

#[test]
fn another_stream_forgets_what_git_said_of_files() {
    let repo = Repo::new();
    let (hand, system) = Hand::system();
    let rules = repo.top.join(".gitignore");
    let hook = move |number: usize| {
        if number == 2 {
            fs::write(&rules, "target/\n").unwrap();
        }
    };
    assert!(hand.starting.set(Box::new(hook)).is_ok());
    let case = Case::with(repo, hand, system);
    case.write("run.log", "line\n");
    case.assert_quiet();

    case.make("target");
    case.assert_one_all();
    case.write("run.log", "line\nline\n");
    assert_eq!(case.told.until_named(&["run.log"]), named(&["run.log"]));
}

#[test]
fn too_many_new_folders_count_as_everything() {
    let case = Case::new();
    case.told.watch.set_active(false);
    // Not at one go, as the ear has a limit of its own.
    for half in ["one", "two"] {
        for number in 0..=MOST / 2 {
            case.folder(&format!("{half}/{number}"));
        }
        case.assert_quiet();
    }
    case.told.watch.set_active(true);
    case.assert_one_all();
}

#[test]
fn a_refused_stream_that_would_only_leave_out_more_is_not_missed() {
    let case = Case::new();
    let last = case.hand.started();
    case.hand.leaves_out_at_most(1);
    case.make("target");
    case.assert_quiet();
    assert!(case.told.watch.complete());
    assert_eq!(case.hand.started(), last);
    case.assert_free(|| case.write("target/out", "text\n"));
    case.write("src/main.rs", "fn main() { }\n");
    case.told.until_named(&["src/main.rs"]);
}

#[test]
fn what_is_ignored_no_more_is_heard_though_the_system_minds_a_folder() {
    let repo = Repo::new();
    repo.write("target/out", "");
    repo.write("src/target/out", "");
    let case = Case::of(repo);
    let last = case.hand.started();
    assert_eq!(case.left_out(last).len(), 2);

    case.hand.leaves_out_at_most(1);
    case.index(&["add", "-f", "target/out"]);
    case.told.until(|told| told.all);
    case.told.quiet();
    assert!(case.told.watch.complete());
    assert!(case.left_out(last + 1).is_empty());
    for text in ["one\n", "two\n"] {
        case.write("target/out", text);
        let told = case.told.until_named(&["target/out"]);
        assert_eq!(told, named(&["target/out"]));
    }
}

#[test]
fn what_nobody_hears_any_more_is_told_as_that() {
    let repo = Repo::new();
    repo.write("target/out", "");
    let case = Case::of(repo);
    case.hand.leaves_out_at_most(0);
    case.index(&["add", "-f", "target/out"]);
    case.told.until(|told| told.all);
    assert!(!case.told.watch.complete());
    assert!(case.told.watch.refused().is_some());
}

#[test]
fn folders_under_ever_new_names_bring_no_stream_after_stream() {
    let (hand, system) = Hand::system_that_waits(Duration::from_secs(3_600));
    let case = Case::with(Repo::new(), hand, system);
    case.make("0.log");
    case.assert_one_all();
    let last = case.hand.started();
    for number in 1..4 {
        case.remove(&format!("{}.log", number - 1));
        case.make(&format!("{number}.log"));
        case.assert_quiet();
    }
    assert_eq!(case.hand.started(), last);
}

#[test]
fn rules_that_change_with_every_stream_come_to_an_end() {
    let repo = Repo::new();
    repo.write("target/out", "");
    let (hand, system) = Hand::system_that_waits(Duration::from_secs(3_600));
    let rules = repo.top.join(".gitignore");
    let hook = move |number: usize| {
        let text = if number.is_multiple_of(2) {
            ""
        } else {
            "target/\n"
        };
        fs::write(&rules, text).unwrap();
    };
    assert!(hand.starting.set(Box::new(hook)).is_ok());
    let case = Case::with(repo, hand, system);
    case.assert_quiet();
    // One without folders, one without `target/`, and one that hears it again.
    assert_eq!(case.hand.started(), 3);
    assert!(case.told.watch.complete());
}

#[test]
fn a_root_that_went_is_seen_before_anything_is_told() {
    let case = Case::new();
    let held = case.hold_git();
    // Git answers long before what is heard has gathered.
    case.hand.say(case.hand.started(), Event::Root);
    held.let_go();
    case.assert_one_all();
    assert!(case.told.watch.complete());
}
