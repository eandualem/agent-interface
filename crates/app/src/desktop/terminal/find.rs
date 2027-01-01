//! The bar over a terminal that finds text in its output; `view/find.rs` looks
//! for it.

use super::LiveTerminal;
use crate::{
    desktop::{
        GiveKeysBack, components as ui,
        design::{colors, tokens, with_lifted},
        held,
        name::{NameEvent, NameField},
        settings,
        views::peer_rows::hinted,
    },
    view::find::{Found, Step},
};
use gpui::{
    Context, Entity, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Subscription,
    Task, Window, div, prelude::*, px,
};

pub(super) struct Bar {
    field: Entity<NameField>,
    found: Option<Found>,
    /// Whether its answer counted.
    search: Option<Task<bool>>,
    _events: Subscription,
}

/// What a pane's header covers of its terminal while the pointer is in it.
fn header() -> Pixels {
    let over = settings::pane_headers() == settings::PaneHeaders::Hover;
    px(if over { tokens().size.pane_header } else { 0. })
}

impl LiveTerminal {
    /// Open the bar, or give it the keys again, if there is output to look in.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.drawn_view(cx);
        if !view.is_some_and(|view| view.read(cx).has_screen()) {
            return;
        }
        if let Some(bar) = &self.find {
            bar.field.update(cx, |field, cx| {
                field.select_all(cx);
                window.focus(&field.focus, cx);
            });
            return;
        }
        // Not a search field, which drops the blanks of other kinds that copied
        // output can have.
        let field = cx.new(|cx| {
            NameField::new("", window, cx)
                .without_cancel_on_blur()
                .without_frame()
        });
        let events = cx.subscribe_in(
            &field,
            window,
            |terminal, _, event: &NameEvent, window, cx| match event {
                NameEvent::Changed(_) => terminal.find(Step::Here, cx),
                NameEvent::Save => terminal.find(Step::Above, cx),
                NameEvent::Cancel => terminal.close_find(window, cx),
            },
        );
        self.find = Some(Bar {
            field,
            found: None,
            search: None,
            _events: events,
        });
        cx.notify();
    }

    /// What the last search came to, once there is one.
    #[cfg(test)]
    pub fn found(&self) -> Option<Found> {
        self.find.as_ref()?.found
    }

    /// What has the keys while the bar is typed into, if it is open.
    pub fn find_field(&self, cx: &gpui::App) -> Option<FocusHandle> {
        Some(self.find.as_ref()?.field.read(cx).focus.clone())
    }

    /// Whether what is typed goes into the bar.
    pub fn finds(&self, window: &Window, cx: &gpui::App) -> bool {
        let field = self.find_field(cx);
        field.is_some_and(|field| field.is_focused(window))
    }

    /// The place found stays in sight, and selected.
    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        let typed = self.focus_terminal(window, cx);
        match self.drawn_view(cx).cloned() {
            _ if typed => {}
            Some(view) => view.update(cx, |view, cx| view.take_keys(window, cx)),
            None => window.dispatch_action(Box::new(GiveKeysBack), cx),
        }
        cx.notify();
    }

    fn find(&mut self, step: Step, cx: &mut Context<Self>) {
        let view = self.drawn_view(cx).map(Entity::downgrade);
        let (Some(bar), Some(view)) = (&mut self.find, view) else {
            return;
        };
        let text = bar.field.read(cx).value().to_owned();
        let size = &tokens().size;
        let bar_height = size.jump_field + (size.menu_padding + size.hairline) * 2.;
        let covered = header() + px(tokens().space.s8 + bar_height);
        // A step goes on from the place that the one before it leads to, unless the
        // person did something else meanwhile. Another text needs no answer for the
        // last one.
        let pending = |search: &Task<bool>| step != Step::Here && !search.is_ready();
        let before = bar.search.take().filter(pending);
        bar.search = Some(cx.spawn(async move |terminal, cx| {
            if let Some(before) = before
                && !before.await
            {
                return false;
            }
            let Ok(search) = view.update(cx, |view, cx| view.find(&text, step, covered, cx)) else {
                return false;
            };
            let found = search.await;
            let _ = terminal.update(cx, |terminal, cx| {
                if let Some(bar) = &mut terminal.find {
                    bar.found = found;
                    cx.notify();
                }
            });
            found.is_some()
        }));
    }

    /// The bar, at the right of the terminal's top, or of its foot where the
    /// place shown would be under it.
    pub(super) fn find_bar(&self, window: &Window, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let bar = self.find.as_ref()?;
        let t = tokens();
        let focused = self.finds(window, cx);
        let said = bar.found.map(|found| match found.places {
            0 => "Not found".to_owned(),
            places => format!("{} of {places}", found.shown),
        });
        let several = bar.found.is_some_and(|found| found.places > 1);
        let step =
            |id: &'static str, icon, label: &'static str, step: Step, cx: &mut Context<Self>| {
                ui::icon_button_if(several, id, icon)
                    .debug_selector(move || id.into())
                    .aria_label(label)
                    .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(label)).into())
                    .on_click(cx.listener(move |terminal, _, _, cx| terminal.find(step, cx)))
            };
        Some(
            div()
                .absolute()
                .map(|el| match bar.found {
                    Some(found) if found.covered => el.bottom(px(t.space.s8)),
                    _ => el.top(header() + px(t.space.s8)),
                })
                .left(px(t.space.s12))
                .right(px(t.space.s12))
                .flex()
                .justify_end()
                .child(with_lifted(|| {
                    ui::menu()
                        .id("find-in-terminal")
                        .debug_selector(|| "find-in-terminal".into())
                        .occlude()
                        .flex_row()
                        .items_center()
                        .gap(px(t.space.s4))
                        .w(px(t.size.popover_min_width * 2.0))
                        .min_w_0()
                        // Wherever it is pressed, the field has the keys. Only this
                        // button chooses the pane too.
                        .on_any_mouse_down(cx.listener(
                            |terminal, event: &MouseDownEvent, window, cx| {
                                if event.button == MouseButton::Left
                                    && let Some(bar) = &terminal.find
                                {
                                    window.focus(&bar.field.read(cx).focus.clone(), cx);
                                }
                                cx.stop_propagation();
                            },
                        ))
                        .on_key_down(cx.listener(|terminal, event: &KeyDownEvent, _, cx| {
                            let composing = |bar: &Bar| bar.field.read(cx).composing();
                            if held::is_held(event) || terminal.find.as_ref().is_some_and(composing)
                            {
                                return;
                            }
                            let key = &event.keystroke;
                            let step = match key.key.as_str() {
                                "up" => Step::Above,
                                "down" => Step::Below,
                                "enter" if key.modifiers.shift => Step::Below,
                                _ => return,
                            };
                            terminal.find(step, cx);
                            cx.stop_propagation();
                        }))
                        .child(
                            ui::field_frame(focused)
                                .flex_1()
                                .min_w_0()
                                .child(ui::icon("search", t.size.icon, colors().muted))
                                .child(hinted(&bar.field, "Find in terminal", cx))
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
                                .on_click(cx.listener(|terminal, _, window, cx| {
                                    terminal.close_find(window, cx);
                                })),
                        )
                })),
        )
    }
}
