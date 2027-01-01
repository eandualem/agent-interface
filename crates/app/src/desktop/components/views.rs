//! Core view chrome: headers, grouped lists, toolbars, footers, chips, meters, and chooser primitives.

use crate::desktop::components::Scrolling as _;
use gpui::{
    AnyElement, App, ClickEvent, Div, Rgba, SharedString, Stateful, Window, div, prelude::*, px,
    relative,
};

use super::super::design::{Colors, colors, tokens};
use super::{icon, keycap, mix, over, stop_quiet, stops::stop, text, wash};

// ---------------------------------------------------------------- views
//
// The pieces Core views are built from. Each view composes these, so a
// view never styles its own headings, controls, bars or footers.

/// A view's 28 px header: its icon in the accent and its title. Callers add
/// the subtitle and any controls on the right.
pub fn view_header(name: &str, title: impl Into<SharedString>) -> Div {
    view_header_led(None::<Div>, name, title)
}

/// A quick view's header: its title alone, then the subtitle and controls
/// callers add, leaving room at the end for the buttons the quick view lays
/// over it. In a narrow view what does not fit beside the title goes on a line
/// of its own under it.
pub fn quick_header(title: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s12))
            .min_h(px(t.size.quick_header))
            .py(px(t.space.s4))
            .pl(px(t.space.s20))
            .pr(px(t.size.quick_actions))
            .border_b(px(t.size.hairline))
            .border_color(rule())
            .text_color(c.muted)
            .overflow_hidden()
            .whitespace_nowrap(),
        &t.text.status,
    )
    .child(text(div().flex_shrink_0().text_color(c.text), &t.text.view_title).child(title.into()))
}

/// A control in the strip at the top of a pane, or a group of them, that
/// keeps the second of two quick presses to itself.
///
/// A double click in that strip expands the pane, and GPUI's `on_click` ends
/// no press: without this the pane hears the second press too and expands
/// under the control. The card in `pane_cards` cannot tell what lies under
/// the pointer, so each bar says it of its controls; what does not say it is
/// the free part, such as a title.
pub fn keep_double_click<E: InteractiveElement>(control: E) -> E {
    control.on_mouse_down(gpui::MouseButton::Left, |event, _, cx| {
        if event.click_count == 2 {
            cx.stop_propagation();
        }
    })
}

/// What a button does on a click, but not on the second or third of quick ones.
///
/// For a button that comes to stand where the one that asked was: the second
/// press of a double click on the question lands on it, and nobody has answered.
/// A click by keyboard always counts.
pub fn fresh_click(
    listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |event: &ClickEvent, window, cx| {
        if event.click_count() <= 1 {
            listener(event, window, cx);
        }
    }
}

/// [`view_header`] with `lead`, such as the button that leaves the view,
/// before the icon.
pub fn view_header_led(
    lead: Option<impl IntoElement>,
    name: &str,
    title: impl Into<SharedString>,
) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .cursor(gpui::CursorStyle::OpenHand)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.pane_header))
            .px(px(t.space.s12))
            .border_b(px(t.size.hairline))
            .border_color(rule())
            .text_color(c.muted)
            .overflow_hidden()
            .whitespace_nowrap(),
        &t.text.status,
    )
    .children(lead.map(|lead| keep_double_click(div().flex_shrink_0().child(lead))))
    .child(icon(name, t.size.icon - 1.0, c.accent))
    .child(
        div()
            .text_color(c.text)
            .font_weight(t.text.row_selected.weight())
            .child(title.into()),
    )
}

/// A back button: a chevron and where it returns to.
pub fn back_button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let button = text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.chip + t.space.s4))
            .pl(px(t.space.s6))
            .pr(px(t.space.s8 + 1.0))
            .rounded(px(t.radius.icon_button))
            .bg(c.hover)
            .text_color(c.text_2)
            .cursor_pointer()
            .hover(|el| el.bg(colors().selected)),
        &t.text.status,
    )
    .child(icon("chevron-left", t.size.icon - 1.0, c.text_2))
    .child(label_text(label));
    stop_quiet(button)
}

