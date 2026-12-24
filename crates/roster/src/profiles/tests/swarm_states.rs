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
        record["swarm_access"]["swarms"] = swarms;
    }
    record
}

fn states(swarms: Option<Value>) -> SwarmStates {
    let access: AgentAccess = serde_json::from_value(record(swarms)).unwrap();
    // Whatever the list is, the setting is read and the record can be written.
    assert!(access.writable() && access.swarm_access.is_some());
    access.swarm_states
}

/// A swarm in each state.
fn each_state() -> SwarmStates {
    let list = include_str!("../access/fixtures/swarm-states.json");
    states(Some(serde_json::from_str(list).unwrap()))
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
    let mut sent = record(None);
    sent["swarm_access"] =
        serde_json::from_str(include_str!("../access/fixtures/swarm-access-running.json")).unwrap();
    let (_dir, c, server) = connect("swarm_access_running_v1", vec![(200, sent)]);
    assert!(c.swarm_access_running_listed() && !c.swarm_access_listed());
    let access = c.agent_access("lead").unwrap();
    server.join().unwrap();
    assert!(access.writable());
    let setting = access.swarm_access.unwrap();
    assert!(setting.development_access && setting.grants.len() == 1);

    let states = access.swarm_states;
    assert_eq!(states.known, Known::Read);
    assert_eq!(
        shown(&states),
        [
            ("checkout-fix", State::Ending),
            ("docs-pass", State::HasIt),
            ("remote-build", State::Ending),
            ("spring-cleaning", State::Unknown),
            ("weekly-report", State::Waiting),
        ]
    );
    let fix = &states.swarms[0];
    assert_eq!((fix.members, fix.members_with_access), (Some(4), Some(4)));
    let still = fix.still_has.as_ref().unwrap();
    assert_eq!((still.development_access, still.members), (false, Some(1)));
    assert!(matches!(
        still.grants[0].grant(),
        Grant::Folder { path, .. } if path == "/work/handbook"
    ));
    let older = &states.swarms[3];
    assert!(older.older_copies && older.still_has.is_some() && !fix.older_copies);
    assert_eq!(states.swarms[1].reason, None);
}

#[test]
fn the_setting_and_the_list_do_not_cost_each_other() {
    let list = json!([{"swarm": "docs", "state": "ending"}]);
    for (part, unreadable) in [("development_access", json!("yes")), ("grants", json!({}))] {
        let mut sent = record(Some(list.clone()));
        sent["swarm_access"][part] = unreadable;
        let access: AgentAccess = serde_json::from_value(sent).unwrap();
        assert_eq!(access.swarm_access, None);
        assert_eq!(shown(&access.swarm_states), [("docs", State::Ending)]);
    }
    // No list at all is not an empty one. The setting is read beside each.
    for list in [None, Some(Value::Null), Some(json!({"swarm": "a"}))] {
        assert_eq!(states(list), SwarmStates::default());
    }
    assert_eq!(states(Some(json!([]))).known, Known::Read);
}

