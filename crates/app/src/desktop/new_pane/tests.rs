//! Unit tests for the new-pane chooser.

use super::*;

#[test]
fn same_name_replacement_cannot_inherit_displayed_agent_selection() {
    let (_dir, connection) = crate::roster::content::tests::provider_joined("a");
    let origin = Origin::Bound(connection);
    let mut member = Member {
        name: "worker".into(),
        registration_id: Some("1234567890abcdef1234567890abcdef".into()),
        ..Member::default()
    };
    let original = origin.agent_view(&member).unwrap();
    let key = row_key(&Row::Pick(original.clone()));
    member.registration_id = Some("abcdef1234567890abcdef1234567890".into());
    let replacement = origin.agent_view(&member).unwrap();
    assert!(
        numbered_row(
            std::slice::from_ref(&key),
            1,
            vec![Row::Pick(replacement.clone())]
        )
        .is_none()
    );
    let mut selected = Some(key);
    let mut disarmed = false;
    reconcile_selection(
        &[Row::Pick(replacement)],
        &mut selected,
        &mut disarmed,
        false,
        |_| true,
    );
    assert!(selected.is_none() && disarmed);
    member.registration_id = None;
    assert!(origin.agent_view(&member).is_none());
    member.registration_id = Some("invalid".into());
    assert!(origin.agent_view(&member).is_none());
    // A registration a profile accepts still opens no agent view without one.
    member.registration_id = Some("abcdef1234567890abcdef1234567890".into());
    assert!(origin.agent_view(&member).is_some());
    assert!(
        Origin::Standalone { socket: None }
            .agent_view(&member)
            .is_none()
    );
}
