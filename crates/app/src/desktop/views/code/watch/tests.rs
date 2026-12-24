use std::{
    collections::{BTreeMap, VecDeque},
    fs,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use agent_interface_code::{place, tree::VisibleRow};
use gpui::{Entity, TestAppContext, VisualTestContext, WindowHandle, point, px, size};

use super::*;
use crate::desktop::views::{
    code::{files::FILE_ROW_HEIGHT, saving::holders, surface::SurfaceEvent, test_support::*, *},
    test_core,
};

/// Where each read of one kind comes by when it begins.
#[derive(Default)]
struct Gates {
    passed: AtomicUsize,
    /// What holds the next ones, in their order.
    shut: Mutex<VecDeque<Arc<TestGate>>>,
}

impl Gates {
    fn pass(&self) {
        self.passed.fetch_add(1, Ordering::SeqCst);
        let gate = self.shut.lock().unwrap().pop_front();
        if let Some(gate) = gate {
            gate.pause();
        }
    }

    fn passed(&self) -> usize {
        self.passed.load(Ordering::SeqCst)
    }

    /// Hold the next read that has no gate yet.
    fn hold(&self) -> Arc<TestGate> {
        let gate = TestGate::new();
        self.shut.lock().unwrap().push_back(Arc::clone(&gate));
        gate
    }
}

/// A worktree that is open in a pane, with `a.rs` chosen, which has changed.
/// The test says what its watch tells.
struct Pane {
    _dir: tempfile::TempDir,
    common: PathBuf,
    top: PathBuf,
    repos: Entity<Repositories>,
    window: WindowHandle<Code>,
    visual: VisualTestContext,
    visible: Rc<Cell<bool>>,
    /// The reads of the changes that the pane has begun.
    reads: Arc<Gates>,
    trees: Arc<Gates>,
    /// Whether a tree fails once it is let through.
    trees_fail: Arc<AtomicBool>,
}

/// A hundred lines, some of them changed.
fn lines(changed: &[usize]) -> String {
    let line = |n| match changed.contains(&n) {
        true => format!("changed {n}\n"),
        false => format!("line {n}\n"),
    };
    (0..100).map(line).collect()
}

impl Pane {
    fn new(cx: &mut TestAppContext) -> Self {
        let mut pane = Self::closed(cx);
        pane.open(cx);
        pane
    }

    /// Everything is read, and nothing open yet.
    fn closed(cx: &mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("followed");
        init_repo(&top, "initial");
        for name in ["a.rs", "b.rs"] {
            fs::write(top.join(name), lines(&[])).unwrap();
        }
        fixtures::git(&top, &["add", "-A"]);
        fixtures::git(&top, &["commit", "-qm", "files"]);
        fs::write(top.join("a.rs"), lines(&[90])).unwrap();
        let top = top.canonicalize().unwrap();
        let common = place::find(&top).unwrap().common;

        let (repos, _) = new_test_repos("p-followed", BTreeMap::new(), cx);
        wait_for(cx, &repos, |repos| repos.known_loaded);
        repos.update(cx, |repos, cx| {
            repos.pane_shown(1, vec![top.clone()], Some(Vec::new()), cx);
        });
        wait_for(cx, &repos, |repos| !repos.scanning && repos.scanned_once);

        let visible = Rc::new(Cell::new(true));
        let (reads, trees) = (Arc::<Gates>::default(), Arc::<Gates>::default());
        let trees_fail = Arc::new(AtomicBool::new(false));
        let (window, visual) = test_core::open_window(cx, |window, cx| {
            let mut code = Code::new(repos.clone(), visible.clone(), window, cx);
            let reads = Arc::clone(&reads);
            code.read_gate = Some(Arc::new(move |_| reads.pass()));
            let (trees, fail) = (Arc::clone(&trees), Arc::clone(&trees_fail));
            code.tree_hook = Some(Arc::new(move |_| {
                trees.pass();
                fail.load(Ordering::SeqCst).then(|| NO_TREE.to_owned())
            }));
            code.set_shown(true, cx);
            code
        });
        visual.simulate_resize(size(px(1000.0), px(320.0)));
        Self {
            _dir: dir,
            common,
            top,
            repos,
            window,
            visual,
            visible,
            reads,
            trees,
            trees_fail,
        }
    }

    fn open(&mut self, cx: &mut TestAppContext) {
        self.begin_to_open();
        self.settle(cx);
        assert_eq!(self.text(), Some(lines(&[90])));
    }

    fn begin_to_open(&mut self) {
        let (common, top) = (self.common.clone(), self.top.clone());
        self.code(|code, cx| {
            code.open_worktree(common, top, cx);
            if !code.watches {
                code.open.as_mut().unwrap().watched.by_hand = Some(ByHand {
                    complete: true,
                    active: true,
                });
            }
        });
    }

    fn code<R>(&mut self, act: impl FnOnce(&mut Code, &mut Context<Code>) -> R) -> R {
        let done = self
            .window
            .update(&mut self.visual, |code, _, cx| act(code, cx));
        done.unwrap()
    }

    fn by_hand(&mut self, act: impl FnOnce(&mut ByHand)) {
        self.code(|code, _| {
            let open = code.open.as_mut().unwrap();
            act(open.watched.by_hand.as_mut().unwrap());
        });
    }

    fn write(&self, name: &str, text: &str) {
        fs::write(self.top.join(name), text).unwrap();
    }

    /// The watch names these files, which have just changed.
    fn tell(&mut self, names: &[&str]) {
        let touched = Touched {
            paths: names.iter().map(PathBuf::from).collect(),
            ..Touched::default()
        };
        let token = self.code(|code, _| code.open.as_ref().unwrap().watched.token);
        self.tell_for(token, touched);
    }

    fn tell_for(&mut self, token: u64, touched: Touched) {
        let at = Instant::now();
        self.code(|code, _| {
            let told = OpenEvent::Touched { token, touched, at };
            assert!(code.open_tx.unbounded_send(told).is_ok());
        });
        self.visual.run_until_parked();
    }

    /// The watch says that Git's own records have changed.
    fn tell_git(&mut self) {
        let touched = Touched {
            git: true,
            ..Touched::default()
        };
        let token = self.code(|code, _| code.open.as_ref().unwrap().watched.token);
        self.tell_for(token, touched);
    }

    /// Hold the next read of the changes that has no gate yet.
    fn hold(&self) -> Arc<TestGate> {
        self.reads.hold()
    }

    fn reads(&self) -> usize {
        self.reads.passed()
    }

    /// The last good read of the changes is older than what counts as fresh.
    fn grow_old(&mut self) {
        let (common, top) = (self.common.clone(), self.top.clone());
        self.repos.update(&mut self.visual, |repos, _| {
            let state = repos.repos.get_mut(&common).unwrap();
            let long_ago = Instant::now() - WORKTREE_FRESH - Duration::from_secs(1);
            state.worktree_read_at.insert(top, long_ago);
        });
    }

    fn show_again(&mut self, cx: &mut TestAppContext) {
        self.visible.set(true);
        self.code(|code, cx| code.wake(cx));
        self.settle(cx);
    }

    /// Wait until everything there is to read is read and drawn.
    fn settle(&mut self, cx: &mut TestAppContext) {
        wait_code_cx(cx, &self.window, |code, cx| {
            let open = code.open.as_ref().unwrap();
            let is_behind = open.watched.turn.is_behind() || open.watched.tree_turn.is_behind();
            open.is_idle() && !is_behind && code.file.read(cx).is_idle()
        });
        test_core::draw_window(&mut self.visual);
    }

    /// Wait until so many files stand under Changed.
    fn wait_changed(&self, count: usize, cx: &mut TestAppContext) {
        wait_code(cx, &self.window, |code| {
            let read = code.open.as_ref().unwrap().read.as_ref().unwrap();
            read.rows.len() == count
        });
    }

    fn text(&mut self) -> Option<String> {
        self.code(|code, cx| code.file.read(cx).text())
    }

    /// What stands in place of the text.
    fn words(&mut self) -> Option<String> {
        self.code(|code, cx| code.file.read(cx).message().map(str::to_owned))
    }

    fn view(&mut self) -> gpui::EntityId {
        self.code(|code, cx| code.file.read(cx).surface().unwrap().entity_id())
    }

    /// The files in the column under Changed, with the lines added.
    fn changed(&mut self) -> Vec<(String, Option<u64>)> {
        self.code(|code, _| {
            let read = code.open.as_ref().unwrap().read.as_ref().unwrap();
            let rows = read.rows.iter();
            rows.map(|row| (row.path.clone(), row.added)).collect()
        })
    }

    /// The rows under All files, with how each file changed and the lines added.
    fn rows(&mut self) -> Vec<String> {
        let words = |row: VisibleRow<'_>| match row.change {
            Some(change) => {
                let added = change.added.unwrap_or(0);
                format!("{} {:?} +{added}", row.path, change.status)
            }
            None => row.path.to_owned(),
        };
        self.code(|code, _| {
            let tree = &code.open.as_ref().unwrap().tree.as_ref().unwrap().tree;
            let rows = (0..tree.visible_len()).filter_map(|at| tree.visible_row(at));
            rows.map(words).collect()
        })
    }

    /// Press keys with the keyboard in the open file.
    fn keys(&mut self, keys: &str) {
        let focus = self.code(|code, cx| code.file.focus_handle(cx));
        self.visual.update(|window, cx| window.focus(&focus, cx));
        self.visual.simulate_keystrokes(keys);
    }

    /// Save something in `a.rs`, which was deleted and is back, while the changes that
    /// are there still name it as deleted. The next read of them is held by what this
    /// gives back.
    fn save_what_was_deleted(&mut self, cx: &mut TestAppContext) -> Arc<TestGate> {
        self.keys("enter x");
        fs::remove_file(self.top.join("a.rs")).unwrap();
        self.tell(&["a.rs"]);
        self.settle(cx);
        self.write("a.rs", &lines(&[90]));
        let gate = self.hold();
        self.tell(&["a.rs"]);
        gate.wait_entered(cx);
        wait_code_cx(cx, &self.window, |code, cx| code.file.read(cx).is_idle());
        self.keys("secondary-s");
        wait_code_cx(cx, &self.window, |code, cx| {
            fs::read_to_string(self.top.join("a.rs")).unwrap() != lines(&[90])
                && !holders::is_unsaved(&self.top, "a.rs", cx)
                && code.file.read(cx).is_idle()
        });
        gate
    }

    fn make_forty_files(&mut self) {
        for number in 10..50 {
            self.write(&format!("m{number}.rs"), "new\n");
        }
        self.tell(&["m10.rs"]);
    }

    /// Make forty files, and scroll this list down.
    fn scroll_down(&mut self, mode: FilesMode, cx: &mut TestAppContext) {
        self.make_forty_files();
        self.settle(cx);
        self.code(|code, cx| code.set_files_mode(mode, cx));
        self.scroll();
        self.settle(cx);
    }

    /// Scroll the column down until a quarter of the row at 10 is cut off.
    fn scroll(&mut self) {
        self.code(|code, _| {
            let down = px(-10.25 * FILE_ROW_HEIGHT);
            let open = code.open.as_ref().unwrap();
            open.files_scroll.set_offset(point(px(0.0), down));
        });
    }

    /// The first row in sight, and which part of it is cut off.
    fn first_row(&mut self) -> (String, f32) {
        self.code(|code, _| {
            let open = code.open.as_ref().unwrap();
            let down = -f32::from(open.files_scroll.offset().y) / FILE_ROW_HEIGHT;
            let at = down as usize;
            let path = match open.mode {
                FilesMode::Changed => open.read.as_ref().unwrap().rows[at].path.as_str(),
                FilesMode::AllFiles => {
                    let tree = &open.tree.as_ref().unwrap().tree;
                    tree.visible_row(at).unwrap().path
                }
            };
            (path.to_owned(), down.fract())
        })
    }
}

