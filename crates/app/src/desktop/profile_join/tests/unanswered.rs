//! A join Core can't take on yet: the page says so, and asks again by itself.

use super::*;

const SAID: &str = "The service is still starting.";

/// Core can't take `action` on yet.
fn not_yet(action: &str) -> (i32, serde_json::Value) {
    let reply = json!({
        "schema_version": 4, "request_id": "__REQ_ID__", "seq": 2, "type": "result",
        "action": action, "status": "action_required", "code": "service_unavailable",
        "message": SAID, "data": {}, "completed_steps": ["preflight"], "retry": "same_request",
    });
    (3, reply)
}

#[gpui::test]
fn a_join_not_through_yet_is_not_said_to_be_asking_its_home(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let replies = [not_yet("join_profile"), approval_required_reply()];
    let (client, capture) = fake_setup_cli(dir.path(), &replies);
    let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
    let line = |view: &Pane| view.words().unwrap().1.to_string();
    // Before its answer, it is on its way.
    join_by_code_and(
        &pane,
        |view, _| assert_eq!(line(view), "Asking its home."),
        cx,
    );
    pane.read_with(cx, |view, _| {
        assert!(view.join_live());
        assert_eq!(line(view), "Not joined yet. The app keeps trying.");
        assert_eq!(view.note.as_deref(), Some(SAID));
        assert!(view.note_is_quiet(), "nothing went wrong");
    });

    // As it says: nobody presses anything.
    cx.executor().advance_clock(ASK_AGAIN);
    cx.run_until_parked();
    assert_eq!(read_captured(&capture).len(), 2);
    pane.read_with(cx, |view, _| {
        assert!(matches!(view.stage, Stage::Waiting(_)));
        assert!(line(view).starts_with("Waiting for approval"));
    });
}

/// Cancel then Back, or Back twice: Core doesn't answer the cancellation, the
/// page says how to leave, and leaving goes on giving the join up.
#[gpui::test]
fn back_leaves_at_once_after_a_cancellation_without_an_answer(cx: &mut gpui::TestAppContext) {
    let cancelled = json!({
        "schema_version": 4, "request_id": "__REQ_ID__", "seq": 3, "type": "result",
        "action": "cancel_join_profile", "status": "completed", "code": "join_cancelled",
        "message": "cancelled", "completed_steps": ["cancel"], "retry": "new_request",
        "data": {"cancelled_request_id": "__REQ_ID__", "can_start_new_request": true},
    });
    for first in [Pane::cancel, Pane::back] {
        let dir = tempfile::tempdir().unwrap();
        let replies = [
            approval_required_reply(),
            not_yet("cancel_join_profile"),
            (0, cancelled.clone()),
        ];
        let (client, capture) = fake_setup_cli(dir.path(), &replies);
        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
        let left = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = left.clone();
        let _leaves = cx
            .update(|_, cx| cx.subscribe(&pane, move |_, _: &Back, _| count.set(count.get() + 1)));
        join_by_code(&pane, cx);
        pane.update(cx, first);
        cx.run_until_parked();
        assert_eq!(left.get(), 0, "it waited for the cancellation");
        pane.read_with(cx, |view, _| {
            let note = view.note.as_deref().unwrap();
            // Core's reason and the way out; the line says the rest.
            assert_eq!(
                note,
                format!("{SAID} Back leaves this page; the join is given up in the background.")
            );
            assert!(!view.note_is_quiet());
            let (_, line) = view.words().unwrap();
            assert_eq!(line, "Not cancelled yet. The app keeps trying.");
        });
        assert_eq!(read_captured(&capture).len(), 2);

        pane.update(cx, Pane::back);
        cx.run_until_parked();
        assert_eq!(left.get(), 1, "Back left at once");
        // Its host drops the page then.
        pane.update(cx, |view, _| view.give_up_in_background());
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while read_captured(&capture).len() < 3 && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let sent = read_captured(&capture);
        assert_eq!(sent.len(), 3);
        assert_eq!(sent[2]["action"], "cancel_join_profile");
        assert_eq!(sent[2]["request_id"], sent[0]["request_id"]);
    }
}

/// An answer that can't be read is no word of Core's: it stands out.
#[gpui::test]
fn a_join_core_said_nothing_readable_about_stands_out(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (client, _) = fake_setup_cli(dir.path(), &[]);
    let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
    join_by_code(&pane, cx);
    pane.read_with(cx, |view, _| {
        assert!(view.note.is_some() && !view.note_is_quiet());
        let (_, line) = view.words().unwrap();
        assert_eq!(line, "Not joined yet. The app keeps trying.");
    });
}
