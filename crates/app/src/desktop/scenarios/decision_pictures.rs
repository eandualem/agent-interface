//! A decision's picture over the whole window, opened from the quick view
//! over the panes: what closes it, and where the keys go then.

use std::io::Cursor;

use gpui::{Entity, FocusHandle, TestAppContext, VisualTestContext, WindowHandle};
use serde_json::Value;

use super::{close_browser, open_bound_browser, press, route_default_core, wait_until};
use crate::desktop::{
    Browser,
    quick::Quick,
    tests::{FakeCore, FakeReply},
    views::ViewPane,
};

const DECISIONS: &str =
    include_str!("../../../../roster/src/views/fixtures/decisions-pictures.json");
const DECISION: &str = "019b0d4e000004077a108b203c40d5e6";
const PICTURE: &str = "waiting-image-019b0d4e000004077a108b203c40d5e6-0";
const BYTES: &str = "/api/documents/412/media/019b4a10c2f07d138e5a6b7c8d9e2c01";

struct Large {
    core: FakeCore,
    dir: tempfile::TempDir,
    window: WindowHandle<Browser>,
    vcx: VisualTestContext,
    pane: Entity<ViewPane>,
    note: FocusHandle,
}

impl Large {
    /// The decision's picture pressed while its note has the keys.
    fn open(label: &str, cx: &mut TestAppContext) -> Self {
        let core = FakeCore::start(label);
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
                // As the app's own window does: the keys of what goes away
                // are given to the panes.
                cx.on_focus_lost(window, |browser, window, cx| {
                    if let Some(focus) = browser.navigation.clone() {
                        window.focus(&focus, cx);
                    }
                })
                .detach();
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
        Self {
            core,
            dir,
            window,
            vcx,
            pane,
            note,
        }
    }

    /// The large view is closed, the note has the keys, and the quick view
    /// is still there.
    fn closed(mut self) {
        let covers = self
            .pane
            .read_with(&self.vcx, |pane, cx| pane.covers_window(cx));
        assert!(!covers);
        assert!(self.vcx.update(|window, _| self.note.is_focused(window)));
        let open = self
            .window
            .read_with(&self.vcx, |browser, _| browser.quick.open())
            .unwrap();
        assert_eq!(open, Some(Quick::Decisions));
        close_browser(self.window, &mut self.vcx);
        drop(self.core);
        drop(self.dir);
    }
}

#[gpui::test]
fn escape_from_a_large_picture_leaves_the_quick_view_open_and_the_note_its_keys(
    cx: &mut TestAppContext,
) {
    let mut large = Large::open("dec-pictures", cx);
    large.vcx.simulate_keystrokes("escape");
    large.vcx.run_until_parked();
    large.vcx.refresh().unwrap();
    large.closed();
}

#[gpui::test]
fn a_large_picture_that_goes_gives_the_note_its_keys_back(cx: &mut TestAppContext) {
    let mut large = Large::open("dec-picture-goes", cx);
    let mut without: Value = serde_json::from_str(DECISIONS).unwrap();
    let details = without["items"][0]["details"].as_array_mut().unwrap();
    details.retain(|block| block["kind"] != "image");
    large
        .core
        .route("GET", "/api/decisions", FakeReply::ok(without));
    let pane = large.pane.clone();
    wait_until(&mut large.vcx, large.window, |_, cx| {
        !pane.read(cx).covers_window(cx)
    });
    large
        .vcx
        .update(|window, cx| window.simulate_next_frame(cx));
    large.vcx.refresh().unwrap();
    large.closed();
}
