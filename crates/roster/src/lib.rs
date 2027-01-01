//! Optional Core roster and view reads, plus explicit user feedback.
//! Transport and response types stay separate from polling.
//!
//! This crate depends on no other project crate. Response decoding stays
//! separate from polling. See `ARCHITECTURE.md`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::time::Instant;

use serde_json::value::RawValue;

pub mod conversations;
pub mod feedback;
pub mod interactions;
pub mod joining;
pub mod library_snapshots;
pub mod lifecycle;
pub mod media;
pub mod origin;
pub mod pro;
pub mod profiles;
pub mod sheets;
mod swarm_agents;
pub use swarm_agents::is_swarm_agent;
pub mod swarm_integration;
mod transport;
pub use transport::local::Cancel as StreamCancel;
pub mod videos;
pub mod views;

const RESPONSE_LIMIT: usize = 1024 * 1024;

/// Standard `{"detail": ...}` envelope returned by Core error responses.
#[derive(serde::Deserialize)]
pub(crate) struct DetailBody<T> {
    pub(crate) detail: T,
}

/// Whether `value` is exactly `length` lowercase hexadecimal digits.
pub(crate) fn is_lower_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Whether `value` is one line of text, with no control character, that is not
/// only space.
pub(crate) fn is_one_line(value: &str) -> bool {
    !value.trim().is_empty() && !value.chars().any(char::is_control)
}

/// Whether `value` is a lowercase UUID as Core writes one: 32 hex digits,
/// or the same digits hyphenated 8-4-4-4-12.
pub fn is_uuid(value: &str) -> bool {
    let hex = |part: &str| {
        part.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    match value.len() {
        32 => hex(value),
        36 => value.split('-').map(str::len).eq([8, 4, 4, 4, 12]) && value.split('-').all(hex),
        _ => false,
    }
}
const UNAVAILABLE: &str = "Agent Interface Core unavailable; states stale";

/// Presentation metadata from the same observation as an agent's state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentDetails {
    /// Durable registration from the profile, when reported.
    pub registration_id: Option<String>,
    /// Whether a swarm brought it ([`is_swarm_agent`]).
    pub swarm_agent: bool,
    /// The agent it answers to, when it has one.
    pub superior: Option<String>,
    /// Machine serving this agent, when the profile reports it.
    pub machine: Option<Machine>,
    /// Whether the provider observes an online agent, including unknown states.
    pub online: Option<bool>,
    /// The CLI it runs in, as the service names it, such as `codex`.
    pub runtime: Option<String>,
    /// How it is confined, when the service says.
    pub mode: Option<profiles::access::Mode>,
    /// How its running session is confined; none while it does not run.
    pub live_mode: Option<profiles::access::Mode>,
    /// Whether `mode` applies only once it restarts.
    pub mode_pending_until_restart: bool,
    /// The model reported by the service and where that value came from.
    pub model: Option<String>,
    /// Whether the runtime reported the model or the service used its configuration.
    pub model_source: Option<String>,
    /// Why the agent is waiting or blocked.
    pub reason: Option<String>,
    /// Where the state came from (`push`, `pull`, `stale`, etc.).
    pub state_source: Option<String>,
    /// Human-readable observations explaining the state (e.g. how old a stale report is).
    pub evidence: Vec<String>,
    /// The issue currently being worked on.
    pub current_issue: Option<u64>,
    /// Provider timestamp of the state observation.
    pub state_since: Option<f64>,
    /// What the agent waits on outside itself; absent from an older service.
    pub waiting: Option<Waiting>,
    /// How much it runs in the background; absent from an older service.
    pub background: Option<Background>,
    /// The folder it works in, when reported.
    pub dir: Option<String>,
    /// What holds its terminal deliveries; absent when nothing does.
    pub held_queue: Option<HeldQueue>,
    /// Messages waiting for its terminal, the held one included; 0 when an
    /// older service does not say.
    pub queued: u64,
    /// Its own restart while it has not finished; absent otherwise.
    pub restart: Option<Restart>,
    /// Its clean browser, in short, while it has one; absent from an older
    /// service.
    pub browser: Option<AgentBrowserLink>,
    /// Its preview browser, in short, while it has one: beside a clean
    /// browser, never instead of it.
    pub preview_browser: Option<AgentBrowserLink>,
}

impl AgentDetails {
    /// How it is confined now and from its next start.
    pub fn confinement(&self) -> profiles::access::Confinement {
        profiles::access::Confinement {
            next: self.mode,
            live: self.live_mode,
            pending: self.mode_pending_until_restart,
        }
    }
}

