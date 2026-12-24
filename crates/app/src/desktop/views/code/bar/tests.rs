use std::{collections::BTreeMap, fs, path::Path};

use agent_interface_code::place;
use gpui::{Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, WindowHandle, size};

use super::*;
use crate::desktop::views::{
    Section, View, ViewKind,
    code::{files::FILE_ROW_HEIGHT, test_support::*, *},
    test_core,
};

mod names;
mod narrow;

const ARROWS: [&str; 2] = ["code-previous-change", "code-next-change"];

/// The bar's controls with the code under them.
struct Pane {
    code: Entity<Code>,
    room: reader_bar::Room,
    _drawn: Subscription,
}

impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let room = &self.room;
        let controls = self.code.update(cx, |code, cx| code.bar_controls(room, cx));
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(controls)
            .child(div().flex_1().min_h_0().child(self.code.clone()))
    }
}

/// The repositories with this one read, its Git directory and its top.
fn scanned(top: &Path, cx: &mut TestAppContext) -> (Entity<Repositories>, PathBuf, PathBuf) {
    cx.executor().allow_parking();
    let top = top.canonicalize().unwrap();
    let common = place::find(&top).unwrap().common;
    let (repos, _) = new_test_repos("p-bar", BTreeMap::new(), cx);
    wait_for(cx, &repos, |repos| repos.known_loaded);
    repos.update(cx, |repos, cx| {
        repos.pane_shown(1, vec![top.clone()], Some(Vec::new()), cx);
    });
    wait_for(cx, &repos, |repos| !repos.scanning && repos.scanned_once);
    (repos, common, top)
}

/// A pane that has the repository open. Nothing in it has the keyboard.
fn pane(
    top: &Path,
    cx: &mut TestAppContext,
) -> (Entity<Code>, WindowHandle<Pane>, VisualTestContext) {
    let (repos, common, top) = scanned(top, cx);
    let (window, mut visual) = test_core::open_window(cx, |window, cx| {
        let code = cx.new(|cx| {
            let mut code = Code::new(repos, Rc::new(Cell::new(true)), window, cx);
            code.set_shown(true, cx);
            code.open_worktree(common, top, cx);
            code
        });
        let drawn = cx.observe(&code, |_, _, cx| cx.notify());
        Pane {
            code,
            room: reader_bar::Room::default(),
            _drawn: drawn,
        }
    });
    visual.simulate_resize(size(px(1000.0), px(320.0)));
    let code = window.read_with(&visual, |pane, _| pane.code.clone());
    let code = code.unwrap();
    settle(&code, &mut visual);
    (code, window, visual)
}

/// Wait until everything asked for is read and drawn.
fn settle(code: &Entity<Code>, visual: &mut VisualTestContext) {
    wait_for(visual, code, |code| {
        let open = code.open.as_ref().unwrap();
        open.is_idle() && open.tree.is_some()
    });
    let file = code.read_with(visual, |code, _| code.file.clone());
    wait_for(visual, &file, File::is_idle);
    test_core::draw_window(visual);
}

#[gpui::test]
fn the_arrows_lead_through_the_changes_and_give_the_file_the_keys(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("arrows-repo");
    init_repo(&top, "initial");
    let mut lines: Vec<String> = (0..100).map(|n| format!("line {n}\n")).collect();
    fs::write(top.join("a"), lines.concat()).unwrap();
    fixtures::git(&top, &["add", "-A"]);
    fixtures::git(&top, &["commit", "-qm", "a file"]);
    (lines[0], lines[99]) = ("first\n".to_owned(), "last\n".to_owned());
    fs::write(top.join("a"), lines.concat()).unwrap();
    fs::write(top.join("b"), "new\n").unwrap();

    let (code, window, mut visual) = pane(&top, cx);
    let open = |visual: &VisualTestContext| {
        let open = code.read_with(visual, |code, _| code.open.as_ref().unwrap().file.clone());
        open.unwrap()
    };
    let [previous, next] = ARROWS;
    let steps = [
        (next, "a", "at its last change"),
        (next, "b", ""),
        (next, "b", "nothing is after it"),
        (previous, "a", "at its last change"),
        (previous, "a", "at its first change"),
    ];
    for (number, (arrow, file, why)) in steps.into_iter().enumerate() {
        let at = visual.debug_bounds(arrow).expect(arrow).center();
        visual.simulate_click(at, Modifiers::none());
        settle(&code, &mut visual);
        assert_eq!(open(&visual), file, "step {number}: {why}");
        let has_keys = visual.update(|window, cx| code.read(cx).is_in_file(window, cx));
        assert!(has_keys, "step {number}");
    }
    // The keys go on from where the arrows led.
    for file in ["a", "b"] {
        visual.simulate_keystrokes("f7");
        settle(&code, &mut visual);
        assert_eq!(open(&visual), file);
    }
    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn the_arrows_are_there_only_where_a_step_can_lead_somewhere(cx: &mut TestAppContext) {
    for has_changes in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("arrows-repo");
        init_repo(&top, "initial");
        if has_changes {
            fs::write(top.join("a"), "new\n").unwrap();
        }
        let (code, window, mut visual) = pane(&top, cx);
        let drawn = |visual: &mut VisualTestContext| {
            ARROWS.map(|arrow| visual.debug_bounds(arrow).is_some())
        };
        assert_eq!(drawn(&mut visual), [has_changes; 2]);

        code.update(&mut visual, |code, cx| {
            code.open.as_mut().unwrap().worktree_gone = true;
            cx.notify();
        });
        test_core::draw_window(&mut visual);
        assert_eq!(drawn(&mut visual), [false; 2], "every file says it is gone");
        test_core::close_window(&mut visual, window);
    }
}

