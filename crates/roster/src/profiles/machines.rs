//! Profile machine management routes: membership generation metadata,
//! Home-only Disconnect, member-only Leave and leave history, Continue offline,
//! agent machine replacement (check + execute), and read-only profile upgrade
//! progress.

use std::{collections::BTreeMap, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::{
    ProfileMachine, RESPONSE_LIMIT,
    joining::{Error as ServiceError, Machine},
    profiles::{Connection, Error, LIFECYCLE_WAIT, successful},
    transport::local,
};

const READ_WAIT: Duration = Duration::from_secs(15);

/// Whether this local machine role may start Replace on this profile.
/// Allowed on Home or a connected member; missing `home` means unknown role
/// and fails closed (`false`).
pub fn can_replace_from(local: &ProfileMachine, home_reachable: bool) -> bool {
    if local.id.is_empty() {
        return false;
    }
    match local.home {
        Some(true) => true,
        Some(false) => home_reachable,
        None => false,
    }
}

/// One machine from `GET /api/profile/machines` paired with its optional
/// `membership_generation`, joined by full machine ID from the same response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineEntry {
    pub machine: ProfileMachine,
    pub membership_generation: Option<String>,
}

/// Decode `GET /api/profile/machines` using the existing [`ProfileMachine`]
/// decoder and join each entry's optional `membership_generation` by full ID.
/// Missing or null `membership_generation` decodes as `None`; a mistyped or
/// control-containing `membership_generation` fails closed as `None` for that
/// row so destructive actions cannot run without a verified generation.
pub fn decode_machines_with_membership(bytes: &[u8]) -> Option<Vec<MachineEntry>> {
    let machines = crate::decode_machines(bytes)?;
    let document: BTreeMap<String, &RawValue> = serde_json::from_slice(bytes).ok()?;
    let raw_machines: Vec<&RawValue> =
        serde_json::from_str(document.get("machines")?.get()).ok()?;
    let mut generations: BTreeMap<String, Option<String>> = BTreeMap::new();
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct RawGen {
        id: Option<String>,
        #[serde(deserialize_with = "crate::lenient")]
        membership_generation: Option<String>,
    }
    for entry in raw_machines {
        let Some(raw) = crate::object::<RawGen>(entry.get()) else {
            continue;
        };
        let Some(id) = raw.id else {
            continue;
        };
        if generations.contains_key(&id) {
            continue;
        }
        let generation = raw.membership_generation.filter(|g| valid_generation(g));
        generations.insert(id, generation);
    }
    Some(
        machines
            .into_iter()
            .map(|machine| {
                let membership_generation = generations.get(&machine.id).cloned().flatten();
                MachineEntry {
                    machine,
                    membership_generation,
                }
            })
            .collect(),
    )
}

/// Shared request body pinning a machine's membership generation, used by
/// Disconnect (`POST /api/profile/machines/{id}/remove`), Leave
/// (`POST /api/profiles/{id}/leave`), and Continue offline
/// (`POST /api/profiles/{id}/offline`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GenerationRequest {
    pub expected_membership_generation: String,
}

/// Unified typed failure across Disconnect, Leave, Offline, and Replace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActionError {
    /// `409` `detail.reason == "membership_changed"`.
    MembershipChanged(String),
    /// `409` `detail.reason == "wrong_role"`.
    WrongRole(String),
    /// `409` `detail.code == "request_conflict"`.
    RequestConflict(String),
    /// `409` `detail.reason == "not_allowed"` (e.g. Offline while connected).
    NotAllowed(String),
    /// `409` `detail.reason == "affected_agents_changed"` (Replace).
    AffectedAgentsChanged(String),
    /// `409` `detail.reason == "overlap_acknowledgement_required"` (Replace).
    OverlapAcknowledgementRequired(String),
    /// `409` `detail.reason == "destination_dir_required"` (Replace).
    DestinationDirRequired(String),
    /// `503` `detail.code == "home_unreachable"`: proven undelivered to Home.
    HomeUnreachable(String),
    /// `403`: refused as not operator or missing permission.
    Forbidden(String),
    /// Another definite HTTP refusal (4xx), retaining status, code, reason, and message.
    Refused {
        status: u16,
        code: Option<String>,
        reason: Option<String>,
        message: String,
    },
    /// Profile binding changed or was refused.
    Binding(Error),
    /// Input or read response failed strict validation.
    Invalid,
    /// Socket could not be reached on a read.
    Unavailable,
    /// Write outcome is unknown (HTTP 504 `outcome_unknown`, other 5xx, lost
    /// reply, or unreadable/mismatched 2xx). Keep exact request ID and body.
    Unknown,
}

