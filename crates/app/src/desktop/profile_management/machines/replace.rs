//! Replace an agent's machine (`POST /api/agents/{name}/replace`) inside the
//! Machines section: check first, list every affected agent, echo all preview
//! pins and checked `to.dir` on execute, require explicit overlap consent when
//! `possible_overlap.may_overlap` is true, and persist uncertain execute
//! requests (exact request ID + body) across page close while the app runs.

use std::collections::HashMap;

use agent_interface_roster::profiles::machines::{
    ActionError, MachineEntry, ReplaceCheckRequest, ReplaceExecuteRequest, ReplaceReply,
    can_replace_from,
};
use gpui::{App, Context, Entity, SharedString, Subscription, Window, div, prelude::*, px};

use super::{Section, copy, home_move::request, ui};
use crate::desktop::{
    design::{colors, tokens},
    name::{NameEvent, NameField},
};

/// One selectable agent from the profile's roster.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SourceAgent {
    pub(super) name: String,
    pub(super) registration_id: Option<String>,
    pub(super) machine_id: Option<String>,
    pub(super) machine_name: Option<String>,
}

/// Exact execute request kept across page close while the app runs whenever a
/// Replace execute outcome is uncertain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingReplace {
    pub(super) agent: String,
    pub(super) request_id: String,
    pub(super) execute: ReplaceExecuteRequest,
    /// Folder explicitly entered by the user after `destination_dir_required`,
    /// or `None` when the check omitted `dir`.
    pub(super) explicit_dir: Option<String>,
    pub(super) from_machine: String,
    pub(super) to_machine: String,
    /// True once an attempt returned an uncertain outcome (`Unknown`).
    /// Later undelivered retries (`HomeUnreachable`, `Binding`, `Forbidden`,
    /// `Unavailable`) cannot resolve an earlier unknown outcome.
    pub(super) prior_unknown: bool,
    /// True while a POST is actively in flight; false once an uncertain
    /// outcome has landed.
    pub(super) in_flight: bool,
}

/// By profile: the executes still unanswered or uncertain, and the answers
/// no open page could show, kept for the next page of that profile that can.
#[derive(Default)]
pub(super) struct UnansweredReplaces(
    pub(super) HashMap<String, PendingReplace>,
    HashMap<String, (PendingReplace, Result<ReplaceReply, ActionError>)>,
);
impl gpui::Global for UnansweredReplaces {}

#[derive(Default)]
pub(super) struct ReplaceFlow {
    pub(super) open: bool,
    pub(super) agents: Vec<SourceAgent>,
    pub(super) agents_loaded: bool,
    pub(super) agents_error: Option<String>,
    pub(super) selected_agent: Option<String>,
    /// The selected agent as it was when chosen: a check that answers for
    /// another registration or machine needs a new choice.
    pub(super) selected_source: Option<SourceAgent>,
    pub(super) selected_destination: Option<String>,
    /// Destination folder input, shown ONLY after `409 destination_dir_required`
    /// (or reconstructed from a pending replace that required an explicit folder).
    pub(super) dir_field: Option<(Entity<NameField>, Subscription)>,
    pub(super) dir_required: bool,
    /// Initial text for opening `dir_field` on next render (e.g. after reopen).
    pub(super) pending_dir_initial: Option<String>,
    /// Monotonic counter incremented whenever agent, destination, or folder
    /// changes so stale in-flight check responses are dropped.
    pub(super) check_generation: u64,
    pub(super) checking: bool,
    pub(super) preview: Option<ReplaceReply>,
    pub(super) overlap_acknowledged: bool,
    pub(super) executing: bool,
    pub(super) completed: Option<ReplaceReply>,
    /// Preserved across automatic recheck after `409 affected_agents_changed`
    /// or `409 overlap_acknowledgement_required`.
    pub(super) changed_warning: Option<String>,
    pub(super) note: Option<String>,
}

impl ReplaceFlow {
    pub(super) fn editing(&self) -> bool {
        self.dir_field.is_some()
    }

    pub(super) fn saving(&self) -> bool {
        self.checking || self.executing
    }

    /// Invalidate any active or in-flight check preview and overlap consent
    /// whenever the source agent, destination machine, or folder changes.
    pub(super) fn invalidate_preview(&mut self) {
        self.check_generation = self.check_generation.wrapping_add(1);
        self.checking = false;
        self.preview = None;
        self.overlap_acknowledged = false;
        self.completed = None;
        self.changed_warning = None;
    }

    /// The machine the selected agent runs on, as last read.
    fn source_machine(&self) -> Option<&str> {
        let name = self.selected_agent.as_deref()?;
        self.agents
            .iter()
            .find(|agent| agent.name == name)?
            .machine_id
            .as_deref()
    }

