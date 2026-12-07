//! Unit tests for the new-pane chooser.

use super::*;
use crate::desktop::agent_groups::MachineHeader;
use agent_interface_roster::{Swarm, views::decisions::Target};

#[test]
fn an_identical_team_read_does_not_redraw() {
    let read = |since: f64, evidence: &str| {
        Ok(Data::Team(Team {
            members: vec![Member {
                name: "worker".into(),
                state_since: Some(since),
                evidence: vec![evidence.into()],
                ..Default::default()
            }],
            ..Default::default()
        }))
    };
    let mut team = None;
    assert!(keep(&mut team, drawn_team(read(10.0, "a"))));
    // Only the read time and evidence differ: nothing drawn changed.
    assert!(!keep(&mut team, drawn_team(read(20.0, "b"))));
    assert!(keep(&mut team, drawn_team(Err("unavailable"))));
}

fn listed(entries: &[(&str, AgentState)]) -> Vec<(String, AgentState)> {
    entries
        .iter()
        .map(|(name, state)| ((*name).to_owned(), *state))
        .collect()
}

fn fix_swarm() -> Swarm {
    Swarm {
        name: "fix".into(),
        initiator: "lead".into(),
        members: vec!["fix-coordinator".into(), "fix-coder".into()],
        ..Default::default()
    }
}

fn started(name: &str) -> agent_groups::Started {
    let review = |reviewer: &str, view: Option<&str>| agent_groups::Review {
        reviewer: reviewer.into(),
        effort: Some("high".into()),
        running: true,
        review: true,
        view: view.map(str::to_owned),
    };
    match name {
        "lead" => agent_groups::Started {
            reviews: vec![
                review("unwatched", None),
                review("watched", Some("run-0193a1b2c3d47e5f8a9b0c1d2e3f4a60")),
            ],
            browser: None,
        },
        "helper" => agent_groups::Started {
            reviews: Vec::new(),
            browser: Some("example.com".into()),
        },
        _ => agent_groups::Started::default(),
    }
}

fn entries() -> Vec<(String, AgentState)> {
    listed(&[
        ("lead", AgentState::Working),
        ("fix-coordinator", AgentState::Working),
        ("fix-coder", AgentState::Idle),
        ("helper", AgentState::Idle),
        ("solo-coder", AgentState::Idle),
    ])
}

/// The list's rows for these folds, every agent here.
fn shown(expanded: &[&str], collapsed: &[&str]) -> Vec<Row> {
    let expanded = expanded.iter().map(|name| (*name).to_owned()).collect();
    let collapsed = collapsed.iter().map(|key| (*key).to_owned()).collect();
    agent_rows(
        &entries(),
        &[fix_swarm()],
        started,
        |_| None,
        (&expanded, &collapsed),
        None,
    )
    .into_iter()
    .map(|row| {
        let choosable = choosable(&row, |_| true);
        Row::Tree(Box::new(row), choosable, String::new())
    })
    .collect()
}

fn answers(found: Vec<(u8, Row)>) -> Vec<Row> {
    found.into_iter().map(|(_, row)| row).collect()
}

fn keys(rows: &[Row]) -> Vec<String> {
    rows.iter().map(row_key).collect()
}

#[test]
fn right_opens_an_agent_down_to_its_swarm_members_and_left_climbs_back() {
    let folded = shown(&[], &[]);
    assert_eq!(
        keys(&folded),
        ["agent:lead:", "agent:helper:", "agent:solo-coder:"]
    );
    assert_eq!(
        step(&folded, "agent:lead:", true),
        Step::Open("lead".into())
    );
    assert_eq!(step(&folded, "agent:lead:", false), Step::Nothing);
    // Nothing under it: no chevron, and → does nothing.
    assert_eq!(step(&folded, "agent:solo-coder:", true), Step::Nothing);

    let open = shown(&["lead"], &[]);
    assert_eq!(
        keys(&open),
        [
            "agent:lead:",
            "review:/lead/0",
            "review:/run-0193a1b2c3d47e5f8a9b0c1d2e3f4a60",
            "swarm:lead/fix",
            "member:fix/fix-coordinator:",
            "member:fix/fix-coder:",
            "agent:helper:",
            "agent:solo-coder:",
        ]
    );
    // The member is a row Enter can reach.
    let choices: Vec<String> = open
        .iter()
        .filter(|row| NewPane::selectable(row))
        .map(row_key)
        .collect();
    assert!(choices.contains(&"member:fix/fix-coder:".to_owned()));
    assert_eq!(
        step(&open, "member:fix/fix-coder:", false),
        Step::Select("swarm:lead/fix".into())
    );
    assert_eq!(step(&open, "member:fix/fix-coder:", true), Step::Nothing);
    assert_eq!(
        step(&open, "swarm:lead/fix", false),
        Step::FoldSwarm(agent_groups::swarm_key("lead", "fix"))
    );
    assert_eq!(
        step(&open, "review:/run-0193a1b2c3d47e5f8a9b0c1d2e3f4a60", false),
        Step::Select("agent:lead:".into())
    );
    assert_eq!(
        step(&open, "agent:lead:", false),
        Step::Close("lead".into())
    );

    // A folded swarm opens with →; ← then goes up to its agent.
    let swarm_folded = shown(&["lead"], &["lead/fix"]);
    assert!(!keys(&swarm_folded).contains(&"member:fix/fix-coder:".to_owned()));
    assert_eq!(
        step(&swarm_folded, "swarm:lead/fix", true),
        Step::OpenSwarm("lead/fix".into())
    );
    assert_eq!(
        step(&swarm_folded, "swarm:lead/fix", false),
        Step::Select("agent:lead:".into())
    );
}