/// An agent's clean browser or its preview browser, in short, as its record
/// carries it and the stream's `agent.browser.changed` or
/// `agent.preview_browser.changed` pushes it.
/// [`profiles::Connection::agent_browser`] and
/// [`profiles::Connection::preview_browser`] read the whole of it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct AgentBrowserLink {
    /// The agent-browser session it is driven in, as the service names it.
    pub session: String,
    /// Whether it is open.
    pub open: bool,
    /// Whether it shows a window.
    #[serde(default)]
    pub window: bool,
}

/// An agent's own restart. The list carries it only while it is under way,
/// whatever its phase; an inspection gives the latest one, finished or not.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct Restart {
    /// Its number.
    #[serde(default, deserialize_with = "lenient")]
    pub id: Option<u64>,
    /// Its step, such as `stopping` or `failed`, as a code.
    #[serde(default, deserialize_with = "lenient")]
    pub phase: Option<String>,
    /// Whether it is `pending`, under way, or finished, as a code.
    #[serde(default, deserialize_with = "lenient")]
    pub status: Option<String>,
    /// Whether the new session resumes the old one's conversation.
    #[serde(default, deserialize_with = "lenient")]
    pub resume: Option<bool>,
    /// How it ended, once it has.
    #[serde(default, deserialize_with = "lenient_object")]
    pub result: Option<RestartResult>,
}

/// How a restart ended.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct RestartResult {
    /// Why it failed, written for a person.
    #[serde(default, deserialize_with = "lenient")]
    pub reason: Option<String>,
}

/// Deliveries to an agent's terminal held behind one whose text may still
/// be at its prompt.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
pub struct HeldQueue {
    /// Why, as a closed code: `uncertain_delivery` today. Absent or
    /// mistyped, deliveries are held for a reason not known.
    #[serde(default, deserialize_with = "lenient")]
    pub reason: Option<String>,
}

/// Machine identity reported by the profile. Names are for display only.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Machine {
    /// Stable machine identifier within the profile (64 hex on the Rust service).
    pub id: String,
    /// Human-readable machine name (missing or mistyped values default to empty).
    #[serde(default, deserialize_with = "lenient_string")]
    pub name: String,
}

impl Machine {
    /// Whether this machine is another machine in the profile by full ID.
    pub fn is_remote(&self, local: &profiles::Identity) -> bool {
        self.valid() && self.id != local.installation_id
    }

    /// The profile through which to open an agent hosted on another machine.
    pub fn remote_profile(&self, local: &profiles::Identity) -> Option<String> {
        self.is_remote(local).then(|| local.profile_id.clone())
    }

    pub(crate) fn valid(&self) -> bool {
        !self.id.is_empty() && self.id.len() <= 256 && !self.id.chars().any(char::is_control)
    }
}

/// Reachability of a profile machine as reported by `GET /api/status/services`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MachineState {
    /// The machine is reachable.
    Online,
    /// The machine is currently unreachable.
    Offline,
    /// An unfamiliar state value reported by a newer service.
    Unknown,
}

impl MachineState {
    fn from_wire(value: &str) -> Self {
        match value {
            "online" => Self::Online,
            "offline" => Self::Offline,
            _ => Self::Unknown,
        }
    }
}

/// One machine joined to the profile, as reported by `GET /api/status/services`
/// and `GET /api/profile/machines`. Machine IDs are compared in full; names are
/// for display only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileMachine {
    /// Stable machine identifier (64 lowercase hex digits on the Rust service).
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// Whether this machine is the profile's home, when reported.
    pub home: Option<bool>,
    /// Reachability (`online`, `offline`, or `unknown`).
    pub state: MachineState,
    /// When the machine joined the profile, in RFC 3339.
    pub joined_at: Option<String>,
    /// When the home last heard from this machine, in RFC 3339.
    pub last_seen: Option<String>,
    /// Agent Interface Core version reported for this machine, when known.
    pub version: Option<String>,
}

/// What an agent waits on outside itself, as the Rust service reports it.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct Waiting {
    /// What it waits on, such as a build slot, as the service wrote it.
    pub on: String,
    /// The agent it waits on, when it waits on an agent.
    #[serde(default, deserialize_with = "lenient")]
    pub on_agent: Option<String>,
    /// Why, as the service wrote it.
    #[serde(default, deserialize_with = "lenient")]
    pub reason: Option<String>,
    /// Since when, in RFC 3339 as the service wrote it.
    #[serde(default, deserialize_with = "lenient")]
    pub since: Option<String>,
}

