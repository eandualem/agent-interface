//! How the Browsers screen draws: one column of cards, a card per browser,
//! the chosen one open in place, and the new browser as the top card.

use super::super::choice_id;
use super::*;
use crate::desktop::components::Scrolling as _;

impl Pane {
    pub(in crate::desktop::views::access) fn browsers_view(&self, cx: &mut Context<Self>) -> Div {
        let Some(model) = &self.model else {
            return div();
        };
        let t = tokens();
        let mut cards = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s12))
            .children(self.first_site_card(model, cx))
            .children(
                self.browsing
                    .new
                    .as_ref()
                    .map(|new| self.new_browser(new, model, cx)),
            );
        for browser in self.listed_cards(model) {
            cards = cards.child(self.browser_card(browser, model, cx));
        }
        if model.browsers.items.is_empty() && self.browsing.new.is_none() {
            cards = cards.child(
                card_frame("access-browser-none").child(
                    ui::text(
                        div()
                            .px(px(t.space.s16))
                            .py(px(t.space.s14))
                            .text_color(colors().muted),
                        &t.text.row,
                    )
                    .child(if model.browsers_read {
                        "No browsers yet."
                    } else {
                        "The browsers have not been read yet."
                    }),
                ),
            );
        }
        // The browsers of this machine, as an agent's detail names its own.
        let local_id = self.connection.identity().installation_id.as_str();
        let machine =
            model::machine_label(Some(local_id), model::machine_name(model, local_id), None);
        let column = div()
            .w_full()
            .max_w(px(t.size.browser_column))
            .flex()
            .flex_col()
            .gap(px(t.space.s14))
            .px(px(t.space.s24))
            .pt(px(t.space.s14))
            .pb(px(t.space.s20))
            .children(self.requests_card(model, cx).map(|card| {
                super::super::section("NEEDS YOU", None, div().flex().flex_col().child(card))
            }))
            .child(super::super::section("BROWSERS", machine, cards))
            .child(
                div().flex().child(
                    ui::icon_label_button(
                        "access-browser-new",
                        "plus",
                        "New browser",
                        Button::Quiet,
                    )
                    .on_click(cx.listener(|pane, _, window, cx| pane.start_new(window, cx))),
                ),
            );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.header("Access", cx))
            .children(self.notice_band(cx))
            .child(
                div()
                    .id("access-browsers")
                    .flex_1()
                    .min_h_0()
                    .scrolls_y()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(column),
            )
    }

    /// The listed browsers that have a card: one being made is drawn as the
    /// new browser's card alone.
    pub(super) fn listed_cards<'a>(
        &'a self,
        model: &'a model::Model,
    ) -> impl Iterator<Item = &'a Browser> {
        let new_id = self.browsing.new.as_ref().and_then(|new| new.id.as_deref());
        let listed = model.browsers.items.iter();
        listed.filter(move |browser| Some(browser.id.as_str()) != new_id)
    }

    /// A browser's card: its head, and while it is the chosen one, what it
    /// is signed in to, who may use it and give it out, its limits and
    /// recent use.
    fn browser_card(
        &self,
        browser: &Browser,
        model: &model::Model,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let open = self.browsing.is_open(&browser.id);
        let detail = self
            .browsing
            .detail
            .as_ref()
            .filter(|d| d.browser.id == browser.id);
        let about = About::Browser(browser.id.clone());
        let mut card = card_frame(format!("access-browser-card-{}", browser.id))
            .child(self.browser_head(browser, open, detail, cx))
            .children(
                self.refused_line(&about, cx)
                    .map(|line| line.px(px(t.space.s16)).pb(px(t.space.s10))),
            );
        if !open {
            return card;
        }
        match detail {
            Some(detail) => {
                let now = chrono::Local::now().fixed_offset();
                card = card
                    .children(self.sign_in_card(detail, model, cx))
                    .children(self.waiting_part(detail, &now))
                    .child(self.signed_in_to(browser, detail, &now, cx))
                    .children(self.sites_part(detail, model, cx));
                // A browser given site by site is never given whole.
                if !site_by_site(detail) {
                    card = card
                        .child(self.who_may_use(detail, model, cx))
                        .child(self.who_may_give(detail, model, cx));
                }
                card = card
                    .child(self.limits(detail, cx))
                    .child(self.recent_use(detail, &now, cx));
            }
            // A browser that can't be read can still be removed.
            None => {
                card = card.child(
                    ui::text(
                        div()
                            .px(px(t.space.s16))
                            .py(px(t.space.s14))
                            .text_color(c.muted),
                        &t.text.row,
                    )
                    .child("This browser has not been read yet."),
                );
            }
        }
        match self.confirm_delete(browser, cx) {
            Some(confirm) => card.child(confirm),
            None => {
                let id = browser.id.clone();
                card.child(
                    card_footer()
                        .child(div().flex_1().min_w_0().child(
                            "Taking a browser back closes the agent's tabs at once. Removing it \
                             signs out and deletes this Chrome.",
                        ))
                        .child(
                            ui::text_action("access-browser-remove", "Remove browser")
                                .debug_selector(|| "access-browser-remove".into())
                                .text_color(c.attention_text)
                                .on_click(cx.listener(move |pane, _, _, cx| {
                                    pane.browsing.deleting.insert(id.clone(), None);
                                    cx.notify();
                                })),
                        ),
                )
            }
        }
    }

    /// A card's head: its mark, name and sites, which open or close it; who
    /// is using it, or how many may, with what can be done about it now. Where
    /// the card is too narrow for all of it in one line, first what can be done
    /// and then what is said go below, each whole.
    fn browser_head(
        &self,
        browser: &Browser,
        open: bool,
        detail: Option<&Detail>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let id = browser.id.clone();
        // A card other than the new browser's opens while none is being made.
        let toggles = self.browsing.new.is_none();
        let now = chrono::Local::now().fixed_offset();
        let name = div()
            .id(SharedString::from(format!("access-browser-{}", browser.id)))
            .flex_1()
            .min_w(px(t.size.browser_name))
            .flex()
            .items_center()
            .gap(px(t.space.s12))
            .when(toggles, |el| el.cursor_pointer())
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s2))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x(px(t.space.s8))
                            .gap_y(px(t.space.s2))
                            .child(
                                ui::text(div().text_color(c.text), &t.text.row_selected)
                                    .child(browser.name.clone()),
                            )
                            .when(browser.is_default, |el| {
                                el.child(ui::tag("Default", ui::Tone::Tag))
                            })
                            .when(!self.on_this_machine(Some(&browser.machine)), |el| {
                                el.children(
                                    model::machine_label(
                                        Some(browser.machine.as_str()),
                                        browser.machine_name.as_deref(),
                                        None,
                                    )
                                    .map(|label| {
                                        super::super::machine_chip(
                                            &browser.id,
                                            &browser.machine,
                                            label,
                                        )
                                    }),
                                )
                            }),
                    )
                    .child(
                        ui::text(
                            ui::mono(sites(browser)).overflow_hidden().text_ellipsis(),
                            &t.text.key,
                        )
                        .text_color(c.text_2),
                    ),
            )
            .on_click(cx.listener({
                let id = id.clone();
                move |pane, _, _, cx| pane.toggle_browser(&id, cx)
            }));
        let small = |button: Stateful<Div>| button.h(px(t.size.chip + t.space.s4));
        let line = || {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(t.space.s10))
                .gap_y(px(t.space.s6))
        };
        let head = ui::text(
            line()
                .flex_shrink_0()
                .min_h(px(t.size.card_row))
                .py(px(t.space.s8))
                .pl(px(t.space.s16))
                .pr(px(t.space.s12))
                .whitespace_nowrap()
                .text_color(c.text_2),
            &t.text.meta,
        )
        .child(name);
        let mut said = line().min_w_0();
        let mut acts = line().min_w_0().ml_auto().justify_end();
        let about = About::Browser(browser.id.clone());
        let free = self.is_free(&about, cx);
        let waits = self.waits(&about, cx).or_else(|| self.carries_out(&id, cx));
        match &browser.holder {
            Some(holder) => {
                let since = model::time(&holder.since, &now)
                    .map(|at| format!(" · since {}", moment(&at, &now)))
                    .unwrap_or_default();
                let waiting = match browser.waiting {
                    Some(n) if n > 0 => format!(" · {n} waiting"),
                    _ => String::new(),
                };
                let tabs = format!(
                    " · {} tab{}{waiting}",
                    holder.tabs,
                    if holder.tabs == 1 { "" } else { "s" }
                );
                let using = div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s10))
                    .child(ui::sending_spinner(SharedString::from(format!(
                        "browser-in-use-{id}"
                    ))))
                    .child(
                        div()
                            .flex()
                            .min_w_0()
                            .overflow_hidden()
                            .child(match &holder.agent {
                                Some(agent) => div()
                                    .flex()
                                    .gap(px(t.space.s4))
                                    .child(
                                        ui::text(ui::mono(agent.clone()), &t.text.status)
                                            .text_color(c.text)
                                            .font_weight(t.text.row_selected.weight()),
                                    )
                                    .child("is using it"),
                                None => div().text_color(c.text).child("You are using it"),
                            })
                            .child(format!("{since}{tabs}")),
                    );
                // Core serves a hold's DevTools endpoint on its own machine's
                // loopback while its Chrome runs, so it is watched there
                // alone. An agent's hold says so, and why, when it cannot
                // be; the person's own use offers Watch only once an
                // endpoint was read.
                let here = self.on_this_machine(Some(&browser.machine));
                let endpoint = detail
                    .and_then(|d| d.devtools.as_deref())
                    .is_some_and(watchable);
                // The detail shown says so by itself while it is of this
                // hold as last read; Watch stays to ask again.
                let read = self.browsing.detail_fresh
                    && detail
                        .and_then(|d| d.holder.as_ref())
                        .is_some_and(|read| read.since == holder.since);
                let known = read && !endpoint;
                let asked = self
                    .browsing
                    .unwatched
                    .as_ref()
                    .filter(|(id, since, _)| *id == browser.id && *since == holder.since)
                    .map(|(_, _, found)| *found);
                let with_person = self.with_person(holder);
                let unwatched = holder
                    .agent
                    .as_ref()
                    .and_then(|_| why_unwatched(here, with_person, known, asked));
                said = said
                    .child(using)
                    .children(unwatched.map(|why| {
                        let selector = format!("access-browser-unwatched-{id}");
                        div().debug_selector(move || selector).child(why)
                    }))
                    .children(waits);
                let taking_back = self
                    .orders
                    .read(cx)
                    .is_taking_back(&browser.id, &holder.since);
                if here && !taking_back && (holder.agent.is_some() || endpoint) {
                    let (id, since) = (id.clone(), holder.since.clone());
                    let selector = format!("access-browser-watch-{id}");
                    acts = acts.child(
                        small(ui::button(
                            SharedString::from(selector.clone()),
                            "Watch",
                            Button::Secondary,
                        ))
                        .debug_selector(move || selector)
                        .on_click(
                            cx.listener(move |pane, _, _, cx| pane.watch_browser(&id, &since, cx)),
                        ),
                    );
                }
                let (label, ending) = match holder.agent {
                    Some(_) => ("Take it back", "Taking it back…"),
                    None => ("Done", "Closing it…"),
                };
                if taking_back {
                    let selector = format!("access-browser-ending-{id}");
                    acts = acts.child(div().debug_selector(move || selector).child(ending));
                } else if holder.agent.is_some() || !signing_in(browser, detail) {
                    let (id, since) = (id.clone(), holder.since.clone());
                    let selector = format!("access-browser-take-back-{id}");
                    acts = acts.child(
                        small(ui::button_if(
                            free,
                            // The hold's, not the browser's: a press begun on
                            // one is never let go on the next.
                            SharedString::from(format!("{selector}-{since}")),
                            label,
                            // The first thing to do with one's own open.
                            if open && holder.agent.is_none() {
                                Button::Primary
                            } else {
                                Button::Secondary
                            },
                        ))
                        .debug_selector(move || selector)
                        .on_click(
                            cx.listener(move |pane, _, _, cx| pane.take_back(&id, &since, cx)),
                        ),
                    );
                }
            }
            None => {
                let (label, warn) = state_label(browser, detail);
                said = said.child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .when(warn, |el| el.text_color(c.attention_text))
                        .child(label),
                );
                // Between two holds the next agent is still waiting.
                if let Some(n) = browser.waiting.filter(|n| *n > 0) {
                    said = said.child(format!("{n} waiting"));
                }
                said = said.children(waits);
                let window = format!("access-browser-window-{id}");
                if self.orders.read(cx).is_showing(&id) {
                    let selector = format!("access-browser-opening-{id}");
                    acts = acts.child(
                        small(ui::busy_button(window, "Opening…")).debug_selector(move || selector),
                    );
                } else if !signing_in(browser, detail) {
                    acts = acts.child(
                        small(ui::icon_label_button_if(
                            free,
                            window,
                            "arrow-up-right",
                            "Open it yourself",
                            // The first thing to do with the card open.
                            if open {
                                Button::Primary
                            } else {
                                Button::Secondary
                            },
                        ))
                        .on_click(cx.listener({
                            let id = id.clone();
                            move |pane, _, _, cx| pane.open_yourself(&id, cx)
                        })),
                    );
                }
            }
        }
        // A browser left signing in, its window open or not, is finished
        // as a new browser.
        if unsaved(browser, detail) && toggles {
            let browser = browser.clone();
            acts = acts.child(
                small(ui::button_if(
                    free,
                    SharedString::from(format!("access-browser-resume-{id}")),
                    "Finish signing in",
                    Button::Secondary,
                ))
                .on_click(
                    cx.listener(move |pane, _, window, cx| pane.resume_new(&browser, window, cx)),
                ),
            );
        }
        let label = format!("{} {}", if open { "Close" } else { "Open" }, browser.name);
        let acts = acts.when(toggles, |el| {
            let fold = format!("access-browser-fold-{id}");
            el.child(
                ui::icon_button(
                    SharedString::from(fold.clone()),
                    if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                )
                .debug_selector(move || fold)
                .role(gpui::accesskit::Role::Button)
                .aria_label(label)
                .aria_expanded(open)
                .on_click(cx.listener(move |pane, _, _, cx| pane.toggle_browser(&id, cx))),
            )
        });
        head.child(said).child(acts)
    }

    /// Open the browser `id`'s window for the person to use themselves.
    fn open_yourself(&mut self, id: &str, cx: &mut Context<Self>) {
        self.order(BrowserChange::Show(id.to_owned()), None, cx);
    }

    /// "Remove <name> and its sign-ins?" with Keep, the default, and
    /// Remove, while the person decides: removing loses every sign-in at
    /// once.
    fn confirm_delete(&self, browser: &Browser, cx: &mut Context<Self>) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        if self.browsing.new.is_some() || !self.browsing.deleting.contains_key(&browser.id) {
            return None;
        }
        let keep_id = browser.id.clone();
        let delete_id = browser.id.clone();
        let removing = self.orders.read(cx).is_removing(&browser.id);
        let small = |button: Stateful<Div>| button.h(px(t.size.chip + t.space.s4));
        let error = self
            .browsing
            .deleting
            .get(&browser.id)
            .and_then(|err| err.clone());
        Some(
            card_footer()
                .flex_col()
                .items_stretch()
                .bg(c.attention_soft)
                .text_color(c.text)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(div().flex_1().min_w_0().child(format!(
                            "Remove {} and its sign-ins? This can't be undone.",
                            browser.name
                        )))
                        .child(
                            // It can't be kept any more once it is removed.
                            small(ui::button_if(
                                !removing,
                                "access-browser-keep-it",
                                "Keep",
                                Button::Secondary,
                            ))
                            .when(!removing, |el| {
                                el.on_click(cx.listener(move |pane, _, _, cx| {
                                    pane.browsing.deleting.remove(&keep_id);
                                    cx.notify();
                                }))
                            }),
                        )
                        .child(if removing {
                            small(ui::busy_button("access-browser-delete-it", "Removing…"))
                        } else {
                            small(ui::button_if(
                                self.browser_free(&browser.id, cx),
                                "access-browser-delete-it",
                                "Remove",
                                Button::Danger,
                            ))
                            .debug_selector(|| "access-browser-delete-it".into())
                            .on_click(ui::fresh_click(cx.listener(move |pane, _, _, cx| {
                                if !pane.browser_free(&delete_id, cx) {
                                    return;
                                }
                                if let Some(err) = pane.browsing.deleting.get_mut(&delete_id) {
                                    *err = None;
                                }
                                pane.order(BrowserChange::Delete(delete_id.clone()), None, cx);
                            })))
                        }),
                )
                .children(error.map(super::super::inline_error)),
        )
    }

    fn who_may_use(&self, detail: &Detail, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let t = tokens();
        let now = chrono::Local::now().fixed_offset();
        let browser = &detail.browser;
        let mut lines = div().flex().flex_col();
        for given in &detail.grants {
            let key = format!("access-browser-grant-{}", given.agent);
            // Core names no giver for the owner, nor for an agent since
            // forgotten, which keeps its ID.
            let by = match (&given.given_by, &given.given_by_id) {
                (Some(agent), _) => format!("given by {agent}"),
                (None, None) => "given by you".to_owned(),
                (None, Some(_)) => "given".to_owned(),
            };
            let at = model::time(&given.given_at, &now)
                .map(|at| format!(" · {}", at.format("%-d %b")))
                .unwrap_or_default();
            let uses = format!(
                " · used {} time{}",
                given.uses,
                if given.uses == 1 { "" } else { "s" }
            );
            // Taken away by its ID, from the agent's own record, where that
            // record can be changed here.
            let revoked = model
                .agent(&given.agent)
                .and_then(|agent| {
                    browser_entry(agent, &browser.id).filter(|e| model::revocable(agent, e))
                })
                .map(|entry| entry.id.clone());
            let agent = given.agent.clone();
            lines = lines.child(
                item()
                    .child(ui::agent_mark(&given.agent, t.space.s20))
                    .child(agent_name(&given.agent))
                    .child(beside_name(meta(format!("{by}{at}{uses}"))))
                    .children(revoked.map(|id| {
                        let remove = format!("{key}-remove");
                        let ready = self.sending.is_none();
                        self.busy(
                            ui::icon_button_if(ready, format!("{remove}-{id}"), "x")
                                .ml_auto()
                                .debug_selector(move || remove)
                                .on_click(cx.listener({
                                    let key = key.clone();
                                    move |pane, _, _, cx| {
                                        pane.send(
                                            key.clone(),
                                            Change::Revoke(agent.clone(), id.clone()),
                                            cx,
                                        );
                                    }
                                })),
                        )
                    })),
            );
        }
        if detail.grants.is_empty() {
            lines = lines.child(item().child("No agent may use it yet."));
        }
        let given: std::collections::HashSet<&str> =
            detail.grants.iter().map(|g| g.agent.as_str()).collect();
        // Only an agent whose record this version writes is given it.
        let choosable =
            |agent: &&Agent| agent.access.writable() && !given.contains(agent.name.as_str());
        let has_choices = model.listed().any(|agent| choosable(&agent));
        let browser_id = browser.id.clone();
        lines = lines.child(self.with_menu(
            Menu::BrowserUser,
            add_line(has_choices, "access-browser-give", "Let an agent use it"),
            has_choices,
            |cx| {
                model
                    .listed()
                    .filter(choosable)
                    .map(|agent| {
                        let grant = browser_grant(browser);
                        let chosen = super::super::Chosen::from(agent);
                        let name = agent.name.clone();
                        let browser_id = browser_id.clone();
                        ui::menu_item(
                            choice_id("access-browser-give", &chosen),
                            None,
                            name.clone(),
                            None,
                        )
                        .font_family(t.font.mono.clone())
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.menu = None;
                            if pane.sending.is_some() {
                                cx.notify();
                                return;
                            }
                            pane.browsing.user_add_error.remove(&browser_id);
                            pane.browsing.pending_browser_user =
                                Some((browser_id.clone(), name.clone()));
                            pane.send(
                                format!("access-browser-user-add-{name}"),
                                Change::Grant(chosen.clone(), grant.clone()),
                                cx,
                            );
                        }))
                    })
                    .collect()
            },
            cx,
        ));
        if let Some((agent_name, err)) = self.browsing.user_add_error.get(&browser.id) {
            let retry = model
                .agent(agent_name)
                .is_some_and(|agent| agent.access.writable())
                .then(|| Change::Grant(self.chosen(agent_name), browser_grant(browser)));
            lines =
                lines.child(self.add_error(AddTo::Users, &browser.id, agent_name, err, retry, cx));
        }
        part("Agents", Some("act as you on its sites"), lines)
    }

    /// Why adding `agent_name` to the browser's `list` was refused, with
    /// Dismiss, and Retry, which sends `retry` again, when there is one.
    fn add_error(
        &self,
        list: AddTo,
        browser_id: &str,
        agent_name: &str,
        err: &str,
        retry: Option<Change>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let prefix = list.prefix();
        let retry_agent = agent_name.to_owned();
        let retry_browser = browser_id.to_owned();
        let dismiss_browser = browser_id.to_owned();
        let retry_key = format!("{prefix}{retry_agent}");
        let ready = self.sending.is_none();
        div()
            .flex()
            .items_start()
            .gap(px(t.space.s8))
            .py(px(t.space.s8))
            .child(super::super::inline_error(format!("{agent_name}: {err}")).flex_1())
            .when_some(retry, |el, change| {
                let id = choice_id(&format!("{prefix}retry"), &self.chosen(agent_name));
                el.child(
                    self.busy(
                        ui::text_action_if(ready, id, "Retry")
                            .text_color(c.accent_text)
                            .on_click(cx.listener(move |pane, _, _, cx| {
                                if pane.sending.is_some() {
                                    return;
                                }
                                pane.browsing.add_errors(list).remove(&retry_browser);
                                *pane.browsing.pending_add(list) =
                                    Some((retry_browser.clone(), retry_agent.clone()));
                                pane.send(retry_key.clone(), change.clone(), cx);
                            })),
                    ),
                )
            })
            .child(
                ui::text_action(format!("{prefix}dismiss"), "Dismiss").on_click(cx.listener(
                    move |pane, _, _, cx| {
                        pane.browsing.add_errors(list).remove(&dismiss_browser);
                        cx.notify();
                    },
                )),
            )
    }

    /// The agents that may give named browsers out, each by its
    /// `named_browsers` capability, which covers every browser.
    fn who_may_give(&self, detail: &Detail, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let t = tokens();
        let browser = &detail.browser;
        let mut lines = div().flex().flex_col();
        // Why the capability can't be changed now, if it can't.
        let held = |agent: Option<&Agent>| match agent {
            _ if !model.overview_fresh => Some("Waiting for a fresh read."),
            Some(agent) if agent.access.writable() => None,
            _ => Some("This version can't change this."),
        };
        for giver in &detail.givers {
            let key = format!("access-browser-giver-{}", giver.agent);
            let ready = self.sending.is_none();
            let agent = self.chosen(&giver.agent);
            let remove_giver_id = choice_id("access-browser-giver-remove", &agent);
            let trailing: AnyElement = match held(model.agent(&giver.agent)) {
                Some(why) => meta(why.into()).into_any_element(),
                None => self
                    .busy(
                        ui::icon_button_if(ready, remove_giver_id, "x")
                            .ml_auto()
                            .on_click(cx.listener({
                                let key = key.clone();
                                move |pane, _, _, cx| {
                                    pane.send(
                                        key.clone(),
                                        Change::Capability(
                                            agent.clone(),
                                            Capability::NamedBrowsers,
                                            false,
                                        ),
                                        cx,
                                    );
                                }
                            })),
                    )
                    .into_any_element(),
            };
            lines = lines.child(
                item()
                    .child(ui::agent_mark(&giver.agent, t.space.s20))
                    .child(agent_name(&giver.agent))
                    .child(ui::pill(model::role_label(giver.role)))
                    .child(beside_name(meta(format!(
                        "to the {} agent{} in its scope",
                        giver.under,
                        if giver.under == 1 { "" } else { "s" }
                    ))))
                    .child(trailing),
            );
        }
        let givers: std::collections::HashSet<&str> =
            detail.givers.iter().map(|g| g.agent.as_str()).collect();
        let has_choices = model
            .listed()
            .any(|agent| !givers.contains(agent.name.as_str()));
        let browser_id = browser.id.clone();
        let add_row = add_line(
            has_choices,
            "access-browser-add-giver",
            "Let an agent give named browsers out",
        )
        .when(!model.overview_fresh, |el| {
            el.child(div().flex_1())
                .child(meta("Waiting for a fresh read.".into()))
        });
        lines = lines.child(self.with_menu(
            Menu::BrowserGiver,
            add_row,
            has_choices,
            |cx| {
                model
                    .listed()
                    .filter(|agent| !givers.contains(agent.name.as_str()))
                    .map(|agent| {
                        let chosen = super::super::Chosen::from(agent);
                        let name = agent.name.clone();
                        if let Some(why) = held(Some(agent)) {
                            let id = format!("access-browser-may-give-{name}");
                            return ui::menu_item_if(
                                false,
                                id.clone(),
                                None,
                                name,
                                Some(why.to_owned()),
                            )
                            .debug_selector(move || id)
                            .font_family(t.font.mono.clone())
                            .opacity(colors().off_dim);
                        }
                        let browser_id = browser_id.clone();
                        ui::menu_item(
                            choice_id("access-browser-may-give", &chosen),
                            None,
                            name.clone(),
                            agent.role.map(|role| model::role_label(role).to_owned()),
                        )
                        .font_family(t.font.mono.clone())
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.menu = None;
                            if pane.sending.is_some() {
                                cx.notify();
                                return;
                            }
                            pane.browsing.giver_add_error.remove(&browser_id);
                            pane.browsing.pending_browser_giver =
                                Some((browser_id.clone(), name.clone()));
                            pane.send(
                                format!("access-browser-giver-add-{name}"),
                                Change::Capability(chosen.clone(), Capability::NamedBrowsers, true),
                                cx,
                            );
                        }))
                    })
                    .collect()
            },
            cx,
        ));
        if let Some((agent_name, err)) = self.browsing.giver_add_error.get(&browser.id) {
            let retry = held(model.agent(agent_name)).is_none().then(|| {
                Change::Capability(self.chosen(agent_name), Capability::NamedBrowsers, true)
            });
            lines =
                lines.child(self.add_error(AddTo::Givers, &browser.id, agent_name, err, retry, cx));
        }
        part("Given out by", None, lines)
    }

    /// The sites it is signed in to, when that was last checked, and
    /// signing in to another.
    fn signed_in_to(
        &self,
        listed: &Browser,
        detail: &Detail,
        now: &DateTime<FixedOffset>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let browser = &detail.browser;
        let id = browser.id.clone();
        let checked = checked(browser, now);
        let free = self.browser_free(&id, cx);
        // A check closes a sign-in window first, so none is offered while
        // the browser is signing in.
        let check = |checked: String| {
            let id = id.clone();
            resting_unless(
                free,
                ui::text_action_if(free, "access-browser-check", checked)
                    .ml_auto()
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        pane.order(BrowserChange::Check(id.clone()), None, cx);
                    })),
            )
        };
        let mut lines = div().flex().flex_col();
        for (at, signed) in detail.signed_in_to.iter().enumerate() {
            lines = lines.child(
                item()
                    .child(ui::icon("check", t.size.icon, c.ok))
                    .child(
                        ui::text(ui::mono(signed.domain.clone()), &t.text.status)
                            .text_color(c.text)
                            .flex_1(),
                    )
                    .when(at == 0 && browser.state != State::SigningIn, |el| {
                        el.child(check(checked.clone()))
                    }),
            );
        }
        if detail.signed_in_to.is_empty() {
            lines = lines.child(
                item()
                    .child(div().flex_1().child("No sign-in found"))
                    .when(browser.state != State::SigningIn, |el| {
                        el.child(check(checked))
                    }),
            );
            lines = lines.child(note_line(CHECK_IS_PARTIAL.into()));
        }
        for note in detail.signed_in_to.iter().filter_map(|s| s.note.clone()) {
            lines = lines.child(note_line(note));
        }
        // As the card's head offers it: by the list, which can be newer than
        // the detail.
        if listed.holder.is_none() && !signing_in(listed, Some(detail)) {
            let id = browser.id.clone();
            lines = lines.child(
                resting_unless(
                    free,
                    add_line(
                        free,
                        "access-browser-sign-in",
                        if self.orders.read(cx).is_showing(&id) {
                            "Opening…"
                        } else {
                            "Open it to sign in to another site"
                        },
                    ),
                )
                .debug_selector(|| "access-browser-sign-in".into())
                .on_click(cx.listener(move |pane, _, _, cx| pane.open_yourself(&id, cx))),
            );
        }
        part("Signed in", None, lines)
    }

    /// What its holder may do: keep to its sites, and stop before the last
    /// button.
    fn limits(&self, detail: &Detail, cx: &mut Context<Self>) -> Div {
        let policies = &detail.policies;
        let keep = Policies {
            keep_on_sites: !policies.keep_on_sites,
            ..policies.clone()
        };
        let stop = Policies {
            stop_before_last_button: !policies.stop_before_last_button,
            ..policies.clone()
        };
        let sites = if policies.sites.is_empty() {
            "Limits top-level navigation to this browser's signed-in sites.".to_owned()
        } else {
            format!(
                "Limits top-level navigation to these sites: {}.",
                policies.sites.join(" · ")
            )
        };
        let id = &detail.browser.id;
        let revision = detail.policies_revision;
        let fresh = self.browsing.detail_fresh;
        let free = self.browser_free(id, cx);
        let switch = |key: &'static str, on: bool, changed: Policies| {
            if fresh {
                let id = id.clone();
                resting_unless(
                    free,
                    ui::switch(key, on)
                        .debug_selector(move || key.into())
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.set_policies(id.clone(), changed.clone(), revision, cx);
                        })),
                )
            } else {
                ui::switch(key, on)
                    .cursor_default()
                    .opacity(colors().off_dim)
            }
        };
        part(
            "Limits",
            (!fresh).then_some("waiting for a fresh read"),
            div()
                .flex()
                .flex_col()
                .child(if site_by_site(detail) {
                    // Core keeps each agent's pages on the sites it may use;
                    // the sites still share one Chrome profile.
                    limit(
                        "Keep agents on these sites",
                        "An agent's pages open only on the sites it may use, listed under Sites. \
                         Every site shares this Chrome's sign-ins: keep an account you want apart \
                         in a browser of its own."
                            .into(),
                        div().id("access-browser-keep-sites"),
                    )
                } else {
                    limit(
                        "Keep agents on these sites",
                        sites,
                        switch("access-browser-keep", policies.keep_on_sites, keep),
                    )
                })
                .child(limit(
                    "Stop before the last button",
                    "Asks the agent's browser tool to wait for you before posting, sending or \
                     paying."
                        .into(),
                    switch(
                        "access-browser-stop",
                        policies.stop_before_last_button,
                        stop,
                    ),
                )),
        )
    }

    fn recent_use(
        &self,
        detail: &Detail,
        now: &DateTime<FixedOffset>,
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let mut lines = div().flex().flex_col();
        let sessions: Vec<&Session> = detail.recent.iter().chain(&self.browsing.older).collect();
        for session in &sessions {
            lines = lines.child(
                item()
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(t.space.s10))
                            .child(
                                meta(when(&session.started_at, now))
                                    .w(px(t.size.browser_when))
                                    .flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .w(px(t.size.browser_when * 1.6))
                                    .min_w_0()
                                    .overflow_hidden()
                                    .child(match &session.agent {
                                        Some(agent) => agent_name(agent),
                                        None => div().text_color(c.text).child("You"),
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(t.size.access_label))
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(used(session, now)),
                    ),
            );
        }
        if sessions.is_empty() {
            lines = lines.child(item().child("Nobody has used it yet."));
        }
        let more = self.browsing.older_from();
        let id = detail.browser.id.clone();
        let latest = more.map(|_| format!("the latest {}", sessions.len()));
        part(
            "Recent use",
            latest.as_deref(),
            lines.children(more.map(|before| {
                ui::link(div().id("access-browser-older").child("Older use"))
                    .pt(px(t.space.s4))
                    .on_click(cx.listener(move |pane, _, _, cx| pane.read_older(&id, before, cx)))
            })),
        )
    }

    /// The new browser, drawn as the top card: name it and say where it
    /// opens, then sign in in the window that opens, choose who may use it,
    /// and save it.
    fn new_browser(
        &self,
        new: &NewBrowser,
        model: &model::Model,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let detail = new
            .id
            .as_deref()
            .and_then(|id| self.browsing.detail.as_ref().filter(|d| d.browser.id == id));
        let (name, opens) = self.new_name(detail, cx);
        let made = new.id.is_some();
        let naming = !made || new.renaming;
        let about = new.id.clone().map_or(About::New, About::Browser);
        let free = self.is_free(&about, cx);
        let creating = self.pressed_here(|change| matches!(change, BrowserChange::Create(_)), cx);
        let saving = self.is_saving(cx);
        let discarding = new
            .id
            .as_deref()
            .is_some_and(|id| self.orders.read(cx).is_removing(id));
        let small = |button: Stateful<Div>| button.h(px(t.size.chip + t.space.s4));
        // A browser made elsewhere names its machine; the title names this
        // one, where a new browser is made.
        let machine = detail
            .map(|d| &d.browser)
            .filter(|browser| !self.on_this_machine(Some(&browser.machine)))
            .and_then(|browser| {
                let (id, name) = (browser.machine.as_str(), browser.machine_name.as_deref());
                let label = model::machine_label(Some(id), name, None)?;
                Some(super::super::machine_chip(&browser.id, id, label))
            });
        // As a saved browser's head, it breaks where the card is too narrow.
        let mut head = ui::text(
            div()
                .flex()
                .flex_wrap()
                .flex_shrink_0()
                .items_center()
                .gap_x(px(t.space.s12))
                .gap_y(px(t.space.s6))
                .min_h(px(t.size.card_row))
                .py(px(t.space.s8))
                .pl(px(t.space.s16))
                .pr(px(t.space.s12))
                .whitespace_nowrap()
                .text_color(c.text_2),
            &t.text.meta,
        )
        .child(
            div()
                .flex_1()
                .min_w(px(t.size.browser_name))
                .flex()
                .flex_col()
                .gap(px(t.space.s2))
                .child(
                    ui::text(div().text_color(c.text), &t.text.row_selected).child(
                        if naming || name.is_empty() {
                            "New browser".to_owned()
                        } else {
                            name.clone()
                        },
                    ),
                )
                .child(
                    ui::text(
                        ui::mono(if opens.is_empty() {
                            "a separate Chrome that stays signed in".to_owned()
                        } else {
                            opens.clone()
                        })
                        .overflow_hidden()
                        .text_ellipsis(),
                        &t.text.key,
                    )
                    .text_color(c.text_2),
                ),
        );
        head = head.children(machine).children(self.waits(&about, cx));
        if made && !new.renaming {
            let rename = if saving {
                ui::text_action_if(false, "access-browser-rename", "Rename").opacity(c.off_dim)
            } else {
                ui::text_action("access-browser-rename", "Rename")
                    .debug_selector(|| "access-browser-rename".into())
                    .on_click(cx.listener(|pane, _, window, cx| {
                        if pane.is_saving(cx) {
                            return;
                        }
                        let kept = (
                            pane.name_field.read(cx).value().to_owned(),
                            pane.opens_field.read(cx).value().to_owned(),
                        );
                        if let Some(new) = &mut pane.browsing.new {
                            new.renaming = true;
                            new.before_rename = Some(kept);
                            new.error = None;
                        }
                        let field = pane.name_field.read(cx).focus.clone();
                        pane.enter_field(field, window, cx);
                    }))
            };
            head = head.child(rename.ml_auto());
        }
        if let Some(browser_id) = new.id.clone() {
            let show = if self.orders.read(cx).is_showing(&browser_id) {
                small(ui::busy_button("access-browser-show", "Opening…"))
            } else {
                small(ui::button_if(
                    free,
                    "access-browser-show",
                    "Show the window",
                    Button::Secondary,
                ))
                .debug_selector(|| "access-browser-show".into())
                .on_click(cx.listener(move |pane, _, _, cx| {
                    if !pane.browser_free(&browser_id, cx) {
                        return;
                    }
                    let mut draft_id = None;
                    if let Some(new) = &mut pane.browsing.new {
                        new.error = None;
                        draft_id = Some(new.draft_id);
                    }
                    pane.order(BrowserChange::Show(browser_id.clone()), draft_id, cx);
                }))
            };
            head = head
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s12))
                        .child(div().size(px(t.size.dot)).rounded_full().bg(c.ok))
                        .child("Its Chrome opens in its own window"),
                )
                .child(show.ml_auto());
        }
        let intro = if made {
            "Sign in there to whatever your agents should use. Sites appear below as you sign in. \
             Nothing you type in that window passes through this app or any agent."
        } else {
            "Name it and say where it opens. Open it makes it on this machine and opens its own \
             Chrome window, where you sign in once; the agents you choose then use that session."
        };
        let mut card = card_frame("access-browser-new-sheet").child(head).child(
            ui::text(
                div()
                    .pl(px(t.space.s16))
                    .pr(px(t.space.s20))
                    .pb(px(t.space.s14))
                    .text_color(c.text_2),
                &t.text.status,
            )
            .child(intro),
        );
        if naming {
            let name_line = div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    ui::field_frame(false)
                        .flex_1()
                        .min_w(px(t.size.browser_name))
                        .h(px(t.size.chip + t.space.s4))
                        .child(hinted(&self.name_field, "Name", cx)),
                )
                .when(!made, |el| {
                    el.child(if creating {
                        ui::busy_button("access-browser-create", "Opening")
                    } else {
                        small(ui::button_if(
                            free,
                            "access-browser-create",
                            "Open it",
                            Button::Secondary,
                        ))
                        .on_click(cx.listener(|pane, _, window, cx| {
                            pane.leave_field(window, cx);
                            pane.create_browser(cx);
                        }))
                    })
                });
            let address_line = div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(meta("opens at".into()))
                .child(
                    ui::field_frame(false)
                        .flex_1()
                        .h(px(t.size.chip + t.space.s4))
                        .child(hinted(&self.opens_field, "site.com", cx)),
                );
            card = card.child(part(
                "Name",
                None,
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s8))
                    .py(px(t.space.s4))
                    .child(name_line)
                    .child(address_line),
            ));
        }
        if made {
            let now = chrono::Local::now().fixed_offset();
            let found = detail
                .and_then(|d| d.browser.checked_at.as_deref())
                .and_then(|at| model::time(at, &now))
                .map(|at| format!("found {}", moment(&at, &now)));
            let mut signed = div().flex().flex_col();
            for (at, site) in detail
                .into_iter()
                .flat_map(|d| d.signed_in_to.iter())
                .enumerate()
            {
                signed = signed.child(
                    item()
                        .child(ui::icon("check", t.size.icon, c.ok))
                        .child(
                            ui::text(ui::mono(site.domain.clone()), &t.text.status)
                                .text_color(c.text)
                                .flex_1(),
                        )
                        .when(at == 0, |el| el.children(found.clone().map(meta))),
                );
            }
            if detail.is_none_or(|d| d.signed_in_to.is_empty()) {
                signed = signed
                    .child(item().child("No sign-in found yet."))
                    .child(note_line(CHECK_IS_PARTIAL.into()));
            }
            signed = signed.children(
                detail
                    .into_iter()
                    .flat_map(|d| d.signed_in_to.iter())
                    .filter_map(|s| s.note.clone())
                    .map(warning_note),
            );
            card = card
                .child(part("Signed in", None, signed))
                .child(part(
                    "Agents",
                    Some("act as you on its sites"),
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s8))
                        .py(px(t.space.s4))
                        .when(new.chosen.is_empty(), |el| {
                            el.child(div().child("No agent may use it yet."))
                        })
                        .child(self.new_chips(new, model, cx)),
                ))
                .child(self.new_limits(new, detail, cx));
        }
        let said = made.then(|| self.refused_line(&about, cx)).flatten();
        let error = new.error.clone().map(super::super::inline_error);
        card.children(
            said.into_iter()
                .chain(error)
                .map(|line| line.px(px(t.space.s20)).pb(px(t.space.s12))),
        )
        .child(
            card_footer()
                .child(div().flex_1().min_w_0().child(if made {
                    "Saving keeps it with the agents you chose. Discarding signs out and deletes \
                     this Chrome."
                } else {
                    "Nothing is made until you open it."
                }))
                // While the browser is being made there is nothing yet to
                // cancel.
                .child(if creating {
                    ui::text_action_if(false, "access-browser-cancel", "Cancel").opacity(c.off_dim)
                } else if discarding {
                    ui::text_action_if(false, "access-browser-cancel", "Discarding…")
                } else {
                    // Nothing is made yet that Cancel would have to end.
                    let ready = (free && !self.sheet_unread()) || !made;
                    let action = ui::text_action_if(
                        ready,
                        "access-browser-cancel",
                        if made { "Discard" } else { "Cancel" },
                    )
                    .when(made, |el| el.text_color(c.attention_text))
                    .on_click(cx.listener(|pane, _, window, cx| pane.cancel_new(window, cx)));
                    resting_unless(ready, action)
                })
                .when(made, |el| {
                    el.child(if saving {
                        ui::busy_button("access-browser-save", "Saving")
                    } else {
                        small(ui::button_if(
                            free,
                            format!("access-browser-save-{}", self.choices_changed),
                            "Save browser",
                            Button::Primary,
                        ))
                        .on_click(cx.listener(|pane, _, window, cx| pane.save_new(window, cx)))
                    })
                }),
        )
    }

    /// The agents a new browser offers, each a chip that chooses it, and
    /// another agent from a menu.
    fn new_chips(&self, new: &NewBrowser, model: &model::Model, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let saving = self.is_saving(cx);
        let mut chips = div().flex().flex_wrap().items_center().gap(px(t.space.s6));
        for agent in &new.offered {
            let on = new.chosen.contains(agent);
            let name = agent.clone();
            let chip = agent_chip(
                choice_id("access-browser-choose", &self.chosen(agent)),
                agent,
                on,
            );
            chips = chips.child(if saving {
                chip.opacity(c.off_dim).cursor_default()
            } else {
                chip.on_click(cx.listener(move |pane, _, _, cx| {
                    if pane.is_saving(cx) {
                        return;
                    }
                    if let Some(new) = &mut pane.browsing.new {
                        new.toggle(&name);
                    }
                    cx.notify();
                }))
            });
        }
        let offered: std::collections::HashSet<&str> =
            new.offered.iter().map(String::as_str).collect();
        let other =
            |agent: &&Agent| agent.access.writable() && !offered.contains(agent.name.as_str());
        let has_others = model.listed().any(|agent| other(&agent));
        chips.child(
            self.with_menu(
                Menu::BrowserAnother,
                ui::text(
                    div()
                        .id("access-browser-another")
                        .flex()
                        .items_center()
                        .gap(px(t.space.s4 + 1.0))
                        .h(px(t.size.chip + t.space.s4))
                        .pl(px(t.space.s8))
                        .pr(px(t.space.s10))
                        .rounded(px(t.radius.pill))
                        .border(px(t.size.hairline))
                        .border_dashed()
                        .border_color(c.muted)
                        .text_color(c.muted)
                        .cursor_pointer(),
                    &t.text.meta,
                )
                .child(ui::icon("plus", t.size.icon - 2.0, c.muted))
                .child("another agent"),
                has_others && !saving,
                |cx| {
                    model
                        .listed()
                        .filter(other)
                        .map(|agent| {
                            let name = agent.name.clone();
                            let registration = agent.registration_id.clone();
                            // A press begun on another agent of this name isn't
                            // for this row.
                            let id = registration.as_deref().unwrap_or(&name);
                            ui::menu_item(
                                SharedString::from(format!("access-browser-another-{id}")),
                                None,
                                name.clone(),
                                None,
                            )
                            .font_family(t.font.mono.clone())
                            .on_click(cx.listener(
                                move |pane, _, _, cx| {
                                    pane.menu = None;
                                    if pane.is_saving(cx)
                                        || !pane.still_listed(&name, &registration)
                                    {
                                        cx.notify();
                                        return;
                                    }
                                    if let Some(new) = &mut pane.browsing.new {
                                        new.offered.push(name.clone());
                                        new.chosen.push(name.clone());
                                        new.error = None;
                                    }
                                    cx.notify();
                                },
                            ))
                        })
                        .collect()
                },
                cx,
            ),
        )
    }

    /// A new browser's limit: keeping agents on its sites, saved with it.
    fn new_limits(&self, new: &NewBrowser, detail: Option<&Detail>, cx: &mut Context<Self>) -> Div {
        let c = colors();
        let saving = self.is_saving(cx);
        let sites = match detail {
            Some(detail) if !detail.policies.sites.is_empty() => detail.policies.sites.join(" · "),
            Some(detail) => detail.browser.signed_in_to.join(" · "),
            None => String::new(),
        };
        let switch = ui::switch("access-browser-new-keep", new.keep_on_sites);
        let switch = if saving {
            switch.opacity(c.off_dim).cursor_default()
        } else {
            switch.on_click(cx.listener(|pane, _, _, cx| {
                if pane.is_saving(cx) {
                    return;
                }
                if let Some(new) = &mut pane.browsing.new {
                    new.keep_on_sites = !new.keep_on_sites;
                    new.error = None;
                }
                cx.notify();
            }))
        };
        part(
            "Limits",
            None,
            limit(
                "Keep agents on these sites",
                if sites.is_empty() {
                    "Limits top-level navigation to this browser's signed-in sites.".to_owned()
                } else {
                    format!("Limits top-level navigation to {sites}.")
                },
                switch,
            ),
        )
    }
}

