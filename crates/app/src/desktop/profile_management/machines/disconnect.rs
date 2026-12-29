//! Home-only Disconnect flow for member machines:
//! `POST /api/profile/machines/{id}/remove` with `expected_membership_generation`.
//!
//! Never retries across generations and never auto-resends after an uncertain
//! result; revalidates role and generation on confirmation before dispatch.

use agent_interface_roster::{
    MachineState,
    profiles::machines::{ActionError, MachineRemoved},
};
use gpui::{Context, div, prelude::*, px};

use super::{Section, copy, home_move::request, membership, ui};
use crate::desktop::design::{colors, tokens};

#[derive(Default)]
pub(super) struct DisconnectFlow {
    /// Machine currently open for Disconnect confirmation.
    pub(super) pending: Option<PendingDisconnect>,
    pub(super) busy: bool,
    /// Last completed Disconnect result.
    pub(super) result: Option<MachineRemoved>,
    /// Last refusal or unknown-outcome notice.
    pub(super) note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingDisconnect {
    pub(super) machine_id: String,
    pub(super) machine_name: String,
    pub(super) confirmation_title: String,
    pub(super) membership_generation: String,
    pub(super) state: MachineState,
}

impl DisconnectFlow {
    pub(super) fn saving(&self) -> bool {
        self.busy
    }
}

impl Section {
    /// Open Disconnect confirmation for a member row (Home only).
    /// Requires a verified `membership_generation` from the machine list.
    pub(super) fn begin_disconnect(&mut self, machine_id: String, cx: &mut Context<Self>) {
        if self.disconnect.busy {
            return;
        }
        let Some(entry) = self.machine_entry(&machine_id) else {
            return;
        };
        let Some(local) = self.local_machine_record() else {
            return;
        };
        if membership::machine_action(&local.machine, &entry.machine)
            != Some(membership::Action::Disconnect)
        {
            return;
        }
        let name = crate::desktop::agent_groups::machine_display_name(
            &entry.machine.name,
            &entry.machine.id,
        );
        let Some(generation) = entry.membership_generation.clone() else {
            self.disconnect.pending = None;
            self.disconnect.result = None;
            self.disconnect.note = Some(format!(
                "Couldn\u{2019}t verify {name}\u{2019}s current membership generation. Refresh the machine list and try again."
            ));
            cx.notify();
            return;
        };
        self.disconnect.pending = Some(PendingDisconnect {
            machine_id: entry.machine.id.clone(),
            machine_name: name,
            confirmation_title: membership::disconnect_confirmation(&entry.machine),
            membership_generation: generation,
            state: entry.machine.state,
        });
        self.disconnect.result = None;
        self.disconnect.note = None;
        cx.notify();
    }

    pub(super) fn cancel_disconnect(&mut self, cx: &mut Context<Self>) {
        if self.disconnect.busy {
            return;
        }
        self.disconnect.pending = None;
        cx.notify();
    }