#[gpui::test]
fn an_open_file_and_its_counts_follow_what_is_written(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    pane.code(|code, cx| {
        code.set_files_mode(FilesMode::AllFiles, cx);
        code.file.update(cx, |file, cx| file.go_to_line(40, cx));
    });
    pane.settle(cx);
    let view = pane.view();
    assert_eq!(pane.changed(), [("a.rs".to_owned(), Some(1))]);

    let text = "new\n".repeat(3) + &lines(&[90]);
    pane.write("a.rs", &text);
    pane.tell(&["a.rs"]);
    pane.settle(cx);
    assert_eq!(pane.text(), Some(text));
    assert_eq!(pane.view(), view);
    let line = pane.code(|code, cx| code.file.read(cx).position(cx));
    assert_eq!(line, 43, "the line that was at the top still is");
    assert_eq!(pane.changed(), [("a.rs".to_owned(), Some(4))]);
    assert_eq!(pane.reads(), 1);
}

#[gpui::test]
fn the_first_change_of_a_file_comes_with_its_marks(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    pane.code(|code, cx| {
        code.set_files_mode(FilesMode::AllFiles, cx);
        code.select_file("b.rs".to_owned(), cx);
    });
    pane.settle(cx);
    let view = pane.view();
    let marks = Rc::new(Cell::new(0));
    pane.code(|code, cx| {
        let marks = Rc::clone(&marks);
        let surface = code.file.read(cx).surface().unwrap().clone();
        cx.subscribe(&surface, move |_, _, event: &SurfaceEvent, _| {
            if let SurfaceEvent::Moved { of, .. } = event {
                marks.set(*of);
            }
        })
        .detach();
    });

    let gate = pane.hold();
    pane.write("b.rs", &lines(&[2]));
    pane.tell(&["b.rs"]);
    gate.wait_entered(cx);
    wait_code_cx(cx, &pane.window, |code, cx| code.file.read(cx).is_idle());
    let before = Some(lines(&[]));
    assert_eq!(pane.text(), before, "nobody knows yet what changed in it");
    gate.release();
    pane.settle(cx);
    assert_eq!(pane.text(), Some(lines(&[2])));
    assert_eq!((pane.view(), marks.get()), (view, 1));
}

