//! Add agent where a person has it: in Settings over the app's window, whose own page
//! is what scrolls. And by the keyboard alone, with the rest of a profile's page.

use super::{
    add_agent::{Service, lacks, ready},
    *,
};
use crate::desktop::{
    Browser,
    profile_management::{Management, setup::tests::until_page_answered},
    scenarios::{close_browser, open_browser},
    settings_profiles::Origin,
    settings_window::SettingsWindow,
    tests::{FakeReply, click_unanswered},
};
use crate::profiles::journal;
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, WindowHandle};

const NAME: &str = "setup-name";
const START: &str = "setup-choice-submit";
const TRY_AGAIN: &str = "setup-try-again";
const LOW: (f32, f32) = (640., 420.);
const USUAL: (f32, f32) = (1200., 800.);

struct InSettings {
    window: WindowHandle<Browser>,
    cx: VisualTestContext,
    settings: Entity<SettingsWindow>,
    page: Entity<Management>,
    service: Service,
    _library: tempfile::TempDir,
}

impl InSettings {
    /// The profile's page with Add agent's form filled in, on a computer that Core says
    /// `check` of. Every start is refused.
    fn open(check: Value, size: (f32, f32), cx: &mut TestAppContext) -> Self {
        let mut this = Self::page(check, size, 0, cx);
        this.page.update_in(&mut this.cx, |page, window, cx| {
            let ticket = page.ticket.0.clone();
            page.choices(&ticket, window, cx);
        });
        this.settle();
        let project = this.service.root.join("project");
        std::fs::create_dir(&project).unwrap();
        this.form().update(&mut this.cx, |form, cx| {
            form.project = Some(project);
            form.name
                .update(cx, |name, cx| name.set_value("worker", cx));
            cx.notify();
        });
        this.settle();
        this
    }

    /// The profile's page alone, with `setups` saved before that can't be read now.
    fn page(check: Value, size: (f32, f32), setups: usize, cx: &mut TestAppContext) -> Self {
        let service = Service::new(Some(check), false);
        let secrets = FakeReply::ok(json!({"secrets": []}));
        service.server.route("GET", "/api/secrets", secrets);
        let library = tempfile::tempdir().unwrap();
        // The setup journal refuses a folder that is reached through a link, as the
        // temporary one is on macOS.
        let folder = library.path().canonicalize().unwrap();
        let client = service.client.clone();
        if setups > 0 {
            let journal = journal::Journal::open(&folder.join("profile-setup")).unwrap();
            for index in 0..setups {
                let key = format!("{index:032x}");
                let saved = journal.insert_checked::<journal::Error>(&key, b"{}", |_| Ok(()));
                saved.unwrap();
            }
        }
        let source = Err("no standalone tmux source".into());
        let (window, mut cx) = open_browser(Some(folder), source, Some(client.clone()), cx);
        cx.simulate_resize(gpui::size(px(size.0), px(size.1)));
        // Outside any update, or the window's own library can't be read.
        let origin = TestAppContext::update(&cx, |cx| Origin::capture(cx));
        let settings = window
            .update(&mut cx, |browser, window, cx| {
                browser.open_settings(origin, window, cx);
                browser.settings.as_ref().unwrap().0.clone()
            })
            .unwrap();
        let profiles = settings.update(&mut cx, |settings, cx| {
            settings.open_profiles_with_client(client, cx)
        });
        let id = service.server.profile_id().to_owned();
        let page = profiles.update_in(&mut cx, |page, window, cx| {
            page.open_profile_for_test(id, window, cx)
        });
        let mut this = Self {
            window,
            cx,
            settings,
            page,
            service,
            _library: library,
        };
        this.settle();
        this
    }

    /// Press `key` and let it go: a focused button acts on that.
    fn press(&mut self, key: &str) {
        self.cx.simulate_keystrokes(key);
        let keystroke = gpui::Keystroke::parse(key).unwrap();
        self.cx.simulate_event(gpui::KeyUpEvent { keystroke });
        self.settle();
    }

    /// The button that has the keys, or "a field".
    fn on(&mut self) -> String {
        let settings = self.settings.clone();
        let button = self
            .cx
            .update(|window, cx| settings.read(cx).button_with_keys(window));
        button.unwrap_or_else(|| "a field".into())
    }

