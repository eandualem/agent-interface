//! Drawing the Accounts and Agents tabs.
use super::super::selection;
use super::{Change, Modelling, Pane, Plan, StrategyTarget, Tab, words};
use crate::desktop::{
    components::{self as ui, Button, Tone},
    design::{colors, tokens},
};
use agent_interface_roster::ProfileMachine;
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
        let key = self
            .selected_account()
            .map(|account| (self.chosen.clone(), account.id.clone()));
        if self.detail_scroll.0 != key {
            self.detail_scroll = (key, gpui::ScrollHandle::new());
        }
        if std::mem::take(&mut self.scroll_remove_notice) && self.remove_notice_inline().is_some() {
            self.detail_scroll.1.scroll_to_bottom();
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
                            Tab::Accounts => {
                                t.size.accounts_narrow
                                    + if pane.several() {
                                        t.size.accounts_machines
                                    } else {
                                        0.0
                                    }
                            }
                            Tab::Agents => {
                                t.size.accounts_starts * 2.0
                                    + t.size.accounts_cell
                                    + t.size.accounts_left
                                    + t.size.accounts_used
                                    + 4.0 * t.space.s16
                                    + 2.0 * t.space.s20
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
    /// The refusal text when it belongs to the account detail currently drawn,
    /// so it renders inline at the footer instead of the top strip.
    fn remove_notice_inline(&self) -> Option<&str> {
        let (machine, account) = self.notice_remove.as_ref()?;
        let shown = self.tab == Tab::Accounts
            && *machine == self.chosen
            && !self.offline(&self.chosen)
            && self
                .selected_account()
                .is_some_and(|shown| shown.id == *account)
            && (!self.narrow || self.account_opened());
        self.notice.as_deref().filter(|_| shown)
    }

    fn content(&self, cx: &mut Context<Self>) -> Div {
        let c = colors();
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
            .bg(c.surface)
            .child(self.scope())
            .children(self.machines.error.map(|message| {
                let retry = div()
                    .id("accounts-retry-machines")
                    .debug_selector(|| "accounts-retry-machines".into())
                    .child("Retry")
                    .on_click(cx.listener(|pane, _, _, cx| pane.read_machines(cx)));
                ui::column_strip(ui::notice("triangle-alert", message, Some(retry)))
            }))
            .children(self.migration.unread.then(|| {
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
                (self.tab == Tab::Agents && self.strategies.unread).then(|| {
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
                    .overflow_y_scroll()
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
    fn alerts_strip(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("accounts-alerts")
            .debug_selector(|| "accounts-alerts".into())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .max_h(relative(0.34))
            .overflow_y_scroll()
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

/// A bar `height` high, filled to `fraction`.
fn bar(fraction: f32, color: Rgba, height: f32) -> Div {
    let c = colors();
    div()
        .w_full()
        .h(px(height))
        .rounded(px(height / 2.0))
        .bg(c.field)
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(relative(fraction.clamp(0.0, 1.0)))
                .rounded(px(height / 2.0))
                .bg(color),
        )
}

/// No reading: a dashed track `height` high, never an empty bar that would
/// read as 0%.
fn track(height: f32) -> Div {
    let (t, c) = (tokens(), colors());
    div().w_full().h(px(height)).flex().items_center().child(
        div()
            .w_full()
            .h(px(0.0))
            .border_t(px(t.size.hairline))
            .border_dashed()
            .border_color(c.faint),
    )
}

/// An account row's caption, its session part in the attention colour
/// when low.
fn caption_text(caption: &words::Caption) -> gpui::StyledText {
    let Some(session) = &caption.session else {
        return gpui::StyledText::new(caption.text.clone());
    };
    let text = if caption.text.is_empty() {
        session.clone()
    } else {
        format!("{} · {session}", caption.text)
    };
    let start = text.len() - session.len();
    let styled = gpui::StyledText::new(text.clone());
    if !caption.session_low {
        return styled;
    }
    styled.with_highlights([(
        start..text.len(),
        gpui::HighlightStyle {
            color: Some(colors().attention_text.into()),
            ..gpui::HighlightStyle::default()
        },
    )])
}

/// A window nobody reports: a dashed ring with a question mark.
fn unknown_glyph() -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex_shrink_0()
            .size(px(t.size.icon))
            .rounded_full()
            .border(px(t.size.hairline + 0.5))
            .border_dashed()
            .border_color(c.muted)
            .flex()
            .items_center()
            .justify_center()
            .text_color(c.muted),
        &t.text.label,
    )
    .child("?")
}

/// An agent's mark: its initial on a small tile.
fn mark(name: &str) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex_shrink_0()
            .size(px(t.space.s20))
            .rounded(px(t.radius.row - 2.0))
            .bg(c.selected)
            .flex()
            .items_center()
            .justify_center()
            .text_color(c.text),
        &t.text.key,
    )
    .font_weight(gpui::FontWeight::SEMIBOLD)
    .child(words::initial(name))
}

/// The colour a bar is filled with.
fn fill_color(low: bool) -> Rgba {
    let c = colors();
    if low { c.attention } else { c.accent }
}

impl Pane {
    /// Keep both labels visible even when the narrow list gives way to detail.
    fn scope(&self) -> Div {
        let (t, c) = (tokens(), colors());
        let profile = self.connection.profile_name();
        let machine = self.machine_scope();
        let switch_tip = "Choose Open Usage under another profile in Settings → Profiles.";
        let label = |id: &'static str, text: String, detail: String| {
            ui::text(
                div().id(id).min_w_0().truncate().text_color(c.text_2),
                &t.text.label,
            )
            .child(text)
            .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(detail.clone())).into())
        };
        let profile_tip = format!("{profile} · {}", self.connection.identity().profile_id);
        let (machine_label, machine_tip) = if self.tab == Tab::Agents && self.several() {
            (machine.clone(), machine)
        } else {
            (
                format!("Machine · {machine}"),
                format!("{machine} · {}", self.chosen),
            )
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .h(px(t.size.view_bar))
            .px(px(t.space.s14))
            .border_b(px(t.size.hairline))
            .border_color(ui::rule())
            .child(label(
                "usage-profile",
                format!("Profile · {profile}"),
                profile_tip,
            ))
            .child(label("usage-machine", machine_label, machine_tip))
            .child(div().flex_1())
            .child(
                ui::link(div().id("usage-switch-profile"))
                    .debug_selector(|| "usage-switch-profile".into())
                    .child("Switch profile…")
                    .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(switch_tip)).into())
                    .on_click(|_, _, cx| crate::desktop::settings_window::show_profiles(cx)),
            )
    }

    fn accounts_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let body = self.machine_accounts(cx);
        let t = tokens();
        // Narrow, the machines are pills over the list, and give way to the
        // account once one is opened.
        if self.narrow {
            return div()
                .flex_1()
                .min_w_0()
                .w_full()
                .min_h_0()
                .flex()
                .flex_col()
                .when(self.several() && !self.account_opened(), |el| {
                    el.child(self.machine_pills(cx))
                })
                .child(body)
                .into_any_element();
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(
                div()
                    .w(px(t.size.accounts_machines))
                    .flex_shrink_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .border_r(px(t.size.hairline))
                    .border_color(ui::rule())
                    .child(
                        heading("MACHINES")
                            .h(px(t.size.view_toolbar))
                            .px(px(t.space.s18)),
                    )
                    .child(
                        div()
                            .id("accounts-machines")
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .gap(px(t.space.s2))
                            .px(px(t.space.s8))
                            .overflow_y_scroll()
                            .children(
                                self.listed()
                                    .iter()
                                    .map(|machine| self.machine_row(machine, cx)),
                            ),
                    )
                    .child(
                        ui::text(
                            div()
                                .flex_shrink_0()
                                .px(px(t.space.s18))
                                .py(px(t.space.s14))
                                .text_color(colors().muted),
                            &t.text.meta,
                        )
                        .child(selection::text(
                            self,
                            words::MACHINES_FOOT,
                            cx,
                        )),
                    ),
            )
            .child(body)
            .into_any_element()
    }

    /// Narrow, whether the shown account takes the list's place: not while
    /// another one asked for waits for its read, nor with its machine away,
    /// when the page in its place has no way back.
    fn account_opened(&self) -> bool {
        self.narrow
            && self.opened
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

    /// A machine in the machine column: its name, its accounts or when it
    /// was last seen, and how many accounts need the person.
    fn machine_row(&self, machine: &ProfileMachine, cx: &mut Context<Self>) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let local = machine.id == self.local();
        let offline = self.offline(&machine.id);
        let held = self.held_of(&machine.id);
        let selected = machine.id == self.chosen;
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
        let id = machine.id.clone();
        let selector = format!("accounts-machine-{id}");
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .h(px(t.size.accounts_machine_row))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .cursor_pointer()
            .when(selected, |el| el.bg(c.selected))
            .when(!selected, |el| el.hover(|el| el.bg(colors().hover)))
            .on_click(cx.listener(move |pane, _, _, cx| pane.choose_machine(id.clone(), cx)))
            .child(ui::icon(
                words::machine_icon(local),
                t.size.icon,
                if offline { c.muted } else { c.text_2 },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s2))
                    .child(
                        ui::text(
                            div()
                                .truncate()
                                .text_color(if offline { c.muted } else { c.text }),
                            &t.text.row_selected,
                        )
                        .child(self.machine_name(&machine.id)),
                    )
                    .child(ui::text(div().truncate().text_color(c.muted), &t.text.meta).child(sub)),
            )
            .children(state)
    }

    /// Narrow, the machines as a row of pills, with Add account at its end.
    fn machine_pills(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let pills = self.listed().into_iter().map(|machine| {
            let offline = self.offline(&machine.id);
            let attention = self.attention_on(&machine.id);
            let note = if offline {
                Some(
                    ui::text(div().text_color(c.muted), &t.text.meta)
                        .child("offline")
                        .into_any_element(),
                )
            } else {
                (attention > 0).then(|| attention_count(attention).into_any_element())
            };
            let id = machine.id.clone();
            let selector = format!("accounts-pill-{id}");
            ui::choice_pill(
                SharedString::from(selector.clone()),
                self.machine_name(&machine.id),
                machine.id == self.chosen,
            )
            .debug_selector(move || selector)
            .gap(px(t.space.s6))
            .children(note)
            .on_click(cx.listener(move |pane, _, _, cx| pane.choose_machine(id.clone(), cx)))
        });
        div()
            .id("accounts-pills")
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s4))
            .h(px(t.size.view_bar))
            .px(px(t.space.s14))
            .border_b(px(t.size.hairline))
            .border_color(ui::rule())
            .overflow_x_scroll()
            .children(pills)
            .child(div().flex_1())
            .children(self.add_link(cx))
    }

    /// Open the picker on the machine shown, including an unavailable target.
    fn add_link(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if !self.can_sign_in() {
            return None;
        }
        let writable = self.chosen != self.local() || self.writable(&self.chosen);
        Some(
            ui::link(div().id("accounts-add"))
                .debug_selector(|| "accounts-add".into())
                .child("+ Add account")
                .when(!writable, |el| {
                    el.opacity(colors().pane_dim).cursor_default()
                })
                .when(writable, |el| {
                    el.on_click(
                        cx.listener(|pane, _, window, cx| pane.add_account(None, window, cx)),
                    )
                }),
        )
    }

    /// The machine shown: its accounts and the one opened, or why they
    /// can't be shown.
    fn machine_accounts(&self, cx: &mut Context<Self>) -> AnyElement {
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
        if self.account_opened()
            && let Some(account) = self.selected_account()
        {
            let back = ui::back_button("accounts-back", self.machine_name(&self.chosen))
                .debug_selector(|| "accounts-back".into())
                .on_click(cx.listener(|pane, _, _, cx| {
                    pane.opened = false;
                    cx.notify();
                }));
            return div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .h(px(t.size.view_bar))
                        .px(px(t.space.s14))
                        .border_b(px(t.size.hairline))
                        .border_color(ui::rule())
                        .child(back),
                )
                .child(self.detail(account, snapshot, cx))
                .into_any_element();
        }
        // Narrow, the list takes the width; the account opens in its place.
        let list = div().id("accounts-list");
        #[cfg(test)]
        let list = self.measure(list, format!("{}-list", snapshot.machine));
        let mut list = list
            .min_w_0()
            .p(px(t.space.s8))
            .border_color(ui::rule())
            .when(!self.narrow, |el| {
                el.flex_shrink_0()
                    .w(px(t.size.accounts_list))
                    .h_full()
                    .border_r(px(t.size.hairline))
            })
            .when(self.narrow, |el| {
                el.flex_1().min_h_0().w_full().max_w_full()
            })
            .flex()
            .flex_col()
            .gap(px(t.space.s2))
            .overflow_y_scroll();
        if self.several() && !self.narrow {
            list = list.child(self.list_header(cx));
        }
        for pool in words::ordered(snapshot) {
            let label = words::runtime_label(&pool.runtime);
            let add = |id: String| {
                let runtime = pool.runtime.clone();
                ui::link(div().id(SharedString::from(id))).on_click(cx.listener(
                    move |pane: &mut Self, _: &gpui::ClickEvent, window, cx| {
                        pane.add_account(Some(runtime.clone()), window, cx)
                    },
                ))
            };
            let can = self.signs_in(&self.chosen, &pool.runtime);
            let plus = (can && !pool.items.is_empty()).then(|| {
                add(format!("account-add-{}", pool.runtime))
                    .pr(px(t.space.s10))
                    .child("+ Add account")
            });
            list = list.child(
                heading(label.to_uppercase())
                    .h(px(t.size.row))
                    .pt(px(t.space.s6))
                    .pl(px(t.space.s10))
                    .flex()
                    .justify_between()
                    .children(plus),
            );
            if pool.items.is_empty() {
                list = list.child(empty_pool(self, cx, pool).when(can, |el| {
                    el.child(
                        add(format!("account-sign-in-{}", pool.runtime))
                            .pl(px(t.size.icon + t.space.s8))
                            .child("Add account"),
                    )
                }));
            }
            for account in &pool.items {
                list = list.child(self.account_row(account, pool, cx));
            }
            if !pool.items.is_empty() {
                // Under the names, past each row's mark.
                list = list.children(pool_reason(self, cx, pool).map(|reason| {
                    reason
                        .pl(px(t.space.s10 + t.size.icon + t.space.s8))
                        .pr(px(t.space.s10))
                        .pb(px(t.space.s6))
                }));
            }
        }
        // A single list belongs directly in the vertical stack. A horizontal
        // flex parent would let long, unwrapped captions set its minimum width.
        let stack = div().flex_1().min_h_0().min_w_0().flex().flex_col();
        if self.narrow {
            return stack.w_full().child(list).into_any_element();
        }
        let detail = match self.selected_account() {
            Some(account) => self.detail(account, snapshot, cx).into_any_element(),
            None => div()
                .flex_1()
                .child(ui::empty_state(
                    ui::empty_tile("users", c.selected, c.muted),
                    "No accounts yet",
                    format!(
                        "Accounts signed in on {} show here.",
                        words::on_machine(
                            &self.machine_name(&snapshot.machine),
                            snapshot.machine == self.local()
                        )
                    ),
                ))
                .into_any_element(),
        };
        let columns = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .child(list)
            .child(detail);
        stack.child(columns).into_any_element()
    }

    /// Over the list, with several machines: the machine shown, its tag and
    /// Add account.
    fn list_header(&self, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let local = self.chosen == self.local();
        let tag = self
            .listed_machine(&self.chosen)
            .map(|machine| machine.name)
            .filter(|name| !name.trim().is_empty());
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.view_toolbar))
            .px(px(t.space.s10))
            .child(ui::icon(
                words::machine_icon(local),
                t.size.icon - 2.0,
                c.text_2,
            ))
            .child(
                ui::text(div().flex_shrink_0().text_color(c.text), &t.text.card_title)
                    .child(self.machine_name(&self.chosen)),
            )
            .children(tag.map(|tag| ui::machine_tag(&tag, false)))
            .child(div().flex_1())
            .children(self.add_link(cx))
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

    fn account_row(&self, account: &Account, pool: &Pool, cx: &mut Context<Self>) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        // The one window the row reads, which its warning is about.
        let tight = words::tightest(&account.quota);
        let quota = &*tight.quota;
        let left = words::week_left(quota);
        let reported = words::has_week(quota) || words::has_session(quota);
        let selected = self.selected.as_deref() == Some(account.id.as_str());
        let id = account.id.clone();
        let glyph = if words::needs_attention(quota) {
            attention_glyph().into_any_element()
        } else if !reported && quota.observed_at.is_some() {
            unknown_glyph().into_any_element()
        } else if left.fraction.is_some() && quota.fresh && quota.state == QuotaState::Healthy {
            ui::icon("circle-check", t.size.icon, c.ok).into_any_element()
        } else {
            div()
                .size(px(t.size.icon))
                .flex_shrink_0()
                .into_any_element()
        };
        let stale = !quota.fresh && quota.state != QuotaState::Limited;
        let figure = if !reported {
            c.muted
        } else if left.low {
            c.attention_text
        } else if stale {
            c.text_2
        } else {
            c.text
        };
        // Never an empty bar: no reading is a dashed track.
        let meter = match left.fraction {
            Some(fraction) if quota.state != QuotaState::SignedOut => {
                let fill = if left.low {
                    c.attention
                } else if stale {
                    c.faint
                } else {
                    c.accent
                };
                bar(fraction, fill, t.space.s4)
            }
            _ => track(t.space.s4),
        };
        let now = chrono::Utc::now();
        let caption = words::caption(account, now);
        let tag = words::row_tag(account, pool).map(|(tag, attention)| {
            ui::tag(
                tag,
                if attention {
                    Tone::Attention
                } else {
                    Tone::Tag
                },
            )
        });
        let is_default = pool.default_account_id.as_deref() == Some(account.id.as_str());
        let label = if is_default {
            format!("{}, Default", account.label)
        } else {
            account.label.clone()
        };
        let row = div()
            .id(SharedString::from(format!("account-{}", account.id)))
            .role(gpui::accesskit::Role::Button)
            .aria_label(label.clone())
            .tooltip(move |_, cx| {
                cx.new(|_| ui::Tip::new(label.clone()).max_width(260.))
                    .into()
            });
        let name = div().id(SharedString::from(format!("account-name-{}", account.id)));
        let status = div().id(SharedString::from(format!("account-status-{}", account.id)));
        #[cfg(test)]
        let (row, name, status) = {
            let selector = format!("account-row-{}", account.id);
            let key = format!("{}-{}-{}", self.chosen, pool.runtime, account.id);
            (
                self.measure(row.debug_selector(move || selector), format!("{key}-row")),
                self.measure(name, format!("{key}-name")),
                self.measure(status, format!("{key}-status")),
            )
        };
        row.flex_shrink_0()
            .min_w_0()
            .w_full()
            .max_w_full()
            .min_h(px(t.size.accounts_row))
            .py(px(t.space.s6))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(t.space.s6))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .cursor_pointer()
            .when(selected, |el| el.bg(c.selected))
            .when(!selected, |el| el.hover(|el| el.bg(colors().hover)))
            .on_click(cx.listener(move |pane, _, _, cx| pane.select(id.clone(), cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .min_w_0()
                    .w_full()
                    .child(glyph)
                    .child(
                        name.flex_1().min_w_0().child(
                            ui::text(div().text_color(c.text), &t.text.row_selected)
                                .child(account.label.clone()),
                        ),
                    ),
            )
            .child(
                status
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(t.space.s6))
                    .children(tag)
                    .children(
                        words::state_tag(quota)
                            .filter(|_| is_default)
                            .map(|state| ui::tag(state, Tone::Attention)),
                    )
                    .child(div().flex_1())
                    .child(
                        ui::text(
                            div()
                                .flex_shrink_0()
                                .font_family(t.font.mono.clone())
                                .text_color(figure),
                            &t.text.meta,
                        )
                        .child(words::row_figure(&account.quota)),
                    ),
            )
            .child(meter)
            .child(
                ui::text(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_color(c.muted),
                    &t.text.meta,
                )
                .child(caption_text(&caption)),
            )
            // Some models' own limit, beside the account's: in the
            // attention colour only while Core's alert about it stands,
            // since Core knows whether any agent uses those models.
            .children(
                words::scoped_limits(&account.quota, now)
                    .into_iter()
                    .map(|(group, line)| {
                        let alerted =
                            words::limit_alerted(&self.alerts.list, &self.chosen, account, group);
                        ui::text(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(if alerted { c.attention_text } else { c.muted }),
                            &t.text.meta,
                        )
                        .child(line)
                    }),
            )
    }

    fn detail(
        &self,
        account: &Account,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let now = chrono::Utc::now();
        let writable = self.writable(&self.chosen);
        let pool = snapshot
            .runtimes
            .iter()
            .find(|pool| pool.runtime == account.runtime);
        let local = snapshot.machine == self.local();
        let place = self
            .listed_machine(&self.chosen)
            .map(|machine| machine.name)
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| self.machine_name(&self.chosen));
        let field = self
            .renaming
            .as_ref()
            .filter(|renaming| renaming.account == account.id)
            .map(|renaming| renaming.field.clone());
        let refreshing = self.shown().reading || self.shown().asking;
        let name = match field {
            Some(field) => div()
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
                )
                .into_any_element(),
            None => ui::text(
                div().min_w_0().max_w_full().text_color(c.text),
                &t.text.card_title,
            )
            .child(selection::text(self, &account.label, cx))
            .into_any_element(),
        };
        let renaming = self.renaming.is_some();
        let title = div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .min_h(px(t.size.view_toolbar))
            .child(name)
            .children(
                pool.and_then(|pool| words::role_long(account, pool))
                    .map(|tag| ui::tag(tag, Tone::Tag)),
            )
            .children(words::state_tag(&account.quota).map(|tag| ui::tag(tag, Tone::Attention)))
            .child(div().flex_1())
            .when(!renaming, |el| {
                let rename = account.clone();
                el.child(
                    ui::button("account-rename", "Rename", Button::Quiet)
                        .when(!writable, |el| el.opacity(c.pane_dim).cursor_default())
                        .when(writable, |el| {
                            el.on_click(cx.listener(move |pane, _, window, cx| {
                                pane.rename(&rename, window, cx)
                            }))
                        }),
                )
                // Only where Core holds readings: Refresh asks Core to refresh
                // the machine's accounts (`POST /api/runtime-accounts/refresh`,
                // reusing recent readings) and reads the machine again.
                .when(pool.is_some_and(|pool| pool.capabilities.quota), |el| {
                    el.child(
                        ui::button(
                            "account-refresh",
                            if refreshing {
                                "Refreshing…"
                            } else {
                                "Refresh"
                            },
                            Button::Quiet,
                        )
                        .on_click(cx.listener(|pane, _, _, cx| pane.refresh(cx))),
                    )
                })
            })
            .when(
                pool.is_some_and(|pool| {
                    pool.default_account_id.as_deref() != Some(account.id.as_str())
                }) && account.quota.state != QuotaState::SignedOut,
                |el| {
                    let id = account.id.clone();
                    el.child(
                        ui::button("account-make-default", "Make default", Button::Secondary)
                            .debug_selector(|| "account-make-default".into())
                            .when(!writable, |el| el.opacity(c.pane_dim).cursor_default())
                            .when(writable, |el| {
                                el.on_click(cx.listener(move |pane, _, _, cx| {
                                    pane.send(pane.machine(), Change::MakeDefault(id.clone()), cx)
                                }))
                            }),
                    )
                },
            );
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
                .pb(px(t.space.s6))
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
        let quota = &account.quota;
        let signed_out = quota.state == QuotaState::SignedOut;
        let window = |label: &str, left: words::Left, reset: String| {
            let label = SharedString::from(label.to_owned());
            let stale = signed_out || (!quota.fresh && quota.state != QuotaState::Limited);
            let reported = left.fraction.is_some();
            let figure = if !reported && !left.low {
                c.muted
            } else if left.low && !signed_out {
                c.attention_text
            } else if stale {
                c.text_2
            } else {
                c.text
            };
            let text = match left.fraction {
                Some(fraction) if signed_out || stale => {
                    format!("{}% left", (fraction * 100.0).round() as i64)
                }
                _ => left.text.clone(),
            };
            let fill = if left.low && !signed_out {
                c.attention
            } else if stale {
                c.faint
            } else {
                c.accent
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s8))
                .px(px(t.space.s14))
                .py(px(t.space.s12))
                .rounded(px(t.radius.card))
                .bg(c.panel)
                .child(
                    ui::text(
                        // The reset goes under the label where a tile is
                        // too narrow for both; the figures of a row stay
                        // level whichever of its tiles do that.
                        div()
                            .flex()
                            .flex_grow(1.)
                            .flex_wrap()
                            .content_start()
                            .gap_x(px(t.space.s8))
                            .text_color(c.muted),
                        &t.text.status,
                    )
                    .child(div().flex_1().whitespace_nowrap().child(label))
                    .child(
                        ui::text(div().max_w_full(), &t.text.meta)
                            .child(selection::text(self, &reset, cx)),
                    ),
                )
                .child(
                    ui::text(div().text_color(figure), &t.text.figure)
                        .child(selection::text(self, &text, cx)),
                )
                .child(match left.fraction {
                    Some(fraction) => bar(fraction, fill, t.space.s8),
                    None => track(t.space.s8),
                })
        };
        // Only the windows the subscription has: a reading or a reset.
        // Signed out, only the week as last known, faded.
        let mut tiles = div()
            .flex()
            .when(self.narrow, |el| el.flex_col())
            .gap(px(t.space.s10));
        if signed_out {
            if let Some(pct) = quota.week_left() {
                tiles = tiles.child(window(
                    "This week",
                    words::Left {
                        text: String::new(),
                        fraction: Some((pct / 100.0) as f32),
                        low: false,
                    },
                    words::last_known(quota),
                ));
            }
        } else {
            if words::has_session(quota) {
                tiles = tiles.child(window(
                    "This session",
                    words::session_left(quota),
                    words::session_reset(quota, now),
                ));
            }
            if words::has_week(quota) {
                tiles = tiles.child(window(
                    "This week",
                    words::week_left(quota),
                    words::week_reset(quota),
                ));
            }
        }
        // Every window Core reports, under the provider's name for each
        // group when it names one.
        let groups = words::groups(quota, now).filter(|_| !signed_out);
        let reported = match &groups {
            Some(groups) => !groups.is_empty(),
            None => words::has_week(quota) || words::has_session(quota),
        };
        if let Some(groups) = groups {
            tiles = div().flex().flex_col().gap(px(t.space.s10));
            for group in groups {
                let mut row = div()
                    .flex()
                    .when(self.narrow, |el| el.flex_col())
                    .gap(px(t.space.s10));
                for tile in group.tiles {
                    row = row.child(window(&tile.label, tile.left, tile.reset));
                }
                tiles = tiles.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s6))
                        .children(group.label.map(|label| {
                            ui::text(div().text_color(c.muted), &t.text.status)
                                .child(selection::text(self, &label, cx))
                        }))
                        .child(row),
                );
            }
        }
        let left = if !signed_out && !reported {
            ui::text(div().text_color(c.text_2), &t.text.body).child(selection::text(
                self,
                &words::nothing_reported(account),
                cx,
            ))
        } else {
            tiles
        };
        let under = words::under(account, reported);
        let under = under.map(|text| note(self, cx, &text));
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
                    .items_center()
                    .gap(px(t.space.s14))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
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
                            ui::button("account-callout-sign-in", "Sign in again", Button::Primary)
                                .debug_selector(|| "account-callout-sign-in".into())
                                .when(!writable, |el| el.opacity(c.pane_dim).cursor_default())
                                .when(writable, |el| {
                                    el.on_click(cx.listener(move |pane, _, window, cx| {
                                        pane.sign_in_again(&renew, window, cx)
                                    }))
                                }),
                        )
                    })
                    .when(!renewable && can_add, |el| {
                        el.child(
                            ui::button(
                                "account-callout-add-account",
                                "+ Add account",
                                Button::Primary,
                            )
                            .debug_selector(|| "account-callout-add-account".into())
                            .when(!writable, |el| el.opacity(c.pane_dim).cursor_default())
                            .when(writable, |el| {
                                el.on_click(cx.listener(move |pane, _, window, cx| {
                                    pane.add_account(Some(runtime.clone()), window, cx)
                                }))
                            }),
                        )
                    }),
            )
            .mb(px(t.space.s10))
        });
        div()
            .id(SharedString::from(format!("account-detail-{}", account.id)))
            .track_scroll(&self.detail_scroll.1)
            .when(self.narrow, |el| el.w_full())
            .flex_1()
            .min_w_0()
            .h_full()
            .px(px(t.space.s20))
            .pb(px(t.space.s14))
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .child(title)
            .child(whose)
            .children(callout)
            .child(heading("WHAT IS LEFT"))
            .child(left)
            .children(under)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(t.space.s10))
                    .mt(px(t.space.s18))
                    .child(heading("USAGE THIS WEEK"))
                    .child(
                        ui::link(div().id("account-choose-agents-head"))
                            .child("Assign accounts")
                            .on_click(
                                cx.listener(|_, _, _, cx| cx.emit(super::ShowTab(Tab::Agents))),
                            ),
                    ),
            )
            .child(self.used_by(account, snapshot, cx))
            .child(div().flex_1().min_h(px(t.space.s18)))
            .children(self.remove_notice_inline().map(|text| {
                div()
                    .id("account-remove-notice")
                    .debug_selector(|| "account-remove-notice".into())
                    .flex_shrink_0()
                    .mb(px(t.space.s10))
                    .child(ui::notice_with(
                        "triangle-alert",
                        selection::text(self, text, cx),
                        None,
                    ))
            }))
            .child(self.footer(account, snapshot, cx))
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
            rows = rows.child(
                ui::text(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s10))
                        .h(px(t.size.quick_list_row)),
                    &t.text.status,
                )
                .child(mark(&share.agent))
                .child(ui::mono_with(selection::text(self, &share.agent, cx)).text_color(c.text))
                .children(
                    words::share_note(share, account, snapshot)
                        .map(|note| ui::text(div().text_color(c.muted), &t.text.meta).child(note)),
                )
                .child(div().flex_1())
                .children(pct.map(|pct| {
                    div().w(px(t.size.accounts_share)).child(bar(
                        (pct / 100.0) as f32,
                        c.accent,
                        t.size.meter,
                    ))
                }))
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
                        &pct.map_or_else(|| "—".to_owned(), |pct| format!("{}%", pct.round())),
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
        if self.removing.as_deref() == Some(account.id.as_str()) {
            let id = account.id.clone();
            // Named, and sent to, the machine the account is on.
            let on = self.chosen.clone();
            let from = words::on_machine(&self.machine_name(&on), local);
            return row
                .child(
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
                    ui::button("account-remove-cancel", "Cancel", Button::Quiet).on_click(
                        cx.listener(|pane, _, _, cx| {
                            pane.removing = None;
                            cx.notify();
                        }),
                    ),
                )
                .child(
                    ui::button("account-remove-confirm", "Remove", Button::Danger)
                        .debug_selector(|| "account-remove-confirm".into())
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.send(on.clone(), Change::Remove(id.clone()), cx)
                        })),
                );
        }
        let id = account.id.clone();
        let writable = self.writable(&self.chosen);
        let renewable = snapshot.renewable(&account.runtime, local);
        let renew = account.clone();
        row.child(
            div()
                .flex_1()
                .child(selection::text(self, &words::kept_on(snapshot, local), cx)),
        )
        .when(
            renewable && account.quota.state != QuotaState::SignedOut,
            |el| {
                el.child(
                    ui::link(div().id("account-sign-in-again"))
                        .child("Renew login")
                        .when(!writable, |el| el.opacity(c.pane_dim))
                        .when(writable, |el| {
                            el.on_click(cx.listener(move |pane, _, window, cx| {
                                pane.sign_in_again(&renew, window, cx)
                            }))
                        }),
                )
            },
        )
        .child(
            div()
                .id("account-remove")
                .debug_selector(|| "account-remove".into())
                .text_color(c.attention_text)
                .when(!writable, |el| el.opacity(c.pane_dim))
                .when(writable, |el| {
                    el.cursor_pointer()
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.removing = Some(id.clone());
                            cx.notify();
                        }))
                })
                .child("Remove"),
        )
    }

    fn agents_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let several = self.several();
        let machines: Vec<ProfileMachine> = if several {
            self.listed()
        } else {
            self.listed().into_iter().take(1).collect()
        };
        let mut table = div()
            .id("accounts-agents")
            .flex_1()
            .min_h_0()
            .px(px(t.space.s20))
            .py(px(t.space.s14))
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .child(
                ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.status).child(
                    words::agents_lead(
                        machines
                            .iter()
                            .map(|machine| self.held_of(&machine.id).snapshot.as_ref()),
                        several,
                    ),
                ),
            )
            .when(!self.strategies.migration_notices.is_empty(), |el| {
                el.child(
                    div()
                        .id("accounts-strategy-migration-notices")
                        .debug_selector(|| "accounts-strategy-migration-notices".into())
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .gap(px(t.space.s4))
                        .mt(px(t.space.s8))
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
        let mut any = false;
        for machine in machines {
            let held = self.held_of(&machine.id);
            if several {
                let count = held.snapshot.as_ref().map(|snapshot| snapshot.agents.len());
                table = table.child(self.machine_section(&machine, count, cx));
            }
            let cli_rows: Vec<&CliStrategy> = self
                .strategies
                .cli_list
                .iter()
                .filter(|entry| entry.machine_id == machine.id)
                .collect();
            if !cli_rows.is_empty() {
                table = table.child(self.cli_strategies_section(&cli_rows, cx));
            }
            let offline = self.offline(&machine.id);
            let Some(snapshot) = &held.snapshot else {
                let why = if offline {
                    Some(words::offline_agents(&self.machine_name(&machine.id)))
                } else {
                    held.error.clone()
                };
                table = table.children(why.map(|why| note(self, cx, &why)));
                continue;
            };
            // What was read before it went offline, said to be so.
            if offline {
                table = table.child(note(
                    self,
                    cx,
                    &words::offline_cached(&self.machine_name(&machine.id)),
                ));
            }
            let mut shown = false;
            for pool in words::ordered(snapshot) {
                let agents: Vec<&Binding> = snapshot
                    .agents
                    .iter()
                    .filter(|binding| binding.runtime == pool.runtime)
                    .collect();
                if agents.is_empty() {
                    continue;
                }
                if !shown && !self.narrow {
                    table = table.child(
                        columns(
                            heading("AGENT"),
                            heading("MODE"),
                            heading("ACCOUNT AT NEXT START"),
                            heading("LEFT NOW"),
                            heading("USED THIS WEEK"),
                        )
                        .h(px(t.size.row))
                        .mt(px(t.space.s10)),
                    );
                }
                (any, shown) = (true, true);
                table = table.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(t.space.s10))
                        .flex_wrap()
                        .min_h(px(t.size.row))
                        .pt(px(t.space.s6))
                        .border_t(px(t.size.hairline))
                        .border_color(ui::rule())
                        .child(heading(words::runtime_label(&pool.runtime).to_uppercase()))
                        .child(ui::text(div().text_color(c.muted), &t.text.meta).child(
                            selection::text(self, &words::default_note(pool, snapshot), cx),
                        )),
                );
                for binding in agents {
                    table = table.child(self.agent_row(&machine.id, binding, pool, snapshot, cx));
                }
            }
            if several && !shown {
                let on =
                    words::on_machine(&self.machine_name(&machine.id), machine.id == self.local());
                table = table.child(note(
                    self,
                    cx,
                    &format!("No agents for these CLIs on {on}."),
                ));
            }
        }
        if !any && !several {
            table = table.child(note(self, cx, "No agents for these CLIs yet."));
        }
        table.into_any_element()
    }

    /// A machine's heading on the Agents tab.
    fn machine_section(
        &self,
        machine: &ProfileMachine,
        agents: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let offline = self.offline(&machine.id);
        let name = self.machine_name(&machine.id);
        let count = match agents {
            Some(1) => "1 agent".to_owned(),
            Some(n) => format!("{n} agents"),
            None => String::new(),
        };
        let note = if machine.id == self.local() || count.is_empty() {
            count
        } else {
            format!("{count} · an agent can only use accounts on its own machine")
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.view_toolbar))
            .mt(px(t.space.s14))
            .child(ui::icon(
                words::machine_icon(machine.id == self.local()),
                t.size.icon,
                if offline { c.muted } else { c.text_2 },
            ))
            .child(
                ui::text(
                    div().text_color(if offline { c.muted } else { c.text }),
                    &t.text.group_title,
                )
                .child(selection::text(self, &name, cx)),
            )
            .child(ui::machine_tag(&machine.name, offline))
            .child(
                ui::text(div().min_w_0().truncate().text_color(c.muted), &t.text.meta)
                    .child(selection::text(self, &note, cx)),
            )
    }

    fn agent_row(
        &self,
        machine: &str,
        binding: &Binding,
        pool: &Pool,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let cell = words::agent_cell(binding, snapshot);
        let key = (
            machine.to_owned(),
            binding.registration_id.clone(),
            binding.runtime.clone(),
        );
        let pinnable = self.pinnable(machine, &binding.registration_id, &binding.runtime);
        let open = pinnable && self.menu.as_ref() == Some(&key);
        let writable = self.writable(machine);
        let selector = format!(
            "agent-account-{}-{}-{}",
            machine, binding.registration_id, binding.runtime
        );
        let button = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .role(gpui::accesskit::Role::Button)
            .aria_label(format!(
                "{} · {} · {}",
                binding.agent, cell.primary, cell.secondary
            ))
            .flex()
            .min_w_0()
            .items_center()
            .gap(px(t.space.s8))
            .min_h(px(t.size.icon_button + t.space.s2))
            .py(px(t.space.s4))
            .pl(px(t.space.s10))
            .pr(px(t.space.s8))
            .rounded(px(t.radius.row))
            .border(px(t.size.hairline))
            .border_color(if open { c.focus } else { c.line_strong })
            .bg(c.panel)
            .child(ui::icon(
                if cell.pinned { "pin" } else { "repeat" },
                t.size.icon - 2.0,
                c.muted,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        ui::text(div().text_color(c.text), &t.text.status)
                            .child(cell.primary.clone()),
                    )
                    .child(
                        ui::text(div().text_color(c.muted), &t.text.meta)
                            .child(cell.secondary.clone()),
                    ),
            )
            .when(pinnable, |el| {
                el.child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted))
            });
        let button = if pinnable {
            let key = key.clone();
            button
                .cursor_pointer()
                .on_click(cx.listener(move |pane, _, _, cx| {
                    let dismissed = ui::just_dismissed(&mut pane.dismissed, key.clone());
                    pane.menu = if pane.menu.as_ref() == Some(&key) || dismissed {
                        None
                    } else {
                        Some(key.clone())
                    };
                    cx.notify();
                }))
        } else {
            button.opacity(c.pane_dim)
        };
        let restart = binding
            .next_account_id
            .clone()
            .filter(|_| super::restartable(snapshot, binding))
            .map(|next_account_id| Change::Restart {
                selection: Selection {
                    registration_id: binding.registration_id.clone(),
                    runtime: binding.runtime.clone(),
                    mode: binding.mode.clone(),
                    next_account_id,
                },
            });
        let restarting = self
            .restarts
            .contains_key(&(binding.registration_id.clone(), binding.runtime.clone()));
        // A restart held shows until its job ends, whatever the binding
        // says meanwhile.
        let moves = (cell.moves.is_some() || restarting).then(|| {
            ui::text(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(t.space.s8))
                    .flex_wrap()
                    .text_color(if binding.pending_until_restart {
                        c.attention_text
                    } else {
                        c.muted
                    }),
                &t.text.meta,
            )
            .when_some(cell.moves.clone(), |el, moves| {
                el.child(div().min_w_0().child(moves))
            })
            .when(self.narrow, |el| el.flex_col().items_start())
            .when(restarting, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_color(c.muted)
                        .child("Restarting…"),
                )
            })
            .when(
                !restarting
                    && binding.mode_pending_until_restart
                    && super::can_move(snapshot, binding),
                |el| {
                    el.child(
                        div()
                            .min_w_0()
                            .text_color(c.muted)
                            .child(words::mode_holds_restart(&binding.agent)),
                    )
                },
            )
            .when_some(
                restart.filter(|_| !restarting && writable),
                |el, restart| {
                    let on = machine.to_owned();
                    el.child(
                        ui::link(div().id(SharedString::from(format!(
                            "agent-restart-{}",
                            binding.registration_id
                        ))))
                        .flex_shrink_0()
                        .child("Restart now")
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.send(on.clone(), restart.clone(), cx)
                        })),
                    )
                },
            )
        });
        let trigger = div().relative().child(button).when(open, |el| {
            el.child(self.pin_menu(machine, binding, pool, snapshot, cx))
        });
        let account = div()
            .flex()
            .flex_col()
            .min_w_0()
            .gap(px(t.space.s2))
            .child(trigger)
            .children(
                words::mode_reason(
                    pool,
                    &binding.mode,
                    &self.machine_name(machine),
                    machine == self.local(),
                )
                .filter(|_| !pool.items.is_empty())
                .map(|why| {
                    ui::text(div().text_color(c.muted), &t.text.meta)
                        .child(selection::text(self, &why, cx))
                }),
            )
            .children(moves)
            .children(
                self.strategy(&binding.registration_id)
                    .map(|entry| self.strategy_cell(entry, binding, cx)),
            );
        // What is left this week on the account it runs on, else the one
        // it starts on next.
        let on = words::quota_account(binding).and_then(|id| snapshot.account(id));
        let left = on.map(|account| words::week_left(&words::tightest(&account.quota).quota));
        let left = div()
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .min_w_0()
            .children(
                left.as_ref()
                    .and_then(|left| left.fraction)
                    .map(|fraction| {
                        div().flex_1().child(bar(
                            fraction,
                            fill_color(left.as_ref().is_some_and(|left| left.low)),
                            t.size.meter,
                        ))
                    }),
            )
            .child(
                ui::text(
                    div()
                        .flex_shrink_0()
                        .font_family(t.font.mono.clone())
                        .text_color(if left.as_ref().is_some_and(|left| left.low) {
                            c.attention_text
                        } else {
                            c.text_2
                        }),
                    &t.text.meta,
                )
                .child(selection::text(
                    self,
                    &left.map_or_else(|| "—".to_owned(), |left| left.text),
                    cx,
                )),
            );
        let share = words::agent_share(binding, snapshot);
        let agent = div()
            .flex()
            .items_center()
            .gap(px(t.space.s10))
            .min_w_0()
            .child(mark(&binding.agent))
            .child(ui::mono_with(selection::text(self, &binding.agent, cx)).text_color(c.text));
        let mode = ui::text(div().text_color(c.muted), &t.text.meta).child(selection::text(
            self,
            &words::agent_mode(binding),
            cx,
        ));
        let used = div()
            .flex()
            .items_center()
            .gap(px(t.space.s10))
            .children(share.map(|pct| {
                div()
                    .flex_1()
                    .child(bar((pct / 100.0) as f32, c.text_2, t.size.meter))
            }))
            .child(
                ui::text(
                    div()
                        .w(px(t.space.s28 + t.space.s12))
                        .flex()
                        .justify_end()
                        .font_family(t.font.mono.clone())
                        .text_color(c.text_2),
                    &t.text.meta,
                )
                .child(selection::text(
                    self,
                    &share.map_or_else(|| "—".to_owned(), |pct| format!("{}%", pct.round())),
                    cx,
                )),
            );
        if self.narrow {
            let stat = |label: &'static str, value: Div| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(ui::text(div().text_color(c.muted), &t.text.meta).child(label))
                    .child(value.flex_1())
            };
            return div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .py(px(t.space.s10))
                .gap(px(t.space.s6))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(t.space.s10))
                        .child(agent)
                        .child(mode),
                )
                .child(account)
                .child(stat("Left now", left))
                .child(stat("Used this week", used));
        }
        columns(agent, mode, account, left, used)
            .min_h(px(t.size.slot_row))
            .py(px(t.space.s4))
    }

    /// The menu choosing an agent's account: the default, or always one
    /// account of its own machine.
    fn pin_menu(
        &self,
        machine: &str,
        binding: &Binding,
        pool: &Pool,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let key = (
            machine.to_owned(),
            binding.registration_id.clone(),
            binding.runtime.clone(),
        );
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
        if !pool.items.is_empty() || pinned.is_some() {
            let follow = pool.default_account_id.as_deref().map_or_else(
                || "Use default (none set)".to_owned(),
                |id| format!("Use default · {}", words::label(snapshot, id)),
            );
            items.push(
                choice("pin-follow-default".into(), pinned.is_none(), follow).on_click(pin(None)),
            );
        }
        for account in &pool.items {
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
        let add = self.signs_in(machine, &pool.runtime).then(|| {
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
                                .w(px(if self.narrow {
                                    t.size.accounts_list - t.space.s20
                                } else {
                                    t.size.accounts_cell
                                }))
                                .occlude()
                                .max_h(px(t.size.access_menu))
                                .overflow_y_scroll()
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
                                .child(
                                    ui::text(
                                        div()
                                            .px(px(t.space.s10))
                                            .py(px(t.space.s6))
                                            .max_w(px(t.size.accounts_cell))
                                            .text_color(c.muted),
                                        &t.text.meta,
                                    )
                                    .child(words::pin_note(&binding.agent)),
                                ),
                        ),
                ),
        )
        .with_priority(1)
    }
}

