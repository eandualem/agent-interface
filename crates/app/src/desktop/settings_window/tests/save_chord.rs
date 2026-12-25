//! The chord that saves the theme text, heard wherever Settings names it.

use gpui::EntityInputHandler as _;

use super::*;
use crate::desktop::{scenarios::press, settings_profiles::Origin, tests::BrowserHarness};

/// Settings names the chord as long as it shows the theme text, also once a
/// press elsewhere in it took the keys from that text. Another page of it does
/// not name the chord, and an input method that is composing keeps the key, but
/// only while the text has the keys.
#[gpui::test]
fn settings_hears_the_save_chord_where_it_names_it(cx: &mut gpui::TestAppContext) {
    Settings::default().apply();
    let (harness, mut vcx) = BrowserHarness::start(
        Some("settings-save-chord"),
        true,
        agent_interface_roster::Snapshot::default(),
        cx,
    );
    let settings = harness
        .window
        .update(&mut vcx, |browser, window, cx| {
            let origin = Origin::capture(cx);
            browser.open_settings(origin, window, cx);
            browser.settings.as_ref().unwrap().0.clone()
        })
        .unwrap();
    let (editor, text, file) = settings.update_in(&mut vcx, |settings, window, cx| {
        settings.select_page(Page::Appearance, cx);
        settings.customize_theme(window, cx);
        let editing = settings.editing.as_ref().unwrap();
        let file = themes::file(&editing.id).expect("a theme file");
        (editing.editor.clone(), editing.saved.clone(), file)
    });
    let chord = if cfg!(target_os = "macos") {
        "cmd-s"
    } else {
        "ctrl-s"
    };
    let press_on = |place: &'static str, vcx: &mut gpui::VisualTestContext| {
        let at = vcx.debug_bounds(place).expect(place).center();
        press(vcx, at, 1);
    };
    let saved = |vcx: &gpui::VisualTestContext| {
        settings.read_with(vcx, |settings, _| {
            let editing = settings.editing.as_ref().unwrap();
            assert_eq!(std::fs::read_to_string(&file).unwrap(), editing.saved);
            (editing.saved.clone(), editing.discarding)
        })
    };

    let bindings = shortcuts::current();
    let mut failed = Vec::new();
    for way in [
        "its x",
        "its x on another page",
        "Back",
        "another page and back",
        "its x while a shortcut is recorded",
    ] {
        // A new edit, made in the text.
        let edited = format!("// {way}\n{text}");
        editor.update_in(&mut vcx, |editor, window, cx| {
            window.focus(&editor.focus, cx);
            editor.set_value(&edited, cx);
        });
        vcx.run_until_parked();
        vcx.refresh().unwrap();

        match way {
            "its x" => {}
            "Back" => press_on("theme-back", &mut vcx),
            "its x while a shortcut is recorded" => {
                press_on("settings-page-Shortcuts", &mut vcx);
                settings.update(&mut vcx, |settings, _| {
                    settings.recording = Some(shortcuts::Command::NewTab)
                });
            }
            _ => {
                press_on("settings-page-General", &mut vcx);
                vcx.simulate_keystrokes(chord);
                assert_ne!(saved(&vcx).0, edited, "heard on another page");
            }
        }
        if way.starts_with("its x") {
            press_on("settings-close", &mut vcx);
        } else if way == "another page and back" {
            press_on("settings-page-Appearance", &mut vcx);
        }
        let text_has_keys = settings.update_in(&mut vcx, |settings, window, cx| {
            assert!(settings.fills(), "{way}: the theme text is not shown");
            editor.read(cx).focus.is_focused(window)
        });
        assert!(!text_has_keys, "{way}: the theme text kept the keys");

        vcx.simulate_keystrokes(chord);
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        let heard = saved(&vcx) == (edited, false);
        let kept = shortcuts::current() == bindings;
        if !heard || !kept {
            failed.push(format!("{way}: heard {heard}, shortcuts kept {kept}"));
        }
    }
    assert!(
        failed.is_empty(),
        "Settings named the chord and did not take it to save: {failed:#?}"
    );

    let before = saved(&vcx);
    editor.update_in(&mut vcx, |editor, window, cx| {
        window.focus(&editor.focus, cx);
        // In the comment, so the text stays a theme that could be saved.
        editor.replace_and_mark_text_in_range(Some(2..2), "한", None, window, cx);
    });
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    vcx.simulate_keystrokes(chord);
    assert_eq!(saved(&vcx), before, "saved while composing");

    // On X11 the second of two dead keys that do not combine stays marked, and a
    // press elsewhere does not end that.
    press_on("settings-close", &mut vcx);
    let edited = editor.update_in(&mut vcx, |editor, window, cx| {
        assert!(!editor.focus.is_focused(window), "the text kept the keys");
        let marked = editor.marked_text_range(window, cx);
        assert!(marked.is_some(), "the press took the mark away");
        editor.value().to_owned()
    });
    assert!(edited.starts_with("//한"), "the marked letter is not there");
    vcx.simulate_keystrokes(chord);
    vcx.run_until_parked();
    vcx.refresh().unwrap();
    assert_eq!(
        saved(&vcx),
        (edited, false),
        "a mark left in a text without the keys kept the chord from Settings"
    );
    harness.close(&mut vcx);
}
