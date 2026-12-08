//! Capture buffers: reading a pane's captured text outside the control
//! connection.
//!
//! tmux writes a capture's text into the control connection unchanged, and a
//! line of it can match the line that ends tmux's reply. Recovery therefore
//! captures into named tmux buffers inside its command line, lists them there
//! with `list_command`, and a separate tmux client reads and deletes them
//! here (`ARCHITECTURE.md`). Only the exact names one line created are
//! read or deleted, never any other buffer.

use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::io;
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// The longest any one tmux command here may take.
const TIMEOUT: Duration = Duration::from_secs(3);

/// Room for tmux's error messages on top of the buffers' size.
const STDERR_LIMIT: usize = 64 * 1024;

/// Returns a prefix for the names of one line's buffers that no other line,
/// running instance or earlier instance with the same process ID uses.
pub fn prefix() -> String {
    static RANDOM: OnceLock<u64> = OnceLock::new();
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let random = *RANDOM.get_or_init(|| RandomState::new().hash_one(std::process::id()));
    format!(
        "agent-interface-{}-{random:016x}-{}-",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// The command that lists the buffers named with `prefix`, for a line to
/// run after its captures; [`sizes_in`] reads its reply. Listing in the line
/// saves running another tmux client.
pub(crate) fn list_command(prefix: &str) -> String {
    format!("list-buffers -F '{FORMAT}' -f '#{{m:{prefix}*,#{{buffer_name}}}}'")
}

/// Each buffer's size and name, as [`sizes_in`] reads them.
const FORMAT: &str = "#{buffer_size} #{buffer_name}";

/// Reads the buffers in `listed`, each a name and its listed size, on the
/// server at `socket`, in order, then deletes them, by `deadline`. A name
/// with no size reads as `None`: tmux creates no buffer for an empty
/// capture. After an error, some may be left for the caller to [`delete`].
pub fn take(
    socket: &Path,
    listed: &[(String, Option<usize>)],
    deadline: Instant,
) -> io::Result<Vec<Option<Vec<u8>>>> {
    let mut contents = Vec::with_capacity(listed.len());
    for (name, size) in listed {
        let Some(size) = *size else {
            contents.push(None);
            continue;
        };
        let timeout = left(deadline)?;
        contents.push(Some(read(socket, name, size, timeout)?));
    }
    Ok(contents)
}

/// Reads the buffer `name` of `size` bytes and deletes it. tmux writes one
/// buffer to standard output per command, and its exact bytes.
fn read(socket: &Path, name: &str, size: usize, timeout: Duration) -> io::Result<Vec<u8>> {
    let mut command = crate::connection::command(socket)?;
    // An unattached, non-control client receives exact bytes from show-buffer.
    // Unlike save-buffer, it does not invoke the user's after-save-buffer hook,
    // which may run external commands or block this private capture read.
    command.args(["show-buffer", "-b", name, ";", "delete-buffer", "-b", name]);
    let limit = size
        .checked_add(STDERR_LIMIT)
        .ok_or_else(|| io::Error::other("capture buffer too large"))?;
    let output = crate::discovery::capture_limited(command, timeout, limit)?;
    if output.status.success() && output.stdout.len() == size {
        Ok(output.stdout)
    } else {
        Err(io::Error::other("capture buffer could not be read"))
    }
}

/// Deletes those of the buffers named `names` that exist on the server at
/// `socket`, after a line that created them failed.
pub fn delete(socket: &Path, names: &[String]) -> io::Result<()> {
    let sizes = sizes(socket, names, TIMEOUT)?;
    let mut present = names.iter().zip(&sizes).filter(|(_, size)| size.is_some());
    let Some((first, _)) = present.next() else {
        return Ok(());
    };
    let mut command = crate::connection::command(socket)?;
    command.args(["delete-buffer", "-b", first]);
    for (name, _) in present {
        command.args([";", "delete-buffer", "-b", name]);
    }
    let output = crate::discovery::capture(command, TIMEOUT)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other("capture buffers could not be deleted"))
    }
}

/// Returns the size of each buffer named in `names`, or `None` for a name
/// with no buffer.
fn sizes(socket: &Path, names: &[String], timeout: Duration) -> io::Result<Vec<Option<usize>>> {
    let mut command = crate::connection::command(socket)?;
    command.args(["list-buffers", "-F", FORMAT]);
    let output = crate::discovery::capture(command, timeout)?;
    if !output.status.success() {
        return Err(io::Error::other("capture buffers could not be listed"));
    }
    sizes_in(names, output.stdout.split(|&byte| byte == b'\n'))
}

/// Returns the size of each buffer named in `names` from the lines of a
/// listing made by [`list_command`], or `None` for a name with no buffer.
pub(crate) fn sizes_in<'a>(
    names: &[String],
    lines: impl IntoIterator<Item = &'a [u8]>,
) -> io::Result<Vec<Option<usize>>> {
    let mut sizes = vec![None; names.len()];
    for line in lines {
        let Some((size, name)) = std::str::from_utf8(line)
            .ok()
            .and_then(|line| line.split_once(' '))
        else {
            continue;
        };
        if let Some(index) = names.iter().position(|ours| ours == name) {
            let size = size
                .parse()
                .map_err(|_| io::Error::other("invalid capture buffer size"))?;
            if sizes[index].replace(size).is_some() {
                return Err(io::Error::other("capture buffer listed twice"));
            }
        }
    }
    Ok(sizes)
}

/// The time left before `deadline` for one command, at most [`TIMEOUT`].
fn left(deadline: Instant) -> io::Result<Duration> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "reading capture buffers timed out",
        ));
    }
    Ok(left.min(TIMEOUT))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_test_support::TmuxServer;

    fn buffers(server: &TmuxServer) -> Vec<String> {
        let mut names: Vec<String> = server
            .run(&["list-buffers", "-F", "#{buffer_name}"])
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        names.sort();
        names
    }

    #[test]
    fn capture_read_does_not_run_the_users_save_buffer_hook() {
        let server = TmuxServer::start().unwrap();
        let socket = server.socket().unwrap();
        let name = format!("{}0", prefix());
        let text = "%end 1 2 1\n\u{1b}[31mred\n";
        server.run(&["set-buffer", "-b", &name, text]).unwrap();
        server
            .run(&[
                "set-hook",
                "-g",
                "after-save-buffer",
                "set-buffer -b hook-fired saved",
            ])
            .unwrap();
        assert_eq!(
            take(
                &socket,
                &[(name, Some(text.len()))],
                Instant::now() + TIMEOUT
            )
            .unwrap(),
            vec![Some(text.as_bytes().to_vec())]
        );
        assert!(buffers(&server).is_empty());
        // The app neither changes the user's hook nor consumes their buffers.
        server.run(&["set-buffer", "-b", "mine", "keep"]).unwrap();
        assert_eq!(
            server.run(&["save-buffer", "-b", "mine", "-"]).unwrap(),
            "keep"
        );
        assert_eq!(
            buffers(&server),
            vec!["hook-fired".to_owned(), "mine".to_owned()]
        );
    }
}
