//! Machines asking to join the profile, on the profile's socket: the requests
//! waiting for the owner, the owner's approval or denial of one, and word of
//! each request that opens or closes. Every machine of the profile hears
//! them; the service answers only the operator, outside an agent's terminal.

use std::time::Duration;

use serde::Deserialize;

use super::{AddError, Connection, Error, added, stream::Frames, successful, valid_id};
use crate::{RESPONSE_LIMIT, transport::local, views::encode};

const ROOT: &str = "/api/profile/join-requests";
/// The service writes a comment every 15 seconds while nothing else happens.
const QUIET: Duration = Duration::from_secs(45);

/// A machine waiting for the owner to let it join.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Request {
    /// The request's ID, which approval and denial name.
    pub id: String,
    /// The asking machine's ID.
    pub machine_id: String,
    /// The name the asking machine gave itself.
    pub machine_name: String,
    /// Six digits, as text, that the asking machine shows too.
    pub number: String,
    /// When the request lapses.
    pub expires_at: String,
}

#[derive(Deserialize)]
struct List {
    requests: Vec<Request>,
}

/// How a join request closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The machine joined the profile.
    Approved,
    /// The owner refused it.
    Denied,
    /// The join could not complete; the machine must ask again.
    Failed,
    /// The request lapsed; the machine must ask again.
    Expired,
    /// The machine gave it up.
    Cancelled,
    /// An outcome this app does not know.
    #[serde(other)]
    Closed,
}

/// The reply to an approval or denial.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Closed {
    /// The request's ID.
    pub id: String,
    /// How it closed.
    pub outcome: Outcome,
}

impl Connection {
    /// The join requests waiting for the owner. A service without the route
    /// is `Unsupported`.
    pub fn join_requests(&self) -> Result<Vec<Request>, Error> {
        let response = self.response(ROOT, None, RESPONSE_LIMIT)?;
        if response.status == 404 {
            return Err(Error::Unsupported);
        }
        successful(&response)?;
        let list: List = serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        Ok(list.requests)
    }

    /// Approve or deny request `id` under `key`, kept by the caller so a
    /// repeat after a lost reply gets the first answer. A refusal keeps the
    /// service's reason, written for the person, and one without a reason
    /// keeps its status.
    pub fn answer_join_request(
        &self,
        id: &str,
        approve: bool,
        key: &str,
    ) -> Result<Closed, AddError> {
        if !valid_id(id) || matches!(id, "." | "..") || !valid_id(key) || key.len() > 1024 {
            return Err(Error::Invalid.into());
        }
        let verb = if approve { "approve" } else { "deny" };
        let path = format!("{ROOT}/{}/{verb}", encode(id));
        let response = self.write("POST", &path, None, Some(key))?;
        if (400..500).contains(&response.status) {
            added(&response)?;
        }
        successful(&response)?;
        // A reply that can't be read leaves the answer's outcome unknown, as
        // a lost one does: a repeat under the same key reads it again.
        let closed: Closed =
            serde_json::from_slice(&response.body).map_err(|_| Error::Unavailable)?;
        if closed.id != id {
            return Err(Error::BindingMismatch.into());
        }
        Ok(closed)
    }

    /// Follow this profile's push stream until `live` is false, calling
    /// `changed` when the stream opens and whenever a join request opens or
    /// closes or events were missed: each is a moment to read the requests
    /// again. A request that closed comes with how, when the frame says it.
    /// A service without the stream is `Unsupported`; a stream that ends
    /// while `live` is an error. Blocks its caller, an I/O worker.
    pub fn watch_join_requests(
        &self,
        live: &dyn Fn() -> bool,
        changed: &mut dyn FnMut(Option<Closed>),
    ) -> Result<(), Error> {
        let mut frames = Frames::default();
        local::stream(
            self.socket.to_str().ok_or(Error::Invalid)?,
            "/api/stream?kinds=join.request,join.request.closed,resync",
            Some(&self.identity.profile_id),
            None,
            QUIET,
            live,
            &mut |bytes| {
                frames.push(bytes, &mut |kind, data| {
                    if let Some(closed) = frame(kind, data) {
                        changed(closed);
                    }
                })
            },
        )
        .map_err(|status| match status {
            Some(404) => Error::Unsupported,
            Some(status) => Error::Refused(status),
            None => Error::Unavailable,
        })
    }

