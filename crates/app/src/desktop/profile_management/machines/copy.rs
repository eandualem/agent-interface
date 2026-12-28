//! Pure wording, error classification, and summary formatters for Machines UI
//! actions: Disconnect, Leave, Continue offline, Replace, and read-only
//! profile upgrade progress.

use agent_interface_roster::profiles::{
    Error as ProfileError,
    home_move::{CopyKind, HomeCopy},
    machines::{
        ActionError, LeaveOutcome, LeaveResult, LeaveSync, MachineRemoved, OfflineState,
        OfflineStatus, ReplaceReply, UpgradePhase, UpgradeState,
    },
};

use crate::desktop::views::byte_size;

pub(super) const LOCAL_UPGRADE_COMMAND: &str = "agent-interface upgrade --machine";
pub(super) const LOCAL_UPGRADE_STATUS_COMMAND: &str = "agent-interface upgrade --machine --status";

/// Plain-language message for every refusal or failure across machine actions.
pub(in crate::desktop::profile_management) fn action_error(
    error: &ActionError,
    action: &str,
) -> String {
    match error {
        ActionError::MembershipChanged(msg) => non_empty_or(
            msg,
            "Membership changed before this action could run. Refresh and confirm again.",
        ),
        ActionError::WrongRole(msg) => non_empty_or(
            msg,
            "This action isn\u{2019}t valid for this machine\u{2019}s role in the profile.",
        ),
        ActionError::RequestConflict(msg) => non_empty_or(
            msg,
            "This request conflicted with an earlier one. Refresh and check again.",
        ),
        ActionError::NotAllowed(msg) => non_empty_or(
            msg,
            "This action isn\u{2019}t allowed in the machine\u{2019}s current state.",
        ),
        ActionError::AffectedAgentsChanged(msg) => non_empty_or(
            msg,
            "Affected agents or session evidence changed since the check. Review the updated list and confirm again.",
        ),
        ActionError::OverlapAcknowledgementRequired(msg) => non_empty_or(
            msg,
            "Confirm that you accept possible overlap with an unconfirmed old session before replacing.",
        ),
        ActionError::DestinationDirRequired(msg) => {
            non_empty_or(msg, "Choose a destination folder and run the check again.")
        }
        ActionError::HomeUnreachable(msg) => non_empty_or(
            msg,
            "The profile\u{2019}s home couldn\u{2019}t be reached; nothing was changed.",
        ),
        ActionError::Forbidden(msg) => non_empty_or(
            msg,
            "Agent Interface Core refused this request. Run from an operator window outside an agent terminal.",
        ),
        ActionError::Refused {
            status, message, ..
        } => {
            if !message.trim().is_empty() {
                message.clone()
            } else {
                format!("Agent Interface Core refused {action} (status {status}).")
            }
        }
        ActionError::Binding(ProfileError::BindingRequired | ProfileError::BindingMismatch) => {
            super::super::secrets::CHANGED.into()
        }
        ActionError::Binding(error) => error.home_refusal().map_or_else(
            || format!("The profile connection changed before {action} could run."),
            str::to_owned,
        ),
        ActionError::Invalid => {
            format!("Agent Interface Core returned an unreadable reply for {action}.")
        }
        ActionError::Unavailable => {
            "Agent Interface Core couldn\u{2019}t be reached on this machine.".into()
        }
        ActionError::Unknown => {
            format!("The outcome of {action} is unknown. Do not assume it failed or succeeded.")
        }
    }
}

/// As [`action_error`], for something only read or checked.
pub(in crate::desktop::profile_management) fn check_error(
    error: &ActionError,
    action: &str,
) -> String {
    if let ActionError::Binding(away) = error
        && let Some(unread) = away.home_unread()
    {
        return unread.into();
    }
    action_error(error, action)
}

/// Of a copy set aside: the move that made it failed.
pub(super) const ONLY_COPY: &str = "It may be the only copy of the profile\u{2019}s records.";

/// The end of the ID of the move that left `copy`, where its machine holds another of
/// its kind among `held`: these IDs begin with a time that can be equal. None for one
/// that is alone.
pub(super) fn move_ending<'a>(copy: &'a HomeCopy, held: &[HomeCopy]) -> Option<&'a str> {
    let id = &copy.move_id;
    let twin = |other: &HomeCopy| other.kind == copy.kind && other.move_id != *id;
    let start = id.char_indices().rev().nth(5).map_or(0, |(at, _)| at);
    held.iter().any(twin).then(|| &id[start..])
}