/// A control's one-line label, ellipsized when its control is given less
/// room than the label needs.
fn label_text(label: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(label.into())
}

/// A rounded tag, such as a skill's or agent's tag.
pub fn pill(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .px(px(t.space.s6 + 1.0))
            .rounded(px(t.radius.pill))
            .bg(c.selected)
            .text_color(c.text_2),
        &t.text.meta,
    )
    .child(label.into())
}

/// Who loads or is given what a reader shows, on the line under its name:
/// a name on a light wash, and how many agents that is, muted, when known.
pub fn reach_pill(label: impl IntoElement, count: Option<AnyElement>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.chip))
            .px(px(t.space.s8))
            .rounded(px(t.radius.icon_button))
            .bg(wash(true))
            .whitespace_nowrap()
            .text_color(c.text)
            .font_weight(t.text.row_selected.weight()),
        &t.text.status,
    )
    .child(label)
    .children(count.map(|count| {
        div()
            .font_weight(t.text.status.weight())
            .text_color(c.muted)
            .child(count)
    }))
}

/// How a [`tag`] pill reads: what delivers a thing to an agent.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Everyone, or a plain fact such as a CLI: neutral fill.
    Plain,
    /// A tag: the accent tint.
    Tag,
    /// Given by name, or otherwise secondary: an outline only.
    Quiet,
    /// Waiting on the person: the attention tint.
    Attention,
    /// Finished: an outline with the text in `ok`.
    Done,
}

/// A pill naming how something is delivered: `all`, a tag, `direct`.
pub fn tag(label: impl Into<SharedString>, tone: Tone) -> Div {
    tag_with(label.into(), tone)
}

/// [`tag`] over an element, such as a label a person can select.
pub fn tag_with(label: impl IntoElement, tone: Tone) -> Div {
    let (t, c) = (tokens(), colors());
    let pill = text(
        div()
            .flex_shrink_0()
            .px(px(t.space.s6 + 1.0))
            .rounded(px(t.radius.pill))
            .border(px(t.size.hairline))
            .whitespace_nowrap(),
        &t.text.meta,
    );
    match tone {
        Tone::Plain => pill
            .bg(c.selected)
            .border_color(c.selected)
            .text_color(c.text),
        Tone::Tag => pill
            .bg(c.accent_soft)
            .border_color(gpui::transparent_black())
            .text_color(c.accent_text),
        Tone::Quiet => pill.border_color(c.line_strong).text_color(c.muted),
        Tone::Attention => pill
            .bg(c.attention_soft)
            .border_color(gpui::transparent_black())
            .text_color(c.attention_text),
        Tone::Done => pill.border_color(c.line_strong).text_color(c.ok),
    }
    .child(label)
}

// ---------------------------------------------------------------- grouped lists
//
// How a view lays out a list people browse: a padded page, major sections
// with a title, subgroups with a small label, and rows on rounded cards. A
// row holds one line; longer text belongs in the reader.

/// The scrolling page of a grouped list: padded, with a centred column no
/// wider than reads well. Add sections to the returned column.
pub fn grouped_page(
    id: impl Into<SharedString>,
    column: Div,
) -> crate::desktop::components::Scrolls {
    let t = tokens();
    div()
        .id(id.into())
        .flex_1()
        .min_h_0()
        .min_w_0()
        .scrolls_y()
        .px(px(t.space.s20))
        .pt(px(t.space.s8))
        .pb(px(t.space.s24))
        .flex()
        // The column keeps its own height so the page can scroll through it.
        .items_start()
        .justify_center()
        .child(
            column
                .w_full()
                // A line that doesn't wrap ellipsizes; it never widens the page.
                .min_w_0()
                .max_w(px(t.size.grouped_width))
                .flex()
                .flex_col(),
        )
}

/// A row across a view whose page is a [`grouped_page`], such as its header,
/// a toolbar under it or its footer, with what it holds on the page's column:
/// its first and last things stand on the column's two edges however wide the
/// pane is, while its ground, its rule and its cursor still cross the pane.
pub fn grouped_strip(strip: Div) -> Div {
    let t = tokens();
    on_column(
        strip,
        t.size.grouped_width + 2.0 * t.space.s20,
        t.space.s20,
        0.0,
    )
}

