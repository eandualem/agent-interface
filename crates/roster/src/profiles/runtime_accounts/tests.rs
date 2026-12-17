use super::*;
use crate::profiles::secrets::tests::served;
use serde_json::json;

fn fixture(name: &str) -> Value {
    serde_json::from_str(match name {
        "runtime-accounts" => include_str!("fixtures/runtime-accounts.json"),
        "quota-unknown" => include_str!("fixtures/quota-unknown.json"),
        "low-policy-on-limit" => include_str!("fixtures/low-policy-on-limit.json"),
        "runtime-unsupported" => include_str!("fixtures/runtime-unsupported.json"),
        "sign-in-enter-on-site" => include_str!("fixtures/sign-in-enter-on-site.json"),
        "sign-in-paste-into-app" => include_str!("fixtures/sign-in-paste-into-app.json"),
        "sign-in-signed-in" => include_str!("fixtures/sign-in-signed-in.json"),
        "sign-in-states" => include_str!("fixtures/sign-in-states.json"),
        "capture" => include_str!("fixtures/capture.json"),
        "transition-partial" => include_str!("fixtures/transition-partial.json"),
        "event-account-changed" => include_str!("fixtures/event-account-changed.json"),
        "agent-host-binding" => include_str!("fixtures/agent-host-binding.json"),
        "requests" => include_str!("fixtures/requests.json"),
        "errors" => include_str!("fixtures/errors.json"),
        _ => unreachable!("no fixture {name}"),
    })
    .unwrap()
}

fn read<T: serde::de::DeserializeOwned>(name: &str) -> T {
    serde_json::from_value(fixture(name)).unwrap()
}

#[test]
fn a_machine_snapshot_reads_who_uses_which_account_and_what_is_left() {
    let (c, server) = served(vec![(200, fixture("runtime-accounts"))]);
    let snapshot = c.runtime_accounts("m1", Some("codex")).unwrap();
    assert_eq!(
        server.join().unwrap()[1].lines().next(),
        Some("GET /api/runtime-accounts?machine=m1&runtime=codex HTTP/1.1")
    );
    assert_eq!((snapshot.revision, snapshot.config_revision), (104, 42));
    assert_eq!(snapshot.machine_name.as_deref(), Some("laptop"));
    let pool = &snapshot.runtimes[0];
    assert!(pool.capabilities.managed && !pool.capabilities.capture);
    let personal = snapshot.account("a").unwrap();
    assert!(personal.is_default);
    assert_eq!(personal.quota.week_left(), Some(9.0));
    assert_eq!(personal.quota.session_left(), Some(66.0));
    assert_eq!(personal.usage_coverage, Coverage::Measured);
    assert_eq!(personal.low_policy.trigger_mode, Some(Trigger::Threshold));
    assert_eq!(personal.low_policy.target_account_id.as_deref(), Some("b"));
    assert_eq!(snapshot.account("b").unwrap().hint, None);

    // A pinned agent still running on another account moves at its restart.
    let editor = &snapshot.agents[1];
    assert_eq!(editor.pinned_account_id.as_deref(), Some("a"));
    assert_eq!(editor.effective_account_id.as_deref(), Some("b"));
    assert!(editor.pending_until_restart);
    assert_eq!(editor.binding, BindingKind::Managed);

    let handoff = &snapshot.transitions[0];
    assert_eq!(
        (handoff.reason, handoff.state, handoff.agents[0].phase),
        (Reason::Low, TransitionState::Handoff, Phase::Saving)
    );
    assert_eq!(snapshot.attention_count, 1);

    // Another machine's snapshot is never taken for this one's.
    let (c, server) = served(vec![(200, fixture("runtime-accounts"))]);
    assert_eq!(
        c.runtime_accounts("m2", None),
        Err(Failure::Connection(Error::Invalid))
    );
    server.join().unwrap();
    // Nor one of another schema; and a refusal keeps Core's reason.
    let mut newer = fixture("runtime-accounts");
    newer["schema_version"] = 2.into();
    let offline = json!({"detail": {"code": "unavailable", "message": "Reconnect that machine."}});
    let (c, _server) = served(vec![(200, newer), (503, offline)]);
    assert_eq!(
        c.runtime_accounts("m1", None),
        Err(Failure::Connection(Error::Unsupported))
    );
    let Err(Failure::Refused(refused)) = c.runtime_accounts("m1", None) else {
        panic!("a refusal")
    };
    assert_eq!(refused.message, "Reconnect that machine.");
}