#[test]
fn a_review_without_a_view_here_cannot_be_chosen() {
    let open = shown(&["lead"], &[]);
    let (unwatched, watched) = (&open[1], &open[2]);
    assert!(!NewPane::selectable(unwatched) && !NewPane::numbered(unwatched));
    assert!(NewPane::selectable(watched));
    // Nor one whose agent runs on another machine: its view is there.
    let Row::Tree(row, ..) = watched else {
        unreachable!()
    };
    assert!(matches!(row.as_ref(), agent_groups::Row::Review { .. }));
    assert!(choosable(row, |agent| agent == "lead"));
    assert!(!choosable(row, |_| false));
}

#[test]
fn a_filter_shows_matching_rows_under_their_agents_and_keeps_the_folds() {
    let (expanded, collapsed) = (HashSet::new(), HashSet::new());
    let filtered = |query: &str| {
        let matches = |row: &agent_groups::Row| tree_score(row, |_| None, query).is_some();
        agent_rows(
            &entries(),
            &[fix_swarm()],
            started,
            |_| None,
            (&expanded, &collapsed),
            Some(&matches),
        )
    };
    let coder = filtered("coder");
    assert_eq!(
        coder
            .iter()
            .map(|row| tree_key(row, ""))
            .collect::<Vec<_>>(),
        [
            "agent:lead:",
            "swarm:lead/fix",
            "member:fix/fix-coder:",
            "agent:solo-coder:"
        ]
    );
    // Shown open while something under them shows; nothing under the
    // agent that matched by itself.
    assert!(matches!(
        &coder[0],
        agent_groups::Row::Agent { expanded: true, .. }
    ));
    assert!(matches!(
        &coder[1],
        agent_groups::Row::Swarm { expanded: true, .. }
    ));
    assert!(matches!(
        &coder[3],
        agent_groups::Row::Agent {
            expanded: false,
            ..
        }
    ));
    // A browser by its host, a review by its reviewer.
    let host = filtered("example");
    assert!(
        matches!(&host[..], [agent_groups::Row::Agent { name, .. }, agent_groups::Row::Browser { .. }] if name == "helper")
    );
    assert_eq!(filtered("watched").len(), 3);
    assert!(expanded.is_empty() && collapsed.is_empty());
}

#[test]
fn a_connection_answers_by_the_name_it_shows() {
    let entry = |request: &str, name: Option<&str>| peer_rows::Entry {
        selection: Selection::Request(request.into()),
        name: name.map(str::to_owned),
        peer_id: "ab".repeat(32),
        connected: false,
        badge: None,
        needs: false,
    };
    let connections = [entry("r1", Some("Example")), entry("r2", None)];
    assert_eq!(
        keys(&answers(connection_rows(&connections, ""))),
        ["request:r1", "request:r2", "connections:all"]
    );
    // An unnamed connection matches by the name it shows.
    assert_eq!(
        keys(&answers(connection_rows(&connections, "unnamed"))),
        ["request:r2"]
    );
}

/// The first screen of a workspace with a profile: the terminal, the
/// workspace views, the agents with `lead` open, and the row holding
/// the other views.
fn first_screen() -> Vec<Row> {
    let mut rows = vec![Row::Terminal, Row::Heading("WORKSPACE", String::new())];
    rows.extend((0..SECTIONS.len()).map(Row::Section));
    rows.push(Row::Heading("AGENTS", String::new()));
    rows.extend(shown(&["lead"], &[]));
    rows.push(Row::Heading("MORE", String::new()));
    rows.push(Row::More);
    rows
}

#[test]
fn number_keys_reach_the_first_screens_top_level_rows_after_the_terminal() {
    let rows = first_screen();
    let presented = presented(&rows, &keys(&rows), true);
    // The workspace views, the top-level agents, then Configure & monitor;
    // never the terminal, which Enter alone opens, nor what an agent holds.
    assert_eq!(
        presented,
        [
            "view:Waiting on You",
            "view:Responses",
            "view:Plans",
            "view:Documents",
            "view:Sheets",
            "agent:lead:",
            "agent:helper:",
            "agent:solo-coder:",
            "views:more"
        ]
    );
    let choices = || {
        first_screen()
            .into_iter()
            .filter(NewPane::selectable)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        row_key(&numbered_row(&presented, 3, choices()).unwrap()),
        "view:Plans"
    );
    assert_eq!(
        row_key(&numbered_row(&presented, 6, choices()).unwrap()),
        "agent:lead:"
    );
    // A search or a group draws no numbers, so its rows take none: a
    // number pressed once the prompt is emptied, before the first
    // screen is drawn again, opens nothing rather than a searched row.
    let searched = [Row::Heading("VIEWS", String::new()), Row::Section(4)];
    let none = super::presented(&searched, &keys(&searched), false);
    assert!(none.is_empty());
    assert!(numbered_row(&none, 1, choices()).is_none());
}

