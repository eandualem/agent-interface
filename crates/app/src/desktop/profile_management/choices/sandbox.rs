//! What the choices do where this computer can't sandbox an agent. A guide's
//! main button sees to what [`SandboxHelp`] says is lacking before it starts
//! anything, and the person may choose to go without a sandbox. Add agent says
//! it under Start, which waits for nothing but a restart of the service.

use super::*;
use crate::desktop::sandbox_help::{self, SandboxHelp, Step};

impl Form {
    /// Ask what this computer lacks: for the choices just made this profile's
    /// guide, or for Add agent, whose form stands left.
    pub(in super::super) fn begin_sandbox(&mut self, cx: &mut Context<Self>) {
        let (client, connection) = (self.client.clone(), self.connection.clone());
        let profile = self.profile_id().to_owned();
        let left = !self.guide;
        let sandbox = cx.new(|_| {
            let mut sandbox = SandboxHelp::new(client, Some(profile), connection);
            sandbox.left = left;
            sandbox
        });
        let told = [
            cx.observe(&sandbox, |_, _, cx| cx.notify()),
            cx.subscribe(
                &sandbox,
                |form: &mut Self, _, event: &sandbox_help::Event, cx| match event {
                    // The last refusal says nothing any more.
                    sandbox_help::Event::Restarted => {
                        form.start = None;
                        form.refreshed = None;
                    }
                    // Nothing could tell of them until now.
                    sandbox_help::Event::Served if !form.finished => form.read_accounts(cx),
                    sandbox_help::Event::Served => {}
                },
            ),
        ];
        self.sandbox = Some((sandbox, told));
        self.check_sandbox(cx);
    }

    /// What was asked, for the page that takes over once Add agent started.
    pub(in super::super) fn sandbox(&self) -> Option<Entity<SandboxHelp>> {
        self.sandbox.as_ref().map(|(sandbox, _)| sandbox.clone())
    }

    /// Ask again what it lacks.
    pub(super) fn check_sandbox(&mut self, cx: &mut Context<Self>) {
        if let Some((sandbox, _)) = &self.sandbox {
            sandbox.update(cx, |sandbox, cx| sandbox.check(cx));
        }
    }

    /// The start was refused for want of a sandbox: ask again, and for what may
    /// be why.
    pub(super) fn start_refused(&mut self, cx: &mut Context<Self>) {
        let start = self.start.as_ref();
        let unusable = start.is_some_and(|(pane, _)| pane.read(cx).tool_unusable());
        if let Some((sandbox, _)) = &self.sandbox {
            sandbox.update(cx, |sandbox, cx| sandbox.start_refused(unusable, cx));
        }
    }

    /// Whether the service restarts now, by the button here. A start on another
    /// machine goes through it too.
    pub(super) fn restarting(&self, cx: &gpui::App) -> bool {
        let sandbox = self.sandbox.as_ref();
        sandbox.is_some_and(|(sandbox, _)| sandbox.read(cx).restarting())
    }

    /// Under Add agent's Start: what this computer lacks, which holds nothing.
    /// It says nothing of another machine, but while the service restarts it
    /// stays, as Start waits for that whichever is chosen.
    pub(super) fn sandbox_place(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let here = matches!(self.state, State::Ready { .. }) && self.machine.is_none();
        if !here && !self.restarting(cx) {
            return None;
        }
        let (sandbox, _) = self.sandbox.as_ref()?;
        sandbox.update(cx, |sandbox, cx| sandbox.help_and_button(cx))
    }

    /// Setup's reason the last start was refused, when this computer can't
    /// sandbox the agent.
    pub(super) fn sandbox_refused(&self, cx: &gpui::App) -> Option<String> {
        self.start.as_ref()?.0.read(cx).sandbox_refused()
    }

    /// [`Self::sandbox_refused`] while it speaks for what the screen shows.
    /// Its request is closed, so once a choice changed, Start is an ordinary
    /// new start again.
    pub(super) fn shown_refusal(&self, cx: &gpui::App) -> Option<String> {
        self.sandbox_refused(cx).filter(|_| !self.changed)
    }

    /// What has to happen before a sandboxed start, while no start is under
    /// way or open. What a refusal brought up goes with it once a choice
    /// changed.
    fn sandbox_step(&self, cx: &gpui::App) -> Option<Step> {
        let open = self.start.as_ref().is_some_and(|(pane, _)| {
            let pane = pane.read(cx);
            pane.starting() || pane.saved_open().is_some()
        });
        let (sandbox, _) = self.sandbox.as_ref()?;
        let step = sandbox.read(cx).step()?;
        (!open && (step != Step::Tools || !self.changed)).then_some(step)
    }

