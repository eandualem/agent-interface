use super::*;

/// Spec 146's status without sign-up, pinned.
const FREE: &str = r#"{"plan": "free", "state": "active", "expires_at": null,
    "days_left": null, "email": null, "account_id": null,
    "limits": {"profiles": 1, "machines": 1, "connections": false},
    "main_profile": "p-main", "checked_at": "2026-11-30T14:00:00Z"}"#;

const TRIAL: &str = r#"{"plan": "pro_trial", "state": "expiring",
    "expires_at": "2026-12-30T14:00:00Z", "days_left": 3,
    "email": "person@example.com", "account_id": "5b0c0d4e-0000-4000-8000-000000000001",
    "limits": {"profiles": null, "machines": null, "connections": true},
    "main_profile": "p-main", "checked_at": "2026-12-27T14:00:00Z"}"#;

#[test]
fn a_free_status_is_read_as_spec_146_pins_it() {
    let status = Status::parse(FREE.as_bytes()).unwrap();
    assert_eq!(status.plan, Plan::Free);
    assert_eq!(status.standing, Standing::Active);
    assert_eq!(status.expires_at, None);
    assert_eq!(status.days_left, None);
    assert_eq!(status.email, None);
    assert_eq!(
        status.limits,
        Limits {
            profiles: Some(1),
            machines: Some(1),
            connections: false
        }
    );
    assert_eq!(status.main_profile.as_deref(), Some("p-main"));
    assert!(!status.is_pro());
    assert!(!status.is_expiring());
}

#[test]
fn a_trial_in_its_last_days_is_pro_and_expiring() {
    let status = Status::parse(TRIAL.as_bytes()).unwrap();
    assert_eq!(status.plan, Plan::ProTrial);
    assert_eq!(status.days_left, Some(3));
    assert_eq!(status.email.as_deref(), Some("person@example.com"));
    assert_eq!(status.limits.profiles, None);
    assert!(status.limits.connections);
    assert!(status.is_pro());
    assert!(status.is_expiring());
}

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
fn whether_sign_up_is_open_is_read_when_given() {
    let with = |signup: &str| {
        let body = format!(r#"{{"plan": "free", "state": "active", "signup": {signup}}}"#);
        Status::parse(body.as_bytes()).unwrap()
    };
    assert!(with(r#""closed""#).signup_closed());
    assert_eq!(with(r#""open""#).signup, Some(Signup::Open));
    assert_eq!(with(r#""waitlist""#).signup, Some(Signup::Unknown));
    assert_eq!(with("false").signup, None);
    assert!(!Status::parse(FREE.as_bytes()).unwrap().signup_closed());
}

#[test]
fn a_body_that_is_not_a_status_is_refused() {
    for body in [&b""[..], b"[]", b"{}", br#"{"plan": "free"}"#, b"not json"] {
        assert_eq!(
            Status::parse(body),
            None,
            "{}",
            String::from_utf8_lossy(body)
        );
    }
}

#[test]
fn a_pro_refusal_names_its_feature() {
    for (feature, expected) in [
        ("second_profile", Feature::SecondProfile),
        ("inactive_profile", Feature::InactiveProfile),
        ("machines", Feature::Machines),
        ("connections", Feature::Connections),
        ("teams", Feature::Other),
    ] {
        let body = format!(
            r#"{{"detail": {{"code": "pro_required", "feature": "{feature}", "message": "Pro is needed."}}}}"#
        );
        let refusal = Refusal::parse(body.as_bytes()).unwrap();
        assert_eq!(refusal.pro_required(), Some(expected), "{feature}");
        assert_eq!(refusal.message.as_deref(), Some("Pro is needed."));
    }
    let without = Refusal::parse(br#"{"detail": {"code": "pro_required"}}"#).unwrap();
    assert_eq!(without.pro_required(), Some(Feature::Other));
}

#[test]
fn sign_up_refusals_keep_their_fields() {
    let code = |body: &str| Refusal::parse(body.as_bytes()).unwrap();
    let wrong = code(r#"{"detail": {"code": "invalid_code", "tries_left": 2, "message": ""}}"#);
    assert_eq!(wrong.code, Code::InvalidCode);
    assert_eq!(wrong.tries_left, Some(2));
    assert_eq!(wrong.message, None);
    assert_eq!(wrong.pro_required(), None);
    let slow = code(r#"{"detail": {"code": "too_many_attempts", "retry_after": 600}}"#);
    assert_eq!(slow.code, Code::TooManyAttempts);
    assert_eq!(slow.retry_after, Some(600));
    for (name, expected) in [
        ("invalid_email", Code::InvalidEmail),
        ("code_expired", Code::CodeExpired),
        ("signup_unavailable", Code::SignupUnavailable),
        ("signup_closed", Code::SignupClosed),
        ("terms_outdated", Code::TermsOutdated),
        ("something_new", Code::Other("something_new".into())),
    ] {
        let body = format!(r#"{{"detail": {{"code": "{name}"}}}}"#);
        assert_eq!(code(&body).code, expected, "{name}");
    }
    // A field of the wrong type is dropped, not the refusal.
    let odd = code(r#"{"detail": {"code": "invalid_code", "tries_left": "two"}}"#);
    assert_eq!(odd.tries_left, None);
}

#[test]
fn a_body_that_is_not_a_refusal_is_refused() {
    for body in [
        &b""[..],
        b"{}",
        br#"{"detail": "text"}"#,
        br#"{"detail": {}}"#,
    ] {
        assert_eq!(
            Refusal::parse(body),
            None,
            "{}",
            String::from_utf8_lossy(body)
        );
    }
}
