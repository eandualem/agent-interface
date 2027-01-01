//! Workspace views place retention, Jump navigation, and Connections
//! Keep-as-document scenarios (18-20).
//!
//! Contract fixtures referenced in this file:
//! - `crates/roster/src/views/fixtures/document-summary.json`
//! - `crates/roster/tests/fixtures/sheets-api.json`
//! - `crates/roster/src/profiles/peers/fixtures/{peer-overview,peer-reviews,peer-history,peer-shares,peer-share-keep-as}.json`
//! - `crates/roster/tests/fixtures/swarms-integration.json`
//!
//! Note: the inline payload for `GET /api/documents/{id}/revisions?limit=1`
//! matches `crates/roster/src/views/documents.rs` directly because no upstream
//! JSON fixture exists for that list envelope.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use agent_interface_model::{View, ViewKind};
use agent_interface_roster::profiles::peers::Generation;
use agent_interface_test_support::TmuxServer;
use gpui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

#[cfg(debug_assertions)]
use super::{assert_free_part_expands, is_expanded, press};
use super::{
    bind_workspace, close_browser, jump_chord, next_tab_chord, next_workspace_chord,
    open_bound_browser, reload_layout, route_default_core, start_tmux_session,
    terminal_screen_text, wait_for_request, wait_for_request_prefix, wait_for_save,
    wait_for_terminal_text, wait_until,
};
use crate::desktop::held;
use crate::desktop::peer_inbox::Selection as PeerSelection;
use crate::desktop::tests::{FakeCore, FakeReply};
use crate::desktop::views::{Section, ViewEvent};

const DOCUMENT_SUMMARY_FIXTURE: &str =
    include_str!("../../../../roster/src/views/fixtures/document-summary.json");
const SHEETS_API_FIXTURE: &str = include_str!("../../../../roster/tests/fixtures/sheets-api.json");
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

const SHEET_ID: &str = "674071ef70e145c9ba59e9d4a9fae63a";
const SECOND_TAB_ID: &str = "ae6e262b083c5562b8a279943bb70ec6";
const PEER_ID: &str = "v1:4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b4b";
const PEER_GEN_ID: &str = "0190c3a2c1107a3b8c9d0e1f2a3b4c5d";
const KEPT_INCOMING_SHARE_ID: &str = "0190c3a2c1107a3b8c9d0e1f2a3b4d0e";

/// Scenario 18:
/// In bound `Browser`, open Documents (open revision) and Sheets (open workbook +
/// second tab) in panes; switch tabs and workspaces and return confirming each
/// view retains its open place, then leave back to empty-pane chooser.
#[gpui::test]
fn workspace_views_keep_place_across_tab_and_workspace_switches(cx: &mut TestAppContext) {
    let tmux_dir = tempfile::tempdir().unwrap();
    let tmux_socket = tmux_dir.path().join("tmux.sock");
    let core = FakeCore::start_with_tmux("views-place", Some(tmux_socket.clone()));
    route_default_core(&core);

    // Documents fixture routes.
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
    core.route(
        "GET",
        "/api/documents?limit=100",
        FakeReply::ok(
            json!({ "items": [doc_list_item], "has_more": false, "next_before_id": null }),
        ),
    );
    core.route_document(41, &doc_detail);

    // Sheets fixture routes (workbook + both tabs, matching requested `order=view`).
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
    core.route(
        "GET",
        "/api/sheets?limit=50",
        FakeReply::ok(&sheets_fixture["list"]),
    );
    core.route_prefix(
        "GET",
        &format!("/api/sheets/{SHEET_ID}/tabs/dd01fcfa08e254d49cdd3d91819966ed/range?"),
        FakeReply::ok(&first_range),
    );
    core.route_prefix(
        "GET",
        &format!("/api/sheets/{SHEET_ID}/tabs/{SECOND_TAB_ID}/range?"),
        FakeReply::ok(&second_range),
    );

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);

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
                let view = View {
                    feed: Some(section),
                    ..View::of(ViewKind::Reports)
                };
                assert!(browser.open_view(&pane_id, view, window, cx));
            })
            .expect("open Workspace view");
        wait_for_save(window, vcx);
        vcx.refresh().expect("draw section");
        (tab_id, pane_id)
    };

    // --- Tab 1: Documents (open revision 41 and wait for served HTML body) ---
    let (doc_tab, doc_pane) = open_section_tab(true, "Documents", Section::Documents, &mut vcx);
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

    // --- Tab 2: Sheets (open workbook, then switch tabs on the open workbook) ---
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

    // --- Switch across workspace ("Notes") and back via real Browser shortcuts,
    //     then cycle through both tabs via real NextTab shortcut ---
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
    step_to_tab(&doc_tab, &mut vcx);
    let live_doc_vp = window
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
            vp.clone()
        })
        .expect("check retained Documents ViewPane");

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

    // --- Each Workspace pane saves the feed it shows, so it reopens there ---
    let saved_feed = |vcx: &mut gpui::VisualTestContext| {
        wait_for_save(window, vcx);
        reload_layout(dir.path())
            .workspaces
            .iter()
            .flat_map(|space| &space.tabs)
            .flat_map(|tab| tab.tree.leaves())
            .find(|leaf| leaf.id == doc_pane)
            .and_then(|leaf| leaf.view.clone())
            .expect("saved Workspace pane")
            .feed
    };
    assert_eq!(saved_feed(&mut vcx), Some(Section::Documents));
    step_to_tab(&doc_tab, &mut vcx);
    live_doc_vp.update_in(&mut vcx, |pane, window, cx| {
        pane.open_section(Section::Sheets, window, cx)
    });
    assert_eq!(saved_feed(&mut vcx), Some(Section::Sheets));
    live_doc_vp.update_in(&mut vcx, |pane, window, cx| {
        pane.open_section(Section::Code, window, cx)
    });
    assert_eq!(saved_feed(&mut vcx), Some(Section::Code));
    // Reopening the pane from its saved feed restores Code rather than Documents.
    window
        .update(&mut vcx, |browser, _, cx| {
            browser.views.remove(&doc_pane);
            cx.notify();
        })
        .expect("drop cached ViewPane to simulate reopen");
    vcx.refresh().expect("recreate ViewPane from saved feed");
    vcx.run_until_parked();
    let live_doc_vp = window
        .read_with(&vcx, |browser, cx| {
            let (vp, _) = browser
                .views
                .get(&doc_pane)
                .expect("recreated ViewPane for Code");
            assert_eq!(vp.read(cx).view.feed, Some(Section::Code));
            assert_eq!(vp.read(cx).shown, crate::desktop::views::Shown::Code);
            vp.clone()
        })
        .expect("verify recreated Code ViewPane");

    // --- Leave back to the empty-pane chooser ---
    live_doc_vp.update(&mut vcx, |pane, cx| pane.leave_for_test(cx));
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
            assert!(!browser.views.contains_key(&doc_pane));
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
                browser.new_panes[&doc_pane].0.read(cx).query_for_test(),
                "que"
            );
        })
        .expect("typed into the chooser prompt");

    close_browser(window, &mut vcx);
    drop(core);
    drop(tmux_dir);
    drop(dir);
}

/// Scenario 19:
/// In `Browser` with two workspaces (one bound to `FakeCore` with a live tmux
/// agent), open Jump (`Cmd-K` / `Ctrl-K`) to jump to a tab in the other workspace,
/// then open Jump again to focus/open the agent's pane.
#[gpui::test]
fn jump_navigates_across_workspaces_to_tab_and_agent(cx: &mut TestAppContext) {
    let tmux = TmuxServer::start().expect("private tmux server");
    let tmux_socket = tmux.socket().expect("tmux socket");
    start_tmux_session(&tmux, "worker", "JUMP_AGENT_READY");

    let core = FakeCore::start_with_tmux("jump-bb", Some(tmux_socket));
    route_default_core(&core);
    let mut agents: Value =
        serde_json::from_str(SWARMS_INTEGRATION_FIXTURE).expect("swarms-integration fixture");
    let local_machine = core.connection().identity().installation_id.clone();
    let mut worker = agents["items"][0].clone();
    worker["name"] = json!("worker");
    worker["session"] = json!("worker");
    worker["state"] = json!("idle");
    worker["machine"]["id"] = json!(local_machine);
    agents["items"] = json!([worker]);
    core.route("GET", "/api/agents", FakeReply::ok(agents));

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);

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
    drop(core);
    drop(tmux);
    drop(dir);
}

