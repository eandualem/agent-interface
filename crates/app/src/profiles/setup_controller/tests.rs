use super::*;
use crate::profiles::tests::{Stub, answer, first_agent, ready, request};
use serde_json::Value;
use std::{fs, ops::Deref, os::unix::fs::PermissionsExt};

/// The profile requests are for, and two others.
const PROFILE: &str = "0a1b2c3d4e5f";
const OTHER: &str = "0a1b2c3d4e60";
const THIRD: &str = "0a1b2c3d4e61";
fn id() -> String {
    request(1)
}
fn intent() -> Prepared {
    intent_for(1, PROFILE)
}
fn intent_for(n: u8, profile: &str) -> Prepared {
    first_agent(&request(n), profile, "guide")
}
fn named(n: u8, name: &str) -> Prepared {
    first_agent(&request(n), PROFILE, name)
}
struct Fixture(Stub);
impl Deref for Fixture {
    type Target = Stub;
    fn deref(&self) -> &Stub {
        &self.0
    }
}
impl Fixture {
    fn new(extra: &str) -> Self {
        Self(Stub::new(&format!(
            r#"case "$(/bin/cat "$3")" in
  *'"action":"cancel_first_agent"'*) action=cancel;;
  *) action=first;;
esac
printf '%s\n' "$action" >> "$ROOT/calls"
/bin/cat "$3" >> "$ROOT/bodies"; printf '\n' >> "$ROOT/bodies"
{extra}
/bin/cat "$ROOT/$action.reply"
code=$(/bin/cat "$ROOT/$action.exit")
exit "$code""#
        )))
    }
    fn controller(&self) -> Controller {
        Controller::new(journal::Journal::open(&self.journal).unwrap(), &self.client)
    }
    fn reply(&self, action: Action, value: &Value, exit: u8) {
        self.raw(action, &serde_json::to_vec(value).unwrap(), exit);
    }
    fn raw(&self, action: Action, bytes: &[u8], exit: u8) {
        let name = match action {
            Action::FirstAgent => "first",
            Action::CancelFirstAgent => "cancel",
        };
        fs::write(self.root.path().join(format!("{name}.reply")), bytes).unwrap();
        fs::write(
            self.root.path().join(format!("{name}.exit")),
            exit.to_string(),
        )
        .unwrap();
    }
    fn needs_action(&self, retry: &str) {
        let result = answer(
            &id(),
            "first_agent",
            "action_required",
            "action_needed",
            retry,
        );
        self.reply(Action::FirstAgent, &result, 3);
    }
}

#[test]
fn saved_intent_executes_nothing_and_first_submission_is_claimed_once() {
    let fixture = Fixture::new("");
    let controller = fixture.controller();
    let snapshot = controller.enqueue(intent()).unwrap();
    assert_eq!(controller.ids().unwrap(), vec![snapshot.key.clone()]);
    assert_eq!(snapshot.phase, Phase::Prepared);
    assert_eq!(snapshot.key, Controller::key(&id()));
    assert_eq!(controller.read(&snapshot.key).unwrap(), snapshot);
    assert_eq!(
        controller.enqueue(intent()),
        Err(Error::Storage(journal::Error::Conflict))
    );
    assert_eq!(
        controller.retry(&snapshot.key, &|| true, |_| {}),
        Err(Error::WrongPhase)
    );
    assert_eq!(
        controller.cancel(&snapshot.key, &|| true, |_| {}),
        Err(Error::WrongPhase)
    );
    assert_eq!(
        controller.submit(&snapshot.key, &|| false, |_| {}),
        Err(Error::Client(super::super::Error::Cancelled))
    );
    assert_eq!(fixture.calls(), "");
    assert_eq!(controller.read(&snapshot.key).unwrap(), snapshot);
    fixture.needs_action("same_request");
    assert_eq!(
        controller
            .submit(&snapshot.key, &|| true, |_| {})
            .unwrap()
            .status,
        "action_required"
    );
    assert_eq!(
        controller.submit(&snapshot.key, &|| true, |_| {}),
        Err(Error::WrongPhase)
    );
    assert_eq!(fixture.calls(), "first\n");
}

