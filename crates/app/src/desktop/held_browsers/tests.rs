use super::Held;
use agent_interface_roster::profiles::browsers::Browser;
use serde_json::{Value, json};

const HELD: &str =
    include_str!("../../../../roster/src/profiles/browsers/fixtures/browser-default-held.json");

/// A browser on another machine is told by that machine's name, or by the
/// start of its ID while the service gives no name.
#[test]
fn a_hold_elsewhere_names_its_machine_even_without_a_name() {
    let held: Value = serde_json::from_str(HELD).unwrap();
    let machine = held["browser"]["machine"].as_str().unwrap();
    let elsewhere = |name: Value, local: &str| {
        let mut browser = held["browser"].clone();
        browser["machine_name"] = name;
        let browser: Browser = serde_json::from_value(browser).unwrap();
        Held::of(browser, local)
            .expect("an agent holds it")
            .elsewhere
    };
    assert_eq!(elsewhere(json!("laptop"), machine), None);
    assert_eq!(
        elsewhere(json!("laptop"), "another").as_deref(),
        Some("laptop")
    );
    assert_eq!(
        elsewhere(Value::Null, "another").as_deref(),
        Some(&machine[..8])
    );
}
