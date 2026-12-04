//! Stored conversation history merging, older-entry reconciliation, and
//! redelivery settlement.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use agent_interface_roster::conversations::{self as stored, Body};

use super::{Redelivery, Stored};

impl Stored {
    /// The newest entry Backbone returned; one a send added may be newer
    /// than replies not yet read.
    pub(super) fn last(&self) -> Option<u64> {
        self.fetched.iter().copied().max()
    }

    /// Take a newly read newest page, keeping the thread continuous: entries
    /// it no longer holds move to the earlier ones. When it shares nothing
    /// with the last page, entries may have been skipped, so earlier entries
    /// are dropped and paging continues from the new page.
    pub(super) fn receive(&mut self, mut page: stored::Conversation) {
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
        match self.page.take() {
            Some(old) if !page.entries.is_empty() => {
                // Only what Backbone returned shows continuity, not entries a
                // send added since.
                let overlap = page
                    .entries
                    .iter()
                    .any(|entry| self.fetched.contains(&entry.id));
                if overlap || page.older.is_none() {
                    let first = page.entries.iter().map(|entry| entry.id).min();
                    self.earlier.extend(
                        old.entries
                            .into_iter()
                            .filter(|entry| first.is_some_and(|first| entry.id < first)),
                    );
                    self.earlier.sort_by_key(|entry| entry.id);
                    self.earlier.dedup_by_key(|entry| entry.id);
                } else {
                    self.earlier.clear();
                    self.earlier_cursor = page.older.clone();
                }
            }
            Some(_) => {}
            None => self.earlier_cursor = page.older.clone(),
        }
        self.fetched = page.entries.iter().map(|entry| entry.id).collect();
        page.entries.append(&mut sent);
        self.page = Some(page);
    }

    /// Older owner messages whose delivery may still change, at most 50:
    /// the newest page does not hold them, so they are read by ID.
    /// Those with an unanswered redelivery count too. With more than 50, each
    /// poll takes the next 50 in turn.
    pub(super) fn unsettled(&mut self) -> Vec<u64> {
        let all: Vec<u64> = self
            .earlier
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
            .collect();
        if all.len() <= 50 {
            return all;
        }
        let start = self.turn % all.len();
        self.turn = start + 50;
        all.iter().cycle().skip(start).take(50).copied().collect()
    }

    /// Apply older entries returned by a poll in a single pass over stored
    /// history while recording every returned ID. Duplicate IDs in `older`
    /// take the last returned entry; matching entries prefer `earlier` before
    /// `page` (matching [`Self::entry_mut`]).
    pub(super) fn apply_older(
        &mut self,
        older: impl IntoIterator<Item = stored::Entry>,
        returned: &mut Vec<u64>,
    ) {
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
            return;
        }
        for slot in self.earlier.iter_mut().chain(
            self.page
                .iter_mut()
                .flat_map(|page| page.entries.iter_mut()),
        ) {
            if slot.id < min_id || slot.id > max_id {
                continue;
            }
            if let Some(entry) = updates.remove(&slot.id) {
                *slot = entry;
                if updates.is_empty() {
                    break;
                }
            }
        }
    }

    /// After a read that began at `started` and returned `returned`: forget
    /// redeliveries queued before it whose entries it returned, since it shows
    /// their state. A later read that sees the entry recover also settles an
    /// unconfirmed retry. Notes disappear once the shown entry stops failing.
    pub(super) fn settle(&mut self, started: Instant, returned: &[u64]) {
        if self.redelivery.is_empty() {
            return;
        }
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
            return;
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
