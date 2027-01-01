//! Profile-bound, byte-preserving remote terminal over HTTP/1.1 Upgrade.

use super::Connection;
use crate::transport::local;
use base64::{Engine, engine::general_purpose::STANDARD};
use http_body_util::{BodyExt, Full};
use hyper::{Request, body::Bytes};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use std::{
    io::{self, BufRead, BufReader, Cursor, Read, Write},
    net::Shutdown,
    os::unix::net::UnixStream,
    time::Duration,
};

const CARRIER: &str = "agent-interface-terminal-v1";
const FRAME: usize = 65536;
const CHUNK: usize = 32768;
const TIMEOUT: Duration = Duration::from_secs(10);
/// The profile's services and machines, which only its home can answer.
const SERVICES: &str = "/api/status/services";
/// The first version of a home that tells a machine that it is stopping, and not
/// that the machine was removed.
const TELLS_STOPPING: semver::Version = semver::Version::new(0, 5, 6);

/// Final state of a run view, whether its host closed it or it expired
/// while the pane was disconnected.
pub const RUN_VIEW_ENDED: &str = "This run's view has ended.";

/// Authority for this one open view.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    /// May receive output and pause or resume this view.
    Watch,
    /// May also type, paste and declare a size.
    Type,
}

/// One validated frame from the terminal service.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    /// Exact terminal bytes, possibly splitting a multibyte character.
    Output(Vec<u8>),
    /// All repaint bytes have arrived.
    RepaintEnd,
    /// Prior output was lost. A fresh repaint follows.
    Dropped,
    /// Size actually applied by the service.
    Resized(u16, u16),
    /// The terminal ended with the service's reason.
    Ended(String),
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Frame {
    Opened {
        agent: String,
        access: Access,
        cols: u16,
        rows: u16,
    },
    Output {
        data_b64: String,
    },
    RepaintEnd,
    Dropped,
    Resized {
        cols: u16,
        rows: u16,
    },
    Ended {
        reason: String,
    },
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Command {
    Input { data_b64: String },
    Resize { cols: u16, rows: u16 },
    Pause,
    Resume,
}

/// The terminal service's refusal of an open, keeping its code.
#[derive(Debug)]
pub struct Refused {
    /// The service's refusal code, such as `not_found`.
    pub code: String,
    /// What the pane shows: the service's message, without its code.
    pub reason: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for Refused {}

/// The service failed at an open, or at the lookup of its run (500), with what
/// the pane shows.
#[derive(Debug)]
struct Failed(String);

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failed {}

/// Whether the service itself failed at an open: it refused nothing, and found
/// nothing out of reach.
pub fn failed(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<Failed>())
}

/// The code of the terminal service's refusal, such as `not_found` for an
/// agent with no running session; none for any other failure.
pub fn refusal_code(error: &io::Error) -> Option<&str> {
    error
        .get_ref()?
        .downcast_ref::<Refused>()
        .map(|refused| refused.code.as_str())
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid remote terminal response",
    )
}

/// Whether a terminal size fits the supported visible grid.
pub fn valid_dimensions(cols: u16, rows: u16) -> bool {
    cols > 0 && rows > 0 && usize::from(cols) * usize::from(rows) <= 1_048_576
}

type Reader = BufReader<std::io::Chain<Cursor<Bytes>, UnixStream>>;

/// The receiving half, with the grant and real dimensions from the opener.
pub struct Stream {
    reader: Reader,
    /// Granted access, before any input can be submitted.
    pub access: Access,
    /// Initial size reported by the host.
    pub size: (u16, u16),
    /// Whether it was opened at the profile's home.
    pub at_home: bool,
    /// Whether the service checked that the terminal is that of the agent whose
    /// registration the caller expected.
    pub checked: bool,
    repaint: bool,
}

/// Owned sending half. Calls are serialized by its owner.
pub struct Writer {
    socket: UnixStream,
    access: Access,
}

/// Closing a pane interrupts either half, including a blocked reader.
pub struct Close(UnixStream);

