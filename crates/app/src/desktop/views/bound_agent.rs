//! A native card whose saved registration and connection never change.

mod lifecycle;

use super::{Target as Row, agent, in_flight::Out, list, ui};
use crate::desktop::{
    agent_status::{AgentState, LiveAgents, Status},
    design::{colors, tokens},
};
use agent_interface_model::{AgentSection, View};
use agent_interface_roster::{
    library_snapshots::{self, Kind},
    profiles::{
        Connection, Error as ProfileError, access,
        runtime_context::{self, Target},
    },
    views::{Agent, Part, content},
};
use gpui::{Context, Task, Window, div, prelude::*, px};
use std::{
    cell::Cell,
    collections::HashSet,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

#[derive(Clone)]
struct Reader {
    connection: Connection,
    name: String,
    registration: String,
    target: Option<Target>,
}

impl Reader {
    /// Reads the section; once `live` turns false, its section and catalog
    /// reads stop waiting.
    fn read(
        &mut self,
        section: AgentSection,
        live: &dyn Fn() -> bool,
    ) -> Result<Agent, runtime_context::Error> {
        let mut agent = match self.target.as_ref().map(|target| target.refresh()) {
            // The same registration may have moved to another CLI, which a
            // target refuses: it is inspected anew.
            None | Some(Err(runtime_context::Error::Invalid)) => {
                let inspection = runtime_context::inspect(
                    self.connection.clone(),
                    &self.name,
                    Some(&self.registration),
                )?;
                self.target = Some(inspection.target);
                inspection.agent
            }
            Some(refreshed) => refreshed?,
        };
        let part = match section {
            AgentSection::Skills => Part::Skills,
            AgentSection::Policies => Part::Policies,
            AgentSection::Usage => Part::Usage,
            _ => Part::Card,
        };
        // A section's own read failing leaves the card; the section says why.
        let _ = content::agent_part(&self.connection, &part, &mut agent, live);
        if let Some(Ok(loadout)) = &mut agent.skills
            && !loadout.skills.is_empty()
            && live()
        {
            attach_skill_artifacts(&self.connection, &mut loadout.skills, live);
        }
        Ok(agent)
    }
}

/// Give each store skill the identity the profile's skill catalog lists for
/// it, so opening its row reads that skill's own snapshot. The preview names a
/// skill but carries no identity; a skill the catalog cannot match opens
/// without a snapshot.
fn attach_skill_artifacts(
    connection: &Connection,
    skills: &mut [agent_interface_roster::views::Skill],
    live: &dyn Fn() -> bool,
) {
    let Ok(catalog) = library_snapshots::list(connection, Kind::Skill, live) else {
        return;
    };
    for skill in skills {
        if let Some(entry) = catalog
            .iter()
            .find(|entry| entry.name == skill.name && entry.path == skill.path)
        {
            skill.artifact_id = entry
                .artifact
                .as_ref()
                .map(|artifact| artifact.id().to_owned());
        }
    }
}

/// A skill or policy row the person chose, for the pane to open in its reader
/// with the agent as the card last read it.
pub(super) struct Opened {
    pub target: Row,
    pub agent: Agent,
    pub section: AgentSection,
}

/// The session of a run's view the person chose, to open beside the card.
pub(super) struct RunView(pub agent_interface_model::Attachment);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Removal {
    None,
    Confirming,
    Running,
    Done,
}

impl Card {
    /// Escape while a removal or a run's stop waits to be confirmed keeps
    /// the agent or the run; returns whether it did.
    pub(super) fn keep_on_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if let agent::RunStop::Confirming(run) = &self.run_stop {
            // A confirm whose row is gone, or not drawn, keeps nothing.
            let shown = self.section == AgentSection::Overview
                && self.removal != Removal::Done
                && self.error.is_none()
                && self
                    .snapshot
                    .as_ref()
                    .is_some_and(|agent| agent.background.is_some())
                && self
                    .agents
                    .runs_of(&self.registration)
                    .active()
                    .iter()
                    .any(|each| each.run_id == *run && each.stop_requested_at.is_none());
            self.run_stop = agent::RunStop::None;
            if shown {
                cx.notify();
                return true;
            }
        }
        if self.removal == Removal::Confirming {
            self.removal = Removal::None;
        } else {
            return false;
        }
        cx.notify();
        true
    }
}