/// One workspace affected when Home disconnects a member machine.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct DisconnectWorkspace {
    pub id: String,
    pub agents: Vec<String>,
}

/// Result of `POST /api/profile/machines/{id}/remove` (Disconnect from Home).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MachineRemoved {
    pub id: String,
    pub name: String,
    pub membership_generation: String,
    pub told: bool,
    pub trust_revoked: bool,
    pub grants_revoked: bool,
    pub remote_stop_confirmed: bool,
    pub workspaces: Vec<DisconnectWorkspace>,
    pub launches_ended: u64,
}

/// Preflight response from `GET /api/profiles/{id}/leave` on `service.sock`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LeavePreflight {
    pub profile_id: String,
    pub machine_id: String,
    pub membership_generation: String,
    pub agents: Vec<String>,
    pub home_reachable: bool,
    pub unsynced_count: u64,
}

/// Outcome of a member Leave operation.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaveOutcome {
    LeftHomeAcknowledged,
    LeftHomePending,
    PartialStop,
    Unknown,
    #[serde(untagged)]
    Other(String),
}

/// Sync state reported alongside a Leave outcome.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaveSync {
    Synced,
    Pending,
    Unavailable,
    Unknown,
    #[serde(untagged)]
    Other(String),
}

/// Response from `POST /api/profiles/{id}/leave`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LeaveResult {
    pub operation_id: String,
    pub profile_id: String,
    pub machine_id: String,
    pub membership_generation: String,
    pub outcome: LeaveOutcome,
    pub sync: LeaveSync,
    pub remaining_agents: Vec<String>,
}

/// One entry in `GET /api/machine/leaves`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LeaveHistoryEntry {
    pub operation_id: String,
    pub profile_id: String,
    pub profile_name: String,
    pub membership_generation: String,
    pub state: LeaveOutcome,
}

/// Response from `GET /api/machine/leaves`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LeaveHistory {
    pub leaves: Vec<LeaveHistoryEntry>,
}

/// Result of `GET /api/machine/leaves/{operation_id}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaveLookup {
    Found(LeaveResult),
    /// HTTP 404: the operation is expired or no longer known by Core.
    NotKnown,
}

/// Offline mode state from `GET`/`POST /api/profiles/{id}/offline`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OfflineState {
    Connected,
    Disconnected,
    ContinuingOffline,
    #[serde(untagged)]
    Other(String),
}

/// Local workspace path preserved for a superseded agent.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct OfflineKeptWork {
    pub workspace: String,
    pub path: String,
}

/// One local agent in `GET`/`POST /api/profiles/{id}/offline`.
/// `registration_id` can be `None`; callers must never match agents by name.
/// `superseded == None` means unknown.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct OfflineAgent {
    pub name: String,
    pub registration_id: Option<String>,
    pub session: Option<String>,
    pub state: String,
    pub superseded: Option<bool>,
    pub replacement_machine_id: Option<String>,
    pub replacement_machine_name: Option<String>,
    pub kept_work: Vec<OfflineKeptWork>,
}

