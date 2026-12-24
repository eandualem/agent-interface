//! What a new member of an agent's swarms gets, the last part of its Swarm
//! access. Core tries every tool to say so, which takes seconds, so it is asked
//! only when the person presses the button. The order and the groups come from
//! `SwarmPreflight::rows`; the words and the marks are here.
use super::{Pane, inline_error, line, model};
use crate::desktop::{
    command_requests::core_text,
    components::{self as ui, Button, Tone},
    design::{colors, tokens},
    views::{accounts::runtime_label, listing, selection},
};
use agent_interface_roster::{
    StreamCancel,
    profiles::{
        Error,
        access::{Agent, Failure, SwarmAccess},
        swarm_preflight::{Answer, LocalServers, Row, Standing, Subject, SwarmPreflight, TurnOn},
    },
};
use futures::channel::oneshot;
use gpui::{ClipboardItem, Context, Div, SharedString, Task, div, prelude::*, px};

const CHECK: &str = "access-swarm-check";
/// The least width of what a row is about, enough for a short name: with less
/// beside it, the word at the row's end goes below.
const NAME: f32 = 80.0;

/// The check for one agent: one at a time, and the last answer.
#[derive(Default)]
pub(super) struct Check {
    /// The registration it is for: another under the same name is another
    /// agent.
    registration: Option<String>,
    running: Option<(Asked, Reading)>,
    answer: Option<Answered>,
    /// Why the last one brought no answer.
    error: Option<String>,
}

/// What an answer rests on.
struct Asked {
    setting: SwarmAccess,
    /// The ID of the agent's machine, if known.
    machine: Option<String>,
}

struct Answered {
    asked: Asked,
    /// When it came, by this computer's clock.
    at: f64,
    preflight: SwarmPreflight,
}

/// A read under way, which stops waiting for Core once this is dropped.
struct Reading {
    live: StreamCancel,
    _answer: Task<()>,
}

impl Drop for Reading {
    fn drop(&mut self) {
        self.live.stop();
    }
}

/// Whether both are known and not the same.
fn differ(one: Option<&str>, other: Option<&str>) -> bool {
    one.zip(other).is_some_and(|(one, other)| one != other)
}

fn machine_id(agent: &Agent) -> Option<&str> {
    let machine = agent.machine.as_ref()?;
    Some(machine.id.trim()).filter(|id| !id.is_empty())
}

impl Asked {
    /// Whether `agent` has another setting or another machine since.
    fn outdated(&self, agent: &Agent) -> bool {
        let now = agent.access.swarm_access.as_deref();
        now.is_some_and(|now| now.differs(&self.setting))
            || differ(self.machine.as_deref(), machine_id(agent))
    }
}

impl Check {
    /// Whether one is under way.
    pub(super) fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// How old its answer is said to be.
    pub(super) fn age(&self) -> Option<String> {
        self.answer.as_ref().map(|answer| listing::age(answer.at))
    }
}

/// Run `read` on a thread of its own: it blocks for as long as Core tries the
/// tools, and must not keep a worker that every view shares.
fn apart<T: Send + 'static>(read: impl FnOnce() -> T + Send + 'static) -> oneshot::Receiver<T> {
    let (tell, told) = oneshot::channel();
    // Not started, it drops `tell`, and the caller takes the read as failed.
    let started = std::thread::Builder::new()
        .name("swarm-preflight".into())
        .spawn(move || {
            let _ = tell.send(read());
        });
    if let Err(error) = started {
        tracing::warn!(%error, "Could not start a check of what a swarm member gets");
    }
    told
}

/// Why a check brought no answer.
fn unanswered(failure: Failure) -> String {
    match failure {
        Failure::Refused(refused) => core_text(&refused.message),
        Failure::Connection(Error::Unavailable) => "Agent Interface Core didn't answer.".into(),
        Failure::Connection(Error::Refused(status)) => {
            format!("Agent Interface Core refused the check (HTTP {status}).")
        }
        _ => "This version can't read what Agent Interface Core answered.".into(),
    }
}

