//! The one bar over an opened document or sheet: the way back to its list,
//! its title and writer, then its own controls at the end. In a pane
//! narrower than the lists' slim width the way back is its arrow alone and
//! the writer goes, so the title keeps its room, and an open file its name.

use crate::desktop::components::Scrolling as _;
use std::{cell::Cell, rc::Rc};

use gpui::{AnyElement, Context, Entity, SharedString, canvas, div, prelude::*, px};

use super::{Shown, ViewPane, listing, reports};
use crate::desktop::{
    components as ui,
    design::{TextStyle, colors, tokens},
};

/// What an opened document or sheet puts in its bar.
pub(super) struct Reader {
    pub title: String,
    pub writer: String,
    /// What stands in place of the writer in a repository, while no list beside it
    /// names the worktree and the open file.
    pub names: Option<Names>,
    /// Its controls, at the bar's end.
    pub controls: gpui::Div,
}

/// The names in the bar over a repository. They have what the buttons leave them,
/// so that these stay in the bar at any width.
pub(super) struct Names {
    /// The title comes before them.
    pub with_title: bool,
    pub worktree: Option<gpui::Div>,
    pub file: Option<gpui::Div>,
}

/// How much more readily each of the names shrinks than the next: the title down to
/// nothing, then the worktree, then the file. So much that the next loses less than
/// an `f32` can tell, as a name a hair too narrow for its letters is cut.
const GIVES_WAY: f32 = 1e12;

/// The room under the bar, as last drawn, so that a menu from the bar ends
/// above the pane's foot and stays between its sides.
#[derive(Clone, Default)]
pub(super) struct Room(Rc<Measured>);

#[derive(Default)]
struct Measured {
    height: Cell<f32>,
    /// The pane's left and right edges in the window.
    across: Cell<(f32, f32)>,
    /// The menu open from the bar, by its ID, and where its button ends in
    /// the window.
    button: Cell<Option<(&'static str, f32)>>,
    /// The outer rectangle of the bar menu prepainted this frame, taken when
    /// the document page paints to cut it out of the page.
    menu: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    /// The outer rectangle of an open covering conversation prepainted this
    /// frame, united with `menu` when the document page paints to cut it out.
    chat: Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
}

impl Room {
    /// How wide the menu `id`, `width` wide when there is room, is, and how
    /// far right of its button's end it moves, so that it stays in the pane:
    /// at most the pane less a margin each side, and never past its left.
    pub(super) fn fit(&self, id: &'static str, width: f32) -> (f32, f32) {
        let margin = tokens().space.s8;
        let (left, right) = self.0.across.get();
        if right <= left {
            return (width, 0.0);
        }
        let width = width.min(right - left - 2.0 * margin).max(0.0);
        let Some((_, end)) = self.0.button.get().filter(|(open, _)| *open == id) else {
            return (width, 0.0);
        };
        let shift = (left + margin - (end - width))
            .max(0.0)
            .min((right - margin - end).max(0.0));
        (width, shift)
    }

    /// The same for a menu that hangs from the left edge of its button: how wide it
    /// is at least and at most, and how far left of that edge it moves, only as far
    /// as its least width asks for. Beyond that it has the room up to the pane's
    /// right side.
    fn fit_left(&self, id: &'static str, least: f32, most: f32) -> (f32, f32, f32) {
        let margin = tokens().space.s8;
        let (left, right) = self.0.across.get();
        if right <= left {
            return (least, most, 0.0);
        }
        let room = (right - left - 2.0 * margin).max(0.0);
        let least = least.min(room);
        let Some((_, start)) = self.0.button.get().filter(|(open, _)| *open == id) else {
            return (least, most.min(room), 0.0);
        };
        let shift = (start + least - (right - margin))
            .max(0.0)
            .min((start - left - margin).max(0.0));
        let most = most.min(right - margin - (start - shift)).max(least);
        (least, most, shift)
    }

    /// Whether the menu `id` was opened last and it is known where its button is, so
    /// that it is kept in the pane.
    pub(super) fn knows(&self, id: &'static str) -> bool {
        self.0.button.get().is_some_and(|(open, _)| open == id)
    }

    /// The pane's width as last drawn; nothing before its first draw.
    pub(super) fn across(&self) -> Option<f32> {
        let (left, right) = self.0.across.get();
        (right > left).then_some(right - left)
    }

