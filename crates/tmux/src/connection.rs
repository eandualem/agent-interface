//! Attach to an existing session without starting a server or changing its size.

use crate::{control::PaneId, layout};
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
/// Call on a worker: executable verification takes at most five seconds and
/// each discovery query is bounded to three seconds.
pub fn connect(socket: &Path, session: &str) -> io::Result<Connection> {
    connect_selected(socket, session, None, false)
}

/// View a previously listed window without selecting it on the source session.
/// A changed server/session identity or a removed window is rejected.
pub fn connect_window(
    socket: &Path,
    session: &str,
    window: &SessionWindow,
) -> io::Result<Connection> {
    connect_selected(socket, session, Some(window), false)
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
    connect_selected(socket, session, Some(window), true)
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

fn connect_selected(
    socket: &Path,
    session: &str,
    mut selected: Option<&SessionWindow>,
    reopened: bool,
) -> io::Result<Connection> {
    if !socket.is_absolute() || session.is_empty() || session.contains([':', '\n', '\r', '\0']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid session address",
        ));
    }
    crate::preflight::check_executable(&tmux_binary()?)?;
    // tmux can read an ID-shaped name such as `$0` as an ID even after `=`.
    // Resolve the literal name by listing first, then target its numeric ID.
    let resolved = crate::discovery::read_attachment_policy(socket, session)
        .map_err(|_| io::Error::other("Session unavailable"))?;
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
    let mut client = command(socket)?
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
    if let Err(error) = verify_client(socket, &mut client, source) {
        tracing::debug!(event = "control_client_verification_failed", client_pid = client.id(), error_kind = ?error.kind(), "Control client attachment could not be verified");
        let _ = client.kill();
        let _ = client.wait();
        return Err(error);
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

fn verify_client(socket: &Path, client: &mut Child, source: &str) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let pid = client.id().to_string();
    let mut retry_delay = Duration::from_millis(1);
    loop {
        if client.try_wait()?.is_some() || Instant::now() >= deadline {
            return Err(io::Error::other("Control client did not attach"));
        }
        let mut query = command(socket)?;
        query.args([
            "list-clients",
            "-F",
            "#{client_pid} #{pid}/#{session_created}/#{session_id}",
        ]);
        let result =
            crate::discovery::capture(query, deadline.saturating_duration_since(Instant::now()))?;
        if !result.status.success() {
            return Err(io::Error::other("Session unavailable"));
        }
        let text = std::str::from_utf8(&result.stdout).map_err(io::Error::other)?;
        for line in text.lines() {
            if let Some((candidate, attached_source)) = line.split_once(' ')
                && candidate == pid
            {
                return if attached_source == source {
                    Ok(())
                } else {
                    Err(io::Error::other("Session changed while attaching"))
                };
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::other("Control client did not attach"));
        }
        std::thread::sleep(retry_delay.min(remaining));
        retry_delay = (retry_delay * 2).min(Duration::from_millis(5));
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

/// The tmux executable. Finder launches do not normally inherit the shell's
/// Homebrew PATH, so honour PATH first, then the two standard macOS
/// installation locations.
pub fn tmux_binary() -> io::Result<std::path::PathBuf> {
    tmux_binary_on(&std::env::var_os("PATH").unwrap_or_default())
}

/// The tmux executable on `path`, else at the standard macOS locations.
pub(crate) fn tmux_binary_on(path: &std::ffi::OsStr) -> io::Result<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let candidates = std::env::split_paths(path).map(|directory| directory.join("tmux"));
    let fallbacks = if cfg!(target_os = "macos") {
        vec![
            "/opt/homebrew/bin/tmux".into(),
            "/usr/local/bin/tmux".into(),
        ]
    } else {
        Vec::new()
    };
    candidates
        .chain(fallbacks)
        .find(|path| {
            path.metadata().is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "tmux is not installed or is not on PATH",
            )
        })
}