/// How many runs and processes an agent has in the background.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Background {
    /// Its runs that are running.
    pub running: u64,
    /// Its runs that wait to start.
    pub queued: u64,
    /// Processes it started that still run.
    pub processes: u64,
}

impl Background {
    /// The counts in `raw`, a JSON object, each read on its own. A count
    /// that isn't a non-negative whole number isn't given and reads as 0;
    /// an object that gives none of them holds no counts at all.
    pub(crate) fn read(raw: &str) -> Option<Self> {
        let counts: BTreeMap<String, Box<RawValue>> = object(raw)?;
        let count = |name: &str| {
            counts
                .get(name)
                .and_then(|raw| serde_json::from_str::<u64>(raw.get()).ok())
        };
        let (running, queued, processes) = (count("running"), count("queued"), count("processes"));
        if running.is_none() && queued.is_none() && processes.is_none() {
            return None;
        }
        Some(Self {
            running: running.unwrap_or(0),
            queued: queued.unwrap_or(0),
            processes: processes.unwrap_or(0),
        })
    }
}

/// `raw` as `T` only when it is a JSON object that decodes. A derived struct
/// also decodes from an array, which would read `[0, 0, 0]` as real counts.
pub(crate) fn object<T: serde::de::DeserializeOwned>(raw: &str) -> Option<T> {
    if !raw.trim_start().starts_with('{') {
        return None;
    }
    serde_json::from_str(raw).ok()
}

/// For `deserialize_with`: a value that doesn't decode as `T`, `null`
/// included, reads as absent instead of failing the value that holds it.
pub(crate) fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let raw = <Box<RawValue> as serde::Deserialize>::deserialize(deserializer)?;
    Ok(serde_json::from_str(raw.get()).ok())
}

/// As [`lenient`], for a value that must be a JSON object.
pub(crate) fn lenient_object<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let raw = <Box<RawValue> as serde::Deserialize>::deserialize(deserializer)?;
    Ok(object(raw.get()))
}

/// As [`lenient`], for a string field: missing, `null` or non-string reads as empty.
pub(crate) fn lenient_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = <Box<RawValue> as serde::Deserialize>::deserialize(deserializer)?;
    Ok(serde_json::from_str::<String>(raw.get()).unwrap_or_default())
}

/// As [`lenient`], for an array of strings: non-array or non-string entries are skipped.
pub(crate) fn lenient_strings<'de, D, L>(deserializer: D) -> Result<L, D::Error>
where
    D: serde::Deserializer<'de>,
    L: From<Vec<String>>,
{
    let raw = <Box<RawValue> as serde::Deserialize>::deserialize(deserializer)?;
    Ok(decode_strings(raw.get()).into())
}

pub(crate) fn decode_strings(raw: &str) -> Vec<String> {
    serde_json::from_str::<Vec<&RawValue>>(raw)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|entry| serde_json::from_str::<String>(entry.get()).ok())
        .take(32)
        .collect()
}

/// A running swarm: the agent that started it and the agents working in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Swarm {
    /// Swarm name.
    pub name: String,
    /// The agent that started the swarm.
    pub initiator: String,
    /// Member agent names, the coordinator first, without the initiator.
    pub members: Vec<String>,
    /// Absent for older providers and unknown stages.
    pub integration: Option<swarm_integration::Integration>,
}

/// Cached metadata, separate from tmux attachment availability.
///
/// Names, states and their presentation details are retained. An API `online` value
/// cannot establish that a tmux session exists. A failed response preserves
/// cached states and their timestamp, but the error marks those states stale.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// Validated agent names and their reported states, including offline names.
    pub states: BTreeMap<String, String>,
    /// Details observed together with `states`.
    pub details: BTreeMap<String, AgentDetails>,
    /// Running swarms from the same poll; empty when their read failed.
    pub swarms: Vec<Swarm>,
    /// Whether `swarms` came from a response read in full, so a swarm missing
    /// from it has finished. False after a failed read or a skipped record.
    pub swarms_read: bool,
    /// Profile machines from `GET /api/status/services`; empty when absent or unread.
    pub machines: Vec<ProfileMachine>,
    /// Whether `machines` came from a valid `GET /api/status/services` response
    /// carrying a `machines` array, so a machine missing from it is not in the profile.
    pub machines_read: bool,
    /// The owner's presence from `GET /api/presence`; none when the service
    /// has none or it could not be read.
    pub presence: Option<profiles::presence::Presence>,
    /// A fixed diagnostic when cached states are stale; none after success.
    pub error: Option<&'static str>,
    /// Last successful response time, or none before any successful response.
    pub observed_at: Option<Instant>,
    /// When the read that `observed_at` ended was begun: what happened before
    /// then, it could see. None for a snapshot that no connection read.
    pub asked_at: Option<Instant>,
}