/// What a card's head says of a browser nobody is using: how many agents
/// may use it, that it is signing in, or that the last check found no
/// sign-in, which warns.
fn state_label(browser: &Browser, detail: Option<&Detail>) -> (String, bool) {
    match browser.state {
        State::SignedOut => ("no sign-in found".into(), true),
        State::SigningIn if !unsaved(browser, detail) => {
            ("you are signing in to a site".into(), false)
        }
        State::SigningIn => ("signing in".into(), false),
        State::InUse => ("in use".into(), false),
        State::Unknown => (String::new(), false),
        State::Given | State::Nobody => match browser.agents {
            0 => ("no agent may use it".into(), false),
            n => (
                format!(
                    "{n} agent{} may use it · nobody is using it",
                    if n == 1 { "" } else { "s" }
                ),
                false,
            ),
        },
    }
}

/// The sites a browser's card names: what it is signed in to, or where it
/// opens before it is.
pub(in crate::desktop::views::access) fn sites(browser: &Browser) -> String {
    if browser.signed_in_to.is_empty() {
        host(&browser.opens_at).to_owned()
    } else {
        browser.signed_in_to.join(" · ")
    }
}

/// What an agent's row for a browser says, from the browser's newest
/// session: "in use now" or "last used 2 h ago" for the agent's own, "used by
/// <agent>" for another's, "no agent uses it" for a browser given to none.
pub(in crate::desktop::views::access) fn row_note(
    newest: Option<&Session>,
    agent: &str,
    browser: &Browser,
    now: &DateTime<FixedOffset>,
) -> String {
    match newest {
        Some(Session {
            agent: Some(other), ..
        }) if other != agent => format!("used by {other}"),
        Some(session) => last_used(session, now),
        None if browser.agents == 0 => "no agent uses it".into(),
        None => String::new(),
    }
}

