use super::*;
use crate::profiles::{
    Error,
    runtime_accounts::{AgentAccount, AgentSignIn, Pool, Start, Surface},
    secrets::tests::served,
};
use serde_json::{Value, json};

const MACHINE: &str = "0101010101010101010101010101010101010101010101010101010101010101";
const SIGN_IN: &str = "019c0a1b2c3d7e4f8a5b6c7d8e9f0a04";

/// Core's reply that asks for a plan.
fn asking() -> Value {
    serde_json::from_str(include_str!("../fixtures/sign-in-choose-plan.json")).unwrap()
}

/// The same sign-in once a plan was chosen.
fn chosen() -> Value {
    let mut reply = asking();
    reply["state"] = "signing_in".into();
    reply["next_action"] = "none".into();
    reply.as_object_mut().unwrap().remove("plans");
    reply
}

fn body(request: &str) -> &str {
    request.split_once("\r\n\r\n").unwrap().1
}

#[test]
fn a_sign_in_that_asks_for_a_plan_lists_them_in_cores_words() {
    let plan = |number, label: &str| Plan {
        number,
        label: label.into(),
    };
    let plans = [
        plan(1, "Business Plan (Project: proj-one, Location: global)"),
        plan(2, "Enterprise Plan (Project: proj-two, Location: us)"),
    ];
    let (c, server) = served(vec![(200, asking())]);
    let read = c.account_sign_in(MACHINE, SIGN_IN, None).unwrap();
    server.join().unwrap();
    assert_eq!(
        (read.state, read.next_action),
        (SignInState::Waiting, NextAction::ChoosePlan)
    );
    assert_eq!((read.url, read.code_format), (None, None));
    assert_eq!(read.plans, plans);

    // An agent's sign-in has them too.
    let mut agents = asking();
    agents["registration_id"] = "r1".into();
    agents["other_agents"] = json!(["writer"]);
    let agents: AgentSignIn = serde_json::from_value(agents).unwrap();
    assert_eq!(agents.sign_in.plans, plans);
    assert_eq!(agents.other_agents, ["writer"]);
}

#[test]
fn a_question_with_no_plans_to_choose_from_is_not_read() {
    let with = |plans: Value| {
        let mut reply = asking();
        reply["plans"] = plans;
        serde_json::from_value::<SignIn>(reply)
    };
    let many = |count: u32| -> Value {
        (1..=count)
            .map(|number| json!({"number": number, "label": "Plan"}))
            .collect()
    };
    // One plan is a question as well, and fifty are the most.
    assert_eq!(with(many(1)).unwrap().plans.len(), 1);
    assert_eq!(with(many(50)).unwrap().plans.len(), 50);
    for plans in [
        json!(null),
        json!([]),
        many(51),
        json!([{"number": 1, "label": "One"}, {"number": 1, "label": "Two"}]),
        json!([{"number": 1, "label": " "}]),
    ] {
        assert!(with(plans.clone()).is_err(), "{plans}");
    }
    let mut missing = asking();
    missing.as_object_mut().unwrap().remove("plans");
    let (c, server) = served(vec![(200, missing.clone())]);
    assert_eq!(
        c.account_sign_in(MACHINE, SIGN_IN, None),
        Err(Failure::Connection(Error::Invalid))
    );
    server.join().unwrap();

    // Any other reply has none, left out or null, and an action this version
    // does not know is still read as none.
    let after: SignIn = serde_json::from_value(chosen()).unwrap();
    assert_eq!(
        (after.state, after.plans.len()),
        (SignInState::SigningIn, 0)
    );
    let mut null = chosen();
    null["plans"] = json!(null);
    let agents: AgentSignIn = serde_json::from_value(null.clone()).unwrap();
    assert_eq!(agents.sign_in, after);
    assert_eq!(serde_json::from_value::<SignIn>(null).unwrap(), after);
    missing["next_action"] = "choose_region".into();
    let later: SignIn = serde_json::from_value(missing).unwrap();
    assert_eq!(later.next_action, NextAction::None);
}

