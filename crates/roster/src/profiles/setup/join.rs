//! Joining a profile another machine is home to, through `backbone setup`:
//! the profiles open for joining on the local network (`discover_profiles`),
//! the join itself (`join_profile`), sent again unchanged until it ends, and
//! its cancellation (`cancel_join_profile`). The join's ID on this machine is
//! the request's own ID. Its number is confirmed on this machine's service,
//! as [`crate::joining`] does.

use super::{
    DataWire, EVENT_LIMIT, Error, LINE_LIMIT, OUTPUT_LIMIT, REQUEST_LIMIT, ResultWire,
    SCHEMA_VERSION, StepWire, Wire, hex, one_line, request_id_form, token, unique_keys, valid_id,
};
use serde::Deserialize;
use serde_json::{Value, json};

/// The setup actions of a join.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// List the profiles announced on the local network.
    Discover,
    /// Start the join, or ask again where it stands.
    Join,
    /// Give the join up.
    Cancel,
}

impl Action {
    fn name(self) -> &'static str {
        match self {
            Action::Discover => "discover_profiles",
            Action::Join => "join_profile",
            Action::Cancel => "cancel_join_profile",
        }
    }
}

/// How a join names the profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Start {
    /// A profile found on the local network: both machines then show a
    /// six-digit number the person joining confirms and the owner approves.
    Number {
        /// The profile, as discovery listed it.
        profile_id: String,
        /// Its home, as discovery listed it.
        home: String,
    },
    /// A join code the owner issued.
    Code {
        /// The code as typed.
        code: String,
    },
}

/// A profile announced on the local network.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Announced {
    /// The profile's ID.
    pub profile_id: String,
    /// Its name.
    pub profile_name: String,
    /// The machine that is its home.
    pub home: String,
}

/// A request's exact bytes. Retries and the cancellation send the same
/// request ID, which is the join's ID.
pub struct Request {
    request_id: String,
    /// The profile a join by number names, which its number must be for.
    profile_id: Option<String>,
    first: Vec<u8>,
    cancel: Option<Vec<u8>>,
    action: Action,
}

impl Request {
    /// Look for profiles open for joining.
    pub fn discover(request_id: &str) -> Result<Self, Error> {
        if !request_id_form(request_id) {
            return Err(Error::Invalid);
        }
        let body = json!({"schema_version":SCHEMA_VERSION,"request_id":request_id,"action":"discover_profiles","service":"user"});
        Ok(Self {
            request_id: request_id.into(),
            profile_id: None,
            first: serde_json::to_vec(&body).map_err(|_| Error::Invalid)?,
            cancel: None,
            action: Action::Discover,
        })
    }

    /// Join the profile `start` names, starting this machine's service if
    /// it isn't running.
    pub fn join(request_id: &str, start: &Start) -> Result<Self, Error> {
        let join = match start {
            Start::Number { profile_id, home } if valid_id(profile_id) && hex(home, 64) => {
                json!({"by":"number","profile_id":profile_id,"home":home})
            }
            Start::Code { code } if valid_id(code) && code.len() <= 256 => {
                json!({"by":"code","code":code})
            }
            _ => return Err(Error::Invalid),
        };
        if !request_id_form(request_id) {
            return Err(Error::Invalid);
        }
        let mut body = json!({"schema_version":SCHEMA_VERSION,"request_id":request_id,"action":"join_profile","service":"user","join":join});
        let first = serde_json::to_vec(&body).map_err(|_| Error::Invalid)?;
        body["action"] = json!("cancel_join_profile");
        let cancel = serde_json::to_vec(&body).map_err(|_| Error::Invalid)?;
        if cancel.len() > REQUEST_LIMIT {
            return Err(Error::Invalid);
        }
        Ok(Self {
            request_id: request_id.into(),
            profile_id: match start {
                Start::Number { profile_id, .. } => Some(profile_id.clone()),
                Start::Code { .. } => None,
            },
            first,
            cancel: Some(cancel),
            action: Action::Join,
        })
    }

