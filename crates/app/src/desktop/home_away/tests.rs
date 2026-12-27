use super::*;

fn paused(change: serde_json::Value) -> HomeAway {
    let refusal = include_str!(
        "../../../../roster/src/profiles/home_move/fixtures/error-home-moving-pause.json"
    );
    let refusal: serde_json::Value = serde_json::from_str(refusal).unwrap();
    let mut movement = refusal["detail"]["move"].clone();
    for (name, value) in change.as_object().unwrap() {
        movement[name] = value.clone();
    }
    HomeAway::Moving {
        message: "the profile's home is moving: try again in 30 s".into(),
        movement: serde_json::from_value(movement).unwrap(),
    }
}

#[test]
fn a_move_says_how_far_it_is_and_never_when_the_profile_is_back() {
    use serde_json::json;
    let ends = format!(
        "Copying ends by {} at the latest.",
        local_clock("2026-11-11T12:15:00Z")
    );
    let note = |change| words(&paused(change)).1;
    assert_eq!(note(json!({})), format!("4.9 GB of 4.9 GB copied. {ends}"));
    // A size not known yet is left out, and so is a time that can't be read.
    assert_eq!(note(json!({"bytes_total": null})), ends);
    let unread = json!({"bytes_total": null, "pause_ends_at": "soon"});
    assert_eq!(note(unread), "");
    // A phase of a later Core is moving, as the others.
    assert_eq!(
        words(&paused(json!({"phase": "sealing"}))).0,
        "This profile\u{2019}s home is moving to desktop."
    );
    assert_eq!(
        note(json!({"phase": "handing_over"})),
        "desktop is taking over."
    );
    // Handed over, this machine still follows: only Core's sentence is left.
    let (title, note) = words(&paused(json!({"phase": "done"})));
    assert_eq!(
        title,
        "This profile\u{2019}s home is moving to another machine."
    );
    assert_eq!(note, "The profile's home is moving: try again in 30 s");
    assert_eq!(line(&paused(json!({"phase": "done"}))), note);
    // Without even that, the line is not empty.
    let bare = HomeAway::Moving {
        message: String::new(),
        movement: None,
    };
    assert_eq!(line(&bare), title);
}
