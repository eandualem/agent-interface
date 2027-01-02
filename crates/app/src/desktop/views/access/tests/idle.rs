//! Count reads and notifications after the views have accepted their replies.
use super::*;
use crate::desktop::{
    agent_status::start_bound,
    views::{
        Data, Section, ViewPane, document_list,
        test_core::{BoundViewHarness, notifications, test_folders},
    },
};
use agent_interface_model::{View, ViewKind};

#[test]
fn idle_roster_shares_a_large_agents_reply_with_team_and_access() {
    let core = FakeCore::start("large-roster");
    let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
    let worker = &agents["items"][0];
    let items: Vec<_> = (0..512)
        .map(|i| {
            let mut agent = worker.clone();
            agent["name"] = json!(format!("worker-{i}"));
            agent["registration_id"] = json!(format!("{i:032x}"));
            agent
        })
        .collect();
    agents["items"] = Value::Array(items);
    let body = agents.to_string();
    assert!(body.len() > 1024 * 1024);
    core.route("GET", "/api/agents", FakeReply::raw(200, body));
    let (snapshot, views) = core.connection().roster_with_views().unwrap();
    assert_eq!(snapshot.states.len(), 512);
    assert_eq!(views.team.unwrap().members.len(), 512);
    assert_eq!(views.access.unwrap().agents.len(), 512);
}

#[gpui::test]
fn idle_roster_reopening_access_waits_for_the_list_after_a_role_change(
    cx: &mut gpui::TestAppContext,
) {
    reopen_after_a_role_change(cx, Reopened::Settled);
}

#[gpui::test]
fn idle_roster_closing_access_before_the_reply_still_outdates_the_list(
    cx: &mut gpui::TestAppContext,
) {
    reopen_after_a_role_change(cx, Reopened::Answered);
}

#[gpui::test]
fn idle_roster_access_opened_before_the_reply_places_nobody_from_the_old_list(
    cx: &mut gpui::TestAppContext,
) {
    reopen_after_a_role_change(cx, Reopened::Waiting);
}

/// How far the change was when Access was opened again.
#[derive(PartialEq)]
enum Reopened {
    Settled,
    /// Its answer came while Access was closed.
    Answered,
    Waiting,
}

fn reopen_after_a_role_change(cx: &mut gpui::TestAppContext, reopened: Reopened) {
    let mut h = AccessHarness::open(cx, "role-reopen", r#"{"items":[]}"#);
    h.select("reviewer");
    let held = h.hold_roster();
    let mut placed: Value = serde_json::from_str(ROLE_COORDINATOR_FIXTURE).unwrap();
    placed["name"] = json!("reviewer");
    placed["superior"] = Value::Null;
    h.core
        .enqueue("PUT", "/api/agents/reviewer/place", FakeReply::ok(placed));
    h.agents_json["items"][1]["role"] = json!("coordinator");
    let fresh = h
        .core
        .enqueue_held("GET", "/api/agents", FakeReply::ok(&h.agents_json));
    h.core
        .route("GET", "/api/agents", FakeReply::ok(&h.agents_json));
    let (reply, gate) = futures::channel::oneshot::channel();
    let mut reply = Some(reply);
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.change_gate = Some(gate);
            pane.send(
                "access-role".into(),
                Change::Place(pane.chosen("reviewer"), Role::Coordinator, None),
                cx,
            );
        })
        .unwrap();
    let role = |pane: &Pane| pane.model.as_ref()?.agent("reviewer")?.role;
    // The role a placement would send along: only a fresh list offers one.
    let offered = |pane: &Pane| role(pane).filter(|_| pane.model.as_ref().unwrap().overview_fresh);
    // Closing Access drops its pane. The window keeps the same roster worker.
    let live = h
        .window
        .read_with(&h.visual, |pane, _| pane.agents.clone())
        .unwrap();
    if reopened != Reopened::Settled {
        h.visual.run_until_parked();
        h.visible.set(false);
        close_window(&mut h.visual, h.window);
        if reopened == Reopened::Answered {
            reply.take().unwrap().send(()).unwrap();
            h.visual.run_until_parked();
        }
    } else {
        reply.take().unwrap().send(()).unwrap();
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            pane.sending.is_none() && role(pane) == Some(Role::Coordinator)
        });
        h.visible.set(false);
        close_window(&mut h.visual, h.window);
    }
    let (window, mut visual) = open_window(cx, |window, cx| {
        Pane::new(
            h.core.connection(),
            Rc::new(Cell::new(true)),
            live,
            window,
            cx,
        )
    });
    visual.run_until_parked();
    if let Some(reply) = reply {
        let old = window.read_with(&visual, |pane, _| offered(pane)).unwrap();
        assert!(old.is_some_and(|role| role != Role::Coordinator));
        reply.send(()).unwrap();
        visual.run_until_parked();
    }
    let (early, before) = window
        .read_with(&visual, |pane, _| {
            (offered(pane), pane.agents.observed_seq())
        })
        .unwrap();
    held.release();
    wait_until(&mut visual, window, TEST_TIMEOUT, |pane, _| {
        pane.agents.observed_seq() > before
    });
    let late = window.read_with(&visual, |pane, _| offered(pane)).unwrap();
    fresh.release();
    wait_until(&mut visual, window, TEST_TIMEOUT, |pane, _| {
        offered(pane) == Some(Role::Coordinator)
    });
    close_window(&mut visual, window);
    assert_eq!(
        (early, late),
        (None, None),
        "both lists predate the confirmed placement"
    );
}

