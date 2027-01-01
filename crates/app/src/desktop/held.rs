//! Whether a key is still held from before, where GPUI doesn't say so.
//!
//! On X11 it tells each repeat of a held key as a press of its own, with
//! `is_held` false. A screen that acts on Enter, Escape, Tab or Space then
//! takes them all, and one long press goes through several screens. The guards
//! against that ask [`is_held`] instead. No key is taken away or changed, so what
//! repeats in a field or a terminal goes on repeating. This can go once a release
//! of GPUI has zed-industries/gpui#540 and #759.
//!
//! The app tracks all four keys across windows. A press may have begun in a
//! window that has since closed, as the Terms window does on Accept.

use gpui::KeyDownEvent;

/// Whether `event` is a repeat of a key that is held, and no press.
pub fn is_held(event: &KeyDownEvent) -> bool {
    #[cfg(target_os = "linux")]
    if x11::repeats(&event.keystroke.key) {
        return true;
    }
    event.is_held
}

#[cfg(target_os = "linux")]
pub use x11::{PageEscapes, asks, from_page, let_go, watch};

#[cfg(test)]
pub(super) fn repeat_enter(cx: &mut gpui::VisualTestContext) {
    cx.simulate_event(KeyDownEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
        is_held: true,
        prefer_character_input: false,
    });
}

#[cfg(all(test, target_os = "linux"))]
pub(super) fn repeat_enter_x11(cx: &mut gpui::VisualTestContext) {
    repeat_x11("enter", cx);
}

#[cfg(all(test, target_os = "linux"))]
fn repeat_x11(key: &'static str, cx: &mut gpui::VisualTestContext) {
    // The test window has no X server. Give it the watch's answer for one
    // repeat while GPUI reports an ordinary press.
    let mut mark = x11::Mark::default();
    mark.press();
    x11::TEST_KEY.set(mark.press().then_some(key));
    cx.simulate_event(KeyDownEvent {
        keystroke: gpui::Keystroke::parse(key).unwrap(),
        is_held: false,
        prefer_character_input: false,
    });
    x11::TEST_KEY.set(None);
}

/// Escape held on: a repeat as GPUI tells it, and on Linux one as X11 does.
#[cfg(test)]
pub(super) fn repeat_escape(cx: &mut gpui::VisualTestContext) {
    cx.simulate_event(KeyDownEvent {
        keystroke: gpui::Keystroke::parse("escape").unwrap(),
        is_held: true,
        prefer_character_input: false,
    });
    #[cfg(target_os = "linux")]
    repeat_x11("escape", cx);
}

/// Elsewhere GPUI says it, on macOS with our change to `native/gpui-macos`.
#[cfg(not(target_os = "linux"))]
mod elsewhere {
    use gpui::{App, Context, KeyUpEvent, Window};

    pub fn watch(_: &mut App) {}
    pub fn asks<V: 'static>(_: &mut Window, _: &mut Context<V>) {}
    pub fn let_go(_: &KeyUpEvent, _: &mut Window, _: &mut App) {}
}
#[cfg(not(target_os = "linux"))]
pub use elsewhere::{asks, let_go, watch};

#[cfg(target_os = "linux")]
mod x11 {
    use gpui::{App, Context, KeyUpEvent, Keystroke, Window, WindowId};
    use std::{
        cell::{Cell, RefCell},
        collections::HashSet,
    };
    use x11rb::{
        connection::Connection as _, protocol::xproto::ConnectionExt as _,
        rust_connection::RustConnection,
    };

    /// GPUI's names of the keys, and X's symbols for them.
    const KEYS: [(&str, &[u32]); 4] = [
        // Return, and the one of the number pad.
        ("enter", &[0xff0d, 0xff8d]),
        ("escape", &[0xff1b]),
        ("space", &[0x20]),
        ("tab", &[0xff09, 0xff89]),
    ];

