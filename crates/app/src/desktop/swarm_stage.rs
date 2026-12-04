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

/// Earliest timestamp strictly after `now` at which [`label`] could produce
/// different text for the same `integration`, or `None` when the label does
/// not depend on the clock.
pub(super) fn next_change(integration: &Integration, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if !matches!(integration.stage, Stage::Developing | Stage::Merging) {
        return None;
    }
    let since = integration
        .since
        .as_deref()
        .and_then(|since| DateTime::parse_from_rfc3339(since).ok())?
        .with_timezone(&Utc);
    let limit = integration.limit_seconds.filter(|&seconds| seconds > 0);
    if now < since {
        return Some(since);
    }
    let elapsed = now
        .signed_duration_since(since)
        .to_std()
        .unwrap_or_default();
    let add_secs = |secs: u64| -> Option<DateTime<Utc>> {
        let secs = i64::try_from(secs).ok()?;
        let delta = chrono::Duration::try_seconds(secs)?;
        since.checked_add_signed(delta)
    };
    let next_elapsed_secs = (elapsed.as_secs() / 60)
        .saturating_add(1)
        .saturating_mul(60);
    let next_elapsed = add_secs(next_elapsed_secs);
    let next_overdue = limit.and_then(|limit| {
        let limit_dur = std::time::Duration::from_secs(limit);
        if elapsed <= limit_dur {
            add_secs(limit)?.checked_add_signed(chrono::Duration::nanoseconds(1))
        } else {
            let overdue_secs = elapsed.saturating_sub(limit_dur).as_secs();
            let next_overdue_secs =
                limit.saturating_add((overdue_secs / 60).saturating_add(1).saturating_mul(60));
            add_secs(next_overdue_secs)
        }
    });
    match (next_elapsed, next_overdue) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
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

    #[test]
    fn next_change_matches_elapsed_and_overdue_boundaries() {
        let integration: Integration = serde_json::from_value(json!({
            "stage": "developing",
            "since": "2026-11-30T08:00:00Z",
            "limit_seconds": 90
        }))
        .unwrap();
        let at = |s: &str| s.parse::<DateTime<Utc>>().unwrap();
        assert_eq!(
            next_change(&integration, at("2026-11-30T08:00:00Z")),
            Some(at("2026-11-30T08:01:00Z"))
        );
        let roll = next_change(&integration, at("2026-11-30T08:01:00Z")).unwrap();
        assert_eq!(
            label(&integration, at("2026-11-30T08:01:30Z")),
            "Developing · 1m / 90s"
        );
        assert!(roll > at("2026-11-30T08:01:30Z"));
        assert!(label(&integration, roll).contains("overdue"));
        let merged: Integration = serde_json::from_value(json!({"stage": "merged"})).unwrap();
        assert_eq!(next_change(&merged, at("2026-11-30T08:00:00Z")), None);

        // Huge limit_seconds (u64::MAX) must not panic in Chrono TimeDelta conversion,
        // while still scheduling the normal elapsed-minute wake.
        let huge_limit: Integration = serde_json::from_value(json!({
            "stage": "developing",
            "since": "2026-11-30T08:00:00Z",
            "limit_seconds": u64::MAX
        }))
        .unwrap();
        assert_eq!(
            next_change(&huge_limit, at("2026-11-30T08:00:15Z")),
            Some(at("2026-11-30T08:01:00Z"))
        );
    }
}
