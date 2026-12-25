//! A sign-in that asks, after the code, which of the account's plans to use.

use super::*;
use agent_interface_roster::profiles::runtime_accounts::{Account, NextAction};

const ANTIGRAVITY: &str = "antigravity";
const BUSINESS: &str = "Business Plan (Project: proj-one, Location: global)";
const ENTERPRISE: &str = "Enterprise Plan (Project: proj-two, Location: us)";
const PLAN: &str = "/sign-ins/s1/plan";

fn one() -> String {
    path("/sign-ins/s1")
}

/// Core's answer where the sign-in is in `state`.
fn reply(state: &str, next_action: &str) -> Value {
    let mut reply = sign_in("s1", state, next_action, None);
    reply["runtime"] = ANTIGRAVITY.into();
    reply
}

/// Core's question.
fn asking() -> Value {
    let mut reply = reply("waiting", "choose_plan");
    reply["plans"] = json!([
        {"number": 1, "label": BUSINESS},
        {"number": 2, "label": ENTERPRISE}
    ]);
    reply
}

/// The accounts of `machine`, which has one of Antigravity's; `plan_choice`
/// is what its Core says of choosing a plan, if anything.
fn snapshot(machine: &str, plan_choice: Option<bool>) -> Value {
    let mut capabilities = json!({
        "sign_in": true, "renew": {"supported": true, "reason": null}
    });
    if let Some(can) = plan_choice {
        capabilities["plan_choice"] = can.into();
    }
    json!({
        "schema_version": 1, "machine": machine, "revision": 1, "config_revision": 1,
        "runtimes": [{
            "runtime": ANTIGRAVITY, "default_account_id": "a", "capabilities": capabilities,
            "items": [{
                "id": "a", "runtime": ANTIGRAVITY, "label": "Personal", "is_default": true,
                "quota": {"state": "signed_out"}
            }]
        }]
    })
}

fn usage(
    plan_choice: Option<bool>,
    cx: &mut gpui::TestAppContext,
) -> (BoundViewHarness, Entity<super::super::super::Pane>) {
    let accounts = FakeReply::ok(snapshot(MACHINE, plan_choice));
    let mut harness = BoundViewHarness::open(
        "usage-sign-in",
        View::of(ViewKind::Usage),
        |core| core.route("GET", &path(""), accounts),
        cx,
    );
    harness.wait_until(|pane, cx| {
        pane.accounts
            .as_ref()
            .is_some_and(|accounts| accounts.read(cx).snapshot().is_some())
    });
    harness.draw();
    let accounts = harness.read(|pane, _| pane.accounts.clone().unwrap());
    (harness, accounts)
}

/// A sign-in in Usage up to the question, which Core asks once it has the code.
fn asked(
    cx: &mut gpui::TestAppContext,
) -> (
    BoundViewHarness,
    Entity<super::super::super::Pane>,
    Entity<super::super::Dialog>,
) {
    let (mut harness, accounts) = usage(Some(true), cx);
    let mut page = reply("waiting", "paste_into_app");
    page["url"] = "https://example.org/login".into();
    let core = &harness.core;
    core.route("POST", &path("/sign-ins"), FakeReply::ok(&page));
    core.route("GET", &one(), FakeReply::ok(&page));
    core.route("DELETE", &one(), FakeReply::raw(204, ""));
    let taken = FakeReply::ok(reply("code_received", "none"));
    core.route("POST", &path("/sign-ins/s1/code"), taken);
    add(&mut harness, &accounts, Some(ANTIGRAVITY));
    let login = dialog(&harness, &accounts);
    harness.update(|_, window, cx| {
        window.activate_window();
        login.update(cx, |dialog, cx| dialog.continue_in_browser(cx));
    });
    harness.wait_until(|_, cx| login.read(cx).wants_code());
    harness.core.route("GET", &one(), FakeReply::ok(asking()));
    harness.update(|_, _, cx| {
        login.update(cx, |dialog, cx| dialog.send_code("example".into(), cx));
    });
    harness.visual.run_until_parked();
    beat(&mut harness);
    harness.wait_until(|_, cx| {
        let action = login.read(cx).action();
        action.is_some_and(|action| action.next_action == NextAction::ChoosePlan)
    });
    (harness, accounts, login)
}

/// All the text the dialog shows.
fn shown(harness: &mut BoundViewHarness, login: &Entity<super::super::Dialog>) -> String {
    harness.draw();
    harness.read(|_, cx| login.read(cx).selection.borrow().texts().join("\n"))
}

