use super::*;
use crate::origin::Origin;
use crate::profiles::peers::{
    KeepError, Kept, KeptAs, NO_AGENT, NO_ROOM, Overview, Reviews, Share, ShareContent,
    ShareDetail, ShareKind, SharePage, ShareReason, ShareSource, ShareState, Shared, Verdict,
};
use crate::views::DocumentMetadata;

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("../peers/fixtures/", $name, ".json"))
    };
}

fn parse<T: serde::de::DeserializeOwned>(text: &str) -> T {
    serde_json::from_str(text).unwrap()
}

#[test]
fn the_services_share_fixtures_parse_into_the_client_shapes() {
    let overview: Overview = parse(fixture!("peer-overview"));
    assert_eq!(overview.pending_share_reviews, 1);
    // Older services sent no share count.
    let older: Overview =
        parse(r#"{"local_id":"o","invitations":[],"connections":[],"pending_reviews":0}"#);
    assert_eq!(older.pending_share_reviews, 0);

    let page: SharePage = parse(fixture!("peer-shares"));
    let states: Vec<ShareState> = page.items.iter().map(|share| share.state).collect();
    // Every state each direction takes, none read as unknown.
    assert!(!states.contains(&ShareState::Unknown));
    for state in [
        ShareState::Queued,
        ShareState::Sending,
        ShareState::Arrived,
        ShareState::Kept,
        ShareState::PendingReview,
        ShareState::Receiving,
    ] {
        assert!(states.contains(&state), "{state:?}");
    }
    assert!(
        page.items
            .iter()
            .all(|share| share.kind != ShareKind::Unknown)
    );
    assert!(
        page.items
            .iter()
            .filter(|share| share.reason.is_some())
            .all(|share| share.reason != Some(ShareReason::Unknown))
    );
    assert!(
        page.items
            .iter()
            .any(|share| matches!(share.source, Some(ShareSource::Sheet { .. })))
    );
    assert!(page.items.iter().any(|share| matches!(
        share.source,
        Some(ShareSource::Document {
            document_revision_id: 42
        })
    )));

    let document: ShareDetail = parse(fixture!("peer-share-document"));
    assert!(matches!(
        document.content,
        Some(ShareContent::Document { ref html }) if html.starts_with("<h1>Release plan</h1>")
    ));
    let sheet: ShareDetail = parse(fixture!("peer-share-sheet"));
    let Some(ShareContent::Sheet(sheet)) = sheet.content else {
        panic!("a kept Sheet carries its content");
    };
    assert!(sheet["workbook"].is_object() && sheet["results"].is_array());
    let dropped: ShareDetail = parse(fixture!("peer-share-dropped"));
    assert!(dropped.content.is_none() && dropped.share.state == ShareState::Kept);

    let reviews: Reviews = parse(fixture!("peer-reviews-shares"));
    assert_eq!(reviews.items.len(), 1);
    assert_eq!(reviews.shares.len(), 2);
    assert!(
        reviews
            .shares
            .iter()
            .all(|share| share.state == ShareState::PendingReview && share.review_arrival.is_some())
    );
    // A review page before shares had none.
    let older: Reviews = parse(fixture!("peer-reviews"));
    assert!(older.shares.is_empty());

    let actions: Value = parse(fixture!("peer-share-actions"));
    for key in [
        "share_document",
        "share_sheet",
        "keep_incoming",
        "decline_incoming",
    ] {
        serde_json::from_value::<Share>(actions[key]["response"].clone()).unwrap();
    }
    let flows: Value = parse(fixture!("peer-share-flows"));
    for (flow, steps) in flows.as_object().unwrap() {
        for step in steps.as_array().unwrap() {
            let share: Share = serde_json::from_value(step["share"].clone()).unwrap();
            assert_ne!(share.state, ShareState::Unknown, "{flow}");
        }
        // Each flow ends.
        let last: Share =
            serde_json::from_value(steps.as_array().unwrap().last().unwrap()["share"].clone())
                .unwrap();
        assert!(last.state.ended(), "{flow}");
    }
    let unknown: Share = serde_json::from_value({
        let mut share = actions["share_document"]["response"].clone();
        share["state"] = "later".into();
        share["kind"] = "deck".into();
        share["reason"] = "future".into();
        share["source"] = serde_json::json!({"deck_id": "d1"});
        share
    })
    .unwrap();
    assert_eq!(unknown.source, Some(ShareSource::Unknown {}));
    assert_eq!(
        (unknown.state, unknown.kind, unknown.reason),
        (
            ShareState::Unknown,
            ShareKind::Unknown,
            Some(ShareReason::Unknown)
        )
    );
}

#[test]
fn share_routes_name_the_connection_and_share_and_keep_the_request_key() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let actions: Value = parse(fixture!("peer-share-actions"));
    let shared = actions["share_document"]["response"].clone();
    let generation = shared["connection"]["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    let page: Value = parse(fixture!("peer-shares"));
    // Larger than other replies: a share's content alone may be 2 MiB.
    let mut detail: Value = parse(fixture!("peer-share-document"));
    detail["content"]["document"]["html"] = "x".repeat(3 * 1024 * 1024 / 2).into();
    let share_id = detail["share_id"].as_str().unwrap().to_owned();
    let foreign = {
        let mut page = page.clone();
        page["items"][0]["connection"]["generation"] = "another".into();
        page
    };
    let server = serve(
        listener,
        vec![
            (200, identity),
            (200, page),
            (200, detail),
            (200, shared.clone()),
            (200, actions["share_sheet"]["response"].clone()),
            (200, actions["share_sheet"]["response"].clone()),
            (200, actions["keep_incoming"]["response"].clone()),
            (200, actions["decline_incoming"]["response"].clone()),
            (204, Value::Null),
            (200, foreign),
            (200, shared),
        ],
    );
    let c = profile.connect().unwrap();
    assert!(
        !c.peer_shares(&generation, Some("older+1/="))
            .unwrap()
            .items
            .is_empty()
    );
    let read = c.peer_share(&generation, &share_id).unwrap();
    assert_eq!(read.share.share_id, share_id);
    assert!(read.content.is_some());
    c.share_with_peer(&generation, &Shared::Document { revision_id: 42 }, "k1")
        .unwrap();
    let sheet = |revision_id| Shared::Sheet {
        sheet_id: "s1",
        revision_id,
    };
    c.share_with_peer(&generation, &sheet(None), "k2").unwrap();
    c.share_with_peer(&generation, &sheet(Some("r2")), "k3")
        .unwrap();
    c.review_peer_share(&generation, "in1", Verdict::Keep, "k4")
        .unwrap();
    c.review_peer_share(&generation, "in2", Verdict::Decline, "k5")
        .unwrap();
    c.delete_peer_share(&generation, "in1", "k6").unwrap();
    // A share of another connection, or another share than asked, is refused.
    assert!(matches!(
        c.peer_shares(&generation, None),
        Err(Error::BindingMismatch)
    ));
    assert!(matches!(
        c.peer_share(&generation, "other"),
        Err(Error::BindingMismatch)
    ));
    // An ID that could leave its segment is never sent.
    assert!(matches!(
        c.peer_share(&generation, ".."),
        Err(Error::Invalid)
    ));
    let requests = server.join().unwrap();
    let root = format!("/api/peer-connections/{generation}/shares");
    let routes = [
        "get /api/profile ".to_owned(),
        format!("get {root}?before=older%2b1%2f%3d "),
        format!("get {root}/{share_id} "),
        format!("post {root} "),
        format!("post {root} "),
        format!("post {root} "),
        format!("post {root}/in1/review "),
        format!("post {root}/in2/review "),
        format!("delete {root}/in1 "),
        format!("get {root} "),
        format!("get {root}/other "),
    ];
    assert_eq!(requests.len(), routes.len());
    for (wire, route) in requests.iter().zip(&routes) {
        assert!(wire.starts_with(route.as_str()), "{route}");
    }
    let body = |request: &str| -> Value {
        serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    for (request, (key, expected)) in requests[3..8].iter().zip([
        ("k1", json!({"document": {"revision_id": 42}})),
        ("k2", json!({"sheet": {"sheet_id": "s1"}})),
        (
            "k3",
            json!({"sheet": {"sheet_id": "s1", "revision_id": "r2"}}),
        ),
        ("k4", json!({"decision": "pass"})),
        ("k5", json!({"decision": "decline"})),
    ]) {
        assert!(request.contains(&format!("x-backbone-request-id: {key}\r\n")));
        assert_eq!(body(request), expected);
    }
    assert!(requests[8].contains("x-backbone-request-id: k6\r\n"));
}

#[test]
fn a_refused_share_keeps_the_services_reason() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let actions: Value = parse(fixture!("peer-share-actions"));
    let refusals = &actions["refusals"];
    let status = |name: &str| match refusals[name]["detail"]["code"].as_str().unwrap() {
        "not_found" => 404,
        "conflict" => 409,
        "invalid_request" => 422,
        "outside_authority" => 403,
        code => panic!("{code}"),
    };
    let names = [
        "too_large",
        "queue_full",
        "already_decided",
        "ended",
        "not_deletable",
        "already_deleted",
    ];
    let mut replies = vec![(200, identity)];
    replies.extend(
        names
            .iter()
            .map(|name| (status(name), refusals[*name].clone())),
    );
    let server = serve(listener, replies);
    let c = profile.connect().unwrap();
    let document = Shared::Document { revision_id: 7 };
    let said = [
        c.share_with_peer("gen", &document, "k1").map(drop),
        c.share_with_peer("gen", &document, "k2").map(drop),
        c.review_peer_share("gen", "s", Verdict::Keep, "k3")
            .map(drop),
        c.review_peer_share("gen", "s", Verdict::Decline, "k4")
            .map(drop),
        c.delete_peer_share("gen", "s", "k5"),
        c.delete_peer_share("gen", "s", "k6"),
    ];
    for (name, said) in names.iter().zip(said) {
        let message = refusals[*name]["detail"]["message"].as_str().unwrap();
        assert_eq!(said, Err(AddError::Refused(message.into())), "{name}");
    }
    server.join().unwrap();
}

#[test]
fn a_kept_share_names_what_it_became_and_the_record_names_its_share() {
    let page: SharePage = parse(fixture!("peer-shares-kept-as"));
    let kept: Vec<_> = page
        .items
        .iter()
        .map(|share| share.kept_as.clone())
        .collect();
    assert_eq!(
        kept,
        [
            Some(KeptAs::Document {
                document_id: "019a8c3d6e207d4fab523a7c9d1e2f34".into()
            }),
            Some(KeptAs::Sheet {
                sheet_id: "019a8c3e00107c229d345e6f7a8b9c02".into()
            }),
        ]
    );
    let page: SharePage = parse(fixture!("peer-shares"));
    assert!(page.items.iter().all(|share| share.kept_as.is_none()));
    // A kind this client does not know, or one out of form, never makes the
    // share unreadable, and names nothing.
    let mut share: Value = parse(fixture!("peer-share-document"));
    for kept_as in [
        json!({"kind": "folder", "folder_id": "f"}),
        json!({"kind": "document"}),
        json!(7),
    ] {
        share["kept_as"] = kept_as;
        let read: ShareDetail = serde_json::from_value(share.clone()).unwrap();
        assert_eq!(read.share.kept_as, Some(KeptAs::Unknown));
    }

    let document: DocumentMetadata = parse(fixture!("document-origin"));
    assert!(document.valid());
    let Some(Origin::Share {
        connection,
        share_id,
        peer_name,
    }) = &document.origin
    else {
        panic!("{:?}", document.origin);
    };
    assert_eq!(connection.generation, "0190c3a2c1107a3b8c9d0e1f2a3b4c5d");
    assert_eq!(share_id, "0190c3a2c1107a3b8c9d0e1f2a3b4d24");
    assert_eq!(peer_name.as_deref(), Some("Dana's studio"));
    let sheet: crate::sheets::Record = parse(fixture!("sheet-origin"));
    assert!(sheet.valid());
    assert!(matches!(
        sheet.origin,
        Some(Origin::Share {
            peer_name: None,
            ..
        })
    ));
    for list in [fixture!("documents-origin"), fixture!("sheets-origin")] {
        let list: Value = parse(list);
        assert!(list["items"][0]["origin"].is_object());
    }
    let documents: Vec<DocumentMetadata> =
        serde_json::from_value(parse::<Value>(fixture!("documents-origin"))["items"].clone())
            .unwrap();
    assert!(documents[0].origin.is_some());
    let sheets: Vec<crate::sheets::Record> =
        serde_json::from_value(parse::<Value>(fixture!("sheets-origin"))["items"].clone()).unwrap();
    assert!(sheets[0].origin.is_some());

    // One made here has none; one out of form or of an unknown kind reads
    // as unknown; an empty peer name reads as none.
    let mut record: Value = parse(fixture!("document-origin"));
    record["origin"] = Value::Null;
    assert_eq!(parse_document(&record).origin, None);
    record.as_object_mut().unwrap().remove("origin");
    assert_eq!(parse_document(&record).origin, None);
    for origin in [
        json!({"kind": "import", "from": "x"}),
        json!({"kind": "share"}),
    ] {
        record["origin"] = origin;
        assert_eq!(parse_document(&record).origin, Some(Origin::Unknown));
    }
    let mut origin: Value = parse::<Value>(fixture!("document-origin"))["origin"].clone();
    origin["peer_name"] = " ".into();
    record["origin"] = origin;
    assert!(matches!(
        parse_document(&record).origin,
        Some(Origin::Share {
            peer_name: None,
            ..
        })
    ));
}

fn parse_document(record: &Value) -> DocumentMetadata {
    serde_json::from_value(record.clone()).unwrap()
}

#[test]
fn keep_as_names_the_share_and_answers_the_record_it_made() {
    let (dir, listener, socket) = crate::transport::tests::local_listener();
    let (profile, identity) = profile_at(dir.path(), &socket);
    let keep: Value = parse(fixture!("peer-share-keep-as"));
    let document = keep["keep_document"]["response"].clone();
    let sheet = keep["keep_sheet"]["response"].clone();
    let generation = document["record"]["origin"]["connection"]["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    let share_id = |reply: &Value| {
        reply["record"]["origin"]["share_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (document_share, sheet_share) = (share_id(&document), share_id(&sheet));
    let busy = json!({"detail": {"code": "calculation_busy", "message": "busy"}});
    let refusals = &keep["refusals"];
    let names = [
        "unknown",
        "pending_review",
        "not_kept",
        "deleted",
        "content_gone",
        "agent_required",
        "agent_not_allowed",
        "author_not_found",
    ];
    let status = |name: &str| match refusals[name]["detail"]["code"].as_str().unwrap() {
        "not_found" => 404,
        "conflict" => 409,
        "invalid_request" => 422,
        code => panic!("{code}"),
    };
    let mut replies = vec![
        (200, identity),
        (
            keep["keep_document"]["status"].as_u64().unwrap() as u16,
            document.clone(),
        ),
        (keep["keep_sheet"]["status"].as_u64().unwrap() as u16, sheet),
        (
            keep["repeat"]["status"].as_u64().unwrap() as u16,
            keep["repeat"]["response"].clone(),
        ),
        // Another share's record, and a record out of form.
        (201, document.clone()),
        (201, {
            let mut wrong = document.clone();
            wrong["record"]["content_sha256"] = "short".into();
            wrong
        }),
        (503, busy),
        (
            503,
            json!({"detail": {"code": "unavailable", "message": "later"}}),
        ),
        // Over the Document or Sheet limits, with a reason and without.
        (
            507,
            json!({"detail": {"code": "storage_full", "message": "No room left."}}),
        ),
        (507, json!({})),
        (
            429,
            json!({"detail": {"code": "rate_limited", "message": "Too many."}}),
        ),
        // The agent named is not registered: 404 without a reason.
        (404, json!({"detail": {"code": "not_found"}})),
        (404, json!({"detail": {"code": "not_found"}})),
        // A Document for a keep that named an agent.
        (201, document.clone()),
    ];
    replies.extend(
        names
            .iter()
            .map(|name| (status(name), refusals[*name].clone())),
    );
    let server = serve(listener, replies);
    let c = profile.connect().unwrap();

    let Kept::Document(made) = c
        .keep_peer_share_as(&generation, &document_share, None, "k1")
        .unwrap()
    else {
        panic!("not a Document");
    };
    assert_eq!(made.document_id, "019a8c3d6e207d4fab523a7c9d1e2f34");
    let Kept::Sheet(made) = c
        .keep_peer_share_as(&generation, &sheet_share, Some("example-agent"), "k2")
        .unwrap()
    else {
        panic!("not a Sheet");
    };
    assert_eq!(
        made.sheet_id.to_string(),
        "019a8c3e00107c229d345e6f7a8b9c02"
    );
    // A repeat answers the first keep's revision, whichever agent it names.
    assert!(matches!(
        c.keep_peer_share_as(&generation, &sheet_share, Some("another-agent"), "k3"),
        Ok(Kept::Sheet(_))
    ));
    assert!(matches!(
        c.keep_peer_share_as(&generation, &sheet_share, None, "k4"),
        Err(KeepError::Connection(Error::BindingMismatch))
    ));
    assert!(matches!(
        c.keep_peer_share_as(&generation, &document_share, None, "k5"),
        Err(KeepError::Connection(Error::Invalid))
    ));
    assert!(matches!(
        c.keep_peer_share_as(&generation, &sheet_share, Some("a"), "k6"),
        Err(KeepError::Busy)
    ));
    assert!(matches!(
        c.keep_peer_share_as(&generation, &sheet_share, Some("a"), "k7"),
        Err(KeepError::Connection(_))
    ));
    let refused = |said: Result<Kept, KeepError>, expected: &str| {
        assert!(
            matches!(&said, Err(KeepError::Refused(reason)) if reason == expected),
            "{said:?}"
        );
    };
    refused(
        c.keep_peer_share_as(&generation, &sheet_share, Some("a"), "l1"),
        "No room left.",
    );
    refused(
        c.keep_peer_share_as(&generation, &sheet_share, Some("a"), "l2"),
        NO_ROOM,
    );
    refused(
        c.keep_peer_share_as(&generation, &document_share, None, "l3"),
        "Too many.",
    );
    refused(
        c.keep_peer_share_as(&generation, &sheet_share, Some("gone"), "l4"),
        NO_AGENT,
    );
    // Without an agent, a bare 404 says nothing more than the status.
    assert!(matches!(
        c.keep_peer_share_as(&generation, &document_share, None, "l5"),
        Err(KeepError::Connection(Error::Refused(404)))
    ));
    assert!(matches!(
        c.keep_peer_share_as(&generation, &document_share, Some("a"), "l6"),
        Err(KeepError::Connection(Error::Invalid))
    ));
    for (index, name) in names.iter().enumerate() {
        let said = c.keep_peer_share_as(&generation, "s", None, &format!("r{index}"));
        let message = refusals[*name]["detail"]["message"].as_str().unwrap();
        assert!(
            matches!(&said, Err(KeepError::Refused(reason)) if reason == message),
            "{name}: {said:?}"
        );
    }
    // An ID that could leave its segment is never sent.
    assert!(matches!(
        c.keep_peer_share_as(&generation, "..", None, "k8"),
        Err(KeepError::Connection(Error::Invalid))
    ));

    let requests = server.join().unwrap();
    let root = format!("/api/peer-connections/{generation}/shares");
    let body = |request: &str| -> Value {
        serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
    };
    for (request, (share, key, expected)) in requests[1..4].iter().zip([
        (&document_share, "k1", json!({})),
        (&sheet_share, "k2", json!({"agent": "example-agent"})),
        (&sheet_share, "k3", json!({"agent": "another-agent"})),
    ]) {
        assert!(request.starts_with(&format!("post {root}/{share}/keep-as ")));
        assert!(request.contains(&format!("x-backbone-request-id: {key}\r\n")));
        assert_eq!(body(request), expected);
    }
    assert_eq!(requests.len(), 1 + 13 + names.len());
}
