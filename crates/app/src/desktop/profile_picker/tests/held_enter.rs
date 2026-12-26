use super::fake_cli;
use crate::desktop::{held, tests::BrowserHarness};
use agent_interface_roster::Snapshot;
use gpui::TestAppContext;

#[gpui::test]
fn enter_on_new_workspace_leaves_the_profile_choice_open(cx: &mut TestAppContext) {
    from_jump(cx, held::repeat_enter);
}

#[cfg(target_os = "linux")]
#[gpui::test]
fn enter_on_new_workspace_leaves_the_profile_choice_open_on_x11(cx: &mut TestAppContext) {
    from_jump(cx, held::repeat_enter_x11);
}

fn from_jump(cx: &mut TestAppContext, repeat: fn(&mut gpui::VisualTestContext)) {
    let dir = tempfile::tempdir().unwrap();
    let list = serde_json::json!({"profiles": []});
    let client = fake_cli(dir.path(), Some(&list), None);
    let (browser, mut vcx) = BrowserHarness::start(None, true, Snapshot::default(), cx);
    browser
        .window
        .update(&mut vcx, |browser, window, cx| {
            browser.profile_client = Some(Ok(client));
            browser.open_jump(Default::default(), window, cx);
        })
        .unwrap();
    vcx.refresh().unwrap();
    vcx.simulate_input("New workspace");
    vcx.refresh().unwrap();
    vcx.simulate_keystrokes("enter");
    browser.wait_until(&mut vcx, |browser| browser.profile_picker.is_some());
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    let picker = browser
        .window
        .read_with(&vcx, |browser, _| {
            browser.profile_picker.as_ref().unwrap().0.clone()
        })
        .unwrap();
    picker.read_with(&vcx, |picker, _| {
        assert!(!picker.catalog.loading && picker.catalog.error.is_none());
        assert!(picker.on_new);
    });
    repeat(&mut vcx);
    vcx.run_until_parked();
    picker.read_with(&vcx, |picker, _| assert!(!picker.closed));
    vcx.simulate_keystrokes("enter");
    picker.read_with(&vcx, |picker, _| assert!(picker.closed));
    browser.close(&mut vcx);
}
