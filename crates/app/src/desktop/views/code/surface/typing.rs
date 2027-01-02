//! What the person does to the text.
//!
//! Every change they make goes through [`Surface::type_with`], or takes one back.
//! With a caret the keys are those of an editor, and all that is a letter is left
//! to the input method, which brings it here through `input`. Without one they are
//! those of a reader, in `select`.

use agent_interface_code_text::{
    indent, lines,
    motion::Motion,
    open::Open,
    text::{Selection, Text},
    typing::{self, Reach},
    undo::Typed,
};
use gpui::{ClipboardItem, Context, KeyDownEvent, Keystroke, Modifiers, Window};

use super::{Heights, Surface, lines::Side};
use crate::desktop::{
    held,
    shortcuts::command_modifier,
    views::code::saving::{Choice, strip::Act},
};

const IS_MAC: bool = cfg!(target_os = "macos");

/// Beside the text in the clipboard, where that is a line that was cut as a whole. No
/// other program knows of it, and to all of them it is a text like any other.
const LINE: &str = "agent-interface code line";

/// By what a key goes or deletes that is held together with these.
fn reach(mods: Modifiers) -> Option<Reach> {
    let (word, line, others) = if IS_MAC {
        (mods.alt, mods.platform, mods.control)
    } else {
        (mods.control, false, mods.alt || mods.platform)
    };
    match (word, line) {
        _ if others => None,
        (false, false) => Some(Reach::Character),
        (true, false) => Some(Reach::Word),
        (false, true) => Some(Reach::Line),
        (true, true) => None,
    }
}

/// Where a key goes. A page has some screen lines.
fn motion(key: &str, reach: Reach, page: usize) -> Option<Motion> {
    use Reach::{Character, Line, Word};
    Some(match (key, reach) {
        ("left", Character) => Motion::Left,
        ("left", Word) => Motion::WordLeft,
        ("left", Line) | ("home", Character) => Motion::LineStart,
        ("right", Character) => Motion::Right,
        ("right", Word) => Motion::WordRight,
        ("right", Line) | ("end", Character) => Motion::LineEnd,
        ("up", Character) => Motion::Up(1),
        ("pageup", Character) => Motion::Up(page),
        ("up", Line) | ("home", Word | Line) => Motion::Start,
        ("down", Character) => Motion::Down(1),
        ("pagedown", Character) => Motion::Down(page),
        ("down", Line) | ("end", Word | Line) => Motion::End,
        _ => return None,
    })
}

