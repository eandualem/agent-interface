//! What Core says of the tmux on this computer, over the agents in the
//! navigation panel, while the server that runs there and its program do not fit
//! together.

use std::rc::Rc;

use gpui::{AnyElement, Context, SharedString, div, prelude::*, px};

use super::super::{
    Browser, components as ui,
    design::{colors, tokens},
};

impl Browser {
    /// Core's sentence, whole, on as many lines as it takes, and how tall it was
    /// as last drawn. The panel shares out its height before it knows on how many
    /// lines that is, so it is drawn again once that changes.
    pub(super) fn tmux_line(&self, said: SharedString, cx: &Context<Self>) -> (AnyElement, f32) {
        let t = tokens();
        let tall = self.tmux_line_height.get();
        let height = Rc::clone(&self.tmux_line_height);
        let browser = cx.entity().downgrade();
        let measure = gpui::canvas(
            |_, _, _| (),
            move |drawn, (), window, _| {
                let now = f32::from(drawn.size.height);
                if (now - height.replace(now)).abs() > 0.5 {
                    window.on_next_frame(move |_, cx| {
                        let _ = browser.update(cx, |_, cx| cx.notify());
                    });
                }
            },
        )
        .absolute()
        .size_full();
        let line = ui::text(
            div()
                .relative()
                .flex_shrink_0()
                // In line with the agents' rows.
                .px(px(t.space.s8 + t.space.s10))
                .pb(px(t.space.s4))
                .text_color(colors().muted),
            &t.text.body,
        )
        .debug_selector(|| "tmux-mismatch".into())
        .child(said)
        .child(measure);
        (line.into_any_element(), tall)
    }
}
