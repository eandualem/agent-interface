//! Somebody types in a file on the disk, in one of two panes beside each other.

use std::{
    fs, os::unix::fs::PermissionsExt as _, path::PathBuf, sync::Arc, thread, time::Duration,
};

use agent_interface_code_text::{rows::Mode, write::Unwritten};
use gpui::{
    ClipboardItem, Entity, EntityInputHandler as _, Focusable as _, Modifiers, Render,
    TestAppContext, VisualTestContext, Window, div, point, prelude::*, px, size,
};

use super::{
    store::Store,
    strip::{Act, Strip},
    *,
};
use crate::desktop::views::{
    code::{
        file::{Begin, File},
        reading::Base,
    },
    test_core::draw_window,
};

const ELSEWHERE: &str = "This file has unsaved changes in another pane.";
const CHANGED: &str = "This file has changed on disk.";
const GONE: &str = "This file is no longer on disk. Your text is still here.";
const READ_ONLY: &str = "Not saved: this file is read-only.";

/// Where everything is stored in the tests of a restart, beside the file.
const DRAFTS: &str = "drafts";

const BRING: &str = "Bring them here";

/// So long that only a thread that hangs is not done by then.
const LONG: Duration = Duration::from_secs(60);

mod anew;
mod closing;
mod late;
mod left;

struct Panes {
    files: [Entity<File>; 2],
    /// It is in a tab behind another one.
    hides_first: bool,
}

impl Render for Panes {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let files = self.files.iter().skip(usize::from(self.hides_first));
        let views = files.map(|file| {
            let view = file.read(cx).surface().cloned();
            div().w(px(400.0)).h_full().children(view)
        });
        div().size_full().flex().children(views.collect::<Vec<_>>())
    }
}

/// A folder with the file `a`, which the first pane has open.
struct Desk<'a> {
    folder: tempfile::TempDir,
    panes: Entity<Panes>,
    files: [Entity<File>; 2],
    cx: &'a mut VisualTestContext,
}

