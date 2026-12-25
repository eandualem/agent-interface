//! Attach to an existing session without starting a server or changing its size.

use crate::{control::PaneId, layout, own::Places};
use rustix::event::{PollFd, PollFlags, Timespec};
use std::{
    io,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

/// An existing window, tied to the server and session that listed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionWindow {
    /// Server-wide window identity.
    pub id: u32,
    /// Index displayed by tmux within the session.
    pub index: u32,
    /// Window name, for display only; never a command target.
    pub name: String,
    source: String,
}

/// A control client and the selected window discovered before attaching.
/// Pass the child straight to the terminal worker, which validates its seed.
pub struct Connection {
    /// Owned control client, with piped input and output.
    pub client: Child,
    /// Selected window and visible pane rectangles.
    pub layout: layout::Change,
    /// Session geometry tmux uses when a window has no sizing client.
    pub default_size: (u16, u16),
    /// Initially active pane, before the user chooses another.
    pub input: PaneId,
    /// Existing windows available for local navigation.
    pub windows: Vec<SessionWindow>,
    /// Numeric session identity verified for this control client.
    pub session: u32,
}

/// Connect to an exact existing session on an explicit socket. This uses `-E`
/// to preserve the session environment and `ignore-size`, so the session keeps
/// its geometry until the caller declares a size. It never creates a helper, session, window or pane.
/// [`crate::discovery::session_gone`] tells a missing session from other failures.
/// [`crate::server::mismatched`] tells a server that no tmux here can open.
/// Call on a worker: executable verification takes at most five seconds and
/// each discovery query is bounded to three seconds.
pub fn connect(socket: &Path, session: &str) -> io::Result<Connection> {
    connect_here(socket, session, None, false)
}

/// View a previously listed window without selecting it on the source session.
/// A changed server/session identity or a removed window is rejected.
pub fn connect_window(
    socket: &Path,
    session: &str,
    window: &SessionWindow,
) -> io::Result<Connection> {
    connect_here(socket, session, Some(window), false)
}

/// Reconnect to the saved session, including after an explicit ordinary-shell
/// open. Preserve a listed window while its session is unchanged; use the
/// replacement session's current window if the old server/session identity is
/// gone. This never creates a session.
pub fn connect_reopened(
    socket: &Path,
    session: &str,
    window: &SessionWindow,
) -> io::Result<Connection> {
    connect_here(socket, session, Some(window), true)
}

fn connect_here(
    socket: &Path,
    session: &str,
    selected: Option<&SessionWindow>,
    reopened: bool,
) -> io::Result<Connection> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    connect_selected(&Places::here(&path), socket, session, selected, reopened)
}

const WINDOW_FORMAT: &str =
    "#{pid}/#{session_created}/#{session_id} #{window_id} #{window_index} #{q:window_name}";

/// List the current windows of the session that listed `window`, rejecting a
/// replaced server or session. Call on a worker: the query is bounded to three
/// seconds.
pub fn session_windows(socket: &Path, window: &SessionWindow) -> io::Result<Vec<SessionWindow>> {
    let identity = window
        .source
        .rsplit('/')
        .next()
        .filter(|id| id.starts_with('$'))
        .ok_or_else(|| io::Error::other("invalid session identity"))?;
    let mut query = command(socket)?;
    query.args(["list-windows", "-t", identity, "-F", WINDOW_FORMAT]);
    let result = crate::discovery::capture(query, Duration::from_secs(3))?;
    if !result.status.success() {
        return Err(io::Error::other("Window list unavailable"));
    }
    parse_windows(&result.stdout, &window.source)
}