/// When a browser was last used: "in use now" while its session is open,
/// else "last used 12 min ago", "2 h ago", "yesterday" or its date.
pub(in crate::desktop::views::access) fn last_used(
    session: &Session,
    now: &DateTime<FixedOffset>,
) -> String {
    let Some(ended) = session.ended_at.as_deref() else {
        return "in use now".into();
    };
    let Some(ended) = model::time(ended, now) else {
        return "last used".into();
    };
    let minutes = (*now - ended).num_minutes().max(0);
    match (now.date_naive() - ended.date_naive()).num_days() {
        _ if minutes < 60 => format!("last used {minutes} min ago"),
        0 => format!("last used {} h ago", minutes / 60),
        1 => "last used yesterday".into(),
        _ => format!("last used {}", ended.format("%-d %b")),
    }
}

/// Core reads a sign-in from the cookies of the sites it knows, so finding
/// none is no proof that there is none.
const CHECK_IS_PARTIAL: &str =
    "The check knows only some sites, so it can miss one you are signed in to.";

/// The last check of a browser's sign-ins, and the button for a new one.
pub(in crate::desktop::views::access) fn checked(
    browser: &Browser,
    now: &DateTime<FixedOffset>,
) -> String {
    browser
        .checked_at
        .as_deref()
        .and_then(|at| model::time(at, now))
        .map_or_else(
            || "check the session now".to_owned(),
            |at| format!("session checked {}", moment(&at, now)),
        )
}