/// Response from `GET` and `POST /api/profiles/{id}/offline` on `service.sock`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct OfflineStatus {
    pub profile_id: String,
    pub machine_id: String,
    pub home: Option<bool>,
    pub home_name: Option<String>,
    pub home_machine_id: Option<String>,
    pub membership_generation: Option<String>,
    pub state: OfflineState,
    pub since: Option<String>,
    pub grace_seconds: Option<u64>,
    pub remaining_seconds: Option<u64>,
    pub allowed: bool,
    pub reason: Option<String>,
    pub reason_message: Option<String>,
    pub agents: Vec<OfflineAgent>,
}

impl OfflineStatus {
    /// Continue offline is offered ONLY when `state == Disconnected` AND `allowed == true`.
    pub fn can_continue_offline(&self) -> bool {
        self.state == OfflineState::Disconnected && self.allowed
    }
}

/// Request body for `POST /api/agents/{name}/replace` with `check: true`.
/// `dir` is omitted on the first check and supplied only when explicitly entered.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReplaceCheckRequest {
    pub to_machine: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    pub check: bool,
}

impl ReplaceCheckRequest {
    pub fn new(to_machine: String, dir: Option<String>) -> Self {
        Self {
            to_machine,
            dir: dir.filter(|d| !d.trim().is_empty()),
            check: true,
        }
    }
}

/// Request body for `POST /api/agents/{name}/replace` with `check: false`.
/// Always sends the checked `to.dir` (including for Home) and always serializes
/// `expected_destination_membership_generation` (explicit `null` for Home).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReplaceExecuteRequest {
    pub to_machine: String,
    pub dir: String,
    pub check: bool,
    pub expected_registration_id: String,
    pub expected_placement: u64,
    pub expected_affected_revision: String,
    pub expected_destination_membership_generation: Option<String>,
    pub expected_memory_revision: u64,
    pub acknowledge_possible_overlap: bool,
}

/// One agent in the workspace moved by Replace.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ReplaceAffectedAgent {
    pub name: String,
    pub registration_id: String,
    pub last_known_state: String,
    pub will_start: bool,
}

/// Source or destination machine and folder for Replace.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ReplaceLocation {
    pub machine: String,
    pub machine_id: String,
    pub dir: String,
}

/// Workspace memory revision pinned by Replace.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ReplaceMemory {
    pub revision: u64,
    pub updated_at: Option<String>,
    pub unsealed: bool,
}

/// Overlap evidence when the old machine was not confirmed stopped.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PossibleOverlap {
    pub may_overlap: bool,
    pub reason: Option<String>,
    pub message: Option<String>,
    pub old_stop_confirmed: Option<bool>,
    pub on_reconnect: Option<String>,
}

/// Grants and browsers revoked during Replace.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ReplaceRevoked {
    pub browsers_released: u64,
    pub browser_revocations_confirmed: bool,
    pub terminal_grants_revoked: bool,
}

/// Deserialize a field that MUST be present in the JSON object, while
/// permitting its value to be `null` (`None`) or `T` (`Some`).
/// Unlike bare `Option<T>`, an omitted key fails decode instead of reading as `None`.
fn required_nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

/// Reply from `POST /api/agents/{name}/replace` (both check and execute).
/// Required pins, affected agents, overlap, nullable `id`/`destination_membership_generation`,
/// and destination directory decode strictly so missing or mistyped values fail closed.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ReplaceReply {
    #[serde(deserialize_with = "required_nullable")]
    pub id: Option<String>,
    pub agent: String,
    pub registration_id: String,
    pub workspace: String,
    pub affected_agents: Vec<ReplaceAffectedAgent>,
    pub affected_revision: String,
    pub from: ReplaceLocation,
    pub to: ReplaceLocation,
    pub placement: u64,
    #[serde(deserialize_with = "required_nullable")]
    pub destination_membership_generation: Option<String>,
    pub memory: ReplaceMemory,
    pub possible_overlap: PossibleOverlap,
    pub status: String,
    pub step: Option<String>,
    pub started: bool,
    /// Optional start-unconfirmed message returned by Core on completed replies
    /// when `started` is `false`.
    pub start_error: Option<String>,
    pub revoked: Option<ReplaceRevoked>,
}

