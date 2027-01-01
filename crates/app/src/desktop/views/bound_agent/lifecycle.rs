//! The card's start, stop and restart. They share one line, and what came of a
//! background run's stop has its own, so that neither answer takes the other's place.

use super::{Card, Removal};
use crate::desktop::views::{TeamAgentAction, slow_start};
use gpui::Context;

impl Card {
    pub(super) fn restarting(&self) -> bool {
        self.notices
            .restarting(&self.name, Some(&self.registration))
    }

    pub(super) fn run_lifecycle(&mut self, action: TeamAgentAction, cx: &mut Context<Self>) {
        let restart = matches!(action, TeamAgentAction::Restart { .. });
        let runs = self.agents.runs(&self.name);
        if self.removal == Removal::Done
            || (restart && self.restarting())
            || !self.in_flight.begin(action.asked(), runs)
        {
            return;
        }
        self.confirming_stop = false;
        let connection = self.connection.clone();
        let name = self.name.clone();
        let registration = self.registration.clone();
        self.run_notice = None;
        self.notices.ask(&name, Some(registration.clone()), action);
        let slow = action.resumes().map(|resume| {
            slow_start::when_slow(cx, move |card: &mut Self, cx| {
                card.notices.slow(&card.name, resume);
                if card.visible.get() {
                    cx.notify();
                }
            })
        });
        let work = action.dispatch(
            "card",
            cx.background_executor(),
            connection,
            name,
            Some(registration),
        );
        cx.spawn(async move |this, cx| {
            let (outcome, at) = work.await;
            drop(slow);
            let _ = this.update(cx, |card, cx| {
                card.in_flight.end(action.asked());
                card.notices.answer(&card.name, action, outcome, at);
                if matches!(action, TeamAgentAction::Start { .. }) {
                    card.agents.read_now();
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
