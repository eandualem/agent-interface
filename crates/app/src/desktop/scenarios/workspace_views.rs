//! Workspace views place retention, Jump navigation, and Connections
//! Keep-as-document scenarios (18-20).
//!
//! Contract fixtures referenced in this file:
//! - `crates/roster/src/views/fixtures/document-summary.json`
//! - `crates/roster/src/views/fixtures/agent-plans.json`
//! - `crates/roster/src/views/fixtures/agent-plan.json`
//! - `crates/roster/tests/fixtures/sheets-api.json`
//! - `crates/roster/tests/fixtures/interactions/{summary,history,detail,state-spans}.json`
//! - `crates/roster/src/profiles/peers/fixtures/{peer-overview,peer-reviews,peer-history,peer-shares,peer-share-keep-as}.json`
//! - `crates/roster/tests/fixtures/swarms-integration.json`
//!
//! Note: inline payloads for `GET /api/responses?` and `GET /api/documents/{id}/revisions?limit=1`
//! match `crates/roster/src/views/{reports,documents}.rs` directly because no upstream JSON
//! fixture exists for those two list envelopes.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use agent_interface_core::{View, ViewKind};
use agent_interface_roster::profiles::peers::Generation;
use agent_interface_test_support::TmuxServer;
use gpui::TestAppContext;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    close_browser, jump_chord, next_tab_chord, next_workspace_chord, open_bound_browser,
    reload_layout, route_default_backbone, start_tmux_session, terminal_screen_text,
    wait_for_request, wait_for_request_prefix, wait_for_save, wait_for_terminal_text, wait_until,
};
use crate::desktop::peer_inbox::Selection as PeerSelection;
use crate::desktop::tests::{FakeBackbone, FakeReply};
use crate::desktop::views::Section;

const DOCUMENT_SUMMARY_FIXTURE: &str =
    include_str!("../../../../roster/src/views/fixtures/document-summary.json");
const AGENT_PLANS_FIXTURE: &str =
    include_str!("../../../../roster/src/views/fixtures/agent-plans.json");
const AGENT_PLAN_FIXTURE: &str =
    include_str!("../../../../roster/src/views/fixtures/agent-plan.json");
const SHEETS_API_FIXTURE: &str = include_str!("../../../../roster/tests/fixtures/sheets-api.json");
const INTERACTIONS_SUMMARY_FIXTURE: &str =
    include_str!("../../../../roster/tests/fixtures/interactions/summary.json");
const INTERACTIONS_HISTORY_FIXTURE: &str =
    include_str!("../../../../roster/tests/fixtures/interactions/history.json");
const INTERACTIONS_DETAIL_FIXTURE: &str =
    include_str!("../../../../roster/tests/fixtures/interactions/detail.json");
const INTERACTIONS_SPANS_FIXTURE: &str =
    include_str!("../../../../roster/tests/fixtures/interactions/state-spans.json");
const PEER_OVERVIEW_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/peers/fixtures/peer-overview.json");
const PEER_REVIEWS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/peers/fixtures/peer-reviews.json");
const PEER_HISTORY_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/peers/fixtures/peer-history.json");
const PEER_SHARES_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/peers/fixtures/peer-shares.json");
const PEER_SHARE_KEEP_AS_FIXTURE: &str =
    include_str!("../../../../roster/src/profiles/peers/fixtures/peer-share-keep-as.json");
const SWARMS_INTEGRATION_FIXTURE: &str =
    include_str!("../../../../roster/tests/fixtures/swarms-integration.json");

const BUILDER_ID: &str = "019a7b201f007a528b136c4d2e9f0a17";
const DIRECTION_ID: &str = "019b0d4e000001017a108b203c40d5e6";
const WORK_ID: &str = "019b0d4e000001027a108b203c40d5e6";
const SHEET_ID: &str = "674071ef70e145c9ba59e9d4a9fae63a";
const SECOND_TAB_ID: &str = "ae6e262b083c5562b8a279943bb70ec6";
const INTERACTION_AGENT_ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const INTERACTION_DETAIL_ID: &str = "11111111111111111111111111111111";

const PEER_ID: &str = "v1:4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b";
const PEER_GEN_ID: &str = "0190c3a2c1107a3b8c9d0e1f2a3b4c5d";
const KEPT_INCOMING_SHARE_ID: &str = "0190c3a2c1107a3b8c9d0e1f2a3b4d0e";