/// What tells `copy` from another of its kind among those `held`, to follow its name.
pub(super) fn told_apart(copy: &HomeCopy, held: &[HomeCopy]) -> String {
    move_ending(copy, held).map_or_else(String::new, |ending| format!(" (move {ending})"))
}

/// What a copy that a move left on `machine`, which holds the copies `held`, goes by
/// in a sentence.
pub(super) fn copy_called(copy: &HomeCopy, machine: &str, held: &[HomeCopy]) -> String {
    let called = match copy.kind {
        CopyKind::SetAside => format!("the finished copy that an ended move left on {machine}"),
        CopyKind::BeforeMove => format!("what {machine} kept when the home moved"),
        CopyKind::Other(_) => format!("a copy that a move of the home left on {machine}"),
    };
    called + &told_apart(copy, held)
}

/// What leaving the profile on `machine`, which holds the copies `held`, deletes
/// beside the profile.
pub(super) fn leaving_deletes(copy: &HomeCopy, machine: &str, held: &[HomeCopy]) -> String {
    let only = match copy.kind {
        CopyKind::SetAside => format!(" {ONLY_COPY}"),
        _ => String::new(),
    };
    format!(
        "Leaving also deletes {}, {}.{only} This can\u{2019}t be undone.",
        copy_called(copy, machine, held),
        byte_size(copy.bytes)
    )
}

fn non_empty_or(text: &str, fallback: &str) -> String {
    if text.trim().is_empty() {
        fallback.to_owned()
    } else {
        text.to_owned()
    }
}

/// Human-readable label for a [`LeaveOutcome`].
pub(in crate::desktop::profile_management) fn leave_outcome_label(
    outcome: &LeaveOutcome,
) -> String {
    match outcome {
        LeaveOutcome::LeftHomeAcknowledged => "Left profile — acknowledged by Home".into(),
        LeaveOutcome::LeftHomePending => "Left profile — Home not told yet".into(),
        LeaveOutcome::PartialStop => "Partly stopped — still in profile".into(),
        LeaveOutcome::Unknown => "Outcome unknown".into(),
        LeaveOutcome::Other(raw) => format!("Outcome uncertain ({raw})"),
    }
}

/// Human-readable label for a [`LeaveSync`]. Never claims unsent changes reached Home.
pub(in crate::desktop::profile_management) fn leave_sync_label(sync: &LeaveSync) -> String {
    match sync {
        LeaveSync::Synced => "Sync: synced with Home before leaving.".into(),
        LeaveSync::Pending => {
            "Sync: pending — unsent changes have not been confirmed at Home.".into()
        }
        LeaveSync::Unavailable => {
            "Sync: unavailable — Home was not reached, so unsent changes did not reach Home.".into()
        }
        LeaveSync::Unknown => "Sync: unknown — do not assume unsent changes reached Home.".into(),
        LeaveSync::Other(raw) => format!("Sync: {raw}."),
    }
}

/// Full summary lines for a [`LeaveResult`].
/// When `outcome` is `Unknown` or `Other`, an empty `remaining_agents` proves
/// nothing and is never described as "all agents stopped".
pub(super) fn leave_result_lines(result: &LeaveResult, machine_name: &str) -> Vec<String> {
    let mut lines = Vec::new();
    match &result.outcome {
        LeaveOutcome::LeftHomeAcknowledged => {
            lines.push(format!(
                "{machine_name} left this profile, and Home acknowledged it."
            ));
        }
        LeaveOutcome::LeftHomePending => {
            lines.push(format!(
                "{machine_name} left this profile locally, but Home has not been told yet."
            ));
        }
        LeaveOutcome::PartialStop => {
            lines.push(format!(
                "{machine_name} only partly stopped its agents and is still in this profile."
            ));
            if !result.remaining_agents.is_empty() {
                lines.push(format!(
                    "Still running: {}.",
                    result.remaining_agents.join(", ")
                ));
            }
            lines.push("Run a fresh check before trying to leave again.".into());
        }
        LeaveOutcome::Unknown => {
            lines.push(format!(
                "Whether {machine_name} finished leaving this profile is unknown."
            ));
            lines.push(
                "Checking status until resolved; do not assume local agents stopped or unsent changes reached Home."
                    .into(),
            );
        }
        LeaveOutcome::Other(raw) => {
            lines.push(format!(
                "{machine_name} reported an unrecognized leave state ({raw}); treating outcome as uncertain."
            ));
            lines.push(
                "Checking status until resolved; do not assume local agents stopped or unsent changes reached Home."
                    .into(),
            );
        }
    }
    lines.push(leave_sync_label(&result.sync));
    lines.push("Your files on disk always stay.".into());
    lines
}

