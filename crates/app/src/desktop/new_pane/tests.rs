//! Unit tests for the new-pane chooser.

mod held_enter;

use super::*;

#[test]
fn terminal_row_names_the_folder_under_home_and_its_branch() {
    let home = tempfile::tempdir().unwrap();
    let repo = home.path().join("ws/app");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    let shown = |dir: &std::path::Path| folder_line(dir.to_str().unwrap(), Some(home.path()));
    assert_eq!(shown(&repo.join("src")), "~/ws/app/src · main");
    assert_eq!(shown(home.path()), "~");
    // A detached head names no branch.
    std::fs::write(repo.join(".git/HEAD"), "0123abcd\n").unwrap();
    assert_eq!(shown(&repo), "~/ws/app");
    // A submodule's `.git` names its git folder relative to itself.
    let module = repo.join("vendor/lib");
    std::fs::create_dir_all(repo.join(".git/modules/lib")).unwrap();
    std::fs::create_dir_all(&module).unwrap();
    std::fs::write(module.join(".git"), "gitdir: ../../.git/modules/lib\n").unwrap();
    std::fs::write(repo.join(".git/modules/lib/HEAD"), "ref: refs/heads/dev\n").unwrap();
    assert_eq!(shown(&module), "~/ws/app/vendor/lib · dev");
}

#[test]
fn search_highlighting_grouping_and_shelf_rows_rank_and_cap_matches() {
    // Highlight ranges prefer prefix, then word-start, then substring, and stay
    // on valid UTF-8 byte offsets even when case folding changes length (İ -> i\u{307}).
    assert_eq!(matched("Open terminal", "open"), Some(0..4));
    assert_eq!(matched("Open terminal", "term"), Some(5..9));
    assert_eq!(matched("Responses", "pon"), Some(3..6));
    assert_eq!(matched("Policies", ""), None);
    assert_eq!(matched("Policies", "configuration"), None);
    let turkish = "İstanbul";
    assert_eq!(matched(turkish, "i\u{307}st"), Some(0..4));

    // Group ordering places the best-scoring group first and caps groups at GROUP_ROWS.
    let mut groups = Vec::new();
    let many_sessions: Vec<(u8, Row)> = (0..7)
        .map(|i| (2, Row::Session(format!("sess-{i}"))))
        .collect();
    group(&mut groups, "SESSIONS", many_sessions, GROUP_ROWS);
    group(&mut groups, "VIEWS", vec![(0, Row::Section(0))], GROUP_ROWS);
    let rows = grouped(groups);
    assert!(matches!(&rows[0], Row::Heading("VIEWS", _)));
    assert!(matches!(&rows[1], Row::Section(0)));
    assert!(matches!(&rows[2], Row::Heading("SESSIONS", _)));
    assert_eq!(rows.len(), 2 + 1 + GROUP_ROWS);

    // Shelf rows cap at SHELF_ROWS, add Everything only when searching,
    // and always end with Whole(shelf).
    let loading = shelf_rows(Scope::Documents, &[], "", true);
    assert!(matches!(&loading[0], Row::Heading("DOCUMENTS", _)));
    assert!(matches!(loading.last(), Some(Row::Whole(Scope::Documents))));

    let empty = shelf_rows(Scope::Sheets, &[], "", false);
    assert!(matches!(&empty[0], Row::Heading("SHEETS", _)));
    assert!(matches!(empty.last(), Some(Row::Whole(Scope::Sheets))));

    let items: Vec<Rc<Item>> = (0..55)
        .map(|i| {
            Rc::new(Item::new(
                Scope::Documents,
                format!("doc-{i}"),
                if i == 3 {
                    "Alpha Plan".into()
                } else {
                    format!("Report {i}")
                },
                if i == 7 {
                    "alpha-bot".into()
                } else {
                    "writer".into()
                },
                Some(i as f64),
            ))
        })
        .collect();
    let idle = shelf_rows(Scope::Documents, &items, "", false);
    assert!(matches!(&idle[0], Row::Heading("DOCUMENTS", _)));
    assert_eq!(idle.len(), 1 + SHELF_ROWS + 1);
    assert!(!idle.iter().any(|r| matches!(r, Row::Everything)));
    assert!(matches!(idle.last(), Some(Row::Whole(Scope::Documents))));

    let searched = shelf_rows(Scope::Documents, &items, "alpha", false);
    assert!(matches!(&searched[0], Row::Heading("DOCUMENTS", _)));
    assert!(matches!(&searched[1], Row::Item(item) if item.id == "doc-3"));
    assert!(matches!(&searched[2], Row::Item(item) if item.id == "doc-7"));
    assert!(matches!(&searched[3], Row::Everything));
    assert!(matches!(&searched[4], Row::Whole(Scope::Documents)));
}

