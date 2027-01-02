use super::{BulkEdit, Change, Chosen, Failure, dispatch_change};
use crate::desktop::views::dispatch_tests::two_slow_answers;
use agent_interface_roster::profiles::access::BulkRevoke;

#[test]
fn two_slow_revocations_leave_linux_workers_available() {
    let answers = two_slow_answers(
        "DELETE",
        |name| format!("/api/agents/{name}/grants/grant-1"),
        |executor, core, name| {
            let revoke = Change::Revoke(name.into(), "grant-1".into());
            dispatch_change(revoke, false, executor, core.connection())
        },
    );
    for answer in answers {
        assert!(matches!(answer, Err(Failure::Refused(_))));
    }
}

#[test]
fn two_slow_bulk_edits_leave_linux_workers_available() {
    let answers = two_slow_answers(
        "POST",
        |_| "/api/access/bulk".into(),
        |executor, core, name| {
            let edit = BulkEdit {
                agents: vec![Chosen {
                    name: name.into(),
                    registration_id: None,
                }],
                revoke: vec![BulkRevoke::All {
                    grant_kind: Some("folder".into()),
                }],
                ..BulkEdit::default()
            };
            dispatch_change(Change::Bulk(edit), false, executor, core.connection())
        },
    );
    for answer in answers {
        assert!(matches!(answer, Err(Failure::Refused(_))));
    }
}