impl Close {
    /// Detach this view.
    pub fn detach(&self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

impl Writer {
    fn send(&mut self, command: Command) -> io::Result<()> {
        let mut line = serde_json::to_vec(&command)?;
        line.push(b'\n');
        self.socket.write_all(&line)
    }
    /// Send keyboard or paste bytes under a typing grant.
    pub fn input(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.access != Access::Type {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Watch-only terminal",
            ));
        }
        for chunk in bytes.chunks(CHUNK) {
            self.send(Command::Input {
                data_b64: STANDARD.encode(chunk),
            })?;
        }
        Ok(())
    }
    /// Declare this view's dimensions under a typing grant.
    pub fn resize(&mut self, cols: u16, rows: u16) -> io::Result<()> {
        if self.access != Access::Type {
            return Ok(());
        }
        if !valid_dimensions(cols, rows) {
            return Err(invalid());
        }
        self.send(Command::Resize { cols, rows })
    }
    /// Control output for this view independently of the running agent.
    pub fn pause(&mut self, paused: bool) -> io::Result<()> {
        self.send(if paused {
            Command::Pause
        } else {
            Command::Resume
        })
    }
}

fn read_frame(reader: &mut Reader) -> io::Result<Frame> {
    let mut bytes = Vec::new();
    reader.take(FRAME as u64).read_until(b'\n', &mut bytes)?;
    if bytes.first().is_some_and(|first| *first != b'{') {
        return Err(invalid());
    }
    if bytes.last() != Some(&b'\n') {
        // Longer than a frame may be, or cut before its end.
        return Err(if bytes.len() == FRAME {
            invalid()
        } else {
            io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Remote terminal connection lost",
            )
        });
    }
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

impl Stream {
    /// Read one frame. A clean end has a reason. An unexpected EOF is a loss,
    /// between two frames or within one.
    pub fn read(&mut self) -> io::Result<Event> {
        match read_frame(&mut self.reader)? {
            Frame::Output { data_b64 } if data_b64.len() <= CHUNK.div_ceil(3) * 4 => {
                let bytes = STANDARD.decode(data_b64).map_err(|_| invalid())?;
                if bytes.len() > CHUNK {
                    return Err(invalid());
                }
                Ok(Event::Output(bytes))
            }
            Frame::Dropped => {
                self.repaint = true;
                Ok(Event::Dropped)
            }
            Frame::RepaintEnd if self.repaint => {
                self.repaint = false;
                Ok(Event::RepaintEnd)
            }
            Frame::Resized { cols, rows } if valid_dimensions(cols, rows) => {
                Ok(Event::Resized(cols, rows))
            }
            Frame::Ended { reason }
                if matches!(
                    reason.as_str(),
                    "process_exited" | "access_ended" | "connection_lost"
                ) =>
            {
                Ok(Event::Ended(reason))
            }
            _ => Err(invalid()),
        }
    }
}

#[derive(Serialize)]
struct Open<'a> {
    agent: &'a str,
    /// Only for a service that checks it, which takes no null.
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_registration_id: Option<&'a str>,
    cols: u16,
    rows: u16,
}

