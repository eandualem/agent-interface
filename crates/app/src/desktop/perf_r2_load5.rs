//! Load 5 & Load 1 headless `--release` performance benchmarks:
//! - `perf_r2_load5_browser_reconcile`:
//!   - Primitive microbenchmarks (`leaf_index_from_layout`,
//!     `full_library_walk_and_pane_origin`) on a 5 ws x 20 tabs x 6 panes
//!     (600-leaf) layout with distinct workspace profiles and mixed view kinds.
//!   - Headless reconciliation state machine across cold, repeated-unchanged,
//!     tab-switch, and layout-mutation transitions counting actual index builds
//!     and full walks.
//!   - 240-agent / 24-swarm / 4-machine / 120-run bound roster updates
//!     (unchanged, one-agent, one-run, stage-only) with owned inputs
//!     preallocated outside timing, plus `agent_groups::tree` with populated
//!     review children.
//!   - 4-card `Runs::of` scan across 120 active + 32 finished runs.
//!   - `Access` untagged/tagged grouping hashing full ordered group and member
//!     memberships.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write as _,
    hint::black_box,
    time::Instant,
};

use agent_interface_core::{
    Attachment, Direction, Layout, Leaf, Node, Tab, View, ViewKind, Workspace,
};
use agent_interface_roster::{
    Snapshot, Swarm,
    profiles::{
        Identity,
        access::{Agent as AccessAgent, Mode as AccessMode, Overview, Role},
        runs::{Review as RunReview, Run, Runs},
    },
    swarm_integration::{Integration, MergeStep, Stage, Stall, StallCode},
};
use chrono::{TimeZone, Utc};
use serde_json::json;

use super::{
    LeafIndex,
    agent_groups::{self, MachineHeader, MachineIndex, Row, Started},
    agent_status::{AgentState, LiveAgents},
    swarm_stage,
    views::{bench_access_grouping, bench_access_grouping_timed},
};
use crate::{
    perf_r2_common::{emit_report, sha256_hex},
    roster::BoundRosterUpdate,
};

const VIEW_KINDS: [ViewKind; 7] = [
    ViewKind::Reports,
    ViewKind::Team,
    ViewKind::Usage,
    ViewKind::Activity,
    ViewKind::Artifacts,
    ViewKind::Connections,
    ViewKind::Access,
];

const WORKSPACE_PROFILES: [Option<&str>; 5] = [
    Some("5e7e55000438"),
    Some("5e7e55000439"),
    Some("5e7e5500043a"),
    Some("5e7e5500043b"),
    None,
];

fn balanced_tree(mut leaves: Vec<Leaf>, next_id: &mut u64, depth: usize) -> Node {
    if leaves.len() == 1 {
        return Node::Leaf(leaves.remove(0));
    }
    let second = leaves.split_off(leaves.len().div_ceil(2));
    *next_id += 1;
    Node::Split {
        id: format!("{:012x}", *next_id),
        direction: if depth.is_multiple_of(2) {
            Direction::Right
        } else {
            Direction::Below
        },
        ratio: 0.5,
        first: Box::new(balanced_tree(leaves, next_id, depth + 1)),
        second: Box::new(balanced_tree(second, next_id, depth + 1)),
    }
}

