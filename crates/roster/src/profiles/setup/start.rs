//! A profile's first agent under the Rust service: `POST /api/agents/start`
//! on the profile's socket, the request `agent-interface start` sends.

use crate::profiles::{
    AddError, Connection, Error,
    access::{Failure, Mode, Role},
    added,
    runtime_catalog::Catalog,
    successful, valid_id,
};
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Duration};

/// How long a start may take to answer: as long as the service's own CLI waits.
const STARTING: Duration = Duration::from_secs(135);

/// What to start: name, folder, CLI, model and an optional watched repository,
/// on this machine or another of the profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start {
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dir: Option<String>,
    /// Another machine of the profile, by its full ID; left out on this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    machine: Option<String>,
    /// The repository, as `owner/name`, that machine clones or already has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    repo: Option<String>,
    /// Left out where the machine's tools aren't known: the profile's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runtime: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    watch: Vec<String>,
    /// The agent's own pane shows it starting, so the request doesn't wait.
    wait: bool,
}

impl Start {
    /// Check the choices. `dir` is absolute; `watch` is `owner/name`.
    pub fn new(
        name: &str,
        dir: &Path,
        runtime: &str,
        model: Option<&str>,
        watch: Option<&str>,
    ) -> Result<Self, Error> {
        let dir = dir
            .is_absolute()
            .then(|| dir.to_str())
            .flatten()
            .filter(|dir| !dir.chars().any(char::is_control))
            .ok_or(Error::Invalid)?;
        if !crate::valid_agent(name)
            || !valid_id(runtime)
            || runtime == "shell"
            || model.is_some_and(|model| !valid_id(model))
            || watch.is_some_and(|repo| !repository(repo))
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            name: name.into(),
            dir: Some(dir.into()),
            machine: None,
            repo: None,
            runtime: Some(runtime.into()),
            model: model.map(str::to_owned),
            watch: watch.map(str::to_owned).into_iter().collect(),
            wait: false,
        })
    }

    /// Start on another machine of the profile, `machine` by its full ID.
    /// `place` is as typed: `owner/name` to clone or use there, or a folder
    /// there (`/path` or `~/path`), never checked against this machine's
    /// disk. Without `runtime` the profile's default tool starts.
    pub fn on_machine(
        name: &str,
        machine: &str,
        place: &str,
        runtime: Option<&str>,
        model: Option<&str>,
        watch: Option<&str>,
    ) -> Result<Self, Error> {
        let (dir, repo) = match self::place(place).ok_or(Error::Invalid)? {
            Place::Repository(repo) => (None, Some(repo)),
            Place::Folder(dir) => (Some(dir), None),
        };
        if !crate::valid_agent(name)
            || machine.is_empty()
            || machine.len() > 256
            || !machine.bytes().all(|b| b.is_ascii_alphanumeric())
            || runtime.is_some_and(|runtime| !valid_id(runtime) || runtime == "shell")
            || model.is_some_and(|model| runtime.is_none() || !valid_id(model))
            || watch.is_some_and(|repo| !repository(repo))
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            name: name.into(),
            dir,
            machine: Some(machine.into()),
            repo,
            runtime: runtime.map(str::to_owned),
            model: model.map(str::to_owned),
            watch: watch.map(str::to_owned).into_iter().collect(),
            wait: false,
        })
    }

    /// The agent this asks for.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Where an agent works on another machine, as typed there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// `owner/name`: the machine clones it or uses the clean checkout there.
    Repository(String),
    /// A folder on that machine: `/path`, or `~/path` in its home.
    Folder(String),
}

/// What `text` names on another machine, if anything: checked as text only.
pub fn place(text: &str) -> Option<Place> {
    let text = text.trim();
    if repository(text) {
        return Some(Place::Repository(text.into()));
    }
    let folder =
        (text.starts_with('/') || text.starts_with("~/")) && !text.chars().any(char::is_control);
    folder.then(|| Place::Folder(text.into()))
}

/// A repository as GitHub names it: `owner/name`, neither of them `.` or `..`.
pub fn repository(text: &str) -> bool {
    let part = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    text.split_once('/')
        .is_some_and(|(owner, name)| part(owner) && part(name))
}

/// The service's answer to a change it sent but whose result it doesn't know.
fn outcome_unknown(response: &crate::transport::local::Response) -> bool {
    serde_json::from_slice::<serde_json::Value>(&response.body)
        .is_ok_and(|refusal| refusal["detail"]["code"] == "outcome_unknown")
}

/// A start the machine's checks refused, as one line: Core's message,
/// then each failed check's.
fn refused_start(response: &crate::transport::local::Response) -> Option<String> {
    if (200..300).contains(&response.status) {
        return None;
    }
    let refusal: serde_json::Value = serde_json::from_slice(&response.body).ok()?;
    let detail = &refusal["detail"];
    if detail["code"] != "start_refused" {
        return None;
    }
    let message = super::one_line(detail["message"].as_str()?);
    let checks: Vec<String> = detail["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|check| check["message"].as_str())
        .map(super::one_line)
        .filter(|line| !line.is_empty())
        .collect();
    Some(if checks.is_empty() {
        message
    } else {
        format!("{message} ({})", checks.join("; "))
    })
}

/// Whether the agent reached its prompt; a start that doesn't wait says
/// `NotWaited`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Readiness {
    /// The start did not wait, or nothing started.
    NotWaited,
    /// The agent is at its prompt.
    Ready,
    /// The CLI asks the person something first.
    WaitingForHuman,
    /// The session ended before the CLI reached its prompt.
    Exited,
    /// The CLI did not reach its prompt in time; it may still.
    Timeout,
    /// Registered and never launched.
    InboxOnly,
    /// A state this app does not know.
    #[serde(other)]
    Unknown,
}

/// What the service answered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    /// Whether the agent has a session that did not end while it started.
    pub ok: bool,
    /// The agent's name, which its pane is opened by.
    pub name: String,
    /// Whether it reached its prompt.
    pub ready: Readiness,
    /// The service's optional explanation for a refused launch.
    pub reason: Option<String>,
    /// What its machine saw, for a person to read.
    pub evidence: Vec<String>,
}

/// The durable registration of `name` as `GET /api/agents` reports it.
enum Registration {
    /// No configured agent of that name is registered.
    Missing,
    /// Registered with this valid durable registration ID.
    Owned(String),
    /// Registered, but without a valid durable registration ID.
    Unverified,
}

/// How far an owned fallback agent got before an attempt stopped.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OwnedPhase {
    /// Registered by the refused setup start; mode, placement and start remain.
    Unsandboxed,
    /// The direct start succeeded sandboxed and only orchestrator placement
    /// remains; a retry applies placement and confirms the launch again.
    SandboxedPlacement,
    /// The registration changed, disappeared, or could not be verified. The
    /// attempt is refused until the person abandons it.
    Invalidated,
}

/// An agent this request registered during an unsandboxed fallback. It stays
/// with the caller across a partial failure so a retry resumes the same agent
/// instead of refusing it as an existing one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OwnedAgent {
    /// The agent name registered by the earlier attempt.
    pub name: String,
    /// Its durable registration ID in the profile.
    pub registration_id: String,
    /// The phase this attempt completed before it stopped.
    pub phase: OwnedPhase,
}

/// One unsandboxed fallback start request: what to start, its request ID, and
/// whether the agent becomes the orchestrator.
#[derive(Clone, Copy, Debug)]
pub struct UnsandboxedStart<'a> {
    /// The setup start request, sent once with wait so a sandboxed start is
    /// confirmed and a refusal can register the agent.
    pub start: &'a Start,
    /// 32 lowercase hexadecimal digits, reused across retries.
    pub request_id: &'a str,
    /// Place the agent as the profile's orchestrator when its start succeeds.
    pub orchestrator: bool,
    /// This request ID may have reached Core on an earlier attempt, so a
    /// retry replays the first start instead of refusing an existing name.
    pub replay: bool,
    /// Set when the person left the form: stop before starting new mutations.
    pub cancel: Option<&'a std::sync::atomic::AtomicBool>,
    /// Set true when the first setup start is about to be sent, if provided.
    pub first_start_sent: Option<&'a std::sync::atomic::AtomicBool>,
    /// Whether the person confirmed changing a registration adopted after a
    /// refused start; false stops before any access write.
    pub confirm_adoption: bool,
}