/// Scenario 20:
/// Open Connections from bound sidebar in `Browser`, choose `Keep as document`
/// on a kept incoming share (`POST` to `FakeCore`), then click `Open document` ->
/// `Browser` splits beside Connections, persists split to `layouts.db`, and opens
/// that Document in a Workspace `ViewPane`.
#[gpui::test]
fn connections_keep_share_as_document_opens_document_beside(cx: &mut TestAppContext) {
    let tmux_dir = tempfile::tempdir().unwrap();
    let tmux_socket = tmux_dir.path().join("tmux.sock");
    let core = FakeCore::start_with_tmux("conn-keep-doc", Some(tmux_socket.clone()));
    route_default_core(&core);
    core.enable_peer_stream();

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

    core.route("GET", "/api/peer-connections", FakeReply::ok(&overview));
    core.route(
        "GET",
        "/api/peer-connections/reviews",
        FakeReply::ok(&reviews),
    );
    core.route(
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
        core.route_fn("GET", &shares_path, move |_| {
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
        core.route_fn("POST", &keep_path, move |req| {
            if serde_json::from_slice::<Value>(&req.body).ok() != Some(json!({}))
                || req.header("x-agent-interface-request-id").is_none()
            {
                return FakeReply::raw(400, "unexpected keep-as request");
            }
            kept.store(true, Ordering::Release);
            FakeReply::json(201, &reply)
        });
    }
    core.route(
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
    core.route_document(kept_rev_id, &doc_body);
    core.route_prefix(
        "GET",
        "/api/documents?",
        FakeReply::ok(json!({ "items": [], "has_more": false, "next_before_id": null })),
    );

    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);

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
    let keep_cursor = core.request_cursor();
    conn_vp.update_in(&mut vcx, |pane, window, cx| {
        assert!(pane.connections_keep_share_as_document_for_test(
            KEPT_INCOMING_SHARE_ID,
            window,
            cx
        ));
    });
    let keep_req = wait_for_request(&core, &mut vcx, keep_cursor, "POST", &keep_path);
    assert_eq!(keep_req.json(), json!({}));
    assert!(
        keep_req.header("x-agent-interface-request-id").is_some(),
        "Keep as document POST must carry X-Agent-Interface-Request-ID"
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
    let open_cursor = core.request_cursor();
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
    wait_for_request_prefix(&core, &mut vcx, open_cursor, "GET", &rev_path);
    wait_for_request(&core, &mut vcx, open_cursor, "GET", &doc_path);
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
    drop(core);
    drop(tmux_dir);
    drop(dir);
}

/// A quick view over an empty pane keeps the keys it does not use: typing
/// never reaches the pane's chooser under it, and Escape closes the view.
#[gpui::test]
fn quick_view_keeps_typing_from_the_pane_under_it(cx: &mut TestAppContext) {
    let core = FakeCore::start("quick-keys");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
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
    let core = FakeCore::start("quick-command");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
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

/// Open on the page of a profile just joined, with another profile's
/// workspace shown: the joined one gets a workspace of its own, without a
/// tab and so without an agent, and opening it again goes back to that one.
#[gpui::test]
fn open_after_a_join_shows_a_workspace_of_the_joined_profile(cx: &mut TestAppContext) {
    let core = FakeCore::start("join-open");
    route_default_core(&core);
    let joined = FakeCore::start("join-open-joined");
    route_default_core(&joined);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let profile = joined.profile_id().to_owned();
    let open = |vcx: &mut VisualTestContext| {
        window
            .update(vcx, |browser, window, cx| {
                browser.open_profile_workspace(&profile, "Team", window, cx)
            })
            .expect("open the joined profile");
        wait_until(vcx, window, |browser, _| {
            !browser.saving && browser.pending_save.is_none()
        });
        window
            .read_with(vcx, |browser, _| {
                let model = browser.layout.as_ref().unwrap().model();
                let space = model.workspace().expect("a workspace is shown");
                assert_eq!(space.profile_id.as_deref(), Some(profile.as_str()));
                assert_eq!(space.name, "Team");
                assert!(space.tabs.is_empty());
                (space.id.clone(), model.workspaces.len())
            })
            .expect("read browser")
    };
    let made = open(&mut vcx);
    window
        .update(&mut vcx, |browser, _, cx| {
            let model = browser.layout.as_mut().unwrap().model_mut();
            let first = model.workspaces[0].id.clone();
            assert_ne!(first, made.0);
            model.choose_workspace(&first);
            cx.notify();
        })
        .expect("show the first workspace");
    assert_eq!(open(&mut vcx), made);

    // Left before, the profile could not be reached from its workspace:
    // joined again, Open reaches it.
    let cli_dir = tempfile::tempdir().expect("fake profile cli dir");
    let cli_script = format!(
        "#!/bin/sh\nif [ \"$1 $2\" = \"profiles show\" ]; then\n  /bin/cat \"{base}/$5.json\"\n  exit 0\nfi\nexit 9\n",
        base = cli_dir.path().display()
    );
    let cli_exec = crate::desktop::tests::write_test_script(cli_dir.path(), "core", &cli_script);
    let client = crate::profiles::Client::new(cli_exec, "/usr/bin:/bin".into())
        .expect("profile discovery client");
    window
        .update(&mut vcx, |browser, _, cx| {
            browser.profile_client = Some(Ok(client));
            cx.notify();
        })
        .expect("give the window a client");
    wait_until(&mut vcx, window, |browser, _| {
        let model = browser.layout.as_ref().unwrap().model();
        let space = model.workspace().unwrap();
        browser.workspace_profiles.failure(space).is_some()
    });
    let show = json!({
        "state": "serving",
        "protocol_version": 2,
        "core_version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
        "profile_id": profile,
        "display_name": "Team",
        "instance_id": joined.identity_json()["instance_id"],
        "machine": {"id": joined.connection().identity().installation_id},
        "socket": joined.socket_path(),
        "tmux_socket": cli_dir.path().join("tmux.sock"),
        "credential_reference": {"type": "socket"},
    });
    std::fs::write(
        cli_dir.path().join(format!("{profile}.json")),
        show.to_string(),
    )
    .unwrap();
    assert_eq!(open(&mut vcx), made);
    wait_until(&mut vcx, window, |browser, _| {
        browser.quick_connection().is_some()
    });
    close_browser(window, &mut vcx);
}

/// Settings › Profiles' Open Usage shows Usage over the profile's
/// workspace. A profile with none gets one, as Open connections makes it,
/// with no tab and no agent; Usage opens over it once the profile is
/// reached, and opening again reuses it.
#[gpui::test]
fn open_usage_from_profiles_shows_the_profiles_usage(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let core = FakeCore::start("profile-usage");
    route_default_core(&core);
    let other_core = FakeCore::start("profile-usage-other");
    route_default_core(&other_core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.quick_connection().is_some()
    });
    let profile = core.profile_id().to_owned();
    let other = other_core.profile_id().to_owned();
    let spaces = |browser: &crate::desktop::Browser| {
        browser.layout.as_ref().unwrap().model().workspaces.len()
    };
    let before = window
        .read_with(&vcx, |browser, _| spaces(browser))
        .expect("read browser");
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_profile_usage(
                &other,
                "Other",
                crate::desktop::views::UsageTab::Agents,
                window,
                cx,
            )
        })
        .expect("open Usage for a profile with no workspace");
    wait_until(&mut vcx, window, |browser, _| {
        !browser.saving && browser.pending_save.is_none()
    });
    let (made, index) = window
        .read_with(&vcx, |browser, _| {
            assert_eq!(spaces(browser), before + 1);
            let model = browser.layout.as_ref().unwrap().model();
            let space = model.workspace().expect("a workspace is shown");
            assert_eq!(space.profile_id.as_deref(), Some(other.as_str()));
            assert_eq!(space.name, "Other");
            assert!(space.tabs.is_empty(), "no tab, so no agent");
            let index = model
                .workspaces
                .iter()
                .position(|s| s.id == space.id)
                .unwrap();
            (space.id.clone(), index)
        })
        .expect("read browser");
    // Assign accounts survives creation of the target workspace.
    bind_workspace(window, &mut vcx, index, &other_core);
    wait_until(&mut vcx, window, |browser, cx| {
        browser.quick.open() == Some(Quick::Usage)
            && browser.quick.shown().unwrap().read(cx).selected_usage_tab()
                == crate::desktop::views::UsageTab::Agents
    });
    // Open Usage reuses that workspace and supersedes any deferred tab.
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.usage_to_open = Some((made.clone(), crate::desktop::views::UsageTab::Agents));
            browser.open_profile_usage(
                &other,
                "Other",
                crate::desktop::views::UsageTab::Accounts,
                window,
                cx,
            );
            assert!(browser.usage_to_open.is_none());
            assert_eq!(
                browser.quick.shown().unwrap().read(cx).selected_usage_tab(),
                crate::desktop::views::UsageTab::Accounts
            );
            assert_eq!(spaces(browser), before + 1);
            assert_eq!(browser.quick.open(), Some(Quick::Usage));
            let model = browser.layout.as_ref().unwrap().model();
            assert_eq!(model.selected, made);
        })
        .expect("open Usage again");
    // A profile with a workspace shows Usage over it, never another's.
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_profile_usage(
                &profile,
                "Work",
                crate::desktop::views::UsageTab::Agents,
                window,
                cx,
            );
            assert_eq!(browser.quick.open(), Some(Quick::Usage));
            assert_eq!(
                browser.quick.shown().unwrap().read(cx).selected_usage_tab(),
                crate::desktop::views::UsageTab::Agents
            );
            assert_eq!(spaces(browser), before + 1);
            let model = browser.layout.as_ref().unwrap().model();
            assert_eq!(
                model.workspace().unwrap().profile_id.as_deref(),
                Some(profile.as_str())
            );
        })
        .expect("open Usage from Profiles");
    close_browser(window, &mut vcx);
}

