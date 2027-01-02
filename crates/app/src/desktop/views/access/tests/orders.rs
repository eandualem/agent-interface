//! What waits while Core carries out an order to a browser, and where its
//! answer is said.
use super::*;
use crate::desktop::browser_orders::{Settled, THIS_MACHINE};
use agent_interface_roster::profiles::browsers::Complete;

/// Said of an order that may have been carried out.
const NOT_KNOWN: &str = "Agent Interface Core did not say in time whether this was done. \
                         Check what the browser shows before you try again.";

/// Since when each browser of [`in_use`] is held.
pub(super) const SINCE: &str = "2026-11-27T10:12:00Z";

/// Instagram and YouTube in use on one machine and Facebook on another, as
/// `core` lists them.
pub(super) fn in_use(core: &FakeCore) -> Value {
    let mut list: Value = serde_json::from_str(BROWSERS_FIXTURE).unwrap();
    for at in [1, 2] {
        list["items"][at]["holder"] = list["items"][0]["holder"].clone();
        list["items"][at]["state"] = json!("in_use");
    }
    list["items"][2]["machine"] = json!("8d41b7");
    list["items"][2]["machine_name"] = json!("desk");
    core.route("GET", "/api/browsers", FakeReply::ok(&list));
    for listed in list["items"].as_array().unwrap() {
        let id = listed["id"].as_str().unwrap();
        let mut detail = browser_detail_for(id, "", "in_use", "");
        detail["browser"] = listed.clone();
        let path = format!("/api/browsers/{id}");
        core.route("GET", &path, FakeReply::ok(&detail));
    }
    list
}

/// Access on the browsers of [`in_use`], with the first one's card open.
pub(super) fn open_in_use(cx: &mut gpui::TestAppContext, label: &str) -> AccessHarness {
    let core = FakeCore::start(label);
    let list = in_use(&core).to_string();
    let mut h = AccessHarness::open_on(cx, core, &list, |_| {});
    h.core.route(
        "GET",
        "/api/browser-requests?state=open",
        FakeReply::raw(200, REQUESTS_FIXTURE),
    );
    // High enough that every card is in sight, below the requests.
    h.visual.simulate_resize(gpui::size(px(1100.0), px(2400.0)));
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.show(Shown::Browsers, window, cx);
        })
        .unwrap();
    h.settle();
    h
}

/// Three of the requests ask on the machine of [`in_use`]'s first two browsers.
fn ask_here(h: &mut AccessHarness) {
    let mut asked: Value = serde_json::from_str(REQUESTS_FIXTURE).unwrap();
    for at in [0, 2, 3] {
        asked["items"][at]["state"] = json!("pending");
        asked["items"][at]["machine"] = json!("5f2c9e0d1b7a4e38");
    }
    h.core.route(
        "GET",
        "/api/browser-requests?state=open",
        FakeReply::ok(&asked),
    );
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    h.settle();
}

/// A browser as Core has it once it was made and is not saved yet.
pub(super) fn unsaved() -> Value {
    browser_detail_for(
        DEFAULT_ID,
        "Billing",
        "signing_in",
        "https://billing.example/",
    )
}

/// Access on the new browser's sheet, opened again for the browser of `made`.
pub(super) fn open_sheet(
    cx: &mut gpui::TestAppContext,
    label: &str,
    made: &Value,
) -> AccessHarness {
    let mut h = AccessHarness::open_listed_browser(cx, label, &made.to_string(), &made["browser"]);
    h.visual.simulate_resize(gpui::size(px(1100.0), px(2400.0)));
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            let made = pane.model.as_ref().unwrap().browsers.items[0].clone();
            pane.resume_new(&made, window, cx);
        })
        .unwrap();
    h.settle();
    h
}

/// Press `selector`, which has to be in sight, and draw what that shows without
/// running what it sends, so that Core has not answered yet.
#[track_caller]
fn press(h: &mut AccessHarness, selector: &'static str) {
    press_in(&mut h.visual, selector);
}

#[track_caller]
pub(super) fn press_in(visual: &mut VisualTestContext, selector: &'static str) {
    let position = visual.debug_bounds(selector).expect(selector).center();
    let shown = visual.update(|window, _| window.viewport_size());
    assert!(
        position.x < shown.width && position.y < shown.height,
        "{selector} is out of sight: {position:?} in a window of {shown:?}"
    );
    visual.update(|window, cx| {
        let (button, modifiers) = (gpui::MouseButton::Left, gpui::Modifiers::none());
        let down = gpui::MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        };
        window.dispatch_event(gpui::PlatformInput::MouseDown(down), cx);
        let up = gpui::MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        };
        window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
        window.refresh();
    });
}

