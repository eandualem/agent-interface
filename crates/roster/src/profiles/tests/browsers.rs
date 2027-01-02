use super::*;
use crate::profiles::{
    access::Role,
    browsers::{Detail, End, State, WindowState},
};

/// Since when the browser taken back is held.
const HOLD: &str = "2026-11-27T10:12:00.25Z";

fn text(name: &str) -> &'static str {
    match name {
        "browsers" => include_str!("../browsers/fixtures/browsers.json"),
        "browser" => include_str!("../browsers/fixtures/browser.json"),
        "browser-sessions" => include_str!("../browsers/fixtures/browser-sessions.json"),
        "browser-policies" => include_str!("../browsers/fixtures/browser-policies.json"),
        "error-browser-policies-stale" => {
            include_str!("../browsers/fixtures/error-browser-policies-stale.json")
        }
        "browser-default-held" => include_str!("../browsers/fixtures/browser-default-held.json"),
        "browser-signing-in" => include_str!("../browsers/fixtures/browser-signing-in.json"),
        "browser-window-closed" => include_str!("../browsers/fixtures/browser-window-closed.json"),
        "browser-requests" => include_str!("../browsers/fixtures/browser-requests.json"),
        "browser-release-pending" => {
            include_str!("../browsers/fixtures/browser-release-pending.json")
        }
        "browser-default-changed" => {
            include_str!("../browsers/fixtures/browser-default-changed.json")
        }
        "browser-request-changed" => {
            include_str!("../browsers/fixtures/browser-request-changed.json")
        }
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
fn taking_back_counts_only_a_readable_answer_as_confirmed() {
    use crate::profiles::secrets::tests::served;

    let (c, _server) = served(vec![
        (200, json!({"revocation": 7})),
        (200, json!({"revocation": "unknown"})),
        (200, Value::Null),
        (200, json!({})),
        (202, Value::String(String::new())),
        (204, Value::Null),
    ]);
    for _ in 0..5 {
        assert!(!c.take_back_browser("youtube", HOLD).unwrap());
    }
    // A Core before the answer replied 204 with no body.
    assert!(c.take_back_browser("youtube", HOLD).unwrap());
}

/// Core is told which hold is meant, to the last digit, only where it lists
/// that it takes this, and refuses another one.
#[test]
fn a_take_back_names_its_hold_to_a_core_that_takes_it() {
    use super::swarm_access::connect;
    use crate::profiles::access::Failure;

    let conflict = json!({"detail": {
        "code": "conflict", "message": "Another agent holds this browser by now.",
    }});
    let ended = json!({"revocation": "confirmed"});
    let (_dir, c, server) = connect(
        "browser_release_expected_holder_v1",
        vec![(200, ended.clone()), (409, conflict)],
    );
    assert!(c.take_back_browser("youtube", HOLD).unwrap());
    match c.take_back_browser("youtube", HOLD) {
        Err(Failure::Refused(refused)) => assert_eq!(refused.code, "conflict"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    let body = |request: &str| request.split_once("\r\n\r\n").unwrap().1.to_owned();
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("delete /api/browsers/youtube/hold "));
    // The server here keeps requests in lower case.
    assert_eq!(
        serde_json::from_str::<Value>(&body(&requests[1])).unwrap(),
        json!({ "expected_holder_since": HOLD.to_lowercase() })
    );

    let (_dir, c, server) = connect("browser_handover_v1", vec![(200, ended)]);
    assert!(c.take_back_browser("youtube", HOLD).unwrap());
    assert_eq!(body(&server.join().unwrap()[1]), "");
}

fn older_home() -> (u16, Value) {
    (
        404,
        json!({"detail":{"code":"not_found","message":"the API has no such route"}}),
    )
}

/// Save and Done carry the registrations of the agents chosen, only to a Core
/// that lists that it takes them and only with agents, and its refusal names
/// those replaced.
#[test]
fn chosen_agents_go_with_their_registrations_to_a_core_that_takes_them() {
    use crate::profiles::secrets::tests::served;
    use crate::profiles::{
        access::Failure,
        browsers::{Complete, Save},
    };

    let agents = vec!["poster".to_owned(), "reader".to_owned()];
    let registrations = [("poster", "reg-1"), ("reader", "reg-2")]
        .map(|(name, id)| (name.to_owned(), id.to_owned()))
        .into();
    let save = Save {
        grants: agents.clone(),
        registrations,
        ..Save::default()
    };
    let done = Complete {
        agents,
        registrations: save.registrations.clone(),
        ..Complete::default()
    };
    let body = |request: &str| -> Value {
        serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    let changed = json!({"detail": {
        "code": "registration_changed", "message": "Registered again.", "agents": ["reader"],
    }});

    let home =
        json!({"profile_id":"0a1b2c3d4e5f","capabilities":["browser_grants_registration_v1"]});
    let (c, server) = served(vec![
        (200, home.clone()),
        (200, fixture("browser")),
        (200, home),
        (409, changed),
        (200, fixture("browser")),
    ]);
    c.save_browser("youtube", &save).unwrap();
    match c.complete_sign_in("one", &done) {
        Err(Failure::Refused(refused)) => {
            assert_eq!(refused.code, "registration_changed");
            assert_eq!(*refused.agents, ["reader"]);
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    c.save_browser("youtube", &Save::default()).unwrap();
    let requests = server.join().unwrap();
    let expected = json!({ "poster": "reg-1", "reader": "reg-2" });
    for (request, list) in [(&requests[2], "grants"), (&requests[4], "agents")] {
        let sent = json!({ list: ["poster", "reader"], "expected_registration_ids": expected });
        assert_eq!(body(request), sent);
    }
    assert_eq!(body(&requests[5]), json!({}));

    let (c, server) = served(vec![older_home(), (200, fixture("browser"))]);
    c.save_browser("youtube", &save).unwrap();
    assert_eq!(
        body(&server.join().unwrap()[2]),
        json!({ "grants": ["poster", "reader"] })
    );

    // The home can override the connected machine. Only a missing route
    // leaves Save and Done using the registration check listed at connection.
    let (_dir, c, listener) = crate::transport::tests::served_connection_with(
        false,
        Some(&["browser_grants_registration_v1"]),
    );
    let empty = json!({"profile_id":c.identity().profile_id,"capabilities":[]});
    let server = serve_replies(
        listener,
        vec![
            (200, empty),
            (200, fixture("browser")),
            older_home(),
            (200, fixture("browser")),
            older_home(),
            (200, fixture("browser")),
        ],
        false,
        |_| false,
    );
    c.save_browser("youtube", &save).unwrap();
    c.save_browser("youtube", &save).unwrap();
    c.complete_sign_in("one", &done).unwrap();
    let requests = server.join().unwrap();
    assert_eq!(
        body(&requests[1]),
        json!({ "grants": ["poster", "reader"] })
    );
    assert_eq!(
        [body(&requests[3]), body(&requests[5])],
        [
            json!({ "grants": ["poster", "reader"], "expected_registration_ids": expected }),
            json!({ "agents": ["poster", "reader"], "expected_registration_ids": expected }),
        ]
    );
}

/// A change to a site carries the registration of the agent it adds alone, and
/// only to a home that lists that it takes it.
#[test]
fn an_agent_added_to_a_site_goes_with_its_registration_to_a_home_that_takes_it() {
    use crate::profiles::{
        access::{Chosen, Failure},
        browsers::Site,
        secrets::tests::served,
    };

    let site = Site {
        host: "docs.example.org".into(),
        agents: vec!["writer".into(), "reader".into()],
        allow_all_agents: false,
    };
    let reader = Chosen {
        name: "reader".into(),
        registration_id: Some("reg-2".into()),
    };
    let home = |listed: &str| json!({"profile_id":"0a1b2c3d4e5f","capabilities":[listed]});
    let changed = json!({"detail": {
        "code": "registration_changed", "message": "Registered again.", "agents": ["reader"],
    }});
    let (c, server) = served(vec![
        (200, home("browser_site_registration_v1")),
        (409, changed),
        // Nobody is added: the home is not asked.
        (200, fixture("browser-default-held")),
        (200, home("browser_grants_registration_v1")),
        (200, fixture("browser-default-held")),
        older_home(),
        (200, fixture("browser-default-held")),
    ]);
    let set = |added| c.set_browser_site("signed-in-browser", &site, Some(2), added);
    match set(Some(&reader)) {
        Err(Failure::Refused(refused)) => assert_eq!(*refused.agents, ["reader"]),
        other => panic!("expected a refusal, got {other:?}"),
    }
    set(None).unwrap();
    set(Some(&reader)).unwrap();
    set(Some(&reader)).unwrap();

    let requests = server.join().unwrap();
    let bodies: Vec<Value> = requests
        .iter()
        .filter(|request| request.starts_with("put "))
        .map(|request| serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap())
        .collect();
    let by_name = json!({
        "agents": ["writer", "reader"], "allow_all_agents": false, "expected_revision": 2,
    });
    let mut checked = by_name.clone();
    checked["expected_registration_ids"] = json!({ "reader": "reg-2" });
    assert_eq!(bodies, [checked, by_name.clone(), by_name.clone(), by_name]);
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
        older_home(),
        (200, fixture("browser")),
        (200, fixture("browser")),
        (200, fixture("browser")),
        (200, fixture("browser-release-pending")),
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
        c.take_back_browser("", HOLD),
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

    // Taken back, but its machine has not confirmed the holder's Chrome
    // stopped.
    assert!(!c.take_back_browser("youtube", HOLD).unwrap());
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
        "GET /api/profile/home HTTP/1.1\r\n",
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
    assert_eq!(body(4), json!({"name": "YouTube", "grants": ["poster"]}));
    assert_eq!(body(6), fixture("browser-policies"));
}

#[test]
fn the_default_browser_its_sites_sign_in_and_requests_are_read_and_changed() {
    use crate::profiles::{
        access::Failure,
        browsers::{Complete, RequestState, SignInState, SignInTo, Site},
        secrets::tests::served,
    };

    let (c, server) = served(vec![
        (200, fixture("browser-default-held")),
        (200, fixture("browser-window-closed")),
        (200, fixture("browser-requests")),
        (204, json!(null)),
        (200, fixture("browser-signing-in")),
        (200, fixture("browser-signing-in")),
        older_home(),
        (200, fixture("browser-default-held")),
        (204, json!(null)),
        (200, fixture("browser-default-held")),
        (
            409,
            json!({"detail": {"code": "stale_revision", "message": "Reload them."}}),
        ),
    ]);

    let held = c.browser("signed-in-browser").unwrap();
    assert!(held.browser.is_default);
    assert_eq!(held.browser.waiting, Some(1));
    assert_eq!(held.browser.sites_revision, Some(2));
    let holder = held.holder.as_ref().unwrap();
    assert_eq!(
        holder.idle_release_at.as_deref(),
        Some("2026-11-27T10:22:00Z")
    );
    assert_eq!(held.idle_timeout_seconds, Some(600));
    assert_eq!(held.waiters[0].agent, "editor");
    assert_eq!(held.sites[0].agents, ["writer"]);
    assert!(held.sites[0].allow_all_agents);
    assert_eq!(
        (held.sites_revision, held.sign_in.as_ref()),
        (Some(2), None)
    );

    // A manual sign-in whose window closed; no sites or waiters yet.
    let closed = c.browser("signed-in-browser").unwrap();
    let sign_in = closed.sign_in.unwrap();
    assert_eq!(
        (sign_in.state, sign_in.request_id),
        (SignInState::WindowClosed, None)
    );
    assert!(closed.sites.is_empty() && closed.waiters.is_empty());

    let requests = c.browser_requests(Some("laptop")).unwrap();
    let states: Vec<_> = requests.iter().map(|r| (r.state, r.reauth)).collect();
    assert_eq!(
        states,
        [
            (RequestState::Pending, true),
            (RequestState::SigningIn, false),
            (RequestState::Done, false),
            (RequestState::Declined, false),
            (RequestState::Cancelled, false),
        ]
    );
    c.decline_browser_request(&requests[0].id).unwrap();

    let signing = c
        .sign_in_browser(&SignInTo::Request {
            request_id: requests[1].id.clone(),
        })
        .unwrap();
    let sign_in = signing.sign_in.unwrap();
    assert_eq!(sign_in.state, SignInState::SigningIn);
    assert_eq!(sign_in.request_id.as_deref(), Some(requests[1].id.as_str()));
    c.sign_in_browser(&SignInTo::Site {
        machine: "laptop".into(),
        url: "https://news.example.org/".into(),
        browser_id: None,
    })
    .unwrap();
    c.complete_sign_in(
        &sign_in.id,
        &Complete {
            agents: vec!["reader".into()],
            allow_all_agents: Some(false),
            ..Complete::default()
        },
    )
    .unwrap();
    c.cancel_sign_in(&sign_in.id).unwrap();

    let site = Site {
        host: "docs.example.org".into(),
        agents: vec!["writer".into()],
        allow_all_agents: false,
    };
    c.set_browser_site("signed-in-browser", &site, Some(2), None)
        .unwrap();
    assert_eq!(
        c.set_browser_site("signed-in-browser", &site, Some(2), None),
        Err(Failure::StaleSites)
    );
    assert_eq!(
        c.cancel_sign_in(""),
        Err(Failure::Connection(Error::Invalid))
    );

    let requests = server.join().unwrap();
    let expected = [
        "GET /api/browsers/signed-in-browser HTTP/1.1\r\n",
        "GET /api/browsers/signed-in-browser HTTP/1.1\r\n",
        "GET /api/browser-requests?state=open&machine=laptop HTTP/1.1\r\n",
        "DELETE /api/browser-requests/019a7c105c407a108b203c40d5e60001 HTTP/1.1\r\n",
        "POST /api/browser-sign-ins HTTP/1.1\r\n",
        "POST /api/browser-sign-ins HTTP/1.1\r\n",
        "GET /api/profile/home HTTP/1.1\r\n",
        "POST /api/browser-sign-ins/019a7c105c407a108b203c40d5e60006/complete HTTP/1.1\r\n",
        "DELETE /api/browser-sign-ins/019a7c105c407a108b203c40d5e60006 HTTP/1.1\r\n",
        "PUT /api/browsers/signed-in-browser/sites/docs.example.org HTTP/1.1\r\n",
        "PUT /api/browsers/signed-in-browser/sites/docs.example.org HTTP/1.1\r\n",
    ];
    assert_eq!(requests.len(), 1 + expected.len());
    for (req, route) in requests[1..].iter().zip(expected) {
        assert!(
            req.to_uppercase().starts_with(&route.to_uppercase()),
            "{req}"
        );
    }
    let body = |at: usize| -> Value {
        serde_json::from_str(requests[at].split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    assert_eq!(
        body(5),
        json!({"request_id": "019a7c105c407a108b203c40d5e60002"})
    );
    assert_eq!(
        body(6),
        json!({"machine": "laptop", "url": "https://news.example.org/"})
    );
    assert_eq!(
        body(8),
        json!({"agents": ["reader"], "allow_all_agents": false})
    );
    assert_eq!(
        body(10),
        json!({"agents": ["writer"], "allow_all_agents": false, "expected_revision": 2})
    );
}

#[test]
fn a_default_browser_change_and_a_request_change_are_read_from_the_stream() {
    use crate::profiles::browsers::{Change, Kind, change};

    let data = text("browser-default-changed").as_bytes();
    match change(b"browser.changed", data) {
        Some(Change::Changed {
            kind: Kind::Holder,
            browser: Some(browser),
            ..
        }) => assert_eq!(
            (browser.is_default, browser.waiting, browser.sites_revision),
            (true, Some(1), Some(2))
        ),
        other => panic!("expected a holder change, got {other:?}"),
    }
    let data = text("browser-request-changed").as_bytes();
    assert!(matches!(
        change(b"browser.request.changed", data),
        Some(Change::Requests { machine }) if machine.starts_with("5f2c9e0d")
    ));
    assert_eq!(
        change(b"browser.request.changed", b"{}"),
        Some(Change::Read)
    );
}

#[test]
fn pages_that_cannot_be_read_are_unknown_and_keep_the_record() {
    let mut held = fixture("browser-default-held");
    held["pages"] = json!([{ "url": "https://example.com/", "title": 7 }]);
    held["target"] = json!(7);
    let detail = serde_json::from_value::<Detail>(held).expect("the record without its pages");
    assert_eq!((detail.pages, detail.target), (None, None));
}

#[test]
fn a_window_state_that_cannot_be_read_is_not_known_and_keeps_the_record() {
    let read = |state: Option<Value>| {
        let mut held = fixture("browser-default-held");
        if let Some(state) = state {
            held["browser"]["window_state"] = state;
        }
        let detail = serde_json::from_value::<Detail>(held).expect("the record");
        detail.browser.window_state
    };
    for (word, state) in [
        ("shown", WindowState::Shown),
        ("hidden", WindowState::Hidden),
        ("none", WindowState::Absent),
    ] {
        assert_eq!(read(Some(json!(word))), Some(state), "{word}");
    }
    for unread in [None, Some(Value::Null), Some(json!("minimized"))] {
        assert_eq!(read(unread.clone()), None, "{unread:?}");
    }
}

#[test]
fn a_site_record_missing_who_may_use_it_is_refused() {
    // An edit sends both fields, so one read as empty would drop the other.
    for field in ["agents", "allow_all_agents"] {
        let mut held = fixture("browser-default-held");
        held["sites"][0].as_object_mut().unwrap().remove(field);
        assert!(serde_json::from_value::<Detail>(held).is_err(), "{field}");
    }
}