#[gpui::test]
fn what_is_written_during_a_read_asks_for_exactly_one_more(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let gate = pane.hold();
    pane.tell(&["a.rs"]);
    gate.wait_entered(cx);
    for name in ["c.rs", "d.rs", "e.rs"] {
        pane.write(name, "new\n");
        pane.tell(&[name]);
    }
    assert_eq!(pane.reads(), 1, "it goes to its end");
    gate.release();
    pane.settle(cx);
    assert_eq!(pane.reads(), 2);
    let names: Vec<_> = pane.changed().into_iter().map(|(name, _)| name).collect();
    assert_eq!(names, ["a.rs", "c.rs", "d.rs", "e.rs"]);
}

/// The read was begun before the commit, and its repository looked at.
#[gpui::test]
fn a_commit_during_a_read_is_not_missed(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let gate = pane.hold();
    pane.tell(&["a.rs"]);
    gate.wait_entered(cx);
    fixtures::git(&pane.top, &["commit", "-qam", "second"]);
    pane.tell_git();
    gate.release();
    pane.settle(cx);
    assert!(pane.changed().is_empty());
    assert_eq!(pane.reads(), 2);
}

#[gpui::test]
fn a_hidden_pane_reads_nothing_and_catches_up_when_it_is_shown(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    pane.visible.set(false);
    pane.write("a.rs", &lines(&[90, 91]));
    pane.tell(&["a.rs"]);
    pane.write("c.rs", "new\n");
    pane.tell(&["c.rs"]);
    pane.by_hand(|hand| assert!(!hand.active, "it pauses"));
    assert_eq!((pane.reads(), pane.text()), (0, Some(lines(&[90]))));

    pane.show_again(cx);
    pane.by_hand(|hand| assert!(hand.active));
    assert_eq!((pane.reads(), pane.text()), (1, Some(lines(&[90, 91]))));
    let changed = [("a.rs".to_owned(), Some(2)), ("c.rs".to_owned(), Some(1))];
    assert_eq!(pane.changed(), changed);

    // Another pane has read them before this one is shown.
    pane.visible.set(false);
    pane.tell(&["a.rs"]);
    let (common, top) = (pane.common.clone(), pane.top.clone());
    pane.repos.update(cx, |repos, _| {
        let state = repos.repos.get_mut(&common).unwrap();
        state.worktree_read_at.insert(top, Instant::now());
    });
    pane.show_again(cx);
    assert_eq!(pane.reads(), 1);
}

