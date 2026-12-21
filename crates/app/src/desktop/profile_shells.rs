//! The shells a profile opens for its workspace's panes end with their panes.
//!
//! A pane in a profile's workspace with nothing attached runs the shell the
//! profile opened for it, `shell-<pane id>` on the profile's tmux server
//! (`POST /api/profile/shells`). A pane detached and given another session
//! or a view keeps its ID, and its shell runs on, so any closed pane may hold
//! one. Once the pane is gone from the saved layout the app asks the service
//! to end it (`DELETE /api/profile/shells/{id}`, also answered when there is
//! none); the app never kills a session itself.

use std::{path::Path, process::Command};

use agent_interface_model::Layout;

/// Those of `ids` no pane in `layout` holds: a pane closed here, not one
/// that moved to another tab, and not a shell another pane is attached to.
pub(super) fn released(layout: &Layout, ids: Vec<String>) -> Vec<String> {
    let held = |id: &String| {
        let session = format!("shell-{id}");
        layout.workspaces.iter().any(|space| {
            space.tabs.iter().any(|tab| {
                tab.tree.leaves().iter().any(|leaf| {
                    &leaf.id == id
                        || leaf
                            .attachment
                            .as_ref()
                            .is_some_and(|a| a.session == session)
                })
            })
        })
    };
    ids.into_iter().filter(|id| !held(id)).collect()
}

/// Whether a command runs in the foreground of one of the shells `ids` on
/// the tmux server at `socket`, so ending it could lose work. A shell tmux
/// says is not there has nothing to lose; one that cannot be read counts as
/// running. Runs on an I/O worker.
pub(super) fn running(socket: &Path, ids: &[String]) -> bool {
    ids.iter().any(|id| {
        match agent_interface_tmux::discovery::live_pane_pids(socket, &format!("shell-{id}")) {
            Ok(pids) => pids.iter().any(|pid| !shell_in_foreground(pid)),
            Err(_) => true,
        }
    })
}

/// Whether the terminal of the process `pid` has that process's own group
/// in the foreground: the shell waits at its prompt.
fn shell_in_foreground(pid: &str) -> bool {
    let Ok(read) = Command::new("ps")
        .args(["-o", "tpgid=", "-p", pid])
        .output()
    else {
        return false;
    };
    String::from_utf8_lossy(&read.stdout).trim() == pid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_shell_no_pane_holds_any_longer_is_released() {
        let mut model = Layout::initial("/".into());
        model.add_tab(None, "/".into(), true);
        // A pane in another tab, or one moved there, still holds its shell.
        let kept = model.workspaces[0].tabs[0].tree.leaves()[0].id.clone();
        let closed = "0123456789ab".to_owned();
        assert_eq!(
            released(&model, vec![kept, closed.clone()]),
            std::slice::from_ref(&closed)
        );
        // A pane attached to the closed pane's shell still holds it.
        assert!(model.attach(Some(agent_interface_model::Attachment {
            session: format!("shell-{closed}"),
            remote_profile: None,
            source_socket: None,
        })));
        assert!(released(&model, vec![closed]).is_empty());
    }

    #[test]
    fn dead_remain_on_exit_shell_pane_is_not_counted_as_running() {
        use std::time::{Duration, Instant};

        let server = agent_interface_test_support::TmuxServer::start().unwrap();
        server
            .run(&["set-option", "-g", "remain-on-exit", "on"])
            .unwrap();
        server
            .run(&[
                "new-session",
                "-d",
                "-s",
                "shell-0123456789ab",
                "/bin/sh",
                "-c",
                "exit 0",
            ])
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let dead = server
                .run(&[
                    "display-message",
                    "-p",
                    "-t",
                    "=shell-0123456789ab:",
                    "#{pane_dead}",
                ])
                .unwrap();
            if dead.trim() == "1" {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for remain-on-exit pane to die"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let socket = server.socket().unwrap();
        assert!(
            !running(socket.as_path(), &["0123456789ab".into()]),
            "dead remain-on-exit shell pane must not be counted as running"
        );
    }
}
