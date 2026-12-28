use super::*;
use crate::desktop::tests::{allow_external_wakes, is_filled, write_test_script};
use agent_interface_roster::pro::Feature;
use gpui::{IntoElement, Render, TestAppContext};
use std::{path::Path, rc::Rc};

mod quitting;

const FREE: &str = r#"{"plan":"free","state":"active","limits":{"profiles":1,"machines":1,"connections":false},"signup":"open"}"#;
const TRIAL: &str = r#"{"plan":"pro_trial","state":"active","days_left":30,"email":"alice@example.com","account_id":"acct-1","limits":{"profiles":null,"machines":null,"connections":true},"signup":"open","founding_member":true}"#;
const PENDING: &str =
    r#"printf '{"login_id":"%s","state":"pending","status":null,"error":null}\n' "$5""#;

/// A fake `agent-interface` logging each call in `dir/calls.log`; `poll` answers
/// `login status` with the login's ID in `$5`; `dir/done` makes `status`
/// report the trial.
fn script(dir: &Path, poll: &str) -> String {
    let dir = dir.display();
    format!(
        "#!/bin/sh\necho \"$*\" >> '{dir}/calls.log'\ncase \"$2 $3\" in\n\
         \x20 'status --json') if [ -f '{dir}/done' ]; then printf '%s\\n' '{TRIAL}'; \
         else printf '%s\\n' '{FREE}'; fi ;;\n\
         \x20 'login start') n=$(( $(cat '{dir}/n' 2>/dev/null || echo 0) + 1 )); echo $n > '{dir}/n'; \
         printf '{{\"login_id\":\"login-%s\",\"authorize_url\":\"https://example.com/sign-in/%s\"}}\\n' $n $n ;;\n\
         \x20 'login status') {poll} ;;\n\
         \x20 'login cancel') printf '{{\"cancelled\":true}}\\n' ;;\n\
         \x20 'login complete') cat > '{dir}/stdin'; touch '{dir}/done'; printf '%s\\n' '{TRIAL}' ;;\n\
         \x20 *) exit 1 ;;\nesac\n"
    )
}

