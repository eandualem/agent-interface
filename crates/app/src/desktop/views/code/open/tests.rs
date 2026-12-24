use std::{
    collections::BTreeMap,
    fs,
    time::{Duration, Instant},
};

use agent_interface_code::{
    known::{KnownRepository, KnownWorktree},
    place,
    repository::{Repository, Worktree},
};

use super::*;
use crate::desktop::{agent_status::LocalAgent, views::code::test_support::*};

#[gpui::test]
fn row_opens_newest_worktree_tag_opens_its_own_and_back_keeps_list(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, wt_b) = init_repo_with_worktrees(dir.path());
    // Make wt_b newer than wt_a by touching a changed file in wt_b.
    fs::write(
        wt_b.join("src/beta_only.rs"),
        "pub fn beta() { let x = 1; }\n",
    )
    .unwrap();

    let (repos, _) = new_test_repos("p-open-row-tag", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    // Give wt_b strictly higher last_work than wt_a so newest is unambiguous.
    let now = now_unix_secs();
    repos.update(cx, |r, _| {
        if let Some(state) = r.repos.get_mut(&common) {
            for wt in &mut state.known.worktrees {
                if wt.top == wt_b {
                    wt.last_work = now;
                } else if wt.top == wt_a {
                    wt.last_work = now - 120;
                } else {
                    wt.last_work = now - 300;
                }
            }
        }
        r.rebuild_entries();
    });

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code
    });
    // Set search query, shelf, and cursor on the list before opening.
    window
        .update(&mut visual, |code, _, cx| {
            code.list.query = "sample".into();
            code.list.sort = (listing::Sort::Title, true);
            code.list.cursor = Some(common.to_string_lossy().into_owned());
            code.open_repo(common.clone(), cx);
        })
        .unwrap();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    window
        .read_with(&visual, |code, _| {
            assert_eq!(code.open.as_ref().unwrap().top, wt_b);
        })
        .unwrap();

    // Going back keeps list query, sort, and cursor intact.
    window
        .update(&mut visual, |code, _, cx| code.back(cx))
        .unwrap();
    window
        .read_with(&visual, |code, _| {
            assert!(!code.is_open());
            assert_eq!(code.list.query, "sample");
            assert_eq!(code.list.sort, (listing::Sort::Title, true));
            assert_eq!(
                code.list.cursor.as_deref(),
                Some(common.to_string_lossy().as_ref())
            );
        })
        .unwrap();

    // Opening a specific tag opens that exact worktree (wt_a), and then
    // opening the repository row remembers wt_a as last open.
    window
        .update(&mut visual, |code, _, cx| {
            code.open_worktree(common.clone(), wt_a.clone(), cx);
        })
        .unwrap();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    window
        .read_with(&visual, |code, _| {
            assert_eq!(code.open.as_ref().unwrap().top, wt_a);
        })
        .unwrap();

    window
        .update(&mut visual, |code, _, cx| {
            code.back(cx);
            code.open_repo(common.clone(), cx);
        })
        .unwrap();
    window
        .read_with(&visual, |code, _| {
            assert_eq!(code.open.as_ref().unwrap().top, wt_a);
        })
        .unwrap();

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn switching_worktrees_remembers_each_and_carries_file_only_on_first_visit(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, wt_b) = init_repo_with_worktrees(dir.path());
    let wt_c = dir.path().join("wt-c");
    fixtures::git(
        &main_top,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/gamma",
            wt_c.to_str().unwrap(),
        ],
    );
    fs::write(wt_c.join("src/gamma.rs"), "pub fn gamma() {}\n").unwrap();
    fixtures::git(&wt_c, &["add", "-A"]);
    fixtures::git(&wt_c, &["commit", "-qm", "gamma work"]);
    let wt_c = wt_c.canonicalize().unwrap();

    // Make src/shared.rs long enough in wt_a and wt_b so line 42 is real.
    let long_shared = |tag: &str| -> String {
        (1..=300)
            .map(|i| format!("pub fn shared_{tag}_{i}() {{}}\n"))
            .collect()
    };
    fs::write(wt_a.join("src/shared.rs"), long_shared("a")).unwrap();
    fixtures::git(&wt_a, &["add", "-A"]);
    fixtures::git(&wt_a, &["commit", "-qm", "expand shared a"]);
    fs::write(wt_b.join("src/shared.rs"), long_shared("b")).unwrap();
    fixtures::git(&wt_b, &["add", "-A"]);
    fixtures::git(&wt_b, &["commit", "-qm", "expand shared b"]);

    let (repos, _) = new_test_repos("p-switch-memory", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code
    });

    // Open A, select src/shared.rs, set line 42 and AllFiles mode.
    window
        .update(&mut visual, |code, _, cx| {
            code.open_worktree(common.clone(), wt_a.clone(), cx);
        })
        .unwrap();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    window
        .update(&mut visual, |code, _, cx| {
            code.set_files_mode(FilesMode::AllFiles, cx);
            code.select_file("src/shared.rs".into(), cx);
            code.file.update(cx, |file, cx| file.go_to_line(42, cx));
            code.save_open_memory(cx);
            // First visit to B where src/shared.rs also changed -> keeps src/shared.rs at line 42.
            code.open_worktree(common.clone(), wt_b.clone(), cx);
        })
        .unwrap();
    wait_code_cx(cx, &window, |c, app| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
            && c.file.read(app).is_idle()
    });
    super::super::test_core::draw_window(&mut visual);
    window
        .read_with(&visual, |code, cx| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.top, wt_b);
            assert_eq!(open.mode, FilesMode::Changed);
            assert_eq!(open.file.as_deref(), Some("src/shared.rs"));
            assert_eq!(open.first_line, 42);
            assert_eq!(code.file.read(cx).position(cx), 42);
        })
        .unwrap();

    // First visit to C from src/shared.rs (which did NOT change in C) -> C's first changed file.
    window
        .update(&mut visual, |code, _, cx| {
            code.open_worktree(common.clone(), wt_c.clone(), cx);
        })
        .unwrap();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.top, wt_c);
            assert_eq!(open.file.as_deref(), Some("src/gamma.rs"));
            assert_eq!(open.first_line, 0);
        })
        .unwrap();

    // Returning to A restores A's mode, file, and line exactly as left.
    window
        .update(&mut visual, |code, _, cx| {
            code.open_worktree(common.clone(), wt_a.clone(), cx);
        })
        .unwrap();
    wait_code_cx(cx, &window, |c, app| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
            && c.file.read(app).is_idle()
    });
    super::super::test_core::draw_window(&mut visual);
    window
        .read_with(&visual, |code, cx| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.top, wt_a);
            assert_eq!(open.mode, FilesMode::AllFiles);
            assert_eq!(open.file.as_deref(), Some("src/shared.rs"));
            assert_eq!(open.first_line, 42);
            assert_eq!(code.file.read(cx).position(cx), 42);
        })
        .unwrap();

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn slow_answer_for_previous_worktree_is_dropped_after_switching(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, wt_b) = init_repo_with_worktrees(dir.path());

    let (repos, _) = new_test_repos("p-slow-drop", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let gate_a = TestGate::new();
    let gate_b_read = TestGate::new();
    let gate_b_tree = TestGate::new();
    let ga = Arc::clone(&gate_a);
    let gbr = Arc::clone(&gate_b_read);
    let gbt = Arc::clone(&gate_b_tree);
    let target_a = wt_a.clone();
    let target_b_read = wt_b.clone();
    let target_b_tree = wt_b.clone();

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.read_gate = Some(Arc::new(move |top: &Path| {
            if top == target_a {
                ga.pause();
            } else if top == target_b_read {
                gbr.pause();
            }
        }));
        code.tree_hook = Some(Arc::new(move |top: &Path| {
            if top == target_b_tree {
                gbt.pause();
            }
            None
        }));
        code
    });

    // Expire freshness so opening A runs the Read worker (pausing on gate).
    repos.update(cx, |r, _| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
    });
    window
        .update(&mut visual, |code, _, cx| {
            code.open_worktree(common.clone(), wt_a.clone(), cx);
        })
        .unwrap();
    gate_a.wait_entered(cx);
    let old_token_a = window
        .read_with(&visual, |code, _| {
            code.open.as_ref().unwrap().read_job.as_ref().unwrap().token
        })
        .unwrap();

    // Switch to B while A is blocked; hold B's Read job and deliver A's
    // late ReadAnswer while B's Read job is active.
    window
        .update(&mut visual, |code, _, cx| {
            code.open_worktree(common.clone(), wt_b.clone(), cx);
        })
        .unwrap();
    gate_b_read.wait_entered(cx);
    let b_read_token = window
        .read_with(&visual, |code, _| {
            code.open.as_ref().unwrap().read_job.as_ref().unwrap().token
        })
        .unwrap();
    assert_ne!(b_read_token, old_token_a);
    window
        .update(&mut visual, |code, _, cx| {
            code.apply_read_answer(
                ReadAnswer {
                    token: old_token_a,
                    outcome: ReadOutcome::FolderGone {
                        read_seq: code.repos.read(cx).next_read_seq(),
                        repo: None,
                    },
                },
                cx,
            );
        })
        .unwrap();
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(
                open.read_job.as_ref().map(|j| j.token),
                Some(b_read_token),
                "stale ReadAnswer from A must not displace B's active ReadJob"
            );
            assert!(!open.worktree_gone);
            assert_eq!(open.store_error, None);
        })
        .unwrap();

    // Release B's Read job, hold B's Tree job, and deliver A's late
    // TreeAnswer::Error while B's Tree job is active.
    gate_b_read.release();
    gate_b_tree.wait_entered(cx);
    let b_tree_token = window
        .read_with(&visual, |code, _| {
            code.open.as_ref().unwrap().tree_job.as_ref().unwrap().token
        })
        .unwrap();
    assert_ne!(b_tree_token, old_token_a);
    window
        .update(&mut visual, |code, _, cx| {
            code.apply_tree_answer(
                TreeAnswer::Error {
                    token: old_token_a,
                    message: "stale tree error from A".into(),
                },
                cx,
            );
        })
        .unwrap();
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(
                open.tree_job.as_ref().map(|j| j.token),
                Some(b_tree_token),
                "stale TreeAnswer from A must not displace B's active TreeJob"
            );
            assert_eq!(open.error, None);
        })
        .unwrap();

    // Release B's Tree job and A's cancelled Read worker: B finishes with its tree.
    gate_b_tree.release();
    gate_a.release();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.top == wt_b && o.is_idle() && o.tree.is_some())
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.top, wt_b);
            assert!(!open.worktree_gone);
            assert_eq!(open.error, None);
            assert_eq!(open.store_error, None);
            assert!(
                open.tree
                    .as_ref()
                    .unwrap()
                    .tree
                    .find_file("src/beta_only.rs")
                    .is_some()
            );
        })
        .unwrap();

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn clean_worktree_opens_all_files_and_shows_choose_a_file(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, _, _) = init_repo_with_worktrees(dir.path());

    let (repos, _) = new_test_repos("p-clean-wt", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code
    });
    window
        .update(&mut visual, |code, _, cx| {
            code.open_worktree(common.clone(), main_top.clone(), cx);
        })
        .unwrap();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    super::super::test_core::draw_window(&mut visual);
    super::super::test_core::draw_window(&mut visual);

    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.mode, FilesMode::AllFiles);
            assert_eq!(open.file, None);
            assert!(
                code.text_selection
                    .borrow()
                    .texts()
                    .iter()
                    .any(|t| t == "Choose a file")
            );
        })
        .unwrap();

    // Attempting to switch to Changed on a clean worktree is ignored.
    window
        .update(&mut visual, |code, _, cx| {
            code.set_files_mode(FilesMode::Changed, cx);
        })
        .unwrap();
    window
        .read_with(&visual, |code, _| {
            assert_eq!(code.open.as_ref().unwrap().mode, FilesMode::AllFiles);
        })
        .unwrap();

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn drag_over_file_name_copies_without_opening_and_selection_scales_with_viewport(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let now = now_unix_secs();
    let common = PathBuf::from("/virtual/large-repo/.git");
    let top = PathBuf::from("/virtual/large-repo");
    let mut initial = BTreeMap::new();
    initial.insert(
        "p-virtual-list".to_owned(),
        vec![KnownRepository {
            common: common.clone(),
            name: "large-repo".into(),
            default_branch: Some("main".into()),
            last_work: now,
            subject: "many files".into(),
            worktrees: vec![KnownWorktree {
                top: top.clone(),
                name: "main".into(),
                branch: Some("main".into()),
                head: Some("1".repeat(40)),
                committer_time: now,
                subject: "many files".into(),
                is_main: true,
                is_default: true,
                last_work: now,
                changed_files: 0,
                total_added: 0,
                total_removed: 0,
                counts_known: true,
            }],
        }],
    );
    let (repos, _) = new_test_repos("p-virtual-list", initial, cx);
    wait_for(cx, &repos, |r| r.known_loaded);

    let paths: Vec<String> = (0..5_000).map(|i| format!("file-{i:04}.rs")).collect();
    let mut tree = FileTree::from_paths(paths);
    let read = Arc::new(WorktreeRead::from_changes(WorktreeChanges {
        base: None,
        no_common_ancestor: false,
        files: vec![ChangedFile {
            path: "file-0001.rs".into(),
            from: None,
            status: ChangeStatus::Modified,
            added: Some(3),
            removed: Some(1),
            binary: false,
        }],
        total_added: 3,
        total_removed: 1,
        last_work: now,
    }));
    tree.apply_changes(&read.changes.files);

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open = Some(Opened {
            common: common.clone(),
            top: top.clone(),
            mode: FilesMode::AllFiles,
            file: None,
            first_line: 0,
            worktree_gone: false,
            pending_intent: None,
            user_picked_mode: false,
            user_picked_file: false,
            user_touched: false,
            read: Some(Arc::clone(&read)),
            read_began: None,
            tree: Some(TreeStanding {
                of: Arc::clone(&read),
                tree,
            }),
            failed_tree_of: None,
            read_job: None,
            watched: Watched::new(0),
            tree_job: None,
            error: None,
            store_error: None,
            open_dirs: BTreeSet::new(),
            dirs_rev: 0,
            files_scroll: ScrollHandle::new(),
            files_height: Rc::new(Cell::new(240.0)),
            scroll_file_row: Rc::new(Cell::new(None)),
            worktrees_scroll: ScrollHandle::new(),
            scroll_open_worktree: Rc::new(Cell::new(false)),
            worktree_order: WorktreeOrder::default(),
        });
        code
    });

    visual.simulate_resize(gpui::size(px(1000.0), px(360.0)));
    super::super::test_core::draw_window(&mut visual);
    super::super::test_core::draw_window(&mut visual);

    // Registered selection texts scale with the ~15 visible rows, NOT 5,000 files.
    let (registered_count, name_bounds, badge_bounds) = window
        .read_with(&visual, |code, _| {
            let sel = code.text_selection.borrow();
            let texts = sel.texts();
            let name_idx = texts
                .iter()
                .position(|t| t == "file-0001.rs")
                .expect("file-0001.rs visible");
            let badge_idx = texts
                .iter()
                .position(|t| t == "M")
                .expect("M badge visible");
            assert!(
                name_idx < badge_idx,
                "row_text must register file name before its change badge"
            );
            (
                texts.len(),
                sel.painted_at(name_idx).expect("name bounds"),
                sel.painted_at(badge_idx).expect("badge bounds"),
            )
        })
        .unwrap();
    assert!(
        registered_count < 80,
        "registered selection texts must scale with viewport, got {registered_count} for 5,000 files"
    );

    // Drag across the whole changed row ("file-0001.rs" through "M"),
    // trigger a redraw, then Cmd-C copies name BEFORE letter and opens no file.
    let y = name_bounds.center().y;
    let start = point(name_bounds.left() + px(1.0), y);
    let end = point(badge_bounds.right() + px(1.0), y);
    visual.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::default());
    visual.simulate_mouse_move(
        end,
        Some(gpui::MouseButton::Left),
        gpui::Modifiers::default(),
    );
    visual.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::default());
    super::super::test_core::draw_window(&mut visual);

    window
        .update(&mut visual, |code, _, cx| {
            assert_eq!(code.open.as_ref().unwrap().file, None);
            let copy = gpui::Keystroke {
                modifiers: gpui::Modifiers::secondary_key(),
                key: "c".into(),
                key_char: None,
            };
            assert!(code.notice_key(&copy, cx));
        })
        .unwrap();
    let copied = visual
        .read_from_clipboard()
        .and_then(|item| item.text())
        .unwrap_or_default();
    let name_pos = copied
        .find("file-0001")
        .unwrap_or_else(|| panic!("expected file-0001 in {copied:?}"));
    let letter_pos = copied
        .rfind('M')
        .unwrap_or_else(|| panic!("expected M badge in {copied:?}"));
    assert!(
        name_pos < letter_pos,
        "expected file name before change letter, got {copied:?}"
    );

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn two_worktrees_with_same_name_each_open_their_own(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let main_top = dir.path().join("repo");
    fs::create_dir_all(&main_top).unwrap();
    fixtures::git(&main_top, &["init", "-q", "-b", "main"]);
    fs::write(main_top.join("base.txt"), "base\n").unwrap();
    fixtures::git(&main_top, &["add", "-A"]);
    fixtures::git(&main_top, &["commit", "-qm", "init"]);

    // Two detached worktrees whose folder basenames are both "shared-name".
    let dir_a = dir.path().join("box-a/shared-name");
    let dir_b = dir.path().join("box-b/shared-name");
    fs::create_dir_all(dir_a.parent().unwrap()).unwrap();
    fs::create_dir_all(dir_b.parent().unwrap()).unwrap();
    fixtures::git(
        &main_top,
        &["worktree", "add", "-q", "--detach", dir_a.to_str().unwrap()],
    );
    fixtures::git(
        &main_top,
        &["worktree", "add", "-q", "--detach", dir_b.to_str().unwrap()],
    );
    fs::write(dir_a.join("only_in_a.rs"), "pub fn a() {}\n").unwrap();
    fs::write(dir_b.join("only_in_b.rs"), "pub fn b() {}\n").unwrap();

    let main_canon = main_top.canonicalize().unwrap();
    let top_a = dir_a.canonicalize().unwrap();
    let top_b = dir_b.canonicalize().unwrap();
    let common = place::find(&main_canon).unwrap().common;

    let (repos, _) = new_test_repos("p-dup-wt-name", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_canon.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code
    });

    window
        .update(&mut visual, |code, _, cx| {
            code.open_worktree(common.clone(), top_a.clone(), cx);
        })
        .unwrap();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.top, top_a);
            assert_eq!(open.file.as_deref(), Some("only_in_a.rs"));
        })
        .unwrap();

    window
        .update(&mut visual, |code, _, cx| {
            code.open_worktree(common.clone(), top_b.clone(), cx);
        })
        .unwrap();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.top, top_b);
            assert_eq!(open.file.as_deref(), Some("only_in_b.rs"));
        })
        .unwrap();

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn scan_and_open_reads_keep_later_started_read_even_when_older_fails(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

    let (repos, _) = new_test_repos("p-scan-vs-open-order", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    // Expire freshness so the next scan reads wt_a again, and gate that scan
    // right after it takes its read_seq (the older read).
    let scan_gate = TestGate::new();
    let sg = Arc::clone(&scan_gate);
    let target = wt_a.clone();
    repos.update(cx, |r, cx| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
        r.scan_worktree_gate = Some(Arc::new(move |top: &Path| {
            if top == target {
                sg.pause();
            }
        }));
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    scan_gate.wait_entered(cx);

    // Write a new change to wt_a AFTER the scan took its lower read_seq,
    // then start an open read (which takes a higher read_seq) and let it finish.
    fs::write(wt_a.join("src/after_open.rs"), "pub fn fresh() {}\n").unwrap();
    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        code
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    wait_for(cx, &repos, |r| {
        r.worktree_read(&common, &wt_a).is_some_and(|rd| {
            rd.changes
                .files
                .iter()
                .any(|f| f.path == "src/after_open.rs")
        })
    });
    let (seq_after_open, repo_arc) = repos.read_with(cx, |r, _| {
        let state = &r.repos[&common];
        (
            state.worktree_applied_seq[&wt_a],
            state.repo.clone().unwrap(),
        )
    });

    // Now release the older scan AND also simulate an older WorktreeError:
    // neither may overwrite the newer open read.
    scan_gate.release();
    wait_for(cx, &repos, |r| !r.scanning);
    repos.update(cx, |r, _| {
        r.apply_answer(Answer::WorktreeError {
            scan_id: None,
            read_seq: seq_after_open.saturating_sub(1),
            common: common.clone(),
            top: wt_a.clone(),
            repo: Some(repo_arc),
            error: "stale failure".into(),
        });
    });

    repos.read_with(cx, |r, _| {
        assert_eq!(r.worktree_error(&common, &wt_a), None);
        let rd = r.worktree_read(&common, &wt_a).unwrap();
        assert_eq!(r.repos[&common].worktree_applied_seq[&wt_a], seq_after_open);
        assert!(
            rd.changes
                .files
                .iter()
                .any(|f| f.path == "src/after_open.rs")
        );
    });

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn new_untracked_file_from_scan_appears_in_all_files_keeping_open_folders_and_file(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());
    fs::create_dir_all(wt_a.join("docs/sub")).unwrap();
    fs::write(wt_a.join("docs/sub/guide.md"), "# Guide\n").unwrap();

    let (repos, _) = new_test_repos("p-scan-untracked", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        code
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });

    // Switch to All files, open "docs", select "src/only_a.rs".
    window
        .update(&mut visual, |code, _, cx| {
            code.set_files_mode(FilesMode::AllFiles, cx);
            let docs_idx = {
                let tree = &code.open.as_ref().unwrap().tree.as_ref().unwrap().tree;
                tree.visible_index_of(tree.find_dir("docs").unwrap())
                    .unwrap()
            };
            code.toggle_dir(docs_idx, "docs".into(), cx);
            code.select_file("src/only_a.rs".into(), cx);
        })
        .unwrap();

    // Add a brand-new untracked file and trigger a scan (expiring freshness).
    fs::write(wt_a.join("docs/brand_new.txt"), "hello\n").unwrap();
    repos.update(cx, |r, cx| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| {
        r.worktree_read(&common, &wt_a).is_some_and(|rd| {
            rd.changes
                .files
                .iter()
                .any(|f| f.path == "docs/brand_new.txt")
        })
    });
    wait_code(cx, &window, |c| {
        c.open.as_ref().is_some_and(|o| {
            o.is_idle()
                && o.tree
                    .as_ref()
                    .is_some_and(|t| t.tree.find_file("docs/brand_new.txt").is_some())
        })
    });

    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.file.as_deref(), Some("src/only_a.rs"));
            assert!(open.open_dirs.contains("docs"));
            let tree = &open.tree.as_ref().unwrap().tree;
            assert!(
                tree.visible_index_of(tree.find_file("docs/brand_new.txt").unwrap())
                    .is_some(),
                "docs must stay expanded so docs/brand_new.txt is visible"
            );
        })
        .unwrap();

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn choosing_another_file_does_not_cancel_worktree_reads(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

    let (repos, _) = new_test_repos("p-no-cancel-file", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let gate = TestGate::new();
    let g = Arc::clone(&gate);

    // Expire freshness so opening wt_a launches a Read job paused on gate.
    repos.update(cx, |r, _| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
    });
    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.read_gate = Some(Arc::new(move |_| g.pause()));
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        code
    });

    gate.wait_entered(cx);

    // Select another file while the worktree read is paused on the gate.
    window
        .update(&mut visual, |code, _, cx| {
            code.select_file("src/only_a.rs".into(), cx);
            assert!(
                !code
                    .open
                    .as_ref()
                    .unwrap()
                    .read_job
                    .as_ref()
                    .unwrap()
                    ._cancel
                    .0
                    .load(Ordering::Acquire),
                "choosing another file must not cancel the worktree's read"
            );
        })
        .unwrap();

    gate.release();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.file.as_deref(), Some("src/only_a.rs"));
            assert!(open.tree.is_some());
        })
        .unwrap();

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn worktrees_order_stays_stable_when_agent_starts_working(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

    let (repos, _) = new_test_repos("p-wt-order-stable", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        code
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });

    let (order_before, last_top, last_name) = window
        .read_with(&visual, |code, cx| {
            let order = code.open.as_ref().unwrap().worktree_order.tops.clone();
            let last_top = order.last().unwrap().clone();
            let last_name = code
                .repos
                .read(cx)
                .repo_state(&common)
                .unwrap()
                .known
                .worktrees
                .iter()
                .find(|w| w.top == last_top)
                .unwrap()
                .name
                .clone();
            (order, last_top, last_name)
        })
        .unwrap();
    assert_eq!(order_before.len(), 3);

    super::super::test_core::draw_window(&mut visual);
    let left_before = window
        .read_with(&visual, |code, _| {
            let sel = code.text_selection.borrow();
            let idx = sel
                .texts()
                .iter()
                .rposition(|t| *t == last_name)
                .expect("last worktree name registered before working");
            sel.painted_at(idx)
                .expect("last worktree name painted before working")
                .left()
        })
        .unwrap();

    // An agent starts working in the last worktree: the symbol updates,
    // while the row order does NOT move under the pointer and the name's
    // left edge stays fixed in place.
    repos.update(cx, |r, cx| {
        r.canonical_folders
            .insert(last_top.clone(), Some(last_top.clone()));
        r.local_agents = vec![LocalAgent {
            name: "swift".into(),
            folder: last_top.clone(),
            working: true,
            swarm: false,
        }];
        r.rebuild_entries();
        cx.notify();
    });
    cx.run_until_parked();
    super::super::test_core::draw_window(&mut visual);

    window
        .read_with(&visual, |code, cx| {
            assert!(code.repos.read(cx).is_worktree_working(&last_top));
            assert_eq!(
                code.open.as_ref().unwrap().worktree_order.tops,
                order_before,
                "Worktrees row order must not reorder when an agent starts working"
            );
            let sel = code.text_selection.borrow();
            let idx = sel
                .texts()
                .iter()
                .rposition(|t| *t == last_name)
                .expect("last worktree name registered after working");
            let left_after = sel
                .painted_at(idx)
                .expect("last worktree name painted after working")
                .left();
            assert_eq!(
                left_after, left_before,
                "Worktrees row name must stay aligned when an agent starts working"
            );
        })
        .unwrap();

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn worktrees_list_scrolls_to_open_worktree_and_responds_to_wheel(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let main_top = dir.path().join("wt-scroll-repo");
    fs::create_dir_all(main_top.join("src")).unwrap();
    fs::write(main_top.join("README.md"), "# wt-scroll-repo\n").unwrap();
    fs::write(main_top.join("src/lib.rs"), "pub fn main_item() {}\n").unwrap();
    fixtures::git(&main_top, &["init", "-q", "-b", "main"]);
    fixtures::git(&main_top, &["add", "-A"]);
    fixtures::git(&main_top, &["commit", "-qm", "initial commit"]);
    for idx in 1..16 {
        let wt = dir.path().join(format!("wt-scroll-{idx:02}"));
        fixtures::git(
            &main_top,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                &format!("branch-{idx:02}"),
                wt.to_str().unwrap(),
            ],
        );
    }
    let main_top = main_top.canonicalize().unwrap();
    let common = place::find(&main_top).unwrap().common;

    let (repos, _) = new_test_repos("p-wt-scroll-16", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open_worktree(common.clone(), main_top.clone(), cx);
        code
    });
    visual.simulate_resize(gpui::size(px(1200.0), px(800.0)));
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });

    let (first_name, last_top, last_name) = window
        .read_with(&visual, |code, cx| {
            let order = &code.open.as_ref().unwrap().worktree_order.tops;
            assert_eq!(order.len(), 16);
            let first_top = order.first().unwrap().clone();
            let last_top = order.last().unwrap().clone();
            let wts = &code
                .repos
                .read(cx)
                .repo_state(&common)
                .unwrap()
                .known
                .worktrees;
            let name_of = |top: &Path| wts.iter().find(|w| w.top == top).unwrap().name.clone();
            (name_of(&first_top), last_top.clone(), name_of(&last_top))
        })
        .unwrap();

    // a) Open the worktree that is last in worktree_order.tops; after draws,
    //    its name is painted inside the five-row code-worktrees-list bounds.
    window
        .update(&mut visual, |code, _, cx| {
            code.back(cx);
            code.open_worktree(common.clone(), last_top.clone(), cx);
        })
        .unwrap();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.top == last_top && o.is_idle() && o.tree.is_some())
    });
    super::super::test_core::draw_window(&mut visual);
    super::super::test_core::draw_window(&mut visual);

    let list_bounds = window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            let list_bounds = open.worktrees_scroll.bounds();
            assert!(
                (list_bounds.size.height - px(5.0 * files::FILE_ROW_HEIGHT)).abs() <= px(1.0),
                "expected 5-row Worktrees list height, got {:?}",
                list_bounds.size.height
            );
            let sel = code.text_selection.borrow();
            let painted_of = |name: &str| {
                sel.texts()
                    .iter()
                    .rposition(|t| t == name)
                    .and_then(|idx| sel.painted_at(idx))
            };
            let inside = |bounds: Option<gpui::Bounds<gpui::Pixels>>| {
                bounds.is_some_and(|b| {
                    b.top() >= list_bounds.top() - px(1.0)
                        && b.bottom() <= list_bounds.bottom() + px(1.0)
                })
            };
            assert!(
                inside(painted_of(&last_name)),
                "opened last worktree {last_name:?} must be painted inside list bounds {list_bounds:?}: {:?}",
                painted_of(&last_name)
            );
            assert!(
                !inside(painted_of(&first_name)),
                "first worktree {first_name:?} should be scrolled above list bounds {list_bounds:?}: {:?}",
                painted_of(&first_name)
            );
            list_bounds
        })
        .unwrap();

    // b) Wheel scroll upwards over the list: first name enters bounds, last
    //    leaves bounds, and a further draw does not pull the open worktree back.
    visual.simulate_event(gpui::ScrollWheelEvent {
        position: list_bounds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(1000.0))),
        ..Default::default()
    });
    super::super::test_core::draw_window(&mut visual);
    super::super::test_core::draw_window(&mut visual);

    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.top, last_top, "scrolling must keep the open worktree");
            let list_bounds = open.worktrees_scroll.bounds();
            let sel = code.text_selection.borrow();
            let painted_of = |name: &str| {
                sel.texts()
                    .iter()
                    .rposition(|t| t == name)
                    .and_then(|idx| sel.painted_at(idx))
            };
            let inside = |bounds: Option<gpui::Bounds<gpui::Pixels>>| {
                bounds.is_some_and(|b| {
                    b.top() >= list_bounds.top() - px(1.0)
                        && b.bottom() <= list_bounds.bottom() + px(1.0)
                })
            };
            assert!(
                inside(painted_of(&first_name)),
                "first worktree {first_name:?} must be inside list bounds after wheel up: {:?}",
                painted_of(&first_name)
            );
            assert!(
                !inside(painted_of(&last_name)),
                "last worktree {last_name:?} must be outside list bounds after wheel up: {:?}",
                painted_of(&last_name)
            );
        })
        .unwrap();

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn counts_read_by_open_repository_show_in_list(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());
    // Seed store with only known metadata (counts_known = false, repo = None),
    // without running a scan, then open wt_a so the open worker reads it.
    let now = now_unix_secs();
    let mut initial = BTreeMap::new();
    initial.insert(
        "p-open-sync-list".to_owned(),
        vec![KnownRepository {
            common: common.clone(),
            name: "sample-repo".into(),
            default_branch: Some("main".into()),
            last_work: now,
            subject: "alpha work".into(),
            worktrees: vec![
                KnownWorktree {
                    top: main_top.clone(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    head: None,
                    committer_time: now - 10,
                    subject: "initial commit".into(),
                    is_main: true,
                    is_default: true,
                    last_work: now - 10,
                    changed_files: 0,
                    total_added: 0,
                    total_removed: 0,
                    counts_known: false,
                },
                KnownWorktree {
                    top: wt_a.clone(),
                    name: "feat/alpha".into(),
                    branch: Some("feat/alpha".into()),
                    head: None,
                    committer_time: now,
                    subject: "alpha work".into(),
                    is_main: false,
                    is_default: false,
                    last_work: now,
                    changed_files: 0,
                    total_added: 0,
                    total_removed: 0,
                    counts_known: false,
                },
            ],
        }],
    );
    let (repos, _) = new_test_repos("p-open-sync-list", initial, cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.read_with(cx, |r, _| {
        assert!(r.worktree_tags(0).is_empty());
    });

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        code
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    wait_for(cx, &repos, |r| !r.worktree_tags(0).is_empty());

    repos.read_with(cx, |r, _| {
        let tags = r.worktree_tags(0);
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].top, wt_a);
        assert!(tags[0].total_added > 0);
    });

    super::super::test_core::close_window(&mut visual, window);
}