#[test]
fn the_folder_text_leaves_the_machine_to_its_tag() {
    let member = Member {
        name: "remote".into(),
        repo: "example/project".into(),
        machine: Some(agent_interface_roster::Machine {
            id: "b".repeat(64),
            name: "build-box".into(),
        }),
        ..Member::default()
    };
    assert_eq!(folder(&member), "example/project");
    let tagged = Member {
        repo: String::new(),
        tags: vec!["writer".into(), "research".into()],
        ..member.clone()
    };
    assert_eq!(folder(&tagged), "writer · research");
    // The tag shows only another machine, and members carry theirs.
    let tag = |name: &str| {
        (name == "fix-coder").then(|| MachineHeader {
            id: "b".repeat(64),
            name: "build-box".into(),
            presence: agent_groups::MachinePresence::Online,
        })
    };
    let rows = agent_rows(
        &entries(),
        &[fix_swarm()],
        started,
        tag,
        (&HashSet::from(["lead".to_owned()]), &HashSet::new()),
        None,
    );
    assert!(rows.iter().any(|row| matches!(row, agent_groups::Row::Member { name, machine: Some(m), .. } if name == "fix-coder" && m.name == "build-box")));
    assert!(matches!(
        &rows[0],
        agent_groups::Row::Agent { machine: None, .. }
    ));
    // The filter finds a member by its machine's tag.
    let on_box: Vec<_> = rows
        .iter()
        .filter(|row| tree_score(row, |_| None, "build-box").is_some())
        .collect();
    assert!(matches!(&on_box[..], [agent_groups::Row::Member { name, .. }] if name == "fix-coder"));
}

#[test]
fn arrows_fold_only_the_agents_list_with_an_empty_filter() {
    assert_eq!(folding(None, "", "right"), Some(true));
    assert_eq!(folding(None, "", "left"), Some(false));
    // With text, the filter's caret moves; elsewhere they do nothing.
    assert_eq!(folding(None, "co", "right"), None);
    assert_eq!(folding(Some(Scope::More), "", "left"), None);
    assert_eq!(folding(None, "", "down"), None);
}

#[test]
fn a_step_changes_the_list_folds_and_selection_it_names() {
    let (mut expanded, mut collapsed, mut selected) = (HashSet::new(), HashSet::new(), None);
    let mut run = |step| apply(step, &mut expanded, &mut collapsed, &mut selected);
    assert!(run(Step::Open("lead".into())));
    assert!(!run(Step::Open("lead".into())));
    assert!(run(Step::FoldSwarm("lead/fix".into())));
    assert!(run(Step::Select("swarm:lead/fix".into())));
    assert!(!run(Step::Nothing));
    assert_eq!(expanded, HashSet::from(["lead".to_owned()]));
    assert_eq!(collapsed, HashSet::from(["lead/fix".to_owned()]));
    assert_eq!(selected.as_deref(), Some("swarm:lead/fix"));
    let mut run = |step| apply(step, &mut expanded, &mut collapsed, &mut selected);
    assert!(run(Step::OpenSwarm("lead/fix".into())));
    assert!(run(Step::Close("lead".into())));
    assert!(expanded.is_empty() && collapsed.is_empty());
}

#[test]
fn the_first_choice_waits_until_every_read_has_landed() {
    let unread = |sessions, team, roster| Unread {
        sessions,
        team,
        roster,
        ..Unread::default()
    };
    let all = Unread {
        sessions: true,
        team: true,
        roster: true,
        documents: true,
        sheets: true,
    };
    // (a) Sessions and team read, the roster with the swarms not yet:
    // a member is still listed alone and the connections are there.
    assert!(reading(None, true, unread(false, false, true)));
    // (b) The team and roster read, the sessions not yet: only remote
    // agents are listed, some of them members of a local initiator.
    assert!(reading(None, true, unread(true, false, false)));
    assert!(reading(None, true, unread(false, true, false)));
    // Without a profile no read is left: no roster, documents or sheets.
    assert!(!reading(None, true, Unread::default()));
    assert!(reading(
        Some(Scope::Agent),
        false,
        unread(false, true, false)
    ));
    assert!(!reading(Some(Scope::More), true, all));
    // The first screen opens on the terminal, which no read changes:
    // Enter alone opens one at once.
    assert!(!reading(None, false, all));
    let first = [Row::Terminal, Row::Session("scratch".into())];
    let (mut selected, mut disarmed) = (None, false);
    reconcile_selection(&first, &mut selected, &mut disarmed, true, |_| true);
    assert_eq!(selected.as_deref(), Some("terminal:open"));

    // While reading, no row of any kind is chosen for the person.
    let mut rows = shown(&[], &[]);
    rows.push(Row::Heading("CONNECTIONS", String::new()));
    rows.push(Row::Connection(None));
    rows.push(Row::Session("scratch".into()));
    let (mut selected, mut disarmed) = (None, false);
    reconcile_selection(&rows, &mut selected, &mut disarmed, true, |_| true);
    assert!(selected.is_none() && !disarmed);
    reconcile_selection(&rows[3..], &mut selected, &mut disarmed, true, |_| true);
    assert!(selected.is_none() && !disarmed);
    // Read, the first row is chosen: the agent most in need.
    reconcile_selection(&rows, &mut selected, &mut disarmed, false, |_| true);
    assert_eq!(selected.as_deref(), Some("agent:lead:"));
    // A list of connections alone still offers its first.
    let (mut selected, mut disarmed) = (None, false);
    reconcile_selection(&rows[4..6], &mut selected, &mut disarmed, false, |_| true);
    assert_eq!(selected.as_deref(), Some("connections:all"));
}

