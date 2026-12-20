//! The owner's command requests, shared across windows on one verified connection.
use super::{
    components as ui,
    connections::{shared_entity, sleep_backoff},
    design::{colors, tokens},
};
use agent_interface_roster::profiles::{
    Connection, ConnectionKey, Error,
    commands::{
        Approval, Change, Command, Failure, Request, RequestState, Run, RunFilter, RunState,
    },
};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    App, Context, Div, Entity, Global, SharedString, Task, WeakEntity, div, prelude::*, px,
};
use std::{collections::HashMap, sync::Arc, time::Duration};

const READ_AGAIN: Duration = Duration::from_secs(5);
const CHECKING: &str = "We don't know whether Core received your answer. Checking again.";

#[derive(Default)]
struct Sources(HashMap<ConnectionKey, WeakEntity<CommandRequests>>);
impl Global for Sources {}

enum Note {
    Sending,
    Checking(String),
    Retry(String),
    Ended(String),
}

pub(super) struct CommandRequests {
    open: Vec<Option<Arc<Request>>>,
    notes: HashMap<String, Note>,
    pub current: Option<bool>,
    service: Connection,
    alive: agent_interface_roster::StreamCancel,
    reading: bool,
    dirty: bool,
    answered: u64,
    _events: Task<()>,
    retry: Option<Task<()>>,
}

// Access follows run invalidations without opening a second command stream.
impl gpui::EventEmitter<Change> for CommandRequests {}

impl Drop for CommandRequests {
    fn drop(&mut self) {
        self.alive.stop();
    }
}

impl CommandRequests {
    pub fn shared(connection: &Connection, cx: &mut App) -> Entity<Self> {
        shared_entity::<Sources, Self>(
            connection.connection_key(),
            |s| &s.0,
            |s| &mut s.0,
            |cx| Self::new(connection.clone(), cx),
            cx,
        )
    }

