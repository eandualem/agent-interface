//! What Add agent's page says of this computer after Core refused a start here:
//! it asks again what the computer lacks for the sandbox, and shows that under
//! Core's reason. Core has no answer of its own for a missing sandbox, so the
//! page never says that this was the reason.

use super::{Answer, Pane};
use crate::desktop::sandbox_help::SandboxHelp;
use gpui::{Context, Entity};

impl Pane {
    /// Ask `sandbox`, which the form had, again should Core refuse this start.
    /// It knows of this computer alone, so a start elsewhere has no use for it.
    pub fn keep_sandbox(&mut self, sandbox: Option<Entity<SandboxHelp>>, cx: &mut Context<Self>) {
        let served = self.served.as_mut();
        if let Some(served) = served.filter(|served| served.request.elsewhere.is_none()) {
            served.sandbox = sandbox.map(|sandbox| {
                let changed = cx.observe(&sandbox, |_, _, cx| cx.notify());
                (sandbox, changed)
            });
        }
    }

    /// The help, once Core refused the start: not where nothing was sent, where
    /// the CLI ended by itself, or where no answer came.
    fn refused_here(&self) -> Option<&Entity<SandboxHelp>> {
        let served = self.served.as_ref()?;
        let refused = matches!(served.answer, Some(Answer::Refused(_)));
        let (sandbox, _) = served.sandbox.as_ref().filter(|_| refused)?;
        Some(sandbox)
    }

    /// The start was answered: where Core refused it, ask what is missing now.
    pub(super) fn ask_sandbox(&self, cx: &mut Context<Self>) {
        if let Some(sandbox) = self.refused_here() {
            sandbox.update(cx, |sandbox, cx| {
                sandbox.forget_help();
                sandbox.check(cx);
            });
        }
    }

    /// Whether the service restarts now, by the button here: another start
    /// waits for that alone.
    pub(super) fn restarting(&self, cx: &gpui::App) -> bool {
        let sandbox = self.refused_here();
        sandbox.is_some_and(|sandbox| sandbox.read(cx).restarting())
    }

    /// What this computer lacks and how to add it, under the way on.
    pub(super) fn sandbox_place(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let sandbox = self.refused_here()?;
        sandbox.update(cx, |sandbox, cx| sandbox.help_and_button(cx))
    }
}
