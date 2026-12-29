//! Restart choices for permission and setting changes on the selected agent's
//! detail panel.
//!
//! Shown above the folds whenever Core's `restart_context` reports pending
//! changes, an unknown launch state, or a pending revocation. Live changes
//! need no restart. A restart finishes SSH revocation, but Core blocks it
//! while any other revocation is pending.
use super::super::{NOT_SENT, apart, selection};
use super::{Pane, Shown, inline_error, model};
use crate::desktop::{
    components::{self as ui, Button, Tone},
    design::{colors, tokens},
    name::{NameEvent, NameField},
    views::connections::hinted,
};
use agent_interface_roster::{
    feedback::{self, RegistrationTell},
    profiles::{
        access::{
            Agent, AgentAccess, Entry, ExtraControl, Grant, GrantStatus, LaunchState, Mode,
            PendingChange, PendingRevocation, RESTART_REASON_MAX_CHARS, RestartContext,
            RestartFailure, RestartJob, valid_restart_reason,
        },
        runtime_accounts::RestartStatus,
    },
};
use gpui::{Context, Div, Entity, Subscription, Window, div, prelude::*, px};
use std::collections::HashMap;

#[cfg(all(test, target_os = "linux"))]
mod dispatch_tests;

fn dispatch_restart(
    executor: &gpui::BackgroundExecutor,
    connection: super::Connection,
    access: AgentAccess,
    typed: String,
) -> Option<gpui::Task<Result<RestartJob, RestartFailure>>> {
    let reply = apart("agent-lifecycle", move || {
        connection
            .restart_with_context(&access, &typed)
            .map_err(Box::new)
    })?;
    Some(executor.spawn(async move {
        match reply.await {
            Ok(result) => result.map_err(|error| *error),
            Err(_) => Err(RestartFailure::Unknown(super::Error::Unavailable)),
        }
    }))
}

/// Default message sent by "Ask agent to restart" (matches Core's
/// `tell-expected-registration.json` fixture).
pub(super) const ASK_RESTART_MESSAGE: &str =
    "Please finish your current step and restart to pick up the updated access settings.";

/// Agent name + durable registration that a confirmation or restart operation
/// is bound to. Any registration change invalidates it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Bound {
    pub agent: String,
    pub registration_id: String,
}

/// Open "Restart now" confirmation draft with a typed reason. Cleared on
/// selection, tab, or registration change without dropping an in-flight
/// operation.
pub(super) struct Confirming {
    pub bound: Bound,
    /// Exact `RestartContext` captured when the person opened "Restart now";
    /// sent verbatim as `expected_restart_context`.
    pub context: RestartContext,
    /// Reason field (1..=500 chars per Core); preserved on validation errors
    /// and 422 refusals.
    pub reason: Entity<NameField>,
    /// Inline validation or Core refusal message.
    pub error: Option<String>,
    /// Whether the guarded restart POST is currently in flight.
    pub sending: bool,
    _events: Subscription,
    _focus: Subscription,
}

/// State of an accepted restart job tracked strictly by its returned job ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum JobState {
    /// Accepted by Core (`status == pending`). Never presented as completed.
    Accepted,
    /// Core reported `completed`. Does not by itself claim settings are live;
    /// access is refreshed to verify live state.
    Completed,
    /// Core reported `failed` (including `result.reason_code=stale_restart_context`).
    /// Shows Core's `result.reason`, refreshes access, and requires a new confirm.
    Failed(Option<String>),
    /// Status unrecognized, or job no longer retained (`None`).
    Unknown(String),
}

/// Restart action result or in-flight operation for one bound agent
/// registration. Retained across agent selection switches so `A -> B -> A`
/// never unlocks a duplicate restart, drops an accepted job ID, or loses an
/// uncertain/failed outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Status {
    /// Person chose "Apply on next restart": saved state kept, no request sent.
    ApplyOnNextRestart,
    /// "Ask agent to restart" request is in flight.
    Asking,
    /// Guarded "Restart now" POST is in flight.
    Restarting,
    /// Core accepted the message: shown as asked, never as done.
    Asked(String),
    /// Core returned 409 `registration_changed`: nothing was delivered.
    RegistrationChanged(String),
    /// Core refused the ask request: nothing was delivered.
    AskRefused(String),
    /// Ask delivery could not be confirmed: may have arrived, no auto-retry.
    AskUnknown(String),
    /// Guarded restart hit 409 `stale_restart_context` (or context changed
    /// while open): confirmation closed, access refreshed, must confirm again.
    StaleContext(String),
    /// Guarded restart answer was lost or had no job ID: confirmation closed,
    /// access refreshed, never resend and never adopt history.
    RestartUnknown(String),
    /// Guarded restart returned an identifiable job ID.
    Job {
        id: i64,
        /// Initial phase from the POST reply; cleared once history polling runs.
        phase: Option<String>,
        state: JobState,
    },
}

/// Per-agent operation state pinned to the agent's durable registration ID.
pub(super) struct AgentOp {
    pub registration_id: String,
    pub generation: u64,
    pub status: Status,
    /// Minimum request sequence required from a fresh successful
    /// `GET /api/agents/{name}/access` to release the post-result refresh hold.
    pub refresh_min_seq: Option<u64>,
    pub job_polling: bool,
    /// Whether the accepted job's last status read failed: how it stands is
    /// not known until one works.
    pub poll_failed: bool,
}

/// Per-pane restart workflow state: one open confirmation draft plus
/// per-agent registration-pinned operations that survive selection switches.
#[derive(Default)]
pub(super) struct State {
    pub confirming: Option<Confirming>,
    pub operations: HashMap<String, AgentOp>,
    next_generation: u64,
}