    fn new(service: Connection, cx: &mut Context<Self>) -> Self {
        let alive = agent_interface_roster::StreamCancel::new();
        let running = alive.clone();
        let c = service.clone();
        let (tx, mut rx) = mpsc::unbounded();
        let started = std::thread::Builder::new()
            .name("command-requests".into())
            .spawn(move || {
                let mut wait = 12;
                while running.is_live() {
                    let mut opened = false;
                    let watched = c.watch_commands(&running, &mut |event| {
                        opened = true;
                        let _ = tx.unbounded_send(event);
                    });
                    if !running.is_live() || watched == Err(Error::Unsupported) {
                        break;
                    }
                    let refused = watched.is_err_and(|e| e != Error::Unavailable);
                    if !refused || opened {
                        wait = 12;
                    }
                    if !sleep_backoff(&running, &mut wait, refused, 240) {
                        break;
                    }
                    let _ = tx.unbounded_send(Change::Read);
                }
            });
        let events = cx.spawn(async move |this, cx| {
            while let Some(change) = rx.next().await {
                if this
                    .update(cx, |requests, cx| {
                        if !matches!(change, Change::Runs(_)) {
                            requests.refresh(cx);
                        }
                        cx.emit(change);
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        let mut requests = Self {
            service,
            alive,
            open: Vec::new(),
            notes: HashMap::new(),
            current: None,
            answered: 0,
            reading: false,
            dirty: false,
            retry: None,
            _events: events,
        };
        requests.refresh(cx);
        if started.is_err() {
            requests.retry(cx);
        }
        requests
    }

    pub fn count(&self) -> usize {
        self.open
            .iter()
            .flatten()
            .filter(|r| r.state == RequestState::Pending)
            .count()
    }

    fn retry(&mut self, cx: &mut Context<Self>) {
        self.retry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(READ_AGAIN).await;
            let _ = this.update(cx, |requests, cx| requests.refresh(cx));
        }));
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            self.dirty = true;
            return;
        }
        self.retry = None;
        self.reading = true;
        let answered = self.answered;
        let checking: Vec<_> = self
            .notes
            .iter()
            .filter_map(|(id, note)| match note {
                Note::Checking(agent) => Some((id.clone(), agent.clone())),
                _ => None,
            })
            .collect();
        let service = self.service.clone();
        let read = cx.background_executor().spawn(async move {
            let mut open = match service.command_requests() {
                Ok(open) => open,
                Err(error) if inaccessible(&error) => {
                    let results = checking
                        .into_iter()
                        .map(|(id, agent)| (id, Ok(Note::Ended(unconfirmed(&agent)))))
                        .collect();
                    return Ok((Vec::new(), results));
                }
                Err(error) => return Err(error),
            };
            open.sort_by_cached_key(|r| {
                r.as_ref()
                    .and_then(|r| chrono::DateTime::parse_from_rfc3339(&r.created_at).ok())
            });
            let results = checking
                .into_iter()
                .map(|(id, agent)| {
                    let result = if open
                        .iter()
                        .flatten()
                        .any(|r| r.id == id && r.state == RequestState::Pending)
                    {
                        Ok(Note::Retry(
                            "Core still shows this request as open. You can answer it again."
                                .into(),
                        ))
                    } else {
                        recover(&service, &id, &agent).map(Note::Ended)
                    };
                    (id, result)
                })
                .collect::<Vec<_>>();
            Ok::<_, Error>((open, results))
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |requests, cx| {
                requests.reading = false;
                if requests.answered != answered {
                    // Reads started before an answer settled cannot reopen its card.
                    requests.dirty = true;
                } else if let Ok((open, results)) = result {
                    requests.current = Some(true);
                    for (id, result) in results {
                        if let Ok(note) = result {
                            requests.notes.insert(id, note);
                        } else {
                            requests.retry(cx);
                        }
                    }
                    requests.notes.retain(|id, note| match note {
                        Note::Retry(_) => open.iter().flatten().any(|r| &r.id == id),
                        Note::Ended(text) if text.is_empty() => {
                            open.iter().flatten().any(|r| &r.id == id)
                        }
                        _ => true,
                    });
                    requests.open = open
                        .into_iter()
                        .filter(|r| {
                            r.as_ref().is_none_or(|r| {
                                !matches!(requests.notes.get(&r.id), Some(Note::Ended(_)))
                            })
                        })
                        .map(|r| r.map(Arc::new))
                        .collect();
                    cx.notify();
                } else {
                    requests.current = Some(false);
                    requests.retry(cx);
                    cx.notify();
                }
                if std::mem::take(&mut requests.dirty) {
                    requests.refresh(cx);
                }
            });
        })
        .detach();
    }

    fn inline_note(&self, id: &str) -> Option<&str> {
        match self.notes.get(id)? {
            Note::Retry(text) => Some(text),
            Note::Sending => Some("Sending your answer…"),
            Note::Checking(_) => Some(CHECKING),
            Note::Ended(_) => None,
        }
    }

    fn enabled(&self, request: &Request) -> bool {
        self.current == Some(true)
            && request.state == RequestState::Pending
            && matches!(self.notes.get(&request.id), None | Some(Note::Retry(_)))
            && self.open.iter().flatten().any(|r| **r == *request)
    }

