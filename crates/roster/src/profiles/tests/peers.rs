use super::*;
use crate::profiles::peers::{Decision, Direction, Policy, ReviewError};

#[test]
fn owner_routes_use_the_profile_socket_generation_and_original_request_key() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let generation = json!({"generation":"gen","peer_id":"peer"});
    let peer = json!({"connection":generation,"state":"connected","gates":{"incoming":"review","outgoing":"auto"}});
    let invitation = json!({"request_id":"req","peer_id":"peer","direction":"incoming","expires_at":"later","state":"pending"});
    let mutable = json!({"connection":generation,"message_id":"draft","direction":"outgoing","text":"line 1\nline 2","submitted_at":"now","expires_at":"later","state":"pending_review","receipt":{"kind":"missing"}});
    let history = json!({"items":[mutable],"older":"previous+page/="});
    let overview = json!({"local_id":"owner","connections":[peer],"invitations":[invitation],"pending_reviews":1});
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, overview),
            (200, history),
            (
                200,
                json!({"items":[{"message":mutable,"queued_at":"now"}],"older":null}),
            ),
            (200, invitation.clone()),
            (200, json!({"invitation":invitation,"connection":peer})),
            (200, peer.clone()),
            (503, json!({})),
            (200, mutable.clone()),
            (200, peer),
            (200, invitation.clone()),
            (200, json!({"peer_id":"peer","local_name":null})),
            (
                200,
                json!({"items":[{ "connection":{"generation":"other","peer_id":"peer"}, "message_id":"foreign", "direction":"incoming", "text":"foreign","submitted_at":"t","expires_at":"t","state":"queued","receipt":{"kind":"missing"}}],"older":null}),
            ),
        ],
    );
    let c = profile.connect().unwrap();
    let data = c.peer_overview().unwrap();
    assert_eq!(data.local_id, "owner");
    let identity = data.connections[0].connection.clone();
    let page = c.peer_history(&identity, Some("previous+page/=")).unwrap();
    assert_eq!(page.items[0].text, "line 1\nline 2");
    let mut review = c.peer_reviews(None).unwrap().items.remove(0).message;
    c.invite_peer("peer", Some("ops"), "invite-key").unwrap();
    c.answer_peer("req", true, Some("ops"), "accept-key")
        .unwrap();
    c.set_peer_gate("gen", Direction::Incoming, Policy::Auto, "gate-key")
        .unwrap();
    assert!(
        c.review_peer_message(&review, Decision::Revise("change"), "decision-key")
            .is_err()
    );
    c.review_peer_message(&review, Decision::Revise("change"), "decision-key")
        .unwrap();
    review.direction = Direction::Incoming;
    assert!(matches!(
        c.review_peer_message(&review, Decision::Revise("change"), "other-key"),
        Err(ReviewError::Other(AddError::Connection(Error::Invalid)))
    ));
    c.disconnect_peer("gen", "disconnect-key").unwrap();
    c.withdraw_peer_request("req", "withdraw-key").unwrap();
    let renamed = c.rename_peer("peer", None, "rename-key").unwrap();
    assert_eq!(renamed.local_name, None);
    assert!(matches!(
        c.peer_history(&identity, None),
        Err(Error::BindingMismatch)
    ));
    let requests = server.join().unwrap();
    for request in &requests {
        assert!(request.contains("x-agent-interface-profile-id: "));
    }
    let routes = [
        "get /api/profile ",
        "get /api/peer-connections ",
        "get /api/peer-connections/gen/history?before=previous%2bpage%2f%3d ",
        "get /api/peer-connections/reviews ",
        "post /api/peer-connections/requests ",
        "post /api/peer-connections/requests/req/answer ",
        "patch /api/peer-connections/gen/gates ",
        "post /api/peer-connections/gen/messages/draft/review ",
        "post /api/peer-connections/gen/messages/draft/review ",
        "post /api/peer-connections/gen/disconnect ",
        "post /api/peer-connections/requests/req/withdraw ",
        "patch /api/peer-connections/peers/peer ",
        "get /api/peer-connections/gen/history ",
    ];
    assert_eq!(requests.len(), routes.len());
    for (wire, route) in requests.iter().zip(routes) {
        assert!(wire.starts_with(route), "{route}");
    }
    assert_eq!(requests[7], requests[8]);
    // Withdraw sends no body.
    assert!(requests[10].contains("x-agent-interface-request-id: withdraw-key\r\n"));
    assert!(requests[10].ends_with("\r\n\r\n"));
    for (request, (key, body)) in requests[4..12]
        .iter()
        .filter(|r| !r.contains("withdraw-key"))
        .zip([
            ("invite-key", json!({"peer_id":"peer","local_name":"ops"})),
            ("accept-key", json!({"action":"accept","local_name":"ops"})),
            ("gate-key", json!({"direction":"incoming","policy":"auto"})),
            (
                "decision-key",
                json!({"action":"ask_to_revise","note":"change"}),
            ),
            (
                "decision-key",
                json!({"action":"ask_to_revise","note":"change"}),
            ),
            ("disconnect-key", json!({})),
            ("rename-key", json!({"local_name":null})),
        ])
    {
        assert!(request.contains(&format!("x-agent-interface-request-id: {key}\r\n")));
        assert_eq!(
            serde_json::from_str::<Value>(request.split_once("\r\n\r\n").unwrap().1).unwrap(),
            body
        );
    }
}

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("../peers/fixtures/", $name, ".json"))
    };
}

