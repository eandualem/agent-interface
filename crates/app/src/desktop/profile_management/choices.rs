//! Explicit first-agent choices in one captured profile and operator context.
//! As a profile's guide, the same choices are the second first-run screen:
//! a name, the tool it runs in, Start, and the rest under More options.
use super::{Open, Ticket, setup, ui};
use crate::{
    desktop::{
        design::{colors, tokens},
        name::{NameEvent, NameField},
        onboarding::{
            install::{self, home_relative},
            probe,
        },
    },
    profiles::{Client, journal, setup_controller::Controller},
};
use agent_interface_roster::{
    MachineState, ProfileMachine,
    profiles::{
        AddError, Connection, Error as ProfileError, Profile,
        runtime_catalog::{Authentication, Catalog, Runtime},
        setup::{
            Agent, Brief, Prepared,
            start::{OwnedAgent, Start, Tools, place, repository},
        },
    },
};
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, PathPromptOptions, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

mod fallback;
mod render;
mod sandbox;
use self::fallback::{FallbackRecord, load_fallback_record};

pub(super) enum Event {
    Back,
    Recover,
    Submit,
    /// A guide is up: open its pane.
    Opened(Open),
}
enum State {
    Loading,
    /// Saved requests could not be checked, so new choices wait for recovery.
    Unchecked(Arc<Controller>),
    Ready {
        /// The setup journal, which a guide's start is saved in; Add agent
        /// starts with the service's own start and opens none.
        controller: Option<Arc<Controller>>,
        catalog: Catalog,
        /// Open first-agent requests of this profile: while there is one, a
        /// guide makes no new request.
        pending: usize,
    },
    Failed,
}
/// What another machine's tools are.
enum Elsewhere {
    Reading,
    Listed {
        catalog: Catalog,
        /// When that machine was checked, RFC 3339.
        checked_at: Option<String>,
    },
    /// They aren't listed, with Core's reason when it gave one: the
    /// profile's default tool starts.
    NotListed(Option<String>),
    /// Why they can't be known now, as the service says.
    Refused(String),
}
pub(super) struct Form {
    client: Client,
    library: PathBuf,
    profile: Profile,
    state: State,
    name: Entity<NameField>,
    brief: Entity<NameField>,
    custom_brief: bool,
    /// A repository the agent watches, as `owner/name`, under the Rust service.
    repository: Entity<NameField>,
    /// Where the agent works on another machine, as typed: `owner/name` or
    /// a folder there.
    place: Entity<NameField>,
    /// The profile's machines, this one first, when there is another.
    machines: Vec<ProfileMachine>,
    /// The profile's agents, read with its machines: a start on another
    /// machine under one of their names would move that agent instead.
    agents: Vec<String>,
    /// Another machine chosen, by its full ID; `None` is this one.
    machine: Option<String>,
    /// What that machine's tools are, once read.
    elsewhere: Option<Elsewhere>,
    /// Counts reads of another machine's tools: only the latest one's
    /// answer is shown.
    tools_read: u64,
    _fields: Vec<Subscription>,
    project: Option<PathBuf>,
    runtime: Option<String>,
    model: Option<String>,
    greeting: bool,
    /// Make the first agent the profile's orchestrator: on for a profile's first
    /// agent, which the person may switch off, and off for any other agent.
    orchestrator: bool,
    /// What Submit asks the Rust service to start.
    served: Option<setup::Request>,
    error: Option<&'static str>,
    ticket: Ticket,
    finished: bool,
    /// The name last filled in from the folder, kept until the person edits it.
    folder_name: Option<String>,
    /// What that name came from, as its note says.
    named_from: &'static str,
    /// Model, instructions, greeting and orchestrator are open.
    more: bool,
    /// What leaving the form is called where it is shown.
    skip: &'static str,
    /// This is a profile's first agent: its guide, which starts named and
    /// with a folder made for it, both shown and editable in place.
    guide: bool,
    /// The guide is part of first run, which has nothing to go back to.
    first: bool,
    /// First run's close control, for Tab order when the form is in onboarding.
    close_focus: Option<FocusHandle>,
    /// Agent tools being installed or updated from their cards: none while it
    /// runs, or why it failed.
    installing: BTreeMap<String, Option<String>>,
    /// Select this tool once the catalog shows it ready, after an install.
    select: Option<String>,
    /// The profile's verified connection, to read which tools are signed in.
    connection: Option<Connection>,
    /// What each tool last reported about its sign-in, read once.
    accounts: BTreeMap<String, Authentication>,
    /// The guide's start, while it runs or after it stopped.
    start: Option<(Entity<setup::Pane>, Vec<Subscription>)>,
    /// The person consented to starting unsandboxed after a sandbox refusal.
    unsandboxed: bool,
    /// The unsandboxed fallback start is running.
    fallback_running: bool,
    /// Why the unsandboxed fallback did not start.
    fallback_error: Option<String>,
    /// The recovery record of the fallback attempt that may have changed Core.
    fallback_record: Option<FallbackRecord>,
    /// Set when the form leaves, so the fallback worker stops before new writes.
    fallback_cancel: Arc<AtomicBool>,
    /// Counts fallback starts so a late answer after leaving is ignored.
    fallback_ticket: Ticket,
    /// The captured Core executable quoted for a repair command, when its path
    /// can be represented safely as shell text.
    core_command: Option<String>,
    /// The sandbox warning's inline repair help is open.
    sandbox_help: bool,
    /// The inline sandbox command just copied, for Copy/Copied feedback.
    copied_sandbox: Option<&'static str>,
    /// The revision of the start's saved request after which the tools and
    /// open setups were last read again.
    refreshed: Option<u64>,
    /// Something was changed since the start stopped, so Try again sends the
    /// new choices rather than the same request.
    changed: bool,
    /// The person picked a tool. Unlike `changed`, a start never clears it,
    /// so a later account read never swaps it for a signed-in one.
    picked: bool,
    pub focus: FocusHandle,
}
impl EventEmitter<Event> for Form {}
impl Form {
    pub fn new(
        client: Client,
        library: PathBuf,
        profile: Profile,
        skip: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (name, brief, repository, place) = Self::name_fields(window, cx);
        let fields = Self::field_subscriptions([&name, &brief, &repository, &place], cx);
        let core_command = core_command(client.executable());
        let fallback_record = load_fallback_record(&library, &profile.item().profile_id);
        let mut form = Self {
            client,
            library,
            profile,
            state: State::Loading,
            name,
            brief,
            custom_brief: false,
            repository,
            place,
            machines: Vec::new(),
            agents: Vec::new(),
            machine: None,
            elsewhere: None,
            tools_read: 0,
            _fields: fields,
            project: None,
            runtime: None,
            model: None,
            greeting: true,
            orchestrator: false,
            served: None,
            error: None,
            ticket: Ticket::default(),
            finished: false,
            folder_name: None,
            named_from: FROM_FOLDER,
            more: false,
            skip,
            guide: false,
            first: false,
            close_focus: None,
            installing: BTreeMap::new(),
            select: None,
            connection: None,
            accounts: BTreeMap::new(),
            start: None,
            unsandboxed: false,
            fallback_running: false,
            fallback_error: None,
            fallback_record,
            fallback_cancel: Arc::new(AtomicBool::new(false)),
            fallback_ticket: Ticket::default(),
            core_command,
            sandbox_help: false,
            copied_sandbox: None,
            refreshed: None,
            changed: false,
            picked: false,
            focus: cx.focus_handle(),
        };
        form.load(false, cx);
        form.read_machines(cx);
        form
    }
    /// The form's text fields, empty.
    fn name_fields(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (
        Entity<NameField>,
        Entity<NameField>,
        Entity<NameField>,
        Entity<NameField>,
    ) {
        (
            cx.new(|cx| NameField::filter(window, cx)),
            cx.new(|cx| NameField::feedback(window, cx)),
            cx.new(|cx| NameField::bare("", window, cx)),
            cx.new(|cx| NameField::bare("", window, cx)),
        )
    }

    /// React to edits in the form's fields, so stale choices are cleared.
    fn field_subscriptions(
        fields: [&Entity<NameField>; 4],
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let [name, brief, repository, place] = fields;
        let typed = cx.subscribe(place, |form: &mut Self, _, event: &NameEvent, cx| {
            if let NameEvent::Changed(_) = event {
                form.changed_choices();
                let typed = form.place.read(cx).value().to_owned();
                form.name_from(place_name(&typed), named_from(&typed), cx);
                cx.notify()
            }
        });
        [name, brief, repository]
            .into_iter()
            .map(|field| {
                // Only an edit changes the request; a click or caret move doesn't.
                cx.subscribe(field, |form: &mut Self, _, event: &NameEvent, cx| {
                    if let NameEvent::Changed(_) = event {
                        form.changed_choices();
                        cx.notify()
                    }
                })
            })
            .chain([typed])
            .collect()
    }

    /// A choice the start read changed: the next start sends new choices, and
    /// any unsandboxed consent or fallback error belonged to the old ones.
    fn changed_choices(&mut self) {
        self.changed = true;
        self.unsandboxed = false;
        self.fallback_error = None;
        self.sandbox_help = false;
        self.copied_sandbox = None;
    }

    /// Show or hide the sandbox warning's inline repair help.
    fn toggle_sandbox_help(&mut self, cx: &mut Context<Self>) {
        if self.finished {
            return;
        }
        self.sandbox_help = !self.sandbox_help;
        self.copied_sandbox = None;
        cx.notify();
    }

    /// Read the profile's machines and agents, to offer another machine. A
    /// read that fails, or a profile of one machine, leaves the form as it
    /// was before machines could be chosen.
    fn read_machines(&mut self, cx: &mut Context<Self>) {
        let profile = self.profile.clone();
        // A later load, or Check again, makes this read's answer stale.
        let ticket = self.ticket.0.clone();
        let work = cx.background_executor().spawn(async move {
            let connection = profile.connect().ok()?;
            let local = connection.identity().installation_id.clone();
            let machines = machine_choices(connection.machines().ok()?, &local);
            // No other machine now: applied too, so the row goes.
            if machines.is_empty() {
                return Some((machines, Vec::new()));
            }
            Some((machines, connection.agent_names().ok()?))
        });
        cx.spawn(async move |this, cx| {
            let Some((machines, agents)) = work.await else {
                return;
            };
            let _ = this.update(cx, |form, cx| {
                if !form.ticket_live(&ticket, cx) {
                    return;
                }
                if form.guide {
                    return;
                }
                // A machine no longer listed, or no longer online, is never
                // kept as the choice: the form goes back to this machine.
                if form.machine.is_some() && !still_listed(form.machine.as_deref(), &machines) {
                    form.machine = None;
                    form.elsewhere = None;
                    form.model = None;
                    form.runtime = form
                        .catalog()
                        .and_then(|catalog| first_choice(catalog, false));
                    form.changed_choices();
                }
                form.machines = machines;
                form.agents = agents;
                cx.notify();
            });
        })
        .detach();
    }
    /// The tools of the machine chosen: this one's, or another's once listed.
    fn catalog(&self) -> Option<&Catalog> {
        match (&self.state, &self.machine, &self.elsewhere) {
            (State::Ready { catalog, .. }, None, _) => Some(catalog),
            (State::Ready { .. }, Some(_), Some(Elsewhere::Listed { catalog, .. })) => {
                Some(catalog)
            }
            _ => None,
        }
    }
    /// The name of the machine chosen, when it is another.
    fn elsewhere_name(&self) -> Option<String> {
        let id = self.machine.as_ref()?;
        self.machines
            .iter()
            .find(|machine| &machine.id == id)
            .map(|machine| {
                super::super::agent_groups::machine_display_name(&machine.name, &machine.id)
            })
    }
    /// Choose where the agent starts: this machine (`None`) or another
    /// online one. Another tool list applies, so the tool starts over. The
    /// machine already chosen, clicked after its tools couldn't be read,
    /// reads them again.
    fn choose_machine(&mut self, clicked: Option<String>, cx: &mut Context<Self>) {
        let again = clicked.is_some()
            && clicked == self.machine
            && matches!(self.elsewhere, Some(Elsewhere::Refused(_)));
        if !self.choose_machine_allowed(again, clicked.as_deref(), cx) {
            return;
        }
        self.changed_choices();
        self.runtime = None;
        self.model = None;
        self.elsewhere = None;
        // A name the form filled in follows the new choice; a typed one stays.
        if !again {
            let (offers, from) = match self.machine {
                None => (self.project.as_deref().and_then(folder_name), FROM_FOLDER),
                Some(_) => {
                    let typed = self.place.read(cx).value();
                    (place_name(typed), named_from(typed))
                }
            };
            let current = self.name.read(cx).value().to_owned();
            if let Some(name) = refilled(&current, self.folder_name.as_deref(), offers) {
                self.name.update(cx, |field, cx| field.set_value(&name, cx));
                self.folder_name = Some(name).filter(|name| !name.is_empty());
                self.named_from = from;
            }
        }
        let Some(machine) = self.machine.clone() else {
            self.runtime = self
                .catalog()
                .and_then(|catalog| first_choice(catalog, false));
            cx.notify();
            return;
        };
        self.elsewhere = Some(Elsewhere::Reading);
        self.tools_read += 1;
        let read_at = self.tools_read;
        let name = self.elsewhere_name().unwrap_or_default();
        let profile = self.profile.clone();
        let asked = machine.clone();
        let work = cx.background_executor().spawn(async move {
            profile
                .connect()
                .map_err(AddError::from)
                .and_then(|connection| connection.machine_tools(&asked))
        });
        cx.spawn(async move |this, cx| {
            let read = work.await;
            let _ = this.update(cx, |form, cx| {
                if form.finished
                    || !accepts_read(form.tools_read, read_at, form.machine.as_deref(), &machine)
                {
                    return;
                }
                form.elsewhere = Some(match read {
                    Ok(Tools::Listed {
                        catalog,
                        checked_at,
                    }) => {
                        form.runtime = first_choice(&catalog, false);
                        Elsewhere::Listed {
                            catalog,
                            checked_at,
                        }
                    }
                    Ok(Tools::NotListed(reason)) => Elsewhere::NotListed(reason),
                    Err(AddError::Refused(why)) => Elsewhere::Refused(why),
                    Err(AddError::NeedsPro(feature)) => {
                        Elsewhere::Refused(feature.needs_pro().into())
                    }
                    Err(AddError::Connection(_)) => {
                        Elsewhere::Refused(format!("{name}'s tools could not be read."))
                    }
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    /// Read the profile's tools and open setups. `keep` leaves what is shown,
    /// and the chosen tool, in place until the new read arrives.
    fn load(&mut self, keep: bool, cx: &mut Context<Self>) {
        if self.finished {
            return;
        }
        if !keep {
            self.state = State::Loading;
            self.runtime = None;
            self.model = None;
        }
        self.error = None;
        let ticket = self.ticket.begin();
        let worker = ticket.clone();
        let client = self.client.clone();
        let directory = self.library.clone();
        let expected = self.profile.expected_identity();
        let setup = self.guide;
        let work = cx.background_executor().spawn(async move {
            let identity = expected.map_err(|_| "This profile has no ready instance for setup.")?;
            load_choices(client, directory, &identity, setup, &|| {
                worker.load(Ordering::Acquire)
            })
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |form, cx| {
                if !form.ticket_live(&ticket, cx) {
                    return;
                }
                match result {
                    Ok(state) => {
                        // Start on a tool that's ready to work: one just
                        // installed, else the one already chosen, else a
                        // signed-in one, else any that can run, else none.
                        if let State::Ready { catalog, .. } = &state {
                            let setup = form.guide;
                            let ready = |id: &String| {
                                catalog
                                    .items()
                                    .iter()
                                    .any(|r| &r.id == id && eligible(r, setup))
                            };
                            let before = form.runtime.clone();
                            let kept = before.clone().filter(ready);
                            form.runtime = form
                                .select
                                .take()
                                .filter(ready)
                                .or(kept)
                                .or_else(|| first_choice(catalog, setup));
                            // After a start, another tool is another request:
                            // Try again sends what the screen now shows.
                            if form.start.is_some() && form.runtime != before {
                                form.changed_choices();
                            }
                            if form.model.as_ref().is_some_and(|model| {
                                !catalog.items().iter().any(|r| {
                                    Some(&r.id) == form.runtime.as_ref() && r.models.contains(model)
                                })
                            }) {
                                form.model = None;
                            }
                        }
                        form.state = state;
                        form.read_accounts(cx);
                    }
                    Err(error) => {
                        // A refresh that fails keeps what was read before, and
                        // with it the way to an earlier, open request.
                        if !(keep && matches!(form.state, State::Ready { .. })) {
                            form.state = State::Failed;
                        }
                        form.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
    pub fn controller(&self) -> Option<Arc<Controller>> {
        match &self.state {
            State::Unchecked(controller) => Some(controller.clone()),
            State::Ready { controller, .. } => controller.clone(),
            _ => None,
        }
    }
    /// What Submit asks the Rust service to start, for `setup::Pane::served`.
    pub fn take_served(&mut self) -> Option<setup::Request> {
        self.served.take()
    }
    fn runtime(&self) -> Option<&Runtime> {
        self.catalog()?
            .items()
            .iter()
            .find(|r| Some(&r.id) == self.runtime.as_ref() && eligible(r, self.guide))
    }
    /// Make this a profile's first agent, its orchestrator: named "orchestrator", with a
    /// folder of its own, both shown and editable in place. `first` is set
    /// during first run, where there is nothing to go back to.
    pub fn as_guide(
        &mut self,
        first: bool,
        connection: Option<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.guide = true;
        self.orchestrator = true;
        self.first = first;
        self.connection = connection;
        // Read again as a guide's: its start is saved before it runs.
        self.load(false, cx);
        self.name = cx.new(|cx| NameField::bare(GUIDE, window, cx));
        self._fields.push(
            cx.subscribe(&self.name, |form: &mut Self, _, event: &NameEvent, cx| {
                if let NameEvent::Changed(_) = event {
                    form.changed_choices();
                    cx.notify()
                }
            }),
        );
    }

    /// Read which installed tools are signed in, once each, so a guide's
    /// cards can say so. The service reads only whether a login is stored.
    fn read_accounts(&mut self, cx: &mut Context<Self>) {
        let (Some(connection), State::Ready { catalog, .. }) =
            (self.connection.clone(), &self.state)
        else {
            return;
        };
        let ids: Vec<String> = catalog
            .items()
            .iter()
            .filter(|r| r.available && r.id != "shell" && !self.accounts.contains_key(&r.id))
            .map(|r| r.id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        let work = cx
            .background_executor()
            .spawn(async move { super::read_accounts(&connection, ids) });
        cx.spawn(async move |this, cx| {
            let read = work.await;
            let _ = this.update(cx, |form, cx| {
                form.accounts.extend(read);
                // Prefer a signed-in tool while the person hasn't chosen and
                // nothing has started, so Try again matches what is shown.
                if !form.changed
                    && !form.picked
                    && form.start.is_none()
                    && let State::Ready { catalog, .. } = &form.state
                    && let Some(id) = catalog
                        .items()
                        .iter()
                        .find(|r| {
                            eligible(r, form.guide)
                                && form.accounts.get(&r.id) == Some(&Authentication::Authenticated)
                        })
                        .map(|r| r.id.clone())
                {
                    form.runtime = Some(id);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Let first-run Tab order reach the onboarding window's close control.
    pub fn set_close_focus(&mut self, focus: FocusHandle, cx: &mut Context<Self>) {
        self.close_focus = Some(focus);
        cx.notify();
    }

    /// The form's visible fields, in Tab order, without the close control.
    fn visible_fields(&self, cx: &gpui::App) -> Vec<FocusHandle> {
        let mut fields = vec![self.name.read(cx).focus.clone()];
        if self.guide {
            if self.custom_brief {
                fields.push(self.brief.read(cx).focus.clone());
            }
        } else {
            if self.machine.is_some() {
                fields.push(self.place.read(cx).focus.clone());
            }
            if self.more {
                fields.push(self.repository.read(cx).focus.clone());
            }
        }
        fields
    }

    /// Tab and Shift-Tab through the visible fields and, in onboarding, Close.
    pub fn cycle_focus(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut fields = self.visible_fields(cx);
        if let Some(close) = &self.close_focus {
            fields.push(close.clone());
        }
        let at = fields.iter().position(|handle| handle.is_focused(window));
        let next = match (at, back) {
            (Some(at), true) => (at + fields.len() - 1) % fields.len(),
            (Some(at), false) => (at + 1) % fields.len(),
            (None, true) => fields.len() - 1,
            (None, false) => 0,
        };
        let target = fields[next].clone();
        window.focus(&target, cx);
        true
    }

    /// Focus the first or last visible field, coming back from Close.
    pub fn focus_edge(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let fields = self.visible_fields(cx);
        let Some(target) = (if back { fields.last() } else { fields.first() }).cloned() else {
            return false;
        };
        window.focus(&target, cx);
        true
    }

    fn toggle_more(&mut self, cx: &mut Context<Self>) {
        if !self.locked(cx) {
            self.more = !self.more;
            cx.notify();
        }
    }

    fn set_custom_brief(&mut self, own: bool, cx: &mut Context<Self>) {
        if !self.locked(cx) {
            self.custom_brief = own;
            self.changed_choices();
            cx.notify();
        }
    }

    fn toggle_greeting(&mut self, expected: &Arc<AtomicBool>, cx: &mut Context<Self>) {
        if self.ticket_live(expected, cx) {
            self.greeting = !self.greeting;
            self.changed_choices();
            cx.notify();
        }
    }

    fn toggle_orchestrator(&mut self, expected: &Arc<AtomicBool>, cx: &mut Context<Self>) {
        if self.ticket_live(expected, cx) {
            self.orchestrator = !self.orchestrator;
            self.changed_choices();
            cx.notify();
        }
    }

    /// The guide's name field, for focus on arrival.
    pub fn name_focus(&self, cx: &gpui::App) -> FocusHandle {
        self.name.read(cx).focus.clone()
    }

    /// The guide is starting: its choices wait.
    pub fn busy(&self, cx: &gpui::App) -> bool {
        self.fallback_running
            || self
                .start
                .as_ref()
                .is_some_and(|(pane, _)| pane.read(cx).starting())
    }

    /// Whether the current start pane recorded a sandbox refusal.
    fn sandbox_failure(&self, cx: &Context<Self>) -> bool {
        self.start
            .as_ref()
            .is_some_and(|(pane, _)| pane.read(cx).failure_code() == Some("sandbox_unavailable"))
    }

    /// Whether the current start was refused because this machine cannot
    /// sandbox the chosen tool and the choices still match that start.
    fn sandbox_refused(&self, cx: &Context<Self>) -> bool {
        !self.changed && self.sandbox_failure(cx)
    }

    /// Choose the previous or next tool that can run.
    fn step_tool(&mut self, step: isize, cx: &mut Context<Self>) {
        let Some(catalog) = self.catalog() else {
            return;
        };
        let ready: Vec<String> = catalog
            .items()
            .iter()
            .filter(|r| eligible(r, self.guide))
            .map(|r| r.id.clone())
            .collect();
        if ready.is_empty() {
            return;
        }
        let at = self
            .runtime
            .as_ref()
            .and_then(|id| ready.iter().position(|r| r == id));
        let next = match at {
            Some(at) => (at as isize + step).rem_euclid(ready.len() as isize) as usize,
            None => 0,
        };
        if choose_tool(&mut self.runtime, &mut self.model, &ready[next]) {
            self.changed_choices();
        }
        self.picked = true;
        cx.notify();
    }

    /// Check the tools again after one was installed outside the app. Its
    /// installer may have added a folder to the PATH, so read that first.
    fn recheck_tools(&mut self, cx: &mut Context<Self>) {
        let work = cx
            .background_executor()
            .spawn(async { probe::login_path() });
        cx.spawn(async move |this, cx| {
            let path_env = work.await;
            let _ = this.update(cx, |form, cx| {
                form.client = form.client.with_path(path_env.into());
                form.load(true, cx);
            });
        })
        .detach();
    }

    /// Install or update a tool with its official installer, using the PATH a
    /// terminal would have, then read the profile's tools again and pick it.
    fn install(&mut self, runtime: String, cx: &mut Context<Self>) {
        let Some(&(_, _, command)) = probe::TOOLS.iter().find(|(id, ..)| *id == runtime) else {
            return;
        };
        if self.installing.get(&runtime) == Some(&None) {
            return;
        }
        self.installing.insert(runtime.clone(), None);
        let work = cx.background_executor().spawn(async move {
            let outcome = install::tool(command, &probe::login_path());
            // An installer can add a folder to the PATH that wasn't there.
            (outcome, probe::login_path())
        });
        cx.spawn(async move |this, cx| {
            let (outcome, path_env) = work.await;
            let _ = this.update(cx, |form, cx| {
                form.client = form.client.with_path(path_env.into());
                match outcome {
                    install::Outcome::Failed(reason) => {
                        form.installing.insert(runtime, Some(reason));
                    }
                    install::Outcome::Done | install::Outcome::Opened => {
                        form.installing.remove(&runtime);
                        form.select = Some(runtime);
                        form.changed_choices();
                        form.picked = true;
                        form.load(true, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Start the guide, or after it stopped, try again: the same request when
    /// nothing changed and the provider allows it, else the new choices.
    fn start_guide(&mut self, cx: &mut Context<Self>) {
        if self.busy(cx) {
            return;
        }
        self.sandbox_help = false;
        self.copied_sandbox = None;
        // A refused sandbox closes the setup request: with consent, start the
        // agent unsandboxed through the service rather than another setup
        // request that would fail the same way.
        if self.sandbox_refused(cx) {
            if self.unsandboxed {
                self.start_unsandboxed(cx);
            }
            return;
        }
        // While the request a start saved is open, Try again sends that
        // request, whatever was changed since; a new one only once it is
        // closed, or cancelled or forgotten under Earlier setups.
        if let Some((pane, _)) = &self.start
            && pane.read(cx).saved_open().is_some()
        {
            if pane.update(cx, |pane, cx| pane.retry(cx)) {
                cx.notify();
            }
            return;
        }
        // Saved before it runs, so a lost answer is asked about again under
        // the same request.
        let Some(prepared) = self.prepare(&uuid::Uuid::now_v7().simple().to_string(), cx) else {
            return;
        };
        let Some(controller) = self.controller() else {
            return;
        };
        let pane = cx.new(|cx| setup::Pane::from_prepared(controller, prepared, self.skip, cx));
        let subscriptions = vec![
            cx.subscribe(&pane, |form, _, open: &Open, cx| {
                form.finished = true;
                form.ticket.cancel();
                cx.emit(Event::Opened(open.clone()));
            }),
            cx.observe(&pane, |form: &mut Self, pane, cx| {
                // After each result a start stops on, read the open setups
                // again: one left open shows under Earlier setups, and one
                // closed frees Start.
                let settled = pane.read(cx).settled();
                if read_again(form.refreshed, settled) {
                    form.refreshed = settled;
                    form.load(true, cx);
                }
                cx.notify()
            }),
        ];
        self.refreshed = None;
        self.start = Some((pane, subscriptions));
        self.changed = false;
        self.unsandboxed = false;
        self.fallback_error = None;
        self.error = None;
        cx.notify();
    }

    /// Where the agent works, and whether setup makes that folder: the one
    /// chosen, or for a guide, a folder of its own under ~/Agents.
    fn folder(&self, cx: &gpui::App) -> Option<(PathBuf, bool)> {
        if let Some(project) = &self.project {
            return Some((project.clone(), false));
        }
        let name = agent_name(self.name.read(cx).value());
        (self.guide && agent_interface_roster::valid_agent(&name))
            .then(|| std::env::var_os("HOME"))
            .flatten()
            .map(|home| (PathBuf::from(home).join("Agents").join(name), true))
    }

    /// The profile this form adds an agent to.
    pub fn profile_id(&self) -> &str {
        &self.profile.item().profile_id
    }
    fn prepare(&self, request_id: &str, cx: &Context<Self>) -> Option<Prepared> {
        if self.finished || self.name.read(cx).composing() || self.brief.read(cx).composing() {
            return None;
        }
        let State::Ready { catalog, .. } = &self.state else {
            return None;
        };
        let (project, create) = self.folder(cx)?;
        freeze(
            request_id,
            &self.profile,
            catalog,
            Selection {
                name: &agent_name(self.name.read(cx).value()),
                project: &project,
                create,
                runtime: self.runtime.as_deref()?,
                model: self.model.as_deref(),
                brief: self
                    .custom_brief
                    .then(|| self.brief.read(cx).value().trim()),
                greeting: self.greeting,
                orchestrator: self.orchestrator,
            },
        )
    }

    /// What the Rust service starts, and the folder to make for it first.
    fn served_start(&self, cx: &Context<Self>) -> Option<(Start, Option<PathBuf>)> {
        if self.finished || self.name.read(cx).composing() || self.repository.read(cx).composing() {
            return None;
        }
        let State::Ready { catalog, .. } = &self.state else {
            return None;
        };
        if self.place.read(cx).composing() {
            return None;
        }
        if let Some(machine) = &self.machine {
            return self.elsewhere_start(machine, cx).map(|start| (start, None));
        }
        if catalog.identity() != &self.profile.expected_identity().ok()? {
            return None;
        }
        let runtime = self.runtime()?;
        if self
            .model
            .as_ref()
            .is_some_and(|model| !runtime.models.contains(model))
        {
            return None;
        }
        let (folder, create) = self.folder(cx)?;
        let watch = self.repository.read(cx).value().trim();
        let start = Start::new(
            &agent_name(self.name.read(cx).value()),
            &folder,
            &runtime.id,
            self.model.as_deref(),
            (!watch.is_empty()).then_some(watch),
        )
        .ok()?;
        Some((start, create.then_some(folder)))
    }

    /// What starts on another machine: where it is typed, and nothing is
    /// made or checked on this one.
    fn elsewhere_start(&self, machine: &str, cx: &Context<Self>) -> Option<Start> {
        let name = agent_name(self.name.read(cx).value());
        if let Some(Elsewhere::Listed { catalog, .. }) = &self.elsewhere
            && catalog.identity() != &self.profile.expected_identity().ok()?
        {
            return None;
        }
        let runtime = elsewhere_tool(
            self.agents.contains(&name),
            self.elsewhere.as_ref(),
            self.runtime(),
            self.model.as_deref(),
        )?
        .map(|runtime| runtime.id.as_str());
        let watch = self.repository.read(cx).value().trim();
        Start::on_machine(
            &name,
            machine,
            self.place.read(cx).value(),
            runtime,
            runtime.and(self.model.as_deref()),
            (!watch.is_empty()).then_some(watch),
        )
        .ok()
    }

    /// What the screen shows, as a request to the Rust service.
    fn served_request(&self, request_id: String, cx: &Context<Self>) -> Option<setup::Request> {
        let (start, create) = self.served_start(cx)?;
        Some(setup::Request {
            profile: self.profile.clone(),
            connection: self.connection.clone(),
            start,
            create,
            request_id,
            elsewhere: self.elsewhere_name(),
        })
    }

    /// Whether Start can send what the screen shows.
    fn can_start(&self, cx: &Context<Self>) -> bool {
        let held = self.guide && matches!(self.state, State::Ready { pending, .. } if pending > 0);
        if self.sandbox_refused(cx) {
            return !held && self.fallback_ready(cx);
        }
        let saved_open = self
            .start
            .as_ref()
            .and_then(|(pane, _)| pane.read(cx).saved_open());
        may_start(saved_open, held, || {
            if !self.guide {
                self.served_start(cx).is_some()
            } else {
                // Any request ID of the form setup takes.
                self.prepare(&uuid::Uuid::now_v7().simple().to_string(), cx)
                    .is_some()
            }
        })
    }

    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        if self.locked(cx) {
            return;
        }
        if !matches!(self.state, State::Ready { .. }) {
            return;
        }
        let ticket = self.ticket.0.clone();
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Agent project folder".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = selection.await {
                let _ = this.update(cx, |form, cx| {
                    if !form.ticket_live(&ticket, cx) {
                        return;
                    }
                    if !matches!(form.state, State::Ready { .. }) {
                        return;
                    }
                    form.project = paths.into_iter().next().filter(|p| p.is_absolute());
                    form.changed_choices();
                    let name = form.project.as_deref().and_then(folder_name);
                    form.name_from(name, FROM_FOLDER, cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }
    fn name_from(&mut self, name: Option<String>, from: &'static str, cx: &mut Context<Self>) {
        let current = self.name.read(cx).value().to_owned();
        if !current.is_empty() && self.folder_name.as_deref() != Some(current.as_str()) {
            return;
        }
        let Some(name) = name else {
            return;
        };
        self.name.update(cx, |field, cx| field.set_value(&name, cx));
        self.folder_name = Some(name);
        self.named_from = from;
    }
    fn submit(&mut self, expected: &Arc<std::sync::atomic::AtomicBool>, cx: &mut Context<Self>) {
        // Enter and a click pass the same gate as the button shows.
        if !self.ticket.accepts(expected) || !self.can_start(cx) {
            return;
        }
        if self.guide {
            self.start_guide(cx);
            return;
        }
        // Add agent starts with the service's own start.
        let request_id = uuid::Uuid::now_v7().simple().to_string();
        let Some(request) = self.served_request(request_id, cx) else {
            return;
        };
        self.served = Some(request);
        self.finish(Event::Submit, cx);
    }
    /// Back from earlier setups: the choices stay, but a start that stopped
    /// may have been cancelled or forgotten there, so it and the open setups
    /// are read again and the next start is a new request.
    pub fn returned(&mut self, cx: &mut Context<Self>) {
        if self.busy(cx) {
            return;
        }
        self.start = None;
        self.refreshed = None;
        self.load(true, cx);
    }

    /// Show earlier setups. The form stays live behind them, so Back returns
    /// to it as it was.
    fn recover(&mut self, cx: &mut Context<Self>) {
        if !self.finished {
            cx.emit(Event::Recover);
        }
    }

    fn finish(&mut self, event: Event, cx: &mut Context<Self>) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.ticket.cancel();
        self.fallback_ticket.cancel();
        self.fallback_cancel.store(true, Ordering::Release);
        cx.emit(event);
    }
}
/// Whether Linux AppArmor restricts unprivileged user namespaces, which
/// Agent Interface Core's sandbox needs.
fn linux_userns_restricted() -> bool {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns")
            .is_ok_and(|value| value.trim() == "1")
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Whether this runs inside a WSL Linux distribution.
fn wsl_environment() -> bool {
    cfg!(target_os = "linux")
        && std::env::var_os("WSL_DISTRO_NAME").is_some_and(|name| !name.is_empty())
}

/// Quote the captured Core executable for a POSIX shell command. Prefer the
/// readable `"$HOME/..."` form when the executable lies under `$HOME`; else
/// single-quote the absolute path.
fn core_command(executable: &std::path::Path) -> Option<String> {
    let home = std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from);
    core_command_for(executable, home.as_deref())
}

fn core_command_for(
    executable: &std::path::Path,
    home: Option<&std::path::Path>,
) -> Option<String> {
    if let Some(suffix) = home.and_then(|home| executable.strip_prefix(home).ok()) {
        let suffix = suffix.to_str()?;
        if suffix.is_empty() {
            return Some("\"$HOME\"".to_owned());
        }
        let escaped = suffix
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('$', "\\$")
            .replace('`', "\\`");
        return Some(format!("\"$HOME/{escaped}\""));
    }
    let path = executable.to_str()?;
    Some(format!("'{}'", path.replace('\'', "'\\''")))
}

fn load_choices(
    client: Client,
    directory: PathBuf,
    identity: &agent_interface_roster::profiles::Identity,
    setup: bool,
    live: &dyn Fn() -> bool,
) -> Result<State, &'static str> {
    // A guide's start is saved in the setup journal first, so it waits for
    // a read of it; Add agent starts with the service's own start and needs
    // no journal at all.
    let (controller, pending) = if setup {
        let journal = journal::Journal::open(&directory.join("profile-setup"))
            .map_err(|_| "Private setup storage is unavailable.")?;
        let controller = Arc::new(Controller::new(journal, &client));
        let Ok(pending) = controller.pending(&identity.profile_id, live) else {
            return Ok(State::Unchecked(controller));
        };
        (Some(controller), pending.len())
    } else {
        (None, 0)
    };
    let catalog = client.served_runtimes(identity, live).map_err(
        |_| "The runtime catalog for this profile instance is unavailable. No setup was submitted.",
    )?;
    Ok(State::Ready {
        controller,
        catalog,
        pending,
    })
}
struct Selection<'a> {
    name: &'a str,
    project: &'a std::path::Path,
    /// Setup makes the folder: a guide's own, which doesn't exist yet.
    create: bool,
    runtime: &'a str,
    model: Option<&'a str>,
    /// Own instructions; `None` is the coordinating brief a fresh install starts with.
    brief: Option<&'a str>,
    greeting: bool,
    orchestrator: bool,
}
fn freeze(
    request_id: &str,
    profile: &Profile,
    catalog: &Catalog,
    choice: Selection<'_>,
) -> Option<Prepared> {
    if catalog.identity() != &profile.expected_identity().ok()? {
        return None;
    }
    let runtime = catalog
        .items()
        .iter()
        .find(|r| r.id == choice.runtime && eligible(r, true))?;
    if choice
        .model
        .is_some_and(|model| !runtime.models.iter().any(|m| m == model))
    {
        return None;
    }
    Prepared::first_agent(
        request_id,
        profile,
        Agent {
            name: choice.name.into(),
            directory: choice.project.into(),
            create_directory: choice.create,
            runtime: runtime.id.clone(),
            model: choice.model.map(str::to_owned),
            brief: match choice.brief {
                Some(text) => Brief::Text { text: text.into() },
                None => Brief::Template {
                    template: "orchestrator-v1".into(),
                },
            },
            orchestrator: choice.orchestrator,
        },
        // A tool that takes the default brief as its first turn already
        // greets, since that brief asks it to; custom instructions may not.
        choice.greeting
            && !(choice.brief.is_none() && BRIEF_AS_FIRST_TURN.contains(&runtime.id.as_str())),
    )
    .ok()
}
/// Whether the open setups are read again: after each result a start stops
/// on, which its saved revision tells apart from the last one read after.
fn read_again(last: Option<u64>, settled: Option<u64>) -> bool {
    settled.is_some() && settled != last
}
/// Tools that can't take a brief silently: Agent Interface Core sends it as the
/// agent's first turn, and the default brief asks it to greet.
const BRIEF_AS_FIRST_TURN: [&str; 1] = ["antigravity"];
/// The name a profile's first agent starts with.
const GUIDE: &str = "orchestrator";
/// A typed name as an agent name: spaces as hyphens.
fn agent_name(typed: &str) -> String {
    typed.split_whitespace().collect::<Vec<_>>().join("-")
}
/// What a name filled in for the agent came from: on another machine
/// (`elsewhere`) the repository or folder typed there, else the folder
/// chosen.
fn named_from(typed: &str) -> &'static str {
    match place(typed) {
        Some(agent_interface_roster::profiles::setup::start::Place::Repository(_)) => {
            "From the repository"
        }
        _ => FROM_FOLDER,
    }
}
/// The note under a name filled in from a folder.
const FROM_FOLDER: &str = "From the folder";
/// The agent name a repository or folder typed for another machine gives:
/// its last part, when that is a valid name.
fn place_name(typed: &str) -> Option<String> {
    let typed = typed.trim();
    place(typed)?;
    folder_name(std::path::Path::new(typed))
        .filter(|name| agent_interface_roster::valid_agent(name))
}
/// The name a machine change puts in the field, when it changes it: an
/// empty field, or the name the form filled in, `filled`, follows what the
/// new choice `offers`, and empties when that names nothing. A name the
/// person typed stays.
fn refilled(current: &str, filled: Option<&str>, offers: Option<String>) -> Option<String> {
    (current.is_empty() || filled == Some(current)).then(|| offers.unwrap_or_default())
}
/// A folder's name as an agent name: lower case, spaces as hyphens.
fn folder_name(path: &std::path::Path) -> Option<String> {
    let name = path
        .file_name()?
        .to_str()?
        .trim()
        .to_lowercase()
        .replace(' ', "-");
    (!name.is_empty()).then_some(name)
}
/// A text field of the Add agent form, in Tab order.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Name,
    /// Where it works on another machine.
    Place,
    Repository,
}
/// Where Tab goes from `at`: through the name, the place on another machine
/// and the repository, each when it is shown, back to the name. From no
/// field, or one no longer shown, the name.
#[cfg(test)]
fn next_field(at: Option<Field>, place: bool, repository: bool) -> Field {
    let shown: Vec<Field> = [
        Some(Field::Name),
        place.then_some(Field::Place),
        repository.then_some(Field::Repository),
    ]
    .into_iter()
    .flatten()
    .collect();
    at.and_then(|at| shown.iter().position(|field| *field == at))
        .map_or(Field::Name, |at| shown[(at + 1) % shown.len()])
}
/// The machines a person chooses from, this one (`local`) first, then in the
/// service's order: none unless there is another, and this one is listed.
fn machine_choices(mut machines: Vec<ProfileMachine>, local: &str) -> Vec<ProfileMachine> {
    let Some(at) = machines.iter().position(|machine| machine.id == local) else {
        return Vec::new();
    };
    if machines.len() < 2 {
        return Vec::new();
    }
    let this = machines.remove(at);
    machines.insert(0, this);
    machines
}
/// Whether another machine `chosen` can stay chosen with `machines`: still
/// one of them (after this one, the first) and online, as choosing it
/// needs. This machine (`None`) always can.
fn still_listed(chosen: Option<&str>, machines: &[ProfileMachine]) -> bool {
    chosen.is_none_or(|id| {
        machines
            .iter()
            .enumerate()
            .skip(1)
            .any(|(at, machine)| machine.id == id && choosable(at, machine))
    })
}
/// Whether `machine`, at `at` in the machine choices, can be chosen: this
/// one, the first, always; another only while it is online.
fn choosable(at: usize, machine: &ProfileMachine) -> bool {
    at == 0 || machine.state == MachineState::Online
}
/// Choose the machine `clicked`, `None` for this one, the first of
/// `machines`. Another must be online. Returns whether the choice changed.
fn switch_machine(
    chosen: &mut Option<String>,
    machines: &[ProfileMachine],
    clicked: Option<&str>,
) -> bool {
    if chosen.as_deref() == clicked {
        return false;
    }
    let open = still_listed(clicked, machines);
    if open {
        *chosen = clicked.map(str::to_owned);
    }
    open
}
/// Whether a start on another machine can go, and in which tool: `None`
/// while its name is `taken` in the profile or its tools are being read or
/// can't be known, else the tool chosen from those listed, or `Some(None)`,
/// the profile's default tool, where they aren't listed.
fn elsewhere_tool<'a>(
    taken: bool,
    tools: Option<&Elsewhere>,
    chosen: Option<&'a Runtime>,
    model: Option<&str>,
) -> Option<Option<&'a Runtime>> {
    if taken {
        return None;
    }
    match tools? {
        Elsewhere::Listed { .. } => {
            let runtime = chosen?;
            if model.is_some_and(|model| !runtime.models.iter().any(|m| m == model)) {
                return None;
            }
            Some(Some(runtime))
        }
        Elsewhere::NotListed(_) => Some(None),
        Elsewhere::Reading | Elsewhere::Refused(_) => None,
    }
}
/// Whether a read of `asked`'s tools, the `read_at`th, is still the one to
/// show: no later read began, and that machine is still the one chosen.
fn accepts_read(latest: u64, read_at: u64, chosen: Option<&str>, asked: &str) -> bool {
    latest == read_at && chosen == Some(asked)
}
/// The Runs in note where another machine's Core gave its reason for
/// not listing its tools.
fn older_note(why: &str) -> String {
    let why = why.trim_end().trim_end_matches('.');
    format!("{why}. It starts in the profile's default tool.")
}
/// Why another machine can't be chosen, under the Machine row.
fn unavailable(name: &str, state: MachineState, last_seen: Option<&str>, now: f64) -> String {
    if state != MachineState::Offline {
        return format!("{name}'s state isn't known, so it can't be chosen.");
    }
    let seen = last_seen
        .and_then(agent_interface_roster::views::epoch_seconds)
        .map_or_else(
            || "not heard from yet".to_owned(),
            |at| {
                format!(
                    "last seen {}",
                    super::super::agent_groups::relative_seen(now - at)
                )
            },
        );
    format!("{name} is offline ({seen}), so it can't be chosen.")
}
/// Choose the tool `clicked`. The one already chosen changes nothing; another
/// starts on its default model. Returns whether the choice changed.
fn choose_tool(runtime: &mut Option<String>, model: &mut Option<String>, clicked: &str) -> bool {
    if runtime.as_deref() == Some(clicked) {
        return false;
    }
    *runtime = Some(clicked.to_owned());
    *model = None;
    true
}
/// The tool a form starts on when nothing else says: a signed-in one, else
/// any that can run. `setup`: the agent starts through setup.
fn first_choice(catalog: &Catalog, setup: bool) -> Option<String> {
    let ready = || catalog.items().iter().filter(|r| eligible(r, setup));
    ready()
        .find(|r| r.authentication == Authentication::Authenticated)
        .or_else(|| ready().next())
        .map(|r| r.id.clone())
}
/// The tools a guide shows a card for: those setup starts a first agent in.
fn guide_tools(catalog: &Catalog) -> impl Iterator<Item = &Runtime> {
    catalog
        .items()
        .iter()
        .filter(|r| SETUP_RUNTIMES.contains(&r.id.as_str()))
}
/// What a guide's tool card says, and the action it offers.
fn guide_card(
    runtime: &Runtime,
    signed_in: bool,
    installing: Option<&Option<String>>,
) -> (&'static str, bool, bool, Option<&'static str>) {
    let installable = probe::TOOLS.iter().any(|(id, ..)| *id == runtime.id);
    match installing {
        Some(None) => ("Installing…", false, true, None),
        Some(Some(_)) => ("Couldn't install", true, false, Some("Try again")),
        None if !runtime.available => (
            "Not installed",
            false,
            false,
            installable.then_some("Install"),
        ),
        None if signed_in => ("Signed in", false, false, None),
        None => ("Sign in when it starts", false, false, None),
    }
}
/// Whether an agent can start in `runtime`. Through setup (`setup`), as a
/// guide starts: setup starts Claude Code, Codex and Antigravity only. Else
/// through the service's start, as Add agent starts one.
fn eligible(runtime: &Runtime, setup: bool) -> bool {
    if setup {
        return runtime.available && SETUP_RUNTIMES.contains(&runtime.id.as_str());
    }
    runtime.id != "shell" && runtime.available && runtime.launch_supported
}
/// The tools setup starts a first agent in.
const SETUP_RUNTIMES: [&str; 3] = ["claude", "codex", "antigravity"];
/// What a tool's card says about it: whether the agent can start signed in.
fn card_state(value: Authentication) -> &'static str {
    match value {
        Authentication::Authenticated => "Signed in",
        Authentication::NotAuthenticated => "Asks you to sign in",
        _ => "Ready",
    }
}
/// Whether Start may run, for its button and for Enter alike: a start's
/// open request is sent again, or nothing is; another open request of the
/// profile, `held`, holds a guide back until it is finished, cancelled or
/// forgotten under Earlier setups, as admission would refuse it anyway;
/// else the choices must make a request, which only then is tried.
fn may_start(saved_open: Option<bool>, held: bool, preparable: impl FnOnce() -> bool) -> bool {
    match saved_open {
        Some(sendable) => sendable,
        None => !held && preparable(),
    }
}
#[cfg(test)]
mod tests;
