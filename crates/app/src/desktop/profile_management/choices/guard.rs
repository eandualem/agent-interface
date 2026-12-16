//! Form edit gates shared by choice listeners and fallback starts.

use super::*;

/// A choice toggled by a switch in the guide options.
#[derive(Clone, Copy)]
pub(super) enum Toggle {
    Greeting,
    Orchestrator,
}

impl Form {
    /// Whether a click may change the machine choice.
    pub(super) fn choose_machine_allowed(
        &mut self,
        again: bool,
        clicked: Option<&str>,
        cx: &gpui::App,
    ) -> bool {
        if self.locked(cx) {
            return false;
        }
        if again {
            return true;
        }
        switch_machine(&mut self.machine, &self.machines, clicked)
    }

    pub(super) fn toggle_more(&mut self, cx: &mut Context<Self>) {
        if !self.locked(cx) {
            self.more = !self.more;
            cx.notify();
        }
    }

    pub(super) fn set_custom_brief(&mut self, own: bool, cx: &mut Context<Self>) {
        if !self.locked(cx) {
            self.custom_brief = own;
            self.changed_choices();
            cx.notify();
        }
    }

    pub(super) fn toggle(
        &mut self,
        option: Toggle,
        expected: &Arc<AtomicBool>,
        cx: &mut Context<Self>,
    ) {
        if !self.ticket_live(expected, cx) {
            return;
        }
        match option {
            Toggle::Greeting => self.greeting = !self.greeting,
            Toggle::Orchestrator => self.orchestrator = !self.orchestrator,
        }
        self.changed_choices();
        cx.notify();
    }

    /// Whether the form is finished or busy with a start.
    pub(super) fn locked(&self, cx: &gpui::App) -> bool {
        if self.finished {
            return true;
        }
        self.busy(cx)
    }

    /// Whether the form may still edit choices for `ticket`.
    pub(super) fn ticket_live(&self, ticket: &Arc<AtomicBool>, cx: &gpui::App) -> bool {
        if self.locked(cx) {
            return false;
        }
        self.ticket.accepts(ticket)
    }
}
