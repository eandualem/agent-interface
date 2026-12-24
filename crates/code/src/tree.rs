//! All files of a worktree as an arena-backed tree with flat visible rows for
//! `uniform_list`. Expanding, collapsing, revealing a path and applying
//! changes never walk the whole tree.

use std::{cmp::Ordering, collections::HashMap, path::Path, time::Duration};

use crate::{
    Until,
    changes::{ChangeStatus, ChangedFile},
    git::{self, ReadError, RunOptions},
};

/// Default per-command timeout for reading a worktree's file list.
pub const TIMEOUT: Duration = Duration::from_secs(15);

/// Opaque handle to a directory or file node inside a [`FileTree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(usize);

/// Change badge data attached to a file node in a [`FileTree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileChange {
    /// Kind of change relative to the worktree's base.
    pub status: ChangeStatus,
    /// Added line count, if available.
    pub added: Option<u64>,
    /// Removed line count, if available.
    pub removed: Option<u64>,
    /// Whether the file is binary or exceeds `git::BIG`.
    pub binary: bool,
}

/// One row currently visible in the tree's flat list for `uniform_list`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisibleRow<'a> {
    /// Stable node identifier within this [`FileTree`].
    pub id: NodeId,
    /// Single path segment name (directory or file name).
    pub name: &'a str,
    /// Full worktree-relative path using `/` separators.
    pub path: &'a str,
    /// Nesting depth (`0` for top-level entries).
    pub depth: u16,
    /// Whether this row is a directory.
    pub is_dir: bool,
    /// Whether this row is an expanded directory (`false` for files).
    pub expanded: bool,
    /// Whether this row is changed itself or is a folder containing changes.
    pub has_changes: bool,
    /// Per-file change details (`None` for directories or unchanged files).
    pub change: Option<FileChange>,
}

struct Node {
    parent: Option<NodeId>,
    name: String,
    path: String,
    depth: u16,
    kind: NodeKind,
}

enum NodeKind {
    Dir {
        children: Vec<NodeId>,
        expanded: bool,
        /// Number of visible rows inside this directory's subtree (0 when collapsed).
        visible_descendants: usize,
        /// Number of changed files inside this directory's subtree.
        changed_descendants: u32,
    },
    File {
        change: Option<FileChange>,
    },
}

impl NodeKind {
    /// Whether this is a file and is not marked deleted.
    fn is_live_file(&self) -> bool {
        let Self::File { change } = self else {
            return false;
        };
        change.is_none_or(|change| change.status != ChangeStatus::Deleted)
    }
}

/// Arena-backed file tree with incremental flat visible rows.
pub struct FileTree {
    nodes: Vec<Node>,
    visible: Vec<NodeId>,
    total_files: usize,
    total_dirs: usize,
    changed_files: Vec<NodeId>,
    changed_dirs: Vec<NodeId>,
}

impl Default for FileTree {
    fn default() -> Self {
        Self::from_paths(Vec::new())
    }
}

impl FileTree {
    /// Build a tree from worktree-relative `/`-separated file paths.
    ///
    /// Duplicate paths (for example unmerged index stages) are deduplicated and
    /// entries ending in `/` (nested repositories) are ignored. All
    /// subdirectories start collapsed; top-level entries are visible.
    pub fn from_paths(mut paths: Vec<String>) -> Self {
        paths.retain(|p| is_valid_tree_path(p));
        paths.sort_unstable();
        paths.dedup();

        let estimated_dirs = (paths.len() / 8).max(16);
        let mut nodes = Vec::with_capacity(paths.len() + estimated_dirs + 1);
        nodes.push(Node {
            parent: None,
            name: String::new(),
            path: String::new(),
            depth: 0,
            kind: NodeKind::Dir {
                children: Vec::new(),
                expanded: true,
                visible_descendants: 0,
                changed_descendants: 0,
            },
        });

        let mut dir_map: HashMap<String, NodeId> = HashMap::with_capacity(estimated_dirs);
        let mut last_parent_path = String::new();
        let mut last_parent_id = NodeId(0);
        let mut total_files = 0usize;
        let mut total_dirs = 0usize;

        for path in paths {
            let (parent_path, file_name) = match path.rsplit_once('/') {
                Some((dir, name)) => (dir, name),
                None => ("", path.as_str()),
            };
            let parent_id = if parent_path.is_empty() {
                NodeId(0)
            } else if parent_path == last_parent_path {
                last_parent_id
            } else {
                let pid = ensure_dir(&mut nodes, &mut dir_map, parent_path, &mut total_dirs);
                last_parent_path.clear();
                last_parent_path.push_str(parent_path);
                last_parent_id = pid;
                pid
            };

            let depth = if parent_id.0 == 0 {
                0
            } else {
                nodes[parent_id.0].depth.saturating_add(1)
            };
            let id = NodeId(nodes.len());
            let name = file_name.to_owned();
            nodes.push(Node {
                parent: Some(parent_id),
                name,
                path,
                depth,
                kind: NodeKind::File { change: None },
            });
            if let NodeKind::Dir { children, .. } = &mut nodes[parent_id.0].kind {
                children.push(id);
            }
            total_files += 1;
        }

        // Sort every directory's children: directories first, then files,
        // case-insensitive ASCII tie-broken by exact byte order.
        for idx in 0..nodes.len() {
            if !matches!(nodes[idx].kind, NodeKind::Dir { .. }) {
                continue;
            }
            let mut children = match &mut nodes[idx].kind {
                NodeKind::Dir { children, .. } => std::mem::take(children),
                NodeKind::File { .. } => unreachable!(),
            };
            children.sort_unstable_by(|a, b| cmp_nodes(&nodes[a.0], &nodes[b.0]));
            if let NodeKind::Dir { children: slot, .. } = &mut nodes[idx].kind {
                *slot = children;
            }
        }

        let visible = match &nodes[0].kind {
            NodeKind::Dir { children, .. } => children.clone(),
            NodeKind::File { .. } => Vec::new(),
        };
        if let NodeKind::Dir {
            visible_descendants,
            ..
        } = &mut nodes[0].kind
        {
            *visible_descendants = visible.len();
        }

        Self {
            nodes,
            visible,
            total_files,
            total_dirs,
            changed_files: Vec::new(),
            changed_dirs: Vec::new(),
        }
    }

