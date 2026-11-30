use super::*;

fn status(body: &str) -> Status {
    Status::parse(body.as_bytes()).unwrap()
}

fn refusal(body: &str) -> Refusal {
    Refusal::parse(body.as_bytes()).unwrap()
}

#[test]
fn each_sign_up_refusal_has_its_own_sentence() {
    for (body, sentence) in [
        (
            r#"{"detail":{"code":"invalid_email"}}"#,
            "That email address wasn't accepted. Check it and try again.",
        ),
        (
            r#"{"detail":{"code":"invalid_code","tries_left":3}}"#,
            "That code isn't right. 3 tries left.",
        ),
        (
            r#"{"detail":{"code":"invalid_code","tries_left":1}}"#,
            "That code isn't right. 1 try left.",
        ),
        (
            r#"{"detail":{"code":"invalid_code","tries_left":0}}"#,
            "That code isn't right, and no tries are left. Ask for a new code.",
        ),
        (
            r#"{"detail":{"code":"code_expired"}}"#,
            "That code has expired. Ask for a new one.",
        ),
        (
            r#"{"detail":{"code":"too_many_attempts","retry_after":61}}"#,
            "Too many tries. Try again in 2 minutes.",
        ),
        (
            r#"{"detail":{"code":"too_many_attempts","retry_after":5}}"#,
            "Too many tries. Try again in 1 minute.",
        ),
        (
            r#"{"detail":{"code":"too_many_attempts"}}"#,
            "Too many tries. Try again later.",
        ),
        (
            r#"{"detail":{"code":"signup_closed","message":"Pro sign-up isn't open yet: soon."}}"#,
            "Pro sign-up isn't open yet.",
        ),
        (
            r#"{"detail":{"code":"signup_unavailable"}}"#,
            "Agent Backbone couldn't reach the sign-up service. Check the connection and try again.",
        ),
        (
            r#"{"detail":{"code":"pro_required","feature":"connections"}}"#,
            "Connections with other people need Pro.",
        ),
        (
            r#"{"detail":{"code":"new_thing","message":"Said by Backbone."}}"#,
            "Said by Backbone.",
        ),
        (
            r#"{"detail":{"code":"new_thing"}}"#,
            "Agent Backbone refused this (new_thing).",
        ),
    ] {
        assert_eq!(refused(&refusal(body)), sentence, "{body}");
    }
}

#[test]
fn a_lapsed_plan_says_the_main_profile_stays() {
    let lapsed = status(
        r#"{"plan":"pro_trial","state":"expired","expires_at":"2026-12-30T12:00:00Z","days_left":0}"#,
    );
    let said = standing(&lapsed);
    assert!(said.starts_with("Ended on "), "{said}");
    assert!(said.contains("main profile stays fully usable"), "{said}");
    assert!(said.contains("Nothing was deleted"), "{said}");
    let last = status(
        r#"{"plan":"pro_trial","state":"expiring","expires_at":"2026-12-30T12:00:00Z","days_left":0}"#,
    );
    assert!(standing(&last).ends_with("Today is the last day."));
    let free = status(r#"{"plan":"free","state":"active"}"#);
    assert!(standing(&free).contains("free month of Pro"));
}

#[test]
fn limits_read_as_numbers_or_no_limit() {
    let free = status(
        r#"{"plan":"free","state":"active","limits":{"profiles":1,"machines":1,"connections":false}}"#,
    );
    assert_eq!(
        limits(&free).map(|(_, value)| value),
        ["1".to_owned(), "1".to_owned(), "Off".to_owned()]
    );
    let pro = status(
        r#"{"plan":"pro","state":"active","limits":{"profiles":null,"machines":null,"connections":true}}"#,
    );
    assert_eq!(
        limits(&pro).map(|(_, value)| value),
        [
            "No limit".to_owned(),
            "No limit".to_owned(),
            "On".to_owned()
        ]
    );
}

#[test]
fn an_email_is_checked_only_for_its_shape() {
    for good in ["person@example.com", "a.b+c@mail.example.org"] {
        assert!(plausible_email(good), "{good}");
    }
    for bad in [
        "",
        "person",
        "person@",
        "@example.com",
        "-x@example.com",
        "a b@example.com",
        "person@localhost",
    ] {
        assert!(!plausible_email(bad), "{bad}");
    }
}

#[test]
fn a_command_that_did_not_answer_says_what_is_known() {
    assert_eq!(
        unavailable(&ProFailure::Unreachable),
        "Agent Backbone's service isn't running. Start it, then try again."
    );
    assert!(unavailable(&ProFailure::Unknown).starts_with("Agent Backbone didn't say whether"));
    assert_eq!(
        unavailable(&ProFailure::Failed(Error::CommandFailed)),
        "Agent Backbone couldn't do that. Try again."
    );
    assert_eq!(
        unread(&ProFailure::Failed(Error::CommandFailed)),
        "This Agent Backbone has no Pro yet. Update it to sign up."
    );
    assert_eq!(
        unread(&ProFailure::Unknown),
        "Agent Backbone didn't answer. Check again in a moment."
    );
}

#[test]
fn a_free_plan_with_sign_up_closed_offers_no_sign_up() {
    let closed = status(r#"{"plan":"free","state":"active","signup":"closed"}"#);
    assert!(
        !standing(&closed).contains("Sign up"),
        "{}",
        standing(&closed)
    );
    let open = status(r#"{"plan":"free","state":"active","signup":"open"}"#);
    assert!(standing(&open).contains("free month of Pro"));
}
