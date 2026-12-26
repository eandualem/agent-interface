//! What the status row says of itself.

use std::time::Duration;

use gpui::{Modifiers, TestAppContext, point, px, size};

use crate::desktop::tests::BrowserHarness;

#[cfg(debug_assertions)]
#[gpui::test]
fn attach_hints_leave_the_status_groups_whole(cx: &mut TestAppContext) {
    let (harness, mut vcx) =
        BrowserHarness::start(Some("attach-row"), true, Default::default(), cx);
    let pane = harness.reload_model().pane().unwrap().id.clone();
    harness
        .window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_attach(&pane, window, cx);
        })
        .unwrap();
    for width in [1200., 1024., 900., 640., 1600.] {
        vcx.simulate_resize(size(px(width), px(800.)));
        // Folding takes the width of the last frame.
        vcx.run_until_parked();
        vcx.update(|window, cx| window.simulate_next_frame(cx));
        vcx.refresh().unwrap();
        let keys = vcx.debug_bounds("row-keys").expect("attach hints");
        let edit = vcx.debug_bounds("row-edit").expect("edit control");
        if width == 1200. {
            let first = vcx.debug_bounds("row-key-move").expect("move hint");
            assert!(first.size.width > px(0.) && first.top() == keys.top());
            assert!(first.left() >= keys.left() && first.right() <= keys.right());
            assert!(
                vcx.debug_bounds("quick-plans").is_some()
                    || vcx.debug_bounds("row-group-fleet").is_some(),
                "Fleet is missing"
            );
        }
        for item in [
            "quick-plans",
            "quick-usage",
            "row-group-fleet",
            "quick-access",
            "quick-policies",
            "row-group-setup",
        ] {
            if let Some(button) = vcx.debug_bounds(item) {
                assert!(
                    keys.right() <= button.left() && button.right() <= edit.left(),
                    "{item} at {width}: {button:?} outside {keys:?} to {edit:?}"
                );
            }
        }
    }
    assert!(
        vcx.debug_bounds("quick-policies").is_some(),
        "Setup unfolds again"
    );
    harness.close(&mut vcx);
}

/// A message that the row cuts says itself whole under the pointer. One that is
/// there whole says nothing more, for want of words or for all the room it has.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_message_that_the_row_cuts_has_itself_as_its_tip(cx: &mut TestAppContext) {
    const SHORT: &str = "Not started.";
    const LONG: &str = "Not started: the tmux server that runs on this computer is of another \
                        version than its tmux program, so the two cannot talk to each other. Close \
                        all agents, then open them again.";
    let snapshot = agent_interface_roster::Snapshot::default();
    let (harness, mut vcx) = BrowserHarness::start(Some("row-message"), true, snapshot, cx);
    let mut tip = |message: &'static str, width: f32| {
        vcx.simulate_resize(size(px(width), px(800.0)));
        let window = harness.window;
        window
            .update(&mut vcx, |browser, _, cx| {
                browser.save_notice = Some(message.into());
                cx.notify();
            })
            .unwrap();
        // Once drawn, it is known whether it is cut, and the row is drawn again.
        for _ in 0..3 {
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            vcx.update(|window, cx| {
                window.simulate_next_frame(cx);
            });
        }
        let words = vcx.debug_bounds("row-message").expect("the message");
        vcx.simulate_mouse_move(words.center(), None, Modifiers::none());
        vcx.executor().advance_clock(Duration::from_millis(500));
        vcx.run_until_parked();
        let shown = vcx.debug_bounds(message).is_some();
        vcx.simulate_mouse_move(point(px(5.0), px(5.0)), None, Modifiers::none());
        vcx.run_until_parked();
        assert!(vcx.debug_bounds(message).is_none(), "the pointer is away");
        shown
    };
    assert!(tip(LONG, 1200.0));
    assert!(!tip(SHORT, 1200.0), "a short one");
    assert!(tip(LONG, 1200.0), "the long one again");
    assert!(!tip(LONG, 3600.0), "a wide window");
    harness.close(&mut vcx);
}