#[gpui::test]
fn old_changes_are_read_again_only_where_not_every_change_is_told(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    pane.grow_old();
    pane.show_again(cx);
    // On a Mac a file that is kept open is not told, so there it is read now.
    let on_a_mac = usize::from(cfg!(target_os = "macos"));
    assert_eq!(pane.reads(), on_a_mac);

    pane.by_hand(|hand| hand.complete = false);
    pane.show_again(cx);
    assert_eq!(pane.reads(), 1);
}

const FAILED: &str = "Git failed to read changes";
const NO_TREE: &str = "Could not read the files";

#[gpui::test]
fn a_read_that_fails_while_files_are_written_shows_it_only_the_second_time(
    cx: &mut TestAppContext,
) {
    let mut pane = Pane::new(cx);
    let view = pane.view();
    let index = pane.common.join("index");
    let good = fs::read(&index).unwrap();
    let gates = [pane.hold(), pane.hold(), pane.hold()];
    pane.tell(&["a.rs"]);
    gates[0].wait_entered(cx);
    fs::write(&index, "broken").unwrap();
    pane.tell(&["a.rs"]);
    gates[0].release();

    gates[1].wait_entered(cx);
    assert_eq!((pane.words(), pane.view()), (None, view));
    pane.tell(&["a.rs"]);
    gates[1].release();

    gates[2].wait_entered(cx);
    assert_eq!(pane.words().as_deref(), Some(FAILED));
    fs::write(&index, good).unwrap();
    gates[2].release();
    pane.settle(cx);
    assert_eq!((pane.words(), pane.text()), (None, Some(lines(&[90]))));
    assert_eq!(pane.reads(), 3);
}

#[gpui::test]
fn a_read_that_fails_in_a_hidden_pane_is_tried_again_and_not_told(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let view = pane.view();
    let index = pane.common.join("index");
    let good = fs::read(&index).unwrap();
    let gate = pane.hold();
    pane.tell(&["a.rs"]);
    gate.wait_entered(cx);
    fs::write(&index, "broken").unwrap();
    pane.visible.set(false);
    pane.tell(&["a.rs"]);
    gate.release();
    wait_code(cx, &pane.window, |code| {
        code.open.as_ref().unwrap().is_idle()
    });
    // Another pane on this worktree would show it.
    pane.repos.read_with(cx, |repos, _| {
        assert_eq!(repos.worktree_error(&pane.common, &pane.top), None);
    });

    fs::write(&index, good).unwrap();
    pane.show_again(cx);
    assert_eq!((pane.words(), pane.view()), (None, view));
    assert_eq!(pane.reads(), 2);
}