impl<'a> Desk<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("a"), "one\n").unwrap();
        let (panes, cx) = cx.add_window_view(|_, cx| {
            let files = [cx.new(File::new), cx.new(File::new)];
            for file in &files {
                cx.observe(file, |_, _, cx| cx.notify()).detach();
            }
            Panes {
                files,
                hides_first: false,
            }
        });
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(size(px(800.0), px(400.0)));
        let files = panes.read_with(cx, |panes, _| panes.files.clone());
        let mut desk = Self {
            folder,
            panes,
            files,
            cx,
        };
        desk.open(0);
        desk
    }

    fn target(&self) -> Target {
        Target {
            worktree: self.folder.path().canonicalize().unwrap(),
            path: "a".to_owned(),
        }
    }

    fn open(&mut self, pane: usize) {
        let target = self.target();
        self.files[pane].update(self.cx, |file, cx| {
            file.open(target, Base::Same, Mode::Whole, Begin::Line(0), cx);
        });
        self.settle();
    }

    fn close(&mut self, pane: usize) {
        self.files[pane].update(self.cx, File::clear);
        // The last frame holds the view until there is another one.
        draw_window(self.cx);
        self.settle();
    }

    /// Let some time go by.
    fn wait(&mut self, time: Duration) {
        self.cx.executor().advance_clock(time);
        self.settle();
    }

    /// Wait until all is read, saved and drawn.
    fn settle(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            self.cx.run_until_parked();
            let mut files = self.files.iter();
            let is_done = |file: &File| file.is_idle() || file.by_hand.is_some();
            if files.all(|file| file.read_with(self.cx, |file, _| is_done(file))) {
                return;
            }
            assert!(Instant::now() < deadline, "nothing came to its end");
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn keys(&mut self, pane: usize, keys: &str) {
        let file = self.files[pane].clone();
        self.cx
            .update(|window, cx| window.focus(&file.focus_handle(cx), cx));
        self.cx.simulate_keystrokes(keys);
        self.settle();
    }

    /// Git says so of the file, and it is read again.
    fn refresh(&mut self, base: &Base) {
        for file in self.files.clone() {
            file.update(self.cx, |file, cx| {
                file.refresh(base.clone(), Instant::now(), cx);
            });
        }
        self.settle();
    }

    /// Another program writes the file.
    fn write(&mut self, text: impl AsRef<[u8]>) {
        fs::write(self.folder.path().join("a"), text).unwrap();
        self.refresh(&Base::Same);
    }

    fn disk(&self) -> String {
        fs::read_to_string(self.folder.path().join("a")).unwrap()
    }

    fn view(&mut self, pane: usize) -> Entity<Surface> {
        self.files[pane].read_with(self.cx, |file, _| file.surface().unwrap().clone())
    }

    fn text(&mut self, pane: usize) -> String {
        self.view(pane).read_with(self.cx, |view, _| {
            let [text, _] = view.texts();
            text.slice(0..text.end()).into_owned()
        })
    }

    fn base(&mut self) -> String {
        self.view(0).read_with(self.cx, |view, _| view.base())
    }

    fn message(&mut self) -> Option<String> {
        self.files[0].read_with(self.cx, |file, _| file.message().map(str::to_owned))
    }

    fn is_unsaved(&mut self) -> bool {
        let target = self.target();
        self.cx
            .update(|_, cx| holders::is_unsaved(&target.worktree, &target.path, cx))
    }

    fn store(&mut self) -> Arc<Store> {
        self.cx.update(|_, cx| holders::store(cx).unwrap())
    }

    fn has_draft(&mut self) -> bool {
        self.draft().is_some()
    }

    /// The text that is stored. This waits for all that was handed to the store.
    fn draft(&mut self) -> Option<String> {
        let (target, store) = (self.target(), self.store());
        let unsaved = Unsaved::from(store.read(&target).unwrap()?);
        let text = unsaved.text();
        Some(text.slice(0..text.end()).into_owned())
    }

    /// Wait until the store has told what came of each draft.
    fn hear_of_the_store(&mut self) {
        // What it says of each path is asked for elsewhere.
        let _ = self.store().wait(LONG);
        self.settle();
    }

    /// The texts of the person that were kept.
    fn kept(&mut self) -> Vec<String> {
        let (target, store) = (self.target(), self.store());
        let (kept, _) = store.kept(Some(&target)).unwrap();
        let texts = kept.iter().map(|kept| store.text(kept).unwrap());
        texts.map(|text| String::from_utf8(text).unwrap()).collect()
    }

    /// Store everything in this folder from now on.
    fn store_in(&mut self, folder: PathBuf) {
        let store = Store::new(folder).unwrap();
        self.cx.update(|_, cx| holders::use_store(store, cx));
    }

    /// The app goes without a word and is started again. No file is open then.
    fn crash(&mut self) {
        let folder = self.folder.path().join(DRAFTS);
        let store = Store::new(folder).unwrap();
        self.cx.update(|_, cx| holders::restart(store, cx));
        for pane in [0, 1] {
            self.close(pane);
        }
    }

    /// The app ends as it should and is started again.
    fn restart(&mut self) {
        self.cx
            .update(|_, cx| super::closing::finish_saves(LONG, cx));
        self.crash();
    }

    /// The files in which something is stored that end so.
    fn stored_files(&self, ending: &str) -> Vec<PathBuf> {
        let files = fs::read_dir(self.folder.path().join(DRAFTS)).unwrap();
        let files = files.map(|file| file.unwrap().path());
        let is_one = |file: &PathBuf| file.extension().is_some_and(|end| end == ending);
        files.filter(is_one).collect()
    }

    /// Let the file be written or not.
    fn set_writable(&self, is_writable: bool) {
        let mode = if is_writable { 0o644 } else { 0o444 };
        let file = self.folder.path().join("a");
        fs::set_permissions(file, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn strip(&mut self, pane: usize) -> Option<Strip> {
        let file = self.files[pane].clone();
        self.cx.update(|_, cx| Strip::of(file.read(cx), cx))
    }

    /// Put a line at the top of the first pane.
    fn go_to_line(&mut self, line: usize) {
        self.files[0].update(self.cx, |file, cx| file.go_to_line(line, cx));
        self.settle();
        assert_eq!(self.first_line(), line);
    }

    fn first_line(&mut self) -> usize {
        self.view(0).read_with(self.cx, |view, _| view.first_line())
    }

    /// What the line below the text says, and its buttons.
    fn says(&mut self, pane: usize) -> Option<(String, Vec<&'static str>)> {
        let strip = self.strip(pane)?;
        let buttons = strip.acts.iter().map(|act| act.words().1);
        Some((strip.words.clone(), buttons.collect()))
    }

    fn act(&mut self, pane: usize, act: Act) {
        let target = self.target();
        self.files[pane].update(self.cx, |file, cx| match act {
            Act::BringHere => file.bring_here(&target, cx),
            _ => {
                let view = file.surface().unwrap().clone();
                view.update(cx, |view, cx| view.act(act, cx));
            }
        });
        self.settle();
    }

    /// The smaller words below what is said.
    fn more(&mut self, pane: usize) -> String {
        self.strip(pane).unwrap().more.unwrap()
    }

    fn click(&mut self, pane: usize, button: &str) {
        let acts = self.strip(pane).unwrap().acts;
        let act = acts.into_iter().find(|act| act.words().1 == button);
        self.act(pane, act.unwrap());
    }
}

fn says(words: &str, buttons: &[&'static str]) -> Option<(String, Vec<&'static str>)> {
    Some((words.to_owned(), buttons.to_vec()))
}

#[gpui::test]
fn what_is_typed_is_stored_until_it_is_saved(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    assert!(!desk.is_unsaved());
    desk.keys(0, "enter x");
    desk.wait(SOON);
    assert!(desk.is_unsaved() && desk.has_draft());
    // The second letter comes before the save has run.
    desk.keys(0, "secondary-s y");
    assert_eq!(
        (desk.disk(), desk.text(0)),
        ("xone\n".into(), "xyone\n".into())
    );
    assert!(desk.is_unsaved());
    desk.keys(0, "secondary-s");
    assert_eq!(desk.disk(), "xyone\n");
    assert!(!desk.is_unsaved() && !desk.has_draft());
    assert_eq!(desk.says(0), None);
    // Undo is a change like any other then.
    desk.keys(0, "secondary-z");
    desk.wait(SOON);
    assert!(desk.is_unsaved() && desk.has_draft());
    // Also without a caret.
    desk.keys(0, "escape secondary-s");
    assert_eq!(desk.disk(), "one\n");
}

/// Without a caret the reader can be far from what they typed.
#[gpui::test]
fn only_a_step_that_was_made_takes_the_reader_to_it(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let text = |first: &str| first.to_owned() + &"line\n".repeat(300);
    desk.write(text("one\n"));
    desk.keys(0, "enter x escape secondary-s");
    assert_eq!(desk.disk(), text("xone\n"));
    desk.go_to_line(200);
    desk.keys(0, "secondary-shift-z");
    assert_eq!(desk.first_line(), 200, "there is none");
    desk.keys(0, "enter");
    desk.go_to_line(100);
    desk.keys(0, "secondary-shift-z");
    assert_eq!(desk.first_line(), 100, "nor is there with a caret");
    desk.keys(0, "escape");
    desk.go_to_line(200);

    desk.write(text("two\n"));
    desk.keys(0, "secondary-z");
    assert_eq!(desk.first_line(), 200);
    let (words, _) = desk.says(0).unwrap();
    assert!(words.starts_with("Those lines have changed"), "{words}");

    desk.keys(0, "enter y escape");
    desk.go_to_line(0);
    desk.keys(0, "secondary-z");
    assert_eq!(desk.text(0), text("two\n"));
    assert!(desk.first_line() > 100);
}

#[gpui::test]
fn only_one_pane_has_something_unsaved_in_a_file(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.open(1);
    desk.keys(0, "enter x");
    desk.keys(1, "enter y");
    assert_eq!(desk.text(1), "one\n");
    let elsewhere = says(ELSEWHERE, &[BRING]);
    assert_eq!((desk.says(0), desk.says(1)), (None, elsewhere.clone()));

    desk.keys(0, "secondary-s");
    assert_eq!((desk.text(1), desk.says(1)), ("xone\n".into(), None));
    desk.keys(1, "y");
    assert_eq!(desk.says(0), elsewhere);
    // It has let the file go, so nothing of the other one goes with it.
    desk.close(0);
    desk.wait(SOON);
    assert!(desk.is_unsaved() && desk.has_draft());
    desk.keys(1, "secondary-s");
    assert!(desk.disk().contains('y'));
}

#[gpui::test]
fn a_save_that_failed_is_said_until_one_succeeds(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.open(1);
    desk.set_writable(false);
    desk.keys(0, "enter x secondary-s");
    assert_eq!(desk.says(0), says(READ_ONLY, &["Try again"]));
    assert_eq!(
        desk.says(1),
        says(ELSEWHERE, &[BRING]),
        "nothing to try there"
    );
    desk.set_writable(true);
    desk.click(0, "Try again");
    assert_eq!((desk.says(0), desk.disk()), (None, "xone\n".into()));
}

/// Saved it could not be opened again.
#[gpui::test]
fn a_text_that_grew_too_large_is_not_saved_and_there_after_a_restart(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.store_in(desk.folder.path().join(DRAFTS));
    // 16 MB, to which the line that is there comes.
    let pasted = ("x".repeat(1023) + "\n").repeat(16 << 10);
    desk.cx
        .write_to_clipboard(ClipboardItem::new_string(pasted.clone()));
    desk.keys(0, "enter secondary-v secondary-s");
    let words = "Not saved: this text was 1 KB over the 16 MB that Code can open.";
    assert_eq!(desk.says(0), says(words, &["Try again"]));
    assert_eq!(desk.disk(), "one\n");
    desk.restart();
    desk.open(0);
    assert!(desk.text(0) == pasted + "one\n" && desk.is_unsaved());
}

/// It can be the only place that says where another program's text is.
#[gpui::test]
fn a_name_under_which_a_text_was_left_is_said_until_it_is_closed(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.keys(0, "enter x");
    let (target, left) = (desk.target(), Unwritten::Kept(".saving-1-2".into()));
    desk.cx
        .update(|_, cx| holders::failed(&target, vec![left], cx));
    let words = "aving was interrupted, and one version of this file is now in .saving-1-2.";
    let unsaved = format!("Not saved: s{words}");
    assert_eq!(desk.says(0), says(&unsaved, &["Try again"]));

    desk.keys(0, "secondary-s");
    let saved = says(&format!("S{words}"), &[]);
    assert_eq!(desk.says(0), saved);
    desk.close(0);
    desk.open(0);
    desk.open(1);
    assert_eq!((desk.says(0), desk.says(1)), (saved.clone(), saved));
    let Some(Act::CloseFailure(number)) = desk.strip(1).unwrap().closes else {
        panic!("it can be closed");
    };
    desk.cx
        .update(|_, cx| holders::close_failure(&target, number, cx));
    assert_eq!((desk.says(0), desk.says(1)), (None, None));
}

#[gpui::test]
fn nothing_is_written_over_another_text_without_an_answer(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.keys(0, "enter x");
    desk.write("two\n");
    let asked = says(CHANGED, &["Keep mine", "Use the new text"]);
    assert_eq!(desk.says(0), asked);
    let before = desk.strip(0).unwrap().acts[0];
    desk.write("three\n");
    // This was drawn before the text that they are asked about now.
    desk.act(0, before);
    desk.keys(0, "secondary-s");
    assert_eq!((desk.says(0), desk.disk()), (asked, "three\n".into()));
    desk.click(0, "Keep mine");
    assert_eq!(desk.says(0), None);
    desk.keys(0, "secondary-s");
    assert_eq!(desk.disk(), "xone\n");
}

#[gpui::test]
fn the_new_text_goes_in_once_theirs_is_kept(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.keys(0, "enter x");
    desk.write("two\n");
    // Below a file nothing can be stored.
    desk.store_in(desk.folder.path().join("a/drafts"));
    desk.click(0, "Use the new text");
    assert_eq!(desk.text(0), "xone\n");
    let more = desk.strip(0).unwrap().more.unwrap();
    assert!(more.starts_with("Your text could not be kept"), "{more}");

    desk.store_in(desk.folder.path().join("drafts"));
    let view = desk.view(0);
    desk.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.act(Act::UseNew, cx);
            // Before anything was kept.
            view.replace_text_in_range(None, "y", window, cx);
        });
    });
    desk.settle();
    assert_eq!((desk.text(0), desk.is_unsaved()), ("two\n".into(), false));
    assert_eq!(
        desk.kept(),
        ["xyone\n"],
        "what they had last, and only that"
    );
    let (words, buttons) = desk.says(0).unwrap();
    assert!(
        words.starts_with("Your text is in \"Not saved\" until "),
        "{words}"
    );
    assert_eq!(buttons, ["Copy it"]);
    desk.click(0, "Copy it");
    let copied = desk.cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("xyone\n"));
    desk.keys(0, "secondary-z");
    assert_eq!(desk.text(0), "two\n");
    desk.act(0, Act::ClosePutAway);
    let kept = vec!["xyone\n".to_owned()];
    assert_eq!(
        (desk.says(0), desk.kept()),
        (None, kept),
        "only the line goes"
    );
}