fn parse<T: serde::de::DeserializeOwned>(text: &str) -> T {
    serde_json::from_str(text).unwrap()
}

#[test]
fn service_fixtures_parse_into_the_client_shapes() {
    use super::super::peers::{
        Answer, DeliveryState, History, Invitation, Message, Overview, Peer, Receipt, Renamed,
        RequestEndReason, RequestEnded, Reviews,
    };
    let overview: Overview = parse(fixture!("peer-overview"));
    assert_eq!(overview.pending_reviews, 2);
    assert_eq!(overview.invitations[1].state, "declined");
    assert_eq!(overview.connections[0].gates.outgoing, Policy::Review);
    assert_eq!(
        overview.invitations[0].display_name.as_deref(),
        Some("Second peer")
    );
    assert_eq!(
        overview.connections[0].display_name.as_deref(),
        Some("Example peer")
    );
    let answer: Answer = parse(fixture!("peer-invitation-accepted"));
    assert_eq!(
        answer.invitation.generation.as_deref(),
        Some(answer.connection.unwrap().connection.generation.as_str())
    );
    let history: History = parse(fixture!("peer-history"));
    assert_eq!(history.older.as_deref(), Some("p1-example-cursor"));
    assert!(matches!(history.items[1].receipt, Receipt::Uncertain));
    assert!(
        matches!(&history.items[3].receipt, Receipt::Confirmed { outcome, .. } if outcome == "declined")
    );
    // Written before homes recorded events, revisions and agents.
    let older: History = parse(fixture!("peer-history-older"));
    assert!(older.older.is_none());
    assert!(older.events.is_empty());
    assert!(
        older
            .items
            .iter()
            .all(|m| m.revision.is_none() && m.local_agent.is_none() && m.decided_at.is_none())
    );
    let refused = older
        .items
        .iter()
        .find(|m| m.state == "upload_failed")
        .unwrap();
    let failure = refused.upload_failure.as_ref().unwrap();
    assert_eq!(failure.code, "mailbox_full");
    assert_eq!(failure.retry_at.as_deref(), Some("2026-11-21T12:05:00Z"));
    let pending: Peer = parse(fixture!("peer-disconnect"));
    assert_eq!(pending.state, "revocation_pending");
    assert!(pending.revocation_failure.is_none());
    let refused: Peer = parse(fixture!("peer-disconnect-refused"));
    assert_eq!(refused.state, "revocation_pending");
    assert_eq!(
        refused.revocation_failure.unwrap().code,
        "generation_expired"
    );
    let reviews: Reviews = parse(fixture!("peer-reviews"));
    assert_eq!(reviews.items.len(), 2);
    let revoked: Message = parse(fixture!("peer-revoked-message"));
    assert_eq!(revoked.state, "revoked");
    let actions: Value = parse(fixture!("peer-actions"));
    for key in [
        "requester_after_decline",
        "requester_after_accept",
        "requester_sent",
        "recipient_after_withdraw",
    ] {
        let invitation: Invitation = serde_json::from_value(actions[key].clone()).unwrap();
        assert!(invitation.ended.is_none());
    }
    for (key, reason, code) in [
        ("requester_after_expiry", RequestEndReason::Lapsed, None),
        (
            "requester_after_refusal",
            RequestEndReason::Refused,
            Some("payload_too_large"),
        ),
        ("requester_superseded", RequestEndReason::Superseded, None),
    ] {
        let inv: Invitation = serde_json::from_value(actions[key].clone()).unwrap();
        let expected = RequestEnded {
            reason,
            code: code.map(str::to_owned),
        };
        assert_eq!(inv.ended, Some(expected));
    }
    // An unfamiliar `ended.reason` reads as `Unknown` for forward compatibility.
    let mut unfamiliar = actions["requester_after_expiry"].clone();
    unfamiliar["ended"] = json!({"reason": "future_reason"});
    let parsed: Invitation = serde_json::from_value(unfamiliar).unwrap();
    assert_eq!(
        parsed.ended,
        Some(RequestEnded {
            reason: RequestEndReason::Unknown,
            code: None,
        })
    );
    let withdrawn: Invitation = serde_json::from_value(actions["withdraw"].clone()).unwrap();
    assert_eq!(withdrawn.state, "withdrawn");
    assert!(withdrawn.answered_at.is_some() && withdrawn.delivery.is_none());
    let retrying: Invitation =
        serde_json::from_value(actions["requester_retrying_unreachable"].clone()).unwrap();
    let delivery = retrying.delivery.unwrap();
    assert_eq!(delivery.state, DeliveryState::Retrying);
    assert_eq!(delivery.code.as_deref(), Some("unreachable"));
    let renamed: Renamed = serde_json::from_value(actions["rename"]["response"].clone()).unwrap();
    assert_eq!(renamed.local_name.as_deref(), Some("Second peer (work)"));
    let accepted: Answer = serde_json::from_value(actions["accept"]["response"].clone()).unwrap();
    assert_eq!(accepted.invitation.name(), Some("Second peer (work)"));
    let refused: Overview = parse(fixture!("peer-overview-relay-refused"));
    let relay = refused.relay.unwrap();
    assert_eq!(
        (relay.state.as_str(), relay.code.as_deref()),
        ("refused", Some("unauthorized"))
    );
    let connected = &overview.connections[0];
    assert!(connected.ended_at.is_none() && connected.ended_by.is_none());
    for key in ["disconnect_requested", "disconnect_confirmed"] {
        serde_json::from_value::<Peer>(actions[key].clone()).unwrap();
    }
}