/// [`grouped_strip`] for a workspace view, whose column is the boards'.
pub fn column_strip(strip: Div) -> Div {
    let t = tokens();
    on_column(strip, t.size.list_width, t.space.s24, 0.0)
}

/// `strip` in a centred column `width` wide with `margin` inside it at each
/// side, less `lead` at its start.
fn on_column(mut strip: Div, width: f32, margin: f32, lead: f32) -> Div {
    let mut frame = div().flex().flex_shrink_0().justify_center();
    // What crosses the pane moves to the frame; the row keeps the rest.
    let (from, to) = (strip.style(), frame.style());
    to.border_widths = std::mem::take(&mut from.border_widths);
    to.border_color = from.border_color.take();
    to.background = from.background.take();
    to.mouse_cursor = from.mouse_cursor.take();
    to.size.height = from.size.height.take();
    frame.child(
        strip
            .w_full()
            .max_w(px(width))
            .pl(px(margin - lead))
            .pr(px(margin)),
    )
}

/// A major section of a grouped list: its title and, under it, one line
/// saying what the section holds.
pub fn group_title(title: impl Into<SharedString>, note: impl Into<SharedString>) -> Div {
    let note: SharedString = note.into();
    group_heading(title.into(), (!note.is_empty()).then_some(note))
}

/// [`group_title`] over elements, so a view can give a title and a note a
/// person can select.
pub fn group_heading(title: impl IntoElement, note: Option<impl IntoElement>) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .flex_col()
        .gap(px(t.space.s2))
        .px(px(t.space.s4))
        .pt(px(t.space.s20))
        .pb(px(t.space.s8))
        .child(text(div().text_color(c.text), &t.text.group_title).child(title))
        .children(note.map(|note| text(div().text_color(c.muted), &t.text.status).child(note)))
}

/// A subgroup's label above its card: a label, which may be a pill, and a
/// note after it.
pub fn group_label(label: impl IntoElement, note: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .px(px(t.space.s4))
            .pt(px(t.space.s12))
            .pb(px(t.space.s6))
            .text_color(c.muted)
            .overflow_hidden()
            .whitespace_nowrap(),
        &t.text.status,
    )
    .child(label)
    .child(
        div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .child(note),
    )
}

/// The rounded card a subgroup's rows sit on.
pub fn group_card() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .flex_col()
        .rounded(px(t.radius.popover))
        .bg(c.panel)
        .border(px(t.size.hairline))
        .border_color(c.line)
        .overflow_hidden()
}

/// One line on a [`group_card`]: an optional leading mark, a name, what it
/// says on the right and a chevron. Rows after the first are separated by a
/// hairline.
pub fn group_row(
    id: impl Into<SharedString>,
    first: bool,
    leading: Option<AnyElement>,
    name: impl Into<SharedString>,
    trailing: impl IntoElement,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let row = text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .h(px(t.size.group_row))
            .px(px(t.space.s14))
            .when(!first, |el| {
                el.border_t(px(t.size.hairline)).border_color(c.line)
            })
            .cursor_pointer()
            .hover(|el| el.bg(colors().hover)),
        &t.text.row,
    )
    .children(leading)
    .child(
        div()
            .flex_shrink_0()
            .max_w(relative(0.6))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .font_family(t.font.mono.clone())
            .text_color(c.text)
            .child(name.into()),
    )
    .child(
        text(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(t.space.s6))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_color(c.muted),
            &t.text.meta,
        )
        // Pushed right by a spacer that closes up when the row is too
        // narrow, so what doesn't fit is cut at its end, not its start.
        .child(div().flex_1())
        .child(trailing),
    )
    .child(icon("chevron-right", t.size.icon - 2.0, c.faint));
    stop_quiet(row)
}