/// Press `keys` one after the other, before an answer of Core's is taken.
/// Returns whether the view took each of them.
fn press(harness: &mut BoundViewHarness, keys: &str) -> bool {
    harness.update(|pane, window, cx| {
        let mut all = true;
        for key in keys.split(' ') {
            all &= pane.key(&gpui::Keystroke::parse(key).unwrap(), window, cx);
        }
        all
    })
}

fn sent(harness: &BoundViewHarness, method: &str, path: &str) -> Vec<Value> {
    let requests = harness.core.requests();
    let sent = requests
        .iter()
        .filter(|r| r.method == method && r.path == path);
    sent.map(|r| serde_json::from_slice(&r.body).unwrap_or_default())
        .collect()
}

/// The choices Core was sent.
fn choices(harness: &BoundViewHarness) -> Vec<Value> {
    sent(harness, "POST", &path(PLAN))
}

fn number(number: u32) -> Value {
    json!({ "number": number })
}

/// Let the app ask Core once more for `method path`, without taking the answer.
fn asks_again(harness: &BoundViewHarness, method: &str, path: &str) {
    let before = sent(harness, method, path).len();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while sent(harness, method, path).len() == before {
        assert!(std::time::Instant::now() < deadline, "{method} {path}");
        harness.visual.executor().tick();
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn the_plans_are_listed_after_the_code_and_the_one_chosen_is_sent_once(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, _accounts, login) = asked(cx);
    harness
        .visual
        .write_to_clipboard(ClipboardItem::new_string("another-code".into()));
    beat(&mut harness);
    let text = shown(&mut harness, &login);
    for part in [
        "Choose a plan",
        "This account has more than one plan. Choose the one to sign in with.",
        BUSINESS,
        ENTERPRISE,
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    // Nothing of the step before is left, and the account's box is gone.
    assert!(!text.contains("clipboard"), "{text}");
    assert!(!text.contains("waiting for you"), "{text}");
    assert!(harness.visual.debug_bounds("sign-in-type-code").is_none());

    // Choosing sends nothing yet, and Continue nothing without a choice.
    harness.click("sign-in-plan-continue");
    harness.click("sign-in-plan-1");
    harness.click("sign-in-plan-2");
    beat(&mut harness);
    assert!(choices(&harness).is_empty());

    // Sent once.
    let after = FakeReply::ok(reply("signing_in", "none"));
    harness.core.route("POST", &path(PLAN), after.clone());
    harness.core.route("GET", &one(), after);
    assert!(press(&mut harness, "enter enter"));
    harness.visual.run_until_parked();
    let text = shown(&mut harness, &login);
    assert_eq!(choices(&harness), [number(2)]);
    assert!(text.contains("Signing in…"), "{text}");
    assert!(!text.contains(BUSINESS), "{text}");
    harness.finish();
}

/// A read from before the choice can come back after Core has answered it,
/// still with the question. Each run takes the answers in an order of its own.
#[gpui::test(iterations = 20)]
fn a_read_from_before_the_choice_does_not_bring_the_question_back(cx: &mut gpui::TestAppContext) {
    let (mut harness, _accounts, login) = asked(cx);
    let after = FakeReply::ok(reply("signing_in", "none"));
    harness.core.route("POST", &path(PLAN), after);
    press(&mut harness, "down");
    let reads = sent(&harness, "GET", &one()).len();
    harness.update(|_, _, cx| login.update(cx, |dialog, cx| assert!(dialog.tick(cx))));
    press(&mut harness, "enter");
    harness.visual.run_until_parked();
    assert_eq!(sent(&harness, "GET", &one()).len(), reads + 1);
    let text = shown(&mut harness, &login);
    assert_eq!(choices(&harness), [number(1)]);
    assert!(text.contains("Signing in…"), "{text}");
    assert!(!text.contains(BUSINESS), "{text}");

    // The sign-in is read on, up to its end.
    let mut done = reply("signed_in", "none");
    done["account_id"] = "b".into();
    harness.core.route("GET", &one(), FakeReply::ok(done));
    beat(&mut harness);
    harness.wait_until(|_, cx| matches!(login.read(cx).stage, super::super::Stage::Users(_)));
    harness.finish();
}

/// The account Usage keeps, as it is signed in to again.
fn kept(harness: &BoundViewHarness, accounts: &Entity<super::super::super::Pane>) -> Account {
    harness.read(|_, cx| {
        let snapshot = accounts.read(cx).snapshot().unwrap();
        snapshot.account("a").unwrap().clone()
    })
}

#[gpui::test]
fn a_question_for_an_account_kept_says_which_it_is(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts) = usage(Some(true), cx);
    let mut question = asking();
    question["account_id"] = "a".into();
    let core = &harness.core;
    core.route("POST", &path("/a/renew"), FakeReply::ok(&question));
    core.route("GET", &path("/a/renew/s1"), FakeReply::ok(&question));
    core.route("DELETE", &one(), FakeReply::raw(204, ""));
    let account = kept(&harness, &accounts);
    harness.update(|_, window, cx| {
        accounts.update(cx, |pane, cx| pane.sign_in_again(&account, window, cx));
    });
    let login = dialog(&harness, &accounts);
    harness.wait_until(|_, cx| login.read(cx).action().is_some());
    let text = shown(&mut harness, &login);
    let asks = "Personal has more than one plan. Choose the one to sign in with.";
    assert!(text.contains(asks) && text.contains(BUSINESS), "{text}");
    harness.finish();
}

#[gpui::test]
fn the_keys_move_the_choice_and_enter_sends_only_one_made(cx: &mut gpui::TestAppContext) {
    let (mut harness, _accounts, _login) = asked(cx);
    let after = FakeReply::ok(reply("signing_in", "none"));
    harness.core.route("POST", &path(PLAN), after.clone());
    // They are the question's, also where there is nothing to send.
    assert!(press(&mut harness, "enter"));
    harness.visual.run_until_parked();
    assert!(choices(&harness).is_empty());
    // From none to the last, and no further than the first and the last.
    assert!(press(&mut harness, "up up up down down down"));
    harness.core.route("GET", &one(), after);
    press(&mut harness, "enter");
    harness.visual.run_until_parked();
    assert_eq!(choices(&harness), [number(2)]);
    harness.finish();
}

/// Core's answer to a choice says nothing of where the sign-in stands.
fn is_read_again(answer: FakeReply, cx: &mut gpui::TestAppContext) {
    let (mut harness, _accounts, login) = asked(cx);
    let core = &harness.core;
    core.route("POST", &path(PLAN), answer);
    let failed = FakeReply::refused(500, "internal", "Interrupted.");
    core.route("GET", &one(), failed);
    press(&mut harness, "down enter");
    harness.visual.run_until_parked();
    beat(&mut harness);
    press(&mut harness, "up enter");
    beat(&mut harness);
    let text = shown(&mut harness, &login);
    assert_eq!(choices(&harness), [number(1)]);
    let checking = "Checking whether your choice arrived…";
    assert!(text.contains(checking), "{text}");
    assert!(!text.contains(BUSINESS), "{text}");
    assert!(!text.contains("Not taken"), "{text}");

    // Core still asks: the owner chooses anew.
    harness.core.route("GET", &one(), FakeReply::ok(asking()));
    beat(&mut harness);
    let text = shown(&mut harness, &login);
    assert!(text.contains(BUSINESS), "{text}");
    assert!(!text.contains(checking), "{text}");
    press(&mut harness, "enter");
    harness.visual.run_until_parked();
    assert_eq!(choices(&harness), [number(1)]);
    let after = FakeReply::ok(reply("signing_in", "none"));
    harness.core.route("POST", &path(PLAN), after.clone());
    harness.core.route("GET", &one(), after);
    press(&mut harness, "up enter");
    harness.visual.run_until_parked();
    assert_eq!(choices(&harness), [number(1), number(2)]);
    harness.finish();
}

#[gpui::test]
fn a_choice_whose_answer_is_lost_is_not_sent_again(cx: &mut gpui::TestAppContext) {
    is_read_again(FakeReply::refused(503, "unavailable", "Not taken."), cx);
}

#[gpui::test]
fn a_choice_core_no_longer_asks_for_is_read_again_without_an_error(cx: &mut gpui::TestAppContext) {
    is_read_again(FakeReply::refused(409, "conflict", "Not taken."), cx);
    is_read_again(FakeReply::raw(409, ""), cx);
}

#[cfg(debug_assertions)]
#[gpui::test]
fn a_plan_core_refuses_is_said_and_another_can_be_chosen(cx: &mut gpui::TestAppContext) {
    let (mut harness, _accounts, login) = asked(cx);
    let refused = FakeReply::refused(422, "invalid_request", "No such number.");
    harness.core.route("POST", &path(PLAN), refused);
    press(&mut harness, "down enter");
    harness.visual.run_until_parked();
    let note = "That plan can't be used here. Choose another one.";
    let text = shown(&mut harness, &login);
    assert!(text.contains(note) && text.contains(BUSINESS), "{text}");
    // The choice went with it.
    press(&mut harness, "enter");
    harness.visual.run_until_parked();
    assert_eq!(choices(&harness), [number(1)]);
    let after = FakeReply::ok(reply("signing_in", "none"));
    harness.core.route("POST", &path(PLAN), after.clone());
    harness.core.route("GET", &one(), after);
    harness.click("sign-in-plan-2");
    let text = shown(&mut harness, &login);
    assert!(!text.contains(note), "{text}");
    harness.click("sign-in-plan-continue");
    assert_eq!(choices(&harness), [number(1), number(2)]);
    harness.finish();
}

#[cfg(debug_assertions)]
#[gpui::test]
fn a_question_that_runs_out_is_gone_with_its_plans(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts, login) = asked(cx);
    assert!(shown(&mut harness, &login).contains(BUSINESS));
    press(&mut harness, "down");
    let mut late = asking();
    late["expires_at"] = "2000-01-01T00:00:00Z".into();
    harness.core.route("GET", &one(), FakeReply::ok(late));
    beat(&mut harness);
    let text = shown(&mut harness, &login);
    assert!(text.contains("The sign-in expired"), "{text}");
    // Close is the button it has.
    assert!(text.contains("Close this, then sign in again."), "{text}");
    assert!(!text.contains(BUSINESS), "{text}");
    press(&mut harness, "enter");
    harness.click("sign-in-close");
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    assert!(choices(&harness).is_empty());
    assert!(sent(&harness, "DELETE", &one()).is_empty());
    harness.finish();
}

