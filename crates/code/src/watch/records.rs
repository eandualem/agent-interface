//! Which of Git's own files say that a commit, a branch, the index or the
//! rules have changed, and the folders they stand in.

use std::{
    collections::BTreeSet,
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

pub(super) fn index(place: &Place) -> PathBuf {
    place.git_dir.join("index")
}

pub(super) fn exclude(place: &Place) -> PathBuf {
    place.common.join("info/exclude")
}
