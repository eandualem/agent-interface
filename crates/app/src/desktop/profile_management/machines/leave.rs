//! Member-only Leave flow on this machine's local `service.sock`, independent
//! of Home reachability.
//!
//! - Preflight (`GET /api/profiles/{id}/leave`), execute
//!   (`POST /api/profiles/{id}/leave`), and status lookup
//!   (`GET /api/machine/leaves/{operation_id}`) are bound to local machine ID,
//!   profile ID, and membership generation.
//! - `partial_stop` requires a fresh `GET` preflight and a new `operation_id`.
//! - Unknown or unrecognized outcomes (`Unknown`, `Other`) poll
//!   `GET /api/machine/leaves/{operation_id}` until resolved (never expiring
//!   by age, never racing a retry against status lookup), with HTTP 404
//!   reported as "no longer known".

use std::{collections::HashMap, time::Duration};

use agent_interface_roster::profiles::{
    home_move::Conflict,
    machines::{ActionError, LeaveLookup, LeaveOutcome, LeavePreflight, LeaveResult},
};
use gpui::{App, Context, div, prelude::*, px};

use super::{Section, copy, home_move::request, ui};
use crate::desktop::{
    design::{colors, tokens},
    workspace_profiles::Route,
};

/// How often to poll `GET /api/machine/leaves/{operation_id}` while an
/// uncertain leave has not yet resolved. Never expires by age.
const LEAVE_STATUS_POLL: Duration = Duration::from_secs(3);

/// Exact in-flight / uncertain Leave request kept across page close while the
/// app runs, keyed by `profile_id`. Shared with Saved requests (`Page::History`)
/// so a lost reply stays checkable even after the profile slot is released.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::desktop::profile_management) struct PendingLeaveRequest {
    pub(in crate::desktop::profile_management) profile_id: String,
    pub(in crate::desktop::profile_management) profile_name: String,
    pub(in crate::desktop::profile_management) machine_id: String,
    pub(in crate::desktop::profile_management) machine_name: String,
    pub(in crate::desktop::profile_management) operation_id: String,
    pub(in crate::desktop::profile_management) expected_membership_generation: String,
    /// The copy that the question said goes with it.
    pub(in crate::desktop::profile_management) set_aside_move_id: Option<String>,
    /// True while the POST is currently in flight; false once an uncertain
    /// outcome has landed.
    pub(in crate::desktop::profile_management) in_flight: bool,
}

#[derive(Default)]
pub(in crate::desktop::profile_management) struct UnansweredLeaves(
    pub(in crate::desktop::profile_management) HashMap<String, PendingLeaveRequest>,
);
impl gpui::Global for UnansweredLeaves {}

/// Open browser panes and unsent drafts inventory for a profile before Leave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LocalProfileImpact {
    pub(super) open_panes: usize,
    pub(super) unsent_drafts: Option<usize>,
}

/// Count open panes across all `Browser` windows belonging to `profile_id`.
/// Windows on one library each hold all its panes, which count once.
pub(super) fn count_open_panes(profile_id: &str, cx: &App) -> usize {
    let mut panes = std::collections::HashSet::new();
    for handle in cx
        .windows()
        .into_iter()
        .filter_map(|w| w.downcast::<crate::desktop::Browser>())
    {
        let Ok(browser) = handle.read(cx) else {
            continue;
        };
        let Some(layout) = &browser.layout else {
            continue;
        };
        for space in &layout.model().workspaces {
            // One whose profile couldn't be opened shows no panes.
            if space.profile_id.as_deref() == Some(profile_id)
                && matches!(browser.workspace_profiles.route(space), Route::Bound(_))
            {
                for tab in &space.tabs {
                    tab.tree.for_each_leaf(&mut |leaf| {
                        panes.insert((&browser.directory, &space.id, &leaf.id));
                    });
                }
            }
        }
    }
    panes.len()
}

