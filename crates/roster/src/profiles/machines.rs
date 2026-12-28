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
    profiles::{
        Connection, Error, LIFECYCLE_WAIT,
        home_move::{self, HomeCopy},
        successful,
    },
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
/// `membership_generation` and `home_copies`, joined by full machine ID from
/// the same response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineEntry {
    /// The machine as the profile lists it.
    pub machine: ProfileMachine,
    /// Core's token for this membership; `None` when missing or malformed.
    pub membership_generation: Option<String>,
    /// What moves of the profile's home left on it. `None` when Core didn't say,
    /// as of a machine that is offline: not the same as no copy.
    pub home_copies: Option<Vec<HomeCopy>>,
}

/// Decode `GET /api/profile/machines` using the existing [`ProfileMachine`]
/// decoder and join each entry's optional `membership_generation` and
/// `home_copies` by full ID.
/// Missing or null `membership_generation` decodes as `None`; a mistyped or
/// control-containing `membership_generation` fails closed as `None` for that
/// row so destructive actions cannot run without a verified generation. A
/// copy that can't be read is left out alone.
pub fn decode_machines_with_membership(bytes: &[u8]) -> Option<Vec<MachineEntry>> {
    let machines = crate::decode_machines(bytes)?;
    let document: BTreeMap<String, &RawValue> = serde_json::from_slice(bytes).ok()?;
    let raw_machines: Vec<&RawValue> =
        serde_json::from_str(document.get("machines")?.get()).ok()?;
    let mut extras: BTreeMap<String, (Option<String>, Option<Vec<HomeCopy>>)> = BTreeMap::new();
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct RawExtras {
        id: Option<String>,
        #[serde(deserialize_with = "crate::lenient")]
        membership_generation: Option<String>,
        #[serde(deserialize_with = "home_move::copies")]
        home_copies: Option<Vec<HomeCopy>>,
    }
    for entry in raw_machines {
        let Some(raw) = crate::object::<RawExtras>(entry.get()) else {
            continue;
        };
        let Some(id) = raw.id else {
            continue;
        };
        if extras.contains_key(&id) {
            continue;
        }
        let generation = raw.membership_generation.filter(|g| crate::is_one_line(g));
        extras.insert(id, (generation, raw.home_copies));
    }
    Some(
        machines
            .into_iter()
            .map(|machine| {
                let (membership_generation, home_copies) =
                    extras.remove(&machine.id).unwrap_or_default();
                MachineEntry {
                    machine,
                    membership_generation,
                    home_copies,
                }
            })
            .collect(),
    )
}

/// Shared request body pinning a machine's membership generation, used by
/// Disconnect (`POST /api/profile/machines/{id}/remove`) and Continue offline
/// (`POST /api/profiles/{id}/offline`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct GenerationRequest {
    /// The membership generation the person saw; Core refuses the request if it changed.
    pub expected_membership_generation: String,
}

/// The body of Leave (`POST /api/profiles/{id}/leave`).
#[derive(Serialize)]
struct LeaveRequest<'a> {
    expected_membership_generation: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    expected_set_aside_move_id: Option<&'a str>,
}

/// Unified typed failure across Disconnect, Leave, Offline, Replace, and a move
/// of the home.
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
        /// HTTP status.
        status: u16,
        /// Core's `detail.code`, when sent.
        code: Option<String>,
        /// Core's `detail.reason`, when sent.
        reason: Option<String>,
        /// Text to show.
        message: String,
    },
    /// Profile binding changed or was refused, or the home moves or has moved.
    /// Nothing was taken.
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
    /// Workspace ID.
    pub id: String,
    /// Names of its agents on that machine.
    pub agents: Vec<String>,
}

/// Result of `POST /api/profile/machines/{id}/remove` (Disconnect from Home).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct MachineRemoved {
    /// Full ID of the disconnected machine.
    pub id: String,
    /// Its display name.
    pub name: String,
    /// The membership generation that ended.
    pub membership_generation: String,
    /// Whether the machine was told.
    pub told: bool,
    /// Whether its trust was revoked.
    pub trust_revoked: bool,
    /// Whether its grants were revoked.
    pub grants_revoked: bool,
    /// Whether its agents were confirmed stopped; `false` means not confirmed.
    pub remote_stop_confirmed: bool,
    /// Workspaces with agents there.
    pub workspaces: Vec<DisconnectWorkspace>,
    /// Launch requests on Home that were cancelled; not a count of stopped agents.
    pub launches_ended: u64,
}