#[gpui::test]
fn a_good_read_of_another_pane_parts_two_failures(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let view = pane.view();
    let index = pane.common.join("index");
    let good = fs::read(&index).unwrap();
    let gates = [pane.hold(), pane.hold(), pane.hold()];
    // Hidden, so that it does not try again by itself.
    pane.tell(&["a.rs"]);
    gates[0].wait_entered(cx);
    fs::write(&index, "broken").unwrap();
    pane.tell(&["a.rs"]);
    pane.visible.set(false);
    gates[0].release();
    wait_code(cx, &pane.window, |code| {
        code.open.as_ref().unwrap().is_idle()
    });
    fs::write(&index, &good).unwrap();
    let (common, top) = (pane.common.clone(), pane.top.clone());
    pane.repos.update(cx, |repos, _| {
        let seq = repos.next_read_seq();
        let state = &repos.repos[&common];
        let repo = state.repo.clone().unwrap();
        let changes = state.changes[&top].changes.clone();
        let read = Arc::new(WorktreeRead::from_changes(changes));
        let at = Instant::now();
        let taken = repos.apply_worktree_changes(None, seq, &common, top, repo, read, at);
        assert!(taken);
    });
    pane.show_again(cx);
    assert_eq!(pane.reads(), 1, "the other one has seen it");

    pane.tell(&["a.rs"]);
    gates[1].wait_entered(cx);
    fs::write(&index, "broken").unwrap();
    pane.tell(&["a.rs"]);
    gates[1].release();
    gates[2].wait_entered(cx);
    assert_eq!((pane.words(), pane.view()), (None, view));
    fs::write(&index, good).unwrap();
    gates[2].release();
    pane.settle(cx);
    assert_eq!((pane.words(), pane.reads()), (None, 3));
}

#[gpui::test]
fn a_failure_on_screen_is_tried_once_more_when_the_pane_is_shown(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let index = pane.common.join("index");
    let good = fs::read(&index).unwrap();
    fs::write(&index, "broken").unwrap();
    pane.tell(&["a.rs"]);
    pane.settle(cx);
    for reads in 1..3 {
        assert_eq!(pane.words().as_deref(), Some(FAILED));
        assert_eq!(pane.reads(), reads);
        pane.show_again(cx);
    }
    fs::write(&index, good).unwrap();
    for _ in 0..2 {
        pane.show_again(cx);
        assert_eq!((pane.words(), pane.reads()), (None, 4));
    }

    // One of the repository shows once the changes are old.
    let (common, top) = (pane.common.clone(), pane.top.clone());
    pane.repos.update(cx, |repos, _| {
        let seq = repos.next_read_seq();
        let error = "Could not read repository".to_owned();
        let taken = repos.apply_repo_error(None, seq, common, top, String::new(), error);
        assert!(taken);
    });
    pane.grow_old();
    for _ in 0..2 {
        pane.show_again(cx);
        assert_eq!((pane.words(), pane.reads()), (None, 5));
    }
}

#[gpui::test]
fn a_call_for_a_worktree_that_was_left_does_nothing(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let token = pane.code(|code, _| code.open.as_ref().unwrap().watched.token);
    pane.code(|code, cx| code.back(cx));
    pane.open(cx);
    pane.write("a.rs", &lines(&[90, 91]));
    let touched = Touched {
        all: true,
        ..Touched::default()
    };
    pane.tell_for(token, touched);
    pane.settle(cx);
    assert_eq!((pane.reads(), pane.text()), (0, Some(lines(&[90]))));
}

#[gpui::test]
fn a_deletion_committed_while_the_tree_is_read_never_stands_there_as_a_file(
    cx: &mut TestAppContext,
) {
    let mut pane = Pane::new(cx);
    let gates = [pane.trees.hold(), pane.trees.hold()];
    fs::remove_file(pane.top.join("b.rs")).unwrap();
    pane.tell(&["b.rs"]);
    gates[0].wait_entered(cx);
    fixtures::git(&pane.top, &["commit", "-qm", "second", "b.rs"]);
    pane.tell_git();
    pane.wait_changed(1, cx);
    gates[0].release();

    gates[1].wait_entered(cx);
    let rows = ["a.rs Modified +1", "b.rs Deleted +0", "README.md"];
    assert_eq!(pane.rows(), rows, "marked as when this tree was begun");
    gates[1].release();
    pane.settle(cx);
    assert_eq!(pane.rows(), ["a.rs Modified +1", "README.md"]);
}

#[gpui::test]
fn a_tree_is_shown_though_files_were_made_while_it_was_read(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let before = pane.trees.passed();
    let gates = [pane.trees.hold(), pane.trees.hold()];
    pane.write("c.rs", "new\n");
    pane.tell(&["c.rs"]);
    gates[0].wait_entered(cx);
    for name in ["d.rs", "e.rs"] {
        pane.write(name, "new\n");
        pane.tell(&[name]);
    }
    pane.wait_changed(4, cx);
    gates[0].release();

    gates[1].wait_entered(cx);
    assert!(pane.rows().contains(&"c.rs Untracked +1".to_owned()));
    gates[1].release();
    pane.settle(cx);
    let rows = [
        "a.rs Modified +1",
        "b.rs",
        "c.rs Untracked +1",
        "d.rs Untracked +1",
        "e.rs Untracked +1",
        "README.md",
    ];
    assert_eq!(pane.rows(), rows);
    assert_eq!(pane.trees.passed(), before + 2);
}