/// The changes Core received since `cursor`, by path.
pub(super) fn sent(core: &FakeCore, cursor: usize) -> Vec<String> {
    let requests = core.requests();
    let changes = requests[cursor..].iter().filter(|r| r.method != "GET");
    let mut paths: Vec<String> = changes.map(|r| r.path.clone()).collect();
    paths.sort();
    paths
}

/// The selectable texts drawn within `selector`.
pub(super) fn words_in(h: &mut AccessHarness, selector: &'static str) -> Vec<String> {
    let Some(within) = h.visual.debug_bounds(selector) else {
        return Vec::new();
    };
    h.window
        .read_with(&h.visual, |pane, _| {
            let selection = pane.selection.borrow();
            let texts = selection.texts().into_iter().enumerate();
            texts
                .filter(|(part, _)| {
                    let at = selection.painted_at(*part);
                    at.is_some_and(|at| within.contains(&at.center()))
                })
                .map(|(_, text)| text)
                .collect()
        })
        .unwrap()
}

/// Core gives the browsers of one machine one order at a time and can take
/// minutes for it. Only they wait meanwhile, and say for which.
#[gpui::test]
fn only_the_browsers_of_one_machine_wait_for_each_other(cx: &mut gpui::TestAppContext) {
    let mut h = open_in_use(cx, "orders-by-machine");
    for id in ["instagram", "youtube", "facebook"] {
        h.core.route(
            "DELETE",
            &format!("/api/browsers/{id}/hold"),
            FakeReply::ok(json!({"revocation": "confirmed"})),
        );
    }
    let cursor = h.core.request_cursor();
    press(&mut h, "access-browser-take-back-instagram");
    press(&mut h, "access-browser-take-back-youtube");
    let waits = [
        "access-waits-instagram-Waits for Instagram",
        "access-waits-youtube-Waits for Instagram",
        "access-waits-facebook-Waits for Instagram",
    ]
    .map(|words| h.drawn(words));
    press(&mut h, "access-browser-take-back-facebook");
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.send(
                "access-capability-docker".into(),
                Change::Capability(pane.chosen("worker"), Capability::Docker, true),
                cx,
            );
        })
        .unwrap();
    h.settle();
    assert_eq!(
        (waits, sent(&h.core, cursor)),
        (
            [false, true, false],
            [
                "/api/agents/worker/capabilities/docker",
                "/api/browsers/facebook/hold",
                "/api/browsers/instagram/hold",
            ]
            .map(str::to_owned)
            .to_vec()
        )
    );
    h.finish();
}

/// Whichever answer comes first, each refusal is said at its own browser, its
/// card open or folded, and what an agent's change left to say stays.
#[gpui::test(iterations = 6)]
fn each_refusal_is_said_at_its_own_browser(cx: &mut gpui::TestAppContext) {
    const REVOKING: &str = "Revocation pending.";
    const FIRST: &str = "Instagram is still opening.";
    const SECOND: &str = "Facebook is still opening.";
    let mut h = open_in_use(cx, "orders-refused");
    for (id, words) in [("instagram", FIRST), ("facebook", SECOND)] {
        h.core.enqueue(
            "DELETE",
            &format!("/api/browsers/{id}/hold"),
            FakeReply::refused(409, "conflict", words),
        );
    }
    h.window
        .update(&mut h.visual, |pane, _, _| {
            pane.notice = Some(Notice {
                text: REVOKING.into(),
                refused: false,
                revocation_for: Some("reviewer".into()),
            });
        })
        .unwrap();
    press(&mut h, "access-browser-take-back-instagram");
    press(&mut h, "access-browser-take-back-facebook");
    h.settle();
    let said = [
        "access-refused-instagram",
        "access-refused-facebook",
        "access-notice",
    ]
    .map(|at| words_in(&mut h, at));
    assert_eq!(said, [[FIRST], [SECOND], [REVOKING]]);
    h.finish();
}

