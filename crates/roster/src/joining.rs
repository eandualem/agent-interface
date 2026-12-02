//! Joining a profile another machine is home to, from this machine: where a
//! join stands, the confirmation of its number, and its changes, all on this
//! machine's own service socket. That socket names no profile, since none is
//! joined yet; the service answers only its own user, and only outside an
//! agent's terminal. Starting, retrying and cancelling a join go through
//! `backbone setup` instead.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;

use crate::{
    RESPONSE_LIMIT,
    profiles::stream::Frames,
    transport::local::{self, Response},
};

/// How long one read or confirmation may take.
const WAIT: Duration = Duration::from_secs(10);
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
    /// The six digits both machines show, once they exist.
    #[serde(default, deserialize_with = "crate::lenient")]
    pub number: Option<String>,
    /// The exchange the number belongs to, which a confirmation names.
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
    /// The number exists; the person joining compares and confirms it.
    AwaitingConfirmation,
    /// Confirmed; the owner compares the number and answers.
    WaitingForApproval,
    /// The machine is a member of the profile.
    Joined,
    /// The owner said no.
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

impl Step {
    /// Whether the join has ended and will not change again.
    pub fn ended(&self) -> bool {
        matches!(
            self,
            Step::Joined | Step::Denied | Step::Expired | Step::Failed | Step::Cancelled
        )
    }
}

/// Why a read or confirmation gave no progress.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The service no longer waits for this number's confirmation: it has
    /// none yet, another exchange replaced it, or it lapsed. Read the join
    /// again and show the number it has now.
    NotAwaitingConfirmation,
    /// The service started no such join since it started.
    UnknownJoin,
    /// The service refused the call as not this machine's operator: the app
    /// runs inside an agent's terminal.
    Forbidden,
    /// Another refusal, with its status.
    Refused(u16),
    /// An ID or answer this app can't use.
    Invalid,
    /// The service could not be reached.
    Unavailable,
}

/// This machine's service: its socket, under the Backbone folder.
#[derive(Debug, PartialEq, Eq)]
pub struct Machine {
    socket: PathBuf,
}

impl Machine {
    /// The service of the Backbone folder `env` names, as Backbone finds it:
    /// `BACKBONE_DIR`, else `XDG_DATA_HOME/backbone`, else
    /// `HOME/.local/share/backbone`. A relative value counts as unset.
    pub fn from_env(env: &dyn Fn(&str) -> Option<OsString>) -> Option<Self> {
        let absolute = |name: &str| {
            env(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        let folder = absolute("BACKBONE_DIR")
            .or_else(|| absolute("XDG_DATA_HOME").map(|data| data.join("backbone")))
            .or_else(|| absolute("HOME").map(|home| home.join(".local/share/backbone")))?;
        Some(Self::at(&folder))
    }

    /// The service of the Backbone folder `folder`.
    pub fn at(folder: &Path) -> Self {
        Self {
            socket: folder.join("service.sock"),
        }
    }

    /// Where the join `join_id` stands.
    pub fn progress(&self, join_id: &str) -> Result<Progress, Error> {
        id(join_id)?;
        let response = local::service_response(
            self.socket()?,
            &format!("/api/machine/joins/{join_id}"),
            RESPONSE_LIMIT,
            WAIT,
        )
        .map_err(unreached)?;
        answer(response, join_id)
    }

    /// Confirm that a machine of the profile shows the number of `exchange`
    /// for the join `join_id`, under `request_id`: a repeat after a lost
    /// reply gets the first answer. Gives where the join stands then.
    pub fn confirm(
        &self,
        join_id: &str,
        exchange: &str,
        request_id: &str,
    ) -> Result<Progress, Error> {
        self.confirm_if(join_id, exchange, request_id, &|| true)
    }

    /// As [`Machine::confirm`], sending nothing unless `go` still holds the
    /// moment the request would go out; [`Error::Unavailable`] then.
    pub fn confirm_if(
        &self,
        join_id: &str,
        exchange: &str,
        request_id: &str,
        go: &dyn Fn() -> bool,
    ) -> Result<Progress, Error> {
        id(join_id)?;
        id(exchange)?;
        id(request_id)?;
        let response = local::machine_write(
            self.socket()?,
            &format!("/api/machine/joins/{join_id}/confirm?exchange={exchange}"),
            Some(request_id),
            go,
            RESPONSE_LIMIT,
            WAIT,
        )
        .map_err(unreached)?;
        answer(response, join_id)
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
                frames.push(bytes, &mut |kind, data| {
                    if kind == b"join.progress"
                        && let Ok(progress) = serde_json::from_slice::<Progress>(data)
                        && id(&progress.join_id).is_ok()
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

    fn socket(&self) -> Result<&str, Error> {
        self.socket.to_str().ok_or(Error::Invalid)
    }
}

/// A join, exchange or request ID: 32 lowercase hexadecimal digits.
fn id(value: &str) -> Result<(), Error> {
    if value.len() == 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        Ok(())
    } else {
        Err(Error::Invalid)
    }
}

fn unreached(_: Option<u16>) -> Error {
    Error::Unavailable
}

/// The progress of `join_id` in a successful answer, or the refusal's meaning.
fn answer(response: Response, join_id: &str) -> Result<Progress, Error> {
    if response.body.len() > RESPONSE_LIMIT {
        return Err(Error::Invalid);
    }
    match response.status {
        200 => {
            let progress: Progress =
                serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
            if progress.join_id == join_id {
                Ok(progress)
            } else {
                Err(Error::Invalid)
            }
        }
        403 => Err(Error::Forbidden),
        status @ (404 | 409) => {
            #[derive(Deserialize)]
            struct Refusal {
                detail: Detail,
            }
            #[derive(Deserialize)]
            struct Detail {
                code: String,
                #[serde(default)]
                join_id: Option<String>,
            }
            let detail = serde_json::from_slice::<Refusal>(&response.body)
                .map(|refusal| refusal.detail)
                .ok();
            Err(match (status, detail) {
                (409, Some(detail)) if detail.code == "not_awaiting_confirmation" => {
                    Error::NotAwaitingConfirmation
                }
                // A service without the route refuses `not_found` without
                // naming a join.
                (404, Some(detail))
                    if detail.code == "not_found" && detail.join_id.as_deref() == Some(join_id) =>
                {
                    Error::UnknownJoin
                }
                _ => Error::Refused(status),
            })
        }
        status => Err(Error::Refused(status)),
    }
}

#[cfg(test)]
mod tests;
