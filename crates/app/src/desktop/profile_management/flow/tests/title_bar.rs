//! First run and New profile in a window as it first opens, under a title bar
//! the app draws itself, as it does on Linux: all else starts under it.

use super::plans::guide;
use super::*;
use crate::desktop::{
    onboarding::probe::{Core, Probe},
    tests::BrowserHarness,
    window_controls::OwnCaption,
};
use serde_json::json;

/// An element's name, and its top and bottom in the window if it is drawn.
type Place = (&'static str, Option<(gpui::Pixels, gpui::Pixels)>);

/// Where `names` stand once `harness`'s window has the size it first opens at.
fn places<const N: usize>(
    names: [&'static str; N],
    harness: BrowserHarness,
    mut vcx: gpui::VisualTestContext,
) -> [Place; N] {
    let t = tokens();
    vcx.simulate_resize(gpui::size(
        px(t.size.window_width),
        px(t.size.window_height),
    ));
    settle(&mut vcx);
    settle(&mut vcx);
    let places = names.map(|name| {
        let at = vcx.debug_bounds(name);
        (name, at.map(|at| (at.top(), at.bottom())))
    });
    harness.close(&mut vcx);
    places
}

/// New profile's guide with three tools, of which Codex is missing.
fn guide_with_a_tool_missing(label: &str, cx: &mut gpui::TestAppContext) -> [Place; 5] {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (_server, profile, connection, client) =
        choices::tests::setup_guide_fixture(label, &root, None, &[]);
    let tool = |id: &str, name: &str, available: bool| {
        json!({"id": id, "display_name": name, "available": available, "setup_supported": true,
               "models": [], "efforts": [], "authentication": "unknown"})
    };
    let tools = json!({"schema_version": 1, "items": [
        tool("claude", "Claude Code", true),
        tool("codex", "Codex", false),
        tool("antigravity", "Antigravity", true),
    ]});
    std::fs::write(root.join("runtimes.json"), tools.to_string()).unwrap();
    let made = guide(root, (profile, connection, client));
    let (harness, vcx, _flow) = beside_a_workspace(&format!("{label}-by"), false, made, cx);
    let names = [
        "window-caption",
        "setup-mark",
        "recheck-tools",
        "setup-choice-back",
        "status-row",
    ];
    places(names, harness, vcx)
}

/// The mark over what first run needs, on a computer without Core.
fn first_run_mark(label: &str, cx: &mut gpui::TestAppContext) -> Place {
    let (harness, mut vcx) = BrowserHarness::start(Some(label), true, Default::default(), cx);
    harness
        .window
        .update(&mut vcx, |browser, window, cx| {
            let found = vec![("git", "/usr/bin/git".into())];
            let tmux = Some("/usr/bin/tmux".into());
            let probe = Probe::for_test("/usr/bin", found, tmux, Core::NotSetUp);
            browser.start_onboarding_with_probe(probe, true, window, cx);
        })
        .unwrap();
    let [mark] = places(["setup-mark"], harness, vcx);
    mark
}

#[gpui::test]
fn skip_for_now_stands_above_the_status_row_with_a_tool_missing(cx: &mut gpui::TestAppContext) {
    cx.set_global(OwnCaption);
    let guide = guide_with_a_tool_missing("flow-bar-skip", cx);
    let [(_, caption), _, (_, again), (_, skip), (_, row)] = guide;
    let in_sight = skip
        .zip(row)
        .is_some_and(|((_, bottom), (top, _))| bottom <= top);
    assert!(
        caption.is_some() && again.is_some() && in_sight,
        "top and bottom of each: {guide:?}"
    );
}

/// So it doesn't jump from one to the other either.
#[gpui::test]
fn the_mark_stands_at_one_place_with_and_without_the_title_bar(cx: &mut gpui::TestAppContext) {
    let first = first_run_mark("flow-bar-first", cx);
    let [_, new, ..] = guide_with_a_tool_missing("flow-bar-new", cx);
    cx.set_global(OwnCaption);
    let first_under = first_run_mark("flow-bar-first-own", cx);
    let [_, new_under, ..] = guide_with_a_tool_missing("flow-bar-new-own", cx);
    let marks = [first, new, first_under, new_under];
    assert!(
        first.1.is_some() && marks.iter().all(|mark| *mark == first),
        "first run and New profile without it, then with it: {marks:?}"
    );
}
