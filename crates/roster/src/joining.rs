//! Joining a profile another machine is home to, from this machine: the
//! changes of a join, followed on this machine's own service socket. That
//! socket names no profile, since none is joined yet; the service answers
//! only its own user, and only outside an agent's terminal. Starting, retrying and cancelling a join go through
//! `agent-interface setup` instead.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;

use crate::{profiles::stream::Frames, transport::local};

/// How long the push stream may stay silent before it counts as broken.
const QUIET: Duration = Duration::from_secs(45);

/// Where a join stands, as the service words it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Progress {
    /// The join's ID: the `request_id` of the `join_profile` request.
    pub join_id: String,
    /// The profile being joined, once known.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub profile_id: Option<String>,
    /// That profile's name, once known.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub profile_name: Option<String>,
    /// Where the join stands.
    pub step: Step,
    /// This machine's fingerprint (`SHA256:...`), which an approver on the
    /// profile checks before approving, once the join waits for approval.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub fingerprint: Option<String>,
    /// The exchange the approval belongs to.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub exchange: Option<String>,
    /// When the request lapses, in RFC 3339.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub expires_at: Option<String>,
    /// The service's own words about an ending.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub message: Option<String>,
    /// Why a join failed, such as `pro_required`.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub reason: Option<String>,
    /// What needed Pro, when `reason` is `pro_required`.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub feature: Option<String>,
}

/// The steps of a join. A step this app doesn't know is kept as written.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// Reaching the home.
    Connecting,
    /// An approver on the profile checks this machine's fingerprint and
    /// answers.
    WaitingForApproval,
    /// The machine is a member of the profile.
    Joined,
    /// The profile's owner, or an agent with the Machines capability,
    /// denied the request.
    Denied,
    /// The request lapsed.
    Expired,
    /// The join could not go on; `reason` and `message` say why.
    Failed,
    /// This machine gave the join up.
    Cancelled,
    /// A step a newer service has.
    #[serde(untagged)]
    Other(String),
}

/// Why following the joins ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The service refused the call as not this machine's operator: the app
    /// runs inside an agent's terminal.
    Forbidden,
    /// Another refusal, with its status.
    Refused(u16),
    /// A socket path this app can't use.
    Invalid,
    /// The service could not be reached.
    Unavailable,
}

/// This machine's service: its socket, under the Core folder.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Machine {
    socket: PathBuf,
}

impl Machine {
    /// The service of the Core folder `env` names, as Core finds it:
    /// `AGENT_INTERFACE_CORE_DIR`, else `XDG_DATA_HOME/agent-interface-core`, else
    /// `HOME/.local/share/agent-interface-core`. A relative value counts as unset.
    pub fn from_env(env: &dyn Fn(&str) -> Option<OsString>) -> Option<Self> {
        let absolute = |name: &str| {
            env(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let folder = absolute("AGENT_INTERFACE_CORE_DIR")
            .or_else(|| absolute("XDG_DATA_HOME").map(|data| data.join("agent-interface-core")))
            .or_else(|| {
                absolute("HOME").map(|home| home.join(".local/share/agent-interface-core"))
            })?;
        Some(Self::at(&folder))
    }

    /// The service of the Core folder `folder`.
    pub fn at(folder: &Path) -> Self {
        Self {
            socket: folder.join("service.sock"),
        }
    }

    /// Which listener is bound to this machine's own service socket: another one
    /// after each start of the service. It may have ended. No request is sent.
    pub fn bound(&self) -> Option<(u64, i64, i64)> {
        use std::os::unix::fs::MetadataExt;
        let socket = std::fs::symlink_metadata(&self.socket).ok()?;
        Some((socket.ino(), socket.mtime(), socket.mtime_nsec()))
    }

    /// Is there a listener on this machine's own service socket? A silent
    /// listener counts. Only absence and connection refusal mean stopped.
    /// No request is sent. Run off the interface thread.
    pub fn listening(&self) -> Option<bool> {
        use std::{fs, io::ErrorKind, os::unix::fs::MetadataExt};

        let folder = fs::metadata(self.socket.parent()?).ok()?;
        if !folder.is_dir() || folder.uid() != rustix::process::geteuid().as_raw() {
            return None;
        }
        if fs::symlink_metadata(&self.socket).is_err_and(|e| e.kind() == ErrorKind::NotFound) {
            return Some(false);
        }
        local::owned(&self.socket).ok()?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        runtime.block_on(async {
            let connect = tokio::net::UnixStream::connect(&self.socket);
            match tokio::time::timeout(Duration::from_secs(1), connect)
                .await
                .ok()?
            {
                Ok(_) => Some(true),
                Err(e)
                    if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) =>
                {
                    Some(false)
                }
                Err(_) => None,
            }
        })
    }

    /// Read this Core installation's persistent machine identity from
    /// `GET /api/machine` on `service.sock`. Requires protocol version 2 and
    /// a valid 64-lowercase-hex machine identity so malformed replies never
    /// produce a bogus recovery digest.
    pub fn machine_id(&self) -> Result<String, Error> {
        #[derive(Deserialize)]
        struct MachineReply {
            protocol_version: u32,
            machine: MachineField,
        }
        #[derive(Deserialize)]
        struct MachineField {
            id: String,
        }
        let response = local::service_response(
            self.socket()?,
            "/api/machine",
            crate::RESPONSE_LIMIT,
            Duration::from_secs(3),
        )
        .map_err(|status| match status {
            Some(403) => Error::Forbidden,
            Some(status) => Error::Refused(status),
            None => Error::Unavailable,
        })?;
        if response.status != 200 {
            return Err(match response.status {
                403 => Error::Forbidden,
                status => Error::Refused(status),
            });
        }
        let reply: MachineReply =
            serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        if reply.protocol_version != 2 || !crate::is_lower_hex(&reply.machine.id, 64) {
            return Err(Error::Invalid);
        }
        Ok(reply.machine.id)
    }

    /// Follow every join of this machine's service until `live` is false,
    /// calling `changed` with each one's progress: first where each stands,
    /// then each change. The stream does not resume, so a stream opened again
    /// starts over. A stream that ends while `live` is an error. Blocks its
    /// caller, which is an I/O worker of its own.
    pub fn watch(
        &self,
        live: &dyn Fn() -> bool,
        changed: &mut dyn FnMut(Progress),
    ) -> Result<(), Error> {
        let mut frames = Frames::default();
        local::stream(
            self.socket()?,
            "/api/stream",
            None,
            None,
            QUIET,
            live,
            &mut |bytes| {
                frames.push(bytes, &mut |read| {
                    if read.kind == b"join.progress"
                        && let Ok(progress) = serde_json::from_slice::<Progress>(read.data)
                    {
                        changed(progress);
                    }
                })
            },
        )
        .map_err(|status| match status {
            Some(403) => Error::Forbidden,
            Some(status) => Error::Refused(status),
            None => Error::Unavailable,
        })
    }

    pub(crate) fn socket(&self) -> Result<&str, Error> {
        self.socket.to_str().ok_or(Error::Invalid)
    }
}

#[cfg(test)]
mod tests;