#[test]
fn visible_window_clamps_offset_beyond_shorter_list() {
    assert_eq!(files::visible_window(0, -500.0, 240.0), 0..0);
    // 20 rows (480 px) inside 240 px viewport with stale offset -10,000 px:
    // clamps to max_top = 240 px (first = 10) instead of returning empty 20..20.
    let r = files::visible_window(20, -10_000.0, 240.0);
    assert!(
        r.start <= 10 && r.end == 20,
        "expected rows near end, got {r:?}"
    );
    // List shorter than viewport (5 rows = 120 px < 240 px) with huge offset:
    assert_eq!(files::visible_window(5, -10_000.0, 240.0), 0..5);
}

#[gpui::test]
fn opened_from_known_with_read_held_takes_scan_changes_and_preserves_carry_on_fast_switch(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, wt_b) = init_repo_with_worktrees(dir.path());
    let wt_c = dir.path().join("wt-c");
    fixtures::git(
        &main_top,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feat/gamma",
            wt_c.to_str().unwrap(),
        ],
    );
    let long_shared = |tag: &str| -> String {
        (1..=300)
            .map(|i| format!("pub fn shared_{tag}_{i}() {{}}\n"))
            .collect()
    };
    fs::write(wt_a.join("src/shared.rs"), long_shared("a")).unwrap();
    fixtures::git(&wt_a, &["add", "-A"]);
    fixtures::git(&wt_a, &["commit", "-qm", "expand shared a"]);
    fs::write(wt_b.join("src/shared.rs"), long_shared("b")).unwrap();
    fixtures::git(&wt_b, &["add", "-A"]);
    fixtures::git(&wt_b, &["commit", "-qm", "expand shared b"]);
    fs::write(wt_c.join("src/shared.rs"), long_shared("c")).unwrap();
    fixtures::git(&wt_c, &["add", "-A"]);
    fixtures::git(&wt_c, &["commit", "-qm", "gamma work"]);
    let wt_c = wt_c.canonicalize().unwrap();

    let now = now_unix_secs();
    let make_known = |top: &Path, name: &str, is_main: bool| KnownWorktree {
        top: top.to_path_buf(),
        name: name.into(),
        branch: Some(name.into()),
        head: None,
        committer_time: now,
        subject: "known".into(),
        is_main,
        is_default: is_main,
        last_work: now,
        changed_files: 0,
        total_added: 0,
        total_removed: 0,
        counts_known: false,
    };
    let mut initial = BTreeMap::new();
    initial.insert(
        "p-known-held".to_owned(),
        vec![KnownRepository {
            common: common.clone(),
            name: "sample-repo".into(),
            default_branch: Some("main".into()),
            last_work: now,
            subject: "known".into(),
            worktrees: vec![
                make_known(&main_top, "main", true),
                make_known(&wt_a, "feat/alpha", false),
                make_known(&wt_b, "feat/beta", false),
                make_known(&wt_c, "feat/gamma", false),
            ],
        }],
    );
    let (repos, _) = new_test_repos("p-known-held", initial, cx);
    wait_for(cx, &repos, |r| r.known_loaded);

    let gate_a = TestGate::new();
    let ga = Arc::clone(&gate_a);
    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.read_gate = Some(Arc::new(move |_| ga.pause()));
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        code
    });
    gate_a.wait_entered(cx);

    // While open's read is held, a scan delivers changes: the first changed
    // file of wt_a is chosen from the opening intent.
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.tree.is_some() && o.tree_job.is_none())
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.mode, FilesMode::Changed);
            assert!(
                open.file.is_some(),
                "first changed file must be chosen when scan arrives during held read"
            );
        })
        .unwrap();

    // Release gate, pick src/shared.rs at line 42 on wt_a, then clear
    // store freshness/changes for wt_b and hold wt_b's read while switching
    // A -> B (fast) -> C, verifying B was not saved as visited and carry
    // reaches C; then test A -> B with scan arriving while B's read is held.
    gate_a.release();
    wait_for(cx, &repos, |r| !r.scanning);
    wait_code(cx, &window, |c| {
        c.open.as_ref().is_some_and(Opened::is_idle)
    });

    let gate_b = TestGate::new();
    let gb = Arc::clone(&gate_b);
    let target_b = wt_b.clone();
    repos.update(cx, |r, _| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.changes.remove(&wt_b);
            state.worktree_read_at.remove(&wt_b);
        }
    });
    window
        .update(&mut visual, |code, _, cx| {
            code.select_file("src/shared.rs".into(), cx);
            code.file.update(cx, |file, cx| file.go_to_line(42, cx));
            code.save_open_memory(cx);
            code.read_gate = Some(Arc::new(move |top: &Path| {
                if top == target_b {
                    gb.pause();
                }
            }));
            // Switch A -> B (B has no store changes, read held) -> C immediately.
            code.open_worktree(common.clone(), wt_b.clone(), cx);
        })
        .unwrap();
    gate_b.wait_entered(cx);
    window
        .update(&mut visual, |code, _, cx| {
            code.open_worktree(common.clone(), wt_c.clone(), cx);
        })
        .unwrap();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.top == wt_c && o.is_idle() && o.tree.is_some())
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.file.as_deref(), Some("src/shared.rs"));
            assert_eq!(open.first_line, 42);
            assert!(
                !code
                    .worktree_memory
                    .contains_key(&(common.clone(), wt_b.clone())),
                "leaving B before its first tree must not save B as visited"
            );
        })
        .unwrap();
    gate_b.release();

    // Now open B from C (carrying src/shared.rs @ 42) with B's read held
    // and let a scan deliver B's changes: carried file and line must win.
    let gate_b2 = TestGate::new();
    let gb2 = Arc::clone(&gate_b2);
    let target_b2 = wt_b.clone();
    window
        .update(&mut visual, |code, _, cx| {
            code.read_gate = Some(Arc::new(move |top: &Path| {
                if top == target_b2 {
                    gb2.pause();
                }
            }));
            code.open_worktree(common.clone(), wt_b.clone(), cx);
        })
        .unwrap();
    gate_b2.wait_entered(cx);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.top == wt_b && o.tree.is_some() && o.tree_job.is_none())
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.file.as_deref(), Some("src/shared.rs"));
            assert_eq!(open.first_line, 42);
        })
        .unwrap();
    gate_b2.release();
    wait_code(cx, &window, |c| {
        c.open.as_ref().is_some_and(Opened::is_idle)
    });
    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn scan_read_begun_then_open_read_begun_keeps_newer_open_file_in_changed_and_all_files(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

    let (repos, _) = new_test_repos("p-scan-then-open", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let scan_gate = TestGate::new();
    let sg = Arc::clone(&scan_gate);
    let target = wt_a.clone();
    repos.update(cx, |r, cx| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
        r.scan_worktree_gate = Some(Arc::new(move |top: &Path| {
            if top == target {
                sg.pause();
            }
        }));
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    scan_gate.wait_entered(cx);

    // Open read starts AFTER scan took its seq, and pauses at its gate.
    let open_gate = TestGate::new();
    let og = Arc::clone(&open_gate);
    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.read_gate = Some(Arc::new(move |_| og.pause()));
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        code
    });
    open_gate.wait_entered(cx);

    // Release scan first (without the new file), then write the new file
    // and release open: scan must not cancel open, and open's file lands in
    // both Changed and All files.
    scan_gate.release();
    wait_for(cx, &repos, |r| !r.scanning);
    fs::write(wt_a.join("src/written_for_open.rs"), "pub fn newly() {}\n").unwrap();
    open_gate.release();
    wait_code(cx, &window, |c| {
        c.open.as_ref().is_some_and(|o| {
            o.is_idle()
                && o.tree
                    .as_ref()
                    .is_some_and(|t| t.tree.find_file("src/written_for_open.rs").is_some())
        })
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert!(
                open.read
                    .as_ref()
                    .unwrap()
                    .rows
                    .iter()
                    .any(|r| r.path == "src/written_for_open.rs")
            );
            assert!(
                open.tree
                    .as_ref()
                    .unwrap()
                    .tree
                    .find_file("src/written_for_open.rs")
                    .is_some()
            );
        })
        .unwrap();
    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn open_read_held_then_newer_scan_failure_shows_error_and_matching_rows(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

    let (repos, _) = new_test_repos("p-held-then-fail", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let expected_rows = repos.read_with(cx, |r, _| {
        r.worktree_read(&common, &wt_a).unwrap().rows.clone()
    });
    let repo_arc = repos.read_with(cx, |r, _| r.repos[&common].repo.clone().unwrap());

    let gate = TestGate::new();
    let g = Arc::clone(&gate);
    let read_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rc = Arc::clone(&read_calls);

    repos.update(cx, |r, _| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
    });
    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.read_gate = Some(Arc::new(move |_| {
            rc.fetch_add(1, Ordering::SeqCst);
            g.pause();
        }));
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        code
    });
    gate.wait_entered(cx);

    // Write a new file so the held open read WOULD produce different rows
    // if accepted, then apply a newer scan failure (higher seq) to store.
    fs::write(wt_a.join("src/ignored_after_fail.rs"), "pub fn x() {}\n").unwrap();
    repos.update(cx, |r, cx| {
        let fail_seq = r.next_read_seq();
        assert!(r.apply_worktree_error(
            None,
            fail_seq,
            &common,
            wt_a.clone(),
            Some(&repo_arc),
            "Git failed to read changes".into(),
        ));
        r.rebuild_entries();
        cx.notify();
    });

    gate.release();
    wait_code(cx, &window, |c| {
        c.open.as_ref().is_some_and(Opened::is_idle)
    });
    window
        .read_with(&visual, |code, cx| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(
                open.store_error.as_deref(),
                Some("Git failed to read changes")
            );
            assert_eq!(open.read.as_ref().unwrap().rows, expected_rows);
            assert_eq!(code.open_changed_count(open, cx), Some(expected_rows.len()));
            assert_eq!(read_calls.load(Ordering::SeqCst), 1);
        })
        .unwrap();
    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn commit_on_main_before_click_and_during_waiting_scan_both_show_no_changed_files(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, _, _) = init_repo_with_worktrees(dir.path());
    fs::write(main_top.join("README.md"), "# Dirty before commit\n").unwrap();

    let (repos, _) = new_test_repos("p-commit-main", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);
    repos.read_with(cx, |r, _| {
        assert_eq!(
            r.worktree_read(&common, &main_top)
                .unwrap()
                .changes
                .files
                .len(),
            1
        );
    });

    // Part 1: commit on main, expire freshness, click open -> 0 changed files.
    fixtures::git(&main_top, &["add", "-A"]);
    fixtures::git(&main_top, &["commit", "-qm", "commit dirty readme"]);
    repos.update(cx, |r, _| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
    });
    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open_worktree(common.clone(), main_top.clone(), cx);
        code
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert!(open.read.as_ref().unwrap().changes.files.is_empty());
            assert_eq!(open.mode, FilesMode::AllFiles);
        })
        .unwrap();
    window
        .update(&mut visual, |code, _, cx| code.back(cx))
        .unwrap();

    // Part 2: dirty main again, scan reads repo R0 and waits before worktree,
    // commit on main, open and finish (reads R1 -> 0 changes), release scan
    // AND also deliver a stale-R0 answer with a HIGHER read_seq so
    // `worktree_base_matches` (not just read_seq) is proven to reject it
    // without advancing `worktree_applied_seq`.
    let repo_r0 = repos.read_with(cx, |r, _| r.repos[&common].repo.clone().unwrap());
    fs::write(main_top.join("README.md"), "# Second dirty edit\n").unwrap();
    let scan_gate = TestGate::new();
    let sg = Arc::clone(&scan_gate);
    let target_main = main_top.clone();
    repos.update(cx, |r, cx| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
        r.scan_worktree_gate = Some(Arc::new(move |top: &Path| {
            if top == target_main {
                sg.pause();
            }
        }));
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    scan_gate.wait_entered(cx);

    fixtures::git(&main_top, &["add", "-A"]);
    fixtures::git(&main_top, &["commit", "-qm", "commit while scan waits"]);
    window
        .update(&mut visual, |code, _, cx| {
            code.open_worktree(common.clone(), main_top.clone(), cx);
        })
        .unwrap();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });

    // Release waiting scan (which holds R0 and sees the committed edit as changed).
    scan_gate.release();
    wait_for(cx, &repos, |r| !r.scanning);
    cx.run_until_parked();

    // Also deliver a stale-base R0 answer with a HIGHER read_seq than the
    // applied R1 read: `worktree_base_matches` must reject it without moving
    // `worktree_applied_seq` forward.
    let seq_after_r1 = repos.read_with(cx, |r, _| r.repos[&common].worktree_applied_seq[&main_top]);
    let stale_dirty = Arc::new(WorktreeRead::from_changes(WorktreeChanges {
        base: None,
        no_common_ancestor: false,
        files: vec![ChangedFile {
            path: "README.md".into(),
            from: None,
            status: ChangeStatus::Modified,
            added: Some(1),
            removed: Some(1),
            binary: false,
        }],
        total_added: 1,
        total_removed: 1,
        last_work: now_unix_secs(),
    }));
    repos.update(cx, |r, _| {
        let higher_seq = r.next_read_seq();
        assert!(higher_seq > seq_after_r1);
        assert!(
            !r.apply_worktree_changes(
                None,
                higher_seq,
                &common,
                main_top.clone(),
                Arc::clone(&repo_r0),
                stale_dirty,
                Instant::now(),
            ),
            "higher-seq answer against stale Repository base R0 must be dropped"
        );
        assert_eq!(
            r.repos[&common].worktree_applied_seq[&main_top], seq_after_r1,
            "rejected stale-base answer must not advance worktree_applied_seq"
        );
    });

    repos.read_with(cx, |r, _| {
        let main_wt = r.repos[&common]
            .known
            .worktrees
            .iter()
            .find(|wt| wt.top == main_top)
            .unwrap();
        assert_eq!(main_wt.changed_files, 0);
        assert!(
            r.worktree_read(&common, &main_top)
                .unwrap()
                .changes
                .files
                .is_empty()
        );
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert!(open.read.as_ref().unwrap().changes.files.is_empty());
        })
        .unwrap();
    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn tree_job_failure_keeps_rows_ignores_store_notify_and_retries_on_wake(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

    let (repos, _) = new_test_repos("p-tree-fail", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let fail_flag = Arc::new(AtomicBool::new(true));
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ff = Arc::clone(&fail_flag);
    let cc = Arc::clone(&calls);

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.tree_hook = Some(Arc::new(move |_| {
            cc.fetch_add(1, Ordering::SeqCst);
            ff.load(Ordering::Acquire)
                .then(|| "Could not read tree".to_owned())
        }));
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        code
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.error.is_some())
    });

    let token_after_fail = window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.error.as_deref(), Some("Could not read tree"));
            assert!(!open.read.as_ref().unwrap().rows.is_empty());
            assert!(open.pending_intent.is_some());
            code.next_job_token
        })
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // A further store notify must NOT retry the failed tree job (proven on
    // the UI thread by `next_job_token` staying unchanged).
    repos.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    window
        .read_with(&visual, |code, _| {
            assert_eq!(code.next_job_token, token_after_fail);
            assert!(code.open.as_ref().unwrap().tree_job.is_none());
        })
        .unwrap();

    // Wake clears the failure gate, retries even while fresh, and chooses the first file.
    fail_flag.store(false, Ordering::Release);
    window
        .update(&mut visual, |code, _, cx| code.wake(cx))
        .unwrap();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.error, None);
            assert!(open.file.is_some());
            assert!(open.pending_intent.is_none());
        })
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // Returning to Code (`set_shown(true)`) also clears a failed tree gate
    // and retries even while the worktree read is still fresh.
    fail_flag.store(true, Ordering::Release);
    fs::write(wt_a.join("src/retry_on_show.rs"), "pub fn s() {}\n").unwrap();
    repos.update(cx, |r, cx| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.error.is_some())
    });
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    window
        .update(&mut visual, |code, _, cx| code.set_shown(false, cx))
        .unwrap();
    fail_flag.store(false, Ordering::Release);
    window
        .update(&mut visual, |code, _, cx| code.set_shown(true, cx))
        .unwrap();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.error.is_none())
    });
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn equal_changes_and_hidden_pane_start_no_tree_job_and_a_tree_read_meanwhile_is_kept(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, wt_b) = init_repo_with_worktrees(dir.path());

    let (repos, _) = new_test_repos("p-equal-hidden", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let tree_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let tc = Arc::clone(&tree_calls);

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.tree_hook = Some(Arc::new(move |_| {
            tc.fetch_add(1, Ordering::SeqCst);
            None
        }));
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        code
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    let token_after_first = window
        .read_with(&visual, |code, _| code.next_job_token)
        .unwrap();
    assert_eq!(tree_calls.load(Ordering::SeqCst), 1);

    // Equal changes from a scan start NO tree job (checked on UI thread).
    repos.update(cx, |r, cx| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning);
    cx.run_until_parked();
    window
        .read_with(&visual, |code, _| {
            assert_eq!(
                code.next_job_token, token_after_first,
                "equal changes from scan must not start a tree job"
            );
            assert!(code.open.as_ref().unwrap().tree_job.is_none());
        })
        .unwrap();

    // Hidden pane starts NO tree job when new changes arrive.
    window
        .update(&mut visual, |code, _, cx| code.set_shown(false, cx))
        .unwrap();
    fs::write(wt_a.join("src/hidden_edit.rs"), "pub fn h() {}\n").unwrap();
    repos.update(cx, |r, cx| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| {
        !r.scanning
            && r.worktree_read(&common, &wt_a).is_some_and(|rd| {
                rd.changes
                    .files
                    .iter()
                    .any(|f| f.path == "src/hidden_edit.rs")
            })
    });
    cx.run_until_parked();
    window
        .read_with(&visual, |code, _| {
            assert_eq!(
                code.next_job_token, token_after_first,
                "hidden pane must not start a tree job"
            );
            assert!(code.open.as_ref().unwrap().tree_job.is_none());
        })
        .unwrap();

    // First opening of wt_b with tree job held, pane hidden, new changes in
    // store with a new first file (000_first_new.rs), job released: its tree is
    // kept, and 000_first_new.rs chosen by the changes in the store.
    let gate = TestGate::new();
    let gate_armed = Arc::new(AtomicBool::new(true));
    let g = Arc::clone(&gate);
    let ga = Arc::clone(&gate_armed);
    window
        .update(&mut visual, |code, _, cx| {
            code.set_shown(true, cx);
            code.tree_hook = Some(Arc::new(move |_| {
                if ga.swap(false, Ordering::AcqRel) {
                    g.pause();
                }
                None
            }));
            code.open_worktree(common.clone(), wt_b.clone(), cx);
        })
        .unwrap();
    gate.wait_entered(cx);
    window
        .update(&mut visual, |code, _, cx| code.set_shown(false, cx))
        .unwrap();
    // Replace wt_b's changes in the store with a single new first file.
    let repo_arc = repos.read_with(cx, |r, _| r.repos[&common].repo.clone().unwrap());
    fs::write(wt_b.join("000_first_new.rs"), "pub fn first() {}\n").unwrap();
    let new_read = Arc::new(WorktreeRead::from_changes(WorktreeChanges {
        base: None,
        no_common_ancestor: false,
        files: vec![ChangedFile {
            path: "000_first_new.rs".into(),
            from: None,
            status: ChangeStatus::Untracked,
            added: Some(1),
            removed: Some(0),
            binary: false,
        }],
        total_added: 1,
        total_removed: 0,
        last_work: now_unix_secs(),
    }));
    repos.update(cx, |r, cx| {
        let seq = r.next_read_seq();
        assert!(r.apply_worktree_changes(
            None,
            seq,
            &common,
            wt_b.clone(),
            repo_arc,
            new_read,
            Instant::now(),
        ));
        r.rebuild_entries();
        cx.notify();
    });
    gate.release();
    wait_code(cx, &window, |c| {
        c.open.as_ref().is_some_and(Opened::is_idle)
    });
    window
        .read_with(&visual, |code, cx| {
            let open = code.open.as_ref().unwrap();
            assert!(open.tree.is_some());
            assert_eq!(open.file.as_deref(), Some("000_first_new.rs"));
            let file = code.file.read(cx);
            assert!(!file.is_showing(&wt_b, "000_first_new.rs"), "nobody looks");
        })
        .unwrap();
    // Showing the pane starts the tree job for the new changes. The choice stays.
    window
        .update(&mut visual, |code, _, cx| code.set_shown(true, cx))
        .unwrap();
    wait_code(cx, &window, |c| {
        let open = c.open.as_ref().unwrap();
        let (standing, read) = (open.tree.as_ref().unwrap(), open.read.as_ref().unwrap());
        open.is_idle() && Arc::ptr_eq(&standing.of, read)
    });
    window
        .read_with(&visual, |code, _| {
            assert_eq!(
                code.open.as_ref().unwrap().file.as_deref(),
                Some("000_first_new.rs")
            );
        })
        .unwrap();
    super::super::test_core::close_window(&mut visual, window);
}

