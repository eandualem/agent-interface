//! Where first run's last step stands in a low window once its main button was
//! pressed with Enter.
use super::{
    sandbox::{lacks, ready},
    *,
};
use crate::desktop::{
    profile_management::flow::Flow, scenarios::select_all_chord, tests::FakeCore,
};

const BUTTON: &str = "setup-choice-submit";
const HELP: &str = "sandbox-help";
/// The smallest window there is.
const LOW: (f32, f32) = (640., 420.);

/// The flow's screen as first run draws it: under the face, which New profile
/// leaves out in a window this low.
struct FirstRun(Entity<Flow>);
impl Render for FirstRun {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let top = ui::setup_top(LOW.1, 0.);
        let face = div().size(px(tokens().size.setup_mark));
        self.0.update(cx, |flow, cx| {
            flow.stage("first-run", top, face, None, window, cx)
                .into_any_element()
        })
    }
}

/// The guide for a profile, on a computer whose Core answers `check` and
/// refuses every start for want of a sandbox.
struct Low<'a> {
    root: PathBuf,
    flow: Entity<Flow>,
    cx: &'a mut gpui::VisualTestContext,
    _server: FakeCore,
    _dir: tempfile::TempDir,
}

impl<'a> Low<'a> {
    fn open(label: &str, check: Value, cx: &'a mut gpui::TestAppContext) -> Self {
        let fixture = |root: &Path| {
            let refused = sandbox_refused();
            setup_guide_fixture(label, root, Some((3, &refused)), &["setup_agent_mode_v1"])
        };
        Self::over(fixture, check, cx)
    }

    /// As [`Self::open`], for the profile that `fixture` makes in a folder.
    fn over(
        fixture: impl FnOnce(&Path) -> (FakeCore, Profile, Connection, Client),
        check: Value,
        cx: &'a mut gpui::TestAppContext,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (server, profile, connection, client) = fixture(&root);
        std::fs::write(root.join("sandbox.json"), check.to_string()).unwrap();
        server.route(
            "GET",
            "/health",
            crate::desktop::tests::FakeReply::ok(json!({
                "healthy": true,
                "components": {"home": {"healthy": true}, "journal": {"healthy": true},
                               "service": {"healthy": true}},
                "version": "0.5.5",
                "started": "2026-12-24T23:36:30.917857248Z"
            })),
        );
        let library = root.clone();
        let (first_run, cx) = cx.add_window_view(|window, cx| {
            FirstRun(cx.new(|cx| {
                let mut flow = Flow::new(client, None, String::new(), None, window, cx);
                flow.guide_for(profile, connection, library, cx);
                flow
            }))
        });
        let flow = first_run.read_with(cx, |first_run, _| first_run.0.clone());
        cx.simulate_resize(gpui::size(px(LOW.0), px(LOW.1)));
        let mut low = Self {
            root,
            flow,
            cx,
            _server: server,
            _dir: dir,
        };
        low.settle();
        low.flow.update_in(low.cx, |flow, window, cx| {
            window.focus(&flow.focus_handle(cx), cx)
        });
        low.settle();
        assert!(!low.in_window(BUTTON), "the window isn't low enough");
        low
    }

    fn settle(&mut self) {
        for _ in 0..3 {
            self.cx.run_until_parked();
            self.cx.update(|window, _| window.refresh());
        }
        self.cx.run_until_parked();
    }

    fn enter(&mut self) {
        self.cx.simulate_keystrokes("enter");
        self.settle();
    }

    fn place(&mut self, selector: &'static str) -> gpui::Bounds<gpui::Pixels> {
        let place = self.cx.debug_bounds(selector);
        place.unwrap_or_else(|| panic!("{selector} is not drawn"))
    }

    fn in_window(&mut self, selector: &'static str) -> bool {
        let place = self.place(selector);
        place.top() >= px(0.) && place.bottom() <= px(LOW.1)
    }

    /// The button shows and all that stands under it, or as much as fits.
    #[track_caller]
    fn assert_answered(&mut self) {
        assert!(self.in_window(BUTTON), "{:?}", self.place(BUTTON));
        let (button, help) = (self.place(BUTTON), self.place(HELP));
        assert!(
            self.in_window(HELP) || button.top() < px(tokens().space.s16),
            "{button:?}, {help:?}"
        );
    }

    /// Turn the wheel until the step's top shows.
    fn scroll_to_the_top(&mut self) {
        self.wheel(px(5000.));
    }

    fn wheel(&mut self, up: gpui::Pixels) {
        self.cx.simulate_event(gpui::ScrollWheelEvent {
            position: gpui::point(px(LOW.0 / 2.), px(LOW.1 / 2.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), up)),
            ..Default::default()
        });
        self.settle();
    }
}

