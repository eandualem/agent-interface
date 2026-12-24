//! The menu at the end of the bar: how the open file is shown.

use std::time::Instant;

use gpui::{App, Context, Entity, EntityId, div, prelude::*};

use crate::desktop::{
    components as ui,
    design::tokens,
    views::{
        code::{Code, file::File},
        reader_bar,
    },
};

#[derive(Default)]
pub(in super::super) struct Menu {
    /// The view it was opened over. It is open only while that is on screen: not
    /// over the next file, nor where words stand in place of a text.
    over: Option<EntityId>,
    /// When a press outside closed it last.
    dismissed: Option<((), Instant)>,
}

impl Code {
    /// The button, with the menu under it while that is open. `None` while no
    /// text is on screen, as there is nothing to choose then.
    pub(super) fn menu_control(
        &self,
        room: &reader_bar::Room,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let surface = self.file.read(cx).surface()?;
        let (view, is_wrapped) = (surface.entity_id(), surface.read(cx).is_wrapped());
        let button = reader_bar::more_button("code-more").on_click(cx.listener(
            move |code, _, window, cx| {
                // A press on the button of the menu it just closed only closes it.
                let dismissed = ui::just_dismissed(&mut code.menu.dismissed, ());
                if !code.close_menu(cx) && !dismissed {
                    code.menu.over = Some(view);
                    cx.notify();
                }
                code.focus_file(window, cx);
            },
        ));
        let menu = (self.menu.over == Some(view)).then(|| {
            let t = tokens();
            let tick = is_wrapped.then(|| ui::tick(t.size.menu_icon));
            let wrap = ui::menu_item("code-wrap-lines", tick, "Wrap lines", None)
                .debug_selector(|| "code-wrap-lines".into())
                .on_click(cx.listener(|code, _, window, cx| {
                    cx.stop_propagation();
                    // A second click before the next frame would turn it back.
                    if code.close_menu(cx) {
                        code.file.update(cx, File::toggle_wrapping);
                    }
                    code.focus_file(window, cx);
                }));
            let menu = reader_bar::bar_menu("code-more-menu", t.size.more_menu, room)
                .on_mouse_down_out(cx.listener(|code, _, _, cx| {
                    code.close_menu(cx);
                    code.menu.dismissed = Some(((), Instant::now()));
                }))
                .child(wrap);
            gpui::deferred(menu).with_priority(1)
        });
        let control = div().relative().flex_shrink_0();
        Some(control.child(button).children(menu))
    }

    /// Whether the menu is open.
    pub(in super::super) fn has_menu(&self, cx: &App) -> bool {
        let view = self.file.read(cx).surface().map(Entity::entity_id);
        self.menu.over.is_some() && self.menu.over == view
    }

    /// Close the menu. Whether it was open.
    pub(in super::super) fn close_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let was_open = self.has_menu(cx);
        self.menu.over = None;
        if was_open {
            cx.notify();
        }
        was_open
    }
}
