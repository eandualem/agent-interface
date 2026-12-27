use super::*;
use crate::desktop::tests::FakeCore;

/// A home that moves took nothing of this answer. Whether an earlier try whose
/// reply was lost was taken, it does not say.
#[gpui::test]
fn a_moving_home_ends_an_answer_only_when_no_try_before_it_was_lost(cx: &mut gpui::TestAppContext) {
    let server = FakeCore::start("join-moving");
    let requests = cx.update(|cx| Requests::shared(&server.connection(), cx));
    let after = |lost: bool, cx: &mut gpui::TestAppContext| {
        requests.update(cx, |requests, cx| {
            requests.waiting = vec![Request {
                id: "r1".into(),
                machine_id: "m1".into(),
                machine_name: "desktop".into(),
                fingerprint: "SHA256:example".into(),
                initiated_by: None,
                can_approve: true,
                expires_at: "2026-11-11T12:15:00Z".into(),
            }];
            requests.answering.insert(
                "r1".into(),
                Answering {
                    approve: true,
                    key: "key-1".into(),
                    machine: "desktop".into(),
                    sending: true,
                    lost,
                    replays: 0,
                },
            );
            let moving = Error::HomeMoving { retry_after: 30 };
            requests.sent("r1".into(), Err(moving.into()), cx);
            assert_eq!(
                requests.notes.get("r1").map(String::as_str),
                moving.home_refusal()
            );
            requests.answering.remove("r1").map(|a| (a.key, a.sending))
        })
    };
    assert_eq!(after(false, cx), None);
    assert_eq!(after(true, cx), Some(("key-1".into(), false)));
}
