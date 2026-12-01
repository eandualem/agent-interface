//! A new profile in two screens, each the one first-run shape: its name,
//! with the Git name and email its agents commit as, then its guide. First
//! run makes the person's first profile with it; New profile shows the same
//! screens later, inside the content area, with a way to cancel.
use super::{Open, Ticket, choices, setup, ui};
use crate::{
    desktop::{
        design::{colors, tokens},
        name::NameField,
        onboarding::{self, scene},
    },
    profiles::{
        Client,
        controller::{self, Controller, Phase},
        journal,
        selection::{Selected, Selection},
    },
};
use agent_interface_roster::profiles::{
    Accounts, Connection, Profile,
    operations::{Prepared, Receipt, Status},
};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, SharedString, Subscription, Window,
    div, prelude::*, px,
};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

/// The name a first profile starts with; the person can change it.
pub(in crate::desktop) const FIRST_NAME: &str = "Personal";

pub(in crate::desktop) enum Event {
    /// The new profile is ready: bind the workspace to it.
    Bind(Box<Selected>),
    /// The guide is up: open its pane in that workspace.
    Open(Open),
    /// No guide for now: leave the workspace on a terminal.
    Terminal,
    /// Cancelled, or finished; whatever was made stays.
    Close,
    /// A request to make the profile, under this key, is about to be sent,
    /// with the Git name and email typed for it.
    Creating(String, Option<(String, String)>),
    /// The saved request that could not be read was forgotten.
    Forgotten,
    /// First run's setup made or kept this profile, to bind with the Git
    /// name and email typed for it.
    Adopted(String, Option<(String, String)>),
    /// The profile carried on with is gone: nothing carries on with it.
    Gone(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Name,
    Guide,
}

/// Why the name step stopped, and how to go on from there.
enum Stalled {
    /// The create request's outcome is not known: check that same request.
    Unconfirmed(String),
    /// Made, but not reached yet: connect to it again.
    NotStarted,
    /// Nothing usable was made: a new request is safe.
    Failed,
    /// Agent Backbone refused it for want of Pro: sign up, then try again.
    NeedsPro,
    /// A profile made before couldn't be read: read it again.
    Lookup(String),
    /// The saved create request can't be read: it can only be forgotten.
    Unreadable(String),
}

struct Made {
    library: PathBuf,
    profile: Profile,
    /// The create request asked for this computer's Git identity.
    copies_git_identity: bool,
}

/// The Git name and email a new profile's agents commit as. A profile starts
/// with none, so this computer's own are offered, and can be changed.
struct Git {
    /// This computer's own name and email, once read; either may be empty.
    computer: Option<(String, String)>,
    /// The two fields are open.
    open: bool,
    name: Entity<NameField>,
    email: Entity<NameField>,
}

/// What the new profile's agents commit as.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Identity {
    /// This computer's own, which the app sets in the new profile.
    Computer,
    /// None yet; the profile can set them later.
    None,
    /// Typed here, set inside the profile once it is running.
    Typed(String, String),
}

/// A first-run screen's parts, for the stage that draws them.
pub(in crate::desktop) struct Parts {
    /// Changes with the screen, so the words can cross-fade.
    pub key: &'static str,
    pub title: SharedString,
    pub line: SharedString,
    pub body: AnyElement,
}

/// First run's setup of this computer for the profile named: the profile it
/// made or kept, or why it couldn't.
type SetUp =
    std::sync::Arc<dyn Fn(&str) -> Result<onboarding::install::FirstProfile, String> + Send + Sync>;

/// First run's setup of this computer. Each blocks, and runs off the UI
/// thread.
#[derive(Clone)]
pub(in crate::desktop) struct FirstRunSetup {
    /// Set it up for the profile named.
    pub set_up: SetUp,
    /// Wait until that profile answers, or say why it doesn't.
    pub ready: Ready,
}

/// First run's wait for the profile setup named.
type Ready = std::sync::Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

pub(in crate::desktop) struct Flow {
    client: Client,
    directory: Option<PathBuf>,
    /// The name the person gave the workspace, empty for the profile's own.
    pub workspace: String,
    /// The workspace it was opened from, where it shows until its profile exists.
    pub home: Option<String>,
    name: Entity<NameField>,
    _fields: Vec<Subscription>,
    screen: Screen,
    busy: bool,
    stalled: Option<Stalled>,
    error: Option<SharedString>,
    library: Option<PathBuf>,
    profile: Option<Profile>,
    git: Git,
    /// The verified connection, once the profile is bound.
    connection: Option<Connection>,
    selection: Selection,
    /// The guide's choices, waiting for a window to be made in.
    pending_guide: Option<(PathBuf, Profile)>,
    form: Option<(Entity<choices::Form>, Subscription)>,
    /// Earlier starts of the guide, opened from its screen.
    setup: Option<(Entity<setup::Pane>, Subscription)>,
    ticket: Ticket,
    pub focus: FocusHandle,
    /// This is the person's first profile, made as the app is set up.
    first: bool,
    /// First run's setup, which makes or keeps the first profile.
    first_run_setup: Option<FirstRunSetup>,
    /// The profile first run's setup named, while it is waited for.
    adopted: Option<String>,
    /// What the profile's agents commit as, fixed when Continue was pressed.
    chosen: Option<Identity>,
    /// The screen last drawn, and when it arrived, for its fade.
    arrived: Option<(&'static str, std::time::Instant)>,
}
impl EventEmitter<Event> for Flow {}

impl Flow {
    pub fn new(
        client: Client,
        directory: Option<PathBuf>,
        workspace: String,
        home: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| NameField::bare("", window, cx));
        let git_name = cx.new(|cx| NameField::bare("", window, cx));
        let git_email = cx.new(|cx| NameField::bare("", window, cx));
        let fields = [&name, &git_name, &git_email]
            .into_iter()
            .map(|field| cx.observe(field, |_, _, cx| cx.notify()))
            .collect();
        let work = cx
            .background_executor()
            .spawn(async { computer_identity() });
        cx.spawn(async move |this, cx| {
            let computer = work.await;
            let _ = this.update(cx, |flow, cx| flow.found_identity(computer, cx));
        })
        .detach();
        window.focus(&name.read(cx).focus.clone(), cx);
        Self {
            client,
            directory,
            workspace,
            home,
            name,
            _fields: fields,
            screen: Screen::Name,
            busy: false,
            stalled: None,
            error: None,
            library: None,
            profile: None,
            git: Git {
                computer: None,
                open: false,
                name: git_name,
                email: git_email,
            },
            connection: None,
            selection: Selection::default(),
            pending_guide: None,
            form: None,
            setup: None,
            ticket: Ticket::default(),
            focus: cx.focus_handle(),
            first: false,
            first_run_setup: None,
            adopted: None,
            chosen: None,
            arrived: None,
        }
    }

    /// Make this the person's first profile: it says so, suggests a name
    /// ready to type over, and has nothing to go back to.
    /// First run: `setup` sets this computer up with the profile named, or
    /// keeps the one it has, rather than the service making another.
    pub fn for_first_run(&mut self, setup: Option<FirstRunSetup>, cx: &mut Context<Self>) {
        self.first = true;
        self.first_run_setup = setup;
        self.name.update(cx, |field, cx| {
            field.set_value(FIRST_NAME, cx);
            field.select_all(cx);
        });
    }