impl Connection {
    /// Verify the binding before opening an agent or a run view, as every later
    /// check does: a service that restarted since still serves the profile.
    /// Core grants access on the host. Run views require a watch grant.
    ///
    /// A machine older than [`TELLS_STOPPING`] that is stopping refuses an open
    /// as if the one that asks had been removed from the profile. Told so by the
    /// home, that one ends all its agents and leaves. So away from such a home a
    /// terminal is asked for only after a read that the home has just answered,
    /// whoever wants it. That makes it unlikely to meet a home that is stopping,
    /// not impossible.
    ///
    /// The name may be another agent's by now. So the service is told the
    /// `registration` that the caller expects, if it knows one, and refuses any
    /// other with `registration_changed` before it opens anything. The name of
    /// a run's view is never given again, so it carries none.
    ///
    /// A typing grant gives the session `size`, in columns and rows. Without
    /// one that a terminal can have, it is 80 x 24.
    pub fn open_terminal(
        &self,
        agent: &str,
        registration: Option<&str>,
        size: Option<(u16, u16)>,
    ) -> io::Result<(Stream, Writer, Close)> {
        if !crate::valid_agent(agent) {
            return Err(invalid());
        }
        let verify = || {
            self.handshake(None)
                .map_err(|error| verify_error(error, socket_rejected(&self.socket)))
        };
        let service = verify()?;
        let at_home = service.home;
        let checked = !super::runs::is_view(agent);
        // Saved panes can outlive a run's retained output. Recheck the
        // exact view before every upgrade, including after a lost stream.
        if let Some(id) = super::runs::view_id(agent) {
            match self.run(id) {
                Ok(run) if run.view() == Some(agent) => {}
                Ok(_) | Err(super::Error::Refused(404)) => {
                    return Err(io::Error::other(RUN_VIEW_ENDED));
                }
                Err(error) => return Err(run_error(error, socket_rejected(&self.socket))),
            }
        }
        if !at_home {
            self.hear_from_home()?;
        }
        let (cols, rows) = size
            .filter(|(cols, rows)| valid_dimensions(*cols, *rows))
            .unwrap_or((80, 24));
        let asked = Open {
            agent,
            expected_registration_id: registration.filter(|_| checked),
            cols,
            rows,
        };
        let (mut stream, writer, close) = open(&self.socket, &self.identity.profile_id, &asked)
            .map_err(|error| {
                // Nobody removes the home, and nobody else removes a machine. So
                // it is the agent's machine that is stopping.
                if refusal_code(&error) == Some("machine_removed")
                    && (at_home || self.runs_away_from_the_home(agent))
                {
                    io::Error::new(
                        io::ErrorKind::HostUnreachable,
                        "The agent's machine is not answering.",
                    )
                } else {
                    error
                }
            })?;
        stream.at_home = at_home;
        stream.checked = asked.expected_registration_id.is_some();
        verify()?;
        Ok((stream, writer, close))
    }

    /// Have the home answer now, unless it is known to be at [`TELLS_STOPPING`]
    /// or newer. A home that is stopping refuses the read for most of that time.
    /// What it says of its version spares every later open the read.
    fn hear_from_home(&self) -> io::Result<()> {
        if self.answers.home_tells_stopping() {
            return Ok(());
        }
        let machines = self
            .response(SERVICES, None, crate::RESPONSE_LIMIT)
            .and_then(|response| super::successful(&response).map(|()| response.body))
            .map_err(|error| match error {
                // Asked again, it would say the same for ever.
                super::Error::HomeMoved => verify_error(error, false),
                _ => io::Error::new(
                    io::ErrorKind::HostUnreachable,
                    "Cannot reach the profile's home.",
                ),
            })?;
        let version = home_of(&machines)
            .and_then(|home| home.version)
            .and_then(|version| semver::Version::parse(&version).ok());
        if version.is_some_and(|version| version >= TELLS_STOPPING) {
            self.answers.note_home_tells_stopping();
        }
        Ok(())
    }

    /// Whether `agent` is known to run on another machine than the profile's
    /// home, by what the home says now. No list has a run's view.
    fn runs_away_from_the_home(&self, agent: &str) -> bool {
        let read = |path| {
            self.response(path, None, crate::RESPONSE_LIMIT)
                .ok()
                .filter(|response| super::successful(response).is_ok())
                .map(|response| response.body)
        };
        let listed = read("/api/agents")
            .and_then(|agents| crate::decode(&agents))
            .and_then(|(_, mut details)| details.remove(agent));
        let Some(machine) = listed.and_then(|details| details.machine) else {
            return false;
        };
        let home = read(SERVICES).and_then(|machines| home_of(&machines));
        home.is_some_and(|home| home.id != machine.id)
    }
}

/// The profile's home among the machines that a read of [`SERVICES`] lists.
fn home_of(services: &[u8]) -> Option<crate::ProfileMachine> {
    let mut machines = crate::decode_machines(services)?.into_iter();
    machines.find(|machine| machine.home == Some(true))
}

/// A connection that closed or was cancelled before the terminal opened is a
/// lost connection the pane may retry; other HTTP failures are not.
fn transport(error: hyper::Error) -> io::Error {
    let kind = if error.is_closed() || error.is_incomplete_message() || error.is_canceled() {
        io::ErrorKind::UnexpectedEof
    } else {
        // A socket error, such as a reset, keeps its own kind.
        std::error::Error::source(&error)
            .and_then(|source| source.downcast_ref::<io::Error>())
            .map_or(io::ErrorKind::Other, io::Error::kind)
    };
    io::Error::new(kind, error)
}

