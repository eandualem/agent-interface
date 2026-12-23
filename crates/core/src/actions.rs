//! In-memory workspace model operations. These do
//! not persist records or start/stop processes. Rename operations normalize
//! proposed names; creation methods expect caller-validated values.

use std::collections::HashMap;

use crate::{Attachment, Direction, Feed, Layout, Leaf, Node, Tab, View, ViewKind, Workspace};
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

/// The destination, attachment and view captured when a session chooser opens.
#[derive(Clone, Debug)]
pub struct AttachmentTarget {
    tab: String,
    pane: String,
    attachment: Option<Attachment>,
    view: Option<View>,
}

impl AttachmentTarget {
    /// Apply to the captured pane if its tab is still selected and its attachment
    /// and view have not changed. Moving focus within that tab does not redirect the choice.
    /// None returns to the ordinary shell reference. The caller first refreshes
    /// shared data and cancels on reconciliation conflict; this changes only the
    /// model, without connecting to a session or persisting anything.
    #[must_use = "a changed destination requires a fresh choice"]
    pub fn apply(&self, layout: &mut Layout, attachment: Option<Attachment>) -> bool {
        let unchanged = layout.tab().is_some_and(|tab| {
            tab.id == self.tab
                && tab.tree.leaves().iter().any(|pane| {
                    pane.id == self.pane
                        && pane.attachment == self.attachment
                        && View::same_or_none(pane.view.as_ref(), self.view.as_ref())
                })
        });
        unchanged && layout.choose_pane(&self.pane) && layout.attach(attachment)
    }
}

/// The identity and original name captured when an inline editor opens.
#[derive(Clone, Debug)]
pub struct NameEdit {
    workspace: String,
    tab: Option<String>,
    name: String,
}

/// How the caller should finish an inline name edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenameOutcome {
    /// The name changed; close the editor.
    Applied,
    /// No printable name remains; keep editing.
    Empty,
    /// The selection, target or original name changed; cancel and ask to retry.
    Changed,
}

impl NameEdit {
    /// The original name to show selected in the editor.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Apply to the same selected identity only if its original name still matches.
    /// The caller first refreshes shared data and cancels on a reconciliation
    /// conflict. Empty input is reported before checking the target. This does
    /// not refresh, persist or change terminal processes.
    #[must_use = "empty names keep editing; changed targets cancel the editor"]
    pub fn apply(&self, layout: &mut Layout, input: &str) -> RenameOutcome {
        let Some(name) = rename_value(input) else {
            return RenameOutcome::Empty;
        };
        if !layout
            .workspace()
            .is_some_and(|space| space.id == self.workspace)
        {
            return RenameOutcome::Changed;
        }
        let target = if let Some(id) = &self.tab {
            layout
                .tab_mut()
                .filter(|tab| tab.id == *id)
                .map(|tab| &mut tab.name)
        } else {
            layout.workspace_mut().map(|space| &mut space.name)
        };
        match target {
            Some(target) if *target == self.name => {
                *target = name;
                RenameOutcome::Applied
            }
            _ => RenameOutcome::Changed,
        }
    }
}

fn rename_value(value: &str) -> Option<String> {
    // The four information separators also count as surrounding whitespace.
    let name: String = value
        .trim_matches(|ch: char| ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch))
        .chars()
        .filter(|ch| {
            *ch == ' '
                || !matches!(
                    ch.general_category_group(),
                    GeneralCategoryGroup::Other | GeneralCategoryGroup::Separator
                )
        })
        .take(80)
        .collect();
    (!name.is_empty()).then_some(name)
}

fn identity() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_owned()
}

fn leaf(cwd: String, empty: bool) -> Leaf {
    Leaf::new(cwd, empty)
}

impl Leaf {
    /// A new pane with a fresh identity: an ordinary shell in `cwd`, or the
    /// new-pane chooser when `empty`.
    pub fn new(cwd: String, empty: bool) -> Self {
        Self {
            id: identity(),
            attachment: None,
            cwd: Some(cwd),
            empty,
            view: None,
        }
    }
}

fn tab(name: Option<String>, pane: Leaf) -> Tab {
    Tab {
        id: identity(),
        name: name
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("Tab {}", &identity()[..4])),
        focus: pane.id.clone(),
        expanded: false,
        pinned: false,
        tree: Node::Leaf(pane),
    }
}

impl Layout {
    /// A new arrangement with Workspace 1, a randomly named tab and one ordinary
    /// shell reference. `cwd` must be an absolute, NUL-free working directory.
    /// This creates records only; it does not initialize a database or shell.
    pub fn initial(cwd: String) -> Self {
        let tab = tab(None, leaf(cwd, false));
        let space = Workspace {
            id: identity(),
            name: "Workspace 1".into(),
            icon: None,
            symbol: None,
            profile_id: None,
            selected: tab.id.clone(),
            tabs: vec![tab],
        };
        Self {
            selected: space.id.clone(),
            workspaces: vec![space],
            show_agents: false,
            show_connections: true,
        }
    }

    /// The selected workspace, falling back to the first available one.
    pub fn workspace(&self) -> Option<&Workspace> {
        self.workspaces
            .iter()
            .find(|space| space.id == self.selected)
            .or_else(|| self.workspaces.first())
    }

    fn workspace_mut(&mut self) -> Option<&mut Workspace> {
        let index = self
            .workspaces
            .iter()
            .position(|space| space.id == self.selected)
            .unwrap_or(0);
        self.workspaces.get_mut(index)
    }

    /// The selected tab, or no tab when the selected workspace is empty.
    pub fn tab(&self) -> Option<&Tab> {
        let space = self.workspace()?;
        space
            .tabs
            .iter()
            .find(|tab| tab.id == space.selected)
            .or_else(|| space.tabs.first())
    }

    fn tab_mut(&mut self) -> Option<&mut Tab> {
        let space = self.workspace_mut()?;
        let index = space
            .tabs
            .iter()
            .position(|tab| tab.id == space.selected)
            .unwrap_or(0);
        space.tabs.get_mut(index)
    }

    /// Whether the selected tab shows only its focused pane.
    pub fn focus_mode(&self) -> bool {
        self.tab().is_some_and(|tab| tab.expanded)
    }

    /// Change expansion only in the selected tab; an empty workspace is unchanged.
    pub fn set_focus_mode(&mut self, expanded: bool) {
        if let Some(tab) = self.tab_mut() {
            tab.expanded = expanded;
        }
    }

    /// The focused terminal area in the selected tab.
    pub fn pane(&self) -> Option<&Leaf> {
        let tab = self.tab()?;
        tab.tree
            .leaves()
            .into_iter()
            .find(|leaf| leaf.id == tab.focus)
    }