#[derive(Default)]
pub(super) struct LeaveFlow {
    pub(super) loading_preflight: bool,
    pub(super) preflight: Option<(LeavePreflight, String, LocalProfileImpact)>,
    pub(super) busy: bool,
    pub(super) checking_status: bool,
    pub(super) result: Option<(LeaveResult, String)>,
    /// `(machine_id, membership_generation)` that finished leaving
    /// (`LeftHomeAcknowledged` or `LeftHomePending`). Retires stale Leave and
    /// Continue offline controls for that departed generation only; cleared
    /// automatically if a refresh shows a newer generation (rejoin).
    pub(super) departed_generation: Option<(String, String)>,
    /// Set when `GET /api/machine/leaves/{operation_id}` returns 404.
    pub(super) not_known: Option<String>,
    pub(super) note: Option<String>,
    /// Why the question is asked again: a copy changed since it was answered.
    pub(super) copy_changed: Option<String>,
    _poll_task: Option<gpui::Task<()>>,
}

impl LeaveFlow {
    pub(super) fn saving(&self) -> bool {
        self.busy
    }

    pub(super) fn has_poll(&self) -> bool {
        self._poll_task.is_some()
    }

    /// Once departed, returns `true` for the departed generation AND when the
    /// generation is absent/empty (cannot prove a newer rejoin yet).
    pub(super) fn is_departed_or_unverified(
        &self,
        machine_id: &str,
        generation: Option<&str>,
    ) -> bool {
        let Some((departed_machine, departed_gen)) = &self.departed_generation else {
            return false;
        };
        if departed_machine != machine_id {
            return false;
        }
        generation.is_none_or(|g| g.trim().is_empty() || g == departed_gen)
    }

    pub(super) fn clear_departed_if_rejoined(&mut self, machine_id: &str, generation: &str) {
        if !generation.trim().is_empty()
            && self
                .departed_generation
                .as_ref()
                .is_some_and(|(m, g)| m == machine_id && g != generation)
        {
            self.departed_generation = None;
        }
    }
}

impl Section {
    /// Restore any unresolved Leave request kept in app globals for this
    /// profile and immediately check its status by operation ID.
    pub(super) fn restore_pending_leave(&mut self, cx: &mut Context<Self>) {
        if self.pending_leave(cx).is_some() {
            self.check_leave_status(cx);
        }
    }

    pub(super) fn pending_leave(&self, cx: &App) -> Option<PendingLeaveRequest> {
        cx.try_global::<UnansweredLeaves>()
            .and_then(|map| map.0.get(&self.profile_id))
            .cloned()
    }

    /// Confirmed local member `(machine_id, display_name, known_generation)`
    /// from either the local machine row or `service.sock` offline status.
    /// Fails closed (`None`) when `home` is `Some(true)` or unknown (`None`).
    fn verified_local_member(&self) -> Option<(String, String, Option<String>)> {
        if let Some(local) = self.local_machine_record() {
            if local.machine.home != Some(false) {
                return None;
            }
            let name = crate::desktop::agent_groups::machine_display_name(
                &local.machine.name,
                &local.machine.id,
            );
            let generation = local.membership_generation.clone().or_else(|| {
                (!self.offline.stale)
                    .then_some(self.offline.status.as_ref())
                    .flatten()
                    .filter(|s| s.machine_id == local.machine.id)
                    .and_then(|s| s.membership_generation.clone())
            });
            return Some((local.machine.id.clone(), name, generation));
        }
        if let Some(status) = &self.offline.status
            && !self.offline.stale
            && status.home == Some(false)
            && !status.machine_id.is_empty()
            && self
                .local_machine_id()
                .is_none_or(|expected| expected == status.machine_id)
        {
            let name = self.local_machine_display_name(&status.machine_id);
            return Some((
                status.machine_id.clone(),
                name,
                status.membership_generation.clone(),
            ));
        }
        None
    }

