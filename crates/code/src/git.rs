//! Read-only Git commands, each with a deadline and an output bound, and the
//! two reads a pointer needs: a diff of two commits and a file at a commit.
//! Nothing here writes to a checkout, runs a configured program or fetches.

use std::{
    fs,
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, PermissionsExt, symlink},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use crate::Until;

/// The most output one Git command may write for code figures.
pub const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
/// The longest one Git command may run by default.
pub const TIMEOUT: Duration = Duration::from_secs(3);
/// The `core.bigFileThreshold` every read sets: Git compares two regular
/// files over it by size alone, but reads any other changed blob whole.
pub const BIG: usize = 16 * 1024 * 1024;

static SPAWNED: AtomicU64 = AtomicU64::new(0);

/// Number of `git` processes spawned through this module in the current process.
pub fn spawned_count() -> u64 {
    SPAWNED.load(Ordering::Relaxed)
}

/// Options for running a read-only Git command.
#[derive(Clone, Debug)]
pub struct RunOptions<'a> {
    /// Maximum bytes read from stdout (`None` for unbounded listings, still
    /// bounded by `timeout` and `until`).
    pub limit: Option<usize>,
    /// Maximum time this single command may run (also capped by `until`).
    pub timeout: Duration,
    /// Explicit `GIT_WORK_TREE` for commands that read the working tree.
    /// Never sets `GIT_DIR` so Git retains its ownership check.
    pub work_tree: Option<&'a Path>,
    /// Extra Git configuration key/value pairs passed via `GIT_CONFIG_COUNT`.
    pub config: &'a [(String, String)],
}

impl Default for RunOptions<'_> {
    fn default() -> Self {
        Self {
            limit: Some(OUTPUT_LIMIT),
            timeout: TIMEOUT,
            work_tree: None,
            config: &[],
        }
    }
}

/// The exit code and standard output of a Git command that ran to completion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutput {
    /// Exit status code, or `None` if terminated by a signal.
    pub status: Option<i32>,
    /// Standard output bytes.
    pub stdout: Vec<u8>,
}

impl CommandOutput {
    /// Whether the command exited with status 0.
    pub fn success(&self) -> bool {
        self.status == Some(0)
    }
}
/// The most rows read from one diff, and lines shown from one file.
pub const ROW_LIMIT: usize = 20_000;
/// The most changed entries one diff may list before renames are paired (a
/// moved file counts twice), so that their object IDs fit on one command
/// line.
const CHANGE_LIMIT: usize = 2_000;

/// Why a Git figure read did not produce content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadError {
    /// Leave the authored figure untouched (missing object/path, binary,
    /// non-UTF-8, submodule, non-zero exit, missing Git, or cancelled).
    Unchanged,
    /// Per-command or per-figure deadline elapsed without cancellation.
    TimedOut,
    /// Git output or file size exceeded [`OUTPUT_LIMIT`].
    OutputLimit,
    /// Diff exceeded `CHANGE_LIMIT` changed entries before rename pairing.
    ChangeLimit,
    /// Diff would read a changed blob larger than [`BIG`].
    BigBlob,
    /// Diff exceeded [`ROW_LIMIT`] rendered rows.
    RowLimit,
}

/// The standard output of `git -C dir args…`, distinguishing resource
/// refusals from ordinary unresolved outcomes.
pub fn run_checked(
    dir: &Path,
    args: &[&str],
    limit: usize,
    until: &Until,
) -> Result<Vec<u8>, ReadError> {
    let options = RunOptions {
        limit: Some(limit),
        ..RunOptions::default()
    };
    let output = run_with_options(dir, args, None, &options, until, "git output")?;
    if output.success() {
        Ok(output.stdout)
    } else {
        Err(ReadError::Unchanged)
    }
}

/// Run `git -C dir args…` with explicit options and return its exit status
/// alongside stdout so callers can distinguish exit codes (for example
/// `merge-base` exit 1 vs 128 or `config --get-regexp` exit 1 vs 128).
pub fn run_status(
    dir: &Path,
    args: &[&str],
    options: &RunOptions<'_>,
    until: &Until,
) -> Result<CommandOutput, ReadError> {
    run_with_options(dir, args, None, options, until, "git output")
}

/// Run `git -C dir args…` with explicit options and piped standard input,
/// returning exit status alongside stdout.
pub fn run_status_with_input(
    dir: &Path,
    args: &[&str],
    stdin_bytes: Vec<u8>,
    options: &RunOptions<'_>,
    until: &Until,
) -> Result<CommandOutput, ReadError> {
    run_with_options(dir, args, Some(stdin_bytes), options, until, "git output")
}

struct NotifyDone(Arc<(Mutex<u8>, Condvar)>);

impl Drop for NotifyDone {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.0;
        let mut remaining = lock.lock().unwrap_or_else(|poison| poison.into_inner());
        *remaining = remaining.saturating_sub(1);
        cvar.notify_all();
    }
}

fn run_with_input(
    dir: &Path,
    args: &[&str],
    stdin_bytes: Option<Vec<u8>>,
    limit: usize,
    until: &Until,
    reader_name: &str,
) -> Result<Vec<u8>, ReadError> {
    let options = RunOptions {
        limit: Some(limit),
        ..RunOptions::default()
    };
    let output = run_with_options(dir, args, stdin_bytes, &options, until, reader_name)?;
    if output.success() {
        Ok(output.stdout)
    } else {
        Err(ReadError::Unchanged)
    }
}

