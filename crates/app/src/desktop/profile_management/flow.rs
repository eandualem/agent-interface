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
        pro, window_controls,
    },
    profiles::{
        Client,
        controller::{self, Controller, Phase},
        journal, lifecycle,
        selection::{Selected, Selection},
    },
};
use agent_interface_roster::profiles::{
    Accounts, Connection, Profile,
    operations::{Prepared, Receipt, Status, check_local_path_length},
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

mod pro_gate;

/// A window under this height leaves New profile's content area under 460.
const SHORT_WINDOW: f32 = 540.0;

/// The name a first profile starts with; the person can change it.
pub(in crate::desktop) const FIRST_NAME: &str = "Personal";

pub(in crate::desktop) enum Event {
    /// The new profile is ready: bind the workspace to it.
    Bind(Box<Selected>),
    /// The guide is up: open its pane in that workspace.
    Open(Open),
    /// No guide for now: leave the workspace on the New pane page.
    Skip,
    /// First run's setup is stalled: open a terminal instead.
    Terminal,
    /// Cancelled, or finished; whatever was made stays.
    Close,
    /// First run's setup made or kept this profile, to bind with the Git
    /// name and email typed for it.
    Adopted(String, Option<(String, String)>),
    /// The profile carried on with is gone: nothing carries on with it.
    Gone(String),
}

#[derive(PartialEq, Eq)]
enum Screen {
    Name,
    /// The same profile through lookup and connection, even between retries.
    Opening(String),
    Guide,
}

/// Why making or opening the profile stopped, and how to go on from there.
enum Stalled {
    /// The create request's outcome is not known: check that same request.
    Unconfirmed(String),
    /// Made, but not reached yet: connect to it again.
    NotStarted,
    /// Nothing usable was made: a new request is safe.
    Failed,
    /// Agent Interface Core refused it for want of Pro: sign up, then try again.
    NeedsPro,
    /// A profile made before couldn't be read: read it again.
    Lookup(String),
    /// The saved create request can't be read: it can only be forgotten.
    Unreadable(String),
}

struct Made {
    library: PathBuf,
    profile: Profile,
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
    /// The workspace it was opened from, where it shows until its profile has
    /// one.
    pub home: Option<String>,
    /// The workspace made for its profile, or the one that had it already,
    /// where it shows from then on.
    pub own: Option<String>,
    /// Its profile was there before: only the guide is shown, and leaving it
    /// changes nothing in the workspace.
    pub existing: bool,
    name: Entity<NameField>,
    /// The folder the profile's work lives in on this computer, which every
    /// profile after the first needs; empty to send none.
    root: Entity<NameField>,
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
    /// Whether the window shows it now, as whoever draws it says: New profile
    /// stays behind while another workspace is open.
    pub(in crate::desktop) shown: std::rc::Rc<std::cell::Cell<bool>>,
    /// This is the person's first profile, made as the app is set up.
    first: bool,
    /// Shared with the guide, which renders after the first-run screen.
    stops: Option<ui::Stops>,
    /// First run's setup, which makes or keeps the first profile.
    first_run_setup: Option<FirstRunSetup>,
    /// The profile first run's setup named, while it is waited for.
    adopted: Option<String>,
    /// What the profile's agents commit as, fixed when Continue was pressed.
    chosen: Option<Identity>,
    /// Last on-screen card bounds for the transition into the first pane.
    pub(in crate::desktop) card: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<gpui::Pixels>>>>,
    /// The screen last drawn, and when it arrived, for its fade.
    arrived: Option<(&'static str, std::time::Instant)>,
    /// Another profile is part of Pro: the profile held while signing in.
    pro: pro_gate::Gate,
    /// The catalog read as the flow opened has a profile, so this one is
    /// another and may wait for Pro. Unread or unreadable, it doesn't:
    /// Agent Interface Core's refusal still holds it.
    has_profiles: bool,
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
        Self::build(client, directory, workspace, home, None, window, cx)
    }

    #[cfg(test)]
    fn for_test(
        client: Client,
        directory: Option<PathBuf>,
        workspace: String,
        home: Option<String>,
        computer: (String, String),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            client,
            directory,
            workspace,
            home,
            Some(computer),
            window,
            cx,
        )
    }

    fn build(
        client: Client,
        directory: Option<PathBuf>,
        workspace: String,
        home: Option<String>,
        computer: Option<(String, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| NameField::bare("", window, cx));
        let git_name = cx.new(|cx| NameField::bare("", window, cx));
        let git_email = cx.new(|cx| NameField::bare("", window, cx));
        let root = cx.new(|cx| NameField::bare("", window, cx));
        let fields = [&name, &git_name, &git_email, &root]
            .into_iter()
            .map(|field| cx.observe(field, |_, _, cx| cx.notify()))
            .collect();
        if computer.is_none() {
            let work = cx
                .background_executor()
                .spawn(async { computer_identity() });
            cx.spawn(async move |this, cx| {
                let computer = work.await;
                let _ = this.update(cx, |flow, cx| flow.found_identity(computer, cx));
            })
            .detach();
        }
        // Read once the flow is set up, which first run does after this:
        // only a Free person's flow past first run waits for Pro on it.
        cx.spawn(async move |this, cx| {
            let Ok(Some(listing)) = this.update(cx, |flow, cx| {
                let pro = pro::read(cx).is_some_and(pro::Session::is_pro);
                (!flow.first && !pro).then(|| flow.client.clone())
            }) else {
                return;
            };
            let some = cx
                .background_executor()
                .spawn(async move { listing.list(&|| true).is_ok_and(|items| !items.is_empty()) })
                .await;
            if some {
                let _ = this.update(cx, |flow, cx| {
                    flow.has_profiles = true;
                    cx.notify();
                });
            }
        })
        .detach();
        window.focus(&name.read(cx).focus.clone(), cx);
        let pro = pro_gate::Gate::new(window, cx);
        let flow = Self {
            client,
            directory,
            workspace,
            home,
            own: None,
            existing: false,
            name,
            root,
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
            shown: std::rc::Rc::new(std::cell::Cell::new(true)),
            first: false,
            stops: None,
            first_run_setup: None,
            adopted: None,
            chosen: None,
            card: Default::default(),
            arrived: None,
            pro,
            has_profiles: false,
        };
        if let Some(computer) = computer {
            cx.spawn(async move |this, cx| {
                let _ = this.update(cx, |flow, cx| flow.found_identity(computer, cx));
            })
            .detach();
        }
        flow
    }

    /// Make this the person's first profile: it says so, suggests a name
    /// ready to type over, and has nothing to go back to.
    /// First run: `setup` sets this computer up with the profile named, or
    /// keeps the one it has, rather than the service making another.
    pub fn for_first_run(
        &mut self,
        setup: Option<FirstRunSetup>,
        stops: ui::Stops,
        cx: &mut Context<Self>,
    ) {
        self.first = true;
        self.stops = Some(stops);
        self.first_run_setup = setup;
        for field in self.name_fields() {
            field.update(cx, |field, _| {
                field.focus = field.focus.clone().tab_stop(true);
            });
        }
        self.name.update(cx, |field, cx| {
            field.set_value(FIRST_NAME, cx);
            field.select_all(cx);
        });
    }

    /// Show only the guide, for `profile`, which was there before and is
    /// connected to.
    pub fn guide_for(
        &mut self,
        profile: Profile,
        connection: Connection,
        library: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.existing = true;
        self.library = Some(library);
        self.profile = Some(profile);
        self.connection = Some(connection);
        self.screen = Screen::Guide;
        self.guide(cx);
    }

    /// Carry on with the first profile made before, once it is read. Only a
    /// list without it says it is gone; a failed read keeps it to read again.
    fn resume_saved(&mut self, id: String, cx: &mut Context<Self>) {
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
                    Err(error) => {
                        flow.stalled = Some(Stalled::Lookup(id));
                        flow.error = Some(if flow.opening_profile() {
                            crate::desktop::profile_picker::message(&error)
                        } else {
                            "The profile made before couldn't be read. Check again.".into()
                        });
                    }
                }
                flow.busy = false;
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// A profile found on this computer or saved by an earlier first run.
    /// Keep any Git choice saved with it through lookup and connection.
    pub fn open_existing(
        &mut self,
        id: String,
        typed: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        self.screen = Screen::Opening(id.clone());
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
        self.resume_saved(id, cx);
    }

    pub fn opening_profile(&self) -> bool {
        matches!(self.screen, Screen::Opening(_))
    }

    pub fn uses_stops(&self) -> bool {
        // The stage asks before the guide makes its form on arrival.
        self.screen == Screen::Name
            || self.opening_profile()
            || self.pending_guide.is_some()
            || self.setup.is_some()
            || self.guide_form().is_some()
    }

    fn guide_form(&self) -> Option<&Entity<choices::Form>> {
        if self.screen != Screen::Guide || self.setup.is_some() {
            return None;
        }
        Some(&self.form.as_ref()?.0)
    }

    /// The name card or the guide, including a sign-in in place of its choices.
    pub fn card_focus(&self, cx: &gpui::App) -> Option<FocusHandle> {
        if self.screen == Screen::Name {
            return Some(self.focus.clone());
        }
        if let Some((setup, _)) = &self.setup {
            return Some(setup.read(cx).focus.clone());
        }
        Some(self.guide_form()?.read(cx).guide_focus(cx))
    }

    /// Escape and the sign-in arrows also work after Tab has left the
    /// guide for Interface size.
    pub fn guide_key(
        &self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut gpui::App,
    ) -> bool {
        if let Some((setup, _)) = &self.setup {
            if key.key != "escape" {
                return false;
            }
            setup.update(cx, |pane, cx| pane.back(cx));
            return true;
        }
        let Some(sign_in) = self
            .guide_form()
            .and_then(|form| form.read(cx).sign_in())
            .cloned()
        else {
            return false;
        };
        sign_in.update(cx, |first, cx| first.screen_key(key, window, cx))
    }

    /// Let the field take composing keys and repeated newlines before
    /// first run handles Tab and drops held keys.
    pub fn writing(&self, event: &gpui::KeyDownEvent, window: &Window, cx: &gpui::App) -> bool {
        if self.screen == Screen::Name {
            return self.composing_name(cx);
        }
        self.guide_form()
            .is_some_and(|form| form.read(cx).writing(event, window, cx))
    }

    fn name_fields(&self) -> [&Entity<NameField>; 3] {
        [&self.name, &self.git.name, &self.git.email]
    }

    fn composing_name(&self, cx: &gpui::App) -> bool {
        self.name_fields()
            .iter()
            .any(|field| field.read(cx).composing())
    }

    /// Try the same profile again, even if it was read but didn't connect.
    pub fn retry_open(&mut self, cx: &mut Context<Self>) {
        if !self.busy
            && let Screen::Opening(id) = &self.screen
        {
            self.stalled = None;
            self.profile = None;
            self.resume_saved(id.clone(), cx);
        }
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
        // The values typed for a profile carried on with stay in the fields.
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

    /// What takes the keys on the current screen: its field, or the screen
    /// itself where it shows none.
    pub fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        if let Some((setup, _)) = &self.setup {
            return setup.read(cx).focus.clone();
        }
        if let Some((form, _)) = &self.form {
            return form.read(cx).focus_handle(cx);
        }
        match self.pro_shown(cx) {
            None if self.screen == Screen::Name => self.name.read(cx).focus.clone(),
            Some(pro_gate::Shown::Pasting { .. }) => self.code_focus(cx),
            _ => self.focus.clone(),
        }
    }

    /// Whether the keys are on the current screen, in any of its fields.
    pub fn has_keys(&self, window: &Window, cx: &gpui::App) -> bool {
        match (&self.setup, &self.form) {
            (Some((setup, _)), _) => setup.read(cx).focus.contains_focused(window, cx),
            (None, Some((form, _))) => form.read(cx).has_keys(window, cx),
            (None, None) => self.focus.contains_focused(window, cx),
        }
    }

    pub fn profile_id(&self) -> Option<&str> {
        if let Screen::Opening(id) = &self.screen {
            return Some(id);
        }
        self.profile
            .as_ref()
            .map(|profile| profile.item().profile_id.as_str())
    }

    /// Its profile once connected to, which is when that gets its workspace.
    /// It is made before that, and connecting to it can fail.
    pub fn connected_profile(&self) -> Option<&str> {
        self.connection.as_ref().and_then(|_| self.profile_id())
    }

    /// Whether it shows where it was opened from: until its profile, once
    /// connected to, has a workspace of its own.
    pub fn at_home(&self) -> bool {
        self.connected_profile().is_none() || self.own.is_none()
    }

    /// Whether it shows in `space`: at home, or else in its profile's own
    /// workspace, for as long as that is on this profile.
    pub fn shows_in(&self, space: &agent_interface_model::Workspace) -> bool {
        if self.at_home() {
            return self.home.as_ref() == Some(&space.id);
        }
        space.profile_id.as_deref() == self.connected_profile()
            && self.own.as_ref() == Some(&space.id)
    }

    /// `workspace` is about to be saved with `profile`, beside those in
    /// `layout`. It is this profile's own unless that is there already: a
    /// later one changes nothing, and one whose save came to nothing is
    /// replaced by the next.
    pub fn workspace_proposed(
        &mut self,
        profile: &str,
        workspace: &str,
        layout: &agent_interface_model::Layout,
    ) {
        let there = |own: &String| layout.workspaces.iter().any(|space| space.id == *own);
        if self.connected_profile() == Some(profile) && !self.own.as_ref().is_some_and(there) {
            self.own = Some(workspace.to_owned());
        }
    }

    /// The save of `workspace` was discarded, which leaves `layout`: one that
    /// isn't there now never will be.
    pub fn workspace_discarded(&mut self, workspace: &str, layout: &agent_interface_model::Layout) {
        let there = layout.workspaces.iter().any(|space| space.id == workspace);
        if self.own.as_deref() == Some(workspace) && !there {
            self.own = None;
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.let_go(cx);
        self.ticket.cancel();
        self.selection.cancel();
        cx.emit(Event::Close);
    }

    /// Continue from the name: create the profile, then connect.
    fn create(&mut self, cx: &mut Context<Self>) {
        // Pro came on meanwhile: Continue asks again.
        if !self.busy && matches!(self.stalled, Some(Stalled::NeedsPro)) && !self.needs_pro(cx) {
            self.stalled = None;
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
        // Without Pro, the name is held while the person signs in.
        if self.needs_pro(cx) {
            if !self.opening(cx) {
                self.claim(cx);
            }
            return;
        }
        // First run sets the computer up with the profile named, and goes on
        // with the profile setup made or kept.
        if self.first_run_setup.is_some()
            && self.profile.is_none()
            && matches!(self.stalled, None | Some(Stalled::Failed))
        {
            let chosen = self.identity(cx);
            if self.directory.is_none()
                && let Identity::Typed(name, email) = &chosen
                && !crate::desktop::settings::setup_identity_fits(name, email)
            {
                self.error = Some("That Git name or email is too long to save.".into());
                cx.notify();
                return;
            }
            self.chosen = Some(chosen);
            return self.set_up_first(display, cx);
        }
        let resume = self.stalled.take();
        let request = uuid::Uuid::now_v7().simple().to_string();
        let prepared = match &resume {
            Some(Stalled::Unconfirmed(_) | Stalled::NotStarted | Stalled::Lookup(_)) => None,
            _ => {
                let named = if self.identity(cx) == Identity::Computer {
                    Prepared::create_copying_git_identity(&request, &display)
                } else {
                    Prepared::create(&request, &display)
                };
                let Ok(named) = named else {
                    self.error = Some("Give the profile a name.".into());
                    cx.notify();
                    return;
                };
                // The first profile needs no root; a later one sends what
                // was typed, and Core says when it needs one or another.
                let root = self.root.read(cx).value().trim().to_owned();
                if self.first || root.is_empty() {
                    Some(named)
                } else if let Ok(rooted) = named.with_root(&root) {
                    Some(rooted)
                } else {
                    self.error = Some(match check_local_path_length(&root) {
                        Err(limit) => crate::desktop::profile_join::path_too_long_note(limit),
                        Ok(()) => "That folder can\u{2019}t be a workspace root.".into(),
                    });
                    cx.notify();
                    return;
                }
            }
        };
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
                        flow.library = Some(made.library);
                        flow.profile = Some(made.profile);
                        flow.settled(true, cx);
                        flow.connect(cx);
                    }
                    Err((stalled, profile, message)) => {
                        flow.busy = false;
                        if let Some(profile) = profile {
                            flow.profile = Some(*profile);
                        }
                        // Needing Pro is said by the step's note, not as an error.
                        let needs_pro = matches!(stalled, Stalled::NeedsPro);
                        flow.stalled = Some(stalled);
                        flow.error = (!needs_pro).then(|| message.into());
                        flow.settled(false, cx);
                        if needs_pro {
                            flow.refused_for_pro(cx);
                        }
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
                    Ok(()) => flow.stalled = None,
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
        if self.first {
            // Stay on Name or Opening, with its keys, through the workspace save.
            self.busy = true;
        } else {
            self.workspace_ready(cx);
        }
        cx.notify();
    }

    pub fn waiting_for_workspace(&self) -> bool {
        self.first && self.connection.is_some() && self.screen != Screen::Guide
    }

    pub fn workspace_ready(&mut self, cx: &mut Context<Self>) {
        self.busy = false;
        self.screen = Screen::Guide;
        self.guide(cx);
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

    /// Make the guide's choices. Its name takes the keys as the screen
    /// arrives, if the screen before had them.
    fn show_guide(
        &mut self,
        library: PathBuf,
        profile: Profile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let client = self.client.clone();
        let (first, connection) = (self.first, self.connection.clone());
        let shown = self.shown.clone();
        let skip = "Skip for now";
        let form = cx.new(|cx| {
            let mut form = choices::Form::new(client, library, profile, skip, window, cx);
            form.as_guide(first, connection, window, cx);
            if let Some(stops) = &self.stops {
                form.use_stops(stops.clone(), cx);
            }
            form.shown = shown;
            form
        });
        let events = cx.subscribe_in(&form, window, |flow, form, event, window, cx| {
            if !flow.form.as_ref().is_some_and(|(active, _)| active == form) {
                return;
            }
            match event {
                choices::Event::Back => {
                    cx.emit(Event::Skip);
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
        if let Some(stops) = &self.stops {
            stops.focus_moved(window, cx);
            setup.update(cx, |pane, _| {
                pane.stops = Some((stops.clone(), Default::default()))
            });
        }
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
                    if let Some(stops) = &flow.stops {
                        stops.focus_moved(window, cx);
                    }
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
        if let Some(mut parts) = self.pro_parts(window, cx) {
            // Most of these have no field: the screen takes the keys, so the
            // window's shortcuts go on working.
            let body = div().w_full().track_focus(&self.focus).child(parts.body);
            parts.body = body.into_any_element();
            return parts;
        }
        match self.screen {
            Screen::Opening(_) => self.opening_parts(cx),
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
                title: "Start your orchestrator".into(),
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

    fn opening_parts(&self, cx: &mut Context<Self>) -> Parts {
        let (key, title, line, body) = if let Some(reason) = &self.error {
            let again = ui::setup_button("profile-again", "Try again", true, false)
                .debug_selector(|| "profile-again".into())
                .on_click(cx.listener(|flow, _, _, cx| flow.retry_open(cx)));
            (
                "profile-failed",
                "Your profile can\u{2019}t be opened yet",
                reason.clone(),
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(again)
                    .child(
                        div()
                            .pt(px(tokens().space.s6))
                            .flex()
                            .justify_center()
                            .child(ui::copy_reason(
                                "profile-reason-copy",
                                "Copy the reason",
                                reason.clone(),
                            )),
                    )
                    .into_any_element(),
            )
        } else {
            let spinner = div()
                .w_full()
                .flex()
                .justify_center()
                .child(ui::sending_spinner("profile-opening"));
            (
                "profile-opening",
                "Opening your profile…",
                "".into(),
                spinner.into_any_element(),
            )
        };
        let body = ui::setup_card(body)
            .track_focus(&self.focus)
            .child(ui::setup_actions().child(self.exit(cx)));
        Parts {
            key,
            title: title.into(),
            line,
            body: body.into_any_element(),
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
        // Without Pro: the note, the one button that starts Pro, and what
        // is kept.
        let gated = !self.busy && self.needs_pro(cx);
        let opening = gated && self.opening(cx);
        let note = gated.then(|| self.pro_note(cx));
        let keep = gated.then_some(pro::copy::KEEP);
        // Not twice: after Pro ended the button itself can say "Sign in".
        let sign_in = !self.first && gated && !opening && self.pro_label(cx) != "Sign in";
        let label = match (&self.busy, &self.stalled) {
            _ if opening => "Opening browser\u{2026}".to_owned(),
            _ if gated => self.pro_label(cx).to_owned(),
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
            (false, Some(Stalled::NeedsPro) | None) => "Continue".to_owned(),
        };
        fn frame(focus: &FocusHandle, window: &Window) -> gpui::Div {
            ui::stop_field(ui::setup_field(focus.is_focused(window)), focus)
        }
        let name_field = frame(&self.name.read(cx).focus, window)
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
                                .text_color(c.muted)
                                .child("Profile name, such as Client work"),
                        )
                    }),
            );
        // What its agents commit as: this computer's own, which can change.
        let locked = self.locked();
        let sent = self.sent();
        if locked && self.root.read(cx).focus.is_focused(window) {
            window.focus(&self.focus, cx);
        }
        // Hidden fields can't keep focus: the screen takes it instead.
        if sent.is_some()
            && [&self.git.name, &self.git.email]
                .iter()
                .any(|field| field.read(cx).focus.is_focused(window))
        {
            window.focus(&self.focus, cx);
        }
        // As high from the start as it is once that is read, with an action in it or
        // not, so nothing under it moves as it comes.
        let git_line = || {
            ui::text(
                div()
                    .pt(px(t.space.s12))
                    .h(px(t.space.s12 + t.size.revision_step))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(t.space.s8))
                    .text_color(c.muted),
                &t.text.meta,
            )
        };
        let git = if self.git.open && sent.is_none() {
            let field = |entity: &Entity<NameField>, hint: &'static str| {
                let empty = entity.read(cx).value().is_empty();
                frame(&entity.read(cx).focus, window).child(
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
                                    .text_color(c.muted)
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
                .when(self.first || empty, |el| {
                    let hint = if self.first {
                        "Only missing Git settings will be added to this computer."
                    } else {
                        "Leave these empty to set them later, inside the profile."
                    };
                    el.child(div().pt(px(t.space.s6)).child(meta(hint.into(), c.muted)))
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
            git_line()
                .child("Git name and email, optional")
                .when(!locked, |el| {
                    el.child(
                        ui::text_action("git-add", "Add")
                            .debug_selector(|| "git-add".into())
                            .on_click(cx.listener(|flow, _, window, cx| {
                                flow.git.open = true;
                                window.focus(&flow.git.name.read(cx).focus.clone(), cx);
                                if let Some(stops) = &flow.stops {
                                    stops.focus_moved(window, cx);
                                }
                                cx.notify();
                            })),
                    )
                })
                .into_any_element()
        } else if let Some((name, email)) = sent.as_ref().or(self.git.computer.as_ref()) {
            git_line()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s4))
                        .whitespace_nowrap()
                        .debug_selector(|| "git-commits-as".into())
                        .child(div().flex_shrink_0().child("Git commits as"))
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_color(c.text)
                                .child(name.clone()),
                        )
                        .when(!email.is_empty(), |el| {
                            el.child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(email.clone()),
                            )
                        }),
                )
                // The first profile shares this computer's existing Git identity.
                .when(!locked && !self.first, |el| {
                    el.child(
                        ui::text_action("git-change", "Change")
                            .debug_selector(|| "git-change".into())
                            .on_click(cx.listener(|flow, _, window, cx| {
                                flow.git.open = true;
                                window.focus(&flow.git.name.read(cx).focus.clone(), cx);
                                cx.notify();
                            })),
                    )
                })
                .into_any_element()
        } else {
            git_line().into_any_element()
        };
        let body = div()
            .id("profile-name")
            .w_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .child(meta("Profile name".into(), c.muted).pb(px(t.space.s6)))
            .child(name_field)
            .child(git)
            // Every profile after a computer's first keeps its work in a
            // folder of its own.
            .when(!self.first && !locked, |el| {
                let empty = self.root.read(cx).value().is_empty();
                el.child(
                    div()
                        .pt(px(t.space.s16))
                        .pb(px(t.space.s6))
                        .child(meta("Workspace root".into(), c.muted)),
                )
                .child(
                    ui::setup_field(self.root.read(cx).focus.is_focused(window))
                        .debug_selector(|| "profile-root".into())
                        .child(
                            div()
                                .relative()
                                .flex_1()
                                .min_w_0()
                                .child(self.root.clone())
                                .when(empty, |el| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .left_0()
                                            .h_full()
                                            .flex()
                                            .items_center()
                                            .text_color(c.muted)
                                            .child("Folder for its work, as a full path"),
                                    )
                                }),
                        ),
                )
            })
            .children(note.map(|note| {
                div()
                    .pt(px(t.space.s12))
                    .child(note.debug_selector(|| "profile-pro-note".into()))
            }))
            .child(
                div()
                    .pt(px(if gated { t.space.s12 } else { t.space.s16 }))
                    .child(
                        ui::setup_button(
                            "profile-flow-continue",
                            label,
                            // Forgetting a request that can't be read needs no name.
                            matches!(self.stalled, Some(Stalled::Unreadable(_)))
                                || (!typed.is_empty() && self.git.computer.is_some()),
                            self.busy || opening,
                        )
                        .debug_selector(|| "profile-flow-continue".into())
                        .on_click(cx.listener(|flow, _, _, cx| flow.create(cx))),
                    ),
            )
            .children(keep.map(|keep| {
                div().pt(px(t.space.s6)).child(
                    meta(keep.into(), c.muted)
                        .debug_selector(|| "profile-pro-keep".into())
                        .w_full()
                        .text_center(),
                )
            }))
            .children(self.error.clone().map(|error| {
                // What the app asks of a field stops nothing that was begun.
                let copy = self.stalled.is_some().then(|| {
                    let copy = ui::copy_reason("profile-reason-copy", "Copy", error.clone());
                    div().flex().justify_center().child(copy)
                });
                div()
                    .pt(px(t.space.s10))
                    .child(meta(error, c.attention_text).w_full().text_center())
                    .children(copy)
            }))
            .when(sign_in, |el| {
                el.child(
                    div().flex().justify_center().pt(px(t.space.s6)).child(
                        ui::text_action("profile-flow-sign-in", "Sign in")
                            .debug_selector(|| "profile-flow-sign-in".into())
                            .on_click(cx.listener(|flow, _, _, cx| flow.create(cx))),
                    ),
                )
            });
        ui::setup_card(body)
            .id("profile-card")
            .child(ui::setup_footer(
                self.first,
                ui::SetupStep::Profile,
                self.exit(cx),
            ))
    }

    fn exit(&self, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        if self.first {
            let stalled = offers_terminals(self.first, self.busy, self.stalled.as_ref());
            ui::text_action(
                "terminals-only",
                if stalled {
                    "Continue with terminals"
                } else {
                    "Skip for now"
                },
            )
            .debug_selector(|| "terminals-only".into())
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(if stalled {
                    Event::Terminal
                } else {
                    Event::Skip
                })
            }))
        } else {
            ui::text_action("profile-flow-cancel", "Cancel")
                .debug_selector(|| "profile-flow-cancel".into())
                .on_click(cx.listener(|flow, _, _, cx| flow.close(cx)))
        }
    }

    /// Return and esc on the name screen: continue, and for New profile, cancel.
    /// While its profile waits for Pro, esc does what Cancel there does, and
    /// Return is the code field's.
    fn key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.opening_profile()
            && self.focus.is_focused(window)
            && event.keystroke.key == "enter"
            && !event.keystroke.modifiers.modified()
        {
            self.retry_open(cx);
            return true;
        }
        if let Some(shown) = self.pro_shown(cx) {
            let cancels = event.keystroke.key == "escape"
                && !matches!(shown, pro_gate::Shown::Creating)
                && !self.pro.composing(cx);
            if cancels {
                self.back_to_name(window, cx);
            }
            return cancels;
        }
        if self.screen != Screen::Name || self.composing_name(cx) {
            return false;
        }
        match event.keystroke.key.as_str() {
            // The press that led here may still be held: only a new one is
            // Cancel or Continue.
            "enter" | "escape" if crate::desktop::held::is_held(event) => {}
            "escape" if !self.first => self.close(cx),
            "enter" => {
                // First run's buttons take Enter themselves, including Add and Skip.
                let in_field = self
                    .name_fields()
                    .iter()
                    .any(|field| field.read(cx).focus.is_focused(window));
                if self.first && !in_field && !self.focus.is_focused(window) {
                    return false;
                }
                self.create(cx);
            }
            _ => return false,
        }
        true
    }

    /// Whether the name screen shows and nothing was asked of Core for it, so
    /// first run can still go back.
    pub fn unsent(&self, cx: &gpui::App) -> bool {
        self.screen == Screen::Name
            && !self.locked()
            && self.stalled.is_none()
            && !self.composing_name(cx)
    }

    /// Whether a create is under way or its outcome is pending, so nothing
    /// typed for it can change.
    fn locked(&self) -> bool {
        self.busy
            || self.adopted.is_some()
            || matches!(
                self.stalled,
                Some(Stalled::Unconfirmed(_) | Stalled::NotStarted | Stalled::Lookup(_))
            )
    }

    /// The Git name and email typed for a request already sent, while it
    /// is pending: shown as they are, not as fields.
    fn sent(&self) -> Option<(String, String)> {
        let pending = self.locked();
        match &self.chosen {
            Some(Identity::Typed(name, email)) if pending => Some((name.clone(), email.clone())),
            _ => None,
        }
    }

    /// New profile cycles through fields. First run handles Tab across its whole screen.
    fn tab(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.first || self.screen != Screen::Name || self.pro_shown(cx).is_some() {
            return false;
        }
        let mut fields = vec![self.name.read(cx).focus.clone()];
        if self.git.open && self.sent().is_none() {
            fields.push(self.git.name.read(cx).focus.clone());
            fields.push(self.git.email.read(cx).focus.clone());
        }
        // Drawn after Git, and only where a root is asked for.
        if !self.locked() {
            fields.push(self.root.read(cx).focus.clone());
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

    /// A screen's words and body, cross-faded in as the screen arrives, with
    /// `foot` under them.
    pub fn stage(
        &mut self,
        id: &'static str,
        top: f32,
        mark: impl IntoElement,
        foot: Option<gpui::Div>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> crate::desktop::components::Scrolls {
        let keyed = self.focus.contains_focused(window, cx);
        let Parts {
            key,
            title,
            line,
            body,
        } = self.parts(window, cx);
        // A field that went with the screen before can't keep the keys.
        if keyed && self.arrived.is_none_or(|(shown, _)| shown != key) {
            window.focus(&self.focus_handle(cx), cx);
        }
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
        let form = self.form.as_ref();
        let scroll = form.map(|(form, _)| form.read(cx).scroll.clone());
        ui::setup_stage(
            id,
            top,
            mark,
            fade(ui::setup_title(title).into_any_element()),
            fade(ui::setup_line(line).into_any_element()),
            div()
                .w_full()
                .child(fade(body).relative().when(self.first, |el| {
                    let card = self.card.clone();
                    el.child(
                        gpui::canvas(move |bounds, _, _| card.set(Some(bounds)), |_, (), _, _| {})
                            .absolute()
                            .inset_0()
                            .size_full(),
                    )
                }))
                .children(foot),
        )
        .when_some(scroll, |stage, scroll| stage.track_scroll(&scroll))
        .capture_key_down(cx.listener(|flow, event: &gpui::KeyDownEvent, window, cx| {
            let tab = event.keystroke.key == "tab"
                && flow.tab(event.keystroke.modifiers.shift, window, cx);
            if tab || flow.key(event, window, cx) {
                cx.stop_propagation();
            }
        }))
    }
}

/// This computer's own Git name and email, either empty when unset or not
/// read.
fn computer_identity() -> (String, String) {
    let path = onboarding::probe::login_path();
    // Apple's /usr/bin/git without the developer tools would open their
    // installer here; first run offers it instead.
    if !agent_interface_code::git::runs_on(path.as_ref()) {
        return Default::default();
    }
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
/// Agent Interface Core copies none into a profile, so this is how one is set,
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
    // Apple's /usr/bin/git without the developer tools would open their
    // installer instead.
    if !agent_interface_code::git::runs_on(path.as_ref()) {
        tracing::warn!(
            event = "computer_git_identity_failed",
            "Git identity not set: Git is not installed"
        );
        return;
    }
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
    let tmux = agent_interface_tmux::server::tmux_for(connection.tmux_socket())
        .map_err(|error| error.to_string())?;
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
    let profile = match (made, resume) {
        // Read it again: an earlier attempt may have changed it.
        (Some(profile), Some(Stalled::NotStarted)) => client
            .show(&profile.item().profile_id, &alive)
            .unwrap_or(profile),
        (_, resume) => {
            let receipt = match (prepared, resume) {
                (Some(prepared), _) => {
                    let key = Controller::key(prepared.request_id());
                    controller.enqueue(prepared).map_err(|error| match error {
                        controller::Error::Client(crate::profiles::Error::Unavailable) => (
                            Stalled::Failed,
                            None,
                            "Agent Interface Core's service could not be reached. Start it, then try again.",
                        ),
                        _ => unconfirmed(key.clone()),
                    })?;
                    controller
                        .submit(&key, &alive)
                        .map_err(|_| unconfirmed(key))?
                }
                (None, Some(Stalled::Unconfirmed(key))) => recover(&controller, &key, &alive)?,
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
                        agent_interface_roster::pro::Feature::SecondProfile.needs_pro(),
                    ));
                }
                (Status::Failed, _) => {
                    return Err((
                        Stalled::Failed,
                        None,
                        match receipt.error_code.as_deref() {
                            Some(lifecycle::ROOT_REQUIRED) => {
                                "This profile needs a workspace root: type a full folder path for its work, then try again."
                            }
                            Some(lifecycle::OTHER_ROOT_REQUIRED) => {
                                "Another profile on this computer has no folder of its own yet, which each needs before the computer takes another. Open it in Settings \u{203a} Profiles and set one under Folder for this profile\u{2019}s work, then try again."
                            }
                            Some(lifecycle::ROOT_INVALID) => {
                                "That folder can\u{2019}t be the workspace root: it may overlap another profile\u{2019}s folder. Type another, then try again."
                            }
                            Some(lifecycle::ROOT_INTERNAL) => {
                                "That folder is inside Agent Interface Core\u{2019}s own storage. Type another, then try again."
                            }
                            _ => "The profile could not be made. Try again.",
                        },
                    ));
                }
            }
        }
    };
    // The service serves a profile from the moment it makes it.
    Ok(Made { library, profile })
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
        Ok(snapshot) if snapshot.historical => Err((
            Stalled::Failed,
            None,
            "That saved request came from an earlier installation and cannot be retried here. Try again to make the profile.",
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
        let height = f32::from(window.viewport_size().height);
        // A short window leaves the content area under 460 high: the mark
        // gives way, so the name and its button fit.
        let (top, mark) = if height < SHORT_WINDOW {
            (t.space.s16, div().into_any_element())
        } else {
            (
                ui::setup_top(height, window_controls::caption_height(window, cx)),
                scene::mark(t.size.setup_mark, scene::Face::icon(), 1.0).into_any_element(),
            )
        };
        crate::desktop::design::with_lifted(|| {
            crate::desktop::design::Lifted(
                self.stage("profile-flow", top, mark, None, window, cx)
                    .into_any_element(),
            )
        })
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

/// On first run Cancel and Escape are gone, so every stalled or busy state
/// keeps a way out: a lookup or connect that keeps failing must not trap a
/// new user, as the saved request replays on the next launch.
fn offers_terminals(first: bool, busy: bool, stalled: Option<&Stalled>) -> bool {
    first && (busy || stalled.is_some())
}

#[cfg(test)]
pub(in crate::desktop) mod tests {
    use super::*;

    mod git_line;
    pub(in crate::desktop) mod plans;
    pub(in crate::desktop) mod title_bar;
    mod workspaces;

    impl Flow {
        pub(in crate::desktop) fn without_git_identity(&mut self, cx: &mut Context<Self>) {
            self.found_identity(Default::default(), cx);
        }

        pub(in crate::desktop) fn name_message(&self) -> Option<&str> {
            self.error.as_deref()
        }

        /// Keep the stub running across frames until the test releases it.
        pub(in crate::desktop) fn hold_tool_installs(
            &self,
            cx: &mut gpui::App,
        ) -> std::sync::mpsc::Receiver<choices::HeldInstall> {
            let (requests, installs) = std::sync::mpsc::channel();
            let (form, _) = self.form.as_ref().expect("the guide is open");
            form.update(cx, |form, _| {
                form.stub_installer();
                form.hold_installs = Some(requests);
            });
            installs
        }

        pub(in crate::desktop) fn stub_tool_installer(&self, cx: &mut gpui::App) {
            let (form, _) = self.form.as_ref().expect("the guide is open");
            form.update(cx, |form, _| form.stub_installer());
        }
    }

    #[test]
    fn first_run_offers_terminals_from_every_stalled_state() {
        for (index, stalled) in [
            Stalled::Unconfirmed("request-a".into()),
            Stalled::NotStarted,
            Stalled::Failed,
            Stalled::NeedsPro,
            Stalled::Lookup("0a1b2c3d4e5f".into()),
            Stalled::Unreadable("request-a".into()),
        ]
        .iter()
        .enumerate()
        {
            assert!(
                offers_terminals(true, false, Some(stalled)),
                "state {index}"
            );
            assert!(
                !offers_terminals(false, false, Some(stalled)),
                "state {index}"
            );
        }
        assert!(offers_terminals(true, true, None));
        assert!(!offers_terminals(true, false, None));
    }

    /// A stand-in for the service's `profiles create` in `root`: it counts
    /// each call and prints `reply`, and its outcome is unknown until there is
    /// one.
    fn provider(root: &std::path::Path) -> Client {
        let provider = crate::desktop::tests::write_test_script(
            root,
            "provider",
            "#!/bin/sh\nd=$(dirname \"$0\")\nprintf '%s\\n' \"$2\" >> \"$d/calls\"\nprintf '%s\\n' \"$*\" >> \"$d/arguments\"\n[ -f \"$d/reply\" ] || exit 4\n/bin/cat \"$d/reply\"\n",
        );
        Client::for_test(
            provider,
            root.to_path_buf(),
            vec![
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("HOME".into(), root.as_os_str().to_os_string()),
            ],
        )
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
    fn identity_prefill_and_script_guard_profile_folder_and_quote_git_args() {
        // missing_identity fills only keys that are empty in host Git config;
        // already-set or unreadable keys are left untouched.
        let fills =
            missing_identity(
                ("Ada O'Brien".into(), "ada@example.com".into()),
                |key| match key {
                    "user.name" => Some(String::new()),
                    "user.email" => Some("existing@example.com".into()),
                    _ => None,
                },
            );
        assert_eq!(fills, vec![("user.name", "Ada O'Brien".into())]);

        let unreadable = missing_identity(("Ada".into(), "ada@example.com".into()), |_| None);
        assert!(unreadable.is_empty());

        // Execute the generated identity_script under /bin/sh with a stub `git` to prove
        // GIT_CONFIG_GLOBAL outside the profile folder or with `..` traversal is ignored,
        // while an in-folder config receives exact shell-quoted arguments and self-deletes.
        let root = tempfile::tempdir().unwrap();
        let bin_dir = root.path().join("bin");
        let profile_dir = root.path().join("profile-home");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&profile_dir).unwrap();
        let log = root.path().join("git.log");
        let _git_bin = crate::desktop::tests::write_test_script(
            &bin_dir,
            "git",
            "#!/bin/sh\nprintf '%s|' \"$@\" >> \"$GIT_LOG\"\nprintf '\\n' >> \"$GIT_LOG\"\n",
        );
        let path_env = format!("{}:/usr/bin:/bin", bin_dir.display());
        let folder = profile_dir.to_str().unwrap();

        // Outside folder and traversal paths must exit without calling git.
        for bad_target in [
            root.path().join("other/gitconfig"),
            profile_dir.join("sub/../gitconfig"),
        ] {
            let script_path = root.path().join("run-bad.sh");
            std::fs::write(
                &script_path,
                identity_script("Ada O'Brien", "a$b@example.com", folder),
            )
            .unwrap();
            let status = std::process::Command::new("/bin/sh")
                .arg(&script_path)
                .env("PATH", &path_env)
                .env("GIT_LOG", &log)
                .env("GIT_CONFIG_GLOBAL", &bad_target)
                .status()
                .unwrap();
            assert!(status.success());
            assert!(!script_path.exists(), "script must remove itself");
            assert!(!log.exists(), "git must not run for {bad_target:?}");
        }

        // Valid in-folder GIT_CONFIG_GLOBAL writes each quoted argument as a single token
        // without shell expansion.
        let script_path = root.path().join("run-ok.sh");
        std::fs::write(
            &script_path,
            identity_script("Ada O'Brien", "a$HOME@example.com", folder),
        )
        .unwrap();
        let status = std::process::Command::new("/bin/sh")
            .arg(&script_path)
            .env("PATH", &path_env)
            .env("GIT_LOG", &log)
            .env("GIT_CONFIG_GLOBAL", profile_dir.join("gitconfig"))
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!script_path.exists());
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            "config|--global|user.name|Ada O'Brien|\nconfig|--global|user.email|a$HOME@example.com|\n"
        );
    }

    #[test]
    fn wait_for_first_distinguishes_removed_vs_present_profiles() {
        let list_root = tempfile::tempdir().unwrap();
        let client = provider(list_root.path());
        std::fs::write(
            list_root.path().join("reply"),
            serde_json::json!({
                "profiles": [
                    {
                        "state": "failed",
                        "profile_id": "other-prof",
                        "display_name": "Other"
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();
        let err_ready: Ready = std::sync::Arc::new(|_| Err("timed out".into()));
        assert_eq!(
            wait_for_first(&err_ready, &client, "prof-1"),
            Err(("timed out".into(), true))
        );
        assert_eq!(
            wait_for_first(&err_ready, &client, "other-prof"),
            Err(("timed out".into(), false))
        );
    }

    fn flow_cli(
        root: &std::path::Path,
        show_json: &serde_json::Value,
        create_reply: Option<&serde_json::Value>,
    ) -> Client {
        let show_file = root.join("show.json");
        std::fs::write(&show_file, show_json.to_string()).unwrap();
        let create_file = root.join("create.json");
        if let Some(reply) = create_reply {
            std::fs::write(&create_file, reply.to_string()).unwrap();
        }
        let runtimes_file = root.join("runtimes.json");
        std::fs::write(
            &runtimes_file,
            serde_json::json!({
                "schema_version": 1,
                "items": [{
                    "id": "claude",
                    "display_name": "Claude Code",
                    "available": true,
                    "setup_supported": true,
                    "models": [],
                    "efforts": [],
                    "authentication": "authenticated"
                }]
            })
            .to_string(),
        )
        .unwrap();
        // Pro: Free until the browser sign-in completes on its first poll.
        let free = r#"{"plan":"free","state":"active","limits":{"profiles":1,"machines":1,"connections":false},"signup":"open"}"#;
        let trial = r#"{"plan":"pro_trial","state":"active","days_left":30,"limits":{"profiles":null,"machines":null,"connections":true},"signup":"open","founding_member":true}"#;
        std::fs::write(root.join("pro-free.json"), free).unwrap();
        std::fs::write(
            root.join("pro-done.json"),
            format!(r#"{{"login_id":"l1","state":"completed","status":{trial},"error":null}}"#),
        )
        .unwrap();
        std::fs::write(root.join("pro-trial.json"), trial).unwrap();
        let script = r#"#!/bin/sh
printf '%s\n' "$*" >> "$ARGS_FILE"
case "$1 $2 $3" in
    "pro status --json")
        if [ -f "$ROOT/signed-in" ]; then /bin/cat "$ROOT/pro-trial.json"; else /bin/cat "$ROOT/pro-free.json"; fi
        exit 0 ;;
    "pro login start") printf '{"login_id":"l1","authorize_url":"https://example.com/in"}\n'; exit 0 ;;
    "pro login status") : > "$ROOT/signed-in"; /bin/cat "$ROOT/pro-done.json"; exit 0 ;;
esac
if [ "$1" = "profiles" ] && [ "$2" = "create" ]; then
    [ -f "$CREATE_FILE" ] || exit 4
    /bin/cat "$CREATE_FILE"
    exit 0
fi
if [ "$1" = "profiles" ] && [ "$2" = "show" ]; then
    /bin/cat "$SHOW_FILE"
    exit 0
fi
if [ "$1" = "profiles" ] && [ "$2" = "list" ] && [ -f "$ROOT/list.json" ]; then
    /bin/cat "$ROOT/list.json"
    exit 0
fi
if [ "$1" = "runtimes" ]; then
    /bin/cat "$RUNTIMES_FILE"
    exit 0
fi
exit 2
"#;
        let executable = crate::desktop::tests::write_test_script(root, "agent-interface", script);
        Client::for_test(
            executable,
            root.to_path_buf(),
            vec![
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("HOME".into(), root.as_os_str().to_os_string()),
                ("ARGS_FILE".into(), root.join("args.log").into_os_string()),
                ("CREATE_FILE".into(), create_file.into_os_string()),
                ("SHOW_FILE".into(), show_file.into_os_string()),
                ("RUNTIMES_FILE".into(), runtimes_file.into_os_string()),
                ("ROOT".into(), root.as_os_str().to_owned()),
            ],
        )
    }

    fn noop_cli(root: &std::path::Path) -> Client {
        let executable =
            crate::desktop::tests::write_test_script(root, "core", "#!/bin/sh\nexit 1\n");
        Client::for_test(
            executable,
            root.to_path_buf(),
            vec![("PATH".into(), "/usr/bin:/bin".into())],
        )
    }

    #[gpui::test]
    fn tab_navigation_cycles_between_profile_name_and_git_identity_fields(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let client = noop_cli(&root);

        let (flow, cx) = cx.add_window_view(|window, cx| {
            Flow::for_test(
                client,
                Some(root),
                String::new(),
                None,
                (String::new(), String::new()),
                window,
                cx,
            )
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        // Empty injected computer Git identity auto-opens the Git fields for New profile.
        flow.update_in(cx, |view, window, cx| {
            assert!(view.git.open);
            assert!(view.name.read(cx).focus.is_focused(window));
        });

        cx.simulate_input("Work");
        cx.simulate_keystrokes("tab");
        cx.refresh().unwrap();
        cx.run_until_parked();
        flow.update_in(cx, |view, window, cx| {
            assert!(view.git.name.read(cx).focus.is_focused(window));
        });

        cx.simulate_input("Ada");
        cx.simulate_keystrokes("tab");
        cx.refresh().unwrap();
        cx.run_until_parked();
        flow.update_in(cx, |view, window, cx| {
            assert!(view.git.email.read(cx).focus.is_focused(window));
        });

        cx.simulate_input("ada@example.com");
        cx.simulate_keystrokes("tab");
        cx.refresh().unwrap();
        cx.run_until_parked();
        flow.update_in(cx, |view, window, cx| {
            assert!(view.root.read(cx).focus.is_focused(window));
        });

        cx.simulate_keystrokes("tab");
        cx.refresh().unwrap();
        cx.run_until_parked();
        flow.update_in(cx, |view, window, cx| {
            assert!(view.name.read(cx).focus.is_focused(window));
        });

        cx.simulate_keystrokes("shift-tab");
        cx.refresh().unwrap();
        cx.run_until_parked();
        flow.update_in(cx, |view, window, cx| {
            assert!(view.root.read(cx).focus.is_focused(window));
        });
    }

    #[gpui::test]
    fn creating_a_new_profile_verifies_socket_emits_bind_and_opens_guide_screen(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let server = crate::desktop::tests::FakeCore::start("flow-new");
        let expected_identity = server.connection().identity().clone();
        let tmux = server.connection().tmux_socket().to_path_buf();
        let api_sock = tmux.parent().unwrap().join("api.sock");
        let entry = serde_json::json!({
            "state": "serving",
            "protocol_version": 2,
            "core_version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
            "profile_id": server.profile_id(),
            "display_name": "Work",
            "instance_id": "instance-flow-new",
            "machine": {"id": "machine-flow-new", "name": "laptop"},
            "home": true,
            "socket": api_sock,
            "tmux_socket": tmux,
            "credential_reference": {"type": "socket"},
            "accounts": "own"
        });
        // Route /api/profile explicitly so FakeCore records the verification handshake.
        server.route(
            "GET",
            "/api/profile",
            crate::desktop::tests::FakeReply::ok(serde_json::json!({
                "protocol_version": 2,
                "core_version": entry["core_version"],
                "profile_id": server.profile_id(),
                "display_name": "Work",
                "instance_id": "instance-flow-new",
                "machine": {"id": "machine-flow-new", "name": "laptop"},
                "home": true,
            })),
        );
        let cursor = server.request_cursor();
        let client = flow_cli(&root, &entry, Some(&entry));

        let (flow, cx) = cx.add_window_view(|window, cx| {
            Flow::for_test(
                client,
                Some(root),
                String::new(),
                None,
                (String::new(), String::new()),
                window,
                cx,
            )
        });
        let bound = std::rc::Rc::new(std::cell::RefCell::new(
            None::<agent_interface_roster::profiles::Identity>,
        ));
        let bound_ref = bound.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&flow, move |_, event: &Event, _| {
                if let Event::Bind(selected) = event {
                    *bound_ref.borrow_mut() = Some(selected.connection().identity().clone());
                }
            })
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        cx.simulate_input("Work");
        cx.simulate_keystrokes("enter");
        cx.refresh().unwrap();
        cx.run_until_parked();
        // Second frame creates the pending guide form inside the window.
        cx.refresh().unwrap();
        cx.run_until_parked();

        server.wait_for_request(cursor, "GET", "/api/profile");
        assert_eq!(*bound.borrow(), Some(expected_identity));
        flow.read_with(cx, |view, _| {
            assert!(view.screen == Screen::Guide);
            assert!(view.form.is_some());
        });
    }

    #[gpui::test]
    fn unconfirmed_create_stalls_and_retrying_resends_same_request_id(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let server = crate::desktop::tests::FakeCore::start("flow-retry");
        let tmux = server.connection().tmux_socket().to_path_buf();
        let api_sock = tmux.parent().unwrap().join("api.sock");
        let entry = serde_json::json!({
            "state": "serving",
            "protocol_version": 2,
            "core_version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
            "profile_id": server.profile_id(),
            "display_name": "Staging",
            "instance_id": "instance-flow-retry",
            "machine": {"id": "machine-flow-retry", "name": "laptop"},
            "home": true,
            "socket": api_sock,
            "tmux_socket": tmux,
            "credential_reference": {"type": "socket"},
            "accounts": "own"
        });
        let client = flow_cli(&root, &entry, None);

        let (flow, cx) = cx.add_window_view(|window, cx| {
            Flow::for_test(
                client,
                Some(root.clone()),
                String::new(),
                None,
                (String::new(), String::new()),
                window,
                cx,
            )
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        cx.simulate_input("Staging");
        cx.simulate_keystrokes("enter");
        cx.refresh().unwrap();
        cx.run_until_parked();

        flow.read_with(cx, |view, _| {
            assert!(view.screen == Screen::Name);
            assert!(matches!(view.stalled, Some(Stalled::Unconfirmed(_))));
            assert!(view.error.is_some());
        });

        // Once the service answers on retry, Enter recovers under the exact same request ID.
        std::fs::write(root.join("create.json"), entry.to_string()).unwrap();
        cx.simulate_keystrokes("enter");
        cx.refresh().unwrap();
        cx.run_until_parked();

        flow.read_with(cx, |view, _| {
            assert!(view.stalled.is_none());
        });
        let args = std::fs::read_to_string(root.join("args.log")).unwrap();
        let request_ids: Vec<&str> = args
            .lines()
            .filter(|line| line.starts_with("profiles create "))
            .map(|line| {
                line.split_whitespace()
                    .skip_while(|part| *part != "--request-id")
                    .nth(1)
                    .expect("profiles create invocation must carry --request-id")
            })
            .collect();
        assert_eq!(request_ids.len(), 2);
        assert!(!request_ids[0].is_empty());
        assert_eq!(request_ids[0], request_ids[1]);
    }

    #[gpui::test]
    fn without_pro_the_name_is_held_and_the_profile_made_once_signed_in(
        cx: &mut gpui::TestAppContext,
    ) {
        free_plan_new_profile(cx, true);
    }

    #[gpui::test]
    fn without_pro_a_first_profile_is_made_at_once_while_none_is_listed(
        cx: &mut gpui::TestAppContext,
    ) {
        free_plan_new_profile(cx, false);
    }

    /// The service on the Free plan, with one profile `listed` or with a list
    /// that can't be read, which says of none.
    fn free_plan(
        label: &str,
        root: &std::path::Path,
        listed: bool,
    ) -> (crate::desktop::tests::FakeCore, Client) {
        let server = crate::desktop::tests::FakeCore::start(label);
        let tmux = server.connection().tmux_socket().to_path_buf();
        let entry = serde_json::json!({
            "state": "serving",
            "protocol_version": 2,
            "core_version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
            "profile_id": server.profile_id(),
            "display_name": "Work",
            "instance_id": "instance-flow-pro",
            "machine": {"id": "machine-flow-pro", "name": "laptop"},
            "home": true,
            "socket": tmux.parent().unwrap().join("api.sock"),
            "tmux_socket": tmux,
            "credential_reference": {"type": "socket"},
            "accounts": "own"
        });
        if listed {
            let list = serde_json::json!({ "profiles": [entry] });
            std::fs::write(root.join("list.json"), list.to_string()).unwrap();
        }
        let client = flow_cli(root, &entry, Some(&entry));
        (server, client)
    }

    /// New profile on the [`free_plan`].
    fn free_plan_new_profile(cx: &mut gpui::TestAppContext, listed: bool) {
        use crate::desktop::pro;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (_server, client) = free_plan("flow-pro", &root, listed);
        let (flow, cx) = cx.add_window_view(|window, cx| {
            pro::use_session(client.clone(), cx);
            Flow::for_test(
                client,
                Some(root.clone()),
                String::new(),
                None,
                (String::new(), String::new()),
                window,
                cx,
            )
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        let creates = || {
            std::fs::read_to_string(root.join("args.log"))
                .unwrap_or_default()
                .lines()
                .filter(|line| line.starts_with("profiles create"))
                .count()
        };

        cx.simulate_input("Work");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        if !listed {
            // No profile known: this is the first, made without Pro.
            assert_eq!(creates(), 1);
            flow.read_with(cx, |view, _| assert!(view.screen == Screen::Guide));
            return;
        }
        // The plan allows one profile and one is listed: Enter holds the
        // name and signs in.
        flow.update_in(cx, |view, window, cx| {
            assert_eq!(view.parts(window, cx).key, "pro-waiting");
        });
        assert_eq!(creates(), 0, "nothing is made before Pro is on");

        // Signed in with Pro on: the profile is made, with no second press.
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        cx.refresh().unwrap();
        cx.run_until_parked();
        assert_eq!(creates(), 1);
        flow.read_with(cx, |view, cx| {
            assert!(view.screen == Screen::Guide);
            assert!(
                pro::read(cx).unwrap().pending.is_none(),
                "the name is no longer held"
            );
        });
    }

    /// A window whose second workspace shows the New profile `made`, over a
    /// tab of the first one's profile where it is `bound` to it too.
    fn beside_a_workspace(
        label: &str,
        bound: bool,
        made: impl FnOnce(&mut Window, &mut Context<Flow>) -> Flow,
        cx: &mut gpui::TestAppContext,
    ) -> (
        crate::desktop::tests::BrowserHarness,
        gpui::VisualTestContext,
        Entity<Flow>,
    ) {
        let (harness, mut vcx) =
            crate::desktop::tests::BrowserHarness::start(Some(label), true, Default::default(), cx);
        let flow = harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                window.activate_window();
                let model = browser.layout.as_mut().unwrap().model_mut();
                let profile = model.workspaces[0].profile_id.clone();
                model.add_workspace("Second".into());
                if bound {
                    assert!(model.add_tab(Some("Under it".into()), "/work".into(), true));
                    model.workspaces[1].profile_id = profile;
                }
                let space = model.workspaces[1].clone();
                if bound {
                    let connection = harness.server.as_ref().unwrap().connection();
                    let agents = harness.agents.clone().unwrap();
                    browser
                        .workspace_rosters
                        .insert(space.id.clone(), (connection.connection_key(), agents));
                    assert!(browser.workspace_profiles.bind(&space, connection));
                }
                browser.save(cx);
                let flow = cx.new(|cx| {
                    let mut flow = made(window, cx);
                    flow.home = Some(space.id);
                    flow
                });
                window.focus(&flow.read(cx).focus_handle(cx), cx);
                let events = cx.subscribe(&flow, |browser, _, event: &Event, _| {
                    if matches!(event, Event::Close) {
                        browser.profile_flow = None;
                    }
                });
                browser.profile_flow = Some((flow.clone(), events));
                flow
            })
            .unwrap();
        harness.wait_for_save(&mut vcx);
        settle(&mut vcx);
        assert!(vcx.update(|window, cx| flow.read(cx).has_keys(window, cx)));
        (harness, vcx, flow)
    }

    fn settle(cx: &mut gpui::VisualTestContext) {
        // The context's own refresh waits for the next update. Where nothing else
        // is to be done that is a look at the window, which finds the old frame.
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }

    /// Choose the workspace `number` by its shortcut.
    fn press_workspace(number: usize, cx: &mut gpui::VisualTestContext) {
        let keys = if cfg!(target_os = "macos") {
            "cmd-alt"
        } else {
            "ctrl-alt"
        };
        cx.simulate_keystrokes(&format!("{keys}-{number}"));
        settle(cx);
    }

    /// Go to the first workspace and come back to `flow` in the second, by
    /// their shortcuts or by their slots in the panel.
    fn leave_and_return(flow: &Entity<Flow>, slots: bool, cx: &mut gpui::VisualTestContext) {
        for (number, here) in [(1, false), (2, true)] {
            if slots {
                let slot = ["workspace-slot-0", "workspace-slot-1"][number - 1];
                let at = cx.debug_bounds(slot).unwrap().center();
                cx.simulate_click(at, gpui::Modifiers::none());
                settle(cx);
            } else {
                press_workspace(number, cx);
            }
            cx.update(|window, cx| {
                let flow = flow.read(cx);
                assert_eq!(flow.shown.get(), here, "workspace {number}, slots {slots}");
                assert_eq!(
                    flow.has_keys(window, cx),
                    here,
                    "workspace {number}, slots {slots}"
                );
            });
        }
    }

    /// Where it was opened, New profile stays until it has connected to its
    /// profile, also when that fails: the reason and Try again are there.
    /// Then it goes on in the profile's workspace, and only there.
    #[gpui::test]
    fn new_profile_stays_where_it_was_opened_until_it_has_connected(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let server = crate::desktop::tests::FakeCore::start("flow-made");
        let tmux = server.connection().tmux_socket().to_path_buf();
        let mut entry = server.identity_json();
        entry["state"] = "serving".into();
        entry["socket"] = serde_json::json!(tmux.parent().unwrap().join("api.sock"));
        entry["tmux_socket"] = serde_json::json!(tmux);
        entry["credential_reference"] = serde_json::json!({"type": "socket"});
        entry["accounts"] = "own".into();
        let failed = serde_json::json!({
            "state": "failed",
            "profile_id": server.profile_id(),
            "display_name": "Staging",
            "code": "start_failed",
            "reason": "The profile's folder cannot be read."
        });
        let client = flow_cli(&root, &failed, Some(&entry));

        let (harness, mut vcx) = crate::desktop::tests::BrowserHarness::start(
            Some("flow-stays"),
            true,
            Default::default(),
            cx,
        );
        let flow = harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                window.activate_window();
                browser.profile_client = Some(Ok(client));
                browser.open_profile_flow(String::new(), window, cx);
                browser.profile_flow.as_ref().unwrap().0.clone()
            })
            .unwrap();
        settle(&mut vcx);
        // Whatever Git says on the computer that runs this.
        flow.update(&mut vcx, |flow, _| {
            flow.git.computer = Some(Default::default());
            flow.git.open = false;
        });
        vcx.simulate_input("Staging");
        vcx.simulate_keystrokes("enter");
        settle(&mut vcx);
        flow.read_with(&vcx, |flow, _| {
            assert_eq!(flow.profile_id(), Some(server.profile_id()));
            assert!(matches!(flow.stalled, Some(Stalled::NotStarted)));
            assert!(flow.error.is_some());
            assert!(flow.shown.get(), "its reason is not drawn");
        });

        std::fs::write(root.join("show.json"), entry.to_string()).unwrap();
        vcx.simulate_keystrokes("enter");
        settle(&mut vcx);
        harness.wait_for_save(&mut vcx);
        settle(&mut vcx);
        assert!(flow.read_with(&vcx, |flow, _| flow.screen == Screen::Guide));
        let shown_in = |vcx: &gpui::VisualTestContext| {
            let shown = flow.read_with(vcx, |flow, _| flow.shown.get());
            let model = harness.window.read_with(vcx, |browser, _| {
                browser.layout.as_ref().unwrap().model().clone()
            });
            let space = model.unwrap().workspace().unwrap().profile_id.clone();
            (space.as_deref() == Some(server.profile_id()), shown)
        };
        assert_eq!(shown_in(&vcx), (true, true));
        press_workspace(1, &mut vcx);
        assert_eq!(shown_in(&vcx), (false, false));
        // Its guide acts in the profile's workspace: without that, it is not
        // shown over another one.
        harness
            .window
            .update(&mut vcx, |browser, _, cx| {
                let model = browser.layout.as_mut().unwrap().model_mut();
                let made = Some(server.profile_id());
                model
                    .workspaces
                    .retain(|space| space.profile_id.as_deref() != made);
                cx.notify();
            })
            .unwrap();
        settle(&mut vcx);
        assert_eq!(shown_in(&vcx), (false, false));
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn new_profile_has_the_keys_again_once_its_workspace_is_back(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let client = noop_cli(&root);
        let (harness, mut vcx, flow) = beside_a_workspace(
            "flow-keys",
            false,
            |window, cx| {
                let git = (String::new(), String::new());
                Flow::for_test(client, Some(root), String::new(), None, git, window, cx)
            },
            cx,
        );
        let cx = &mut vcx;
        let typed = |cx: &mut gpui::VisualTestContext| {
            flow.read_with(cx, |flow, cx| {
                (
                    flow.name.read(cx).value().to_owned(),
                    flow.git.email.read(cx).value().to_owned(),
                )
            })
        };
        leave_and_return(&flow, false, cx);
        cx.simulate_input("a");
        leave_and_return(&flow, true, cx);
        cx.simulate_input("b");
        assert_eq!(typed(cx), ("ab".into(), String::new()));

        // Attach left open in the other workspace is dropped on the way.
        press_workspace(1, cx);
        harness
            .window
            .update(cx, |browser, window, cx| {
                let layout = browser.layout.as_ref().unwrap();
                let pane = layout.model().pane().unwrap().id.clone();
                browser.open_attach(&pane, window, cx);
                assert!(browser.chooser.is_some());
            })
            .unwrap();
        settle(cx);
        press_workspace(2, cx);
        cx.simulate_input("c");
        assert_eq!(typed(cx), ("abc".into(), String::new()));

        // A shortcut that goes nowhere leaves the keys in the field they are in.
        flow.update_in(cx, |flow, window, cx| {
            window.focus(&flow.git.email.read(cx).focus.clone(), cx);
        });
        settle(cx);
        press_workspace(9, cx);
        cx.simulate_input("d");
        assert_eq!(typed(cx), ("abc".into(), "d".into()));
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn new_profile_has_the_keys_again_after_a_quick_view_or_a_menu(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let client = noop_cli(&root);
        let (harness, mut vcx, flow) = beside_a_workspace(
            "flow-keys-beside",
            false,
            |window, cx| {
                let git = (String::new(), String::new());
                Flow::for_test(client, Some(root), String::new(), None, git, window, cx)
            },
            cx,
        );
        let cx = &mut vcx;
        let name = |cx: &mut gpui::VisualTestContext| {
            flow.read_with(cx, |flow, cx| flow.name.read(cx).value().to_owned())
        };
        // Usage of the other workspace's profile closes on the way here.
        press_workspace(1, cx);
        harness
            .window
            .update(cx, |browser, window, cx| {
                browser.open_quick(crate::desktop::quick::Quick::Usage, window, cx);
                assert!(browser.quick.shown().is_some());
            })
            .unwrap();
        settle(cx);
        let slot = cx.debug_bounds("workspace-slot-1").unwrap().center();
        cx.simulate_click(slot, gpui::Modifiers::none());
        settle(cx);
        harness
            .window
            .read_with(cx, |browser, _| assert!(browser.quick.shown().is_none()))
            .unwrap();
        cx.simulate_input("a");
        assert_eq!(name(cx), "a");

        // Come back to by its slot's menu, it waits until that is closed: by
        // Escape, by a press beside it, or by Settings, once that closes.
        let menu = |cx: &mut gpui::VisualTestContext| {
            press_workspace(1, cx);
            let (right, plain) = (gpui::MouseButton::Right, gpui::Modifiers::none());
            cx.simulate_mouse_down(slot, right, plain);
            cx.simulate_mouse_up(slot, right, plain);
            settle(cx);
            harness
                .window
                .read_with(cx, |browser, _| assert!(browser.workspace_menu))
                .unwrap();
            assert!(flow.read_with(cx, |flow, _| flow.shown.get()));
            let before = name(cx);
            cx.simulate_input("x");
            assert_eq!(name(cx), before);
        };
        menu(cx);
        cx.simulate_keystrokes("escape");
        settle(cx);
        cx.simulate_input("b");
        assert_eq!(name(cx), "ab");
        menu(cx);
        let size = cx.update(|window, _| window.viewport_size());
        let beside = gpui::point(size.width - px(60.0), size.height / 2.0);
        cx.simulate_click(beside, gpui::Modifiers::none());
        settle(cx);
        cx.simulate_input("c");
        assert_eq!(name(cx), "abc");
        menu(cx);
        open_settings(&harness, cx);
        cx.simulate_keystrokes("escape");
        settle(cx);
        cx.simulate_input("d");
        assert_eq!(name(cx), "abcd");

        // Jump opened from the menu has the keys, not the screen under it.
        menu(cx);
        harness
            .window
            .update(cx, |browser, window, cx| {
                browser.open_jump(gpui::point(px(0.0), px(0.0)), window, cx);
            })
            .unwrap();
        settle(cx);
        cx.simulate_input("e");
        assert_eq!(name(cx), "abcd");
        harness
            .window
            .read_with(cx, |browser, cx| {
                let jump = browser.jump.as_ref().unwrap();
                assert_eq!(jump.field.read(cx).value(), "e");
            })
            .unwrap();
        harness.close(&mut vcx);
    }

    /// What is typed goes into the field pressed, never into the profile's
    /// name, also where that press closes a menu or the profile picker.
    #[gpui::test]
    fn a_press_that_closes_a_menu_leaves_the_keys_in_the_field_pressed(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::desktop::pro;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (_server, client) = free_plan("flow-keys-ending", &root, true);
        // Pro's last days have the banner, with a sign-in of its own.
        let ending = r#"{"plan":"pro_trial","state":"expiring","expires_at":"2099-03-10T10:00:00Z","days_left":3,"limits":{},"lapsed":null}"#;
        std::fs::write(root.join("pro-free.json"), ending).unwrap();
        let picked = client.clone();
        let (harness, mut vcx, flow) = beside_a_workspace(
            "flow-keys-banner",
            false,
            |window, cx| {
                pro::use_session(client.clone(), cx);
                let git = ("Example".into(), "git@example.com".into());
                Flow::for_test(client, Some(root), String::new(), None, git, window, cx)
            },
            cx,
        );
        let cx = &mut vcx;
        let (right, plain) = (gpui::MouseButton::Right, gpui::Modifiers::none());
        let slot = cx.debug_bounds("workspace-slot-1").unwrap().center();
        let menu = |cx: &mut gpui::VisualTestContext| {
            cx.simulate_mouse_down(slot, right, plain);
            cx.simulate_mouse_up(slot, right, plain);
            settle(cx);
            harness
                .window
                .read_with(cx, |browser, _| assert!(browser.workspace_menu))
                .unwrap();
        };
        let picker = |cx: &mut gpui::VisualTestContext| {
            harness
                .window
                .update(cx, |browser, _, cx| {
                    browser.profile_client = Some(Ok(picked.clone()));
                    browser.request_profile_workspace(cx);
                })
                .unwrap();
            settle(cx);
            harness
                .window
                .read_with(cx, |browser, _| assert!(browser.profile_picker.is_some()))
                .unwrap();
        };
        // Pressed and let go before the window is drawn again, `meanwhile` in
        // between.
        let press = |at: gpui::Point<gpui::Pixels>,
                     meanwhile: fn(&mut gpui::App),
                     cx: &mut gpui::VisualTestContext| {
            cx.update(|window, cx| {
                let button = gpui::MouseButton::Left;
                let down = gpui::MouseDownEvent {
                    button,
                    position: at,
                    modifiers: plain,
                    click_count: 1,
                    first_mouse: false,
                };
                window.dispatch_event(gpui::PlatformInput::MouseDown(down), cx);
                meanwhile(cx);
                let up = gpui::MouseUpEvent {
                    button,
                    position: at,
                    modifiers: plain,
                    click_count: 1,
                };
                window.dispatch_event(gpui::PlatformInput::MouseUp(up), cx);
            });
            settle(cx);
            harness
                .window
                .read_with(cx, |browser, _| {
                    assert!(!browser.workspace_menu && browser.profile_picker.is_none());
                })
                .unwrap();
        };
        let name = |cx: &mut gpui::VisualTestContext| {
            flow.read_with(cx, |flow, cx| flow.name.read(cx).value().to_owned())
        };
        let sign_in = |cx: &mut gpui::VisualTestContext| {
            cx.update(|_, cx| pro::session(cx).update(cx, |s, cx| s.start(cx)));
            settle(cx);
            cx.update(|_, cx| pro::session(cx).update(cx, |s, cx| s.paste(true, cx)));
            settle(cx);
            cx.debug_bounds("pro-banner-code").unwrap().center()
        };
        let code = sign_in(cx);
        menu(cx);
        press(code, |_| {}, cx);
        cx.simulate_input("12");
        picker(cx);
        press(code, |_| {}, cx);
        cx.simulate_input("34");
        // Nor does the window take them, as when another copy of the app
        // changed the layout.
        let changed = |cx: &mut gpui::VisualTestContext| {
            harness
                .window
                .update(cx, |browser, _, cx| {
                    browser.reset_focus = true;
                    cx.notify();
                })
                .unwrap();
            settle(cx);
        };
        changed(cx);
        cx.simulate_input("5");
        harness
            .window
            .read_with(cx, |browser, cx| {
                assert_eq!(browser.pro_code.as_ref().unwrap().read(cx).value(), "12345");
            })
            .unwrap();
        assert_eq!(name(cx), "");

        // The picker's own sign-in ends as the picker goes, and with it the
        // field pressed: what is typed for it goes nowhere.
        picker(cx);
        press(
            code,
            |cx| pro::session(cx).update(cx, |s, cx| s.cancel(cx)),
            cx,
        );
        assert!(cx.debug_bounds("pro-banner-code").is_none());
        cx.simulate_input("6");
        changed(cx);
        cx.simulate_input("6");
        assert_eq!(name(cx), "");
        leave_and_return(&flow, false, cx);

        // Change opens the Git name, which was not drawn before, and gives it
        // the keys.
        for (picks, typed) in [(false, "7"), (true, "8")] {
            flow.update(cx, |flow, cx| {
                flow.git.open = false;
                cx.notify();
            });
            settle(cx);
            let change = cx.debug_bounds("git-change").unwrap().center();
            if picks {
                picker(cx);
            } else {
                menu(cx);
            }
            press(change, |_| {}, cx);
            cx.simulate_input(typed);
            flow.read_with(cx, |flow, cx| {
                assert!(flow.git.name.read(cx).value().contains(typed));
            });
            assert_eq!(name(cx), "");
        }
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn what_is_open_over_new_profile_keeps_the_keys_until_it_closes(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (_server, profile, connection, client) =
            choices::tests::profile_without_accounts("flow-keys-under", &root, false);
        let directory = Some(root.clone());
        let (harness, mut vcx, flow) = beside_a_workspace(
            "flow-keys-over",
            true,
            |window, cx| {
                let git = (String::new(), String::new());
                Flow::for_test(client, directory, String::new(), None, git, window, cx)
            },
            cx,
        );
        let cx = &mut vcx;
        let name = |cx: &mut gpui::VisualTestContext| {
            flow.read_with(cx, |flow, cx| flow.name.read(cx).value().to_owned())
        };
        // Attach has no pane to show its list in, so it opens none.
        harness
            .window
            .update(cx, |browser, window, cx| {
                let layout = browser.layout.as_ref().unwrap();
                let pane = layout.model().pane().unwrap().id.clone();
                browser.open_attach(&pane, window, cx);
                assert!(browser.chooser.is_none());
            })
            .unwrap();
        settle(cx);
        cx.simulate_input("a");
        assert_eq!(name(cx), "a");

        // Settings closes over Usage, which has the keys again: the next
        // Escape closes it, not New profile.
        harness
            .window
            .update(cx, |browser, window, cx| {
                browser.open_quick(crate::desktop::quick::Quick::Usage, window, cx);
                assert!(browser.quick.shown().is_some());
            })
            .unwrap();
        open_settings(&harness, cx);
        for (open, usage) in [(true, true), (false, true), (false, false)] {
            harness
                .window
                .read_with(cx, |browser, _| {
                    assert_eq!(browser.settings.is_some(), open);
                    assert_eq!(browser.quick.shown().is_some(), usage);
                    assert!(browser.profile_flow.is_some());
                })
                .unwrap();
            if usage {
                cx.simulate_keystrokes("escape");
                settle(cx);
            }
        }
        cx.simulate_input("b");
        assert_eq!(name(cx), "ab");

        guide_under_settings(&harness, &flow, (root, profile, connection), cx);
        harness.close(&mut vcx);
    }

    /// Settings over the window, as its menu opens it.
    fn open_settings(
        harness: &crate::desktop::tests::BrowserHarness,
        cx: &mut gpui::VisualTestContext,
    ) {
        harness
            .window
            .update(cx, |browser, window, cx| {
                let origin = crate::desktop::settings_profiles::Origin::capture(cx);
                browser.open_settings(origin, window, cx);
            })
            .unwrap();
        settle(cx);
    }

    /// The guide arrives in `flow` under Settings, which keeps the keys, and
    /// has them once Settings closes.
    fn guide_under_settings(
        harness: &crate::desktop::tests::BrowserHarness,
        flow: &Entity<Flow>,
        (library, profile, connection): (PathBuf, Profile, Connection),
        cx: &mut gpui::VisualTestContext,
    ) {
        open_settings(harness, cx);
        flow.update(cx, |flow, cx| {
            flow.screen = Screen::Guide;
            flow.connection = Some(connection);
            flow.pending_guide = Some((library, profile));
            cx.notify();
        });
        settle(cx);
        harness
            .window
            .update(cx, |browser, window, cx| {
                assert!(flow.read(cx).form.is_some());
                let settings = browser.settings.as_ref().unwrap().0.read(cx);
                assert!(settings.focus_handle().contains_focused(window, cx));
            })
            .unwrap();
        cx.simulate_keystrokes("escape");
        settle(cx);
        cx.update(|window, cx| {
            let form = flow.read(cx).form.as_ref().unwrap().0.read(cx);
            assert!(form.name_focus(cx).is_focused(window));
        });
    }

    #[gpui::test]
    fn first_run_has_the_keys_again_once_settings_over_it_closes(cx: &mut gpui::TestAppContext) {
        use crate::desktop::onboarding::probe::{Core, Probe};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (_server, profile, connection, client) =
            choices::tests::profile_without_accounts("flow-keys-first", &root, false);
        let (harness, mut vcx) = crate::desktop::tests::BrowserHarness::start(
            Some("flow-keys-first-run"),
            true,
            Default::default(),
            cx,
        );
        let cx = &mut vcx;
        harness
            .window
            .update(cx, |browser, window, cx| {
                window.activate_window();
                let found = vec![("git", "/usr/bin/git".into())];
                let tmux = Some("/usr/bin/tmux".into());
                let probe = Probe::for_test("/usr/bin", found, tmux, Core::NotSetUp);
                browser.start_onboarding_with_probe(probe, true, window, cx);
            })
            .unwrap();
        settle(cx);
        let flow = harness
            .window
            .update(cx, |browser, window, cx| {
                let (onboarding, _) = browser.onboarding.as_ref().unwrap();
                onboarding.clone().update(cx, |onboarding, cx| {
                    onboarding.ready_for_test(client, window, cx)
                })
            })
            .unwrap();
        settle(cx);
        // Its suggested name stands ready to type over.
        cx.simulate_input("a");
        open_settings(&harness, cx);
        cx.simulate_keystrokes("escape");
        settle(cx);
        cx.simulate_input("b");
        flow.read_with(cx, |flow, cx| assert_eq!(flow.name.read(cx).value(), "ab"));
        guide_under_settings(&harness, &flow, (root, profile, connection), cx);
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn a_sign_in_to_pro_has_the_keys_again_once_its_workspace_is_back(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::desktop::pro;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (_server, client) = free_plan("flow-keys-plan", &root, true);
        let directory = root.clone();
        let (harness, mut vcx, flow) = beside_a_workspace(
            "flow-keys-pro",
            false,
            |window, cx| {
                pro::use_session(client.clone(), cx);
                let git = (String::new(), String::new());
                let directory = Some(directory);
                Flow::for_test(client, directory, String::new(), None, git, window, cx)
            },
            cx,
        );
        let cx = &mut vcx;
        let shown = |cx: &mut gpui::VisualTestContext| {
            flow.read_with(cx, |flow, _| flow.arrived.map(|(key, _)| key))
        };
        cx.simulate_input("Work");
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert_eq!(shown(cx), Some("pro-waiting"));

        // This screen has no field: it takes the keys itself, so the
        // shortcuts go on working. Escape is its Cancel.
        leave_and_return(&flow, false, cx);
        cx.simulate_keystrokes("escape");
        settle(cx);
        assert_eq!(shown(cx), Some("name"));
        cx.simulate_input("s");
        flow.read_with(cx, |flow, cx| {
            assert_eq!(flow.name.read(cx).value(), "Works");
        });
        cx.simulate_keystrokes("enter");
        settle(cx);
        assert_eq!(shown(cx), Some("pro-waiting"));

        // The one-time code's field takes them, and its own Enter.
        cx.update(|_, cx| pro::session(cx).update(cx, |s, cx| s.paste(true, cx)));
        settle(cx);
        assert_eq!(shown(cx), Some("pro-pasting"));
        cx.simulate_input("12");
        leave_and_return(&flow, false, cx);
        cx.simulate_input("34");
        cx.simulate_keystrokes("enter");
        settle(cx);
        let calls = std::fs::read_to_string(root.join("args.log")).unwrap();
        assert!(calls.contains("pro login complete"), "{calls}");
        // Refused, so the code is still there to be corrected.
        cx.update(|window, cx| {
            let code = flow.read(cx).code_focus(cx);
            assert!(code.is_focused(window));
        });
        cx.dispatch_action(crate::desktop::SelectAll);
        cx.dispatch_action(crate::desktop::Copy);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("1234"));
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn a_guides_sign_in_has_the_keys_again_once_its_workspace_is_back(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (_server, profile, connection, client) =
            choices::tests::profile_without_accounts("flow-keys-tools", &root, true);
        let (harness, mut vcx, flow) = beside_a_workspace(
            "flow-keys-guide",
            false,
            |window, cx| {
                let (directory, git) = (Some(root.clone()), (String::new(), String::new()));
                let mut flow =
                    Flow::for_test(client, directory, String::new(), None, git, window, cx);
                flow.screen = Screen::Guide;
                flow.connection = Some(connection);
                flow.show_guide(root, profile, window, cx);
                flow
            },
            cx,
        );
        let cx = &mut vcx;
        settle(cx);
        cx.simulate_keystrokes("enter");
        settle(cx);
        leave_and_return(&flow, false, cx);
        let link = cx.debug_bounds("sign-in-type-code").unwrap().center();
        cx.simulate_click(link, gpui::Modifiers::none());
        settle(cx);
        cx.simulate_input("12");
        leave_and_return(&flow, false, cx);
        cx.simulate_input("34");
        cx.dispatch_action(crate::desktop::SelectAll);
        cx.dispatch_action(crate::desktop::Copy);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("1234"));

        // Escape closes the field, then the sign-in: the guide has the keys.
        cx.simulate_keystrokes("escape");
        settle(cx);
        cx.simulate_keystrokes("escape");
        settle(cx);
        cx.update(|window, cx| {
            let form = flow.read(cx).form.as_ref().unwrap().0.read(cx);
            assert!(form.name_focus(cx).is_focused(window));
        });
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn a_flow_closed_while_its_held_profile_is_made_lets_the_session_go(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let client = noop_cli(&root);
        let (flow, cx) = cx.add_window_view(|window, cx| {
            pro::use_session(client.clone(), cx);
            Flow::for_test(
                client,
                Some(root),
                String::new(),
                None,
                ("Ada".into(), "ada@example.com".into()),
                window,
                cx,
            )
        });
        cx.run_until_parked();
        let key = format!("new-profile:{}", flow.entity_id());
        cx.update(|_, cx| {
            pro::session(cx).update(cx, |s, cx| {
                s.hold(
                    pro::Gate::new(key, agent_interface_roster::pro::Feature::SecondProfile),
                    cx,
                );
                s.resuming(cx);
            })
        });

        // The window closes before the profile is made.
        drop(flow);
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();

        cx.cx.update(|cx| {
            let session = pro::read(cx).unwrap();
            assert!(session.pending.is_none(), "the dead flow's hold is let go");
            assert!(matches!(session.step, pro::Step::Idle));
        });
    }

    #[gpui::test]
    fn escape_closes_profile_flow_except_on_first_run(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();

        for first_run in [false, true] {
            let client = noop_cli(&root);
            let root_clone = root.clone();
            let (flow, cx) = cx.add_window_view(|window, cx| {
                let mut flow = Flow::for_test(
                    client,
                    Some(root_clone),
                    String::new(),
                    None,
                    ("Ada".into(), "ada@example.com".into()),
                    window,
                    cx,
                );
                if first_run {
                    flow.for_first_run(None, Default::default(), cx);
                }
                flow
            });
            let closed = std::rc::Rc::new(std::cell::Cell::new(false));
            let flag = closed.clone();
            let _sub = cx.update(|_, cx| {
                cx.subscribe(&flow, move |_, event: &Event, _| {
                    if matches!(event, Event::Close) {
                        flag.set(true);
                    }
                })
            });
            cx.refresh().unwrap();
            cx.run_until_parked();
            cx.simulate_keystrokes("escape");
            cx.refresh().unwrap();
            cx.run_until_parked();
            assert_eq!(closed.get(), !first_run, "first_run={first_run}");
        }
    }

    #[gpui::test]
    fn oversized_first_run_identity_is_refused_before_set_up_and_keeps_text(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let client = noop_cli(&root);
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let called = calls.clone();
        let setup = FirstRunSetup {
            set_up: std::sync::Arc::new(move |_| {
                called.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err("setup blocked in test".into())
            }),
            ready: std::sync::Arc::new(|_| Ok(())),
        };
        let huge = "A".repeat(70 * 1024);
        let (flow, cx) = cx.add_window_view(|window, cx| {
            let mut flow = Flow::for_test(
                client,
                None,
                String::new(),
                None,
                (String::new(), String::new()),
                window,
                cx,
            );
            flow.for_first_run(Some(setup), Default::default(), cx);
            flow
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        flow.update(cx, |view, cx| {
            view.git.open = true;
            view.git
                .name
                .update(cx, |field, cx| field.set_value(&huge, cx));
            view.create(cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);
        flow.read_with(cx, |view, cx| {
            assert!(!view.busy);
            assert_eq!(view.git.name.read(cx).value(), huge.as_str());
            assert!(
                view.error
                    .as_deref()
                    .is_some_and(|error| error.contains("too long to save"))
            );
        });

        // Explicit --data-dir bypasses global settings preflight and reaches set_up.
        flow.update(cx, |view, cx| {
            view.directory = Some(root);
            view.create(cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