/// Another computer can keep the machine at work. Core's words are said at the
/// browser as they are, what was pressed can be pressed again at once, and
/// nothing is sent again by itself.
#[gpui::test]
fn a_machine_busy_elsewhere_is_said_at_the_browser(cx: &mut gpui::TestAppContext) {
    const BUSY: &str =
        "the browsers of its machine are busy with another request: try again shortly";
    const SAID: &str = "access-refused-instagram";
    const HOLD: &str = "/api/browsers/instagram/hold";
    const LIMITS: &str = "/api/browsers/instagram/policies";
    let mut h = open_in_use(cx, "orders-machine-busy");
    for (method, path) in [("DELETE", HOLD), ("PUT", LIMITS)] {
        let busy = FakeReply::refused(503, "unavailable", BUSY);
        h.core.route(method, path, busy);
    }
    let cursor = h.core.request_cursor();
    h.click(TAKE_BACK);
    h.settle();
    assert_eq!(words_in(&mut h, SAID), [BUSY]);
    assert!(h.drawn(TAKE_BACK), "it can be pressed again");
    assert_eq!(sent(&h.core, cursor), [HOLD]);

    let stops = |h: &AccessHarness| {
        h.window
            .read_with(&h.visual, |pane, _| {
                let detail = pane.browsing.detail.as_ref().unwrap();
                detail.policies.stop_before_last_button
            })
            .unwrap()
    };
    let before = stops(&h);
    h.click("access-browser-stop");
    h.settle();
    assert_eq!(words_in(&mut h, SAID), [BUSY]);
    assert_eq!(stops(&h), before);
    assert_eq!(sent(&h.core, cursor), [HOLD, LIMITS]);
    h.finish();
}

/// Core can list a sign-in before it answers its start. Done waits for that
/// answer, which would else bring the ended sign-in back.
#[gpui::test]
fn done_waits_until_its_sign_ins_start_is_answered(cx: &mut gpui::TestAppContext) {
    const START: &str = "/api/browser-sign-ins";
    let mut h = AccessHarness::open_default_browser(cx, "orders-done-early", SIGNING_IN_FIXTURE);
    h.core
        .enqueue("POST", START, FakeReply::raw(201, SIGNING_IN_FIXTURE));
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            let detail = pane.browsing.detail.clone().unwrap();
            let sign_in = detail.sign_in.unwrap();
            pane.sign_in_request(sign_in.request_id.as_deref().unwrap(), cx);
            pane.complete(&sign_in, true, cx);
        })
        .unwrap();
    h.settle();
    assert_eq!(sent(&h.core, cursor), [START]);
    h.finish();
}

/// A sign-in can open minutes after its press. Its card opens over none that
/// the person opened since.
#[gpui::test]
fn a_late_answer_closes_no_card_opened_since(cx: &mut gpui::TestAppContext) {
    let mut h = open_in_use(cx, "orders-late-answer");
    let begun = browser_detail_for(
        "facebook",
        "Facebook",
        "signing_in",
        "https://facebook.com/",
    );
    h.core.enqueue(
        "POST",
        "/api/browser-sign-ins",
        FakeReply::json(201, &begun),
    );
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.sign_in_request("019a7c105c407a108b203c40d5e60001", cx);
            pane.toggle_browser("youtube", cx);
        })
        .unwrap();
    h.settle();
    assert_eq!(sent(&h.core, cursor), ["/api/browser-sign-ins"]);
    let open = h
        .window
        .read_with(&h.visual, |pane, _| pane.browsing.chosen.clone())
        .unwrap();
    assert_eq!(open.as_deref(), Some("youtube"));
    h.finish();
}

/// Core can take two minutes to open a browser's window, and can end without
/// knowing whether its machine did. The first is said from the press on, the
/// second at the browser, which is read again.
#[gpui::test]
fn a_window_says_that_it_opens_and_that_core_does_not_know(cx: &mut gpui::TestAppContext) {
    const OPENS: &str = "/api/browsers/signed-in-browser/window";
    let mut free: Value = serde_json::from_str(DEFAULT_HELD_FIXTURE).unwrap();
    free["browser"]["state"] = json!("given");
    free["browser"]["holder"] = Value::Null;
    free["holder"] = Value::Null;
    let listed = free["browser"].clone();
    let mut h = AccessHarness::open_listed_browser(cx, "orders-window", &free.to_string(), &listed);
    h.visual.simulate_resize(gpui::size(px(1100.0), px(1600.0)));
    draw_window(&mut h.visual);
    h.core.enqueue(
        "POST",
        OPENS,
        FakeReply::refused(
            504,
            "outcome_unknown",
            "The machine did not answer in time.",
        ),
    );
    let cursor = h.core.request_cursor();
    press(&mut h, "access-browser-sign-in");
    let opening = h.drawn("access-browser-opening-signed-in-browser");
    h.settle();
    assert_eq!(sent(&h.core, cursor), [OPENS]);
    let said = words_in(&mut h, "access-refused-signed-in-browser");
    let requests = h.core.requests();
    let mut since = requests.iter().skip_while(|r| r.path != OPENS);
    let read_again = since.any(|r| r.method == "GET" && r.path == DEFAULT_PATH);
    assert_eq!(
        (opening, said, read_again),
        (true, vec![NOT_KNOWN.to_owned()], true)
    );
    h.finish();
}

