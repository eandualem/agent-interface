//! The names in the bar while the files column is away, and their menus.

use super::*;

const MENU: &str = "code-worktree-menu";
const FILE_MENU: &str = "code-file-menu";

/// Draw what the next frame brings as well: a menu learns there where its button
/// is.
fn draw(code: &Entity<Code>, visual: &mut VisualTestContext) {
    settle(code, visual);
    visual.update(|window, cx| window.simulate_next_frame(cx));
    settle(code, visual);
}

fn resize(width: f32, code: &Entity<Code>, visual: &mut VisualTestContext) {
    visual.simulate_resize(size(px(width), px(320.0)));
    draw(code, visual);
}

fn press(selector: &'static str, code: &Entity<Code>, visual: &mut VisualTestContext) {
    let at = visual.debug_bounds(selector).expect(selector).center();
    visual.simulate_click(at, Modifiers::none());
    draw(code, visual);
}

/// Which of the parts of the bar are drawn.
fn drawn<const N: usize>(parts: [&'static str; N], visual: &mut VisualTestContext) -> [bool; N] {
    parts.map(|part| visual.debug_bounds(part).is_some())
}

#[gpui::test]
fn the_worktrees_name_lists_them_all_and_a_row_opens_one(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_, _, first, second) = init_repo_with_worktrees(dir.path());
    let (mut harness, code) = with_bar(&first, cx);
    let visual = &mut harness.visual;
    let parts = ["reader-title", "code-worktree", "reader-file"];
    resize(1000.0, &code, visual);
    assert_eq!(
        drawn(parts, visual),
        [true, false, false],
        "beside the column"
    );
    press("code-files-button", &code, visual);

    for (width, with_title, other) in [(1000.0, true, &second), (420.0, false, &first)] {
        resize(width, &code, visual);
        assert_eq!(drawn(parts, visual), [with_title, true, true], "{width}");
        press("code-worktree", &code, visual);
        let menu = visual.debug_bounds(MENU).expect(MENU);
        let button = visual.debug_bounds("code-worktree").unwrap();
        assert!(
            (menu.left() - button.left()).abs() < px(1.0),
            "{menu:?}, {button:?}"
        );
        assert!(menu.right() <= px(width), "{width}: {menu:?}");

        let place = code.read_with(visual, |code, _| {
            let tops = &code.open.as_ref().unwrap().worktree_order.tops;
            assert_eq!(tops.len(), 3);
            tops.iter().position(|top| top == other).unwrap()
        });
        let padding = tokens().size.menu_padding + tokens().size.hairline;
        let down = padding + (place as f32 + 0.5) * FILE_ROW_HEIGHT;
        let row = gpui::point(menu.center().x, menu.top() + px(down));
        visual.simulate_click(row, Modifiers::none());
        draw(&code, visual);
        assert_eq!(drawn([MENU], visual), [false]);
        let has_keys = visual.update(|window, cx| {
            let code = code.read(cx);
            assert_eq!(&code.open.as_ref().unwrap().top, other);
            code.is_in_file(window, cx)
        });
        assert!(has_keys, "{width}");
    }
    harness.finish();
}