    fn pane_mut(&mut self) -> Option<&mut Leaf> {
        let tab = self.tab_mut()?;
        match find_leaf(&mut tab.tree, &tab.focus)? {
            Node::Leaf(leaf) => Some(leaf),
            Node::Split { .. } => unreachable!("find_leaf only returns leaves"),
        }
    }

    /// Bind an attachment chooser or Return to shell action to the focused pane.
    pub fn attachment_target(&self) -> Option<AttachmentTarget> {
        let tab = self.tab()?;
        let pane = self.pane()?;
        Some(AttachmentTarget {
            tab: tab.id.clone(),
            pane: pane.id.clone(),
            attachment: pane.attachment.clone(),
            view: pane.view.clone(),
        })
    }

    /// Fill the named empty pane in the selected tab, selecting that destination
    /// even if focus moved. None chooses its ordinary shell reference. A stale
    /// tab, missing pane or already filled pane leaves the model unchanged.
    /// The caller first refreshes shared data, cancels on reconciliation conflict
    /// and checks that the destination is displayed. This starts no process.
    #[must_use = "a changed destination requires a fresh choice"]
    pub fn fill_pane(
        &mut self,
        tab_id: &str,
        pane_id: &str,
        attachment: Option<Attachment>,
    ) -> bool {
        let empty = self.tab().is_some_and(|tab| {
            tab.id == tab_id
                && tab
                    .tree
                    .leaves()
                    .iter()
                    .any(|pane| pane.id == pane_id && pane.empty && pane.attachment.is_none())
        });
        if !empty || !self.choose_pane(pane_id) {
            return false;
        }
        match attachment {
            Some(attachment) => self.attach(Some(attachment)),
            None => self.open_terminal(),
        }
    }

    /// Show a view in the named empty pane of the selected tab, selecting that
    /// destination. The same guards as `fill_pane` apply; an agent view needs
    /// an agent and every other view has none, and only a view that opens in
    /// a pane is shown. This starts no process.
    #[must_use = "a changed destination requires a fresh choice"]
    pub fn show_view(&mut self, tab_id: &str, pane_id: &str, view: View) -> bool {
        let empty = self.tab().is_some_and(|tab| {
            tab.id == tab_id
                && tab
                    .tree
                    .leaves()
                    .iter()
                    .any(|pane| pane.id == pane_id && pane.empty && pane.attachment.is_none())
        });
        if view.kind == crate::ViewKind::Connections
            && self
                .workspace()
                .is_some_and(|space| space.connections_panes().next().is_some())
        {
            return false;
        }
        if !empty || !view.is_valid() || !view.opens_in_pane() || !self.choose_pane(pane_id) {
            return false;
        }
        let Some(pane) = self.pane_mut() else {
            return false;
        };
        pane.empty = false;
        pane.view = Some(view);
        true
    }

    /// Set the feed of each Workspace view whose pane `feed` names, by pane
    /// ID, in every workspace, to one a pane shows; whether one changed.
    pub fn set_feeds(&mut self, feed: impl Fn(&str) -> Option<Option<Feed>>) -> bool {
        fn visit(node: &mut Node, feed: &impl Fn(&str) -> Option<Option<Feed>>) -> bool {
            match node {
                Node::Leaf(leaf) => match (&mut leaf.view, feed(&leaf.id)) {
                    (Some(view), Some(shown))
                        if view.kind == ViewKind::Reports
                            && view.feed != shown
                            && shown.is_some_and(Feed::opens_in_pane) =>
                    {
                        view.feed = shown;
                        true
                    }
                    _ => false,
                },
                Node::Split { first, second, .. } => {
                    let first = visit(first, feed);
                    visit(second, feed) || first
                }
            }
        }
        let mut changed = false;
        for tab in self.workspaces.iter_mut().flat_map(|space| &mut space.tabs) {
            changed |= visit(&mut tab.tree, &feed);
        }
        changed
    }

    /// Replace the attachment of each pane `moved` names, by pane ID, in every
    /// workspace; whether one changed. Selection, focus and each pane's own
    /// directory stay, and a pane with no attachment gets none.
    pub fn move_attachments(&mut self, moved: &HashMap<String, Attachment>) -> bool {
        fn visit(node: &mut Node, moved: &HashMap<String, Attachment>) -> bool {
            match node {
                Node::Leaf(leaf) => match (&mut leaf.attachment, moved.get(&leaf.id)) {
                    (Some(attachment), Some(to)) if attachment != to => {
                        *attachment = to.clone();
                        true
                    }
                    _ => false,
                },
                Node::Split { first, second, .. } => {
                    let first = visit(first, moved);
                    visit(second, moved) || first
                }
            }
        }
        let mut changed = false;
        for tab in self.workspaces.iter_mut().flat_map(|space| &mut space.tabs) {
            changed |= visit(&mut tab.tree, moved);
        }
        changed
    }

    /// Capture the current workspace's identity and name for a guarded inline edit.
    pub fn edit_workspace_name(&self) -> Option<NameEdit> {
        let space = self.workspace()?;
        Some(NameEdit {
            workspace: space.id.clone(),
            tab: None,
            name: space.name.clone(),
        })
    }

    /// Capture the current tab and workspace identities and the tab's original name.
    pub fn edit_tab_name(&self) -> Option<NameEdit> {
        let space = self.workspace()?;
        let tab = self.tab()?;
        Some(NameEdit {
            workspace: space.id.clone(),
            tab: Some(tab.id.clone()),
            name: tab.name.clone(),
        })
    }

    /// Rename the selected workspace, even when it has no tabs. Trim surrounding
    /// whitespace, remove non-printing characters and keep at most 80 Unicode
    /// scalar values. An empty result does nothing.
    /// This changes only the name; persistence validation remains the caller's job.
    pub fn rename_workspace(&mut self, value: &str) -> bool {
        let (Some(name), Some(space)) = (rename_value(value), self.workspace_mut()) else {
            return false;
        };
        space.name = name;
        true
    }

    /// Set the selected workspace's named native icon, or clear it together
    /// with any older one-glyph icon so the workspace shows its number.
    /// Returns whether anything changed; names are validated by persistence.
    pub fn set_workspace_symbol(&mut self, symbol: Option<&str>) -> bool {
        let Some(space) = self.workspace_mut() else {
            return false;
        };
        let cleared = symbol.is_none() && space.icon.take().is_some();
        if space.symbol.as_deref() == symbol {
            return cleared;
        }
        space.symbol = symbol.map(str::to_owned);
        true
    }

    /// Rename the selected tab using the workspace name rules. Missing tabs or
    /// empty results do nothing. Pane identities and attachments stay unchanged.
    pub fn rename_tab(&mut self, value: &str) -> bool {
        let (Some(name), Some(tab)) = (rename_value(value), self.tab_mut()) else {
            return false;
        };
        tab.name = name;
        true
    }