/// "Add a site" can begin its sign-in without an answer in time. Its line isn't
/// drawn then, so the browser's card says that this is not known.
#[gpui::test]
fn a_site_that_may_be_added_is_said_on_the_card(cx: &mut gpui::TestAppContext) {
    const START: &str = "/api/browser-sign-ins";
    let mut h =
        AccessHarness::open_default_browser(cx, "orders-site-unknown", DEFAULT_HELD_FIXTURE);
    h.visual.simulate_resize(gpui::size(px(1100.0), px(2400.0)));
    h.core.enqueue(
        "POST",
        START,
        FakeReply::refused(
            504,
            "outcome_unknown",
            "The machine did not answer in time.",
        ),
    );
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.open_add_site(DEFAULT_ID, window, cx);
            pane.site_field
                .update(cx, |field, cx| field.set_value("https://example.com/", cx));
        })
        .unwrap();
    // The edit is heard before the press on Sign in.
    h.visual.run_until_parked();
    h.core
        .route("GET", DEFAULT_PATH, FakeReply::raw(200, SIGNING_IN_FIXTURE));
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.add_site(cx))
        .unwrap();
    h.settle();
    assert_eq!(sent(&h.core, cursor), [START]);
    let signing_in = h
        .window
        .read_with(&h.visual, |pane, _| {
            let detail = pane.browsing.detail.as_ref().unwrap();
            detail.sign_in.is_some()
        })
        .unwrap();
    let said = words_in(&mut h, "access-refused-signed-in-browser");
    assert_eq!((signing_in, said), (true, vec![NOT_KNOWN.to_owned()]));
    h.finish();
}

/// A machine's first browser can be listed long after its first "Add a site"
/// got no answer. Its card opens over none that the person opened since, and
/// says so folded.
#[gpui::test]
fn a_first_browser_listed_late_closes_no_card_opened_since(cx: &mut gpui::TestAppContext) {
    const START: &str = "/api/browser-sign-ins";
    let mut h = open_in_use(cx, "orders-first-listed-late");
    h.core.enqueue(
        "POST",
        START,
        FakeReply::refused(
            504,
            "outcome_unknown",
            "The machine did not answer in time.",
        ),
    );
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.open_add_site(browsers::THIS_MACHINE, window, cx);
            pane.site_field
                .update(cx, |field, cx| field.set_value("https://example.com/", cx));
        })
        .unwrap();
    // The edit is heard before the press on Sign in.
    h.visual.run_until_parked();
    let cursor = h.core.request_cursor();
    let machine = h
        .window
        .update(&mut h.visual, |pane, _, cx| {
            pane.add_site(cx);
            pane.toggle_browser("youtube", cx);
            pane.connection.identity().installation_id.clone()
        })
        .unwrap();
    h.settle();
    assert_eq!(sent(&h.core, cursor), [START]);

    let mut first: Value = serde_json::from_str(DEFAULT_HELD_FIXTURE).unwrap();
    first["browser"]["machine"] = json!(machine);
    let mut list: Value = serde_json::from_str(BROWSERS_FIXTURE).unwrap();
    let items = list["items"].as_array_mut().unwrap();
    items.insert(0, first["browser"].clone());
    h.core.route("GET", "/api/browsers", FakeReply::ok(&list));
    h.core.route("GET", DEFAULT_PATH, FakeReply::ok(&first));
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    h.settle();
    let (listed, open) = h
        .window
        .read_with(&h.visual, |pane, _| {
            let items = &pane.model.as_ref().unwrap().browsers.items;
            (items.len(), pane.browsing.chosen.clone())
        })
        .unwrap();
    assert_eq!((listed, open.as_deref()), (4, Some("youtube")));
    let said = words_in(&mut h, "access-refused-signed-in-browser");
    assert_eq!(said, [NOT_KNOWN]);
    h.finish();
}

