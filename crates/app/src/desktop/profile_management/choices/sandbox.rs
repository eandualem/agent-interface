//! What the guide does where this computer can't sandbox an agent: it shows
//! what Core says is missing and the one command that adds it, which the
//! person runs, asks again, and restarts Core's service where that one is
//! behind, since it looks at the machine only as it starts. Where the service
//! doesn't serve the profile at all, its reason comes before all of that.

use super::*;
use agent_interface_roster::profiles::sandbox::{Check, Then};

/// What is open where Core doesn't say what is missing, one at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Help {
    /// The commands that find and lift what stops the sandbox.
    Fix,
    /// Core's own reason.
    Details,
}

/// What is under way for the main button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Working {
    Checking,
    Restarting,
}

/// The first of these that holds is what the screen is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    /// The service runs without this profile: no start works, in a sandbox or
    /// without one.
    Unserved,
    /// Something is missing: the person adds it, then asks again.
    Missing,
    /// Nothing is, but the service hasn't looked since.
    Restart,
    /// The service can't sandbox an agent, and Core doesn't say what to do
    /// about it: an older one, or after a restart that didn't help.
    Unexplained,
}

#[derive(Default)]
pub(super) struct Sandbox {
    /// Core's latest answer; none while it isn't known.
    check: Option<Check>,
    /// Counts the questions: only the latest one's answer is taken.
    asked: u64,
    /// Why the running service starts no agent in a sandbox, in its words.
    pub(super) cannot_confine: Option<String>,
    /// Why the running service doesn't serve this profile, in its words.
    unserved: Option<String>,
    /// The service was restarted since something was last missing, so another
    /// restart would change nothing.
    restarted: bool,
    working: Option<Working>,
    /// A restart waits for the person's word, with how many agents run here
    /// where that is known.
    ask: Option<Option<usize>>,
    /// The last restart failed.
    failed: bool,
    pub(super) help: Option<Help>,
    /// The command copied last.
    copied: Option<SharedString>,
}

impl Sandbox {
    fn step(&self) -> Option<Step> {
        match &self.check {
            _ if self.unserved.is_some() => Some(Step::Unserved),
            Some(check) if !check.ready => Some(Step::Missing),
            _ if self.cannot_confine.is_none() => None,
            Some(_) if !self.restarted => Some(Step::Restart),
            _ => Some(Step::Unexplained),
        }
    }

    /// The command that adds what is missing, until it was copied.
    fn to_copy(&self) -> Option<&str> {
        let command = self.check.as_ref()?.command.as_deref()?;
        (self.copied.as_deref() != Some(command)).then_some(command)
    }

    /// A new start closes what the last refusal opened.
    pub(super) fn forget_help(&mut self) {
        self.help = None;
        self.copied = None;
    }
}

impl Form {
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
        self.sandbox.step().filter(|_| !open)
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
    /// starting, and whether it is at work.
    pub(super) fn sandbox_button(&self, cx: &gpui::App) -> Option<(&'static str, bool)> {
        if self.busy(cx) {
            return None;
        }
        match self.sandbox.working {
            Some(Working::Checking) => return Some(("Checking this computer…", true)),
            Some(Working::Restarting) => return Some(("Restarting the service…", true)),
            None => {}
        }
        // A start without a sandbox needs none of it.
        if self.mode(cx) == Mode::Unsandboxed {
            return None;
        }
        Some(match self.sandbox_step(cx)? {
            Step::Missing if self.sandbox.to_copy().is_some() => ("Copy the command", false),
            Step::Unserved | Step::Missing | Step::Unexplained => ("Check again", false),
            Step::Restart if self.sandbox.ask.is_some() => ("Restart now", false),
            Step::Restart => ("Restart the service", false),
        })
    }

    /// Do what [`Self::sandbox_button`] says.
    pub(super) fn mend_sandbox(&mut self, cx: &mut Context<Self>) {
        if self.finished || self.sandbox.working.is_some() {
            return;
        }
        let step = self.sandbox_step(cx);
        if step == Some(Step::Missing)
            && let Some(command) = self.sandbox.to_copy()
        {
            self.copy(command.to_owned().into(), cx);
            return;
        }
        match step {
            Some(Step::Unserved | Step::Missing | Step::Unexplained) => self.check_sandbox(cx),
            Some(Step::Restart) => self.restart_service(cx),
            None => {}
        }
    }