    /// Select a workspace by its one-based position in saved order. Zero or a
    /// missing position does nothing. Each workspace keeps its tab and pane focus.
    pub fn choose_workspace_number(&mut self, number: usize) -> bool {
        let Some(space) = number.checked_sub(1).and_then(|i| self.workspaces.get(i)) else {
            return false;
        };
        self.selected = space.id.clone();
        true
    }

    /// Select a tab by its one-based position in the current workspace. Zero or
    /// a missing position does nothing. This retains the tab's focused pane.
    pub fn choose_tab_number(&mut self, number: usize) -> bool {
        let Some(space) = self.workspace_mut() else {
            return false;
        };
        let Some(tab) = number.checked_sub(1).and_then(|i| space.tabs.get(i)) else {
            return false;
        };
        space.selected = tab.id.clone();
        true
    }

    /// Select an existing workspace by identity. Missing identities do nothing.
    pub fn choose_workspace(&mut self, id: &str) -> bool {
        if !self.workspaces.iter().any(|space| space.id == id) {
            return false;
        }
        self.selected = id.to_owned();
        true
    }

    /// Select an existing tab in the current workspace, retaining its pane focus.
    pub fn choose_tab(&mut self, id: &str) -> bool {
        let Some(space) = self.workspace_mut() else {
            return false;
        };
        if !space.tabs.iter().any(|tab| tab.id == id) {
            return false;
        }
        space.selected = id.to_owned();
        true
    }

    /// Select a leaf in the current tab. A stale or other tab's identity does
    /// nothing. This changes model focus only; the caller confirms the terminal
    /// input destination separately.
    pub fn choose_pane(&mut self, id: &str) -> bool {
        let Some(tab) = self.tab_mut() else {
            return false;
        };
        if !tab.tree.leaves().iter().any(|leaf| leaf.id == id) {
            return false;
        }
        tab.focus = id.to_owned();
        true
    }

    /// Cycle workspaces, wrapping at either end and retaining each selection.
    pub fn next_workspace(&mut self, offset: isize) -> bool {
        let count = self.workspaces.len() as isize;
        if count == 0 {
            return false;
        }
        let index = self
            .workspaces
            .iter()
            .position(|space| space.id == self.selected)
            .unwrap_or(0);
        let next = (index as isize + offset.rem_euclid(count)).rem_euclid(count) as usize;
        self.selected = self.workspaces[next].id.clone();
        true
    }

    /// Cycle tabs in the current workspace, wrapping at either end.
    pub fn next_tab(&mut self, offset: isize) -> bool {
        let Some(space) = self.workspace_mut() else {
            return false;
        };
        let count = space.tabs.len() as isize;
        if count == 0 {
            return false;
        }
        let index = space
            .tabs
            .iter()
            .position(|tab| tab.id == space.selected)
            .unwrap_or(0);
        let next = (index as isize + offset.rem_euclid(count)).rem_euclid(count) as usize;
        space.selected = space.tabs[next].id.clone();
        true
    }

    /// Move a workspace to just before or after another, by id. The
    /// selection stays where it is. Missing ids, a workspace dropped on itself
    /// and a move that leaves the order as it was do nothing.
    pub fn move_workspace(&mut self, source: &str, destination: &str, after: bool) -> bool {
        if source == destination || !self.workspaces.iter().any(|space| space.id == destination) {
            return false;
        }
        let Some(from) = self.workspaces.iter().position(|space| space.id == source) else {
            return false;
        };
        let space = self.workspaces.remove(from);
        let to = self
            .workspaces
            .iter()
            .position(|space| space.id == destination)
            .map_or(from, |index| index + usize::from(after));
        self.workspaces.insert(to, space);
        to != from
    }

    /// Move the selected tab to another workspace and select it there. Retain
    /// its complete tree and focus; the source selects its first remaining tab.
    /// Missing/current destinations, different profile bindings and empty sources do nothing.
    /// Desktop routing must also check the retained authenticated connection.
    pub fn transfer_tab(&mut self, destination: &str) -> bool {
        let Some(source) = self.workspace() else {
            return false;
        };
        let Some(target) = self.workspaces.iter().find(|space| space.id == destination) else {
            return false;
        };
        let Some(tab) = self.tab() else {
            return false;
        };
        if source.id == destination
            || source.profile_id != target.profile_id
            || (tab.connections_panes().next().is_some()
                && target.connections_panes().next().is_some())
        {
            return false;
        }
        let tab = Tab {
            pinned: false,
            ..tab.clone()
        };
        self.close_tab();
        self.selected = destination.to_owned();
        let space = self.workspace_mut().expect("destination exists");
        space.selected = tab.id.clone();
        space.tabs.push(tab);
        true
    }

    /// Delete the current workspace only when empty and another workspace exists.
    /// Select the first remaining workspace without changing any tab or process.
    pub fn delete_workspace(&mut self) -> bool {
        let Some(space) = self.workspace() else {
            return false;
        };
        if !space.tabs.is_empty() || self.workspaces.len() <= 1 {
            return false;
        }
        let id = space.id.clone();
        self.workspaces.retain(|space| space.id != id);
        self.selected = self.workspaces[0].id.clone();
        true
    }

    /// Add and select an empty workspace. The caller validates the proposed name;
    /// adding a workspace never populates tabs from sessions or the roster.
    pub fn add_workspace(&mut self, name: String) {
        let space = Workspace {
            id: identity(),
            name,
            icon: None,
            symbol: None,
            profile_id: None,
            tabs: vec![],
            selected: String::new(),
        };
        self.selected = space.id.clone();
        self.workspaces.push(space);
    }

    /// Add and select one tab in the current workspace. `empty` selects a new-pane
    /// chooser rather than an ordinary shell reference. Names and cwd are supplied
    /// by the caller; persisted-schema validation remains required before saving.
    /// Returns false only when there is no workspace.
    pub fn add_tab(&mut self, name: Option<String>, cwd: String, empty: bool) -> bool {
        self.add_tab_with(name, leaf(cwd, empty))
    }

    /// [`Self::add_tab`] with the tab's one pane given.
    pub fn add_tab_with(&mut self, name: Option<String>, pane: Leaf) -> bool {
        let Some(space) = self.workspace_mut() else {
            return false;
        };
        let tab = tab(name, pane);
        space.selected = tab.id.clone();
        space.tabs.push(tab);
        true
    }

