//! Connection-owned live rosters. Views retain their originating observations;
//! authored reports and historical timelines never write into current state.

use std::{
    cell::RefCell,
    collections::HashMap,
    rc::{Rc, Weak},
    sync::atomic::{AtomicU64, Ordering},
};

use agent_interface_roster::{
    Snapshot,
    profiles::{
        Connection, ConnectionKey, Identity,
        runs::{Run, Runs},
    },
};
use futures::{StreamExt, channel::mpsc};
use gpui::{App, BorrowAppContext, Global, Task};

/// How an agent is doing, as Agent Backbone reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentState {
    NeedsYou,
    Blocked,
    Working,
    Starting,
    Idle,
    Offline,
    Unavailable,
    Unknown,
}

impl AgentState {
    /// Preserve reported states while sharing their visual categories.
    pub fn from_runtime(state: &str) -> Self {
        match state {
            "waiting_for_human" => Self::NeedsYou,
            "blocked" => Self::Blocked,
            "busy" => Self::Working,
            "starting" => Self::Starting,
            "idle" | "running" => Self::Idle,
            "offline" => Self::Offline,
            _ => Self::Unknown,
        }
    }

    pub fn online(self) -> bool {
        matches!(
            self,
            Self::Working | Self::Starting | Self::NeedsYou | Self::Blocked | Self::Idle
        )
    }

    pub fn needs_you(self) -> bool {
        matches!(self, Self::NeedsYou | Self::Blocked)
    }

    pub fn working(self) -> bool {
        matches!(self, Self::Working | Self::Starting)
    }

    /// The short word shown beside a working or needs-you agent.
    pub fn word(self) -> &'static str {
        match self {
            Self::NeedsYou => "needs you",
            Self::Blocked => "blocked",
            Self::Working => "working",
            Self::Starting => "starting",
            Self::Idle => "idle",
            Self::Offline => "offline",
            Self::Unavailable => "status unavailable",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Status {
    pub state: AgentState,
    pub online: bool,
    /// True when Backbone marked a non-offline state as `state_source: "stale"`.
    pub stale: bool,
    /// Sanitized evidence explaining why the state is stale (e.g. report age).
    pub stale_reason: Option<String>,
    pub label: String,
    pub since: Option<f64>,
    pub reason: Option<String>,
    /// What it waits on and how many runs it has, when the service says.
    pub line: Option<String>,
    /// This agent's nonzero background run counts beside its sidebar name.
    pub sidebar_runs: Option<agent_interface_roster::Background>,
    /// Why its deliveries are held, when the service says they are.
    pub held: Option<&'static str>,
    /// Its own restart while it is under way.
    pub restart: Option<agent_interface_roster::Restart>,
    /// The CLI it runs in, as the service names it.
    pub runtime: Option<String>,
    /// How it is confined, when the service says.
    pub mode: Option<agent_interface_roster::profiles::access::Mode>,
}

impl Status {
    pub fn new(state: AgentState) -> Self {
        Self {
            state,
            online: state.online(),
            stale: false,
            stale_reason: None,
            label: state.word().into(),
            since: None,
            reason: None,
            line: None,
            sidebar_runs: None,
            held: None,
            restart: None,
            runtime: None,
            mode: None,
        }
    }

    pub fn from_stale(state: AgentState, state_source: Option<&str>, evidence: &[String]) -> Self {
        let mut status = Self::new(state);
        if draws_evidence(state_source, state) {
            status.stale = true;
            status.stale_reason = stale_note(evidence);
            status.label = if state == AgentState::Unknown {
                "stale".into()
            } else {
                format!("{} · stale", status.label)
            };
        }
        status
    }

    /// How many runs an idle or stale agent waits on, when it has any: the
    /// sidebar shows it waiting on them, not idle or unknown.
    pub fn waiting_on_runs(&self) -> Option<u64> {
        (self.state == AgentState::Idle || self.stale)
            .then_some(self.sidebar_runs?)
            .map(|runs| runs.running.saturating_add(runs.queued))
    }

    pub fn rank(&self) -> u8 {
        match self.state {
            AgentState::NeedsYou | AgentState::Blocked => 0,
            AgentState::Working | AgentState::Starting => 1,
            AgentState::Offline => 3,
            _ => 2,
        }
    }
}

/// Choose the most informative single-line stale evidence entry, if any.
pub(super) fn stale_note(evidence: &[String]) -> Option<String> {
    let cleaned: Vec<String> = evidence
        .iter()
        .map(|entry| agent_interface_roster::profiles::setup::one_line(entry))
        .filter(|entry| !entry.is_empty())
        .collect();
    cleaned
        .iter()
        .find(|entry| {
            let lower = entry.to_ascii_lowercase();
            lower.contains("ago")
                || lower.contains("stale")
                || lower.contains("report")
                || lower.contains("machine")
        })
        .or_else(|| cleaned.first())
        .cloned()
}

/// An agent's active runs, as the agents panel shows them: its reviews
/// and the other runs that have a view under it. An agent with other runs
/// only, none with a view, has none.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Activity {
    /// Each active review, and each other run with a view.
    pub reviews: Vec<super::agent_groups::Review>,
}

struct Current {
    snapshot: Option<Snapshot>,
    statuses: HashMap<String, Rc<Status>>,
    /// The registered names, sorted, once asked for; cleared when the
    /// agents change.
    names: Option<Rc<[String]>>,
    active: Option<Rc<HashMap<String, AgentState>>>,
    unknown: Rc<Status>,
    unavailable: Rc<Status>,
    /// Background runs from the profile's book.
    runs: Runs,
    /// Active runs by the name of the agent that started them.
    activity: HashMap<String, Rc<Activity>>,
    /// The profile's running and queued runs together, when it has any.
    background: Option<gpui::SharedString>,
    /// The offline machines' labels as last drawn, with their last-seen ages.
    offline_tick: Vec<String>,
    /// Stage wording as of the latest poll, including elapsed time.
    swarm_labels: HashMap<String, gpui::SharedString>,
    /// Window `[computed_at, next_change)` over which `swarm_labels` remains valid
    /// while `snapshot.swarms` and `snapshot.error` stay unchanged.
    swarm_labels_window: Option<(
        chrono::DateTime<chrono::Utc>,
        Option<chrono::DateTime<chrono::Utc>>,
    )>,
    /// Whether the newest failure was a read that could not be made, not a
    /// refusal.
    not_answering: bool,
    /// What the roster last said about not answering, with the age it gave.
    said: Option<String>,
    /// Monotonic revision bumped whenever observable state changes.
    revision: u64,
    /// Monotonic counter bumped on every applied roster observation, even when
    /// visually identical, so hidden terminals still observe newer `observed_at`
    /// timestamps for restart reconciliation.
    observed_seq: u64,
}

impl Current {
    /// Whether the roster is reported unavailable, as the status bar totals
    /// and every state then show it.
    fn reported_unavailable(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.error.is_some())
    }
}

impl Default for Current {
    fn default() -> Self {
        Self {
            snapshot: None,
            statuses: HashMap::new(),
            names: None,
            active: None,
            unknown: Rc::new(Status::new(AgentState::Unknown)),
            unavailable: Rc::new(Status::new(AgentState::Unavailable)),
            runs: Runs::default(),
            activity: HashMap::new(),
            background: None,
            offline_tick: Vec::new(),
            swarm_labels: HashMap::new(),
            swarm_labels_window: None,
            not_answering: false,
            said: None,
            revision: 1,
            observed_seq: 0,
        }
    }
}

/// The non-zero ones of `{n} running` and `{n} queued`, joined by `separator`.
pub(super) fn counted(running: u64, queued: u64, separator: &str) -> Option<String> {
    let parts: Vec<String> = [(running, "running"), (queued, "queued")]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, word)| format!("{count} {word}"))
        .collect();
    (!parts.is_empty()).then(|| parts.join(separator))
}

/// The line under an agent's state: what it waits on, then its run counts.
fn waits_and_runs(details: &agent_interface_roster::AgentDetails) -> Option<String> {
    let waiting = details.waiting.as_ref().map(|waiting| {
        let agent = waiting.on_agent.as_ref().map(|agent| format!(" {agent}"));
        format!("waits on {}{}", waiting.on, agent.unwrap_or_default())
    });
    let runs = details
        .background
        .and_then(|b| counted(b.running, b.queued, ", "));
    match (waiting, runs) {
        (Some(waiting), Some(runs)) => Some(format!("{waiting} · {runs}")),
        (waiting, runs) => waiting.or(runs),
    }
}

/// What holds an agent's terminal deliveries and how many wait, or `None`
/// when nothing waits. `delivery` is whether a delivery could go to it now,
/// as a code, which only an agent's inspection carries. The service sends changes within one of
/// its agent-monitor passes, so this can trail the queue by about a minute.
pub(super) fn deliveries(
    held: Option<&agent_interface_roster::HeldQueue>,
    queued: u64,
    delivery: Option<&str>,
) -> Option<String> {
    let waiting = (queued > 0).then(|| format!("{queued} waiting"));
    let Some(held) = held else {
        // Only codes are matched, never the service's sentences; an
        // unknown one gives no reason.
        let why = match delivery {
            Some("settling") => " · it has just gone idle",
            Some("human_typing") => " · someone is typing",
            Some("human_reading") => " · someone is reading its terminal",
            Some("unattended_copy_mode") => " · its terminal is in copy mode",
            Some("agent_working") => " · it is working",
            Some("waiting_for_human") => " · it is waiting for a person",
            Some("offline") => " · it is offline",
            _ => "",
        };
        return waiting.map(|waiting| format!("{waiting}{why}"));
    };
    // The held one waits too.
    let waiting = queued.max(1);
    Some(match held.reason.as_deref() {
        Some("uncertain_delivery") => {
            format!(
                "Deliveries held: a message may still be in the original terminal · {waiting} waiting"
            )
        }
        _ => format!("Deliveries are held · {waiting} waiting"),
    })
}

/// Why a navigation row's deliveries are held, as its tooltip says, or
/// `None` when nothing holds them.
pub(super) fn row_held(held: Option<&agent_interface_roster::HeldQueue>) -> Option<&'static str> {
    Some(match held?.reason.as_deref() {
        Some("uncertain_delivery") => {
            "deliveries held: a message may still be in the original terminal"
        }
        _ => "deliveries are held",
    })
}

/// Who a review asked, as its row shows it: its model, else its CLI, else
/// the run's label, with its effort apart.
fn review(run: &Run) -> super::agent_groups::Review {
    let review = run.review.as_ref();
    super::agent_groups::Review {
        reviewer: review
            .and_then(|review| review.model.clone().or_else(|| review.runtime.clone()))
            .unwrap_or_else(|| run.label.clone()),
        effort: review.and_then(|review| review.effort.clone()),
        running: run.state == "running",
        review: run.kind == "review",
        view: run.view().map(str::to_owned),
    }
}

/// Each agent with active runs, and its reviews.
fn activity(runs: &Runs) -> HashMap<String, Rc<Activity>> {
    let mut started: HashMap<&str, Vec<&Run>> = HashMap::new();
    // A stale list is no longer what runs.
    for run in runs.active().iter().filter(|_| !runs.stale) {
        if let Some(agent) = run.agent.as_deref() {
            started.entry(agent).or_default().push(run);
        }
    }
    started
        .into_iter()
        .map(|(agent, runs)| {
            let reviews = runs
                .into_iter()
                // Other runs show only when they can be watched.
                .filter(|run| run.kind == "review" || run.view().is_some())
                .map(review)
                .collect();
            (agent.to_owned(), Rc::new(Activity { reviews }))
        })
        .collect()
}