#[test]
fn while_reading_a_fixed_row_is_chosen_only_when_nothing_read_can_outrank_it() {
    let waiting = Pending {
        wait: true,
        keep: true,
    };
    let search = |query: &str, documents: &[Rc<Item>]| {
        let mut groups = Vec::new();
        group(
            &mut groups,
            "TERMINAL",
            fixed_score(&Row::Terminal, query)
                .map(|score| (score, Row::Terminal))
                .into_iter()
                .collect(),
            GROUP_ROWS,
        );
        group(&mut groups, "VIEWS", found_views(query), GROUP_ROWS);
        group(
            &mut groups,
            "DOCUMENTS",
            found_items(documents, query),
            GROUP_ROWS,
        );
        grouped(groups)
    };
    let choose = |rows: &[Row], scope, query, pending| {
        let (mut selected, mut disarmed) = (None, false);
        reconcile_in(
            rows,
            (scope, query),
            &mut selected,
            &mut disarmed,
            pending,
            |_| true,
        );
        selected
    };
    // "sh": the Sheets view starts so; what a read brings at best ties
    // it, and ties keep the views first. Enter works at once.
    let rows = search("sh", &[]);
    assert_eq!(
        choose(&rows, None, "sh", waiting).as_deref(),
        Some("view:Sheets")
    );
    // "fold": the terminal answers only by what is said of it, so a
    // document named so may still come above it. Nothing is chosen...
    let rows = search("fold", &[]);
    assert_eq!(keys(&rows), ["heading:TERMINAL", "terminal:open"]);
    assert_eq!(choose(&rows, None, "fold", waiting), None);
    // ...until the read lands with it on top.
    let folder = [item(Scope::Documents, "d9", "Folder layout", "leo", 0.0)];
    let rows = search("fold", &folder);
    assert_eq!(
        choose(&rows, None, "fold", Pending::default()).as_deref(),
        Some("document:d9")
    );
    // Inside a group, what is read comes above its fixed rows: the row
    // that searches everything waits for the documents...
    let rows = shelf_rows(Scope::Documents, &[], "release", true);
    assert_eq!(
        keys(&rows),
        ["heading:DOCUMENTS", "search:everything", "whole:Documents"]
    );
    assert_eq!(
        choose(&rows, Some(Scope::Documents), "release", waiting),
        None
    );
    // ...and the document that answers is chosen once they land.
    let rows = shelf_rows(Scope::Documents, &documents(), "release", false);
    assert_eq!(
        choose(&rows, Some(Scope::Documents), "release", Pending::default()).as_deref(),
        Some("document:d1")
    );
    // Choosing an agent waits for the team the same way.
    let rows = [Row::Heading("AGENTS", String::new()), Row::Everything];
    assert_eq!(choose(&rows, Some(Scope::Agent), "lead", waiting), None);
    assert!(!settled(&Row::Everything, Some(Scope::More), "x"));
    assert!(!settled(&Row::View(0), Some(Scope::More), "pol"));
    assert!(settled(&Row::View(0), None, "pol"));
    assert!(!settled(&Row::View(0), None, "config"));
    assert!(!settled(&Row::Session("scratch".into()), None, "scratch"));
    // With no text, the first screen still opens on the terminal.
    assert!(settled(&Row::Terminal, None, ""));
}

#[test]
fn a_choice_on_the_first_screen_outlives_the_reads_of_a_reveal() {
    let unread = Unread {
        sessions: true,
        team: true,
        roster: false,
        documents: true,
        sheets: true,
    };
    // Shown again, the first screen reads its agents afresh: it waits
    // for none of them, but keeps what was chosen while they are out.
    let revealed = pending(None, false, unread);
    assert_eq!(
        revealed,
        Pending {
            wait: false,
            keep: true
        }
    );
    // Its documents and sheets only count: nothing chosen waits on them.
    let counting = Unread {
        documents: true,
        sheets: true,
        ..Unread::default()
    };
    assert_eq!(pending(None, false, counting), Pending::default());
    assert!(pending(None, true, counting).wait);
    // An agent chosen before the window hid stays chosen while the
    // reveal has no agents yet, and once they are back.
    let before = first_screen();
    let reveal: Vec<Row> = before
        .iter()
        .filter(|row| !matches!(row, Row::Tree(..)))
        .map(|row| match row {
            Row::Heading(label, note) => Row::Heading(label, note.clone()),
            Row::Terminal => Row::Terminal,
            Row::Section(index) => Row::Section(*index),
            Row::More => Row::More,
            _ => unreachable!(),
        })
        .collect();
    let (mut selected, mut disarmed) = (Some("agent:helper:".to_owned()), false);
    reconcile_in(
        &reveal,
        (None, ""),
        &mut selected,
        &mut disarmed,
        revealed,
        |_| true,
    );
    assert_eq!(selected.as_deref(), Some("agent:helper:"));
    assert!(!disarmed);
    reconcile_in(
        &before,
        (None, ""),
        &mut selected,
        &mut disarmed,
        Pending::default(),
        |_| true,
    );
    assert_eq!(selected.as_deref(), Some("agent:helper:"));
    // With nothing chosen, Enter opens the terminal at once.
    let (mut fresh, mut fresh_disarmed) = (None, false);
    reconcile_in(
        &reveal,
        (None, ""),
        &mut fresh,
        &mut fresh_disarmed,
        revealed,
        |_| true,
    );
    assert_eq!(fresh.as_deref(), Some("terminal:open"));
    // Once the reads land without it, the choice is gone.
    reconcile_in(
        &reveal,
        (None, ""),
        &mut selected,
        &mut disarmed,
        Pending::default(),
        |_| true,
    );
    assert!(selected.is_none() && disarmed);
}

#[test]
fn only_command_enter_alone_opens_a_terminal() {
    let command = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    let key = |text: String| gpui::Keystroke::parse(&text).unwrap();
    assert!(opens_terminal(&key(format!("{command}-enter"))));
    // With Shift it is another shortcut's, bound or not.
    assert!(!opens_terminal(&key(format!("{command}-shift-enter"))));
    assert!(!opens_terminal(&key(format!("{command}-alt-enter"))));
    assert!(!opens_terminal(&key("enter".into())));
    assert!(!opens_terminal(&key(format!("{command}-t"))));
}

