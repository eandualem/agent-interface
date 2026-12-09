//! Control-mode stdin writer thread and reply-ownership queue for [`super`].

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use agent_interface_tmux::control::PaneId;

use super::Shared;

/// How long an input write waits behind the control client's pipe. Tests
/// that let it run out wait less, because the time itself is not the claim.
const INPUT_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(3)
} else {
    crate::seed::TIMEOUT
};

#[derive(Clone, Copy)]
pub(super) enum ReplyOwner {
    Input(PaneId),
    Recovery,
    GeometrySubscription,
    SourceSubscription,
    Size,
    GuardedSize,
    Colors,
}

pub(super) struct Control {
    pub(super) commands: mpsc::Sender<WriteRequest>,
    pub(super) pending: Mutex<VecDeque<ReplyOwner>>,
}

pub(super) enum WriteRequest {
    Command {
        line: String,
        owner: ReplyOwner,
        sent: Option<mpsc::Sender<io::Result<()>>>,
    },
    Close,
}

impl Control {
    pub(super) fn send(&self, line: &str, owner: ReplyOwner) -> io::Result<()> {
        let (sent, received) = mpsc::channel();
        let wait = matches!(owner, ReplyOwner::Input(_));
        self.commands
            .send(WriteRequest::Command {
                line: line.into(),
                owner,
                sent: wait.then_some(sent),
            })
            .map_err(|_| io::Error::other("the client is detached"))?;
        if wait {
            received
                .recv_timeout(INPUT_TIMEOUT)
                .map_err(|error| match error {
                    mpsc::RecvTimeoutError::Timeout => io::Error::new(
                        io::ErrorKind::TimedOut,
                        "timed out writing to the control client",
                    ),
                    mpsc::RecvTimeoutError::Disconnected => {
                        io::Error::other("the control writer exited")
                    }
                })??;
        }
        Ok(())
    }
}

// Writes must not block the terminal worker: while a large input fills the
// client's pipe, that worker still drains output and command replies.
pub(super) fn write_commands(
    mut stdin: impl Write,
    requests: mpsc::Receiver<WriteRequest>,
    control: &Control,
    shared: &Shared,
    session: Option<u32>,
) {
    let mut sized = false;
    while let Ok(WriteRequest::Command { line, owner, sent }) = requests.recv() {
        if shared.lock().cancelled {
            break;
        }
        control
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(owner);
        let result = stdin
            .write_all(line.as_bytes())
            .and_then(|()| {
                if matches!(owner, ReplyOwner::GuardedSize) {
                    // list-commands has no after hook. A user hook must not hold
                    // the control queue behind our internal reply boundary.
                    writeln!(stdin, "list-commands -F {SIZE_COMPLETE} list-commands")
                } else {
                    Ok(())
                }
            })
            .and_then(|()| stdin.flush());
        let failed = result.is_err();
        if let Err(error) = &result {
            shared
                .lock()
                .transport_failure
                .get_or_insert_with(|| format!("writing to control client: {error}"));
            shared.changed.notify_all();
        }
        if let Some(sent) = sent {
            let _ = sent.send(result);
        }
        if !failed && matches!(owner, ReplyOwner::Size | ReplyOwner::GuardedSize) {
            sized = true;
        }
        if failed {
            // Closing stdin ends the reader. Let the worker drain its final
            // output. The UI can also report the retained write error.
            break;
        }
    }
    // Keep stdin open until tmux processes the restore and the following detach.
    // Shutdown already bounds how long the owned process can take to exit.
    let default = shared.lock().agent_default;
    if sized && let (Some(session), Some(size)) = (session, default) {
        let line = release_agent_size(session, size);
        if writeln!(stdin, "{line}detach-client")
            .and_then(|()| stdin.flush())
            .is_ok()
        {
            let _wait = shared
                .changed
                .wait_timeout_while(shared.lock(), Duration::from_secs(1), |state| {
                    !state.detached
                })
                .unwrap_or_else(|e| e.into_inner());
        }
    }
}

/// Restore while still participating, then withdraw. A sizing client in an
/// unrelated session can otherwise prevent tmux from recalculating this window.
// if-shell and each command in its chosen branch produce separate control replies.
pub(super) const SIZE_COMPLETE: &str = "agent-interface-size-complete";

pub(super) fn release_agent_size(session: u32, (cols, rows): (u16, u16)) -> String {
    format!(
        "if-shell -F '#{{==:#{{session_id}},${session}}}' {{ refresh-client -C {cols}x{rows} ; refresh-client -f ignore-size -C {cols}x{rows} }}\n"
    )
}