    /// Slot holding the open bar menu's outer rectangle for the current frame.
    pub(super) fn menu(&self) -> Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>> {
        self.0.menu.clone()
    }

    /// Slot holding an open covering conversation's outer rectangle for the
    /// current frame.
    pub(super) fn chat(&self) -> Rc<Cell<Option<gpui::Bounds<gpui::Pixels>>>> {
        self.0.chat.clone()
    }

    /// Records the outer bounds of a non-scrolling, borderless bar popover
    /// during prepaint so the page under it cuts that rectangle out.
    pub(super) fn measure_menu(&self) -> impl IntoElement + use<> {
        let menu = self.0.menu.clone();
        canvas(move |bounds, _, _| menu.set(Some(bounds)), |_, (), _, _| {})
            .absolute()
            .inset_0()
    }

    /// A point at the top of the menu `id`, `shift` right of the edge of its
    /// button that it hangs from: records where that is, and draws again when
    /// it moved. It has no size, so among the menu's rows it never makes
    /// the menu scroll.
    pub(super) fn watch(&self, id: &'static str, shift: f32) -> impl IntoElement + use<> {
        let measured = self.0.clone();
        canvas(
            move |bounds, window, _| {
                let end = f32::from(bounds.right()) - shift;
                let moved = measured
                    .button
                    .get()
                    .is_none_or(|(open, was)| open != id || (was - end).abs() >= 1.0);
                if moved {
                    measured.button.set(Some((id, end)));
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .right_0()
        .w_0()
        .h_0()
    }

    /// The tallest a menu from the bar may be: the room under the bar less a
    /// margin, at most `bar_menu_max`; a taller one scrolls.
    pub(super) fn menu_height(&self) -> f32 {
        let t = tokens();
        let room = self.0.height.get();
        if room <= 0.0 {
            return t.size.bar_menu_max;
        }
        (room - 2.0 * t.space.s8).clamp(t.size.row, t.size.bar_menu_max)
    }

    /// Records the height and sides it is drawn at, laid over the room
    /// under the bar, and redraws `owner` on the next frame when they changed.
    fn measure(&self, owner: &Entity<ViewPane>) -> impl IntoElement {
        let measured = self.0.clone();
        let owner = owner.downgrade();
        canvas(
            move |bounds, window, _| {
                let height = f32::from(bounds.size.height);
                let across = (f32::from(bounds.left()), f32::from(bounds.right()));
                let (was, sides) = (measured.height.get(), measured.across.get());
                if (was - height).abs() >= 1.0
                    || (sides.0 - across.0).abs() >= 1.0
                    || (sides.1 - across.1).abs() >= 1.0
                {
                    measured.height.set(height);
                    if sides != across {
                        // The buttons are elsewhere now.
                        measured.button.set(None);
                    }
                    measured.across.set(across);
                    let owner = owner.clone();
                    window.on_next_frame(move |_, cx| {
                        let _ = owner.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }
}

/// A name in the bar that is cut where there is no room for it, all of it in its
/// tip.
pub(super) fn name(
    id: &'static str,
    words: impl Into<SharedString>,
    tip: impl Into<SharedString>,
    style: &TextStyle,
) -> gpui::Stateful<gpui::Div> {
    let tip = tip.into();
    ui::text(
        div()
            .id(id)
            .debug_selector(move || id.into())
            .min_w_0()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap(),
        style,
    )
    .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into())
    .child(words.into())
}

/// Whether the pane is too narrow for the bar's full form.
pub(super) fn narrow(pane: &ViewPane) -> bool {
    pane.reports.width.slim()
}

/// The bar, then `content` under it. A quick view keeps its own header.
pub(super) fn frame(
    pane: &ViewPane,
    reader: Reader,
    content: impl IntoElement,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    if pane.quick {
        return reports::column_bar_frame(pane, reader.controls, content, cx);
    }
    let (t, c) = (tokens(), colors());
    let narrow = narrow(pane);
    let title = SharedString::from(reader.title);
    let title = name("reader-title", title.clone(), title, &t.text.reader_title).text_color(c.text);
    let writer = (!narrow).then(|| {
        let writer = SharedString::from(reader.writer);
        name("reader-writer", writer.clone(), writer, &t.text.status)
            .ml(px(t.space.s4))
            .text_color(c.muted)
    });
    let bar = div()
        .debug_selector(|| "reader-bar".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.size.reader_gap))
        .h(px(t.size.quick_header))
        .px(px(t.space.s10))
        .border_b(px(t.size.hairline))
        .border_color(ui::rule())
        .whitespace_nowrap()
        .child(ui::keep_double_click(back(pane, narrow, cx)))
        .map(|bar| match reader.names {
            Some(names) => bar.child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .items_center()
                    .gap(px(t.size.reader_gap))
                    .when(names.with_title, |el| {
                        el.child(title.flex_shrink(GIVES_WAY * GIVES_WAY))
                    })
                    .children(names.worktree.map(|name| name.flex_shrink(GIVES_WAY)))
                    .children(names.file),
            ),
            // The title gives way before the writer, as it does before the names.
            None => bar
                .child(title.flex_shrink(GIVES_WAY))
                .children(writer)
                .child(div().flex_1()),
        })
        .child(ui::keep_double_click(reader.controls.flex_shrink_0()));
    div()
        .relative()
        .size_full()
        .flex()
        .flex_col()
        .child(listing::measure(&pane.reports.width, &cx.entity()))
        .child(bar)
        .child(
            div()
                .relative()
                .w_full()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(pane.documents.room.measure(&cx.entity()))
                .child(content),
        )
        .into_any_element()
}

/// Back to the list or Document that the document, sheet, repository or video
/// was opened from: its arrow and name, then a rule; its arrow alone when `narrow`.
fn back(pane: &ViewPane, narrow: bool, cx: &mut Context<ViewPane>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let list = match pane.shown {
        Shown::Sheets => "Sheets",
        Shown::Code => "Code",
        Shown::Videos => "Videos",
        _ if pane.videos_shown(cx).is_some() => "Document",
        Shown::Records | Shown::Plans | Shown::Interactions | Shown::Reviews => "Documents",
    };
    let button = div()
        .id("reader-back")
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(px(t.space.s4))
        .h(px(if narrow {
            t.size.reader_control
        } else {
            t.size.reader_back
        }))
        .rounded(px(if narrow {
            t.radius.icon_button
        } else {
            t.radius.tab
        }))
        .cursor_pointer()
        .text_color(c.muted)
        .hover(|el| el.bg(ui::wash(false)))
        .debug_selector(|| "reader-back".into())
        .child(ui::icon("chevron-left", t.size.icon + 1.0, c.muted))
        .on_click(cx.listener(|pane, _, window, cx| match pane.shown {
            Shown::Sheets => {
                if let Some(sheets) = pane.sheets.clone() {
                    sheets.update(cx, |s, cx| {
                        s.focus(window, cx);
                        s.back(cx);
                    });
                }
            }
            Shown::Code => {
                if let Some(code) = pane.code.clone() {
                    code.update(cx, |c, cx| {
                        c.focus(window, cx);
                        c.back(cx);
                    });
                }
            }
            Shown::Videos
            | Shown::Records
            | Shown::Plans
            | Shown::Interactions
            | Shown::Reviews => match pane.videos_shown(cx) {
                Some(videos) => videos.update(cx, |videos, cx| videos.back(window, cx)),
                None => pane.leave_reader(cx),
            },
        }));
    let button = if narrow {
        button
            .w(px(t.size.reader_control))
            .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(list)).into())
    } else {
        button
            .pl(px(t.space.s6))
            .pr(px(t.space.s10))
            .child(ui::text(div(), &t.text.row).child(list))
    };
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .child(button)
        .when(!narrow, |el| {
            el.child(
                div()
                    .flex_shrink_0()
                    .w(px(t.size.hairline))
                    .h(px(t.space.s16))
                    .ml(px(t.size.reader_gap))
                    .mr(px(t.space.s6))
                    .bg(ui::rule_strong()),
            )
        })
}

/// The row the reader puts its controls in, at the bar's end: one line,
/// `reader_gap` apart.
pub(super) fn controls() -> gpui::Div {
    div()
        .ml_auto()
        .flex()
        .items_center()
        .gap(px(tokens().size.reader_gap))
}

/// "Show the newest", over an earlier version than the newest.
pub(super) fn newest_pill(id: &'static str) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.size.action))
            .px(px(t.space.s10))
            .rounded(px(t.radius.tab))
            .bg(c.accent_soft)
            .text_color(c.accent_text)
            .cursor_pointer()
            .debug_selector(move || id.into()),
        &t.text.status,
    )
    .font_weight(t.text.row_selected.weight())
    .child("Show the newest")
}

/// How many parts changed since an earlier revision was read, going to the
/// next of them.
pub(super) fn changed_pill(id: &'static str, count: usize) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s4))
            .h(px(t.size.action))
            .pl(px(t.space.s8))
            .pr(px(t.space.s10))
            .rounded(px(t.radius.tab))
            .bg(c.accent_soft)
            .text_color(c.accent_text)
            .cursor_pointer()
            .debug_selector(move || id.into()),
        &t.text.status,
    )
    .font_weight(t.text.row_selected.weight())
    .child(ui::icon("chevron-down", t.size.icon - 2.0, c.accent_text))
    .child(format!("{count} changed"))
}

/// The version being read, by when it was kept, opening the Versions menu.
pub(super) fn version_button(id: &'static str, stamp: String) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.size.reader_gap))
            .h(px(t.size.reader_control))
            .pl(px(t.space.s8))
            .pr(px(t.space.s6))
            .rounded(px(t.radius.tab))
            .cursor_pointer()
            .text_color(c.muted)
            .hover(|el| el.bg(ui::wash(false)))
            .debug_selector(move || id.into()),
        &t.text.body,
    )
    .role(gpui::accesskit::Role::Button)
    .aria_label("Versions")
    .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Versions")).into())
    .child(stamp)
    .child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted))
}