/// When a session began: "today 10:12", "yesterday", or its date.
pub(in crate::desktop::views::access) fn when(at: &str, now: &DateTime<FixedOffset>) -> String {
    let Some(at) = model::time(at, now) else {
        return String::new();
    };
    let days = (now.date_naive() - at.date_naive()).num_days();
    match days {
        0 => format!("today {}", at.format("%H:%M")),
        1 => "yesterday".into(),
        _ => at.format("%-d %b").to_string(),
    }
}

/// What a session's row says of it: "still open · 3 tabs", "6 minutes ·
/// drafted 1 post, waited for you", "opened it yourself for 2 minutes".
pub(super) fn used(session: &Session, now: &DateTime<FixedOffset>) -> String {
    let tabs = |n: u32| format!("{n} tab{}", if n == 1 { "" } else { "s" });
    let (Some(started), Some(ended)) = (
        model::time(&session.started_at, now),
        session
            .ended_at
            .as_deref()
            .and_then(|at| model::time(at, now)),
    ) else {
        return format!("still open · {}", tabs(session.tabs));
    };
    let minutes = (ended - started).num_minutes().max(1);
    let length = match minutes {
        1 => "1 minute".to_owned(),
        2..60 => format!("{minutes} minutes"),
        60..120 => "1 hour".to_owned(),
        _ => format!("{} hours", minutes / 60),
    };
    if session.agent.is_none() {
        return format!("opened it yourself for {length}");
    }
    let mut did: Vec<String> = Vec::new();
    if !session.summary.trim().is_empty() {
        did.push(session.summary.trim().to_owned());
    }
    match session.waited {
        0 => {}
        1 => did.push("waited for you".into()),
        n => did.push(format!("waited for you {n} times")),
    }
    if did.is_empty() {
        length
    } else {
        format!("{length} · {}", did.join(", "))
    }
}

