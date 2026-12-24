//! What a stream says of one worktree: each word is dropped or noted, by what is
//! known already. The system holds back its next words meanwhile, so nothing here
//! asks Git, looks at the disk or waits for either.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    mem,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use super::{above, system::Event, teller::Bell};
use crate::watch::{
    MOST,
    desk::{Desk, Shared, lock},
    records,
};

/// Hears the streams of one worktree. Whoever holds the desk may take what is in
/// here, and never the other way.
pub(super) struct Ear {
    shared: Arc<Shared>,
    bell: Arc<Bell>,
    /// Two of Git's files, with their whole paths.
    index: PathBuf,
    exclude: PathBuf,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The oldest stream that counts. A late word of one before it does not.
    oldest: u64,
    left_out: LeftOut,
    noted: Noted,
}

/// The folders in which nothing counts, relative to the top. They themselves do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct LeftOut {
    /// Ignored, with nothing tracked in them. None lies in another.
    pub(super) ignored: BTreeSet<PathBuf>,
    /// Other repositories. Only whether they stay so is of interest.
    pub(super) others: BTreeSet<PathBuf>,
}

/// What was heard since it was last taken.
#[derive(Default)]
pub(super) struct Noted {
    /// Nothing more is certain to be heard of the worktree.
    pub(super) root: bool,
    lost: bool,
    git: Records,
    paths: BTreeMap<PathBuf, Kinds>,
}

/// Which of Git's own files changed.
#[derive(Clone, Copy, Default)]
struct Records {
    index: bool,
    /// Which files are ignored.
    rules: bool,
    /// One of the others that count, or where Git's folder is.
    others: bool,
}

/// What was said to be at a path. It is both where one took the place of the
/// other.
#[derive(Default)]
struct Kinds {
    file: bool,
    folder: bool,
}

/// What a word is about.
enum Word<'a> {
    Root,
    Lost,
    Git(Records),
    /// A file or folder, relative to the top.
    Path(&'a Path, bool),
}

impl LeftOut {
    /// Whether `path` lies in one of them.
    pub(super) fn holds(&self, path: &Path) -> bool {
        above(path).any(|above| self.ignored.contains(above) || self.others.contains(above))
    }

    /// Leave out `folder`, and with it all below.
    pub(super) fn ignore(&mut self, folder: &Path) {
        if self.ignored.contains(folder) || above(folder).any(|above| self.ignored.contains(above))
        {
            return;
        }
        self.ignored.retain(|other| !other.starts_with(folder));
        self.ignored.insert(folder.to_path_buf());
    }
}

impl Ear {
    pub(super) fn new(shared: Arc<Shared>, bell: Arc<Bell>) -> Self {
        Self {
            index: records::index(&shared.place),
            exclude: records::exclude(&shared.place),
            shared,
            bell,
            state: Mutex::default(),
        }
    }

    /// The stream with this number says `event`.
    pub(super) fn hear(&self, stream: u64, event: Event<'_>) {
        let Some(word) = self.sort(event) else {
            return;
        };
        let counts = {
            let mut state = lock(&self.state);
            stream >= state.oldest && state.note(word)
        };
        if counts {
            self.bell.heard();
        }
    }

    /// No stream before the one with this number counts any more.
    pub(super) fn hear_only(&self, stream: u64) {
        lock(&self.state).oldest = stream;
    }

    /// Whether a root went since this was last taken.
    pub(super) fn has_lost_root(&self) -> bool {
        lock(&self.state).noted.root
    }

    pub(super) fn take(&self) -> Noted {
        mem::take(&mut lock(&self.state).noted)
    }

    pub(super) fn left_out(&self) -> LeftOut {
        lock(&self.state).left_out.clone()
    }

    pub(super) fn leave_out(&self, folders: LeftOut) {
        lock(&self.state).left_out = folders;
    }

