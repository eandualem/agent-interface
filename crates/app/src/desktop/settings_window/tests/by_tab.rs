//! Settings by the keyboard alone, over the window it belongs to.

use super::*;
use crate::desktop::{settings_profiles::Origin, tests::BrowserHarness};
use gpui::{Entity, VisualTestContext};

struct Keys {
    settings: Entity<SettingsWindow>,
    cx: VisualTestContext,
    harness: BrowserHarness,
}

impl Keys {
    fn open(name: &'static str, page: Page, cx: &mut gpui::TestAppContext) -> Self {
        Settings::default().apply();
        let (harness, mut cx) = BrowserHarness::start(
            Some(name),
            true,
            agent_interface_roster::Snapshot::default(),
            cx,
        );
        let settings = harness
            .window
            .update(&mut cx, |browser, window, cx| {
                let origin = Origin::capture(cx);
                browser.open_settings(origin, window, cx);
                browser.settings.as_ref().unwrap().0.clone()
            })
            .unwrap();
        settings.update(&mut cx, |settings, cx| {
            settings.select_page(page, cx);
            cx.notify();
        });
        let mut this = Self {
            settings,
            cx,
            harness,
        };
        this.settle();
        this
    }

    fn settle(&mut self) {
        for _ in 0..3 {
            self.cx.run_until_parked();
            self.cx.refresh().unwrap();
        }
    }

    /// Press `key` and let it go: a focused button acts on that.
    fn press(&mut self, key: &str) {
        self.cx.simulate_keystrokes(key);
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        self.cx.simulate_event(gpui::KeyUpEvent { keystroke });
        self.settle();
    }

    /// The button that has the keys.
    fn on(&mut self) -> Option<String> {
        let settings = self.settings.clone();
        self.cx
            .update(|window, cx| settings.read(cx).button_with_keys(window))
    }

    /// Press `key` until the button `id` has the keys.
    fn to(&mut self, id: &str, key: &str) {
        for _ in 0..200 {
            if self.on().as_deref() == Some(id) {
                return;
            }
            self.press(key);
        }
        panic!("{key} never reached {id}");
    }

    /// Each button that `key` reaches, up to the first one again.
    fn walk(&mut self, key: &str) -> Vec<String> {
        let mut reached: Vec<String> = Vec::new();
        for _ in 0..200 {
            self.press(key);
            let on = self.on().expect("a button of Settings");
            if reached.first() == Some(&on) {
                return reached;
            }
            assert!(!reached.contains(&on), "{on} twice: {reached:?}");
            reached.push(on);
        }
        panic!("{key} never came round: {reached:?}");
    }
}

/// On each page that needs no Core, Tab goes through the list of pages, Close and
/// every control in the order they stand, and round again without leaving Settings.
/// Shift+Tab goes the same way back.
#[gpui::test]
fn tab_reaches_every_control_of_a_page_and_stays_in_settings(cx: &mut gpui::TestAppContext) {
    let mut keys = Keys::open("settings-by-tab", Page::General, cx);
    let around: Vec<String> = Page::ALL
        .iter()
        .map(|page| page.name().to_owned())
        .chain(["settings-close".to_owned()])
        .collect();
    let own = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
    let shortcuts: Vec<String> = [
        "Workspaces",
        "Tabs",
        "Panes",
        "Navigation",
        "Terminal",
        "Application",
    ]
    .into_iter()
    .flat_map(|section| {
        shortcuts::COMMANDS
            .iter()
            .filter(move |(_, _, _, group, _)| *group == section)
            .map(|(_, id, ..)| format!("shortcut-{id}"))
    })
    .chain(["restore-shortcuts".to_owned()])
    .collect();
    let status_row: Vec<String> = Group::ALL
        .into_iter()
        .flat_map(|group| {
            let chosen = settings::status_row();
            let views: Vec<_> = chosen
                .in_group(group)
                .map(|(kind, _)| format!("status-row-{}-on", kind.id()))
                .collect();
            views
        })
        .chain(own(&[
            "status-row-presence-on",
            "panel-agents-on",
            "panel-connections-on",
        ]))
        .collect();
    let themes = |keys: &Keys| {
        keys.settings.read_with(&keys.cx, |settings, _| {
            [false, true]
                .into_iter()
                .flat_map(|light| settings.themes.iter().filter(move |p| p.light == light))
                .map(|p| format!("theme-card-{}", p.entry.id))
                .collect::<Vec<_>>()
        })
    };
    let appearance: Vec<String> = own(&["theme-customize", "theme-import"])
        .into_iter()
        .chain(themes(&keys))
        .chain(own(&[
            "interface-smaller",
            "interface-larger",
            "smaller",
            "larger",
        ]))
        .chain(
            PaneHeaders::ALL
                .into_iter()
                .map(|(_, _, label)| format!("pane-headers-{label}")),
        )
        .collect();
    let general: Vec<String> = own(&["open-library"])
        .into_iter()
        .chain(
            crate::diagnostics::Level::ALL
                .into_iter()
                .map(|(_, _, label)| format!("logging-{label}")),
        )
        .chain(own(&["terms-of-service", "privacy-policy"]))
        .collect();
    for (page, controls) in [
        (Page::General, general),
        (Page::Appearance, appearance),
        (Page::StatusRow, status_row),
        (Page::Shortcuts, shortcuts),
        (Page::Agents, own(&["show-agents"])),
    ] {
        keys.settings
            .update_in(&mut keys.cx, |settings, window, cx| {
                settings.select_page(page, cx);
                window.focus(&settings.focus, cx);
                cx.notify();
            });
        keys.settle();
        let expected: Vec<String> = around.iter().cloned().chain(controls).collect();
        assert_eq!(keys.walk("tab"), expected, "{}", page.name());
        // On the first again.
        let mut back = keys.walk("shift-tab");
        back.reverse();
        assert_eq!(back, expected, "{} back", page.name());
    }
    keys.harness.close(&mut keys.cx);
}

