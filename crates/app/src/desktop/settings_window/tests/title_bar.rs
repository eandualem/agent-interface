//! Settings and Jump under a title bar the app draws itself, as it does on
//! Linux: all else in the window starts under it.

use super::*;
use crate::desktop::{
    scenarios::{close_browser, jump_chord, open_bound_browser, route_default_core, wait_until},
    settings_profiles::Origin,
    tests::FakeCore,
    window_controls::OwnCaption,
};

#[gpui::test]
fn settings_ends_in_the_window_and_jump_opens_under_the_workspace(cx: &mut gpui::TestAppContext) {
    cx.set_global(OwnCaption);
    let core = FakeCore::start("settings-title-bar");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let vcx = &mut vcx;
    wait_until(vcx, window, |browser, _| !browser.new_panes.is_empty());
    let resize = |width: f32, height: f32, vcx: &mut gpui::VisualTestContext| {
        vcx.simulate_resize(gpui::size(px(width), px(height)));
        vcx.refresh().unwrap();
        vcx.run_until_parked();
    };
    let t = tokens();
    let (width, height) = (t.size.window_width, t.size.window_height);
    let (least_width, least_height) = (t.size.window_min_width, t.size.window_min_height);

    resize(width, height, vcx);
    vcx.simulate_keystrokes(&jump_chord());
    vcx.refresh().unwrap();
    let bar = vcx.debug_bounds("window-caption").map(|bar| bar.bottom());
    let jump = vcx.debug_bounds("popover").map(|jump| jump.top());
    let (block, settings) = window
        .update(vcx, |browser, window, cx| {
            let block = browser.workspace_block_bounds.get();
            let origin = Origin::capture(cx);
            browser.open_settings(origin, window, cx);
            let (settings, _) = browser.settings.as_ref().unwrap();
            let settings = settings.clone();
            // Its list is taller than the room Settings has.
            settings.update(cx, |settings, cx| settings.select_page(Page::Shortcuts, cx));
            (block.map(|block| block.bottom()), settings)
        })
        .unwrap();
    let ends = |vcx: &mut gpui::VisualTestContext| {
        let drawn = settings.read_with(vcx, |settings, _| settings.drawn());
        drawn.map(|drawn| drawn.bottom())
    };
    resize(width, height, vcx);
    let tall = ends(vcx);
    resize(least_width, least_height, vcx);
    let least = ends(vcx);

    // It keeps the room under it that it has without the title bar. What is
    // drawn is rounded to half a point.
    let keeps = |end: Option<gpui::Pixels>, height: f32, room: f32| {
        end.is_some_and(|end| end <= px(height - room + 0.5))
    };
    assert!(
        bar.is_some()
            && jump.zip(block).is_some_and(|(jump, block)| jump >= block)
            && keeps(tall, height, t.space.s24)
            && keeps(least, least_height, t.space.s8),
        "the title bar ends at {bar:?}, the workspace at {block:?}, Jump starts at {jump:?}; \
         Settings ends at {tall:?} of {height} and at {least:?} of {least_height}"
    );
    drop(settings);
    close_browser(window, vcx);
}
