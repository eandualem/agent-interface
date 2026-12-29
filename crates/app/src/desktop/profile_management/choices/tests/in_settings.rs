//! Add agent where a person has it: in Settings over the app's window, whose own page
//! is what scrolls.

use super::{
    add_agent::{Service, lacks, ready},
    *,
};
use crate::desktop::{
    Browser,
    profile_management::{Management, setup::tests::until_page_answered},
    scenarios::{close_browser, open_browser},
    settings_profiles::Origin,
    tests::{FakeReply, click_unanswered},
};
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, WindowHandle};

const NAME: &str = "setup-name";
const START: &str = "setup-choice-submit";
const TRY_AGAIN: &str = "setup-try-again";
const LOW: (f32, f32) = (640., 420.);
const USUAL: (f32, f32) = (1200., 800.);

struct InSettings {
    window: WindowHandle<Browser>,
    cx: VisualTestContext,
    page: Entity<Management>,
    service: Service,
    _library: tempfile::TempDir,
}

impl InSettings {
    /// The profile's page with Add agent's form filled in, on a computer that Core says
    /// `check` of. Every start is refused.
    fn open(check: Value, size: (f32, f32), cx: &mut TestAppContext) -> Self {
        let service = Service::new(Some(check), false);
        let secrets = FakeReply::ok(json!({"secrets": []}));
        service.server.route("GET", "/api/secrets", secrets);
        let library = tempfile::tempdir().unwrap();
        let client = service.client.clone();
        let source = Err("no standalone tmux source".into());
        let folder = Some(library.path().to_owned());
        let (window, mut cx) = open_browser(folder, source, Some(client.clone()), cx);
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
            page,
            service,
            _library: library,
        };
        this.settle();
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
