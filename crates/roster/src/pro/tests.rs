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
fn a_status_after_sign_in_reads_as_a_trial_with_signup_open() {
    let status = Status::parse(include_bytes!("fixtures/pro-status-open.json")).unwrap();
    assert_eq!(status.plan, Plan::ProTrial);
    assert_eq!(status.signup, Some(Signup::Open));
    assert_eq!(status.email.as_deref(), Some("someone@example.com"));
    assert!(status.is_pro());
}

#[test]
fn a_login_start_gives_its_id_and_the_page_to_open() {
    let start = LoginStart::parse(include_bytes!("fixtures/pro-login-start.json")).unwrap();
    assert_eq!(start.login_id, "0190c3a2c1107a3b8c9d0e1f2a3b4c5e");
    assert!(
        start
            .authorize_url
            .starts_with("https://agentinterface.dev/pro/start?")
    );
    let other = br#"{"login_id": "x", "authorize_url": "file:///etc/passwd"}"#;
    assert_eq!(LoginStart::parse(other), None);
}

#[test]
fn a_pending_login_has_no_plan_or_error() {
    let login =
        LoginStatus::parse(include_bytes!("fixtures/pro-login-status-pending.json")).unwrap();
    assert_eq!(login.state, LoginState::Pending);
    assert_eq!((login.status, login.error), (None, None));
}

#[test]
fn a_login_state_this_app_does_not_know_reads_as_unknown() {
    let body = br#"{"login_id": "x", "state": "exchanging", "status": null, "error": null}"#;
    assert_eq!(LoginStatus::parse(body).unwrap().state, LoginState::Unknown);
}

#[test]
fn a_completed_login_carries_the_new_plan() {
    let login =
        LoginStatus::parse(include_bytes!("fixtures/pro-login-status-completed.json")).unwrap();
    assert_eq!(login.state, LoginState::Completed);
    let status = login.status.unwrap();
    assert_eq!(status.plan, Plan::ProTrial);
    assert_eq!(status.email.as_deref(), Some("someone@example.com"));
    assert!(status.is_pro());
}

#[test]
fn a_failed_login_carries_its_error_as_a_refusal() {
    let login =
        LoginStatus::parse(include_bytes!("fixtures/pro-login-status-failed.json")).unwrap();
    assert_eq!(login.state, LoginState::Failed);
    let error = login.error.unwrap();
    assert_eq!(error.code, Code::InvalidCode);
    assert_eq!(
        error.message.as_deref(),
        Some("the sign-up service refused the code: it is wrong, used or expired")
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

#[test]
fn the_offer_founding_flag_and_what_lapsed_are_read_and_a_bad_one_reads_as_none() {
    let trial = Status::parse(include_bytes!("fixtures/pro-status.json")).unwrap();
    assert_eq!(trial.founding_member, Some(true));
    assert_eq!(
        trial.offer,
        Some(Offer {
            kind: OfferKind::Founding,
            closes_on: Some("2026-12-31".into()),
            days_left: Some(31),
            trial_days: Some(30),
        })
    );
    let free = Status::parse(include_bytes!("fixtures/pro-status-free.json")).unwrap();
    assert!(!free.is_pro());
    assert_eq!(free.founding_member, None);
    assert_eq!(free.offer.unwrap().kind, OfferKind::Founding);
    let open = Status::parse(include_bytes!("fixtures/pro-status-open.json")).unwrap();
    let standard = open.offer.unwrap();
    assert_eq!(
        (standard.kind, standard.closes_on),
        (OfferKind::Standard, None)
    );
    let expired = Status::parse(include_bytes!("fixtures/pro-status-expired.json")).unwrap();
    assert!(!expired.is_pro());
    assert_eq!(
        expired.lapsed,
        Some(Lapsed {
            locked_profiles: 2,
            stopped_machines: 1,
            paused_connections: 3
        })
    );
    let closed = Status::parse(include_bytes!("fixtures/pro-status-signup-closed.json")).unwrap();
    assert!(closed.signup_closed());
    assert_eq!((closed.offer, closed.lapsed), (None, None));
    let bad = Status::parse(
        br#"{"plan": "free", "state": "active", "founding_member": "yes", "offer": 7, "lapsed": []}"#,
    )
    .unwrap();
    assert_eq!(
        (bad.founding_member, bad.offer, bad.lapsed),
        (None, None, None)
    );
}

#[test]
fn a_pro_required_refusal_names_its_feature() {
    let refusal = Refusal::parse(include_bytes!("fixtures/error-pro-required.json")).unwrap();
    assert_eq!(refusal.pro_required(), Some(Feature::SecondProfile));
}