#[gpui::test]
fn the_files_name_lists_the_changed_ones_and_draws_those_in_sight(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("many-files");
    init_repo(&top, "initial");
    for number in 0..1000 {
        fs::write(top.join(format!("f{number:03}")), "new\n").unwrap();
    }
    let (mut harness, code) = with_bar(&top, cx);
    let visual = &mut harness.visual;
    resize(600.0, &code, visual);
    code.update(visual, |code, cx| {
        // It lists them all the same.
        code.set_files_mode(FilesMode::AllFiles, cx);
        code.select_file("f500".into(), cx);
    });
    draw(&code, visual);
    press("code-file", &code, visual);
    let rows = [
        "code-changed-row-0",
        "code-changed-row-500",
        "code-changed-row-999",
    ];
    assert_eq!(drawn(rows, visual), [false, true, false], "the open one");
    let menu = visual.debug_bounds(FILE_MENU).unwrap();
    let open = visual.debug_bounds(rows[1]).unwrap();
    assert!(menu.contains(&open.center()), "{open:?} in {menu:?}");

    visual.simulate_event(gpui::ScrollWheelEvent {
        position: menu.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-1e6))),
        ..Default::default()
    });
    draw(&code, visual);
    assert_eq!(drawn(rows, visual), [false, false, true], "at the end");
    press(rows[2], &code, visual);
    assert_eq!(drawn([FILE_MENU], visual), [false]);
    let (file, has_keys) = visual.update(|window, cx| {
        let code = code.read(cx);
        let file = code.open.as_ref().unwrap().file.clone();
        (file, code.is_in_file(window, cx))
    });
    assert_eq!((file.as_deref(), has_keys), (Some("f999"), true));

    // Down to its lower edge, though nothing comes after it.
    press("code-file", &code, visual);
    let menu = visual.debug_bounds(FILE_MENU).unwrap();
    let last = visual.debug_bounds(rows[2]).unwrap();
    assert!(last.is_contained_within(&menu), "{last:?} in {menu:?}");
    harness.finish();
}

/// Whether the file's name is there and whether it is a button, with the only file
/// of a repository open.
fn name_of_the_only_file(is_deleted: bool, cx: &mut TestAppContext) -> [bool; 2] {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("one-file");
    init_repo(&top, "initial");
    if is_deleted {
        fs::remove_file(top.join("README.md")).unwrap();
    }
    let (mut harness, code) = with_bar(&top, cx);
    let visual = &mut harness.visual;
    resize(600.0, &code, visual);
    code.update(visual, |code, cx| code.select_file("README.md".into(), cx));
    draw(&code, visual);
    let parts = drawn(["reader-file", "code-file"], visual);
    harness.finish();
    parts
}

#[gpui::test]
fn without_changes_the_files_name_has_nothing_to_list(cx: &mut TestAppContext) {
    assert_eq!(name_of_the_only_file(false, cx), [true, false]);
}

/// It has only words to show, and there can be others to go to.
#[gpui::test]
fn the_name_of_a_deleted_file_lists_the_changes(cx: &mut TestAppContext) {
    assert_eq!(name_of_the_only_file(true, cx), [true, true]);
}

#[gpui::test]
fn one_menu_of_the_bar_is_open_at_a_time(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_, _, top, _) = init_repo_with_worktrees(dir.path());
    let (mut harness, code) = with_bar(&top, cx);
    let visual = &mut harness.visual;
    resize(600.0, &code, visual);
    let menus = [MENU, FILE_MENU, "code-more-menu"];
    let none = [false; 3];
    press("code-worktree", &code, visual);
    assert_eq!(drawn(menus, visual), [true, false, false]);
    press("code-file", &code, visual);
    assert_eq!(drawn(menus, visual), [false, true, false]);
    press("code-more", &code, visual);
    assert_eq!(drawn(menus, visual), [false, false, true]);
    press("code-worktree", &code, visual);
    assert_eq!(drawn(menus, visual), [true, false, false]);
    // The press on its own button closes it, and the click does not open it.
    press("code-worktree", &code, visual);
    assert_eq!(drawn(menus, visual), none);

    press("code-file", &code, visual);
    visual.simulate_keystrokes("escape");
    draw(&code, visual);
    assert_eq!(drawn(menus, visual), none);
    assert!(code.read_with(visual, |code, _| code.is_open()));

    // It goes with the next file, and when the column comes.
    press("code-worktree", &code, visual);
    visual.simulate_keystrokes("f7");
    draw(&code, visual);
    assert_eq!(drawn(menus, visual), none);
    press("code-file", &code, visual);
    resize(1000.0, &code, visual);
    resize(600.0, &code, visual);
    assert_eq!(drawn(menus, visual), none);
    harness.finish();
}

const NAMES: [&str; 4] = [
    "reader-title",
    "code-worktree-name",
    "code-worktree",
    "reader-file",
];