#[test]
fn a_file_carried_over_is_chosen_though_the_first_tree_does_not_have_it_yet() {
    let read = build_synthetic_worktree_read(2);
    let carried = read.changes.files[1].path.clone();
    let intent = OpenIntent::FirstVisit {
        carry: Some((carried.clone(), 42)),
    };
    let chosen = resolve_open_selection(intent, &read.changes, &FileTree::default());
    assert_eq!(chosen, (FilesMode::Changed, Some(carried), 42));
}

#[gpui::test]
fn job_b_ends_after_return_to_a_and_a_failed_one_is_tried_again(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

    let (repos, _) = new_test_repos("p-tree-a-stays", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let read_a = repos.read_with(cx, |r, _| r.worktree_read(&common, &wt_a).unwrap());
    let repo_arc = repos.read_with(cx, |r, _| r.repos[&common].repo.clone().unwrap());

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        code
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });

    let gate = TestGate::new();
    let g = Arc::clone(&gate);
    window
        .update(&mut visual, |code, _, _| {
            code.tree_hook = Some(Arc::new(move |_| {
                g.pause();
                None
            }));
        })
        .unwrap();

    // Deliver changes B (starts tree job B, held on gate).
    fs::write(wt_a.join("src/temp_b.rs"), "pub fn b() {}\n").unwrap();
    let mut ch_b = read_a.changes.clone();
    ch_b.files.push(ChangedFile {
        path: "src/temp_b.rs".into(),
        from: None,
        status: ChangeStatus::Untracked,
        added: Some(1),
        removed: Some(0),
        binary: false,
    });
    let read_b = Arc::new(WorktreeRead::from_changes(ch_b));
    repos.update(cx, |r, cx| {
        let seq = r.next_read_seq();
        assert!(r.apply_worktree_changes(
            None,
            seq,
            &common,
            wt_a.clone(),
            Arc::clone(&repo_arc),
            Arc::clone(&read_b),
            Instant::now(),
        ));
        r.rebuild_entries();
        cx.notify();
    });
    gate.wait_entered(cx);

    // Store reverts to changes equal to A: job B goes on.
    fs::remove_file(wt_a.join("src/temp_b.rs")).unwrap();
    let read_a2 = Arc::new(WorktreeRead::from_changes(read_a.changes.clone()));
    repos.update(cx, |r, cx| {
        let seq = r.next_read_seq();
        assert!(r.apply_worktree_changes(
            None,
            seq,
            &common,
            wt_a.clone(),
            Arc::clone(&repo_arc),
            read_a2,
            Instant::now(),
        ));
        r.rebuild_entries();
        cx.notify();
    });
    cx.run_until_parked();
    window
        .read_with(&visual, |code, _| {
            assert!(code.open.as_ref().unwrap().tree_job.is_some());
        })
        .unwrap();

    // Release job B: its tree is shown, and then one more for A.
    gate.release();
    wait_code(cx, &window, |c| {
        let open = c.open.as_ref().unwrap();
        let (standing, read) = (open.tree.as_ref().unwrap(), open.read.as_ref().unwrap());
        open.is_idle() && Arc::ptr_eq(&standing.of, read)
    });
    window
        .read_with(&visual, |code, _| {
            let standing = code.open.as_ref().unwrap().tree.as_ref().unwrap();
            assert!(standing.tree.find_file("src/temp_b.rs").is_none());
        })
        .unwrap();

    // Part 2: job for B FAILS while tree A stands, then store returns to A: a
    // tree is read for it, which clears B's `error` and `failed_tree_of`.
    window
        .update(&mut visual, |code, _, _| {
            code.tree_hook = Some(Arc::new(|_| Some("Could not read tree B".to_owned())));
        })
        .unwrap();
    repos.update(cx, |r, cx| {
        let seq = r.next_read_seq();
        assert!(r.apply_worktree_changes(
            None,
            seq,
            &common,
            wt_a.clone(),
            Arc::clone(&repo_arc),
            read_b,
            Instant::now(),
        ));
        r.rebuild_entries();
        cx.notify();
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.error.is_some())
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert_eq!(open.error.as_deref(), Some("Could not read tree B"));
            assert!(open.failed_tree_of.is_some());
            assert!(open.tree.is_some());
        })
        .unwrap();

    window
        .update(&mut visual, |code, _, _| code.tree_hook = None)
        .unwrap();
    let read_a3 = Arc::new(WorktreeRead::from_changes(read_a.changes.clone()));
    repos.update(cx, |r, cx| {
        let seq = r.next_read_seq();
        assert!(r.apply_worktree_changes(
            None,
            seq,
            &common,
            wt_a.clone(),
            repo_arc,
            read_a3,
            Instant::now(),
        ));
        r.rebuild_entries();
        cx.notify();
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.error.is_none())
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert!(open.failed_tree_of.is_none());
            assert!(
                open.tree
                    .as_ref()
                    .unwrap()
                    .tree
                    .find_file("src/temp_b.rs")
                    .is_none()
            );
        })
        .unwrap();
    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn known_only_gone_folder_and_unreadable_repo_report_error_without_looping_until_wake(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common_a, main_a, wt_a, _) = init_repo_with_worktrees(dir.path());
    let missing_wt = dir.path().join("no-such-worktree-folder");
    let broken_dir = dir.path().join("broken-repo");
    init_repo(&broken_dir, "broken");
    let broken_place = place::find(&broken_dir).unwrap();
    fs::write(broken_place.common.join("config"), "[broken\n").unwrap();

    let now = now_unix_secs();
    let mut initial = BTreeMap::new();
    initial.insert(
        "p-known-errors".to_owned(),
        vec![
            KnownRepository {
                common: common_a.clone(),
                name: "sample-repo".into(),
                default_branch: Some("main".into()),
                last_work: now,
                subject: "init".into(),
                worktrees: vec![
                    KnownWorktree {
                        top: missing_wt.clone(),
                        name: "gone-wt".into(),
                        branch: Some("gone-wt".into()),
                        head: None,
                        committer_time: now,
                        subject: "gone".into(),
                        is_main: false,
                        is_default: false,
                        last_work: now,
                        changed_files: 0,
                        total_added: 0,
                        total_removed: 0,
                        counts_known: false,
                    },
                    KnownWorktree {
                        top: main_a.clone(),
                        name: "main".into(),
                        branch: Some("main".into()),
                        head: None,
                        committer_time: now,
                        subject: "main".into(),
                        is_main: true,
                        is_default: true,
                        last_work: now,
                        changed_files: 0,
                        total_added: 0,
                        total_removed: 0,
                        counts_known: false,
                    },
                    KnownWorktree {
                        top: wt_a,
                        name: "feat/alpha".into(),
                        branch: Some("feat/alpha".into()),
                        head: None,
                        committer_time: now,
                        subject: "alpha".into(),
                        is_main: false,
                        is_default: false,
                        last_work: now,
                        changed_files: 0,
                        total_added: 0,
                        total_removed: 0,
                        counts_known: false,
                    },
                ],
            },
            KnownRepository {
                common: broken_place.common.clone(),
                name: "broken-repo".into(),
                default_branch: Some("main".into()),
                last_work: now,
                subject: "broken".into(),
                worktrees: vec![KnownWorktree {
                    top: broken_place.top.clone(),
                    name: "main".into(),
                    branch: Some("main".into()),
                    head: None,
                    committer_time: now,
                    subject: "broken".into(),
                    is_main: true,
                    is_default: true,
                    last_work: now,
                    changed_files: 0,
                    total_added: 0,
                    total_removed: 0,
                    counts_known: false,
                }],
            },
        ],
    );
    let (repos, _) = new_test_repos("p-known-errors", initial, cx);
    wait_for(cx, &repos, |r| r.known_loaded);

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open_worktree(common_a.clone(), missing_wt.clone(), cx);
        code
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.store_error.is_some())
    });
    let token_after_gone = window
        .read_with(&visual, |code, _| {
            assert_eq!(
                code.open.as_ref().unwrap().store_error.as_deref(),
                Some("This worktree is no longer there")
            );
            code.next_job_token
        })
        .unwrap();
    // Gone folder marks ONLY that worktree, NOT the whole repository.
    repos.read_with(cx, |r, _| {
        assert_eq!(r.repos[&common_a].repo_error, None);
        assert_eq!(r.worktree_error(&common_a, &main_a), None);
    });
    repos.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(
        window.read_with(&visual, |c, _| c.next_job_token).unwrap(),
        token_after_gone,
        "must not loop reading gone folder on store notify"
    );

    // Unreadable repository: records numbered RepositoryError, shows it,
    // does not retry until wake.
    window
        .update(&mut visual, |code, _, cx| {
            code.open_worktree(broken_place.common.clone(), broken_place.top.clone(), cx);
        })
        .unwrap();
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.store_error.is_some())
    });
    let token_after_broken = window
        .read_with(&visual, |code, _| {
            assert!(code.open.as_ref().unwrap().store_error.is_some());
            code.next_job_token
        })
        .unwrap();
    repos.read_with(cx, |r, _| {
        assert!(r.repos[&broken_place.common].repo_error.is_some());
    });
    repos.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(
        window.read_with(&visual, |c, _| c.next_job_token).unwrap(),
        token_after_broken,
        "must not retry unreadable repository on store notify"
    );
    // Wake tries again.
    window
        .update(&mut visual, |code, _, cx| code.wake(cx))
        .unwrap();
    wait_code(cx, &window, |c| {
        c.open.as_ref().is_some_and(Opened::is_idle)
    });
    assert!(
        window.read_with(&visual, |c, _| c.next_job_token).unwrap() > token_after_broken,
        "wake must retry unreadable repository"
    );
    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn open_read_held_while_worktree_leaves_store_stops_without_retrying(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

    let (repos, _) = new_test_repos("p-wt-leaves", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let gate = TestGate::new();
    let read_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let g = Arc::clone(&gate);
    let rc = Arc::clone(&read_calls);

    repos.update(cx, |r, _| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
    });
    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.read_gate = Some(Arc::new(move |_| {
            rc.fetch_add(1, Ordering::SeqCst);
            g.pause();
        }));
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        code
    });
    gate.wait_entered(cx);
    let token_during_read = window
        .read_with(&visual, |code, _| code.next_job_token)
        .unwrap();

    // Remove wt_a from the store while the open read is held.
    repos.update(cx, |r, cx| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.known.worktrees.retain(|wt| wt.top != wt_a);
            state.changes.remove(&wt_a);
        }
        r.index_stale = true;
        r.rebuild_entries();
        cx.notify();
    });
    gate.release();
    wait_code(cx, &window, |c| {
        c.open.as_ref().is_some_and(Opened::is_idle)
    });
    super::super::test_core::draw_window(&mut visual);
    super::super::test_core::draw_window(&mut visual);

    assert_eq!(
        read_calls.load(Ordering::SeqCst),
        1,
        "refused read for removed worktree must not retry"
    );
    window
        .read_with(&visual, |code, _| {
            assert_eq!(code.next_job_token, token_during_read);
            assert!(code.open.as_ref().unwrap().worktree_gone);
            assert!(
                code.text_selection
                    .borrow()
                    .texts()
                    .iter()
                    .any(|t| t == "This worktree is no longer there")
            );
        })
        .unwrap();
    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn closed_folders_stay_closed_across_rereads_and_in_flight_jobs_and_all_files_scrolls_file(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());
    // Add 40 files inside `src/` that sort before `only_a.rs` so
    // `src/only_a.rs` is far down in All files and requires scrolling into sight.
    for i in 0..40 {
        fs::write(wt_a.join(format!("src/a_{i:02}.rs")), "pub fn f() {}\n").unwrap();
    }
    fs::create_dir_all(wt_a.join("docs")).unwrap();
    fs::write(wt_a.join("docs/guide.md"), "# Guide\n").unwrap();
    fixtures::git(&wt_a, &["add", "-A"]);
    fixtures::git(&wt_a, &["commit", "-qm", "many files"]);
    fs::write(
        wt_a.join("src/only_a.rs"),
        "pub fn only_a() { let x = 9; }\n",
    )
    .unwrap();

    let (repos, _) = new_test_repos("p-closed-dirs", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        code
    });
    visual.simulate_resize(gpui::size(px(1000.0), px(320.0)));
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    super::super::test_core::draw_window(&mut visual);
    super::super::test_core::draw_window(&mut visual);

    // Select src/only_a.rs, switch to All files: src is revealed (and in
    // open_dirs) and scrolled so the chosen row is in sight.
    window
        .update(&mut visual, |code, _, cx| {
            code.select_file("src/only_a.rs".into(), cx);
            code.set_files_mode(FilesMode::AllFiles, cx);
        })
        .unwrap();
    super::super::test_core::draw_window(&mut visual);
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert!(open.open_dirs.contains("src"));
            let tree = &open.tree.as_ref().unwrap().tree;
            let row_idx = tree
                .visible_index_of(tree.find_file("src/only_a.rs").unwrap())
                .unwrap();
            assert!(row_idx >= 40, "expected deep row index, got {row_idx}");
            let scroll_y = f32::from(open.files_scroll.offset().y);
            let viewport_h = open.files_height.get();
            assert!(viewport_h > 0.0);
            assert!(
                scroll_y < 0.0,
                "switching to All files must scroll deep chosen file into view, got y={scroll_y}"
            );
            let top = -scroll_y;
            let row_top = row_idx as f32 * files::FILE_ROW_HEIGHT;
            let row_bottom = row_top + files::FILE_ROW_HEIGHT;
            assert!(
                row_top >= top && row_bottom <= top + viewport_h,
                "chosen row {row_idx} ({row_top}..{row_bottom}) must be within viewport ({top}..{})",
                top + viewport_h
            );
        })
        .unwrap();

    // Close `src` (which holds the chosen file), trigger a reread -> `src`
    // MUST stay closed after the reread.
    window
        .update(&mut visual, |code, _, cx| {
            let src_idx = {
                let tree = &code.open.as_ref().unwrap().tree.as_ref().unwrap().tree;
                tree.visible_index_of(tree.find_dir("src").unwrap())
                    .unwrap()
            };
            code.toggle_dir(src_idx, "src".into(), cx);
        })
        .unwrap();
    fs::write(wt_a.join("docs/added1.md"), "one\n").unwrap();
    repos.update(cx, |r, cx| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_code(cx, &window, |c| {
        c.open.as_ref().is_some_and(|o| {
            o.is_idle()
                && o.tree
                    .as_ref()
                    .is_some_and(|t| t.tree.find_file("docs/added1.md").is_some())
        })
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert!(!open.open_dirs.contains("src"));
            let tree = &open.tree.as_ref().unwrap().tree;
            assert!(
                tree.visible_index_of(tree.find_file("src/only_a.rs").unwrap())
                    .is_none(),
                "reread must not reopen a folder the user closed"
            );
        })
        .unwrap();

    // `docs` is already open (first changed file is `docs/guide.md`). Start
    // a reread held at gate, close `docs` WHILE the tree job runs, release
    // gate -> `docs` MUST stay closed after the job finishes.
    let gate = TestGate::new();
    let g = Arc::clone(&gate);
    window
        .update(&mut visual, |code, _, _| {
            assert!(
                code.open.as_ref().unwrap().open_dirs.contains("docs"),
                "docs must start open before the held reread"
            );
            code.tree_hook = Some(Arc::new(move |_| {
                g.pause();
                None
            }));
        })
        .unwrap();

    wait_for(cx, &repos, |r| !r.scanning);
    fs::write(wt_a.join("docs/added2.md"), "two\n").unwrap();
    repos.update(cx, |r, cx| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    gate.wait_entered(cx);
    window
        .update(&mut visual, |code, _, cx| {
            let docs_idx = {
                let tree = &code.open.as_ref().unwrap().tree.as_ref().unwrap().tree;
                tree.visible_index_of(tree.find_dir("docs").unwrap())
                    .unwrap()
            };
            code.toggle_dir(docs_idx, "docs".into(), cx);
        })
        .unwrap();
    gate.release();
    wait_code(cx, &window, |c| {
        c.open.as_ref().is_some_and(|o| {
            o.is_idle()
                && o.tree
                    .as_ref()
                    .is_some_and(|t| t.tree.find_file("docs/added2.md").is_some())
        })
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert!(!open.open_dirs.contains("docs"));
            let tree = &open.tree.as_ref().unwrap().tree;
            assert!(
                tree.visible_index_of(tree.find_file("docs/added2.md").unwrap())
                    .is_none(),
                "folder closed while tree job ran must stay closed"
            );
        })
        .unwrap();
    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn different_repo_at_removed_worktree_path_reports_gone_once_without_looping(
    cx: &mut gpui::TestAppContext,
) {
    open_replaced_worktree(false, cx);
}

/// Its changes were read a moment ago, so nothing but the watch looks there.
#[gpui::test]
fn different_repo_at_worktree_path_is_found_though_its_changes_are_fresh(
    cx: &mut gpui::TestAppContext,
) {
    open_replaced_worktree(true, cx);
}

/// Open a worktree in whose folder an unrelated repository stands by now, with
/// fresh changes and a watch, or with old ones and no watch. After one read it is
/// said to be gone.
fn open_replaced_worktree(is_fresh: bool, cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

    let (repos, _) = new_test_repos("p-replaced-repo", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    // Replace wt_a on disk with an unrelated freshly initialized repository
    // while the store still remembers the old worktree at that path.
    fs::remove_dir_all(&wt_a).unwrap();
    init_repo(&wt_a, "unrelated repo");
    repos.update(cx, |r, _| {
        if let Some(state) = r.repos.get_mut(&common).filter(|_| !is_fresh) {
            state.worktree_read_at.clear();
        }
    });

    // Each job takes a token, and the one read begins with the opening, or once
    // the watch has looked there.
    let mut token = 0;
    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.watches = is_fresh;
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        token = code.next_job_token + u64::from(is_fresh);
        code
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.store_error.is_some())
    });
    let token_after = window
        .read_with(&visual, |code, _| {
            assert_eq!(
                code.open.as_ref().unwrap().store_error.as_deref(),
                Some("This worktree is no longer there")
            );
            code.next_job_token
        })
        .unwrap();
    assert_eq!(
        token_after, token,
        "replaced worktree path must be read once and stop"
    );
    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn scan_removing_open_worktree_drops_tree_and_shows_gone_while_keeping_memory(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (common, main_top, wt_a, _) = init_repo_with_worktrees(dir.path());

    let (repos, _) = new_test_repos("p-scan-removes-open", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open_worktree(common.clone(), wt_a.clone(), cx);
        code
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });
    window
        .update(&mut visual, |code, _, cx| {
            code.select_file("src/only_a.rs".into(), cx);
            code.set_files_mode(FilesMode::AllFiles, cx);
        })
        .unwrap();

    // Remove wt_a via git and trigger a scan while All files stands.
    fixtures::git(
        &main_top,
        &["worktree", "remove", "--force", wt_a.to_str().unwrap()],
    );
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![main_top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| {
        !r.scanning && !r.has_worktree(&common, &wt_a)
    });
    cx.run_until_parked();
    super::super::test_core::draw_window(&mut visual);
    super::super::test_core::draw_window(&mut visual);

    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert!(open.worktree_gone);
            assert!(open.tree.is_none());
            assert!(open.tree_job.is_none());
            assert_eq!(open.file.as_deref(), Some("src/only_a.rs"));
            assert!(open.open_dirs.contains("src"));
            assert!(
                code.text_selection
                    .borrow()
                    .texts()
                    .iter()
                    .any(|t| t == "This worktree is no longer there")
            );
        })
        .unwrap();
    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn messages_and_file_switch_cancellation_through_code(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let wt = dir.path().join("message-repo");
    fs::create_dir_all(wt.join("src")).unwrap();
    fs::create_dir_all(wt.join("assets")).unwrap();
    fs::create_dir_all(wt.join("linked")).unwrap();
    fs::write(wt.join("src/live.rs"), "pub fn live() {}\n").unwrap();
    fs::write(wt.join("src/other.rs"), "pub fn other() {}\n").unwrap();
    fs::write(wt.join("src/deleted.rs"), "pub fn gone() {}\n").unwrap();
    fs::write(wt.join("src/empty.rs"), b"").unwrap();
    fs::write(wt.join("assets/blob.bin"), b"hdr\0payload").unwrap();
    fs::write(wt.join("linked/secret.txt"), "tracked\n").unwrap();
    fixtures::git(&wt, &["init", "-q", "-b", "main"]);
    fixtures::git(&wt, &["add", "-A"]);
    fixtures::git(&wt, &["commit", "-qm", "initial fixture"]);

    // Make deleted.rs deleted in working tree and add an oversized file.
    fs::remove_file(wt.join("src/deleted.rs")).unwrap();
    let huge = fs::File::create(wt.join("assets/huge.bin")).unwrap();
    huge.set_len((git::BIG + 1) as u64).unwrap();
    drop(huge);

    let wt = wt.canonicalize().unwrap();
    let common = place::find(&wt).unwrap().common;

    let (repos, _) = new_test_repos("p-file-messages", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![wt.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open_worktree(common.clone(), wt.clone(), cx);
        code
    });
    wait_code(cx, &window, |c| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
    });

    let check_message = |cx: &mut gpui::TestAppContext,
                         visual: &mut gpui::VisualTestContext,
                         rel: &str,
                         expected: &str| {
        window
            .update(visual, |code, _, cx| {
                code.select_file(rel.to_owned(), cx);
            })
            .unwrap();
        wait_code_cx(cx, &window, |c, app| c.file.read(app).is_idle());
        super::super::test_core::draw_window(visual);
        window
            .read_with(visual, |code, cx| {
                assert_eq!(code.file.read(cx).message(), Some(expected), "for {rel}");
                assert!(
                    code.text_selection
                        .borrow()
                        .texts()
                        .iter()
                        .any(|t| t == expected),
                    "expected {expected:?} in selection texts for {rel}"
                );
            })
            .unwrap();
    };

    // Live file renders as a document.
    window
        .update(&mut visual, |code, _, cx| {
            code.select_file("src/live.rs".into(), cx);
        })
        .unwrap();
    wait_code_cx(cx, &window, |c, app| c.file.read(app).is_idle());
    window
        .read_with(&visual, |code, cx| {
            assert!(code.file.read(cx).surface().is_some());
            assert_eq!(code.file.read(cx).message(), None);
        })
        .unwrap();

    check_message(
        cx,
        &mut visual,
        "src/deleted.rs",
        "Deleted in this worktree",
    );
    check_message(cx, &mut visual, "assets/blob.bin", "Not a text file");
    check_message(cx, &mut visual, "src/empty.rs", "This file is empty");
    check_message(cx, &mut visual, "assets/huge.bin", "Too large to show here");

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let outside = dir.path().join("outside-target");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), "outside secret\n").unwrap();
        fs::remove_dir_all(wt.join("linked")).unwrap();
        symlink(&outside, wt.join("linked")).unwrap();
        check_message(
            cx,
            &mut visual,
            "linked/secret.txt",
            "This is a link, which Code does not follow",
        );
    }

    // Choosing file B while file A and a worktree are both being read stops
    // the reading of file A, and not that of the worktree.
    let wt_gate = TestGate::new();
    let wg = Arc::clone(&wt_gate);
    repos.update(cx, |r, _| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
    });
    window
        .update(&mut visual, |code, _, cx| {
            code.read_gate = Some(Arc::new(move |_| wg.pause()));
            code.file
                .update(cx, |file, _| file.by_hand = Some(Vec::new()));
            code.wake(cx);
            code.select_file("src/live.rs".into(), cx);
        })
        .unwrap();
    wt_gate.wait_entered(cx);
    // Whether an answer is still awaited, and whether the thread is told to
    // stop.
    let read_of_a = |code: &Code, cx: &gpui::App| {
        let (tell, cancel) = &code.file.read(cx).by_hand.as_ref().unwrap()[0];
        (!tell.is_closed(), cancel.load(Ordering::Acquire))
    };
    window
        .update(&mut visual, |code, _, cx| {
            assert_eq!(read_of_a(code, cx), (true, false));
            code.select_file("src/other.rs".into(), cx);
            assert!(read_of_a(code, cx).1, "the thread is told at once");
            assert!(
                !code
                    .open
                    .as_ref()
                    .unwrap()
                    .read_job
                    .as_ref()
                    .unwrap()
                    ._cancel
                    .0
                    .load(Ordering::Acquire),
                "switching files must not cancel worktree reads"
            );
        })
        .unwrap();
    // A task that was dropped is only gone once the executor runs again.
    cx.run_until_parked();
    window
        .update(&mut visual, |code, _, cx| {
            assert_eq!(read_of_a(code, cx), (false, true));
            // From here on it is read from the disk again.
            code.file.update(cx, |file, _| file.by_hand = None);
            code.select_file("src/other.rs".into(), cx);
        })
        .unwrap();
    wt_gate.release();
    wait_code_cx(cx, &window, |c, app| {
        c.open.as_ref().is_some_and(Opened::is_idle) && c.file.read(app).is_idle()
    });
    window
        .read_with(&visual, |code, cx| {
            let file = code.file.read(cx);
            assert!(file.is_showing(&wt, "src/other.rs"));
            assert_eq!(file.text().as_deref(), Some("pub fn other() {}\n"));
        })
        .unwrap();

    window
        .update(&mut visual, |code, _, cx| code.back(cx))
        .unwrap();
    window
        .read_with(&visual, |code, cx| {
            assert!(code.file.read(cx).surface().is_none());
            assert_eq!(code.file.read(cx).message(), None);
        })
        .unwrap();

    super::super::test_core::close_window(&mut visual, window);
}