    /// What was last told of a key.
    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub(super) enum Mark {
        #[default]
        Up,
        Down,
        /// It was let go, but the X server says that it is down. `turned`: the app
        /// went back to its main loop since.
        LetGo {
            turned: bool,
        },
    }

    impl Mark {
        /// A press is told: whether it is a repeat.
        ///
        /// GPUI takes the release out that X makes before each repeat, by X's own
        /// times, where both come in one go. So a press that follows a release in
        /// the same go is a real one, also where the app is late and the server's
        /// word is of a later press. A release at the end of a go may still belong
        /// to a repeat, and there the server knows.
        ///
        /// A release can be lost while the window keeps the keys, as of two keys
        /// let go together. The next press is then taken for a repeat, once: its
        /// own release puts that right.
        pub(super) fn press(&mut self) -> bool {
            let repeats = match *self {
                Self::Up => false,
                Self::Down => true,
                Self::LetGo { turned } => turned,
            };
            *self = Self::Down;
            repeats
        }

        /// A release is told, to which the server says whether the key `is_down`. It
        /// is asked only where a press was noted: any other release changes nothing.
        pub(super) fn let_go(&mut self, is_down: impl FnOnce() -> bool) {
            if *self != Self::Up {
                *self = if is_down() {
                    Self::LetGo { turned: false }
                } else {
                    Self::Up
                };
            }
        }

        pub(super) fn turned(&mut self) {
            if let Self::LetGo { turned } = self {
                *turned = true;
            }
        }

        /// A window of ours has the keys from now on. Its release may have gone to
        /// another program, and its press may have begun there.
        pub(super) fn arrived(&mut self, is_down: bool) {
            *self = if is_down { Self::Down } else { Self::Up };
        }
    }

    #[derive(Default)]
    struct Key {
        name: &'static str,
        codes: Vec<u8>,
        mark: Mark,
        /// The press that is being told is a repeat.
        repeats: bool,
    }

    struct Watch {
        server: RustConnection,
        keys: Vec<Key>,
        /// The windows that tell of a release too. A press in another one is not
        /// noted, or it would stay down.
        windows: HashSet<WindowId>,
    }

    thread_local! {
        /// None in a test: what it presses is never let go.
        static WATCH: RefCell<Option<Watch>> = const { RefCell::new(None) };
    }

    thread_local! {
        /// The key that is being told comes from a page, and whether it is a repeat.
        static FROM_PAGE: Cell<Option<bool>> = const { Cell::new(None) };
    }

    impl Watch {
        fn new() -> Result<Self, Box<dyn std::error::Error>> {
            let (server, _) = x11rb::connect(None)?;
            let (least, most) = (server.setup().min_keycode, server.setup().max_keycode);
            let map = server
                .get_keyboard_mapping(least, most - least + 1)?
                .reply()?;
            let each = usize::from(map.keysyms_per_keycode).max(1);
            let codes = |symbols: &[u32]| {
                (least..=most)
                    .zip(map.keysyms.chunks(each))
                    .filter(|(_, made)| made.iter().any(|symbol| symbols.contains(symbol)))
                    .map(|(code, _)| code)
                    .collect()
            };
            let keys = KEYS.map(|(name, symbols)| Key {
                name,
                codes: codes(symbols),
                ..Key::default()
            });
            Ok(Self {
                server,
                keys: keys.into(),
                windows: HashSet::new(),
            })
        }

        fn key(&mut self, name: &str) -> Option<&mut Key> {
            self.keys.iter_mut().find(|key| key.name == name)
        }
    }

    /// The codes of the keys that are down. None of them without an answer: a key
    /// that is taken for held would lose a press.
    fn down(server: &RustConnection) -> [u8; 32] {
        let asked = server.query_keymap().ok();
        let said = asked.and_then(|asked| asked.reply().ok());
        said.map(|said| said.keys).unwrap_or_default()
    }

    fn is_down(codes: &[u8], down: &[u8; 32]) -> bool {
        codes
            .iter()
            .any(|code| down[usize::from(code / 8)] & (1 << (code % 8)) != 0)
    }

