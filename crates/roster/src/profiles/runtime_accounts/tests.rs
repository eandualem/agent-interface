use super::*;
use crate::profiles::secrets::tests::served;
use serde_json::json;

/// The machine in Agent Interface Core's own fixtures.
const CORES_MACHINE: &str = "0101010101010101010101010101010101010101010101010101010101010101";
/// The second machine in them, where there is one.
const CORES_OTHER_MACHINE: &str =
    "0202020202020202020202020202020202020202020202020202020202020202";

fn fixture(name: &str) -> Value {
    serde_json::from_str(match name {
        "desktop-accounts" => include_str!("fixtures/desktop-accounts.json"),
        "runtime-accounts" => include_str!("fixtures/runtime-accounts.json"),
        "agent-sign-ins" => include_str!("fixtures/agent-sign-ins.json"),
        "auth-migration" => include_str!("fixtures/auth-migration.json"),
        "runtime-account-requests" => include_str!("fixtures/runtime-account-requests.json"),
        "runtime-account-sign-ins" => include_str!("fixtures/runtime-account-sign-ins.json"),
        "runtime-account-renewals" => include_str!("fixtures/runtime-account-renewals.json"),
        "runtime-account-capabilities" => {
            include_str!("fixtures/runtime-account-capabilities.json")
        }
        "stream-account-changed" => include_str!("fixtures/stream-account-changed.json"),
        "runtime-account-attention" => include_str!("fixtures/runtime-account-attention.json"),
        "runtime-account-alerts" => include_str!("fixtures/runtime-account-alerts.json"),
        "stream-account-alert" => include_str!("fixtures/stream-account-alert.json"),
        "stream-account-strategy" => include_str!("fixtures/stream-account-strategy.json"),
        "runtime-account-alert-dismissal" => {
            include_str!("fixtures/runtime-account-alert-dismissal.json")
        }
        "runtime-account-strategies" => include_str!("fixtures/runtime-account-strategies.json"),
        "runtime-account-strategy-requests" => {
            include_str!("fixtures/runtime-account-strategy-requests.json")
        }
        "runtime-account-cli-strategy-requests" => {
            include_str!("fixtures/runtime-account-cli-strategy-requests.json")
        }
        "stream-account-cli-strategy" => include_str!("fixtures/stream-account-cli-strategy.json"),
        "compat-052-runtime-account-strategies" => {
            include_str!("fixtures/compat-052-runtime-account-strategies.json")
        }
        "compat-052-runtime-account-strategy-requests" => {
            include_str!("fixtures/compat-052-runtime-account-strategy-requests.json")
        }
        "compat-052-stream-account-strategy" => {
            include_str!("fixtures/compat-052-stream-account-strategy.json")
        }
        "quota-unknown" => include_str!("fixtures/quota-unknown.json"),
        "runtime-unsupported" => include_str!("fixtures/runtime-unsupported.json"),
        "sign-in-enter-on-site" => include_str!("fixtures/sign-in-enter-on-site.json"),
        "sign-in-paste-into-app" => include_str!("fixtures/sign-in-paste-into-app.json"),
        "sign-in-signed-in" => include_str!("fixtures/sign-in-signed-in.json"),
        "sign-in-states" => include_str!("fixtures/sign-in-states.json"),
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
    let (c, server) = served(vec![(200, fixture("desktop-accounts"))]);
    let snapshot = c.runtime_accounts("m1", Some("codex")).unwrap();
    assert_eq!(
        server.join().unwrap()[1].lines().next(),
        Some("GET /api/runtime-accounts?machine=m1&runtime=codex HTTP/1.1")
    );
    assert_eq!((snapshot.revision, snapshot.config_revision), (104, 42));
    assert_eq!(snapshot.machine_name.as_deref(), Some("laptop"));
    let pool = &snapshot.runtimes[0];
    assert!(pool.capabilities.managed);
    let personal = snapshot.account("a").unwrap();
    assert!(personal.is_default);
    assert_eq!(personal.quota.week_left(), Some(9.0));
    assert_eq!(personal.quota.session_left(), Some(66.0));
    assert_eq!(personal.usage_coverage, Coverage::Measured);
    assert_eq!(snapshot.account("b").unwrap().hint, None);

    // A pinned agent still running on another account moves at its restart.
    let editor = &snapshot.agents[1];
    assert_eq!(editor.pinned_account_id.as_deref(), Some("a"));
    assert_eq!(editor.effective_account_id.as_deref(), Some("b"));
    assert!(editor.pending_until_restart);
    assert_eq!(editor.binding, BindingKind::Managed);

    assert_eq!(snapshot.attention_count, 1);

    // Another machine's snapshot is never taken for this one's.
    let (c, server) = served(vec![(200, fixture("desktop-accounts"))]);
    assert_eq!(
        c.runtime_accounts("m2", None),
        Err(Failure::Connection(Error::Invalid))
    );
    server.join().unwrap();
    // Nor one of another schema; and a refusal keeps Core's reason.
    let mut newer = fixture("desktop-accounts");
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

/// Core's own snapshot, as its contract's second version has it.
#[test]
fn cores_snapshot_reads_every_cli_and_agent() {
    let (c, server) = served(vec![(200, fixture("runtime-accounts"))]);
    let snapshot = c.runtime_accounts(CORES_MACHINE, None).unwrap();
    server.join().unwrap();
    assert_eq!((snapshot.revision, snapshot.config_revision), (12, 7));
    let pools: Vec<_> = snapshot
        .runtimes
        .iter()
        .map(|pool| {
            (
                pool.runtime.as_str(),
                pool.capabilities.managed,
                pool.can_sign_in(true),
                pool.capabilities.reason.as_deref(),
                pool.items.len(),
            )
        })
        .collect();
    assert_eq!(
        pools,
        [
            ("antigravity", false, false, Some("not_installed"), 0),
            ("claude", true, true, None, 2),
            ("codex", true, true, None, 1),
            ("opencode", true, true, None, 0),
        ]
    );
    // An account is signed in to again where Core says it can be, and
    // where it can't Core says why.
    let renew: Vec<_> = snapshot
        .runtimes
        .iter()
        .map(|pool| {
            (
                snapshot.renewable(&pool.runtime, true),
                pool.capabilities.renew.reason.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        renew,
        [
            (false, Some("not_installed")),
            (true, None),
            (true, None),
            (true, None),
        ]
    );
    let origins: Vec<_> = snapshot
        .runtimes
        .iter()
        .flat_map(|pool| &pool.items)
        .map(|account| (account.label.as_str(), account.origin))
        .collect();
    assert_eq!(
        origins,
        [
            ("Work", Origin::Usage),
            ("Personal", Origin::Pane),
            ("Default", Origin::Migrated),
        ]
    );
    let work = &snapshot.runtimes[1].items[0];
    assert_eq!(work.quota.week_left(), Some(58.5));
    let groups = work.quota.groups.as_deref().unwrap();
    assert_eq!(
        (
            groups.len(),
            groups[1].label.as_deref(),
            groups[1].windows[0].left()
        ),
        (2, Some("Opus"), Some(36.5))
    );
    let personal = &snapshot.runtimes[1].items[1];
    assert_eq!(
        (
            personal.quota.state,
            personal.quota.week_left(),
            personal.usage_coverage
        ),
        (QuotaState::SignedOut, None, Coverage::Unavailable)
    );
    let limited = &snapshot.runtimes[2].items[0].quota;
    assert!(limited.state == QuotaState::Limited && limited.checking);
    // A pinned agent still running on another account moves at its restart.
    let guide = &snapshot.agents[0];
    assert_eq!(
        guide.pinned_account_id.as_deref(),
        Some(personal.id.as_str())
    );
    assert_eq!(
        guide.effective_account_id.as_deref(),
        Some(work.id.as_str())
    );
    assert!(guide.pending_until_restart);
    let builder = &snapshot.agents[1];
    assert_eq!(builder.binding, BindingKind::Stopped);
    // `mode` is the next start's; only a running session has a live one.
    assert_eq!(guide.live_mode.as_deref(), Some("sandboxed"));
    assert_eq!(
        (builder.mode.as_str(), builder.live_mode.as_deref()),
        ("unsandboxed", None)
    );
    assert!(!guide.mode_pending_until_restart && !builder.mode_pending_until_restart);
}

#[test]
fn what_is_not_known_stays_unknown() {
    let quota: Quota = read("quota-unknown");
    assert_eq!(quota.state, QuotaState::Unknown);
    assert_eq!((quota.week_left(), quota.session_left()), (None, None));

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
        let mut value = fixture("desktop-accounts");
        let capabilities = &mut value["runtimes"][0]["capabilities"];
        capabilities["sign_in"] = sign_in.into();
        if let Some(remote) = remote {
            capabilities["remote_sign_in"] = remote.into();
        }
        match renew {
            Some(renew) => capabilities["renew"] = json!({"supported": renew, "reason": null}),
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
    // `renew` in any shape but Core's object fails the read.
    for renew in [json!(true), json!([true, null]), json!(null)] {
        let pool = json!({"runtime": "codex", "capabilities": {"renew": renew}, "items": []});
        assert!(serde_json::from_value::<Pool>(pool).is_err());
    }
    // A pool without its accounts is not read as one with none.
    assert!(serde_json::from_value::<Pool>(json!({"runtime": "opencode"})).is_err());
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
        let mut value = fixture("desktop-accounts")["runtimes"][0].take();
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
fn only_a_core_that_says_so_has_no_account_or_no_way_to_start() {
    let pools = |name: &str| -> Vec<(String, bool, bool)> {
        let snapshot: Snapshot = read(name);
        let pools = snapshot.runtimes.iter();
        pools
            .map(|pool| {
                let runtime = pool.runtime.clone();
                (runtime, pool.without_account(), pool.cannot_start())
            })
            .collect()
    };
    let said = [
        ("antigravity", true, true),
        ("claude", false, false),
        ("codex", false, false),
        // Without a sandbox, and in its terminal, it can.
        ("opencode", true, false),
    ];
    assert_eq!(
        pools("runtime-accounts"),
        said.map(|(runtime, none, cannot)| (runtime.to_owned(), none, cannot))
    );
    // An earlier Core doesn't have the field.
    let mut earlier = fixture("desktop-accounts")["runtimes"][0].take();
    earlier["items"] = json!([]);
    earlier["capabilities"]["managed_modes"] = json!([]);
    let earlier: Pool = serde_json::from_value(earlier).unwrap();
    assert!(!earlier.without_account() && !earlier.cannot_start());
}

/// Core's own sign-ins: a new account's and a renewal's each go to their
/// route, and say what they did once signed in.
#[test]
fn cores_sign_ins_say_where_they_started_and_what_they_did() {
    let (added, renewals) = (
        fixture("runtime-account-sign-ins"),
        fixture("runtime-account-renewals"),
    );
    let asked = "019b1c2d3e4f7a5b8c6d7e8f90a1b2c3";
    let new = |runtime: &str, surface| Start::New {
        runtime: runtime.into(),
        surface,
    };
    let cases = [
        (
            &added["usage_added"],
            new("claude", Surface::Usage),
            Surface::Usage,
            Outcome::Added,
        ),
        (
            &added["terminal_added"],
            new("codex", Surface::Terminal),
            Surface::Terminal,
            Outcome::Added,
        ),
        // Usage's renewal names nothing but the account, in its route.
        (
            &renewals["renewed"],
            Start::Renew {
                runtime: "claude".into(),
                account_id: asked.into(),
            },
            Surface::Usage,
            Outcome::Renewed,
        ),
    ];
    let replies = cases
        .iter()
        .map(|(case, ..)| {
            (
                case["status"].as_u64().unwrap() as u16,
                case["reply"].clone(),
            )
        })
        .collect();
    let (c, server) = served(replies);
    for (case, start, surface, outcome) in &cases {
        let begun = c.start_account_sign_in(CORES_MACHINE, start).unwrap();
        assert_eq!(
            (begun.state, begun.surface, begun.outcome),
            (SignInState::Waiting, Some(*surface), None),
            "{start:?}"
        );
        let ended: SignIn = serde_json::from_value(case["ended"].clone()).unwrap();
        assert_eq!(
            (ended.state, ended.surface, ended.outcome),
            (SignInState::SignedIn, Some(*surface), Some(*outcome)),
            "{start:?}"
        );
        assert_eq!(ended.previous_account_id, None);
        assert_eq!(
            ended.account_id.as_deref() == Some(asked),
            *outcome == Outcome::Renewed
        );
    }
    // The connection reads its identity first.
    let requests = &server.join().unwrap()[1..];
    for (request, (case, ..)) in requests.iter().zip(&cases) {
        let (method, path) = (case["method"].as_str(), case["path"].as_str());
        let line = format!("{} {} HTTP/1.1\r\n", method.unwrap(), path.unwrap());
        assert!(request.starts_with(&line), "{request}");
        let body = request.split_once("\r\n\r\n").unwrap().1;
        assert_eq!(
            serde_json::from_str::<Value>(body).unwrap(),
            case["request"]
        );
    }
    // A renewal with another provider account's login names the account
    // it was started for, left as it was, and the new one that holds it.
    let other: SignIn =
        serde_json::from_value(renewals["different_identity"]["ended"].clone()).unwrap();
    assert_eq!(other.outcome, Some(Outcome::DifferentIdentity));
    assert_eq!(other.previous_account_id.as_deref(), Some(asked));
    assert!(other.account_id.is_some() && other.account_id.as_deref() != Some(asked));
    // This app never names an account it starts, so Core's labelled start
    // is only read: with no surface asked for, it is Usage's.
    let labelled: SignIn = serde_json::from_value(added["labelled"]["reply"].clone()).unwrap();
    assert_eq!(labelled.surface, Some(Surface::Usage));
    // An account with no recorded identity can't be signed in to again.
    let unrecorded: SignIn =
        serde_json::from_value(renewals["identity_unrecorded"].clone()).unwrap();
    assert_eq!(unrecorded.state, SignInState::Failed);
    assert_eq!(
        unrecorded.error.map(|error| error.code).as_deref(),
        Some("identity_unrecorded")
    );
    // A renewal Core couldn't verify fails without replacing the earlier login.
    let unverified: SignIn =
        serde_json::from_value(renewals["verification_failed"].clone()).unwrap();
    assert_eq!(unverified.state, SignInState::Failed);
    assert_eq!(
        unverified.error.map(|error| error.code).as_deref(),
        Some("verification_failed")
    );
}

#[test]
fn sign_ins_and_events_read() {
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

    let events: Vec<Changed> = fixture("runtime-account-requests")["changed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| serde_json::from_value(event["data"].clone()).unwrap())
        .collect();
    let events: Vec<_> = events
        .iter()
        .map(|event| (event.machine.as_str(), event.revision, event.kind.as_str()))
        .collect();
    assert_eq!(
        events,
        [(CORES_MACHINE, 13, "slot"), (CORES_MACHINE, 15, "binding")]
    );
}

/// Core's own account events: each parses with its pane/Usage metadata, and
/// unknown open-text values never break the read.
#[test]
fn cores_account_events_say_what_became_of_an_account() {
    let reg = Some("019a7b201f007a528b136c4d2e9f0a17");
    let prev = Some("019b1c2d3e4f7a5b8c6d7e8f90a1b2c3");
    let events: Vec<Changed> = fixture("stream-account-changed")
        .as_array()
        .unwrap()
        .iter()
        .map(|event| {
            assert_eq!(event["event"], "account.changed");
            serde_json::from_value(event["data"].clone()).unwrap()
        })
        .collect();
    assert_eq!(
        events.iter().map(|e| e.revision).collect::<Vec<_>>(),
        (13..=22).collect::<Vec<_>>()
    );
    assert!(
        events
            .iter()
            .all(|e| e.machine == CORES_MACHINE && e.account_id.is_some())
    );
    let at = |rev: u64| events.iter().find(|e| e.revision == rev).unwrap();
    assert_eq!(
        (
            at(15).origin,
            at(15).change,
            at(15).outcome,
            at(15).registration_id.as_deref(),
        ),
        (
            Some(Origin::Pane),
            Some(SlotChange::Renewed),
            Some(Outcome::Renewed),
            reg,
        )
    );
    // Pane vs Usage different_identity events differ by registration_id.
    assert_eq!(
        (
            at(17).origin,
            at(17).outcome,
            at(17).registration_id.as_deref(),
            at(17).previous_account_id.as_deref(),
        ),
        (
            Some(Origin::Pane),
            Some(Outcome::DifferentIdentity),
            reg,
            prev,
        )
    );
    assert_eq!(
        (
            at(18).origin,
            at(18).outcome,
            at(18).registration_id.as_deref(),
            at(18).previous_account_id.as_deref(),
        ),
        (
            Some(Origin::Usage),
            Some(Outcome::DifferentIdentity),
            None,
            prev,
        )
    );
    assert_eq!((at(21).kind.as_str(), at(21).origin), ("quota", None));
    assert_eq!(
        (at(22).kind.as_str(), at(22).registration_id.as_deref()),
        ("binding", reg)
    );
    let future: Changed = serde_json::from_value(json!({
        "machine": CORES_MACHINE,
        "runtime": "claude",
        "revision": 99,
        "kind": "future_kind",
        "origin": "future_origin",
        "change": "future_change",
        "outcome": "future_outcome"
    }))
    .unwrap();
    assert_eq!(
        (
            future.kind.as_str(),
            future.origin,
            future.change,
            future.outcome,
        ),
        (
            "future_kind",
            Some(Origin::Unknown),
            Some(SlotChange::Unknown),
            Some(Outcome::Unknown),
        )
    );
}

/// Core's own capabilities, by case: each says whether its accounts can
/// be signed in to again, and why not.
#[test]
fn cores_capabilities_say_why_an_account_cant_be_signed_in_to_again() {
    let pack = fixture("runtime-account-capabilities");
    let caps = |name: &str| -> Capabilities { serde_json::from_value(pack[name].clone()).unwrap() };
    let read = |name: &str| {
        let capabilities = caps(name);
        (capabilities.renew.supported, capabilities.renew.reason)
    };
    for name in [
        "confined_mac_claude",
        "no_account",
        "opencode_opted_in",
        "opencode_unverified",
    ] {
        assert_eq!(read(name), (true, None), "{name}");
    }
    for name in ["sandboxless_codex", "opencode_off"] {
        assert_eq!(
            read(name),
            (false, Some("confinement_unavailable".into())),
            "{name}"
        );
    }
    // Where its agents can't start sandboxed, Core says why, how OpenCode
    // stands there, and what else the owner should know.
    let sandboxless: Vec<_> = [
        "confined_mac_claude",
        "sandboxless_codex",
        "opencode_off",
        "opencode_opted_in",
        "opencode_unverified",
    ]
    .iter()
    .map(|name| {
        let caps = caps(name);
        (
            caps.confinement_reason,
            caps.opencode_unconfined
                .map(|unconfined| (unconfined.state, unconfined.warning)),
            caps.caveats.join(" "),
        )
    })
    .collect();
    let unavailable = || Some("confinement_unavailable".to_owned());
    let listener = || Some("loopback_listener".to_owned());
    assert_eq!(
        sandboxless,
        [
            (None, None, String::new()),
            (unavailable(), None, String::new()),
            (
                unavailable(),
                Some(("off".to_owned(), None)),
                "quota_provider_unsupported".to_owned()
            ),
            (
                unavailable(),
                Some(("opted_in".to_owned(), listener())),
                "quota_provider_unsupported".to_owned()
            ),
            (
                unavailable(),
                Some(("unverified".to_owned(), listener())),
                "quota_provider_unsupported listener_unverified".to_owned()
            ),
        ]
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
                surface: Surface::Usage,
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
    c.account_sign_in("m1", "s1", None).unwrap();
    // A renewal is read under the account it was started for.
    let renewal = c.account_sign_in("m1", "s1", Some("b")).unwrap();
    assert_eq!(renewal.account_id.as_deref(), Some("b"));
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
    c.remove_account("m1", "b", 42, id).unwrap();
    c.pin_account("m1", "r1", "codex", Some("b"), 42, id)
        .unwrap();
    c.pin_account("m1", "r1", "codex", None, 42, id).unwrap();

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
        // Only the owner's choices carry a request ID; a sign-in never does.
        let keyed = head
            .to_ascii_lowercase()
            .contains("x-agent-interface-request-id: rq-1");
        let path = case["path"].as_str().unwrap();
        let unkeyed = path.starts_with("/sign-ins") || path.contains("/renew");
        assert_eq!(keyed, !unkeyed, "{line}");
    }
}

/// Each change's route, body and reply as Core's own fixture has them.
#[test]
fn changes_carry_cores_bodies_and_read_its_replies() {
    let pack = fixture("runtime-account-requests");
    let sent = [
        "rename",
        "make_default",
        "pin",
        "follow_default",
        "remove",
        "refresh",
    ];
    let replies = sent
        .iter()
        .map(|name| {
            let status = pack[*name]["status"].as_u64().unwrap() as u16;
            (status, pack[*name]["reply"].clone())
        })
        .chain([
            (409, pack["stale_revision"].clone()),
            (409, pack["label_taken"].clone()),
        ])
        .collect();
    let (c, server) = served(replies);
    let (machine, account, agent) = (
        CORES_MACHINE,
        "019b1c2d3e4f7a5b8c6d7e8f90a1b2c3",
        "019a7b201f007a528b136c4d2e9f0a17",
    );
    // The account Core's fixture removes is one that is not the default.
    let removed = "019b1c2d3e4f7a5b8c6d7e8f90a1b2c4";
    let written = |revision, config_revision| {
        Ok(Written {
            revision,
            config_revision,
        })
    };
    assert_eq!(
        c.rename_account(machine, account, "Work", 7, "rq"),
        written(13, 8)
    );
    assert_eq!(
        c.make_default_account(machine, account, 8, "rq"),
        written(14, 9)
    );
    let pinned = pack["pin"]["request"]["pinned_account_id"].as_str();
    assert_eq!(
        c.pin_account(machine, agent, "claude", pinned, 9, "rq"),
        written(15, 10)
    );
    assert_eq!(
        c.pin_account(machine, agent, "claude", None, 10, "rq"),
        written(16, 11)
    );
    assert_eq!(c.remove_account(machine, removed, 11, "rq"), Ok(()));
    assert_eq!(c.refresh_accounts(machine), Ok(Refreshing { revision: 16 }));
    // A change drawn up against older choices says where they stand now.
    let Err(Failure::Refused(stale)) = c.rename_account(machine, account, "Work", 7, "rq") else {
        panic!("a stale revision is refused")
    };
    assert_eq!(
        (stale.reason.as_deref(), stale.current_revision),
        (Some("stale_revision"), Some(11))
    );
    assert_eq!((stale.status, stale.code.as_str()), (409, "conflict"));
    // A label another account of the tool has is refused in Core's words.
    let Err(Failure::Refused(taken)) = c.rename_account(machine, account, "Work", 7, "rq") else {
        panic!("a taken label is refused")
    };
    assert_eq!(taken.reason.as_deref(), Some("label_taken"));
    assert_eq!((taken.status, taken.code.as_str()), (409, "conflict"));
    assert_eq!(
        Some(taken.message.as_str()),
        pack["label_taken"]["detail"]["message"].as_str()
    );
    // The connection reads its identity first.
    let requests = &server.join().unwrap()[1..];
    for (request, name) in requests.iter().zip(sent) {
        let case = &pack[name];
        let (method, path) = (case["method"].as_str(), case["path"].as_str());
        let line = format!("{} {} HTTP/1.1\r\n", method.unwrap(), path.unwrap());
        assert!(request.starts_with(&line), "{name}: {request}");
        let body = request.split_once("\r\n\r\n").unwrap().1;
        // Removing an account sends no body: its revision is in the path.
        match case.get("request") {
            Some(expected) => {
                assert_eq!(
                    &serde_json::from_str::<Value>(body).unwrap(),
                    expected,
                    "{name}"
                )
            }
            None => assert_eq!(body, "", "{name}"),
        }
    }
}

/// Core's own account of what each CLI still needs, machine by machine:
/// one whose agents have no account Core keeps asks for one sign-in, and a
/// state this version doesn't know is not read as one it does.
#[test]
fn each_cli_says_whether_it_still_needs_one_sign_in() {
    let mut newer = fixture("auth-migration");
    newer["entries"][0]["state"] = "compat_keychain".into();
    let (c, server) = served(vec![(200, fixture("auth-migration")), (200, newer)]);
    let entries: Vec<_> = c
        .auth_migration()
        .unwrap()
        .into_iter()
        .map(|entry| {
            (
                entry.machine_id,
                entry.runtime,
                entry.state,
                entry.account_label,
                entry.user_action,
                entry.agents_keep_working,
            )
        })
        .collect();
    let entry = |machine: &str, runtime: &str, state, label: Option<&str>, action, keep| {
        (
            machine.to_owned(),
            runtime.to_owned(),
            state,
            label.map(str::to_owned),
            action,
            keep,
        )
    };
    use MigrationAction::{None as Nothing, SignInOnce};
    use MigrationState::{Migrated, NeedsSignIn, None as NoLogin, Pending};
    let (one, other) = (CORES_MACHINE, CORES_OTHER_MACHINE);
    assert_eq!(
        entries,
        [
            entry(one, "antigravity", NoLogin, None, Nothing, true),
            entry(one, "claude", Migrated, Some("Work"), Nothing, true),
            entry(one, "codex", Pending, Some("Default"), Nothing, true),
            entry(one, "opencode", NoLogin, None, Nothing, true),
            entry(other, "antigravity", NoLogin, None, Nothing, true),
            entry(other, "claude", NeedsSignIn, None, SignInOnce, false),
            entry(other, "codex", NoLogin, None, Nothing, true),
            entry(other, "opencode", NoLogin, None, Nothing, true),
        ]
    );
    assert_eq!(c.auth_migration(), Err(Failure::Connection(Error::Invalid)));
    let requests = server.join().unwrap();
    let asked =
        |request: &&String| request.starts_with("GET /api/profile/auth-migration HTTP/1.1\r\n");
    assert_eq!(requests.iter().filter(asked).count(), 2);
}

#[test]
fn an_agents_sign_in_reads_shared_login_outcomes_and_refusals() {
    let pack = fixture("agent-sign-ins");
    let reply = |name: &str| {
        let status = pack[name]["status"].as_u64().unwrap() as u16;
        (status, pack[name]["reply"].clone())
    };
    let (c, server) = served(vec![
        reply("account"),
        reply("shared"),
        (409, pack["pin_unavailable"].clone()),
        (409, pack["out_of_band_unsupported"].clone()),
    ]);
    let others = ["reviewer", "writer"];
    let account = c.agent_account("guide").unwrap();
    assert_eq!(account.machine, CORES_MACHINE);
    assert_eq!(account.runtime, "claude");
    assert_eq!(
        account.account_id.as_deref(),
        Some("019b1c2d3e4f7a5b8c6d7e8f90a1b2c3")
    );
    assert_eq!(account.other_agents, others);
    assert_eq!(account.running_agents, ["guide", "writer"]);

    let started = c.start_agent_sign_in("guide").unwrap();
    assert_eq!(
        started.sign_in.registration_id.as_deref(),
        Some(account.registration_id.as_str())
    );
    assert_eq!(started.other_agents, others);
    assert_eq!(started.sign_in.surface, Some(Surface::Pane));
    assert_eq!(started.sign_in.account_id, account.account_id);
    assert_eq!(started.sign_in.machine.as_deref(), Some(CORES_MACHINE));
    assert_eq!(started.sign_in.next_action, NextAction::PasteIntoApp);

    let submitted: SignIn = serde_json::from_value(pack["shared"]["submitted"].clone()).unwrap();
    assert_eq!(submitted.state, SignInState::CodeReceived);
    assert_eq!(
        submitted.registration_id.as_deref(),
        Some(account.registration_id.as_str())
    );
    let ended: SignIn = serde_json::from_value(pack["shared"]["ended"].clone()).unwrap();
    assert_eq!(
        (ended.state, ended.outcome),
        (SignInState::SignedIn, Some(Outcome::Renewed))
    );
    assert_eq!(
        ended.registration_id.as_deref(),
        Some(account.registration_id.as_str())
    );

    let Err(Failure::Refused(pin)) = c.agent_account("guide") else {
        panic!("a pin to an account elsewhere is refused")
    };
    assert_eq!(pin.reason.as_deref(), Some("pin_unavailable"));
    assert_eq!(
        Some(pin.message.as_str()),
        pack["pin_unavailable"]["detail"]["message"].as_str()
    );
    let Err(Failure::Refused(oob)) = c.start_agent_sign_in("guide") else {
        panic!("out_of_band_unsupported is refused")
    };
    assert_eq!(oob.reason.as_deref(), Some("out_of_band_unsupported"));

    // Different-identity pane sign-ins carry the session outcome (and unknown values read as Unknown).
    for (case, session, has_reason) in [
        (
            "different_identity_restarted",
            SignInSession::Restarted,
            false,
        ),
        ("different_identity_waiting", SignInSession::Waiting, false),
        ("different_identity_failed", SignInSession::Failed, true),
    ] {
        let ended: SignIn = serde_json::from_value(pack[case]["ended"].clone()).unwrap();
        assert_eq!(
            (
                ended.outcome,
                ended.previous_account_id.as_deref(),
                ended.registration_id.as_deref(),
                ended.session,
                ended.session_reason.is_some(),
            ),
            (
                Some(Outcome::DifferentIdentity),
                account.account_id.as_deref(),
                Some(account.registration_id.as_str()),
                Some(session),
                has_reason,
            ),
            "{case}"
        );
    }
    let mut future_session = pack["different_identity_waiting"]["ended"].clone();
    future_session["session"] = "deferred".into();
    assert_eq!(
        serde_json::from_value::<SignIn>(future_session)
            .unwrap()
            .session,
        Some(SignInSession::Unknown)
    );

    // The connection reads its identity first.
    let requests = &server.join().unwrap()[1..];
    for (request, name) in requests.iter().zip(["account", "shared"]) {
        let case = &pack[name];
        let (method, path) = (case["method"].as_str(), case["path"].as_str());
        let line = format!("{} {} HTTP/1.1\r\n", method.unwrap(), path.unwrap());
        assert!(request.starts_with(&line), "{name}: {request}");
    }
    let body = requests[1].split_once("\r\n\r\n").unwrap().1;
    assert_eq!(
        serde_json::from_str::<Value>(body).unwrap(),
        pack["shared"]["request"]
    );
    // A first sign-in has no account yet and nobody to share with.
    let first: AgentSignIn =
        serde_json::from_value(pack["first_account"]["reply"].clone()).unwrap();
    assert_eq!(first.sign_in.account_id, None);
    assert_eq!(
        first.sign_in.registration_id.as_deref(),
        Some("019a7b201f007a528b136c4d2e9f0a18")
    );
    assert!(first.other_agents.is_empty());
    let first_ended: SignIn =
        serde_json::from_value(pack["first_account"]["ended"].clone()).unwrap();
    assert_eq!(
        (
            first_ended.state,
            first_ended.outcome,
            first_ended.account_id.as_deref(),
            first_ended.registration_id.as_deref(),
        ),
        (
            SignInState::SignedIn,
            Some(Outcome::Added),
            Some("019b1c2d3e4f7a5b8c6d7e8f90a1b2c9"),
            Some("019a7b201f007a528b136c4d2e9f0a18"),
        )
    );
    // A name that could leave the agent's path is never sent.
    assert_eq!(
        c.agent_account("a/b"),
        Err(Failure::Connection(Error::Invalid))
    );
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
    // Only 204 confirms a removal or a cancel; another success is an
    // unknown outcome.
    let (c, _server) = served(vec![(202, json!({})), (200, json!({}))]);
    let unknown = Err(Failure::Connection(Error::Invalid));
    assert_eq!(c.remove_account("m1", "a", 42, "rq"), unknown);
    assert_eq!(c.cancel_account_sign_in("m1", "s1"), unknown);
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
fn restart_history_accepts_older_core_array_response() {
    let array = json!([
        {"id": 9, "status": "completed"},
        {"id": 7, "status": "completed"}
    ]);
    let (c, server) = served(vec![(200, array.clone()), (200, array)]);
    assert_eq!(
        c.agent_restart("coder", 7),
        Ok(Some(Restarted {
            status: RestartStatus::Completed,
            result: RestartResult::default(),
        }))
    );
    assert_eq!(c.agent_restart("coder", 99), Ok(None));
    let requests = server.join().unwrap();
    assert!(
        requests[1]
            .starts_with("GET /api/agents/coder/restarts?limit=10&cursor=start HTTP/1.1\r\n")
    );
    assert!(
        requests[2]
            .starts_with("GET /api/agents/coder/restarts?limit=10&cursor=start HTTP/1.1\r\n")
    );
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

/// Core's own count of the accounts that need the owner's eye: a machine
/// that is away is in the total, and not in what is known to be so now.
#[test]
fn what_needs_the_owners_eye_is_counted_by_machine() {
    let (c, server) = served(vec![(200, fixture("runtime-account-attention"))]);
    let attention = c.account_attention().unwrap();
    assert!(
        server.join().unwrap()[1].starts_with("GET /api/runtime-accounts/attention HTTP/1.1\r\n")
    );
    assert_eq!((attention.revision, attention.total), (21, 3));
    let machines: Vec<_> = attention
        .by_machine
        .iter()
        .map(|m| (m.machine_id.as_str(), m.attention_count, m.online))
        .collect();
    assert_eq!(
        machines,
        [(CORES_MACHINE, 2, true), (CORES_OTHER_MACHINE, 1, false)]
    );
    assert_eq!(attention.online(), 2);
}

/// Core's own alerts: each names its account, CLI and the agents on it; one
/// about a machine that is away is stale and can still be dismissed. A
/// dismissed or ended alert comes again under its ID, and a kind this
/// version doesn't know is not read as one it does.
#[test]
fn alerts_say_which_account_is_in_trouble_and_are_dismissed_by_id() {
    let dismissal = fixture("runtime-account-alert-dismissal");
    let mut later = fixture("runtime-account-alerts");
    later["alerts"][0]["kind"] = "throttled".into();
    let (c, server) = served(vec![
        (200, fixture("runtime-account-alerts")),
        (200, later),
        (200, dismissal["reply"].clone()),
    ]);
    let alerts = c.account_alerts().unwrap();
    assert_eq!(alerts.revision, 21);
    let read: Vec<_> = alerts
        .alerts
        .iter()
        .map(|alert| {
            assert!(alert.state == AlertState::Active && alert.dismissible);
            (
                alert.kind,
                alert.machine_id.as_str(),
                alert.runtime.as_str(),
                alert.account_label.as_deref(),
                alert.window_id.as_deref(),
                alert.dependents.len(),
                alert.stale,
            )
        })
        .collect();
    let (one, other) = (CORES_MACHINE, CORES_OTHER_MACHINE);
    assert_eq!(
        read,
        [
            (
                AlertKind::SignedOut,
                other,
                "claude",
                Some("Backup"),
                None,
                0,
                true
            ),
            (
                AlertKind::Low,
                one,
                "claude",
                Some("Work"),
                Some("week"),
                1,
                false
            ),
            (
                AlertKind::Exhausted,
                one,
                "codex",
                Some("Default"),
                Some("session"),
                1,
                false
            ),
            (
                AlertKind::CheckFailed,
                one,
                "claude",
                Some("Personal"),
                None,
                0,
                false
            ),
        ]
    );
    let low = &alerts.alerts[1];
    assert_eq!(
        (low.dependents[0].agent.as_str(), low.dependents[0].running),
        ("guide", true)
    );
    assert_eq!(
        c.account_alerts().unwrap().alerts[0].kind,
        AlertKind::Unknown
    );

    let dismissed = c.dismiss_alert(&low.id).unwrap();
    assert_eq!(
        (
            dismissed.id.as_str(),
            dismissed.state,
            dismissed.dismissible
        ),
        (low.id.as_str(), AlertState::Dismissed, false)
    );
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("GET /api/runtime-accounts/alerts HTTP/1.1\r\n"));
    let line = format!("POST {} HTTP/1.1\r\n", dismissal["path"].as_str().unwrap());
    assert!(requests[3].starts_with(&line), "{}", requests[3]);
    assert_eq!(requests[3].split_once("\r\n\r\n").unwrap().1, "");

    let frames: Vec<Alert> = fixture("stream-account-alert")
        .as_array()
        .unwrap()
        .iter()
        .map(|frame| {
            assert_eq!(frame["event"], "account.alert");
            serde_json::from_value(frame["data"].clone()).unwrap()
        })
        .collect();
    let frames: Vec<_> = frames
        .iter()
        .map(|alert| (&alert.id[30..], alert.state, alert.dismissible))
        .collect();
    assert_eq!(
        frames,
        [
            ("01", AlertState::Active, true),
            ("01", AlertState::Dismissed, false),
            ("02", AlertState::Active, true),
            ("02", AlertState::Cleared, false),
        ]
    );
}

/// Core's own strategy events: each is an agent's strategy whole with the
/// strategies' revision beside it, which a save and a clear move and a
/// move's progress does not.
#[test]
fn cores_strategy_events_are_read_as_the_answer_to_a_save_is() {
    let frames: Vec<Saved> = fixture("compat-052-stream-account-strategy")
        .as_array()
        .unwrap()
        .iter()
        .map(|frame| {
            assert_eq!(frame["event"], "account.strategy");
            Saved::read(frame["data"].to_string().as_bytes()).unwrap()
        })
        .collect();
    assert_eq!(frames[0].entry.strategy, Strategy::StopAndWait);
    let frames: Vec<_> = frames
        .iter()
        .map(|saved| {
            assert_eq!(saved.entry.machine_id, CORES_MACHINE);
            (
                saved.revision,
                saved.entry.agent.as_str(),
                saved.entry.target_unavailable,
                saved
                    .entry
                    .handoff
                    .as_ref()
                    .map(|handoff| (handoff.state, handoff.save_skipped)),
            )
        })
        .collect();
    let blocked = Some(SaveSkipped::ProviderBlocked);
    assert_eq!(
        frames,
        [
            (5, "guide", None, None),
            (6, "guide", None, None),
            (6, "builder", None, Some((HandoffState::Saving, None))),
            (6, "builder", None, Some((HandoffState::Starting, blocked))),
            (
                6,
                "builder",
                Some(Unavailable::CliChanged),
                Some((HandoffState::Done, blocked))
            ),
            (
                6,
                "reviewer",
                Some(Unavailable::Exhausted),
                Some((HandoffState::Failed, None))
            ),
        ]
    );
}

/// Core's own strategies: what each agent does when its account gives out,
/// where it moves and whether it can, and where else it could. A strategy
/// of a kind this version doesn't know is not read.
#[test]
fn each_agents_strategy_says_what_it_does_and_where_it_could_move() {
    let mut later = fixture("compat-052-runtime-account-strategies");
    later["strategies"][0]["strategy"]["kind"] = "ask_first".into();
    let (c, server) = served(vec![
        (200, fixture("compat-052-runtime-account-strategies")),
        (200, later),
    ]);
    let strategies = c.account_strategies().unwrap();
    assert_eq!(strategies.revision, 4);
    let personal = "019b1c2d3e4f7a5b8c6d7e8f90a1b2c4";
    let read: Vec<_> = strategies
        .strategies
        .iter()
        .map(|entry| {
            assert_eq!(entry.machine_id, CORES_MACHINE);
            (
                entry.agent.as_str(),
                entry.strategy.clone(),
                entry.trigger,
                entry.grace_seconds,
                entry.target_unavailable,
                entry.handoff.as_ref().map(|handoff| handoff.state),
            )
        })
        .collect();
    let trigger = |used_pct, exhausted, expired_login| Trigger {
        used_pct,
        exhausted,
        expired_login,
    };
    assert_eq!(
        read,
        [
            (
                "guide",
                Strategy::NotifyOnly,
                trigger(None, false, false),
                300,
                None,
                None
            ),
            (
                "builder",
                Strategy::SwitchCli {
                    runtime: "claude".into(),
                    model: "opus".into(),
                    target_account_id: personal.into(),
                },
                trigger(Some(90), true, false),
                600,
                None,
                Some(HandoffState::Saving),
            ),
            (
                "reviewer",
                Strategy::SwitchAccount {
                    target_account_id: "019b1c2d3e4f7a5b8c6d7e8f90a1b2c8".into(),
                },
                trigger(None, true, false),
                300,
                Some(Unavailable::SignedOut),
                Some(HandoffState::Failed),
            ),
            (
                "writer",
                Strategy::StopAndWait,
                trigger(Some(95), false, true),
                0,
                None,
                Some(HandoffState::Done),
            ),
        ]
    );
    let builder = &strategies.strategies[1];
    let target = builder.target.as_ref().unwrap();
    assert_eq!(
        (target.label.as_str(), target.model.as_deref()),
        ("Personal", Some("opus"))
    );
    let targets: Vec<_> = builder
        .valid_targets
        .iter()
        .map(|target| (target.label.as_str(), target.models.len()))
        .collect();
    assert_eq!(targets, [("Work", 2), ("Personal", 2)]);
    let failed = strategies.strategies[2].handoff.as_ref().unwrap();
    assert_eq!(failed.reason.as_deref(), Some("target_unavailable"));

    assert_eq!(
        c.account_strategies(),
        Err(Failure::Connection(Error::Invalid))
    );
    let requests = server.join().unwrap();
    assert!(requests[1].starts_with("GET /api/runtime-accounts/strategies HTTP/1.1\r\n"));
}

/// A strategy is set and put back with Core's own bodies, only the
/// conditions that are set sent; its refusals say where the strategy
/// stands, what was out of range, and where the agent can move.
#[test]
fn a_strategy_is_saved_as_the_contract_has_it_and_refusals_say_what_to_fix() {
    let pack = fixture("compat-052-runtime-account-strategy-requests");
    let sent = [
        "save",
        "save_defaults",
        "clear",
        "stale_revision",
        "grace_out_of_range",
        "used_pct_out_of_range",
        "target_not_valid",
    ];
    let replies = sent
        .iter()
        .map(|name| {
            let status = pack[*name]["status"].as_u64().unwrap() as u16;
            (status, pack[*name]["reply"].clone())
        })
        .collect();
    let (c, server) = served(replies);
    let choice = |strategy, trigger, grace_seconds| Choice {
        strategy,
        trigger,
        grace_seconds,
    };
    let stop = || Strategy::StopAndWait;
    let exhausted = Trigger {
        exhausted: true,
        ..Trigger::default()
    };

    let moved = Strategy::SwitchCli {
        runtime: "claude".into(),
        model: "opus".into(),
        target_account_id: "019b1c2d3e4f7a5b8c6d7e8f90a1b2c4".into(),
    };
    let at_ninety = Trigger {
        used_pct: Some(90),
        ..exhausted
    };
    let saved = c
        .save_strategy("builder", &choice(moved.clone(), at_ninety, Some(600)), 3)
        .unwrap();
    assert_eq!(
        (
            saved.revision,
            &saved.entry.strategy,
            saved.entry.grace_seconds
        ),
        (4, &moved, 600)
    );
    assert_eq!(saved.entry.machine_id, CORES_MACHINE);
    let saved = c
        .save_strategy("guide", &choice(stop(), Trigger::default(), None), 4)
        .unwrap();
    assert_eq!(
        (
            saved.revision,
            saved.entry.agent.as_str(),
            saved.entry.grace_seconds
        ),
        (5, "guide", 300)
    );
    let cleared = c.clear_strategy("builder", 5).unwrap();
    assert_eq!(
        (cleared.revision, cleared.entry.strategy),
        (6, Strategy::NotifyOnly)
    );

    let refused = |result: Result<Saved, Failure>| match result {
        Err(Failure::Refused(refused)) => refused,
        other => panic!("a refusal, not {other:?}"),
    };
    let stale = refused(c.save_strategy("builder", &choice(stop(), Trigger::default(), None), 3));
    assert_eq!(
        (
            stale.status,
            stale.reason.as_deref(),
            stale.current_revision
        ),
        (409, Some("stale_revision"), Some(6))
    );
    let Some(CurrentStrategy::Agent(current)) = &stale.current else {
        panic!("expected agent current strategy, got {:?}", stale.current);
    };
    assert_eq!(current.strategy, Strategy::NotifyOnly);
    let grace =
        refused(c.save_strategy("builder", &choice(stop(), Trigger::default(), Some(901)), 6));
    assert_eq!(
        (
            grace.reason.as_deref(),
            grace.field.as_deref(),
            grace.min,
            grace.max
        ),
        (
            Some("out_of_range"),
            Some("grace_seconds"),
            Some(0),
            Some(900)
        )
    );
    let nothing = Trigger {
        used_pct: Some(0),
        ..Trigger::default()
    };
    let used = refused(c.save_strategy("builder", &choice(stop(), nothing, None), 6));
    assert_eq!(
        (used.status, used.field.as_deref(), used.min, used.max),
        (422, Some("trigger.used_pct"), Some(1), Some(100))
    );
    let gone = Strategy::SwitchAccount {
        target_account_id: "019b1c2d3e4f7a5b8c6d7e8f90a1b2c8".into(),
    };
    let target = refused(c.save_strategy("builder", &choice(gone, exhausted, None), 6));
    assert_eq!(target.reason.as_deref(), Some("target_not_valid"));
    let labels: Vec<_> = target
        .valid_targets
        .iter()
        .map(|target| target.label.as_str())
        .collect();
    assert_eq!(labels, ["Work", "Personal"]);

    // The connection reads its identity first.
    let requests = &server.join().unwrap()[1..];
    for (request, name) in requests.iter().zip(sent) {
        let case = &pack[name];
        let (method, path) = (case["method"].as_str(), case["path"].as_str());
        let line = format!("{} {} HTTP/1.1\r\n", method.unwrap(), path.unwrap());
        assert!(request.starts_with(&line), "{name}: {request}");
        let body = request.split_once("\r\n\r\n").unwrap().1;
        // Putting a strategy back sends no body: its revision is in the path.
        match &case["request"] {
            Value::Null => assert_eq!(body, "", "{name}"),
            expected => {
                assert_eq!(
                    &serde_json::from_str::<Value>(body).unwrap(),
                    expected,
                    "{name}"
                )
            }
        }
    }
}

/// Strategies list with agent origins (`agent`, `cli`, `default`, unknown,
/// absent), `cli_strategies` (present vs empty vs absent from an older Core),
/// and top-level `migration_notices`.
#[test]
fn strategies_read_origins_cli_rows_notices_and_legacy_absence() {
    let base = fixture("runtime-account-strategies");
    let mut mutated = base.clone();
    mutated["strategies"][0]["origin"] = "agent".into();
    mutated["cli_strategies"] = json!([]);
    mutated["migration_notices"] = json!(["guide now uses notify only. Pending stop canceled."]);

    let mut legacy = base.clone();
    legacy["strategies"][0]["origin"] = "future_origin".into();
    legacy["strategies"][1]
        .as_object_mut()
        .unwrap()
        .remove("origin");
    legacy.as_object_mut().unwrap().remove("cli_strategies");
    legacy.as_object_mut().unwrap().remove("migration_notices");

    let (c, server) = served(vec![(200, base), (200, mutated), (200, legacy)]);
    let read = c.account_strategies().unwrap();
    assert_eq!(read.revision, 4);
    assert!(read.migration_notices.is_empty());
    let origins: Vec<_> = read
        .strategies
        .iter()
        .map(|entry| (entry.agent.as_str(), entry.origin))
        .collect();
    assert_eq!(
        origins,
        [
            ("guide", Some(StrategyOrigin::Default)),
            ("builder", Some(StrategyOrigin::Agent)),
            ("reviewer", Some(StrategyOrigin::Cli)),
        ]
    );
    let cli = read.cli_strategies.as_ref().unwrap();
    assert_eq!(
        cli.iter()
            .map(|entry| (
                entry.machine_id.as_str(),
                entry.source_runtime.as_str(),
                &entry.strategy,
                entry.target_unavailable,
            ))
            .collect::<Vec<_>>(),
        [
            (
                CORES_MACHINE,
                "claude",
                &Strategy::SwitchAccount {
                    target_account_id: "019b1c2d3e4f7a5b8c6d7e8f90a1b2c8".into(),
                },
                Some(Unavailable::SignedOut),
            ),
            (CORES_MACHINE, "codex", &Strategy::NotifyOnly, None),
        ]
    );

    let empty_cli = c.account_strategies().unwrap();
    assert_eq!(empty_cli.cli_strategies, Some(Vec::new()));
    assert_eq!(
        empty_cli.migration_notices,
        ["guide now uses notify only. Pending stop canceled."]
    );
    assert_eq!(empty_cli.strategies[0].origin, Some(StrategyOrigin::Agent));

    let older = c.account_strategies().unwrap();
    assert_eq!(older.cli_strategies, None);
    assert!(older.migration_notices.is_empty());
    assert_eq!(older.strategies[0].origin, Some(StrategyOrigin::Unknown));
    assert_eq!(older.strategies[1].origin, None);

    let _ = server.join().unwrap();
}

/// Agent origin/clear semantics and per-CLI strategy requests/refusals match
/// Core's wire fixtures, decode both `stale_revision` `current` shapes, and
/// treat 5xx/unreadable replies as unconfirmed connection errors.
#[test]
fn agent_and_cli_strategy_requests_and_refusals_match_fixtures() {
    let agent_pack = fixture("runtime-account-strategy-requests");
    let cli_pack = fixture("runtime-account-cli-strategy-requests");
    let agent_cases = [
        "save_defaults",
        "clear",
        "stale_revision",
        "runtime_unsupported",
    ];
    let cli_cases = [
        "save",
        "save_defaults",
        "clear",
        "stale_revision",
        "grace_out_of_range",
        "used_pct_out_of_range",
        "runtime_unsupported_opencode",
        "same_source_switch_cli",
    ];
    let mut replies: Vec<(u16, Value)> = agent_cases
        .iter()
        .map(|name| {
            (
                agent_pack[*name]["status"].as_u64().unwrap() as u16,
                agent_pack[*name]["reply"].clone(),
            )
        })
        .chain(cli_cases.iter().map(|name| {
            (
                cli_pack[*name]["status"].as_u64().unwrap() as u16,
                cli_pack[*name]["reply"].clone(),
            )
        }))
        .collect();
    replies.push((500, json!({})));
    replies.push((200, json!({"unexpected": true})));

    let (c, server) = served(replies);
    let choice = |strategy, trigger, grace_seconds| Choice {
        strategy,
        trigger,
        grace_seconds,
    };
    let notify = || Strategy::NotifyOnly;
    let moved = Strategy::SwitchCli {
        runtime: "claude".into(),
        model: "opus".into(),
        target_account_id: "019b1c2d3e4f7a5b8c6d7e8f90a1b2c4".into(),
    };
    let at_ninety = Trigger {
        used_pct: Some(90),
        exhausted: true,
        expired_login: false,
    };
    let zero_pct = Trigger {
        used_pct: Some(0),
        ..Trigger::default()
    };
    let refused_agent = |res: Result<Saved, Failure>| match res {
        Err(Failure::Refused(r)) => r,
        other => panic!("expected refusal, got {other:?}"),
    };
    let refused_cli = |res: Result<Saved<CliStrategy>, Failure>| match res {
        Err(Failure::Refused(r)) => r,
        other => panic!("expected refusal, got {other:?}"),
    };

    // Agent scope: PUT notify_only override, DELETE clear, stale current shape, 409 unsupported.
    let saved_notify = c
        .save_strategy("guide", &choice(notify(), Trigger::default(), None), 4)
        .unwrap();
    assert_eq!(
        (saved_notify.revision, saved_notify.entry.origin),
        (5, Some(StrategyOrigin::Agent))
    );
    let cleared = c.clear_strategy("builder", 5).unwrap();
    assert_eq!(
        (cleared.revision, cleared.entry.origin),
        (6, Some(StrategyOrigin::Default))
    );
    let stale =
        refused_agent(c.save_strategy("builder", &choice(notify(), Trigger::default(), None), 3));
    let Some(CurrentStrategy::Agent(agent_current)) = &stale.current else {
        panic!("expected agent current strategy, got {:?}", stale.current);
    };
    assert_eq!(
        (
            stale.status,
            stale.current_revision,
            agent_current.agent.as_str(),
            agent_current.origin,
        ),
        (409, Some(6), "builder", Some(StrategyOrigin::Default))
    );
    let unsupported =
        refused_agent(c.save_strategy("terminal", &choice(notify(), Trigger::default(), None), 6));
    assert_eq!(
        (unsupported.status, unsupported.reason.as_deref()),
        (409, Some("runtime_unsupported"))
    );

    // CLI scope: save, save_defaults, query-only clear, stale current shape, 409/422 refusals.
    let cli_saved = c
        .save_cli_strategy(
            CORES_MACHINE,
            "codex",
            &choice(moved.clone(), at_ninety, Some(600)),
            4,
        )
        .unwrap();
    assert_eq!(
        (
            cli_saved.revision,
            cli_saved.entry.source_runtime.as_str(),
            &cli_saved.entry.strategy,
        ),
        (5, "codex", &moved)
    );
    let cli_notify = c
        .save_cli_strategy(
            CORES_MACHINE,
            "claude",
            &choice(notify(), Trigger::default(), None),
            5,
        )
        .unwrap();
    assert_eq!(
        (cli_notify.revision, &cli_notify.entry.strategy),
        (6, &Strategy::NotifyOnly)
    );
    let cli_cleared = c.clear_cli_strategy(CORES_MACHINE, "codex", 6).unwrap();
    assert_eq!(
        (cli_cleared.revision, &cli_cleared.entry.strategy),
        (7, &Strategy::NotifyOnly)
    );
    let cli_stale = refused_cli(c.save_cli_strategy(
        CORES_MACHINE,
        "codex",
        &choice(notify(), Trigger::default(), None),
        4,
    ));
    let Some(CurrentStrategy::Cli(cli_current)) = &cli_stale.current else {
        panic!("expected CLI current strategy, got {:?}", cli_stale.current);
    };
    assert_eq!(
        (
            cli_stale.status,
            cli_stale.current_revision,
            cli_current.source_runtime.as_str(),
            &cli_current.strategy,
        ),
        (409, Some(7), "codex", &Strategy::NotifyOnly)
    );
    let cli_grace = refused_cli(c.save_cli_strategy(
        CORES_MACHINE,
        "codex",
        &choice(notify(), Trigger::default(), Some(901)),
        7,
    ));
    assert_eq!(
        (
            cli_grace.status,
            cli_grace.field.as_deref(),
            cli_grace.min,
            cli_grace.max
        ),
        (422, Some("grace_seconds"), Some(0), Some(900))
    );
    let cli_used = refused_cli(c.save_cli_strategy(
        CORES_MACHINE,
        "codex",
        &choice(notify(), zero_pct, None),
        7,
    ));
    assert_eq!(
        (
            cli_used.status,
            cli_used.field.as_deref(),
            cli_used.min,
            cli_used.max
        ),
        (422, Some("trigger.used_pct"), Some(1), Some(100))
    );
    let opencode = refused_cli(c.save_cli_strategy(
        CORES_MACHINE,
        "opencode",
        &choice(moved.clone(), Trigger::default(), None),
        7,
    ));
    assert_eq!(
        (opencode.status, opencode.reason.as_deref()),
        (409, Some("runtime_unsupported"))
    );
    let same_source = refused_cli(c.save_cli_strategy(
        CORES_MACHINE,
        "claude",
        &choice(moved, Trigger::default(), None),
        7,
    ));
    assert_eq!(
        (
            same_source.status,
            same_source.reason.as_deref(),
            same_source.valid_targets.len(),
        ),
        (422, Some("target_not_valid"), 2)
    );

    // Lost/unreadable answers surface as connection failures, never success.
    assert_eq!(
        c.clear_cli_strategy(CORES_MACHINE, "codex", 7),
        Err(Failure::Connection(Error::Refused(500)))
    );
    assert_eq!(
        c.clear_cli_strategy(CORES_MACHINE, "codex", 7),
        Err(Failure::Connection(Error::Invalid))
    );

    let requests = &server.join().unwrap()[1..];
    let check_cases = |slice: &[String], pack: &Value, names: &[&str]| {
        for (request, name) in slice.iter().zip(names) {
            let case = &pack[*name];
            let (method, path) = (case["method"].as_str(), case["path"].as_str());
            let line = format!("{} {} HTTP/1.1\r\n", method.unwrap(), path.unwrap());
            assert!(request.starts_with(&line), "{name}: {request}");
            let body = request.split_once("\r\n\r\n").unwrap().1;
            match &case["request"] {
                Value::Null => assert_eq!(body, "", "{name}"),
                expected => assert_eq!(
                    &serde_json::from_str::<Value>(body).unwrap(),
                    expected,
                    "{name}"
                ),
            }
        }
    };
    check_cases(&requests[..agent_cases.len()], &agent_pack, &agent_cases);
    check_cases(
        &requests[agent_cases.len()..agent_cases.len() + cli_cases.len()],
        &cli_pack,
        &cli_cases,
    );
}

/// Both strategy stream fixtures decode via `decode_account_frame`, the shared
/// stream path subscribes to `account.cli_strategy`, and malformed
/// `account.cli_strategy` frames degrade to a `None` resync.
#[test]
fn strategy_stream_frames_decode_agent_and_cli_events() {
    assert_eq!(
        ACCOUNTS_STREAM_PATH,
        "/api/stream?kinds=account.changed,account.alert,account.strategy,account.cli_strategy,resync"
    );
    let agent_origins: Vec<_> = fixture("stream-account-strategy")
        .as_array()
        .unwrap()
        .iter()
        .map(|frame| {
            let kind = frame["event"].as_str().unwrap().as_bytes();
            let data = frame["data"].to_string();
            match decode_account_frame(kind, data.as_bytes()) {
                Some(Some(AccountEvent::Strategy(saved))) => (
                    saved.revision,
                    saved.entry.agent,
                    saved.entry.origin,
                    saved.entry.handoff.as_ref().and_then(|h| h.save_skipped),
                ),
                other => panic!("expected agent strategy event, got {other:?}"),
            }
        })
        .collect();
    assert_eq!(
        agent_origins,
        [
            (5, "guide".into(), Some(StrategyOrigin::Agent), None),
            (6, "guide".into(), Some(StrategyOrigin::Default), None),
            (6, "builder".into(), Some(StrategyOrigin::Agent), None),
            (
                6,
                "builder".into(),
                Some(StrategyOrigin::Agent),
                Some(SaveSkipped::ProviderBlocked),
            ),
            (
                6,
                "builder".into(),
                Some(StrategyOrigin::Agent),
                Some(SaveSkipped::ProviderBlocked),
            ),
            (6, "reviewer".into(), Some(StrategyOrigin::Cli), None),
        ]
    );
    let cli_events: Vec<_> = fixture("stream-account-cli-strategy")
        .as_array()
        .unwrap()
        .iter()
        .map(|frame| {
            let kind = frame["event"].as_str().unwrap().as_bytes();
            let data = frame["data"].to_string();
            decode_account_frame(kind, data.as_bytes())
        })
        .collect();
    assert_eq!(
        cli_events,
        [
            Some(Some(AccountEvent::CliStrategy(CliStrategyChanged {
                machine_id: CORES_MACHINE.into(),
                source_runtime: "codex".into(),
                revision: 5,
            }))),
            Some(Some(AccountEvent::CliStrategy(CliStrategyChanged {
                machine_id: CORES_MACHINE.into(),
                source_runtime: "codex".into(),
                revision: 7,
            }))),
        ]
    );
    assert_eq!(
        decode_account_frame(b"account.cli_strategy", br#"{"bad":true}"#),
        Some(None)
    );
}