impl Snapshot {
    /// Apply one response from the agents endpoint. Invalid or oversized JSON
    /// marks the previous snapshot stale without exposing response contents.
    /// A successful empty list clears old names and any earlier error.
    pub fn update(&mut self, response: &[u8]) {
        match decode(response) {
            Some((states, details)) => {
                self.states = states;
                self.details = details;
                self.error = None;
                self.observed_at = Some(Instant::now());
            }
            None => self.unavailable(),
        }
    }

    /// Apply one swarms response. A failed read clears the swarm list and
    /// leaves the freshness of agent states unchanged.
    pub(crate) fn update_swarms(&mut self, response: Option<&[u8]>) {
        let (swarms, complete) = response.and_then(decode_swarms).unwrap_or_default();
        self.swarms_read = complete;
        self.swarms = swarms;
    }

    /// Apply one response from `GET /api/status/services`, or its absence/failure.
    /// Unreadable or missing machine status leaves agent states intact.
    pub fn update_machines(&mut self, response: Option<&[u8]>) {
        match response.and_then(decode_machines) {
            Some(machines) => {
                self.machines = machines;
                self.machines_read = true;
            }
            None => {
                self.machines.clear();
                self.machines_read = false;
            }
        }
    }

    /// Mark a transport or configuration failure without retaining its details.
    /// This does not change the last successful observation time.
    pub fn unavailable(&mut self) {
        self.error = Some(UNAVAILABLE);
    }

    /// Apply a state (with its issue, when the frame says), wait or terminal
    /// queue the push stream reported for one agent, or the owner's
    /// presence, as the next read would show it. False, changing nothing,
    /// for [`profiles::Change::Read`], a new place, a run, a step of a restart or
    /// an access record, which are not held here, a presence chosen before the one
    /// held, or when no agent of that name has that registration. A state just
    /// reported is no longer stale, nor one listed for want of a report.
    pub fn apply(&mut self, change: &profiles::Change) -> bool {
        use profiles::Change;
        if let Change::Presence(presence) = change {
            // A change replayed over a newer read keeps the read: the
            // service writes `set_at` in one RFC 3339 form, so its text
            // orders by time.
            // A presence never chosen is older than any chosen one.
            if let Some(held) = self
                .presence
                .as_ref()
                .and_then(|held| held.set_at.as_deref())
                && presence
                    .set_at
                    .as_deref()
                    .is_none_or(|pushed| pushed < held)
            {
                return false;
            }
            self.presence = Some(presence.clone());
            return true;
        }
        if let Change::Browser { agent, browser } | Change::PreviewBrowser { agent, browser } =
            change
        {
            // The event names no registration: the agent of that name now.
            let Some(details) = self.details.get_mut(agent) else {
                return false;
            };
            let held = match change {
                Change::PreviewBrowser { .. } => &mut details.preview_browser,
                _ => &mut details.browser,
            };
            *held = Some(browser.clone());
            return true;
        }
        let (Change::State {
            agent,
            registration_id,
            ..
        }
        | Change::Waits {
            agent,
            registration_id,
            ..
        }) = change
        else {
            return false;
        };
        let Some(details) = self
            .details
            .get_mut(agent)
            .filter(|details| details.registration_id.as_ref() == Some(registration_id))
        else {
            return false;
        };
        match change {
            Change::State {
                state,
                reason,
                since,
                issue,
                ..
            } => {
                details.reason.clone_from(reason);
                details.state_since = *since;
                // The frame does not say. It comes of a report.
                details.online = Some(state != "offline");
                if let Some(issue) = issue {
                    details.current_issue = *issue;
                }
                match details.state_source.as_deref() {
                    Some("stale") => {
                        details.state_source = None;
                        details.evidence.clear();
                    }
                    Some("default") => details.state_source = None,
                    _ => {}
                }
                self.states.insert(agent.clone(), state.clone());
            }
            Change::Waits {
                waiting,
                background,
                queue,
                ..
            } => {
                details.waiting.clone_from(waiting);
                details.background = *background;
                if let Some((held_queue, queued)) = queue {
                    details.held_queue.clone_from(held_queue);
                    details.queued = *queued;
                }
            }
            Change::Read
            | Change::Place
            | Change::Restart { .. }
            | Change::Run(_)
            | Change::Access { .. }
            | Change::Presence(_)
            | Change::Browser { .. }
            | Change::PreviewBrowser { .. } => {}
        }
        true
    }
}

type Decoded = (BTreeMap<String, String>, BTreeMap<String, AgentDetails>);

