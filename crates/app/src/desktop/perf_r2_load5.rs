//! Load 5 & Load 1 headless `--release` performance benchmarks:
//! - `perf_r2_load5_browser_reconcile`: 5 ws x 20 tabs x 6 panes (600 leaves,
//!   100 retained view IDs) benchmarking `LeafIndex::from_layout`, full-library
//!   walks, `workspace_for_pane` scans, 240-agent / 24-swarm / 120-run
//!   `agent_groups::tree`, `LiveAgents::update` normalization + delta, 4-card
//!   `Runs::of` scan, and `Access` untagged/tagged grouping.

use std::{
    collections::{HashMap, HashSet},
    hint::black_box,
    time::Instant,
};

use agent_interface_core::{
    Attachment, Direction, Layout, Leaf, Node, Tab, View, ViewKind, Workspace,
};
use agent_interface_roster::{
    Snapshot, Swarm,
    profiles::{
        access::{Agent as AccessAgent, Mode as AccessMode, Overview, Role},
        runs::{Review as RunReview, Run, Runs},
    },
    swarm_integration::{Integration, MergeStep, Stage, Stall, StallCode},
};
use serde_json::json;

use super::{
    LeafIndex,
    agent_groups::{self, MachineHeader, MachineIndex, Started},
    agent_status::{AgentState, LiveAgents},
    views::bench_access_grouping,
};
use crate::perf_r2_common::{emit_report, sha256_hex};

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

