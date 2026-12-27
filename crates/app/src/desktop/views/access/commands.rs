//! Command grants are effective immediately. Their runs belong to the
//! selected registration, independently of the agent's current launch.
use super::{Grant, GrantStatus, Pane, agents, fold_card, github, model};
use crate::desktop::{
    command_requests::{CommandRequests, arguments, core_text, line, run_status, token},
    components as ui,
    design::tokens,
};
use agent_interface_roster::profiles::{
    Connection,
    access::{Agent, GrantEntry},
    commands::{Change as Invalidation, Failure, Run, RunState},
};
use gpui::{Context, Div, Entity, SharedString, Subscription, div, prelude::*, px};
use std::collections::HashMap;

const PAGE: usize = 20;

pub(super) struct History {
    agent: String,
    registration: Option<String>,
    service: Connection,
    _source: Entity<CommandRequests>,
    _events: Subscription,
    runs: Vec<Option<Run>>,
    next: Option<String>,
    pages: usize,
    pub(super) reading: bool,
    dirty: bool,
    failed: Option<agent_interface_roster::profiles::Error>,
    stopping: Option<String>,
    /// What each unresolved stop came to, by run. One stays until a read
    /// shows its run ended, also while that run is on a page not shown or
    /// its state is unknown, as when its machine is offline.
    stop_notes: HashMap<String, String>,
    stops: u64,
}

impl History {
    fn new(agent: &Agent, service: Connection, cx: &mut Context<Self>) -> Self {
        let source = CommandRequests::shared(&service, cx);
        let events = cx.subscribe(
            &source,
            |history, _, event: &Invalidation, cx| match event {
                Invalidation::Read => history.read(false, cx),
                Invalidation::Runs(agent) if agent == &history.agent => history.read(false, cx),
                _ => {}
            },
        );
        let mut history = Self {
            agent: agent.name.clone(),
            registration: agent.registration_id.clone(),
            service,
            _source: source,
            _events: events,
            runs: Vec::new(),
            next: None,
            pages: 0,
            reading: false,
            dirty: false,
            failed: None,
            stopping: None,
            stop_notes: HashMap::new(),
            stops: 0,
        };
        history.read(false, cx);
        history
    }

    fn belongs_to(&self, agent: &Agent) -> bool {
        self.agent == agent.name && self.registration == agent.registration_id
    }

