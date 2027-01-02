use super::{AgentAccess, RestartFailure, dispatch_restart};
use crate::desktop::views::dispatch_tests::two_slow_requests;

#[test]
fn restart_reply_from_access_leaves_linux_workers_available() {
    let answers = two_slow_requests("restart", |executor, core, name| {
        let mut access: AgentAccess = serde_json::from_str(include_str!(
            "../../../../../../roster/src/profiles/access/fixtures/agent-access-restart-context.json"
        ))
        .unwrap();
        access.name = name.into();
        dispatch_restart(executor, core.connection(), access, "Apply changes".into())
            .expect("start the restart request")
    });
    for answer in answers {
        assert!(matches!(answer, Err(RestartFailure::Refused(_))));
    }
}