#[test]
fn what_is_not_known_stays_unknown() {
    let quota: Quota = read("quota-unknown");
    assert_eq!(quota.state, QuotaState::Unknown);
    assert_eq!((quota.week_left(), quota.session_left()), (None, None));

    let on_limit: LowPolicy = read("low-policy-on-limit");
    assert_eq!(on_limit.trigger_mode, Some(Trigger::OnLimit));
    assert_eq!(on_limit.threshold_pct, None);

    let unsupported: Pool = read("runtime-unsupported");
    assert_eq!(
        unsupported.capabilities,
        Capabilities {
            reason: Some("runtime_unsupported".into()),
            ..Capabilities::default()
        }
    );
    assert!(unsupported.items.is_empty());

    // Missing capabilities can't be used, and later values read as unknown.
    let pool: Pool = serde_json::from_value(json!({"runtime": "opencode", "items": []})).unwrap();
    assert_eq!(pool.capabilities, Capabilities::default());
    // An account is signed in to again only where Core says it can both
    // sign in (for local or remote) and renew.
    let renewable = |sign_in: bool, remote: Option<bool>, renew: Option<bool>, local: bool| {
        let mut value = fixture("runtime-accounts");
        let capabilities = &mut value["runtimes"][0]["capabilities"];
        capabilities["sign_in"] = sign_in.into();
        if let Some(remote) = remote {
            capabilities["remote_sign_in"] = remote.into();
        }
        match renew {
            Some(renew) => capabilities["renew"] = renew.into(),
            None => drop(capabilities.as_object_mut().unwrap().remove("renew")),
        }
        let snapshot: Snapshot = serde_json::from_value(value).unwrap();
        snapshot.renewable("codex", local)
    };
    assert!(renewable(true, None, Some(true), true));
    assert!(!renewable(true, None, Some(false), true) && !renewable(true, None, None, true));
    assert!(!renewable(false, None, Some(true), true));
    assert!(!renewable(true, None, Some(true), false));
    assert!(!renewable(true, Some(false), Some(true), false));
    assert!(renewable(true, Some(true), Some(true), false));
    assert!(!renewable(true, Some(true), Some(false), false));
    // A pool without its accounts is not read as one with none.
    assert!(serde_json::from_value::<Pool>(json!({"runtime": "opencode"})).is_err());
    let host: Binding = read("agent-host-binding");
    assert_eq!(
        (host.binding, host.effective_account_id),
        (BindingKind::Host, None)
    );
    let later: Binding = serde_json::from_value(json!({
        "agent": "a", "registration_id": "r", "runtime": "codex", "binding": "remote"
    }))
    .unwrap();
    assert_eq!(later.binding, BindingKind::Unknown);
    let quota: Quota =
        serde_json::from_value(json!({"state": "paused", "week_used_pct": 130})).unwrap();
    assert_eq!(
        (quota.state, quota.week_left()),
        (QuotaState::Unknown, Some(0.0))
    );
}

#[test]
fn remote_enrollment_follows_explicit_remote_sign_in_capability() {
    let pool = |runtime: &str, sign_in: bool, remote: Value| {
        let mut value = fixture("runtime-accounts")["runtimes"][0].take();
        value["runtime"] = runtime.into();
        value["capabilities"]["sign_in"] = sign_in.into();
        value["capabilities"]["remote_sign_in"] = remote;
        serde_json::from_value::<Pool>(value).unwrap()
    };
    for runtime in ["claude", "codex", "opencode", "antigravity", "future"] {
        assert!(pool(runtime, true, json!(true)).can_sign_in(false));
        assert!(!pool(runtime, false, json!(true)).can_sign_in(false));
        for flag in [json!(null), json!(false), json!("true"), json!(1)] {
            let local_only = pool(runtime, true, flag);
            assert!(local_only.can_sign_in(true));
            assert!(!local_only.can_sign_in(false));
        }
    }
}