    /// Run `GET /api/profiles/{id}/leave` on `service.sock`, bound to this
    /// confirmed member machine's ID, profile ID, and known generation.
    pub(super) fn begin_leave(&mut self, cx: &mut Context<Self>) {
        if self.leave.loading_preflight || self.leave.busy {
            return;
        }
        if self.pending_leave(cx).is_some() {
            self.check_leave_status(cx);
            return;
        }
        let Some((expected_machine_id, machine_name, known_generation)) =
            self.verified_local_member()
        else {
            self.leave.note = Some(
                "Leaving is only available on a verified member machine\u{2019}s own row.".into(),
            );
            cx.notify();
            return;
        };
        if self
            .leave
            .is_departed_or_unverified(&expected_machine_id, known_generation.as_deref())
        {
            return;
        }
        let Some(service) = self.service.clone() else {
            self.leave.note = Some(
                "This machine\u{2019}s local Agent Interface Core service socket isn\u{2019}t configured."
                    .into(),
            );
            cx.notify();
            return;
        };
        let profile_id = self.profile_id.clone();
        let open_panes = count_open_panes(&profile_id, cx);
        self.leave.loading_preflight = true;
        self.leave.preflight = None;
        self.leave.result = None;
        self.leave.not_known = None;
        self.leave.note = None;
        self.leave.copy_changed = None;
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            // Reads the draft file, so beside the request.
            let unsent_drafts = crate::desktop::drafts::unsent_count(&profile_id);
            (service.leave_preflight(&profile_id), unsent_drafts)
        });
        cx.spawn(async move |this, cx| {
            let (preflight, unsent_drafts) = work.await;
            let _ = this.update(cx, |section, cx| {
                section.leave.loading_preflight = false;
                match preflight {
                    Ok(preflight) => {
                        let machine_matches = preflight.machine_id == expected_machine_id;
                        let generation_matches = known_generation
                            .as_deref()
                            .is_none_or(|generation| generation == preflight.membership_generation);
                        if !machine_matches || !generation_matches {
                            section.leave.note = Some(
                                "Membership changed before leaving could be checked. Refresh and try again."
                                    .into(),
                            );
                        } else {
                            let impact = LocalProfileImpact {
                                open_panes,
                                unsent_drafts,
                            };
                            section.leave.preflight = Some((preflight, machine_name, impact));
                        }
                    }
                    Err(error) => {
                        section.leave.note = Some(copy::check_error(&error, "checking leave"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cancel_leave(&mut self, cx: &mut Context<Self>) {
        if self.leave.busy {
            return;
        }
        self.leave.preflight = None;
        cx.notify();
    }

    /// Execute `POST /api/profiles/{id}/leave` from the loaded preflight with a
    /// fresh UUIDv7 `operation_id`, re-checking local machine ID and generation
    /// before sending and persisting the request before dispatch.
    pub(super) fn confirm_leave(&mut self, cx: &mut Context<Self>) {
        if self.leave.busy || self.pending_leave(cx).is_some() {
            return;
        }
        let Some((preflight, machine_name, _)) = self.leave.preflight.clone() else {
            return;
        };
        if let Some((current_machine_id, _, current_generation)) = self.verified_local_member() {
            let mismatch = current_machine_id != preflight.machine_id
                || current_generation
                    .as_deref()
                    .is_some_and(|generation| generation != preflight.membership_generation);
            if mismatch {
                self.leave.preflight = None;
                self.leave.note = Some(
                    "Membership changed since the check. Refresh and run a fresh check before leaving."
                        .into(),
                );
                cx.notify();
                return;
            }
        } else {
            self.leave.preflight = None;
            self.leave.note = Some(
                "This machine\u{2019}s role could not be verified. Refresh before leaving.".into(),
            );
            cx.notify();
            return;
        }
        let pending = PendingLeaveRequest {
            profile_id: self.profile_id.clone(),
            profile_name: self.profile_name.clone(),
            machine_id: preflight.machine_id,
            machine_name,
            operation_id: uuid::Uuid::now_v7().simple().to_string(),
            expected_membership_generation: preflight.membership_generation,
            set_aside_move_id: preflight.set_aside.map(|copy| copy.move_id),
            in_flight: true,
        };
        mutate_leaves(cx, |leaves| {
            leaves.0.insert(self.profile_id.clone(), pending.clone());
        });
        self.leave.preflight = None;
        self.send_leave_request(pending, cx);
    }

    fn send_leave_request(&mut self, pending: PendingLeaveRequest, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            settle_pending_leave(cx, &pending.profile_id, &pending.operation_id);
            self.leave.note = Some(
                "This machine\u{2019}s local Agent Interface Core service socket isn\u{2019}t available."
                    .into(),
            );
            cx.notify();
            return;
        };
        self.leave.busy = true;
        self.leave.note = None;
        self.leave.not_known = None;
        cx.notify();
        let req = pending.clone();
        let work = request(cx.background_executor(), move || {
            service.leave_profile(
                &req.profile_id,
                &req.expected_membership_generation,
                req.set_aside_move_id.as_deref(),
                &req.operation_id,
            )
        });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            let delivered = this
                .update(cx, |section, cx| {
                    // Update globals while `busy` is still true so global
                    // observers never start a duplicate poll on this view.
                    apply_leave_global_settlement(cx, &pending, &outcome, true);
                    section.leave.busy = false;
                    match &outcome {
                        Ok(result) => {
                            section.apply_leave_result(result.clone(), pending.clone(), cx)
                        }
                        Err(ActionError::Unknown) => {
                            section.leave.note = Some(format!(
                                "Whether {} left this profile is unknown. Checking status until resolved; do not assume local agents stopped or unsent changes reached Home.",
                                pending.machine_name
                            ));
                            section.schedule_leave_poll(cx);
                        }
                        Err(error) => {
                            section.leave._poll_task = None;
                            let refused = copy::action_error(error, "leaving");
                            if error.home_move_conflict() == Some(Conflict::CopyChanged) {
                                // Nothing has begun: the person answers for
                                // the copy that is there now.
                                section.begin_leave(cx);
                                section.leave.copy_changed = Some(refused);
                            } else {
                                section.leave.note = Some(refused);
                            }
                        }
                    }
                    cx.notify();
                })
                .is_ok();
            if !delivered {
                cx.update(|cx| apply_leave_global_settlement(cx, &pending, &outcome, false));
            }
        })
        .detach();
    }

    fn apply_leave_result(
        &mut self,
        result: LeaveResult,
        pending: PendingLeaveRequest,
        cx: &mut Context<Self>,
    ) {
        if !leave_result_matches(&result, &pending) {
            self.leave.note = Some(format!(
                "Leave status reply for {} didn\u{2019}t match the expected membership; checking again.",
                pending.machine_name
            ));
            self.schedule_leave_poll(cx);
            return;
        }
        match result.outcome {
            LeaveOutcome::Unknown | LeaveOutcome::Other(_) => {
                self.leave.result = Some((result, pending.machine_name));
                self.leave.note = None;
                self.schedule_leave_poll(cx);
            }
            LeaveOutcome::PartialStop => {
                self.leave._poll_task = None;
                self.leave.result = Some((result, pending.machine_name));
                self.leave.note = None;
            }
            LeaveOutcome::LeftHomeAcknowledged | LeaveOutcome::LeftHomePending => {
                self.leave._poll_task = None;
                self.leave.departed_generation = Some((
                    result.machine_id.clone(),
                    result.membership_generation.clone(),
                ));
                self.leave.result = Some((result, pending.machine_name));
                self.leave.note = None;
            }
        }
    }

    /// Check `GET /api/machine/leaves/{operation_id}` on `service.sock` for the
    /// current uncertain leave. Never falls back to Home or creates a new ID.
    pub(super) fn check_leave_status(&mut self, cx: &mut Context<Self>) {
        if self.leave.checking_status || self.leave.busy {
            return;
        }
        let (Some(service), Some(pending)) = (self.service.clone(), self.pending_leave(cx)) else {
            return;
        };
        if pending.in_flight {
            return;
        }
        self.leave.checking_status = true;
        cx.notify();
        let operation_id = pending.operation_id.clone();
        let work = crate::desktop::profile_reads::by_id(
            cx.background_executor(),
            &pending.profile_id,
            move || service.leave_status(&operation_id),
        );
        cx.spawn(async move |this, cx| {
            let lookup = work.await.unwrap_or(Err(ActionError::Unavailable));
            let delivered = this
                .update(cx, |section, cx| {
                    // Update globals while `checking_status` is still true so
                    // global observers never start a duplicate poll on this view.
                    apply_leave_lookup_global_settlement(cx, &pending, &lookup, true);
                    section.leave.checking_status = false;
                    match &lookup {
                        Ok(LeaveLookup::Found(result)) => {
                            section.apply_leave_result(result.clone(), pending.clone(), cx);
                        }
                        Ok(LeaveLookup::NotKnown) => {
                            section.leave._poll_task = None;
                            section.leave.result = None;
                            section.leave.not_known = Some(format!(
                                "Leave operation {} is no longer known by Agent Interface Core.",
                                pending.operation_id
                            ));
                            section.leave.note = None;
                        }
                        Err(error) => {
                            // Still unknown: surface the failure and keep polling without age expiry.
                            section.leave.note =
                                Some(copy::check_error(error, "checking leave status"));
                            section.schedule_leave_poll(cx);
                        }
                    }
                    cx.notify();
                })
                .is_ok();
            if !delivered {
                cx.update(|cx| apply_leave_lookup_global_settlement(cx, &pending, &lookup, false));
            }
        })
        .detach();
    }

    fn schedule_leave_poll(&mut self, cx: &mut Context<Self>) {
        if self.pending_leave(cx).is_none() {
            self.leave._poll_task = None;
            return;
        }
        self.leave._poll_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LEAVE_STATUS_POLL).await;
            let _ = this.update(cx, |section, cx| {
                section.leave._poll_task = None;
                section.check_leave_status(cx);
            });
        }));
    }

    pub(super) fn leave_card(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (t, c) = (tokens(), colors());
        let meta = |text: String| ui::text(div().text_color(c.muted), &t.text.meta).child(text);

        if self.leave.loading_preflight {
            return Some(
                ui::info_card()
                    .child(meta(
                        "Checking what leaving this profile will affect\u{2026}".into(),
                    ))
                    .into_any_element(),
            );
        }

        if let Some((preflight, machine_name, impact)) = &self.leave.preflight {
            let agents_line = if preflight.agents.is_empty() {
                format!("No agents on {machine_name} will be stopped.")
            } else {
                format!(
                    "Agents on {machine_name} that will stop: {}.",
                    preflight.agents.join(", ")
                )
            };
            let unsynced_line = match preflight.unsynced_count {
                0 => "Unsynced items reported locally: 0.".into(),
                1 => {
                    "Unsynced items reported locally: 1 (unsent changes may not reach Home).".into()
                }
                n => format!(
                    "Unsynced items reported locally: {n} (unsent changes may not reach Home)."
                ),
            };
            let home_line = if preflight.home_reachable {
                "Home is currently reachable; this machine will try to sync and tell Home."
            } else {
                "Home is currently unreachable; this machine will leave locally without telling Home yet, and unsent changes will not reach Home."
            };
            let panes_line = match impact.open_panes {
                0 => "Open panes in this profile that will close: 0.".into(),
                1 => "Open panes in this profile that will close: 1.".into(),
                n => format!("Open panes in this profile that will close: {n}."),
            };
            let drafts_line = match impact.unsent_drafts {
                Some(n) => format!("Unsent or unconfirmed drafts in this profile: {n}."),
                None => "Unsent or unconfirmed drafts in this profile could not be counted.".into(),
            };
            let here = self.local_machine_record();
            let held = here
                .and_then(|entry| entry.home_copies.as_deref())
                .unwrap_or_default();
            return Some(
                ui::info_card()
                    .child(
                        ui::text(div().text_color(c.text), &t.text.group_title)
                            .child(format!("Leave this profile on {machine_name}")),
                    )
                    .children(self.leave.copy_changed.clone().map(|changed| {
                        ui::text(div().text_color(c.attention_text), &t.text.meta).child(changed)
                    }))
                    .child(meta(agents_line))
                    .child(meta(unsynced_line))
                    .child(meta(home_line.into()))
                    .child(meta(panes_line))
                    .child(meta(drafts_line))
                    .children(preflight.set_aside.as_ref().map(|copy| {
                        ui::text(div().text_color(c.text), &t.text.meta)
                            .child(copy::leaving_deletes(copy, machine_name, held))
                    }))
                    .child(meta(
                        match preflight.set_aside {
                            Some(_) => "Your other files on disk stay.",
                            None => "Your files on disk always stay.",
                        }
                        .into(),
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(t.space.s8))
                            .child(
                                ui::button_if(
                                    !self.leave.busy,
                                    "leave-confirm",
                                    "Leave profile",
                                    ui::Button::Secondary,
                                )
                                .when(!self.leave.busy, |el| {
                                    el.on_click(
                                        cx.listener(|section, _, _, cx| section.confirm_leave(cx)),
                                    )
                                }),
                            )
                            .child(
                                ui::button_if(
                                    !self.leave.busy,
                                    "leave-cancel",
                                    "Cancel",
                                    ui::Button::Quiet,
                                )
                                .when(!self.leave.busy, |el| {
                                    el.on_click(
                                        cx.listener(|section, _, _, cx| section.cancel_leave(cx)),
                                    )
                                }),
                            ),
                    )
                    .into_any_element(),
            );
        }

        if let Some(pending) = self.pending_leave(cx) {
            if self.leave.busy || pending.in_flight {
                return Some(
                    ui::info_card()
                        .child(
                            ui::text(div().text_color(c.text), &t.text.group_title).child(format!(
                                "Leaving this profile on {}…",
                                pending.machine_name
                            )),
                        )
                        .child(meta(
                            "Stopping local agents and recording departure…".into(),
                        ))
                        .into_any_element(),
                );
            }
            let mut card = ui::info_card()
                .child(
                    ui::text(div().text_color(c.attention_text), &t.text.group_title)
                        .child(format!("Leave outcome unknown on {}", pending.machine_name)),
                )
                .child(meta(format!("Operation: {}", pending.operation_id)));
            if let Some((result, name)) = &self.leave.result {
                for line in copy::leave_result_lines(result, name) {
                    card = card.child(meta(line));
                }
            }
            if let Some(note) = &self.leave.note {
                card = card.child(
                    ui::text(div().text_color(c.attention_text), &t.text.meta).child(note.clone()),
                );
            }
            card = card.child(
                ui::button_if(
                    !self.leave.checking_status && !self.leave.busy,
                    "leave-check-status",
                    "Check status",
                    ui::Button::Secondary,
                )
                .when(!self.leave.checking_status && !self.leave.busy, |el| {
                    el.on_click(cx.listener(|section, _, _, cx| section.check_leave_status(cx)))
                }),
            );
            return Some(card.into_any_element());
        }

        if let Some((result, name)) = &self.leave.result {
            let mut card = ui::info_card();
            for line in copy::leave_result_lines(result, name) {
                card = card.child(meta(line));
            }
            if result.outcome == LeaveOutcome::PartialStop {
                card = card.child(
                    ui::button(
                        "leave-partial-recheck",
                        "Run fresh check",
                        ui::Button::Secondary,
                    )
                    .on_click(cx.listener(|section, _, _, cx| section.begin_leave(cx))),
                );
            } else {
                card = card.child(ui::text_action("leave-result-dismiss", "Dismiss").on_click(
                    cx.listener(|section, _, _, cx| {
                        section.leave.result = None;
                        cx.notify();
                    }),
                ));
            }
            return Some(card.into_any_element());
        }

        if let Some(not_known) = &self.leave.not_known {
            return Some(
                ui::info_card()
                    .child(
                        ui::text(div().text_color(c.attention_text), &t.text.meta)
                            .child(not_known.clone()),
                    )
                    .into_any_element(),
            );
        }

        if let Some(note) = &self.leave.note {
            return Some(
                ui::info_card()
                    .child(
                        ui::text(div().text_color(c.attention_text), &t.text.meta)
                            .child(note.clone()),
                    )
                    .into_any_element(),
            );
        }

        None
    }
}

