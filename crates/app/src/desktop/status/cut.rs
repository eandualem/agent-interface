//! A message in the status row: on one line, cut where the row has no room for
//! it, and then whole as its tip.

use std::{cell::Cell, rc::Rc};

use gpui::{Div, SharedString, Stateful, Window, div, prelude::*};

use super::{Browser, Measure, tokens, ui};

impl Browser {
    /// `text` as a message of the row. `cut` keeps whether it was cut as last
    /// drawn: that is known only then, so the row is drawn again once it changes.
    pub(super) fn row_message(
        &mut self,
        text: String,
        cut: &Rc<Cell<bool>>,
        window: &mut Window,
    ) -> Stateful<Div> {
        let mut cache = std::mem::take(&mut self.status_measure);
        let mut measure = Measure::new(window, &mut cache);
        // All its lines side by side: only the first of several is seen.
        let whole: f32 = text.lines().map(|line| measure.text(line, false)).sum();
        self.status_measure = cache;
        let text = SharedString::from(text);
        let tip = cut.get().then(|| text.clone());
        let cut = Rc::clone(cut);
        let note = gpui::canvas(
            move |drawn, window, _| {
                let now = whole > f32::from(drawn.size.width) + 0.5;
                if cut.replace(now) != now {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, (), _, _| {},
        )
        .absolute()
        .size_full();
        div()
            // By its words: the tip of one message goes with it.
            .id(text.clone())
            .debug_selector(|| "row-message".into())
            .relative()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .when_some(tip, |el, tip| {
                el.tooltip(move |_, cx| {
                    cx.new(|_| ui::Tip::new(tip.clone()).max_width(tokens().size.list_tip))
                        .into()
                })
            })
            .child(text)
            .child(note)
    }
}
