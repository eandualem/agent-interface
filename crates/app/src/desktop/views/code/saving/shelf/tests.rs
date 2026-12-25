//! The list in a pane, over a repository on the disk.

use std::{cell::Cell, collections::BTreeMap, fs, path::PathBuf, rc::Rc, sync::Arc};

use agent_interface_code::place;
use agent_interface_code_text::unsaved::Draft;
use futures::executor::block_on;
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, WindowHandle};

use super::*;
use crate::desktop::views::{
    Section, View, ViewKind,
    code::{saving::store::Store, test_support::*},
    test_core,
};

const CHOICE: &str = "code-not-saved";
const ROW: &str = "code-not-saved-row";
const COPY: &str = "code-not-saved-copy";
const DELETE: &str = "code-not-saved-delete";
const CONFIRM: &str = "code-not-saved-confirm";

struct Pane<'a> {
    folder: tempfile::TempDir,
    top: PathBuf,
    window: WindowHandle<Code>,
    visual: VisualTestContext,
    cx: &'a mut TestAppContext,
}

impl<'a> Pane<'a> {
    /// The list with one repository. Its file `a` is long and has not changed.
    fn new(cx: &'a mut TestAppContext) -> Self {
        let (folder, top, repos) = repository(cx);
        let (window, visual) = test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos, Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code
        });
        let mut pane = Self {
            folder,
            top,
            window,
            visual,
            cx,
        };
        pane.draw();
        pane
    }

    fn draw(&mut self) {
        test_core::draw_window(&mut self.visual);
    }

    /// Wait until this is so, and draw what there is then.
    fn wait(&mut self, is_so: impl FnMut(&Code, &App) -> bool) {
        wait_code_cx(self.cx, &self.window, is_so);
        self.draw();
    }

    fn wait_for_the_file(&mut self) {
        self.wait(|code, cx| {
            let file = code.file.read(cx);
            let open = code.open.as_ref();
            open.is_some_and(|open| open.is_idle() && open.tree.is_some())
                && file.is_idle()
                && file.surface().is_some()
        });
    }

    fn update(&mut self, update: impl FnOnce(&mut Code, &mut Window, &mut Context<Code>)) {
        self.window.update(&mut self.visual, update).unwrap();
        self.draw();
    }

    fn read<R>(&self, read: impl FnOnce(&Code, &App) -> R) -> R {
        self.window.read_with(&self.visual, read).unwrap()
    }

    fn target(&self, path: &str) -> Target {
        Target {
            worktree: self.top.clone(),
            path: path.to_owned(),
        }
    }

    fn store(&mut self) -> Arc<Store> {
        self.visual
            .update(|_, cx| holders::store(cx).expect("a store"))
    }

    /// Type an `x` in the file `a`, far down, read on elsewhere and go back to the list.
    fn leave_unsaved(&mut self) {
        let Target { worktree, path } = self.target("a");
        let common = place::find(&worktree).unwrap().common;
        self.update(|code, _, cx| {
            code.open_worktree(common, worktree, cx);
            code.select_file(path, cx);
        });
        self.wait_for_the_file();
        let go_to = |line: usize| {
            move |code: &mut Code, window: &mut Window, cx: &mut Context<Code>| {
                code.file.update(cx, |file, cx| file.go_to_line(line, cx));
                code.focus_file(window, cx);
            }
        };
        self.update(go_to(200));
        self.visual.simulate_keystrokes("enter x");
        self.update(go_to(50));
        self.update(|code, _, cx| code.back(cx));
    }

    /// The app ends, and is started again with these texts in its store.
    fn restart(&mut self) {
        let store = Store::new(self.folder.path().join("drafts")).unwrap();
        self.visual.update(|_, cx| holders::restart(store, cx));
        self.wait(|_, cx| !is_empty(cx));
    }

    fn is_drawn(&mut self, part: &'static str) -> bool {
        self.visual.debug_bounds(part).is_some()
    }

    fn click(&mut self, part: &'static str) {
        let at = self.visual.debug_bounds(part).expect(part).center();
        self.visual.simulate_click(at, Modifiers::none());
        self.draw();
    }

    /// Press keys with the keyboard in the list.
    fn keys(&mut self, keys: &str) {
        self.update(|code, window, cx| code.focus(window, cx));
        self.visual.simulate_keystrokes(keys);
        self.draw();
    }

    /// Whether some words in the pane start so.
    fn says(&self, start: &str) -> bool {
        self.read(|code, _| {
            let selection = code.text_selection.borrow();
            selection.texts().iter().any(|text| text.starts_with(start))
        })
    }

    /// What the button has put into the clipboard.
    fn copied(&mut self) -> Option<String> {
        self.click(COPY);
        self.visual
            .read_from_clipboard()
            .and_then(|item| item.text())
    }

    fn stored_files(&self) -> Vec<PathBuf> {
        let files = fs::read_dir(self.folder.path().join("drafts")).unwrap();
        files.map(|file| file.unwrap().path()).collect()
    }
}