/// Another window's later placement can be listed before the answer to this one.
#[gpui::test]
fn idle_roster_a_late_answer_does_not_undo_a_newer_placement(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open(cx, "role-overtaken", r#"{"items":[]}"#);
    h.select("reviewer");
    let mut placed: Value = serde_json::from_str(ROLE_COORDINATOR_FIXTURE).unwrap();
    placed["name"] = json!("reviewer");
    placed["superior"] = Value::Null;
    h.core
        .enqueue("PUT", "/api/agents/reviewer/place", FakeReply::ok(placed));
    let (reply, gate) = futures::channel::oneshot::channel();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.change_gate = Some(gate);
            pane.send(
                "access-role".into(),
                Change::Place(pane.chosen("reviewer"), Role::Coordinator, None),
                cx,
            );
        })
        .unwrap();
    let superior = |pane: &Pane| {
        let model = pane.model.as_ref().unwrap();
        (
            model.agent("reviewer").unwrap().superior.clone(),
            model.overview_fresh,
        )
    };
    h.agents_json["items"][1]["superior"] = json!("worker");
    h.core
        .route("GET", "/api/agents", FakeReply::ok(&h.agents_json));
    h.window
        .read_with(&h.visual, |pane, _| pane.agents.read_now())
        .unwrap();
    let newer = (Some("worker".to_owned()), true);
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        superior(pane) == newer
    });
    let held = h.hold_roster();
    reply.send(()).unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.sending.is_none()
    });
    let late = h
        .window
        .read_with(&h.visual, |pane, _| superior(pane))
        .unwrap();
    held.release();
    assert_eq!(late, (Some("worker".to_owned()), false));
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        superior(pane) == newer
    });
    h.finish();
}

#[gpui::test]
fn idle_roster_three_windows_share_one_agents_read(cx: &mut gpui::TestAppContext) {
    let core = FakeCore::start("shared-roster");
    let mut agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
    core.route("GET", "/api/agents", FakeReply::ok(&agents));
    core.route(
        "GET",
        "/api/agents/worker/access",
        FakeReply::ok(agent_access_from_fixture(&agents, "worker")),
    );
    core.route("GET", "/api/browsers", FakeReply::ok(json!({"items": []})));
    let doc: Value = serde_json::from_str(include_str!(
        "../../../../../../roster/src/views/fixtures/document-summary.json"
    ))
    .unwrap();
    core.route(
        "GET",
        "/api/documents?limit=100",
        FakeReply::ok(json!({"items": [doc], "has_more": false})),
    );

    let mut open = |kind| {
        open_window(cx, |window, cx| {
            let connection = core.connection();
            let live = start_bound(connection.clone(), cx).unwrap();
            let mut pane =
                ViewPane::new_bound(View::of(kind), connection, live, test_folders(), window, cx);
            if kind == ViewKind::Reports {
                pane.open_section(Section::Documents, window, cx);
            }
            pane
        })
    };
    let (team, mut team_cx) = open(ViewKind::Team);
    wait_until(&mut team_cx, team, TEST_TIMEOUT, |pane, _| {
        pane.agents.freshly_registered("worker")
    });

    // Hold the next roster read while the three views load. Any further
    // requests during this interval come from independent readers.
    agents["items"][0]["superior"] = json!("reviewer");
    let held = core.enqueue_held("GET", "/api/agents", FakeReply::ok(&agents));
    team.read_with(&team_cx, |pane, _| pane.agents.read_now())
        .unwrap();
    held.wait_arrived();
    let since = core.request_cursor();
    let (docs, mut docs_cx) = open(ViewKind::Reports);
    let (access, mut access_cx) = open(ViewKind::Access);
    for (handle, visual) in [
        (team, &mut team_cx),
        (docs, &mut docs_cx),
        (access, &mut access_cx),
    ] {
        handle
            .update(visual, |pane, _, cx| {
                pane.set_visible(true, false, cx);
                pane.wake(cx);
            })
            .unwrap();
    }
    let reports_to = |pane: &ViewPane, lead: &str| {
        matches!(&pane.data, Some(Data::Team(team)) if team.members.iter().any(
            |member| member.name == "worker" && member.superior.as_deref() == Some(lead)))
    };
    wait_until(&mut team_cx, team, TEST_TIMEOUT, |pane, _| {
        reports_to(pane, "lead")
    });
    wait_until(&mut docs_cx, docs, TEST_TIMEOUT, |pane, _| {
        matches!(&document_list::list_for_test(pane).1.writers[..], [(writer, _)]
            if writer.name == "builder" && writer.id == doc["author_id"])
    });
    wait_until(&mut access_cx, access, TEST_TIMEOUT, |pane, cx| {
        pane.access_agent("worker", cx)
            .is_some_and(|record| !record.consequences.is_empty())
    });
    let extra = core.requests()[since..]
        .iter()
        .filter(|r| r.path == "/api/agents")
        .count();
    held.release();
    assert_eq!(extra, 0, "the views already had the verified roster");
    // This changes Team grouping without changing a sidebar field.
    wait_until(&mut team_cx, team, TEST_TIMEOUT, |pane, _| {
        reports_to(pane, "reviewer")
    });
    close_window(&mut access_cx, access);
    close_window(&mut docs_cx, docs);
    close_window(&mut team_cx, team);
}

