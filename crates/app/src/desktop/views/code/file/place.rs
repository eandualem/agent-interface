//! What a question about the file on screen points at, and the way back to that.

use std::path::Path;

use agent_interface_roster::conversations::code::{Place, Side};
use gpui::{App, Context};

use super::File;
use crate::desktop::views::code::reading::Base;

/// A file, and the lines that are selected in it.
pub(in super::super) struct Chosen {
    pub(in super::super) place: Place,
    /// The lines selected in a text that is not saved. `place` leaves them out, as on
    /// the disk they can be others.
    pub(in super::super) unsaved: Option<(usize, usize)>,
    /// Whether the file has changes that are not saved.
    pub(in super::super) is_unsaved: bool,
}

impl Chosen {
    /// The file as a whole. `head` is the commit that its worktree is at.
    pub(in super::super) fn file(path: &str, head: Option<&str>) -> Self {
        Self {
            place: Place {
                path: path.to_owned(),
                first_line: None,
                last_line: None,
                side: Side::Current,
                commit: head.map(str::to_owned),
            },
            unsaved: None,
            is_unsaved: false,
        }
    }

    pub(in super::super) fn has_lines(&self) -> bool {
        self.place.first_line.is_some() || self.unsaved.is_some()
    }
}

impl File {
    /// What is chosen in the file on screen, if that is one of this worktree. Lines taken
    /// out are named in the commit that has them, under the name the file had there, so
    /// that nothing typed since moves them.
    pub(in super::super) fn chosen(
        &self,
        worktree: &Path,
        head: Option<&str>,
        cx: &App,
    ) -> Option<Chosen> {
        let target = self.on_screen()?;
        if target.worktree != worktree {
            return None;
        }
        let mut chosen = Chosen::file(&target.path, head);
        let Some(view) = &self.shown else {
            return Some(chosen);
        };
        let surface = view.surface.read(cx);
        chosen.is_unsaved = surface.saving.is_unsaved();
        let Some(lines) = surface.selected_lines() else {
            return Some(chosen);
        };
        let place = &mut chosen.place;
        if lines.are_old {
            // Without a commit to count them in, the numbers would say nothing.
            let Some((Base::At { commit, path }, _)) = &view.base else {
                return Some(chosen);
            };
            (place.side, place.path) = (Side::Base, path.clone());
            place.commit = Some(commit.clone());
        } else if chosen.is_unsaved {
            chosen.unsaved = Some((lines.first, lines.last));
            return Some(chosen);
        }
        (place.first_line, place.last_line) = (Some(lines.first), Some(lines.last));
        Some(chosen)
    }

    /// Go to the lines that a message points at. A text whose changes nobody knows yet
    /// is shown from there, and once they are known the fold that hides them opens.
    pub(in super::super) fn point_at(&mut self, place: &Place, cx: &mut Context<Self>) {
        let Some(first) = place.first_line.filter(|_| self.target.is_some()) else {
            return;
        };
        // Nobody can say yet where an old line was, or no more.
        let line = match place.side {
            Side::Current => first.saturating_sub(1),
            Side::Base => 0,
        };
        if let Some(view) = self.shown.as_ref().filter(|view| self.is_open(view)) {
            view.surface.update(cx, |surface, _| surface.touch());
        }
        self.go_to_line(line, cx);
        self.pointed = Some(place.clone());
        self.go_to_pointed(cx);
    }

    /// Go where that is, if it is known by now.
    pub(super) fn go_to_pointed(&mut self, cx: &mut Context<Self>) {
        let shown = self.shown.as_ref().filter(|view| self.is_open(view));
        let Some(view) = shown.filter(|view| self.can_step_from(view)) else {
            return;
        };
        let Some(place) = self.pointed.take() else {
            return;
        };
        // An old line has its number only in the text that it was counted in.
        let is_old = place.side == Side::Base;
        let is_counted = match &view.base {
            Some((Base::At { commit, path }, _)) => {
                place.commit.as_ref() == Some(commit) && place.path == *path
            }
            _ => false,
        };
        if let Some(first) = place.first_line.filter(|_| is_counted || !is_old) {
            let line = first.saturating_sub(1);
            view.surface
                .update(cx, |surface, cx| surface.point_at(line, is_old, cx));
        }
    }

    /// Save what is unsaved in the text on screen.
    pub(in super::super) fn save(&mut self, cx: &mut Context<Self>) {
        if let Some(surface) = self.surface() {
            surface.update(cx, |surface, cx| surface.save(cx));
        }
    }
}