/// A pane with the keyboard and `a.rs` open, the first of two new files.
fn pane_with_two_files(
    dir: &Path,
    cx: &mut gpui::TestAppContext,
) -> (gpui::WindowHandle<Code>, gpui::VisualTestContext) {
    let (window, mut visual) = pane_with(dir, &["a", "b"], None, cx);
    wait_for_text("fn a() {}\n", &window, &mut visual, cx);
    (window, visual)
}

/// A pane with the keyboard, on a worktree with a new file for each name.
fn pane_with(
    dir: &Path,
    names: &[&str],
    tree_hook: Option<TreeHook>,
    cx: &mut gpui::TestAppContext,
) -> (gpui::WindowHandle<Code>, gpui::VisualTestContext) {
    cx.executor().allow_parking();
    let wt = dir.join("keys-repo");
    init_repo(&wt, "initial");
    for name in names {
        let text = format!("fn {name}() {{}}\n");
        fs::write(wt.join(format!("{name}.rs")), text).unwrap();
    }
    let wt = wt.canonicalize().unwrap();
    let common = place::find(&wt).unwrap().common;

    let (repos, _) = new_test_repos("p-file-keys", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![wt.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);
    super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos, Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.tree_hook = tree_hook;
        code.open_worktree(common, wt, cx);
        code.focus(window, cx);
        code
    })
}