    /// Tab until the button `id` has the keys.
    fn to(&mut self, id: &str) {
        let mut met = Vec::new();
        while self.on() != id {
            assert!(met.len() < 200, "Tab never reached {id}: {met:?}");
            self.press("tab");
            met.push(self.on());
        }
    }

    /// All that Tab reaches, from the first page of Settings round to it again.
    /// Each button is met once, and `look` is called on it.
    fn around(&mut self, mut look: impl FnMut(&mut Self, &str)) -> Vec<String> {
        self.to("General");
        let mut met = vec!["General".to_owned()];
        loop {
            self.press("tab");
            let on = self.on();
            if on == "General" {
                return met;
            }
            assert!(on == "a field" || !met.contains(&on), "{on} twice: {met:?}");
            assert!(met.len() < 200, "Tab never came round: {met:?}");
            look(self, &on);
            met.push(on);
        }
    }

    fn settle(&mut self) {
        until_page_answered(&mut self.cx, &self.page);
        for _ in 0..3 {
            self.cx.run_until_parked();
            self.cx.update(|window, _| window.refresh());
        }
        self.cx.run_until_parked();
    }

    fn form(&self) -> Entity<Form> {
        let form = self.page.read_with(&self.cx, |page, _| {
            page.choices.as_ref().map(|(form, _)| form.clone())
        });
        form.expect("the form is open")
    }

    fn place(&mut self, selector: &'static str) -> Bounds<Pixels> {
        self.cx.debug_bounds(selector).expect(selector)
    }

    /// Whether `selector` lies in the part of Settings' page that shows.
    fn in_sight(&mut self, selector: &'static str) -> bool {
        let at = self.place(selector).center();
        self.place("settings-page-body").contains(&at)
    }

    /// Turn the wheel until the form shows, from its name to Start.
    fn scroll_to_the_form(&mut self) {
        for _ in 0..5 {
            let shown = self.place("settings-page-body").center();
            let middle = (self.place(NAME).center().y + self.place(START).center().y) / 2.;
            self.cx.simulate_event(gpui::ScrollWheelEvent {
                position: shown,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), shown.y - middle)),
                ..Default::default()
            });
            self.settle();
        }
        assert!(self.in_sight(NAME) && self.in_sight(START));
    }

    fn click(&mut self, selector: &'static str) {
        assert!(self.in_sight(selector), "{selector} can't be clicked");
        let at = self.place(selector).center();
        self.cx.simulate_click(at, Modifiers::default());
        self.settle();
    }

    fn close(mut self) {
        close_browser(self.window, &mut self.cx);
    }
}

fn the_page_keeps_its_place(size: (f32, f32), cx: &mut TestAppContext) {
    let mut settings = InSettings::open(ready(), size, cx);
    settings.scroll_to_the_form();
    let places = [NAME, START].map(|selector| settings.place(selector));
    settings.click(START);
    settings.click(TRY_AGAIN);
    let back = [NAME, START].map(|selector| settings.place(selector));
    assert_eq!(back, places, "the form is elsewhere");
    assert!(settings.in_sight(NAME) && settings.in_sight(START));

    settings.click(START);
    settings.click("setup-leave");
    assert!(
        settings.in_sight("new-agent-setup"),
        "the page is at its top"
    );
    settings.close();
}

#[gpui::test]
fn the_page_keeps_its_place_behind_a_start(cx: &mut TestAppContext) {
    the_page_keeps_its_place(USUAL, cx);
}

#[gpui::test]
fn the_page_keeps_its_place_behind_a_start_in_a_low_window(cx: &mut TestAppContext) {
    the_page_keeps_its_place(LOW, cx);
}