#[gpui::test]
fn idle_roster_a_late_overview_keeps_the_newer_detail_at_the_same_revision(
    cx: &mut gpui::TestAppContext,
) {
    let mut h = AccessHarness::open(cx, "late-overview", r#"{"items":[]}"#);
    let held = h.hold_roster();
    // A list begun after the record would rightly have it read again.
    let next = h
        .core
        .enqueue_held("GET", "/api/agents", FakeReply::ok(&h.agents_json));

    let path = "/api/agents/worker/access";
    let since = h.core.request_cursor();
    h.worker_access["execution_access"]["grants"][0]["status"] = json!("unknown");
    h.core.route("GET", path, FakeReply::ok(&h.worker_access));
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            pane.read_record("worker".into(), cx)
        })
        .unwrap();
    let unknown = |pane: &Pane| {
        let worker = pane.model.as_ref().unwrap().agent("worker").unwrap();
        model::grants(worker)
            .iter()
            .any(|grant| grant.status == GrantStatus::Unknown)
    };
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        unknown(pane)
    });
    let listed = h
        .window
        .read_with(&h.visual, |pane, _| pane.listing_seq)
        .unwrap();
    held.release();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        pane.listing_seq > listed
    });
    h.settle();
    assert!(
        h.window
            .read_with(&h.visual, |pane, _| unknown(pane))
            .unwrap()
    );
    assert_eq!(
        h.core.requests()[since..]
            .iter()
            .filter(|r| r.path == path)
            .count(),
        1
    );
    next.release();
    h.finish();
}

