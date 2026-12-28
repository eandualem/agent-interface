//! The line of the Git name and email under a new profile's name: it is read while the
//! screen is there already, and nothing under it moves as it comes.

use super::*;

/// Continue and the way out, before this computer's Git name is known and after.
/// `shown` is what the line has only then.
fn moves(first: bool, computer: (&str, &str), shown: &'static str, cx: &mut gpui::TestAppContext) {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let client = provider(&root);
    let computer = (computer.0.to_owned(), computer.1.to_owned());
    let found = computer.clone();
    let (flow, cx) = cx.add_window_view(|window, cx| {
        let mut flow = Flow::for_test(client, Some(root), String::new(), None, found, window, cx);
        if first {
            flow.for_first_run(None, Default::default(), cx);
        }
        flow
    });
    settle(cx);
    flow.update(cx, |flow, cx| {
        flow.git.computer = None;
        cx.notify();
    });
    settle(cx);
    let out = if first {
        "terminals-only"
    } else {
        "profile-flow-cancel"
    };
    let places = |cx: &mut gpui::VisualTestContext| {
        ["profile-flow-continue", out].map(|name| cx.debug_bounds(name).expect(name))
    };
    let before = places(cx);
    assert!(cx.debug_bounds(shown).is_none());

    flow.update(cx, |flow, cx| flow.found_identity(computer, cx));
    settle(cx);
    assert!(cx.debug_bounds(shown).is_some());
    assert_eq!(places(cx), before, "first run: {first}, {shown}");
}

#[gpui::test]
fn nothing_moves_as_first_run_offers_to_add_a_git_name(cx: &mut gpui::TestAppContext) {
    moves(true, ("", ""), "git-add", cx);
}

#[gpui::test]
fn nothing_moves_as_first_run_finds_a_git_name(cx: &mut gpui::TestAppContext) {
    moves(true, ("Example", "git@example.com"), "git-commits-as", cx);
}

#[gpui::test]
fn nothing_moves_as_new_profile_finds_a_git_name(cx: &mut gpui::TestAppContext) {
    moves(false, ("Example", "git@example.com"), "git-change", cx);
}