    fn with<R>(f: impl FnOnce(&mut Watch) -> R) -> Option<R> {
        WATCH.with_borrow_mut(|watch| watch.as_mut().map(f))
    }

    /// Note the keys from now on, in the windows that [`asks`] names.
    pub fn watch(cx: &mut App) {
        match Watch::new() {
            Ok(watch) => WATCH.set(Some(watch)),
            Err(error) => {
                tracing::warn!(event = "held_keys_unwatched", %error, "Held keys can't be told");
                return;
            }
        }
        // Heard before anything that acts on the key.
        cx.intercept_keystrokes(|event, window, _| {
            let id = window.window_handle().window_id();
            with(|watch| {
                let ours = watch.windows.contains(&id);
                if let Some(key) = watch.key(&event.keystroke.key) {
                    key.repeats = ours && FROM_PAGE.get().unwrap_or_else(|| key.mark.press());
                }
            });
        })
        .detach();
    }

    /// Give `window` a key that a web page of it has no use for, `is_held` if it is a
    /// repeat, and tell whether it was used. It is not noted: its release stays with the
    /// page, so the next press would be taken for a repeat.
    pub fn from_page(key: Keystroke, is_held: bool, window: &mut Window, cx: &mut App) -> bool {
        FROM_PAGE.set(Some(is_held));
        let used = window.dispatch_keystroke(key, cx);
        FROM_PAGE.set(None);
        used
    }

    /// The Escapes that a page with the keys was given, by X's times for them. One that it
    /// has no use for comes back only once it has answered: the key can be up by then, or
    /// down again.
    #[derive(Default)]
    pub struct PageEscapes {
        mark: Mark,
        /// The newest press.
        last: Option<u32>,
        /// The presses that are no repeats, until the page has answered one or a later one.
        presses: Vec<u32>,
    }

    /// Whether `a` is a later time of X's than `b`. They wrap.
    fn later(a: u32, b: u32) -> bool {
        a.wrapping_sub(b) as i32 > 0
    }

    impl PageEscapes {
        /// WebKit tells its view of a press again once the page has left it unused: that
        /// is no other press. Told again is only what lies minutes back: two presses can be
        /// weeks apart, too far for [`later`].
        pub fn press(&mut self, at: u32) {
            if self.last.is_none_or(|last| last.wrapping_sub(at) > 600_000) {
                self.last = Some(at);
                if !self.mark.press() {
                    self.presses.push(at);
                }
            }
        }

        pub fn let_go(&mut self, at: u32) {
            if self.last.is_none_or(|last| !later(last, at)) {
                self.mark.let_go(|| false);
            }
        }

        /// The page has the keys from now on. A press or a release may have gone elsewhere.
        /// One pressed just before the app hears this is taken for held, once.
        pub fn arrived(&mut self) {
            let is_down = with(|watch| {
                let down = down(&watch.server);
                let key = watch.key("escape");
                key.is_some_and(|key| is_down(&key.codes, &down))
            });
            self.mark.arrived(is_down.unwrap_or(false));
        }

        /// Whether the press at `at`, which the page did not use, was a repeat.
        pub fn was_held(&mut self, at: u32) -> bool {
            let is_held = !self.presses.contains(&at);
            self.presses.retain(|press| later(*press, at));
            is_held
        }
    }

