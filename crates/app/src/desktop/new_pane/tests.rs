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
fn search_scoring_highlighting_grouping_and_shelf_rows_rank_and_cap_matches() {
    // Scoring ranks prefix < word-start < substring < metadata < miss.
    assert_eq!(score("Policies", &["Configuration"], "pol"), Some(0));
    assert_eq!(score("Open terminal", &[], "term"), Some(1));
    assert_eq!(score("foo-bar_baz/qux", &[], "baz"), Some(1));
    assert_eq!(score("Responses", &[], "pon"), Some(2));
    assert_eq!(score("Policies", &["Configuration"], "conf"), Some(3));
    assert_eq!(score("Policies", &["Configuration"], "zzz"), None);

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
    assert!(matches!(&rows[0], Row::Heading("VIEWS", note) if note.is_empty()));
    assert!(matches!(&rows[1], Row::Section(0)));
    assert!(matches!(&rows[2], Row::Heading("SESSIONS", note) if note == "5 of 7"));
    assert_eq!(rows.len(), 2 + 1 + GROUP_ROWS);

    // Shelf rows show loading/empty notes, cap at SHELF_ROWS, add Everything only when
    // searching, and always end with Whole(shelf).
    let loading = shelf_rows(Scope::Documents, &[], "", true);
    assert!(matches!(&loading[0], Row::Heading("DOCUMENTS", note) if note == "looking…"));
    assert!(matches!(loading.last(), Some(Row::Whole(Scope::Documents))));

    let empty = shelf_rows(Scope::Sheets, &[], "", false);
    assert!(matches!(&empty[0], Row::Heading("SHEETS", note) if note == "none yet"));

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
    assert!(
        matches!(&idle[0], Row::Heading("DOCUMENTS", note) if note == "50 of 55 · newest first")
    );
    assert_eq!(idle.len(), 1 + SHELF_ROWS + 1);
    assert!(!idle.iter().any(|r| matches!(r, Row::Everything)));

    let searched = shelf_rows(Scope::Documents, &items, "alpha", false);
    assert!(matches!(&searched[0], Row::Heading("DOCUMENTS", note) if note == "2 of 55"));
    assert!(matches!(&searched[1], Row::Item(item) if item.id == "doc-3"));
    assert!(matches!(&searched[2], Row::Item(item) if item.id == "doc-7"));
    assert!(matches!(&searched[3], Row::Everything));
    assert!(matches!(&searched[4], Row::Whole(Scope::Documents)));
}

#[test]
fn agents_prioritization_tree_filtering_folding_and_selection_reconciliation_hold_invariants() {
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

    // Selection reconciliation waits during unread searches unless a row is settled,
    // keeps existing selection while pending.keep is true, and prefers own matches over ancestors.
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

    // sign_in_refusal and opens_terminal map status codes and platform shortcuts accurately.
    assert_eq!(
        sign_in_refusal(ProfileError::Refused(422)),
        "This CLI is not available in this profile."
    );
    assert_eq!(
        sign_in_refusal(ProfileError::Refused(503)),
        "The profile could not start the sign-in session."
    );
    assert_eq!(
        sign_in_refusal(ProfileError::Refused(403)),
        "The profile refused the sign-in."
    );
    assert_eq!(
        sign_in_refusal(ProfileError::Unavailable),
        "The workspace profile connection is unavailable."
    );
    let cmd_enter = if cfg!(target_os = "macos") {
        gpui::Keystroke::parse("cmd-enter").unwrap()
    } else {
        gpui::Keystroke::parse("ctrl-enter").unwrap()
    };
    assert!(opens_terminal(&cmd_enter));
    assert!(!opens_terminal(&gpui::Keystroke::parse("enter").unwrap()));
    assert!(!opens_terminal(
        &gpui::Keystroke::parse("cmd-shift-enter").unwrap()
    ));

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
