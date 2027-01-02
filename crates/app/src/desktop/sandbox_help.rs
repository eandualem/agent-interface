//! What a page does where this computer can't sandbox an agent: it shows what
//! Core says is missing and the one command that adds it, which the person
//! runs, asks again, and restarts Core's service where that one is behind,
//! since it looks at the machine only as it starts. Where the service doesn't
//! serve the profile at all, its reason comes before all of that. What the page
//! was about to do, such as starting an agent, stays the page's.
//!
//! It also holds the commands that make the service find a tool it misses.

use super::{
    components as ui,
    design::{colors, tokens},
};
use crate::profiles::Client;
use agent_interface_roster::profiles::{
    Connection, ToolMissing,
    sandbox::{Check, Then, What},
};
use gpui::{Context, EventEmitter, SharedString, div, prelude::*, px};

/// What is open where Core doesn't say what is missing, one at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Help {
    /// The commands that find and lift what stops the sandbox.
    Fix,
    /// Core's own reason.
    Details,
}

/// What is under way for the button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Working {
    Checking,
    Restarting,
}

/// The first of these that holds is what the screen is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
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
    /// None of these, but a start was refused, and the service names tools
    /// that may be why: Core says what to do about each.
    Tools,
}

/// What the person did last about a start that was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Since {
    Refused,
    CheckedAgain,
    Restarted,
}

/// What the button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Next {
    Check,
    Restart,
}

/// What a copied text is for. All can show at once, so each keeps its own Copied.
#[derive(Clone, Copy)]
enum For {
    /// What this computer lacks, or its service, for the sandbox.
    Sandbox,
    /// A tool the service doesn't find.
    Tool,
    /// Nothing to run: what Core says, for the person to pass on.
    Words,
}

/// What the page that shows the help hears from it.
pub(super) enum Event {
    /// The service was restarted: what it said before holds no more.
    Restarted,
    /// The service can do what it couldn't: serve the profile, or sandbox an
    /// agent. What it said of the accounts until then holds no more.
    Served,
}

pub(super) struct SandboxHelp {
    client: Client,
    /// The profile whose service is asked, by its ID: none until one is served
    /// here. Without its connection, each question makes one.
    profile: Option<String>,
    connection: Option<Connection>,
    /// Core's latest answer; none while it isn't known.
    check: Option<Check>,
    /// Counts the questions: only the latest one's answer is taken.
    asked: u64,
    /// Why the running service starts no agent in a sandbox, in its words.
    pub(super) cannot_confine: Option<String>,
    /// Why the running service doesn't serve this profile, in its words.
    unserved: Option<String>,
    /// The tools the service named last that [`may_be_why`] a start is refused.
    tools: Vec<ToolMissing>,
    /// The last start was refused for want of a sandbox. Only a new one ends it.
    refused: Option<Since>,
    /// Core's word on that start: this computer can sandbox an agent, but a
    /// tool that agents need there is missing or can't be used as installed.
    tool_unusable: bool,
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
    /// The command [`For::Sandbox`] copied last, which the main button follows.
    copied: Option<SharedString>,
    /// The one [`For::Tool`].
    tool_copied: Option<SharedString>,
    /// The one [`For::Words`].
    words_copied: Option<SharedString>,
    /// The page stands left, so its sentence and buttons do too, not centred.
    pub(super) left: bool,
}

impl EventEmitter<Event> for SandboxHelp {}

impl SandboxHelp {
    pub fn new(client: Client, profile: Option<String>, connection: Option<Connection>) -> Self {
        Self {
            client,
            profile,
            connection,
            check: None,
            asked: 0,
            cannot_confine: None,
            unserved: None,
            tools: Vec::new(),
            refused: None,
            tool_unusable: false,
            restarted: false,
            working: None,
            ask: None,
            failed: false,
            help: None,
            copied: None,
            tool_copied: None,
            words_copied: None,
            left: false,
        }
    }

    /// Ask and restart with `client` from now on.
    pub fn set_client(&mut self, client: Client) {
        self.client = client;
    }

    /// What has to happen before an agent starts in a sandbox here.
    pub fn step(&self) -> Option<Step> {
        match &self.check {
            _ if self.unserved.is_some() => Some(Step::Unserved),
            Some(check) if !check.ready => Some(Step::Missing),
            _ if self.cannot_confine.is_none() => {
                (self.refused.is_some() && !self.tools.is_empty()).then_some(Step::Tools)
            }
            Some(_) if !self.restarted => Some(Step::Restart),
            _ => Some(Step::Unexplained),
        }
    }

