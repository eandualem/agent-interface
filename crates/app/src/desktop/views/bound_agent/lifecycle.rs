//! The card's lifecycle actions share one line with the result of stopping a run.

use super::{Card, Removal};
use crate::desktop::views::TeamAgentAction;
use gpui::Context;

impl Card {
    pub(super) fn dismiss_notice(&mut self) {
        self.action_notice = None;
        self.restart.dismiss(&self.registration);
    }

    pub(super) fn restarting(&self) -> bool {
        self.restart
            .restarting(&self.name, Some(&self.registration))
    }

    pub(super) fn run_lifecycle(&mut self, action: TeamAgentAction, cx: &mut Context<Self>) {
        let restart = matches!(action, TeamAgentAction::Restart { .. });
        if self.action_in_flight || self.removal == Removal::Done || (restart && self.restarting())
        {
            return;
        }
        self.action_in_flight = true;
        self.confirming_stop = false;
        let connection = self.connection.clone();
        let name = self.name.clone();
        let registration = self.registration.clone();
        self.dismiss_notice();
        if restart {
            self.restart.ask(&name, Some(registration.clone()), action);
        } else {
            self.action_notice = Some(action.pending(&name));
        }
        let work = cx.background_executor().spawn(async move {
            let outcome = action.run(&connection, &name, Some(&registration));
            (outcome, std::time::Instant::now())
        });
        cx.spawn(async move |this, cx| {
            let (outcome, at) = work.await;
            let _ = this.update(cx, |card, cx| {
                card.action_in_flight = false;
                if outcome.restart.is_some() {
                    card.restart.answer(&card.name, action, outcome, at);
                } else if !restart || !card.restart.is_empty() {
                    // A restart closed or replaced during the POST stays closed.
                    card.dismiss_notice();
                    card.action_notice = Some(outcome.text);
                }
                card.refresh(cx);
                if card.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
}