/// Another day the same file changes once more.
#[gpui::test]
fn that_a_text_was_not_kept_is_not_said_of_a_later_question(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.keys(0, "enter x");
    desk.write("two\n");
    // Below a file nothing can be stored.
    desk.store_in(desk.folder.path().join("a/drafts"));
    desk.click(0, "Use the new text");
    assert!(desk.more(0).starts_with("Your text could not be kept"));
    desk.click(0, "Keep mine");
    desk.keys(0, "secondary-s y");
    assert_eq!(desk.disk(), "xone\n");
    desk.write("three\n");
    assert_eq!(desk.more(0), "Yours is then kept for 30 days.");
}

#[gpui::test]
fn a_file_that_is_gone_leaves_what_was_typed_until_it_is_given_up(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.keys(0, "enter x");
    fs::remove_file(desk.folder.path().join("a")).unwrap();
    desk.refresh(&Base::Same);
    let gone = says(GONE, &["Save it again", "Copy it", "Discard"]);
    assert_eq!(
        (desk.says(0), desk.text(0)),
        (gone.clone(), "xone\n".into())
    );

    // Below a file nothing can be stored.
    let blocked = desk.folder.path().join("blocked");
    fs::write(&blocked, "").unwrap();
    desk.store_in(blocked.join("drafts"));
    desk.click(0, "Discard");
    assert_eq!((desk.says(0), desk.text(0)), (gone, "xone\n".into()));

    desk.store_in(desk.folder.path().join("drafts"));
    desk.click(0, "Discard");
    let message = Some("This file is no longer there".to_owned());
    assert_eq!((desk.message(), desk.says(0)), (message, None));
    assert!(!desk.is_unsaved() && !desk.has_draft());
    assert_eq!(desk.kept(), ["xone\n"]);
}

