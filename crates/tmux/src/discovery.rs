//! Bounded read-only session discovery, directory queries and attachment policy on an explicit socket.

use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use rustix::event::{PollFd, PollFlags, Timespec};
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

const TIMEOUT: Duration = Duration::from_secs(3);
const CAPTURE_LIMIT: usize = 1024 * 1024;

/// List attachable session names without starting a server or attaching a client.
/// `socket` must be an absolute path selected by the caller. Names retain their exact
/// spelling, including spaces and a leading `=`; they are not command targets.
///
/// An absent server is a successful empty list. Other failures return the fixed
/// diagnostic "Session list unavailable", never stderr or environment values,
/// except that no tmux here can open the server ([`crate::server::mismatched`]).
/// Call this on the app's worker, not its UI thread. Failed reads must replace
/// previous availability; cached names are not evidence that sessions are online.
pub fn read_sessions(socket: &Path) -> io::Result<Vec<String>> {
    let _span = tracing::trace_span!("tmux_query", operation = "list_sessions").entered();
    Ok(names(&list(
        socket,
        &["list-sessions", "-F", "#{session_name}"],
    )?))
}

/// Whether a private shell server still has a running pane process. Exited
/// panes retained by tmux for their output do not count. Starts no server.
pub fn has_live_panes(socket: &Path) -> io::Result<bool> {
    Ok(!list(
        socket,
        &[
            "list-panes",
            "-a",
            "-f",
            "#{==:#{pane_dead},0}",
            "-F",
            "#{pane_id}",
        ],
    )?
    .is_empty())
}

/// PIDs of live (non-dead) panes in exact `session` on `socket`. An absent
/// server or missing session returns an empty list; other failures return an
/// error so callers can treat an unreadable shell as busy. Starts no server.
pub fn live_pane_pids(socket: &Path, session: &str) -> io::Result<Vec<String>> {
    if names(session).as_slice() != [session] {
        return Err(unavailable());
    }
    let output = query(
        socket,
        &[
            "list-panes",
            "-s",
            "-t",
            &format!("={session}:"),
            "-f",
            "#{==:#{pane_dead},0}",
            "-F",
            "#{pane_pid}",
        ],
    )
    .map_err(|error| said_or(error, unavailable()))?;
    let stdout = std::str::from_utf8(&output.stdout).map_err(|_| unavailable())?;
    let stderr = std::str::from_utf8(&output.stderr).map_err(|_| unavailable())?;
    if !output.status.success() {
        return if !socket.try_exists().map_err(|_| unavailable())?
            || [
                "can't find session",
                "no server running",
                "No such file or directory",
            ]
            .iter()
            .any(|absent| stderr.contains(absent))
        {
            Ok(Vec::new())
        } else {
            Err(unavailable())
        };
    }
    Ok(stdout.split_whitespace().map(str::to_owned).collect())
}

fn list(socket: &Path, args: &[&str]) -> io::Result<String> {
    let output = query(socket, args).map_err(|error| said_or(error, unavailable()))?;
    let stdout = std::str::from_utf8(&output.stdout).map_err(|_| unavailable())?;
    let stderr = std::str::from_utf8(&output.stderr).map_err(|_| unavailable())?;
    if !output.status.success() {
        return if !socket.try_exists().map_err(|_| unavailable())?
            || stderr.contains("no server running")
        {
            Ok(String::new())
        } else {
            Err(unavailable())
        };
    }
    Ok(stdout.to_owned())
}

/// Read the current directory of an exact session's active pane.
///
/// The caller supplies an absolute socket and a raw session name. This starts
/// no server and attaches no client. A missing session, failed query, timeout or
/// invalid directory returns a fixed diagnostic; callers keep their saved cwd.
/// UTF-8 paths retain spaces and newlines, including a trailing newline. Like
/// discovery, this bounded query belongs on a worker, not the UI thread.
pub fn read_session_directory(socket: &Path, session: &str) -> io::Result<String> {
    let _span = tracing::trace_span!("tmux_query", operation = "read_directory").entered();
    let unavailable = || io::Error::other("Working directory unavailable");
    let directory = current_path(socket, session).ok_or_else(unavailable)?;
    if !Path::new(&directory).is_absolute() || directory.contains('\0') {
        return Err(unavailable());
    }
    Ok(directory)
}