/// Core declines a request without its machine, which can be at work for
/// minutes. A Decline waits for its own request's Sign in alone, as that waits
/// for it, and nothing else does.
#[gpui::test]
fn a_request_is_declined_while_its_machine_is_at_work(cx: &mut gpui::TestAppContext) {
    const START: &str = "/api/browser-sign-ins";
    let mut h = open_in_use(cx, "orders-decline");
    let declined =
        [1, 3, 4].map(|n| format!("/api/browser-requests/019a7c105c407a108b203c40d5e6000{n}"));
    for path in &declined {
        h.core.route("DELETE", path, FakeReply::raw(204, ""));
    }
    let failed = FakeReply::refused(409, "conflict", "Chrome did not open.");
    h.core.route("POST", START, failed);
    ask_here(&mut h);

    let cursor = h.core.request_cursor();
    press(
        &mut h,
        "access-request-decline-019a7c105c407a108b203c40d5e60001",
    );
    press(
        &mut h,
        "access-request-sign-in-019a7c105c407a108b203c40d5e60001",
    );
    let waits = h.drawn("access-waits-019a7c105c407a108b203c40d5e60003-Waits for docs.example.org");
    press(
        &mut h,
        "access-request-sign-in-019a7c105c407a108b203c40d5e60003",
    );
    press(
        &mut h,
        "access-request-decline-019a7c105c407a108b203c40d5e60003",
    );
    press(
        &mut h,
        "access-request-decline-019a7c105c407a108b203c40d5e60004",
    );
    h.settle();
    let [first, _, last] = declined;
    assert_eq!(
        (waits, sent(&h.core, cursor)),
        (false, vec![first, last, START.to_owned()])
    );
    h.finish();
}

/// Core lists the browser of [`unsaved`] as saved, from another window, which
/// this one has not read yet.
fn save_elsewhere(h: &AccessHarness) {
    let opens = "https://billing.example/";
    let saved = browser_detail_for(DEFAULT_ID, "Billing", "nobody", opens);
    let listed = json!({ "items": [saved["browser"]] });
    h.core.route("GET", "/api/browsers", FakeReply::ok(&listed));
    h.core.route("GET", DEFAULT_PATH, FakeReply::ok(&saved));
}

/// As [`save_elsewhere`], and this window reads it.
fn saved_elsewhere(h: &mut AccessHarness) {
    save_elsewhere(h);
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    h.settle();
}

/// A new browser's sheet stays open while it says what Save waits for. The
/// browser can be saved from another window meanwhile: leaving the sheet keeps
/// it.
#[gpui::test]
fn leaving_a_sheet_keeps_a_browser_saved_elsewhere(cx: &mut gpui::TestAppContext) {
    let mut h = open_sheet(cx, "orders-sheet", &unsaved());
    h.core
        .route("DELETE", DEFAULT_PATH, FakeReply::raw(204, ""));
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            // An agent that is not listed any more.
            let sheet = pane.browsing.new.as_mut().unwrap();
            sheet.chosen.push("gone".into());
            pane.save_new(window, cx);
        })
        .unwrap();
    saved_elsewhere(&mut h);
    let sheet = |h: &AccessHarness| {
        h.window
            .read_with(&h.visual, |pane, _| pane.browsing.new.is_some())
            .unwrap()
    };
    let stayed = sheet(&h);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.key(&Keystroke::parse("escape").unwrap(), window, cx);
        })
        .unwrap();
    h.settle();
    assert_eq!(
        (stayed, sent(&h.core, cursor), sheet(&h)),
        (true, vec![], false)
    );
    h.finish();
}