/// Wait until the open file has this text and is drawn.
fn wait_for_text(
    text: &str,
    window: &gpui::WindowHandle<Code>,
    visual: &mut gpui::VisualTestContext,
    cx: &mut gpui::TestAppContext,
) {
    wait_code_cx(cx, window, |c, app| {
        let file = c.file.read(app);
        c.open.as_ref().is_some_and(Opened::is_idle)
            && file.is_idle()
            && file.text().as_deref() == Some(text)
    });
    super::super::test_core::draw_window(visual);
}

/// The first letter of a name in the files column.
fn name_in_column(
    name: &str,
    window: &gpui::WindowHandle<Code>,
    visual: &gpui::VisualTestContext,
) -> gpui::Point<gpui::Pixels> {
    let bounds = window.read_with(visual, |code, _| {
        let selection = code.text_selection.borrow();
        let part = selection.texts().iter().position(|text| text == name);
        selection.painted_at(part.unwrap()).unwrap()
    });
    let bounds = bounds.unwrap();
    point(bounds.left() + px(2.0), bounds.center().y)
}

/// Press keys with the keyboard in the open file.
fn type_in_file(
    keys: &str,
    window: &gpui::WindowHandle<Code>,
    visual: &mut gpui::VisualTestContext,
) {
    window
        .update(visual, |code, window, cx| {
            let focus = code.file.focus_handle(cx);
            window.focus(&focus, cx);
        })
        .unwrap();
    visual.simulate_keystrokes(keys);
}

/// Whether the text on screen has a caret, and what is in it.
fn typed_in(window: &gpui::WindowHandle<Code>, visual: &gpui::VisualTestContext) -> (bool, String) {
    let looked = window.read_with(visual, |code, cx| {
        let file = code.file.read(cx);
        let text = file.surface().map(|surface| {
            let [text, _] = surface.read(cx).texts();
            text.slice(0..text.end()).into_owned()
        });
        (file.has_caret(cx), text.unwrap_or_default())
    });
    looked.unwrap()
}

#[gpui::test]
fn a_clicked_file_has_the_keyboard_until_escape_leads_back(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (window, mut visual) = pane_with_two_files(dir.path(), cx);
    window
        .update(&mut visual, |code, window, cx| {
            assert!(
                !code.is_in_file(window, cx),
                "a file that opens with the pane leaves the keyboard where it is"
            );
        })
        .unwrap();
    let name = name_in_column("b.rs", &window, &visual);
    visual.simulate_click(name, gpui::Modifiers::default());
    wait_for_text("fn b() {}\n", &window, &mut visual, cx);
    visual.simulate_keystrokes("secondary-a secondary-c");
    let copied = visual.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("fn b() {}\n"));

    visual.simulate_keystrokes("escape");
    window
        .update(&mut visual, |code, window, _| {
            assert!(!code.is_open());
            assert!(code.focus.is_focused(window), "the list has the keys");
        })
        .unwrap();

    super::super::test_core::close_window(&mut visual, window);
}