    /// What `event` is about, if anything here.
    fn sort<'a>(&self, event: Event<'a>) -> Option<Word<'a>> {
        let (path, folder) = match event {
            Event::Root => return Some(Word::Root),
            Event::Lost => return Some(Word::Lost),
            Event::Changed { path, folder } => (path, folder),
        };
        let place = &self.shared.place;
        // A worktree can lie in Git's own folder. Then no stream begins at it,
        // and that it went is told like that of any folder.
        let is_within_git = place.top.starts_with(&place.common);
        if place.top.starts_with(path) {
            return is_within_git.then_some(Word::Root);
        }
        let is_git = path.starts_with(&place.common) || path.starts_with(&place.git_dir);
        match path.strip_prefix(&place.top) {
            Ok(path) if is_within_git || !is_git => sort_file(path, folder),
            _ if is_git => self.sort_record(path),
            _ => None,
        }
    }

    /// The same for a path in one of Git's folders.
    fn sort_record(&self, path: &Path) -> Option<Word<'static>> {
        // Git writes beside a file and then renames. Only the end of it counts.
        if path.as_os_str().as_bytes().ends_with(b".lock") {
            return None;
        }
        // Of a folder that comes or goes nothing but itself may be told.
        let index = self.index.starts_with(path);
        let rules = self.exclude.starts_with(path);
        let others = path != self.index
            && path != self.exclude
            && self.shared.desk().records.count(path, true);
        (index || rules || others).then_some(Word::Git(Records {
            index,
            rules,
            others,
        }))
    }
}

/// The same for a path in the worktree, relative to its top.
fn sort_file(path: &Path, folder: bool) -> Option<Word<'_>> {
    let mut git = path.iter().skip_while(|name| *name != OsStr::new(".git"));
    if git.next().is_none() {
        return Some(Word::Path(path, folder));
    }
    if git.next().is_some() {
        return None;
    }
    // Another repository begins or ends here. The top's own `.git` says where
    // Git's folder is.
    Some(match path.parent() {
        Some(repository) if !repository.as_os_str().is_empty() => Word::Path(repository, true),
        _ => Word::Git(Records {
            others: true,
            ..Records::default()
        }),
    })
}

impl State {
    /// Says whether it counts.
    fn note(&mut self, word: Word<'_>) -> bool {
        let noted = &mut self.noted;
        match word {
            Word::Root => noted.root = true,
            Word::Lost => noted.lost = true,
            Word::Git(Records {
                index,
                rules,
                others,
            }) => {
                noted.git.index |= index;
                noted.git.rules |= rules;
                noted.git.others |= others;
            }
            Word::Path(path, _) if self.left_out.holds(path) || noted.stands_for(path) => {
                return false;
            }
            Word::Path(path, folder) => {
                noted.git.rules |= path.file_name() == Some(OsStr::new(".gitignore"));
                let kinds = noted.paths.entry(path.to_path_buf()).or_default();
                kinds.folder |= folder;
                kinds.file |= !folder;
                if noted.paths.len() > MOST {
                    noted.paths.clear();
                    noted.lost = true;
                }
            }
        }
        true
    }
}

impl Noted {
    /// Whether a folder was noted that `path` lies in.
    fn stands_for(&self, path: &Path) -> bool {
        above(path).any(|above| self.paths.get(above).is_some_and(|kinds| kinds.folder))
    }

    /// Put it on the desk, where it is told or Git is asked about it.
    pub(super) fn lay_on(self, desk: &mut Desk) {
        if self.lost {
            desk.lost();
            return;
        }
        if self.git.rules {
            desk.rules_changed();
        }
        if self.git.index {
            desk.index_changed();
        }
        if self.git.others {
            desk.records_changed();
        }
        let mut last: Option<PathBuf> = None;
        for (path, kinds) in self.paths {
            // The folder stands also for what was noted before it.
            if last.as_ref().is_some_and(|above| path.starts_with(above)) {
                continue;
            }
            if kinds.folder {
                if !desk.folder(path.clone()) {
                    // To go through all does not say which of them are new.
                    desk.lost();
                    return;
                }
                last = Some(path.clone());
            }
            if kinds.file {
                desk.file(path);
            }
        }
    }
}
