use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};

use futures::executor::block_on;

use super::*;

/// So long that only a thread that hangs is not done by then.
const LONG: Duration = Duration::from_secs(60);

const DAY: u64 = 24 * 60 * 60 * 1000;

/// A folder with a store in it that has written nothing yet.
fn new() -> (tempfile::TempDir, Store) {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::new(folder.path().join(FOLDER)).unwrap();
    (folder, store)
}

fn target(worktree: &str, path: &str) -> Target {
    Target {
        worktree: worktree.into(),
        path: path.to_owned(),
    }
}

/// A draft with this text, made from another one.
fn draft(text: &str) -> Draft {
    let bytes = format!("code-text draft 1\n0 0 {} 4\n{text}base", text.len());
    Draft::from_bytes(bytes.as_bytes()).unwrap()
}

impl Store {
    /// Put this, and wait for what comes of it.
    fn puts(&self, target: &Target, text: Option<&str>) -> Outcome {
        block_on(self.put(target.clone(), text.map(draft))).unwrap()
    }

    /// Whether the draft of this path has this text.
    fn has(&self, target: &Target, text: Option<&str>) -> bool {
        let stored = self.read(target).unwrap();
        stored.map(|stored| stored.to_bytes()) == text.map(|text| draft(text).to_bytes())
    }

