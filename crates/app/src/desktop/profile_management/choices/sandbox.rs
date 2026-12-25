//! What the guide does where this computer can't sandbox an agent: its main
//! button sees to what [`SandboxHelp`] says is lacking before it starts
//! anything, and the person may choose to go without a sandbox.

use super::*;
use crate::desktop::sandbox_help::{self, SandboxHelp, Step};

impl Form {
    /// Ask what this computer lacks, for the choices just made this profile's
    /// guide.
    pub(super) fn begin_sandbox(&mut self, cx: &mut Context<Self>) {
        let (client, connection) = (self.client.clone(), self.connection.clone());
        let profile = self.profile_id().to_owned();
        let sandbox = cx.new(|_| SandboxHelp::new(client, Some(profile), connection));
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

    /// Ask again what it lacks.
    pub(super) fn check_sandbox(&mut self, cx: &mut Context<Self>) {
        if let Some((sandbox, _)) = &self.sandbox {
            sandbox.update(cx, |sandbox, cx| sandbox.check(cx));
        }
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
    /// way or open.
    fn sandbox_step(&self, cx: &gpui::App) -> Option<Step> {
        let open = self.start.as_ref().is_some_and(|(pane, _)| {
            let pane = pane.read(cx);
            pane.starting() || pane.saved_open().is_some()
        });
        let (sandbox, _) = self.sandbox.as_ref()?;
        sandbox.read(cx).step().filter(|_| !open)
    }

    /// Whether the person may choose a start without a sandbox, where one is
    /// missing: only where Core takes that choice, and where it would help.
    pub(super) fn offers_unsandboxed(&self, cx: &gpui::App) -> bool {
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
        let lacks = self.sandbox_step(cx).is_some();
        let without = self.mode(cx) == Mode::Unsandboxed;
        let help = self.sandbox.as_ref()?.0.update(cx, |sandbox, cx| {
            if lacks {
                return sandbox.help(without, cx);
            }
            let said = format!("This computer can't sandbox {name}, so it didn't start.");
            Some(sandbox.refused(said.into(), refused?, cx))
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
                    ui::switch("without-sandbox", self.without_sandbox).on_click(cx.listener(
                        move |form, _, _, cx| {
                            if form.finished || !form.ticket.accepts(&expected) {
                                return;
                            }
                            form.switch_sandbox(cx);
                        },
                    )),
                )
        });
        Some(help.children(without))
    }
}

/// What running the first agent without a sandbox allows, under its switch.
const UNSANDBOXED: &str = "It can reach every file and sign-in you can. Only its tool\u{2019}s own permission settings limit it.";