/// Scenario 18:
/// In bound `Browser`, open Responses (open unread record), Documents (open revision),
/// Plans (zoom into work item), Sheets (open workbook + second tab), and Interactions
/// (select agent + open detail); switch tabs and workspaces and return confirming each
/// view retains its open place, then leave back to empty-pane chooser.
#[gpui::test]
fn workspace_views_keep_place_across_tab_and_workspace_switches(cx: &mut TestAppContext) {
    let tmux_dir = tempfile::tempdir().unwrap();
    let tmux_socket = tmux_dir.path().join("tmux.sock");
    let backbone = FakeBackbone::start_with_tmux("views-place", Some(tmux_socket.clone()));
    route_default_backbone(&backbone);

    // 1. Responses fixture routes (list + individual response detail).
    let response_101 = json!({
        "id": 101,
        "author_name": "builder",
        "author_id": BUILDER_ID,
        "agent_name": "builder",
        "created_at": "2026-12-05T15:00:00Z",
        "conversation_id": "101",
        "response": {
            "question": "Is the release artifact ready?",
            "answer": "Signed build passed verification.",
            "action": "Ready to ship"
        },
        "superseded_by": null,
        "blocks": [],
        "part_of": null
    });
    backbone.route_prefix(
        "GET",
        "/api/responses?",
        FakeReply::ok(json!({
            "items": [response_101],
            "has_more": false,
            "next_before_id": null
        })),
    );
    backbone.route("GET", "/api/responses/101", FakeReply::ok(&response_101));

    // 2. Documents fixture routes.
    let doc_detail: Value =
        serde_json::from_str(DOCUMENT_SUMMARY_FIXTURE).expect("document summary fixture");
    let doc_list_item = json!({
        "id": doc_detail["id"],
        "document_id": doc_detail["document_id"],
        "author_id": doc_detail["author_id"],
        "author_name": doc_detail["author_name"],
        "agent_name": doc_detail["agent_name"],
        "title": doc_detail["title"],
        "summary": doc_detail["summary"],
        "created_at": doc_detail["created_at"],
        "content_bytes": doc_detail["content_bytes"],
        "content_sha256": doc_detail["content_sha256"],
        "supersedes_id": doc_detail["supersedes_id"],
        "superseded_by": doc_detail["superseded_by"],
    });
    backbone.route(
        "GET",
        "/api/documents?limit=100",
        FakeReply::ok(
            json!({ "items": [doc_list_item], "has_more": false, "next_before_id": null }),
        ),
    );
    backbone.route(
        "GET",
        "/api/documents/41",
        FakeReply::raw(200, DOCUMENT_SUMMARY_FIXTURE),
    );

    // 3. Plans fixture routes.
    backbone.route(
        "GET",
        "/api/agent-plans",
        FakeReply::raw(200, AGENT_PLANS_FIXTURE),
    );
    backbone.route_prefix(
        "GET",
        &format!("/api/agent-plans/{BUILDER_ID}"),
        FakeReply::raw(200, AGENT_PLAN_FIXTURE),
    );

    // 4. Sheets fixture routes (workbook + both tabs, matching requested `order=view`).
    let sheets_fixture: Value =
        serde_json::from_str(SHEETS_API_FIXTURE).expect("sheets api fixture");
    let mut first_range = sheets_fixture["range"].clone();
    first_range["order"] = json!("view");
    let second_range = json!({
        "sheet_id": SHEET_ID,
        "revision_id": sheets_fixture["metadata"]["revision_id"],
        "tab_id": SECOND_TAB_ID,
        "order": "view",
        "total_rows": 1,
        "total_columns": 1,
        "rows": [{ "row_id": "11111111111111111111111111111111", "index": 1 }],
        "columns": [{ "column_id": "22222222222222222222222222222222", "index": 1 }],
        "cells": [{
            "row_id": "11111111111111111111111111111111",
            "column_id": "22222222222222222222222222222222",
            "display": "42",
            "input": { "kind": "number", "value": 42.0 },
            "number_format": null,
            "value": { "kind": "number", "value": 42.0 }
        }],
        "next_row_offset": null
    });
    backbone.route(
        "GET",
        "/api/sheets?limit=50",
        FakeReply::ok(&sheets_fixture["list"]),
    );
    backbone.route_prefix(
        "GET",
        &format!("/api/sheets/{SHEET_ID}/tabs/dd01fcfa08e254d49cdd3d91819966ed/range?"),
        FakeReply::ok(&first_range),
    );
    backbone.route_prefix(
        "GET",
        &format!("/api/sheets/{SHEET_ID}/tabs/{SECOND_TAB_ID}/range?"),
        FakeReply::ok(&second_range),
    );

    // 5. Interactions fixture routes.
    backbone.route_prefix(
        "GET",
        "/api/interactions/summary?",
        FakeReply::raw(200, INTERACTIONS_SUMMARY_FIXTURE),
    );
    backbone.route_prefix(
        "GET",
        "/api/interactions?",
        FakeReply::raw(200, INTERACTIONS_HISTORY_FIXTURE),
    );
    backbone.route_prefix(
        "GET",
        "/api/interactions/state-spans?",
        FakeReply::raw(200, INTERACTIONS_SPANS_FIXTURE),
    );
    backbone.route(
        "GET",
        &format!("/api/interactions/{INTERACTION_DETAIL_ID}"),
        FakeReply::raw(200, INTERACTIONS_DETAIL_FIXTURE),
    );

    let (dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);

    // Create a second workspace ("Notes") to switch away to later, then return to Workspace 1.
    let bound_ws_id = window
        .read_with(&vcx, |b, _| {
            b.layout.as_ref().unwrap().model().selected.clone()
        })
        .expect("bound workspace id");
    window
        .update(&mut vcx, |browser, window, cx| {
            let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
            proposed.add_workspace("Notes".into());
            proposed.selected = bound_ws_id.clone();
            browser.save_edit((base, proposed), window, cx);
        })
        .expect("add Notes workspace");
    wait_for_save(window, &mut vcx);
    let notes_ws_id = window
        .read_with(&vcx, |b, _| {
            b.layout
                .as_ref()
                .unwrap()
                .model()
                .workspaces
                .iter()
                .find(|w| w.name == "Notes")
                .unwrap()
                .id
                .clone()
        })
        .expect("Notes workspace id");

    // Helper: open a new tab (except for the first) in the bound workspace with a Workspace ViewPane on `section`.
    let open_section_tab = |first_tab: bool,
                            name: &str,
                            section: Section,
                            vcx: &mut gpui::VisualTestContext|
     -> (String, String) {
        if !first_tab {
            let before: Vec<String> = window
                .read_with(vcx, |browser, _| {
                    browser
                        .layout
                        .as_ref()
                        .unwrap()
                        .model()
                        .workspace()
                        .unwrap()
                        .tabs
                        .iter()
                        .map(|t| t.id.clone())
                        .collect()
                })
                .expect("tabs before add");
            window
                .update(vcx, |browser, window, cx| {
                    let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
                    assert!(proposed.add_tab(Some(name.into()), "/".into(), true));
                    browser.save_edit((base, proposed), window, cx);
                })
                .expect("add tab");
            wait_for_save(window, vcx);
            window
                .update(vcx, |browser, _, cx| {
                    let layout = browser.layout.as_mut().unwrap();
                    let new_tab = layout
                        .model()
                        .workspace()
                        .unwrap()
                        .tabs
                        .iter()
                        .find(|t| !before.contains(&t.id))
                        .expect("newly added tab")
                        .id
                        .clone();
                    assert!(layout.navigate_mut(|m| m.choose_tab(&new_tab)));
                    cx.notify();
                })
                .expect("select newly added tab");
            vcx.refresh().expect("draw newly added tab");
        }
        let (tab_id, pane_id) = window
            .read_with(vcx, |browser, _| {
                let model = browser.layout.as_ref().unwrap().model();
                let tab = model.tab().unwrap();
                let pane = model.pane().unwrap();
                (tab.id.clone(), pane.id.clone())
            })
            .expect("tab and pane id");
        window
            .update(vcx, |browser, window, cx| {
                assert!(browser.open_view(&pane_id, View::of(ViewKind::Reports), window, cx));
            })
            .expect("open Workspace view");
        wait_for_save(window, vcx);
        let vp = window
            .read_with(vcx, |browser, _| browser.views[pane_id.as_str()].0.clone())
            .expect("ViewPane entity");
        vp.update_in(vcx, |pane, window, cx| {
            pane.open_section(section, window, cx);
        });
        vcx.refresh().expect("draw section");
        (tab_id, pane_id)
    };

    // --- Tab 1: Responses (open unread record 101) ---
    let (resp_tab, resp_pane) = open_section_tab(true, "Responses", Section::Responses, &mut vcx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .views
            .get(&resp_pane)
            .is_some_and(|(vp, _)| vp.read(cx).shown_reports_count() == 1)
    });
    let resp_vp = window
        .read_with(&vcx, |b, _| b.views[&resp_pane].0.clone())
        .unwrap();
    let resp_entity_id = resp_vp.entity_id();
    let resp_cursor = backbone.request_cursor();
    resp_vp.update(&mut vcx, |pane, cx| {
        assert!(pane.open_first_report_for_test(cx));
    });
    wait_for_request(
        &backbone,
        &mut vcx,
        resp_cursor,
        "GET",
        "/api/responses/101",
    );
    vcx.refresh().expect("draw opened response");
    assert_eq!(
        resp_vp.read_with(&vcx, |p, _| p.open_report_id()),
        Some(101)
    );
    assert_eq!(
        resp_vp.read_with(&vcx, |p, _| p.open_response_answer()),
        Some("Signed build passed verification.".to_owned())
    );

    // --- Tab 2: Documents (open revision 41 and wait for served HTML body) ---
    let (doc_tab, doc_pane) = open_section_tab(false, "Documents", Section::Documents, &mut vcx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .views
            .get(&doc_pane)
            .is_some_and(|(vp, _)| vp.read(cx).shown_reports_count() == 1)
    });
    let doc_vp = window
        .read_with(&vcx, |b, _| b.views[&doc_pane].0.clone())
        .unwrap();
    let doc_entity_id = doc_vp.entity_id();
    doc_vp.update(&mut vcx, |pane, cx| {
        assert!(pane.open_first_report_for_test(cx));
    });
    wait_until(&mut vcx, window, |_, cx| {
        let p = doc_vp.read(cx);
        p.open_document_id() == Some(41)
            && p.open_document_served_html()
                .is_some_and(|html| html.contains("How the queue works"))
    });

    // --- Tab 3: Plans (zoom into work item) ---
    let (plan_tab, plan_pane) = open_section_tab(false, "Plans", Section::Plans, &mut vcx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .views
            .get(&plan_pane)
            .is_some_and(|(vp, _)| vp.read(cx).plans_ready(cx))
    });
    let plan_vp = window
        .read_with(&vcx, |b, _| b.views[&plan_pane].0.clone())
        .unwrap();
    let plan_entity_id = plan_vp.entity_id();
    plan_vp.update(&mut vcx, |pane, cx| {
        pane.zoom_plan_work_for_test(BUILDER_ID, DIRECTION_ID, WORK_ID, cx);
    });
    wait_until(&mut vcx, window, |_, cx| {
        plan_vp.read(cx).focused_plan_place(cx)
            == Some((
                BUILDER_ID.to_owned(),
                Some(DIRECTION_ID.to_owned()),
                Some(WORK_ID.to_owned()),
            ))
    });

    // --- Tab 4: Sheets (open workbook, then switch tabs on the open workbook) ---
    let (sheet_tab, sheet_pane) = open_section_tab(false, "Sheets", Section::Sheets, &mut vcx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .views
            .get(&sheet_pane)
            .is_some_and(|(vp, _)| vp.read(cx).sheets_catalog_ready(cx))
    });
    let sheet_vp = window
        .read_with(&vcx, |b, _| b.views[&sheet_pane].0.clone())
        .unwrap();
    let sheet_entity_id = sheet_vp.entity_id();
    sheet_vp.update(&mut vcx, |pane, cx| {
        assert!(pane.open_sheet_tab_for_test(SHEET_ID, None, cx));
    });
    wait_until(&mut vcx, window, |_, cx| {
        sheet_vp.read(cx).open_sheet_place(cx)
            == Some((
                SHEET_ID.to_owned(),
                "dd01fcfa08e254d49cdd3d91819966ed".to_owned(),
            ))
    });
    sheet_vp.update(&mut vcx, |pane, cx| {
        assert!(pane.select_open_sheet_tab_for_test(SECOND_TAB_ID, cx));
    });
    wait_until(&mut vcx, window, |_, cx| {
        sheet_vp.read(cx).open_sheet_place(cx)
            == Some((SHEET_ID.to_owned(), SECOND_TAB_ID.to_owned()))
    });

    // --- Tab 5: Interactions (select agent + open detail and wait for loaded body) ---
    let (inter_tab, inter_pane) =
        open_section_tab(false, "Interactions", Section::Interactions, &mut vcx);
    wait_until(&mut vcx, window, |browser, cx| {
        browser
            .views
            .get(&inter_pane)
            .is_some_and(|(vp, _)| vp.read(cx).interactions_ready(cx))
    });
    let inter_vp = window
        .read_with(&vcx, |b, _| b.views[&inter_pane].0.clone())
        .unwrap();
    let inter_entity_id = inter_vp.entity_id();
    inter_vp.update(&mut vcx, |pane, cx| {
        pane.open_interaction_agent_for_test(INTERACTION_AGENT_ID, cx);
    });
    wait_until(&mut vcx, window, |_, cx| {
        inter_vp.read(cx).interactions_has_history(cx)
    });
    inter_vp.update(&mut vcx, |pane, cx| {
        pane.open_interaction_detail_for_test(INTERACTION_DETAIL_ID, cx);
    });
    wait_until(&mut vcx, window, |_, cx| {
        let p = inter_vp.read(cx);
        p.open_interaction_place(cx)
            == (
                Some(INTERACTION_AGENT_ID.to_owned()),
                Some(INTERACTION_DETAIL_ID.to_owned()),
            )
            && p.open_interaction_detail_body(cx).as_deref()
                == Some("Illustrative fixture: inspect the test change.")
    });

    // --- Switch across workspace ("Notes") and back via real Browser shortcuts,
    //     then cycle through all 5 tabs via real NextTab shortcut ---
    let focus_nav = |vcx: &mut gpui::VisualTestContext| {
        window
            .update(vcx, |browser, window, cx| {
                if let Some(focus) = browser.navigation.clone() {
                    window.focus(&focus, cx);
                }
            })
            .expect("focus Browser navigation");
        vcx.refresh().expect("draw focused navigation");
    };

    focus_nav(&mut vcx);
    vcx.simulate_keystrokes(&next_workspace_chord());
    vcx.refresh().expect("draw Notes workspace");
    assert_eq!(
        window
            .read_with(&vcx, |b, _| b
                .layout
                .as_ref()
                .unwrap()
                .model()
                .selected
                .clone())
            .unwrap(),
        notes_ws_id,
        "NextWorkspace shortcut must switch to Notes workspace"
    );

    focus_nav(&mut vcx);
    vcx.simulate_keystrokes(&next_workspace_chord());
    vcx.refresh().expect("draw bound workspace");
    assert_eq!(
        window
            .read_with(&vcx, |b, _| b
                .layout
                .as_ref()
                .unwrap()
                .model()
                .selected
                .clone())
            .unwrap(),
        bound_ws_id,
        "NextWorkspace shortcut must wrap back to bound workspace"
    );

    let step_to_tab = |target_tab: &str, vcx: &mut gpui::VisualTestContext| {
        for _ in 0..5 {
            let current = window
                .read_with(vcx, |b, _| {
                    b.layout.as_ref().unwrap().model().tab().unwrap().id.clone()
                })
                .unwrap();
            if current == target_tab {
                return;
            }
            focus_nav(vcx);
            vcx.simulate_keystrokes(&next_tab_chord());
            vcx.refresh().expect("draw next tab");
        }
        panic!("NextTab shortcut never reached tab {target_tab}");
    };

    // Re-lookup every live ViewPane from `browser.views` after returning to each
    // tab, confirming the exact EntityId was retained (not recreated) AND its open
    // place + loaded reader content stayed intact.
    step_to_tab(&resp_tab, &mut vcx);
    let live_resp_vp = window
        .read_with(&vcx, |browser, cx| {
            let (vp, _) = browser
                .views
                .get(&resp_pane)
                .expect("Responses ViewPane retained in browser.views");
            assert_eq!(
                vp.entity_id(),
                resp_entity_id,
                "Responses ViewPane must be retained, not recreated"
            );
            let p = vp.read(cx);
            assert_eq!(
                p.open_report_id(),
                Some(101),
                "Responses must retain its open record across workspace/tab switches"
            );
            assert_eq!(
                p.open_response_answer().as_deref(),
                Some("Signed build passed verification.")
            );
            vp.clone()
        })
        .expect("check retained Responses ViewPane");

    step_to_tab(&doc_tab, &mut vcx);
    window
        .read_with(&vcx, |browser, cx| {
            let (vp, _) = browser
                .views
                .get(&doc_pane)
                .expect("Documents ViewPane retained in browser.views");
            assert_eq!(
                vp.entity_id(),
                doc_entity_id,
                "Documents ViewPane must be retained, not recreated"
            );
            let p = vp.read(cx);
            assert_eq!(
                p.open_document_id(),
                Some(41),
                "Documents must retain its open revision across workspace/tab switches"
            );
            assert!(
                p.open_document_served_html()
                    .is_some_and(|html| html.contains("How the queue works")),
                "Documents must retain its served HTML body across workspace/tab switches"
            );
        })
        .expect("check retained Documents ViewPane");

    step_to_tab(&plan_tab, &mut vcx);
    window
        .read_with(&vcx, |browser, cx| {
            let (vp, _) = browser
                .views
                .get(&plan_pane)
                .expect("Plans ViewPane retained in browser.views");
            assert_eq!(
                vp.entity_id(),
                plan_entity_id,
                "Plans ViewPane must be retained, not recreated"
            );
            assert_eq!(
                vp.read(cx).focused_plan_place(cx),
                Some((
                    BUILDER_ID.to_owned(),
                    Some(DIRECTION_ID.to_owned()),
                    Some(WORK_ID.to_owned()),
                )),
                "Plans must retain zoomed work item across workspace/tab switches"
            );
        })
        .expect("check retained Plans ViewPane");

    step_to_tab(&sheet_tab, &mut vcx);
    window
        .read_with(&vcx, |browser, cx| {
            let (vp, _) = browser
                .views
                .get(&sheet_pane)
                .expect("Sheets ViewPane retained in browser.views");
            assert_eq!(
                vp.entity_id(),
                sheet_entity_id,
                "Sheets ViewPane must be retained, not recreated"
            );
            assert_eq!(
                vp.read(cx).open_sheet_place(cx),
                Some((SHEET_ID.to_owned(), SECOND_TAB_ID.to_owned())),
                "Sheets must retain open workbook and second tab across workspace/tab switches"
            );
        })
        .expect("check retained Sheets ViewPane");

    step_to_tab(&inter_tab, &mut vcx);
    window
        .read_with(&vcx, |browser, cx| {
            let (vp, _) = browser
                .views
                .get(&inter_pane)
                .expect("Interactions ViewPane retained in browser.views");
            assert_eq!(
                vp.entity_id(),
                inter_entity_id,
                "Interactions ViewPane must be retained, not recreated"
            );
            let p = vp.read(cx);
            assert_eq!(
                p.open_interaction_place(cx),
                (
                    Some(INTERACTION_AGENT_ID.to_owned()),
                    Some(INTERACTION_DETAIL_ID.to_owned()),
                ),
                "Interactions must retain selected agent and detail across workspace/tab switches"
            );
            assert_eq!(
                p.open_interaction_detail_body(cx).as_deref(),
                Some("Illustrative fixture: inspect the test change."),
                "Interactions must retain loaded detail body without error"
            );
        })
        .expect("check retained Interactions ViewPane");

    // --- Each Workspace pane saves the feed it shows, so it reopens there ---
    let saved_feed = |vcx: &mut gpui::VisualTestContext| {
        wait_for_save(window, vcx);
        reload_layout(dir.path())
            .workspaces
            .iter()
            .flat_map(|space| &space.tabs)
            .flat_map(|tab| tab.tree.leaves())
            .find(|leaf| leaf.id == resp_pane)
            .and_then(|leaf| leaf.view.clone())
            .expect("saved Workspace pane")
            .feed
    };
    assert_eq!(saved_feed(&mut vcx), Some(Section::Responses));
    step_to_tab(&resp_tab, &mut vcx);
    live_resp_vp.update_in(&mut vcx, |pane, window, cx| {
        pane.open_section(Section::Plans, window, cx)
    });
    assert_eq!(saved_feed(&mut vcx), Some(Section::Plans));

    // --- Leave back to the empty-pane chooser ---
    live_resp_vp.update(&mut vcx, |pane, cx| pane.leave_for_test(cx));
    wait_for_save(window, &mut vcx);
    window
        .read_with(&vcx, |browser, _| {
            let leaf = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .pane()
                .expect("pane exists");
            assert!(leaf.empty, "leaving view must return pane to empty chooser");
            assert!(leaf.view.is_none());
            assert!(!browser.views.contains_key(&resp_pane));
        })
        .expect("verify pane returned to chooser");

    // Back on the chooser with the navigation holding the keyboard, letters
    // search: the first moves to the prompt, the rest are typed there.
    vcx.refresh().expect("draw chooser");
    window
        .update(&mut vcx, |browser, window, cx| {
            let navigation = browser.navigation.clone().expect("navigation focus");
            window.focus(&navigation, cx);
        })
        .expect("focus navigation");
    vcx.simulate_keystrokes("q u e");
    vcx.run_until_parked();
    window
        .read_with(&vcx, |browser, cx| {
            assert_eq!(
                browser.new_panes[&resp_pane].0.read(cx).query_for_test(),
                "que"
            );
        })
        .expect("typed into the chooser prompt");

    close_browser(window, &mut vcx);
    drop(backbone);
    drop(tmux_dir);
    drop(dir);
}