/// Hidden, Access hears of no change. A browser saved from another computer
/// meanwhile is not deleted by a Discard pressed as soon as Access is in sight,
/// or before it has read again, nor offered for it by a read from before.
#[gpui::test]
fn discard_after_hiding_keeps_a_browser_saved_meanwhile(cx: &mut gpui::TestAppContext) {
    for (label, woken, read_before) in [
        ("orders-hidden-shown", false, false),
        ("orders-hidden-woken", true, false),
        ("orders-hidden-read", true, true),
    ] {
        let made = unsaved();
        let mut h = open_sheet(cx, label, &made);
        h.core
            .route("DELETE", DEFAULT_PATH, FakeReply::raw(204, ""));
        let cursor = h.core.request_cursor();
        // No read or order runs before the test lets it, in `settle`.
        if read_before {
            let listed = json!({ "items": [made["browser"]] });
            h.core
                .enqueue("GET", "/api/browsers", FakeReply::ok(&listed));
            h.core.enqueue("GET", DEFAULT_PATH, FakeReply::ok(&made));
            h.window
                .update(&mut h.visual, |pane, _, cx| pane.read(cx))
                .unwrap();
        }
        h.window
            .read_with(&h.visual, |pane, _| pane.hide())
            .unwrap();
        save_elsewhere(&h);
        let offered = Rc::new(Cell::new(false));
        let seen = offered.clone();
        h.window
            .update(&mut h.visual, |_, _, cx| {
                cx.observe_self(move |pane, _| {
                    let offers = pane.browsing.new.is_some() && !pane.sheet_unread();
                    seen.set(seen.get() || offers);
                })
                .detach();
            })
            .unwrap();
        let discard = |h: &mut AccessHarness| {
            h.window
                .update(&mut h.visual, |pane, window, cx| {
                    pane.cancel_new(window, cx)
                })
                .unwrap();
        };
        // The window wakes its views a frame after it shows them.
        if !woken {
            discard(&mut h);
        }
        h.window
            .update(&mut h.visual, |pane, _, cx| pane.wake(cx))
            .unwrap();
        if woken && !read_before {
            discard(&mut h);
        }
        h.settle();
        let open = h
            .window
            .read_with(&h.visual, |pane, _| pane.browsing.new.is_some())
            .unwrap();
        let found = (sent(&h.core, cursor), offered.get(), open);
        assert_eq!(found, (vec![], false, false), "{label}");
        h.finish();
    }
}

/// Discard deletes only a browser that is not saved yet, which its detail alone
/// tells. A replaced agent drops the detail: until it is read again the sheet
/// stays, rather than close and leave the browser signed in.
#[gpui::test]
fn discard_waits_until_its_browser_is_read_again(cx: &mut gpui::TestAppContext) {
    let mut made = unsaved();
    made["grants"] = json!([{ "agent": "worker" }]);
    let mut h = open_sheet(cx, "orders-sheet-replaced", &made);
    h.core
        .route("DELETE", DEFAULT_PATH, FakeReply::raw(204, ""));
    h.core.route("GET", DEFAULT_PATH, FakeReply::raw(500, "{}"));
    register_again(&h);
    read_again(h.window, &mut h.visual);
    let cursor = h.core.request_cursor();
    let discard = |h: &mut AccessHarness| {
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                pane.cancel_new(window, cx);
            })
            .unwrap();
        h.settle();
        h.window
            .read_with(&h.visual, |pane, _| pane.browsing.new.is_some())
            .unwrap()
    };
    let unread = (discard(&mut h), sent(&h.core, cursor));
    h.core.route("GET", DEFAULT_PATH, FakeReply::ok(&made));
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.browsing.detail.is_some()
    });
    let read = (discard(&mut h), sent(&h.core, cursor));
    assert_eq!(
        (unread, read),
        ((true, vec![]), (false, vec![DEFAULT_PATH.to_owned()]))
    );
    h.finish();
}

/// A Save can take minutes. Refused once the person went on to the agents, it is
/// counted beside Access until the sheet, in sight again, says why. Once the
/// browser was saved from another window, its card says it in the sheet's place.
#[gpui::test]
fn a_sheet_says_its_refusal_once_it_is_in_sight(cx: &mut gpui::TestAppContext) {
    const SAVE: &str = "/api/browsers/signed-in-browser/save";
    const BUSY: &str = "The machine is busy. Try again.";
    let mut h = open_sheet(cx, "orders-sheet-away", &unsaved());
    let busy = FakeReply::refused(409, "conflict", BUSY);
    h.core.route("POST", SAVE, busy);
    let cursor = h.core.request_cursor();
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.save_new(window, cx);
            pane.show(Shown::Agents, window, cx);
        })
        .unwrap();
    h.settle();
    assert_eq!(sent(&h.core, cursor), [SAVE]);
    // What is counted, what is said, and whether the sheet is open.
    let found = |h: &mut AccessHarness| {
        let said = words_in(h, "access-refused-signed-in-browser");
        h.window
            .read_with(&h.visual, |pane, cx| {
                let sheet = pane.browsing.new.is_some();
                (pane.orders.read(cx).unseen(), said, sheet)
            })
            .unwrap()
    };
    let away = found(&mut h);
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.show(Shown::Browsers, window, cx);
        })
        .unwrap();
    h.settle();
    let back = found(&mut h);
    saved_elsewhere(&mut h);
    let why = vec![BUSY.to_owned()];
    assert_eq!(
        [away, back, found(&mut h)],
        [(1, vec![], true), (0, why.clone(), true), (0, why, false)]
    );
    h.finish();
}