/// A quiet line inside a grouped list, for what a section does not list.
pub fn group_note(note: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .px(px(t.space.s4))
            .py(px(t.space.s6))
            .text_color(c.muted),
        &t.text.status,
    )
    .child(note)
}

/// A round tile holding a position, such as a policy's place in a brief.
pub fn number_tile(number: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .size(px(t.size.chip))
            .rounded_full()
            .bg(c.hover)
            .flex()
            .items_center()
            .justify_center()
            .font_family(t.font.mono.clone())
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(number.into())
}

/// A tinted panel holding a document's or agent's summary.
pub fn info_card() -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .flex_col()
            .gap(px(t.space.s10))
            .px(px(t.space.s14))
            .py(px(t.space.s12))
            .rounded(px(t.radius.slot))
            .bg(c.panel)
            .border(px(t.size.hairline))
            .border_color(c.line),
        &t.text.status,
    )
}

/// A view's section heading: an uppercase label, and a note on the right.
pub fn view_heading(label: impl Into<SharedString>, note: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_end()
            .justify_between()
            .gap(px(t.space.s8))
            .h(px(t.size.pane_header))
            .px(px(t.space.s8))
            .pb(px(t.space.s6))
            .text_color(c.muted),
        &t.text.label,
    )
    .child(label.into())
    .child(text(div().overflow_hidden().whitespace_nowrap(), &t.text.meta).child(note.into()))
}

/// The row of controls under a view's header.
pub fn view_toolbar() -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.view_toolbar))
            .px(px(t.space.s12))
            .border_b(px(t.size.hairline))
            .border_color(rule())
            .text_color(c.muted),
        &t.text.status,
    )
}

/// A view toolbar that goes to more lines in a narrow pane rather than
/// cutting off what is at its end.
pub fn wrapping_view_toolbar() -> Div {
    let t = tokens();
    view_toolbar()
        .h_auto()
        .min_h(px(t.size.view_toolbar))
        .flex_wrap()
        .py(px(t.space.s6))
}

/// A reader's controls at the toolbar's end: kept together at the right,
/// on a line of their own when the title leaves them too little room, and
/// on more lines when even that is too narrow.
pub fn toolbar_end() -> Div {
    div()
        .ml_auto()
        .flex()
        .flex_wrap()
        .justify_end()
        .items_center()
        .gap(px(tokens().space.s8))
}

/// A view's bottom row: keys with what they do, then a note on the right.
pub fn view_footer(hints: &[(&'static str, &'static str)], note: impl Into<SharedString>) -> Div {
    let t = tokens();
    footer_row(hints, note)
        .px(px(t.space.s14))
        .border_t(px(t.size.hairline))
        .border_color(rule())
}

/// The widest what a workspace view shows grows: the boards' column less its
/// margin at each side. The bar, the content, the footer and a bar kept in
/// sight share that column, so all of them start and end on the same two
/// edges however wide the pane is.
pub fn column_inner() -> f32 {
    let t = tokens();
    t.size.list_width - 2.0 * t.space.s24
}

/// [`view_footer`] for a view drawn in one centred column: its hints and its
/// note start and end on the column's two edges, however wide the pane is.
pub fn column_footer(hints: &[(&'static str, &'static str)], note: impl Into<SharedString>) -> Div {
    let t = tokens();
    div()
        .flex()
        .flex_shrink_0()
        .justify_center()
        .border_t(px(t.size.hairline))
        .border_color(rule())
        .child(
            footer_row(hints, note)
                .w_full()
                .max_w(px(t.size.list_width))
                .px(px(t.space.s24)),
        )
}

/// A footer's keys and its note, without its edge or its margins.
fn footer_row(hints: &[(&'static str, &'static str)], note: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    let mut footer = text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s16))
            .h(px(t.size.view_footer))
            .text_color(c.muted)
            .overflow_hidden()
            .whitespace_nowrap(),
        &t.text.meta,
    );
    for (key, action) in hints {
        footer = footer.child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s6))
                .child(keycap(*key))
                .child(*action),
        );
    }
    footer.child(div().flex_1()).child(
        div()
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .child(note.into()),
    )
}