impl UnsandboxedStart<'_> {
    fn ensure_running(&self) -> Result<(), AddError> {
        if self
            .cancel
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
        {
            return Err(AddError::Refused(
                "Starting the agent was cancelled.".into(),
            ));
        }
        Ok(())
    }
}

/// Whether `request_id` is 32 lowercase hexadecimal digits.
fn valid_request_id(request_id: &[u8]) -> Result<(), Error> {
    let spelled = request_id.len() == 32
        && request_id
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if spelled { Ok(()) } else { Err(Error::Invalid) }
}

/// The service's answer to a wait-true registered-agent start.
#[derive(Deserialize)]
struct StartReply {
    ok: bool,
    #[serde(default)]
    session: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    already_existed: bool,
    #[serde(default)]
    ready: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    evidence: Vec<String>,
}

impl StartReply {
    /// Whether the report names the agent `start` asks for and no other.
    fn matches(&self, start: &Start) -> bool {
        let name = start.name();
        (self.session.is_some() || self.name.is_some())
            && self
                .session
                .as_deref()
                .is_none_or(|session| session == name)
            && self.name.as_deref().is_none_or(|reported| reported == name)
    }

    /// Why Core refused to start, in words for the person.
    fn refusal_reason(&self) -> String {
        crate::lifecycle::start_reason(self.reason.as_deref()).unwrap_or_else(|| {
            "The agent could not start. Check its saved configuration in Agent Interface Core."
                .to_owned()
        })
    }

    /// The readiness state this report names.
    fn readiness(&self) -> Readiness {
        match self.ready.as_deref() {
            Some("ready") => Readiness::Ready,
            Some("waiting_for_human") => Readiness::WaitingForHuman,
            Some("timeout") => Readiness::Timeout,
            Some("exited") => Readiness::Exited,
            Some("not_waited") => Readiness::NotWaited,
            Some("inbox_only") => Readiness::InboxOnly,
            _ => Readiness::Unknown,
        }
    }

    /// Why the CLI exited before reaching a prompt.
    fn exited_refusal(&self) -> String {
        let detail = crate::lifecycle::start_reason(self.reason.as_deref())
            .or_else(|| self.evidence_detail());
        match detail {
            Some(detail) => format!("The agent exited before reaching a prompt: {detail}"),
            None => "The agent exited before reaching a prompt.".to_owned(),
        }
    }

    fn evidence_detail(&self) -> Option<String> {
        let lines: Vec<String> = self
            .evidence
            .iter()
            .map(|line| super::one_line(line))
            .filter(|line| !line.is_empty())
            .collect();
        (!lines.is_empty()).then(|| lines.join("; "))
    }

    /// A started report with the confirmed readiness.
    fn started(self, ready: Readiness) -> Started {
        Started {
            ok: true,
            name: self.name.or(self.session).unwrap_or_default(),
            ready,
            reason: None,
            evidence: self.evidence,
        }
    }
}

impl Connection {
    /// The durable registration of `name`, read from `GET /api/agents`.
    fn agent_registration(&self, name: &str) -> Result<Registration, Error> {
        let response = self.response("/api/agents", None, crate::RESPONSE_LIMIT)?;
        successful(&response)?;
        let mut snapshot = crate::Snapshot::default();
        snapshot.update(&response.body);
        if snapshot.error.is_some() {
            return Err(Error::Invalid);
        }
        if !snapshot.states.contains_key(name) {
            return Ok(Registration::Missing);
        }
        match snapshot
            .details
            .get(name)
            .and_then(|details| details.registration_id.as_deref())
        {
            Some(registration)
                if crate::profiles::runtime_context::valid_registration(registration) =>
            {
                Ok(Registration::Owned(registration.to_owned()))
            }
            _ => Ok(Registration::Unverified),
        }
    }

    /// Start `start` under `request_id`, 32 lowercase hexadecimal digits: a
    /// repeat with the same ID after a lost reply gets the first result. A
    /// refusal keeps the service's message. Runs on an I/O worker.
    pub fn start_first_agent(&self, start: &Start, request_id: &str) -> Result<Started, AddError> {
        valid_request_id(request_id.as_bytes())?;
        let body = serde_json::to_vec(start).map_err(|_| Error::Invalid)?;
        let response = self.write_within(
            "POST",
            "/api/agents/start",
            Some(body),
            Some(request_id),
            STARTING,
        )?;
        // The service sent the start on but doesn't know what came of it. As
        // after a lost reply, only the same request ID may ask again.
        if outcome_unknown(&response) {
            return Err(Error::Unavailable.into());
        }
        if let Some(reason) = refused_start(&response) {
            return Err(AddError::Refused(reason));
        }
        added(&response)?;
        let started: Started =
            serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        if !crate::valid_agent(&started.name) {
            return Err(Error::Invalid.into());
        }
        Ok(started)
    }

    /// Start `request` when the machine refused to sandbox it: let the setup
    /// start register the agent, verify it is registered, switch it to the
    /// unsandboxed mode (and place it as the orchestrator when asked), then
    /// start the registered agent and wait for Core to confirm it runs.
    ///
    /// `owned` carries the durable registration of an agent this fallback
    /// registered on an earlier attempt. While it is `Some`, a retry verifies
    /// that registration instead of refusing the agent as already existing,
    /// and resumes at the mode and start phases. A successful start clears it.
    ///
    /// A start that already ran sandboxed is returned as it is, placed as the
    /// orchestrator when asked, with its sandboxed mode kept. A refusal of the
    /// first start is tolerated only when the agent is registered afterwards;
    /// otherwise the refusal reason is returned and no access change is sent.
    /// An unsandboxed agent has no OS sandbox and runs as the user under its
    /// CLI's own permission prompts.
    pub fn start_first_agent_unsandboxed(
        &self,
        request: UnsandboxedStart<'_>,
        owned: &mut Option<OwnedAgent>,
    ) -> Result<Started, AddError> {
        valid_request_id(request.request_id.as_bytes())?;
        request.ensure_running()?;
        let name = request.start.name();
        if let Some(agent) = owned.clone() {
            self.verify_owned(owned, &request)?;
            if matches!(agent.phase, OwnedPhase::SandboxedPlacement) {
                if !request.confirm_adoption {
                    return Err(AddError::Refused(
                        "Confirm placing the registration started by the earlier attempt as orchestrator."
                            .into(),
                    ));
                }
                request.ensure_running()?;
                self.place(name, Role::Orchestrator, None)
                    .map_err(access_failure)?;
                request.ensure_running()?;
                let started = self.start_registered_agent(request.start)?;
                *owned = None;
                return Ok(started);
            }
            return self.activate_unsandboxed(&request, owned);
        }
        if !request.replay {
            self.guard_no_existing(request.start)?;
        }
        match self.first_start(&request)? {
            FirstStart::Started(started) => self.finish_sandboxed_start(&request, started, owned),
            FirstStart::Refused(reason) => {
                let Registration::Owned(registration_id) = self.agent_registration(name)? else {
                    return Err(AddError::Refused(reason));
                };
                *owned = Some(OwnedAgent {
                    name: name.into(),
                    registration_id,
                    phase: OwnedPhase::Unsandboxed,
                });
                if !request.confirm_adoption {
                    return Err(AddError::Refused(
                        "Core registered an agent after refusing the sandbox. Confirm starting it unsandboxed."
                            .into(),
                    ));
                }
                self.activate_unsandboxed(&request, owned)
            }
        }
    }

