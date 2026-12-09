use super::*;

#[test]
fn every_plan_and_standing_is_read_and_unknown_ones_are_kept_apart() {
    for (plan, standing, pro, expiring) in [
        ("pro", "active", true, false),
        ("pro", "expiring", true, true),
        ("pro", "expired", false, false),
        ("pro_trial", "expired", false, false),
        ("owner", "active", true, false),
        ("enterprise", "active", false, false),
        ("pro", "paused", true, false),
    ] {
        let body = format!(r#"{{"plan": "{plan}", "state": "{standing}"}}"#);
        let status = Status::parse(body.as_bytes()).unwrap();
        assert_eq!(status.is_pro(), pro, "{plan} {standing}");
        assert_eq!(status.is_expiring(), expiring, "{plan} {standing}");
    }
    let unknown = Status::parse(br#"{"plan": "enterprise", "state": "paused"}"#).unwrap();
    assert_eq!(unknown.plan, Plan::Unknown);
    assert_eq!(unknown.standing, Standing::Unknown);
    assert_eq!(unknown.limits, Limits::default());
}

#[test]
fn an_open_status_reads_as_free_with_signup_open() {
    let status = Status::parse(include_bytes!("fixtures/pro-status-open.json")).unwrap();
    assert_eq!(status.plan, Plan::Free);
    assert_eq!(status.signup, Some(Signup::Open));
    assert!(!status.is_pro());
}

#[test]
fn a_login_start_gives_its_id_and_the_page_to_open() {
    let start = LoginStart::parse(include_bytes!("fixtures/pro-login-start.json")).unwrap();
    assert_eq!(start.login_id, "login-1");
    assert_eq!(
        start.authorize_url,
        "https://example.com/sign-in?login=login-1"
    );
}

#[test]
fn a_pending_login_has_no_plan_or_error() {
    let login =
        LoginStatus::parse(include_bytes!("fixtures/pro-login-status-pending.json")).unwrap();
    assert_eq!(login.state, LoginState::Pending);
    assert_eq!((login.status, login.error), (None, None));
}

#[test]
fn a_completed_login_carries_the_new_plan() {
    let login =
        LoginStatus::parse(include_bytes!("fixtures/pro-login-status-completed.json")).unwrap();
    assert_eq!(login.state, LoginState::Completed);
    let status = login.status.unwrap();
    assert_eq!(status.plan, Plan::ProTrial);
    assert_eq!(status.email.as_deref(), Some("alice@example.com"));
    assert!(status.is_pro());
}

#[test]
fn a_failed_login_carries_its_error_as_a_refusal() {
    let login =
        LoginStatus::parse(include_bytes!("fixtures/pro-login-status-failed.json")).unwrap();
    assert_eq!(login.state, LoginState::Failed);
    let error = login.error.unwrap();
    assert_eq!(error.code, Code::Other("access_denied".into()));
    assert_eq!(
        error.message.as_deref(),
        Some("Sign-in was declined in the browser.")
    );
}

#[test]
fn a_cancelled_login_has_no_plan_or_error() {
    let login =
        LoginStatus::parse(include_bytes!("fixtures/pro-login-status-cancelled.json")).unwrap();
    assert_eq!(login.state, LoginState::Cancelled);
    assert_eq!((login.status, login.error), (None, None));
}

#[test]
fn an_expired_login_has_no_plan() {
    let login =
        LoginStatus::parse(include_bytes!("fixtures/pro-login-status-expired.json")).unwrap();
    assert_eq!(login.state, LoginState::Expired);
    assert_eq!(login.status, None);
}
