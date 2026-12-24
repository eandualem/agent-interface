//! A browser an agent holds, given to the person for a while and back: the
//! open view of it, Waiting on You, and both ways it can end.
//!
//! Fixture: `crates/roster/src/profiles/browsers/fixtures/browser-default-held.json`

use std::{
    thread,
    time::{Duration, Instant},
};

use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, WindowHandle, px};
use serde_json::{Value, json};

use agent_interface_roster::profiles::browsers::Detail;

use super::{
    SCENARIO_TIMEOUT, close_browser, open_bound_browser, route_default_core, wait_for_request,
    wait_until,
};
use crate::desktop::{
    Browser,
    design::tokens,
    held_browsers::following::Pause,
    quick::Quick,
    settings,
    tests::{FakeCore, FakeReply, draws},
    views::WatchBrowser,
};

const HELD: &str =
    include_str!("../../../../roster/src/profiles/browsers/fixtures/browser-default-held.json");
const AGENTS: &str = include_str!("../../../../roster/src/profiles/access/fixtures/agents.json");
/// The browser's ID in the fixture.
const ID: &str = "signed-in-browser";
const DETAIL: &str = "/api/browsers/signed-in-browser";
const TAKE: &str = "/api/browsers/signed-in-browser/handover";
const DONE: &str = "/api/browsers/signed-in-browser/handover/done";
/// Since when the agent asks, and since when the person has the window.
const ASKED: &str = "2026-11-27T10:14:00Z";
const TAKEN: &str = "2026-11-27T10:15:00.5Z";

/// Where `selector` is drawn, once it is.
#[track_caller]
fn drawn(vcx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        vcx.run_until_parked();
        vcx.refresh().expect("draw the window");
        vcx.run_until_parked();
        if let Some(bounds) = vcx.debug_bounds(selector) {
            return bounds;
        }
        assert!(Instant::now() < deadline, "{selector} is not drawn");
        thread::yield_now();
    }
}

#[track_caller]
fn press(vcx: &mut VisualTestContext, selector: &'static str) {
    let button = drawn(vcx, selector);
    vcx.simulate_click(button.center(), Modifiers::none());
}

/// Endpoints on this machine, one for each of `tokens`, where nothing listens:
/// a view made for one finds its browser gone.
fn dead<const N: usize>(tokens: [&str; N]) -> [String; N] {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a free loopback port")
        .port();
    tokens.map(|token| format!("ws://127.0.0.1:{port}/devtools/browser/{token}"))
}

/// A browser whose one page is live, at the endpoint given: it draws a wide
/// picture at each start of the screencast. With it what the page hears, by the
/// count of quick clicks: each press and release, and, as `drawn`, that a view
/// drew a picture.
#[cfg(debug_assertions)]
fn live_page() -> (String, std::sync::mpsc::Receiver<(String, u64)>) {
    use base64::Engine as _;
    use tungstenite::Message;

    let picture = |format| {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(160, 80)
            .write_to(&mut bytes, format)
            .expect("encode a picture");
        base64::engine::general_purpose::STANDARD.encode(bytes.into_inner())
    };
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let port = listener.local_addr().expect("its port").port();
    let (tell, heard) = std::sync::mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let Ok(mut socket) = tungstenite::accept(stream) else {
                continue;
            };
            while let Ok(message) = socket.read() {
                let Message::Text(text) = message else {
                    continue;
                };
                let asked: Value = serde_json::from_str(&text).expect("a request");
                let params = &asked["params"];
                let answer = |result: Value| json!({ "id": asked["id"], "result": result });
                let sent = match asked["method"].as_str().unwrap_or_default() {
                    "Target.getTargets" => {
                        answer(json!({ "targetInfos": [{ "targetId": "PAGE", "type": "page" }] }))
                    }
                    "Target.attachToTarget" => answer(json!({ "sessionId": "S" })),
                    "Page.startScreencast" => {
                        let data = picture(if params["format"] == "png" {
                            image::ImageFormat::Png
                        } else {
                            image::ImageFormat::Jpeg
                        });
                        json!({
                            "method": "Page.screencastFrame",
                            "sessionId": "S",
                            "params": { "data": data, "sessionId": 1, "metadata": {} },
                        })
                    }
                    "Page.screencastFrameAck" => {
                        let _ = tell.send(("drawn".to_owned(), 0));
                        continue;
                    }
                    "Input.dispatchMouseEvent" => {
                        let kind = params["type"].as_str().unwrap_or_default();
                        if let Some(clicks @ 1..) = params["clickCount"].as_u64() {
                            let _ = tell.send((kind.to_owned(), clicks));
                        }
                        let mut answer = answer(json!({}));
                        answer["sessionId"] = json!("S");
                        answer
                    }
                    _ => continue,
                };
                let _ = socket.send(Message::text(sent.to_string()));
            }
        }
    });
    (
        format!("ws://127.0.0.1:{port}/devtools/browser/live"),
        heard,
    )
}

