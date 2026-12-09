//! Unit tests for Waiting on You decisions.

use super::*;

fn pick(revision: u32) -> Pick {
    Pick {
        revision,
        option: Some("a".into()),
    }
}

fn queue(items: Vec<Decision>) -> DecisionPage {
    DecisionPage { items, older: None }
}

#[test]
fn a_refused_retry_keeps_the_unconfirmed_submission() {
    let mut state = State::default();
    state.in_flight.insert("a".into());
    judge(&mut state, batch(&["a"]), Err(SubmitError::Unknown));
    assert_eq!(state.unconfirmed, Some(batch(&["a"])));
    assert!(state.in_flight.contains("a"));
    judge(
        &mut state,
        batch(&["a"]),
        Err(SubmitError::Refused("Busy.".into())),
    );
    assert!(state.unconfirmed.is_some() && state.in_flight.contains("a"));
    // A first try refused took nothing.
    state.unconfirmed = None;
    judge(
        &mut state,
        batch(&["a"]),
        Err(SubmitError::Refused("Busy.".into())),
    );
    assert!(state.in_flight.is_empty());
}

#[test]
fn answers_being_sent_are_kept_and_locked() {
    let mut state = State::default();
    state.picks.insert("a".into(), pick(2));
    state.in_flight.insert("a".into());
    state.observe(&queue(Vec::new()));
    assert!(state.picks.contains_key("a"));
    assert!(state.touch("a", 2).is_none());
}

fn batch(ids: &[&str]) -> Batch {
    Batch {
        request_id: "r".into(),
        answers: ids
            .iter()
            .map(|id| AnswerDraft {
                decision_id: (*id).into(),
                revision: 1,
                option_id: Some("a".into()),
                note: None,
            })
            .collect(),
        questions: ids.iter().map(|id| format!("{id}?")).collect(),
    }
}

mod view_tests {
    use std::{cell::RefCell, rc::Rc};

    use crate::desktop::{
        agent_status::{LiveAgents, start_bound},
        views::{
            Data, ViewEvent, ViewPane,
            test_backbone::{
                FakeBackbone, FakeReply, TEST_TIMEOUT, close_window, draw_window,
                drive_until_request, open_window, test_folders, wait_until,
            },
        },
    };
    use agent_interface_core::{View, ViewKind};
    use gpui::{Keystroke, Modifiers, VisualTestContext, WindowHandle};
    use serde_json::{Value, json};

    const DECISIONS_FIXTURE: &str =
        include_str!("../../../../../roster/src/views/fixtures/decisions.json");
    const DECISIONS_HISTORY_FIXTURE: &str =
        include_str!("../../../../../roster/src/views/fixtures/decisions-history.json");
    const DECISION_ACTIONS_FIXTURE: &str =
        include_str!("../../../../../roster/src/views/fixtures/decision-actions.json");

    const DECISION_BUILDS: &str = "019b0d4e000004017a108b203c40d5e6";
    const OPTION_RESUME: &str = "019b0d4e000004117a108b203c40d5e6";
    const DECISION_CHANGELOG: &str = "019b0d4e000004057a108b203c40d5e6";
    const DECISION_NIGHTLY: &str = "019b0d4e000004067a108b203c40d5e6";
    const OPTION_MOVE_NIGHTLY: &str = "019b0d4e000004417a108b203c40d5e6";

    fn submit_shortcut() -> Keystroke {
        Keystroke {
            modifiers: Modifiers::secondary_key(),
            key: "enter".into(),
            ..Default::default()
        }
    }

    fn accepted_results() -> Vec<Value> {
        let actions: Value =
            serde_json::from_str(DECISION_ACTIONS_FIXTURE).expect("parse decision-actions");
        actions["submit"]["response"]["results"]
            .as_array()
            .expect("submit results array")
            .clone()
    }

    struct WaitingHarness {
        decisions_json: Value,
        backbone: FakeBackbone,
        agents: LiveAgents,
        window: WindowHandle<ViewPane>,
        visual: VisualTestContext,
    }