impl ReplaceReply {
    /// Whether this check requires an explicit overlap acknowledgement before execute.
    pub fn requires_overlap_acknowledgement(&self) -> bool {
        self.possible_overlap.may_overlap
    }

    /// Build the execute request echoing every pin and the exact checked
    /// `to.dir` (including for Home).
    pub fn execute_request(&self, acknowledge_possible_overlap: bool) -> ReplaceExecuteRequest {
        ReplaceExecuteRequest {
            to_machine: self.to.machine_id.clone(),
            dir: self.to.dir.clone(),
            check: false,
            expected_registration_id: self.registration_id.clone(),
            expected_placement: self.placement,
            expected_affected_revision: self.affected_revision.clone(),
            expected_destination_membership_generation: self
                .destination_membership_generation
                .clone(),
            expected_memory_revision: self.memory.revision,
            acknowledge_possible_overlap,
        }
    }
}

/// Phase of a machine inside a whole-profile upgrade plan (`GET /api/profile/upgrade`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpgradePhase {
    Pending,
    Holding,
    Swapping,
    Verifying,
    Done,
    RolledBack,
    Failed,
    #[serde(untagged)]
    Other(String),
}

impl UpgradePhase {
    /// Pending (which includes offline members) and active transfer phases.
    pub fn is_in_progress(&self) -> bool {
        matches!(
            self,
            Self::Pending | Self::Holding | Self::Swapping | Self::Verifying
        )
    }

    /// Final outcomes with `reason` and `ended_at`.
    pub fn is_final(&self) -> bool {
        matches!(self, Self::Done | Self::RolledBack | Self::Failed)
    }
}

/// Upgrade attempt state for one machine inside `GET /api/profile/upgrade`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct UpgradeState {
    pub id: String,
    pub from_version: String,
    pub to_version: String,
    pub phase: UpgradePhase,
    pub reason: Option<String>,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
}

/// One machine's row in `GET /api/profile/upgrade`.
/// `state` MUST be present; `null` means this plan has no upgrade for that
/// machine (an omitted or malformed `state` fails decode).
/// `version` is the machine's last reported version, kept apart from `state`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ProfileUpgradeMachine {
    pub machine: String,
    pub name: String,
    #[serde(deserialize_with = "required_nullable")]
    pub state: Option<UpgradeState>,
    pub version: Option<String>,
    pub target: Option<String>,
}

/// Read-only response from `GET /api/profile/upgrade`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ProfileUpgradePlan {
    pub machines: Vec<ProfileUpgradeMachine>,
}

impl ProfileUpgradePlan {
    /// Decode `GET /api/profile/upgrade` strictly with depth and size bounds.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > RESPONSE_LIMIT || !crate::within_depth(bytes) {
            return Err(Error::Invalid);
        }
        let plan: Self = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        if plan
            .machines
            .iter()
            .any(|row| row.machine.is_empty() || row.machine.chars().any(char::is_control))
        {
            return Err(Error::Invalid);
        }
        Ok(plan)
    }

    /// Match a row strictly by full machine ID (never by display name).
    pub fn for_machine(&self, machine_id: &str) -> Option<&ProfileUpgradeMachine> {
        self.machines.iter().find(|row| row.machine == machine_id)
    }
}

impl Connection {
    /// Read `GET /api/profile/machines` with each machine's optional
    /// `membership_generation` joined by full machine ID from the same reply.
    pub fn machines_with_membership(&self) -> Result<Vec<MachineEntry>, Error> {
        let response = self.response("/api/profile/machines", None, RESPONSE_LIMIT)?;
        successful(&response)?;
        decode_machines_with_membership(&response.body).ok_or(Error::Invalid)
    }

