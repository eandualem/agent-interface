use std::{fs, os::unix::fs::symlink, path::PathBuf, sync::atomic::Ordering};

use agent_interface_code::{changes::ChangedFile, git::fixtures::git};

use super::*;

/// What is told of a file, in order: `text`, `base`, `no base` or the words.
fn told(worktree: &Path, path: &str, base: &Base) -> Vec<String> {
    let mut told = Vec::new();
    read(
        worktree,
        path,
        base,
        &Held::default(),
        &Arc::default(),
        |answer| {
            told.push(match answer {
                Answer::Text(read) => {
                    let text = read.text();
                    format!("text {:?}", text.slice(0..text.end()))
                }
                Answer::Base(Some(text)) => format!("base {:?}", text.slice(0..text.end())),
                Answer::Base(None) => "no base".to_owned(),
                Answer::Words(words, _) => words,
                Answer::Stored(_) => unreachable!("the store is asked elsewhere"),
            });
        },
    );
    told
}

/// The text and the base that are read while others are shown.
fn read_again(top: &Path, base: &Base, held: &Held) -> (Text, Text) {
    let (mut text, mut before) = (None, None);
    read(
        top,
        "a",
        base,
        held,
        &Arc::default(),
        |answer| match answer {
            Answer::Text(read) => text = Some(read.text().clone()),
            Answer::Base(read) => before = read,
            Answer::Words(words, _) => panic!("{words}"),
            Answer::Stored(_) => unreachable!("the store is asked elsewhere"),
        },
    );
    (text.unwrap(), before.unwrap())
}

#[test]
fn a_text_with_the_same_bytes_keeps_its_version() {
    let (_folder, top) = folder();
    git(&top, &["init", "-q"]);
    let commit = |text: &str| {
        fs::write(top.join("a"), text).unwrap();
        git(&top, &["add", "-A"]);
        git(&top, &["commit", "-qm", "work", "--allow-empty"]);
        Base::At {
            commit: git(&top, &["rev-parse", "HEAD"]),
            path: "a".to_owned(),
        }
    };
    let (first, second) = (commit("one\n"), commit("one\n"));
    fs::write(top.join("a"), "two\n").unwrap();

    let (text, base) = read_again(&top, &first, &Held::default());
    assert_ne!(text.version(), base.version());
    let held = Held {
        texts: vec![text.clone()],
        base: Some((first.clone(), base.clone())),
    };
    for from in [&first, &second] {
        let (again, before) = read_again(&top, from, &held);
        assert_eq!(again.version(), text.version());
        assert_eq!(before.version(), base.version());
    }
    // The change is taken back, and then nothing is known to have changed.
    fs::write(top.join("a"), "one\n").unwrap();
    for from in [&second, &Base::Same] {
        let (again, before) = read_again(&top, from, &held);
        assert_eq!(again.version(), base.version());
        assert_eq!(before.version(), base.version());
    }
}

fn folder() -> (tempfile::TempDir, PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    let top = folder.path().join("worktree");
    fs::create_dir(&top).unwrap();
    let top = top.canonicalize().unwrap();
    (folder, top)
}

#[test]
fn what_cannot_be_shown_is_said_in_words() {
    let (folder, top) = folder();
    for name in ["inner", "module", "filled"] {
        fs::create_dir(top.join(name)).unwrap();
    }
    fs::write(top.join("module/.git"), "gitdir: elsewhere\n").unwrap();
    fs::write(top.join("filled/a"), "x").unwrap();
    fs::write(top.join("image"), b"\x89PNG\0\0").unwrap();
    fs::write(top.join("latin"), b"caf\xe9\n").unwrap();
    fs::write(top.join("empty"), "").unwrap();
    let huge = fs::File::create(top.join("huge")).unwrap();
    huge.set_len(git::BIG as u64 + 1).unwrap();
    fs::write(folder.path().join("secret"), "x").unwrap();
    symlink(folder.path().join("secret"), top.join("file-link")).unwrap();
    symlink(folder.path(), top.join("folder-link")).unwrap();

    for (path, words) in [
        ("inner", "Another repository's folder"),
        ("module", "Another repository's folder"),
        ("filled", "This file is no longer there"),
        ("image/below", "This file is no longer there"),
        ("image", "Not a text file"),
        ("latin", "This file is not UTF-8 text"),
        ("empty", "This file is empty"),
        ("huge", "Too large to show here"),
        ("file-link", "This is a link, which Code does not follow"),
        (
            "folder-link/secret",
            "This is a link, which Code does not follow",
        ),
        ("gone", "This file is no longer there"),
        ("bad-\u{FFFD}", "This file's name cannot be read"),
        ("../secret", "Could not read this file: invalid path"),
    ] {
        assert_eq!(told(&top, path, &Base::Same), [words], "{path}");
    }
    let gone = top.join("gone");
    assert_eq!(
        told(&gone, "a", &Base::Same),
        ["This worktree is no longer there"]
    );
}