/// The service with one agent, the worker, on this machine, which holds the
/// signed-in browser there; and the hold's detail, as it runs.
fn core_with_hold(label: &str) -> (FakeCore, Value) {
    let core = FakeCore::start_listing(label, &["browser_handover_v1"]);
    route_default_core(&core);
    let machine = core.connection().identity().installation_id.clone();
    let mut agents: Value = serde_json::from_str(AGENTS).expect("parse agents");
    let mut worker = agents["items"][0].clone();
    worker["name"] = json!("worker");
    worker["machine"]["id"] = json!(machine);
    agents["items"] = json!([worker]);
    core.route("GET", "/api/agents", FakeReply::ok(&agents));
    core.route(
        "GET",
        "/api/browser-requests?state=open",
        FakeReply::ok(json!({ "items": [] })),
    );
    let mut held: Value = serde_json::from_str(HELD).expect("parse the held browser");
    held["browser"]["machine"] = json!(machine);
    held["browser"]["holder"]["agent"] = json!("worker");
    held["holder"]["agent"] = json!("worker");
    (core, held)
}

/// `held` with its handover in `state`, and its browser at `devtools`.
fn hold(held: &Value, state: Option<&str>, devtools: Option<&str>) -> Value {
    let mut held = held.clone();
    // The person's turn has a start of its own.
    let handover = state.map(|state| {
        let since = if state == "asked" { ASKED } else { TAKEN };
        json!({ "state": state, "since": since })
    });
    if let Some(handover) = handover {
        held["browser"]["holder"]["handover"] = handover.clone();
        held["holder"]["handover"] = handover;
        // Only the detail says why.
        held["holder"]["handover_reason"] = json!("The site shows a robot check.");
    }
    held["devtools"] = json!(devtools);
    held
}

/// Answer reads with `held` and `others`, holds elsewhere, from now on.
fn route(core: &FakeCore, held: &Value, others: &[&Value]) {
    let listed: Vec<&Value> = [&held["browser"]]
        .into_iter()
        .chain(others.iter().copied())
        .collect();
    core.route(
        "GET",
        "/api/browsers",
        FakeReply::ok(json!({ "items": listed })),
    );
    core.route("GET", DETAIL, FakeReply::ok(held));
}

/// How often the held list was read.
fn lists(core: &FakeCore) -> usize {
    let asked = core.requests();
    let lists = asked.iter().filter(|asked| asked.path == "/api/browsers");
    lists.count()
}

/// Until the window has drawn nothing for a while, though it was not asked to
/// refresh, which would draw everything.
#[track_caller]
fn settle(vcx: &mut VisualTestContext, window: WindowHandle<Browser>) {
    let browser = window.entity(vcx).expect("the window").entity_id();
    let deadline = Instant::now() + SCENARIO_TIMEOUT;
    let (mut before, mut quiet) = (draws(browser), Instant::now());
    while quiet.elapsed() < Duration::from_millis(300) {
        assert!(Instant::now() < deadline, "the window never came to rest");
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.simulate_next_frame(cx);
        });
        vcx.run_until_parked();
        let now = draws(browser);
        if now != before {
            (before, quiet) = (now, Instant::now());
        }
        thread::yield_now();
    }
}

/// Tell the app that the hold changed.
fn tell(core: &FakeCore, held: &Value) {
    core.push_event(
        "browser.changed",
        &json!({
            "id": ID,
            "machine": held["browser"]["machine"],
            "change": "holder",
            "browser": held["browser"],
        }),
    );
}