    /// Disconnect a member machine from Home:
    /// `POST /api/profile/machines/{id}/remove` with `expected_membership_generation`
    /// and an idempotency `request_id`. Runs on an I/O worker.
    pub fn disconnect_machine(
        &self,
        machine_id: &str,
        expected_membership_generation: &str,
        request_id: &str,
    ) -> Result<MachineRemoved, ActionError> {
        if !valid_segment(machine_id)
            || !valid_generation(expected_membership_generation)
            || !crate::is_uuid(request_id)
        {
            return Err(ActionError::Invalid);
        }
        let body = serde_json::to_vec(&GenerationRequest {
            expected_membership_generation: expected_membership_generation.to_owned(),
        })
        .map_err(|_| ActionError::Invalid)?;
        let path = format!("/api/profile/machines/{machine_id}/remove");
        let response = self.profile_post(&path, body, Some(request_id), true)?;
        if (200..300).contains(&response.status) {
            let reply: MachineRemoved =
                serde_json::from_slice(&response.body).map_err(|_| ActionError::Unknown)?;
            if reply.id != machine_id
                || reply.membership_generation != expected_membership_generation
            {
                return Err(ActionError::Unknown);
            }
            return Ok(reply);
        }
        Err(classify_refusal(response.status, &response.body, true))
    }

    /// Preview replacing an agent's machine (`check: true`):
    /// `POST /api/agents/{name}/replace` with its own `request_id` (separate
    /// from execute's `request_id`). Runs on an I/O worker.
    pub fn replace_check(
        &self,
        agent: &str,
        request: &ReplaceCheckRequest,
        request_id: &str,
    ) -> Result<ReplaceReply, ActionError> {
        if !crate::valid_agent(agent)
            || !valid_segment(&request.to_machine)
            || !request.check
            || !crate::is_uuid(request_id)
        {
            return Err(ActionError::Invalid);
        }
        let body = serde_json::to_vec(request).map_err(|_| ActionError::Invalid)?;
        let path = format!("/api/agents/{agent}/replace");
        let response = self.profile_post(&path, body, Some(request_id), false)?;
        if (200..300).contains(&response.status) {
            let reply: ReplaceReply =
                serde_json::from_slice(&response.body).map_err(|_| ActionError::Invalid)?;
            if reply.id.is_some()
                || reply.agent != agent
                || reply.to.machine_id != request.to_machine
                || reply.to.dir.trim().is_empty()
                || reply.status != "checked"
                || reply.registration_id.is_empty()
                || reply.affected_revision.is_empty()
                || !valid_affected_agents(&reply, agent)
            {
                return Err(ActionError::Invalid);
            }
            return Ok(reply);
        }
        Err(classify_refusal(response.status, &response.body, false))
    }

    /// Execute replacing an agent's machine (`check: false`):
    /// `POST /api/agents/{name}/replace` under `request_id` (distinct from
    /// check's request ID). On an unknown outcome, callers must retry only
    /// with the exact same `request_id` and `ReplaceExecuteRequest` body.
    /// Runs on an I/O worker.
    pub fn replace_execute(
        &self,
        agent: &str,
        request: &ReplaceExecuteRequest,
        request_id: &str,
    ) -> Result<ReplaceReply, ActionError> {
        if !crate::valid_agent(agent)
            || !valid_segment(&request.to_machine)
            || request.dir.trim().is_empty()
            || request.check
            || request.expected_registration_id.is_empty()
            || request.expected_affected_revision.is_empty()
            || !crate::is_uuid(request_id)
        {
            return Err(ActionError::Invalid);
        }
        let body = serde_json::to_vec(request).map_err(|_| ActionError::Invalid)?;
        let path = format!("/api/agents/{agent}/replace");
        let response = self.profile_post(&path, body, Some(request_id), true)?;
        if (200..300).contains(&response.status) {
            let reply: ReplaceReply =
                serde_json::from_slice(&response.body).map_err(|_| ActionError::Unknown)?;
            if reply.id.as_deref() != Some(request_id)
                || reply.status != "completed"
                || reply.agent != agent
                || reply.registration_id != request.expected_registration_id
                || reply.affected_revision != request.expected_affected_revision
                || reply.to.machine_id != request.to_machine
                || reply.to.dir != request.dir
                || reply.destination_membership_generation
                    != request.expected_destination_membership_generation
                || !valid_affected_agents(&reply, agent)
            {
                return Err(ActionError::Unknown);
            }
            return Ok(reply);
        }
        Err(classify_refusal(response.status, &response.body, true))
    }