#[test]
fn sign_ins_captures_moves_and_events_read() {
    let device: SignIn = read("sign-in-enter-on-site");
    assert_eq!(
        (
            device.state,
            device.next_action,
            device.user_code.as_deref()
        ),
        (
            SignInState::Waiting,
            NextAction::EnterOnSite,
            Some("EXAMPLE-ONLY")
        )
    );
    let paste: SignIn = read("sign-in-paste-into-app");
    assert_eq!(
        (paste.next_action, paste.code_format),
        (NextAction::PasteIntoApp, Some(CodeFormat::CodeWithState))
    );
    // A format this version doesn't know is no hint.
    let mut later = fixture("sign-in-paste-into-app");
    later["code_format"] = "magic_link".into();
    let later: SignIn = serde_json::from_value(later).unwrap();
    assert_eq!(later.code_format, Some(CodeFormat::Unknown));
    assert_eq!(device.code_format, None);
    let done: SignIn = read("sign-in-signed-in");
    assert!(done.state.ended() && done.account_id.as_deref() == Some("c"));
    let states: Vec<SignIn> = read("sign-in-states");
    let states: Vec<_> = states.iter().map(|s| (s.state, s.state.ended())).collect();
    assert_eq!(
        states,
        [
            (SignInState::Waiting, false),
            (SignInState::CodeReceived, false),
            (SignInState::SigningIn, false),
            (SignInState::SignedIn, true),
            (SignInState::Failed, true),
            (SignInState::Expired, true),
            (SignInState::Cancelled, true),
        ]
    );

    let capture: Capture = read("capture");
    assert_eq!(
        capture.hint.as_deref(),
        Some("w\u{2022}\u{2022}\u{2022}@example.org")
    );
    let partial: Transition = read("transition-partial");
    assert_eq!(partial.state, TransitionState::Partial);
    assert_eq!(partial.agents[1].reason.as_deref(), Some("handoff_missing"));
    let event: Changed = read("event-account-changed");
    assert_eq!(
        (
            event.kind.as_str(),
            event.restarted_count,
            event.target_account_id.as_deref()
        ),
        ("restarted", Some(1), Some("b"))
    );
}

#[test]
fn only_text_shaped_like_the_hinted_code_is_admitted() {
    use CodeFormat::*;
    let url = "http://localhost:51121/oauth-callback?state=s1&code=4/0Ab-x_y&scope=a%20b";
    let cases = [
        (Some(CodeWithState), " abc-123#state_9 \n", true),
        (Some(CodeWithState), "abc-123", false),
        (Some(CodeWithState), "#state", false),
        (Some(CodeWithState), "abc#", false),
        (Some(CodeWithState), "a#b#c", false),
        (Some(CodeWithState), "abc #state", false),
        (Some(CodeWithState), "abc#st\u{e9}te", false),
        (Some(CodeOrCallbackUrl), "4/0Ab-x_y", true),
        (Some(CodeOrCallbackUrl), url, true),
        (Some(CodeOrCallbackUrl), "Meeting notes for Monday", false),
        (Some(Unknown), "ABC-123", true),
        (None, "ABC-123", true),
        (None, "two words", false),
        (None, "  ", false),
    ];
    for (format, text, admitted) in cases {
        assert_eq!(
            CodeFormat::admits(format, text),
            admitted,
            "{format:?} {text:?}"
        );
    }
}