/// The bar's More button, opening what else can be done with what is open.
pub(super) fn more_button(id: &'static str) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(t.size.reader_control))
        .rounded(px(t.radius.icon_button))
        .cursor_pointer()
        .hover(|el| el.bg(ui::wash(false)))
        .debug_selector(move || id.into())
        .role(gpui::accesskit::Role::Button)
        .aria_label("More")
        .tooltip(|_, cx| cx.new(|_| ui::Tip::new("More")).into())
        .child(ui::icon("ellipsis", t.size.icon, c.muted))
}

/// The bar's Headings button over a document, opening its headings.
pub(super) fn headings_button(id: &'static str) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(t.size.reader_control))
        .rounded(px(t.radius.icon_button))
        .cursor_pointer()
        .hover(|el| el.bg(ui::wash(false)))
        .debug_selector(move || id.into())
        .role(gpui::accesskit::Role::Button)
        .aria_label("Headings")
        .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Headings")).into())
        .child(ui::icon("align-left", t.size.icon + 1.0, c.muted))
}

/// A choice in a menu of the bar: its icon, its words, and what it says at
/// its end, if anything.
pub(super) fn menu_row(
    id: impl Into<SharedString>,
    icon: &str,
    words: impl Into<SharedString>,
    end: Option<String>,
) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let id = id.into();
    ui::menu_item(
        id.clone(),
        Some(ui::icon(icon, t.size.icon, c.muted)),
        words,
        None,
    )
    // In a menu at its tallest, rows scroll rather than squash.
    .flex_shrink_0()
    .debug_selector(move || id.to_string())
    .children(
        end.map(|end| {
            ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.status).child(end)
        }),
    )
}