/// A run lookup can fail at the profile home while the local instance
/// shared by other panes is healthy. Only binding or socket failures here
/// warrant refreshing the whole profile on reopen.
fn run_error(error: super::Error, rejected: bool) -> io::Error {
    use super::Error;
    if rejected || error.nothing_was_taken() {
        return verify_error(error, rejected);
    }
    match error {
        Error::Unavailable | Error::Refused(502..=504) => io::Error::new(
            io::ErrorKind::HostUnreachable,
            "Cannot reach the run's profile home.",
        ),
        Error::Invalid => invalid(),
        Error::Refused(status) => {
            let reason = format!("Run service returned {status}");
            if status == 500 {
                io::Error::other(Failed(reason))
            } else {
                io::Error::other(reason)
            }
        }
        _ => io::Error::other("Cannot read this run."),
    }
}

/// Why the profile check before an open failed. Only an unreachable or busy
/// (503) service, or one whose home is moving, reads as not connected, which
/// the pane may retry; a home that moved without this machine, a rejected
/// socket, or a refusal of the binding, the version or the profile's state, is
/// permission denied and waits.
fn verify_error(error: super::Error, rejected: bool) -> io::Error {
    match error {
        super::Error::BindingMismatch => io::Error::new(
            io::ErrorKind::AddrNotAvailable,
            "Workspace profile instance changed",
        ),
        super::Error::Unavailable
        | super::Error::Refused(503)
        | super::Error::HomeMoving { .. }
            if !rejected =>
        {
            io::Error::new(io::ErrorKind::NotConnected, "Workspace profile unavailable")
        }
        _ => io::Error::new(
            io::ErrorKind::PermissionDenied,
            error
                .home_refusal()
                .unwrap_or("Workspace profile unavailable"),
        ),
    }
}

/// Whether the profile socket is present but fails its ownership check. A
/// missing socket is a restarting service, not a rejection.
fn socket_rejected(socket: &std::path::Path) -> bool {
    local::owned(socket).is_err() && !socket_missing(socket)
}