    /// Carry on with the first profile made before, once it is read. Only a
    /// list without it says it is gone; a failed read keeps it to read again.
    pub fn resume_saved(&mut self, id: String, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        let client = self.client.clone();
        let work = cx.background_executor().spawn(async move {
            let profile = client.show(&id, &|| true);
            let gone = profile.is_err()
                && client
                    .list(&|| true)
                    .is_ok_and(|items| items.iter().all(|item| item.profile_id != id));
            (id, profile, gone)
        });
        cx.spawn(async move |this, cx| {
            let (id, profile, gone) = work.await;
            let _ = this.update(cx, |flow, cx| {
                match profile {
                    Ok(profile) => return flow.resume(profile, cx),
                    // Nothing waits on a profile that is gone.
                    Err(_) if gone => {
                        flow.adopted = None;
                        cx.emit(Event::Gone(id));
                    }
                    Err(_) => {
                        flow.stalled = Some(Stalled::Lookup(id));
                        flow.error =
                            Some("The profile made before couldn't be read. Check again.".into());
                    }
                }
                flow.busy = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// First run closed while its profile was being made: Try the same
    /// request again resends that request under its own ID, which the service
    /// answers with the profile it made, rather than making another one.
    pub fn resume_request(
        &mut self,
        key: String,
        typed: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        // The request's own Git choice: typed values are set once it is made,
        // and stay in the fields if it has to be made again.
        self.carry_identity(typed, cx);
        self.stalled = Some(Stalled::Unconfirmed(key));
        self.error = Some(
            "Setup closed while the profile was being made. Try the same request again.".into(),
        );
        cx.notify();
    }

    /// The Git choice saved with a first profile made or asked for before the
    /// app last closed: the name and email typed then, else none.
    pub fn carry_identity(&mut self, typed: Option<(String, String)>, cx: &mut Context<Self>) {
        self.chosen = Some(match typed {
            Some((name, email)) => {
                self.git
                    .name
                    .update(cx, |field, cx| field.set_value(&name, cx));
                self.git
                    .email
                    .update(cx, |field, cx| field.set_value(&email, cx));
                self.git.open = true;
                Identity::Typed(name, email)
            }
            None => Identity::None,
        });
    }

    /// Carry on with a first profile made before the app last closed: connect
    /// to it and go to its guide.
    pub fn resume(&mut self, profile: Profile, cx: &mut Context<Self>) {
        let display = profile.item().display_name.clone();
        self.name
            .update(cx, |field, cx| field.set_value(&display, cx));
        match crate::library::location::create_library_directory(self.directory.as_deref()) {
            Ok(library) => self.library = Some(library),
            Err(_) => {
                self.busy = false;
                self.stalled = Some(Stalled::NotStarted);
                self.profile = Some(profile);
                self.error = Some("Private storage for profile requests is unavailable.".into());
                cx.notify();
                return;
            }
        }
        self.profile = Some(profile);
        self.connect(cx);
    }

    /// This computer's Git name and email are known. Without both, New profile
    /// opens the fields, since there is nothing to copy; first run keeps them
    /// folded, as they are optional.
    fn found_identity(&mut self, computer: (String, String), cx: &mut Context<Self>) {
        let (name, email) = computer.clone();
        // A recovered request's typed values stay in the fields.
        if !matches!(self.chosen, Some(Identity::Typed(..))) {
            self.git
                .name
                .update(cx, |field, cx| field.set_value(&name, cx));
            self.git
                .email
                .update(cx, |field, cx| field.set_value(&email, cx));
        }
        if (name.is_empty() || email.is_empty()) && !self.first {
            self.git.open = true;
        }
        self.git.computer = Some(computer);
        cx.notify();
    }

    /// What the new profile's agents will commit as.
    fn identity(&self, cx: &gpui::App) -> Identity {
        let typed = (
            self.git.name.read(cx).value().trim().to_owned(),
            self.git.email.read(cx).value().trim().to_owned(),
        );
        let complete = |(name, email): &(String, String)| !name.is_empty() && !email.is_empty();
        match &self.git.computer {
            None => Identity::None,
            Some(computer) if !self.git.open || &typed == computer => {
                if complete(computer) {
                    Identity::Computer
                } else {
                    Identity::None
                }
            }
            Some(_) if typed.0.is_empty() && typed.1.is_empty() => Identity::None,
            Some(_) => Identity::Typed(typed.0, typed.1),
        }
    }

    /// The deepest focusable part of the current screen.
    pub fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        if let Some((setup, _)) = &self.setup {
            return setup.read(cx).focus.clone();
        }
        if let Some((form, _)) = &self.form {
            return form.read(cx).name_focus(cx);
        }
        if self.screen == Screen::Name {
            return self.name.read(cx).focus.clone();
        }
        self.focus.clone()
    }

    pub fn profile_id(&self) -> Option<&str> {
        self.profile
            .as_ref()
            .map(|profile| profile.item().profile_id.as_str())
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.ticket.cancel();
        self.selection.cancel();
        cx.emit(Event::Close);
    }

    /// Continue from the name: create the profile, then connect.
    fn create(&mut self, cx: &mut Context<Self>) {
        if !self.busy && matches!(self.stalled, Some(Stalled::NeedsPro)) {
            // Back here after sign-up, Continue asks again.
            self.stalled = None;
            cx.notify();
            return super::super::settings_window::show_pro(cx);
        }
        if !self.busy
            && let Some(Stalled::Unreadable(key)) = &self.stalled
        {
            let key = key.clone();
            return self.forget_saved(key, cx);
        }
        // Setup named the profile, and waiting for it failed: only the wait
        // is tried again, under the choice already saved with it.
        if !self.busy
            && matches!(self.stalled, Some(Stalled::Failed))
            && let Some(id) = self.adopted.clone()
        {
            self.stalled = None;
            self.error = None;
            self.busy = true;
            return self.wait_first(id, cx);
        }
        if !self.busy
            && let Some(Stalled::Lookup(id)) = &self.stalled
        {
            let id = id.clone();
            self.stalled = None;
            return self.resume_saved(id, cx);
        }
        // What its agents commit as is decided before the profile is made.
        if self.busy
            || self.screen != Screen::Name
            || self.git.computer.is_none()
            || self.name.read(cx).composing()
        {
            return;
        }
        let display = self.name.read(cx).value().trim().to_owned();
        if display.is_empty() {
            return;
        }
        // First run sets the computer up with the profile named, and goes on
        // with the profile setup made or kept.
        if self.first_run_setup.is_some()
            && self.profile.is_none()
            && matches!(self.stalled, None | Some(Stalled::Failed))
        {
            self.chosen = Some(self.identity(cx));
            return self.set_up_first(display, cx);
        }
        let resume = self.stalled.take();
        let request = uuid::Uuid::now_v7().simple().to_string();
        let prepared = match &resume {
            Some(Stalled::Unconfirmed(_) | Stalled::NotStarted | Stalled::Lookup(_)) => None,
            _ => match if self.identity(cx) == Identity::Computer {
                Prepared::create_copying_git_identity(&request, &display)
            } else {
                Prepared::create(&request, &display)
            } {
                Ok(prepared) => Some(prepared),
                Err(_) => {
                    self.error = Some("Give the profile a name.".into());
                    cx.notify();
                    return;
                }
            },
        };
        if let Some(prepared) = &prepared {
            let typed = match self.identity(cx) {
                Identity::Typed(name, email) => Some((name, email)),
                _ => None,
            };
            cx.emit(Event::Creating(
                Controller::key(prepared.request_id()),
                typed,
            ));
        }
        self.error = None;
        self.busy = true;
        // One choice for the whole operation, whatever the fields show later.
        // A new create request takes the fields as they are now; going on
        // with the same request or profile keeps the earlier choice.
        if prepared.is_some() || self.chosen.is_none() {
            self.chosen = Some(self.identity(cx));
        }
        let (client, directory) = (self.client.clone(), self.directory.clone());
        let made = self.profile.clone();
        let ticket = self.ticket.begin();
        let worker = ticket.clone();
        let work = cx
            .background_executor()
            .spawn(async move { make(client, directory, prepared, resume, made, &worker) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |flow, cx| {
                if !flow.ticket.accepts(&ticket) {
                    return;
                }
                match result {
                    Ok(made) => {
                        // A request resumed after the app closed keeps its own
                        // choice; under the Rust service the app sets it.
                        if made.copies_git_identity && flow.chosen == Some(Identity::None) {
                            flow.chosen = Some(Identity::Computer);
                        }
                        flow.library = Some(made.library);
                        flow.profile = Some(made.profile);
                        flow.connect(cx);
                    }
                    // A first run that closed while asking the service for its
                    // profile, before setup made it, goes on with the profile
                    // this computer has, keeping the request's Git choice.
                    Err((Stalled::NeedsPro, ..)) if flow.first_run_setup.is_some() => {
                        flow.busy = false;
                        let display = flow.name.read(cx).value().trim().to_owned();
                        return flow.set_up_first(display, cx);
                    }
                    Err((stalled, profile, message)) => {
                        flow.busy = false;
                        if let Some(profile) = profile {
                            flow.profile = Some(*profile);
                        }
                        flow.stalled = Some(stalled);
                        flow.error = Some(message.into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// First run: set this computer up with the profile `display`, or keep
    /// the one it has, then go on with that profile under the Git choice
    /// already made. A profile it had keeps its own Git settings unless a
    /// name and email were typed for it.
    fn set_up_first(&mut self, display: String, cx: &mut Context<Self>) {
        let Some(setup) = self.first_run_setup.clone() else {
            return;
        };
        self.stalled = None;
        self.error = None;
        self.busy = true;
        let set_up = setup.set_up;
        let work = cx
            .background_executor()
            .spawn(async move { set_up(&display) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |flow, cx| match result {
                Ok(first) => {
                    if first.kept && flow.chosen == Some(Identity::Computer) {
                        flow.chosen = Some(Identity::None);
                    }
                    let typed = match &flow.chosen {
                        Some(Identity::Typed(name, email)) => Some((name.clone(), email.clone())),
                        _ => None,
                    };
                    // Saved before the wait, so a restart carries on with it.
                    cx.emit(Event::Adopted(first.id.clone(), typed));
                    flow.adopted = Some(first.id.clone());
                    flow.wait_first(first.id, cx);
                }
                Err(reason) => flow.first_failed(reason, cx),
            });
        })
        .detach();
        cx.notify();
    }

    /// First run: wait for the profile setup named, then go on with it. A
    /// profile removed meanwhile is forgotten, so Continue sets up again.
    fn wait_first(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(setup) = self.first_run_setup.clone() else {
            return;
        };
        let (waited, client) = (id.clone(), self.client.clone());
        let work = cx
            .background_executor()
            .spawn(async move { wait_for_first(&setup.ready, &client, &waited) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |flow, cx| match result {
                Ok(()) => flow.resume_saved(id, cx),
                Err((_, true)) => {
                    flow.adopted = None;
                    cx.emit(Event::Gone(id));
                    flow.busy = false;
                    flow.stalled = None;
                    flow.error = Some(
                        "The profile made before was removed. Continue to make it again.".into(),
                    );
                    cx.notify();
                }
                Err((reason, false)) => flow.first_failed(reason, cx),
            });
        })
        .detach();
        cx.notify();
    }

    /// First run's setup stopped: say why, with Try again.
    fn first_failed(&mut self, reason: String, cx: &mut Context<Self>) {
        self.busy = false;
        self.stalled = Some(Stalled::Failed);
        self.error = Some(reason.into());
        cx.notify();
    }

    /// Forget the saved request `key`, which can't be read. Nothing is sent;
    /// Continue then makes a new request.
    fn forget_saved(&mut self, key: String, cx: &mut Context<Self>) {
        let (client, directory) = (self.client.clone(), self.directory.clone());
        self.busy = true;
        self.error = None;
        let ticket = self.ticket.begin();
        let work = cx
            .background_executor()
            .spawn(async move { forget_unreadable(&client, directory.as_deref(), &key) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |flow, cx| {
                if !flow.ticket.accepts(&ticket) {
                    return;
                }
                flow.busy = false;
                match result {
                    Ok(()) => {
                        flow.stalled = None;
                        cx.emit(Event::Forgotten);
                    }
                    Err(message) => flow.error = Some(message.into()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Verify the new profile, hand it to the workspace, then go on to
    /// its guide.
    fn connect(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.profile_id().map(str::to_owned) else {
            return;
        };
        self.busy = true;
        let attempt = match self.selection.begin(&self.client, &id) {
            Ok(attempt) => attempt,
            Err(error) => {
                self.busy = false;
                self.stalled = Some(Stalled::NotStarted);
                self.error = Some(crate::desktop::profile_picker::message(&error));
                return;
            }
        };
        let identity = self.chosen.clone().unwrap_or(Identity::None);
        let work = cx.background_executor().spawn(async move { attempt.run() });
        cx.spawn(async move |this, cx| {
            let completion = work.await;
            // The service's own sentence on why it does not serve the profile.
            let reason = completion.reason().map(SharedString::from);
            let _ = this.update(cx, |flow, cx| {
                let Some(result) = flow.selection.accept(completion) else {
                    return;
                };
                flow.busy = false;
                match result {
                    Ok(selected) => {
                        let connection = selected.connection().clone();
                        let typed = matches!(identity, Identity::Typed(..));
                        let chosen = match identity {
                            Identity::Typed(name, email) => Some((name, email)),
                            // The service copies nothing, so a profile with its
                            // own Git settings is given this computer's.
                            Identity::Computer => flow.git.computer.clone(),
                            Identity::None => None,
                        };
                        // A profile on this computer's accounts commits with its
                        // Git settings, so typed values fill the ones it lacks.
                        // Written before the profile is bound, which forgets
                        // the saved choice, and before its agents can start.
                        if let (true, Some(values), Accounts::MachineUser) =
                            (typed, &chosen, selected.item().accounts)
                        {
                            flow.busy = true;
                            let values = values.clone();
                            let work = cx
                                .background_executor()
                                .spawn(async move { fill_computer_identity(values) });
                            cx.spawn(async move |this, cx| {
                                work.await;
                                let _ = this.update(cx, |flow, cx| {
                                    flow.busy = false;
                                    flow.bound(selected, connection, chosen, cx);
                                });
                            })
                            .detach();
                            return;
                        }
                        flow.bound(selected, connection, chosen, cx);
                    }
                    Err(error) => {
                        flow.stalled = Some(Stalled::NotStarted);
                        flow.error = Some(failure_line(reason, &error));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The profile is verified: set its Git choice, hand it to the
    /// workspace, then go on to its guide.
    fn bound(
        &mut self,
        selected: Selected,
        connection: Connection,
        chosen: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if let Some((name, email)) = chosen {
            set_identity(connection.clone(), name, email, cx);
        }
        self.connection = Some(connection);
        cx.emit(Event::Bind(Box::new(selected)));
        self.screen = Screen::Guide;
        self.guide(cx);
        cx.notify();
    }

    /// The guide's screen: its choices, made once the profile is bound.
    fn guide(&mut self, cx: &mut Context<Self>) {
        let (Some(library), Some(profile)) = (self.library.clone(), self.profile.clone()) else {
            return;
        };
        self.ticket.begin();
        // The form is made in the window that shows it, on the next frame.
        self.pending_guide = Some((library, profile));
        cx.notify();
    }

    /// Make the guide's choices, focused on its name.
    fn show_guide(
        &mut self,
        library: PathBuf,
        profile: Profile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.client.clone();
        let (first, connection) = (self.first, self.connection.clone());
        let skip = if first {
            "Use a terminal instead"
        } else {
            "Skip for now"
        };
        let form = cx.new(|cx| {
            let mut form = choices::Form::new(client, library, profile, skip, window, cx);
            form.as_guide(first, connection, window, cx);
            form
        });
        window.focus(&form.read(cx).name_focus(cx), cx);
        let events = cx.subscribe_in(&form, window, |flow, form, event, window, cx| {
            if !flow.form.as_ref().is_some_and(|(active, _)| active == form) {
                return;
            }
            match event {
                choices::Event::Back => {
                    cx.emit(Event::Terminal);
                    flow.close(cx);
                }
                choices::Event::Opened(open) => {
                    cx.emit(Event::Open(open.clone()));
                    flow.close(cx);
                }
                choices::Event::Recover => {
                    let Some(controller) = form.read(cx).controller() else {
                        return;
                    };
                    let profile = Some(form.read(cx).profile_id().to_owned());
                    let setup = cx.new(|cx| setup::Pane::from_controller(controller, profile, cx));
                    // The choices stay behind it, so Back returns to them as they were.
                    flow.show_setup(setup, window, cx);
                }
                // A guide starts itself.
                choices::Event::Submit => {}
            }
        });
        self.form = Some((form, events));
    }

    /// Earlier starts of the guide; Back returns to its choices.
    fn show_setup(
        &mut self,
        setup: Entity<setup::Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&setup.read(cx).focus.clone(), cx);
        cx.subscribe(&setup, |_, _, open: &Open, cx| {
            cx.emit(Event::Open(open.clone()))
        })
        .detach();
        cx.observe(&setup, |_, _, cx| cx.notify()).detach();
        let back = cx.subscribe_in(&setup, window, |flow, _, _: &super::Back, window, cx| {
            flow.setup = None;
            match &flow.form {
                Some((form, _)) => {
                    form.update(cx, |form, cx| form.returned(cx));
                    window.focus(&form.read(cx).name_focus(cx), cx);
                }
                None => flow.guide(cx),
            }
            cx.notify();
        });
        self.setup = Some((setup, back));
        cx.notify();
    }

    /// The current screen's title, line and body, for the stage to draw.
    pub fn parts(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Parts {
        if let Some((library, profile)) = self.pending_guide.take() {
            self.show_guide(library, profile, window, cx);
        }
        match self.screen {
            Screen::Name => Parts {
                key: "name",
                title: if self.first {
                    "Name your first profile"
                } else {
                    "New profile"
                }
                .into(),
                line: "A profile keeps its own agents and settings, apart from your other work.".into(),
                body: self.name_body(window, cx).into_any_element(),
            },
            Screen::Guide => Parts {
                key: "guide",
                title: if self.first {
                    "Start your orchestrator"
                } else {
                    "Start its orchestrator"
                }
                .into(),
                line: "Your orchestrator learns what you\u{2019}re working on and proposes the agents for it. You approve each one.".into(),
                body: match (&self.setup, &self.form) {
                    (Some((setup, _)), _) => div()
                        .w_full()
                        .h(px(tokens().size.setup_stage))
                        .child(setup.clone())
                        .into_any_element(),
                    (None, Some((form, _))) => form.clone().into_any_element(),
                    (None, None) => div().into_any_element(),
                },
            },
        }
    }

    /// The name screen: the profile's name, what its agents commit as, and
    /// Continue.
    fn name_body(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let meta =
            |text: SharedString, color| ui::text(div().text_color(color), &t.text.meta).child(text);
        let typed = self.name.read(cx).value().trim().to_owned();
        let label = match (&self.busy, &self.stalled) {
            (true, _) => format!(
                "Setting up {}…",
                if typed.is_empty() { "profile" } else { &typed }
            ),
            // It sends the create again, which may make the profile.
            (false, Some(Stalled::Unconfirmed(_))) => "Try the same request again".to_owned(),
            // It reads the profile made before again.
            (false, Some(Stalled::Lookup(_))) => "Check again".to_owned(),
            (false, Some(Stalled::Unreadable(_))) => "Forget it".to_owned(),
            (false, Some(Stalled::NotStarted | Stalled::Failed)) => "Try again".to_owned(),
            (false, Some(Stalled::NeedsPro)) => "Sign up for Pro".to_owned(),
            (false, None) => "Continue".to_owned(),
        };
        let name_field = ui::setup_field(self.name.read(cx).focus.is_focused(window))
            .child(ui::profile_mark(
                if typed.is_empty() { "?" } else { &typed },
                t.size.profile_mark,
            ))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .child(self.name.clone())
                    .when(typed.is_empty() && !self.first, |el| {
                        el.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .h_full()
                                .flex()
                                .items_center()
                                .text_color(c.faint)
                                .child("Profile name, such as Client work"),
                        )
                    }),
            );
        // What its agents commit as: this computer's own, which can change.
        let locked = self.busy
            || self.adopted.is_some()
            || matches!(
                self.stalled,
                Some(Stalled::Unconfirmed(_) | Stalled::NotStarted | Stalled::Lookup(_))
            );
        let sent = self.sent();
        // Hidden fields can't keep focus: the screen takes it instead.
        if sent.is_some()
            && [&self.git.name, &self.git.email]
                .iter()
                .any(|field| field.read(cx).focus.is_focused(window))
        {
            window.focus(&self.focus, cx);
        }
        let git = if self.git.open && sent.is_none() {
            let field = |entity: &Entity<NameField>, hint: &'static str| {
                let empty = entity.read(cx).value().is_empty();
                ui::setup_field(entity.read(cx).focus.is_focused(window)).child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .child(entity.clone())
                        .when(empty, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .text_color(c.faint)
                                    .child(hint),
                            )
                        }),
                )
            };
            let empty = self.git.name.read(cx).value().is_empty()
                && self.git.email.read(cx).value().is_empty();
            div()
                .pt(px(t.space.s16))
                .flex()
                .flex_col()
                .child(
                    div()
                        .pb(px(t.space.s6))
                        .child(meta("Git commits as".into(), c.muted)),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(t.space.s8))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(field(&self.git.name, "Your name")),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(field(&self.git.email, "Email")),
                        ),
                )
                .when(empty, |el| {
                    el.child(div().pt(px(t.space.s6)).child(meta(
                        "Leave these empty to set them later, inside the profile.".into(),
                        c.muted,
                    )))
                })
                .into_any_element()
        } else if self.first
            && sent.is_none()
            && self
                .git
                .computer
                .as_ref()
                .is_some_and(|(name, email)| name.is_empty() || email.is_empty())
        {
            // A computer without a Git name and email: first run asks for
            // none, and offers to add them.
            ui::text(
                div()
                    .pt(px(t.space.s12))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(t.space.s8))
                    .text_color(c.muted),
                &t.text.meta,
            )
            .child("Git name and email, optional")
            .when(!locked, |el| {
                el.child(ui::text_action("git-add", "Add").on_click(cx.listener(
                    |flow, _, window, cx| {
                        flow.git.open = true;
                        window.focus(&flow.git.name.read(cx).focus.clone(), cx);
                        cx.notify();
                    },
                )))
            })
            .into_any_element()
        } else if let Some((name, email)) = sent.as_ref().or(self.git.computer.as_ref()) {
            ui::text(
                div()
                    .pt(px(t.space.s12))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(t.space.s8))
                    .text_color(c.muted),
                &t.text.meta,
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s4))
                    .whitespace_nowrap()
                    .child(div().flex_shrink_0().child("Git commits as"))
                    .child(div().flex_shrink_0().text_color(c.text).child(name.clone()))
                    .when(!email.is_empty(), |el| {
                        el.child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(format!("<{email}>")),
                        )
                    }),
            )
            // The first profile commits as this computer does; its settings
            // change later, inside the profile or with Git itself.
            .when(!locked && !self.first, |el| {
                el.child(
                    ui::text_action("git-change", "Change").on_click(cx.listener(
                        |flow, _, window, cx| {
                            flow.git.open = true;
                            window.focus(&flow.git.name.read(cx).focus.clone(), cx);
                            cx.notify();
                        },
                    )),
                )
            })
            .into_any_element()
        } else {
            div().into_any_element()
        };
        div()
            .id("profile-name")
            .w_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .child(name_field)
            .child(git)
            .child(
                div().pt(px(t.space.s20)).child(
                    ui::setup_button(
                        "profile-flow-continue",
                        label,
                        // Forgetting a request that can't be read needs no name.
                        matches!(self.stalled, Some(Stalled::Unreadable(_)))
                            || (!typed.is_empty() && self.git.computer.is_some()),
                        self.busy,
                    )
                    .on_click(cx.listener(|flow, _, _, cx| flow.create(cx))),
                ),
            )
            .children(self.error.clone().map(|error| {
                div()
                    .pt(px(t.space.s10))
                    .flex()
                    .justify_center()
                    .text_center()
                    .child(meta(error, c.attention_text))
            }))
            .when(!self.first, |el| {
                el.child(
                    div().pt(px(t.space.s12)).flex().justify_center().child(
                        ui::text_action("profile-flow-cancel", "Cancel")
                            .on_click(cx.listener(|flow, _, _, cx| flow.close(cx))),
                    ),
                )
            })
            // First run whose setup failed: the terminals work without it.
            .when(
                self.first && !self.busy && matches!(self.stalled, Some(Stalled::Failed)),
                |el| {
                    el.child(
                        div().pt(px(t.space.s12)).flex().justify_center().child(
                            ui::text_action("terminals-only", "Continue with terminals")
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Terminal))),
                        ),
                    )
                },
            )
    }

    /// Return and esc on the name screen: continue, and for New profile, cancel.
    fn key(&mut self, event: &gpui::KeyDownEvent, cx: &mut Context<Self>) -> bool {
        if self.screen != Screen::Name
            || [&self.name, &self.git.name, &self.git.email]
                .iter()
                .any(|field| field.read(cx).composing())
        {
            return false;
        }
        match event.keystroke.key.as_str() {
            "escape" if !self.first => self.close(cx),
            "enter" => self.create(cx),
            _ => return false,
        }
        true
    }

    /// Tab moves between the name and, while open, the Git fields.
    /// The Git name and email typed for a request already sent, while it
    /// is pending: shown as they are, not as fields.
    fn sent(&self) -> Option<(String, String)> {
        let pending = self.busy
            || self.adopted.is_some()
            || matches!(
                self.stalled,
                Some(Stalled::Unconfirmed(_) | Stalled::NotStarted | Stalled::Lookup(_))
            );
        match &self.chosen {
            Some(Identity::Typed(name, email)) if pending => Some((name.clone(), email.clone())),
            _ => None,
        }
    }

    fn tab(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.screen != Screen::Name {
            return false;
        }
        let mut fields = vec![self.name.read(cx).focus.clone()];
        if self.git.open && self.sent().is_none() {
            fields.push(self.git.name.read(cx).focus.clone());
            fields.push(self.git.email.read(cx).focus.clone());
        }
        let at = fields
            .iter()
            .position(|f| f.is_focused(window))
            .unwrap_or(0);
        let next = if back {
            (at + fields.len() - 1) % fields.len()
        } else {
            (at + 1) % fields.len()
        };
        window.focus(&fields[next], cx);
        true
    }

    /// A screen's words and body, cross-faded in as the screen arrives.
    pub fn stage(
        &mut self,
        id: &'static str,
        top: f32,
        mark: impl IntoElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let Parts {
            key,
            title,
            line,
            body,
        } = self.parts(window, cx);
        // A screen fades in as it arrives; the first one is already there.
        let step = tokens().motion.step_ms;
        let now = std::time::Instant::now();
        match self.arrived {
            Some((shown, _)) if shown == key => {}
            Some(_) if !onboarding::reduce_motion() => self.arrived = Some((key, now)),
            _ => {
                let past = now.checked_sub(Duration::from_secs(1)).unwrap_or(now);
                self.arrived = Some((key, past));
            }
        }
        let shown = self.arrived.map_or(1.0, |(_, since)| {
            (since.elapsed().as_secs_f32() * 1000.0 / step).min(1.0)
        });
        if shown < 1.0 {
            window.request_animation_frame();
        }
        let fade = |element: AnyElement| div().w_full().opacity(shown).child(element);
        ui::setup_stage(
            id,
            top,
            mark,
            fade(ui::setup_title(title).into_any_element()),
            fade(ui::setup_line(line).into_any_element()),
            fade(body),
        )
        .capture_key_down(cx.listener(|flow, event: &gpui::KeyDownEvent, window, cx| {
            let tab = event.keystroke.key == "tab"
                && flow.tab(event.keystroke.modifiers.shift, window, cx);
            if tab || flow.key(event, cx) {
                cx.stop_propagation();
            }
        }))
    }
}

/// This computer's own Git name and email, either empty when unset or not
/// read.
fn computer_identity() -> (String, String) {
    let path = onboarding::probe::login_path();
    let read = |key| global_value(git(&path), key).unwrap_or_default();
    (read("user.name"), read("user.email"))
}

/// Git, found on `path`, the login shell's, as a terminal finds it.
fn git(path: &str) -> std::process::Command {
    let mut git = std::process::Command::new("git");
    git.env("PATH", path);
    git
}

/// `key` in this computer's own Git settings, files they include among
/// them, with `git` the command to ask: empty when it is not set, `None`
/// when it couldn't be read.
fn global_value(mut git: std::process::Command, key: &str) -> Option<String> {
    let output = git
        .args(["config", "--global", "--includes", "--get", key])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    match output.status.code() {
        Some(0) => Some(String::from_utf8_lossy(&output.stdout).trim().to_owned()),
        // Git's own answer for a key that isn't set.
        Some(1) => Some(String::new()),
        _ => None,
    }
}

/// Set a Git name and email typed for a new profile inside it: a shell in
/// the profile, with its own home, runs `git config --global` and exits.
/// Agent Backbone copies none into a profile, so this is how one is set,
/// this computer's own or one typed here. A shell whose `GIT_CONFIG_GLOBAL`
/// is not in the profile's own folder shares this computer's settings, which
/// are left alone. Best effort: a failure is logged, and the
/// profile still works.
fn set_identity(connection: Connection, name: String, email: String, cx: &mut Context<Flow>) {
    cx.background_executor()
        .spawn(async move {
            if let Err(error) = typed_identity(&connection, &name, &email) {
                tracing::warn!(event = "profile_git_identity_failed", %error, "Git identity not set");
            }
        })
        .detach();
}

/// Give this computer's own Git settings the typed name and email it lacks,
/// for a profile that uses this computer's accounts: its agents commit with
/// these settings, and a profile shell can't change them. Values already
/// set stay, read as the values are written. Best effort: a failure is
/// logged. Blocks; runs off the UI thread.
fn fill_computer_identity(typed: (String, String)) {
    let path = onboarding::probe::login_path();
    for (key, value) in missing_identity(typed, |key| global_value(git(&path), key)) {
        let written = git(&path)
            .args(["config", "--global", "--", key, &value])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success());
        if !written {
            tracing::warn!(
                event = "computer_git_identity_failed",
                key,
                "Git identity not set"
            );
        }
    }
}

/// The Git settings a typed pair adds to this computer's, as `read` reads
/// them: the ones it lacks. One that can't be read is left alone.
fn missing_identity(
    typed: (String, String),
    read: impl Fn(&str) -> Option<String>,
) -> Vec<(&'static str, String)> {
    [("user.name", typed.0), ("user.email", typed.1)]
        .into_iter()
        .filter(|(key, value)| !value.is_empty() && read(key).is_some_and(|set| set.is_empty()))
        .collect()
}

fn typed_identity(connection: &Connection, name: &str, email: &str) -> Result<(), String> {
    use std::io::Write;
    // The profile's shell may be fish, tcsh or nushell, which quote differently,
    // so it is typed only `exec /bin/sh <file>`, read alike by all of them. The
    // script removes its file, and the session ends when it finishes.
    // The profile's own folder holds its tmux socket.
    let folder = connection
        .tmux_socket()
        .parent()
        .and_then(std::path::Path::to_str)
        .ok_or("the profile's folder is not known")?;
    let script = identity_script(name, email, folder);
    let session = connection
        .ensure_shell(&identity_shell_id(), None)
        .map_err(|error| format!("{error:?}"))?;
    let mut file = tempfile::Builder::new()
        .prefix("agent-interface-identity-")
        .tempfile()
        .map_err(|error| error.to_string())?;
    file.write_all(script.as_bytes())
        .map_err(|error| error.to_string())?;
    let path = file
        .path()
        .to_str()
        .filter(|path| {
            path.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"/._-".contains(&byte))
        })
        .ok_or("the temporary folder's path needs quoting")?;
    let command = format!("exec /bin/sh {path}");
    let tmux =
        agent_interface_tmux::connection::tmux_binary().map_err(|error| error.to_string())?;
    let target = format!("={session}:");
    for keys in [["-l", command.as_str()], ["Enter", ""]] {
        let mut command = std::process::Command::new(&tmux);
        command
            .arg("-S")
            .arg(connection.tmux_socket())
            .args(["send-keys", "-t", &target])
            .arg(keys[0]);
        if !keys[1].is_empty() {
            command.arg(keys[1]);
        }
        let status = command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map_err(|error| error.to_string())?;
        if !status.success() {
            return Err(format!("tmux send-keys exited with {status}"));
        }
    }
    // The shell reads the file after this returns; the script removes it.
    file.keep().map_err(|error| error.to_string())?;
    Ok(())
}

/// A new shell's ID for the identity step: 12 lowercase hexadecimal
/// digits, as the Rust service requires and pane shells already use.
fn identity_shell_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_owned()
}

/// A `/bin/sh` script, run with its own path as `$0`, that sets the identity.
/// Given the profile's `folder`, it does so only where `GIT_CONFIG_GLOBAL`
/// is a file inside it.
fn identity_script(name: &str, email: &str, folder: &str) -> String {
    let mut script = String::from("rm -f -- \"$0\"\n");
    script.push_str(&format!(
        "case \"$GIT_CONFIG_GLOBAL\" in */../*) exit 0 ;; {}/*) ;; *) exit 0 ;; esac\n",
        quote(folder)
    ));
    for (key, value) in [("user.name", name), ("user.email", email)] {
        if !value.is_empty() {
            script.push_str(&format!("git config --global {key} {}\n", quote(value)));
        }
    }
    script
}

/// A value as one POSIX shell word.
fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

type Failure = (Stalled, Option<Box<Profile>>, &'static str);

/// Create (or confirm) the profile. Runs off the main thread.
fn make(
    client: Client,
    directory: Option<PathBuf>,
    prepared: Option<Prepared>,
    resume: Option<Stalled>,
    made: Option<Profile>,
    live: &AtomicBool,
) -> Result<Made, Failure> {
    let alive = || live.load(Ordering::Acquire);
    let storage = "Private storage for profile requests is unavailable.";
    // A profile already made stays the one to use, whatever storage says.
    let unavailable = |made: &Option<Profile>| match made {
        Some(profile) => (
            Stalled::NotStarted,
            Some(Box::new(profile.clone())),
            storage,
        ),
        None => (Stalled::Failed, None, storage),
    };
    let library = crate::library::location::create_library_directory(directory.as_deref())
        .map_err(|_| unavailable(&made))?;
    let controller = journal::Journal::open(&library.join("profile-operations"))
        .map(|journal| Controller::new(journal, &client))
        .map_err(|_| unavailable(&made))?;
    let mut copies_git_identity = prepared.as_ref().is_some_and(Prepared::copies_git_identity);
    let profile = match (made, resume) {
        // Read it again: an earlier attempt may have changed it.
        (Some(profile), Some(Stalled::NotStarted)) => client
            .show(&profile.item().profile_id, &alive)
            .unwrap_or(profile),
        (_, resume) => {
            let receipt = match (prepared, resume) {
                (Some(prepared), _) => {
                    let key = Controller::key(prepared.request_id());
                    let result = controller
                        .enqueue(prepared)
                        .and_then(|_| controller.submit(&key, &alive));
                    result.map_err(|_| unconfirmed(key))?
                }
                (None, Some(Stalled::Unconfirmed(key))) => {
                    copies_git_identity = controller
                        .read(&key)
                        .is_ok_and(|saved| saved.copies_git_identity);
                    recover(&controller, &key, &alive)?
                }
                _ => return Err((Stalled::Failed, None, "Give the profile a name.")),
            };
            match (receipt.status, receipt.identity) {
                (Status::Succeeded, Some(identity)) => {
                    client.show(&identity.profile_id, &alive).map_err(|_| {
                        // Made, then removed: only the list can say so, and
                        // then a new request is safe.
                        let gone = client.list(&alive).is_ok_and(|items| {
                            items
                                .iter()
                                .all(|item| item.profile_id != identity.profile_id)
                        });
                        if gone {
                            (
                                Stalled::Failed,
                                None,
                                "The profile made before was removed. Try again to make it again.",
                            )
                        } else {
                            unconfirmed(Controller::key(&receipt.request_id))
                        }
                    })?
                }
                (Status::Succeeded, None) => {
                    return Err(unconfirmed(Controller::key(&receipt.request_id)));
                }
                (Status::Failed, _) if receipt.error_code.as_deref() == Some("pro_required") => {
                    return Err((
                        Stalled::NeedsPro,
                        None,
                        "Another profile needs Pro. Sign up in Settings › Pro, then come back \
                             and continue.",
                    ));
                }
                (Status::Failed, _) => {
                    return Err((
                        Stalled::Failed,
                        None,
                        "The profile could not be made. Try again.",
                    ));
                }
            }
        }
    };
    // The service serves a profile from the moment it makes it.
    Ok(Made {
        library,
        profile,
        copies_git_identity,
    })
}

/// The receipt of a create request sent before, reading what is saved first:
/// after a restart it may never have been sent, or may already have finished.
/// Asking again resends the identical request under its original ID, which
/// the service treats as the same request, never a second profile.
fn recover(
    controller: &Controller,
    key: &str,
    alive: &dyn Fn() -> bool,
) -> Result<Receipt, Failure> {
    match controller.read(key) {
        Err(controller::Error::Missing) => Err((
            Stalled::Failed,
            None,
            "The profile could not be made. Try again.",
        )),
        Err(
            controller::Error::Invalid
            | controller::Error::Storage(journal::Error::Invalid | journal::Error::TooLarge),
        ) => Err((
            Stalled::Unreadable(key.to_owned()),
            None,
            "The saved request for this profile can't be read. Forget it to make the profile again.",
        )),
        Ok(snapshot) => match (snapshot.terminal, snapshot.phase) {
            (Some(receipt), _) => Ok(receipt),
            (None, Phase::Prepared) => controller.submit(key, alive),
            // Asking again resends the same request once; the service
            // answers it with its first result.
            (None, Phase::Submitted) => controller.retry(key, alive),
        }
        .map_err(|_| unconfirmed(key.to_owned())),
        Err(_) => Err(unconfirmed(key.to_owned())),
    }
}

/// Forget the unreadable saved create request `key` without running any
/// command. Runs off the main thread.
fn forget_unreadable(
    client: &Client,
    directory: Option<&std::path::Path>,
    key: &str,
) -> Result<(), &'static str> {
    let storage = "Private storage for profile requests is unavailable.";
    let library =
        crate::library::location::create_library_directory(directory).map_err(|_| storage)?;
    let journal =
        journal::Journal::open(&library.join("profile-operations")).map_err(|_| storage)?;
    Controller::new(journal, client)
        .forget_unreadable(key)
        .map_err(|_| "The saved request could not be forgotten. Try again.")
}

/// Why the new profile could not be reached: the service's own sentence
/// when it gave one, as given.
fn failure_line(reason: Option<SharedString>, error: &crate::profiles::Error) -> SharedString {
    reason.unwrap_or_else(|| crate::desktop::profile_picker::message(error))
}

fn unconfirmed(key: String) -> Failure {
    (
        Stalled::Unconfirmed(key),
        None,
        "It isn't confirmed yet whether the profile was made. Try the same request again.",
    )
}

impl Render for Flow {
    /// New profile, later: the same screens inside the content area.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tokens();
        let top = ui::setup_top(f32::from(window.viewport_size().height));
        let mark = scene::mark(t.size.setup_mark, scene::Face::icon(), 1.0);
        div().size_full().bg(colors().ground).child(self.stage(
            "profile-flow",
            top,
            mark,
            window,
            cx,
        ))
    }
}

/// Waits with `ready` for the first profile `id`. When it doesn't answer,
/// also says whether a list without it shows it removed.
fn wait_for_first(ready: &Ready, client: &Client, id: &str) -> Result<(), (String, bool)> {
    ready(id).map_err(|reason| {
        let gone = client
            .list(&|| true)
            .is_ok_and(|items| items.iter().all(|item| item.profile_id != id));
        (reason, gone)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_first_profile_removed_during_the_wait_is_reported_gone() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let client = provider(&root);
        let failing: Ready = std::sync::Arc::new(|_| Err("It didn't answer.".into()));
        let answering: Ready = std::sync::Arc::new(|_| Ok(()));
        assert_eq!(wait_for_first(&answering, &client, "0a1b2c3d4e5f"), Ok(()));
        // The list can't be read: only the wait is tried again.
        assert_eq!(
            wait_for_first(&failing, &client, "0a1b2c3d4e5f"),
            Err(("It didn't answer.".into(), false))
        );
        std::fs::write(root.join("reply"), r#"{"profiles": []}"#).unwrap();
        assert_eq!(
            wait_for_first(&failing, &client, "0a1b2c3d4e5f"),
            Err(("It didn't answer.".into(), true))
        );
    }

    /// A stand-in for the service's `profiles create` in `root`: it counts
    /// each call and prints `reply`, and its outcome is unknown until there is
    /// one.
    fn provider(root: &std::path::Path) -> Client {
        use std::os::unix::fs::PermissionsExt;
        // Executing a file that any process holds open for writing fails on Linux
        // with ETXTBSY, and a child another test thread forks while this one writes
        // inherits the descriptor. So `cp` writes the executed file, in its own
        // process, and this process never opens it for writing.
        let source = root.join("provider.sh");
        std::fs::write(
            &source,
            "#!/bin/sh\nd=$(dirname \"$0\")\nprintf '%s\\n' \"$2\" >> \"$d/calls\"\nprintf '%s\\n' \"$*\" >> \"$d/arguments\"\n[ -f \"$d/reply\" ] || exit 4\n/bin/cat \"$d/reply\"\n",
        )
        .unwrap();
        let provider = root.join("provider");
        let copied = std::process::Command::new("/bin/cp")
            .arg(&source)
            .arg(&provider)
            .status()
            .unwrap();
        assert!(copied.success());
        std::fs::set_permissions(&provider, std::fs::Permissions::from_mode(0o700)).unwrap();
        Client::new(provider, "/usr/bin:/bin".into()).unwrap()
    }
    fn made(root: &std::path::Path) {
        std::fs::write(
            root.join("reply"),
            serde_json::json!({
                "state": "serving", "protocol_version": 2, "profile_id": "0a1b2c3d4e5f",
                "display_name": "Example", "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
                "machine": {"id": "5f2c9e0d1b7a4e38"}, "socket": "/run/profile/api.sock",
                "tmux_socket": "/run/profile/tmux.sock", "credential_reference": {"type": "socket"}
            })
            .to_string(),
        )
        .unwrap();
    }

    #[test]
    fn settings_reopens_an_unconfirmed_create_and_only_resends_on_request() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let client = provider(&root);
        let controller = Controller::new(
            journal::Journal::open(&root.join("profile-operations")).unwrap(),
            &client,
        );
        let prepared = Prepared::create("request-a", "Example").unwrap();
        let key = controller.enqueue(prepared).unwrap().key;
        // No answer yet: the send is recorded, but nothing came back.
        assert!(controller.submit(&key, &|| true).is_err());
        drop(controller);
        let live = std::sync::atomic::AtomicBool::new(true);
        let other = tempfile::tempdir().unwrap();
        let other = other.path().canonicalize().unwrap();
        let other_library = super::super::open_management(None, Some(other), None, &live).unwrap();
        assert!(other_library.controller.unwrap().ids().unwrap().is_empty());
        let reopened =
            super::super::open_management(None, Some(root.clone()), None, &live).unwrap();
        let controller = reopened.controller.unwrap();
        let super::super::Page::History { rows, .. } = reopened.page.unwrap() else {
            panic!("Settings did not reopen the saved requests");
        };
        assert_eq!(rows.len(), 1);
        let snapshot = rows[0].1.as_ref().unwrap();
        assert_eq!(snapshot.key, key);
        assert_eq!(snapshot.display_name.as_deref(), Some("Example"));
        assert_eq!(super::super::status(snapshot), "Outcome not yet confirmed");
        let visible_from_profile = |id| {
            let super::super::Page::History { ids, .. } =
                super::super::history(&controller, Some(id), None, 0, &live).unwrap()
            else {
                panic!("expected saved requests")
            };
            ids.contains(&key)
        };
        assert!(visible_from_profile("0a1b2c3d4e5f"));
        let (record, error) =
            super::super::Command::Read.run(&controller, &key, None, &|| true, || {
                panic!("reading history resolved a provider")
            });
        assert!(error.is_none());
        assert_eq!(record.unwrap().request_id, "request-a");
        assert_eq!(
            std::fs::read_to_string(root.join("calls")).unwrap(),
            "create\n"
        );
        made(&root);
        let (saved, error) =
            super::super::Command::Retry.run(&controller, &key, None, &|| true, || Some(client));
        assert!(error.is_none());
        assert_eq!(saved.unwrap().terminal.unwrap().status, Status::Succeeded);
        let calls = std::fs::read_to_string(root.join("calls")).unwrap();
        assert_eq!(calls, "create\ncreate\n");
        let arguments = std::fs::read_to_string(root.join("arguments")).unwrap();
        let lines: Vec<_> = arguments.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("--request-id request-a "));
        assert_eq!(lines[0], lines[1]);
        assert!(visible_from_profile("0a1b2c3d4e5f"));
        assert!(!visible_from_profile("000000000001"));
        let super::super::Page::History { ids, rows, .. } = super::super::history(
            &controller,
            Some("000000000001"),
            Some(vec![key.clone()]),
            0,
            &live,
        )
        .unwrap() else {
            panic!("expected saved requests");
        };
        assert!(ids.is_empty() && rows.is_empty());
        let mut previous = vec![key.clone()];
        for n in 1..18 {
            let draft = Prepared::create(&format!("page-request-{n}"), "Example").unwrap();
            previous.push(controller.enqueue(draft).unwrap().key);
        }
        let unseen = previous[16..].to_vec();
        let super::super::Page::History { rows, .. } =
            super::super::history(&controller, Some("000000000001"), Some(previous), 16, &live)
                .unwrap()
        else {
            panic!("expected second page");
        };
        assert_eq!(
            rows.into_iter().map(|(id, _)| id).collect::<Vec<_>>(),
            unseen
        );
        let (record, _) = super::super::Command::Read.run(
            &controller,
            &key,
            Some("000000000001"),
            &|| true,
            || None,
        );
        assert!(matches!(
            record,
            Err(crate::profiles::controller::Error::Missing)
        ));
    }

    #[test]
    fn leaving_settings_during_provider_resolution_keeps_the_request_prepared() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let client = provider(&root);
        let journal = root.join("profile-operations");
        let writer = Controller::new(journal::Journal::open(&journal).unwrap(), &client);
        let key = writer
            .enqueue(Prepared::create("before-resolve", "Example").unwrap())
            .unwrap()
            .key;
        let reader = Controller::for_history(journal::Journal::open(&journal).unwrap(), None);
        let mut ticket = super::super::Ticket::default();
        let live = ticket.begin();
        let (record, error) = super::super::Command::Submit.run(
            &reader,
            &key,
            None,
            &|| live.load(std::sync::atomic::Ordering::Acquire),
            || {
                ticket.cancel();
                Some(client)
            },
        );
        assert!(error.is_some());
        assert_eq!(
            record.unwrap().phase,
            crate::profiles::controller::Phase::Prepared
        );
        assert!(!root.join("calls").exists());
    }

    #[test]
    fn an_unanswered_request_is_asked_again_once_and_stays_unconfirmed() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let client = provider(&root);
        let controller = Controller::new(
            journal::Journal::open(&root.join("journal")).unwrap(),
            &client,
        );
        let prepared = Prepared::create("request-a", "Example").unwrap();
        let key = controller.enqueue(prepared).unwrap().key;
        assert!(controller.submit(&key, &|| true).is_err());
        // Still no answer: one more send, and the outcome stays unknown.
        let Err((Stalled::Unconfirmed(stalled), None, _)) = recover(&controller, &key, &|| true)
        else {
            panic!("an unanswered request was not left unconfirmed");
        };
        assert_eq!(stalled, key);
        let calls = std::fs::read_to_string(root.join("calls")).unwrap();
        assert_eq!(calls, "create\ncreate\n");
    }

