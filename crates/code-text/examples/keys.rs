//! What each kind of key takes in a file of 200,000 lines, from the key until
//! every row is right again: `cargo run --release --example keys`.

use std::{fs, path::Path, sync::atomic::AtomicBool, time::Instant};

use agent_interface_code_text::{
    colour::Language,
    diff, indent, lines,
    motion::Motion,
    open::{Arrived, Open},
    place::Heights,
    reading,
    rows::Mode,
    text::{Selection, Text},
    typing::{self, Reach},
    undo::{Typed, Unmade},
    unsaved::{Disk, OnDisk, Question, Stand},
};

const HEIGHTS: Heights = Heights {
    row: 20.0,
    fold: 28.0,
    head: 4.0,
    below: 0.0,
    foot: 60.0,
    view: 1000.0,
};

const RUST: Option<Language> = Some(Language::Rust);

const LINES: usize = 200_000;

/// Each function has as many lines, with the blank one after it.
const FUNCTION: usize = 9;

/// Some times in microseconds: the middle one, one in a hundred, the slowest.
fn show(what: &str, mut times: Vec<f64>) {
    times.sort_by(f64::total_cmp);
    let at = |part: usize| times[(times.len() * part / 100).min(times.len() - 1)];
    println!(
        "  {what}: {:.1}, 99th {:.1}, slowest {:.1}",
        at(50),
        at(99),
        at(100)
    );
}

fn time(work: impl FnOnce()) -> f64 {
    let start = Instant::now();
    work();
    start.elapsed().as_secs_f64() * 1e6
}

/// Functions, with every `every`th line another one.
fn text(every: usize) -> String {
    (0..LINES)
        .map(|n| match n % FUNCTION {
            0 => format!("fn quay_{n}() {{\n"),
            7 => "}\n".to_owned(),
            8 => "\n".to_owned(),
            _ if every > 0 && n % every == 0 => format!("    let harbour_{n} = 1;\n"),
            _ => format!("    let ferry_{n} = quay.crossing({}, \"n\");\n", n * 7),
        })
        .collect()
}

/// Open and compared, with its colours read.
fn opened(base: &str, text: &str) -> Open {
    let mut open = Open::new(RUST, Text::new(base), Text::new(text), Mode::Changed);
    let changes = diff::compare(open.base(), open.text());
    println!("{} changes, microseconds", changes.len());
    open.compared(HEIGHTS, open.text().version(), changes);
    let colours = open.colours().unwrap().read(&AtomicBool::new(false));
    assert!(open.coloured(&colours.unwrap()));
    open
}

/// The first line of some function, always another one.
fn function(n: usize) -> usize {
    n * 7919 % (LINES / 2) / FUNCTION * FUNCTION
}

fn at_end(open: &mut Open, line: usize) {
    let end = open.text().line(line).end;
    open.select(HEIGHTS, Selection::at(end));
}

/// Right before the first word in a function.
fn at_words(open: &mut Open, n: usize) {
    let start = open.text().start_of(function(n) + 1);
    open.select(HEIGHTS, Selection::at(start + 4));
}

fn select_lines(open: &mut Open, line: usize, count: usize) {
    let selection = Selection {
        anchor: open.text().start_of(line),
        head: open.text().start_of(line + count),
    };
    open.select(HEIGHTS, selection);
}

fn many(open: &mut Open, n: usize) {
    select_lines(open, function(n), 10_000);
}

fn letters(open: &Open, letters: &str) -> Typed {
    let (text, selection) = (open.text(), open.selection());
    open.pairs().insert(text, open.syntax(), selection, letters)
}

fn press(open: &mut Open, key: impl Fn(&Open) -> Typed) {
    let typed = key(open);
    open.change(HEIGHTS, &typed);
}