fn build_large_layout() -> (Layout, Vec<String>) {
    let mut next_id = 0u64;
    let mut workspaces = Vec::with_capacity(5);
    let mut retained_views = Vec::with_capacity(100);
    for ws in 0..5 {
        let mut tabs = Vec::with_capacity(20);
        for tab in 0..20 {
            let mut leaves = Vec::with_capacity(6);
            for pane in 0..5 {
                next_id += 1;
                leaves.push(Leaf {
                    id: format!("{next_id:012x}"),
                    attachment: Some(Attachment {
                        remote_profile: None,
                        session: format!("w{ws}-t{tab:02}-p{pane}"),
                        source_socket: Some("/tmp/perf-r2-tmux.sock".into()),
                    }),
                    cwd: Some("/work/repo".into()),
                    empty: false,
                    view: None,
                });
            }
            next_id += 1;
            let view_id = format!("{next_id:012x}");
            retained_views.push(view_id.clone());
            leaves.push(Leaf {
                id: view_id,
                attachment: None,
                cwd: None,
                empty: false,
                view: Some(View::of(ViewKind::Reports)),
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
            profile_id: Some("5e7e55000438".into()),
            selected: tabs[0].id.clone(),
            tabs,
        });
    }
    let layout = Layout {
        selected: workspaces[0].id.clone(),
        workspaces,
        show_agents: true,
    };
    (layout, retained_views)
}

fn build_agents_and_swarms_json(tick: usize) -> (Vec<u8>, Vec<u8>, Vec<u8>, Runs) {
    let states = ["busy", "idle", "waiting_for_human", "blocked", "offline"];
    let mut agent_items = Vec::with_capacity(240);
    for i in 0..240 {
        let state = if (i + tick).is_multiple_of(12) {
            states[(i + tick) % states.len()]
        } else {
            states[i % states.len()]
        };
        let machine_id = format!("5e7e55000438000{}", (i % 4) + 1);
        agent_items.push(json!({
            "name": format!("agent-{i:03}"),
            "registration_id": format!("a0{:030x}", i + 1),
            "state": state,
            "online": state != "offline",
            "state_source": "push",
            "state_since": 1_760_000_000.0 + (i as f64) + (tick as f64),
            "current_issue": if state == "busy" { json!(500 + (i % 40)) } else { serde_json::Value::Null },
            "reason": if state == "waiting_for_human" { json!("review") } else { serde_json::Value::Null },
            "background": {"running": (i + tick) % 3, "queued": (i + tick / 2) % 2},
            "dir": format!("/work/repo-{}", i % 12),
            "machine": {"id": machine_id, "name": format!("node-{}", i % 4)},
            "queued": (i + tick) % 2,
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
        swarm_items.push(json!({
            "name": format!("swarm-{s:02}"),
            "status": "active",
            "initiator": format!("agent-{init:03}"),
            "coordinator": members[0],
            "members": members,
            "integration": {
                "stage": stages[s % stages.len()],
                "since": "2026-12-04T09:00:00Z",
                "limit_seconds": 1800,
                "queue_position": if s % 6 == 1 { json!(2) } else { serde_json::Value::Null },
                "step": if s % 6 == 2 { json!("final_tests") } else { serde_json::Value::Null },
                "stall": if s % 6 == 5 { json!({"code": "tests_failed", "detail": "flaky"}) } else { serde_json::Value::Null },
            }
        }));
    }
    let services_json = json!({
        "machines": [
            {"id": "5e7e550004380001", "name": "node-0", "home": true, "state": "online"},
            {"id": "5e7e550004380002", "name": "node-1", "home": false, "state": "online"},
            {"id": "5e7e550004380003", "name": "node-2", "home": false, "state": "online"},
            {"id": "5e7e550004380004", "name": "node-3", "home": false, "state": "offline", "last_seen": "2026-12-04T08:00:00Z"},
        ]
    });
    let active_runs: Vec<Run> = (0usize..120)
        .map(|r| {
            let run_id = format!("b0{:030x}", r + 1);
            let a = r % 240;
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
                state: if r.is_multiple_of(3) {
                    "queued"
                } else {
                    "running"
                }
                .into(),
                waiting_on: None,
                queued_at: Some("2026-12-04T09:00:00Z".into()),
                started_at: Some("2026-12-04T09:01:00Z".into()),
                finished_at: None,
                exit_code: None,
                progress: Some("running".into()),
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
                queued_at: Some("2026-12-04T08:00:00Z".into()),
                started_at: Some("2026-12-04T08:01:00Z".into()),
                finished_at: Some("2026-12-04T08:05:00Z".into()),
                exit_code: Some(0),
                progress: None,
                session: None,
                review: None,
            }
        })
        .collect();
    (
        serde_json::to_vec(&json!({"items": agent_items})).unwrap(),
        serde_json::to_vec(&json!({"items": swarm_items})).unwrap(),
        serde_json::to_vec(&services_json).unwrap(),
        Runs {
            active: active_runs,
            finished: finished_runs,
            stale: false,
        },
    )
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
                since: Some("2026-12-04T09:00:00Z".into()),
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
    let (layout, retained_views) = build_large_layout();
    let warmups = 2;
    let runs = 10;

    // 1. LeafIndex::from_layout (called twice per Browser::render() on baseline).
    let mut leaf_index_ms = Vec::with_capacity(runs);
    let mut total_leaves = 0usize;
    let mut leaf_index_sha = String::new();
    for iter in 0..(warmups + runs) {
        let t0 = Instant::now();
        for _ in 0..200 {
            let idx = LeafIndex::from_layout(&layout);
            total_leaves = black_box(idx.by_id.len());
            if iter == 0 && leaf_index_sha.is_empty() {
                let mut ids: Vec<&str> = idx.by_id.keys().copied().collect();
                ids.sort_unstable();
                leaf_index_sha = sha256_hex(ids.join(",").as_bytes());
            }
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0 / 200.0;
        if iter >= warmups {
            leaf_index_ms.push(ms);
        }
    }
    emit_report(
        "perf_r2_load5_browser_reconcile/leaf_index_from_layout",
        warmups,
        &leaf_index_ms,
        json!({"workspaces": 5, "tabs": 100, "leaves": 600, "indexed_views": total_leaves, "sha256": leaf_index_sha}),
    );

    // 2. Full-library walk + workspace_for_pane scan over 100 retained views.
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
                    let ws = layout.workspace_for_pane(id).map_or("", |s| s.id.as_str());
                    format!("{id}:{ws}")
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

    // 3. 240-agent / 24-swarm / 120-run agent_groups::tree + LiveAgents::update + 4-card Runs::of.
    let (agents_0, swarms_0, services_0, runs_data) = build_agents_and_swarms_json(0);
    let (agents_1, swarms_1, services_1, _) = build_agents_and_swarms_json(1);
    let mut snap0 = Snapshot::default();
    snap0.update(&agents_0);
    snap0.update_swarms(Some(&swarms_0));
    snap0.update_machines(Some(&services_0));
    let mut snap1 = Snapshot::default();
    snap1.update(&agents_1);
    snap1.update_swarms(Some(&swarms_1));
    snap1.update_machines(Some(&services_1));

    let live = LiveAgents::default();
    assert!(live.update(snap0.clone()));

    let mut update_ms = Vec::with_capacity(runs);
    let mut updates_changed = 0usize;
    for iter in 0..(warmups + runs) {
        let t0 = Instant::now();
        for step in 0usize..20 {
            let s = if step.is_multiple_of(2) {
                snap1.clone()
            } else {
                snap0.clone()
            };
            if live.update(s) {
                updates_changed += 1;
            }
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0 / 20.0;
        if iter >= warmups {
            update_ms.push(ms);
        }
    }
    let status_summary: Vec<String> = (0..240)
        .map(|i| {
            let name = format!("agent-{i:03}");
            let st = live.get(&name);
            format!("{name}:{:?}:{}:{:?}", st.state, st.label, st.line)
        })
        .collect();
    let status_sha = sha256_hex(status_summary.join("\n").as_bytes());
    emit_report(
        "perf_r2_load5_browser_reconcile/agent_status_update_240",
        warmups,
        &update_ms,
        json!({"agents": 240, "swarms": 24, "changed_count": updates_changed, "sha256": status_sha}),
    );

    let entries: Vec<(String, AgentState)> = (0..240)
        .map(|i| {
            let name = format!("agent-{i:03}");
            let state = live.get(&name).state;
            (name, state)
        })
        .collect();
    let swarms = live.swarms();
    let (machines, machines_read) = live.machines();
    let local_machine = Some("5e7e550004380001");
    let expanded: HashSet<String> = (0..12).map(|i| format!("agent-{:03}", i * 6)).collect();
    let collapsed_swarms: HashSet<String> = HashSet::new();
    let mut tree_ms = Vec::with_capacity(runs);
    let mut row_count = 0usize;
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
                tree_digest = sha256_hex(format!("{rows:?}").as_bytes());
            }
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0 / 50.0;
        if iter >= warmups {
            tree_ms.push(ms);
        }
    }
    emit_report(
        "perf_r2_load5_browser_reconcile/agent_groups_tree_240",
        warmups,
        &tree_ms,
        json!({"agents": 240, "swarms": 24, "rows": row_count, "sha256": tree_digest}),
    );

    // 4. 4-card Runs::of scan across 120 active + 32 finished runs.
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
                let subset = runs_data.of(reg);
                c += subset.active.len() + subset.finished.len();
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
            s.active
                .into_iter()
                .chain(s.finished)
                .map(move |r| format!("{reg}:{}", r.run_id))
        })
        .collect();
    let runs_sha = sha256_hex(runs_ids.join(",").as_bytes());
    emit_report(
        "perf_r2_load5_browser_reconcile/four_card_runs_of_120",
        warmups,
        &runs_ms,
        json!({"cards": 4, "active_runs": 120, "finished_runs": 32, "matched": matched_runs, "sha256": runs_sha}),
    );

    // 5. Access grouping (untagged vs swarm:-tagged) over 240 agents + 24 swarms.
    for (label, tagged) in [("untagged", false), ("tagged", true)] {
        let overview = build_access_overview(tagged);
        let mut samples = Vec::with_capacity(runs);
        let mut summary = (0usize, 0usize);
        for iter in 0..(warmups + runs) {
            let t0 = Instant::now();
            for _ in 0..200 {
                summary = black_box(bench_access_grouping(&overview));
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0 / 200.0;
            if iter >= warmups {
                samples.push(ms);
            }
        }
        let access_sha = sha256_hex(format!("{}:{}:{}", label, summary.0, summary.1).as_bytes());
        emit_report(
            &format!("perf_r2_load5_browser_reconcile/access_grouping_{label}"),
            warmups,
            &samples,
            json!({"agents": 240, "swarms": 24, "swarm_groups": summary.0, "swarm_agents": summary.1, "sha256": access_sha}),
        );
    }
}