/// Open Usage asked of Settings › Profiles during a save is done once the
/// save ends, not dropped.
#[gpui::test]
fn open_usage_during_a_save_opens_once_it_ends(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let core = FakeCore::start("profile-usage-saving");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.quick_connection().is_some()
    });
    let profile = core.profile_id().to_owned();
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.save(cx);
            assert!(browser.saving);
            browser.open_profile_usage(
                &profile,
                "Work",
                crate::desktop::views::UsageTab::Agents,
                window,
                cx,
            );
            assert_ne!(browser.quick.open(), Some(Quick::Usage));
        })
        .expect("open Usage during a save");
    wait_until(&mut vcx, window, |browser, cx| {
        !browser.saving
            && browser.quick.open() == Some(Quick::Usage)
            && browser.quick.shown().unwrap().read(cx).selected_usage_tab()
                == crate::desktop::views::UsageTab::Agents
    });
    close_browser(window, &mut vcx);
}

#[gpui::test]
fn open_sign_in_from_setup_opens_usage_accounts(cx: &mut TestAppContext) {
    use crate::desktop::{profile_management::Open, quick::Quick, views::UsageTab};
    let core = FakeCore::start("setup-sign-in-usage");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.quick_connection().is_some()
    });
    let profile = core.profile_id().to_owned();
    let cli_dir = tempfile::tempdir().expect("fake profile cli dir");
    let show_path = cli_dir.path().join(format!("{profile}.json"));
    let show = json!({
        "state": "serving",
        "protocol_version": 2,
        "core_version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
        "profile_id": profile,
        "display_name": "Work",
        "instance_id": core.identity_json()["instance_id"],
        "machine": {"id": core.connection().identity().installation_id},
        "socket": core.socket_path(),
        "tmux_socket": cli_dir.path().join("tmux.sock"),
        "credential_reference": {"type": "socket"},
    });
    std::fs::write(&show_path, show.to_string()).unwrap();
    let cli_script = format!(
        "#!/bin/sh\nif [ \"$1\" = \"profiles\" ] && [ \"$2\" = \"show\" ] && [ \"$3\" = \"--json\" ] && [ \"$4\" = \"--\" ]; then\n  /bin/cat \"{base}/$5.json\"\n  exit 0\nfi\nexit 9\n",
        base = cli_dir.path().display()
    );
    let cli_exec = crate::desktop::tests::write_test_script(cli_dir.path(), "core", &cli_script);
    let profile_client = crate::profiles::Client::new(cli_exec, "/usr/bin:/bin".into())
        .expect("profile discovery client");
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.profile_client = Some(Ok(profile_client));
            browser.open_from_setup(
                Open::SignIn {
                    profile_id: profile.clone(),
                },
                None,
                Some("Work".into()),
                window,
                cx,
            );
        })
        .expect("open sign-in from setup");
    wait_until(&mut vcx, window, |browser, cx| {
        browser.quick.open() == Some(Quick::Usage)
            && browser.quick.shown().unwrap().read(cx).selected_usage_tab() == UsageTab::Accounts
    });
    close_browser(window, &mut vcx);
}