/// Read again what has changed on disk, until this many files have.
fn look_again(changed: usize, code: &Entity<Code>, visual: &mut VisualTestContext) {
    code.update(visual, |code, cx| {
        let common = code.open.as_ref().unwrap().common.clone();
        code.repos.update(cx, |repos, _| {
            let state = repos.repos.get_mut(&common).unwrap();
            state.worktree_read_at.clear();
        });
        code.wake(cx);
    });
    wait_for(visual, code, |code| {
        let open = code.open.as_ref().unwrap();
        let rows = open.read.as_ref().map(|read| read.rows.len());
        open.is_idle() && rows == Some(changed)
    });
    draw(code, visual);
}

/// An agent works on and commits while the changed files are listed, and then
/// changes the next one.
#[gpui::test]
fn a_menu_whose_button_was_gone_does_not_come_back_with_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("agent-commits");
    init_repo(&top, "initial");
    fs::write(top.join("README.md"), "new\n").unwrap();
    let (mut harness, code) = with_bar(&top, cx);
    let visual = &mut harness.visual;
    resize(600.0, &code, visual);
    press("code-file", &code, visual);
    let parts = ["code-file", FILE_MENU];
    assert_eq!(drawn(parts, visual), [true, true]);

    fs::write(top.join("b"), "new\n").unwrap();
    look_again(2, &code, visual);
    assert_eq!(
        drawn(parts, visual),
        [true, true],
        "it goes on listing them"
    );
    fixtures::git(&top, &["add", "-A"]);
    fixtures::git(&top, &["commit", "-qm", "both"]);
    look_again(0, &code, visual);
    assert_eq!(drawn(parts, visual), [false, false], "nothing to list");
    fs::write(top.join("b"), "newer\n").unwrap();
    look_again(1, &code, visual);
    assert_eq!(
        drawn(parts, visual),
        [true, false],
        "nobody opened it again"
    );
    harness.finish();
}

/// It lists the worktrees and the files itself.
#[gpui::test]
fn only_the_worktree_is_named_over_a_column_that_lies_on_the_code(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_, _, top, _) = init_repo_with_worktrees(dir.path());
    let (mut harness, code) = with_bar(&top, cx);
    let visual = &mut harness.visual;
    resize(600.0, &code, visual);
    press("code-files-button", &code, visual);
    assert_eq!(drawn(NAMES, visual), [false, true, false, false]);
    harness.finish();
}

#[gpui::test]
fn one_worktree_has_no_menu_and_leaves_its_place_to_the_repository(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = dir.path().join("one-worktree");
    init_repo(&top, "initial");
    fs::write(top.join("a"), "new\n").unwrap();
    let (mut harness, code) = with_bar(&top, cx);
    let visual = &mut harness.visual;
    resize(600.0, &code, visual);
    assert_eq!(drawn(NAMES, visual), [true, false, false, true]);
    resize(1000.0, &code, visual);
    press("code-files-button", &code, visual);
    assert_eq!(drawn(NAMES, visual), [true, true, false, true]);
    harness.finish();
}

/// The bar is drawn before the code begins to count its texts.
#[gpui::test]
fn what_is_selected_stays_while_a_menu_of_the_bar_is_open(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_, _, top, _) = init_repo_with_worktrees(dir.path());
    let (mut harness, code) = with_bar(&top, cx);
    let visual = &mut harness.visual;
    resize(1000.0, &code, visual);
    press("code-files-button", &code, visual);
    // The file's button has its counts only in a wide pane.
    for (width, button, menu) in [
        (600.0, "code-worktree", MENU),
        (1000.0, "code-file", FILE_MENU),
    ] {
        resize(width, &code, visual);
        code.update(visual, |code, cx| {
            code.file
                .update(cx, |file, cx| file.show_message("words to copy", cx));
        });
        press(button, &code, visual);
        let parts = [menu, "code-file-counts"];
        assert_eq!(drawn(parts, visual), [true, width == 1000.0]);
        code.update(visual, |code, _| {
            code.text_selection.borrow_mut().select_all();
        });
        for _ in 0..2 {
            draw(&code, visual);
            let selected = code.read_with(visual, |code, _| {
                let selection = code.text_selection.borrow();
                selection.selected()
            });
            assert_eq!(selected, "words to copy", "{menu}");
        }
    }
    harness.finish();
}

