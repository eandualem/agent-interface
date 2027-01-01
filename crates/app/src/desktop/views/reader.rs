//! The reader every view opens a skill or a policy in: the list is replaced
//! by the document, with a back button saying where it returns to, the
//! document's place in that list, a button that copies its Markdown, a
//! summary card and the rendered text. Esc and `[` `]` do the same from the
//! keyboard.

use crate::desktop::components::Scrolling as _;
use gpui::{AnyElement, Context, Div, div, prelude::*, px};

use super::{ViewPane, markdown, selection};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// A document's text, as far as it has been read.
pub(super) enum Text<'a> {
    Loading,
    Failed(&'static str),
    /// No text, on purpose: a quiet line in its place, not an error.
    Note(&'static str),
    /// No text to read at all: what is known of it is said above.
    None,
    Ready(&'a std::sync::Arc<str>),
    /// What a view puts in the text's place, such as a policy's editor or
    /// versions: it fills that place and scrolls itself.
    Shown(AnyElement),
}

/// One open document.
pub(super) struct Page<'a> {
    /// Where the back button returns to, such as "Skills".
    pub back: String,
    /// The document's [`name`], beside the back button: made before the
    /// rest of the page, as text is copied in the order it is made.
    pub name: Div,
    /// Its place in the list that opened it, and that list's length.
    pub at: Option<usize>,
    pub count: usize,
    /// What it is and who receives it.
    pub card: Div,
    pub text: Text<'a>,
    /// What the place says instead of a number, for a document the list
    /// opens and does not count, such as the base brief among the policies.
    pub apart: Option<&'static str>,
    /// For a brief's frame: its own words around the place it takes
    /// policies at, drawn with that place marked instead of as its text.
    pub frame: Option<Frame<'a>>,
}

/// A brief's frame, apart at the place its policies go.
pub(super) struct Frame<'a> {
    /// Its own words before and after that place; either may be blank.
    pub before: &'a str,
    pub after: &'a str,
    /// What goes there.
    pub place: &'static str,
}

/// A frame as the reader draws it: its words, with the place its policies
/// take marked between them.
fn framed(frame: &Frame<'_>, pane: &ViewPane, cx: &mut Context<ViewPane>) -> Div {
    let t = tokens();
    let words = |text: &str, cx: &mut Context<ViewPane>| {
        (!text.trim().is_empty()).then(|| markdown::render(&markdown::document(text), pane, cx))
    };
    // Made in the order they stand, as text is copied in the order it is made.
    let before = words(frame.before, cx);
    let place = ui::callout(
        ui::Callout::Follows,
        None,
        selection::text(pane, frame.place, cx),
    );
    let after = words(frame.after, cx);
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(t.space.s12))
        .children(before)
        .child(place)
        .children(after)
}

/// Copy Markdown, once the text is read: it copies exactly what was read.
fn copy(
    pane: &ViewPane,
    text: &Text<'_>,
    cx: &mut Context<ViewPane>,
) -> Option<gpui::Stateful<Div>> {
    let Text::Ready(source) = text else {
        return None;
    };
    let source = (*source).clone();
    let (icon, label) = if pane.copied {
        ("check", "Copied")
    } else {
        ("copy", "Copy")
    };
    let copy = cx.listener(move |pane, _, _, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(source.to_string()));
        pane.copied = true;
        cx.notify();
        cx.spawn(async |pane, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(1500))
                .await;
            let _ = pane.update(cx, |pane, cx| {
                pane.copied = false;
                if pane.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
    });
    Some(ui::icon_label_button("reader-copy", icon, label, ui::Button::Quiet).on_click(copy))
}