#[gpui::test]
fn a_save_of_a_changed_file_only_puts_its_new_count_on_the_tree(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let before = pane.trees.passed();
    for changed in [&[90, 91][..], &[90, 91, 92]] {
        pane.write("a.rs", &lines(changed));
        pane.tell(&["a.rs"]);
        pane.settle(cx);
        let row = format!("a.rs Modified +{}", changed.len());
        assert_eq!(pane.rows(), [row.as_str(), "b.rs", "README.md"]);
    }
    assert_eq!(pane.trees.passed(), before);
}

#[gpui::test]
fn what_git_did_has_the_tree_read_once_also_with_equal_changes(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let before = pane.trees.passed();
    pane.tell_git();
    pane.settle(cx);
    assert_eq!(pane.trees.passed(), before + 1);
}

/// Neither the changes before it nor those after it name the file.
#[gpui::test]
fn a_file_that_was_there_only_for_the_tree_loses_its_row(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let tree = pane.trees.hold();
    pane.tell_git();
    tree.wait_entered(cx);
    pane.write("c.rs", "new\n");
    tree.release();
    wait_code(cx, &pane.window, |code| {
        let standing = code.open.as_ref().unwrap().tree.as_ref().unwrap();
        standing.tree.find_file("c.rs").is_some()
    });

    fs::remove_file(pane.top.join("c.rs")).unwrap();
    pane.tell(&["c.rs"]);
    pane.settle(cx);
    assert_eq!(pane.rows(), ["a.rs Modified +1", "b.rs", "README.md"]);
}

/// The changes name it before and after, so only what the watch tells, while the
/// tree is read or after it, shows that the tree lacks it.
#[gpui::test]
fn a_new_file_that_was_away_only_for_the_tree_gets_its_row_back(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    pane.write("c.rs", "new\n");
    pane.tell(&["c.rs"]);
    pane.settle(cx);
    let (file, aside) = (pane.top.join("c.rs"), pane.top.with_extension("aside"));
    for is_told_meanwhile in [true, false] {
        let tree = pane.trees.hold();
        pane.tell_git();
        tree.wait_entered(cx);
        // The next read of the changes finds the file again.
        let read = pane.hold();
        fs::rename(&file, &aside).unwrap();
        if is_told_meanwhile {
            pane.tell(&["c.rs"]);
        }
        tree.release();
        wait_code(cx, &pane.window, |code| {
            let standing = code.open.as_ref().unwrap().tree.as_ref().unwrap();
            standing.tree.find_file("c.rs").is_none()
        });
        fs::rename(&aside, &file).unwrap();
        if !is_told_meanwhile {
            pane.tell(&["c.rs"]);
        }
        read.release();
        pane.settle(cx);
        let row = "c.rs Untracked +1";
        assert_eq!(pane.rows()[2], row, "told meanwhile: {is_told_meanwhile}");
    }
}

/// Nobody knows whether that tree has the file, which is gone by now.
#[gpui::test]
fn a_file_told_while_the_tree_is_read_asks_for_one_more(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let before = pane.trees.passed();
    let tree = pane.trees.hold();
    pane.tell_git();
    tree.wait_entered(cx);
    pane.tell(&["c.rs"]);
    tree.release();
    pane.settle(cx);
    assert_eq!(pane.trees.passed(), before + 2);
}

#[gpui::test]
fn a_file_that_the_tree_does_not_have_yet_keeps_its_text(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let gates = [pane.trees.hold(), pane.trees.hold()];
    pane.tell_git();
    gates[0].wait_entered(cx);
    pane.write("c.rs", "new\n");
    pane.tell(&["c.rs"]);
    pane.wait_changed(2, cx);
    pane.code(|code, cx| code.select_file("c.rs".to_owned(), cx));
    wait_code_cx(cx, &pane.window, |code, cx| code.file.read(cx).is_idle());

    // As if this tree had been read just before the file was made.
    let (file, aside) = (pane.top.join("c.rs"), pane.top.with_extension("aside"));
    fs::rename(&file, &aside).unwrap();
    gates[0].release();
    gates[1].wait_entered(cx);
    fs::rename(&aside, &file).unwrap();
    assert_eq!(pane.rows(), ["a.rs Modified +1", "b.rs", "README.md"]);
    let text = Some("new\n".to_owned());
    assert_eq!((pane.words(), pane.text()), (None, text.clone()));
    gates[1].release();
    pane.settle(cx);
    assert_eq!(pane.rows()[2], "c.rs Untracked +1");
    assert_eq!((pane.words(), pane.text()), (None, text));
}

