//! The mouse in a Browser view, without a window.

use super::*;
use crate::agent_browser::stream::SHIFT;

#[test]
fn pointing_deduplicates_moves_and_tracks_pressed_drag_state() {
    let mut pointing = Pointing::default();

    let press = pointing.press((50.0, 60.0), Button::Left, 1);
    assert!(matches!(
        press,
        Some(Input::Pressed(Pointer { x, y, button: Button::Left, buttons, clicks: 1, .. }))
            if x == 50.0 && y == 60.0 && buttons == Button::Left.bit()
    ));

    // Identical coordinates are deduplicated.
    assert!(pointing.moved(Some((50.0, 60.0)), true, 0).is_empty());

    let drag = pointing.moved(Some((70.0, 80.0)), true, SHIFT);
    assert_eq!(drag.len(), 1);
    assert!(matches!(
        drag[0],
        Input::Moved(Pointer { x, y, button: Button::Left, modifiers, .. })
            if x == 70.0 && y == 80.0 && modifiers == SHIFT
    ));
}

#[test]
fn pointing_ignores_outside_drag_and_synthesizes_release_on_leave() {
    let mut pointing = Pointing::default();

    // A drag that started outside the frame is ignored.
    assert!(pointing.moved(Some((10.0, 10.0)), true, 0).is_empty());

    let _ = pointing.press((50.0, 60.0), Button::Left, 1);
    // Leaving with no button held synthesizes a release followed by off-page (-1, -1) hover end.
    let left = pointing.moved(None, false, 0);
    assert_eq!(left.len(), 2);
    assert!(matches!(
        left[0],
        Input::Released(Pointer {
            button: Button::Left,
            ..
        })
    ));
    assert!(matches!(
        left[1],
        Input::Moved(Pointer { x, y, button: Button::None, buttons: 0, .. })
            if x == -1.0 && y == -1.0
    ));
}