fn mutate_leaves<R>(cx: &mut App, f: impl FnOnce(&mut UnansweredLeaves) -> R) -> R {
    if !cx.has_global::<UnansweredLeaves>() {
        cx.set_global(UnansweredLeaves::default());
    }
    cx.update_global::<UnansweredLeaves, _>(|leaves, _| f(leaves))
}

fn leave_result_matches(result: &LeaveResult, pending: &PendingLeaveRequest) -> bool {
    result.profile_id == pending.profile_id
        && result.machine_id == pending.machine_id
        && result.membership_generation == pending.expected_membership_generation
}

/// Settle or mark uncertain a Leave POST in app globals independently of view
/// lifetime, guarded by matching `operation_id`, notifying global observers.
///
/// When `view_alive` is `false` on a matching definitive success or partial
/// stop, the pending entry is retained as no longer `in_flight` so a reopened
/// `Section` reconciles via `GET /api/machine/leaves/{operation_id}` and
/// retires the departed generation.
pub(super) fn apply_leave_global_settlement(
    cx: &mut App,
    pending: &PendingLeaveRequest,
    outcome: &Result<LeaveResult, ActionError>,
    view_alive: bool,
) {
    mutate_leaves(cx, |leaves| {
        let Some(stored) = leaves.0.get_mut(&pending.profile_id) else {
            return;
        };
        if stored.operation_id != pending.operation_id {
            return;
        }
        match outcome {
            Ok(result) => {
                if view_alive
                    && leave_result_matches(result, pending)
                    && matches!(
                        result.outcome,
                        LeaveOutcome::LeftHomeAcknowledged
                            | LeaveOutcome::LeftHomePending
                            | LeaveOutcome::PartialStop
                    )
                {
                    leaves.0.remove(&pending.profile_id);
                } else {
                    stored.in_flight = false;
                }
            }
            Err(ActionError::Unknown) => {
                stored.in_flight = false;
            }
            Err(_) => {
                leaves.0.remove(&pending.profile_id);
            }
        }
    });
}

