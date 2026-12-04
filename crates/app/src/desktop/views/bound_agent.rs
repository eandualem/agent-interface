//! A native card whose saved registration and connection never change.

use super::{Target as Row, agent, list, ui};
use crate::desktop::{
    agent_status::{AgentState, LiveAgents, Status},
    design::{colors, tokens},
};
use agent_interface_core::{AgentSection, View};
use agent_interface_roster::{
    library_snapshots::{self, Kind},
    profiles::{
        Connection, Error as ProfileError,
        runtime_context::{self, Target},
    },
    views::{Agent, Part, content},
};
use gpui::{Context, Task, Window, div, prelude::*, px};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

struct Reader {
    connection: Connection,
    name: String,
    registration: String,
    target: Option<Target>,
}

#[derive(PartialEq)]
struct Snapshot {
    agent: Agent,
}

impl Reader {
    /// Reads the section; once `live` turns false, its section and catalog
    /// reads stop waiting.
    fn read(
        &mut self,
        section: AgentSection,
        live: &dyn Fn() -> bool,
    ) -> Result<Snapshot, runtime_context::Error> {
        let mut agent = if let Some(target) = &self.target {
            target.refresh()?
        } else {
            let inspection = runtime_context::inspect(
                self.connection.clone(),
                &self.name,
                Some(&self.registration),
            )?;
            self.target = Some(inspection.target);
            inspection.agent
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
        Ok(Snapshot { agent })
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
pub(super) struct RunView(pub String);

/// The agent's state as the card last read it.
fn state(agent: &Agent) -> AgentState {
    AgentState::from_runtime(&agent.state)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Removal {
    None,
    Confirming,
    Running,
    Done,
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
        _ => "The workspace profile connection is unavailable.",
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
    connection: Connection,
    /// The profile's roster, whose book of runs the Overview lists.
    agents: LiveAgents,
    /// The registration this card shows; removal checks it first.
    registration: String,
    removal: Removal,
    /// False while its pane shows a reader over it.
    pub(super) shown: bool,
    removal_error: Option<&'static str>,
    action_in_flight: bool,
    action_notice: Option<String>,
    reader: Option<Reader>,
    snapshot: Option<Snapshot>,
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

fn take_refresh_reader(
    reader: &mut Option<Reader>,
    pending_refresh: &mut bool,
    can_poll: bool,
) -> Option<Reader> {
    if !can_poll {
        *pending_refresh = false;
        return None;
    }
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
            connection: connection.clone(),
            agents,
            registration: registration.clone(),
            removal: Removal::None,
            shown: true,
            removal_error: None,
            action_in_flight: false,
            action_notice: None,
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
        if let Some(snapshot) = &self.snapshot {
            cx.emit(Opened {
                target,
                agent: snapshot.agent.clone(),
                section: self.section,
            });
        }
    }

    fn open_view(&mut self, session: String, cx: &mut Context<Self>) {
        cx.emit(RunView(session));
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
        let work = cx
            .background_executor()
            .spawn(async move { remove_checked(&connection, &name, &registration) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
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

    fn run_lifecycle(&mut self, action: super::TeamAgentAction, cx: &mut Context<Self>) {
        if self.action_in_flight || self.removal == Removal::Done {
            return;
        }
        self.action_in_flight = true;
        let connection = self.connection.clone();
        let name = self.name.clone();
        let registration = self.registration.clone();
        self.action_notice = Some(match action {
            super::TeamAgentAction::Start { resume: true } => format!("Resuming {name}…"),
            super::TeamAgentAction::Start { resume: false } => format!("Starting {name}…"),
            super::TeamAgentAction::Stop => format!("Stopping {name}…"),
            super::TeamAgentAction::Restart { .. } => format!("Restarting {name}…"),
        });
        let work = cx.background_executor().spawn(async move {
            match action {
                super::TeamAgentAction::Start { resume } => {
                    connection.start_agent(&name, resume).roster_message()
                }
                super::TeamAgentAction::Stop => {
                    connection.stop_agent(&name, Some(&registration)).message()
                }
                super::TeamAgentAction::Restart { resume } => {
                    connection.restart_agent(&name, resume).message()
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let message = work.await;
            let _ = this.update(cx, |card, cx| {
                card.action_in_flight = false;
                card.action_notice = Some(message);
                card.refresh(cx);
                if card.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn set_section(&mut self, section: AgentSection, cx: &mut Context<Self>) {
        if self.section != section {
            self.section = section;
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
        let Some(mut reader) =
            take_refresh_reader(&mut self.reader, &mut self.pending_refresh, true)
        else {
            return;
        };
        let section = self.section;
        let generation = self.generation.clone();
        let started = generation.load(Ordering::SeqCst);
        self.waited = 0;
        let work = cx.background_executor().spawn(async move {
            let result = reader.read(section, &|| wanted(&generation, started));
            (reader, result)
        });
        cx.spawn(async move |this, cx| {
            let (reader, result) = work.await;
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
                    Ok(mut snapshot) => {
                        let previous = card.snapshot.as_ref().map(|previous| &previous.agent);
                        super::settle_agent(&mut snapshot.agent, previous);
                        (Some(snapshot), None)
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

impl Render for Card {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::Clock::begin();
        let drawn = self.draw(cx).into_any_element();
        self.clock.end(self.visible.clone(), cx);
        drawn
    }
}

impl Card {
    fn draw(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let mut body = list("bound-agent-card").gap(px(t.space.s8));
        if let Some(message) = &self.action_notice {
            body = body.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(t.space.s8))
                    .px(px(t.space.s14))
                    .child(
                        ui::text(div().flex_1().min_w_0().text_color(c.text_2), &t.text.row)
                            .child(message.clone()),
                    )
                    .child(ui::icon_button("bound-agent-notice-dismiss", "x").on_click(
                        cx.listener(|card, _, _, cx| {
                            card.action_notice = None;
                            cx.notify();
                        }),
                    )),
            );
        }
        if let Some(message) = self.removal_error {
            body = body.child(ui::text(div().text_color(c.text), &t.text.row).child(message));
        }
        if self.removal == Removal::Confirming {
            body = body
                .child(ui::group_note(format!(
                    "Remove {}? Its session stops and it leaves this profile. Your project folder and files stay. Agent Backbone removes only the skill links it added.",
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
            let done = "This agent was removed from the profile. Your project folder and files stay. Agent Backbone removed only the skill links it added.";
            body = body.child(ui::text(div().text_color(c.muted), &t.text.row).child(done));
        } else if let Some(message) = self.error {
            body = body.child(ui::text(div().text_color(c.muted), &t.text.row).child(message));
        } else if let Some(snapshot) = self.snapshot.as_ref().filter(|_| {
            !matches!(
                self.section,
                AgentSection::Overview | AgentSection::Permissions
            )
        }) {
            let section = match self.section {
                AgentSection::Connections => agent::connections(&snapshot.agent),
                AgentSection::Skills => {
                    agent::skills_section(&snapshot.agent, cx, Some(Self::open_row))
                }
                AgentSection::Policies => {
                    agent::policies_section(&snapshot.agent, cx, Some(Self::open_row))
                }
                _ => agent::usage_section(&snapshot.agent),
            };
            body = body.child(section);
        } else if let Some(snapshot) = &self.snapshot
            && self.section == AgentSection::Overview
        {
            // The card reads the agent itself, so its details are its state's.
            // Its runs come from the profile's roster, which the stream wakes.
            let runs = self.agents.runs_of(&self.registration);
            let local_id = self.connection.identity().installation_id.as_str();
            let (machines, machines_read) = self.agents.machines();
            let multi_machine = self.agents.is_multi_machine(&[])
                || snapshot
                    .agent
                    .machine
                    .as_ref()
                    .is_some_and(|machine| machine.id != local_id);
            let machine_label = multi_machine.then(|| match &snapshot.agent.machine {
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
            // A run's view is on the tmux server of its agent's machine.
            let here = snapshot
                .agent
                .machine
                .as_ref()
                .is_none_or(|machine| machine.id == local_id);
            body = body.child(agent::overview(
                &snapshot.agent,
                state(&snapshot.agent),
                &runs,
                machine_label,
                cx,
                here.then_some(Self::open_view),
            ));
        } else if self.snapshot.is_some() {
            // The service reports no permissions of an agent's runtime.
            body = body.child(
                ui::text(div().text_color(c.muted), &t.text.row)
                    .child("Runtime permission inspection is unsupported."),
            );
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
                    String::new(),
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
                ui::view_header("user", self.name.clone())
                    .children(
                        self.snapshot
                            .as_ref()
                            .map(|snapshot| ui::badge(snapshot.agent.runtime.clone())),
                    )
                    .children(self.snapshot.as_ref().map(|snapshot| {
                        ui::agent_status(&Status::from_stale(
                            state(&snapshot.agent),
                            snapshot.agent.state_source.as_deref(),
                            &snapshot.agent.evidence,
                        ))
                    }))
                    .when_some(
                        self.snapshot
                            .as_ref()
                            .filter(|_| self.removal == Removal::None),
                        |header, snapshot| {
                            let agent_state = state(&snapshot.agent);
                            if agent_state == AgentState::Offline {
                                header
                                    .child(
                                        ui::segment("bound-agent-resume", "Resume", false)
                                            .when(self.action_in_flight, |el| el.opacity(0.4))
                                            .on_click(cx.listener(|card, _, _, cx| {
                                                card.run_lifecycle(
                                                    super::TeamAgentAction::Start { resume: true },
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        ui::segment("bound-agent-start", "Start", false)
                                            .when(self.action_in_flight, |el| el.opacity(0.4))
                                            .on_click(cx.listener(|card, _, _, cx| {
                                                card.run_lifecycle(
                                                    super::TeamAgentAction::Start { resume: false },
                                                    cx,
                                                );
                                            })),
                                    )
                            } else {
                                header
                                    .child(
                                        ui::segment("bound-agent-restart", "Restart", false)
                                            .when(self.action_in_flight, |el| el.opacity(0.4))
                                            .on_click(cx.listener(|card, _, _, cx| {
                                                card.run_lifecycle(
                                                    super::TeamAgentAction::Restart {
                                                        resume: false,
                                                    },
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        ui::segment("bound-agent-stop", "Stop", false)
                                            .when(self.action_in_flight, |el| el.opacity(0.4))
                                            .on_click(cx.listener(|card, _, _, cx| {
                                                card.run_lifecycle(
                                                    super::TeamAgentAction::Stop,
                                                    cx,
                                                );
                                            })),
                                    )
                            }
                        },
                    )
                    .child(
                        ui::segment("bound-agent-refresh", "Refresh", false).on_click(cx.listener(
                            |card, _, _, cx| {
                                card.action_notice = None;
                                card.refresh(cx);
                                cx.notify();
                            },
                        )),
                    )
                    .when(self.removal == Removal::None, |header| {
                        header.child(ui::segment("bound-agent-remove", "Remove", false).on_click(
                            cx.listener(|card, _, _, cx| {
                                card.removal = Removal::Confirming;
                                card.removal_error = None;
                                cx.notify();
                            }),
                        ))
                    }),
            )
            .child(nav)
            .child(body)
    }
}

#[cfg(test)]
mod tests;
