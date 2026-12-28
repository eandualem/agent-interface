//! Access follows the verified connection's full roster reads. Browser
//! events and the pane's own timer never fetch another copy of the list.
use super::*;
use agent_interface_roster::profiles::access::Overview;

/// Compare what each list reported, before the model retains safer statuses.
pub(super) fn grant_statuses(overview: &Overview, name: &str) -> HashSet<(String, GrantStatus)> {
    overview
        .agents
        .iter()
        .find(|agent| agent.name == name)
        .into_iter()
        .flat_map(model::grants)
        .filter(|grant| !grant.id.is_empty())
        .map(|grant| (grant.id.clone(), grant.status))
        .collect()
}

impl Pane {
    /// A reply can invalidate both an in-flight browser or detail read and
    /// a roster started on the worker before this write settled.
    pub(super) fn wrote(&mut self) {
        self.writes += 1;
        self.min_listing_seq = self.agents.outdate_listings();
    }

    pub(super) fn request_listing(&mut self) {
        self.min_listing_seq = crate::roster::next_read_seq();
        self.agents.read_now();
    }

    /// Explicit refresh, including a registration mismatch in a detail reply.
    pub(super) fn read(&mut self, cx: &mut Context<Self>) {
        if self.shown == Shown::GitHub && self.github.read(cx).tools.restarting() {
            return;
        }
        self.request_listing();
        self.poll_browsers(cx);
    }

    /// When the pane opens, the worker may already have a list. Otherwise
    /// the observer starts the first browser read when that list arrives.
    pub(super) fn poll(&mut self, cx: &mut Context<Self>) {
        if self.shown == Shown::GitHub && self.github.read(cx).tools.restarting() {
            return;
        }
        self.follow_listing(cx);
        if self
            .model
            .as_ref()
            .is_some_and(|model| model.overview_fresh)
        {
            // Pending changes, SSH refusals and failed details still need
            // the pane's faster cadence even on a healthy roster stream.
            self.reread_restart_selected(None, true, cx);
            self.read_unread_record(cx);
            if self.record_retry.is_some() {
                self.reread_unknown_selected(self.selected_known_grants(), cx);
            }
        }
        self.poll_browsers(cx);
    }

    /// Apply a full reply once. The worker assigned its sequence at request
    /// start, so a late overview cannot supersede a newer same-revision detail.
    pub(super) fn follow_listing(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.visible.get()
            || (self.shown == Shown::GitHub && self.github.read(cx).tools.restarting())
        {
            return false;
        }
        let Some(listing) = self.agents.listing(&self.connection) else {
            return false;
        };
        if listing.seq <= self.listing_seq || listing.seq < self.min_listing_seq {
            return false;
        }
        let requested = self.listing_seq < self.min_listing_seq;
        self.listing_seq = listing.seq;
        let mut changed = false;
        match listing.views.and_then(|views| views.access.clone()) {
            Err(error) => {
                if let Some(model) = self.model.as_mut() {
                    changed |= replace(&mut model.overview_fresh, false);
                }
                changed |= replace(&mut self.error, failure(error));
            }
            Ok(overview) => {
                let before_signs = self.launch_signs();
                let before_known = self.selected_known_grants();
                let model = self.model.get_or_insert_with(Default::default);
                let (read, replaced, verify) = model.read_overview_seq(overview, listing.seq);
                changed |= read || !replaced.is_empty();
                changed |= replace(&mut model.overview_fresh, true);
                changed |= self.error.take().is_some();
                // Sites name their agents by name alone. Those read before say
                // nothing of an agent registered under one since.
                let sites_doubted = !replaced.is_empty();
                if sites_doubted {
                    model.sites.clear();
                    self.browsers_changed += 1;
                }
                for name in replaced {
                    self.forget_forms(&name);
                }
                self.keep_selection(cx);
                self.sync_restart_selected();
                self.reread_restart_selected(before_signs, requested, cx);
                if changed || requested {
                    self.read_unread_record(cx);
                    self.reread_unknown_selected(before_known, cx);
                    self.sync_commands(cx);
                    self.sync_ssh();
                }
                for name in verify {
                    self.read_record(name, cx);
                }
                if sites_doubted {
                    self.poll_browsers(cx);
                }
            }
        }
        if changed {
            cx.notify();
        }
        true
    }
}