/// The person takes the window of a browser its agent holds from the open
/// view, and gives it back there. The view rests meanwhile, says who it waits
/// for, and goes on by itself at the new endpoint once the agent does. When
/// the agent lets the browser go instead, it ends as ever.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_view_waits_while_the_person_has_the_window_and_goes_on_after(cx: &mut TestAppContext) {
    let (core, held) = core_with_hold("handover-view");
    core.enable_peer_stream();
    let [first, second] = dead(["first", "second"]);
    route(&core, &hold(&held, None, Some(&first)), &[]);

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.held_browsers(cx).len() == 1
    });
    let key = format!("named-browser:{}/{ID}", core.profile_id());
    let since = held["holder"]["since"].as_str().unwrap();
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_held_browser(ID, since, None, None, window, cx);
        })
        .expect("open the held browser");
    let at = |vcx: &mut VisualTestContext, endpoint: &str, ended: bool| {
        wait_until(vcx, window, |browser, _| {
            browser.watched_browsers.get(&key).is_some_and(|watched| {
                (watched.endpoint.as_str(), watched.ended) == (endpoint, ended)
            })
        });
    };
    at(&mut vcx, &first, false);
    let space = window
        .read_with(&vcx, |browser, _| {
            browser.layout.as_ref().unwrap().model().selected.clone()
        })
        .expect("the workspace");
    let needs_you = |vcx: &mut VisualTestContext, needs: bool| {
        wait_until(vcx, window, |browser, cx| {
            browser.workspace_slot_needs_you_for_test(&space, cx) == needs
        });
    };
    needs_you(&mut vcx, false);

    // The agent asks, and the person takes the window.
    let asked = hold(&held, Some("asked"), Some(&first));
    route(&core, &asked, &[]);
    tell(&core, &asked);
    drawn(&mut vcx, "browser-take-window");
    needs_you(&mut vcx, true);
    let taken = hold(&held, Some("with_person"), None);
    core.route("POST", TAKE, FakeReply::ok(&taken));
    route(&core, &taken, &[]);
    let cursor = core.request_cursor();
    press(&mut vcx, "browser-take-window");
    let sent = wait_for_request(&core, &mut vcx, cursor, "POST", TAKE);
    assert_eq!(sent.json(), json!({ "expected_holder_since": since }));
    drawn(&mut vcx, "browser-give-back");
    needs_you(&mut vcx, true);

    // Done: the browser runs again only once the agent goes on.
    let given = hold(&held, None, None);
    core.route("POST", DONE, FakeReply::ok(&given));
    route(&core, &given, &[]);
    let cursor = core.request_cursor();
    press(&mut vcx, "browser-give-back");
    let sent = wait_for_request(&core, &mut vcx, cursor, "POST", DONE);
    assert_eq!(sent.json(), json!({ "expected_handover_since": TAKEN }));
    drawn(&mut vcx, "browser-waits-for-agent");
    assert!(vcx.debug_bounds("browser-give-back").is_none());
    needs_you(&mut vcx, false);
    at(&mut vcx, &first, false);

    let again = hold(&held, None, Some(&second));
    route(&core, &again, &[]);
    tell(&core, &again);
    at(&mut vcx, &second, false);
    vcx.refresh().expect("draw the view");
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("browser-waits-for-agent").is_none());

    // Not asked, the header offers it, and says what is lost before the press
    // that takes the window.
    press(&mut vcx, "browser-offer-window");
    drawn(&mut vcx, "browser-take-window");
    let asked = core.requests();
    let taken_times = asked
        .iter()
        .filter(|request| (request.method.as_str(), request.path.as_str()) == ("POST", TAKE))
        .count();
    assert_eq!(taken_times, 1, "the offer alone takes nothing");

    // Taken elsewhere, as in another window; then the hold ends.
    route(&core, &taken, &[]);
    tell(&core, &taken);
    drawn(&mut vcx, "browser-give-back");
    let mut free = held.clone();
    free["browser"]["holder"] = Value::Null;
    free["holder"] = Value::Null;
    route(&core, &free, &[]);
    tell(&core, &free);
    at(&mut vcx, &second, true);
    vcx.refresh().expect("draw the view");
    vcx.run_until_parked();
    assert!(vcx.debug_bounds("browser-give-back").is_none());
    needs_you(&mut vcx, false);

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}

/// Two quick presses on Take over are both the button's: the notice it opens
/// stands, and the pane does not expand, as it does under the header's free
/// part.
#[cfg(debug_assertions)]
#[gpui::test]
fn two_quick_presses_on_take_over_do_not_expand_the_pane(cx: &mut TestAppContext) {
    use super::{is_expanded, press as press_at, split_current_pane};
    use agent_interface_model::Direction;

    let (core, held) = core_with_hold("handover-presses");
    let [endpoint] = dead(["only"]);
    route(&core, &hold(&held, None, Some(&endpoint)), &[]);
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.held_browsers(cx).len() == 1
    });
    split_current_pane(window, &mut vcx, Direction::Right, true);
    let since = held["holder"]["since"].as_str().unwrap();
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_held_browser(ID, since, None, None, window, cx);
        })
        .expect("open the held browser");
    drawn(&mut vcx, "browser-offer-window");
    settle(&mut vcx, window);
    let button = drawn(&mut vcx, "browser-offer-window").center();
    // The second press meets what is drawn after the first: the notice.
    let notice = |vcx: &mut VisualTestContext| {
        vcx.update(|window, _| window.refresh());
        vcx.debug_bounds("browser-take-window").is_some()
    };
    assert!(!notice(&mut vcx) && !is_expanded(window, &vcx));
    press_at(&mut vcx, button, 1);
    assert!(notice(&mut vcx), "the first press opens the notice");
    press_at(&mut vcx, button, 2);
    assert!(!is_expanded(window, &vcx), "the second expands the pane");
    assert!(notice(&mut vcx), "the notice stands");

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}

