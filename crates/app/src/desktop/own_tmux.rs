//! Puts the tmux in the app's package in its place, for a computer without one,
//! and says in a person's words why that failed.

use agent_interface_tmux::{own, own::Failure, preflight::check_executable};
use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

/// The first Agent Interface Core that looks for a tmux where the app puts its own.
const CORE_LOOKS_SINCE: (u32, u32, u32) = (0, 5, 6);

/// Said instead of Core's own words where it cannot find the app's tmux.
pub(super) const CORE_TOO_OLD: &str = "This Agent Interface Core is too old for the tmux that comes with the app. Update it by running the installer again, or install tmux with Homebrew (brew.sh), then try again.";

/// The one reason that another tmux would not cure.
pub(super) const DISK_FULL: &str = "The disk is full. Free some space, then try again.";

/// What Agent Interface Core 0.5.5 says where it finds no tmux.
#[cfg(test)]
pub(super) const NO_TMUX: &str = "tmux is not on PATH. Install tmux 3.4 or later and try again.";

/// What became of the package's tmux, as first run looks for one.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Placed {
    /// The package has none, as on Linux.
    Nothing,
    /// The tmux that terminals will use: the person's own, or the app's.
    Usable(PathBuf),
    /// There is none to use, and why, in sentences.
    Failed(String),
}

/// Once at each start, so an update brings its tmux too. Runs on a worker, and
/// no pane waits for it.
pub(super) fn bring(cx: &gpui::App) {
    let work = async {
        let Some(carried) = carried() else {
            return;
        };
        match own::bring(&carried) {
            Ok(None) => {}
            Ok(Some(version)) => {
                tracing::info!(event = "own_tmux_placed", %version, "The app's tmux is in place");
            }
            Err(error) => {
                tracing::warn!(event = "own_tmux_not_placed", %error, "Could not put the app's tmux in place");
            }
        }
    };
    cx.background_executor().spawn(work).detach();
}

/// The same for first run, which goes on with what came of it. Waits for one
/// that is under way. Call on a worker.
pub(super) fn place() -> Placed {
    match carried() {
        Some(carried) => judged(
            own::bring(&carried),
            agent_interface_tmux::connection::tmux_binary(),
        ),
        None => Placed::Nothing,
    }
}

/// `Contents/Helpers/tmux` of the bundle that runs. Elsewhere no such file exists.
fn carried() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?.canonicalize().ok()?;
    Some(program.parent()?.parent()?.join("Helpers/tmux")).filter(|tmux| tmux.is_file())
}

/// What counts is whether there is a tmux to use now, not what `brought` says:
/// a file that was there already is not run again.
fn judged(brought: Result<Option<String>, Failure>, chosen: io::Result<PathBuf>) -> Placed {
    if let Ok(tmux) = chosen
        && check_executable(&tmux).is_ok()
    {
        return Placed::Usable(tmux);
    }
    Placed::Failed(match brought {
        Ok(_) => does_not_run("it gave no version"),
        Err(Failure::DoesNotRun(how)) => does_not_run(&how),
        Err(Failure::NotWritable(_)) => "Agent Interface couldn't put its tmux into ~/.local/lib/agent-interface-tools. Check that you may write there, then try again.".into(),
        Err(Failure::DiskFull(_)) => DISK_FULL.into(),
        Err(Failure::FolderInPlace) => "A folder stands where tmux belongs: ~/.local/lib/agent-interface-tools/tmux. Move it away, then try again.".into(),
        Err(Failure::Other(error)) => format!(
            "Agent Interface couldn't put its tmux in place: {}. Or install tmux with Homebrew (brew.sh), then try again.",
            sentence(&error.to_string())
        ),
    })
}

fn does_not_run(how: &str) -> String {
    format!(
        "The tmux that comes with Agent Interface doesn't run on this Mac: {}. Or install tmux with Homebrew (brew.sh), then try again.",
        sentence(how)
    )
}

/// The first line of what a program or the system said, without its full stop.
fn sentence(said: &str) -> &str {
    said.lines()
        .next()
        .unwrap_or_default()
        .trim_end_matches('.')
}

/// Whether Core's setup stopped only because it does not know where the app's
/// tmux lies. `code` and `message` are its answer, `tmux` is what terminals use.
pub(super) fn core_misses_ours(
    core: &Path,
    path_env: &str,
    code: &str,
    message: &str,
    tmux: Option<&Path>,
) -> bool {
    code == "runtime_missing"
        && message.contains("tmux")
        && tmux.is_some()
        && tmux == own::place().as_deref()
        && version(core, path_env).is_some_and(|version| version < CORE_LOOKS_SINCE)
}

/// What `agent-interface --version` says, such as "agent-interface 0.5.5".
fn version(core: &Path, path_env: &str) -> Option<(u32, u32, u32)> {
    let mut child = Command::new(core)
        .arg("--version")
        .env("PATH", path_env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    // Only one that hangs is still there to be stopped.
    let _ = child.kill();
    let output = child.wait_with_output().ok()?;
    let said = String::from_utf8(output.stdout).ok()?;
    let mut numbers = said
        .trim()
        .strip_prefix("agent-interface ")?
        .splitn(3, '.')
        .map(|number| number.parse().ok());
    Some((numbers.next()??, numbers.next()??, numbers.next()??))
}

#[cfg(test)]
mod tests;
