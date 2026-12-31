//! Whether GPUI tells the repeats of a held key as repeats on macOS. Escape and
//! the arrows go through the system's input methods first, and only a key that
//! AppKit delivers takes that way: GPUI's simulated keys do not. The input methods
//! serve only a window that has the keyboard, so this one is shown for a moment.
//!
//! macOS wants its windows on the main thread, and libtest gives each test another
//! one. So this has a `main` of its own, which answers nextest as libtest does.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    macos::main();
}

#[cfg(target_os = "macos")]
mod macos {
    use std::{cell::RefCell, rc::Rc, time::Duration};

    use gpui::{
        App, AppContext as _, AsyncApp, Context, FocusHandle, InteractiveElement as _, IntoElement,
        KeyDownEvent, Render, Styled as _, Window, WindowOptions, div,
    };
    use objc2::{MainThreadMarker, rc::Retained};
    use objc2_app_kit::{NSApplication, NSEvent};
    use objc2_core_graphics::{CGEvent, CGEventField, CGEventFlags};

    const TEST: &str = "a_held_key_is_told_as_held";

    /// The keys as the window was told them: the name, and whether it is held.
    type Told = Rc<RefCell<Vec<(String, bool)>>>;

    /// Enter goes past the input methods.
    const KEYS: [(&str, u16); 3] = [("enter", 36), ("escape", 53), ("up", 126)];

    struct Keys {
        focus: FocusHandle,
        told: Told,
    }

    impl Render for Keys {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    let key = event.keystroke.key.clone();
                    this.told.borrow_mut().push((key, event.is_held));
                    cx.stop_propagation();
                }))
        }
    }

    pub fn main() {
        let arguments: Vec<String> = std::env::args().skip(1).collect();
        let asks = |word: &str| arguments.iter().any(|argument| argument == word);
        if asks("--list") {
            if !asks("--ignored") {
                println!("{TEST}: test");
            }
            return;
        }
        let mut names = arguments.iter().filter(|name| !name.starts_with('-'));
        let is_named = |name: &String| name == TEST || !asks("--exact") && TEST.contains(name);
        if asks("--ignored") || names.clone().next().is_some() && !names.any(is_named) {
            println!("{TEST} was not asked for, so it did not run");
            return;
        }
        gpui_platform::application().run(|cx: &mut App| {
            cx.spawn(async move |cx| {
                let right = held_keys_are_told_as_held(cx).await;
                std::process::exit(i32::from(!right));
            })
            .detach();
        });
    }

    /// Hold each key down in a window, and say what the window was told.
    async fn held_keys_are_told_as_held(cx: &mut AsyncApp) -> bool {
        let told = Told::default();
        cx.open_window(WindowOptions::default(), |window, cx| {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            let told = told.clone();
            cx.new(|_| Keys { focus, told })
        })
        .expect("a window");
        cx.update(|cx| cx.activate(true));
        let thread = MainThreadMarker::new().expect("GPUI's tasks run on the main thread");
        let app = NSApplication::sharedApplication(thread);
        for _ in 0..100 {
            if app.isActive() && app.keyWindow().is_some() {
                break;
            }
            let time = Duration::from_millis(100);
            cx.background_executor().timer(time).await;
        }
        if !app.isActive() || app.keyWindow().is_none() {
            eprintln!("macOS did not give the window the keyboard, so nothing was tried");
            return false;
        }
        let mut right = true;
        for (name, code) in KEYS {
            told.borrow_mut().clear();
            // Pressed, two repeats, and let go.
            for (down, held) in [(true, false), (true, true), (true, true), (false, false)] {
                app.sendEvent(&event(code, down, held));
            }
            let expected = [false, true, true].map(|held| (name.to_owned(), held));
            if *told.borrow() != expected {
                eprintln!("{name}, held down, is told as {:?}", told.borrow());
                right = false;
            }
        }
        right
    }

    fn event(code: u16, down: bool, held: bool) -> Retained<NSEvent> {
        let event = CGEvent::new_keyboard_event(None, code, down).expect("a key event");
        // Not those that a person holds down meanwhile: with Ctrl or Cmd a key goes
        // past the input methods.
        CGEvent::set_flags(Some(&event), CGEventFlags::empty());
        let field = CGEventField::KeyboardEventAutorepeat;
        CGEvent::set_integer_value_field(Some(&event), field, i64::from(held));
        NSEvent::eventWithCGEvent(&event).expect("AppKit's event")
    }
}