#[test]
fn removing_counts_a_repeat_as_removed_and_keeps_the_reason_for_a_refusal() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let actions: Value = parse(fixture!("peer-actions"));
    let unknown = json!({"detail":{"code":"not_found","message":"unknown","reason":"unknown"}});
    let server = serve(
        listener,
        vec![
            (200, identity),
            (204, Value::Null),
            (404, unknown),
            (404, json!({"detail":"Not Found"})),
            (409, actions["remove_refusals"]["not_disconnected"].clone()),
        ],
    );
    let c = profile.connect().unwrap();
    c.remove_peer_request("req", "remove-key").unwrap();
    c.remove_peer("gen", "remove-key").unwrap();
    assert!(matches!(
        c.remove_peer("gen", "other-key"),
        Err(AddError::Connection(Error::Refused(404)))
    ));
    let Err(AddError::Refused(reason)) = c.remove_peer("gen", "last-key") else {
        panic!("a conflict keeps its reason");
    };
    assert!(reason.starts_with("only a disconnected connection is removed"));
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("delete /api/peer-connections/requests/req "));
    assert!(requests[2].starts_with("delete /api/peer-connections/gen "));
    assert!(requests[1].ends_with("\r\n\r\n"));
}

#[test]
fn a_request_refused_for_want_of_pro_says_which_feature() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let refusal = json!({"detail":{"code":"pro_required","feature":"connections","message":"Connections need Pro."}});
    let _server = serve(listener, vec![(200, identity), (403, refusal)]);
    let c = profile.connect().unwrap();
    assert!(matches!(
        c.invite_peer("peer", None, "invite-key"),
        Err(AddError::NeedsPro(crate::pro::Feature::Connections))
    ));
}

#[test]
fn the_stream_goes_on_after_the_last_change_that_was_read() {
    let watch = |from: Option<&str>, body: &str| {
        let (_directory, connection, listener) = crate::transport::tests::served_connection();
        let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n{body}");
        let server = crate::transport::tests::serve_on(listener, None, reply, Duration::ZERO);
        let (mut cursor, mut reads) = (from.map(str::to_owned), 0);
        let ended = connection.watch_peers_with_cancel(
            &mut cursor,
            &crate::StreamCancel::new(),
            &mut || reads += 1,
        );
        assert_eq!(ended, Err(Error::Unavailable));
        let request = server.join().unwrap().to_lowercase();
        let asked = request
            .lines()
            .find_map(|line| line.strip_prefix("last-event-id: "));
        (asked.map(str::to_owned), cursor, reads)
    };
    let hello = "event: hello\ndata: {\"cursor\":\"first\"}\n\n";
    let change = "id: second\nevent: peer.connections.changed\ndata: {}\n\n";
    let second = || Some("second".to_owned());
    assert_eq!(watch(None, hello), (None, Some("first".to_owned()), 1));
    assert_eq!(
        watch(None, &format!("{hello}{change}")),
        (None, second(), 2)
    );
    // The hello of a stream opened again doesn't pass over what came meanwhile.
    assert_eq!(watch(Some("second"), hello), (second(), second(), 1));
    // A change that doesn't say where it stands starts the next stream anew.
    let resync = "event: resync\ndata: {}\n\n";
    assert_eq!(watch(Some("second"), resync), (second(), None, 1));
    // Nothing is read after a hello that can't be.
    let broken = format!("event: hello\ndata: {{}}\n\n{change}");
    assert_eq!(watch(None, &broken), (None, None, 0));
}