/// A page chosen with the keys shows, and what Tab lands on comes into sight on a
/// long page in a low window.
#[gpui::test]
fn a_page_is_chosen_by_keys_and_follows_them_down(cx: &mut gpui::TestAppContext) {
    let mut keys = Keys::open("settings-tab-scrolls", Page::General, cx);
    keys.cx.simulate_resize(gpui::size(px(900.), px(420.)));
    keys.to("Shortcuts", "tab");
    keys.press("enter");
    let at = |keys: &Keys| {
        keys.settings.read_with(&keys.cx, |settings, _| {
            (settings.page.name(), settings.scroll.offset().y)
        })
    };
    assert_eq!(at(&keys), ("Shortcuts", px(0.)));
    assert_eq!(keys.on().as_deref(), Some("Shortcuts"), "it keeps the keys");
    keys.to("restore-shortcuts", "shift-tab");
    let (_, low) = at(&keys);
    assert!(low < px(-400.), "the last button is in sight: {low}");
    keys.to("shortcut-new-tab", "tab");
    assert!(at(&keys).1 > low, "the page came up again");
    keys.harness.close(&mut keys.cx);
}

/// In a window as narrow as one at 200% can be made, nothing that Tab reaches on
/// General is cut off at the side.
#[gpui::test]
fn a_narrow_window_cuts_off_no_control(cx: &mut gpui::TestAppContext) {
    let mut keys = Keys::open("settings-tab-narrow", Page::General, cx);
    keys.cx.simulate_resize(gpui::size(px(320.), px(420.)));
    keys.settle();
    for id in ["terms-of-service", "privacy-policy"] {
        keys.to(id, "tab");
        let page = keys.cx.debug_bounds("settings-page-body").unwrap();
        let link = keys.cx.debug_bounds(id).unwrap();
        assert!(
            link.left() >= page.left() && link.right() <= page.right(),
            "{id} at {link:?} in {page:?}"
        );
        assert!(
            page.contains(&link.center()),
            "{id} at {link:?} in {page:?}"
        );
    }
    keys.harness.close(&mut keys.cx);
}

/// What has the keys stays in sight as the page is laid out anew around it, as a
/// larger interface does to a window: it has less room, and fewer themes in a row.
#[gpui::test]
fn what_has_the_keys_stays_in_sight_in_a_smaller_window(cx: &mut gpui::TestAppContext) {
    let mut keys = Keys::open("settings-tab-smaller", Page::Appearance, cx);
    keys.cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    keys.to("interface-larger", "tab");
    for (width, height) in [(1000., 700.), (760., 520.), (480., 400.), (360., 340.)] {
        keys.cx.simulate_resize(gpui::size(px(width), px(height)));
        keys.settle();
        assert_eq!(keys.on().as_deref(), Some("interface-larger"));
        let page = keys.cx.debug_bounds("settings-page-body").unwrap();
        let button = keys.cx.debug_bounds("interface-larger").unwrap();
        assert!(
            page.contains(&button.center()),
            "{button:?} in {page:?} at {width} by {height}"
        );
    }
    keys.harness.close(&mut keys.cx);
}

