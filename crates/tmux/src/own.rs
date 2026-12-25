//! The tmux the app brings along, for a computer that has none it can use, and
//! the choice between it and the person's own.
//!
//! [`bring`] puts the file in its place; choosing only looks. So no pane
//! waits while the file is written, and a tmux of the person's own that is new
//! enough is always the one used.

use std::{
    collections::{BTreeMap, HashSet},
    ffi::OsStr,
    fs::{self, File, Metadata, OpenOptions, Permissions},
    io::{self, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Output,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use crate::preflight;

/// How long a tmux may take to say its version. The first start of a file can
/// take long on a Mac, where the system checks it.
const ANSWER: Duration = Duration::from_secs(15);
/// How long one that is of no use is passed over before it is asked again.
const REST: Duration = Duration::from_secs(30);

/// Why the app's tmux is not in its place. What was there is as it was.
#[derive(Debug, thiserror::Error)]
pub enum Failure {
    /// The folder, or one above it, cannot be written.
    #[error("its folder cannot be written: {0}")]
    NotWritable(io::Error),
    /// No space is left, or none that this user may take.
    #[error("the disk is full: {0}")]
    DiskFull(io::Error),
    /// A folder has the file's name.
    #[error("a folder stands in its place")]
    FolderInPlace,
    /// The file does not run on this computer, and how that showed.
    #[error("it does not run here: {0}")]
    DoesNotRun(String),
    /// Anything else, in the system's words.
    #[error("{0}")]
    Other(io::Error),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                Self::NotWritable(error)
            }
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => Self::DiskFull(error),
            _ => Self::Other(error),
        }
    }
}

/// Where the app's tmux lies; Agent Interface Core looks there too. `None`
/// without a home directory.
pub fn place() -> Option<PathBuf> {
    home().map(|home| home.join(".local/lib/agent-interface-tools/tmux"))
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
}

/// Put `carried`, the tmux in the app's own package, in its [`place`], unless
/// the person has a usable one or it is there already. Returns the version it
/// put there. A package without a tmux brings none. Call on a worker.
///
/// A tmux of another version that lies there is kept beside the new one as
/// `tmux-VERSION`: a running server only talks to a client close to its own
/// version.
pub fn bring(carried: &Path) -> Result<Option<String>, Failure> {
    Places::here(&std::env::var_os("PATH").unwrap_or_default()).bring(carried)
}

/// The tmux to use: the first of `path`, the usual places and the app's own
/// that is new enough. If none is, the first found, whose user says what is
/// wrong with it. May ask for a version, so call on a worker, never under a lock.
pub(crate) fn choose(path: &OsStr) -> io::Result<PathBuf> {
    Places::here(path).choose()
}

/// A tmux that is new enough: the file, and the version it says.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Tmux {
    pub path: PathBuf,
    pub file: FileState,
    pub version: String,
}

impl Tmux {
    /// Whether this very file is still in its place.
    pub(crate) fn is_there(&self) -> bool {
        self.path
            .metadata()
            .is_ok_and(|file| state(&file) == self.file)
    }
}

pub(crate) struct Places<'a> {
    path: &'a OsStr,
    fixed: Vec<PathBuf>,
    own: Option<PathBuf>,
    answer: Duration,
    rest: Duration,
}

impl<'a> Places<'a> {
    pub(crate) fn here(path: &'a OsStr) -> Self {
        // An app started from the Finder has a short PATH, without Homebrew,
        // MacPorts or Nix. Agent Interface Core has the login shell's, so its
        // server may run on a tmux from there.
        let mut fixed: Vec<PathBuf> = Vec::new();
        if cfg!(target_os = "macos") {
            fixed.extend(
                [
                    "/opt/homebrew/bin/tmux",
                    "/usr/local/bin/tmux",
                    "/opt/local/bin/tmux",
                ]
                .map(PathBuf::from),
            );
            fixed.extend(home().map(|home| home.join(".nix-profile/bin/tmux")));
            fixed.extend(std::env::var_os("USER").map(|user| {
                Path::new("/etc/profiles/per-user")
                    .join(user)
                    .join("bin/tmux")
            }));
            fixed.push("/run/current-system/sw/bin/tmux".into());
        }
        Self {
            path,
            fixed,
            own: place(),
            answer: ANSWER,
            rest: REST,
        }
    }

    /// The person's own, each file once. The app's is not theirs, even where a
    /// link on PATH leads to it.
    fn theirs(&self) -> Vec<PathBuf> {
        let mut seen: HashSet<_> = self
            .ours()
            .map(|(_, file)| identity(&file))
            .into_iter()
            .collect();
        std::env::split_paths(self.path)
            .map(|folder| folder.join("tmux"))
            .chain(self.fixed.iter().cloned())
            .filter(|tmux| {
                tmux.metadata()
                    .is_ok_and(|file| executable(&file) && seen.insert(identity(&file)))
            })
            .collect()
    }