/// A browser's mark: the first letter of its name on a tile, filled when
/// chosen.
pub(in crate::desktop::views::access) fn letter_mark(name: &str, size: f32, filled: bool) -> Div {
    let (t, c) = (tokens(), colors());
    let letter = name
        .trim()
        .chars()
        .next()
        .map_or_else(|| "?".to_owned(), |ch| ch.to_uppercase().collect());
    ui::text(
        div()
            .flex_shrink_0()
            .size(px(size))
            .rounded(px(size * 0.28))
            .flex()
            .items_center()
            .justify_center()
            .when(filled, |el| el.bg(c.line_strong).text_color(c.text))
            .when(!filled, |el| {
                el.bg(c.selected)
                    .border(px(t.size.hairline))
                    .border_color(c.line_strong)
                    .text_color(c.text_2)
            }),
        if size < t.size.browser_mark {
            &t.text.meta
        } else {
            &t.text.row
        },
    )
    .font_weight(t.text.label.weight())
    .child(letter)
}

/// A chip that chooses an agent, ticked while it is chosen.
pub(super) fn agent_chip(id: SharedString, agent: &str, on: bool) -> Stateful<Div> {
    chip_frame(id, on)
        .when(on, |el| {
            el.pl(px(tokens().space.s8)).child(ui::icon(
                "check",
                tokens().size.icon - 2.0,
                colors().accent_text,
            ))
        })
        .child(agent.to_owned())
}

