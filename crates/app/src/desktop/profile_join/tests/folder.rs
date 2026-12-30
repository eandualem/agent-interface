//! The folder a join sends, named in Core's own words where Core refuses it.

use super::*;

/// The page, joined with `root` in its folder field as Core answers `replies`.
fn joined_in<'a>(
    dir: &tempfile::TempDir,
    root: &std::path::Path,
    replies: &[(i32, serde_json::Value)],
    cx: &'a mut gpui::TestAppContext,
) -> (
    Entity<Pane>,
    std::path::PathBuf,
    &'a mut gpui::VisualTestContext,
) {
    let (client, capture) = fake_setup_cli(dir.path(), replies);
    let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
    cx.refresh().unwrap();
    cx.run_until_parked();
    let field = pane.read_with(cx, |view, _| view.root.as_ref().unwrap().0.clone());
    field.update(cx, |field, cx| field.set_value(root.to_str().unwrap(), cx));
    join_by_code(&pane, cx);
    (pane, capture, cx)
}

#[gpui::test]
fn a_folder_core_refuses_is_answered_in_its_own_words_and_the_code_is_kept(
    cx: &mut gpui::TestAppContext,
) {
    const SAID: &str = "/ws/team lies inside /ws, the root of profile Work.";
    let refused = |message: &str| {
        let (exit, mut reply) = pro_required_reply("machines");
        reply["code"] = json!("workspace_root_invalid");
        reply["retry"] = json!("new_request");
        reply["message"] = json!(message);
        reply["data"] = json!({"field": "root"});
        (exit, reply)
    };
    for (message, shown) in [(SAID, SAID), ("", "Type another.")] {
        let dir = tempfile::tempdir().unwrap();
        let root = std::path::Path::new("/ws/team");
        let replies = [refused(message), approval_required_reply()];
        let (pane, capture, cx) = joined_in(&dir, root, &replies, cx);
        pane.read_with(cx, |view, _| {
            let Stage::Ended { note, root, .. } = &view.stage else {
                panic!("the join goes on");
            };
            assert!(matches!(root, Some(RootAsk::Here)));
            assert!(note.contains(shown), "{note}");
        });
        assert!(cx.debug_bounds("join-folder").is_some());

        // Another folder, with the same code.
        pane.update(cx, |view, cx| view.again(cx));
        cx.run_until_parked();
        let sent = read_captured(&capture);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["join"]["code"], sent[1]["join"]["code"]);
    }
}
