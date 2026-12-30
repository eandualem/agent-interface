//! Where the answer to a browser's order finds the person once Access is
//! closed, or was opened again, or in another window.
use super::orders::{SINCE, in_use, open_in_use, open_sheet, press_in, sent, unsaved, words_in};
use super::*;
use crate::desktop::{
    Browser,
    quick::Quick,
    scenarios::{bind_workspace, close_browser, open_bound_browser, route_default_core},
};
use gpui::Entity;

const HOLD: &str = "/api/browsers/facebook/hold";
const START: &str = "/api/browser-sign-ins";
const SAID: &str = "access-refused-facebook";

/// A whole window on a workspace of `core`, whose browsers agents use.
struct Whole {
    core: FakeCore,
    window: WindowHandle<Browser>,
    visual: VisualTestContext,
    _dir: tempfile::TempDir,
}

impl Whole {
    fn open(cx: &mut gpui::TestAppContext, label: &str, requests: &Value) -> Self {
        let core = FakeCore::start(label);
        route_default_core(&core);
        in_use(&core);
        core.route(
            "GET",
            "/api/browser-requests?state=open",
            FakeReply::ok(json!({ "items": requests })),
        );
        let (dir, window, visual) = open_bound_browser(&core, true, cx);
        Self {
            core,
            window,
            visual,
            _dir: dir,
        }
    }

    /// Open the quick view `kind` and draw it, running nothing.
    fn open_quick(&mut self, kind: Quick) {
        self.window
            .update(&mut self.visual, |browser, window, cx| {
                browser.open_quick(kind, window, cx);
            })
            .unwrap();
        self.visual.update(|window, _| window.refresh());
    }

    fn pane(&self) -> Entity<Pane> {
        self.window
            .read_with(&self.visual, |browser, cx| {
                let view = browser.quick.shown().expect("a quick view");
                view.read(cx).access.clone().expect("Access")
            })
            .unwrap()
    }

    /// Open Access and wait until it was read.
    fn open_access(&mut self) -> Entity<Pane> {
        self.open_quick(Quick::Access);
        let pane = self.pane();
        self.read(&pane);
        pane
    }

    /// Open Access on its browsers and wait until they were read.
    fn open_browsers(&mut self) -> Entity<Pane> {
        let pane = self.open_access();
        pane.update_in(&mut self.visual, |pane, window, cx| {
            pane.show(Shown::Browsers, window, cx);
        });
        self.read(&pane);
        pane
    }

    fn read(&mut self, pane: &Entity<Pane>) {
        wait_until(&mut self.visual, self.window, TEST_TIMEOUT, |_, cx| {
            let pane = pane.read(cx);
            pane.model.is_some() && !pane.is_reading() && !pane.again
        });
        draw_window(&mut self.visual);
    }

    fn close_access(&mut self) {
        self.window
            .update(&mut self.visual, |browser, _, cx| browser.close_quick(cx))
            .unwrap();
    }

    /// What the status row counts beside Access.
    fn count(&self) -> usize {
        self.window
            .read_with(&self.visual, |browser, cx| {
                browser.quick_count(Quick::Access, cx)
            })
            .unwrap()
    }

    fn drawn(&mut self, selector: &'static str) -> bool {
        self.visual.debug_bounds(selector).is_some()
    }

    /// Access opened by itself: whether it shows the browsers, whether
    /// `said` is drawn, and what is still counted.
    fn found(&mut self, said: &'static str) -> (bool, bool, usize) {
        let pane = self.open_access();
        let shown = pane.read_with(&self.visual, |pane, _| pane.shown == Shown::Browsers);
        (shown, self.drawn(said), self.count())
    }

    /// Whether `said` is drawn once Access was closed and opened again.
    fn still(&mut self, said: &'static str) -> bool {
        self.close_access();
        self.open_browsers();
        self.drawn(said)
    }

    fn finish(mut self) {
        close_browser(self.window, &mut self.visual);
        drop(self.core);
    }
}