fn calls(dir: &Path) -> Vec<String> {
    std::fs::read_to_string(dir.join("calls.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn polls(dir: &Path) -> usize {
    calls(dir)
        .iter()
        .filter(|c| c.starts_with("pro login status"))
        .count()
}

fn mount(dir: &Path, poll: &str, cx: &mut TestAppContext) -> Entity<Session> {
    allow_external_wakes(cx);
    let path = write_test_script(dir, "core", &script(dir, poll));
    let client = Client::for_test(
        path,
        dir.to_path_buf(),
        vec![("PATH".into(), "/usr/bin:/bin".into())],
    );
    let session = cx.new(|cx| Session::new(Some(client), cx));
    cx.run_until_parked();
    session
}

fn tick(cx: &mut TestAppContext) {
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
}

fn gate() -> Gate {
    Gate::new("v1:mira", Feature::Connections).holding(
        "Your request to Mira is sent as soon as you are signed in with Pro.",
        "Sending your request to Mira…",
        "Your request to Mira is still here.",
        ("Your request to Mira is ready.", "Send request"),
    )
}

fn completes_on_second_poll(dir: &Path) -> String {
    let d = dir.display();
    format!(
        "if [ -f '{d}/polled' ]; then touch '{d}/done'; \
         printf '{{\"login_id\":\"%s\",\"state\":\"completed\",\"status\":%s,\"error\":null}}\\n' \"$5\" '{TRIAL}'; \
         else touch '{d}/polled'; {PENDING}; fi"
    )
}

#[gpui::test]
fn a_sign_in_with_pro_on_resumes_the_held_action_on_its_surface(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let session = mount(dir.path(), &completes_on_second_poll(dir.path()), cx);
    let heard = Rc::new(std::cell::RefCell::new(Vec::new()));
    let _listen = cx.update(|cx| {
        let heard = heard.clone();
        cx.subscribe(&session, move |session, Resume(key), cx| {
            heard.borrow_mut().push(key.clone());
            session.update(cx, |s, cx| s.resuming(cx));
        })
    });

    session.update(cx, |s, cx| {
        s.hold(gate(), cx);
        s.start(cx);
    });
    cx.run_until_parked();
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://example.com/sign-in/1")
    );
    tick(cx);
    session.read_with(cx, |s, _| assert!(matches!(s.step, Step::Waiting(_))));
    tick(cx);

    assert_eq!(heard.borrow().as_slice(), ["v1:mira"]);
    session.read_with(cx, |s, _| {
        assert!(matches!(s.step, Step::Resuming));
        assert!(s.is_pro());
    });
    session.update(cx, |s, cx| s.resumed(Ok(()), cx));
    session.read_with(cx, |s, _| {
        assert!(matches!(s.step, Step::Idle));
        assert!(s.pending.is_none());
    });
    tick(cx);
    assert_eq!(polls(dir.path()), 2);
    assert!(
        !calls(dir.path())
            .iter()
            .any(|c| c.starts_with("pro login cancel"))
    );
}

#[gpui::test]
fn renewing_in_profiles_with_an_account_without_pro(cx: &mut TestAppContext) {
    use crate::desktop::settings_profiles::{Origin, Profiles};

    allow_external_wakes(cx);
    let dir = tempfile::tempdir().unwrap();
    let ended = r#"{"plan":"pro","state":"expired","billing_open":true,"limits":{"profiles":1,"machines":1,"connections":false},"lapsed":{"locked_profiles":1}}"#;
    let free = r#"{"plan":"free","state":"active","account_id":"example","email":"git@example.com","limits":{"profiles":1,"machines":1,"connections":false},"signup":"open"}"#;
    let list = r#"#!/bin/sh
if [ "$1 $2" = "profiles list" ]; then
    echo '{"profiles":[{"profile_id":"profile-example","display_name":"Example","state":"inactive","code":"pro_required","reason":"Needs Pro"}]}'
    exit 0
fi"#;
    let fake = script(dir.path(), &completes_on_second_poll(dir.path()))
        .replace(FREE, ended)
        .replace(TRIAL, free)
        .replacen("#!/bin/sh", list, 1);
    let client = Client::for_test(
        write_test_script(dir.path(), "core", &fake),
        dir.path().to_path_buf(),
        vec![("PATH".into(), "/usr/bin:/bin".into())],
    );
    let session = cx.update(|cx| use_session(client.clone(), cx));
    cx.run_until_parked();
    let origin = cx.update(|cx| Origin::capture(cx));
    let (_page, ui) = cx.add_window_view(move |_, cx| {
        Profiles::new_with_client(origin, cx.focus_handle(), client, cx)
    });
    ui.run_until_parked();
    ui.refresh().unwrap();
    let renew = ui.debug_bounds("Renew Pro").unwrap();
    ui.simulate_click(renew.center(), gpui::Modifiers::default());
    ui.run_until_parked();

    tick(cx);
    session.read_with(cx, |s, _| {
        assert!(matches!(s.step, Step::Waiting(_)));
        assert_eq!(
            s.pending.as_ref().unwrap().held.as_deref(),
            Some("If this account has Pro, your locked profiles come back as soon as you are signed in.")
        );
    });
    tick(cx);
    session.read_with(cx, |s, _| {
        let status = s.status().unwrap();
        assert_eq!(status.account_id.as_deref(), Some("example"));
        assert_eq!(status.plan, Plan::Free);
        assert!(!status.is_pro());
        assert!(s.pending.is_some());
        assert!(matches!(s.step, Step::Idle));
    });
}

/// The card of a sign-in that waits, with the field for its one-time code.
struct Asking(Entity<NameField>);

impl Render for Asking {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let session = read(cx).unwrap();
        sign_in(session, &gate(), false, &self.0, window, cx)
    }
}

/// Its press does nothing without a code.
#[gpui::test]
fn verify_is_off_until_a_code_is_typed(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let session = mount(dir.path(), PENDING, cx);
    cx.update(|cx| cx.set_global(Shared(session.clone())));
    session.update(cx, |s, cx| s.start(cx));
    cx.run_until_parked();
    session.update(cx, |s, cx| s.paste(true, cx));
    let (asking, cx) = cx.add_window_view(|window, cx| Asking(code_field(window, cx)));
    let field = asking.read_with(cx, |asking, cx| asking.0.read(cx).focus.clone());
    cx.update(|window, cx| window.focus(&field, cx));
    cx.run_until_parked();
    assert!(!is_filled("pro-card-verify", cx));
    cx.simulate_input("1");
    assert!(is_filled("pro-card-verify", cx));
}

