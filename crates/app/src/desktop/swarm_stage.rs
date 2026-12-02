//! Sidebar wording for the integration data in a roster poll.

use agent_interface_roster::{
    profiles::setup::one_line,
    swarm_integration::{Integration, MergeStep, Stage, StallCode},
};
use chrono::{DateTime, Utc};

pub(super) fn label(integration: &Integration, now: DateTime<Utc>) -> String {
    match integration.stage {
        Stage::Developing | Stage::Merging => {
            let mut label = if integration.stage == Stage::Developing {
                "Developing"
            } else {
                match integration.step {
                    Some(MergeStep::MergingDevelop) => "Merging · merging base branch",
                    Some(MergeStep::ResolvingConflict) => "Merging · resolving conflict",
                    Some(MergeStep::FinalTests) => "Merging · final tests",
                    None => "Merging",
                }
            }
            .to_owned();
            let limit = integration.limit_seconds.filter(|&seconds| seconds > 0);
            if let Some(since) = integration
                .since
                .as_deref()
                .and_then(|since| DateTime::parse_from_rfc3339(since).ok())
            {
                let elapsed = now
                    .signed_duration_since(since)
                    .to_std()
                    .unwrap_or_default();
                label.push_str(&format!(" · {}", elapsed_label(elapsed.as_secs())));
                if let Some(limit) = limit {
                    label.push_str(&format!(" / {}", duration(limit)));
                    let overdue = elapsed.saturating_sub(std::time::Duration::from_secs(limit));
                    if !overdue.is_zero() {
                        label.push_str(&format!(" · {} overdue", elapsed_label(overdue.as_secs())));
                    }
                }
            } else if let Some(limit) = limit {
                label.push_str(&format!(" · {} limit", duration(limit)));
            }
            label
        }
        Stage::Queued => match integration.queue_position.filter(|&position| position > 0) {
            Some(position) => format!("Ready to merge · #{position} in queue"),
            None => "Ready to merge".into(),
        },
        Stage::PrOpen => "PR open · awaiting verification".into(),
        Stage::Merged => "Merged".into(),
        Stage::Stalled => {
            let mut label = String::from("Stalled");
            if let Some(stall) = &integration.stall {
                if let Some(code) = stall.code {
                    label.push_str(match code {
                        StallCode::LockOverrun => " · merge lock overdue",
                        StallCode::Blocked => " · blocked",
                        StallCode::TestsFailed => " · tests failed",
                    });
                }
                let detail = one_line(&stall.detail);
                if !detail.is_empty() {
                    label.push_str(" · ");
                    label.push_str(&detail);
                }
            }
            label
        }
    }
}

fn elapsed_label(seconds: u64) -> String {
    if seconds < 60 {
        "<1m".to_owned()
    } else {
        duration(seconds / 60 * 60)
    }
}

fn duration(seconds: u64) -> String {
    if !seconds.is_multiple_of(60) {
        return format!("{seconds}s");
    }
    let minutes = seconds / 60;
    match (minutes / 60, minutes % 60) {
        (0, 0) => format!("{seconds}s"),
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn partial_stage_details_keep_the_known_wording() {
        let now = "2026-11-30T10:00:00Z".parse().unwrap();
        for (fields, expected) in [
            (
                json!({"stage":"merging", "step":"merging_develop"}),
                "Merging · merging base branch",
            ),
            (
                json!({"stage":"merging", "step":"resolving_conflict"}),
                "Merging · resolving conflict",
            ),
            (
                json!({"stage":"merging", "step":"new_step", "since":"invalid", "limit_seconds":90}),
                "Merging · 90s limit",
            ),
            (
                json!({"stage":"developing", "since":"2026-11-30T09:53:00Z", "limit_seconds":0}),
                "Developing · 7m",
            ),
            (json!({"stage":"merging", "limit_seconds":0}), "Merging"),
            (json!({"stage":"queued"}), "Ready to merge"),
            (
                json!({"stage":"stalled", "stall":{"code":"lock_overrun"}}),
                "Stalled · merge lock overdue",
            ),
            (
                json!({"stage":"stalled", "stall":{"code":"blocked"}}),
                "Stalled · blocked",
            ),
            (
                json!({"stage":"stalled", "stall":{"code":"new_reason", "detail":"Waiting on a peer."}}),
                "Stalled · Waiting on a peer.",
            ),
        ] {
            let stage = serde_json::from_str(&fields.to_string()).unwrap();
            assert_eq!(label(&stage, now), expected);
        }
    }
}