/// What `subject` is called in a row that stands so. Ordinary words begin with
/// a capital only as the `first` of the row.
fn called(
    subject: &Subject,
    standing: Standing,
    first: bool,
    machine: &str,
    answer: &SwarmPreflight,
) -> String {
    let missing = matches!(standing, Standing::Missing { .. });
    let name = match subject {
        Subject::Tool(tool) => tool.called(),
        Subject::Folder(folder) => folder.path.as_deref(),
        Subject::Repository(repository) => repository.repo.as_deref(),
        Subject::DevelopmentAccess if !missing => Some("Development Access"),
        _ => None,
    };
    if let Some(name) = name {
        return name.to_owned();
    }
    let mut words = match subject {
        Subject::Start if standing == Standing::Stops => {
            format!("Members can't start on {machine}")
        }
        Subject::Start => "Whether members can start".into(),
        Subject::DevelopmentAccess => format!("Development Access isn't available on {machine}"),
        Subject::Tool(_) => "A tool this version can't read".into(),
        Subject::Tools => "Tools".into(),
        Subject::CleanBrowser(_) => "Clean browser".into(),
        Subject::Folder(_) => "A folder this version can't read".into(),
        Subject::Folders => "Folders".into(),
        Subject::Repository(_) => "A repository this version can't read".into(),
        Subject::Repositories => "Repositories".into(),
        Subject::Internet if missing => "No internet".into(),
        Subject::Internet => "Internet".into(),
        Subject::LocalServers(LocalServers::Machine) => format!("Local servers on {machine}"),
        Subject::LocalServers(LocalServers::Private) => {
            "Only local servers it starts itself".into()
        }
        Subject::LocalServers(LocalServers::None) => "No local servers".into(),
        Subject::LocalServers(LocalServers::Unknown) => "Local servers".into(),
        Subject::TurnOn(turn_on) => to_turn_on(turn_on, answer),
    };
    if !first && let Some(initial) = words.get_mut(..1) {
        initial.make_ascii_lowercase();
    }
    words
}

/// What to turn on, and the tools that run then, by their names for people.
fn to_turn_on(turn_on: &TurnOn, answer: &SwarmPreflight) -> String {
    let what = match &turn_on.what {
        Some(what) => core_text(what),
        None => "something this version can't read".into(),
    };
    let tools: Vec<&str> = turn_on
        .tools
        .iter()
        .map(|name| {
            let mut tried = answer.tools.iter().flatten();
            tried
                .find(|tool| tool.name.as_ref() == Some(name))
                .and_then(|tool| tool.called())
                .unwrap_or(name)
        })
        .collect();
    if tools.is_empty() {
        format!("Turn on {what}")
    } else {
        format!("Turn on {what} to run {}", tools.join(", "))
    }
}

/// The word at a row's end, where neither its subjects nor Core's reason say
/// how it stands or what would change it.
fn word(row: &Row) -> Option<&'static str> {
    match row.standing {
        Standing::Unknown => Some("Not known"),
        Standing::Missing {
            with_development_access: Some(answer),
        } => Some(match answer {
            Answer::Yes => "Runs with Development Access",
            Answer::No => "Nor with Development Access",
            Answer::Unknown => "Not known with Development Access",
        }),
        Standing::Missing { .. } if row.why.is_none() => matches!(
            row.subjects[0],
            Subject::Tool(_)
                | Subject::CleanBrowser(_)
                | Subject::Folder(_)
                | Subject::Repository(_)
        )
        .then_some("Missing"),
        _ => None,
    }
}

