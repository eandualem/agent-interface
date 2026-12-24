use std::{
    fs,
    time::{Duration, Instant},
};

use super::*;
use crate::git::fixtures::git;

fn later() -> Until {
    Until::new(Instant::now() + Duration::from_secs(20))
}

fn write(top: &Path, name: &str) {
    let file = top.join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, "text\n").unwrap();
}

fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

fn sorted(names: HashSet<PathBuf>) -> Vec<PathBuf> {
    let mut names: Vec<_> = names.into_iter().collect();
    names.sort_unstable();
    names
}

#[test]
fn says_what_is_ignored_but_never_what_is_tracked() {
    let root = tempfile::tempdir().unwrap();
    let top = root.path().canonicalize().unwrap();
    git(&top, &["init", "-q"]);
    fs::write(top.join(".gitignore"), "target/\nkept/\n*.log\n").unwrap();
    write(&top, "src/main.rs");
    write(&top, "kept/in/file");
    write(&top, "kept.log");
    git(&top, &["add", "-A"]);
    git(&top, &["add", "-f", "kept/in/file", "kept.log"]);
    write(&top, "target/debug/out");
    write(&top, "kept/other/file");
    write(&top, "run.log");
    fs::create_dir_all(top.join(":odd [a]")).unwrap();

    let rules = Rules::read(&top, &later()).unwrap();
    let asked = [
        "src",
        "target",
        "kept",
        "kept/in",
        "kept/other",
        "kept.log",
        "run.log",
        ":odd [a]",
        "not there",
    ];
    assert_eq!(
        sorted(rules.ignored(&paths(&asked), &later()).unwrap()),
        paths(&["kept/other", "run.log", "target"])
    );
    // Nothing ignored is an answer too, not a failure.
    assert_eq!(
        sorted(rules.ignored(&paths(&["src"]), &later()).unwrap()),
        paths(&[])
    );
}

#[test]
fn finds_a_tracked_name_among_those_that_stand_beside_it() {
    let root = tempfile::tempdir().unwrap();
    let top = root.path().canonicalize().unwrap();
    git(&top, &["init", "-q"]);
    fs::write(top.join(".gitignore"), "*\n").unwrap();
    // The whole index, in its order.
    let files = ["a-b", "a.b", "a/b", "a0", "dir/in/file", "z"];
    for file in files {
        write(&top, file);
        git(&top, &["add", "-f", file]);
    }
    let folders = ["a", "a/", "dir", "dir/in", "dir/in/"];
    let others = [
        "0", "a-", "a.", "a/a", "a/c", "a1", "dir/i", "dir/in/f", "gone/", "zz",
    ];

    let rules = Rules::read(&top, &later()).unwrap();
    let asked = [&files[..], &folders, &others].concat();
    assert_eq!(
        rules.ignored(&paths(&asked), &later()).unwrap(),
        paths(&others).into_iter().collect()
    );
}

#[cfg(target_os = "linux")]
#[test]
fn finds_the_folders_that_hold_files_but_not_other_repositories() {
    let root = tempfile::tempdir().unwrap();
    let top = root.path().canonicalize().unwrap();
    git(&top, &["init", "-q"]);
    fs::write(top.join(".gitignore"), "*.log\n").unwrap();
    write(&top, "a/b/tracked");
    git(&top, &["add", "-A"]);
    write(&top, "new/deep/file");
    write(&top, "logs/run.log");
    write(&top, "other/file");
    git(&top.join("other"), &["init", "-q"]);
    // A folder named .git that is no repository does not hide the file.
    write(&top, "broken/file");
    fs::create_dir_all(top.join("broken/.git")).unwrap();

    let rules = Rules::read(&top, &later()).unwrap();
    assert_eq!(
        sorted(rules.with_files(&[], &later()).unwrap()),
        paths(&["", "a", "a/b", "broken", "new", "new/deep"])
    );
    assert_eq!(
        sorted(rules.with_files(&paths(&["new"]), &later()).unwrap()),
        paths(&["", "new", "new/deep"])
    );
}

#[test]
fn a_question_git_cannot_answer_is_an_error() {
    let root = tempfile::tempdir().unwrap();
    let top = root.path().canonicalize().unwrap();
    git(&top, &["init", "-q"]);
    fs::write(top.join(".gitignore"), "target/\n").unwrap();
    std::os::unix::fs::symlink("/", top.join("link")).unwrap();

    let rules = Rules::read(&top, &later()).unwrap();
    let beyond = paths(&["target", "link/below"]);
    assert!(rules.ignored(&beyond, &later()).is_err());
}

#[test]
fn lists_the_outermost_folders_that_are_ignored_as_a_whole() {
    let root = tempfile::tempdir().unwrap();
    let top = root.path().canonicalize().unwrap();
    git(&top, &["init", "-q"]);
    fs::write(top.join(".gitignore"), "target/\n*.log\n").unwrap();
    write(&top, "target/kept/file");
    git(&top, &["add", "-f", ".gitignore", "target/kept/file"]);
    write(&top, "target/debug/deep/out");
    write(&top, "new/deep/target/debug/out");
    // Each file in there is ignored, but the next one may not be.
    write(&top, "logs/run.log");
    // The rules in a folder are not about the folder.
    write(&top, "own/file");
    fs::write(top.join("own/.gitignore"), "*\n").unwrap();
    // What is ignored in another repository is for that one to say.
    write(&top, "other/target/out");
    git(&top.join("other"), &["init", "-q"]);

    let rules = Rules::read(&top, &later()).unwrap();
    let ignored = rules.ignored_folders(&later()).unwrap();
    assert_eq!(
        ignored.into_iter().collect::<Vec<_>>(),
        paths(&["new/deep/target", "target/debug"])
    );
}