/// The first press on Not now takes the notice away, and the page moves up under
/// the pointer. The quick presses after it are no click in the page: it hears
/// none of them, and the view does not take the keyboard. Real quick clicks
/// there reach the page whole.
#[cfg(debug_assertions)]
#[gpui::test]
fn quick_presses_on_not_now_never_reach_the_page(cx: &mut TestAppContext) {
    use super::press as press_at;

    let (core, held) = core_with_hold("handover-not-now");
    let (endpoint, heard) = live_page();
    route(&core, &hold(&held, None, Some(&endpoint)), &[]);
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.held_browsers(cx).len() == 1
    });
    let since = held["holder"]["since"].as_str().unwrap();
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_held_browser(ID, since, None, None, window, cx);
        })
        .expect("open the held browser");
    wait_until(&mut vcx, window, |_, _| {
        heard.try_iter().any(|(kind, _)| kind == "drawn")
    });
    // What the page heard since, up to the release of the `last` quick click.
    let hears = |last: u64| {
        let mut clicks = Vec::new();
        loop {
            let (kind, count) = heard
                .recv_timeout(Duration::from_secs(5))
                .expect("the page hears the click");
            if kind != "drawn" {
                clicks.push((kind, count));
            }
            if clicks.last() == Some(&("mouseReleased".to_owned(), last)) {
                return clicks;
            }
        }
    };
    let clicks = |counts: std::ops::RangeInclusive<u64>| -> Vec<(String, u64)> {
        counts
            .flat_map(|count| ["mousePressed", "mouseReleased"].map(|kind| (kind.into(), count)))
            .collect()
    };

    // The page has had a click of its own before.
    let offer = drawn(&mut vcx, "browser-offer-window").center();
    press_at(&mut vcx, offer + gpui::point(px(0.), px(200.)), 1);
    assert_eq!(hears(1), clicks(1..=1));

    press_at(&mut vcx, offer, 1);
    let not_now = drawn(&mut vcx, "browser-put-away").center();
    let typing = [1, 2, 3].map(|count| {
        press_at(&mut vcx, not_now, count);
        assert!(vcx.debug_bounds("browser-put-away").is_none());
        window
            .update(&mut vcx, |browser, window, cx| {
                let mut views = browser.browser_views.values();
                views.any(|view| view.read(cx).has_focus(window))
            })
            .expect("read the view")
    });
    // The page does lie there now: a click of its own is the next it hears.
    press_at(&mut vcx, not_now, 1);
    assert_eq!(
        (hears(1), typing),
        (clicks(1..=1), [false; 3]),
        "a quick press on Not now went to the page"
    );
    press_at(&mut vcx, not_now, 2);
    press_at(&mut vcx, not_now, 3);
    assert_eq!(hears(3), clicks(2..=3));

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}

/// The buttons in a view's header lie within it: a taller one is cut at both
/// edges.
#[cfg(debug_assertions)]
#[gpui::test]
fn the_buttons_of_a_views_header_lie_within_it(cx: &mut TestAppContext) {
    use crate::desktop::browser_view::{BrowserView, Shapes};

    let (core, held) = core_with_hold("handover-header");
    let [endpoint] = dead(["only"]);
    route(&core, &hold(&held, None, Some(&endpoint)), &[]);
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.held_browsers(cx).len() == 1
    });
    let since = held["holder"]["since"].as_str().unwrap();
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_held_browser(ID, since, None, None, window, cx);
        })
        .expect("open the held browser");
    // A view of an agent's own session has the other button.
    let own = cx
        .add_window(|_, cx| BrowserView::new("worker".into(), None, Shapes::default(), cx))
        .into();
    let mut own = VisualTestContext::from_window(own, cx);
    let cut = |vcx: &mut VisualTestContext, selector| {
        let button = drawn(vcx, selector);
        let header = drawn(vcx, "browser-header");
        let within = button.top() >= header.top() && button.bottom() <= header.bottom();
        (!within).then_some(selector)
    };
    assert_eq!(
        [
            cut(&mut vcx, "browser-offer-window"),
            cut(&mut own, "browser-open-worker"),
        ],
        [None, None],
        "cut by its header"
    );

    own.update(|window, _| window.remove_window());
    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}

