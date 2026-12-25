//! What Git counts as part of a worktree: the folders that hold its files, and
//! the names its rules leave out.

#[cfg(any(target_os = "macos", test))]
use std::collections::BTreeSet;
use std::{
    cell::OnceCell,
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
#[cfg(target_os = "linux")]
const MOST_NAMED: usize = 256;

/// The rules of one worktree. All names are relative to its top, which itself
/// has the empty name.
pub(super) struct Rules {
    top: PathBuf,
    /// Where the person's own rules are, unless the repository names others.
    config: Vec<(String, String)>,
    /// Listed when first needed, and right until the index changes.
    tracked: OnceCell<Tracked>,
}

impl Rules {
    pub(super) fn read(top: &Path, until: &Until) -> Result<Self, ReadError> {
        let own = git::worktree_config(top, TIMEOUT, until)?.has_excludes_file;
        let global = (!own).then(|| git::global_excludes_file(until)).flatten();
        Ok(Self {
            top: top.to_path_buf(),
            config: git::ls_excludes_config(own, global.as_deref()),
            tracked: OnceCell::new(),
        })
    }

    /// The index changed: other files may be tracked now.
    pub(super) fn forget_tracked(&mut self) {
        self.tracked = OnceCell::new();
    }

    /// Every folder in or below `folders` that holds, at any depth, a file that
    /// is tracked or not ignored, and all folders above them. Such a folder is
    /// never to be left out, whatever else is said about it.
    #[cfg(target_os = "linux")]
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

    /// The outermost folders that are ignored and hold nothing tracked.
    #[cfg(any(target_os = "macos", test))]
    pub(super) fn ignored_folders(&self, until: &Until) -> Result<BTreeSet<PathBuf>, ReadError> {
        let args = [
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "-z",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
        ];
        let listed = self.ask(&args, None, until)?;
        let folders: BTreeSet<PathBuf> = listed
            .split(|&byte| byte == 0)
            .filter_map(|name| name.strip_suffix(b"/"))
            .map(|name| path(name).to_path_buf())
            .collect();
        let named: Vec<PathBuf> = folders.iter().cloned().collect();
        // Git also lists a folder in which each file is ignored by itself. A new
        // one in there may count. But it lists none that holds something tracked,
        // so the names of all tracked files are not needed here.
        let ignored = self.ruled_out(&named, until)?;
        Ok(outermost(
            folders
                .into_iter()
                .filter(|folder| ignored.contains(folder)),
        ))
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
        let mut ignored = self.ruled_out(names, until)?;
        if !ignored.is_empty() {
            let tracked = self.tracked(until)?;
            ignored.retain(|name| !tracked.has(name));
        }
        Ok(ignored)
    }

    /// Those of `names` that the rules ignore, whatever is tracked.
    fn ruled_out(&self, names: &[PathBuf], until: &Until) -> Result<HashSet<PathBuf>, ReadError> {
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
        Ok(answer
            .split(|&byte| byte == 0)
            .filter_map(|name| name.strip_prefix(b"./"))
            .map(|name| path(name).to_path_buf())
            .collect())
    }

    fn tracked(&self, until: &Until) -> Result<&Tracked, ReadError> {
        if let Some(tracked) = self.tracked.get() {
            return Ok(tracked);
        }
        let args = ["-c", "core.fsmonitor=false", "ls-files", "-z", "--cached"];
        let listed = self.ask(&args, None, until)?;
        // Without the room that was left for reading more.
        let tracked = Tracked(listed.into_boxed_slice());
        Ok(self.tracked.get_or_init(|| tracked))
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

/// The names of all tracked files as Git lists them: in the order of their
/// bytes, with a NUL behind each.
struct Tracked(Box<[u8]>);

impl Tracked {
    /// Whether `name` is a tracked file or a folder that holds one.
    fn has(&self, name: &Path) -> bool {
        let name = name.as_os_str().as_bytes();
        let name = name.strip_suffix(b"/").unwrap_or(name);
        // Looked for by itself, as `a.b` stands between `a` and `a/b`.
        let below = [name, b"/"].concat();
        self.first_from(name) == name || self.first_from(&below).starts_with(&below)
    }

    /// The first name that does not stand before `name`. Empty if there is none.
    fn first_from(&self, name: &[u8]) -> &[u8] {
        let (mut from, mut to) = (0, self.0.len());
        while from < to {
            let middle = from + (to - from) / 2;
            let before = self.0[from..middle].iter().rposition(|&byte| byte == 0);
            let start = before.map_or(from, |end| from + end + 1);
            let found = self.at(start);
            if found < name {
                from = start + found.len() + 1;
            } else {
                to = start;
            }
        }
        self.at(from)
    }

    /// The name that begins at `start`.
    fn at(&self, start: usize) -> &[u8] {
        let rest = self.0.get(start..).unwrap_or_default();
        rest.split(|&byte| byte == 0).next().unwrap_or_default()
    }
}

/// Those of `folders`, which come in order, that lie in no other of them.
#[cfg(any(target_os = "macos", test))]
pub(super) fn outermost(folders: impl IntoIterator<Item = PathBuf>) -> BTreeSet<PathBuf> {
    let mut outermost = BTreeSet::new();
    let mut last: Option<PathBuf> = None;
    for folder in folders {
        if !last.as_ref().is_some_and(|above| folder.starts_with(above)) {
            outermost.insert(folder.clone());
            last = Some(folder);
        }
    }
    outermost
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