/// Somebody who has typed in it is told so, and of all others that they cannot
/// be read.
#[test]
fn only_a_file_that_is_not_there_is_gone() {
    let (_folder, top) = folder();
    fs::create_dir(top.join("inner")).unwrap();
    fs::write(top.join("image"), b"\x89PNG\0\0").unwrap();
    fs::write(top.join("latin"), b"caf\xe9\n").unwrap();
    symlink("image", top.join("link")).unwrap();
    for (path, is_gone) in [
        ("gone", true),
        ("image/below", true),
        ("inner", false),
        ("image", false),
        ("latin", false),
        ("link", false),
    ] {
        let mut said = None;
        let (held, cancel) = (Held::default(), Arc::default());
        read(&top, path, &Base::Same, &held, &cancel, |answer| {
            if let Answer::Words(_, news) = answer {
                said = Some(matches!(news, Err(Unread::Missing)));
            }
        });
        assert_eq!(said, Some(is_gone), "{path}");
    }
}

#[test]
fn the_base_is_the_file_before_it_changed_under_the_name_it_had() {
    let (_folder, top) = folder();
    git(&top, &["init", "-q"]);
    fs::write(top.join("old.rs"), "one\n").unwrap();
    git(&top, &["add", "-A"]);
    git(&top, &["commit", "-qm", "first"]);
    let commit = git(&top, &["rev-parse", "HEAD"]);
    fs::rename(top.join("old.rs"), top.join("new.rs")).unwrap();
    fs::write(top.join("new.rs"), "one\ntwo\n").unwrap();
    fs::write(top.join("emptied.rs"), "").unwrap();

    let text = r#"text "one\ntwo\n""#;
    let at = |path: &str| Base::At {
        commit: commit.clone(),
        path: path.to_owned(),
    };
    assert_eq!(
        told(&top, "new.rs", &at("old.rs")),
        [text, r#"base "one\n""#]
    );
    assert_eq!(told(&top, "new.rs", &at("new.rs")), [text, "no base"]);
    assert_eq!(told(&top, "new.rs", &Base::Empty), [text, r#"base """#]);
    assert_eq!(told(&top, "new.rs", &Base::Pending), [text]);

    // The lines taken out of an emptied file are still to be shown.
    assert_eq!(
        told(&top, "emptied.rs", &at("old.rs")),
        [r#"text """#, r#"base "one\n""#]
    );
    assert_eq!(
        told(&top, "emptied.rs", &Base::Empty),
        ["This file is empty"]
    );
    assert_eq!(told(&top, "emptied.rs", &Base::Pending), [r#"text """#]);
}

#[test]
fn nothing_is_told_once_it_is_no_longer_wanted() {
    let (_folder, top) = folder();
    fs::write(top.join("a"), "x").unwrap();
    let cancel = Arc::new(AtomicBool::new(false));
    let mut told = 0;
    read(&top, "a", &Base::Same, &Held::default(), &cancel, |_| {
        told += 1;
        cancel.store(true, Ordering::Release);
    });
    assert_eq!(told, 1, "the text, and then no base");
    read(&top, "a", &Base::Same, &Held::default(), &cancel, |_| {
        told += 1
    });
    assert_eq!(told, 1);
}

#[test]
fn what_changed_says_where_the_base_comes_from() {
    let file = |path: &str, from: Option<&str>, status| ChangedFile {
        path: path.to_owned(),
        from: from.map(str::to_owned),
        status,
        added: None,
        removed: None,
        binary: false,
    };
    let mut changes = WorktreeChanges {
        base: Some("c0".to_owned()),
        no_common_ancestor: false,
        files: vec![
            file("modified", None, ChangeStatus::Modified),
            file("renamed", Some("before"), ChangeStatus::Renamed),
            file("added", None, ChangeStatus::Added),
            file("untracked", None, ChangeStatus::Untracked),
        ],
        total_added: 0,
        total_removed: 0,
        last_work: 0,
    };
    let at = |path: &str| Base::At {
        commit: "c0".to_owned(),
        path: path.to_owned(),
    };
    for (path, base) in [
        ("modified", at("modified")),
        ("renamed", at("before")),
        ("added", Base::Empty),
        ("untracked", Base::Empty),
        ("other", Base::Same),
    ] {
        assert_eq!(Base::of(path, Some(&changes)), base, "{path}");
    }
    assert_eq!(Base::of("modified", None), Base::Pending);
    // A branch without a commit.
    changes.base = None;
    assert_eq!(Base::of("modified", Some(&changes)), Base::Empty);
}