/// An agent a click takes out: its name, then ×.
pub(super) fn removable_chip(id: SharedString, agent: &str) -> Stateful<Div> {
    chip_frame(id, true)
        .pr(px(tokens().space.s8))
        .child(agent.to_owned())
        .child(ui::icon(
            "x",
            tokens().size.icon - 2.0,
            colors().accent_text,
        ))
        .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Remove access")).into())
}

fn chip_frame(id: SharedString, on: bool) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .h(px(t.size.chip + t.space.s4))
            .px(px(t.space.s10))
            .rounded(px(t.radius.pill))
            .border(px(t.size.hairline))
            .font_family(t.font.mono.clone())
            .cursor_pointer(),
        &t.text.meta,
    )
    .when(on, |el| {
        el.bg(c.accent_soft)
            .border_color(c.accent)
            .text_color(c.text)
    })
    .when(!on, |el| {
        el.border_color(c.line_strong).text_color(c.text_2)
    })
}

/// A browser's card, as an agent's detail draws its own: its parts below
/// its head.
pub(super) fn card_frame(id: impl Into<SharedString>) -> Stateful<Div> {
    let id = id.into();
    let selector = id.clone();
    ui::group_card()
        .id(id)
        .debug_selector(move || selector.to_string())
}

/// A card's last line: a muted note and what can be done about it.
pub(super) fn card_footer() -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s16))
            .py(px(t.space.s10))
            .pl(px(t.space.s16))
            .pr(px(t.space.s20))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.muted),
        &t.text.meta,
    )
}