/// Settings opened over a quick view leaves what had the keys before the
/// quick view saved: closing both gives the keys back to it.
#[gpui::test]
fn settings_over_a_quick_view_keeps_what_had_the_keys_before_it(cx: &mut TestAppContext) {
    use crate::desktop::{quick::Quick, settings_profiles::Origin};
    let core = FakeCore::start("quick-settings-focus");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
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
            browser.open_settings(Origin::capture(cx), window, cx);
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
    held::repeat_escape(&mut vcx);
    vcx.run_until_parked();
    let open = window
        .read_with(&vcx, |browser, _| browser.quick.open())
        .expect("read browser");
    assert_eq!(open, Some(Quick::Usage), "held on, it closes nothing more");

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
    let core = FakeCore::start("quick-close-pane");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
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
    let core = FakeCore::start("quick-keys-under");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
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

/// Reviews is in the status row only over a service that keeps them, and
/// opens nothing over an older one.
#[gpui::test]
fn reviews_open_only_over_a_service_that_keeps_them(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    for (label, capabilities, offered) in [
        ("quick-reviews", &["review_runs_v1"][..], true),
        ("quick-no-reviews", &[][..], false),
    ] {
        let core = FakeCore::start_listing(label, capabilities);
        route_default_core(&core);
        let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
        wait_until(&mut vcx, window, |browser, _| {
            browser.quick_connection().is_some()
        });
        // The row folds to the width it was last drawn at.
        for _ in 0..2 {
            vcx.refresh().expect("draw");
            vcx.run_until_parked();
        }
        assert!(vcx.debug_bounds("quick-interactions").is_some(), "{label}");
        assert_eq!(
            vcx.debug_bounds("quick-reviews").is_some(),
            offered,
            "{label}"
        );
        let open = window
            .update(&mut vcx, |browser, window, cx| {
                let connection = browser.quick_connection();
                assert_eq!(Quick::Reviews.offered(connection.as_ref()), offered);
                browser.open_quick(Quick::Reviews, window, cx);
                browser.quick.open()
            })
            .expect("open Reviews");
        assert_eq!(open, offered.then_some(Quick::Reviews), "{label}");
        if offered {
            core.wait_for_request(0, "GET", "/api/reviews?limit=50");
        }
        vcx.run_until_parked();
        vcx.refresh().expect("draw");
        close_browser(window, &mut vcx);
        let asked = core
            .requests()
            .iter()
            .any(|request| request.path.starts_with("/api/reviews"));
        assert_eq!(asked, offered, "{label}");
    }
}

/// A video plays on in a window that another covers. Its tab closed in that
/// other window, it ends, though the covered one has not drawn again.
#[gpui::test]
fn a_tab_closed_in_another_window_ends_its_video_in_a_covered_one(cx: &mut TestAppContext) {
    let core = FakeCore::start("covered-video");
    route_default_core(&core);
    let boats = json!({
        "id": 1, "video_id": "019b4a10c2f07d138e5a6b7c8d9e2b01", "number": 1,
        "author_id": "019a7b201f007a528b136c4d2e9f0b17", "author_name": "north",
        "agent_name": null, "title": "Folding paper boats",
        "created_at": "2026-01-03T08:00:00Z", "duration_ms": 94500,
        "width": 1920, "height": 1080, "media_type": "video/mp4", "bytes": 18350211,
        "sha256": "a".repeat(64), "still": null, "supersedes_id": null,
        "superseded_by": null
    });
    let page = json!({"items": [boats], "has_more": false, "next_before_id": null});
    core.route_prefix("GET", "/api/videos?", FakeReply::ok(page));
    let (dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let videos = View {
        feed: Some(Section::Videos),
        ..View::of(ViewKind::Reports)
    };
    let pane = window
        .update(&mut vcx, |browser, window, cx| {
            let model = browser.layout.as_ref().unwrap().model();
            let pane = model.pane().unwrap().id.clone();
            assert!(browser.open_view(&pane, videos, window, cx));
            pane
        })
        .expect("open Videos");
    wait_for_save(window, &mut vcx);
    vcx.refresh().expect("draw Videos");
    let view = window
        .read_with(&vcx, |browser, _| browser.views[&pane].0.clone())
        .expect("read browser");
    let press = |vcx: &mut VisualTestContext, key: &str| {
        let key = gpui::Keystroke::parse(key).unwrap();
        view.update_in(vcx, |pane, window, cx| pane.key(&key, window, cx))
    };
    // There is a card to go to once the list is read.
    let read = (0..1_000).any(|_| {
        vcx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
        press(&mut vcx, "down")
    });
    assert!(read, "the list was never read");
    assert!(press(&mut vcx, "enter"));
    let opened =
        |vcx: &VisualTestContext| view.read_with(vcx, |pane, cx| pane.open_video_title(cx));
    assert_eq!(opened(&vcx).as_deref(), Some("Folding paper boats"));

    let (other, mut other_vcx) = super::open_browser(
        Some(dir.path().to_owned()),
        Err("no standalone tmux source".into()),
        None,
        cx,
    );
    super::wait_for_browser_loaded(other, &mut other_vcx);
    bind_workspace(other, &mut other_vcx, 0, &core);
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.window_shown(gpui::WindowVisibility::Hidden, window, cx);
        })
        .expect("cover the first window");
    vcx.run_until_parked();
    assert_eq!(opened(&vcx).as_deref(), Some("Folding paper boats"));

    other
        .update(&mut other_vcx, |browser, window, cx| {
            browser.close_tab(window, cx);
        })
        .expect("close the tab in the other window");
    wait_until(&mut other_vcx, other, |browser, _| {
        !browser.saving && browser.layout.as_ref().unwrap().model().tab().is_none()
    });
    wait_until(&mut vcx, window, |browser, _| {
        browser.layout.as_ref().unwrap().model().tab().is_none()
    });
    assert_eq!(opened(&vcx), None);
    close_browser(other, &mut other_vcx);
    close_browser(window, &mut vcx);
}

/// Escape ends the video over a Document, and the next one closes the Document,
/// as the first does where no video was opened. All are pressed in the window,
/// where the panes hear a key only while the panel has the keyboard.
#[gpui::test]
fn escape_ends_a_documents_video_and_then_closes_the_document(cx: &mut TestAppContext) {
    let core = FakeCore::start("document-video");
    route_default_core(&core);
    let doc: Value =
        serde_json::from_str(DOCUMENT_SUMMARY_FIXTURE).expect("document summary fixture");
    let mut listed = doc.clone();
    listed.as_object_mut().unwrap().remove("html");
    core.route(
        "GET",
        "/api/documents?limit=100",
        FakeReply::ok(json!({ "items": [listed], "has_more": false, "next_before_id": null })),
    );
    core.route_document(41, &doc);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let documents = View {
        feed: Some(Section::Documents),
        ..View::of(ViewKind::Reports)
    };
    let pane = window
        .update(&mut vcx, |browser, window, cx| {
            let model = browser.layout.as_ref().unwrap().model();
            let pane = model.pane().unwrap().id.clone();
            assert!(browser.open_view(&pane, documents, window, cx));
            pane
        })
        .expect("open Documents");
    wait_for_save(window, &mut vcx);
    let view = window
        .read_with(&vcx, |browser, _| browser.views[&pane].0.clone())
        .expect("read browser");
    let open_document = |vcx: &mut VisualTestContext| {
        let listed = (0..1_000).any(|_| {
            vcx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(5));
            view.update(vcx, |pane, cx| pane.open_first_report_for_test(cx))
        });
        assert!(listed, "the list was never read");
        wait_until(vcx, window, |browser, cx| {
            let pane = browser.views[&pane].0.read(cx);
            pane.open_document_served_html().is_some()
        });
    };
    // Whether a video is open, which Document, and whether the panel has the keys.
    let now = |vcx: &mut VisualTestContext| {
        vcx.run_until_parked();
        vcx.refresh().expect("draw");
        vcx.run_until_parked();
        let keys = window
            .read_with(vcx, |browser, _| browser.navigation.clone())
            .expect("read browser")
            .expect("the panel's focus");
        view.update_in(vcx, |pane, window, cx| {
            let video = pane.open_video_title(cx).is_some();
            (video, pane.open_document_id(), keys.is_focused(window))
        })
    };
    open_document(&mut vcx);
    // A press on the page, which it tells before it asks for a video, takes the
    // keys from wherever they are, as from the Document's Chat.
    vcx.update(|window, cx| window.blur(cx));
    assert_eq!(now(&mut vcx), (false, Some(41), false));
    view.update(&mut vcx, |_, cx| cx.emit(ViewEvent::Focus));
    assert_eq!(now(&mut vcx), (false, Some(41), true));
    vcx.simulate_keystrokes("escape");
    assert_eq!(now(&mut vcx), (false, None, true));
    open_document(&mut vcx);

    // WebM is refused on every system, so no web view is made.
    let boats = serde_json::from_value(json!({
        "id": 1, "video_id": "019b4a10c2f07d138e5a6b7c8d9e2b01", "number": 1,
        "author_id": "019a7b201f007a528b136c4d2e9f0b17", "author_name": "north",
        "agent_name": null, "title": "Folding paper boats",
        "created_at": "2026-01-03T08:00:00Z", "duration_ms": 94500,
        "width": 1920, "height": 1080, "media_type": "video/webm", "bytes": 1,
        "sha256": "a".repeat(64), "still": null, "supersedes_id": null,
        "superseded_by": null
    }))
    .expect("a video's record");
    view.update_in(&mut vcx, |pane, window, cx| {
        pane.open_card_for_test(boats, window, cx)
    });
    assert_eq!(now(&mut vcx), (true, Some(41), true));
    for left in [(false, Some(41), true), (false, None, true)] {
        vcx.simulate_keystrokes("escape");
        assert_eq!(now(&mut vcx), left);
        held::repeat_escape(&mut vcx);
        assert_eq!(now(&mut vcx), left, "held on, it closes nothing more");
    }
    close_browser(window, &mut vcx);
}

