//! Which tmux talks to a running server.
//!
//! An update of tmux leaves the running server as it was, and a tmux opens the
//! terminals only of a server close to its own version. So a server gets the
//! tmux of its own version where one is here, else the newest.

use std::{
    collections::BTreeMap,
    fmt, io,
    path::{Path, PathBuf},
    process::Output,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use crate::{
    connection, discovery,
    own::{FileState, Places, Tmux, newness, state},
};

const ANSWER: Duration = Duration::from_secs(3);

/// A terminal's server runs, and no tmux here can open it.
#[derive(Debug)]
struct Mismatch {
    /// The server's version, unless it refuses to say it to an older tmux.
    server: Option<String>,
}

impl std::error::Error for Mismatch {}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.server {
            Some(version) => write!(
                f,
                "This terminal runs on tmux {version}, and no tmux on this computer can open it. \
                 Restart the computer to open it anew: what runs in this terminal ends then. \
                 Or install tmux {version} to keep it."
            ),
            None => f.write_str(
                "This terminal runs on a newer tmux than any on this computer. Update tmux to \
                 open it. Or restart the computer to open it anew: what runs in this terminal \
                 ends then.",
            ),
        }
    }
}

/// Whether this failure says that no tmux here can open the terminal's server.
pub fn mismatched(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|error| error.is::<Mismatch>())
}

/// The tmux for a command to the server at `socket`, or to start one there if
/// none runs. May ask each tmux here for its version and the server for its
/// own, once each, so call on a worker, never under a lock.
pub fn tmux_for(socket: &Path) -> io::Result<PathBuf> {
    Places::here(&std::env::var_os("PATH").unwrap_or_default()).for_server(socket, false)
}

/// Ask every tmux that a server here may need for its version. It is
/// remembered, so call this on a worker before a lock under which servers are
/// asked: the first start of a file can take long.
pub fn prepare() {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let places = Places::here(&path);
    if places.brought() {
        places.all();
    } else {
        // It says itself what is wrong with it, where it is used.
        let _ = places.choose();
    }
}

/// As [`tmux_for`], after the server at `socket` refused the tmux used.
pub(crate) fn look(socket: &Path) -> io::Result<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let places = Places::here(&path);
    match running(socket) {
        Some(server) => places.look(socket, server),
        None => places.choose(),
    }
}

/// What is known of the server at a socket.
#[derive(Clone)]
struct Known {
    server: FileState,
    version: Option<String>,
    /// The tmux its commands use; none if it refuses each.
    tmux: Option<Tmux>,
    /// Those that cannot open its terminals, or are no closer to its version
    /// than one that could not. None of them is tried again.
    refused: Vec<Tmux>,
}

fn known() -> MutexGuard<'static, BTreeMap<PathBuf, Known>> {
    static KNOWN: Mutex<BTreeMap<PathBuf, Known>> = Mutex::new(BTreeMap::new());
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

fn learn(socket: &Path, server: FileState, change: impl FnOnce(&mut Known)) {
    let new = Known {
        server,
        version: None,
        tmux: None,
        refused: Vec::new(),
    };
    let mut all = known();
    let known = all.entry(socket.to_owned()).or_insert_with(|| new.clone());
    if known.server != server {
        *known = new;
    }
    change(known);
}

/// The server that listens at `socket`. Its first client and its last change
/// the socket's mode, so the time of that says nothing; when it was made does.
fn running(socket: &Path) -> Option<FileState> {
    let server = state(&socket.metadata().ok()?);
    (!discovery::no_server(socket)).then_some(server)
}

/// Ask the server at `socket` for its version.
fn ask(tmux: &Path, socket: &Path) -> io::Result<Output> {
    let mut query = connection::with(tmux, socket)?;
    query.args(["display-message", "-p", "#{version}"]);
    discovery::capture(query, ANSWER)
}