    /// A sandboxed start already runs; keep its placement pending across a
    /// failed placement without ever changing its mode.
    fn finish_sandboxed_start(
        &self,
        request: &UnsandboxedStart<'_>,
        started: Started,
        owned: &mut Option<OwnedAgent>,
    ) -> Result<Started, AddError> {
        if !request.orchestrator {
            *owned = None;
            return Ok(started);
        }
        let name = request.start.name();
        let Registration::Owned(registration_id) = self.agent_registration(name)? else {
            return Err(AddError::Refused(
                "The agent started but its registration could not be verified for orchestrator placement."
                    .into(),
            ));
        };
        *owned = Some(OwnedAgent {
            name: name.into(),
            registration_id,
            phase: OwnedPhase::SandboxedPlacement,
        });
        if !request.confirm_adoption {
            return Err(AddError::Refused(
                "Confirm placing the registration started by this attempt as orchestrator.".into(),
            ));
        }
        request.ensure_running()?;
        self.place(name, Role::Orchestrator, None)
            .map_err(access_failure)?;
        request.ensure_running()?;
        let confirmed = self.start_registered_agent(request.start)?;
        *owned = None;
        let _ = started;
        Ok(confirmed)
    }

    /// Check an owned registration is still the agent this fallback registered.
    fn verify_owned(
        &self,
        owned: &mut Option<OwnedAgent>,
        request: &UnsandboxedStart<'_>,
    ) -> Result<(), AddError> {
        let name = request.start.name();
        let Some(agent) = owned.clone() else {
            return Ok(());
        };
        if matches!(agent.phase, OwnedPhase::Invalidated) {
            return Err(AddError::Refused(
                "The registration from an earlier attempt is no longer valid. Abandon that saved attempt before starting again."
                    .into(),
            ));
        }
        if agent.name != name {
            return Err(AddError::Refused(format!(
                "An earlier attempt registered the agent {}. Start or remove {} before starting {name}.",
                agent.name, agent.name
            )));
        }
        let expected = agent.registration_id;
        match self.agent_registration(name)? {
            Registration::Owned(registration_id) if registration_id == expected => Ok(()),
            Registration::Owned(_) => {
                invalidate(owned);
                Err(AddError::Refused(
                    "The agent registered by the earlier attempt has a different registration now. Start the agent again.".into(),
                ))
            }
            Registration::Missing => {
                invalidate(owned);
                Err(AddError::Refused(
                    "The agent registered by the earlier attempt is no longer there. Start the agent again.".into(),
                ))
            }
            Registration::Unverified => {
                invalidate(owned);
                Err(AddError::Refused(
                    "The agent registered by the earlier attempt could not be verified. Start the agent again.".into(),
                ))
            }
        }
    }

    /// Refuse before starting if an agent already exists: only a start this
    /// request registers is ours to retarget into the unsandboxed mode.
    fn guard_no_existing(&self, start: &Start) -> Result<(), AddError> {
        let name = start.name();
        if let Registration::Missing = self.agent_registration(name)? {
            return Ok(());
        }
        Err(AddError::Refused(format!(
            "An agent named {name} already exists in this profile."
        )))
    }

    /// Send the setup start once with `wait: true`, reading a sandboxed
    /// success or a refusal reason.
    fn first_start(&self, request: &UnsandboxedStart<'_>) -> Result<FirstStart, AddError> {
        request.ensure_running()?;
        if let Some(flag) = request.first_start_sent {
            flag.store(true, std::sync::atomic::Ordering::Release);
        }
        let mut body = serde_json::to_value(request.start).map_err(|_| Error::Invalid)?;
        body.as_object_mut()
            .ok_or(Error::Invalid)?
            .insert("wait".into(), serde_json::Value::Bool(true));
        let body = serde_json::to_vec(&body).map_err(|_| Error::Invalid)?;
        let response = self.write_within(
            "POST",
            "/api/agents/start",
            Some(body),
            Some(request.request_id),
            STARTING,
        )?;
        // The service sent the start on but doesn't know what came of it. As
        // after a lost reply, only the same request ID may ask again.
        if outcome_unknown(&response) {
            return Err(Error::Unavailable.into());
        }
        if (200..300).contains(&response.status) {
            return Self::first_start_reply(&response.body);
        }
        let refusal = refused_start(&response)
            .or_else(|| crate::lifecycle::service_reason(&response.body))
            .unwrap_or_else(|| "Agent Interface Core refused the start.".to_owned());
        Ok(FirstStart::Refused(refusal))
    }

    fn first_start_reply(body: &[u8]) -> Result<FirstStart, AddError> {
        let started: Started = serde_json::from_slice(body).map_err(|_| Error::Invalid)?;
        if !crate::valid_agent(&started.name) {
            return Err(Error::Invalid.into());
        }
        if started.ok {
            return Ok(FirstStart::Started(started));
        }
        let reason = crate::lifecycle::start_reason(started.reason.as_deref())
            .unwrap_or_else(|| "Agent Interface Core refused the start.".to_owned());
        Ok(FirstStart::Refused(reason))
    }

    /// Switch the owned agent to unsandboxed, place it when asked, and start it.
    fn activate_unsandboxed(
        &self,
        request: &UnsandboxedStart<'_>,
        owned: &mut Option<OwnedAgent>,
    ) -> Result<Started, AddError> {
        let name = request.start.name();
        request.ensure_running()?;
        self.require_preflight(request.start)?;
        self.verify_before_mode(request, owned)?;
        request.ensure_running()?;
        self.set_mode(name, Mode::Unsandboxed)
            .map_err(access_failure)?;
        if request.orchestrator {
            request.ensure_running()?;
            self.place(name, Role::Orchestrator, None)
                .map_err(access_failure)?;
        }
        request.ensure_running()?;
        let started = self.start_registered_agent(request.start)?;
        *owned = None;
        Ok(started)
    }

    /// Refuse an unsandboxed mode change the machine reports incompatible.
    fn require_preflight(&self, start: &Start) -> Result<(), AddError> {
        let preflight = self
            .mode_preflight(start.name(), Mode::Unsandboxed)
            .map_err(access_failure)?;
        if preflight.compatible {
            return Ok(());
        }
        let reasons: Vec<&str> = preflight
            .reasons
            .iter()
            .map(String::as_str)
            .filter(|line| !line.trim().is_empty())
            .collect();
        Err(AddError::Refused(if reasons.is_empty() {
            "This agent cannot run unsandboxed on this machine.".to_owned()
        } else {
            reasons.join(" ")
        }))
    }

    /// Confirm the owned registration is unchanged before the mode change.
    fn verify_before_mode(
        &self,
        request: &UnsandboxedStart<'_>,
        owned: &mut Option<OwnedAgent>,
    ) -> Result<(), AddError> {
        let name = request.start.name();
        let registration_id = owned
            .as_ref()
            .ok_or(Error::Invalid)?
            .registration_id
            .clone();
        match self.agent_registration(name)? {
            Registration::Owned(current) if current == registration_id => Ok(()),
            Registration::Owned(_) => {
                invalidate(owned);
                Err(AddError::Refused(
                    "The agent's registration changed before it could be switched to the unsandboxed mode. Try again.".into(),
                ))
            }
            Registration::Missing | Registration::Unverified => {
                invalidate(owned);
                Err(AddError::Refused(
                    "The agent's registration could not be verified before switching to the unsandboxed mode. Try again.".into(),
                ))
            }
        }
    }

    /// Start the registered agent and wait for Core to confirm that its CLI is
    /// ready, waiting for a person, or already running.
    fn start_registered_agent(&self, start: &Start) -> Result<Started, AddError> {
        if !crate::valid_agent(start.name()) {
            return Err(Error::Invalid.into());
        }
        let response = self.post_registered_start(start)?;
        if outcome_unknown(&response) {
            return Err(AddError::Connection(Error::Unavailable));
        }
        if let Some(reason) = refused_start(&response) {
            return Err(AddError::Refused(reason));
        }
        if !(200..300).contains(&response.status) {
            return Err(start_status_refusal(start, &response));
        }
        let reply: StartReply =
            serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        self.confirm_start(start, reply)
    }

