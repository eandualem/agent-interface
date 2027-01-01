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
        sandbox_help::SandboxHelp,
        views::{FirstSignIn, SignInEnded, signed_in_as, start_blocked},
    },
    profiles::{Client, journal, setup_controller::Controller},
};
use agent_interface_roster::{
    MachineState, ProfileMachine,
    profiles::{
        AddError, Connection, Profile,
        runtime_accounts::Snapshot,
        runtime_catalog::{Authentication, Catalog, Runtime},
        setup::{
            Agent, Brief, Mode, Prepared,
            start::{Start, Tools, place, repository},
        },
    },
};
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, PathPromptOptions, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use std::{
    cell::Cell,
    collections::BTreeMap,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, atomic::Ordering},
};

mod names;
mod render;
mod sandbox;

#[cfg(test)]
pub(super) type HeldInstall = (String, futures::channel::oneshot::Sender<()>);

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
    /// The profile's agents, read with its machines, each with its own where that
    /// is known: see [`Self::taken`] and [`Self::used_elsewhere`].
    agents: BTreeMap<String, Option<String>>,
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
    stops: Option<ui::Stops>,
    /// Agent tools being installed or updated from their cards: none while it
    /// runs, or why it failed.
    installing: BTreeMap<String, Option<String>>,
    /// How an installer is run: [`run_installer`], but in a test.
    installer: fn(&str) -> (install::Outcome, String),
    #[cfg(test)]
    pub(super) hold_installs: Option<std::sync::mpsc::Sender<HeldInstall>>,
    /// The tool an installer was last asked for, chosen as that ends: none once
    /// the person went on with another one.
    wanted: Option<String>,
    /// Select this tool once the catalog shows it ready, after an install.
    select: Option<String>,
    /// The profile's verified connection, to read which tools are signed in.
    connection: Option<Connection>,
    /// Whether each tool of the machine chosen is signed in, read once.
    accounts: BTreeMap<String, Authentication>,
    /// The latest read of those: an earlier one's answer is dropped, as is
    /// any asked before another machine was chosen.
    accounts_read: u64,
    /// This machine's accounts as last read, for a guide: what each tool
    /// needs before a first agent can start in it. A new read replaces it
    /// only once it has answered.
    held: Option<Snapshot>,
    /// A read of a guide's accounts is under way: Start waits for it.
    accounts_due: bool,
    /// The tools and the open setups are being read.
    loading: bool,
    /// Brings what came of the guide's main button into sight, on the stage
    /// that `scroll` moves.
    answer: ui::Reveal,
    pub scroll: gpui::ScrollHandle,
    /// How often they were read again by themselves, for a tool that is
    /// [`Needs::Look`], since the tools were last read.
    looks: u8,
    /// The tool last installed, until the accounts were read after it or were
    /// asked for often enough.
    unread: Option<String>,
    /// The tool last updated because it [`Self::needs_update`], while it still
    /// does and until Core was asked often enough.
    updated: Option<String>,
    /// The sign-in a guide's main button opened, in place of its choices.
    signing_in: Option<(Entity<FirstSignIn>, Subscription)>,
    /// Whether the window shows the form now, as whoever draws it says.
    pub(super) shown: Rc<Cell<bool>>,
    /// The guide's start, while it runs or after it stopped.
    start: Option<(Entity<setup::Pane>, Vec<Subscription>)>,
    /// The revision of the start's saved request after which the tools and
    /// open setups were last read again.
    refreshed: Option<u64>,
    /// The tool the last start was in, until it was signed in to after a
    /// refusal for want of an account.
    started_in: Option<String>,
    /// Something was changed since the start stopped, so Try again sends the
    /// new choices rather than the same request.
    changed: bool,
    /// What this computer lacks for the sandbox, and what was done about it.
    /// Whoever shows the form begins it.
    sandbox: Option<(Entity<SandboxHelp>, [Subscription; 2])>,
    /// The person switched on Run without a sandbox. It holds for one
    /// request, and only as [`Self::mode`] reads it.
    without_sandbox: bool,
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
        let name = cx.new(|cx| NameField::filter(window, cx));
        let brief = cx.new(|cx| NameField::feedback(window, cx));
        let repository = cx.new(|cx| NameField::bare("", window, cx));
        let place = cx.new(|cx| NameField::bare("", window, cx));
        let typed = cx.subscribe(&place, |form: &mut Self, _, event: &NameEvent, cx| {
            if let NameEvent::Changed(_) = event {
                form.change();
                let typed = form.place.read(cx).value().to_owned();
                form.name_from(place_name(&typed), named_from(&typed), cx);
                cx.notify()
            }
        });
        let fields = [&name, &brief, &repository]
            .into_iter()
            .map(|field| {
                // Only an edit changes the request; a click or caret move doesn't.
                cx.subscribe(field, |form: &mut Self, _, event: &NameEvent, cx| {
                    if let NameEvent::Changed(_) = event {
                        form.change();
                        cx.notify()
                    }
                })
            })
            .chain([typed])
            .collect();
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
            agents: BTreeMap::new(),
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
            stops: None,
            installing: BTreeMap::new(),
            installer: run_installer,
            #[cfg(test)]
            hold_installs: None,
            wanted: None,
            select: None,
            connection: None,
            accounts: BTreeMap::new(),
            accounts_read: 0,
            held: None,
            accounts_due: false,
            loading: false,
            answer: ui::Reveal::default(),
            scroll: gpui::ScrollHandle::new(),
            looks: 0,
            unread: None,
            updated: None,
            signing_in: None,
            shown: Rc::new(Cell::new(true)),
            start: None,
            refreshed: None,
            started_in: None,
            changed: false,
            sandbox: None,
            without_sandbox: false,
            picked: false,
            focus: cx.focus_handle(),
        };
        form.load(false, cx);
        form.read_machines(cx);
        form
    }
    /// Connects to the profile's service as it runs now, off the UI thread: it may
    /// have been restarted since the form opened, by its button or in a terminal.
    fn connects(&self) -> impl FnOnce() -> Result<Connection, super::ProfileError> + Send + use<> {
        let (client, profile) = (self.client.clone(), self.profile.clone());
        move || {
            let expected = profile.expected_identity().ok();
            super::connect_anew(&client, &profile.item().profile_id, expected.as_ref())
        }
    }
    /// Read the profile's machines and agents, to offer another machine. A
    /// read that fails, or a profile of one machine, leaves the form as it
    /// was before machines could be chosen.
    fn read_machines(&mut self, cx: &mut Context<Self>) {
        let connect = self.connects();
        // A later load, or Check again, makes this read's answer stale.
        let ticket = self.ticket.0.clone();
        let work = cx.background_executor().spawn(async move {
            let connection = connect().ok()?;
            let local = connection.identity().installation_id.clone();
            let machines = machine_choices(connection.machines().ok()?, &local);
            // No other machine now: applied too, so the row goes.
            if machines.is_empty() {
                return Some((machines, BTreeMap::new()));
            }
            Some((machines, connection.agent_machines().ok()?))
        });
        cx.spawn(async move |this, cx| {
            let Some((machines, agents)) = work.await else {
                return;
            };
            let _ = this.update(cx, |form, cx| {
                if form.finished || form.guide || !form.ticket.accepts(&ticket) {
                    return;
                }
                // The machine chosen stays while it is listed, also offline: the
                // form never turns a start to this one by itself for that, and
                // Core says why it can't go. One no longer listed can't stay.
                let listed = |id: &String| machines.iter().any(|machine| &machine.id == id);
                if form.machine.as_ref().is_some_and(|id| !listed(id)) {
                    form.machine = None;
                    form.elsewhere = None;
                    form.model = None;
                    form.runtime = form
                        .catalog()
                        .and_then(|catalog| first_choice(catalog, false));
                    form.change();
                    form.forget_accounts();
                    form.read_accounts(cx);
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
        if self.finished
            || !(again || switch_machine(&mut self.machine, &self.machines, clicked.as_deref()))
        {
            return;
        }
        self.change();
        self.picked = false;
        self.runtime = None;
        self.model = None;
        self.elsewhere = None;
        self.forget_accounts();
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
            self.read_accounts(cx);
            cx.notify();
            return;
        };
        self.elsewhere = Some(Elsewhere::Reading);
        self.tools_read += 1;
        let read_at = self.tools_read;
        let name = self.elsewhere_name().unwrap_or_default();
        let connect = self.connects();
        let asked = machine.clone();
        let work = cx.background_executor().spawn(async move {
            connect()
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
                let listed = matches!(read, Ok(Tools::Listed { .. }));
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
                if listed {
                    form.read_accounts(cx);
                }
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
        self.loading = true;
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
                if form.finished || !form.ticket.accepts(&ticket) {
                    return;
                }
                form.loading = false;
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
                            let before = (form.runtime.clone(), form.model.clone());
                            let kept = before.0.clone().filter(ready);
                            form.runtime = form
                                .select
                                .take()
                                .filter(ready)
                                .or(kept)
                                .or_else(|| first_choice(catalog, setup));
                            if form.model.as_ref().is_some_and(|model| {
                                !catalog.items().iter().any(|r| {
                                    Some(&r.id) == form.runtime.as_ref() && r.models.contains(model)
                                })
                            }) {
                                form.model = None;
                            }
                            // After a start, another tool or model is another
                            // request: Try again sends what the screen now shows.
                            if form.start.is_some()
                                && (&form.runtime, &form.model) != (&before.0, &before.1)
                            {
                                form.change();
                            }
                        }
                        form.state = state;
                        // Only now: without a new read nothing would look.
                        form.looks = 0;
                        form.read_accounts(cx);
                    }
                    Err(error) => {
                        // A refresh that fails keeps what was read before, and
                        // with it the way to an earlier, open request.
                        if !(keep && matches!(form.state, State::Ready { .. })) {
                            form.state = State::Failed;
                        }
                        form.error = Some(error);
                        // One just updated is still waited for.
                        form.look_again(form.accounts_read, cx);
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
        self.begin_sandbox(cx);
        self.name = cx.new(|cx| NameField::bare(GUIDE, window, cx));
        self._fields.push(
            cx.subscribe(&self.name, |form: &mut Self, _, event: &NameEvent, cx| {
                if let NameEvent::Changed(_) = event {
                    form.change();
                    cx.notify()
                }
            }),
        );
    }

    /// The guide and its answers scroll in first run's own column.
    pub fn use_stops(&mut self, stops: ui::Stops, cx: &mut gpui::App) {
        self.scroll = stops.scroll.clone();
        self.stops = Some(stops);
        for field in [&self.name, &self.brief] {
            field.update(cx, |field, _| {
                field.focus = field.focus.clone().tab_stop(true)
            });
        }
    }

    pub fn sign_in(&self) -> Option<&Entity<FirstSignIn>> {
        self.signing_in.as_ref().map(|(sign_in, _)| sign_in)
    }

    /// After a click beside the guide, return the keys to the page it shows.
    pub fn guide_focus(&self, cx: &gpui::App) -> FocusHandle {
        match self.sign_in() {
            Some(sign_in) => sign_in.read(cx).focus_handle(cx),
            None => self.focus.clone(),
        }
    }

    pub fn writing(&self, event: &gpui::KeyDownEvent, window: &Window, cx: &gpui::App) -> bool {
        if let Some(sign_in) = self.sign_in() {
            return sign_in.read(cx).composing(cx);
        }
        let brief = self.brief.read(cx);
        self.name.read(cx).composing()
            || brief.composing()
            || (event.keystroke.key == "enter" && brief.focus.is_focused(window))
    }

    /// Another machine is chosen: what was read of the last one is never
    /// shown as its answers, and an answer still on its way is dropped.
    fn forget_accounts(&mut self) {
        self.accounts.clear();
        self.accounts_read += 1;
    }

    /// Read which tools of the machine chosen are signed in, once each, so
    /// their cards can say so: from that machine's runtime accounts, the
    /// one source for this machine and for another. A guide reads them all
    /// anew each time, since its Start depends on them.
    fn read_accounts(&mut self, cx: &mut Context<Self>) {
        self.ask_accounts(false, cx);
    }

    /// [`Self::read_accounts`], or `again` by itself for a tool that is
    /// [`Needs::Look`]: that read holds no other tool's Start, and one that
    /// fails changes nothing, but the last one ends the wait of [`Self::unread`].
    fn ask_accounts(&mut self, again: bool, cx: &mut Context<Self>) {
        let Some(catalog) = self.catalog() else {
            return;
        };
        let ids: Vec<String> = catalog
            .items()
            .iter()
            .filter(|r| {
                r.available && r.id != "shell" && (self.guide || !self.accounts.contains_key(&r.id))
            })
            .map(|r| r.id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        // This read asks for all an earlier one still owes, so it replaces it.
        self.accounts_read += 1;
        self.accounts_due = self.guide && !again;
        let asked = self.accounts_read;
        let (held, connect) = (self.connection.clone(), self.connects());
        let machine = self.machine.clone();
        let work = cx.background_executor().spawn(async move {
            let connection = match held {
                Some(connection) => connection,
                None => connect().ok()?,
            };
            Some(match machine {
                Some(machine) => super::read_machine_accounts(&connection, &machine, ids),
                None => super::read_accounts(&connection, ids),
            })
        });
        cx.spawn(async move |this, cx| {
            let read = work.await;
            let _ = this.update(cx, |form, cx| {
                if asked != form.accounts_read {
                    return;
                }
                form.accounts_due = false;
                let (read, held) = read.unwrap_or_default();
                if held.is_some() || form.looks >= LOOKS {
                    form.unread = None;
                }
                if !again || held.is_some() {
                    let refused = form
                        .refused_in(cx)
                        .filter(|id| form.needs(id) == Some(Needs::SignIn));
                    form.held = held.filter(|_| form.guide);
                    let still_old = form
                        .updated
                        .as_deref()
                        .is_some_and(|id| form.needs_update(id));
                    if form.held.is_some() && !still_old {
                        form.updated = None;
                    }
                    form.accounts_arrived(asked, read, cx);
                    // Only an account that came since ends that refusal: one
                    // that was there all along would hide it unexplained.
                    let signed_in = Some(&Authentication::Authenticated);
                    if refused.is_some_and(|id| form.accounts.get(&id) == signed_in) {
                        form.started_in = None;
                    }
                }
                if form.looks >= LOOKS {
                    form.updated = None;
                }
                form.look_again(asked, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Read the accounts again in a moment, after the read numbered `asked`,
    /// while Core hasn't seen a tool that is installed, or the accounts
    /// weren't read since. Another read ends this one's turn.
    fn look_again(&self, asked: u64, cx: &mut Context<Self>) {
        let unseen = self.catalog().is_some_and(|catalog| {
            guide_tools(catalog).any(|r| r.available && self.needs(&r.id) == Some(Needs::Look))
        });
        if !unseen {
            return;
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LOOK_AGAIN).await;
            let _ = this.update(cx, |form, cx| {
                if !form.finished && asked == form.accounts_read {
                    form.looks += 1;
                    form.ask_accounts(true, cx);
                }
            });
        })
        .detach();
    }

    /// The answer of the account read numbered `asked`. Only the latest
    /// read's counts: an earlier one may arrive after it, or after another
    /// machine was chosen.
    fn accounts_arrived(
        &mut self,
        asked: u64,
        read: Vec<(String, Authentication)>,
        cx: &mut Context<Self>,
    ) {
        if asked != self.accounts_read {
            return;
        }
        self.accounts.extend(read);
        // Prefer a signed-in tool while the person hasn't chosen and
        // nothing has started, so Try again matches what is shown.
        // An agent that is not the guide has no start to match.
        if (!self.changed || !self.guide)
            && !self.picked
            && self.start.is_none()
            && let Some(catalog) = self.catalog()
            && let Some(id) = catalog
                .items()
                .iter()
                .find(|r| {
                    eligible(r, self.guide)
                        && self.accounts.get(&r.id) == Some(&Authentication::Authenticated)
                        && self.usable(&r.id)
                })
                .map(|r| r.id.clone())
        {
            // Another tool's model is never kept.
            choose_tool(&mut self.runtime, &mut self.model, &id);
        } else if self.guide
            && !self.picked
            && self.start.is_none()
            && self.runtime().is_some_and(|r| !self.usable(&r.id))
            && let Some(id) = self.catalog().and_then(|catalog| {
                guide_tools(catalog)
                    .find(|r| eligible(r, true) && self.usable(&r.id))
                    .map(|r| r.id.clone())
            })
        {
            // Never start on a tool that can't be used while another can.
            choose_tool(&mut self.runtime, &mut self.model, &id);
        }
        cx.notify();
    }

    /// What has to happen before a first agent can start in the tool `id`,
    /// as this machine's accounts say: nothing when they don't, but a tool
    /// just installed waits for them.
    fn needs(&self, id: &str) -> Option<Needs> {
        let Some(held) = &self.held else {
            return (self.unread.as_deref() == Some(id)).then_some(Needs::Look);
        };
        let pool = held.runtimes.iter().find(|p| p.runtime == id)?;
        let update = self.needs_update(id);
        if update || pool.cannot_start() {
            let reason = pool.capabilities.reason.as_deref();
            // The catalog, read on this machine, has the tool. The machine
            // reports its tools to Core only about once a minute.
            if self.looks < LOOKS
                && matches!(reason, None | Some("not_installed" | "runtime_unsupported"))
            {
                return Some(Needs::Look);
            }
            if self.looks < LOOKS && self.updated.as_deref() == Some(id) {
                return Some(Needs::Look);
            }
            let why = start_blocked(pool, update);
            return Some(match reason {
                _ if update => Needs::Update(why),
                Some("not_installed") => Needs::Missed(why),
                _ => Needs::Other(why),
            });
        }
        // Without an account the app can add, the agent starts all the same
        // and is signed in in its terminal. So it does with accounts of which
        // none is the default: another one wouldn't become it either.
        (pool.items.is_empty() && pool.can_sign_in(true)).then_some(Needs::SignIn)
    }

    /// Whether no agent can start in the tool `id` until its official installer
    /// has run: Core says that it is too old, or a script. A script never runs
    /// in the sandbox, also where Core lists a start without one.
    fn needs_update(&self, id: &str) -> bool {
        let pool = self
            .held
            .as_ref()
            .and_then(|held| held.runtimes.iter().find(|p| p.runtime == id));
        installable(id)
            && pool.is_some_and(|pool| match pool.capabilities.reason.as_deref() {
                Some("unsupported_version") => pool.cannot_start(),
                Some("native_executable_required") => true,
                _ => false,
            })
    }

    /// Whether an agent can start in the tool `id`, after a sign-in at most.
    fn usable(&self, id: &str) -> bool {
        matches!(self.needs(id), None | Some(Needs::SignIn))
    }

    /// [`Self::needs`] of the tool chosen, while a guide has no request open
    /// that Try again would send.
    fn needed(&self) -> Option<Needs> {
        self.needs(&self.runtime()?.id)
    }

    /// The tool the guide's main button signs in to, rather than starting in
    /// it: its ID, and its name for people.
    fn sign_in_first(&self, cx: &gpui::App) -> Option<(String, String)> {
        self.waits_for(Needs::SignIn, cx)
    }

    /// The tool the guide's main button updates, rather than starting in it:
    /// its ID, and its name for people.
    fn update_first(&self, cx: &gpui::App) -> Option<(String, String)> {
        let needed = self.needed()?;
        matches!(needed, Needs::Update(_))
            .then(|| self.waits_for(needed, cx))
            .flatten()
    }

    /// Who the tool chosen is signed in as, by its default account, where Core
    /// knows a name for it.
    fn signed_in_as(&self) -> Option<&str> {
        let id = &self.runtime()?.id;
        if self.accounts.get(id) != Some(&Authentication::Authenticated) {
            return None;
        }
        let mut pools = self.held.as_ref()?.runtimes.iter();
        let pool = pools.find(|p| &p.runtime == id)?;
        let default = pool.items.iter().find(|account| {
            let named = pool.default_account_id.as_ref();
            named.map_or(account.is_default, |id| *id == account.id)
        })?;
        signed_in_as(default)
    }

    /// The name of the tool chosen, while its installer runs.
    fn updating(&self) -> Option<String> {
        let tool = self.runtime()?;
        (self.installing.get(&tool.id) == Some(&None)).then(|| tool.display_name.clone())
    }

    /// The tool chosen, its ID and its name for people, while it needs `what`
    /// and no start is under way or open.
    fn waits_for(&self, what: Needs, cx: &gpui::App) -> Option<(String, String)> {
        let open = self
            .start
            .as_ref()
            .is_some_and(|(pane, _)| pane.read(cx).saved_open().is_some());
        (!open && !self.busy(cx) && self.needed() == Some(what))
            .then(|| self.runtime())
            .flatten()
            .map(|r| (r.id.clone(), r.display_name.clone()))
    }

    /// The guide's main button was pressed, by a click or by Enter, which finds
    /// it also below the edge or not ready. What comes of it scrolls into sight,
    /// unless a sign-in took the step's place.
    fn press(
        &mut self,
        expected: &Arc<std::sync::atomic::AtomicBool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.go_on(expected, window, cx);
        if self.signing_in.is_none() {
            self.answer.answered();
            cx.notify();
        }
    }

    /// What [`Self::press`] does: see to a sandbox this computer
    /// lacks, update the tool chosen or sign in to it where it needs that
    /// first, else start.
    fn go_on(
        &mut self,
        expected: &Arc<std::sync::atomic::AtomicBool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sandbox_button(cx).is_some() {
            if self.ticket.accepts(expected) {
                self.mend_sandbox(cx);
            }
            return;
        }
        if self.updating().is_some() {
            return;
        }
        if let Some((runtime, _)) = self.update_first(cx) {
            if !self.accounts_due && self.ticket.accepts(expected) {
                self.pick();
                self.install(runtime, cx);
            }
            return;
        }
        let Some((runtime, _)) = self.sign_in_first(cx) else {
            self.submit(expected, cx);
            return;
        };
        if self.accounts_due || self.signing_in.is_some() || !self.ticket.accepts(expected) {
            return;
        }
        let (Some(connection), Some(held)) = (self.connection.clone(), self.held.as_ref()) else {
            return;
        };
        let shown = self.shown.clone();
        let sign_in = cx.new(|cx| {
            FirstSignIn::new(
                connection,
                held,
                runtime,
                shown,
                self.stops.clone(),
                window,
                cx,
            )
        });
        let ended = cx.subscribe_in(
            &sign_in,
            window,
            |form, sign_in, _: &SignInEnded, window, cx| {
                // Another workspace may have them by now.
                let keys = sign_in.read(cx).has_keys(window, cx);
                form.signing_in = None;
                // However it ended: Start follows once Core says the tool has
                // an account, as it does after a cancel that came too late.
                form.read_accounts(cx);
                if keys {
                    window.focus(&form.name_focus(cx), cx);
                }
                cx.notify();
            },
        );
        self.signing_in = Some((sign_in, ended));
        // Signing in to a tool is choosing it.
        self.pick();
        cx.notify();
    }

    /// The person chose a tool: neither an account read later nor an installer
    /// that ends moves the choice from now on.
    fn pick(&mut self) {
        self.picked = true;
        self.wanted = None;
        self.select = None;
    }

    /// Choose `model` of the tool chosen, or its default. Choosing a model
    /// is choosing its tool: a sign-in read later never moves the choice.
    fn choose_model(&mut self, model: Option<String>) -> bool {
        if !self
            .runtime()
            .is_some_and(|r| model.as_ref().is_none_or(|m| r.models.contains(m)))
        {
            return false;
        }
        self.model = model;
        self.pick();
        true
    }

    /// The guide's name field, for focus on arrival.
    pub fn name_focus(&self, cx: &gpui::App) -> FocusHandle {
        self.name.read(cx).focus.clone()
    }

    /// What takes the keys: a sign-in shown in the choices' place, else the
    /// name field.
    pub fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        match &self.signing_in {
            Some((sign_in, _)) => sign_in.read(cx).focus_handle(cx),
            None => self.name_focus(cx),
        }
    }

    /// Whether the keys are in it, or in the sign-in shown in its place.
    pub fn has_keys(&self, window: &Window, cx: &gpui::App) -> bool {
        match &self.signing_in {
            Some((sign_in, _)) => sign_in.read(cx).has_keys(window, cx),
            None => self.focus.contains_focused(window, cx),
        }
    }

    /// The guide is starting: its choices wait.
    pub fn busy(&self, cx: &gpui::App) -> bool {
        self.start
            .as_ref()
            .is_some_and(|(pane, _)| pane.read(cx).starting())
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
            self.change();
        }
        self.pick();
        cx.notify();
    }

    /// Check the tools again after one was installed outside the app. Its
    /// installer may have added a folder to the PATH, so read that first.
    fn recheck_tools(&mut self, cx: &mut Context<Self>) {
        // Why an installer failed is no news of a tool looked at anew.
        self.installing.retain(|_, failed| failed.is_none());
        let work = cx
            .background_executor()
            .spawn(async { probe::login_path() });
        cx.spawn(async move |this, cx| {
            let path_env = work.await;
            let _ = this.update(cx, |form, cx| {
                form.use_path(path_env, cx);
                form.load(true, cx);
            });
        })
        .detach();
    }

    /// Run Core with this PATH from now on.
    fn use_path(&mut self, path_env: String, cx: &mut Context<Self>) {
        self.client = self.client.with_path(path_env.into());
        if let Some((sandbox, _)) = &self.sandbox {
            let client = self.client.clone();
            sandbox.update(cx, |sandbox, _| sandbox.set_client(client));
        }
    }

    /// Install or update a tool with its official installer, using the PATH a
    /// terminal would have, then read the profile's tools again and choose it,
    /// unless the person went on with another tool meanwhile.
    fn install(&mut self, runtime: String, cx: &mut Context<Self>) {
        let Some(&(_, _, command)) = probe::TOOLS.iter().find(|(id, ..)| *id == runtime) else {
            return;
        };
        self.wanted = Some(runtime.clone());
        if self.installing.get(&runtime) == Some(&None) {
            return;
        }
        let update = self.needs_update(&runtime);
        self.installing.insert(runtime.clone(), None);
        let installer = self.installer;
        #[cfg(test)]
        let wait = self.hold_installs.as_ref().map(|requests| {
            let (release, wait) = futures::channel::oneshot::channel();
            requests.send((runtime.clone(), release)).unwrap();
            wait
        });
        let work = cx.background_executor().spawn(async move {
            #[cfg(test)]
            if let Some(wait) = wait {
                let _ = wait.await;
            }
            installer(command)
        });
        cx.spawn(async move |this, cx| {
            let (outcome, path_env) = work.await;
            let _ = this.update(cx, |form, cx| {
                form.installed(runtime, update, outcome, path_env, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// What installing the tool `runtime`, or its `update` where it needed one,
    /// came to, and the PATH since.
    fn installed(
        &mut self,
        runtime: String,
        update: bool,
        outcome: install::Outcome,
        path_env: String,
        cx: &mut Context<Self>,
    ) {
        self.use_path(path_env, cx);
        let wanted = self.wanted.as_ref() == Some(&runtime);
        match outcome {
            install::Outcome::Failed(reason) => {
                if wanted {
                    self.wanted = None;
                }
                self.installing.insert(runtime, Some(reason));
            }
            install::Outcome::Done | install::Outcome::Opened => {
                if matches!(outcome, install::Outcome::Done) {
                    self.ask_core_to_look(cx);
                    self.unread = Some(runtime.clone());
                    if update {
                        self.updated = Some(runtime.clone());
                    }
                    self.looks = 0;
                }
                self.installing.remove(&runtime);
                if wanted {
                    self.pick();
                    self.select = Some(runtime);
                    self.change();
                }
                self.load(true, cx);
            }
        }
        cx.notify();
    }

    /// Ask Core to look at this computer's tools now, not at its next look.
    /// Nothing waits for it, and nothing is said when it can't:
    /// [`Self::look_again`] sees the tool either way.
    fn ask_core_to_look(&self, cx: &mut Context<Self>) {
        let (held, connect) = (self.connection.clone(), self.connects());
        cx.background_executor()
            .spawn(async move {
                let connection = held.or_else(|| connect().ok())?;
                let machine = &connection.identity().installation_id;
                connection.refresh_accounts(machine).ok()
            })
            .detach();
    }

    /// Start the guide, or after it stopped, try again: the same request when
    /// nothing changed and the provider allows it, else the new choices.
    fn start_guide(&mut self, cx: &mut Context<Self>) {
        if self.busy(cx) {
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
                    form.answer.answered();
                    form.load(true, cx);
                    if form.sandbox_refused(cx).is_some() {
                        form.start_refused(cx);
                    }
                }
                cx.notify()
            }),
        ];
        self.refreshed = None;
        self.started_in = self.runtime.clone();
        self.start = Some((pane, subscriptions));
        self.changed = false;
        if let Some((sandbox, _)) = &self.sandbox {
            sandbox.update(cx, |sandbox, _| sandbox.start_begins());
        }
        self.without_sandbox = false;
        self.error = None;
        cx.notify();
    }

    /// Why the last start stopped, in words. For want of a sandbox the step
    /// says more than that, in its own place. For want of an account the main
    /// button is what to do next. That holds, whatever else is changed, until
    /// the tool was signed in to, and speaks for that tool alone.
    fn shown_failure(&self, cx: &gpui::App) -> Option<String> {
        let pane = self.start.as_ref()?.0.read(cx);
        if pane.sandbox_refused().is_some() {
            return None;
        }
        let Some(why) = pane.account_required() else {
            return pane.failure();
        };
        if self.started_in.is_none() || self.started_in != self.runtime {
            return None;
        }
        if self.sign_in_first(cx).is_some() {
            Some(why)
        } else {
            pane.failure()
        }
    }

    /// The tool the last start was refused in for want of an account, until it
    /// was signed in to.
    fn refused_in(&self, cx: &gpui::App) -> Option<String> {
        self.start.as_ref()?.0.read(cx).account_required()?;
        self.started_in.clone()
    }

    /// Where the agent works, and whether setup makes that folder: the one
    /// chosen, or for a guide, a folder of its own under ~/Agents.
    fn folder(&self, cx: &gpui::App) -> Option<(PathBuf, bool)> {
        if let Some(project) = &self.project {
            return Some((project.clone(), false));
        }
        let name = agent_name(self.name.read(cx).value());
        (self.guide && agent_interface_roster::valid_new_agent(&name))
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
        let name = agent_name(self.name.read(cx).value());
        if !agent_interface_roster::valid_new_agent(&name) {
            return None;
        }
        let (project, create) = self.folder(cx)?;
        freeze(
            request_id,
            &self.profile,
            catalog,
            Selection {
                name: &name,
                project: &project,
                create,
                runtime: self.runtime.as_deref()?,
                model: self.model.as_deref(),
                brief: self
                    .custom_brief
                    .then(|| self.brief.read(cx).value().trim()),
                greeting: self.greeting,
                orchestrator: self.orchestrator,
                mode: self.mode(cx),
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
            self.taken(&name),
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
            client: self.client.clone(),
            profile: self.profile.clone(),
            connection: self.connection.clone(),
            start,
            create,
            request_id,
            elsewhere: self.elsewhere_name(),
        })
    }

    /// A choice changed: Start is another request, and a yes to no sandbox
    /// was for the last one.
    fn change(&mut self) {
        self.changed = true;
        self.without_sandbox = false;
    }

    /// Whether Start can send what the screen shows.
    fn can_start(&self, cx: &Context<Self>) -> bool {
        let saved_open = self
            .start
            .as_ref()
            .and_then(|(pane, _)| pane.read(cx).saved_open());
        let held = if self.guide {
            self.sandbox_button(cx).is_some()
                || matches!(self.state, State::Ready { pending, .. } if pending > 0)
                || self.accounts_due
                || self.updating().is_some()
                || self.needed().is_some()
        } else {
            self.restarting(cx)
        };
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
        if self.finished || !matches!(self.state, State::Ready { .. }) {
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
                    if !form.finished
                        && form.ticket.accepts(&ticket)
                        && matches!(form.state, State::Ready { .. })
                    {
                        form.project = paths.into_iter().next().filter(|p| p.is_absolute());
                        form.change();
                        let name = form.project.as_deref().and_then(folder_name);
                        form.name_from(name, FROM_FOLDER, cx);
                        cx.notify();
                    }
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
        self.wanted = None;
        self.select = None;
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

    /// Add agent's start didn't come through: its form goes on as it was left,
    /// and its next start is a new request. Core keeps the agent of a start it
    /// refused, so the agents are read again.
    pub fn reopen(&mut self, cx: &mut Context<Self>) {
        self.finished = false;
        self.ticket.begin();
        self.read_machines(cx);
    }

    fn finish(&mut self, event: Event, cx: &mut Context<Self>) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.ticket.cancel();
        cx.emit(event);
    }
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
    mode: Mode,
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
            mode: choice.mode,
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
        .filter(|name| agent_interface_roster::valid_new_agent(name))
}
/// The name a machine change puts in the field, when it changes it: an
/// empty field, or the name the form filled in, `filled`, follows what the
/// new choice `offers`, and empties when that names nothing. A name the
/// person typed stays.
fn refilled(current: &str, filled: Option<&str>, offers: Option<String>) -> Option<String> {
    (current.is_empty() || filled == Some(current)).then(|| offers.unwrap_or_default())
}
/// A folder's name as an agent name: lower case, spaces and dots as hyphens.
fn folder_name(path: &std::path::Path) -> Option<String> {
    let name = path
        .file_name()?
        .to_str()?
        .trim()
        .to_lowercase()
        .replace([' ', '.'], "-");
    (!name.is_empty()).then_some(name)
}
/// A text field of the Add agent form, in Tab order.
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
/// Whether the machine `chosen` can be chosen of `machines`: another is one
/// of them (after this one, the first) and online. This machine (`None`)
/// always can.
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
/// Why another machine can't be chosen, under the Machine row: of the one that is
/// `chosen` already, only how it is.
fn unavailable(
    name: &str,
    chosen: bool,
    state: MachineState,
    last_seen: Option<&str>,
    now: f64,
) -> String {
    let so = if chosen {
        ""
    } else {
        ", so it can't be chosen"
    };
    if state != MachineState::Offline {
        return format!("{name}'s state isn't known{so}.");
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
    format!("{name} is offline ({seen}){so}.")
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
/// Run a tool's official installer with the PATH a terminal would have: what it
/// came to, and the PATH since.
fn run_installer(command: &str) -> (install::Outcome, String) {
    let outcome = install::tool(command, &probe::installer_path(&probe::login_path()));
    // An installer can add a folder to the PATH that wasn't there.
    (outcome, probe::login_path())
}
/// The tools a guide shows a card for: those setup starts a first agent in.
fn guide_tools(catalog: &Catalog) -> impl Iterator<Item = &Runtime> {
    catalog
        .items()
        .iter()
        .filter(|r| SETUP_RUNTIMES.contains(&r.id.as_str()))
}
/// What a tool needs before a first agent can start in it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Needs {
    /// An account signed in to, which the app can do.
    SignIn,
    /// Core to see it, as after an install: the form looks again by itself.
    Look,
    /// The version its official installer brings: why, for people.
    Update(String),
    /// Core's service to find it, which the app does: that, for people.
    Missed(String),
    /// Something the app can't do: why it can't be used, for people.
    Other(String),
}
/// What a guide's tool card says, and the action it offers.
fn guide_card(
    runtime: &Runtime,
    signed_in: bool,
    needs: Option<&Needs>,
    installing: Option<&Option<String>>,
) -> (&'static str, bool, bool, Option<&'static str>) {
    match installing {
        Some(None) if runtime.available => ("Updating…", false, true, None),
        Some(None) => ("Installing…", false, true, None),
        Some(Some(_)) if !runtime.available => ("Couldn't install", true, false, Some("Try again")),
        // The main button tries again.
        Some(Some(_)) if matches!(needs, Some(Needs::Update(_))) => {
            ("Couldn't update", true, false, None)
        }
        _ if !runtime.available => (
            "Not installed",
            false,
            false,
            installable(&runtime.id).then_some("Install"),
        ),
        _ if needs == Some(&Needs::Look) => ("Checking…", false, true, None),
        _ if matches!(
            needs,
            Some(Needs::Missed(_) | Needs::Update(_) | Needs::Other(_))
        ) =>
        {
            ("Can't be used yet", true, false, None)
        }
        _ if signed_in => ("Signed in", false, false, None),
        _ if needs.is_some() => ("Not signed in", false, false, None),
        _ => ("Installed", false, false, None),
    }
}
/// Whether the app knows the official installer of the tool `id`.
fn installable(id: &str) -> bool {
    probe::TOOLS.iter().any(|(tool, ..)| *tool == id)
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
/// How long after an answer the accounts are read again for a tool Core hasn't
/// seen, and how often: two minutes in all. After that its service doesn't find
/// the tool, and the person has to know.
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_secs(5);
const LOOKS: u8 = 24;
/// The tools setup starts a first agent in.
const SETUP_RUNTIMES: [&str; 3] = ["claude", "codex", "antigravity"];
/// What a tool's card says about it: whether the agent can start signed in.
fn card_state(value: Authentication) -> &'static str {
    match value {
        Authentication::Authenticated => "Signed in",
        Authentication::NotAuthenticated => "May need sign-in",
        _ => "Ready",
    }
}
/// Whether Start may run, for its button and for Enter alike: a start's
/// open request is sent again, or nothing is; another open request of the
/// profile, `held`, holds a guide back until it is finished, cancelled or
/// forgotten under Earlier setups, as admission would refuse it anyway, and
/// a restart of the service holds Add agent;
/// else the choices must make a request, which only then is tried.
fn may_start(saved_open: Option<bool>, held: bool, preparable: impl FnOnce() -> bool) -> bool {
    match saved_open {
        Some(sendable) => sendable,
        None => !held && preparable(),
    }
}
#[cfg(all(test, not(feature = "skip-shell-tests")))]
pub(super) mod tests;
