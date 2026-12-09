//! Marks this app kept for a response by its number alone, before a
//! response was named by its number and the time it was published: what
//! was opened, pinned and archived.
//!
//! The number alone does not name a response: the service has begun its
//! numbering again within one profile. Such a mark is given to the response
//! of that number only while nothing shows the numbering began again. A
//! mark for a number past the newest response's shows that it did, and then
//! every such mark of that profile is dropped, once, and the log says so:
//! what they named is no longer served.

use std::{
    collections::{BTreeSet, HashSet},
    sync::{LazyLock, Mutex},
};

use agent_interface_roster::views::{ReportContent, ReportItem};

use super::{archive, pins, seen};

/// The numbers `set` keeps for `origin_key` by number alone.
pub(super) fn numbered(set: &BTreeSet<String>, origin_key: &str) -> Vec<u64> {
    let prefix = format!("{origin_key}|");
    set.range(prefix.clone()..)
        .map_while(|key| key.strip_prefix(&prefix))
        .filter_map(|number| number.parse().ok())
        .collect()
}

/// Give each key `set` keeps by number alone to the chain of that number
/// among `chains`, each with the time its first answer was published.
/// Whether any key changed.
pub(super) fn adopt(set: &mut BTreeSet<String>, origin_key: &str, chains: &[(&str, &str)]) -> bool {
    let mut changed = false;
    for (number, began) in chains {
        if set.remove(&format!("{origin_key}|{number}")) {
            set.insert(format!("{origin_key}|{number}@{began}"));
            changed = true;
        }
    }
    changed
}

/// Drop every key `set` keeps for `origin_key` by number alone. Whether
/// there was one.
pub(super) fn forget(set: &mut BTreeSet<String>, origin_key: &str) -> bool {
    let numbers = numbered(set, origin_key);
    for number in &numbers {
        set.remove(&format!("{origin_key}|{number}"));
    }
    !numbers.is_empty()
}

/// Whether a mark kept by number alone names a number the service has not
/// reached, `newest` being its newest response's: the numbering began
/// again since the mark was kept.
fn begun_again(numbered: &[u64], newest: u64) -> bool {
    numbered.iter().any(|number| *number > newest)
}

/// The profiles whose numbering a read of their newest responses, this
/// run, did not show to have begun again.
static CHECKED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// After a read of `origin_key`'s responses brought `items`: give the marks
/// kept by number alone to the responses they name, or drop them when the
/// numbering began again. `newest` when `items` begin with the newest
/// response of every agent, which alone can show that; an older page, or
/// one agent's, only names responses once such a read has.
pub(super) fn settle(origin_key: &str, newest: bool, items: &[ReportItem], cx: &mut gpui::App) {
    let numbered = [
        seen::numbered_responses(origin_key),
        pins::numbered_responses(origin_key),
        archive::numbered_responses(origin_key),
    ]
    .concat();
    if numbered.is_empty() {
        return;
    }
    {
        let mut checked = CHECKED.lock().unwrap_or_else(|poison| poison.into_inner());
        if newest {
            let last = items.iter().map(|item| item.id).max().unwrap_or(0);
            if begun_again(&numbered, last) {
                checked.remove(origin_key);
                drop(checked);
                seen::forget_numbered_responses(origin_key, cx);
                pins::forget_numbered_responses(origin_key, cx);
                archive::forget_numbered_responses(origin_key, cx);
                tracing::info!(
                    event = "response_marks_reset",
                    marks = numbered.len(),
                    newest = last,
                    "Dropped the marks kept for responses by number alone: the numbering began again"
                );
                return;
            }
            checked.insert(origin_key.to_owned());
        } else if !checked.contains(origin_key) {
            return;
        }
    }
    let answers: Vec<(u64, &str)> = items
        .iter()
        .filter(|item| matches!(item.content, ReportContent::Response { .. }))
        .map(|item| (item.id, item.created_at.as_str()))
        .collect();
    let numbers: Vec<String> = items.iter().map(|item| item.id.to_string()).collect();
    let chains: Vec<(&str, &str)> = items
        .iter()
        .zip(&numbers)
        .filter_map(|(item, number)| match &item.content {
            ReportContent::Response {
                began: Some(began), ..
            } => Some((
                item.conversation_id.as_deref().unwrap_or(number),
                began.as_str(),
            )),
            _ => None,
        })
        .collect();
    seen::adopt_responses(origin_key, &answers, cx);
    pins::adopt_responses(origin_key, &chains, cx);
    archive::adopt_responses(origin_key, &chains, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::views::archive::Kind;
    use agent_interface_roster::profiles::Identity;

    const CHAIN_BEGAN: &str = "2026-12-05T10:00:00Z";
    const CHAIN_KEY: &str = "10@2026-12-05T10:00:00Z";

    fn test_identity(label: &str) -> Identity {
        Identity {
            profile_id: format!("profile-{label}"),
            installation_id: format!("install-{label}"),
            lifecycle_id: format!("life-{label}"),
        }
    }

    #[gpui::test]
    fn response_marks_settle_drops_legacy_numbered_marks_when_numbering_restarts(
        cx: &mut gpui::TestAppContext,
    ) {
        let identity = test_identity("marks-restart");
        let origin_key = seen::origin_key(&identity);

        cx.update(|cx| {
            pins::toggle_response(&identity, "99", cx);
            archive::set(&identity, Kind::Response, "99", true, cx);
            assert!(pins::lookup(&origin_key, |p| p.response("99")));
            assert!(archive::lookup(&origin_key, |a| a.has(Kind::Response, "99")));

            let item = ReportItem {
                id: 12,
                author: "worker".into(),
                author_id: Some("b".repeat(32)),
                registered: true,
                created_at: "2026-12-05T12:00:00Z".into(),
                conversation_id: Some("12".into()),
                content: ReportContent::Response {
                    question: "Q".into(),
                    answer: "A".into(),
                    action: String::new(),
                    blocks: Vec::new(),
                    part_of: None,
                    superseded_by: None,
                    began: Some("2026-12-05T12:00:00Z".into()),
                },
            };
            settle(&origin_key, true, &[item], cx);

            assert!(!pins::lookup(&origin_key, |p| p.response("99")));
            assert!(!archive::lookup(&origin_key, |a| a.has(Kind::Response, "99")));
        });
    }

    #[gpui::test]
    fn response_marks_settle_adopts_legacy_numbered_marks_onto_named_chain(
        cx: &mut gpui::TestAppContext,
    ) {
        let identity = test_identity("marks-adopt");
        let origin_key = seen::origin_key(&identity);

        cx.update(|cx| {
            pins::toggle_response(&identity, "10", cx);
            archive::set(&identity, Kind::Response, "10", true, cx);

            let item = ReportItem {
                id: 11,
                author: "worker".into(),
                author_id: Some("b".repeat(32)),
                registered: true,
                created_at: "2026-12-05T11:00:00Z".into(),
                conversation_id: Some("10".into()),
                content: ReportContent::Response {
                    question: "Q".into(),
                    answer: "A".into(),
                    action: String::new(),
                    blocks: Vec::new(),
                    part_of: None,
                    superseded_by: None,
                    began: Some(CHAIN_BEGAN.into()),
                },
            };
            settle(&origin_key, true, &[item], cx);

            assert!(!pins::lookup(&origin_key, |p| p.response("10")));
            assert!(pins::lookup(&origin_key, |p| p.response(CHAIN_KEY)));
            assert!(!archive::lookup(&origin_key, |a| a.has(Kind::Response, "10")));
            assert!(archive::lookup(&origin_key, |a| a.has(Kind::Response, CHAIN_KEY)));
        });
    }
}