/// Scenario 19:
/// In `Browser` with two workspaces (one bound to `FakeBackbone` with a live tmux
/// agent), open Jump (`Cmd-K` / `Ctrl-K`) to jump to a tab in the other workspace,
/// then open Jump again to focus/open the agent's pane.
#[gpui::test]
fn jump_navigates_across_workspaces_to_tab_and_agent(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("private tmux server");
    let tmux_socket = tmux.socket().expect("tmux socket");
    start_tmux_session(&tmux, "worker", "JUMP_AGENT_READY");

    let backbone = FakeBackbone::start_with_tmux("jump-bb", Some(tmux_socket));
    route_default_backbone(&backbone);
    let mut agents: Value =
        serde_json::from_str(SWARMS_INTEGRATION_FIXTURE).expect("swarms-integration fixture");
    let local_machine = backbone.connection().identity().installation_id.clone();
    let mut worker = agents["items"][0].clone();
    worker["name"] = json!("worker");
    worker["session"] = json!("worker");
    worker["state"] = json!("idle");
    worker["machine"]["id"] = json!(local_machine);
    agents["items"] = json!([worker]);
    backbone.route("GET", "/api/agents", FakeReply::ok(agents));

    let (dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);

    // Wait for bound workspace's roster to include "worker", attach "worker" in Tab 1,
    // add Tab 2 "DeployChecklist", and create a second standalone workspace "Scratch" (selected).
    wait_until(&mut vcx, window, |browser, _| {
        browser
            .active_agents()
            .and_then(|a| a.names())
            .is_some_and(|names| names.iter().any(|n| n == "worker"))
    });
    let bound_ws_id = window
        .read_with(&vcx, |b, _| {
            b.layout.as_ref().unwrap().model().selected.clone()
        })
        .unwrap();
    let worker_pane_id = window
        .update(&mut vcx, |browser, window, cx| {
            let pane_id = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .pane()
                .unwrap()
                .id
                .clone();
            assert!(browser.attach_into(&pane_id, "worker", None, window, cx));
            pane_id
        })
        .expect("attach worker");
    wait_for_save(window, &mut vcx);
    wait_for_terminal_text(window, &mut vcx, &worker_pane_id, "JUMP_AGENT_READY");

    window
        .update(&mut vcx, |browser, window, cx| {
            let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
            assert!(proposed.add_tab(Some("DeployChecklist".into()), "/".into(), true));
            proposed.add_workspace("Scratch".into());
            browser.save_edit((base, proposed), window, cx);
        })
        .expect("add DeployChecklist tab and Scratch workspace");
    wait_for_save(window, &mut vcx);

    // Ensure we start on Scratch (the standalone workspace).
    let scratch_ws_id = window
        .read_with(&vcx, |b, _| {
            b.layout
                .as_ref()
                .unwrap()
                .model()
                .workspaces
                .iter()
                .find(|w| w.name == "Scratch")
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    window
        .update(&mut vcx, |browser, _, cx| {
            assert!(
                browser
                    .layout
                    .as_mut()
                    .unwrap()
                    .navigate_mut(|m| m.choose_workspace(&scratch_ws_id))
            );
            cx.notify();
        })
        .expect("select Scratch workspace");
    vcx.refresh().expect("draw Scratch workspace");

    // 1. Open Jump via real shortcut (Cmd-K / Ctrl-K), type "DeployChecklist", Enter.
    vcx.simulate_keystrokes(&jump_chord());
    vcx.refresh().expect("draw Jump popover");
    assert!(window.read_with(&vcx, |b, _| b.jump.is_some()).unwrap());
    vcx.simulate_input("DeployChecklist");
    vcx.refresh().expect("draw filtered Jump hits");
    vcx.simulate_keystrokes("enter");
    vcx.refresh().expect("draw jumped tab");

    window
        .read_with(&vcx, |browser, _| {
            let model = browser.layout.as_ref().unwrap().model();
            assert_eq!(model.selected, bound_ws_id);
            assert_eq!(model.tab().unwrap().name, "DeployChecklist");
            assert!(browser.jump.is_none());
        })
        .expect("verify Jump landed on DeployChecklist in bound workspace");

    // 2. Open Jump again via real shortcut, type "worker", Enter -> focuses agent pane.
    vcx.simulate_keystrokes(&jump_chord());
    vcx.refresh().expect("draw Jump popover for agent");
    assert!(window.read_with(&vcx, |b, _| b.jump.is_some()).unwrap());
    vcx.simulate_input("worker");
    vcx.refresh().expect("draw filtered worker hit");
    vcx.simulate_keystrokes("enter");
    vcx.refresh().expect("draw focused worker pane");

    window
        .read_with(&vcx, |browser, _| {
            let model = browser.layout.as_ref().unwrap().model();
            assert_eq!(model.selected, bound_ws_id);
            assert_eq!(model.pane().unwrap().id, worker_pane_id);
            assert_eq!(
                model
                    .pane()
                    .unwrap()
                    .attachment
                    .as_ref()
                    .map(|a| a.session.as_str()),
                Some("worker")
            );
        })
        .expect("verify Jump focused worker pane");
    assert!(terminal_screen_text(window, &vcx, &worker_pane_id).contains("JUMP_AGENT_READY"));

    close_browser(window, &mut vcx);
    drop(backbone);
    drop(tmux);
    drop(dir);
}

/// Scenario 20:
/// Open Connections from bound sidebar in `Browser`, choose `Keep as document`
/// on a kept incoming share (`POST` to `FakeBackbone`), then click `Open document` ->
/// `Browser` splits beside Connections, persists split to `layouts.db`, and opens
/// that Document in a Workspace `ViewPane`.
#[gpui::test]
fn connections_keep_share_as_document_opens_document_beside(cx: &mut TestAppContext) {
    let tmux_dir = tempfile::tempdir().unwrap();
    let tmux_socket = tmux_dir.path().join("tmux.sock");
    let backbone = FakeBackbone::start_with_tmux("conn-keep-doc", Some(tmux_socket.clone()));
    route_default_backbone(&backbone);
    backbone.enable_peer_stream();

    let overview: Value =
        serde_json::from_str(PEER_OVERVIEW_FIXTURE).expect("peer overview fixture");
    let reviews: Value = serde_json::from_str(PEER_REVIEWS_FIXTURE).expect("peer reviews fixture");
    let history: Value = serde_json::from_str(PEER_HISTORY_FIXTURE).expect("peer history fixture");
    let shares_before: Value =
        serde_json::from_str(PEER_SHARES_FIXTURE).expect("peer shares fixture");
    let keep_as_fixture: Value =
        serde_json::from_str(PEER_SHARE_KEEP_AS_FIXTURE).expect("peer share keep-as fixture");

    let mut keep_reply = keep_as_fixture["keep_document"]["response"].clone();
    keep_reply["record"]["origin"]["share_id"] = json!(KEPT_INCOMING_SHARE_ID);
    let kept_doc_id = keep_reply["record"]["document_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let kept_rev_id = keep_reply["record"]["id"].as_u64().unwrap();

    // Build the post-keep shares page where the kept incoming share now carries `kept_as`.
    let mut shares_after = shares_before.clone();
    for item in shares_after["items"].as_array_mut().unwrap() {
        if item["share_id"] == KEPT_INCOMING_SHARE_ID {
            item["kept_as"] = json!({
                "kind": "document",
                "document_id": kept_doc_id,
            });
        }
    }

    // Build the stored document detail for revision `kept_rev_id` with exact valid SHA-256.
    let doc_html = "<!doctype html><html><body><h1>Release plan</h1></body></html>";
    let digest = format!("{:x}", Sha256::digest(doc_html.as_bytes()));
    let mut doc_body = keep_reply["record"].clone();
    doc_body["content_bytes"] = json!(doc_html.len());
    doc_body["content_sha256"] = json!(digest);
    doc_body["html"] = json!(doc_html);

    let shares_path = format!("/api/peer-connections/{PEER_GEN_ID}/shares");
    let keep_path =
        format!("/api/peer-connections/{PEER_GEN_ID}/shares/{KEPT_INCOMING_SHARE_ID}/keep-as");
    let rev_path = format!("/api/documents/{kept_doc_id}/revisions?limit=1");
    let doc_path = format!("/api/documents/{kept_rev_id}");

    backbone.route("GET", "/api/peer-connections", FakeReply::ok(&overview));
    backbone.route(
        "GET",
        "/api/peer-connections/reviews",
        FakeReply::ok(&reviews),
    );
    backbone.route(
        "GET",
        &format!("/api/peer-connections/{PEER_GEN_ID}/history"),
        FakeReply::ok(&history),
    );
    // Transition GET .../shares atomically to `shares_after` ONLY inside POST .../keep-as.
    let kept = Arc::new(AtomicBool::new(false));
    {
        let kept = Arc::clone(&kept);
        let before = shares_before.clone();
        let after = shares_after.clone();
        backbone.route_fn("GET", &shares_path, move |_| {
            if kept.load(Ordering::Acquire) {
                FakeReply::ok(&after)
            } else {
                FakeReply::ok(&before)
            }
        });
    }
    {
        let kept = Arc::clone(&kept);
        let reply = keep_reply.clone();
        backbone.route_fn("POST", &keep_path, move |req| {
            if serde_json::from_slice::<Value>(&req.body).ok() != Some(json!({}))
                || req.header("x-backbone-request-id").is_none()
            {
                return FakeReply::raw(400, "unexpected keep-as request");
            }
            kept.store(true, Ordering::Release);
            FakeReply::json(201, &reply)
        });
    }
    backbone.route(
        "GET",
        &rev_path,
        FakeReply::ok(json!({
            "items": [{
                "revision_id": kept_rev_id.to_string(),
                "created_at": doc_body["created_at"],
                "author_id": doc_body["author_id"],
                "author_name": doc_body["author_name"],
                "agent_name": doc_body["agent_name"],
            }]
        })),
    );
    backbone.route("GET", &doc_path, FakeReply::ok(&doc_body));
    backbone.route_prefix(
        "GET",
        "/api/documents?",
        FakeReply::ok(json!({ "items": [], "has_more": false, "next_before_id": null })),
    );

    let (dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);

    // Open Connections from the bound sidebar.
    window
        .update(&mut vcx, |browser, window, cx| {
            let target = browser.creation_target().expect("creation target");
            assert!(browser.open_connections(Some(&target), None, false, window, cx));
        })
        .expect("open Connections from sidebar");
    wait_for_save(window, &mut vcx);

    let conn_pane_id = window
        .read_with(&vcx, |b, _| {
            b.layout
                .as_ref()
                .unwrap()
                .model()
                .pane()
                .unwrap()
                .id
                .clone()
        })
        .expect("connections pane id");
    wait_until(&mut vcx, window, |browser, _| {
        browser.views.contains_key(&conn_pane_id)
    });
    let conn_vp = window
        .read_with(&vcx, |b, _| b.views[&conn_pane_id].0.clone())
        .unwrap();

    // Select the connected peer and wait for the kept incoming document share.
    conn_vp.update(&mut vcx, |pane, cx| {
        pane.pick_peer(
            PeerSelection::Peer(Generation {
                peer_id: PEER_ID.into(),
                generation: PEER_GEN_ID.into(),
            }),
            cx,
        );
    });
    wait_until(&mut vcx, window, |_, cx| {
        conn_vp
            .read(cx)
            .connections_share_ready(KEPT_INCOMING_SHARE_ID, cx)
    });

    // Submit `Keep as document` -> POST .../keep-as flips GET .../shares atomically
    // inside the server handler, and Connections refreshes automatically with no manual re-pick.
    let keep_cursor = backbone.request_cursor();
    conn_vp.update_in(&mut vcx, |pane, window, cx| {
        assert!(pane.connections_keep_share_as_document_for_test(
            KEPT_INCOMING_SHARE_ID,
            window,
            cx
        ));
    });
    let keep_req = wait_for_request(&backbone, &mut vcx, keep_cursor, "POST", &keep_path);
    assert_eq!(keep_req.json(), json!({}));
    assert!(
        keep_req.header("x-backbone-request-id").is_some(),
        "Keep as document POST must carry X-Backbone-Request-ID"
    );
    assert!(kept.load(Ordering::Acquire));

    // Wait for the refreshed share card to show `kept_as` pointing at `kept_doc_id`.
    wait_until(&mut vcx, window, |_, cx| {
        conn_vp
            .read(cx)
            .connections_share_kept_document_id(KEPT_INCOMING_SHARE_ID, cx)
            .as_deref()
            == Some(kept_doc_id.as_str())
    });

    // Click "Open document" -> Browser splits beside Connections and opens Document 57.
    let open_cursor = backbone.request_cursor();
    conn_vp.update(&mut vcx, |pane, cx| {
        assert!(pane.connections_open_kept_document_for_test(KEPT_INCOMING_SHARE_ID, cx));
    });
    wait_for_save(window, &mut vcx);

    // Verify Browser split beside Connections and persisted the split to layouts.db.
    let doc_pane_id = window
        .read_with(&vcx, |browser, _| {
            let leaves = browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .tab()
                .unwrap()
                .tree
                .leaves();
            assert_eq!(
                leaves.len(),
                2,
                "Open document must split beside Connections"
            );
            let doc_leaf = leaves
                .iter()
                .find(|leaf| leaf.id != conn_pane_id)
                .expect("sibling document pane");
            assert_eq!(
                doc_leaf.view.as_ref().map(|v| v.kind),
                Some(ViewKind::Reports),
                "sibling pane must be a Workspace view"
            );
            doc_leaf.id.clone()
        })
        .expect("verify split layout");

    let persisted = reload_layout(dir.path());
    let persisted_leaves = persisted.tab().expect("saved tab").tree.leaves();
    assert_eq!(
        persisted_leaves.len(),
        2,
        "split beside Connections must persist to layouts.db"
    );
    assert!(
        persisted_leaves
            .iter()
            .any(|l| l.id == doc_pane_id
                && l.view.as_ref().map(|v| v.kind) == Some(ViewKind::Reports))
    );

    // Verify the new Workspace ViewPane fetches both the revision head AND the
    // full document body (`GET /api/documents/{kept_rev_id}`), and loads/serves it.
    wait_for_request_prefix(&backbone, &mut vcx, open_cursor, "GET", &rev_path);
    wait_for_request(&backbone, &mut vcx, open_cursor, "GET", &doc_path);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.views.get(&doc_pane_id).is_some_and(|(vp, _)| {
            let p = vp.read(cx);
            p.open_document_id() == Some(kept_rev_id)
                && p.open_document_served_html()
                    .is_some_and(|html| html.contains("Release plan"))
        })
    });
    let doc_title = window
        .read_with(&vcx, |browser, cx| {
            browser.views[&doc_pane_id].0.read(cx).open_document_title()
        })
        .expect("document title");
    assert_eq!(doc_title.as_deref(), Some("Release plan"));

    close_browser(window, &mut vcx);
    drop(backbone);
    drop(tmux_dir);
    drop(dir);
}

/// A quick view over an empty pane keeps the keys it does not use: typing
/// never reaches the pane's chooser under it, and Escape closes the view.
#[gpui::test]
fn quick_view_keeps_typing_from_the_pane_under_it(cx: &mut TestAppContext) {
    let backbone = FakeBackbone::start("quick-keys");
    route_default_backbone(&backbone);
    let (_dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);
    let pane = window
        .read_with(&vcx, |browser, _| {
            browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .pane()
                .unwrap()
                .id
                .clone()
        })
        .expect("empty pane id");
    wait_until(&mut vcx, window, |browser, _| {
        browser.new_panes.contains_key(&pane) && browser.quick_connection().is_some()
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(crate::desktop::quick::Quick::Usage, window, cx)
        })
        .expect("open quick Usage");
    vcx.run_until_parked();

    vcx.simulate_keystrokes("x");
    vcx.run_until_parked();
    let (query, open) = window
        .read_with(&vcx, |browser, cx| {
            (
                browser.new_panes[&pane]
                    .0
                    .read(cx)
                    .query_for_test()
                    .to_owned(),
                browser.quick.open(),
            )
        })
        .expect("read browser");
    assert_eq!(query, "", "the chooser under the quick view took the key");
    assert!(open.is_some(), "the quick view closed on an ordinary key");

    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    let open = window
        .read_with(&vcx, |browser, _| browser.quick.open())
        .expect("read browser");
    assert!(open.is_none(), "Escape left the quick view open");
    close_browser(window, &mut vcx);
}

/// Moving from Access to another quick view lets Access go, as closing it
/// does; a command from a quick view leaves it open without the keys and
/// keeps the focus the command places, as Jump's field.
#[gpui::test]
fn a_command_from_a_quick_view_keeps_the_focus_it_places(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let backbone = FakeBackbone::start("quick-command");
    route_default_backbone(&backbone);
    let (_dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.quick_connection().is_some()
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Access, window, cx);
            browser.open_quick(Quick::Usage, window, cx);
            assert!(
                !browser.quick.keeps(Quick::Access),
                "Access was kept hidden"
            );
        })
        .expect("switch quick views");
    vcx.run_until_parked();

    vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-k"
    } else {
        "ctrl-shift-k"
    });
    vcx.run_until_parked();
    let (open, keyed, jump_focused) = window
        .update(&mut vcx, |browser, window, cx| {
            let focused = browser
                .jump
                .as_ref()
                .is_some_and(|jump| jump.field.read(cx).focus.is_focused(window));
            (browser.quick.open(), browser.quick.keyed(), focused)
        })
        .expect("read browser");
    assert_eq!(
        open,
        Some(Quick::Usage),
        "the command closed the quick view"
    );
    assert!(!keyed, "the quick view kept the keys from the command");
    assert!(jump_focused, "Jump's field lost the keys");
    close_browser(window, &mut vcx);
}