/// Which restart/revocation card renders above the folds for the selected agent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CardKind {
    /// Absent `restart_context` (older Core) and no status/revocation, or no
    /// pending changes / unknown launch state.
    Hidden,
    /// A pending revocation that cannot be attributed solely to commands.
    RevocationPending,
    /// Restart is blocked while Core stops a command, even though the agent runs.
    StoppingCommand,
    /// `restart_context` failed registration/revision/guard validation.
    ContextInvalid,
    /// Waiting for a fresh post-result detail read after stale/lost/terminal
    /// restart outcome before choices can re-enable.
    Refreshing,
    /// `launch_state == Unknown`: never reads as stopped, never offers Restart now.
    LaunchUnknown,
    /// `launch_state == Stopped` with non-empty `pending_changes`: saved
    /// changes take effect on next start, no Restart now.
    StoppedWithPending,
    /// Identifiable running launch with pending changes, writable access, and
    /// no blocking revocation.
    Choices,
    /// No pending changes/revocation, showing an active status until dismissed.
    StatusOnly,
}

impl State {
    fn bump_generation(&mut self) -> u64 {
        self.next_generation += 1;
        self.next_generation
    }

    /// Drop confirmation draft and per-registration operation for `agent`
    /// (called when forgotten or registered anew under another registration ID).
    pub fn clear_for(&mut self, agent: &str) {
        if self
            .confirming
            .as_ref()
            .is_some_and(|c| c.bound.agent == agent)
        {
            self.confirming = None;
        }
        self.operations.remove(agent);
    }

    /// Drop only the open confirmation draft and reason text (used on
    /// selection or tab change; never drops an in-flight or accepted operation).
    pub fn clear_draft(&mut self) {
        self.confirming = None;
    }

    /// Drop only the open confirmation draft when not sending (Escape/Cancel).
    pub fn clear_confirmation(&mut self) {
        if self.confirming.as_ref().is_some_and(|c| !c.sending) {
            self.confirming = None;
        }
    }

    /// Whether `agent` is held waiting for its own fresh post-result detail
    /// read after a stale, lost, completed, or failed restart outcome.
    pub fn is_refreshing(&self, agent: &Agent) -> bool {
        self.op_for(agent)
            .is_some_and(|op| op.refresh_min_seq.is_some())
    }

    /// Release the post-result refresh hold for `agent` only when a fresh
    /// successful detail read started at `started_seq >= min_seq` was accepted
    /// for the matching registration.
    pub fn finish_refresh(&mut self, agent: &str, registration: Option<&str>, started_seq: u64) {
        if let Some(op) = self.operations.get_mut(agent)
            && registration.is_none_or(|reg| reg == op.registration_id)
            && op
                .refresh_min_seq
                .is_some_and(|min_seq| started_seq >= min_seq)
        {
            op.refresh_min_seq = None;
        }
    }

    /// Active operation matching `agent`'s current name and registration.
    pub fn op_for(&self, agent: &Agent) -> Option<&AgentOp> {
        let op = self.operations.get(&agent.name)?;
        if agent
            .registration_id
            .as_deref()
            .is_some_and(|reg| reg != op.registration_id)
        {
            return None;
        }
        if agent.access.restart_context.as_deref().is_some_and(|ctx| {
            !ctx.registration_id.is_empty() && ctx.registration_id != op.registration_id
        }) {
            return None;
        }
        Some(op)
    }

    /// Active status matching `agent`'s current name and registration.
    pub fn status_for(&self, agent: &Agent) -> Option<&Status> {
        self.op_for(agent).map(|op| &op.status)
    }

    /// Reconcile open confirmation draft and per-agent operation against
    /// freshly read `agent`. A pending revocation never drops an in-flight
    /// POST, accepted job, or failed/uncertain/stale outcome.
    pub fn sync_with_agent(&mut self, agent: &Agent, pending_revocation: bool) {
        let revoking = pending_revocation
            || matches!(
                agent.access.pending_revocation(),
                PendingRevocation::Commands | PendingRevocation::Other
            );
        if let Some(op) = self.operations.get(&agent.name) {
            let reg_mismatch = agent
                .registration_id
                .as_deref()
                .is_some_and(|reg| reg != op.registration_id)
                || agent.access.restart_context.as_deref().is_some_and(|ctx| {
                    !ctx.registration_id.is_empty() && ctx.registration_id != op.registration_id
                });
            if reg_mismatch || (revoking && matches!(op.status, Status::ApplyOnNextRestart)) {
                self.operations.remove(&agent.name);
            }
        }
        let Some(confirming) = &self.confirming else {
            return;
        };
        if confirming.bound.agent != agent.name {
            return;
        }
        let reg_mismatch = agent
            .registration_id
            .as_deref()
            .is_some_and(|reg| reg != confirming.bound.registration_id);
        let ctx = agent.access.restart_context.as_deref();
        let same_context = agent.access.writable()
            && !revoking
            && ctx.is_some_and(|current| {
                current.offers_restart_choices(&agent.access, agent.registration_id.as_deref())
                    && *current == confirming.context
            });
        if reg_mismatch || revoking {
            self.confirming = None;
        } else if !same_context && !confirming.sending {
            let bound = confirming.bound.clone();
            let confirming_revision = confirming.context.access_revision;
            self.confirming = None;
            // An overview read carries a newer revision without its context.
            if ctx.is_some() || confirming_revision != Some(agent.access.revision) {
                let generation = self.bump_generation();
                self.operations.insert(
                    bound.agent,
                    AgentOp {
                        registration_id: bound.registration_id,
                        generation,
                        status: Status::StaleContext(
                            "Pending changes or launch state changed. Review the updated state before restarting."
                                .into(),
                        ),
                        refresh_min_seq: None,
                        job_polling: false,
                        poll_failed: false,
                    },
                );
            }
        }
    }

    /// Open confirmation form matching `agent`'s current name and registration.
    pub fn confirming_for(&self, agent: &Agent) -> Option<&Confirming> {
        let confirming = self.confirming.as_ref()?;
        if confirming.bound.agent != agent.name {
            return None;
        }
        if agent
            .registration_id
            .as_deref()
            .is_some_and(|reg| reg != confirming.bound.registration_id)
        {
            return None;
        }
        Some(confirming)
    }
}