    /// Read the latest whole-profile upgrade plan (`GET /api/profile/upgrade`).
    /// Strictly read-only: starting a whole-profile rollout is out of scope.
    pub fn profile_upgrade(&self) -> Result<ProfileUpgradePlan, Error> {
        let response = self.response("/api/profile/upgrade", None, RESPONSE_LIMIT)?;
        successful(&response)?;
        ProfileUpgradePlan::decode(&response.body)
    }

    fn profile_post(
        &self,
        path: &str,
        body: Vec<u8>,
        request_id: Option<&str>,
        is_write: bool,
    ) -> Result<local::Response, ActionError> {
        match self.write_within("POST", path, Some(body), request_id, LIFECYCLE_WAIT) {
            Ok(response) => Ok(response),
            Err(error @ (Error::BindingRequired | Error::BindingMismatch)) => {
                Err(ActionError::Binding(error))
            }
            Err(_) => Err(if is_write {
                ActionError::Unknown
            } else {
                ActionError::Unavailable
            }),
        }
    }
}

/// Service-socket operations on this machine's `service.sock` (independent of
/// Home and available even when disconnected or after the last profile is gone).
/// All routes omit `X-Agent-Interface-Profile-ID` and require local operator access.
impl Machine {
    /// Preflight leaving a profile from this member machine:
    /// `GET /api/profiles/{id}/leave` on `service.sock`.
    pub fn leave_preflight(&self, profile_id: &str) -> Result<LeavePreflight, ActionError> {
        if !valid_segment(profile_id) {
            return Err(ActionError::Invalid);
        }
        let path = format!("/api/profiles/{profile_id}/leave");
        let response = service_read(self, &path)?;
        if (200..300).contains(&response.status) {
            let reply: LeavePreflight =
                serde_json::from_slice(&response.body).map_err(|_| ActionError::Invalid)?;
            if reply.profile_id != profile_id
                || reply.machine_id.is_empty()
                || !valid_generation(&reply.membership_generation)
            {
                return Err(ActionError::Invalid);
            }
            return Ok(reply);
        }
        Err(classify_refusal(response.status, &response.body, false))
    }

    /// Execute leaving a profile from this member machine:
    /// `POST /api/profiles/{id}/leave` on `service.sock` with `operation_id`
    /// as `X-Agent-Interface-Request-ID`.
    pub fn leave_profile(
        &self,
        profile_id: &str,
        expected_membership_generation: &str,
        operation_id: &str,
    ) -> Result<LeaveResult, ActionError> {
        if !valid_segment(profile_id)
            || !valid_generation(expected_membership_generation)
            || !crate::is_uuid(operation_id)
        {
            return Err(ActionError::Invalid);
        }
        let body = serde_json::to_vec(&GenerationRequest {
            expected_membership_generation: expected_membership_generation.to_owned(),
        })
        .map_err(|_| ActionError::Invalid)?;
        let path = format!("/api/profiles/{profile_id}/leave");
        let response = service_post(self, &path, body, operation_id)?;
        if (200..300).contains(&response.status) {
            let reply: LeaveResult =
                serde_json::from_slice(&response.body).map_err(|_| ActionError::Unknown)?;
            if reply.profile_id != profile_id
                || reply.operation_id != operation_id
                || reply.membership_generation != expected_membership_generation
            {
                return Err(ActionError::Unknown);
            }
            return Ok(reply);
        }
        Err(classify_refusal(response.status, &response.body, true))
    }

