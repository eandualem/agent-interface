//! What Agent Interface Core says of the tools an agent's GitHub access needs
//! and a sandboxed agent on this computer wouldn't find: each line in its own
//! words, above the rest of the tab, with a restart of its service where Core
//! says that nothing else is next. It holds nothing up. Core looks at the tools
//! to answer, which may take seconds, so the list has a read of its own.
use super::{GitHub, actions, inline_error, section, selection};
use crate::desktop::{
    components::{self as ui, Button},
    design::{colors, tokens},
    onboarding::probe::profile_client,
    profile_management::quote,
    sandbox_help::asks,
};
use crate::profiles::Client;
use agent_interface_roster::profiles::ToolMissing;
use gpui::{ClipboardItem, Context, Div, Stateful, div, prelude::*, px};

/// What the buttons wait for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Working {
    Restarting,
    /// It restarted: what is shown is from before, until a read answers or fails.
    Checking,
}

/// How a restart went.
enum Restart {
    /// Not begun: so many agents run on this computer, where that is known.
    Ask(Option<usize>),
    Done,
    Failed,
}

#[derive(Default)]
pub(in crate::desktop::views::access) struct Tools {
    /// Core's own program, found as it is first needed. A test gives its own.
    pub client: Option<Client>,
    missing: Vec<ToolMissing>,
    /// The read under way, by what `asked` was as it began.
    reading: Option<u64>,
    /// A read is due once an outdated one ends.
    again: bool,
    /// Another number since a read began: its answer is not shown.
    asked: u64,
    working: Option<Working>,
    /// A restart waits for the person's word, under so many agents.
    ask: Option<Option<usize>>,
    /// The last restart failed.
    failed: bool,
    /// The command for a terminal was copied.
    copied: bool,
}

impl Tools {
    /// Whether Core's service restarts from here now, and so is away.
    pub fn restarting(&self) -> bool {
        self.working == Some(Working::Restarting)
    }

    #[cfg(test)]
    pub fn reading(&self) -> bool {
        self.reading.is_some()
    }

    /// Forget what was read and asked, and an answer still under way. A restart
    /// goes on, and one that failed is still to be said: it may have been while
    /// nobody looked.
    pub(super) fn forget(&mut self) {
        *self = Self {
            client: self.client.take(),
            reading: self.reading,
            asked: self.asked + 1,
            working: self.working.filter(|now| *now == Working::Restarting),
            failed: self.failed,
            ..Self::default()
        };
    }

    fn show(&mut self, missing: Vec<ToolMissing>) {
        // What was asked or said of a restart goes with the last line for it.
        if !missing.iter().any(|tool| tool.restart) {
            self.ask = None;
            self.failed = false;
        }
        self.missing = missing;
    }
}