/// Each change is sent as Core's fixture pack has it.
#[test]
fn changes_are_sent_as_the_contract_has_them() {
    let cases: Vec<Value> = read("requests");
    let replies = cases
        .iter()
        .map(|case| {
            let status = case["status"].as_u64().unwrap() as u16;
            (status, case.get("response").cloned().unwrap_or(Value::Null))
        })
        .collect();
    let (c, server) = served(replies);
    let id = "rq-1";
    assert_eq!(
        c.start_account_sign_in(
            "m1",
            &Start::New {
                runtime: "codex".into(),
                label: "New".into()
            }
        )
        .unwrap()
        .next_action,
        NextAction::EnterOnSite
    );
    c.start_account_sign_in(
        "m1",
        &Start::Renew {
            runtime: "codex".into(),
            account_id: "b".into(),
        },
    )
    .unwrap();
    assert_eq!(
        c.account_sign_ins("m1").unwrap(),
        [Active {
            id: "s1".into(),
            runtime: "codex".into(),
            state: SignInState::Waiting
        }]
    );
    c.account_sign_in("m1", "s1").unwrap();
    assert_eq!(
        c.send_sign_in_code("m1", "s2", "EXAMPLE-ONLY")
            .unwrap()
            .state,
        SignInState::CodeReceived
    );
    c.cancel_account_sign_in("m1", "s1").unwrap();
    let written = Written {
        revision: 105,
        config_revision: 43,
    };
    assert_eq!(
        c.rename_account("m1", "b", "Work Max", 42, id).unwrap(),
        written
    );
    assert_eq!(c.make_default_account("m1", "b", 42, id).unwrap(), written);
    assert_eq!(c.check_account("m1", "b").unwrap().label, "Work Max");
    c.set_low_policy("m1", "a", true, Some("b"), 42, id)
        .unwrap();
    c.set_low_policy("m1", "a", false, Some("b"), 42, id)
        .unwrap();
    c.remove_account("m1", "b", 42, id).unwrap();
    c.pin_account("m1", "r1", "codex", Some("b"), 42, id)
        .unwrap();
    c.pin_account("m1", "r1", "codex", None, 42, id).unwrap();
    c.answer_transition("m1", "t1", "r1", true, 42, id).unwrap();
    c.answer_transition("m1", "t1", "r1", false, 42, id)
        .unwrap();
    assert_eq!(
        c.keep_capture("m1", "k1", "Personal Max", 42, id).unwrap(),
        (
            "c".to_owned(),
            Written {
                revision: 105,
                config_revision: 43
            }
        )
    );
    c.dismiss_capture("m1", "k1", 42, id).unwrap();

    // The connection reads its identity first.
    let requests = &server.join().unwrap()[1..];
    assert_eq!(requests.len(), cases.len());
    for (request, case) in requests.iter().zip(&cases) {
        let (head, body) = request.split_once("\r\n\r\n").unwrap();
        let path = case["path"].as_str().unwrap();
        let path = match path.split_once('?') {
            Some((path, query)) => format!("{path}?machine=m1&{query}"),
            None => format!("{path}?machine=m1"),
        };
        let line = format!(
            "{} /api/runtime-accounts{path} HTTP/1.1",
            case["method"].as_str().unwrap()
        );
        assert_eq!(head.lines().next(), Some(line.as_str()));
        let sent: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        assert_eq!(
            sent,
            case.get("body").cloned().unwrap_or(Value::Null),
            "{line}"
        );
        // Only the owner's choices carry a request ID; a sign-in or check
        // never does.
        let keyed = head
            .to_ascii_lowercase()
            .contains("x-agent-interface-request-id: rq-1");
        let unkeyed =
            case["path"].as_str().unwrap().starts_with("/sign-ins") || line.contains("/check?");
        assert_eq!(keyed, !unkeyed, "{line}");
    }
}

#[test]
fn refusals_keep_their_reason_and_who_still_uses_the_account() {
    let errors: Vec<Value> = read("errors");
    let replies = errors
        .iter()
        .map(|e| (e["status"].as_u64().unwrap() as u16, e["body"].clone()))
        .chain([(409, json!({"detail": {"code": "conflict"}}))])
        .collect();
    let (c, _server) = served(replies);
    for error in &errors {
        let Err(Failure::Refused(refusal)) = c.remove_account("m1", "a", 42, "rq") else {
            panic!("{error}")
        };
        assert_eq!(
            Some(refusal.reason.as_deref().unwrap()),
            error["body"]["detail"]["reason"].as_str()
        );
        if refusal.reason.as_deref() == Some("account_in_use") {
            assert_eq!(refusal.registration_ids, ["r2"]);
            assert_eq!(refusal.references, ["pin"]);
            assert_eq!(refusal.current_revision, Some(42));
        }
    }
    // Without a message, the status is all there is.
    assert_eq!(
        c.remove_account("m1", "a", 42, "rq"),
        Err(Failure::Connection(Error::Refused(409)))
    );
    // Unstructured 5xx and explicit outcome_unknown stay uncertain, while
    // structured Core 500/502 errors keep their message.
    let (c, _server) = served(vec![
        (502, json!({"detail": {"message": "Bad gateway."}})),
        (
            504,
            json!({"detail": {"code": "outcome_unknown", "message": "Timed out."}}),
        ),
        (
            500,
            json!({"detail": {"code": "internal", "message": "Account store unreadable."}}),
        ),
    ]);
    assert_eq!(
        c.remove_account("m1", "a", 42, "rq"),
        Err(Failure::Connection(Error::Refused(502)))
    );
    assert_eq!(
        c.remove_account("m1", "a", 42, "rq"),
        Err(Failure::Connection(Error::Refused(504)))
    );
    let Err(Failure::Refused(internal)) = c.remove_account("m1", "a", 42, "rq") else {
        panic!("structured 500 refusal")
    };
    assert_eq!(internal.message, "Account store unreadable.");
    // Only 204 confirms a removal, a cancel or a dismissal; another
    // success is an unknown outcome.
    let (c, _server) = served(vec![(202, json!({})), (200, json!({})), (202, json!({}))]);
    let unknown = Err(Failure::Connection(Error::Invalid));
    assert_eq!(c.remove_account("m1", "a", 42, "rq"), unknown);
    assert_eq!(c.cancel_account_sign_in("m1", "s1"), unknown);
    assert_eq!(c.dismiss_capture("m1", "c1", 42, "rq"), unknown);
    assert_eq!(
        c.check_account("m1", ""),
        Err(Failure::Connection(Error::Invalid))
    );
}