#[gpui::test]
fn idle_roster_a_replaced_agent_shows_no_site_of_the_one_before(cx: &mut gpui::TestAppContext) {
    let mut detail: Value = serde_json::from_str(DEFAULT_HELD_FIXTURE).unwrap();
    let agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
    detail["browser"]["machine"] = agents["items"][0]["machine"]["id"].clone();
    detail["sites"] =
        json!([{"host":"mail.example.org","agents":["worker"],"allow_all_agents":false}]);
    detail["grants"] = json!([{"agent": "worker"}, {"agent": "reviewer"}]);
    let mut h = AccessHarness::open_listed_browser(
        cx,
        "replaced-site",
        &detail.to_string(),
        &detail["browser"],
    );
    let sites = |pane: &Pane| {
        let model = pane.model.as_ref().unwrap();
        let hosts = model::site_hosts(
            model,
            model.agent("worker").unwrap(),
            &model.browsers.items[0],
        );
        hosts.map(|hosts| hosts.into_iter().map(str::to_owned).collect::<Vec<_>>())
    };
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        sites(pane).is_some()
    });
    assert_eq!(
        h.window
            .read_with(&h.visual, |pane, _| sites(pane))
            .unwrap(),
        Some(vec!["mail.example.org".to_owned()])
    );

    let asked = crate::roster::next_read_seq();

    // The list names the replacement while no read of the browsers succeeds.
    for path in ["/api/browsers", DEFAULT_PATH] {
        h.core.route("GET", path, FakeReply::raw(500, "{}"));
    }
    let new = "abcdef1234567890abcdef1234567899";
    h.agents_json["items"][0]["registration_id"] = json!(new);
    h.core
        .route("GET", "/api/agents", FakeReply::ok(&h.agents_json));
    h.window
        .read_with(&h.visual, |pane, _| pane.agents.read_now())
        .unwrap();
    wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
        let worker = pane.model.as_ref().unwrap().agent("worker").unwrap();
        worker.registration_id.as_deref() == Some(new)
    });
    // The open card named it too, and is as one not read yet.
    let card = |pane: &Pane| pane.browsing.detail.is_some();
    h.window
        .update(&mut h.visual, |pane, _, cx| {
            assert_eq!((sites(pane), card(pane)), (None, false));
            // An order's answer from before the replacement brings none back.
            let late = serde_json::from_value(detail.clone()).unwrap();
            let change = BrowserChange::Check(DEFAULT_ID.into());
            pane.browsed(&change, asked, None, late, cx);
            assert_eq!((sites(pane), card(pane)), (None, false));
            // One sent since does say what the new agent has.
            let now = serde_json::from_value(detail).unwrap();
            pane.browsed(&change, crate::roster::next_read_seq(), None, now, cx);
            assert_eq!(sites(pane), Some(vec!["mail.example.org".to_owned()]));
            assert!(pane.browsing.detail_fresh);
        })
        .unwrap();
    h.finish();
}

#[gpui::test]
fn idle_roster_access_releases_its_stream_while_hidden(cx: &mut gpui::TestAppContext) {
    let mut h = BoundViewHarness::open(
        "access-hidden",
        View::of(ViewKind::Access),
        |core| {
            core.enable_peer_stream();
            core.route("GET", "/api/agents", FakeReply::raw(200, AGENTS_FIXTURE));
            core.route("GET", "/api/browsers", FakeReply::ok(json!({"items": []})));
        },
        cx,
    );
    let path = h
        .drive_until_request_prefix(0, "GET", "/api/stream?kinds=browser.changed")
        .path;
    let live = h.read(|pane, cx| {
        pane.access
            .as_ref()
            .unwrap()
            .read(cx)
            .stream
            .borrow()
            .as_ref()
            .unwrap()
            .live
            .clone()
    });
    h.update(|pane, _, cx| pane.set_visible(false, false, cx));
    assert!(!live.is_live());
    let since = h.core.request_cursor();
    h.update(|pane, _, cx| {
        pane.set_visible(true, false, cx);
        pane.wake(cx);
    });
    h.drive_until_request(since, "GET", &path);
    h.finish();
}

