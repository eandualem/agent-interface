use crate::{Layout, Leaf, Node};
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

// Saved cwd is metadata for an ordinary shell, not its input destination.
fn same_input_tree(current: &Node, previous: &Node) -> bool {
    match (current, previous) {
        (Node::Leaf(a), Node::Leaf(b)) => {
            a.id == b.id && a.attachment == b.attachment && a.empty == b.empty && a.view == b.view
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
    use crate::{Attachment, Direction, Tab, Workspace};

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
    fn pane_expansion_stays_with_its_tab_across_navigation() {
        let mut model = Layout::initial("/tmp".into());
        model.split(Direction::Right, "/tmp".into(), true);
        let first_space = model.selected.clone();
        let first = model.tab().unwrap().id.clone();
        model.set_focus_mode(true);

        model.add_tab(None, "/tmp".into(), true);
        model.split(Direction::Below, "/tmp".into(), true);
        let second = model.tab().unwrap().id.clone();
        assert!(!model.focus_mode()); // A new tab starts unexpanded.
        model.set_focus_mode(true);
        model.choose_tab(&first);
        assert!(model.focus_mode());
        model.set_focus_mode(false);
        model.choose_tab(&second);
        assert!(model.focus_mode());

        model.add_workspace("Other".into());
        model.set_focus_mode(true); // No tab to expand.
        model.add_tab(None, "/tmp".into(), true);
        assert!(!model.focus_mode());
        model.choose_workspace(&first_space);
        assert!(model.focus_mode());
        model.split(Direction::Right, "/tmp".into(), true);
        assert!(!model.focus_mode());
        model.choose_tab(&first);
        assert!(!model.focus_mode());
    }

    #[test]
    fn reload_retains_local_selection_across_moves_and_handles_deletions() {
        let tab = Tab {
            id: "000000000002".into(),
            name: "Editor".into(),
            focus: "000000000005".into(),
            expanded: true,
            pinned: false,
            tree: Node::Split {
                id: "000000000003".into(),
                direction: Direction::Right,
                ratio: 0.5,
                first: Box::new(leaf("000000000004")),
                second: Box::new(leaf("000000000005")),
            },
        };
        let previous = Layout {
            workspaces: vec![
                Workspace {
                    id: "000000000001".into(),
                    name: "First".into(),
                    icon: None,
                    symbol: None,
                    profile_id: None,
                    selected: tab.id.clone(),
                    tabs: vec![tab],
                },
                Workspace {
                    id: "000000000006".into(),
                    name: "Second".into(),
                    icon: None,
                    symbol: None,
                    profile_id: None,
                    selected: String::new(),
                    tabs: vec![],
                },
            ],
            selected: "000000000001".into(),
            show_agents: false,
        };
        let mut incoming = previous.clone();
        let mut moved = incoming.workspaces[0].tabs.remove(0);
        moved.name = "Renamed remotely".into();
        moved.focus = "000000000004".into();
        incoming.workspaces[1].tabs.push(moved);
        incoming.selected = "000000000006".into();
        incoming.show_agents = true;
        incoming.set_focus_mode(false);
        assert!(incoming.retain_navigation(&previous));
        assert_eq!(incoming.selected, "000000000001");
        assert!(incoming.workspaces[0].selected.is_empty());
        assert_eq!(incoming.workspaces[1].selected, "000000000002");
        assert_eq!(incoming.workspaces[1].tabs[0].focus, "000000000005");
        assert_eq!(incoming.workspaces[1].tabs[0].name, "Renamed remotely");
        assert!(!incoming.focus_mode());
        assert!(incoming.workspaces[1].tabs[0].expanded && incoming.show_agents);
        assert_eq!(previous.workspaces[0].tabs[0].name, "Editor");

        let previous = incoming.clone();
        incoming.workspaces.remove(0);
        incoming.workspaces[0].tabs[0].tree = Node::Leaf(Leaf {
            id: "000000000004".into(),
            attachment: Some(Attachment {
                remote_profile: None,
                session: "worker".into(),
                source_socket: None,
            }),
            cwd: None,
            empty: false,
            view: None,
        });
        assert!(incoming.retain_navigation(&previous));
        assert_eq!(incoming.selected, "000000000006");
        assert_eq!(incoming.workspaces[0].tabs[0].focus, "000000000004");
        assert_eq!(
            incoming.workspaces[0].tabs[0].tree.leaves()[0]
                .attachment
                .as_ref()
                .unwrap()
                .session,
            "worker"
        );
    }

    #[test]
    fn refresh_requires_pane_reselection_only_when_the_active_tree_changes() {
        let previous = Layout::initial("/tmp".into());
        let mut incoming = previous.clone();
        incoming.workspaces[0].name = "Renamed workspace".into();
        incoming.workspaces[0].tabs[0].name = "Renamed tab".into();
        incoming.show_agents = true;
        incoming.add_workspace("Peer workspace".into());
        incoming.add_tab(None, "/tmp".into(), true);
        assert!(!incoming.retain_navigation(&previous));
        assert_eq!(incoming.selected, previous.selected);

        let previous = incoming.clone();
        if let Node::Leaf(leaf) = &mut incoming.workspaces[0].tabs[0].tree {
            leaf.cwd = Some("/changed/directory".into());
        }
        assert!(!incoming.retain_navigation(&previous));
        assert_eq!(
            incoming.pane().unwrap().cwd.as_deref(),
            Some("/changed/directory")
        );
        let previous = incoming.clone();
        incoming.attach(Some(Attachment {
            remote_profile: None,
            session: "editor".into(),
            source_socket: None,
        }));
        assert!(incoming.retain_navigation(&previous));
        assert!(!incoming.clone().retain_navigation(&incoming));

        let previous = incoming.clone();
        incoming.split(Direction::Right, "/tmp".into(), true);
        assert!(incoming.retain_navigation(&previous));
        assert_eq!(incoming.tab().unwrap().focus, previous.tab().unwrap().focus);

        let previous = incoming.clone();
        incoming.close_tab();
        assert!(incoming.retain_navigation(&previous));
        assert!(incoming.tab().is_none());
        assert!(!incoming.clone().retain_navigation(&incoming));
    }

    #[test]
    fn leaf_visitors_match_leaves_order_and_short_circuit() {
        let tree = Node::Split {
            id: "s1".into(),
            direction: Direction::Right,
            ratio: 0.5,
            first: Box::new(Node::Split {
                id: "s2".into(),
                direction: Direction::Below,
                ratio: 0.5,
                first: Box::new(leaf("a")),
                second: Box::new(leaf("b")),
            }),
            second: Box::new(Node::Split {
                id: "s3".into(),
                direction: Direction::Below,
                ratio: 0.5,
                first: Box::new(leaf("c")),
                second: Box::new(leaf("d")),
            }),
        };
        let mut visited = Vec::new();
        tree.for_each_leaf(&mut |l| visited.push(l.id.as_str()));
        let via_leaves: Vec<&str> = tree.leaves().iter().map(|l| l.id.as_str()).collect();
        assert_eq!(visited, ["a", "b", "c", "d"]);
        assert_eq!(visited, via_leaves);
        assert_eq!(tree.leaf_count(), 4);

        let mut checked = 0usize;
        assert!(tree.any_leaf(&mut |l| {
            checked += 1;
            l.id == "b"
        }));
        assert_eq!(checked, 2);

        checked = 0;
        assert!(!tree.any_leaf(&mut |l| {
            checked += 1;
            l.id == "missing"
        }));
        assert_eq!(checked, 4);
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
}