/// Preflight response from `GET /api/profiles/{id}/leave` on `service.sock`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LeavePreflight {
    /// Profile this machine would leave.
    pub profile_id: String,
    /// This machine's full ID.
    pub machine_id: String,
    /// Generation to send back with the Leave request.
    pub membership_generation: String,
    /// Names of the agents on this machine.
    pub agents: Vec<String>,
    /// Whether Home can be reached now.
    pub home_reachable: bool,
    /// How many changes have not reached Home.
    pub unsynced_count: u64,
    /// The copy of a given-up move that leaving deletes too. One that can't be
    /// read fails the whole reply: leaving would delete it unseen.
    pub set_aside: Option<HomeCopy>,
}

/// Outcome of a member Leave operation.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaveOutcome {
    /// Left, and Home confirmed it.
    LeftHomeAcknowledged,
    /// Left here; Home has not confirmed yet.
    LeftHomePending,
    /// Some agents did not stop, so the machine has not left.
    PartialStop,
    /// Core does not know the outcome.
    Unknown,
    /// A value this version does not know.
    #[serde(untagged)]
    Other(String),
}

/// Sync state reported alongside a Leave outcome.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaveSync {
    /// Everything reached Home.
    Synced,
    /// Some changes have not reached Home yet.
    Pending,
    /// Home could not be reached to sync.
    Unavailable,
    /// Core does not know the sync state.
    Unknown,
    /// A value this version does not know.
    #[serde(untagged)]
    Other(String),
}

/// Response from `POST /api/profiles/{id}/leave`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LeaveResult {
    /// ID of the Leave operation, the same as its request ID.
    pub operation_id: String,
    /// Profile the machine is leaving.
    pub profile_id: String,
    /// This machine's full ID.
    pub machine_id: String,
    /// Membership generation the operation ran against.
    pub membership_generation: String,
    /// How the Leave ended.
    pub outcome: LeaveOutcome,
    /// Whether local changes reached Home.
    pub sync: LeaveSync,
    /// Names of agents still running here.
    pub remaining_agents: Vec<String>,
}

/// One entry in `GET /api/machine/leaves`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LeaveHistoryEntry {
    /// ID to look the operation up by.
    pub operation_id: String,
    /// Profile it concerned.
    pub profile_id: String,
    /// That profile's display name.
    pub profile_name: String,
    /// Membership generation it ran against.
    pub membership_generation: String,
    /// How the Leave ended.
    pub state: LeaveOutcome,
}

/// Response from `GET /api/machine/leaves`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct LeaveHistory {
    /// Pending operations and those Core still keeps.
    pub leaves: Vec<LeaveHistoryEntry>,
}

/// Result of `GET /api/machine/leaves/{operation_id}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeaveLookup {
    /// Core still has the operation.
    Found(LeaveResult),
    /// HTTP 404: the operation is expired or no longer known by Core.
    NotKnown,
}

/// Offline mode state from `GET`/`POST /api/profiles/{id}/offline`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OfflineState {
    /// Connected to Home.
    Connected,
    /// Home cannot be reached.
    Disconnected,
    /// Agents keep working here without Home.
    ContinuingOffline,
    /// A value this version does not know.
    #[serde(untagged)]
    Other(String),
}

/// Local workspace path preserved for a superseded agent.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct OfflineKeptWork {
    /// Workspace the work belongs to.
    pub workspace: String,
    /// Folder on this machine where it was kept.
    pub path: String,
}

/// One local agent in `GET`/`POST /api/profiles/{id}/offline`.
/// `registration_id` can be `None`; callers must never match agents by name.
/// `superseded == None` means unknown.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct OfflineAgent {
    /// Agent name, for display only.
    pub name: String,
    /// The agent's registration ID, when known.
    pub registration_id: Option<String>,
    /// Its session, when it has one.
    pub session: Option<String>,
    /// Its state as Core words it.
    pub state: String,
    /// Whether another machine took over this agent.
    pub superseded: Option<bool>,
    /// Full ID of the machine that took over.
    pub replacement_machine_id: Option<String>,
    /// Display name of that machine.
    pub replacement_machine_name: Option<String>,
    /// Work kept on this machine after it was superseded.
    pub kept_work: Vec<OfflineKeptWork>,
}

/// Response from `GET` and `POST /api/profiles/{id}/offline` on `service.sock`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct OfflineStatus {
    /// Profile this status is about.
    pub profile_id: String,
    /// This machine's full ID.
    pub machine_id: String,
    /// Whether this machine is Home; `None` means unknown.
    pub home: Option<bool>,
    /// Home's display name.
    pub home_name: Option<String>,
    /// Home's full machine ID.
    pub home_machine_id: Option<String>,
    /// Generation to send back with Continue offline.
    pub membership_generation: Option<String>,
    /// This machine's connection to Home.
    pub state: OfflineState,
    /// When that state began.
    pub since: Option<String>,
    /// Length of the grace period, in seconds.
    pub grace_seconds: Option<u64>,
    /// What is left of it, in seconds.
    pub remaining_seconds: Option<u64>,
    /// Whether Core allows Continue offline now.
    pub allowed: bool,
    /// Code for why it is not allowed.
    pub reason: Option<String>,
    /// The same reason as text to show.
    pub reason_message: Option<String>,
    /// Agents on this machine.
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
    /// Full ID of the destination machine.
    pub to_machine: String,
    /// Folder on the destination, when one was entered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// Always `true`.
    pub check: bool,
}

