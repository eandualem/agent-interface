//! A join Core can't take on yet: the page says so, and asks again by itself.

use super::*;
use crate::desktop::tests::{UPDATING, upgrading};

const SAID: &str = "The service is still starting.";

#[gpui::test]
fn joining_by_code_during_a_core_upgrade(cx: &mut gpui::TestAppContext) {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

    let dir = tempfile::tempdir().unwrap();
    let replies = [(3, upgrading("join_profile", "__REQ_ID__")), joined_reply()];
    let (client, capture) = fake_setup_cli(dir.path(), &replies);
    let (pane, cx) =
        cx.add_window_view(|_, cx| Pane::for_first_run(client, Default::default(), cx));
    cx.refresh().unwrap();
    cx.run_until_parked();
    let code = URL_SAFE_NO_PAD.encode(
        json!({
            "v": 2, "profile_id": "1a2b3c4d5e6f", "profile_name": "Team",
            "home": "ab".repeat(32),
            "addresses": ["192.0.2.10:7480", "198.51.100.7:7480", "https://relay.example.com/"],
            "secret": URL_SAFE_NO_PAD.encode([0; 32]),
        })
        .to_string(),
    );
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.clone()));
    cx.simulate_keystrokes("secondary-v");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let quiet = pane.read_with(cx, |view, _| {
        let (title, line) = view.words().unwrap();
        assert_eq!(title.as_ref(), "Joining Team");
        assert_eq!(line.as_ref(), "Not joined yet. The app keeps trying.");
        assert_eq!(view.note.as_deref(), Some(UPDATING));
        view.note_is_quiet()
    });

    cx.executor().advance_clock(ASK_AGAIN);
    cx.run_until_parked();
    let sent = read_captured(&capture);
    assert_eq!(sent.len(), 2);
    // Neither the code nor a request containing it belongs in the test log.
    assert!(sent[0]["join"]["code"].as_str() == Some(code.as_str()));
    assert!(sent[0] == sent[1]);
    pane.read_with(cx, |view, _| assert_eq!(view.joined(), Some("Team")));
    assert!(quiet, "an upgrade is ordinary waiting");
}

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

fn cancelled() -> serde_json::Value {
    json!({
        "schema_version": 4, "request_id": "__REQ_ID__", "seq": 3, "type": "result",
        "action": "cancel_join_profile", "status": "completed", "code": "join_cancelled",
        "message": "cancelled", "completed_steps": ["cancel"], "retry": "new_request",
        "data": {"cancelled_request_id": "__REQ_ID__", "can_start_new_request": true},
    })
}

#[gpui::test]
fn quitting_while_waiting_for_approval_cancels_the_same_join(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let replies = [approval_required_reply(), (0, cancelled())];
    let (client, capture) = fake_setup_cli(dir.path(), &replies);
    let (pane, vcx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
    join_by_code(&pane, vcx);
    assert!(pane.read_with(vcx, |view, _| matches!(view.stage, Stage::Waiting(_))));
    cx.quit();
    let sent = read_captured(&capture);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[1]["action"], "cancel_join_profile");
    assert_eq!(sent[0]["request_id"], sent[1]["request_id"]);
}

