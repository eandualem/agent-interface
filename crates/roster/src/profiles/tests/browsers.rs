use super::*;
use crate::profiles::{
    access::Role,
    browsers::{End, State},
};

fn text(name: &str) -> &'static str {
    match name {
        "browsers" => include_str!("../browsers/fixtures/browsers.json"),
        "browser" => include_str!("../browsers/fixtures/browser.json"),
        "browser-sessions" => include_str!("../browsers/fixtures/browser-sessions.json"),
        "browser-create" => include_str!("../browsers/fixtures/browser-create.json"),
        "browser-save" => include_str!("../browsers/fixtures/browser-save.json"),
        "browser-policies" => include_str!("../browsers/fixtures/browser-policies.json"),
        "agent-grant-browser" => include_str!("../browsers/fixtures/agent-grant-browser.json"),
        "access-request-browser" => {
            include_str!("../browsers/fixtures/access-request-browser.json")
        }
        "agent-access" => include_str!("../access/fixtures/agent-access.json"),
        "refusal-conflict" => include_str!("../access/fixtures/refusal-conflict.json"),
        _ => unreachable!("no fixture {name}"),
    }
}

fn fixture(name: &str) -> Value {
    serde_json::from_str(text(name)).unwrap()
}

#[test]
fn the_browsers_their_detail_and_older_use_are_read() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, fixture("browsers")),
            (200, json!({"items":[{"id":"x"}],"wanted":[{"browser":1}]})),
            (200, fixture("browser")),
            (200, fixture("browser-sessions")),
            (200, fixture("browser-sessions")),
        ],
    );
    let c = profile.connect().unwrap();
    let list = c.browsers(None).unwrap();
    let states: Vec<_> = list.items.iter().map(|b| b.state).collect();
    assert_eq!(states, [State::InUse, State::Asked, State::SignedOut]);
    let instagram = &list.items[0];
    assert_eq!(instagram.machine_name.as_deref(), Some("laptop"));
    assert_eq!(instagram.holder.as_ref().unwrap().tabs, 3);
    assert_eq!(list.items[2].signed_in_since, None);
    assert_eq!(list.wanted[0].browser, "telegram");
    assert_eq!(list.wanted[0].requests[0].agent, "uploader");
    // An item that cannot be read is left out.
    let unread = c.browsers(Some("5f2c9e0d1b7a4e38")).unwrap();
    assert!(unread.items.is_empty() && unread.wanted.is_empty());

    let detail = c.browser("youtube").unwrap();
    let holder = detail.holder.as_ref().unwrap();
    assert_eq!(
        (holder.session, holder.agent_browser_session.as_deref()),
        (Some(41), Some("poster"))
    );
    assert!(
        detail
            .devtools
            .as_deref()
            .unwrap()
            .starts_with("ws://127.0.0.1:53121/")
    );
    assert_eq!(detail.grants[0].given_by, None);
    assert_eq!(detail.grants[0].uses, 14);
    assert_eq!(detail.givers[0].role, Role::Coordinator);
    assert_eq!(detail.requests[0].id, 17);
    assert!(detail.signed_in_to[0].note.is_some());
    assert_eq!(detail.signed_in_to[1].note, None);
    assert!(detail.policies.keep_on_sites && detail.policies.stop_before_last_button);
    let ends: Vec<_> = detail.recent.iter().map(|s| s.ended_by).collect();
    assert_eq!(ends, [None, Some(End::Released), Some(End::Closed)]);
    assert_eq!(detail.recent[2].agent, None);
    assert!(detail.has_more_recent);

    let older = c.browser_sessions("youtube", Some(40), None).unwrap();
    assert_eq!(older.items[1].ended_by, Some(End::TakenBack));
    assert_eq!((older.has_more, older.next_before), (false, None));
    c.browser_sessions("youtube", Some(40), Some(20)).unwrap();

    let requests = server.join().unwrap();
    let routes = [
        "get /api/browsers ",
        "get /api/browsers?machine=5f2c9e0d1b7a4e38 ",
        "get /api/browsers/youtube ",
        "get /api/browsers/youtube/sessions?before=40 ",
        "get /api/browsers/youtube/sessions?before=40&limit=20 ",
    ];
    for (request, route) in requests[1..].iter().zip(routes) {
        assert!(request.starts_with(route), "{request}");
    }
    assert_eq!(requests.len(), 1 + routes.len());
}