    #[test]
    fn a_profile_that_cant_be_reached_shows_the_services_reason() {
        use agent_interface_roster::profiles::Error as ProfileError;
        let error = crate::profiles::Error::Profile(ProfileError::NotReady);
        assert_eq!(
            failure_line(Some("Its folder can't be read.".into()), &error),
            "Its folder can't be read."
        );
        assert_eq!(
            failure_line(None, &error),
            crate::desktop::profile_picker::message(&error)
        );
    }

    #[test]
    fn a_saved_request_that_cant_be_read_is_forgotten_never_sent() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let client = provider(&root);
        made(&root);
        let journal = root.join("profile-operations");
        let key = Controller::key("request-a");
        crate::profiles::controller::tests::save_unreadable(&journal, &key);
        let controller = Controller::new(journal::Journal::open(&journal).unwrap(), &client);
        let Err((Stalled::Unreadable(stalled), None, _)) = recover(&controller, &key, &|| true)
        else {
            panic!("an unreadable request was not offered to be forgotten");
        };
        assert_eq!(stalled, key);
        forget_unreadable(&client, Some(&root), &key).unwrap();
        assert!(matches!(
            controller.read(&key),
            Err(controller::Error::Missing)
        ));
        assert!(!root.join("calls").exists());
    }

    #[test]
    fn a_saved_create_request_is_looked_up_never_made_again() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let client = provider(&root);
        made(&root);
        let controller = Controller::new(
            journal::Journal::open(&root.join("journal")).unwrap(),
            &client,
        );
        let calls = || std::fs::read_to_string(root.join("calls")).unwrap_or_default();
        // Saved, but the app closed before the request was written: nothing was made.
        let missing = Controller::key("request-b");
        assert!(matches!(
            recover(&controller, &missing, &|| true),
            Err((Stalled::Failed, None, _))
        ));
        // Written, but closed before it was sent: send that same request.
        let prepared = Prepared::create("request-a", "Example").unwrap();
        let key = controller.enqueue(prepared).unwrap().key;
        let Ok(receipt) = recover(&controller, &key, &|| true) else {
            panic!("the saved request was not sent");
        };
        assert_eq!(receipt.status, Status::Succeeded);
        assert_eq!(calls(), "create\n");
        // Already finished: its saved receipt, with no command at all.
        assert!(recover(&controller, &key, &|| true).is_ok_and(|saved| saved == receipt));
        assert_eq!(calls(), "create\n");
    }

    #[test]
    fn a_typed_pair_fills_only_what_the_computer_lacks() {
        let typed = || ("Sam".to_owned(), "sam@example.com".to_owned());
        let computer = |name: &'static str, email: Option<&'static str>| {
            move |key: &str| match key {
                "user.name" => Some(name.to_owned()),
                _ => email.map(str::to_owned),
            }
        };
        assert_eq!(
            missing_identity(typed(), computer("", Some(""))),
            [
                ("user.name", "Sam".to_owned()),
                ("user.email", "sam@example.com".to_owned())
            ]
        );
        assert_eq!(
            missing_identity(typed(), computer("Kim", Some(""))),
            [("user.email", "sam@example.com".to_owned())]
        );
        assert!(missing_identity(typed(), computer("Kim", Some("kim@example.com"))).is_empty());
        // An email that couldn't be read is not written over.
        assert!(missing_identity(typed(), computer("Kim", None)).is_empty());
        assert!(
            missing_identity((String::new(), String::new()), computer("", Some(""))).is_empty()
        );
    }

    #[test]
    fn an_included_git_setting_counts_as_set() {
        let home = tempfile::tempdir().unwrap();
        let included = home.path().join("identity.gitconfig");
        std::fs::write(&included, "[user]\n\temail = kim@example.com\n").unwrap();
        let config = home.path().join("gitconfig");
        std::fs::write(
            &config,
            format!("[include]\n\tpath = {}\n", included.display()),
        )
        .unwrap();
        let isolated = || {
            let mut git = std::process::Command::new("git");
            git.env("HOME", home.path())
                .env("XDG_CONFIG_HOME", home.path())
                .env("GIT_CONFIG_GLOBAL", &config)
                .env("GIT_CONFIG_NOSYSTEM", "1");
            git
        };
        assert_eq!(
            global_value(isolated(), "user.email").as_deref(),
            Some("kim@example.com")
        );
        assert_eq!(global_value(isolated(), "user.name").as_deref(), Some(""));
    }

    #[test]
    fn a_typed_identity_is_one_shell_word_each() {
        assert_eq!(quote("Sam Rivera"), "'Sam Rivera'");
        assert_eq!(quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn the_identity_script_keeps_every_character_and_removes_itself() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("identity");
        // Never the developer's own global configuration.
        let config = home.path().join("gitconfig");
        let (name, email) = (r"Sam O'Brien \ ops!", "ops!dev@example.com");
        let folder = home.path().to_str().unwrap();
        std::fs::write(&path, identity_script(name, email, folder)).unwrap();
        let isolated = |command: &mut std::process::Command| {
            command
                .env("HOME", home.path())
                .env("XDG_CONFIG_HOME", home.path())
                .env("GIT_CONFIG_GLOBAL", &config)
                .env("GIT_CONFIG_NOSYSTEM", "1");
        };
        let mut script = std::process::Command::new("/bin/sh");
        script.arg(&path);
        isolated(&mut script);
        let status = script.status().unwrap();
        assert!(status.success());
        assert!(!path.exists());
        let read = |key: &str| {
            let mut git = std::process::Command::new("git");
            git.args(["config", "--global", key]);
            isolated(&mut git);
            let output = git.output().unwrap();
            String::from_utf8(output.stdout).unwrap()
        };
        assert_eq!(read("user.name"), format!("{name}\n"));
        assert_eq!(read("user.email"), format!("{email}\n"));
    }

    #[test]
    fn the_identity_shell_has_an_id_the_rust_service_takes() {
        let id = identity_shell_id();
        assert_eq!(id.len(), 12);
        assert!(
            id.bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        );
        assert_ne!(id, identity_shell_id());
    }

    #[test]
    fn a_served_profile_writes_only_its_own_git_settings() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("profile o'k");
        std::fs::create_dir(&folder).unwrap();
        let own = home.path().join("computer.gitconfig");
        let profile = folder.join("gitconfig");
        // None, this computer's own file set by its shell, the same reached
        // through the profile's folder, then the profile's own.
        let through = folder.join("../computer.gitconfig");
        for config in [None, Some(&own), Some(&through), Some(&profile)] {
            let path = home.path().join("identity");
            let script = identity_script("Sam", "sam@example.com", folder.to_str().unwrap());
            std::fs::write(&path, script).unwrap();
            let mut command = std::process::Command::new("/bin/sh");
            command
                .arg(&path)
                .env("HOME", home.path())
                .env("XDG_CONFIG_HOME", home.path())
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env_remove("GIT_CONFIG_GLOBAL");
            if let Some(config) = config {
                command.env("GIT_CONFIG_GLOBAL", config);
            }
            assert!(command.status().unwrap().success());
            assert!(!path.exists());
        }
        assert!(!home.path().join(".gitconfig").exists());
        assert!(!own.exists());
        let written = std::fs::read_to_string(&profile).unwrap();
        assert!(written.contains("sam@example.com"));
    }
}