/// The frame of a menu opened from the bar, under its button and at its
/// right edge, `width` wide and at most as tall as the `room` allows,
/// scrolling beyond; in a narrow pane narrower and moved right to stay in it.
pub(super) fn bar_menu(id: &'static str, width: f32, room: &Room) -> ui::Scrolls {
    let (width, shift) = room.fit(id, width);
    let corner = tokens().size.hairline + tokens().size.menu_padding;
    let mark = room.watch(id, shift - corner);
    menu_frame(id, room, |menu, mark_at| {
        let mark = mark_at.right(px(tokens().size.menu_padding)).child(mark);
        // The width fitted, not the popovers' least.
        menu.min_w_0().w(px(width)).right(px(-shift)).child(mark)
    })
}

/// [`bar_menu`] for a button at the start of the bar, at its left edge, as wide as
/// its widest row from `least` to `most`: one that does not draw all its rows gives
/// one width for both, or it would change as it is scrolled. In a narrow pane it is
/// moved left to stay in it. As long as it is not known where the button is it can
/// be past the pane's edge, and does not show yet.
pub(super) fn name_menu(id: &'static str, least: f32, most: f32, room: &Room) -> ui::Scrolls {
    let (least, most, shift) = room.fit_left(id, least, most);
    let corner = tokens().size.hairline + tokens().size.menu_padding;
    let mark = room.watch(id, corner - shift);
    let menu = menu_frame(id, room, |menu, mark_at| {
        let mark = mark_at.left(px(tokens().size.menu_padding)).child(mark);
        let menu = menu.min_w(px(least)).max_w(px(most));
        menu.left(px(-shift)).child(mark)
    });
    menu.when(!room.knows(id), |menu| menu.opacity(0.0))
}

