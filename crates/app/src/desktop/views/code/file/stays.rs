//! The view of a file that somebody types in, and what is unsaved of the file.
//!
//! No other view takes the place of such a one, as its steps would go with it: it
//! is told what was read. Only something unsaved comes in its place, from another
//! pane, from a view that is gone or from an earlier run.

use std::time::Instant;

use agent_interface_code_text::{
    rows::Mode,
    text::Text,
    unsaved::{OnDisk, Unsaved},
};
use gpui::{App, Context, Entity, EntityId, Window};

use super::{Begin, File, Target, View};
use crate::desktop::views::code::{
    reading::{Base, EMPTY, Stored},
    saving::{holders, left},
    surface::{GoTo, Surface},
};

impl File {
    /// Whether the view of the open file stays as long as that has a text.
    pub(in super::super) fn stays(&self, cx: &App) -> bool {
        self.current()
            .is_some_and(|view| view.surface.read(cx).stays())
    }

    /// Whether it stays also where the disk has no text.
    pub(super) fn keeps_text(&self, cx: &App) -> bool {
        let surface = self.current().map(|view| view.surface.read(cx));
        surface.is_some_and(|surface| surface.stays() && !surface.saving.lacks_text())
    }

    /// Bring the caret to the open file where words say that it is empty. They are
    /// there again once the caret goes and nothing was typed. Returns `false` where
    /// other words stand, or a text, or where they are of the file before.
    pub(in super::super) fn type_in_empty(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let is_blank = |view: &View| view.is_blank && self.is_open(view);
        if !self.shown.as_ref().is_some_and(is_blank) {
            let says_so = self.words.as_deref() == Some(EMPTY) && self.current().is_none();
            let empty = self.text.as_ref().map(OnDisk::text);
            let empty = empty.filter(|text| says_so && text.end() == 0).cloned();
            let (Some(target), Some(empty)) = (self.target.clone(), empty) else {
                return false;
            };
            self.bring(target, empty, None, Mode::Whole, None, cx);
            // This view was not asked for what the file holds, and has no base.
            self.read_again(cx);
        }
        let surface = self.current().map(|view| view.surface.clone());
        if let Some(surface) = &surface {
            surface.update(cx, |surface, cx| surface.bring_caret(window, cx));
        }
        surface.is_some()
    }

    /// All views of this pane, drawn already or not.
    pub(in super::super) fn views(&self) -> impl Iterator<Item = EntityId> {
        let views = [&self.shown, &self.coming].into_iter().flatten();
        views.map(|view| view.surface.entity_id())
    }

    // ----------------------------------------------------------- What was read

    /// Tell a view that stays what was read. Where nothing is unsaved the text goes
    /// into it, and another base takes the place of the one there is.
    pub(super) fn go_on(&mut self, read: OnDisk, base: Option<Text>, cx: &mut Context<Self>) {
        let base = base.filter(|base| self.is_base(base, cx));
        let base = base.map(|base| {
            let (mode, go_to) = self.first_look(&base, cx);
            (base, mode, go_to)
        });
        if let Some(view) = self.coming.as_mut().or(self.shown.as_mut()) {
            view.text = read.text().clone();
            if let Some((base, mode, go_to)) = base {
                view.surface.update(cx, |surface, cx| {
                    surface.rebase(base.clone(), mode, go_to, cx);
                });
                view.base = Some((self.base.clone(), base));
            }
        }
        self.hand_on(Ok(read), cx);
    }

    /// Whether the changes in the view that stays are to be counted from this one
    /// now. Where Git says that nothing has changed, that is the text of the disk.
    /// But if it is the one that was saved here, Git can have been asked before.
    fn is_base(&self, base: &Text, cx: &App) -> bool {
        let Some(view) = self.current() else {
            return false;
        };
        let [_, shown] = view.surface.read(cx).texts();
        self.base != Base::Same
            || view.base.is_none()
            || base.version() != shown.version()
            || holders::knows_last_save(&view.target, self.git_asked, cx)
    }

    /// How a file is to be shown whose view was made before anybody knew its base,
    /// and where to begin in it. Nothing where somebody types by now, or where the
    /// view had a base before.
    fn first_look(&self, base: &Text, cx: &App) -> (Option<Mode>, Option<GoTo>) {
        let view = self.current().filter(|view| view.base.is_none());
        let surface = view.map(|view| view.surface.read(cx));
        let Some(surface) = surface.filter(|surface| !surface.has_caret()) else {
            return (None, None);
        };
        let [typed, _] = surface.texts();
        let change = match self.begin {
            Begin::Change(change) if !surface.is_used() => Some(change),
            _ => None,
        };
        (Some(self.mode_of(&typed, Some(base))), change)
    }

