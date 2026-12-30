//! Getting this machine's own service going, through `agent-interface setup`:
//! `start_service`. It makes or changes no profile. That the service answers
//! says nothing of which profiles it serves: its own list does.

use super::{DecodedLine, Error, LineBuffer, SCHEMA_VERSION, decode_line_version, request_id_form};
use serde_json::json;

/// The setup actions that get the service going.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Start the service unless it answers.
    Start,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Action::Start => "start_service",
        }
    }
}

/// One request's exact bytes. Its ID is this action's alone: sent again, it
/// is the same request.
pub struct Request {
    request_id: String,
    action: Action,
    bytes: Vec<u8>,
}

impl Request {
    /// The request `action` under `request_id`.
    pub fn new(action: Action, request_id: &str) -> Result<Self, Error> {
        if !request_id_form(request_id) {
            return Err(Error::Invalid);
        }
        let body =
            json!({"schema_version":SCHEMA_VERSION,"request_id":request_id,"action":action.name()});
        Ok(Self {
            request_id: request_id.into(),
            action,
            bytes: serde_json::to_vec(&body).map_err(|_| Error::Invalid)?,
        })
    }

    /// The exact bytes to send.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// A fresh decoder of one run.
    pub fn stream(&self) -> Stream {
        Stream {
            lines: LineBuffer::default(),
            decoder: Decoder {
                request_id: self.request_id.clone(),
                action: self.action,
                sequence: 0,
                result: None,
            },
        }
    }
}

/// What a result says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The service answers.
    Answers,
    /// Setup stopped: its code, retry and message say why and what follows.
    Stopped,
}

/// A validated progress step or result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// As it came, including one this app doesn't know.
    pub status: String,
    /// A result's code.
    pub code: Option<String>,
    /// A result's retry policy, such as `same_request` or `new_request`.
    pub retry: Option<String>,
    /// A result's message as one bounded line.
    pub message: Option<String>,
    /// What a result says, on results only.
    pub outcome: Option<Outcome>,
}

/// A bounded JSON-lines decoder of one run of one request. Any malformed,
/// foreign or contradictory line poisons the run.
pub struct Stream {
    lines: LineBuffer,
    decoder: Decoder,
}

struct Decoder {
    request_id: String,
    action: Action,
    sequence: u64,
    result: Option<Event>,
}

impl Stream {
    /// Decode the complete lines in `bytes`, keeping a partial one.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Event>, Error> {
        self.lines.push(bytes, |line| self.decoder.line(line))
    }

    /// The run's one result, once its output is whole. The process's exit
    /// status is the caller's to check.
    pub fn finish(self) -> Result<Event, Error> {
        let Self { lines, mut decoder } = self;
        lines.finish(|line| decoder.line(line))?;
        decoder.result.ok_or(Error::Invalid)
    }
}

impl Decoder {
    fn line(&mut self, bytes: &[u8]) -> Result<Event, Error> {
        let decoded = decode_line_version(
            bytes,
            SCHEMA_VERSION,
            &self.request_id,
            self.sequence,
            self.result.is_some(),
            self.action.name(),
        )?;
        let (seq, event) = match decoded {
            DecodedLine::Step { seq, status, .. } => (
                seq,
                Event {
                    status,
                    code: None,
                    retry: None,
                    message: None,
                    outcome: None,
                },
            ),
            DecodedLine::Result {
                seq,
                status,
                code,
                retry,
                message,
            } => {
                let outcome = self.outcome(&status, &code, &retry)?;
                let event = Event {
                    status,
                    code: Some(code),
                    retry: Some(retry),
                    message,
                    outcome: Some(outcome),
                };
                self.result = Some(event.clone());
                (seq, event)
            }
        };
        self.sequence = seq;
        Ok(event)
    }

    /// What a result with `status`, `code` and `retry` says. A known code with
    /// a status or retry it never has poisons the run.
    fn outcome(&self, status: &str, code: &str, retry: &str) -> Result<Outcome, Error> {
        // The status and retries each known code comes with, by action. Any
        // other code is setup's own to explain.
        let expected: Option<(&str, &[&str])> = match (self.action, code) {
            (Action::Start, "service_running") => Some(("completed", &["none"])),
            (Action::Start, "runtime_missing" | "service_unavailable" | "outcome_unknown") => {
                Some(("action_required", &["same_request"]))
            }
            (Action::Start, "installation_conflict") => {
                Some(("failed", &["none", "same_request", "new_request"]))
            }
            (Action::Start, "operator_required") => Some(("failed", &["none"])),
            (Action::Start, "setup_failed") => Some(("failed", &["same_request"])),
            (Action::Start, "invalid_request") => Some(("failed", &["new_request"])),
            _ => None,
        };
        if expected.is_some_and(|(its, retries)| its != status || !retries.contains(&retry)) {
            return Err(Error::Invalid);
        }
        Ok(match (self.action, code) {
            (Action::Start, "service_running") => Outcome::Answers,
            _ => Outcome::Stopped,
        })
    }
}

#[cfg(test)]
mod tests;
