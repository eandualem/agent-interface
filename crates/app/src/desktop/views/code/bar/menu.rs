//! The menus of the bar, each under its button. One at a time is open.

use std::time::Instant;

use gpui::{
    App, Context, Div, Entity, EntityId, ScrollHandle, Stateful, div, point, prelude::*, px,
};

use crate::desktop::{
    components::{self as ui, Scrolls},
    design::tokens,
    views::{
        code::{Code, files::scroll_offset_for_row},
        reader_bar,
    },
};

/// One of the menus.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Which {
    /// How the file is shown, for the view it was opened over: not over the next
    /// file, nor where words stand in place of a text.
    More(EntityId),
    /// The worktrees of the repository.
    Worktree,
    /// The changed files of the open one.
    File,
}

#[derive(Default)]
pub(in super::super) struct Menu {
    open: Option<Which>,
    /// The one that a press outside closed last, and when.
    dismissed: Option<(Which, Instant)>,
    /// How far the open one is scrolled. A new one for each, without a height until
    /// that is drawn.
    scroll: ScrollHandle,
}

impl Menu {
    /// How far the open menu is scrolled. As long as it was not drawn, the row `at`
    /// of its many is brought into sight.
    pub(super) fn beginning_at(
        &self,
        at: Option<usize>,
        of: usize,
        room: &reader_bar::Room,
    ) -> &ScrollHandle {
        if self.scroll.bounds().size.height <= px(0.0)
            && let Some(at) = at
        {
            let t = tokens();
            // Its border and padding are no room for rows.
            let edges = 2.0 * (t.size.hairline + t.size.menu_padding);
            let height = (room.menu_height() - edges).max(0.0);
            let down = scroll_offset_for_row(at, of, height);
            self.scroll.set_offset(point(px(0.0), px(-down)));
        }
        &self.scroll
    }

    /// Forget the menu of a name that is no button in the bar any more.
    pub(in super::super) fn leave_names(&mut self) {
        self.open = self.open.filter(|open| matches!(open, Which::More(_)));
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
                (code.menu.open, code.menu.scroll) = (Some(which), ScrollHandle::new());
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
            Some(Which::File) => self.has_file_button(),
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