/// A quick second press on a control in a view's bar is the control's too.
/// Only the free part of the bar expands the pane.
#[cfg(debug_assertions)]
#[gpui::test]
fn two_quick_presses_on_a_control_in_a_views_bar_do_not_expand_the_pane(cx: &mut TestAppContext) {
    let core = FakeCore::start("bar-presses");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let documents = View {
        feed: Some(Section::Documents),
        ..View::of(ViewKind::Reports)
    };
    let pane = window
        .update(&mut vcx, |browser, window, cx| {
            let model = browser.layout.as_ref().unwrap().model();
            let pane = model.pane().unwrap().id.clone();
            assert!(browser.open_view(&pane, documents, window, cx));
            pane
        })
        .expect("open Documents");
    wait_for_save(window, &mut vcx);
    vcx.refresh().expect("draw Documents");
    vcx.run_until_parked();
    let view = window
        .read_with(&vcx, |browser, _| browser.views[&pane].0.clone())
        .expect("read browser");
    let last = vcx.debug_bounds("reports-Videos").expect("the last tab");
    let free = gpui::point(last.right() + gpui::px(4.0), last.center().y);
    assert_free_part_expands(window, &mut vcx, free);

    let sheets = vcx.debug_bounds("reports-Sheets").expect("Sheets");
    for clicks in [1, 2] {
        // So that each press shows by itself whether the tab heard it.
        view.update_in(&mut vcx, |pane, window, cx| {
            pane.open_section(Section::Documents, window, cx);
        });
        vcx.refresh().expect("draw Documents");
        press(&mut vcx, sheets.center(), clicks);
        let feed = view.read_with(&vcx, |pane, _| pane.view.feed);
        assert!(!is_expanded(window, &vcx), "press {clicks}");
        assert_eq!(feed, Some(Section::Sheets), "press {clicks}");
    }
    close_browser(window, &mut vcx);
}

/// The keys that scroll an open document are its reader's only while the reader
/// has the keyboard: the field of the chat beside it keeps its spaces.
#[gpui::test]
fn the_chat_beside_a_document_keeps_its_spaces(cx: &mut TestAppContext) {
    let core = FakeCore::start("chat-spaces");
    route_default_core(&core);
    let document: Value =
        serde_json::from_str(DOCUMENT_SUMMARY_FIXTURE).expect("document summary fixture");
    core.route(
        "GET",
        "/api/documents?limit=100",
        FakeReply::ok(json!({ "items": [&document], "has_more": false, "next_before_id": null })),
    );
    core.route_document(41, &document);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let documents = View {
        feed: Some(Section::Documents),
        ..View::of(ViewKind::Reports)
    };
    let pane = window
        .update(&mut vcx, |browser, window, cx| {
            let model = browser.layout.as_ref().unwrap().model();
            let pane = model.pane().unwrap().id.clone();
            assert!(browser.open_view(&pane, documents, window, cx));
            pane
        })
        .expect("open Documents");
    wait_for_save(window, &mut vcx);
    wait_until(&mut vcx, window, |browser, cx| {
        let view = browser.views.get(&pane);
        view.is_some_and(|(view, _)| view.read(cx).shown_reports_count() == 1)
    });
    let view = window
        .read_with(&vcx, |browser, _| browser.views[&pane].0.clone())
        .expect("read browser");
    view.update(&mut vcx, |pane, cx| {
        assert!(pane.open_first_report_for_test(cx));
    });
    wait_until(&mut vcx, window, |_, cx| {
        view.read(cx).open_document_served_html().is_some()
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            let navigation = browser.navigation.clone().expect("navigation");
            window.focus(&navigation, cx);
        })
        .expect("give the reader the keyboard");
    // On Linux alone the reader scrolls the page.
    for key in ["space", "shift-space"] {
        let key = gpui::Keystroke::parse(key).unwrap();
        let taken = view.update_in(&mut vcx, |pane, window, cx| pane.key(&key, window, cx));
        assert_eq!(taken, cfg!(target_os = "linux"), "{key}");
    }
    view.update_in(&mut vcx, |pane, window, cx| {
        let space = gpui::Keystroke::parse("space").unwrap();
        #[cfg(target_os = "linux")]
        {
            pane.focus_page_for_test();
            let taken = pane.key(&space, window, cx);
            assert!(!taken, "the reader took a key a pressed page had");
            pane.focus_native();
        }
        pane.occlude_web(true);
        let taken = pane.key(&space, window, cx);
        assert!(!taken, "the reader scrolled a hidden page");
        pane.occlude_web(false);
    });

    vcx.simulate_keystrokes("c");
    vcx.refresh().expect("draw the chat");
    vcx.simulate_keystrokes("a space b");
    let draft = view.read_with(&vcx, |pane, cx| pane.chat_draft_for_test(cx));
    assert_eq!(draft.as_deref(), Some("a b"));
    close_browser(window, &mut vcx);
}

/// The app brings its window forward for a pane or a question too. A page pressed
/// before then leaves them the keys: it goes on with them in the chosen pane alone.
#[cfg(target_os = "linux")]
#[gpui::test]
fn a_pressed_page_goes_on_with_the_keys_in_the_chosen_pane_alone(cx: &mut TestAppContext) {
    let core = FakeCore::start("pressed-page");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let documents = View {
        feed: Some(Section::Documents),
        ..View::of(ViewKind::Reports)
    };
    let pane = window
        .update(&mut vcx, |browser, window, cx| {
            let model = browser.layout.as_ref().unwrap().model();
            let pane = model.pane().unwrap().id.clone();
            assert!(browser.open_view(&pane, documents, window, cx));
            pane
        })
        .expect("open Documents");
    wait_for_save(window, &mut vcx);
    let right = agent_interface_model::Direction::Right;
    let other = super::split_current_pane(window, &mut vcx, right, true);
    window
        .update(&mut vcx, |browser, window, cx| {
            let view = browser.views[&pane].0.clone();
            view.read(cx).focus_page_for_test();
            let choose = |browser: &mut super::Browser, pane: &str| {
                let layout = browser.layout.as_mut().unwrap();
                assert!(layout.navigate_mut(|model| model.choose_pane(pane)));
            };
            choose(browser, &other);
            let page = browser.page_to_refocus(window, cx);
            assert!(page.is_none(), "a page took the keys from the chosen pane");
            choose(browser, &pane);
            let page = browser.page_to_refocus(window, cx);
            assert!(
                page == Some(&view),
                "the pressed page was left without keys"
            );
            // GPUI draws the question itself, as it does where X11 has none.
            cx.set_prompt_builder(gpui::fallback_prompt_renderer);
            let _answer = window.prompt(gpui::PromptLevel::Warning, "Sure?", None, &["Yes"], cx);
            let page = browser.page_to_refocus(window, cx);
            assert!(page.is_none(), "a page took the keys from a question");
        })
        .expect("ask which page goes on with the keys");
    close_browser(window, &mut vcx);
}

/// A page tells of a press in it only once its own code gets to it. A key pressed
/// in it meanwhile is for its pane all the same, not for the one chosen before.
#[cfg(target_os = "linux")]
#[gpui::test]
fn a_key_from_a_page_acts_in_the_pane_of_that_page(cx: &mut TestAppContext) {
    use crate::desktop::{shortcuts::platform_key, views::artifact_web::linux_dispatch};
    let core = FakeCore::start("key-from-page");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let documents = View {
        feed: Some(Section::Documents),
        ..View::of(ViewKind::Reports)
    };
    let pane = window
        .update(&mut vcx, |browser, window, cx| {
            let model = browser.layout.as_ref().unwrap().model();
            let pane = model.pane().unwrap().id.clone();
            assert!(browser.open_view(&pane, documents, window, cx));
            pane
        })
        .expect("open Documents");
    wait_for_save(window, &mut vcx);
    let right = agent_interface_model::Direction::Right;
    let other = super::split_current_pane(window, &mut vcx, right, true);
    let on_key = window
        .update(&mut vcx, |browser, window, cx| {
            let layout = browser.layout.as_mut().unwrap();
            assert!(layout.navigate_mut(|model| model.choose_pane(&other)));
            browser.views[&pane].0.read(cx).focus_page_for_test();
            linux_dispatch(window, cx)
        })
        .expect("press the page");
    assert!(on_key(
        gpui::Keystroke::parse(platform_key("cmd-w")).unwrap()
    ));
    wait_for_save(window, &mut vcx);
    let left = window
        .read_with(&vcx, |browser, _| {
            let model = browser.layout.as_ref().unwrap().model();
            let leaves = model.tab().unwrap().tree.leaves();
            leaves
                .iter()
                .map(|leaf| leaf.id.clone())
                .collect::<Vec<_>>()
        })
        .expect("read the panes left");
    assert_eq!(left, [other], "the pane beside the pressed page was closed");
    close_browser(window, &mut vcx);
}

