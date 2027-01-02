//! The bar that finds text, over a terminal's output and above a Document's page or a
//! file open in Code.
//! Who looks for the text, and when, is its owner's.

use super::{
    components as ui,
    design::{colors, tokens, with_lifted},
    held,
    name::NameField,
    views::peer_rows::hinted,
};
use crate::view::find::Step;
use gpui::{
    Context, Entity, KeyDownEvent, MouseButton, MouseDownEvent, Stateful, Window, div, prelude::*,
    px,
};

pub(super) struct FindBar {
    pub id: &'static str,
    /// What the empty field says.
    pub hint: &'static str,
    /// Where Shift+Enter leads. Enter alone is the field's own event.
    pub shift_enter: Step,
    /// What the search came to, in words.
    pub said: Option<String>,
    /// Whether there is another place to go to.
    pub several: bool,
}

/// The field a bar is typed into. Not a search field, which drops the blanks of
/// other kinds that copied text can have.
pub(super) fn field<V: 'static>(window: &mut Window, cx: &mut Context<V>) -> Entity<NameField> {
    cx.new(|cx| {
        NameField::new("", window, cx)
            .without_cancel_on_blur()
            .without_frame()
    })
}

/// The keys go into the open bar's `field` again, and what is typed replaces it.
pub(super) fn focus_again<V>(field: &Entity<NameField>, window: &mut Window, cx: &mut Context<V>) {
    field.update(cx, |field, cx| {
        field.select_all(cx);
        window.focus(&field.focus, cx);
    });
}

/// An open `bar` in a row of its own: over the text it would hide a place in the first
/// lines.
pub(super) fn row(bar: Stateful<gpui::Div>) -> gpui::Div {
    let t = tokens();
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(t.space.s12))
        .py(px(t.space.s4))
        .flex()
        .justify_end()
        .bg(colors().surface)
        .child(bar)
}

impl FindBar {
    pub fn draw<V: 'static>(
        self,
        field: &Entity<NameField>,
        window: &Window,
        cx: &mut Context<V>,
        find: fn(&mut V, Step, &mut Context<V>),
        close: fn(&mut V, &mut Window, &mut Context<V>),
    ) -> Stateful<gpui::Div> {
        let t = tokens();
        let Self {
            id,
            hint,
            shift_enter,
            said,
            several,
        } = self;
        let focus = field.read(cx).focus.clone();
        let focused = focus.is_focused(window);
        let typed = field.clone();
        let step =
            |id: &'static str, icon, label: &'static str, step: Step, cx: &mut Context<V>| {
                ui::icon_button_if(several, id, icon)
                    .debug_selector(move || id.into())
                    .aria_label(label)
                    .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(label)).into())
                    .on_click(cx.listener(move |owner, _, _, cx| find(owner, step, cx)))
            };
        with_lifted(|| {
            ui::menu()
                .id(id)
                .debug_selector(move || id.into())
                .occlude()
                .flex_row()
                .items_center()
                .gap(px(t.space.s4))
                .w(px(t.size.popover_min_width * 2.0))
                .min_w_0()
                // Wherever it is pressed, the field has the keys. Only this
                // button chooses the pane too.
                .on_any_mouse_down(move |event: &MouseDownEvent, window, cx| {
                    if event.button == MouseButton::Left {
                        window.focus(&focus, cx);
                    }
                    cx.stop_propagation();
                })
                .on_key_down(cx.listener(move |owner, event: &KeyDownEvent, _, cx| {
                    if held::is_held(event) || typed.read(cx).composing() {
                        return;
                    }
                    let key = &event.keystroke;
                    let step = match key.key.as_str() {
                        "up" => Step::Above,
                        "down" => Step::Below,
                        "enter" if key.modifiers.shift => shift_enter,
                        _ => return,
                    };
                    find(owner, step, cx);
                    cx.stop_propagation();
                }))
                .child(
                    ui::field_frame(focused)
                        .flex_1()
                        .min_w_0()
                        .child(ui::icon("search", t.size.icon, colors().muted))
                        .child(hinted(field, hint, cx))
                        .children(said.map(|said| div().flex_shrink_0().child(said))),
                )
                .child(step(
                    "find-above",
                    "chevron-up",
                    "Previous",
                    Step::Above,
                    cx,
                ))
                .child(step("find-below", "chevron-down", "Next", Step::Below, cx))
                .child(
                    ui::icon_button("find-close", "x")
                        .debug_selector(|| "find-close".into())
                        .aria_label("Close")
                        .on_click(cx.listener(move |owner, _, window, cx| {
                            close(owner, window, cx);
                        })),
                )
        })
    }
}
