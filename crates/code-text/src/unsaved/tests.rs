use std::fs;

use super::*;
use crate::{
    reading::Stamp,
    rows::Mode,
    text::Selection,
    undo::{Kind, Typed},
};

mod answers;
mod drafts;
mod saves;

const HEIGHTS: Heights = Heights {
    row: 20.0,
    fold: 20.0,
    head: 0.0,
    below: 0.0,
    foot: 0.0,
    view: 200.0,
};

/// An open file, and what is known of it on the disk.
struct File {
    open: Open,
    disk: Disk,
}

fn working(text: &str, damaged: bool) -> Working {
    // Any file has a stamp.
    let file = fs::File::open("/dev/null").unwrap();
    Working {
        text: text.to_owned(),
        damaged,
        is_executable: false,
        stamp: Stamp::of(&file).unwrap(),
    }
}

fn all(text: &Text) -> String {
    text.chunks().collect()
}

impl File {
    fn new(text: &str) -> Self {
        Self::with(OnDisk::new(&working(text, false), &[]))
    }

    fn with(shown: OnDisk) -> Self {
        Self {
            open: Open::new(None, Text::new(""), shown.text.clone(), Mode::Whole),
            disk: Disk::new(shown),
        }
    }

    fn text(&self) -> String {
        all(self.open.text())
    }

    /// A text as it was read, compared with those there are now.
    fn read(&self, text: &str, damaged: bool) -> OnDisk {
        let shown = self.disk.shown();
        OnDisk::new(&working(text, damaged), &[self.open.text(), &shown])
    }

    fn hears(&mut self, news: News) {
        let reading = self.disk.reading();
        assert!(self.disk.news(reading, news));
    }

    /// An agent writes the file, and it is read.
    fn holds(&mut self, text: &str) {
        let on_disk = self.read(text, false);
        self.hears(Ok(on_disk));
    }

    fn stand(&mut self) -> String {
        match self.disk.weigh(self.open.text()) {
            Stand::Even => "even".to_owned(),
            Stand::Unsaved => "unsaved".to_owned(),
            Stand::Show(on_disk, _) => format!("show {}", all(&on_disk.text)),
            Stand::NoText(why) => format!("no text: {why:?}"),
            Stand::Ask(Question::Changed(on_disk, _)) => format!("ask {}", all(&on_disk.text)),
            Stand::Ask(Question::Gone) => "ask: gone".to_owned(),
            Stand::Ask(Question::Unreadable) => "ask: unreadable".to_owned(),
        }
    }

    /// The text that is to be shown, or that the person is asked about.
    fn new_text(&mut self) -> (OnDisk, Reading) {
        match self.disk.weigh(self.open.text()) {
            Stand::Show(on_disk, reading) | Stand::Ask(Question::Changed(on_disk, reading)) => {
                (on_disk, reading)
            }
            other => panic!("there is no new text: {other:?}"),
        }
    }

    fn prepare(&mut self) -> Prepared {
        let (on_disk, reading) = self.new_text();
        Prepared::new(self.open.base(), self.open.left(), on_disk, reading)
    }

    fn take(&mut self, prepared: Prepared) -> bool {
        self.disk.put_in(&mut self.open, HEIGHTS, prepared)
    }

    /// The text that is to be shown goes in.
    fn follow(&mut self) {
        let prepared = self.prepare();
        assert!(self.take(prepared));
    }

    /// Letters typed one after the other are one step.
    fn type_in(&mut self, letter: &str) {
        let end = self.open.text().end();
        let typed = Typed {
            edits: vec![(end..end, letter.to_owned())],
            selection: Selection::at(end + letter.len()),
            kind: Kind::Typing,
        };
        self.open.change(HEIGHTS, &typed);
    }

    fn undo(&mut self) {
        self.open.undo(HEIGHTS).unwrap();
    }

    /// Whatever the newest news is, the answer is for that.
    fn keep_mine(&mut self) -> bool {
        let newest = lock(&self.disk.state).last;
        self.disk.keep_mine(&mut self.open, newest)
    }
}

fn numbered(name: &str) -> String {
    (0..200).map(|n| format!("{name} {n};\n")).collect()
}

