use std::{collections::BTreeMap, fs, path::Path};

use agent_interface_code::place;
use gpui::{TestAppContext, VisualTestContext, WindowHandle, px, size};

use super::*;
use crate::{
    desktop::views::{
        code::{test_support::*, *},
        test_core,
    },
    view::find::Step,
};

#[test]
fn a_step_goes_round_the_places() {
    let (text, until) = (
        Text::new("one two\nONE\none"),
        Until::new(Instant::now() + NO_END),
    );
    let all = [0..3, 8..11, 12..15];
    // What is selected, and the number of the place that each step leads to.
    for (from, here, above, below) in [
        (0..3, 1, 3, 2),
        (8..11, 2, 1, 3),
        (12..15, 3, 2, 1),
        // Nothing, right before a place and elsewhere.
        (0..0, 1, 3, 1),
        (8..8, 2, 1, 2),
        (4..4, 2, 1, 2),
        (15..15, 1, 3, 1),
    ] {
        for (step, number) in [
            (Step::Here, here),
            (Step::Above, above),
            (Step::Below, below),
        ] {
            let shown = Some((number, all[number - 1].clone()));
            let seen = look(&text, "oNe", &from, step, &until);
            assert_eq!(seen, Seen { places: 3, shown }, "{step:?} from {from:?}");
        }
    }
    assert_eq!(
        look(&text, "o.e", &(0..0), Step::Here, &until),
        Seen::default()
    );
}

/// A hundred lines, one of them changed.
fn lines(changed: usize) -> String {
    let line = |n| match n == changed {
        true => "changed\n".to_owned(),
        false => format!("line {n}\n"),
    };
    (0..100).map(line).collect()
}

