//! Whether GPUI tells the repeats of a held key as repeats on macOS. Escape and
//! the arrows go through the system's input methods first, and only a key that
//! AppKit delivers takes that way: GPUI's simulated keys do not.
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
    use std::{cell::RefCell, ops::Deref, rc::Rc, time::Duration};

    use gpui::{
        App, AppContext as _, AsyncApp, Context, FocusHandle, InteractiveElement as _, IntoElement,
        KeyDownEvent, Render, Styled as _, Window, WindowOptions, div,
    };
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSEvent};
    use objc2_core_graphics::{
        CGEvent, CGEventField, CGEventTapLocation, CGPreflightPostEventAccess,
    };

    /// The keys as the window was told them: the name, and whether it is held.
    type Told = Rc<RefCell<Vec<(String, bool)>>>;

    /// Enter goes past the input methods.
    const KEYS: [(&str, u16); 3] = [("enter", 36), ("escape", 53), ("up", 126)];

    /// How a key reaches the window.
    #[derive(Clone, Copy, Debug)]
    enum Way {
        /// Handed to a window that is not shown.
        Unseen,
        /// Handed to the app, whose window has the keyboard.
        App,
        /// Posted to the system, as a keyboard's are.
        System,
    }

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
        let arguments: Vec<String> = std::env::args().collect();
        let asks = |word: &str| arguments.iter().any(|argument| argument == word);
        if asks("--list") {
            if !asks("--ignored") {
                println!("a_held_key_is_told_as_held: test");
            }
            return;
        }
        gpui_platform::application().run(|cx: &mut App| {
            cx.spawn(async move |cx| {
                let mut wrong = false;
                for way in [Way::Unseen, Way::App, Way::System] {
                    wrong |= !right(way, cx).await;
                }
                std::process::exit(i32::from(wrong));
            })
            .detach();
        });
    }

    /// Hold each key down in a window of its own, and say what the window was told.
    async fn right(way: Way, cx: &mut AsyncApp) -> bool {
        let shown = !matches!(way, Way::Unseen);
        let told = Told::default();
        let options = WindowOptions {
            focus: shown,
            show: shown,
            ..WindowOptions::default()
        };
        let window = cx
            .open_window(options, |window, cx| {
                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                let told = told.clone();
                cx.new(|_| Keys { focus, told })
            })
            .expect("a window");
        if shown {
            cx.update(|cx| cx.activate(true));
        }
        wait(1000, cx).await;
        let app = NSApplication::sharedApplication(main_thread());
        println!(
            "{way:?}: active {}, a window has the keyboard {}, may post {}",
            app.isActive(),
            app.keyWindow().is_some(),
            CGPreflightPostEventAccess()
        );
        let mut right = true;
        for (name, code) in KEYS {
            told.borrow_mut().clear();
            // Pressed, and two repeats.
            for (count, held) in [false, true, true].into_iter().enumerate() {
                send(way, &event(code, true, held));
                for _ in 0..30 {
                    if told.borrow().len() > count {
                        break;
                    }
                    wait(100, cx).await;
                }
            }
            send(way, &event(code, false, false));
            wait(100, cx).await;
            let expected = [false, true, true].map(|held| (name.to_owned(), held));
            let same = *told.borrow() == expected;
            let word = if same { "right" } else { "WRONG" };
            println!("{way:?}: {word}, {name} is told as {:?}", told.borrow());
            right &= same;
        }
        window
            .update(cx, |_, window, _| window.remove_window())
            .expect("the window closes");
        wait(500, cx).await;
        right
    }

    fn main_thread() -> MainThreadMarker {
        MainThreadMarker::new().expect("GPUI's tasks run on the main thread")
    }

    async fn wait(milliseconds: u64, cx: &AsyncApp) {
        let time = Duration::from_millis(milliseconds);
        cx.background_executor().timer(time).await;
    }

    fn event(code: u16, down: bool, held: bool) -> impl Deref<Target = CGEvent> {
        let event = CGEvent::new_keyboard_event(None, code, down).expect("a key event");
        let field = CGEventField::KeyboardEventAutorepeat;
        CGEvent::set_integer_value_field(Some(&event), field, i64::from(held));
        event
    }

    fn send(way: Way, event: &CGEvent) {
        let app = NSApplication::sharedApplication(main_thread());
        let native = || NSEvent::eventWithCGEvent(event).expect("AppKit's event");
        match way {
            Way::Unseen => app
                .windows()
                .firstObject()
                .expect("the window")
                .sendEvent(&native()),
            Way::App => app.sendEvent(&native()),
            Way::System => CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event)),
        }
    }
}