    /// As [`Self::watch_join_requests`], woken directly by `cancel` without idle polling.
    pub fn watch_join_requests_with_cancel(
        &self,
        cancel: &crate::StreamCancel,
        changed: &mut dyn FnMut(Option<Closed>),
    ) -> Result<(), Error> {
        let mut frames = Frames::default();
        local::stream_with_cancel(
            self.socket.to_str().ok_or(Error::Invalid)?,
            "/api/stream?kinds=join.request,join.request.closed,resync",
            Some(&self.identity.profile_id),
            None,
            QUIET,
            cancel,
            &mut |bytes| {
                frames.push(bytes, &mut |kind, data| {
                    if let Some(closed) = frame(kind, data) {
                        changed(closed);
                    }
                })
            },
        )
        .map_err(|status| match status {
            Some(404) => Error::Unsupported,
            Some(status) => Error::Refused(status),
            None => Error::Unavailable,
        })
    }
}

/// What a frame of `kind` with `data` changes: none when it changes no
/// request, else the closure it carries, if any.
fn frame(kind: &[u8], data: &[u8]) -> Option<Option<Closed>> {
    match kind {
        b"hello" | b"join.request" | b"resync" => Some(None),
        b"join.request.closed" => Some(serde_json::from_slice(data).ok()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn the_waiting_requests_read() {
        let list: List =
            serde_json::from_str(include_str!("setup/fixtures/join-requests.json")).unwrap();
        assert_eq!(
            list.requests,
            [Request {
                id: "0190c3a2c1107a3b8c9d0e1f2a3b4c5e".into(),
                machine_id: "1b2c3d4e5f6a7b8c9d0e1f2a8f4e2b1c9d3a7e6f5b0c1d2e3f4a5b6c7d8e9f0a"
                    .into(),
                machine_name: "desktop".into(),
                number: "042917".into(),
                expires_at: "2026-11-10T12:05:00Z".into(),
            }]
        );
    }

    #[test]
    fn closed_requests_read_with_unknown_outcomes_as_closed() {
        let approved: Closed =
            serde_json::from_str(include_str!("setup/fixtures/join-request-closed.json")).unwrap();
        assert_eq!(approved.outcome, Outcome::Approved);
        let cancelled: Closed = serde_json::from_str(include_str!(
            "setup/fixtures/join-request-closed-cancelled.json"
        ))
        .unwrap();
        assert_eq!(cancelled.outcome, Outcome::Cancelled);
        let later: Closed = serde_json::from_str(r#"{"id":"a","outcome":"withdrawn"}"#).unwrap();
        assert_eq!(later.outcome, Outcome::Closed);
    }

    #[test]
    fn the_service_frames_ask_for_a_read_and_carry_closures() {
        let read = |fixture: &str| {
            let event: Value = serde_json::from_str(fixture).unwrap();
            let text = format!(
                "id: {}\nevent: {}\ndata: {}\n\n",
                event["id"].as_str().unwrap(),
                event["event"].as_str().unwrap(),
                event["data"]
            );
            let mut seen = Vec::new();
            assert!(Frames::default().push(text.as_bytes(), &mut |kind, data| {
                seen.push(frame(kind, data))
            }));
            assert_eq!(seen.len(), 1);
            seen.into_iter().next().unwrap().unwrap()
        };
        assert_eq!(
            read(include_str!("setup/fixtures/stream-join-request.json")),
            None
        );
        assert_eq!(
            read(include_str!(
                "setup/fixtures/stream-join-request-closed.json"
            )),
            Some(Closed {
                id: "0190c3a2c1107a3b8c9d0e1f2a3b4c5e".into(),
                outcome: Outcome::Denied
            })
        );
        assert_eq!(frame(b"hello", b"{}"), Some(None));
        assert_eq!(frame(b"join.request.closed", b"nonsense"), Some(None));
        assert_eq!(frame(b"agent.state", b"{}"), None);
    }
}