/// A guard for what holds by itself: a refusal changes the page of the start alone,
/// which stays until the person leaves it by Try again or Back, and only that scrolls
/// Settings.
#[gpui::test]
fn a_start_refused_behind_another_page_of_settings_doesnt_move_that(cx: &mut TestAppContext) {
    let mut settings = InSettings::open(ready(), LOW, cx);
    settings.scroll_to_the_form();
    click_unanswered(START, &mut settings.cx);
    // Settings keeps the profile's page behind another only for a change that isn't
    // answered yet.
    settings.page.update(&mut settings.cx, |page, cx| {
        let secrets = page.secrets.clone().unwrap();
        secrets.update(cx, |secrets, cx| secrets.send("TOKEN".into(), None, cx));
        assert!(page.saving(cx));
    });
    click_unanswered("settings-page-Appearance", &mut settings.cx);
    let position = settings.place("settings-page-body").center();
    settings.cx.update(|window, cx| {
        let wheel = gpui::ScrollWheelEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-90.))),
            ..Default::default()
        };
        window.dispatch_event(gpui::PlatformInput::ScrollWheel(wheel), cx);
        window.refresh();
    });
    let content = settings.place("settings-page-content").top();
    assert!(content < settings.place("settings-page-body").top());

    let failure = |settings: &InSettings| {
        settings.page.read_with(&settings.cx, |page, cx| {
            let (setup, _) = page.setup.as_ref()?;
            setup.read(cx).failure()
        })
    };
    assert_eq!(failure(&settings), None, "it is answered only now");
    settings.settle();
    assert!(failure(&settings).is_some());
    assert_eq!(settings.place("settings-page-content").top(), content);
    settings.close();
}

/// A guard for what holds by itself: the short page of a start that is under way
/// comes first and brings Settings to its top.
#[gpui::test]
fn a_long_page_of_a_refused_start_begins_at_its_top(cx: &mut TestAppContext) {
    let mut check = lacks();
    let one = check["missing"][0].clone();
    check["missing"] = json!([one, one, one]);
    let mut settings = InSettings::open(check, LOW, cx);
    settings.scroll_to_the_form();
    settings.click(START);
    let page = settings.place("settings-page-body");
    let end = settings.place("sandbox-mend").bottom();
    assert!(end > page.bottom(), "all of it fits: {end:?} in {page:?}");
    assert!(settings.in_sight("setup-title"), "it begins further down");
    settings.close();
}

#[gpui::test]
fn what_is_said_under_a_name_stays_in_its_card_in_a_low_window(cx: &mut TestAppContext) {
    let away = "build-box has an agent with this name and is offline. Choose another name.";
    let mut settings = InSettings::open(ready(), LOW, cx);
    let server = &settings.service.server;
    let here = server.connection().identity().installation_id.clone();
    let machines = json!({"machines": [
        {"id": here, "name": "laptop", "home": true, "state": "online"},
        {"id": "remotedesk01", "name": "build-box", "home": false, "state": "offline"},
    ]});
    let agents = json!({"items": [
        {"name": "worker", "machine": {"id": "remotedesk01", "name": "build-box"}},
    ]});
    server.route("GET", "/api/profile/machines", FakeReply::ok(machines));
    server.route("GET", "/api/agents", FakeReply::ok(agents));
    let form = settings.form();
    form.update(&mut settings.cx, |form, cx| form.read_machines(cx));
    settings.settle();
    // The page's right edge, by the button that stands there.
    let edge = settings.place("new-agent-setup").right();
    let said = settings.place(away);
    assert!(said.right() <= edge, "{said:?} goes past {edge:?}");
    settings.close();
}

/// That `met` has each of `ids`, in this order.
fn in_order(met: &[String], ids: &[&str]) {
    let mut rest = met.iter();
    for id in ids {
        assert!(rest.any(|on| on == id), "{id} is not in its place: {met:?}");
    }
}

#[gpui::test]
fn tab_goes_through_a_profiles_page_and_its_form(cx: &mut TestAppContext) {
    let mut settings = InSettings::open(ready(), LOW, cx);
    let met = settings.around(|settings, on| {
        for selector in ["new-agent-setup", START] {
            if on == selector {
                assert!(settings.in_sight(selector), "{selector} is out of sight");
            }
        }
    });
    let order = [
        "Profiles",
        "settings-close",
        "management-back",
        "new-agent-setup",
        "a field",
        "setup-folder",
        START,
        "open-profile-connections",
    ];
    in_order(&met, &order);

    // A refused start, and back from it, without the mouse.
    settings.to(START);
    settings.press("enter");
    settings.to(TRY_AGAIN);
    assert!(settings.in_sight(TRY_AGAIN));
    settings.press("space");
    settings.to(START);
    settings.close();
}