/// It waits for the owner again, although a code was given.
#[gpui::test]
fn a_question_left_open_is_cancelled_as_the_app_quits(cx: &mut gpui::TestAppContext) {
    let (harness, _accounts, _login) = asked(cx);
    harness.visual.quit();
    assert_eq!(sent(&harness, "DELETE", &one()).len(), 1);
}

#[gpui::test]
fn escape_cancels_a_question(cx: &mut gpui::TestAppContext) {
    let (mut harness, accounts, _login) = asked(cx);
    press(&mut harness, "down");
    assert!(press(&mut harness, "escape"));
    harness.wait_until(|_, cx| accounts.read(cx).sign_in.is_none());
    assert_eq!(sent(&harness, "DELETE", &one()).len(), 1);
    assert!(choices(&harness).is_empty());
    harness.finish();
}

/// The app quits with a choice sent, whose answer is on its way or was `lost`.
fn a_choice_sent_goes_on(lost: bool, cx: &mut gpui::TestAppContext) {
    let (mut harness, _accounts, _login) = asked(cx);
    let answer = if lost {
        FakeReply::refused(503, "unavailable", "Try again.")
    } else {
        FakeReply::ok(reply("signing_in", "none"))
    };
    harness.core.route("POST", &path(PLAN), answer);
    press(&mut harness, "down enter");
    if lost {
        harness.visual.run_until_parked();
    } else {
        asks_again(&harness, "POST", &path(PLAN));
    }
    harness.visual.quit();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(choices(&harness), [number(1)]);
    assert!(sent(&harness, "DELETE", &one()).is_empty());
}