fn build_large_layout() -> (Layout, Vec<String>, Vec<String>) {
    let mut next_id = 0u64;
    let mut workspaces = Vec::with_capacity(5);
    let mut retained_views = Vec::with_capacity(100);
    let mut terminal_ids = Vec::with_capacity(500);
    for (ws, profile_id) in WORKSPACE_PROFILES.into_iter().enumerate() {
        let mut tabs = Vec::with_capacity(20);
        for tab in 0..20 {
            let mut leaves = Vec::with_capacity(6);
            for pane in 0..5 {
                next_id += 1;
                let id = format!("{next_id:012x}");
                terminal_ids.push(id.clone());
                leaves.push(Leaf {
                    id,
                    attachment: Some(Attachment {
                        remote_profile: profile_id.map(str::to_owned),
                        session: format!("w{ws}-t{tab:02}-p{pane}"),
                        source_socket: Some(format!("/tmp/perf-r2-tmux-w{ws}.sock")),
                    }),
                    cwd: Some(format!("/work/repo-w{ws}-t{tab:02}")),
                    empty: false,
                    view: None,
                });
            }
            next_id += 1;
            let view_id = format!("{next_id:012x}");
            retained_views.push(view_id.clone());
            let kind = VIEW_KINDS[(ws * 20 + tab) % VIEW_KINDS.len()];
            leaves.push(Leaf {
                id: view_id,
                attachment: None,
                cwd: None,
                empty: false,
                view: Some(View::of(kind)),
            });
            let focus = leaves[0].id.clone();
            next_id += 1;
            tabs.push(Tab {
                id: format!("{next_id:012x}"),
                name: format!("Tab {}", tab + 1),
                tree: balanced_tree(leaves, &mut next_id, 0),
                focus,
                expanded: true,
            });
        }
        next_id += 1;
        workspaces.push(Workspace {
            id: format!("{next_id:012x}"),
            name: format!("Workspace {}", ws + 1),
            icon: None,
            symbol: None,
            profile_id: profile_id.map(str::to_owned),
            selected: tabs[0].id.clone(),
            tabs,
        });
    }
    let layout = Layout {
        selected: workspaces[0].id.clone(),
        workspaces,
        show_agents: true,
    };
    (layout, retained_views, terminal_ids)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RetainedTerminal {
    profile_id: Option<String>,
    session: String,
    cwd: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct RetainedView {
    view: View,
    profile_id: Option<String>,
}

/// Headless mirror of `Browser::render()` revision-gated reconciliation:
/// retains live terminals, window choices, and non-Access views against the
/// layout using a single shared `LeafIndex` on structural mutations, drops
/// hidden `Access` views on selection-only switches without rebuilding
/// `LeafIndex`, updates hidden-pane cwds from that index, and counts actual
/// `LeafIndex::from_layout` builds and full library walks.
#[derive(Default)]
struct HeadlessReconciler {
    terminals: HashMap<String, RetainedTerminal>,
    window_choices: HashMap<String, (Option<String>, String, usize)>,
    views: HashMap<String, RetainedView>,
    structure_rev: Option<u64>,
    selection_rev: Option<u64>,
    index_builds: usize,
    full_walks: usize,
}

impl HeadlessReconciler {
    fn reconcile(&mut self, layout: &Layout, structure_rev: u64, selection_rev: u64) {
        let active_space = layout
            .workspaces
            .iter()
            .find(|s| s.id == layout.selected)
            .or_else(|| layout.workspaces.first())
            .expect("layout must have a workspace");
        let active_tab = active_space
            .tabs
            .iter()
            .find(|t| t.id == active_space.selected)
            .or_else(|| active_space.tabs.first())
            .expect("workspace must have a tab");

        let mut drawn = Vec::new();
        active_tab.tree.for_each_leaf(&mut |leaf| {
            drawn.push(leaf.clone());
        });
        let shown: Vec<(String, View)> = drawn
            .iter()
            .filter_map(|leaf| Some((leaf.id.clone(), leaf.view.clone()?)))
            .collect();

        if self.structure_rev != Some(structure_rev) {
            // Single shared LeafIndex on structural mutations handles retention
            // and hidden-terminal cwd updates without a separate full walk.
            self.index_builds += 1;
            let index = LeafIndex::from_layout(layout);
            self.window_choices.retain(|id, (profile, session, _)| {
                index.by_id.get(id.as_str()).is_some_and(|(space, leaf)| {
                    &space.profile_id == profile
                        && leaf
                            .attachment
                            .as_ref()
                            .is_some_and(|att| &att.session == session)
                })
            });
            self.terminals.retain(|id, term| {
                index.by_id.get(id.as_str()).is_some_and(|(space, leaf)| {
                    space.profile_id == term.profile_id
                        && leaf
                            .attachment
                            .as_ref()
                            .is_some_and(|att| att.session == term.session)
                })
            });
            self.views.retain(|id, held| {
                shown
                    .iter()
                    .any(|(leaf, view)| leaf == id && &held.view == view)
                    || (held.view.kind != ViewKind::Access && index.has_view(id, &held.view))
            });
            for (id, term) in &mut self.terminals {
                if let Some(&(_, leaf)) = index.by_id.get(id.as_str()) {
                    term.cwd = leaf.cwd.clone();
                }
            }
            drop(index);
            self.structure_rev = Some(structure_rev);
            self.selection_rev = Some(selection_rev);
        } else if self.selection_rev != Some(selection_rev) {
            self.views.retain(|id, held| {
                held.view.kind != ViewKind::Access
                    || shown
                        .iter()
                        .any(|(leaf, view)| leaf == id && &held.view == view)
            });
            self.selection_rev = Some(selection_rev);
        }

        // Every drawn leaf belongs to `active_space`; resolve profile once.
        let active_profile = active_space.profile_id.clone();
        for leaf in drawn.iter().filter(|l| l.view.is_none()) {
            let session = leaf
                .attachment
                .as_ref()
                .map(|a| a.session.clone())
                .unwrap_or_default();
            self.terminals
                .entry(leaf.id.clone())
                .or_insert_with(|| RetainedTerminal {
                    profile_id: active_profile.clone(),
                    session: session.clone(),
                    cwd: leaf.cwd.clone(),
                });
            self.window_choices
                .entry(leaf.id.clone())
                .or_insert_with(|| (active_profile.clone(), session, 0));
        }

        for (id, view) in shown {
            self.views.entry(id).or_insert_with(|| RetainedView {
                view,
                profile_id: active_profile.clone(),
            });
        }
    }

    fn state_digest(&self, layout: &Layout) -> String {
        let mut out = String::new();
        let active_ws = layout
            .workspaces
            .iter()
            .find(|s| s.id == layout.selected)
            .expect("selected workspace");
        let _ = writeln!(out, "sel:{}:{}", active_ws.id, active_ws.selected);
        let terms: BTreeMap<&str, &RetainedTerminal> = self
            .terminals
            .iter()
            .map(|(k, v)| (k.as_str(), v))
            .collect();
        for (id, t) in terms {
            let _ = writeln!(
                out,
                "T:{id}:{}:{}:{}",
                t.profile_id.as_deref().unwrap_or("-"),
                t.session,
                t.cwd.as_deref().unwrap_or("-")
            );
        }
        let views: BTreeMap<&str, &RetainedView> =
            self.views.iter().map(|(k, v)| (k.as_str(), v)).collect();
        for (id, v) in views {
            let _ = writeln!(
                out,
                "V:{id}:{:?}:{}",
                v.view.kind,
                v.profile_id.as_deref().unwrap_or("-")
            );
        }
        sha256_hex(out.as_bytes())
    }
}

fn test_origin() -> Identity {
    Identity {
        profile_id: "5e7e55000438".into(),
        installation_id: "5e7e5500043800000000000000000001".into(),
        lifecycle_id: "life-perf-r2".into(),
    }
}

fn build_bound_update(
    agent_delta: Option<(usize, &str)>,
    run_delta: Option<(usize, &str)>,
    stage_delta: Option<(usize, &str)>,
) -> BoundRosterUpdate {
    let states = ["busy", "idle", "waiting_for_human", "blocked", "offline"];
    let mut agent_items = Vec::with_capacity(240);
    for i in 0..240 {
        let state = match agent_delta {
            Some((idx, st)) if idx == i => st,
            _ => states[i % states.len()],
        };
        let machine_id = format!("5e7e55000438000{}", (i % 4) + 1);
        agent_items.push(json!({
            "name": format!("agent-{i:03}"),
            "registration_id": format!("a0{:030x}", i + 1),
            "state": state,
            "online": state != "offline",
            "state_source": "push",
            "state_since": 1_760_000_000.0 + (i as f64),
            "current_issue": if state == "busy" { json!(500 + (i % 40)) } else { serde_json::Value::Null },
            "reason": if state == "waiting_for_human" { json!("review") } else { serde_json::Value::Null },
            "background": {"running": i % 3, "queued": (i / 2) % 2},
            "dir": format!("/work/repo-{}", i % 12),
            "machine": {"id": machine_id, "name": format!("node-{}", i % 4)},
            "queued": i % 2,
        }));
    }
    let stages = [
        "developing",
        "queued",
        "merging",
        "pr_open",
        "merged",
        "stalled",
    ];
    let mut swarm_items = Vec::with_capacity(24);
    for s in 0..24 {
        let init = (s * 6) % 240;
        let members: Vec<String> = (1..=4)
            .map(|o| format!("agent-{:03}", (init + o) % 240))
            .collect();
        let stage = match stage_delta {
            Some((idx, st)) if idx == s => st,
            _ => stages[s % stages.len()],
        };
        swarm_items.push(json!({
            "name": format!("swarm-{s:02}"),
            "status": "active",
            "initiator": format!("agent-{init:03}"),
            "coordinator": members[0],
            "members": members,
            "integration": {
                "stage": stage,
                "since": "2026-12-01T00:00:00Z",
                "limit_seconds": 1800,
                "queue_position": if stage == "queued" { json!(2) } else { serde_json::Value::Null },
                "step": if stage == "merging" { json!("final_tests") } else { serde_json::Value::Null },
                "stall": if stage == "stalled" { json!({"code": "tests_failed", "detail": "flaky"}) } else { serde_json::Value::Null },
            }
        }));
    }
    let services_json = json!({
        "machines": [
            {"id": "5e7e550004380001", "name": "node-0", "home": true, "state": "online"},
            {"id": "5e7e550004380002", "name": "node-1", "home": false, "state": "online"},
            {"id": "5e7e550004380003", "name": "node-2", "home": false, "state": "online"},
            {"id": "5e7e550004380004", "name": "node-3", "home": false, "state": "offline", "last_seen": "2026-12-01T00:00:00Z"},
        ]
    });
    let active_runs: Vec<Run> = (0usize..120)
        .map(|r| {
            let run_id = format!("b0{:030x}", r + 1);
            let a = r % 240;
            let state = match run_delta {
                Some((idx, st)) if idx == r => st,
                _ if r.is_multiple_of(3) => "queued",
                _ => "running",
            };
            Run {
                run_id: run_id.clone(),
                agent_id: Some(format!("a0{:030x}", a + 1)),
                agent: Some(format!("agent-{a:03}")),
                kind: if r.is_multiple_of(2) {
                    "review"
                } else {
                    "test"
                }
                .into(),
                label: format!("run-{r}"),
                state: state.into(),
                waiting_on: None,
                queued_at: Some("2026-12-01T00:00:00Z".into()),
                started_at: Some("2026-12-01T00:01:00Z".into()),
                finished_at: None,
                exit_code: None,
                progress: Some(state.into()),
                session: Some(format!("run-{run_id}")),
                review: r.is_multiple_of(2).then(|| RunReview {
                    runtime: Some("codex".into()),
                    model: Some("gpt-6.2-sol".into()),
                    effort: Some("high".into()),
                }),
            }
        })
        .collect();
    let finished_runs: Vec<Run> = (0..32)
        .map(|r| {
            let run_id = format!("b1{:030x}", r + 1);
            let a = r % 240;
            Run {
                run_id,
                agent_id: Some(format!("a0{:030x}", a + 1)),
                agent: Some(format!("agent-{a:03}")),
                kind: "review".into(),
                label: format!("finished-{r}"),
                state: "finished".into(),
                waiting_on: None,
                queued_at: Some("2026-12-01T00:00:00Z".into()),
                started_at: Some("2026-12-01T00:01:00Z".into()),
                finished_at: Some("2026-12-01T00:05:00Z".into()),
                exit_code: Some(0),
                progress: None,
                session: None,
                review: None,
            }
        })
        .collect();

    let agents_bytes = serde_json::to_vec(&json!({"items": agent_items})).unwrap();
    let swarms_bytes = serde_json::to_vec(&json!({"items": swarm_items})).unwrap();
    let services_bytes = serde_json::to_vec(&services_json).unwrap();
    let mut snapshot = Snapshot::default();
    snapshot.update(&agents_bytes);
    snapshot.update_swarms(Some(&swarms_bytes));
    snapshot.update_machines(Some(&services_bytes));
    BoundRosterUpdate {
        identity: test_origin(),
        snapshot,
        runs: Runs::new(active_runs, finished_runs, false),
        error: None,
    }
}

fn drawn_roster_digest(live: &LiveAgents) -> String {
    let fixed_now = Utc.with_ymd_and_hms(2026, 12, 4, 12, 0, 0).unwrap();
    let fixed_epoch = fixed_now.timestamp() as f64;
    let mut out = String::new();
    for i in 0..240 {
        let name = format!("agent-{i:03}");
        let st = live.get(&name);
        let reviews = live.activity(&name).map_or(0, |a| a.reviews.len());
        let _ = writeln!(
            out,
            "A:{name}:{:?}:{}:{}:{:?}:{:?}:{:?}:{}:{reviews}",
            st.state, st.online, st.label, st.line, st.reason, st.since, st.stale
        );
    }
    let swarms = live.swarms();
    assert_eq!(swarms.len(), 24);
    for swarm in &swarms {
        let stage_label = swarm
            .integration
            .as_ref()
            .map(|stage| swarm_stage::label(stage, fixed_now))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "S:{}:{}:{}:{}",
            swarm.name,
            swarm.initiator,
            swarm.members.join(","),
            stage_label
        );
    }
    let (machines, machines_read) = live.machines();
    assert_eq!(machines.len(), 4);
    assert!(machines_read);
    let m_idx = MachineIndex::new(&machines);
    for i in 0..4 {
        let name = format!("agent-{i:03}");
        let m = live.machine(&name);
        let tag = m_idx.tag(Some("5e7e550004380001"), machines_read, m.as_ref());
        let tag_desc = tag
            .map(|h| {
                format!(
                    "{}:{}:{}",
                    h.name,
                    h.presence.label_at(fixed_epoch),
                    h.presence.attention()
                )
            })
            .unwrap_or_else(|| "local".into());
        let _ = writeln!(out, "M:{name}:{tag_desc}");
    }
    sha256_hex(out.as_bytes())
}

fn build_access_overview(tagged: bool) -> Overview {
    let mut swarms = Vec::with_capacity(24);
    let mut swarm_of_idx: HashMap<usize, String> = HashMap::new();
    for s in 0..24 {
        let name = format!("swarm-{s:02}");
        let init = (s * 6) % 240;
        let members: Vec<String> = (1..=4)
            .map(|o| {
                let m = (init + o) % 240;
                swarm_of_idx.insert(m, name.clone());
                format!("agent-{m:03}")
            })
            .collect();
        swarms.push(Swarm {
            name,
            initiator: format!("agent-{init:03}"),
            members,
            integration: Some(Integration {
                stage: match s % 6 {
                    0 => Stage::Developing,
                    1 => Stage::Queued,
                    2 => Stage::Merging,
                    3 => Stage::PrOpen,
                    4 => Stage::Merged,
                    _ => Stage::Stalled,
                },
                since: Some("2026-12-01T00:00:00Z".into()),
                limit_seconds: Some(1800),
                queue_position: (s % 6 == 1).then_some(2),
                step: (s % 6 == 2).then_some(MergeStep::FinalTests),
                stall: (s % 6 == 5).then(|| Stall {
                    code: Some(StallCode::TestsFailed),
                    detail: "flaky".into(),
                }),
            }),
        });
    }
    let agents: Vec<AccessAgent> = (0usize..240)
        .map(|i| {
            let role = if i == 0 {
                Some(Role::Orchestrator)
            } else if i.is_multiple_of(12) {
                Some(Role::Coordinator)
            } else if swarm_of_idx.contains_key(&i) {
                Some(Role::SwarmMember)
            } else {
                Some(Role::Main)
            };
            let tags = if tagged {
                swarm_of_idx
                    .get(&i)
                    .map(|s| vec![format!("swarm:{s}")])
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            AccessAgent {
                name: format!("agent-{i:03}"),
                repo: format!("owner/repo-{}", i % 12),
                tags,
                machine: None,
                role,
                superior: None,
                mode: AccessMode::Sandboxed,
                grants: Vec::new(),
                ceiling: Vec::new(),
                reach: Default::default(),
            }
        })
        .collect();
    Overview { agents, swarms }
}

#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load5_browser_reconcile() {
    let (layout, retained_views, terminal_ids) = build_large_layout();
    assert_eq!(retained_views.len(), 100);
    assert_eq!(terminal_ids.len(), 500);
    let warmups = 2;
    let runs = 10;

    // 1. Primitive: LeafIndex::from_layout with full association oracle.
    let mut leaf_index_ms = Vec::with_capacity(runs);
    let mut total_leaves = 0usize;
    let mut leaf_index_sha = String::new();
    for iter in 0..(warmups + runs) {
        let t0 = Instant::now();
        for _ in 0..200 {
            let idx = LeafIndex::from_layout(&layout);
            total_leaves = black_box(idx.by_id.len());
            if iter == 0 && leaf_index_sha.is_empty() {
                let mut assoc: Vec<String> = idx
                    .by_id
                    .iter()
                    .map(|(&id, &(space, leaf))| {
                        let kind = leaf
                            .view
                            .as_ref()
                            .map(|v| format!("V:{:?}", v.kind))
                            .unwrap_or_else(|| {
                                format!(
                                    "T:{}",
                                    leaf.attachment.as_ref().map_or("", |a| a.session.as_str())
                                )
                            });
                        format!(
                            "{id}:{}:{}:{kind}",
                            space.id,
                            space.profile_id.as_deref().unwrap_or("-")
                        )
                    })
                    .collect();
                assoc.sort_unstable();
                leaf_index_sha = sha256_hex(assoc.join("\n").as_bytes());
            }
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0 / 200.0;
        if iter >= warmups {
            leaf_index_ms.push(ms);
        }
    }
    assert_eq!(total_leaves, 600);
    emit_report(
        "perf_r2_load5_browser_reconcile/leaf_index_from_layout",
        warmups,
        &leaf_index_ms,
        json!({"workspaces": 5, "tabs": 100, "leaves": 600, "indexed_views": total_leaves, "sha256": leaf_index_sha}),
    );

    // 2. Primitive: Full-library walk + workspace_for_pane scan over 100 retained views.
    let mut walk_ms = Vec::with_capacity(runs);
    let mut found_views = 0usize;
    let mut walk_sha = String::new();
    for iter in 0..(warmups + runs) {
        let t0 = Instant::now();
        for _ in 0..50 {
            let mut visited = 0usize;
            for space in &layout.workspaces {
                for tab in &space.tabs {
                    tab.tree.for_each_leaf(&mut |_leaf| {
                        visited += 1;
                    });
                }
            }
            let mut matched = 0usize;
            for id in &retained_views {
                if layout.workspace_for_pane(id).is_some() {
                    matched += 1;
                }
            }
            found_views = black_box(visited + matched);
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0 / 50.0;
        if iter == 0 {
            let resolved: Vec<String> = retained_views
                .iter()
                .map(|id| {
                    let ws = layout.workspace_for_pane(id);
                    format!(
                        "{id}:{}:{}",
                        ws.map_or("", |s| s.id.as_str()),
                        ws.and_then(|s| s.profile_id.as_deref()).unwrap_or("-")
                    )
                })
                .collect();
            walk_sha = sha256_hex(resolved.join(",").as_bytes());
        }
        if iter >= warmups {
            walk_ms.push(ms);
        }
    }
    emit_report(
        "perf_r2_load5_browser_reconcile/full_library_walk_and_pane_origin",
        warmups,
        &walk_ms,
        json!({"leaves": 600, "retained_views": retained_views.len(), "checksum": found_views, "sha256": walk_sha}),
    );

    // 3. Headless reconciliation workflow across cold, repeated_unchanged, tab_switch, layout_mutation.
    {
        // Pre-seed a realistic session where all 100 tabs were visited once so
        // retained terminals and non-Access views are resident.
        let mut seeded_layout = layout.clone();
        let mut seeded_reconciler = HeadlessReconciler::default();
        let seeded_structure_rev = 1u64;
        let mut seeded_selection_rev = 1u64;
        for ws_idx in 0..seeded_layout.workspaces.len() {
            let ws_id = seeded_layout.workspaces[ws_idx].id.clone();
            seeded_layout.selected = ws_id;
            let tab_ids: Vec<String> = seeded_layout.workspaces[ws_idx]
                .tabs
                .iter()
                .map(|t| t.id.clone())
                .collect();
            for tab_id in tab_ids {
                seeded_layout.workspaces[ws_idx].selected = tab_id;
                seeded_selection_rev += 1;
                seeded_reconciler.reconcile(
                    &seeded_layout,
                    seeded_structure_rev,
                    seeded_selection_rev,
                );
            }
        }
        seeded_layout.selected = seeded_layout.workspaces[0].id.clone();
        seeded_layout.workspaces[0].selected = seeded_layout.workspaces[0].tabs[0].id.clone();
        seeded_selection_rev += 1;
        seeded_reconciler.reconcile(&seeded_layout, seeded_structure_rev, seeded_selection_rev);
        // 500 terminals retained; hidden Access views dropped, non-Access views retained.
        let expected_non_access = (0..100)
            .filter(|&i| VIEW_KINDS[i % VIEW_KINDS.len()] != ViewKind::Access)
            .count();
        assert_eq!(seeded_reconciler.terminals.len(), 500);
        assert_eq!(seeded_reconciler.views.len(), expected_non_access);

        // 3a. Cold single reconcile on fresh reconciler.
        let mut cold_samples = Vec::with_capacity(runs);
        let mut cold_sha = String::new();
        let mut cold_builds = 0usize;
        let mut cold_walks = 0usize;
        for iter in 0..(warmups + runs) {
            let mut rec = HeadlessReconciler::default();
            let t0 = Instant::now();
            rec.reconcile(&layout, 1, 1);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(rec.terminals.len(), 5);
            assert_eq!(rec.views.len(), 1);
            cold_builds = rec.index_builds;
            cold_walks = rec.full_walks;
            if iter == 0 {
                cold_sha = rec.state_digest(&layout);
            }
            if iter >= warmups {
                cold_samples.push(ms);
            }
        }
        emit_report(
            "perf_r2_load5_browser_reconcile/reconcile_cold",
            warmups,
            &cold_samples,
            json!({
                "index_builds": cold_builds,
                "full_walks": cold_walks,
                "retained_terminals": 5,
                "retained_views": 1,
                "sha256": cold_sha,
            }),
        );

        // 3b. Repeated unchanged frames (100 frames on seeded 500-terminal reconciler).
        let mut unchanged_samples = Vec::with_capacity(runs);
        let mut unchanged_builds = 0usize;
        let mut unchanged_walks = 0usize;
        let unchanged_sha = seeded_reconciler.state_digest(&seeded_layout);
        for iter in 0..(warmups + runs) {
            seeded_reconciler.index_builds = 0;
            seeded_reconciler.full_walks = 0;
            let t0 = Instant::now();
            for _ in 0..100 {
                seeded_reconciler.reconcile(
                    &seeded_layout,
                    seeded_structure_rev,
                    seeded_selection_rev,
                );
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0 / 100.0;
            unchanged_builds = seeded_reconciler.index_builds;
            unchanged_walks = seeded_reconciler.full_walks;
            assert_eq!(
                seeded_reconciler.state_digest(&seeded_layout),
                unchanged_sha
            );
            if iter >= warmups {
                unchanged_samples.push(ms);
            }
        }
        emit_report(
            "perf_r2_load5_browser_reconcile/reconcile_repeated_unchanged",
            warmups,
            &unchanged_samples,
            json!({
                "frames": 100,
                "index_builds": unchanged_builds,
                "full_walks": unchanged_walks,
                "retained_terminals": seeded_reconciler.terminals.len(),
                "retained_views": seeded_reconciler.views.len(),
                "sha256": unchanged_sha,
            }),
        );

        // 3c. Tab switch across workspaces (20 switches).
        let mut switch_samples = Vec::with_capacity(runs);
        let mut switch_builds = 0usize;
        let mut switch_walks = 0usize;
        let mut switch_sha = String::new();
        for iter in 0..(warmups + runs) {
            let mut l = seeded_layout.clone();
            seeded_reconciler.index_builds = 0;
            seeded_reconciler.full_walks = 0;
            let mut transcript = String::new();
            let t0 = Instant::now();
            for step in 0..20usize {
                let ws_idx = step % l.workspaces.len();
                let tab_idx = (step * 3) % l.workspaces[ws_idx].tabs.len();
                l.selected = l.workspaces[ws_idx].id.clone();
                l.workspaces[ws_idx].selected = l.workspaces[ws_idx].tabs[tab_idx].id.clone();
                seeded_selection_rev += 1;
                seeded_reconciler.reconcile(&l, seeded_structure_rev, seeded_selection_rev);
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0 / 20.0;
            switch_builds = seeded_reconciler.index_builds;
            switch_walks = seeded_reconciler.full_walks;
            if iter == 0 {
                let _ = writeln!(transcript, "{}", seeded_reconciler.state_digest(&l));
                switch_sha = sha256_hex(transcript.as_bytes());
            }
            if iter >= warmups {
                switch_samples.push(ms);
            }
        }
        emit_report(
            "perf_r2_load5_browser_reconcile/reconcile_tab_switch",
            warmups,
            &switch_samples,
            json!({
                "switches": 20,
                "index_builds": switch_builds,
                "full_walks": switch_walks,
                "retained_terminals": seeded_reconciler.terminals.len(),
                "sha256": switch_sha,
            }),
        );

        // 3d. Layout mutation (toggle cwd + remove/re-add a tab leaf across 20 mutations).
        let mut mut_samples = Vec::with_capacity(runs);
        let mut mut_builds = 0usize;
        let mut mut_walks = 0usize;
        let mut mut_sha = String::new();
        for iter in 0..(warmups + runs) {
            let mut l = seeded_layout.clone();
            let mut rec = HeadlessReconciler::default();
            let mut struct_rev = 1u64;
            let mut sel_rev = 1u64;
            rec.reconcile(&l, struct_rev, sel_rev);
            rec.index_builds = 0;
            rec.full_walks = 0;
            let t0 = Instant::now();
            for step in 0..20usize {
                // Mutate cwd on active tab's first leaf and flip selected workspace.
                let ws_idx = step % l.workspaces.len();
                l.selected = l.workspaces[ws_idx].id.clone();
                let new_cwd = format!("/work/mutated-step-{step}");
                let first_leaf = &mut l.workspaces[ws_idx].tabs[0].tree;
                if let Node::Split { first, .. } = first_leaf {
                    mutate_first_leaf_cwd(first, new_cwd);
                }
                struct_rev += 1;
                sel_rev += 1;
                rec.reconcile(&l, struct_rev, sel_rev);
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0 / 20.0;
            mut_builds = rec.index_builds;
            mut_walks = rec.full_walks;
            if iter == 0 {
                mut_sha = rec.state_digest(&l);
            }
            if iter >= warmups {
                mut_samples.push(ms);
            }
        }
        emit_report(
            "perf_r2_load5_browser_reconcile/reconcile_layout_mutation",
            warmups,
            &mut_samples,
            json!({
                "mutations": 20,
                "index_builds": mut_builds,
                "full_walks": mut_walks,
                "sha256": mut_sha,
            }),
        );
    }

    // 4. 240-agent / 24-swarm / 4-machine / 120-run bound updates (owned inputs preallocated).
    let base_update = build_bound_update(None, None, None);
    let runs_data = base_update.runs.clone();

    let update_scenarios: [(&str, BoundRosterUpdate, bool); 4] = [
        ("unchanged", build_bound_update(None, None, None), false),
        (
            "one_agent",
            build_bound_update(Some((7, "blocked")), None, None),
            true,
        ),
        (
            "one_run",
            build_bound_update(None, Some((4, "queued")), None),
            true,
        ),
        (
            "stage_only",
            build_bound_update(None, None, Some((3, "merging"))),
            true,
        ),
    ];

    for (label, alt_update, expect_change) in update_scenarios {
        let live = LiveAgents::with_origin(test_origin());
        assert!(live.apply_bound(base_update.clone()));
        let state_a_sha = drawn_roster_digest(&live);
        assert!(live.apply_bound(alt_update.clone()) == expect_change);
        let state_b_sha = drawn_roster_digest(&live);
        assert!(live.apply_bound(base_update.clone()) == expect_change);

        let steps = 20usize;
        let mut samples = Vec::with_capacity(runs);
        let mut total_changed = 0usize;
        let mut change_flags = String::new();
        for iter in 0..(warmups + runs) {
            // Preallocate owned inputs outside timing so update cost excludes fixture cloning.
            let mut batch: Vec<BoundRosterUpdate> = (0..steps)
                .map(|step| {
                    if step.is_multiple_of(2) {
                        alt_update.clone()
                    } else {
                        base_update.clone()
                    }
                })
                .collect();
            let t0 = Instant::now();
            let mut changed_in_iter = 0usize;
            for upd in batch.drain(..) {
                let changed = live.apply_bound(upd);
                if iter == 0 {
                    change_flags.push(if changed { '1' } else { '0' });
                }
                if changed {
                    changed_in_iter += 1;
                }
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0 / (steps as f64);
            let expected_in_iter = if expect_change { steps } else { 0 };
            assert_eq!(
                changed_in_iter, expected_in_iter,
                "unexpected change notification count on {label}"
            );
            total_changed = changed_in_iter;
            if iter >= warmups {
                samples.push(ms);
            }
        }
        let combined_sha =
            sha256_hex(format!("{state_a_sha}:{state_b_sha}:{change_flags}").as_bytes());
        emit_report(
            &format!("perf_r2_load5_browser_reconcile/agent_status_update_{label}"),
            warmups,
            &samples,
            json!({
                "agents": 240,
                "swarms": 24,
                "machines": 4,
                "active_runs": 120,
                "changed_per_batch": total_changed,
                "sha256": combined_sha,
            }),
        );
    }

    // 5. agent_groups::tree with populated bound runs/review children.
    let live = LiveAgents::with_origin(test_origin());
    assert!(live.apply_bound(base_update));
    let entries: Vec<(String, AgentState)> = (0..240)
        .map(|i| {
            let name = format!("agent-{i:03}");
            let state = live.get(&name).state;
            (name, state)
        })
        .collect();
    let swarms = live.swarms();
    let (machines, machines_read) = live.machines();
    assert_eq!(entries.len(), 240);
    assert_eq!(swarms.len(), 24);
    assert_eq!(machines.len(), 4);
    assert!(machines_read);
    let local_machine = Some("5e7e550004380001");
    // Expand both swarm initiators and agents that have active review children.
    let expanded: HashSet<String> = (0..24)
        .map(|i| format!("agent-{:03}", i * 6))
        .chain((0..24).map(|i| format!("agent-{:03}", i * 2)))
        .collect();
    let collapsed_swarms: HashSet<String> = HashSet::new();
    let mut tree_ms = Vec::with_capacity(runs);
    let mut row_count = 0usize;
    let mut review_rows = 0usize;
    let mut swarm_rows = 0usize;
    let mut tree_digest = String::new();
    for iter in 0..(warmups + runs) {
        let t0 = Instant::now();
        for _ in 0..50 {
            let m_idx = MachineIndex::new(&machines);
            let rows = agent_groups::tree(
                &entries,
                &swarms,
                |name| Started {
                    reviews: live
                        .activity(name)
                        .map(|a| a.reviews.clone())
                        .unwrap_or_default(),
                    browser: None,
                },
                |name| -> Option<MachineHeader> {
                    let m = live.machine(name);
                    m_idx.tag(local_machine, machines_read, m.as_ref())
                },
                &expanded,
                &collapsed_swarms,
            );
            row_count = black_box(rows.len());
            if iter == 0 && tree_digest.is_empty() {
                review_rows = rows
                    .iter()
                    .filter(|r| matches!(r, Row::Review { .. }))
                    .count();
                swarm_rows = rows
                    .iter()
                    .filter(|r| matches!(r, Row::Swarm { .. }))
                    .count();
                tree_digest = sha256_hex(format!("{rows:?}").as_bytes());
            }
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0 / 50.0;
        if iter >= warmups {
            tree_ms.push(ms);
        }
    }
    assert!(
        review_rows > 0,
        "agent_groups::tree must include populated active review children"
    );
    assert_eq!(swarm_rows, 24);
    emit_report(
        "perf_r2_load5_browser_reconcile/agent_groups_tree_240",
        warmups,
        &tree_ms,
        json!({
            "agents": 240,
            "swarms": 24,
            "machines": 4,
            "rows": row_count,
            "review_rows": review_rows,
            "swarm_rows": swarm_rows,
            "sha256": tree_digest,
        }),
    );

    // 6. 4-card Runs::of scan across 120 active + 32 finished runs.
    let card_regs: [String; 4] = [
        format!("a0{:030x}", 1),
        format!("a0{:030x}", 2),
        format!("a0{:030x}", 3),
        format!("a0{:030x}", 4),
    ];
    let mut runs_ms = Vec::with_capacity(runs);
    let mut matched_runs = 0usize;
    for iter in 0..(warmups + runs) {
        let t0 = Instant::now();
        for _ in 0..500 {
            let mut c = 0usize;
            for reg in &card_regs {
                let subset = black_box(runs_data.of(reg));
                c += subset.active().len() + subset.finished().len();
            }
            matched_runs = black_box(c);
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0 / 500.0;
        if iter >= warmups {
            runs_ms.push(ms);
        }
    }
    let runs_ids: Vec<String> = card_regs
        .iter()
        .flat_map(|reg| {
            let s = runs_data.of(reg);
            s.active()
                .iter()
                .chain(s.finished().iter())
                .map(move |r| format!("{reg}:{}:{}", r.run_id, r.state))
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(runs_ids.len(), matched_runs);
    assert!(matched_runs > 0);
    let runs_sha = sha256_hex(runs_ids.join(",").as_bytes());
    emit_report(
        "perf_r2_load5_browser_reconcile/four_card_runs_of_120",
        warmups,
        &runs_ms,
        json!({"cards": 4, "active_runs": 120, "finished_runs": 32, "matched": matched_runs, "sha256": runs_sha}),
    );

    // 7. Access grouping (untagged vs swarm:-tagged) over 240 agents + 24 swarms.
    for (label, tagged) in [("untagged", false), ("tagged", true)] {
        let overview = build_access_overview(tagged);
        let mut samples = Vec::with_capacity(runs);
        let mut counts = (0usize, 0usize, 0usize, 0usize, 0usize);
        for iter in 0..(warmups + runs) {
            let t0 = Instant::now();
            for _ in 0..200 {
                counts = black_box(bench_access_grouping_timed(&overview));
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0 / 200.0;
            if iter >= warmups {
                samples.push(ms);
            }
        }
        let grouped = bench_access_grouping(&overview);
        assert_eq!(grouped.orchestrators.len(), counts.0);
        assert_eq!(grouped.coordinators.len(), counts.1);
        assert_eq!(grouped.main.len(), counts.2);
        assert_eq!(grouped.swarms.len(), counts.3);
        let swarm_agents: usize = grouped.swarms.iter().map(|(_, _, m)| m.len()).sum();
        assert_eq!(swarm_agents, counts.4);
        let mut desc = String::new();
        let _ = writeln!(desc, "O:{}", grouped.orchestrators.join(","));
        let _ = writeln!(desc, "C:{}", grouped.coordinators.join(","));
        let _ = writeln!(desc, "M:{}", grouped.main.join(","));
        for (name, init, members) in &grouped.swarms {
            let _ = writeln!(
                desc,
                "S:{name}:{}:{}",
                init.as_deref().unwrap_or("-"),
                members.join(",")
            );
        }
        let access_sha = sha256_hex(desc.as_bytes());
        emit_report(
            &format!("perf_r2_load5_browser_reconcile/access_grouping_{label}"),
            warmups,
            &samples,
            json!({
                "agents": 240,
                "swarms": 24,
                "orchestrators": grouped.orchestrators.len(),
                "coordinators": grouped.coordinators.len(),
                "standalone_main": grouped.main.len(),
                "swarm_groups": grouped.swarms.len(),
                "swarm_agents": swarm_agents,
                "sha256": access_sha,
            }),
        );
    }
}

fn mutate_first_leaf_cwd(node: &mut Node, cwd: String) {
    match node {
        Node::Leaf(leaf) => leaf.cwd = Some(cwd),
        Node::Split { first, .. } => mutate_first_leaf_cwd(first, cwd),
    }
}