impl ReplaceCheckRequest {
    /// A check for `to_machine`; a blank `dir` is left out.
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
    /// Full ID of the destination machine.
    pub to_machine: String,
    /// Folder on the destination, as checked.
    pub dir: String,
    /// Always `false`.
    pub check: bool,
    /// Registration ID from the check.
    pub expected_registration_id: String,
    /// Placement from the check.
    pub expected_placement: u64,
    /// Affected-agents revision from the check.
    pub expected_affected_revision: String,
    /// The destination's membership generation from the check; `None` for Home.
    pub expected_destination_membership_generation: Option<String>,
    /// Memory revision from the check.
    pub expected_memory_revision: u64,
    /// Whether the person accepted that the old machine may still be running the agent.
    pub acknowledge_possible_overlap: bool,
}

/// One agent in the workspace moved by Replace.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ReplaceAffectedAgent {
    /// Agent name.
    pub name: String,
    /// Its registration ID.
    pub registration_id: String,
    /// Its last known state, as Core words it.
    pub last_known_state: String,
    /// Whether it starts on the destination; the others move but stay stopped.
    pub will_start: bool,
}

/// Source or destination machine and folder for Replace.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ReplaceLocation {
    /// Machine display name.
    pub machine: String,
    /// Full machine ID.
    pub machine_id: String,
    /// Workspace folder on that machine.
    pub dir: String,
}

/// Workspace memory revision pinned by Replace.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ReplaceMemory {
    /// Revision that will be moved.
    pub revision: u64,
    /// When it was last updated.
    pub updated_at: Option<String>,
    /// Whether the source has not sealed this revision.
    pub unsealed: bool,
}

/// Overlap evidence when the old machine was not confirmed stopped.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PossibleOverlap {
    /// Whether both machines may run the agent at once.
    pub may_overlap: bool,
    /// Code for why.
    pub reason: Option<String>,
    /// The same reason as text to show.
    pub message: Option<String>,
    /// Whether the old machine confirmed it stopped; `None` means unknown.
    pub old_stop_confirmed: Option<bool>,
    /// What happens when the old machine reconnects.
    pub on_reconnect: Option<String>,
}

/// Grants and browsers revoked during Replace.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ReplaceRevoked {
    /// How many browsers were released.
    pub browsers_released: u64,
    /// Whether those revocations were confirmed.
    pub browser_revocations_confirmed: bool,
    /// Whether terminal grants were revoked.
    pub terminal_grants_revoked: bool,
}

/// Deserialize a field that MUST be present in the JSON object, while
/// permitting its value to be `null` (`None`) or `T` (`Some`).
/// Unlike bare `Option<T>`, an omitted key fails decode instead of reading as `None`.
pub(super) fn required_nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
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
    /// Request ID of the execute; `None` on a check.
    #[serde(deserialize_with = "required_nullable")]
    pub id: Option<String>,
    /// Agent that was asked for.
    pub agent: String,
    /// Its registration ID.
    pub registration_id: String,
    /// Workspace that moves.
    pub workspace: String,
    /// Every agent that moves with it.
    pub affected_agents: Vec<ReplaceAffectedAgent>,
    /// Revision of that list, pinned by the execute.
    pub affected_revision: String,
    /// Source machine and folder.
    pub from: ReplaceLocation,
    /// Destination machine and folder.
    pub to: ReplaceLocation,
    /// The agent's placement, pinned by the execute.
    pub placement: u64,
    /// The destination's membership generation; `None` for Home.
    #[serde(deserialize_with = "required_nullable")]
    pub destination_membership_generation: Option<String>,
    /// Workspace memory that moves.
    pub memory: ReplaceMemory,
    /// Whether the old machine may still be running the agent.
    pub possible_overlap: PossibleOverlap,
    /// `checked` or `completed`.
    pub status: String,
    /// Step Core reports, when it sends one.
    pub step: Option<String>,
    /// Whether the agent started on the destination.
    pub started: bool,
    /// Optional start-unconfirmed message returned by Core on completed replies
    /// when `started` is `false`.
    pub start_error: Option<String>,
    /// What was revoked, when Core reports it.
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
    /// Waiting, also while the machine is offline.
    Pending,
    /// Holding work before the swap.
    Holding,
    /// Installing the new version.
    Swapping,
    /// Checking the new version.
    Verifying,
    /// Upgraded.
    Done,
    /// Back on the old version.
    RolledBack,
    /// The upgrade failed.
    Failed,
    /// A value this version does not know.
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
    /// Upgrade ID.
    pub id: String,
    /// Version it started from.
    pub from_version: String,
    /// Version it moves to.
    pub to_version: String,
    /// Where the upgrade is.
    pub phase: UpgradePhase,
    /// Why it ended as it did, when Core says.
    pub reason: Option<String>,
    /// When it started.
    pub started_at: Option<String>,
    /// When it ended.
    pub ended_at: Option<String>,
}

