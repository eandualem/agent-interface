//! Discover local Git worktrees and repositories by reading `.git` and
//! `commondir` directly, starting zero Git processes and requiring no origin.

use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

/// Bound on `.git` or `commondir` pointer file reads (valid paths fit well
/// within 64 KiB; prevents an unrelated huge regular file named `.git` from
/// being read whole).
const POINTER_LIMIT: u64 = 64 * 1024;

/// A canonical local Git checkout: its working tree root, its own Git
/// directory, and the common Git directory shared by all worktrees of the
/// repository.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Place {
    /// Canonical working tree top-level directory.
    pub top: PathBuf,
    /// Canonical Git directory for this worktree (`.git` or `.git/worktrees/<name>`).
    pub git_dir: PathBuf,
    /// Canonical common Git directory shared across all worktrees of the clone.
    pub common: PathBuf,
}

/// Resolve `folder` to the canonical Git checkout containing it, reading only
/// files (zero Git processes, no origin required).
///
/// Returns `None` if `folder` is not an absolute path, does not exist, lies
/// inside a `.git` directory, or is not inside a Git working tree.
pub fn find(folder: &Path) -> Option<Place> {
    if !folder.is_absolute() {
        return None;
    }
    let meta = fs::metadata(folder).ok()?;
    let start = if meta.is_dir() {
        folder
    } else {
        folder.parent()?
    };
    let canonical_start = fs::canonicalize(start).ok()?;

    let mut current: Option<&Path> = Some(canonical_start.as_path());
    while let Some(dir) = current {
        let dot_git = dir.join(".git");
        if let Ok(dot_meta) = fs::metadata(&dot_git) {
            if dot_meta.is_dir() {
                let Some(git_dir) = fs::canonicalize(&dot_git).ok() else {
                    current = dir.parent();
                    continue;
                };
                if let Some(common) = resolve_common(&git_dir)
                    && is_valid_git_dir(&git_dir, &common)
                {
                    // A folder inside `.git` itself is not inside the working tree.
                    if canonical_start == git_dir || canonical_start.starts_with(&git_dir) {
                        return None;
                    }
                    let top = fs::canonicalize(dir).ok()?;
                    return Some(Place {
                        top,
                        git_dir,
                        common,
                    });
                }
                // An invalid `.git` directory does not stop Git from walking up
                // to an enclosing repository.
                current = dir.parent();
                continue;
            } else if dot_meta.is_file() {
                let git_dir = parse_gitdir_file(dir, &dot_git)?;
                let common = resolve_common(&git_dir)?;
                if !is_valid_git_dir(&git_dir, &common) {
                    return None;
                }
                if canonical_start == git_dir || canonical_start.starts_with(&git_dir) {
                    return None;
                }
                let top = fs::canonicalize(dir).ok()?;
                return Some(Place {
                    top,
                    git_dir,
                    common,
                });
            } else {
                return None;
            }
        }
        current = dir.parent();
    }
    None
}

fn is_valid_git_dir(git_dir: &Path, common: &Path) -> bool {
    git_dir.is_dir()
        && git_dir.join("HEAD").exists()
        && common.join("objects").is_dir()
        && common.join("refs").is_dir()
}

/// Resolve all `folders` into unique repositories (one [`Place`] per canonical
/// `common` directory, preserving first-seen order, with no folder cap).
pub fn discover_repositories(folders: &[PathBuf]) -> Vec<Place> {
    let mut seen_folders = HashSet::new();
    let mut seen_common = HashSet::new();
    let mut out = Vec::new();
    for folder in folders {
        if !seen_folders.insert(folder) {
            continue;
        }
        if let Some(place) = find(folder)
            && seen_common.insert(place.common.clone())
        {
            out.push(place);
        }
    }
    out
}

/// Resolve all `folders` into unique worktrees (one [`Place`] per canonical
/// `(common, top)` pair, preserving first-seen order, with no folder cap).
pub fn discover_worktrees(folders: &[PathBuf]) -> Vec<Place> {
    let mut seen_folders = HashSet::new();
    let mut seen_worktrees = HashSet::new();
    let mut out = Vec::new();
    for folder in folders {
        if !seen_folders.insert(folder) {
            continue;
        }
        if let Some(place) = find(folder)
            && seen_worktrees.insert((place.common.clone(), place.top.clone()))
        {
            out.push(place);
        }
    }
    out
}

