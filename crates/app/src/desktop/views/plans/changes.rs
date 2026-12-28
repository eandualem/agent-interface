//! A plan resolves names and the titles of linked records at read time.
use super::{Node, Plan, Plans, Read, plan_tree};
use agent_interface_roster::{
    profiles::ListChange,
    views::{agent_plans::On, decisions::Target},
};

fn branch(d: &Node) -> impl Iterator<Item = &Node> {
    std::iter::once(d).chain(
        d.below()
            .iter()
            .flat_map(|w| std::iter::once(w).chain(w.below())),
    )
}

fn nodes(plan: &Plan) -> impl Iterator<Item = &Node> {
    plan.directions
        .iter()
        .chain(&plan.closed.items)
        .flat_map(branch)
}

impl Plans {
    pub(in crate::desktop::views) fn names(&self, named: &impl Fn(&str) -> bool) -> bool {
        self.frame
            .fleet
            .plans
            .iter()
            .chain(self.frame.plan.as_deref())
            .any(|plan| {
                named(&plan.author_id)
                    || nodes(plan).any(|node| {
                        node.waits_on.iter().chain(&node.unblocks).any(
                            |d| matches!(&d.on, On::PlanNode { author_id, .. } if named(author_id)),
                        )
                    })
            })
    }

    pub(in crate::desktop::views) fn dirty_link(&self) -> Option<&str> {
        let id = self.frame.unfolded.detail.as_deref()?;
        self.dirty_links.get(id)?;
        plan_tree::detail_visible(
            self.frame.focused()?,
            self.frame.focus.as_ref()?,
            &self.frame.unfolded,
            id,
        )
        .then_some(id)
    }

    // Only the focused plan and its separately read finished direction
    // refresh links. A retained page or a partial reply cannot cover them.
    pub(super) fn cover_links(&mut self, number: u64, read: &Read) {
        let Some(plan) = &read.plan else { return };
        if self.dirty_links.is_empty()
            || read.author.as_ref() != self.frame.focus.as_ref().map(|f| &f.author)
            || (read.closed.is_some() && read.detail.is_none())
        {
            return;
        }
        for node in plan.directions.iter().chain(&read.detail).flat_map(branch) {
            if let Some(&at) = self.dirty_links.get(&node.node_id)
                && at < number
            {
                self.dirty_links.remove(&node.node_id);
            }
        }
    }

    /// Schedule once on a new change or expansion, never merely because
    /// a failed read notified the pane.
    pub(in crate::desktop::views) fn check_links(&mut self, change: Option<&ListChange>) -> bool {
        if let Some(change) = change {
            self.changed_links(change);
        }
        let due = self.dirty_link();
        if self.scheduled_link.as_deref() == due {
            return false;
        }
        self.scheduled_link = due.map(str::to_owned);
        self.scheduled_link.is_some()
    }

    fn changed_links(&mut self, change: &ListChange) {
        let Some(plan) = self.frame.focused() else {
            return;
        };
        for node in nodes(plan) {
            if node.links.iter().any(|link| match (change, &link.target) {
                (ListChange::Documents(id), Target::Document { document_id }) => {
                    id.as_ref().is_none_or(|id| id == document_id)
                }
                (ListChange::Decisions(id), Target::Decision { decision_id }) => {
                    id.as_ref().is_none_or(|id| id == decision_id)
                }
                (ListChange::Videos(id), Target::Video { video_id, .. }) => {
                    id.as_ref().is_none_or(|id| id == video_id)
                }
                // Corrections name a new answer. The link names the chain.
                (ListChange::Responses, Target::Response { .. }) => true,
                _ => false,
            }) {
                self.dirty_links.insert(node.node_id.clone(), self.asked);
                if self.scheduled_link.as_ref() == Some(&node.node_id) {
                    self.scheduled_link = None;
                }
            }
        }
    }
}
