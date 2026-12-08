use super::*;
use agent_interface_roster::profiles::operations::Receipt;

#[test]
fn superseded_and_closed_controls_cannot_accept_delayed_results() {
    let mut owner = Ticket::default();
    let a = owner.begin();
    let b = owner.begin();
    assert!(!a.load(Ordering::Acquire));
    assert!(!owner.accepts(&a));
    assert!(owner.accepts(&b));
    owner.cancel();
    assert!(!owner.accepts(&b));
    let reopened = owner.begin();
    assert!(owner.accepts(&reopened));
    assert!(!owner.accepts(&b));
    drop(owner);
    assert!(!reopened.load(Ordering::Acquire));
}

#[test]
fn unknown_storage_and_submission_never_enable_replacement_submission() {
    assert!(Command::Read.allowed(None));
    for command in [Command::Submit, Command::Retry] {
        assert!(!command.allowed(None));
    }
    let mut snapshot = Snapshot {
        key: "key".into(),
        revision: 1,
        display_name: Some("Example".into()),
        phase: Phase::Prepared,
        action: Action::Create,
        request_id: "request-a".into(),
        identity: None,
        terminal: None,
        copies_git_identity: false,
    };
    assert!(Command::Submit.allowed(Some(&snapshot)));
    assert!(!Command::Retry.allowed(Some(&snapshot)));
    snapshot.phase = Phase::Submitted;
    assert!(!Command::Submit.allowed(Some(&snapshot)));
    assert!(Command::Retry.allowed(Some(&snapshot)));
    snapshot.terminal = Some(Receipt {
        request_id: snapshot.request_id.clone(),
        action: snapshot.action,
        identity: None,
        status: Status::Failed,
        error_code: Some("failed".into()),
    });
    for command in [Command::Submit, Command::Retry] {
        assert!(!command.allowed(Some(&snapshot)));
    }
    assert!(Command::Read.allowed(Some(&snapshot)));
}