/// Cancel then Back, or Back twice: Core doesn't answer the cancellation, the
/// page says how to leave, and leaving goes on giving the join up.
#[gpui::test]
fn back_leaves_at_once_after_a_cancellation_without_an_answer(cx: &mut gpui::TestAppContext) {
    for first in [Pane::cancel, Pane::back] {
        let dir = tempfile::tempdir().unwrap();
        let replies = [
            approval_required_reply(),
            not_yet("cancel_join_profile"),
            (0, cancelled()),
        ];
        let (client, capture) = fake_setup_cli(dir.path(), &replies);
        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
        let left = std::rc::Rc::new(std::cell::Cell::new(0));
        let count = left.clone();
        let _leaves = cx
            .update(|_, cx| cx.subscribe(&pane, move |_, _: &Back, _| count.set(count.get() + 1)));
        join_by_code(&pane, cx);
        pane.update(cx, |view, cx| {
            first(view, cx);
            let (_, line) = view.words().unwrap();
            assert_eq!(line.as_ref(), "Cancelling\u{2026}");
            assert!(view.note.is_none());
        });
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
            assert_eq!(line.as_ref(), "Not cancelled yet. The app keeps trying.");
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        let copy = cx.debug_bounds("join-note-copy").expect("no Copy");
        cx.simulate_click(copy.center(), gpui::Modifiers::default());
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        let note = pane.read_with(cx, |view, _| view.note.as_ref().map(ToString::to_string));
        assert!(note.is_some() && copied == note, "{copied:?}");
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

/// Cancel is pressed while the join's own request runs, which then comes back
/// without an answer: the page goes on saying that it cancels, and not why the
/// join wasn't taken on.
#[gpui::test]
fn a_late_answer_to_the_join_hides_no_cancellation(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let replies = [not_yet("join_profile"), not_yet("cancel_join_profile")];
    let (client, capture) = fake_setup_cli(dir.path(), &replies);
    let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
    let shown = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = shown.clone();
    let _drawn = cx.update(|_, cx| {
        cx.observe(&pane, move |pane, cx| {
            let view = pane.read(cx);
            // Before Cancel the page asks for the code.
            if view.cancelling {
                let (_, line) = view.words().unwrap();
                seen.borrow_mut()
                    .push((line.to_string(), view.note.is_some()));
            }
        })
    });
    let cancel = |view: &mut Pane, cx: &mut Context<Pane>| {
        // Its version was read: the join is on its way.
        view.sent.set(true).unwrap();
        view.cancel(cx);
    };
    join_by_code_and(&pane, cancel, cx);
    let actions: Vec<_> = read_captured(&capture)
        .iter()
        .map(|sent| sent["action"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(actions, ["join_profile", "cancel_join_profile"]);
    let shown = shown.borrow();
    let (last, before) = shown.split_last().unwrap();
    // The press, and the join's late answer.
    assert!(before.len() > 1, "{shown:?}");
    assert!(
        before
            .iter()
            .all(|(line, note)| line == "Cancelling\u{2026}" && !note),
        "{shown:?}"
    );
    assert_eq!(last.0, "Not cancelled yet. The app keeps trying.");
    assert!(last.1);
}

/// `meanwhile` comes while the cancellation runs, which Core then doesn't answer:
/// the page says so at that answer, and asks again only after a pause.
fn an_unanswered_cancellation_is_said_at_once(
    meanwhile: impl FnOnce(&mut Pane, &mut Context<Pane>),
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let replies = [
        approval_required_reply(),
        not_yet("cancel_join_profile"),
        not_yet("cancel_join_profile"),
    ];
    let (client, capture) = fake_setup_cli(dir.path(), &replies);
    let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
    let left = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = left.clone();
    let _leaves =
        cx.update(|_, cx| cx.subscribe(&pane, move |_, _: &Back, _| count.set(count.get() + 1)));
    join_by_code(&pane, cx);
    // What the page shows at each change, and how many requests were sent by then.
    let shown = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (seen, sent) = (shown.clone(), capture.clone());
    let _drawn = cx.update(|_, cx| {
        cx.observe(&pane, move |pane, cx| {
            let view = pane.read(cx);
            let (_, line) = view.words().unwrap();
            let note = view.note.as_ref().map(|note| note.to_string());
            seen.borrow_mut()
                .push((read_captured(&sent).len(), line.to_string(), note));
        })
    });
    pane.update(cx, |view, cx| {
        view.cancel(cx);
        meanwhile(view, cx);
    });
    cx.run_until_parked();
    // The join and one cancellation were sent: this is that one's answer.
    let first = shown.borrow().iter().find(|(sent, ..)| *sent == 2).cloned();
    let note = format!("{SAID} Back leaves this page; the join is given up in the background.");
    let line = "Not cancelled yet. The app keeps trying.".to_owned();
    assert_eq!(first, Some((2, line, Some(note))));
    assert_eq!(read_captured(&capture).len(), 2, "asked again at once");

    cx.executor().advance_clock(ASK_AGAIN);
    cx.run_until_parked();
    let sent = read_captured(&capture);
    assert_eq!(sent.len(), 3);
    assert_eq!(sent[2]["action"], "cancel_join_profile");
    assert_eq!(left.get(), 0);
    pane.update(cx, Pane::back);
    cx.run_until_parked();
    assert_eq!(left.get(), 1, "Back left at once");
}

#[gpui::test]
fn back_during_a_cancellation_hides_no_missing_answer(cx: &mut gpui::TestAppContext) {
    an_unanswered_cancellation_is_said_at_once(Pane::back, cx);
}

#[gpui::test]
fn cancel_pressed_twice_hides_no_missing_answer(cx: &mut gpui::TestAppContext) {
    an_unanswered_cancellation_is_said_at_once(Pane::cancel, cx);
}

#[gpui::test]
fn a_change_during_a_cancellation_hides_no_missing_answer(cx: &mut gpui::TestAppContext) {
    let change = |view: &mut Pane, cx: &mut Context<Pane>| view.apply(Update::Changed(None), cx);
    an_unanswered_cancellation_is_said_at_once(change, cx);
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
        assert_eq!(line.as_ref(), "Not joined yet. The app keeps trying.");
    });
}