    /// Send the wait-true start to the registered agent.
    fn post_registered_start(
        &self,
        start: &Start,
    ) -> Result<crate::transport::local::Response, AddError> {
        let body = serde_json::to_vec(&serde_json::json!({"resume": false, "wait": true}))
            .map_err(|_| Error::Invalid)?;
        let path = format!("/api/agents/{}/start", start.name());
        match self.write_within("POST", &path, Some(body), None, STARTING) {
            Ok(response) => Ok(response),
            Err(Error::BindingRequired | Error::BindingMismatch) => Err(AddError::Refused(
                "The original profile binding was refused. Reconnect to that profile.".into(),
            )),
            Err(error) => Err(AddError::Connection(error)),
        }
    }

    /// Check the start report names the agent and confirm its readiness.
    fn confirm_start(&self, start: &Start, reply: StartReply) -> Result<Started, AddError> {
        if !reply.matches(start) {
            return Err(Error::Invalid.into());
        }
        if !reply.ok {
            return Err(AddError::Refused(reply.refusal_reason()));
        }
        if reply.already_existed {
            return Ok(reply.started(Readiness::Ready));
        }
        let ready = reply.readiness();
        self.confirm_readiness(ready, reply)
    }

    fn confirm_readiness(&self, ready: Readiness, reply: StartReply) -> Result<Started, AddError> {
        match ready {
            Readiness::Ready | Readiness::WaitingForHuman => Ok(reply.started(ready)),
            Readiness::Timeout => Err(AddError::Refused(
                "The agent started but its CLI did not reach a prompt in time. Check its status and try again.".into(),
            )),
            Readiness::Exited => Err(AddError::Refused(reply.exited_refusal())),
            Readiness::NotWaited => Err(AddError::Refused(
                "The agent start did not confirm that its CLI is running. Check its status and try again.".into(),
            )),
            Readiness::InboxOnly => Err(AddError::Refused(
                crate::lifecycle::start_reason(reply.reason.as_deref())
                    .unwrap_or_else(|| "This agent has no terminal to open.".to_owned()),
            )),
            Readiness::Unknown => Err(AddError::Refused(
                "The agent start returned a state this app does not know. Check its status and try again.".into(),
            )),
        }
    }
}

/// What a wait-true first start answered: started sandboxed or refused.
enum FirstStart {
    Started(Started),
    Refused(String),
}

fn start_status_refusal(start: &Start, response: &crate::transport::local::Response) -> AddError {
    let reason = crate::lifecycle::service_reason(&response.body).unwrap_or_else(|| {
        format!(
            "Agent Interface Core refused to start {} ({}).",
            start.name(),
            response.status
        )
    });
    AddError::Refused(reason)
}

fn invalidate(owned: &mut Option<OwnedAgent>) {
    if let Some(agent) = owned {
        agent.phase = OwnedPhase::Invalidated;
    }
}

/// An access change refused during a start: Core's sentence stays, a stale
/// record asks for another try, and connection failures stay connection errors.
fn access_failure(failure: Failure) -> AddError {
    match failure {
        Failure::Refused(refusal) => AddError::Refused(refusal.message),
        Failure::Connection(error) => AddError::Connection(error),
        Failure::Stale(_) | Failure::StalePolicies(_) | Failure::StaleSites => {
            AddError::Refused("The agent's access record changed. Try again.".to_owned())
        }
    }
}

/// Whether the service has no such route: one older than the route for
/// another machine's tools. Agent Interface Core answers every unknown route with
/// this refusal (`Failure::no_such_route` in its daemon), while that route's
/// own 404 names the machine it doesn't know.
fn no_such_route(response: &crate::transport::local::Response) -> bool {
    response.status == 404
        && serde_json::from_slice::<serde_json::Value>(&response.body).is_ok_and(|refusal| {
            refusal["detail"]["code"] == "not_found"
                && refusal["detail"]["message"] == "the API has no such route"
        })
}

/// Core's reason when `machine` is reachable but runs a Core too old
/// to list its tools: a 503 `unavailable` that names that machine. Core
/// answers other 503s `unavailable` too, without naming the machine asked
/// about, so those stay refusals.
fn older_core(response: &crate::transport::local::Response, machine: &str) -> Option<String> {
    if response.status != 503 {
        return None;
    }
    let refusal: serde_json::Value = serde_json::from_slice(&response.body).ok()?;
    let detail = &refusal["detail"];
    (detail["code"] == "unavailable" && detail["machine"] == machine)
        .then(|| detail["message"].as_str().map(super::one_line))
        .flatten()
        .filter(|reason| !reason.is_empty())
}

/// What another machine's tools are, as its home lists them.
#[derive(Clone, Debug)]
pub enum Tools {
    /// The machine's tools.
    Listed {
        /// What can run there.
        catalog: Catalog,
        /// When the machine was checked, RFC 3339.
        checked_at: Option<String>,
    },
    /// Their list isn't served: by this service, or, with Core's reason,
    /// by that machine's older Core.
    NotListed(Option<String>),
}

impl Connection {
    /// The profile's machines, `GET /api/profile/machines`, in the service's
    /// order. Runs on an I/O worker.
    pub fn machines(&self) -> Result<Vec<crate::ProfileMachine>, Error> {
        let response = self.response("/api/profile/machines", None, crate::RESPONSE_LIMIT)?;
        successful(&response)?;
        crate::decode_machines(&response.body).ok_or(Error::Invalid)
    }

    /// The names of the profile's agents, `GET /api/agents`. Runs on an I/O
    /// worker.
    pub fn agent_names(&self) -> Result<Vec<String>, Error> {
        let response = self.response("/api/agents", None, crate::RESPONSE_LIMIT)?;
        successful(&response)?;
        let mut snapshot = crate::Snapshot::default();
        snapshot.update(&response.body);
        if snapshot.error.is_some() {
            return Err(Error::Invalid);
        }
        Ok(snapshot.states.into_keys().collect())
    }