#[test]
fn an_entry_that_cannot_be_read_stays_and_costs_the_others_nothing() {
    let read = states(Some(json!([
        7,
        {"swarm": "a", "state": "resting", "members": "many", "reason": " "},
        {"swarm": ["b"], "state": "has_it"},
        {"swarm": "c", "state": "ending", "members": 2, "still_has": {"grants": []}},
        {"swarm": "d", "state": "has_it", "older_copies": "some"},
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
    let a = &read.swarms[1];
    assert_eq!((a.members, &a.reason), (None, &None));
    // What it still has can't be told, but that it does can.
    assert_eq!(read.swarms[3].still_has, None);
    // One grant this version can't read hides neither itself nor the others.
    let grants = json!([
        {"kind": "calendar", "calendar": "team"},
        {"kind": "folder", "entry": "folder", "path": "/work/docs", "access": "read"},
    ]);
    let ending = states(Some(json!([{
        "swarm": "c", "state": "ending",
        "still_has": {"development_access": false, "grants": grants}
    }])));
    let still = ending.swarms[0].still_has.as_ref().unwrap();
    assert!(!still.grants[0].grant().readable() && still.grants[1].grant().readable());
}

#[test]
fn an_entry_counts_as_it_is_and_only_what_it_leaves_unknown_is_carried_on() {
    let has = |path: &str| {
        json!({"development_access": false, "members": 2, "grants": [
        {"kind": "folder", "path": path, "access": "read"}]})
    };
    let before = states(Some(json!([
        {"swarm": "docs", "state": "ending", "members": 5, "still_has": has("/work/docs")}
    ])));
    let now = |read: Value| before.clone().after(states(Some(read)));

    // Core's word that nothing is known to be ending any more is believed.
    let unknown = json!({"swarm": "docs", "state": "unknown", "reason": "desk is away"});
    let docs = now(json!([unknown])).swarms.remove(0);
    assert_eq!(docs.state, State::Unknown);
    assert_eq!(docs.reason.as_deref(), Some("desk is away"));
    // Of those who had it, some may have lost it since.
    let mut still = before.swarms[0].still_has.clone().unwrap();
    assert_eq!(still.members.take(), Some(2));
    assert_eq!(docs.still_has, Some(still));
    // What it says itself of what may be there counts, and so on from there.
    let archive = json!([{"swarm": "docs", "state": "unknown", "still_has": has("/work/old")}]);
    let archived = now(archive.clone());
    assert_eq!(archived, states(Some(archive)));
    let after = archived.after(states(Some(json!([unknown]))));
    let still = after.swarms[0].still_has.as_ref().unwrap();
    assert!(matches!(
        still.grants[0].grant(),
        Grant::Folder { path, .. } if path == "/work/old"
    ));

    // Any other state says that nothing is left, and so does a whole list.
    for state in ["has_it", "waiting", "partly", "refused"] {
        let read = json!([{"swarm": "docs", "state": state}]);
        assert_eq!(now(read.clone()), states(Some(read)), "{state}");
    }
    assert!(now(json!([])).swarms.is_empty());
    let web = json!({"swarm": "web", "state": "has_it"});
    assert_eq!(shown(&now(json!([web]))), [("web", State::HasIt)]);
}

#[test]
fn what_may_still_be_there_stays_while_it_cannot_be_told_which_swarm_is_spoken_of() {
    let ending = json!([
        {"swarm": "docs", "state": "ending"},
        {"swarm": "lab", "state": "unknown"},
        {"swarm": "app", "state": "waiting"},
    ]);
    let part = json!([7, {"swarm": "web", "state": "has_it"}]);
    // It stays one line, however often such a list is read.
    let mut now = states(Some(ending));
    for _ in 0..3 {
        now = now.after(states(Some(part.clone())));
    }
    assert_eq!(
        shown(&now),
        [
            ("?", State::Unknown),
            ("web", State::HasIt),
            ("docs", State::Ending),
            ("lab", State::Unknown),
        ]
    );
    let nameless = |state: &str| states(Some(json!([{"state": state}])));
    assert_eq!(
        shown(&nameless("ending").after(nameless("has_it"))),
        [("?", State::Ending)]
    );
}

#[test]
fn without_a_list_only_what_may_still_be_there_stays_known_until_one_is_read() {
    let read = each_state();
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
    // As it was; of the others only the name is left.
    assert_eq!(doubted.swarms[2], read.swarms[2]);
    // That saving again helps is known only of what was just read.
    assert!(read.swarms[4].save_again && !read.swarms[1].save_again);
    let lab = SwarmState {
        save_again: false,
        ..read.swarms[4].clone()
    };
    assert_eq!(doubted.swarms[4], lab);
    let site = SwarmState {
        swarm: Some("site".into()),
        ..Default::default()
    };
    assert_eq!(doubted.swarms[3], site);
    assert_eq!(doubted.after(read.clone()), read);
    // What the setting never takes away is still so.
    let older = json!([{"swarm": "web", "state": "has_it", "members": 2, "older_copies": true}]);
    let doubted = states(Some(older)).after(SwarmStates::default());
    let web = SwarmState {
        swarm: Some("web".into()),
        older_copies: true,
        ..Default::default()
    };
    assert_eq!(doubted.swarms, [web]);
    // That none has anything is in doubt too.
    let none = states(Some(json!([]))).after(SwarmStates::default());
    assert_eq!((none.known, none.swarms.len()), (Known::InDoubt, 0));
}