    /// The app's, if it is there. A link in its place is not: the app writes a
    /// file, and Agent Interface Core passes over a link too.
    fn ours(&self) -> Option<(&Path, Metadata)> {
        let own = self.own.as_deref()?;
        let file = own.symlink_metadata().ok().filter(executable)?;
        Some((own, file))
    }

    /// Whether the app, or Agent Interface Core, has ever put a tmux here.
    pub(crate) fn brought(&self) -> bool {
        self.folder().is_some_and(Path::is_dir)
    }

    fn folder(&self) -> Option<&Path> {
        self.own.as_deref()?.parent()
    }

    /// Every tmux here that is new enough: the person's own, the app's, and
    /// those kept from before an update.
    pub(crate) fn all(&self) -> Vec<Tmux> {
        let kept = self
            .folder()
            .and_then(|folder| fs::read_dir(folder).ok())
            .into_iter()
            .flatten()
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| {
                let name = path.file_name().unwrap_or_default().as_encoded_bytes();
                name.starts_with(b"tmux-")
                    && path.symlink_metadata().is_ok_and(|file| executable(&file))
            });
        let mut found = self.theirs();
        found.extend(self.ours().map(|(own, _)| own.to_owned()));
        found.extend(kept);
        found.iter().filter_map(|tmux| self.asked(tmux)).collect()
    }

    pub(crate) fn choose(&self) -> io::Result<PathBuf> {
        let mut found = self.theirs();
        // The person's only one gets no question: its user checks its version.
        // The app's does, as its first start since the computer's can take
        // longer than its user waits.
        let ask = found.len() != 1 || self.ours().is_some();
        found.extend(self.ours().map(|(own, _)| own.to_owned()));
        let usable = ask
            .then(|| found.iter().position(|tmux| self.usable(tmux)))
            .flatten();
        found.into_iter().nth(usable.unwrap_or(0)).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "tmux is not installed or is not on PATH",
            )
        })
    }

    fn usable(&self, tmux: &Path) -> bool {
        self.asked(tmux).is_some()
    }

    /// This tmux, if it is new enough. A yes holds for as long as the file is
    /// the same. A no is asked again after a while: a version manager's shim
    /// stays the same file while the tmux behind it changes.
    pub(crate) fn asked(&self, tmux: &Path) -> Option<Tmux> {
        /// The version it said, or when it last said none that is new enough.
        type Answer = (FileState, Result<String, Instant>);
        static ASKED: Mutex<BTreeMap<PathBuf, Answer>> = Mutex::new(BTreeMap::new());
        let asked = || ASKED.lock().unwrap_or_else(PoisonError::into_inner);
        let file = state(&tmux.metadata().ok()?);
        let is = |version: &String| Tmux {
            path: tmux.to_owned(),
            file,
            version: version.clone(),
        };
        match asked().get(tmux) {
            Some((then, Ok(version))) if *then == file => return Some(is(version)),
            Some((then, Err(refused))) if *then == file && refused.elapsed() < self.rest => {
                return None;
            }
            _ => {}
        }
        let said = ask(tmux, self.answer).ok().and_then(|output| {
            let (version, new_enough) = version(&output)?;
            new_enough.then(|| version.to_owned())
        });
        let answer = said.ok_or_else(Instant::now);
        let usable = answer.as_ref().ok().map(is);
        asked().insert(tmux.to_owned(), (file, answer));
        usable
    }

    fn bring(&self, carried: &Path) -> Result<Option<String>, Failure> {
        if !carried.is_file() || self.theirs().iter().any(|tmux| self.usable(tmux)) {
            return Ok(None);
        }
        let own = self.own.as_deref().ok_or_else(|| {
            Failure::Other(io::Error::new(
                io::ErrorKind::NotFound,
                "there is no home directory",
            ))
        })?;
        let bytes = fs::read(carried).map_err(Failure::Other)?;
        let folder = own.parent().expect("the file is in a folder");
        fs::create_dir_all(folder)?;
        // Another window or copy of the app may be at the same.
        let _held = Held::lock(folder)?;
        if own.symlink_metadata().is_ok_and(|there| there.is_dir()) {
            return Err(Failure::FolderInPlace);
        }
        if self.ours().is_some() && fs::read(own).is_ok_and(|there| there == bytes) {
            return Ok(None);
        }

        let new = Unfinished::write(folder.join(".tmux.new"), &bytes)?;
        let output = ask(&new.0, self.answer).map_err(|error| match error.kind() {
            io::ErrorKind::TimedOut => Failure::DoesNotRun("it gave no answer".into()),
            _ if never_runs(&error) => Failure::DoesNotRun(error.to_string()),
            _ => Failure::Other(error),
        })?;
        let Some((brought, true)) = version(&output) else {
            return Err(Failure::DoesNotRun(said(&output)));
        };

        if own.symlink_metadata().is_ok_and(|there| there.is_file()) {
            match ask(own, self.answer) {
                Ok(output) => {
                    if let Some((old, _)) = version(&output)
                        && old != brought
                    {
                        keep(own, &folder.join(format!("tmux-{old}")))?;
                    }
                }
                Err(error) if never_runs(&error) => {}
                // It may be the only one a running server talks to, and nobody
                // knows its version. The app's next start tries again.
                Err(error) => {
                    return Err(Failure::Other(io::Error::new(
                        error.kind(),
                        format!("the one in its place gave no answer: {error}"),
                    )));
                }
            }
        }
        // Never written into: a running tmux keeps the file it was started from.
        fs::rename(&new.0, own)?;
        Ok(Some(brought.to_owned()))
    }
}

