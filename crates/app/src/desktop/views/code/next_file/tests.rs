use std::{collections::BTreeMap, fs, path::Path};

use agent_interface_code::place;
use gpui::{TestAppContext, VisualTestContext, WindowHandle, size};

use super::*;
use crate::desktop::views::{
    code::{test_support::*, *},
    test_core,
};

/// A hundred lines, some of them changed.
fn lines(changed: &[usize]) -> String {
    let line = |n| match changed.contains(&n) {
        true => format!("changed {n}\n"),
        false => format!("line {n}\n"),
    };
    (0..100).map(line).collect()
}

/// A repository with files that have not changed yet.
fn repository(top: &Path, names: &[&str]) {
    init_repo(top, "initial");
    for name in names {
        fs::write(top.join(name), lines(&[])).unwrap();
    }
    fixtures::git(top, &["add", "-A"]);
    fixtures::git(top, &["commit", "-qm", "files"]);
}

/// A pane that has the repository open, and the keyboard.
fn pane(top: &Path, cx: &mut TestAppContext) -> (WindowHandle<Code>, VisualTestContext) {
    cx.executor().allow_parking();
    let top = top.canonicalize().unwrap();
    let common = place::find(&top).unwrap().common;
    let (repos, _) = new_test_repos("p-next-file", BTreeMap::new(), cx);
    wait_for(cx, &repos, |repos| repos.known_loaded);
    repos.update(cx, |repos, cx| {
        repos.pane_shown(1, vec![top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |repos| !repos.scanning && repos.scanned_once);
    let (window, mut visual) = test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos, Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open_worktree(common, top, cx);
        code.focus(window, cx);
        code
    });
    visual.simulate_resize(size(px(1000.0), px(320.0)));
    settle(&window, &mut visual, cx);
    (window, visual)
}

/// Wait until everything asked for is read and drawn.
fn settle(window: &WindowHandle<Code>, visual: &mut VisualTestContext, cx: &mut TestAppContext) {
    wait_code_cx(cx, window, |code, cx| {
        let open = code.open.as_ref().unwrap();
        let has_tree = open.tree.is_some() && !open.watched.tree_turn.is_behind();
        open.is_idle() && has_tree && code.file.read(cx).is_idle()
    });
    test_core::draw_window(visual);
}

/// Look again at what has changed on disk.
fn look_again(
    window: &WindowHandle<Code>,
    visual: &mut VisualTestContext,
    cx: &mut TestAppContext,
) {
    window
        .update(visual, |code, _, cx| {
            let common = code.open.as_ref().unwrap().common.clone();
            code.repos.update(cx, |repos, _| {
                let state = repos.repos.get_mut(&common).unwrap();
                state.worktree_read_at.clear();
            });
            code.wake(cx);
        })
        .unwrap();
    settle(window, visual, cx);
}

#[gpui::test]
fn steps_lead_through_the_changed_files_and_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("steps-repo");
    repository(&top, &["a", "b", "c", "d"]);
    fs::write(top.join("a"), lines(&[0])).unwrap();
    fs::remove_file(top.join("b")).unwrap();
    fs::write(top.join("c"), lines(&[0, 99])).unwrap();
    fs::write(top.join("d"), lines(&[0])).unwrap();

    let (window, mut visual) = pane(&top, cx);
    let steps = [
        ("shift-f7", "a", "nothing is before it"),
        ("f7", "b", "it is deleted, and says so"),
        ("f7", "c", "at its first change"),
        ("f7", "c", "at its last change"),
        ("f7", "d", ""),
        ("f7", "d", "nothing is after it"),
        ("shift-f7 shift-f7", "c", "the second is still made in d"),
        ("f7", "d", "c was at its last change"),
        ("shift-f7", "c", "at its last change"),
        ("shift-f7", "c", "at its first change"),
        ("shift-f7", "b", ""),
        ("shift-f7", "a", ""),
    ];
    for (number, (keys, file, why)) in steps.into_iter().enumerate() {
        visual.simulate_keystrokes(keys);
        settle(&window, &mut visual, cx);
        window
            .update(&mut visual, |code, window, cx| {
                let open = code.open.as_ref().unwrap().file.as_deref();
                assert_eq!(open, Some(file), "step {number}: {why}");
                assert_eq!(code.is_in_file(window, cx), number > 0, "step {number}");
            })
            .unwrap();
    }
    test_core::close_window(&mut visual, window);
}