    /// Add and select a tab showing a group of sessions: the lead in the left
    /// half, the others tiled in rows of two in the right half, in order. With
    /// no others the lead fills the tab. Returns false when there is no workspace.
    pub fn add_group_tab(
        &mut self,
        name: String,
        lead: Attachment,
        others: Vec<Attachment>,
        cwd: String,
    ) -> bool {
        let Some(space) = self.workspace_mut() else {
            return false;
        };
        let pane = |attachment| {
            Node::Leaf(Leaf {
                attachment: Some(attachment),
                ..leaf(cwd.clone(), false)
            })
        };
        let split = |direction, ratio, first, second| Node::Split {
            id: identity(),
            direction,
            ratio,
            first: Box::new(first),
            second: Box::new(second),
        };
        let lead = Leaf {
            attachment: Some(lead),
            ..leaf(cwd.clone(), false)
        };
        let focus = lead.id.clone();
        let mut rows: Vec<Node> = Vec::new();
        let mut others = others.into_iter();
        while let Some(first) = others.next() {
            rows.push(match others.next() {
                Some(second) => split(Direction::Right, 0.5, pane(first), pane(second)),
                None => pane(first),
            });
        }
        // Fold from the bottom so every row gets the same height.
        let mut right: Option<Node> = None;
        for (below, row) in rows.into_iter().rev().enumerate() {
            right = Some(match right {
                Some(rest) => split(Direction::Below, 1.0 / (below + 1) as f64, row, rest),
                None => row,
            });
        }
        let tree = match right {
            Some(right) => split(Direction::Right, 0.5, Node::Leaf(lead), right),
            None => Node::Leaf(lead),
        };
        let tab = Tab {
            id: identity(),
            name,
            tree,
            focus,
            expanded: false,
            pinned: false,
        };
        space.selected = tab.id.clone();
        space.tabs.push(tab);
        true
    }

    /// Remove the tabs of `workspace` that still show only a finished group:
    /// named `name`, with every pane attached to one of `sessions` on the
    /// `source` server or, on another machine, through the workspace's own
    /// profile. A tab the person renamed or gave another pane is theirs and
    /// stays. A removed selection moves to the first remaining tab. No session
    /// is stopped.
    pub fn close_group_tabs(
        &mut self,
        workspace: &str,
        name: &str,
        source: &str,
        sessions: &[&str],
    ) -> bool {
        let Some(space) = self
            .workspaces
            .iter_mut()
            .find(|space| space.id == workspace)
        else {
            return false;
        };
        let before = space.tabs.len();
        space.tabs.retain(|tab| {
            // A pinned tab was chosen to stay.
            tab.pinned
                || tab.name != name
                || !tab.tree.leaves().iter().all(|leaf| {
                    leaf.attachment.as_ref().is_some_and(|attachment| {
                        // Session names are only unique within one server
                        // or profile.
                        let own = match &attachment.remote_profile {
                            Some(profile) => space.profile_id.as_ref() == Some(profile),
                            None => attachment.source_socket.as_deref() == Some(source),
                        };
                        own && sessions.contains(&attachment.session.as_str())
                    })
                })
        });
        if !space.tabs.iter().any(|tab| tab.id == space.selected) {
            space.selected = space
                .tabs
                .first()
                .map(|tab| tab.id.clone())
                .unwrap_or_default();
        }
        space.tabs.len() != before
    }

    /// Split the focused leaf, retaining its identity and attachment as the first
    /// child and focusing the new second child. An empty workspace gets a tab.
    /// The caller supplies cwd and checks schema limits before persisting.
    /// Returns false if the arrangement has no workspace or focused leaf.
    pub fn split(&mut self, direction: Direction, cwd: String, empty: bool) -> bool {
        self.split_with(direction, leaf(cwd, empty))
    }

    /// [`Self::split`] with the new pane given.
    pub fn split_with(&mut self, direction: Direction, pane: Leaf) -> bool {
        let Some(tab) = self.tab_mut() else {
            return self.add_tab_with(None, pane);
        };
        let focus = pane.id.clone();
        if !tab.tree.split_at(&tab.focus.clone(), direction, pane) {
            return false;
        }
        tab.focus = focus;
        tab.expanded = false;
        true
    }

    /// Move an existing pane beside another in the selected tab. All leaf
    /// identities and contents survive; the old parent collapses and the new
    /// split shares its space equally. Invalid destinations change nothing.
    pub fn move_pane(
        &mut self,
        source: &str,
        destination: &str,
        direction: Direction,
        before: bool,
    ) -> bool {
        if source == destination {
            return false;
        }
        let Some(tab) = self.tab_mut() else {
            return false;
        };
        let leaves = tab.tree.leaves();
        let Some(leaf) = leaves.iter().find(|leaf| leaf.id == source) else {
            return false;
        };
        if !leaves.iter().any(|leaf| leaf.id == destination) {
            return false;
        }
        let moved = Node::Leaf((*leaf).clone());
        let Some(mut tree) = remove_leaf(tab.tree.clone(), source) else {
            return false;
        };
        let Some(target) = find_leaf(&mut tree, destination) else {
            return false;
        };
        let (first, second) = if before {
            (moved, target.clone())
        } else {
            (target.clone(), moved)
        };
        *target = Node::Split {
            id: identity(),
            direction,
            ratio: 0.5,
            first: Box::new(first),
            second: Box::new(second),
        };
        tab.tree = tree;
        tab.focus = source.into();
        true
    }

    /// Move a pane of the selected tab into another tab of the same
    /// workspace, at the right of that tab, and select that tab. The pane's
    /// identity and contents survive, and focus follows it. The tab it leaves
    /// keeps at least one pane; anything else changes nothing.
    pub fn transfer_pane(&mut self, source: &str, tab: &str) -> bool {
        let Some(space) = self.workspace_mut() else {
            return false;
        };
        let selected = space.selected.clone();
        if selected == tab || !space.tabs.iter().any(|other| other.id == tab) {
            return false;
        }
        let Some(from) = space.tabs.iter_mut().find(|other| other.id == selected) else {
            return false;
        };
        let Some(leaf) = from
            .tree
            .leaves()
            .into_iter()
            .find(|leaf| leaf.id == source)
            .cloned()
        else {
            return false;
        };
        let Some(rest) = remove_leaf(from.tree.clone(), source) else {
            return false;
        };
        if from.focus == source {
            from.focus = rest
                .leaves()
                .first()
                .map(|leaf| leaf.id.clone())
                .unwrap_or_default();
        }
        from.tree = rest;
        from.expanded = false;
        let Some(into) = space.tabs.iter_mut().find(|other| other.id == tab) else {
            return false;
        };
        into.tree = Node::Split {
            id: identity(),
            direction: Direction::Right,
            ratio: 0.5,
            first: Box::new(into.tree.clone()),
            second: Box::new(Node::Leaf(leaf)),
        };
        into.focus = source.into();
        into.expanded = false;
        space.selected = tab.into();
        true
    }

    /// Change only the focused leaf's attachment reference and end its chooser
    /// state. Names, cwd and the ordinary shell identity remain unchanged.
    /// The caller validates the session/socket reference before saving.
    pub fn attach(&mut self, attachment: Option<Attachment>) -> bool {
        let Some(pane) = self.pane_mut() else {
            return false;
        };
        pane.attachment = attachment;
        pane.empty = false;
        pane.view = None;
        true
    }