/// Classify what restart/revocation card to show above the folds for `agent`.
pub(super) fn classify(
    agent: &Agent,
    status: Option<&Status>,
    refreshing: bool,
    pending_revocation: bool,
) -> CardKind {
    let pending = agent.access.pending_revocation();
    if pending == PendingRevocation::Commands {
        return CardKind::StoppingCommand;
    }
    if pending_revocation || pending == PendingRevocation::Other {
        return CardKind::RevocationPending;
    }
    if refreshing {
        return CardKind::Refreshing;
    }
    let Some(ctx) = agent.access.restart_context.as_deref() else {
        return if status.is_some() {
            CardKind::StatusOnly
        } else {
            CardKind::Hidden
        };
    };
    if !ctx.is_valid_for(&agent.access, agent.registration_id.as_deref()) {
        return CardKind::ContextInvalid;
    }
    match ctx.launch_state {
        LaunchState::Unknown => CardKind::LaunchUnknown,
        LaunchState::Running if !ctx.has_identifiable_running_launch() => CardKind::ContextInvalid,
        LaunchState::Stopped => {
            if !ctx.pending_changes.is_empty() {
                CardKind::StoppedWithPending
            } else if status.is_some() {
                CardKind::StatusOnly
            } else {
                CardKind::Hidden
            }
        }
        LaunchState::Running => {
            if ctx.offers_restart_choices(&agent.access, agent.registration_id.as_deref())
                && agent.access.writable()
            {
                CardKind::Choices
            } else if !ctx.pending_changes.is_empty() || pending == PendingRevocation::Ssh {
                CardKind::ContextInvalid
            } else if status.is_some() {
                CardKind::StatusOnly
            } else {
                CardKind::Hidden
            }
        }
    }
}

/// Human-readable line for one entry in `restart_context.pending_changes`.
/// Labels execution mode only from top-level `access.mode` (never from the
/// guard's `restart_context.mode`), and keeps unknown kinds visible in plain
/// words so nothing pending is hidden.
pub(super) fn pending_change_label(change: &PendingChange, access: &AgentAccess) -> String {
    let grant_by_id = |id: Option<&str>| {
        id.and_then(|id| {
            access
                .execution_access
                .grants
                .iter()
                .find(|entry| entry.id == id)
        })
    };
    match change {
        PendingChange::Mode => match access.mode {
            Mode::Sandboxed => "Execution mode (Sandboxed on next start)".into(),
            Mode::Unsandboxed => "Execution mode (Unsandboxed on next start)".into(),
            Mode::Unknown => "Execution mode".into(),
        },
        PendingChange::SkipPrompts => {
            if access.unsandboxed_skip_prompts {
                "Skip prompts will turn on".into()
            } else {
                "Skip prompts will turn off".into()
            }
        }
        PendingChange::Account => "Runtime account".into(),
        PendingChange::Folder { grant_id } => match grant_by_id(grant_id.as_deref()) {
            Some(entry) => match &entry.grant {
                Grant::Folder {
                    entry: Entry::Folder,
                    path,
                    ..
                } => format!("Folder {path}"),
                Grant::Folder {
                    entry: Entry::File,
                    path,
                    ..
                } => format!("File {path}"),
                Grant::Folder { path, .. } => format!("Folder or file {path}"),
                _ => "Folder or file grant".into(),
            },
            None => "Folder or file grant".into(),
        },
        PendingChange::Docker { .. } => "Docker access".into(),
        PendingChange::DevelopmentAccess => match &access.development_access {
            Some(state) if !state.enabled => "Development Access will turn off".into(),
            Some(state) if state.available => "Development Access will turn on".into(),
            Some(_) => "Development Access (saved on, unavailable)".into(),
            None => "Development Access".into(),
        },
        // Only an enforced choice is sure to hold once it restarts.
        PendingChange::RuntimeExtra(extra) => {
            let label = model::extra_label(*extra);
            match access.extras.get(extra) {
                Some(state) => {
                    let choice = if state.enabled { "on" } else { "off" };
                    if state.control == ExtraControl::Enforced {
                        format!("{label} will turn {choice}")
                    } else {
                        format!("{label} (saved choice: {choice})")
                    }
                }
                None => label.into(),
            }
        }
        PendingChange::Unknown { kind, .. } => {
            let clean: String = kind
                .chars()
                .filter(|ch| !ch.is_control())
                .collect::<String>()
                .trim()
                .to_owned();
            if clean.is_empty() {
                "Another pending change (unrecognized by this version)".into()
            } else {
                format!("Pending change: {clean}")
            }
        }
    }
}

/// Whether the selected agent's detail record should be refreshed on the next
/// overview poll so revocation clearing, launch changes, or missing context at
/// the same access revision are picked up promptly.
pub(super) fn needs_detail_refresh(agent: &Agent, pending_revocation: bool) -> bool {
    if pending_revocation || agent.access.pending_revocation() != PendingRevocation::None {
        return true;
    }
    match agent.access.restart_context.as_deref() {
        None => false,
        Some(ctx) => {
            !ctx.pending_changes.is_empty()
                || ctx.launch_state == LaunchState::Unknown
                || (ctx.launch_state == LaunchState::Running
                    && !ctx.has_identifiable_running_launch())
                || !ctx.is_valid_for(&agent.access, agent.registration_id.as_deref())
        }
    }
}

fn card_shell(attention: bool) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .flex_col()
        .gap(px(t.space.s8))
        .my(px(t.space.s10))
        .p(px(t.space.s12))
        .rounded(px(t.radius.row))
        .border(px(t.size.hairline))
        .border_color(if attention { c.attention_text } else { c.line })
        .bg(if attention {
            c.attention_soft
        } else {
            c.surface
        })
}

fn card_header(title: &'static str, tag: &'static str, tone: Tone, warn: bool) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .items_center()
        .gap(px(t.space.s8))
        .when(warn, |el| {
            el.child(ui::icon("triangle-alert", t.size.icon, c.attention_text))
        })
        .child(ui::text(div().text_color(c.text), &t.text.row).child(title))
        .child(ui::tag(tag, tone))
}

