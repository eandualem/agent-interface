use super::*;
use crate::desktop::profile_picker;
use agent_interface_roster::profiles::setup::service::Action;
use serde_json::{Value, json};

/// The first profile, made before the app last closed.
const SAVED: &str = "0a1b2c3d4e5f";

/// A fake `agent-interface` whose service doesn't answer until a setup request
/// has started it: then its profile list does, without the saved profile.
struct Fake {
    dir: tempfile::TempDir,
    probe: Probe,
}

impl Fake {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().display();
        let core = crate::desktop::tests::write_test_script(
            dir.path(),
            "agent-interface",
            &format!(
                r#"#!/bin/sh
cd '{root}' || exit 9
case "$1 $2" in
  'profiles list')
    [ -e running ] || exit 3
    if [ -e shown ]; then printf '{{"profiles":[%s]}}' "$(cat shown)"; else echo '{{"profiles":[]}}'; fi
    ;;
  'profiles show') cat shown 2>/dev/null || exit 1 ;;
  '--version ') if [ -e version ]; then cat version; else echo 'agent-interface 0.5.9'; fi ;;
  'setup --file')
    cat "$3" >> sent; echo >> sent
    id=$(sed 's/.*"request_id":"\([0-9a-f]*\)".*/\1/' "$3")
    action=$(sed 's/.*"action":"\([a-z_]*\)".*/\1/' "$3")
    [ -e "$action.starts" ] && : > running
    sed "s/__ID__/$id/" "$action.answer" 2>/dev/null
    exit "$(cat "$action.exit" 2>/dev/null || echo 1)"
    ;;
  *) exit 1 ;;