#[gpui::test]
fn a_held_action_no_surface_claims_waits_one_click_away(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let session = mount(dir.path(), &completes_on_second_poll(dir.path()), cx);
    session.update(cx, |s, cx| {
        s.hold(gate(), cx);
        s.start(cx);
    });
    cx.run_until_parked();
    tick(cx);
    tick(cx);
    session.read_with(cx, |s, _| {
        assert!(matches!(s.step, Step::Ready));
        assert!(s.holds("v1:mira"));
    });
}

#[gpui::test]
fn cancel_cancels_the_login_stops_polling_and_keeps_the_held_action(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let session = mount(dir.path(), PENDING, cx);
    session.update(cx, |s, cx| {
        s.hold(gate(), cx);
        s.start(cx);
    });
    cx.run_until_parked();
    tick(cx);
    session.update(cx, |s, cx| s.cancel(cx));
    cx.run_until_parked();
    tick(cx);
    tick(cx);
    assert_eq!(polls(dir.path()), 1);
    assert!(calls(dir.path()).contains(&"pro login cancel --json login-1".to_owned()));
    session.read_with(cx, |s, _| {
        assert!(matches!(s.step, Step::Idle));
        assert!(s.holds("v1:mira"));
    });
}

#[gpui::test]
fn a_sign_in_cancelled_while_it_starts_opens_no_browser(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let session = mount(dir.path(), PENDING, cx);
    session.update(cx, |s, cx| {
        s.hold(gate(), cx);
        s.start(cx);
        s.cancel(cx);
    });
    cx.run_until_parked();
    tick(cx);
    assert_eq!(cx.opened_url(), None);
    assert_eq!(polls(dir.path()), 0);
    assert!(calls(dir.path()).contains(&"pro login cancel --json login-1".to_owned()));
    session.read_with(cx, |s, _| assert!(matches!(s.step, Step::Idle)));
}

#[gpui::test]
fn a_sign_in_started_again_after_a_cancelled_start_goes_on(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let session = mount(dir.path(), PENDING, cx);
    session.update(cx, |s, cx| {
        s.hold(gate(), cx);
        s.start(cx);
        s.cancel(cx);
        s.start(cx);
        assert!(matches!(s.step, Step::Starting));
    });
    cx.run_until_parked();
    // The browser opens on the second start; the first's login is let go.
    assert!(cx.opened_url().is_some());
    let cancels = calls(dir.path())
        .iter()
        .filter(|c| c.starts_with("pro login cancel"))
        .count();
    assert_eq!(cancels, 1);
    session.read_with(cx, |s, _| assert!(matches!(s.step, Step::Waiting(_))));
}

#[gpui::test]
fn a_dropped_surface_lets_its_hold_go_but_not_the_sign_in(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let session = mount(dir.path(), PENDING, cx);
    cx.update(|cx| cx.set_global(Shared(session.clone())));
    session.update(cx, |s, cx| {
        s.hold(gate(), cx);
        s.start(cx);
    });
    cx.run_until_parked();
    session.read_with(cx, |s, _| assert!(matches!(s.step, Step::Waiting(_))));

    cx.update(|cx| super::drop_held(|key| key == "v1:mira", cx));
    session.read_with(cx, |s, _| {
        assert!(s.pending.is_none());
        assert!(matches!(s.step, Step::Waiting(_)));
    });
    assert!(
        !calls(dir.path())
            .iter()
            .any(|c| c.starts_with("pro login cancel"))
    );
}

#[gpui::test]
fn a_poll_that_fails_for_a_moment_keeps_the_sign_in_going(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let session = mount(dir.path(), "exit 3", cx);
    session.update(cx, |s, cx| s.start(cx));
    cx.run_until_parked();
    tick(cx);
    tick(cx);
    session.read_with(cx, |s, _| assert!(matches!(s.step, Step::Waiting(_))));
    assert_eq!(polls(dir.path()), 2);
}

#[gpui::test]
fn a_failed_cancelled_expired_or_refused_login_says_why(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let poll = r#"case "$5" in
  login-1) printf '{"login_id":"login-1","state":"failed","status":null,"error":{"code":"access_denied","message":"Sign-in was declined in the browser."}}\n' ;;
  login-2) printf '{"login_id":"login-2","state":"cancelled","status":null,"error":null}\n' ;;
  login-3) printf '{"login_id":"login-3","state":"expired","status":null,"error":null}\n' ;;
  *) printf '{"detail":{"code":"rate_limited","message":"Slow down."}}\n'; exit 1 ;;
