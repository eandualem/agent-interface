//! The question which of the account's plans to sign in with, which Core can
//! ask after the code: what it shows, its keys, and sending the one chosen.
use super::*;

/// The owner's choice, and how far the plans are scrolled.
#[derive(Default)]
pub(super) struct Choosing {
    /// The number of the plan chosen: kept until Core has answered it.
    chosen: Option<u32>,
    scroll: gpui::ScrollHandle,
}

/// Whether Core waits for a plan to be chosen.
pub(super) fn asks(action: &SignIn) -> bool {
    action.state == SignInState::Waiting && action.next_action == NextAction::ChoosePlan
}

impl Dialog {
    /// The plans to choose from, while the question stands and Core can be
    /// answered. They stay while the choice is on its way.
    pub(super) fn plans(&self) -> Option<&[Plan]> {
        let held = self.unanswered
            || self.unsure
            || self.nonterminal_outcome_unknown()
            || self.cancelling
            || self.unconfirmed
            || (!self.here() && (self.unreachable || !self.runtime_supported()));
        self.under_way()
            .filter(|action| !held && asks(action))
            .map(|action| action.plans.as_slice())
    }

    fn choose_plan(&mut self, number: u32, cx: &mut Context<Self>) {
        if self.busy || self.plans().is_none() {
            return;
        }
        self.plan.chosen = Some(number);
        self.note = None;
        cx.notify();
    }

    /// Send the plan chosen. Never sent again: after a lost answer, or one
    /// that Core asks for no plan any more, the next beat reads what holds.
    fn send_plan(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.plans().is_none() {
            return;
        }
        let (Some(number), Some(action)) = (self.plan.chosen, self.action().cloned()) else {
            return;
        };
        self.busy = true;
        self.generation += 1;
        self.note = None;
        let generation = self.generation;
        let (connection, machine) = (self.connection.clone(), self.place.machine.clone());
        let id = action.id.clone();
        let sent = cx
            .background_executor()
            .spawn(async move { connection.choose_sign_in_plan(&machine, &id, number) });
        cx.spawn(async move |this, cx| {
            let sent = sent.await;
            let _ = this.update(cx, |dialog, cx| {
                // Cancelled meanwhile: the cancel's answer decides.
                if dialog.generation != generation {
                    return;
                }
                dialog.busy = false;
                dialog.plan.chosen = None;
                match sent {
                    Ok(action) => dialog.take(action, cx),
                    Err(failure) => {
                        if !dialog.ended_by(&failure, &action, cx) {
                            dialog.plan_refused(failure, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn plan_refused(&mut self, failure: Failure, cx: &mut Context<Self>) {
        let status = match &failure {
            Failure::Refused(refusal) => Some(refusal.status),
            Failure::Connection(Error::Refused(status)) => Some(*status),
            Failure::Connection(_) => None,
        };
        self.unanswered = lost(&failure) || status == Some(409);
        if self.lapsed() {
            self.clear_challenge(cx, true);
        } else if !self.unanswered {
            self.note = Some(match status {
                Some(422) => words::PLAN_REFUSED.into(),
                _ => self.refusal(failure),
            });
        }
    }

    /// A key pressed while no field has the keyboard. Returns whether it is
    /// the dialog's: the question's keys are, also where they do nothing.
    pub(in crate::desktop::views::accounts) fn key(
        &mut self,
        key: &gpui::Keystroke,
        cx: &mut Context<Self>,
    ) -> bool {
        self.plan_key(key, cx) || self.selection.borrow_mut().key(key, cx)
    }

    fn plan_key(&mut self, key: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(plans) = self.plans().filter(|_| !key.modifiers.modified()) else {
            return false;
        };
        let last = plans.len().saturating_sub(1);
        let at = plans
            .iter()
            .position(|plan| Some(plan.number) == self.plan.chosen);
        let to = match key.key.as_str() {
            "up" => at.map_or(last, |at| at.saturating_sub(1)),
            "down" => at.map_or(0, |at| (at + 1).min(last)),
            "enter" => {
                self.send_plan(cx);
                return true;
            }
            _ => return false,
        };
        if let Some(number) = plans.get(to).map(|plan| plan.number) {
            self.choose_plan(number, cx);
            self.plan.scroll.scroll_to_item(to);
        }
        true
    }

    /// The plans, one below the other, and Continue. Core gives the CLI's own
    /// text for each: it is shown whole, and only ever as plain text.
    pub(super) fn plan_question(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let plans = self.plans()?;
        let (t, c) = (tokens(), colors());
        let mut list = div()
            .id("sign-in-plans")
            .debug_selector(|| "sign-in-plans".into())
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .max_h(px(t.size.sign_in_plans))
            .scrolls_y()
            .track_scroll(&self.plan.scroll);
        for plan in plans {
            let number = plan.number;
            let chosen = self.plan.chosen == Some(number);
            let row = div()
                .id(SharedString::from(format!("sign-in-plan-{number}")))
                .debug_selector(move || format!("sign-in-plan-{number}"))
                // Rows keep their height and the list scrolls.
                .flex_shrink_0()
                .flex()
                .items_start()
                .gap(px(t.space.s8))
                .px(px(t.space.s10))
                .py(px(t.space.s6))
                .rounded(px(t.radius.row))
                .border(px(t.size.hairline))
                .border_color(if chosen { c.focus } else { c.line_strong })
                .child(ui::icon(
                    if chosen { "circle-check" } else { "circle" },
                    t.size.icon,
                    if chosen { c.accent_text } else { c.muted },
                ))
                .child(
                    ui::text(div().flex_1().min_w_0().text_color(c.text), &t.text.row)
                        .child(selection::row_text(self, &plan.label, cx)),
                );
            list = list.child(row.when(!self.busy, |row| {
                row.cursor_pointer()
                    .hover(|row| row.bg(colors().hover))
                    .on_click(cx.listener(move |dialog, event, _, cx| {
                        if !dialog.selection.borrow().dragged(event) {
                            dialog.choose_plan(number, cx);
                        }
                    }))
            }));
        }
        let can = !self.busy && self.plan.chosen.is_some();
        let go_on = ui::button_if(can, "sign-in-plan-continue", "Continue", Button::Primary)
            .debug_selector(|| "sign-in-plan-continue".into())
            .when(!can, |el| el.opacity(c.pane_dim))
            .when(can, |el| {
                el.on_click(cx.listener(|dialog, _, _, cx| dialog.send_plan(cx)))
            });
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.s10))
                .child(list)
                .child(buttons().child(go_on)),
        )
    }
}