/// A step from it leads on from where it was, among the files that Git tracks or
/// after them, among the new ones. Under All files so does one from any file that
/// has not changed.
#[gpui::test]
fn a_file_that_is_not_changed_any_more_still_leads_on(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("reverted-repo");
    repository(&top, &["b", "d", "f"]);
    for name in ["b", "d", "f", "a", "c", "e"] {
        fs::write(top.join(name), lines(&[0])).unwrap();
    }

    let (window, mut visual) = pane(&top, cx);
    let open = |visual: &VisualTestContext| {
        let open = window.read_with(visual, |code, _| code.open.as_ref().unwrap().file.clone());
        open.unwrap().unwrap()
    };
    // The order is b, d, f and then a, c, e.
    for mode in [FilesMode::Changed, FilesMode::AllFiles] {
        window
            .update(&mut visual, |code, _, cx| code.set_files_mode(mode, cx))
            .unwrap();
        for (gone, before, after) in [("d", "b", "f"), ("c", "a", "e")] {
            for (keys, to) in [("f7", after), ("shift-f7", before)] {
                fs::write(top.join(gone), lines(&[0])).unwrap();
                look_again(&window, &mut visual, cx);
                window
                    .update(&mut visual, |code, _, cx| code.select_file(gone.into(), cx))
                    .unwrap();
                settle(&window, &mut visual, cx);
                match gone {
                    "d" => fs::write(top.join(gone), lines(&[])).unwrap(),
                    _ => fs::remove_file(top.join(gone)).unwrap(),
                }
                look_again(&window, &mut visual, cx);
                assert_eq!(open(&visual), gone);
                visual.simulate_keystrokes(keys);
                settle(&window, &mut visual, cx);
                assert_eq!(open(&visual), to, "{mode:?}: {keys} from {gone}");
            }
        }
    }
    test_core::close_window(&mut visual, window);
}

/// A worktree that had no changes when it was opened has no file open, and none
/// opens by itself once something is written in it.
#[gpui::test]
fn without_an_open_file_a_step_leads_to_the_first_or_the_last_one(cx: &mut TestAppContext) {
    for (keys, to) in [("f7", "a"), ("shift-f7", "c")] {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("clean-repo");
        let names = ["a", "b", "c"];
        repository(&top, &names);
        let (window, mut visual) = pane(&top, cx);
        for name in names {
            fs::write(top.join(name), lines(&[0])).unwrap();
        }
        look_again(&window, &mut visual, cx);
        let open = |visual: &VisualTestContext| {
            let open = window.read_with(visual, |code, _| code.open.as_ref().unwrap().file.clone());
            open.unwrap()
        };
        assert_eq!(open(&visual), None);
        visual.simulate_keystrokes(keys);
        settle(&window, &mut visual, cx);
        assert_eq!(open(&visual).as_deref(), Some(to), "{keys}");
        test_core::close_window(&mut visual, window);
    }
}