#[gpui::test]
fn a_refused_start_comes_into_sight_once(cx: &mut gpui::TestAppContext) {
    let mut low = Low::open("sight-refused", ready(), cx);
    low.enter();
    low.assert_answered();

    // The person looks at something else, and is left there.
    low.scroll_to_the_top();
    let left = low.place(BUTTON);
    assert!(!low.in_window(BUTTON));
    low.flow.update(low.cx, |_, cx| cx.notify());
    low.settle();
    assert_eq!(low.place(BUTTON), left);

    // Until they press again.
    low.enter();
    low.assert_answered();
}

/// The old refusal goes as the next start begins, so the step is shorter for a
/// while, and what the check finds after the new one comes last.
#[gpui::test]
fn what_the_check_finds_after_a_refusal_comes_into_sight(cx: &mut gpui::TestAppContext) {
    let mut low = Low::open("sight-found", ready(), cx);
    low.enter();
    let before = low.place(HELP).size.height;
    // Its words are short, those of a refusal long: more things than there are.
    let mut check = lacks(json!("one"), "nothing");
    check["missing"] = vec![check["missing"][0].clone(); 9].into();
    std::fs::write(low.root.join("sandbox.json"), check.to_string()).unwrap();
    low.enter();
    low.place("sandbox-missing-8");
    let after = low.place(HELP).size.height;
    assert!(after > before, "{after:?} is no taller than {before:?}");
    low.assert_answered();
}

#[gpui::test]
fn a_command_copied_with_enter_shows_the_button(cx: &mut gpui::TestAppContext) {
    let mut low = Low::open("sight-copied", lacks(json!("one"), "nothing"), cx);
    low.enter();
    low.assert_answered();
}

#[gpui::test]
fn enter_without_a_name_shows_the_button(cx: &mut gpui::TestAppContext) {
    let mut low = Low::open("sight-unnamed", ready(), cx);
    low.cx.simulate_keystrokes(select_all_chord());
    low.cx.simulate_keystrokes("backspace");
    low.settle();
    assert!(!low.in_window(BUTTON));
    low.enter();
    assert!(low.in_window(BUTTON));
}

/// The setups are read again after it, and only then the row about the start
/// left open comes in, above the button.
#[gpui::test]
fn why_a_start_stopped_stays_in_sight_as_a_row_comes_in_above_it(cx: &mut gpui::TestAppContext) {
    const ROW: &str = "An earlier start in this profile didn't finish. Finish or forget it before starting another.";
    let mut low = Low::open("sight-left-open", ready(), cx);
    let mut unanswered = sandbox_refused();
    unanswered["code"] = json!("service_unavailable");
    unanswered["message"] = json!("The service did not answer");
    unanswered["retry"] = json!("same_request");
    std::fs::write(low.root.join("setup_reply.json"), unanswered.to_string()).unwrap();
    assert!(low.cx.debug_bounds(ROW).is_none());
    low.enter();
    assert!(low.place(ROW).bottom() < low.place(BUTTON).top());
    assert!(low.in_window(BUTTON) && low.in_window("setup-choice-problem"));
}

#[gpui::test]
fn what_a_click_at_the_edge_brings_comes_into_sight(cx: &mut gpui::TestAppContext) {
    let mut check = lacks(json!(null), "nothing");
    let mut low = Low::open("sight-clicked", check.clone(), cx);
    let missing = check["missing"][0].clone();
    check["missing"] = json!([missing, missing, missing]);
    std::fs::write(low.root.join("sandbox.json"), check.to_string()).unwrap();
    // The button is the last that shows.
    let below = low.place(BUTTON).bottom() - px(LOW.1);
    low.wheel(-below);
    assert!(low.in_window(BUTTON) && !low.in_window(HELP));
    let button = low.place(BUTTON).center();
    low.cx.simulate_click(button, gpui::Modifiers::none());
    low.settle();
    low.assert_answered();
}

/// It takes the step's place, and gives the keys to the name as it ends.
#[gpui::test]
fn a_sign_in_that_is_cancelled_leaves_the_step_where_it_stood(cx: &mut gpui::TestAppContext) {
    let fixture = |root: &Path| profile_without_accounts("sight-sign-in", root, true);
    let mut low = Low::over(fixture, ready(), cx);
    low.cx.update(|window, _| window.activate_window());
    let stood = low.place(BUTTON);
    low.enter();
    assert!(low.cx.debug_bounds("sign-in-cancel-running").is_some());
    // A code picked up scrolls the page, which the step comes back to.
    low.cx
        .write_to_clipboard(gpui::ClipboardItem::new_string("example#code".into()));
    low.cx
        .executor()
        .advance_clock(std::time::Duration::from_secs(1));
    low.settle();
    assert!(low.in_window("sign-in-send-picked"));
    low.cx.simulate_keystrokes("escape");
    low.settle();
    assert!(low.cx.debug_bounds("sign-in-cancel-running").is_none());
    assert_eq!(low.place(BUTTON), stood);
}
