//! The mouse in a Browser view, as its page hears of it.

use crate::agent_browser::stream::{Button, Input, Pointer};

#[cfg(test)]
mod tests;

/// The modifier keys a press or release carries: none, since a Shift-click
/// opens a link in a new window and an Option-click downloads it, outside the
/// view. The wheel carries Shift only, which scrolls across.
const CLICK: u8 = 0;

/// The mouse as the page last heard of it: the buttons pressed in the frame,
/// as bits, and the last point and buttons sent. The view sends only the
/// left button (see [`super::button`]); the right and middle ones are tracked as
/// groundwork for right-click.
#[derive(Default)]
pub(super) struct Pointing {
    pub(super) held: u8,
    last: Option<(f32, f32, u8)>,
    /// The count of the last press the page got of the quick ones under way;
    /// 0 while it has got none of them.
    got: usize,
}

impl Pointing {
    /// The next press is no later one of quick presses the page got: the
    /// first of new ones came, wherever it goes, or the page is out of sight.
    pub(super) fn anew(&mut self) {
        self.got = 0;
    }

    /// The press of `button` at `at`, a point of the page, the `clicks`th of
    /// quick ones; none when the page did not get the one before. That one
    /// went to something that stood there and is gone, such as a notice it
    /// closed, and this one is still meant for it.
    pub(super) fn press(&mut self, at: (f32, f32), button: Button, clicks: usize) -> Option<Input> {
        if clicks > 1 && self.got + 1 != clicks {
            return None;
        }
        self.got = clicks;
        self.held |= button.bit();
        self.last = Some((at.0, at.1, self.held));
        Some(Input::Pressed(Pointer {
            x: at.0,
            y: at.1,
            button,
            buttons: self.held,
            clicks,
            modifiers: CLICK,
        }))
    }

    /// The release of `button` at `at`, if it was pressed in the frame;
    /// the other buttons stay held.
    pub(super) fn release(
        &mut self,
        at: (f32, f32),
        button: Button,
        clicks: usize,
    ) -> Option<Input> {
        if self.held & button.bit() == 0 {
            return None;
        }
        self.held &= !button.bit();
        self.last = Some((at.0, at.1, self.held));
        Some(Input::Released(Pointer {
            x: at.0,
            y: at.1,
            button,
            buttons: self.held,
            clicks,
            modifiers: CLICK,
        }))
    }

    /// A move to `at`, a point of the page, or beside the frame, with
    /// `pressed` when the platform reports a button down. Buttons released
    /// while no frame was drawn are released in the page first. A pointer
    /// that leaves the frame with no button held moves just outside the page,
    /// so its hover ends; a drag that began elsewhere is not the page's, and
    /// a point sent already is not sent again, as the platform repeats a
    /// drag held still.
    pub(super) fn moved(
        &mut self,
        at: Option<(f32, f32)>,
        pressed: bool,
        modifiers: u8,
    ) -> Vec<Input> {
        let mut sent = Vec::new();
        if !pressed && self.held != 0 {
            let point = at.or(self.last.map(|(x, y, _)| (x, y))).unwrap_or_default();
            for button in [Button::Left, Button::Right, Button::Middle] {
                sent.extend(self.release(point, button, 1));
            }
        }
        let (x, y) = match at {
            Some(_) if self.held == 0 && pressed => return sent,
            Some(at) => at,
            None if self.held == 0 && self.last.is_some_and(|(x, y, _)| x >= 0. && y >= 0.) => {
                (-1., -1.)
            }
            None => return sent,
        };
        if self.last.replace((x, y, self.held)) == Some((x, y, self.held)) {
            return sent;
        }
        let button = [Button::Left, Button::Right, Button::Middle]
            .into_iter()
            .find(|button| self.held & button.bit() != 0)
            .unwrap_or(Button::None);
        sent.push(Input::Moved(Pointer {
            x,
            y,
            button,
            buttons: self.held,
            clicks: 0,
            modifiers,
        }));
        sent
    }
}