/// A window the machine refuses to open changes nothing: the view says why and
/// goes on with the page the person chose. Nor does a reading of the browser
/// stop it that answers after a later one.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_refused_window_leaves_the_view_on_its_page(cx: &mut TestAppContext) {
    let (core, mut held) = core_with_hold("handover-refused");
    core.enable_peer_stream();
    held["pages"] = json!([
        { "id": "P1", "url": "https://example.com/", "title": "Example" },
        { "id": "P2", "url": "https://mail.example.com/inbox", "title": "" },
    ]);
    let [endpoint] = dead(["only"]);
    let runs = hold(&held, None, Some(&endpoint));
    route(&core, &runs, &[]);

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.held_browsers(cx).len() == 1
    });
    let key = format!("named-browser:{}/{ID}", core.profile_id());
    let since = held["holder"]["since"].as_str().unwrap();
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_held_browser(ID, since, None, Some("P2"), window, cx);
        })
        .expect("open a page of the held browser");
    let on_its_page = |browser: &Browser| {
        browser.watched_browsers.get(&key).is_some_and(|watched| {
            (watched.target.as_deref(), watched.strict) == (Some("P2"), true)
                && watched.endpoint == endpoint
                && !watched.ended
        })
    };
    wait_until(&mut vcx, window, |browser, _| on_its_page(browser));

    core.enqueue(
        "POST",
        TAKE,
        FakeReply::refused(409, "no_screen", "This machine has no screen."),
    );
    let cursor = core.request_cursor();
    press(&mut vcx, "browser-offer-window");
    press(&mut vcx, "browser-take-window");
    wait_for_request(&core, &mut vcx, cursor, "POST", TAKE);
    let goes_on = |browser: &Browser, _: &gpui::App| browser.paused(&key).is_none();
    wait_until(&mut vcx, window, goes_on);
    drawn(&mut vcx, "browser-window-refused");
    drawn(&mut vcx, "browser-take-window");
    window
        .read_with(&vcx, |browser, _| assert!(on_its_page(browser)))
        .expect("read the watched browser");
    let taken = core.requests()[cursor..]
        .iter()
        .filter(|request| request.method == "POST")
        .count();
    assert_eq!(taken, 1, "sent once for a press");

    // It rests, is read once more and goes on; what an earlier reading says
    // comes last.
    let early = window
        .update(&mut vcx, |browser, _, cx| {
            browser.pause(&key, Pause::Waiting, cx);
            browser.last_ask()
        })
        .expect("rest the view");
    tell(&core, &runs);
    wait_until(&mut vcx, window, goes_on);
    wait_until(&mut vcx, window, |browser, cx| {
        let mut views = browser.browser_views.values();
        views.any(|view| view.read(cx).unreachable())
    });
    let mut answered = |ask: Option<u64>| {
        window
            .update(&mut vcx, |browser, _, cx| {
                let stopped: Detail = serde_json::from_value(hold(&held, None, None)).unwrap();
                let (_, requests) = browser.held_requests().expect("its source");
                let ask = ask.unwrap_or(browser.last_ask());
                let of = (ID.to_owned(), since.to_owned());
                browser.followed(&key, &of, ask, Ok(stopped), &requests, cx);
                browser.paused(&key)
            })
            .expect("answer a reading")
    };
    assert_eq!(answered(Some(early)), None);
    // The latest reading does count. The browser stopped, so the view waits
    // for the agent, still with why no window opened and the button for it.
    assert_eq!(answered(None), Some(Pause::Waiting));
    drawn(&mut vcx, "browser-waits-for-agent");
    drawn(&mut vcx, "browser-window-refused");
    drawn(&mut vcx, "browser-take-window");

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}

/// A view whose browser goes away looks for it by itself: the window is at
/// rest by then, and nothing else tells the app or draws it.
#[gpui::test]
fn a_view_that_cannot_reach_its_browser_finds_where_it_runs(cx: &mut TestAppContext) {
    // Without a stream of events the held list is read once.
    let (core, held) = core_with_hold("handover-lost");
    let [runs] = dead(["runs"]);
    route(&core, &hold(&held, None, Some(&runs)), &[]);
    // The system takes the view's connection here, and nothing answers on it:
    // the view connects until this is dropped, for two seconds at most.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    let port = silent.local_addr().expect("its port").port();
    let gone = format!("ws://127.0.0.1:{port}/devtools/browser/gone");
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.held_browsers(cx).len() == 1
    });
    settle(&mut vcx, window);
    let read = lists(&core);

    let watch = WatchBrowser {
        id: ID.to_owned(),
        name: "Signed-in browser".to_owned(),
        endpoint: gone.clone(),
        session: None,
        since: held["holder"]["since"].as_str().map(str::to_owned),
        pages: None,
        target: None,
    };
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.watch_browser(core.profile_id(), &watch, window, cx);
        })
        .expect("watch the held browser");
    settle(&mut vcx, window);
    // Where the browser is watched, and whether each view of it lost it.
    let key = format!("named-browser:{}/{ID}", core.profile_id());
    let stands = |vcx: &VisualTestContext| {
        window
            .read_with(vcx, |browser, cx| {
                let at = browser.watched_browsers.get(&key);
                let views = browser.browser_views.values();
                let lost: Vec<bool> = views.map(|view| view.read(cx).unreachable()).collect();
                (at.map(|watched| watched.endpoint.clone()), lost)
            })
            .expect("read the watched browser")
    };
    assert_eq!(stands(&vcx), (Some(gone), vec![false]), "it still connects");

    drop(silent);
    let deadline = Instant::now() + SCENARIO_TIMEOUT;
    loop {
        // Nothing else: this draws only what the app itself asks to draw.
        vcx.run_until_parked();
        let (at, lost) = stands(&vcx);
        if at.as_ref() == Some(&runs) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "still at {at:?}, out of reach: {lost:?}"
        );
        thread::yield_now();
    }
    assert_eq!(lists(&core), read, "no other read of the list helped");

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}