    fn answer(&mut self, request: &Request, approval: Option<Approval>, cx: &mut Context<Self>) {
        if !self.enabled(request) {
            return;
        }
        let id = request.id.clone();
        let agent = request.agent.clone();
        self.notes.insert(id.clone(), Note::Sending);
        cx.notify();
        let service = self.service.clone();
        let key = id.clone();
        let sent = cx.background_executor().spawn(async move {
            match approval {
                Some(a) => service.approve_command(&key, &a).map(drop),
                None => service.deny_command(&key),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = sent.await;
            let _ = this.update(cx, |requests, cx| {
                requests.answered += 1;
                let note = match result {
                    Ok(()) => Note::Ended(String::new()),
                    Err(Failure::Closed(message)) => Note::Ended(core_text(&message)),
                    Err(Failure::Refused(_, message)) => Note::Retry(core_text(&message)),
                    Err(Failure::Unconfirmed) => Note::Checking(agent.clone()),
                };
                if matches!(note, Note::Ended(_)) {
                    requests
                        .open
                        .retain(|r| r.as_ref().is_none_or(|r| r.id != id));
                }
                requests.notes.insert(id, note);
                cx.emit(Change::Runs(agent));
                cx.notify();
                requests.refresh(cx);
            });
        })
        .detach();
    }
}

fn inaccessible(error: &Error) -> bool {
    matches!(error, Error::Unsupported | Error::Refused(403 | 404))
}

fn unconfirmed(agent: &str) -> String {
    format!("Couldn't confirm your answer for {}.", token(agent))
}

// A missing request alone proves neither approval nor denial.
fn recover(service: &Connection, id: &str, agent: &str) -> Result<String, Error> {
    let page = match service.command_runs(RunFilter::Request(id), None, 50) {
        Ok(page) => page,
        Err(error) if inaccessible(&error) => return Ok(unconfirmed(agent)),
        Err(error) => return Err(error),
    };
    let runs: Vec<_> = page
        .items
        .iter()
        .flatten()
        .filter(|r| r.agent == agent)
        .map(|run| format!("{} · {}", token(&run.executable_realpath), run_status(run)))
        .collect();
    let name = token(agent);
    if runs.is_empty() {
        Ok(format!(
            "This request is no longer open. Check Approved commands for {name}."
        ))
    } else {
        Ok(format!(
            "Approved for {name}. Runs when checked:\n{}\nSee Approved commands for {name}.",
            runs.join("\n")
        ))
    }
}

pub(super) fn run_status(run: &Run) -> String {
    match run.state {
        RunState::Running => "Running".into(),
        RunState::Exited => match run.exit_code {
            Some(0) => "Exited with code 0".into(),
            Some(code) => format!("Failed with exit code {code}"),
            None => "Exited, code unknown".into(),
        },
        RunState::Cancelled => "Cancelled".into(),
        RunState::TimedOut => "Timed out".into(),
        RunState::NotStarted => "Not started".into(),
        RunState::Unknown => "Status unknown".into(),
    }
}

/// Standalone messages retain Core's punctuation.
pub(super) fn core_text(value: &str) -> String {
    escape(value, false)
}

/// A quoted value must distinguish literal escapes and delimiters too.
fn visible(value: &str) -> String {
    escape(value, true)
}

fn escape(value: &str, quoted: bool) -> String {
    use unicode_bidi::{BidiClass, bidi_class};
    use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};
    let mut text = String::new();
    for ch in value.chars() {
        match ch {
            '"' if quoted => text.push_str("\\\""),
            '\\' if quoted => text.push_str("\\\\"),
            ' ' => text.push(' '),
            '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}' | '\u{2800}' => {
                text.extend(ch.escape_unicode())
            }
            // Ordinary RTL text can reorder arguments or path components
            // across the punctuation between them, even without controls.
            _ if matches!(bidi_class(ch), BidiClass::R | BidiClass::AL | BidiClass::AN) => {
                text.extend(ch.escape_unicode())
            }
            _ if matches!(
                ch.general_category_group(),
                GeneralCategoryGroup::Other
                    | GeneralCategoryGroup::Mark
                    | GeneralCategoryGroup::Separator
            ) =>
            {
                text.extend(ch.escape_unicode())
            }
            _ => text.push(ch),
        }
    }
    text
}

pub(super) fn arguments(argv: &[String]) -> String {
    let quoted: Vec<_> = argv
        .iter()
        .map(|arg| format!("\"{}\"", visible(arg)))
        .collect();
    format!("[{}]", quoted.join(", "))
}

/// Only simple tokens are safe without quotes in a sentence on a button.
pub(super) fn token(word: &str) -> String {
    if !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_./+".contains(&b))
    {
        word.to_owned()
    } else {
        format!("\"{}\"", visible(word))
    }
}

fn tool(command: &Command, commands: &[Command]) -> String {
    fn basename(c: &Command) -> &str {
        c.executable.rsplit('/').next().unwrap_or_default()
    }
    let name = basename(command);
    if Some(name) != command.executable_realpath.rsplit('/').next()
        || commands.iter().any(|other| {
            other.executable_realpath != command.executable_realpath && basename(other) == name
        })
    {
        format!(
            "{} ({})",
            token(&command.executable),
            token(&command.executable_realpath)
        )
    } else {
        token(&command.executable)
    }
}