    impl WaitingHarness {
        fn open(cx: &mut gpui::TestAppContext, label: &str) -> Self {
            let decisions_json: Value =
                serde_json::from_str(DECISIONS_FIXTURE).expect("parse decisions fixture");
            let backbone = FakeBackbone::start(label);
            backbone.route(
                "GET",
                "/api/decisions",
                FakeReply::raw(200, DECISIONS_FIXTURE),
            );
            backbone.route(
                "GET",
                "/api/agents",
                FakeReply::ok(json!({ "items": [], "total": 0 })),
            );
            backbone.route("GET", "/api/swarms", FakeReply::ok(json!({ "items": [] })));

            cx.executor().allow_parking();
            let connection = backbone.connection();
            let agents = cx
                .update(|cx| start_bound(connection.clone(), cx))
                .expect("start bound live agents");
            let pane_agents = agents.clone();
            let (window, mut visual) = open_window(cx, |window, cx| {
                ViewPane::new_bound(
                    View::of(ViewKind::Reports),
                    connection,
                    None,
                    pane_agents,
                    test_folders(),
                    window,
                    cx,
                )
            });

            let cursor = backbone.request_cursor();
            window
                .update(&mut visual, |pane, _, cx| {
                    pane.set_visible(true, false, cx);
                })
                .unwrap();

            drive_until_request(
                &backbone,
                &mut visual,
                cursor,
                "GET",
                "/api/decisions",
                TEST_TIMEOUT,
            );
            wait_until(
                &mut visual,
                window,
                TEST_TIMEOUT,
                |pane, _| matches!(&pane.data, Some(Data::Decisions(page)) if page.items.len() == 4),
            );
            draw_window(&mut visual);

            Self {
                decisions_json,
                backbone,
                agents,
                window,
                visual,
            }
        }

        fn pick_option(&mut self, decision_id: &str, revision: u32, option_id: &str) {
            self.window
                .update(&mut self.visual, |pane, _, cx| {
                    let pick = pane
                        .reports
                        .waiting
                        .touch(decision_id, revision)
                        .expect("decision not in flight");
                    pick.option = Some(option_id.to_owned());
                    pane.reports.waiting.settle(decision_id);
                    cx.notify();
                })
                .unwrap();
            draw_window(&mut self.visual);
        }

        fn finish(mut self) {
            self.window
                .update(&mut self.visual, |pane, _, cx| {
                    pane.set_visible(false, true, cx);
                })
                .unwrap();
            close_window(&mut self.visual, self.window);
            drop(self.agents);
            self.visual.run_until_parked();
            drop(self.backbone);
        }
    }

