//! A plan resolves names and the titles of linked records at read time.
use super::{Node, Plan, Plans};
use agent_interface_roster::{
    profiles::ListChange,
    views::{agent_plans::On, decisions::Target},
};

fn nodes(plan: &Plan) -> impl Iterator<Item = &Node> {
    plan.directions
        .iter()
        .chain(&plan.closed.items)
        .flat_map(|d| {
            std::iter::once(d).chain(
                d.below()
                    .iter()
                    .flat_map(|w| std::iter::once(w).chain(w.below())),
            )
        })
}

impl Plans {
    // The fleet omits steps, and a finished direction comes without its
    // work. Either missing part can still reveal a matching name or link.
    fn loaded_focus(&self) -> Option<&Plan> {
        self.frame
            .plan
            .as_deref()
            .filter(|_| self.frame.unread_detail().is_none())
    }

    pub(in crate::desktop::views) fn names(&self, named: &impl Fn(&str) -> bool) -> bool {
        let focus = self.loaded_focus();
        if !self.frame.read || (self.frame.focus.is_some() && focus.is_none()) {
            return true;
        }
        self.frame.fleet.plans.iter().chain(focus).any(|plan| {
            named(&plan.author_id)
                || nodes(plan).any(|node| {
                    node.waits_on.iter().chain(&node.unblocks).any(
                        |d| matches!(&d.on, On::PlanNode { author_id, .. } if named(author_id)),
                    )
                })
        })
    }

    pub(in crate::desktop::views) fn changed_links(&mut self, change: &ListChange) -> bool {
        if self.frame.focus.is_none() || matches!(change, ListChange::Sheets) {
            return false;
        }
        let affected = self.loaded_focus().is_none_or(|plan| {
            nodes(plan)
                .flat_map(|node| &node.links)
                .any(|link| match (change, &link.target) {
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
                })
        });
        if affected {
            self.link_change = Some(self.asked);
        }
        affected
    }
}