/// Press a key at some places, and take it back.
fn key(
    open: &mut Open,
    what: &str,
    rounds: usize,
    before: impl Fn(&mut Open, usize),
    key: impl Fn(&Open) -> Typed,
) {
    let (mut pressed, mut undone) = (Vec::new(), Vec::new());
    for n in 0..rounds {
        before(open, n);
        pressed.push(time(|| press(open, &key)));
        undone.push(time(|| open.undo(HEIGHTS).unwrap()));
        // What was done before the key.
        while open.undo(HEIGHTS).is_ok() {}
    }
    show(what, pressed);
    show(&format!("{what}, taken back"), undone);
}

/// Those that look for the indentation of the file.
fn indentation(open: &mut Open) {
    let enter = |open: &Open| indent::enter(open.text(), open.syntax(), open.selection());
    let first = |open: &mut Open, n| at_end(open, function(n));
    key(open, "Enter after a bracket", 1000, first, enter);
    let tab = |open: &Open| indent::tab(open.text(), open.syntax(), open.selection());
    key(open, "Tab", 1000, at_words, tab);
    let back = |open: &Open| {
        let (text, selection) = (open.text(), open.selection());
        open.pairs().delete_back(text, selection, Reach::Character)
    };
    key(open, "Backspace before the words", 1000, at_words, back);
    let deeper = |open: &mut Open, n| {
        first(open, n);
        press(open, enter);
    };
    let closing = |open: &Open| letters(open, "}");
    key(open, "a closing bracket", 1000, deeper, closing);
}

/// Those that read their line up to the cursor, in the longest one they do
/// that in.
fn long_line(open: &mut Open) {
    let code = " + quay(1)".repeat(810);
    let end = |open: &mut Open, n| {
        at_end(open, function(n) + 1);
        press(open, |open| {
            typing::paste(open.text(), open.selection(), &code)
        });
    };
    let quote = |open: &Open| letters(open, "\"");
    key(open, "a quote behind 8,000 bytes", 1000, end, quote);
    let enter = |open: &Open| indent::enter(open.text(), open.syntax(), open.selection());
    key(open, "Enter behind 8,000 bytes", 1000, end, enter);
}

fn keys(open: &mut Open) {
    let end = |open: &mut Open, n| at_end(open, function(n) + 1);
    let letter = |open: &Open| letters(open, "x");
    key(open, "a letter that begins a step", 1000, end, letter);
    let typing = |open: &mut Open, n| {
        end(open, n);
        press(open, letter);
    };
    key(open, "a letter after another", 1000, typing, letter);
    indentation(open);
    long_line(open);
    let word = |open: &Open| {
        let (text, selection) = (open.text(), open.selection());
        open.pairs().delete_back(text, selection, Reach::Word)
    };
    key(open, "a word deleted", 1000, end, word);

    let comment = |open: &Open| lines::comment(open.text(), open.syntax(), open.selection());
    let down = |open: &Open| lines::move_down(open.text(), open.selection());
    let copy = |open: &Open| lines::copy_down(open.text(), open.selection());
    let tab = |open: &Open| indent::tab(open.text(), open.syntax(), open.selection());
    key(open, "a line made a comment", 1000, end, comment);
    key(open, "a line moved", 1000, end, down);
    key(open, "a line copied", 1000, end, copy);
    key(open, "Tab on 10,000 lines", 20, many, tab);
    key(open, "10,000 lines made comments", 20, many, comment);
    key(open, "10,000 lines moved", 20, many, down);
    key(open, "10,000 lines copied", 20, many, copy);

    for (what, motion) in [
        ("Down", Motion::Down(1)),
        ("Up", Motion::Up(1)),
        ("a page down", Motion::Down(50)),
        ("a word on", Motion::WordRight),
    ] {
        let times = (0..1000).map(|n| {
            end(open, n);
            time(|| open.go(HEIGHTS, motion, false))
        });
        let times = times.collect();
        show(what, times);
    }
}

/// An agent has written the file.
fn written(open: &mut Open, text: &str) -> f64 {
    let arrived = Arrived::new(open.base(), open.left(), &Text::new(text));
    time(|| assert!(open.arrived(HEIGHTS, arrived)))
}