/// A repository that was looked at, its top and a folder for all of it. What is typed
/// is stored there too.
fn repository(cx: &mut TestAppContext) -> (tempfile::TempDir, PathBuf, Entity<Repositories>) {
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let top = folder.path().join("shelf-repo");
    init_repo(&top, "initial");
    fs::write(top.join("a"), "line\n".repeat(300)).unwrap();
    fixtures::git(&top, &["add", "-A"]);
    fixtures::git(&top, &["commit", "-qm", "a long file"]);
    let top = top.canonicalize().unwrap();
    let store = Store::new(folder.path().join("drafts")).unwrap();
    cx.update(|cx| holders::use_store(store, cx));

    let (repos, _) = new_test_repos("p-shelf", BTreeMap::new(), cx);
    wait_for(cx, &repos, |repos| repos.known_loaded);
    repos.update(cx, |repos, cx| {
        repos.pane_shown(1, vec![top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |repos| !repos.scanning && repos.scanned_once);
    (folder, top, repos)
}

/// A file of a worktree that is not there any more.
fn gone() -> Target {
    Target {
        worktree: "/gone".into(),
        path: "src/b".to_owned(),
    }
}

fn leave_in_a_gone_worktree(pane: &mut Pane) {
    let draft = Draft::from_bytes(b"code-text draft 1\n0 0 5 0\ntyped").unwrap();
    let told = pane.store().put(gone(), Some(draft));
    block_on(told).unwrap().result.unwrap();
    pane.restart();
}

#[gpui::test]
fn the_choice_is_there_as_long_as_something_is_in_it(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    assert!(!pane.is_drawn(CHOICE));
    pane.leave_unsaved();
    assert!(pane.is_drawn(CHOICE) && !pane.is_drawn(ROW));
    pane.click(CHOICE);
    assert!(pane.is_drawn(ROW));
    // The repository that they would open is not to be seen.
    pane.keys("down enter");
    assert!(!pane.read(|code, _| code.is_open()));

    // The last row goes, as with a save in another pane.
    let target = pane.target("a");
    pane.visual.update(|_, cx| drop(left::take(&target, cx)));
    pane.draw();
    assert!(!pane.is_drawn(CHOICE) && !pane.is_drawn(ROW));
    pane.keys("down enter");
    assert!(pane.read(|code, _| code.is_open()));

    // It was not chosen again since.
    pane.leave_unsaved();
    assert!(pane.is_drawn(CHOICE) && !pane.is_drawn(ROW));
    test_core::close_window(&mut pane.visual, pane.window);
}

/// Nothing in the files column leads to it, as Git knows of no change.
#[gpui::test]
fn a_click_opens_the_file_where_somebody_typed_last(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    pane.leave_unsaved();
    pane.click(CHOICE);
    pane.click(ROW);
    pane.wait_for_the_file();
    let (path, changed, line) = pane.read(|code, cx| {
        let open = code.open.as_ref().unwrap();
        let changed = open.read.as_ref().unwrap().changes.files.len();
        (open.file.clone(), changed, code.file.read(cx).position(cx))
    });
    assert_eq!((path.as_deref(), changed), (Some("a"), 0));
    assert!(line > 100, "{line} is where it was read last");

    // The keyboard is in the text, and the cursor where it was.
    pane.visual.simulate_keystrokes("enter y");
    let text = pane.read(|code, cx| {
        let [text, _] = code.file.read(cx).surface().unwrap().read(cx).texts();
        whole(&text)
    });
    assert!(text.contains("\nxyline\n"));
    test_core::close_window(&mut pane.visual, pane.window);
}

#[gpui::test]
fn what_no_file_leads_to_can_be_copied_and_deleted(cx: &mut TestAppContext) {
    for is_kept in [false, true] {
        let mut pane = Pane::new(cx);
        if is_kept {
            // The file was deleted since, or never saved.
            let (store, target) = (pane.store(), pane.target("src/b"));
            store.keep(&target, Whose::Mine, now(), b"typed").unwrap();
            pane.restart();
        } else {
            leave_in_a_gone_worktree(&mut pane);
        }
        pane.click(CHOICE);
        assert!(!pane.is_drawn(ROW), "it cannot be opened");
        assert_eq!(pane.says("Your text, kept until "), is_kept);
        assert_eq!(pane.copied().as_deref(), Some("typed"));

        // Escape closes the question, and nothing has gone.
        pane.click(DELETE);
        assert!(pane.is_drawn(CONFIRM));
        pane.keys("escape");
        assert!(!pane.is_drawn(CONFIRM) && pane.is_drawn(DELETE));
        assert_eq!(pane.stored_files().len(), 1);

        pane.click(DELETE);
        pane.click(CONFIRM);
        pane.wait(|_, cx| is_empty(cx));
        assert!(!pane.is_drawn(CHOICE) && !pane.is_drawn(DELETE));
        assert!(pane.stored_files().is_empty());
        test_core::close_window(&mut pane.visual, pane.window);
    }
}

/// Its bytes would come out as other ones, so the row says where they are.
#[gpui::test]
fn what_is_no_text_cannot_be_copied_and_is_named(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    // Only a look at all of the second one tells.
    let long = [vec![b'a'; 100_000], vec![0xff]].concat();
    for (bytes, looks_like_one) in [(vec![0xff], false), (long, true)] {
        let (store, target) = (pane.store(), pane.target("a.png"));
        let kept = store.keep(&target, Whose::Theirs, now(), &bytes).unwrap();
        pane.restart();
        pane.click(CHOICE);
        assert_eq!(pane.is_drawn(COPY), looks_like_one);
        if looks_like_one {
            pane.visual
                .write_to_clipboard(ClipboardItem::new_string("before".to_owned()));
            assert_eq!(pane.copied().as_deref(), Some("before"));
        }
        let file = kept.file.to_string_lossy();
        assert!(!pane.is_drawn(COPY) && pane.says(&file));
        assert!(pane.is_drawn(DELETE) && pane.says("Another program's text, kept until "));
        store.forget(&kept).unwrap();
    }
    test_core::close_window(&mut pane.visual, pane.window);
}

/// It was saved in another pane, and is typed in once more later.
#[gpui::test]
fn a_question_does_not_come_back_with_its_row(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    // One that stays, or the list goes too.
    pane.leave_unsaved();
    leave_in_a_gone_worktree(&mut pane);
    pane.click(CHOICE);
    pane.click(DELETE);
    // The search lies behind the question.
    pane.keys("/");
    let is_searching = pane.window.update(&mut pane.visual, |code, window, cx| {
        code.search.read(cx).focus.is_focused(window)
    });
    assert!(pane.is_drawn(CONFIRM) && !is_searching.unwrap());
    for holder in [None, Some(Holder::Stored)] {
        pane.visual
            .update(|_, cx| holders::pass_to(&gone(), holder, cx));
        pane.draw();
        assert!(!pane.is_drawn(CONFIRM));
    }
    assert!(pane.is_drawn(DELETE));
    test_core::close_window(&mut pane.visual, pane.window);
}

/// A click anywhere in a pane does that, and the window then asks the pane.
#[gpui::test]
fn escape_closes_the_question_also_while_the_window_has_the_keyboard(cx: &mut TestAppContext) {
    let (_folder, top, repos) = repository(cx);
    let mut harness = test_core::BoundViewHarness::open_configured(
        "code-shelf",
        View::of(ViewKind::Reports),
        |_| {},
        |pane, window, cx| {
            pane.folders = Rc::new(move |_| vec![top.clone()]);
            pane.code_repos = Some(repos);
            pane.open_section(Section::Code, window, cx);
        },
        cx,
    );
    let visual = &mut harness.visual;
    visual.update(|_, cx| holders::pass_to(&gone(), Some(Holder::Stored), cx));
    test_core::draw_window(visual);
    for part in [CHOICE, DELETE] {
        let at = visual.debug_bounds(part).expect(part).center();
        visual.simulate_click(at, Modifiers::none());
        test_core::draw_window(visual);
    }
    assert!(visual.debug_bounds(CONFIRM).is_some());
    let escape = gpui::Keystroke::parse("escape").unwrap();
    let is_used = harness
        .window
        .update(visual, |pane, window, cx| pane.key(&escape, window, cx));
    test_core::draw_window(visual);
    assert!(is_used.unwrap() && visual.debug_bounds(CONFIRM).is_none());
    assert!(visual.debug_bounds(DELETE).is_some(), "Code is left");
    harness.finish();
}

#[gpui::test]
fn a_row_stays_and_says_so_if_its_text_could_not_be_deleted(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    leave_in_a_gone_worktree(&mut pane);
    // Nothing deletes a folder in its place.
    let draft = pane.stored_files().remove(0);
    fs::remove_file(&draft).unwrap();
    fs::create_dir(&draft).unwrap();
    pane.click(CHOICE);
    pane.click(DELETE);
    pane.click(CONFIRM);
    pane.wait(|code, _| code.not_saved.failed.is_some());
    assert!(pane.is_drawn(DELETE) && pane.says("It could not be deleted: "));
    test_core::close_window(&mut pane.visual, pane.window);
}