/// The person opens a browser whose view is live, and is answered with how it
/// stood before the agent went on. The view rests for that only until the
/// browser's record is read again, with no event and no new list.
#[gpui::test]
fn an_opening_with_an_older_answer_does_not_leave_the_view_at_rest(cx: &mut TestAppContext) {
    // Without a stream of events the held list is read once.
    let (core, held) = core_with_hold("handover-late-opening");
    let [endpoint] = dead(["only"]);
    route(&core, &hold(&held, None, Some(&endpoint)), &[]);
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.held_browsers(cx).len() == 1
    });
    let key = format!("named-browser:{}/{ID}", core.profile_id());
    let since = held["holder"]["since"].as_str().unwrap();
    let open = |vcx: &mut VisualTestContext| {
        window
            .update(vcx, |browser, window, cx| {
                browser.open_held_browser(ID, since, None, None, window, cx);
            })
            .expect("open the held browser");
    };
    // The view has a stream, and its record was read later than as `asked`.
    let goes_on = |browser: &Browser, cx: &gpui::App, asked: u64| {
        let mut views = browser.browser_views.values();
        browser.paused(&key).is_none()
            && browser.last_ask() > asked
            && views.any(|view| view.read(cx).unreachable())
    };
    // Nothing listens at the endpoint, so the list's one reading is used up.
    open(&mut vcx);
    wait_until(&mut vcx, window, |browser, cx| goes_on(browser, cx, 0));
    // No other read of the record is left to take the older answer.
    settle(&mut vcx, window);
    let asked = window
        .read_with(&vcx, |browser, _| browser.last_ask())
        .expect("the last reading");
    let read = lists(&core);

    core.enqueue("GET", DETAIL, FakeReply::ok(hold(&held, None, None)));
    open(&mut vcx);
    wait_until(&mut vcx, window, |browser, cx| goes_on(browser, cx, asked));
    assert_eq!(lists(&core), read, "no other read of the list helped");

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}

/// An agent that asks for the person's help with its browser waits on them:
/// one here is answered there, a refusal is said where it was pressed, and one
/// on another machine says where to answer it.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn an_agent_that_asks_for_the_person_waits_on_them(cx: &mut TestAppContext) {
    let (core, held) = core_with_hold("handover-waiting");
    core.enable_peer_stream();
    let asked = hold(&held, Some("asked"), None);
    let mut away = asked["browser"].clone();
    away["id"] = json!("studio");
    away["name"] = json!("Studio");
    away["machine"] = json!("machine-elsewhere");
    away["machine_name"] = json!("build-box");
    route(&core, &asked, &[&away]);
    let mut studio = asked.clone();
    studio["browser"] = away.clone();
    core.route("GET", "/api/browsers/studio", FakeReply::ok(&studio));

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.held_browsers(cx).len() == 2
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Decisions, window, cx);
        })
        .expect("open Waiting on You");
    drawn(&mut vcx, "handover-card-studio");
    drawn(&mut vcx, "handover-take-signed-in-browser");
    assert!(vcx.debug_bounds("handover-take-studio").is_none());
    assert!(vcx.debug_bounds("waiting-none").is_none());

    // Without a screen the machine refuses, and nothing changes.
    core.enqueue(
        "POST",
        TAKE,
        FakeReply::refused(409, "no_screen", "This machine has no screen."),
    );
    let cursor = core.request_cursor();
    press(&mut vcx, "handover-take-signed-in-browser");
    wait_for_request(&core, &mut vcx, cursor, "POST", TAKE);
    drawn(&mut vcx, "handover-refused-signed-in-browser");

    let taken = hold(&held, Some("with_person"), None);
    core.route("POST", TAKE, FakeReply::ok(&taken));
    route(&core, &taken, &[&away]);
    press(&mut vcx, "handover-take-signed-in-browser");
    drawn(&mut vcx, "handover-done-signed-in-browser");
    assert!(
        vcx.debug_bounds("handover-refused-signed-in-browser")
            .is_none()
    );
    let given = hold(&held, None, None);
    core.route("POST", DONE, FakeReply::ok(&given));
    route(&core, &given, &[]);
    press(&mut vcx, "handover-done-signed-in-browser");
    drawn(&mut vcx, "waiting-none");

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}