/// Settings opened over a quick view leaves what had the keys before the
/// quick view saved: closing both gives the keys back to it.
#[gpui::test]
fn settings_over_a_quick_view_keeps_what_had_the_keys_before_it(cx: &mut TestAppContext) {
    use crate::desktop::{quick::Quick, settings_profiles::Origin};
    let backbone = FakeBackbone::start("quick-settings-focus");
    route_default_backbone(&backbone);
    let (_dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        !browser.new_panes.is_empty() && browser.quick_connection().is_some()
    });
    let before = window
        .update(&mut vcx, |browser, window, cx| {
            let (chooser, _) = browser.new_panes.values().next().expect("an empty pane");
            let chooser = chooser.clone();
            chooser.update(cx, |chooser, cx| chooser.focus_search_for_test(window, cx));
            window.focused(cx).expect("the search has the keys")
        })
        .expect("focus the search");
    vcx.run_until_parked();
    vcx.refresh().expect("draw");

    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Usage, window, cx);
            browser.open_settings(Origin::capture(cx), None, window, cx);
        })
        .expect("open a quick view, then Settings");
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    let open = window
        .read_with(&vcx, |browser, _| {
            (browser.settings.is_some(), browser.quick.open())
        })
        .expect("read browser");
    assert_eq!(
        open,
        (false, Some(Quick::Usage)),
        "Escape closes Settings first"
    );

    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    let (open, restored) = window
        .update(&mut vcx, |browser, window, _| {
            (browser.quick.open(), before.is_focused(window))
        })
        .expect("read browser");
    assert!(open.is_none(), "Escape closes the quick view");
    assert!(restored, "the keys did not go back to the search");
    close_browser(window, &mut vcx);
}

