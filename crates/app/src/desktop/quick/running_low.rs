//! The running-low card over an agent's pane and the notice once agents
//! moved to another account, both from the accounts the status row reads.
use super::{Answer, Browser, Quick};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    views::{
        self,
        running_low::{LowCard, Moved},
    },
};
use agent_interface_roster::profiles::runtime_accounts::{Failure, Snapshot};
use gpui::{
    AnyElement, AppContext as _, Bounds, Context, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, prelude::FluentBuilder as _, px,
};
use std::collections::HashMap;

impl Browser {
    /// The running-low card over the pane of the agent registered as
    /// `registration_id`, running `runtime`, with where the owner's answer
    /// stands.
    pub(in crate::desktop) fn low_card(
        &self,
        registration_id: &str,
        runtime: &str,
    ) -> Option<LowCard> {
        let snapshot = self.accounts_read()?;
        let mut card = views::running_low::low_card(&snapshot, registration_id, runtime)?;
        let key = (card.transition.clone(), card.registration_id.clone());
        let answer = self.answers().and_then(|answers| answers.get(&key));
        card.busy = busy(answer, snapshot.revision) || self.behind(&snapshot);
        if let Some(Answer::Failed(why)) = answer {
            card.error = Some(why.clone());
        }
        Some(card)
    }

    /// The answers to running-low cards given through the shown profile's
    /// connection.
    fn answers(&self) -> Option<&HashMap<(String, String), Answer>> {
        self.quick.answers.get(&self.quick.counts.as_ref()?.owner)
    }

    /// Restart the card's agent on the target now, or keep it where it is,
    /// against the owner's choices the card was drawn from; nothing is sent
    /// unless the latest read still draws that card with its buttons ready.
    /// Core's refusal is said on the card and never sent again; the
    /// accounts are read again either way, until they reach a revision Core
    /// took the answer at.
    pub(in crate::desktop) fn answer_low(
        &mut self,
        card: &LowCard,
        restart_now: bool,
        cx: &mut Context<Self>,
    ) {
        let (Some(snapshot), Some(counts)) = (self.accounts_read(), &self.quick.counts) else {
            return;
        };
        let behind = self.behind(&snapshot);
        let key = (card.transition.clone(), card.registration_id.clone());
        let answers = self.quick.answers.entry(counts.owner.clone()).or_default();
        let current = snapshot.machine == card.machine
            && snapshot.config_revision == card.expected
            && snapshot.transitions.iter().any(|transition| {
                transition.id == card.transition
                    && views::running_low::answerable(transition, &card.registration_id)
            });
        if !current || behind || busy(answers.get(&key), snapshot.revision) {
            return;
        }
        answers.insert(key.clone(), Answer::Sending);
        let (connection, owner) = (counts.connection.clone(), counts.owner.clone());
        let (machine, expected) = (card.machine.clone(), card.expected);
        let request = uuid::Uuid::now_v7().simple().to_string();
        cx.notify();
        cx.spawn(async move |browser, cx| {
            let (id, registration_id) = key.clone();
            let answered = cx
                .background_executor()
                .spawn(async move {
                    connection.answer_transition(
                        &machine,
                        &id,
                        &registration_id,
                        restart_now,
                        expected,
                        &request,
                    )
                })
                .await;
            let _ = browser.update(cx, |browser, cx| {
                // The owner's choices' revision Core has now: every card
                // waits for a read that reaches it.
                let choices = match &answered {
                    Ok(written) => Some(written.config_revision),
                    Err(Failure::Refused(refusal)) => refusal.current_revision,
                    Err(_) => None,
                };
                let answer = match answered {
                    Ok(written) => Answer::Taken(written.revision),
                    Err(failure) => Answer::Failed(views::running_low::answer_failed(failure)),
                };
                // Kept for that profile, and read for at once and soon
                // after while it shows.
                let revisions = browser.quick.revisions.entry(owner.clone()).or_default();
                if let Answer::Taken(revision) = answer {
                    revisions.wanted.set(revisions.wanted.get().max(revision));
                }
                let floor = &revisions.floor;
                floor.set(floor.get().max(choices.unwrap_or(0)));
                if let Some(counts) = &browser.quick.counts
                    && counts.owner == owner
                {
                    let _ = counts.accounts_wake.unbounded_send(());
                }
                browser
                    .quick
                    .answers
                    .entry(owner)
                    .or_default()
                    .insert(key, answer);
                cx.notify();
            });
        })
        .detach();
    }

