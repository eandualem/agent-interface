//! Member Continue offline view on this machine's local `service.sock`,
//! independent of Home reachability (`GET` and `POST /api/profiles/{id}/offline`).
//!
//! - Serializes status refreshes and writes via a monotonic counter so a stale
//!   `GET` never overwrites a newer `POST` or `GET`.
//! - Fails closed on `GET` failures, `409 not_allowed`/`wrong_role`/`membership_changed`,
//!   or `Unknown` writes, preserving refusal text across refresh.
//! - Validates `machine_id`, role (`home`), and known generation against local
//!   identity and machine list; treats mismatched `POST` replies as uncertain.
//! - Retires Continue offline for a departed generation without disabling a rejoin.

use agent_interface_roster::profiles::machines::{ActionError, OfflineState, OfflineStatus};
use gpui::{Context, div, prelude::*, px};

use super::{Section, copy, home_move::request, ui};
use crate::desktop::design::{colors, tokens};

#[derive(Default)]
pub(super) struct OfflineFlow {
    /// Monotonic counter incremented on every `GET` and `POST` so stale
    /// completions are ignored.
    pub(super) sequence: u64,
    pub(super) loading: bool,
    pub(super) status: Option<OfflineStatus>,
    /// True after a write refusal (`not_allowed`, `wrong_role`, `membership_changed`)
    /// or uncertain outcome until a fresh `GET` succeeds; blocks stale actions.
    pub(super) stale: bool,
    /// `(machine_id, expected_membership_generation)` of an uncertain or
    /// mismatched Continue offline `POST`. Cleared when a valid member `GET`
    /// confirms that same membership; if a valid member `GET` confirms a
    /// different verified generation (rejoin), surfaces the previous unknown
    /// outcome as a note while allowing the new rejoin to operate normally.
    pub(super) uncertain_membership: Option<(String, String)>,
    pub(super) busy: bool,
    pub(super) note: Option<String>,
}

impl OfflineFlow {
    pub(super) fn saving(&self) -> bool {
        self.busy
    }

    /// Authoritative local reachability of Home when fresh from `service.sock`.
    pub(super) fn home_reachable(&self) -> Option<bool> {
        if self.stale {
            return None;
        }
        let status = self.status.as_ref()?;
        match status.state {
            OfflineState::Connected => Some(true),
            OfflineState::Disconnected | OfflineState::ContinuingOffline => Some(false),
            OfflineState::Other(_) => None,
        }
    }
}

impl Section {
    /// Validate an `OfflineStatus` reply against known local identity, role,
    /// and membership generation.
    pub(super) fn offline_matches_local(&self, status: &OfflineStatus) -> bool {
        if let Some(expected_id) = self.local_machine_id()
            && status.machine_id != expected_id
        {
            return false;
        }
        if let Some(local) = self.local_machine_record() {
            if let (Some(known_home), Some(reported_home)) = (local.machine.home, status.home)
                && known_home != reported_home
            {
                return false;
            }
            if let (Some(known_gen), Some(reported_gen)) = (
                local.membership_generation.as_deref(),
                status.membership_generation.as_deref(),
            ) && known_gen != reported_gen
            {
                return false;
            }
        }
        true
    }

    /// Whether the status known is of another home than the one listed now, or was
    /// held against the list that showed `before` as the home. Without such a list
    /// only what the status itself says can tell.
    pub(super) fn offline_is_of_before(&self, before: Option<&str>) -> bool {
        let Some(home) = self.listed_home() else {
            return false;
        };
        match (before, &self.offline.status) {
            (Some(before), _) => before != home,
            (None, Some(status)) => {
                !self.offline_matches_local(status)
                    || status
                        .home_machine_id
                        .as_deref()
                        .is_some_and(|id| id != home)
            }
            (None, None) => false,
        }
    }

    /// Read `GET /api/profiles/{id}/offline` directly on `service.sock`,
    /// independent of Home's machine list.
    pub(super) fn read_offline(&mut self, cx: &mut Context<Self>) {
        self.refresh_offline(false, cx);
    }

