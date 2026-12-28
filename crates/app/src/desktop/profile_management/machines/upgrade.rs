//! Read-only whole-profile upgrade progress (`GET /api/profile/upgrade`) and
//! copy-only local upgrade instructions for a single member machine.
//!
//! Starting a whole-profile rollout (`POST /api/profile/upgrade`) is explicitly
//! out of scope, and no machine ID is ever sent to `/api/profile/upgrade`.

use std::{collections::HashMap, time::Duration};

use agent_interface_roster::profiles::{
    Connection, Error as ProfileError,
    machines::{ProfileUpgradeMachine, ProfileUpgradePlan},
};
use gpui::{ClipboardItem, Context, div, prelude::*, px};

use super::{Section, copy, ui};
use crate::desktop::design::{colors, tokens};

/// How often to re-read `GET /api/profile/upgrade` while a rollout is in
/// progress or while reconnecting after Home restarts.
const UPGRADE_POLL: Duration = Duration::from_secs(3);

/// Read-only state of the latest whole-profile upgrade plan, kept apart from
/// each machine's last reported `Core` version.
#[derive(Default)]
pub(super) struct UpgradeProgress {
    /// Latest decoded plan, preserved across a lost connection as last reported.
    pub(super) plan: Option<ProfileUpgradePlan>,
    /// Previous `state.id` seen per full machine ID, so a changed `state.id` is
    /// recognized as a new attempt.
    seen_attempt: HashMap<String, String>,
    /// Machine IDs whose latest `state.id` changed from an earlier attempt.
    changed_attempt: HashMap<String, bool>,
    /// True when the last poll lost contact (for example, while Home restarts).
    /// Losing contact is NEVER treated as a failed upgrade.
    pub(super) connection_lost: bool,
    /// Note when the route is unsupported or unreadable (never conflated with failure).
    pub(super) unavailable: Option<String>,
    /// Which machine's local copy-only upgrade instructions card is open.
    pub(super) guide_for: Option<(String, String, Option<String>)>,
    /// Which local CLI command was copied last (`0` = upgrade, `1` = status).
    copied_command: Option<u8>,
    pub(super) polling: bool,
    _poll_task: Option<gpui::Task<()>>,
}

impl UpgradeProgress {
    /// Record a freshly read plan, tracking per-machine `state.id` changes.
    pub(super) fn apply(&mut self, plan: ProfileUpgradePlan) {
        self.connection_lost = false;
        self.unavailable = None;
        for row in &plan.machines {
            if let Some(state) = &row.state {
                let changed = self
                    .seen_attempt
                    .get(&row.machine)
                    .is_some_and(|prev| prev != &state.id);
                self.changed_attempt.insert(row.machine.clone(), changed);
                self.seen_attempt
                    .insert(row.machine.clone(), state.id.clone());
            } else {
                self.changed_attempt.remove(&row.machine);
            }
        }
        self.plan = Some(plan);
    }

    /// Record a lost connection during a rollout or check. Preserves the last
    /// known plan marked as last reported and NEVER marks any machine failed.
    pub(super) fn mark_connection_lost(&mut self) {
        self.connection_lost = true;
    }

    /// Whether any machine in the latest plan has an in-progress upgrade.
    pub(super) fn has_active_rollout(&self) -> bool {
        self.plan.as_ref().is_some_and(|plan| {
            plan.machines
                .iter()
                .any(|row| row.state.as_ref().is_some_and(|s| s.phase.is_in_progress()))
        })
    }

    /// Whether any machine in the latest plan has a non-null upgrade state.
    pub(super) fn has_any_state(&self) -> bool {
        self.plan
            .as_ref()
            .is_some_and(|plan| plan.machines.iter().any(|row| row.state.is_some()))
    }

    /// Look up one machine's row in the latest plan by full machine ID.
    pub(super) fn for_machine(&self, machine_id: &str) -> Option<&ProfileUpgradeMachine> {
        self.plan
            .as_ref()
            .and_then(|plan| plan.for_machine(machine_id))
    }

    /// Whether `machine_id`'s latest `state.id` changed from an earlier attempt.
    pub(super) fn is_new_attempt(&self, machine_id: &str) -> bool {
        self.changed_attempt
            .get(machine_id)
            .copied()
            .unwrap_or(false)
    }

    pub(super) fn open_guide(&mut self, id: String, name: String, version: Option<String>) {
        self.guide_for = Some((id, name, version));
        self.copied_command = None;
    }

