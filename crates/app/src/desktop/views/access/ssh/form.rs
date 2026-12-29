//! The input, the reviewed server and the result of one explicit submission.
use super::super::{AgentAccess, Connection, NameEvent, NameField, Notice, inline_error};
use super::*;
use crate::desktop::views::connections::hinted;
use agent_interface_roster::profiles::{
    Error,
    ssh::{AgentState, Check, Destination, Failure, Identities, KnownHost, Reason, Request},
};
use gpui::{Entity, Subscription, Window};

#[derive(Clone, PartialEq, Eq)]
struct Target {
    agent: String,
    registration: String,
    machine: String,
}

impl Target {
    fn of(agent: &Agent) -> Option<Self> {
        let machine = &agent.machine.as_ref()?.id;
        let registration = agent.registration_id.as_ref()?;
        if machine.trim().is_empty() || registration.trim().is_empty() {
            return None;
        }
        Some(Self {
            agent: agent.name.clone(),
            registration: registration.clone(),
            machine: machine.clone(),
        })
    }

    fn accepts(&self, record: &AgentAccess) -> bool {
        record.name == self.agent
            && record.writable()
            && record
                .restart_context
                .as_deref()
                .is_none_or(|ctx| ctx.registration_id == self.registration)
    }
}

pub(super) struct Form {
    target: Target,
    field: Entity<NameField>,
    _events: Subscription,
    _focus: Subscription,
    seq: u64,
    step: Step,
    error: Option<String>,
}

enum Step {
    Probing,
    ProbeFailed,
    Editing,
    Checking,
    Stopped,
    Reviewed(Box<Review>),
    RetryRead(Box<Request>),
}

struct Review {
    check: Check,
    keys: Option<Identities>,
    selected: Option<usize>,
    compared: bool,
    confirmed: bool,
}

impl Review {
    /// Whether the person must compare the server's keys first: the owner has
    /// not met them, or the agent's own sign-in there holds another
    /// (`replaced`).
    fn must_compare(&self, replaced: bool) -> bool {
        replaced || self.check.known_host != KnownHost::Known
    }

    fn request(&self, text: &str, machine: &str, replaced: bool) -> Option<Request> {
        let keys = self.keys.as_ref()?;
        if self.check.requested != text
            || self.check.server.machine != machine
            || keys.machine != machine
            || !keys.client_supported
            || keys.agent != AgentState::Ready
            || (self.must_compare(replaced) && !self.compared)
            || (self.check.profile_machine.is_some() && !self.confirmed)
        {
            return None;
        }
        Some(Request {
            destination: text.to_owned(),
            grant: Destination {
                server: self.check.server.clone(),
                identity: keys.identities.get(self.selected?)?.clone(),
            },
            confirm_profile_machine: self.check.profile_machine.is_some() && self.confirmed,
        })
    }
}

fn message(failure: &Failure) -> String {
    match failure {
        Failure::Refused { message, .. } => core_text(message),
        Failure::Connection(Error::Refused(404)) => {
            "This version of Core doesn't support SSH sign-in yet.".into()
        }
        Failure::Connection(_) => "Couldn't read the SSH details from Core. Try again.".into(),
    }
}

impl Step {
    fn can_check(&self) -> bool {
        matches!(self, Self::Editing | Self::Reviewed(_))
    }

    fn refuse(&mut self, failure: &Failure) {
        *self = match failure {
            Failure::Refused { code, reason, .. }
                if code == "ssh_host_key_changed"
                    || (code == "ssh_destination_refused"
                        && matches!(reason, Reason::Github | Reason::ThisMachine)) =>
            {
                Self::Stopped
            }
            _ => Self::Editing,
        };
    }

    fn reload_keys(&mut self, keys: Option<Identities>) {
        if let Self::Reviewed(review) = self {
            review.keys = keys;
            review.selected = None;
        }
    }
}

impl Form {
    fn edit(&mut self) {
        self.step = Step::Editing;
        self.error = None;
    }

    fn finish_check(&mut self, seq: u64, text: &str, result: Result<Review, Failure>) {
        if self.seq != seq || !matches!(self.step, Step::Checking) {
            return;
        }
        match result {
            Ok(review)
                if review.check.requested == text
                    && review.check.server.machine == self.target.machine =>
            {
                self.step = Step::Reviewed(Box::new(review));
            }
            Ok(_) => self.edit(),
            Err(failure) => {
                self.step.refuse(&failure);
                self.error = Some(message(&failure));
            }
        }
    }
}

fn check(connection: &Connection, machine: &str, text: &str) -> Result<Review, Failure> {
    let check = connection.check_ssh_destination(machine, text)?;
    let keys = connection.ssh_identities(machine, Some(text)).ok();
    Ok(Review {
        check,
        keys,
        selected: None,
        compared: false,
        confirmed: false,
    })
}

