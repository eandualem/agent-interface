use std::{
    fs,
    os::unix::fs::symlink,
    time::{Duration, Instant},
};

use super::*;
use crate::matcher::Query;

fn needle() -> Matcher {
    let text = "needle".to_owned();
    Matcher::new(&Query {
        text,
        ..Query::default()
    })
    .unwrap()
}

fn later() -> Until {
    Until::new(Instant::now() + Duration::from_secs(20))
}

fn find(top: &Path, paths: &[impl AsRef<str> + Sync]) -> (Vec<FileMatches>, End) {
    let mut found = Vec::new();
    let end = search(top, paths, &needle(), &later(), |file| found.push(file));
    (found, end)
}

#[test]
fn only_text_inside_the_worktree_is_looked_at() {
    let folder = tempfile::tempdir().unwrap();
    let outside = folder.path().canonicalize().unwrap();
    let top = outside.join("worktree");
    fs::create_dir_all(top.join(".git")).unwrap();
    fs::create_dir(top.join("src")).unwrap();
    for file in ["src/a.rs", ".git/config", "../secret"] {
        fs::write(top.join(file), "one\nneedle").unwrap();
    }
    fs::write(top.join("latin"), b"caf\xe9 needle\n").unwrap();
    fs::write(top.join("image"), "needle\0").unwrap();
    // Git looks for a NUL only near the start, and so does the open file.
    let late = [&[b'x'; BINARY][..], b"\0\nneedle"].concat();
    fs::write(top.join("late"), late).unwrap();
    let mut big = vec![b'x'; git::BIG];
    big.extend(b"\nneedle");
    fs::write(top.join("big"), big).unwrap();
    symlink(outside.join("secret"), top.join("link")).unwrap();
    symlink(&outside, top.join("linked")).unwrap();

    let paths = [
        "../secret",
        ".git/config",
        "big",
        "gone",
        "image",
        "late",
        "latin",
        "link",
        "linked/secret",
        "src",
        "src/a.rs",
    ];
    let (found, end) = find(&top, &paths);
    let line = |number, shown: &str, start| FoundLine {
        number,
        from: 0,
        shown: shown.to_owned(),
        marks: iter::once(start..start + 6).collect(),
        goes_on: false,
    };
    let expected = [
        ("late", line(1, "needle", 0)),
        ("latin", line(0, "caf\u{fffd} needle", 7)),
        ("src/a.rs", line(1, "needle", 0)),
    ];
    let expected = expected.map(|(path, line)| FileMatches {
        path: path.to_owned(),
        lines: vec![line],
    });
    assert_eq!(found, expected);
    assert_eq!(end, End::Whole);
}

#[test]
fn files_come_in_the_order_they_were_named() {
    let folder = tempfile::tempdir().unwrap();
    let top = folder.path().canonicalize().unwrap();
    let paths: Vec<_> = (0..100).map(|number| format!("f{number}")).collect();
    for (number, path) in paths.iter().enumerate() {
        // The earlier ones take longer.
        let text = "nothing\n".repeat((100 - number) * 500) + "needle";
        fs::write(top.join(path), text).unwrap();
    }
    let (found, end) = find(&top, &paths);
    assert!(found.iter().map(|file| &file.path).eq(&paths));
    assert_eq!(end, End::Whole);
}

#[test]
fn too_many_lines_are_cut_off_and_said() {
    let folder = tempfile::tempdir().unwrap();
    let top = folder.path().canonicalize().unwrap();
    for (path, lines) in [("a", MOST - 1), ("b", 1), ("c", 1), ("d", MOST * 2)] {
        fs::write(top.join(path), "needle\n".repeat(lines)).unwrap();
    }
    let given = |paths: &[&str]| {
        let (found, end) = find(&top, paths);
        let lines: Vec<_> = found.iter().map(|file| file.lines.len()).collect();
        (lines, end)
    };
    assert_eq!(given(&["a", "b"]), (vec![MOST - 1, 1], End::Whole));
    assert_eq!(given(&["a", "b", "c"]), (vec![MOST - 1, 1], End::TooMany));
    assert_eq!(given(&["b", "d", "a"]), (vec![1, MOST - 1], End::TooMany));
}

#[test]
fn nothing_is_given_once_it_is_cancelled() {
    let folder = tempfile::tempdir().unwrap();
    let top = folder.path().canonicalize().unwrap();
    for path in ["a", "b", "c"] {
        fs::write(top.join(path), "needle").unwrap();
    }
    let (until, mut given) = (later(), 0);
    let end = search(&top, &["a", "b", "c"], &needle(), &until, |_| {
        given += 1;
        until.cancel();
    });
    assert_eq!((given, end), (1, End::Stopped));
}

#[test]
fn a_file_larger_than_one_step_is_read_whole() {
    let folder = tempfile::tempdir().unwrap();
    let top = folder.path().canonicalize().unwrap();
    // The first step ends inside the `ä`.
    let text = "x\n".repeat(STEP / 2 - 1) + "xä needle";
    assert!(!text.is_char_boundary(STEP));
    fs::write(top.join("a"), text).unwrap();
    let (found, end) = find(&top, &["a"]);
    let line = &found[0].lines[0];
    assert_eq!(line.number, STEP / 2 - 1);
    assert_eq!(line.shown, "xä needle");
    assert_eq!(end, End::Whole);
}

#[test]
fn a_line_full_of_marks_does_not_hold_up_a_search() {
    let folder = tempfile::tempdir().unwrap();
    let top = folder.path().canonicalize().unwrap();
    // Every look goes to the end of the line, for a `uuid` that is not there.
    fs::write(top.join("a"), "id ".repeat(40_000)).unwrap();
    let query = Query {
        text: "id(.*uuid)?".to_owned(),
        regex: true,
        ..Query::default()
    };
    let matcher = Matcher::new(&query).unwrap();
    let until = Until::new(Instant::now() + Duration::from_secs(10));
    let mut found = Vec::new();
    let end = search(&top, &["a"], &matcher, &until, |file| found.push(file));
    assert_eq!(end, End::Whole);
    let marks = found[0].lines[0].marks.iter().map(|mark| mark.start);
    assert!(marks.eq((0..SHOWN).step_by(3)));
}

#[test]
fn a_long_line_is_shown_around_its_first_mark() {
    let long = |before: usize, after: usize| {
        let text = "ä".repeat(before) + "needle" + &"ö".repeat(after) + "needle";
        let mut found = Vec::new();
        needle().lines(iter::once(text.as_str()), SHOWN, &later(), |line| {
            found.push(FoundLine::of(line));
            ControlFlow::Continue(())
        });
        let line = found.pop().unwrap();
        let mut marked = line.marks.iter().map(|mark| &line.shown[mark.clone()]);
        assert!(marked.all(|mark| "needle".starts_with(mark)));
        let marks: Vec<_> = line.marks.iter().map(|mark| mark.start).collect();
        (line.from, line.shown.chars().count(), marks, line.goes_on)
    };
    // As long as may be shown, and one character longer.
    assert_eq!(long(100, 88), (0, 200, vec![200, 382], false));
    assert_eq!(long(100, 89), (120, 141, vec![80, 264], false));
    // The second mark is left out, or cut.
    assert_eq!(long(100, 300), (120, 200, vec![80], true));
    assert_eq!(long(100, 151), (120, 200, vec![80, 388], true));
}