/// The card's registration is no longer the agent under this name.
const REPLACED: &str =
    "This agent was removed or replaced. Reopen it from Team if it is still listed.";

fn removal_refusal(error: ProfileError) -> &'static str {
    match error {
        ProfileError::RegistrationChanged => REPLACED,
        ProfileError::Refused(409) => "This agent is still running. Try again in a moment.",
        ProfileError::Refused(401 | 403) => "This profile refused to remove the agent.",
        ProfileError::Refused(_) => "The profile could not remove this agent.",
        _ => error
            .home_refusal()
            .unwrap_or("The workspace profile connection is unavailable."),
    }
}

/// Remove the agent only if it is still the registration the card shows. The
/// provider checks the registration again on stop and delete, so a replacement
/// made after this check is refused rather than removed.
fn remove_checked(
    connection: &Connection,
    name: &str,
    registration: &str,
) -> Result<(), &'static str> {
    match runtime_context::inspect(connection.clone(), name, Some(registration)) {
        Ok(_) => connection
            .remove_agent(name, registration)
            .map_err(removal_refusal),
        // No agent has this name any more, so there is nothing to remove.
        Err(runtime_context::Error::Unsupported) => Ok(()),
        Err(runtime_context::Error::RegistrationChanged) => Err(REPLACED),
        Err(_) => Err("Couldn't confirm this is the same agent. Try again."),
    }
}

pub(super) struct Card {
    pub(super) selection: std::cell::RefCell<super::selection::Selection>,
    connection: Connection,
    /// The profile's roster, whose book of runs the Overview lists.
    agents: LiveAgents,
    /// The registration this card shows; removal checks it first.
    registration: String,
    removal: Removal,
    /// False while its pane shows a reader over it.
    pub(super) shown: bool,
    removal_error: Option<&'static str>,
    in_flight: Out,
    /// Stop was chosen and waits to be confirmed.
    confirming_stop: bool,
    /// What came of a background run's stop.
    run_notice: Option<String>,
    /// The line of a start, stop or restart, which the roster can take away.
    pub(super) notices: super::Notices,
    /// A background run the person is asking to stop.
    run_stop: agent::RunStop,
    /// Runs asked to stop from this card, which offer no Stop again while
    /// the roster has yet to show it.
    stops_sent: HashSet<String>,
    reader: Option<Reader>,
    snapshot: Option<Agent>,
    section: AgentSection,
    name: String,
    error: Option<&'static str>,
    visible: Rc<Cell<bool>>,
    /// Seconds since the last read began; `u64::MAX` before the first.
    waited: u64,
    /// A refresh requested while a read was in flight, replayed immediately
    /// on completion if the card is still visible and shown.
    pending_refresh: bool,
    /// Redraws the card when an age it shows changes.
    clock: super::Clock,
    /// Moves on when the card no longer wants the read in flight: its
    /// section changed, or it was covered, hidden or removed. That read stops
    /// waiting and its result is dropped.
    generation: Arc<AtomicU64>,
    _poll: Option<Task<()>>,
}

fn poll_cadence(section: AgentSection) -> u64 {
    match section {
        AgentSection::Skills | AgentSection::Policies => 30,
        AgentSection::Usage => 15,
        _ => 3,
    }
}

fn should_poll(visible: bool, shown: bool, removal: Removal) -> bool {
    visible && shown && removal != Removal::Done
}

fn should_start_initial_read(can_poll: bool, started: bool, in_flight: bool) -> bool {
    can_poll && !started && !in_flight
}