/// The heading over the agents counts one that asks for the person with a
/// browser it holds, here or elsewhere, whatever its own state, and once. The
/// person who has the window is waited for no longer.
#[cfg(debug_assertions)]
#[gpui::test]
fn the_agents_heading_counts_an_agent_that_asks_with_its_browser(cx: &mut TestAppContext) {
    let (core, held) = core_with_hold("handover-heading");
    core.enable_peer_stream();
    // The worker itself is at rest.
    let mut agents: Value = serde_json::from_str(AGENTS).expect("parse agents");
    let mut worker = agents["items"][0].clone();
    worker["machine"]["id"] = held["browser"]["machine"].clone();
    worker["state"] = json!("idle");
    worker["background"] = Value::Null;
    let registration = worker["registration_id"].clone();
    agents["items"] = json!([worker]);
    core.route("GET", "/api/agents", FakeReply::ok(&agents));
    let taken = hold(&held, Some("with_person"), None);
    route(&core, &taken, &[]);

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.held_browsers(cx).len() == 1
    });
    drawn(&mut vcx, "agent-worker");
    let says = |vcx: &mut VisualTestContext| {
        // Drawn before it returns; `vcx.refresh()` leaves it to the next update.
        vcx.update(|window, _| window.refresh());
        ["agents-all quiet", "agents-1 need you", "agents-2 need you"]
            .into_iter()
            .find(|&heading| vcx.debug_bounds(heading).is_some())
    };
    assert_eq!(says(&mut vcx), Some("agents-all quiet"));

    // It asks with one on another machine alone.
    let asked = hold(&held, Some("asked"), None);
    let mut away = asked["browser"].clone();
    away["id"] = json!("studio");
    away["name"] = json!("Studio");
    away["machine"] = json!("machine-elsewhere");
    away["machine_name"] = json!("build-box");
    route(&core, &taken, &[&away]);
    tell(&core, &taken);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.held_browsers(cx).len() == 2
    });
    assert_eq!(says(&mut vcx), Some("agents-1 need you"));

    // Then with the one here as well.
    route(&core, &asked, &[&away]);
    tell(&core, &asked);
    wait_until(&mut vcx, window, |browser, cx| {
        let mut held = browser.held_browsers(cx).iter();
        held.all(|held| held.asking().is_some())
    });
    assert_eq!(says(&mut vcx), Some("agents-1 need you"));

    // And then waits for the person itself too.
    agents["items"][0]["state"] = json!("waiting_for_human");
    core.route("GET", "/api/agents", FakeReply::ok(&agents));
    core.push_event(
        "agent.state",
        &json!({
            "agent": "worker",
            "registration_id": registration,
            "state": "waiting_for_human",
            "reason": null,
            "since": null,
            "current_issue": null,
            "current_repo": null,
        }),
    );
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .agent_states()
            .and_then(|states| states.get("worker").copied())
            .is_some_and(|state| state.needs_you())
    });
    assert_eq!(says(&mut vcx), Some("agents-1 need you"));

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}

/// An agent that asks for the person with its browser is in sight as one that
/// needs them, whatever its own state: the panel keeps a row of one that is
/// offline, and the rail marks both and counts only the others with `+`. One
/// that the roster doesn't know has no session to go to, so the rail opens its
/// menu.
#[cfg(debug_assertions)]
#[gpui::test]
fn an_agent_that_asks_with_its_browser_is_in_sight(cx: &mut TestAppContext) {
    let (core, held) = core_with_hold("handover-in-sight");
    let mut agents: Value = serde_json::from_str(AGENTS).expect("parse agents");
    let one = agents["items"][0].clone();
    agents["items"] = [("worker", "idle"), ("helper", "idle"), ("gone", "offline")]
        .into_iter()
        .enumerate()
        .map(|(at, (name, state))| {
            let mut agent = one.clone();
            agent["name"] = json!(name);
            agent["session"] = json!(name);
            agent["registration_id"] = json!(format!("{:0>32}", at + 1));
            agent["state"] = json!(state);
            agent["online"] = json!(state != "offline");
            agent["machine"]["id"] = held["browser"]["machine"].clone();
            agent
        })
        .collect();
    core.route("GET", "/api/agents", FakeReply::ok(&agents));
    let asked = hold(&held, Some("asked"), None);
    let mut other = asked["browser"].clone();
    other["id"] = json!("studio");
    other["name"] = json!("Studio");
    other["holder"]["agent"] = json!("gone");
    let mut third = other.clone();
    third["id"] = json!("archive");
    third["name"] = json!("Archive");
    third["holder"]["agent"] = json!("stranger");
    route(&core, &asked, &[&other, &third]);

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.held_browsers(cx).len() == 3
    });
    drawn(&mut vcx, "agent-worker");
    let seen = |vcx: &mut VisualTestContext, all: &[&'static str]| -> Vec<&'static str> {
        // Drawn before it returns; `vcx.refresh()` leaves it to the next update.
        vcx.update(|window, _| window.refresh());
        let all = all.iter().copied();
        all.filter(|&one| vcx.debug_bounds(one).is_some()).collect()
    };
    let panel = ["agent-gone"];
    let rail = [
        "rail-worker-needs you",
        "rail-gone-needs you",
        "rail-stranger-needs you",
        "rail-others-1",
    ];
    let in_panel = seen(&mut vcx, &panel);
    settings::set_sidebar_collapsed(true);
    let in_rail = seen(&mut vcx, &rail);
    assert_eq!((in_panel, in_rail), (panel.to_vec(), rail.to_vec()));

    let tabs = |vcx: &mut VisualTestContext| {
        super::wait_for_save(window, vcx);
        window
            .read_with(vcx, |browser, _| {
                let model = browser.layout.as_ref().expect("a layout").model();
                model.workspace().expect("a workspace").tabs.len()
            })
            .expect("read the tabs")
    };
    let before = tabs(&mut vcx);
    press(&mut vcx, "rail-stranger-needs you");
    let after = tabs(&mut vcx);
    let menu = window
        .read_with(&vcx, |browser, _| {
            browser.agent_menu.as_ref().map(|menu| menu.name.clone())
        })
        .expect("read the menu");
    assert_eq!((after, menu.as_deref()), (before, Some("stranger")));

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}

