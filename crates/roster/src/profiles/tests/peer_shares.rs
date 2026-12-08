use super::*;
use crate::profiles::peers::{
    Overview, Reviews, Share, ShareContent, ShareDetail, ShareKind, SharePage, ShareReason,
    ShareSource, ShareState,
};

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