fn take_refresh_reader(reader: &mut Option<Reader>, pending_refresh: &mut bool) -> Option<Reader> {
    if let Some(reader) = reader.take() {
        *pending_refresh = false;
        Some(reader)
    } else {
        *pending_refresh = true;
        None
    }
}

/// Whether the card still wants a read started under `started`.
fn wanted(generation: &AtomicU64, started: u64) -> bool {
    generation.load(Ordering::SeqCst) == started
}

/// A finished read: whether to show its result, and whether to read again at
/// once while the card can poll: always after dropping a read it no longer
/// wanted, otherwise when a refresh waited for this one.
fn finish_read(
    pending_refresh: &mut bool,
    generation: &AtomicU64,
    started: u64,
    can_poll: bool,
) -> (bool, bool) {
    let current = wanted(generation, started);
    let pending = std::mem::take(pending_refresh);
    (current, can_poll && (!current || pending))
}

impl Card {
    pub fn new(
        connection: Connection,
        agents: LiveAgents,
        view: &View,
        visible: Rc<Cell<bool>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = view.agent.clone().expect("validated agent view");
        let registration = view
            .registration_id
            .clone()
            .expect("validated registration");
        let mut card = Self {
            selection: Default::default(),
            connection: connection.clone(),
            agents,
            registration: registration.clone(),
            removal: Removal::None,
            shown: true,
            removal_error: None,
            in_flight: Out::default(),
            confirming_stop: false,
            run_notice: None,
            notices: Default::default(),
            run_stop: agent::RunStop::None,
            stops_sent: HashSet::new(),
            reader: Some(Reader {
                connection,
                name: name.clone(),
                registration,
                target: None,
            }),
            snapshot: None,
            section: view.section.unwrap_or_default(),
            name,
            error: None,
            visible,
            waited: u64::MAX,
            pending_refresh: false,
            clock: super::Clock::default(),
            generation: Arc::default(),
            _poll: None,
        };
        // Defer the initial read until after the caller applies the real window
        // visibility: a card created in a hidden window starts with visible = true
        // provisionally until layout updates it.
        card._poll = Some(cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |card, cx| {
                card._poll = None;
                if should_start_initial_read(
                    card.can_poll(),
                    card.waited != u64::MAX,
                    card.reader.is_none(),
                ) {
                    card.refresh(cx);
                } else if card.can_poll() {
                    card.ensure_polling(cx);
                }
            });
        }));
        card
    }

    fn can_poll(&self) -> bool {
        should_poll(self.visible.get(), self.shown, self.removal)
    }

    /// Stop the read in flight, if any, and drop its result.
    pub(super) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    fn ensure_polling(&mut self, cx: &mut Context<Self>) {
        if !self.can_poll() || self._poll.is_some() {
            return;
        }
        // Sleep-first: the caller already triggered an immediate read when
        // waking or switching sections, and hidden cards exit cleanly without
        // burning a background timer.
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(3)).await;
                let keep = this.update(cx, |card, cx| {
                    if !card.can_poll() {
                        card._poll = None;
                        return false;
                    }
                    card.waited = card.waited.saturating_add(3);
                    if card.waited >= poll_cadence(card.section) {
                        card.refresh(cx);
                    }
                    true
                });
                if !matches!(keep, Ok(true)) {
                    return;
                }
            }
        }));
    }

    fn open_row(&mut self, target: Row, cx: &mut Context<Self>) {
        if let Some(agent) = &self.snapshot {
            cx.emit(Opened {
                target,
                agent: agent.clone(),
                section: self.section,
            });
        }
    }

    fn open_view(&mut self, session: String, cx: &mut Context<Self>) {
        let Some(agent) = &self.snapshot else { return };
        let remote_profile = agent
            .machine
            .as_ref()
            .and_then(|m| m.remote_profile(self.connection.identity()));
        cx.emit(RunView(crate::desktop::pane_open::profile_attachment(
            &self.connection,
            session,
            remote_profile,
        )));
    }

    /// Asking a run to stop takes a confirm; the stop is sent under the
    /// card's registration, and what came of it shows as a notice.
    fn stop_step(&mut self, step: agent::StopStep, cx: &mut Context<Self>) {
        let run_id = match step {
            agent::StopStep::Ask(run_id) => {
                if !matches!(self.run_stop, agent::RunStop::Asking(_)) {
                    self.run_stop = agent::RunStop::Confirming(run_id);
                }
                cx.notify();
                return;
            }
            agent::StopStep::Keep => {
                self.run_stop = agent::RunStop::None;
                cx.notify();
                return;
            }
            agent::StopStep::Confirm(run_id) => run_id,
        };
        if self.run_stop != agent::RunStop::Confirming(run_id.clone()) {
            return;
        }
        self.run_stop = agent::RunStop::Asking(run_id.clone());
        let run_id_sent = run_id.clone();
        let connection = self.connection.clone();
        let name = self.name.clone();
        let registration = self.registration.clone();
        let work = cx
            .background_executor()
            .spawn(async move { connection.stop_run(&name, &registration, &run_id) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |card, cx| {
                card.run_stop = agent::RunStop::None;
                card.run_notice = Some(match result {
                    Ok(stopped) => {
                        // Earlier ones the roster no longer shows unasked go.
                        let runs = card.agents.runs_of(&card.registration);
                        let unasked = |id: &String| {
                            runs.active()
                                .iter()
                                .any(|run| run.run_id == *id && run.stop_requested_at.is_none())
                        };
                        card.stops_sent.retain(unasked);
                        card.stops_sent.insert(run_id_sent);
                        agent::stop_notice(&stopped)
                    }
                    Err(access::Failure::Refused(refusal)) => refusal.message,
                    Err(access::Failure::Connection(
                        agent_interface_roster::profiles::Error::Invalid,
                    )) => {
                        "Agent Interface Core's reply couldn't be read, so whether the run stopped couldn't be confirmed."
                            .into()
                    }
                    Err(_) => "Couldn't reach the profile's service.".into(),
                });
                card.refresh(cx);
                if card.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Runs only after the person confirmed it. A closed pane still finishes the
    /// removal it asked for; only the result goes unseen.
    fn remove(&mut self, cx: &mut Context<Self>) {
        if self.removal != Removal::Confirming {
            return;
        }
        self.removal = Removal::Running;
        self.removal_error = None;
        let connection = self.connection.clone();
        let name = self.name.clone();
        let registration = self.registration.clone();
        let work = super::apart("agent-lifecycle", move || {
            remove_checked(&connection, &name, &registration)
        });
        cx.spawn(async move |this, cx| {
            let result = match work {
                Some(reply) => reply.await.unwrap_or(Err(
                    "Couldn't confirm the removal. Check Team before trying again.",
                )),
                None => Err(super::NOT_SENT),
            };
            let _ = this.update(cx, |card, cx| {
                match result {
                    Ok(()) => {
                        card.removal = Removal::Done;
                        card.invalidate();
                        card._poll = None;
                        card.snapshot = None;
                        card.error = None;
                    }
                    Err(message) => {
                        card.removal = Removal::None;
                        card.removal_error = Some(message);
                    }
                }
                // Kept while hidden and drawn on show.
                if card.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// End the question whether to stop the agent.
    pub(super) fn keep_running(&mut self) {
        self.confirming_stop = false;
    }

    /// After a roster update, end the question if the agent is no longer
    /// running.
    pub(super) fn follow_stop(&mut self) {
        self.confirming_stop &=
            super::stop_stands(&self.agents, &self.name, Some(&self.registration));
    }

    fn set_section(&mut self, section: AgentSection, cx: &mut Context<Self>) {
        if self.section != section {
            self.section = section;
            if matches!(self.run_stop, agent::RunStop::Confirming(_)) {
                self.run_stop = agent::RunStop::None;
            }
            self.invalidate();
            self.refresh(cx);
            cx.notify();
        }
    }

    /// Whether the card is drawn rather than covered by a reader; back in
    /// view, it reads at once.
    pub(super) fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.shown != shown {
            self.shown = shown;
            if shown {
                self.refresh(cx);
            } else {
                // Shown again, it is drawn afresh and asks again.
                self.invalidate();
                self._poll = None;
                self.pending_refresh = false;
                self.confirming_stop = false;
                self.clock = super::Clock::default();
            }
        }
    }

    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        if !self.can_poll() {
            self._poll = None;
            self.pending_refresh = false;
            return;
        }
        // Restart the poll timer before checking whether a read is already in
        // flight, so waking during an in-flight read still resumes polling.
        self.ensure_polling(cx);
        let Some(mut reader) = take_refresh_reader(&mut self.reader, &mut self.pending_refresh)
        else {
            return;
        };
        let section = self.section;
        let generation = self.generation.clone();
        let started = generation.load(Ordering::SeqCst);
        self.waited = 0;
        // Keep the pinned target even if the worker cannot start.
        let previous = reader.clone();
        let work = crate::desktop::profile_reads::owned(cx, &self.connection, move || {
            let live = || wanted(&generation, started);
            let result = if live() {
                reader.read(section, &live)
            } else {
                Err(runtime_context::Error::Unavailable)
            };
            (reader, result)
        });
        cx.spawn(async move |this, cx| {
            let (reader, result) = work.await.unwrap_or((
                previous,
                Err(runtime_context::Error::Connection(
                    ProfileError::Unavailable,
                )),
            ));
            let _ = this.update(cx, |card, cx| {
                card.reader = Some(reader);
                if card.removal == Removal::Done {
                    card.pending_refresh = false;
                    return;
                }
                let can_poll = card.can_poll();
                let (current, again) = finish_read(
                    &mut card.pending_refresh,
                    &card.generation,
                    started,
                    can_poll,
                );
                if !current {
                    // The card stopped wanting this read while it ran, even if
                    // it came back to the same section: read afresh instead.
                    if again {
                        card.refresh(cx);
                    }
                    return;
                }
                let (snapshot, error) = match result {
                    Ok(mut agent) => {
                        super::settle_agent(&mut agent, card.snapshot.as_ref());
                        (Some(agent), None)
                    }
                    // The profile's line says it, and what was read stays.
                    Err(runtime_context::Error::Connection(error)) if error.home_is_away() => {
                        (card.snapshot.clone(), None)
                    }
                    // A refused/replaced registration must not leave a card
                    // looking current under a different agent's live state.
                    Err(error) => (
                        None,
                        Some(match error {
                            runtime_context::Error::RegistrationChanged => REPLACED,
                            runtime_context::Error::Unsupported => {
                                "This agent is no longer available."
                            }
                            _ => "The original agent's profile context is unavailable.",
                        }),
                    ),
                };
                // An agent that stopped or is gone has nothing left to stop.
                card.confirming_stop &= snapshot
                    .as_ref()
                    .is_some_and(|agent| card.status(agent).state != AgentState::Offline);
                // An unchanged read must not redraw the window.
                // Kept while hidden; showing the pane draws it.
                if card.snapshot != snapshot || card.error != error {
                    card.snapshot = snapshot;
                    card.error = error;
                    if card.visible.get() && card.shown {
                        cx.notify();
                    }
                }
                if again {
                    card.refresh(cx);
                }
            });
        })
        .detach();
    }
}

impl Drop for Card {
    // A closed card's read in flight stops rather than running out its time.
    fn drop(&mut self) {
        self.invalidate();
    }
}

impl gpui::EventEmitter<Opened> for Card {}
impl gpui::EventEmitter<RunView> for Card {}
impl gpui::EventEmitter<super::Leave> for Card {}

impl super::selection::Selectable for Card {
    fn selection(&self) -> &std::cell::RefCell<super::selection::Selection> {
        &self.selection
    }
}

impl Render for Card {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::Clock::begin();
        let drawn = super::selection::blocks(self, cx, |cx| self.draw(cx))
            .child(super::selection::events(cx));
        self.clock.end(self.visible.clone(), cx);
        drawn
    }
}

impl Card {
    /// Whether the agent that the roster has under the name is the card's own;
    /// none while it does not say which that is.
    fn is_listed(&self) -> Option<bool> {
        let listed = self.agents.registration_id(&self.name)?;
        Some(listed == self.registration)
    }

    /// How the agent is as the card last read it, as far as anybody knows.
    fn status(&self, agent: &Agent) -> Rc<Status> {
        let state = AgentState::from_runtime(&agent.state);
        let source = agent.state_source.as_deref();
        let status = Rc::new(Status::from_stale(state, source, &agent.evidence));
        // What the roster knows is of the agent that has the name now.
        if self.is_listed() != Some(true) {
            return status;
        }
        self.agents.judged(&self.name, status)
    }

    fn draw(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let mut body = list("bound-agent-card").gap(px(t.space.s8));
        let asked = self.notices.iter().next().map(|line| &line.text);
        for (message, close, of_run) in [
            (asked, "bound-agent-notice-dismiss", false),
            (
                self.run_notice.as_ref(),
                "bound-agent-run-notice-dismiss",
                true,
            ),
        ] {
            let Some(message) = message else {
                continue;
            };
            body = body.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s8))
                    .px(px(t.space.s14))
                    .child(
                        ui::text(div().flex_1().min_w_0().text_color(c.text_2), &t.text.row)
                            .child(super::selection::text(self, message, cx)),
                    )
                    .child(
                        ui::icon_button(close, "x")
                            .debug_selector(move || close.into())
                            .on_click(cx.listener(move |card, _, _, cx| {
                                if of_run {
                                    card.run_notice = None;
                                } else {
                                    card.notices.dismiss(&card.registration);
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        if let Some(message) = self.removal_error {
            body = body.child(
                ui::text(div().text_color(c.text), &t.text.row)
                    .child(super::selection::text(self, message, cx)),
            );
        }
        if self.removal == Removal::Confirming {
            body = body
                .child(ui::group_note(format!(
                    "Remove {}? Its session stops and it leaves this profile. Its private folder, with its conversations, stays on its machines. Your project folder and files stay too: Agent Interface Core removes only the skill links it added there.",
                    self.name
                )))
                .child(
                    ui::button("bound-agent-remove-confirm", "Remove agent", ui::Button::Danger)
                        .on_click(cx.listener(|card, _, _, cx| card.remove(cx))),
                )
                .child(
                    ui::button("bound-agent-remove-keep", "Keep agent", ui::Button::Secondary)
                        .on_click(cx.listener(|card, _, _, cx| {
                            card.removal = Removal::None;
                            cx.notify();
                        })),
                );
        }
        if self.removal == Removal::Done {
            let done = "This agent was removed from the profile. Its private folder stays on its machines. Your project folder and files stay too: Agent Interface Core removed only the skill links it added there.";
            body = body.child(
                ui::text(div().text_color(c.muted), &t.text.row)
                    .child(super::selection::text(self, done, cx)),
            );
        } else if let Some(message) = self.error {
            body = body.child(
                ui::text(div().text_color(c.muted), &t.text.row)
                    .child(super::selection::text(self, message, cx)),
            );
        } else if let Some(agent) = self
            .snapshot
            .as_ref()
            .filter(|_| self.section != AgentSection::Overview)
        {
            let section = match self.section {
                AgentSection::Connections => agent::connections(self, agent, cx),
                AgentSection::Skills => agent::skills_section(agent, cx, Self::open_row),
                AgentSection::Policies => agent::policies_section(agent, cx, Self::open_row),
                _ => agent::usage_section(self, agent, cx),
            };
            body = body.child(section);
        } else if let Some(agent) = &self.snapshot
            && self.section == AgentSection::Overview
        {
            // The card reads the agent itself, so its details are its state's.
            // Its runs come from the profile's roster, which the stream wakes.
            let runs = self.agents.runs_of(&self.registration);
            let local_id = self.connection.identity().installation_id.as_str();
            let (machines, machines_read) = self.agents.machines();
            let multi_machine = self.agents.is_multi_machine(&[])
                || agent
                    .machine
                    .as_ref()
                    .is_some_and(|machine| machine.id != local_id);
            let machine_label = multi_machine.then(|| match &agent.machine {
                Some(machine) if machine.id == local_id => {
                    let name = self.agents.machine_display_name(machine);
                    format!("{name} · this machine")
                }
                Some(machine) => {
                    let name = self.agents.machine_display_name(machine);
                    let presence = crate::desktop::agent_groups::machine_presence(
                        &machine.id,
                        &machines,
                        machines_read,
                    );
                    format!("{name} · {}", presence.label())
                }
                None => "Never started".into(),
            });

            let status = self.status(agent);
            body = body.children(status.silence.as_ref().map(|why| {
                ui::text(div().text_color(c.muted), &t.text.body)
                    .debug_selector(|| "bound-agent-silence".into())
                    .px(px(t.space.s18))
                    .pt(px(t.space.s16))
                    .child(super::selection::text(self, why, cx))
            }));
            body = body.child(agent::overview(
                self,
                agent,
                status.state,
                &runs,
                machine_label,
                cx,
                agent::RunActions {
                    open_view: Self::open_view,
                    stop: Self::stop_step,
                    stopping: &self.run_stop,
                    sent: &self.stops_sent,
                },
            ));
        } else {
            body = body
                .child(ui::text(div().text_color(c.muted), &t.text.row).child("Reading agent…"));
        }
        let mut nav = div()
            .id("bound-agent-sections")
            .flex()
            .flex_shrink_0()
            .items_end()
            .gap(px(t.space.s2))
            .h(px(t.size.view_toolbar))
            .px(px(t.space.s10))
            .overflow_x_scroll()
            .border_b(px(t.size.hairline))
            .border_color(c.line);
        for section in AgentSection::ALL {
            nav = nav.child(
                agent::tab(
                    format!("bound-agent-section-{}", section.as_str()).into(),
                    agent::label(section),
                    section == self.section,
                )
                .on_click(cx.listener(move |card, _, _, cx| card.set_section(section, cx))),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(c.surface)
            .child(
                ui::view_header_led(
                    Some(
                        ui::icon_button("card-leave", "layout-grid")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(super::Leave))),
                    ),
                    "user",
                    self.name.clone(),
                )
                // In a narrow pane its actions go to a second line, not out of sight.
                .h_auto()
                .min_h(px(t.size.pane_header))
                .flex_wrap()
                .gap_y(px(t.space.s4))
                .py(px(t.space.s4))
                .children(
                    self.snapshot
                        .as_ref()
                        .map(|agent| ui::badge(agent.runtime.clone())),
                )
                .children(
                    self.snapshot
                        .as_ref()
                        .map(|agent| ui::agent_status(&self.status(agent))),
                )
                // Core starts and restarts whoever has the name now.
                .when_some(
                    self.snapshot.as_ref().filter(|_| {
                        self.removal == Removal::None && self.is_listed() != Some(false)
                    }),
                    |header, agent| {
                        let ready = !self.in_flight.any();
                        let may_stop = !self.in_flight.holds_stop(self.agents.runs(&self.name));
                        if self.status(agent).state == AgentState::Offline {
                            header
                                .child(
                                    ui::segment_if(ready, "bound-agent-resume", "Resume", false)
                                        .debug_selector(|| "bound-agent-resume".into())
                                        .when(!ready, |el| el.opacity(0.4))
                                        .on_click(cx.listener(|card, _, _, cx| {
                                            card.run_lifecycle(
                                                super::TeamAgentAction::Start { resume: true },
                                                cx,
                                            );
                                        }))
                                        .map(ui::keep_double_click),
                                )
                                .child(
                                    ui::segment_if(ready, "bound-agent-start", "Start", false)
                                        .debug_selector(|| "bound-agent-start".into())
                                        .when(!ready, |el| el.opacity(0.4))
                                        .on_click(cx.listener(|card, _, _, cx| {
                                            card.run_lifecycle(
                                                super::TeamAgentAction::Start { resume: false },
                                                cx,
                                            );
                                        }))
                                        .map(ui::keep_double_click),
                                )
                        } else {
                            let header = header.when(!self.restarting(), |header| {
                                header.child(
                                    ui::segment_if(ready, "bound-agent-restart", "Restart", false)
                                        .debug_selector(|| "bound-agent-restart".into())
                                        .when(!ready, |el| el.opacity(0.4))
                                        .tooltip(|_, cx| {
                                            cx.new(|_| ui::Tip::new("Starts a new session")).into()
                                        })
                                        .on_click(cx.listener(|card, _, _, cx| {
                                            card.run_lifecycle(
                                                super::TeamAgentAction::Restart { resume: false },
                                                cx,
                                            );
                                        }))
                                        .map(ui::keep_double_click),
                                )
                            });
                            // Stop asks for a confirm in its place.
                            if self.confirming_stop {
                                header
                                    .child(
                                        ui::segment("bound-agent-stop-confirm", "", false)
                                            .debug_selector(|| "bound-agent-stop-confirm".into())
                                            // It stands where Stop was.
                                            .on_click(ui::fresh_click(cx.listener(
                                                |card, _, _, cx| {
                                                    card.run_lifecycle(
                                                        super::TeamAgentAction::Stop,
                                                        cx,
                                                    );
                                                },
                                            )))
                                            // On the label: a segment's hover
                                            // sets its own colour.
                                            .child(
                                                div()
                                                    .text_color(c.attention_text)
                                                    .child("Stop agent"),
                                            )
                                            .map(ui::keep_double_click),
                                    )
                                    .child(
                                        ui::segment("bound-agent-stop-keep", "Keep", false)
                                            .on_click(cx.listener(|card, _, _, cx| {
                                                card.keep_running();
                                                cx.notify();
                                            }))
                                            .map(ui::keep_double_click),
                                    )
                            } else {
                                header.child(
                                    ui::segment_if(may_stop, "bound-agent-stop", "Stop", false)
                                        .debug_selector(|| "bound-agent-stop".into())
                                        .when(!may_stop, |el| el.opacity(0.4))
                                        .on_click(cx.listener(|card, _, _, cx| {
                                            let runs = card.agents.runs(&card.name);
                                            card.confirming_stop = !card.in_flight.holds_stop(runs);
                                            cx.notify();
                                        }))
                                        .map(ui::keep_double_click),
                                )
                            }
                        }
                    },
                )
                .child(
                    ui::segment("bound-agent-refresh", "Refresh", false)
                        .debug_selector(|| "bound-agent-refresh".into())
                        .on_click(cx.listener(|card, _, _, cx| {
                            card.run_notice = None;
                            // The answer to what is still out goes to its line.
                            if !card.in_flight.any() {
                                card.notices.dismiss(&card.registration);
                            }
                            card.refresh(cx);
                            cx.notify();
                        }))
                        .map(ui::keep_double_click),
                )
                .when(self.removal == Removal::None, |header| {
                    header.child(
                        ui::segment("bound-agent-remove", "Remove", false)
                            .on_click(cx.listener(|card, _, _, cx| {
                                card.removal = Removal::Confirming;
                                card.confirming_stop = false;
                                card.removal_error = None;
                                cx.notify();
                            }))
                            .map(ui::keep_double_click),
                    )
                }),
            )
            .child(nav)
            .child(body)
    }
}

#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests;