    pub(super) fn close_guide(&mut self) {
        self.guide_for = None;
        self.copied_command = None;
    }
}

/// Read `GET /api/profile/upgrade`, re-verifying the connection (without
/// pinning an old Home instance ID) first when recovering from a lost contact.
pub(super) fn fetch_upgrade(
    connection: &Connection,
    reconnecting: bool,
) -> Result<ProfileUpgradePlan, ProfileError> {
    if reconnecting {
        connection.verify()?;
    }
    connection.profile_upgrade()
}

impl Section {
    /// Read `GET /api/profile/upgrade` on an I/O worker.
    pub(super) fn read_upgrade(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.connection.as_ref() else {
            return;
        };
        if self.upgrade.polling {
            return;
        }
        self.upgrade.polling = true;
        let reconnecting = self.upgrade.connection_lost;
        cx.notify();
        let connection = source.clone();
        let work = crate::desktop::profile_reads::owned(cx, source, move || {
            fetch_upgrade(&connection, reconnecting)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await.unwrap_or(Err(ProfileError::Unavailable));
            let _ = this.update(cx, |section, cx| {
                section.upgrade.polling = false;
                let was_lost = section.upgrade.connection_lost;
                match result {
                    Ok(plan) => {
                        section.upgrade.apply(plan);
                        if was_lost {
                            section.reload_machines_only(cx);
                        }
                    }
                    Err(ProfileError::Refused(404)) => {
                        section.upgrade.plan = None;
                        section.upgrade.connection_lost = false;
                        section.upgrade.unavailable = None;
                        section.upgrade._poll_task = None;
                    }
                    Err(ProfileError::Unavailable | ProfileError::Refused(500..=599)) => {
                        section.upgrade.mark_connection_lost();
                    }
                    Err(ProfileError::BindingRequired | ProfileError::BindingMismatch) => {
                        section.upgrade.plan = None;
                        section.upgrade.connection_lost = false;
                        section.upgrade.unavailable = Some(super::super::secrets::CHANGED.into());
                        section.upgrade._poll_task = None;
                    }
                    // The move of the home is told by itself.
                    Err(error) if error.home_is_away() => {}
                    Err(_) => {
                        section.upgrade.connection_lost = false;
                        section.upgrade.unavailable =
                            Some("Couldn\u{2019}t read upgrade progress.".into());
                    }
                }
                section.schedule_upgrade_poll(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Keep polling while a rollout is in progress or Home is restarting.
    fn schedule_upgrade_poll(&mut self, cx: &mut Context<Self>) {
        if !self.upgrade.has_active_rollout() && !self.upgrade.connection_lost {
            self.upgrade._poll_task = None;
            return;
        }
        self.upgrade._poll_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(UPGRADE_POLL).await;
            let _ = this.update(cx, |section, cx| section.read_upgrade(cx));
        }));
    }

    /// Inline upgrade progress lines for one machine row, keeping plan state
    /// strictly apart from the machine's last reported `Core` version.
    pub(super) fn machine_upgrade_lines(&self, machine_id: &str) -> Vec<(String, bool)> {
        let Some(row) = self.upgrade.for_machine(machine_id) else {
            return Vec::new();
        };
        let Some(state) = &row.state else {
            if self.upgrade.has_any_state() {
                return vec![("Latest rollout: no upgrade for this machine.".into(), false)];
            }
            return Vec::new();
        };
        let new_attempt = self.upgrade.is_new_attempt(machine_id);
        let mut lines = Vec::new();
        let mut summary = copy::upgrade_state_summary(state, new_attempt);
        if self.upgrade.connection_lost {
            summary.push_str(" (last reported)");
        }
        let is_attention = matches!(
            state.phase,
            agent_interface_roster::profiles::machines::UpgradePhase::Failed
                | agent_interface_roster::profiles::machines::UpgradePhase::RolledBack
        );
        lines.push((summary, is_attention));
        if let Some(reason) = state.reason.as_deref().filter(|r| !r.trim().is_empty()) {
            // Show Core's reason as plain text; never branch on its wording.
            lines.push((reason.to_owned(), is_attention));
        }
        if let Some(reported) = row.version.as_deref().filter(|v| !v.is_empty()) {
            lines.push((format!("Last reported on plan: Core {reported}"), false));
        }
        lines
    }

    /// Banner shown when contact with Home is lost while watching a rollout.
    pub(super) fn upgrade_banner(&self) -> Option<gpui::AnyElement> {
        let (t, c) = (tokens(), colors());
        if self.upgrade.connection_lost {
            return Some(
                ui::info_card()
                    .child(
                        ui::text(div().text_color(c.attention_text), &t.text.meta)
                            .child("Connection lost. Checking again"),
                    )
                    .child(
                        ui::text(div().text_color(c.muted), &t.text.meta).child(
                            "Home restarts during a rollout. Last reported upgrade states stay shown below; losing contact does not mean the upgrade failed.",
                        ),
                    )
                    .into_any_element(),
            );
        }
        if let Some(why) = &self.upgrade.unavailable {
            return Some(
                ui::text(div().text_color(c.attention_text), &t.text.meta)
                    .child(why.clone())
                    .into_any_element(),
            );
        }
        None
    }

    /// Display-only last reported upgrade plan rows shown when Home's machine
    /// list is temporarily unavailable (for example, while Home restarts).
    pub(super) fn upgrade_fallback_card(&self) -> Option<gpui::AnyElement> {
        let plan = self.upgrade.plan.as_ref()?;
        if !self.upgrade.has_any_state() {
            return None;
        }
        let (t, c) = (tokens(), colors());
        let mut card = ui::info_card().child(
            ui::text(div().text_color(c.text), &t.text.group_title)
                .child("Last reported rollout progress (display only)"),
        );
        for row in &plan.machines {
            let name = crate::desktop::agent_groups::machine_display_name(&row.name, &row.machine);
            card = card.child(ui::text(div().text_color(c.text), &t.text.meta).child(name));
            for (line, attention) in self.machine_upgrade_lines(&row.machine) {
                card = card.child(
                    ui::text(
                        div().text_color(if attention { c.attention_text } else { c.muted }),
                        &t.text.meta,
                    )
                    .child(line),
                );
            }
        }
        Some(card.into_any_element())
    }

    /// Copy-only local upgrade instructions for a single member machine.
    /// Explicitly has NO button to trigger an upgrade.
    pub(super) fn upgrade_guide_card(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (_, name, version) = self.upgrade.guide_for.as_ref()?;
        let (t, c) = (tokens(), colors());
        let version_line = match version.as_deref().filter(|v| !v.is_empty()) {
            Some(v) => format!("Last reported version on {name}: Core {v}."),
            None => format!("Last reported version on {name}: not reported."),
        };
        let copied = self.upgrade.copied_command;
        Some(
            ui::info_card()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(t.space.s8))
                        .child(
                            ui::text(div().text_color(c.text), &t.text.group_title)
                                .child(format!("Upgrade {name} on that machine")),
                        )
                        .child(
                            ui::text_action("upgrade-guide-close", "Close").on_click(cx.listener(
                                |section, _, _, cx| {
                                    section.upgrade.close_guide();
                                    cx.notify();
                                },
                            )),
                        ),
                )
                .child(ui::text(div().text_color(c.muted), &t.text.meta).child(version_line))
                .child(ui::text(div().text_color(c.muted), &t.text.meta).child(format!(
                    "Single member machines can\u{2019}t be upgraded from Home. Copy and run these commands on {name}:"
                )))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(div().flex_1().min_w_0().child(ui::mono(copy::LOCAL_UPGRADE_COMMAND)))
                        .child(
                            ui::button(
                                "copy-local-upgrade-cmd",
                                if copied == Some(0) { "Copied" } else { "Copy" },
                                ui::Button::Secondary,
                            )
                            .on_click(cx.listener(|section, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy::LOCAL_UPGRADE_COMMAND.into(),
                                ));
                                section.upgrade.copied_command = Some(0);
                                cx.notify();
                            })),
                        ),
                )
                .child(ui::text(div().text_color(c.muted), &t.text.meta).child("Check the result on that machine with:"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(ui::mono(copy::LOCAL_UPGRADE_STATUS_COMMAND)),
                        )
                        .child(
                            ui::button(
                                "copy-local-upgrade-status-cmd",
                                if copied == Some(1) { "Copied" } else { "Copy" },
                                ui::Button::Secondary,
                            )
                            .on_click(cx.listener(|section, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    copy::LOCAL_UPGRADE_STATUS_COMMAND.into(),
                                ));
                                section.upgrade.copied_command = Some(1);
                                cx.notify();
                            })),
                        ),
                )
                .into_any_element(),
        )
    }
}