impl Pane {
    fn restart_busy_for(&self, name: &str) -> bool {
        self.sending.is_some()
            || self.restart.confirming.as_ref().is_some_and(|c| c.sending)
            || self.restart.operations.get(name).is_some_and(|op| {
                matches!(
                    op.status,
                    Status::Asking
                        | Status::Restarting
                        | Status::Job {
                            state: JobState::Accepted,
                            ..
                        }
                )
            })
    }

    /// Re-verify from current pane state that `name` (optionally pinned to
    /// `expected_reg`) is still selected, writable, not busy, not revoking,
    /// not invalidated, and offers valid restart choices.
    fn current_restartable(
        &self,
        name: &str,
        expected_reg: Option<&str>,
    ) -> Option<(&Agent, &RestartContext)> {
        if self.restart_busy_for(name) || self.selected.as_deref() != Some(name) {
            return None;
        }
        let model = self.model.as_ref()?;
        let agent = model.agent(name)?;
        if !agent.access.writable()
            || model.has_pending_revocation(agent)
            || self.restart.is_refreshing(agent)
        {
            return None;
        }
        let ctx = agent.access.restart_context.as_deref()?;
        if expected_reg.is_some_and(|reg| {
            ctx.registration_id != reg
                || agent
                    .registration_id
                    .as_deref()
                    .is_some_and(|current| current != reg)
        }) {
            return None;
        }
        ctx.offers_restart_choices(&agent.access, agent.registration_id.as_deref())
            .then_some((agent, ctx))
    }

    /// Drop the stale `restart_context` and hold actionable choices for `bound`
    /// until a fresh successful post-result `GET /api/agents/{name}/access`
    /// completes for this exact agent. Bumps `self.writes` and `self.fetch_seq`
    /// so no pre-POST detail read can coalesce with or release the hold.
    fn invalidate_and_reread(&mut self, bound: Bound, cx: &mut Context<Self>) {
        self.wrote(cx);
        let min_seq = self.next_fetch_seq();
        if let Some(model) = self.model.as_mut() {
            model.clear_restart_context(&bound.agent, min_seq);
        }
        if let Some(op) = self.restart.operations.get_mut(&bound.agent)
            && op.registration_id == bound.registration_id
        {
            op.refresh_min_seq = Some(min_seq);
        }
        self.read_record(bound.agent, cx);
    }

    /// The registration a restart that applies `agent`'s saved changes is
    /// offered for: only while its card offers the choices and none is under
    /// way.
    pub(super) fn restart_offer(&self, agent: &Agent) -> Option<String> {
        let ctx = agent.access.restart_context.as_deref()?;
        let pending_revocation = self
            .model
            .as_ref()
            .is_some_and(|model| model.has_pending_revocation(agent));
        let kind = classify(
            agent,
            self.restart.status_for(agent),
            self.restart.is_refreshing(agent),
            pending_revocation,
        );
        let offered = kind == CardKind::Choices
            && self.restart.confirming_for(agent).is_none()
            && !self.restart_busy_for(&agent.name);
        offered.then(|| ctx.registration_id.clone())
    }

