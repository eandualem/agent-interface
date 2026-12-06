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

    #[test]
    fn a_key_kept_by_number_alone_goes_to_its_chain_or_is_dropped() {
        let (a, b) = ("bound:[\"a\"]", "bound:[\"b\"]");
        let mut set: BTreeSet<String> = [
            format!("{a}|3"),
            format!("{a}|12"),
            format!("{a}|9@2026-12-01T10:00:00Z"),
            format!("{a}|sheet-1"),
            format!("{b}|3"),
        ]
        .into();
        assert_eq!(numbered(&set, a), [12, 3]);
        assert_eq!(numbered(&set, b), [3]);
        // The chain of that number takes the key; a number with no chain
        // here keeps its key as it was.
        assert!(adopt(
            &mut set,
            a,
            &[("3", "2026-11-20T10:00:00Z"), ("5", "2026-11-21T10:00:00Z")]
        ));
        assert!(!adopt(&mut set, a, &[("3", "2026-11-20T10:00:00Z")]));
        assert!(set.contains(&format!("{a}|3@2026-11-20T10:00:00Z")));
        assert_eq!(numbered(&set, a), [12]);
        // Dropping them leaves the named keys and another profile's.
        assert!(forget(&mut set, a));
        assert!(!forget(&mut set, a));
        assert_eq!(set.len(), 4);
        assert!(set.contains(&format!("{a}|9@2026-12-01T10:00:00Z")));
        assert!(set.contains(&format!("{b}|3")));
    }

    #[test]
    fn a_number_past_the_newest_response_shows_the_numbering_began_again() {
        // Marks for 1 to 43 while the newest response is the fourth.
        assert!(begun_again(&[1, 4, 43], 4));
        assert!(begun_again(&[1], 0));
        // Every mark names a number the service has reached.
        assert!(!begun_again(&[1, 4, 43], 43));
        assert!(!begun_again(&[], 0));
    }
}
