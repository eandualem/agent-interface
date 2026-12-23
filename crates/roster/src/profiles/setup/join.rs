//! Joining a profile another machine is home to, through `agent-interface setup`:
//! the profiles open for joining on the local network (`discover_profiles`),
//! the join itself (`join_profile`), sent again unchanged until it ends, and
//! its cancellation (`cancel_join_profile`). The join's ID on this machine is
//! the request's own ID. A join from discovery waits while an approver on the
//! profile checks this machine's fingerprint; [`crate::joining`] follows it.

use super::{
    DataWire, DecodedLine, Error, LineBuffer, REQUEST_LIMIT, SCHEMA_VERSION, decode_line_version,
    one_line, request_id_form, token, valid_id,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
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
    /// A profile found on the local network: this machine shows its
    /// fingerprint, which an approver on the profile checks and approves.
    Headless {
        /// The profile, as discovery listed it.
        profile_id: String,
        /// Its home, as discovery listed it.
        home: String,
        /// Where the home listens, as discovery listed it.
        addresses: Vec<String>,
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
    /// Where the home listens.
    #[serde(default)]
    pub addresses: Vec<String>,
}

/// The profile's name in a join code, to say it before joining and to suggest a
/// folder; none for a code of another form, which is sent as it is all the
/// same. The code is a secret: nothing else in it is read or kept.
pub fn named_in(code: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Wire {
        v: u32,
        profile_name: String,
    }
    let bytes = URL_SAFE_NO_PAD.decode(code.trim()).ok()?;
    let wire: Wire = serde_json::from_slice(&bytes).ok()?;
    let name = one_line(&wire.profile_name);
    (wire.v == 2 && !name.is_empty()).then_some(name)
}

/// A request's exact bytes. Retries and the cancellation send the same
/// request ID, which is the join's ID.
pub struct Request {
    request_id: String,
    /// The profile a join from discovery names, which its answers must be for.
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
        Self::join_in(request_id, start, None)
    }

    /// As [`Self::join`], with `root` the folder the profile's work lives in
    /// on this machine, which Core requires of a machine that serves another
    /// profile too. Core judges the folder itself. Every send of the request
    /// carries the same root.
    pub fn join_in(request_id: &str, start: &Start, root: Option<&str>) -> Result<Self, Error> {
        let root = root.map(str::trim);
        if root.is_some_and(|root| {
            root.is_empty()
                || super::super::operations::check_local_path_length(root).is_err()
                || root.chars().any(char::is_control)
        }) {
            return Err(Error::Invalid);
        }
        let mut join = match start {
            Start::Headless {
                profile_id,
                home,
                addresses,
            } if valid_id(profile_id)
                && crate::is_lower_hex(home, 64)
                && addresses.iter().all(|address| valid_id(address)) =>
            {
                json!({"by":"headless","profile_id":profile_id,"home":home,"addresses":addresses})
            }
            // A code grows with the home's addresses: only the whole
            // request has a limit.
            Start::Code { code } if valid_id(code) => json!({"by":"code","code":code}),
            _ => return Err(Error::Invalid),
        };
        if let Some(root) = root {
            join["root"] = json!(root);
        }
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
                Start::Headless { profile_id, .. } => Some(profile_id.clone()),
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
            lines: LineBuffer::default(),
            decoder: Decoder {
                request_id: self.request_id.clone(),
                profile_id: self.profile_id.clone(),
                action,
                sequence: 0,
                result: None,
            },
        }
    }
}

/// A join waiting for approval.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    /// The join's ID, the request's own.
    pub join_id: String,
    /// The profile being joined.
    pub profile_id: String,
    /// Its name.
    pub profile_name: String,
    /// This machine's fingerprint (`SHA256:...`), for the approver to check.
    pub fingerprint: String,
    /// The exchange the approval belongs to.
    pub exchange: String,
    /// When the request lapses, in RFC 3339.
    pub expires_at: String,
}

/// What a result says, for the results this app acts on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Profiles open for joining.
    Discovered(Vec<Announced>),
    /// An approver checks the fingerprint; send the request again for the
    /// answer.
    AwaitApproval(Pending),
    /// This machine is a member of the profile.
    Joined {
        /// The profile's ID and name, when this machine now serves it.
        served: Option<(String, String)>,
    },
    /// The profile's owner, or an agent with the Machines capability,
    /// denied the request.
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
    /// Agent Interface Pro is needed: `machines` for the home to add a
    /// machine, `second_profile` for this machine to serve another profile.
    ProRequired {
        /// What needed Pro.
        feature: String,
    },
    /// Core refused the join over a workspace root; nothing was joined.
    Root(RootRefusal),
    /// Any other result: its status, code and retry say what follows.
    Other,
}