/// In the smallest window Access is 370 px wide. What can be done about a
/// browser stays whole within its card, and what it waits for can be read.
#[gpui::test]
fn a_narrow_head_keeps_its_buttons_and_words(cx: &mut gpui::TestAppContext) {
    const WAITS: &str = "access-waits-youtube-Waits for Instagram";
    let mut h = open_in_use(cx, "orders-narrow");
    press(&mut h, TAKE_BACK);
    let whole = h.visual.debug_bounds(WAITS).expect(WAITS).size.width;
    h.visual.simulate_resize(gpui::size(px(370.0), px(2400.0)));
    h.visual.update(|window, _| window.refresh());
    let waits = h.visual.debug_bounds(WAITS).expect(WAITS).size.width;
    let heads: [(&str, &[&str]); 3] = [
        (
            "access-browser-card-instagram",
            &[
                "access-browser-ending-instagram",
                "access-browser-fold-instagram",
            ],
        ),
        (
            "access-browser-card-youtube",
            &[
                WAITS,
                "access-browser-take-back-youtube",
                "access-browser-fold-youtube",
            ],
        ),
        (
            "access-browser-card-facebook",
            &[
                "access-browser-take-back-facebook",
                "access-browser-fold-facebook",
            ],
        ),
    ];
    assert_eq!((cut(&mut h, &heads), waits >= whole), (vec![], true));
    h.finish();
}

/// There an agent's request can be read and answered too, and a site added.
#[gpui::test]
fn a_narrow_request_can_be_read_and_answered(cx: &mut gpui::TestAppContext) {
    const ASKS: &str = "access-request-asks-019a7c105c407a108b203c40d5e60001";
    const WAITS: &str = "access-waits-019a7c105c407a108b203c40d5e60001-Waits for Instagram";
    let mut h = open_in_use(cx, "orders-narrow-request");
    ask_here(&mut h);
    press(&mut h, TAKE_BACK);
    let whole = h.visual.debug_bounds(WAITS).expect(WAITS).size.width;
    h.window
        .update(&mut h.visual, |pane, window, cx| {
            pane.open_add_site(THIS_MACHINE, window, cx);
        })
        .unwrap();
    h.visual.simulate_resize(gpui::size(px(370.0), px(2400.0)));
    h.visual.update(|window, _| window.refresh());
    let [asks, waits] = [ASKS, WAITS].map(|part| {
        let at = h.visual.debug_bounds(part).expect(part);
        at.size.width
    });
    let read = asks >= px(tokens().size.access_label) && waits >= whole;
    let cards: [(&str, &[&str]); 2] = [
        (
            "access-browser-requests",
            &[
                WAITS,
                "access-request-sign-in-019a7c105c407a108b203c40d5e60001",
                "access-request-decline-019a7c105c407a108b203c40d5e60001",
            ],
        ),
        ("access-browser-first-site", &["access-browser-add-site-go"]),
    ];
    assert_eq!((cut(&mut h, &cards), read), (vec![], true));
    h.finish();
}

/// There the new browser's sheet keeps its buttons too. Core has no name for a
/// machine that left the profile, and its ID stays within each card as well.
#[gpui::test]
fn a_narrow_sheet_keeps_its_buttons_and_machine(cx: &mut gpui::TestAppContext) {
    // The machine's default browser is listed below the sheet, and an agent
    // asks for a site there.
    let mut listed: Value = serde_json::from_str(DEFAULT_HELD_FIXTURE).unwrap();
    listed["browser"]["id"] = json!("other");
    listed["browser"]["state"] = json!("signed_out");
    listed["browser"]["holder"] = Value::Null;
    listed["browser"]["machine_name"] = Value::Null;
    let mut made = unsaved();
    made["browser"]["machine"] = listed["browser"]["machine"].clone();
    made["browser"]["machine_name"] = Value::Null;
    let mut h = open_sheet(cx, "orders-narrow-sheet", &made);
    let list = json!({ "items": [made["browser"], listed["browser"]] });
    h.core.route("GET", "/api/browsers", FakeReply::ok(&list));
    h.core
        .route("GET", "/api/browsers/other", FakeReply::ok(&listed));
    h.window
        .update(&mut h.visual, |pane, _, cx| pane.read(cx))
        .unwrap();
    h.settle();
    h.visual.simulate_resize(gpui::size(px(370.0), px(2400.0)));
    h.visual.update(|window, _| window.refresh());
    let cards: [(&str, &[&str]); 3] = [
        (
            "access-browser-new-sheet",
            &[
                "access-machine-signed-in-browser",
                "access-browser-rename",
                "access-browser-show",
            ],
        ),
        ("access-browser-card-other", &["access-machine-other"]),
        (
            "access-browser-requests",
            &["access-machine-019a7c105c407a108b203c40d5e60001"],
        ),
    ];
    assert_eq!(cut(&mut h, &cards), Vec::<&str>::new());
    h.finish();
}