/// The current path of a session's active pane, without its closing newline.
fn current_path(socket: &Path, session: &str) -> Option<String> {
    if names(session).as_slice() != [session] {
        return None;
    }
    let output = query(
        socket,
        &[
            "display-message",
            "-p",
            "-t",
            &format!("={session}:"),
            "#{pane_current_path}",
        ],
    )
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let output = std::str::from_utf8(&output.stdout).ok()?;
    Some(output.strip_suffix('\n')?.to_owned())
}

/// A session's identity on the queried server. IDs belong to that server
/// incarnation, not to a reusable session name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttachmentPolicy {
    /// Numeric part of tmux's `$N` session ID.
    pub session_id: u32,
    /// PID of the tmux server that supplied these IDs.
    pub server_pid: u32,
}

/// A session is gone: its server lists its sessions without it, or no server
/// listens at the socket. No other failure says so, such as a query that timed out.
#[derive(Debug, thiserror::Error)]
#[error("Session unavailable")]
struct SessionGone;

/// Whether this failure to resolve or connect to a session says it is gone.
pub fn session_gone(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|e| e.is::<SessionGone>())
}

/// Whether no server listens at `socket`. Never waits for one that is busy.
pub(crate) fn no_server(socket: &Path) -> bool {
    use rustix::io::{Errno, FdFlags, fcntl_setfd};
    use rustix::net::{AddressFamily, SocketAddrUnix, SocketType, connect};
    let connected = || {
        let probe = rustix::net::socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
        fcntl_setfd(&probe, FdFlags::CLOEXEC)?;
        rustix::fs::fcntl_setfl(&probe, rustix::fs::OFlags::NONBLOCK)?;
        connect(&probe, &SocketAddrUnix::new(socket)?)
    };
    // macOS also refuses while a live server has a full queue of connections.
    matches!(connected(), Err(Errno::CONNREFUSED | Errno::NOENT))
}

/// Resolve an exact raw session name to its identity on the server.
/// Names are compared literally in a bounded listing: tmux's target syntax can
/// interpret an ID-shaped name as an ID even with its exact-name prefix.
///
/// This bounded read starts no server, attaches no client and changes no options.
/// Call on a worker with an absolute socket. Missing sessions or malformed
/// replies return a fixed diagnostic, never a guessed identity, and
/// [`session_gone`] tells a missing session from the rest. This is a
/// snapshot: attachment code must revalidate the identity before any lifecycle
/// operation. A later session reusing the name is a different target.
pub fn read_attachment_policy(socket: &Path, session: &str) -> io::Result<AttachmentPolicy> {
    let _span = tracing::debug_span!("tmux_query", operation = "resolve_session").entered();
    let unavailable = || io::Error::other("Session unavailable");
    if names(session).as_slice() != [session] {
        return Err(unavailable());
    }
    let output = query(
        socket,
        &[
            "list-sessions",
            "-F",
            "#{session_id}|#{pid}|#{session_name}",
        ],
    )
    .map_err(|error| said_or(error, unavailable()))?;
    if !output.status.success() {
        tracing::debug!(
            event = "session_query_failed",
            exit_code = output.status.code(),
            "Session discovery command failed"
        );
        return Err(if no_server(socket) {
            io::Error::other(SessionGone)
        } else {
            unavailable()
        });
    }
    let output = std::str::from_utf8(&output.stdout).map_err(|_| unavailable())?;
    let listed = named_policy(output, session);
    if let Some(Some(policy)) = listed {
        tracing::debug!(
            event = "session_resolved",
            server_pid = policy.server_pid,
            session_id = policy.session_id,
            "Saved session resolved"
        );
        Ok(policy)
    } else {
        let matching_name = output
            .lines()
            .any(|line| line.splitn(3, '|').nth(2) == Some(session));
        tracing::debug!(
            event = "session_unresolved",
            matching_name,
            "Saved session missing or discovery response invalid"
        );
        Err(if listed.is_some() {
            io::Error::other(SessionGone)
        } else {
            unavailable()
        })
    }
}