#[test]
fn restart_history_stops_at_older_ids_and_refuses_pages_without_progress() {
    let page = |id| json!({"items": [{"id": id, "status": "completed"}], "next_cursor":"older"});
    let (c, server) = served(vec![
        (200, page(6)),
        (200, page(9)),
        (200, page(9)),
        (200, json!({"items":[], "next_cursor":"older"})),
    ]);
    assert_eq!(c.agent_restart("coder", 7), Ok(None));
    for _ in 0..2 {
        assert_eq!(
            c.agent_restart("coder", 7),
            Err(Failure::Connection(Error::Invalid))
        );
    }
    server.join().unwrap();
}

#[test]
fn a_restart_onto_the_next_account_names_the_binding_and_is_followed_by_its_id() {
    let stale = json!({"detail": {
        "reason": "stale_selection",
        "message": "The agent now starts on another account."
    }});
    let recent = json!({"items": [{"id": 8, "status": "pending"}], "next_cursor": "older"});
    let earlier = json!({"items": [
        {"id": 7, "status": "failed", "result": {"reason": "Its machine went offline."}}
    ], "next_cursor": null});
    let (c, server) = served(vec![
        (200, json!({"id": 7})),
        (409, stale),
        (200, recent),
        (200, json!("x".repeat(RESPONSE_LIMIT))),
        (200, earlier),
    ]);
    let selection = Selection {
        registration_id: "r1".into(),
        runtime: "codex".into(),
        mode: "sandboxed".into(),
        next_account_id: "b".into(),
    };
    assert_eq!(c.restart_on_account("coder", &selection), Ok(7));
    // Core's words say what changed.
    let Err(Failure::Refused(refusal)) = c.restart_on_account("coder", &selection) else {
        panic!("a stale selection is refused")
    };
    assert_eq!(refusal.reason.as_deref(), Some("stale_selection"));
    assert_eq!(refusal.message, "The agent now starts on another account.");
    // A later restart asked for meanwhile does not hide this one.
    assert_eq!(
        c.agent_restart("coder", 7),
        Ok(Some(Restarted {
            status: RestartStatus::Failed,
            result: RestartResult {
                reason: Some("Its machine went offline.".into())
            }
        }))
    );
    let requests = server.join().unwrap();
    let (head, body) = requests[1].split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("POST /api/agents/coder/restart HTTP/1.1"));
    assert_eq!(
        serde_json::from_str::<Value>(body).unwrap(),
        json!({
            "expected_registration_id": "r1",
            "expected_runtime": "codex",
            "expected_mode": "sandboxed",
            "expected_next_account_id": "b",
            "resume": false,
            "start": true
        })
    );
    assert!(requests[3].starts_with("GET /api/agents/coder/restarts?limit=10&cursor=start "));
    assert!(requests[4].starts_with("GET /api/agents/coder/restarts?limit=10&cursor=older "));
    assert!(requests[5].starts_with("GET /api/agents/coder/restarts?limit=5&cursor=older "));
}
