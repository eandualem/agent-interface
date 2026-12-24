//! How an agent's Swarm access stands in its running swarms: read entry by
//! entry, and what is still there never forgotten for want of an answer.
use super::{swarm_access::connect, *};
use crate::profiles::access::{
    AgentAccess, Grant,
    swarm_states::{Known, State, SwarmState, SwarmStates},
};

/// The agent's own record with `swarms` as its list, or without one.
fn record(swarms: Option<Value>) -> Value {
    let mut record: Value = serde_json::from_str(include_str!(
        "../access/fixtures/agent-access-swarm-access.json"
    ))
    .unwrap();
    if let Some(swarms) = swarms {
        record["swarms"] = swarms;
    }
    record
}

fn states(swarms: Option<Value>) -> SwarmStates {
    let access: AgentAccess = serde_json::from_value(record(swarms)).unwrap();
    // Whatever the list is, the rest of the record can be written.
    assert!(access.writable() && access.swarm_access.is_some());
    access.swarm_states
}

/// Each swarm's name and state, a missing name as "?".
fn shown(states: &SwarmStates) -> Vec<(&str, State)> {
    let swarms = states.swarms.iter();
    swarms
        .map(|swarm| (swarm.swarm.as_deref().unwrap_or("?"), swarm.state))
        .collect()
}

#[test]
fn a_record_carries_each_running_swarm_with_what_it_still_has() {
    let list: Value =
        serde_json::from_str(include_str!("../access/fixtures/swarm-states.json")).unwrap();
    let (_dir, c, server) = connect("swarm_access_live", vec![(200, record(Some(list)))]);
    assert!(c.swarm_access_live_listed() && !c.swarm_access_listed());
    let states = c.agent_access("lead").unwrap().swarm_states;
    server.join().unwrap();
    assert_eq!(states.known, Known::Read);
    assert_eq!(
        shown(&states),
        [
            ("web", State::HasIt),
            ("app", State::Waiting),
            ("docs", State::Ending),
            ("site", State::Refused),
            ("lab", State::Unknown),
            ("tools", State::Partly),
        ]
    );
    let docs = &states.swarms[2];
    assert_eq!((docs.members, docs.members_with_it), (Some(5), Some(2)));
    let still = docs.still_have.as_ref().unwrap();
    assert!(still.development_access);
    assert!(matches!(
        still.grants[0].grant(),
        Grant::Folder { path, .. } if path == "/home/user/work/docs"
    ));
    assert_eq!(
        states.swarms[4].reason.as_deref(),
        Some("desk did not answer")
    );
}

#[test]
fn an_entry_that_cannot_be_read_stays_and_costs_the_others_nothing() {
    let read = states(Some(json!([
        7,
        {"swarm": "a", "state": "resting", "members": "many", "reason": " "},
        {"swarm": ["b"], "state": "has_it"},
        {"swarm": "c", "state": "ending", "members": 2, "still_have": {"grants": []}},
        {"swarm": "d", "state": "has_it"},
    ])));
    assert_eq!(read.known, Known::Read);
    assert_eq!(
        shown(&read),
        [
            ("?", State::Unknown),
            ("a", State::Unknown),
            ("?", State::Unknown),
            ("c", State::Ending),
            ("d", State::HasIt),
        ]
    );
    assert_eq!(
        (read.swarms[1].members, &read.swarms[1].reason),
        (None, &None)
    );
    // What it still has can't be told, but that it does can.
    assert_eq!(read.swarms[3].still_have, None);
    // One grant this version can't read hides neither itself nor the others.
    let grants = json!([
        {"kind": "calendar", "calendar": "team"},
        {"kind": "folder", "entry": "folder", "path": "/work/docs", "access": "read",
         "external_read_only": false},
    ]);
    let ending = states(Some(json!([{
        "swarm": "c", "state": "ending",
        "still_have": {"development_access": false, "grants": grants}
    }])));
    let still = ending.swarms[0].still_have.as_ref().unwrap();
    assert!(!still.grants[0].grant().readable() && still.grants[1].grant().readable());

    // No list at all is not an empty one.
    for list in [None, Some(Value::Null), Some(json!({"swarm": "a"}))] {
        assert_eq!(states(list), SwarmStates::default());
    }
    assert_eq!(states(Some(json!([]))).known, Known::Read);
}

#[test]
fn what_a_swarm_still_has_goes_only_once_something_certain_is_read() {
    let ending = json!({
        "swarm": "docs", "state": "ending", "members": 5, "members_with_it": 2,
        "still_have": {"development_access": true, "grants": []}, "reason": "a member is busy"
    });
    let before = states(Some(json!([ending])));
    let docs = |state: &str| json!({"swarm": "docs", "state": state, "reason": "Core's words"});
    let other = json!({"swarm": "web", "state": "has_it"});
    let still = |read: Option<Value>| -> Option<SwarmState> {
        let now = before.clone().after(states(read)).swarms;
        now.into_iter().find(|swarm| swarm.state == State::Ending)
    };

    for certain in [
        json!([docs("has_it")]),
        json!([docs("waiting")]),
        json!([docs("partly")]),
        json!([docs("refused")]),
        json!([other]),
        json!([]),
    ] {
        assert_eq!(still(Some(certain.clone())), None, "{certain}");
    }

    let kept = before.swarms[0].clone();
    for uncertain in [
        None,
        Some(json!("none")),
        Some(json!([other, 7])),
        Some(json!([{"swarm": "docs", "state": "unknown"}])),
    ] {
        assert_eq!(
            still(uncertain.clone()),
            Some(kept.clone()),
            "{uncertain:?}"
        );
    }
    // With what Core says now, if it says why.
    let now = still(Some(json!([docs("resting")]))).unwrap();
    assert_eq!(now.reason.as_deref(), Some("Core's words"));
    assert_eq!((now.still_have, now.members), (kept.still_have, Some(5)));

    // Which swarm it is needn't be told for that.
    let nameless = |state: &str| states(Some(json!([{"state": state}])));
    assert_eq!(
        shown(&nameless("ending").after(nameless("has_it"))),
        [("?", State::Ending)]
    );

    // It stays one line however often nothing certain is read.
    let mut states_now = before;
    for _ in 0..3 {
        states_now = states_now.after(states(Some(json!([7, docs("unknown")]))));
    }
    assert_eq!(
        shown(&states_now),
        [("?", State::Unknown), ("docs", State::Ending)]
    );
}

#[test]
fn without_a_list_only_what_a_swarm_still_has_stays_known_until_one_is_read() {
    let list: Value =
        serde_json::from_str(include_str!("../access/fixtures/swarm-states.json")).unwrap();
    let read = states(Some(list));
    let doubted = read.clone().after(SwarmStates::default());
    assert_eq!(doubted.known, Known::InDoubt);
    assert_eq!(
        shown(&doubted),
        [
            ("web", State::Unknown),
            ("app", State::Unknown),
            ("docs", State::Ending),
            ("site", State::Unknown),
            ("lab", State::Unknown),
            ("tools", State::Unknown),
        ]
    );
    // With its counts and what it is; of the others only the name is left.
    assert_eq!(doubted.swarms[2], read.swarms[2]);
    let site = SwarmState {
        swarm: Some("site".into()),
        ..Default::default()
    };
    assert_eq!(doubted.swarms[3], site);
    assert_eq!(doubted.after(read.clone()), read);
    // That none runs is in doubt too.
    let none = states(Some(json!([]))).after(SwarmStates::default());
    assert_eq!((none.known, none.swarms.len()), (Known::InDoubt, 0));
}