/// A page that is slow to answer hands an Escape on late, here after another was pressed.
#[cfg(target_os = "linux")]
#[gpui::test]
fn a_late_escape_counts_only_while_its_page_has_the_keys(cx: &mut TestAppContext) {
    use std::{cell::Cell, rc::Rc};
    let core = FakeCore::start("late-escape");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let heard = Rc::new(Cell::new(0));
    let focused = Rc::new(Cell::new(true));
    let on_escape = window
        .update(&mut vcx, |_, window, cx| {
            let heard = heard.clone();
            cx.intercept_keystrokes(move |_, _, _| heard.set(heard.get() + 1))
                .detach();
            let parked = Rc::new(Cell::new(false));
            crate::desktop::views::artifact_web::linux_escape(parked, focused.clone(), window, cx)
        })
        .expect("read the window");
    on_escape(false);
    vcx.run_until_parked();
    assert_eq!(heard.get(), 1, "the page has the keys");
    on_escape(false);
    focused.set(false);
    vcx.run_until_parked();
    assert_eq!(heard.get(), 1, "another page has them");
    close_browser(window, &mut vcx);
}

/// The bar that finds text goes with its page. Typed into at that time, it leaves the
/// keys to the window, not to a field that nobody sees.
#[gpui::test]
fn a_find_bar_that_goes_with_its_page_gives_its_keys_back(cx: &mut TestAppContext) {
    let core = FakeCore::start("find-page-lost");
    route_default_core(&core);
    let document: Value =
        serde_json::from_str(DOCUMENT_SUMMARY_FIXTURE).expect("document summary fixture");
    core.route(
        "GET",
        "/api/documents?limit=100",
        FakeReply::ok(json!({ "items": [&document], "has_more": false, "next_before_id": null })),
    );
    core.route_document(41, &document);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let documents = View {
        feed: Some(Section::Documents),
        ..View::of(ViewKind::Reports)
    };
    let pane = window
        .update(&mut vcx, |browser, window, cx| {
            browser.keep_lost_focus(window, cx);
            let model = browser.layout.as_ref().unwrap().model();
            let pane = model.pane().unwrap().id.clone();
            assert!(browser.open_view(&pane, documents, window, cx));
            pane
        })
        .expect("open Documents");
    wait_for_save(window, &mut vcx);
    wait_until(&mut vcx, window, |browser, cx| {
        let view = browser.views.get(&pane);
        view.is_some_and(|(view, _)| view.read(cx).shown_reports_count() == 1)
    });
    let view = window
        .read_with(&vcx, |browser, _| browser.views[&pane].0.clone())
        .expect("read browser");
    view.update(&mut vcx, |pane, cx| {
        pane.stand_in_page_for_test();
        assert!(pane.open_first_report_for_test(cx));
    });
    wait_until(&mut vcx, window, |_, cx| {
        view.read(cx).open_document_served_html().is_some()
    });
    assert!(view.update_in(&mut vcx, |pane, window, cx| pane.open_find(window, cx)));
    vcx.refresh().expect("draw the bar");
    vcx.run_until_parked();
    let typed_into = view.update_in(&mut vcx, |pane, window, cx| pane.finds(window, cx));
    assert!(typed_into, "the open bar has no keys");

    view.update(&mut vcx, |pane, cx| pane.lose_page_for_test(cx));
    for _ in 0..2 {
        vcx.refresh().expect("draw without the page");
        vcx.run_until_parked();
    }
    window
        .update(&mut vcx, |browser, window, _| {
            let navigation = browser.navigation.as_ref().expect("navigation");
            assert!(navigation.is_focused(window), "nothing drawn has the keys");
        })
        .expect("read who has the keys");
    close_browser(window, &mut vcx);
}

/// Connections takes the keys at every press, and leaves its view at Escape.
/// After a double click on its header, Escape brings the other panes back.
#[cfg(debug_assertions)]
#[gpui::test]
fn escape_ends_an_expansion_begun_on_the_header_of_connections(cx: &mut TestAppContext) {
    use crate::desktop::design::tokens;

    let core = FakeCore::start("connections-expanded");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    window
        .update(&mut vcx, |browser, window, cx| {
            let target = browser.creation_target().expect("creation target");
            assert!(browser.open_connections(Some(&target), None, false, window, cx));
        })
        .expect("open Connections");
    wait_for_save(window, &mut vcx);
    vcx.refresh().expect("draw Connections");
    vcx.run_until_parked();
    let (pane, header) = window
        .read_with(&vcx, |browser, _| {
            let model = browser.layout.as_ref().unwrap().model();
            let pane = model.pane().unwrap().id.clone();
            let bounds = browser.pane_bounds.borrow()[&pane];
            let middle = gpui::px(tokens().size.pane_header / 2.0);
            let header = gpui::point(bounds.center().x, bounds.top() + middle);
            (pane, header)
        })
        .expect("read browser");
    press(&mut vcx, header, 1);
    let has_keys = window
        .update(&mut vcx, |browser, window, _| {
            !browser.navigation.as_ref().unwrap().is_focused(window)
        })
        .expect("read browser");
    assert!(has_keys, "Connections takes the keys");
    press(&mut vcx, header, 2);
    assert!(is_expanded(window, &vcx));
    held::repeat_escape(&mut vcx);
    assert!(is_expanded(window, &vcx), "held on from what it closed");
    vcx.simulate_keystrokes("escape");
    assert!(!is_expanded(window, &vcx));
    let is_there = window
        .read_with(&vcx, |browser, _| browser.views.contains_key(&pane))
        .expect("read browser");
    assert!(is_there, "Escape left Connections");
    close_browser(window, &mut vcx);
}

/// The status row under a quick view is the row's to its top: a press
/// there leaves the view its keys, and its words close and open views.
// `debug_bounds` is recorded only with debug assertions.
#[cfg(debug_assertions)]
#[gpui::test]
fn a_press_on_the_status_rows_top_is_the_rows(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let core = FakeCore::start("quick-row-top");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        !browser.new_panes.is_empty() && browser.quick_connection().is_some()
    });
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Usage, window, cx)
        })
        .expect("open a quick view");
    // The row folds to the width it was last drawn at.
    for _ in 0..2 {
        vcx.run_until_parked();
        vcx.refresh().expect("draw");
    }
    let keyed = |vcx: &VisualTestContext| {
        window
            .read_with(vcx, |browser, _| browser.quick.keyed())
            .expect("read browser")
    };
    assert!(keyed(&vcx), "the view opened without the keys");
    let row = vcx.debug_bounds("status-row").expect("the row");
    let edge = gpui::point(row.left() + gpui::px(2.0), row.top() + gpui::px(1.0));
    vcx.simulate_click(edge, gpui::Modifiers::none());
    vcx.run_until_parked();
    assert!(keyed(&vcx), "a press on the row's top let the view go");
    let usage = vcx.debug_bounds("quick-usage").expect("Usage in the row");
    let top = gpui::point(usage.center().x, usage.top() + gpui::px(1.0));
    vcx.simulate_click(top, gpui::Modifiers::none());
    vcx.run_until_parked();
    let open = window
        .read_with(&vcx, |browser, _| browser.quick.open())
        .expect("read browser");
    assert_eq!(open, None, "the top of Usage did not close its view");
    close_browser(window, &mut vcx);
}