fn read_pointer_line(path: &Path) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(POINTER_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > POINTER_LIMIT {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    Some(text.trim_end_matches(['\r', '\n']).to_owned())
}

fn parse_gitdir_file(dir: &Path, dot_git: &Path) -> Option<PathBuf> {
    let line = read_pointer_line(dot_git)?;
    let raw = line.strip_prefix("gitdir: ")?;
    if raw.is_empty() {
        return None;
    }
    let target = Path::new(raw);
    let resolved = if target.is_absolute() {
        target.to_path_buf()
    } else {
        dir.join(target)
    };
    fs::canonicalize(resolved).ok()
}

fn resolve_common(git_dir: &Path) -> Option<PathBuf> {
    let commondir = git_dir.join("commondir");
    if commondir.is_file() {
        let raw = read_pointer_line(&commondir)?;
        if raw.is_empty() {
            return None;
        }
        let target = Path::new(&raw);
        let resolved = if target.is_absolute() {
            target.to_path_buf()
        } else {
            git_dir.join(target)
        };
        let canonical = fs::canonicalize(resolved).ok()?;
        return canonical.is_dir().then_some(canonical);
    }
    Some(git_dir.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git;
    use crate::git::fixtures::git as run_git;

    #[test]
    fn finds_main_repo_subdirectories_symlinks_and_worktrees_with_zero_git_processes() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let main = root.join("main-repo");
        let sub = main.join("src/nested");
        fs::create_dir_all(&sub).unwrap();
        run_git(&main, &["init", "-q"]);
        fs::write(main.join("a.txt"), "hello\n").unwrap();
        run_git(&main, &["add", "-A"]);
        run_git(&main, &["commit", "-qm", "init"]);

        // Linked worktree (no origin configured anywhere).
        let wt = root.join("wt-feature");
        run_git(
            &main,
            &["worktree", "add", "-q", "-b", "feat", wt.to_str().unwrap()],
        );
        let wt_sub = wt.join("deep/dir");
        fs::create_dir_all(&wt_sub).unwrap();

        // Symlink pointing at the repo and another at the worktree subdirectory.
        let link_main = root.join("link-main");
        let link_wt_sub = root.join("link-wt-sub");
        std::os::unix::fs::symlink(&main, &link_main).unwrap();
        std::os::unix::fs::symlink(&wt_sub, &link_wt_sub).unwrap();

        let plain = root.join("not-a-repo");
        fs::create_dir(&plain).unwrap();

        let before = git::spawned_count();

        let p_main = find(&main).expect("main repo found");
        let p_sub = find(&sub).expect("subdir found");
        let p_link = find(&link_main).expect("symlink to main found");
        let p_wt = find(&wt).expect("worktree found");
        let p_wt_link = find(&link_wt_sub).expect("symlink to wt subdir found");

        // Zero Git processes started during discovery.
        assert_eq!(git::spawned_count(), before);

        // Canonical absolute paths everywhere.
        assert_eq!(p_main.top, main);
        assert_eq!(p_main.common, main.join(".git"));
        assert_eq!(p_main.git_dir, main.join(".git"));
        assert_eq!(p_sub, p_main);
        assert_eq!(p_link, p_main);

        // Worktree shares canonical common with main, has its own canonical top and git_dir.
        assert_eq!(p_wt.top, wt);
        assert_eq!(p_wt.common, p_main.common);
        assert_ne!(p_wt.git_dir, p_main.git_dir);
        assert_eq!(p_wt_link, p_wt);

        // Inside .git, non-repo, missing, and relative paths return None.
        assert_eq!(find(&main.join(".git")), None);
        assert_eq!(find(&main.join(".git/objects")), None);
        assert_eq!(find(&plain), None);
        assert_eq!(find(&root.join("missing")), None);
        assert_eq!(find(Path::new("relative/path")), None);

        // Grouping deduplicates repositories by common, while discover_worktrees keeps both.
        let repos = discover_repositories(&[plain, link_wt_sub, link_main, sub]);
        assert_eq!(repos.len(), 1);
        assert_eq!(repos[0].common, p_main.common);

        let wts = discover_worktrees(&[wt_sub, main.clone(), wt.clone()]);
        assert_eq!(wts.len(), 2);
        assert_eq!(wts[0].top, wt);
        assert_eq!(wts[1].top, main);
    }

    #[test]
    fn handles_relative_gitdir_and_more_than_64_repositories_without_cap() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();

        // Relative gitdir pointer with trailing spaces in the directory name.
        let bare = root.join("store.git ");
        fs::create_dir_all(bare.join("objects")).unwrap();
        fs::create_dir_all(bare.join("refs")).unwrap();
        fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        let wt_git = bare.join("worktrees/rel ");
        fs::create_dir_all(&wt_git).unwrap();
        fs::write(wt_git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(wt_git.join("commondir"), "../..\n").unwrap();
        let wt_dir = root.join("rel-wt");
        fs::create_dir(&wt_dir).unwrap();
        fs::write(
            wt_dir.join(".git"),
            "gitdir: ../store.git /worktrees/rel \n",
        )
        .unwrap();

        let place = find(&wt_dir).expect("relative gitdir with trailing spaces resolved");
        assert_eq!(place.top, wt_dir);
        assert_eq!(place.git_dir, wt_git);
        assert_eq!(place.common, bare);

        // A fake .git directory lacking objects/refs is skipped so discovery
        // continues up to an enclosing real repository.
        let outer = root.join("outer");
        let inner = outer.join("inner");
        fs::create_dir_all(outer.join(".git/objects")).unwrap();
        fs::create_dir_all(outer.join(".git/refs")).unwrap();
        fs::write(outer.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::create_dir_all(inner.join(".git")).unwrap();
        fs::write(inner.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let from_inner = find(&inner).expect("walks past bogus .git dir to outer repo");
        assert_eq!(from_inner.top, outer);
        // Empty leftover .git directory inside an outer repo also walks up.
        let empty_dot_git = outer.join("leftover");
        fs::create_dir_all(empty_dot_git.join(".git")).unwrap();
        assert_eq!(find(&empty_dot_git).unwrap().top, outer);
        // Standalone bogus .git dir with only HEAD is rejected.
        let bogus = root.join("bogus");
        fs::create_dir_all(bogus.join(".git")).unwrap();
        fs::write(bogus.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(find(&bogus), None);

        // 80 distinct repositories (exceeding code_figures' old cap of 64) all discovered.
        let mut folders = Vec::with_capacity(80);
        for i in 0..80 {
            let dir = root.join(format!("repo-{i:03}"));
            fs::create_dir_all(dir.join(".git/objects")).unwrap();
            fs::create_dir_all(dir.join(".git/refs")).unwrap();
            fs::write(dir.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
            folders.push(dir);
        }
        let before = git::spawned_count();
        let repos = discover_repositories(&folders);
        assert_eq!(git::spawned_count(), before);
        assert_eq!(repos.len(), 80);
    }
}