/// One part of an open card: its label at the left, as an agent's rows have
/// theirs, with what is not known yet under it, and its lines beside them or,
/// where the card is too narrow for that, below them.
pub(super) fn part(label: &'static str, note: Option<&str>, lines: Div) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .gap_x(px(t.space.s12))
            .gap_y(px(t.space.s4))
            .py(px(t.space.s10))
            .pl(px(t.space.s16))
            .pr(px(t.space.s14))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.text_2),
        &t.text.row,
    )
    .child(
        div()
            .w(px(t.size.access_label))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .pt(px(t.space.s8))
            .child(ui::text(div().text_color(c.text), &t.text.row_selected).child(label))
            .children(note.map(|note| meta(note.to_owned()))),
    )
    .child(lines.flex_1().min_w(px(t.size.browser_lines)))
}

/// A line of a card's part. What has no room in it goes below, whole.
pub(super) fn item() -> Div {
    let t = tokens();
    div()
        .flex()
        .flex_wrap()
        .flex_shrink_0()
        .items_center()
        .gap_x(px(t.space.s10))
        .gap_y(px(t.space.s6))
        .min_h(px(t.size.browser_line))
        .whitespace_nowrap()
}

/// What a line says beside a name: it wraps, or goes below the name where that
/// leaves it too little room.
pub(super) fn beside_name(words: Div) -> Div {
    words
        .flex_1()
        .min_w(px(tokens().size.access_label))
        .whitespace_normal()
}