/// A choice in an agent's menu, checked when it is the one in force. Its
/// label wraps, so distinguishing suffixes stay visible on narrow displays.
fn menu_choice(id: String, checked: bool, label: String) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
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
        .hover(|el| el.bg(colors().selected))
        .child(
            div()
                .w(px(t.size.icon))
                .flex_shrink_0()
                .children(checked.then(|| ui::icon("check", t.size.icon, c.accent))),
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
    /// Per-CLI strategies returned by Core for one machine, shown before that
    /// machine's agent list.
    fn cli_strategies_section(&self, rows: &[&CliStrategy], cx: &mut Context<Self>) -> Div {
        let t = tokens();
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .mt(px(t.space.s8))
            .pt(px(t.space.s6))
            .border_t(px(t.size.hairline))
            .border_color(ui::rule())
            .gap(px(t.space.s4))
            .child(
                div()
                    .flex()
                    .items_center()
                    .min_h(px(t.size.row))
                    .child(heading("BY CLI \u{b7} WHEN AN ACCOUNT GIVES OUT")),
            )
            .children(rows.iter().map(|entry| self.cli_strategy_row(entry, cx)))
    }

    /// Dropdown trigger button for a CLI or agent strategy row.
    fn strategy_trigger(
        &self,
        selector: String,
        key: &StrategyTarget,
        plannable: bool,
        attention: bool,
        text: String,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        ui::text(
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .role(gpui::accesskit::Role::Button)
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(t.space.s4))
                .text_color(if attention { c.attention_text } else { c.muted }),
            &t.text.meta,
        )
        .child(div().min_w_0().child(text))
        .when(plannable, |el| {
            let key = key.clone();
            el.cursor_pointer()
                .child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted))
                .on_click(cx.listener(move |pane, _, _, cx| {
                    let dismissed = ui::just_dismissed(&mut pane.planning_dismissed, key.clone());
                    pane.menu = None;
                    pane.planning = if pane.planning.as_ref() == Some(&key) || dismissed {
                        None
                    } else {
                        Some(key.clone())
                    };
                    cx.notify();
                }))
        })
    }

    /// One `(machine_id, source_runtime)` CLI strategy row.
    fn cli_strategy_row(&self, entry: &CliStrategy, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let key = StrategyTarget::Cli {
            machine_id: entry.machine_id.clone(),
            source_runtime: entry.source_runtime.clone(),
        };
        let plannable = self.cli_plannable(&entry.machine_id, &entry.source_runtime);
        let open = plannable && self.planning.as_ref() == Some(&key);
        let saving = self.strategies.saving.as_ref() == Some(&key);
        let offline = self.offline(&entry.machine_id);
        let label = words::runtime_label(&entry.source_runtime);
        let cell = if let Some(modelling) = self
            .modelling
            .as_ref()
            .filter(|modelling| modelling.target == key)
        {
            self.strategy_model_field(modelling, cx)
        } else {
            let line = self.strategy_trigger(
                format!("cli-strategy-{}-{}", entry.machine_id, entry.source_runtime),
                &key,
                plannable,
                entry.target_unavailable.is_some(),
                if saving {
                    "Saving\u{2026}".to_owned()
                } else {
                    words::cli_strategy_line(entry)
                },
                cx,
            );
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .gap(px(t.space.s2))
                .child(div().relative().child(line).when(open, |el| {
                    let switchable = self.cli_switchable(&entry.machine_id, &entry.source_runtime);
                    el.child(self.strategy_menu(
                        StrategyMenu {
                            target: key,
                            heading: format!(
                                "{} \u{b7} WHEN AN ACCOUNT GIVES OUT",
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
                }))
                .when(offline, |el| {
                    el.child(
                        ui::text(div().min_w_0().text_color(c.muted), &t.text.meta).child(
                            selection::text(
                                self,
                                &words::cli_offline_readonly(&self.machine_name(&entry.machine_id)),
                                cx,
                            ),
                        ),
                    )
                })
        };
        let row = div()
            .flex()
            .flex_shrink_0()
            .min_w_0()
            .py(px(t.space.s4))
            .gap(px(t.space.s12));
        let cli_name = ui::text(div().flex_shrink_0().text_color(c.text), &t.text.status)
            .child(selection::text(self, label, cx));
        if self.narrow {
            row.flex_col()
                .gap(px(t.space.s2))
                .child(cli_name)
                .child(cell)
        } else {
            row.items_start()
                .child(
                    div()
                        .w(px(t.size.accounts_starts))
                        .flex_shrink_0()
                        .child(cli_name),
                )
                .child(div().flex_1().min_w_0().child(cell))
        }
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

    /// What the agent does when its account gives out, under its account:
    /// a line that opens the menu changing it, where it can be changed.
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
        if let Some(modelling) = self
            .modelling
            .as_ref()
            .filter(|modelling| modelling.target == key)
        {
            return self.strategy_model_field(modelling, cx);
        }
        let line = self.strategy_trigger(
            format!("agent-strategy-{}", entry.registration_id),
            &key,
            plannable,
            entry.target_unavailable.is_some(),
            if saving {
                "Saving\u{2026}".to_owned()
            } else {
                words::strategy_line(entry)
            },
            cx,
        );
        div().relative().child(line).when(open, |el| {
            let clear_label = (self.strategies.cli_supported
                && entry.origin == Some(StrategyOrigin::Agent))
            .then_some("Use the CLI\u{2019}s setting");
            el.child(self.strategy_menu(
                StrategyMenu {
                    target: key,
                    heading: format!(
                        "{} \u{b7} WHEN ITS ACCOUNT GIVES OUT",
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
            ))
        })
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
            .w(px(if self.narrow {
                t.size.accounts_list - t.space.s20
            } else {
                t.size.accounts_cell
            }))
            .occlude()
            .max_h(px(t.size.access_menu))
            .overflow_y_scroll()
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

/// Wide layout only. Narrow rows stack the same values.
fn columns(
    agent: impl IntoElement,
    starts: impl IntoElement,
    account: impl IntoElement,
    left: impl IntoElement,
    share: impl IntoElement,
) -> Div {
    let t = tokens();
    let column = |width: f32| div().flex_basis(px(width)).flex_shrink(1.0).min_w_0();
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(t.space.s16))
        .child(
            div()
                .flex_1()
                .min_w(px(t.size.accounts_starts))
                .overflow_hidden()
                .child(agent),
        )
        .child(column(t.size.accounts_starts).child(starts))
        .child(column(t.size.accounts_cell).child(account))
        .child(column(t.size.accounts_left).child(left))
        .child(column(t.size.accounts_used).child(share))
}

/// A CLI with no account: what stands in for its rows.
fn empty_pool(pane: &Pane, cx: &Context<Pane>, pool: &Pool) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .justify_center()
        .gap(px(t.space.s2))
        .min_h(px(t.size.slot_row))
        .px(px(t.space.s10))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    div()
                        .flex_shrink_0()
                        .size(px(t.size.icon))
                        .rounded_full()
                        .border(px(t.size.hairline))
                        .border_dashed()
                        .border_color(c.muted),
                )
                .child(
                    ui::text(div().text_color(c.text_2), &t.text.row).child("No managed accounts"),
                ),
        )
        .children(pool_reason(pane, cx, pool).map(|reason| reason.pl(px(t.size.icon + t.space.s8))))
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