    /// Total number of file nodes in the tree.
    pub fn total_files(&self) -> usize {
        self.total_files
    }

    /// Total number of directory nodes in the tree (excluding the synthetic root).
    pub fn total_dirs(&self) -> usize {
        self.total_dirs
    }

    /// The paths of all files that are not marked deleted, from the top down
    /// as the rows stand when every folder is open. One that is marked deleted
    /// can still be on disk: ignored, and no longer Git's.
    pub fn files(&self) -> impl Iterator<Item = &str> {
        let mut below = vec![NodeId(0)];
        std::iter::from_fn(move || {
            while let Some(id) = below.pop() {
                let node = &self.nodes[id.0];
                match &node.kind {
                    NodeKind::Dir { children, .. } => below.extend(children.iter().rev()),
                    file if file.is_live_file() => return Some(node.path.as_str()),
                    NodeKind::File { .. } => {}
                }
            }
            None
        })
    }

    /// Number of currently visible rows for `uniform_list`.
    pub fn visible_len(&self) -> usize {
        self.visible.len()
    }

    /// Borrow the visible row at `index` in O(1).
    pub fn visible_row(&self, index: usize) -> Option<VisibleRow<'_>> {
        let &id = self.visible.get(index)?;
        let node = &self.nodes[id.0];
        let (is_dir, expanded, has_changes, change) = match &node.kind {
            NodeKind::Dir {
                expanded,
                changed_descendants,
                ..
            } => (true, *expanded, *changed_descendants > 0, None),
            NodeKind::File { change } => (false, false, change.is_some(), *change),
        };
        Some(VisibleRow {
            id,
            name: &node.name,
            path: &node.path,
            depth: node.depth,
            is_dir,
            expanded,
            has_changes,
            change,
        })
    }

    /// Toggle the expanded state of the directory at `visible_index`.
    ///
    /// Returns `true` if the row was a directory and its state changed.
    /// Does not walk the whole tree.
    pub fn toggle_row(&mut self, visible_index: usize) -> bool {
        let Some(&id) = self.visible.get(visible_index) else {
            return false;
        };
        let target = match &self.nodes[id.0].kind {
            NodeKind::Dir { expanded, .. } => !*expanded,
            NodeKind::File { .. } => return false,
        };
        self.set_expanded_row(visible_index, target)
    }

    /// Set the expanded state of the directory at `visible_index`.
    ///
    /// Returns `true` if the directory state changed. Does not walk the whole tree.
    pub fn set_expanded_row(&mut self, visible_index: usize, target_expanded: bool) -> bool {
        let Some(&id) = self.visible.get(visible_index) else {
            return false;
        };
        let (currently_expanded, current_visible_descendants) = match &self.nodes[id.0].kind {
            NodeKind::Dir {
                expanded,
                visible_descendants,
                ..
            } => (*expanded, *visible_descendants),
            NodeKind::File { .. } => return false,
        };
        if currently_expanded == target_expanded {
            return false;
        }

        if !target_expanded {
            if let NodeKind::Dir {
                expanded,
                visible_descendants,
                ..
            } = &mut self.nodes[id.0].kind
            {
                *expanded = false;
                *visible_descendants = 0;
            }
            if current_visible_descendants > 0 {
                let start = visible_index + 1;
                self.visible
                    .drain(start..start + current_visible_descendants);
                self.adjust_ancestor_visible_counts(id, -(current_visible_descendants as isize));
            }
            return true;
        }

        if let NodeKind::Dir { expanded, .. } = &mut self.nodes[id.0].kind {
            *expanded = true;
        }
        let mut inserted = Vec::new();
        collect_expanded_subtree(&mut self.nodes, id, &mut inserted);
        let added = inserted.len();
        if let NodeKind::Dir {
            visible_descendants,
            ..
        } = &mut self.nodes[id.0].kind
        {
            *visible_descendants = added;
        }
        if added > 0 {
            let insert_at = visible_index + 1;
            self.visible.splice(insert_at..insert_at, inserted);
            self.adjust_ancestor_visible_counts(id, added as isize);
        }
        true
    }

    /// Locate a file or directory by worktree-relative `/`-separated path in
    /// O(depth * log(branching)), without walking the tree.
    pub fn find_path(&self, rel_path: &str) -> Option<NodeId> {
        self.find_node(rel_path, None)
    }

    /// Locate a file (never a directory) by worktree-relative `/`-separated path.
    pub fn find_file(&self, rel_path: &str) -> Option<NodeId> {
        self.find_node(rel_path, Some(false))
    }

    /// Locate a directory (never a file) by worktree-relative `/`-separated path.
    pub fn find_dir(&self, rel_path: &str) -> Option<NodeId> {
        self.find_node(rel_path, Some(true))
    }

    /// Whether `rel_path` exists in the tree as a file and is not marked deleted.
    pub fn has_live_file(&self, rel_path: &str) -> bool {
        self.find_file(rel_path)
            .is_some_and(|id| self.nodes[id.0].kind.is_live_file())
    }

    /// Expand the directory at `rel_path` if it exists. When the directory is
    /// currently visible, its expanded subtree is spliced into the flat visible
    /// list immediately; when an ancestor is collapsed, only its `expanded`
    /// flag is set so reopening that ancestor reveals it with accurate counts.
    /// Returns `true` if its state changed. Intended for replaying a sorted
    /// `BTreeSet<String>` of open folders without walking the whole tree.
    pub fn expand_dir(&mut self, rel_path: &str) -> bool {
        let Some(id) = self.find_dir(rel_path) else {
            return false;
        };
        if let Some(vis_idx) = self.visible_index_of(id) {
            return self.set_expanded_row(vis_idx, true);
        }
        if let NodeKind::Dir { expanded, .. } = &mut self.nodes[id.0].kind
            && !*expanded
        {
            *expanded = true;
            return true;
        }
        false
    }

    /// Collapse the directory at `rel_path` if it exists. When currently
    /// visible, its visible descendants are drained from the flat list; when an
    /// ancestor is collapsed, its `expanded` flag and `visible_descendants`
    /// count are cleared so reopening that ancestor keeps it collapsed. Returns
    /// `true` if its state changed.
    pub fn collapse_dir(&mut self, rel_path: &str) -> bool {
        let Some(id) = self.find_dir(rel_path) else {
            return false;
        };
        if let Some(vis_idx) = self.visible_index_of(id) {
            return self.set_expanded_row(vis_idx, false);
        }
        if let NodeKind::Dir {
            expanded,
            visible_descendants,
            ..
        } = &mut self.nodes[id.0].kind
            && *expanded
        {
            *expanded = false;
            *visible_descendants = 0;
            return true;
        }
        false
    }

    fn find_node(&self, rel_path: &str, want_dir: Option<bool>) -> Option<NodeId> {
        if rel_path.is_empty() {
            return None;
        }
        let mut cur = NodeId(0);
        let mut parts = rel_path.split('/').peekable();
        while let Some(seg) = parts.next() {
            if seg.is_empty() {
                return None;
            }
            if parts.peek().is_none() {
                return match want_dir {
                    Some(is_dir) => self.find_child(cur, seg, is_dir),
                    None => self
                        .find_child(cur, seg, false)
                        .or_else(|| self.find_child(cur, seg, true)),
                };
            }
            cur = self.find_child(cur, seg, true)?;
        }
        None
    }

    /// Expand every collapsed ancestor of `rel_path` and return its row index in
    /// the flat visible list. Does not walk the whole tree.
    pub fn reveal(&mut self, rel_path: &str) -> Option<usize> {
        let target = self.find_path(rel_path)?;
        let mut ancestors = Vec::new();
        let mut parent = self.nodes[target.0].parent;
        while let Some(pid) = parent {
            if pid.0 == 0 {
                break;
            }
            ancestors.push(pid);
            parent = self.nodes[pid.0].parent;
        }
        ancestors.reverse();
        for anc in ancestors {
            let needs_expand = matches!(
                self.nodes[anc.0].kind,
                NodeKind::Dir {
                    expanded: false,
                    ..
                }
            );
            if needs_expand {
                let vis_idx = self.visible_index_of(anc)?;
                self.set_expanded_row(vis_idx, true);
            }
        }
        self.visible_index_of(target)
    }

    /// Return the current row index of `id` in the flat visible list, or `None`
    /// if any ancestor directory is collapsed. Never descends into expanded
    /// sibling subtrees.
    pub fn visible_index_of(&self, id: NodeId) -> Option<usize> {
        if id.0 == 0 || id.0 >= self.nodes.len() {
            return None;
        }
        let mut steps: Vec<(NodeId, NodeId)> = Vec::new();
        let mut cur = id;
        while let Some(parent) = self.nodes[cur.0].parent {
            if let NodeKind::Dir { expanded, .. } = self.nodes[parent.0].kind {
                if !expanded {
                    return None;
                }
            } else {
                return None;
            }
            steps.push((parent, cur));
            if parent.0 == 0 {
                break;
            }
            cur = parent;
        }
        steps.reverse();

        let mut index = 0usize;
        for (step_idx, (parent, target_child)) in steps.iter().enumerate() {
            let NodeKind::Dir { children, .. } = &self.nodes[parent.0].kind else {
                return None;
            };
            let mut found = false;
            for &sib in children {
                if sib == *target_child {
                    found = true;
                    break;
                }
                index += 1 + self.node_visible_descendants(sib);
            }
            if !found {
                return None;
            }
            if step_idx + 1 < steps.len() {
                index += 1;
            }
        }
        Some(index)
    }

    /// Mark changed files and propagate change indicators to their ancestor
    /// folders in O((old_changed + new_changed) * depth), without walking the
    /// whole tree or rebuilding the flat visible list.
    pub fn apply_changes(&mut self, changes: &[ChangedFile]) {
        for old_file in self.changed_files.drain(..) {
            if let NodeKind::File { change } = &mut self.nodes[old_file.0].kind {
                *change = None;
            }
        }
        for old_dir in self.changed_dirs.drain(..) {
            if let NodeKind::Dir {
                changed_descendants,
                ..
            } = &mut self.nodes[old_dir.0].kind
            {
                *changed_descendants = 0;
            }
        }

        for item in changes {
            let file_change = FileChange {
                status: item.status,
                added: item.added,
                removed: item.removed,
                binary: item.binary,
            };
            if let Some(node_id) = self.find_file(&item.path) {
                if let NodeKind::File { change } = &mut self.nodes[node_id.0].kind {
                    *change = Some(file_change);
                    self.changed_files.push(node_id);
                }
                self.mark_ancestors_changed(self.nodes[node_id.0].parent);
            } else {
                // Deleted files may no longer appear in `ls-files`; still mark
                // the deepest existing ancestor folder so the tree shows a dot.
                let mut prefix = item.path.as_str();
                while let Some((dir, _)) = prefix.rsplit_once('/') {
                    if let Some(dir_id) = self.find_path(dir)
                        && matches!(self.nodes[dir_id.0].kind, NodeKind::Dir { .. })
                    {
                        self.mark_ancestors_changed(Some(dir_id));
                        break;
                    }
                    prefix = dir;
                }
            }
        }
    }

    fn mark_ancestors_changed(&mut self, mut current: Option<NodeId>) {
        while let Some(dir_id) = current {
            if dir_id.0 == 0 {
                break;
            }
            if let NodeKind::Dir {
                changed_descendants,
                ..
            } = &mut self.nodes[dir_id.0].kind
            {
                if *changed_descendants == 0 {
                    self.changed_dirs.push(dir_id);
                }
                *changed_descendants = changed_descendants.saturating_add(1);
            }
            current = self.nodes[dir_id.0].parent;
        }
    }

    fn node_visible_descendants(&self, id: NodeId) -> usize {
        match self.nodes[id.0].kind {
            NodeKind::Dir {
                visible_descendants,
                ..
            } => visible_descendants,
            NodeKind::File { .. } => 0,
        }
    }

    fn adjust_ancestor_visible_counts(&mut self, id: NodeId, delta: isize) {
        let mut parent = self.nodes[id.0].parent;
        while let Some(pid) = parent {
            if let NodeKind::Dir {
                visible_descendants,
                ..
            } = &mut self.nodes[pid.0].kind
            {
                *visible_descendants = visible_descendants.saturating_add_signed(delta);
            }
            parent = self.nodes[pid.0].parent;
        }
    }

    fn find_child(&self, parent: NodeId, name: &str, want_dir: bool) -> Option<NodeId> {
        let NodeKind::Dir { children, .. } = &self.nodes[parent.0].kind else {
            return None;
        };
        let pos = children
            .binary_search_by(|&child_id| {
                let child = &self.nodes[child_id.0];
                let child_is_dir = matches!(child.kind, NodeKind::Dir { .. });
                // Directories sort before files.
                want_dir
                    .cmp(&child_is_dir)
                    .then_with(|| cmp_names(&child.name, name))
            })
            .ok()?;
        Some(children[pos])
    }
}