impl GitHub {
    /// Ask Core for the list on an I/O worker, one read at a time, and none
    /// while its service restarts: the read after that follows an outdated one.
    pub(in crate::desktop::views::access) fn read_tools(&mut self, cx: &mut Context<Self>) {
        if self.tools.restarting() {
            return;
        }
        let asked = self.tools.asked;
        if let Some(reading) = self.tools.reading {
            // The tab asks every few seconds; only an outdated read is followed.
            self.tools.again = reading != asked;
            return;
        }
        self.tools.reading = Some(asked);
        let connection = self.connection.clone();
        let work =
            crate::desktop::profile_reads::owned(cx, &self.connection, move || connection.health());
        cx.spawn(async move |this, cx| {
            let health = work.await.unwrap_or(Err(super::Error::Unavailable));
            let _ = this.update(cx, |view, cx| {
                let tools = &mut view.tools;
                tools.reading = None;
                if tools.asked != asked {
                    if std::mem::take(&mut tools.again) {
                        view.read_tools(cx);
                    }
                    return;
                }
                let mut changed = tools.working.take().is_some();
                // One that fails keeps what was there.
                if let Ok(health) = health {
                    let before = (tools.ask, tools.failed);
                    changed |= tools.missing != health.tools_missing;
                    tools.show(health.tools_missing);
                    changed |= before != (tools.ask, tools.failed);
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Restart Core's service, after the person's word where agents run or may
    /// run on this computer.
    fn restart_service(&mut self, cx: &mut Context<Self>) {
        if self.sending || self.tools.working.is_some() {
            return;
        }
        let agreed = self.tools.ask.take().is_some();
        self.tools.working = Some(Working::Restarting);
        self.tools.asked += 1;
        self.tools.failed = false;
        self.tools.copied = false;
        let (client, visit) = (self.tools.client.clone(), self.visit);
        self.send(
            move |connection| {
                let Some(client) = client.or_else(profile_client) else {
                    return (None, Restart::Failed);
                };
                if !agreed {
                    let running = client.agents_running(Some(&connection));
                    if running != Some(0) {
                        return (Some(client), Restart::Ask(running));
                    }
                }
                let restart = match client.restart_service() {
                    true => Restart::Done,
                    false => Restart::Failed,
                };
                (Some(client), restart)
            },
            move |view, (client, restart), _| {
                let same_visit = view.visit == visit;
                let tools = &mut view.tools;
                tools.client = client;
                tools.working = None;
                match restart {
                    // Asked of a tab left since, it is asked no more.
                    Restart::Ask(running) => tools.ask = same_visit.then_some(running),
                    Restart::Done => {
                        tools.working = Some(Working::Checking);
                        // The shared worker can still report a failure from the restart.
                        view.agents
                            .ignore_listings_before(crate::roster::next_read_seq());
                        view.agents.read_now();
                    }
                    Restart::Failed => tools.failed = true,
                }
            },
            cx,
        );
    }

    /// The card, where Core names a tool, or a restart failed: a service that is
    /// down names none.
    pub(super) fn tools_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.tools.missing.is_empty() && !self.tools.failed {
            return None;
        }
        let mut card = ui::group_card();
        for (at, tool) in self.tools.missing.iter().enumerate() {
            card = card.child(self.tool_line(at, tool, cx));
        }
        if let Some(running) = self.tools.ask {
            card = card.child(self.restart_question(running, cx));
        } else if self.tools.failed {
            card = card.child(self.restart_failed(cx));
        }
        Some(section("TOOLS ON THIS COMPUTER", None, card))
    }

    /// Core's words, whole, and the button it asks for: beside them, or below
    /// where the pane is narrow.
    fn tool_line(&self, at: usize, tool: &ToolMissing, cx: &mut Context<Self>) -> Div {
        let t = tokens();
        let stacked = self.stacked();
        let said = inline_error(selection::text(self, &tool.message, cx)).min_w_0();
        let button = (tool.restart && self.tools.ask.is_none())
            .then(|| div().flex().child(self.restart_button(at, cx)));
        part(at == 0)
            .debug_selector(move || format!("access-github-tool-{at}"))
            .flex()
            .map(|el| match stacked {
                true => el
                    .flex_col()
                    .gap(px(t.space.s8))
                    .child(said.w_full())
                    .children(button),
                false => el
                    .items_center()
                    .gap(px(t.space.s16))
                    .child(said.flex_1())
                    .children(button.map(|button| button.flex_shrink_0())),
            })
    }

    fn restart_button(&self, at: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = format!("access-github-tool-restart-{at}");
        let kind = Button::Secondary;
        let ready = !self.sending && self.tools.working.is_none();
        let button = match self.tools.working {
            None => ui::button_if(ready, id.clone(), "Restart the service", kind),
            Some(Working::Restarting) => {
                ui::button_frame(false, id.clone(), kind).child("Restarting the service…")
            }
            Some(Working::Checking) => {
                ui::button_frame(false, id.clone(), kind).child("Checking this computer…")
            }
        };
        button.debug_selector(move || id).when(ready, |el| {
            el.on_click(cx.listener(|view, _, _, cx| view.restart_service(cx)))
        })
    }

    /// What a restart does to the agents that run here, in place of the buttons.
    fn restart_question(&self, running: Option<usize>, cx: &mut Context<Self>) -> Div {
        const NOW: &str = "access-github-tools-restart-now";
        const NOT_NOW: &str = "access-github-tools-not-now";
        part(false)
            .child(selection::text(self, &asks(running), cx))
            .child(
                actions()
                    .child(
                        ui::button_if(!self.sending, NOW, "Restart now", Button::Primary)
                            .debug_selector(|| NOW.into())
                            .on_click(cx.listener(|view, _, _, cx| view.restart_service(cx))),
                    )
                    .child(
                        ui::button(NOT_NOW, "Not now", Button::Secondary)
                            .debug_selector(|| NOT_NOW.into())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.tools.ask = None;
                                cx.notify();
                            })),
                    ),
            )
    }

    /// That it didn't restart, and the command that does it, for the person.
    fn restart_failed(&self, cx: &mut Context<Self>) -> Div {
        const COPY: &str = "access-github-tools-copy";
        let (t, c) = (tokens(), colors());
        // By its whole path: a new terminal may not find it by name.
        let program = self.tools.client.as_ref();
        let program = program.and_then(|client| quote(client.program().to_str()?));
        let command = format!(
            "{} service restart",
            program.as_deref().unwrap_or("agent-interface")
        );
        let label = if self.tools.copied { "Copied" } else { "Copy" };
        part(self.tools.missing.is_empty())
            .child(selection::text(
                self,
                "The service didn't restart. Run this in a terminal:",
                cx,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(c.code)
                            .font_family(t.font.mono.clone())
                            .child(selection::text(self, &command, cx)),
                    )
                    .child(
                        ui::text_action(COPY, label)
                            .debug_selector(|| COPY.into())
                            .on_click(cx.listener(move |view, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                                view.tools.copied = true;
                                cx.notify();
                            })),
                    ),
            )
    }
}

/// A part of the card, set off from the one above by a hairline.
fn part(first: bool) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex_shrink_0()
            .pl(px(t.space.s16))
            .pr(px(t.space.s14))
            .py(px(t.space.s10))
            .text_color(c.text_2)
            .when(!first, |el| {
                el.border_t(px(t.size.hairline)).border_color(c.line)
            }),
        &t.text.meta,
    )
}
