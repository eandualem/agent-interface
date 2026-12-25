use std::{cell::RefCell, iter::repeat_n, rc::Rc};

use gpui::{GlyphId, Modifiers, MouseButton, ShapedGlyph, TestAppContext, div, size};

use super::{
    super::{super::selection::Selection, Block, authored, render},
    *,
};

struct Page {
    blocks: Rc<Vec<Block>>,
    selection: RefCell<Selection>,
}

impl Selectable for Page {
    fn selection(&self) -> &RefCell<Selection> {
        &self.selection
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = &*self;
        let blocks = selection::blocks(page, cx, |cx| render(&page.blocks, page, cx));
        div().w(px(300.)).child(blocks).child(selection::events(cx))
    }
}

/// What a drag from the first row of a long line into the line below selects and
/// copies, and all fills that are painted then.
fn drag(fence: &str, cx: &mut TestAppContext) -> [String; 3] {
    let long = "let quay = harbour.quays().first().unwrap(); // é where all the boats wait";
    let text = format!("```{fence}\n{long}\nlet boat = quay.boat(\"🙂\");\n```");
    let (page, cx) = cx.add_window_view(|_, _| Page {
        blocks: authored(&text),
        selection: RefCell::default(),
    });
    let coloured = page.read_with(cx, |page, _| match &page.blocks[..] {
        [Block::Code(code)] => !code.spans.is_empty(),
        _ => unreachable!(),
    });
    assert_eq!(coloured, !fence.is_empty());
    let code = page.read_with(cx, |page, _| page.selection.borrow().painted_at(0));
    let code = code.unwrap();
    let from = code.origin + point(px(40.), px(5.));
    let to = code.bottom_left() + point(px(60.), px(-5.));
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    page.update(cx, |page, cx| page.selection.borrow().copy(cx));
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    let selected = page.read_with(cx, |page, _| page.selection.borrow().selected());
    let fills = cx.update(|window, _| {
        let quads = window.painted_quads().into_iter();
        let fills = quads.map(|quad| format!("{:?} {:?}\n", quad.bounds, quad.background));
        fills.collect()
    });
    [selected, copied.unwrap(), fills]
}

#[gpui::test]
fn coloured_code_is_selected_and_copied_as_plain_code_is(cx: &mut TestAppContext) {
    let [selected, copied, fills] = drag("rust", cx);
    assert!(selected.contains("wait\nlet"), "{selected}");
    assert_eq!(copied, selected);
    assert_eq!(drag("", cx), [selected, copied, fills]);
}

/// The colour of each letter of a row in turn.
fn each(colours: &[(u32, Option<Class>)]) -> Vec<Option<Class>> {
    let counts = colours.iter();
    counts
        .flat_map(|(count, class)| repeat_n(*class, *count as usize))
        .collect()
}

#[gpui::test]
fn the_rows_of_a_wrapped_line_keep_their_places_and_colours(cx: &mut TestAppContext) {
    let line = "if é // a comment that goes on for more than one row 🙂, then \"a string\"";
    // As if ten bytes of other lines came before it.
    let string = line.find('"').unwrap();
    let spans = [
        (10..12, Class::Keyword),
        (16..10 + string - 7, Class::Comment),
        (10 + string..10 + line.len(), Class::String),
    ];
    let text = StyledText::new(line);
    let layout = text.layout().clone();
    let cx = cx.add_empty_window();
    cx.draw(point(px(0.), px(0.)), size(px(200.), px(400.)), |_, _| text);
    let (lines, height) = (layout.line_layouts(), layout.line_height());
    let whole = &lines[0].unwrapped_layout;
    let mut bytes = whole.runs.iter().flat_map(|run| &run.glyphs);
    let mut cut_within_a_colour = false;
    for (ix, ends) in rows(&lines[0]).enumerate() {
        let (row, colours) = row(whole, ends, 10, &spans);
        let colours = each(&colours);
        let letters: Vec<_> = row.runs.iter().flat_map(|run| &run.glyphs).collect();
        assert_eq!((letters.len(), row.len), (colours.len(), colours.len()));
        for (n, letter) in letters.into_iter().enumerate() {
            let byte = bytes.next().unwrap().index;
            let span = spans.iter().find(|span| span.0.contains(&(10 + byte)));
            assert_eq!((letter.index, colours[n]), (n, span.map(|span| span.1)));
            if ix > 0 && n == 0 {
                // GPUI answers with the end of the row before.
                assert_eq!(letter.position.x, px(0.));
                cut_within_a_colour |= spans[1].0.contains(&(10 + byte));
            } else {
                let place = point(letter.position.x, height * ix as f32);
                assert_eq!(layout.position_for_index(byte), Some(place));
            }
        }
    }
    assert!(bytes.next().is_none() && cut_within_a_colour);
}

/// A line whose letters start at these bytes, in the order they stand.
fn line(bytes: &[usize]) -> LineLayout {
    let glyph = |(n, byte): (usize, &usize)| ShapedGlyph {
        id: GlyphId(1),
        position: point(px(7. * n as f32), px(0.)),
        index: *byte,
        is_emoji: false,
    };
    LineLayout {
        width: px(7. * bytes.len() as f32),
        runs: vec![ShapedRun {
            font_id: gpui::FontId(0),
            glyphs: bytes.iter().enumerate().map(glyph).collect(),
        }],
        ..LineLayout::default()
    }
}

#[test]
fn text_from_right_to_left_keeps_its_colours_also_in_a_row_of_its_own() {
    let (comment, string) = (Some(Class::Comment), Some(Class::String));
    let spans = [(0..4, Class::Comment), (4..8, Class::String)];
    let line = line(&[6, 4, 2, 0]);
    let (_, colours) = row(&line, ((0, 0), (1, 0)), 0, &spans);
    assert_eq!(colours, [(2, string), (2, comment)]);
    let (_, colours) = row(&line, ((0, 1), (1, 0)), 0, &spans);
    assert_eq!(colours, [(1, string), (2, comment)]);
}

#[test]
fn a_joined_sign_has_the_colour_of_its_first_letter() {
    let (sign, word) = (Class::Punctuation, Class::Keyword);
    // a=>b, where => is one sign.
    let line = line(&[0, 1, 3]);
    let colours = |spans: &Spans| row(&line, ((0, 0), (1, 0)), 0, spans).1;
    assert_eq!(
        colours(&[(1..3, sign)]),
        [(1, None), (1, Some(sign)), (1, None)]
    );
    assert_eq!(
        colours(&[(1..2, sign), (2..4, word)]),
        [(1, None), (1, Some(sign)), (1, Some(word))]
    );
}