/// It takes out some lines.
fn take_out(open: &mut Open, line: usize, count: usize) {
    let bytes = open.text().start_of(line)..open.text().start_of(line + count);
    let mut text: String = open.text().chunks().collect();
    text.replace_range(bytes, "");
    written(open, &text);
}

/// It writes one of every `every` lines anew, and in each round again.
fn write(open: &mut Open, every: usize, line: usize, round: usize) -> f64 {
    let text: String = open.text().chunks().collect();
    let new = |(n, old): (usize, &str)| {
        if n % every == line {
            format!("    let agent = {round};\n")
        } else {
            old.to_owned()
        }
    };
    let text: String = text.split_inclusive('\n').enumerate().map(new).collect();
    written(open, &text)
}

/// Undo when an agent has written the file since.
fn past_an_agent(open: &mut Open, what: &str, every: usize) {
    let (mut shown, mut undone, mut redone) = (Vec::new(), Vec::new(), Vec::new());
    for n in 0..10 {
        // Never a line the agent changes.
        at_end(open, function(n) / 10 * 10);
        press(open, |open| letters(open, "x"));
        shown.push(write(open, every, 5, n));
        undone.push(time(|| open.undo(HEIGHTS).unwrap()));
        redone.push(time(|| open.redo(HEIGHTS).unwrap()));
        open.undo(HEIGHTS).unwrap();
    }
    show(&format!("{what} shown"), shown);
    show(&format!("Undo past {what}"), undone);
    show(&format!("Redo past {what}"), redone);
}

/// Undo of a change to many lines when an agent has taken out as many since:
/// others further down, or one of two copies.
fn past_lines_taken_out(open: &mut Open, count: usize) {
    let text: String = open.text().chunks().collect();
    let (mut undone, mut told) = (Vec::new(), Vec::new());
    for _ in 0..3 {
        select_lines(open, 900, count);
        press(open, |open| {
            indent::tab(open.text(), open.syntax(), open.selection())
        });
        // Not beside a line that reads like one of these.
        take_out(open, 100_000, count);
        undone.push(time(|| open.undo(HEIGHTS).unwrap()));
        written(open, &text);

        select_lines(open, 900, count);
        press(open, |open| lines::copy_down(open.text(), open.selection()));
        take_out(open, 900, count);
        told.push(time(|| {
            assert_eq!(open.undo(HEIGHTS), Err(Unmade::Touched));
        }));
        written(open, &text);
    }
    show(
        &format!("Undo of Tab on {count} lines past as many taken out"),
        undone,
    );
    show(
        &format!("Undo of a copy of {count} lines refused, one is gone"),
        told,
    );
}

/// Undo of lines deleted when an agent has written the file since: other lines
/// of it, or these again, as it remembers them.
fn past_lines_put_back(open: &mut Open, count: usize) {
    let text: String = open.text().chunks().collect();
    let mut remembered = text.clone();
    remembered.replace_range(open.text().line(150_000), "    let agent = 0;");
    let delete = |open: &mut Open| {
        select_lines(open, 900, count);
        press(open, |open| lines::delete(open.text(), open.selection()));
    };
    let (mut undone, mut told) = (Vec::new(), Vec::new());
    for n in 0..3 {
        delete(open);
        // Never a line beside the place of these.
        write(open, 10, 5, n);
        undone.push(time(|| open.undo(HEIGHTS).unwrap()));
        written(open, &text);

        delete(open);
        written(open, &remembered);
        told.push(time(|| {
            assert_eq!(open.undo(HEIGHTS), Err(Unmade::Touched));
        }));
        written(open, &text);
    }
    show(
        &format!("Undo of {count} lines deleted past 20,000 lines of an agent"),
        undone,
    );
    show(
        &format!("Undo of {count} lines deleted refused, they are back"),
        told,
    );
}