/// What is said beside something a member has: a quiet note, and how much it
/// may do there.
fn beside<'a>(subject: &Subject<'a>) -> (Option<&'a str>, Option<&'a str>) {
    // What the card above sets needs no note.
    let given_by = |from: &'a Option<String>| match from.as_deref() {
        Some("swarm") => Some("the swarm's own"),
        Some("machine") => Some("from the machine"),
        Some("swarm_access") => None,
        other => other,
    };
    match *subject {
        Subject::CleanBrowser(browser) => (
            match browser.localhost {
                Answer::Yes => None,
                Answer::No => Some("can't open pages from local servers"),
                Answer::Unknown => Some("local servers: not known"),
            },
            None,
        ),
        Subject::Folder(folder) => (
            given_by(&folder.from),
            folder.access.as_deref().map(|access| match access {
                "read" => "Read-only",
                "write" => "Write",
                other => other,
            }),
        ),
        Subject::Repository(repository) => (
            given_by(&repository.from),
            repository.access.as_deref().map(|access| match access {
                "read" => "Read",
                "read_issues" => "Read + issues",
                "write" => "Write",
                other => other,
            }),
        ),
        _ => (None, None),
    }
}

impl Pane {
    /// Forget the checks of an agent that is another one by now, and end those
    /// under way whose answer would be out of date. Every change that does so
    /// draws the pane, which begins with this.
    pub(super) fn settle_swarm_checks(&mut self) {
        let Some(model) = &self.model else { return };
        self.swarm_checks.retain(|name, check| {
            let Some(agent) = model.agent(name) else {
                return true;
            };
            let ends = |(asked, _): &(Asked, Reading)| asked.outdated(agent);
            if check.running.as_ref().is_some_and(ends) {
                check.running = None;
            }
            !differ(
                check.registration.as_deref(),
                agent.registration_id.as_deref(),
            )
        });
    }

    /// Have Core try what a member of a swarm that `name` starts now would get.
    fn check_swarm(&mut self, name: &str, cx: &mut Context<Self>) {
        self.settle_swarm_checks();
        let Some(agent) = self.model.as_ref().and_then(|model| model.agent(name)) else {
            return;
        };
        let Some(setting) = agent.access.swarm_access.as_deref() else {
            return;
        };
        let asked = Asked {
            setting: setting.clone(),
            machine: machine_id(agent).map(str::to_owned),
        };
        let check = self.swarm_checks.entry(name.to_owned()).or_default();
        if check.is_running() {
            return;
        }
        check.registration = agent.registration_id.clone();
        check.error = None;
        let live = StreamCancel::new();
        let read = {
            let (connection, live) = (self.connection.clone(), live.clone());
            let name = name.to_owned();
            apart(move || connection.swarm_preflight(&name, &|| live.is_live()))
        };
        let name = name.to_owned();
        let answer = cx.spawn(async move |this, cx| {
            let read = read
                .await
                .unwrap_or(Err(Failure::Connection(Error::Unavailable)));
            let _ = this.update(cx, |pane, cx| pane.swarm_checked(&name, read, cx));
        });
        check.running = Some((
            asked,
            Reading {
                live,
                _answer: answer,
            },
        ));
        cx.notify();
    }

    /// Keep what a check brought. One that failed leaves the answer before it.
    fn swarm_checked(
        &mut self,
        name: &str,
        read: Result<SwarmPreflight, Failure>,
        cx: &mut Context<Self>,
    ) {
        let Some(check) = self.swarm_checks.get_mut(name) else {
            return;
        };
        let Some((asked, _)) = check.running.take() else {
            return;
        };
        match read {
            Ok(preflight) => {
                check.answer = Some(Answered {
                    asked,
                    at: agent_interface_roster::views::now() as f64,
                    preflight,
                });
            }
            Err(failure) => check.error = Some(unanswered(failure)),
        }
        // Kept while hidden and drawn on show.
        if self.visible.get() {
            cx.notify();
        }
    }