/// Read all tracked and non-ignored untracked files of `worktree_top` via
/// `git ls-files -z --cached --others --exclude-standard` and build a [`FileTree`].
pub fn read(worktree_top: &Path, timeout: Duration, until: &Until) -> Result<FileTree, ReadError> {
    read_with_extra(worktree_top, &[], timeout, until)
}

/// Like [`read`], also merging `extra_paths` (for example deleted paths from
/// [`crate::changes::WorktreeChanges`], so staged deletions that `ls-files`
/// omits stand alongside unstaged deletions with `D` in All files) before
/// building the [`FileTree`].
pub fn read_with_extra(
    worktree_top: &Path,
    extra_paths: &[String],
    timeout: Duration,
    until: &Until,
) -> Result<FileTree, ReadError> {
    if until.is_cancelled() {
        return Err(ReadError::Unchanged);
    }
    if until.passed() {
        return Err(ReadError::TimedOut);
    }
    if !worktree_top.is_dir() {
        return Err(ReadError::Unchanged);
    }

    let has_repo_excludes = git::worktree_config(worktree_top, timeout, until)?.has_excludes_file;
    let global_excludes = (!has_repo_excludes)
        .then(|| git::global_excludes_file(until))
        .flatten();
    let ls_config = git::ls_excludes_config(has_repo_excludes, global_excludes.as_deref());

    let options = RunOptions {
        limit: None,
        timeout,
        work_tree: Some(worktree_top),
        config: &ls_config,
    };
    let args = ls_files_command_args();
    let output = git::run_status(worktree_top, &args, &options, until)?;
    if !output.success() {
        return Err(ReadError::Unchanged);
    }
    let mut paths = parse_ls_files(&output.stdout);
    paths.extend(extra_paths.iter().cloned());
    Ok(FileTree::from_paths(paths))
}