    /// The request's ID, which for a join is the join's ID.
    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    /// The exact bytes of `action`; none for an action this request lacks.
    pub fn bytes(&self, action: Action) -> Option<&[u8]> {
        match (self.action, action) {
            (made, wanted) if made == wanted => Some(&self.first),
            (Action::Join, Action::Cancel) => self.cancel.as_deref(),
            _ => None,
        }
    }

    /// A fresh decoder of one run of `action`.
    pub fn stream(&self, action: Action) -> Stream {
        Stream {
            request_id: self.request_id.clone(),
            profile_id: self.profile_id.clone(),
            action,
            sequence: 0,
            total: 0,
            pending: Vec::new(),
            result: None,
            failed: false,
        }
    }
}

/// A number both machines show, once the join has one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    /// The join's ID, the request's own.
    pub join_id: String,
    /// The profile being joined.
    pub profile_id: String,
    /// Its name.
    pub profile_name: String,
    /// Six digits.
    pub number: String,
    /// The exchange the number belongs to, which the confirmation names.
    pub exchange: String,
    /// When the request lapses, in RFC 3339.
    pub expires_at: String,
}

/// What a result says, for the results this app acts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Profiles open for joining.
    Discovered(Vec<Announced>),
    /// Confirm the number on this machine, then send the request again.
    ConfirmNumber(Pending),
    /// The owner compares the number; send the request again for the answer.
    AwaitApproval(Pending),
    /// This machine is a member; `served` when it serves the profile too.
    Joined {
        /// Whether this machine now serves the profile.
        served: bool,
    },
    /// The owner said no.
    Denied,
    /// The request lapsed.
    Expired,
    /// The join could not go on, for `reason`.
    Failed {
        /// Setup's reason, such as `home_unreachable` or `code_used`.
        reason: String,
    },
    /// The join was given up.
    Cancelled,
    /// Agent Backbone Pro is needed: `machines` for the home to add a
    /// machine, `second_profile` for this machine to serve another profile.
    ProRequired {
        /// What needed Pro.
        feature: String,
    },
    /// Any other result: its status, code and retry say what follows.
    Other,
}

/// A validated progress step or result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// Rising within one run.
    pub sequence: u64,
    /// The step, on progress only.
    pub step: Option<String>,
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

/// The `data` of a number waiting for its confirmation or approval.
#[derive(Deserialize)]
struct PendingData {
    join_id: String,
    profile_id: String,
    profile_name: String,
    number: String,
    exchange: String,
    expires_at: String,
}

#[derive(Deserialize)]
struct DiscoveredData {
    profiles: Vec<Announced>,
}

/// The profile a denied or lapsed join was for.
#[derive(Deserialize)]
struct EndedData {
    profile_id: String,
    #[allow(dead_code)]
    profile_name: String,
}

/// What a join refused for want of Pro names: the feature that needs it.
#[derive(Deserialize)]
struct ProData {
    feature: String,
}

#[derive(Deserialize)]
struct FailedData {
    reason: String,
}

/// What a join's success reports: the Backbone folder and the profile it
/// serves here, which is null when this machine joined without serving it.
#[derive(Deserialize)]
struct JoinedData {
    backbone_dir: String,
    profile: Value,
    #[allow(dead_code)]
    service_state: String,
    #[allow(dead_code)]
    health: Value,
}

#[derive(Deserialize)]
struct CancelledData {
    cancelled_request_id: String,
    can_start_new_request: bool,
}

/// A bounded JSON-lines decoder of one run of one request and action. Any
/// malformed, foreign or contradictory line poisons the run.
pub struct Stream {
    request_id: String,
    profile_id: Option<String>,
    action: Action,
    sequence: u64,
    total: usize,
    pending: Vec<u8>,
    result: Option<Event>,
    failed: bool,
}