    /// Whether the person may choose a start without a sandbox, where one is
    /// missing: only where Core takes that choice, and where it would help. It
    /// is no way round a tool in the sandbox's way, until a choice changed, nor
    /// round a missing Git, which every agent needs.
    pub(super) fn offers_unsandboxed(&self, cx: &gpui::App) -> bool {
        let sandbox = self.sandbox.as_ref();
        let unusable = sandbox.is_some_and(|(sandbox, _)| sandbox.read(cx).tool_unusable());
        let git = sandbox.is_some_and(|(sandbox, _)| sandbox.read(cx).git_missing());
        if git || (unusable && !self.changed) {
            return false;
        }
        let missing = match self.sandbox_step(cx) {
            Some(step) => step != Step::Unserved,
            None => self.shown_refusal(cx).is_some(),
        };
        missing
            && self
                .connection
                .as_ref()
                .is_some_and(Connection::setup_agent_mode_listed)
    }

    /// Turn Run without a sandbox on or off. A click that lands once what it
    /// was shown under is gone says nothing about the next one.
    pub(super) fn switch_sandbox(&mut self, cx: &mut Context<Self>) {
        if self.offers_unsandboxed(cx) {
            self.without_sandbox = !self.without_sandbox;
            cx.notify();
        }
    }

    /// How the next start asks for the agent: in a sandbox, unless the person
    /// chose otherwise where the screen still offers it.
    pub(super) fn mode(&self, cx: &gpui::App) -> Mode {
        if self.without_sandbox && self.offers_unsandboxed(cx) {
            Mode::Unsandboxed
        } else {
            Mode::Sandboxed
        }
    }

    /// What the main button says while it sees to the sandbox instead of
    /// starting, and whether it is at work. It copies the command first.
    pub(super) fn sandbox_button(&self, cx: &gpui::App) -> Option<(&'static str, bool)> {
        if self.busy(cx) {
            return None;
        }
        let sandbox = self.sandbox.as_ref()?.0.read(cx);
        let button = sandbox.button();
        if button.is_some_and(|(_, working)| working) {
            return button;
        }
        // A start without a sandbox needs none of it.
        if self.mode(cx) == Mode::Unsandboxed {
            return None;
        }
        self.sandbox_step(cx)?;
        match sandbox.to_copy() {
            Some(_) => Some(("Copy the command", false)),
            None => button,
        }
    }

    /// Do what [`Self::sandbox_button`] says.
    pub(super) fn mend_sandbox(&mut self, cx: &mut Context<Self>) {
        if self.finished || self.sandbox_step(cx).is_none() {
            return;
        }
        let Some((sandbox, _)) = &self.sandbox else {
            return;
        };
        sandbox.update(cx, |sandbox, cx| {
            match sandbox.to_copy().map(str::to_owned) {
                Some(command) => sandbox.copy(command.into(), cx),
                None => sandbox.mend(cx),
            }
        });
    }

    /// Under the main button: what this computer lacks, or else what a start was
    /// `refused` with. Where Core takes it, the switch to go without a sandbox
    /// comes last.
    pub(super) fn sandbox_help(
        &self,
        name: &str,
        refused: Option<String>,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let t = tokens();
        let step = self.sandbox_step(cx);
        let without = self.mode(cx) == Mode::Unsandboxed;
        let help = self
            .sandbox
            .as_ref()?
            .0
            .update(cx, |sandbox, cx| match (step, refused) {
                (Some(Step::Tools) | None, Some(reason)) => {
                    let said = if sandbox.tool_unusable() {
                        format!("A tool that agents need in the sandbox is missing or can't be used as installed, so {name} didn't start.")
                    } else {
                        format!("This computer can't sandbox {name}, so it didn't start.")
                    };
                    Some(sandbox.refused(said.into(), reason, cx))
                }
                (Some(_), _) => sandbox.help(without, cx),
                (None, None) => None,
            })?;
        let expected = self.ticket.0.clone();
        let without = self.offers_unsandboxed(cx).then(|| {
            div()
                .mt(px(t.space.s12))
                .flex()
                .items_center()
                .gap(px(t.space.s12))
                .child(
                    ui::text(div().flex_1().min_w_0(), &t.text.meta)
                        .child(
                            div()
                                .text_color(colors().text)
                                .child("Run without a sandbox"),
                        )
                        .child(div().text_color(colors().muted).child(UNSANDBOXED)),
                )
                .child(
                    ui::switch("without-sandbox", self.without_sandbox)
                        .when(self.first, ui::stop_quiet)
                        .debug_selector(|| "without-sandbox".into())
                        .on_click(cx.listener(move |form, _, _, cx| {
                            if form.finished || !form.ticket.accepts(&expected) {
                                return;
                            }
                            form.switch_sandbox(cx);
                        })),
                )
        });
        Some(help.children(without))
    }
}

/// What running the first agent without a sandbox allows, under its switch.
const UNSANDBOXED: &str = "It can reach every file and sign-in you can. Only its tool\u{2019}s own permission settings limit it.";