esac"#;
    let session = mount(dir.path(), poll, cx);
    for expected in [
        "Sign-in was declined in the browser.",
        "The sign-in was cancelled in the browser.",
        "The browser sign-in timed out.",
        "Too many tries. Try again later.",
    ] {
        session.update(cx, |s, cx| {
            s.cancel(cx);
            s.start(cx);
        });
        cx.run_until_parked();
        tick(cx);
        session.read_with(cx, |s, _| {
            assert!(
                matches!(&s.step, Step::Failed(why) if why.as_ref() == expected),
                "expected {expected}"
            );
        });
    }
    assert!(
        !calls(dir.path())
            .iter()
            .any(|c| c.starts_with("pro login cancel"))
    );
}

#[gpui::test]
fn a_failed_read_keeps_the_plan_shown_and_says_it_may_be_old(cx: &mut TestAppContext) {
    allow_external_wakes(cx);
    let dir = tempfile::tempdir().unwrap();
    let seen = dir.path().join("seen");
    let body = format!(
        "#!/bin/sh\nif [ -f '{seen}' ]; then exit 3; fi\ntouch '{seen}'\nprintf '%s\\n' '{TRIAL}'\n",
        seen = seen.display()
    );
    let path = write_test_script(dir.path(), "core", &body);
    let client = Client::for_test(
        path,
        dir.path().to_path_buf(),
        vec![("PATH".into(), "/usr/bin:/bin".into())],
    );
    let session = cx.new(|cx| Session::new(Some(client), cx));
    cx.run_until_parked();
    session.read_with(cx, |s, _| assert!(s.is_pro() && s.stale.is_none()));

    session.update(cx, |s, cx| s.refresh(cx));
    cx.run_until_parked();
    session.read_with(cx, |s, _| {
        assert!(s.is_pro());
        assert!(s.stale.is_some());
    });
}

#[gpui::test]
fn the_banner_follows_pro_through_its_end_and_back(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (d, status) = (dir.path(), dir.path().join("status"));
    allow_external_wakes(cx);
    let path = write_test_script(
        d,
        "core",
        &format!("#!/bin/sh\ncat '{}'\n", status.display()),
    );
    let client = Client::for_test(path, d.to_path_buf(), vec![]);
    let expires = "2099-03-10T10:00:00Z";
    let plan = |state: &str, days: u32| {
        serde_json::json!({
            "plan": "pro_trial", "state": state, "expires_at": expires, "days_left": days
        })
    };
    let read = |body: serde_json::Value, session: &Entity<Session>, cx: &mut TestAppContext| {
        std::fs::write(&status, body.to_string()).unwrap();
        session.update(cx, |s, cx| s.refresh(cx));
        cx.run_until_parked();
    };
    let shown = |session: &Entity<Session>, cx: &mut TestAppContext| {
        session.read_with(cx, |s, _| {
            banner::shown(s, chrono::Utc::now()).map(|shown| shown.sentence)
        })
    };
    std::fs::write(&status, plan("expiring", 3).to_string()).unwrap();
    let session = cx.new(|cx| Session::new(Some(client), cx));
    cx.run_until_parked();
    assert_eq!(
        shown(&session, cx).as_deref(),
        Some("Pro ends in 3 days. Nothing is deleted.")
    );

    // Closed, it stays closed until the day count moves.
    session.update(cx, |s, cx| s.dismiss(cx));
    read(plan("expiring", 3), &session, cx);
    assert_eq!(shown(&session, cx), None);
    read(plan("expiring", 2), &session, cx);
    assert!(
        shown(&session, cx)
            .unwrap()
            .starts_with("Pro ends in 2 days.")
    );

    // Kept: it says until when for a few seconds, then leaves.
    read(plan("active", 20), &session, cx);
    let kept = format!("Pro continues. Ends on {}.", copy::day(expires));
    assert_eq!(shown(&session, cx), Some(kept));
    cx.executor().advance_clock(FLASH);
    cx.run_until_parked();
    assert_eq!(shown(&session, cx), None);

    // Core may only have the counts on a later read.
    let mut expired = plan("expired", 0);
    let ended = format!("Pro ended on {}.", copy::day(expires));
    read(expired.clone(), &session, cx);
    assert_eq!(
        shown(&session, cx),
        Some(format!("{ended} Nothing was deleted."))
    );
    expired["lapsed"] = serde_json::json!({
        "locked_profiles": 2, "stopped_machines": 1, "paused_connections": 3
    });
    read(expired.clone(), &session, cx);
    assert_eq!(
        shown(&session, cx),
        Some(format!(
            "{ended} 2 profiles are locked. 1 machine is stopped. 3 Connections are paused. Nothing was deleted."
        ))
    );
    session.update(cx, |s, cx| s.dismiss(cx));
    read(expired, &session, cx);
    assert_eq!(shown(&session, cx), None);

    // Back: the profiles that were locked are open again.
    read(plan("active", 30), &session, cx);
    assert_eq!(
        shown(&session, cx).as_deref(),
        Some("Pro is back. 2 profiles are unlocked.")
    );
}