/// Undo when an agent has changed the line of the last thousand steps.
fn past_steps_that_stay(open: &mut Open) {
    let (mut told, mut passed) = (Vec::new(), Vec::new());
    for n in 0..5 {
        at_end(open, 100);
        press(open, |open| letters(open, "x"));
        at_end(open, 1000 + n);
        for _ in 0..1000 {
            press(open, |open| letters(open, " "));
            press(open, |open| letters(open, "x"));
        }
        write(open, LINES, 1000 + n, n);
        told.push(time(|| {
            assert_eq!(open.undo(HEIGHTS), Err(Unmade::Touched));
        }));
        passed.push(time(|| open.undo(HEIGHTS).unwrap()));
    }
    show("Undo refused", told);
    show("Undo past 1,000 steps that stay", passed);
}

/// A text as it comes from the disk.
fn on_disk(folder: &Path, text: &str, others: &[&Text]) -> OnDisk {
    fs::write(folder.join("quay.rs"), text).unwrap();
    let working = reading::read(folder, Path::new("quay.rs"), &AtomicBool::new(false));
    OnDisk::new(&working.unwrap(), others)
}

/// From a key until it is known whether anything is unsaved. A letter was taken
/// out at the very end before, so the text is as long as the one on the disk and
/// differs from it only there: each look goes over the whole file.
fn weighed(open: &mut Open, what: &str, disk: &mut Disk, is_right: impl Fn(&Stand) -> bool) {
    let mut times = Vec::new();
    for _ in 0..1000 {
        at_end(open, LINES - 1);
        press(open, |open| {
            let (text, selection) = (open.text(), open.selection());
            open.pairs().delete_back(text, selection, Reach::Character)
        });
        let mut stand = None;
        times.push(time(|| {
            press(open, |open| letters(open, "x"));
            stand = Some(disk.weigh(open.text()));
        }));
        assert!(stand.is_some_and(|stand| is_right(&stand)));
        while open.undo(HEIGHTS).is_ok() {}
    }
    show(what, times);
}

fn unsaved(open: &mut Open) {
    let folder = tempfile::tempdir().unwrap();
    let text: String = open.text().chunks().collect();
    let mut disk = Disk::new(on_disk(folder.path(), &text, &[]));
    weighed(open, "a letter at the end, weighed", &mut disk, |stand| {
        matches!(stand, Stand::Unsaved)
    });
    // An agent has changed the same letter.
    let end = open.text().line(LINES - 1).end;
    let mut other = text;
    other.replace_range(end - 1..end, "y");
    let reading = disk.reading();
    let news = on_disk(folder.path(), &other, &[open.text(), &disk.shown()]);
    assert!(disk.news(reading, Ok(news)));
    // Every byte is looked at twice, and only while a question stands: so this may
    // take up to 4 ms, where other keys may take 1.
    weighed(
        open,
        "the same while another text waits",
        &mut disk,
        |stand| matches!(stand, Stand::Ask(Question::Changed(..))),
    );
}

fn main() {
    let (base, new) = (text(0), text(200));
    print!("{LINES} lines, ");
    let mut open = opened(&base, &new);
    keys(&mut open);
    unsaved(&mut open);
    past_steps_that_stay(&mut open);
    past_an_agent(&mut open, "an agent's line", LINES);
    past_an_agent(&mut open, "20,000 lines of an agent", 10);
    past_lines_taken_out(&mut open, 1_000);
    past_lines_taken_out(&mut open, 10_000);
    past_lines_put_back(&mut open, 1_000);
    past_lines_put_back(&mut open, 10_000);

    // Many small changes become one in each function, and come apart again.
    print!("the same with a third of the lines changed, ");
    let mut open = opened(&base, &text(2));
    let most = |open: &mut Open, n| select_lines(open, function(n), 50_000);
    let comment = |open: &Open| lines::comment(open.text(), open.syntax(), open.selection());
    key(&mut open, "50,000 lines made comments", 5, most, comment);

    // As many lines as a function has, so that all others stay where they are.
    let long = |n| {
        format!(
            "    const LONG_{n}: &str = \"{}\";\n",
            "ferry ".repeat(1500)
        )
    };
    let long: String = (0..FUNCTION).map(long).collect();
    print!("the same below {FUNCTION} lines of 9,000 bytes, ");
    let mut open = opened(&(long.clone() + &base), &(long + &new));
    indentation(&mut open);
}