#[gpui::test]
fn a_file_without_a_text_is_said_to_be_so_once_nothing_is_unsaved(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    desk.keys(0, "enter x");
    fs::remove_file(desk.folder.path().join("a")).unwrap();
    desk.refresh(&Base::Same);
    assert_eq!(desk.message(), None);
    desk.keys(0, "secondary-z");
    let message = desk.message();
    assert_eq!(message.as_deref(), Some("This file is no longer there"));

    // The signs for its broken bytes must not come where somebody types.
    desk.write("one\n");
    desk.keys(0, "enter x secondary-s");
    assert_eq!(desk.disk(), "xone\n");
    desk.write(b"caf\xe9\n");
    let message = desk.message();
    assert_eq!(message.as_deref(), Some("This file is not UTF-8 text"));
}

#[gpui::test]
fn who_types_keeps_view_and_steps_when_another_base_comes(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let first = desk.view(0);
    desk.keys(0, "enter");
    desk.refresh(&Base::Empty);
    assert_eq!((desk.view(0), desk.base()), (first.clone(), String::new()));
    desk.keys(0, "x");
    desk.refresh(&Base::Same);
    assert_eq!((desk.view(0), desk.base()), (first, "one\n".into()));
    desk.keys(0, "secondary-z y");
    assert_eq!(desk.text(0), "yone\n");
}