/// A press beside a quick view leaves it open, its keys going to what is
/// beside: Escape there is no longer the view's.
#[gpui::test]
fn a_press_beside_a_quick_view_keeps_it_open(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let core = FakeCore::start("quick-press-beside");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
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

/// Activity is lifted in a wider panel than the views that share one, still
/// inside a small window, and is moved without moving them.
#[gpui::test]
fn activity_has_a_panel_of_its_own_size_and_place(cx: &mut TestAppContext) {
    use crate::desktop::{design::tokens, quick::Quick};
    let core = FakeCore::start("quick-activity-panel");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.quick_connection().is_some()
    });
    let show = |vcx: &mut gpui::VisualTestContext, kind| {
        window
            .update(vcx, |browser, window, cx| {
                browser.open_quick(kind, window, cx)
            })
            .expect("open a quick view");
        // Drawn once to measure the layer, and again to lie in it.
        for _ in 0..2 {
            vcx.run_until_parked();
            vcx.refresh().expect("draw");
        }
        window
            .read_with(vcx, |browser, _| browser.quick_panel_bounds())
            .expect("read browser")
            .expect("the panel is drawn")
    };
    let sizes = &tokens().size;
    vcx.simulate_resize(gpui::size(gpui::px(1710.0), gpui::px(1076.0)));
    let usage = show(&mut vcx, Quick::Usage);
    let activity = show(&mut vcx, Quick::Activity);
    assert_eq!(usage.size.width, gpui::px(sizes.quick_width));
    assert_eq!(
        activity.size,
        gpui::size(
            gpui::px(sizes.activity_width),
            gpui::px(sizes.activity_height)
        )
    );

    // Moved by its header.
    let from = activity.origin + gpui::point(gpui::px(500.0), gpui::px(8.0));
    let to = from - gpui::point(gpui::px(60.0), gpui::px(40.0));
    vcx.simulate_mouse_down(from, gpui::MouseButton::Left, gpui::Modifiers::none());
    vcx.simulate_mouse_move(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    vcx.simulate_mouse_up(to, gpui::MouseButton::Left, gpui::Modifiers::none());
    assert_eq!(show(&mut vcx, Quick::Usage), usage);
    let moved = show(&mut vcx, Quick::Activity);
    assert_eq!(moved.origin, activity.origin - (from - to));

    vcx.simulate_resize(gpui::size(gpui::px(900.0), gpui::px(600.0)));
    let small = show(&mut vcx, Quick::Activity);
    assert!(small.left() >= gpui::px(0.0) && small.right() <= gpui::px(900.0));
    assert!(small.top() >= gpui::px(0.0) && small.bottom() <= gpui::px(600.0));
    close_browser(window, &mut vcx);
}

/// Close typed over a quick view, when no menu binding takes it first,
/// closes the view alone.
#[gpui::test]
fn close_typed_over_a_quick_view_closes_the_view_alone(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let core = FakeCore::start("quick-close-typed");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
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
    let core = FakeCore::start("quick-panel-keys");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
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
            window.blur(cx);
            assert!(browser.reader_has_keys(window, cx));
            window.focus(&panel, cx);
            assert!(browser.reader_has_keys(window, cx));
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
    let core = FakeCore::start("quick-switched-off");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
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
/// goes to it through Agent Interface Core and is marked sent.
#[gpui::test]
fn a_note_typed_in_the_pad_is_kept_and_goes_to_the_agent_it_is_dropped_on(cx: &mut TestAppContext) {
    use crate::desktop::{notes, quick::Quick};
    let core = FakeCore::start("notes-pad");
    route_default_core(&core);
    core.route(
        "POST",
        "/api/messages",
        FakeReply::ok(json!({
            "ok": true,
            "queued": false,
            "outcome": "delivered",
            "detail": "Delivered to worker"
        })),
    );
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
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
    let posted = wait_for_request(&core, &mut vcx, since, "POST", "/api/messages").json();
    assert_eq!(posted["target_session"], "worker");
    assert_eq!(posted["message"], "ask leo");
    wait_until(&mut vcx, window, |_, _| {
        notes::note(kept[0].id).unwrap().sent.as_deref() == Some("worker")
    });
    close_browser(window, &mut vcx);
}

/// A new tab's or a split's finder takes the keys: menus over it close,
/// and a quick view stays open without them.
#[gpui::test]
fn a_new_tab_takes_the_keys_from_what_is_open_over_its_finder(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let core = FakeCore::start("draft-over-notes");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Notes, window, cx);
            browser.icon_picker = true;
            browser.account_menu = Some("pane".into());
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
            assert!(browser.account_menu.is_none(), "a pane's accounts stayed");
            // A split's finder as well.
            assert!(browser.drop_draft(cx), "the new tab's finder stayed");
            browser.account_menu = Some("pane".into());
            let target = browser.creation_target();
            let split = Some(agent_interface_model::Direction::Right);
            browser.begin_draft(split, target.as_ref(), window, cx);
            let draft = browser.draft.as_ref().expect("a split's finder");
            assert!(draft.split.is_some());
            assert!(browser.account_menu.is_none(), "a pane's accounts stayed");
        })
        .expect("begin a new tab, then a split");
    close_browser(window, &mut vcx);
}

#[gpui::test]
fn closing_settings_over_notes_gives_the_note_back_the_keys(cx: &mut TestAppContext) {
    use crate::desktop::{notes, quick::Quick, settings_profiles::Origin};
    let core = FakeCore::start("settings-over-notes");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Notes, window, cx);
            browser.open_settings(Origin::capture(cx), window, cx);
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
    let core = FakeCore::start("quick-link-first-tab");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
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

/// The pane is one on Videos, also when it opens again later, and reads the
/// version the link names.
#[gpui::test]
fn a_video_from_a_quick_view_opens_in_a_pane_on_videos(cx: &mut TestAppContext) {
    use agent_interface_model::Feed;

    use crate::desktop::{quick::Quick, views::ViewEvent};
    const VIDEO: &str = "019b4a10c2f07d138e5a6b7c8d9e2b01";
    let version = format!("/api/videos/{VIDEO}/revisions?limit=1&before_id=58");
    let core = FakeCore::start("quick-video");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        !browser.new_panes.is_empty() && browser.quick_connection().is_some()
    });
    let link: agent_interface_roster::views::decisions::Link = serde_json::from_value(json!({
        "kind": "video",
        "video_id": VIDEO,
        "revision_id": 57,
        "title": "Boats"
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
            && core
                .requests()
                .iter()
                .any(|request| request.path == version)
    });
    let feed = window
        .read_with(&vcx, |browser, _| {
            let pane = browser.layout.as_ref()?.model().pane()?;
            pane.view.as_ref()?.feed
        })
        .expect("read browser");
    assert_eq!(feed, Some(Feed::Videos));
    close_browser(window, &mut vcx);
}