#[test]
fn under_a_filter_the_first_choice_is_the_match_not_the_rows_above_it() {
    let (expanded, collapsed) = (HashSet::new(), HashSet::new());
    let matches = |row: &agent_groups::Row| tree_score(row, |_| None, "fix-coder").is_some();
    let rows: Vec<Row> = agent_rows(
        &entries(),
        &[fix_swarm()],
        started,
        |_| None,
        (&expanded, &collapsed),
        Some(&matches),
    )
    .into_iter()
    .map(|row| Row::Tree(Box::new(row), true, String::new()))
    .collect();
    assert_eq!(
        keys(&rows),
        ["agent:lead:", "swarm:lead/fix", "member:fix/fix-coder:"]
    );
    let own = |row: &Row| matches!(row, Row::Tree(line, ..) if matches(line));
    let (mut selected, mut disarmed) = (None, false);
    reconcile_selection(&rows, &mut selected, &mut disarmed, false, own);
    assert_eq!(selected.as_deref(), Some("member:fix/fix-coder:"));
}

#[test]
fn a_same_name_agent_on_another_machine_is_another_row() {
    let agent = || {
        Box::new(agent_groups::Row::Agent {
            name: "worker".into(),
            state: AgentState::Idle,
            machine: None,
            counts: agent_groups::Counts::default(),
            children: false,
            expanded: false,
        })
    };
    let here = Row::Tree(agent(), true, "a".repeat(64));
    let there = Row::Tree(agent(), true, "b".repeat(64));
    assert_ne!(row_key(&here), row_key(&there));
    let presented = vec![row_key(&here)];
    assert!(numbered_row(&presented, 1, vec![there]).is_none());
}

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
fn numbered_selection_keeps_displayed_identity_across_pending_refreshes() {
    let presented = vec!["alpha".into(), "beta".into()];
    assert!(numbered_row(&presented, 1, vec![Row::Session("beta".into())]).is_none());
    let reordered = vec![Row::Session("beta".into()), Row::Session("alpha".into())];
    assert_eq!(
        row_key(&numbered_row(&presented, 1, reordered).unwrap()),
        "alpha"
    );
    assert_eq!(
        row_key(&numbered_row(&presented, 2, vec![Row::Session("beta".into())]).unwrap()),
        "beta"
    );
    assert!(numbered_row(&presented, 0, vec![]).is_none());
    assert!(numbered_row(&presented, 3, vec![Row::Session("gamma".into())]).is_none());
}

#[test]
fn text_ranks_a_row_by_where_its_label_holds_it() {
    assert_eq!(score("Sheets", &[], "sh"), Some(0));
    assert_eq!(score("Feynman", &[], "fey"), Some(0));
    // A word of the label, however the label joins its words.
    assert_eq!(score("Waiting on You", &[], "you"), Some(1));
    assert_eq!(score("agent-interface", &[], "inter"), Some(1));
    assert_eq!(score("Usage", &[], "sag"), Some(2));
    // Its group's name finds it last, so "config" lists that group.
    assert_eq!(score("Policies", &["Configuration"], "config"), Some(3));
    assert_eq!(score("Policies", &["Configuration"], "sheet"), None);
    // No text answers every row alike, so the list keeps its order.
    assert_eq!(score("Plans", &[], ""), Some(0));
    assert_eq!(capped(GROUP_ROWS), "");
    assert_eq!(capped(9), "5 of 9");
}

#[test]
fn tab_looks_inside_a_group_row_and_no_other() {
    assert_eq!(NewPane::inside(&Row::More), Some(Scope::More));
    let agent = VIEWS.iter().position(ViewChoice::asks).unwrap();
    assert_eq!(NewPane::inside(&Row::View(agent)), Some(Scope::Agent));
    assert_eq!(NewPane::inside(&Row::View(0)), None);
    // Documents and Sheets hold their shelves; the other workspace views
    // hold nothing to search inside.
    let shelf = |section| NewPane::inside(&Row::Section(section_index(section)));
    assert_eq!(shelf(Section::Documents), Some(Scope::Documents));
    assert_eq!(shelf(Section::Sheets), Some(Scope::Sheets));
    assert_eq!(shelf(Section::Waiting), None);
    assert_eq!(NewPane::inside(&Row::Whole(Scope::Documents)), None);
    assert_eq!(NewPane::inside(&Row::Terminal), None);
    // Enter alone opens the terminal, so it takes no number; nor does
    // the row that leaves a group.
    assert!(NewPane::selectable(&Row::Terminal) && !NewPane::numbered(&Row::Terminal));
    assert!(!NewPane::numbered(&Row::Everything));
    assert!(NewPane::numbered(&Row::Section(0)) && NewPane::numbered(&Row::More));
    // A session named as a view is still another row.
    assert_ne!(
        row_key(&Row::Session("Plans".into())),
        row_key(&Row::Section(2))
    );
}