#[gpui::test]
fn a_tree_without_changes_that_comes_late_leaves_changed_open(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let gates = [pane.trees.hold(), pane.trees.hold()];
    pane.write("a.rs", &lines(&[]));
    pane.tell(&["a.rs"]);
    gates[0].wait_entered(cx);
    pane.write("a.rs", &lines(&[90]));
    pane.tell(&["a.rs"]);
    pane.wait_changed(1, cx);
    gates[0].release();
    gates[1].wait_entered(cx);
    let mode = |code: &mut Code, _: &mut Context<Code>| code.open.as_ref().unwrap().mode;
    assert_eq!(pane.code(mode), FilesMode::Changed);
    gates[1].release();
    pane.settle(cx);
    assert_eq!(pane.code(mode), FilesMode::Changed);
    assert_eq!(pane.rows(), ["a.rs Modified +1", "b.rs", "README.md"]);
}

#[gpui::test]
fn a_tree_that_fails_while_files_are_written_shows_it_only_the_second_time(
    cx: &mut TestAppContext,
) {
    let mut pane = Pane::new(cx);
    let view = pane.view();
    let gates = [pane.trees.hold(), pane.trees.hold(), pane.trees.hold()];
    pane.trees_fail.store(true, Ordering::SeqCst);
    pane.tell_git();
    gates[0].wait_entered(cx);
    pane.tell_git();
    gates[0].release();

    gates[1].wait_entered(cx);
    assert_eq!((pane.words(), pane.view()), (None, view));
    pane.tell_git();
    gates[1].release();

    gates[2].wait_entered(cx);
    assert_eq!(pane.words().as_deref(), Some(NO_TREE));
    pane.trees_fail.store(false, Ordering::SeqCst);
    gates[2].release();
    pane.settle(cx);
    assert_eq!((pane.words(), pane.text()), (None, Some(lines(&[90]))));
}

#[gpui::test]
fn a_tree_that_fails_in_a_hidden_pane_is_tried_again_and_not_told(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let view = pane.view();
    let gates = [pane.trees.hold(), pane.trees.hold()];
    pane.trees_fail.store(true, Ordering::SeqCst);
    pane.tell_git();
    gates[0].wait_entered(cx);
    pane.visible.set(false);
    pane.tell_git();
    gates[0].release();
    wait_code(cx, &pane.window, |code| {
        code.open.as_ref().unwrap().is_idle()
    });

    pane.trees_fail.store(false, Ordering::SeqCst);
    pane.visible.set(true);
    pane.code(|code, cx| code.wake(cx));
    gates[1].wait_entered(cx);
    assert_eq!((pane.words(), pane.view()), (None, view));
    gates[1].release();
    pane.settle(cx);
    assert_eq!((pane.words(), pane.view()), (None, view));
}

#[gpui::test]
fn an_open_file_that_is_not_tracked_goes_and_comes_back(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    pane.write("c.rs", "new\n");
    pane.tell(&["c.rs"]);
    pane.settle(cx);
    pane.code(|code, cx| code.select_file("c.rs".to_owned(), cx));
    pane.settle(cx);
    assert_eq!(pane.text().as_deref(), Some("new\n"));

    fs::remove_file(pane.top.join("c.rs")).unwrap();
    pane.tell(&["c.rs"]);
    pane.settle(cx);
    let words = pane.words();
    assert_eq!(words.as_deref(), Some("This file is no longer there"));
    assert_eq!(pane.rows(), ["a.rs Modified +1", "b.rs", "README.md"]);

    pane.write("c.rs", "again\n");
    pane.tell(&["c.rs"]);
    pane.settle(cx);
    let text = Some("again\n".to_owned());
    assert_eq!((pane.words(), pane.text()), (None, text));
}

/// As where nothing is watched, so that nobody tells that it is back.
#[gpui::test]
fn a_click_on_the_open_file_that_was_deleted_finds_it_again(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    fs::remove_file(pane.top.join("a.rs")).unwrap();
    pane.tell(&["a.rs"]);
    pane.settle(cx);
    let words = pane.words();
    assert_eq!(words.as_deref(), Some("Deleted in this worktree"));

    pane.by_hand(|hand| hand.complete = false);
    pane.write("a.rs", &lines(&[90, 91]));
    pane.code(|code, cx| code.select_file("a.rs".to_owned(), cx));
    pane.settle(cx);
    let text = Some(lines(&[90, 91]));
    assert_eq!((pane.words(), pane.text()), (None, text));
}

/// All that could be taken back would go with the view.
#[gpui::test]
fn a_file_that_was_saved_is_not_called_deleted_by_the_changes_of_before(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    let view = pane.view();
    let gate = pane.save_what_was_deleted(cx);
    // Something else of the repositories is known by now.
    pane.repos.update(cx, |_, cx| cx.notify());
    assert_eq!(pane.words(), None);
    gate.release();
    pane.settle(cx);
    assert_eq!((pane.words(), pane.view()), (None, view));
}