/// The view's header, then the reader in place of its list.
pub(super) fn render(
    pane: &ViewPane,
    header: Div,
    page: Page<'_>,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let copy = copy(pane, &page.text, cx);
    let [previous, next] = pane.beside().map(|target| target.is_some());
    let step = |ready, id: &'static str, icon, by, cx: &mut Context<ViewPane>| {
        ui::icon_button_if(ready, id, icon)
            .when(!ready, |el| el.opacity(0.35))
            .on_click(cx.listener(move |pane, _, _, cx| pane.step(by, cx)))
    };
    // In a narrow pane the controls drop under the name rather than cut it.
    let controls = div()
        .flex()
        .flex_grow(1.)
        .flex_shrink_0()
        .justify_end()
        .items_center()
        .gap(px(t.space.s8))
        .child(step(previous, "reader-previous", "chevron-up", -1, cx))
        .child(
            ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.status).child(
                match (page.apart, page.at) {
                    (Some(apart), _) => apart.into(),
                    (None, Some(at)) => format!("{} of {}", at + 1, page.count),
                    (None, None) => "not in this list".into(),
                },
            ),
        )
        .child(step(next, "reader-next", "chevron-down", 1, cx))
        .children(copy);
    let bar = div()
        .flex()
        .flex_wrap()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s8))
        .min_h(px(t.size.row + t.space.s10))
        .py(px(t.space.s2))
        .px(px(t.space.s10))
        .border_b(px(t.size.hairline))
        .border_color(ui::rule())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .max_w_full()
                .min_w_0()
                .child(
                    ui::back_button("reader-back", page.back).on_click(cx.listener(
                        |pane, _, _, cx| {
                            pane.close(cx);
                        },
                    )),
                )
                .child(page.name),
        )
        .child(controls);
    let content: AnyElement = match page.text {
        Text::Loading => ui::text(div().text_color(c.muted), &t.text.body)
            .child("Reading…")
            .into_any_element(),
        Text::Failed(error) => ui::text(div().text_color(c.attention_text), &t.text.body)
            .child(selection::text(pane, error, cx))
            .into_any_element(),
        Text::Note(note) => ui::text(div().text_color(c.muted), &t.text.body)
            .child(selection::text(pane, note, cx))
            .into_any_element(),
        Text::None => div().into_any_element(),
        Text::Shown(shown) => shown,
        Text::Ready(text) => match &page.frame {
            Some(frame) => framed(frame, pane, cx).into_any_element(),
            None => div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(t.space.s12))
                .child(markdown::render(&markdown::document(text), pane, cx))
                .into_any_element(),
        },
    };
    let body = div()
        .id("reader-page")
        .w_full()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .gap(px(t.space.s16))
        .scrolls_y()
        .px(px(t.space.s24))
        .py(px(t.space.s20))
        .child(page.card)
        .child(content);
    let hints = [("esc", "back"), ("[ ]", "previous, next")];
    // A quick view has no hints.
    let footer = (!pane.quick).then(|| ui::view_footer(&hints, "read-only"));
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(header)
        .child(bar)
        .child(
            div().w_full().flex_1().min_h_0().flex().child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(body)
                    .children(footer),
            ),
        )
        .into_any_element()
}

/// A document's name over or beside it, on one line that ends in an
/// ellipsis where it does not fit.
pub(super) fn name(name: &str, pane: &ViewPane, cx: &Context<ViewPane>) -> Div {
    let (t, c) = (tokens(), colors());
    let line = div()
        .min_w_0()
        .max_w_full()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .text_color(c.text);
    ui::text(line, &t.text.group_title).child(selection::text(pane, name, cx))
}

/// What closes the document beside a quick view's list, made only once its
/// text is, as text is copied in the order it is made.
pub(super) type Foot<'a> = Box<dyn FnOnce(&mut Context<ViewPane>) -> Option<Div> + 'a>;

/// The document open beside a quick view's list.
pub(super) struct Side<'a> {
    /// Its [`name`], made before the rest, as a [`Page`]'s.
    pub name: Div,
    /// What can be done with it, before Copy, such as Edit.
    pub actions: Option<Div>,
    /// Whom it reaches: a word, then pills.
    pub given: Div,
    /// What comes before its text, such as a skill's description.
    pub lead: Option<Div>,
    pub text: Text<'a>,
    pub frame: Option<Frame<'a>>,
    /// What closes it, such as Delete for a policy of the owner's own.
    pub foot: Option<Foot<'a>>,
}

/// A quick view's list `width` wide, with its rule, beside `side`.
pub(super) fn split(list: impl IntoElement, width: f32, side: AnyElement) -> Div {
    div()
        .w_full()
        .flex_1()
        .min_h_0()
        .flex()
        .child(
            div()
                .relative()
                .w(px(width))
                .flex_shrink_0()
                .h_full()
                .flex()
                .flex_col()
                .border_r(px(tokens().size.hairline))
                .border_color(ui::rule())
                .child(list),
        )
        .child(side)
}

/// A quick view's list column under what stays at its top, such as its
/// search: the rest scrolls.
pub(super) fn list_column(id: &'static str, top: Div, rows: Div) -> Div {
    let t = tokens();
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(
            top.flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(t.space.s6))
                .px(px(t.space.s12))
                .pt(px(t.space.s12))
                .pb(px(t.space.s4)),
        )
        .child(
            div()
                .id(id)
                .flex_1()
                .min_h_0()
                .scrolls_y()
                .px(px(t.space.s12))
                .pb(px(t.space.s20))
                .child(rows.flex().flex_col()),
        )
}

/// A quick view's search well around `field`, with `hint` while it is empty.
pub(super) fn search(
    field: &gpui::Entity<crate::desktop::name::NameField>,
    hint: &'static str,
    cx: &gpui::App,
) -> Div {
    ui::filter_frame()
        .w_full()
        .h(px(tokens().size.row))
        .child(super::connections::hinted(field, hint, cx))
}

/// The heading of a group in a quick view's list: its name in capitals,
/// and what more there is to say of it, such as where its skills are kept,
/// under the pointer.
pub(super) fn list_heading(
    id: impl Into<gpui::SharedString>,
    label: &str,
    note: Option<gpui::SharedString>,
) -> gpui::Stateful<Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id.into())
            .flex_shrink_0()
            .h(px(t.size.row))
            .px(px(t.space.s10))
            .pt(px(t.space.s8))
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .text_color(c.muted),
        &t.text.label,
    )
    .child(label.to_uppercase())
    .when_some(note.filter(|note| !note.is_empty()), |el, note| {
        el.tooltip(move |_, cx| cx.new(|_| ui::Tip::new(note.clone())).into())
    })
}

