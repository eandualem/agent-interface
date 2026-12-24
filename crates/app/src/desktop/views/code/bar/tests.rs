use std::{collections::BTreeMap, fs, path::Path};

use agent_interface_code::place;
use gpui::{Modifiers, TestAppContext, VisualTestContext, WindowHandle, size};

use super::*;
use crate::desktop::views::{
    code::{test_support::*, *},
    test_core,
};

const ARROWS: [&str; 2] = ["code-previous-change", "code-next-change"];

/// The bar's controls with the code under them.
struct Pane {
    code: Entity<Code>,
    _drawn: Subscription,
}

impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let controls = self.code.update(cx, |code, cx| code.bar_controls(cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(controls)
            .child(div().flex_1().min_h_0().child(self.code.clone()))
    }
}

/// A pane that has the repository open. Nothing in it has the keyboard.
fn pane(
    top: &Path,
    cx: &mut TestAppContext,
) -> (Entity<Code>, WindowHandle<Pane>, VisualTestContext) {
    cx.executor().allow_parking();
    let top = top.canonicalize().unwrap();
    let common = place::find(&top).unwrap().common;
    let (repos, _) = new_test_repos("p-bar", BTreeMap::new(), cx);
    wait_for(cx, &repos, |repos| repos.known_loaded);
    repos.update(cx, |repos, cx| {
        repos.pane_shown(1, vec![top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |repos| !repos.scanning && repos.scanned_once);
    let (window, mut visual) = test_core::open_window(cx, |window, cx| {
        let code = cx.new(|cx| {
            let mut code = Code::new(repos, Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.open_worktree(common, top, cx);
            code
        });
        let drawn = cx.observe(&code, |_, _, cx| cx.notify());
        Pane {
            code,
            _drawn: drawn,
        }
    });
    visual.simulate_resize(size(px(1000.0), px(320.0)));
    let code = window.read_with(&visual, |pane, _| pane.code.clone());
    let code = code.unwrap();
    settle(&code, &mut visual);
    (code, window, visual)
}

/// Wait until everything asked for is read and drawn.
fn settle(code: &Entity<Code>, visual: &mut VisualTestContext) {
    wait_for(visual, code, |code| {
        let open = code.open.as_ref().unwrap();
        open.is_idle() && open.tree.is_some()
    });
    let file = code.read_with(visual, |code, _| code.file.clone());
    wait_for(visual, &file, File::is_idle);
    test_core::draw_window(visual);
}

#[gpui::test]
fn the_arrows_lead_through_the_changes_and_give_the_file_the_keys(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("arrows-repo");
    init_repo(&top, "initial");
    let mut lines: Vec<String> = (0..100).map(|n| format!("line {n}\n")).collect();
    fs::write(top.join("a"), lines.concat()).unwrap();
    fixtures::git(&top, &["add", "-A"]);
    fixtures::git(&top, &["commit", "-qm", "a file"]);
    (lines[0], lines[99]) = ("first\n".to_owned(), "last\n".to_owned());
    fs::write(top.join("a"), lines.concat()).unwrap();
    fs::write(top.join("b"), "new\n").unwrap();

    let (code, window, mut visual) = pane(&top, cx);
    let open = |visual: &VisualTestContext| {
        let open = code.read_with(visual, |code, _| code.open.as_ref().unwrap().file.clone());
        open.unwrap()
    };
    let [previous, next] = ARROWS;
    let steps = [
        (next, "a", "at its last change"),
        (next, "b", ""),
        (next, "b", "nothing is after it"),
        (previous, "a", "at its last change"),
        (previous, "a", "at its first change"),
    ];
    for (number, (arrow, file, why)) in steps.into_iter().enumerate() {
        let at = visual.debug_bounds(arrow).expect(arrow).center();
        visual.simulate_click(at, Modifiers::none());
        settle(&code, &mut visual);
        assert_eq!(open(&visual), file, "step {number}: {why}");
        let has_keys = visual.update(|window, cx| code.read(cx).is_in_file(window, cx));
        assert!(has_keys, "step {number}");
    }
    // The keys go on from where the arrows led.
    for file in ["a", "b"] {
        visual.simulate_keystrokes("f7");
        settle(&code, &mut visual);
        assert_eq!(open(&visual), file);
    }
    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn the_arrows_are_there_only_where_a_step_can_lead_somewhere(cx: &mut TestAppContext) {
    for has_changes in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("arrows-repo");
        init_repo(&top, "initial");
        if has_changes {
            fs::write(top.join("a"), "new\n").unwrap();
        }
        let (code, window, mut visual) = pane(&top, cx);
        let drawn = |visual: &mut VisualTestContext| {
            ARROWS.map(|arrow| visual.debug_bounds(arrow).is_some())
        };
        assert_eq!(drawn(&mut visual), [has_changes; 2]);

        code.update(&mut visual, |code, cx| {
            code.open.as_mut().unwrap().worktree_gone = true;
            cx.notify();
        });
        test_core::draw_window(&mut visual);
        assert_eq!(drawn(&mut visual), [false; 2], "every file says it is gone");
        test_core::close_window(&mut visual, window);
    }
}
