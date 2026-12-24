//! The rows of an agent's browsers in the agents panel, of every kind.

use agent_interface_roster::profiles::browsers::handover::HandoverState;
use gpui::{AnyElement, Context, Div, SharedString, div, prelude::*, px};

use super::super::{
    Browser,
    agent_groups::BrowserOf,
    browser_view::asker,
    components as ui,
    design::{colors, tokens},
    own_browsers::BrowserRoute,
};

/// The needs-you mark that ends a browser's row while its agent asks.
fn asked_mark() -> Div {
    super::needs_you_mark().debug_selector(|| "browser-asked".into())
}

/// The `symbol` of a browser's row. While its agent asks it gives way to the
/// mark, once the names have: the row of a swarm's member has no room for both
/// in the narrowest panel.
fn row_symbol(symbol: Option<Div>, handover: Option<HandoverState>) -> Option<Div> {
    symbol.map(|symbol| {
        symbol.when(handover == Some(HandoverState::Asked), |el| {
            el.flex_shrink_1().min_w_0().overflow_hidden()
        })
    })
}

/// The row of the signed-in browser `id`, called `name`, that an agent, a
/// member of `swarm` when given, holds on `machine`, another one: it says
/// where to watch it and opens nothing. The browser's name gives way before
/// the machine's, down to half of their place. While its agent asks for the
/// person, the needs-you mark ends the row, and both names give way to it.
pub(super) fn elsewhere_row(
    (id, swarm): (&str, Option<&str>),
    symbol: Option<Div>,
    name: &str,
    machine: &str,
    handover: Option<HandoverState>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    // Both names whole, however little of them the row has room for.
    let tip = SharedString::from(match handover {
        None => format!("Watch {name} in Agent Interface on {machine}"),
        Some(HandoverState::Asked) => {
            format!("Its agent asks you to take over {name}, in Agent Interface on {machine}")
        }
        Some(HandoverState::WithPerson) => format!("You have the window of {name} on {machine}"),
    });
    ui::text(
        div()
            .id(SharedString::from(format!(
                "browser-{}/held/{id}/elsewhere",
                swarm.unwrap_or_default()
            )))
            .debug_selector(|| format!("watch-{id}-on-{machine}"))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .h(px(t.size.row))
            .px(px(t.space.s10))
            .overflow_hidden()
            .whitespace_nowrap(),
        &t.text.row,
    )
    .children(row_symbol(symbol, handover))
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(t.space.s10))
            .child(
                div()
                    .flex_1()
                    .w(gpui::relative(0.5))
                    .text_ellipsis()
                    .text_color(c.text_2)
                    .child(name.to_owned()),
            )
            .child(
                ui::text(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_color(c.muted),
                    &t.text.meta,
                )
                .child(format!("on {machine}")),
            ),
    )
    .children((handover == Some(HandoverState::Asked)).then(asked_mark))
    .tooltip(move |_, cx| {
        let tip = tip.clone();
        cx.new(|_| ui::Tip::new(tip)).into()
    })
    .into_any_element()
}

impl Browser {
    /// The row of the browser `of` `agent`, a member of `swarm` when given,
    /// or of its open page `page`, drawn with `symbol` and `label`. A click
    /// opens it. It ends with where the browser's `handover` to the person
    /// stands, if there is one.
    pub(super) fn browser_row(
        &self,
        (agent, swarm): (&str, Option<&str>),
        page: Option<&str>,
        (of, handover): (&BrowserOf, Option<HandoverState>),
        (symbol, label): (Option<Div>, Option<Div>),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let which = match of {
            BrowserOf::Own(kind) => kind.id().to_owned(),
            BrowserOf::Held(id, _) => format!("held/{id}"),
        };
        let id = format!(
            "browser-{}/{agent}/{which}/{}",
            swarm.unwrap_or_default(),
            page.unwrap_or_default()
        );
        // The name keeps two fifths of the row beside `with you`.
        let label = label.map(|label| {
            label.when(handover == Some(HandoverState::WithPerson), |el| {
                el.min_w(gpui::relative(0.4))
            })
        });
        let row_el = ui::nav_row(id.clone(), false)
            .debug_selector(|| id)
            .children(row_symbol(symbol, handover))
            .children(label)
            .children(handover.map(|state| {
                match state {
                    HandoverState::Asked => asked_mark(),
                    HandoverState::WithPerson => ui::text(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(colors().muted),
                        &tokens().text.meta,
                    )
                    .child("with you"),
                }
            }))
            .when_some(handover, |el, state| {
                let tip = match state {
                    HandoverState::Asked => "Its agent asks you to take over this browser",
                    HandoverState::WithPerson => {
                        "You have this browser's window. Its agent waits to get it back."
                    }
                };
                el.tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip)).into())
            });
        let of = of.clone();
        let (agent_name, page) = (agent.to_owned(), page.map(str::to_owned));
        match self.selected_navigation_origin() {
            Some(origin) => row_el
                .on_click(cx.listener(move |browser, _, window, cx| {
                    // The workspace may have changed since.
                    if !browser.selected_origin_is_current(Some(&origin)) {
                        return;
                    }
                    let kind = match &of {
                        BrowserOf::Own(kind) => *kind,
                        // Opened in the hold listed here.
                        BrowserOf::Held(id, since) => {
                            browser.open_held_browser(id, since, None, page.as_deref(), window, cx);
                            return;
                        }
                    };
                    match browser.browser_route(kind, &agent_name) {
                        Some(BrowserRoute::Recorded) => browser.open_own_browser(
                            kind,
                            &agent_name,
                            None,
                            page.as_deref(),
                            window,
                            cx,
                        ),
                        // A page's row opens only that page.
                        Some(BrowserRoute::Session) if page.is_none() => {
                            // The latest click: a browser still
                            // asked for from here opens no more.
                            let asker = asker(None);
                            *browser.clean_asks.entry(asker).or_default() += 1;
                            browser.open_agent_browser(&agent_name, window, cx)
                        }
                        _ => {}
                    }
                }))
                .into_any_element(),
            None => row_el.into_any_element(),
        }
    }
}
