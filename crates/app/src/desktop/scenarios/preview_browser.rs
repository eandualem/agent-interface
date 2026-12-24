//! An agent's preview browser in a window: its rows beside those of the same
//! agent's clean browser, opening it, and its end.
//!
//! Fixtures:
//! - `crates/roster/src/profiles/agent_browser/fixtures/agent-browser-open.json`
//! - `crates/roster/src/profiles/preview_browser/fixtures/*.json`

use gpui::{Modifiers, TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use super::{close_browser, open_bound_browser, route_default_core, wait_for_request, wait_until};
use crate::{
    agent_browser::Session,
    desktop::{
        Browser,
        tests::{FakeCore, FakeReply},
    },
};

const AGENT: &str = "web.builder";
/// Their rows' selectors. Both browsers' first page has the same ID in the
/// service's examples, so nothing but the kind tells the rows apart.
const CLEAN_ROW: &str = "browser-/web.builder/clean/8E2C1F0B7A94D3E56C0B1A2F3E4D5C6B";
const PREVIEW_ROW: &str = "browser-/web.builder/preview/8E2C1F0B7A94D3E56C0B1A2F3E4D5C6B";

/// An agent with a clean and a preview browser open has the pages of both
/// under it, each opens at its own endpoint, and the one that closes takes
/// neither the other's rows nor its view along.
#[gpui::test]
#[cfg_attr(
    not(debug_assertions),
    ignore = "debug_bounds is recorded only with debug assertions"
)]
fn a_preview_browser_has_its_own_rows_and_ends_alone(cx: &mut TestAppContext) {
    let read = |text: &str| -> Value { serde_json::from_str(text).expect("parse a fixture") };
    let core = FakeCore::start_listing("preview-browser", &["preview_browsers_v1"]);
    route_default_core(&core);
    core.enable_peer_stream();
    let mut agents = read(include_str!(
        "../../../../roster/src/profiles/access/fixtures/agents.json"
    ));
    let mut agent = agents["items"][0].clone();
    agent["name"] = json!(AGENT);
    agent["session"] = json!("web_builder");
    agent["machine"]["id"] = json!(core.connection().identity().installation_id);
    agent["browser"] = json!({ "session": "web_builder", "open": true, "window": false });
    agent["preview_browser"] =
        json!({ "session": "_preview_web_builder", "open": true, "window": false });
    agents["items"] = json!([agent]);
    core.route("GET", "/api/agents", FakeReply::ok(&agents));
    // Nothing listens there: a view made for one finds its browser gone.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a free loopback port")
        .port();
    let endpoint = |token: &str| format!("ws://127.0.0.1:{port}/devtools/browser/{token}");
    let mut clean = read(include_str!(
        "../../../../roster/src/profiles/agent_browser/fixtures/agent-browser-open.json"
    ));
    clean["agent"] = json!(AGENT);
    clean["session"] = json!("web_builder");
    clean["devtools"] = json!(endpoint("clean"));
    core.route(
        "GET",
        &format!("/api/agents/{AGENT}/browser"),
        FakeReply::ok(&clean),
    );
    let mut preview = read(include_str!(
        "../../../../roster/src/profiles/preview_browser/fixtures/agent-preview-browser-open.json"
    ));
    preview["devtools"] = json!(endpoint("preview"));
    let preview_route = format!("/api/agents/{AGENT}/preview-browser");
    core.route("GET", &preview_route, FakeReply::ok(&preview));

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    // Its pages are read because it is listed.
    wait_for_request(&core, &mut vcx, 0, "GET", &preview_route);
    let [clean_key, preview_key] =
        ["agent", "preview"].map(|kind| format!("{kind}-browser:{}/{AGENT}", core.profile_id()));
    wait_until(&mut vcx, window, |browser, _| {
        [&clean_key, &preview_key]
            .iter()
            .all(|key| matches!(browser.browser_pages.get(*key), Some(Some(_))))
    });
    let draw = |vcx: &mut VisualTestContext| {
        vcx.refresh().expect("draw the rows");
        vcx.run_until_parked();
    };
    draw(&mut vcx);
    // A new pane offers both too, and a session file under the preview
    // browser's session says nothing of it.
    window
        .update(&mut vcx, |browser, _, cx| {
            browser.agent_browsers = vec![Session {
                name: "_preview_web_builder".into(),
                pid: 1,
                target: None,
                address: Some("https://example.com/".into()),
            }];
            let offered: Vec<String> = browser
                .chooser_browsers(cx)
                .into_iter()
                .filter(|(agent, _)| agent == AGENT)
                .map(|(_, row)| row.label)
                .collect();
            assert_eq!(offered, ["Browser", "Preview browser"]);
        })
        .expect("read what a new pane offers");

    // Each row opens its own browser, on that page.
    let watched = |browser: &Browser, key: &str| {
        let watched = browser.watched_browsers.get(key)?;
        Some((watched.endpoint.clone(), watched.ended))
    };
    for (row, key, token) in [
        (PREVIEW_ROW, &preview_key, "preview"),
        (CLEAN_ROW, &clean_key, "clean"),
    ] {
        let row = vcx.debug_bounds(row).expect("its row");
        vcx.simulate_click(row.center(), Modifiers::none());
        wait_until(&mut vcx, window, |browser, _| {
            watched(browser, key) == Some((endpoint(token), false))
        });
        draw(&mut vcx);
    }

    // The agent closes the preview browser alone.
    agents["items"][0]["preview_browser"]["open"] = json!(false);
    core.route("GET", "/api/agents", FakeReply::ok(&agents));
    let closed = read(include_str!(
        "../../../../roster/src/profiles/preview_browser/fixtures/agent-preview-browser-closed.json"
    ));
    core.route("GET", &preview_route, FakeReply::ok(&closed));
    let changed = read(include_str!(
        "../../../../roster/src/profiles/preview_browser/fixtures/agent-preview-browser-changed.json"
    ));
    core.push_event("agent.preview_browser.changed", &changed);
    wait_until(&mut vcx, window, |browser, _| {
        watched(browser, &preview_key) == Some((endpoint("preview"), true))
    });
    draw(&mut vcx);
    assert!(vcx.debug_bounds(PREVIEW_ROW).is_none());
    assert!(vcx.debug_bounds(CLEAN_ROW).is_some());
    window
        .read_with(&vcx, |browser, _| {
            assert_eq!(
                watched(browser, &clean_key),
                Some((endpoint("clean"), false))
            );
        })
        .expect("read the watched browsers");

    close_browser(window, &mut vcx);
    drop(core);
    drop(dir);
}