#[gpui::test]
fn saved_setups_open_by_keys_and_follow_them(cx: &mut TestAppContext) {
    let mut settings = InSettings::page(ready(), LOW, 12, cx);
    settings.to("management-more");
    settings.press("enter");
    settings.to("saved-setup");
    settings.press("enter");
    let mut rows = 0;
    settings.around(|settings, on| {
        if on.starts_with("setup-") && !["setup-back", "setup-history"].contains(&on) {
            rows += 1;
            let row: &'static str = on.to_owned().leak();
            assert!(settings.in_sight(row), "row {rows} is out of sight");
        }
    });
    assert!(rows >= 10, "{rows} rows");
    settings.to("setup-back");
    settings.press("enter");
    settings.to("management-more");
    settings.close();
}

#[gpui::test]
fn escape_closes_a_profiles_menu_before_its_page(cx: &mut TestAppContext) {
    let mut settings = InSettings::page(ready(), LOW, 0, cx);
    settings.to("management-more");
    settings.press("enter");
    settings.to("saved-setup");
    for _ in 0..3 {
        settings.press("tab");
        let on = settings.on();
        assert!(
            ["management-history", "saved-setup"].contains(&&*on),
            "{on}"
        );
    }
    settings.press("escape");
    assert_eq!(settings.on(), "management-more");
    let met = settings.around(|_, _| ());
    assert!(!met.iter().any(|on| on == "saved-setup"), "{met:?}");

    // Also from beside the page.
    let menu = |settings: &InSettings| {
        let page = &settings.page;
        page.read_with(&settings.cx, |page, _| page.open_menu().is_some())
    };
    settings.to("management-more");
    settings.press("enter");
    assert!(menu(&settings));
    let pages = settings.settings.clone();
    pages.update_in(&mut settings.cx, |pages, window, cx| {
        window.focus(&pages.focus_for_test(), cx);
    });
    settings.press("escape");
    assert!(!menu(&settings));

    // Add agent's form holds the page: the menu closes for it, and has no button.
    settings.page.update(&mut settings.cx, |page, cx| {
        page.more = true;
        cx.notify();
    });
    settings
        .page
        .update_in(&mut settings.cx, |page, window, cx| {
            let ticket = page.ticket.0.clone();
            page.choices(&ticket, window, cx);
        });
    settings.settle();
    settings.form();
    assert!(!menu(&settings));
    let met = settings.around(|_, _| ());
    assert!(!met.iter().any(|on| on == "management-more"), "{met:?}");
    settings.close();
}

#[gpui::test]
fn tab_stays_with_a_field_that_is_composing(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler as _;
    let mut settings = InSettings::open(ready(), USUAL, cx);
    let name = settings
        .form()
        .read_with(&settings.cx, |form, _| form.name.clone());
    name.update_in(&mut settings.cx, |name, window, cx| {
        window.focus(&name.focus, cx);
        name.replace_and_mark_text_in_range(None, "ka", None, window, cx);
        cx.notify();
    });
    settings.settle();
    let in_name = |settings: &mut InSettings| {
        name.update_in(&mut settings.cx, |name, window, _| {
            name.focus.is_focused(window)
        })
    };
    settings.press("tab");
    assert!(in_name(&mut settings));
    name.update_in(&mut settings.cx, |name, window, cx| {
        name.replace_text_in_range(None, "か", window, cx);
        cx.notify();
    });
    settings.settle();
    settings.press("tab");
    assert!(!in_name(&mut settings));
    settings.close();
}

#[gpui::test]
fn a_profile_is_joined_by_keys(cx: &mut TestAppContext) {
    let mut settings = InSettings::page(ready(), LOW, 0, cx);
    settings.to("management-back");
    settings.press("enter");
    settings.to("settings-join-profile");
    settings.press("enter");
    let met = settings.around(|_, _| ());
    let order = [
        "settings-close",
        "join-back",
        "a field",
        "a field",
        "join-folder-choose",
    ];
    in_order(&met, &order);
    settings.to("join-back");
    settings.press("enter");
    settings.to("settings-join-profile");
    settings.close();
}
