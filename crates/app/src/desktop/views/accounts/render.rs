//! Drawing the Accounts and Agents tabs.
use super::super::selection;
use super::{
    Change, Modelling, Pane, PaneAccount, PaneChoice, PaneUse, Plan, Popup, StrategyTarget, Tab,
    words,
};
use crate::desktop::components::Scrolling as _;
use crate::desktop::{
    components::{self as ui, Button, Tone},
    design::{colors, tokens},
};
use agent_interface_roster::profiles::runtime_accounts::{
    Account, AgentStrategy, Binding, CliStrategy, Coverage, Pool, QuotaState, Selection, Snapshot,
    Strategy, StrategyOrigin, Trigger, ValidTarget,
};
use gpui::{
    AnyElement, Context, Div, IntoElement, Rgba, SharedString, Stateful, Window, div, prelude::*,
    px, relative,
};

impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        if self.geometry.is_some() {
            // A new map per render. An older frame cannot populate this one.
            self.geometry = Some(Default::default());
        }
        for held in self.held.values_mut() {
            held.drawn = held.snapshot.as_ref().map_or(0, |s| s.config_revision);
        }
        self.strategies.drawn = self.strategies.revision;
        if self.visible.get() {
            self.unseen = false;
        }
        let entity = cx.entity().downgrade();
        // A new width draws once more, in the layout it calls for: a view
        // notified while the window draws gets no next frame of its own.
        let tracker = gpui::canvas(
            move |bounds, window, cx| {
                let t = tokens();
                let width = f32::from(bounds.size.width);
                let changed = entity
                    .update(cx, |pane, _| {
                        let min_width = match pane.tab {
                            Tab::Accounts => t.size.accounts_narrow,
                            Tab::Agents => {
                                t.size.accounts_starts * 2.0
                                    + t.size.usage_account
                                    + t.size.usage_used
                                    + 2.0 * t.space.s12
                                    + 2.0 * (t.space.s20 + t.space.s14)
                            }
                        };
                        let narrow = width < min_width;
                        std::mem::replace(&mut pane.narrow, narrow) != narrow
                    })
                    .unwrap_or(false);
                if changed {
                    let entity = entity.clone();
                    window.on_next_frame(move |_, cx| {
                        let _ = entity.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        selection::blocks(self, cx, |cx| self.content(cx))
            .child(tracker)
            .child(selection::events(cx))
            .children(self.sign_in.as_ref().map(|(dialog, _)| dialog.clone()))
    }
}

impl Pane {
    /// The refusal text when it belongs to the account now open, so it
    /// renders in that account's row instead of the top strip.
    fn remove_notice_inline(&self) -> Option<&str> {
        let (machine, account) = self.notice_remove.as_ref()?;
        let shown = self.tab == Tab::Accounts
            && *machine == self.chosen
            && !self.offline(&self.chosen)
            && self.account_opened()
            && self
                .selected_account()
                .is_some_and(|shown| shown.id == *account);
        self.notice.as_deref().filter(|_| shown)
    }

    fn content(&self, cx: &mut Context<Self>) -> Div {
        // What a change came to stays in view when the read after it fails,
        // and a refusal stays beside restarts that failed.
        let top_notice = self
            .notice
            .clone()
            .filter(|_| self.remove_notice_inline().is_none());
        let notice = [top_notice]
            .into_iter()
            .flatten()
            .chain(self.failures.iter().cloned())
            .chain(
                self.untracked
                    .values()
                    .map(|agent| words::restart_untracked(agent)),
            )
            .reduce(|a, b| format!("{a} {b}"));
        let shown = self.shown();
        // The machine is named: with several, the one shown may not be this.
        let error = if shown.unreadable {
            Some(format!(
                "{}.",
                words::unreadable(&self.machine_name(&self.chosen))
            ))
        } else {
            shown.error.clone()
        };
        let strip = match (&notice, &error) {
            // With no accounts to show, the body says why; what a change
            // came to is still said here.
            _ if shown.snapshot.is_none() => notice.clone(),
            (Some(notice), Some(error)) => {
                Some(format!("{notice} {error} Showing the last accounts read."))
            }
            (None, Some(error)) => Some(format!("{error} Showing the last accounts read.")),
            (notice, None) if shown.stale() => {
                let stale = "Agent Interface Core has newer accounts than this read. Changes \
                             wait until they arrive.";
                Some(
                    notice
                        .as_ref()
                        .map_or_else(|| stale.to_owned(), |notice| format!("{notice} {stale}")),
                )
            }
            (notice, None) => notice.clone(),
        };
        // What failed before the profile's home went away stays unread, but its
        // line says why.
        let away = self.agents.away().is_some();
        let body = match self.tab {
            Tab::Accounts => self.accounts_tab(cx),
            Tab::Agents => self.agents_tab(cx),
        };
        div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .children(self.machines.error.map(|message| {
                let retry = div()
                    .id("accounts-retry-machines")
                    .debug_selector(|| "accounts-retry-machines".into())
                    .child("Retry")
                    .on_click(cx.listener(|pane, _, _, cx| pane.read_machines(cx)));
                ui::column_strip(ui::notice("triangle-alert", message, Some(retry)))
            }))
            .children((self.migration.unread && !away).then(|| {
                let retry = div()
                    .id("accounts-retry-migration")
                    .debug_selector(|| "accounts-retry-migration".into())
                    .child("Retry")
                    .on_click(cx.listener(|pane, _, _, cx| pane.read_migration(cx)));
                ui::column_strip(ui::notice(
                    "triangle-alert",
                    words::SIGN_INS_UNREAD,
                    Some(retry),
                ))
            }))
            .children((!self.alerts.list.is_empty()).then(|| self.alerts_strip(cx)))
            .children(
                (self.tab == Tab::Agents && self.strategies.unread && !away).then(|| {
                    let retry = div()
                        .id("accounts-retry-strategies")
                        .debug_selector(|| "accounts-retry-strategies".into())
                        .child("Retry")
                        .on_click(cx.listener(|pane, _, _, cx| pane.read_strategies(cx)));
                    ui::column_strip(ui::notice(
                        "triangle-alert",
                        words::STRATEGIES_UNREAD,
                        Some(retry),
                    ))
                }),
            )
            // At most a third of the pane, scrolling, so many failures
            // together leave the controls in reach.
            .children(strip.map(|text| {
                div()
                    .id("accounts-notice")
                    .debug_selector(|| "accounts-notice".into())
                    .flex_shrink_0()
                    .max_h(relative(0.34))
                    .scrolls_y()
                    .child(ui::column_strip(ui::notice_with(
                        "triangle-alert",
                        selection::text(self, &text, cx),
                        None,
                    )))
            }))
            .child(body)
    }
}

impl Pane {
    /// The alerts that stand, each with Show account where its machine is
    /// listed and Dismiss where Core lets it be dismissed: over both tabs, since they are about every machine. At
    /// most a third of the pane, scrolling.
    fn alerts_strip(&self, cx: &mut Context<Self>) -> crate::desktop::components::Scrolls {
        div()
            .id("accounts-alerts")
            .debug_selector(|| "accounts-alerts".into())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .max_h(relative(0.34))
            .scrolls_y()
            .children(self.alerts.list.iter().map(|alert| {
                let held = self.held_of(&alert.machine_id).snapshot.as_ref();
                let text = words::alert(
                    alert,
                    words::alert_group(alert, held),
                    &self.machine_name(&alert.machine_id),
                    alert.machine_id == self.local(),
                );
                let dismissing = self.alerts.dismissing.contains(&alert.id);
                let dismiss = (alert.dismissible && !dismissing).then(|| {
                    let (id, selector) = (alert.id.clone(), format!("alert-dismiss-{}", alert.id));
                    div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .child("Dismiss")
                        .on_click(
                            cx.listener(move |pane, _, _, cx| pane.dismiss_alert(id.clone(), cx)),
                        )
                });
                let show = self.listed_machine(&alert.machine_id).map(|machine| {
                    let (id, selector) = (
                        alert.account_id.clone(),
                        format!("alert-account-{}", alert.id),
                    );
                    div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .child("Show account")
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.show_account(machine.id.clone(), id.clone(), cx)
                        }))
                });
                let actions = div()
                    .id(SharedString::from(format!("alert-actions-{}", alert.id)))
                    .flex()
                    .gap(px(tokens().space.s14))
                    .children(show)
                    .children(dismiss);
                ui::column_strip(ui::notice_with(
                    "triangle-alert",
                    selection::text(self, &text, cx),
                    Some(actions),
                ))
            }))
    }
}

/// While nothing has been read yet, or a read failed, and why, before
/// anything was.
fn waiting(pane: &Pane, cx: &Context<Pane>, failed: Option<&str>) -> AnyElement {
    let c = colors();
    let (title, body) = match failed {
        Some(why) => ("Accounts unavailable", why.to_owned()),
        None => ("Reading Agent Interface Core…", String::new()),
    };
    div()
        .flex_1()
        .min_h_0()
        .child(ui::empty_state(
            ui::empty_tile("users", c.selected, c.muted),
            title,
            selection::text(pane, &body, cx),
        ))
        .into_any_element()
}

/// A machine whose accounts can't be shown: why, and Try again.
fn trouble(
    pane: &Pane,
    cx: &mut Context<Pane>,
    icon: &str,
    title: String,
    more: Option<(&str, String)>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let (body, meta) = more.unzip();
    div()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .child(ui::empty_state(
            ui::empty_tile(icon, c.selected, c.muted),
            title,
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(t.space.s10))
                .children(body.map(|body| selection::text(pane, body, cx)))
                .children(meta.filter(|meta| !meta.is_empty()).map(|meta| {
                    ui::text(div(), &t.text.meta).child(selection::text(pane, &meta, cx))
                }))
                .child(
                    ui::button("accounts-try-again", "Try again", Button::Secondary)
                        .debug_selector(|| "accounts-try-again".into())
                        .on_click(cx.listener(|pane, _, _, cx| pane.try_again(cx))),
                ),
        ))
        .into_any_element()
}

/// An offline machine's mark: a dash where the attention count would be.
fn offline_mark() -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex_shrink_0()
        .size(px(t.size.icon))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w(px(t.space.s8))
                .h(px(t.space.s2))
                .rounded(px(t.space.s2))
                .bg(c.muted),
        )
}

/// How many accounts on a machine need the person: the attention mark and
/// the number.
fn attention_count(n: u32) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s4))
            .text_color(c.attention_text),
        &t.text.key,
    )
    .child(attention_glyph())
    .child(n.to_string())
}

/// An uppercase heading, such as WHAT IS LEFT.
fn heading(label: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(t.space.s20 + t.space.s2))
            .text_color(c.muted),
        &t.text.label,
    )
    .child(label.into())
}

