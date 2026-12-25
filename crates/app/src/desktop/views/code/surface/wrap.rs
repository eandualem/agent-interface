//! Breaking the lines of a file to fit the view.
//!
//! `agent-interface-code-text` breaks them by widths in columns, and here is
//! where those come from. How many columns there are is said by the pane, in
//! each frame before anything is looked for in it. How wide the characters are
//! that another font draws is measured once, in the background.

use std::sync::Arc;

use agent_interface_code_text::{
    text::Text,
    wraps::{Room, Widths},
};
use gpui::{Context, TextSystem, WindowTextSystem, rgba};

use super::{
    Surface,
    lines::{Lines, advance, code_font, run, width},
};
use crate::desktop::design::{Design, tokens};

/// What the lines of one view are broken by.
pub(super) struct Wrap {
    /// How wide characters are that are neither ASCII nor as wide as Chinese
    /// ones. There is one table for each view: with another one, also with an
    /// equal one, all lines are broken and counted again.
    widths: Widths,
    /// Whose font they were measured in.
    design: &'static Design,
    /// The base text there is was looked through for them.
    has_base: bool,
}

/// The widths of some characters, in columns.
pub(super) struct Measured {
    widths: Vec<(Box<str>, f64)>,
    design: &'static Design,
}

/// Texts whose characters are to be measured in the background.
pub(super) struct Measuring {
    known: Widths,
    texts: Vec<Text>,
    system: Arc<TextSystem>,
    design: &'static Design,
}

impl Measuring {
    /// Shape each character that has no width yet, as the lines are shaped.
    pub(super) fn measure(self) -> Measured {
        let design = self.design;
        let missing = self.texts.iter().map(|text| self.known.missing(text));
        let missing = missing.reduce(|mut all, more| {
            all.extend(more);
            all
        });
        let missing = missing.unwrap_or_default();
        if missing.is_empty() {
            let widths = Vec::new();
            return Measured { widths, design };
        }
        let (font, style) = (code_font(&self.system, design), &design.text.code);
        let column = width(advance(&self.system, &font, style));
        let system = WindowTextSystem::new(self.system);
        let widths = missing.into_iter().map(|character| {
            // The colour says nothing of the width.
            let run = run(character.len(), &font, rgba(0));
            let words = character.to_string().into();
            let shaped = system.shape_line(words, style.size(), &[run], None);
            (character, width(shaped.width) / column)
        });
        let widths = widths.collect();
        Measured { widths, design }
    }
}

impl Wrap {
    fn new() -> Self {
        Self {
            widths: Widths::default(),
            design: tokens(),
            has_base: false,
        }
    }

    /// The base text is another one, and is to be looked through as well.
    pub(super) fn rebased(&mut self) {
        self.has_base = false;
    }

    /// Go on with the widths of another view of the same file, unless this one
    /// has its own by now.
    pub(super) fn go_on_from(&mut self, before: &Self) {
        if !self.has_base {
            (self.widths, self.design) = (before.widths.clone(), before.design);
        }
    }

    /// Whether the widths are those of the font in use.
    #[cfg(test)]
    pub(super) fn is_measured(&self) -> bool {
        self.has_base && std::ptr::eq(self.design, tokens())
    }

    /// Take widths that were measured. Returns `false` if the font is another
    /// one by now.
    pub(super) fn take(&mut self, measured: Measured) -> bool {
        if !std::ptr::eq(self.design, measured.design) {
            return false;
        }
        if !measured.widths.is_empty() {
            self.widths = self.widths.with(measured.widths);
        }
        self.has_base = true;
        true
    }
}

impl Surface {
    /// Break the lines of this file to fit the view. For a new view only: its
    /// first frame then waits for the widths, also if all else is known.
    pub(in super::super) fn wrapped(mut self, cx: &mut Context<Self>) -> Self {
        self.wrap = Some(Wrap::new());
        self.hold_first_frame(cx);
        self
    }

    /// Whether the lines are broken to fit the view.
    pub(in super::super) fn is_wrapped(&self) -> bool {
        self.wrap.is_some()
    }

    /// Break the lines from now on, or let them go on past the edge. This stays
    /// the same view: it keeps its text and the steps of Undo, and the line at
    /// its top.
    pub(in super::super) fn set_wrapped(&mut self, wraps: bool, cx: &mut Context<Self>) {
        if wraps == self.is_wrapped() {
            return;
        }
        self.wrap = wraps.then(Wrap::new);
        self.jobs.measure_again();
        if wraps {
            // The next frame says how much room there is.
            self.across = 0.0;
        }
        self.change(cx, |open, _| {
            if !wraps {
                open.set_room(None);
            }
        });
    }

    /// What is to be measured for the text there is now. `None` in a file whose
    /// lines are not broken.
    pub(super) fn measuring(&self, cx: &Context<Self>) -> Option<Measuring> {
        let wrap = self.wrap.as_ref()?;
        let base = (!wrap.has_base).then(|| self.open.base().clone());
        Some(Measuring {
            known: wrap.widths.clone(),
            texts: base.into_iter().chain([self.open.text().clone()]).collect(),
            system: cx.text_system().clone(),
            design: wrap.design,
        })
    }

    /// Break the lines for a pane that has some pixels for them. This comes
    /// first in a frame, as all that is looked for in it goes by the screen
    /// lines. Returns `false` for a file whose lines are not broken.
    pub(super) fn fit(&mut self, pixels: f64, lines: &Lines, cx: &mut Context<Self>) -> bool {
        let Some(wrap) = &mut self.wrap else {
            return false;
        };
        if !std::ptr::eq(wrap.design, tokens()) {
            *wrap = Wrap::new();
            self.jobs.measure_again();
        }
        let column = width(lines.advance);
        self.open.set_room(Some(Room {
            columns: ((pixels / column) as usize).max(1),
            wide: width(lines.wide) / column,
            widths: wrap.widths.clone(),
        }));
        // For another room the screen lines are to be counted.
        self.work(cx);
        true
    }
}
