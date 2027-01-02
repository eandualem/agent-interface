//! The signed-in browser's parts: the agents' site requests, the owner's
//! sign-in with Done and Cancel, who may use each site, and the agents
//! waiting to hold it.

use super::render::{
    add_line, agent_chip, agent_name, beside_name, card_frame, item, note_line, part,
    removable_chip,
};
use super::*;
use agent_interface_roster::profiles::browsers::{SignInState, Waiter};

impl Pane {
    /// The agents' requests for sites the owner has still to answer, each
    /// with Sign in and Decline; none while there are none.
    pub(super) fn requests_card(
        &self,
        model: &model::Model,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let (t, c) = (tokens(), colors());
        let requests = open_requests(model.requests.as_deref()?);
        if requests.is_empty() {
            return None;
        }
        let now = chrono::Local::now().fixed_offset();
        let small = |button: Stateful<Div>| button.h(px(t.size.chip + t.space.s4));
        let mut lines = div().flex().flex_col();
        for request in requests {
            let asks = if request.reauth {
                format!("Sign in again to {}", request.host)
            } else {
                format!("asks to use {}", request.host)
            };
            let at = crate::desktop::site_requests::asked(request, &now)
                .map(|at| format!(" · {at}"))
                .unwrap_or_default();
            let decline_key = format!("access-request-decline-{}", request.id);
            let mut line = item()
                .child(ui::agent_mark(&request.agent, t.space.s20))
                .child(agent_name(&request.agent))
                // Whole, so two requests for long hosts that differ at
                // their ends tell apart.
                .child(
                    beside_name(div().child(format!("{asks}{at}")))
                        .debug_selector(|| format!("access-request-asks-{}", request.id)),
                )
                .when(!self.on_this_machine(Some(&request.machine)), |el| {
                    el.children(
                        model::machine_label(
                            Some(request.machine.as_str()),
                            model::machine_name(model, &request.machine),
                            None,
                        )
                        .map(|label| {
                            super::super::machine_chip(&request.id, &request.machine, label)
                        }),
                    )
                });
            let about = About::Request(request.id.clone());
            line = match request.state {
                RequestState::SigningIn => line.child(meta("You are signing in".into())),
                _ => {
                    let (sign, decline) = (request.id.clone(), request.id.clone());
                    let ready = self.is_free(&about, cx);
                    let orders = self.orders.read(cx);
                    // Not for its machine's orders, which can take minutes.
                    let declines = !orders.is_ordered(&about);
                    let opening = orders.ordered(
                        |change| matches!(change, BrowserChange::SignIn(id) if *id == sign),
                    );
                    let sign_key = format!("access-request-sign-in-{sign}");
                    let button = if opening {
                        let selector = format!("access-request-opening-{sign}");
                        small(ui::busy_button(sign_key, "Opening…"))
                            .debug_selector(move || selector)
                    } else {
                        // Not while a new browser's sheet hides the cards.
                        let offered = self.browsing.new.is_none();
                        small(ui::button_if(
                            offered && ready,
                            sign_key.clone(),
                            "Sign in",
                            Button::Primary,
                        ))
                        .debug_selector(move || sign_key)
                        .when(offered, |el| {
                            el.on_click(
                                cx.listener(move |pane, _, _, cx| pane.sign_in_request(&sign, cx)),
                            )
                        })
                    };
                    line.children(self.waits(&about, cx)).child(
                        div()
                            .ml_auto()
                            .flex()
                            .items_center()
                            .gap(px(t.space.s10))
                            .child(button)
                            .child(resting_unless(
                                declines,
                                ui::text_action_if(declines, decline_key.clone(), "Decline")
                                    .debug_selector(move || decline_key)
                                    .on_click(cx.listener(move |pane, _, _, cx| {
                                        pane.decline(&decline, cx)
                                    })),
                            )),
                    )
                }
            };
            lines = lines.child(line);
            if !request.reason.trim().is_empty() {
                lines = lines.child(
                    meta(format!("“{}”", request.reason.trim()))
                        .pl(px(t.space.s20 + t.space.s10))
                        .pb(px(t.space.s6)),
                );
            }
            lines = lines.children(
                self.refused_line(&about, cx)
                    .map(|line| line.pl(px(t.space.s20 + t.space.s10)).pb(px(t.space.s6))),
            );
        }
        Some(
            card_frame("access-browser-requests")
                .border_color(c.attention_text)
                .child(part("Sign-ins", None, lines)),
        )
    }