    // Paging appends just one page. Invalidation refreshes all visible pages
    // so a run that moved off the first page can still finish or be stopped.
    pub(super) fn read(&mut self, older: bool, cx: &mut Context<Self>) {
        if self.reading || self.stopping.is_some() {
            self.dirty |= !older;
            return;
        }
        if older && self.next.is_none() {
            return;
        }
        self.reading = true;
        self.dirty = false;
        let stops = self.stops;
        let (service, name) = (self.service.clone(), self.agent.clone());
        let (mut cursor, pages) = if older {
            (self.next.clone(), 1)
        } else {
            (None, self.pages.max(1))
        };
        let read = crate::desktop::profile_reads::owned(cx, &self.service, move || {
            let mut items = Vec::new();
            for _ in 0..pages {
                let page = service.command_runs(&name, cursor.as_deref(), PAGE)?;
                items.extend(page.items);
                cursor = page.next_before;
                if cursor.is_none() {
                    break;
                }
            }
            Ok::<_, agent_interface_roster::profiles::Error>((items, cursor))
        });
        cx.spawn(async move |this, cx| {
            let result = read
                .await
                .unwrap_or(Err(agent_interface_roster::profiles::Error::Unavailable));
            let _ = this.update(cx, |history, cx| {
                history.reading = false;
                if stops != history.stops || history.stopping.is_some() {
                    history.dirty = true;
                } else if let Err(error) = result {
                    history.failed = Some(error);
                } else if let Ok((items, next)) = result {
                    history.failed = None;
                    if !older {
                        history.runs.clear();
                    }
                    history.runs.extend(items);
                    history.pages = if older { history.pages + 1 } else { pages };
                    history.next = next;
                    for run in history.runs.iter().flatten() {
                        if !matches!(run.state, RunState::Running | RunState::Unknown) {
                            history.stop_notes.remove(&run.id);
                        }
                    }
                }
                if history.dirty {
                    history.read(false, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// What to say above the runs, if anything.
    pub(super) fn state(&self) -> Option<&'static str> {
        // While the profile's home is away its line says so, and this reads again.
        // Until a first read succeeds, no page is held and none is known.
        if self.failed.is_some_and(|error| !error.home_is_away()) {
            Some("Couldn't refresh runs. Trying again.")
        } else if self.reading || self.pages == 0 {
            Some("Reading runs…")
        } else {
            self.runs.is_empty().then_some("No recent runs.")
        }
    }

    fn running(&self, id: &str) -> bool {
        self.runs
            .iter()
            .flatten()
            .any(|r| r.id == id && r.state == RunState::Running)
    }

    fn stop(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.stopping.is_some() || !self.running(id) {
            return;
        }
        self.stopping = Some(id.to_owned());
        self.stop_notes.remove(id);
        let (service, id) = (self.service.clone(), id.to_owned());
        let sent = cx
            .background_executor()
            .spawn(async move { service.cancel_command(&id) });
        cx.spawn(async move |this, cx| {
            let result = sent.await;
            let _ = this.update(cx, |history, cx| {
                history.stops += 1;
                let id = history.stopping.take().unwrap();
                let note = match result {
                    Ok(()) => "Stop requested. Waiting for the command to end.".into(),
                    Err(Failure::Refused(_, message) | Failure::Closed(message)) => {
                        core_text(&message)
                    }
                    Err(Failure::Unconfirmed) => "Couldn't confirm the stop.".into(),
                };
                history.stop_notes.insert(id, note);
                // The run's own state says whether it ended.
                history.read(false, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Pane {
    /// Dropping the row's entity also drops its subscription. A late reply
    /// for a previous selection can never update a new registration.
    pub(super) fn sync_commands(&mut self, cx: &mut Context<Self>) {
        let selected = self
            .selected
            .as_deref()
            .and_then(|name| self.model.as_ref()?.agent(name));
        let Some(agent) = selected.filter(|_| self.fold == Some(agents::Fold::Commands)) else {
            self.commands = None;
            return;
        };
        if let Some((history, _)) = &self.commands
            && history.read(cx).belongs_to(agent)
        {
            if history.read(cx).failed.is_some() {
                history.update(cx, |history, cx| history.read(false, cx));
            }
            return;
        }
        let history = cx.new(|cx| History::new(agent, self.connection.clone(), cx));
        let redraw = cx.observe(&history, |_, _, cx| cx.notify());
        self.commands = Some((history, redraw));
        cx.notify();
    }

    pub(super) fn approved_commands(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let mut section = fold_card().gap(px(tokens().space.s8));
        let mut grants = model::grants(agent)
            .iter()
            .filter(|g| g.grant.is_command())
            .peekable();
        if grants.peek().is_none() {
            section = section.child(line("No standing command approvals.".into()));
        } else {
            section = section.child(line(
                "Switch off a grant to revoke it and stop commands using it.".into(),
            ));
        }
        section = section
            .children(grants.map(|g| self.command_grant(agent, g, cx)))
            .child(line("Recent runs".into()));
        let Some((entity, _)) = &self.commands else {
            return section;
        };
        let history = entity.read(cx);
        if !history.belongs_to(agent) {
            return section;
        }
        section = section.children(history.state().map(|said| line(said.into())));
        section = section.children(history.runs.iter().map(|item| match item {
            Some(run) => run_row(entity, history, run),
            None => line("This version can’t show this run.".into()),
        }));
        if history.next.is_some() && !history.reading && history.stopping.is_none() {
            let entity = entity.clone();
            section = section.child(
                ui::button("command-older", "Show older", ui::Button::Secondary).on_click(
                    move |_, _, cx| entity.update(cx, |history, cx| history.read(true, cx)),
                ),
            );
        }
        section
    }

    fn command_grant(&self, agent: &Agent, entry: &GrantEntry, cx: &mut Context<Self>) -> Div {
        let mut row = ui::info_card();
        let (machine, name, folder) = match &entry.grant {
            Grant::CommandSet {
                machine,
                machine_name,
                working_directory,
                entries,
            } => {
                for cmd in entries {
                    let prefix = cmd
                        .subcommand
                        .iter()
                        .map(|s| token(s))
                        .collect::<Vec<_>>()
                        .join(" ");
                    row = row
                        .child(line(format!(
                            "{} {prefix} · Any trailing arguments",
                            token(&cmd.label)
                        )))
                        .child(line(token(&cmd.executable_realpath)));
                }
                (machine, machine_name, working_directory)
            }
            Grant::ToolFamily {
                machine,
                machine_name,
                working_directory,
                executable_realpath,
                label,
            } => {
                row = row
                    .child(line(format!("Any {} command", token(label))))
                    .child(line(token(executable_realpath)));
                (machine, machine_name, working_directory)
            }
            _ => unreachable!(),
        };
        row = row
            .child(line(location(name.as_deref(), machine.as_deref(), folder)))
            .child(div().flex().child(agents::status_tag(entry)));
        if let Some(detail) = &entry.status_detail {
            row = row.child(line(core_text(detail)));
        } else if entry.status == GrantStatus::ExecutableChanged {
            row = row.child(line("The agent needs to ask again.".into()));
        }
        let switch = self.revoke_switch(
            format!("command-revoke-{}", entry.id),
            true,
            agent,
            entry,
            cx,
        );
        row.child(div().flex().child(switch))
    }
}

fn location(name: Option<&str>, id: Option<&str>, folder: &str) -> String {
    let machine = match (name.filter(|s| !s.trim().is_empty()), id) {
        (Some(name), Some(id)) => format!("{} ({})", token(name), token(id)),
        (Some(name), None) => token(name),
        (None, Some(id)) => token(id),
        _ => "Unknown machine".into(),
    };
    format!("{machine} · Folder  {}", token(folder))
}

fn run_row(entity: &Entity<History>, history: &History, run: &Run) -> Div {
    let mut row = ui::info_card()
        .child(line(format!(
            "{}  {}",
            token(&run.executable_realpath),
            arguments(&run.argv)
        )))
        .child(line(location(
            run.machine_name.as_deref(),
            Some(&run.machine),
            &run.working_directory,
        )))
        .child(line(run_status(run)));
    if let Some(started) = &run.started_at {
        row = row.child(line(
            github::clock(Some(started)).unwrap_or_else(|| token(started)),
        ));
    }
    if let Some(detail) = &run.detail {
        row = row.child(line(core_text(detail)));
    }
    if let Some(note) = history.stop_notes.get(&run.id) {
        row = row.child(line(note.clone()));
    }
    if run.state == RunState::Running {
        let id = run.id.clone();
        let ready = history.stopping.is_none();
        let button = ui::button_if(
            ready,
            SharedString::from(format!("command-stop-{id}")),
            "Stop",
            ui::Button::Secondary,
        );
        let entity = entity.clone();
        row = row.child(if ready {
            button.on_click(move |_, _, cx| entity.update(cx, |h, cx| h.stop(&id, cx)))
        } else {
            button
        });
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::{
        tests::{FakeCore, FakeReply},
        views::access::restart::{CardKind, classify},
    };
    use agent_interface_roster::profiles::access::AgentAccess;
    use gpui::TestAppContext;
    use serde_json::{Value, json};
    use std::time::{Duration, Instant};

    #[test]
    fn only_pending_command_grants_show_a_command_stop_while_restart_is_blocked() {
        let access: AgentAccess = serde_json::from_str(include_str!(
            "../../../../../roster/src/profiles/access/fixtures/agent-access-restart-context.json"
        ))
        .unwrap();
        let commands: AgentAccess = serde_json::from_str(include_str!(
            "../../../../../roster/src/profiles/access/fixtures/agent-access-commands.json"
        ))
        .unwrap();
        let mut agent = Agent {
            name: access.name.clone(),
            registration_id: Some("019c0000000070008000000000000101".into()),
            access,
            ..Default::default()
        };
        agent
            .access
            .restart_context
            .as_mut()
            .unwrap()
            .revocation_pending = Some(true);
        // The flag alone cannot tell us what is stopping.
        assert_eq!(
            classify(&agent, None, false, false),
            CardKind::RevocationPending
        );
        for mut grant in commands.execution_access.grants {
            assert!(grant.grant.is_command());
            assert_eq!(
                model::changeable(&agent, &grant),
                grant.status != GrantStatus::RevocationPending
            );
            grant.status = GrantStatus::RevocationPending;
            agent.access.execution_access.grants.push(grant);
            assert_eq!(
                classify(&agent, None, false, false),
                CardKind::StoppingCommand
            );
        }
        agent.access.execution_access.grants[0].status = GrantStatus::RevocationPending;
        assert_eq!(
            classify(&agent, None, false, false),
            CardKind::RevocationPending
        );
        agent.access.execution_access.grants[0].grant = Grant::Unknown;
        assert_eq!(
            classify(&agent, None, false, false),
            CardKind::RevocationPending
        );
    }

    fn wait(cx: &mut TestAppContext, history: &Entity<History>, ready: impl Fn(&History) -> bool) {
        let start = Instant::now();
        loop {
            cx.run_until_parked();
            if history.read_with(cx, |h, _| !h.reading && h.stopping.is_none() && ready(h)) {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
    }

    #[gpui::test]
    fn older_runs_append_and_each_stop_keeps_its_note_until_its_run_ends(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let core = FakeCore::start("command-history");
        let runs: Value = serde_json::from_str(include_str!(
            "../../../../../roster/src/profiles/commands/fixtures/command-runs.json"
        ))
        .unwrap();
        let running = &runs["items"][0];
        let id = running["id"].as_str().unwrap();
        core.route(
            "GET",
            &format!("/api/command-runs?agent=deployer&limit={PAGE}"),
            FakeReply::ok(json!({"items":[runs["items"][1]], "next_before":"cursor"})),
        );
        core.route(
            "GET",
            &format!("/api/command-runs?agent=deployer&before=cursor&limit={PAGE}"),
            FakeReply::ok(json!({"items":[running], "next_before":null})),
        );
        let agent = Agent {
            name: "deployer".into(),
            ..Default::default()
        };
        let history = cx.update(|cx| cx.new(|cx| History::new(&agent, core.connection(), cx)));
        wait(cx, &history, |h| h.next.is_some());
        history.update(cx, |h, cx| h.read(true, cx));
        wait(cx, &history, |h| {
            h.runs.len() == 2 && h.next.is_none() && h.running(id)
        });
        let path = format!("/api/command-runs/{id}/cancel");
        let older = format!("/api/command-runs?agent=deployer&before=cursor&limit={PAGE}");
        let noted =
            |h: &History, text: &str| h.stop_notes.get(id).is_some_and(|n| n.contains(text));
        core.enqueue("POST", &path, FakeReply::raw(503, ""));
        history.update(cx, |h, cx| h.stop(id, cx));
        wait(cx, &history, |h| {
            noted(h, "Couldn't confirm") && h.running(id)
        });
        // Core accepts a stop with no body. Another run keeps its own note, and
        // a page that no longer shows the run does not settle it.
        let mut other = running.clone();
        other["id"] = json!("other");
        core.route(
            "GET",
            &older,
            FakeReply::ok(json!({"items":[other], "next_before":null})),
        );
        core.enqueue("POST", &path, FakeReply::raw(202, ""));
        history.update(cx, |h, cx| h.stop(id, cx));
        wait(cx, &history, |h| {
            noted(h, "Stop requested") && h.running("other")
        });
        core.enqueue(
            "POST",
            "/api/command-runs/other/cancel",
            FakeReply::raw(202, ""),
        );
        history.update(cx, |h, cx| h.stop("other", cx));
        wait(cx, &history, |h| h.stop_notes.len() == 2);
        // An offline machine's run is unknown, which is not ended.
        let mut unknown = running.clone();
        unknown["state"] = json!("unknown");
        core.route(
            "GET",
            &older,
            FakeReply::ok(json!({"items":[unknown], "next_before":null})),
        );
        history.update(cx, |h, cx| h.read(false, cx));
        wait(cx, &history, |h| {
            let shown = h.runs.get(1).and_then(Option::as_ref);
            shown.is_some_and(|run| run.id == id && run.state == RunState::Unknown)
        });
        history.read_with(cx, |h, _| assert!(noted(h, "Stop requested")));
        let mut finished = running.clone();
        finished["state"] = json!("cancelled");
        core.route(
            "GET",
            &older,
            FakeReply::ok(json!({"items":[finished], "next_before":null})),
        );
        history.update(cx, |h, cx| h.read(false, cx));
        wait(cx, &history, |h| !h.stop_notes.contains_key(id));
        history.read_with(cx, |h, _| {
            assert_eq!(run_status(h.runs[1].as_ref().unwrap()), "Cancelled");
            assert!(h.stop_notes.contains_key("other"));
        });
    }
}
