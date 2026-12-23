//! What Git counts as part of a worktree: the folders that hold its files, and
//! the names its rules leave out.

use std::{
    collections::HashSet,
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use crate::{
    Until,
    git::{self, ReadError, RunOptions},
    tree::TIMEOUT,
};

#[cfg(test)]
mod tests;

/// The most folders named on one command line. For more, Git is asked about
/// the whole worktree.
const MOST_NAMED: usize = 256;

/// The rules of one worktree. All names are relative to its top, which itself
/// has the empty name.
pub(super) struct Rules {
    top: PathBuf,
    /// Where the person's own rules are, unless the repository names others.
    config: Vec<(String, String)>,
}

impl Rules {
    pub(super) fn read(top: &Path, until: &Until) -> Result<Self, ReadError> {
        let own = git::worktree_config(top, TIMEOUT, until)?.has_excludes_file;
        let global = (!own).then(|| git::global_excludes_file(until)).flatten();
        Ok(Self {
            top: top.to_path_buf(),
            config: git::ls_excludes_config(own, global.as_deref()),
        })
    }

    /// Every folder in or below `folders` that holds, at any depth, a file that
    /// is tracked or not ignored, and all folders above them. Such a folder is
    /// never to be left out, whatever else is said about it.
    pub(super) fn with_files(
        &self,
        folders: &[PathBuf],
        until: &Until,
    ) -> Result<HashSet<PathBuf>, ReadError> {
        let mut args = vec![
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
        ];
        let named: Option<Vec<&str>> = folders
            .iter()
            .map(|folder| folder.to_str().filter(|name| !name.is_empty()))
            .collect();
        args.extend(
            named
                .filter(|named| named.len() <= MOST_NAMED)
                .unwrap_or_default(),
        );
        let listed = self.ask(&args, None, until)?;
        let mut with_files = HashSet::new();
        each_folder(&listed, |folder| with_files.insert(folder.to_path_buf()));
        Ok(with_files)
    }

    /// The folders that hold a tracked file which the rules would ignore, and
    /// all folders above them.
    pub(super) fn tracked_though_ignored(
        &self,
        until: &Until,
    ) -> Result<HashSet<PathBuf>, ReadError> {
        let args = [
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "-z",
            "--cached",
            "--ignored",
            "--exclude-standard",
        ];
        let listed = self.ask(&args, None, until)?;
        let mut folders = HashSet::new();
        each_folder(&listed, |folder| folders.insert(folder.to_path_buf()));
        Ok(folders)
    }

    /// Those of `names`, files or folders, that Git ignores. A folder in which
    /// something is tracked is not ignored, though most of it may be.
    pub(super) fn ignored(
        &self,
        names: &[PathBuf],
        until: &Until,
    ) -> Result<HashSet<PathBuf>, ReadError> {
        if names.is_empty() {
            return Ok(HashSet::new());
        }
        // `./` keeps Git from reading a name that begins with `:` as more than
        // a name. check-ignore refuses the flag that every command here gets.
        let mut input = Vec::new();
        for name in names {
            input.extend_from_slice(b"./");
            input.extend_from_slice(name.as_os_str().as_bytes());
            input.push(0);
        }
        // With the index, Git would compare each name with every tracked file.
        let args = [
            "--no-literal-pathspecs",
            "check-ignore",
            "--no-index",
            "-z",
            "--stdin",
        ];
        let answer = self.ask(&args, Some(input), until)?;
        let mut ignored: HashSet<PathBuf> = answer
            .split(|&byte| byte == 0)
            .filter_map(|name| name.strip_prefix(b"./"))
            .map(|name| path(name).to_path_buf())
            .collect();
        if !ignored.is_empty() {
            let args = ["-c", "core.fsmonitor=false", "ls-files", "-z", "--cached"];
            let tracked = self.ask(&args, None, until)?;
            for name in tracked.split(|&byte| byte == 0) {
                ignored.remove(path(name));
            }
            let mut seen = HashSet::new();
            each_folder(&tracked, |folder| {
                ignored.remove(folder);
                seen.insert(folder.to_path_buf())
            });
        }
        Ok(ignored)
    }

    fn ask(
        &self,
        args: &[&str],
        input: Option<Vec<u8>>,
        until: &Until,
    ) -> Result<Vec<u8>, ReadError> {
        let asks_rules = input.is_some();
        let options = RunOptions {
            limit: None,
            timeout: TIMEOUT,
            work_tree: Some(&self.top),
            config: &self.config,
        };
        let answer = match input {
            Some(input) => git::run_status_with_input(&self.top, args, input, &options, until),
            None => git::run_status(&self.top, args, &options, until),
        }?;
        // check-ignore ends with 1 when none of the names is ignored.
        match answer.status {
            Some(0) => Ok(answer.stdout),
            Some(1) if asks_rules => Ok(answer.stdout),
            _ => Err(ReadError::Unchanged),
        }
    }
}

fn path(name: &[u8]) -> &Path {
    Path::new(OsStr::from_bytes(name))
}

/// Hand `new` each folder of the files in `listed`, the deepest first, until it
/// says that it had one before.
fn each_folder(listed: &[u8], mut new: impl FnMut(&Path) -> bool) {
    let mut last = None;
    for name in listed
        .split(|&byte| byte == 0)
        // Another repository, listed as a folder, is not a file of this one.
        .filter(|name| !name.is_empty() && !name.ends_with(b"/"))
    {
        let folder = path(name).parent();
        if folder == last {
            continue;
        }
        last = folder;
        for folder in folder.into_iter().flat_map(Path::ancestors) {
            if !new(folder) {
                break;
            }
        }
    }
}
