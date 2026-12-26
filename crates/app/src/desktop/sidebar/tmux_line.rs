//! What Core says of the tmux on this computer, over the agents in the
//! navigation panel, while the server that runs there and its program do not fit
//! together.

use std::rc::Rc;

use gpui::{AnyElement, Context, Div, SharedString, div, prelude::*, px};

use super::super::{
    Browser, components as ui,
    design::{colors, tokens},
};

impl Browser {
    pub(super) fn tmux_line(&self, said: SharedString, cx: &Context<Self>) -> (AnyElement, f32) {
        let t = tokens();
        let line = ui::text(
            div()
                // In line with the agents' rows.
                .px(px(t.space.s8 + t.space.s10))
                .pb(px(t.space.s4))
                .text_color(colors().muted),
            &t.text.body,
        )
        .debug_selector(|| "tmux-mismatch".into())
        .child(said);
        self.measured_notice(line, cx)
    }

    /// The panel shows either the tmux notice or the connection failure.
    /// It shares out its height before it knows how many lines the notice
    /// takes, so draw it again once that changes.
    pub(super) fn measured_notice(&self, line: Div, cx: &Context<Self>) -> (AnyElement, f32) {
        let tall = self.agents_notice_height.get();
        let height = Rc::clone(&self.agents_notice_height);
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
        let line = line.relative().flex_shrink_0().child(measure);
        (line.into_any_element(), tall)
    }
}