/// What is left, or a share: a thin bar `width` wide, filled to `fraction`.
fn meter(fraction: f32, color: Rgba, width: f32) -> Div {
    let (t, c) = (tokens(), colors());
    let height = t.space.s4;
    div()
        .flex_shrink_0()
        .w(px(width))
        .h(px(height))
        .rounded(px(height / 2.0))
        .bg(Rgba { a: 0.12, ..c.text })
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(relative(fraction.clamp(0.0, 1.0)))
                .rounded(px(height / 2.0))
                .bg(color),
        )
}

/// An agent pane's account on hover: each window's bar, what is left of
/// it and when it is full again, and under them the limits of some models
/// alone; its words when no window has a figure.
pub(in crate::desktop) struct AccountTip(pub PaneAccount);

impl Render for AccountTip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let account = &self.0;
        if account.uses.is_empty() {
            return ui::over_pages(ui::menu().min_w_0()).child(account.tip.clone());
        }
        let line =
            |used: &PaneUse| {
                let (fill, figure) = if used.low {
                    (c.attention, c.attention_text)
                } else {
                    (c.text_2, c.text)
                };
                div()
                    .h(px(t.size.keycap))
                    .flex()
                    .items_center()
                    .gap(px(t.space.s10))
                    .whitespace_nowrap()
                    .child(
                        div()
                            .w(px(t.size.account_use_name))
                            .flex_shrink_0()
                            .child(used.name),
                    )
                    .child(meter(used.left, fill, 0.0).flex_1())
                    .child(
                        div()
                            .w(px(t.size.account_use_left))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_color(figure)
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(format!("{}%", (used.left * 100.0).round())),
                    )
                    .child(
                        div()
                            .w(px(t.size.account_use_again))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(t.space.s4))
                            .children((!used.again.is_empty()).then(|| {
                                ui::icon("refresh-cw", t.space.s10, c.muted).flex_shrink_0()
                            }))
                            .child(used.again.clone()),
                    )
            };
        ui::over_pages(ui::text(
            ui::menu()
                .w(px(t.size.account_pop))
                .px(px(t.space.s12))
                .py(px(t.space.s10))
                .gap(px(t.size.account_use_gap))
                .text_color(c.muted),
            &t.text.status,
        ))
        .debug_selector(|| "account-tip".into())
        .children(account.uses.iter().map(line))
        .children(account.scoped.iter().map(|said| div().child(said.clone())))
    }
}

/// One of the CLI's accounts in a pane's account menu, by `id`: its name,
/// a bar of what is left with the figure, and a check on the one the agent
/// runs on or moves to; when it is full again on hover.
pub(in crate::desktop) fn pane_choice(id: SharedString, choice: &PaneChoice) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let bar = t.size.account_pick_bar;
    let filled = match choice.left {
        Some(left) => meter(left, c.muted, bar),
        None => track(bar),
    };
    let figure = choice
        .left
        .map(|left| format!("{}%", (left * 100.0).round()));
    let check = choice.on.then(|| ui::tick(t.size.icon));
    let again = choice.again.clone();
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(t.space.s10))
        .h(px(t.size.menu_row))
        .px(px(t.space.s8))
        .rounded(px(t.radius.menu_item))
        .cursor_pointer()
        .hover(|el| el.bg(ui::wash(true)))
        .whitespace_nowrap()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .child(choice.name.clone()),
        )
        .child(filled)
        .child(
            ui::text(
                div()
                    .w(px(t.size.account_pick_left))
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .text_color(c.muted),
                &t.text.status,
            )
            .children(figure),
        )
        .child(
            div()
                .w(px(t.size.icon))
                .flex_shrink_0()
                .flex()
                .children(check),
        )
        .when(!choice.again.is_empty(), |el| {
            el.tooltip(move |_, cx| cx.new(|_| ui::Tip::new(again.clone())).into())
        })
}

/// No reading: a dashed track `width` wide, never an empty bar that would
/// read as 0%.
fn track(width: f32) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex_shrink_0()
        .w(px(width))
        .h(px(t.space.s4))
        .flex()
        .items_center()
        .child(
            div()
                .w_full()
                .h(px(0.0))
                .border_t(px(t.size.hairline))
                .border_dashed()
                .border_color(c.faint),
        )
}

/// A value that opens a menu: its words, then a chevron.
fn select(id: String, label: impl Into<SharedString>, quiet: bool) -> Stateful<Div> {
    let text = div().min_w_0().truncate().child(label.into());
    select_button(id, text, quiet).h(px(tokens().size.icon_button))
}

fn select_button(id: String, text: Div, quiet: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    let selector = id.clone();
    ui::text(
        div()
            .id(SharedString::from(id))
            .debug_selector(move || selector)
            .role(gpui::accesskit::Role::Button)
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(t.space.s4))
            .pl(px(t.space.s8))
            .pr(px(t.space.s6))
            .rounded(px(t.radius.icon_button))
            .text_color(if quiet { c.muted } else { c.text }),
        &t.text.status,
    )
    .child(text)
    .child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted))
}

/// `element` with a tooltip, wrapped where it is long.
fn tipped(element: Stateful<Div>, tip: impl Into<SharedString>) -> Stateful<Div> {
    let tip: SharedString = tip.into();
    element.tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone()).max_width(320.)).into())
}

/// A menu of the view's own under the control that opens it, kept inside
/// the window.
fn dropdown(menu: impl IntoElement) -> impl IntoElement {
    dropdown_from(gpui::Anchor::TopLeft, menu)
}

/// The menu of a control at a line's end: it opens leftward from the
/// control's right edge, so it stays over the view rather than past it.
fn dropdown_at_end(menu: impl IntoElement) -> impl IntoElement {
    dropdown_from(gpui::Anchor::TopRight, menu)
}

fn dropdown_from(corner: gpui::Anchor, menu: impl IntoElement) -> impl IntoElement {
    let t = tokens();
    gpui::deferred(
        div()
            .absolute()
            .top(relative(1.))
            .mt(px(t.space.s4))
            .map(|el| match corner {
                gpui::Anchor::TopRight => el.right_0(),
                _ => el.left_0(),
            })
            .child(
                gpui::anchored()
                    .anchor(corner)
                    .snap_to_window_with_margin(px(t.space.s8))
                    .child(menu),
            ),
    )
    .with_priority(1)
}

impl Pane {
    /// Open `popup`, or close it when it is the one open.
    fn toggle_popup(&mut self, popup: Popup, cx: &mut Context<Self>) {
        let dismissed = ui::just_dismissed(&mut self.popup_dismissed, popup.clone());
        self.menu = None;
        self.planning = None;
        self.popup = if self.popup.as_ref() == Some(&popup) || dismissed {
            None
        } else {
            Some(popup)
        };
        cx.notify();
    }

    /// The frame of one of the view's own menus, closed by a press outside.
    fn popup_menu(
        &self,
        popup: Popup,
        cx: &mut Context<Self>,
    ) -> crate::desktop::components::Scrolls {
        let t = tokens();
        ui::menu()
            .id("usage-popup")
            .w(px(t.size.accounts_cell))
            .occlude()
            .max_h(px(t.size.access_menu))
            .scrolls_y()
            .on_mouse_down_out(cx.listener(move |pane, _, _, cx| {
                pane.popup = None;
                pane.popup_dismissed = Some((popup.clone(), std::time::Instant::now()));
                cx.notify();
            }))
    }