/// Close over a quick view closes the view, never the pane under it.
#[gpui::test]
fn close_over_a_quick_view_closes_the_view_not_the_pane(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let backbone = FakeBackbone::start("quick-close-pane");
    route_default_backbone(&backbone);
    let (_dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        !browser.new_panes.is_empty() && browser.quick_connection().is_some()
    });
    let pane = window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Usage, window, cx);
            browser.selected_pane_id()
        })
        .expect("open a quick view");
    assert!(pane.is_some(), "a pane is selected");
    vcx.run_until_parked();
    vcx.refresh().expect("draw");

    // As the menu's Close Pane, which never reaches the window's keys.
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.close_pane(window, cx)
        })
        .expect("close");
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    let (open, selected) = window
        .read_with(&vcx, |browser, _| {
            (browser.quick.open(), browser.selected_pane_id())
        })
        .expect("read browser");
    assert!(open.is_none(), "Close left the quick view open");
    assert_eq!(selected, pane, "Close closed the pane under the quick view");
    close_browser(window, &mut vcx);
}

/// A field under a quick view with the keys never keeps them hidden there:
/// they go back to the view, and if something under it takes them anyway,
/// as a terminal opened from the sidebar, it keeps them and the view stays
/// open without them.
#[gpui::test]
fn keys_under_a_quick_view_never_stay_hidden_there(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let backbone = FakeBackbone::start("quick-keys-under");
    route_default_backbone(&backbone);
    let (_dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        !browser.new_panes.is_empty() && browser.quick_connection().is_some()
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Usage, window, cx)
        })
        .expect("open a quick view");
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    let focus_search = |vcx: &mut gpui::VisualTestContext| {
        window
            .update(vcx, |browser, window, cx| {
                let (chooser, _) = browser.new_panes.values().next().expect("an empty pane");
                let chooser = chooser.clone();
                chooser.update(cx, |chooser, cx| chooser.focus_search_for_test(window, cx));
                window.focused(cx).expect("the search has the keys")
            })
            .expect("focus the search under the quick view")
    };

    focus_search(&mut vcx);
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    window
        .update(&mut vcx, |browser, _, cx| {
            browser.reset_focus = true;
            cx.notify();
        })
        .expect("ask for the keys to go back");
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    let to_view = window
        .update(&mut vcx, |browser, window, _| {
            browser
                .navigation
                .as_ref()
                .is_some_and(|focus| focus.is_focused(window))
        })
        .expect("read focus");
    assert!(to_view, "the search under the quick view kept the keys");

    let search = focus_search(&mut vcx);
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    vcx.simulate_keystrokes("a");
    vcx.run_until_parked();
    let (open, keyed, kept) = window
        .update(&mut vcx, |browser, window, _| {
            (
                browser.quick.open(),
                browser.quick.keyed(),
                search.is_focused(window),
            )
        })
        .expect("read browser");
    assert_eq!(open, Some(Quick::Usage), "the quick view closed");
    assert!(!keyed, "the quick view kept the keys");
    assert!(kept, "the search lost the keys it took");
    close_browser(window, &mut vcx);
}