fn decode(response: &[u8]) -> Option<Decoded> {
    if response.len() > views::VIEW_LIMIT || !within_depth(response) {
        return None;
    }
    // Typed containers and raw field values preserve literal JSON types. Value
    // would interpret serde_json's private marker keys under workspace features.
    let document: BTreeMap<String, &RawValue> = serde_json::from_slice(response).ok()?;
    let items: Vec<&RawValue> = serde_json::from_str(document.get("items")?.get()).ok()?;
    let mut states = BTreeMap::new();
    let mut details = BTreeMap::new();
    for raw in items {
        let Ok(item) = serde_json::from_str::<BTreeMap<String, &RawValue>>(raw.get()) else {
            continue;
        };
        let Some(name) = item
            .get("name")
            .and_then(|v| serde_json::from_str::<String>(v.get()).ok())
        else {
            continue;
        };
        if !valid_agent(&name) || item.get("configured").is_some_and(|v| !truthy(v)) {
            continue;
        }
        let state = item
            .get("state")
            .and_then(|v| serde_json::from_str::<String>(v.get()).ok())
            .unwrap_or_else(|| "unknown".into());
        // The last valid occurrence of an agent wins.
        let field = |key: &str| item.get(key).map(|value| value.get());
        let browser = |key: &str| {
            field(key)
                .and_then(object::<AgentBrowserLink>)
                .filter(|browser| !browser.session.is_empty())
        };
        details.insert(
            name.clone(),
            AgentDetails {
                registration_id: field("registration_id")
                    .and_then(|value| serde_json::from_str(value).ok()),
                swarm_agent: is_swarm_agent(
                    field("role")
                        .and_then(|value| serde_json::from_str::<String>(value).ok())
                        .as_deref(),
                    &field("tags").map(decode_strings).unwrap_or_default(),
                ),
                superior: field("superior").and_then(|value| serde_json::from_str(value).ok()),
                machine: field("machine")
                    .and_then(object::<Machine>)
                    .filter(Machine::valid),
                online: field("online").and_then(|value| serde_json::from_str(value).ok()),
                runtime: field("runtime").and_then(|value| serde_json::from_str(value).ok()),
                mode: field("mode").and_then(|value| serde_json::from_str(value).ok()),
                live_mode: field("live_mode").and_then(profiles::access::live_mode),
                mode_pending_until_restart: field("mode_pending_until_restart")
                    .and_then(|value| serde_json::from_str(value).ok())
                    .unwrap_or(false),
                model: field("model").and_then(|value| serde_json::from_str(value).ok()),
                model_source: field("model_source")
                    .and_then(|value| serde_json::from_str(value).ok()),
                reason: field("reason").and_then(|value| serde_json::from_str(value).ok()),
                state_source: field("state_source")
                    .and_then(|value| serde_json::from_str(value).ok()),
                evidence: field("evidence").map(decode_strings).unwrap_or_default(),
                current_issue: field("current_issue")
                    .and_then(|value| serde_json::from_str(value).ok()),
                state_since: field("state_since")
                    .and_then(|value| serde_json::from_str(value).ok()),
                waiting: field("waiting").and_then(object),
                background: field("background").and_then(Background::read),
                dir: field("dir").and_then(|value| serde_json::from_str(value).ok()),
                held_queue: field("held_queue").and_then(object),
                queued: field("queued")
                    .and_then(|value| serde_json::from_str(value).ok())
                    .unwrap_or(0),
                restart: field("restart").and_then(object),
                browser: browser("browser"),
                preview_browser: browser("preview_browser"),
            },
        );
        states.insert(name, state);
    }
    Some((states, details))
}

/// Members shown for one swarm; more would not fit a tab or the saved layout.
const SWARM_MEMBERS: usize = 32;

