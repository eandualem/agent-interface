//! A plan resolves names and the titles of linked records at read time.
use super::{Node, Plan, Plans, plan_tree};
use agent_interface_roster::{
    profiles::ListChange,
    views::{agent_plans::On, decisions::Target},
};
use std::collections::HashSet;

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

    pub(in crate::desktop::views) fn expanded(&self) -> Option<&str> {
        let id = self.frame.unfolded.detail.as_deref()?;
        plan_tree::detail_visible(
            self.focused()?,
            self.frame.focus.as_ref()?,
            &self.frame.unfolded,
            id,
        )
        .then_some(id)
    }

    fn focused(&self) -> Option<&Plan> {
        let focus = self.frame.focus.as_ref()?;
        self.frame.plan.as_deref().or_else(|| {
            self.frame
                .fleet
                .plans
                .iter()
                .find(|p| p.author_id == focus.author)
        })
    }

    pub(in crate::desktop::views) fn changed_links(
        &self,
        change: &ListChange,
        dirty: &mut HashSet<String>,
    ) {
        let Some(plan) = self.focused() else { return };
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
                dirty.insert(node.node_id.clone());
            }
        }
    }
}