/// The pane hears what the text leaves to the input method, and must not use it.
#[gpui::test]
fn with_a_caret_every_key_is_for_the_text_until_escape(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (window, mut visual) = pane_with_two_files(dir.path(), cx);
    let name = name_in_column("b.rs", &window, &visual);
    visual.simulate_click(name, gpui::Modifiers::default());
    wait_for_text("fn b() {}\n", &window, &mut visual, cx);
    // Whether it is still open, whether it has a caret, and what is in it.
    let look = |visual: &mut gpui::VisualTestContext| {
        let looked = window.read_with(visual, |code, cx| {
            let file = code.file.read(cx);
            let text = file.surface().map(|surface| {
                let [text, _] = surface.read(cx).texts();
                text.slice(0..text.end()).into_owned()
            });
            (code.is_open(), file.has_caret(cx), text.unwrap_or_default())
        });
        looked.unwrap()
    };
    visual.simulate_keystrokes("enter x space");
    assert_eq!(look(&mut visual), (true, true, "x fn b() {}\n".to_owned()));
    visual.simulate_keystrokes("escape y space");
    assert_eq!(look(&mut visual), (true, false, "x fn b() {}\n".to_owned()));
    visual.simulate_keystrokes("escape");
    assert_eq!(look(&mut visual), (false, false, String::new()));

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn what_was_typed_is_saved_and_taken_back_also_after_escape(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (window, mut visual) = pane_with_two_files(dir.path(), cx);
    let name = name_in_column("b.rs", &window, &visual);
    visual.simulate_click(name, gpui::Modifiers::default());
    wait_for_text("fn b() {}\n", &window, &mut visual, cx);
    visual.simulate_keystrokes("enter x escape secondary-s");
    let file = dir.path().join("keys-repo/b.rs");
    wait_code_cx(cx, &window, |code, cx| {
        let is_saved = fs::read_to_string(&file).unwrap() == "xfn b() {}\n";
        is_saved && code.file.read(cx).is_idle() && code.open.as_ref().unwrap().is_idle()
    });
    super::super::test_core::draw_window(&mut visual);
    // Space is for a reader still.
    visual.simulate_keystrokes("secondary-z space");
    let before = (false, "fn b() {}\n".to_owned());
    assert_eq!(typed_in(&window, &visual), before);
    visual.simulate_keystrokes("secondary-shift-z");
    let typed = (false, "xfn b() {}\n".to_owned());
    assert_eq!(typed_in(&window, &visual), typed);

    super::super::test_core::close_window(&mut visual, window);
}

/// A pane with the caret at the start of its file `a.rs`, which has this text.
fn typing_in(
    text: &str,
    dir: &Path,
    cx: &mut gpui::TestAppContext,
) -> (gpui::WindowHandle<Code>, gpui::VisualTestContext) {
    let (window, mut visual) = pane_with(dir, &["a"], None, cx);
    wait_for_text("fn a() {}\n", &window, &mut visual, cx);
    fs::write(dir.join("keys-repo/a.rs"), text).unwrap();
    window
        .update(&mut visual, |code, _, cx| {
            code.sync_file(Some(Instant::now()), cx);
        })
        .unwrap();
    wait_for_text(text, &window, &mut visual, cx);
    type_in_file("enter", &window, &mut visual);
    assert_eq!(typed_in(&window, &visual), (true, text.to_owned()));
    (window, visual)
}

#[gpui::test]
fn the_keys_for_whole_lines_make_one_step_each_or_none(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let text = "one\ntwo\n";
    let (window, mut visual) = typing_in(text, dir.path(), cx);
    // There is no line above the first one, and none below the last.
    visual.simulate_keystrokes("alt-up down alt-down up");
    super::super::test_core::draw_window(&mut visual);
    assert_eq!(typed_in(&window, &visual), (true, text.to_owned()));
    assert!(visual.debug_bounds("code-unsaved").is_none());

    for (keys, after) in [
        ("secondary-/", "// one\ntwo\n"),
        ("secondary-shift-/", "// one\ntwo\n"),
        ("alt-down", "two\none\n"),
        ("down alt-up", "two\none\n"),
        ("shift-alt-down", "one\none\ntwo\n"),
        ("shift-alt-up", "one\none\ntwo\n"),
        ("secondary-x", "two\n"),
    ] {
        visual.simulate_keystrokes("pageup");
        visual.simulate_keystrokes(keys);
        assert_eq!(typed_in(&window, &visual).1, after, "{keys}");
        visual.simulate_keystrokes("secondary-z");
        assert_eq!(typed_in(&window, &visual).1, text, "{keys}");
    }
    super::super::test_core::close_window(&mut visual, window);
}

/// What comes from elsewhere goes in at the caret, also if it reads the same.
#[gpui::test]
fn a_line_that_was_cut_goes_in_as_one(cx: &mut gpui::TestAppContext) {
    for end in ["", "\n"] {
        let dir = tempfile::tempdir().unwrap();
        let (window, mut visual) = typing_in(&format!("one\ntwo{end}"), dir.path(), cx);
        visual.simulate_keystrokes("secondary-x right");
        assert_eq!(typed_in(&window, &visual).1, format!("two{end}"));
        let cut = visual.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(cut.as_deref(), Some("one\n"));
        visual.simulate_keystrokes("secondary-v");
        assert_eq!(typed_in(&window, &visual).1, format!("one\ntwo{end}"));

        visual.write_to_clipboard(gpui::ClipboardItem::new_string("one\n".to_owned()));
        visual.simulate_keystrokes("secondary-v");
        let parted = format!("one\ntone\nwo{end}");
        assert_eq!(typed_in(&window, &visual).1, parted);

        // With something selected the line takes its place, as any text does.
        visual.simulate_keystrokes("pageup secondary-x secondary-a secondary-v");
        assert_eq!(typed_in(&window, &visual).1, "one\n");
        super::super::test_core::close_window(&mut visual, window);
    }
}

/// With a click or with Enter, and then as in any other file.
#[gpui::test]
fn who_types_in_an_empty_file_has_a_caret_in_place_of_the_words(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (window, mut visual) = pane_with_two_files(dir.path(), cx);
    fs::write(dir.path().join("keys-repo/a.rs"), "").unwrap();
    window
        .update(&mut visual, |code, _, cx| {
            code.sync_file(Some(Instant::now()), cx);
        })
        .unwrap();
    let is_done = |code: &Code, cx: &App| {
        let is_read = code.open.as_ref().is_some_and(Opened::is_idle);
        is_read && code.file.read(cx).is_idle()
    };
    let words = |visual: &gpui::VisualTestContext| {
        let words = window.read_with(visual, |code, cx| {
            code.file.read(cx).message().map(str::to_owned)
        });
        words.unwrap()
    };
    let empty = Some("This file is empty".to_owned());
    wait_code_cx(cx, &window, is_done);
    super::super::test_core::draw_window(&mut visual);
    assert_eq!(words(&visual), empty);

    let place = visual.debug_bounds("code-file-area").unwrap().center();
    for by_key in [false, true] {
        if by_key {
            visual.simulate_keystrokes("enter");
        } else {
            visual.simulate_click(place, gpui::Modifiers::default());
        }
        wait_code_cx(cx, &window, is_done);
        super::super::test_core::draw_window(&mut visual);
        assert_eq!(words(&visual), None, "{by_key}");
        assert_eq!(typed_in(&window, &visual), (true, String::new()));
        if !by_key {
            // Nothing was typed, so all is as before.
            visual.simulate_keystrokes("escape");
            super::super::test_core::draw_window(&mut visual);
            assert_eq!(words(&visual), empty);
        }
    }
    visual.simulate_keystrokes("x");
    assert_eq!(typed_in(&window, &visual), (true, "x".to_owned()));
    visual.simulate_keystrokes("secondary-z escape");
    // The step can be made again, so the text stays.
    assert_eq!(
        (words(&visual), typed_in(&window, &visual).0),
        (None, false)
    );
    visual.simulate_keystrokes("secondary-shift-z secondary-s");
    let file = dir.path().join("keys-repo/a.rs");
    wait_code_cx(cx, &window, |code, cx| {
        fs::read_to_string(&file).unwrap() == "x" && is_done(code, cx)
    });
    super::super::test_core::close_window(&mut visual, window);
}

/// The line below the text and the mark in the files column, in the window.
#[gpui::test]
fn what_is_unsaved_is_marked_and_its_buttons_leave_the_keyboard_to_the_text(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (window, mut visual) = pane_with_two_files(dir.path(), cx);
    let name = name_in_column("b.rs", &window, &visual);
    visual.simulate_click(name, gpui::Modifiers::default());
    wait_for_text("fn b() {}\n", &window, &mut visual, cx);
    assert!(visual.debug_bounds("code-unsaved").is_none());
    visual.simulate_keystrokes("enter x");
    super::super::test_core::draw_window(&mut visual);
    assert!(visual.debug_bounds("code-unsaved").is_some());
    assert!(visual.debug_bounds("code-strip").is_none());

    let file = dir.path().join("keys-repo/b.rs");
    fs::write(&file, "fn c() {}\n").unwrap();
    window
        .update(&mut visual, |code, _, cx| {
            code.sync_file(Some(Instant::now()), cx);
        })
        .unwrap();
    wait_code_cx(cx, &window, |code, cx| code.file.read(cx).is_idle());
    super::super::test_core::draw_window(&mut visual);
    let keep = visual.debug_bounds("code-strip-keep").unwrap().center();
    visual.simulate_click(keep, gpui::Modifiers::default());
    visual.simulate_keystrokes("y secondary-s");
    wait_code_cx(cx, &window, |code, cx| {
        let is_saved = fs::read_to_string(&file).unwrap() == "xyfn b() {}\n";
        is_saved && code.file.read(cx).is_idle() && code.open.as_ref().unwrap().is_idle()
    });
    super::super::test_core::draw_window(&mut visual);
    assert!(visual.debug_bounds("code-unsaved").is_none());
    assert!(visual.debug_bounds("code-strip").is_none());

    super::super::test_core::close_window(&mut visual, window);
}

/// Until the first tree is there nobody has chosen a file, but one is shown.
#[gpui::test]
fn the_first_tree_opens_no_other_file_under_who_types(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let gate = TestGate::new();
    let held = Arc::clone(&gate);
    let hook: TreeHook = Arc::new(move |_| {
        held.pause();
        None
    });
    let (window, mut visual) = pane_with(dir.path(), &["b"], Some(hook), cx);
    wait_code_cx(cx, &window, |code, cx| {
        let file = code.file.read(cx);
        file.is_idle() && file.text().as_deref() == Some("fn b() {}\n")
    });
    super::super::test_core::draw_window(&mut visual);
    type_in_file("enter x", &window, &mut visual);

    // It comes before the other one in the rows.
    fs::write(dir.path().join("keys-repo/a.rs"), "fn a() {}\n").unwrap();
    window
        .update(&mut visual, |code, _, cx| code.saved(Instant::now(), cx))
        .unwrap();
    wait_code(cx, &window, |code| {
        let read = code.open.as_ref().unwrap().read.as_ref();
        read.is_some_and(|read| read.rows.len() == 2)
    });
    gate.release();
    wait_code_cx(cx, &window, |code, cx| {
        let open = code.open.as_ref().unwrap();
        open.tree.is_some() && open.is_idle() && code.file.read(cx).is_idle()
    });
    window
        .read_with(&visual, |code, _| {
            let open = code.open.as_ref().unwrap();
            assert!(open.pending_intent.is_none());
            assert_eq!(open.file.as_deref(), Some("b.rs"));
        })
        .unwrap();
    let typed = (true, "xfn b() {}\n".to_owned());
    assert_eq!(typed_in(&window, &visual), typed);

    super::super::test_core::close_window(&mut visual, window);
}

/// All that they can take back would go with the view.
#[gpui::test]
fn a_tree_that_fails_leaves_the_view_that_was_typed_in(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let fails = Arc::new(AtomicBool::new(false));
    let is_failing = Arc::clone(&fails);
    let hook: TreeHook = Arc::new(move |_| {
        let fails = is_failing.load(Ordering::Acquire);
        fails.then(|| "Could not read tree".to_owned())
    });
    let (window, mut visual) = pane_with(dir.path(), &["b"], Some(hook), cx);
    wait_for_text("fn b() {}\n", &window, &mut visual, cx);
    type_in_file("enter x secondary-s", &window, &mut visual);
    let folder = dir.path().join("keys-repo");
    wait_code_cx(cx, &window, |code, cx| {
        let open = code.open.as_ref().unwrap();
        let is_saved = fs::read_to_string(folder.join("b.rs")).unwrap() == "xfn b() {}\n";
        is_saved
            && !holders::is_unsaved(&open.top, "b.rs", cx)
            && open.is_idle()
            && code.file.read(cx).is_idle()
    });

    fails.store(true, Ordering::Release);
    fs::write(folder.join("c.rs"), "").unwrap();
    window
        .update(&mut visual, |code, _, cx| code.saved(Instant::now(), cx))
        .unwrap();
    wait_code_cx(cx, &window, |code, cx| {
        let open = code.open.as_ref().unwrap();
        open.error.is_some() && open.is_idle() && code.file.read(cx).is_idle()
    });
    super::super::test_core::draw_window(&mut visual);
    let typed = (true, "xfn b() {}\n".to_owned());
    assert_eq!(typed_in(&window, &visual), typed);
    visual.simulate_keystrokes("secondary-z");
    let before = (true, "fn b() {}\n".to_owned());
    assert_eq!(typed_in(&window, &visual), before);

    super::super::test_core::close_window(&mut visual, window);
}

/// What Git says of a file does not take away what somebody typed in it.
#[gpui::test]
fn a_deleted_file_stays_open_while_something_is_unsaved(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (window, mut visual) = pane_with_two_files(dir.path(), cx);
    window
        .update(&mut visual, |code, window, cx| {
            code.select_file("README.md".into(), cx);
            let focus = code.file.focus_handle(cx);
            window.focus(&focus, cx);
        })
        .unwrap();
    wait_for_text("# Fixture\n", &window, &mut visual, cx);
    visual.simulate_keystrokes("enter x");
    fs::remove_file(dir.path().join("keys-repo/README.md")).unwrap();
    window
        .update(&mut visual, |code, _, cx| code.saved(Instant::now(), cx))
        .unwrap();
    wait_code_cx(cx, &window, |code, cx| {
        let open = code.open.as_ref().unwrap();
        open.is_deleted() && open.is_idle() && code.file.read(cx).is_idle()
    });
    super::super::test_core::draw_window(&mut visual);
    assert!(visual.debug_bounds("code-strip-discard").is_some());
    window
        .read_with(&visual, |code, cx| {
            assert_eq!(code.file.read(cx).message(), None);
        })
        .unwrap();

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn a_name_selected_by_a_double_click_on_its_row_can_be_copied(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (window, mut visual) = pane_with_two_files(dir.path(), cx);
    let name = name_in_column("b.rs", &window, &visual);
    // The first click opens the file, which then has the keyboard.
    visual.simulate_click(name, gpui::Modifiers::default());
    wait_for_text("fn b() {}\n", &window, &mut visual, cx);
    visual.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Left,
        position: name,
        click_count: 2,
        ..Default::default()
    });
    visual.simulate_event(gpui::MouseUpEvent {
        button: gpui::MouseButton::Left,
        position: name,
        click_count: 2,
        ..Default::default()
    });
    let selected = window.read_with(&visual, |code, _| code.text_selection.borrow().selected());
    assert_eq!(selected.unwrap(), "b.rs");
    visual.simulate_keystrokes("secondary-c");
    let copied = visual.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("b.rs"));

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn open_file_is_read_again_in_place_and_keeps_its_line_through_a_store_error(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let wt = dir.path().join("reread-repo");
    fs::create_dir_all(wt.join("src")).unwrap();
    let make_body = |marker: &str| -> String {
        let mut s = format!("// marker: {marker}\n");
        for i in 2..=200 {
            s.push_str(&format!("pub fn f_{i}() {{}}\n"));
        }
        s
    };
    fs::write(wt.join("src/live.rs"), make_body("base")).unwrap();
    fixtures::git(&wt, &["init", "-q", "-b", "main"]);
    fixtures::git(&wt, &["add", "-A"]);
    fixtures::git(&wt, &["commit", "-qm", "initial"]);

    // First unstaged edit on line 1 (+1 -1).
    fs::write(wt.join("src/live.rs"), make_body("v1")).unwrap();
    let wt = wt.canonicalize().unwrap();
    let common = place::find(&wt).unwrap().common;

    let (repos, _) = new_test_repos("p-file-again", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![wt.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open_worktree(common.clone(), wt.clone(), cx);
        code
    });
    wait_code_cx(cx, &window, |c, app| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.tree.is_some())
            && c.file.read(app).is_idle()
    });

    // Scroll the whole file to line 35 and paint so it is really there.
    window
        .update(&mut visual, |code, _, cx| {
            code.set_files_mode(FilesMode::AllFiles, cx);
            code.file.update(cx, |file, cx| file.go_to_line(35, cx));
        })
        .unwrap();
    super::super::test_core::draw_window(&mut visual);
    window
        .read_with(&visual, |code, cx| {
            assert_eq!(code.file.read(cx).position(cx), 35);
            assert!(
                code.file
                    .read(cx)
                    .text()
                    .unwrap()
                    .starts_with("// marker: v1\n")
            );
        })
        .unwrap();

    // 1. Edit the open file keeping identical diff counts (+1 -1) and the
    //    same mtime so WorktreeRead::same_changes is true, expire
    //    freshness, and let a new read arrive in the store: Arc::ptr_eq
    //    still sees the newer read, text updates, and line 35 stays in sight.
    let live_path = wt.join("src/live.rs");
    let v1_mtime = fs::metadata(&live_path).unwrap().modified().unwrap();
    let old_read = window
        .read_with(&visual, |code, _| {
            Arc::clone(code.open.as_ref().unwrap().read.as_ref().unwrap())
        })
        .unwrap();
    {
        use std::io::Write as _;
        let mut file = fs::File::create(&live_path).unwrap();
        file.write_all(make_body("v2").as_bytes()).unwrap();
        file.set_modified(v1_mtime).unwrap();
    }
    repos.update(cx, |r, _| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
    });
    window
        .update(&mut visual, |code, _, cx| code.wake(cx))
        .unwrap();
    wait_code_cx(cx, &window, |c, app| {
        c.open.as_ref().is_some_and(Opened::is_idle)
            && c.file.read(app).is_idle()
            && c.file
                .read(app)
                .text()
                .is_some_and(|t| t.starts_with("// marker: v2\n"))
    });
    window
        .read_with(&visual, |code, cx| {
            let new_read = code.open.as_ref().unwrap().read.as_ref().unwrap();
            assert!(!Arc::ptr_eq(&old_read, new_read));
            assert!(
                WorktreeRead::same_changes(&old_read, new_read),
                "same diff counts and mtime must keep same_changes true"
            );
            assert_eq!(code.file.read(cx).position(cx), 35);
        })
        .unwrap();

    // 2. The open file is clicked, and its old bytes are read. Before they
    //    are taken, the store has a newer read. The read of the file goes to
    //    its end, and then one more brings what the file holds by now.
    let (late, read_before) = window
        .update(&mut visual, |code, _, cx| {
            code.file
                .update(cx, |file, _| file.by_hand = Some(Vec::new()));
            code.select_file("src/live.rs".into(), cx);
            let late = code
                .file
                .update(cx, |file, _| file.by_hand.take().unwrap().remove(0).0);
            (late, code.open.as_ref().unwrap().read.clone().unwrap())
        })
        .unwrap();

    // File is replaced on disk with identical counts, and the store gets a
    // newer read.
    fs::write(wt.join("src/live.rs"), make_body("v4-new")).unwrap();
    repos.update(cx, |r, _| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
    });
    window
        .update(&mut visual, |code, _, cx| code.wake(cx))
        .unwrap();
    wait_code_cx(cx, &window, |c, app| {
        let open = c.open.as_ref().unwrap();
        let read = open.read.as_ref().unwrap();
        open.is_idle() && !Arc::ptr_eq(read, &read_before) && !c.file.read(app).is_idle()
    });
    let text = |marker| agent_interface_code_text::text::Text::new(&make_body(marker));
    let _ = late.unbounded_send(reading::Answer::Text(text("v3-old").into()));
    let _ = late.unbounded_send(reading::Answer::Base(Some(text("base"))));
    wait_code_cx(cx, &window, |c, app| {
        c.file.read(app).is_idle()
            && c.file
                .read(app)
                .text()
                .is_some_and(|t| t.starts_with("// marker: v4-new\n"))
    });
    super::super::test_core::draw_window(&mut visual);
    window
        .read_with(&visual, |code, cx| {
            assert!(
                code.file
                    .read(cx)
                    .text()
                    .unwrap()
                    .starts_with("// marker: v4-new\n")
            );
            assert_eq!(code.file.read(cx).position(cx), 35);
        })
        .unwrap();

    // 3. Store reports a temporary worktree error, then a good read:
    //    line 35 is captured before the error message and restored after.
    let err_seq = repos.read_with(cx, |r, _| r.next_read_seq());
    repos.update(cx, |r, cx| {
        let repo = r.repos.get(&common).and_then(|s| s.repo.clone());
        assert!(r.apply_worktree_error(
            None,
            err_seq,
            &common,
            wt.clone(),
            repo.as_ref(),
            "Temporary git failure".into(),
        ));
        r.rebuild_entries();
        cx.notify();
    });
    cx.run_until_parked();
    window
        .read_with(&visual, |code, cx| {
            assert_eq!(code.file.read(cx).message(), Some("Temporary git failure"));
            assert_eq!(code.open.as_ref().unwrap().first_line, 35);
        })
        .unwrap();

    repos.update(cx, |r, _| {
        if let Some(state) = r.repos.get_mut(&common) {
            state.worktree_read_at.clear();
        }
    });
    window
        .update(&mut visual, |code, _, cx| code.wake(cx))
        .unwrap();
    wait_code_cx(cx, &window, |c, app| {
        c.open
            .as_ref()
            .is_some_and(|o| o.is_idle() && o.store_error.is_none())
            && c.file.read(app).is_idle()
            && c.file.read(app).surface().is_some()
    });
    super::super::test_core::draw_window(&mut visual);
    window
        .read_with(&visual, |code, cx| {
            assert_eq!(code.file.read(cx).position(cx), 35);
        })
        .unwrap();

    // 4. Opening a file at line 42 while it is momentarily empty keeps 42
    //    in memory; once its text is back, a click on it goes to 42.
    fs::write(wt.join("src/transient.rs"), b"").unwrap();
    window
        .update(&mut visual, |code, _, cx| {
            code.select_file("src/transient.rs".into(), cx);
            code.file.update(cx, |file, cx| file.go_to_line(42, cx));
        })
        .unwrap();
    wait_code_cx(cx, &window, |c, app| c.file.read(app).is_idle());
    window
        .update(&mut visual, |code, _, cx| {
            assert_eq!(code.file.read(cx).message(), Some("This file is empty"));
            assert_eq!(code.file.read(cx).position(cx), 42);
            code.save_open_memory(cx);
            assert_eq!(
                code.worktree_memory
                    .get(&(common.clone(), wt.clone()))
                    .map(|m| m.first_line),
                Some(42)
            );
        })
        .unwrap();

    fs::write(wt.join("src/transient.rs"), make_body("back")).unwrap();
    window
        .update(&mut visual, |code, _, cx| {
            code.select_file("src/transient.rs".into(), cx);
        })
        .unwrap();
    wait_code_cx(cx, &window, |c, app| {
        c.file.read(app).is_idle() && c.file.read(app).surface().is_some()
    });
    super::super::test_core::draw_window(&mut visual);
    window
        .read_with(&visual, |code, cx| {
            assert_eq!(code.file.read(cx).position(cx), 42);
        })
        .unwrap();

    super::super::test_core::close_window(&mut visual, window);
}

