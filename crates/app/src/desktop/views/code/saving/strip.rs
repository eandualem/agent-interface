//! What the person has to know about what is unsaved, in one line below the text,
//! where it moves nothing they type.

use agent_interface_code_text::{undo::Unmade, unsaved::Reading, write::Unwritten};
use gpui::{App, Context, Div, Focusable, Stateful, Window, div, prelude::*, px};

use super::{
    Asked, Saving,
    holders::{self, Late},
    shelf,
    store::Whose,
};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    views::{
        code::{Code, file::File},
        selection,
    },
};

/// What a click in the line does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Act {
    /// Of the question with this number, the one that was drawn.
    KeepMine(Reading),
    UseNew,
    /// Of a file that is gone.
    SaveAnew,
    CopyMine,
    Discard,
    TryAgain,
    /// Of the failure with this number.
    CloseFailure(u64),
    CopyPutAway,
    ClosePutAway,
    /// The person has read the line about what another program wrote, with this number.
    CloseLate(u64),
    CloseAside,
    /// What another pane has unsaved in this file.
    BringHere,
}

impl Act {
    /// Its name in the window, and what the button says. Nothing for a cross.
    pub(super) fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::KeepMine(_) => ("code-strip-keep", "Keep mine"),
            Self::UseNew => ("code-strip-use", "Use the new text"),
            Self::SaveAnew => ("code-strip-anew", "Save it again"),
            Self::CopyMine | Self::CopyPutAway => ("code-strip-copy", "Copy it"),
            Self::Discard => ("code-strip-discard", "Discard"),
            Self::TryAgain => ("code-strip-again", "Try again"),
            Self::BringHere => ("code-strip-bring", "Bring them here"),
            Self::CloseFailure(_) | Self::ClosePutAway | Self::CloseLate(_) | Self::CloseAside => {
                ("code-strip-close", "")
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Strip {
    icon: &'static str,
    pub(super) words: String,
    /// Small, below them.
    pub(super) more: Option<String>,
    pub(super) acts: Vec<Act>,
    /// What the cross does.
    pub(super) closes: Option<Act>,
    /// `false` while a choice is being done.
    is_ready: bool,
}

impl Strip {
    fn new(words: impl Into<String>, acts: &[Act], closes: Option<Act>) -> Self {
        Self {
            icon: "triangle-alert",
            words: words.into(),
            more: None,
            acts: acts.to_vec(),
            closes,
            is_ready: true,
        }
    }

    /// For what is no trouble.
    fn news(words: impl Into<String>, acts: &[Act], closes: Option<Act>) -> Self {
        Self {
            icon: "info",
            ..Self::new(words, acts, closes)
        }
    }

    /// The first thing there is to say of the file on screen, in the order in which
    /// it matters.
    pub(super) fn of(file: &File, cx: &App) -> Option<Self> {
        let target = file.on_screen()?;
        let saving = file.surface().map(|view| &view.read(cx).saving);
        if let Some(saving) = saving
            && let Some(asked) = saving.asked()
        {
            return Some(Self::ask(asked, saving, holders::failure(target, cx)));
        }
        // Not where this pane has them already and is about to show them.
        if holders::is_held_elsewhere(target, file.views(), cx) {
            let words = "This file has unsaved changes in another pane.";
            return Some(Self::news(words, &[Act::BringHere], None));
        }
        let is_unsaved = saving.is_some_and(Saving::is_unsaved);
        if let Some((number, why)) = holders::failure(target, cx) {
            let words = match why {
                // The text itself may be saved by now.
                Unwritten::Kept(_) if !is_unsaved => format!("{}.", capital(&why.to_string())),
                _ => format!("Not saved: {why}."),
            };
            let again: &[Act] = if is_unsaved { &[Act::TryAgain] } else { &[] };
            let closes = Some(Act::CloseFailure(number));
            return Some(Self::new(words, again, closes));
        }
        if let Some((number, late)) = holders::late(target, cx) {
            return Some(Self::of_late(number, late));
        }
        if let Some(strip) = saving.and_then(Self::of_view) {
            return Some(strip);
        }
        let aside = holders::aside(target, cx)?.display();
        Some(Self::new(
            format!("An earlier unsaved text of this file could not be read. It is in {aside}."),
            &[],
            Some(Act::CloseAside),
        ))
    }

    fn ask(asked: Asked, saving: &Saving, failure: Option<(u64, &Unwritten)>) -> Self {
        let mut strip = match asked {
            Asked::Changed(number) => Self {
                more: Some("Yours is then kept for 30 days.".to_owned()),
                ..Self::new(
                    "This file has changed on disk.",
                    &[Act::KeepMine(number), Act::UseNew],
                    None,
                )
            },
            Asked::Gone => Self {
                more: Some(match failure {
                    Some((_, why)) => format!("It could not be saved: {why}."),
                    None => "Saved again, it can be read by you alone.".to_owned(),
                }),
                ..Self::new(
                    "This file is no longer on disk. Your text is still here.",
                    &[Act::SaveAnew, Act::CopyMine, Act::Discard],
                    None,
                )
            },
            Asked::Unreadable => Self::new(
                "This file cannot be read any more. Your text is still here.",
                &[Act::CopyMine, Act::Discard],
                None,
            ),
        };
        if let Some(why) = &saving.not_kept {
            strip.more = Some(format!(
                "Your text could not be kept, so nothing was changed: {why}."
            ));
        }
        strip.is_ready = saving.choosing.is_none();
        strip
    }

    /// What another program wrote into the file that a save had just replaced.
    fn of_late(number: u64, late: &Late) -> Self {
        let words = "Another program wrote into this file while it was saved. What it wrote";
        let closes = Some(Act::CloseLate(number));
        match late {
            Ok(kept) => {
                let until = shelf::last_day(kept).map(|day| format!(" until {day}"));
                let until = until.unwrap_or_default();
                let words = format!("{words} is in \"{}\"{until}.", shelf::NAME);
                let is_cut = kept.whose == Whose::StartOfTheirs;
                Self {
                    more: is_cut.then(|| "Only its first 16 MB are kept.".to_owned()),
                    ..Self::news(words, &[], closes)
                }
            }
            Err(why) => Self::new(format!("{words} could not be kept: {why}."), &[], closes),
        }
    }

    /// What only this view knows.
    fn of_view(saving: &Saving) -> Option<Self> {
        if let Some(put_away) = &saving.put_away {
            let day = shelf::last_day(&put_away.kept)?;
            return Some(Self::news(
                format!(
                    "Your text is in \"{}\" until {day}. Undo does not bring it back.",
                    shelf::NAME
                ),
                &[Act::CopyPutAway],
                Some(Act::ClosePutAway),
            ));
        }
        if let Some((Unmade::Touched, is_redo)) = saving.unmade {
            let others = if is_redo {
                "redo what came after them"
            } else {
                "undo what came before them"
            };
            let words = format!("Those lines have changed on disk. Press again to {others}.");
            return Some(Self::news(words, &[], None));
        }
        if saving.is_unsaved
            && let Some(why) = &saving.not_stored
        {
            let words = format!("Your unsaved text could not be stored for a restart: {why}.");
            return Some(Self::new(words, &[], None));
        }
        None
    }
}

fn capital(words: &str) -> String {
    let mut letters = words.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    first.chain(letters).collect()
}

impl Code {
    /// The line below the file on screen, if there is something to say.
    pub(in super::super) fn strip(&self, cx: &Context<Self>) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        let strip = Strip::of(self.file.read(cx), cx)?;
        let more = strip.more.as_ref().map(|more| {
            ui::text(div().text_color(c.muted), &t.text.meta).child(selection::text(self, more, cx))
        });
        let words = div()
            .min_w_0()
            .max_w_full()
            .child(selection::text(self, &strip.words, cx))
            .children(more);
        let acts = strip.acts.iter().map(|act| {
            let (name, label) = act.words();
            let button = ui::link(div().id(name))
                .debug_selector(move || name.into())
                .child(label);
            self.clickable(button, *act, strip.is_ready, cx)
        });
        let closes = strip.closes.map(|act| {
            let (name, _) = act.words();
            let button = ui::icon_button(name, "x").debug_selector(move || name.into());
            self.clickable(button, act, strip.is_ready, cx)
        });
        let buttons = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s12))
            .children(acts)
            .children(closes);
        // In a slim pane the buttons stand below the words.
        let line = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_x(px(t.space.s12))
            .gap_y(px(t.space.s4))
            .child(words)
            .child(buttons);
        let notice = ui::notice_with(strip.icon, line, None);
        Some(
            div()
                .debug_selector(|| "code-strip".into())
                .flex_shrink_0()
                .w_full()
                .p(px(t.space.s8))
                .child(notice),
        )
    }

    fn clickable(
        &self,
        button: Stateful<Div>,
        act: Act,
        is_ready: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        if !is_ready {
            return button.cursor_default().opacity(0.45);
        }
        button.on_click(cx.listener(move |code, _, window, cx| code.act(act, window, cx)))
    }

    /// Do what was clicked. The text has the keyboard again after it.
    fn act(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        let file = self.file.read(cx);
        let (focus, view) = (file.focus_handle(cx), file.surface().cloned());
        let target = file.on_screen().cloned();
        window.focus(&focus, cx);
        let Some(target) = target else {
            return;
        };
        match act {
            // These are about the file, also where no text is on screen.
            Act::CloseFailure(number) => holders::close_failure(&target, number, cx),
            Act::CloseLate(number) => holders::close_late(&target, number, cx),
            Act::CloseAside => holders::close_aside(&target, cx),
            Act::BringHere => self
                .file
                .update(cx, |file, cx| file.bring_here(&target, cx)),
            _ => {
                if let Some(view) = view {
                    view.update(cx, |view, cx| view.act(act, cx));
                }
            }
        }
    }
}