/// Core can refuse a take-back minutes after its press, once Access is
/// closed. That is counted beside Access, which opens where it says so, on a
/// folded card, and says it until it is closed.
#[gpui::test]
fn a_refusal_after_access_was_closed_is_counted_until_it_is_seen(cx: &mut gpui::TestAppContext) {
    let mut w = Whole::open(cx, "answers-refused", &json!([]));
    let busy = FakeReply::refused(409, "conflict", "Facebook is still opening.");
    w.core.enqueue("DELETE", HOLD, busy);
    let pane = w.open_browsers();
    pane.update(&mut w.visual, |pane, cx| {
        pane.take_back("facebook", SINCE, cx);
    });
    drop(pane);
    w.close_access();
    draw_window(&mut w.visual);
    let counted = w.count();
    assert_eq!(
        (counted, w.found(SAID), w.still(SAID)),
        (1, (true, true, 0), false)
    );
    w.finish();
}

/// A take-back that its machine has not confirmed is one the person has to
/// know of too, though Core did it, and also over a connection made since.
#[gpui::test]
fn a_hold_ended_without_its_machine_is_counted_over_the_next_connection(
    cx: &mut gpui::TestAppContext,
) {
    let mut w = Whole::open(cx, "answers-pending", &json!([]));
    let pending = FakeReply::ok(json!({"revocation": "pending"}));
    w.core.enqueue("DELETE", HOLD, pending);
    let pane = w.open_browsers();
    let connection = pane.update(&mut w.visual, |pane, cx| {
        pane.take_back("facebook", SINCE, cx);
        pane.connection.connection_key()
    });
    drop(pane);
    w.close_access();
    w.window
        .update(&mut w.visual, |browser, _, _| {
            browser.workspace_profiles.expire_connection(&connection);
        })
        .unwrap();
    bind_workspace(w.window, &mut w.visual, 0, &w.core);
    draw_window(&mut w.visual);
    let counted = w.count();
    assert_eq!(
        (counted, w.found(SAID), w.still(SAID)),
        (1, (true, true, 0), false)
    );
    w.finish();
}

/// The first "Add a site" on a machine has no browser in the list yet. What
/// refused it is counted all the same, and said where that browser will be.
#[gpui::test]
fn a_first_site_refused_after_access_was_closed_is_counted(cx: &mut gpui::TestAppContext) {
    const FIRST: &str = "access-refused-";
    let mut w = Whole::open(cx, "answers-first-site", &json!([]));
    let failed = FakeReply::refused(409, "conflict", "Chrome did not open.");
    w.core.enqueue("POST", START, failed);
    let pane = w.open_browsers();
    pane.update_in(&mut w.visual, |pane, window, cx| {
        pane.open_add_site(browsers::THIS_MACHINE, window, cx);
        pane.site_field
            .update(cx, |field, cx| field.set_value("https://example.com/", cx));
    });
    // The edit is heard before the press on Sign in.
    w.visual.run_until_parked();
    let cursor = w.core.request_cursor();
    pane.update(&mut w.visual, |pane, cx| pane.add_site(cx));
    drop(pane);
    w.visual.update(|window, _| window.refresh());
    assert!(w.drawn("access-browser-under-way-"), "its card says so");
    w.close_access();
    draw_window(&mut w.visual);
    assert_eq!(sent(&w.core, cursor), [START]);
    let counted = w.count();
    assert_eq!(
        (counted, w.found(FIRST), w.still(FIRST)),
        (1, (true, true, 0), false)
    );
    w.finish();
}

