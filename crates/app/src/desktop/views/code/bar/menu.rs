//! The menus of the bar, each under its button. One at a time is open.

use std::time::Instant;

use gpui::{App, Context, Div, Entity, EntityId, Stateful, div, prelude::*};

use crate::desktop::{
    components::{self as ui, Scrolls},
    views::code::Code,
};

/// One of the menus.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Which {
    /// How the file is shown, for the view it was opened over: not over the next
    /// file, nor where words stand in place of a text.
    More(EntityId),
    /// The worktrees of the repository.
    Worktree,
}

#[derive(Default)]
pub(in super::super) struct Menu {
    open: Option<Which>,
    /// The one that a press outside closed last, and when.
    dismissed: Option<(Which, Instant)>,
}

impl Menu {
    /// The names in the bar go, and their menus with them.
    pub(in super::super) fn leave_names(&mut self) {
        self.open = self.open.filter(|open| *open != Which::Worktree);
    }
}

impl Code {
    /// A button with its menu under it while that is open.
    pub(super) fn with_menu(
        &self,
        which: Which,
        button: Stateful<Div>,
        menu: impl FnOnce(&mut Context<Self>) -> Scrolls,
        cx: &mut Context<Self>,
    ) -> Div {
        let button = button.on_click(cx.listener(move |code, _, window, cx| {
            // A press on the button of the menu it just closed only closes it.
            let dismissed = ui::just_dismissed(&mut code.menu.dismissed, which);
            let was_open = code.menu.open == Some(which);
            code.close_menu(cx);
            if !was_open && !dismissed {
                code.menu.open = Some(which);
                cx.notify();
            }
            code.focus_file(window, cx);
        }));
        let menu = (self.menu.open == Some(which)).then(|| {
            let menu = menu(cx).on_mouse_down_out(cx.listener(move |code, _, _, cx| {
                code.close_menu(cx);
                code.menu.dismissed = Some((which, Instant::now()));
            }));
            gpui::deferred(menu).with_priority(1)
        });
        div().relative().flex().child(button).children(menu)
    }

    /// Whether a menu is open.
    pub(in super::super) fn has_menu(&self, cx: &App) -> bool {
        match self.menu.open {
            Some(Which::More(view)) => {
                let surface = self.file.read(cx).surface();
                surface.map(Entity::entity_id) == Some(view)
            }
            Some(Which::Worktree) => self.has_worktree_button(),
            None => false,
        }
    }

    /// Close the menu. Whether one was open.
    pub(in super::super) fn close_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let was_open = self.has_menu(cx);
        self.menu.open = None;
        if was_open {
            cx.notify();
        }
        was_open
    }
}