#[test]
fn a_storage_failure_withholds_readiness_even_after_matching_process_exit() {
    let fixture = Fixture::new("/bin/chmod 755 \"$ROOT/journal\"");
    fixture.reply(Action::FirstAgent, &ready(&id()), 0);
    let controller = fixture.controller();
    let key = controller.enqueue(intent()).unwrap().key;
    assert_eq!(
        controller.submit(&key, &|| true, |_| {}),
        Err(Error::Storage(journal::Error::Unsafe))
    );
    fs::set_permissions(&fixture.journal, fs::Permissions::from_mode(0o700)).unwrap();
    let snapshot = fixture.controller().read(&key).unwrap();
    assert_eq!(snapshot.phase, Phase::Submitted);
    assert!(snapshot.first_result.is_none());
    assert_eq!(fixture.calls(), "first\n");
}

#[test]
fn admission_blocks_the_profile_s_other_requests_and_never_ignores_invalid_records() {
    let fixture = Fixture::new("");
    let controller = fixture.controller();
    let original = controller.enqueue(intent()).unwrap();
    assert_eq!(original.agent_name, "guide");
    assert_eq!(
        controller.enqueue(intent_for(3, PROFILE)),
        Err(Error::Pending)
    );
    // Under another name too: an open request may still make the profile's
    // first agent. Another profile is free.
    assert_eq!(controller.enqueue(named(4, "second")), Err(Error::Pending));
    controller.enqueue(intent_for(5, OTHER)).unwrap();
    assert_eq!(
        controller
            .pending(&original.profile_id, &|| true)
            .unwrap()
            .len(),
        1
    );
    let journal = journal::Journal::open(&fixture.journal).unwrap();
    journal
        .save("00000000000000000000000000000000", None, b"malformed")
        .unwrap();
    assert_eq!(
        controller.enqueue(intent_for(6, THIRD)),
        Err(Error::Invalid)
    );
    // Only the damaged record can be forgotten without a revision.
    assert_eq!(
        controller.forget(&original.key, None),
        Err(Error::WrongPhase)
    );
    controller
        .forget("00000000000000000000000000000000", None)
        .unwrap();
    controller.enqueue(intent_for(6, THIRD)).unwrap();
    assert_eq!(fixture.calls(), "");
}

#[test]
fn an_outcome_of_another_schema_under_this_request_fails_closed() {
    let fixture = Fixture::new("");
    let controller = fixture.controller();
    let key = controller.enqueue(intent()).unwrap().key;
    fixture.reply(Action::FirstAgent, &ready(&id()), 0);
    controller.submit(&key, &|| true, |_| {}).unwrap();
    let journal = journal::Journal::open(&fixture.journal).unwrap();
    let record = journal.read(&key).unwrap().unwrap();
    let mut envelope: Envelope = serde_json::from_slice(record.payload()).unwrap();
    let first = envelope.first.as_ref().unwrap();
    let mut outcome: Value = serde_json::from_str(first).unwrap();
    let mut result: Value = serde_json::from_str(outcome["result"].as_str().unwrap()).unwrap();
    result["schema_version"] = 5.into();
    outcome["result"] = result.to_string().into();
    envelope.first = Some(outcome.to_string());
    journal
        .save(
            &key,
            Some(record.revision()),
            &serde_json::to_vec(&envelope).unwrap(),
        )
        .unwrap();
    assert_eq!(controller.read(&key), Err(Error::Invalid));
}