    /// What can run on the profile's machine `machine`, by its full ID:
    /// `GET /api/profile/machines/{id}/runtimes`. A service without that
    /// route lists nothing; a refusal keeps its reason. Runs on an I/O worker.
    pub fn machine_tools(&self, machine: &str) -> Result<Tools, AddError> {
        if machine.is_empty()
            || machine.len() > 256
            || !machine.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err(Error::Invalid.into());
        }
        let path = format!("/api/profile/machines/{machine}/runtimes");
        let response = self.response(&path, None, crate::RESPONSE_LIMIT)?;
        if no_such_route(&response) {
            return Ok(Tools::NotListed(None));
        }
        if let Some(reason) = older_core(&response, machine) {
            return Ok(Tools::NotListed(Some(reason)));
        }
        added(&response)?;
        // The catalog's own read tells a newer shape from a malformed one.
        let catalog = Catalog::served(&response.body, self.identity()).map_err(AddError::from)?;
        #[derive(Deserialize)]
        struct Checked {
            machine: String,
            #[serde(default)]
            checked_at: Option<String>,
        }
        let checked: Checked =
            serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        // Another machine's tools are never shown as this one's.
        if checked.machine != machine {
            return Err(Error::Invalid.into());
        }
        Ok(Tools::Listed {
            catalog,
            checked_at: checked.checked_at.filter(|at| at.len() <= 64),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::secrets::tests::served;
    use serde_json::json;

    fn want<'a>(start: &'a Start, request_id: &'a str, orchestrator: bool) -> UnsandboxedStart<'a> {
        UnsandboxedStart {
            start,
            request_id,
            orchestrator,
            replay: false,
            cancel: None,
            first_start_sent: None,
            confirm_adoption: true,
        }
    }

    #[test]
    fn start_validation_place_and_repository_reject_unsafe_inputs() {
        assert!(repository("owner/repo"));
        assert!(!repository("../repo"));
        assert!(!repository("owner/.."));
        assert!(!repository("owner/a/b"));

        assert_eq!(
            place("  org/app "),
            Some(Place::Repository("org/app".into()))
        );
        assert_eq!(place("/srv/work"), Some(Place::Folder("/srv/work".into())));
        assert_eq!(place("~/work"), Some(Place::Folder("~/work".into())));
        assert_eq!(place("relative/a/b"), None);
        assert_eq!(place("/bad\npath"), None);

        // Local Start::new rejects invalid agent name, relative dir, "shell" runtime, and invalid watch repo.
        assert_eq!(
            Start::new("../bad", Path::new("/tmp/work"), "codex", None, None),
            Err(Error::Invalid)
        );
        assert_eq!(
            Start::new("alpha", Path::new("relative"), "codex", None, None),
            Err(Error::Invalid)
        );
        assert_eq!(
            Start::new("alpha", Path::new("/tmp/work"), "shell", None, None),
            Err(Error::Invalid)
        );
        assert_eq!(
            Start::new(
                "alpha",
                Path::new("/tmp/work"),
                "codex",
                None,
                Some("../bad")
            ),
            Err(Error::Invalid)
        );
        assert!(
            Start::new(
                "alpha",
                Path::new("/tmp/work"),
                "codex",
                Some("gpt-5"),
                Some("org/app"),
            )
            .is_ok()
        );

        // Remote Start::on_machine rejects model without runtime and non-alphanumeric machine IDs.
        assert_eq!(
            Start::on_machine("alpha", "m-bad!", "org/app", None, None, None),
            Err(Error::Invalid)
        );
        assert_eq!(
            Start::on_machine("alpha", "m1", "org/app", None, Some("gpt-5"), None),
            Err(Error::Invalid)
        );
        let remote = Start::on_machine("alpha", "m1", "~/repo", None, None, None).unwrap();
        assert_eq!(remote.machine.as_deref(), Some("m1"));
        assert_eq!(remote.dir.as_deref(), Some("~/repo"));
        assert_eq!(remote.repo, None);
    }

    #[test]
    fn start_first_agent_machines_agent_names_and_machine_tools_handle_refusals_and_older_services()
    {
        let start = Start::new("guide", Path::new("/tmp/work"), "codex", None, None).unwrap();
        let req_id = "019a8f3f1a2b7c3d8e4f5a6b7c8d9e0f";
        let catalog_row = json!({
            "id": "codex",
            "display_name": "Codex",
            "available": true,
            "setup_supported": true,
            "models": ["gpt-5"],
            "efforts": ["high"],
            "authentication": "authenticated"
        });
        let valid_catalog = json!({
            "machine": "m1",
            "checked_at": "2026-01-01T00:00:00Z",
            "schema_version": 1,
            "items": [catalog_row]
        });
        let wrong_machine_catalog = json!({
            "machine": "m2",
            "schema_version": 1,
            "items": [catalog_row]
        });

        let (connection, server) = served(vec![
            // 1. start_first_agent -> success
            (
                200,
                json!({"ok": true, "name": "guide", "ready": "ready", "reason": null, "evidence": []}),
            ),
            // 2. start_first_agent -> outcome_unknown maps to Unavailable (safe to retry under same ID)
            (
                504,
                json!({"detail": {"code": "outcome_unknown", "message": "timed out"}}),
            ),
            // 3. start_first_agent -> start_refused joins failed check messages
            (
                422,
                json!({"detail": {"code": "start_refused", "message": "Checks failed", "checks": [{"message": "git missing"}, {"message": "dir missing"}]}}),
            ),
            // 4. machines -> list of ProfileMachine
            (
                200,
                json!({"machines": [{"id": "m1", "name": "Laptop", "home": true, "state": "online"}]}),
            ),
            // 5. agent_names -> keys from /api/agents
            (
                200,
                json!({"items": [{"name": "alpha", "state": "idle"}, {"name": "beta", "state": "busy"}]}),
            ),
            // 6. machine_tools -> no_such_route -> NotListed(None)
            (
                404,
                json!({"detail": {"code": "not_found", "message": "the API has no such route"}}),
            ),
            // 7. machine_tools -> 503 unavailable naming same machine -> NotListed(Some(reason))
            (
                503,
                json!({"detail": {"code": "unavailable", "machine": "m1", "message": "Upgrade Core on m1"}}),
            ),
            // 8. machine_tools -> 503 unavailable naming ANOTHER machine stays Refused
            (
                503,
                json!({"detail": {"code": "unavailable", "machine": "other", "message": "Service busy"}}),
            ),
            // 9. machine_tools -> mismatched machine in 200 payload -> Error::Invalid
            (200, wrong_machine_catalog),
            // 10. machine_tools -> valid catalog for m1
            (200, valid_catalog),
        ]);

        // Bad request IDs are rejected before hitting the wire.
        assert_eq!(
            connection.start_first_agent(&start, "too-short"),
            Err(AddError::Connection(Error::Invalid))
        );
        assert_eq!(
            connection.start_first_agent(&start, &req_id.to_uppercase()),
            Err(AddError::Connection(Error::Invalid))
        );

        let started = connection.start_first_agent(&start, req_id).unwrap();
        assert!(started.ok);
        assert_eq!(started.ready, Readiness::Ready);

        assert_eq!(
            connection.start_first_agent(&start, req_id),
            Err(AddError::Connection(Error::Unavailable))
        );
        assert_eq!(
            connection.start_first_agent(&start, req_id),
            Err(AddError::Refused(
                "Checks failed (git missing; dir missing)".into()
            ))
        );

        let machines = connection.machines().unwrap();
        assert_eq!(machines.len(), 1);
        assert_eq!(machines[0].id, "m1");

        let mut names = connection.agent_names().unwrap();
        names.sort();
        assert_eq!(names, vec!["alpha", "beta"]);

        assert_eq!(
            connection.machine_tools("bad-id!").unwrap_err(),
            AddError::Connection(Error::Invalid)
        );
        assert!(matches!(
            connection.machine_tools("m1").unwrap(),
            Tools::NotListed(None)
        ));
        assert!(matches!(
            connection.machine_tools("m1").unwrap(),
            Tools::NotListed(Some(reason)) if reason == "Upgrade Core on m1"
        ));
        assert!(matches!(
            connection.machine_tools("m1").unwrap_err(),
            AddError::Refused(reason) if reason == "Service busy"
        ));
        assert_eq!(
            connection.machine_tools("m1").unwrap_err(),
            AddError::Connection(Error::Invalid)
        );
        assert!(matches!(
            connection.machine_tools("m1").unwrap(),
            Tools::Listed { checked_at: Some(at), .. } if at == "2026-01-01T00:00:00Z"
        ));

        let requests = server.join().unwrap();
        assert!(requests[1].starts_with("POST /api/agents/start HTTP/1.1\r\n"));
        assert!(
            requests[1]
                .to_ascii_lowercase()
                .contains(&format!("x-agent-interface-request-id: {req_id}\r\n"))
        );
        let start_body: serde_json::Value =
            serde_json::from_str(requests[1].split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(start_body["name"], "guide");
        assert_eq!(start_body["dir"], "/tmp/work");
        assert_eq!(start_body["runtime"], "codex");
        assert!(requests[4].starts_with("GET /api/profile/machines HTTP/1.1\r\n"));
        assert!(requests[5].starts_with("GET /api/agents HTTP/1.1\r\n"));
        assert!(requests[6].starts_with("GET /api/profile/machines/m1/runtimes HTTP/1.1\r\n"));
    }

    fn access_record(mode: &str) -> serde_json::Value {
        json!({
            "schema_version": 1,
            "name": "guide",
            "revision": 2,
            "mode": mode,
            "unsandboxed_skip_prompts": false,
            "execution_access": {
                "grants": [],
                "reach": {"kind": "repositories", "items": []}
            },
            "target_scope": {"kind": "team", "agents": []},
            "capabilities": {}
        })
    }

    const REQ_ID: &str = "019a8f3f1a2b7c3d8e4f5a6b7c8d9e0f";

    fn sandbox_refusal() -> serde_json::Value {
        json!({"detail": {
            "code": "start_refused",
            "message": "the agent's machine cannot sandbox codex: /proc/self/setgroups: EACCES"
        }})
    }

    const GUIDE_REGISTRATION: &str = "0123456789abcdef0123456789abcdef";
    const OTHER_REGISTRATION: &str = "fedcba9876543210fedcba9876543210";

    fn registered_guide(registration_id: &str) -> serde_json::Value {
        json!({"items": [{
            "name": "guide",
            "state": "idle",
            "registration_id": registration_id
        }]})
    }

    fn preflight_reply() -> serde_json::Value {
        json!({
            "compatible": true,
            "reasons": [],
            "native_session_resets": false,
            "session_reset_notice": null,
            "running": false,
            "unsandboxed_skip_prompts_cleared": false,
            "warning": null
        })
    }

    fn changed_mode() -> serde_json::Value {
        json!({
            "access": access_record("unsandboxed"),
            "native_session_resets": false,
            "session_reset_notice": null
        })
    }

    fn placed_orchestrator() -> serde_json::Value {
        json!({"name": "guide", "role": "orchestrator", "superior": null})
    }

    fn guide_start() -> Start {
        Start::new("guide", Path::new("/tmp/work"), "codex", None, None).unwrap()
    }

    fn owned_guide() -> OwnedAgent {
        OwnedAgent {
            name: "guide".into(),
            registration_id: GUIDE_REGISTRATION.into(),
            phase: OwnedPhase::Unsandboxed,
        }
    }

    fn request_line(request: &str) -> &str {
        request.split("\r\n").next().unwrap_or("")
    }

    fn request_body(request: &str) -> serde_json::Value {
        let body = request
            .split_once("\r\n\r\n")
            .map_or("{}", |(_, body)| body);
        serde_json::from_str(body).unwrap()
    }

    fn assert_request_lines(requests: &[String], expected: &[&str]) {
        let lines: Vec<&str> = requests[1..].iter().map(|r| request_line(r)).collect();
        assert_eq!(lines, expected);
    }

    fn one_registered_start(reply: serde_json::Value) -> (Result<Started, AddError>, Vec<String>) {
        let (connection, server) = served(vec![(200, reply)]);
        let result = connection.start_registered_agent(&guide_start());
        (result, server.join().unwrap())
    }

    fn start_reply(ready: &str) -> serde_json::Value {
        json!({
            "ok": true,
            "session": "guide",
            "already_existed": false,
            "ready": ready,
            "reason": null,
            "evidence": []
        })
    }

    fn exited_reply() -> serde_json::Value {
        json!({
            "ok": true,
            "session": "guide",
            "already_existed": false,
            "ready": "exited",
            "reason": "the CLI exited with status 1",
            "evidence": ["exit status 1"]
        })
    }

    fn assert_no_mutation(requests: &[String]) {
        assert!(
            requests[1..]
                .iter()
                .all(|request| request.starts_with("GET ")),
            "{requests:?}"
        );
    }

    #[test]
    fn start_first_agent_unsandboxed_switches_mode_places_and_starts_registered_agent() {
        let start = guide_start();
        let started_reply = json!({
            "ok": true,
            "session": "guide",
            "name": "guide",
            "already_existed": false,
            "ready": "ready",
            "reason": null,
            "evidence": []
        });
        let (connection, server) = served(vec![
            (200, json!({"items": []})),
            (422, sandbox_refusal()),
            (200, registered_guide(GUIDE_REGISTRATION)),
            (200, preflight_reply()),
            (200, registered_guide(GUIDE_REGISTRATION)),
            (200, changed_mode()),
            (200, placed_orchestrator()),
            (200, started_reply.clone()),
        ]);
        let mut owned = None;
        let too_short =
            connection.start_first_agent_unsandboxed(want(&start, "too-short", true), &mut owned);
        assert_eq!(too_short, Err(AddError::Connection(Error::Invalid)));

        let started = connection
            .start_first_agent_unsandboxed(want(&start, REQ_ID, true), &mut owned)
            .unwrap();
        let expected: Started = serde_json::from_value(started_reply).unwrap();
        assert_eq!((started, owned), (expected, None));

        let requests = server.join().unwrap();
        assert_request_lines(
            &requests,
            &[
                "GET /api/agents HTTP/1.1",
                "POST /api/agents/start HTTP/1.1",
                "GET /api/agents HTTP/1.1",
                "GET /api/agents/guide/mode/preflight?mode=unsandboxed HTTP/1.1",
                "GET /api/agents HTTP/1.1",
                "PUT /api/agents/guide/mode HTTP/1.1",
                "PUT /api/agents/guide/place HTTP/1.1",
                "POST /api/agents/guide/start HTTP/1.1",
            ],
        );
        let request_id = format!("x-agent-interface-request-id: {REQ_ID}\r\n");
        let names_body = request_body(&requests[2]);
        let mode_body = request_body(&requests[6]);
        let place_body = request_body(&requests[7]);
        let start_body = request_body(&requests[8]);
        assert!(requests[2].to_ascii_lowercase().contains(&request_id));
        assert_eq!(
            (
                names_body["name"].as_str(),
                names_body["dir"].as_str(),
                names_body["runtime"].as_str(),
                names_body["wait"].as_bool(),
            ),
            (Some("guide"), Some("/tmp/work"), Some("codex"), Some(true),)
        );
        assert_eq!(
            (mode_body, place_body, start_body),
            (
                json!({"mode": "unsandboxed"}),
                json!({"role": "orchestrator", "superior": null}),
                json!({"resume": false, "wait": true}),
            )
        );
    }

    #[test]
    fn start_first_agent_unsandboxed_refuses_when_refused_start_did_not_register_agent() {
        let start = guide_start();
        let message = "the agent's machine cannot sandbox codex: /proc/self/setgroups: EACCES";
        let (connection, server) = served(vec![
            (200, json!({"items": []})),
            (
                422,
                json!({"detail": {"code": "start_refused", "message": message}}),
            ),
            (200, json!({"items": []})),
        ]);
        let mut owned = None;
        let result =
            connection.start_first_agent_unsandboxed(want(&start, REQ_ID, true), &mut owned);
        assert_eq!(result, Err(AddError::Refused(message.into())));
        assert_eq!(owned, None);

        let requests = server.join().unwrap();
        assert_request_lines(
            &requests,
            &[
                "GET /api/agents HTTP/1.1",
                "POST /api/agents/start HTTP/1.1",
                "GET /api/agents HTTP/1.1",
            ],
        );
        assert!(
            requests
                .iter()
                .all(|request| !request.starts_with("PUT /api/agents/guide/mode"))
        );
    }

    #[test]
    fn start_first_agent_unsandboxed_requires_confirmation_before_adopting() {
        let start = guide_start();
        let (connection, server) = served(vec![
            (200, json!({"items": []})),
            (422, sandbox_refusal()),
            (200, registered_guide(GUIDE_REGISTRATION)),
        ]);
        let mut owned = None;
        let mut request = want(&start, REQ_ID, true);
        request.confirm_adoption = false;
        let result = connection.start_first_agent_unsandboxed(request, &mut owned);
        assert!(matches!(
            result,
            Err(AddError::Refused(reason)) if reason.contains("Confirm")
        ));
        assert_eq!(
            owned,
            Some(OwnedAgent {
                name: "guide".into(),
                registration_id: GUIDE_REGISTRATION.into(),
                phase: OwnedPhase::Unsandboxed,
            })
        );
        let requests = server.join().unwrap();
        assert_request_lines(
            &requests,
            &[
                "GET /api/agents HTTP/1.1",
                "POST /api/agents/start HTTP/1.1",
                "GET /api/agents HTTP/1.1",
            ],
        );
        assert!(
            requests
                .iter()
                .all(|request| !request.starts_with("PUT /api/agents/")
                    && !request.starts_with("POST /api/agents/guide/"))
        );
    }

    #[test]
    fn start_first_agent_unsandboxed_requires_confirmation_before_placement() {
        let start = guide_start();
        let reply = json!({
            "ok": true,
            "session": "guide",
            "name": "guide",
            "already_existed": false,
            "ready": "ready",
            "reason": null,
            "evidence": []
        });
        let (connection, server) = served(vec![
            (200, json!({"items": []})),
            (200, reply),
            (200, registered_guide(GUIDE_REGISTRATION)),
        ]);
        let mut owned = None;
        let mut request = want(&start, REQ_ID, true);
        request.confirm_adoption = false;
        let result = connection.start_first_agent_unsandboxed(request, &mut owned);
        assert!(matches!(result, Err(AddError::Refused(reason)) if reason.contains("Confirm")));
        assert!(matches!(
            owned.as_ref().map(|agent| &agent.phase),
            Some(OwnedPhase::SandboxedPlacement)
        ));
        let requests = server.join().unwrap();
        assert_request_lines(
            &requests,
            &[
                "GET /api/agents HTTP/1.1",
                "POST /api/agents/start HTTP/1.1",
                "GET /api/agents HTTP/1.1",
            ],
        );
        assert!(requests.iter().all(|request| !request.starts_with("PUT ")));
    }

    #[test]
    fn start_first_agent_unsandboxed_refuses_an_already_registered_agent_before_starting() {
        let start = guide_start();
        let (connection, server) = served(vec![(200, registered_guide(OTHER_REGISTRATION))]);
        let mut owned = None;
        let result =
            connection.start_first_agent_unsandboxed(want(&start, REQ_ID, true), &mut owned);
        assert!(
            matches!(result, Err(AddError::Refused(reason)) if reason.contains("guide") && reason.contains("already exists"))
        );
        assert_eq!(owned, None);

        let requests = server.join().unwrap();
        assert_request_lines(&requests, &["GET /api/agents HTTP/1.1"]);
        assert_no_mutation(&requests);
    }

    #[test]
    fn start_first_agent_unsandboxed_refuses_stale_owned_registrations_without_writing() {
        let start = guide_start();
        let cases = [
            (json!({"items": []}), "no longer there"),
            (
                registered_guide(OTHER_REGISTRATION),
                "different registration",
            ),
        ];
        for (reply, expected) in cases {
            let (connection, server) = served(vec![(200, reply)]);
            let mut owned = Some(owned_guide());
            let result =
                connection.start_first_agent_unsandboxed(want(&start, REQ_ID, true), &mut owned);
            assert!(matches!(result, Err(AddError::Refused(reason)) if reason.contains(expected)));
            assert!(matches!(
                owned.as_ref().map(|agent| &agent.phase),
                Some(OwnedPhase::Invalidated)
            ));
            let requests = server.join().unwrap();
            assert_request_lines(&requests, &["GET /api/agents HTTP/1.1"]);
            assert_no_mutation(&requests);
        }
    }

    #[test]
    fn start_first_agent_unsandboxed_keeps_owned_token_for_another_name() {
        let start = guide_start();
        let (connection, server) = served(vec![]);
        let owned_value = OwnedAgent {
            name: "other".into(),
            registration_id: OTHER_REGISTRATION.into(),
            phase: OwnedPhase::Unsandboxed,
        };
        let mut owned = Some(owned_value.clone());
        let result =
            connection.start_first_agent_unsandboxed(want(&start, REQ_ID, true), &mut owned);
        assert!(matches!(result, Err(AddError::Refused(reason))
                if reason.contains("earlier attempt") && reason.contains("other")));
        assert_eq!(owned, Some(owned_value));
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 1);
    }

    #[test]
    fn start_first_agent_unsandboxed_preserves_ownership_and_resumes_after_partial_failure() {
        let start = guide_start();
        let (connection, server) = served(vec![
            (200, json!({"items": []})),
            (422, sandbox_refusal()),
            (200, registered_guide(GUIDE_REGISTRATION)),
            (200, preflight_reply()),
            (200, registered_guide(GUIDE_REGISTRATION)),
            (200, changed_mode()),
            (
                500,
                json!({"detail": {"code": "internal", "message": "temporarily failed"}}),
            ),
        ]);
        let mut owned = None;
        let failed =
            connection.start_first_agent_unsandboxed(want(&start, REQ_ID, true), &mut owned);
        assert!(failed.is_err());
        assert_eq!(owned, Some(owned_guide()));

        let first_requests = server.join().unwrap();
        assert_request_lines(
            &first_requests,
            &[
                "GET /api/agents HTTP/1.1",
                "POST /api/agents/start HTTP/1.1",
                "GET /api/agents HTTP/1.1",
                "GET /api/agents/guide/mode/preflight?mode=unsandboxed HTTP/1.1",
                "GET /api/agents HTTP/1.1",
                "PUT /api/agents/guide/mode HTTP/1.1",
                "PUT /api/agents/guide/place HTTP/1.1",
            ],
        );

        // Retry with the same owned token resumes without the initial start.
        let (connection, server) = served(vec![
            (200, registered_guide(GUIDE_REGISTRATION)),
            (200, preflight_reply()),
            (200, registered_guide(GUIDE_REGISTRATION)),
            (200, changed_mode()),
            (200, placed_orchestrator()),
            (200, start_reply("ready")),
        ]);
        let started = connection
            .start_first_agent_unsandboxed(want(&start, REQ_ID, true), &mut owned)
            .unwrap();
        assert_eq!(
            (started.name.as_str(), started.ready, owned),
            ("guide", Readiness::Ready, None)
        );
        let retry_requests = server.join().unwrap();
        assert_request_lines(
            &retry_requests,
            &[
                "GET /api/agents HTTP/1.1",
                "GET /api/agents/guide/mode/preflight?mode=unsandboxed HTTP/1.1",
                "GET /api/agents HTTP/1.1",
                "PUT /api/agents/guide/mode HTTP/1.1",
                "PUT /api/agents/guide/place HTTP/1.1",
                "POST /api/agents/guide/start HTTP/1.1",
            ],
        );
    }

    #[test]
    fn start_first_agent_unsandboxed_places_a_sandboxed_start_without_changing_mode() {
        let start = guide_start();
        let reply = json!({
            "ok": true,
            "name": "guide",
            "ready": "ready",
            "reason": null,
            "evidence": []
        });
        let (connection, server) = served(vec![
            (200, json!({"items": []})),
            (200, reply.clone()),
            (200, registered_guide(GUIDE_REGISTRATION)),
            (200, placed_orchestrator()),
            (200, start_reply("ready")),
        ]);
        let mut owned = None;
        let started = connection
            .start_first_agent_unsandboxed(want(&start, REQ_ID, true), &mut owned)
            .unwrap();
        assert_eq!((started.ready, owned), (Readiness::Ready, None));
        let requests = server.join().unwrap();
        assert_request_lines(
            &requests,
            &[
                "GET /api/agents HTTP/1.1",
                "POST /api/agents/start HTTP/1.1",
                "GET /api/agents HTTP/1.1",
                "PUT /api/agents/guide/place HTTP/1.1",
                "POST /api/agents/guide/start HTTP/1.1",
            ],
        );
        assert_eq!(request_body(&requests[2])["wait"], true);
        assert_eq!(
            request_body(&requests[4]),
            json!({"role": "orchestrator", "superior": null})
        );
        assert!(
            requests
                .iter()
                .all(|request| !request.starts_with("PUT /api/agents/guide/mode"))
        );

        // Without orchestrator, the sandboxed start is not placed.
        let (connection, server) = served(vec![(200, json!({"items": []})), (200, reply)]);
        let mut owned = None;
        let started = connection
            .start_first_agent_unsandboxed(want(&start, REQ_ID, false), &mut owned)
            .unwrap();
        assert!(started.ok);
        let requests = server.join().unwrap();
        assert_request_lines(
            &requests,
            &[
                "GET /api/agents HTTP/1.1",
                "POST /api/agents/start HTTP/1.1",
            ],
        );
        assert!(
            requests
                .iter()
                .all(|request| !request.starts_with("PUT /api/agents/guide/place"))
        );
    }

    #[test]
    fn start_registered_agent_waits_for_confirmation_and_maps_readiness() {
        let (ready, requests) = one_registered_start(start_reply("ready"));
        assert_eq!(
            ready,
            Ok(Started {
                ok: true,
                name: "guide".into(),
                ready: Readiness::Ready,
                reason: None,
                evidence: Vec::new(),
            })
        );
        assert_request_lines(&requests, &["POST /api/agents/guide/start HTTP/1.1"]);
        assert_eq!(
            request_body(&requests[1]),
            json!({"resume": false, "wait": true})
        );

        let (human, _) = one_registered_start(start_reply("waiting_for_human"));
        assert!(matches!(
            human,
            Ok(Started {
                ready: Readiness::WaitingForHuman,
                ..
            })
        ));

        let existing = json!({
            "ok": true,
            "session": "guide",
            "already_existed": true,
            "ready": "not_waited",
            "reason": null,
            "evidence": []
        });
        let (already_existed, _) = one_registered_start(existing);
        assert_eq!(
            already_existed,
            Ok(Started {
                ok: true,
                name: "guide".into(),
                ready: Readiness::Ready,
                reason: None,
                evidence: Vec::new(),
            })
        );
    }

    #[test]
    fn start_registered_agent_refuses_timeout_and_exited_readiness() {
        let (timeout, _) = one_registered_start(start_reply("timeout"));
        assert!(matches!(
            timeout,
            Err(AddError::Refused(reason)) if reason.contains("did not reach a prompt in time")
        ));

        let (exited, _) = one_registered_start(exited_reply());
        assert!(matches!(
            exited,
            Err(AddError::Refused(reason))
                if reason.contains("exited") && reason.contains("status 1")
        ));
    }

    #[test]
    fn start_registered_agent_refuses_unconfirmed_or_unknown_readiness() {
        let (not_waited, _) = one_registered_start(start_reply("not_waited"));
        assert!(matches!(
            not_waited,
            Err(AddError::Refused(reason)) if reason.contains("did not confirm")
        ));

        let (inbox, _) = one_registered_start(start_reply("inbox_only"));
        assert!(matches!(
            inbox,
            Err(AddError::Refused(reason)) if reason.contains("no terminal")
        ));

        let (unknown, _) = one_registered_start(start_reply("new_state"));
        assert!(matches!(
            unknown,
            Err(AddError::Refused(reason)) if reason.contains("does not know")
        ));
    }

    #[test]
    fn start_first_agent_unsandboxed_replays_an_unresolved_first_start() {
        let start = guide_start();
        let (connection, server) = served(vec![
            (422, sandbox_refusal()),
            (200, registered_guide(GUIDE_REGISTRATION)),
            (200, preflight_reply()),
            (200, registered_guide(GUIDE_REGISTRATION)),
            (200, changed_mode()),
            (200, placed_orchestrator()),
            (200, start_reply("ready")),
        ]);
        let mut owned = None;
        let mut request = want(&start, REQ_ID, true);
        request.replay = true;
        let started = connection
            .start_first_agent_unsandboxed(request, &mut owned)
            .unwrap();
        assert_eq!((started.ready, owned), (Readiness::Ready, None));

        let requests = server.join().unwrap();
        assert_request_lines(
            &requests,
            &[
                "POST /api/agents/start HTTP/1.1",
                "GET /api/agents HTTP/1.1",
                "GET /api/agents/guide/mode/preflight?mode=unsandboxed HTTP/1.1",
                "GET /api/agents HTTP/1.1",
                "PUT /api/agents/guide/mode HTTP/1.1",
                "PUT /api/agents/guide/place HTTP/1.1",
                "POST /api/agents/guide/start HTTP/1.1",
            ],
        );
        let request_id = format!("x-agent-interface-request-id: {REQ_ID}\r\n");
        assert!(requests[1].to_ascii_lowercase().contains(&request_id));
        assert_eq!(request_body(&requests[1])["wait"], true);
    }

    #[test]
    fn start_first_agent_unsandboxed_resumes_sandboxed_placement_without_mode_change() {
        let start = guide_start();
        let reply = json!({
            "ok": true,
            "session": "guide",
            "name": "guide",
            "already_existed": false,
            "ready": "ready",
            "reason": null,
            "evidence": []
        });
        let (connection, server) = served(vec![
            (200, json!({"items": []})),
            (200, reply),
            (200, registered_guide(GUIDE_REGISTRATION)),
            (
                500,
                json!({"detail": {"code": "internal", "message": "temporarily failed"}}),
            ),
        ]);
        let mut owned = None;
        let failed =
            connection.start_first_agent_unsandboxed(want(&start, REQ_ID, true), &mut owned);
        assert!(failed.is_err());
        assert!(matches!(
            owned.as_ref(),
            Some(OwnedAgent {
                phase: OwnedPhase::SandboxedPlacement,
                ..
            })
        ));
        let requests = server.join().unwrap();
        assert_request_lines(
            &requests,
            &[
                "GET /api/agents HTTP/1.1",
                "POST /api/agents/start HTTP/1.1",
                "GET /api/agents HTTP/1.1",
                "PUT /api/agents/guide/place HTTP/1.1",
            ],
        );

        let (connection, server) = served(vec![
            (200, registered_guide(GUIDE_REGISTRATION)),
            (200, placed_orchestrator()),
            (200, start_reply("ready")),
        ]);
        let started = connection
            .start_first_agent_unsandboxed(want(&start, REQ_ID, true), &mut owned)
            .unwrap();
        assert_eq!((started.ready, owned), (Readiness::Ready, None));
        let retry = server.join().unwrap();
        assert_request_lines(
            &retry,
            &[
                "GET /api/agents HTTP/1.1",
                "PUT /api/agents/guide/place HTTP/1.1",
                "POST /api/agents/guide/start HTTP/1.1",
            ],
        );
    }

    #[test]
    fn start_first_agent_unsandboxed_stops_before_writing_when_cancelled() {
        let start = guide_start();
        let cancel = std::sync::atomic::AtomicBool::new(true);
        let (connection, server) = served(vec![]);
        let mut owned = None;
        let mut request = want(&start, REQ_ID, true);
        request.cancel = Some(&cancel);
        let result = connection.start_first_agent_unsandboxed(request, &mut owned);
        assert_eq!(
            result,
            Err(AddError::Refused(
                "Starting the agent was cancelled.".into()
            ))
        );
        assert_eq!(owned, None);
        assert_eq!(server.join().unwrap().len(), 1);
    }

    #[test]
    fn start_first_agent_unsandboxed_refuses_after_ownership_invalidation() {
        let start = guide_start();
        let (connection, server) = served(vec![(200, registered_guide(OTHER_REGISTRATION))]);
        let mut owned = Some(owned_guide());
        let result =
            connection.start_first_agent_unsandboxed(want(&start, REQ_ID, true), &mut owned);
        assert!(
            matches!(result, Err(AddError::Refused(reason)) if reason.contains("different registration"))
        );
        assert!(matches!(
            owned.as_ref().map(|agent| &agent.phase),
            Some(OwnedPhase::Invalidated)
        ));
        let requests = server.join().unwrap();
        assert_request_lines(&requests, &["GET /api/agents HTTP/1.1"]);

        // The invalidated token stays refused without another lookup or write.
        let (connection, server) = served(vec![]);
        let mut replay = want(&start, REQ_ID, true);
        replay.replay = true;
        let result = connection.start_first_agent_unsandboxed(replay, &mut owned);
        assert!(matches!(
            result,
            Err(AddError::Refused(reason)) if reason.contains("no longer valid")
        ));
        assert!(matches!(
            owned.as_ref().map(|agent| &agent.phase),
            Some(OwnedPhase::Invalidated)
        ));
        assert_eq!(server.join().unwrap().len(), 1);
    }

    #[test]
    fn start_registered_agent_rejects_another_agent_and_bad_names() {
        let other = json!({
            "ok": true,
            "session": "other",
            "already_existed": false,
            "ready": "ready",
            "reason": null,
            "evidence": []
        });
        let (mismatched, _) = one_registered_start(other);
        assert_eq!(mismatched, Err(AddError::Connection(Error::Invalid)));

        let (connection, _server) = served(vec![]);
        let bad_name = Start {
            name: "wrong name!".into(),
            ..guide_start()
        };
        assert_eq!(
            connection.start_registered_agent(&bad_name),
            Err(Error::Invalid.into())
        );
    }
}