#[gpui::test]
fn a_file_that_was_saved_is_not_called_deleted_by_a_read_that_began_before(
    cx: &mut TestAppContext,
) {
    let mut pane = Pane::new(cx);
    let (view, before) = (pane.view(), Instant::now());
    let gate = pane.save_what_was_deleted(cx);
    let (common, top) = (pane.common.clone(), pane.top.clone());
    pane.repos.update(cx, |repos, cx| {
        let seq = repos.next_read_seq();
        let state = &repos.repos[&common];
        let repo = state.repo.clone().unwrap();
        let changes = state.changes[&top].changes.clone();
        let read = Arc::new(WorktreeRead::from_changes(changes));
        assert!(repos.apply_worktree_changes(None, seq, &common, top, repo, read, before));
        cx.notify();
    });
    assert_eq!(pane.words(), None);
    gate.release();
    pane.settle(cx);
    assert_eq!((pane.words(), pane.view()), (None, view));
}

#[gpui::test]
fn the_rows_of_changed_stay_when_a_file_is_made_above_them(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    pane.scroll_down(FilesMode::Changed, cx);
    let first = ("m19.rs".to_owned(), 0.25);
    assert_eq!(pane.first_row(), first);
    pane.write("c.rs", "new\n");
    pane.tell(&["c.rs"]);
    pane.settle(cx);
    assert_eq!(pane.changed()[1].0, "c.rs");
    assert_eq!(pane.first_row(), first);

    // Then all of them fit.
    for number in 10..50 {
        fs::remove_file(pane.top.join(format!("m{number}.rs"))).unwrap();
    }
    pane.tell(&["m10.rs"]);
    pane.settle(cx);
    assert_eq!(pane.first_row(), ("a.rs".to_owned(), 0.0));
}

#[gpui::test]
fn the_rows_of_all_files_stay_when_a_file_is_made_above_them(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    pane.scroll_down(FilesMode::AllFiles, cx);
    let first = ("m18.rs".to_owned(), 0.25);
    assert_eq!(pane.first_row(), first);
    pane.write("c.rs", "new\n");
    pane.tell(&["c.rs"]);
    pane.settle(cx);
    assert_eq!(pane.rows()[2], "c.rs Untracked +1");
    assert_eq!(pane.first_row(), first);
}

#[gpui::test]
fn all_files_begin_at_the_top_once_nothing_is_changed_any_more(cx: &mut TestAppContext) {
    let mut pane = Pane::new(cx);
    pane.scroll_down(FilesMode::Changed, cx);
    let tree = pane.trees.hold();
    pane.tell_git();
    commit_all_during(&tree, &mut pane, cx);
}

#[gpui::test]
fn all_files_begin_at_the_top_if_the_first_tree_finds_nothing_changed(cx: &mut TestAppContext) {
    let mut pane = Pane::closed(cx);
    let tree = pane.trees.hold();
    pane.begin_to_open();
    pane.make_forty_files();
    pane.wait_changed(41, cx);
    pane.scroll();
    commit_all_during(&tree, &mut pane, cx);
}

/// Commit everything while this tree is read and the pane is hidden, where the
/// rows of Changed are still the old ones when the tree comes.
fn commit_all_during(tree: &TestGate, pane: &mut Pane, cx: &mut TestAppContext) {
    tree.wait_entered(cx);
    let read = pane.hold();
    fixtures::git(&pane.top, &["add", "-A"]);
    fixtures::git(&pane.top, &["commit", "-qm", "second"]);
    pane.tell_git();
    read.wait_entered(cx);
    pane.visible.set(false);
    read.release();
    wait_code(cx, &pane.window, |code| {
        !code.open.as_ref().unwrap().is_reading()
    });
    assert_eq!(pane.first_row(), ("m19.rs".to_owned(), 0.25));

    tree.release();
    wait_code(cx, &pane.window, |code| {
        code.open.as_ref().unwrap().is_idle()
    });
    let mode = pane.code(|code, _| code.open.as_ref().unwrap().mode);
    assert_eq!(mode, FilesMode::AllFiles);
    assert_eq!(pane.first_row(), ("a.rs".to_owned(), 0.0));
}

/// The one test with a real watch.
#[gpui::test]
fn a_file_written_by_another_program_shows_by_itself(cx: &mut TestAppContext) {
    let mut pane = Pane::closed(cx);
    pane.code(|code, _| code.watches = true);
    pane.open(cx);
    // The first call has everything read. Only what comes after it shows that
    // the watch told of the write.
    let reads = Arc::clone(&pane.reads);
    wait_code(cx, &pane.window, |_| reads.passed() == 1);
    pane.settle(cx);
    pane.write("a.rs", &lines(&[3, 90]));
    let text = Some(lines(&[3, 90]));
    wait_code_cx(cx, &pane.window, |code, cx| {
        code.file.read(cx).text() == text
    });
    pane.settle(cx);
    assert_eq!(pane.changed(), [("a.rs".to_owned(), Some(2))]);
}