/// How long failed reads keep showing the last roster before it is reported
/// as unavailable.
pub(super) const TOLERANCE: std::time::Duration = std::time::Duration::from_secs(30);

/// What the person reads while Backbone does not answer, with how old the
/// last good read is, when there was one.
pub(super) fn not_answering(read: Option<std::time::Instant>) -> String {
    match read {
        Some(read) => format!(
            "Agent Backbone is not answering · last read {} ago",
            super::views::ago_now(read.elapsed().as_secs_f64())
        ),
        None => "Agent Backbone is not answering".into(),
    }
}

/// Build one agent's drawn status from its runtime state and optional details.
fn build_status(value: &str, details: Option<&agent_interface_roster::AgentDetails>) -> Status {
    let mut status = Status::new(AgentState::from_runtime(value));
    if let Some(details) = details {
        status.since = details.state_since;
        status.runtime = details.runtime.clone();
        status.mode = details.mode;
        if status.state == AgentState::Unknown {
            status.online = details.online.unwrap_or(false);
        }
        status.reason = details.reason.clone();
        let suffix = if status.state.needs_you() {
            details.reason.clone()
        } else if status.state.working() {
            details.current_issue.map(|issue| format!("#{issue}"))
        } else {
            None
        };
        if let Some(suffix) = suffix.filter(|s| !s.is_empty()) {
            status.label = format!("{} · {suffix}", status.state.word());
        }
        if draws_evidence(details.state_source.as_deref(), status.state) {
            status.stale = true;
            status.stale_reason = stale_note(&details.evidence);
            status.label = if status.state == AgentState::Unknown {
                "stale".into()
            } else {
                format!("{} · stale", status.label)
            };
        }
        status.sidebar_runs = details.background.filter(|counts| {
            status.state != AgentState::Offline && (counts.running > 0 || counts.queued > 0)
        });
        status.line = match (waits_and_runs(details), status.stale_reason.as_ref()) {
            (Some(line), Some(stale)) => Some(format!("{line} · {stale}")),
            (Some(line), None) => Some(line),
            (None, Some(stale)) => Some(stale.clone()),
            (None, None) => None,
        };
        status.held = row_held(details.held_queue.as_ref());
        status.restart = details.restart.clone();
    }
    status
}

/// Clones share the same current observation, including across native windows.
#[derive(Clone, Default)]
pub(super) struct LiveAgents(Rc<Source>);

impl LiveAgents {
    /// Stable per-source identifier for cache keys across workspace switches.
    pub fn source_id(&self) -> u64 {
        self.0.id
    }

    /// Monotonic revision bumped whenever observable roster state changes.
    pub fn revision(&self) -> u64 {
        self.0.current.borrow().revision
    }

    /// Monotonic observation counter bumped on every applied roster poll,
    /// including unchanged offline polls with a newer `observed_at`.
    pub fn observed_seq(&self) -> u64 {
        self.0.current.borrow().observed_seq
    }
    /// A missing observation cannot establish that a saved attachment is an ordinary session.
    pub fn registered(&self, name: &str) -> Option<bool> {
        let current = self.0.current.borrow();
        current.snapshot.as_ref().filter(|s| s.error.is_none())?;
        Some(current.statuses.contains_key(name))
    }

    /// The registered agents' names, sorted; none until a roster read
    /// without an error.
    pub fn names(&self) -> Option<Rc<[String]>> {
        let mut current = self.0.current.borrow_mut();
        current.snapshot.as_ref().filter(|s| s.error.is_none())?;
        if current.names.is_none() {
            let mut names: Vec<String> = current.statuses.keys().cloned().collect();
            names.sort();
            current.names = Some(names.into());
        }
        current.names.clone()
    }