/// Why a join was refused over a workspace root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RootRefusal {
    /// A profile has no root on a machine, which each needs before the
    /// machine takes another profile or the profile another machine.
    Required {
        /// The profile that lacks it; none when it is the one being joined,
        /// on this machine: the join is sent again with a root.
        profile: Option<String>,
        /// The machine it lacks it on, by name.
        machine: String,
    },
    /// The root sent can't be used, such as one that overlaps another
    /// profile's folder.
    Invalid,
    /// The root sent is inside Core's own storage.
    Internal,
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

/// The `data` of a join waiting for approval.
#[derive(Deserialize)]
struct PendingData {
    join_id: String,
    profile_id: String,
    profile_name: String,
    fingerprint: String,
    exchange: String,
    expires_at: String,
}

/// A fingerprint as the service writes it: `SHA256:` and colon-separated
/// hexadecimal groups.
fn fingerprint(value: &str) -> bool {
    value.len() <= 128
        && value.strip_prefix("SHA256:").is_some_and(|groups| {
            !groups.is_empty()
                && groups.split(':').all(|group| {
                    !group.is_empty() && group.bytes().all(|byte| byte.is_ascii_hexdigit())
                })
        })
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

/// What a join refused for want of a workspace root names.
#[derive(Deserialize)]
struct RootRequiredData {
    profile: Option<String>,
    #[serde(default)]
    machine_name: String,
}

/// What a join's success reports: the Core folder and the profile it
/// serves here, which is null when this machine joined without serving it.
#[derive(Deserialize)]
struct JoinedData {
    core_dir: String,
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
    lines: LineBuffer,
    decoder: Decoder,
}

struct Decoder {
    request_id: String,
    profile_id: Option<String>,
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
    /// status is the caller's to check; the end of output alone is never a
    /// result.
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
            DecodedLine::Step { seq, step, status } => (
                seq,
                Event {
                    sequence: seq,
                    step: Some(step),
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
                let outcome = self.outcome(bytes, &status, &code, &retry)?;
                let event = Event {
                    sequence: seq,
                    step: None,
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
            (Action::Join, "approval_required") => Some(("action_required", "same_request")),
            (Action::Join | Action::Cancel, "joined") => Some(("completed", "none")),
            (Action::Join | Action::Cancel, "join_denied" | "join_expired" | "join_failed") => {
                Some(("failed", "new_request"))
            }
            (Action::Join, "join_cancelled") => Some(("failed", "new_request")),
            (
                Action::Join,
                "dedicated_root_required" | "workspace_root_invalid" | "core_internal_path",
            ) => Some(("failed", "new_request")),
            (Action::Cancel, "join_cancelled") => Some(("completed", "new_request")),
            // `machines` takes a new request, `second_profile` none.
            (Action::Join, "pro_required") if retry == "new_request" => {
                Some(("failed", "new_request"))
            }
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
                || !fingerprint(&data.fingerprint)
                || !crate::is_lower_hex(&data.exchange, 32)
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
                fingerprint: data.fingerprint,
                exchange: data.exchange,
                expires_at: data.expires_at,
            })
        };
        Ok(match code {
            "discovered" => {
                let found: DiscoveredData = data(bytes)?;
                let mut profiles = Vec::new();
                for profile in found.profiles {
                    if !valid_id(&profile.profile_id) || !crate::is_lower_hex(&profile.home, 64) {
                        return Err(Error::Invalid);
                    }
                    profiles.push(Announced {
                        profile_name: one_line(&profile.profile_name),
                        ..profile
                    });
                }
                Outcome::Discovered(profiles)
            }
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
                if joined.core_dir.is_empty()
                    || other
                    || !(joined.profile.is_null() || joined.profile.is_object())
                {
                    return Err(Error::Invalid);
                }
                Outcome::Joined {
                    served: named.map(|id| {
                        let name = joined.profile["display_name"].as_str();
                        (id.to_owned(), one_line(name.unwrap_or_default()))
                    }),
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
            "dedicated_root_required" => {
                let required: RootRequiredData = data(bytes)?;
                if required.profile.as_deref().is_some_and(|id| !valid_id(id)) {
                    return Err(Error::Invalid);
                }
                Outcome::Root(RootRefusal::Required {
                    profile: required.profile,
                    machine: one_line(&required.machine_name),
                })
            }
            "workspace_root_invalid" => Outcome::Root(RootRefusal::Invalid),
            "core_internal_path" => Outcome::Root(RootRefusal::Internal),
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
}

#[cfg(test)]
mod tests;
