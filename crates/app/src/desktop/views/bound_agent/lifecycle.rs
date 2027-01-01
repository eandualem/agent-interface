//! The card's lifecycle actions share one line with the result of stopping a run.

use super::{Card, Removal};
use crate::desktop::views::{TeamAgentAction, slow_start};
use gpui::Context;

impl Card {
    pub(super) fn dismiss_notice(&mut self) {
        self.action_notice = None;
        self.notices.dismiss(&self.registration);
    }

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
        self.dismiss_notice();
        if matches!(action, TeamAgentAction::Stop) {
            self.action_notice = Some(action.pending(&name));
        } else {
            self.notices.ask(&name, Some(registration.clone()), action);
        }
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
                let start = matches!(action, TeamAgentAction::Start { .. });
                if start || outcome.restart.is_some() {
                    card.notices.answer(&card.name, action, outcome, at);
                    if start {
                        card.agents.read_now();
                    }
                } else if card.action_notice.is_some() || !card.notices.is_empty() {
                    // A line that the person closed meanwhile stays closed.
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