#[test]
fn the_first_screen_lists_busy_agents_and_the_three_others_gone_to_last() {
    let agent = |name: &str, state| {
        (
            0,
            vec![Row::Tree(
                Box::new(agent_groups::Row::Agent {
                    name: name.into(),
                    state,
                    machine: None,
                    counts: agent_groups::Counts::default(),
                    children: false,
                    expanded: false,
                }),
                true,
                String::new(),
            )],
        )
    };
    let tree = || {
        vec![
            agent("asks", AgentState::NeedsYou),
            agent("a", AgentState::Idle),
            agent("b", AgentState::Idle),
            agent("c", AgentState::Offline),
            agent("d", AgentState::Idle),
            agent("busy", AgentState::Working),
        ]
    };
    // Never gone to: the busy ones, then the first three others in the
    // tree's order.
    let (shown, note) = first_agents(tree(), &[]);
    assert_eq!(
        keys(&shown),
        [
            "agent:asks:",
            "agent:busy:",
            "agent:a:",
            "agent:b:",
            "agent:c:"
        ]
    );
    assert_eq!(
        note,
        "1 needs you · 1 working · 4 others · type a name for the rest"
    );
    // The others gone to last come first, the one gone to last first;
    // a busy agent gone to stays among the busy ones.
    let recent = ["d", "busy", "b"].map(str::to_owned);
    let (shown, _) = first_agents(tree(), &recent);
    assert_eq!(
        keys(&shown),
        [
            "agent:asks:",
            "agent:busy:",
            "agent:d:",
            "agent:b:",
            "agent:a:"
        ]
    );
    let (shown, note) = first_agents(vec![agent("a", AgentState::Idle)], &recent);
    assert_eq!((shown.len(), note.as_str()), (1, "1 other"));
    // An idle agent whose swarm member needs you is never pushed out by
    // the ones gone to.
    let mut lifted = agent("lifted", AgentState::Idle);
    if let Row::Tree(row, ..) = &mut lifted.1[0]
        && let agent_groups::Row::Agent { counts, .. } = row.as_mut()
    {
        counts.members_need_you = true;
    }
    let mut groups = tree();
    groups.push(lifted);
    let (shown, _) = first_agents(groups, &recent);
    assert_eq!(
        keys(&shown),
        [
            "agent:asks:",
            "agent:busy:",
            "agent:lifted:",
            "agent:d:",
            "agent:b:"
        ]
    );
}

#[test]
fn the_lists_follow_the_bar_and_group_once_each() {
    let workspace: Vec<_> = SECTIONS.iter().map(|section| section.label).collect();
    assert_eq!(
        workspace,
        [
            "Waiting on You",
            "Responses",
            "Plans",
            "Documents",
            "Sheets"
        ]
    );
    // Configuration first, then Monitoring, so each heading is drawn once.
    let split = VIEWS.iter().position(|view| view.monitoring).unwrap();
    assert!(VIEWS[..split].iter().all(|view| !view.monitoring));
    assert!(VIEWS[split..].iter().all(|view| view.monitoring));
    // Settings opens its window, and Interactions the workspace pane.
    let opens = |label| VIEWS.iter().find(|view| view.label == label).unwrap().opens;
    assert!(matches!(opens("Settings"), Opens::Settings));
    assert!(matches!(
        opens("Interactions"),
        Opens::Section(Section::Interactions)
    ));
    // Connections stays in the sessions list and is not listed again.
    assert!(
        !VIEWS
            .iter()
            .any(|view| matches!(view.opens, Opens::View(ViewKind::Connections)))
    );
}

#[test]
fn row_reconciliation_keeps_a_choice_made_while_reading() {
    let rows = vec![
        Row::Heading("SESSIONS", String::new()),
        Row::Session("worker".into()),
    ];
    let (mut selected, mut disarmed) = (None, false);
    reconcile_selection(&rows, &mut selected, &mut disarmed, true, |_| true);
    assert!(selected.is_none());
    // The person's own choice, made while reading, stands.
    selected = Some("worker".into());
    // A reveal may briefly have no rows while fresh data is being read.
    reconcile_selection(&[], &mut selected, &mut disarmed, true, |_| true);
    assert_eq!(selected.as_deref(), Some("worker"));
    let reordered = vec![Row::Session("other".into()), Row::Session("worker".into())];
    reconcile_selection(&reordered, &mut selected, &mut disarmed, false, |_| true);
    assert_eq!(selected.as_deref(), Some("worker"));
    reconcile_selection(&reordered[..1], &mut selected, &mut disarmed, false, |_| {
        true
    });
    assert!(selected.is_none());
    assert!(disarmed);
    reconcile_selection(&rows, &mut selected, &mut disarmed, false, |_| true);
    assert!(selected.is_none());
}

#[test]
fn index_team_members_preserves_first_occurrence_for_duplicates() {
    let make = |name: &str, runtime: &str| agent_interface_roster::views::Member {
        name: name.into(),
        runtime: runtime.into(),
        dir: "/tmp".into(),
        ..Default::default()
    };
    let members = vec![
        make("alpha", "first"),
        make("beta", "second"),
        make("alpha", "duplicate"),
    ];
    let sessions = vec!["alpha".to_owned(), "beta".to_owned()];
    let (all_names, listed_first, listed_order) =
        index_members(&members, &sessions, &Origin::Standalone { socket: None });
    assert!(all_names.contains("alpha"));
    assert!(all_names.contains("beta"));
    assert_eq!(listed_first["alpha"].runtime, "first");
    assert_eq!(listed_order.len(), 2);
    assert_eq!(listed_order[0].name, "alpha");
    assert_eq!(listed_order[1].name, "beta");
}

fn item(shelf: Scope, id: &str, title: &str, author: &str, at: f64) -> Rc<Item> {
    Rc::new(Item::new(
        shelf,
        id.into(),
        title.into(),
        author.into(),
        Some(at),
    ))
}

/// Three documents, newest first as the list is read.
fn documents() -> Vec<Rc<Item>> {
    vec![
        item(Scope::Documents, "d1", "Release notes", "leo", 300.0),
        item(
            Scope::Documents,
            "d2",
            "Sheets migration plan",
            "carol",
            200.0,
        ),
        item(
            Scope::Documents,
            "d3",
            "Onboarding copy review",
            "leo",
            100.0,
        ),
    ]
}