#[gpui::test]
fn quitting_leaves_a_sign_in_whose_plan_is_on_its_way(cx: &mut gpui::TestAppContext) {
    a_choice_sent_goes_on(false, cx);
}

#[gpui::test]
fn quitting_leaves_a_sign_in_whose_plan_may_have_arrived(cx: &mut gpui::TestAppContext) {
    a_choice_sent_goes_on(true, cx);
}

/// What a new sign-in, a renewal and an agent's send, where Core says `pool`
/// of the machine's Antigravity and `agent` of the agent's.
fn starts(pool: Option<bool>, agent: Option<bool>, cx: &mut gpui::TestAppContext) -> [Value; 3] {
    let (mut harness, accounts) = usage(pool, cx);
    let mut account = agent_account("guide", Some("a"), &[]);
    account["runtime"] = ANTIGRAVITY.into();
    if let Some(can) = agent {
        account["plan_choice"] = can.into();
    }
    let core = &harness.core;
    core.route("GET", "/api/agents/guide/account", FakeReply::ok(account));
    let paths = [
        path("/sign-ins"),
        path("/a/renew"),
        "/api/agents/guide/sign-in".to_owned(),
    ];
    for path in &paths {
        let refused = FakeReply::refused(422, "invalid_request", "Not now.");
        core.route("POST", path, refused);
    }
    let kept = kept(&harness, &accounts);
    let mut bodies = Vec::new();
    for (at, path) in paths.iter().enumerate() {
        let since = harness.core.request_cursor();
        harness.update(|_, window, cx| {
            accounts.update(cx, |pane, cx| match at {
                0 => {
                    pane.add_account(Some(ANTIGRAVITY.into()), window, cx);
                    let (dialog, _) = pane.sign_in.as_ref().unwrap();
                    dialog.update(cx, |dialog, cx| dialog.continue_in_browser(cx));
                }
                1 => pane.sign_in_again(&kept, window, cx),
                _ => pane.sign_in_agent("guide", MACHINE, ANTIGRAVITY, window, cx),
            })
        });
        bodies.push(harness.drive_until_request(since, "POST", path).json());
        let login = dialog(&harness, &accounts);
        harness.wait_until(|_, cx| !login.read(cx).busy);
        harness.update(|_, _, cx| accounts.update(cx, |pane, _| pane.sign_in = None));
    }
    harness.finish();
    bodies.try_into().unwrap()
}