fn recorded(access: &AgentAccess, request: &Request) -> bool {
    let wanted = &request.grant.server;
    access.execution_access.grants.iter().any(|entry| {
        let Grant::SshDestination(destination) = &entry.grant else {
            return false;
        };
        let server = &destination.server;
        entry.status != GrantStatus::RevocationPending
            && server.machine == wanted.machine
            && server.host == wanted.host
            && server.port == wanted.port
            && server.user == wanted.user
            && server.host_keys.len() == wanted.host_keys.len()
            && wanted
                .host_keys
                .iter()
                .all(|key| server.host_keys.contains(key))
            && destination.identity == request.grant.identity
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Grant,
    ReadAgain,
}

enum Outcome {
    Record(Box<AgentAccess>),
    Unconfirmed,
    Refused(Failure),
    Reload(String, Option<Identities>),
}

/// Only a direct press on the reviewed grant can write. Recovery always reads.
fn perform(connection: &Connection, target: &Target, request: &Request, action: Action) -> Outcome {
    if action == Action::Grant {
        let chosen = super::super::Chosen {
            name: target.agent.clone(),
            registration_id: Some(target.registration.clone()),
        };
        match connection.grant_ssh(&chosen, request) {
            Ok(record) if target.accepts(&record) && recorded(&record, request) => {
                return Outcome::Record(Box::new(record));
            }
            Err(Failure::Refused { code, message, .. }) if code == "ssh_identity_not_loaded" => {
                let keys = connection
                    .ssh_identities(&target.machine, Some(&request.destination))
                    .ok();
                return Outcome::Reload(core_text(&message), keys);
            }
            Err(failure @ Failure::Refused { .. }) => return Outcome::Refused(failure),
            _ => {}
        }
    }
    match connection.agent_access(&target.agent) {
        Ok(record) if target.accepts(&record) => Outcome::Record(Box::new(record)),
        _ => Outcome::Unconfirmed,
    }
}

impl Pane {
    fn ssh_target(&self) -> Option<Target> {
        Target::of(self.model.as_ref()?.agent(self.selected.as_deref()?)?)
    }

    fn ssh_writable(&self) -> bool {
        self.sending.is_none()
            && self.ssh_section_open()
            && self.model.as_ref().is_some_and(|model| {
                model.overview_fresh
                    && self
                        .selected
                        .as_deref()
                        .and_then(|name| model.agent(name))
                        .is_some_and(|agent| agent.access.writable())
            })
    }

    pub(in crate::desktop::views::access) fn sync_ssh(&mut self) {
        if self
            .ssh
            .form
            .as_ref()
            .is_some_and(|form| self.ssh_target().as_ref() != Some(&form.target))
        {
            self.ssh.form = None;
        }
    }

    pub(in crate::desktop::views::access) fn ssh_field(&self) -> Option<&Entity<NameField>> {
        self.ssh.form.as_ref().map(|form| &form.field)
    }

    fn open_ssh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self
            .ssh_target()
            .filter(|_| self.ssh_writable() && self.ssh.supported != Some(false))
        else {
            return;
        };
        if self
            .ssh
            .form
            .as_ref()
            .is_some_and(|form| !matches!(form.step, Step::ProbeFailed))
        {
            return;
        }
        let field = cx.new(|cx| NameField::bare("", window, cx).without_cancel_on_blur());
        let events = cx.subscribe_in(
            &field,
            window,
            |pane, field, event: &NameEvent, window, cx| {
                if pane.ssh_field() != Some(field) {
                    return;
                }
                match event {
                    NameEvent::Changed(_) => {
                        if let Some(form) = &mut pane.ssh.form
                            && !matches!(
                                form.step,
                                Step::Probing | Step::ProbeFailed | Step::RetryRead(_)
                            )
                        {
                            form.edit();
                        }
                        cx.notify();
                    }
                    NameEvent::Save => pane.check_ssh(cx),
                    NameEvent::Cancel => pane.close_ssh(window, cx),
                }
            },
        );
        let focused = Self::keeps_detail(&field, window, cx);
        let seq = self.next_fetch_seq();
        let probe = self.ssh.supported.is_none();
        self.ssh.form = Some(Form {
            target: target.clone(),
            field: field.clone(),
            _events: events,
            _focus: focused,
            seq,
            step: if probe { Step::Probing } else { Step::Editing },
            error: None,
        });
        if !probe {
            self.enter_field(field.read(cx).focus.clone(), window, cx);
            return;
        }
        let connection = self.connection.clone();
        let read = cx
            .background_executor()
            .spawn(async move { connection.ssh_identities(&target.machine, None) });
        cx.spawn_in(window, async move |this, cx| {
            let result = read.await;
            let _ = this.update_in(cx, |pane, window, cx| {
                pane.sync_ssh();
                let Some(form) = pane.ssh.form.as_mut().filter(|form| form.seq == seq) else {
                    return;
                };
                match result {
                    Ok(keys) => {
                        pane.ssh.supported = Some(true);
                        if let Some(platform) = keys.platform {
                            pane.ssh.platforms.insert(keys.machine, platform);
                        }
                        form.edit();
                        if pane.ssh_section_open() && pane.visible.get() {
                            pane.enter_field(field.read(cx).focus.clone(), window, cx);
                        }
                    }
                    Err(Failure::Connection(Error::Refused(404))) => {
                        pane.ssh.supported = Some(false);
                        pane.ssh.form = None;
                    }
                    Err(failure) => {
                        form.step = Step::ProbeFailed;
                        form.error = Some(message(&failure));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(in crate::desktop::views::access) fn close_ssh(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sending.as_deref() != Some("ssh-grant") {
            self.leave_field(window, cx);
            self.ssh.form = None;
            cx.notify();
        }
    }

    fn check_ssh(&mut self, cx: &mut Context<Self>) {
        self.sync_ssh();
        if !self.ssh_writable() {
            return;
        }
        let seq = self.next_fetch_seq();
        let Some(form) = &mut self.ssh.form else {
            return;
        };
        let text = form.field.read(cx).value().to_owned();
        if text.trim().is_empty() || !form.step.can_check() || form.field.read(cx).composing() {
            return;
        }
        form.seq = seq;
        form.step = Step::Checking;
        form.error = None;
        let connection = self.connection.clone();
        let machine = form.target.machine.clone();
        let read = cx
            .background_executor()
            .spawn(async move { check(&connection, &machine, &text) });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |pane, cx| {
                pane.sync_ssh();
                if let Some(form) = &mut pane.ssh.form {
                    form.finish_check(seq, form.field.read(cx).value(), result);
                    if let Step::Reviewed(review) = &form.step
                        && let Some(keys) = &review.keys
                        && let Some(platform) = &keys.platform
                    {
                        pane.ssh
                            .platforms
                            .insert(keys.machine.clone(), platform.clone());
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn send_ssh(&mut self, seq: u64, action: Action, cx: &mut Context<Self>) {
        self.sync_ssh();
        if self.sending.is_some() || (action == Action::Grant && !self.ssh_writable()) {
            return;
        }
        let Some(form) = self.ssh.form.as_ref().filter(|form| form.seq == seq) else {
            return;
        };
        let target = form.target.clone();
        let request = match (&form.step, action) {
            (Step::Reviewed(review), Action::Grant) if !form.field.read(cx).composing() => {
                let replaced = self
                    .model
                    .as_ref()
                    .and_then(|model| model.agent(&target.agent))
                    .is_some_and(|agent| key_replaced(agent, &review.check.server).is_some());
                let text = form.field.read(cx).value();
                let Some(request) = review.request(text, &target.machine, replaced) else {
                    return;
                };
                request
            }
            (Step::RetryRead(request), Action::ReadAgain) => request.as_ref().clone(),
            _ => return,
        };
        form.field.update(cx, |field, _| field.set_read_only(true));
        self.sending = Some("ssh-grant".into());
        self.notice = None;
        self.cancelled_choices.clear();
        let started = self.next_fetch_seq();
        let connection = self.connection.clone();
        let agents = self.agents.clone();
        let sent = cx.background_executor().spawn(async move {
            let outcome = perform(&connection, &target, &request, action);
            (target, request, outcome)
        });
        cx.spawn(async move |this, cx| {
            let (target, request, outcome) = sent.await;
            // As for any other change that outlives its pane.
            if this.upgrade().is_none() {
                cx.update(|cx| agents.outdate_listings(cx));
                return;
            }
            let _ = this.update(cx, |pane, cx| {
                pane.sending = None;
                pane.wrote(cx);
                pane.sync_ssh();
                let current = pane
                    .model
                    .as_ref()
                    .and_then(|m| m.agent(&target.agent))
                    .and_then(Target::of);
                if matches!(&outcome, Outcome::Refused(Failure::Refused {code, ..}) if code == "registration_changed") {
                    pane.cancelled_choices.retain(|name| name != &target.agent);
                    if current.as_ref() == Some(&target) {
                        pane.ssh.form = None;
                    }
                    pane.notice = Some(Notice {
                        text: super::super::replacement(&[target.agent]),
                        refused: true,
                        revocation_for: None,
                    });
                } else if current.as_ref() == Some(&target) {
                    pane.settle_ssh(&target.agent, seq, started, request, outcome, cx);
                    pane.sync_restart_selected();
                }
                pane.poll_browsers(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn settle_ssh(
        &mut self,
        agent: &str,
        seq: u64,
        started: u64,
        request: Request,
        outcome: Outcome,
        cx: &mut Context<Self>,
    ) {
        let section_open = self.ssh_section_open();
        let Some(model) = self.model.as_mut() else {
            return;
        };
        let mut form = self.ssh.form.as_mut().filter(|form| form.seq == seq);
        let explanation = match outcome {
            Outcome::Record(record) => {
                // The record itself says whether Core has the sign-in. A list
                // read that landed first can keep it from being shown, and
                // carries no sign-ins to look for; the next read shows it.
                let confirmed = recorded(&record, &request);
                model.apply_for_seq(agent, Some(*record), started);
                if confirmed {
                    if form.is_some() {
                        self.ssh.form = None;
                    }
                    return;
                }
                if let Some(form) = &mut form {
                    form.step = Step::Editing;
                }
                format!(
                    "The sign-in isn't in {}'s access yet. It couldn't be confirmed. Check again before adding it.",
                    token(agent)
                )
            }
            Outcome::Unconfirmed => {
                model.apply_for_seq(agent, None, started);
                if let Some(form) = &mut form {
                    form.step = Step::RetryRead(Box::new(request.clone()));
                }
                "Couldn't confirm the sign-in. Read access again to check.".into()
            }
            Outcome::Refused(failure) => {
                if let Some(form) = &mut form {
                    form.step.refuse(&failure);
                }
                message(&failure)
            }
            Outcome::Reload(text, keys) => {
                if let Some(form) = &mut form {
                    form.step.reload_keys(keys);
                }
                text
            }
        };
        if form.is_none() || !section_open {
            self.notice = Some(Notice {
                text: format!(
                    "{} · {} · {explanation}",
                    token(agent),
                    address(&request.grant.server)
                ),
                refused: true,
                revocation_for: None,
            });
        }
        if let Some(form) = form {
            form.seq = started;
            form.error = Some(explanation);
            let locked = matches!(form.step, Step::RetryRead(_));
            form.field
                .update(cx, |field, _| field.set_read_only(locked));
        }
    }

    fn choose_ssh(&mut self, seq: u64, choice: Choice, cx: &mut Context<Self>) {
        if !self.ssh_writable() {
            return;
        }
        let next = self.next_fetch_seq();
        if let Some(form) = self.ssh.form.as_mut().filter(|form| form.seq == seq)
            && let Step::Reviewed(review) = &mut form.step
        {
            match choice {
                Choice::Key(index) => review.selected = Some(index),
                Choice::Compared => review.compared = !review.compared,
                Choice::Confirmed => review.confirmed = !review.confirmed,
            }
            form.seq = next;
            cx.notify();
        }
    }

    pub(super) fn ssh_form(&self, agent: &Agent, cx: &mut Context<Self>) -> Div {
        let mut card = fold_card().gap(px(tokens().space.s8));
        if self.ssh.supported == Some(false) {
            return card.child(line(
                "This version of Core doesn't support SSH sign-in yet.".into(),
            ));
        }
        let Some(target) = Target::of(agent) else {
            return card.child(line(
                "SSH sign-in needs a known agent registration and machine.".into(),
            ));
        };
        let form = self.ssh.form.as_ref().filter(|form| form.target == target);
        let enabled = self.ssh_writable();
        if let Some(error) = form.and_then(|f| f.error.clone()) {
            card = card.child(inline_error(error));
        }
        let Some(form) = form.filter(|f| !matches!(f.step, Step::ProbeFailed)) else {
            let add = ui::button_if(enabled, "ssh-open", "Add a server", ui::Button::Secondary);
            return card.child(div().flex().child(if enabled {
                add.on_click(cx.listener(|pane, _, window, cx| pane.open_ssh(window, cx)))
            } else {
                add
            }));
        };
        if matches!(form.step, Step::Probing) {
            return card.child(line("Checking SSH availability…".into()));
        }
        let seq = form.seq;
        let name = token(&agent.name);
        let field = form.field.read(cx);
        let text = field.value().to_owned();
        let composing = field.composing();
        let can_check = enabled && form.step.can_check() && !text.trim().is_empty() && !composing;
        let check_button = ui::button_if(can_check, "ssh-check", "Check", ui::Button::Secondary);
        card = card
            .child(line(format!("Add a server for {name}")))
            .child(line(
                "Server · Enter user@host, user@host:port or a name from your SSH settings.".into(),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(tokens().space.s8))
                    .child(
                        ui::field_frame(true)
                            .flex_1()
                            .h(px(tokens().size.chip + tokens().space.s2))
                            .child(hinted(&form.field, "Server", cx)),
                    )
                    .child(if can_check {
                        check_button.on_click(cx.listener(|pane, _, _, cx| pane.check_ssh(cx)))
                    } else {
                        check_button
                    }),
            );
        let mut actions = div().flex().gap(px(tokens().space.s8));
        match &form.step {
            Step::Checking => card = card.child(line("Checking the server…".into())),
            Step::Reviewed(review) if review.check.requested == text => {
                let replaced = key_replaced(agent, &review.check.server);
                card = card.child(review.render(seq, &name, replaced, cx));
                if agent.access.confinement().now() == Some(Mode::Unsandboxed)
                    || agent.access.mode == Mode::Unsandboxed
                {
                    card = card.child(line(
                        "This sign-in is only recorded while the agent is unsandboxed.".into(),
                    ));
                }
                card = card.child(line(format!("{name} can do anything {} can do on that server, including reaching other systems from it. The key stays in your SSH agent. The server is recognised by its key, not its name.", token(&review.check.server.user))));
                let can_submit = enabled
                    && !composing
                    && review
                        .request(&text, &target.machine, replaced.is_some())
                        .is_some();
                let submit = ui::button_if(
                    can_submit,
                    "ssh-submit",
                    format!("Let {name} sign in"),
                    ui::Button::Primary,
                );
                actions = actions.child(if can_submit {
                    submit.on_click(
                        cx.listener(move |pane, _, _, cx| pane.send_ssh(seq, Action::Grant, cx)),
                    )
                } else {
                    submit
                });
            }
            Step::RetryRead(_) => {
                actions =
                    actions.child(
                        ui::button_if(
                            self.sending.is_none(),
                            "ssh-read",
                            "Read again",
                            ui::Button::Secondary,
                        )
                        .on_click(cx.listener(move |pane, _, _, cx| {
                            pane.send_ssh(seq, Action::ReadAgain, cx)
                        })),
                    );
            }
            _ => {}
        }
        if self.sending.as_deref() == Some("ssh-grant") {
            actions = actions.child(line("Confirming access…".into()));
        } else {
            actions = actions.child(
                ui::button("ssh-cancel", "Cancel", ui::Button::Quiet)
                    .on_click(cx.listener(|pane, _, window, cx| pane.close_ssh(window, cx))),
            );
        }
        card.child(actions)
    }
}

#[derive(Clone, Copy)]
enum Choice {
    Key(usize),
    Compared,
    Confirmed,
}

fn option(
    seq: u64,
    choice: Choice,
    label: String,
    on: bool,
    cx: &mut Context<Pane>,
) -> gpui::Stateful<Div> {
    use gpui::accesskit::{Role, Toggled};
    let (t, c) = (tokens(), colors());
    let (id, role) = match choice {
        Choice::Key(i) => (format!("ssh-key-{i}"), Role::RadioButton),
        Choice::Compared => ("ssh-compared".into(), Role::CheckBox),
        Choice::Confirmed => ("ssh-confirmed".into(), Role::CheckBox),
    };
    div()
        .id(SharedString::from(id))
        .flex()
        .items_center()
        .gap(px(t.space.s8))
        .role(role)
        .aria_label(label.clone())
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .hover(|el| el.bg(colors().hover))
        .child(
            div()
                .flex_shrink_0()
                .size(px(t.size.icon))
                .flex()
                .items_center()
                .justify_center()
                .border_1()
                .border_color(if on { c.accent_text } else { c.muted })
                .when(matches!(choice, Choice::Key(_)), |el| el.rounded_full())
                .children(on.then(|| ui::tick(t.size.icon - 2.0))),
        )
        .child(div().flex_1().min_w_0().child(line(label)))
        .on_click(cx.listener(move |pane, _, _, cx| pane.choose_ssh(seq, choice, cx)))
}

/// Set where the agent already has a sign-in at this address under none of the
/// keys the server shows now: whether one can still be turned off, rather than
/// being on its way out. Core compares keys only with the owner's known hosts.
fn key_replaced(agent: &Agent, server: &Server) -> Option<bool> {
    let mut on = None;
    for entry in model::grants(agent) {
        let Grant::SshDestination(held) = &entry.grant else {
            continue;
        };
        let held = &held.server;
        if !entry.grant.readable()
            || held.machine != server.machine
            || !held.host.eq_ignore_ascii_case(&server.host)
            || held.port != server.port
        {
            continue;
        }
        if held
            .host_keys
            .iter()
            .any(|key| server.host_keys.contains(key))
        {
            return None;
        }
        on = Some(on == Some(true) || entry.status != GrantStatus::RevocationPending);
    }
    on
}

impl Review {
    fn render(&self, seq: u64, agent: &str, replaced: Option<bool>, cx: &mut Context<Pane>) -> Div {
        let server = &self.check.server;
        let host = token(&server.host);
        let mut card = fold_card().gap(px(tokens().space.s8)).child(line(format!(
            "Signs in as {} on {host}, port {}",
            token(&server.user),
            server.port
        )));
        for key in &server.host_keys {
            card = card.child(line(format!(
                "Server key · {} · {}",
                token(&key.kind),
                core_text(&key.fingerprint)
            )));
        }
        if let Some(on) = replaced {
            let next = if on {
                "To replace it, turn the old one off first."
            } else {
                "The old one is being taken away."
            };
            card = card.child(line(format!(
                "Server key changed. {agent} already has a sign-in at this address under another key. {next}"
            )));
        }
        if self.check.known_host == KnownHost::Known {
            card = card.child(line("Already in your known hosts.".into()));
        }
        if self.must_compare(replaced.is_some()) {
            let compare = "Compare this key with the server's own before you continue.";
            card = card
                .child(line(if replaced.is_some() {
                    compare.into()
                } else {
                    format!("New server. {compare}")
                }))
                .child(option(
                    seq,
                    Choice::Compared,
                    "I compared the server keys.".into(),
                    self.compared,
                    cx,
                ));
        }
        if let Some(machine) = &self.check.profile_machine {
            let name = token(&machine.name);
            card = card.child(line(format!("{host} is {name}, another machine of this profile. What {agent} runs there has the full authority of the account it signs in to. That may include control of Core and this profile.")))
                .child(line(format!("If {agent} is sandboxed, its limits still apply to what it does directly on its own machine.")))
                .child(option(seq, Choice::Confirmed, "I understand the risk to this profile.".into(), self.confirmed, cx));
        }
        let Some(keys) = &self.keys else {
            return card.child(line(
                "Couldn't read the keys for this server. Check again.".into(),
            ));
        };
        let name = keys.machine_name.as_deref().unwrap_or(&keys.machine);
        let machine = token(name);
        if !keys.client_supported {
            let version = keys
                .client_version
                .as_deref()
                .map(token)
                .unwrap_or_else(|| "an unsupported SSH client".into());
            return card.child(line(format!(
                "{machine} has {version}. Signing in this way needs OpenSSH 8.9 or later."
            )));
        }
        let problem = match keys.agent {
            AgentState::Unavailable => Some(format!("Core can't find an SSH agent on {machine}.")),
            AgentState::Unknown => Some(format!(
                "The SSH agent's state on {machine} is unknown. Check again."
            )),
            AgentState::Ready if !keys.identities.is_empty() => None,
            _ => Some(
                key_help(name, keys.platform.as_deref())
                    .unwrap_or_else(|| format!("Your key is not loaded on {machine}.")),
            ),
        };
        if let Some(problem) = problem {
            return card.child(line(problem));
        }
        card = card.child(line("Use key".into()));
        for (index, identity) in keys.identities.iter().enumerate() {
            let label = format!(
                "{} · {} · {}",
                token(&identity.label),
                token(&identity.key.kind),
                core_text(&identity.key.fingerprint)
            );
            card = card.child(option(
                seq,
                Choice::Key(index),
                label,
                self.selected == Some(index),
                cx,
            ));
        }
        card
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::views::test_core::{
        FakeCore, FakeReply, TEST_TIMEOUT, close_window, open_window, wait_until,
    };

    const MACHINE: &str = "5f2c9e0d1b7a4e38";
    const KEYS: &str =
        include_str!("../../../../../../roster/src/profiles/ssh/fixtures/ssh-identities.json");
    const KNOWN: &str = include_str!(
        "../../../../../../roster/src/profiles/ssh/fixtures/ssh-destination-check.json"
    );
    const PROFILE: &str = include_str!(
        "../../../../../../roster/src/profiles/ssh/fixtures/ssh-destination-check-profile-machine.json"
    );
    const ACCESS: &str =
        include_str!("../../../../../../roster/src/profiles/access/fixtures/agent-access-ssh.json");

    fn review(raw: &str) -> Review {
        Review {
            check: serde_json::from_str(raw).unwrap(),
            keys: Some(serde_json::from_str(KEYS).unwrap()),
            selected: None,
            compared: false,
            confirmed: false,
        }
    }

    #[test]
    fn ssh_review_requires_the_listed_key_and_each_applicable_confirmation() {
        let mut review = review(PROFILE);
        let request = |r: &Review| r.request("server-2", MACHINE, false);
        review.selected = Some(0);
        for (compared, confirmed) in [(false, true), (true, false)] {
            review.compared = compared;
            review.confirmed = confirmed;
            assert!(request(&review).is_none());
        }
        review.confirmed = true;
        review.selected = None;
        assert!(request(&review).is_none());
        review.selected = Some(0);
        assert!(request(&review).unwrap().confirm_profile_machine);
        assert!(review.request("server-2 ", MACHINE, false).is_none());
        assert!(review.request("server-2", "another", false).is_none());
        let mut keys: Identities = serde_json::from_str(KEYS).unwrap();
        keys.identities[0].key.fingerprint = "SHA256:OTHER".into();
        let mut step = Step::Reviewed(Box::new(review));
        step.reload_keys(Some(keys));
        let Step::Reviewed(mut review) = step else {
            panic!()
        };
        assert!(request(&review).is_none());
        review.selected = Some(0);
        assert_eq!(
            request(&review).unwrap().grant.identity.key.fingerprint,
            "SHA256:OTHER"
        );
        review.keys.as_mut().unwrap().client_supported = false;
        assert!(request(&review).is_none());
        review.keys.as_mut().unwrap().client_supported = true;
        review.check.profile_machine = None;
        review.check.known_host = KnownHost::Unknown;
        review.compared = false;
        assert!(request(&review).is_none());
        review.check.known_host = KnownHost::Known;
        assert!(!request(&review).unwrap().confirm_profile_machine);
        // Known to the owner, but not the key the agent's own sign-in holds.
        assert!(review.request("server-2", MACHINE, true).is_none());
        review.compared = true;
        assert!(review.request("server-2", MACHINE, true).is_some());
    }

    #[test]
    fn a_held_address_under_another_key_is_never_called_new() {
        let access: AgentAccess = serde_json::from_str(ACCESS).unwrap();
        let mut agent = Agent {
            name: access.name.clone(),
            access,
            ..Default::default()
        };
        let Grant::SshDestination(held) = &model::grants(&agent)[0].grant else {
            panic!()
        };
        let mut server = held.server.clone();
        assert_eq!(key_replaced(&agent, &server), None);
        server.host_keys[0].fingerprint = "SHA256:OTHER".into();
        server.host_keys.truncate(1);
        assert_eq!(key_replaced(&agent, &server), Some(true));
        for entry in &mut agent.access.execution_access.grants {
            entry.status = GrantStatus::RevocationPending;
        }
        assert_eq!(key_replaced(&agent, &server), Some(false));
        server.port = 2022;
        assert_eq!(key_replaced(&agent, &server), None);
    }

    fn open(
        cx: &mut gpui::TestAppContext,
        core: &FakeCore,
    ) -> (gpui::WindowHandle<Pane>, gpui::VisualTestContext) {
        let connection = core.connection();
        let (window, mut visual) = open_window(cx, |window, cx| {
            Pane::new(
                connection,
                std::rc::Rc::new(std::cell::Cell::new(false)),
                Default::default(),
                window,
                cx,
            )
        });
        window
            .update(&mut visual, |pane, window, cx| {
                let mut access: AgentAccess = serde_json::from_str(ACCESS).unwrap();
                access.execution_access.grants.clear();
                let mut model = model::Model::default();
                model.overview_fresh = true;
                model.overview.agents.push(Agent {
                    name: access.name.clone(),
                    registration_id: Some("1234567890abcdef1234567890abcdef".into()),
                    machine: Some(agent_interface_roster::Machine {
                        id: MACHINE.into(),
                        name: "laptop".into(),
                    }),
                    access,
                    ..Default::default()
                });
                pane.model = Some(model);
                pane.selected = Some("deployer".into());
                pane.fold = Some(agents::Fold::Docker);
                pane.open_ssh(window, cx);
            })
            .unwrap();
        (window, visual)
    }

    #[gpui::test]
    fn ssh_edits_drop_review_and_ignore_late_checks_even_after_editing_back(
        cx: &mut gpui::TestAppContext,
    ) {
        let core = FakeCore::start("ssh-edit");
        core.route(
            "GET",
            &format!("/api/ssh-identities?machine={MACHINE}"),
            FakeReply::raw(200, KEYS),
        );
        let (window, mut visual) = open(cx, &core);
        wait_until(&mut visual, window, TEST_TIMEOUT, |pane, _| {
            pane.ssh.supported == Some(true)
        });
        let field = window
            .read_with(&visual, |pane, _| pane.ssh_field().unwrap().clone())
            .unwrap();
        field.update(&mut visual, |field, cx| field.set_value("server-2", cx));
        let old = window
            .update(&mut visual, |pane, _, _| {
                let form = pane.ssh.form.as_mut().unwrap();
                let mut reviewed = review(PROFILE);
                reviewed.selected = Some(0);
                reviewed.confirmed = true;
                reviewed.compared = true;
                form.step = Step::Reviewed(Box::new(reviewed));
                form.seq
            })
            .unwrap();
        for text in ["other", "server-2"] {
            field.update(&mut visual, |field, cx| field.set_value(text, cx));
        }
        window
            .update(&mut visual, |pane, _, _| {
                let form = pane.ssh.form.as_mut().unwrap();
                assert!(matches!(form.step, Step::Editing));
                form.step = Step::Checking;
                form.seq += 1;
                form.finish_check(old, "server-2", Ok(review(PROFILE)));
                assert!(matches!(form.step, Step::Checking));
                pane.model.as_mut().unwrap().overview.agents[0].registration_id = None;
                pane.sync_ssh();
                assert!(pane.ssh.form.is_none());
            })
            .unwrap();
        close_window(&mut visual, window);
    }

    #[gpui::test]
    fn lost_ssh_grant_reply_only_reads_again_and_closes_on_a_matching_record(
        cx: &mut gpui::TestAppContext,
    ) {
        let core = FakeCore::start("ssh-readback");
        let text = "deploy@server.example.com";
        let identities = format!("/api/ssh-identities?machine={MACHINE}");
        core.route("GET", &identities, FakeReply::raw(200, KEYS));
        core.route(
            "GET",
            &format!("{identities}&destination=deploy%40server.example.com"),
            FakeReply::raw(200, KEYS),
        );
        core.route(
            "POST",
            "/api/ssh-destinations/check",
            FakeReply::raw(200, KNOWN),
        );
        core.route(
            "POST",
            "/api/agents/deployer/grant",
            FakeReply::raw(200, ""),
        );
        core.enqueue(
            "GET",
            "/api/agents/deployer/access",
            FakeReply::raw(500, ""),
        );
        core.route(
            "GET",
            "/api/agents/deployer/access",
            FakeReply::raw(200, ACCESS),
        );
        let (window, mut visual) = open(cx, &core);
        wait_until(&mut visual, window, TEST_TIMEOUT, |pane, _| {
            pane.ssh.supported == Some(true)
        });
        window
            .update(&mut visual, |pane, _, cx| {
                pane.ssh_field()
                    .unwrap()
                    .update(cx, |field, cx| field.set_value(text, cx));
            })
            .unwrap();
        window
            .update(&mut visual, |pane, _, cx| pane.check_ssh(cx))
            .unwrap();
        wait_until(&mut visual, window, TEST_TIMEOUT, |pane, _| {
            matches!(pane.ssh.form.as_ref().unwrap().step, Step::Reviewed(_))
        });
        window
            .update(&mut visual, |pane, _, cx| {
                let seq = pane.ssh.form.as_ref().unwrap().seq;
                pane.choose_ssh(seq, Choice::Key(0), cx);
                let seq = pane.ssh.form.as_ref().unwrap().seq;
                pane.send_ssh(seq, Action::Grant, cx);
                pane.send_ssh(seq, Action::Grant, cx);
                pane.fold = None;
            })
            .unwrap();
        wait_until(&mut visual, window, TEST_TIMEOUT, |pane, _| {
            pane.sending.is_none()
        });
        window
            .update(&mut visual, |pane, _, cx| {
                let form = pane.ssh.form.as_ref().unwrap();
                assert!(matches!(form.step, Step::RetryRead(_)));
                assert_eq!(form.field.read(cx).value(), text);
                let notice = pane.notice.as_ref().unwrap();
                assert!(notice.refused && notice.text.contains(text));
                pane.fold = Some(agents::Fold::Docker);
                pane.send_ssh(form.seq, Action::ReadAgain, cx);
            })
            .unwrap();
        wait_until(&mut visual, window, TEST_TIMEOUT, |pane, _| {
            pane.ssh.form.is_none()
        });
        assert_eq!(
            core.requests()
                .iter()
                .filter(|r| r.path.ends_with("/grant"))
                .count(),
            1
        );
        close_window(&mut visual, window);
    }

    #[gpui::test]
    fn a_grant_reply_overtaken_by_a_list_read_still_confirms_the_sign_in(
        cx: &mut gpui::TestAppContext,
    ) {
        let core = FakeCore::start("ssh-overtaken");
        let (window, mut visual) = open(cx, &core);
        window
            .update(&mut visual, |pane, _, cx| {
                let mut reviewed = review(KNOWN);
                reviewed.selected = Some(0);
                let request = reviewed
                    .request("deploy@server.example.com", MACHINE, false)
                    .unwrap();
                let record: AgentAccess = serde_json::from_str(ACCESS).unwrap();
                let seq = pane.ssh.form.as_ref().unwrap().seq;
                let started = pane.next_fetch_seq();
                // The list read began later and landed first.
                let later = pane.next_fetch_seq();
                let model = pane.model.as_mut().unwrap();
                let mut listed = model.overview.clone();
                listed.agents[0].access.revision = record.revision;
                let _ = model.read_overview_seq(listed, later);
                let record = Outcome::Record(Box::new(record));
                pane.settle_ssh("deployer", seq, started, request, record, cx);
                assert!(pane.ssh.form.is_none() && pane.notice.is_none());
            })
            .unwrap();
        close_window(&mut visual, window);
    }
}
