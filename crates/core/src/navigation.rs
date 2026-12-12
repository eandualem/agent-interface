use crate::{Layout, Leaf, Node, View};
use std::collections::HashMap;

struct NodeStack<'a> {
    inline: [Option<&'a Node>; 64],
    inline_len: usize,
    spill: Vec<&'a Node>,
}

impl<'a> NodeStack<'a> {
    fn new(root: &'a Node) -> Self {
        let mut inline = [None; 64];
        inline[0] = Some(root);
        Self {
            inline,
            inline_len: 1,
            spill: Vec::new(),
        }
    }

    #[inline]
    fn push(&mut self, node: &'a Node) {
        if self.spill.is_empty() && self.inline_len < self.inline.len() {
            self.inline[self.inline_len] = Some(node);
            self.inline_len += 1;
        } else {
            self.spill.push(node);
        }
    }

    #[inline]
    fn pop(&mut self) -> Option<&'a Node> {
        if let Some(node) = self.spill.pop() {
            return Some(node);
        }
        if self.inline_len == 0 {
            return None;
        }
        self.inline_len -= 1;
        self.inline[self.inline_len].take()
    }
}

impl Node {
    /// Leaves in split order: first child before second child.
    pub fn leaves(&self) -> Vec<&Leaf> {
        let mut leaves = Vec::new();
        self.for_each_leaf(&mut |leaf| leaves.push(leaf));
        leaves
    }

    /// Visit every leaf in split order (first child before second child)
    /// iteratively, using an inline stack for shallow trees and spilling to a
    /// heap vector only beyond depth 64.
    pub fn for_each_leaf<'a>(&'a self, visit: &mut impl FnMut(&'a Leaf)) {
        let mut pending = NodeStack::new(self);
        while let Some(node) = pending.pop() {
            match node {
                Node::Leaf(leaf) => visit(leaf),
                Node::Split { first, second, .. } => {
                    pending.push(second);
                    pending.push(first);
                }
            }
        }
    }

    /// Whether any leaf in split order satisfies `predicate`, stopping at the
    /// first match iteratively without heap allocation for shallow trees.
    pub fn any_leaf(&self, predicate: &mut impl FnMut(&Leaf) -> bool) -> bool {
        let mut pending = NodeStack::new(self);
        while let Some(node) = pending.pop() {
            match node {
                Node::Leaf(leaf) => {
                    if predicate(leaf) {
                        return true;
                    }
                }
                Node::Split { first, second, .. } => {
                    pending.push(second);
                    pending.push(first);
                }
            }
        }
        false
    }

    /// Number of leaves in this subtree iteratively without heap allocation
    /// for shallow trees.
    pub fn leaf_count(&self) -> usize {
        let mut count = 0;
        let mut pending = NodeStack::new(self);
        while let Some(node) = pending.pop() {
            match node {
                Node::Leaf(_) => count += 1,
                Node::Split { first, second, .. } => {
                    pending.push(second);
                    pending.push(first);
                }
            }
        }
        count
    }
}

impl Layout {
    /// Find a pane's owning workspace, including panes in hidden tabs.
    /// The profile ID is a persisted lookup key, not authority to perform I/O.
    pub fn workspace_for_pane(&self, pane: &str) -> Option<&crate::Workspace> {
        self.workspaces.iter().find(|space| {
            space
                .tabs
                .iter()
                .any(|tab| tab.tree.any_leaf(&mut |leaf| leaf.id == pane))
        })
    }