fn run_with_options(
    dir: &Path,
    args: &[&str],
    stdin_bytes: Option<Vec<u8>>,
    options: &RunOptions<'_>,
    until: &Until,
    reader_name: &str,
) -> Result<CommandOutput, ReadError> {
    run_with_options_full(
        dir,
        args,
        stdin_bytes,
        options,
        true,
        &[],
        until,
        reader_name,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_with_options_full(
    dir: &Path,
    args: &[&str],
    stdin_bytes: Option<Vec<u8>>,
    options: &RunOptions<'_>,
    isolate_config: bool,
    extra_env: &[(&str, &std::ffi::OsStr)],
    until: &Until,
    reader_name: &str,
) -> Result<CommandOutput, ReadError> {
    if until.is_cancelled() {
        return Err(ReadError::Unchanged);
    }
    if until.passed() {
        return Err(ReadError::TimedOut);
    }
    if !runs_git() {
        return Err(ReadError::Unchanged);
    }
    // The first check on macOS reads the file system, which takes time.
    if until.is_cancelled() {
        return Err(ReadError::Unchanged);
    }
    if until.passed() {
        return Err(ReadError::TimedOut);
    }
    let mut cmd = command_with_options(dir, args, options, isolate_config, extra_env);
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn().map_err(|_| ReadError::Unchanged)?;
    SPAWNED.fetch_add(1, Ordering::Relaxed);
    let stop = |child: &mut std::process::Child| {
        let _ = child.kill();
        let _ = child.wait();
    };
    let stdin = if stdin_bytes.is_some() {
        let Some(stdin) = child.stdin.take() else {
            stop(&mut child);
            return Err(ReadError::Unchanged);
        };
        Some(stdin)
    } else {
        None
    };
    let Some(mut stdout) = child.stdout.take() else {
        drop(stdin);
        stop(&mut child);
        return Err(ReadError::Unchanged);
    };
    let io_threads = 1u8 + u8::from(stdin.is_some());
    let done = Arc::new((Mutex::new(io_threads), Condvar::new()));
    let limit = options.limit;
    let reader_done = NotifyDone(Arc::clone(&done));
    let reader = thread::Builder::new()
        .name(reader_name.into())
        .spawn(move || {
            let _guard = reader_done;
            let mut out = Vec::new();
            match limit {
                Some(limit) => {
                    let read = (&mut stdout).take(limit as u64 + 1).read_to_end(&mut out);
                    match read {
                        Ok(_) if out.len() <= limit => Ok(out),
                        Ok(_) => Err(ReadError::OutputLimit),
                        Err(_) => Err(ReadError::Unchanged),
                    }
                }
                None => match stdout.read_to_end(&mut out) {
                    Ok(_) => Ok(out),
                    Err(_) => Err(ReadError::Unchanged),
                },
            }
        });
    let Ok(reader) = reader else {
        drop(stdin);
        stop(&mut child);
        return Err(ReadError::Unchanged);
    };
    let writer = match (stdin, stdin_bytes) {
        (Some(mut stdin), Some(input)) => {
            // Write stdin on a dedicated thread so a stalled child with a full pipe
            // buffer cannot block the deadline/cancellation loop below.
            let writer_done = NotifyDone(Arc::clone(&done));
            let writer = thread::Builder::new()
                .name(format!("{reader_name} in"))
                .spawn(move || {
                    let _guard = writer_done;
                    let ok = stdin.write_all(&input).is_ok();
                    drop(stdin);
                    ok
                });
            let Ok(writer) = writer else {
                stop(&mut child);
                return Err(ReadError::Unchanged);
            };
            Some(writer)
        }
        _ => None,
    };
    let deadline = until.at().min(Instant::now() + options.timeout);
    let over = || Instant::now() >= deadline || until.passed();
    {
        let (lock, cvar) = &*done;
        let mut remaining = lock.lock().unwrap_or_else(|poison| poison.into_inner());
        while *remaining > 0 {
            if over() {
                drop(remaining);
                // The reader ends when the output closes; it is not waited for,
                // in case something Git started still holds the output open.
                stop(&mut child);
                return Err(if until.is_cancelled() {
                    ReadError::Unchanged
                } else {
                    ReadError::TimedOut
                });
            }
            let wait = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(10));
            let (guard, _) = cvar
                .wait_timeout(remaining, wait)
                .unwrap_or_else(|poison| poison.into_inner());
            remaining = guard;
        }
    }
    if let Some(writer) = writer
        && !writer.join().ok().unwrap_or(false)
    {
        stop(&mut child);
        return Err(ReadError::Unchanged);
    }
    let out = match reader.join() {
        Ok(Ok(out)) => out,
        Ok(Err(error)) => {
            stop(&mut child);
            return Err(error);
        }
        Err(_) => {
            stop(&mut child);
            return Err(ReadError::Unchanged);
        }
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return Ok(CommandOutput {
                    status: status.code(),
                    stdout: out,
                });
            }
            Ok(None) if !over() => thread::sleep(Duration::from_millis(1)),
            Ok(None) => {
                stop(&mut child);
                return Err(if until.is_cancelled() {
                    ReadError::Unchanged
                } else {
                    ReadError::TimedOut
                });
            }
            Err(_) => {
                stop(&mut child);
                return Err(ReadError::Unchanged);
            }
        }
    }
}

