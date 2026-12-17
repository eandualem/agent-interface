//! Usage: each CLI's accounts and the agents on them, on two tabs, plus the
//! token pieces an agent's card shows of its own usage.

use agent_interface_roster::views::Tokens;
use gpui::{AnyElement, Context, Rgba, SharedString, div, prelude::*, px};

use super::{ViewPane, accounts::Tab, count};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// The header, with the Accounts and Agents tabs.
pub(super) fn toolbar(pane: &ViewPane, cx: &mut Context<ViewPane>) -> gpui::Div {
    let mut tabs = ui::segments();
    for tab in Tab::ALL {
        tabs = tabs.child(
            ui::segment(
                SharedString::from(format!("usage-tab-{}", tab.label())),
                tab.label(),
                tab == pane.usage_tab,
            )
            .on_click(cx.listener(move |pane, _, _, cx| pane.show_usage_tab(tab, cx))),
        );
    }
    // Give up the description first, then wrap the tabs as a unit.
    ui::quick_header("Usage")
        .flex_wrap()
        .h_auto()
        .min_h(px(tokens().size.quick_header))
        .py(px(tokens().space.s4))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(pane.usage_tab.line()),
        )
        .when(
            pane.usage_tab == Tab::Accounts
                && pane
                    .accounts
                    .as_ref()
                    .is_some_and(|accounts| accounts.read(cx).can_sign_in()),
            |el| {
                el.child(
                    ui::button("usage-add-account", "Add account", ui::Button::Secondary).on_click(
                        cx.listener(|pane, _, window, cx| {
                            if let Some(accounts) = &pane.accounts {
                                accounts.update(cx, |accounts, cx| {
                                    accounts.add_account(None, window, cx)
                                });
                            }
                        }),
                    ),
                )
            },
        )
        .child(div().flex_shrink_0().child(tabs))
}

fn rank(coverage: &str) -> u8 {
    match coverage {
        "measured" => 0,
        "catching_up" => 1,
        "partial" => 2,
        _ => 3,
    }
}

fn coverage_color(coverage: &str) -> Rgba {
    let c = colors();
    match rank(coverage) {
        0 => c.ok,
        1 => c.accent_text,
        2 => c.attention_text,
        _ => c.muted,
    }
}

/// The four kinds of tokens as a stacked bar, with a legend under it.
pub(super) fn breakdown(totals: Tokens) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let parts = [
        (totals.cache_read, c.info, "cache reads"),
        (totals.input, c.accent, "uncached input"),
        (totals.cache_write, c.violet, "cache writes"),
        (totals.output, c.green, "output"),
    ];
    let mut legend = ui::text(
        div().flex().flex_wrap().gap(px(t.space.s20)),
        &t.text.status,
    );
    for (tokens, color, label) in parts {
        legend = legend.child(ui::legend(color, label, count(tokens)));
    }
    div()
        .flex()
        .flex_col()
        .gap(px(t.space.s10))
        .child(ui::stacked_meter(
            &parts.map(|(tokens, color, _)| (tokens as f32, color)),
        ))
        .child(legend)
}

pub(super) fn coverage(coverage: &str) -> AnyElement {
    let color = coverage_color(coverage);
    div()
        .flex()
        .items_center()
        .gap(px(tokens().space.s6))
        .text_color(color)
        .child(
            div()
                .flex_shrink_0()
                .size(px(tokens().size.dot))
                .rounded_full()
                .bg(color),
        )
        .child(
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .child(coverage.replace('_', " ")),
        )
        .into_any_element()
}