    /// List pending and kept leave operations on this machine:
    /// `GET /api/machine/leaves` on `service.sock`.
    pub fn leaves(&self) -> Result<Vec<LeaveHistoryEntry>, ActionError> {
        let response = service_read(self, "/api/machine/leaves")?;
        if (200..300).contains(&response.status) {
            let history: LeaveHistory =
                serde_json::from_slice(&response.body).map_err(|_| ActionError::Invalid)?;
            return Ok(history.leaves);
        }
        Err(classify_refusal(response.status, &response.body, false))
    }

    /// Look up one leave operation by ID on this machine:
    /// `GET /api/machine/leaves/{operation_id}` on `service.sock`.
    /// HTTP 404 returns [`LeaveLookup::NotKnown`] ("no longer known").
    pub fn leave_status(&self, operation_id: &str) -> Result<LeaveLookup, ActionError> {
        if !valid_segment(operation_id) {
            return Err(ActionError::Invalid);
        }
        let path = format!("/api/machine/leaves/{operation_id}");
        let response = service_read(self, &path)?;
        if response.status == 404 {
            return Ok(LeaveLookup::NotKnown);
        }
        if (200..300).contains(&response.status) {
            let detail: LeaveResult =
                serde_json::from_slice(&response.body).map_err(|_| ActionError::Invalid)?;
            if detail.operation_id != operation_id
                || detail.profile_id.is_empty()
                || detail.machine_id.is_empty()
                || !valid_generation(&detail.membership_generation)
            {
                return Err(ActionError::Invalid);
            }
            return Ok(LeaveLookup::Found(detail));
        }
        Err(classify_refusal(response.status, &response.body, false))
    }

    /// Read this member machine's offline status for a profile:
    /// `GET /api/profiles/{id}/offline` on `service.sock`.
    pub fn offline_status(&self, profile_id: &str) -> Result<OfflineStatus, ActionError> {
        if !valid_segment(profile_id) {
            return Err(ActionError::Invalid);
        }
        let path = format!("/api/profiles/{profile_id}/offline");
        let response = service_read(self, &path)?;
        if (200..300).contains(&response.status) {
            let reply: OfflineStatus =
                serde_json::from_slice(&response.body).map_err(|_| ActionError::Invalid)?;
            if reply.profile_id != profile_id || reply.machine_id.is_empty() {
                return Err(ActionError::Invalid);
            }
            return Ok(reply);
        }
        Err(classify_refusal(response.status, &response.body, false))
    }

    /// Choose Continue offline for a disconnected member machine:
    /// `POST /api/profiles/{id}/offline` on `service.sock` with a fresh `request_id`.
    pub fn continue_offline(
        &self,
        profile_id: &str,
        expected_membership_generation: &str,
        request_id: &str,
    ) -> Result<OfflineStatus, ActionError> {
        if !valid_segment(profile_id)
            || !valid_generation(expected_membership_generation)
            || !crate::is_uuid(request_id)
        {
            return Err(ActionError::Invalid);
        }
        let body = serde_json::to_vec(&GenerationRequest {
            expected_membership_generation: expected_membership_generation.to_owned(),
        })
        .map_err(|_| ActionError::Invalid)?;
        let path = format!("/api/profiles/{profile_id}/offline");
        let response = service_post(self, &path, body, request_id)?;
        if (200..300).contains(&response.status) {
            let reply: OfflineStatus =
                serde_json::from_slice(&response.body).map_err(|_| ActionError::Unknown)?;
            if reply.profile_id != profile_id
                || reply.machine_id.is_empty()
                || reply.membership_generation.as_deref() != Some(expected_membership_generation)
            {
                return Err(ActionError::Unknown);
            }
            return Ok(reply);
        }
        Err(classify_refusal(response.status, &response.body, true))
    }
}

