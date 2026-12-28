use crate::desktop::{held, tests::BrowserHarness};
use agent_interface_roster::Snapshot;
use gpui::TestAppContext;

#[gpui::test]
fn enter_on_new_tab_leaves_the_finder_open(cx: &mut TestAppContext) {
    from_jump(cx, held::repeat_enter);
}

#[cfg(target_os = "linux")]
#[gpui::test]
fn enter_on_new_tab_leaves_the_finder_open_on_x11(cx: &mut TestAppContext) {
    from_jump(cx, held::repeat_enter_x11);
}

fn from_jump(cx: &mut TestAppContext, repeat: fn(&mut gpui::VisualTestContext)) {
    let (browser, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);
    browser
        .window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_jump(Default::default(), window, cx);
        })
        .unwrap();
    vcx.refresh().unwrap();
    vcx.simulate_input("New tab");
    vcx.refresh().unwrap();
    vcx.simulate_keystrokes("enter");
    browser.wait_until(&mut vcx, |browser| {
        browser
            .draft
            .as_ref()
            .is_some_and(|draft| browser.new_panes.contains_key(&draft.leaf.id))
    });

    // Navigation has the keys at first. The finder also listens in its field.
    for field in [false, true] {
        browser
            .window
            .update(&mut vcx, |browser, window, cx| {
                let id = &browser.draft.as_ref().unwrap().leaf.id;
                let finder = &browser.new_panes[id].0;
                if field {
                    finder.update(cx, |finder, cx| finder.focus_search_for_test(window, cx));
                }
                assert_eq!(finder.read(cx).has_keys(window, cx), field);
            })
            .unwrap();
        vcx.refresh().unwrap();
        repeat(&mut vcx);
        browser.wait_for_save(&mut vcx);
        assert_eq!(browser.reload_model().workspace().unwrap().tabs.len(), 1);
        assert!(
            browser
                .window
                .read_with(&vcx, |browser, _| browser.draft.is_some())
                .unwrap()
        );
    }
    vcx.simulate_keystrokes("enter");
    browser.wait_until(&mut vcx, |browser| {
        browser.draft.is_none() && !browser.saving
    });
    assert_eq!(browser.reload_model().workspace().unwrap().tabs.len(), 2);
    browser.close(&mut vcx);
}