#[test]
fn schema_3_records_are_skipped_by_scans_and_can_be_forgotten() {
    let fixture = Fixture::new("");
    let controller = fixture.controller();

    // Save a completed record and an uncompleted record, then rewrite both to schema 3.
    let done_key = controller.enqueue(intent_for(1, PROFILE)).unwrap().key;
    fixture.reply(Action::FirstAgent, &ready(&request(1)), 0);
    controller.submit(&done_key, &|| true, |_| {}).unwrap();
    let open_key = controller.enqueue(intent_for(2, OTHER)).unwrap().key;

    let journal = journal::Journal::open(&fixture.journal).unwrap();
    let rewrite_schema = |key: &str, fields: &[&str], version: u32| {
        let record = journal.read(key).unwrap().unwrap();
        let mut envelope: Envelope = serde_json::from_slice(record.payload()).unwrap();
        let mut capsule: Value = serde_json::from_str(&envelope.capsule).unwrap();
        let mut checkpoint: Value =
            serde_json::from_str(capsule["state"].as_str().unwrap()).unwrap();
        for field in fields {
            let mut body: Value =
                serde_json::from_str(checkpoint[*field].as_str().unwrap()).unwrap();
            body["schema_version"] = version.into();
            checkpoint[*field] = body.to_string().into();
        }
        capsule["state"] = checkpoint.to_string().into();
        envelope.capsule = capsule.to_string();
        if let Some(first) = &envelope.first {
            let mut outcome: Value = serde_json::from_str(first).unwrap();
            let mut result: Value =
                serde_json::from_str(outcome["result"].as_str().unwrap()).unwrap();
            result["schema_version"] = version.into();
            outcome["result"] = result.to_string().into();
            envelope.first = Some(outcome.to_string());
        }
        journal
            .save(
                key,
                Some(record.revision()),
                &serde_json::to_vec(&envelope).unwrap(),
            )
            .unwrap();
    };
    rewrite_schema(&done_key, &["first", "cancel"], 3);
    rewrite_schema(&open_key, &["first", "cancel"], 3);

    // Schema-3 records stay unreadable/unreplayable with zero CLI calls, while
    // pending() and enqueue() skip them without forgetting anything.
    let calls_before = fixture.calls();
    assert_eq!(controller.read(&done_key), Err(Error::Invalid));
    assert_eq!(controller.read(&open_key), Err(Error::Invalid));
    assert_eq!(
        controller.submit(&open_key, &|| true, |_| {}),
        Err(Error::Invalid)
    );
    assert_eq!(
        controller.retry(&done_key, &|| true, |_| {}),
        Err(Error::Invalid)
    );
    assert!(controller.pending(PROFILE, &|| true).unwrap().is_empty());
    assert!(controller.pending(OTHER, &|| true).unwrap().is_empty());
    assert!(controller.pending(THIRD, &|| true).unwrap().is_empty());

    let p1_key = controller.enqueue(intent_for(3, PROFILE)).unwrap().key;
    let p2_key = controller.enqueue(intent_for(4, OTHER)).unwrap().key;
    let p3_key = controller.enqueue(intent_for(5, THIRD)).unwrap().key;
    assert_eq!(controller.pending(PROFILE, &|| true).unwrap().len(), 1);
    assert_eq!(controller.pending(OTHER, &|| true).unwrap().len(), 1);
    assert_eq!(controller.pending(THIRD, &|| true).unwrap().len(), 1);
    assert_eq!(fixture.calls(), calls_before);

    // Forgetting schema-3 records without a revision still works.
    controller.forget(&done_key, None).unwrap();
    controller.forget(&open_key, None).unwrap();
    assert_eq!(controller.read(&done_key), Err(Error::Missing));
    assert_eq!(controller.read(&open_key), Err(Error::Missing));
    assert!(controller.read(&p1_key).is_ok());
    assert!(controller.read(&p2_key).is_ok());
    assert!(controller.read(&p3_key).is_ok());

    // Mixed-schema, newer-schema, and damaged records still fail closed on both
    // pending() and enqueue().
    rewrite_schema(&p3_key, &["first"], 3);
    assert_eq!(controller.pending(PROFILE, &|| true), Err(Error::Invalid));
    assert_eq!(
        controller.enqueue(intent_for(6, THIRD)),
        Err(Error::Invalid)
    );

    rewrite_schema(&p3_key, &["first", "cancel"], 5);
    assert_eq!(controller.pending(PROFILE, &|| true), Err(Error::Invalid));
    assert_eq!(
        controller.enqueue(intent_for(6, THIRD)),
        Err(Error::Invalid)
    );
    controller.forget(&p3_key, None).unwrap();

    journal
        .save("00000000000000000000000000000000", None, b"damaged")
        .unwrap();
    assert_eq!(controller.pending(PROFILE, &|| true), Err(Error::Invalid));
    assert_eq!(
        controller.enqueue(intent_for(6, THIRD)),
        Err(Error::Invalid)
    );
    assert_eq!(fixture.calls(), calls_before);
}
