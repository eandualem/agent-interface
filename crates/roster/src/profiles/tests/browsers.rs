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
        "error-browser-policies-stale" => {
            include_str!("../browsers/fixtures/error-browser-policies-stale.json")
        }
        "agent-grant-browser" => include_str!("../browsers/fixtures/agent-grant-browser.json"),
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
            (200, json!({"items":[{"id":"x"}]})),
            (200, fixture("browser")),
            (200, fixture("browser-sessions")),
            (200, fixture("browser-sessions")),
        ],
    );
    let c = profile.connect().unwrap();
    let list = c.browsers(None).unwrap();
    let states: Vec<_> = list.items.iter().map(|b| b.state).collect();
    assert_eq!(states, [State::InUse, State::Nobody, State::SignedOut]);
    let instagram = &list.items[0];
    assert_eq!(instagram.machine_name.as_deref(), Some("laptop"));
    assert_eq!(instagram.holder.as_ref().unwrap().tabs, 3);
    assert_eq!(list.items[2].signed_in_since, None);
    // An item that cannot be read is left out.
    let unread = c.browsers(Some("5f2c9e0d1b7a4e38")).unwrap();
    assert!(unread.items.is_empty());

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
    assert!(detail.signed_in_to[0].note.is_some());
    assert_eq!(detail.signed_in_to[1].note, None);
    assert!(detail.policies.keep_on_sites && detail.policies.stop_before_last_button);
    assert_eq!(detail.policies_revision, Some(3));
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

#[test]
fn browser_mutations_route_correctly_and_surface_refusals_and_invalid_ids() {
    use crate::profiles::{
        access::Failure,
        browsers::{Create, Policies, Save},
        secrets::tests::served,
    };

    let (c, server) = served(vec![
        (200, fixture("browser")),
        (200, fixture("browser")),
        (200, fixture("browser")),
        (200, fixture("browser")),
        (200, fixture("browser")),
        (200, json!({})),
        (200, json!({})),
        (
            409,
            json!({"detail": {"code": "browser_in_use", "message": "Close the browser before deleting."}}),
        ),
        (500, json!({})),
        (409, fixture("error-browser-policies-stale")),
        (
            409,
            json!({"detail": {"code": "stale_revision", "message": "Reload them."}}),
        ),
    ]);

    // Empty browser ID is rejected client-side before sending a request.
    assert_eq!(c.browser(""), Err(Failure::Connection(Error::Invalid)));
    assert_eq!(
        c.take_back_browser(""),
        Err(Failure::Connection(Error::Invalid))
    );
    assert_eq!(
        c.delete_browser(""),
        Err(Failure::Connection(Error::Invalid))
    );

    c.create_browser(&Create {
        name: "YouTube".into(),
        opens_at: "https://youtube.com".into(),
        machine: Some("laptop".into()),
    })
    .unwrap();

    c.show_browser("youtube").unwrap();
    c.save_browser(
        "youtube",
        &Save {
            name: Some("YouTube".into()),
            grants: vec!["poster".into()],
            ..Save::default()
        },
    )
    .unwrap();

    c.check_browser("youtube").unwrap();
    let policies = Policies {
        keep_on_sites: true,
        sites: vec!["youtube.com".into(), "studio.youtube.com".into()],
        stop_before_last_button: true,
    };
    let pol = c
        .set_browser_policies("youtube", &policies, Some(3))
        .unwrap();
    assert!(pol.policies.keep_on_sites);

    c.take_back_browser("youtube").unwrap();
    c.delete_browser("youtube").unwrap();

    match c.delete_browser("youtube").unwrap_err() {
        Failure::Refused(refusal) => {
            assert_eq!(refusal.code, "browser_in_use");
            assert!(refusal.message.contains("Close the browser"));
        }
        other => panic!("expected refusal, got {other:?}"),
    }
    assert_eq!(
        c.check_browser("youtube").unwrap_err(),
        Failure::Connection(Error::Refused(500))
    );
    // Changed since: what they are now, not an agent's record.
    match c.set_browser_policies("youtube", &policies, Some(3)) {
        Err(Failure::StalePolicies(Some(current))) => {
            assert_eq!(current.revision, 4);
            assert_eq!(current.policies, policies);
        }
        other => panic!("expected stale policies, got {other:?}"),
    }
    // Never read as an agent's record, even without the policies now.
    assert_eq!(
        c.set_browser_policies("youtube", &policies, Some(3)),
        Err(Failure::StalePolicies(None))
    );

    let requests = server.join().unwrap();
    let expected = [
        "POST /api/browsers HTTP/1.1\r\n",
        "POST /api/browsers/youtube/window HTTP/1.1\r\n",
        "POST /api/browsers/youtube/save HTTP/1.1\r\n",
        "POST /api/browsers/youtube/check HTTP/1.1\r\n",
        "PUT /api/browsers/youtube/policies HTTP/1.1\r\n",
        "DELETE /api/browsers/youtube/hold HTTP/1.1\r\n",
        "DELETE /api/browsers/youtube HTTP/1.1\r\n",
        "DELETE /api/browsers/youtube HTTP/1.1\r\n",
        "POST /api/browsers/youtube/check HTTP/1.1\r\n",
        "PUT /api/browsers/youtube/policies HTTP/1.1\r\n",
        "PUT /api/browsers/youtube/policies HTTP/1.1\r\n",
    ];
    assert_eq!(requests.len(), 1 + expected.len());
    for (req, route) in requests[1..].iter().zip(expected) {
        assert!(req.starts_with(route), "{req}");
    }
    let body = |at: usize| -> Value {
        serde_json::from_str(requests[at].split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    assert_eq!(
        body(1),
        json!({"name": "YouTube", "opens_at": "https://youtube.com", "machine": "laptop"})
    );
    assert_eq!(body(3), json!({"name": "YouTube", "grants": ["poster"]}));
    assert_eq!(body(5), fixture("browser-policies"));
}