    pub fn get(&self, name: &str) -> Rc<Status> {
        let current = self.0.current.borrow();
        if name.is_empty() {
            return current.unknown.clone();
        }
        if current
            .snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.error.is_some())
        {
            return current.unavailable.clone();
        }
        current
            .statuses
            .get(name)
            .cloned()
            .unwrap_or_else(|| current.unknown.clone())
    }

    /// Whether `name` is missing from a roster that was read: its newest
    /// read succeeded, is still fresh, and does not list it. Not so before
    /// any read, while the roster cannot be read, or from a cached read
    /// past its tolerance.
    pub fn absent(&self, name: &str) -> bool {
        let current = self.0.current.borrow();
        current.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.error.is_none()
                && snapshot
                    .observed_at
                    .is_some_and(|read| read.elapsed() < TOLERANCE)
                && !snapshot.states.contains_key(name)
        })
    }

    /// The hosting machine from the current profile observation.
    pub fn machine(&self, name: &str) -> Option<agent_interface_roster::Machine> {
        let current = self.0.current.borrow();
        let snapshot = current.snapshot.as_ref().filter(|s| s.error.is_none())?;
        snapshot.details.get(name)?.machine.clone()
    }

    /// The durable registration ID from the current profile observation.
    pub fn registration_id(&self, name: &str) -> Option<String> {
        let current = self.0.current.borrow();
        let snapshot = current.snapshot.as_ref().filter(|s| s.error.is_none())?;
        snapshot.details.get(name)?.registration_id.clone()
    }

    /// Whether the agent's clean browser is recorded open: none while no
    /// current observation is read, so an unread or failed read never
    /// reads as closed.
    pub fn browser_open(&self, name: &str) -> Option<bool> {
        let current = self.0.current.borrow();
        let snapshot = current.snapshot.as_ref().filter(|s| s.error.is_none())?;
        Some(
            snapshot
                .details
                .get(name)
                .and_then(|details| details.browser.as_ref())
                .is_some_and(|browser| browser.open),
        )
    }

    /// Every agent's clean browser on record, by agent; none while no
    /// current observation is read.
    pub fn browsers(&self) -> Option<Vec<(String, agent_interface_roster::AgentBrowserLink)>> {
        let current = self.0.current.borrow();
        let snapshot = current.snapshot.as_ref().filter(|s| s.error.is_none())?;
        Some(
            snapshot
                .details
                .iter()
                .filter_map(|(name, details)| Some((name.clone(), details.browser.clone()?)))
                .collect(),
        )
    }

    /// Whether the agent, listed in the current observation, runs on the
    /// connected machine as it records, or on no machine it names; false
    /// while none is read and for an agent it does not list.
    pub fn runs_here(&self, name: &str) -> bool {
        let Some(local) = self
            .0
            .origin
            .as_ref()
            .map(|origin| origin.installation_id.as_str())
        else {
            return false;
        };
        let current = self.0.current.borrow();
        current
            .snapshot
            .as_ref()
            .filter(|s| s.error.is_none())
            .and_then(|snapshot| snapshot.details.get(name))
            .is_some_and(|details| {
                details
                    .machine
                    .as_ref()
                    .is_none_or(|machine| machine.id == local)
            })
    }

    /// The profile this roster is read from.
    pub fn profile_id(&self) -> Option<&str> {
        self.0
            .origin
            .as_ref()
            .map(|origin| origin.profile_id.as_str())
    }

    /// The connected local machine's full ID for this profile source.
    pub fn local_machine_id(&self) -> Option<String> {
        self.0
            .origin
            .as_ref()
            .map(|origin| origin.installation_id.clone())
    }

    /// Profile machines from `GET /api/status/services` and whether that list was read.
    pub fn machines(&self) -> (Vec<agent_interface_roster::ProfileMachine>, bool) {
        let current = self.0.current.borrow();
        match current.snapshot.as_ref().filter(|s| s.error.is_none()) {
            Some(snapshot) => (snapshot.machines.clone(), snapshot.machines_read),
            None => (Vec::new(), false),
        }
    }

    /// Best display name for `machine`, preferring the latest name from
    /// `GET /api/status/services` over the agent's own cached name.
    pub fn machine_display_name(&self, machine: &agent_interface_roster::Machine) -> String {
        let current = self.0.current.borrow();
        let from_services = current
            .snapshot
            .as_ref()
            .filter(|s| s.error.is_none())
            .and_then(|snapshot| {
                snapshot
                    .machines
                    .iter()
                    .find(|entry| entry.id == machine.id)
                    .map(|entry| entry.name.as_str())
                    .filter(|name| !name.trim().is_empty())
            });
        super::agent_groups::machine_display_name(
            from_services.unwrap_or(&machine.name),
            &machine.id,
        )
    }

    /// Whether this profile spans more than one machine, considering both
    /// `GET /api/status/services` and the provided/current agents.
    pub fn is_multi_machine(&self, members: &[agent_interface_roster::views::Member]) -> bool {
        let Some(local) = self.local_machine_id() else {
            return false;
        };
        let is_remote = |id: &str| local != id;
        let (machines, _) = self.machines();
        if machines.iter().any(|machine| is_remote(&machine.id)) {
            return true;
        }
        if members.iter().any(|member| {
            member
                .machine
                .as_ref()
                .is_some_and(|machine| is_remote(&machine.id))
        }) {
            return true;
        }
        let current = self.0.current.borrow();
        current
            .snapshot
            .as_ref()
            .filter(|s| s.error.is_none())
            .is_some_and(|snapshot| {
                snapshot.details.values().any(|details| {
                    details
                        .machine
                        .as_ref()
                        .is_some_and(|machine| is_remote(&machine.id))
                })
            })
    }

    /// The folders the newest observation's agents work in.
    pub fn folders(&self) -> Vec<std::path::PathBuf> {
        let current = self.0.current.borrow();
        let Some(snapshot) = &current.snapshot else {
            return Vec::new();
        };
        snapshot
            .details
            .values()
            .filter_map(|details| details.dir.as_deref())
            .filter(|dir| !dir.is_empty())
            .map(std::path::PathBuf::from)
            .collect()
    }

    pub fn active(&self) -> Option<Rc<HashMap<String, AgentState>>> {
        self.0.current.borrow().active.clone()
    }

    pub fn swarm_label(&self, name: &str) -> Option<gpui::SharedString> {
        self.0.current.borrow().swarm_labels.get(name).cloned()
    }

    /// Running swarms from the newest observation.
    pub fn swarms(&self) -> Vec<agent_interface_roster::Swarm> {
        let current = self.0.current.borrow();
        current
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.swarms.clone())
            .unwrap_or_default()
    }

    /// Running swarms when the newest observation read them; `None` while
    /// that answer is unknown, so a failed read never looks like a finish.
    pub fn read_swarms(&self) -> Option<Vec<agent_interface_roster::Swarm>> {
        let current = self.0.current.borrow();
        let snapshot = current.snapshot.as_ref()?;
        (snapshot.error.is_none() && snapshot.swarms_read).then(|| snapshot.swarms.clone())
    }

    pub fn observed(&self) -> bool {
        self.0.current.borrow().snapshot.is_some()
    }

    /// Whether the roster is reported unavailable because Backbone did not
    /// answer, rather than because it refused the read.
    pub fn not_answering(&self) -> bool {
        let current = self.0.current.borrow();
        current.not_answering && current.reported_unavailable()
    }

    /// When the roster shown was read, if it has been.
    pub fn observed_at(&self) -> Option<std::time::Instant> {
        self.0
            .current
            .borrow()
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.observed_at)
    }

    /// The background runs of the agent with this registration. While the
    /// roster is reported unavailable, its active runs are not shown as
    /// current; those that ended stay.
    pub fn runs_of(&self, registration: &str) -> Runs {
        let current = self.0.current.borrow();
        let mut runs = current.runs.of(registration);
        if current.reported_unavailable() {
            runs.clear_active();
        }
        runs
    }

    /// The active runs of the agent with this name, when it has any and the
    /// roster is not reported unavailable.
    pub fn activity(&self, name: &str) -> Option<Rc<Activity>> {
        let current = self.0.current.borrow();
        if current.reported_unavailable() {
            return None;
        }
        current.activity.get(name).cloned()
    }

    /// Agents of the roster that are offline but still have active reviews,
    /// which sit under them in the agents panel; none while the roster is
    /// reported unavailable.
    pub fn offline_with_reviews(&self) -> Vec<String> {
        let current = self.0.current.borrow();
        if current.reported_unavailable() {
            return Vec::new();
        }
        current
            .activity
            .iter()
            .filter(|(name, activity)| {
                !activity.reviews.is_empty()
                    && current
                        .statuses
                        .get(*name)
                        .is_some_and(|status| status.state == AgentState::Offline)
            })
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// The owner's presence on this profile; none from a service without
    /// presence or while the roster is stale.
    pub fn presence(&self) -> Option<agent_interface_roster::profiles::presence::Presence> {
        let current = self.0.current.borrow();
        current
            .snapshot
            .as_ref()
            .filter(|snapshot| snapshot.error.is_none())
            .and_then(|snapshot| snapshot.presence.clone())
    }

    /// The profile's running and queued runs together, as `1 running · 2
    /// queued`; none when it has none or its roster is unavailable.
    pub fn background(&self) -> Option<gpui::SharedString> {
        self.0.current.borrow().background.clone()
    }

    /// A missed read is not yet an outage: the last roster stays shown while
    /// the worker retries, so a slow provider does not flicker.
    pub fn update(&self, mut snapshot: Snapshot) -> bool {
        if snapshot
            .observed_at
            .is_some_and(|read| read.elapsed() < TOLERANCE)
        {
            // A failed read carries the last good roster, which may be newer
            // than the one shown when an unread success was replaced.
            snapshot.error = None;
        }
        self.replace(snapshot)
    }

    fn replace(&self, snapshot: Snapshot) -> bool {
        self.replace_at(snapshot, chrono::Utc::now())
    }

    fn replace_at(&self, mut snapshot: Snapshot, now: chrono::DateTime<chrono::Utc>) -> bool {
        // For online agents Backbone supplies the read time, not the time of
        // a state transition. Only offline timestamps have presentation meaning.
        // Normalizing here also preserves retained painting on unchanged polls.
        for (name, details) in &mut snapshot.details {
            if snapshot
                .states
                .get(name)
                .is_none_or(|state| state != "offline")
            {
                details.state_since = None;
            }
        }
        // Each offline machine's label as drawn, whose last-seen age moves
        // on while the roster stays: compared on each read, it changes only
        // when one of them reads otherwise.
        let offline_tick: Vec<String> = snapshot
            .machines
            .iter()
            .filter(|machine| {
                snapshot.error.is_none()
                    && machine.state == agent_interface_roster::MachineState::Offline
                    && machine.last_seen.is_some()
            })
            .map(|machine| {
                super::agent_groups::MachinePresence::Offline {
                    last_seen: machine.last_seen.clone(),
                }
                .label()
            })
            .collect();
        let mut guard = self.0.current.borrow_mut();
        let current = &mut *guard;
        let swarms_changed = current
            .snapshot
            .as_ref()
            .is_none_or(|old| old.swarms != snapshot.swarms);
        let error_changed = current
            .snapshot
            .as_ref()
            .is_none_or(|old| old.error != snapshot.error);
        let swarm_window_valid = !swarms_changed
            && !error_changed
            && current.swarm_labels_window.is_some_and(|(at, next_roll)| {
                now >= at && next_roll.is_none_or(|roll| now < roll)
            });
        let swarm_labels_changed = if swarm_window_valid {
            false
        } else {
            let mut next_roll: Option<chrono::DateTime<chrono::Utc>> = None;
            let swarm_labels: HashMap<String, gpui::SharedString> = if snapshot.error.is_none() {
                let mut labels = HashMap::with_capacity(snapshot.swarms.len());
                for swarm in &snapshot.swarms {
                    let Some(stage) = swarm.integration.as_ref() else {
                        continue;
                    };
                    if let Some(roll) = super::swarm_stage::next_change(stage, now) {
                        next_roll = Some(match next_roll {
                            Some(existing) => existing.min(roll),
                            None => roll,
                        });
                    }
                    labels.insert(
                        swarm.name.clone(),
                        super::swarm_stage::label(stage, now).into(),
                    );
                }
                labels
            } else {
                HashMap::new()
            };
            let diff = current.swarm_labels != swarm_labels;
            current.swarm_labels = swarm_labels;
            current.swarm_labels_window = Some((now, next_roll));
            diff
        };
        let tick_changed = current.offline_tick != offline_tick || swarm_labels_changed;
        current.offline_tick = offline_tick;
        let agents_changed = current
            .snapshot
            .as_ref()
            .is_none_or(|old| old.states != snapshot.states || !details_alike(old, &snapshot));
        let machines_changed = current.snapshot.as_ref().is_none_or(|old| {
            old.machines_read != snapshot.machines_read || !machines_alike(old, &snapshot)
        });
        let presence_changed = current
            .snapshot
            .as_ref()
            .is_none_or(|old| old.presence != snapshot.presence);
        let changed = agents_changed
            || error_changed
            || swarms_changed
            || machines_changed
            || presence_changed;
        if agents_changed || error_changed {
            let mut active_dirty = false;
            if agents_changed {
                current.names = None;
                if let Some(old) = current.snapshot.as_ref() {
                    // Incrementally diff against the previous observation so a 1-agent
                    // update only rebuilds that agent's Rc<Status>.
                    current.statuses.retain(|name, status| {
                        let keep = snapshot.states.contains_key(name);
                        if !keep && status.state != AgentState::Offline {
                            active_dirty = true;
                        }
                        keep
                    });
                    for (name, value) in &snapshot.states {
                        let same_agent = old.states.get(name) == Some(value)
                            && match (old.details.get(name), snapshot.details.get(name)) {
                                (None, None) => true,
                                (Some(a), Some(b)) => {
                                    drawn_details_alike(a, Some(value), b, Some(value))
                                }
                                _ => false,
                            }
                            && current.statuses.contains_key(name);
                        if same_agent {
                            continue;
                        }
                        let status = build_status(value, snapshot.details.get(name));
                        let prev_state = current.statuses.get(name).map(|s| s.state);
                        if prev_state != Some(status.state) {
                            active_dirty = true;
                        }
                        current.statuses.insert(name.clone(), Rc::new(status));
                    }
                } else {
                    current.statuses = snapshot
                        .states
                        .iter()
                        .map(|(name, value)| {
                            (
                                name.clone(),
                                Rc::new(build_status(value, snapshot.details.get(name))),
                            )
                        })
                        .collect();
                    active_dirty = true;
                }
            }
            let (running, queued) = snapshot
                .details
                .values()
                .filter_map(|details| details.background)
                .fold((0u64, 0u64), |(running, queued), counts| {
                    (
                        running.saturating_add(counts.running),
                        queued.saturating_add(counts.queued),
                    )
                });
            current.background = counted(running, queued, " · ")
                .filter(|_| snapshot.error.is_none())
                .map(Into::into);
            if snapshot.error.is_some() {
                current.active = None;
            } else if current.active.is_none() {
                current.active = Some(Rc::new(
                    current
                        .statuses
                        .iter()
                        .filter(|(_, status)| status.state != AgentState::Offline)
                        .map(|(name, status)| (name.clone(), status.state))
                        .collect(),
                ));
            } else if active_dirty {
                let active_rc = current.active.as_mut().expect("checked is_some");
                let active_map = Rc::make_mut(active_rc);
                active_map.retain(|name, _| {
                    current
                        .statuses
                        .get(name)
                        .is_some_and(|status| status.state != AgentState::Offline)
                });
                for (name, status) in &current.statuses {
                    if status.state != AgentState::Offline
                        && active_map.get(name) != Some(&status.state)
                    {
                        active_map.insert(name.clone(), status.state);
                    }
                }
            }
        }
        let any_change = changed || tick_changed;
        if any_change {
            current.revision = current.revision.wrapping_add(1);
        }
        current.observed_seq = current.observed_seq.wrapping_add(1);
        current.snapshot = Some(snapshot);
        any_change
    }
}

/// Whether an agent's evidence is drawn: as the note of a stale state,
/// which an offline agent does not show.
pub(super) fn draws_evidence(state_source: Option<&str>, state: AgentState) -> bool {
    state_source == Some("stale") && state != AgentState::Offline
}

/// Where a state came from and its evidence, as drawn: "stale" with the
/// one note [`stale_note`] shows when [`draws_evidence`], else nothing,
/// since neither push nor pull nor the evidence's ticking hook age shows.
pub(super) fn drawn_evidence(
    state_source: Option<&str>,
    state: AgentState,
    evidence: &[String],
) -> (Option<String>, Vec<String>) {
    if draws_evidence(state_source, state) {
        (
            Some("stale".into()),
            stale_note(evidence).into_iter().collect(),
        )
    } else {
        (None, Vec::new())
    }
}

/// Whether two agent details draw identically in their respective states,
/// avoiding clones on the common non-stale and unchanged-evidence paths.
fn drawn_details_alike(
    a: &agent_interface_roster::AgentDetails,
    a_state: Option<&String>,
    b: &agent_interface_roster::AgentDetails,
    b_state: Option<&String>,
) -> bool {
    let agent_interface_roster::AgentDetails {
        registration_id: a_registration_id,
        machine: a_machine,
        online: a_online,
        runtime: a_runtime,
        mode: a_mode,
        model: a_model,
        model_source: a_model_source,
        reason: a_reason,
        state_source: a_state_source,
        evidence: a_evidence,
        current_issue: a_current_issue,
        state_since: a_state_since,
        waiting: a_waiting,
        background: a_background,
        dir: a_dir,
        held_queue: a_held_queue,
        queued: a_queued,
        restart: a_restart,
        browser: a_browser,
    } = a;
    let agent_interface_roster::AgentDetails {
        registration_id: b_registration_id,
        machine: b_machine,
        online: b_online,
        runtime: b_runtime,
        mode: b_mode,
        model: b_model,
        model_source: b_model_source,
        reason: b_reason,
        state_source: b_state_source,
        evidence: b_evidence,
        current_issue: b_current_issue,
        state_since: b_state_since,
        waiting: b_waiting,
        background: b_background,
        dir: b_dir,
        held_queue: b_held_queue,
        queued: b_queued,
        restart: b_restart,
        browser: b_browser,
    } = b;
    if !(a_registration_id == b_registration_id
        && a_machine == b_machine
        && a_online == b_online
        && a_runtime == b_runtime
        && a_mode == b_mode
        && a_model == b_model
        && a_model_source == b_model_source
        && a_reason == b_reason
        && a_current_issue == b_current_issue
        && a_state_since == b_state_since
        && a_waiting == b_waiting
        && a_background == b_background
        && a_dir == b_dir
        && a_held_queue == b_held_queue
        && a_queued == b_queued
        && a_restart == b_restart
        && a_browser == b_browser)
    {
        return false;
    }
    let a_state = a_state.map_or(AgentState::Unknown, |state| AgentState::from_runtime(state));
    let b_state = b_state.map_or(AgentState::Unknown, |state| AgentState::from_runtime(state));
    let a_stale = draws_evidence(a_state_source.as_deref(), a_state);
    let b_stale = draws_evidence(b_state_source.as_deref(), b_state);
    if a_stale != b_stale {
        return false;
    }
    if !a_stale {
        return true;
    }
    a_evidence == b_evidence || stale_note(a_evidence) == stale_note(b_evidence)
}

