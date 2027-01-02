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
        home_move::HomeAway,
        runs::{Run, Runs},
    },
};
use futures::{StreamExt, channel::mpsc};
use gpui::{App, BorrowAppContext, Global, Task};

use super::{
    own_browsers::OwnKind,
    silence::{Silence, Silences},
};

/// How an agent is doing, as Agent Interface Core reports it.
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
    /// True when Core marked a non-offline state as `state_source: "stale"`.
    pub stale: bool,
    /// Sanitized evidence explaining why the state is stale (e.g. report age).
    pub stale_reason: Option<String>,
    /// Why nothing is known of the agent, in words: only in
    /// [`LiveAgents::known`], in the place of a state or beside a stale one.
    pub silence: Option<String>,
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
    /// How it is confined now and from its next start, as far as the
    /// service says.
    pub confinement: agent_interface_roster::profiles::access::Confinement,
}

impl Status {
    pub fn new(state: AgentState) -> Self {
        Self {
            state,
            online: state.online(),
            stale: false,
            stale_reason: None,
            silence: None,
            label: state.word().into(),
            since: None,
            reason: None,
            line: None,
            sidebar_runs: None,
            held: None,
            restart: None,
            runtime: None,
            confinement: Default::default(),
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
    listing: Option<crate::roster::Listing>,
    /// A settled edit outdates both the cached list and any earlier read still in flight.
    min_listing_seq: u64,
    statuses: HashMap<String, Rc<Status>>,
    /// The registered names, sorted, once asked for; cleared when the
    /// agents change.
    names: Option<Rc<[String]>>,
    active: Option<Rc<HashMap<String, AgentState>>>,
    unknown: Rc<Status>,
    unavailable: Rc<Status>,
    /// Why nothing is known of some of the agents.
    silences: Silences,
    /// Background runs from the profile's book.
    runs: Runs,
    /// Active runs by the name of the agent that started them, while it has
    /// that name.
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
    /// What Core says of the profile's home while it moves or has moved.
    away: Option<Rc<HomeAway>>,
    /// What the roster last said about not answering, with the age it gave.
    said: Option<String>,
    /// What Core says of the tmux on this computer, while its server and its
    /// program do not fit together.
    tmux_mismatch: Option<gpui::SharedString>,
    /// The run of Core whose answers the views go by.
    core_run: String,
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
            listing: None,
            min_listing_seq: 0,
            statuses: HashMap::new(),
            names: None,
            active: None,
            unknown: Rc::new(Status::new(AgentState::Unknown)),
            unavailable: Rc::new(Status::new(AgentState::Unavailable)),
            silences: Silences::default(),
            runs: Runs::default(),
            activity: HashMap::new(),
            background: None,
            offline_tick: Vec::new(),
            swarm_labels: HashMap::new(),
            swarm_labels_window: None,
            not_answering: false,
            away: None,
            said: None,
            tmux_mismatch: None,
            core_run: String::new(),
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

/// Each agent with active runs, and its reviews. The runs and the `roster` are
/// read apart, so the name of the agent that started a run can be another's by
/// now: where both say which registration they mean, it decides.
fn activity(runs: &Runs, roster: Option<&Snapshot>) -> HashMap<String, Rc<Activity>> {
    let listed = |name: &str| roster?.details.get(name)?.registration_id.as_deref();
    let mut started: HashMap<&str, Vec<&Run>> = HashMap::new();
    // A stale list is no longer what runs.
    for run in runs.active().iter().filter(|_| !runs.stale) {
        let Some(agent) = run.agent.as_deref() else {
            continue;
        };
        let started_by = run.agent_id.as_deref();
        if started_by.is_none_or(|own| listed(agent).is_none_or(|now| now == own)) {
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

/// What the person reads while Core does not answer, with how old the
/// last good read is, when there was one.
pub(super) fn not_answering(read: Option<std::time::Instant>) -> String {
    match read {
        Some(read) => format!(
            "Agent Interface Core is not answering · last read {} ago",
            super::views::ago_now(read.elapsed().as_secs_f64())
        ),
        None => "Agent Interface Core is not answering".into(),
    }
}

/// What a pane header, an agent's card and its access say while its mode
/// waits for a restart; nothing while it runs as it will start. Where the
/// mode that runs is not known, that is said rather than the mode
/// configured being shown as the one that runs.
pub(super) fn waiting_mode(
    confinement: agent_interface_roster::profiles::access::Confinement,
) -> Option<&'static str> {
    use agent_interface_roster::profiles::access::Mode;
    match (confinement.waiting(), confinement.waiting_unseen()) {
        (Some((Mode::Sandboxed, Mode::Unsandboxed)), _) => {
            Some("Running sandboxed, unsandboxed from next start")
        }
        (Some((Mode::Unsandboxed, Mode::Sandboxed)), _) => {
            Some("Running unsandboxed, sandboxed from next start")
        }
        (None, Some(Mode::Sandboxed)) => Some("Running mode not known, sandboxed from next start"),
        (None, Some(Mode::Unsandboxed)) => {
            Some("Running mode not known, unsandboxed from next start")
        }
        _ => None,
    }
}

/// Build one agent's drawn status from its runtime state and optional details.
fn build_status(value: &str, details: Option<&agent_interface_roster::AgentDetails>) -> Status {
    let mut status = Status::new(AgentState::from_runtime(value));
    if let Some(details) = details {
        status.since = details.state_since;
        status.runtime = details.runtime.clone();
        status.confinement = details.confinement();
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

/// One agent running on this machine, with its working folder and whether
/// it is currently working.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LocalAgent {
    /// Its name; a swarm's agent goes by the agent that started the swarm,
    /// and by none when that is not known.
    pub name: String,
    pub folder: std::path::PathBuf,
    pub working: bool,
    /// Whether a swarm brought it.
    pub swarm: bool,
}

/// The agent `name` works for: itself, or for a swarm's agent the first
/// standing one above it. None when the roster does not say.
fn works_for<'a>(snapshot: &'a Snapshot, name: &'a str) -> Option<&'a str> {
    let mut at = name;
    // No more steps than agents, so one placed under itself ends too.
    for _ in 0..snapshot.details.len() {
        let agent = snapshot.details.get(at)?;
        if !agent.swarm_agent {
            return Some(at);
        }
        at = agent.superior.as_deref()?;
    }
    None
}

/// Whether `details` describes an agent that runs on `local` (the connected
/// machine, or no named machine).
fn runs_on_machine(details: &agent_interface_roster::AgentDetails, local: &str) -> bool {
    details
        .machine
        .as_ref()
        .is_none_or(|machine| machine.id == local)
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

    /// Local file paths and uploads both need a recent, successful roster read.
    pub fn freshly_registered(&self, name: &str) -> bool {
        self.registered(name) == Some(true)
            && self
                .observed_at()
                .is_some_and(|at| at.elapsed() < TOLERANCE)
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

    /// The registered agents that the home calls offline, so those that are not in
    /// [`Self::active`], sorted by name. Without the ones a swarm brought, as in
    /// Team. None until a roster read without an error. What is known of each,
    /// [`Self::known`] says: it may run all the same.
    pub fn offline(&self) -> Option<Vec<String>> {
        let names = self.names()?;
        let current = self.0.current.borrow();
        let snapshot = current.snapshot.as_ref()?;
        let offline = names.iter().filter(|name| {
            let status = current.statuses.get(*name);
            let details = snapshot.details.get(*name);
            status.is_some_and(|status| status.state == AgentState::Offline)
                && !details.is_some_and(|details| details.swarm_agent)
        });
        Some(offline.cloned().collect())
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

    /// Whether the profile has no agent and this computer is its Home, where the
    /// first one starts: by the newest read, as for [`Self::absent`]. An agent
    /// that has stopped is still one.
    pub fn none_registered(&self) -> bool {
        let current = self.0.current.borrow();
        let local = self.0.origin.as_ref();
        current.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.error.is_none()
                && snapshot
                    .observed_at
                    .is_some_and(|read| read.elapsed() < TOLERANCE)
                && snapshot.states.is_empty()
                && snapshot.machines.iter().any(|machine| {
                    machine.home == Some(true)
                        && local.is_some_and(|local| local.installation_id == machine.id)
                })
        })
    }

    /// How the agent `name` is, as far as anybody knows: one that the home lists
    /// as stopped before its machine has said so may run. Its state is then not
    /// known, and the status says why. A stale state stays, with the reason
    /// beside it while the agent's machine is out of reach.
    pub fn known(&self, name: &str) -> Rc<Status> {
        self.judged(name, self.get(name))
    }

    /// What [`Self::known`] makes of a `status` of the agent `name`, also of one
    /// that was read apart from the roster.
    pub fn judged(&self, name: &str, status: Rc<Status>) -> Rc<Status> {
        let explained = if status.stale {
            let silences = &self.0.current.borrow().silences;
            let machine = self.machine(name);
            machine.is_some_and(|machine| silences.out_of_reach(&machine.id))
        } else {
            matches!(status.state, AgentState::Offline | AgentState::Unknown)
        };
        let Some(silence) = self.silence(name).filter(|_| explained) else {
            return status;
        };
        let mut known = (*status).clone();
        known.silence = Some(silence.words());
        if !known.stale {
            known.state = AgentState::Unknown;
            known.label = known.state.word().into();
            known.since = None;
        }
        Rc::new(known)
    }

    /// Why nothing is known of the agent `name`, which its state does not say:
    /// the home may list one as stopped that runs.
    pub fn silence(&self, name: &str) -> Option<Silence> {
        self.0.current.borrow().silences.get(name).cloned()
    }

    /// Whether the agent `name` is known to run.
    pub fn runs(&self, name: &str) -> bool {
        let status = self.known(name);
        status.online && !status.stale && status.silence.is_none()
    }

    /// Whether the agent `name` is known to have stopped.
    pub fn stopped(&self, name: &str) -> bool {
        self.get(name).state == AgentState::Offline && self.silence(name).is_none()
    }

    /// Whether the home says itself that it does not know if the agent `name`
    /// runs, though its machine is connected. That can last, so it may be started.
    /// Not of one that is online, whose state alone cannot be read, nor of one
    /// for which the home does not say whether it is.
    pub fn unheard(&self, name: &str) -> bool {
        let current = self.0.current.borrow();
        let snapshot = current.snapshot.as_ref().filter(|s| s.error.is_none());
        let Some(details) = snapshot
            .filter(|snapshot| snapshot.states.get(name).is_some_and(|s| s == "unknown"))
            .and_then(|snapshot| snapshot.details.get(name))
            .filter(|details| details.online == Some(false))
        else {
            return false;
        };
        let local = self.0.origin.as_ref();
        let local = local.map(|origin| origin.installation_id.as_str());
        let away = matches!(current.silences.get(name), Some(Silence::Away { .. }));
        !away && current.silences.connected(details.machine.as_ref(), local)
    }

    /// Whether an agent that is [`Self::unheard`] may be started. Not on this
    /// computer while its tmux does not fit together: a start could not see
    /// whether the agent runs. Core says nothing of the tmux on another one.
    pub fn may_start_unheard(&self, name: &str) -> bool {
        self.unheard(name) && !(self.tmux_mismatch().is_some() && self.runs_here(name))
    }

    /// What Core says of the tmux on this computer, as it wrote it, while the
    /// server that runs there and its program do not fit together.
    pub fn tmux_mismatch(&self) -> Option<gpui::SharedString> {
        self.0.current.borrow().tmux_mismatch.clone()
    }

    /// Take in what Core says of the tmux on this computer. Whether that changed.
    pub(super) fn set_tmux_mismatch(&self, said: Option<String>) -> bool {
        let mut current = self.0.current.borrow_mut();
        let changed = current.tmux_mismatch.as_deref() != said.as_deref();
        if changed {
            current.tmux_mismatch = said.map(Into::into);
            current.revision = current.revision.wrapping_add(1);
        }
        changed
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

    /// Whether the agent registered as `registration` is a swarm's, by the
    /// newest roster read. A later failed read does not change what it is.
    pub fn is_swarm_agent(&self, registration: &str) -> bool {
        let current = self.0.current.borrow();
        current.snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.details.values().any(|details| {
                details.swarm_agent && details.registration_id.as_deref() == Some(registration)
            })
        })
    }

    /// Whether the agent's own browser of `kind` is recorded open: none
    /// while no current observation is read, so an unread or failed read
    /// never reads as closed.
    pub fn browser_open(&self, kind: OwnKind, name: &str) -> Option<bool> {
        let current = self.0.current.borrow();
        let snapshot = current.snapshot.as_ref().filter(|s| s.error.is_none())?;
        Some(
            snapshot
                .details
                .get(name)
                .and_then(|details| kind.link(details))
                .is_some_and(|browser| browser.open),
        )
    }

    /// Every agent's own browser of `kind` on record, by agent; none while
    /// no current observation is read.
    pub fn browsers(
        &self,
        kind: OwnKind,
    ) -> Option<Vec<(String, agent_interface_roster::AgentBrowserLink)>> {
        let current = self.0.current.borrow();
        let snapshot = current.snapshot.as_ref().filter(|s| s.error.is_none())?;
        Some(
            snapshot
                .details
                .iter()
                .filter_map(|(name, details)| Some((name.clone(), kind.link(details)?.clone())))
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
            .is_some_and(|details| runs_on_machine(details, local))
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

    /// Agents of the newest successful observation that run on this machine
    /// (matching [`Self::runs_here`]) and have a folder, with whether each is
    /// working. Returns `None` before any roster read has succeeded (or on an
    /// unbound source); a later failed read retains the last good roster so
    /// repositories do not vanish while Core restarts.
    pub fn local_agents(&self) -> Option<Vec<LocalAgent>> {
        let local = self
            .0
            .origin
            .as_ref()
            .map(|origin| origin.installation_id.as_str())?;
        let current = self.0.current.borrow();
        let snapshot = current.snapshot.as_ref()?;
        snapshot.observed_at?;
        let fresh = snapshot.error.is_none();
        Some(
            snapshot
                .details
                .iter()
                .filter(|(_, details)| runs_on_machine(details, local))
                .filter_map(|(name, details)| {
                    let dir = details.dir.as_deref().filter(|dir| !dir.is_empty())?;
                    let working = fresh
                        && current
                            .statuses
                            .get(name)
                            .is_some_and(|status| status.state.working() && !status.stale);
                    Some(LocalAgent {
                        name: works_for(snapshot, name).unwrap_or_default().to_owned(),
                        folder: std::path::PathBuf::from(dir),
                        working,
                        swarm: details.swarm_agent,
                    })
                })
                .collect(),
        )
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

    /// Whether the roster is reported unavailable because Core did not
    /// answer, rather than because it refused the read.
    pub fn not_answering(&self) -> bool {
        let current = self.0.current.borrow();
        current.not_answering && current.reported_unavailable()
    }

    /// What Core says of the profile's home while it moves or has moved. The
    /// roster last read stays meanwhile: the window says it once for all.
    pub fn away(&self) -> Option<Rc<HomeAway>> {
        self.0.current.borrow().away.clone()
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

    /// When the roster shown was asked for, if it has been read.
    pub fn asked_at(&self) -> Option<std::time::Instant> {
        self.0.current.borrow().snapshot.as_ref()?.asked_at
    }

    /// The latest full list request on this verified connection.
    pub fn listing(&self, connection: &Connection) -> Option<crate::roster::Listing> {
        if self.0.connection_key.as_ref() != Some(&connection.connection_key())
            || !self.belongs_to(connection.identity())
        {
            return None;
        }
        let current = self.0.current.borrow();
        current
            .listing
            .as_ref()
            .filter(|list| list.seq >= current.min_listing_seq)
            .cloned()
    }

    /// Drop every list asked for before now and read again. Each pane hears of
    /// it, so one that shows an older list says so. Called where Core's answer
    /// to a change arrives, as that can outlive the pane it was made in.
    pub fn outdate_listings(&self, cx: &mut App) {
        self.0.current.borrow_mut().min_listing_seq = crate::roster::next_read_seq();
        self.read_now();
        if cx.has_global::<Sources>() {
            cx.update_global::<Sources, _>(|_, _| {});
        }
    }

    /// The first request whose list still counts.
    pub fn listing_cutoff(&self) -> u64 {
        self.0.current.borrow().min_listing_seq
    }

    /// Ask for one read of the roster now, not only when the next is due.
    pub fn read_now(&self) {
        if let Some(roster) = &self.0.roster.0 {
            roster.read_now();
        }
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
        let missed = snapshot.error.is_some();
        if snapshot
            .observed_at
            .is_some_and(|read| read.elapsed() < TOLERANCE)
        {
            // A failed read carries the last good roster, which may be newer
            // than the one shown when an unread success was replaced.
            snapshot.error = None;
        }
        let changed = self.replace(snapshot);
        if missed {
            // After the roster it kept, which is older than the failure.
            self.0.current.borrow_mut().silences.missed();
        }
        changed
    }

    fn replace(&self, snapshot: Snapshot) -> bool {
        self.replace_at(snapshot, chrono::Utc::now())
    }

    fn replace_at(&self, mut snapshot: Snapshot, now: chrono::DateTime<chrono::Utc>) -> bool {
        // For online agents Core supplies the read time, not the time of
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
        let local = self.0.origin.as_ref();
        let local = local.map(|origin| origin.installation_id.as_str());
        let mut guard = self.0.current.borrow_mut();
        let current = &mut *guard;
        // Neither where a state comes from nor a heartbeat is drawn, but both
        // may change what is known of an agent.
        let silences_changed = current
            .silences
            .read(&snapshot, local, now.timestamp() as f64);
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
        let any_change = changed || tick_changed || silences_changed;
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
        swarm_agent: a_swarm_agent,
        superior: a_superior,
        machine: a_machine,
        online: a_online,
        runtime: a_runtime,
        mode: a_mode,
        live_mode: a_live_mode,
        mode_pending_until_restart: a_mode_pending,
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
        preview_browser: a_preview_browser,
    } = a;
    let agent_interface_roster::AgentDetails {
        registration_id: b_registration_id,
        swarm_agent: b_swarm_agent,
        superior: b_superior,
        machine: b_machine,
        online: b_online,
        runtime: b_runtime,
        mode: b_mode,
        live_mode: b_live_mode,
        mode_pending_until_restart: b_mode_pending,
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
        preview_browser: b_preview_browser,
    } = b;
    if !(a_registration_id == b_registration_id
        && a_swarm_agent == b_swarm_agent
        && a_superior == b_superior
        && a_machine == b_machine
        && a_online == b_online
        && a_runtime == b_runtime
        && a_mode == b_mode
        && a_live_mode == b_live_mode
        && a_mode_pending == b_mode_pending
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
        && a_browser == b_browser
        && a_preview_browser == b_preview_browser)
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
        version: a_version,
    } = a;
    let agent_interface_roster::ProfileMachine {
        id: b_id,
        name: b_name,
        home: b_home,
        state: b_state,
        joined_at: b_joined_at,
        last_seen: b_last_seen,
        version: b_version,
    } = b;
    a_id == b_id
        && a_name == b_name
        && a_home == b_home
        && a_state == b_state
        && a_joined_at == b_joined_at
        && a_version == b_version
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

/// [`LiveAgents::outdate_listings`] for a change that outlives the view and the
/// connection it was sent from.
pub(super) fn outdate_listings(identity: &Identity, cx: &mut App) {
    let Some(sources) = cx.try_global::<Sources>() else {
        return;
    };
    let live: Vec<_> = sources
        .0
        .iter()
        .filter(|((origin, _), _)| origin == identity)
        .filter_map(|(_, source)| source.upgrade())
        .collect();
    for source in live {
        LiveAgents(source).outdate_listings(cx);
    }
}

/// Whether each open navigation window is visible. Only those windows show
/// the roster.
#[derive(Default)]
struct Windows(HashMap<gpui::WindowId, bool>);
impl Global for Windows {}

/// Whether the rosters are shown: while any navigation window is visible,
/// or before one has said otherwise.
fn shown<K>(windows: &HashMap<K, bool>) -> bool {
    windows.is_empty() || windows.values().any(|visible| *visible)
}

fn rosters_shown(cx: &App) -> bool {
    cx.try_global::<Windows>()
        .is_none_or(|windows| shown(&windows.0))
}

/// Note whether a navigation window is visible, or `None` once it closed,
/// and pace every profile's roster to match: slowed while none is visible,
/// read at once when one is.
pub(super) fn window_shown(window: gpui::WindowId, visible: Option<bool>, cx: &mut App) {
    let windows = &mut cx.default_global::<Windows>().0;
    match visible {
        Some(visible) => windows.insert(window, visible),
        None => windows.remove(&window),
    };
    let closed = windows.is_empty();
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
    /// Keep a test snapshot stable even if a poll already queued a wake.
    #[cfg(test)]
    pub(super) fn stop_updates(&self) {
        self.0.updates.borrow_mut().take();
    }

    #[cfg(test)]
    pub(super) fn for_identity(origin: Identity, snapshot: Snapshot) -> Self {
        let agents = Self(Rc::new(Source {
            origin: Some(origin),
            ..Source::default()
        }));
        agents.replace(snapshot);
        agents
    }

    /// Take the newest read in once more, as if it had come `later`.
    #[cfg(test)]
    pub(super) fn read_again_after(&self, later: std::time::Duration) {
        let snapshot = self.0.current.borrow().snapshot.clone();
        let mut snapshot = snapshot.expect("a roster");
        snapshot.observed_at = snapshot.observed_at.map(|at| at + later);
        self.update(snapshot);
    }

    #[cfg(test)]
    pub(super) fn set_activity(&self, name: &str, activity: Activity) {
        self.0
            .current
            .borrow_mut()
            .activity
            .insert(name.into(), Rc::new(activity));
    }

    pub fn belongs_to(&self, identity: &Identity) -> bool {
        self.0.origin.as_ref() == Some(identity)
    }

    fn update_bound(&self, mut update: crate::roster::BoundRosterUpdate) -> bool {
        if self.0.origin.as_ref() != Some(&update.identity) {
            return false;
        }
        let (runs, restarted) = {
            let mut guard = self.0.current.borrow_mut();
            let current = &mut *guard;
            current.listing = update.listing;
            let restarted = current.core_run != update.core_run;
            current.core_run = update.core_run;
            let changed = current.runs != update.runs;
            if changed {
                current.runs = update.runs;
            }
            (changed, restarted)
        };
        let tmux = self.set_tmux_mismatch(update.tmux_mismatch.take());
        self.0.current.borrow_mut().not_answering =
            update.error == Some(agent_interface_roster::profiles::Error::Unavailable);
        let away = {
            let mut current = self.0.current.borrow_mut();
            let changed = current.away.as_deref() != update.away.as_ref();
            if changed {
                current.away = update.away.take().map(Rc::new);
            }
            changed
        };
        let roster = match update.error {
            None => self.update(update.snapshot),
            Some(error) if error.home_refusal().is_some() => {
                // One never read stays so, rather than being empty.
                update.snapshot.error = None;
                update.snapshot.observed_at.is_some() && self.replace(update.snapshot)
            }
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
        if runs || roster {
            let mut guard = self.0.current.borrow_mut();
            let current = &mut *guard;
            current.activity = activity(&current.runs, current.snapshot.as_ref());
        }
        // The wording, and the age it gives, change while the roster stays.
        let said = self.not_answering_text();
        let reworded =
            std::mem::replace(&mut self.0.current.borrow_mut().said, said.clone()) != said;
        // What Core can do now may differ, and every view goes by it.
        if runs || reworded || restarted || away {
            let mut guard = self.0.current.borrow_mut();
            let current = &mut *guard;
            current.revision = current.revision.wrapping_add(1);
        }
        runs || roster || reworded || restarted || tmux || away
    }

    /// What the agents row says while Core is not answering.
    fn not_answering_text(&self) -> Option<String> {
        self.not_answering()
            .then(|| not_answering(self.observed_at()))
    }

    fn take_update(&self) -> Option<bool> {
        let source = self.0.roster.0.as_ref()?;
        source.take_update().map(|update| self.update_bound(update))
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
                if LiveAgents(source).take_update().is_some() {
                    // Each window and view redraws for a change in a roster it
                    // shows, a hidden one when it shows again. Notify even on
                    // unchanged status: each window's observer tries its
                    // pending swarm-tab closures again, which may have waited
                    // for a save or edit to finish.
                    cx.update_global::<Sources, _>(|_, _| {});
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
            listing: None,
            snapshot,
            error: None,
            away: None,
            runs: Runs::default(),
            tmux_mismatch: None,
            core_run: String::new(),
        }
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

    /// Each read brings what Core says of tmux: the windows are drawn anew only
    /// once that changes.
    /// A run goes by the registration that started it, where both are known: the
    /// roster can list another agent under that name while the runs stay as they were.
    #[test]
    fn a_kept_run_stays_with_the_agent_that_started_it() {
        use agent_interface_roster::profiles::runs::Book;

        let identity = origin("profile", "lifecycle");
        let (own, another) = ("a".repeat(32), "b".repeat(32));
        let (own, another) = (Some(own.as_str()), Some(another.as_str()));
        for (started_by, listed, shown) in [
            (own, own, true),
            (own, another, false),
            // An older Core names no registration.
            (None, another, true),
            (own, None, true),
        ] {
            let run = serde_json::json!({
                "run_id": "1".repeat(32), "agent_id": started_by, "agent": "worker",
                "kind": "review", "label": "Review", "state": "running",
            });
            let mut book = Book::default();
            book.apply(
                serde_json::from_value(run).unwrap(),
                std::time::Instant::now(),
            );
            let agents = LiveAgents::for_identity(identity.clone(), Snapshot::default());
            // The runs are the same in both updates: only the roster changes.
            for (registration, shown) in [(started_by, true), (listed, shown)] {
                let mut update = observation(&identity, "offline");
                let worker = update.snapshot.details.get_mut("worker").unwrap();
                worker.registration_id = registration.map(str::to_owned);
                update.runs = book.runs().clone();
                agents.update_bound(update);
                let case = format!("{started_by:?}, {registration:?}");
                assert_eq!(agents.activity("worker").is_some(), shown, "{case}");
                let kept = agents.offline_with_reviews();
                assert_eq!(kept.contains(&"worker".to_owned()), shown, "{case}");
            }
        }
    }

    #[test]
    fn what_core_says_of_tmux_is_news_once() {
        let identity = origin("a", "1");
        let agents = LiveAgents::for_identity(identity.clone(), Snapshot::default());
        let read = |said: Option<&str>| {
            let mut update = observation(&identity, "idle");
            update.tmux_mismatch = said.map(str::to_owned);
            agents.update_bound(update)
        };
        read(None);
        let said = "The tmux server here is of another version.";
        assert!(read(Some(said)));
        assert_eq!(agents.tmux_mismatch().as_deref(), Some(said));
        assert!(!read(Some(said)), "nothing new");
        assert!(read(None));
        assert_eq!(agents.tmux_mismatch(), None);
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

    /// The window says it once for the whole profile, however long it takes.
    #[test]
    fn a_home_that_is_away_leaves_the_roster_as_last_read() {
        use agent_interface_roster::profiles::Error;
        let mut sources = Sources::default();
        let identity = origin("a", "1");
        let agents = acquire(&mut sources, identity.clone());
        let refused = |state, long_ago| {
            let mut update = observation(&identity, state);
            if long_ago {
                update.snapshot.observed_at = update
                    .snapshot
                    .observed_at
                    .and_then(|at| at.checked_sub(TOLERANCE * 2));
            }
            update.snapshot.unavailable();
            update.error = Some(Error::HomeMoved);
            update.away = Some(HomeAway::Moved {
                home: Some("studio".into()),
            });
            update
        };
        agents.update_bound(observation(&identity, "busy"));
        assert!(agents.update_bound(refused("busy", true)));
        assert_eq!(agents.get("worker").state, AgentState::Working);
        assert!(agents.away().is_some() && !agents.not_answering());
        // Said again, nothing changes and nothing is drawn.
        assert!(!agents.update_bound(refused("busy", true)));
        agents.update_bound(observation(&identity, "idle"));
        assert!(agents.away().is_none());
        // One that was never read is not shown as empty.
        let unread = acquire(&mut sources, origin("b", "1"));
        let mut update = refused("busy", false);
        update.identity = origin("b", "1");
        update.snapshot = Snapshot::default();
        assert!(unread.update_bound(update));
        assert!(!unread.observed());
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

    #[test]
    fn a_heartbeat_changes_the_roster_only_once_it_proves_that_an_agent_stopped() {
        let agents = LiveAgents::default();
        let start = std::time::Instant::now();
        let read = |minute: u8| {
            let mut snapshot = Snapshot::default();
            snapshot.update(
                br#"{"items":[{"name":"worker","state":"offline","state_source":"default",
                     "machine":{"id":"b","name":"laptop"}}]}"#,
            );
            let machines = format!(
                r#"{{"machines":[{{"id":"b","name":"laptop","home":false,"state":"online","last_seen":"2026-11-22T12:{minute:02}:00Z"}}]}}"#
            );
            snapshot.update_machines(Some(machines.as_bytes()));
            let after = std::time::Duration::from_secs(60 * u64::from(minute));
            snapshot.observed_at = Some(start + after);
            snapshot
        };
        assert!(agents.update(read(1)));
        assert!(!agents.update(read(2)), "a heartbeat");
        assert!(!agents.stopped("worker"));
        assert!(agents.update(read(4)), "nothing else came");
        assert!(agents.stopped("worker"));

        let mut missed = read(4);
        missed.unavailable();
        assert!(!agents.update(missed));
        assert!(agents.stopped("worker"));
    }

    /// The home may list an agent as not known until it has read it. What it pushes
    /// comes of a report: the agent has stopped, or it runs in a state nobody knows.
    #[test]
    fn a_pushed_state_ends_that_nobody_knows_whether_an_agent_runs() {
        use agent_interface_roster::profiles::Change;

        let registration = "019a7b201f007a528b136c4d2e9f0a17";
        let listed = |online: Option<bool>| {
            let agents = serde_json::json!({"items": [{
                "name": "worker", "registration_id": registration,
                "state": "unknown", "state_source": "default", "online": online,
                "machine": {"id": "installation", "name": "laptop"},
            }]});
            let mut snapshot = Snapshot::default();
            snapshot.update(agents.to_string().as_bytes());
            snapshot
        };
        let read = |snapshot| LiveAgents::for_identity(origin("profile", "lifecycle"), snapshot);
        assert!(!read(listed(None)).unheard("worker"), "the home is older");
        for (state, stopped) in [("offline", true), ("unknown", false)] {
            let mut snapshot = listed(Some(false));
            let agents = read(snapshot.clone());
            assert!(agents.unheard("worker"));
            assert!(snapshot.apply(&Change::State {
                agent: "worker".into(),
                registration_id: registration.into(),
                state: state.into(),
                reason: None,
                since: None,
                issue: None,
            }));
            agents.update(snapshot);
            assert!(!agents.unheard("worker"), "{state}");
            assert_eq!(agents.stopped("worker"), stopped, "{state}");
        }
    }

    /// Core goes on listing the last state it heard. That it is old can also come
    /// of the agent's own report, on a machine that is there.
    #[test]
    fn an_old_state_has_a_reason_while_the_agents_machine_is_out_of_reach() {
        let known = |source: &str, machine: &str| {
            let mut snapshot = Snapshot::default();
            let agents = format!(
                r#"{{"items":[{{"name":"worker","state":"busy","state_source":"{source}",
                     "evidence":["reported 9m ago"],"machine":{{"id":"b","name":"laptop"}}}}]}}"#
            );
            snapshot.update(agents.as_bytes());
            let machines = format!(
                r#"{{"machines":[{{"id":"b","name":"laptop","home":false,"state":"{machine}"}}]}}"#
            );
            snapshot.update_machines(Some(machines.as_bytes()));
            let agents = LiveAgents::default();
            agents.update(snapshot);
            agents.known("worker")
        };
        let away = known("stale", "offline");
        assert_eq!(away.silence.as_deref(), Some("laptop is out of reach"));
        assert_eq!((away.state, away.stale), (AgentState::Working, true));
        assert_eq!(away.stale_reason.as_deref(), Some("reported 9m ago"));
        assert_eq!(known("stale", "online").silence, None);
        assert_eq!(known("push", "offline").silence, None);
    }

    #[test]
    fn a_swarms_agents_work_under_the_name_of_the_one_that_started_it() {
        let mut snapshot = Snapshot::default();
        snapshot.update(
            br#"{"items":[
                {"name":"lead","state":"idle","dir":"/work/atlas","role":"main","superior":"boss"},
                {"name":"fix-coordinator","state":"idle","dir":"/work/fix","role":"swarm_coordinator","tags":["swarm:fix"],"superior":"lead"},
                {"name":"fix-coder","state":"busy","dir":"/work/fix","role":"swarm_member","tags":["swarm:fix"],"superior":"fix-coordinator"},
                {"name":"lost-coder","state":"busy","dir":"/work/lost","role":"swarm_member","tags":["swarm:lost"],"superior":"gone"},
                {"name":"round-a","state":"idle","dir":"/work/round","role":"swarm_member","tags":["swarm:round"],"superior":"round-b"},
                {"name":"round-b","state":"idle","dir":"/work/round","role":"swarm_member","tags":["swarm:round"],"superior":"round-a"}
            ]}"#,
        );
        let agents = LiveAgents::for_identity(origin("a", "1"), snapshot);
        let listed: Vec<_> = agents
            .local_agents()
            .unwrap()
            .into_iter()
            .map(|agent| (agent.name, agent.folder, agent.working, agent.swarm))
            .collect();
        let row = |name: &str, folder: &str, working: bool, swarm: bool| {
            let folder = std::path::PathBuf::from(folder);
            (name.to_owned(), folder, working, swarm)
        };
        assert_eq!(
            listed,
            [
                row("lead", "/work/fix", true, true),
                row("lead", "/work/fix", false, true),
                row("lead", "/work/atlas", false, false),
                // Who started these is not known, so they have no name.
                row("", "/work/lost", true, true),
                row("", "/work/round", false, true),
                row("", "/work/round", false, true),
            ]
        );
    }

    #[test]
    fn local_agents_lists_here_with_folder_and_working_state() {
        let mut snapshot = Snapshot::default();
        snapshot.update(
            br#"{"items":[
                {"name":"alpha","state":"busy","dir":"/work/alpha","machine":{"id":"installation","name":"here"}},
                {"name":"beta","state":"idle","dir":"/work/beta"},
                {"name":"gamma","state":"starting","dir":"/work/gamma","machine":{"id":"installation","name":"here"}},
                {"name":"remote","state":"busy","dir":"/work/remote","machine":{"id":"other","name":"there"}},
                {"name":"no-dir","state":"busy","machine":{"id":"installation","name":"here"}},
                {"name":"empty-dir","state":"busy","dir":"","machine":{"id":"installation","name":"here"}}
            ]}"#,
        );
        let agents = LiveAgents::for_identity(origin("a", "1"), snapshot.clone());
        assert_eq!(
            agents.local_agents(),
            Some(vec![
                LocalAgent {
                    name: "alpha".into(),
                    folder: std::path::PathBuf::from("/work/alpha"),
                    working: true,
                    swarm: false,
                },
                LocalAgent {
                    name: "beta".into(),
                    folder: std::path::PathBuf::from("/work/beta"),
                    working: false,
                    swarm: false,
                },
                LocalAgent {
                    name: "gamma".into(),
                    folder: std::path::PathBuf::from("/work/gamma"),
                    working: true,
                    swarm: false,
                },
            ])
        );
        // folders() remains unchanged for Documents and includes remote folders.
        let remote_dir = std::path::PathBuf::from("/work/remote");
        assert!(agents.folders().contains(&remote_dir));

        // A later failed read retains the last good roster's agents and folders
        // (with working cleared while unavailable), instead of shrinking to empty.
        let mut failed = snapshot;
        failed.unavailable();
        let failed_agents = LiveAgents::for_identity(origin("a", "1"), failed);
        assert_eq!(
            failed_agents.local_agents(),
            Some(vec![
                LocalAgent {
                    name: "alpha".into(),
                    folder: std::path::PathBuf::from("/work/alpha"),
                    working: false,
                    swarm: false,
                },
                LocalAgent {
                    name: "beta".into(),
                    folder: std::path::PathBuf::from("/work/beta"),
                    working: false,
                    swarm: false,
                },
                LocalAgent {
                    name: "gamma".into(),
                    folder: std::path::PathBuf::from("/work/gamma"),
                    working: false,
                    swarm: false,
                },
            ])
        );

        // Before any successful read (never observed, or failed first read),
        // local_agents returns None rather than an empty list.
        let mut unread_failed = Snapshot::default();
        unread_failed.unavailable();
        assert_eq!(
            LiveAgents::for_identity(origin("a", "1"), unread_failed).local_agents(),
            None
        );
        assert_eq!(LiveAgents::default().local_agents(), None);

        // A successful empty roster returns Some(empty), distinct from None.
        let mut empty_snapshot = Snapshot::default();
        empty_snapshot.update(br#"{"items":[]}"#);
        assert_eq!(
            LiveAgents::for_identity(origin("a", "1"), empty_snapshot).local_agents(),
            Some(Vec::new())
        );
    }
}
