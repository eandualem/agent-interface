//! An agent's preview browser: read whole, in short and from the stream, and
//! only from a Core that lists it.
use super::{swarm_access::connect, *};
use crate::{
    AgentBrowserLink, StreamCancel,
    profiles::{access::Failure, preview_browser::PortRange, stream::change},
};

fn read(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

/// The agents list with one agent, whose clean and preview browser are open.
fn agents() -> Value {
    json!({"items": [{
        "name": "site-coder",
        "state": "busy",
        "browser": {"session": "site-coder", "open": true, "window": false},
        "preview_browser": {"session": "preview_site-coder", "open": true, "window": false},
    }]})
}

#[test]
fn a_read_has_a_clean_browsers_fields_and_the_ports() {
    let (_dir, c, server) = connect(
        "preview_browsers_v1",
        vec![
            (
                200,
                read(include_str!(
                    "../preview_browser/fixtures/agent-preview-browser-open.json"
                )),
            ),
            (
                200,
                read(include_str!(
                    "../preview_browser/fixtures/agent-preview-browser-closed.json"
                )),
            ),
        ],
    );
    let open = c.preview_browser("site-coder").unwrap();
    assert_eq!(open.browser.session, "preview_site-coder");
    assert!(open.browser.open && open.browser.devtools.is_some());
    let pages = open.browser.pages.unwrap();
    assert_eq!(pages[0].url, "http://127.0.0.1:4310/");
    assert_eq!(
        open.port_range,
        Some(PortRange {
            start: 4310,
            end: 4319
        })
    );
    let closed = c.preview_browser("site-coder").unwrap();
    assert!(!closed.browser.open);
    assert_eq!(closed.port_range, None);
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("get /api/agents/site-coder/preview-browser "));
}

#[test]
fn only_a_core_that_lists_preview_browsers_is_asked_for_them_and_believed() {
    for (capability, listed) in [("preview_browsers_v1", true), ("swarm_access_v1", false)] {
        // The agents, then what the roster adds to them, then the stream.
        let missing = || (404, json!({}));
        let replies = vec![(200, agents()), missing(), missing(), missing(), missing()];
        let (_dir, c, server) = connect(capability, replies);
        let roster = c.roster().unwrap();
        let details = &roster.details["site-coder"];
        assert_eq!(details.preview_browser.is_some(), listed, "{capability}");
        assert!(details.browser.is_some());
        assert_eq!(
            c.watch_with_cancel(&StreamCancel::new(), &mut |_| {}),
            Err(Error::Unsupported)
        );
        if !listed {
            assert_eq!(
                c.preview_browser("site-coder"),
                Err(Failure::Connection(Error::Unsupported))
            );
        }
        let requests = server.join().unwrap();
        assert_eq!(
            requests.iter().any(|request| request.contains("preview")),
            listed,
            "{capability}"
        );
    }
}

#[test]
fn a_clean_and_a_preview_browser_change_apart() {
    let link = |session: &str, open| {
        Some(AgentBrowserLink {
            session: session.into(),
            open,
            window: false,
        })
    };
    let mut roster = Snapshot::default();
    roster.update(agents().to_string().as_bytes());

    let closed = include_bytes!("../preview_browser/fixtures/agent-preview-browser-changed.json");
    assert!(roster.apply(&change(b"agent.preview_browser.changed", closed).unwrap()));
    let details = &roster.details["site-coder"];
    assert_eq!(details.preview_browser, link("preview_site-coder", false));
    assert_eq!(details.browser, link("site-coder", true));

    let clean = br#"{"agent": "site-coder", "session": "site-coder", "open": false}"#;
    assert!(roster.apply(&change(b"agent.browser.changed", clean).unwrap()));
    let details = &roster.details["site-coder"];
    assert_eq!(details.preview_browser, link("preview_site-coder", false));
    assert_eq!(details.browser, link("site-coder", false));

    // One that can't be read asks for the roster again.
    assert_eq!(
        change(b"agent.preview_browser.changed", b"{}"),
        Some(Change::Read)
    );
}
