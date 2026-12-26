//! A member's detail must distinguish absence, uncertainty and removal.
use super::*;

#[test]
fn from_swarm_access_keeps_ending_even_when_the_machine_is_away() {
    let read =
        |field: &Value| AgentAccess::deserialize(json!({"from_swarm_access":field})).unwrap();
    let mut field = json!({
        "agent":"lead", "development_access":true,
        "grants":[{"kind":"repository","repo":"example/handbook","access":"read_issues"}]
    });
    let known = read(&field);
    field["unknown"] = json!("The machine is away.");
    let away = read(&field);
    assert_ne!(known, away);
    field["grants"][0]["ending"] = json!(true);
    assert_ne!(away, read(&field));
    field.as_object_mut().unwrap().remove("unknown");
    assert_ne!(known, read(&field));
}

#[test]
fn from_swarm_access_unreadable_is_distinct_from_absent() {
    let absent = AgentAccess::deserialize(json!({})).unwrap();
    for field in [
        Value::Null,
        json!({"agent":"lead","development_access":false,"grants":[{}]}),
    ] {
        let broken = AgentAccess::deserialize(json!({"from_swarm_access":field})).unwrap();
        assert_ne!(absent, broken);
    }
}
