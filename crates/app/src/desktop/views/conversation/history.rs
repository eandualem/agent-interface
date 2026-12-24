//! Stored conversation history merging, older-entry reconciliation, and
//! redelivery settlement.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use agent_interface_roster::conversations::{self as stored, Body};

use super::super::seen::origin_key;
use super::{Redelivery, Stored};

/// What [`Stored::receive`] changed, without cloning the conversation history.
pub(super) struct ReceiveOutcome {
    /// Whether `page` or `earlier` differs from what was stored before.
    pub(super) changed: bool,
    /// Whether `earlier` was reset on a gap and stale cached bodies should be pruned.
    pub(super) reset_earlier: bool,
    /// Stored entry IDs whose message text changed in place.
    pub(super) text_changed: Vec<u64>,
}

fn entry_text(entry: &stored::Entry) -> Option<&str> {
    match &entry.body {
        Body::Message { text, .. } => Some(text.as_str()),
        Body::Revision { .. } => None,
    }
}

impl Stored {
    /// The newest entry Core returned; one a send added may be newer
    /// than replies not yet read.
    pub(super) fn last(&self) -> Option<u64> {
        self.fetched.iter().copied().max()
    }

    /// Take a newly read newest page, keeping the thread continuous: entries
    /// it no longer holds move to the earlier ones. When it shares nothing
    /// with the last page, entries may have been skipped, so earlier entries
    /// are dropped and paging continues from the new page.
    pub(super) fn receive(&mut self, mut page: stored::Conversation) -> ReceiveOutcome {
        // A send accepted after this page was read added an entry it lacks.
        let newest = page.entries.iter().map(|entry| entry.id).max().unwrap_or(0);
        let mut sent: Vec<stored::Entry> = self
            .page
            .as_ref()
            .map(|old| {
                old.entries
                    .iter()
                    .filter(|entry| entry.id > newest && !self.fetched.contains(&entry.id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let old_page = self.page.take();
        let mut earlier_changed = false;
        let mut reset_earlier = false;
        let mut text_changed = Vec::new();
        if let Some(old) = old_page.as_ref()
            && !page.entries.is_empty()
        {
            // Only what Core returned shows continuity, not entries a
            // send added since.
            let overlap = page
                .entries
                .iter()
                .any(|entry| self.fetched.contains(&entry.id));
            if overlap || page.older.is_none() {
                let first = page.entries.iter().map(|entry| entry.id).min();
                let mut moved: Vec<stored::Entry> = old
                    .entries
                    .iter()
                    .filter(|entry| first.is_some_and(|first| entry.id < first))
                    .cloned()
                    .collect();
                if !moved.is_empty() {
                    let before_len = self.earlier.len();
                    self.earlier.append(&mut moved);
                    self.earlier.sort_by_key(|entry| entry.id);
                    self.earlier.dedup_by_key(|entry| entry.id);
                    earlier_changed = self.earlier.len() != before_len;
                }
            } else {
                earlier_changed = !self.earlier.is_empty();
                reset_earlier = true;
                self.earlier.clear();
                self.earlier_cursor = page.older.clone();
            }
        } else if old_page.is_none() {
            self.earlier_cursor = page.older.clone();
        }
        self.fetched = page.entries.iter().map(|entry| entry.id).collect();
        page.entries.append(&mut sent);
        let page_changed = old_page.as_ref() != Some(&page);
        if page_changed && let Some(old) = old_page.as_ref() {
            let old_texts: HashMap<u64, Option<&str>> = old
                .entries
                .iter()
                .map(|entry| (entry.id, entry_text(entry)))
                .collect();
            for entry in &page.entries {
                if let Some(&prev) = old_texts.get(&entry.id)
                    && prev != entry_text(entry)
                {
                    text_changed.push(entry.id);
                }
            }
        }
        self.page = Some(page);
        ReceiveOutcome {
            changed: page_changed || earlier_changed,
            reset_earlier,
            text_changed,
        }
    }

    /// Older owner messages whose delivery may still change, or whose
    /// redelivery is unanswered.
    pub(super) fn older_unsettled(&self) -> impl Iterator<Item = u64> + '_ {
        self.earlier
            .iter()
            .filter(|entry| {
                self.redelivery.contains_key(&entry.id)
                    || matches!(
                        entry.body,
                        Body::Message {
                            delivery: Some(stored::Delivery::Pending | stored::Delivery::Held),
                            ..
                        }
                    )
            })
            .map(|entry| entry.id)
    }

    /// The next [`Self::older_unsettled`] to read, at most 50:
    /// the newest page does not hold them, so they are read by ID.
    /// With more than 50, each poll takes the next 50 in turn; an explicit
    /// retry prioritizes IDs whose previous by-ID refresh failed.
    pub(super) fn unsettled(&mut self) -> Vec<u64> {
        let prioritize = std::mem::take(&mut self.prioritize_failed);
        let all: Vec<u64> = self.older_unsettled().collect();
        self.failed_older
            .retain(|id, _| all.binary_search(id).is_ok());
        if all.len() <= 50 {
            return all;
        }
        if prioritize && !self.failed_older.is_empty() {
            return self.failed_older.keys().copied().take(50).collect();
        }
        let start = self.turn % all.len();
        self.turn = start + 50;
        all.iter().cycle().skip(start).take(50).copied().collect()
    }

    /// Apply older entries returned by a poll in a single pass over stored
    /// history while recording every returned ID. Duplicate IDs in `older`
    /// take the last returned entry; matching entries prefer `earlier` before
    /// `page` (matching [`Self::entry_mut`]).
    /// Returns `(changed, text_changed_ids)`.
    pub(super) fn apply_older(
        &mut self,
        older: impl IntoIterator<Item = stored::Entry>,
        returned: &mut Vec<u64>,
    ) -> (bool, Vec<u64>) {
        let mut updates: HashMap<u64, stored::Entry> = HashMap::new();
        let mut min_id = u64::MAX;
        let mut max_id = 0u64;
        for entry in older {
            let id = entry.id;
            returned.push(id);
            min_id = min_id.min(id);
            max_id = max_id.max(id);
            updates.insert(id, entry);
        }
        if updates.is_empty() {
            return (false, Vec::new());
        }
        let mut changed = false;
        let mut text_changed = Vec::new();
        for slot in self.earlier.iter_mut().chain(
            self.page
                .iter_mut()
                .flat_map(|page| page.entries.iter_mut()),
        ) {
            if slot.id < min_id || slot.id > max_id {
                continue;
            }
            if let Some(entry) = updates.remove(&slot.id) {
                if *slot != entry {
                    changed = true;
                    if entry_text(slot) != entry_text(&entry) {
                        text_changed.push(slot.id);
                    }
                    *slot = entry;
                }
                if updates.is_empty() {
                    break;
                }
            }
        }
        (changed, text_changed)
    }

    /// After a read that began at `started` and returned `returned`: forget
    /// redeliveries queued before it whose entries it returned, since it shows
    /// their state. A later read that sees the entry recover also settles an
    /// unconfirmed retry, whichever pane sent it. Notes disappear once the
    /// shown entry stops failing.
    /// Returns whether `redelivery` changed.
    pub(super) fn settle(&mut self, started: Instant, returned: &[u64]) -> bool {
        self.forget_recovered(started, returned);
        if self.redelivery.is_empty() {
            return false;
        }
        let before = self.redelivery.len();
        let returned_set: HashSet<u64> = returned.iter().copied().collect();
        self.redelivery.retain(|id, state| {
            !matches!(state, Redelivery::Queued(at) if *at < started && returned_set.contains(id))
        });
        let mut noted: HashSet<u64> = HashSet::new();
        let mut min_id = u64::MAX;
        let mut max_id = 0u64;
        for (&id, state) in &self.redelivery {
            if matches!(state, Redelivery::Note(_))
                || matches!(state, Redelivery::Unconfirmed { since, .. } if *since < started && returned_set.contains(&id))
            {
                min_id = min_id.min(id);
                max_id = max_id.max(id);
                noted.insert(id);
            }
        }
        if noted.is_empty() {
            return self.redelivery.len() != before;
        }
        for entry in self
            .earlier
            .iter()
            .chain(self.page.iter().flat_map(|page| page.entries.iter()))
        {
            if entry.id < min_id || entry.id > max_id {
                continue;
            }
            if noted.remove(&entry.id) {
                use stored::Delivery::{Delivered, Failed, Held, Pending};
                let delivery = match &entry.body {
                    Body::Message { delivery, .. } => *delivery,
                    _ => None,
                };
                let settled = match self.redelivery.get(&entry.id) {
                    Some(Redelivery::Unconfirmed { .. }) => {
                        matches!(delivery, Some(Pending | Held | Delivered))
                    }
                    _ => delivery != Some(Failed),
                };
                if settled {
                    self.redelivery.remove(&entry.id);
                }
                if noted.is_empty() {
                    break;
                }
            }
        }
        self.redelivery.len() != before
    }

    /// Forget the open request of each entry that a read begun after it shows
    /// as no longer failed. The pane that sent it may have closed.
    fn forget_recovered(&mut self, started: Instant, returned: &[u64]) {
        use stored::Delivery::{Delivered, Held, Pending};
        if super::REDELIVERIES.with_borrow(HashMap::is_empty) {
            return;
        }
        let (origin, kind, artifact) = self.bound.thread();
        let origin = origin_key(&origin);
        super::REDELIVERIES.with_borrow_mut(|open| {
            open.retain(|(at, of, thread, id), redelivery| {
                let read = redelivery.since < started
                    && (at, *of, thread) == (&origin, kind, &artifact)
                    && returned.contains(id);
                !read
                    || !self.entry_mut(*id).is_some_and(|entry| {
                        matches!(
                            entry.body,
                            Body::Message {
                                delivery: Some(Pending | Held | Delivered),
                                ..
                            }
                        )
                    })
            });
        });
    }

    /// The shown copy of entry `id`, wherever it was loaded.
    pub(super) fn entry_mut(&mut self, id: u64) -> Option<&mut stored::Entry> {
        self.earlier
            .iter_mut()
            .chain(
                self.page
                    .iter_mut()
                    .flat_map(|page| page.entries.iter_mut()),
            )
            .find(|entry| entry.id == id)
    }
}