    /// What a new member of `agent`'s swarms gets: the button that asks, and
    /// the last answer. None from a Core that doesn't say.
    pub(super) fn swarm_check(&self, agent: &Agent, cx: &Context<Self>) -> Option<Div> {
        if !self.connection.swarm_preflight_listed() {
            return None;
        }
        let (t, c) = (tokens(), colors());
        let check = self.swarm_checks.get(&agent.name);
        let answer = check.and_then(|check| check.answer.as_ref());
        let outdated = answer.is_some_and(|answer| answer.asked.outdated(agent));
        let quiet = || ui::text(div().text_color(c.muted), &t.text.meta);

        // The title and what can be done, and nothing else. With too little room
        // for both, the second goes below and stays at the right.
        let head = line(false).pr(px(t.space.s12)).child(
            div()
                .flex_shrink_0()
                .text_color(c.text)
                .child("What a new member gets"),
        );
        let head = if check.is_some_and(Check::is_running) {
            head.child(
                quiet()
                    .ml_auto()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s6))
                    .child(ui::spinner("access-swarm-checking", c.muted))
                    .child(selection::text(self, "Trying each tool…", cx)),
            )
        } else {
            let button = if answer.is_some() {
                ui::text_action(CHECK, "Check again")
            } else {
                ui::button(CHECK, "Check", Button::Secondary).h(px(t.size.icon_button))
            };
            let name = agent.name.clone();
            head.child(
                button
                    .ml_auto()
                    .debug_selector(|| CHECK.to_owned())
                    .on_click(cx.listener(move |pane, _, _, cx| pane.check_swarm(&name, cx))),
            )
        };

        // What it was checked for and when. Not dimmed with the answer, as it says
        // why that is, and selected with it.
        let checked_for = answer.map(|answer| {
            let of = &answer.preflight;
            let machine =
                model::machine_label(of.machine.id.as_deref(), of.machine.name.as_deref(), None);
            let when = if outdated {
                "Before the last change".to_owned()
            } else {
                listing::age(answer.at)
            };
            let words = match of.runtime.as_deref() {
                Some(runtime) => format!("{} by default · {when}", runtime_label(runtime)),
                None => when,
            };
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_x(px(t.space.s8))
                .gap_y(px(t.space.s2))
                .px(px(t.space.s12))
                .pb(px(t.space.s4))
                .children(machine.map(|machine| {
                    let name = selection::text(self, &machine, cx)
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis();
                    ui::machine_chip(name).max_w_full()
                }))
                .child(
                    quiet()
                        .min_w_0()
                        .max_w_full()
                        .whitespace_normal()
                        .child(selection::text(self, &words, cx)),
                )
        });
        let error = check.and_then(|check| check.error.as_deref());
        let error = error.map(|message| {
            inline_error(selection::text(self, message, cx))
                .px(px(t.space.s12))
                .py(px(t.space.s8))
        });
        let rows = answer.map(|answer| {
            let rows = answer.preflight.rows();
            let rows = rows.iter().enumerate();
            div()
                .flex()
                .flex_shrink_0()
                .flex_col()
                .when(outdated, |el| el.opacity(c.pane_dim))
                .children(rows.map(|(at, row)| self.checked_row(at, row, &answer.preflight, cx)))
        });
        Some(
            div()
                .flex()
                .flex_shrink_0()
                .flex_col()
                .child(head)
                .children(checked_for)
                .children(error)
                .children(rows),
        )
    }

    /// The row at `at` of an answer: its mark, what it is about, a word on how
    /// it stands, and Core's reason below.
    fn checked_row(
        &self,
        at: usize,
        row: &Row,
        answer: &SwarmPreflight,
        cx: &Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        let quiet = || ui::text(div().text_color(c.muted), &t.text.meta);
        let (mark, tint, color) = match (row.standing, row.subjects[0]) {
            (_, Subject::TurnOn(_)) => ("info", c.muted, c.text),
            (Standing::Stops, _) => ("triangle-alert", c.attention_text, c.attention_text),
            (Standing::Missing { .. }, _) => ("x", c.attention_text, c.text),
            (Standing::Unknown, _) => ("circle-help", c.muted, c.text),
            (Standing::Has, _) => ("check", c.muted, c.text),
        };
        let machine = &answer.machine;
        let machine = model::machine_label(machine.id.as_deref(), machine.name.as_deref(), None);
        let machine = machine.as_deref().unwrap_or("its machine");

        let last = row.subjects.len() - 1;
        let subjects = row.subjects.iter().enumerate().map(|(index, subject)| {
            let mut words = called(subject, row.standing, index == 0, machine, answer);
            let (mono, version) = match subject {
                Subject::Folder(folder) => (folder.path.is_some(), None),
                Subject::Repository(repository) => (repository.repo.is_some(), None),
                Subject::Tool(tool) => (false, tool.version.as_deref()),
                _ => (false, None),
            };
            if index < last {
                words.push(',');
            }
            let style = if mono { &t.text.status } else { &t.text.row };
            ui::text(div(), style)
                .id(SharedString::from(format!("access-swarm-got-{at}-{index}")))
                .min_w_0()
                .max_w_full()
                .whitespace_normal()
                .when(mono, |el| el.font_family(t.font.mono.clone()))
                .child(selection::text(self, &words, cx))
                .when_some(version.map(core_text), |el, version| {
                    let version = SharedString::from(version);
                    el.tooltip(move |_, cx| cx.new(|_| ui::Tip::new(version.clone())).into())
                })
        });
        let (note, end) = if row.standing == Standing::Has {
            let (note, level) = beside(&row.subjects[0]);
            (note, level.map(|level| (level, Tone::Quiet)))
        } else {
            let helps = row.standing
                == Standing::Missing {
                    with_development_access: Some(Answer::Yes),
                };
            let tone = if helps { Tone::Tag } else { Tone::Quiet };
            (None, word(row).map(|word| (word, tone)))
        };
        // What it is about wraps in the width its last word leaves, so that word
        // stands at the right of the first line, however long the rest is. Where
        // it leaves less than a short name needs, it goes below, at the right too.
        let head = div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap_x(px(t.space.s10))
            .gap_y(px(t.space.s2))
            .child(
                div()
                    .flex_1()
                    .min_w(px(NAME))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(t.space.s10))
                    .gap_y(px(t.space.s2))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .min_w_0()
                            .max_w_full()
                            .gap_x(px(t.space.s4))
                            .text_color(color)
                            .children(subjects),
                    )
                    .children(note.map(|note| {
                        quiet()
                            .min_w_0()
                            .max_w_full()
                            .whitespace_normal()
                            .child(selection::text(self, note, cx))
                    })),
            )
            // Selected with the row, so a copy of it says how it stands too.
            .children(end.map(|(word, tone)| {
                ui::tag_with(selection::text(self, word, cx), tone)
                    .ml_auto()
                    .min_w_0()
                    .max_w_full()
                    .whitespace_normal()
            }));

        let command = match row.subjects[0] {
            Subject::TurnOn(turn_on) => turn_on.command.as_deref(),
            _ => None,
        };
        let command = command.map(|command| {
            let copied = command.to_owned();
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(t.space.s8))
                .child(
                    quiet()
                        .min_w_0()
                        .max_w_full()
                        .whitespace_normal()
                        .font_family(t.font.mono.clone())
                        .child(selection::text(self, &core_text(command), cx)),
                )
                .child(
                    ui::icon_label_button(
                        SharedString::from(format!("access-swarm-copy-{at}")),
                        "copy",
                        "Copy",
                        Button::Secondary,
                    )
                    .h(px(t.size.icon_button))
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                    }),
                )
        });
        let why = row.why.map(|why| {
            quiet()
                .whitespace_normal()
                .child(selection::text(self, &core_text(why), cx))
        });
        div()
            .flex()
            .flex_shrink_0()
            .items_start()
            .gap(px(t.space.s10))
            .px(px(t.space.s12))
            .py(px(t.space.s4))
            .child(ui::icon(mark, t.size.icon, tint).mt(px(t.space.s2)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s2))
                    .child(head)
                    .children(command)
                    .children(why),
            )
    }
}