/// A pane with a repository open in which the files `a` and `b` have changed.
fn pane(top: &Path, cx: &mut TestAppContext) -> (WindowHandle<Code>, VisualTestContext) {
    cx.executor().allow_parking();
    init_repo(top, "initial");
    for name in ["a", "b"] {
        fs::write(top.join(name), lines(100)).unwrap();
    }
    fixtures::git(top, &["add", "-A"]);
    fixtures::git(top, &["commit", "-qm", "files"]);
    for name in ["a", "b"] {
        fs::write(top.join(name), lines(10)).unwrap();
    }
    let top = top.canonicalize().unwrap();
    let common = place::find(&top).unwrap().common;
    let (repos, _) = new_test_repos("p-find", BTreeMap::new(), cx);
    wait_for(cx, &repos, |repos| repos.known_loaded);
    repos.update(cx, |repos, cx| {
        repos.pane_shown(1, vec![top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |repos| !repos.scanning && repos.scanned_once);
    let (window, mut visual) = test_core::open_window(cx, |window, cx| {
        let mut code = Code::new(repos, Rc::new(Cell::new(true)), window, cx);
        code.set_shown(true, cx);
        code.open_worktree(common, top, cx);
        code
    });
    visual.simulate_resize(size(px(1000.0), px(320.0)));
    settle(&window, &mut visual, cx);
    open(&window, "a", &mut visual, cx);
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

fn open(
    window: &WindowHandle<Code>,
    path: &str,
    visual: &mut VisualTestContext,
    cx: &mut TestAppContext,
) {
    let path = path.to_owned();
    window
        .update(visual, |code, _, cx| code.select_file(path, cx))
        .unwrap();
    settle(window, visual, cx);
}

/// An agent writes the file `a`, and the pane sees it.
fn write(
    top: &Path,
    text: &str,
    window: &WindowHandle<Code>,
    visual: &mut VisualTestContext,
    cx: &mut TestAppContext,
) {
    fs::write(top.join("a"), text).unwrap();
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

/// Press the key that finds text, and type.
fn find(sought: &str, window: &WindowHandle<Code>, visual: &mut VisualTestContext) {
    let is_open = window.update(visual, |code, window, cx| code.open_find(window, cx));
    assert!(is_open.unwrap());
    test_core::draw_window(visual);
    visual.simulate_input(sought);
    test_core::draw_window(visual);
}

/// Whether the bar, the file and the view around it have the keys.
fn keys(window: &WindowHandle<Code>, visual: &mut VisualTestContext) -> [bool; 3] {
    let keys = window.update(visual, |code, window, cx| {
        let is_around = code.focus.is_focused(window);
        [
            code.finds(window, cx),
            code.is_in_file(window, cx),
            is_around,
        ]
    });
    keys.unwrap()
}

/// Which place is shown, of how many, and the line that is selected, counted from 1.
fn found(window: &WindowHandle<Code>, visual: &VisualTestContext) -> Option<(usize, usize, usize)> {
    let found = window.read_with(visual, |code, cx| {
        let found = code.counted(cx)?;
        let surface = code.file.read(cx).surface()?.read(cx);
        let line = surface.selected_lines().map_or(0, |lines| lines.first);
        Some((found.shown, found.places, line))
    });
    found.unwrap()
}

#[gpui::test]
fn text_is_found_in_the_open_file_place_by_place(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("find-repo");
    let (window, mut visual) = pane(&top, cx);

    find("LINE 7", &window, &mut visual);
    assert_eq!(keys(&window, &mut visual), [true, false, false]);
    assert_eq!(found(&window, &visual), Some((1, 11, 8)));
    for (key, place) in [
        ("enter", (2, 11, 71)),
        ("down", (3, 11, 72)),
        ("up", (2, 11, 71)),
        ("shift-enter", (1, 11, 8)),
        ("up", (11, 11, 80)),
        ("enter", (1, 11, 8)),
        ("0", (1, 1, 71)),
        ("x", (0, 0, 0)),
        ("backspace", (1, 1, 71)),
    ] {
        visual.simulate_keystrokes(key);
        test_core::draw_window(&mut visual);
        assert_eq!(found(&window, &visual), Some(place), "{key}");
    }

    // An agent puts another one in above it.
    let text = "line 70\n".to_owned() + &lines(10);
    write(&top, &text, &window, &mut visual, cx);
    assert_eq!(found(&window, &visual), None, "counted before that");
    visual.simulate_keystrokes("enter");
    test_core::draw_window(&mut visual);
    assert_eq!(found(&window, &visual), Some((1, 2, 1)));

    visual.simulate_keystrokes("escape");
    test_core::draw_window(&mut visual);
    assert_eq!(keys(&window, &mut visual), [false, true, false]);
    let selected = window.read_with(&visual, |code, cx| {
        let surface = code.file.read(cx).surface().unwrap().read(cx);
        (code.find.is_none(), surface.selected_lines().is_some())
    });
    assert_eq!(selected.unwrap(), (true, true), "the place stays selected");
    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn the_bar_goes_with_its_file_and_before_the_repository(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (window, mut visual) = pane(&dir.path().join("find-goes"), cx);
    let is_there = |visual: &VisualTestContext| {
        let is_there = window.read_with(visual, |code, _| (code.find.is_some(), code.is_open()));
        is_there.unwrap()
    };

    find("line", &window, &mut visual);
    open(&window, "b", &mut visual, cx);
    assert_eq!(is_there(&visual), (false, true));
    assert_eq!(keys(&window, &mut visual), [false, true, false]);

    find("line", &window, &mut visual);
    window
        .update(&mut visual, |code, window, cx| code.focus_file(window, cx))
        .unwrap();
    visual.simulate_keystrokes("escape");
    test_core::draw_window(&mut visual);
    assert_eq!(is_there(&visual), (false, true));
    assert_eq!(keys(&window, &mut visual), [false, true, false]);

    find("line", &window, &mut visual);
    window
        .update(&mut visual, |code, _, cx| code.back(cx))
        .unwrap();
    test_core::draw_window(&mut visual);
    assert_eq!(is_there(&visual), (false, false));
    assert_eq!(keys(&window, &mut visual), [false, false, true]);
    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn a_tab_that_was_copied_is_looked_for(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("find-tabs");
    let (window, mut visual) = pane(&top, cx);
    let text = "namevalue\nname value\nname\tvalue\n";
    write(&top, text, &window, &mut visual, cx);
    find("", &window, &mut visual);
    let copied = gpui::ClipboardItem::new_string("name\tvalue\n".to_owned());
    visual.update(|_, cx| cx.write_to_clipboard(copied));
    visual.simulate_keystrokes("secondary-v");
    test_core::draw_window(&mut visual);
    assert_eq!(found(&window, &visual), Some((1, 1, 3)));
    test_core::close_window(&mut visual, window);
}

/// What the person does in the text counts, and not what a search finds afterwards.
#[gpui::test]
fn a_late_answer_takes_nobody_from_where_they_went(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (window, mut visual) = pane(&dir.path().join("find-late"), cx);
    let leads_away = |begin: Option<surface::GoTo>, visual: &mut VisualTestContext| {
        let leads_away = window.update(visual, |code, _, cx| {
            code.file.update(cx, |file, _| {
                if let Some(change) = begin {
                    file.begin_at(change);
                }
                file.leads_away()
            })
        });
        leads_away.unwrap()
    };
    assert!(leads_away(Some(surface::GoTo::First), &mut visual));
    find("line 7", &window, &mut visual);
    assert!(
        !leads_away(None, &mut visual),
        "they look for something by now"
    );
    assert_eq!(found(&window, &visual), Some((1, 11, 8)));
    visual.simulate_keystrokes("enter");
    test_core::draw_window(&mut visual);
    assert_eq!(found(&window, &visual), Some((2, 11, 71)));
    type Act = fn(&mut Code, &mut Context<Code>);
    let acts: [(Act, (usize, usize)); 2] = [
        (
            |code, cx| {
                let back = file::Step::Previous;
                code.file.update(cx, |file, cx| file.step(back, cx));
            },
            (71, 71),
        ),
        (
            |code, cx| {
                let surface = code.file.read(cx).surface().unwrap().clone();
                let all = gpui::Keystroke::parse("secondary-a").unwrap();
                assert!(surface.update(cx, |surface, cx| surface.key(&all, cx)));
            },
            (1, 100),
        ),
    ];
    for (act, lines) in acts {
        window
            .update(&mut visual, |code, _, cx| {
                code.look_for(Step::Below, cx);
                code.look_for(Step::Below, cx);
                act(code, cx);
            })
            .unwrap();
        test_core::draw_window(&mut visual);
        let selected = window.read_with(&visual, |code, cx| {
            let surface = code.file.read(cx).surface().unwrap().read(cx);
            surface
                .selected_lines()
                .map(|lines| (lines.first, lines.last))
        });
        assert_eq!(selected.unwrap(), Some(lines));
        assert_eq!(found(&window, &visual), None);
    }
    test_core::close_window(&mut visual, window);
}

/// Each place is an accent and the letter after it, and is shown with the whole of the
/// two letters that it reaches into.
#[gpui::test]
fn no_place_is_passed_over_that_shares_a_letter_with_the_one_before(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("find-accents");
    let (window, mut visual) = pane(&top, cx);
    let text = "a\u{301}".repeat(4) + "\n";
    write(&top, &text, &window, &mut visual, cx);
    find("\u{301}a", &window, &mut visual);
    for number in [1, 2, 3, 1] {
        assert_eq!(found(&window, &visual), Some((number, 3, 1)));
        visual.simulate_keystrokes("enter");
        test_core::draw_window(&mut visual);
    }

    // Other words are looked for from what is selected, and not from the accent in it.
    write(&top, "a\u{301} a\n", &window, &mut visual, cx);
    for (sought, place) in [("\u{301}", (1, 1, 1)), ("a", (1, 2, 1))] {
        find(sought, &window, &mut visual);
        assert_eq!(found(&window, &visual), Some(place), "{sought}");
    }
    test_core::close_window(&mut visual, window);
}