    /// Ask Core what this computer lacks, and its service whether it can
    /// sandbox an agent. The main button waits for both: a start may fail for
    /// want of a sandbox without saying so, which makes it no way to find out.
    /// A service that doesn't answer for this profile may say why in its list
    /// of them; the refusal of a start wouldn't.
    pub(super) fn check_sandbox(&mut self, cx: &mut Context<Self>) {
        self.sandbox.asked += 1;
        let asked = self.sandbox.asked;
        self.sandbox.working = Some(Working::Checking);
        self.sandbox.copied = None;
        let (client, connection) = (self.client.clone(), self.connection.clone());
        let profile = self.profile_id().to_owned();
        let asking = client.clone();
        let check = cx
            .background_executor()
            .spawn(async move { asking.sandbox_check() });
        let service = cx.background_executor().spawn(async move {
            match connection.map(|connection| connection.health()) {
                Some(Ok(health)) => (health.cannot_confine, None),
                Some(Err(_)) => (None, unserved(&client, &profile)),
                None => (None, None),
            }
        });
        cx.spawn(async move |this, cx| {
            let (check, (cannot_confine, unserved)) = (check.await, service.await);
            let _ = this.update(cx, |form, cx| {
                if form.finished || asked != form.sandbox.asked {
                    return;
                }
                form.sandbox.working = None;
                if check.as_ref().is_some_and(|check| !check.ready) {
                    form.sandbox.restarted = false;
                }
                form.sandbox.check = check;
                form.sandbox.cannot_confine = cannot_confine;
                let served = unserved.is_none();
                if std::mem::replace(&mut form.sandbox.unserved, unserved).is_some() && served {
                    // Nothing could tell of them until now.
                    form.read_accounts(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Restart the service, after the person's word where agents run or may
    /// run on this computer.
    fn restart_service(&mut self, cx: &mut Context<Self>) {
        let agreed = self.sandbox.ask.take().is_some();
        self.sandbox.working = Some(Working::Restarting);
        self.sandbox.failed = false;
        let (client, connection) = (self.client.clone(), self.connection.clone());
        let work = cx.background_executor().spawn(async move {
            let running = client.agents_running(connection.as_ref());
            if !agreed && running != Some(0) {
                return Err(running);
            }
            Ok(client.restart_service())
        });
        cx.spawn(async move |this, cx| {
            let restarted = work.await;
            let _ = this.update(cx, |form, cx| {
                form.sandbox.working = None;
                match restarted {
                    Err(running) => form.sandbox.ask = Some(running),
                    Ok(false) => form.sandbox.failed = true,
                    Ok(true) => form.service_restarted(cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The service has looked at the machine again: the last refusal says
    /// nothing any more.
    fn service_restarted(&mut self, cx: &mut Context<Self>) {
        self.sandbox.failed = false;
        self.sandbox.restarted = true;
        self.start = None;
        self.refreshed = None;
        self.check_sandbox(cx);
    }

    /// Under the main button: what this computer lacks and how to add it, or
    /// that the service has to restart. Where Core doesn't say what is missing,
    /// its service's reason, or the one a start was `refused` with, and how to
    /// look for the cause. Where Core takes it, the switch to go without a
    /// sandbox comes last.
    pub(super) fn sandbox_help(
        &self,
        name: &str,
        refused: Option<String>,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Div> {
        let t = tokens();
        let body = match self.sandbox_step(cx) {
            Some(Step::Unserved) => self.not_served(),
            Some(Step::Missing) => self.missing(cx),
            Some(Step::Restart) => self.restart_due(cx),
            Some(Step::Unexplained) => {
                let reason = self.sandbox.cannot_confine.clone().unwrap_or_default();
                self.unexplained(CANNOT.into(), reason, cx)
            }
            None => {
                let said = format!("This computer can't sandbox {name}, so it didn't start.");
                self.unexplained(said.into(), refused?, cx)
            }
        };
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
        Some(
            div()
                .pt(px(t.space.s10))
                .debug_selector(|| "sandbox-help".into())
                .child(body)
                .children(without),
        )
    }

    /// That the service runs without this profile, and its reason, which Core
    /// writes for a person.
    fn not_served(&self) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .child(sentence(UNSERVED.into()))
            .child(
                panel()
                    .debug_selector(|| "profile-unserved".into())
                    .children(self.sandbox.unserved.clone()),
            )
    }

    /// What Core says is missing, in its words, with its one command whole.
    fn missing(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let Some(check) = &self.sandbox.check else {
            return div();
        };
        let (after, selector) = after(check);
        // The panel's end can be below the window's edge. A start without a
        // sandbox needs none of it.
        let copied = check.command.is_some()
            && self.sandbox.to_copy().is_none()
            && self.mode(cx) == Mode::Sandboxed;
        let said = match copied {
            true => format!("Copied. {after}").into(),
            false => CANNOT.into(),
        };
        div()
            .flex()
            .flex_col()
            .child(sentence(said).when(copied, |el| el.text_color(c.text)))
            .child(
                panel()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s10))
                    .children(check.missing.iter().enumerate().map(|(at, missing)| {
                        div()
                            .debug_selector(move || format!("sandbox-missing-{at}"))
                            .child(div().text_color(c.text).child(missing.title.clone()))
                            .child(missing.why.clone())
                    }))
                    .children(check.command.clone().map(|command| {
                        self.command("sandbox-copy".into(), None, command.into(), cx)
                    }))
                    .child(div().debug_selector(move || selector.into()).child(after)),
            )
    }

    /// The service has to restart, and what that takes.
    fn restart_due(&self, cx: &mut Context<Self>) -> gpui::Div {
        let t = tokens();
        let said = match self.sandbox.ask {
            None => "The sandbox works once Agent Interface Core's service restarts.".to_owned(),
            Some(running) => asks(running),
        };
        let actions = || div().pt(px(t.space.s6)).flex().justify_center();
        div()
            .flex()
            .flex_col()
            .debug_selector(|| "sandbox-restart".into())
            .child(sentence(said.into()))
            .when(self.sandbox.ask.is_some(), |el| {
                el.child(
                    actions()
                        .debug_selector(|| "sandbox-restart-ask".into())
                        .child(
                            ui::text_action("sandbox-restart-not-now", "Not now")
                                .debug_selector(|| "sandbox-restart-not-now".into())
                                .on_click(cx.listener(|form, _, _, cx| {
                                    form.sandbox.ask = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when(self.sandbox.failed, |el| {
                el.child(
                    panel()
                        .debug_selector(|| "sandbox-restart-failed".into())
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s10))
                        .child("It didn't restart. Restart it in a terminal:")
                        .children(self.rows(
                            [
                                ("If it starts when you log in", "{} service restart"),
                                ("If you started it yourself", "{} down && {} up --detach"),
                            ],
                            cx,
                        )),
                )
                .child(
                    actions().child(
                        ui::text_action("sandbox-restarted", "I restarted it")
                            .debug_selector(|| "sandbox-restarted".into())
                            .on_click(cx.listener(|form, _, _, cx| {
                                if form.sandbox.working.is_none() {
                                    form.service_restarted(cx);
                                }
                            })),
                    ),
                )
            })
    }

    /// What holds the start in `said`, with Core's `reason` and how to look for
    /// the cause, where Core doesn't say what is missing.
    fn unexplained(&self, said: SharedString, reason: String, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let toggle = |id: &'static str, label: &'static str, help: Help, cx: &mut Context<Self>| {
            let open = self.sandbox.help == Some(help);
            ui::text_action(id, label)
                .debug_selector(move || id.into())
                .child(ui::icon(
                    if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    t.size.icon - t.space.s2,
                    c.muted,
                ))
                .on_click(cx.listener(move |form, _, _, cx| {
                    form.sandbox.forget_help();
                    form.sandbox.help = (!open).then_some(help);
                    cx.notify();
                }))
        };
        let actions = div()
            .pt(px(t.space.s6))
            .flex()
            .justify_center()
            .gap(px(t.space.s12))
            .child(toggle("sandbox-fix", "How to fix it", Help::Fix, cx))
            .when(!reason.is_empty(), |el| {
                el.child(toggle("sandbox-details", "Details", Help::Details, cx))
            });
        let opened = self.sandbox.help.map(|help| match help {
            Help::Details => panel()
                .debug_selector(|| "sandbox-reason".into())
                .font_family(t.font.mono.clone())
                .child(reason),
            Help::Fix => panel()
                .flex()
                .flex_col()
                .gap(px(t.space.s10))
                .children(self.rows(
                    [
                        ("See what blocks it", "{} doctor"),
                        ("Once it is fixed", "{} service restart"),
                    ],
                    cx,
                )),
        });
        div()
            .flex()
            .flex_col()
            .child(sentence(said))
            .child(actions)
            .children(opened)
    }

    /// Commands for the person to run, `{}` standing for Core's program, each
    /// with when to run it.
    fn rows(
        &self,
        commands: [(&'static str, &'static str); 2],
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Div> {
        let program = self
            .client
            .program()
            .to_str()
            .and_then(super::super::sign_in::quote);
        // By its whole path: a new terminal may not find it by name.
        let program = program.unwrap_or_else(|| "agent-interface".into());
        commands
            .into_iter()
            .enumerate()
            .map(|(at, (when, command))| {
                let command = command.replace("{}", &program);
                self.command(format!("sandbox-copy-{at}"), Some(when), command.into(), cx)
            })
            .collect()
    }

    /// A command to copy, shown and copied whole. The app never runs it. Shown,
    /// what follows a `&&` starts a line with it: gpui breaks a line before any
    /// `&`, so also between the two.
    fn command(
        &self,
        id: String,
        when: Option<&'static str>,
        command: SharedString,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let copied = self.sandbox.copied.as_ref() == Some(&command);
        div()
            .flex()
            .items_center()
            .gap(px(t.space.s8))
            .child(
                div().flex_1().min_w_0().children(when).child(
                    div()
                        .text_color(c.code)
                        .font_family(t.font.mono.clone())
                        .child(command.replace(" && ", "\n&& ")),
                ),
            )
            .child(
                ui::text_action(id.clone(), if copied { "Copied" } else { "Copy" })
                    .debug_selector(move || id)
                    .on_click(cx.listener(move |form, _, _, cx| form.copy(command.clone(), cx))),
            )
    }

    fn copy(&mut self, command: SharedString, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(command.to_string()));
        self.sandbox.copied = Some(command);
        cx.notify();
    }
}

/// What the person does with what is missing, and its name in tests.
fn after(check: &Check) -> (&'static str, &'static str) {
    match (&check.command, check.then) {
        (Some(_), Then::RestartComputer) => (
            "Run it in a terminal, then restart the computer.",
            "sandbox-restart-computer",
        ),
        (Some(_), _) => (
            "Run it in a terminal, then choose Check again.",
            "sandbox-after",
        ),
        (None, Then::RestartComputer) => (
            "Agent Interface Core knows no command for this system. Once it is fixed, restart the computer.",
            "sandbox-no-command",
        ),
        (None, _) => (
            "Agent Interface Core knows no command for this system.",
            "sandbox-no-command",
        ),
    }
}

/// What is asked before the service restarts under `running` agents.
fn asks(running: Option<usize>) -> String {
    let agents = match running {
        Some(1) => "1 agent is running".to_owned(),
        Some(count) => format!("{count} agents are running"),
        None => "Agents may be running".to_owned(),
    };
    format!("{agents} on this computer. They keep running while the service restarts.")
}

/// The sentence under the button. A test finds it by its words.
fn sentence(text: SharedString) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let words = text.clone();
    ui::text(
        div().w_full().text_center().text_color(c.attention_text),
        &t.text.meta,
    )
    .debug_selector(move || words.to_string())
    .child(text)
}

fn panel() -> gpui::Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .mt(px(t.space.s6))
            .px(px(t.space.s10))
            .py(px(t.space.s8))
            .rounded(px(t.radius.row))
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(c.line)
            .text_color(c.muted),
        &t.text.meta,
    )
}

/// Why the service on this computer doesn't serve `profile`, where it lists it
/// so with a reason. Blocks for a moment; call off the UI thread.
fn unserved(client: &Client, profile: &str) -> Option<String> {
    let profile = client.show(profile, &|| true).ok()?;
    let item = profile.item();
    (item.state != agent_interface_roster::profiles::State::Ready)
        .then(|| item.reason.clone())
        .flatten()
}

/// Said of a profile the service lists without serving it.
const UNSERVED: &str = "Agent Interface Core isn't running this profile.";

/// Said before any start, whether or not Core says what is missing.
const CANNOT: &str = "This computer can't sandbox agents yet.";

/// What running the first agent without a sandbox allows, under its switch.
const UNSANDBOXED: &str = "It can reach every file and sign-in you can. Only its tool\u{2019}s own permission settings limit it.";