#[test]
fn a_document_answers_by_its_title_then_its_author_or_shelf_newest_first() {
    let items = documents();
    // Its title's start, then a word of it.
    assert_eq!(
        answers_scored(found_items(&items, "re")),
        [(0, "document:d1".to_owned()), (1, "document:d3".to_owned())]
    );
    // Its author's name: both of leo's, newest first.
    assert_eq!(
        keys(&answers(found_items(&items, "leo"))),
        ["document:d1", "document:d3"]
    );
    // The shelf's name finds every document, newest first.
    assert_eq!(
        keys(&answers(found_items(&items, "doc"))),
        ["document:d1", "document:d2", "document:d3"]
    );
    assert!(found_items(&items, "budget").is_empty());
    // Title and author are found whatever their case.
    let shouted = [item(Scope::Sheets, "s1", "ROADMAP Q1", "Carol", 0.0)];
    assert_eq!(
        answers_scored(found_items(&shouted, "q1")),
        [(1, "sheet:s1".to_owned())]
    );
    assert_eq!(
        answers_scored(found_items(&shouted, "carol")),
        [(3, "sheet:s1".to_owned())]
    );
    assert_eq!(found_items(&shouted, "sheets").len(), 1);
}

fn answers_scored(found: Vec<(u8, Row)>) -> Vec<(u8, String)> {
    found
        .into_iter()
        .map(|(score, row)| (score, row_key(&row)))
        .collect()
}

#[test]
fn a_search_ranks_documents_and_sheets_among_the_other_groups() {
    let sheets = vec![
        item(Scope::Sheets, "s1", "Shipping tracker", "carol", 50.0),
        item(Scope::Sheets, "s2", "Budget", "dave", 40.0),
    ];
    let search = |query: &str, sessions: Vec<(u8, Row)>| {
        let mut groups = Vec::new();
        group(&mut groups, "VIEWS", found_views(query), GROUP_ROWS);
        group(
            &mut groups,
            "DOCUMENTS",
            found_items(&documents(), query),
            GROUP_ROWS,
        );
        group(
            &mut groups,
            "SHEETS",
            found_items(&sheets, query),
            GROUP_ROWS,
        );
        group(&mut groups, "TMUX SESSIONS", sessions, usize::MAX);
        keys(&grouped(groups))
    };
    // "sh": the Sheets view first, then what starts so, each under its
    // kind; a sheet by its author's name too.
    assert_eq!(
        search("sh", vec![(2, Row::Session("bash".into()))]),
        [
            "heading:VIEWS",
            "view:Sheets",
            "heading:DOCUMENTS",
            "document:d2",
            "heading:SHEETS",
            "sheet:s1",
            "sheet:s2",
            "heading:TMUX SESSIONS",
            "bash"
        ]
    );
    // A session whose name starts with the text comes before a
    // document that holds it as a word.
    assert_eq!(
        search("migr", vec![(0, Row::Session("migrate".into()))]),
        [
            "heading:TMUX SESSIONS",
            "migrate",
            "heading:DOCUMENTS",
            "document:d2"
        ]
    );
    // A kind shows five rows, and its heading says how many it found.
    let many: Vec<Rc<Item>> = (0..7)
        .map(|n| item(Scope::Documents, &format!("d{n}"), "Notes", "leo", 0.0))
        .collect();
    let mut groups = Vec::new();
    group(
        &mut groups,
        "DOCUMENTS",
        found_items(&many, "notes"),
        GROUP_ROWS,
    );
    let rows = grouped(groups);
    assert_eq!(rows.len(), 1 + GROUP_ROWS);
    assert!(matches!(&rows[0], Row::Heading("DOCUMENTS", note) if note == "5 of 7"));
}

#[test]
fn inside_a_shelf_its_items_come_newest_first_and_the_last_row_opens_the_view() {
    let items = documents();
    let note = |rows: &[Row]| match &rows[0] {
        Row::Heading(_, note) => note.clone(),
        _ => panic!("no heading"),
    };
    let rows = shelf_rows(Scope::Documents, &items, "", false);
    assert_eq!(
        keys(&rows),
        [
            "heading:DOCUMENTS",
            "document:d1",
            "document:d2",
            "document:d3",
            "whole:Documents"
        ]
    );
    assert_eq!(note(&rows), "3 · newest first");
    // Text filters by name or author; the row that searches everything
    // for it comes before the one that opens the view.
    let rows = shelf_rows(Scope::Documents, &items, "leo", false);
    assert_eq!(
        keys(&rows),
        [
            "heading:DOCUMENTS",
            "document:d1",
            "document:d3",
            "search:everything",
            "whole:Documents"
        ]
    );
    assert_eq!(note(&rows), "2 of 3");
    // Being read, it says so; read and empty, it says that.
    let rows = shelf_rows(Scope::Sheets, &[], "", true);
    assert_eq!(keys(&rows), ["heading:SHEETS", "whole:Sheets"]);
    assert_eq!(note(&rows), "looking…");
    assert_eq!(note(&shelf_rows(Scope::Sheets, &[], "", false)), "none yet");
    // A long shelf lists its newest and counts the rest.
    let many: Vec<Rc<Item>> = (0..SHELF_ROWS + 2)
        .map(|n| item(Scope::Sheets, &format!("s{n}"), "Tracker", "leo", 0.0))
        .collect();
    let rows = shelf_rows(Scope::Sheets, &many, "", false);
    assert_eq!(rows.len(), SHELF_ROWS + 2);
    assert_eq!(note(&rows), "50 of 52 · newest first");
    assert_eq!(
        note(&shelf_rows(Scope::Sheets, &many, "track", false)),
        "50 of 52"
    );
    // Nothing but a shelf has rows of its own here.
    assert!(shelf_rows(Scope::More, &items, "", false).is_empty());
}