    /// Whether a check answered for the agent that was chosen, as far as the
    /// roster told the two apart.
    fn is_selected(&self, reply: &ReplaceReply) -> bool {
        let same = |chosen: &Option<String>, replied: &str| {
            chosen.as_deref().is_none_or(|chosen| chosen == replied)
        };
        self.selected_source.as_ref().is_none_or(|source| {
            same(&source.registration_id, &reply.registration_id)
                && same(&source.machine_id, &reply.from.machine_id)
        })
    }

    pub(super) fn close_dir_field(&mut self) {
        self.dir_field = None;
        self.dir_required = false;
        self.pending_dir_initial = None;
        self.invalidate_preview();
    }
}

/// Validate that a check preview's `destination_membership_generation` matches
/// the chosen destination's verified role and known generation:
/// - Home (`Some(true)`) must have `None` (explicit `null`).
/// - Member (`Some(false)`) must have `Some(gen)` matching the known
///   `MachineEntry.membership_generation`.
/// - Unknown role or unknown member generation (`None`) fails closed.
pub(super) fn destination_generation_matches(
    destination: &MachineEntry,
    preview_generation: Option<&str>,
) -> bool {
    match destination.machine.home {
        Some(true) => preview_generation.is_none(),
        Some(false) => {
            destination.membership_generation.is_some()
                && destination.membership_generation.as_deref() == preview_generation
        }
        None => false,
    }
}

impl Section {
    pub(super) fn pending_replace(&self, cx: &App) -> Option<PendingReplace> {
        cx.try_global::<UnansweredReplaces>()
            .and_then(|map| map.0.get(&self.profile_id))
            .cloned()
    }

    /// Reconstruct source agent, destination machine, and checked/explicit
    /// folder from a pending Replace after reopening the page.
    fn restore_from_pending(&mut self, pending: &PendingReplace, require_dir: bool) {
        self.replace.open = true;
        self.replace.selected_agent = Some(pending.agent.clone());
        self.replace.selected_source = Some(SourceAgent {
            name: pending.agent.clone(),
            registration_id: Some(pending.execute.expected_registration_id.clone()),
            machine_id: None,
            machine_name: None,
        });
        self.replace.selected_destination = Some(pending.execute.to_machine.clone());
        if let Some(dir) = &pending.explicit_dir {
            self.replace.dir_required = true;
            if self.replace.dir_field.is_none() {
                self.replace.pending_dir_initial = Some(dir.clone());
            }
        } else if require_dir {
            self.replace.dir_required = true;
            if self.replace.dir_field.is_none() {
                self.replace.pending_dir_initial = Some(pending.execute.dir.clone());
            }
        }
    }

