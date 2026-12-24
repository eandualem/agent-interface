//! A decision's picture over the whole window, opened from the quick view
//! over the panes: what closes it, and where the keys go then.

use std::io::Cursor;

use gpui::TestAppContext;

use super::{close_browser, open_bound_browser, press, route_default_core, wait_until};
use crate::desktop::{
    quick::Quick,
    tests::{FakeCore, FakeReply},
};

const DECISIONS: &str =
    include_str!("../../../../roster/src/views/fixtures/decisions-pictures.json");
const DECISION: &str = "019b0d4e000004077a108b203c40d5e6";
const PICTURE: &str = "waiting-image-019b0d4e000004077a108b203c40d5e6-0";
const BYTES: &str = "/api/documents/412/media/019b4a10c2f07d138e5a6b7c8d9e2c01";

#[gpui::test]
fn escape_from_a_large_picture_leaves_the_quick_view_open_and_the_note_its_keys(
    cx: &mut TestAppContext,
) {
    let core = FakeCore::start("dec-pictures");
    route_default_core(&core);
    core.route("GET", "/api/decisions", FakeReply::raw(200, DECISIONS));
    let mut png = Vec::new();
    image::DynamicImage::new_rgb8(320, 180)
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    core.route("GET", BYTES, FakeReply::bytes(png));

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Decisions, window, cx);
        })
        .unwrap();
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .quick
            .shown()
            .is_some_and(|pane| pane.read(cx).waiting_decision_ids().is_some())
    });
    let pane = window
        .read_with(&vcx, |browser, _| browser.quick.shown().unwrap())
        .unwrap();
    vcx.refresh().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let picture = loop {
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        if let Some(picture) = vcx.debug_bounds(PICTURE) {
            break picture;
        }
        assert!(std::time::Instant::now() < deadline, "no picture came");
        std::thread::sleep(std::time::Duration::from_millis(10));
    };

    let note = pane.read_with(&vcx, |pane, cx| pane.decision_note_focus(DECISION, cx));
    vcx.update(|window, cx| window.focus(&note, cx));
    vcx.refresh().unwrap();
    press(&mut vcx, picture.center(), 1);
    assert!(pane.read_with(&vcx, |pane, cx| pane.covers_window(cx)));
    assert!(!vcx.update(|window, _| note.is_focused(window)));

    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    assert!(!pane.read_with(&vcx, |pane, cx| pane.covers_window(cx)));
    assert!(vcx.update(|window, _| note.is_focused(window)));
    let open = window
        .read_with(&vcx, |browser, _| browser.quick.open())
        .unwrap();
    assert_eq!(open, Some(Quick::Decisions));

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}