/// It is compared with the text the person moved in last, and by then they are
/// in another one. That one does not count as typed because of it.
#[test]
fn a_text_that_a_scroll_or_a_click_keeps_out_leaves_nothing_unsaved() {
    for clicks in [false, true] {
        let mut file = File::new(&numbered("quay"));
        let (second, third) = (numbered("ferry"), numbered("harbour"));
        file.holds(&second);
        file.follow();
        file.holds(&third);
        let prepared = file.prepare();
        if clicks {
            file.open.select(HEIGHTS, Selection::at(5));
        } else {
            file.open.scroll(HEIGHTS, 40.0);
        }
        assert!(!file.take(prepared));
        assert_eq!(file.text(), second);
        assert_eq!(file.stand(), format!("show {third}"));
        file.follow();
        assert_eq!((file.text(), file.stand()), (third, "even".to_owned()));
    }
}

#[test]
fn a_new_text_never_goes_over_what_was_typed_while_it_was_prepared() {
    let mut file = File::new("a\n");
    file.holds("x\n");
    let prepared = file.prepare();
    file.type_in("b");
    assert!(!file.take(prepared));
    assert_eq!((&*file.text(), &*file.stand()), ("a\nb", "ask x\n"));
    // With nothing unsaved any more the question has an end.
    file.undo();
    assert_eq!(file.stand(), "show x\n");
    let prepared = file.prepare();
    file.type_in("b");
    file.undo();
    assert!(file.take(prepared));
    assert_eq!((&*file.text(), &*file.stand()), ("x\n", "even"));
}

/// A text can wait until another one is prepared. `Open` would take it then, as
/// it was compared with the text that has the letter in it.
#[test]
fn a_new_text_never_goes_over_what_was_typed_before_it_was_prepared() {
    let mut file = File::new("a\n");
    file.holds("x\n");
    let (on_disk, reading) = file.new_text();
    file.type_in("b");
    let prepared = Prepared::new(file.open.base(), file.open.left(), on_disk, reading);
    assert!(!file.take(prepared));
    assert_eq!((&*file.text(), &*file.stand()), ("a\nb", "ask x\n"));
}

#[test]
fn a_late_text_does_not_go_over_one_that_was_kept() {
    let mut file = File::new("a\n");
    file.holds("x\n");
    let prepared = file.prepare();
    file.type_in("b");
    assert!(file.keep_mine());
    // The very text the other one was prepared for, but unsaved now.
    file.undo();
    assert_eq!(file.stand(), "unsaved");
    assert!(!file.take(prepared));
    assert_eq!((&*file.text(), &*file.stand()), ("a\n", "unsaved"));
}

#[test]
fn a_late_text_does_not_go_in_once_the_file_is_as_it_was() {
    let mut file = File::new("a\n");
    file.holds("x\n");
    let prepared = file.prepare();
    file.holds("a\n");
    assert_eq!(file.stand(), "even");
    assert!(!file.take(prepared));
    assert_eq!((&*file.text(), &*file.stand()), ("a\n", "even"));
}

/// A program that writes without a pause would keep every one of them out.
#[test]
fn a_text_goes_in_though_a_newer_one_waits() {
    for newer in ["y\n", "a\n"] {
        let mut file = File::new("a\n");
        file.holds("x\n");
        let prepared = file.prepare();
        file.holds(newer);
        assert!(file.take(prepared));
        assert_eq!(
            (&*file.text(), file.stand()),
            ("x\n", format!("show {newer}"))
        );
        file.follow();
        assert_eq!((&*file.text(), &*file.stand()), (newer, "even"));
    }
}

#[test]
fn a_text_that_reads_like_the_persons_leaves_nothing_unsaved() {
    let mut file = File::new("a\n");
    file.type_in("b");
    assert_eq!(file.stand(), "unsaved");
    file.holds("a\nb");
    assert_eq!(file.stand(), "even");
    // Known by its version from here on, without a look at the bytes.
    assert_eq!(file.disk.shown().version(), file.open.text().version());
    file.undo();
    assert_eq!(file.stand(), "unsaved");
}

/// The steps end only where the person takes a text in the place of theirs.
#[test]
fn undo_still_takes_back_what_was_typed_before_a_new_text_was_shown() {
    let mut file = File::new("a\n");
    file.type_in("b");
    file.holds("a\nb");
    assert_eq!(file.stand(), "even");
    file.holds("x\nb");
    file.follow();
    file.undo();
    assert_eq!((&*file.text(), &*file.stand()), ("x\n", "unsaved"));
}

#[test]
fn a_comparison_counts_only_for_the_text_it_was_made_with() {
    let mut file = File::new("a\n");
    file.type_in("b");
    let same = file.read("a\nb", false);
    file.type_in("c");
    file.hears(Ok(same));
    assert_eq!(file.stand(), "ask a\nb");

    let mut file = File::new("a\n");
    let other = file.read("a\nb", false);
    file.type_in("b");
    file.hears(Ok(other));
    assert_eq!(file.stand(), "even");
}