    /// Load source agents for Replace from `connection.roster()`.
    /// Called lazily when opening Replace (not on initial profile open).
    pub(super) fn read_replace_agents(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        self.replace.agents_error = None;
        let work = cx
            .background_executor()
            .spawn(async move { connection.roster() });
        cx.spawn(async move |this, cx| {
            let read = work.await;
            let _ = this.update(cx, |section, cx| {
                match read {
                    Ok(snapshot) => {
                        let agents: Vec<SourceAgent> = snapshot
                            .states
                            .keys()
                            .map(|name| {
                                let details = snapshot.details.get(name);
                                let machine = details.and_then(|d| d.machine.as_ref());
                                SourceAgent {
                                    name: name.clone(),
                                    registration_id: details
                                        .and_then(|d| d.registration_id.clone()),
                                    machine_id: machine.map(|m| m.id.clone()),
                                    machine_name: machine.map(|m| {
                                        crate::desktop::agent_groups::machine_display_name(
                                            &m.name, &m.id,
                                        )
                                    }),
                                }
                            })
                            .collect();
                        section.replace.agents = agents;
                        section.replace.agents_loaded = true;
                        section.replace.agents_error = None;
                    }
                    Err(_) => {
                        section.replace.agents_loaded = false;
                        section.replace.agents_error =
                            Some("Couldn\u{2019}t read the profile\u{2019}s agents.".into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Open the Replace agent machine panel and lazily load profile agents.
    pub(super) fn open_replace(&mut self, cx: &mut Context<Self>) {
        if self.replace_availability() != Some(true) {
            return;
        }
        self.replace.open = true;
        if !self.replace.agents_loaded {
            self.read_replace_agents(cx);
        }
        cx.notify();
    }

    pub(super) fn close_replace(&mut self, cx: &mut Context<Self>) {
        if self.replace.saving() {
            return;
        }
        self.replace.open = false;
        self.replace.close_dir_field();
        self.replace.note = None;
        cx.notify();
    }

    pub(super) fn select_replace_agent(&mut self, agent: String, cx: &mut Context<Self>) {
        if self.replace.executing {
            return;
        }
        if self.replace.selected_agent.as_deref() != Some(agent.as_str()) {
            self.replace.selected_source = self
                .replace
                .agents
                .iter()
                .find(|source| source.name == agent)
                .cloned();
            self.replace.selected_agent = Some(agent);
            // Its own machine isn't offered as a destination.
            if self.replace.selected_destination.is_some()
                && self.replace.selected_destination.as_deref() == self.replace.source_machine()
            {
                self.replace.selected_destination = None;
            }
            self.replace.close_dir_field();
            self.replace.note = None;
            cx.notify();
        }
    }

    pub(super) fn select_replace_destination(
        &mut self,
        machine_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.replace.executing {
            return;
        }
        // Only destinations with a known role (`home.is_some()`) may be chosen.
        if self
            .machine_entry(&machine_id)
            .is_none_or(|entry| entry.machine.home.is_none())
        {
            return;
        }
        if self.replace.selected_destination.as_deref() != Some(machine_id.as_str()) {
            self.replace.selected_destination = Some(machine_id);
            self.replace.close_dir_field();
            self.replace.note = None;
            cx.notify();
        }
    }

    /// Open the destination folder field (no local
    /// length check). Does NOT invalidate active or in-flight checks on creation;
    /// only actual edits (`Changed`) or cancellation invalidate the preview.
    pub(super) fn open_replace_dir_field(
        &mut self,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.replace.dir_field.is_some() {
            return;
        }
        let field = cx.new(|cx| NameField::bare(initial, window, cx).without_cancel_on_blur());
        window.focus(&field.read(cx).focus.clone(), cx);
        let sub = cx.subscribe_in(&field, window, |section, _, event, _, cx| match event {
            NameEvent::Changed(_) => {
                section.replace.invalidate_preview();
                cx.notify();
            }
            NameEvent::Save => section.run_replace_check(cx),
            NameEvent::Cancel => {
                section.replace.close_dir_field();
                cx.notify();
            }
        });
        self.replace.dir_field = Some((field, sub));
        self.replace.pending_dir_initial = None;
        cx.notify();
    }

    pub(super) fn toggle_replace_overlap(&mut self, cx: &mut Context<Self>) {
        if self.replace.executing {
            return;
        }
        self.replace.overlap_acknowledged = !self.replace.overlap_acknowledged;
        cx.notify();
    }

    /// Run `POST /api/agents/{name}/replace` with `check: true` and its own
    /// UUIDv7 request ID. Enforces role/reachability gating and validates
    /// destination membership generation before accepting the preview.
    pub(super) fn run_replace_check(&mut self, cx: &mut Context<Self>) {
        self.start_replace_check(None, None, cx);
    }

    fn start_replace_check(
        &mut self,
        keep_changed_warning: Option<String>,
        override_dir: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.replace.executing || self.pending_replace(cx).is_some() {
            return;
        }
        if self.replace_availability() != Some(true) {
            self.replace.note = Some(self.replace_unavailable());
            cx.notify();
            return;
        }
        let (Some(connection), Some(agent), Some(to_machine)) = (
            self.connection.clone(),
            self.replace.selected_agent.clone(),
            self.replace.selected_destination.clone(),
        ) else {
            self.replace.note =
                Some("Choose both an agent and a destination machine first.".into());
            cx.notify();
            return;
        };
        let Some(destination_entry) = self
            .machine_entry(&to_machine)
            .filter(|entry| entry.machine.home.is_some())
            .cloned()
        else {
            self.replace.note = Some(
                "The destination machine\u{2019}s role isn\u{2019}t known. Refresh machines and choose again."
                    .into(),
            );
            cx.notify();
            return;
        };
        let typed_dir = override_dir.or_else(|| {
            self.replace
                .dir_field
                .as_ref()
                .map(|(field, _)| field.read(cx).value().trim().to_owned())
                .filter(|dir| !dir.is_empty())
        });
        let check = ReplaceCheckRequest::new(to_machine, typed_dir);
        let check_request_id = uuid::Uuid::now_v7().simple().to_string();
        self.replace.check_generation = self.replace.check_generation.wrapping_add(1);
        let generation = self.replace.check_generation;
        self.replace.checking = true;
        self.replace.preview = None;
        self.replace.overlap_acknowledged = false;
        self.replace.completed = None;
        self.replace.changed_warning = keep_changed_warning;
        self.replace.note = None;
        cx.notify();
        let work = request(cx.background_executor(), move || {
            connection.replace_check(&agent, &check, &check_request_id)
        });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            let _ = this.update(cx, |section, cx| {
                // Drop stale check completions if agent, destination, or folder changed.
                if section.replace.check_generation != generation {
                    return;
                }
                section.replace.checking = false;
                match outcome {
                    Ok(reply) if !section.replace.is_selected(&reply) => {
                        section.replace.selected_agent = None;
                        section.replace.selected_source = None;
                        section.replace.close_dir_field();
                        section.replace.note = Some(format!(
                            "{} was registered again or moved since you chose it. Choose the agent again.",
                            reply.agent
                        ));
                        section.read_replace_agents(cx);
                    }
                    Ok(reply) => {
                        if !destination_generation_matches(
                            &destination_entry,
                            reply.destination_membership_generation.as_deref(),
                        ) {
                            section.replace.preview = None;
                            section.replace.note = Some(
                                "Destination membership changed during the check. Refresh machines and run the check again."
                                    .into(),
                            );
                        } else {
                            if section.replace.pending_dir_initial.is_none() {
                                section.replace.dir_required = false;
                            }
                            section.replace.preview = Some(reply);
                            section.replace.note = None;
                        }
                    }
                    Err(ActionError::DestinationDirRequired(msg)) => {
                        section.replace.dir_required = true;
                        section.replace.note = Some(copy::action_error(
                            &ActionError::DestinationDirRequired(msg),
                            "checking replacement",
                        ));
                    }
                    Err(error) => {
                        section.replace.note =
                            Some(copy::check_error(&error, "checking replacement"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Execute `POST /api/agents/{name}/replace` with `check: false`, echoing
    /// every pin and `to.dir` from the preview under a fresh UUIDv7 request ID.
    pub(super) fn execute_replace(&mut self, cx: &mut Context<Self>) {
        if self.replace.saving() || self.pending_replace(cx).is_some() {
            return;
        }
        if self.replace_availability() != Some(true) {
            self.replace.note = Some(self.replace_unavailable());
            cx.notify();
            return;
        }
        let Some(preview) = self.replace.preview.clone() else {
            return;
        };
        let Some(destination_entry) = self.machine_entry(&preview.to.machine_id) else {
            self.replace.preview = None;
            self.replace.note = Some(
                "Destination machine is no longer in the machine list. Refresh and run a new check."
                    .into(),
            );
            cx.notify();
            return;
        };
        if !destination_generation_matches(
            destination_entry,
            preview.destination_membership_generation.as_deref(),
        ) {
            self.replace.preview = None;
            self.replace.note = Some(
                "Destination membership changed since the check. Refresh and run a new check."
                    .into(),
            );
            cx.notify();
            return;
        }
        if preview.requires_overlap_acknowledgement() && !self.replace.overlap_acknowledged {
            self.replace.note = Some(
                "Acknowledge possible overlap with the unconfirmed old session before replacing."
                    .into(),
            );
            cx.notify();
            return;
        }
        let explicit_dir = self
            .replace
            .dir_field
            .as_ref()
            .map(|(field, _)| field.read(cx).value().trim().to_owned())
            .filter(|dir| !dir.is_empty());
        let execute = preview.execute_request(self.replace.overlap_acknowledged);
        let pending = PendingReplace {
            agent: preview.agent.clone(),
            request_id: uuid::Uuid::now_v7().simple().to_string(),
            execute,
            explicit_dir,
            from_machine: crate::desktop::agent_groups::machine_display_name(
                &preview.from.machine,
                &preview.from.machine_id,
            ),
            to_machine: crate::desktop::agent_groups::machine_display_name(
                &preview.to.machine,
                &preview.to.machine_id,
            ),
            prior_unknown: false,
            in_flight: true,
        };
        mutate_replaces(cx, |replaces| {
            replaces.0.insert(self.profile_id.clone(), pending.clone());
        });
        self.send_replace_execute(pending, cx);
    }

    /// Retry an uncertain Replace execute with the EXACT same `request_id` and
    /// `ReplaceExecuteRequest` body. Enforces role/connectivity gating first.
    pub(super) fn retry_pending_replace(&mut self, cx: &mut Context<Self>) {
        if self.replace.saving() {
            return;
        }
        let Some(mut pending) = self.pending_replace(cx) else {
            return;
        };
        if pending.in_flight {
            return;
        }
        if self.replace_availability() != Some(true) {
            self.replace.note = Some(format!(
                "{}. Keep this pending replacement and retry with the same request once connected.",
                self.replace_blocked_by()
            ));
            cx.notify();
            return;
        }
        pending.in_flight = true;
        mutate_replaces(cx, |replaces| {
            if let Some(stored) = replaces.0.get_mut(&self.profile_id)
                && stored.request_id == pending.request_id
            {
                stored.in_flight = true;
            }
        });
        self.send_replace_execute(pending, cx);
    }

    fn send_replace_execute(&mut self, pending: PendingReplace, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            apply_replace_global_settlement(
                cx,
                &self.profile_id,
                &pending,
                &Err(ActionError::Unavailable),
            );
            return;
        };
        self.replace.executing = true;
        self.replace.note = None;
        cx.notify();
        let req = pending.clone();
        let profile_id = self.profile_id.clone();
        let work = request(cx.background_executor(), move || {
            connection.replace_execute(&req.agent, &req.execute, &req.request_id)
        });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            // Settled in app globals first. A page that closed during the
            // request, or can't show the answer now, leaves it there until a
            // page of the profile can.
            cx.update(|cx| {
                apply_replace_global_settlement(cx, &profile_id, &pending, &outcome);
                // One still unanswered shows its own card.
                let unanswered = cx
                    .try_global::<UnansweredReplaces>()
                    .is_some_and(|replaces| replaces.0.contains_key(&profile_id));
                let shown = this.update(cx, |section, cx| {
                    section.replace.executing = false;
                    cx.notify();
                    let shown = unanswered || section.replace_availability() == Some(true);
                    if !shown {
                        // Another page may take the answer: this check is spent.
                        section.replace.invalidate_preview();
                    }
                    shown
                });
                match this.upgrade() {
                    Some(section) if shown.unwrap_or(false) => section.update(cx, |section, cx| {
                        section.apply_replace_outcome(pending, outcome, true, cx);
                    }),
                    _ if !unanswered => mutate_replaces(cx, |replaces| {
                        replaces.1.insert(profile_id, (pending, outcome));
                    }),
                    _ => {}
                }
            });
        })
        .detach();
    }

    /// Take the answer to a replacement that no page could show, once this
    /// page can. What it asks for is shown; nothing is sent until the
    /// person acts.
    pub(super) fn take_undelivered_replace(&mut self, cx: &mut Context<Self>) {
        if self.replace_availability() != Some(true)
            || cx
                .try_global::<UnansweredReplaces>()
                .is_none_or(|replaces| !replaces.1.contains_key(&self.profile_id))
        {
            return;
        }
        let taken = mutate_replaces(cx, |replaces| replaces.1.remove(&self.profile_id));
        if let Some((pending, outcome)) = taken {
            self.replace.invalidate_preview();
            self.apply_replace_outcome(pending, outcome, false, cx);
        }
    }

    /// Show what an execute came to. `recheck` runs the new check some
    /// refusals ask for at once.
    fn apply_replace_outcome(
        &mut self,
        pending: PendingReplace,
        outcome: Result<ReplaceReply, ActionError>,
        recheck: bool,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            Ok(reply) => {
                self.replace.preview = None;
                self.replace.overlap_acknowledged = false;
                self.replace.changed_warning = None;
                self.replace.completed = Some(reply);
                self.replace.note = None;
                self.read_replace_agents(cx);
            }
            Err(
                error @ (ActionError::AffectedAgentsChanged(_)
                | ActionError::OverlapAcknowledgementRequired(_)),
            ) => {
                self.restore_from_pending(&pending, false);
                if !self.replace.agents_loaded {
                    self.read_replace_agents(cx);
                }
                self.replace.preview = None;
                self.replace.overlap_acknowledged = false;
                let warning = copy::action_error(&error, "replacing");
                if recheck {
                    let dir = pending
                        .explicit_dir
                        .clone()
                        .or_else(|| Some(pending.execute.dir.clone()));
                    self.start_replace_check(Some(warning), dir, cx);
                } else {
                    self.replace.changed_warning = Some(warning);
                }
            }
            Err(ActionError::DestinationDirRequired(msg)) => {
                self.restore_from_pending(&pending, true);
                if !self.replace.agents_loaded {
                    self.read_replace_agents(cx);
                }
                self.replace.preview = None;
                self.replace.overlap_acknowledged = false;
                self.replace.note = Some(copy::action_error(
                    &ActionError::DestinationDirRequired(msg),
                    "replacing",
                ));
            }
            Err(ActionError::Binding(home))
                if pending.prior_unknown
                    && let Some(said) = home.home_repeated() =>
            {
                self.replace.note = Some(said.into());
            }
            Err(
                error @ (ActionError::HomeUnreachable(_)
                | ActionError::Binding(_)
                | ActionError::Forbidden(_)
                | ActionError::Unavailable),
            ) => {
                if pending.prior_unknown {
                    self.replace.note = Some(format!(
                        "Retry didn\u{2019}t reach Home ({}). The earlier replacement attempt is still unknown — retry with the same request once available.",
                        copy::action_error(&error, "replacing")
                    ));
                } else {
                    self.restore_from_pending(&pending, false);
                    self.replace.note = Some(copy::action_error(&error, "replacing"));
                }
            }
            Err(ActionError::Unknown) => {
                self.replace.note = Some(format!(
                    "Replacement of {} to {} has an unknown outcome. Do not start a new check — retry with the same request.",
                    pending.agent, pending.to_machine
                ));
            }
            Err(error) => {
                self.restore_from_pending(&pending, false);
                if !self.replace.agents_loaded {
                    self.read_replace_agents(cx);
                }
                self.replace.preview = None;
                self.replace.overlap_acknowledged = false;
                self.replace.changed_warning = None;
                self.replace.note = Some(copy::action_error(&error, "replacing"));
            }
        }
        cx.notify();
    }

    /// Whether Replace can be offered on this machine right now:
    /// - Home (`Some(true)`): `Some(true)`.
    /// - Member (`Some(false)`): `Some(true)` ONLY when fresh `service.sock`
    ///   offline status confirms explicit member role, same machine ID,
    ///   matching current generation, non-departed generation, and `Connected`.
    /// - Unknown role (`None`): `None` (hide).
    pub(super) fn replace_availability(&self) -> Option<bool> {
        let local = self.local_machine_record()?;
        match local.machine.home {
            Some(true) => Some(true),
            Some(false) => {
                let connected = !self.offline.stale
                    && self.offline.status.as_ref().is_some_and(|status| {
                        let matching_gen = match (
                            local.membership_generation.as_deref(),
                            status.membership_generation.as_deref(),
                        ) {
                            (Some(local_gen), Some(offline_gen))
                                if !local_gen.trim().is_empty() && local_gen == offline_gen =>
                            {
                                Some(local_gen)
                            }
                            _ => None,
                        };
                        let Some(generation) = matching_gen else {
                            return false;
                        };
                        !self
                            .leave
                            .is_departed_or_unverified(&local.machine.id, Some(generation))
                            && status.home == Some(false)
                            && status.machine_id == local.machine.id
                            && self.offline_matches_local(status)
                            && self.offline.home_reachable() == Some(true)
                    });
                Some(can_replace_from(&local.machine, connected))
            }
            None => None,
        }
    }

    /// Whether this machine left the profile, by its listed membership.
    fn local_departed(&self) -> bool {
        self.local_machine_record().is_some_and(|local| {
            self.leave.is_departed_or_unverified(
                &local.machine.id,
                local.membership_generation.as_deref(),
            )
        })
    }

    /// What keeps this member from replacing: Home is said to be out of reach
    /// only when this machine's own service just reported that.
    pub(super) fn replace_blocked_by(&self) -> &'static str {
        if self.local_departed() {
            "This machine left the profile"
        } else if self.offline.home_reachable() == Some(false) {
            "Home can\u{2019}t be reached"
        } else {
            "This machine\u{2019}s connection to Home isn\u{2019}t confirmed"
        }
    }

    fn replace_unavailable(&self) -> String {
        format!(
            "{}, so replacing an agent\u{2019}s machine isn\u{2019}t available right now.",
            self.replace_blocked_by()
        )
    }

    pub(super) fn replace_card(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        // Open the folder field ONLY when Core requested one (`dir_required`).
        if self.replace.dir_required && self.replace.dir_field.is_none() {
            let initial = self.replace.pending_dir_initial.take().unwrap_or_default();
            self.open_replace_dir_field(&initial, window, cx);
        }
        let (t, c) = (tokens(), colors());
        let meta = |text: String| ui::text(div().text_color(c.muted), &t.text.meta).child(text);

        // Show simple progress while a Replace POST is actively in flight;
        // surface "outcome unknown" + retry ONLY after actual uncertainty.
        if let Some(pending) = self.pending_replace(cx) {
            if self.replace.executing || pending.in_flight {
                return Some(
                    ui::info_card()
                        .child(
                            ui::text(div().text_color(c.text), &t.text.group_title).child(format!(
                                "Replacing {} ({} \u{2192} {})…",
                                pending.agent, pending.from_machine, pending.to_machine
                            )),
                        )
                        .child(meta(format!("Destination folder: {}", pending.execute.dir)))
                        .into_any_element(),
                );
            }
            let can_retry = !self.replace.executing && self.replace_availability() == Some(true);
            let blocked_note = (self.replace_availability() != Some(true)).then(|| {
                format!(
                    "{}. Retry with the same request once connected.",
                    self.replace_blocked_by()
                )
            });
            return Some(
                ui::info_card()
                    .child(
                        ui::text(div().text_color(c.attention_text), &t.text.group_title).child(
                            format!(
                                "Replace {} ({} \u{2192} {}): outcome unknown",
                                pending.agent, pending.from_machine, pending.to_machine
                            ),
                        ),
                    )
                    .child(meta(format!("Destination folder: {}", pending.execute.dir)))
                    .children(blocked_note.map(meta))
                    .children(self.replace.note.as_ref().map(|n| meta(n.clone())))
                    .child(
                        ui::button_if(
                            can_retry,
                            "replace-retry-same",
                            "Retry with same request",
                            ui::Button::Secondary,
                        )
                        .when(can_retry, |el| {
                            el.on_click(
                                cx.listener(|section, _, _, cx| section.retry_pending_replace(cx)),
                            )
                        }),
                    )
                    .into_any_element(),
            );
        }

        let availability = self.replace_availability()?;
        if !availability {
            // A machine that left has nothing more to offer here.
            if self.local_departed() {
                return None;
            }
            return Some(
                ui::info_card()
                    .child(meta(self.replace_unavailable()))
                    .into_any_element(),
            );
        }

        if !self.replace.open && self.replace.completed.is_none() {
            return None;
        }

        let mut card = ui::info_card().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(t.space.s8))
                .child(
                    ui::text(div().text_color(c.text), &t.text.group_title)
                        .child("Replace an agent\u{2019}s machine"),
                )
                .child(
                    ui::text_action("replace-close", "Close")
                        .on_click(cx.listener(|section, _, _, cx| section.close_replace(cx))),
                ),
        );

        if let Some(completed) = &self.replace.completed {
            let from_name = crate::desktop::agent_groups::machine_display_name(
                &completed.from.machine,
                &completed.from.machine_id,
            );
            let to_name = crate::desktop::agent_groups::machine_display_name(
                &completed.to.machine,
                &completed.to.machine_id,
            );
            card = card
                .child(meta(format!(
                    "Moved {} from {} ({}) to {} ({}).",
                    completed.agent, from_name, completed.from.dir, to_name, completed.to.dir
                )))
                .child(
                    ui::text(
                        div().text_color(if completed.started {
                            c.muted
                        } else {
                            c.attention_text
                        }),
                        &t.text.meta,
                    )
                    .child(copy::replace_completed_start_line(completed, &to_name)),
                );
            if let Some(revoked) = &completed.revoked {
                card = card.child(meta(format!(
                    "Browsers released: {} (confirmed: {}) · Terminal grants revoked: {}.",
                    revoked.browsers_released,
                    if revoked.browser_revocations_confirmed {
                        "yes"
                    } else {
                        "no"
                    },
                    if revoked.terminal_grants_revoked {
                        "yes"
                    } else {
                        "no"
                    },
                )));
            }
            if completed.possible_overlap.may_overlap
                && let Some(on_reconnect) = completed.possible_overlap.on_reconnect.as_deref()
            {
                card = card.child(meta(on_reconnect.to_owned()));
            }
            return Some(card.into_any_element());
        }

        // Source agent picker (with error + retry if roster read failed)
        card = card.child(meta("1. Choose source agent:".into()));
        if let Some(err) = &self.replace.agents_error {
            card = card
                .child(
                    ui::text(div().text_color(c.attention_text), &t.text.meta).child(err.clone()),
                )
                .child(
                    ui::text_action("replace-agents-retry", "Try again")
                        .on_click(cx.listener(|section, _, _, cx| section.read_replace_agents(cx))),
                );
        } else if self.replace.agents.is_empty() {
            card = card.child(meta(if self.replace.agents_loaded {
                "No agents found in this profile.".into()
            } else {
                "Reading profile agents\u{2026}".into()
            }));
        } else {
            let mut row = div().flex().flex_wrap().gap(px(t.space.s6));
            for (i, agent) in self.replace.agents.iter().enumerate() {
                let selected = self.replace.selected_agent.as_deref() == Some(agent.name.as_str());
                let label = match &agent.machine_name {
                    Some(m) => format!("{} ({m})", agent.name),
                    None => agent.name.clone(),
                };
                let name = agent.name.clone();
                row = row.child(
                    ui::button(
                        SharedString::from(format!("replace-agent-{i}")),
                        label,
                        if selected {
                            ui::Button::Secondary
                        } else {
                            ui::Button::Quiet
                        },
                    )
                    .on_click(cx.listener(move |section, _, _, cx| {
                        section.select_replace_agent(name.clone(), cx)
                    })),
                );
            }
            card = card.child(row);
        }

        // Destination machine picker (only machines with known role `home.is_some()`)
        let source_machine_id = self.replace.source_machine();
        card = card.child(meta("2. Choose destination machine:".into()));
        let mut dest_row = div().flex().flex_wrap().gap(px(t.space.s6));
        for (i, entry) in self.machine_entries().iter().enumerate() {
            if entry.machine.home.is_none() || source_machine_id == Some(entry.machine.id.as_str())
            {
                continue;
            }
            let selected =
                self.replace.selected_destination.as_deref() == Some(entry.machine.id.as_str());
            let label = crate::desktop::agent_groups::machine_display_name(
                &entry.machine.name,
                &entry.machine.id,
            );
            let id = entry.machine.id.clone();
            dest_row = dest_row.child(
                ui::button(
                    SharedString::from(format!("replace-dest-{i}")),
                    label,
                    if selected {
                        ui::Button::Secondary
                    } else {
                        ui::Button::Quiet
                    },
                )
                .on_click(cx.listener(move |section, _, _, cx| {
                    section.select_replace_destination(id.clone(), cx)
                })),
            );
        }
        card = card.child(dest_row);

        // Destination folder field appears ONLY when Core asked for one (`destination_dir_required`).
        if let Some((field, _)) = &self.replace.dir_field {
            card = card
                .child(meta(
                    "Destination folder (changing this requires a new check):".into(),
                ))
                .child(field.clone());
        }

        // Check button
        card = card.child(
            ui::button_if(
                !self.replace.saving(),
                "replace-check",
                "Check replacement",
                ui::Button::Secondary,
            )
            .when(!self.replace.saving(), |el| {
                el.on_click(cx.listener(|section, _, _, cx| section.run_replace_check(cx)))
            }),
        );

        // Warning preserved across automatic recheck after 409 affected_agents_changed
        // or 409 overlap_acknowledgement_required.
        if let Some(warning) = &self.replace.changed_warning {
            card = card.child(
                ui::text(div().text_color(c.attention_text), &t.text.meta).child(warning.clone()),
            );
        }

        // Preview card
        if let Some(preview) = &self.replace.preview {
            let from_name = crate::desktop::agent_groups::machine_display_name(
                &preview.from.machine,
                &preview.from.machine_id,
            );
            let to_name = crate::desktop::agent_groups::machine_display_name(
                &preview.to.machine,
                &preview.to.machine_id,
            );
            card = card
                .child(
                    ui::text(div().text_color(c.text), &t.text.meta).child(format!(
                        "Preview: move workspace {} from {} ({}) to {} ({})",
                        preview.workspace, from_name, preview.from.dir, to_name, preview.to.dir
                    )),
                )
                .child(meta(
                    "This moves the whole workspace. Only the main agent starts; all other affected agents move with it and stay stopped."
                        .into(),
                ));
            for affected in &preview.affected_agents {
                let starts = if affected.will_start {
                    "starts after move"
                } else {
                    "moves, stays stopped"
                };
                card = card.child(meta(format!(
                    "\u{2022} {} ({}) — {starts}",
                    affected.name, affected.last_known_state
                )));
            }
            let updated = preview
                .memory
                .updated_at
                .as_deref()
                .map(super::clock)
                .unwrap_or_else(|| "age unknown".into());
            let seal = if preview.memory.unsealed {
                "unsealed"
            } else {
                "sealed"
            };
            card = card.child(meta(format!(
                "Workspace memory revision {} ({seal}, updated: {updated}).",
                preview.memory.revision
            )));

            if preview.requires_overlap_acknowledgement() {
                if let Some(msg) = preview.possible_overlap.message.as_deref() {
                    card = card.child(
                        ui::text(div().text_color(c.attention_text), &t.text.meta)
                            .child(msg.to_owned()),
                    );
                }
                if let Some(on_reconnect) = preview.possible_overlap.on_reconnect.as_deref() {
                    card = card.child(meta(on_reconnect.to_owned()));
                }
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(
                            ui::switch("replace-ack-overlap", self.replace.overlap_acknowledged)
                                .on_click(cx.listener(|section, _, _, cx| {
                                    section.toggle_replace_overlap(cx)
                                })),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(meta(
                                    "I acknowledge the old machine may still run locally until it reconnects."
                                        .into(),
                                )),
                        ),
                );
            }

            let can_execute = !self.replace.saving()
                && (!preview.requires_overlap_acknowledgement()
                    || self.replace.overlap_acknowledged);
            card = card.child(
                ui::button_if(
                    can_execute,
                    "replace-execute",
                    format!("Replace {} on {to_name}", preview.agent),
                    ui::Button::Secondary,
                )
                .when(can_execute, |el| {
                    el.on_click(cx.listener(|section, _, _, cx| section.execute_replace(cx)))
                }),
            );
        }

        if let Some(note) = &self.replace.note {
            card = card.child(
                ui::text(div().text_color(c.attention_text), &t.text.meta).child(note.clone()),
            );
        }

        Some(card.into_any_element())
    }
}

fn mutate_replaces<R>(cx: &mut App, f: impl FnOnce(&mut UnansweredReplaces) -> R) -> R {
    if !cx.has_global::<UnansweredReplaces>() {
        cx.set_global(UnansweredReplaces::default());
    }
    cx.update_global::<UnansweredReplaces, _>(|replaces, _| f(replaces))
}

/// Settle or mark `prior_unknown` on a Replace execute in app globals
/// independently of view lifetime, guarded by matching `request_id`,
/// notifying global observers.
pub(super) fn apply_replace_global_settlement(
    cx: &mut App,
    profile_id: &str,
    pending: &PendingReplace,
    outcome: &Result<ReplaceReply, ActionError>,
) {
    mutate_replaces(cx, |replaces| {
        let Some(stored) = replaces.0.get_mut(profile_id) else {
            return;
        };
        if stored.request_id != pending.request_id {
            return;
        }
        match outcome {
            Ok(_) => {
                replaces.0.remove(profile_id);
            }
            Err(ActionError::Unknown) => {
                stored.prior_unknown = true;
                stored.in_flight = false;
            }
            Err(
                ActionError::HomeUnreachable(_)
                | ActionError::Binding(_)
                | ActionError::Forbidden(_)
                | ActionError::Unavailable,
            ) => {
                if stored.prior_unknown || pending.prior_unknown {
                    stored.prior_unknown = true;
                    stored.in_flight = false;
                } else {
                    replaces.0.remove(profile_id);
                }
            }
            Err(_) => {
                replaces.0.remove(profile_id);
            }
        }
    });
}