/// Settle or keep uncertain a Leave status lookup in app globals independently
/// of view lifetime, guarded by matching `operation_id`.
fn apply_leave_lookup_global_settlement(
    cx: &mut App,
    pending: &PendingLeaveRequest,
    lookup: &Result<LeaveLookup, ActionError>,
    view_alive: bool,
) {
    match lookup {
        Ok(LeaveLookup::Found(result)) => {
            apply_leave_global_settlement(cx, pending, &Ok(result.clone()), view_alive);
        }
        Ok(LeaveLookup::NotKnown) => {
            settle_pending_leave(cx, &pending.profile_id, &pending.operation_id);
        }
        Err(_) => {
            mutate_leaves(cx, |leaves| {
                if let Some(stored) = leaves.0.get_mut(&pending.profile_id)
                    && stored.operation_id == pending.operation_id
                {
                    stored.in_flight = false;
                }
            });
        }
    }
}

pub(in crate::desktop::profile_management) fn settle_pending_leave(
    cx: &mut App,
    profile_id: &str,
    operation_id: &str,
) {
    mutate_leaves(cx, |leaves| {
        if leaves
            .0
            .get(profile_id)
            .is_some_and(|pending| pending.operation_id == operation_id)
        {
            leaves.0.remove(profile_id);
        }
    });
}
