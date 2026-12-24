//! The rows of an agent's browsers in the agents panel, of every kind.

use gpui::{AnyElement, Context, Div, SharedString, prelude::*};

use super::super::{
    Browser,
    browser_view::{BrowserRoute, asker},
    components as ui,
};

impl Browser {
    /// The row of a browser of `agent`, a member of `swarm` when given, or
    /// of its open page `page`, drawn with `symbol` and `label`: its own
    /// browser, or a signed-in one in the hold `named`, by the browser's ID
    /// and since when. A click opens it.
    pub(super) fn browser_row(
        &self,
        (agent, swarm): (&str, Option<&str>),
        page: Option<&str>,
        named: Option<&(String, String)>,
        (symbol, label): (Option<Div>, Option<Div>),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row_el = ui::nav_row(
            SharedString::from(format!(
                "browser-{}/{agent}/{}{}",
                swarm.unwrap_or_default(),
                page.unwrap_or_default(),
                named
                    .map(|(id, _)| format!("/held/{id}"))
                    .unwrap_or_default()
            )),
            false,
        )
        .children(symbol)
        .children(label);
        // A signed-in browser is opened in the hold listed here.
        let named = named.cloned();
        let (agent_name, page) = (agent.to_owned(), page.map(str::to_owned));
        match self.selected_navigation_origin() {
            Some(origin) => row_el
                .on_click(cx.listener(move |browser, _, window, cx| {
                    // The workspace may have changed since.
                    if !browser.selected_origin_is_current(Some(&origin)) {
                        return;
                    }
                    if let Some((id, since)) = &named {
                        browser.open_held_browser(id, since, None, page.as_deref(), window, cx);
                        return;
                    }
                    match browser.browser_route(&agent_name) {
                        Some(BrowserRoute::Clean) => browser.open_clean_browser(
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
