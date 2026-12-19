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

#[test]
fn unsent_tracks_picks_notes_and_unconfirmed_submissions() {
    let mut state = State::default();
    assert!(!state.unsent());

    state.touch("a", 1).unwrap().option = Some("opt".into());
    assert!(state.unsent());
    state.touch("a", 1).unwrap().option = None;
    state.settle("a");
    assert!(!state.unsent());

    state.write("a", 1, true);
    assert!(state.unsent());
    state.write("a", 1, false);
    assert!(!state.unsent());

    state.in_flight.insert("a".into());
    judge(&mut state, batch(&["a"]), Err(SubmitError::Unknown));
    assert!(state.unsent());
    state.release();
    assert!(!state.unsent());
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

    use super::{Link, Target, open_link};

    use crate::desktop::{
        agent_status::{LiveAgents, start_bound},
        views::{
            Data, ViewEvent, ViewPane,
            test_core::{
                BoundViewHarness, FakeCore, FakeReply, TEST_TIMEOUT, close_window, draw_window,
                drive_until_request, open_window, test_folders, wait_until,
            },
        },
    };
    use agent_interface_model::{View, ViewKind};
    use gpui::{Keystroke, Modifiers, VisualTestContext, WindowHandle};
    use serde_json::{Value, json};

    const DECISIONS_FIXTURE: &str =
        include_str!("../../../../../roster/src/views/fixtures/decisions.json");
    const DECISIONS_HISTORY_FIXTURE: &str =
        include_str!("../../../../../roster/src/views/fixtures/decisions-history.json");
    const DECISION_ACTIONS_FIXTURE: &str =
        include_str!("../../../../../roster/src/views/fixtures/decision-actions.json");
    const DOCUMENT_SUMMARY_FIXTURE: &str =
        include_str!("../../../../../roster/src/views/fixtures/document-summary.json");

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
        core: FakeCore,
        agents: LiveAgents,
        window: WindowHandle<ViewPane>,
        visual: VisualTestContext,
    }

    impl WaitingHarness {
        fn open(cx: &mut gpui::TestAppContext, label: &str) -> Self {
            let decisions_json: Value =
                serde_json::from_str(DECISIONS_FIXTURE).expect("parse decisions fixture");
            let core = FakeCore::start(label);
            core.route(
                "GET",
                "/api/decisions",
                FakeReply::raw(200, DECISIONS_FIXTURE),
            );
            core.route(
                "GET",
                "/api/agents",
                FakeReply::ok(json!({ "items": [], "total": 0 })),
            );
            core.route("GET", "/api/swarms", FakeReply::ok(json!({ "items": [] })));

            cx.executor().allow_parking();
            let connection = core.connection();
            let agents = cx
                .update(|cx| start_bound(connection.clone(), cx))
                .expect("start bound live agents");
            let pane_agents = agents.clone();
            let (window, mut visual) = open_window(cx, |window, cx| {
                let mut pane = ViewPane::new_bound(
                    View::of(ViewKind::Reports),
                    connection,
                    pane_agents,
                    test_folders(),
                    window,
                    cx,
                );
                pane.make_quick(cx);
                pane
            });

            let cursor = core.request_cursor();
            window
                .update(&mut visual, |pane, _, cx| {
                    pane.set_visible(true, false, cx);
                })
                .unwrap();

            drive_until_request(
                &core,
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
                core,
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
            drop(self.core);
        }
    }

    #[gpui::test]
    fn copying_a_decision_includes_only_visible_details(cx: &mut gpui::TestAppContext) {
        let mut harness = WaitingHarness::open(cx, "copy-decision");
        for expanded in [false, true] {
            if expanded {
                harness
                    .window
                    .update(&mut harness.visual, |pane, _, cx| {
                        pane.reports.waiting.open.insert(DECISION_BUILDS.to_owned());
                        cx.notify();
                    })
                    .unwrap();
                draw_window(&mut harness.visual);
            }
            harness
                .window
                .update(&mut harness.visual, |pane, window, cx| {
                    for key in ["a", "c"] {
                        assert!(pane.key(
                            &Keystroke {
                                modifiers: Modifiers::secondary_key(),
                                key: key.into(),
                                ..Default::default()
                            },
                            window,
                            cx
                        ));
                    }
                    let text = cx
                        .read_from_clipboard()
                        .and_then(|item| item.text())
                        .unwrap();
                    assert!(text.contains("Resume the paused builds tonight?"));
                    assert_eq!(text.contains("What is happening"), expanded);
                })
                .unwrap();
        }
        harness.finish();
    }

    /// Who asks to join shows while the decisions can't be read, and nothing
    /// is said to wait only once everything that may was read.
    #[gpui::test]
    fn what_waits_shows_whatever_else_cant_be_read(cx: &mut gpui::TestAppContext) {
        const JOINS: &str = "/api/profile/join-requests";
        let request = json!({
            "id": "join-1",
            "machine_id": "machine-2",
            "machine_name": "studio",
            "fingerprint": "AAAA-BBBB",
            "expires_at": "2099-12-19T10:00:00Z",
        });
        let empty: Value = json!({"items": [], "older": null});
        for (label, decisions, joins, none, unread) in [
            (
                "waits-join",
                FakeReply::raw(500, ""),
                FakeReply::ok(json!({"requests": [request]})),
                false,
                false,
            ),
            (
                "waits-unread",
                FakeReply::ok(&empty),
                FakeReply::raw(500, ""),
                false,
                true,
            ),
            (
                "waits-none",
                FakeReply::ok(&empty),
                FakeReply::ok(json!({"requests": []})),
                true,
                false,
            ),
        ] {
            let joined = label == "waits-join";
            let mut h = BoundViewHarness::open(
                label,
                View::of(ViewKind::Reports),
                |core| {
                    core.route("GET", "/api/decisions", decisions);
                    core.route("GET", JOINS, joins);
                },
                cx,
            );
            h.update(|pane, _, cx| pane.make_quick(cx));
            h.draw();
            h.wait_until(|pane, cx| {
                let waiting = &pane.reports.waiting;
                (pane.data.is_some() || pane.error.is_some())
                    && waiting
                        .joins
                        .as_ref()
                        .is_some_and(|(requests, _)| requests.read(cx).current.is_some())
                    && waiting
                        .sites
                        .as_ref()
                        .is_some_and(|(requests, _)| requests.read(cx).current.is_some())
            });
            h.draw();
            let mut drawn = |selector| h.visual.debug_bounds(selector).is_some();
            assert_eq!(drawn("waiting-none"), none, "{label}");
            assert_eq!(drawn("waiting-unread"), unread, "{label}");
            assert_eq!(drawn("waiting-joins"), joined, "{label}");
            if joined {
                // A later read fails: the request stays, said to be out of date.
                assert!(!drawn("waiting-stale"));
                h.update(|pane, _, cx| {
                    let (requests, _) = pane.reports.waiting.joins.as_ref().unwrap();
                    requests.clone().update(cx, |r, _| r.current = Some(false));
                    cx.notify();
                });
                h.draw();
                let mut drawn = |selector| h.visual.debug_bounds(selector).is_some();
                assert!(drawn("waiting-joins") && drawn("waiting-stale"));
            }
            h.finish();
        }
    }

    #[gpui::test]
    fn submitting_a_picked_option_sends_post_answers_removing_closed_decision(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut h = WaitingHarness::open(cx, "dec-submit");
        h.pick_option(DECISION_BUILDS, 2, OPTION_RESUME);

        let accepted = accepted_results()[0].clone();

        h.core.enqueue(
            "POST",
            "/api/decisions/answers",
            FakeReply::ok(json!({ "results": [accepted] })),
        );
        // Fail the follow-up poll so the POST receipt alone proves card removal.
        h.core
            .route("GET", "/api/decisions", FakeReply::raw(500, ""));

        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&submit_shortcut(), window, cx));
            })
            .unwrap();

        let post = drive_until_request(
            &h.core,
            &mut h.visual,
            cursor,
            "POST",
            "/api/decisions/answers",
            TEST_TIMEOUT,
        );
        assert_eq!(
            post.header("x-agent-interface-profile-id"),
            Some(h.core.profile_id())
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

        h.core.enqueue(
            "POST",
            "/api/decisions/answers",
            FakeReply::json(500, json!({ "detail": { "message": "temporary outage" } })),
        );
        h.core.enqueue(
            "POST",
            "/api/decisions/answers",
            FakeReply::ok(json!({ "results": [accepted] })),
        );

        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&submit_shortcut(), window, cx));
            })
            .unwrap();
        let first_post = drive_until_request(
            &h.core,
            &mut h.visual,
            cursor,
            "POST",
            "/api/decisions/answers",
            TEST_TIMEOUT,
        );
        let first_request_id = first_post
            .header("x-agent-interface-request-id")
            .expect("X-Agent-Interface-Request-ID header")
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

        h.core
            .route("GET", "/api/decisions", FakeReply::ok(&remaining));

        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&submit_shortcut(), window, cx));
            })
            .unwrap();
        let retry_post = drive_until_request(
            &h.core,
            &mut h.visual,
            cursor,
            "POST",
            "/api/decisions/answers",
            TEST_TIMEOUT,
        );
        assert_eq!(
            retry_post.header("x-agent-interface-request-id"),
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

        // Answer 1: option + note; Answer 2: note-only; Answer 3: option-only (note_accepted: false),
        // with a note written in state to prove submit() withholds it when note_accepted is false.
        h.pick_option(DECISION_BUILDS, 2, OPTION_RESUME);
        h.pick_option(DECISION_NIGHTLY, 1, OPTION_MOVE_NIGHTLY);
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                pane.reports.waiting.notes[DECISION_BUILDS]
                    .update(cx, |f, cx| f.set_value("Stop if <3 GB left.", cx));
                pane.reports.waiting.notes[DECISION_CHANGELOG]
                    .update(cx, |f, cx| f.set_value("Write for end users first.", cx));
                let withheld = gpui::AppContext::new(cx, |cx| {
                    crate::desktop::NameField::new("Must not be submitted", window, cx)
                });
                pane.reports
                    .waiting
                    .notes
                    .insert(DECISION_NIGHTLY.into(), withheld);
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

        h.core
            .enqueue("POST", "/api/decisions/answers", FakeReply::ok(&receipt));
        h.core
            .route("GET", "/api/decisions", FakeReply::ok(&remaining));

        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&submit_shortcut(), window, cx));
            })
            .unwrap();

        let post = drive_until_request(
            &h.core,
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

        h.core.enqueue(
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
        // Fail follow-up poll so judge() itself proves stale marking and revision replacement.
        h.core
            .route("GET", "/api/decisions", FakeReply::raw(500, ""));

        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                assert!(pane.key(&submit_shortcut(), window, cx));
            })
            .unwrap();
        drive_until_request(
            &h.core,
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
                assert!(
                    !pane
                        .reports
                        .waiting
                        .refused
                        .contains_key(DECISION_CHANGELOG)
                );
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
    fn loading_older_history_page_fetches_with_before_cursor(cx: &mut gpui::TestAppContext) {
        let mut h = WaitingHarness::open(cx, "dec-older");
        let history_json: Value =
            serde_json::from_str(DECISIONS_HISTORY_FIXTURE).expect("parse history fixture");
        let older_id = "019b0d4e000009997a108b203c40d5e6";
        let older_question = "Ship the older archive?";
        let mut older_item = history_json["items"][4].clone();
        older_item["decision_id"] = json!(older_id);
        older_item["question"] = json!(older_question);

        h.core.route(
            "GET",
            "/api/decisions?state=closed&limit=20",
            FakeReply::raw(200, DECISIONS_HISTORY_FIXTURE),
        );

        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.reports.waiting.show_history(true);
                pane.refetch(true, cx);
            })
            .unwrap();
        drive_until_request(
            &h.core,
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

        // Read the served `older` cursor directly from the loaded first page.
        let served_older = h
            .window
            .read_with(&h.visual, |pane, _| match &pane.data {
                Some(Data::Decisions(page)) => page
                    .older
                    .clone()
                    .expect("first history page should expose an older cursor"),
                other => panic!("expected decisions history page, got {other:?}"),
            })
            .unwrap();
        let expected_path = format!("/api/decisions?state=closed&limit=20&before={served_older}");
        h.core.route(
            "GET",
            &expected_path,
            FakeReply::ok(json!({ "items": [older_item], "older": null })),
        );

        let cursor = h.core.request_cursor();
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                let older = match &pane.data {
                    Some(Data::Decisions(page)) => page.older.clone(),
                    _ => None,
                };
                if let Some(older) = older {
                    pane.reports.waiting.pages.push(Some(older));
                    pane.refetch(true, cx);
                }
            })
            .unwrap();

        drive_until_request(
            &h.core,
            &mut h.visual,
            cursor,
            "GET",
            &expected_path,
            TEST_TIMEOUT,
        );
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            matches!(
                &pane.data,
                Some(Data::Decisions(page))
                    if page.items.iter().any(|d| d.decision_id == older_id)
            )
        });
        draw_window(&mut h.visual);

        h.window
            .read_with(&h.visual, |pane, _| {
                let Some(Data::Decisions(page)) = &pane.data else {
                    panic!("expected older page");
                };
                assert_eq!(page.items.len(), 1);
                assert_eq!(page.items[0].decision_id, older_id);
                assert_eq!(page.items[0].question, older_question);
            })
            .unwrap();

        h.finish();
    }

    /// Escape in a note with nothing open over it gives the keys back, so a
    /// quick view's own Escape can close it next.
    #[gpui::test]
    fn escape_in_a_note_gives_the_keys_back(cx: &mut gpui::TestAppContext) {
        let mut h = WaitingHarness::open(cx, "dec-note-escape");
        let focused = Rc::new(RefCell::new(0usize));
        let count = focused.clone();
        let pane_entity = h.window.root(&mut h.visual).unwrap();
        let _sub = h.visual.update(|_, cx| {
            cx.subscribe(&pane_entity, move |_, event: &ViewEvent, _| {
                if matches!(event, ViewEvent::Focus) {
                    *count.borrow_mut() += 1;
                }
            })
        });
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                let focus = pane.reports.waiting.notes[DECISION_BUILDS]
                    .read(cx)
                    .focus
                    .clone();
                window.focus(&focus, cx);
            })
            .unwrap();
        draw_window(&mut h.visual);

        h.visual.simulate_keystrokes("escape");
        h.visual.run_until_parked();
        assert_eq!(*focused.borrow(), 1);

        h.finish();
    }

    #[gpui::test]
    fn opening_document_link_from_waiting_emits_open_link_beside(cx: &mut gpui::TestAppContext) {
        let mut h = WaitingHarness::open(cx, "dec-doc-link");
        let opened = Rc::new(RefCell::new(Vec::<Link>::new()));
        let opened_links = opened.clone();
        let pane_entity = h.window.root(&mut h.visual).unwrap();
        let _sub = h.visual.update(|_, cx| {
            cx.subscribe(&pane_entity, move |_, event: &ViewEvent, _| {
                if let ViewEvent::OpenLinkBeside(link) = event {
                    opened_links.borrow_mut().push(link.clone());
                }
            })
        });

        let doc: Value =
            serde_json::from_str(DOCUMENT_SUMMARY_FIXTURE).expect("parse document-summary fixture");
        let doc_id = doc["document_id"].as_str().unwrap().to_owned();
        let cursor = h.core.request_cursor();
        let link = Link {
            title: doc["title"].as_str().unwrap().into(),
            target: Target::Document {
                document_id: doc_id.clone(),
            },
            state: Default::default(),
        };
        h.window
            .update(&mut h.visual, |pane, window, cx| {
                open_link(pane, &link, window, cx);
            })
            .unwrap();
        h.visual.run_until_parked();

        assert_eq!(opened.borrow().len(), 1);
        assert_eq!(
            opened.borrow()[0].target,
            Target::Document {
                document_id: doc_id
            }
        );
        let requests = h.core.requests();
        assert!(
            !requests[cursor..]
                .iter()
                .any(|req| req.path.starts_with("/api/documents")),
            "quick Decisions emits OpenLinkBeside without reading documents: {:?}",
            &requests[cursor..]
        );

        h.finish();
    }
}