pub(crate) fn command(socket: &Path) -> io::Result<Command> {
    let binary = tmux_binary()?;
    let mut command = Command::new(binary);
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
        .args(["-N", "-S"])
        .arg(socket);
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_executable_cannot_attach_to_a_supported_server() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let server = agent_interface_test_support::TmuxServer::start().unwrap();
        let socket = server.socket().unwrap();
        let version = server
            .run(&["display-message", "-p", "#{version}"])
            .unwrap();
        crate::preflight::check_server_version(version.trim()).unwrap();
        let directory = tempfile::tempdir().unwrap();
        symlink(tmux_binary().unwrap(), directory.path().join("real-tmux")).unwrap();
        let executable = directory.path().join("tmux");
        std::fs::write(&executable, "#!/bin/sh\nif [ \"$1\" = -V ]; then printf 'tmux 3.3\\n'; else exec \"${0%/*}/real-tmux\" \"$@\"; fi\n").unwrap();
        std::fs::set_permissions(executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "connection::tests::old_executable_fixture_child",
                "--nocapture",
            ])
            .env("PATH", directory.path())
            .env("TMUX_OLD_EXECUTABLE_SOCKET", &socket)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(server.run(&["has-session"]).is_ok());
    }

    #[test]
    fn old_executable_fixture_child() {
        let Some(socket) = std::env::var_os("TMUX_OLD_EXECUTABLE_SOCKET") else {
            return;
        };
        match connect(
            Path::new(&socket),
            agent_interface_test_support::TmuxServer::SESSION,
        ) {
            Err(error) => assert!(
                error
                    .to_string()
                    .contains("tmux 3.3 detected; tmux 3.4 or newer"),
                "{error}"
            ),
            Ok(mut connection) => {
                let _ = connection.client.kill();
                let _ = connection.client.wait();
                panic!("an unsupported executable attached to the server");
            }
        }
    }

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
    fn session_windows_follow_changes_but_reject_a_replaced_session() {
        let server = agent_interface_test_support::TmuxServer::start().unwrap();
        server
            .run(&["new-session", "-d", "-s", "listed", "cat"])
            .unwrap();
        let socket = server.socket().unwrap();
        let socket = socket.as_path();
        // Neither a malformed size option nor a user's hook output after the
        // layout read may break the attachment or its window list.
        server
            .run(&["set-option", "-t", "=listed:", "default-size", "98x29\n"])
            .unwrap();
        server
            .run(&[
                "set-hook",
                "-g",
                "after-display-message",
                "display-message -p hook-output",
            ])
            .unwrap();
        let mut connection = connect(socket, "listed").unwrap();
        // The hook really prints to the querying client.
        assert!(
            server
                .run(&["display-message", "-p", "layout"])
                .unwrap()
                .contains("hook-output")
        );
        server
            .run(&["set-hook", "-gu", "after-display-message"])
            .unwrap();
        assert_eq!(connection.default_size, (80, 24));
        assert_eq!(connection.windows.len(), 1);
        let listed = connection.windows[0].clone();
        server
            .run(&["new-window", "-d", "-t", "=listed:", "-n", "added", "cat"])
            .unwrap();
        let windows = session_windows(socket, &listed).unwrap();
        assert_eq!(windows.len(), 2);
        assert!(windows.iter().any(|window| window.name == "added"));
        let _ = connection.client.kill();
        let _ = connection.client.wait();
        server.run(&["kill-session", "-t", "=listed:"]).unwrap();
        server
            .run(&["new-session", "-d", "-s", "listed", "cat"])
            .unwrap();
        assert!(session_windows(socket, &listed).is_err());
    }

    #[test]
    fn explicit_reopen_keeps_live_selection_but_discards_replaced_session_identity() {
        let server = agent_interface_test_support::TmuxServer::start().unwrap();
        server
            .run(&["new-session", "-d", "-s", "reopened", "cat"])
            .unwrap();
        server
            .run(&["new-window", "-d", "-t", "=reopened:", "cat"])
            .unwrap();
        let socket = server.socket().unwrap();
        let socket = socket.as_path();
        let mut first = connect(socket, "reopened").unwrap();
        let selected = first
            .windows
            .iter()
            .find(|window| window.id != first.layout.window)
            .unwrap()
            .clone();
        let mut retained = connect_reopened(socket, "reopened", &selected).unwrap();
        assert_eq!(retained.layout.window, selected.id);
        for client in [&mut first.client, &mut retained.client] {
            client.kill().unwrap();
            client.wait().unwrap();
        }
        server.run(&["kill-session", "-t", "=reopened:"]).unwrap();
        server
            .run(&["new-session", "-d", "-s", "reopened", "cat"])
            .unwrap();
        assert!(connect_window(socket, "reopened", &selected).is_err());
        let mut replacement = connect_reopened(socket, "reopened", &selected).unwrap();
        assert_ne!(replacement.session, first.session);
        assert_ne!(replacement.layout.window, selected.id);
        replacement.client.kill().unwrap();
        replacement.client.wait().unwrap();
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
}
