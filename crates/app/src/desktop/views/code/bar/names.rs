//! What the bar names while the files column does not: the worktree and the open
//! file. Where there are other worktrees, a click on the name lists them.

use gpui::{Context, Div, SharedString, div, prelude::*, px};

use super::menu::Which;
use crate::desktop::{
    components as ui,
    design::{TextStyle, colors, tokens},
    views::{
        code::{Code, files::Words, open::Opened},
        reader_bar::{self, Names},
    },
};

/// The most that the worktree's name has, and the least that it has as a button:
/// enough for its chevron and a few letters.
const WORKTREE: f32 = 240.0;
const LEAST: f32 = 48.0;

const WORKTREE_MENU: &str = "code-worktree-menu";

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
        let worktree = shown.map(|shown| {
            let worktree = if has_others && !is_over {
                self.worktree_button(open, shown, room, cx).min_w(px(LEAST))
            } else {
                div().flex().min_w_0().pl(px(t.space.s4)).child(shown)
            };
            worktree.max_w(px(WORKTREE))
        });
        let file = open.file.as_ref().filter(|_| !is_over).map(|path| {
            let short = path.rsplit('/').next().unwrap_or_default().to_owned();
            name("reader-file", short, path.clone(), &t.text.status)
                .pl(px(t.space.s4))
                .text_color(c.text)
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

    /// The worktree's name with the menu of all of them.
    fn worktree_button(
        &self,
        open: &Opened,
        shown: impl IntoElement,
        room: &reader_bar::Room,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let button = div()
            .id("code-worktree")
            .debug_selector(|| "code-worktree".into())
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
            .aria_label("Worktrees")
            .when(!self.width.slim(), |el| {
                el.child(ui::icon("git-branch", t.size.icon - 2.0, c.muted))
            })
            .child(shown)
            .child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted));
        let menu = |cx: &mut Context<Self>| {
            let tops = open.worktree_order.tops.iter();
            let rows: Vec<_> = tops
                .filter_map(|top| self.worktree_row(open, top, Words::Plain, cx))
                .collect();
            reader_bar::name_menu(WORKTREE_MENU, t.size.list_side, room).children(rows)
        };
        self.with_menu(Which::Worktree, button, menu, cx)
            .map(ui::keep_double_click)
    }
}

fn has_others(open: &Opened) -> bool {
    open.worktree_order.tops.len() > 1
}