    /// Execute Disconnect on Home with `expected_membership_generation` and a
    /// fresh UUIDv7 request ID. Revalidates role and generation against the
    /// current machine list before dispatch; never auto-resends on unknown
    /// outcomes and never retries across generations.
    pub(super) fn confirm_disconnect(&mut self, cx: &mut Context<Self>) {
        if self.disconnect.busy {
            return;
        }
        let (Some(connection), Some(pending)) =
            (self.connection.clone(), self.disconnect.pending.clone())
        else {
            return;
        };
        let still_valid = self
            .local_machine_record()
            .zip(self.machine_entry(&pending.machine_id))
            .is_some_and(|(local, target)| {
                membership::machine_action(&local.machine, &target.machine)
                    == Some(membership::Action::Disconnect)
                    && target.membership_generation.as_deref()
                        == Some(pending.membership_generation.as_str())
            });
        if !still_valid {
            self.disconnect.pending = None;
            self.disconnect.note = Some(
                "Membership changed before disconnecting could run. Review the refreshed list and confirm again."
                    .into(),
            );
            cx.notify();
            return;
        }
        let request_id = uuid::Uuid::now_v7().simple().to_string();
        self.disconnect.busy = true;
        self.disconnect.note = None;
        self.disconnect.result = None;
        cx.notify();
        let machine_id = pending.machine_id.clone();
        let generation = pending.membership_generation.clone();
        let work = request(cx.background_executor(), move || {
            connection.disconnect_machine(&machine_id, &generation, &request_id)
        });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            let _ = this.update(cx, |section, cx| {
                section.disconnect.busy = false;
                match outcome {
                    Ok(removed) => {
                        section.disconnect.pending = None;
                        section.disconnect.result = Some(removed);
                        section.disconnect.note = None;
                        section.reload(cx);
                    }
                    Err(ActionError::Unknown) => {
                        section.disconnect.pending = None;
                        section.disconnect.note = Some(format!(
                            "Disconnect result for {} is unknown. Refreshing the machine list; nothing was sent again automatically. Confirm again only if it is still listed.",
                            pending.machine_name
                        ));
                        section.reload(cx);
                    }
                    Err(ActionError::MembershipChanged(msg)) => {
                        section.disconnect.pending = None;
                        section.disconnect.note = Some(copy::action_error(
                            &ActionError::MembershipChanged(msg),
                            "disconnecting",
                        ));
                        section.reload(cx);
                    }
                    Err(error) => {
                        section.disconnect.pending = None;
                        section.disconnect.note =
                            Some(copy::action_error(&error, "disconnecting"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn disconnect_card(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (t, c) = (tokens(), colors());
        let meta = |text: String| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
        if let Some(pending) = &self.disconnect.pending {
            let reachability = match pending.state {
                MachineState::Online => format!(
                    "Home will try to notify {} to stop its agents, but stop confirmation is reported only if {} confirms it.",
                    pending.machine_name, pending.machine_name
                ),
                MachineState::Offline => format!(
                    "{} is currently offline, so its local agents cannot be confirmed stopped remotely.",
                    pending.machine_name
                ),
                MachineState::Unknown => format!(
                    "{}\u{2019}s reachability is currently unknown, so its local agents may not be confirmed stopped remotely.",
                    pending.machine_name
                ),
            };
            let mut card = ui::info_card()
                .child(
                    ui::text(div().text_color(c.text), &t.text.group_title)
                        .child(pending.confirmation_title.clone()),
                )
                .child(meta(format!(
                    "Home will immediately revoke {}\u{2019}s trust and grants and cancel pending Home launch requests for it.",
                    pending.machine_name
                )))
                .child(meta(reachability))
                .child(meta(format!(
                    "User files on {} always stay on disk. Unsent changes on {} may not have reached Home.",
                    pending.machine_name, pending.machine_name
                )))
                .children(
                    self.copies_before_disconnect(&pending.machine_id, cx)
                        .into_iter()
                        .map(|text| {
                            ui::text(div().text_color(c.text), &t.text.meta).child(text)
                        }),
                );
            card = card.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(t.space.s8))
                    .child(
                        ui::button_if(
                            !self.disconnect.busy,
                            "disconnect-confirm",
                            pending.confirmation_title.clone(),
                            ui::Button::Secondary,
                        )
                        .when(!self.disconnect.busy, |el| {
                            el.on_click(
                                cx.listener(|section, _, _, cx| section.confirm_disconnect(cx)),
                            )
                        }),
                    )
                    .child(
                        ui::button_if(
                            !self.disconnect.busy,
                            "disconnect-cancel",
                            "Cancel",
                            ui::Button::Quiet,
                        )
                        .when(!self.disconnect.busy, |el| {
                            el.on_click(
                                cx.listener(|section, _, _, cx| section.cancel_disconnect(cx)),
                            )
                        }),
                    ),
            );
            return Some(card.into_any_element());
        }
        if let Some(removed) = &self.disconnect.result {
            let mut card = ui::info_card();
            for line in copy::disconnect_result_lines(removed) {
                let is_unconfirmed =
                    !removed.remote_stop_confirmed && line.contains("was not confirmed");
                card = card.child(
                    ui::text(
                        div().text_color(if is_unconfirmed {
                            c.attention_text
                        } else {
                            c.muted
                        }),
                        &t.text.meta,
                    )
                    .child(line),
                );
            }
            card = card.child(
                ui::text_action("disconnect-result-dismiss", "Dismiss").on_click(cx.listener(
                    |section, _, _, cx| {
                        section.disconnect.result = None;
                        cx.notify();
                    },
                )),
            );
            return Some(card.into_any_element());
        }
        if let Some(note) = &self.disconnect.note {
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