fn said(output: &Output) -> Option<String> {
    let version = std::str::from_utf8(&output.stdout).ok()?.trim();
    (output.status.success() && !version.is_empty()).then(|| version.to_owned())
}

/// Whether a server newer than the tmux that asked dropped it unheard. It
/// goes on running, unlike one that ended meanwhile.
pub(crate) fn refuses(socket: &Path, output: &Output) -> bool {
    !output.status.success()
        && String::from_utf8_lossy(&output.stderr).contains("server exited unexpectedly")
        && running(socket).is_some()
}

impl Places<'_> {
    /// The tmux for the server at `socket`; with `attach` for a client that
    /// stays, where it says at once that none can open the terminal, if known.
    pub(crate) fn for_server(&self, socket: &Path, attach: bool) -> io::Result<PathBuf> {
        let before = known().get(socket).cloned();
        // Who has only a tmux of their own pays for no question.
        if before.is_none() && !self.brought() {
            return self.choose();
        }
        let Some(server) = running(socket) else {
            return self.choose();
        };
        match before.filter(|known| known.server == server) {
            Some(Known {
                tmux: Some(tmux),
                refused,
                ..
            }) if tmux.is_there() && !(attach && !refused.is_empty()) => Ok(tmux.path),
            None if !self.brought() => self.choose(),
            _ => self.look(socket, server),
        }
    }

    /// After a client of `tmux` did not get in, though the server answered all
    /// else meanwhile. Fine if there is another tmux to try, else what to say.
    /// `own` is the version that `tmux` says.
    pub(crate) fn kept_out(&self, socket: &Path, tmux: &Path, own: &str) -> io::Result<()> {
        let unexplained = || io::Error::other("Control client did not attach");
        let server = running(socket).ok_or_else(unexplained)?;
        let version = ask(tmux, socket)
            .ok()
            .and_then(|output| said(&output))
            .filter(|version| version != own)
            .ok_or_else(unexplained)?;
        let mut refused = self.all();
        refused.retain(|other| other.path == tmux || other.version != version);
        let tried = refused.iter().find(|other| other.path == tmux);
        // Every other command of it works.
        let tried = tried.cloned().ok_or_else(unexplained)?;
        learn(socket, server, |known| {
            known.version = Some(version);
            known.tmux = Some(tried);
            known.refused.extend(refused);
        });
        self.look(socket, server).map(drop)
    }

    /// Choose anew among all that are here now.
    pub(crate) fn look(&self, socket: &Path, server: FileState) -> io::Result<PathBuf> {
        let (mut version, refused) = known()
            .get(socket)
            .filter(|known| known.server == server)
            .map(|known| (known.version.clone(), known.refused.clone()))
            .unwrap_or_default();
        let mut here = self.all();
        here.retain(|tmux| !refused.contains(tmux));
        // Of two alike the person's own, which comes first.
        let newest = here.iter().rev().max_by_key(|tmux| newness(&tmux.version));
        let Some(newest) = newest else {
            return if refused.is_empty() {
                self.choose()
            } else {
                Err(io::Error::other(Mismatch { server: version }))
            };
        };
        if version.is_none() {
            let output = ask(&newest.path, socket)?;
            version = said(&output);
            if version.is_none() {
                if refuses(socket, &output) {
                    learn(socket, server, |known| {
                        known.tmux = None;
                        known.refused.extend(here);
                    });
                    return Err(io::Error::other(Mismatch { server: None }));
                }
                // The command that needs it gets the same answer, and says it.
                return Ok(newest.path.clone());
            }
        }
        let exact = here
            .iter()
            .find(|tmux| version.as_ref() == Some(&tmux.version));
        let tmux = exact.unwrap_or(newest).clone();
        let path = tmux.path.clone();
        learn(socket, server, |known| {
            known.version = version;
            known.tmux = Some(tmux);
        });
        Ok(path)
    }
}

#[cfg(test)]
mod tests;
