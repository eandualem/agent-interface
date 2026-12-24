//! The pictures of a sign-in that asks which of the account's plans to use:
//! what they need of Core, the way to the question, and that its plans are in
//! them. Tests go the same way on every platform, without drawing.

use gpui::{
    AppContext, Context, TestAppContext, VisualTestContext, Window, WindowHandle, px, size,
};
use serde_json::{Value, json};

use super::{bound, sample_core};
use crate::desktop::{
    Browser,
    design::tokens,
    profile_management::flow::{
        Event, Flow,
        tests::plans::{asking, fifty_long, three},
    },
    quick::Quick,
    scenarios::{close_browser, open_browser, seed_library, wait_for_browser_loaded},
    tests::{FakeCore, FakeReply, forget_plans, plans_in_sight},
};

const EXAMPLE: &str = include_str!(
    "../../../../../roster/src/profiles/runtime_accounts/fixtures/sign-in-choose-plan.json"
);

/// Where the question stands, and which plans it has.
#[derive(Clone, Copy)]
pub(super) enum Plans {
    /// Over Usage, those of Core's own example.
    Usage,
    /// In New profile, as many and as long as Core passes on.
    FiftyLong,
    /// In New profile, three of ordinary length.
    Three,
}

type Made = Box<dyn FnOnce(&mut Window, &mut Context<Flow>) -> Flow>;

/// What asks: Usage, or the New profile `made` opens.
#[derive(Default)]
pub(super) struct Question {
    made: Option<Made>,
    /// The Core New profile is on, and the folder of its files.
    _kept: Option<(FakeCore, tempfile::TempDir)>,
}

/// The size a window first opens at, where New profile has the least room.
pub(super) fn first_size() -> (f32, f32) {
    let t = tokens();
    (t.size.window_width, t.size.window_height)
}

impl Plans {
    pub(super) fn window(self) -> (f32, f32) {
        match self {
            Self::Usage => (1440.0, 900.0),
            Self::FiftyLong | Self::Three => first_size(),
        }
    }

    /// In New profile Enter signs in to the tool, and Down chooses the first
    /// plan.
    pub(super) fn keys(self) -> &'static [&'static str] {
        match self {
            Self::Usage => &[],
            Self::FiftyLong | Self::Three => &["enter", "down"],
        }
    }

    /// Let `core` ask over Usage, or a Core of its own in New profile.
    pub(super) fn question(self, core: &FakeCore) -> Question {
        let plans = match self {
            Self::Usage => {
                ask_for_a_plan(core);
                return Question::default();
            }
            Self::FiftyLong => fifty_long(),
            Self::Three => three(),
        };
        let dir = tempfile::tempdir().unwrap();
        let (guide, made) = asking("pictures-plans", plans, dir.path());
        Question::in_new_profile(made, guide, dir)
    }

    /// Fail the picture `name` unless its plans are in it: in the frame of
    /// [`draw_anew`].
    pub(super) fn check(self, name: &str) {
        let least = match self {
            Self::Usage => 2,
            Self::FiftyLong => 1,
            Self::Three => 3,
        };
        let seen = plans_in_sight();
        assert!(seen >= least, "{name} shows {seen} plans of {least}");
    }
}

impl Question {
    /// What asks is the New profile `made`, on `core`, with its files in `dir`.
    pub(super) fn in_new_profile(
        made: impl FnOnce(&mut Window, &mut Context<Flow>) -> Flow + 'static,
        core: FakeCore,
        dir: tempfile::TempDir,
    ) -> Self {
        Self {
            made: Some(Box::new(made)),
            _kept: Some((core, dir)),
        }
    }

