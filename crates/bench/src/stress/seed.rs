//! The stress test's library: workspaces of tabs, each tab a balanced tree of
//! terminal panes and one Reports pane, written to a fresh `layouts.db`
//! through the app's own store, so it passes the app's schema checks.
//!
//! Every terminal pane is bound to its own named session on the fixture's
//! private tmux server.

use std::path::Path;

use agent_interface_model::{
    Attachment, Direction, Layout, Leaf, Node, Tab, View, ViewKind, Workspace,
};
use agent_interface_store::Store;

/// What a terminal pane runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The `agent-output` generator with this activity.
    Generator(String),
    /// A plain shell.
    Shell,
}

impl Kind {
    pub fn name(&self) -> &str {
        match self {
            Kind::Generator(activity) => activity,
            Kind::Shell => "shell",
        }
    }
}

/// One terminal pane of the plan.
#[derive(Clone, Debug)]
pub struct Pane {
    pub workspace: usize,
    pub tab: usize,
    pub index: usize,
    pub leaf: String,
    pub session: String,
    pub kind: Kind,
}

/// One tab's Reports pane.
#[derive(Clone, Debug)]
pub struct Reports {
    pub workspace: usize,
    pub tab: usize,
    pub leaf: String,
}

/// The library the fixture writes, and the panes it binds.
pub struct Seeded {
    pub layout: Layout,
    pub panes: Vec<Pane>,
    pub reports: Vec<Reports>,
}

/// Sequential 12-digit hexadecimal identities, unique within the library.
struct Ids(u64);

impl Ids {
    fn next(&mut self) -> String {
        self.0 += 1;
        format!("{:012x}", self.0)
    }
}

/// Builds `workspaces` workspaces of `tabs` tabs, with `panes[i]` terminal
/// panes in tab i (counted across workspaces) and one Reports pane each.
/// Terminal panes are bound to sessions on `socket`, and run
/// `kinds[n % kinds.len()]` for the nth pane overall.
pub fn plan(
    workspaces: usize,
    tabs: usize,
    panes: &[usize],
    kinds: &[Kind],
    profile_id: &str,
    socket: &Path,
) -> Seeded {
    let mut ids = Ids(0);
    let mut planned = Vec::new();
    let mut reports = Vec::new();
    let mut spaces = Vec::new();
    for workspace in 0..workspaces {
        let mut tab_list = Vec::new();
        for tab in 0..tabs {
            let count = panes[workspace * tabs + tab];
            let mut leaves = Vec::new();
            for index in 0..count {
                let leaf = ids.next();
                let session = format!("w{workspace}-t{tab:02}-p{index}");
                planned.push(Pane {
                    workspace,
                    tab,
                    index,
                    leaf: leaf.clone(),
                    session: session.clone(),
                    kind: kinds[planned.len() % kinds.len()].clone(),
                });
                leaves.push(Leaf {
                    id: leaf,
                    attachment: Some(Attachment {
                        remote_profile: None,
                        session,
                        source_socket: Some(socket.to_string_lossy().into_owned()),
                    }),
                    cwd: None,
                    empty: false,
                    view: None,
                });
            }
            let report = ids.next();
            reports.push(Reports {
                workspace,
                tab,
                leaf: report.clone(),
            });
            leaves.push(Leaf {
                id: report,
                attachment: None,
                cwd: None,
                empty: false,
                view: Some(View {
                    kind: ViewKind::Reports,
                    agent: None,
                    section: None,
                    registration_id: None,
                    feed: Some(agent_interface_model::Feed::Documents),
                }),
            });
            let focus = leaves[0].id.clone();
            tab_list.push(Tab {
                id: ids.next(),
                name: format!("Tab {}", tab + 1),
                tree: tree(leaves, &mut ids, 0),
                focus,
                expanded: true,
                pinned: false,
            });
        }
        spaces.push(Workspace {
            id: ids.next(),
            name: format!("Workspace {}", workspace + 1),
            icon: None,
            symbol: None,
            profile_id: Some(profile_id.to_owned()),
            selected: tab_list[0].id.clone(),
            tabs: tab_list,
        });
    }
    Seeded {
        layout: Layout {
            selected: spaces[0].id.clone(),
            workspaces: spaces,
            show_agents: false,
            show_connections: true,
        },
        panes: planned,
        reports,
    }
}

/// A balanced tree of `leaves`, split side by side and then one above the
/// other, alternating with depth.
fn tree(mut leaves: Vec<Leaf>, ids: &mut Ids, depth: usize) -> Node {
    if leaves.len() == 1 {
        return Node::Leaf(leaves.remove(0));
    }
    let second = leaves.split_off(leaves.len().div_ceil(2));
    let ratio = leaves.len() as f64 / (leaves.len() + second.len()) as f64;
    Node::Split {
        id: ids.next(),
        direction: if depth.is_multiple_of(2) {
            Direction::Right
        } else {
            Direction::Below
        },
        ratio,
        first: Box::new(tree(leaves, ids, depth + 1)),
        second: Box::new(tree(second, ids, depth + 1)),
    }
}

/// Writes `layout` as the library in `directory`, which must not hold one.
pub fn write(directory: &Path, layout: &Layout) -> Result<(), String> {
    if directory.join("layouts.db").exists() {
        return Err(format!("{} already holds a library", directory.display()));
    }
    Store::open_or_create(directory).map_err(|error| error.to_string())?;
    let mut store = Store::open_existing_writable(directory).map_err(|error| error.to_string())?;
    let mut base = store.load().map_err(|error| error.to_string())?;
    let result = store
        .save(&mut base, layout)
        .map_err(|error| error.to_string())?;
    if result.conflict {
        return Err("the new library changed while it was written".into());
    }
    Ok(())
}

/// How many terminal panes each of `tabs` tabs gets so that the total stays
/// within `room`: `wanted` panes where room allows, otherwise as many as
/// fit, spread evenly, at least one per tab. `None` when not even one each
/// fits.
pub fn spread(tabs: usize, wanted: (usize, usize), room: u64) -> Option<Vec<usize>> {
    let room = usize::try_from(room).unwrap_or(usize::MAX);
    if room < tabs {
        return None;
    }
    // The wanted counts alternate between the low and the high end.
    let mut counts: Vec<usize> = (0..tabs)
        .map(|tab| if tab % 2 == 0 { wanted.1 } else { wanted.0 })
        .collect();
    let mut total: usize = counts.iter().sum();
    let mut tab = 0;
    while total > room {
        let largest = *counts.iter().max().expect("tabs");
        if counts[tab] == largest && largest > 1 {
            counts[tab] -= 1;
            total -= 1;
        }
        tab = (tab + 1) % tabs;
    }
    Some(counts)
}