/// The named session's identity, if the listing has it. None when the listing
/// cannot be read; a server without sessions lists nothing at all.
fn named_policy(output: &str, session: &str) -> Option<Option<AttachmentPolicy>> {
    if output.is_empty() {
        return Some(None);
    }
    let mut found = None;
    for line in output.strip_suffix('\n')?.split('\n') {
        // The two fixed fields come first; a raw name may itself contain '|'.
        let separator = line.match_indices('|').nth(1)?.0;
        if &line[separator + 1..] == session {
            if found.is_some() {
                return None;
            }
            found = Some(policy(&line[..separator])?);
        }
    }
    Some(found)
}

fn policy(line: &str) -> Option<AttachmentPolicy> {
    if line.contains('\n') || line.contains('\r') {
        return None;
    }
    fn number(value: &str) -> Option<u32> {
        value
            .bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| value.parse().ok())
            .flatten()
    }
    let mut fields = line.split('|');
    let session_id = number(fields.next()?.strip_prefix('$')?)?;
    let server_pid = number(fields.next()?)?;
    if server_pid == 0 || fields.next().is_some() {
        return None;
    }
    Some(AttachmentPolicy {
        session_id,
        server_pid,
    })
}

/// Every query uses the same isolated, non-starting client and bounded capture.
/// A server newer than the tmux used gets another one, if one here fits it.
fn query(socket: &Path, args: &[&str]) -> io::Result<Output> {
    let run = || {
        let mut command = command(socket)?;
        command.args(args);
        capture(command, TIMEOUT)
    };
    let output = run()?;
    if crate::server::refuses(socket, &output) {
        crate::server::look(socket)?;
        return run();
    }
    Ok(output)
}

/// A server that no tmux here can open is said as it is; the rest is `fixed`.
fn said_or(error: io::Error, fixed: io::Error) -> io::Error {
    if crate::server::mismatched(&error) {
        error
    } else {
        fixed
    }
}

fn command(socket: &Path) -> io::Result<Command> {
    let parent = socket
        .parent()
        .filter(|_| socket.is_absolute())
        .ok_or_else(unavailable)?;
    let mut command = Command::new(crate::server::tmux_for(socket)?);
    command
        .env_clear()
        .envs(std::env::vars_os().filter(|(key, _)| {
            key.to_str().is_some_and(|key| {
                matches!(
                    key,
                    "PATH"
                        | "HOME"
                        | "USER"
                        | "LOGNAME"
                        | "SHELL"
                        | "TERM"
                        | "LANG"
                        | "TMPDIR"
                        | "COLORTERM"
                        | "TERMINFO"
                        | "TERMINFO_DIRS"
                ) || key.starts_with("LC_")
            })
        }))
        // -S is authoritative. Also keep temporary socket state in this explicit
        // namespace; fixture callers supply an existing private parent directory.
        .env("TMUX_TMPDIR", parent)
        // These machine-readable replies are UTF-8, even in a POSIX locale.
        .args(["-u", "-N", "-S"])
        .arg(socket);
    Ok(command)
}

fn unavailable() -> io::Error {
    io::Error::other("Session list unavailable")
}

fn names(output: &str) -> Vec<String> {
    output
        .split('\n')
        .filter(|name| {
            !name.is_empty()
                && !name.contains(':')
                && name.chars().all(|ch| {
                    ch == ' '
                        || !matches!(
                            ch.general_category_group(),
                            GeneralCategoryGroup::Other | GeneralCategoryGroup::Separator
                        )
                })
        })
        .map(str::to_owned)
        .collect()
}

// Nonblocking socket pairs let the worker drain both streams while enforcing
// one deadline, without reader threads that could outlive a failed query.
pub(crate) fn capture(command: Command, timeout: Duration) -> io::Result<Output> {
    capture_limited(command, timeout, CAPTURE_LIMIT)
}