/// A press beside a quick view leaves it open, its keys going to what is
/// beside: Escape there is no longer the view's.
#[gpui::test]
fn a_press_beside_a_quick_view_keeps_it_open(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let backbone = FakeBackbone::start("quick-press-beside");
    route_default_backbone(&backbone);
    let (_dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        !browser.new_panes.is_empty() && browser.quick_connection().is_some()
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Usage, window, cx)
        })
        .expect("open a quick view");
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    let panel = window
        .read_with(&vcx, |browser, _| browser.quick_panel_bounds())
        .expect("read browser")
        .expect("the panel is drawn");

    vcx.simulate_click(
        gpui::point(panel.left() - gpui::px(4.0), panel.center().y),
        gpui::Modifiers::none(),
    );
    vcx.run_until_parked();
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    let (open, keyed) = window
        .read_with(&vcx, |browser, _| {
            (browser.quick.open(), browser.quick.keyed())
        })
        .expect("read browser");
    assert_eq!(open, Some(Quick::Usage), "a press beside closed the view");
    assert!(!keyed, "the view kept the keys after a press beside it");

    vcx.simulate_click(panel.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    let open = window
        .read_with(&vcx, |browser, _| browser.quick.open())
        .expect("read browser");
    assert!(
        open.is_none(),
        "Escape after a press in the view left it open"
    );
    close_browser(window, &mut vcx);
}