#[gpui::test]
fn idle_roster_ssh_notifies_only_when_the_refusal_changes(cx: &mut gpui::TestAppContext) {
    let ssh: Value = serde_json::from_str(include_str!(
        "../../../../../../roster/src/profiles/access/fixtures/agent-access-ssh.json"
    ))
    .unwrap();
    let mut h = AccessHarness::open(cx, "idle-ssh", r#"{"items":[]}"#);
    let read_detail = |h: &mut AccessHarness| {
        h.core.route(
            "GET",
            "/api/agents/worker/access",
            FakeReply::ok(&h.worker_access),
        );
        h.window
            .update(&mut h.visual, |pane, _, cx| {
                pane.read_record("worker".into(), cx)
            })
            .unwrap();
        h.settle();
    };
    let read_roster = |h: &mut AccessHarness| {
        let after = crate::roster::next_read_seq();
        h.window
            .read_with(&h.visual, |pane, _| pane.agents.read_now())
            .unwrap();
        wait_until(&mut h.visual, h.window, TEST_TIMEOUT, |pane, _| {
            pane.listing_seq > after
        });
        h.settle();
    };
    // Core reports the refusal on the agent's own record. The shared
    // roster omits it, even after a new refusal at the same revision.
    h.worker_access["ssh_last_refusal"] = ssh["ssh_last_refusal"].clone();
    h.open_fold(agents::Fold::Docker);
    read_detail(&mut h);
    // Only the pane's timer should ask again about the same refusal.
    let since = h.core.request_cursor();
    read_roster(&mut h);
    let details = |h: &AccessHarness| {
        h.core.requests()[since..]
            .iter()
            .filter(|request| request.path == "/api/agents/worker/access")
            .count()
    };
    assert_eq!(details(&h), 0);
    let held = h.hold_roster();
    h.visual.executor().advance_clock(super::super::EVERY);
    h.settle();
    assert_eq!(details(&h), 1);
    held.release();
    let changes = h
        .window
        .update(&mut h.visual, |_, _, cx| notifications(&cx.entity(), cx))
        .unwrap();
    for changed in [false, true] {
        if changed {
            h.worker_access["ssh_last_refusal"]["message"] = json!("Another sign-in refused");
        }
        read_detail(&mut h);
        assert_eq!(changes.replace(0), usize::from(changed));
    }
    read_roster(&mut h);
    h.window
        .read_with(&h.visual, |pane, _| {
            let shown = pane.agent_access("worker").unwrap();
            assert_eq!(
                shown.ssh_last_refusal.unwrap().message,
                "Another sign-in refused"
            );
        })
        .unwrap();
    assert_eq!(changes.get(), 0);
    h.finish();
}

#[gpui::test]
fn idle_roster_github_notifies_only_when_setup_changes(cx: &mut gpui::TestAppContext) {
    let mut h = AccessHarness::open_github(
        cx,
        "idle-github",
        FakeReply::raw(
            200,
            include_str!(
                "../../../../../../roster/src/profiles/github_setup/fixtures/github-bot-setup-connected.json"
            ),
        ),
    );
    let ready = |github: &github::GitHub| !github.reading && !github.tools.reading();
    h.wait_github(ready);
    let changes = h.github(|_, cx| notifications(&cx.entity(), cx));
    for changed in [false, true] {
        if changed {
            h.core
                .route("GET", "/api/github/bot-setup", FakeReply::raw(404, ""));
        }
        h.github(|github, cx| github.read(cx));
        h.wait_github(ready);
        assert_eq!(changes.replace(0), usize::from(changed));
    }
    h.finish();
}

#[gpui::test]
fn idle_roster_place_and_access_during_a_read_prompt_one_more(cx: &mut gpui::TestAppContext) {
    use crate::desktop::agent_status::AgentState;

    let agents: Value = serde_json::from_str(AGENTS_FIXTURE).unwrap();
    let mut h = BoundViewHarness::open(
        "roster-events",
        View::of(ViewKind::Team),
        |core| {
            core.enable_peer_stream();
            core.route("GET", "/api/agents", FakeReply::ok(&agents));
            for path in ["/api/swarms", "/api/runs"] {
                core.route("GET", path, FakeReply::ok(json!({"items": []})));
            }
            core.route(
                "GET",
                "/api/status/services",
                FakeReply::ok(json!({"machines": []})),
            );
        },
        cx,
    );
    let path = h
        .drive_until_request_prefix(0, "GET", "/api/stream?kinds=agent.state")
        .path;
    let kinds = path
        .split_once('=')
        .unwrap()
        .1
        .split(',')
        .collect::<Vec<_>>();
    assert!(
        kinds.contains(&"agent.place") && kinds.contains(&"agent.access"),
        "{path}"
    );
    h.wait_until(|pane, _| pane.agents.freshly_registered("worker") && pane.data.is_some());
    let held = h
        .core
        .enqueue_held("GET", "/api/agents", FakeReply::ok(&agents));
    h.read(|pane, _| pane.agents.read_now());
    held.wait_arrived();
    let since = h.core.request_cursor();
    let mut next = agents.clone();
    next["items"][0]["superior"] = json!("reviewer");
    h.core.route("GET", "/api/agents", FakeReply::ok(next));
    for kind in ["agent.place", "agent.access"] {
        h.core
            .push_event_on(&path, kind, &json!({"agent":"worker", "revision":2}));
    }
    // Seeing this state means both earlier frames reached the roster worker.
    h.core.push_event_on(
        &path,
        "agent.state",
        &json!({
            "agent":"worker", "registration_id": agents["items"][0]["registration_id"],
            "state":"busy", "current_issue":12
        }),
    );
    h.wait_until(|pane, _| pane.agents.get("worker").state == AgentState::Working);
    held.release();
    h.wait_until(|pane, _| {
        matches!(&pane.data, Some(Data::Team(team))
        if team.members[0].superior.as_deref() == Some("reviewer"))
    });
    assert_eq!(
        h.core.requests()[since..]
            .iter()
            .filter(|r| r.path == "/api/agents")
            .count(),
        1
    );
    h.finish();
}