/// What a folded agent's row counts gives way first, its browsers too, so the
/// needs-you mark at the row's end says that it asks with one of them: whole,
/// beside its machine at the usual width as in the narrowest panel.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_folded_agents_row_shows_whole_that_it_asks(cx: &mut TestAppContext) {
    let (core, held) = core_with_hold("handover-folded");
    let mut agents: Value = serde_json::from_str(AGENTS).expect("parse agents");
    let mut worker = agents["items"][0].clone();
    worker["machine"] = json!({ "id": "machine-elsewhere", "name": "build-box" });
    worker["state"] = json!("idle");
    worker["background"] = Value::Null;
    agents["items"] = json!([worker]);
    core.route("GET", "/api/agents", FakeReply::ok(&agents));
    let mut asked = hold(&held, Some("asked"), None);
    asked["browser"]["machine"] = json!("machine-elsewhere");
    asked["browser"]["machine_name"] = json!("build-box");
    route(&core, &asked, &[]);

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    drawn(&mut vcx, "browser-asked");
    window
        .update(&mut vcx, |browser, _, cx| {
            browser.folded_agents.insert("worker".into());
            cx.notify();
        })
        .expect("fold the agent");
    let size = &tokens().size;
    for width in [size.panel_width, size.panel_min] {
        settings::set_sidebar_width(width as u32);
        vcx.update(|window, _| window.refresh());
        assert!(vcx.debug_bounds("browser-asked").is_none(), "not folded");
        assert!(vcx.debug_bounds("machine-agent-worker").is_some());
        let row = vcx.debug_bounds("agent-worker").expect("its row");
        let mark = vcx
            .debug_bounds("agent-asks-agent-worker")
            .unwrap_or_else(|| panic!("nothing in the row says that it asks, at {width}"));
        assert!(
            mark.left() >= row.left() && mark.right() <= row.right(),
            "the mark {mark:?} is cut by its row {row:?}"
        );
    }

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}

/// The row of a swarm member's browser is the narrowest there is: in the
/// narrowest panel it still shows, whole, that the agent asks.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_members_narrowest_row_shows_whole_that_its_agent_asks(cx: &mut TestAppContext) {
    let (core, held) = core_with_hold("handover-member");
    // The worker, which holds the browser, is in the lead's swarm.
    let mut agents: Value = serde_json::from_str(AGENTS).expect("parse agents");
    let mut worker = agents["items"][0].clone();
    worker["machine"]["id"] = held["browser"]["machine"].clone();
    let mut lead = worker.clone();
    lead["name"] = json!("lead");
    lead["session"] = json!("lead");
    lead["registration_id"] = json!("abcdef1234567890abcdef1234567890");
    agents["items"] = json!([lead, worker]);
    core.route("GET", "/api/agents", FakeReply::ok(&agents));
    let swarm = json!({
        "name": "docs", "status": "active", "initiator": "lead", "members": ["worker"],
    });
    core.route(
        "GET",
        "/api/swarms",
        FakeReply::ok(json!({ "items": [swarm] })),
    );
    route(&core, &hold(&held, Some("asked"), None), &[]);

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let shown = [
        "browser-docs/worker/held/signed-in-browser/",
        "browser-asked",
    ];
    for selector in shown {
        drawn(&mut vcx, selector);
    }
    let least = tokens().size.panel_min;
    settings::set_sidebar_width(least as u32);
    // Both from the one drawing this makes: `drawn` can find the one before it.
    vcx.update(|window, _| window.refresh());
    let [row, mark] = shown.map(|selector| vcx.debug_bounds(selector).expect(selector));
    assert!(
        row.size.width < px(least),
        "the panel is not narrow: {row:?}"
    );
    assert!(
        mark.left() >= row.left() && mark.right() <= row.right(),
        "the mark {mark:?} is cut by its row {row:?}"
    );

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}