/// There a sign-in's title can be read to its end, too.
#[gpui::test]
fn a_narrow_sign_in_keeps_its_title(cx: &mut gpui::TestAppContext) {
    let mut closed: Value = serde_json::from_str(SIGNING_IN_FIXTURE).unwrap();
    closed["sign_in"]["state"] = json!("window_closed");
    let mut h =
        AccessHarness::open_default_browser(cx, "orders-narrow-sign-in", &closed.to_string());
    h.visual.simulate_resize(gpui::size(px(370.0), px(2400.0)));
    h.visual.update(|window, _| window.refresh());
    let card: [(&str, &[&str]); 1] = [(
        "access-browser-card-signed-in-browser",
        &["access-sign-in-title"],
    )];
    assert_eq!(cut(&mut h, &card), Vec::<&str>::new());
    h.finish();
}

/// The parts of `cards` that run out of their card at a side.
fn cut(h: &mut AccessHarness, cards: &[(&'static str, &[&'static str])]) -> Vec<&'static str> {
    let mut cut = Vec::new();
    for &(card, parts) in cards {
        let card = h.visual.debug_bounds(card).expect(card);
        for &part in parts {
            let at = h.visual.debug_bounds(part).expect(part);
            if at.left() < card.left() || at.right() > card.right() {
                cut.push(part);
            }
        }
    }
    cut
}

/// Saving a browser gives it to agents, and the list says so.
#[gpui::test]
fn an_order_outdates_the_list_of_agents_without_access(cx: &mut gpui::TestAppContext) {
    let mut h = open_in_use(cx, "order-outlives-access");
    let (live, orders, connection) = h
        .window
        .read_with(&h.visual, |pane, _| {
            (
                pane.agents.clone(),
                pane.orders.clone(),
                pane.connection.clone(),
            )
        })
        .unwrap();
    h.visible.set(false);
    close_window(&mut h.visual, h.window);
    let before = live.listing_cutoff();
    let change = BrowserChange::Check("instagram".into());
    let sent = cx.update(|cx| {
        orders.update(cx, |orders, cx| {
            orders.order(connection, "here".into(), "Instagram".into(), change, cx)
        })
    });
    assert!(sent.is_some());
    let deadline = std::time::Instant::now() + TEST_TIMEOUT;
    while live.listing_cutoff() <= before {
        assert!(std::time::Instant::now() < deadline, "the order's answer");
        std::thread::yield_now();
        cx.run_until_parked();
    }
}

/// Who was replaced before Access opened is not known in it.
#[gpui::test]
fn an_answer_to_an_order_from_before_access_waits_for_a_read(cx: &mut gpui::TestAppContext) {
    let mut h = open_in_use(cx, "order-before-access");
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            let detail = pane.browsing.detail.clone().unwrap();
            let change = BrowserChange::Check(detail.browser.id.clone());
            pane.browsed(&change, 0, None, detail.clone(), cx);
            assert!(!pane.browsing.detail_fresh);
            pane.browsed(&change, crate::roster::next_read_seq(), None, detail, cx);
            assert!(pane.browsing.detail_fresh);
        })
        .unwrap();
    h.finish();
}

/// Core confirmed the sign-in's end, even if who may use the browser since has
/// to be read again.
#[gpui::test]
fn a_confirmed_done_ends_its_sign_in_before_the_card_is_read(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_default_browser(cx, "done-doubted", SIGNING_IN_FIXTURE);
    h.core.route("GET", DEFAULT_PATH, FakeReply::raw(500, "{}"));
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            let sign_in = pane.browsing.detail.as_ref().unwrap().sign_in.clone();
            let done = Settled {
                number: u64::MAX,
                // Before the first list: who was replaced since is not known.
                asked: 0,
                change: BrowserChange::Complete(sign_in.unwrap(), Complete::default()),
                result: Ok(Some(serde_json::from_str(DEFAULT_HELD_FIXTURE).unwrap())),
            };
            pane.settled(&done, cx);
            let detail = pane.browsing.detail.as_ref().unwrap();
            assert!(!pane.browsing.detail_fresh);
            assert!(detail.sign_in.is_none());
        })
        .unwrap();
    h.finish();
}