/// A request is answered from Access and from Waiting on You. Pressed in one,
/// the other says so and sends nothing, and what refused it is said at the
/// request, which is counted beside Decisions already. Another request on that
/// machine is declined meanwhile.
#[gpui::test]
fn a_sign_in_pressed_in_access_is_under_way_in_waiting_on_you(cx: &mut gpui::TestAppContext) {
    const ASKED: &str = "019a7c105c407a108b203c40d5e60001";
    const SIGN_IN: &str = "site-request-sign-in-019a7c105c407a108b203c40d5e60001";
    const OPENING: &str = "site-request-under-way-019a7c105c407a108b203c40d5e60001";
    const REFUSED: &str = "site-request-refused-019a7c105c407a108b203c40d5e60001";
    const DECLINE: &str = "site-request-decline-019a7c105c407a108b203c40d5e60003";
    const DECLINED: &str = "/api/browser-requests/019a7c105c407a108b203c40d5e60003";
    let listed: Value = serde_json::from_str(REQUESTS_FIXTURE).unwrap();
    let asked = [0, 2].map(|at| {
        let mut asked = listed["items"][at].clone();
        asked["state"] = json!("pending");
        asked["machine"] = json!("5f2c9e0d1b7a4e38");
        asked
    });
    let mut w = Whole::open(cx, "answers-request", &json!(asked));
    let failed = FakeReply::refused(409, "conflict", "Chrome did not open.");
    w.core.route("POST", START, failed);
    w.core.route("DELETE", DECLINED, FakeReply::raw(204, ""));
    // Waiting on You has read the request before, so it is drawn at once.
    w.open_quick(Quick::Decisions);
    let deadline = std::time::Instant::now() + TEST_TIMEOUT;
    while !w.drawn(SIGN_IN) {
        assert!(std::time::Instant::now() < deadline, "the request is drawn");
        draw_window(&mut w.visual);
    }
    let pane = w.open_browsers();
    let cursor = w.core.request_cursor();
    pane.update(&mut w.visual, |pane, cx| pane.sign_in_request(ASKED, cx));
    drop(pane);
    w.open_quick(Quick::Decisions);
    let opening = w.drawn(OPENING);
    press_in(&mut w.visual, SIGN_IN);
    press_in(&mut w.visual, DECLINE);
    draw_window(&mut w.visual);
    draw_window(&mut w.visual);
    let changes = [DECLINED, START].map(str::to_owned).to_vec();
    assert_eq!(
        (opening, sent(&w.core, cursor), w.drawn(REFUSED), w.count()),
        (true, changes, true, 0)
    );
    w.finish();
}

/// Access on its browsers in another window beside that of `h`.
fn beside(
    h: &AccessHarness,
    cx: &mut gpui::TestAppContext,
) -> (WindowHandle<Pane>, VisualTestContext) {
    let (connection, visible) = (h.core.connection(), h.visible.clone());
    let (window, mut visual) = open_window(cx, |window, cx| {
        let agents = crate::desktop::agent_status::start_bound(connection.clone(), cx).unwrap();
        let mut pane = Pane::new(connection, visible, agents, window, cx);
        pane.show(Shown::Browsers, window, cx);
        pane
    });
    wait_until(&mut visual, window, TEST_TIMEOUT, |pane, _| {
        pane.model.is_some() && !pane.is_reading() && !pane.again
    });
    draw_window(&mut visual);
    (window, visual)
}

/// Every window reads the browsers for itself, some over a connection of
/// their own. An order pressed in one is under way in all, and a hold ended
/// is not offered again while Core still lists it.
#[gpui::test]
fn an_order_is_under_way_in_every_window(cx: &mut gpui::TestAppContext) {
    const TAKE_BACK: &str = "access-browser-take-back-instagram";
    const ENDING: &str = "access-browser-ending-instagram";
    let mut h = open_in_use(cx, "answers-two-windows");
    let ended = FakeReply::ok(json!({"revocation": "confirmed"}));
    h.core
        .route("DELETE", "/api/browsers/instagram/hold", ended);
    let (second, mut second_visual) = beside(&h, cx);
    let cursor = h.core.request_cursor();
    press_in(&mut h.visual, TAKE_BACK);
    second_visual.update(|window, _| window.refresh());
    let under_way = second_visual.debug_bounds(ENDING).is_some();
    second
        .update(&mut second_visual, |pane, _, cx| {
            pane.take_back("instagram", SINCE, cx);
        })
        .unwrap();
    h.settle();
    let (third, mut third_visual) = beside(&h, cx);
    let listed_still = third_visual.debug_bounds(ENDING).is_some();
    // Whoever reads the browsers first, here the first window, no longer finds
    // the hold; the third goes by the list it has until it reads again.
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            let mut listed = pane.model.as_ref().unwrap().browsers.items.clone();
            listed[0].holder = None;
            pane.orders
                .update(cx, |orders, cx| orders.listed(&listed, true, cx));
        })
        .unwrap();
    third_visual.update(|window, _| window.refresh());
    let read_elsewhere = third_visual.debug_bounds(ENDING).is_some();
    assert_eq!(
        (
            under_way,
            sent(&h.core, cursor),
            listed_still,
            read_elsewhere
        ),
        (
            true,
            vec!["/api/browsers/instagram/hold".to_owned()],
            true,
            true
        )
    );
    close_window(&mut third_visual, third);
    close_window(&mut second_visual, second);
    h.finish();
}