#[gpui::test]
fn a_start_says_the_owner_can_choose_only_where_core_says_it_can_ask(
    cx: &mut gpui::TestAppContext,
) {
    let new = json!({"runtime": ANTIGRAVITY, "surface": "usage"});
    let before = [new.clone(), json!({}), json!({})];
    assert_eq!(starts(None, None, cx), before);
    assert_eq!(starts(Some(false), Some(false), cx), before);
    let can = json!({"choose_plan": true});
    let mut new = new;
    new["choose_plan"] = true.into();
    assert_eq!(
        starts(Some(true), Some(true), cx),
        [new, can.clone(), can.clone()]
    );
    // What Core says of the agent counts for its own sign-in.
    assert_eq!(
        starts(None, Some(true), cx),
        [before[0].clone(), before[1].clone(), can]
    );
}

#[gpui::test]
fn another_machines_question_needs_no_page_and_goes_while_it_is_out_of_reach(
    cx: &mut gpui::TestAppContext,
) {
    let (mut harness, login) = remote_dialog(ANTIGRAVITY, cx);
    let there = |mut reply: Value| {
        reply["machine"] = PEER.into();
        reply
    };
    let (read, plan) = (remote_path("/sign-ins/s1"), remote_path(PLAN));
    let question = FakeReply::ok(there(asking()));
    let start = remote_path("/sign-ins");
    harness.core.route("POST", &start, question.clone());
    harness.core.route("GET", &read, question.clone());
    let after = FakeReply::ok(there(reply("signing_in", "none")));
    harness.core.route("POST", &plan, after.clone());
    harness.update(|_, _, cx| login.update(cx, |dialog, cx| dialog.continue_in_browser(cx)));
    harness.wait_until(|_, cx| login.read(cx).action().is_some());
    let text = shown(&mut harness, &login);
    assert!(text.contains(BUSINESS), "{text}");
    press(&mut harness, "up");

    let failed = FakeReply::refused(500, "internal", "Interrupted.");
    harness.core.route("GET", &read, failed);
    beat(&mut harness);
    let text = shown(&mut harness, &login);
    assert!(text.contains("Signing in…"), "{text}");
    assert!(text.contains("Can't reach"), "{text}");
    assert!(!text.contains("Choose a plan"), "{text}");
    assert!(!text.contains(BUSINESS), "{text}");
    press(&mut harness, "enter");
    harness.visual.run_until_parked();
    assert!(sent(&harness, "POST", &plan).is_empty());

    // The same question back still has the choice.
    harness.core.route("GET", &read, question);
    beat(&mut harness);
    let text = shown(&mut harness, &login);
    assert!(text.contains(BUSINESS), "{text}");
    harness.core.route("GET", &read, after);
    press(&mut harness, "enter");
    harness.visual.run_until_parked();
    assert_eq!(sent(&harness, "POST", &plan), [number(2)]);
    assert_eq!(harness.visual.opened_url(), None);
    harness.finish();
}

