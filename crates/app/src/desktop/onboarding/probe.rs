//! What first-run setup checks on this computer: the tools a terminal finds
//! and whether Agent Interface Core answers. It only looks, but for the app's own
//! tmux, which it puts in place where there is none; `install` holds the fixes.

use super::super::own_tmux::{self, Placed};
use agent_interface_roster::{
    pro::Feature,
    profiles::{Item, State},
};
use std::{
    os::unix::{fs::FileExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// Commands looked up through the user's own shell. tmux is not among them:
/// terminals use the app's own resolver, so setup checks with that.
const COMMANDS: &[&str] = &["git", "agent-interface", "claude", "codex", "opencode"];

/// Agent tools Agent Interface Core can run: command, name, official install command.
pub const TOOLS: &[(&str, &str, &str)] = &[
    (
        "claude",
        "Claude Code",
        "curl -fsSL https://claude.ai/install.sh | bash",
    ),
    (
        "codex",
        "Codex",
        "curl -fsSL https://chatgpt.com/codex/install.sh | sh",
    ),
    (
        "opencode",
        "OpenCode",
        "curl -fsSL https://opencode.ai/v2/install | bash",
    ),
];

const MARK: &str = "@@agent-interface-probe";
const SHELL_LIMIT: Duration = Duration::from_secs(8);
/// More than enough for our lines after any startup-file noise.
const OUTPUT_LIMIT: usize = 256 * 1024;

/// Whether Agent Interface Core is set up and answering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Core {
    /// No `agent-interface` CLI, or none of its profiles is served.
    NotSetUp,
    /// The local listing has no profile at all.
    NoProfile,
    /// No local profile listing could be read.
    ListUnavailable,
    /// The local listing answered without the requested profile.
    Gone,
    /// The requested profile is listed but cannot serve, with its reason.
    Failed(String),
    /// Set up, but the last request failed.
    Unreachable(&'static str),
    /// Answering, but older than this app supports, or of a version or protocol
    /// it can't read, as the reason says.
    Outdated(String),
    /// Answering.
    Running,
}

/// One complete check.
#[derive(Clone, Debug)]
pub struct Probe {
    pub path_env: String,
    found: Vec<(&'static str, PathBuf)>,
    /// tmux as terminals will find it, when its version is one they can use.
    pub tmux: Option<PathBuf>,
    /// Why the tmux that terminals find can't be used.
    pub tmux_refused: Option<String>,
    /// Why the app's own tmux can't be used either, in sentences.
    pub tmux_failed: Option<String>,
    /// Homebrew is here and can give this computer a tmux instead of that one.
    pub brew: bool,
    pub core: Core,
    /// A profile this computer only joined, served or not, where it has no
    /// other and Core says so.
    pub joined: Option<String>,
    /// The profiles of this computer that Core lists, the one it would keep first.
    pub own: Vec<String>,
    /// The Core folder a test's client uses, not that of whoever runs it.
    #[cfg(test)]
    pub(super) core_dir: Option<PathBuf>,
}

/// What [`Probe::run`] finds in a test, in place of what is on the computer that
/// runs it.
#[cfg(test)]
pub(in crate::desktop) static FOUND: std::sync::Mutex<Option<Probe>> = std::sync::Mutex::new(None);

impl Probe {
    /// Look everything up, and put the app's tmux in place where there is none.
    /// Blocks for a few seconds, or about a minute where a tmux hangs; call off
    /// the UI thread.
    pub fn run() -> Self {
        // What a test says is on the computer, asked anew each time.
        #[cfg(test)]
        if let Some(mut probe) = FOUND.lock().unwrap().clone() {
            probe.ask();
            return probe;
        }
        let (mut found, path_env) = shell_lookup()
            .unwrap_or_else(|| (Vec::new(), std::env::var("PATH").unwrap_or_default()));
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let self_exe = current_exe_canonical();
        // Drop a login-shell `agent-interface` hit that resolves to this desktop
        // binary itself so `path_lookup` can supply a valid Core CLI later on PATH.
        found.retain(|(name, path)| {
            *name != "agent-interface" || not_desktop(path, self_exe.as_deref())
        });
        let (fallback, path_env) = path_lookup(&path_env, home.as_deref(), self_exe.as_deref());
        for (name, path) in fallback {
            if !found.iter().any(|(existing, _)| *existing == name) {
                found.push((name, path));
            }
        }
        // Prefer the managed Core CLI and never resolve the desktop binary itself.
        let cli = resolve_core_cli(home.as_deref(), &found, self_exe.as_deref());
        found.retain(|(name, _)| *name != "agent-interface");
        if let Some(cli) = cli {
            found.push(("agent-interface", cli));
        }
        let (mut tmux, mut tmux_refused, mut tmux_failed) = (None, None, None);
        match own_tmux::place() {
            Placed::Usable(path) => tmux = Some(path),
            Placed::Failed(reason) => tmux_failed = Some(reason),
            Placed::Nothing => {
                if let Ok(path) = agent_interface_tmux::connection::tmux_binary() {
                    (tmux, tmux_refused) = usable_tmux(path);
                }
            }
        }
        // "Try again" looks for Homebrew's tmux from the app's own PATH, not the
        // login shell's: a Homebrew that only the shell knows wouldn't help.
        let app_path = std::env::var("PATH").unwrap_or_default();
        let brew = tmux_failed
            .as_ref()
            .is_some_and(|reason| brew_helps(reason, &app_path));
        let mut probe = Self {
            found,
            path_env,
            tmux,
            tmux_refused,
            tmux_failed,
            brew,
            core: Core::NotSetUp,
            joined: None,
            own: Vec::new(),
            #[cfg(test)]
            core_dir: None,
        };
        // The same executable and PATH a second login shell would find.
        probe.ask();
        probe
    }

    /// Ask the Agent Interface Core this check found how it stands. Blocks for a
    /// moment; call off the UI thread.
    pub(super) fn ask(&mut self) {
        let client = self.client();
        let items = client.as_ref().map(|client| client.list(&|| true));
        (self.joined, self.own) = match &items {
            Some(Ok(items)) => (only_joined(items), own(items)),
            _ => Default::default(),
        };
        self.core = match (client, items) {
            (Some(client), Some(items)) => standing(&client, items, None),
            _ => Core::NotSetUp,
        };
    }

    /// Whether this check found the profile `id` to go on with.
    pub(super) fn lists(&self, id: &str) -> bool {
        self.own
            .iter()
            .chain(&self.joined)
            .any(|listed| listed == id)
    }

    /// The profile `id` was removed after this check.
    pub(super) fn forget(&mut self, id: &str) {
        self.own.retain(|own| own != id);
        if self.joined.as_deref() == Some(id) {
            self.joined = None;
        }
        if self.own.is_empty() && self.joined.is_none() {
            self.core = Core::NoProfile;
        }
    }

    /// A profile client for the Agent Interface Core CLI this check found, with its PATH.
    pub fn client(&self) -> Option<crate::profiles::Client> {
        let executable = self.path("agent-interface")?.clone();
        let client = crate::profiles::Client::new(executable, self.path_env.clone().into()).ok()?;
        #[cfg(test)]
        if let Some(dir) = &self.core_dir {
            return Some(client.with_core_dir(dir));
        }
        Some(client)
    }

    /// Where a terminal finds this command, if it does.
    pub fn path(&self, command: &str) -> Option<&PathBuf> {
        self.found
            .iter()
            .find(|(name, _)| *name == command)
            .map(|(_, path)| path)
    }

    #[cfg(test)]
    pub(in crate::desktop) fn for_test(
        path_env: impl Into<String>,
        found: Vec<(&'static str, PathBuf)>,
        tmux: Option<PathBuf>,
        core: Core,
    ) -> Self {
        Self {
            path_env: path_env.into(),
            found,
            tmux,
            tmux_refused: None,
            tmux_failed: None,
            brew: false,
            core,
            joined: None,
            own: Vec::new(),
            core_dir: None,
        }
    }
}

/// Whether Homebrew is here and can cure that the app's tmux failed for `reason`.
fn brew_helps(reason: &str, path_env: &str) -> bool {
    reason != own_tmux::DISK_FULL && super::install::find("brew", path_env).is_some()
}

/// The tmux at `path` if terminals can use its version, else why not.
fn usable_tmux(path: PathBuf) -> (Option<PathBuf>, Option<String>) {
    match agent_interface_tmux::preflight::check_executable(&path) {
        Ok(_) => (Some(path), None),
        Err(error) => (None, Some(error.to_string())),
    }
}

fn current_exe_canonical() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|path| std::fs::canonicalize(path).ok())
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
}

const LEGACY_DESKTOP_MARKER: &str = "io.github.eandualem.agent-interface";

fn has_legacy_desktop_marker(marker: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(marker) else {
        return false;
    };
    if !meta.file_type().is_file() || meta.len() > 256 {
        return false;
    }
    std::fs::read_to_string(marker)
        .is_ok_and(|content| content.trim_end_matches(['\r', '\n']) == LEGACY_DESKTOP_MARKER)
}

/// Recognize a pre-0.5.0 desktop installation binary (`agent-interface` inside
/// its installer-owned Linux `bin/` or macOS `Contents/MacOS/` layout).
fn is_legacy_desktop_binary(resolved: &Path) -> bool {
    if resolved
        .file_name()
        .is_none_or(|name| name != "agent-interface")
    {
        return false;
    }
    let Some(parent) = resolved.parent() else {
        return false;
    };
    let Some(grandparent) = parent.parent() else {
        return false;
    };
    match parent.file_name().and_then(|name| name.to_str()) {
        Some("bin") => has_legacy_desktop_marker(&grandparent.join("INSTALLER")),
        Some("MacOS") => {
            grandparent
                .file_name()
                .is_some_and(|name| name == "Contents")
                && has_legacy_desktop_marker(&grandparent.join("Resources/INSTALLER"))
        }
        _ => false,
    }
}

fn not_desktop(candidate: &Path, self_exe: Option<&Path>) -> bool {
    if !candidate.is_absolute() {
        return false;
    }
    let Ok(resolved) = std::fs::canonicalize(candidate) else {
        return false;
    };
    if resolved
        .file_name()
        .is_some_and(|name| name == "agent-interface-desktop")
        || is_legacy_desktop_binary(&resolved)
    {
        return false;
    }
    self_exe.is_none_or(|self_exe| resolved != self_exe)
}

/// Prefer the managed Core CLI (`~/.local/bin/agent-interface`, or Core's
/// managed `bin/agent-interface`), falling back to discovered PATH candidates,
/// and rejecting any path that resolves to this desktop binary itself.
fn resolve_core_cli(
    home: Option<&Path>,
    discovered: &[(&'static str, PathBuf)],
    self_exe: Option<&Path>,
) -> Option<PathBuf> {
    let core_dir = std::env::var_os("AGENT_INTERFACE_CORE_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let xdg_data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    resolve_core_cli_with(
        home,
        core_dir.as_deref(),
        xdg_data_home.as_deref(),
        discovered,
        self_exe,
    )
}

fn resolve_core_cli_with(
    home: Option<&Path>,
    core_dir_env: Option<&Path>,
    xdg_data_home_env: Option<&Path>,
    discovered: &[(&'static str, PathBuf)],
    self_exe: Option<&Path>,
) -> Option<PathBuf> {
    let mut managed = Vec::new();
    if let Some(home) = home {
        managed.push(home.join(".local/bin/agent-interface"));
    }
    let core_dir = core_dir_env
        .filter(|path| path.is_absolute())
        .map(Path::to_path_buf)
        .or_else(|| {
            xdg_data_home_env
                .filter(|path| path.is_absolute())
                .map(|data| data.join("agent-interface-core"))
        })
        .or_else(|| home.map(|home| home.join(".local/share/agent-interface-core")));
    if let Some(core_dir) = core_dir {
        managed.push(core_dir.join("bin/agent-interface"));
    }
    for candidate in managed {
        if is_executable_file(&candidate) && not_desktop(&candidate, self_exe) {
            return Some(candidate);
        }
    }
    discovered
        .iter()
        .filter(|(name, _)| *name == "agent-interface")
        .map(|(_, path)| path)
        .find(|path| is_executable_file(path) && not_desktop(path, self_exe))
        .cloned()
}

/// Ask the user's login shell, as a new terminal pane would, so tools added
/// to PATH in shell startup files are found even when the app was opened
/// from the Dock with launchd's short PATH.
fn shell_lookup() -> Option<(Vec<(&'static str, PathBuf)>, String)> {
    let shell = std::env::var_os("SHELL")
        .filter(|shell| !shell.is_empty())
        .unwrap_or_else(|| "/bin/sh".into());
    let script = format!(
        "for c in {}; do printf '{MARK}\\t%s\\t%s\\n' \"$c\" \"$(command -v \"$c\" 2>/dev/null)\"; done",
        COMMANDS.join(" ")
    ) + "\nprintf '@@agent-interface-path\t%s\n' \"$PATH\"";
    // Output goes to a file, not a pipe: a background process started by a
    // startup file can keep a pipe open forever, but cannot stop a file read.
    let file = tempfile::tempfile().ok()?;
    let mut child = probe_command(&shell, &script)
        .stdin(Stdio::null())
        .stdout(file.try_clone().ok()?)
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + SHELL_LIMIT;
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    // Positional reads leave the shared file offset alone, so a process still
    // writing cannot overwrite our lines or skip the reader past them.
    let mut bytes = vec![0; OUTPUT_LIMIT];
    let mut length = 0;
    while length < bytes.len() {
        match file.read_at(&mut bytes[length..], length as u64) {
            Ok(0) => break,
            Ok(read) => length += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
    bytes.truncate(length);
    // Startup-file noise need not be UTF-8; our lines are.
    let output = String::from_utf8_lossy(&bytes);
    let found = parse(&output);
    // A shell that printed nothing of ours did not run the script.
    let path_env = output
        .lines()
        .find_map(|line| line.strip_prefix("@@agent-interface-path\t"))?
        .to_owned();
    output.contains(MARK).then_some((found, path_env))
}

/// Let the login shell initialize PATH, then parse the probe with POSIX sh.
/// C shells request login mode through argv[0]; their -l must stand alone.
fn probe_command(shell: &std::ffi::OsStr, script: &str) -> Command {
    let mut command = Command::new(shell);
    let name = std::path::Path::new(shell)
        .file_name()
        .and_then(|name| name.to_str());
    if matches!(name, Some("csh" | "tcsh")) {
        command
            .arg0(format!("-{}", name.unwrap()))
            .args(["-i", "-c"]);
    } else {
        command.args(["-l", "-i", "-c"]);
    }
    command
        .env("AGENT_INTERFACE_PROBE", script)
        .arg("exec /bin/sh -c \"$AGENT_INTERFACE_PROBE\"");
    command
}

/// Our marked lines from the shell's output; startup-file noise is ignored.
fn parse(output: &str) -> Vec<(&'static str, PathBuf)> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = line.strip_prefix(MARK)?.strip_prefix('\t')?.splitn(2, '\t');
            let name = fields.next()?;
            let path = fields.next()?.trim();
            let command = COMMANDS.iter().find(|command| **command == name)?;
            path.starts_with('/')
                .then(|| (*command, PathBuf::from(path)))
        })
        .collect()
}

/// Keep the shell's precedence, but also find tools installed while the app
/// was open. Some login profiles do not source the installer's shell rc file.
/// Use this same PATH for provider discovery and the submitted setup request. It
/// is kept, so it names the usual folders before they are there ([`can_come`]).
pub(super) fn path_lookup(
    path_env: &str,
    home: Option<&Path>,
    self_exe: Option<&Path>,
) -> (Vec<(&'static str, PathBuf)>, String) {
    let mut directories: Vec<PathBuf> = std::env::split_paths(path_env).collect();
    let mut extra = Vec::new();
    if let Some(home) = home {
        extra.extend([home.join(".local/bin"), home.join(".opencode/bin")]);
    }
    extra.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    for directory in extra {
        if (directory.is_dir() || can_come(&directory))
            && !directories.contains(&directory)
            && directory.to_str().is_some_and(|path| !path.contains(':'))
        {
            directories.push(directory);
        }
    }
    let path_env = std::env::join_paths(&directories)
        .ok()
        .and_then(|path| path.into_string().ok())
        .unwrap_or_else(|| path_env.to_owned());
    let found = COMMANDS
        .iter()
        .filter_map(|command| {
            directories
                .iter()
                .map(|directory| directory.join(command))
                .find(|path| {
                    is_executable_file(path)
                        && (*command != "agent-interface" || not_desktop(path, self_exe))
                })
                .map(|path| (*command, path))
        })
        .collect();
    (found, path_env)
}

/// Whether the missing `directory` can still be made. Agent Interface Core refuses
/// every start in a sandbox over a PATH with a folder it can't follow: so not
/// where a file, a link to nowhere or a folder that can't be listed or entered is
/// in the way.
fn can_come(directory: &Path) -> bool {
    // Homebrew has that folder on a Mac alone.
    if !cfg!(target_os = "macos") && directory.starts_with("/opt/homebrew") {
        return false;
    }
    let missing = |part: &Path| {
        let found = part.symlink_metadata();
        found.is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    };
    let nearest = directory.ancestors().find(|part| !missing(part));
    nearest.is_some_and(|part| part.read_dir().is_ok())
}

/// Whether `profile`, else the first profile Agent Interface Core serves,
/// answers, read through its verified connection with a client already found,
/// so the login shell is not asked again. Blocks for a moment; call off the UI
/// thread.
pub fn answers(client: Option<crate::profiles::Client>, profile: Option<&str>) -> Core {
    match client {
        Some(client) => standing(&client, client.list(&|| true), profile),
        None => Core::NotSetUp,
    }
}

/// The profile this computer joined, where every one it has is at home on
/// another: the one served, else the first.
fn only_joined(items: &[Item]) -> Option<String> {
    let away = |item: &Item| item.home == Some(false);
    let served = items.iter().find(|item| item.state == State::Ready);
    let joined = served.or(items.first())?;
    items.iter().all(away).then(|| joined.profile_id.clone())
}

/// The profiles this computer is the home of, or may be where Core doesn't say, in
/// the order Core chooses the one it keeps: one it serves first, then by ID.
fn own(items: &[Item]) -> Vec<String> {
    let own = items.iter().filter(|item| item.home != Some(false));
    let mut own: Vec<_> = own
        .map(|item| (item.state != State::Ready, item.profile_id.clone()))
        .collect();
    own.sort();
    own.into_iter().map(|(_, id)| id).collect()
}

/// [`answers`], from the listing already read.
fn standing(
    client: &crate::profiles::Client,
    listed: Result<Vec<Item>, crate::profiles::Error>,
    profile: Option<&str>,
) -> Core {
    const UNANSWERED: &str = "The first serving profile is not answering";
    let live = || true;
    let items = match listed {
        Ok(items) => items,
        Err(
            error @ crate::profiles::Error::Profile(
                agent_interface_roster::profiles::Error::Earlier
                | agent_interface_roster::profiles::Error::Unsupported,
            ),
        ) => {
            return Core::Outdated(super::super::profile_picker::message(&error).into());
        }
        Err(_) => return Core::ListUnavailable,
    };
    let served = items.iter().find(|item| match profile {
        Some(id) => item.profile_id == id,
        None => item.state == State::Ready,
    });
    let Some(served) = served else {
        return match profile {
            Some(_) => Core::Gone,
            None if items.is_empty() => Core::NoProfile,
            None => Core::NotSetUp,
        };
    };
    if served.state != State::Ready {
        // Core gives no reason for one that is locked without Pro.
        let reason = match served.state {
            State::Locked => Some(Feature::InactiveProfile.needs_pro().to_owned()),
            _ => served.reason.clone(),
        };
        return Core::Failed(
            reason.unwrap_or_else(|| {
                "Agent Interface Core isn\u{2019}t serving this profile.".into()
            }),
        );
    }
    let connected = client
        .show(&served.profile_id, &live)
        .ok()
        .map(|profile| profile.connect());
    let roster = match connected {
        Some(Err(
            error @ (agent_interface_roster::profiles::Error::Outdated(_)
            | agent_interface_roster::profiles::Error::VersionUnknown
            | agent_interface_roster::profiles::Error::Unsupported),
        )) => {
            let error = crate::profiles::Error::Profile(error);
            return Core::Outdated(super::super::profile_picker::message(&error).into());
        }
        connected => connected
            .and_then(Result::ok)
            .and_then(|connection| connection.roster().ok()),
    };
    match roster {
        Some(_) => Core::Running,
        None => Core::Unreachable(UNANSWERED),
    }
}

/// The service's own sentence on why it does not serve `saved`, the first
/// profile made before, when it lists that profile as failed. With nothing
/// saved and none served, the first failed profile's. Blocks for a moment;
/// call off the UI thread.
pub fn saved_failure(
    client: Option<crate::profiles::Client>,
    saved: Option<&str>,
) -> Option<String> {
    let client = client?;
    let Some(saved) = saved else {
        let items = client.list(&|| true).ok()?;
        // With a profile served, its failed neighbours don't explain setup.
        if items.iter().any(|item| item.state == State::Ready) {
            return None;
        }
        let item = items.into_iter().find(|item| item.state == State::Failed)?;
        tracing::warn!(event = "first_profile_not_served", profile_id = %item.profile_id, code = ?item.failure, "First profile not served");
        return item.reason;
    };
    let profile = client.show(saved, &|| true).ok()?;
    let item = profile.item();
    if item.state != State::Failed {
        return None;
    }
    // The stable code and the profile go to the log; the sentence never does.
    tracing::warn!(event = "first_profile_not_served", profile_id = %item.profile_id, code = ?item.failure, "First profile not served");
    item.reason.clone()
}

/// The PATH a new terminal has: the login shell's, plus the usual install
/// folders. Blocks for up to a few seconds; call off the UI thread.
pub fn login_path() -> String {
    let path_env = shell_lookup()
        .map(|(_, path_env)| path_env)
        .unwrap_or_else(|| std::env::var("PATH").unwrap_or_default());
    let home = std::env::var_os("HOME").map(PathBuf::from);
    path_lookup(&path_env, home.as_deref(), None).1
}

/// `path_env` for a tool's installer: without the folders that aren't there. An
/// installer names its own folder in the shell's startup files only where the
/// PATH lacks it.
pub fn installer_path(path_env: &str) -> String {
    let there = std::env::split_paths(path_env).filter(|folder| folder.is_dir());
    std::env::join_paths(there)
        .ok()
        .and_then(|path| path.into_string().ok())
        .unwrap_or_else(|| path_env.to_owned())
}

/// Resolve only the provider executable; never probe ambient provider content.
pub(in crate::desktop) fn profile_client() -> Option<crate::profiles::Client> {
    let (mut found, path_env) =
        shell_lookup().unwrap_or_else(|| (Vec::new(), std::env::var("PATH").unwrap_or_default()));
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let self_exe = current_exe_canonical();
    let (fallback, path_env) = path_lookup(&path_env, home.as_deref(), self_exe.as_deref());
    found.extend(fallback);
    let executable = resolve_core_cli(home.as_deref(), &found, self_exe.as_deref())?;
    crate::profiles::Client::new(executable, path_env.into()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn homebrew_is_offered_where_it_is_and_the_disk_has_room() {
        let dir = tempfile::tempdir().unwrap();
        crate::desktop::tests::write_test_script(dir.path(), "brew", "#!/bin/sh\n");
        let path = dir.path().to_str().unwrap();
        assert!(brew_helps("It doesn't run.", path));
        assert!(!brew_helps(own_tmux::DISK_FULL, path));
    }

    #[test]
    fn a_tmux_too_old_for_terminals_counts_as_missing_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        for (version, usable) in [("3.4", true), ("3.3a", false)] {
            let tmux = crate::desktop::tests::write_test_script(
                dir.path(),
                "tmux",
                &format!("#!/bin/sh\necho 'tmux {version}'\n"),
            );
            let (path, refused) = usable_tmux(tmux);
            assert_eq!(path.is_some(), usable, "{version}");
            assert_eq!(
                refused.is_some_and(|why| why.contains("tmux 3.3a detected")),
                !usable
            );
        }
    }

    #[test]
    fn parse_keeps_only_marked_absolute_paths_for_known_commands() {
        let output = format!(
            "Welcome back!\n{MARK}\tgit\t/usr/bin/git\n{MARK}\tgh\t\n\
             {MARK}\tcodex\tcodex: aliased to x\n{MARK}\ttmux\t/bin/tmux\n{MARK}\tunknown\t/bin/x\n\
             {MARK}\tclaude\t/Users/me/.local/bin/claude\n"
        );
        assert_eq!(
            parse(&output),
            vec![
                ("git", PathBuf::from("/usr/bin/git")),
                ("claude", PathBuf::from("/Users/me/.local/bin/claude")),
            ]
        );
    }

    #[test]
    fn resolve_core_cli_prefers_managed_path_and_rejects_self() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let managed = home.join(".local/bin/agent-interface");
        let other = root.path().join("other/agent-interface");
        std::fs::create_dir_all(managed.parent().unwrap()).unwrap();
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        for path in [&managed, &other] {
            std::fs::write(path, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let discovered = vec![("agent-interface", other.clone())];
        // Managed CLI wins over PATH.
        assert_eq!(
            resolve_core_cli_with(Some(&home), None, None, &discovered, None),
            Some(managed.clone())
        );
        // When managed CLI points to self, it is rejected and fallback is used.
        let managed_canon = std::fs::canonicalize(&managed).unwrap();
        assert_eq!(
            resolve_core_cli_with(Some(&home), None, None, &discovered, Some(&managed_canon)),
            Some(other.clone())
        );
        // When the only candidate is self, resolution returns None.
        let other_canon = std::fs::canonicalize(&other).unwrap();
        assert_eq!(
            resolve_core_cli_with(None, None, None, &discovered, Some(&other_canon)),
            None
        );
    }

    #[test]
    fn path_lookup_skips_desktop_symlink_and_finds_later_core_cli() {
        let root = tempfile::tempdir().unwrap();
        let desktop_bin = root.path().join("app/agent-interface-desktop");
        let first_dir = root.path().join("first");
        let second_dir = root.path().join("second");
        std::fs::create_dir_all(desktop_bin.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&first_dir).unwrap();
        std::fs::create_dir_all(&second_dir).unwrap();
        std::fs::write(&desktop_bin, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&desktop_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let self_link = first_dir.join("agent-interface");
        std::os::unix::fs::symlink(&desktop_bin, &self_link).unwrap();
        let core_cli = second_dir.join("agent-interface");
        std::fs::write(&core_cli, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&core_cli, std::fs::Permissions::from_mode(0o755)).unwrap();

        let self_canon = std::fs::canonicalize(&desktop_bin).unwrap();
        let path_env = format!("{}:{}", first_dir.display(), second_dir.display());
        let (found, _) = path_lookup(&path_env, None, Some(&self_canon));
        let cli = found
            .iter()
            .find(|(name, _)| *name == "agent-interface")
            .map(|(_, path)| path.clone());
        assert_eq!(cli, Some(core_cli.clone()));
        assert_eq!(
            resolve_core_cli_with(None, None, None, &found, Some(&self_canon)),
            Some(core_cli.clone())
        );

        // Even when a symlink points to a *different* agent-interface-desktop
        // binary (not self_exe), both managed and PATH discovery reject it.
        let home = root.path().join("home");
        let managed = home.join(".local/bin/agent-interface");
        std::fs::create_dir_all(managed.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&desktop_bin, &managed).unwrap();
        let other_self = root.path().join("other-self/agent-interface-desktop");
        let (found_other, _) = path_lookup(&path_env, None, Some(&other_self));
        assert_eq!(
            resolve_core_cli_with(Some(&home), None, None, &found_other, Some(&other_self)),
            Some(core_cli.clone())
        );
        assert_eq!(
            resolve_core_cli_with(Some(&home), None, None, &found_other, None),
            Some(core_cli)
        );
    }

    #[test]
    fn a_missing_folder_with_something_else_in_its_way_is_left_out() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(".local"), "").unwrap();
        std::os::unix::fs::symlink("nowhere", home.path().join(".opencode")).unwrap();
        let (_, path) = path_lookup("/usr/bin", Some(home.path()), None);
        assert!(!path.contains(home.path().to_str().unwrap()), "{path}");
    }

    #[test]
    fn a_missing_folder_below_one_that_cannot_be_followed_is_left_out() {
        let home = tempfile::tempdir().unwrap();
        // Entered but not listed, and listed but not entered.
        let above = [(".local", 0o311), (".opencode", 0o600)];
        let set = |name: &str, mode| {
            let mode = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(home.path().join(name), mode).unwrap();
        };
        for (name, mode) in above {
            std::fs::create_dir(home.path().join(name)).unwrap();
            set(name, mode);
        }
        let (_, path) = path_lookup("/usr/bin", Some(home.path()), None);
        for (name, _) in above {
            set(name, 0o700);
        }
        assert!(!path.contains(home.path().to_str().unwrap()), "{path}");
    }

    #[test]
    fn an_installer_gets_no_folder_that_is_not_there() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join(".opencode/bin");
        let named = |path: &str| std::env::split_paths(path).any(|part| part == folder);
        for there in [false, true] {
            if there {
                std::fs::create_dir_all(&folder).unwrap();
            }
            let (_, path) = path_lookup("/usr/bin", Some(home.path()), None);
            assert!(named(&path), "{path}");
            assert_eq!(named(&installer_path(&path)), there, "{path}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn homebrews_folder_of_a_mac_is_left_out_on_linux() {
        let (_, path) = path_lookup("/usr/bin", None, None);
        let there = Path::new("/opt/homebrew/bin").is_dir();
        assert_eq!(path.contains("/opt/homebrew"), there, "{path}");
    }

    #[test]
    fn discovery_skips_legacy_v042_desktop_launcher_and_selects_core_cli() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        // Pre-0.5.0 Linux layout: ~/.local/bin/agent-interface -> ~/.local/lib/agent-interface/bin/agent-interface
        let legacy_root = home.join(".local/lib/agent-interface");
        let legacy_bin = legacy_root.join("bin/agent-interface");
        let legacy_link = home.join(".local/bin/agent-interface");
        let core_dir = root.path().join("core-data");
        let core_cli = core_dir.join("bin/agent-interface");
        for path in [&legacy_bin, &core_cli] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            legacy_root.join("INSTALLER"),
            "io.github.eandualem.agent-interface\n",
        )
        .unwrap();
        std::fs::create_dir_all(legacy_link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&legacy_bin, &legacy_link).unwrap();

        // Managed resolution skips the legacy ~/.local/bin/agent-interface launcher
        // and picks Core's managed bin/agent-interface.
        assert_eq!(
            resolve_core_cli_with(Some(&home), Some(&core_dir), None, &[], None),
            Some(core_cli.clone())
        );

        // PATH lookup also skips ~/.local/bin/agent-interface and picks a later Core CLI.
        let later_dir = root.path().join("later");
        let later_cli = later_dir.join("agent-interface");
        std::fs::create_dir_all(&later_dir).unwrap();
        std::fs::write(&later_cli, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&later_cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path_env = format!(
            "{}:{}",
            legacy_link.parent().unwrap().display(),
            later_dir.display()
        );
        let (found, _) = path_lookup(&path_env, Some(&home), None);
        assert_eq!(
            resolve_core_cli_with(Some(&home), None, None, &found, None),
            Some(later_cli)
        );

        // Legacy macOS layout is also rejected.
        let mac_app = root.path().join("Agent Interface.app/Contents");
        let mac_bin = mac_app.join("MacOS/agent-interface");
        std::fs::create_dir_all(mac_bin.parent().unwrap()).unwrap();
        std::fs::create_dir_all(mac_app.join("Resources")).unwrap();
        std::fs::write(&mac_bin, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&mac_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            mac_app.join("Resources/INSTALLER"),
            "io.github.eandualem.agent-interface\n",
        )
        .unwrap();
        assert!(!not_desktop(&mac_bin, None));
        assert!(not_desktop(&core_cli, None));
    }
}