/// Full summary lines for a Home Disconnect result (`MachineRemoved`).
pub(super) fn disconnect_result_lines(removed: &MachineRemoved) -> Vec<String> {
    let name = crate::desktop::agent_groups::machine_display_name(&removed.name, &removed.id);
    let mut lines = vec![format!("Disconnected {name} from this profile.")];
    if removed.remote_stop_confirmed {
        lines.push(format!("Remote stop on {name} was confirmed."));
    } else {
        lines.push(format!(
            "Remote stop on {name} was not confirmed; local agents there may still be running."
        ));
    }
    lines.push(if removed.told {
        format!("Home notified {name}.")
    } else {
        format!("Home could not notify {name} right now.")
    });
    lines.push(format!(
        "Trust revoked: {} · Grants revoked: {}.",
        yes_no(removed.trust_revoked),
        yes_no(removed.grants_revoked),
    ));
    lines.push(match removed.launches_ended {
        0 => "Cancelled 0 pending Home launch requests.".into(),
        1 => "Cancelled 1 pending Home launch request (counts Home launch requests only).".into(),
        n => format!(
            "Cancelled {n} pending Home launch requests (counts Home launch requests only)."
        ),
    });
    for workspace in &removed.workspaces {
        if workspace.agents.is_empty() {
            lines.push(format!("Affected workspace: {}.", workspace.id));
        } else {
            lines.push(format!(
                "Affected workspace {} — agents: {}.",
                workspace.id,
                workspace.agents.join(", ")
            ));
        }
    }
    lines.push(format!(
        "User files on {name} stay on disk. Never assume unsent changes from {name} reached Home."
    ));
    lines
}

/// Plain-language start status for a completed Replace reply.
/// When `started` is true, keeps confirmed wording. When `started` is false,
/// shows Core's `start_error` sentence verbatim if present, otherwise notes
/// that Core couldn't confirm whether the agent started (with no start action).
pub(super) fn replace_completed_start_line(completed: &ReplaceReply, to_name: &str) -> String {
    if completed.started {
        format!(
            "{} started on {to_name}. Other affected agents moved and stayed stopped.",
            completed.agent
        )
    } else if let Some(error) = completed
        .start_error
        .as_deref()
        .filter(|text| !text.trim().is_empty())
    {
        error.to_owned()
    } else {
        format!(
            "Core couldn\u{2019}t confirm whether {} started on {to_name}. Check its status before starting it again.",
            completed.agent
        )
    }
}

/// Plain-language status line for [`OfflineStatus`].
pub(super) fn offline_state_summary(status: &OfflineStatus) -> String {
    let home = status
        .home_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or("Home");
    match &status.state {
        OfflineState::Connected => format!("Connected to {home}."),
        OfflineState::Disconnected => match status.remaining_seconds {
            Some(secs) => format!("Disconnected from {home} ({secs}s grace remaining)."),
            None => format!("Disconnected from {home}."),
        },
        OfflineState::ContinuingOffline => match status.since.as_deref() {
            Some(since) => format!(
                "Continuing offline since {}. Returns to connected automatically when {home} is reachable.",
                super::clock(since)
            ),
            None => format!(
                "Continuing offline. Returns to connected automatically when {home} is reachable."
            ),
        },
        OfflineState::Other(raw) => format!("Offline state: {raw}."),
    }
}

/// Plain-language status line for one machine's [`UpgradeState`].
/// Shows `reason` as plain text and NEVER branches on its wording.
pub(super) fn upgrade_state_summary(state: &UpgradeState, new_attempt: bool) -> String {
    let phase = match &state.phase {
        UpgradePhase::Pending => "Pending (includes offline machines)",
        UpgradePhase::Holding => "In progress · Holding",
        UpgradePhase::Swapping => "In progress · Swapping",
        UpgradePhase::Verifying => "In progress · Verifying",
        UpgradePhase::Done => "Done",
        UpgradePhase::RolledBack => "Rolled back",
        UpgradePhase::Failed => "Failed",
        UpgradePhase::Other(raw) => raw.as_str(),
    };
    let attempt = if new_attempt { " (new attempt)" } else { "" };
    let mut line = format!(
        "Rollout {} → {}: {phase}{attempt}",
        state.from_version, state.to_version
    );
    if state.phase.is_final()
        && let Some(ended) = state.ended_at.as_deref().filter(|s| !s.is_empty())
    {
        line.push_str(&format!(" · ended {}", super::clock(ended)));
    }
    line
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}