    /// Keep this window's navigation when loading a newer shared arrangement.
    ///
    /// Existing selections follow stable identities, including pane focus when
    /// a tab moves to a different workspace. A removed selection falls back to
    /// the first available item; an empty workspace selects no tab. Shared
    /// names, trees, attachments and roster visibility come from `self`.
    /// Returns true when the active tab's tree changed, including a change of
    /// attachment, workspace profile binding or removal of the active tab. The caller must then move input
    /// focus to navigation and require a fresh pane selection. Renaming alone
    /// or changing saved working directories does not require that handoff.
    /// This does not dispatch input, write either
    /// arrangement or create a terminal session.
    #[must_use = "a changed active tree requires input focus to return to navigation"]
    pub fn retain_navigation(&mut self, previous: &Layout) -> bool {
        let spaces: HashMap<_, _> = previous
            .workspaces
            .iter()
            .map(|space| (&space.id, space))
            .collect();
        let tabs: HashMap<_, _> = previous
            .workspaces
            .iter()
            .flat_map(|space| &space.tabs)
            .map(|tab| (&tab.id, tab))
            .collect();
        for space in &mut self.workspaces {
            let selected = spaces.get(&space.id).map(|old| &old.selected);
            space.selected = space
                .tabs
                .iter()
                .find(|tab| Some(&tab.id) == selected)
                .or_else(|| space.tabs.first())
                .map(|tab| tab.id.clone())
                .unwrap_or_default();
            for tab in &mut space.tabs {
                tab.expanded = tabs.get(&tab.id).is_some_and(|old| old.expanded);
                let leaves = tab.tree.leaves();
                let focus = tabs.get(&tab.id).map(|old| &old.focus);
                tab.focus = leaves
                    .iter()
                    .find(|leaf| Some(&leaf.id) == focus)
                    .or_else(|| leaves.first())
                    .map(|leaf| leaf.id.clone())
                    .unwrap_or_default();
            }
        }
        self.selected = self
            .workspaces
            .iter()
            .find(|space| space.id == previous.selected)
            .or_else(|| self.workspaces.first())
            .map(|space| space.id.clone())
            .unwrap_or_default();
        if self.workspace().and_then(|space| space.profile_id.as_ref())
            != previous
                .workspace()
                .and_then(|space| space.profile_id.as_ref())
        {
            return true;
        }
        match (self.tab(), previous.tab()) {
            (Some(current), Some(old)) => {
                current.id != old.id || !same_input_tree(&current.tree, &old.tree)
            }
            (None, None) => false,
            _ => true,
        }
    }
}

// Saved cwd is metadata for an ordinary shell, not its input destination, and
// a Workspace view's feed is where it was left, not which view it is.
fn same_input_tree(current: &Node, previous: &Node) -> bool {
    match (current, previous) {
        (Node::Leaf(a), Node::Leaf(b)) => {
            a.id == b.id
                && a.attachment == b.attachment
                && a.empty == b.empty
                && View::same_or_none(a.view.as_ref(), b.view.as_ref())
        }
        (
            Node::Split {
                id: a_id,
                direction: a_direction,
                ratio: a_ratio,
                first: a_first,
                second: a_second,
            },
            Node::Split {
                id: b_id,
                direction: b_direction,
                ratio: b_ratio,
                first: b_first,
                second: b_second,
            },
        ) => {
            a_id == b_id
                && a_direction == b_direction
                && a_ratio == b_ratio
                && same_input_tree(a_first, b_first)
                && same_input_tree(a_second, b_second)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Direction;

    fn leaf(id: &str) -> Node {
        Node::Leaf(Leaf {
            id: id.into(),
            attachment: None,
            cwd: None,
            empty: false,
            view: None,
        })
    }

    #[test]
    fn iterative_leaf_visitors_handle_deep_trees_beyond_inline_stack() {
        // Depth 500 left-leaning spine exercises the spill Vec (>64 pending
        // right children) and verifies exact split order and short-circuiting.
        let mut node = leaf("leaf-000");
        for i in 1..=500 {
            node = Node::Split {
                id: format!("split-{i:03}"),
                direction: Direction::Right,
                ratio: 0.5,
                first: Box::new(node),
                second: Box::new(leaf(&format!("leaf-{i:03}"))),
            };
        }
        assert_eq!(node.leaf_count(), 501);
        let mut visited = Vec::with_capacity(501);
        node.for_each_leaf(&mut |l| visited.push(l.id.as_str()));
        assert_eq!(visited.len(), 501);
        assert_eq!(visited[0], "leaf-000");
        assert_eq!(visited[250], "leaf-250");
        assert_eq!(visited[500], "leaf-500");

        let mut checks = 0usize;
        assert!(node.any_leaf(&mut |l| {
            checks += 1;
            l.id == "leaf-300"
        }));
        assert_eq!(checks, 301);
    }

    #[test]
    fn a_saved_feed_leaves_the_input_tree_as_it_was() {
        let pane = |feed| {
            let mut view = View::of(crate::ViewKind::Reports);
            view.feed = feed;
            Node::Leaf(Leaf {
                id: "pane".into(),
                attachment: None,
                cwd: None,
                empty: false,
                view: Some(view),
            })
        };
        assert!(same_input_tree(
            &pane(Some(crate::Feed::Sheets)),
            &pane(None)
        ));
        assert!(!same_input_tree(&pane(None), &leaf("pane")));
    }
}
