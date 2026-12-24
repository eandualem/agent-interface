use std::{
    fs, io, mem,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

use tempfile::TempDir;

use super::{
    linux::{HOME, Home},
    *,
};
use crate::{
    Until, changes,
    git::fixtures::git,
    place::{self, Place},
    repository, tree,
};

/// How long a call may take on a busy machine.
pub(super) const SOON: Duration = Duration::from_secs(20);
/// After this long without a call no more is expected.
pub(super) const QUIET: Duration = Duration::from_millis(500);

/// A repository on disk with one commit.
pub(super) struct Repo {
    _root: TempDir,
    pub(super) top: PathBuf,
}

impl Repo {
    pub(super) fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let top = root.path().canonicalize().unwrap().join("repo");
        fs::create_dir(&top).unwrap();
        git(&top, &["init", "-q"]);
        let repo = Self { _root: root, top };
        repo.write(".gitignore", "target/\n*.log\n");
        repo.write("src/main.rs", "fn main() {}\n");
        git(&repo.top, &["add", "-A"]);
        git(&repo.top, &["commit", "-qm", "first"]);
        repo
    }

    pub(super) fn write(&self, name: &str, text: &str) {
        let file = self.top.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    pub(super) fn place(&self) -> Place {
        place::find(&self.top).unwrap()
    }

    /// A folder beside the worktree, on the same disk.
    pub(super) fn outside(&self, name: &str) -> PathBuf {
        self.top.parent().unwrap().join(name)
    }
}

/// A `Watch` and the calls it makes.
pub(super) struct Told<W = Watch> {
    pub(super) watch: W,
    pub(super) calls: Receiver<(Instant, Touched)>,
}

impl Told {
    /// Watch `place` and wait until every folder is.
    fn of(place: &Place) -> Self {
        let told = Self::start(&HOME, place);
        let (_, first) = told.calls.recv_timeout(SOON).expect("a first call");
        assert!(first.all, "the first call says that everything counts");
        assert!(told.watch.complete(), "no inotify instance, or not covered");
        told
    }

    fn start(home: &'static Home, place: &Place) -> Self {
        let (tell, calls) = mpsc::channel();
        let watch = Watch::start_in(home, place, move |touched| {
            let _ = tell.send((Instant::now(), touched));
        });
        Self { watch, calls }
    }
}

impl<W> Told<W> {
    /// Everything told until `enough` says so.
    pub(super) fn until(&self, enough: impl Fn(&Touched) -> bool) -> Touched {
        let end = Instant::now() + SOON;
        let mut told = Touched::default();
        while !enough(&told) {
            let left = end.saturating_duration_since(Instant::now());
            match self.calls.recv_timeout(left) {
                Ok((_, touched)) => told.merge(touched),
                Err(_) => panic!("not told in time, only {told:?}"),
            }
        }
        told
    }

    pub(super) fn until_named(&self, names: &[&str]) -> Touched {
        self.until(|told| names.iter().all(|name| told.has(Path::new(name))))
    }

    /// Let the calls about what a test has done so far go by.
    pub(super) fn quiet(&self) {
        while self.calls.recv_timeout(QUIET).is_ok() {}
    }

    /// Nothing is told since `quiet` but the change this makes.
    fn assert_silent(&self, repo: &Repo) {
        repo.write("witness", "text\n");
        let mut told = self.until_named(&["witness"]);
        while let Ok((_, later)) = self.calls.recv_timeout(QUIET) {
            told.merge(later);
        }
        assert_eq!(told, named(&["witness"]));
    }
}

pub(super) fn named(names: &[&str]) -> Touched {
    Touched {
        paths: names.iter().map(PathBuf::from).collect(),
        ..Touched::default()
    }
}

pub(super) fn wait_for(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + SOON;
    while !done() {
        assert!(Instant::now() < end, "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// The inotify instances of this process, each with the folders it watches.
fn instances() -> Vec<usize> {
    let descriptors = fs::read_dir("/proc/self/fd").unwrap().flatten();
    descriptors
        .filter(|entry| {
            fs::read_link(entry.path())
                .is_ok_and(|target| target == Path::new("anon_inode:inotify"))
        })
        .map(|entry| {
            let info = Path::new("/proc/self/fdinfo").join(entry.file_name());
            let info = fs::read_to_string(info).unwrap_or_default();
            info.lines()
                .filter(|line| line.starts_with("inotify "))
                .count()
        })
        .collect()
}

fn threads() -> usize {
    let tasks = fs::read_dir("/proc/self/task").unwrap().flatten();
    tasks
        .filter_map(|task| fs::read_to_string(task.path().join("comm")).ok())
        .filter(|name| name.starts_with("code-watch"))
        .count()
}

#[test]
fn a_folder_stands_for_everything_in_it() {
    let mut touched = named(&["src", "a/b"]);
    assert!(touched.has(Path::new("src/deep/file")));
    assert!(touched.has(Path::new("a/b")));
    assert!(!touched.has(Path::new("a")));
    assert!(!touched.has(Path::new("srcs")));

    let many = (0..=MOST).map(|number| PathBuf::from(number.to_string()));
    touched.merge(Touched {
        paths: many.collect(),
        ..Touched::default()
    });
    assert!(touched.all && touched.paths.is_empty());
    assert!(touched.has(Path::new("a")));
}

#[test]
fn tells_each_change_to_a_file() {
    let repo = Repo::new();
    let told = Told::of(&repo.place());

    repo.write("src/main.rs", "fn main() { }\n");
    assert_eq!(
        told.until_named(&["src/main.rs"]),
        named(&["src/main.rs"]),
        "written"
    );
    told.quiet();
    repo.write("src/new.rs", "");
    assert_eq!(told.until_named(&["src/new.rs"]), named(&["src/new.rs"]));
    // An editor writes beside the file and renames over it.
    repo.write("src/.main.tmp", "fn main() {}\n");
    fs::rename(repo.top.join("src/.main.tmp"), repo.top.join("src/main.rs")).unwrap();
    told.until_named(&["src/main.rs"]);
    told.quiet();
    fs::rename(repo.top.join("src/new.rs"), repo.top.join("src/old.rs")).unwrap();
    told.until_named(&["src/new.rs", "src/old.rs"]);
    told.quiet();
    fs::remove_file(repo.top.join("src/old.rs")).unwrap();
    assert_eq!(told.until_named(&["src/old.rs"]), named(&["src/old.rs"]));
}

#[test]
fn follows_new_and_moved_folders() {
    let repo = Repo::new();
    let told = Told::of(&repo.place());

    // The file is there before anyone can watch its folder.
    repo.write("new/deep/file", "text\n");
    told.until_named(&["new/deep/file"]);
    told.quiet();
    repo.write("new/deep/file", "other\n");
    assert_eq!(
        told.until_named(&["new/deep/file"]),
        named(&["new/deep/file"])
    );

    fs::rename(repo.top.join("new"), repo.top.join("moved")).unwrap();
    told.until_named(&["new/deep/file", "moved/deep/file"]);
    told.quiet();
    repo.write("moved/deep/file", "third\n");
    assert_eq!(
        told.until_named(&["moved/deep/file"]),
        named(&["moved/deep/file"])
    );

    // One that comes whole from elsewhere, and one that leaves.
    let outside = repo.outside("whole");
    fs::create_dir_all(outside.join("in")).unwrap();
    fs::write(outside.join("in/file"), "text\n").unwrap();
    fs::rename(&outside, repo.top.join("whole")).unwrap();
    told.until_named(&["whole/in/file"]);
    fs::rename(repo.top.join("moved"), repo.outside("left")).unwrap();
    told.until_named(&["moved/deep/file"]);
    told.quiet();
    fs::write(repo.outside("left/deep/file"), "unseen\n").unwrap();
    told.assert_silent(&repo);
}

#[test]
fn tells_a_new_folder_that_is_gone_before_it_is_watched() {
    let repo = Repo::new();
    let told = Told::of(&repo.place());

    // While paused nobody watches it, but a read may have seen its file.
    told.watch.set_active(false);
    repo.write("new/file", "text\n");
    fs::remove_dir_all(repo.top.join("new")).unwrap();
    told.watch.set_active(true);
    told.until_named(&["new/file"]);
}

#[test]
fn tells_a_link_that_gave_way_to_an_ignored_folder() {
    let repo = Repo::new();
    // The rule is for folders alone, so to Git the link is a file like others.
    let link = repo.top.join("target");
    let make = || std::os::unix::fs::symlink("src", &link).unwrap();
    make();
    let told = Told::of(&repo.place());

    told.watch.set_active(false);
    fs::remove_file(&link).unwrap();
    fs::create_dir(&link).unwrap();
    told.watch.set_active(true);
    told.until_named(&["target"]);
    told.quiet();

    // What Git said of the folder is not remembered of the link.
    fs::remove_dir(&link).unwrap();
    told.assert_silent(&repo);
    make();
    assert_eq!(told.until_named(&["target"]), named(&["target"]));
}

#[test]
fn stays_complete_when_a_changed_folder_became_a_link() {
    let repo = Repo::new();
    repo.write("a/file", "text\n");
    repo.write("b/file", "text\n");
    let told = Told::of(&repo.place());

    // The change to the file is known, that of its folder still waits in the
    // kernel. Git refuses to judge a name beyond a link.
    told.watch.set_active(false);
    fs::remove_dir_all(repo.top.join("a")).unwrap();
    std::os::unix::fs::symlink("b", repo.top.join("a")).unwrap();
    told.watch.shared.desk().file("a/file".into());
    told.watch.set_active(true);
    told.until_named(&["a/file"]);
    told.quiet();
    assert!(told.watch.complete());
}

#[test]
fn what_is_ignored_costs_nothing_until_it_is_not() {
    let repo = Repo::new();
    for number in 0..20 {
        repo.write(&format!("target/{number}/out"), "");
    }
    let told = Told::of(&repo.place());
    let before = instances();

    repo.write("target/3/out", "text\n");
    repo.write("target/new/out", "text\n");
    repo.write("src/run.log", "line\n");
    told.assert_silent(&repo);
    assert_eq!(instances(), before, "no folder in target/ is watched");

    // Git can no longer see that this was a folder, which the rule is about.
    fs::remove_dir_all(repo.top.join("target")).unwrap();
    told.assert_silent(&repo);
    repo.write("target/3/out", "text\n");
    told.assert_silent(&repo);

    repo.write(".gitignore", "*.log\n");
    let changed = told.until(|told| told.has(Path::new("target/3/out")) && told.git);
    assert!(!changed.all);
    told.quiet();
    repo.write("target/3/out", "other\n");
    assert_eq!(
        told.until_named(&["target/3/out"]),
        named(&["target/3/out"])
    );

    repo.write(".git/info/exclude", "target/\n");
    told.until(|told| told.git);
    // Its folder may be new, and is then watched too.
    wait_for("target/ is let go of", || instances()[0] <= before[0] + 1);
}

#[test]
fn a_folder_that_takes_the_place_of_another_has_rules_of_its_own() {
    let repo = Repo::new();
    repo.write("d/.gitignore", "x\n");
    let told = Told::of(&repo.place());
    repo.write("d/x", "text\n");
    told.assert_silent(&repo);

    let other = repo.outside("other");
    fs::create_dir(&other).unwrap();
    fs::write(other.join("x"), "text\n").unwrap();
    fs::rename(repo.top.join("d"), repo.outside("left")).unwrap();
    fs::rename(&other, repo.top.join("d")).unwrap();
    told.until_named(&["d"]);
    told.quiet();
    repo.write("d/x", "other\n");
    assert_eq!(told.until_named(&["d/x"]), named(&["d/x"]));
}

#[test]
fn what_git_said_of_a_name_goes_with_the_folder_it_stood_in() {
    let shared = desk::Shared::new(Repo::new().place(), Box::new(|_| {}));
    let mut desk = shared.desk();
    let (below, beside) = (PathBuf::from("d/x"), PathBuf::from("da/x"));
    let asked_again = BTreeSet::from([below.clone()]);
    desk.file(below.clone());
    desk.file(beside.clone());
    let asked = mem::take(&mut desk.work);
    desk.answered(&asked, |_| true);

    desk.folder("d".into());
    desk.file(below.clone());
    desk.file(beside);
    assert_eq!(desk.work.names, asked_again, "it was known");
    // Another folder comes while Git is asked about what stood in the last one.
    let asked = mem::take(&mut desk.work);
    desk.folder("d".into());
    desk.answered(&asked, |_| true);
    desk.file(below);
    assert_eq!(desk.work.names, asked_again, "it was being asked");
}

#[test]
fn a_folder_that_could_not_be_read_is_watched_once_it_can_be() {
    // Not at all, or listed but not entered, so that what is in it is not.
    for shut_by in [0o000, 0o400] {
        let repo = Repo::new();
        repo.write("shut/in/file", "text\n");
        git(&repo.top, &["add", "-A"]);
        git(&repo.top, &["commit", "-qm", "second"]);
        let shut = repo.top.join("shut");
        let allow = |mode| fs::set_permissions(&shut, fs::Permissions::from_mode(mode)).unwrap();
        allow(shut_by);
        if fs::read_dir(shut.join("in")).is_ok() {
            // To the superuser nothing is shut.
            return;
        }
        let told = Told::of(&repo.place());

        allow(0o755);
        told.until_named(&["shut"]);
        told.quiet();
        repo.write("shut/in/file", "other\n");
        assert_eq!(
            told.until_named(&["shut/in/file"]),
            named(&["shut/in/file"])
        );
    }
}

#[test]
fn a_tracked_file_counts_though_its_folder_is_ignored() {
    let repo = Repo::new();
    repo.write("target/kept/file", "text\n");
    repo.write("target/other/file", "text\n");
    let told = Told::of(&repo.place());

    git(&repo.top, &["add", "-f", "target/kept/file"]);
    told.until_named(&["target/kept/file"]);
    told.quiet();
    repo.write("target/other/file", "other\n");
    repo.write("target/kept/file", "other\n");
    assert_eq!(
        told.until_named(&["target/kept/file"]),
        named(&["target/kept/file"])
    );
}

#[test]
fn another_repository_in_the_worktree_is_left_alone() {
    let repo = Repo::new();
    repo.write("other/in/file", "text\n");
    git(&repo.top.join("other"), &["init", "-q"]);
    let told = Told::of(&repo.place());

    repo.write("other/file", "text\n");
    repo.write("other/in/file", "other\n");
    told.assert_silent(&repo);

    // It becomes a part of this one, as after cloning a template.
    fs::remove_dir_all(repo.top.join("other/.git")).unwrap();
    told.until_named(&["other/in/file"]);
    told.quiet();
    repo.write("other/in/file", "third\n");
    assert_eq!(
        told.until_named(&["other/in/file"]),
        named(&["other/in/file"])
    );
}

#[test]
fn tells_what_git_records_in_a_linked_worktree() {
    let repo = Repo::new();
    let linked = repo.outside("linked");
    let to = linked.to_str().unwrap();
    git(&repo.top, &["worktree", "add", "-q", "-b", "work", to]);
    let told = Told::of(&place::find(&linked).unwrap());
    let only_git = Touched {
        git: true,
        ..Touched::default()
    };

    fs::write(linked.join("src/main.rs"), "fn main() { }\n").unwrap();
    told.until_named(&["src/main.rs"]);
    told.quiet();
    git(&linked, &["add", "-A"]);
    assert_eq!(told.until(|told| told.git), only_git, "the index");
    told.quiet();
    git(&linked, &["commit", "-qm", "second"]);
    assert_eq!(told.until(|told| told.git), only_git, "a commit");
    told.quiet();
    git(&repo.top, &["branch", "feature/x"]);
    assert_eq!(told.until(|told| told.git), only_git, "a branch");
    // The folder of that branch came later, and is watched too.
    let commit = git(&linked, &["rev-parse", "HEAD"]);
    told.quiet();
    git(&repo.top, &["update-ref", "refs/heads/feature/x", &commit]);
    assert_eq!(told.until(|told| told.git), only_git, "that branch moved");
}

#[test]
fn tells_a_commit_in_a_submodule() {
    let (repo, other) = (Repo::new(), Repo::new());
    let told = Told::of(&repo.place());

    // It comes while the worktree is watched, and its name has a slash.
    let from = other.top.to_str().unwrap();
    let allowed = "protocol.file.allow=always";
    let logs = "core.logAllRefUpdates=true";
    let add = ["submodule", "add", "-q", from, "libs/sub"];
    git(
        &repo.top,
        &[&["-c", allowed, "-c", logs][..], &add[..]].concat(),
    );
    told.until_named(&["libs/sub"]);
    told.quiet();
    let sub = repo.top.join("libs/sub");
    fs::write(sub.join("src/main.rs"), "fn main() { }\n").unwrap();
    git(&sub, &["-c", logs, "commit", "-qam", "second"]);
    let only_git = Touched {
        git: true,
        ..Touched::default()
    };
    assert_eq!(told.until(|told| told.git), only_git, "a commit");
    told.quiet();
    // This writes neither its HEAD nor its index.
    git(&sub, &["-c", logs, "reset", "-q", "--soft", "HEAD~1"]);
    assert_eq!(told.until(|told| told.git), only_git, "a branch moved");
}

#[test]
fn tells_a_submodule_that_is_moved_away_and_back() {
    let (repo, other) = (Repo::new(), Repo::new());
    let from = other.top.to_str().unwrap();
    let allowed = "protocol.file.allow=always";
    let add = ["submodule", "add", "-q", from, "libs/sub"];
    git(&repo.top, &[&["-c", allowed][..], &add[..]].concat());
    git(&repo.top, &["commit", "-qm", "second"]);
    let told = Told::of(&repo.place());

    let (sub, away) = (repo.top.join("libs/sub"), repo.outside("away"));
    fs::rename(&sub, &away).unwrap();
    told.until_named(&["libs/sub"]);
    told.quiet();
    // It leaves no trace among Git's records.
    fs::rename(&away, &sub).unwrap();
    told.until_named(&["libs/sub"]);
}

#[test]
fn reading_the_worktree_is_not_a_change() {
    let repo = Repo::new();
    let place = repo.place();
    let told = Told::of(&place);
    // Only touched: this is what makes Git want to write the index.
    let file = fs::File::options()
        .append(true)
        .open(repo.top.join("src/main.rs"))
        .unwrap();
    file.set_modified(std::time::SystemTime::now() + Duration::from_secs(5))
        .unwrap();
    drop(file);
    told.until_named(&["src/main.rs"]);
    told.quiet();

    let until = Until::new(Instant::now() + SOON);
    let read = repository::read(&place, &until).unwrap();
    changes::read(&read, &read.worktrees[0], None, &until).unwrap();
    tree::read(&repo.top, SOON, &until).unwrap();
    told.assert_silent(&repo);
}

#[test]
fn changes_without_a_pause_do_not_hold_calls_back() {
    let repo = Repo::new();
    let told = Told::of(&repo.place());
    let going_on = Arc::new(AtomicBool::new(true));
    let writers = [false, true].map(|folders| {
        let going_on = Arc::clone(&going_on);
        let top = repo.top.clone();
        thread::spawn(move || {
            for number in 0_u64.. {
                if !going_on.load(Ordering::Relaxed) {
                    break;
                }
                if folders {
                    let folder = top.join(format!("made/{}/{number}", number % 50));
                    fs::create_dir_all(folder).unwrap();
                    thread::sleep(Duration::from_millis(1));
                } else {
                    fs::write(top.join("src/main.rs"), number.to_string()).unwrap();
                }
            }
        })
    });

    let mut last: Option<Instant> = None;
    let (mut written, mut made) = (0, 0);
    let end = Instant::now() + SOON;
    while written < 10 || made < 10 {
        let left = end.saturating_duration_since(Instant::now());
        let (at, touched) = told.calls.recv_timeout(left).expect("calls go on");
        assert!(last.is_none_or(|last| at - last >= desk::PAUSE));
        last = Some(at);
        let mut named = touched.paths.iter();
        written += usize::from(touched.has(Path::new("src/main.rs")));
        made += usize::from(touched.all || named.any(|path| path.starts_with("made")));
    }
    going_on.store(false, Ordering::Relaxed);
    for writer in writers {
        writer.join().unwrap();
    }
    told.quiet();
    told.assert_silent(&repo);
}

#[test]
fn a_paused_watch_tells_later_what_it_missed() {
    let (paused, other) = (Repo::new(), Repo::new());
    let told = Told::of(&paused.place());
    let beside = Told::of(&other.place());

    told.watch.set_active(false);
    paused.write("src/main.rs", "fn main() { }\n");
    paused.write("new/file", "text\n");
    other.write("src/main.rs", "fn main() { }\n");
    beside.until_named(&["src/main.rs"]);
    assert!(told.calls.try_recv().is_err(), "paused, it calls nobody");
    told.watch.set_active(true);
    told.until_named(&["src/main.rs", "new/file"]);

    // Nothing came meanwhile, so nothing is told.
    told.quiet();
    told.watch.set_active(false);
    told.watch.set_active(true);
    told.assert_silent(&paused);
}

#[test]
fn more_than_the_kernel_keeps_counts_as_everything() {
    let repo = Repo::new();
    let told = Told::of(&repo.place());
    let keeps = fs::read_to_string("/proc/sys/fs/inotify/max_queued_events").unwrap();
    let keeps: usize = keeps.trim().parse().unwrap();

    told.watch.set_active(false);
    // Each one is made, closed and deleted.
    for number in 0..keeps / 3 + 100 {
        let file = repo.top.join(format!("src/{number}"));
        fs::write(&file, "").unwrap();
        fs::remove_file(file).unwrap();
    }
    fs::rename(repo.top.join("src"), repo.top.join("moved")).unwrap();
    told.watch.set_active(true);
    told.until(|told| told.all);
    told.quiet();
    assert!(told.watch.complete());
    repo.write("moved/main.rs", "fn main() { }\n");
    assert_eq!(
        told.until_named(&["moved/main.rs"]),
        named(&["moved/main.rs"])
    );
}

#[test]
fn a_worktree_that_goes_away_is_no_longer_complete() {
    let repo = Repo::new();
    let told = Told::of(&repo.place());

    fs::rename(&repo.top, repo.outside("away")).unwrap();
    told.until(|told| told.all);
    assert!(!told.watch.complete());

    fs::rename(repo.outside("away"), &repo.top).unwrap();
    told.watch.set_active(true);
    told.until(|_| told.watch.complete());
    told.quiet();
    told.assert_silent(&repo);

    fs::remove_dir_all(&repo.top).unwrap();
    told.until(|told| told.all);
    assert!(!told.watch.complete());
}

#[test]
fn every_watch_shares_one_instance() {
    let (repo, other) = (Repo::new(), Repo::new());
    let first = Told::of(&repo.place());
    let alone = instances();
    let second = Told::of(&repo.place());
    assert_eq!(instances(), alone, "the same folders cost nothing twice");
    let third = Told::of(&other.place());
    assert_eq!(instances().len(), 1);

    repo.write("src/main.rs", "fn main() { }\n");
    first.until_named(&["src/main.rs"]);
    second.until_named(&["src/main.rs"]);
    drop(first);
    drop(third);
    wait_for("the other worktree is let go of", || instances() == alone);
    repo.write("src/main.rs", "fn main() {}\n");
    second.until_named(&["src/main.rs"]);

    drop(second);
    wait_for("nothing is left", || {
        instances().is_empty() && threads() == 0
    });
    Told::of(&repo.place()).assert_silent(&repo);
}

#[test]
fn a_watch_dropped_at_once_leaves_nothing_behind() {
    let repo = Repo::new();
    let place = repo.place();
    let told = Told::of(&place);
    // Nothing else wakes the thread that lets go of the others.
    told.watch.set_active(false);

    let held: Vec<_> = (0..20)
        .map(|_| {
            let held = Arc::new(());
            let left = Arc::downgrade(&held);
            drop(Watch::start(&place, move |_| {
                let _ = &held;
            }));
            left
        })
        .collect();
    wait_for("what they held is let go of", || {
        held.iter().all(|left| left.strong_count() == 0)
    });
}

#[test]
fn goes_without_an_instance_until_there_is_one() {
    static NONE_LEFT: AtomicBool = AtomicBool::new(true);
    static ASKED: AtomicBool = AtomicBool::new(false);
    static FULL: Home = Home::new(|| {
        ASKED.store(true, Ordering::Relaxed);
        if NONE_LEFT.load(Ordering::Relaxed) {
            return Err(io::Error::other("too many open files"));
        }
        linux::open()
    });
    let repo = Repo::new();
    let told = Told::start(&FULL, &repo.place());
    wait_for("no thread stays", || {
        ASKED.load(Ordering::Relaxed) && threads() == 0
    });
    assert!(!told.watch.complete());
    assert!(told.calls.try_recv().is_err());

    NONE_LEFT.store(false, Ordering::Relaxed);
    told.watch.set_active(true);
    told.until(|told| told.all);
    assert!(told.watch.complete());
    told.assert_silent(&repo);
}

#[test]
fn keeps_what_it_has_when_no_more_folders_can_be_watched() {
    static SMALL: Home = Home::new(|| {
        let mut instance = linux::open()?;
        instance.most = 12;
        Ok(instance)
    });
    let repo = Repo::new();
    for number in 0..40 {
        repo.write(&format!("many/{number}/file"), "");
    }
    let told = Told::start(&SMALL, &repo.place());
    told.until(|told| told.all);
    assert!(!told.watch.complete());
    assert_eq!(instances(), [12]);
    told.assert_silent(&repo);

    // It is seen to come, though nothing in it will be.
    repo.write("new/file", "text\n");
    told.until_named(&["new/file"]);
}