/// What both have in common. `hang` gives it its width and its side, and a place for
/// the mark at the corner of its rows: what lies in its padding would count as
/// something to scroll to.
fn menu_frame(
    id: &'static str,
    room: &Room,
    hang: impl FnOnce(gpui::Div, gpui::Div) -> gpui::Div,
) -> ui::Scrolls {
    let t = tokens();
    let menu = ui::menu()
        .absolute()
        .top(px(t.size.reader_control + t.space.s8))
        .max_h(px(room.menu_height()));
    let mark_at = div().absolute().top(px(t.size.menu_padding));
    hang(menu, mark_at)
        .id(id)
        .debug_selector(move || id.into())
        .scrolls_y()
        .measure(room.menu())
        .occlude()
}

/// A version in the Versions menu: when it was kept and by whom, checked
/// when it is the one shown; `tip` tells it apart from others alike.
pub(super) fn version_row(
    id: SharedString,
    stamp: String,
    writer: String,
    tip: String,
    shown: bool,
) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let tip = SharedString::from(tip);
    div()
        .id(id)
        .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s8))
        .h(px(t.size.row))
        .px(px(t.space.s8))
        .rounded(px(t.radius.menu_item))
        .cursor_pointer()
        .hover(|el| el.bg(ui::wash(true)))
        .child(
            div()
                .flex_shrink_0()
                .w(px(t.size.version_stamp))
                .whitespace_nowrap()
                .text_color(c.text)
                .child(stamp),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_color(c.muted)
                .child(writer),
        )
        .children(shown.then(|| ui::tick(t.size.icon - 1.0)))
}

/// A quiet line at the foot of a bar menu: one that reads more, or says it
/// is reading.
pub(super) fn menu_note(id: &'static str, words: &'static str) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(px(t.size.row))
        .px(px(t.space.s8))
        .rounded(px(t.radius.menu_item))
        .text_color(c.muted)
        .child(words)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ScrollHandle, Window, point, size};

    /// A bar menu of `rows` rows, hanging from a button in the pane.
    struct Bar {
        rows: usize,
        room: Room,
        scroll: ScrollHandle,
    }

    impl Render for Bar {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let rows =
                (0..self.rows).map(|row| menu_row(format!("row-{row}"), "file", "Row", None));
            div().size_full().child(
                div()
                    .absolute()
                    .top_0()
                    .left(px(300.0))
                    .size(px(20.0))
                    .child(
                        bar_menu("menu", 200.0, &self.room)
                            .track_scroll(&self.scroll)
                            .children(rows),
                    ),
            )
        }
    }

    #[gpui::test]
    fn a_bar_menu_scrolls_only_when_its_rows_do_not_fit(cx: &mut gpui::TestAppContext) {
        let (bar, vcx) = cx.add_window_view(|_, _| Bar {
            rows: 3,
            room: Room::default(),
            scroll: ScrollHandle::new(),
        });
        vcx.simulate_resize(size(px(800.0), px(600.0)));
        vcx.run_until_parked();
        let scroll = bar.read_with(vcx, |bar, _| bar.scroll.clone());
        assert_eq!(scroll.max_offset(), point(px(0.0), px(0.0)));
        // The marker still finds where the button ends.
        let button = bar.read_with(vcx, |bar, _| bar.room.0.button.get());
        assert_eq!(button, Some(("menu", 320.0)));

        bar.update(vcx, |bar, cx| {
            bar.rows = 100;
            cx.notify();
        });
        vcx.run_until_parked();
        assert_eq!(scroll.max_offset().x, px(0.0));
        assert!(scroll.max_offset().y > px(0.0));
    }
}
