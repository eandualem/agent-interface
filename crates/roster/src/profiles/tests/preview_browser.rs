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
        "name": "web.builder",
        "state": "busy",
        "browser": {"session": "web_builder", "open": true, "window": false},
        "preview_browser": {"session": "_preview_web_builder", "open": true, "window": false},
    }]})
}

#[test]
fn a_read_has_a_clean_browsers_fields_and_the_ports() {
    let open = read(include_str!(
        "../preview_browser/fixtures/agent-preview-browser-open.json"
    ));
    let closed = read(include_str!(
        "../preview_browser/fixtures/agent-preview-browser-closed.json"
    ));
    let mut without_ports = closed.clone();
    without_ports.as_object_mut().unwrap().remove("port_range");
    let (_dir, c, server) = connect(
        "preview_browsers_v1",
        vec![(200, open), (200, closed), (200, without_ports)],
    );
    let ports = Some(PortRange {
        start: 42010,
        end: 42019,
    });
    let open = c.preview_browser("web.builder").unwrap();
    assert_eq!(open.browser.session, "_preview_web_builder");
    assert!(open.browser.open && open.browser.devtools.is_some());
    let pages = open.browser.pages.unwrap();
    assert_eq!(pages[0].url, "http://127.0.0.1:42010/");
    assert_eq!(open.port_range, ports);
    let closed = c.preview_browser("web.builder").unwrap();
    assert!(!closed.browser.open);
    assert_eq!(closed.port_range, ports);
    assert_eq!(c.preview_browser("web.builder").unwrap().port_range, None);
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("get /api/agents/web.builder/preview-browser "));
}

#[test]
fn only_a_core_that_lists_preview_browsers_is_asked_for_them_and_believed() {
    for (capability, listed) in [("preview_browsers_v1", true), ("swarm_access_v1", false)] {
        // The agents, then what the roster adds to them, then the stream.
        let missing = || (404, json!({}));
        let replies = vec![(200, agents()), missing(), missing(), missing(), missing()];
        let (_dir, c, server) = connect(capability, replies);
        let roster = c.roster().unwrap();
        let details = &roster.details["web.builder"];
        assert_eq!(details.preview_browser.is_some(), listed, "{capability}");
        assert!(details.browser.is_some());
        assert_eq!(
            c.watch_with_cancel(&StreamCancel::new(), &mut |_| {}),
            Err(Error::Unsupported)
        );
        if !listed {
            assert_eq!(
                c.preview_browser("web.builder"),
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
    let details = &roster.details["web.builder"];
    assert_eq!(details.preview_browser, link("_preview_web_builder", false));
    assert_eq!(details.browser, link("web_builder", true));

    let clean = br#"{"agent": "web.builder", "session": "web_builder", "open": false}"#;
    assert!(roster.apply(&change(b"agent.browser.changed", clean).unwrap()));
    let details = &roster.details["web.builder"];
    assert_eq!(details.preview_browser, link("_preview_web_builder", false));
    assert_eq!(details.browser, link("web_builder", false));

    // One that can't be read asks for the roster again.
    assert_eq!(
        change(b"agent.preview_browser.changed", b"{}"),
        Some(Change::Read)
    );
}
