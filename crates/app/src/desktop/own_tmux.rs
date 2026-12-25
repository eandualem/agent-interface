//! Puts the tmux in the app's package in its place, for a computer without one.

use std::path::PathBuf;

/// Once at each start, so an update brings its tmux too. Runs on a worker, and
/// no pane waits for it.
pub(super) fn bring(cx: &gpui::App) {
    let work = async {
        let Some(carried) = carried() else {
            return;
        };
        match agent_interface_tmux::own::bring(&carried) {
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

/// `Contents/Helpers/tmux` of the bundle that runs. Elsewhere no such file exists.
fn carried() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?.canonicalize().ok()?;
    Some(program.parent()?.parent()?.join("Helpers/tmux"))
}