/// One machine's row in `GET /api/profile/upgrade`.
/// `state` MUST be present; `null` means this plan has no upgrade for that
/// machine (an omitted or malformed `state` fails decode).
/// `version` is the machine's last reported version, kept apart from `state`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ProfileUpgradeMachine {
    /// Full machine ID.
    pub machine: String,
    /// Display name.
    pub name: String,
    /// Its upgrade, or `None` when this plan has none for it.
    #[serde(deserialize_with = "required_nullable")]
    pub state: Option<UpgradeState>,
    /// Version it last reported.
    pub version: Option<String>,
    /// The machine's platform, such as `aarch64-apple-darwin`; the version it
    /// moves to is in `state`.
    pub target: Option<String>,
}

/// Read-only response from `GET /api/profile/upgrade`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ProfileUpgradePlan {
    /// One row per machine.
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
    /// `membership_generation` and `home_copies` joined by full machine ID from
    /// the same reply.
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
            || !crate::is_one_line(expected_membership_generation)
            || !crate::is_uuid(request_id)
        {
            return Err(ActionError::Invalid);
        }
        let body = serde_json::to_vec(&GenerationRequest {
            expected_membership_generation: expected_membership_generation.to_owned(),
        })
        .map_err(|_| ActionError::Invalid)?;
        let path = format!("/api/profile/machines/{machine_id}/remove");
        let response = self.profile_post(&path, body, Some(request_id), true, LIFECYCLE_WAIT)?;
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
        let response = self.profile_post(&path, body, Some(request_id), false, LIFECYCLE_WAIT)?;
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
        let response = self.profile_post(&path, body, Some(request_id), true, LIFECYCLE_WAIT)?;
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

    pub(super) fn profile_post(
        &self,
        path: &str,
        body: Vec<u8>,
        request_id: Option<&str>,
        is_write: bool,
        wait: Duration,
    ) -> Result<local::Response, ActionError> {
        match self.write_within("POST", path, Some(body), request_id, wait) {
            Ok(response) => Ok(response),
            Err(error) if error.nothing_was_taken() => Err(ActionError::Binding(error)),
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
                || !crate::is_one_line(&reply.membership_generation)
                || reply
                    .set_aside
                    .as_ref()
                    .is_some_and(|copy| !crate::is_one_line(&copy.move_id))
            {
                return Err(ActionError::Invalid);
            }
            return Ok(reply);
        }
        Err(classify_refusal(response.status, &response.body, false))
    }

    /// Execute leaving a profile from this member machine:
    /// `POST /api/profiles/{id}/leave` on `service.sock` with `operation_id`
    /// as `X-Agent-Interface-Request-ID`. `set_aside_move_id` names the copy
    /// the person was told goes with it. With another there, or one they were
    /// not told of, nothing begins: [`home_move::Conflict::CopyChanged`].
    pub fn leave_profile(
        &self,
        profile_id: &str,
        expected_membership_generation: &str,
        set_aside_move_id: Option<&str>,
        operation_id: &str,
    ) -> Result<LeaveResult, ActionError> {
        if !valid_segment(profile_id)
            || !crate::is_one_line(expected_membership_generation)
            || !crate::is_uuid(operation_id)
        {
            return Err(ActionError::Invalid);
        }
        let body = serde_json::to_vec(&LeaveRequest {
            expected_membership_generation,
            expected_set_aside_move_id: set_aside_move_id,
        })
        .map_err(|_| ActionError::Invalid)?;
        let path = format!("/api/profiles/{profile_id}/leave");
        let response = service_post(self, &path, body, operation_id)?;
        if (200..300).contains(&response.status) {
            let reply: LeaveResult =
                serde_json::from_slice(&response.body).map_err(|_| ActionError::Unknown)?;
            if reply.profile_id != profile_id
                || reply.machine_id.is_empty()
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
                || !crate::is_one_line(&detail.membership_generation)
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
            || !crate::is_one_line(expected_membership_generation)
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

pub(super) fn classify_refusal(status: u16, body: &[u8], is_write: bool) -> ActionError {
    // The service's own socket is asked past the profile connection, which
    // says this for every other route.
    if let Some(error) = super::binding_refusal_for(status, body) {
        return ActionError::Binding(error);
    }
    let (code, reason, message) = serde_json::from_slice::<crate::DetailBody<ErrorDetail>>(body)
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

#[cfg(test)]
mod tests;