/// The running swarms, and whether every record was understood.
fn decode_swarms(response: &[u8]) -> Option<(Vec<Swarm>, bool)> {
    // Null or mistyped fields drop that swarm, never the whole list.
    #[derive(serde::Deserialize, Default)]
    #[serde(default)]
    struct Raw {
        name: Option<String>,
        status: Option<String>,
        initiator: Option<String>,
        coordinator: Option<String>,
        members: Option<Vec<Box<RawValue>>>,
        #[serde(deserialize_with = "lenient_object")]
        integration: Option<swarm_integration::Integration>,
    }
    #[derive(serde::Deserialize)]
    struct Document {
        items: Vec<Box<RawValue>>,
    }
    if response.len() > RESPONSE_LIMIT || !within_depth(response) {
        return None;
    }
    let document: Document = serde_json::from_slice(response).ok()?;
    let mut swarms = Vec::new();
    let mut complete = true;
    for item in document.items {
        let Ok(swarm) = serde_json::from_str::<Raw>(item.get()) else {
            complete = false;
            continue;
        };
        if matches!(
            swarm.status.as_deref(),
            Some("done" | "disbanded" | "failed")
        ) {
            continue;
        }
        let (Some(name), Some(initiator)) = (swarm.name, swarm.initiator) else {
            complete = false;
            continue;
        };
        // The Rust service leaves the initiator empty for a swarm no agent
        // started: it lists under its coordinator.
        let initiator = match &swarm.coordinator {
            Some(coordinator) if initiator.is_empty() => coordinator.clone(),
            _ => initiator,
        };
        // The name becomes a tab name, so it follows the agent-name rule too.
        if !valid_agent(&name) || !valid_agent(&initiator) {
            complete = false;
            continue;
        }
        let mut members: Vec<String> = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for member in swarm.members.iter().flatten() {
            if let Some(member) = views::member_name(member)
                && member != initiator
                && seen.insert(member.clone())
            {
                members.push(member);
            }
        }
        members.sort_by_key(|member| Some(member) != swarm.coordinator.as_ref());
        members.truncate(SWARM_MEMBERS);
        swarms.push(Swarm {
            name,
            initiator,
            members,
            integration: swarm.integration,
        });
    }
    Some((swarms, complete))
}

/// Maximum profile machines read from one `GET /api/status/services` reply.
const PROFILE_MACHINES: usize = 128;

fn decode_machines(response: &[u8]) -> Option<Vec<ProfileMachine>> {
    #[derive(serde::Deserialize, Default)]
    #[serde(default)]
    struct Raw {
        id: Option<String>,
        #[serde(deserialize_with = "lenient")]
        name: Option<String>,
        #[serde(deserialize_with = "lenient")]
        home: Option<bool>,
        #[serde(deserialize_with = "lenient")]
        state: Option<String>,
        #[serde(deserialize_with = "lenient")]
        joined_at: Option<String>,
        #[serde(deserialize_with = "lenient")]
        last_seen: Option<String>,
        #[serde(deserialize_with = "lenient")]
        version: Option<String>,
    }
    if response.len() > RESPONSE_LIMIT || !within_depth(response) {
        return None;
    }
    let document: BTreeMap<String, &RawValue> = serde_json::from_slice(response).ok()?;
    let raw_machines: Vec<&RawValue> =
        serde_json::from_str(document.get("machines")?.get()).ok()?;
    let mut machines = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for entry in raw_machines {
        let Some(raw) = object::<Raw>(entry.get()) else {
            continue;
        };
        let Some(id) = raw.id else {
            continue;
        };
        let machine = Machine {
            id,
            name: raw.name.unwrap_or_default(),
        };
        if !machine.valid() || !seen.insert(machine.id.clone()) {
            continue;
        }
        let version = raw
            .version
            .as_deref()
            .map(str::trim)
            .filter(|version| {
                !version.is_empty()
                    && version.len() <= 64
                    && version.bytes().all(|byte| byte.is_ascii_graphic())
            })
            .map(str::to_owned);
        machines.push(ProfileMachine {
            id: machine.id,
            name: machine.name,
            home: raw.home,
            state: raw
                .state
                .as_deref()
                .map_or(MachineState::Unknown, MachineState::from_wire),
            joined_at: raw.joined_at,
            last_seen: raw.last_seen,
            version,
        });
        if machines.len() == PROFILE_MACHINES {
            break;
        }
    }
    Some(machines)
}