    /// Render the restart / revocation band above the folds in the selected
    /// agent's detail view. Returns `None` when nothing needs attention (or
    /// when `restart_context` is absent on an older Core).
    pub(super) fn restart_card(&self, agent: &Agent, cx: &mut Context<Self>) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        let status = self.restart.status_for(agent);
        let pending_revocation = self
            .model
            .as_ref()
            .is_some_and(|model| model.has_pending_revocation(agent));
        let kind = classify(
            agent,
            status,
            self.restart.is_refreshing(agent),
            pending_revocation,
        );
        match kind {
            CardKind::Hidden => None,
            CardKind::RevocationPending | CardKind::StoppingCommand => {
                let (title, tag, message) = if kind == CardKind::StoppingCommand {
                    (
                        "Stopping a revoked command",
                        "Revocation pending",
                        "The agent keeps running. Restart choices return once the command has stopped.",
                    )
                } else {
                    (
                        "Revocation pending",
                        "Waiting for Core",
                        "Restart choices are unavailable until Core confirms that the blocking revocation has cleared.",
                    )
                };
                let detail = ui::text(div().text_color(c.attention_text), &t.text.meta);
                let mut card = card_shell(true)
                    .child(card_header(title, tag, Tone::Attention, true))
                    .child(detail.child(message));
                if let Some(status) = status.filter(|s| !matches!(s, Status::ApplyOnNextRestart)) {
                    card = card.child(self.restart_status_banner(&agent.name, status, cx));
                }
                Some(card)
            }
            CardKind::ContextInvalid => {
                let mut card = card_shell(false)
                    .child(card_header(
                        "Restart state needs refresh",
                        "Status unknown",
                        Tone::Attention,
                        true,
                    ))
                    .child(ui::text(div().text_color(c.muted), &t.text.meta).child(
                        "Restart details did not match this agent's current registration, revision, or writable record. Reading access again before offering restart actions.",
                    ));
                if let Some(status) = status {
                    card = card.child(self.restart_status_banner(&agent.name, status, cx));
                }
                Some(card)
            }
            CardKind::Refreshing => {
                let mut card = card_shell(false)
                    .child(card_header(
                        "Refreshing access state",
                        "Updating",
                        Tone::Quiet,
                        false,
                    ))
                    .child(ui::text(div().text_color(c.muted), &t.text.meta).child(
                        "Reading the latest access record before offering restart actions.",
                    ));
                if let Some(status) = status {
                    card = card.child(self.restart_status_banner(&agent.name, status, cx));
                }
                Some(card)
            }
            CardKind::LaunchUnknown => {
                let ctx = agent.access.restart_context.as_deref()?;
                let mut card = card_shell(false)
                    .child(card_header(
                        "Launch state unknown",
                        "Unknown",
                        Tone::Attention,
                        true,
                    ))
                    .child(ui::text(div().text_color(c.muted), &t.text.meta).child(
                        "Agent Interface Core could not confirm whether this agent is running or whether saved settings are live yet. Restart now is unavailable.",
                    ));
                if !ctx.pending_changes.is_empty() {
                    card = card.child(self.pending_list(&ctx.pending_changes, &agent.access, cx));
                }
                if let Some(status) = status {
                    card = card.child(self.restart_status_banner(&agent.name, status, cx));
                }
                Some(card)
            }
            CardKind::StoppedWithPending => {
                let ctx = agent.access.restart_context.as_deref()?;
                let mut card = card_shell(false)
                    .child(card_header(
                        "Changes apply on next start",
                        "Stopped",
                        Tone::Quiet,
                        false,
                    ))
                    .child(ui::text(div().text_color(c.muted), &t.text.meta).child(
                        "This agent is stopped. These saved changes will take effect the next time it starts.",
                    ))
                    .child(self.pending_list(&ctx.pending_changes, &agent.access, cx));
                if let Some(status) = status {
                    card = card.child(self.restart_status_banner(&agent.name, status, cx));
                }
                Some(card)
            }
            CardKind::StatusOnly => status.map(|status| {
                card_shell(false).child(self.restart_status_banner(&agent.name, status, cx))
            }),
            CardKind::Choices => {
                let ctx = agent.access.restart_context.as_deref()?;
                let confirming = self.restart.confirming_for(agent);
                let changes = confirming
                    .map(|c| c.context.pending_changes.as_slice())
                    .unwrap_or(ctx.pending_changes.as_slice());
                let mut card = card_shell(false)
                    .child(card_header(
                        "Changes waiting for restart",
                        "Running",
                        Tone::Tag,
                        false,
                    ))
                    .child(self.pending_list(changes, &agent.access, cx));

                if let Some(status) = status {
                    card = card.child(self.restart_status_banner(&agent.name, status, cx));
                }

                if let Some(confirming) = confirming {
                    card = card.child(self.confirm_restart_panel(confirming, cx));
                } else {
                    let busy = self.restart_busy_for(&agent.name);
                    let (name_next, reg_next) = (agent.name.clone(), ctx.registration_id.clone());
                    let (name_ask, reg_ask) = (agent.name.clone(), ctx.registration_id.clone());
                    let (name_now, reg_now) = (agent.name.clone(), ctx.registration_id.clone());
                    let buttons = div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(t.space.s8))
                        .pt(px(t.space.s2))
                        .child(
                            ui::button_if(
                                !busy,
                                "access-restart-next",
                                "Apply on next restart",
                                Button::Secondary,
                            )
                            .on_click(cx.listener(
                                move |pane, _, _, cx| {
                                    pane.apply_on_next_restart(&name_next, Some(&reg_next), cx);
                                },
                            )),
                        )
                        .child(
                            ui::button_if(
                                !busy,
                                "access-restart-ask",
                                "Ask agent to restart",
                                Button::Secondary,
                            )
                            .on_click(cx.listener(
                                move |pane, _, _, cx| {
                                    pane.ask_agent_to_restart(&name_ask, Some(&reg_ask), cx);
                                },
                            )),
                        )
                        .child(
                            ui::button_if(
                                !busy,
                                "access-restart-now",
                                "Restart now",
                                Button::Primary,
                            )
                            .on_click(cx.listener(
                                move |pane, _, window, cx| {
                                    pane.open_restart_now(&name_now, Some(&reg_now), window, cx);
                                },
                            )),
                        );
                    card = card.child(buttons);
                }
                Some(card)
            }
        }
    }

    fn pending_list(
        &self,
        changes: &[PendingChange],
        access: &AgentAccess,
        cx: &Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let mut list = div().flex().flex_col().gap(px(t.space.s2));
        let revoked = access.execution_access.grants.iter().filter_map(|entry| {
            if entry.status == GrantStatus::RevocationPending
                && let Grant::SshDestination(destination) = &entry.grant
            {
                Some(format!(
                    "{} · {}",
                    super::ssh::address(&destination.server),
                    super::ssh::pending_message(&access.name)
                ))
            } else {
                None
            }
        });
        for label in changes
            .iter()
            .map(|change| pending_change_label(change, access))
            .chain(revoked)
        {
            list = list.child(
                ui::text(div().text_color(c.text_2), &t.text.meta).child(selection::text(
                    self,
                    &format!("• {label}"),
                    cx,
                )),
            );
        }
        list
    }

    fn confirm_restart_panel(&self, confirming: &Confirming, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let count = confirming.reason.read(cx).value().trim().chars().count();
        let over = count > RESTART_REASON_MAX_CHARS;
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .pt(px(t.space.s8))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .child(ui::text(div().text_color(c.muted), &t.text.meta).child(
                "Restart now stops the running launch and starts a fresh session with all pending changes listed above. Agent Interface Core requires a reason of 1 to 500 characters.",
            ))
            .child(
                ui::field_frame(true)
                    .h_auto()
                    .min_h(px(t.size.jump_field))
                    .py(px(t.space.s4))
                    .child(hinted(&confirming.reason, "Reason for restarting", cx)),
            )
            .child(
                ui::text(
                    div().text_color(if over { c.attention_text } else { c.muted }),
                    &t.text.meta,
                )
                .child(format!(
                    "{count} / {RESTART_REASON_MAX_CHARS} characters (Core limit)"
                )),
            );
        if let Some(error) = &confirming.error {
            panel = panel.child(inline_error(selection::text(self, error, cx)));
        }
        let sending = confirming.sending;
        panel.child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    ui::button_frame(!sending, "access-restart-confirm", Button::Primary)
                        .child(if sending {
                            "Restarting…"
                        } else {
                            "Confirm restart"
                        })
                        .on_click(cx.listener(|pane, _, _, cx| {
                            pane.confirm_restart_now(cx);
                        })),
                )
                .child(
                    ui::button_if(
                        !sending,
                        "access-restart-cancel",
                        "Cancel",
                        Button::Secondary,
                    )
                    .on_click(cx.listener(|pane, _, window, cx| {
                        pane.cancel_restart_now(window, cx);
                    })),
                ),
        )
    }

    fn restart_status_banner(&self, agent: &str, status: &Status, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let dismissible = !matches!(
            status,
            Status::Asking
                | Status::Restarting
                | Status::Job {
                    state: JobState::Accepted,
                    ..
                }
        );
        let body: Div = match status {
            Status::ApplyOnNextRestart => ui::text(div().text_color(c.muted), &t.text.meta).child(
                "Saved to apply on next restart. No restart request was sent.",
            ),
            Status::Asking => ui::text(div().text_color(c.muted), &t.text.meta)
                .child(format!("Asking {agent} to restart…")),
            Status::Restarting => ui::text(div().text_color(c.muted), &t.text.meta)
                .child(format!("Sending guarded restart for {agent}…")),
            Status::Asked(detail) => {
                let text = if detail.is_empty() {
                    format!(
                        "Asked {agent} to restart. A message was sent; it does not confirm a restart completed."
                    )
                } else {
                    format!(
                        "Asked {agent} to restart ({detail}). A message was sent; it does not confirm a restart completed."
                    )
                };
                ui::text(div().text_color(c.text_2), &t.text.meta)
                    .child(selection::text(self, &text, cx))
            }
            Status::RegistrationChanged(msg)
            | Status::AskRefused(msg)
            | Status::AskUnknown(msg)
            | Status::StaleContext(msg)
            | Status::RestartUnknown(msg) => inline_error(selection::text(self, msg, cx)),
            Status::Job { id, phase, state } => match state {
                JobState::Accepted
                    if self
                        .restart
                        .operations
                        .get(agent)
                        .is_some_and(|op| op.poll_failed) =>
                {
                    ui::text(div().text_color(c.attention_text), &t.text.meta).child(format!(
                        "Restart accepted (job #{id}). Its status could not be read; checking again…"
                    ))
                }
                JobState::Accepted => {
                    let phase_text = phase
                        .as_deref()
                        .map(|p| format!(" ({p})"))
                        .unwrap_or_default();
                    ui::text(div().text_color(c.text_2), &t.text.meta).child(format!(
                        "Restart accepted (job #{id}{phase_text}). Not completed yet…"
                    ))
                }
                JobState::Completed
                    if self
                        .restart
                        .operations
                        .get(agent)
                        .is_some_and(|op| op.refresh_min_seq.is_none()) =>
                {
                    ui::text(div().text_color(c.text_2), &t.text.meta)
                        .child(format!("Restart job #{id} completed."))
                }
                JobState::Completed => ui::text(div().text_color(c.text_2), &t.text.meta).child(
                    format!(
                        "Restart job #{id} completed. Refreshing access to check whether updated settings are live."
                    ),
                ),
                JobState::Failed(reason) => {
                    let msg = match reason.as_deref().filter(|r| !r.trim().is_empty()) {
                        Some(reason) => format!(
                            "Restart job #{id} failed: {reason} Review the refreshed access state and confirm again if you still want to restart."
                        ),
                        None => format!(
                            "Restart job #{id} failed. Review the refreshed access state and confirm again if you still want to restart."
                        ),
                    };
                    inline_error(selection::text(self, &msg, cx))
                }
                JobState::Unknown(msg) => inline_error(selection::text(self, msg, cx)),
            },
        };
        let dismiss_name = agent.to_owned();
        div()
            .flex()
            .items_start()
            .gap(px(t.space.s8))
            .child(div().flex_1().min_w_0().child(body))
            .when(dismissible, |el| {
                el.child(
                    ui::icon_button("access-restart-status-dismiss", "x").on_click(cx.listener(
                        move |pane, _, _, cx| {
                            if pane
                                .restart
                                .operations
                                .get(&dismiss_name)
                                .is_some_and(|op| op.refresh_min_seq.is_none())
                            {
                                pane.restart.operations.remove(&dismiss_name);
                                cx.notify();
                            }
                        },
                    )),
                )
            })
    }

    /// Choice (1): keep saved settings to apply on next restart. Sends zero
    /// requests to Core; refused while another restart/ask/change is busy.
    pub(super) fn apply_on_next_restart(
        &mut self,
        name: &str,
        expected_reg: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some((agent, ctx)) = self.current_restartable(name, expected_reg) else {
            return;
        };
        let agent_name = agent.name.clone();
        let registration_id = ctx.registration_id.clone();
        self.restart.clear_confirmation();
        let generation = self.restart.bump_generation();
        self.restart.operations.insert(
            agent_name,
            AgentOp {
                registration_id,
                generation,
                status: Status::ApplyOnNextRestart,
                refresh_min_seq: None,
                job_polling: false,
                poll_failed: false,
            },
        );
        cx.notify();
    }

    /// Choice (2): send `POST /api/messages` guarded by
    /// `expected_registration_id`. Shown as asked, never as done.
    pub(super) fn ask_agent_to_restart(
        &mut self,
        name: &str,
        expected_reg: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let Some((agent, ctx)) = self.current_restartable(name, expected_reg) else {
            return;
        };
        let bound = Bound {
            agent: agent.name.clone(),
            registration_id: ctx.registration_id.clone(),
        };
        self.restart.confirming = None;
        let generation = self.restart.bump_generation();
        self.restart.operations.insert(
            bound.agent.clone(),
            AgentOp {
                registration_id: bound.registration_id.clone(),
                generation,
                status: Status::Asking,
                refresh_min_seq: None,
                job_polling: false,
                poll_failed: false,
            },
        );
        cx.notify();

        let connection = self.connection.clone();
        let target = bound.agent.clone();
        let reg = bound.registration_id.clone();
        let sent = cx.background_executor().spawn(async move {
            feedback::tell_registration(&connection, &target, &reg, ASK_RESTART_MESSAGE)
        });
        cx.spawn(async move |this, cx| {
            let outcome = sent.await;
            let _ = this.update(cx, |pane, cx| {
                if !pane.op_matches(&bound, generation) {
                    return;
                }
                let mut refresh = false;
                let status = match outcome {
                    RegistrationTell::Asked(detail) => Status::Asked(detail),
                    RegistrationTell::RegistrationChanged(msg) => {
                        refresh = true;
                        pane.notice = Some(super::Notice {
                            text: msg.clone(),
                            refused: true,
                            revocation_for: None,
                        });
                        Status::RegistrationChanged(msg)
                    }
                    RegistrationTell::Refused(msg) => Status::AskRefused(msg),
                    RegistrationTell::Unknown(msg) => Status::AskUnknown(msg),
                };
                if let Some(op) = pane.restart.operations.get_mut(&bound.agent) {
                    op.status = status;
                }
                if refresh {
                    pane.invalidate_and_reread(bound, cx);
                    pane.poll_browsers(cx);
                }
                if pane.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Choice (3) step 1: open the Restart now confirmation panel with the
    /// exact `restart_context` read now and a reason field using the pane's
    /// shared focus tracking.
    pub(super) fn open_restart_now(
        &mut self,
        name: &str,
        expected_reg: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((agent, ctx)) = self.current_restartable(name, expected_reg) else {
            return;
        };
        let bound = Bound {
            agent: agent.name.clone(),
            registration_id: ctx.registration_id.clone(),
        };
        let captured = ctx.clone();
        let reason = cx.new(|cx| NameField::chat(window, cx).without_cancel_on_blur());
        let focus = reason.read(cx).focus.clone();
        let events =
            cx.subscribe_in(
                &reason,
                window,
                |pane, _, event: &NameEvent, window, cx| match event {
                    NameEvent::Save => pane.confirm_restart_now(cx),
                    NameEvent::Cancel => pane.cancel_restart_now(window, cx),
                    NameEvent::Changed(_) => {
                        if let Some(confirming) = &mut pane.restart.confirming {
                            confirming.error = None;
                        }
                        cx.notify();
                    }
                },
            );
        let focused = Self::keeps_detail(&reason, window, cx);
        self.restart.confirming = Some(Confirming {
            bound,
            context: captured,
            reason,
            error: None,
            sending: false,
            _events: events,
            _focus: focused,
        });
        self.enter_field(focus, window, cx);
    }

    pub(super) fn cancel_restart_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.restart.confirming.as_ref().is_some_and(|c| c.sending) {
            return;
        }
        self.restart.clear_confirmation();
        self.leave_field(window, cx);
    }

    /// Choice (3) step 2: validate the reason (1..=500 chars, preserving typed
    /// text on validation errors), verify context hasn't moved locally, then
    /// POST guarded restart with `expected_restart_context` verbatim.
    pub(super) fn confirm_restart_now(&mut self, cx: &mut Context<Self>) {
        if !self.visible.get() || self.shown != Shown::Agents {
            return;
        }
        let Some(confirming) = self.restart.confirming.as_ref() else {
            return;
        };
        if confirming.sending || self.restart_busy_for(&confirming.bound.agent) {
            return;
        }
        let typed = confirming.reason.read(cx).value().to_owned();
        if let Err(message) = valid_restart_reason(&typed) {
            if let Some(confirming) = self.restart.confirming.as_mut() {
                confirming.error = Some(message.into());
            }
            cx.notify();
            return;
        }
        let bound = confirming.bound.clone();
        let Some(access) = self
            .current_restartable(&bound.agent, Some(&bound.registration_id))
            .filter(|(_, ctx)| **ctx == confirming.context)
            .map(|(agent, _)| agent.access.clone())
        else {
            self.restart.confirming = None;
            let generation = self.restart.bump_generation();
            self.restart.operations.insert(
                bound.agent.clone(),
                AgentOp {
                    registration_id: bound.registration_id.clone(),
                    generation,
                    status: Status::StaleContext(
                        "Pending changes or launch state changed. Review the updated state and confirm again."
                            .into(),
                    ),
                    refresh_min_seq: None,
                    job_polling: false,
                    poll_failed: false,
                },
            );
            self.invalidate_and_reread(bound, cx);
            cx.notify();
            return;
        };
        let Some(sent) = dispatch_restart(
            cx.background_executor(),
            self.connection.clone(),
            access,
            typed,
        ) else {
            if let Some(confirming) = self.restart.confirming.as_mut() {
                confirming.error = Some(NOT_SENT.into());
            }
            cx.notify();
            return;
        };
        if let Some(confirming) = self.restart.confirming.as_mut() {
            confirming.sending = true;
            confirming.error = None;
        }
        let generation = self.restart.bump_generation();
        self.restart.operations.insert(
            bound.agent.clone(),
            AgentOp {
                registration_id: bound.registration_id.clone(),
                generation,
                status: Status::Restarting,
                refresh_min_seq: None,
                job_polling: false,
                poll_failed: false,
            },
        );
        cx.notify();

        cx.spawn(async move |this, cx| {
            let result = sent.await;
            let _ = this.update(cx, |pane, cx| {
                if !pane.op_matches(&bound, generation) {
                    return;
                }
                match result {
                    Ok(job) => {
                        if pane
                            .restart
                            .confirming
                            .as_ref()
                            .is_some_and(|c| c.bound == bound)
                        {
                            pane.restart.confirming = None;
                        }
                        pane.settle_job(
                            bound,
                            job.id,
                            job.phase,
                            job.status,
                            job.result.reason,
                            cx,
                        );
                    }
                    Err(RestartFailure::StaleRestartContext(refusal)) => {
                        if pane
                            .restart
                            .confirming
                            .as_ref()
                            .is_some_and(|c| c.bound == bound)
                        {
                            pane.restart.confirming = None;
                        }
                        if let Some(op) = pane.restart.operations.get_mut(&bound.agent) {
                            op.status = Status::StaleContext(refusal.message);
                        }
                        pane.invalidate_and_reread(bound, cx);
                    }
                    Err(RestartFailure::Refused(refusal)) => {
                        // Preserve typed reason on validation/refusal (e.g. 422) if draft is still open.
                        if let Some(confirming) = pane
                            .restart
                            .confirming
                            .as_mut()
                            .filter(|c| c.bound == bound)
                        {
                            confirming.sending = false;
                            confirming.error = Some(refusal.message);
                            pane.restart.operations.remove(&bound.agent);
                        } else if let Some(op) = pane.restart.operations.get_mut(&bound.agent) {
                            // Draft was closed by a selection switch while POST ran; keep refusal visible.
                            op.status = Status::AskRefused(refusal.message);
                        }
                    }
                    Err(RestartFailure::Unknown(_)) => {
                        if pane
                            .restart
                            .confirming
                            .as_ref()
                            .is_some_and(|c| c.bound == bound)
                        {
                            pane.restart.confirming = None;
                        }
                        if let Some(op) = pane.restart.operations.get_mut(&bound.agent) {
                            op.status = Status::RestartUnknown(
                                "Could not confirm whether the restart was accepted. Refreshing access state — check before trying again."
                                    .into(),
                            );
                        }
                        pane.invalidate_and_reread(bound, cx);
                    }
                }
                if pane.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Unified settlement for both the initial POST job reply and follow-up
    /// `Connection::agent_restart` history reads. Any terminal or unknown job
    /// state invalidates the old context and forces a fresh detail read.
    fn settle_job(
        &mut self,
        bound: Bound,
        id: i64,
        phase: Option<String>,
        status: Option<RestartStatus>,
        reason: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let state = match status {
            Some(RestartStatus::Pending) => {
                if let Some(op) = self.restart.operations.get_mut(&bound.agent) {
                    op.status = Status::Job {
                        id,
                        phase,
                        state: JobState::Accepted,
                    };
                }
                return;
            }
            Some(RestartStatus::Completed) => JobState::Completed,
            Some(RestartStatus::Failed) => JobState::Failed(reason),
            None => JobState::Unknown(
                "Agent Interface Core returned an unrecognized restart status. Refreshing access state."
                    .into(),
            ),
        };
        if let Some(op) = self.restart.operations.get_mut(&bound.agent) {
            op.status = Status::Job {
                id,
                phase: None,
                state,
            };
        }
        self.invalidate_and_reread(bound, cx);
    }

    /// Poll every accepted restart job strictly by its returned job ID via
    /// `Connection::agent_restart` on the pane's existing refresh cadence,
    /// regardless of which agent is currently selected.
    pub(super) fn poll_restart_jobs(&mut self, cx: &mut Context<Self>) {
        let due: Vec<(Bound, i64, u64)> = self
            .restart
            .operations
            .iter()
            .filter_map(|(name, op)| {
                if op.job_polling {
                    return None;
                }
                match op.status {
                    Status::Job {
                        id,
                        state: JobState::Accepted,
                        ..
                    } => Some((
                        Bound {
                            agent: name.clone(),
                            registration_id: op.registration_id.clone(),
                        },
                        id,
                        op.generation,
                    )),
                    _ => None,
                }
            })
            .collect();
        for (bound, job_id, generation) in due {
            if let Some(op) = self.restart.operations.get_mut(&bound.agent) {
                op.job_polling = true;
            }
            let connection = self.connection.clone();
            let name = bound.agent.clone();
            let read = crate::desktop::profile_reads::owned(cx, &self.connection, move || {
                connection.agent_restart(&name, job_id)
            });
            cx.spawn(async move |this, cx| {
                let result = read.await.unwrap_or_else(|_| Err(super::Error::Unavailable.into()));
                let _ = this.update(cx, |pane, cx| {
                    if let Some(op) = pane.restart.operations.get_mut(&bound.agent)
                        && op.generation == generation
                    {
                        op.job_polling = false;
                        op.poll_failed = result.is_err();
                    }
                    if !pane.op_matches(&bound, generation) {
                        return;
                    }
                    let still_this_job = pane.restart.operations.get(&bound.agent).is_some_and(|op| {
                        matches!(
                            op.status,
                            Status::Job {
                                id,
                                state: JobState::Accepted,
                                ..
                            } if id == job_id
                        )
                    });
                    if !still_this_job {
                        return;
                    }
                    match result {
                        Ok(Some(restarted)) => {
                            if restarted.status == RestartStatus::Pending {
                                // History has no phase field: clear stale initial phase (e.g. "stopping").
                                if let Some(op) = pane.restart.operations.get_mut(&bound.agent)
                                    && let Status::Job { phase, .. } = &mut op.status
                                    && phase.take().is_some()
                                    && pane.visible.get()
                                {
                                    cx.notify();
                                }
                                return;
                            }
                            pane.settle_job(
                                bound,
                                job_id,
                                None,
                                Some(restarted.status),
                                restarted.result.reason,
                                cx,
                            );
                        }
                        Ok(None) => {
                            if let Some(op) = pane.restart.operations.get_mut(&bound.agent) {
                                op.status = Status::Job {
                                    id: job_id,
                                    phase: None,
                                    state: JobState::Unknown(format!(
                                        "Restart job #{job_id} is no longer in Agent Interface Core's history. Refreshing access state."
                                    )),
                                };
                            }
                            pane.invalidate_and_reread(bound, cx);
                        }
                        // Held while unreadable, so no second restart: the
                        // next refresh reads it again.
                        Err(_) => {}
                    }
                    if pane.visible.get() {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    /// Match an async reply strictly against `(agent, registration_id, generation)`
    /// without requiring `agent` to stay selected.
    fn op_matches(&self, bound: &Bound, generation: u64) -> bool {
        let Some(op) = self.restart.operations.get(&bound.agent) else {
            return false;
        };
        if op.generation != generation || op.registration_id != bound.registration_id {
            return false;
        }
        self.model
            .as_ref()
            .and_then(|model| model.agent(&bound.agent))
            .is_some_and(|agent| {
                agent
                    .registration_id
                    .as_deref()
                    .is_none_or(|reg| reg == bound.registration_id)
            })
    }
}