/// Whether two machines draw identically: when a machine was last seen shows
/// only while it is offline, so a heartbeat while online or unknown changes
/// nothing.
fn drawn_machine_alike(
    a: &agent_interface_roster::ProfileMachine,
    b: &agent_interface_roster::ProfileMachine,
) -> bool {
    let agent_interface_roster::ProfileMachine {
        id: a_id,
        name: a_name,
        home: a_home,
        state: a_state,
        joined_at: a_joined_at,
        last_seen: a_last_seen,
    } = a;
    let agent_interface_roster::ProfileMachine {
        id: b_id,
        name: b_name,
        home: b_home,
        state: b_state,
        joined_at: b_joined_at,
        last_seen: b_last_seen,
    } = b;
    a_id == b_id
        && a_name == b_name
        && a_home == b_home
        && a_state == b_state
        && a_joined_at == b_joined_at
        && (*a_state != agent_interface_roster::MachineState::Offline || a_last_seen == b_last_seen)
}

/// Whether two roster reads draw the same agent details.
fn details_alike(old: &Snapshot, new: &Snapshot) -> bool {
    old.details.len() == new.details.len()
        && old
            .details
            .iter()
            .zip(&new.details)
            .all(|((a_name, a), (b_name, b))| {
                a_name == b_name
                    && drawn_details_alike(a, old.states.get(a_name), b, new.states.get(b_name))
            })
}

/// Whether two roster reads draw the same profile machines.
fn machines_alike(old: &Snapshot, new: &Snapshot) -> bool {
    old.machines.len() == new.machines.len()
        && old
            .machines
            .iter()
            .zip(&new.machines)
            .all(|(a, b)| drawn_machine_alike(a, b))
}

#[cfg(test)]
fn drawn_alike(old: &Snapshot, new: &Snapshot) -> bool {
    details_alike(old, new) && machines_alike(old, new)
}

/// Windows and their child views own sources. The registry only deduplicates
/// live owners, so closing the last view releases its poller and cached state.
/// Keys are the provider's identity and the connection, never the selected view
/// or an agent's name.
#[derive(Default)]
pub(super) struct Sources(HashMap<(Identity, ConnectionKey), Weak<Source>>);
impl Global for Sources {}

impl Sources {
    fn get(&mut self, origin: &Identity, key: &ConnectionKey) -> Option<LiveAgents> {
        self.0.retain(|_, source| source.strong_count() > 0);
        self.0
            .get(&(origin.clone(), key.clone()))
            .and_then(Weak::upgrade)
            .map(LiveAgents)
    }

    fn insert(&mut self, agents: &LiveAgents) {
        if let (Some(origin), Some(key)) = (&agents.0.origin, &agents.0.connection_key) {
            self.0
                .insert((origin.clone(), key.clone()), Rc::downgrade(&agents.0));
        }
    }
}

/// Whether each open navigation window is visible. Only those windows show
/// the roster; the settings window does not.
#[derive(Default)]
struct Windows {
    visible: HashMap<gpui::WindowId, bool>,
    /// A roster changed while none was visible; the next to show redraws.
    missed: bool,
}
impl Global for Windows {}

/// Whether the rosters are shown: while any navigation window is visible,
/// or before one has said otherwise.
fn shown<K>(windows: &HashMap<K, bool>) -> bool {
    windows.is_empty() || windows.values().any(|visible| *visible)
}

fn rosters_shown(cx: &App) -> bool {
    cx.try_global::<Windows>()
        .is_none_or(|windows| shown(&windows.visible))
}

/// Note whether a navigation window is visible, or `None` once it closed,
/// and pace every profile's roster to match: slowed while none is visible,
/// read at once when one is. Redraws the windows only for a roster change
/// none was visible to draw.
pub(super) fn window_shown(window: gpui::WindowId, visible: Option<bool>, cx: &mut App) {
    let windows = cx.default_global::<Windows>();
    match visible {
        Some(visible) => windows.visible.insert(window, visible),
        None => windows.visible.remove(&window),
    };
    let redraw = visible == Some(true) && std::mem::take(&mut windows.missed);
    let closed = windows.visible.is_empty();
    if redraw {
        cx.refresh_windows();
    }
    // The last window closing leaves the pace as it was; the rosters go
    // with it, and a new first window sets it again.
    if closed {
        return;
    }
    let shown = rosters_shown(cx);
    let Some(sources) = cx.try_global::<Sources>() else {
        return;
    };
    for source in sources.0.values().filter_map(Weak::upgrade) {
        if let Some(roster) = &source.roster.0 {
            roster.set_shown(shown);
        }
    }
}

/// Joining a bounded in-flight request must never block the UI thread.
#[derive(Default)]
struct Roster(Option<crate::roster::BoundRosterSource>);
impl Drop for Roster {
    fn drop(&mut self) {
        if let Some(worker) = self.0.take() {
            std::thread::spawn(move || drop(worker));
        }
    }
}

static NEXT_SOURCE_ID: AtomicU64 = AtomicU64::new(1);

struct Source {
    id: u64,
    origin: Option<Identity>,
    /// Like `origin`, None only for an empty `LiveAgents::default()`, which no
    /// registry holds.
    connection_key: Option<ConnectionKey>,
    current: RefCell<Current>,
    roster: Roster,
    updates: RefCell<Option<Task<()>>>,
}

impl Default for Source {
    fn default() -> Self {
        Self {
            id: NEXT_SOURCE_ID.fetch_add(1, Ordering::Relaxed),
            origin: None,
            connection_key: None,
            current: RefCell::default(),
            roster: Roster::default(),
            updates: RefCell::default(),
        }
    }
}

impl LiveAgents {
    pub fn belongs_to(&self, identity: &Identity) -> bool {
        self.0.origin.as_ref() == Some(identity)
    }

    fn update_bound(&self, mut update: crate::roster::BoundRosterUpdate) -> bool {
        if self.0.origin.as_ref() != Some(&update.identity) {
            return false;
        }
        let runs = {
            let mut guard = self.0.current.borrow_mut();
            let current = &mut *guard;
            let changed = current.runs != update.runs;
            if changed {
                current.activity = activity(&update.runs);
                current.runs = update.runs;
            }
            changed
        };
        self.0.current.borrow_mut().not_answering =
            update.error == Some(agent_interface_roster::profiles::Error::Unavailable);
        let roster = match update.error {
            None => self.update(update.snapshot),
            Some(error) => {
                update.snapshot.unavailable();
                // Only a read that could not be made is retried quietly. A
                // refusal is the provider's answer and is shown at once.
                if error == agent_interface_roster::profiles::Error::Unavailable {
                    self.update(update.snapshot)
                } else {
                    self.replace(update.snapshot)
                }
            }
        };
        // The wording, and the age it gives, change while the roster stays.
        let said = self.not_answering_text();
        let reworded =
            std::mem::replace(&mut self.0.current.borrow_mut().said, said.clone()) != said;
        if runs || reworded {
            let mut guard = self.0.current.borrow_mut();
            let current = &mut *guard;
            current.revision = current.revision.wrapping_add(1);
        }
        runs || roster || reworded
    }

    /// What the agents row says while Backbone is not answering.
    fn not_answering_text(&self) -> Option<String> {
        self.not_answering()
            .then(|| not_answering(self.observed_at()))
    }

    fn take_update(&self) -> Option<bool> {
        let source = self.0.roster.0.as_ref()?;
        source.take_update().map(|update| self.update_bound(update))
    }

    #[cfg(test)]
    pub(super) fn with_origin(origin: Identity) -> Self {
        Self(Rc::new(Source {
            origin: Some(origin),
            ..Source::default()
        }))
    }

    #[cfg(test)]
    pub(super) fn apply_bound(&self, update: crate::roster::BoundRosterUpdate) -> bool {
        self.update_bound(update)
    }
}