/// Whether `git` runs Git. On macOS, Apple's `/usr/bin/git` without the
/// developer tools only offers to install them, so no Git is run then.
fn runs_git() -> bool {
    #[cfg(target_os = "macos")]
    {
        static RUNS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *RUNS.get_or_init(|| {
            let git = found_git(&std::env::var_os("PATH").unwrap_or_default());
            shim_runs(git.as_deref(), &developer_tools())
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Whether the `git` found at `git` runs Git rather than only offering to
/// install the developer tools, as Apple's `/usr/bin/git` does without them.
pub fn is_git(git: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        shim_runs(Some(git), &developer_tools())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = git;
        true
    }
}

/// Whether `git`, started with `path` as its PATH, runs Git.
pub fn runs_on(path: &std::ffi::OsStr) -> bool {
    #[cfg(target_os = "macos")]
    {
        found_git(path).is_some_and(|git| is_git(&git))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        true
    }
}

/// Where the developer tools that hold Apple's Git may be, as `xcrun`
/// looks: a `DEVELOPER_DIR` naming Xcode itself means its Developer folder,
/// and with no choice made Xcode in Applications serves too.
#[cfg(target_os = "macos")]
fn developer_tools() -> [Option<std::path::PathBuf>; 4] {
    let chosen = std::env::var_os("DEVELOPER_DIR")
        .map(std::path::PathBuf::from)
        .map(|dir| match dir.extension() {
            Some(app) if app == "app" => dir.join("Contents/Developer"),
            _ => dir,
        });
    [
        chosen,
        std::fs::read_link("/var/db/xcode_select_link").ok(),
        Some("/Library/Developer/CommandLineTools".into()),
        Some("/Applications/Xcode.app/Contents/Developer".into()),
    ]
}

/// The `git` a command started with `path` runs: the first executable file
/// of that name, as the command search finds it.
#[cfg(target_os = "macos")]
fn found_git(path: &std::ffi::OsStr) -> Option<std::path::PathBuf> {
    std::env::split_paths(path)
        .map(|dir| dir.join("git"))
        .find(|git| {
            std::fs::metadata(git)
                .is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
        })
}

/// Whether `git`, found at `git`, runs Git: anything but `/usr/bin/git`
/// does, and that one only with developer tools in one of `tools`.
#[cfg(target_os = "macos")]
fn shim_runs(git: Option<&Path>, tools: &[Option<std::path::PathBuf>]) -> bool {
    git != Some(Path::new("/usr/bin/git"))
        || tools
            .iter()
            .flatten()
            .any(|dir| dir.join("usr/bin/git").is_file())
}

/// Build `git -C dir args…` with the requested isolation and config overrides.
pub(crate) fn command_with_options(
    dir: &Path,
    args: &[&str],
    options: &RunOptions<'_>,
    isolate_config: bool,
    extra_env: &[(&str, &std::ffi::OsStr)],
) -> Command {
    let mut command = git_alone();
    if isolate_config {
        command
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
    }
    command
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        // A partial clone would otherwise fetch a missing object; no
        // transport may run at all.
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        // A commit ID names that commit, not a local replacement.
        .env("GIT_NO_REPLACE_OBJECTS", "1");
    for (k, v) in extra_env {
        command.env(k, v);
    }
    if let Some(work_tree) = options.work_tree {
        // Explicit working tree so `core.worktree` in repository config cannot
        // redirect reads outside `top`. Never sets `GIT_DIR` so Git keeps its
        // safe.directory ownership check.
        command.env("GIT_WORK_TREE", work_tree);
    }
    if !options.config.is_empty() {
        command.env("GIT_CONFIG_COUNT", options.config.len().to_string());
        for (i, (key, value)) in options.config.iter().enumerate() {
            command.env(format!("GIT_CONFIG_KEY_{i}"), key);
            command.env(format!("GIT_CONFIG_VALUE_{i}"), value);
        }
    }
    command
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.pager=cat", "-c", "protocol.allow=never"])
        .args(["-c", "core.attributesFile=/dev/null"])
        // A larger file is shown as binary, so Git never holds two of them
        // to compare line by line.
        .args(["-c", "core.bigFileThreshold=16m"])
        .arg("--literal-pathspecs")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    command
}

/// The user's global `core.excludesFile` path, cached once definitively
/// observed (exit 0 or exit 1). Timeouts or cancellations are never cached
/// as absent.
///
/// Ordinary reads set `GIT_CONFIG_GLOBAL=/dev/null` so user config cannot run
/// hooks or alter diffs; reading this single path once without `--global` from
/// outside any repository finds `core.excludesFile` across both
/// `~/.config/git/config` and `~/.gitconfig`.
pub fn global_excludes_file(until: &Until) -> Option<PathBuf> {
    static EXCLUDES: Mutex<Option<Option<PathBuf>>> = Mutex::new(None);
    {
        let guard = EXCLUDES.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Some(cached) = guard.as_ref() {
            return cached.clone();
        }
    }
    match read_global_excludes_in(None, None, until) {
        Ok(found) => {
            let mut guard = EXCLUDES.lock().unwrap_or_else(|poison| poison.into_inner());
            *guard = Some(found.clone());
            found
        }
        Err(_) => None,
    }
}

fn read_global_excludes_in(
    home: Option<&Path>,
    xdg_config_home: Option<&Path>,
    until: &Until,
) -> Result<Option<PathBuf>, ReadError> {
    let options = RunOptions {
        limit: Some(64 * 1024),
        timeout: TIMEOUT,
        work_tree: None,
        config: &[],
    };
    let mut env_pairs: Vec<(&str, &std::ffi::OsStr)> = Vec::new();
    if let Some(h) = home {
        env_pairs.push(("HOME", h.as_os_str()));
    }
    if let Some(x) = xdg_config_home {
        env_pairs.push(("XDG_CONFIG_HOME", x.as_os_str()));
    }
    let output = run_with_options_full(
        Path::new("/"),
        &[
            "config",
            "--includes",
            "--type=path",
            "--get",
            "core.excludesFile",
        ],
        None,
        &options,
        false,
        &env_pairs,
        until,
        "git excludes",
    )?;
    match output.status {
        Some(0) => {
            let text = std::str::from_utf8(&output.stdout).map_err(|_| ReadError::Unchanged)?;
            let path = text.trim_end_matches(['\r', '\n']);
            Ok((!path.is_empty()).then(|| PathBuf::from(path)))
        }
        // Exit 1 means core.excludesFile is not configured.
        Some(1) => Ok(None),
        _ => Err(ReadError::Unchanged),
    }
}

/// What a repository's own configuration says that a read of one of its
/// worktrees needs to know. The rest of it is never handed on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeConfig {
    /// The settings the answer of a diff depends on. None names a command.
    pub settings: Vec<(String, String)>,
    /// The version of the repository's format and its extensions.
    format: Vec<(String, String)>,
    /// Whether this repository or worktree configures its own `core.excludesFile`
    /// (in which case callers must not override it with the global excludes file).
    pub has_excludes_file: bool,
}

/// The settings [`worktree_config`] asks for, as Git spells their names.
const ASKED: &str = concat!(
    r"^(core\.(repositoryformatversion|excludesfile|autocrlf|eol|filemode|symlinks",
    r"|ignorecase|precomposeunicode|trustctime|checkstat|sparsecheckout|sparsecheckoutcone)",
    r"|extensions\..*|index\.sparse|diff\.(algorithm|renamelimit)",
    r"|diff\..*\.(algorithm|binary))$"
);

/// Extensions that say where Git finds what a diff between a commit's ID and
/// the working tree does not need: another configuration file, a remote with
/// the missing objects, the names of the branches.
const NOT_HANDED_ON: [&str; 3] = [
    "extensions.worktreeconfig",
    "extensions.partialclone",
    "extensions.refstorage",
];

/// Read what a diff at `top` has to know of the repository's configuration
/// (with included files and `config.worktree`) in one Git invocation.
///
/// Must be called right before each working-tree diff and never cached across
/// reads. If this read fails, the caller must not run the diff.
pub fn worktree_config(
    top: &Path,
    timeout: Duration,
    until: &Until,
) -> Result<WorktreeConfig, ReadError> {
    let options = RunOptions {
        limit: None,
        timeout,
        work_tree: Some(top),
        config: &[],
    };
    let output = run_status(
        top,
        &["config", "-z", "--includes", "--get-regexp", ASKED],
        &options,
        until,
    )?;
    match output.status {
        Some(0) => {}
        // Exit 1 means that none of them is configured.
        Some(1) => return Ok(WorktreeConfig::default()),
        _ => return Err(ReadError::Unchanged),
    }
    let mut config = WorktreeConfig::default();
    for entry in output.stdout.split(|&b| b == 0).filter(|e| !e.is_empty()) {
        let (key, value) = match entry.iter().position(|&b| b == b'\n') {
            Some(end) => (&entry[..end], &entry[end + 1..]),
            // A name alone means true.
            None => (entry, &b"true"[..]),
        };
        if key == b"core.excludesfile" {
            config.has_excludes_file = true;
            continue;
        }
        let text = |bytes: &[u8]| {
            let text = std::str::from_utf8(bytes).map(str::to_owned);
            text.map_err(|_| ReadError::Unchanged)
        };
        let (key, value) = (text(key)?, text(value)?);
        if key == "core.repositoryformatversion" || key.starts_with("extensions.") {
            if !NOT_HANDED_ON.contains(&key.as_str()) {
                config.format.push((key, value));
            }
        } else {
            config.settings.push((key, value));
        }
    }
    Ok(config)
}

static OWN_FOLDERS: OnceLock<PathBuf> = OnceLock::new();

/// Say once where the folders with the configuration of a diff are made: in a
/// private one that no program can write that must not run commands as this
/// person. Until then they are made among the temporary files.
pub fn keep_own_config_in(folder: PathBuf) {
    let _ = OWN_FOLDERS.set(folder);
}

/// A folder that takes the place of a repository's common Git folder while
/// one diff runs, so that Git reads this configuration and not the
/// repository's. Whoever can write that one could else set a filter, which is
/// a command, after it was read. Git still finds the worktree's own folder,
/// with its index, by itself and checks whose it is.
pub(crate) struct OwnConfig {
    folder: tempfile::TempDir,
    objects: PathBuf,
}

impl OwnConfig {
    /// `InvalidData` means a format of repositories that is unknown here, any
    /// other error that the folder could not be made.
    pub(crate) fn new(common: &Path, config: &WorktreeConfig) -> io::Result<Self> {
        let private = fs::Permissions::from_mode(0o700);
        let mut builder = tempfile::Builder::new();
        builder.prefix("diff-").permissions(private);
        let folder = match OWN_FOLDERS.get() {
            Some(own) => {
                fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(own)?;
                builder.tempdir_in(own)?
            }
            None => builder.tempdir()?,
        };
        let at = folder.path();
        // Without it Git does not take the folder for a repository's.
        fs::create_dir(at.join("refs"))?;
        fs::create_dir(at.join("info"))?;
        // Attributes name filters and never say what these run.
        symlink(common.join("info/attributes"), at.join("info/attributes"))?;
        let mut file = String::from("[core]\n\tbare = false\n");
        for (key, value) in &config.format {
            // An empty value means false.
            let plain = |word: &str| word.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
            match key.split_once('.') {
                Some((section, name)) if plain(name) && plain(value) => {
                    file.push_str(&format!("[{section}]\n\t{name} = {value}\n"));
                }
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }
        }
        fs::write(at.join("config"), file)?;
        Ok(Self {
            objects: common.join("objects"),
            folder,
        })
    }

    /// Run `git -C top args…` with this configuration.
    pub(crate) fn run_status(
        &self,
        top: &Path,
        args: &[&str],
        options: &RunOptions<'_>,
        until: &Until,
    ) -> Result<CommandOutput, ReadError> {
        let own = [
            ("GIT_COMMON_DIR", self.folder.path().as_os_str()),
            ("GIT_OBJECT_DIRECTORY", self.objects.as_os_str()),
        ];
        run_with_options_full(top, args, None, options, true, &own, until, "git output")
    }
}

/// Build `GIT_CONFIG_COUNT` entries for `ls-files --exclude-standard`: pass
/// the user's global `core.excludesFile` only when the repository/worktree
/// does not define its own (so repository excludes always win).
pub fn ls_excludes_config(
    has_repo_excludes_file: bool,
    global: Option<&Path>,
) -> Vec<(String, String)> {
    if has_repo_excludes_file {
        return Vec::new();
    }
    global
        .and_then(Path::to_str)
        .filter(|s| !s.is_empty())
        .map(|s| vec![("core.excludesFile".into(), s.to_owned())])
        .unwrap_or_default()
}

/// Parse NUL-delimited paths from `git ls-files -z`.
pub(crate) fn parse_ls_files(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|&b| b == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| String::from_utf8_lossy(entry).into_owned())
        // Entries ending in `/` are nested repositories: leave them out.
        .filter(|path| !path.ends_with('/'))
        .collect()
}

/// `git`, with no inherited Git environment to choose another repository,
/// index or configuration.
fn git_alone() -> Command {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    command
}

/// Batch-check whether the checkout at `top` has each object in `commits` as a
/// commit (not missing, tag, tree, or blob) in one `git cat-file --batch-check`
/// invocation bounded by `until` and `TIMEOUT`.
pub fn has_commits(top: &Path, commits: &[&str], until: &Until) -> Result<Vec<bool>, ReadError> {
    if commits.is_empty() {
        return Ok(Vec::new());
    }
    if commits
        .iter()
        .any(|c| c.is_empty() || c.bytes().any(|b| b == b'\n' || b == b'\r'))
    {
        return Err(ReadError::Unchanged);
    }
    let limit = (commits.len().saturating_mul(64)).min(OUTPUT_LIMIT);
    let mut input = String::with_capacity(commits.len().saturating_mul(41));
    for commit in commits {
        input.push_str(commit);
        input.push('\n');
    }
    let out = run_with_input(
        top,
        &["cat-file", "--batch-check=%(objecttype)"],
        Some(input.into_bytes()),
        limit,
        until,
        "git batch-check",
    )?;
    let text = std::str::from_utf8(&out).map_err(|_| ReadError::Unchanged)?;
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() != commits.len() {
        return Err(ReadError::Unchanged);
    }
    Ok(lines.into_iter().map(|line| line == "commit").collect())
}

/// One changed file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// Git's status letter: `A`, `D`, `M`, `R` or `T`.
    pub status: char,
    /// The path before a rename.
    pub from: Option<String>,
    /// The path.
    pub path: String,
    /// Hunk headers and lines, in order.
    pub rows: Vec<Row>,
}