    /// `window`'s guards ask [`super::is_held`]. Its root has [`let_go`] as a
    /// listener for keys let go.
    pub fn asks<V: 'static>(window: &mut Window, cx: &mut Context<V>) {
        let id = window.window_handle().window_id();
        with(|watch| watch.windows.insert(id));
        cx.observe_window_activation(window, |_, window, _| {
            if window.is_window_active() {
                with(|watch| {
                    let down = down(&watch.server);
                    for key in &mut watch.keys {
                        key.repeats = false;
                        key.mark.arrived(is_down(&key.codes, &down));
                    }
                });
            }
        })
        .detach();
    }

    pub fn let_go(event: &KeyUpEvent, _: &mut Window, cx: &mut App) {
        let name = event.keystroke.key.clone();
        let doubtful = with(|watch| {
            let Watch { server, keys, .. } = watch;
            let Some(key) = keys.iter_mut().find(|key| key.name == name) else {
                return false;
            };
            key.repeats = false;
            key.mark.let_go(|| is_down(&key.codes, &down(server)));
            key.mark != Mark::Up
        });
        if doubtful == Some(true) {
            cx.spawn(async move |_| {
                with(|watch| {
                    if let Some(key) = watch.key(&name) {
                        key.mark.turned();
                    }
                });
            })
            .detach();
        }
    }

    #[cfg(test)]
    thread_local! {
        pub(super) static TEST_KEY: std::cell::Cell<Option<&'static str>> =
            const { std::cell::Cell::new(None) };
    }

    pub(super) fn repeats(name: &str) -> bool {
        #[cfg(test)]
        if TEST_KEY.get() == Some(name) {
            return true;
        }
        with(|watch| watch.key(name).is_some_and(|key| key.repeats)).unwrap_or(false)
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::x11::{Mark, PageEscapes};

    /// Each is told to the view once more, after the page has left it unused.
    #[test]
    fn an_escape_held_in_a_page_is_pressed_once() {
        let mut escapes = PageEscapes::default();
        // Held on, in a page that is slow to answer.
        for at in [10, 50, 90_000] {
            escapes.press(at);
        }
        escapes.let_go(90_000);
        for (at, held) in [(10, false), (50, true), (90_000, true)] {
            escapes.press(at);
            assert_eq!(escapes.was_held(at), held, "{at}");
        }
        // Two presses, with no answer before the second.
        escapes.press(90_200);
        escapes.let_go(90_200);
        escapes.press(90_300);
        escapes.press(90_200);
        assert!(!escapes.was_held(90_200) && !escapes.was_held(90_300));
        // A month later.
        escapes.let_go(90_300);
        escapes.press(2_600_000_000);
        assert!(!escapes.was_held(2_600_000_000));
    }

    #[test]
    fn a_key_that_is_held_is_pressed_once() {
        let mut mark = Mark::default();
        assert!(!mark.press());
        assert!(mark.press() && mark.press());
        mark.let_go(|| false);
        assert!(!mark.press());
    }

    #[test]
    fn a_repeats_release_at_the_end_of_a_go_is_none() {
        let mut mark = Mark::default();
        mark.press();
        mark.let_go(|| true);
        mark.turned();
        assert!(mark.press());
        // Let go for good, and pressed again.
        mark.let_go(|| false);
        mark.turned();
        assert!(!mark.press());
    }

    /// Asked late, the server speaks of the second press.
    #[test]
    fn two_quick_presses_told_in_one_go_are_two() {
        let mut mark = Mark::default();
        assert!(!mark.press());
        mark.let_go(|| true);
        assert!(!mark.press());
        mark.let_go(|| false);
        assert!(!mark.press());
    }

    #[test]
    fn a_window_that_gets_the_keys_learns_what_became_of_them() {
        // Let go in another program's window.
        let mut mark = Mark::default();
        mark.press();
        mark.arrived(false);
        assert!(!mark.press());
        // Held on, as Accept closes the window it was pressed in.
        mark.arrived(true);
        assert!(mark.press());
    }

    /// Pressed in a window that doesn't tell of its keys, and down again by now.
    #[test]
    fn a_release_without_a_press_costs_none() {
        let mut mark = Mark::default();
        mark.let_go(|| unreachable!("the server is asked for nothing"));
        mark.turned();
        assert!(!mark.press());
    }

    #[test]
    fn a_lost_release_costs_one_press_alone() {
        let mut mark = Mark::default();
        mark.press();
        assert!(mark.press(), "taken for a repeat");
        mark.let_go(|| false);
        assert!(!mark.press());
    }
}
