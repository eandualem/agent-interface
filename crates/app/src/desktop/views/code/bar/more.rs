//! The menu at the end of the bar: how the open file is shown.

use gpui::{Context, prelude::*};

use super::menu::Which;
use crate::desktop::{
    components as ui,
    design::tokens,
    views::{
        code::{Code, file::File},
        reader_bar,
    },
};

impl Code {
    /// The button, with the menu under it while that is open. `None` while no
    /// text is on screen, as there is nothing to choose then.
    pub(super) fn more_control(
        &self,
        room: &reader_bar::Room,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let surface = self.file.read(cx).surface()?;
        let (view, is_wrapped) = (surface.entity_id(), surface.read(cx).is_wrapped());
        let button = reader_bar::more_button("code-more");
        let menu = |cx: &mut Context<Self>| {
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
            reader_bar::bar_menu("code-more-menu", t.size.more_menu, room).child(wrap)
        };
        let control = self.with_menu(Which::More(view), button, menu, cx);
        Some(control.flex_shrink_0())
    }
}