pub(crate) fn connect_selected(
    places: &Places<'_>,
    socket: &Path,
    session: &str,
    window: Option<&SessionWindow>,
    reopened: bool,
) -> io::Result<Connection> {
    let mut selected = window;
    if !socket.is_absolute() || session.is_empty() || session.contains([':', '\n', '\r', '\0']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid session address",
        ));
    }
    let mut tmux = places.for_server(socket, true)?;
    let mut own = crate::preflight::check_executable(&tmux)?;
    // tmux can read an ID-shaped name such as `$0` as an ID even after `=`.
    // Resolve the literal name by listing first, then target its numeric ID.
    let resolved = crate::discovery::read_attachment_policy(socket, session)?;
    // The server may have dropped that tmux unheard, and another one fits.
    let fitting = places.for_server(socket, true)?;
    if fitting != tmux {
        own = crate::preflight::check_executable(&fitting)?;
        tmux = fitting;
    }
    let identity = format!("${}", resolved.session_id);
    let target = format!("{identity}:");
    let mut query = command(socket)?;
    // tmux accepts control characters in the size option. Keep invalid sizes
    // in one field so the parser can apply its usual 80x24 fallback.
    query.args(["display-message", "-p", "-t", &target,
        "#{pid}/#{session_created}/#{session_id} #{session_id} #{s/[^0-9+x]/_/:default-size} #{pane_id} #{window_id} #{window_layout} #{window_visible_layout} #{window_raw_flags}"]);
    let result = crate::discovery::capture(query, Duration::from_secs(3))?;
    if !result.status.success() {
        return Err(io::Error::other("Session unavailable"));
    }
    // Only the first line is layout metadata. A user's after-display-message
    // hook can print more lines after it, so the window list is read by its
    // own query rather than batched behind this one.
    let metadata = result
        .stdout
        .split(|&byte| byte == b'\n')
        .next()
        .unwrap_or_default();
    let text = std::str::from_utf8(metadata)
        .map_err(io::Error::other)?
        .trim();
    let (source, text) = text
        .split_once(' ')
        .ok_or_else(|| io::Error::other("invalid source identity"))?;
    // A restarted server can reuse the resolved session ID for another session.
    if source.split('/').next() != Some(resolved.server_pid.to_string().as_str()) {
        return Err(io::Error::other("Session changed while connecting"));
    }
    if selected.is_some_and(|window| window.source != source) {
        if reopened {
            selected = None;
        } else {
            return Err(io::Error::other(
                "Session changed; reconnect before selecting a window",
            ));
        }
    }
    let mut fields = text.splitn(4, ' ');
    if fields.next() != Some(identity.as_str()) {
        return Err(io::Error::other("invalid session identity"));
    }
    let default_size = fields
        .next()
        .and_then(|s| s.split_once('x'))
        .and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?)))
        .map(|(w, h)| (w.clamp(1, 10000) as u16, h.clamp(1, 10000) as u16))
        .unwrap_or((80, 24));
    let mut input = fields
        .next()
        .and_then(|id| id.strip_prefix('%'))
        .and_then(|id| id.parse().ok())
        .map(PaneId)
        .ok_or_else(|| io::Error::other("invalid pane identity"))?;
    let mut layout =
        layout::parse(format!("%layout-change {}", fields.next().unwrap_or("")).as_bytes())
            .map_err(io::Error::other)?;
    let mut query = command(socket)?;
    query.args(["list-windows", "-t", &identity, "-F", WINDOW_FORMAT]);
    let result = crate::discovery::capture(query, Duration::from_secs(3))?;
    if !result.status.success() {
        return Err(io::Error::other("Window list unavailable"));
    }
    let windows = parse_windows(&result.stdout, source)?;
    if let Some(selected) = selected {
        if !windows.iter().any(|window| window.id == selected.id) {
            return Err(io::Error::other("Window no longer belongs to this session"));
        }
        let target = format!("{identity}:@{}", selected.id);
        let mut query = command(socket)?;
        query.args(["display-message", "-p", "-t", &target,
            "#{pid}/#{session_created}/#{session_id} #{pane_id} #{window_id} #{window_layout} #{window_visible_layout} #{window_raw_flags}"]);
        let result = crate::discovery::capture(query, Duration::from_secs(3))?;
        if !result.status.success() {
            return Err(io::Error::other("Window unavailable"));
        }
        let text = std::str::from_utf8(&result.stdout)
            .map_err(io::Error::other)?
            .trim();
        let mut fields = text.splitn(3, ' ');
        if fields.next() != Some(source) {
            return Err(io::Error::other("Session changed"));
        }
        input = fields
            .next()
            .and_then(|id| id.strip_prefix('%'))
            .and_then(|id| id.parse().ok())
            .map(PaneId)
            .ok_or_else(|| io::Error::other("invalid pane identity"))?;
        layout =
            layout::parse(format!("%layout-change {}", fields.next().unwrap_or("")).as_bytes())
                .map_err(io::Error::other)?;
        if layout.window != selected.id {
            return Err(io::Error::other("Window changed"));
        }
    }
    let mut client = with(&tmux, socket)?
        .args([
            "-C",
            "attach-session",
            "-E",
            "-f",
            "no-output,ignore-size,new-layouts",
            "-t",
            &identity,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let verified = verify_client(&tmux, socket, &mut client, source);
    if !matches!(verified, Ok(true)) {
        let _ = client.kill();
        let _ = client.wait();
    }
    match verified {
        Ok(true) => {}
        Ok(false) => {
            tracing::debug!(
                event = "control_client_kept_out",
                client_pid = client.id(),
                "The server answers, but its control client says nothing"
            );
            places.kept_out(socket, &tmux, own.trim_start_matches("tmux "))?;
            return connect_selected(places, socket, session, window, reopened);
        }
        Err(error) => {
            tracing::debug!(event = "control_client_verification_failed", client_pid = client.id(), error_kind = ?error.kind(), "Control client attachment could not be verified");
            return Err(error);
        }
    }
    tracing::debug!(
        event = "control_client_attached",
        client_pid = client.id(),
        server_pid = resolved.server_pid,
        session_id = resolved.session_id,
        window_id = layout.window,
        "Control client attached"
    );
    Ok(Connection {
        default_size,
        client,
        layout,
        input,
        windows,
        session: resolved.session_id,
    })
}

/// Wait until the server lists `client` and the client has said something: a
/// server of another version may list one whose input and output it never got.
/// False if the server lists the client to the end and answers, but the client
/// has not said a byte. One that was never listed may only be slow.
fn verify_client(tmux: &Path, socket: &Path, client: &mut Child, source: &str) -> io::Result<bool> {
    let failed = || Err(io::Error::other("Control client did not attach"));
    let deadline = Instant::now() + Duration::from_secs(3);
    let pid = client.id().to_string();
    let mut retry_delay = Duration::from_millis(1);
    loop {
        if client.try_wait()?.is_some() {
            return failed();
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let mut query = with(tmux, socket)?;
        query.args([
            "list-clients",
            "-F",
            "#{client_pid} #{pid}/#{session_created}/#{session_id}",
        ]);
        // The last one ends after the deadline, and shows that the server
        // answers: one that is too busy says nothing of the client.
        let limit = remaining.max(Duration::from_millis(500));
        let result = crate::discovery::capture(query, limit)?;
        if !result.status.success() {
            return Err(io::Error::other("Session unavailable"));
        }
        let text = std::str::from_utf8(&result.stdout).map_err(io::Error::other)?;
        let listed = text
            .lines()
            .filter_map(|line| line.split_once(' '))
            .find(|(candidate, _)| *candidate == pid);
        if listed.is_some_and(|(_, attached)| attached != source) {
            return Err(io::Error::other("Session changed while attaching"));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let spoke = if listed.is_some() {
            speaks(client, left)?
        } else {
            std::thread::sleep(retry_delay.min(left));
            retry_delay = (retry_delay * 2).min(Duration::from_millis(5));
            speaks(client, Duration::ZERO)?
        };
        if spoke && listed.is_some() {
            return Ok(true);
        }
        if remaining.is_zero() {
            return if listed.is_some() {
                Ok(false)
            } else {
                failed()
            };
        }
    }
}

/// Whether `client` has said something, waiting for it up to `limit`. Whoever
/// reads the client gets every byte of it.
fn speaks(client: &Child, limit: Duration) -> io::Result<bool> {
    let output = client
        .stdout
        .as_ref()
        .expect("the client's output is piped");
    let limit = Timespec::try_from(limit).map_err(io::Error::other)?;
    let mut waited = [PollFd::new(output, PollFlags::IN)];
    match rustix::event::poll(&mut waited, Some(&limit)) {
        // Poll alone won't do: at the end of a pipe, macOS reports input
        // although there is not a byte.
        Ok(_) | Err(rustix::io::Errno::INTR) => Ok(rustix::io::ioctl_fionread(output)? > 0),
        Err(error) => Err(error.into()),
    }
}

fn parse_windows(bytes: &[u8], source: &str) -> io::Result<Vec<SessionWindow>> {
    let mut windows = Vec::new();
    let mut row = Vec::new();
    let mut escaped = false;
    for &byte in bytes {
        if escaped {
            row.push(byte);
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'\n' {
            let text = String::from_utf8_lossy(&row);
            let mut fields = text.splitn(4, ' ');
            if fields.next() != Some(source) {
                return Err(io::Error::other("Session changed"));
            }
            let id = fields
                .next()
                .and_then(|id| id.strip_prefix('@'))
                .and_then(|id| id.parse().ok())
                .ok_or_else(|| io::Error::other("invalid window identity"))?;
            let index = fields
                .next()
                .and_then(|index| index.parse().ok())
                .ok_or_else(|| io::Error::other("invalid window index"))?;
            let name = fields
                .next()
                .ok_or_else(|| io::Error::other("missing window name"))?
                .to_owned();
            windows.push(SessionWindow {
                id,
                index,
                name,
                source: source.to_owned(),
            });
            row.clear();
        } else {
            row.push(byte);
        }
    }
    if escaped || !row.is_empty() {
        return Err(io::Error::other("incomplete window list"));
    }
    Ok(windows)
}

/// The tmux executable: the person's own from PATH or Homebrew's places, else
/// the one the app brought. With several it may ask each for its version, so
/// call on a worker, and not under a lock others wait for. A server that runs
/// already may need another: [`crate::server::tmux_for`].
pub fn tmux_binary() -> io::Result<std::path::PathBuf> {
    crate::own::choose(&std::env::var_os("PATH").unwrap_or_default())
}

pub(crate) fn command(socket: &Path) -> io::Result<Command> {
    with(&crate::server::tmux_for(socket)?, socket)
}

/// A command of `tmux` to the server at `socket`, which it never starts.
pub(crate) fn with(tmux: &Path, socket: &Path) -> io::Result<Command> {
    let mut command = Command::new(tmux);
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
                        | "LANG"
                        | "TMPDIR"
                        | "TERMINFO"
                        | "TERMINFO_DIRS"
                ) || key.starts_with("LC_")
            })
        }))
        .env(
            "TMUX_TMPDIR",
            socket
                .parent()
                .ok_or_else(|| io::Error::other("socket has no parent"))?,
        )
        // These machine-readable replies are UTF-8, even in a POSIX locale.
        .args(["-u", "-N", "-S"])
        .arg(socket);
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_shaped_session_name_connects_to_that_session_only() {
        let server = agent_interface_test_support::TmuxServer::start().unwrap();
        server
            .run(&["new-session", "-d", "-s", "first", "cat"])
            .unwrap();
        server
            .run(&["new-session", "-d", "-s", "$0", "cat"])
            .unwrap();
        let sessions = server
            .run(&["list-sessions", "-F", "#{session_id} #{session_name}"])
            .unwrap();
        let id = |name: &str| -> u32 {
            sessions
                .lines()
                .find_map(|line| line.split_once(' ').filter(|(_, n)| *n == name))
                .and_then(|(id, _)| id.strip_prefix('$')?.parse().ok())
                .unwrap()
        };
        // Another session holds ID `$0`; the name must not be read as that ID.
        assert_ne!(id("$0"), 0);
        let socket = server.socket().unwrap();
        let mut connection = connect(&socket, "$0").unwrap();
        assert_eq!(connection.session, id("$0"));
        let _ = connection.client.kill();
        let _ = connection.client.wait();
    }

    #[test]
    fn window_names_cannot_inject_records_and_old_sources_are_rejected() {
        let bytes = b"42/100/$0 @1 2 name\\ with\\ \\\\slash\\\n43/200/$1\\ @9\\ 8\\ fake\n42/100/$0 @2 5 other\n";
        let windows = parse_windows(bytes, "42/100/$0").unwrap();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].id, 1);
        assert_eq!(windows[0].name, "name with \\slash\n43/200/$1 @9 8 fake");
        assert_eq!(windows[1].index, 5);
        assert!(parse_windows(bytes, "43/200/$0").is_err());
        assert!(parse_windows(b"42/100/$0 @1 2 incomplete\\", "42/100/$0").is_err());
    }

    #[test]
    fn window_list_query_preserves_utf8_names_in_a_posix_locale() {
        let server = agent_interface_test_support::TmuxServer::start().unwrap();
        server
            .run(&[
                "rename-window",
                "-t",
                agent_interface_test_support::TmuxServer::SESSION,
                "café",
            ])
            .unwrap();
        let socket = server.socket().unwrap();
        let source = server
            .run(&[
                "display-message",
                "-p",
                "-t",
                agent_interface_test_support::TmuxServer::SESSION,
                "#{pid}/#{session_created}/#{session_id}",
            ])
            .unwrap();
        let source = source.trim();
        let identity = source.rsplit('/').next().unwrap();
        let mut query = command(&socket).unwrap();
        query
            .env("LC_ALL", "C")
            .args(["list-windows", "-t", identity, "-F", WINDOW_FORMAT]);
        let result = crate::discovery::capture(query, Duration::from_secs(3)).unwrap();
        assert!(result.status.success());
        let windows = parse_windows(&result.stdout, source).unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].name, "café");
    }
}
