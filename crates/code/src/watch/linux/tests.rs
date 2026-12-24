use std::{
    os::unix::fs::PermissionsExt,
    sync::atomic::{AtomicBool, Ordering},
};

use super::*;
use crate::{
    git::fixtures::git,
    watch::tests::{Repo, Told, wait_for},
};

fn start(home: &'static Home, place: &Place) -> Told {
    Told::with(|tell| Watch::start_in(home, place, tell))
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
    told.until_only(&["target/3/out"]);

    repo.write(".git/info/exclude", "target/\n");
    told.until(|told| told.git);
    // Its folder may be new, and is then watched too.
    wait_for("target/ is let go of", || instances()[0] <= before[0] + 1);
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
        told.until_only(&["shut/in/file"]);
    }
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
    told.until_only(&["moved/main.rs"]);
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
fn goes_without_an_instance_until_there_is_one() {
    static NONE_LEFT: AtomicBool = AtomicBool::new(true);
    static ASKED: AtomicBool = AtomicBool::new(false);
    static FULL: Home = Home::new(|| {
        ASKED.store(true, Ordering::Relaxed);
        if NONE_LEFT.load(Ordering::Relaxed) {
            return Err(io::Error::other("too many open files"));
        }
        open()
    });
    let repo = Repo::new();
    let told = start(&FULL, &repo.place());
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
        let mut instance = open()?;
        instance.most = 12;
        Ok(instance)
    });
    let repo = Repo::new();
    for number in 0..40 {
        repo.write(&format!("many/{number}/file"), "");
    }
    let told = start(&SMALL, &repo.place());
    told.until(|told| told.all);
    assert!(!told.watch.complete());
    assert_eq!(instances(), [12]);
    told.assert_silent(&repo);

    // It is seen to come, though nothing in it will be.
    repo.write("new/file", "text\n");
    told.until_named(&["new/file"]);
}