/// Space and Enter press what has the keys, which stay there. A key held on
/// presses it once.
#[gpui::test]
fn a_switch_and_a_choice_answer_the_keys(cx: &mut gpui::TestAppContext) {
    let mut keys = Keys::open("settings-tab-presses", Page::StatusRow, cx);
    keys.to("status-row-presence-on", "tab");
    assert!(settings::status_row().presence);
    keys.press("space");
    assert!(!settings::status_row().presence);
    assert_eq!(keys.on().as_deref(), Some("status-row-presence-on"));
    crate::desktop::held::repeat_enter(&mut keys.cx);
    keys.settle();
    assert!(!settings::status_row().presence, "held on, it does nothing");
    keys.press("enter");
    assert!(settings::status_row().presence);
    keys.harness.close(&mut keys.cx);
}

/// A shortcut is changed without the mouse, and Tab goes on from it.
#[gpui::test]
fn a_shortcut_is_recorded_by_keys(cx: &mut gpui::TestAppContext) {
    let mut keys = Keys::open("settings-tab-records", Page::Shortcuts, cx);
    keys.to("shortcut-new-tab", "tab");
    keys.press("enter");
    let recording = |keys: &Keys| {
        keys.settings
            .read_with(&keys.cx, |settings, _| settings.recording)
    };
    assert!(recording(&keys) == Some(shortcuts::Command::NewTab));
    keys.press("ctrl-alt-shift-9");
    assert!(recording(&keys).is_none());
    let chord = shortcuts::current()
        .chord(shortcuts::Command::NewTab)
        .cloned();
    assert_eq!(chord, shortcuts::Chord::parse("ctrl-alt-shift-9"));
    assert_eq!(keys.on().as_deref(), Some("shortcut-new-tab"));
    keys.press("shift-tab");
    assert_eq!(keys.on().as_deref(), Some("reset-new-tab"));
    keys.harness.close(&mut keys.cx);
}

/// Tab stays in Import's menu while it is open, and Esc gives the keys back to
/// Import.
#[gpui::test]
fn tab_goes_through_an_open_menu_alone(cx: &mut gpui::TestAppContext) {
    let mut keys = Keys::open("settings-tab-menu", Page::Appearance, cx);
    keys.settings.update(&mut keys.cx, |settings, _| {
        settings.vscode = Some(themes::vscode::Chosen {
            name: "Quiet".into(),
            path: "/quiet.json".into(),
            light: Some(true),
        })
    });
    keys.to("theme-import", "tab");
    keys.press("enter");
    let menu = ["theme-import-current", "theme-import-file"];
    assert_eq!(keys.walk("tab"), menu);
    keys.press("escape");
    let open = |keys: &Keys| {
        keys.settings
            .read_with(&keys.cx, |settings, _| settings.import_open)
    };
    assert!(!open(&keys));
    assert_eq!(keys.on().as_deref(), Some("theme-import"));
    keys.harness.close(&mut keys.cx);
}

/// The theme's text takes Tab as its indent; Shift+Tab leaves it for the buttons.
#[gpui::test]
fn shift_tab_leaves_the_theme_text(cx: &mut gpui::TestAppContext) {
    let mut keys = Keys::open("settings-tab-theme", Page::Appearance, cx);
    keys.to("theme-customize", "tab");
    keys.press("enter");
    let text = |keys: &Keys| {
        keys.settings.read_with(&keys.cx, |settings, cx| {
            let editing = settings.editing.as_ref().expect("the theme's text");
            editing.editor.read(cx).value().to_owned()
        })
    };
    let before = text(&keys);
    keys.press("tab");
    assert_eq!(text(&keys).len(), before.len() + 2);
    assert_eq!(keys.on(), None, "the text keeps the keys");
    keys.press("shift-tab");
    assert_eq!(keys.on().as_deref(), Some("theme-save"));
    let written = text(&keys);
    keys.press("tab");
    assert_eq!(keys.on(), None, "and gets them again");
    let held = gpui::KeyDownEvent {
        keystroke: gpui::Keystroke::parse("tab").unwrap(),
        is_held: true,
        prefer_character_input: false,
    };
    keys.cx.simulate_event(held.clone());
    keys.settle();
    assert_eq!(
        text(&keys),
        written,
        "the press that came here writes nothing"
    );
    keys.press("tab");
    keys.cx.simulate_event(held);
    keys.settle();
    assert_eq!(text(&keys).len(), written.len() + 4, "one of its own does");
    keys.harness.close(&mut keys.cx);
}
