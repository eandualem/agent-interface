use super::*;
use crate::roster::content::tests::{Reply, provider};
use agent_interface_model::AgentSection;
use serde_json::{Value, json};

const REG: &str = "1234567890abcdef1234567890abcdef";
fn inspect(label: &str) -> Value {
    json!({"name":"worker","registration_id":REG,"runtime":"codex","model_source":"runtime_default","known":true,"repo":format!("sentinel-{label}")})
}
fn reader(connection: Connection) -> Reader {
    Reader {
        connection,
        name: "worker".into(),
        registration: REG.into(),
        target: None,
    }
}

#[test]
fn native_cards_retain_registration_and_delayed_profile_origin() {
    let inspect_path = format!("/api/agents/worker/inspect?expected_registration_id={REG}");
    let (arrived, waiting) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    let (_a, a, server_a) = provider(
        "a",
        vec![
            Reply {
                delay: Some((arrived, held)),
                ..Reply::ok(&inspect_path, inspect("a"))
            },
            Reply::ok(&inspect_path, inspect("a")),
            Reply {
                status: 409,
                ..Reply::ok(
                    &inspect_path,
                    json!({"detail":{"code":"registration_changed"}}),
                )
            },
        ],
    );
    let (_b, b, server_b) = provider("b", vec![Reply::ok(&inspect_path, inspect("b"))]);
    let worker = std::thread::spawn(move || {
        let mut reader = reader(a);
        let snapshot = reader.read(AgentSection::Overview, &|| true).unwrap();
        (reader, snapshot)
    });
    waiting.recv_timeout(Duration::from_secs(5)).unwrap();
    let snapshot_b = reader(b).read(AgentSection::Overview, &|| true).unwrap();
    release.send(()).unwrap();
    let (mut reader_a, snapshot_a) = worker.join().unwrap();
    assert_eq!(snapshot_a.repo, "sentinel-a");
    assert_eq!(snapshot_a.model_source.as_deref(), Some("runtime_default"));
    assert_eq!(snapshot_b.repo, "sentinel-b");
    assert_eq!(
        reader_a
            .read(AgentSection::Overview, &|| true)
            .unwrap()
            .repo,
        "sentinel-a"
    );
    assert!(matches!(
        reader_a.read(AgentSection::Overview, &|| true),
        Err(runtime_context::Error::RegistrationChanged)
    ));
    assert_eq!(reader_a.target.as_ref().unwrap().registration_id(), REG);
    server_a.join().unwrap();
    server_b.join().unwrap();
}

#[test]
fn an_open_card_follows_its_agent_to_another_cli() {
    let path = format!("/api/agents/worker/inspect?expected_registration_id={REG}");
    let mut moved = inspect("moved");
    moved["runtime"] = json!("claude");
    let (_a, a, server) = provider(
        "a",
        vec![
            Reply::ok(&path, inspect("a")),
            Reply::ok(&path, moved.clone()),
            Reply::ok(&path, moved.clone()),
            Reply::ok(&path, moved),
        ],
    );
    let mut reader = reader(a);
    let mut read = || reader.read(AgentSection::Overview, &|| true).unwrap().repo;
    assert_eq!(read(), "sentinel-a");
    assert_eq!(read(), "sentinel-moved");
    // Read once more, it is known on its new CLI.
    assert_eq!(read(), "sentinel-moved");
    server.join().unwrap();
}

#[test]
fn removal_refuses_a_registration_replaced_after_the_check() {
    let inspect_path = format!("/api/agents/worker/inspect?expected_registration_id={REG}");
    let stop_path = format!("/api/agents/worker/stop?expected_registration_id={REG}");
    let (_a, a, server) = provider(
        "a",
        vec![
            Reply::ok(&inspect_path, inspect("a")),
            Reply {
                status: 409,
                post: true,
                ..Reply::ok(
                    &stop_path,
                    json!({"detail":{"code":"registration_changed"}}),
                )
            },
        ],
    );
    assert_eq!(remove_checked(&a, "worker", REG), Err(REPLACED));
    server.join().unwrap();
}