/// Like [`capture`], with at most `limit` bytes of output on both streams.
pub(crate) fn capture_limited(
    mut command: Command,
    timeout: Duration,
    limit: usize,
) -> io::Result<Output> {
    let started = Instant::now();
    let deadline = started + timeout;
    let (mut stdout, output) = UnixStream::pair()?;
    let (mut stderr, error) = UnixStream::pair()?;
    stdout.set_nonblocking(true)?;
    stderr.set_nonblocking(true)?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::from(OwnedFd::from(output)))
        .stderr(Stdio::from(OwnedFd::from(error)))
        .spawn().inspect_err(|error| {
            tracing::debug!(event = "tmux_command_spawn_failed", error_kind = ?error.kind(), os_error = error.raw_os_error(), "Could not start tmux command");
        })?;
    drop(command);
    let result: io::Result<Output> = (|| {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let mut remaining = limit;
        let mut out_eof = false;
        let mut err_eof = false;
        let mut exit_backoff = Duration::from_micros(200);
        loop {
            if !out_eof {
                out_eof = drain(&mut stdout, &mut out, deadline, &mut remaining)?;
            }
            if !err_eof {
                err_eof = drain(&mut stderr, &mut err, deadline, &mut remaining)?;
            }
            if let Some(status) = child.try_wait()? {
                // Include bytes written between the last drain and process exit.
                if !out_eof {
                    let _ = drain(&mut stdout, &mut out, deadline, &mut remaining)?;
                }
                if !err_eof {
                    let _ = drain(&mut stderr, &mut err, deadline, &mut remaining)?;
                }
                return Ok(Output {
                    status,
                    stdout: out,
                    stderr: err,
                });
            }
            let wait = deadline.saturating_duration_since(Instant::now());
            if wait.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "session query timed out",
                ));
            }
            if out_eof && err_eof {
                // Both streams hit EOF before the child's exit status became visible.
                std::thread::sleep(exit_backoff.min(wait));
                exit_backoff = (exit_backoff * 2).min(Duration::from_millis(5));
                continue;
            }
            // Cap each poll slice at 50 ms so try_wait promptly observes a child
            // exit even if a descendant keeps stdout or stderr open without writing.
            let capped = wait.min(Duration::from_millis(50));
            let ts = Timespec::try_from(capped).map_err(io::Error::other)?;
            let mut fds = [
                PollFd::new(&stdout, PollFlags::IN),
                PollFd::new(&stderr, PollFlags::IN),
            ];
            let active: &mut [PollFd<'_>] = match (out_eof, err_eof) {
                (false, false) => &mut fds[..],
                (false, true) => &mut fds[..1],
                (true, false) => &mut fds[1..],
                (true, true) => unreachable!(),
            };
            match rustix::event::poll(active, Some(&ts)) {
                Ok(_) | Err(rustix::io::Errno::INTR) => {}
                Err(error) => return Err(io::Error::from(error)),
            }
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    match &result {
        Ok(output) => tracing::trace!(
            event = "tmux_command_finished",
            elapsed_ms = started.elapsed().as_millis() as u64,
            exit_code = output.status.code(),
            stdout_bytes = output.stdout.len(),
            stderr_bytes = output.stderr.len(),
            "Tmux command finished"
        ),
        Err(error) => {
            tracing::debug!(event = "tmux_command_failed", elapsed_ms = started.elapsed().as_millis() as u64, error_kind = ?error.kind(), os_error = error.raw_os_error(), "Tmux command failed")
        }
    }
    result
}