/// The new browser's sheet stands for that browser's card. What refused an
/// order to it from another window, closed meanwhile, is said in the sheet.
#[gpui::test]
fn a_sheet_says_what_was_refused_in_another_window(cx: &mut gpui::TestAppContext) {
    const REFUSED: &str = "Billing is still opening.";
    let mut h = open_sheet(cx, "answers-sheet", &unsaved());
    let refused = FakeReply::refused(409, "conflict", REFUSED);
    h.core.route("DELETE", DEFAULT_PATH, refused);
    let (second, mut second_visual) = beside(&h, cx);
    let cursor = h.core.request_cursor();
    second
        .update(&mut second_visual, |pane, window, cx| {
            pane.order(BrowserChange::Delete(DEFAULT_ID.into()), None, cx);
            window.remove_window();
        })
        .unwrap();
    // `settle` waits for this window's own orders alone.
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, cx| {
        pane.orders.read(cx).under_way().next().is_none()
    });
    h.settle();
    let unseen = h
        .window
        .read_with(&h.visual, |pane, cx| pane.orders.read(cx).unseen())
        .unwrap();
    let said = words_in(&mut h, "access-refused-signed-in-browser");
    assert_eq!(
        (sent(&h.core, cursor), unseen, said),
        (vec![DEFAULT_PATH.to_owned()], 0, vec![REFUSED.to_owned()])
    );
    h.finish();
}

/// Two windows choose for one sign-in, and only one has read since that an agent
/// was replaced. What Core refuses the other keeps the choice made here.
#[gpui::test]
fn a_refused_done_keeps_what_another_window_chose_since(cx: &mut gpui::TestAppContext) {
    let (mut h, complete) = open_done(cx, "answers-done-replaced");
    let first = registered(&h.agents_json);
    register_again(&h);
    let (second, mut second_visual) = beside(&h, cx);
    // It opens with the list the windows share, which is of before.
    read_again(second, &mut second_visual);
    let choose = |pane: &mut Pane| {
        let done = pane.browsing.done_for(DEFAULT_ID, SIGN_IN_ID);
        done.agents = vec!["worker".into()];
    };
    second
        .update(&mut second_visual, |pane, _, _| choose(pane))
        .unwrap();
    h.core
        .enqueue("POST", &complete, registration_changed("worker"));
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            // This window still shows the agent as it was.
            let agents = &mut pane.model.as_mut().unwrap().overview.agents;
            let worker = agents.iter_mut().find(|agent| agent.name == "worker");
            worker.unwrap().registration_id = Some(first.clone());
            choose(pane);
            let detail = pane.browsing.detail.clone().unwrap();
            pane.complete(detail.sign_in.as_ref().unwrap(), false, cx);
        })
        .unwrap();
    let sent = drive_until_request(
        &h.core,
        &mut h.visual,
        cursor,
        "POST",
        &complete,
        TEST_TIMEOUT,
    );
    assert_eq!(
        sent.json()["expected_registration_ids"],
        json!({ "worker": first })
    );
    h.settled();
    let chosen = |pane: &Pane| pane.browsing.done[SIGN_IN_ID].agents.clone();
    let here = h.window.read_with(&h.visual, |pane, _| chosen(pane));
    let there = second.read_with(&second_visual, |pane, _| chosen(pane));
    assert_eq!(
        (here.unwrap(), there.unwrap()),
        (vec![], vec!["worker".to_owned()])
    );
    close_window(&mut second_visual, second);
    h.finish();
}