fn ls_files_command_args() -> [&'static str; 7] {
    [
        "-c",
        "core.fsmonitor=false",
        "ls-files",
        "-z",
        "--cached",
        "--others",
        "--exclude-standard",
    ]
}

fn parse_ls_files(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|&b| b == 0)
        .filter(|entry| !entry.is_empty())
        .map(|entry| String::from_utf8_lossy(entry).into_owned())
        .filter(|path| !path.ends_with('/'))
        .collect()
}

fn is_valid_tree_path(path: &str) -> bool {
    !path.is_empty()
        && !path.ends_with('/')
        && !path.starts_with('/')
        && path.split('/').all(|seg| !seg.is_empty())
}

fn ensure_dir(
    nodes: &mut Vec<Node>,
    dir_map: &mut HashMap<String, NodeId>,
    dir_path: &str,
    total_dirs: &mut usize,
) -> NodeId {
    if let Some(&id) = dir_map.get(dir_path) {
        return id;
    }
    let (parent_id, name, depth) = match dir_path.rsplit_once('/') {
        Some((parent_path, seg)) => {
            let pid = ensure_dir(nodes, dir_map, parent_path, total_dirs);
            let d = nodes[pid.0].depth.saturating_add(1);
            (pid, seg, d)
        }
        None => (NodeId(0), dir_path, 0),
    };
    let id = NodeId(nodes.len());
    nodes.push(Node {
        parent: Some(parent_id),
        name: name.to_owned(),
        path: dir_path.to_owned(),
        depth,
        kind: NodeKind::Dir {
            children: Vec::new(),
            expanded: false,
            visible_descendants: 0,
            changed_descendants: 0,
        },
    });
    if let NodeKind::Dir { children, .. } = &mut nodes[parent_id.0].kind {
        children.push(id);
    }
    dir_map.insert(dir_path.to_owned(), id);
    *total_dirs += 1;
    id
}