#[test]
fn a_start_says_the_owner_can_choose_a_plan_only_when_asked_to() {
    let new = Start::New {
        runtime: "antigravity".into(),
        surface: Surface::Usage,
    };
    let renew = Start::Renew {
        runtime: "antigravity".into(),
        account_id: "a1".into(),
    };
    let (c, server) = served(vec![(201, chosen()); 6]);
    for choose_plan in [false, true] {
        c.start_account_sign_in(MACHINE, &new, choose_plan).unwrap();
        c.start_account_sign_in(MACHINE, &renew, choose_plan)
            .unwrap();
        c.start_agent_sign_in("guide", choose_plan).unwrap();
    }
    let requests = server.join().unwrap();
    // The connection reads its identity first.
    let bodies: Vec<_> = requests[1..].iter().map(|request| body(request)).collect();
    assert_eq!(
        bodies,
        [
            // Without plan choice, omit the field on all three routes.
            r#"{"runtime":"antigravity","surface":"usage"}"#,
            "{}",
            "{}",
            r#"{"runtime":"antigravity","surface":"usage","choose_plan":true}"#,
            r#"{"choose_plan":true}"#,
            r#"{"choose_plan":true}"#,
        ]
    );
}

#[test]
fn a_choice_names_its_number_and_a_refusal_says_whether_core_still_asks() {
    let refused = |code: &str| json!({"detail": {"code": code, "message": "Not taken."}});
    let mut not_expected = refused("conflict");
    not_expected["detail"]["reason"] = "plan_not_expected".into();
    let (c, server) = served(vec![
        (200, chosen()),
        (409, not_expected),
        (409, refused("conflict")),
        (422, refused("invalid_request")),
    ]);
    let choose = || c.choose_sign_in_plan(MACHINE, SIGN_IN, 2);
    assert_eq!(choose().unwrap().state, SignInState::SigningIn);
    // Told apart by the status, whether or not Core gives a reason.
    for (status, reason) in [(409, Some("plan_not_expected")), (409, None), (422, None)] {
        let Err(Failure::Refused(refusal)) = choose() else {
            panic!("a refusal")
        };
        assert_eq!(
            (refusal.status, refusal.reason.as_deref()),
            (status, reason)
        );
    }
    let requests = server.join().unwrap();
    let line =
        format!("POST /api/runtime-accounts/sign-ins/{SIGN_IN}/plan?machine={MACHINE} HTTP/1.1");
    assert_eq!(requests[1].lines().next(), Some(line.as_str()));
    assert_eq!(body(&requests[1]), r#"{"number":2}"#);
    // Private to its dialog, as the start is.
    assert!(
        !requests[1]
            .to_ascii_lowercase()
            .contains("x-agent-interface-request-id")
    );
}

#[test]
fn a_plan_can_be_chosen_only_where_core_says_so() {
    let pool = |runtime: &str, capabilities: Value| {
        let pool = json!({"runtime": runtime, "capabilities": capabilities, "items": []});
        serde_json::from_value::<Pool>(pool).unwrap()
    };
    let account = |plan_choice: Option<Value>| {
        let mut account = json!({
            "registration_id": "r1", "agent": "guide", "machine": MACHINE, "runtime": "antigravity",
        });
        if let Some(plan_choice) = plan_choice {
            account["plan_choice"] = plan_choice;
        }
        serde_json::from_value::<AgentAccount>(account).unwrap()
    };
    let yes = json!({"plan_choice": true});
    assert!(pool("antigravity", yes.clone()).can_choose_plan());
    assert!(!pool("claude", yes).can_choose_plan());
    assert!(!pool("antigravity", json!({})).can_choose_plan());
    assert!(account(Some(json!(true))).can_choose_plan());
    assert!(!account(None).can_choose_plan());
    // Only an explicit true counts, and nothing else fails the read.
    for flag in [json!(false), json!(null), json!("true"), json!(1)] {
        assert!(!pool("antigravity", json!({"plan_choice": flag})).can_choose_plan());
        assert!(!account(Some(flag)).can_choose_plan());
    }
}