/// Which file it is, and when it was last written.
pub(crate) type FileState = ((u64, u64), i64, i64);

pub(crate) fn state(file: &Metadata) -> FileState {
    (identity(file), file.mtime(), file.mtime_nsec())
}

fn identity(file: &Metadata) -> (u64, u64) {
    (file.dev(), file.ino())
}

fn executable(file: &Metadata) -> bool {
    file.is_file() && file.permissions().mode() & 0o111 != 0
}

/// Orders versions by age: major, minor, and what follows them, as in 3.8a.
pub(crate) fn newness(version: &str) -> (u32, u32, &str) {
    let version = version.strip_prefix("next-").unwrap_or(version);
    let (major, rest) = version.split_once('.').unwrap_or((version, ""));
    let end = rest
        .find(|ch: char| !ch.is_ascii_digit())
        .unwrap_or(rest.len());
    let number = |text: &str| text.parse().unwrap_or(0);
    (number(major), number(&rest[..end]), &rest[end..])
}

/// Run `tmux -V`.
fn ask(tmux: &Path, limit: Duration) -> io::Result<Output> {
    // A file written a moment ago is "busy" while a process that another
    // thread is starting still has a copy of its descriptor.
    let busy = Instant::now() + Duration::from_secs(1);
    loop {
        match preflight::ask_version(tmux, limit) {
            Err(error)
                if error.kind() == io::ErrorKind::ExecutableFileBusy && Instant::now() < busy =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            answer => return answer,
        }
    }
}

/// The version it said, without "tmux ", and whether that is new enough.
fn version(output: &Output) -> Option<(&str, bool)> {
    let report = preflight::report(output)?;
    Some((report.strip_prefix("tmux ")?, preflight::supported(report)?))
}

/// How a tmux ended that said no usable version, for a person to read.
fn said(output: &Output) -> String {
    let words = [&output.stderr, &output.stdout]
        .map(|bytes| String::from_utf8_lossy(bytes).trim().to_owned())
        .into_iter()
        .find(|words| !words.is_empty());
    match words {
        Some(words) => format!("{}: {words}", output.status),
        None => output.status.to_string(),
    }
}

/// Whether the system refuses this very file, rather than any start right now.
fn never_runs(error: &io::Error) -> bool {
    /// "Bad CPU type in executable": an Intel tmux, moved to a Mac without Rosetta.
    #[cfg(target_os = "macos")]
    const REFUSED: &[i32] = &[libc::ENOEXEC, libc::EBADARCH];
    #[cfg(not(target_os = "macos"))]
    const REFUSED: &[i32] = &[libc::ENOEXEC];
    matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::NotFound
    ) || error
        .raw_os_error()
        .is_some_and(|code| REFUSED.contains(&code))
}

/// Keep the tmux in place under its version's name. One kept before stays.
fn keep(own: &Path, kept: &Path) -> io::Result<()> {
    match fs::hard_link(own, kept) {
        // Not every filesystem has hard links.
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
            let copy = Unfinished::write(kept.with_file_name(".tmux.kept"), &fs::read(own)?)?;
            fs::rename(&copy.0, kept)
        }
        _ => Ok(()),
    }
}

/// A program under a name of its own, removed unless it was renamed.
struct Unfinished(PathBuf);

impl Unfinished {
    /// Written byte by byte: a copy by the system would take along the mark
    /// macOS puts on what was downloaded.
    fn write(path: PathBuf, bytes: &[u8]) -> io::Result<Self> {
        match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let new = Self(path);
        file.write_all(bytes)?;
        file.set_permissions(Permissions::from_mode(0o755))?;
        file.sync_all()?;
        Ok(new)
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// The folder's lock, released when this is dropped on every return. Closing
/// the folder alone leaves the lock held while a process another thread is
/// starting still has a copy of it.
struct Held(File);

impl Held {
    fn lock(folder: &Path) -> io::Result<Self> {
        let folder = File::open(folder)?;
        folder.lock()?;
        Ok(Self(folder))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[cfg(test)]
pub(crate) mod tests;