/// A pill that filters a list; filled while it is on.
pub fn chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.size.chip))
            .px(px(t.space.s10))
            .rounded(px(t.radius.pill))
            .border(px(t.size.hairline))
            .cursor_pointer(),
        &t.text.meta,
    )
    .when(on, |el| {
        el.bg(c.selected)
            .border_color(c.selected)
            .text_color(c.text)
    })
    .when(!on, |el| {
        el.border_color(c.line_strong)
            .text_color(c.muted)
            .hover(|el| el.text_color(colors().text))
    })
    .child(label_text(label))
}

/// The frame of a segmented control, a well with its ring; its children
/// are [`segment`]s.
pub fn segments() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .gap(px(t.space.s2))
        // The ring is drawn inside the well's edge: the choices sit as far
        // in from the edge as from each other.
        .p(px(t.space.s2 - t.size.hairline))
        .rounded(px(t.radius.row))
        .border(px(t.size.hairline))
        .border_color(c.line_strong)
        .bg(c.panel)
}

/// A rule or a card's edge inside a reading surface: the text colour, faint.
/// Made from the text and not from the theme's `line`, which may be far from
/// the ground it lies on, so it stays quiet on any theme's ground.
pub fn rule() -> Rgba {
    rule_in(colors())
}

fn rule_in(c: &Colors) -> Rgba {
    Rgba { a: 0.07, ..c.text }
}

/// The edge of a pinned document's or sheet's card at rest, in the colours `c`. In
/// a light theme the card is lighter than the pane, and a [`rule`] over it can come
/// out as the pane's own colour, which a document's cover has too: there it is laid
/// over the pane.
pub fn card_edge(c: &Colors, light: bool) -> Rgba {
    let rule = rule_in(c);
    if light { over(rule, c.surface) } else { rule }
}

/// What an opened row and the lines under it stand on together: the text
/// colour, barely there.
pub fn surround() -> Rgba {
    Rgba {
        a: 0.028,
        ..colors().text
    }
}

/// A mark on a timeline for what is not an agent at work, such as a browser
/// held or a command run: the text colour, quiet.
pub fn mark_quiet() -> Rgba {
    Rgba {
        a: 0.42,
        ..colors().text
    }
}

/// A timeline mark of `color` while it is pointed at: lifted toward the text.
pub fn mark_pointed(color: Rgba) -> Rgba {
    mix(color, colors().text, 0.12)
}

/// [`rule`] a step stronger: the edge of what is in focus, and of chips.
pub fn rule_strong() -> Rgba {
    Rgba {
        a: 0.12,
        ..colors().text
    }
}

/// The ground of a note laid over a picture: nearly solid, so the note reads
/// on any page.
pub fn over_picture() -> Rgba {
    Rgba {
        a: 0.86,
        ..colors().ground
    }
}

/// A group of [`choice_pill`]s choosing among a few, such as how far in a view is.
pub fn pill_group() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s2))
        .p(px(t.space.s2))
        .rounded(px(t.radius.pill + t.space.s2))
        .border(px(t.size.hairline))
        .border_color(rule())
        .bg(c.panel)
}

/// One choice as a pill: its ground lifts when it is the one chosen.
pub fn choice_pill(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let pill = text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.size.chip))
            .px(px(t.space.s10))
            .rounded(px(t.radius.pill))
            .whitespace_nowrap()
            .cursor_pointer(),
        &t.text.status,
    )
    .when(on, |el| {
        el.bg(c.selected)
            .text_color(c.text)
            .font_weight(t.text.row_selected.weight())
    })
    .when(!on, |el| el.text_color(c.muted))
    // Registered when on too, so GPUI keeps tracking the hover: a choice
    // turned off while unhovered would otherwise keep a stale hover colour.
    .hover(|el| el.text_color(colors().text))
    .child(label.into());
    stop_quiet(pill)
}

/// One choice in a segmented control.
pub fn segment(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    segment_if(true, id, label, on)
}