/// A repository with another worktree beside this one, on the branch and with the
/// changed file of these names.
fn two_worktrees(dir: &Path, branch: &str, file: &str) -> PathBuf {
    let top = dir.join("a-repository-whose-name-alone-fills-a-narrow-bar");
    init_repo(&top, "initial");
    fixtures::git(&top, &["checkout", "-q", "-B", branch]);
    let other = dir.join("other");
    let other = other.to_str().unwrap();
    fixtures::git(&top, &["worktree", "add", "-q", "-b", "other", other]);
    fs::write(top.join(file), "new\n").unwrap();
    top
}

/// What was measured in a wide pane counts for nothing in a narrow one.
#[gpui::test]
fn a_menu_stays_in_a_pane_that_got_narrower(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (_, _, top, _) = init_repo_with_worktrees(dir.path());
    let (mut harness, code) = with_bar(&top, cx);
    let knows = |harness: &test_core::BoundViewHarness| {
        harness.read(|pane, _| pane.documents.room.knows(MENU))
    };
    resize(1000.0, &code, &mut harness.visual);
    press("code-files-button", &code, &mut harness.visual);
    press("code-worktree", &code, &mut harness.visual);
    assert!(knows(&harness));
    harness.visual.simulate_keystrokes("escape");
    // It does not show again before its button was looked for.
    resize(270.0, &code, &mut harness.visual);
    assert!(!knows(&harness));
    press("code-worktree", &code, &mut harness.visual);
    let menu = harness.visual.debug_bounds(MENU).expect(MENU);
    let (left, right) = (menu.left(), menu.right());
    assert!(left >= px(0.0) && right <= px(270.0), "{menu:?}");
    harness.finish();
}

fn width_of(part: &'static str, visual: &mut VisualTestContext) -> Pixels {
    visual.debug_bounds(part).expect(part).size.width
}

#[gpui::test]
fn a_long_worktree_name_is_whole_in_the_menu(cx: &mut TestAppContext) {
    const ROW: &str = "code-worktree-row-feature/a-branch-with-a-long-name-of-words";
    let branch = ROW.strip_prefix("code-worktree-row-").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let top = two_worktrees(dir.path(), branch, "bar.rs");
    let (mut harness, code) = with_bar(&top, cx);
    let visual = &mut harness.visual;
    resize(1200.0, &code, visual);
    press("code-files-button", &code, visual);
    press("code-worktree", &code, visual);
    let whole = visual.update(|window, _| {
        let style = &tokens().text.row_selected;
        let run = window.text_style().to_run(branch.len());
        let text = window.text_system();
        text.shape_line(branch.into(), style.size(), &[run], None)
            .width
    });
    let shown = width_of(ROW, visual);
    assert!(shown >= whole, "{shown:?} of {whole:?}");
    harness.finish();
}

/// It has no room for all of the name.
#[gpui::test]
fn a_very_long_worktree_name_leaves_the_menu_in_a_narrow_pane(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = two_worktrees(dir.path(), &"a-branch-name-".repeat(11), "bar.rs");
    let (mut harness, code) = with_bar(&top, cx);
    let visual = &mut harness.visual;
    for width in [420.0, 270.0] {
        resize(width, &code, visual);
        press("code-worktree", &code, visual);
        let menu = visual.debug_bounds(MENU).expect(MENU);
        let (left, right) = (menu.left(), menu.right());
        assert!(left >= px(0.0) && right <= px(width), "{width}: {menu:?}");
        visual.simulate_keystrokes("escape");
    }
    harness.finish();
}

