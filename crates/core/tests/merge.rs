//! Shared-layout merge cases: each gives the expected result or a conflict.

use agent_interface_core::merge::{LayoutConflict, merge_shared_layout};
use serde_json::{Value, json};

#[test]
fn shared_merges_give_the_expected_results() {
    let fixtures: Value = serde_json::from_str(include_str!("merge_cases.json")).unwrap();
    let default_base = &fixtures["base"];
    for case in fixtures["cases"].as_array().unwrap() {
        let base = case.get("base").unwrap_or(default_base);
        let actual = merge_shared_layout(base, &case["mine"], &case["latest"]);
        if case["conflict"].as_bool().unwrap() {
            assert!(actual.is_err(), "{}", case["name"]);
        } else {
            assert_eq!(actual.unwrap(), case["expected"], "{}", case["name"]);
        }
    }
}

fn binding_fixture(profile_id: Option<Value>, cwd: &str, tab_name: &str) -> Value {
    let mut workspace = json!({
        "id": "000000000001",
        "name": "One",
        "selected": "00000000000a",
        "tabs": [{
            "focus": "00000000000b",
            "id": "00000000000a",
            "name": tab_name,
            "tree": {"agent": null, "cwd": cwd, "id": "00000000000b"}
        }]
    });
    if let Some(binding) = profile_id {
        workspace
            .as_object_mut()
            .unwrap()
            .insert("profile_id".into(), binding);
    }
    json!({
        "focus": false,
        "selected": "000000000001",
        "version": 2,
        "workspaces": [workspace]
    })
}

#[test]
fn binding_check_treats_missing_and_null_profile_id_as_equal() {
    let base = binding_fixture(None, "/tmp", "Tab");
    let mine = binding_fixture(Some(Value::Null), "/tmp", "Tab");
    let latest = binding_fixture(None, "/var/tmp", "Tab");
    let merged = merge_shared_layout(&base, &mine, &latest).unwrap();
    assert_eq!(
        merged["workspaces"][0]["tabs"][0]["tree"]["cwd"],
        json!("/var/tmp")
    );
    assert_eq!(
        merged["workspaces"][0].get("profile_id"),
        Some(&Value::Null)
    );
}

#[test]
fn binding_check_rejects_rebind_against_concurrent_pane_edit_in_either_direction() {
    let base = binding_fixture(None, "/tmp", "Tab");
    let rebound = binding_fixture(Some(json!("aabbccddeeff")), "/tmp", "Tab");
    let edited = binding_fixture(None, "/var/tmp", "Tab");
    assert_eq!(
        merge_shared_layout(&base, &edited, &rebound),
        Err(LayoutConflict)
    );
    assert_eq!(
        merge_shared_layout(&base, &rebound, &edited),
        Err(LayoutConflict)
    );

    // Renaming a tab without altering pane trees still merges with a rebind.
    let renamed = binding_fixture(None, "/tmp", "Renamed");
    let merged = merge_shared_layout(&base, &renamed, &rebound).unwrap();
    assert_eq!(merged["workspaces"][0]["profile_id"], json!("aabbccddeeff"));
    assert_eq!(merged["workspaces"][0]["tabs"][0]["name"], json!("Renamed"));
}

#[test]
fn binding_check_uses_first_matching_workspace_entry() {
    let base = binding_fixture(None, "/tmp", "Tab");
    let latest = binding_fixture(None, "/var/tmp", "Tab");
    let mut mine = binding_fixture(Some(json!("aabbccddeeff")), "/tmp", "Tab");
    let duplicate = binding_fixture(None, "/tmp", "Tab")["workspaces"][0].clone();
    mine["workspaces"].as_array_mut().unwrap().push(duplicate);
    assert_eq!(
        merge_shared_layout(&base, &mine, &latest),
        Err(LayoutConflict)
    );
}
