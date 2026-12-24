//! Which of Git's own files say that a commit, a branch, the index, the rules
//! or a submodule have changed, and the folders they stand in.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use crate::{place::Place, repository::stamped_paths};

/// Git's own files that matter to one worktree.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Records {
    /// The files, and the folders whose entries come and go.
    paths: BTreeSet<PathBuf>,
    /// Every folder that holds one of them. Some may not exist yet.
    homes: BTreeSet<PathBuf>,
}

impl Records {
    pub(super) fn of(place: &Place) -> Self {
        let mut paths: BTreeSet<PathBuf> = stamped_paths(&place.common).into_iter().collect();
        paths.insert(index(place));
        paths.insert(exclude(place));
        add_submodules(&mut paths, place.git_dir.join("modules"));
        let mut homes = BTreeSet::from([place.common.clone(), place.git_dir.clone()]);
        for path in &paths {
            let above = path.ancestors().skip(1);
            for home in above.take_while(|home| home.starts_with(&place.common)) {
                if !homes.insert(home.to_path_buf()) {
                    break;
                }
            }
            if path.is_dir() {
                homes.insert(path.clone());
            }
        }
        Self { paths, homes }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn homes(&self) -> impl Iterator<Item = &Path> {
        self.homes.iter().map(PathBuf::as_path)
    }

    /// Whether something that happened to `path` matters. `moved` says that it
    /// was made, deleted or renamed, not only written.
    pub(super) fn count(&self, path: &Path, moved: bool) -> bool {
        self.paths.contains(path)
            || moved
                && (self.homes.contains(path)
                    || path.parent().is_some_and(|home| self.paths.contains(home)))
    }
}

/// Add what a commit or a checkout writes in each submodule whose records are
/// in `folder` or below it.
fn add_submodules(paths: &mut BTreeSet<PathBuf>, folder: PathBuf) {
    if folder.join("HEAD").exists() {
        // Where its branch moves alone, only the log of HEAD is written. Where
        // Git keeps no logs, the other two tell most of it.
        let records = ["HEAD", "index", "logs/HEAD"];
        paths.extend(records.map(|record| folder.join(record)));
        return;
    }
    // The name of a submodule can have slashes. A folder on the way to it
    // counts by itself, so that a new submodule is found.
    for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            add_submodules(paths, entry.path());
        }
    }
    paths.insert(folder);
}

pub(super) fn index(place: &Place) -> PathBuf {
    place.git_dir.join("index")
}

pub(super) fn exclude(place: &Place) -> PathBuf {
    place.common.join("info/exclude")
}