/// Git says that the file has not changed, but it can have been asked before that
/// was so.
#[gpui::test]
fn what_was_saved_is_the_base_only_once_git_knows_it(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let git_asked = |at: Instant, desk: &mut Desk| {
        desk.files[0].update(desk.cx, |file, _| file.set_git_asked(Some(at)));
        desk.refresh(&Base::Same);
    };
    git_asked(Instant::now(), &mut desk);
    let before = Instant::now();
    desk.keys(0, "enter x secondary-s y");
    assert_eq!(
        (desk.disk(), desk.base()),
        ("xone\n".into(), "one\n".into())
    );
    git_asked(before, &mut desk);
    assert_eq!(desk.base(), "one\n");
    // It was committed meanwhile.
    git_asked(Instant::now(), &mut desk);
    assert_eq!(
        (desk.base(), desk.text(0)),
        ("xone\n".into(), "xyone\n".into())
    );
}

#[gpui::test]
fn a_text_without_a_letter_is_one_to_who_typed_in_it(cx: &mut TestAppContext) {
    let mut desk = Desk::new(cx);
    let view = desk.view(0);
    desk.keys(0, "enter secondary-a backspace escape");
    assert_eq!((desk.message(), desk.view(0)), (None, view.clone()));
    let below = point(px(200.0), px(100.0));
    desk.cx.simulate_click(below, Modifiers::none());
    desk.keys(0, "secondary-z");
    assert_eq!(desk.text(0), "one\n");

    desk.write("");
    assert_eq!((desk.message(), desk.view(0)), (None, view));
    desk.keys(0, "x secondary-s");
    assert_eq!(desk.disk(), "x");
}