/// A [`segment`] that is `ready` or not, as [`super::button_if`].
pub fn segment_if(
    ready: bool,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let segment = text(
        div()
            .id(id.into())
            .flex()
            .items_center()
            .h(px(t.size.chip))
            .px(px(t.space.s10))
            .rounded(px(t.radius.icon_button))
            .whitespace_nowrap()
            .when(ready, |el| el.cursor_pointer())
            .when(!ready, |el| el.cursor_default()),
        &t.text.status,
    )
    .when(on, |el| {
        el.bg(wash(true))
            .text_color(c.text)
            .font_weight(t.text.row_selected.weight())
    })
    .when(!on, |el| el.text_color(c.muted))
    // As in `choice_pill`: always registered, so the hover stays tracked.
    .hover(move |el| if on || !ready { el } else { el.bg(wash(false)) })
    .child(label.into());
    if ready { stop_quiet(segment) } else { segment }
}

/// An on and off switch: the accent track with the knob at the end when on.
pub fn switch(id: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    switch_if(true, id, on)
}

/// A [`switch`] that Tab reaches only while it is `ready` to be pressed.
pub fn switch_if(ready: bool, id: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let switch = div()
        .id(id.into())
        .flex_shrink_0()
        .w(px(t.size.slot + t.space.s4))
        .h(px(t.space.s20))
        .p(px(t.space.s2))
        .rounded_full()
        .flex()
        .cursor_pointer()
        .when(on, |el| el.justify_end().bg(c.accent))
        .when(!on, |el| el.bg(c.line_strong))
        .child(div().size(px(t.space.s16)).rounded_full().bg(gpui::white()));
    // The ring's own colour is the accent, which fills the track when on.
    match ready {
        true => stop(switch, if on { c.on_accent } else { c.focus }),
        false => switch,
    }
}

/// A bar split into coloured parts by their shares of the whole.
pub fn stacked_meter(parts: &[(f32, Rgba)]) -> Div {
    let t = tokens();
    let total: f32 = parts.iter().map(|(share, _)| share.max(0.0)).sum();
    let mut bar = div()
        .flex()
        .w_full()
        .h(px(t.size.meter_large))
        .gap(px(t.space.s2))
        .rounded(px(t.size.meter_large / 2.0))
        .overflow_hidden();
    for (share, color) in parts {
        if *share > 0.0 && total > 0.0 {
            bar = bar.child(
                div()
                    .h_full()
                    .flex_grow(*share / total)
                    .flex_basis(px(0.0))
                    .bg(*color),
            );
        }
    }
    bar
}

/// A legend entry: a colour swatch, its label and its value.
pub fn legend(color: Rgba, label: impl Into<SharedString>, value: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .items_center()
        .gap(px(t.space.s6))
        .text_color(c.muted)
        .child(
            div()
                .size(px(t.size.dot + t.space.s2 + 1.0))
                .rounded(px(t.space.s2))
                .bg(color),
        )
        .child(label.into())
        .child(div().text_color(c.text).child(value.into()))
}

/// A small mono badge, such as the CLI an agent runs in.
pub fn badge(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .px(px(t.space.s4 + 1.0))
            .h(px(t.size.keycap))
            .flex()
            .items_center()
            .rounded(px(t.radius.key))
            .bg(c.hover)
            .font_family(t.font.mono.clone())
            .text_color(c.muted),
        &t.text.key,
    )
    .child(label.into())
}

/// The machine a thing is on: a server icon and its name in a small mono
/// badge.
pub fn machine_chip(name: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s4))
            .px(px(t.space.s4 + 1.0))
            .h(px(t.size.keycap))
            .rounded(px(t.radius.key))
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .font_family(t.font.mono.clone())
            .text_color(c.muted),
        &t.text.key,
    )
    .child(icon("server", t.size.icon - 4.0, c.muted))
    .child(name)
}