/// A limit: what it is, what it does, and its switch.
fn limit(label: &'static str, note: String, switch: impl IntoElement) -> Div {
    let (t, c) = (tokens(), colors());
    // The note wraps: one says what sharing the browser's sign-ins means.
    item()
        .min_h(px(t.size.browser_band))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s2 + 1.0))
                .child(div().text_color(c.text).child(label))
                .child(meta(note).whitespace_normal()),
        )
        .child(switch)
}

/// An agent's name on a card.
pub(super) fn agent_name(agent: &str) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(ui::mono(agent.to_owned()), &t.text.status)
        .text_color(c.text)
        .font_weight(t.text.row_selected.weight())
}

/// A part's last line, which adds to it; `ready` as in [`ui::button_if`].
pub(super) fn add_line(
    ready: bool,
    id: impl Into<gpui::ElementId>,
    label: &'static str,
) -> Stateful<Div> {
    let (t, c) = (tokens(), colors());
    item()
        .id(id)
        .text_color(c.text_2)
        .when(ready, |el| el.cursor_pointer())
        .when(!ready, |el| el.cursor_default())
        // Always registered, so the hover stays tracked.
        .hover(|el| {
            if ready {
                el.text_color(colors().text)
            } else {
                el
            }
        })
        .child(
            div()
                .w(px(t.space.s20))
                .flex()
                .justify_center()
                .child(ui::icon("plus", t.size.icon, c.muted)),
        )
        .child(label)
}

/// A note Core gives for a sign-in.
pub(super) fn note_line(note: String) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .flex_shrink_0()
            .items_start()
            .gap(px(t.space.s8))
            .py(px(t.space.s6))
            .text_color(c.text_2),
        &t.text.meta,
    )
    .child(ui::icon("info", t.size.icon - 1.0, c.muted).mt(px(t.space.s2)))
    .child(div().flex_1().min_w_0().child(note))
}

/// A note Core gives for a sign-in, in the new browser sheet.
fn warning_note(note: String) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .items_start()
            .gap(px(t.space.s8))
            .py(px(t.space.s8))
            .px(px(t.space.s10))
            .rounded(px(t.radius.row))
            .bg(c.accent_soft)
            .text_color(c.text),
        &t.text.meta,
    )
    .child(ui::icon("triangle-alert", t.size.icon - 1.0, c.accent_text).mt(px(t.space.s2)))
    .child(div().flex_1().min_w_0().child(note))
}

/// Why an agent's hold is not watched: on another machine, else what the
/// last Watch asked of it found, else that the detail shown has no endpoint,
/// as `known`. What Watch found comes first: a read that failed is not hidden
/// behind an older detail without an endpoint. One without an endpoint is said
/// by whether the browser is `with_person` as it is listed now.
pub(in crate::desktop::views::access) fn why_unwatched(
    here: bool,
    with_person: bool,
    known: bool,
    asked: Option<Unwatched>,
) -> Option<&'static str> {
    if !here {
        return Some(WATCHED_ELSEWHERE);
    }
    let found = asked.or(known.then_some(Unwatched::NoEndpoint))?;
    Some(match found {
        Unwatched::NotRead => WATCH_NOT_READ,
        Unwatched::NoEndpoint if with_person => WITH_THE_PERSON,
        Unwatched::NoEndpoint => NOTHING_TO_WATCH,
    })
}