fn copy_all(text: &Text, cx: &mut Context<Surface>) {
    let text = text.slice(0..text.end()).into_owned();
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

impl Surface {
    /// Make a change of the person where the caret is. Returns `false` if there is
    /// none, or if another view has something unsaved in this file.
    pub(super) fn type_with(
        &mut self,
        cx: &mut Context<Self>,
        typed: impl FnOnce(&Open) -> Typed,
    ) -> bool {
        if !self.has_caret() {
            return false;
        }
        let typed = typed(&self.open);
        if !typed.edits.is_empty() && !self.saving.claim(cx) {
            return false;
        }
        (self.removed, self.saving.unmade) = (None, None);
        self.change(cx, |open, heights| open.change(heights, &typed));
        self.settle(cx);
        self.caret_moved(cx);
        true
    }

    /// Take the last step back, or do it again. After a save that is a change as
    /// any other.
    fn step(&mut self, again: bool, cx: &mut Context<Self>) {
        if !self.saving.claim(cx) {
            return;
        }
        self.removed = None;
        let made = self.change(cx, |open, heights| match again {
            true => open.redo(heights),
            false => open.undo(heights),
        });
        let is_made = made.is_ok();
        self.saving.unmade = made.err().map(|why| (why, again));
        self.settle(cx);
        if is_made {
            self.caret_moved(cx);
            if !self.has_caret() {
                // The next frame only follows a caret.
                self.open.show_cursor(self.heights());
            }
        }
    }

    /// Take a step back or do it again if that is what the key is for.
    fn step_by_key(&mut self, key: &Keystroke, cx: &mut Context<Self>) -> bool {
        let mods = key.modifiers;
        let others = mods.alt || if IS_MAC { mods.control } else { mods.platform };
        if !command_modifier(mods) || others {
            return false;
        }
        let again = match key.key.as_str() {
            "z" => mods.shift,
            "y" if !IS_MAC && !mods.shift => true,
            _ => return false,
        };
        self.step(again, cx);
        true
    }

    pub(in super::super) fn save(&mut self, cx: &mut Context<Self>) {
        self.saving.save(self.open.text(), cx);
    }

    /// Do what was clicked in the line below the text.
    pub(in super::super) fn act(&mut self, act: Act, cx: &mut Context<Self>) {
        match act {
            Act::KeepMine(number) => {
                // Not if another text has come since that was drawn: they are asked
                // about that one then.
                self.saving.disk.keep_mine(&mut self.open, number);
                self.settle(cx);
            }
            Act::SaveAnew => {
                self.saving.save_anew(self.open.text(), cx);
                // The question is answered.
                self.settle(cx);
            }
            Act::UseNew => self.saving.choose(Choice::UseNew, self.open.text(), cx),
            Act::Discard => self.saving.choose(Choice::Discard, self.open.text(), cx),
            Act::TryAgain => self.save(cx),
            Act::CopyMine => copy_all(self.open.text(), cx),
            Act::CopyPutAway => {
                if let Some(text) = self.saving.put_away() {
                    copy_all(text, cx);
                }
            }
            Act::ClosePutAway => self.saving.close_put_away(cx),
            // They belong to the file and not to this view.
            Act::CloseFailure(_) | Act::CloseLate(_) | Act::CloseAside | Act::BringHere => {}
        }
    }

    /// Change what is selected, or what is at the caret. Nothing is changed while lines
    /// taken out are selected: they are not in the text, and what stands beside them is
    /// not what the person sees selected.
    fn change_selected(
        &mut self,
        cx: &mut Context<Self>,
        typed: impl FnOnce(&Open) -> Typed,
    ) -> bool {
        self.selected(Side::Base).is_empty() && self.type_with(cx, typed)
    }

    fn cut(&mut self, cx: &mut Context<Self>) {
        let mut sides = [Side::Current, Side::Base].into_iter();
        if sides.all(|side| self.selected(side).is_empty()) {
            return self.cut_line(cx);
        }
        // Also of lines taken out, which are not in the text to be cut.
        self.copy(cx);
        self.change_selected(cx, |open| {
            typing::delete_forward(open.text(), open.selection(), Reach::Character)
        });
    }

    /// Cut the line of the caret. This is how a line is deleted, too.
    fn cut_line(&mut self, cx: &mut Context<Self>) {
        let cut = lines::cut(self.open.text(), self.open.selection().head);
        if let Some((line, typed)) = cut
            && self.type_with(cx, |_| typed)
        {
            let line = ClipboardItem::new_string_with_metadata(line, LINE.to_owned());
            cx.write_to_clipboard(line);
        }
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let is_line = item.metadata().is_some_and(|said| said == LINE)
            && self.selected(Side::Current).is_empty();
        if let Some(pasted) = item.text().filter(|pasted| !pasted.is_empty()) {
            self.type_with(cx, |open| match is_line {
                true => lines::paste(open.text(), open.selection().head, &pasted),
                false => typing::paste(open.text(), open.selection(), &pasted),
            });
        }
    }

    /// Move the lines that are selected, or that of the caret, or put a copy of them
    /// beside them.
    fn carry(&mut self, up: bool, copies: bool, cx: &mut Context<Self>) {
        let command: fn(&Text, Selection) -> Typed = match (up, copies) {
            (true, false) => lines::move_up,
            (false, false) => lines::move_down,
            (true, true) => lines::copy_up,
            (false, true) => lines::copy_down,
        };
        self.change_selected(cx, |open| command(open.text(), open.selection()));
    }

    fn go(&mut self, motion: Motion, extend: bool, cx: &mut Context<Self>) {
        self.removed = None;
        self.open.go(self.heights(), motion, extend);
        self.caret_moved(cx);
    }

    /// The text hears each key first. What it does not use goes on to those around
    /// it and then to the input method.
    pub(super) fn key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        self.saving.forget_unmade(cx);
        let is_used = if self.has_caret() {
            // Held on, it has closed what lay over the text, and does no more.
            let is_done = held::is_held(event) && key.key == "escape";
            // The input method uses the keys itself as long as it composes.
            self.marked().is_none() && (is_done || self.key_at_caret(key, cx))
        } else if key.key == "enter" && !key.modifiers.modified() {
            // One that is still held from opening the file asks for nothing.
            !held::is_held(event) && self.bring_caret_by_key(window, cx)
        } else {
            // What was typed can be taken back also after Escape.
            self.key(key, cx) || self.saving.is_typed() && self.step_by_key(key, cx)
        };
        if is_used {
            cx.stop_propagation();
        }
    }

    /// Whether the key does something at the caret.
    fn key_at_caret(&mut self, key: &Keystroke, cx: &mut Context<Self>) -> bool {
        if self.step_by_key(key, cx) {
            return true;
        }
        let (name, mods) = (key.key.as_str(), key.modifiers);
        let others = mods.alt || if IS_MAC { mods.control } else { mods.platform };
        if command_modifier(mods) && !others {
            match name {
                "x" if !mods.shift => self.cut(cx),
                "v" if !mods.shift => self.paste(cx),
                "s" if !mods.shift => self.save(cx),
                // On many keyboards it is there only with Shift.
                "/" if !mods.alt => {
                    self.change_selected(cx, |open| {
                        lines::comment(open.text(), open.syntax(), open.selection())
                    });
                }
                "a" | "c" => return self.key(key, cx),
                _ => return self.key_with_reach(name, mods, cx),
            }
            return true;
        }
        match name {
            "f7" => self.key(key, cx),
            "escape" if !mods.modified() => {
                self.drop_caret(cx);
                true
            }
            "up" | "down" if mods.alt && !mods.control && !mods.platform => {
                self.carry(name == "up", mods.shift, cx);
                true
            }
            _ => self.key_with_reach(name, mods, cx),
        }
    }

    fn key_with_reach(&mut self, name: &str, mods: Modifiers, cx: &mut Context<Self>) -> bool {
        let Some(reach) = reach(mods) else {
            return false;
        };
        let Heights { row, view, .. } = self.heights();
        // One of the page before stays in sight.
        let page = ((view / row) as usize).saturating_sub(1).max(1);
        if let Some(motion) = motion(name, reach, page) {
            self.go(motion, mods.shift, cx);
            return true;
        }
        let deletes = match reach {
            // Where no key goes to the end of a line by itself.
            Reach::Word if !IS_MAC && mods.shift => Reach::Line,
            reach => reach,
        };
        match (name, reach) {
            ("backspace", _) => self.change_selected(cx, |open| {
                let (text, selection) = (open.text(), open.selection());
                open.pairs().delete_back(text, selection, deletes)
            }),
            ("delete", _) => self.change_selected(cx, |open| {
                typing::delete_forward(open.text(), open.selection(), deletes)
            }),
            ("enter", Reach::Character) => self.type_with(cx, |open| {
                indent::enter(open.text(), open.syntax(), open.selection())
            }),
            ("tab", Reach::Character) => self.type_with(cx, |open| match mods.shift {
                true => indent::tab_back(open.text(), open.selection()),
                false => indent::tab(open.text(), open.syntax(), open.selection()),
            }),
            _ => return false,
        };
        true
    }
}
