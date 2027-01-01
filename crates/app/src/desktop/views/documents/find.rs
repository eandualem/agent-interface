//! The bar above an open Document that finds text in its page. The page itself
//! looks for it: see `Surface::find`.

use gpui::{Context, Entity, Subscription, Task, Window, div, prelude::*, px};

use super::ViewPane;
use crate::{
    desktop::{
        GiveKeysBack,
        design::{colors, tokens},
        find_bar::{self, FindBar},
        name::{NameEvent, NameField},
    },
    view::find::Step,
};

pub(super) struct Bar {
    field: Entity<NameField>,
    /// The page it was opened over. It goes with that page.
    generation: u64,
    /// Whether the text stands in the page, once the page has answered.
    found: Option<bool>,
    search: Option<Task<()>>,
    /// What a hidden page could not be asked.
    missed: Option<Step>,
    _events: Subscription,
}

#[cfg(test)]
impl Bar {
    pub fn found(&self) -> Option<bool> {
        self.found
    }
}

/// The bar, while the page it was opened over is still there.
fn bar(pane: &ViewPane) -> Option<&Bar> {
    let generation = pane.documents.surface.borrow().page_generation();
    let bar = pane.documents.find.as_ref();
    bar.filter(|bar| bar.generation == generation)
}

/// Open the bar over the Document shown, or give it the keys again. Whether there
/// is a page to look in.
pub(in crate::desktop::views) fn open(
    pane: &mut ViewPane,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> bool {
    if !super::in_front(pane, cx) || !pane.documents.surface.borrow().figures_live() {
        return false;
    }
    pane.close_bar_menu(cx);
    // Chat over the page would lie over the bar too.
    if let Some(chat) = pane.conversation.clone()
        && chat.read(cx).panel_is_open()
        && chat.read(cx).covers()
    {
        // Closed with the keys, it gives them back, but only after the bar has taken them.
        window.blur(cx);
        chat.update(cx, |chat, cx| chat.toggle(window, cx));
    }
    if let Some(bar) = bar(pane) {
        find_bar::focus_again(&bar.field, window, cx);
    } else {
        let field = find_bar::field(window, cx);
        let events =
            cx.subscribe_in(
                &field,
                window,
                |pane, _, event: &NameEvent, window, cx| match event {
                    NameEvent::Changed(_) => find(pane, Step::Here, cx),
                    NameEvent::Save => find(pane, Step::Below, cx),
                    NameEvent::Cancel => close(pane, window, cx),
                },
            );
        pane.documents.find = Some(Bar {
            field,
            generation: pane.documents.surface.borrow().page_generation(),
            found: None,
            search: None,
            missed: None,
            _events: events,
        });
    }
    pane.focus_native();
    cx.notify();
    true
}

/// Whether what is typed goes into the bar.
pub(in crate::desktop::views) fn has_keys(
    pane: &ViewPane,
    window: &Window,
    cx: &gpui::App,
) -> bool {
    bar(pane).is_some_and(|bar| bar.field.read(cx).focus.is_focused(window))
}

/// Chat lies over the page, and over the bar with it: a pane made narrow with both open.
/// What is typed goes where it is seen.
pub(super) fn leave_to_chat(pane: &ViewPane, window: &mut Window, cx: &mut Context<ViewPane>) {
    if has_keys(pane, window, cx)
        && let Some(chat) = pane.conversation.clone()
        && chat.read(cx).panel_is_open()
    {
        chat.update(cx, |chat, cx| chat.take_keys(window, cx));
    }
}

/// The page is there. What was typed before then got no answer. What it was not asked
/// while it was hidden waits until it is in sight.
pub(super) fn page_loaded(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    if bar(pane).is_some_and(|bar| bar.missed.is_none() && !bar.field.read(cx).value().is_empty()) {
        find(pane, Step::Here, cx);
    }
}

/// The page is in sight again.
pub(super) fn page_shown(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    if let Some(step) = bar(pane).and_then(|bar| bar.missed) {
        find(pane, step, cx);
    }
}

/// Close the bar if it is open: the reader's own Escape.
pub(in crate::desktop::views) fn escape(
    pane: &mut ViewPane,
    window: &mut Window,
    cx: &mut Context<ViewPane>,
) -> bool {
    let open = bar(pane).is_some();
    if open {
        close(pane, window, cx);
    }
    open
}

/// The place found stays in sight, and selected.
fn close(pane: &mut ViewPane, window: &mut Window, cx: &mut Context<ViewPane>) {
    pane.documents.find = None;
    window.dispatch_action(Box::new(GiveKeysBack), cx);
    cx.notify();
}

/// The page answers in the order it is asked, so only the last answer counts.
fn find(pane: &mut ViewPane, step: Step, cx: &mut Context<ViewPane>) {
    let Some(text) = bar(pane).map(|bar| bar.field.read(cx).value().to_owned()) else {
        return;
    };
    let answer = pane.documents.surface.borrow().find(&text, step);
    let Some(bar) = &mut pane.documents.find else {
        return;
    };
    // Another text is looked for from here, whatever step came after it.
    let here = bar.missed == Some(Step::Here);
    bar.missed = answer
        .is_none()
        .then_some(if here { Step::Here } else { step });
    if answer.is_none() {
        bar.found = None;
        cx.notify();
    }
    bar.search = answer.map(|answer| {
        cx.spawn(async move |pane, cx| {
            let Ok(answer) = answer.await else {
                return;
            };
            let _ = pane.update(cx, |pane, cx| {
                if let Some(bar) = &mut pane.documents.find {
                    bar.found = (!text.is_empty()).then(|| answer.trim() == "true");
                    cx.notify();
                }
            });
        })
    });
}

/// The bar, in a row of its own: over the page it would hide a place in the first lines.
pub(super) fn row(
    pane: &ViewPane,
    window: &Window,
    cx: &mut Context<ViewPane>,
) -> Option<gpui::Div> {
    let bar = bar(pane)?;
    let t = tokens();
    let look = FindBar {
        id: "find-in-document",
        hint: "Find in Document",
        shift_enter: Step::Above,
        said: (bar.found == Some(false)).then(|| "Not found".to_owned()),
        several: bar.found == Some(true),
    };
    Some(
        div()
            .w_full()
            .flex_shrink_0()
            .px(px(t.space.s12))
            .py(px(t.space.s4))
            .flex()
            .justify_end()
            .bg(colors().surface)
            .child(look.draw(&bar.field, window, cx, find, close)),
    )
}