/// The button beside `plan` in `state`, while Pro can be bought or not, or
/// from an Agent Interface Core that doesn't say.
fn beside(plan: &str, state: &str, billing: Option<bool>) -> Option<&'static str> {
    let mut status: serde_json::Value = serde_json::from_str(TRIAL).unwrap();
    status["plan"] = plan.into();
    status["state"] = state.into();
    status["billing_open"] = billing.into();
    renew_label(&serde_json::from_value(status).unwrap())
}

#[test]
fn pro_that_is_on_offers_to_keep_it_only_while_it_can_be_bought() {
    for state in ["active", "expiring"] {
        assert_eq!(beside("pro_trial", state, Some(true)), Some("Keep Pro"));
        assert_eq!(beside("pro_trial", state, Some(false)), None);
        assert_eq!(beside("pro_trial", state, None), None);
    }
    assert_eq!(beside("pro", "active", Some(true)), None);
    assert_eq!(beside("owner", "active", Some(true)), None);
}

#[test]
fn pro_that_ended_offers_a_sign_in_while_it_cannot_be_bought() {
    assert_eq!(
        beside("pro_trial", "expired", Some(true)),
        Some("Renew Pro")
    );
    assert_eq!(beside("pro_trial", "expired", Some(false)), Some("Sign in"));
    assert_eq!(beside("pro_trial", "expired", None), Some("Sign in"));
}

/// What a sign-in says when it ends with `plan`.
fn welcome(plan: &str, founding: bool) -> (&'static str, String) {
    let mut status: serde_json::Value = serde_json::from_str(TRIAL).unwrap();
    status["plan"] = plan.into();
    status["founding_member"] = founding.into();
    status["expires_at"] = "2027-01-09T14:00:00Z".into();
    copy::welcome(&serde_json::from_value(status).unwrap())
}

/// A sign-in on another machine finds a plan that has long been running.
#[test]
fn a_sign_in_names_the_plan_and_never_says_that_a_trial_started() {
    let until = format!("Free until {}.", copy::day("2027-01-09T14:00:00Z"));
    assert_eq!(welcome("pro_trial", false), ("Pro Trial is on", until));
    for founding in [false, true] {
        assert_eq!(welcome("pro", founding), ("Pro is on", String::new()));
        assert_eq!(welcome("owner", founding), ("Pro is on", String::new()));
    }
    assert_eq!(welcome("pro_trial", true).0, "Welcome, Founding Member");
}

#[gpui::test]
fn a_refused_status_read_surfaces_cores_refusal_message(cx: &mut TestAppContext) {
    allow_external_wakes(cx);
    let dir = tempfile::tempdir().unwrap();
    let body = r#"#!/bin/sh
printf '{"detail":{"code":"invalid_request","message":"cannot read pro.json: mode 0644"}}\n'
exit 1
"#;
    let path = write_test_script(dir.path(), "core", body);
    let client = Client::for_test(
        path,
        dir.path().to_path_buf(),
        vec![("PATH".into(), "/usr/bin:/bin".into())],
    );
    let session = cx.new(|cx| Session::new(Some(client), cx));
    cx.run_until_parked();
    session.read_with(cx, |s, _| {
        let Load::Failed {
            reason,
            unreachable,
        } = &s.load
        else {
            panic!("expected Load::Failed for refused pro status");
        };
        assert!(!unreachable);
        assert!(
            reason.contains("cannot read pro.json"),
            "expected Load::Failed to preserve Core refusal message, got: {reason}"
        );
    });
}