#[test]
fn a_shelf_waits_for_its_own_read_and_a_search_for_every_read() {
    let documents = Unread {
        documents: true,
        ..Unread::default()
    };
    let sheets = Unread {
        sheets: true,
        ..Unread::default()
    };
    assert!(reading(None, true, documents) && reading(None, true, sheets));
    assert!(!reading(None, false, documents));
    assert!(reading(Some(Scope::Documents), false, documents));
    assert!(!reading(Some(Scope::Documents), true, sheets));
    assert!(reading(Some(Scope::Sheets), false, sheets));
    assert!(!reading(Some(Scope::Agent), true, sheets));
}

#[test]
fn a_document_or_sheet_opens_by_its_link_in_its_section() {
    let [document, ..] = &documents()[..] else {
        unreachable!()
    };
    assert_eq!(
        document.link().target,
        Target::Document {
            document_id: "d1".into()
        }
    );
    assert_eq!(document.link().title, "Release notes");
    let sheet = item(Scope::Sheets, "s1", "Tracker", "leo", 0.0);
    assert_eq!(
        sheet.link().target,
        Target::Sheet {
            sheet_id: "s1".into()
        }
    );
    // A sheet and a document of one ID are two rows.
    let twin = item(Scope::Documents, "s1", "Tracker", "leo", 0.0);
    assert_ne!(
        row_key(&Row::Item(sheet.clone())),
        row_key(&Row::Item(twin))
    );
    assert!(NewPane::selectable(&Row::Item(sheet)));
    assert!(NewPane::selectable(&Row::Whole(Scope::Sheets)));
    assert!(!settled(
        &Row::Whole(Scope::Sheets),
        Some(Scope::Sheets),
        ""
    ));
}

#[test]
fn sheets_list_the_one_changed_last_first_and_name_their_owner() {
    let record = |n: u8, title: &str, updated: &str, agent: Option<&str>| {
        let id = |n: u8| format!("{n:032x}");
        serde_json::from_value::<sheets::Record>(serde_json::json!({
            "sheet_id": id(n), "title": title, "author_id": id(100),
            "author_name": "first-name", "agent_name": agent,
            "revision_id": id(200 + n), "current_revision_id": id(200 + n),
            "parent_revision_id": null,
            "created_at": "2026-12-01T00:00:00Z", "updated_at": updated,
            "editor_kind": "agent", "editor_id": null, "editor_name": null,
            "calculation_engine": "ironcalc", "calculation_version": "0.9.1",
            "tabs": [], "content_sha256": "0".repeat(64)
        }))
        .unwrap()
    };
    let items = sheet_items(vec![
        record(1, "Older", "2026-12-02T00:00:00Z", Some("leo")),
        record(2, "Newer", "2026-12-05T00:00:00Z", None),
        record(3, "Unknown time", "not a time", Some("carol")),
    ]);
    let titles: Vec<&str> = items.iter().map(|item| item.title.as_str()).collect();
    assert_eq!(titles, ["Newer", "Older", "Unknown time"]);
    // An owner no longer registered keeps the name it published under.
    assert_eq!(items[0].author, "first-name");
    assert_eq!(items[1].author, "leo");
    assert_eq!(items[0].shelf, Scope::Sheets);
    assert_eq!(items[0].id, format!("{:032x}", 2));
}

#[test]
fn a_workspace_view_counts_what_its_list_read_holds() {
    assert_eq!(counted(1, false, ("sheet", "sheets")), "1 sheet");
    assert_eq!(counted(0, false, ("sheet", "sheets")), "0 sheets");
    assert_eq!(
        counted(12, false, ("document", "documents")),
        "12 documents"
    );
    // A read that left some out says there are more.
    assert_eq!(
        counted(500, true, ("document", "documents")),
        "500+ documents"
    );
}

#[test]
fn the_letters_that_answer_are_where_the_rank_finds_them() {
    fn at<'a>(label: &'a str, query: &str) -> Option<&'a str> {
        matched(label, query).map(|range| &label[range])
    }
    // Its start, then a word's start, then anywhere, case ignored.
    assert_eq!(matched("Sheets", "sh"), Some(0..2));
    assert_eq!(matched("Waiting on You", "you"), Some(11..14));
    assert_eq!(at("agent-interface", "inter"), Some("inter"));
    assert_eq!(matched("Usage", "sag"), Some(1..4));
    // A word's start before an earlier place inside a word.
    assert_eq!(matched("pushed shells", "sh"), Some(7..9));
    assert_eq!(at("Onboarding Copy", "copy"), Some("Copy"));
    // Letters that are more than one byte keep their bounds.
    assert_eq!(at("Café notes", "é n"), Some("é n"));
    assert_eq!(at("ÉCOLE plan", "éco"), Some("ÉCO"));
    // A letter lowered to two answers only as both.
    assert_eq!(at("İzmir", "i̇z"), Some("İz"));
    assert_eq!(matched("İzmir", "iz"), None);
    // Only its group answers, or nothing: no letters are marked.
    assert_eq!(matched("Policies", "config"), None);
    assert_eq!(matched("Plans", ""), None);
    // Marked wherever the rank says the label itself answers.
    for (label, query) in [
        ("Sheets", "sh"),
        ("Waiting on You", "you"),
        ("Usage", "sag"),
        ("Policies", "config"),
        ("Release notes", "zzz"),
    ] {
        let answers = score(label, &["Configuration"], query).is_some_and(|score| score < 3);
        assert_eq!(
            matched(label, query).is_some(),
            answers,
            "{label} / {query}"
        );
    }
}