    /// Forget the shown profile's answers to cards the latest read no
    /// longer shows, keeping those on their way or taken at a revision no
    /// read has reached.
    pub(super) fn forget_answers(&mut self) {
        let (Some(snapshot), Some(counts)) = (self.accounts_read(), &self.quick.counts) else {
            return;
        };
        let owner = counts.owner.clone();
        let Some(answers) = self.quick.answers.get_mut(&owner) else {
            return;
        };
        answers.retain(|(id, registration_id), answer| {
            busy(Some(answer), snapshot.revision)
                || snapshot.transitions.iter().any(|transition| {
                    transition.id == *id
                        && views::running_low::answerable(transition, registration_id)
                })
        });
        if answers.is_empty() {
            self.quick.answers.remove(&owner);
        }
    }

    /// The notice that agents restarted on another account, until
    /// dismissed.
    pub(in crate::desktop) fn moved(&self) -> Option<Moved> {
        self.quick.counts.as_ref()?.moved.borrow().clone()
    }

    /// Where the running-low cards were drawn in the last frame, which each
    /// card drawn notes.
    pub(in crate::desktop) fn low_drawn(&self) -> LowDrawn {
        self.quick.low_drawn.clone()
    }

    /// Forget where the cards were, before a frame lays them out again: a
    /// card not drawn, in a pane hidden or closed, lies over nothing.
    pub(in crate::desktop) fn forget_low_drawn(&self) {
        self.quick.low_drawn.borrow_mut().clear();
    }

    /// What lies over part of the panes: the quick view shown and the
    /// notice, as last drawn, for marking what is read under them.
    pub(in crate::desktop) fn panels_lie(&self) -> Option<views::Lies> {
        let quick = self.quick_panel_lies();
        let moved = self
            .quick
            .counts
            .as_ref()
            .filter(|counts| counts.moved.borrow().is_some())
            .map(|counts| counts.moved_drawn.clone());
        if quick.is_none() && moved.is_none() {
            return None;
        }
        Some(std::rc::Rc::new(move || {
            let mut lies = quick.as_ref().map(|lies| lies()).unwrap_or_default();
            lies.extend(moved.as_ref().and_then(|drawn| drawn.get()));
            lies
        }))
    }

    /// Where the notice was last drawn, while it shows.
    pub(in crate::desktop) fn moved_bounds(&self) -> Option<Bounds<Pixels>> {
        let counts = self.quick.counts.as_ref()?;
        counts.moved.borrow().as_ref()?;
        counts.moved_drawn.get()
    }

    /// Whether the latest read is behind a revision Core announced, or the
    /// owner's choices' revision Core said it has reached.
    fn behind(&self, snapshot: &Snapshot) -> bool {
        self.quick.counts.as_ref().is_some_and(|counts| {
            snapshot.revision < counts.revisions.wanted.get()
                || snapshot.config_revision < counts.revisions.floor.get()
        })
    }

    /// Dismiss the notice of the move `transition`, unless another has
    /// taken its place; whether it was dismissed.
    fn dismiss_moved(&mut self, transition: &str, cx: &mut Context<Self>) -> bool {
        let Some(counts) = &self.quick.counts else {
            return false;
        };
        let mut moved = counts.moved.borrow_mut();
        if moved
            .take_if(|moved| moved.transition == transition)
            .is_none()
        {
            return false;
        }
        // The next notice is cut out where it is drawn, not where this was.
        counts.moved_drawn.set(None);
        cx.notify();
        true
    }