fn service_read(machine: &Machine, path: &str) -> Result<local::Response, ActionError> {
    let socket = machine.socket().map_err(|err| match err {
        ServiceError::Invalid => ActionError::Invalid,
        ServiceError::Forbidden => ActionError::Forbidden(String::new()),
        ServiceError::Unavailable | ServiceError::Refused(_) => ActionError::Unavailable,
    })?;
    let response = local::service_response(socket, path, RESPONSE_LIMIT, READ_WAIT)
        .map_err(|_| ActionError::Unavailable)?;
    if response.body.len() > RESPONSE_LIMIT {
        return Err(ActionError::Invalid);
    }
    Ok(response)
}

fn service_post(
    machine: &Machine,
    path: &str,
    body: Vec<u8>,
    request_id: &str,
) -> Result<local::Response, ActionError> {
    let socket = machine.socket().map_err(|err| match err {
        ServiceError::Invalid => ActionError::Invalid,
        ServiceError::Forbidden => ActionError::Forbidden(String::new()),
        ServiceError::Unavailable | ServiceError::Refused(_) => ActionError::Unknown,
    })?;
    let response = local::service_write(
        socket,
        "POST",
        path,
        Some(body),
        Some(request_id),
        RESPONSE_LIMIT,
        LIFECYCLE_WAIT,
    )
    .map_err(|_| ActionError::Unknown)?;
    if response.body.len() > RESPONSE_LIMIT {
        return Err(ActionError::Unknown);
    }
    Ok(response)
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    detail: ErrorDetail,
}

#[derive(Deserialize)]
struct ErrorDetail {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    reason: Option<String>,
}

fn valid_affected_agents(reply: &ReplaceReply, agent: &str) -> bool {
    let main_starts = reply.affected_agents.iter().any(|entry| {
        entry.name == agent && entry.registration_id == reply.registration_id && entry.will_start
    });
    let only_main_starts = reply
        .affected_agents
        .iter()
        .filter(|entry| entry.will_start)
        .count()
        == 1;
    main_starts && only_main_starts
}

fn classify_refusal(status: u16, body: &[u8], is_write: bool) -> ActionError {
    let (code, reason, message) = serde_json::from_slice::<ErrorEnvelope>(body)
        .map(|env| (env.detail.code, env.detail.reason, env.detail.message))
        .unwrap_or_default();
    if status == 503 && code == "home_unreachable" {
        return ActionError::HomeUnreachable(message);
    }
    if status == 504 && code == "outcome_unknown" {
        return ActionError::Unknown;
    }
    if status >= 500 {
        return if is_write {
            ActionError::Unknown
        } else {
            ActionError::Unavailable
        };
    }
    if status == 403 {
        return ActionError::Forbidden(message);
    }
    if status == 409 {
        if code == "request_conflict" {
            return ActionError::RequestConflict(message);
        }
        if code == "conflict" {
            match reason.as_deref() {
                Some("membership_changed") => return ActionError::MembershipChanged(message),
                Some("wrong_role") => return ActionError::WrongRole(message),
                Some("not_allowed") => return ActionError::NotAllowed(message),
                Some("affected_agents_changed") => {
                    return ActionError::AffectedAgentsChanged(message);
                }
                Some("overlap_acknowledgement_required") => {
                    return ActionError::OverlapAcknowledgementRequired(message);
                }
                Some("destination_dir_required") => {
                    return ActionError::DestinationDirRequired(message);
                }
                _ => {}
            }
        }
    }
    ActionError::Refused {
        status,
        code: (!code.is_empty()).then_some(code),
        reason,
        message,
    }
}

fn valid_segment(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn valid_generation(value: &str) -> bool {
    !value.trim().is_empty() && !value.chars().any(char::is_control)
}

#[cfg(test)]
mod tests;