// The Rust service's preview names store skills without a folder or an
// identity; each row opens the skill the catalog lists under its name.
// A stalled Skills read the card no longer wants, as when the person switches
// to Policies, stops waiting at once and is dropped, and the Policies read
// the switch queued then starts. Coming back to Skills does not make the
// stalled read wanted again.
// The skill catalog a Skills read lists stops waiting too once unwanted.

/// GPUI card-level view tests for [`super::BoundAgentCard`].
mod view_tests {
    use super::*;
    use crate::desktop::views::{
        Target as ViewTarget,
        test_core::{BoundViewHarness, FakeReply},
    };
    use serde_json::json;

    fn instructions_fixture() -> serde_json::Value {
        serde_json::from_str(include_str!(
            "../../../../../roster/src/views/fixtures/instructions.json"
        ))
        .expect("instructions fixture")
    }

    fn bound_agent_view() -> View {
        let mut view = View::agent("builder".into(), Some(AgentSection::Overview));
        view.registration_id = Some(REG.into());
        view
    }

    fn inspect_builder() -> serde_json::Value {
        json!({
            "name": "builder",
            "registration_id": REG,
            "runtime": "claude",
            "model_source": "runtime_default",
            "known": true,
            "repo": "/repo/builder"
        })
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn runtime_skills_on_agent_card_show_next_start_only_when_advertised(
        cx: &mut gpui::TestAppContext,
    ) {
        for modern in [true, false] {
            let mut view = bound_agent_view();
            view.section = Some(AgentSection::Skills);
            let mut harness = BoundViewHarness::open_skills(
                view,
                modern,
                |core, preview| {
                    core.route(
                        "GET",
                        &format!("/api/agents/builder/inspect?expected_registration_id={REG}"),
                        FakeReply::ok(inspect_builder()),
                    );
                    preview["runtime_skills"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"name":"new-source", "origin":"future", "suppressed":false}));
                },
                cx,
            );
            harness
                .visual
                .simulate_resize(gpui::size(px(900.), px(1600.)));
            harness.wait_until(|pane, cx| {
                pane.bound_agent
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .snapshot
                    .as_ref()
                    .is_some_and(|agent| matches!(agent.skills, Some(Ok(_))))
            });
            harness.draw();
            for selector in [
                "runtime-skill-cli-help-Suppressed",
                "runtime-skill-team-style-guide-Will load",
                "runtime-skill-diagram-helper-Not known",
                "runtime-skill-new-source-Not known",
            ] {
                assert_eq!(
                    harness.visual.debug_bounds(selector).is_some(),
                    modern,
                    "{selector}"
                );
            }
            assert_eq!(
                harness.visual.debug_bounds("legacy-plugin-note").is_some(),
                !modern
            );
            assert!(
                harness
                    .visual
                    .debug_bounds("skill-preview-notice")
                    .is_some()
            );
            assert!(harness.read(|pane, _| pane.open.is_none()));
            harness.finish();
        }
    }

    /// The registration of another agent that has the name by now.
    #[cfg(debug_assertions)]
    const ANOTHER: &str = "019a7b201f007a528b136c4d2e9f0a99";

    /// The roster's reply listing the card's agent in `state`.
    #[cfg(debug_assertions)]
    fn roster_builder(state: &str) -> FakeReply {
        roster_of(Some(REG), state)
    }

    /// The same of an agent of its name with that `registration`, if it is given.
    #[cfg(debug_assertions)]
    fn roster_of(registration: Option<&str>, state: &str) -> FakeReply {
        let list = json!([{
            "name": "builder",
            "registration_id": registration,
            "runtime": "claude",
            "dir": "/repo/builder",
            "tags": [],
            "online": state != "offline",
            "state": state
        }]);
        FakeReply::ok(json!({ "items": list, "agents": list }))
    }

    /// A card on a running agent, read and drawn.
    #[cfg(debug_assertions)]
    fn open_running_card(label: &str, cx: &mut gpui::TestAppContext) -> BoundViewHarness {
        open_card(label, inspect_builder(), "idle", cx)
    }

    /// The same where the card reads `agent` and the roster lists it in `state`.
    #[cfg(debug_assertions)]
    fn open_card(
        label: &str,
        agent: Value,
        state: &str,
        cx: &mut gpui::TestAppContext,
    ) -> BoundViewHarness {
        let mut harness = BoundViewHarness::open(
            label,
            bound_agent_view(),
            |core| {
                let inspect = format!("/api/agents/builder/inspect?expected_registration_id={REG}");
                core.route("GET", &inspect, FakeReply::ok(agent));
                core.route("GET", "/api/agents", roster_builder(state));
            },
            cx,
        );
        harness.wait_until(|pane, cx| {
            pane.agents.registered("builder") == Some(true)
                && pane
                    .bound_agent
                    .as_ref()
                    .is_some_and(|c| c.read(cx).snapshot.is_some())
        });
        harness.draw();
        harness
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_card_stays_without_an_error_while_the_home_moves(cx: &mut gpui::TestAppContext) {
        let mut harness = open_running_card("card-home-moves", cx);
        harness.core.set_away(true);
        let since = harness.core.request_cursor();
        let card = harness.read(|pane, _| pane.bound_agent.clone().unwrap());
        harness.update(|_, _, cx| card.update(cx, |card, cx| card.refresh(cx)));
        let inspect = format!("/api/agents/builder/inspect?expected_registration_id={REG}");
        harness.drive_until_request(since, "GET", &inspect);
        harness.wait_until(|_, cx| card.read(cx).reader.is_some());
        harness.read(|_, cx| {
            let card = card.read(cx);
            assert!(card.snapshot.is_some());
            assert_eq!(card.error, None);
        });
        harness.finish();
    }

    #[cfg(debug_assertions)]
    mod line;
    #[cfg(debug_assertions)]
    mod start;

    #[cfg(debug_assertions)]
    mod restart {
        use super::*;
        use crate::desktop::views::{
            TeamAgentAction,
            team_notices::tests::{listed, roster, take},
        };
        use std::time::Instant;

        const HISTORY: &str = "/api/agents/builder/restarts?limit=10&cursor=start";

        fn restarting_card(label: &str, cx: &mut gpui::TestAppContext) -> BoundViewHarness {
            let mut harness = open_running_card(label, cx);
            harness.read(|pane, _| pane.agents.stop_updates());
            let taken = FakeReply::json(202, json!({ "id": 12, "status": "pending" }));
            harness
                .core
                .enqueue("POST", "/api/agents/builder/restart", taken);
            harness.click("bound-agent-restart");
            harness.wait_until(|pane, cx| {
                !pane.bound_agent.as_ref().unwrap().read(cx).in_flight.any()
            });
            harness.draw();
            harness
        }

        fn read(harness: &mut BoundViewHarness, agent: Value) {
            harness.update(|pane, _, cx| take(pane, roster(Instant::now(), &[agent]), cx));
            harness.visual.run_until_parked();
            harness.draw();
        }

        fn questions(harness: &BoundViewHarness) -> usize {
            harness
                .core
                .requests()
                .iter()
                .filter(|req| req.path == HISTORY)
                .count()
        }

        #[gpui::test]
        fn a_card_shows_why_its_accepted_restart_failed(cx: &mut gpui::TestAppContext) {
            const WHY: &str = "Its machine runs an older version.";
            let mut harness = restarting_card("card-restart-failed", cx);
            let failed = json!({ "id": 12, "status": "failed", "result": { "reason": WHY } });
            let history = json!({ "items": [failed], "next_cursor": null });
            harness.core.route("GET", HISTORY, FakeReply::ok(history));

            let shown = |harness: &BoundViewHarness| {
                harness.read(|pane, cx| {
                    let card = pane.bound_agent.as_ref().unwrap().read(cx);
                    let drawn = card.selection.borrow();
                    assert!(drawn.painted_at(0).is_some());
                    drawn.texts().remove(0)
                })
            };
            let agent = listed("builder", REG, "idle");
            let mut pending = agent.clone();
            pending["restart"] = json!({ "id": 12, "phase": "stopping", "status": "pending" });
            read(&mut harness, pending);
            assert_eq!(shown(&harness), "Restarting builder…");
            assert_eq!(questions(&harness), 0);
            let offered = harness.visual.debug_bounds("bound-agent-restart").is_some();
            assert!(harness.visual.debug_bounds("bound-agent-stop").is_some());

            // A click from an earlier frame still reaches the same dispatch.
            let since = harness.core.requests().len();
            harness.update(|pane, _, cx| {
                let card = pane.bound_agent.as_ref().unwrap();
                card.update(cx, |card, cx| {
                    card.run_lifecycle(TeamAgentAction::Restart { resume: false }, cx);
                });
            });
            harness.visual.run_until_parked();
            assert_eq!(harness.posts(since), 0);

            // Its old session can still be running after the restart failed.
            read(&mut harness, agent);
            assert_eq!(
                (questions(&harness), shown(&harness), offered),
                (1, format!("builder: {WHY}"), false)
            );
            assert!(harness.visual.debug_bounds("bound-agent-restart").is_some());
            harness.finish();
        }

        #[gpui::test]
        fn closing_or_refreshing_the_card_ends_its_restart_notice(cx: &mut gpui::TestAppContext) {
            for button in ["bound-agent-notice-dismiss", "bound-agent-refresh"] {
                let mut harness = restarting_card(button, cx);
                harness.click(button);
                read(&mut harness, listed("builder", REG, "idle"));
                assert_eq!(questions(&harness), 0);
                let dismiss = harness.visual.debug_bounds("bound-agent-notice-dismiss");
                assert!(dismiss.is_none());
                assert!(harness.visual.debug_bounds("bound-agent-restart").is_some());
                harness.finish();
            }
        }
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn an_agent_gone_offline_ends_its_cards_stop_question(cx: &mut gpui::TestAppContext) {
        let mut harness = open_running_card("bound-agent-stop-offline", cx);
        harness.click("bound-agent-stop");
        // The roster hears of it; the card has not read the agent again.
        harness
            .core
            .route("GET", "/api/agents", roster_builder("offline"));
        harness.wait_until(|pane, _| pane.agents.get("builder").state == AgentState::Offline);
        harness.draw();
        assert!(
            harness
                .visual
                .debug_bounds("bound-agent-stop-confirm")
                .is_none(),
            "an agent gone offline must not still be asked about"
        );
        harness.finish();
    }

    /// The home lists an agent as stopped before its machine has said so, and
    /// while that machine is out of reach. The card's own read says the same
    /// throughout, so only the roster can draw what is known by now.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_card_offers_a_start_only_while_its_agent_is_known_to_have_stopped(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::desktop::{tests::FakeCore, views::ViewPane};

        fn list(core: &FakeCore, registration: &str, source: &str, machine: &str) {
            let agents = json!([{
                "name": "builder", "registration_id": registration, "runtime": "claude",
                "dir": "/repo/builder", "tags": [], "online": false,
                "state": "offline", "state_source": source,
                "machine": { "id": "other-machine", "name": "build-box" }
            }]);
            let agents = json!({ "items": agents, "agents": agents });
            core.route("GET", "/api/agents", FakeReply::ok(agents));
            let machines = json!({ "machines": [{
                "id": "other-machine", "name": "build-box", "home": false,
                "state": machine, "last_seen": "2026-12-01T10:00:00Z"
            }] });
            core.route("GET", "/api/status/services", FakeReply::ok(machines));
        }
        fn drawn(harness: &mut BoundViewHarness) -> [bool; 5] {
            [
                "bound-agent-resume",
                "bound-agent-start",
                "bound-agent-stop",
                "bound-agent-stop-confirm",
                "bound-agent-silence",
            ]
            .map(|selector| harness.visual.debug_bounds(selector).is_some())
        }
        const STOPPED: [bool; 5] = [true, true, false, false, false];
        const MAY_RUN: [bool; 5] = [false, false, true, false, true];
        const MAY_RUN_ASKED: [bool; 5] = [false, false, false, true, true];

        let inspect = format!("/api/agents/builder/inspect?expected_registration_id={REG}");
        let mut harness = BoundViewHarness::open(
            "bound-agent-silent",
            bound_agent_view(),
            |core| {
                let mut offline = inspect_builder();
                offline["state"] = json!("offline");
                offline["online"] = json!(false);
                core.route("GET", &inspect, FakeReply::ok(offline));
                list(core, REG, "default", "online");
            },
            cx,
        );
        let read = |pane: &ViewPane, cx: &gpui::App| {
            let card = pane.bound_agent.as_ref().unwrap().read(cx);
            card.snapshot.is_some() && card.reader.is_some()
        };
        harness.wait_until(|pane, cx| pane.agents.silence("builder").is_some() && read(pane, cx));
        harness.draw();
        assert_eq!(drawn(&mut harness), MAY_RUN, "its machine has not reported");

        // The next read of the card does not take the question back.
        harness.click("bound-agent-stop");
        harness.update(|pane, _, cx| {
            let card = pane.bound_agent.clone().unwrap();
            card.update(cx, |card, cx| card.refresh(cx));
        });
        harness.wait_until(read);
        harness.draw();
        assert_eq!(drawn(&mut harness), MAY_RUN_ASKED);

        // From here nothing but the roster has the card drawn.
        let reads = |harness: &BoundViewHarness| {
            let requests = harness.core.requests();
            requests.iter().filter(|req| req.path == inspect).count()
        };
        let before = reads(&harness);
        list(&harness.core, REG, "push", "online");
        harness.wait_until(|pane, _| pane.agents.stopped("builder"));
        assert_eq!(drawn(&mut harness), STOPPED, "its machine said so");
        list(&harness.core, REG, "push", "offline");
        harness.wait_until(|pane, _| pane.agents.silence("builder").is_some());
        assert_eq!(drawn(&mut harness), MAY_RUN, "its machine is out of reach");
        // Neither the reason nor a start is for the agent that had the name.
        list(&harness.core, ANOTHER, "push", "offline");
        harness.wait_until(|pane, _| {
            pane.agents.registration_id("builder").as_deref() == Some(ANOTHER)
        });
        assert_eq!(drawn(&mut harness), [false; 5], "another has the name");
        assert_eq!(reads(&harness), before);
        harness.finish();
    }

    /// Core starts and restarts whoever has the name, so nothing is offered once
    /// that is another. A roster that does not say whose it is changes nothing.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_card_offers_nothing_once_another_agent_has_its_agents_name(cx: &mut gpui::TestAppContext) {
        let mut harness = open_running_card("bound-agent-name-taken", cx);
        let mut drawn = |listed: FakeReply, registered: bool, registration: Option<&str>| {
            harness.core.route("GET", "/api/agents", listed);
            harness.wait_until(|pane, _| {
                pane.agents.registered("builder") == Some(registered)
                    && pane.agents.registration_id("builder").as_deref() == registration
            });
            ["bound-agent-restart", "bound-agent-stop"]
                .map(|selector| harness.visual.debug_bounds(selector).is_some())
        };
        let nobody = FakeReply::ok(json!({ "items": [], "agents": [] }));
        assert_eq!(drawn(nobody, false, None), [true; 2], "nobody is listed");
        let unnamed = roster_of(None, "idle");
        assert_eq!(drawn(unnamed, true, None), [true; 2], "no ID is given");
        let another = roster_of(Some(ANOTHER), "idle");
        assert_eq!(drawn(another, true, Some(ANOTHER)), [false; 2]);
        // It has the name again.
        let own = roster_builder("idle");
        assert_eq!(drawn(own, true, Some(REG)), [true; 2]);
        harness.finish();
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn stopping_from_the_card_takes_a_confirm(cx: &mut gpui::TestAppContext) {
        let stop_path = format!("/api/agents/builder/stop?expected_registration_id={REG}");
        let mut harness = open_running_card("bound-agent-stop", cx);
        let stopped = json!({"ok": true, "session": "builder"});
        harness
            .core
            .route("POST", &stop_path, FakeReply::ok(stopped));

        let since = harness.core.requests().len();
        harness.click("bound-agent-stop");
        assert_eq!(harness.posts(since), 0, "Stop alone only asks");

        // Another tab is chosen, then this one again.
        harness.update(|pane, _, cx| {
            let _ = pane.set_visible(false, true, cx);
            let _ = pane.set_visible(true, false, cx);
            pane.wake(cx);
        });
        harness.draw();
        assert!(
            harness
                .visual
                .debug_bounds("bound-agent-stop-confirm")
                .is_none(),
            "a card shown again must not still ask"
        );

        harness.click("bound-agent-stop");
        harness.click("bound-agent-stop-confirm");
        harness.drive_until_request(since, "POST", &stop_path);
        harness.wait_until(|pane, cx| {
            pane.bound_agent
                .as_ref()
                .is_some_and(|c| !c.read(cx).in_flight.any())
        });
        assert_eq!(harness.posts(since), 1);
        harness.finish();
    }

    /// "Stop agent" comes to stand where Stop was, under the second press of
    /// a double click.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn a_double_click_on_stop_only_asks(cx: &mut gpui::TestAppContext) {
        use crate::desktop::scenarios::press;

        let stop_path = format!("/api/agents/builder/stop?expected_registration_id={REG}");
        let mut harness = open_running_card("bound-agent-stop-twice", cx);
        let stopped = json!({"ok": true, "session": "builder"});
        harness
            .core
            .route("POST", &stop_path, FakeReply::ok(stopped));

        let since = harness.core.requests().len();
        let stop = harness.visual.debug_bounds("bound-agent-stop");
        let stop = stop.expect("Stop").center();
        for clicks in [1, 2] {
            press(&mut harness.visual, stop, clicks);
            harness.draw();
        }
        // One that was sent has its answer then.
        harness.wait_until(|pane, cx| {
            pane.bound_agent
                .as_ref()
                .is_some_and(|c| !c.read(cx).in_flight.any())
        });
        assert_eq!(harness.posts(since), 0, "the second press is no answer");
        harness.draw();
        let question = harness.visual.debug_bounds("bound-agent-stop-confirm");
        assert!(question.is_some_and(|question| question.contains(&stop)));
        harness.finish();
    }

    #[gpui::test]
    fn bound_agent_card_switches_section_to_policies_fetching_instructions(
        cx: &mut gpui::TestAppContext,
    ) {
        let inspect_path = format!("/api/agents/builder/inspect?expected_registration_id={REG}");
        let mut harness = BoundViewHarness::open(
            "bound-agent-sections",
            bound_agent_view(),
            move |core| {
                core.route("GET", &inspect_path, FakeReply::ok(inspect_builder()));
                core.route(
                    "GET",
                    "/api/agents/builder/instructions",
                    FakeReply::ok(instructions_fixture()),
                );
            },
            cx,
        );
        harness.wait_until(|pane, cx| {
            pane.bound_agent
                .as_ref()
                .is_some_and(|c| c.read(cx).snapshot.is_some())
        });
        harness.draw();

        assert!(
            !harness
                .core
                .requests()
                .iter()
                .any(|req| req.path == "/api/agents/builder/instructions"),
            "overview section must not fetch instructions before switching to Policies"
        );

        let since = harness.core.requests().len();
        harness.update(|pane, _, cx| {
            pane.bound_agent
                .clone()
                .unwrap()
                .update(cx, |c, cx| c.set_section(AgentSection::Policies, cx));
        });
        harness.drive_until_request(since, "GET", "/api/agents/builder/instructions");
        harness.wait_until(|pane, cx| {
            pane.bound_agent.as_ref().is_some_and(|c| {
                c.read(cx)
                    .snapshot
                    .as_ref()
                    .is_some_and(|a| a.brief.as_ref().is_some_and(Result::is_ok))
            })
        });
        harness.draw();

        assert_eq!(
            harness.read(|pane, cx| {
                pane.bound_agent
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .snapshot
                    .as_ref()
                    .unwrap()
                    .brief
                    .as_ref()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .sources
                    .len()
            }),
            4
        );
        harness.finish();
    }

    /// What its reader says of a skill and of a policy before their text.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn what_an_agent_is_given_is_copied_in_the_order_it_stands(cx: &mut gpui::TestAppContext) {
        let mut view = bound_agent_view();
        view.section = Some(AgentSection::Skills);
        let mut harness = BoundViewHarness::open_skills(
            view,
            true,
            |core, _| {
                core.route(
                    "GET",
                    &format!("/api/agents/builder/inspect?expected_registration_id={REG}"),
                    FakeReply::ok(inspect_builder()),
                );
                core.route(
                    "GET",
                    "/api/agents/builder/instructions",
                    FakeReply::ok(instructions_fixture()),
                );
            },
            cx,
        );
        let card = harness.read(|pane, _| pane.bound_agent.clone().unwrap());
        let folder = "/work/project/.agents/skills/release-notes";
        let copied = [
            (AgentSection::Skills, ViewTarget::Skill(folder.into())),
            (
                AgentSection::Policies,
                ViewTarget::Policy("review-practice".into()),
            ),
            (
                AgentSection::Policies,
                ViewTarget::Policy("{amendment:gemini-tools}".into()),
            ),
        ]
        .map(|(section, target)| {
            harness.update(|pane, _, cx| {
                pane.close(cx);
                card.update(cx, |card, cx| card.set_section(section, cx));
            });
            harness.wait_until(|_, cx| {
                card.read(cx).snapshot.as_ref().is_some_and(|agent| {
                    if section == AgentSection::Skills {
                        matches!(agent.skills, Some(Ok(_)))
                    } else {
                        matches!(agent.brief, Some(Ok(_)))
                    }
                })
            });
            harness.update(|_, _, cx| card.update(cx, |card, cx| card.open_row(target, cx)));
            harness.wait_until(|pane, _| pane.open.as_ref().is_some_and(|o| o.text.is_some()));
            harness.draw();
            harness.copy_all()
        });
        harness.finish();
        assert_eq!(
            copied,
            [
                format!(
                    "release-notes\n\nWrite the release notes.\n\nrepository\n\n{folder}\n\n\
                     This skill has no provider snapshot available."
                ),
                "review-practice\n\nrole main\n\ntag web\n\napplied at the next start\n\nabout 10 tokens\n\n\
                 Review every change before it merges."
                    .into(),
                "gemini-tools\n\nmodel gemini-example\n\nnot applied\n\n\
                 Not applied to this agent, so its text is not part of this brief."
                    .into(),
            ],
            "a skill, a policy, an amendment for another model"
        );
    }

    #[gpui::test]
    fn bound_agent_card_opens_policy_in_pane_reader(cx: &mut gpui::TestAppContext) {
        let inspect_path = format!("/api/agents/builder/inspect?expected_registration_id={REG}");
        let mut harness = BoundViewHarness::open(
            "bound-agent-open-reader",
            bound_agent_view(),
            move |core| {
                core.route("GET", &inspect_path, FakeReply::ok(inspect_builder()));
                core.route(
                    "GET",
                    "/api/agents/builder/instructions",
                    FakeReply::ok(instructions_fixture()),
                );
            },
            cx,
        );
        harness.wait_until(|pane, cx| {
            pane.bound_agent
                .as_ref()
                .is_some_and(|c| c.read(cx).snapshot.is_some())
        });
        harness.update(|pane, _, cx| {
            pane.bound_agent
                .clone()
                .unwrap()
                .update(cx, |c, cx| c.set_section(AgentSection::Policies, cx));
        });
        harness.wait_until(|pane, cx| {
            pane.bound_agent.as_ref().is_some_and(|c| {
                c.read(cx)
                    .snapshot
                    .as_ref()
                    .is_some_and(|a| a.brief.as_ref().is_some_and(Result::is_ok))
            })
        });

        let policy_path = harness.read(|pane, cx| {
            pane.bound_agent
                .as_ref()
                .unwrap()
                .read(cx)
                .snapshot
                .as_ref()
                .unwrap()
                .brief
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap()
                .sources[1]
                .path
                .to_string()
        });
        harness.update(|pane, _, cx| {
            pane.bound_agent
                .clone()
                .unwrap()
                .update(cx, |c, cx| c.open_row(ViewTarget::Policy(policy_path), cx));
        });
        harness.draw();

        assert!(harness.read(|pane, _| pane.open.is_some()));
        assert_eq!(
            harness.read(|pane, _| {
                pane.open
                    .as_ref()
                    .and_then(|o| o.text.as_ref())
                    .and_then(|r| r.as_ref().ok())
                    .map(|s| s.to_string())
            }),
            Some("Review every change before it merges.\n".into())
        );
        harness.finish();
    }
}