#[gpui::test]
fn the_worktrees_name_is_cut_only_where_there_is_no_room_for_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = two_worktrees(dir.path(), "first-start-sandbox", "bar.rs");
    let (mut harness, code) = with_bar(&top, cx);
    let visual = &mut harness.visual;
    resize(1000.0, &code, visual);
    press("code-files-button", &code, visual);
    let names = ["code-worktree-name", "reader-file"];
    let whole = names.map(|part| width_of(part, visual));
    assert!(whole[0] > px(90.0) && whole[1] > px(20.0), "{whole:?}");
    let is_whole = |[worktree, file]: [Pixels; 2]| {
        [whole[0] - worktree, whole[1] - file].map(|short| short.abs() < px(1.0))
    };
    resize(695.0, &code, visual);
    let shown = names.map(|part| width_of(part, visual));
    assert_eq!(is_whole(shown), [true, true], "{shown:?} of {whole:?}");
    // It gives way before the file does.
    resize(300.0, &code, visual);
    let shown = names.map(|part| width_of(part, visual));
    assert_eq!(is_whole(shown), [false, true], "{shown:?} of {whole:?}");
    harness.finish();
}

#[gpui::test]
fn a_long_worktree_name_leaves_the_repository_its_name(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = two_worktrees(dir.path(), &"a-branch-name-".repeat(11), "bar.rs");
    let (mut harness, code) = with_bar(&top, cx);
    let visual = &mut harness.visual;
    resize(1000.0, &code, visual);
    press("code-files-button", &code, visual);
    let worktree = width_of("code-worktree", visual);
    assert!((worktree - px(240.0)).abs() < px(1.0), "{worktree:?}");
    let repository = width_of("reader-title", visual);
    assert!(repository > px(200.0), "{repository:?}");
    // Alone in the bar it has all the room.
    resize(600.0, &code, visual);
    press("code-files-button", &code, visual);
    let worktree = width_of("code-worktree-name", visual);
    assert!(worktree > px(300.0), "{worktree:?}");
    harness.finish();
}

/// The bar names the worktree, and no file, while the column stands beside the code.
#[gpui::test]
fn a_long_worktree_name_leaves_the_buttons_their_place_beside_the_column(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let top = two_worktrees(dir.path(), &"a-branch-name-".repeat(11), "bar.rs");
    let (mut harness, code) = with_bar(&top, cx);
    let visual = &mut harness.visual;
    resize(900.0, &code, visual);
    let [bar, name, last] = ["reader-bar", "reader-writer", "code-more"]
        .map(|part| visual.debug_bounds(part).expect(part));
    let end = bar.right() - px(tokens().space.s10) + px(0.5);
    assert!(last.right() <= end, "{last:?} in {bar:?}");
    // It has what the buttons and the way back leave.
    assert!(name.size.width > px(500.0), "{name:?}");
    harness.finish();
}

#[gpui::test]
fn a_long_file_name_leaves_the_worktree_its_least(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let file = "a_long_name_".repeat(12);
    let top = two_worktrees(dir.path(), &"a-branch-name-".repeat(11), &file);
    let (mut harness, code) = with_bar(&top, cx);
    let visual = &mut harness.visual;
    for width in [899.0, 420.0, 300.0, 188.0] {
        resize(width, &code, visual);
        let [bar, first, last] = ["reader-bar", "code-previous-change", "code-more"]
            .map(|part| visual.debug_bounds(part).expect(part));
        let end = bar.right() - px(tokens().space.s10) + px(0.5);
        assert!(last.right() <= end, "{width}: {last:?} in {bar:?}");
        // Below that there is no room for both, and they are cut off.
        if width >= 300.0 {
            let [worktree, file] =
                ["code-worktree", "reader-file"].map(|part| visual.debug_bounds(part).expect(part));
            assert!(
                (worktree.size.width - px(48.0)).abs() < px(1.0),
                "{width}: {worktree:?}"
            );
            assert!(worktree.right() < file.left(), "{width}");
            let room = first.left() - px(tokens().size.reader_gap) + px(0.5);
            assert!(file.right() <= room, "{width}: {file:?}, {first:?}");
            // With the arrow back, the buttons and what is between them.
            assert!(file.size.width > px(width - 270.0), "{width}: {file:?}");
        }
    }
    harness.finish();
}