    #[gpui::test]
    fn submitting_a_picked_option_sends_post_answers_removing_closed_decision(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut h = WaitingHarness::open(cx, "dec-submit");
        h.pick_option(DECISION_BUILDS, 2, OPTION_RESUME);

        let accepted = accepted_results()[0].clone();
        let mut remaining = h.decisions_json.clone();
        remaining["items"]
            .as_array_mut()
            .unwrap()
            .retain(|item| item["decision_id"] != DECISION_BUILDS);

        h.backbone.enqueue(
            "POST",
            "/api/decisions/answers",
            FakeReply::ok(json!({ "results": [accepted] })),
        );
        h.backbone
            .route("GET", "/api/decisions", FakeReply::ok(&remaining));

        let cursor = h.backbone.request_cursor();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&submit_shortcut(), window, cx));
            })
            .unwrap();

        let post = drive_until_request(
            &h.backbone,
            &mut h.visual,
            cursor,
            "POST",
            "/api/decisions/answers",
            TEST_TIMEOUT,
        );
        assert_eq!(
            post.header("x-backbone-profile-id"),
            Some(h.backbone.profile_id())
        );
        assert_eq!(
            post.json(),
            json!({
                "answers": [{
                    "decision_id": DECISION_BUILDS,
                    "revision": 2,
                    "option_id": OPTION_RESUME
                }]
            })
        );

        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            !pane.reports.waiting.sending && pane.reports.waiting.sent.is_some()
        });
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, _| {
                assert_eq!(
                    pane.reports.waiting.sent.as_deref(),
                    Some("orchestrator (1) and builder (1)")
                );
                assert!(pane.reports.waiting.in_flight.is_empty());
                assert!(pane.reports.waiting.picks.is_empty());
                let Some(Data::Decisions(page)) = &pane.data else {
                    panic!("expected decisions data");
                };
                assert_eq!(page.items.len(), 3);
                assert!(page.items.iter().all(|d| d.decision_id != DECISION_BUILDS));
            })
            .unwrap();

        h.finish();
    }

    #[gpui::test]
    fn a_submission_that_hits_a_500_is_retried_with_the_same_request_id(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut h = WaitingHarness::open(cx, "dec-retry");
        h.pick_option(DECISION_BUILDS, 2, OPTION_RESUME);

        let accepted = accepted_results()[0].clone();
        let mut remaining = h.decisions_json.clone();
        remaining["items"]
            .as_array_mut()
            .unwrap()
            .retain(|item| item["decision_id"] != DECISION_BUILDS);

        h.backbone.enqueue(
            "POST",
            "/api/decisions/answers",
            FakeReply::json(500, json!({ "detail": { "message": "temporary outage" } })),
        );
        h.backbone.enqueue(
            "POST",
            "/api/decisions/answers",
            FakeReply::ok(json!({ "results": [accepted] })),
        );

        let cursor = h.backbone.request_cursor();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&submit_shortcut(), window, cx));
            })
            .unwrap();
        let first_post = drive_until_request(
            &h.backbone,
            &mut h.visual,
            cursor,
            "POST",
            "/api/decisions/answers",
            TEST_TIMEOUT,
        );
        let first_request_id = first_post
            .header("x-backbone-request-id")
            .expect("X-Backbone-Request-ID header")
            .to_owned();

        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            !pane.reports.waiting.sending && pane.reports.waiting.unconfirmed.is_some()
        });
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, _| {
                assert!(pane.reports.waiting.in_flight.contains(DECISION_BUILDS));
                assert!(pane.reports.waiting.failure.is_none());
            })
            .unwrap();

        h.backbone
            .route("GET", "/api/decisions", FakeReply::ok(&remaining));

        let cursor = h.backbone.request_cursor();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&submit_shortcut(), window, cx));
            })
            .unwrap();
        let retry_post = drive_until_request(
            &h.backbone,
            &mut h.visual,
            cursor,
            "POST",
            "/api/decisions/answers",
            TEST_TIMEOUT,
        );
        assert_eq!(
            retry_post.header("x-backbone-request-id"),
            Some(first_request_id.as_str())
        );
        assert_eq!(retry_post.json(), first_post.json());

        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            !pane.reports.waiting.sending
                && pane.reports.waiting.unconfirmed.is_none()
                && pane.reports.waiting.sent.is_some()
        });
        draw_window(&mut h.visual);

        h.finish();
    }

    #[gpui::test]
    fn batch_submit_sends_multiple_answers_with_notes_in_one_post(cx: &mut gpui::TestAppContext) {
        let mut h = WaitingHarness::open(cx, "dec-batch");

        // Answer 1: option + note; Answer 2: note-only; Answer 3: option-only (note_accepted: false).
        h.pick_option(DECISION_BUILDS, 2, OPTION_RESUME);
        h.pick_option(DECISION_NIGHTLY, 1, OPTION_MOVE_NIGHTLY);
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.reports.waiting.notes[DECISION_BUILDS]
                    .update(cx, |f, cx| f.set_value("Stop if <3 GB left.", cx));
                pane.reports.waiting.notes[DECISION_CHANGELOG]
                    .update(cx, |f, cx| f.set_value("Write for end users first.", cx));
            })
            .unwrap();
        draw_window(&mut h.visual);

        let results = accepted_results();
        // Fixture indices: 0 = builds (401), 2 = changelog (405), 3 = nightly (406).
        let receipt = json!({ "results": [results[0], results[2], results[3]] });
        let mut remaining = h.decisions_json.clone();
        remaining["items"].as_array_mut().unwrap().retain(|item| {
            !matches!(
                item["decision_id"].as_str(),
                Some(DECISION_BUILDS | DECISION_CHANGELOG | DECISION_NIGHTLY)
            )
        });

        h.backbone
            .enqueue("POST", "/api/decisions/answers", FakeReply::ok(&receipt));
        h.backbone
            .route("GET", "/api/decisions", FakeReply::ok(&remaining));

        let cursor = h.backbone.request_cursor();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&submit_shortcut(), window, cx));
            })
            .unwrap();

        let post = drive_until_request(
            &h.backbone,
            &mut h.visual,
            cursor,
            "POST",
            "/api/decisions/answers",
            TEST_TIMEOUT,
        );
        assert_eq!(
            post.json(),
            json!({
                "answers": [
                    {
                        "decision_id": DECISION_BUILDS,
                        "revision": 2,
                        "option_id": OPTION_RESUME,
                        "note": "Stop if <3 GB left."
                    },
                    {
                        "decision_id": DECISION_CHANGELOG,
                        "revision": 1,
                        "note": "Write for end users first."
                    },
                    {
                        "decision_id": DECISION_NIGHTLY,
                        "revision": 1,
                        "option_id": OPTION_MOVE_NIGHTLY
                    }
                ]
            })
        );

        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            !pane.reports.waiting.sending && pane.reports.waiting.sent.is_some()
        });
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, _| {
                let Some(Data::Decisions(page)) = &pane.data else {
                    panic!("expected decisions data");
                };
                assert_eq!(page.items.len(), 1);
                assert_eq!(
                    pane.reports.waiting.sent.as_deref(),
                    Some("orchestrator (3) and builder (1)")
                );
            })
            .unwrap();

        h.finish();
    }

    #[gpui::test]
    fn partial_batch_refusal_marks_revised_card_stale_while_closing_accepted_one(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut h = WaitingHarness::open(cx, "dec-partial");
        h.pick_option(DECISION_BUILDS, 2, OPTION_RESUME);
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.reports.waiting.notes[DECISION_CHANGELOG]
                    .update(cx, |f, cx| f.set_value("End users first.", cx));
            })
            .unwrap();
        draw_window(&mut h.visual);

        let accepted_builds = accepted_results()[0].clone();
        let mut revised_changelog = h.decisions_json["items"][1].clone();
        revised_changelog["revision"] = json!(2);
        revised_changelog["question"] = json!("Who should read the release notes?");

        let mut after_queue = h.decisions_json.clone();
        after_queue["items"]
            .as_array_mut()
            .unwrap()
            .retain(|item| item["decision_id"] != DECISION_BUILDS);
        after_queue["items"][0] = revised_changelog.clone();

        h.backbone.enqueue(
            "POST",
            "/api/decisions/answers",
            FakeReply::ok(json!({
                "results": [
                    accepted_builds,
                    {
                        "result": "refused",
                        "reason": "revised",
                        "decision": revised_changelog
                    }
                ]
            })),
        );
        h.backbone
            .route("GET", "/api/decisions", FakeReply::ok(&after_queue));

        let cursor = h.backbone.request_cursor();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&submit_shortcut(), window, cx));
            })
            .unwrap();
        drive_until_request(
            &h.backbone,
            &mut h.visual,
            cursor,
            "POST",
            "/api/decisions/answers",
            TEST_TIMEOUT,
        );

        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            !pane.reports.waiting.sending && pane.reports.waiting.sent.is_some()
        });
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, _| {
                assert!(pane.reports.waiting.stale.contains(DECISION_CHANGELOG));
                assert!(pane.reports.waiting.written.contains(DECISION_CHANGELOG));
                let Some(Data::Decisions(page)) = &pane.data else {
                    panic!("expected decisions data");
                };
                assert!(page.items.iter().all(|d| d.decision_id != DECISION_BUILDS));
                let card = page
                    .items
                    .iter()
                    .find(|d| d.decision_id == DECISION_CHANGELOG)
                    .expect("revised card remains open");
                assert_eq!(card.revision, 2);
                assert_eq!(card.question, "Who should read the release notes?");
            })
            .unwrap();

        h.finish();
    }

    #[gpui::test]
    fn switching_to_history_fetches_closed_decisions_page(cx: &mut gpui::TestAppContext) {
        let mut h = WaitingHarness::open(cx, "dec-history");
        h.backbone.route(
            "GET",
            "/api/decisions?state=closed&limit=20",
            FakeReply::raw(200, DECISIONS_HISTORY_FIXTURE),
        );

        let cursor = h.backbone.request_cursor();
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.reports.waiting.show_history(true);
                pane.refetch(true, cx);
            })
            .unwrap();

        drive_until_request(
            &h.backbone,
            &mut h.visual,
            cursor,
            "GET",
            "/api/decisions?state=closed&limit=20",
            TEST_TIMEOUT,
        );
        wait_until(
            &mut h.visual,
            h.window,
            TEST_TIMEOUT,
            |pane, _| matches!(&pane.data, Some(Data::Decisions(page)) if page.items.len() == 5),
        );
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, _| {
                assert!(pane.reports.waiting.history);
                let Some(Data::Decisions(page)) = &pane.data else {
                    panic!("expected history page");
                };
                assert_eq!(page.older.as_deref(), Some("MjAyNi0xMi0wNVQxNToxMDowMFo"));
            })
            .unwrap();

        h.finish();
    }

    #[gpui::test]
    fn loading_older_history_page_fetches_with_before_cursor(cx: &mut gpui::TestAppContext) {
        let mut h = WaitingHarness::open(cx, "dec-older");
        let history_json: Value =
            serde_json::from_str(DECISIONS_HISTORY_FIXTURE).expect("parse history fixture");
        let older_item = history_json["items"][4].clone();
        let older_cursor = "MjAyNi0xMi0wNVQxNToxMDowMFo";

        h.backbone.route(
            "GET",
            "/api/decisions?state=closed&limit=20",
            FakeReply::raw(200, DECISIONS_HISTORY_FIXTURE),
        );
        h.backbone.route(
            "GET",
            &format!("/api/decisions?state=closed&limit=20&before={older_cursor}"),
            FakeReply::ok(json!({ "items": [older_item], "older": null })),
        );

        let cursor = h.backbone.request_cursor();
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.reports.waiting.show_history(true);
                pane.refetch(true, cx);
            })
            .unwrap();
        drive_until_request(
            &h.backbone,
            &mut h.visual,
            cursor,
            "GET",
            "/api/decisions?state=closed&limit=20",
            TEST_TIMEOUT,
        );
        wait_until(
            &mut h.visual,
            h.window,
            TEST_TIMEOUT,
            |pane, _| matches!(&pane.data, Some(Data::Decisions(page)) if page.items.len() == 5),
        );
        draw_window(&mut h.visual);

        let cursor = h.backbone.request_cursor();
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.reports.waiting.pages.push(Some(older_cursor.into()));
                pane.refetch(true, cx);
            })
            .unwrap();

        drive_until_request(
            &h.backbone,
            &mut h.visual,
            cursor,
            "GET",
            &format!("/api/decisions?state=closed&limit=20&before={older_cursor}"),
            TEST_TIMEOUT,
        );
        wait_until(
            &mut h.visual,
            h.window,
            TEST_TIMEOUT,
            |pane, _| matches!(&pane.data, Some(Data::Decisions(page)) if page.items.len() == 1),
        );
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, _| {
                let Some(Data::Decisions(page)) = &pane.data else {
                    panic!("expected older page");
                };
                assert!(page.older.is_none());
                assert_eq!(pane.reports.waiting.pages.len(), 1);
            })
            .unwrap();

        h.finish();
    }

    #[gpui::test]
    fn leaving_with_unsent_answers_warns_first_before_emitting_leave(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut h = WaitingHarness::open(cx, "dec-leave-warn");
        let left = Rc::new(RefCell::new(0usize));
        let left_count = left.clone();
        let pane_entity = h.window.root(&mut h.visual).unwrap();
        let _sub = h.visual.update(|_, cx| {
            cx.subscribe(&pane_entity, move |_, event: &ViewEvent, _| {
                if matches!(event, ViewEvent::Leave) {
                    *left_count.borrow_mut() += 1;
                }
            })
        });

        h.pick_option(DECISION_BUILDS, 2, OPTION_RESUME);
        let escape = Keystroke::parse("escape").unwrap();

        // First Escape warns without emitting Leave.
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&escape, window, cx));
            })
            .unwrap();
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, _| {
                assert!(pane.leave_warned);
            })
            .unwrap();
        assert_eq!(*left.borrow(), 0);

        // Second Escape confirms discard and emits ViewEvent::Leave.
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&escape, window, cx));
            })
            .unwrap();
        h.visual.run_until_parked();
        assert_eq!(*left.borrow(), 1);

        h.finish();
    }
}
