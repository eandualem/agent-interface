//! Unit tests for the new-pane chooser.

use super::*;

#[test]
fn same_name_replacement_cannot_inherit_displayed_agent_selection() {
    let (_dir, connection) = crate::roster::content::tests::provider_joined("a");
    let origin = Origin::Bound(connection);
    let mut member = Member {
        name: "worker".into(),
        registration_id: Some("1234567890abcdef1234567890abcdef".into()),
        ..Member::default()
    };
    let original = origin.agent_view(&member).unwrap();
    let key = row_key(&Row::Pick(original.clone()));
    member.registration_id = Some("abcdef1234567890abcdef1234567890".into());
    let replacement = origin.agent_view(&member).unwrap();
    assert!(
        numbered_row(
            std::slice::from_ref(&key),
            1,
            vec![Row::Pick(replacement.clone())]
        )
        .is_none()
    );
    let mut selected = Some(key);
    let mut disarmed = false;
    reconcile_selection(
        &[Row::Pick(replacement)],
        &mut selected,
        &mut disarmed,
        false,
        |_| true,
    );
    assert!(selected.is_none() && disarmed);
    member.registration_id = None;
    assert!(origin.agent_view(&member).is_none());
    member.registration_id = Some("invalid".into());
    assert!(origin.agent_view(&member).is_none());
    // A registration a profile accepts still opens no agent view without one.
    member.registration_id = Some("abcdef1234567890abcdef1234567890".into());
    assert!(origin.agent_view(&member).is_some());
    assert!(
        Origin::Standalone { socket: None }
            .agent_view(&member)
            .is_none()
    );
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
                String::new(),
            )],
        )
    };
    let lifted = agent_groups::Counts {
        members_working: true,
        ..Default::default()
    };
    let (shown, note) = first_agents(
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
    assert_eq!(
        note,
        "1 needs you · 1 working · 5 others · type a name for the rest"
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
        .map(|row| Row::Tree(Box::new(row), true, String::new()))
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
    assert_eq!(folding(Some(Scope::More), "", "left"), None);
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
    .map(|row| Row::Tree(Box::new(row), true, String::new()))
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
        index_members(&members, &["alpha".into(), "plain".into()], &origin);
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

    use agent_interface_core::{View, ViewKind};
    use agent_interface_roster::{
        Snapshot, Swarm,
        views::decisions::{Link, Target},
    };
    use gpui::{TestAppContext, VisualTestContext};

    use super::super::*;
    use crate::desktop::{
        agent_status::LiveAgents,
        peer_inbox::Selection,
        tests::{FakeBackbone, FakeReply},
        views::{Section, peer_rows},
    };

    const DOCUMENT_FIXTURE: &str =
        include_str!("../../../../roster/src/views/fixtures/document-summary.json");
    const SHEET_FIXTURE: &str =
        include_str!("../../../../roster/src/views/fixtures/sheet-description.json");

    struct Harness {
        server: FakeBackbone,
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
            let server = FakeBackbone::start(label);
            let doc_value: serde_json::Value = serde_json::from_str(DOCUMENT_FIXTURE).unwrap();
            let sheet_value: serde_json::Value = serde_json::from_str(SHEET_FIXTURE).unwrap();
            server.route(
                "GET",
                "/api/documents?limit=100",
                FakeReply::ok(serde_json::json!({
                    "items": [doc_value],
                    "has_more": false,
                    "next_before_id": null,
                })),
            );
            server.route(
                "GET",
                "/api/sheets?limit=50",
                FakeReply::ok(serde_json::json!({
                    "items": [sheet_value],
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

            let window = cx.add_window(move |window, cx| {
                let mut pane = NewPane::new_bound("pane-1".into(), connection, agents, window, cx)
                    .expect("bound agents match connection");
                let focus = pane.field.read(cx).focus.clone();
                window.focus(&focus, cx);
                pane.placement = None;
                let view = cx.entity();
                cx.subscribe(&view, move |_, _, event, _| {
                    events_sink.borrow_mut().push(clone_event(event));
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

    fn clone_event(event: &NewPaneEvent) -> NewPaneEvent {
        match event {
            NewPaneEvent::OpenTerminal => NewPaneEvent::OpenTerminal,
            NewPaneEvent::Attach(s) => NewPaneEvent::Attach(s.clone()),
            NewPaneEvent::Remote(a, b) => NewPaneEvent::Remote(a.clone(), b.clone()),
            NewPaneEvent::OpenView(v) => NewPaneEvent::OpenView(v.clone()),
            NewPaneEvent::OpenSection(s) => NewPaneEvent::OpenSection(*s),
            NewPaneEvent::Settings => NewPaneEvent::Settings,
            NewPaneEvent::Browser(s) => NewPaneEvent::Browser(s.clone()),
            NewPaneEvent::Swarm {
                initiator,
                name,
                members,
            } => NewPaneEvent::Swarm {
                initiator: initiator.clone(),
                name: name.clone(),
                members: members.clone(),
            },
            NewPaneEvent::Connections(s) => NewPaneEvent::Connections(s.clone()),
            NewPaneEvent::OpenLink(link) => NewPaneEvent::OpenLink(link.clone()),
        }
    }

    fn peer_entry(name: &str, peer_id: &str) -> peer_rows::Entry {
        peer_rows::Entry {
            selection: Selection::Request(peer_id.into()),
            name: Some(name.into()),
            peer_id: peer_id.into(),
            connected: true,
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
    fn typing_view_query_and_pressing_enter_emits_open_view(cx: &mut TestAppContext) {
        let (harness, mut vcx) = Harness::start("np-view", Snapshot::default(), cx);
        vcx.simulate_input("policies");
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();

        let events = harness.events.borrow();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            NewPaneEvent::OpenView(view) if *view == View::of(ViewKind::Policies)
        ));
        drop(events);
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn tab_on_documents_scopes_prompt_and_escape_clears_query_before_leaving(
        cx: &mut TestAppContext,
    ) {
        let (harness, mut vcx) = Harness::start("np-scope-doc", Snapshot::default(), cx);
        // Move from Terminal (0) across Waiting(1), Responses(2), Plans(3) to Documents(4).
        for _ in 0..4 {
            vcx.simulate_keystrokes("down");
        }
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
    fn tab_on_configure_and_monitor_scopes_into_more_and_backspace_leaves(cx: &mut TestAppContext) {
        let (harness, mut vcx) = Harness::start("np-scope-more", Snapshot::default(), cx);
        // Move up once from Terminal wraps around to the last row (Configure & monitor).
        vcx.simulate_keystrokes("up");
        vcx.simulate_keystrokes("tab");
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        assert_eq!(
            harness
                .window
                .read_with(&vcx, |pane, _| pane.scope)
                .unwrap(),
            Some(Scope::More)
        );

        vcx.simulate_keystrokes("backspace");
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
    fn number_key_activates_row_from_last_presented_list(cx: &mut TestAppContext) {
        let (harness, mut vcx) = Harness::start("np-number", Snapshot::default(), cx);
        vcx.refresh().unwrap();
        let presented = harness
            .window
            .read_with(&vcx, |pane, _| pane.presented.clone())
            .unwrap();
        assert!(
            presented.len() >= 2,
            "first screen should present numbered workspace sections"
        );

        vcx.simulate_keystrokes("2");
        vcx.run_until_parked();

        let events = harness.events.borrow();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            NewPaneEvent::OpenSection(Section::Responses)
        ));
        drop(events);
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn platform_enter_opens_terminal_while_another_row_is_selected(cx: &mut TestAppContext) {
        let (harness, mut vcx) = Harness::start("np-term-key", Snapshot::default(), cx);
        vcx.simulate_input("policies");
        vcx.run_until_parked();
        vcx.refresh().unwrap();

        let chord = if cfg!(target_os = "macos") {
            "cmd-enter"
        } else {
            "ctrl-enter"
        };
        vcx.simulate_keystrokes(chord);
        vcx.run_until_parked();

        let events = harness.events.borrow();
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], NewPaneEvent::OpenTerminal));
        drop(events);
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn disarmed_selection_blocks_enter_after_selected_row_vanishes(cx: &mut TestAppContext) {
        let (harness, mut vcx) = Harness::start("np-disarm", Snapshot::default(), cx);
        harness
            .window
            .update(&mut vcx, |pane, _, cx| {
                pane.set_connections(vec![peer_entry("Zeta Peer", "peer-zeta")], cx);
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

        // Removing the selected connection row disarms selection on the next draw.
        harness
            .window
            .update(&mut vcx, |pane, _, cx| {
                pane.set_connections(Vec::new(), cx);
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

    #[gpui::test]
    fn selecting_browser_row_emits_browser_event(cx: &mut TestAppContext) {
        let (harness, mut vcx) = Harness::start("np-browser", busy_lead_snapshot(Vec::new()), cx);
        harness
            .window
            .update(&mut vcx, |pane, _, cx| {
                pane.sessions = vec!["lead".into()];
                pane.set_browsers(vec![("lead".into(), "docs.example.test".into())], cx);
            })
            .unwrap();
        vcx.simulate_input("docs.example.test");
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();

        let events = harness.events.borrow();
        assert_eq!(events.len(), 1);
        assert!(matches!(&events[0], NewPaneEvent::Browser(agent) if agent == "lead"));
        drop(events);
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn selecting_connection_row_emits_connections_event(cx: &mut TestAppContext) {
        let (harness, mut vcx) = Harness::start("np-conn", Snapshot::default(), cx);
        harness
            .window
            .update(&mut vcx, |pane, _, cx| {
                pane.set_connections(vec![peer_entry("Partner Studio", "peer-42")], cx);
            })
            .unwrap();
        vcx.simulate_input("partner");
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_keystrokes("enter");
        vcx.run_until_parked();

        let events = harness.events.borrow();
        assert_eq!(events.len(), 1);
        assert!(matches!(
            &events[0],
            NewPaneEvent::Connections(Some(Selection::Request(id))) if id == "peer-42"
        ));
        drop(events);
        harness.close(&mut vcx);
    }
}