    /// What its button does; none where the page's own goes on.
    fn next(&self) -> Option<Next> {
        match self.step()? {
            Step::Unserved | Step::Missing | Step::Unexplained => Some(Next::Check),
            Step::Restart => Some(Next::Restart),
            // Once, as they needn't be why the start was refused. A restart only
            // where each of them asks for no more, as it could do harm.
            Step::Tools => match self.refused? {
                Since::Restarted => None,
                _ if self.tools.iter().all(|tool| tool.restart) => Some(Next::Restart),
                Since::Refused => Some(Next::Check),
                Since::CheckedAgain => None,
            },
        }
    }

    /// What its button says, and whether it is at work.
    pub fn button(&self) -> Option<(&'static str, bool)> {
        match self.working {
            Some(Working::Checking) => return Some(("Checking this computer…", true)),
            Some(Working::Restarting) => return Some(("Restarting the service…", true)),
            None => {}
        }
        Some(match self.next()? {
            Next::Check => ("Check again", false),
            Next::Restart if self.ask.is_some() => ("Restart now", false),
            Next::Restart => ("Restart the service", false),
        })
    }

    /// Whether the service restarts now, by its button.
    pub fn restarting(&self) -> bool {
        self.working == Some(Working::Restarting)
    }

    /// Do what [`Self::button`] says.
    pub fn mend(&mut self, cx: &mut Context<Self>) {
        if self.working.is_some() {
            return;
        }
        match self.next() {
            Some(Next::Check) => {
                self.refused = self.refused.map(|_| Since::CheckedAgain);
                self.check(cx);
            }
            Some(Next::Restart) => self.restart_service(cx),
            None => {}
        }
    }

    /// The start under way was refused for want of a sandbox, or because a tool
    /// for it is `unusable`: look anew.
    pub fn start_refused(&mut self, unusable: bool, cx: &mut Context<Self>) {
        self.refused = Some(Since::Refused);
        self.tool_unusable = unusable;
        self.check(cx);
    }

    /// A new start begins, and nothing is known of it yet.
    pub fn start_begins(&mut self) {
        self.forget_help();
        self.refused = None;
        self.tool_unusable = false;
    }

    /// Whether the last start was refused for a tool in the sandbox's way, also
    /// after a restart since.
    pub fn tool_unusable(&self) -> bool {
        self.tool_unusable
    }

    /// Whether Core names Git among what is missing.
    pub fn git_missing(&self) -> bool {
        let check = self.check.as_ref();
        check.is_some_and(|check| check.missing.iter().any(|one| one.what == What::Git))
    }

    /// The command that adds what is missing, until it was copied.
    pub fn to_copy(&self) -> Option<&str> {
        if self.working.is_some() || self.step() != Some(Step::Missing) {
            return None;
        }
        let command = self.check.as_ref()?.command.as_deref()?;
        (self.copied.as_deref() != Some(command)).then_some(command)
    }

    /// A new start closes what the last refusal opened, and what came of a
    /// restart begun before it.
    pub fn forget_help(&mut self) {
        self.help = None;
        self.copied = None;
        self.ask = None;
        self.failed = false;
    }

