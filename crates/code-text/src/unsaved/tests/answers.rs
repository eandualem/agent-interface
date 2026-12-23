//! What the person answers when another program has written the file.

use std::ops::Range;

use super::*;
use crate::undo::Unmade;

impl File {
    fn use_new(&mut self, prepared: Prepared, put_away: &Text) -> bool {
        self.disk
            .use_new(&mut self.open, HEIGHTS, prepared, put_away)
    }

    /// The person takes the new text, and nothing comes in between.
    fn takes_the_new_one(&mut self) {
        let (mine, new) = (self.open.text().clone(), self.prepare());
        assert!(self.use_new(new, &mine));
    }
}

#[test]
fn the_new_text_takes_the_place_of_what_was_typed() {
    let mut file = File::new("a\n");
    file.type_in("b");
    file.holds("x\n");
    file.takes_the_new_one();
    assert_eq!((&*file.text(), &*file.stand()), ("x\n", "even"));
    file.type_in("c");
    file.holds("x\n");
    assert_eq!((&*file.text(), &*file.stand()), ("x\nc", "unsaved"));
}

#[test]
fn the_new_text_never_goes_over_a_letter_that_was_not_put_away() {
    let mut file = File::new("a\n");
    file.type_in("b");
    file.holds("x\n");
    let before = file.open.text().clone();
    let (new, same) = (file.prepare(), file.prepare());
    file.type_in("c");
    let now = file.open.text().clone();
    assert!(!file.use_new(new, &before));
    // Nor if only one of the two is of the text there is now.
    assert!(!file.use_new(same, &now));
    let new = file.prepare();
    assert!(!file.use_new(new, &before));
    assert_eq!((&*file.text(), &*file.stand()), ("a\nbc", "ask x\n"));
    let new = file.prepare();
    assert!(file.use_new(new, &now));
    assert_eq!((&*file.text(), &*file.stand()), ("x\n", "even"));
}

#[test]
fn only_the_newest_text_takes_the_place_of_what_was_typed() {
    let mut file = File::new("a\n");
    file.type_in("b");
    file.holds("x\n");
    let (mine, new) = (file.open.text().clone(), file.prepare());
    file.holds("y\n");
    assert!(!file.use_new(new, &mine));
    assert_eq!((&*file.text(), &*file.stand()), ("a\nb", "ask y\n"));
    // What was put away is still what the person has.
    let new = file.prepare();
    assert!(file.use_new(new, &mine));
    assert_eq!((&*file.text(), &*file.stand()), ("y\n", "even"));
}

/// What happens, and then the text there is and how it stands.
type Case = (fn(&mut File), &'static str, &'static str);

#[test]
fn the_new_text_stays_out_once_there_is_nothing_to_choose() {
    let cases: [Case; 4] = [
        (|file| file.hears(Err(Unread::Missing)), "a\nb", "ask: gone"),
        (|file| file.holds("a\n"), "a\nb", "unsaved"),
        (|file| assert!(file.keep_mine()), "a\nb", "unsaved"),
        (|file| file.undo(), "a\n", "show x\n"),
    ];
    for (happens, text, stand) in cases {
        let mut file = File::new("a\n");
        file.type_in("b");
        file.holds("x\n");
        let (on_disk, reading) = file.new_text();
        happens(&mut file);
        let now = file.open.text().clone();
        // Made with the text there is now, so that is not what keeps it out.
        let new = Prepared::new(file.open.base(), file.open.left(), on_disk, reading);
        assert!(!file.use_new(new, &now), "{stand}");
        assert_eq!((&*file.text(), &*file.stand()), (text, stand));
    }
}

/// The person has made one change, and has typed a letter and taken it back.
fn no_step_goes_past(bytes: Range<usize>, with: &str, new: &str) {
    let mut file = File::new("a\nb\nc\n");
    let typed = Typed {
        edits: vec![(bytes, with.to_owned())],
        selection: Selection::at(2),
        kind: Kind::Command,
    };
    file.open.change(HEIGHTS, &typed);
    file.type_in("d");
    file.undo();
    file.holds(new);
    file.takes_the_new_one();
    assert_eq!(file.open.undo(HEIGHTS), Err(Unmade::NoStep));
    assert_eq!(file.open.redo(HEIGHTS), Err(Unmade::NoStep));
    assert_eq!((&*file.text(), &*file.stand()), (new, "even"));
    // What is typed from here on is a step again.
    file.type_in("e");
    assert_eq!(file.text(), format!("{new}e"));
    file.undo();
    assert_eq!(file.open.undo(HEIGHTS), Err(Unmade::NoStep));
    assert_eq!((&*file.text(), &*file.stand()), (new, "even"));
}

#[test]
fn undo_does_not_take_out_a_line_that_the_other_program_wrote_as_well() {
    no_step_goes_past(2..2, "x\n", "a\nx\nB\nc\n");
}

#[test]
fn undo_does_not_put_a_line_back_beside_what_was_written_for_it() {
    no_step_goes_past(2..4, "", "A\nB\nc\n");
}

#[test]
fn all_steps_are_still_there_if_the_new_text_stays_out() {
    let mut file = File::new("a\n");
    file.type_in("b");
    file.open.end_step();
    file.type_in("c");
    file.holds("x\n");
    let new = file.prepare();
    file.undo();
    let now = file.open.text().clone();
    // It was prepared for another text.
    assert!(!file.use_new(new, &now));
    let new = file.prepare();
    file.holds("y\n");
    assert!(!file.use_new(new, &now));
    file.undo();
    assert_eq!(file.text(), "a\n");
    for text in ["a\nb", "a\nbc"] {
        file.open.redo(HEIGHTS).unwrap();
        assert_eq!(file.text(), text);
    }
}

#[test]
fn a_text_that_comes_after_the_new_one_is_shown_like_any_other() {
    for scrolls in [false, true] {
        let mut file = File::new(&numbered("quay"));
        file.type_in("b");
        file.holds(&numbered("ferry"));
        file.takes_the_new_one();
        if scrolls {
            file.open.scroll(HEIGHTS, 40.0);
        }
        let next = numbered("harbour");
        file.holds(&next);
        file.follow();
        assert_eq!((file.text(), file.stand()), (next, "even".to_owned()));
    }
}

/// `a` was being saved when the app died, and by then it was `ab` again. That
/// reads like the text that was shown, and yet it is asked about.
#[test]
fn nothing_is_owed_once_the_new_text_is_in() {
    let draft = Draft {
        text: Text::new("ab"),
        shown: Text::new("ab"),
        selection: Selection::at(0),
    };
    let (open, disk) = Unsaved::from(draft).open(None, Text::new(""), Mode::Whole);
    let mut file = File { open, disk };
    file.holds("a");
    assert_eq!(file.stand(), "ask a");
    file.takes_the_new_one();
    assert_eq!((&*file.text(), &*file.stand()), ("a", "even"));
}

/// The next save would write over a text that they have never heard of.
#[test]
fn nothing_is_kept_over_a_text_that_came_after_the_question_was_drawn() {
    let mut file = File::new("a\n");
    file.type_in("b");
    file.holds("x\n");
    let (_, drawn) = file.new_text();
    file.holds("y\n");
    assert!(!file.disk.keep_mine(&mut file.open, drawn));
    assert_eq!(file.stand(), "ask y\n");
    assert!(file.disk.save(file.open.text()).is_none());
    let (_, drawn) = file.new_text();
    assert!(file.disk.keep_mine(&mut file.open, drawn));
    assert_eq!((&*file.text(), &*file.stand()), ("a\nb", "unsaved"));
}