esac
"#
            ),
        );
        let probe = Probe::for_test(
            "/usr/bin:/bin",
            vec![("agent-interface", core)],
            None,
            Core::ListUnavailable,
        );
        Self { dir, probe }
    }

    fn version(&self, line: &str) {
        std::fs::write(self.dir.path().join("version"), line).unwrap();
    }

    /// Answer the request `action` with `status`, `code` and `retry`, exiting
    /// as setup does for them. The service runs after an answer that says so.
    fn answers(&self, action: &str, (status, code, retry): (&str, &str, &str)) {
        let line = json!({
            "schema_version": 4, "request_id": "__ID__", "seq": 3, "type": "result",
            "action": action, "status": status, "code": code,
            "message": format!("Core says {code}"), "data": {},
            "completed_steps": ["preflight"], "retry": retry,
        });
        let exit = match (status, code) {
            (_, "invalid_request") => 2,
            ("completed", _) => 0,
            ("failed", _) => 1,
            _ => 3,
        };
        self.write(action, &line.to_string(), exit);
        if code == "service_running" {
            std::fs::write(self.dir.path().join(format!("{action}.starts")), "").unwrap();
        }
    }

    fn write(&self, action: &str, line: &str, exit: i32) {
        let file = |kind: &str| self.dir.path().join(format!("{action}.{kind}"));
        std::fs::write(file("answer"), line).unwrap();
        std::fs::write(file("exit"), exit.to_string()).unwrap();
    }

    /// The requests setup was given, in order.
    fn sent(&self) -> Vec<Value> {
        std::fs::read_to_string(self.dir.path().join("sent"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

const RUNNING: (&str, &str, &str) = ("completed", "service_running", "none");

#[test]
fn a_saved_profile_has_core_start_its_service_and_is_then_looked_up_by_its_id() {
    let core = Fake::new();
    core.answers("start_service", RUNNING);
    // The service answers, and its list no longer has the profile.
    assert_eq!(
        resume_profile(&core.probe, &mut Default::default(), SAVED),
        Ok(Resume::Gone)
    );
    let sent = core.sent();
    assert_eq!(
        sent,
        [json!({
            "schema_version": 4, "request_id": sent[0]["request_id"], "action": "start_service",
        })]
    );
}

#[test]
fn a_failed_profiles_own_reason_goes_before_setups() {
    let reason = "Its database was made by a newer version.";
    let failed = json!({
        "state": "failed", "protocol_version": 2, "profile_id": SAVED,
        "display_name": "Work", "reason": reason,
    });
    // Setup stopped, or started a service that can't serve the profile.
    for answer in [("failed", "setup_failed", "same_request"), RUNNING] {
        let core = Fake::new();
        std::fs::write(core.dir.path().join("shown"), failed.to_string()).unwrap();
        core.answers("start_service", answer);
        assert_eq!(
            resume_profile(&core.probe, &mut Default::default(), SAVED),
            Err(Service::Unserved(reason.into())),
            "{answer:?}"
        );
    }
}

#[test]
fn an_older_core_is_not_sent_start_service_and_keeps_any_pending_request() {
    let core = Fake::new();
    core.version("agent-interface 0.5.8\n");
    let expected = profile_picker::core_too_old("0.5.8", &core.dir.path().join("agent-interface"));

    let mut fresh: Kept = None;
    assert_eq!(
        resume_profile(&core.probe, &mut fresh, SAVED),
        Err(Service::Unserved(expected.clone()))
    );
    assert_eq!(fresh, None);
    assert!(core.sent().is_empty());

    let saved = Some((Action::Start, "019a8f3e7c2b7d4e9a1f2b3c4d5e6f74".into()));
    let mut kept = saved.clone();
    assert_eq!(
        resume_profile(&core.probe, &mut kept, SAVED),
        Err(Service::Unserved(expected.clone()))
    );
    assert_eq!(kept, saved);
    assert!(core.sent().is_empty());

    let carried = super::super::joined::carry_on(&core.probe, &mut kept, Some(SAVED), true);
    assert_eq!(carried.err(), Some((Service::Unserved(expected), true)));
    assert_eq!(kept, saved);
    assert!(core.sent().is_empty());
}

#[test]
fn an_unreadable_version_still_sends_start_service() {
    let core = Fake::new();
    core.version("agent-interface unknown\n");
    core.answers("start_service", RUNNING);
    assert_eq!(
        resume_profile(&core.probe, &mut Default::default(), SAVED),
        Ok(Resume::Gone)
    );
    assert_eq!(core.sent().len(), 1);
}

#[test]
fn what_stops_the_service_is_said_and_try_again_sends_what_core_allows() {
    for (answer, same) in [
        (("action_required", "runtime_missing", "same_request"), true),
        (
            ("action_required", "service_unavailable", "same_request"),
            true,
        ),
        (("action_required", "outcome_unknown", "same_request"), true),
        (("failed", "setup_failed", "same_request"), true),
        (("failed", "installation_conflict", "same_request"), true),
        (("failed", "installation_conflict", "new_request"), false),
        (("failed", "installation_conflict", "none"), false),
        (("failed", "operator_required", "none"), false),
        // This Core knows the request and refuses it.
        (("failed", "invalid_request", "new_request"), false),
    ] {
        let core = Fake::new();
        core.answers("start_service", answer);
        let mut kept = Default::default();
        assert_eq!(
            resume_profile(&core.probe, &mut kept, SAVED),
            Err(Service::Failed(format!(
                "Agent Interface Core's setup stopped: Core says {}",
                answer.1
            )))
        );
        // Try again, with what stopped it out of the way.
        core.answers("start_service", RUNNING);
        assert_eq!(
            resume_profile(&core.probe, &mut kept, SAVED),
            Ok(Resume::Gone)
        );
        let sent = core.sent();
        assert_eq!(sent.len(), 2, "{answer:?}: {sent:?}");
        assert!(sent.iter().all(|sent| sent["action"] == "start_service"));
        assert_eq!(
            sent[0]["request_id"] == sent[1]["request_id"],
            same,
            "{answer:?}"
        );
    }
}

#[test]
fn a_start_without_a_readable_answer_is_said_and_sent_again_alone() {
    let mismatched = json!({
        "schema_version": 4, "request_id": "__ID__", "seq": 1, "type": "result",
        "action": "validate", "status": "failed", "code": "invalid_request",
        "message": "unknown variant", "data": {}, "completed_steps": [], "retry": "new_request",
    })
    .to_string();
    // Nothing printed, or a mismatched-action reply.
    for (body, exit) in [("", 1), (mismatched.as_str(), 2)] {
        let core = Fake::new();
        core.write("start_service", body, exit);
        let mut kept = Default::default();
        assert_eq!(
            resume_profile(&core.probe, &mut kept, SAVED),
            Err(Service::Failed(
                "Agent Interface Core's setup did not report a result.".into()
            ))
        );
        core.answers("start_service", RUNNING);
        assert_eq!(
            resume_profile(&core.probe, &mut kept, SAVED),
            Ok(Resume::Gone)
        );
        let sent = core.sent();
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert_eq!(sent[1], sent[0]);
        assert_eq!(sent[0]["action"], "start_service");
    }
}