    /// Ask Core what this computer lacks, and its service whether it can
    /// sandbox an agent. The button waits for both: a start may fail for
    /// want of a sandbox without saying so, which makes it no way to find out.
    /// A service that doesn't answer for this profile may say why in its list
    /// of them; the refusal of a start wouldn't.
    pub fn check(&mut self, cx: &mut Context<Self>) {
        self.asked += 1;
        let asked = self.asked;
        self.working = Some(Working::Checking);
        self.copied = None;
        self.words_copied = None;
        let client = self.client.clone();
        let check = cx
            .background_executor()
            .spawn(async move { client.sandbox_check() });
        let service = self.service(cx);
        cx.spawn(async move |this, cx| {
            let check = check.await;
            let service = match service {
                Some(service) => Some(service.await),
                None => None,
            };
            let _ = this.update(cx, |sandbox, cx| {
                if asked != sandbox.asked {
                    return;
                }
                sandbox.working = None;
                if check.as_ref().is_some_and(|check| !check.ready) {
                    sandbox.restarted = false;
                }
                sandbox.check = check;
                match service {
                    Some(service) => sandbox.heard(service, cx),
                    // A profile is served here since.
                    None => sandbox.ask_service(cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// `profile` is served here now: its service is asked too, once Core has
    /// answered for the computer.
    pub fn serves(&mut self, profile: String, cx: &mut Context<Self>) {
        self.profile = Some(profile);
        if self.working.is_none() {
            self.ask_service(cx);
        }
    }

    /// Ask the service alone, where a profile is served here.
    fn ask_service(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.service(cx) else {
            return;
        };
        let asked = self.asked;
        cx.spawn(async move |this, cx| {
            let service = service.await;
            let _ = this.update(cx, |sandbox, cx| {
                if asked == sandbox.asked {
                    sandbox.heard(service, cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn service(&self, cx: &Context<Self>) -> Option<gpui::Task<Service>> {
        let (client, connection) = (self.client.clone(), self.connection.clone());
        let profile = self.profile.clone()?;
        Some(
            cx.background_executor()
                .spawn(async move { Service::ask(&client, &profile, connection) }),
        )
    }

    fn heard(&mut self, service: Service, cx: &mut Context<Self>) {
        let confines = self.cannot_confine.is_some() && service.cannot_confine.is_none();
        self.cannot_confine = service.cannot_confine;
        self.tools = service.tools;
        let served = service.unserved.is_none();
        let serves = std::mem::replace(&mut self.unserved, service.unserved).is_some();
        if served && (serves || confines) {
            cx.emit(Event::Served);
        }
    }

    /// Restart the service, after the person's word where agents run or may
    /// run on this computer.
    fn restart_service(&mut self, cx: &mut Context<Self>) {
        let agreed = self.ask.take().is_some();
        self.working = Some(Working::Restarting);
        self.failed = false;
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
            let _ = this.update(cx, |sandbox, cx| {
                sandbox.working = None;
                match restarted {
                    Err(running) => sandbox.ask = Some(running),
                    Ok(false) => sandbox.failed = true,
                    Ok(true) => sandbox.service_restarted(cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The service has looked at the machine again.
    fn service_restarted(&mut self, cx: &mut Context<Self>) {
        self.failed = false;
        self.restarted = true;
        self.refused = self.refused.map(|_| Since::Restarted);
        cx.emit(Event::Restarted);
        self.check(cx);
    }

    /// What this computer lacks and how to add it, or that the service has to
    /// restart. Where Core doesn't say what is missing, its service's reason
    /// and how to look for the cause. The page draws it as a part of its own,
    /// and says whether its button goes on `without` a sandbox.
    pub fn help(&self, without: bool, cx: &mut Context<Self>) -> Option<gpui::Div> {
        Some(shown(match self.step()? {
            Step::Unserved => self.not_served(cx),
            Step::Missing => self.missing(without, cx),
            Step::Restart => self.restart_due(cx),
            Step::Unexplained => {
                let reason = self.cannot_confine.clone().unwrap_or_default();
                self.unexplained(CANNOT.into(), reason, cx)
            }
            Step::Tools => div()
                .flex()
                .flex_col()
                .child(self.restart_asks(cx))
                .child(self.steps(cx)),
        }))
    }

    /// [`Self::help`] with its button, for a page whose own does something else.
    pub fn help_and_button(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let help = self.help(false, cx)?;
        let button = self.button().map(|(label, working)| {
            div()
                .pt(px(tokens().space.s10))
                .flex()
                .when(!self.left, |row| row.justify_center())
                .child(
                    ui::button_if(!working, "sandbox-mend", label, ui::Button::Secondary)
                        .debug_selector(|| "sandbox-mend".into())
                        .when(!working, |button| {
                            // The second press of a double click would answer what
                            // it says next.
                            button.on_click(ui::fresh_click(
                                cx.listener(|sandbox, _, _, cx| sandbox.mend(cx)),
                            ))
                        }),
                )
        });
        Some(help.children(button))
    }

    /// The same for a start that was refused with `reason`, as `said`. The
    /// reason stands in the open, as Core says in it what to do. The steps for
    /// tools that may be why stand below it, in place of How to fix it, which
    /// says nothing of a tool: where one is unusable it is never there.
    pub fn refused(&self, said: SharedString, reason: String, cx: &mut Context<Self>) -> gpui::Div {
        let words = reason.clone();
        let why = (!reason.trim().is_empty()).then(|| {
            let shown = div().debug_selector(move || words).child(reason.clone());
            panel()
                .debug_selector(|| "sandbox-refusal".into())
                .child(self.words("sandbox-refusal-copy".into(), shown, reason.into(), cx))
        });
        let column = div().flex().flex_col();
        shown(if self.step() == Some(Step::Tools) {
            // What the button asks stands right under it.
            column
                .child(self.restart_asks(cx))
                .child(sentence(said, self.left))
                .children(why)
                .child(self.steps(cx))
        } else {
            let column = column.child(sentence(said, self.left)).children(why);
            if self.tool_unusable {
                return shown(column);
            }
            column
                .child(self.actions().child(self.toggle(
                    "sandbox-fix",
                    "How to fix it",
                    Help::Fix,
                    cx,
                )))
                .children((self.help == Some(Help::Fix)).then(|| self.fix(cx)))
        })
    }

    /// That the service runs without this profile, and its reason, which Core
    /// writes for a person.
    fn not_served(&self, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .child(sentence(UNSERVED.into(), self.left))
            .child(
                panel()
                    .debug_selector(|| "profile-unserved".into())
                    .children(self.unserved.clone().map(|reason| {
                        let shown = div().child(reason.clone());
                        self.words("profile-unserved-copy".into(), shown, reason.into(), cx)
                    })),
            )
    }

    /// What Core says is missing, in its words, with its one command whole.
    fn missing(&self, without: bool, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let Some(check) = &self.check else {
            return div();
        };
        let (after, selector) = after(check);
        // The panel's end can be below the window's edge. A start without a
        // sandbox needs none of it.
        let copied = check.command.is_some()
            && check.command.as_deref() == self.copied.as_deref()
            && !without;
        let said = match copied {
            true => format!("Copied. {after}").into(),
            false => CANNOT.into(),
        };
        div()
            .flex()
            .flex_col()
            .child(sentence(said, self.left).when(copied, |el| el.text_color(c.text)))
            .child(
                panel()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s10))
                    .children(check.missing.iter().enumerate().map(|(at, missing)| {
                        let shown = div()
                            .debug_selector(move || format!("sandbox-missing-{at}"))
                            .child(div().text_color(c.text).child(missing.title.clone()))
                            .child(missing.why.clone());
                        // Else the command is what there is to copy.
                        if check.command.is_some() {
                            return shown;
                        }
                        let words = format!("{}\n{}", missing.title, missing.why);
                        let id = format!("sandbox-missing-copy-{at}");
                        self.words(id, shown, words.into(), cx)
                    }))
                    .children(check.command.clone().map(|command| {
                        let id = "sandbox-copy".into();
                        self.command(For::Sandbox, id, None, command.into(), cx)
                    }))
                    .child(div().debug_selector(move || selector.into()).child(after)),
            )
    }

    /// The service has to restart, and what that takes.
    fn restart_due(&self, cx: &mut Context<Self>) -> gpui::Div {
        let due = "The sandbox works once Agent Interface Core's service restarts.";
        div()
            .flex()
            .flex_col()
            .debug_selector(|| "sandbox-restart".into())
            .when(self.ask.is_none(), |el| {
                el.child(sentence(due.into(), self.left))
            })
            .child(self.restart_asks(cx))
    }

    /// What Core says to do about each tool, whole.
    fn steps(&self, cx: &mut Context<Self>) -> gpui::Div {
        let steps = self.tools.iter().enumerate().map(|(at, tool)| {
            let words = tool.message.clone();
            let shown = div()
                .debug_selector(move || words)
                .child(tool.message.clone());
            let id = format!("sandbox-step-copy-{at}");
            self.words(id, shown, tool.message.clone().into(), cx)
        });
        panel()
            .flex()
            .flex_col()
            .gap(px(tokens().space.s10))
            .children(steps)
    }

    /// What a restart asks first, and how the person does it where it failed.
    fn restart_asks(&self, cx: &mut Context<Self>) -> gpui::Div {
        let t = tokens();
        div()
            .flex()
            .flex_col()
            .when_some(self.ask, |el, running| {
                el.child(sentence(asks(running).into(), self.left)).child(
                    self.actions()
                        .debug_selector(|| "sandbox-restart-ask".into())
                        .child(
                            ui::text_action("sandbox-restart-not-now", "Not now")
                                .debug_selector(|| "sandbox-restart-not-now".into())
                                .on_click(cx.listener(|sandbox, _, _, cx| {
                                    sandbox.ask = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when(self.failed, |el| {
                el.child(
                    panel()
                        .debug_selector(|| "sandbox-restart-failed".into())
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s10))
                        .child("It didn't restart. Restart it in a terminal:")
                        .children(self.rows(
                            For::Sandbox,
                            [
                                ("If it starts when you log in", "{} service restart"),
                                ("If you started it yourself", "{} down && {} up --detach"),
                            ],
                            cx,
                        )),
                )
                .child(
                    self.actions().child(
                        ui::text_action("sandbox-restarted", "I restarted it")
                            .debug_selector(|| "sandbox-restarted".into())
                            .on_click(cx.listener(|sandbox, _, _, cx| {
                                if sandbox.working.is_none() {
                                    sandbox.service_restarted(cx);
                                }
                            })),
                    ),
                )
            })
    }

    /// What holds the start in `said`, with Core's `reason` and how to look for
    /// the cause, where Core doesn't say what is missing.
    fn unexplained(&self, said: SharedString, reason: String, cx: &mut Context<Self>) -> gpui::Div {
        let t = tokens();
        let actions = self
            .actions()
            .child(self.toggle("sandbox-fix", "How to fix it", Help::Fix, cx))
            .when(!reason.is_empty(), |el| {
                el.child(self.toggle("sandbox-details", "Details", Help::Details, cx))
            });
        let opened = self.help.map(|help| match help {
            Help::Details => panel()
                .debug_selector(|| "sandbox-reason".into())
                .child(self.words(
                    "sandbox-reason-copy".into(),
                    div().font_family(t.font.mono.clone()).child(reason.clone()),
                    reason.into(),
                    cx,
                )),
            Help::Fix => self.fix(cx),
        });
        div()
            .flex()
            .flex_col()
            .child(sentence(said, self.left))
            .child(actions)
            .children(opened)
    }

    /// The row under the sentence for what opens there.
    fn actions(&self) -> gpui::Div {
        let t = tokens();
        div()
            .pt(px(t.space.s6))
            .flex()
            .when(!self.left, |row| row.justify_center())
            .gap(px(t.space.s12))
    }

    /// Opens `help`, and closes what is open.
    fn toggle(
        &self,
        id: &'static str,
        label: &'static str,
        help: Help,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let open = self.help == Some(help);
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
            .on_click(cx.listener(move |sandbox, _, _, cx| {
                sandbox.forget_help();
                sandbox.help = (!open).then_some(help);
                cx.notify();
            }))
    }

    /// The commands that find and lift what stops the sandbox.
    fn fix(&self, cx: &mut Context<Self>) -> gpui::Div {
        panel()
            .flex()
            .flex_col()
            .gap(px(tokens().space.s10))
            .children(self.rows(
                For::Sandbox,
                [
                    ("See what blocks it", "{} doctor"),
                    ("Once it is fixed", "{} service restart"),
                ],
                cx,
            ))
    }

    /// How the service comes to find `tool`, which works in a terminal: it looks
    /// only in the PATH it was started with, and each command gives it that
    /// terminal's. Nothing tells how it was started, so both stand there.
    pub fn missed(&self, tool: &str, cx: &mut Context<Self>) -> gpui::Div {
        panel()
            .flex()
            .flex_col()
            .gap(px(tokens().space.s10))
            .child(format!(
                "Run this in a terminal where {tool} works, then choose Check tools again."
            ))
            .children(self.rows(
                For::Tool,
                [
                    (
                        "If the service starts when you log in",
                        "{} service install",
                    ),
                    (
                        "If you started the service yourself",
                        "{} down && {} up --detach",
                    ),
                ],
                cx,
            ))
    }

    /// Commands for the person to run, `{}` standing for Core's program, each
    /// with when to run it.
    fn rows(
        &self,
        what: For,
        commands: [(&'static str, &'static str); 2],
        cx: &mut Context<Self>,
    ) -> Vec<gpui::Div> {
        let program = self
            .client
            .program()
            .to_str()
            .and_then(super::profile_management::quote);
        // By its whole path: a new terminal may not find it by name.
        let program = program.unwrap_or_else(|| "agent-interface".into());
        let ids = if matches!(what, For::Tool) {
            "service-copy"
        } else {
            "sandbox-copy"
        };
        commands
            .into_iter()
            .enumerate()
            .map(|(at, (when, command))| {
                let command = command.replace("{}", &program);
                self.command(what, format!("{ids}-{at}"), Some(when), command.into(), cx)
            })
            .collect()
    }

    /// A command to copy, shown and copied whole. The app never runs it. Shown,
    /// what follows a `&&` starts a line with it: gpui breaks a line before any
    /// `&`, so also between the two.
    fn command(
        &self,
        what: For,
        id: String,
        when: Option<&'static str>,
        command: SharedString,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (t, c) = (tokens(), colors());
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
            .child(self.copies(what, id, command, cx))
    }

    /// What Core says, as `shown`, with the Copy that passes on `words`. A form
    /// has the keys here, so a selection would have none to copy it with.
    fn words(
        &self,
        id: String,
        shown: gpui::Div,
        words: SharedString,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        div()
            .flex()
            .items_start()
            .gap(px(tokens().space.s8))
            .child(shown.flex_1().min_w_0())
            .child(self.copies(For::Words, id, words, cx))
    }

    /// The Copy beside `text`.
    fn copies(
        &self,
        what: For,
        id: String,
        text: SharedString,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let copied = match what {
            For::Sandbox => &self.copied,
            For::Tool => &self.tool_copied,
            For::Words => &self.words_copied,
        };
        let copied = copied.as_ref() == Some(&text);
        ui::text_action(id.clone(), if copied { "Copied" } else { "Copy" })
            .debug_selector(move || id)
            .on_click(
                cx.listener(move |sandbox, _, _, cx| sandbox.copy_for(what, text.clone(), cx)),
            )
    }

    /// Copy the command that adds what is missing.
    pub fn copy(&mut self, command: SharedString, cx: &mut Context<Self>) {
        self.copy_for(For::Sandbox, command, cx);
    }

    fn copy_for(&mut self, what: For, text: SharedString, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_string()));
        match what {
            For::Sandbox => self.copied = Some(text),
            For::Tool => self.tool_copied = Some(text),
            For::Words => self.words_copied = Some(text),
        }
        cx.notify();
    }
}

fn shown(body: gpui::Div) -> gpui::Div {
    div()
        .pt(px(tokens().space.s10))
        .debug_selector(|| "sandbox-help".into())
        .child(body)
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
pub(super) fn asks(running: Option<usize>) -> String {
    let agents = match running {
        Some(1) => "1 agent is running".to_owned(),
        Some(count) => format!("{count} agents are running"),
        None => "Agents may be running".to_owned(),
    };
    format!("{agents} on this computer. They keep running while the service restarts.")
}

/// The sentence under the button. A test finds it by its words.
fn sentence(text: SharedString, left: bool) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let words = text.clone();
    ui::text(
        div()
            .w_full()
            .when(!left, |el| el.text_center())
            .text_color(c.attention_text),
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

/// What the running service says of itself, where it says anything.
struct Service {
    cannot_confine: Option<String>,
    unserved: Option<String>,
    tools: Vec<ToolMissing>,
}

impl Service {
    /// Ask it for `profile`. Blocks for a moment; call off the UI thread.
    fn ask(client: &Client, profile: &str, connection: Option<Connection>) -> Self {
        let connection = connection.or_else(|| client.show(profile, &|| true).ok()?.connect().ok());
        match connection.and_then(|connection| connection.health().ok()) {
            Some(health) => Self {
                cannot_confine: health.cannot_confine,
                unserved: None,
                tools: health
                    .tools_missing
                    .into_iter()
                    .filter(may_be_why)
                    .collect(),
            },
            None => Self {
                cannot_confine: None,
                unserved: unserved(client, profile),
                tools: Vec::new(),
            },
        }
    }
}

/// Whether `tool` may be why a start is refused for want of a sandbox: a version
/// that was found is only too old for GitHub, which stops no start. One without
/// may be, and needn't.
fn may_be_why(tool: &ToolMissing) -> bool {
    tool.found.is_none()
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
