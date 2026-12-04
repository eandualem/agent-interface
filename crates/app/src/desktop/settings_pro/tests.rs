use super::*;

fn status(body: &str) -> Status {
    Status::parse(body.as_bytes()).unwrap()
}

fn refusal(body: &str) -> Refusal {
    Refusal::parse(body.as_bytes()).unwrap()
}

#[test]
fn each_sign_up_refusal_has_its_own_sentence() {
    let say = |body: &str| refused(&refusal(body));
    let has_count = |text: &str, count: &str, unit: &str| {
        let words: Vec<&str> = text
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect();
        words.windows(2).any(|pair| pair == [count, unit])
    };

    let bad_email = say(r#"{"detail":{"code":"invalid_email"}}"#);
    let unavailable = say(r#"{"detail":{"code":"signup_unavailable"}}"#);
    assert!(bad_email.to_lowercase().contains("email"), "{bad_email}");
    assert!(
        unavailable.to_lowercase().contains("connection")
            && !unavailable.to_lowercase().contains("email"),
        "{unavailable}"
    );
    assert_ne!(bad_email, unavailable);

    let tries_3 = say(r#"{"detail":{"code":"invalid_code","tries_left":3}}"#);
    let tries_1 = say(r#"{"detail":{"code":"invalid_code","tries_left":1}}"#);
    let tries_0 = say(r#"{"detail":{"code":"invalid_code","tries_left":0}}"#);
    let expired = say(r#"{"detail":{"code":"code_expired"}}"#);
    assert!(has_count(&tries_3, "3", "tries"), "{tries_3}");
    assert!(has_count(&tries_1, "1", "try"), "{tries_1}");
    assert!(!has_count(&tries_1, "1", "tries"), "{tries_1}");
    assert!(tries_0.to_lowercase().contains("no tries"), "{tries_0}");
    assert!(
        tries_0.to_lowercase().contains("ask for a new"),
        "{tries_0}"
    );
    assert!(expired.to_lowercase().contains("expired"), "{expired}");
    assert!(
        expired.to_lowercase().contains("ask for a new"),
        "{expired}"
    );
    assert_ne!(expired, tries_0);
    assert_ne!(expired, tries_1);

    let wait_61 = say(r#"{"detail":{"code":"too_many_attempts","retry_after":61}}"#);
    let wait_5 = say(r#"{"detail":{"code":"too_many_attempts","retry_after":5}}"#);
    let wait_none = say(r#"{"detail":{"code":"too_many_attempts"}}"#);
    assert!(has_count(&wait_61, "2", "minutes"), "{wait_61}");
    assert!(has_count(&wait_5, "1", "minute"), "{wait_5}");
    assert!(!has_count(&wait_5, "1", "minutes"), "{wait_5}");
    assert!(!wait_none.contains("minute"), "{wait_none}");
    assert!(
        wait_none.to_lowercase().contains("try again")
            && wait_none.to_lowercase().contains("later"),
        "{wait_none}"
    );
    assert_ne!(wait_none, wait_5);

    let closed =
        say(r#"{"detail":{"code":"signup_closed","message":"Pro sign-up isn't open yet: soon."}}"#);
    let closed_lower = closed.to_lowercase();
    assert!(
        closed_lower.contains("isn't open")
            || closed_lower.contains("not open")
            || closed_lower.contains("closed"),
        "{closed}"
    );
    assert!(!closed.contains("soon"), "{closed}");

    let connections = say(r#"{"detail":{"code":"pro_required","feature":"connections"}}"#);
    assert!(
        connections.to_lowercase().contains("connection") && connections.contains("Pro"),
        "{connections}"
    );

    assert_eq!(
        say(r#"{"detail":{"code":"new_thing","message":"Said by Backbone."}}"#),
        "Said by Backbone."
    );
    let fallback = say(r#"{"detail":{"code":"new_thing"}}"#);
    assert!(fallback.contains("new_thing"), "{fallback}");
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