    /// The owner's sign-in in the browser's own Chrome window, with Done,
    /// who gets its site, and Cancel; none while there is none.
    pub(super) fn sign_in_card(
        &self,
        detail: &Detail,
        model: &model::Model,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        let sign_in = detail.sign_in.as_ref()?;
        let request = sign_in.request_id.as_deref().and_then(|id| {
            model
                .requests
                .as_deref()?
                .iter()
                .find(|request| request.id == id)
        });
        // A request not read yet may be a renewal: Done then gives the
        // site to the agent that asked alone, as Core does.
        let unread = sign_in.request_id.is_some() && request.is_none();
        let alone = unread || request.is_some_and(|request| request.reauth);
        let done = self.browsing.done.get(&sign_in.id);
        let unknown = sign_in.state == SignInState::Unknown;
        let title = match sign_in.state {
            SignInState::WindowClosed => format!("The sign-in window for {} closed", sign_in.host),
            _ => format!("Signing in to {}…", sign_in.host),
        };
        let body = match sign_in.state {
            // A state from a newer Core is never offered as one to finish.
            SignInState::Unknown => crate::desktop::site_requests::UNKNOWN_SIGN_IN.to_owned(),
            SignInState::WindowClosed => {
                "If you signed in before closing it, press Done. Otherwise press Cancel.".to_owned()
            }
            _ => format!(
                "{} No agent uses this browser meanwhile.",
                crate::desktop::site_requests::sign_in_step(
                    "the Chrome window that opened",
                    self.on_this_machine(Some(&detail.browser.machine)),
                )
            ),
        };
        // Done adds to the agents a site has already; it never takes one
        // away.
        let kept: Vec<String> = detail
            .sites
            .iter()
            .find(|site| site.host == sign_in.host)
            .map(|site| site.agents.clone())
            .unwrap_or_default();
        let who = match request {
            None if unread => format!("Done lets the agent that asked use {}.", sign_in.host),
            Some(request) if request.reauth => format!(
                "This renews the sign-in {} uses. Nobody new may use {}.",
                request.agent, sign_in.host
            ),
            Some(request) => format!("Done lets {} use {}.", request.agent, sign_in.host),
            None if kept.is_empty() => {
                format!("Done adds {}. Choose who may use it.", sign_in.host)
            }
            None => format!(
                "Done keeps who may use {} and adds anyone you choose.",
                sign_in.host
            ),
        };
        let mut card = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .px(px(t.space.s16))
            .py(px(t.space.s12))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .bg(c.accent_soft)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .when(sign_in.state == SignInState::SigningIn, |el| {
                        el.child(ui::sending_spinner(SharedString::from(format!(
                            "access-sign-in-{}",
                            sign_in.id
                        ))))
                    })
                    .child(
                        // It wraps: the site can be long.
                        ui::text(
                            div().flex_1().min_w_0().text_color(c.text),
                            &t.text.row_selected,
                        )
                        .debug_selector(|| "access-sign-in-title".into())
                        .child(title),
                    ),
            )
            .child(meta(body))
            .when(!unknown, |el| {
                el.child(ui::text(div().text_color(c.text), &t.text.row).child(who))
            });
        if !alone && !unknown {
            let requester = request.map(|r| r.agent.as_str());
            let fixed: Vec<&str> = requester
                .into_iter()
                .chain(
                    kept.iter()
                        .map(String::as_str)
                        .filter(|a| Some(*a) != requester),
                )
                .collect();
            let chosen = done.map(|d| d.agents.as_slice()).unwrap_or_default();
            let allow_all = done
                .and_then(|d| d.allow_all)
                .unwrap_or_else(|| self.site_allows_all(&sign_in.host));
            card = card.child(self.agent_picks(
                Pick::Done {
                    browser: sign_in.browser.clone(),
                    sign_in: sign_in.id.clone(),
                },
                chosen,
                &fixed,
                &detail.browser,
                model,
                cx,
            ));
            if detail.browser.is_default {
                let (browser, id) = (sign_in.browser.clone(), sign_in.id.clone());
                card = card.child(all_agents_line(
                    &detail.browser,
                    &sign_in.host,
                    ui::switch(
                        SharedString::from(format!("access-sign-in-all-agents-{id}")),
                        allow_all,
                    )
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        // As sent, while Done is on its way.
                        if pane.orders.read(cx).is_finishing(&id) {
                            return;
                        }
                        let done = pane.browsing.done_for(&browser, &id);
                        done.allow_all = Some(!allow_all);
                        done.error = None;
                        cx.notify();
                    })),
                ));
            }
        }
        if let Some(error) = done.and_then(|done| done.error.clone()) {
            card = card.child(super::super::inline_error(error));
        }
        let free = self.browser_free(&sign_in.browser, cx);
        let (done_sign_in, cancel) = (sign_in.clone(), sign_in.id.clone());
        let small = |button: Stateful<Div>| button.h(px(t.size.chip + t.space.s4));
        card = card.child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(div().flex_1())
                .child(
                    small(ui::button_if(
                        free,
                        format!("access-browser-cancel-sign-in-{}", sign_in.id),
                        "Cancel",
                        Button::Secondary,
                    ))
                    .on_click(cx.listener(move |pane, _, _, cx| pane.cancel_sign_in(&cancel, cx))),
                )
                .when(!unknown, |el| {
                    el.child(
                        small(ui::button_if(
                            free,
                            format!(
                                "access-browser-done-{}-{}",
                                sign_in.id, self.choices_changed
                            ),
                            "Done",
                            Button::Primary,
                        ))
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.complete(&done_sign_in, alone, cx)
                        })),
                    )
                }),
        );
        Some(card)
    }

    /// Who may use the browser on each site the owner approved, and adding
    /// one; none from a Core that keeps no sites.
    pub(super) fn sites_part(
        &self,
        detail: &Detail,
        model: &model::Model,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        let drawn = detail.sites_revision?;
        let browser = &detail.browser;
        let fresh = self.sites_editable();
        let free = self.browser_free(&browser.id, cx);
        let mut lines = div().flex().flex_col().gap(px(t.space.s4));
        for site in &detail.sites {
            let id = browser.id.clone();
            let removed = Site {
                agents: Vec::new(),
                allow_all_agents: false,
                ..site.clone()
            };
            let nobody = site.agents.is_empty() && !site.allow_all_agents;
            let remove = (!nobody && fresh).then(|| {
                resting_unless(
                    free,
                    ui::text_action_if(
                        free,
                        format!("access-site-remove-{}-{drawn}", site.host),
                        "Remove access",
                    )
                    .text_color(c.attention_text)
                    .on_click(cx.listener(move |pane, _, _, cx| {
                        pane.set_site(&id, removed.clone(), drawn, None, cx)
                    })),
                )
            });
            // The whole host, wrapped, as two long ones may differ only at
            // their ends.
            lines = lines.child(
                item()
                    .child(ui::icon("globe", t.size.icon, c.muted))
                    .child(
                        ui::text(
                            div()
                                .font_family(t.font.mono.clone())
                                .child(site.host.clone()),
                            &t.text.status,
                        )
                        .text_color(c.text)
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal(),
                    )
                    .when(nobody, |el| el.child(meta("no agent may use it".into())))
                    .children(remove),
            );
            lines = lines.child(
                div()
                    .pl(px(t.space.s20 + t.space.s10))
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s4))
                    .child(self.agent_picks(
                        Pick::Site {
                            browser: browser.id.clone(),
                            host: site.host.clone(),
                            drawn,
                        },
                        &site.agents,
                        &[],
                        browser,
                        model,
                        cx,
                    ))
                    .when(browser.is_default, |el| {
                        let id = browser.id.clone();
                        let toggled = Site {
                            allow_all_agents: !site.allow_all_agents,
                            ..site.clone()
                        };
                        let switch = ui::switch(
                            SharedString::from(format!("access-site-all-{}-{drawn}", site.host)),
                            site.allow_all_agents,
                        );
                        let switch = if fresh {
                            resting_unless(free, switch).on_click(cx.listener(
                                move |pane, _, _, cx| {
                                    pane.set_site(&id, toggled.clone(), drawn, None, cx)
                                },
                            ))
                        } else {
                            switch.cursor_default().opacity(c.off_dim)
                        };
                        el.child(all_agents_line(browser, &site.host, switch))
                    }),
            );
        }
        if detail.sites.is_empty() {
            lines = lines.child(item().child("No site added yet."));
        }
        // Core takes no other sign-in until the owner's ends.
        if detail.sign_in.is_none() {
            lines = lines.child(self.add_site_line(&browser.id, cx));
        }
        Some(part(
            "Sites",
            Some(if self.browsing.detail_fresh {
                "who may act as you, site by site"
            } else {
                "waiting for a fresh read"
            }),
            lines,
        ))
    }

    /// Whether this machine's signed-in browser has a card before it is made.
    /// Only from a Core that keeps sites, which lists requests.
    pub(super) fn offers_first_site(&self, model: &model::Model) -> bool {
        let mut items = model.browsers.items.iter();
        let made = items.any(|b| b.is_default && self.on_this_machine(Some(&b.machine)));
        !made && model.browsers_read && model.requests.is_some() && self.browsing.new.is_none()
    }

    /// This machine's signed-in browser before it is made: "Add a site"
    /// makes it.
    pub(super) fn first_site_card(
        &self,
        model: &model::Model,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        if !self.offers_first_site(model) {
            return None;
        }
        Some(
            card_frame("access-browser-first-site").child(part(
                "Signed-in browser",
                None,
                div()
                    .flex()
                    .flex_col()
                    .child(
                        item()
                            .child(div().flex_1().child("None on this machine yet."))
                            .children(self.carries_out(THIS_MACHINE, cx)),
                    )
                    .children(self.refused_line(&About::Browser(THIS_MACHINE.to_owned()), cx))
                    .child(self.add_site_line(THIS_MACHINE, cx)),
            )),
        )
    }

    /// "Add a site" to the browser `id`, or [`THIS_MACHINE`]'s default
    /// browser before it is made; while it is open, the address to sign in
    /// to.
    fn add_site_line(&self, id: &str, cx: &mut Context<Self>) -> Div {
        let t = tokens();
        let open = self
            .browsing
            .adding_site
            .as_ref()
            .filter(|(adding, _)| adding == id);
        let id = id.to_owned();
        let about = About::Browser(id.clone());
        let Some((_, error)) = open else {
            return div().child(
                add_line(true, "access-browser-add-site", "Add a site").on_click(
                    cx.listener(move |pane, _, window, cx| pane.open_add_site(&id, window, cx)),
                ),
            );
        };
        let small = |button: Stateful<Div>| button.h(px(t.size.chip + t.space.s4));
        // The address as sent: one typed since is not what Chrome opens at.
        let opening = self.orders.read(cx).under_way().any(|order| {
            let pressed = self.browsing.pressed.get(&order.number);
            matches!(order.change, BrowserChange::AddSite(..))
                && pressed.is_some_and(|pressed| pressed.draft == Some(self.browsing.site_draft))
        });
        let cancel = ui::text_action_if(!opening, "access-browser-add-site-close", "Cancel");
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .py(px(t.space.s4))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(t.space.s8))
                    .gap_y(px(t.space.s6))
                    .child(
                        ui::field_frame(false)
                            .flex_1()
                            .min_w(px(t.size.access_label))
                            .h(px(t.size.chip + t.space.s4))
                            .child(hinted(&self.site_field, "https://site.com/sign-in", cx)),
                    )
                    .children(self.waits(&about, cx))
                    .child(
                        div()
                            .ml_auto()
                            .flex()
                            .items_center()
                            .gap(px(t.space.s8))
                            .child(if opening {
                                cancel.opacity(colors().off_dim)
                            } else {
                                cancel.on_click(cx.listener(|pane, _, window, cx| {
                                    pane.close_add_site(window, cx)
                                }))
                            })
                            .child(if opening {
                                small(ui::busy_button("access-browser-add-site-go", "Opening…"))
                                    .debug_selector(|| "access-browser-add-site-opening".into())
                            } else {
                                small(ui::button_if(
                                    self.is_free(&about, cx),
                                    "access-browser-add-site-go",
                                    "Sign in",
                                    Button::Primary,
                                ))
                                .debug_selector(|| "access-browser-add-site-go".into())
                                .on_click(cx.listener(|pane, _, _, cx| pane.add_site(cx)))
                            }),
                    ),
            )
            .child(meta(
                "Chrome opens at this address for you to sign in. Done adds its site.".into(),
            ))
            .children(error.clone().map(super::super::inline_error))
    }

    /// Whether the sites can be changed: drawn from a fresh read, and with
    /// no sign-in of the owner's under way, until which Core refuses them.
    fn sites_editable(&self) -> bool {
        self.browsing.detail_fresh
            && self
                .browsing
                .detail
                .as_ref()
                .is_some_and(|detail| detail.sign_in.is_none())
    }

    /// The agents chosen for a site, or for a sign-in's Done, each with ×,
    /// and a menu of the browser's machine's agents to add another;
    /// `requester`, which gets it anyway, is named first and fixed.
    fn agent_picks(
        &self,
        pick: Pick,
        chosen: &[String],
        fixed: &[&str],
        browser: &Browser,
        model: &model::Model,
        cx: &mut Context<Self>,
    ) -> Div {
        let t = tokens();
        let fresh = matches!(pick, Pick::Done { .. }) || self.sites_editable();
        // Choosing for a sign-in's Done sends nothing until Done.
        let ready = matches!(pick, Pick::Done { .. }) || self.browser_free(&browser.id, cx);
        let mut row = div().flex().flex_wrap().items_center().gap(px(t.space.s6));
        // The agent that asked, and those a site keeps, are not the card's
        // to take out.
        for agent in fixed {
            row = row.child(
                agent_chip(
                    SharedString::from(format!("access-pick-asked-{agent}")),
                    agent,
                    true,
                )
                .cursor_default(),
            );
        }
        let key = pick.key();
        for agent in chosen.iter().filter(|a| !fixed.contains(&a.as_str())) {
            let id = SharedString::from(format!("{key}-agent-{agent}"));
            row = row.child(if fresh {
                let chip = resting_unless(ready, removable_chip(id, agent));
                let (pick, agent) = (pick.clone(), agent.clone());
                chip.on_click(
                    cx.listener(move |pane, _, _, cx| pane.pick(&pick, &agent, false, cx)),
                )
            } else {
                agent_chip(id, agent, true).cursor_default()
            });
        }
        let candidates: Vec<(String, Option<String>)> = model
            .listed()
            .filter(|agent| {
                // Core grants a site only to an agent placed on its machine.
                agent
                    .machine
                    .as_ref()
                    .is_some_and(|machine| machine.id == browser.machine)
                    && !chosen.contains(&agent.name)
                    && !fixed.contains(&agent.name.as_str())
            })
            .map(|agent| (agent.name.clone(), agent.registration_id.clone()))
            .collect();
        let menu = match &pick {
            Pick::Site { host, .. } => Menu::SiteAgent({
                let mut hasher = std::hash::DefaultHasher::new();
                std::hash::Hash::hash(&(&browser.id, host), &mut hasher);
                std::hash::Hasher::finish(&hasher)
            }),
            Pick::Done { .. } => Menu::SignInAgent,
        };
        let label = if chosen.is_empty() && fixed.is_empty() {
            "Let an agent use it"
        } else {
            "Another agent"
        };
        // An older Core takes the added names as the agents they name when
        // the change arrives, so only from a fresh read of the agents.
        let has_choices = ready && fresh && model.overview_fresh && !candidates.is_empty();
        row.child(self.with_menu(
            menu,
            resting_unless(
                ready,
                add_line(has_choices, SharedString::from(pick.add_key()), label),
            ),
            has_choices,
            |cx| {
                candidates
                    .into_iter()
                    .map(|(name, registration)| {
                        let pick = pick.clone();
                        // A press begun on another agent of this name isn't
                        // for this row.
                        let id = registration.as_deref().unwrap_or(&name);
                        let selector = format!("{key}-add-{name}");
                        ui::menu_item(
                            SharedString::from(format!("{key}-add-{id}")),
                            None,
                            name.clone(),
                            None,
                        )
                        .debug_selector(|| selector)
                        .font_family(t.font.mono.clone())
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.menu = None;
                            if pane.still_listed(&name, &registration) {
                                pane.pick(&pick, &name, true, cx);
                            }
                            cx.notify();
                        }))
                    })
                    .collect()
            },
            cx,
        ))
    }

    /// Add `agent` to, or take it out of, what `pick` chooses for.
    fn pick(&mut self, pick: &Pick, agent: &str, on: bool, cx: &mut Context<Self>) {
        let with = |agents: &[String]| {
            let mut agents: Vec<String> = agents.iter().filter(|a| *a != agent).cloned().collect();
            if on {
                agents.push(agent.to_owned());
            }
            agents
        };
        match pick {
            Pick::Done { browser, sign_in } => {
                if self.orders.read(cx).is_finishing(sign_in) {
                    return;
                }
                let done = self.browsing.done_for(browser, sign_in);
                done.agents = with(&done.agents);
                done.error = None;
                cx.notify();
            }
            // Only on the browser and sites it was drawn with.
            Pick::Site {
                browser,
                host,
                drawn,
            } => {
                let Some(detail) = &self.browsing.detail else {
                    return;
                };
                if &detail.browser.id != browser || detail.sites_revision != Some(*drawn) {
                    return;
                }
                let Some(site) = detail.sites.iter().find(|site| &site.host == host) else {
                    return;
                };
                let site = Site {
                    agents: with(&site.agents),
                    ..site.clone()
                };
                // The menu adds only the agent it showed: the one listed now.
                let added = on.then(|| self.chosen(agent));
                let (browser, drawn) = (browser.clone(), *drawn);
                self.set_site(&browser, site, drawn, added, cx);
            }
        }
    }

    /// The agents waiting to hold it, first to last, and when an idle one
    /// lets it go; none while nobody waits.
    pub(super) fn waiting_part(&self, detail: &Detail, now: &DateTime<FixedOffset>) -> Option<Div> {
        let t = tokens();
        if detail.waiters.is_empty() {
            return None;
        }
        let mut lines = div().flex().flex_col();
        for (at, Waiter { agent, since }) in detail.waiters.iter().enumerate() {
            let since = model::time(since, now)
                .map(|at| format!("waiting since {}", moment(&at, now)))
                .unwrap_or_default();
            lines = lines.child(
                item()
                    .child(meta(format!("{}.", at + 1)).w(px(t.space.s20)))
                    .child(ui::agent_mark(agent, t.space.s20))
                    .child(agent_name(agent))
                    .child(beside_name(meta(since))),
            );
        }
        if let Some(note) = idle_note(detail, now) {
            lines = lines.child(note_line(note));
        }
        Some(part("Waiting", None, lines))
    }
}