#[gpui::test]
fn no_chat_under_a_quick_view_counts_as_read_but_one_in_it_does(cx: &mut TestAppContext) {
    use crate::desktop::{quick::Quick, views::ReadCover};
    let core = FakeCore::start("quick-covers-chat");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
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

#[gpui::test]
fn switching_workspaces_retains_quick_view_conversation_drafts_for_bound_profiles(
    cx: &mut TestAppContext,
) {
    use crate::desktop::quick::Quick;

    let core = FakeCore::start("quick-draft-retain");
    route_default_core(&core);
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    wait_until(&mut vcx, window, |browser, _| {
        browser.quick_connection().is_some()
    });

    // Add an unbound workspace beside the bound one.
    let bound_ws_id = window
        .read_with(&vcx, |browser, _| {
            browser
                .layout
                .as_ref()
                .unwrap()
                .model()
                .workspace()
                .unwrap()
                .id
                .clone()
        })
        .unwrap();
    window
        .update(&mut vcx, |browser, window, cx| {
            let (base, mut proposed) = browser.layout.as_ref().unwrap().save_snapshot();
            proposed.add_workspace("Scratch".into());
            browser.save_edit((base, proposed), window, cx);
        })
        .expect("add Scratch workspace");
    wait_for_save(window, &mut vcx);
    let scratch_ws_id = window
        .read_with(&vcx, |browser, _| {
            browser
                .layout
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

    // Open Interactions (with an unsent conversation draft) and Usage (without drafts).
    let interactions_pane = window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Usage, window, cx);
            browser.open_quick(Quick::Interactions, window, cx);
            let pane = browser.quick.shown().expect("Interactions shown");
            assert!(pane.update(cx, |pane, cx| {
                pane.open_interaction_draft_for_test("msg-1", "unsent reply", window, cx)
            }));
            pane
        })
        .expect("open quick views and enter draft");
    vcx.refresh().expect("draw Interactions with draft");

    // Switch to the unbound Scratch workspace: quick views close and stop reading,
    // Usage is dropped, while Interactions stays parked hidden for its bound connection.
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
        .expect("switch to Scratch");
    vcx.refresh().expect("draw Scratch");
    window
        .read_with(&vcx, |browser, cx| {
            assert!(browser.quick.open().is_none());
            assert!(!browser.quick.keeps(Quick::Interactions));
            assert!(!browser.quick.keeps(Quick::Usage));
            assert_eq!(browser.quick.parked_count(), 1);
            assert!(!interactions_pane.read(cx).visibility().get());
        })
        .expect("verify parked state on Scratch");

    // Switch back to the bound workspace: Interactions restores with its exact draft,
    // whereas Usage (no unfinished conversations) was not retained.
    window
        .update(&mut vcx, |browser, _, cx| {
            assert!(
                browser
                    .layout
                    .as_mut()
                    .unwrap()
                    .navigate_mut(|m| m.choose_workspace(&bound_ws_id))
            );
            cx.notify();
        })
        .expect("switch back to bound workspace");
    vcx.refresh().expect("draw bound workspace");
    window
        .update(&mut vcx, |browser, window, cx| {
            assert!(!browser.quick.keeps(Quick::Usage));
            browser.open_quick(Quick::Interactions, window, cx);
            let restored = browser.quick.shown().expect("Interactions restored");
            assert_eq!(restored, interactions_pane);
            assert_eq!(
                restored.read(cx).interaction_draft_for_test(cx).as_deref(),
                Some("unsent reply")
            );
        })
        .expect("verify restored draft");

    // If the parked view's unfinished work clears while parked (e.g. an in-flight
    // send finishes without a redraw), returning to the workspace prunes it
    // instead of restoring an empty view.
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
        .expect("switch to Scratch for cleared-draft check");
    vcx.refresh().expect("park Interactions on Scratch");
    window
        .update(&mut vcx, |browser, window, cx| {
            assert_eq!(browser.quick.parked_count(), 1);
            interactions_pane.update(cx, |pane, cx| {
                assert!(pane.open_interaction_draft_for_test("msg-1", "", window, cx));
            });
            assert!(
                browser
                    .layout
                    .as_mut()
                    .unwrap()
                    .navigate_mut(|m| m.choose_workspace(&bound_ws_id))
            );
            cx.notify();
        })
        .expect("clear draft while parked and switch back");
    vcx.refresh().expect("draw bound workspace after clear");
    window
        .read_with(&vcx, |browser, _| {
            assert!(!browser.quick.keeps(Quick::Interactions));
            assert_eq!(browser.quick.parked_count(), 0);
        })
        .expect("cleared parked view was not restored");

    // Re-enter a draft and confirm expiring the bound workspace's connection
    // also discards the parked view.
    window
        .update(&mut vcx, |browser, window, cx| {
            browser.open_quick(Quick::Interactions, window, cx);
            let pane = browser.quick.shown().expect("Interactions reopened");
            assert!(pane.update(cx, |pane, cx| {
                pane.open_interaction_draft_for_test("msg-1", "unsent reply 2", window, cx)
            }));
        })
        .expect("re-enter draft");
    let conn_key = window
        .read_with(&vcx, |browser, _| {
            browser
                .quick_connection()
                .expect("bound connection")
                .connection_key()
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
        .expect("switch to Scratch again");
    vcx.refresh().expect("draw Scratch again");
    window
        .update(&mut vcx, |browser, _, cx| {
            browser.workspace_profiles.expire_connection(&conn_key);
            cx.notify();
        })
        .expect("expire connection");
    vcx.refresh().expect("prune parked views");
    window
        .read_with(&vcx, |browser, _| {
            assert!(!browser.quick.keeps(Quick::Interactions));
            assert_eq!(browser.quick.parked_count(), 0);
        })
        .expect("verify pruned");
    close_browser(window, &mut vcx);
}

/// The status row marks Usage with a dot while accounts on the machines
/// that are connected need the owner, as Core counts them, and clears it
/// once none does.
#[gpui::test]
fn the_status_row_marks_usage_while_an_account_needs_you(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let core = FakeCore::start("usage-dot");
    route_default_core(&core);
    let mut snapshot: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../roster/src/profiles/runtime_accounts/fixtures/desktop-accounts.json"
    ))
    .unwrap();
    snapshot["machine"] = "machine-usage-dot".into();
    let path = "/api/runtime-accounts?machine=machine-usage-dot";
    core.route("GET", path, FakeReply::ok(snapshot));
    let attention = |count: u32| {
        FakeReply::ok(
            serde_json::json!({"revision": 1, "total": count, "by_machine": [
                {"machine_id": "machine-usage-dot", "attention_count": count, "online": true}
            ]}),
        )
    };
    core.route("GET", "/api/runtime-accounts/attention", attention(1));
    let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
    let usage_count = |vcx: &mut VisualTestContext, want: usize| {
        for _ in 0..40 {
            vcx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            vcx.run_until_parked();
            let count = window
                .read_with(vcx, |browser, cx| browser.quick_count(Quick::Usage, cx))
                .expect("read browser");
            if count == want {
                return;
            }
        }
        panic!("Usage never counted {want}");
    };
    usage_count(&mut vcx, 1);

    core.route("GET", "/api/runtime-accounts/attention", attention(0));
    usage_count(&mut vcx, 0);
    close_browser(window, &mut vcx);
}

/// Only the newest responses are read, so while older ones remain the
/// count beside Responses says there may be more.
#[gpui::test]
fn the_status_row_says_when_older_responses_were_not_counted(cx: &mut TestAppContext) {
    use crate::desktop::quick::Quick;
    let core = FakeCore::start("responses-more");
    route_default_core(&core);
    let responses = |more: bool| {
        FakeReply::ok(serde_json::json!({"items": [{
            "id": 12, "author_id": "b".repeat(32), "author_name": "worker",
            "agent_name": "worker", "created_at": "2026-12-05T12:00:00Z",
            "conversation_id": "12", "superseded_by": null,
            "response": {"question": "Ship it?", "answer": "Yes.", "action": "Done"},
        }], "has_more": more, "next_before_id": more.then_some(12)}))
    };
    for (more, label) in [(true, "1+"), (false, "1")] {
        core.route("GET", "/api/responses?limit=50", responses(more));
        // The page after it can't be read, which ends the read there.
        let older = "/api/responses?limit=50&before_id=12";
        core.route("GET", older, FakeReply::raw(500, ""));
        let (_dir, window, mut vcx) = open_bound_browser(&core, true, cx);
        wait_until(&mut vcx, window, |browser, cx| {
            browser.quick_count(Quick::Responses, cx) == 1
        });
        let said = window
            .read_with(&vcx, |browser, _| browser.quick_more(&[Quick::Responses]))
            .expect("read browser");
        assert_eq!(crate::desktop::components::count_label(1, said), label);
        close_browser(window, &mut vcx);
    }
}