/// Close typed over a quick view, when no menu binding takes it first,
/// closes the view alone.
#[gpui::test]
fn close_typed_over_a_quick_view_closes_the_view_alone(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let backbone = FakeBackbone::start("quick-close-typed");
    route_default_backbone(&backbone);
    let (_dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        !browser.new_panes.is_empty() && browser.quick_connection().is_some()
    });
    // A chord the menu binding misses reaches the window's keys.
    vcx.update(|_, cx| cx.clear_key_bindings());
    let pane = window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Usage, window, cx);
            browser.selected_pane_id()
        })
        .expect("open a quick view");
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-w"
    } else {
        "ctrl-shift-w"
    });
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    let (open, selected) = window
        .read_with(&vcx, |browser, _| {
            (browser.quick.open(), browser.selected_pane_id())
        })
        .expect("read browser");
    assert!(open.is_none(), "Close left the quick view open");
    assert_eq!(selected, pane, "Close closed the pane under the quick view");
    close_browser(window, &mut vcx);
}

/// The panel's own handle, given the keys when a focused field in the view
/// goes away, still leaves them with the view: Escape closes it.
#[gpui::test]
fn escape_closes_a_quick_view_whose_panel_has_the_keys(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let backbone = FakeBackbone::start("quick-panel-keys");
    route_default_backbone(&backbone);
    let (_dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.quick_connection().is_some()
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Usage, window, cx)
        })
        .expect("open a quick view");
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    window
        .update(&mut vcx, |browser, window, cx| {
            let panel = browser.quick.panel_for_test().expect("the panel is drawn");
            window.focus(&panel, cx);
        })
        .expect("focus the panel");
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    let open = window
        .read_with(&vcx, |browser, _| browser.quick.open())
        .expect("read browser");
    assert!(open.is_none(), "Escape left the quick view open");
    close_browser(window, &mut vcx);
}

/// A quick view switched off in Settings leaves the status row, so it
/// closes rather than stay open with nothing to close it from.
#[gpui::test]
fn a_quick_view_switched_off_closes(cx: &mut TestAppContext) {
    use crate::desktop::{quick::Quick, settings::Settings};
    let backbone = FakeBackbone::start("quick-switched-off");
    route_default_backbone(&backbone);
    let (_dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.quick_connection().is_some()
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Usage, window, cx)
        })
        .expect("open quick Usage");
    vcx.run_until_parked();

    let mut settings = Settings::current();
    settings.status_row.set_view(Quick::Usage, false);
    settings.apply();
    window
        .update(&mut vcx, |_, window, _| window.refresh())
        .expect("refresh");
    vcx.run_until_parked();
    let open = window
        .read_with(&vcx, |browser, _| browser.quick.open())
        .expect("read browser");
    assert!(open.is_none(), "a switched-off quick view stayed open");
    close_browser(window, &mut vcx);
}

