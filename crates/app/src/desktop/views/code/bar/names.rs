//! What the bar names while the files column does not: the worktree and the open
//! file. A click on the first lists the worktrees, where there are others, and one
//! on the second the changed files.

use gpui::{Context, Div, SharedString, div, prelude::*, px};

use super::menu::Which;
use crate::desktop::{
    components as ui,
    design::{TextStyle, colors, tokens},
    views::{
        code::{
            Code,
            files::{FILE_ROW_HEIGHT, Words, visible_window},
            open::Opened,
        },
        reader_bar::{self, Names},
    },
};

/// The most that the worktree's name has, and the least that it has as a button:
/// enough for its chevron and a few letters.
const WORKTREE: f32 = 240.0;
const LEAST: f32 = 48.0;

const WORKTREE_MENU: &str = "code-worktree-menu";
const FILE_MENU: &str = "code-file-menu";

/// A name that is cut where there is no room for it, all of it in its tip.
fn name(
    id: &'static str,
    words: impl Into<SharedString>,
    tip: impl Into<SharedString>,
    style: &TextStyle,
) -> gpui::Stateful<Div> {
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

impl Code {
    /// The names, unless the column stands beside the code. In a narrow pane the
    /// repository's goes, but where it has one worktree: `main` alone would say
    /// nothing. While the column lies over the code it lists both itself.
    pub(in crate::desktop::views) fn bar_names(
        &self,
        room: &reader_bar::Room,
        cx: &mut Context<Self>,
    ) -> Option<Names> {
        let is_over = self.has_files_over();
        if self.shows_files() && !is_over {
            return None;
        }
        let (t, c) = (tokens(), colors());
        let (_, worktree) = self.opened(cx)?;
        let open = self.open.as_ref()?;
        let (slim, has_others) = (self.width.slim(), has_others(open));
        let with_title = !slim || !has_others;

        let shown = (!slim || has_others).then(|| {
            let shown = name(
                "code-worktree-name",
                worktree.clone(),
                worktree,
                &t.text.status,
            );
            shown.text_color(if has_others { c.text_2 } else { c.muted })
        });
        // As far in as the letters of a button.
        let plain =
            |shown: gpui::Stateful<Div>| div().flex().min_w_0().pl(px(t.space.s4)).child(shown);
        let worktree = shown.map(|shown| {
            let worktree = if has_others && !is_over {
                self.worktree_button(open, shown, room, cx).min_w(px(LEAST))
            } else {
                plain(shown)
            };
            // Over the code the column names the file, and it is alone.
            worktree.when(!is_over, |el| el.max_w(px(WORKTREE)))
        });
        let file = open.file.as_ref().filter(|_| !is_over).map(|path| {
            let short = path.rsplit('/').next().unwrap_or_default().to_owned();
            let shown = name("reader-file", short, path.clone(), &t.text.status).text_color(c.text);
            if open.has_steps() {
                self.file_button(open, shown, room, cx)
            } else {
                plain(shown)
            }
        });
        Some(Names {
            with_title,
            worktree,
            file,
        })
    }

    /// Whether the worktree's name is a button.
    pub(super) fn has_worktree_button(&self) -> bool {
        !self.shows_files() && self.open.as_ref().is_some_and(has_others)
    }

    /// Whether the file's name is a button.
    pub(super) fn has_file_button(&self) -> bool {
        let lists_changes = |open: &Opened| open.file.is_some() && open.has_steps();
        !self.shows_files() && self.open.as_ref().is_some_and(lists_changes)
    }

    /// The worktree's name with the menu of all of them.
    fn worktree_button(
        &self,
        open: &Opened,
        shown: impl IntoElement,
        room: &reader_bar::Room,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = tokens();
        let branch =
            (!self.width.slim()).then(|| ui::icon("git-branch", t.size.icon - 2.0, colors().muted));
        let button = button("code-worktree", "Worktrees")
            .children(branch)
            .child(shown)
            .child(chevron());
        let menu = |cx: &mut Context<Self>| {
            let tops = &open.worktree_order.tops;
            let at = tops.iter().position(|top| *top == open.top);
            let scroll = self.menu.beginning_at(at, tops.len(), room);
            let rows: Vec<_> = tops
                .iter()
                .filter_map(|top| self.worktree_row(open, top, Words::Plain, cx))
                .collect();
            reader_bar::name_menu(WORKTREE_MENU, t.size.list_side, room)
                .track_scroll(scroll)
                .children(rows)
        };
        self.with_menu(Which::Worktree, button, menu, cx)
            .map(ui::keep_double_click)
    }

    /// The file's name with its counts, and the menu of the changed files.
    fn file_button(
        &self,
        open: &Opened,
        shown: impl IntoElement,
        room: &reader_bar::Room,
        cx: &mut Context<Self>,
    ) -> Div {
        let rows = open.read.as_ref().map(|read| read.rows.as_slice());
        let rows = rows.unwrap_or_default();
        let at = rows
            .iter()
            .position(|row| Some(&row.path) == open.file.as_ref());
        // A narrow bar has no room for them.
        let counts = at.filter(|_| !self.width.slim());
        let counts = counts.and_then(|at| rows[at].counts());
        let counts = counts.and_then(|counts| Words::Plain.counts(self, counts, cx));
        let button = button("code-file", "Changed files")
            .child(shown)
            .children(counts.map(|el| el.debug_selector(|| "code-file-counts".into())))
            .child(chevron());
        let menu = |cx: &mut Context<Self>| {
            let scroll = self.menu.beginning_at(at, rows.len(), room);
            // There can be thousands, and only those in sight are drawn.
            let (down, height) = (f32::from(scroll.offset().y), room.menu_height());
            let shown = visible_window(rows.len(), down, height);
            let space = |rows: usize| {
                let height = rows as f32 * FILE_ROW_HEIGHT;
                (rows > 0).then(|| div().flex_shrink_0().h(px(height)))
            };
            let (above, below) = (space(shown.start), space(rows.len() - shown.end));
            let shown: Vec<_> = shown
                .map(|at| self.changed_file_row(open, at, &rows[at], Words::Plain, cx))
                .collect();
            reader_bar::name_menu(FILE_MENU, tokens().size.list_side, room)
                .track_scroll(scroll)
                .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
                .children(above)
                .children(shown)
                .children(below)
        };
        self.with_menu(Which::File, button, menu, cx)
            .min_w_0()
            .map(ui::keep_double_click)
    }
}

/// A name that is a button. The name gives way in it, not what is beside that.
fn button(id: &'static str, label: &'static str) -> gpui::Stateful<Div> {
    let t = tokens();
    div()
        .id(id)
        .debug_selector(move || id.into())
        .flex()
        .min_w_0()
        .items_center()
        .gap(px(t.space.s2))
        .h(px(t.size.reader_control))
        .px(px(t.space.s4))
        .rounded(px(t.radius.icon_button))
        .cursor_pointer()
        .hover(|el| el.bg(ui::wash(false)))
        .role(gpui::accesskit::Role::Button)
        .aria_label(label)
}

fn chevron() -> gpui::Svg {
    ui::icon("chevron-down", tokens().size.icon - 2.0, colors().muted)
}

fn has_others(open: &Opened) -> bool {
    open.worktree_order.tops.len() > 1
}