struct Choice {
    label: String,
    detail: String,
    approval: Option<Approval>,
}

fn machine(request: &Request) -> String {
    let id = token(&request.machine);
    match request
        .machine_name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        Some(name) => format!("{} ({id})", token(name)),
        None => id,
    }
}

fn choices(request: &Request) -> Vec<Choice> {
    if request.state != RequestState::Pending || request.commands.is_empty() {
        return Vec::new();
    }
    let mut choices = vec![
        Choice {
            label: "Deny".into(),
            detail: String::new(),
            approval: None,
        },
        Choice {
            label: "Run once".into(),
            detail: "Runs all commands in order and stops at the first failure.".into(),
            approval: Some(Approval::Once),
        },
    ];
    let commands = &request.commands;
    let scope = format!(
        "Until revoked, only for {} on {} in {}.",
        token(&request.agent),
        machine(request),
        token(&request.working_directory)
    );
    let boundaries: Vec<_> = commands
        .iter()
        .map(|cmd| {
            std::iter::once(tool(cmd, commands))
                .chain(cmd.subcommand.iter().map(|s| token(s)))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    if commands
        .iter()
        .all(|c| !c.subcommand.is_empty() && c.subcommand.iter().all(|s| !s.trim().is_empty()))
    {
        choices.push(Choice {
            label: "Allow these commands".into(),
            detail: format!(
                "{scope} Any arguments are allowed after {}.",
                boundaries.join(", ")
            ),
            approval: Some(Approval::CommandSet),
        });
    }
    for (i, cmd) in commands.iter().enumerate() {
        let same = |c: &Command| c.executable_realpath == cmd.executable_realpath;
        if commands[..i].iter().any(same)
            || commands.iter().any(|c| same(c) && !c.tool_family_allowed)
        {
            continue;
        }
        let (indices, rest): (Vec<_>, Vec<_>) =
            (0..commands.len()).partition(|&n| same(&commands[n]));
        let mut label = format!("Allow any {} command", tool(cmd, commands));
        if !rest.is_empty() {
            let once: Vec<_> = rest.iter().map(|&n| boundaries[n].as_str()).collect();
            label.push_str(&format!(", and run {} once", once.join(", ")));
        }
        choices.push(Choice {
            label,
            detail: format!(
                "{scope} Any subcommand and arguments are allowed for {}.",
                token(&cmd.executable_realpath)
            ),
            approval: Some(Approval::ToolFamily {
                commands: indices,
                run_remaining_once: !rest.is_empty(),
            }),
        });
    }
    choices
}

pub(super) fn line(text: String) -> Div {
    ui::text(
        div()
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .whitespace_normal()
            .text_color(colors().text),
        &tokens().text.row,
    )
    .child(text)
}

fn description(request: &Request) -> Vec<String> {
    let (name, machine) = (token(&request.agent), machine(request));
    let mut lines = vec![
        format!("{name} asks to run commands on {machine}"),
        format!(
            "Runs outside {name}'s sandbox with the sign-ins on {machine}. The output goes back to {name}."
        ),
        format!("Folder  {}", token(&request.working_directory)),
        format!("From {name}, unverified by Core"),
        format!("Task  \"{}\"", visible(&request.task)),
        format!(
            "Intended sign-in  \"{}\"",
            visible(&request.intended_sign_in)
        ),
        format!("Stated target  \"{}\"", visible(&request.stated_target)),
    ];
    for (i, cmd) in request.commands.iter().enumerate() {
        lines.push(format!(
            "{}. {}  {}",
            i + 1,
            token(&cmd.executable),
            arguments(&cmd.argv)
        ));
        lines.push(format!(
            "Resolved path  {}",
            token(&cmd.executable_realpath)
        ));
        if cmd.runs_workspace_code_notice {
            lines.push("This tool may also run code from the agent's folder.".into());
        }
    }
    lines
}

fn card(entity: &Entity<CommandRequests>, request: &Arc<Request>, cx: &App) -> Div {
    let source = entity.read(cx);
    let enabled = source.enabled(request);
    let t = tokens();
    let mut card = ui::info_card().children(description(request).into_iter().map(line));
    if let Some(note) = source.inline_note(&request.id) {
        card = card.child(line(note.into()));
    }
    if request.state != RequestState::Pending {
        return card.child(line("This request isn’t pending.".into()));
    }
    for (index, choice) in choices(request).into_iter().enumerate() {
        let entity = entity.clone();
        let snapshot = request.clone();
        let mut group = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .min_w_0()
            .gap(px(t.space.s4))
            .border_t(px(t.size.hairline))
            .border_color(colors().line)
            .pt(px(t.space.s10));
        if !choice.detail.is_empty() {
            group = group.child(line(choice.detail));
        }
        let button = ui::button_frame(
            SharedString::from(format!("command-{}-{index}", request.id)),
            ui::Button::Secondary,
        )
        .h_auto()
        .min_h(px(t.size.button))
        .py(px(t.space.s6))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .child(choice.label),
        );
        let button = if enabled {
            button.on_click(move |_, _, cx| {
                entity.update(cx, |source, cx| {
                    source.answer(&snapshot, choice.approval.clone(), cx)
                });
            })
        } else {
            button.opacity(colors().pane_dim).cursor_default()
        };
        card = card.child(group.child(button));
    }
    card
}

pub(super) fn cards(entity: &Entity<CommandRequests>, cx: &App) -> Vec<Div> {
    let source = entity.read(cx);
    let mut cards: Vec<_> = source
        .open
        .iter()
        .map(|item| match item {
            Some(request) => card(entity, request, cx),
            None => {
                ui::info_card().child(line("This version can’t show all of this request.".into()))
            }
        })
        .collect();
    for (id, note) in &source.notes {
        match note {
            Note::Checking(name) if !source.open.iter().flatten().any(|r| &r.id == id) => {
                cards.push(ui::info_card().child(line(format!("{} · {CHECKING}", token(name)))))
            }
            Note::Ended(text) if !text.is_empty() => {
                let entity = entity.clone();
                let id = id.clone();
                let dismiss = ui::button(
                    SharedString::from(format!("command-result-{id}")),
                    "Dismiss",
                    ui::Button::Quiet,
                )
                .on_click(move |_, _, cx| {
                    entity.update(cx, |requests, cx| {
                        // Keep suppressing a stale open list until it reflects closure.
                        requests
                            .notes
                            .insert(id.clone(), Note::Ended(String::new()));
                        cx.notify();
                        requests.refresh(cx);
                    });
                });
                cards.push(ui::info_card().child(line(text.clone())).child(dismiss));
            }
            _ => {}
        }
    }
    cards
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tests::{FakeCore, FakeReply};
    use gpui::TestAppContext;
    use serde_json::{Value, json};
    use std::time::Instant;

    const OPEN: &str = "/api/command-requests?state=open";
    const REQUESTS: &str =
        include_str!("../../../roster/src/profiles/commands/fixtures/command-requests.json");
    const RUNS: &str =
        include_str!("../../../roster/src/profiles/commands/fixtures/command-runs.json");

    fn request() -> Request {
        let list: Value = serde_json::from_str(REQUESTS).unwrap();
        serde_json::from_value(list["items"][0].clone()).unwrap()
    }

    #[test]
    fn standing_choices_cover_whole_families_and_name_the_remaining_commands() {
        let mut r = request();
        r.commands.push(r.commands[1].clone());
        let offered = choices(&r);
        assert_eq!(offered.len(), 4);
        assert_eq!(offered[2].approval, Some(Approval::CommandSet));
        assert!(offered[2].detail.contains("git push, heroku releases"));
        assert_eq!(
            offered[3].label,
            "Allow any heroku command, and run git push once"
        );
        assert_eq!(
            offered[3].approval,
            Some(Approval::ToolFamily {
                commands: vec![1, 2],
                run_remaining_once: true,
            })
        );
        r.commands[2].tool_family_allowed = false;
        r.commands[0].subcommand.clear();
        assert_eq!(choices(&r).len(), 2);
        r.commands.remove(0);
        r.commands[1].tool_family_allowed = true;
        let offered = choices(&r);
        assert_eq!(
            serde_json::to_value(offered[3].approval.as_ref().unwrap()).unwrap(),
            json!({"scope":"tool_family", "commands":[0,1]})
        );
        r.commands[0].executable_realpath = "/bin/heroku".into();
        let offered = choices(&r);
        assert!(offered[3].label.contains("/bin/heroku"));
        assert!(offered[4].label.contains("/opt/heroku/9.1.0/bin/heroku"));
        r.state = RequestState::Unknown;
        assert!(choices(&r).is_empty());
    }

    #[test]
    fn card_keeps_every_argument_and_escapes_untrusted_text_including_choices() {
        let mut r = request();
        let hostile = "x\u{202e}\u{200b}\u{fe0f}\n\\\"";
        r.task = hostile.into();
        r.working_directory = "/srv/\u{0627}/\u{0661}".into();
        r.commands[1].executable = hostile.into();
        r.commands[1].executable_realpath = "/srv/\u{05d0}/\u{05d1}".into();
        r.commands[1].argv = vec![
            "a b".into(),
            "a".into(),
            "b".into(),
            "".into(),
            "\u{05d0}".into(),
            "\u{05d1}".into(),
            "\u{0627}\u{0661}".into(),
            "café".into(),
            hostile.into(),
        ];
        let lines = description(&r).join("\n");
        let escaped = r#"x\u{202e}\u{200b}\u{fe0f}\u{a}\\\""#;
        assert!(lines.contains(r#"["a b", "a", "b", "", "#));
        assert!(lines.contains(r#""\u{5d0}", "\u{5d1}", "\u{627}\u{661}", "café""#));
        let path = r"/srv/\u{5d0}/\u{5d1}";
        assert!(lines.contains(path));
        let folder = r"/srv/\u{627}/\u{661}";
        assert!(lines.contains(folder));
        assert_eq!(core_text(&r.working_directory), folder);
        assert_eq!(lines.matches(escaped).count(), 3);
        assert!(lines.contains("This tool may also run code from the agent's folder."));
        assert!(!lines.contains('\u{202e}'));
        let offered = choices(&r);
        assert!(offered[2].detail.contains(escaped));
        assert!(offered[2].detail.contains(folder));
        assert!(offered[3].label.contains(escaped));
        assert!(offered[3].label.contains(path));
    }

    fn wait(
        cx: &mut TestAppContext,
        source: &Entity<CommandRequests>,
        ready: impl Fn(&CommandRequests) -> bool,
    ) {
        let start = Instant::now();
        loop {
            cx.run_until_parked();
            if source.read_with(cx, |r, _| !r.reading && ready(r)) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
    }

    #[gpui::test]
    fn forbidden_request_list_clears_previous_cards_without_retrying(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let core = FakeCore::start("command-forbidden");
        core.route("GET", OPEN, FakeReply::raw(200, REQUESTS));
        let source = cx.update(|cx| CommandRequests::shared(&core.connection(), cx));
        wait(cx, &source, |s| s.count() == 1);
        core.route("GET", OPEN, FakeReply::raw(403, ""));
        source.update(cx, |s, cx| s.refresh(cx));
        wait(cx, &source, |_| true);
        source.read_with(cx, |s, _| {
            assert_eq!(s.current, Some(true));
            assert!(s.open.is_empty() && s.retry.is_none());
        });
    }

    #[gpui::test]
    fn lost_denial_checks_only_its_request_until_runs_are_inaccessible(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        for status in [403, 404] {
            let core = FakeCore::start("command-denial");
            let mut list: Value = serde_json::from_str(REQUESTS).unwrap();
            let mut other = list["items"][0].clone();
            other["id"] = json!("second");
            let sibling: Request = serde_json::from_value(other.clone()).unwrap();
            list["items"].as_array_mut().unwrap().push(other.clone());
            core.route("GET", OPEN, FakeReply::ok(&list));
            let source = cx.update(|cx| CommandRequests::shared(&core.connection(), cx));
            let r = request();
            wait(cx, &source, |s| s.count() == 2);

            let deny = format!("/api/command-requests/{}", r.id);
            let runs = format!("/api/command-runs?request_id={}", r.id);
            core.route("DELETE", &deny, FakeReply::raw(503, ""));
            list["items"][0]["state"] = json!("approved");
            core.route("GET", OPEN, FakeReply::ok(list));
            core.route_prefix("GET", &runs, FakeReply::raw(503, ""));
            source.update(cx, |s, cx| s.answer(&r, None, cx));
            wait(cx, &source, |s| s.retry.is_some());
            source.read_with(cx, |s, _| {
                assert_eq!(s.inline_note(&r.id), Some(CHECKING));
                assert!(s.inline_note(&sibling.id).is_none() && s.enabled(&sibling));
            });
            assert_eq!(cx.update(|cx| cards(&source, cx).len()), 2);

            // The checking notice moves off the card only when the request leaves.
            core.route("GET", OPEN, FakeReply::ok(json!({"items": [other]})));
            cx.executor().advance_clock(READ_AGAIN);
            wait(cx, &source, |s| s.open.len() == 1 && s.retry.is_some());
            assert_eq!(cx.update(|cx| cards(&source, cx).len()), 2);

            core.route_prefix("GET", &runs, FakeReply::raw(status, ""));
            cx.executor().advance_clock(READ_AGAIN);
            wait(cx, &source, |_| true);
            source.read_with(cx, |s, _| {
                assert!(matches!(s.notes.get(&r.id), Some(Note::Ended(text))
                    if text.contains("Couldn't confirm")));
                assert!(s.retry.is_none() && s.enabled(&sibling));
            });
            let cursor = core.request_cursor();
            cx.executor().advance_clock(READ_AGAIN);
            cx.run_until_parked();
            assert_eq!(core.request_cursor(), cursor);
            assert_eq!(
                core.requests()
                    .iter()
                    .filter(|r| r.method == "DELETE")
                    .count(),
                1
            );
        }
    }

    #[gpui::test]
    fn lost_approval_retries_reads_only_and_a_closed_request_stays_closed(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let core = FakeCore::start("command-requests");
        core.route("GET", OPEN, FakeReply::raw(200, REQUESTS));
        let connection = core.connection();
        let source = cx.update(|cx| CommandRequests::shared(&connection, cx));
        let r = request();
        wait(cx, &source, |s| s.enabled(&r));
        let path = format!("/api/command-requests/{}/approve", r.id);
        core.route("POST", &path, FakeReply::raw(200, ""));
        core.route("GET", OPEN, FakeReply::raw(503, ""));
        source.update(cx, |s, cx| {
            s.answer(&r, Some(Approval::Once), cx);
            s.answer(&r, None, cx);
        });
        wait(cx, &source, |s| s.current == Some(false));
        assert!(!source.read_with(cx, |s, _| s.enabled(&r)));
        assert_eq!(cx.update(|cx| cards(&source, cx).len()), 1);
        core.route("GET", OPEN, FakeReply::ok(json!({"items": []})));
        core.route_prefix(
            "GET",
            &format!("/api/command-runs?request_id={}", r.id),
            FakeReply::raw(200, RUNS),
        );
        cx.executor().advance_clock(READ_AGAIN);
        wait(
            cx,
            &source,
            |s| matches!(s.notes.get(&r.id), Some(Note::Ended(text)) if text.contains("/usr/bin/git")),
        );
        assert_eq!(
            core.requests()
                .iter()
                .filter(|req| req.method != "GET")
                .count(),
            1
        );

        let mut next = r.clone();
        next.id.push('2');
        let mut list: Value = serde_json::from_str(REQUESTS).unwrap();
        list["items"][0]["id"] = json!(next.id);
        core.route("GET", OPEN, FakeReply::ok(list));
        source.update(cx, |s, cx| s.refresh(cx));
        wait(cx, &source, |s| s.enabled(&next));
        let deny = format!("/api/command-requests/{}", next.id);
        core.route(
            "DELETE",
            &deny,
            FakeReply::refused(409, "command_request_closed", "Already answered."),
        );
        source.update(cx, |s, cx| s.answer(&next, None, cx));
        wait(
            cx,
            &source,
            |s| matches!(s.notes.get(&next.id), Some(Note::Ended(text)) if text == "Already answered."),
        );
        assert!(!source.read_with(cx, |s, _| s.enabled(&next)));
    }
}