/// The notes pad opens from the status row with its text taking the keys,
/// keeps what is typed, closes on Escape, and a note dropped on an agent
/// goes to it through Agent Backbone and is marked sent.
#[gpui::test]
fn a_note_typed_in_the_pad_is_kept_and_goes_to_the_agent_it_is_dropped_on(cx: &mut TestAppContext) {
    use crate::desktop::{notes, quick::Quick};
    let backbone = FakeBackbone::start("notes-pad");
    route_default_backbone(&backbone);
    backbone.route(
        "POST",
        "/api/messages",
        FakeReply::ok(json!({
            "ok": true,
            "queued": false,
            "outcome": "delivered",
            "detail": "Delivered to worker"
        })),
    );
    let (_dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.quick_connection().is_some()
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Notes, window, cx)
        })
        .expect("open Notes");
    vcx.run_until_parked();
    vcx.simulate_keystrokes("a s k space l e o");
    vcx.run_until_parked();
    let kept = notes::all_for_test();
    assert_eq!(kept.len(), 1, "typing in the empty pad starts one note");
    assert_eq!(kept[0].body, "ask leo");

    // Held over an input, the note says it is pasted there; over the pad
    // that hides the input, it does not.
    window
        .update(&mut vcx, |browser, _, cx| {
            let panel = browser.quick_panel_bounds().expect("Notes drawn");
            let beside = panel.origin - gpui::point(gpui::px(4.0), gpui::px(4.0));
            let input = cx.entity_id();
            browser.note_drag_began(cx);
            browser.note_over_input(input, true, panel.center(), cx);
            assert!(
                !browser.note_drop_hint().1,
                "a note over the pad took the input under it"
            );
            browser.note_over_input(input, true, beside, cx);
            assert_eq!(
                browser.note_drop_hint(),
                ("Release to paste it here".into(), true)
            );
            browser.note_over_input(input, false, beside, cx);
            assert!(
                !browser.note_drop_hint().1,
                "the note stayed over an input it left"
            );
        })
        .expect("hold the note over an input");

    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    let open = window
        .read_with(&vcx, |browser, _| browser.quick.open())
        .expect("read browser");
    assert!(open.is_none(), "Escape in the note left the pad open");

    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Notes, window, cx);
            // An unavailable agent placement cannot accept local image
            // paths. The following text-only note must still go through.
            let image = notes::NoteDrag::with_image_for_test(&cx.entity());
            browser.send_note(&image, "worker", browser.quick_connection(), cx);
            let drag = notes::NoteDrag::for_test(&cx.entity(), kept[0].id);
            let through = browser.quick_connection();
            browser.send_note(&drag, "worker", through, cx);
        })
        .expect("drop the note on worker");
    let since = 0;
    let posted = wait_for_request(&backbone, &mut vcx, since, "POST", "/api/messages").json();
    assert_eq!(posted["target_session"], "worker");
    assert_eq!(posted["message"], "ask leo");
    wait_until(&mut vcx, window, |_, _| {
        notes::note(kept[0].id).unwrap().sent.as_deref() == Some("worker")
    });
    close_browser(window, &mut vcx);
}

/// A new tab's finder takes the keys: menus over it close, and a quick
/// view stays open without them.
#[gpui::test]
fn a_new_tab_takes_the_keys_from_what_is_open_over_its_finder(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let backbone = FakeBackbone::start("draft-over-notes");
    route_default_backbone(&backbone);
    let (_dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Notes, window, cx);
            browser.icon_picker = true;
            let target = browser.creation_target();
            browser.begin_draft(None, target.as_ref(), window, cx);
            assert!(browser.draft.is_some(), "no finder opened");
            assert_eq!(browser.quick.open(), Some(Quick::Notes), "Notes closed");
            assert!(
                !browser.quick.keyed(),
                "Notes kept the keys from the finder"
            );
            assert!(
                !browser.icon_picker,
                "the icon picker stayed over the finder"
            );
        })
        .expect("begin a new tab");
    close_browser(window, &mut vcx);
}

#[gpui::test]
fn closing_settings_over_notes_gives_the_note_back_the_keys(cx: &mut TestAppContext) {
    use crate::desktop::{notes, quick::Quick, settings_profiles::Origin};
    let backbone = FakeBackbone::start("settings-over-notes");
    route_default_backbone(&backbone);
    let (_dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Notes, window, cx);
            browser.open_settings(Origin::capture(cx), None, window, cx);
        })
        .expect("open Notes, then Settings");
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    vcx.simulate_keystrokes("escape");
    vcx.run_until_parked();
    vcx.refresh().expect("draw");
    vcx.simulate_keystrokes("o k");
    vcx.run_until_parked();
    assert_eq!(
        window
            .read_with(&vcx, |browser, _| (
                browser.settings.is_some(),
                browser.quick.open()
            ))
            .expect("read browser"),
        (false, Some(Quick::Notes))
    );
    assert_eq!(notes::all_for_test()[0].body, "ok", "typing went nowhere");
    close_browser(window, &mut vcx);
}

#[gpui::test]
fn a_link_from_a_quick_view_opens_as_the_first_tab_of_a_workspace_without_tabs(
    cx: &mut TestAppContext,
) {
    use crate::desktop::{quick::Quick, views::ViewEvent};
    let backbone = FakeBackbone::start("quick-link-first-tab");
    route_default_backbone(&backbone);
    let (_dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        !browser.new_panes.is_empty() && browser.quick_connection().is_some()
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.close_tab(window, cx)
        })
        .expect("close the only tab");
    wait_until(&mut vcx, window, |browser, _| {
        !browser.saving && browser.first_tab()
    });
    let link: agent_interface_roster::views::decisions::Link = serde_json::from_value(json!({
        "kind": "document",
        "document_id": "doc-1",
        "title": "Release notes"
    }))
    .expect("a link");
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Decisions, window, cx);
            let view = browser.quick.shown().expect("Decisions shown");
            view.update(cx, |_, cx| cx.emit(ViewEvent::OpenLinkBeside(link)));
        })
        .expect("follow a link in Decisions");
    wait_until(&mut vcx, window, |browser, _| {
        !browser.saving
            && browser
                .layout
                .as_ref()
                .and_then(|layout| layout.model().pane())
                .is_some_and(|pane| pane.view.is_some())
    });
    let open = window
        .read_with(&vcx, |browser, _| browser.quick.open())
        .expect("read browser");
    assert!(open.is_none(), "Decisions stayed open");
    close_browser(window, &mut vcx);
}

#[gpui::test]
fn no_chat_under_a_quick_view_counts_as_read_but_one_in_it_does(cx: &mut TestAppContext) {
    use crate::desktop::{quick::Quick, views::ReadCover};
    let backbone = FakeBackbone::start("quick-covers-chat");
    route_default_backbone(&backbone);
    let (_dir, window, mut vcx) = open_bound_browser(&backbone, true, cx);
    let behind = std::rc::Rc::new(std::cell::Cell::new(true));
    let covered = |visible: &std::rc::Rc<std::cell::Cell<bool>>,
                   vcx: &mut gpui::VisualTestContext| {
        vcx.refresh().expect("draw");
        window
            .update(vcx, |_, window, cx| {
                ReadCover::covers(window.window_handle().window_id(), visible, None, cx)
            })
            .expect("read cover")
    };
    assert!(!covered(&behind, &mut vcx));
    for quick in [Quick::Notes, Quick::Responses] {
        window
            .update(&mut vcx, |browser, window, cx| {
                browser.open_quick(quick, window, cx)
            })
            .expect("open the quick view");
        assert!(
            covered(&behind, &mut vcx),
            "a chat under {quick:?} could be marked read"
        );
        let lifted = window
            .read_with(&vcx, |browser, cx| {
                browser.quick.shown().map(|pane| pane.read(cx).visibility())
            })
            .expect("read the quick view");
        assert_eq!(lifted.is_some(), quick == Quick::Responses);
        if let Some(lifted) = lifted {
            assert!(
                !covered(&lifted, &mut vcx),
                "a chat in {quick:?} itself is never marked read"
            );
        }
        window
            .update(&mut vcx, |browser, _, cx| browser.close_quick(cx))
            .expect("close the quick view");
        assert!(!covered(&behind, &mut vcx));
    }
    close_browser(window, &mut vcx);
}