    /// In the Usage header: the machine shown, which opens the profile's
    /// machines and the way to another profile.
    pub(in crate::desktop) fn machine_select(&self, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let local = self.chosen == self.local();
        let offline = self.offline(&self.chosen);
        let open = self.popup == Some(Popup::Machines);
        let trigger = ui::text(
            div()
                .id("usage-machine")
                .debug_selector(|| "usage-machine".into())
                .role(gpui::accesskit::Role::Button)
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(t.space.s6))
                .h(px(t.size.icon_button))
                .pl(px(t.space.s8))
                .pr(px(t.space.s6))
                .rounded(px(t.radius.icon_button))
                .cursor_pointer()
                .text_color(if offline { c.muted } else { c.text_2 })
                .when(open, |el| el.bg(c.selected))
                .hover(|el| el.bg(colors().selected)),
            &t.text.body,
        )
        .child(ui::icon(
            words::machine_icon(local),
            t.size.icon - 1.0,
            c.muted,
        ))
        .child(
            div()
                .min_w_0()
                .truncate()
                .child(self.machine_name(&self.chosen)),
        )
        .child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted))
        .on_click(cx.listener(|pane, _, _, cx| pane.toggle_popup(Popup::Machines, cx)));
        let trigger = tipped(
            trigger,
            format!(
                "{} \u{b7} profile {}",
                self.machine_scope(),
                self.connection.profile_name()
            ),
        );
        div()
            .relative()
            .min_w_0()
            .child(trigger)
            .when(open, |el| el.child(dropdown(self.machines_menu(cx))))
            .into_any_element()
    }

    /// The profile's machines, each with its accounts or when it was last
    /// seen and how many of its accounts need the person; then the profile.
    fn machines_menu(&self, cx: &mut Context<Self>) -> crate::desktop::components::Scrolls {
        let (t, c) = (tokens(), colors());
        let mut menu = self.popup_menu(Popup::Machines, cx);
        for machine in self.listed() {
            let offline = self.offline(&machine.id);
            let held = self.held_of(&machine.id);
            let sub = if offline {
                let now = chrono::Local::now();
                words::offline_row(words::seen(machine.last_seen.as_deref(), &now).as_deref())
            } else if let Some(n) = self.accounts_on(&machine.id) {
                words::accounts_count(n)
            } else if held.unreadable {
                "can't be read now".into()
            } else {
                String::new()
            };
            let attention = self.attention_on(&machine.id);
            let state = if offline {
                Some(offline_mark().into_any_element())
            } else {
                (attention > 0).then(|| attention_count(attention).into_any_element())
            };
            let selected = machine.id == self.chosen;
            let id = machine.id.clone();
            let selector = format!("accounts-machine-{id}");
            menu = menu.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .role(gpui::accesskit::Role::MenuItem)
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s10))
                    .h(px(t.size.row))
                    .px(px(t.space.s10))
                    .rounded(px(t.radius.menu_item))
                    .cursor_pointer()
                    .when(selected, |el| el.bg(ui::wash(true)))
                    .hover(|el| el.bg(ui::wash(true)))
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        pane.popup = None;
                        cx.notify();
                        pane.choose_machine(id.clone(), cx)
                    }))
                    .child(ui::icon(
                        words::machine_icon(machine.id == self.local()),
                        t.size.icon,
                        if offline { c.muted } else { c.text_2 },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(if offline { c.muted } else { c.text })
                            .child(self.machine_name(&machine.id)),
                    )
                    .child(
                        ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta)
                            .child(sub),
                    )
                    .children(state),
            );
        }
        let switch = ui::menu_item(
            "usage-switch-profile",
            Some(ui::icon("users", t.size.icon, c.muted)),
            "Switch profile\u{2026}",
            None,
        )
        .debug_selector(|| "usage-switch-profile".into())
        .on_click(cx.listener(|pane, _, _, cx| {
            pane.popup = None;
            cx.notify();
            crate::desktop::settings_window::show_profiles(cx)
        }));
        menu.child(ui::menu_rule())
            .child(div().id("usage-profile").child(ui::menu_heading(format!(
                "PROFILE \u{b7} {}",
                self.connection.profile_name().to_uppercase()
            ))))
            .child(switch)
    }

    /// In the Usage header, after the machine: Refresh where Core holds
    /// readings, and Add account where it can sign one in.
    pub(in crate::desktop) fn header_actions(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = colors();
        let mut actions = Vec::new();
        self.refreshing_drawn = None;
        if self.tab != Tab::Accounts {
            return actions;
        }
        // Refresh asks Core to read the machine's accounts from their
        // providers (`POST /api/runtime-accounts/refresh`, reusing recent
        // readings) and reads the machine again.
        let reads = !self.offline(&self.chosen)
            && self.snapshot().is_some_and(|snapshot| {
                snapshot
                    .runtimes
                    .iter()
                    .any(|pool| pool.capabilities.quota && !pool.items.is_empty())
            });
        if reads {
            let asking = self.shown().asking;
            let refreshing = self.shown().reading || asking;
            if refreshing {
                self.refreshing_drawn = Some(self.chosen.clone());
            }
            // While it only reads, a press still asks the providers.
            let button = ui::icon_button_if(!asking, "account-refresh", "refresh-cw")
                .debug_selector(|| "account-refresh".into())
                .when(refreshing, |el| el.opacity(c.off_dim))
                .on_click(cx.listener(|pane, _, _, cx| pane.refresh(cx)));
            actions.push(
                tipped(
                    button,
                    if refreshing {
                        "Refreshing\u{2026}"
                    } else {
                        "Refresh what is left"
                    },
                )
                .into_any_element(),
            );
        }
        if self.can_sign_in() {
            // The picker opens on the machine shown, an unavailable target
            // included.
            let writable = self.chosen != self.local() || self.writable(&self.chosen);
            actions.push(
                ui::icon_label_button_if(
                    writable,
                    "usage-add-account",
                    "plus",
                    "Add account",
                    Button::Quiet,
                )
                .debug_selector(|| "accounts-add".into())
                .when(writable, |el| {
                    el.on_click(
                        cx.listener(|pane, _, window, cx| pane.add_account(None, window, cx)),
                    )
                })
                .into_any_element(),
            );
        }
        actions
    }

    /// Whether the selected account's row is open.
    fn account_opened(&self) -> bool {
        self.opened
            && self.showing.is_none()
            && !self.offline(&self.chosen)
            && self.selected_account().is_some()
    }

    /// How many accounts `machine` keeps, as last read.
    fn accounts_on(&self, machine: &str) -> Option<usize> {
        self.held_of(machine)
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.runtimes.iter().map(|pool| pool.items.len()).sum())
    }

    /// How many of `machine`'s accounts need the person, as last read.
    fn attention_on(&self, machine: &str) -> u32 {
        self.held_of(machine)
            .snapshot
            .as_ref()
            .map_or(0, |snapshot| snapshot.attention_count)
    }

    /// The machine shown: each CLI's accounts on a card, or why they can't
    /// be shown.
    fn accounts_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        if self.offline(&self.chosen) {
            return self.offline_page(cx);
        }
        let shown = self.shown();
        let Some(snapshot) = self.snapshot() else {
            return if shown.unreadable {
                let name = self.machine_name(&self.chosen);
                // Core's own words, which name what failed, under the title.
                trouble(
                    self,
                    cx,
                    words::machine_icon(self.chosen == self.local()),
                    words::unreadable(&name),
                    shown.error.as_deref().map(|why| (why, String::new())),
                )
            } else {
                waiting(self, cx, shown.error.as_deref())
            };
        };
        if snapshot.runtimes.is_empty() {
            return div()
                .flex_1()
                .child(ui::empty_state(
                    ui::empty_tile("users", c.selected, c.muted),
                    "No accounts yet",
                    div(),
                ))
                .into_any_element();
        }
        let page = div().id("accounts-list");
        #[cfg(test)]
        let page = self.measure(page, format!("{}-list", snapshot.machine));
        let side = if self.narrow { t.space.s8 } else { t.space.s20 };
        let mut page = page
            .flex_1()
            .min_h_0()
            .min_w_0()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
            .px(px(side))
            .pt(px(t.space.s12))
            .pb(px(t.space.s20))
            .scrolls_y();
        if !self.narrow {
            let column = |width: f32, label: &'static str| {
                div().flex_shrink_0().w(px(width)).child(heading(label))
            };
            page = page.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s12))
                    .px(px(t.space.s14))
                    .child(div().flex_1())
                    .child(div().flex_shrink_0().w(px(t.size.usage_group)))
                    .child(column(t.size.usage_left, "SESSION LEFT"))
                    .child(column(t.size.usage_left, "WEEK LEFT"))
                    .child(column(t.size.usage_resets, "RESETS"))
                    .child(div().flex_shrink_0().w(px(t.size.icon_button))),
            );
        }
        for pool in words::ordered(snapshot) {
            page = page.child(self.pool_section(pool, snapshot, cx));
        }
        page.into_any_element()
    }

    /// A CLI on the Accounts tab: its name, with a way to add an account
    /// to it, over a card of its accounts.
    fn pool_section(&self, pool: &Pool, snapshot: &Snapshot, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let label = words::runtime_label(&pool.runtime);
        let can = self.signs_in(&self.chosen, &pool.runtime);
        let add = || {
            let runtime = pool.runtime.clone();
            move |pane: &mut Self,
                  _: &gpui::ClickEvent,
                  window: &mut Window,
                  cx: &mut Context<Self>| {
                pane.add_account(Some(runtime.clone()), window, cx)
            }
        };
        let plus = (can && !pool.items.is_empty()).then(|| {
            let selector = format!("account-add-{}", pool.runtime);
            tipped(
                ui::icon_button(selector.clone(), "plus")
                    .debug_selector(move || selector)
                    .on_click(cx.listener(add())),
                format!("Add {} {label} account", words::article(label)),
            )
        });
        let mut card = ui::group_card();
        if pool.items.is_empty() {
            card = card.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s12))
                    .min_h(px(t.size.slot_row))
                    .px(px(t.space.s14))
                    .child(
                        ui::text(div().flex_1().min_w_0().text_color(c.muted), &t.text.row)
                            .child("No account"),
                    )
                    .when(can, |el| {
                        el.child(
                            ui::button(
                                format!("account-sign-in-{}", pool.runtime),
                                "Add account",
                                Button::Quiet,
                            )
                            .on_click(cx.listener(add())),
                        )
                    }),
            );
        }
        for (at, account) in pool.items.iter().enumerate() {
            card = card.child(self.account_block(account, pool, snapshot, at == 0, cx));
        }
        div()
            .flex()
            .flex_shrink_0()
            .flex_col()
            .gap(px(t.space.s2))
            .child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s12))
                    .h(px(t.size.row))
                    .pl(px(t.space.s2))
                    .pr(px(t.space.s14))
                    .child(
                        ui::text(div().flex_1().min_w_0().text_color(c.text), &t.text.row)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(label.to_owned()),
                    )
                    .children(plus),
            )
            .child(card)
            // What limits the CLI's accounts here, under its card.
            .children(
                pool_reason(self, cx, pool)
                    .map(|reason| reason.px(px(t.space.s14)).pt(px(t.space.s4))),
            )
    }

    /// One "left" cell of an account's line: the figure, then its meter.
    fn left_cell(&self, id: String, reading: Option<&words::Reading>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let cell = div()
            .id(SharedString::from(id))
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .w(px(t.size.usage_left));
        let Some(reading) = reading else {
            return cell.into_any_element();
        };
        let (figure, fill) = match reading.level {
            words::Level::Fine => (c.text, c.muted),
            words::Level::Low => (c.accent_text, c.accent),
            words::Level::Out => (c.attention_text, c.attention),
            words::Level::Stale => (c.muted, c.faint),
            words::Level::Off => (c.muted, c.faint),
        };
        let cell = cell
            .child(
                ui::text(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .justify_end()
                        .w(px(t.space.s28 + t.space.s6))
                        .font_family(t.font.mono.clone())
                        .text_color(figure),
                    &t.text.meta,
                )
                .child(reading.figure.clone()),
            )
            .children(match (reading.fraction, reading.level) {
                (Some(fraction), _) => Some(meter(fraction, fill, t.size.usage_meter)),
                (None, words::Level::Off) => None,
                // Never an empty bar, which would read as 0%.
                (None, _) => Some(track(t.size.usage_meter)),
            });
        tipped(cell, reading.tip.clone()).into_any_element()
    }

    /// An account on its CLI's card: its lines of what is left, the menu
    /// of what can be done with it, and, opened, who it is and who used it.
    fn account_block(
        &self,
        account: &Account,
        pool: &Pool,
        snapshot: &Snapshot,
        first: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let now = chrono::Utc::now();
        let lines = words::lines(account, now);
        let quota = &account.quota;
        let signed_out = quota.state == QuotaState::SignedOut;
        let open = self.account_opened() && self.selected.as_deref() == Some(account.id.as_str());
        let is_default = pool.default_account_id.as_deref() == Some(account.id.as_str());
        let mark = match quota.state {
            QuotaState::SignedOut => ui::icon("x", t.size.icon - 1.0, c.muted).into_any_element(),
            // Whether it is signed in isn't known.
            QuotaState::Unknown => div()
                .flex_shrink_0()
                .size(px(t.size.icon - 1.0))
                .into_any_element(),
            _ => ui::icon("check", t.size.icon - 1.0, c.ok).into_any_element(),
        };
        let field = self
            .renaming
            .as_ref()
            .filter(|renaming| renaming.account == account.id)
            .map(|renaming| renaming.field.clone());
        let name = div().id(SharedString::from(format!("account-name-{}", account.id)));
        #[cfg(test)]
        let name = self.measure(
            name,
            format!("{}-{}-{}-name", self.chosen, pool.runtime, account.id),
        );
        let name = match field {
            // Its presses stay its own: the row under it opens on a click.
            Some(field) => name
                .occlude()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(ui::field_frame(true).child(field.clone())),
                )
                .child(
                    ui::button("account-rename-save", "Save", Button::Primary).on_click(
                        cx.listener(move |pane, _, _, cx| {
                            let label = field.read(cx).value().trim().to_owned();
                            pane.finish_rename(label, cx)
                        }),
                    ),
                ),
            None => name
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    ui::text(
                        div().min_w_0().truncate().text_color(if signed_out {
                            c.text_2
                        } else {
                            c.text
                        }),
                        &t.text.row_selected,
                    )
                    .child(account.label.clone()),
                )
                .children(is_default.then(|| ui::tag("Default", Tone::Plain))),
        };
        let lead = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(t.space.s8))
            .child(mark)
            .child(name);
        let menu_open = self.popup == Some(Popup::Account(account.id.clone()));
        let more = {
            let id = account.id.clone();
            let selector = format!("account-more-{}", account.id);
            let button = ui::icon_button(selector.clone(), "ellipsis")
                .debug_selector(move || selector)
                .role(gpui::accesskit::Role::Button)
                .aria_label("Account actions")
                // The row under it opens on a click; this one is the menu's.
                .occlude()
                .when(menu_open, |el| el.bg(c.selected))
                .on_click(cx.listener(move |pane, _, _, cx| {
                    pane.toggle_popup(Popup::Account(id.clone()), cx)
                }));
            div()
                .relative()
                .flex_shrink_0()
                .child(ui::menu_tip(button, "Account actions", menu_open))
                .when(menu_open, |el| {
                    el.child(dropdown_at_end(
                        self.account_menu(account, pool, snapshot, cx),
                    ))
                })
        };
        let group = |at: usize, line: &words::Line| {
            let alerted = line.id.as_deref().is_some_and(|group| {
                words::limit_alerted(&self.alerts.list, &self.chosen, account, group)
            });
            let cell = ui::text(
                div()
                    .id(SharedString::from(format!(
                        "account-group-{}-{at}",
                        account.id
                    )))
                    .min_w_0()
                    .truncate()
                    .text_color(if alerted || signed_out {
                        c.attention_text
                    } else {
                        c.muted
                    }),
                &t.text.status,
            )
            .child(line.group.clone());
            match &line.group_tip {
                Some(tip) => tipped(cell, tip.clone()),
                None => cell,
            }
        };
        let head = div().id(SharedString::from(format!("account-{}", account.id)));
        #[cfg(test)]
        let head = {
            let selector = format!("account-row-{}", account.id);
            self.measure(
                head.debug_selector(move || selector),
                format!("{}-{}-{}-row", self.chosen, pool.runtime, account.id),
            )
        };
        let label = if is_default {
            format!("{}, Default", account.label)
        } else {
            account.label.clone()
        };
        let id = account.id.clone();
        let mut head = head
            .role(gpui::accesskit::Role::Button)
            .aria_label(label)
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .w_full()
            .cursor_pointer()
            .when(open, |el| el.bg(c.hover))
            .hover(|el| el.bg(colors().hover))
            .on_click(cx.listener(move |pane, _, _, cx| pane.toggle_account(id.clone(), cx)));
        if self.narrow {
            // No meters: each line's figures and its reset under the name,
            // each with the tooltip it has when wide.
            let status = div().id(SharedString::from(format!("account-status-{}", account.id)));
            #[cfg(test)]
            let status = self.measure(
                status,
                format!("{}-{}-{}-status", self.chosen, pool.runtime, account.id),
            );
            let figure = |at: usize, name: &'static str, reading: &words::Reading| {
                let color = match reading.level {
                    words::Level::Fine => c.text_2,
                    words::Level::Low => c.accent_text,
                    words::Level::Out => c.attention_text,
                    words::Level::Stale | words::Level::Off => c.muted,
                };
                tipped(
                    div()
                        .id(SharedString::from(format!(
                            "account-{name}-{}-{at}",
                            account.id
                        )))
                        .flex_shrink_0()
                        .text_color(color)
                        .child(format!("{name} {}", reading.figure)),
                    reading.tip.clone(),
                )
            };
            let resets = |at: usize, line: &words::Line| {
                let cell = div()
                    .id(SharedString::from(format!(
                        "account-resets-{}-{at}",
                        account.id
                    )))
                    .flex_shrink_0()
                    .child(format!("resets {}", line.resets));
                if line.resets_tip.is_empty() {
                    cell
                } else {
                    tipped(cell, line.resets_tip.clone())
                }
            };
            head = head
                .py(px(t.space.s8))
                .px(px(t.space.s10))
                .gap(px(t.space.s4))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .min_w_0()
                        .child(lead)
                        .child(more),
                )
                .child(
                    ui::text(
                        status
                            .flex()
                            .flex_col()
                            .gap(px(t.space.s2))
                            .min_w_0()
                            .pl(px(t.size.icon - 1.0 + t.space.s8))
                            .text_color(c.muted),
                        &t.text.meta,
                    )
                    .children(lines.iter().enumerate().map(|(at, line)| {
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x(px(t.space.s8))
                            .min_w_0()
                            .when(!line.group.is_empty(), |el| el.child(group(at, line)))
                            .children(
                                line.session
                                    .as_ref()
                                    .filter(|reading| !reading.figure.is_empty())
                                    .map(|reading| figure(at, "session", reading)),
                            )
                            .children(
                                line.week
                                    .as_ref()
                                    .filter(|reading| !reading.figure.is_empty())
                                    .map(|reading| figure(at, "week", reading)),
                            )
                            .children((!line.resets.is_empty()).then(|| resets(at, line)))
                    })),
                );
        } else {
            let single = lines.len() == 1;
            head = head.when(!single, |el| el.py(px(t.space.s4)));
            let mut lead = Some(lead);
            let mut more = Some(more);
            for (at, line) in lines.iter().enumerate() {
                let resets = ui::text(
                    div()
                        .id(SharedString::from(format!(
                            "account-resets-{}-{at}",
                            account.id
                        )))
                        .flex_shrink_0()
                        .w(px(t.size.usage_resets))
                        .truncate()
                        .font_family(t.font.mono.clone())
                        .text_color(c.muted),
                    &t.text.meta,
                )
                .child(line.resets.clone());
                let resets = if line.resets_tip.is_empty() {
                    resets
                } else {
                    tipped(resets, line.resets_tip.clone())
                };
                head = head.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(t.space.s12))
                        .min_h(px(if single { t.size.slot_row } else { t.size.slot }))
                        .px(px(t.space.s14))
                        .child(lead.take().unwrap_or_else(|| div().flex_1().min_w_0()))
                        .child(
                            div()
                                .flex_shrink_0()
                                .w(px(t.size.usage_group))
                                .flex()
                                .child(group(at, line)),
                        )
                        .child(self.left_cell(
                            format!("account-session-{}-{at}", account.id),
                            line.session.as_ref(),
                        ))
                        .child(self.left_cell(
                            format!("account-week-{}-{at}", account.id),
                            line.week.as_ref(),
                        ))
                        .child(resets)
                        .child(
                            more.take()
                                .unwrap_or_else(|| div().flex_shrink_0().w(px(t.size.icon_button))),
                        ),
                );
            }
        }
        let reported = !signed_out
            && lines
                .iter()
                .any(|line| line.session.is_some() || line.week.is_some());
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .when(!first, |el| {
                el.border_t(px(t.size.hairline)).border_color(c.line)
            })
            .child(head)
            .when(open, |el| {
                el.child(self.account_open(account, snapshot, reported, cx))
            })
    }

    /// What can be done with an account, from its row.
    fn account_menu(
        &self,
        account: &Account,
        pool: &Pool,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> crate::desktop::components::Scrolls {
        let c = colors();
        let writable = self.writable(&self.chosen);
        let signed_out = account.quota.state == QuotaState::SignedOut;
        let renewable = snapshot.renewable(&account.runtime, snapshot.machine == self.local());
        let item = |id: &'static str, label: &'static str| {
            ui::menu_item_if(writable, id, None, label, None)
                .debug_selector(move || id.into())
                .when(!writable, |el| el.opacity(c.off_dim))
        };
        let mut menu = self.popup_menu(Popup::Account(account.id.clone()), cx);
        if pool.default_account_id.as_deref() != Some(account.id.as_str()) && !signed_out {
            let id = account.id.clone();
            menu = menu.child(
                item("account-make-default", "Make default").when(writable, |el| {
                    el.on_click(cx.listener(move |pane, _, _, cx| {
                        pane.popup = None;
                        pane.send(pane.machine(), Change::MakeDefault(id.clone()), cx)
                    }))
                }),
            );
        }
        let rename = account.clone();
        menu = menu.child(item("account-rename", "Rename").when(writable, |el| {
            el.on_click(cx.listener(move |pane, _, window, cx| {
                pane.popup = None;
                pane.rename(&rename, window, cx)
            }))
        }));
        if renewable {
            let renew = account.clone();
            menu = menu.child(
                item(
                    "account-sign-in-again",
                    if signed_out {
                        "Sign in again"
                    } else {
                        "Renew login"
                    },
                )
                .when(writable, |el| {
                    el.on_click(cx.listener(move |pane, _, window, cx| {
                        pane.popup = None;
                        cx.notify();
                        pane.sign_in_again(&renew, window, cx)
                    }))
                }),
            );
        }
        let id = account.id.clone();
        menu.child(ui::menu_rule()).child(
            item("account-remove", "Remove")
                .text_color(c.attention_text)
                .when(writable, |el| {
                    el.on_click(cx.listener(move |pane, _, _, cx| {
                        // Asked once more in the account's row, opened.
                        pane.popup = None;
                        pane.select(id.clone(), cx);
                        pane.removing = Some(id.clone());
                        cx.notify();
                    }))
                }),
        )
    }

    /// Under an open account's lines: who it is signed in as, what to do
    /// when it is signed out, who used it this week, and its removal.
    fn account_open(
        &self,
        account: &Account,
        snapshot: &Snapshot,
        reported: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let writable = self.writable(&self.chosen);
        let local = snapshot.machine == self.local();
        let place = self
            .listed_machine(&self.chosen)
            .map(|machine| machine.name)
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| self.machine_name(&self.chosen));
        // Who it is signed in as, and on which machine.
        let login = words::login(account);
        let hinted = account
            .hint
            .as_deref()
            .is_some_and(|hint| !hint.trim().is_empty());
        let whose = ui::text(
            div()
                .flex()
                .flex_wrap()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s8))
                .text_color(c.muted),
            &t.text.meta,
        )
        .children(login.map(|login| {
            div()
                .flex_shrink_0()
                .when(hinted, |el| el.font_family(t.font.mono.clone()))
                .child(selection::text(self, login, cx))
        }))
        .children(login.map(|_| "on"))
        .child(ui::machine_tag(&place, false))
        .children(words::added_from(account.origin));
        let signed_out = account.quota.state == QuotaState::SignedOut;
        let removing = self.removing.as_deref() == Some(account.id.as_str());
        let under = words::under(account, reported).map(|text| note(self, cx, &text));
        let callout = signed_out.then(|| {
            let renewable = snapshot.renewable(&account.runtime, local);
            let can_add = self.signs_in(&self.chosen, &account.runtime);
            let why = snapshot
                .runtimes
                .iter()
                .find(|pool| pool.runtime == account.runtime)
                .and_then(|pool| words::renew_reason(pool, &place, local));
            let (title, body) =
                words::signed_out(account, &place, local, renewable, can_add, why.as_deref());
            let renew = account.clone();
            let runtime = account.runtime.clone();
            ui::callout(
                ui::Callout::Attention,
                None,
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(t.space.s14))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(t.size.accounts_starts))
                            .flex()
                            .flex_col()
                            .gap(px(t.space.s2))
                            .child(
                                ui::text(div().text_color(c.text), &t.text.row_selected)
                                    .child(selection::text(self, &title, cx)),
                            )
                            .child(
                                ui::text(div().text_color(c.text_2), &t.text.meta)
                                    .child(selection::text(self, &body, cx)),
                            ),
                    )
                    .when(renewable, |el| {
                        el.child(
                            ui::button_if(
                                writable,
                                "account-callout-sign-in",
                                "Sign in again",
                                Button::Primary,
                            )
                            .debug_selector(|| "account-callout-sign-in".into())
                            .when(writable, |el| {
                                el.on_click(cx.listener(move |pane, _, window, cx| {
                                    pane.sign_in_again(&renew, window, cx)
                                }))
                            }),
                        )
                    })
                    .when(!renewable && can_add, |el| {
                        el.child(
                            ui::button_if(
                                writable,
                                "account-callout-add-account",
                                "+ Add account",
                                Button::Primary,
                            )
                            .debug_selector(|| "account-callout-add-account".into())
                            .when(writable, |el| {
                                el.on_click(cx.listener(move |pane, _, window, cx| {
                                    pane.add_account(Some(runtime.clone()), window, cx)
                                }))
                            }),
                        )
                    }),
            )
        });
        div()
            .id(SharedString::from(format!("account-detail-{}", account.id)))
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .gap(px(t.space.s6))
            .pl(px(if self.narrow {
                t.space.s10
            } else {
                t.space.s14 + t.size.icon - 1.0 + t.space.s8
            }))
            .pr(px(t.space.s14))
            .pt(px(t.space.s4))
            .pb(px(t.space.s12))
            .bg(c.hover)
            // A removal is confirmed, and refused, right under the row whose
            // menu asked for it, however long the account's agents run.
            .children(self.remove_notice_inline().map(|text| {
                div()
                    .id("account-remove-notice")
                    .debug_selector(|| "account-remove-notice".into())
                    .flex_shrink_0()
                    .child(ui::notice_with(
                        "triangle-alert",
                        selection::text(self, text, cx),
                        None,
                    ))
            }))
            .when(removing, |el| el.child(self.footer(account, snapshot, cx)))
            .child(whose)
            .children(callout)
            .children(under)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(t.space.s10))
                    .mt(px(t.space.s6))
                    .child(heading("USED THIS WEEK"))
                    .child(
                        ui::link(div().id("account-choose-agents-head"))
                            .child("Assign accounts")
                            .on_click(
                                cx.listener(|_, _, _, cx| cx.emit(super::ShowTab(Tab::Agents))),
                            ),
                    ),
            )
            .child(self.used_by(account, snapshot, cx))
            .when(!removing, |el| el.child(self.footer(account, snapshot, cx)))
    }

    fn used_by(&self, account: &Account, snapshot: &Snapshot, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        if account.usage_coverage == Coverage::Unavailable {
            return note(self, cx, "Usage by agent is unavailable.");
        }
        if account.usage_by_agent.is_empty() {
            return note(self, cx, "No usage reported this week.");
        }
        let mut rows = div().flex().flex_col();
        for (share, pct) in words::shares(account) {
            let status = self.agents.get(&share.agent);
            rows = rows.child(
                ui::text(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s10))
                        .h(px(t.size.quick_list_row)),
                    &t.text.status,
                )
                .child(ui::agent_symbol(ui::shown_state(
                    status.state,
                    status.stale,
                )))
                .child(div().min_w_0().text_color(c.text).child(selection::text(
                    self,
                    &share.agent,
                    cx,
                )))
                .children(
                    words::share_note(share, account, snapshot)
                        .map(|note| ui::text(div().text_color(c.muted), &t.text.meta).child(note)),
                )
                .child(div().flex_1())
                .children(
                    pct.map(|pct| meter((pct / 100.0) as f32, c.muted, t.size.accounts_share)),
                )
                .child(
                    ui::text(
                        div()
                            .w(px(t.space.s28 + t.space.s8))
                            .flex()
                            .justify_end()
                            .font_family(t.font.mono.clone())
                            .text_color(c.text_2),
                        &t.text.meta,
                    )
                    .child(selection::text(
                        self,
                        &pct.map_or_else(
                            || "\u{2014}".to_owned(),
                            |pct| format!("{}%", pct.round()),
                        ),
                        cx,
                    )),
                ),
            );
        }
        if account.usage_coverage == Coverage::Partial {
            rows = rows.child(note(self, cx, "Some of its use isn't counted."));
        }
        rows
    }

    /// At the foot of an open account, where its login is kept; at its
    /// head instead, its removal waiting to be confirmed.
    fn footer(&self, account: &Account, snapshot: &Snapshot, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let local = snapshot.machine == self.local();
        let row = ui::text(
            div()
                .debug_selector(|| "account-footer".into())
                .flex()
                .flex_wrap()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s14))
                .text_color(c.muted),
            &t.text.meta,
        );
        if self.removing.as_deref() != Some(account.id.as_str()) {
            return row.child(selection::text(self, &words::kept_on(snapshot, local), cx));
        }
        let id = account.id.clone();
        // Named, and sent to, the machine the account is on.
        let on = self.chosen.clone();
        let from = words::on_machine(&self.machine_name(&on), local);
        row.child(
            div()
                .flex_1()
                .min_w(px(t.size.accounts_starts))
                .text_color(c.text)
                .child(selection::text(
                    self,
                    &format!(
                        "Remove {}? Its login is deleted from {from}.",
                        account.label
                    ),
                    cx,
                )),
        )
        .child(
            ui::button("account-remove-cancel", "Cancel", Button::Quiet).on_click(cx.listener(
                |pane, _, _, cx| {
                    pane.removing = None;
                    cx.notify();
                },
            )),
        )
        .child(
            ui::button("account-remove-confirm", "Remove", Button::Danger)
                .debug_selector(|| "account-remove-confirm".into())
                .on_click(cx.listener(move |pane, _, _, cx| {
                    pane.send(on.clone(), Change::Remove(id.clone()), cx)
                })),
        )
    }

    /// An offline machine: what can't be done until it is back, when it
    /// was last seen, and Try again.
    fn offline_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let name = self.machine_name(&self.chosen);
        let seen = words::last_seen(
            self.listed_machine(&self.chosen)
                .and_then(|machine| machine.last_seen)
                .as_deref(),
            &chrono::Local::now(),
            self.accounts_on(&self.chosen),
        );
        trouble(
            self,
            cx,
            "server",
            format!("{name} is offline"),
            Some((words::OFFLINE_BODY, seen)),
        )
    }

    /// The machine shown: each CLI's agents on a card, under what the CLI
    /// does when an account runs out and the account its agents start on.
    fn agents_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let machine = self.chosen.clone();
        let held = self.shown();
        let offline = self.offline(&machine);
        let side = if self.narrow { t.space.s8 } else { t.space.s20 };
        let mut page = div()
            .id("accounts-agents")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
            .px(px(side))
            .pt(px(t.space.s12))
            .pb(px(t.space.s20))
            .scrolls_y()
            .when(!self.strategies.migration_notices.is_empty(), |el| {
                el.child(
                    div()
                        .id("accounts-strategy-migration-notices")
                        .debug_selector(|| "accounts-strategy-migration-notices".into())
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(t.space.s4))
                        .children(self.strategies.migration_notices.iter().enumerate().map(
                            |(index, line)| {
                                let selector =
                                    format!("accounts-strategy-migration-notice-{index}");
                                ui::text(
                                    div()
                                        .id(SharedString::from(selector.clone()))
                                        .debug_selector(move || selector)
                                        .min_w_0()
                                        .text_color(c.muted),
                                    &t.text.meta,
                                )
                                .child(selection::text(self, line, cx))
                            },
                        )),
                )
            });
        let name = self.machine_name(&machine);
        // What was read before it went offline is said to be so.
        let why = match (&held.snapshot, offline) {
            (None, true) => Some(words::offline_agents(&name)),
            (None, false) => held.error.clone(),
            (Some(_), true) => Some(words::offline_cached(&name)),
            (Some(_), false) => None,
        };
        page = page.children(why.map(|why| note(self, cx, &why)));
        let strategies: Vec<&CliStrategy> = self
            .strategies
            .cli_list
            .iter()
            .filter(|entry| entry.machine_id == machine)
            .collect();
        let strategy = |runtime: &str| {
            strategies
                .iter()
                .copied()
                .find(|entry| entry.source_runtime == runtime)
        };
        let mut sections = Vec::new();
        if let Some(snapshot) = &held.snapshot {
            for pool in words::ordered(snapshot) {
                let agents: Vec<&Binding> = snapshot
                    .agents
                    .iter()
                    .filter(|binding| binding.runtime == pool.runtime)
                    .collect();
                let entry = strategy(&pool.runtime);
                if agents.is_empty() && entry.is_none() {
                    continue;
                }
                sections.push(self.cli_section(
                    &machine,
                    &pool.runtime,
                    entry,
                    Some((pool, snapshot, agents)),
                    cx,
                ));
            }
        }
        // A CLI Core keeps a strategy for and no accounts.
        for entry in &strategies {
            let pooled = held.snapshot.as_ref().is_some_and(|snapshot| {
                snapshot
                    .runtimes
                    .iter()
                    .any(|pool| pool.runtime == entry.source_runtime)
            });
            if !pooled {
                sections.push(self.cli_section(
                    &machine,
                    &entry.source_runtime,
                    Some(entry),
                    None,
                    cx,
                ));
            }
        }
        if sections.is_empty() {
            if held.snapshot.is_some() {
                let on = words::on_machine(&name, machine == self.local());
                page = page.child(note(
                    self,
                    cx,
                    &format!("No agents for these CLIs on {on}."),
                ));
            }
            return page.into_any_element();
        }
        if !self.narrow {
            // That both modes share accounts, and when a change applies.
            let lead = words::agents_lead(held.snapshot.as_ref());
            page = page.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s12))
                    .px(px(t.space.s14))
                    .child(div().flex_1())
                    .child(tipped(
                        div()
                            .id("accounts-agents-account")
                            .flex_shrink_0()
                            .w(px(t.size.usage_account))
                            .pl(px(t.space.s8))
                            .child(heading("ACCOUNT")),
                        lead,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .justify_end()
                            .w(px(t.size.usage_used))
                            .child(heading("USED THIS WEEK")),
                    ),
            );
        }
        page.children(sections).into_any_element()
    }

    /// A CLI on the Agents tab: what it does when an account runs out and
    /// the account its agents start on, over a card of its agents, those
    /// that used nothing this week folded away.
    fn cli_section(
        &self,
        machine: &str,
        runtime: &str,
        entry: Option<&CliStrategy>,
        pool: Option<(&Pool, &Snapshot, Vec<&Binding>)>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let label = words::runtime_label(runtime);
        let key = StrategyTarget::Cli {
            machine_id: machine.to_owned(),
            source_runtime: runtime.to_owned(),
        };
        let modelling = self
            .modelling
            .as_ref()
            .filter(|modelling| modelling.target == key);
        let mut title = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap_x(px(t.space.s12))
            .min_h(px(t.size.row))
            .pl(px(t.space.s2))
            .pr(px(t.space.s14))
            .when(self.narrow, |el| el.flex_wrap())
            .child(
                ui::text(div().flex_shrink_0().text_color(c.text), &t.text.row)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(selection::text(self, label, cx)),
            );
        if let Some(entry) = entry.filter(|_| modelling.is_none()) {
            let plannable = self.cli_plannable(machine, runtime);
            let open = plannable && self.planning.as_ref() == Some(&key);
            let saving = self.strategies.saving.as_ref() == Some(&key);
            let mut tip = words::cli_strategy_line(entry);
            if self.offline(machine) {
                tip = format!(
                    "{tip} {}",
                    words::cli_offline_readonly(&self.machine_name(machine))
                );
            }
            let trigger = self.strategy_trigger(
                format!("cli-strategy-{machine}-{runtime}"),
                &key,
                plannable,
                entry.target_unavailable.is_some(),
                if saving {
                    "Saving\u{2026}".to_owned()
                } else {
                    words::strategy_short(&entry.strategy, entry.target.as_ref())
                },
                tip,
                cx,
            );
            title = title.child(
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .gap(px(t.space.s2))
                    .child(
                        ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.status)
                            .child("when it runs out"),
                    )
                    .child(div().relative().min_w_0().child(trigger).when(open, |el| {
                        let switchable = self.cli_switchable(machine, runtime);
                        el.child(self.strategy_menu(
                            StrategyMenu {
                                target: key.clone(),
                                heading: format!(
                                    "{} \u{b7} WHEN AN ACCOUNT RUNS OUT",
                                    label.to_uppercase()
                                ),
                                source_runtime: &entry.source_runtime,
                                strategy: &entry.strategy,
                                trigger: entry.trigger,
                                grace_seconds: entry.grace_seconds,
                                valid_targets: &entry.valid_targets,
                                allow_switch: switchable,
                                allow_timing: switchable
                                    && super::valid_cli_target(entry, &entry.strategy),
                                clear_label: Some("Clear setting"),
                                grace_heading: "TIME TO SAVE WORK FIRST",
                            },
                            cx,
                        ))
                    })),
            );
        }
        title = title.child(div().flex_1());
        if let Some((pool, snapshot, _)) = &pool {
            title = title
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .when(!self.narrow, |el| el.w(px(t.size.usage_account)))
                        .child(self.default_select(machine, pool, snapshot, cx)),
                )
                .when(!self.narrow, |el| {
                    el.child(div().flex_shrink_0().w(px(t.size.usage_used)))
                });
        }
        let mut card = ui::group_card();
        let mut rows = 0;
        if let Some((pool, snapshot, agents)) = &pool {
            // Those that used nothing this week and have nothing of their
            // own set fold away, where that leaves a shorter list.
            let quiet = |binding: &&&Binding| {
                words::unused_this_week(binding, pool)
                    && binding.pinned_account_id.is_none()
                    && !binding.pending_until_restart
                    && !binding.mode_pending_until_restart
                    && !self
                        .restarts
                        .contains_key(&(binding.registration_id.clone(), binding.runtime.clone()))
                    && !self
                        .strategy(&binding.registration_id)
                        .is_some_and(words::own_rule_shown)
                    && self.modelling.as_ref().is_none_or(|modelling| {
                        modelling.target != StrategyTarget::Agent(binding.registration_id.clone())
                    })
            };
            let folded = agents.iter().filter(quiet).count();
            let used = agents.len() - folded;
            let folds = folded >= 2 && (used > 0 || folded > 3);
            let place = (machine.to_owned(), runtime.to_owned());
            let unfolded = self.unfolded.contains(&place);
            for binding in agents {
                if folds && !unfolded && quiet(&binding) {
                    continue;
                }
                card = card.child(self.agent_row(machine, binding, pool, snapshot, rows == 0, cx));
                rows += 1;
            }
            if folds {
                let selector = format!("agents-fold-{machine}-{runtime}");
                let words = match (unfolded, used) {
                    (true, _) => format!("{folded} unused this week"),
                    (false, 0) => format!("{folded} agents, unused this week"),
                    (false, _) => format!("{folded} more, unused this week"),
                };
                card = card.child(
                    ui::text(
                        div()
                            .id(SharedString::from(selector.clone()))
                            .debug_selector(move || selector)
                            .role(gpui::accesskit::Role::Button)
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(t.space.s6))
                            .min_h(px(t.size.slot_row))
                            .px(px(t.space.s14))
                            .when(rows > 0, |el| {
                                el.border_t(px(t.size.hairline)).border_color(c.line)
                            })
                            .cursor_pointer()
                            .text_color(c.muted)
                            .hover(|el| el.bg(colors().hover)),
                        &t.text.body,
                    )
                    .child(ui::icon(
                        if unfolded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        t.size.icon - 1.0,
                        c.muted,
                    ))
                    .child(words)
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        if !pane.unfolded.remove(&place) {
                            pane.unfolded.insert(place.clone());
                        }
                        cx.notify();
                    })),
                );
                rows += 1;
            }
        }
        if rows == 0 {
            card = card.child(
                ui::text(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .min_h(px(t.size.slot_row))
                        .px(px(t.space.s14))
                        .text_color(c.muted),
                    &t.text.row,
                )
                .child("No agents on this CLI"),
            );
        }
        div()
            .flex()
            .flex_shrink_0()
            .flex_col()
            .gap(px(t.space.s2))
            .child(title)
            .children(modelling.map(|modelling| {
                div()
                    .px(px(t.space.s2))
                    .pb(px(t.space.s6))
                    .child(self.strategy_model_field(modelling, cx))
            }))
            .child(card)
    }

    /// The CLI default, which opens the CLI's accounts to choose another.
    fn default_select(
        &self,
        machine: &str,
        pool: &Pool,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = colors();
        let popup = Popup::Default(machine.to_owned(), pool.runtime.clone());
        let label = words::runtime_label(&pool.runtime);
        let words = match pool.default_account_id.as_deref() {
            Some(id) => words::label(snapshot, id).to_owned(),
            None if pool.items.is_empty() => "No account".to_owned(),
            None => "No default".to_owned(),
        };
        let can = self.writable(machine) && !pool.items.is_empty();
        let open = can && self.popup.as_ref() == Some(&popup);
        let trigger = select(
            format!("cli-default-{machine}-{}", pool.runtime),
            words,
            false,
        )
        .when(!can, |el| el.opacity(c.off_dim))
        .when(can, |el| {
            let popup = popup.clone();
            el.cursor_pointer()
                .hover(|el| el.bg(colors().selected))
                .on_click(cx.listener(move |pane, _, _, cx| pane.toggle_popup(popup.clone(), cx)))
        });
        div().relative().min_w_0().child(trigger).when(open, |el| {
            let on = machine.to_owned();
            let mut menu = self.popup_menu(popup, cx).child(ui::menu_heading(format!(
                "{} \u{b7} DEFAULT ACCOUNT",
                label.to_uppercase()
            )));
            for account in &pool.items {
                let checked = pool.default_account_id.as_deref() == Some(account.id.as_str());
                // One signed out can't be started on.
                if account.quota.state == QuotaState::SignedOut && !checked {
                    continue;
                }
                let (on, id) = (on.clone(), account.id.clone());
                menu = menu.child(
                    menu_choice(
                        format!("default-{}", account.id),
                        checked,
                        account.label.clone(),
                    )
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        pane.popup = None;
                        cx.notify();
                        if !checked {
                            pane.send(on.clone(), Change::MakeDefault(id.clone()), cx)
                        }
                    })),
                );
            }
            el.child(dropdown(menu))
        })
    }

    fn agent_row(
        &self,
        machine: &str,
        binding: &Binding,
        pool: &Pool,
        snapshot: &Snapshot,
        first: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let cell = words::agent_cell(binding, snapshot);
        let key = (
            machine.to_owned(),
            binding.registration_id.clone(),
            binding.runtime.clone(),
        );
        let writable = self.writable(machine);
        let pinnable = self.pinnable(machine, &binding.registration_id, &binding.runtime);
        let restarting = self
            .restarts
            .contains_key(&(binding.registration_id.clone(), binding.runtime.clone()));
        let restart = binding
            .next_account_id
            .clone()
            .filter(|_| super::restartable(snapshot, binding) && !restarting && writable)
            .map(|next_account_id| Change::Restart {
                selection: Selection {
                    registration_id: binding.registration_id.clone(),
                    runtime: binding.runtime.clone(),
                    mode: binding.mode.clone(),
                    next_account_id,
                },
            });
        let own = self.strategy(&binding.registration_id);
        let plan_key = StrategyTarget::Agent(binding.registration_id.clone());
        let plannable = own.is_some() && self.plannable(&binding.registration_id);
        // Its own line only where it differs from its CLI's, or needs the
        // person; otherwise its account's menu leads to it.
        let own_shown = own.filter(|own| words::own_rule_shown(own));
        let modelling = self
            .modelling
            .as_ref()
            .filter(|modelling| modelling.target == plan_key);
        let planning = plannable && self.planning.as_ref() == Some(&plan_key);
        let actionable = pinnable || restart.is_some() || plannable;
        let open = actionable && self.menu.as_ref() == Some(&key);
        let selector = format!(
            "agent-account-{}-{}-{}",
            machine, binding.registration_id, binding.runtime
        );
        let moving = binding.pending_until_restart || restarting;
        let button = if cell.inherited {
            let account = ui::text(div().truncate().text_color(c.muted), &t.text.meta)
                .child(cell.secondary.clone());
            let text = div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(div().truncate().child(cell.primary.clone()))
                .child(account);
            select_button(selector, text, false)
        } else if cell.pinned || moving {
            let label = binding
                .pinned_account_id
                .as_deref()
                .or(binding.next_account_id.as_deref())
                .map_or_else(
                    || cell.primary.clone(),
                    |id| words::label(snapshot, id).to_owned(),
                );
            select(selector, label, false)
        } else {
            // It follows the default: nothing to read, only a way in.
            let debug = selector.clone();
            div()
                .id(SharedString::from(selector))
                .debug_selector(move || debug)
                .role(gpui::accesskit::Role::Button)
                .flex()
                .items_center()
                .h(px(t.size.icon_button))
                .px(px(t.space.s8))
                .rounded(px(t.radius.icon_button))
                .child(ui::icon("chevron-down", t.size.icon - 2.0, c.faint))
        };
        let button = button
            .aria_label(format!(
                "{} \u{b7} {} \u{b7} {}",
                binding.agent, cell.primary, cell.secondary
            ))
            .when(open, |el| el.bg(c.selected));
        let button = if actionable {
            let key = key.clone();
            button
                .cursor_pointer()
                .hover(|el| el.bg(colors().selected))
                .on_click(cx.listener(move |pane, _, _, cx| {
                    let dismissed = ui::just_dismissed(&mut pane.dismissed, key.clone());
                    pane.popup = None;
                    pane.planning = None;
                    pane.menu = if pane.menu.as_ref() == Some(&key) || dismissed {
                        None
                    } else {
                        Some(key.clone())
                    };
                    cx.notify();
                }))
        } else {
            button.opacity(c.off_dim)
        };
        let account = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .when(!self.narrow, |el| el.w(px(t.size.usage_account)))
            .child(
                div()
                    .relative()
                    .min_w_0()
                    .child(button)
                    .when(open, |el| {
                        el.child(self.pin_menu(machine, binding, pool, snapshot, restart, cx))
                    })
                    // Opened from the account's menu, its own line not shown.
                    .when_some(
                        own.filter(|_| planning && own_shown.is_none() && modelling.is_none()),
                        |el, own| el.child(self.agent_strategy_menu(own, binding, cx)),
                    ),
            )
            .when(moving, |el| {
                el.child(ui::tag(
                    if restarting {
                        "restarting\u{2026}"
                    } else {
                        "after restart"
                    },
                    Tone::Quiet,
                ))
            });
        let share = words::agent_share(binding, snapshot);
        let used = ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .justify_end()
                .when(!self.narrow, |el| el.w(px(t.size.usage_used)))
                .font_family(t.font.mono.clone())
                .text_color(c.text),
            &t.text.meta,
        )
        .child(selection::text(
            self,
            &share.map_or_else(String::new, |pct| format!("{}%", pct.round())),
            cx,
        ));
        // What the row no longer spells out: its mode, what limits it, what
        // is left on the account it draws on, and where it moves.
        let on = words::quota_account(binding).and_then(|id| snapshot.account(id));
        let left = on.map(|account| {
            let read = words::tightest(&account.quota);
            format!(
                "{} \u{b7} {} {}",
                account.label,
                words::week_left(&read.quota).text.to_lowercase(),
                read.this()
            )
        });
        let tip = [
            Some(words::agent_mode(binding)),
            words::mode_reason(
                pool,
                &binding.mode,
                &self.machine_name(machine),
                machine == self.local(),
            )
            .filter(|_| !pool.items.is_empty()),
            left,
            cell.moves.clone(),
            (!restarting
                && binding.mode_pending_until_restart
                && super::can_move(snapshot, binding))
            .then(|| words::mode_holds_restart(&binding.agent)),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
        let status = self.agents.get(&binding.agent);
        let line = div()
            .flex()
            .items_center()
            .gap(px(t.space.s12))
            .min_h(px(t.size.slot_row))
            .min_w_0()
            .when(self.narrow, |el| el.flex_wrap().py(px(t.space.s6)))
            .child(ui::agent_symbol(ui::shown_state(
                status.state,
                status.stale,
            )))
            .child(
                ui::text(div().min_w_0().truncate().text_color(c.text), &t.text.row)
                    .child(selection::text(self, &binding.agent, cx)),
            )
            .when_some(own_shown.filter(|_| modelling.is_none()), |el, own| {
                el.child(self.strategy_cell(own, binding, cx))
            })
            .child(div().flex_1())
            .child(account)
            .child(used);
        let row = div()
            .id(SharedString::from(format!(
                "agent-row-{}-{}-{}",
                machine, binding.registration_id, binding.runtime
            )))
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .px(px(t.space.s14))
            .when(!first, |el| {
                el.border_t(px(t.size.hairline)).border_color(c.line)
            })
            .child(line)
            .children(modelling.map(|modelling| {
                div()
                    .pb(px(t.space.s10))
                    .child(self.strategy_model_field(modelling, cx))
            }));
        tipped(row, tip)
    }
    /// The menu for fixing an agent's account or clearing its pin.
    fn pin_menu(
        &self,
        machine: &str,
        binding: &Binding,
        pool: &Pool,
        snapshot: &Snapshot,
        restart: Option<Change>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let key = (
            machine.to_owned(),
            binding.registration_id.clone(),
            binding.runtime.clone(),
        );
        let pinnable = self.pinnable(machine, &binding.registration_id, &binding.runtime);
        let pinned = binding.pinned_account_id.as_deref();
        let choice = menu_choice;
        let pin = |account: Option<String>| {
            let (machine, registration_id, runtime) = key.clone();
            cx.listener(move |pane: &mut Pane, _, _, cx| {
                if !pane.pinnable(&machine, &registration_id, &runtime) {
                    pane.menu = None;
                    cx.notify();
                    return;
                }
                // Choosing what it already has changes nothing.
                let now = pane
                    .binding(&machine, &registration_id, &runtime)
                    .and_then(|binding| binding.pinned_account_id.clone());
                if now == account {
                    pane.menu = None;
                    cx.notify();
                    return;
                }
                pane.send(
                    machine.clone(),
                    Change::Pin {
                        registration_id: registration_id.clone(),
                        runtime: runtime.clone(),
                        account: account.clone(),
                    },
                    cx,
                )
            })
        };
        let mut items = Vec::new();
        if pinnable && (!pool.items.is_empty() || pinned.is_some()) {
            let follow = words::follow_choice(binding, pool, snapshot);
            items.push(
                choice("pin-follow-default".into(), pinned.is_none(), follow).on_click(pin(None)),
            );
        }
        for account in pool.items.iter().filter(|_| pinnable) {
            items.push(
                choice(
                    format!("pin-{}", account.id),
                    pinned == Some(account.id.as_str()),
                    format!("Always {}", account.label),
                )
                .on_click(pin(Some(account.id.clone()))),
            );
        }
        // Signing in is offered only where Core can do it for this CLI.
        let add = (pinnable && self.signs_in(machine, &pool.runtime)).then(|| {
            let runtime = pool.runtime.clone();
            let label = words::runtime_label(&pool.runtime);
            let on = machine.to_owned();
            ui::menu_item(
                "pin-add-account",
                Some(ui::icon("plus", t.size.icon, c.muted)),
                format!(
                    "Add {} {label} account on {}…",
                    words::article(label),
                    words::on_machine(&self.machine_name(machine), machine == self.local())
                ),
                None,
            )
            .debug_selector(|| "pin-add-account".into())
            .on_click(cx.listener(move |pane: &mut Pane, _, window, cx| {
                pane.menu = None;
                cx.notify();
                pane.add_account_on(on.clone(), Some(runtime.clone()), window, cx)
            }))
        });
        let separate_add = add.is_some() && !items.is_empty();
        // What else the row leads to: its restart onto the account it moves
        // to, and what it does when its account runs out.
        let restart = restart.map(|restart| {
            let on = machine.to_owned();
            let selector = format!("agent-restart-{}", binding.registration_id);
            ui::menu_item(
                selector.clone(),
                Some(ui::icon("refresh-cw", t.size.icon, c.muted)),
                "Restart now",
                None,
            )
            .debug_selector(move || selector)
            .on_click(cx.listener(move |pane: &mut Pane, _, _, cx| {
                pane.menu = None;
                pane.send(on.clone(), restart.clone(), cx)
            }))
        });
        let plan = (self.strategy(&binding.registration_id).is_some()
            && self.plannable(&binding.registration_id))
        .then(|| {
            let target = StrategyTarget::Agent(binding.registration_id.clone());
            ui::menu_item("pin-strategy", None, "When it runs out\u{2026}", None)
                .debug_selector(|| "pin-strategy".into())
                .on_click(cx.listener(move |pane: &mut Pane, _, _, cx| {
                    pane.menu = None;
                    pane.planning = Some(target.clone());
                    cx.notify();
                }))
        });
        let separate_more =
            (restart.is_some() || plan.is_some()) && (add.is_some() || !items.is_empty());
        let close = key.clone();
        // Kept inside the window: the last agent's row sits near its foot.
        gpui::deferred(
            div()
                .absolute()
                .top(relative(1.))
                .mt(px(t.space.s4))
                .left_0()
                .child(
                    gpui::anchored()
                        .snap_to_window_with_margin(px(t.space.s8))
                        .child(
                            ui::menu()
                                .id("accounts-pin-menu")
                                .w(px(t.size.accounts_cell))
                                .occlude()
                                .max_h(px(t.size.access_menu))
                                .scrolls_y()
                                .on_mouse_down_out(cx.listener(move |pane, _, _, cx| {
                                    pane.menu = None;
                                    pane.dismissed =
                                        Some((close.clone(), std::time::Instant::now()));
                                    cx.notify();
                                }))
                                .child(ui::menu_heading(format!(
                                    "{} · NEXT START",
                                    binding.agent.to_uppercase()
                                )))
                                .children(items)
                                .when(separate_add, |el| el.child(ui::menu_rule()))
                                .children(add)
                                .when(separate_more, |el| el.child(ui::menu_rule()))
                                .children(restart)
                                .children(plan)
                                .when(pinnable, |el| {
                                    el.child(
                                        ui::text(
                                            div()
                                                .px(px(t.space.s10))
                                                .py(px(t.space.s6))
                                                .max_w(px(t.size.accounts_cell))
                                                .text_color(c.muted),
                                            &t.text.meta,
                                        )
                                        .child(words::pin_note(&binding.agent)),
                                    )
                                }),
                        ),
                ),
        )
        .with_priority(1)
    }
}