/// An agent's mark: the first letter of its name, upper case, on a round
/// tint chosen from the name.
pub fn agent_mark(name: &str, size: f32) -> Div {
    let (t, c) = (tokens(), colors());
    let hash = name.bytes().fold(0u32, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    let tint = [c.info, c.violet, c.green, c.accent][hash as usize % 4];
    let letter = name
        .chars()
        .next()
        .map_or_else(|| "?".to_owned(), |ch| ch.to_uppercase().collect());
    text(
        div()
            .flex_shrink_0()
            .size(px(size))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(Rgba { a: 0.2, ..tint })
            .text_color(tint),
        if size < t.size.access_mark_large {
            &t.text.meta
        } else {
            &t.text.body
        },
    )
    .font_weight(t.text.label.weight())
    .child(letter)
}

/// An agent's mark in the workspace views: the first letter of its name,
/// upper case, on a square tile of the `selected` ground.
pub fn agent_tile(name: &str, size: f32) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex_shrink_0()
            .size(px(size))
            .rounded(px(t.radius.icon_button))
            .bg(c.selected)
            .flex()
            .items_center()
            .justify_center()
            .text_color(c.text)
            .font_weight(t.text.label.weight()),
        &t.text.label,
    )
    .child(
        name.chars()
            .next()
            .map(|ch| ch.to_uppercase().to_string())
            .unwrap_or_default(),
    )
}

/// The room at a chooser row's end for the fold chevron on agent rows;
/// rows without one keep it empty, so their keys line up.
pub fn choice_peek_slot() -> Div {
    div().flex_shrink_0().w(px(tokens().size.icon_button))
}

/// The frame of a chooser row: transparent, or filled when selected.
pub fn choice_frame(id: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id.into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s10))
        .h(px(t.size.choice_row))
        .px(px(t.space.s10))
        .rounded(px(t.radius.row))
        .relative()
        .cursor_pointer()
        .when(selected, |el| el.bg(c.selected))
        .when(!selected, |el| el.hover(|el| el.bg(colors().hover)))
}

/// A list's filter field frame.
pub fn filter_frame() -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.filter))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .bg(c.panel)
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .text_color(c.muted),
        &t.text.row,
    )
    .child(icon("search", t.size.icon, c.muted))
}

/// A label and its value, one line of an agent's facts.
pub fn fact(label: impl Into<SharedString>, value: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    text(
        div()
            .flex()
            .gap(px(t.space.s12))
            .min_h(px(t.size.keycap + t.space.s4)),
        &t.text.body,
    )
    .child(
        div()
            .flex_shrink_0()
            .w(px(t.size.fact_label))
            .text_color(c.muted)
            .child(label.into()),
    )
    .child(div().flex_1().min_w_0().text_color(c.text_2).child(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, IntoElement, Render};

    /// A quick view's header with these choices at its end, `width` wide.
    struct Header {
        width: f32,
        choices: [&'static str; 3],
    }

    impl Render for Header {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let choices = self
                .choices
                .map(|label| segment(label, label, false).debug_selector(move || label.into()));
            let header = quick_header("Title")
                .child(div().flex_1())
                .child(segments().children(choices))
                .debug_selector(|| "header".into());
            div().w(px(self.width)).flex().flex_col().child(header)
        }
    }

    #[gpui::test]
    fn no_choice_in_a_narrow_header_lies_under_its_close_button(cx: &mut gpui::TestAppContext) {
        let t = tokens();
        for choices in [
            ["Agents", "Browsers", "GitHub"],
            ["Last hour", "Today", "7 days"],
        ] {
            for width in [320., 1000.] {
                let (_, cx) = cx.add_window_view(|_, _| Header { width, choices });
                cx.run_until_parked();
                let header = cx.debug_bounds("header").unwrap();
                let end = header.right() - px(t.size.quick_actions);
                for label in choices {
                    let choice = cx.debug_bounds(label).unwrap();
                    assert!(choice.left() >= header.left(), "{label} at {width}");
                    assert!(choice.right() <= end, "{label} at {width}: {choice:?}");
                    assert!(choice.bottom() <= header.bottom(), "{label} at {width}");
                }
                if width == 1000. {
                    // On one line it stays as high as every other header.
                    assert_eq!(header.size.height, px(t.size.quick_header));
                }
            }
        }
    }
}
