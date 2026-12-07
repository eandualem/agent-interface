use super::*;

/// The service's fixtures, as the roster crate keeps them.
fn identity(name: &str) -> Identity {
    serde_json::from_str(match name {
        "github-identity" => include_str!(
            "../../../../../roster/src/profiles/github_identity/fixtures/github-identity.json"
        ),
        "github-identity-personal" => include_str!(
            "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-personal.json"
        ),
        _ => include_str!(
            "../../../../../roster/src/profiles/github_identity/fixtures/github-identity-none.json"
        ),
    })
    .unwrap()
}

fn texts(identity: &Identity) -> Vec<String> {
    said(identity).into_iter().map(|(text, _)| text).collect()
}

fn warned(identity: &Identity) -> Vec<String> {
    said(identity)
        .into_iter()
        .filter(|(_, attention)| *attention)
        .map(|(text, _)| text)
        .collect()
}

#[test]
fn automatic_with_the_app_says_the_bot_and_nothing_is_missing() {
    let shown = identity("github-identity");
    let lines = texts(&shown);
    assert_eq!(lines[0], AUTO);
    assert_eq!(lines[1], BOT);
    assert!(lines.contains(&"Your token: stored. GitHub App: ready.".to_owned()));
    assert!(lines.contains(&"To set one agent apart, open it in Access.".to_owned()));
    assert!(warned(&shown).is_empty());
    // Personal mode's consequences show as one line before it is chosen.
    assert!(
        PERSONAL
            .iter()
            .all(|line| !lines.contains(&(*line).to_owned()))
    );
    assert!(lines.contains(&format!("With You: {}", PERSONAL.join(" "))));
}

#[test]
fn you_chosen_says_what_it_means_and_that_the_token_is_missing() {
    let shown = identity("github-identity-personal");
    let lines = texts(&shown);
    assert!(!lines.contains(&AUTO.to_owned()));
    for line in PERSONAL {
        assert!(lines.contains(&line.to_owned()), "{line}");
    }
    assert!(!lines.iter().any(|line| line.starts_with("With You")));
    assert_eq!(warned(&shown).len(), 1);
    assert!(warned(&shown)[0].contains("No GITHUB_TOKEN"));
}

#[test]
fn neither_credential_says_how_to_add_one_and_who_may_change_it() {
    let shown = identity("github-identity-none");
    let lines = texts(&shown);
    assert!(lines.contains(&NEITHER.to_owned()));
    assert!(lines.contains(&"Your token: not stored. GitHub App: not set up.".to_owned()));
    assert!(lines.contains(&"Only the profile's owner changes this.".to_owned()));
    assert!(warned(&shown).is_empty());
    // Nothing to choose, so nothing to explain before choosing.
    assert!(!lines.iter().any(|line| line.starts_with("With You")));
}

#[test]
fn the_bot_without_its_app_is_flagged() {
    let mut shown = identity("github-identity");
    shown.app_ready = false;
    assert_eq!(warned(&shown).len(), 1);
    assert!(warned(&shown)[0].contains("GitHub App isn't ready"));
}

#[test]
fn a_refusal_shows_backbones_words_and_an_older_service_says_to_update() {
    assert_eq!(
        failed(Failure::Refused {
            code: "outside_authority".into(),
            message: "Only the owner may change this.".into(),
        }),
        "Only the owner may change this."
    );
    assert_eq!(unread(Error::Refused(404)), OLDER);
    assert_eq!(unread(Error::Invalid), UNREADABLE);
    assert_eq!(unread(Error::Unavailable), UNREACHABLE);
    assert_eq!(
        unread(Error::BindingMismatch),
        super::super::secrets::CHANGED
    );
}