/// A choice in an agent's menu, checked when it is the one in force. Its
/// label wraps, so distinguishing suffixes stay visible on narrow displays.
fn menu_choice(id: String, checked: bool, label: String) -> Stateful<Div> {
    let t = tokens();
    div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id)
        .role(gpui::accesskit::Role::MenuItem)
        .aria_label(label.clone())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s10))
        .min_h(px(t.size.row))
        .px(px(t.space.s10))
        .py(px(t.space.s4))
        .rounded(px(t.radius.menu_item))
        .cursor_pointer()
        .hover(|el| el.bg(ui::wash(true)))
        .child(
            div()
                .w(px(t.size.icon))
                .flex_shrink_0()
                .children(checked.then(|| ui::tick(t.size.icon))),
        )
        .child(div().flex_1().min_w_0().child(label))
}

struct StrategyMenu<'a> {
    target: StrategyTarget,
    heading: String,
    source_runtime: &'a str,
    strategy: &'a Strategy,
    trigger: Trigger,
    grace_seconds: u32,
    valid_targets: &'a [ValidTarget],
    allow_switch: bool,
    allow_timing: bool,
    clear_label: Option<&'static str>,
    grace_heading: &'static str,
}

impl Pane {
    /// What a CLI or an agent does when its account runs out, in a few
    /// words that open the menu changing it where it can be changed; `tip`
    /// says the whole of it.
    #[allow(clippy::too_many_arguments)]
    fn strategy_trigger(
        &self,
        selector: String,
        key: &StrategyTarget,
        plannable: bool,
        attention: bool,
        text: String,
        tip: String,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let c = colors();
        let open = plannable && self.planning.as_ref() == Some(key);
        let trigger = select(selector, text, true)
            .when(attention, |el| el.text_color(c.attention_text))
            .when(open, |el| el.bg(c.selected))
            .when(!plannable, |el| el.opacity(c.off_dim))
            .when(plannable, |el| {
                let key = key.clone();
                el.cursor_pointer()
                    .hover(|el| el.bg(colors().selected))
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        let dismissed =
                            ui::just_dismissed(&mut pane.planning_dismissed, key.clone());
                        pane.menu = None;
                        pane.popup = None;
                        pane.planning = if pane.planning.as_ref() == Some(&key) || dismissed {
                            None
                        } else {
                            Some(key.clone())
                        };
                        cx.notify();
                    }))
            });
        tipped(trigger, tip)
    }

    fn strategy_model_field(&self, modelling: &Modelling, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let field = modelling.field.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .child(
                ui::text(div().min_w_0().text_color(c.muted), &t.text.meta)
                    .child(words::model_prompt(&modelling.runtime, &modelling.label)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(ui::field_frame(true).child(field.clone())),
                    )
                    .child(
                        ui::button("strategy-model-save", "Save", Button::Primary).on_click(
                            cx.listener(move |pane, _, _, cx| {
                                let model = field.read(cx).value().trim().to_owned();
                                pane.finish_model(model, cx)
                            }),
                        ),
                    ),
            )
    }

    /// What the agent does when its account runs out, beside its name where
    /// that is its own: words that open the menu changing it.
    fn strategy_cell(
        &self,
        entry: &AgentStrategy,
        binding: &Binding,
        cx: &mut Context<Self>,
    ) -> Div {
        let key = StrategyTarget::Agent(entry.registration_id.clone());
        let plannable = self.plannable(&entry.registration_id);
        let open = plannable && self.planning.as_ref() == Some(&key);
        let saving = self.strategies.saving.as_ref() == Some(&key);
        let (text, attention) = words::strategy_row(entry);
        let line = self.strategy_trigger(
            format!("agent-strategy-{}", entry.registration_id),
            &key,
            plannable,
            attention,
            if saving {
                "Saving\u{2026}".to_owned()
            } else {
                text
            },
            words::strategy_line(entry),
            cx,
        );
        div().relative().min_w_0().child(line).when(open, |el| {
            el.child(self.agent_strategy_menu(entry, binding, cx))
        })
    }

    /// The menu changing what an agent does when its account runs out.
    fn agent_strategy_menu(
        &self,
        entry: &AgentStrategy,
        binding: &Binding,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let clear_label = (self.strategies.cli_supported
            && entry.origin == Some(StrategyOrigin::Agent))
        .then_some("Use the CLI\u{2019}s setting");
        self.strategy_menu(
            StrategyMenu {
                target: StrategyTarget::Agent(entry.registration_id.clone()),
                heading: format!(
                    "{} \u{b7} WHEN ITS ACCOUNT RUNS OUT",
                    entry.agent.to_uppercase()
                ),
                source_runtime: &binding.runtime,
                strategy: &entry.strategy,
                trigger: entry.trigger,
                grace_seconds: entry.grace_seconds,
                valid_targets: &entry.valid_targets,
                allow_switch: true,
                allow_timing: !matches!(
                    entry.strategy,
                    Strategy::NotifyOnly | Strategy::StopAndWait
                ),
                clear_label,
                grace_heading: "TIME TO SAVE ITS WORK FIRST",
            },
            cx,
        )
        .into_any_element()
    }

    /// The shared menu changing an agent's or CLI's strategy: what it does,
    /// an optional clear/override-reset action, then (for one that acts) when
    /// and how long it gets to save work first. Each choice is saved as it is
    /// made.
    fn strategy_menu(&self, spec: StrategyMenu<'_>, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let key = spec.target;
        let item = |id: String, checked: bool, label: String, edit: Plan| {
            let key = key.clone();
            menu_choice(id, checked, label).on_click(cx.listener(
                move |pane, _, _, cx| match &key {
                    StrategyTarget::Agent(reg) => pane.plan(reg, edit.clone(), cx),
                    StrategyTarget::Cli {
                        machine_id,
                        source_runtime,
                    } => pane.plan_cli(machine_id, source_runtime, edit.clone(), cx),
                },
            ))
        };
        let kind = |id: String, label: String, strategy: Strategy| {
            item(id, *spec.strategy == strategy, label, Plan::Kind(strategy))
        };
        let mut items = vec![kind(
            "strategy-notify".into(),
            "Only tell me".into(),
            Strategy::NotifyOnly,
        )];
        if spec.allow_switch {
            for target in spec.valid_targets {
                if target.runtime == spec.source_runtime {
                    items.push(kind(
                        format!("strategy-account-{}", target.account_id),
                        format!("Move to {}", target.label),
                        Strategy::SwitchAccount {
                            target_account_id: target.account_id.clone(),
                        },
                    ));
                    continue;
                }
                for model in &target.models {
                    items.push(kind(
                        format!("strategy-cli-{}-{model}", target.account_id),
                        format!(
                            "Move to {} \u{b7} {} ({model})",
                            words::runtime_label(&target.runtime),
                            target.label
                        ),
                        Strategy::SwitchCli {
                            runtime: target.runtime.clone(),
                            model: model.clone(),
                            target_account_id: target.account_id.clone(),
                        },
                    ));
                }
                // Any other model the CLI's launch accepts, typed: the models
                // listed are suggestions, and some CLIs list none.
                let typed = match spec.strategy {
                    Strategy::SwitchCli {
                        runtime,
                        model,
                        target_account_id,
                    } if *runtime == target.runtime
                        && *target_account_id == target.account_id
                        && !target.models.contains(model) =>
                    {
                        Some(model.clone())
                    }
                    _ => None,
                };
                items.push(
                    menu_choice(
                        format!("strategy-model-{}", target.account_id),
                        typed.is_some(),
                        words::other_model(&target.runtime, &target.label, typed.as_deref()),
                    )
                    .on_click(cx.listener({
                        let (key, target) = (key.clone(), target.clone());
                        move |pane, _, window, cx| {
                            let model = typed.as_deref().unwrap_or_default();
                            match &key {
                                StrategyTarget::Agent(reg) => {
                                    pane.name_model(reg, &target, model, window, cx)
                                }
                                StrategyTarget::Cli {
                                    machine_id,
                                    source_runtime,
                                } => pane.name_cli_model(
                                    machine_id,
                                    source_runtime,
                                    &target,
                                    model,
                                    window,
                                    cx,
                                ),
                            }
                        }
                    })),
                );
            }
        }
        let mut menu = ui::menu()
            .id("accounts-strategy-menu")
            .w(px(t.size.accounts_cell))
            .occlude()
            .max_h(px(t.size.access_menu))
            .scrolls_y()
            .on_mouse_down_out(cx.listener({
                let key = key.clone();
                move |pane, _, _, cx| {
                    pane.planning = None;
                    pane.planning_dismissed = Some((key.clone(), std::time::Instant::now()));
                    cx.notify();
                }
            }))
            .child(ui::menu_heading(spec.heading))
            .children(items);
        if let Some(clear_label) = spec.clear_label {
            menu = menu.child(ui::menu_rule()).child(item(
                "strategy-clear".into(),
                false,
                clear_label.into(),
                Plan::Clear,
            ));
        }
        if spec.allow_timing {
            let trigger = spec.trigger;
            // The percentages offered, and the one set if it is another.
            let mut percentages = vec![80, 90, 95];
            if let Some(set) = trigger.used_pct
                && !percentages.contains(&set)
            {
                percentages.push(set);
                percentages.sort_unstable();
            }
            let mut graces = vec![0, 60, 300, 900];
            if !graces.contains(&spec.grace_seconds) {
                graces.push(spec.grace_seconds);
                graces.sort_unstable();
            }
            menu = menu
                .child(ui::menu_rule())
                .child(ui::menu_heading("WHEN"))
                .children(percentages.into_iter().map(|pct| {
                    let on = trigger.used_pct == Some(pct);
                    item(
                        format!("strategy-used-{pct}"),
                        on,
                        format!("At {pct}% used"),
                        Plan::UsedPct((!on).then_some(pct)),
                    )
                }))
                .child(item(
                    "strategy-exhausted".into(),
                    trigger.exhausted,
                    "When nothing is left".into(),
                    Plan::Exhausted(!trigger.exhausted),
                ))
                .child(item(
                    "strategy-expired-login".into(),
                    trigger.expired_login,
                    "When its login has ended".into(),
                    Plan::ExpiredLogin(!trigger.expired_login),
                ))
                .child(ui::menu_rule())
                .child(ui::menu_heading(spec.grace_heading))
                .children(graces.into_iter().map(|seconds| {
                    item(
                        format!("strategy-grace-{seconds}"),
                        spec.grace_seconds == seconds,
                        words::grace(seconds),
                        Plan::Grace(seconds),
                    )
                }));
        }
        // Kept inside the window, as the account menu is.
        gpui::deferred(
            div()
                .absolute()
                .top(relative(1.))
                .mt(px(t.space.s4))
                .left_0()
                .child(
                    gpui::anchored()
                        .snap_to_window_with_margin(px(t.space.s8))
                        .child(menu),
                ),
        )
        .with_priority(1)
    }
}