// RawValue skips nested data without the normal Value recursion limit. Bound
// containers before parsing, ignoring bracket characters inside JSON strings.
fn within_depth(response: &[u8]) -> bool {
    let mut depth = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    for &byte in response {
        if quoted {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                quoted = false;
            }
        } else {
            match byte {
                b'"' => quoted = true,
                b'[' | b'{' => {
                    depth += 1;
                    if depth > 128 {
                        return false;
                    }
                }
                b']' | b'}' => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    true
}

/// Whether `name` can name an agent: letters, digits, `_`, `.` and `-`,
/// starting with a letter or digit.
pub fn valid_agent(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

/// Whether `name` can name a new agent: as [`valid_agent`], without a `.`,
/// which tmux takes in no session's name, so such an agent never starts. One
/// that is registered with a `.` is still an agent.
pub fn valid_new_agent(name: &str) -> bool {
    valid_agent(name) && !name.contains('.')
}

// Every false-like configured value means disabled, while an absent
// configured field defaults to true.
fn truthy(value: &RawValue) -> bool {
    let text = value.get().trim_ascii();
    match text.as_bytes()[0] {
        b'n' | b'f' => false,
        b't' => true,
        b'"' => text.len() != 2,
        b'[' | b'{' => !text[1..text.len() - 1].trim_ascii().is_empty(),
        _ => text
            .parse::<serde_json::Number>()
            .ok()
            .and_then(|value| value.as_f64())
            .is_none_or(|value| value != 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The stream does not say whether the agent is online. Its machine has just
    /// reported it, so it is, unless it stopped.
    #[test]
    fn a_pushed_state_says_whether_the_agent_is_online() {
        const REGISTRATION: &str = "019a7b201f007a528b136c4d2e9f0a17";
        for (state, online) in [("unknown", true), ("busy", true), ("offline", false)] {
            let mut snapshot = Snapshot::default();
            let agents = format!(
                r#"{{"items":[{{"name":"worker","registration_id":"{REGISTRATION}","state":"unknown","online":{}}}]}}"#,
                !online
            );
            snapshot.update(agents.as_bytes());
            assert!(snapshot.apply(&profiles::Change::State {
                agent: "worker".into(),
                registration_id: REGISTRATION.into(),
                state: state.into(),
                reason: None,
                since: None,
                issue: None,
            }));
            assert_eq!(snapshot.details["worker"].online, Some(online), "{state}");
        }
    }

    #[test]
    fn swarms_keep_running_groups_with_the_coordinator_first() {
        let mut snapshot = Snapshot::default();
        snapshot.update_swarms(Some(
            br#"{"items":[
            {"name":"fix-7","status":"active","initiator":"lead","coordinator":"fix-7-coordinator",
             "members":["fix-7-coder",{"name":"fix-7-coordinator"},"lead","not an agent","fix-7-coder"]},
            {"name":"old","status":"done","initiator":"lead","coordinator":null,"members":["old-coder"]},
            {"name":"orphan","status":"active","initiator":null,"members":["x"]},
            {"name":"not a tab\tname","status":"active","initiator":"lead","members":["x"]},
            {"name":["mistyped"],"initiator":"lead"}, 7
        ]}"#,
        ));
        assert_eq!(
            snapshot.swarms,
            [Swarm {
                name: "fix-7".into(),
                initiator: "lead".into(),
                members: vec!["fix-7-coordinator".into(), "fix-7-coder".into()],
                ..Default::default()
            }]
        );
        assert!(snapshot.error.is_none());
        let crowd: Vec<String> = (0..100).map(|index| format!("\"m{index}\"")).collect();
        let crowd = format!(
            r#"{{"items":[{{"name":"big","initiator":"lead","members":[{}]}}]}}"#,
            crowd.join(",")
        );
        snapshot.update_swarms(Some(crowd.as_bytes()));
        assert_eq!(snapshot.swarms[0].members.len(), SWARM_MEMBERS);
        snapshot.update_swarms(Some(b"not JSON"));
        assert!(snapshot.swarms.is_empty() && snapshot.error.is_none());
        assert!(!snapshot.swarms_read);
        snapshot.update_swarms(Some(br#"{"items":[{"name":"old","status":"done"}]}"#));
        assert!(snapshot.swarms_read);
        // A running swarm that cannot be listed leaves the answer unknown.
        snapshot.update_swarms(Some(br#"{"items":[{"name":"fix","status":"active"}]}"#));
        assert!(snapshot.swarms.is_empty() && !snapshot.swarms_read);
        snapshot.update_swarms(Some(
            br#"{"items":[{"name":"docs","status":"active","initiator":"",
                "coordinator":"docs-coordinator","members":["docs-coordinator","docs-coder"]}]}"#,
        ));
        assert_eq!(
            snapshot.swarms,
            [Swarm {
                name: "docs".into(),
                initiator: "docs-coordinator".into(),
                members: vec!["docs-coder".into()],
                ..Default::default()
            }]
        );
        assert!(snapshot.swarms_read);
    }

    #[test]
    fn a_running_session_keeps_its_mode_until_the_agent_restarts() {
        use profiles::access::{AgentAccess, Mode};
        let (_, details) = decode(
            br#"{"items":[
            {"name":"switched","mode":"unsandboxed","live_mode":"sandboxed",
             "mode_pending_until_restart":true},
            {"name":"steady","mode":"sandboxed","live_mode":"sandboxed",
             "mode_pending_until_restart":false},
            {"name":"stopped","mode":"unsandboxed","live_mode":null,
             "mode_pending_until_restart":false},
            {"name":"newer","mode":"sandboxed","live_mode":"jailed",
             "mode_pending_until_restart":true},
            {"name":"garbled","mode":"unsandboxed","live_mode":[],
             "mode_pending_until_restart":false},
            {"name":"tagged","mode":"unsandboxed","live_mode":{"unsandboxed":null},
             "mode_pending_until_restart":false},
            {"name":"older","mode":"sandboxed"}
        ]}"#,
        )
        .unwrap();
        let of = |name: &str| details[name].confinement();
        // The pane's files and its shield go by the session that runs.
        assert_eq!(of("switched").now(), Some(Mode::Sandboxed));
        assert_eq!(
            of("switched").waiting(),
            Some((Mode::Sandboxed, Mode::Unsandboxed))
        );
        assert_eq!(of("steady").running(), Some(Mode::Sandboxed));
        assert_eq!(of("steady").waiting(), None);
        // One that does not run has only the mode it starts in.
        for name in ["stopped", "older"] {
            assert_eq!(of(name).running(), None, "{name}");
            assert_eq!(of(name).now(), details[name].mode, "{name}");
            assert_eq!(of(name).waiting(), None, "{name}");
        }
        // A running mode this version does not know is not guessed at.
        assert_eq!(details["newer"].live_mode, Some(Mode::Unknown));
        assert_eq!(of("newer").running(), None);
        assert_eq!(of("newer").waiting(), None);
        // Its files are handed over as to a sandboxed session, as are those
        // of one whose change waits with no running mode named.
        let unsure = profiles::access::Confinement {
            next: Some(Mode::Unsandboxed),
            live: Some(Mode::Unknown),
            pending: true,
        };
        assert_eq!(unsure.now(), Some(Mode::Unsandboxed));
        assert_eq!(unsure.for_files(), Some(Mode::Sandboxed));
        let unnamed = profiles::access::Confinement {
            live: None,
            ..unsure
        };
        assert_eq!(unnamed.for_files(), Some(Mode::Sandboxed));
        assert_eq!(of("switched").for_files(), Some(Mode::Sandboxed));
        assert_eq!(of("stopped").for_files(), Some(Mode::Unsandboxed));
        // A running mode that can't be read is one not known, not a session
        // that does not run.
        // Nor is an object that names a mode read as that mode.
        for name in ["garbled", "tagged"] {
            assert_eq!(details[name].live_mode, Some(Mode::Unknown), "{name}");
            assert_eq!(of(name).for_files(), Some(Mode::Sandboxed), "{name}");
        }
        // A change that waits is said even when what runs is not known.
        assert_eq!(of("newer").waiting_unseen(), Some(Mode::Sandboxed));
        assert_eq!(unnamed.waiting_unseen(), Some(Mode::Unsandboxed));
        assert_eq!(of("switched").waiting_unseen(), None);
        assert_eq!(of("stopped").waiting_unseen(), None);

        // An access record carries the same three, read as leniently.
        let record: AgentAccess = serde_json::from_str(
            r#"{"mode":"sandboxed","live_mode":"unsandboxed","mode_pending_until_restart":true}"#,
        )
        .unwrap();
        assert_eq!(
            record.confinement().waiting(),
            Some((Mode::Unsandboxed, Mode::Sandboxed))
        );
        let record: AgentAccess = serde_json::from_str(
            r#"{"mode":"sandboxed","live_mode":7,"mode_pending_until_restart":"yes"}"#,
        )
        .unwrap();
        assert_eq!(record.live_mode, Some(Mode::Unknown));
        assert_eq!(record.confinement().now(), Some(Mode::Sandboxed));
        assert_eq!(record.confinement().waiting(), None);
    }

    #[test]
    fn machine_identity_compares_full_64_hex_ids_not_names_or_prefixes() {
        let local_id = "a".repeat(64);
        let prefix_match = format!("{}b", "a".repeat(63));
        let local = profiles::Identity {
            profile_id: "profile-a".into(),
            installation_id: local_id.clone(),
            lifecycle_id: local_id.clone(),
        };
        let same_id_different_name = Machine {
            id: local_id,
            name: "renamed-host".into(),
        };
        assert!(!same_id_different_name.is_remote(&local));
        assert_eq!(same_id_different_name.remote_profile(&local), None);

        let near_match_same_name = Machine {
            id: prefix_match,
            name: "renamed-host".into(),
        };
        assert!(near_match_same_name.is_remote(&local));
        assert_eq!(
            near_match_same_name.remote_profile(&local).as_deref(),
            Some("profile-a")
        );
    }
}

#[cfg(test)]
mod perf_r2;