#[gpui::test]
fn an_emptied_file_among_all_files_says_so_and_has_the_keys(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("emptied-repo");
    repository(&top, &["a", "b", "c"]);
    fs::write(top.join("a"), lines(&[0])).unwrap();
    fs::write(top.join("b"), "").unwrap();
    fs::write(top.join("c"), lines(&[0])).unwrap();

    let (window, mut visual) = pane(&top, cx);
    window
        .update(&mut visual, |code, _, cx| {
            code.set_files_mode(FilesMode::AllFiles, cx);
        })
        .unwrap();
    settle(&window, &mut visual, cx);
    let empty = Some("This file is empty");
    for (keys, name, words) in [
        ("f7", "b", empty),
        ("f7", "c", None),
        ("shift-f7", "b", empty),
        ("shift-f7", "a", None),
        ("f7", "b", empty),
    ] {
        visual.simulate_keystrokes(keys);
        settle(&window, &mut visual, cx);
        window
            .read_with(&visual, |code, cx| {
                let open = code.open.as_ref().unwrap().file.as_deref();
                assert_eq!((open, code.file.read(cx).message()), (Some(name), words));
            })
            .unwrap();
    }
    visual.simulate_keystrokes("escape");
    let is_open = window.read_with(&visual, |code, _| code.is_open());
    assert!(!is_open.unwrap());
    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn the_next_file_is_named_and_follows_what_changes(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("next-repo");
    repository(&top, &["a", "b", "c"]);
    fs::write(top.join("a"), lines(&[0])).unwrap();
    fs::write(top.join("c"), lines(&[0, 1])).unwrap();

    let (window, mut visual) = pane(&top, cx);
    let next = |cx: &mut TestAppContext| {
        let next = window.read_with(cx, |code, cx| {
            let surface = code.file.read(cx).surface().unwrap();
            surface.read(cx).leads_on().cloned()
        });
        next.unwrap()
            .map(|next| (next.name.to_string(), next.added, next.removed))
    };
    assert_eq!(next(cx), Some(("c".to_owned(), Some(2), Some(2))));

    fs::write(top.join("b"), b"\0").unwrap();
    look_again(&window, &mut visual, cx);
    assert_eq!(next(cx), Some(("b".to_owned(), None, None)));

    window
        .update(&mut visual, |code, _, cx| code.select_file("c".into(), cx))
        .unwrap();
    settle(&window, &mut visual, cx);
    assert_eq!(next(cx), None);
    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn the_files_column_scrolls_to_the_file_only_if_it_is_out_of_sight(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("column-repo");
    init_repo(&top, "initial");
    fs::create_dir(top.join("src")).unwrap();
    for number in 0..60 {
        fs::write(top.join(format!("src/{number:02}")), "new\n").unwrap();
    }

    let (window, mut visual) = pane(&top, cx);
    for mode in [FilesMode::Changed, FilesMode::AllFiles] {
        window
            .update(&mut visual, |code, window, cx| {
                // How far down the column is after a step.
                let mut step = |code: &mut Code, cx: &mut Context<Code>| {
                    code.step(Step::Next, window, cx);
                    -f32::from(code.open.as_ref().unwrap().files_scroll.offset().y)
                };
                code.select_file("src/00".into(), cx);
                code.set_files_mode(mode, cx);
                assert_eq!(step(code, cx), 0.0, "{mode:?}");

                code.select_file("src/40".into(), cx);
                if mode == FilesMode::AllFiles {
                    let tree = &code.open.as_ref().unwrap().tree.as_ref().unwrap().tree;
                    let folder = tree.visible_index_of(tree.find_dir("src").unwrap());
                    code.toggle_dir(folder.unwrap(), "src".into(), cx);
                }
                let down = step(code, cx);
                let open = code.open.as_ref().unwrap();
                assert_eq!(open.file.as_deref(), Some("src/41"));
                let row = match mode {
                    FilesMode::Changed => 41,
                    FilesMode::AllFiles => {
                        let tree = &open.tree.as_ref().unwrap().tree;
                        let row = tree.visible_index_of(tree.find_file("src/41").unwrap());
                        row.expect("its folder is open again")
                    }
                };
                let (above, height) = (row as f32 * FILE_ROW_HEIGHT, open.files_height.get());
                assert!(height > 0.0);
                assert!(
                    above >= down && above + FILE_ROW_HEIGHT <= down + height,
                    "{mode:?}: row {row}, {down} down in {height}"
                );
                assert_eq!(step(code, cx), down, "{mode:?}: the next one is in sight");
            })
            .unwrap();
    }
    test_core::close_window(&mut visual, window);
}
