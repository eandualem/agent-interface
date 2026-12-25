//! The colours of a block of code, painted onto letters that were laid out as
//! plain code is. GPUI lays out every change of colour as a run of its own, and
//! on a Mac each run is dear: a new block of 16 KB took some 20 ms longer than
//! without colours. A colour moves no letter, so the layout need not know it.

use std::{iter, ops::Range};

use agent_interface_code_text::colour::Class;
use gpui::{
    App, Bounds, Context, DecorationRun, Div, Element, ElementId, GlobalElementId,
    InspectorElementId, LayoutId, LineLayout, Pixels, ShapedRun, Stateful, StyledText, Window,
    WrappedLineLayout, point, prelude::*, px,
};

use super::{
    super::{
        reading,
        selection::{self, Selectable},
    },
    code::Code,
};
use crate::desktop::design::{Colors, colors};

#[cfg(test)]
mod tests;

/// As in [`Code::spans`]: in order, none over another.
type Spans = [(Range<usize>, Class)];

/// A run of a line and a letter in it.
type Place = (usize, usize);

/// A block of code to select, in its colours if it has any.
pub(super) fn code<V: Selectable>(view: &V, code: &Code, cx: &Context<V>) -> Stateful<Div> {
    if code.spans.is_empty() {
        return selection::text(view, &code.text, cx);
    }
    let (spans, colors) = (code.spans.clone(), colors());
    selection::dressed(view, &code.text, cx, |text| Painted {
        text,
        spans,
        colors,
    })
}

struct Painted {
    text: StyledText,
    spans: Vec<(Range<usize>, Class)>,
    /// Those where it was built: a view over the panes has its own.
    colors: &'static Colors,
}

impl IntoElement for Painted {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Painted {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.text.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.text.prepaint(id, inspector, bounds, state, window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.text.layout();
        let _ = layout.paint_background(window, cx);
        let (height, align) = (layout.line_height(), window.text_style().text_align);
        let sight = window.content_mask().bounds;
        let (mut top, mut start) = (bounds.top(), 0);
        for line in layout.line_layouts() {
            // Row by row, as GPUI adds them up, or one could lie a pixel off.
            let mut origin = point(bounds.left(), top);
            for ends in rows(&line) {
                // A letter can reach out of its row, but not over the next one.
                if origin.y < sight.bottom() && origin.y + height * 2. > sight.top() {
                    let (row, colours) = row(&line.unwrapped_layout, ends, start, &self.spans);
                    let run = |(len, class)| DecorationRun {
                        len,
                        color: reading::colour_in(self.colors, class).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let runs: Vec<_> = colours.into_iter().map(run).collect();
                    let width = Some(bounds.size.width);
                    let _ = row.paint(origin, height, align, width, &runs, window, cx);
                }
                origin.y += height;
            }
            top += line.size(height).height;
            start += line.len() + 1;
        }
    }
}

/// Where each row of a line starts, and where the next one does.
fn rows(line: &WrappedLineLayout) -> impl Iterator<Item = (Place, Place)> {
    let cuts = line.wrap_boundaries.iter();
    let cuts = cuts.map(|cut| (cut.run_ix, cut.glyph_ix));
    let end = (line.unwrapped_layout.runs.len(), 0);
    let starts = iter::once((0, 0)).chain(cuts.clone());
    starts.zip(cuts.chain([end]))
}

/// One row of a line that starts at the byte `start`, as a line of its own, and
/// how many of its letters in turn have which colour. The letters are numbered
/// as they stand, for GPUI goes over the colours only forward, while the bytes
/// of text from right to left go backward.
fn row(
    line: &LineLayout,
    (from, to): (Place, Place),
    start: usize,
    spans: &Spans,
) -> (LineLayout, Vec<(u32, Option<Class>)>) {
    let x = |(run, letter): Place| {
        let run = line.runs.get(run);
        run.map_or(line.width, |run| run.glyphs[letter].position.x)
    };
    let left = if from == (0, 0) { px(0.) } else { x(from) };
    let (mut letters, mut next) = (0, 0);
    let (mut runs, mut colours) = (Vec::new(), Vec::<(u32, Option<Class>)>::new());
    for (ix, run) in line.runs.iter().enumerate().take(to.0 + 1).skip(from.0) {
        let (font_id, all) = (run.font_id, run.glyphs.len());
        let first = if ix == from.0 { from.1 } else { 0 };
        let end = if ix == to.0 { to.1 } else { all };
        let mut glyphs = run.glyphs[first..end].to_vec();
        for glyph in &mut glyphs {
            let class = class(spans, &mut next, start + glyph.index);
            match colours.last_mut() {
                Some((count, last)) if *last == class => *count += 1,
                _ => colours.push((1, class)),
            }
            glyph.position.x -= left;
            glyph.index = letters;
            letters += 1;
        }
        runs.push(ShapedRun { font_id, glyphs });
    }
    let row = LineLayout {
        font_size: line.font_size,
        width: x(to) - left,
        ascent: line.ascent,
        descent: line.descent,
        runs,
        len: letters,
    };
    (row, colours)
}

/// The colour at a byte. `next` is the first span that ends after the byte asked
/// for before, which mostly is the one for this byte too.
fn class(spans: &Spans, next: &mut usize, byte: usize) -> Option<Class> {
    let ends_after = |at: usize| spans.get(at).is_none_or(|(range, _)| byte < range.end);
    if !ends_after(*next) || (*next > 0 && ends_after(*next - 1)) {
        *next = spans.partition_point(|(range, _)| range.end <= byte);
    }
    let (range, class) = spans.get(*next)?;
    (range.start <= byte).then_some(*class)
}