    /// Read the file again if nothing is unsaved any more in a view that stayed
    /// without a text on the disk. What the disk has instead is said then.
    pub(super) fn look_for_text(&mut self, surface: &Entity<Surface>, cx: &mut Context<Self>) {
        let is_current = self.current().is_some_and(|view| view.surface == *surface);
        if is_current && self.job.is_none() && surface.read(cx).saving.lacks_text() {
            self.read_again(cx);
        }
    }

    pub(super) fn read_again(&mut self, cx: &mut Context<Self>) {
        self.turn.changed(Instant::now());
        self.read_if_due(cx);
    }

    // -------------------------------------------------------- What is unsaved

    /// What was typed in a view is given up. The file opens as if for the first
    /// time, and shows what the disk has.
    pub(super) fn open_anew(&mut self, from: &Entity<Surface>, cx: &mut Context<Self>) {
        let is_from = |view: &mut View| view.surface == *from;
        let view = self.shown.take_if(is_from);
        let Some(view) = view.or_else(|| self.coming.take_if(is_from)) else {
            return;
        };
        cx.notify();
        if let Some(target) = self.target.clone().filter(|open| *open == view.target) {
            let (base, next) = (self.base.clone(), self.next.clone());
            self.open(target, base, self.mode, self.begin, cx);
            self.next = next;
        }
    }

    /// Show what is unsaved in the open file, and go on from there. What was read
    /// for the view before is of no use to this one.
    pub(super) fn go_on_with(&mut self, target: Target, unsaved: Unsaved, cx: &mut Context<Self>) {
        let base = self.current().and_then(|view| view.base.clone());
        let base = base.filter(|(from, _)| *from == self.base);
        let text = unsaved.text().clone();
        let mode = self.mode_of(&text, base.as_ref().map(|(_, base)| base));
        self.stop();
        self.start_anew();
        self.asks_store = false;
        self.bring(target, text, base, mode, Some(unsaved), cx);
        self.read(cx);
    }

    /// Stand where somebody has typed last in the open file, once it is there.
    pub(in super::super) fn go_to_cursor(&mut self, cx: &mut Context<Self>) {
        self.begin = Begin::Line(0);
        let shown = self.shown.as_ref().filter(|view| self.is_open(view));
        if let Some(view) = shown.filter(|view| view.surface.read(cx).stays()) {
            view.surface
                .update(cx, |surface, cx| surface.go_to_cursor(cx));
        }
    }

    /// Something was left in this file. It is taken if the file is open here and
    /// nobody has typed in it. A caret alone does not count: its next letter would
    /// be refused, and often there is no other pane to type in.
    pub(in super::super) fn offered(&mut self, target: &Target, cx: &mut Context<Self>) {
        let is_typed = |view: &View| view.surface.read(cx).saving.is_typed();
        if self.target.as_ref() == Some(target)
            && !self.current().is_some_and(is_typed)
            && let Some(unsaved) = left::take_left(target, cx)
        {
            self.go_on_with(target.clone(), unsaved, cx);
        }
    }

    /// Take over what another pane has unsaved in this file, if it is still open
    /// here.
    pub(in super::super) fn bring_here(&mut self, target: &Target, cx: &mut Context<Self>) {
        if self.target.as_ref() == Some(target)
            && holders::is_held_elsewhere(target, self.views(), cx)
            && let Some(unsaved) = left::take(target, cx)
        {
            self.go_on_with(target.clone(), unsaved, cx);
        }
    }

    /// Take what the store has of this file, and say whether the read goes on.
    pub(super) fn take_stored(&mut self, stored: Stored, cx: &mut Context<Self>) -> bool {
        let (Some(target), Some(job)) = (self.target.clone(), &self.job) else {
            return false;
        };
        let is_late = job.changes != holders::changes(&target, cx);
        match stored {
            // Somebody has typed in the file since this read began, and can have saved
            // that. Or they have the draft that could not be read here.
            Ok(Some(_)) | Err(_) if is_late => {
                self.job = None;
                self.turn.end(Instant::now());
                self.read_again(cx);
                false
            }
            Ok(Some(draft)) => {
                left::taken(&target, cx);
                self.go_on_with(target, draft.into(), cx);
                false
            }
            stored => {
                self.asks_store = false;
                left::answered(&target, stored.err(), cx);
                true
            }
        }
    }
}