fn wait_code_fast(
    cx: &mut gpui::TestAppContext,
    window: &gpui::WindowHandle<Code>,
    mut cond: impl FnMut(&Code) -> bool,
) {
    let start = Instant::now();
    loop {
        cx.run_until_parked();
        if window.read_with(cx, |code, _| cond(code)).unwrap() {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "timed out waiting for Code condition in timing benchmark"
        );
        std::thread::sleep(Duration::from_micros(500));
    }
}

fn build_synthetic_worktree_read(count: usize) -> Arc<WorktreeRead> {
    let mut files = Vec::with_capacity(count);
    for i in 0..count {
        let pkg = i / 20;
        let file = i % 20;
        files.push(ChangedFile {
            path: format!("pkg-{pkg:02}/mod-00/file-{file:02}.rs"),
            from: i
                .is_multiple_of(10)
                .then(|| format!("pkg-{pkg:02}/mod-00/old-{file:02}.rs")),
            status: if i.is_multiple_of(10) {
                ChangeStatus::Renamed
            } else {
                ChangeStatus::Modified
            },
            added: Some(12),
            removed: Some(4),
            binary: false,
        });
    }
    Arc::new(WorktreeRead::from_changes(WorktreeChanges {
        base: None,
        no_common_ancestor: false,
        files,
        total_added: (count as u64) * 12,
        total_removed: (count as u64) * 4,
        last_work: now_unix_secs(),
    }))
}

fn bench_known_and_repo(
    common: &Path,
    name: &str,
    worktrees: &[(&Path, &str, bool)],
    changed_files: u32,
    now: i64,
) -> (KnownRepository, Arc<Repository>) {
    let added = u64::from(changed_files) * 12;
    let removed = u64::from(changed_files) * 4;
    let known_wts: Vec<KnownWorktree> = worktrees
        .iter()
        .enumerate()
        .map(|(idx, (top, wt_name, is_main))| KnownWorktree {
            top: (*top).to_path_buf(),
            name: (*wt_name).into(),
            branch: Some((*wt_name).into()),
            head: Some(format!("{:040x}", idx + 1)),
            committer_time: now - (idx as i64) * 10,
            subject: "bench".into(),
            is_main: *is_main,
            is_default: *is_main,
            last_work: now - (idx as i64) * 10,
            changed_files,
            total_added: added,
            total_removed: removed,
            counts_known: true,
        })
        .collect();
    let repo_wts: Vec<Worktree> = known_wts
        .iter()
        .map(|wt| Worktree {
            top: wt.top.clone(),
            name: wt.name.clone(),
            branch: wt.branch.clone(),
            head: wt.head.clone(),
            sha256: false,
            committer_time: wt.committer_time,
            subject: wt.subject.clone(),
            is_main: wt.is_main,
            is_default: wt.is_default,
            missing: false,
        })
        .collect();
    let known = KnownRepository {
        common: common.to_path_buf(),
        name: name.into(),
        default_branch: Some("main".into()),
        last_work: now,
        subject: "bench".into(),
        worktrees: known_wts,
    };
    let repo = Arc::new(Repository {
        common: common.to_path_buf(),
        name: name.into(),
        default_branch: Some("main".into()),
        default_local_oid: Some(format!("{:040x}", 1)),
        default_remote_oid: None,
        branches: Vec::new(),
        worktrees: repo_wts,
    });
    (known, repo)
}