/// Usage over the panes of a window as it first opens, with as many plans and
/// as long as Core passes on.
#[gpui::test]
fn fifty_long_plans_leave_continue_and_cancel_in_reach_over_usage(cx: &mut gpui::TestAppContext) {
    use crate::desktop::{
        design::tokens,
        quick::Quick,
        scenarios::{TwoProfileBrowser, wait_for_request, wait_until},
        tests::FakeCore,
    };
    let machine = "machine-plans-a";
    let on = |rest: &str| format!("/api/runtime-accounts{rest}?machine={machine}");
    let setup = |core: &FakeCore| {
        let accounts = FakeReply::ok(snapshot(machine, Some(true)));
        core.route("GET", &on(""), accounts);
    };
    let mut app = TwoProfileBrowser::start_without_tmux("plans-a", "plans-b", setup, |_| {}, cx);
    let label = |n: u32| {
        let label = format!("Plan {n} {}", "of a long name ".repeat(13));
        label.chars().take(200).collect::<String>()
    };
    let mut question = asking();
    question["machine"] = machine.into();
    question["plans"] = (1..=50)
        .map(|n| json!({"number": n, "label": label(n)}))
        .collect();
    let core = &app.core_a;
    core.route("POST", &on("/sign-ins"), FakeReply::ok(&question));
    core.route("GET", &on("/sign-ins/s1"), FakeReply::ok(&question));
    core.route("DELETE", &on("/sign-ins/s1"), FakeReply::raw(204, ""));
    let refused = FakeReply::refused(422, "invalid_request", "No such number.");
    core.route("POST", &on(PLAN), refused);

    let window = app.window;
    let workspace = app.workspace_a.clone();
    app.select_workspace(&workspace);
    let t = tokens();
    app.vcx.simulate_resize(gpui::size(
        gpui::px(t.size.window_width),
        gpui::px(t.size.window_height),
    ));
    let accounts = window
        .update(&mut app.vcx, |browser, window, cx| {
            browser.open_quick(Quick::Usage, window, cx);
            let shown = browser.quick.shown().unwrap().read(cx);
            shown.accounts.clone().unwrap()
        })
        .unwrap();
    wait_until(&mut app.vcx, window, |_, cx| {
        accounts.read(cx).signs_in(machine, ANTIGRAVITY)
    });
    let login = window
        .update(&mut app.vcx, |_, window, cx| {
            window.activate_window();
            accounts.update(cx, |pane, cx| {
                pane.add_account(Some(ANTIGRAVITY.into()), window, cx);
                let login = pane.sign_in.as_ref().unwrap().0.clone();
                login.update(cx, |dialog, cx| dialog.continue_in_browser(cx));
                login
            })
        })
        .unwrap();
    wait_until(&mut app.vcx, window, |_, cx| {
        login.read(cx).action().is_some()
    });
    app.vcx.refresh().unwrap();
    app.vcx.run_until_parked();
    let texts = login.read_with(&app.vcx, |login, _| login.selection.borrow().texts());
    for n in [1, 50] {
        assert!(texts.contains(&label(n)), "{texts:?}");
    }

    // The last one, by its key, is scrolled into sight, and Continue and
    // Cancel take a press where they stand.
    app.vcx.simulate_keystrokes("up");
    app.vcx.refresh().unwrap();
    app.vcx.run_until_parked();
    let list = app.vcx.debug_bounds("sign-in-plans").expect("the list");
    let last = app.vcx.debug_bounds("sign-in-plan-50").expect("the last");
    assert!(
        last.top() >= list.top() && last.bottom() <= list.bottom(),
        "{last:?} in {list:?}"
    );
    let foot = app.vcx.debug_bounds("status-row").expect("the row").top();
    let since = app.core_a.request_cursor();
    for (control, method, path) in [
        ("sign-in-plan-continue", "POST", on(PLAN)),
        ("sign-in-cancel-running", "DELETE", on("/sign-ins/s1")),
    ] {
        let at = app.vcx.debug_bounds(control).expect(control);
        assert!(at.bottom() <= foot, "{control} at {at:?} over {foot:?}");
        app.vcx.simulate_click(at.center(), gpui::Modifiers::none());
        wait_for_request(&app.core_a, &mut app.vcx, since, method, &path);
    }
    drop((accounts, login));
    app.close();
}