    /// Open Usage on its Accounts tab with the account agents moved to by
    /// `transition`, while its notice shows.
    fn see_usage(
        &mut self,
        transition: &str,
        account: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dismiss_moved(transition, cx) {
            return;
        }
        // A page pressed before holds the native keyboard: Usage takes it.
        for (view, _) in self.views.values() {
            view.read(cx).release_native();
        }
        self.open_quick(Quick::Usage, window, cx);
        if self.quick.open == Some(Quick::Usage)
            && let Some(pane) = self.quick.shown()
        {
            pane.update(cx, |pane, cx| pane.show_account(account, cx));
        }
    }

    /// The card drawn over the agent's pane, `top` below the pane's edge,
    /// scrolling inside the pane when the pane is too short for it.
    pub(in crate::desktop) fn low_card_element(
        leaf: &str,
        card: LowCard,
        top: f32,
        drawn: LowDrawn,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let identity = format!(
            "{}-{}-{}-{}",
            card.transition, card.registration_id, card.machine, card.expected
        );
        let button = |name: &str, label: &'static str, kind, restart_now: bool| {
            let card = card.clone();
            // Named by the move and choices it answers, and whether it waits,
            // so a press begun on one card, or before it waited, never lands
            // on another drawn in its place.
            let busy = if card.busy { "-busy" } else { "" };
            ui::button(format!("low-{name}-{leaf}-{identity}{busy}"), label, kind)
                .debug_selector(move || format!("low-{name}"))
                .when(card.busy, |el| el.opacity(0.5).cursor_default())
                .when(!card.busy, |el| {
                    el.on_click(cx.listener(move |browser, _, _, cx| {
                        browser.answer_low(&card, restart_now, cx)
                    }))
                })
        };
        let restart = button("restart", "Restart now", ui::Button::Primary, true);
        let keep = button("keep", "Keep it here", ui::Button::Secondary, false);
        // Its words scroll inside the card's frame, which stays put.
        let words = div()
            .id(SharedString::from(format!("low-words-{leaf}-{identity}")))
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(t.space.s6))
            .px(px(t.space.s12))
            .py(px(t.space.s10));
        let panel = div()
            .id(SharedString::from(format!("low-card-{leaf}-{identity}")))
            .debug_selector(|| "low-card".into())
            .relative()
            .min_h_0()
            .flex()
            .flex_col()
            .rounded(px(t.radius.card))
            .bg(c.panel)
            .border(px(t.size.hairline))
            .border_color(c.line_strong)
            .shadow(ui::popover_shadow())
            // The terminal under it takes none of its presses, nor a note
            // held over it.
            .occlude()
            // A press on it chooses the pane, and the pane's terminal takes
            // the keys, from a page too.
            .on_mouse_down(gpui::MouseButton::Left, {
                let leaf = leaf.to_owned();
                cx.listener(move |browser, _, window, cx| {
                    for (view, _) in browser.views.values() {
                        view.read(cx).release_native();
                    }
                    if let Some(terminal) = browser.terminals.get(&leaf) {
                        terminal.update(cx, |terminal, cx| terminal.focus_terminal(window, cx));
                    }
                })
            })
            .child({
                let leaf = leaf.to_owned();
                gpui::canvas(
                    move |area, _, _| {
                        drawn.borrow_mut().insert(leaf, area);
                    },
                    |_, (), _, _| {},
                )
                // Over the border too, not from inside the padding.
                .absolute()
                .top(px(-t.size.hairline))
                .left(px(-t.size.hairline))
                .right(px(-t.size.hairline))
                .bottom(px(-t.size.hairline))
            })
            .child(
                words
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(t.space.s12))
                            .child(ui::icon("triangle-alert", t.size.icon, c.attention))
                            .child(ui::text(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(c.text)
                                    .child(card.title.clone()),
                                &t.text.row_selected,
                            )),
                    )
                    // Under the title, wrapping in a narrow pane, so a short pane
                    // shows them before it scrolls to the explanation.
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(t.space.s8))
                            .child(restart)
                            .child(keep),
                    )
                    .child(ui::text(
                        div().text_color(c.text_2).child(card.body.clone()),
                        &t.text.body,
                    ))
                    .children(card.error.clone().map(|error| {
                        ui::text(
                            div()
                                .debug_selector(|| "low-error".into())
                                .text_color(c.attention_text)
                                .child(error),
                            &t.text.meta,
                        )
                    })),
            );
        // The pane below the header, which takes no presses itself: the
        // card keeps to it, at its top.
        div()
            .absolute()
            .top(px(top))
            .left(px(t.space.s8))
            .right(px(t.space.s8))
            .bottom(px(t.space.s8))
            .flex()
            .flex_col()
            .child(panel)
            .into_any_element()
    }

    /// The notice that agents restarted on another account, at the top
    /// right of the panes.
    pub(in crate::desktop) fn moved_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let moved = self.moved()?;
        let drawn = self.quick.counts.as_ref()?.moved_drawn.clone();
        let (t, c) = (tokens(), colors());
        let (account, transition) = (moved.to_account_id.clone(), moved.transition.clone());
        let dismissed = transition.clone();
        // Named by the move, so a press begun on one notice never lands on
        // another drawn in its place.
        let named = |name: &str| SharedString::from(format!("{name}-{}", moved.transition));
        Some(
            div()
                .id(named("moved-notice"))
                .debug_selector(|| "moved-notice".into())
                .absolute()
                .top(px(t.space.s12))
                .right(px(t.space.s12))
                .w(px(t.size.moved_notice))
                .flex()
                .items_start()
                .gap(px(t.space.s12))
                .pl(px(t.space.s14))
                .pr(px(t.space.s10))
                .py(px(t.space.s12))
                .rounded(px(t.radius.card))
                .bg(c.panel)
                .border(px(t.size.hairline))
                .border_color(c.line_strong)
                .shadow(ui::popover_shadow())
                .occlude()
                .child(
                    gpui::canvas(
                        // Drawn again once moved, so the cut follows.
                        move |area, window, _| {
                            if drawn.replace(Some(area)) != Some(area) {
                                // Prepaint ignores a refresh: ask for the
                                // next frame, which cuts it out.
                                window.on_next_frame(|window, _| window.refresh());
                            }
                        },
                        |_, (), _, _| {},
                    )
                    // Over the border too, not from inside the padding.
                    .absolute()
                    .top(px(-t.size.hairline))
                    .left(px(-t.size.hairline))
                    .right(px(-t.size.hairline))
                    .bottom(px(-t.size.hairline)),
                )
                .child(ui::icon("refresh-cw", t.size.icon, c.info))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s4))
                        .child(ui::text(
                            div().text_color(c.text).child(moved.title),
                            &t.text.row_selected,
                        ))
                        .child(ui::text(
                            div().text_color(c.text_2).child(moved.body),
                            &t.text.body,
                        ))
                        .child(ui::link(
                            div()
                                .id(named("moved-see-usage"))
                                .debug_selector(|| "moved-see-usage".into())
                                .child("See usage")
                                .on_click(cx.listener(move |browser, _, window, cx| {
                                    browser.see_usage(&transition, account.clone(), window, cx)
                                })),
                        )),
                )
                .child(
                    ui::icon_button(named("moved-dismiss"), "x")
                        .tooltip(|_, cx| cx.new(|_| ui::Tip::new("Dismiss")).into())
                        .debug_selector(|| "moved-dismiss".into())
                        .on_click(cx.listener(move |browser, _, _, cx| {
                            browser.dismiss_moved(&dismissed, cx);
                        })),
                )
                .into_any_element(),
        )
    }
}

/// Where each running-low card was last drawn, by leaf.
pub(in crate::desktop) type LowDrawn =
    std::rc::Rc<std::cell::RefCell<HashMap<String, Bounds<Pixels>>>>;

/// Whether the card's buttons wait on `answer`: on its way to Core, or
/// taken at a revision the read at `revision` has yet to reach.
fn busy(answer: Option<&Answer>, revision: u64) -> bool {
    match answer {
        Some(Answer::Sending) => true,
        Some(Answer::Taken(taken)) => revision < *taken,
        _ => false,
    }
}
