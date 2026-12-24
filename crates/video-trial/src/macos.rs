//! One case, on macOS: a window with a player in it on the main thread, and
//! the case itself, step after step, on another.

use std::{
    cell::RefCell,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Instant,
};

use dispatch2::DispatchQueue;
use objc2::{
    MainThreadMarker,
    encode::EncodeReturn,
    msg_send,
    runtime::{AnyObject, MessageReceiver as _, Sel},
};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

use crate::plan::Case;

mod machine;
mod native;
mod steps;
mod web;
mod window;

/// What a player tells, with the moment it was heard on the main thread.
type Told = (Instant, Event);

#[derive(Clone, Debug)]
enum Event {
    /// The web view has the data of the first picture.
    Loaded,
    /// The first picture is there.
    Picture,
    /// The clip began to play.
    Playing,
    /// Its first second was played.
    Second,
    /// The place asked for is reached.
    Seeked,
    Counts(Counts),
    Failed(String),
}

/// What a player has shown so far.
#[derive(Clone, Copy, Debug)]
struct Counts {
    /// The place in the clip, in seconds.
    at: f64,
    /// Nothing when the player doesn't count.
    frames: Option<Frames>,
}

#[derive(Clone, Copy, Debug)]
struct Frames {
    /// All that were due, the dropped ones too.
    total: u64,
    dropped: u64,
}

/// A process a player works in; no ID when macOS doesn't say it.
struct Process {
    name: &'static str,
    id: Option<i32>,
}

/// An open clip that plays from its start. Used on the main thread only.
trait Player {
    fn pause(&self) -> Result<(), String>;
    /// Go to exactly `place`, in seconds; [`Event::Seeked`] follows.
    fn seek(&self, place: f64) -> Result<(), String>;
    /// Ask for [`Event::Counts`].
    fn count(&self) -> Result<(), String>;
    /// The processes it works in besides this one.
    fn processes(&self) -> Vec<Process>;
}

/// What `getter` of `object` returns. For the getters that Apple keeps to
/// itself: nothing when this macOS doesn't have it.
///
/// # Safety
///
/// The getter takes no arguments and returns a `T`.
unsafe fn unlisted<T: EncodeReturn>(object: &AnyObject, getter: Sel) -> Option<T> {
    // SAFETY: every object takes `respondsToSelector:`; the rest is the
    // caller's promise.
    unsafe {
        let known: bool = msg_send![object, respondsToSelector: getter];
        known.then(|| object.send_message(getter, ()))
    }
}

/// What the main thread holds.
struct Stage {
    window: window::Window,
    player: Option<Box<dyn Player>>,
}

thread_local! {
    static STAGE: RefCell<Option<Stage>> = const { RefCell::new(None) };
}

/// Do `work` on the main thread and wait for what it returns.
fn on_stage<T: Send + 'static>(
    work: impl FnOnce(&mut Stage) -> T + Send + 'static,
) -> Result<T, String> {
    let (tell, told) = mpsc::channel();
    DispatchQueue::main().exec_async(move || {
        STAGE.with_borrow_mut(|stage| {
            if let Some(stage) = stage {
                let _ = tell.send(work(stage));
            }
        });
    });
    told.recv().map_err(|_| "the window is gone".to_owned())
}

/// Run `case` with the clips in `folder`, print what it found and leave.
pub fn run(case: Case, folder: &Path) -> Result<(), String> {
    let main = MainThreadMarker::new().ok_or("a case starts on the main thread")?;
    let clip: PathBuf = folder.join(case.clip.name).with_extension("mp4");
    let app = NSApplication::sharedApplication(main);
    // No Dock icon and no menu bar: dozens of these open in turn.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let window = window::Window::open(main);
    STAGE.set(Some(Stage {
        window,
        player: None,
    }));
    thread::spawn(|| {
        // It closes when the program that started this case is gone.
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        leave(1);
    });
    thread::spawn(move || match steps::run(&case, &clip) {
        Ok(lines) => {
            println!("{}", lines.join("\n"));
            leave(0);
        }
        Err(why) => {
            println!("failed {}", why.replace('\n', " "));
            leave(1);
        }
    });
    app.run();
    Err("the window's loop ended".to_owned())
}

/// End this process at once: a player's own threads still run, and nothing
/// it leaves behind is needed.
fn leave(status: i32) -> ! {
    let _ = std::io::stdout().flush();
    // SAFETY: `_exit` ends the process and touches no memory of it.
    unsafe { libc::_exit(status) }
}