    /// Open what asks, in a window [`bound`] to `core`. Returns whether it is
    /// open.
    pub(super) fn open(
        &mut self,
        browser: &mut Browser,
        core: &FakeCore,
        window: &mut Window,
        cx: &mut Context<Browser>,
    ) -> bool {
        let Some(made) = self.made.take() else {
            let machine = core.connection().identity().installation_id.clone();
            browser.sign_in_agent("guide", &machine, "antigravity", window, cx);
            return browser.quick.open() == Some(Quick::Usage);
        };
        let model = browser.layout.as_ref().expect("a library").model();
        let home = model.workspaces[0].id.clone();
        let flow = cx.new(|cx| {
            let mut flow = made(window, cx);
            flow.home = Some(home);
            flow
        });
        window.focus(&flow.read(cx).focus_handle(cx), cx);
        let events = cx.subscribe(&flow, |_, _, _: &Event, _| {});
        browser.profile_flow = Some((flow, events));
        true
    }
}

/// Draw all of `window` once more, also the views it would reuse, so that only
/// plans in this frame count.
pub(super) fn draw_anew(window: WindowHandle<Browser>, cx: &mut impl AppContext) {
    forget_plans();
    window.update(cx, |_, window, _| window.refresh()).unwrap();
}

/// Let a sign-in to Antigravity for the agent `guide` ask at once which plan to
/// use, as Core's own example of the question does.
fn ask_for_a_plan(core: &FakeCore) {
    let machine = core.connection().identity().installation_id.clone();
    let account = json!({
        "registration_id": "r1", "agent": "guide", "machine": machine,
        "runtime": "antigravity", "plan_choice": true
    });
    core.route("GET", "/api/agents/guide/account", FakeReply::ok(account));
    let mut question: Value = serde_json::from_str(EXAMPLE).unwrap();
    question["machine"] = machine.as_str().into();
    question["registration_id"] = "r1".into();
    question["expires_at"] = "2099-01-01T00:00:00Z".into();
    let id = question["id"].as_str().unwrap();
    let read = format!("/api/runtime-accounts/sign-ins/{id}?machine={machine}");
    core.route("GET", &read, FakeReply::ok(&question));
    let start = "/api/agents/guide/sign-in";
    core.route("POST", start, FakeReply::ok(&question));
}

/// Go the way to the picture of `plans`, and check it as the picture is.
fn is_in_the_picture(plans: Plans, cx: &mut TestAppContext) {
    let core = sample_core();
    let mut question = plans.question(&core);
    let dir = tempfile::tempdir().unwrap();
    seed_library(dir.path(), &[("Workspace", Some(core.profile_id()), true)]);
    let directory = Some(dir.path().to_owned());
    let source = Err("no terminals in pictures".into());
    let (window, mut vcx) = open_browser(directory, source, None, cx);
    wait_for_browser_loaded(window, &mut vcx);
    let (width, height) = plans.window();
    vcx.simulate_resize(size(px(width), px(height)));

    let frame = |vcx: &mut VisualTestContext| {
        vcx.refresh().unwrap();
        vcx.run_until_parked();
    };
    let mut opened = false;
    for _ in 0..5 {
        window
            .update(&mut vcx, |browser, window, cx| {
                if !opened && bound(browser, &core) {
                    opened = question.open(browser, &core, window, cx);
                }
            })
            .unwrap();
        frame(&mut vcx);
    }
    assert!(opened);
    for key in plans.keys() {
        vcx.simulate_keystrokes(key);
        frame(&mut vcx);
    }
    frame(&mut vcx);
    draw_anew(window, &mut vcx);
    plans.check("the window");

    // Gone from the window, they count no more.
    window
        .update(&mut vcx, |browser, _, cx| {
            browser.close_quick(cx);
            browser.profile_flow = None;
        })
        .unwrap();
    draw_anew(window, &mut vcx);
    assert_eq!(plans_in_sight(), 0);
    close_browser(window, &mut vcx);
}

#[gpui::test]
fn the_picture_over_usage_has_its_plans(cx: &mut TestAppContext) {
    is_in_the_picture(Plans::Usage, cx);
}

#[gpui::test]
fn the_picture_of_long_plans_in_new_profile_has_them(cx: &mut TestAppContext) {
    is_in_the_picture(Plans::FiftyLong, cx);
}

#[gpui::test]
fn the_picture_of_three_plans_in_new_profile_has_them(cx: &mut TestAppContext) {
    is_in_the_picture(Plans::Three, cx);
}