fn collect_expanded_subtree(nodes: &mut [Node], dir_id: NodeId, out: &mut Vec<NodeId>) -> usize {
    let children: Vec<NodeId> = match &nodes[dir_id.0].kind {
        NodeKind::Dir { children, .. } => children.clone(),
        NodeKind::File { .. } => return 0,
    };
    let mut count = 0usize;
    for child in children {
        out.push(child);
        count += 1;
        let is_expanded_dir = matches!(nodes[child.0].kind, NodeKind::Dir { expanded: true, .. });
        if is_expanded_dir {
            let sub = collect_expanded_subtree(nodes, child, out);
            if let NodeKind::Dir {
                visible_descendants,
                ..
            } = &mut nodes[child.0].kind
            {
                *visible_descendants = sub;
            }
            count += sub;
        }
    }
    count
}

fn cmp_nodes(a: &Node, b: &Node) -> Ordering {
    let a_is_dir = matches!(a.kind, NodeKind::Dir { .. });
    let b_is_dir = matches!(b.kind, NodeKind::Dir { .. });
    b_is_dir
        .cmp(&a_is_dir)
        .then_with(|| cmp_names(&a.name, &b.name))
}

fn cmp_names(a: &str, b: &str) -> Ordering {
    for (ab, bb) in a.bytes().zip(b.bytes()) {
        let ord = ab.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len()
        .cmp(&b.len())
        .then_with(|| a.as_bytes().cmp(b.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::fixtures::git as run_git;
    use std::{fs, time::Instant};

    fn later() -> Until {
        Until::new(Instant::now() + Duration::from_secs(20))
    }

    fn dfs_expected_visible(tree: &FileTree) -> Vec<NodeId> {
        fn walk(tree: &FileTree, id: NodeId, out: &mut Vec<NodeId>) {
            let NodeKind::Dir {
                children, expanded, ..
            } = &tree.nodes[id.0].kind
            else {
                return;
            };
            if !*expanded {
                return;
            }
            for &child in children {
                out.push(child);
                if matches!(
                    tree.nodes[child.0].kind,
                    NodeKind::Dir { expanded: true, .. }
                ) {
                    walk(tree, child, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(tree, NodeId(0), &mut out);
        out
    }

    #[test]
    fn builds_sorted_tree_and_keeps_visible_rows_exact_across_toggles_and_reveal() {
        let paths = vec![
            "README.md".into(),
            "src/main.rs".into(),
            "src/lib.rs".into(),
            "src/views/code.rs".into(),
            "src/views/code.rs".into(), // duplicate (unmerged stage)
            "crates/code/src/tree.rs".into(),
            "Cargo.toml".into(),
            "nested-repo/".into(), // nested repo filtered out
        ];
        let mut tree = FileTree::from_paths(paths);
        assert_eq!(tree.total_files(), 6);
        assert_eq!(tree.visible_len(), 4); // crates, src, Cargo.toml, README.md
        assert_eq!(tree.visible_row(0).unwrap().name, "crates");
        assert!(tree.visible_row(0).unwrap().is_dir);
        assert_eq!(tree.visible_row(1).unwrap().name, "src");
        assert_eq!(tree.visible_row(2).unwrap().name, "Cargo.toml");
        assert_eq!(tree.visible_row(3).unwrap().name, "README.md");
        assert_eq!(tree.visible, dfs_expected_visible(&tree));

        // Reveal deep file expands only its ancestors and returns its exact row.
        let row_idx = tree.reveal("src/views/code.rs").unwrap();
        let row = tree.visible_row(row_idx).unwrap();
        assert_eq!(row.path, "src/views/code.rs");
        assert_eq!(row.depth, 2);
        assert!(!row.is_dir);
        assert_eq!(tree.visible, dfs_expected_visible(&tree));

        // Collapsing `src` remembers `src/views` expanded state when reopened.
        let src_idx = tree
            .visible_index_of(tree.find_path("src").unwrap())
            .unwrap();
        assert!(tree.toggle_row(src_idx));
        assert_eq!(tree.visible_len(), 4);
        assert_eq!(tree.visible, dfs_expected_visible(&tree));
        assert_eq!(
            tree.visible_index_of(tree.find_path("src/views/code.rs").unwrap()),
            None
        );

        assert!(tree.toggle_row(src_idx));
        assert_eq!(tree.visible, dfs_expected_visible(&tree));
        assert_eq!(
            tree.visible_index_of(tree.find_path("src/views/code.rs").unwrap()),
            Some(row_idx)
        );
    }

    #[test]
    fn files_come_as_the_rows_stand_whether_folders_are_open_or_not() {
        let paths = ["b.rs", "A.rs", "src/z.rs", "src/in/a.rs", "docs/a.md"];
        let mut tree = FileTree::from_paths(paths.map(str::to_owned).to_vec());
        let closed: Vec<_> = tree.files().map(str::to_owned).collect();
        for folder in ["docs", "src", "src/in"] {
            assert!(tree.expand_dir(folder));
        }
        assert!(tree.files().eq(&closed));
        let rows = (0..tree.visible_len()).map(|row| tree.visible_row(row).unwrap());
        let files = rows.filter(|row| !row.is_dir).map(|row| row.path);
        assert!(files.eq(&closed));
    }

    #[test]
    fn apply_changes_marks_files_and_ancestors_and_clears_previous_marks() {
        let mut tree = FileTree::from_paths(vec![
            "a/b/one.rs".into(),
            "a/b/two.rs".into(),
            "c/three.rs".into(),
        ]);
        let changes1 = vec![
            ChangedFile {
                path: "a/b/one.rs".into(),
                from: None,
                status: ChangeStatus::Modified,
                added: Some(4),
                removed: Some(2),
                binary: false,
            },
            ChangedFile {
                path: "c/deleted.rs".into(),
                from: None,
                status: ChangeStatus::Deleted,
                added: Some(0),
                removed: Some(10),
                binary: false,
            },
        ];
        tree.apply_changes(&changes1);
        let a_idx = tree.reveal("a/b/one.rs").unwrap();
        assert!(tree.visible_row(a_idx).unwrap().has_changes);
        assert_eq!(
            tree.visible_row(a_idx).unwrap().change.unwrap().status,
            ChangeStatus::Modified
        );
        let a_dir = tree.visible_index_of(tree.find_path("a").unwrap()).unwrap();
        let c_dir = tree.visible_index_of(tree.find_path("c").unwrap()).unwrap();
        assert!(tree.visible_row(a_dir).unwrap().has_changes);
        assert!(
            tree.visible_row(c_dir).unwrap().has_changes,
            "folder holding a deleted file must still show change indicator"
        );

        // Re-applying with an empty list clears every prior file and directory mark.
        tree.apply_changes(&[]);
        assert!(!tree.visible_row(a_idx).unwrap().has_changes);
        assert!(!tree.visible_row(a_dir).unwrap().has_changes);
        assert!(!tree.visible_row(c_dir).unwrap().has_changes);
    }

    #[test]
    fn reads_real_repo_respecting_core_worktree_and_repo_excludes_file() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let dir = root.join("repo");
        let outside = root.join("outside");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("leak.txt"), "secret\n").unwrap();

        run_git(&dir, &["init", "-q"]);
        fs::write(dir.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        run_git(&dir, &["add", "-A"]);
        run_git(&dir, &["commit", "-qm", "init"]);
        fs::write(dir.join("new.txt"), "untracked\n").unwrap();
        fs::write(dir.join("ignored.custom"), "skip\n").unwrap();

        let repo_excludes = root.join("excludes");
        fs::write(&repo_excludes, "*.custom\n").unwrap();
        run_git(
            &dir,
            &[
                "config",
                "core.excludesFile",
                repo_excludes.to_str().unwrap(),
            ],
        );
        run_git(
            &dir,
            &["config", "core.worktree", outside.to_str().unwrap()],
        );

        let tree = read(&dir, TIMEOUT, &later()).unwrap();
        assert!(tree.find_path("src/lib.rs").is_some());
        assert!(tree.find_path("new.txt").is_some());
        assert!(tree.find_path("ignored.custom").is_none());
        assert!(tree.find_path("leak.txt").is_none());
    }

    #[test]
    fn ls_files_command_sets_fsmonitor_false_work_tree_and_no_git_dir() {
        use std::ffi::OsStr;
        let top = Path::new("/tmp/fake-wt");
        let args = ls_files_command_args();
        let opts = RunOptions {
            limit: None,
            timeout: TIMEOUT,
            work_tree: Some(top),
            config: &[],
        };
        let cmd = git::command_with_options(top, &args, &opts, true, &[]);
        let envs: HashMap<_, _> = cmd.get_envs().collect();
        assert_eq!(
            envs.get(OsStr::new("GIT_WORK_TREE")),
            Some(&Some(top.as_os_str()))
        );
        assert!(!envs.contains_key(OsStr::new("GIT_DIR")));
        let argv: Vec<_> = cmd.get_args().collect();
        assert!(argv.contains(&OsStr::new("core.fsmonitor=false")));
    }

    #[test]
    fn handles_fifty_thousand_files_and_toggles_cleanly() {
        let mut paths = Vec::with_capacity(50_000);
        for pkg in 0..50 {
            for module in 0..20 {
                for file in 0..50 {
                    paths.push(format!("pkg-{pkg:02}/mod-{module:02}/file-{file:02}.rs"));
                }
            }
        }
        let mut tree = FileTree::from_paths(paths);
        assert_eq!(tree.total_files(), 50_000);
        assert_eq!(tree.visible_len(), 50);

        let idx = tree.reveal("pkg-25/mod-10/file-42.rs").unwrap();
        assert_eq!(
            tree.visible_row(idx).unwrap().path,
            "pkg-25/mod-10/file-42.rs"
        );
        assert_eq!(tree.visible_len(), 50 + 20 + 50);
        assert_eq!(tree.visible, dfs_expected_visible(&tree));

        assert!(tree.toggle_row(25)); // collapse pkg-25
        assert_eq!(tree.visible_len(), 50);
        assert_eq!(tree.visible, dfs_expected_visible(&tree));
    }

    #[test]
    fn staged_and_unstaged_deletions_both_stand_in_tree_and_are_not_live_files() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().canonicalize().unwrap().join("repo");
        fs::create_dir_all(dir.join("src/sub")).unwrap();
        run_git(&dir, &["init", "-q", "-b", "main"]);
        fs::write(dir.join("src/keep.rs"), "pub fn keep() {}\n").unwrap();
        fs::write(dir.join("src/sub/staged_gone.rs"), "pub fn a() {}\n").unwrap();
        fs::write(dir.join("src/unstaged_gone.rs"), "pub fn b() {}\n").unwrap();
        fs::write(dir.join("local.env"), "KEY=1\n").unwrap();
        run_git(&dir, &["add", "-A"]);
        run_git(&dir, &["commit", "-qm", "init"]);

        // No longer Git's, but still on disk.
        fs::write(dir.join(".gitignore"), "local.env\n").unwrap();
        run_git(&dir, &["rm", "-q", "--cached", "local.env"]);
        run_git(&dir, &["rm", "-q", "src/sub/staged_gone.rs"]);
        fs::remove_file(dir.join("src/unstaged_gone.rs")).unwrap();

        let place = crate::place::find(&dir).unwrap();
        let repo = crate::repository::read(&place, &later()).unwrap();
        let wt = repo.worktrees.first().unwrap();
        let ch = crate::changes::read(&repo, wt, None, &later()).unwrap();

        let deleted: Vec<String> = ch
            .files
            .iter()
            .filter(|f| f.status == ChangeStatus::Deleted)
            .map(|f| f.path.clone())
            .collect();
        assert_eq!(deleted.len(), 3);

        let mut tree = read_with_extra(&dir, &deleted, TIMEOUT, &later()).unwrap();
        tree.apply_changes(&ch.files);

        // All deletions exist as file nodes with Deleted status, and none
        // counts as a live file (nor does a directory of the same path).
        let staged_idx = tree.reveal("src/sub/staged_gone.rs").unwrap();
        assert_eq!(
            tree.visible_row(staged_idx).unwrap().change.unwrap().status,
            ChangeStatus::Deleted
        );
        let unstaged_idx = tree.reveal("src/unstaged_gone.rs").unwrap();
        assert_eq!(
            tree.visible_row(unstaged_idx)
                .unwrap()
                .change
                .unwrap()
                .status,
            ChangeStatus::Deleted
        );
        assert!(tree.has_live_file("src/keep.rs"));
        assert!(!tree.has_live_file("src/sub/staged_gone.rs"));
        assert!(!tree.has_live_file("src/unstaged_gone.rs"));
        assert!(!tree.has_live_file("src"));
        assert!(!tree.has_live_file("src/sub"));
        let ignored = tree.reveal("local.env").unwrap();
        let change = tree.visible_row(ignored).unwrap().change.unwrap();
        assert_eq!(change.status, ChangeStatus::Deleted);
        assert!(dir.join("local.env").exists());
        assert!(tree.files().eq(["src/keep.rs", ".gitignore"]));
    }

    #[test]
    fn expand_dir_replays_sorted_open_folders_without_expanding_hidden_descendants() {
        let mut tree = FileTree::from_paths(vec![
            "a/b/c.rs".into(),
            "a-1/x.rs".into(),
            "d/e/f.rs".into(),
        ]);
        let mut open_dirs = std::collections::BTreeSet::new();
        open_dirs.insert("a".to_owned());
        open_dirs.insert("a/b".to_owned());
        // "d" is not open, so "d/e" stays hidden while recording its expanded flag.
        open_dirs.insert("d/e".to_owned());

        for dir in &open_dirs {
            tree.expand_dir(dir);
        }
        assert!(
            tree.visible_index_of(tree.find_file("a/b/c.rs").unwrap())
                .is_some()
        );
        assert!(
            tree.visible_index_of(tree.find_file("d/e/f.rs").unwrap())
                .is_none()
        );
        assert_eq!(tree.visible, dfs_expected_visible(&tree));

        // Opening the parent "d" reveals "d/e" already open with exact counts.
        assert!(tree.expand_dir("d"));
        let e_idx = tree
            .visible_index_of(tree.find_dir("d/e").unwrap())
            .unwrap();
        assert!(tree.visible_row(e_idx).unwrap().expanded);
        assert!(
            tree.visible_index_of(tree.find_file("d/e/f.rs").unwrap())
                .is_some()
        );
        assert_eq!(tree.visible, dfs_expected_visible(&tree));

        // Collapsing a hidden nested folder clears its expanded flag and count.
        assert!(tree.collapse_dir("a/b"));
        assert!(
            tree.visible_index_of(tree.find_file("a/b/c.rs").unwrap())
                .is_none()
        );
        assert!(tree.collapse_dir("d"));
        assert!(tree.collapse_dir("d/e"));
        assert!(!tree.collapse_dir("d/e"));
        assert!(tree.expand_dir("d"));
        let e_idx = tree
            .visible_index_of(tree.find_dir("d/e").unwrap())
            .unwrap();
        assert!(!tree.visible_row(e_idx).unwrap().expanded);
        assert!(
            tree.visible_index_of(tree.find_file("d/e/f.rs").unwrap())
                .is_none()
        );
        assert_eq!(tree.visible, dfs_expected_visible(&tree));
    }
}