#[test]
fn a_question_ends_once_the_file_is_as_it_was() {
    let mut file = File::new("a\n");
    file.type_in("b");
    for news in [
        Ok(file.read("x\n", false)),
        Err(Unread::Missing),
        Err(Unread::Binary),
        Ok(file.read("caf\u{fffd}\n", true)),
    ] {
        file.hears(news);
        assert!(file.stand().starts_with("ask"));
        file.holds("a\n");
        assert_eq!(file.stand(), "unsaved");
    }
    assert_eq!(file.text(), "a\nb");
}

#[test]
fn a_letter_typed_after_the_file_was_lost_asks() {
    for (why, page, asks) in [
        (Unread::Missing, "no text: Missing", "ask: gone"),
        (Unread::Binary, "no text: Binary", "ask: unreadable"),
    ] {
        let mut file = File::new("a\n");
        file.hears(Err(why));
        assert_eq!(file.stand(), page);
        file.type_in("b");
        assert_eq!(file.stand(), asks);
        file.undo();
        assert_eq!(file.stand(), page);
        file.holds("x\n");
        file.follow();
        assert_eq!((&*file.text(), &*file.stand()), ("x\n", "even"));
    }
}

/// The sign for a broken byte is one that a person can type.
#[test]
fn a_damaged_text_is_never_taken_for_the_persons() {
    let mut file = File::new("caf");
    file.type_in("\u{fffd}");
    let damaged = file.read("caf\u{fffd}", true);
    file.hears(Ok(damaged));
    assert_eq!(file.stand(), "ask: unreadable");
    assert!(!file.keep_mine());
}

#[test]
fn a_damaged_file_that_was_mended_is_shown_anew_though_it_reads_the_same() {
    let mut file = File::with(OnDisk::new(&working("caf\u{fffd}", true), &[]));
    file.holds("caf\u{fffd}");
    let mended = file.prepare();
    assert!(!mended.on_disk.damaged);
    assert!(file.take(mended));
    assert_eq!(file.stand(), "even");
    // It counts like any other from here on.
    file.type_in("b");
    file.holds("caf\u{fffd}");
    assert_eq!(file.stand(), "unsaved");
}

#[test]
fn what_is_kept_is_unsaved_against_the_text_it_was_kept_over() {
    let mut file = File::new("a\n");
    assert!(!file.keep_mine());
    file.type_in("b");
    file.holds("x\n");
    assert!(file.keep_mine());
    assert_eq!((&*file.text(), &*file.stand()), ("a\nb", "unsaved"));
    file.holds("x\n");
    assert_eq!(file.stand(), "unsaved");
    file.holds("a\n");
    assert_eq!(file.stand(), "ask a\n");
}

#[test]
fn nothing_is_kept_over_a_file_that_is_gone_by_then() {
    let mut file = File::new("a\n");
    file.type_in("b");
    file.holds("x\n");
    assert_eq!(file.stand(), "ask x\n");
    file.hears(Err(Unread::Missing));
    assert!(!file.keep_mine());
    assert_eq!(file.stand(), "ask: gone");
    file.holds("x\n");
    assert_eq!(file.stand(), "ask x\n");
}

#[test]
fn undo_takes_back_only_what_was_typed_since_the_answer() {
    let mut file = File::new("a\n");
    file.type_in("b");
    file.holds("x\n");
    assert!(file.keep_mine());
    file.type_in("c");
    file.undo();
    assert_eq!(file.text(), "a\nb");
    file.undo();
    assert_eq!((&*file.text(), &*file.stand()), ("a\n", "unsaved"));
}

#[test]
fn a_read_that_was_cancelled_or_overtaken_changes_nothing() {
    let mut file = File::new("a\n");
    let [first, second, third, fourth] = [(); 4].map(|()| file.disk.reading());
    let [x, y, z] = ["x\n", "y\n", "z\n"].map(|text| file.read(text, false));
    assert!(!file.disk.news(second, Err(Unread::Cancelled)));
    // The one cancelled began later, but it brought nothing.
    assert!(file.disk.news(first, Ok(x)));
    assert!(!file.disk.news(third, Err(Unread::Cancelled)));
    assert_eq!(file.stand(), "show x\n");
    assert!(file.disk.news(fourth, Ok(y)));
    assert!(!file.disk.news(third, Ok(z)));
    assert_eq!(file.stand(), "show y\n");
    // Also when the newer one is dealt with.
    file.follow();
    let late = file.read("z\n", false);
    assert!(!file.disk.news(third, Ok(late)));
    assert_eq!(file.stand(), "even");
}