    fn draft_of(&self, target: &Target) -> PathBuf {
        self.folder.join(draft_name(target))
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().mode() & 0o777
}

#[test]
fn only_the_person_can_read_what_is_stored() {
    let (_folder, store) = new();
    let file = target("/w", "a");
    store.puts(&file, Some("typed")).result.unwrap();
    let kept = store.keep(&file, Whose::Mine, 0, b"typed").unwrap();
    assert_eq!(mode(&store.folder), 0o700);
    assert_eq!(mode(&store.draft_of(&file)), 0o600);
    assert_eq!(mode(&kept.file), 0o600);
}

#[test]
fn a_draft_comes_back_only_for_its_worktree_and_path() {
    let (folder, store) = new();
    let not_text = Target {
        worktree: OsStr::from_bytes(b"/w\xff\n").into(),
        path: "a".to_owned(),
    };
    let files = [
        target("/w", "a"),
        target("/other", "a"),
        // One after the other these two read the same.
        target("/w/a", "bc"),
        target("/w/ab", "c"),
        not_text,
    ];
    for (n, file) in files.iter().enumerate() {
        store.puts(file, Some(&n.to_string())).result.unwrap();
    }
    drop(store);
    // The app starts again.
    let store = Store::new(folder.path().join(FOLDER)).unwrap();
    for (n, file) in files.iter().enumerate() {
        assert!(store.has(file, Some(&n.to_string())), "{file:?}");
    }
    assert!(store.has(&target("/w", "b"), None));
    let (listed, unreadable) = store.list().unwrap();
    assert_eq!((listed.len(), unreadable.len()), (files.len(), 0));
    assert!(files.iter().all(|file| listed.contains(file)));
}

/// Nobody waits between the puts, nor before the read.
#[test]
fn the_newest_draft_of_a_path_wins() {
    let (_folder, store) = new();
    let (one, other) = (target("/w", "a"), target("/w", "b"));
    for n in 0..200 {
        for file in [&one, &other] {
            drop(store.put(file.clone(), Some(draft(&n.to_string()))));
        }
    }
    assert!(store.has(&one, Some("199")));
    assert!(store.has(&other, Some("199")));
    drop(store.put(one.clone(), Some(draft("more"))));
    drop(store.put(one.clone(), None));
    assert!(store.has(&one, None));
    assert_eq!(store.list().unwrap().0, [other]);
    store.wait(LONG).unwrap();
}

/// Also one from before the app was started.
#[test]
fn a_draft_goes_once_nothing_is_unsaved() {
    let (folder, store) = new();
    let file = target("/w", "a");
    store.puts(&file, Some("typed")).result.unwrap();
    let store = Store::new(folder.path().join(FOLDER)).unwrap();
    store.puts(&file, None).result.unwrap();
    assert!(!store.draft_of(&file).exists());
    // There is none any more.
    store.puts(&file, None).result.unwrap();
}

#[test]
fn a_file_that_cannot_be_read_is_never_lost() {
    let file = target("/w", "a");
    let head = |file: &Target| {
        let (kind, target) = (Kind::Draft, file.clone());
        String::from_utf8(Head { kind, target }.to_bytes()).unwrap()
    };
    let whole = "code-text draft 1\n0 0 5 4\ntypedbase";
    let cases = [
        (String::new(), "Broken"),
        (head(&file), "Broken"),
        (head(&file) + &whole[..whole.len() - 1], "Broken"),
        ("agent-interface code 2\nmore".to_owned(), "Newer"),
        (head(&file) + "code-text draft 2\nmore", "Newer"),
        (head(&target("/w", "b")) + whole, "Other"),
    ];
    for (bytes, why) in cases {
        let (_folder, store) = new();
        let place = store.draft_of(&file);
        ensure_private_dir(&store.folder).unwrap();
        fs::write(&place, &bytes).unwrap();
        let unreadable = store.read(&file).unwrap_err();
        assert_eq!(
            (format!("{:?}", unreadable.why), &unreadable.file),
            (why.to_owned(), &place)
        );

        // Nothing is unsaved: it stays where it is.
        store.puts(&file, None).result.unwrap();
        assert_eq!(fs::read_to_string(&place).unwrap(), bytes);

        let outcome = store.puts(&file, Some("new"));
        outcome.result.unwrap();
        assert_eq!(fs::read_to_string(outcome.aside.unwrap()).unwrap(), bytes);
        assert!(store.has(&file, Some("new")), "{bytes}");
        assert!(store.puts(&file, Some("newer")).aside.is_none());
    }
}

/// The person was told that it could not be read, and where it is.
#[test]
fn a_draft_that_was_not_read_is_kept_also_if_it_reads_well_again() {
    for text in [Some("new"), None] {
        let (_folder, store) = new();
        let file = target("/w", "a");
        store.puts(&file, Some("typed")).result.unwrap();
        let place = store.draft_of(&file);
        let typed = fs::read(&place).unwrap();
        let allow = |mode| fs::set_permissions(&place, fs::Permissions::from_mode(mode)).unwrap();
        allow(0o000);
        let unreadable = store.read(&file).unwrap_err();
        assert!(matches!(unreadable.why, Why::Failed(_)));
        store.not_read(&file);
        allow(0o600);

        let outcome = store.puts(&file, text);
        outcome.result.unwrap();
        assert_eq!(outcome.aside.is_some(), text.is_some());
        let old = outcome.aside.unwrap_or(place);
        assert_eq!(fs::read(&old).unwrap(), typed);
        if text.is_some() {
            // That one was written here, and nobody was told anything else of it.
            assert!(store.puts(&file, Some("newer")).aside.is_none());
            assert!(store.has(&file, Some("newer")));
        }
    }
}

/// The person says so, whatever is in it.
#[test]
fn a_draft_that_is_wanted_gone_is_deleted_also_if_nobody_can_read_it() {
    let (_folder, store) = new();
    let file = target("/w", "a");
    let delete = || block_on(store.delete(file.clone())).unwrap().result;
    store.puts(&file, Some("typed")).result.unwrap();
    fs::write(store.draft_of(&file), "broken").unwrap();
    assert!(store.read(&file).is_err());
    delete().unwrap();
    assert!(!store.draft_of(&file).exists() && store.has(&file, None));

    // The person is told that it failed, and the end of the app is not held up by it.
    fs::create_dir(store.draft_of(&file)).unwrap();
    assert!(delete().is_err());
    store.wait(LONG).unwrap();
}

/// It was only in memory, and is all there is of the text.
#[test]
fn a_deletion_that_fails_leaves_a_draft_that_could_not_be_written() {
    let folder = tempfile::tempdir().unwrap();
    // Below a file nothing can be stored, and nothing deleted.
    let above = folder.path().join("above");
    fs::write(&above, "").unwrap();
    let store = Store::new(above.join(FOLDER)).unwrap();
    let file = target("/w", "a");
    assert!(store.puts(&file, Some("typed")).result.is_err());
    let told = block_on(store.delete(file.clone())).unwrap();
    assert!(told.result.is_err());
    assert!(store.has(&file, Some("typed")));
}

/// What a newer copy of the app writes.
const NEWER: &str = "agent-interface code 2\nmore";

#[test]
fn a_draft_does_not_go_over_what_another_copy_wrote_since_the_last_one() {
    let (_folder, store) = new();
    let file = target("/w", "a");
    store.puts(&file, Some("typed")).result.unwrap();
    fs::write(store.draft_of(&file), NEWER).unwrap();
    let outcome = store.puts(&file, Some("new"));
    outcome.result.unwrap();
    assert_eq!(fs::read_to_string(outcome.aside.unwrap()).unwrap(), NEWER);
    assert!(store.has(&file, Some("new")));
}

#[test]
fn what_another_copy_wrote_since_the_last_draft_is_not_deleted() {
    let (_folder, store) = new();
    let file = target("/w", "a");
    store.puts(&file, Some("typed")).result.unwrap();
    fs::write(store.draft_of(&file), NEWER).unwrap();
    store.puts(&file, None).result.unwrap();
    assert_eq!(fs::read_to_string(store.draft_of(&file)).unwrap(), NEWER);
}

/// Nobody knows a path for it, so only the list can tell of it.
#[test]
fn a_file_that_does_not_tell_its_path_is_listed_as_such() {
    let (_folder, store) = new();
    let (whole, broken) = (target("/w", "a"), target("/w", "b"));
    store.puts(&whole, Some("typed")).result.unwrap();
    fs::write(store.draft_of(&broken), "x").unwrap();
    let (listed, unreadable) = store.list().unwrap();
    assert_eq!(listed, [whole]);
    let files: Vec<_> = unreadable.into_iter().map(|one| one.file).collect();
    assert_eq!(files, [store.draft_of(&broken)]);
}

#[test]
fn nothing_is_read_or_written_through_a_link() {
    let (folder, store) = new();
    let file = target("/w", "a");
    store.puts(&file, Some("typed")).result.unwrap();
    let elsewhere = folder.path().join("elsewhere");
    fs::rename(store.draft_of(&file), &elsewhere).unwrap();
    symlink(&elsewhere, store.draft_of(&file)).unwrap();
    let before = fs::read(&elsewhere).unwrap();
    let store = Store::new(store.folder.clone()).unwrap();
    assert!(store.read(&file).is_err());
    store.puts(&file, Some("new")).result.unwrap();
    assert!(store.has(&file, Some("new")));
    assert_eq!(fs::read(&elsewhere).unwrap(), before);

    // The folder itself.
    let link = folder.path().join("link");
    symlink(&store.folder, &link).unwrap();
    let linked = Store::new(link).unwrap();
    assert!(linked.read(&file).is_err());
    assert!(linked.puts(&file, Some("newer")).result.is_err());
    assert!(store.has(&file, Some("new")));
}

#[test]
fn a_draft_that_could_not_be_written_is_told_until_one_is() {
    let (_folder, store) = new();
    let file = target("/w", "a");
    // A file stands where the folder is to be.
    fs::write(&store.folder, "x").unwrap();
    let error = store.puts(&file, Some("typed")).result.unwrap_err();
    let said = store.wait(LONG).unwrap_err();
    assert_eq!(said.to_string(), error.to_string());
    fs::remove_file(&store.folder).unwrap();
    store.puts(&file, Some("typed")).result.unwrap();
    store.wait(LONG).unwrap();
}

/// It could still be there, and come back after a restart.
#[test]
fn a_draft_that_nobody_could_look_at_does_not_count_as_deleted() {
    let (_folder, store) = new();
    let file = target("/w", "a");
    ensure_private_dir(&store.folder).unwrap();
    fs::create_dir(store.draft_of(&file)).unwrap();
    assert!(store.puts(&file, None).result.is_err());
    assert!(store.wait(LONG).is_err());
    fs::remove_dir(store.draft_of(&file)).unwrap();
    store.puts(&file, None).result.unwrap();
    store.wait(LONG).unwrap();
}

/// A deletion failed, and somebody types in the same file again.
#[test]
fn what_failed_is_put_again_only_where_nothing_newer_is() {
    let (_folder, store) = new();
    let (file, other) = (target("/w", "a"), target("/w", "b"));
    for file in [&file, &other] {
        store.puts(file, Some("old")).result.unwrap();
    }
    store.wait(LONG).unwrap();
    let fail = |state: &mut State, file: &Target| {
        state.failed.push(Failed {
            target: file.clone(),
            draft: None,
            error: io::Error::other("a test"),
        });
    };
    let waiting = |store: &Store| {
        let state = store.queue.lock();
        let paths = state.waiting.iter().map(|put| put.target.path.clone());
        paths.collect::<Vec<_>>()
    };
    let mut state = store.queue.lock();
    // The thread is busy with a newer draft, as far as anybody can tell.
    state.writing = Some(file.clone());
    fail(&mut state, &file);
    drop(state);
    store.retry();
    assert!(waiting(&store).is_empty());

    let mut state = store.queue.lock();
    state.writing = None;
    fail(&mut state, &other);
    // The newer one still waits. The thread sleeps until it is told.
    state.waiting.push_back(Put {
        target: file.clone(),
        draft: Some(draft("newer")),
        is_wanted_gone: false,
        tell: oneshot::channel().0,
    });
    drop(state);
    store.retry();
    store.wait(LONG).unwrap();
    assert!(store.has(&file, Some("newer")));
    assert!(!store.draft_of(&other).exists());
}

/// Put this where a draft is already, while nothing can be written, and read it.
fn fails_and_is_read(text: Option<&str>) {
    let (folder, store) = new();
    let file = target("/w", "a");
    store.puts(&file, Some("old")).result.unwrap();
    let away = folder.path().join("away");
    fs::rename(&store.folder, &away).unwrap();
    fs::write(&store.folder, "x").unwrap();
    assert!(store.puts(&file, text).result.is_err());
    fs::remove_file(&store.folder).unwrap();
    fs::rename(&away, &store.folder).unwrap();
    assert!(store.has(&file, text));

    // From then on the disk is right again.
    store.puts(&file, Some("newest")).result.unwrap();
    assert!(store.has(&file, Some("newest")));
}

#[test]
fn a_draft_that_could_not_be_written_is_read_all_the_same() {
    fails_and_is_read(Some("new"));
}

#[test]
fn a_draft_that_could_not_be_deleted_is_not_read_any_more() {
    fails_and_is_read(None);
}

#[test]
fn each_text_that_is_kept_has_a_file_of_its_own() {
    let (_folder, store) = new();
    let (file, other) = (target("/w", "a"), target("/other", "a"));
    let bytes: &[u8] = b"by an agent\xff\n";
    let keep = |file, whose, at| store.keep(file, whose, at, bytes).unwrap().file;
    let first = keep(&file, Whose::Theirs, DAY);
    // The same once more, at the same time.
    let second = keep(&file, Whose::Theirs, DAY);
    let newest = keep(&file, Whose::StartOfTheirs, 2 * DAY);
    let oldest = keep(&file, Whose::Mine, 0);
    keep(&other, Whose::Mine, 3 * DAY);

    let (kept, unreadable) = store.kept(Some(&file)).unwrap();
    assert!(unreadable.is_empty());
    let files: Vec<_> = kept.iter().map(|kept| &kept.file).collect();
    assert_eq!(files, [&newest, &second, &first, &oldest]);
    let said = kept.iter().map(|kept| (kept.whose, kept.at));
    let expected = [
        (Whose::StartOfTheirs, 2 * DAY),
        (Whose::Theirs, DAY),
        (Whose::Theirs, DAY),
        (Whose::Mine, 0),
    ];
    assert!(said.eq(expected));
    for kept in &kept {
        assert_eq!(kept.target, file);
        assert_eq!(store.text(kept).unwrap(), bytes);
    }
    assert_eq!(store.kept(None).unwrap().0.len(), 5);

    store.forget(&kept[0]).unwrap();
    assert!(!newest.exists() && second.exists());
    // They are no drafts.
    assert!(store.has(&file, None));
    assert!(store.list().unwrap().0.is_empty());
}

/// Its head alone is read for that, so a character can be cut in two there, and at the
/// end of what was kept of a long one.
#[test]
fn only_what_is_no_text_is_said_to_be_none() {
    let (_folder, store) = new();
    let file = target("/w", "a");
    let long = "\u{e9}".repeat(HEAD as usize);
    let (cut, _) = long.as_bytes().split_at(5);
    // One byte further on, or the cut could be between two.
    let moved = "a".to_owned() + &long;
    let cases: [(Whose, &[u8], bool); 7] = [
        (Whose::Theirs, long.as_bytes(), true),
        (Whose::Theirs, moved.as_bytes(), true),
        (Whose::StartOfTheirs, cut, true),
        (Whose::Theirs, cut, false),
        (Whose::Theirs, b"caf\xe9 au lait", false),
        (Whose::Theirs, b"\0\0", false),
        (Whose::Mine, b"", true),
    ];
    for (whose, bytes, is_text) in cases {
        let kept = store.keep(&file, whose, 0, bytes).unwrap();
        assert_eq!(kept.is_text, is_text, "{whose:?}, {} bytes", bytes.len());
        let listed = store.kept(None).unwrap().0;
        assert_eq!(listed, std::slice::from_ref(&kept));
        store.forget(&kept).unwrap();
    }
}

#[test]
fn what_was_kept_for_30_days_goes() {
    let (_folder, store) = new();
    let now = 100 * DAY;
    let keep = |path, at| {
        store
            .keep(&target("/w", path), Whose::Mine, at, b"x")
            .unwrap()
            .file
    };
    let old = [keep("a", now - 30 * DAY), keep("b", 0)];
    // The last one is from before the clock was set back.
    let young = [keep("a", now - 30 * DAY + 1), keep("b", now + DAY)];
    let unreadable = store.folder.join(new_name(&target("/w", "a"), KEPT));
    fs::write(&unreadable, "x").unwrap();
    store
        .puts(&target("/w", "a"), Some("typed"))
        .result
        .unwrap();

    store.forget_old(now).unwrap();
    assert!(!old.iter().any(|file| file.exists()));
    assert!(young.iter().all(|file| file.exists()));
    assert!(unreadable.exists());
    assert!(store.has(&target("/w", "a"), Some("typed")));
}