/// A row of a quick view's list: a name, the chosen one on the selected
/// ground.
pub(super) fn list_row(
    id: impl Into<gpui::SharedString>,
    name: impl Into<gpui::SharedString>,
    chosen: bool,
    failed: bool,
) -> gpui::Stateful<Div> {
    list_frame(id, chosen, failed).child(list_name(name))
}

/// A [`list_row`] led by `lead`, such as an icon or a box to tick.
pub(super) fn list_row_led(
    id: impl Into<gpui::SharedString>,
    lead: impl IntoElement,
    name: impl Into<gpui::SharedString>,
    chosen: bool,
) -> gpui::Stateful<Div> {
    list_frame(id, chosen, false)
        .child(lead)
        .child(list_name(name))
}

fn list_frame(
    id: impl Into<gpui::SharedString>,
    chosen: bool,
    failed: bool,
) -> gpui::Stateful<Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.row))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .cursor_pointer()
            .when(chosen, |el| el.bg(ui::wash(true)))
            .when(!chosen, |el| el.hover(|el| el.bg(ui::wash(false)))),
        if chosen {
            &t.text.row_selected
        } else {
            &t.text.row
        },
    )
    .text_color(match (failed, chosen) {
        (true, _) => c.attention_text,
        (false, true) => c.text,
        (false, false) => c.text_2,
    })
}

fn list_name(name: impl Into<gpui::SharedString>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(name.into())
}

/// The document open beside a quick view's list.
pub(super) fn side(pane: &ViewPane, side: Side<'_>, cx: &mut Context<ViewPane>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let copy = copy(pane, &side.text, cx);
    let fills = matches!(side.text, Text::Shown(_));
    // The name keeps its line; what follows it drops under it when the
    // two do not fit side by side.
    let controls = div()
        .flex()
        .flex_grow(1.)
        .flex_shrink_0()
        .justify_end()
        .items_center()
        .gap(px(t.space.s8))
        .children(side.actions)
        .children(copy);
    let top = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(t.space.s12))
        .gap_y(px(t.space.s6))
        .min_h(px(t.size.row))
        .child(side.name)
        .child(controls);
    let content: AnyElement = match side.text {
        Text::Loading => ui::text(div().text_color(c.muted), &t.text.body)
            .child("Reading…")
            .into_any_element(),
        Text::Failed(error) => ui::text(div().text_color(c.attention_text), &t.text.body)
            .child(selection::text(pane, error, cx))
            .into_any_element(),
        Text::Note(note) => ui::text(div().text_color(c.muted), &t.text.body)
            .child(selection::text(pane, note, cx))
            .into_any_element(),
        Text::None => div().into_any_element(),
        Text::Shown(shown) => shown,
        Text::Ready(text) => match &side.frame {
            Some(frame) => framed(frame, pane, cx).into_any_element(),
            None => div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(t.space.s12))
                .child(markdown::render(&markdown::document(text), pane, cx))
                .into_any_element(),
        },
    };
    let foot = side.foot.and_then(|foot| foot(cx));
    // Prose stops where it reads well; what fills the side, such as an
    // editor, takes all of it.
    let content = if fills {
        content
    } else {
        div()
            .w_full()
            .max_w(px(t.size.quick_prose))
            .child(content)
            .into_any_element()
    };
    // The name and whom it reaches stay put while the text scrolls.
    let head = div()
        .flex_shrink_0()
        .pl(px(t.space.s28))
        .pr(px(t.space.s20))
        .pt(px(t.space.s12))
        .pb(px(t.space.s14))
        .border_b(px(t.size.hairline))
        .border_color(ui::rule())
        .child(top)
        .child(
            // Many pills take at most three lines, then scroll, so the
            // text under them stays in reach.
            ui::text(
                div()
                    .id("reader-given")
                    .mt(px(t.space.s6))
                    .max_h(px(3. * t.size.chip + 2. * t.space.s6))
                    .scrolls_y()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(t.space.s6))
                    .text_color(c.muted),
                &t.text.body,
            )
            .child(side.given.w_full()),
        );
    let body = div()
        .id("reader-side")
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .scrolls_when(!fills)
        .px(px(t.space.s28))
        .pt(px(t.space.s18))
        .pb(px(t.space.s28))
        .children(side.lead.map(|lead| div().mb(px(t.space.s18)).child(lead)))
        .child(content)
        .children(foot.map(|foot| {
            ui::text(
                div()
                    .mt(px(t.space.s24))
                    .pt(px(t.space.s14))
                    .border_t(px(t.size.hairline))
                    .border_color(ui::rule())
                    .text_color(c.muted),
                &t.text.status,
            )
            .child(foot)
        }));
    div()
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .child(head)
        .child(body)
        .into_any_element()
}