fn drain(
    stream: &mut UnixStream,
    bytes: &mut Vec<u8>,
    deadline: Instant,
    remaining: &mut usize,
) -> io::Result<bool> {
    let mut buffer = [0; 8192];
    loop {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "session query timed out",
            ));
        }
        match stream.read(&mut buffer) {
            Ok(0) => return Ok(true),
            Ok(count) => {
                *remaining = remaining.checked_sub(count).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "session list too large")
                })?;
                bytes.extend_from_slice(&buffer[..count]);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_interface_test_support::TmuxServer;

    #[test]
    fn discovery_preserves_names_and_never_attaches_or_creates() {
        let server = TmuxServer::start().unwrap();
        for name in [" a ", "=leading", "café", "ai-ordinary"] {
            server
                .run(&["new-session", "-d", "-s", name, "sleep 60"])
                .unwrap();
        }
        let socket = server.socket().unwrap();
        let mut found = read_sessions(&socket).unwrap();
        found.sort();
        let mut expected = vec![
            " a ",
            "=leading",
            "café",
            "ai-ordinary",
            TmuxServer::SESSION,
        ];
        expected.sort();
        assert_eq!(found, expected);
        assert!(server.run(&["list-clients"]).unwrap().is_empty());
        let missing = server.address().0.join("missing.sock");
        assert!(read_sessions(&missing).unwrap().is_empty());
        assert!(!missing.exists());
        let invalid = server.address().0.join("not-a-socket");
        std::fs::write(&invalid, "keep").unwrap();
        // Linux reports ECONNREFUSED (no server), while macOS reports ENOTSOCK.
        // Both outcomes preserve the path; the provider follows tmux's result.
        let _ = read_sessions(&invalid);
        assert_eq!(std::fs::read_to_string(invalid).unwrap(), "keep");
        // A metadata failure is not proof of absence, including when the user
        // cannot traverse the socket directory. A symlink loop tests that path
        // independently of whether the test runner can bypass file permissions.
        let inaccessible = server.address().0.join("loop");
        std::os::unix::fs::symlink("loop", &inaccessible).unwrap();
        assert_eq!(
            read_sessions(&inaccessible).unwrap_err().to_string(),
            "Session list unavailable"
        );
        assert_eq!(
            names(" a \n=leading\ncafé\nbad:target\nbad\tname\n\u{a0}\n"),
            [" a ", "=leading", "café"]
        );
    }

    #[test]
    fn only_a_definite_answer_says_that_a_session_is_gone() {
        let gone = |socket: &Path| {
            let error = read_attachment_policy(socket, "ended").unwrap_err();
            session_gone(&error)
        };
        let server = TmuxServer::start().unwrap();
        let socket = server.socket().unwrap();
        assert!(gone(&socket), "the server lists another session");
        server
            .run(&["set-option", "-s", "exit-empty", "off"])
            .unwrap();
        server
            .run(&["kill-session", "-t", TmuxServer::SESSION])
            .unwrap();
        assert_eq!(server.run(&["list-sessions"]).unwrap(), "");
        assert!(gone(&socket), "the server has no sessions");

        // It takes connections and never answers, as a stalled server does.
        let silent = server.address().0.join("silent.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&silent).unwrap();
        assert!(!gone(&silent), "a timeout says nothing of the session");

        server.run(&["kill-server"]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while UnixStream::connect(&socket).is_ok() {
            assert!(Instant::now() < deadline, "the server did not exit");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(socket.exists());
        assert!(gone(&socket), "the server exited and left its socket");
        let missing = server.address().0.join("missing.sock");
        assert!(gone(&missing), "there is no socket");
    }

    #[test]
    fn queries_preserve_utf8_and_newline_paths_in_a_posix_locale() {
        let server = TmuxServer::start().unwrap();
        let cwd = server.address().0.join("shell café path\n");
        std::fs::create_dir(&cwd).unwrap();
        let cwd = cwd.canonicalize().unwrap();
        server
            .run(&[
                "new-session",
                "-d",
                "-s",
                "café",
                "-c",
                cwd.to_str().unwrap(),
                "sleep 60",
            ])
            .unwrap();
        server.wait_for_pane_path("=café:", &cwd).unwrap();
        let socket = server.socket().unwrap();
        let socket = socket.as_path();
        let mut query = command(socket).unwrap();
        query.env("LC_ALL", "C").args([
            "display-message",
            "-p",
            "-t",
            "=café:",
            "#{session_name}:#{pane_current_path}",
        ]);
        let output = capture(query, TIMEOUT).unwrap();
        assert!(output.status.success());
        assert_eq!(
            output.stdout,
            format!("café:{}\n", cwd.display()).as_bytes()
        );
        assert_eq!(
            read_session_directory(socket, "café").unwrap(),
            cwd.to_str().unwrap()
        );
    }
}