#[gpui::test]
#[ignore = "headless --release timing benchmark: click to finished column with 50k files and 1k changed"]
fn perf_open_click_to_column_50k_files_1k_changed(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let repo_dir = dir.path().join("big-repo");
    fs::create_dir_all(&repo_dir).unwrap();
    fixtures::git(&repo_dir, &["init", "-q", "-b", "main"]);

    let base_body = "pub const X: u32 = 1;\n";
    for pkg in 0..50 {
        for m in 0..20 {
            let sub = repo_dir.join(format!("pkg-{pkg:02}/mod-{m:02}"));
            fs::create_dir_all(&sub).unwrap();
            for f in 0..50 {
                fs::write(sub.join(format!("file-{f:02}.rs")), base_body).unwrap();
            }
        }
    }
    fixtures::git(&repo_dir, &["add", "-A"]);
    fixtures::git(&repo_dir, &["commit", "-qm", "50k files"]);

    // Modify 1,000 files (20 files in each of 50 packages).
    for pkg in 0..50 {
        for f in 0..20 {
            let p = repo_dir.join(format!("pkg-{pkg:02}/mod-00/file-{f:02}.rs"));
            fs::write(
                p,
                format!("pub const X: u32 = {pkg};\npub const F: u32 = {f};\n"),
            )
            .unwrap();
        }
    }

    let top = repo_dir.canonicalize().unwrap();
    let common = place::find(&top).unwrap().common;

    let (repos, _) = new_test_repos("p-perf-click-50k", BTreeMap::new(), cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, cx| {
        r.pane_shown(1, vec![top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |r| !r.scanning && r.scanned_once);
    repos.read_with(cx, |r, _| {
        assert_eq!(
            r.worktree_read(&common, &top).unwrap().changes.files.len(),
            1_000
        );
    });

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code
    });
    visual.simulate_resize(gpui::size(px(1200.0), px(800.0)));

    // Warm click: changes already fresh in store -> Tree job + UI reveal + draw.
    let mut warm_ms = Vec::with_capacity(7);
    for iter in 0..8 {
        window
            .update(&mut visual, |code, _, cx| {
                code.back(cx);
                code.worktree_memory.clear();
            })
            .unwrap();
        cx.run_until_parked();
        let start = Instant::now();
        window
            .update(&mut visual, |code, _, cx| {
                code.open_worktree(common.clone(), top.clone(), cx);
            })
            .unwrap();
        wait_code_fast(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        let elapsed = start.elapsed().as_secs_f64() * 1e3;
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.read.as_ref().unwrap().rows.len(), 1_000);
                assert_eq!(open.tree.as_ref().unwrap().tree.total_files(), 50_000);
                assert!(open.file.is_some());
            })
            .unwrap();
        if iter > 0 {
            warm_ms.push(elapsed);
        }
    }
    print_timing(
        "perf_open_click_warm",
        "files=50000 changed=1000",
        &mut warm_ms,
    );

    // Cold click: store read stale -> Read job + Tree job + UI reveal + draw.
    let mut cold_ms = Vec::with_capacity(5);
    for iter in 0..6 {
        window
            .update(&mut visual, |code, _, cx| {
                code.back(cx);
                code.worktree_memory.clear();
            })
            .unwrap();
        repos.update(cx, |r, _| {
            if let Some(state) = r.repos.get_mut(&common) {
                state.worktree_read_at.clear();
                state.changes.remove(&top);
            }
        });
        cx.run_until_parked();
        let start = Instant::now();
        window
            .update(&mut visual, |code, _, cx| {
                code.open_worktree(common.clone(), top.clone(), cx);
            })
            .unwrap();
        wait_code_fast(cx, &window, |c| {
            c.open
                .as_ref()
                .is_some_and(|o| o.is_idle() && o.tree.is_some())
        });
        let elapsed = start.elapsed().as_secs_f64() * 1e3;
        window
            .read_with(&visual, |code, _| {
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.read.as_ref().unwrap().rows.len(), 1_000);
                assert_eq!(open.tree.as_ref().unwrap().tree.total_files(), 50_000);
            })
            .unwrap();
        if iter > 0 {
            cold_ms.push(elapsed);
        }
    }
    print_timing(
        "perf_open_click_cold",
        "files=50000 changed=1000",
        &mut cold_ms,
    );

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
#[ignore = "headless --release timing benchmark: open_worktree on UI thread with 1k changed files in store"]
fn perf_open_worktree_ui_thread_1k_changed(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let common = PathBuf::from("/bench/open-ui/.git");
    let top_a = PathBuf::from("/bench/open-ui/wt-a");
    let top_b = PathBuf::from("/bench/open-ui/wt-b");
    let read_1k = build_synthetic_worktree_read(1_000);

    let (known_repo, repo_arc) = bench_known_and_repo(
        &common,
        "open-ui-bench",
        &[(&top_a, "main", true), (&top_b, "feat/b", false)],
        1_000,
        now_unix_secs(),
    );
    let mut initial = BTreeMap::new();
    initial.insert("p-perf-open-ui".to_owned(), vec![known_repo]);
    let (repos, _) = new_test_repos("p-perf-open-ui", initial, cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, _| {
        let state = r.repos.get_mut(&common).unwrap();
        let now_inst = Instant::now();
        state.repo = Some(repo_arc);
        state.changes.insert(top_a.clone(), Arc::clone(&read_1k));
        state.changes.insert(top_b.clone(), Arc::clone(&read_1k));
        state.worktree_read_at.insert(top_a.clone(), now_inst);
        state.worktree_read_at.insert(top_b.clone(), now_inst);
        assert!(r.worktree_is_fresh(&common, &top_a));
        assert!(r.worktree_is_fresh(&common, &top_b));
    });

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.tree_hook = Some(Arc::new(|_| Some("bench-noop".to_owned())));
        code
    });

    // Case 1: opening from the list (no carry).
    let mut from_list_ms = Vec::with_capacity(100);
    for iter in 0..110 {
        window
            .update(&mut visual, |code, _, cx| {
                code.back(cx);
                code.worktree_memory.clear();
            })
            .unwrap();
        cx.run_until_parked();
        let elapsed_ms = window
            .update(&mut visual, |code, _, cx| {
                let start = Instant::now();
                code.open_worktree(common.clone(), top_a.clone(), cx);
                std::hint::black_box(code.open.as_ref().map(|o| o.file.as_deref()));
                start.elapsed().as_secs_f64() * 1e3
            })
            .unwrap();
        wait_code_fast(cx, &window, |c| {
            c.open.as_ref().is_some_and(Opened::is_idle)
        });
        if iter >= 10 {
            from_list_ms.push(elapsed_ms);
        }
    }
    print_timing(
        "perf_open_worktree_ui_from_list",
        "changed=1000",
        &mut from_list_ms,
    );

    // Case 2: switching worktrees with a carried path missing from the target
    // (worst-case scan of all 1,000 changed files on UI thread).
    let mut switch_ms = Vec::with_capacity(100);
    for iter in 0..110 {
        window
            .update(&mut visual, |code, _, cx| {
                code.worktree_memory.clear();
                code.open_worktree(common.clone(), top_a.clone(), cx);
                if let Some(open) = code.open.as_mut() {
                    open.file = Some("zzz/not-in-changed.rs".into());
                    open.user_picked_file = true;
                }
            })
            .unwrap();
        wait_code_fast(cx, &window, |c| {
            c.open.as_ref().is_some_and(Opened::is_idle)
        });
        let elapsed_ms = window
            .update(&mut visual, |code, _, cx| {
                let start = Instant::now();
                code.open_worktree(common.clone(), top_b.clone(), cx);
                std::hint::black_box(code.open.as_ref().map(|o| o.file.as_deref()));
                start.elapsed().as_secs_f64() * 1e3
            })
            .unwrap();
        wait_code_fast(cx, &window, |c| {
            c.open.as_ref().is_some_and(Opened::is_idle)
        });
        if iter >= 10 {
            switch_ms.push(elapsed_ms);
        }
    }
    print_timing(
        "perf_open_worktree_ui_switch_carry",
        "changed=1000",
        &mut switch_ms,
    );

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
#[ignore = "headless --release timing benchmark: one scroll frame of Changed and All files"]
fn perf_scroll_frame_changed_and_all_files(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let common = PathBuf::from("/bench/scroll/.git");
    let top = PathBuf::from("/bench/scroll/main");
    let read_1k = build_synthetic_worktree_read(1_000);

    let mut paths = Vec::with_capacity(50_000);
    for pkg in 0..50 {
        for m in 0..20 {
            for f in 0..50 {
                paths.push(format!("pkg-{pkg:02}/mod-{m:02}/file-{f:02}.rs"));
            }
        }
    }
    let mut tree = FileTree::from_paths(paths);
    tree.apply_changes(&read_1k.changes.files);
    for pkg in 0..50 {
        tree.expand_dir(&format!("pkg-{pkg:02}"));
        for m in 0..3 {
            tree.expand_dir(&format!("pkg-{pkg:02}/mod-{m:02}"));
        }
    }
    let visible_tree_rows = tree.visible_len();
    assert!(visible_tree_rows > 8_000);

    let (known_repo, repo_arc) = bench_known_and_repo(
        &common,
        "scroll-bench",
        &[(&top, "main", true)],
        1_000,
        now_unix_secs(),
    );
    let mut initial = BTreeMap::new();
    initial.insert("p-perf-scroll".to_owned(), vec![known_repo]);
    let (repos, _) = new_test_repos("p-perf-scroll", initial, cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, _| {
        let state = r.repos.get_mut(&common).unwrap();
        state.repo = Some(repo_arc);
        state.changes.insert(top.clone(), Arc::clone(&read_1k));
        state.worktree_read_at.insert(top.clone(), Instant::now());
        assert!(r.worktree_is_fresh(&common, &top));
    });

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        let order = code.repos.read(cx).compute_worktree_order(&common);
        code.open = Some(Opened {
            common: common.clone(),
            top: top.clone(),
            mode: FilesMode::Changed,
            file: Some("pkg-00/mod-00/file-00.rs".into()),
            first_line: 0,
            worktree_gone: false,
            pending_intent: None,
            user_picked_mode: false,
            user_picked_file: false,
            user_touched: false,
            read: Some(Arc::clone(&read_1k)),
            read_began: None,
            store_error: None,
            tree: Some(TreeStanding {
                of: Arc::clone(&read_1k),
                tree,
            }),
            failed_tree_of: None,
            error: None,
            open_dirs: BTreeSet::new(),
            dirs_rev: 0,
            read_job: None,
            watched: Watched::new(0),
            tree_job: None,
            files_scroll: ScrollHandle::new(),
            files_height: Rc::new(Cell::new(0.0)),
            scroll_file_row: Rc::new(Cell::new(None)),
            worktrees_scroll: ScrollHandle::new(),
            scroll_open_worktree: Rc::new(Cell::new(false)),
            worktree_order: order,
        });
        code
    });
    visual.simulate_resize(gpui::size(px(1200.0), px(800.0)));
    super::super::test_core::draw_window(&mut visual);
    super::super::test_core::draw_window(&mut visual);

    // Changed list scrolling frames (1,000 rows): set offset without notify,
    // then time draw_window alone so each sample is one frame.
    let changed_max_y = (1_000.0 * files::FILE_ROW_HEIGHT - 700.0).max(1.0);
    let mut changed_ms = Vec::with_capacity(100);
    for i in 0..110usize {
        let y = ((i * 192) as f32) % changed_max_y;
        window
            .read_with(&visual, |code, _| {
                code.open
                    .as_ref()
                    .unwrap()
                    .files_scroll
                    .set_offset(point(px(0.0), px(-y)));
            })
            .unwrap();
        let start = Instant::now();
        super::super::test_core::draw_window(&mut visual);
        let elapsed = start.elapsed().as_secs_f64() * 1e3;
        if i >= 10 {
            changed_ms.push(elapsed);
        }
    }
    print_timing("perf_scroll_frame_changed", "rows=1000", &mut changed_ms);

    // All files list scrolling frames (50,000 total files, >8,000 visible rows).
    window
        .update(&mut visual, |code, _, cx| {
            let open = code.open.as_mut().unwrap();
            open.mode = FilesMode::AllFiles;
            open.files_scroll.set_offset(point(px(0.0), px(0.0)));
            cx.notify();
        })
        .unwrap();
    super::super::test_core::draw_window(&mut visual);

    let tree_max_y = (visible_tree_rows as f32 * files::FILE_ROW_HEIGHT - 700.0).max(1.0);
    let mut all_ms = Vec::with_capacity(100);
    for i in 0..110usize {
        let y = ((i * 512) as f32) % tree_max_y;
        window
            .read_with(&visual, |code, _| {
                code.open
                    .as_ref()
                    .unwrap()
                    .files_scroll
                    .set_offset(point(px(0.0), px(-y)));
            })
            .unwrap();
        let start = Instant::now();
        super::super::test_core::draw_window(&mut visual);
        let elapsed = start.elapsed().as_secs_f64() * 1e3;
        if i >= 10 {
            all_ms.push(elapsed);
        }
    }
    print_timing(
        "perf_scroll_frame_all_files",
        &format!("total_files=50000 visible_rows={visible_tree_rows}"),
        &mut all_ms,
    );

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
#[ignore = "headless --release timing benchmark: apply_tree_answer reveal in a 10,000-file folder on UI thread"]
fn perf_apply_tree_answer_reveal_10k_folder(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let mut paths = Vec::with_capacity(11_000);
    for i in 0..10_000 {
        paths.push(format!("big/file_{i:04}.rs"));
    }
    for d in 0..20 {
        for f in 0..50 {
            paths.push(format!("other_{d:02}/f_{f:02}.rs"));
        }
    }
    let target_path = "big/file_9999.rs";

    // Part 1: FileTree::reveal alone on a freshly built collapsed tree
    // (worst-case last file inside a 10,000-file folder).
    let mut reveal_ms = Vec::with_capacity(40);
    for iter in 0..45 {
        let mut tree = FileTree::from_paths(paths.clone());
        let start = Instant::now();
        let row = tree.reveal(target_path);
        let elapsed = start.elapsed().as_secs_f64() * 1e3;
        assert!(row.is_some_and(|idx| idx >= 10_000));
        std::hint::black_box(row);
        if iter >= 5 {
            reveal_ms.push(elapsed);
        }
    }
    print_timing(
        "perf_tree_reveal_10k_folder",
        "files_in_folder=10000",
        &mut reveal_ms,
    );

    // Part 2: full Code::apply_tree_answer on the UI thread (resolving
    // opening intent, revealing big/file_9999.rs, updating open_dirs,
    // scrolling into sight, saving memory, and notifying).
    let common = PathBuf::from("/bench/reveal-10k/.git");
    let top = PathBuf::from("/bench/reveal-10k/main");
    let now = now_unix_secs();
    let read_10k = Arc::new(WorktreeRead::from_changes(WorktreeChanges {
        base: None,
        no_common_ancestor: false,
        files: vec![ChangedFile {
            path: target_path.into(),
            from: None,
            status: ChangeStatus::Modified,
            added: Some(5),
            removed: Some(2),
            binary: false,
        }],
        total_added: 5,
        total_removed: 2,
        last_work: now,
    }));
    let (known_repo, repo_arc) =
        bench_known_and_repo(&common, "reveal-10k", &[(&top, "main", true)], 1, now);
    let mut initial = BTreeMap::new();
    initial.insert("p-perf-reveal-10k".to_owned(), vec![known_repo]);
    let (repos, _) = new_test_repos("p-perf-reveal-10k", initial, cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, _| {
        let state = r.repos.get_mut(&common).unwrap();
        state.repo = Some(repo_arc);
        state.changes.insert(top.clone(), Arc::clone(&read_10k));
        state.worktree_read_at.insert(top.clone(), Instant::now());
        assert!(r.worktree_is_fresh(&common, &top));
    });

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code
    });

    let mut apply_ms = Vec::with_capacity(40);
    for iter in 0..45u64 {
        let mut tree = FileTree::from_paths(paths.clone());
        tree.apply_changes(&read_10k.changes.files);
        let token = iter + 1;
        let elapsed = window
            .update(&mut visual, |code, _, cx| {
                let order = code.repos.read(cx).compute_worktree_order(&common);
                code.open = Some(Opened {
                    common: common.clone(),
                    top: top.clone(),
                    mode: FilesMode::AllFiles,
                    file: None,
                    first_line: 0,
                    worktree_gone: false,
                    pending_intent: Some(OpenIntent::Keep {
                        mode: FilesMode::AllFiles,
                        file: Some(target_path.into()),
                        first_line: 0,
                    }),
                    user_picked_mode: false,
                    user_picked_file: false,
                    user_touched: false,
                    read: Some(Arc::clone(&read_10k)),
                    read_began: None,
                    store_error: None,
                    tree: None,
                    failed_tree_of: None,
                    error: None,
                    open_dirs: BTreeSet::new(),
                    dirs_rev: 0,
                    read_job: None,
                    watched: Watched::new(0),
                    tree_job: Some(TreeJob {
                        token,
                        of: Arc::clone(&read_10k),
                        dirs_rev: 0,
                        snapshot_dirs: BTreeSet::new(),
                        touched: Touched::default(),
                        _cancel: CancelOnDrop(Arc::new(AtomicBool::new(false))),
                    }),
                    files_scroll: ScrollHandle::new(),
                    files_height: Rc::new(Cell::new(700.0)),
                    scroll_file_row: Rc::new(Cell::new(None)),
                    worktrees_scroll: ScrollHandle::new(),
                    scroll_open_worktree: Rc::new(Cell::new(false)),
                    worktree_order: order,
                });
                let start = Instant::now();
                code.apply_tree_answer(TreeAnswer::Ready { token, tree }, cx);
                let ms = start.elapsed().as_secs_f64() * 1e3;
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.file.as_deref(), Some(target_path));
                assert!(open.open_dirs.contains("big"));
                assert!(f32::from(open.files_scroll.offset().y) < 0.0);
                ms
            })
            .unwrap();
        if iter >= 5 {
            apply_ms.push(elapsed);
        }
    }
    print_timing(
        "perf_apply_tree_answer_reveal_10k",
        "files_in_folder=10000",
        &mut apply_ms,
    );

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
#[ignore = "headless --release timing benchmark: apply_tree_answer replacing a standing 50,000-file tree on UI thread"]
fn perf_apply_tree_answer_replace_50k_tree(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let mut paths = Vec::with_capacity(50_000);
    for d in 0..50 {
        for s in 0..10 {
            for f in 0..100 {
                paths.push(format!("dir_{d:02}/sub_{s:02}/file_{f:03}.rs"));
            }
        }
    }
    let open_dirs: BTreeSet<String> = [
        "dir_00",
        "dir_00/sub_00",
        "dir_10",
        "dir_10/sub_05",
        "dir_25",
        "dir_25/sub_09",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let open_file = "dir_00/sub_00/file_000.rs";

    let common = PathBuf::from("/bench/replace-50k/.git");
    let top = PathBuf::from("/bench/replace-50k/main");
    let now = now_unix_secs();
    let read_50k = build_synthetic_worktree_read(1_000);
    let (known_repo, repo_arc) =
        bench_known_and_repo(&common, "replace-50k", &[(&top, "main", true)], 1_000, now);
    let mut initial = BTreeMap::new();
    initial.insert("p-perf-replace-50k".to_owned(), vec![known_repo]);
    let (repos, _) = new_test_repos("p-perf-replace-50k", initial, cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, _| {
        let state = r.repos.get_mut(&common).unwrap();
        state.repo = Some(repo_arc);
        state.changes.insert(top.clone(), Arc::clone(&read_50k));
        state.worktree_read_at.insert(top.clone(), Instant::now());
        assert!(r.worktree_is_fresh(&common, &top));
    });

    let build_tree = || {
        let mut tree = FileTree::from_paths(paths.clone());
        tree.apply_changes(&read_50k.changes.files);
        for dir in &open_dirs {
            tree.expand_dir(dir);
        }
        tree
    };

    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        let order = code.repos.read(cx).compute_worktree_order(&common);
        code.open = Some(Opened {
            common: common.clone(),
            top: top.clone(),
            mode: FilesMode::AllFiles,
            file: Some(open_file.into()),
            first_line: 0,
            worktree_gone: false,
            pending_intent: None,
            user_picked_mode: false,
            user_picked_file: false,
            user_touched: false,
            read: Some(Arc::clone(&read_50k)),
            read_began: None,
            store_error: None,
            tree: Some(TreeStanding {
                of: Arc::clone(&read_50k),
                tree: build_tree(),
            }),
            failed_tree_of: None,
            error: None,
            open_dirs: open_dirs.clone(),
            dirs_rev: 0,
            read_job: None,
            watched: Watched::new(0),
            tree_job: None,
            files_scroll: ScrollHandle::new(),
            files_height: Rc::new(Cell::new(700.0)),
            scroll_file_row: Rc::new(Cell::new(None)),
            worktrees_scroll: ScrollHandle::new(),
            scroll_open_worktree: Rc::new(Cell::new(false)),
            worktree_order: order,
        });
        code.sync_file(None, cx);
        code
    });
    wait_code_cx(cx, &window, |c, app| c.file.read(app).is_idle());

    let mut apply_ms = Vec::with_capacity(40);
    for iter in 0..45u64 {
        let new_tree = build_tree();
        let token = iter + 1;
        let elapsed = window
            .update(&mut visual, |code, _, cx| {
                let open = code.open.as_mut().unwrap();
                open.tree_job = Some(TreeJob {
                    token,
                    of: Arc::clone(&read_50k),
                    dirs_rev: open.dirs_rev,
                    snapshot_dirs: open.open_dirs.clone(),
                    touched: Touched::default(),
                    _cancel: CancelOnDrop(Arc::new(AtomicBool::new(false))),
                });
                let start = Instant::now();
                code.apply_tree_answer(
                    TreeAnswer::Ready {
                        token,
                        tree: new_tree,
                    },
                    cx,
                );
                let ms = start.elapsed().as_secs_f64() * 1e3;
                let open = code.open.as_ref().unwrap();
                assert!(open.tree.is_some());
                assert_eq!(open.file.as_deref(), Some(open_file));
                ms
            })
            .unwrap();
        if iter >= 5 {
            apply_ms.push(elapsed);
        }
    }
    print_timing(
        "perf_apply_tree_answer_replace_50k_tree",
        "files=50000 open_dirs=6",
        &mut apply_ms,
    );

    super::super::test_core::close_window(&mut visual, window);
}

#[gpui::test]
#[ignore = "headless --release timing benchmark: new counts on a standing 50,000-file tree, and a call of the watch with 4,096 paths, on UI thread"]
fn perf_follow_50k_tree_1k_changed(cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let path = |i: usize| {
        let (dir, sub, file) = (i / 1_000, i / 100 % 10, i % 100);
        format!("dir_{dir:02}/sub_{sub:02}/file_{file:03}.rs")
    };
    // Every fiftieth file has changed, each time by another number of lines.
    let read_with = |added: u64| {
        let files = (0..1_000).map(|i| ChangedFile {
            path: path(i * 50),
            from: None,
            status: ChangeStatus::Modified,
            added: Some(added),
            removed: Some(4),
            binary: false,
        });
        Arc::new(WorktreeRead::from_changes(WorktreeChanges {
            base: None,
            no_common_ancestor: false,
            files: files.collect(),
            total_added: 1_000 * added,
            total_removed: 4_000,
            last_work: now_unix_secs(),
        }))
    };

    let common = PathBuf::from("/bench/follow-50k/.git");
    let top = PathBuf::from("/bench/follow-50k/main");
    let first = read_with(1);
    let (known_repo, repo_arc) = bench_known_and_repo(
        &common,
        "follow-50k",
        &[(&top, "main", true)],
        1_000,
        now_unix_secs(),
    );
    let mut initial = BTreeMap::new();
    initial.insert("p-perf-follow-50k".to_owned(), vec![known_repo]);
    let (repos, _) = new_test_repos("p-perf-follow-50k", initial, cx);
    wait_for(cx, &repos, |r| r.known_loaded);
    repos.update(cx, |r, _| {
        let state = r.repos.get_mut(&common).unwrap();
        state.repo = Some(repo_arc);
        state.changes.insert(top.clone(), Arc::clone(&first));
        state.worktree_read_at.insert(top.clone(), Instant::now());
    });

    // There is nothing on disk, so the tree is put there by hand.
    let (window, mut visual) = super::super::test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos.clone(), Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.tree_hook = Some(Arc::new(|_| Some("bench-noop".to_owned())));
        code.open_worktree(common.clone(), top.clone(), cx);
        code
    });
    wait_code(cx, &window, |c| {
        c.open.as_ref().is_some_and(Opened::is_idle)
    });
    window
        .update(&mut visual, |code, _, _| {
            let mut tree = FileTree::from_paths((0..50_000).map(path).collect());
            tree.apply_changes(&first.changes.files);
            let open = code.open.as_mut().unwrap();
            open.tree = Some(TreeStanding { of: first, tree });
            (open.failed_tree_of, open.error) = (None, None);
            open.watched = Watched::new(7);
        })
        .unwrap();

    let mut counts_ms = Vec::with_capacity(100);
    for added in 2..112 {
        let newest = read_with(added);
        repos.update(cx, |r, _| {
            let state = r.repos.get_mut(&common).unwrap();
            state.changes.insert(top.clone(), Arc::clone(&newest));
        });
        let elapsed = window
            .update(&mut visual, |code, _, cx| {
                let start = Instant::now();
                code.sync_from_repos(cx);
                let ms = start.elapsed().as_secs_f64() * 1e3;
                let open = code.open.as_ref().unwrap();
                assert!(Arc::ptr_eq(&open.tree.as_ref().unwrap().of, &newest));
                assert!(open.tree_job.is_none());
                ms
            })
            .unwrap();
        if added >= 12 {
            counts_ms.push(elapsed);
        }
    }
    print_timing(
        "perf_follow_new_counts",
        "files=50000 changed=1000",
        &mut counts_ms,
    );

    // All changed files, and new ones beside others that the tree has. None of
    // them asks for a tree, so each is looked for.
    let changed = (0..1_000).map(|i| path(i * 50));
    let new = (0..3_096).map(|i| format!("dir_25/sub_05/new_{i:04}.rs"));
    let touched = agent_interface_code::watch::Touched {
        paths: changed.chain(new).map(PathBuf::from).collect(),
        ..Default::default()
    };
    assert_eq!(touched.paths.len(), 4_096);
    let mut touched_ms = Vec::with_capacity(100);
    for iter in 0..110 {
        let touched = touched.clone();
        let elapsed = window
            .update(&mut visual, |code, _, cx| {
                let start = Instant::now();
                code.touched(7, touched, start, cx);
                let ms = start.elapsed().as_secs_f64() * 1e3;
                let open = code.open.as_ref().unwrap();
                assert!(!open.watched.tree_turn.is_behind());
                ms
            })
            .unwrap();
        if iter >= 10 {
            touched_ms.push(elapsed);
        }
    }
    print_timing(
        "perf_follow_touched",
        "files=50000 changed=1000 paths=4096",
        &mut touched_ms,
    );

    super::super::test_core::close_window(&mut visual, window);
}