/// What Core says limits a CLI's accounts on the machine shown, and what
/// else to know of the CLI there, under its rows.
fn pool_reason(pane: &Pane, cx: &Context<Pane>, pool: &Pool) -> Option<Div> {
    let (t, c) = (tokens(), colors());
    let local = pane.chosen == pane.local();
    // What the owner has to do leads what there is to know.
    let notes: Vec<String> = pane
        .migration_note(&pool.runtime)
        .into_iter()
        .chain(words::pool_notes(
            pool,
            &pane.machine_name(&pane.chosen),
            local,
        ))
        .collect();
    if notes.is_empty() {
        return None;
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s2))
            .children(notes.iter().map(|note| {
                ui::text(div().text_color(c.muted), &t.text.meta)
                    .child(selection::text(pane, note, cx))
            })),
    )
}

/// The attention mark: "!" on the attention fill.
fn attention_glyph() -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex_shrink_0()
            .size(px(t.size.icon))
            .rounded_full()
            .bg(c.attention)
            .flex()
            .items_center()
            .justify_center()
            .text_color(c.on_attention),
        &t.text.key,
    )
    .font_weight(gpui::FontWeight::BOLD)
    .child("!")
}

/// A quiet line of explanation.
fn note(pane: &Pane, cx: &Context<Pane>, text: &str) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .items_center()
            .min_h(px(t.size.quick_list_row))
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(selection::text(pane, text, cx))
}