/// Only an already-verified connection can start a bound source. Selection and
/// workspace persistence are not enabled by this ownership primitive.
pub(super) fn start_bound(connection: Connection, cx: &mut App) -> Option<LiveAgents> {
    let origin = connection.identity().clone();
    let connection_key = connection.connection_key();
    if !cx.has_global::<Sources>() {
        cx.set_global(Sources::default());
    }
    if let Some(agents) =
        cx.update_global::<Sources, _>(|sources, _| sources.get(&origin, &connection_key))
    {
        return Some(agents);
    }
    let (wake, mut woken) = mpsc::unbounded();
    let roster = crate::roster::BoundRosterSource::start(connection, move || {
        let _ = wake.unbounded_send(());
    })
    .ok()?;
    // A roster started while every window is hidden reads slowly too.
    roster.set_shown(rosters_shown(cx));
    let agents = LiveAgents(Rc::new(Source {
        origin: Some(origin),
        connection_key: Some(connection_key),
        roster: Roster(Some(roster)),
        ..Source::default()
    }));
    cx.update_global::<Sources, _>(|sources, _| sources.insert(&agents));
    // A delayed wake upgrades its original owner. It can never resolve a
    // newly selected source, or keep a closed window's source alive itself.
    let source = Rc::downgrade(&agents.0);
    let updates = cx.spawn(async move |cx| {
        while woken.next().await.is_some() {
            cx.update(|cx| {
                let Some(source) = source.upgrade() else {
                    return;
                };
                if let Some(changed) = LiveAgents(source).take_update() {
                    // Notify even on unchanged status: each window's observer
                    // tries its pending swarm-tab closures again, which may
                    // have waited for a save or edit to finish.
                    cx.update_global::<Sources, _>(|_, _| {});
                    // While no window is visible, the change is drawn when one shows.
                    if changed && rosters_shown(cx) {
                        cx.refresh_windows();
                    } else if changed {
                        cx.default_global::<Windows>().missed = true;
                    }
                }
            });
        }
    });
    *agents.0.updates.borrow_mut() = Some(updates);
    Some(agents)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swarm_labels_follow_the_list_poll_and_hide_finished_swarms() {
        let agents = LiveAgents::default();
        let mut snapshot = Snapshot::default();
        snapshot.update_swarms(Some(include_bytes!(
            "../../../roster/tests/fixtures/swarms-integration.json"
        )));
        let at = |time: &str| time.parse::<chrono::DateTime<chrono::Utc>>().unwrap();
        assert!(agents.replace_at(snapshot.clone(), at("2026-11-30T08:00:00Z")));
        assert_eq!(
            agents.swarm_label("search").as_deref(),
            Some("Developing · <1m / 2h")
        );
        assert!(!agents.replace_at(snapshot.clone(), at("2026-11-30T08:00:59Z")));
        assert!(agents.replace_at(snapshot.clone(), at("2026-11-30T08:01:00Z")));
        assert_eq!(
            agents.swarm_label("search").as_deref(),
            Some("Developing · 1m / 2h")
        );
        let now = at("2026-11-30T09:50:00Z");
        assert!(agents.replace_at(snapshot.clone(), now));
        for (name, label) in [
            ("search", "Developing · 1h 50m / 2h"),
            ("export", "Ready to merge · #1 in queue"),
            ("billing", "Merging · final tests · 30m / 30m"),
            ("intake", "PR open · awaiting verification"),
            (
                "ledger",
                "Stalled · tests failed · Two scenario tests fail on the merged head.",
            ),
        ] {
            assert_eq!(agents.swarm_label(name).as_deref(), Some(label));
        }
        assert!(agents.swarm_label("profile").is_none());
        assert!(agents.swarms().iter().all(|swarm| swarm.name != "profile"));
        assert!(!agents.replace_at(snapshot.clone(), now));
        assert!(agents.replace_at(snapshot.clone(), at("2026-11-30T09:50:01Z")));
        assert_eq!(
            agents.swarm_label("billing").as_deref(),
            Some("Merging · final tests · 30m / 30m · <1m overdue")
        );
        assert!(agents.replace_at(snapshot.clone(), at("2026-11-30T10:07:00Z")));
        assert_eq!(
            agents.swarm_label("search").as_deref(),
            Some("Developing · 2h 7m / 2h · 7m overdue")
        );
        snapshot.unavailable();
        snapshot.observed_at = Some(std::time::Instant::now());
        agents.update(snapshot.clone());
        assert!(agents.swarm_label("search").is_some());
        snapshot.observed_at = std::time::Instant::now().checked_sub(TOLERANCE);
        assert!(agents.update(snapshot.clone()));
        assert!(agents.swarm_label("search").is_none());
        assert!(!agents.replace_at(snapshot, at("2026-11-30T10:09:00Z")));
    }

    #[test]
    fn an_active_swarm_can_report_merged_before_teardown() {
        let agents = LiveAgents::default();
        let mut snapshot = Snapshot::default();
        snapshot.update_swarms(Some(br#"{"items":[{"name":"review","initiator":"lead","status":"active","integration":{"stage":"merged"}}]}"#));
        assert!(agents.update(snapshot));
        assert_eq!(agents.swarm_label("review").as_deref(), Some("Merged"));
    }

    #[test]
    fn rosters_are_shown_while_any_navigation_window_is_visible() {
        let mut windows = HashMap::new();
        assert!(shown(&windows));
        windows.insert(1, false);
        assert!(!shown(&windows));
        windows.insert(2, true);
        assert!(shown(&windows));
        windows.remove(&2);
        assert!(!shown(&windows));
    }

    #[test]
    fn consumers_share_observations_through_stop_failure_and_recovery() {
        let first = LiveAgents::default();
        let second = first.clone();
        assert_eq!(first.get("worker").state, AgentState::Unknown);
        let mut snapshot = Snapshot::default();
        snapshot.update(
            br#"{"items":[{"name":"worker","state":"busy","current_issue":7,"state_since":10}]}"#,
        );
        assert!(first.update(snapshot.clone()));
        assert!(Rc::ptr_eq(&first.get("worker"), &second.get("worker")));
        assert_eq!(second.get("worker").label, "working · #7");
        let unchanged = first.get("worker");
        snapshot.update(
            br#"{"items":[{"name":"worker","state":"busy","current_issue":7,"state_since":20}]}"#,
        );
        assert!(!first.update(snapshot.clone()));
        assert!(Rc::ptr_eq(&unchanged, &second.get("worker")));

        snapshot.update(br#"{"items":[{"name":"worker","state":"idle"}]}"#);
        first.update(snapshot.clone());
        assert_eq!(second.get("worker").state, AgentState::Idle);
        snapshot.update(br#"{"items":[{"name":"worker","state":"offline","current_issue":7}]}"#);
        first.update(snapshot.clone());
        assert_eq!(second.get("worker").label, "offline");
        assert!(second.active().unwrap().is_empty());

        snapshot.update(br#"{"items":[{"name":"worker","state":"busy"}]}"#);
        first.update(snapshot.clone());
        snapshot.unavailable();
        // A failure soon after a good read keeps the last roster.
        assert!(!first.update(snapshot.clone()));
        assert_eq!(second.get("worker").state, AgentState::Working);
        // A consumer that never saw that good read takes it from the failure.
        let late = LiveAgents::default();
        late.update(snapshot.clone());
        assert_eq!(late.get("worker").state, AgentState::Working);
        snapshot.observed_at = std::time::Instant::now().checked_sub(TOLERANCE);
        assert!(snapshot.observed_at.is_some());
        first.update(snapshot.clone());
        assert_eq!(second.get("worker").state, AgentState::Unavailable);
        assert_eq!(second.get("").state, AgentState::Unknown);
        assert!(!second.get("worker").state.working());
        assert!(second.active().is_none());
        snapshot.update(br#"{"items":[]}"#);
        first.update(snapshot);
        assert_eq!(second.get("worker").state, AgentState::Unknown);
        assert!(second.active().unwrap().is_empty());
    }

    #[test]
    fn labels_and_attention_preserve_measured_runtime_states() {
        let agents = LiveAgents::default();
        let mut snapshot = Snapshot::default();
        snapshot.update(
            br#"{"items":[
            {"name":"waiter","state":"waiting_for_human","reason":"permission"},
            {"name":"blocked","state":"blocked","reason":"quota"},
            {"name":"starter","state":"starting"},
            {"name":"future","state":"new-state","online":true}
        ]}"#,
        );
        agents.update(snapshot);
        assert_eq!(agents.get("waiter").label, "needs you · permission");
        assert_eq!(agents.get("blocked").label, "blocked · quota");
        assert_eq!(agents.get("starter").state, AgentState::Starting);
        assert!(agents.get("starter").state.working());
        assert_eq!(agents.get("future").state, AgentState::Unknown);
        assert!(agents.get("future").online);
    }

    fn origin(profile: &str, lifecycle: &str) -> Identity {
        Identity {
            profile_id: profile.into(),
            installation_id: "installation".into(),
            lifecycle_id: lifecycle.into(),
        }
    }

    /// One verified connection's key, for the tests that key sources by origin
    /// and connection.
    fn key() -> ConnectionKey {
        static KEY: std::sync::LazyLock<ConnectionKey> = std::sync::LazyLock::new(|| {
            let (_directory, connection) = crate::roster::content::tests::provider_joined("a");
            connection.connection_key()
        });
        KEY.clone()
    }

    fn acquire(sources: &mut Sources, origin: Identity) -> LiveAgents {
        acquire_key(sources, origin, key())
    }

    fn acquire_key(
        sources: &mut Sources,
        origin: Identity,
        connection_key: ConnectionKey,
    ) -> LiveAgents {
        if let Some(agents) = sources.get(&origin, &connection_key) {
            return agents;
        }
        let agents = LiveAgents(Rc::new(Source {
            origin: Some(origin),
            connection_key: Some(connection_key),
            ..Source::default()
        }));
        sources.insert(&agents);
        agents
    }

    fn observation(identity: &Identity, state: &str) -> crate::roster::BoundRosterUpdate {
        let mut snapshot = Snapshot::default();
        snapshot.update(
            &serde_json::to_vec(&serde_json::json!({
                "items": [{"name": "worker", "state": state, "reason": "permission"}]
            }))
            .unwrap(),
        );
        crate::roster::BoundRosterUpdate {
            identity: identity.clone(),
            snapshot,
            error: None,
            runs: Runs::default(),
        }
    }

    /// The service's fixture of a roster and of its active runs.
    fn fixture(name: &str) -> &'static [u8] {
        match name {
            "agents" => include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../roster/src/profiles/runs/fixtures/agents.json"
            )),
            _ => include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../roster/src/profiles/runs/fixtures/runs.json"
            )),
        }
    }

    #[test]
    fn a_clean_browser_reads_as_closed_only_from_a_read_roster() {
        let here = |id: &str| {
            LiveAgents(Rc::new(Source {
                origin: Some(Identity {
                    installation_id: id.into(),
                    ..origin("p", "l")
                }),
                ..Source::default()
            }))
        };
        let agents = here("5f2c9e0d1b7a4e38");
        // Not read yet: neither open nor closed, and on no machine known.
        assert_eq!(agents.browser_open("worker"), None);
        assert_eq!(agents.browsers(), None);
        assert!(!agents.runs_here("worker"));
        let mut snapshot = Snapshot::default();
        snapshot.update(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../roster/src/profiles/agent_browser/fixtures/agents-browser.json"
        )));
        agents.update(snapshot.clone());
        assert_eq!(agents.browser_open("worker"), Some(true));
        assert_eq!(agents.browser_open("reviewer"), Some(false));
        assert_eq!(agents.browsers().map(|recorded| recorded.len()), Some(1));
        assert!(agents.runs_here("worker"));
        // An agent the roster no longer lists runs nowhere known.
        assert!(!agents.runs_here("unknown"));
        // Another machine's browser is on its own loopback.
        let elsewhere = here("other");
        elsewhere.update(snapshot.clone());
        assert!(!elsewhere.runs_here("worker"));
        // A read failed past the tolerance is not a closed browser.
        snapshot.error = Some("unavailable");
        agents.replace(snapshot);
        assert_eq!(agents.browser_open("worker"), None);
    }

    #[test]
    fn sidebar_run_counts_follow_each_agents_background_work() {
        let agents = LiveAgents::default();
        let mut snapshot = Snapshot::default();
        snapshot.update(
            br#"{"items":[
            {"name":"worker","state":"idle","background":{"running":6,"queued":1}},
            {"name":"other","state":"idle"},
            {"name":"stale","state":"idle","state_source":"stale","background":{"running":4}},
            {"name":"offline","state":"offline","background":{"running":4}}
        ]}"#,
        );
        agents.update(snapshot.clone());
        let worker = agents.get("worker");
        assert_eq!(worker.state, AgentState::Idle);
        assert_eq!(worker.waiting_on_runs(), Some(7));
        assert_eq!(
            worker.sidebar_runs.map(|b| (b.running, b.queued)),
            Some((6, 1))
        );
        assert_eq!(agents.get("other").sidebar_runs, None);
        let stale = agents.get("stale");
        assert!(stale.stale);
        // A stale agent with runs waits on them, rather than showing unknown.
        assert_eq!(stale.waiting_on_runs(), Some(4));
        assert_eq!(stale.sidebar_runs.map(|b| b.running), Some(4));
        let offline = agents.get("offline");
        assert_eq!(offline.state, AgentState::Offline);
        assert_eq!(offline.sidebar_runs, None);

        snapshot
            .update(br#"{"items":[{"name":"worker","state":"idle","background":{"queued":2}}]}"#);
        assert!(agents.update(snapshot.clone()));
        assert_eq!(
            agents
                .get("worker")
                .sidebar_runs
                .map(|b| (b.running, b.queued)),
            Some((0, 2))
        );

        snapshot.update(br#"{"items":[{"name":"worker","state":"idle","background":{"running":0,"queued":0,"processes":3}}]}"#);
        assert!(agents.update(snapshot));
        let worker = agents.get("worker");
        assert_eq!(worker.state, AgentState::Idle);
        assert_eq!(worker.sidebar_runs, None);
        assert_eq!(worker.waiting_on_runs(), None);
    }

    #[test]
    fn the_list_line_and_the_profile_counts_come_from_the_roster() {
        let agents = LiveAgents::default();
        let mut snapshot = Snapshot::default();
        snapshot.update(fixture("agents"));
        agents.update(snapshot.clone());
        assert_eq!(
            agents.get("worker").line.as_deref(),
            Some("waits on build slot · 1 running, 1 queued")
        );
        assert_eq!(agents.get("worker").label, "needs you · permission");
        assert_eq!(agents.get("worker").waiting_on_runs(), None);
        assert_eq!(agents.get("reviewer").line, None);
        assert_eq!(agents.background().as_deref(), Some("1 running · 1 queued"));
        snapshot.update(
            br#"{"items":[{"name":"worker","state":"busy","background":{"running":0,"queued":2},
            "waiting":{"on":"agent","on_agent":"reviewer","reason":null,"since":null}}]}"#,
        );
        agents.update(snapshot.clone());
        assert_eq!(
            agents.get("worker").line.as_deref(),
            Some("waits on agent reviewer · 2 queued")
        );
        assert_eq!(agents.background().as_deref(), Some("2 queued"));
        // An older service: the row and the status bar are as before.
        snapshot.update(br#"{"items":[{"name":"worker","state":"busy"}]}"#);
        agents.update(snapshot.clone());
        assert_eq!(
            (agents.get("worker").line.clone(), agents.background()),
            (None, None)
        );
        // Counts are not shown from a roster that can no longer be read.
        snapshot.update(fixture("agents"));
        snapshot.unavailable();
        snapshot.observed_at = std::time::Instant::now().checked_sub(TOLERANCE);
        agents.update(snapshot);
        assert_eq!(agents.background(), None);
        assert_eq!(agents.get("worker").sidebar_runs, None);
    }

    #[test]
    fn presence_follows_the_stream_and_is_not_shown_from_a_stale_roster() {
        use agent_interface_roster::profiles::{
            Change,
            presence::{Presence, PresenceState},
        };
        let agents = LiveAgents::default();
        let mut snapshot = Snapshot::default();
        snapshot.update(fixture("agents"));
        // A service without presence shows no pill.
        agents.update(snapshot.clone());
        assert_eq!(agents.presence(), None);
        // A choice made elsewhere arrives on the stream and redraws.
        let dnd = Presence {
            state: PresenceState::Dnd,
            set_at: Some("2026-11-28T22:15:00Z".into()),
        };
        assert!(snapshot.apply(&Change::Presence(dnd.clone())));
        assert!(agents.update(snapshot.clone()));
        assert_eq!(agents.presence(), Some(dnd.clone()));
        // An older change replayed over that newer read keeps the read.
        let older = Presence {
            state: PresenceState::Reachable,
            set_at: Some("2026-11-28T22:00:00Z".into()),
        };
        assert!(!snapshot.apply(&Change::Presence(older)));
        let unset = Presence {
            state: PresenceState::Active,
            set_at: None,
        };
        assert!(!snapshot.apply(&Change::Presence(unset)));
        agents.update(snapshot.clone());
        assert_eq!(agents.presence(), Some(dnd));
        snapshot.unavailable();
        snapshot.observed_at = std::time::Instant::now().checked_sub(TOLERANCE);
        agents.update(snapshot);
        assert_eq!(agents.presence(), None);
    }

    #[test]
    fn held_deliveries_say_why_on_the_row_and_the_agent_view_counts_them() {
        let read = |body: &[u8]| {
            let agents = LiveAgents::default();
            let mut snapshot = Snapshot::default();
            snapshot.update(body);
            agents.update(snapshot);
            // The row's tooltip.
            agents.get("worker").held
        };
        let fixture = |name: &str| {
            std::fs::read(format!(
                "{}/../roster/src/profiles/runs/fixtures/{name}.json",
                env!("CARGO_MANIFEST_DIR")
            ))
            .unwrap()
        };
        assert_eq!(
            read(&fixture("agents-held-queue")),
            Some("deliveries held: a message may still be in the original terminal")
        );
        // A plain wait holds nothing.
        assert_eq!(read(&fixture("agents-queued")), None);
        assert_eq!(read(&fixture("agents")), None);
        assert_eq!(
            read(br#"{"items":[{"name":"worker","held_queue":{"reason":"later"},"queued":1}]}"#),
            Some("deliveries are held")
        );
        assert_eq!(
            read(br#"{"items":[{"name":"worker","held_queue":null,"queued":0}]}"#),
            None
        );
        // The agent's view adds why from its inspection's delivery code.
        assert_eq!(
            deliveries(None, 2, Some("human_typing")).as_deref(),
            Some("2 waiting · someone is typing")
        );
        for code in [Some("ready"), Some("later"), None] {
            assert_eq!(deliveries(None, 2, code).as_deref(), Some("2 waiting"));
        }
        assert_eq!(deliveries(None, 0, Some("human_typing")), None);
        // A held queue gives its own reason, never the delivery's.
        let held = agent_interface_roster::HeldQueue {
            reason: Some("uncertain_delivery".into()),
        };
        assert_eq!(
            deliveries(Some(&held), 8, Some("human_typing")).as_deref(),
            Some("Deliveries held: a message may still be in the original terminal · 8 waiting")
        );
        assert_eq!(
            deliveries(Some(&Default::default()), 0, None).as_deref(),
            Some("Deliveries are held · 1 waiting")
        );
    }

    #[test]
    fn runs_are_not_shown_as_current_while_the_roster_or_the_list_is_stale() {
        let listed: serde_json::Value = serde_json::from_slice(fixture("runs")).unwrap();
        let runs: Vec<Run> = serde_json::from_str(&listed["items"].to_string()).unwrap();
        let profile = origin("a", "1");
        let agents = LiveAgents(Rc::new(Source {
            origin: Some(profile.clone()),
            ..Source::default()
        }));
        let mut update = observation(&profile, "offline");
        update.runs.set_active(runs.clone());
        // A review the offline worker started, which keeps its row.
        let mut review = runs[0].clone();
        review.run_id = "0193a1b2c3d47e5f8a9b0c1d2e3f4a6f".into();
        review.agent = Some("worker".into());
        update.runs.push_active(review);
        update.runs.set_finished(vec![runs[1].clone()]);
        agents.update_bound(update.clone());
        let worker = "1234567890abcdef1234567890abcdef";
        assert!(agents.activity("worker").is_some());
        assert_eq!(agents.offline_with_reviews(), ["worker"]);
        assert_eq!(agents.runs_of(worker).active().len(), 1);
        // A refused read reports the roster unavailable: its runs aren't
        // current any more, while those that ended stay.
        let mut refused = update.clone();
        refused.error = Some(agent_interface_roster::profiles::Error::Refused(401));
        agents.update_bound(refused);
        assert!(agents.activity("worker").is_none());
        assert!(agents.offline_with_reviews().is_empty());
        let card = agents.runs_of(worker);
        assert!(card.active().is_empty());
        assert_eq!(card.finished().len(), 1);
        agents.update_bound(update.clone());
        assert!(agents.activity("worker").is_some());
        // A list that has failed for a while shows no active run either.
        update.runs.stale = true;
        agents.update_bound(update);
        assert!(agents.activity("worker").is_none());
        assert!(agents.offline_with_reviews().is_empty());
        assert!(agents.runs_of(worker).active().is_empty());
        assert_eq!(agents.runs_of(worker).finished().len(), 1);
    }

    #[test]
    fn a_read_that_could_not_be_made_says_backbone_is_not_answering() {
        use agent_interface_roster::profiles::Error;
        let profile = origin("a", "1");
        let agents = LiveAgents(Rc::new(Source {
            origin: Some(profile.clone()),
            ..Source::default()
        }));
        let good = observation(&profile, "busy");
        agents.update_bound(good.clone());
        assert!(!agents.not_answering());
        // A missed read inside the tolerance shows the last roster as current.
        let mut timed_out = good.clone();
        timed_out.error = Some(Error::Unavailable);
        agents.update_bound(timed_out.clone());
        assert!(!agents.not_answering());
        timed_out.snapshot.observed_at = std::time::Instant::now().checked_sub(TOLERANCE);
        agents.update_bound(timed_out.clone());
        assert!(agents.not_answering());
        // A refusal is Backbone's answer, and keeps saying unavailable.
        // The same retained roster still repaints when the wording changes.
        let mut refused = timed_out;
        refused.error = Some(Error::Refused(401));
        assert!(agents.update_bound(refused));
        assert!(!agents.not_answering());
        agents.update_bound(good);
        assert!(!agents.not_answering());
        assert_eq!(not_answering(None), "Agent Backbone is not answering");
        let read = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(150));
        assert_eq!(
            not_answering(read),
            "Agent Backbone is not answering · last read 2m ago"
        );
    }

    #[test]
    fn runs_ride_a_bound_update_to_the_card_and_the_sidebar() {
        let listed: serde_json::Value = serde_json::from_slice(fixture("runs")).unwrap();
        let mut runs: Vec<Run> = serde_json::from_str(&listed["items"].to_string()).unwrap();
        // A review without a model names its CLI; one without details, its label.
        let mut unnamed = runs[0].clone();
        unnamed.run_id = "0193a1b2c3d47e5f8a9b0c1d2e3f4a62".into();
        unnamed.review.as_mut().unwrap().model = None;
        // A run whose view the service names can be watched from its row.
        unnamed.session = Some(format!("run-{}", unnamed.run_id));
        let mut bare = runs[0].clone();
        bare.run_id = "0193a1b2c3d47e5f8a9b0c1d2e3f4a63".into();
        bare.review = None;
        bare.state = "queued".into();
        let mut test = runs[1].clone();
        test.run_id = "0193a1b2c3d47e5f8a9b0c1d2e3f4a64".into();
        test.kind = "test".into();
        test.state = "running".into();
        runs.extend([unnamed, bare]);
        let profile = origin("a", "1");
        let agents = LiveAgents(Rc::new(Source {
            origin: Some(profile.clone()),
            ..Source::default()
        }));
        let mut update = observation(&profile, "busy");
        update.runs.set_active(runs.clone());
        assert!(agents.update_bound(update.clone()));
        // An unchanged roster with changed runs still redraws.
        update.runs.push_active(test);
        assert!(agents.update_bound(update.clone()));
        assert!(!agents.update_bound(update));
        let builder = agents.activity("builder").unwrap();
        let review =
            |reviewer: &str, effort: Option<&str>, running| super::super::agent_groups::Review {
                reviewer: reviewer.into(),
                effort: effort.map(str::to_owned),
                running,
                review: true,
                view: None,
            };
        assert_eq!(
            builder.reviews,
            [
                review("gpt-example", Some("high"), true),
                super::super::agent_groups::Review {
                    view: Some("run-0193a1b2c3d47e5f8a9b0c1d2e3f4a62".into()),
                    ..review("codex", Some("high"), true)
                },
                review("Review round 2, gpt-example", None, false),
            ]
        );
        // An agent with other runs only is known to have runs.
        let worker = agents.activity("worker").unwrap();
        assert!(worker.reviews.is_empty());
        assert!(agents.activity("reviewer").is_none());
        // The card finds its agent's runs by registration.
        let card = agents.runs_of("1234567890abcdef1234567890abcdef");
        assert_eq!(card.active().len(), 2);
        assert!(card.finished().is_empty());
        let mut update = observation(&profile, "busy");
        update.runs.set_active(vec![runs[1].clone()]);
        agents.update_bound(update);
        assert!(agents.activity("worker").unwrap().reviews.is_empty());
        assert!(agents.activity("builder").is_none());
        assert!(agents.offline_with_reviews().is_empty());
        // An offline agent whose only runs are not reviews has nothing to
        // show under it; one with a review is named. One the roster doesn't
        // know is not.
        let mut update = observation(&profile, "offline");
        update.runs.set_active(runs.clone());
        agents.update_bound(update.clone());
        assert!(agents.offline_with_reviews().is_empty());
        let mut review = runs[0].clone();
        review.run_id = "0193a1b2c3d47e5f8a9b0c1d2e3f4a6f".into();
        review.agent = Some("worker".into());
        update.runs.push_active(review);
        agents.update_bound(update);
        assert_eq!(agents.offline_with_reviews(), ["worker"]);
    }

    #[test]
    fn other_runs_show_under_their_agent_only_with_a_view() {
        let listed: serde_json::Value = serde_json::from_slice(fixture("runs")).unwrap();
        let runs: Vec<Run> = serde_json::from_str(&listed["items"].to_string()).unwrap();
        // The worker's build has no view; its research run has one.
        let mut research = runs[1].clone();
        research.run_id = "0193a1b2c3d47e5f8a9b0c1d2e3f4a65".into();
        research.kind = "other".into();
        research.label = "Research terminal sizing".into();
        research.state = "running".into();
        research.session = Some(format!("run-{}", research.run_id));
        let profile = origin("a", "1");
        let agents = LiveAgents(Rc::new(Source {
            origin: Some(profile.clone()),
            ..Source::default()
        }));
        let mut update = observation(&profile, "busy");
        update.runs.set_active(vec![runs[1].clone(), research]);
        agents.update_bound(update);
        assert_eq!(
            agents.activity("worker").unwrap().reviews,
            [super::super::agent_groups::Review {
                reviewer: "Research terminal sizing".into(),
                effort: None,
                running: true,
                review: false,
                view: Some("run-0193a1b2c3d47e5f8a9b0c1d2e3f4a65".into()),
            }]
        );
    }

    #[test]
    fn attention_and_delayed_observations_stay_with_their_origin() {
        let mut sources = Sources::default();
        let (origin_a, origin_b) = (origin("a", "1"), origin("b", "1"));
        let a = acquire(&mut sources, origin_a.clone());
        let b = acquire(&mut sources, origin_b.clone());
        let a_view = a.clone();
        let b_view = b.clone();
        a.update_bound(observation(&origin_a, "waiting_for_human"));
        b.update_bound(observation(&origin_b, "busy"));
        assert_eq!(a_view.get("worker").label, "needs you · permission");
        assert!(!b_view.get("worker").state.needs_you());
        assert_eq!(a_view.active().unwrap()["worker"], AgentState::NeedsYou);
        assert_eq!(b_view.active().unwrap()["worker"], AgentState::Working);

        // Hold A's result while a different view is current, then deliver it
        // through A's retained origin. No selected-source lookup participates.
        let delayed_a = observation(&origin_a, "idle");
        let selected = b_view;
        assert!(!selected.update_bound(delayed_a.clone()));
        a.update_bound(delayed_a);
        assert_eq!(a_view.get("worker").state, AgentState::Idle);
        assert_eq!(selected.get("worker").state, AgentState::Working);
        drop(a_view);
        let reopened = acquire(&mut sources, origin_a.clone());
        assert!(Rc::ptr_eq(&a.0, &reopened.0));
        assert_eq!(reopened.get("worker").state, AgentState::Idle);

        let mut refused = observation(&origin_a, "waiting_for_human");
        refused.error = Some(agent_interface_roster::profiles::Error::BindingMismatch);
        a.update_bound(refused);
        assert_eq!(reopened.get("worker").state, AgentState::Unavailable);
        assert!(reopened.active().is_none());
        assert_eq!(selected.get("worker").state, AgentState::Working);
        assert!(selected.active().is_some());
    }

    #[test]
    fn shared_sources_expire_with_their_last_owner_and_never_cross_lifecycles() {
        let mut sources = Sources::default();
        let identity = origin("a", "1");
        let first = acquire(&mut sources, identity.clone());
        first.update_bound(observation(&identity, "waiting_for_human"));
        let second_workspace = acquire(&mut sources, identity.clone());
        assert!(Rc::ptr_eq(&first.0, &second_workspace.0));
        let replacement = acquire(&mut sources, origin("a", "2"));
        assert!(!replacement.observed());
        assert!(!replacement.update_bound(observation(&identity, "busy")));
        assert_eq!(replacement.get("worker").state, AgentState::Unknown);
        let old_callback = Rc::downgrade(&first.0);
        drop(first);
        assert!(old_callback.upgrade().is_some());
        drop(second_workspace);
        assert!(old_callback.upgrade().is_none());
        let reopened = acquire(&mut sources, identity);
        assert!(!reopened.observed());
        assert!(old_callback.upgrade().is_none());
    }

    #[test]
    fn fresh_verified_connections_do_not_reuse_retained_connection_workers() {
        use crate::roster::content::tests::provider_joined;

        // Two independently authenticated snapshots report the same full identity.
        let (_old_dir, old_connection) = provider_joined("a");
        let (_new_dir, new_connection) = provider_joined("a");
        assert_eq!(old_connection.identity(), new_connection.identity());
        let origin = old_connection.identity().clone();
        let mut sources = Sources::default();
        let old = acquire_key(
            &mut sources,
            origin.clone(),
            old_connection.connection_key(),
        );
        let retained = acquire_key(
            &mut sources,
            origin.clone(),
            old_connection.clone().connection_key(),
        );
        let new = acquire_key(
            &mut sources,
            origin.clone(),
            new_connection.connection_key(),
        );
        assert!(Rc::ptr_eq(&old.0, &retained.0));
        assert!(!Rc::ptr_eq(&old.0, &new.0));
        old.update_bound(observation(&origin, "waiting_for_human"));
        assert!(!new.observed());
        new.update_bound(observation(&origin, "busy"));
        let mut refused = observation(&origin, "idle");
        refused.error = Some(agent_interface_roster::profiles::Error::Refused(401));
        old.update_bound(refused);
        assert_eq!(retained.get("worker").state, AgentState::Unavailable);
        assert_eq!(new.get("worker").state, AgentState::Working);
        drop(old);
        drop(retained);
        assert!(
            sources
                .get(&origin, &old_connection.connection_key())
                .is_none()
        );
        assert!(
            sources
                .get(&origin, &new_connection.connection_key())
                .is_some()
        );
    }

    #[test]
    fn stale_non_offline_agents_surface_evidence_while_offline_stays_offline() {
        let agents = LiveAgents::default();
        let mut snapshot = Snapshot::default();
        snapshot.update(
            br#"{"items":[
                {"name":"remote-busy","state":"busy","state_source":"stale",
                 "evidence":["runtime: codex","machine last reported 5m ago"]},
                {"name":"remote-unknown","state":"unknown","state_source":"stale","evidence":[]},
                {"name":"stopped","state":"offline","state_source":"stale",
                 "evidence":["no tmux session with that name"]}
            ]}"#,
        );
        assert!(agents.update(snapshot.clone()));
        let busy = agents.get("remote-busy");
        assert!(busy.stale);
        assert_eq!(busy.label, "working · stale");
        assert_eq!(
            busy.stale_reason.as_deref(),
            Some("machine last reported 5m ago")
        );
        assert_eq!(busy.line.as_deref(), Some("machine last reported 5m ago"));

        let unknown = agents.get("remote-unknown");
        assert!(unknown.stale);
        assert_eq!(unknown.label, "stale");

        let stopped = agents.get("stopped");
        assert!(!stopped.stale);
        assert_eq!(stopped.label, "offline");

        // Machine state changes alone mark the snapshot changed so the UI redraws.
        snapshot.update_machines(Some(
            br#"{"machines":[{"id":"a","name":"laptop","home":true,"state":"online"}]}"#,
        ));
        assert!(agents.update(snapshot.clone()));
        assert!(!agents.update(snapshot.clone()));
        snapshot.update_machines(Some(
            br#"{"machines":[{"id":"a","name":"laptop","home":true,"state":"offline","last_seen":"2026-11-22T12:00:00Z"}]}"#,
        ));
        assert!(agents.update(snapshot.clone()));
        // An online machine's heartbeat and a fresh agent's ticking evidence
        // are not drawn, so they change nothing; a stale agent's are.
        snapshot.update_machines(Some(
            br#"{"machines":[{"id":"a","name":"laptop","home":true,"state":"online","last_seen":"2026-11-22T12:00:00Z"}]}"#,
        ));
        assert!(agents.update(snapshot.clone()));
        snapshot.update_machines(Some(
            br#"{"machines":[{"id":"a","name":"laptop","home":true,"state":"online","last_seen":"2026-11-22T12:00:05Z"}]}"#,
        ));
        assert!(!agents.update(snapshot.clone()));
        let fresh = |age: u8| {
            format!(
                r#"{{"items":[{{"name":"worker","state":"busy","state_source":"push","evidence":["hook {age}s ago"]}}]}}"#
            )
        };
        snapshot.update(fresh(3).as_bytes());
        agents.update(snapshot.clone());
        snapshot.update(fresh(5).as_bytes());
        assert!(!agents.update(snapshot.clone()));
        snapshot.update(
            br#"{"items":[{"name":"worker","state":"busy","state_source":"stale","evidence":["hook 9s ago"]}]}"#,
        );
        assert!(agents.update(snapshot));
    }

    fn reference_drawn_alike(old: &Snapshot, new: &Snapshot) -> bool {
        fn norm_details<'a>(
            details: &'a agent_interface_roster::AgentDetails,
            state: Option<&String>,
        ) -> std::borrow::Cow<'a, agent_interface_roster::AgentDetails> {
            let state = state.map_or(AgentState::Unknown, |s| AgentState::from_runtime(s));
            let (state_source, evidence) =
                drawn_evidence(details.state_source.as_deref(), state, &details.evidence);
            if details.state_source == state_source && details.evidence == evidence {
                return std::borrow::Cow::Borrowed(details);
            }
            let mut drawn = details.clone();
            drawn.state_source = state_source;
            drawn.evidence = evidence;
            std::borrow::Cow::Owned(drawn)
        }
        fn norm_machine(
            machine: &agent_interface_roster::ProfileMachine,
        ) -> std::borrow::Cow<'_, agent_interface_roster::ProfileMachine> {
            if machine.last_seen.is_none()
                || machine.state == agent_interface_roster::MachineState::Offline
            {
                return std::borrow::Cow::Borrowed(machine);
            }
            let mut drawn = machine.clone();
            drawn.last_seen = None;
            std::borrow::Cow::Owned(drawn)
        }
        old.details.len() == new.details.len()
            && old
                .details
                .iter()
                .zip(&new.details)
                .all(|((a_name, a), (b_name, b))| {
                    a_name == b_name
                        && norm_details(a, old.states.get(a_name))
                            == norm_details(b, new.states.get(b_name))
                })
            && old.machines.len() == new.machines.len()
            && old
                .machines
                .iter()
                .zip(&new.machines)
                .all(|(a, b)| norm_machine(a) == norm_machine(b))
    }

    #[test]
    fn borrowed_drawn_equality_matches_normalized_clone_for_every_field() {
        use agent_interface_roster::{
            AgentDetails, Background, HeldQueue, Machine, MachineState, ProfileMachine, Restart,
            RestartResult, Waiting,
        };

        let base_details = || AgentDetails {
            registration_id: Some("reg-1".into()),
            machine: Some(Machine {
                id: "m-1".into(),
                name: "laptop".into(),
            }),
            online: Some(true),
            runtime: Some("claude".into()),
            mode: Some(agent_interface_roster::profiles::access::Mode::Sandboxed),
            model: Some("claude-opus".into()),
            model_source: Some("runtime".into()),
            reason: Some("waiting".into()),
            state_source: Some("push".into()),
            evidence: vec!["hook 3s ago".into()],
            current_issue: Some(474),
            state_since: Some(1234.0),
            waiting: Some(Waiting {
                on: "build".into(),
                on_agent: Some("coder".into()),
                reason: Some("lock".into()),
                since: Some("2026-12-01T00:00:00Z".into()),
            }),
            background: Some(Background {
                running: 1,
                queued: 2,
                processes: 3,
            }),
            dir: Some("/work".into()),
            held_queue: Some(HeldQueue {
                reason: Some("uncertain_delivery".into()),
            }),
            queued: 4,
            restart: Some(Restart {
                id: Some(7),
                phase: Some("stopping".into()),
                status: Some("running".into()),
                resume: Some(true),
                result: Some(RestartResult {
                    reason: Some("ok".into()),
                }),
            }),
            browser: None,
        };

        let base_machine = || ProfileMachine {
            id: "m-1".into(),
            name: "laptop".into(),
            home: true,
            state: MachineState::Online,
            joined_at: Some("2026-11-01T00:00:00Z".into()),
            last_seen: Some("2026-12-01T00:00:00Z".into()),
        };

        let make_snapshot =
            |name: &str, state: Option<&str>, d: AgentDetails, m: ProfileMachine| {
                let mut s = Snapshot::default();
                if let Some(st) = state {
                    s.states.insert(name.into(), st.into());
                }
                s.details.insert(name.into(), d);
                s.machines.push(m);
                s
            };

        let check = |label: &str, a: &Snapshot, b: &Snapshot| {
            assert_eq!(
                drawn_alike(a, b),
                reference_drawn_alike(a, b),
                "parity mismatch on {label}"
            );
            assert_eq!(
                drawn_alike(b, a),
                reference_drawn_alike(b, a),
                "symmetry mismatch on {label}"
            );
        };

        let base = make_snapshot("worker", Some("busy"), base_details(), base_machine());
        check("identical", &base, &base);

        type Mutation<T> = (&'static str, fn(&mut T));

        // Single-field mutations on AgentDetails (all 19 fields).
        let mutations: &[Mutation<AgentDetails>] = &[
            ("registration_id", |d| {
                d.registration_id = Some("reg-2".into())
            }),
            ("machine", |d| {
                d.machine = Some(Machine {
                    id: "m-2".into(),
                    name: "box".into(),
                })
            }),
            ("online", |d| d.online = Some(false)),
            ("browser", |d| {
                d.browser = Some(agent_interface_roster::AgentBrowserLink {
                    session: "worker".into(),
                    open: true,
                    window: false,
                })
            }),
            ("runtime", |d| d.runtime = Some("codex".into())),
            ("mode", |d| {
                d.mode = Some(agent_interface_roster::profiles::access::Mode::Unsandboxed)
            }),
            ("model", |d| d.model = Some("gpt".into())),
            ("model_source", |d| d.model_source = Some("config".into())),
            ("reason", |d| d.reason = Some("other".into())),
            ("state_source_pull", |d| {
                d.state_source = Some("pull".into())
            }),
            ("state_source_stale", |d| {
                d.state_source = Some("stale".into())
            }),
            ("evidence_push", |d| {
                d.evidence = vec!["hook 99s ago".into()]
            }),
            ("current_issue", |d| d.current_issue = Some(475)),
            ("state_since", |d| d.state_since = Some(9999.0)),
            ("waiting", |d| d.waiting = None),
            ("background", |d| {
                d.background = Some(Background {
                    running: 2,
                    queued: 2,
                    processes: 3,
                })
            }),
            ("dir", |d| d.dir = Some("/other".into())),
            ("held_queue", |d| d.held_queue = None),
            ("queued", |d| d.queued = 5),
            ("restart", |d| d.restart = None),
        ];
        for &(label, mutate) in mutations {
            let mut d = base_details();
            mutate(&mut d);
            let other = make_snapshot("worker", Some("busy"), d, base_machine());
            check(label, &base, &other);
        }

        // Key mismatch and order change.
        let renamed = make_snapshot("other", Some("busy"), base_details(), base_machine());
        check("renamed_key", &base, &renamed);

        // Stale evidence normalization cases (missing state -> Unknown, Offline ignores stale,
        // different raw lines yielding identical vs different stale_note).
        let mut stale_a = base_details();
        stale_a.state_source = Some("stale".into());
        stale_a.evidence = vec!["noise".into(), "report 5m ago".into()];
        let mut stale_b = stale_a.clone();
        stale_b.evidence = vec!["other noise".into(), "  report   5m ago \n".into()];
        let mut stale_c = stale_a.clone();
        stale_c.evidence = vec!["report 6m ago".into()];
        let mut stale_empty = stale_a.clone();
        stale_empty.evidence = vec![];

        let sa_busy = make_snapshot("worker", Some("busy"), stale_a.clone(), base_machine());
        let sb_busy = make_snapshot("worker", Some("busy"), stale_b.clone(), base_machine());
        let sc_busy = make_snapshot("worker", Some("busy"), stale_c.clone(), base_machine());
        let se_busy = make_snapshot("worker", Some("busy"), stale_empty.clone(), base_machine());
        let sa_none = make_snapshot("worker", None, stale_a.clone(), base_machine());
        let sa_off = make_snapshot("worker", Some("offline"), stale_a.clone(), base_machine());
        let sc_off = make_snapshot("worker", Some("offline"), stale_c.clone(), base_machine());

        assert!(drawn_alike(&sa_busy, &sb_busy));
        check("stale_same_note", &sa_busy, &sb_busy);
        assert!(!drawn_alike(&sa_busy, &sc_busy));
        check("stale_diff_note", &sa_busy, &sc_busy);
        assert!(!drawn_alike(&sa_busy, &se_busy));
        check("stale_empty", &sa_busy, &se_busy);
        assert!(drawn_alike(&sa_none, &sb_busy));
        check("stale_missing_state", &sa_none, &sb_busy);
        assert!(drawn_alike(&sa_off, &sc_off));
        check("stale_offline_ignored", &sa_off, &sc_off);

        // Single-field mutations on ProfileMachine (all 6 fields + Online/Unknown/Offline).
        let machine_mutations: &[Mutation<ProfileMachine>] = &[
            ("m_id", |m| m.id = "m-2".into()),
            ("m_name", |m| m.name = "desktop".into()),
            ("m_home", |m| m.home = false),
            ("m_state_offline", |m| m.state = MachineState::Offline),
            ("m_state_unknown", |m| m.state = MachineState::Unknown),
            ("m_joined_at", |m| m.joined_at = None),
            ("m_last_seen_online", |m| {
                m.last_seen = Some("2026-12-01T00:05:00Z".into())
            }),
        ];
        for &(label, mutate) in machine_mutations {
            let mut m = base_machine();
            mutate(&mut m);
            let other = make_snapshot("worker", Some("busy"), base_details(), m);
            check(label, &base, &other);
        }

        // Offline vs Unknown machine last_seen handling.
        let mut m_off1 = base_machine();
        m_off1.state = MachineState::Offline;
        let mut m_off2 = m_off1.clone();
        m_off2.last_seen = Some("2026-12-01T00:05:00Z".into());
        let mut m_unk1 = base_machine();
        m_unk1.state = MachineState::Unknown;
        let mut m_unk2 = m_unk1.clone();
        m_unk2.last_seen = Some("2026-12-01T00:05:00Z".into());

        let s_off1 = make_snapshot("worker", Some("busy"), base_details(), m_off1);
        let s_off2 = make_snapshot("worker", Some("busy"), base_details(), m_off2);
        let s_unk1 = make_snapshot("worker", Some("busy"), base_details(), m_unk1);
        let s_unk2 = make_snapshot("worker", Some("busy"), base_details(), m_unk2);
        assert!(!drawn_alike(&s_off1, &s_off2));
        check("offline_last_seen_diff", &s_off1, &s_off2);
        assert!(drawn_alike(&s_unk1, &s_unk2));
        check("unknown_last_seen_ignored", &s_unk1, &s_unk2);
        assert!(!drawn_alike(&s_unk1, &s_off1));
        check("unknown_to_offline", &s_unk1, &s_off1);
    }

    #[test]
    fn incremental_update_reuses_unchanged_status_rc_and_tracks_revision() {
        let agents = LiveAgents::default();
        let now = "2026-12-01T00:00:00Z"
            .parse::<chrono::DateTime<chrono::Utc>>()
            .unwrap();
        let make_snap = |b_state: &str, stage: &str| {
            let mut snap = Snapshot::default();
            snap.update(
                serde_json::json!({
                    "items": [
                        {"name": "alpha", "state": "busy", "online": true},
                        {"name": "beta", "state": b_state, "online": b_state != "offline"}
                    ]
                })
                .to_string()
                .as_bytes(),
            );
            snap.update_swarms(Some(
                serde_json::json!({
                    "items": [{
                        "name": "sw",
                        "status": "active",
                        "initiator": "alpha",
                        "members": ["beta"],
                        "integration": {
                            "stage": stage,
                            "since": "2026-12-01T00:00:00Z",
                            "limit_seconds": 1800
                        }
                    }]
                })
                .to_string()
                .as_bytes(),
            ));
            snap
        };
        let rev0 = agents.revision();
        assert!(agents.replace_at(make_snap("idle", "developing"), now));
        let rev1 = agents.revision();
        assert!(rev1 > rev0);
        let alpha_rc = agents.get("alpha");
        let beta_rc = agents.get("beta");

        // Unchanged poll within same minute: revision unchanged, Rc pointers reused.
        assert!(!agents.replace_at(
            make_snap("idle", "developing"),
            now + chrono::Duration::seconds(30),
        ));
        assert_eq!(agents.revision(), rev1);
        assert!(Rc::ptr_eq(&alpha_rc, &agents.get("alpha")));
        assert!(Rc::ptr_eq(&beta_rc, &agents.get("beta")));

        // Stage-only change: revision bumps, neither agent's Rc<Status> rebuilt.
        assert!(agents.replace_at(make_snap("idle", "queued"), now));
        let rev2 = agents.revision();
        assert!(rev2 > rev1);
        assert!(Rc::ptr_eq(&alpha_rc, &agents.get("alpha")));
        assert!(Rc::ptr_eq(&beta_rc, &agents.get("beta")));

        // Single-agent state change: unchanged agent's Rc<Status> stays reused.
        assert!(agents.replace_at(make_snap("blocked", "queued"), now));
        assert!(agents.revision() > rev2);
        assert!(Rc::ptr_eq(&alpha_rc, &agents.get("alpha")));
        assert!(!Rc::ptr_eq(&beta_rc, &agents.get("beta")));
        assert_eq!(agents.get("beta").state, AgentState::Blocked);
        assert_eq!(agents.active().unwrap()["beta"], AgentState::Blocked);
    }
}