/// One row of a file's diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// A hunk header, such as `@@ -1,3 +1,4 @@ fn main()`.
    Hunk(String),
    /// A line, with its number on each side it exists on.
    Line {
        /// `' '`, `'+'` or `'-'`.
        sign: char,
        /// Its number in the old file.
        old: Option<u32>,
        /// Its number in the new file.
        new: Option<u32>,
        /// The line, without its sign or line end.
        text: String,
    },
    /// Git's remark on the line above, such as `\ No newline at end of file`.
    Remark(String),
    /// The file is binary, so it has no lines to show.
    Binary,
}

/// What both diff passes are given. `--submodule=short` overrides any
/// `diff.submodule` setting, so Git never reads inside a submodule.
const DIFF: [&str; 6] = [
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--submodule=short",
    "-M",
];
/// The file list alone: with any patch option Git would write patches too.
const LIST: [&str; 3] = ["--raw", "-z", "--ignore-submodules=none"];

/// `git diff BASE HEAD` of the two commits' trees, limited to `paths`. A
/// diff that touches a submodule is not read.
pub fn diff_checked(
    top: &Path,
    base: &str,
    head: &str,
    paths: Option<&[String]>,
    until: &Until,
) -> Result<Vec<File>, ReadError> {
    // Attributes, such as which files are binary, come from the new commit,
    // not from whatever the checkout has; a Git without this option answers
    // nothing.
    let attributes = format!("--attr-source={head}");
    let mut tail = vec![base, head, "--"];
    tail.extend(paths.unwrap_or_default().iter().map(String::as_str));
    // Git compares two regular files over its big-file size by size alone,
    // but reads any other changed blob whole, so a diff that would make it
    // read one over that size is not read. Finding renames reads blobs too,
    // so this list has none.
    let plain = ["--raw", "-z", "--no-renames", "--no-abbrev"];
    let plain = run_checked(
        top,
        &[&DIFF[..], &plain[..], &tail[..]].concat(),
        OUTPUT_LIMIT,
        until,
    )?;
    let mut changes = Vec::new();
    for meta in plain
        .split(|&byte| byte == 0)
        .step_by(2)
        .filter(|meta| !meta.is_empty())
    {
        let meta = std::str::from_utf8(meta.strip_prefix(b":").ok_or(ReadError::Unchanged)?)
            .map_err(|_| ReadError::Unchanged)?;
        let [old_mode, new_mode, old, new, _] = meta.split(' ').collect::<Vec<_>>()[..] else {
            return Err(ReadError::Unchanged);
        };
        changes.push([(old_mode, old), (new_mode, new)]);
    }
    if changes.len() > CHANGE_LIMIT {
        return Err(ReadError::ChangeLimit);
    }
    let mut ids: Vec<&str> = changes
        .iter()
        .flatten()
        .filter(|&&(mode, _)| matches!(mode, "100644" | "100755" | "120000"))
        .map(|&(_, id)| id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if !ids.is_empty() {
        // Git lists each blob of at least the limit as `~` and its ID.
        let limit = format!("--filter=blob:limit={}", BIG + 1);
        let list = [
            "rev-list",
            "--objects",
            "--no-walk",
            &*limit,
            "--filter-provided-objects",
        ];
        let list = [&list[..], &["--filter-print-omitted"][..], &ids[..]].concat();
        let listed = String::from_utf8(run_checked(top, &list, OUTPUT_LIMIT, until)?)
            .map_err(|_| ReadError::Unchanged)?;
        let big: std::collections::HashSet<&str> = listed
            .lines()
            .filter_map(|line| line.strip_prefix('~'))
            .collect();
        let regular = |mode| matches!(mode, "100644" | "100755");
        for [(old_mode, old), (new_mode, new)] in changes {
            let (old_big, new_big) = (big.contains(&old), big.contains(&new));
            let by_size = old_big && new_big && regular(old_mode) && regular(new_mode);
            if (old_big || new_big) && !by_size {
                return Err(ReadError::BigBlob);
            }
        }
    }
    // The file list, with exact names, then the patch in the same order.
    let raw = run_checked(
        top,
        &[&[&*attributes][..], &DIFF[..], &LIST[..], &tail[..]].concat(),
        OUTPUT_LIMIT,
        until,
    )?;
    let entries = entries(&raw).ok_or(ReadError::Unchanged)?;
    // A submodule's patch could run Git inside it.
    if entries.iter().any(|entry| entry.submodule) {
        return Err(ReadError::Unchanged);
    }
    let patch = run_checked(
        top,
        &[&[&*attributes][..], &DIFF[..], &["-U3"][..], &tail[..]].concat(),
        OUTPUT_LIMIT,
        until,
    )?;
    // Git calls a file binary only from its first bytes.
    if patch.contains(&0) {
        return Err(ReadError::Unchanged);
    }
    files(entries, &patch)
}

/// One file in a `--raw -z` list.
struct Entry {
    status: char,
    from: Option<String>,
    path: String,
    /// Whether either side is a submodule commit.
    submodule: bool,
}

/// The files of a `--raw -z` list: for each, `:old-mode new-mode old-id
/// new-id status`, then one path, or two for a rename.
fn entries(raw: &[u8]) -> Option<Vec<Entry>> {
    let mut fields = raw.split(|&byte| byte == 0);
    let mut entries = Vec::new();
    while let Some(meta) = fields.next().filter(|meta| !meta.is_empty()) {
        let meta = std::str::from_utf8(meta).ok()?;
        let mut parts = meta.strip_prefix(':')?.split(' ');
        let submodule = parts.by_ref().take(2).any(|mode| mode == "160000");
        let status = parts.next_back()?.chars().next()?;
        let mut next = || String::from_utf8(fields.next()?.to_vec()).ok();
        let (from, path) = if matches!(status, 'R' | 'C') {
            (Some(next()?), next()?)
        } else {
            (None, next()?)
        };
        entries.push(Entry {
            status,
            from,
            path,
            submodule,
        });
    }
    Some(entries)
}

/// The files of a diff from its entries and its patch, in the same order.
fn files(entries: Vec<Entry>, patch: &[u8]) -> Result<Vec<File>, ReadError> {
    let mut patches = sections(patch).into_iter();
    let mut files = Vec::new();
    let mut room = ROW_LIMIT;
    for entry in entries {
        // A change between a file and a link is shown as a deletion and a
        // creation.
        let mut rows = rows(patches.next().ok_or(ReadError::Unchanged)?, room)?;
        if entry.status == 'T' {
            rows.extend(self::rows(
                patches.next().ok_or(ReadError::Unchanged)?,
                room - rows.len(),
            )?);
        }
        room -= rows.len();
        files.push(File {
            status: entry.status,
            from: entry.from,
            path: entry.path,
            rows,
        });
    }
    if patches.next().is_none() {
        Ok(files)
    } else {
        Err(ReadError::Unchanged)
    }
}

/// A patch split into one part per `diff --git` header.
fn sections(patch: &[u8]) -> Vec<&[u8]> {
    let mut starts: Vec<usize> = Vec::new();
    let mut at = 0;
    for line in patch.split_inclusive(|&byte| byte == b'\n') {
        if line.starts_with(b"diff --git ") {
            starts.push(at);
        }
        at += line.len();
    }
    starts
        .iter()
        .enumerate()
        .map(|(index, &start)| &patch[start..starts.get(index + 1).copied().unwrap_or(patch.len())])
        .collect()
}

/// The rows of one file's patch, unless there are more than `room`. Header
/// lines before the first hunk are skipped; names come from the raw list.
fn rows(section: &[u8], room: usize) -> Result<Vec<Row>, ReadError> {
    let mut rows = Vec::new();
    let (mut old, mut new) = (0, 0);
    let mut in_hunk = false;
    let section = section.strip_suffix(b"\n").unwrap_or(section);
    for line in section.split(|&byte| byte == b'\n').skip(1) {
        // Text that is not UTF-8 is not shown at all.
        let text = || {
            String::from_utf8(line[1.min(line.len())..].to_vec()).map_err(|_| ReadError::Unchanged)
        };
        let line_row = |sign, old, new| {
            Ok(Row::Line {
                sign,
                old,
                new,
                text: text()?,
            })
        };
        let row = if line.starts_with(b"@@ ") {
            let header = String::from_utf8(line.to_vec()).map_err(|_| ReadError::Unchanged)?;
            (old, new) = starts(&header);
            in_hunk = true;
            Row::Hunk(header)
        } else if !in_hunk {
            if !line.starts_with(b"Binary files ") {
                continue;
            }
            Row::Binary
        } else {
            match line.first() {
                Some(b'+') => {
                    new += 1;
                    line_row('+', None, Some(new - 1))?
                }
                Some(b'-') => {
                    old += 1;
                    line_row('-', Some(old - 1), None)?
                }
                Some(b'\\') => {
                    Row::Remark(String::from_utf8(line.to_vec()).map_err(|_| ReadError::Unchanged)?)
                }
                // A context line; an empty one is how `diff.suppressBlankEmpty`
                // writes it.
                first => {
                    old += 1;
                    new += 1;
                    let text = if first.is_some() {
                        text()?
                    } else {
                        String::new()
                    };
                    Row::Line {
                        sign: ' ',
                        old: Some(old - 1),
                        new: Some(new - 1),
                        text,
                    }
                }
            }
        };
        // Only a line that makes a row counts towards the budget.
        if rows.len() >= room {
            return Err(ReadError::RowLimit);
        }
        rows.push(row);
    }
    Ok(rows)
}

/// The first old and new line numbers in a hunk header `@@ -a,b +c,d @@`.
fn starts(header: &str) -> (u32, u32) {
    let mut numbers = header.split(' ').skip(1).take(2).map(|range| {
        range[1.min(range.len())..]
            .split(',')
            .next()
            .and_then(|number| number.parse().ok())
            .unwrap_or(0)
    });
    let old = numbers.next().unwrap_or(0);
    let new = numbers.next().unwrap_or(0);
    // A side with no lines (`-0,0`) names the line before the hunk.
    (old.max(1), new.max(1))
}

/// The text of `path` at `commit`, distinguishing resource refusals from
/// missing, binary, or non-UTF-8 files.
pub fn file_checked(
    top: &Path,
    commit: &str,
    path: &str,
    until: &Until,
) -> Result<String, ReadError> {
    let name = format!("{commit}:{path}");
    // A blob stored as a delta is built whole before it is written.
    let size = run_checked(top, &["cat-file", "-s", &name], 64, until)?;
    if std::str::from_utf8(&size)
        .map_err(|_| ReadError::Unchanged)?
        .trim()
        .parse::<usize>()
        .map_err(|_| ReadError::Unchanged)?
        > OUTPUT_LIMIT
    {
        return Err(ReadError::OutputLimit);
    }
    let blob = run_checked(top, &["cat-file", "blob", &name], OUTPUT_LIMIT, until)?;
    if blob.contains(&0) {
        return Err(ReadError::Unchanged);
    }
    String::from_utf8(blob).map_err(|_| ReadError::Unchanged)
}

/// Private Git repository fixtures for tests.
#[cfg(any(test, feature = "fixtures"))]
pub mod fixtures {
    use super::git_alone;
    use std::{fs, path::Path};

    /// Run Git for a test fixture, with no user or system configuration.
    pub fn git(dir: &Path, args: &[&str]) -> String {
        let output = git_alone()
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .args([
                "-c",
                "init.defaultBranch=main",
                "-c",
                "commit.gpgsign=false",
                "-C",
            ])
            .arg(dir)
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// A repository with origin `remote`, and the IDs of its two commits.
    pub fn repository(dir: &Path, remote: &str) -> (String, String) {
        git(dir, &["init", "-q"]);
        git(dir, &["remote", "add", "origin", remote]);
        fs::write(dir.join("a.txt"), "one\ntwo\n\nthree\n").unwrap();
        fs::write(dir.join("old.txt"), "moved\n").unwrap();
        fs::write(dir.join("gone.txt"), "bye\n").unwrap();
        fs::write(dir.join("kind"), "file\n").unwrap();
        fs::write(dir.join("sp ace.txt"), "x\n").unwrap();
        fs::write(dir.join("bin.dat"), b"\0\x01\x02").unwrap();
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-qm", "first"]);
        let first = git(dir, &["rev-parse", "HEAD"]);
        fs::write(dir.join("a.txt"), "one\nTWO\n\nthree\n").unwrap();
        fs::rename(dir.join("old.txt"), dir.join("new.txt")).unwrap();
        fs::remove_file(dir.join("gone.txt")).unwrap();
        fs::remove_file(dir.join("kind")).unwrap();
        std::os::unix::fs::symlink("a.txt", dir.join("kind")).unwrap();
        fs::write(dir.join("sp ace.txt"), "y\n").unwrap();
        fs::write(dir.join("bin.dat"), b"\0\x03").unwrap();
        fs::write(dir.join("added.txt"), "new").unwrap();
        git(dir, &["add", "-A"]);
        git(dir, &["commit", "-qm", "second"]);
        (first, git(dir, &["rev-parse", "HEAD"]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fixtures::{git, repository};
    use std::{fs, path::PathBuf};

    fn later() -> Until {
        Until::new(Instant::now() + Duration::from_secs(10))
    }

    fn line(sign: char, old: Option<u32>, new: Option<u32>, text: &str) -> Row {
        Row::Line {
            sign,
            old,
            new,
            text: text.into(),
        }
    }

    #[test]
    fn a_diff_reads_every_kind_of_change() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = repository(dir.path(), "git@github.com:owner/name.git");
        // The checkout's own attributes do not change the answer.
        fs::write(dir.path().join(".gitattributes"), "a.txt -diff\n").unwrap();
        let files = diff_checked(dir.path(), &first, &second, None, &later()).unwrap();
        let by = |path: &str| files.iter().find(|file| file.path == path).unwrap();
        assert_eq!(files.len(), 7);
        assert_eq!(
            by("a.txt").rows,
            vec![
                Row::Hunk("@@ -1,4 +1,4 @@".into()),
                line(' ', Some(1), Some(1), "one"),
                line('-', Some(2), None, "two"),
                line('+', None, Some(2), "TWO"),
                line(' ', Some(3), Some(3), ""),
                line(' ', Some(4), Some(4), "three"),
            ]
        );
        assert_eq!(by("added.txt").status, 'A');
        assert_eq!(
            by("added.txt").rows,
            vec![
                Row::Hunk("@@ -0,0 +1 @@".into()),
                line('+', None, Some(1), "new"),
                Row::Remark("\\ No newline at end of file".into()),
            ]
        );
        assert_eq!(by("bin.dat").rows, vec![Row::Binary]);
        assert_eq!(by("gone.txt").status, 'D');
        assert_eq!(by("gone.txt").rows[1], line('-', Some(1), None, "bye"));
        let kind = by("kind");
        assert_eq!(kind.status, 'T');
        assert!(kind.rows.contains(&line('-', Some(1), None, "file")));
        assert!(kind.rows.contains(&line('+', None, Some(1), "a.txt")));
        let moved = by("new.txt");
        assert_eq!(
            (moved.status, moved.from.as_deref()),
            ('R', Some("old.txt"))
        );
        assert_eq!(moved.rows, vec![]);
        // Files after the split type change keep their own rows.
        assert_eq!(by("sp ace.txt").rows[2], line('+', None, Some(1), "y"));
    }

    #[test]
    fn nothing_runs_inside_a_submodule() {
        let root = tempfile::tempdir().unwrap();
        let (sub, top) = (root.path().join("sub"), root.path().join("top"));
        for dir in [&sub, &top] {
            fs::create_dir(dir).unwrap();
            git(dir, &["init", "-q"]);
        }
        fs::write(sub.join("a.txt"), "1\n").unwrap();
        fs::write(sub.join(".gitattributes"), "* diff=marker\n").unwrap();
        git(&sub, &["add", "-A"]);
        git(&sub, &["commit", "-qm", "one"]);
        let source = sub.to_str().unwrap();
        let add = [
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            source,
            "sub",
        ];
        git(&top, &add);
        git(&top, &["commit", "-qm", "add"]);
        let first = git(&top, &["rev-parse", "HEAD"]);
        fs::write(top.join("sub/a.txt"), "2\n").unwrap();
        git(&top.join("sub"), &["commit", "-qam", "two"]);
        git(&top, &["add", "sub"]);
        git(&top, &["commit", "-qm", "bump"]);
        let second = git(&top, &["rev-parse", "HEAD"]);
        // The checkout asks for submodule diffs, and the submodule names a
        // driver that would leave a mark.
        let marker = root.path().join("marker");
        git(&top, &["config", "diff.submodule", "diff"]);
        let driver = format!("touch {}; cat", marker.display());
        git(
            &top.join("sub"),
            &["config", "diff.marker.textconv", &driver],
        );
        git(
            &top.join("sub"),
            &["config", "diff.marker.command", &driver],
        );
        let list = [
            &DIFF[..],
            &LIST[..],
            &[first.as_str(), second.as_str(), "--"][..],
        ]
        .concat();
        let raw = run_checked(&top, &list, OUTPUT_LIMIT, &later()).unwrap();
        // Raw records only: a patch, the submodule's own included, has lines.
        assert!(!raw.is_empty() && !raw.contains(&b'\n'));
        assert_eq!(
            diff_checked(&top, &first, &second, None, &later()),
            Err(ReadError::Unchanged)
        );
        assert!(!marker.exists());
    }

    #[test]
    fn every_read_leaves_out_outside_configuration_and_the_network() {
        use std::ffi::OsStr;
        let command = command_with_options(
            Path::new("/"),
            &["status"],
            &RunOptions::default(),
            true,
            &[],
        );
        let envs: std::collections::HashMap<_, _> = command.get_envs().collect();
        for (name, value) in [
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_ATTR_NOSYSTEM", "1"),
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_ALLOW_PROTOCOL", ""),
            ("GIT_NO_REPLACE_OBJECTS", "1"),
            ("GIT_OPTIONAL_LOCKS", "0"),
        ] {
            assert_eq!(
                envs.get(OsStr::new(name)),
                Some(&Some(OsStr::new(value))),
                "{name}"
            );
        }
        let args: Vec<_> = command.get_args().collect();
        for flag in [
            "protocol.allow=never",
            "core.attributesFile=/dev/null",
            "core.bigFileThreshold=16m",
            "--literal-pathspecs",
        ] {
            assert!(args.contains(&OsStr::new(flag)), "{flag}");
        }
    }

    #[test]
    fn output_and_time_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let (_, second) = repository(dir.path(), "git@github.com:owner/name.git");
        let blob = format!("{second}:a.txt");
        let args = ["cat-file", "blob", blob.as_str()];
        assert!(run_checked(dir.path(), &args, 64, &later()).is_ok());
        assert_eq!(
            run_checked(dir.path(), &args, 4, &later()),
            Err(ReadError::OutputLimit)
        );
        assert_eq!(
            run_checked(dir.path(), &args, 64, &Until::new(Instant::now())),
            Err(ReadError::TimedOut)
        );
        // A command still running at its deadline is stopped, and the read
        // returns soon after.
        let started = Instant::now();
        let slow = ["-c", "alias.slow=!sleep 3", "slow"];
        let soon = started + Duration::from_millis(300);
        assert_eq!(
            run_checked(dir.path(), &slow, 64, &Until::new(soon)),
            Err(ReadError::TimedOut)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        // Cancelling stops a command that is running.
        let until = later();
        let cancel = until.clone();
        let started = Instant::now();
        let stopper = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            cancel.cancel();
        });
        assert_eq!(
            run_checked(dir.path(), &slow, 64, &until),
            Err(ReadError::Unchanged)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        stopper.join().unwrap();
        assert_eq!(
            run_checked(&PathBuf::from("/nonexistent"), &args, 64, &later()),
            Err(ReadError::Unchanged)
        );
    }

    #[test]
    fn global_excludes_finds_xdg_config_even_when_gitconfig_also_exists() {
        let home = tempfile::tempdir().unwrap();
        let home_path = home.path().canonicalize().unwrap();
        let xdg = home_path.join(".config");
        fs::create_dir_all(xdg.join("git")).unwrap();
        let ignore_file = home_path.join("my-global-ignore");
        fs::write(&ignore_file, "*.tmp\n").unwrap();
        fs::write(
            xdg.join("git/config"),
            format!("[core]\n\texcludesFile = {}\n", ignore_file.display()),
        )
        .unwrap();
        // Also create ~/.gitconfig (with an unrelated key) which makes
        // `git config --global` miss ~/.config/git/config.
        fs::write(home_path.join(".gitconfig"), "[user]\n\tname = Test\n").unwrap();

        let before = spawned_count();
        let found = read_global_excludes_in(Some(&home_path), Some(&xdg), &later()).unwrap();
        assert_eq!(spawned_count() - before, 1);
        assert_eq!(found, Some(ignore_file));

        // Expired deadline returns Err(TimedOut), never Ok(None).
        let expired = Until::new(Instant::now());
        assert_eq!(
            read_global_excludes_in(Some(&home_path), Some(&xdg), &expired),
            Err(ReadError::TimedOut)
        );
    }
}