    /// End the focused leaf's chooser state or view without starting a process.
    fn open_terminal(&mut self) -> bool {
        let Some(pane) = self.pane_mut() else {
            return false;
        };
        pane.empty = false;
        pane.view = None;
        true
    }

    /// Clear the focused pane's contents and return it to the chooser.
    /// The pane identity and directory survive; no tmux session is stopped.
    pub fn detach_pane(&mut self) -> bool {
        let Some(pane) = self.pane_mut() else {
            return false;
        };
        if pane.empty {
            return false;
        }
        pane.attachment = None;
        pane.view = None;
        pane.empty = true;
        true
    }

    /// Remove the selected tab record and select the first remaining tab.
    /// No shell or attachment session is stopped by this model operation.
    pub fn close_tab(&mut self) -> bool {
        let Some(space) = self.workspace_mut() else {
            return false;
        };
        if space.tabs.is_empty() {
            return false;
        }
        let index = space
            .tabs
            .iter()
            .position(|tab| tab.id == space.selected)
            .unwrap_or(0);
        let id = space.tabs[index].id.clone();
        self.close_tab_id(&id)
    }

    /// Remove the current workspace's tab `id`. Closing the selected tab
    /// selects the first remaining one; closing another keeps the selection.
    pub fn close_tab_id(&mut self, id: &str) -> bool {
        let Some(space) = self.workspace_mut() else {
            return false;
        };
        let Some(index) = space.tabs.iter().position(|tab| tab.id == id) else {
            return false;
        };
        space.tabs.remove(index);
        if space.selected == id {
            space.selected = space
                .tabs
                .first()
                .map(|tab| tab.id.clone())
                .unwrap_or_default();
        }
        true
    }

    /// Pin or unpin the current workspace's tab `id`. Pinned tabs stay first:
    /// a tab pinned goes last among them, a tab unpinned first after them.
    pub fn set_tab_pinned(&mut self, id: &str, pinned: bool) -> bool {
        let Some(space) = self.workspace_mut() else {
            return false;
        };
        let Some(from) = space.tabs.iter().position(|tab| tab.id == id) else {
            return false;
        };
        if space.tabs[from].pinned == pinned {
            return false;
        }
        let mut tab = space.tabs.remove(from);
        tab.pinned = pinned;
        let to = space.tabs.iter().take_while(|tab| tab.pinned).count();
        space.tabs.insert(to, tab);
        true
    }

    /// Remove the focused pane record and collapse its split. Removing the last
    /// pane closes the tab; otherwise the first remaining leaf receives focus.
    pub fn close_pane(&mut self) -> bool {
        let Some(tab) = self.tab_mut() else {
            return false;
        };
        if let Some(tree) = remove_leaf(tab.tree.clone(), &tab.focus) {
            tab.focus = tree
                .leaves()
                .first()
                .map(|leaf| leaf.id.clone())
                .unwrap_or_default();
            tab.tree = tree;
            true
        } else {
            self.close_tab()
        }
    }

    /// Cycle pane focus in split order, wrapping at either end.
    /// Returns false when the selected workspace has no tab or focus is invalid.
    pub fn next_pane(&mut self, offset: isize) -> bool {
        let Some(tab) = self.tab_mut() else {
            return false;
        };
        let leaves = tab.tree.leaves();
        let Some(index) = leaves.iter().position(|leaf| leaf.id == tab.focus) else {
            return false;
        };
        let count = leaves.len() as isize;
        let next = (index as isize + offset.rem_euclid(count)).rem_euclid(count) as usize;
        tab.focus = leaves[next].id.clone();
        true
    }
}

fn find_leaf<'a>(node: &'a mut Node, id: &str) -> Option<&'a mut Node> {
    match node {
        Node::Leaf(leaf) if leaf.id == id => Some(node),
        Node::Leaf(_) => None,
        Node::Split { first, second, .. } => find_leaf(first, id).or_else(|| find_leaf(second, id)),
    }
}

impl Node {
    /// Put `pane` beside the leaf `target`, in a new split of equal halves
    /// with `target` first. False when the tree has no such leaf.
    pub fn split_at(&mut self, target: &str, direction: Direction, pane: Leaf) -> bool {
        let Some(target) = find_leaf(self, target) else {
            return false;
        };
        *target = Node::Split {
            id: identity(),
            direction,
            ratio: 0.5,
            first: Box::new(target.clone()),
            second: Box::new(Node::Leaf(pane)),
        };
        true
    }

    /// This tree without the leaf `target`: its sibling takes the place of
    /// their split. `None` when the tree was only that leaf.
    pub fn without_leaf(self, target: &str) -> Option<Node> {
        remove_leaf(self, target)
    }
}