/// What an agent's chosen agents are for: one of a browser's sites, by
/// its host and the sites revision it was drawn with, or the Done of a
/// sign-in, by its ID.
#[derive(Clone)]
enum Pick {
    Site {
        browser: String,
        host: String,
        drawn: u64,
    },
    Done {
        browser: String,
        sign_in: String,
    },
}

impl Pick {
    fn key(&self) -> String {
        match self {
            // A click made on sites since changed is never applied to them.
            Self::Site {
                browser,
                host,
                drawn,
            } => format!("access-site-agent-{browser}-{host}-{drawn}"),
            Self::Done { sign_in, .. } => format!("access-sign-in-agent-{sign_in}"),
        }
    }

    fn add_key(&self) -> String {
        format!("{}-add", self.key())
    }
}

/// "All agents" on the default browser, with what turning it on means.
fn all_agents_line(browser: &Browser, host: &str, switch: Stateful<Div>) -> Div {
    let (t, c) = (tokens(), colors());
    let machine = model::machine_label(
        Some(browser.machine.as_str()),
        browser.machine_name.as_deref(),
        None,
    )
    .unwrap_or_else(|| "this machine".into());
    item()
        .min_h(px(t.size.browser_band))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s2 + 1.0))
                .child(div().text_color(c.text).child("All agents"))
                .child(
                    meta(format!(
                        "Every agent on {machine}, also ones added later, may act as you on {host}."
                    ))
                    .whitespace_normal(),
                ),
        )
        .child(switch)
}

/// When the holder lets it go if idle, or how long an idle holder keeps it.
fn idle_note(detail: &Detail, now: &DateTime<FixedOffset>) -> Option<String> {
    let at = detail
        .holder
        .as_ref()
        .and_then(|holder| holder.idle_release_at.as_deref())
        .and_then(|at| model::time(at, now));
    match (at, detail.idle_timeout_seconds) {
        (Some(at), _) => Some(format!(
            "If its holder stays idle, the next agent gets it at {}.",
            at.format("%H:%M")
        )),
        (None, Some(seconds)) => Some(format!(
            "An agent idle for {} min lets it go to the next.",
            seconds.div_ceil(60)
        )),
        (None, None) => None,
    }
}