fn socket_missing(socket: &std::path::Path) -> bool {
    std::fs::symlink_metadata(socket).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

fn open(
    socket: &std::path::Path,
    profile: &str,
    asked: &Open,
) -> io::Result<(Stream, Writer, Close)> {
    let agent = asked.agent;
    // A missing socket is a restarting service; a rejected one is a refusal.
    let uid = local::owned(socket).map_err(|_| {
        let kind = if socket_missing(socket) {
            io::ErrorKind::NotConnected
        } else {
            io::ErrorKind::Other
        };
        io::Error::new(kind, "Profile socket unavailable")
    })?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (prefix, socket, opened) = rt.block_on(async {
        tokio::time::timeout(TIMEOUT, async {
            let stream = tokio::net::UnixStream::connect(socket).await?;
            // Configure the blocking writer before the service can send a final
            // frame and close. Darwin rejects some socket options after EOF.
            use std::os::fd::AsFd;
            let socket = UnixStream::from(stream.as_fd().try_clone_to_owned()?);
            socket.set_write_timeout(Some(TIMEOUT))?;
            if stream.peer_cred()?.uid() != uid {
                return Err(invalid());
            }
            let (mut sender, connection) =
                hyper::client::conn::http1::handshake(TokioIo::new(stream))
                    .await
                    .map_err(transport)?;
            tokio::spawn(connection.with_upgrades());
            let request = Request::post("/api/terminals/open")
                .header("Host", "localhost")
                .header("x-agent-interface-profile-id", profile)
                .header("Connection", "Upgrade")
                .header("Upgrade", CARRIER)
                .header("Content-Type", "application/json")
                .body(Full::new(Bytes::from(serde_json::to_vec(asked)?)))
                .map_err(io::Error::other)?;
            let mut response = sender.send_request(request).await.map_err(transport)?;
            let status = response.status();
            if status != hyper::StatusCode::SWITCHING_PROTOCOLS {
                #[derive(Deserialize)]
                struct Detail {
                    code: String,
                    message: String,
                }
                // The home or the agent's machine cannot be reached now, or was
                // too slow to answer.
                let unreachable = matches!(status.as_u16(), 502..=504);
                let failed = status == hyper::StatusCode::INTERNAL_SERVER_ERROR;
                let body = match http_body_util::Limited::new(response.into_body(), FRAME)
                    .collect()
                    .await
                {
                    Ok(body) => body.to_bytes(),
                    // Cut short, it still has its status.
                    Err(_) if unreachable || failed => Bytes::new(),
                    Err(_) => return Err(invalid()),
                };
                let refused = serde_json::from_slice::<crate::DetailBody<Detail>>(&body)
                    .ok()
                    .map(|body| Refused {
                        reason: body.detail.message,
                        code: body.detail.code,
                    });
                tracing::debug!(
                    event = "terminal_open_refused",
                    status = status.as_u16(),
                    code = refused.as_ref().map(|refused| refused.code.as_str()),
                    "Terminal service refused an open"
                );
                let unread = || format!("Terminal service returned {status}");
                if failed {
                    let reason = refused.map_or_else(unread, |refused| refused.reason);
                    return Err(io::Error::other(Failed(reason)));
                }
                // Core also says so of a machine that knows no views of runs.
                let unsupported = status == hyper::StatusCode::SERVICE_UNAVAILABLE
                    && super::runs::is_view(agent)
                    && refused.as_ref().is_some_and(|r| r.code == "unavailable");
                let kind = if unreachable && !unsupported {
                    io::ErrorKind::HostUnreachable
                } else {
                    io::ErrorKind::Other
                };
                return Err(match refused {
                    Some(refused) => io::Error::new(kind, refused),
                    None => io::Error::new(kind, unread()),
                });
            }
            if response
                .headers()
                .get("upgrade")
                .and_then(|v| v.to_str().ok())
                != Some(CARRIER)
                || !response
                    .headers()
                    .get_all("connection")
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .flat_map(|v| v.split(','))
                    .any(|v| v.trim().eq_ignore_ascii_case("upgrade"))
            {
                return Err(invalid());
            }
            let parts = hyper::upgrade::on(&mut response)
                .await
                .map_err(transport)?
                .downcast::<TokioIo<tokio::net::UnixStream>>()
                .map_err(|_| invalid())?;
            // Hyper may have read part or all of the first frames with the 101.
            // Keep those bytes and include the opening grant in the handshake deadline.
            let stream = parts.io.into_inner();
            let mut bytes = parts.read_buf.to_vec();
            let mut searched = 0;
            let end = loop {
                if let Some(lf) = bytes[searched..].iter().position(|&b| b == b'\n') {
                    let end = searched + lf + 1;
                    if end > FRAME {
                        return Err(invalid());
                    }
                    break end;
                }
                searched = bytes.len();
                if searched >= FRAME {
                    return Err(invalid());
                }
                stream.readable().await?;
                let mut buf = [0; 8192];
                match stream.try_read(&mut buf) {
                    Ok(0) => {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "Remote terminal connection lost",
                        ));
                    }
                    Ok(n) => bytes.extend_from_slice(&buf[..n]),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                    Err(e) => return Err(e),
                }
            };
            let opened = serde_json::from_slice::<Frame>(&bytes[..end]).map_err(|_| invalid())?;
            Ok((Bytes::from(bytes).slice(end..), socket, opened))
        })
        .await
        .map_err(|elapsed| io::Error::new(io::ErrorKind::TimedOut, elapsed))?
    })?;
    socket.set_nonblocking(false)?;
    let reader = BufReader::new(Cursor::new(prefix).chain(socket.try_clone()?));
    let Frame::Opened {
        agent: opened,
        access,
        cols,
        rows,
    } = opened
    else {
        return Err(invalid());
    };
    if opened != agent
        || !valid_dimensions(cols, rows)
        || (super::runs::is_view(agent) && access != Access::Watch)
    {
        return Err(invalid());
    }
    let close = Close(socket.try_clone()?);
    Ok((
        Stream {
            reader,
            access,
            size: (cols, rows),
            at_home: false,
            checked: false,
            repaint: true,
        },
        Writer { socket, access },
        close,
    ))
}

#[cfg(test)]
mod tests;