impl Stream {
    /// Decode the complete lines in `bytes`, keeping a partial one.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Event>, Error> {
        let result = self.push_inner(bytes);
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    fn push_inner(&mut self, bytes: &[u8]) -> Result<Vec<Event>, Error> {
        if self.failed {
            return Err(Error::Invalid);
        }
        self.total = self.total.checked_add(bytes.len()).ok_or(Error::Invalid)?;
        if self.total > OUTPUT_LIMIT {
            return Err(Error::Invalid);
        }
        self.pending.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
            if end > LINE_LIMIT {
                return Err(Error::Invalid);
            }
            let line: Vec<_> = self.pending.drain(..=end).collect();
            events.push(self.line(&line)?);
        }
        if self.pending.len() > LINE_LIMIT {
            return Err(Error::Invalid);
        }
        Ok(events)
    }

    fn line(&mut self, bytes: &[u8]) -> Result<Event, Error> {
        if !unique_keys(bytes) {
            return Err(Error::Invalid);
        }
        let wire: Wire = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        if wire.schema_version != SCHEMA_VERSION {
            return Err(Error::Unsupported);
        }
        if wire.request_id != self.request_id
            || wire.seq <= self.sequence
            || wire.seq > EVENT_LIMIT
            || self.result.is_some()
        {
            return Err(Error::Invalid);
        }
        let mut event = Event {
            sequence: wire.seq,
            step: None,
            status: String::new(),
            code: None,
            retry: None,
            message: None,
            outcome: None,
        };
        match wire.kind.as_str() {
            "step" => {
                let step: StepWire = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
                if !valid_id(&step.step) || !token(&step.status) {
                    return Err(Error::Invalid);
                }
                event.step = Some(step.step);
                event.status = step.status;
            }
            "result" => {
                let result: ResultWire =
                    serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
                if result.action != self.action.name()
                    || !token(&result.status)
                    || !token(&result.code)
                    || !token(&result.retry)
                    || result.completed_steps.iter().any(|step| !valid_id(step))
                    || !result.data.is_object()
                {
                    return Err(Error::Invalid);
                }
                event.outcome =
                    Some(self.outcome(bytes, &result.status, &result.code, &result.retry)?);
                event.status = result.status;
                event.message = Some(one_line(&result.message)).filter(|line| !line.is_empty());
                event.code = Some(result.code);
                event.retry = Some(result.retry);
                self.result = Some(event.clone());
            }
            _ => return Err(Error::Invalid),
        }
        self.sequence = wire.seq;
        Ok(event)
    }

    /// What a result with `status`, `code` and `retry` says; its `data` is
    /// read as that code defines it. A known code with a status or retry it
    /// never has, or without its data, poisons the run.
    fn outcome(
        &self,
        bytes: &[u8],
        status: &str,
        code: &str,
        retry: &str,
    ) -> Result<Outcome, Error> {
        // The status and retry each known code comes with, by action.
        let expected: Option<(&str, &str)> = match (self.action, code) {
            (Action::Discover, "discovered") => Some(("completed", "same_request")),
            (Action::Join, "confirmation_required" | "approval_required") => {
                Some(("action_required", "same_request"))
            }
            (Action::Join | Action::Cancel, "joined") => Some(("completed", "none")),
            (Action::Join | Action::Cancel, "join_denied" | "join_expired" | "join_failed") => {
                Some(("failed", "new_request"))
            }
            (Action::Join, "join_cancelled") => Some(("failed", "new_request")),
            (Action::Cancel, "join_cancelled") => Some(("completed", "new_request")),
            (Action::Join, "pro_required") => Some(("failed", "none")),
            _ => None,
        };
        // A result that says nothing yet is always sent again as it was.
        if matches!(code, "service_unavailable" | "outcome_unknown") && retry != "same_request" {
            return Err(Error::Invalid);
        }
        match expected {
            Some(pair) if pair != (status, retry) => return Err(Error::Invalid),
            Some(_) => {}
            None => return Ok(Outcome::Other),
        }
        fn data<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<T, Error> {
            serde_json::from_slice::<DataWire<T>>(bytes)
                .map(|wire| wire.data)
                .map_err(|_| Error::Invalid)
        }
        let pending = |bytes: &[u8]| -> Result<Pending, Error> {
            let data: PendingData = data(bytes)?;
            if data.join_id != self.request_id
                || self
                    .profile_id
                    .as_ref()
                    .is_some_and(|chosen| *chosen != data.profile_id)
                || data.number.len() != 6
                || !data.number.bytes().all(|byte| byte.is_ascii_digit())
                || !hex(&data.exchange, 32)
                || !valid_id(&data.expires_at)
            {
                return Err(Error::Invalid);
            }
            if !valid_id(&data.profile_id) {
                return Err(Error::Invalid);
            }
            Ok(Pending {
                join_id: data.join_id,
                profile_id: data.profile_id,
                profile_name: one_line(&data.profile_name),
                number: data.number,
                exchange: data.exchange,
                expires_at: data.expires_at,
            })
        };
        Ok(match code {
            "discovered" => {
                let found: DiscoveredData = data(bytes)?;
                let mut profiles = Vec::new();
                for profile in found.profiles {
                    if !valid_id(&profile.profile_id) || !hex(&profile.home, 64) {
                        return Err(Error::Invalid);
                    }
                    profiles.push(Announced {
                        profile_name: one_line(&profile.profile_name),
                        ..profile
                    });
                }
                Outcome::Discovered(profiles)
            }
            "confirmation_required" => Outcome::ConfirmNumber(pending(bytes)?),
            "approval_required" => Outcome::AwaitApproval(pending(bytes)?),
            "joined" => {
                let joined: JoinedData = data(bytes)?;
                // A profile served here is the one chosen.
                let named = joined.profile["profile_id"].as_str();
                let other = joined.profile.is_object()
                    && (named.is_none_or(|id| !valid_id(id))
                        || self
                            .profile_id
                            .as_ref()
                            .is_some_and(|chosen| named != Some(chosen.as_str())));
                if joined.backbone_dir.is_empty()
                    || other
                    || !(joined.profile.is_null() || joined.profile.is_object())
                {
                    return Err(Error::Invalid);
                }
                Outcome::Joined {
                    served: joined.profile.is_object(),
                }
            }
            "join_denied" | "join_expired" => {
                let ended: EndedData = data(bytes)?;
                if !valid_id(&ended.profile_id)
                    || self
                        .profile_id
                        .as_ref()
                        .is_some_and(|chosen| *chosen != ended.profile_id)
                {
                    return Err(Error::Invalid);
                }
                if code == "join_denied" {
                    Outcome::Denied
                } else {
                    Outcome::Expired
                }
            }
            "join_failed" => {
                let failed: FailedData = data(bytes)?;
                if !token(&failed.reason) {
                    return Err(Error::Invalid);
                }
                if failed.reason == "pro_required" {
                    Outcome::ProRequired {
                        feature: "machines".into(),
                    }
                } else {
                    Outcome::Failed {
                        reason: failed.reason,
                    }
                }
            }
            "join_cancelled" => {
                let cancelled: CancelledData = data(bytes)?;
                // Only an answer about this very join confirms it.
                if cancelled.cancelled_request_id != self.request_id
                    || !cancelled.can_start_new_request
                {
                    return Err(Error::Invalid);
                }
                Outcome::Cancelled
            }
            "pro_required" => {
                let feature = data::<ProData>(bytes)?.feature;
                if !token(&feature) {
                    return Err(Error::Invalid);
                }
                Outcome::ProRequired { feature }
            }
            _ => Outcome::Other,
        })
    }

    /// The run's one result, once its output is whole. The process's exit
    /// status is the caller's to check; the end of output alone is never a
    /// result.
    pub fn finish(mut self) -> Result<Event, Error> {
        if self.failed {
            return Err(Error::Invalid);
        }
        if !self.pending.is_empty() {
            let line = std::mem::take(&mut self.pending);
            self.line(&line)?;
        }
        self.result.ok_or(Error::Invalid)
    }
}

#[cfg(test)]
mod tests;