#[test]
fn first_agents_prioritizes_urgent_lifted_and_recent_agents_and_opens_matching_ancestors() {
    let agent_row = |name: &str, state: AgentState, counts: agent_groups::Counts| {
        (
            0u8,
            vec![Row::Tree(
                Box::new(agent_groups::Row::Agent {
                    name: name.into(),
                    state,
                    machine: None,
                    counts,
                    children: false,
                    expanded: false,
                }),
                true,
                Whose::default(),
            )],
        )
    };
    let lifted = agent_groups::Counts {
        members_working: true,
        ..Default::default()
    };
    let shown = first_agents(
        vec![
            agent_row("idle-1", AgentState::Idle, Default::default()),
            agent_row("waiter", AgentState::NeedsYou, Default::default()),
            agent_row("worker", AgentState::Working, Default::default()),
            agent_row("idle-recent", AgentState::Idle, Default::default()),
            agent_row("idle-lifted", AgentState::Idle, lifted),
            agent_row("idle-2", AgentState::Idle, Default::default()),
            agent_row("idle-3", AgentState::Idle, Default::default()),
        ],
        &["idle-recent".into()],
    );
    let shown_names: Vec<&str> = shown
        .iter()
        .filter_map(|row| match row {
            Row::Tree(inner, ..) => match inner.as_ref() {
                agent_groups::Row::Agent { name, .. } => Some(name.as_str()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    // NeedsYou + Working always appear first, followed by QUIET_AGENTS (3):
    // lifted first, then recent, then tree order.
    assert_eq!(
        shown_names,
        vec!["waiter", "worker", "idle-lifted", "idle-recent", "idle-1"]
    );

    // Filtered agent_rows keeps matching descendants and opens only their ancestor path.
    let entries = vec![
        ("lead".into(), AgentState::Idle),
        ("coder".into(), AgentState::Working),
        ("solo".into(), AgentState::Idle),
    ];
    let swarms = vec![agent_interface_roster::Swarm {
        name: "alpha".into(),
        initiator: "lead".into(),
        members: vec!["coder".into()],
        integration: None,
    }];
    let filtered = agent_rows(
        &entries,
        &swarms,
        |_| Default::default(),
        |_| None,
        (&HashSet::new(), &HashSet::new()),
        Some(&|row| matches!(row, agent_groups::Row::Member { name, .. } if name == "coder")),
    );
    assert_eq!(filtered.len(), 3);
    assert!(
        matches!(&filtered[0], agent_groups::Row::Agent { name, expanded: true, .. } if name == "lead")
    );
    assert!(
        matches!(&filtered[1], agent_groups::Row::Swarm { name, expanded: true, .. } if name == "alpha")
    );
    assert!(matches!(&filtered[2], agent_groups::Row::Member { name, .. } if name == "coder"));

    // Keyboard folding opens/closes parents and moves selection up from nested children.
    let wrapped: Vec<Row> = filtered
        .into_iter()
        .map(|row| Row::Tree(Box::new(row), true, Whose::default()))
        .collect();
    let lead_key = row_key(&wrapped[0]);
    let swarm_key = row_key(&wrapped[1]);
    let member_key = row_key(&wrapped[2]);
    assert_eq!(
        step(&wrapped, &member_key, false),
        Step::Select(swarm_key.clone())
    );
    assert_eq!(
        step(&wrapped, &swarm_key, false),
        Step::FoldSwarm(agent_groups::swarm_key("lead", "alpha"))
    );
    assert_eq!(step(&wrapped, &lead_key, false), Step::Close("lead".into()));
    assert_eq!(folding(None, "", "right"), Some(true));
    assert_eq!(folding(None, "", "left"), Some(false));
    assert_eq!(folding(None, "q", "right"), None);
    assert_eq!(folding(Some(Scope::Documents), "", "left"), None);
}

#[test]
fn selection_reconciliation_waits_while_unread_keeps_pending_selection_and_skips_context_ancestors()
{
    let entries = vec![
        ("lead".into(), AgentState::Idle),
        ("coder".into(), AgentState::Working),
    ];
    let swarms = vec![agent_interface_roster::Swarm {
        name: "alpha".into(),
        initiator: "lead".into(),
        members: vec!["coder".into()],
        integration: None,
    }];
    let wrapped: Vec<Row> = agent_rows(
        &entries,
        &swarms,
        |_| Default::default(),
        |_| None,
        (&HashSet::new(), &HashSet::new()),
        Some(&|row| matches!(row, agent_groups::Row::Member { name, .. } if name == "coder")),
    )
    .into_iter()
    .map(|row| Row::Tree(Box::new(row), true, Whose::default()))
    .collect();
    let member_key = row_key(&wrapped[2]);

    // Selection reconciliation waits during unread searches unless a row is settled.
    let mut selected = None;
    let mut disarmed = false;
    let search_pending = pending(
        None,
        true,
        Unread {
            sessions: true,
            ..Default::default()
        },
    );
    assert!(search_pending.wait && search_pending.keep);
    reconcile_in(
        &[Row::Session("other".into())],
        (None, "oth"),
        &mut selected,
        &mut disarmed,
        search_pending,
        |_| true,
    );
    assert_eq!(selected, None);
    assert!(!disarmed);

    // A settled prefix match (Row::Terminal on "open") selects immediately even while pending.
    reconcile_in(
        &[Row::Terminal, Row::Session("open-box".into())],
        (None, "open"),
        &mut selected,
        &mut disarmed,
        search_pending,
        |_| true,
    );
    assert_eq!(selected.as_deref(), Some("terminal:open"));

    // Existing selection is kept while pending.keep is true even if the row is absent,
    // then disarmed once reads finish so another row is never silently armed.
    let keep_only = pending(
        None,
        false,
        Unread {
            team: true,
            ..Default::default()
        },
    );
    assert!(!keep_only.wait && keep_only.keep);
    let mut kept = Some("session-a".into());
    reconcile_in(
        &[Row::Terminal],
        (None, ""),
        &mut kept,
        &mut disarmed,
        keep_only,
        |_| true,
    );
    assert_eq!(kept.as_deref(), Some("session-a"));
    assert!(!disarmed);
    reconcile_in(
        &[Row::Terminal],
        (None, ""),
        &mut kept,
        &mut disarmed,
        Pending::default(),
        |_| true,
    );
    assert_eq!(kept, None);
    assert!(disarmed);

    // Under a filter, selection skips ancestor rows kept only for context (`own == false`).
    let mut picked = None;
    let mut picked_disarmed = false;
    reconcile_in(
        &wrapped,
        (None, "coder"),
        &mut picked,
        &mut picked_disarmed,
        Pending::default(),
        |row| row_key(row) == member_key,
    );
    assert_eq!(picked.as_deref(), Some(member_key.as_str()));
}

#[test]
fn opens_terminal_and_index_members_respect_platform_shortcut_and_deduplicate() {
    let (shortcut, with_shift) = if cfg!(target_os = "macos") {
        (
            gpui::Keystroke::parse("cmd-enter").unwrap(),
            gpui::Keystroke::parse("cmd-shift-enter").unwrap(),
        )
    } else {
        (
            gpui::Keystroke::parse("ctrl-enter").unwrap(),
            gpui::Keystroke::parse("ctrl-shift-enter").unwrap(),
        )
    };
    assert!(opens_terminal(&shortcut));
    assert!(!opens_terminal(&gpui::Keystroke::parse("enter").unwrap()));
    assert!(!opens_terminal(&with_shift));

    // index_members records all team names to hide from other tmux sessions, lists local members
    // only with a matching session, and deduplicates repeat names keeping the first.
    let origin = Origin::Standalone { socket: None };
    let members = vec![
        Member {
            name: "alpha".into(),
            repo: "first".into(),
            ..Member::default()
        },
        Member {
            name: "alpha".into(),
            repo: "duplicate".into(),
            ..Member::default()
        },
        Member {
            name: "offline".into(),
            ..Member::default()
        },
    ];
    let (all_names, listed_first, listed_order) =
        index_members(&members, &["alpha".into(), "plain".into()], &[], &origin);
    assert!(all_names.contains("alpha") && all_names.contains("offline"));
    assert_eq!(listed_order.len(), 1);
    assert_eq!(listed_first["alpha"].repo, "first");
}

mod gpui_tests {
    use std::{
        cell::RefCell,
        rc::Rc,
        time::{Duration, Instant},
    };

    use agent_interface_roster::{
        Snapshot, Swarm,
        views::decisions::{Link, Target},
    };
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::*;
    use crate::desktop::{
        agent_status::LiveAgents,
        peer_inbox::Selection,
        tests::{FakeCore, FakeReply},
        views::peer_rows,
    };

    const DOCUMENT_FIXTURE: &str =
        include_str!("../../../../roster/src/views/fixtures/document-summary.json");
    const SHEET_FIXTURE: &str =
        include_str!("../../../../roster/src/views/fixtures/sheet-description.json");

    struct Harness {
        server: FakeCore,
        agents: LiveAgents,
        window: gpui::WindowHandle<NewPane>,
        events: Rc<RefCell<Vec<NewPaneEvent>>>,
    }

    impl Harness {
        fn start(
            label: &str,
            snapshot: Snapshot,
            cx: &mut TestAppContext,
        ) -> (Self, VisualTestContext) {
            // NewPane starts OS-thread sources and a repeating timer loop for
            // sheets; keeping parking allowed avoids advancing timers forever
            // during run_until_parked while still permitting cross-thread wakes.
            cx.executor().allow_parking();
            let server = FakeCore::start(label);
            let doc_value: serde_json::Value = serde_json::from_str(DOCUMENT_FIXTURE).unwrap();
            let mut other_doc = doc_value.clone();
            other_doc["id"] = serde_json::json!(40);
            other_doc["document_id"] = serde_json::json!("019a7b2c5d107c3e9a412f6b8c0d1e20");
            other_doc["title"] = serde_json::json!("Release checklist");
            let sheet_value: serde_json::Value = serde_json::from_str(SHEET_FIXTURE).unwrap();
            let mut other_sheet = sheet_value.clone();
            other_sheet["sheet_id"] = serde_json::json!("019a7e200b107c229d345e6f7a8b9c00");
            other_sheet["title"] = serde_json::json!("Budget forecast");
            server.route(
                "GET",
                "/api/documents?limit=100",
                FakeReply::ok(serde_json::json!({
                    "items": [other_doc, doc_value],
                    "has_more": false,
                    "next_before_id": null,
                })),
            );
            server.route(
                "GET",
                "/api/sheets?limit=50",
                FakeReply::ok(serde_json::json!({
                    "items": [other_sheet, sheet_value],
                    "next_cursor": null,
                })),
            );
            server.route(
                "GET",
                "/api/agents",
                FakeReply::ok(serde_json::json!({
                    "items": [
                        { "name": "lead", "runtime": "claude" },
                        { "name": "coord", "runtime": "claude" },
                        { "name": "coder", "runtime": "codex" }
                    ]
                })),
            );

            let connection = server.connection();
            let agents = LiveAgents::for_identity(connection.identity().clone(), snapshot);
            let events: Rc<RefCell<Vec<NewPaneEvent>>> = Rc::new(RefCell::new(Vec::new()));
            let events_sink = events.clone();

            let agents_for_pane = agents.clone();
            let window = cx.add_window(move |window, cx| {
                let mut pane =
                    NewPane::new_bound("pane-1".into(), connection, agents_for_pane, window, cx)
                        .expect("bound agents match connection");
                let focus = pane.field.read(cx).focus.clone();
                window.focus(&focus, cx);
                pane.placement = None;
                let view = cx.entity();
                cx.subscribe(&view, move |_, _, event, _| {
                    events_sink.borrow_mut().push(event.clone());
                })
                .detach();
                pane
            });

            let mut vcx = VisualTestContext::from_window(window.into(), cx);
            vcx.run_until_parked();
            server.wait_for_request(0, "GET", "/api/documents?limit=100");
            server.wait_for_request(0, "GET", "/api/agents");
            server.wait_for_request(0, "GET", "/api/sheets?limit=50");

            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                vcx.run_until_parked();
                let _ = vcx.refresh();
                let ready = window
                    .read_with(&vcx, |pane, _| {
                        !pane.documents_loading
                            && !pane.team_loading
                            && !pane.sheets_loading
                            && !pane.loading
                    })
                    .unwrap();
                if ready {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for NewPane initial reads"
                );
                std::thread::yield_now();
            }

            (
                Self {
                    server,
                    agents,
                    window,
                    events,
                },
                vcx,
            )
        }

        fn close(self, vcx: &mut VisualTestContext) {
            let _ = self.window.update(vcx, |pane, _, cx| {
                pane.set_visible(false, cx);
            });
            let _ = self.window.update(vcx, |_, window, _| {
                window.remove_window();
            });
            vcx.run_until_parked();
            drop(self.server);
        }
    }

    fn peer_entry(name: &str, peer_id: &str) -> peer_rows::Entry {
        peer_rows::Entry {
            selection: Selection::Request(peer_id.into()),
            name: Some(name.into()),
            peer_id: peer_id.into(),
            connected: true,
            local_name: None,
            renamable: true,
            badge: None,
            needs: false,
        }
    }

    fn busy_lead_snapshot(swarms: Vec<Swarm>) -> Snapshot {
        let mut snapshot = Snapshot::default();
        snapshot.states.insert("lead".into(), "busy".into());
        snapshot.states.insert("coord".into(), "idle".into());
        snapshot.states.insert("coder".into(), "busy".into());
        snapshot.swarms = swarms;
        snapshot
    }

    #[gpui::test]
    fn run_choice_rechecks_live_placement_between_team_polls(cx: &mut TestAppContext) {
        const VIEW: &str = "run-0193a1b2c3d47e5f8a9b0c1d2e3f4a61";
        let remote = agent_interface_roster::Machine {
            id: "machine-elsewhere".into(),
            name: "other".into(),
        };
        let placed = |machine: Option<&agent_interface_roster::Machine>| {
            let mut snapshot = busy_lead_snapshot(vec![]);
            let lead = snapshot.details.entry("lead".into()).or_default();
            lead.registration_id = Some("first".into());
            lead.machine = machine.cloned();
            snapshot
        };
        let snapshot = placed(Some(&remote));
        let (harness, mut vcx) = Harness::start("np-run", snapshot, cx);
        harness.agents.set_activity(
            "first",
            crate::desktop::agent_status::Activity {
                reviews: vec![agent_groups::Review {
                    reviewer: "reviewer".into(),
                    effort: None,
                    running: true,
                    review: true,
                    view: Some(VIEW.into()),
                }],
            },
        );
        harness
            .window
            .update(&mut vcx, |pane, _, cx| {
                let team = pane.team.as_mut().unwrap();
                let mut members = team.members.iter_mut();
                let lead = members.find(|m| m.name == "lead").unwrap();
                lead.registration_id = Some("first".into());
                lead.machine = Some(remote.clone());
                pane.expanded.insert("lead".into());
                let view_key = |pane: &NewPane| {
                    pane.choices()
                        .iter()
                        .map(row_key)
                        .find(|key| key.contains(VIEW))
                };
                pane.selected = view_key(pane);
                pane.activate(cx);

                // The team poll still says remote. Enter on the old row must
                // neither reopen that host nor silently attach locally.
                harness.agents.update(placed(None));
                pane.activate(cx);
                let rows = pane.rows();
                pane.reconcile(&rows, &rows.iter().map(row_key).collect::<Vec<_>>());
                assert!(pane.disarmed);
                pane.selected = view_key(pane);
                pane.activate(cx);

                harness.agents.update(Snapshot::default());
                assert!(view_key(pane).is_none());
            })
            .unwrap();
        vcx.run_until_parked();
        assert!(matches!(
            harness.events.borrow().as_slice(),
            [NewPaneEvent::Remote(view, profile, None), NewPaneEvent::Attach(local)]
                if view == VIEW && profile == harness.server.profile_id() && local == VIEW
        ));
        harness.close(&mut vcx);
    }

    /// The team list and the roster are read apart, so either can be the first to
    /// have another agent under a name. Its runs wait until both mean the same one.
    #[gpui::test]
    fn a_run_is_listed_only_under_the_agent_that_started_it(cx: &mut TestAppContext) {
        const VIEW: &str = "run-0193a1b2c3d47e5f8a9b0c1d2e3f4a61";
        let (harness, mut vcx) = Harness::start("np-run-taken", busy_lead_snapshot(vec![]), cx);
        harness.agents.set_activity(
            "first",
            crate::desktop::agent_status::Activity {
                reviews: vec![agent_groups::Review {
                    reviewer: "reviewer".into(),
                    effort: None,
                    running: true,
                    review: true,
                    view: Some(VIEW.into()),
                }],
            },
        );
        harness
            .window
            .update(&mut vcx, |pane, _, _| {
                pane.expanded.insert("lead".into());
                for (listed, live, shown) in [
                    (Some("first"), Some("first"), true),
                    (Some("second"), Some("first"), false),
                    (Some("first"), Some("second"), false),
                    (Some("second"), Some("second"), false),
                    // A session of that name that is no agent's.
                    (None, Some("first"), false),
                    (Some("first"), None, false),
                    (None, None, false),
                ] {
                    let members = &mut pane.team.as_mut().unwrap().members;
                    let lead = members.iter_mut().find(|member| member.name == "lead");
                    let lead = lead.unwrap();
                    lead.registration_id = listed.map(str::to_owned);
                    lead.machine = Some(agent_interface_roster::Machine {
                        id: "machine-elsewhere".into(),
                        name: "other".into(),
                    });
                    let mut snapshot = busy_lead_snapshot(vec![]);
                    let lead = snapshot.details.entry("lead".into()).or_default();
                    lead.registration_id = live.map(str::to_owned);
                    harness.agents.update(snapshot);
                    let keys: Vec<_> = pane.choices().iter().map(row_key).collect();
                    let run = keys.iter().any(|key| key.contains(VIEW));
                    assert_eq!(run, shown, "{listed:?}, {live:?}: {keys:?}");
                }
            })
            .unwrap();
        harness.close(&mut vcx);
    }

    /// A row is chosen by its agent, not by the name alone.
    #[gpui::test]
    fn an_agent_that_took_the_name_is_not_opened_from_the_row_chosen_before(
        cx: &mut TestAppContext,
    ) {
        let (harness, mut vcx) = Harness::start("np-taken", busy_lead_snapshot(vec![]), cx);
        harness
            .window
            .update(&mut vcx, |pane, _, cx| {
                let register = |pane: &mut NewPane, registration: &str| {
                    let team = pane.team.as_mut().unwrap();
                    let mut members = team.members.iter_mut();
                    let lead = members.find(|member| member.name == "lead").unwrap();
                    lead.registration_id = Some(registration.into());
                    lead.machine = Some(agent_interface_roster::Machine {
                        id: "machine-elsewhere".into(),
                        name: "other".into(),
                    });
                };
                let lead = |pane: &NewPane| {
                    let mut keys = pane.choices().iter().map(row_key).collect::<Vec<_>>();
                    keys.retain(|key| key.starts_with("agent:lead:"));
                    keys.pop()
                };
                register(pane, "first");
                pane.selected = lead(pane);
                register(pane, "second");
                pane.activate(cx);
                pane.selected = lead(pane);
                pane.activate(cx);
            })
            .unwrap();
        vcx.run_until_parked();
        assert!(matches!(
            harness.events.borrow().as_slice(),
            [NewPaneEvent::Remote(_, _, Some(registration))] if registration == "second"
        ));
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn a_browser_held_again_is_not_opened_from_the_row_chosen_before(cx: &mut TestAppContext) {
        let (harness, mut vcx) = Harness::start("np-held", busy_lead_snapshot(vec![]), cx);
        let held = |since: &str| crate::desktop::held_browsers::Held {
            id: "work".into(),
            name: "Work".into(),
            agent: "lead".into(),
            since: since.into(),
            elsewhere: None,
            handover: None,
        };
        harness
            .window
            .update(&mut vcx, |pane, _, cx| {
                // Its agent runs here, opened to its rows.
                pane.sessions = vec!["lead".into()];
                pane.expanded.insert("lead".into());
                pane.set_browsers(Vec::new(), vec![held("T1")], cx);
                let browser_key = |pane: &NewPane| {
                    pane.choices()
                        .iter()
                        .map(row_key)
                        .find(|key| key.starts_with("browser:"))
                };
                pane.selected = browser_key(pane);
                assert!(pane.selected.is_some());

                // The same agent lets go and takes it again before Enter:
                // the row chosen is gone, and Enter opens nothing.
                pane.set_browsers(Vec::new(), vec![held("T2")], cx);
                pane.activate(cx);
                assert!(harness.events.borrow().is_empty());

                pane.selected = browser_key(pane);
                pane.activate(cx);
            })
            .unwrap();
        vcx.run_until_parked();
        assert!(matches!(
            harness.events.borrow().as_slice(),
            [NewPaneEvent::HeldBrowser(id, since)] if id == "work" && since == "T2"
        ));
        harness.close(&mut vcx);
    }

    /// Let the finder have these agents and sessions, and type `query`: the
    /// note over AGENTS and the top-level agents under it.
    fn found_agents_for(
        pane: &mut NewPane,
        (agents, sessions): (&serde_json::Value, &[&str]),
        query: &str,
    ) -> (String, Vec<String>) {
        let members = agents["items"].clone();
        pane.team = Some(Team {
            members: serde_json::from_value(members).unwrap(),
        });
        pane.sessions = sessions.iter().map(|name| (*name).to_owned()).collect();
        pane.query = query.into();
        pane.query_lower = query.to_lowercase();
        let (mut note, mut names) = (String::new(), Vec::new());
        for row in pane.rows() {
            match row {
                Row::Heading("AGENTS", shown) => note = shown,
                Row::Tree(line, ..) => {
                    if let agent_groups::Row::Agent { name, .. } = *line {
                        names.push(name);
                    }
                }
                _ => {}
            }
        }
        (note, names)
    }

    fn roster(agents: &serde_json::Value) -> Snapshot {
        let mut snapshot = Snapshot::default();
        snapshot.update(agents.to_string().as_bytes());
        snapshot
    }

    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn an_offline_agent_is_found_by_its_name_after_all_that_run(cx: &mut TestAppContext) {
        let agents = serde_json::json!({ "items": [
            { "name": "lint", "state": "offline" },
            { "name": "lint-coder", "state": "offline", "role": "swarm_member", "tags": ["swarm:fix"] },
            { "name": "lint-far", "state": "offline", "machine": { "id": "other", "name": "studio" } },
            { "name": "lint-lead", "state": "offline" },
            { "name": "old-lint-helper", "state": "idle" },
        ] });
        let mut snapshot = roster(&agents);
        let machines =
            r#"{"machines":[{"id":"other","name":"studio","home":false,"state":"offline"}]}"#;
        snapshot.update_machines(Some(machines.as_bytes()));
        snapshot.swarms = vec![Swarm {
            name: "fix".into(),
            initiator: "lint-lead".into(),
            members: vec!["lint-coder".into()],
            integration: None,
        }];
        let (harness, mut vcx) = Harness::start("np-offline", snapshot, cx);
        harness
            .window
            .update(&mut vcx, |pane, window, _| {
                let list = (&agents, &["old-lint-helper"][..]);
                let (_, untyped) = found_agents_for(pane, list, "");
                assert_eq!(untyped, ["old-lint-helper", "lint-far"]);
                let (_, typed) = found_agents_for(pane, list, "lint");
                // The swarm of a stopped lead goes on, so it stays with those that
                // run, though its swarm's row does not match.
                let running = ["lint-lead", "old-lint-helper"];
                assert_eq!(typed[..2], running, "{typed:?}");
                assert_eq!(typed[2..], ["lint", "lint-far"], "{typed:?}");
                window.refresh();
            })
            .unwrap();
        for mark in [
            "new-pane-state-lint-offline",
            "new-pane-state-lint-far-unknown",
        ] {
            assert!(vcx.debug_bounds(mark).is_some(), "no {mark}");
        }
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn an_agent_typed_in_full_is_not_cut_off_nor_behind_a_longer_name(cx: &mut TestAppContext) {
        let agents = serde_json::json!({ "items": [
            { "name": "lint", "state": "offline" },
            { "name": "lint-1", "state": "idle" },
            { "name": "lint-2", "state": "idle" },
            { "name": "lint-3", "state": "idle" },
            { "name": "lint-4", "state": "idle" },
            { "name": "lint-5", "state": "idle" },
            { "name": "lint-6", "state": "idle" },
            { "name": "plan", "state": "idle" },
            { "name": "plan-b", "state": "busy" },
        ] });
        let sessions = [
            "lint-1", "lint-2", "lint-3", "lint-4", "lint-5", "lint-6", "plan", "plan-b",
        ];
        let (harness, mut vcx) = Harness::start("np-in-full", roster(&agents), cx);
        harness
            .window
            .update(&mut vcx, |pane, _, _| {
                let list = (&agents, &sessions[..]);
                let (note, names) = found_agents_for(pane, list, "lint");
                let shown = ["lint-1", "lint-2", "lint-3", "lint-4", "lint-5", "lint"];
                assert_eq!(names, shown);
                assert_eq!(note, "6 of 7");
                // The one that works comes first in the tree.
                let (note, names) = found_agents_for(pane, list, "Plan");
                assert_eq!(names, ["plan", "plan-b"]);
                assert_eq!(note, "");
            })
            .unwrap();
        harness.close(&mut vcx);
    }

    /// Choosing an offline agent starts nothing: its pane leaves that to the person.
    #[gpui::test]
    #[cfg_attr(
        not(debug_assertions),
        ignore = "debug_bounds is recorded only with debug assertions"
    )]
    fn an_offline_agent_chosen_in_a_new_pane_is_offered_to_start(cx: &mut TestAppContext) {
        use crate::desktop::scenarios::{
            close_browser, open_bound_browser, route_default_core, wait_until,
        };
        let core = FakeCore::start("np-start-offline");
        route_default_core(&core);
        let worker = serde_json::json!({ "items": [{ "name": "worker", "state": "offline" }] });
        core.route("GET", "/api/agents", FakeReply::ok(worker));
        let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
        wait_until(&mut vcx, window, |browser, _| {
            !browser.new_panes.is_empty() && browser.quick_connection().is_some()
        });
        let finder = window
            .read_with(&vcx, |browser, _| {
                let (finder, _) = browser.new_panes.values().next().unwrap();
                finder.clone()
            })
            .unwrap();
        finder.update_in(&mut vcx, |finder, window, cx| {
            finder.focus_search_for_test(window, cx);
        });
        vcx.refresh().unwrap();
        vcx.simulate_input("worker");
        wait_until(&mut vcx, window, |_, cx| {
            finder.read(cx).offers_agent("worker")
        });
        vcx.simulate_keystrokes("enter");

        let deadline = Instant::now() + Duration::from_secs(5);
        while vcx.debug_bounds("resume-agent").is_none() {
            assert!(Instant::now() < deadline, "no pane offers Resume");
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            std::thread::yield_now();
        }
        assert!(vcx.debug_bounds("start-agent").is_some());
        let sent = core.requests();
        let started = sent.iter().any(|request| request.path.ends_with("/start"));
        assert!(!started, "{sent:?}");
        close_browser(window, &mut vcx);
    }

    #[gpui::test]
    fn typing_document_query_and_pressing_enter_emits_document_open_link(cx: &mut TestAppContext) {
        let (harness, mut vcx) = Harness::start("np-doc", Snapshot::default(), cx);
        vcx.simulate_input("queue");
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();

        let events = harness.events.borrow();
        assert_eq!(events.len(), 1);
        match &events[0] {
            NewPaneEvent::OpenLink(Link {
                target: Target::Document { document_id },
                title,
                ..
            }) => {
                assert_eq!(document_id, "019a7b2c5d107c3e9a412f6b8c0d1e23");
                assert_eq!(title, "How the queue works");
            }
            _ => panic!("expected document OpenLink"),
        }
        drop(events);
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn typing_sheet_query_and_pressing_enter_emits_sheet_open_link(cx: &mut TestAppContext) {
        let (harness, mut vcx) = Harness::start("np-sheet", Snapshot::default(), cx);
        vcx.simulate_input("opportunity");
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();

        let events = harness.events.borrow();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            NewPaneEvent::OpenLink(Link {
                target: Target::Sheet { sheet_id },
                title,
                ..
            }) if sheet_id == "019a7e200b107c229d345e6f7a8b9c01" && title == "Opportunity tracker"
        ));
        drop(events);
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn tab_on_documents_scopes_prompt_and_escape_clears_query_before_leaving(
        cx: &mut TestAppContext,
    ) {
        let (harness, mut vcx) = Harness::start("np-scope-doc", Snapshot::default(), cx);
        // Move from Terminal (0) to Documents (1).
        vcx.simulate_keystrokes("down");
        vcx.simulate_keystrokes("tab");
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        assert_eq!(
            harness
                .window
                .read_with(&vcx, |pane, _| pane.scope)
                .unwrap(),
            Some(Scope::Documents)
        );

        vcx.simulate_input("queue");
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        assert_eq!(
            harness
                .window
                .read_with(&vcx, |pane, _| pane.query.clone())
                .unwrap(),
            "queue"
        );
        // First Escape clears the query while staying inside Documents scope.
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        let (scope_after_clear, query_after_clear) = harness
            .window
            .read_with(&vcx, |pane, _| (pane.scope, pane.query.clone()))
            .unwrap();
        assert_eq!(scope_after_clear, Some(Scope::Documents));
        assert!(query_after_clear.is_empty());

        // Second Escape with empty query returns to everything.
        vcx.simulate_keystrokes("escape");
        vcx.run_until_parked();
        assert_eq!(
            harness
                .window
                .read_with(&vcx, |pane, _| pane.scope)
                .unwrap(),
            None
        );
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn the_orchestrator_keeps_terminal_first_and_loses_its_selection_when_unavailable(
        cx: &mut TestAppContext,
    ) {
        let (harness, mut vcx) = Harness::start("np-first", Snapshot::default(), cx);
        let mut machine = harness.server.identity_json()["machine"].clone();
        machine["home"] = true.into();
        machine["state"] = "online".into();
        let mut empty = Snapshot::default();
        empty.update(br#"{"items":[]}"#);
        let machines = serde_json::json!({"machines":[machine]});
        empty.update_machines(Some(machines.to_string().as_bytes()));
        harness.agents.update(empty);
        harness
            .window
            .update(&mut vcx, |pane, _, cx| {
                pane.set_purpose(Purpose::FirstTab("Work".into()), cx);
            })
            .unwrap();
        vcx.refresh().unwrap();
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("start-orchestrator").is_some());
        harness.events.borrow_mut().clear();
        for keys in ["enter", "up down enter", "1"] {
            vcx.simulate_keystrokes(keys);
            vcx.run_until_parked();
            assert!(
                matches!(
                    harness.events.take().as_slice(),
                    [NewPaneEvent::OpenTerminal]
                ),
                "{keys}"
            );
        }
        vcx.simulate_keystrokes("up");
        vcx.run_until_parked();
        // A stopped agent still counts. Neither the vanished action
        // nor an unrelated row can take this Enter.
        let mut stopped =
            roster(&serde_json::json!({"items":[{"name":"worker","state":"offline"}]}));
        stopped.update_machines(Some(machines.to_string().as_bytes()));
        harness.agents.update(stopped);
        assert!(!harness.agents.none_registered());
        harness
            .window
            .update(&mut vcx, |_, _, cx| cx.notify())
            .unwrap();
        vcx.refresh().unwrap();
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("start-orchestrator").is_none());
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();
        assert!(harness.events.borrow().is_empty());
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn number_key_activates_row_from_last_presented_list(cx: &mut TestAppContext) {
        let mut initial = Snapshot::default();
        initial.states.insert("lead".into(), "waiting".into());
        initial.states.insert("coder".into(), "busy".into());
        let (harness, mut vcx) = Harness::start("np-number", initial, cx);
        harness
            .window
            .update(&mut vcx, |pane, _, cx| {
                pane.sessions = vec!["lead".into(), "coder".into()];
                cx.notify();
            })
            .unwrap();
        vcx.refresh().unwrap();

        let lead_number = harness
            .window
            .read_with(&vcx, |pane, _| {
                pane.presented
                    .iter()
                    .position(|key| key.contains("lead"))
                    .expect("lead is numbered on the first screen")
                    + 1
            })
            .unwrap();
        assert!(lead_number <= 9);

        // Reorder live agents without redrawing so "coder" now occupies
        // "lead"'s slot in current choices; pressing the number key that was
        // drawn for "lead" must still activate "lead" from `presented`.
        let mut reordered = Snapshot::default();
        reordered.states.insert("coder".into(), "waiting".into());
        reordered.states.insert("lead".into(), "busy".into());
        harness.agents.update(reordered);

        let key = lead_number.to_string();
        let event = gpui::KeyDownEvent {
            keystroke: gpui::Keystroke::parse(&key).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        harness
            .window
            .update(&mut vcx, |pane, _, cx| {
                let live_numbered: Vec<String> = pane
                    .choices()
                    .iter()
                    .filter(|row| NewPane::numbered(row))
                    .map(row_key)
                    .collect();
                assert!(
                    live_numbered[lead_number - 1].contains("coder"),
                    "live choices must have reordered coder into lead's slot: {live_numbered:?}"
                );
                assert!(pane.key(&event, cx));
            })
            .unwrap();
        vcx.run_until_parked();

        let events = harness.events.borrow();
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], NewPaneEvent::Attach(name) if name == "lead"));
        drop(events);
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn disarmed_selection_blocks_enter_after_selected_row_vanishes(cx: &mut TestAppContext) {
        let (harness, mut vcx) = Harness::start("np-disarm", Snapshot::default(), cx);
        harness
            .window
            .update(&mut vcx, |pane, _, cx| {
                pane.set_connections(
                    vec![
                        peer_entry("Zeta Alpha", "peer-zeta-a"),
                        peer_entry("Zeta Beta", "peer-zeta-b"),
                    ],
                    cx,
                );
            })
            .unwrap();
        vcx.simulate_input("zeta");
        vcx.run_until_parked();
        vcx.refresh().unwrap();

        let selected_before = harness
            .window
            .read_with(&vcx, |pane, _| (pane.selected.clone(), pane.disarmed))
            .unwrap();
        assert!(selected_before.0.is_some());
        assert!(!selected_before.1);

        // Remove only the selected peer while a second matching peer remains:
        // selection must disarm instead of silently arming Zeta Beta.
        harness
            .window
            .update(&mut vcx, |pane, _, cx| {
                pane.set_connections(vec![peer_entry("Zeta Beta", "peer-zeta-b")], cx);
            })
            .unwrap();
        vcx.run_until_parked();
        vcx.refresh().unwrap();

        let state_after = harness
            .window
            .read_with(&vcx, |pane, _| (pane.selected.clone(), pane.disarmed))
            .unwrap();
        assert_eq!(state_after.0, None);
        assert!(state_after.1);

        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();
        assert!(harness.events.borrow().is_empty());

        // Deliberate navigation re-arms selection so Enter opens the remaining match.
        vcx.simulate_keystrokes("down enter");
        vcx.run_until_parked();
        let events = harness.events.borrow();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            NewPaneEvent::Connections(Some(Selection::Request(id))) if id == "peer-zeta-b"
        ));
        drop(events);
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn selecting_swarm_row_emits_swarm_event(cx: &mut TestAppContext) {
        let snapshot = busy_lead_snapshot(vec![Swarm {
            name: "alpha-swarm".into(),
            initiator: "lead".into(),
            members: vec!["coord".into(), "coder".into()],
            integration: None,
        }]);
        let (harness, mut vcx) = Harness::start("np-swarm", snapshot, cx);
        harness
            .window
            .update(&mut vcx, |pane, _, cx| {
                pane.sessions = vec!["lead".into(), "coord".into(), "coder".into()];
                cx.notify();
            })
            .unwrap();
        vcx.simulate_input("alpha-swarm");
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();

        let events = harness.events.borrow();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            NewPaneEvent::Swarm {
                initiator,
                name,
                members,
            } if initiator == "lead"
                && name == "alpha-swarm"
                && members == &["coord".to_string(), "coder".to_string()]
        ));
        drop(events);
        harness.close(&mut vcx);
    }
}