fn remove_leaf(node: Node, target: &str) -> Option<Node> {
    match node {
        Node::Leaf(ref leaf) if leaf.id == target => None,
        Node::Leaf(_) => Some(node),
        Node::Split {
            id,
            direction,
            ratio,
            first,
            second,
        } => match (remove_leaf(*first, target), remove_leaf(*second, target)) {
            (None, other) | (other, None) => other,
            (Some(first), Some(second)) => Some(Node::Split {
                id,
                direction,
                ratio,
                first: Box::new(first),
                second: Box::new(second),
            }),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ViewKind;

    #[test]
    fn moving_panes_preserves_contents_and_collapses_the_old_parent() {
        let mut model = Layout::initial("/tmp".into());
        model.attach(Some(Attachment {
            remote_profile: None,
            session: "fixture".into(),
            source_socket: None,
        }));
        let source = model.pane().unwrap().id.clone();
        model.split(Direction::Right, "/tmp".into(), true);
        let destination = model.pane().unwrap().id.clone();
        assert!(model.show_view(
            &model.tab().unwrap().id.clone(),
            &destination,
            View::agent("fixture".into(), None),
        ));
        model.split(Direction::Below, "/tmp".into(), true);
        let third = model.pane().unwrap().id.clone();
        let original = model.clone();
        let contents: Vec<_> = original
            .tab()
            .unwrap()
            .tree
            .leaves()
            .into_iter()
            .cloned()
            .collect();
        for direction in [Direction::Right, Direction::Below] {
            for before in [false, true] {
                let mut moved = original.clone();
                assert!(moved.move_pane(&source, &destination, direction, before));
                let tab = moved.tab().unwrap();
                assert_eq!(tab.focus, source);
                assert_eq!(tab.tree.leaves().len(), 3);
                for leaf in &contents {
                    assert!(tab.tree.leaves().contains(&leaf));
                }
                let Node::Split { first, second, .. } = &tab.tree else {
                    panic!("outer split")
                };
                assert!(matches!(second.as_ref(), Node::Leaf(leaf) if leaf.id == third));
                let Node::Split {
                    direction: actual,
                    first,
                    second,
                    ..
                } = first.as_ref()
                else {
                    panic!("destination split")
                };
                assert_eq!(*actual, direction);
                assert_eq!(
                    first.leaves()[0].id,
                    if before { &source } else { &destination }.as_str()
                );
                assert_eq!(
                    second.leaves()[0].id,
                    if before { &destination } else { &source }.as_str()
                );
            }
        }
        assert!(!model.move_pane(&source, &source, Direction::Below, false));
        assert!(!model.move_pane("missing", &destination, Direction::Below, false));
        assert!(!model.move_pane(&source, "missing", Direction::Below, false));
        assert_eq!(model, original);
    }

    #[test]
    fn attachment_choices_keep_their_destination_and_refuse_changed_targets() {
        let mut model = Layout::initial("/tmp".into());
        let first = model.pane().unwrap().id.clone();
        let target = model.attachment_target().unwrap();
        let tab = model.tab().unwrap().clone();
        model.split(Direction::Right, "/tmp".into(), false);
        let second = model.pane().unwrap().id.clone();
        let attachment = Attachment {
            remote_profile: None,
            session: "work".into(),
            source_socket: Some("/tmp/source.sock".into()),
        };
        assert!(target.apply(&mut model, Some(attachment.clone())));
        assert_eq!(model.pane().unwrap().id, first);
        assert_eq!(model.tab().unwrap().name, tab.name);
        assert!(model.tab().unwrap().tree.leaves()[1].attachment.is_none());
        let changed = model.clone();
        assert!(!target.apply(&mut model, None));
        assert_eq!(model, changed);

        let target = model.attachment_target().unwrap();
        model.attach(Some(Attachment {
            remote_profile: None,
            source_socket: Some("/tmp/peer.sock".into()),
            ..attachment
        }));
        let changed = model.clone();
        assert!(!target.apply(&mut model, None));
        assert_eq!(model, changed);
        let target = model.attachment_target().unwrap();
        model.add_tab(None, "/tmp".into(), true);
        let changed = model.clone();
        assert!(!target.apply(&mut model, None));
        assert_eq!(model, changed);
        model.choose_tab(&tab.id);
        model.close_pane();
        let changed = model.clone();
        assert!(!target.apply(&mut model, None));
        assert_eq!(model, changed);
        assert_eq!(model.pane().unwrap().id, second);

        model.attach(Some(Attachment {
            remote_profile: None,
            session: "other".into(),
            source_socket: None,
        }));
        let target = model.attachment_target().unwrap();
        assert!(target.apply(&mut model, None));
        assert!(model.pane().unwrap().attachment.is_none());
        assert_eq!(model.pane().unwrap().id, second);
    }

    #[test]
    fn name_edit_normalizes_strips_controls_and_caps_at_80_chars() {
        let mut model = Layout::initial("/tmp".into());
        let edit = model.edit_workspace_name().unwrap();
        // Leading/trailing information separators (\u{1c}/\u{1f}) are trimmed,
        // interior C0/line-separator chars are stripped, and length caps at 80 scalar values.
        let long_input = format!("\u{1c} hé\u{0007}llo\u{2028} {}\u{1f}", "x".repeat(90));
        let expected = format!("héllo {}", "x".repeat(74));

        assert_eq!(edit.apply(&mut model, &long_input), RenameOutcome::Applied);
        assert_eq!(model.workspace().unwrap().name, expected);
        assert_eq!(model.workspace().unwrap().name.chars().count(), 80);
    }

    #[test]
    fn name_edit_returns_empty_on_blank_or_control_only_input() {
        let mut model = Layout::initial("/tmp".into());
        let original = model.workspace().unwrap().name.clone();
        let edit = model.edit_workspace_name().unwrap();

        for blank in ["", "   \t\n", "\u{1c}\u{1f}\u{0000}\u{2028}"] {
            assert_eq!(edit.apply(&mut model, blank), RenameOutcome::Empty);
            assert_eq!(model.workspace().unwrap().name, original);
        }
    }

    #[test]
    fn name_edit_returns_changed_when_selection_or_original_name_drifted() {
        let mut model = Layout::initial("/tmp".into());
        let ws_edit = model.edit_workspace_name().unwrap();
        let tab_edit = model.edit_tab_name().unwrap();

        // Peer renamed the tab before apply.
        assert!(model.rename_tab("Peer Tab"));
        assert_eq!(tab_edit.apply(&mut model, "Local"), RenameOutcome::Changed);
        assert_eq!(model.tab().unwrap().name, "Peer Tab");

        // Switching workspaces invalidates the captured workspace NameEdit.
        model.add_workspace("Second".into());
        assert_eq!(ws_edit.apply(&mut model, "Renamed"), RenameOutcome::Changed);
        assert_eq!(model.workspace().unwrap().name, "Second");
    }

    #[test]
    fn close_group_tabs_closes_only_unmodified_matching_swarm_tabs() {
        let mut model = Layout::initial("/tmp".into());
        let ws = model.workspace().unwrap().id.clone();
        let initial_tab = model.tab().unwrap().id.clone();
        let att = |session: &str, socket: &str| Attachment {
            remote_profile: None,
            session: session.into(),
            source_socket: Some(socket.into()),
        };

        // Unmodified swarm tab matching socket + sessions should close.
        assert!(model.add_group_tab(
            "sw-1".into(),
            att("lead", "/sock-a"),
            vec![
                att("coord", "/sock-a"),
                att("coder", "/sock-a"),
                att("rev", "/sock-a")
            ],
            "/".into(),
        ));
        let closable_id = model.tab().unwrap().id.clone();
        assert_eq!(model.tab().unwrap().tree.leaf_count(), 4);

        // Swarm tab that gained an extra local pane must be preserved.
        assert!(model.add_group_tab(
            "sw-1".into(),
            att("lead", "/sock-a"),
            vec![att("coder", "/sock-a")],
            "/".into(),
        ));
        let modified_id = model.tab().unwrap().id.clone();
        assert!(model.split(Direction::Right, "/".into(), true));

        // Pinned swarm tab must be preserved.
        assert!(model.add_group_tab(
            "sw-1".into(),
            att("lead", "/sock-a"),
            vec![att("coder", "/sock-a")],
            "/".into(),
        ));
        let pinned_id = model.tab().unwrap().id.clone();
        assert!(model.set_tab_pinned(&pinned_id, true));

        // Swarm tab from a different socket must be preserved.
        assert!(model.add_group_tab(
            "sw-1".into(),
            att("lead", "/sock-b"),
            vec![att("coder", "/sock-b")],
            "/".into(),
        ));
        let other_sock_id = model.tab().unwrap().id.clone();

        // Panes on another machine carry the profile that opens them: the
        // workspace's own closes, another profile's stays.
        model.workspaces[0].profile_id = Some("profile-a".into());
        let mut add_remote = |profile: &str| {
            let coder = Attachment {
                remote_profile: Some(profile.into()),
                session: "coder".into(),
                source_socket: None,
            };
            assert!(model.add_group_tab(
                "sw-1".into(),
                att("lead", "/sock-a"),
                vec![coder],
                "/".into(),
            ));
            model.tab().unwrap().id.clone()
        };
        let remote_id = add_remote("profile-a");
        let other_profile_id = add_remote("profile-b");

        assert!(model.close_group_tabs(&ws, "sw-1", "/sock-a", &["lead", "coord", "coder", "rev"]));
        let remaining: Vec<&str> = model
            .workspace()
            .unwrap()
            .tabs
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        assert!(!remaining.contains(&closable_id.as_str()));
        assert!(remaining.contains(&initial_tab.as_str()));
        assert!(remaining.contains(&modified_id.as_str()));
        assert!(remaining.contains(&pinned_id.as_str()));
        assert!(remaining.contains(&other_sock_id.as_str()));
        assert!(!remaining.contains(&remote_id.as_str()));
        assert!(remaining.contains(&other_profile_id.as_str()));
    }

    #[test]
    fn transfer_tab_moves_tab_clears_pinned_and_updates_selection() {
        let mut model = Layout::initial("/tmp".into());
        let ws1 = model.workspace().unwrap().id.clone();
        model.add_tab(Some("MoveMe".into()), "/tmp".into(), true);
        let moved_tab = model.tab().unwrap().id.clone();
        assert!(model.set_tab_pinned(&moved_tab, true));

        model.add_workspace("Dest".into());
        let ws2 = model.workspace().unwrap().id.clone();
        assert!(model.choose_workspace(&ws1));

        assert!(model.transfer_tab(&ws2));
        assert_eq!(model.workspace().unwrap().id, ws2);
        assert_eq!(model.tab().unwrap().id, moved_tab);
        assert!(!model.tab().unwrap().pinned);
        assert_eq!(model.workspaces[0].tabs.len(), 1);
    }

    #[test]
    fn transfer_tab_rejects_mismatched_profile_binding() {
        let mut model = Layout::initial("/tmp".into());
        let ws1 = model.workspace().unwrap().id.clone();
        model.add_workspace("Dest".into());
        let ws2 = model.workspace().unwrap().id.clone();
        model.workspaces[1].profile_id = Some("prof-other".into());
        assert!(model.choose_workspace(&ws1));

        assert!(!model.transfer_tab(&ws2));
        assert_eq!(model.workspace().unwrap().id, ws1);
        assert!(model.workspaces[1].tabs.is_empty());
    }

    #[test]
    fn transfer_tab_rejects_duplicate_connections_pane_in_destination() {
        let mut model = Layout::initial("/tmp".into());
        let ws1 = model.workspace().unwrap().id.clone();
        model.add_tab(Some("Conn1".into()), "/tmp".into(), true);
        let t1 = model.tab().unwrap().id.clone();
        let p1 = model.pane().unwrap().id.clone();
        assert!(model.show_view(&t1, &p1, View::of(ViewKind::Connections)));

        model.add_workspace("Dest".into());
        let ws2 = model.workspace().unwrap().id.clone();
        model.add_tab(Some("Conn2".into()), "/tmp".into(), true);
        let t2 = model.tab().unwrap().id.clone();
        let p2 = model.pane().unwrap().id.clone();
        assert!(model.show_view(&t2, &p2, View::of(ViewKind::Connections)));

        assert!(model.choose_workspace(&ws1));
        assert!(!model.transfer_tab(&ws2));
        assert_eq!(model.workspace().unwrap().id, ws1);
    }

    #[test]
    fn transfer_pane_moves_pane_into_other_tab_collapsing_split_and_refuses_single_pane_tab() {
        let mut model = Layout::initial("/tmp".into());
        let tab1 = model.tab().unwrap().id.clone();
        let only_pane = model.pane().unwrap().id.clone();
        model.add_tab(Some("Second".into()), "/tmp".into(), true);
        let tab2 = model.tab().unwrap().id.clone();

        // Refuses moving the last remaining pane out of a single-pane tab.
        assert!(model.choose_tab(&tab1));
        assert!(!model.transfer_pane(&only_pane, &tab2));

        // Split tab1, then transfer the second pane into tab2.
        assert!(model.split(Direction::Right, "/tmp".into(), true));
        let moved_pane = model.pane().unwrap().id.clone();
        assert!(model.transfer_pane(&moved_pane, &tab2));

        assert_eq!(model.tab().unwrap().id, tab2);
        assert_eq!(model.pane().unwrap().id, moved_pane);
        assert_eq!(model.tab().unwrap().tree.leaf_count(), 2);
        let source_tab = model
            .workspace()
            .unwrap()
            .tabs
            .iter()
            .find(|t| t.id == tab1)
            .unwrap();
        assert_eq!(source_tab.tree.leaf_count(), 1);
        assert_eq!(source_tab.focus, only_pane);
    }

    #[test]
    fn move_workspace_reorders_preserving_selection_and_leaves_no_ops_unchanged() {
        let mut model = Layout::initial("/tmp".into());
        let w1 = model.workspaces[0].id.clone();
        model.add_workspace("Two".into());
        let w2 = model.workspaces[1].id.clone();
        model.add_workspace("Three".into());
        let w3 = model.workspaces[2].id.clone();
        assert!(model.choose_workspace(&w2));
        let original = model.clone();

        assert!(!model.move_workspace(&w1, &w1, false));
        assert!(!model.move_workspace("missing", &w1, false));
        assert!(!model.move_workspace(&w1, "missing", true));
        assert!(!model.move_workspace(&w1, &w2, false));
        assert!(!model.move_workspace(&w2, &w1, true));
        assert_eq!(model, original);

        assert!(model.move_workspace(&w3, &w1, false));
        let order: Vec<&str> = model.workspaces.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(order, vec![w3.as_str(), w1.as_str(), w2.as_str()]);
        assert_eq!(model.selected, w2);
    }

    #[test]
    fn delete_workspace_refuses_non_empty_or_last_workspace_and_selects_first_remaining() {
        let mut model = Layout::initial("/tmp".into());
        let w1 = model.workspaces[0].id.clone();

        // Add a second workspace first so non-empty refusal is tested independently of last-workspace refusal.
        model.add_workspace("Middle".into());
        let w2 = model.workspaces[1].id.clone();
        assert!(model.choose_workspace(&w1));
        assert!(!model.delete_workspace());

        // Delete a third non-adjacent empty workspace and verify selection jumps to workspaces[0] (w1), not neighbour w2.
        model.add_workspace("Third".into());
        assert_eq!(model.workspaces.len(), 3);
        assert!(model.delete_workspace());
        assert_eq!(model.workspaces.len(), 2);
        assert_eq!(model.selected, w1);

        // Close tabs in w1 and delete w2 so w1 is the sole remaining empty workspace; deleting it is refused.
        assert!(model.close_tab());
        assert!(model.choose_workspace(&w2));
        assert!(model.delete_workspace());
        assert_eq!(model.workspaces.len(), 1);
        assert!(!model.delete_workspace());
    }

    #[test]
    fn set_tab_pinned_keeps_pinned_tabs_in_leading_prefix() {
        let mut model = Layout::initial("/tmp".into());
        let t1 = model.tab().unwrap().id.clone();
        model.add_tab(Some("Two".into()), "/tmp".into(), true);
        let t2 = model.tab().unwrap().id.clone();
        model.add_tab(Some("Three".into()), "/tmp".into(), true);
        let t3 = model.tab().unwrap().id.clone();

        assert!(model.set_tab_pinned(&t3, true));
        assert!(!model.set_tab_pinned(&t3, true));
        assert!(model.set_tab_pinned(&t2, true));
        let ids: Vec<&str> = model
            .workspace()
            .unwrap()
            .tabs
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        assert_eq!(ids, vec![t3.as_str(), t2.as_str(), t1.as_str()]);

        assert!(model.set_tab_pinned(&t3, false));
        let ids: Vec<&str> = model
            .workspace()
            .unwrap()
            .tabs
            .iter()
            .map(|t| t.id.as_str())
            .collect();
        assert_eq!(ids, vec![t2.as_str(), t3.as_str(), t1.as_str()]);
    }

    #[test]
    fn close_tab_id_keeps_selection_when_unselected_and_selects_first_remaining_when_selected() {
        let mut model = Layout::initial("/tmp".into());
        let t1 = model.tab().unwrap().id.clone();
        model.add_tab(Some("Two".into()), "/tmp".into(), true);
        let t2 = model.tab().unwrap().id.clone();
        model.add_tab(Some("Three".into()), "/tmp".into(), true);
        let t3 = model.tab().unwrap().id.clone();
        model.add_tab(Some("Four".into()), "/tmp".into(), true);
        let t4 = model.tab().unwrap().id.clone();

        // Closing unselected t2 preserves selection on t4.
        assert!(model.close_tab_id(&t2));
        assert_eq!(model.tab().unwrap().id, t4);

        // Closing selected t4 (at index 2, neighbour t3) jumps to first remaining tab t1.
        assert!(model.close_tab_id(&t4));
        assert_eq!(model.tab().unwrap().id, t1);
        assert_eq!(
            model
                .workspace()
                .unwrap()
                .tabs
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>(),
            vec![t1.as_str(), t3.as_str()]
        );
    }

    #[test]
    fn show_view_enforces_single_connections_pane_across_workspace_tabs() {
        let mut model = Layout::initial("/tmp".into());
        model.add_tab(Some("First".into()), "/tmp".into(), true);
        let tab1 = model.tab().unwrap().id.clone();
        let pane1 = model.pane().unwrap().id.clone();
        model.add_tab(Some("Second".into()), "/tmp".into(), true);
        let tab2 = model.tab().unwrap().id.clone();
        let pane2 = model.pane().unwrap().id.clone();

        assert!(model.choose_tab(&tab1));
        assert!(model.show_view(&tab1, &pane1, View::of(ViewKind::Connections)));
        assert!(model.choose_tab(&tab2));
        // A second Connections pane in another tab of the same workspace is refused
        // and leaves that target pane empty; other views still open there.
        assert!(!model.show_view(&tab2, &pane2, View::of(ViewKind::Connections)));
        let target = model.pane().unwrap();
        assert_eq!(target.id, pane2);
        assert!(target.empty);
        assert_eq!(target.view, None);

        let mut sheets = View::of(ViewKind::Reports);
        sheets.feed = Some(Feed::Sheets);
        assert!(model.show_view(&tab2, &pane2, sheets.clone()));
        assert_eq!(model.pane().unwrap().view, Some(sheets));
    }

    #[test]
    fn show_view_refuses_a_view_only_the_status_row_opens() {
        let mut model = Layout::initial("/tmp".into());
        model.split(Direction::Right, "/tmp".into(), true);
        let tab = model.tab().unwrap().id.clone();
        let pane = model.pane().unwrap().id.clone();
        assert!(model.pane().unwrap().empty);
        let mut waiting = View::of(ViewKind::Reports);
        assert!(!model.show_view(&tab, &pane, waiting.clone()));
        waiting.feed = Some(Feed::Plans);
        assert!(!model.show_view(&tab, &pane, waiting));
        assert!(!model.show_view(&tab, &pane, View::of(ViewKind::Policies)));
        assert!(model.pane().unwrap().empty);
    }

    #[test]
    fn next_workspace_wraps_around_three_workspaces_in_both_directions() {
        let mut model = Layout::initial("/tmp".into());
        let w1 = model.workspaces[0].id.clone();
        model.add_workspace("W2".into());
        let w2 = model.workspaces[1].id.clone();
        model.add_workspace("W3".into());
        let w3 = model.workspaces[2].id.clone();

        assert_eq!(model.selected, w3);
        assert!(model.next_workspace(1));
        assert_eq!(model.selected, w1);
        assert!(model.next_workspace(-1));
        assert_eq!(model.selected, w3);
        assert!(model.next_workspace(-1));
        assert_eq!(model.selected, w2);
    }

    #[test]
    fn next_tab_wraps_around_three_tabs_in_both_directions() {
        let mut model = Layout::initial("/tmp".into());
        let t1 = model.tab().unwrap().id.clone();
        model.add_tab(Some("T2".into()), "/tmp".into(), true);
        let t2 = model.tab().unwrap().id.clone();
        model.add_tab(Some("T3".into()), "/tmp".into(), true);
        let t3 = model.tab().unwrap().id.clone();

        assert_eq!(model.tab().unwrap().id, t3);
        assert!(model.next_tab(1));
        assert_eq!(model.tab().unwrap().id, t1);
        assert!(model.next_tab(-1));
        assert_eq!(model.tab().unwrap().id, t3);
        assert!(model.next_tab(-1));
        assert_eq!(model.tab().unwrap().id, t2);
    }

    #[test]
    fn next_pane_wraps_around_three_split_panes_in_both_directions() {
        let mut model = Layout::initial("/tmp".into());
        let p1 = model.pane().unwrap().id.clone();
        assert!(model.split(Direction::Right, "/tmp".into(), true));
        let p2 = model.pane().unwrap().id.clone();
        assert!(model.split(Direction::Below, "/tmp".into(), true));
        let p3 = model.pane().unwrap().id.clone();

        assert_eq!(model.pane().unwrap().id, p3);
        assert!(model.next_pane(1));
        assert_eq!(model.pane().unwrap().id, p1);
        assert!(model.next_pane(-1));
        assert_eq!(model.pane().unwrap().id, p3);
        assert!(model.next_pane(-1));
        assert_eq!(model.pane().unwrap().id, p2);
    }
}