fn click(selector: &'static str, code: &Entity<Code>, visual: &mut VisualTestContext) {
    let at = visual.debug_bounds(selector).expect(selector).center();
    visual.simulate_click(at, Modifiers::none());
    settle(code, visual);
}

#[gpui::test]
fn the_files_column_goes_away_and_comes_back_where_it_is_read(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("column-repo");
    init_repo(&top, "initial");
    fs::create_dir(top.join("src")).unwrap();
    for number in 0..60 {
        fs::write(top.join(format!("src/{number:02}")), "new\n").unwrap();
    }
    let (code, window, mut visual) = pane(&top, cx);
    // Where the column is, where the text begins and how far down the column is.
    let drawn = |visual: &mut VisualTestContext| {
        let column = visual.debug_bounds("code-files-column");
        let text = visual.debug_bounds("code-file-area").unwrap().left();
        let scroll = code.read_with(visual, |code, _| {
            code.open.as_ref().unwrap().files_scroll.clone()
        });
        (column, text, -f32::from(scroll.offset().y))
    };
    code.read_with(&visual, |code, _| {
        let scroll = &code.open.as_ref().unwrap().files_scroll;
        scroll.set_offset(gpui::point(px(0.0), px(-240.0)));
    });
    test_core::draw_window(&mut visual);
    let before = drawn(&mut visual);
    assert_eq!((before.0.unwrap().right(), before.2), (before.1, 240.0));

    click("code-files-button", &code, &mut visual);
    assert_eq!(drawn(&mut visual), (None, px(0.0), 240.0));
    let has_keys = visual.update(|window, cx| code.read(cx).is_in_file(window, cx));
    assert!(has_keys);
    click("code-files-button", &code, &mut visual);
    assert_eq!(drawn(&mut visual), before);

    // The worktree is opened again while the column is away, and the reader goes
    // on from the file it opens with. The column was not drawn since.
    click("code-files-button", &code, &mut visual);
    code.update(&mut visual, |code, cx| {
        code.set_files_mode(FilesMode::AllFiles, cx);
        let open = code.open.as_ref().unwrap();
        let (common, top) = (open.common.clone(), open.top.clone());
        code.back(cx);
        code.open_worktree(common, top, cx);
    });
    settle(&code, &mut visual);
    code.update(&mut visual, |code, cx| {
        code.select_file("src/40".into(), cx);
    });
    settle(&code, &mut visual);
    click("code-next-change", &code, &mut visual);
    click("code-files-button", &code, &mut visual);
    let (_, _, down) = drawn(&mut visual);
    code.read_with(&visual, |code, _| {
        let open = code.open.as_ref().unwrap();
        assert_eq!(open.file.as_deref(), Some("src/41"));
        let tree = &open.tree.as_ref().unwrap().tree;
        let row = tree.visible_index_of(tree.find_file("src/41").unwrap());
        let above = row.unwrap() as f32 * FILE_ROW_HEIGHT;
        let height = open.files_height.get();
        assert!(
            above >= down && above + FILE_ROW_HEIGHT <= down + height,
            "{above}, {down} down in {height}"
        );
    });
    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn a_column_that_is_away_is_there_while_a_file_has_to_be_chosen(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("clean-repo");
    init_repo(&top, "initial");
    let (code, window, mut visual) = pane(&top, cx);
    let drawn = |visual: &mut VisualTestContext| {
        ["code-files-column", "code-files-button"].map(|part| visual.debug_bounds(part).is_some())
    };
    code.update(&mut visual, |code, cx| {
        code.files_away = true;
        cx.notify();
    });
    test_core::draw_window(&mut visual);
    assert_eq!(drawn(&mut visual), [true, false]);

    code.update(&mut visual, |code, cx| {
        code.select_file("README.md".into(), cx);
    });
    settle(&code, &mut visual);
    assert_eq!(drawn(&mut visual), [false, true]);
    click("code-files-button", &code, &mut visual);
    assert_eq!(drawn(&mut visual), [true, true]);
    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn the_menu_breaks_the_lines_of_all_files_of_the_open_ones_kind(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("lines-repo");
    init_repo(&top, "initial");
    for file in ["a.rs", "b.rs", "c.txt"] {
        fs::write(top.join(file), "new\n").unwrap();
    }
    let (code, window, mut visual) = pane(&top, cx);
    let is_wrapped = |file: &str, visual: &mut VisualTestContext| {
        code.update(visual, |code, cx| code.select_file(file.into(), cx));
        settle(&code, visual);
        code.read_with(visual, |code, cx| {
            let surface = code.file.read(cx).surface().unwrap();
            surface.read(cx).is_wrapped()
        })
    };
    let all = |visual: &mut VisualTestContext| {
        ["a.rs", "b.rs", "c.txt"].map(|file| is_wrapped(file, visual))
    };
    let choose = |visual: &mut VisualTestContext| {
        click("code-more", &code, visual);
        click("code-wrap-lines", &code, visual);
        assert_eq!(visual.debug_bounds("code-more-menu"), None);
        let has_keys = visual.update(|window, cx| code.read(cx).is_in_file(window, cx));
        assert!(has_keys);
    };
    assert_eq!(all(&mut visual), [false, false, true]);
    // With the text file open.
    choose(&mut visual);
    assert_eq!(all(&mut visual), [false, false, false]);
    assert!(!is_wrapped("a.rs", &mut visual));
    choose(&mut visual);
    assert_eq!(all(&mut visual), [true, true, false]);
    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn escape_closes_the_menu_and_leaves_the_file_open(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("menu-repo");
    init_repo(&top, "initial");
    fs::write(top.join("a"), "new\n").unwrap();
    let (code, window, mut visual) = pane(&top, cx);
    let is_drawn = |visual: &mut VisualTestContext| visual.debug_bounds("code-more-menu").is_some();

    click("code-more", &code, &mut visual);
    assert!(is_drawn(&mut visual));
    visual.simulate_keystrokes("escape");
    settle(&code, &mut visual);
    assert!(!is_drawn(&mut visual));
    // One that the text left to the pane would give the list the keys.
    let has_keys = visual.update(|window, cx| code.read(cx).is_in_file(window, cx));
    assert!(has_keys);

    // The window has the keys, and the pane hands Escape on.
    click("code-more", &code, &mut visual);
    assert!(code.update(&mut visual, |code, cx| code.escape(cx)));
    settle(&code, &mut visual);
    assert!(!is_drawn(&mut visual));

    // The press on the button closes the menu, and its click does not open it.
    for is_open in [true, false] {
        click("code-more", &code, &mut visual);
        assert_eq!(is_drawn(&mut visual), is_open);
    }

    test_core::close_window(&mut visual, window);
}

#[gpui::test]
fn the_menu_goes_with_what_it_was_opened_for(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("menu-repo");
    init_repo(&top, "initial");
    for file in ["a", "b"] {
        fs::write(top.join(file), "new\n").unwrap();
    }
    let (code, window, mut visual) = pane(&top, cx);
    let is_drawn = |visual: &mut VisualTestContext| visual.debug_bounds("code-more-menu").is_some();

    // Another section and back.
    click("code-more", &code, &mut visual);
    assert!(is_drawn(&mut visual));
    code.update(&mut visual, |code, cx| {
        code.set_shown(false, cx);
        code.set_shown(true, cx);
    });
    settle(&code, &mut visual);
    assert!(!is_drawn(&mut visual));

    // The next file. Escape then does not go to a menu that nobody sees.
    click("code-more", &code, &mut visual);
    assert!(is_drawn(&mut visual));
    visual.simulate_keystrokes("f7");
    settle(&code, &mut visual);
    let open = code.read_with(&visual, |code, _| code.open.as_ref().unwrap().file.clone());
    assert_eq!(open.as_deref(), Some("b"));
    assert!(!is_drawn(&mut visual));
    visual.simulate_keystrokes("escape");
    assert!(!code.read_with(&visual, |code, _| code.is_open()));
    test_core::close_window(&mut visual, window);
}

/// A pane that has the worktree open, with the whole bar over it.
fn with_bar(top: &Path, cx: &mut TestAppContext) -> (test_core::BoundViewHarness, Entity<Code>) {
    let (repos, common, top) = scanned(top, cx);
    let folder = top.clone();
    let mut harness = test_core::BoundViewHarness::open_configured(
        "code-bar",
        View::of(ViewKind::Reports),
        |_| {},
        |pane, window, cx| {
            pane.folders = Rc::new(move |_| vec![folder.clone()]);
            pane.code_repos = Some(repos);
            pane.open_section(Section::Code, window, cx);
        },
        cx,
    );
    let code = harness.read(|pane, _| pane.code.clone()).unwrap();
    code.update(&mut harness.visual, |code, cx| {
        code.open_worktree(common, top, cx);
    });
    (harness, code)
}

/// The bar, the name of the open file in it, the first arrow and the last
/// button, with the column away, in a pane of each of these widths. In the
/// first one there has to be room for all of them with the column there, or
/// its button is out of reach.
fn parts_with_the_column_away<const N: usize>(
    [repository, branch, file]: [&str; 3],
    widths: [f32; N],
    cx: &mut TestAppContext,
) -> [[Bounds<Pixels>; 4]; N] {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join(repository);
    init_repo(&top, "initial");
    fixtures::git(&top, &["checkout", "-q", "-B", branch]);
    fs::write(top.join(file), "new\n").unwrap();

    let (mut harness, code) = with_bar(&top, cx);
    let visual = &mut harness.visual;
    visual.simulate_resize(size(px(widths[0]), px(320.0)));
    settle(&code, visual);
    assert_eq!(visual.debug_bounds("reader-file"), None);
    click("code-files-button", &code, visual);
    // How far the last button lies past the place of the bar's contents.
    let mut past = Vec::new();
    let parts = widths.map(|width| {
        visual.simulate_resize(size(px(width), px(320.0)));
        settle(&code, visual);
        let parts = [
            "reader-bar",
            "reader-file",
            "code-previous-change",
            "code-more",
        ]
        .map(|part| visual.debug_bounds(part).expect(part));
        let [bar, name, arrow, button] = parts;
        // An ellipsis past the room of the names would be cut off.
        let room = arrow.left() - px(tokens().size.reader_gap);
        assert!(
            name.right() <= room + px(0.5),
            "{width}: {name:?}, {arrow:?}"
        );
        let end = bar.right() - px(tokens().space.s10);
        if button.right() > end + px(0.5) {
            past.push((width, button.right() - end));
        }
        parts
    });
    assert!(past.is_empty(), "past the end of the bar: {past:?}");
    harness.finish();
    parts
}

#[gpui::test]
fn the_bar_names_the_open_file_only_while_the_column_is_away(cx: &mut TestAppContext) {
    // In the narrow one only the file's name is left, and is cut.
    let names = [
        "a-repository-whose-name-alone-fills-a-narrow-bar",
        "main",
        "a_file_whose_name_alone_fills_a_narrow_bar_as_well.rs",
    ];
    for [_, name, ..] in parts_with_the_column_away(names, [1000.0, 420.0], cx) {
        assert!(name.size.width > px(40.0), "{name:?}");
    }
}

/// With the column away nothing but the bar says which file is open.
#[gpui::test]
fn a_long_repository_name_gives_way_to_the_name_of_the_open_file(cx: &mut TestAppContext) {
    let names = [
        "a-repository-whose-name-alone-fills-a-narrow-bar",
        "main",
        "bar.rs",
    ];
    let [[_, whole, ..], narrow @ ..] =
        parts_with_the_column_away(names, [1600.0, 420.0, 300.0, 250.0], cx);
    assert!(whole.size.width > px(20.0), "{whole:?}");
    for [_, name, ..] in narrow {
        let short = (whole.size.width - name.size.width).abs();
        assert!(short < px(1.0), "{name:?}, whole {whole:?}");
    }
}

/// Both names are long, and there is hardly room for the buttons alone.
#[gpui::test]
fn the_buttons_stay_in_the_bar_however_narrow_the_pane_is(cx: &mut TestAppContext) {
    let names = [
        "a-repository-whose-name-alone-fills-a-narrow-bar",
        "main",
        "a_file_whose_name_alone_fills_a_narrow_bar_as_well.rs",
    ];
    let [_, [_, name, ..], _] = parts_with_the_column_away(names, [1000.0, 300.0, 188.0], cx);
    // The other name has given way to it. Its button has a chevron as well.
    assert!(name.size.width > px(95.0), "{name:?}");
}

/// The repository's name is gone in this wide pane, and the worktree's is cut.
#[gpui::test]
fn a_very_long_file_name_ends_where_the_buttons_begin(cx: &mut TestAppContext) {
    let file = "a_long_name_".repeat(12) + ".rs";
    let branch = "a-branch-name-".repeat(11);
    let names = ["sample", branch.as_str(), file.as_str()];
    let [_, [_, name, ..]] = parts_with_the_column_away(names, [2600.0, 900.0], cx);
    assert!(name.size.width > px(300.0), "{name:?}");
}