    fn refresh_offline(&mut self, preserve_note: bool, cx: &mut Context<Self>) {
        let Some(service) = self.service.clone() else {
            return;
        };
        if self.offline.busy {
            return;
        }
        self.offline.sequence = self.offline.sequence.wrapping_add(1);
        let seq = self.offline.sequence;
        self.offline.loading = true;
        let profile_id = self.profile_id.clone();
        cx.notify();
        let work = cx
            .background_executor()
            .spawn(async move { service.offline_status(&profile_id) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |section, cx| {
                if section.offline.sequence != seq {
                    return;
                }
                section.offline.loading = false;
                match result {
                    Ok(status) => {
                        if let Some((uncertain_machine, uncertain_gen)) =
                            section.offline.uncertain_membership.clone()
                        {
                            if status.home != Some(false)
                                || status.machine_id != uncertain_machine
                                || !section.offline_matches_local(&status)
                            {
                                section.offline.status = None;
                                section.offline.stale = true;
                                section.offline.note = Some(
                                    "Whether Continue offline took effect is still unknown (offline status didn\u{2019}t match this machine\u{2019}s current membership)."
                                        .into(),
                                );
                            } else {
                                let reported_gen = status
                                    .membership_generation
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|g| !g.is_empty());
                                match reported_gen {
                                    Some(gen_id) if gen_id == uncertain_gen => {
                                        section
                                            .leave
                                            .clear_departed_if_rejoined(&status.machine_id, gen_id);
                                        section.offline.status = Some(status);
                                        section.offline.stale = false;
                                        section.offline.uncertain_membership = None;
                                        if !preserve_note {
                                            section.offline.note = None;
                                        }
                                    }
                                    Some(new_gen) => {
                                        section
                                            .leave
                                            .clear_departed_if_rejoined(&status.machine_id, new_gen);
                                        section.offline.status = Some(status);
                                        section.offline.stale = false;
                                        section.offline.uncertain_membership = None;
                                        section.offline.note = Some(
                                            "Whether Continue offline took effect for the previous membership is unknown; showing this machine\u{2019}s rejoined membership."
                                                .into(),
                                        );
                                    }
                                    None => {
                                        section.offline.status = None;
                                        section.offline.stale = true;
                                        section.offline.note = Some(
                                            "Whether Continue offline took effect is still unknown (current membership generation wasn\u{2019}t reported)."
                                                .into(),
                                        );
                                    }
                                }
                            }
                        } else if !section.offline_matches_local(&status) {
                            section.offline.status = None;
                            section.offline.stale = true;
                            if !preserve_note {
                                section.offline.note = Some(
                                    "Offline status didn\u{2019}t match this machine\u{2019}s current membership. Refresh and try again."
                                        .into(),
                                );
                            }
                        } else {
                            if let Some(generation) = status.membership_generation.as_deref() {
                                section
                                    .leave
                                    .clear_departed_if_rejoined(&status.machine_id, generation);
                            }
                            section.offline.status = Some(status);
                            section.offline.stale = false;
                            if !preserve_note {
                                section.offline.note = None;
                            }
                        }
                    }
                    Err(
                        error @ (ActionError::Refused { status: 404, .. }
                        | ActionError::WrongRole(_)),
                    ) => {
                        section.offline.status = None;
                        if section.offline.uncertain_membership.is_some() {
                            section.offline.stale = true;
                            section.offline.note = Some(format!(
                                "Whether Continue offline took effect is still unknown ({}).",
                                copy::check_error(&error, "checking offline status")
                            ));
                        } else {
                            section.offline.stale = false;
                            if !preserve_note {
                                section.offline.note = None;
                            }
                        }
                    }
                    Err(error) => {
                        // Fail closed: clear stale status so Continue/Replace cannot use it.
                        section.offline.status = None;
                        section.offline.stale = true;
                        if section.offline.uncertain_membership.is_some() {
                            section.offline.note = Some(format!(
                                "Whether Continue offline took effect is still unknown ({}).",
                                copy::check_error(&error, "checking offline status")
                            ));
                        } else if !preserve_note {
                            section.offline.note =
                                Some(copy::check_error(&error, "checking offline status"));
                        }
                    }
                }
                section.take_undelivered_replace(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Execute `POST /api/profiles/{id}/offline` with `expected_membership_generation`
    /// and a fresh UUIDv7 request ID. Only runs when fresh status allows it and
    /// the generation has not already departed.
    pub(super) fn confirm_continue_offline(&mut self, cx: &mut Context<Self>) {
        if self.offline.busy || self.offline.stale {
            return;
        }
        let (Some(service), Some(status)) = (self.service.clone(), self.offline.status.clone())
        else {
            return;
        };
        if status.home != Some(false)
            || !status.can_continue_offline()
            || !self.offline_matches_local(&status)
        {
            return;
        }
        let Some(generation) = status
            .membership_generation
            .as_deref()
            .filter(|g| !g.trim().is_empty())
            .map(str::to_owned)
        else {
            self.offline.note = Some(
                "Couldn\u{2019}t verify this machine\u{2019}s current membership generation. Refresh and try again."
                    .into(),
            );
            cx.notify();
            return;
        };
        if self
            .leave
            .is_departed_or_unverified(&status.machine_id, Some(&generation))
        {
            return;
        }
        let request_id = uuid::Uuid::now_v7().simple().to_string();
        let profile_id = self.profile_id.clone();
        let expected_machine_id = status.machine_id.clone();
        self.offline.sequence = self.offline.sequence.wrapping_add(1);
        let seq = self.offline.sequence;
        self.offline.busy = true;
        self.offline.loading = false;
        self.offline.note = None;
        cx.notify();
        let expected_gen = generation.clone();
        let work = request(cx.background_executor(), move || {
            service.continue_offline(&profile_id, &generation, &request_id)
        });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            let _ = this.update(cx, |section, cx| {
                if section.offline.sequence != seq {
                    return;
                }
                section.offline.busy = false;
                match outcome {
                    Ok(updated) => {
                        let valid_reply = updated.machine_id == expected_machine_id
                            && updated.home == Some(false)
                            && updated.membership_generation.as_deref()
                                == Some(expected_gen.as_str())
                            && section.offline_matches_local(&updated);
                        if !valid_reply {
                            section.offline.stale = true;
                            section.offline.uncertain_membership =
                                Some((expected_machine_id, expected_gen));
                            section.offline.note = Some(
                                "Whether Continue offline took effect is unknown (reply didn\u{2019}t match the expected membership)."
                                    .into(),
                            );
                            section.refresh_offline(false, cx);
                        } else {
                            section.offline.status = Some(updated);
                            section.offline.stale = false;
                            section.offline.uncertain_membership = None;
                            section.offline.note = None;
                        }
                    }
                    Err(
                        error @ (ActionError::MembershipChanged(_)
                        | ActionError::NotAllowed(_)
                        | ActionError::WrongRole(_)),
                    ) => {
                        section.offline.stale = true;
                        section.offline.uncertain_membership = None;
                        section.offline.note =
                            Some(copy::action_error(&error, "continuing offline"));
                        section.refresh_offline(true, cx);
                    }
                    Err(ActionError::Unknown) => {
                        section.offline.stale = true;
                        section.offline.uncertain_membership =
                            Some((expected_machine_id, expected_gen));
                        section.offline.note = Some(
                            "Whether Continue offline took effect is unknown.".into(),
                        );
                        section.refresh_offline(false, cx);
                    }
                    Err(error) => {
                        section.offline.note =
                            Some(copy::action_error(&error, "continuing offline"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether the machine list draws no Leave for this machine: not read yet,
    /// not readable, or without this machine in it.
    pub(super) fn leave_needs_card(&self) -> bool {
        self.connection.is_none() || self.local_machine_record().is_none()
    }

    pub(super) fn offline_card(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (t, c) = (tokens(), colors());
        let meta = |text: String| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
        let Some(status) = &self.offline.status else {
            return self.offline.note.as_ref().map(|note| {
                ui::text(div().text_color(c.attention_text), &t.text.meta)
                    .child(note.clone())
                    .into_any_element()
            });
        };
        // Only show on a confirmed member machine (`home == Some(false)`).
        // Missing `home` means unknown role and fails closed.
        if status.home != Some(false) {
            return None;
        }
        // Hide stale, mismatched, or departed Offline cards (including absent
        // generation after verified departure until rejoined); surface any note only.
        let departed = self
            .leave
            .is_departed_or_unverified(&status.machine_id, status.membership_generation.as_deref());
        if self.offline.stale || departed || !self.offline_matches_local(status) {
            return self.offline.note.as_ref().map(|note| {
                ui::text(div().text_color(c.attention_text), &t.text.meta)
                    .child(note.clone())
                    .into_any_element()
            });
        }
        let this_name = self.local_machine_display_name(&status.machine_id);
        let mut card = ui::info_card()
            .child(
                ui::text(div().text_color(c.text), &t.text.group_title)
                    .child(format!("Offline access on {this_name}")),
            )
            .child(meta(copy::offline_state_summary(status)))
            .child(meta(
                "Continue offline is different from leaving the profile: this machine stays a member and returns to connected automatically when Home is reachable."
                    .into(),
            ));

        if !self.offline.stale
            && !departed
            && status.can_continue_offline()
            && status
                .membership_generation
                .as_deref()
                .is_some_and(|g| !g.trim().is_empty())
        {
            card = card.child(
                div().flex().flex_wrap().gap(px(t.space.s8)).child(
                    ui::button_if(
                        !self.offline.busy,
                        "offline-continue",
                        "Continue offline",
                        ui::Button::Secondary,
                    )
                    .when(!self.offline.busy, |el| {
                        el.on_click(
                            cx.listener(|section, _, _, cx| section.confirm_continue_offline(cx)),
                        )
                    }),
                ),
            );
        } else if let Some(reason) = status
            .reason_message
            .as_deref()
            .filter(|msg| !msg.trim().is_empty())
        {
            card = card.child(meta(reason.to_owned()));
        }

        // Where no row offers it, a confirmed non-departed member still has
        // access to Leave on its own local socket.
        if self.leave_needs_card() && !departed && self.pending_leave(cx).is_none() {
            card = card.child(
                div().flex().flex_wrap().gap(px(t.space.s8)).child(
                    ui::button(
                        "offline-member-leave",
                        format!("Leave profile on {this_name}"),
                        ui::Button::Quiet,
                    )
                    .on_click(cx.listener(|section, _, _, cx| section.begin_leave(cx))),
                ),
            );
        }

        // Local agents reported by service.sock. Never match by name when
        // `registration_id` is None; `superseded == None` means unknown.
        if !status.agents.is_empty() {
            card = card.child(meta(format!("Local agents on {this_name}:")));
            for agent in &status.agents {
                let reg = match agent.registration_id.as_deref() {
                    Some(id) => format!("reg {id}"),
                    None => "registration ID unknown".into(),
                };
                let superseded = match agent.superseded {
                    Some(true) => match (
                        agent.replacement_machine_name.as_deref(),
                        agent.replacement_machine_id.as_deref(),
                    ) {
                        (Some(name), _) if !name.is_empty() => format!("superseded by {name}"),
                        (_, Some(id)) if !id.is_empty() => format!("superseded by {id}"),
                        _ => "superseded".into(),
                    },
                    Some(false) => "not superseded".into(),
                    None => "superseded status unknown".into(),
                };
                card = card.child(meta(format!(
                    "\u{2022} {} ({}, {}) — {}",
                    agent.name, agent.state, reg, superseded
                )));
                for kept in &agent.kept_work {
                    card = card.child(meta(format!(
                        "  Kept work ({}): {}",
                        kept.workspace, kept.path
                    )));
                }
            }
        }

        if let Some(note) = &self.offline.note {
            card = card.child(
                ui::text(div().text_color(c.attention_text), &t.text.meta).child(note.clone()),
            );
        }

        Some(card.into_any_element())
    }
}
