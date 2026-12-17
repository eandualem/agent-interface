//! Drawing the Accounts and Agents tabs.
use super::super::selection;
use super::{Change, Pane, Tab, words};
use crate::desktop::{
    components::{self as ui, Button, Tone},
    design::{colors, tokens},
};
use agent_interface_roster::ProfileMachine;
use agent_interface_roster::profiles::runtime_accounts::{
    Account, Binding, Coverage, Pool, QuotaState, Selection, Snapshot,
};
use gpui::{
    AnyElement, Context, Div, IntoElement, Rgba, SharedString, Stateful, Window, div, prelude::*,
    px, relative,
};

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.name_capture(window, cx);
        for held in self.held.values_mut() {
            held.drawn = held.snapshot.as_ref().map_or(0, |s| s.config_revision);
        }
        if self.visible.get() {
            self.unseen = false;
        }
        let entity = cx.entity().downgrade();
        // A new width draws once more, in the layout it calls for: a view
        // notified while the window draws gets no next frame of its own.
        let tracker = gpui::canvas(
            move |bounds, window, cx| {
                let narrow = f32::from(bounds.size.width) < tokens().size.accounts_narrow;
                let changed = entity
                    .update(cx, |pane, _| {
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
    fn content(&self, cx: &mut Context<Self>) -> Div {
        let c = colors();
        // What a change came to stays in view when the read after it fails,
        // and a refusal stays beside restarts that failed.
        let notice = [self.notice.clone()]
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
            // At most a third of the pane, scrolling, so many failures
            // together leave the controls in reach.
            .children(strip.filter(|_| shown.snapshot.is_some()).map(|text| {
                div()
                    .id("accounts-notice")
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

    /// Narrow, whether the shown account takes the list's place.
    fn account_opened(&self) -> bool {
        self.narrow && self.opened && self.selected_account().is_some()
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

    /// "+ Add account" on the machine shown, where Core can sign in to one
    /// of its CLIs there.
    /// Add account over the machine's list. On another machine it opens the
    /// dialog with that machine picked, which says why it can't be added to
    /// from here.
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

    /// The sandboxed agents' login, kept on this machine only, under its
    /// heading.
    fn sandboxed_login(&self) -> Option<Div> {
        let t = tokens();
        let (login, _) = self
            .sandboxed
            .as_ref()
            .filter(|_| self.chosen == self.local())?;
        Some(
            div()
                .debug_selector(|| "accounts-sandboxed".into())
                .flex()
                .flex_col()
                .child(
                    heading("SANDBOXED AGENTS")
                        .h(px(t.size.row))
                        .pt(px(t.space.s6))
                        .pl(px(t.space.s10)),
                )
                .child(login.clone()),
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
            let why = if shown.unreadable {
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
            // The sandboxed agents' login doesn't need these accounts.
            return match self.sandboxed_login() {
                Some(login) => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(why)
                    .child(login.flex_shrink_0().pb(px(t.space.s10)))
                    .into_any_element(),
                None => why,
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
        let mut list = div()
            .id("accounts-list")
            .p(px(t.space.s8))
            .border_color(ui::rule())
            .when(!self.narrow, |el| {
                el.flex_shrink_0()
                    .w(px(t.size.accounts_list))
                    .h_full()
                    .border_r(px(t.size.hairline))
            })
            .when(self.narrow, |el| el.flex_1().min_h_0().w_full())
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
                    .child(format!("+ Add {} {label} account", words::article(label)))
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
                            .child("Sign in"),
                    )
                }));
            }
            for account in &pool.items {
                list = list.child(self.account_row(account, pool, snapshot, cx));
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
        list = list.children(self.sandboxed_login());
        let detail = (!self.narrow).then(|| match self.selected_account() {
            Some(account) => self.detail(account, snapshot, cx).into_any_element(),
            None => div()
                .flex_1()
                .child(ui::empty_state(
                    ui::empty_tile("users", c.selected, c.muted),
                    "No accounts yet",
                    "Accounts signed in on this machine show here.",
                ))
                .into_any_element(),
        });
        let columns = div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .child(list)
            .children(detail);
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .children(self.capture_card(cx))
            .child(columns)
            .into_any_element()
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

    /// The login made in an agent's terminal, offered to keep as an
    /// account.
    fn capture_card(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let (t, c) = (tokens(), colors());
        let capture = self.offered()?;
        let (_, field, ..) = self.capture.as_ref()?;
        let can = self.writable(&self.chosen) && !field.read(cx).value().trim().is_empty();
        let dismiss = capture.id.clone();
        // At most half the tab, scrolling, so its buttons and the accounts
        // stay in reach in a short panel.
        Some(
            div()
                .id("capture-area")
                .flex_shrink_0()
                .max_h(relative(0.5))
                .overflow_y_scroll()
                .p(px(t.space.s8))
                .border_b(px(t.size.hairline))
                .border_color(ui::rule())
                .child(
                    div()
                        // Keyed by the login, so a press on one offer
                        // never lands on the next.
                        .id(SharedString::from(format!("capture-card-{}", capture.id)))
                        .max_w(px(t.size.list_dialog))
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s6))
                        .p(px(t.space.s12))
                        .rounded(px(t.radius.row))
                        .border(px(t.size.hairline))
                        .border_color(c.line_strong)
                        .child(
                            ui::text(div().text_color(c.text), &t.text.card_title).child(
                                selection::text(self, &words::capture_title(&capture.runtime), cx),
                            ),
                        )
                        .child(ui::text(div().text_color(c.text_2), &t.text.row).child(
                            selection::text(
                                self,
                                &words::capture_body(&capture.runtime, &capture.agent),
                                cx,
                            ),
                        ))
                        .child(ui::text(div().text_color(c.muted), &t.text.meta).child("NAME"))
                        .child(ui::field_frame(true).child(field.clone()))
                        .children(capture.hint.clone().map(|hint| {
                            ui::text(div().text_color(c.muted), &t.text.meta)
                                .child(selection::text(self, &hint, cx))
                        }))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(t.space.s8))
                                .child(
                                    ui::button("capture-dismiss", "Dismiss", Button::Quiet)
                                        .when(!self.writable(&self.chosen), |el| {
                                            el.opacity(c.pane_dim)
                                        })
                                        .when(self.writable(&self.chosen), |el| {
                                            el.on_click(cx.listener(move |pane, _, _, cx| {
                                                pane.send(
                                                    pane.machine(),
                                                    Change::Dismiss(dismiss.clone()),
                                                    cx,
                                                )
                                            }))
                                        }),
                                )
                                .child(
                                    ui::button(
                                        "capture-keep",
                                        "Keep as an account",
                                        Button::Primary,
                                    )
                                    .when(!can, |el| el.opacity(c.pane_dim))
                                    .when(can, |el| {
                                        el.on_click(
                                            cx.listener(|pane, _, _, cx| pane.keep_capture(cx)),
                                        )
                                    }),
                                ),
                        ),
                ),
        )
    }

    fn account_row(
        &self,
        account: &Account,
        pool: &Pool,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let quota = &account.quota;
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
        let caption = words::caption(account, snapshot, chrono::Utc::now());
        let tag = words::row_tag(account, pool, snapshot).map(|(tag, attention)| {
            ui::tag(
                tag,
                if attention {
                    Tone::Attention
                } else {
                    Tone::Tag
                },
            )
        });
        div()
            .id(SharedString::from(format!("account-{}", account.id)))
            .flex_shrink_0()
            .h(px(t.size.accounts_row))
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
                    .child(glyph)
                    .child(
                        ui::text(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_color(c.text),
                            &t.text.row_selected,
                        )
                        .child(account.label.clone()),
                    )
                    .children(tag)
                    .child(div().flex_1())
                    .child(
                        ui::text(
                            div()
                                .flex_shrink_0()
                                .font_family(t.font.mono.clone())
                                .text_color(figure),
                            &t.text.meta,
                        )
                        .child(words::row_figure(quota)),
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
        let refreshing = self.shown().reading;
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
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c.text),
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
                pool.and_then(|pool| words::role_long(account, pool, snapshot))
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
                // Only where Core holds readings: Refresh reads the
                // machine again, as Core asks no provider on demand.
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
                !account.is_default && account.quota.state != QuotaState::SignedOut,
                |el| {
                    let id = account.id.clone();
                    el.child(
                        ui::button("account-make-default", "Make default", Button::Secondary)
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
        let whose = ui::text(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s8))
                .pb(px(t.space.s6))
                .text_color(c.muted),
            &t.text.meta,
        )
        .children(account.hint.clone().map(|hint| {
            div()
                .flex_shrink_0()
                .font_family(t.font.mono.clone())
                .child(selection::text(self, &hint, cx))
        }))
        .child("on")
        .child(ui::machine_tag(&place, false));
        let quota = &account.quota;
        let signed_out = quota.state == QuotaState::SignedOut;
        let window = |label: &'static str, left: words::Left, reset: String| {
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
                        div().flex().gap(px(t.space.s8)).text_color(c.muted),
                        &t.text.status,
                    )
                    .child(div().flex_1().child(label))
                    .child(ui::text(div(), &t.text.meta).child(selection::text(self, &reset, cx))),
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
        let reported = words::has_week(quota) || words::has_session(quota);
        let left = if !signed_out && !reported {
            ui::text(div().text_color(c.text_2), &t.text.body).child(selection::text(
                self,
                &words::nothing_reported(account),
                cx,
            ))
        } else {
            tiles
        };
        let checked = quota
            .observed_at
            .as_deref()
            .filter(|_| !quota.fresh && !signed_out)
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
            .map(|at| {
                format!(
                    "Last checked {}.",
                    at.with_timezone(&chrono::Utc)
                        .format("%a %-d %b, %H:%M UTC")
                )
            });
        let under = if signed_out {
            Some("Nothing can be read while it is signed out.".to_owned())
        } else if words::week_only_reported(quota) {
            Some("Only weekly data is reported.".to_owned())
        } else {
            checked
        };
        let under = under.map(|text| note(self, cx, &text));
        let callout = signed_out.then(|| {
            // Core signs in only on the machine the app runs on.
            let renewable = local && snapshot.renewable(&account.runtime);
            let (title, body) = words::signed_out(account, &place, local, renewable);
            let renew = account.clone();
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
                                .when(!writable, |el| el.opacity(c.pane_dim).cursor_default())
                                .when(writable, |el| {
                                    el.on_click(cx.listener(move |pane, _, window, cx| {
                                        pane.sign_in_again(&renew, window, cx)
                                    }))
                                }),
                        )
                    }),
            )
            .mb(px(t.space.s10))
        });
        let policy = words::policy(account, snapshot, now);
        let switch = policy.switch.map(|on| {
            let id = account.id.clone();
            let target = account.low_policy.target_account_id.clone();
            ui::switch("account-low-policy", on)
                .when(!writable, |el| el.opacity(c.pane_dim).cursor_default())
                .when(writable, |el| {
                    el.on_click(cx.listener(move |pane, _, _, cx| {
                        pane.send(
                            pane.machine(),
                            Change::LowPolicy {
                                account: id.clone(),
                                enabled: !on,
                                target: target.clone(),
                            },
                            cx,
                        )
                    }))
                })
        });
        let low =
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s14))
                .px(px(t.space.s14))
                .py(px(t.space.s12))
                .rounded(px(t.radius.card))
                .bg(c.panel)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s2))
                        .child(
                            ui::text(div().text_color(c.text), &t.text.row).child(selection::text(
                                self,
                                &policy.title,
                                cx,
                            )),
                        )
                        .child(
                            ui::text(div().text_color(c.muted), &t.text.meta)
                                .child(selection::text(self, &policy.meta, cx)),
                        ),
                )
                .children(switch);
        div()
            .id(SharedString::from(format!("account-detail-{}", account.id)))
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
                heading("AGENTS ON IT")
                    .mt(px(t.space.s18))
                    .gap(px(t.space.s8))
                    .child(
                        ui::text(div().text_color(c.faint), &t.text.meta)
                            .child("share of this week"),
                    )
                    .child(div().flex_1())
                    .children((!account.usage_by_agent.is_empty()).then(|| {
                        ui::link(div().id("account-choose-agents-head"))
                            .child("Choose its agents")
                            .on_click(
                                cx.listener(|_, _, _, cx| cx.emit(super::ShowTab(Tab::Agents))),
                            )
                    })),
            )
            .child(self.used_by(account, snapshot, cx))
            .child(heading("WHEN IT RUNS LOW").mt(px(t.space.s18)))
            .child(low)
            .child(div().flex_1().min_h(px(t.space.s18)))
            .child(self.footer(account, snapshot, cx))
    }

    fn used_by(&self, account: &Account, snapshot: &Snapshot, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        if account.usage_coverage == Coverage::Unavailable {
            return note(self, cx, "Usage by agent is unavailable.");
        }
        if account.usage_by_agent.is_empty() {
            return ui::text(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .h(px(t.size.quick_list_row))
                    .text_color(c.muted),
                &t.text.status,
            )
            .child("Nothing has run on it yet.")
            .child(
                ui::link(div().id("account-choose-agents"))
                    .child("Choose its agents")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(super::ShowTab(Tab::Agents)))),
            );
        }
        let mut rows = div().flex().flex_col();
        for share in &account.usage_by_agent {
            let pct = share.share_pct;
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
                    snapshot
                        .agents
                        .iter()
                        .find(|binding| binding.registration_id == share.registration_id)
                        // Pinned elsewhere, it is only passing through.
                        .and_then(|binding| match binding.pinned_account_id.as_deref() {
                            Some(id) if id == account.id => Some(ui::tag("Always", Tone::Plain)),
                            Some(_) => None,
                            None => Some(ui::tag("Automatic", Tone::Quiet)),
                        }),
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
            let from = if local {
                "this machine".to_owned()
            } else {
                self.machine_name(&on)
            };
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
                    ui::button("account-remove-confirm", "Remove", Button::Danger).on_click(
                        cx.listener(move |pane, _, _, cx| {
                            pane.send(on.clone(), Change::Remove(id.clone()), cx)
                        }),
                    ),
                );
        }
        let id = account.id.clone();
        let writable = self.writable(&self.chosen);
        let renewable = local && snapshot.renewable(&account.runtime);
        let renew = account.clone();
        row.child(
            div()
                .flex_1()
                .child(selection::text(self, &words::kept_on(snapshot, local), cx)),
        )
        .when(renewable, |el| {
            el.child(
                ui::link(div().id("account-sign-in-again"))
                    .child("Sign in again")
                    .when(!writable, |el| el.opacity(c.pane_dim))
                    .when(writable, |el| {
                        el.on_click(cx.listener(move |pane, _, window, cx| {
                            pane.sign_in_again(&renew, window, cx)
                        }))
                    }),
            )
        })
        .child(
            div()
                .id("account-remove")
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
        let mut table = div()
            .id("accounts-agents")
            .flex_1()
            .min_h_0()
            .px(px(t.space.s20))
            .py(px(t.space.s14))
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .child(ui::text(div().text_color(c.muted), &t.text.status).child(
                "Automatic follows the account in use. Give an agent its own and it stays \
                 there. A change applies from the agent's next start.",
            ))
            .child(
                columns(
                    heading("AGENT"),
                    heading("STARTS"),
                    heading("ACCOUNT"),
                    heading("LEFT ON IT"),
                    heading("USED THIS WEEK"),
                )
                .h(px(t.size.row))
                .mt(px(t.space.s10)),
            );
        let machines: Vec<ProfileMachine> = if several {
            self.listed()
        } else {
            self.listed().into_iter().take(1).collect()
        };
        let mut any = false;
        for machine in machines {
            let held = self.held_of(&machine.id);
            if several {
                let count = held.snapshot.as_ref().map(|snapshot| snapshot.agents.len());
                table = table.child(self.machine_section(&machine, count, cx));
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
                (any, shown) = (true, true);
                table = table.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(t.space.s10))
                        .h(px(t.size.row))
                        .pt(px(t.space.s6))
                        .border_t(px(t.size.hairline))
                        .border_color(ui::rule())
                        .child(heading(words::runtime_label(&pool.runtime).to_uppercase()))
                        .child(ui::text(div().text_color(c.muted), &t.text.meta).child(
                            selection::text(self, &words::automatic_note(pool, snapshot), cx),
                        )),
                );
                for binding in agents {
                    table = table.child(self.agent_row(&machine.id, binding, pool, snapshot, cx));
                }
            }
            if several && !shown {
                table = table.child(note(self, cx, "No agent runs here on a CLI with accounts."));
            }
        }
        if !any && !several {
            table = table.child(note(self, cx, "No agent runs on a CLI with accounts yet."));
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
        let button = div()
            .id(SharedString::from(format!(
                "agent-account-{}-{}",
                binding.registration_id, binding.runtime
            )))
            .flex()
            .min_w_0()
            .overflow_hidden()
            .items_center()
            .gap(px(t.space.s8))
            .h(px(t.size.icon_button + t.space.s2))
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
                ui::text(div().min_w_0().text_color(c.text), &t.text.status)
                    .truncate()
                    .child(cell.primary.clone()),
            )
            .child(
                ui::text(div().min_w_0().text_color(c.muted), &t.text.meta)
                    .truncate()
                    .child(cell.secondary.clone()),
            )
            .child(div().flex_1())
            .child(ui::icon("chevron-down", t.size.icon - 2.0, c.muted));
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
                agent: binding.agent.clone(),
                effective: binding.effective_account_id.clone(),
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
        let pending = cell.moves.is_some();
        let moves = (pending || restarting).then(|| {
            ui::text(
                div()
                    .flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(t.space.s8))
                    .text_color(c.attention_text),
                &t.text.meta,
            )
            .when_some(cell.moves.clone(), |el, moves| {
                el.child(div().min_w_0().truncate().child(moves))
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
        let account = div()
            .relative()
            .flex()
            .flex_col()
            .min_w_0()
            .gap(px(t.space.s2))
            .child(button)
            .children(moves)
            .when(open, |el| {
                el.child(self.pin_menu(machine, binding, pool, snapshot, cx))
            });
        // What is left this week on the account it runs on, else the one
        // it starts on next.
        let on = words::quota_account(binding).and_then(|id| snapshot.account(id));
        let left = on.map(|account| words::week_left(&account.quota));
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
        columns(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s10))
                .min_w_0()
                .child(mark(&binding.agent))
                .child(ui::mono_with(selection::text(self, &binding.agent, cx)).text_color(c.text)),
            ui::text(div().text_color(c.muted), &t.text.meta)
                .truncate()
                .child(selection::text(self, &binding.mode, cx)),
            account,
            left,
            div()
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
                ),
        )
        .min_h(px(t.size.slot_row))
        .py(px(t.space.s4))
    }

    /// The menu choosing an agent's account: Automatic, or always one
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
        let check = |on: bool| on.then(|| ui::icon("check", t.size.icon, c.accent));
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
        let in_use = pool
            .effective_default_account_id
            .as_deref()
            .map(|id| format!("{} now", words::label(snapshot, id)));
        let mut items = vec![
            ui::menu_item(
                "pin-follow-default",
                check(pinned.is_none()),
                "Automatic",
                in_use,
            )
            .on_click(pin(None)),
        ];
        for account in &pool.items {
            let left = words::week_left(&account.quota);
            let left = ui::key_hint(left.text).when(left.low, |el| el.text_color(c.attention_text));
            items.push(
                ui::menu_item(
                    SharedString::from(format!("pin-{}", account.id)),
                    check(pinned == Some(account.id.as_str())),
                    format!("Always {}", account.label),
                    None,
                )
                .child(left)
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
        let close = key.clone();
        // Kept inside the window: the last agent's row sits near its foot.
        gpui::deferred(
            div()
                .absolute()
                .top(px(t.size.icon_button + t.space.s6))
                .left_0()
                .child(
                    gpui::anchored()
                        .snap_to_window_with_margin(px(t.space.s8))
                        .child(
                            ui::menu()
                                .id("accounts-pin-menu")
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
                                    "{} RUNS ON",
                                    binding.agent.to_uppercase()
                                )))
                                .children(items)
                                .when(add.is_some(), |el| el.child(ui::menu_rule()))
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

/// The Agents tab's five columns. In a narrow panel the last four give
/// way together, their text cut short, while the agent's name keeps room.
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
                .child(ui::text(div().text_color(c.text_2), &t.text.row).child("No account yet")),
        )
        .children(pool_reason(pane, cx, pool).map(|reason| reason.pl(px(t.size.icon + t.space.s8))))
}

/// What Core says limits a CLI's accounts here, under its rows.
fn pool_reason(pane: &Pane, cx: &Context<Pane>, pool: &Pool) -> Option<Div> {
    let (t, c) = (tokens(), colors());
    pool.capabilities.reason.as_deref().map(|reason| {
        ui::text(div().text_color(c.muted), &t.text.meta).child(selection::text(
            pane,
            words::pool_reason(reason),
            cx,
        ))
    })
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
