//! The New workspace popover: a name, the profile it joins, or a new profile.
//! The same list, without the name or New profile, chooses the profile of an
//! existing workspace. Its owner binds the verified result to a workspace
//! explicitly; constructing this popover does not change app sources.

use super::{
    components as ui,
    design::{colors, tokens},
    name::NameField,
    pro,
};
use crate::desktop::components::Scrolling as _;
use crate::profiles::{
    Client, Error,
    selection::{Selected, Selection},
};
use agent_interface_roster::{
    pro::Feature,
    profiles::{Accounts, Item, State},
};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, ScrollHandle, SharedString,
    Subscription, Window, div, prelude::*, px,
};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) enum Choice {
    /// A verified profile, and the name the person typed (empty for its own).
    Selected {
        selected: Box<Selected>,
        name: String,
    },
    /// Make a profile first; the workspace takes `name`.
    NewProfile {
        name: String,
    },
    /// Profiles are unavailable: the workspace is made without a profile.
    Plain {
        name: String,
    },
    /// Agent Interface Core doesn't run here: open its setup, and come back
    /// with `name`.
    SetUpCore {
        name: String,
    },
    Cancel,
}

/// Whether a row can be chosen: a locked profile can, and says why it is
/// locked instead of failing.
fn choosable(item: &Item) -> bool {
    matches!(item.state, State::Ready | State::Locked)
}

#[derive(Default)]
struct Catalog {
    items: Vec<Item>,
    loading: bool,
    focused: Option<String>,
    error: Option<Error>,
    ticket: Arc<AtomicBool>,
}
impl Catalog {
    fn begin(&mut self) -> Arc<AtomicBool> {
        self.ticket.store(false, Ordering::Release);
        self.ticket = Arc::new(AtomicBool::new(true));
        self.focused = None;
        self.items.clear();
        self.error = None;
        self.loading = true;
        self.ticket.clone()
    }
    fn complete(&mut self, ticket: &Arc<AtomicBool>, result: Result<Vec<Item>, Error>) -> bool {
        if !Arc::ptr_eq(&self.ticket, ticket) || !ticket.load(Ordering::Acquire) {
            return false;
        }
        self.loading = false;
        match result {
            Ok(items) => self.items = items,
            Err(error) => {
                self.items.clear();
                self.error = Some(error);
            }
        }
        self.focused = self
            .items
            .iter()
            .find(|item| item.state == State::Ready)
            .map(|item| item.profile_id.clone());
        true
    }
    fn navigate(&mut self, by: isize) {
        let ready: Vec<_> = self.items.iter().filter(|item| choosable(item)).collect();
        if ready.is_empty() {
            self.focused = None;
            return;
        }
        let at = self
            .focused
            .as_ref()
            .and_then(|id| ready.iter().position(|item| &item.profile_id == id))
            .unwrap_or(0);
        let next = at.saturating_add_signed(by).min(ready.len() - 1);
        self.focused = Some(ready[next].profile_id.clone());
    }
    /// Whether moving down leaves the profiles for the New profile row.
    fn at_end(&self) -> bool {
        let ready: Vec<_> = self.items.iter().filter(|item| choosable(item)).collect();
        self.focused
            .as_ref()
            .and_then(|id| ready.iter().position(|item| &item.profile_id == id))
            .is_none_or(|at| at + 1 == ready.len())
    }
    fn focus_last(&mut self) {
        self.focused = self
            .items
            .iter()
            .rfind(|item| choosable(item))
            .map(|item| item.profile_id.clone());
    }
    fn item(&self, id: &str) -> Option<&Item> {
        self.items.iter().find(|item| item.profile_id == id)
    }
    fn focused_index(&self) -> Option<usize> {
        let id = self.focused.as_ref()?;
        self.items.iter().position(|item| &item.profile_id == id)
    }
    fn can_choose(&self, id: &str) -> bool {
        !self.loading
            && self.error.is_none()
            && self
                .items
                .iter()
                .any(|item| item.profile_id == id && choosable(item))
    }
}
impl Drop for Catalog {
    fn drop(&mut self) {
        self.ticket.store(false, Ordering::Release);
    }
}

pub(super) struct ProfilePicker {
    client: Client,
    catalog: Catalog,
    selection: Selection,
    selection_error: Option<(String, Error)>,
    name: Entity<NameField>,
    _name: Subscription,
    /// The New profile row has the keyboard choice instead of a profile.
    on_new: bool,
    closed: bool,
    pub focus: FocusHandle,
    scroll: ScrollHandle,
    /// The name of the workspace whose profile this chooses, instead of
    /// making a new workspace.
    change: Option<String>,
    /// The locked profile chosen: the popover becomes its Pro card.
    locked: Option<String>,
    /// The one-time code, for a sign-in the browser can't hand back.
    code: Entity<NameField>,
    /// The session's word that Pro is back, heard from the first locked
    /// choice: a picker that holds nothing makes no session.
    resume: Option<Subscription>,
    /// The locked profile to open once the list is read again with Pro on.
    resuming: Option<String>,
    _released: Subscription,
}
impl EventEmitter<Choice> for ProfilePicker {}
impl ProfilePicker {
    pub fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        // Choosing a workspace's profile has no name to type.
        if self.change.is_some() {
            return self.focus.clone();
        }
        self.name.read(cx).focus.clone()
    }
    /// The caller supplies the already resolved executable and captured caller
    /// context. Nothing, not even the Default profile, is selected implicitly.
    /// With `change`, it chooses the profile of the workspace of that name.
    pub fn new(
        client: Client,
        change: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| NameField::search(window, cx));
        let observe = cx.observe(&name, |_, _, cx| cx.notify());
        // Closed without a choice, as by a click outside, the held sign-in goes too.
        let key = format!("picker:{}", cx.entity_id());
        let released = cx.on_release(move |_, cx| pro::let_go(&key, cx));
        let mut picker = Self {
            client,
            catalog: Catalog::default(),
            selection: Selection::default(),
            selection_error: None,
            name,
            _name: observe,
            on_new: false,
            closed: false,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            change,
            locked: None,
            code: pro::code_field(window, cx),
            resume: None,
            resuming: None,
            _released: released,
        };
        picker.refresh(cx);
        picker
    }
    /// Type `name`, as it was before the popover went.
    pub fn type_name(&self, name: &str, cx: &mut Context<Self>) {
        self.name.update(cx, |field, cx| field.set_value(name, cx));
    }
    fn typed(&self, cx: &gpui::App) -> String {
        self.name.read(cx).value().trim().to_owned()
    }
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        self.selection.cancel();
        self.selection_error = None;
        self.on_new = false;
        self.scroll.scroll_to_item(0);
        let ticket = self.catalog.begin();
        let worker_ticket = ticket.clone();
        let client = self.client.clone();
        let read = cx
            .background_executor()
            .spawn(async move { client.list(&|| worker_ticket.load(Ordering::Acquire)) });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |picker, cx| {
                if !picker.closed && picker.catalog.complete(&ticket, result) {
                    picker.on_new = picker.catalog.focused.is_none() && picker.change.is_none();
                    picker.reveal_focus();
                    if let Some(id) = picker.resuming.take() {
                        picker.reopened(&id, cx);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
    fn choose(&mut self, id: &str, cx: &mut Context<Self>) {
        // Recheck the current catalog: a click may belong to an older frame.
        if self.closed || !self.catalog.can_choose(id) {
            return;
        }
        self.on_new = false;
        self.catalog.focused = Some(id.to_owned());
        self.selection_error = None;
        let attempt = match self.selection.begin(&self.client, id) {
            Ok(attempt) => attempt,
            Err(error) => {
                self.selection_error = Some((id.to_owned(), error));
                cx.notify();
                return;
            }
        };
        let work = cx.background_executor().spawn(async move { attempt.run() });
        let chosen = id.to_owned();
        cx.spawn(async move |this, cx| {
            let completion = work.await;
            let _ = this.update(cx, |picker, cx| {
                if picker.closed {
                    return;
                }
                if let Some(result) = picker.selection.accept(completion) {
                    match result {
                        Ok(selected) => {
                            picker.closed = true;
                            picker.catalog.ticket.store(false, Ordering::Release);
                            let name = picker.typed(cx);
                            cx.emit(Choice::Selected {
                                selected: Box::new(selected),
                                name,
                            });
                        }
                        Err(error) => picker.selection_error = Some((chosen, error)),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }
    /// A click or Enter on a profile row: a locked profile shows its card.
    fn pick(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let locked = !self.closed
            && self.catalog.can_choose(id)
            && self
                .catalog
                .item(id)
                .is_some_and(|item| item.state == State::Locked);
        // A plan read before Pro ended still says it is on, so no card would
        // show: the profile says why it is locked, and the plan is read again.
        if locked && pro::read(cx).is_some_and(pro::Session::is_pro) {
            pro::session(cx).update(cx, |s, cx| s.refresh(cx));
        } else if locked {
            // Another profile still connecting must not close the picker
            // over this one's card.
            self.selection.cancel();
            self.on_new = false;
            self.catalog.focused = Some(id.to_owned());
            self.selection_error = None;
            self.locked = Some(id.to_owned());
            self.listen(cx);
            // The card takes the keys: Escape goes back to the list.
            window.focus(&self.focus, cx);
            cx.notify();
            return;
        }
        self.choose(id, cx);
    }

    /// This picker's held action in the app's Pro session.
    fn key(&self, cx: &Context<Self>) -> SharedString {
        format!("picker:{}", cx.entity_id()).into()
    }

    fn held(&self, cx: &Context<Self>) -> bool {
        pro::read(cx).is_some_and(|s| s.holds(&self.key(cx)))
    }

    /// Listens for the session's word that the locked profile may open.
    fn listen(&mut self, cx: &mut Context<Self>) {
        if self.resume.is_some() {
            return;
        }
        let (key, session) = (self.key(cx), pro::session(cx));
        self.resume = Some(cx.subscribe(
            &session,
            move |picker, session, pro::Resume(held), cx| {
                if *held == key {
                    picker.resume_held(&session, cx);
                }
            },
        ));
    }

    /// Pro is back: the list is read again, and the locked profile opens
    /// once it is served.
    fn resume_held(&mut self, session: &Entity<pro::Session>, cx: &mut Context<Self>) {
        let Some(id) = self.locked.clone() else {
            return;
        };
        session.update(cx, |s, cx| s.resuming(cx));
        self.resuming = Some(id);
        self.refresh(cx);
    }

    /// The list read again after sign-in: the profile opens, or, still not
    /// served, the list shows it as it is.
    fn reopened(&mut self, id: &str, cx: &mut Context<Self>) {
        self.let_go(cx);
        if self
            .catalog
            .item(id)
            .is_some_and(|item| item.state == State::Ready)
        {
            self.choose(id, cx);
        }
    }

    /// Back to the list, the sign-in for the locked profile stopped.
    fn let_go(&mut self, cx: &mut Context<Self>) {
        self.locked = None;
        pro::let_go(&self.key(cx), cx);
        cx.notify();
    }

    /// The main profile if Core serves it, else the first one served.
    fn main_profile(&self, cx: &Context<Self>) -> Option<&Item> {
        let main = pro::read(cx)
            .and_then(pro::Session::status)
            .and_then(|s| s.main_profile.as_deref());
        let ready = |item: &&Item| item.state == State::Ready;
        main.and_then(|id| self.catalog.item(id).filter(ready))
            .or_else(|| self.catalog.items.iter().find(ready))
    }

    /// The locked profile's card offers another profile if one is served.
    /// `None` once Pro is on and nothing is under way.
    fn locked_card(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = self.locked.clone()?;
        let name = self.catalog.item(&id)?.display_name.clone();
        let mut gate = pro::Gate::new(self.key(cx), Feature::InactiveProfile).holding(
            format!("The workspace opens in {name} as soon as you are signed in with Pro."),
            format!("Opening the workspace in {name}\u{2026}"),
            format!("{name} is kept, and nothing in it was deleted."),
            (
                format!("The workspace can open in {name}."),
                "Open workspace",
            ),
        );
        gate.title = format!("{name} is locked").into();
        let main = self.main_profile(cx).map(|main| {
            (
                SharedString::from(format!("Use {} instead", main.display_name)),
                main.profile_id.clone(),
            )
        });
        let instead = main.map(|(label, main)| {
            let hook = pro::hook(cx, move |picker, cx| {
                picker.let_go(cx);
                picker.choose(&main, cx);
            });
            (label, hook)
        });
        let actions = pro::Actions {
            not_now: Some(pro::hook(cx, Self::let_go)),
            resume: Some(pro::hook(cx, |picker, cx| {
                let session = pro::session(cx);
                picker.resume_held(&session, cx);
            })),
            inline: true,
            instead,
        };
        pro::card(&gate, &self.code, &actions, window, cx)
    }

    fn finish(&mut self, choice: Choice, cx: &mut Context<Self>) {
        if self.closed {
            return;
        }
        if self.held(cx) {
            self.let_go(cx);
        }
        self.closed = true;
        self.selection.cancel();
        self.catalog.ticket.store(false, Ordering::Release);
        cx.emit(choice);
        cx.notify();
    }
    fn new_profile(&mut self, cx: &mut Context<Self>) {
        let name = self.typed(cx);
        self.finish(Choice::NewProfile { name }, cx);
    }
    /// Enter: the chosen row, or a terminals-only workspace without profiles.
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.catalog.error.is_some() && self.change.is_none() {
            let name = self.typed(cx);
            if !name.is_empty() {
                self.finish(Choice::Plain { name }, cx);
            }
        } else if self.on_new {
            self.new_profile(cx);
        } else if let Some(id) = self.catalog.focused.clone() {
            self.pick(&id, window, cx);
        }
    }
    fn step(&mut self, by: isize) {
        if self.catalog.loading || self.catalog.error.is_some() {
            return;
        }
        if self.on_new {
            if by < 0 {
                self.catalog.focus_last();
                self.on_new = self.catalog.focused.is_none();
            }
        } else if by > 0 && self.catalog.at_end() && self.change.is_none() {
            self.on_new = true;
        } else {
            self.catalog.navigate(by);
        }
    }
    fn reveal_focus(&self) {
        if let Some(index) = self.catalog.focused_index() {
            self.scroll.scroll_to_item(index);
        }
    }
    fn cancel(&mut self, cx: &mut Context<Self>) {
        self.finish(Choice::Cancel, cx);
    }
    fn row_meta(&self, item: &Item, cx: &gpui::App) -> (SharedString, bool) {
        let id = item.profile_id.as_str();
        // Its service has it as failed meanwhile, which is no failure.
        if super::workspace_profiles::being_removed(id, cx).is_some() {
            return ("Removing…".into(), false);
        }
        if self.selection.pending() == Some(id) {
            return ("Connecting…".into(), false);
        }
        if self
            .selection_error
            .as_ref()
            .is_some_and(|(failed, _)| failed == id)
        {
            return ("Didn't start".into(), true);
        }
        match item.state {
            State::Failed => ("Didn't finish".into(), true),
            // A ready profile is its name alone; a locked one's pill says it.
            State::Ready | State::Locked => ("".into(), false),
        }
    }
}

/// Whose accounts a profile's agents use, in plain words, or nothing when
/// the service doesn't say.
pub(super) fn whose_accounts(accounts: Accounts) -> Option<&'static str> {
    match accounts {
        Accounts::MachineUser => Some("Uses your accounts"),
        Accounts::Own => Some("Uses its own accounts"),
        Accounts::Unknown => None,
    }
}

/// `program` is the Agent Interface Core that said it is `version`.
pub(super) fn core_too_old(version: impl std::fmt::Display, program: &std::path::Path) -> String {
    let minimum = agent_interface_roster::profiles::MINIMUM_CORE;
    // By its whole path: a terminal may find another one by name, or none.
    let program = program.to_str().and_then(super::profile_management::quote);
    let program = program.as_deref().unwrap_or("agent-interface");
    format!(
        "This computer\u{2019}s Agent Interface Core is version {version}. This app needs \
         {minimum} or newer. Run `{program} upgrade`, then try again."
    )
}

pub(super) fn message(error: &Error) -> SharedString {
    use agent_interface_roster::profiles::{Error as ProfileError, MINIMUM_CORE};
    let text = match error {
        Error::Profile(ProfileError::Outdated(running)) => {
            return format!(
                "This profile\u{2019}s Agent Interface Core is version {running}. This app needs \
                 {MINIMUM_CORE} or newer. Run `agent-interface upgrade`, then try again."
            )
            .into();
        }
        Error::Profile(ProfileError::VersionUnknown) => {
            "This profile\u{2019}s Agent Interface Core didn\u{2019}t report a version this app can \
             read. Run `agent-interface upgrade`, then try again."
        }
        Error::CommandFailed => "Profile discovery was refused or failed.",
        Error::NotRunning => "Agent Interface Core isn\u{2019}t running on this computer.",
        Error::TimedOut => "Profile discovery timed out. Try again.",
        Error::Cancelled => "Profile selection was cancelled.",
        Error::Profile(ProfileError::NotReady) => "This profile is not ready to connect.",
        Error::Profile(ProfileError::BindingMismatch | ProfileError::BindingRequired) => {
            "The profile identity changed or its binding was refused. Refresh and try again."
        }
        Error::Profile(error @ (ProfileError::HomeMoving { .. } | ProfileError::HomeMoved)) => {
            error.home_unread().unwrap_or_default()
        }
        Error::Profile(ProfileError::Unsupported) => {
            "The app cannot read this profile’s protocol version or state."
        }
        Error::Profile(
            ProfileError::Unavailable
            | ProfileError::Refused(_)
            | ProfileError::RegistrationChanged,
        ) => "The profile could not be reached or authenticated.",
        Error::Unavailable => "The profile discovery command is unavailable.",
        Error::Invalid | Error::TooLarge | Error::Profile(ProfileError::Invalid) => {
            "The provider returned invalid profile information."
        }
    };
    text.into()
}

/// A row of the picker, drawn as a menu's: no fill of its own on the
/// lifted menu, the wash under the pointer. One that is not `ready` does not
/// answer the pointer, as [`ui::menu_item_if`].
fn menu_row(ready: bool, id: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    let t = tokens();
    ui::text(
        div()
            .id(id.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .h(px(t.size.menu_row))
            .px(px(t.space.s8))
            .rounded(px(t.radius.menu_item))
            .overflow_hidden()
            .whitespace_nowrap()
            .when(ready, |el| el.cursor_pointer())
            .when(!ready, |el| el.cursor_default())
            .hover(|el| if ready { el.bg(ui::wash(true)) } else { el }),
        &t.text.row,
    )
}

impl Render for ProfilePicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        if let Some(card) = self.locked_card(window, cx) {
            return ui::menu()
                .w(px(t.size.profile_popover))
                .track_focus(&self.focus)
                .on_key_down(
                    cx.listener(|picker, event: &gpui::KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            picker.let_go(cx);
                            window.focus(&picker.focus_handle(cx), cx);
                            cx.stop_propagation();
                        }
                    }),
                )
                .child(div().p(px(t.space.s10)).child(card));
        }
        let empty = self.name.read(cx).value().is_empty();
        let field = div()
            .relative()
            .px(px(t.space.s6))
            .pb(px(t.space.s8))
            .child(self.name.clone())
            .when(empty, |el| {
                el.child(
                    ui::text(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(t.space.s6 * 2.0 + t.size.hairline))
                            .h(px(t.size.jump_field))
                            .flex()
                            .items_center()
                            .text_color(c.faint),
                        &t.text.body,
                    )
                    .child("Workspace name"),
                )
            });
        let mut menu = ui::menu()
            .w(px(t.size.profile_popover))
            .track_focus(&self.focus)
            .capture_key_down(
                cx.listener(|picker, event: &gpui::KeyDownEvent, window, cx| {
                    let keys = &event.keystroke;
                    if keys.modifiers.platform
                        || keys.modifiers.control
                        || keys.modifiers.alt
                        || picker.name.read(cx).composing()
                    {
                        return;
                    }
                    match keys.key.as_str() {
                        "escape" => picker.cancel(cx),
                        "up" => picker.step(-1),
                        "down" => picker.step(1),
                        "enter" if super::held::is_held(event) => {
                            cx.stop_propagation();
                            return;
                        }
                        "enter" => picker.confirm(window, cx),
                        _ => return,
                    }
                    picker.reveal_focus();
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            // A new workspace starts at its name; another's profile says
            // whose it is.
            .map(|menu| match &self.change {
                Some(name) => menu.child(
                    ui::text(
                        div()
                            .px(px(t.space.s10))
                            .pt(px(t.space.s8))
                            .pb(px(t.space.s6)),
                        &t.text.row_selected,
                    )
                    .child(format!("Profile for {name}")),
                ),
                None => menu.child(field),
            });
        if let Some(error) = self.catalog.error {
            return menu.child(
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap(px(t.space.s8))
                    .px(px(t.space.s10))
                    .pb(px(t.space.s10))
                    .child(
                        ui::text(div().text_color(c.text_2), &t.text.status).child(
                            if self.change.is_some() {
                                "Profiles aren't available right now."
                            } else {
                                "Profiles aren't available right now. This workspace can still run terminals."
                            },
                        ),
                    )
                    .child(ui::text(div().text_color(c.muted), &t.text.meta).child(message(&error)))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(t.space.s8))
                            .when(error == Error::NotRunning, |row| {
                                row.child(
                                    ui::button(
                                        "profiles-set-up-core",
                                        "Set up Agent Interface Core",
                                        ui::Button::Secondary,
                                    )
                                    .debug_selector(|| "profiles-set-up-core".into())
                                    .on_click(cx.listener(
                                        |picker, _, _, cx| {
                                            let name = picker.typed(cx);
                                            picker.finish(Choice::SetUpCore { name }, cx)
                                        },
                                    )),
                                )
                            })
                            .child(
                                ui::button("profiles-refresh", "Check again", ui::Button::Secondary)
                                    .debug_selector(|| "profiles-refresh".into())
                                    .on_click(cx.listener(|picker, _, _, cx| picker.refresh(cx))),
                            ),
                    ),
            );
        }
        let mut rows = div()
            .id("profile-rows")
            .flex()
            .flex_col()
            .max_h(px(t.size.menu_row * 8.0))
            .scrolls_y()
            .track_scroll(&self.scroll);
        if self.catalog.loading {
            rows = rows.child(
                ui::text(
                    div()
                        .px(px(t.space.s8))
                        .h(px(t.size.menu_row))
                        .flex()
                        .items_center()
                        .text_color(c.muted),
                    &t.text.meta,
                )
                .child("Loading profiles…"),
            );
        }
        for item in &self.catalog.items {
            let id = item.profile_id.clone();
            let locked = item.state == State::Locked;
            let (meta, attention) = self.row_meta(item, cx);
            let selected = !self.on_new && self.catalog.focused.as_deref() == Some(id.as_str());
            let key = SharedString::from(format!("profile-{id}"));
            // The keys' row is checked, as a menu's current choice.
            let check = ui::tick(t.size.menu_icon);
            rows = rows.child(
                menu_row(choosable(item), key)
                    .when(item.state == State::Failed, |row| row.opacity(0.65))
                    .child(ui::profile_mark(&item.display_name, t.size.icon_large))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(c.text)
                            .child(item.display_name.clone()),
                    )
                    .when(attention, |row| row.child(ui::step_dot(ui::Step::Waits)))
                    .when(locked, |row| row.child(ui::pill("Locked")))
                    .when(!meta.is_empty(), |row| {
                        row.child(
                            ui::text(
                                div().flex_shrink_0().text_color(if attention {
                                    c.attention_text
                                } else {
                                    c.muted
                                }),
                                &t.text.meta,
                            )
                            .child(meta),
                        )
                    })
                    .when(selected, |row| row.child(check))
                    .on_click(
                        cx.listener(move |picker, _, window, cx| picker.pick(&id, window, cx)),
                    ),
            );
        }
        menu = menu.child(ui::menu_heading("PROFILE")).child(rows);
        if let Some((_, error)) = &self.selection_error {
            menu = menu.child(
                ui::text(
                    div()
                        .px(px(t.space.s10))
                        .py(px(t.space.s4))
                        .text_color(c.attention_text),
                    &t.text.meta,
                )
                .child(message(error)),
            );
        }
        if self.change.is_some() {
            return menu;
        }
        menu.child(ui::menu_rule()).child(
            menu_row(true, "profiles-new")
                // With the keys on it, the wash, as under the pointer.
                .when(self.on_new, |row| row.bg(ui::wash(true)))
                .text_color(c.text_2)
                .child(
                    div()
                        .w(px(t.size.icon_large))
                        .flex()
                        .justify_center()
                        .child(ui::icon("plus", t.size.menu_icon, c.muted)),
                )
                .child(div().flex_1().child("New profile…"))
                // One more profile needs Pro: said on the row, which works
                // as ever.
                .children(
                    (!self.catalog.items.is_empty() && pro::one_profile(cx))
                        .then(|| pro::tag(cx))
                        .flatten(),
                )
                .on_click(cx.listener(|picker, _, _, cx| picker.new_profile(cx))),
        )
    }
}

#[cfg(test)]
mod tests {
    mod held_enter;

    use super::*;
    fn item(id: &str, state: State) -> Item {
        Item {
            profile_id: id.into(),
            display_name: "same label".into(),
            state,
            reason: None,
            failure: None,
            accounts: Default::default(),
            home: None,
            unused: false,
            in_the_way: Vec::new(),
            signed_in: Vec::new(),
        }
    }
    #[test]
    fn refresh_invalidates_stale_rows_results_and_readiness_without_using_labels() {
        let mut catalog = Catalog::default();
        let first = catalog.begin();
        assert!(catalog.complete(
            &first,
            Ok(vec![item("a", State::Ready), item("b", State::Failed)])
        ));
        assert!(catalog.can_choose("a"));
        assert_eq!(catalog.focused.as_deref(), Some("a"));
        catalog.navigate(1);
        assert_eq!(catalog.focused.as_deref(), Some("a"));
        assert!(!catalog.can_choose("b"));
        assert!(!catalog.can_choose("same label"));
        let next = catalog.begin();
        assert!(!first.load(Ordering::Acquire));
        assert!(!catalog.can_choose("a"));
        assert!(catalog.focused.is_none());
        assert!(!catalog.complete(&first, Ok(vec![item("a", State::Ready)])));
        assert!(catalog.complete(&next, Err(Error::CommandFailed)));
        assert!(catalog.items.is_empty());
        assert!(!catalog.can_choose("a"));
        let fresh = catalog.begin();
        assert!(catalog.complete(
            &fresh,
            Ok(vec![item("a", State::Failed), item("b", State::Ready)])
        ));
        assert!(!catalog.can_choose("a"));
        assert!(catalog.can_choose("b"));
        assert_eq!(catalog.focused_index(), Some(1));
        let large = catalog.begin();
        let mut items = (0..40)
            .map(|index| item(&format!("p-{index}"), State::Ready))
            .collect::<Vec<_>>();
        items[20].state = State::Failed;
        assert!(catalog.complete(&large, Ok(items)));
        for _ in 0..20 {
            catalog.navigate(1);
        }
        assert_eq!(catalog.focused.as_deref(), Some("p-21"));
        assert_eq!(catalog.focused_index(), Some(21));
        drop(catalog);
        assert!(!fresh.load(Ordering::Acquire));
        assert!(!large.load(Ordering::Acquire));
    }

    #[gpui::test]
    fn a_profile_being_removed_is_not_shown_as_failed(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let client = fake_cli(dir.path(), None, None);
        let (picker, cx) =
            cx.add_window_view(|window, cx| ProfilePicker::new(client, None, window, cx));
        let stopped = item("a", State::Failed);
        let meta = picker.read_with(cx, |view, cx| view.row_meta(&stopped, cx));
        assert_eq!(meta, ("Didn't finish".into(), true));
        cx.update(|_, cx| crate::desktop::workspace_profiles::removal_began("a", "A", cx));
        let meta = picker.read_with(cx, |view, cx| view.row_meta(&stopped, cx));
        assert_eq!(meta, ("Removing…".into(), false));
    }

    fn serving_entry(
        label: &str,
        socket: &std::path::Path,
        tmux_socket: &std::path::Path,
    ) -> serde_json::Value {
        serde_json::json!({
            "state": "serving",
            "protocol_version": 2,
            "core_version": agent_interface_roster::profiles::MINIMUM_CORE.to_string(),
            "profile_id": format!("profile-{label}"),
            "display_name": label,
            "instance_id": format!("instance-{label}"),
            "machine": {"id": format!("machine-{label}"), "name": "laptop"},
            "home": true,
            "socket": socket,
            "tmux_socket": tmux_socket,
            "credential_reference": {"type": "socket"},
            "accounts": "own",
        })
    }

    fn fake_cli(
        dir: &std::path::Path,
        list_output: Option<&serde_json::Value>,
        show_output: Option<&serde_json::Value>,
    ) -> Client {
        let list_file = dir.join("list.json");
        if let Some(list) = list_output {
            std::fs::write(&list_file, list.to_string()).unwrap();
        }
        let show_file = dir.join("show.json");
        if let Some(show) = show_output {
            std::fs::write(&show_file, show.to_string()).unwrap();
        }
        let script = r#"#!/bin/sh
if [ "$1" = "profiles" ] && [ "$2" = "list" ]; then
    if [ -f "$LIST_FILE" ]; then
        /bin/cat "$LIST_FILE"
        exit 0
    fi
    exit 1
fi
if [ "$1" = "profiles" ] && [ "$2" = "show" ]; then
    if [ -f "$SHOW_FILE" ]; then
        /bin/cat "$SHOW_FILE"
        exit 0
    fi
    exit 1
fi
exit 2
"#;
        let executable = crate::desktop::tests::write_test_script(dir, "agent-interface", script);
        Client::for_test(
            executable,
            dir.to_path_buf(),
            vec![
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("LIST_FILE".into(), list_file.into_os_string()),
                ("SHOW_FILE".into(), show_file.into_os_string()),
            ],
        )
    }

    #[gpui::test]
    fn stepping_onto_new_profile_row_and_confirming_emits_new_profile_with_typed_name(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("unused.sock");
        let tmux = dir.path().join("tmux.sock");
        let list = serde_json::json!({
            "profiles": [
                serving_entry("one", &sock, &tmux),
                serving_entry("two", &sock, &tmux),
            ]
        });
        let client = fake_cli(dir.path(), Some(&list), None);

        let (picker, cx) =
            cx.add_window_view(|window, cx| ProfilePicker::new(client, None, window, cx));
        let choices = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let recorded = choices.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&picker, move |_, choice: &Choice, _| {
                let label = match choice {
                    Choice::NewProfile { name } => format!("new:{name}"),
                    Choice::Selected { name, .. } => format!("selected:{name}"),
                    Choice::Plain { name } => format!("plain:{name}"),
                    Choice::SetUpCore { name } => format!("set up core:{name}"),
                    Choice::Cancel => "cancel".into(),
                };
                recorded.borrow_mut().push(label);
            })
        });
        picker.update_in(cx, |view, window, cx| {
            let handle = view.focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        // Step past the last ready profile onto "New profile", then back up and down again.
        cx.simulate_keystrokes("down down");
        cx.refresh().unwrap();
        cx.run_until_parked();
        picker.read_with(cx, |view, _| assert!(view.on_new));

        cx.simulate_keystrokes("up");
        cx.refresh().unwrap();
        cx.run_until_parked();
        picker.read_with(cx, |view, _| {
            assert!(!view.on_new);
            assert_eq!(view.catalog.focused.as_deref(), Some("profile-two"));
        });

        cx.simulate_input("Alpha");
        cx.simulate_keystrokes("down enter");
        cx.refresh().unwrap();
        cx.run_until_parked();

        picker.read_with(cx, |view, _| assert!(view.closed));
        assert_eq!(*choices.borrow(), vec!["new:Alpha".to_owned()]);
    }

    #[gpui::test]
    fn selecting_a_ready_profile_verifies_socket_and_emits_selected_choice(
        cx: &mut gpui::TestAppContext,
    ) {
        let server = crate::desktop::tests::FakeCore::start("picker");
        let expected_identity = server.connection().identity().clone();
        let tmux = server.connection().tmux_socket().to_path_buf();
        let api_sock = tmux.parent().unwrap().join("api.sock");
        let entry = serving_entry("picker", &api_sock, &tmux);
        let dir = tempfile::tempdir().unwrap();
        let client = fake_cli(
            dir.path(),
            Some(&serde_json::json!({"profiles": [entry]})),
            Some(&entry),
        );

        let (picker, cx) =
            cx.add_window_view(|window, cx| ProfilePicker::new(client, None, window, cx));
        let picked: std::rc::Rc<
            std::cell::RefCell<Option<(agent_interface_roster::profiles::Identity, String)>>,
        > = std::rc::Rc::new(std::cell::RefCell::new(None));
        let recorded = picked.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&picker, move |_, choice: &Choice, _| {
                if let Choice::Selected { selected, name } = choice {
                    *recorded.borrow_mut() =
                        Some((selected.connection().identity().clone(), name.clone()));
                }
            })
        });
        picker.update_in(cx, |view, window, cx| {
            let handle = view.focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        cx.simulate_input("Ship");
        cx.simulate_keystrokes("enter");
        cx.refresh().unwrap();
        cx.run_until_parked();

        picker.read_with(cx, |view, _| assert!(view.closed));
        assert_eq!(*picked.borrow(), Some((expected_identity, "Ship".into())));
    }

    #[gpui::test]
    fn a_locked_profile_shows_its_card_and_opens_once_pro_is_back(cx: &mut gpui::TestAppContext) {
        let server = crate::desktop::tests::FakeCore::start("picker");
        let tmux = server.connection().tmux_socket().to_path_buf();
        let api_sock = tmux.parent().unwrap().join("api.sock");
        let main = serving_entry("main", &dir_sock(&tmux), &tmux);
        let served = serving_entry("picker", &api_sock, &tmux);
        let locked = serde_json::json!({"state": "inactive", "profile_id": "profile-picker",
            "display_name": "Client work", "code": "pro_required", "reason": "Needs Pro"});
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        // Pro ended until the browser sign-in completes on its first poll;
        // then the locked profile is served again.
        let ended = r#"{"plan":"pro","state":"expired","expires_at":"2026-12-03T00:00:00Z","limits":{"profiles":1,"machines":1,"connections":false},"main_profile":"profile-main","lapsed":{"locked_profiles":1}}"#;
        let pro = r#"{"plan":"pro","state":"active","limits":{"profiles":null,"machines":null,"connections":true}}"#;
        std::fs::write(root.join("pro-ended.json"), ended).unwrap();
        std::fs::write(
            root.join("pro-done.json"),
            format!(r#"{{"login_id":"l1","state":"completed","status":{pro},"error":null}}"#),
        )
        .unwrap();
        std::fs::write(root.join("pro-on.json"), pro).unwrap();
        // The first read was made before Pro ended.
        std::fs::write(root.join("stale"), "").unwrap();
        let list = |entries: &[&serde_json::Value]| serde_json::json!({ "profiles": entries });
        std::fs::write(
            root.join("before.json"),
            list(&[&main, &locked]).to_string(),
        )
        .unwrap();
        std::fs::write(root.join("after.json"), list(&[&main, &served]).to_string()).unwrap();
        std::fs::write(root.join("show.json"), served.to_string()).unwrap();
        let script = r#"#!/bin/sh
case "$1 $2 $3" in
    "pro status --json")
        if [ -f "$ROOT/stale" ]; then /bin/rm "$ROOT/stale"; /bin/cat "$ROOT/pro-on.json"; exit 0; fi
        if [ -f "$ROOT/signed-in" ]; then /bin/cat "$ROOT/pro-on.json"; else /bin/cat "$ROOT/pro-ended.json"; fi
        exit 0 ;;
    "pro login start") printf '{"login_id":"l1","authorize_url":"https://example.com/in"}\n'; exit 0 ;;
    "pro login status") : > "$ROOT/signed-in"; /bin/cat "$ROOT/pro-done.json"; exit 0 ;;
esac
if [ "$1" = "profiles" ] && [ "$2" = "list" ]; then
    if [ -f "$ROOT/signed-in" ]; then /bin/cat "$ROOT/after.json"; else /bin/cat "$ROOT/before.json"; fi
    exit 0
fi
if [ "$1" = "profiles" ] && [ "$2" = "show" ] && [ -f "$ROOT/signed-in" ]; then /bin/cat "$ROOT/show.json"; exit 0; fi
exit 2
"#;
        let executable = crate::desktop::tests::write_test_script(root, "agent-interface", script);
        let client = Client::for_test(
            executable,
            root.to_path_buf(),
            vec![
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("ROOT".into(), root.as_os_str().to_owned()),
            ],
        );

        let (picker, cx) = cx.add_window_view(|window, cx| {
            pro::use_session(client.clone(), cx);
            ProfilePicker::new(client, None, window, cx)
        });
        let picked = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
        let recorded = picked.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&picker, move |_, choice: &Choice, _| {
                if let Choice::Selected { selected, .. } = choice {
                    *recorded.borrow_mut() =
                        Some(selected.connection().identity().profile_id.clone());
                }
            })
        });
        picker.update_in(cx, |view, window, cx| {
            let handle = view.focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        // A plan read before Pro ended draws no card: the row says why it
        // is locked, and the plan is read again.
        cx.simulate_keystrokes("down enter");
        cx.refresh().unwrap();
        cx.run_until_parked();
        picker.read_with(cx, |view, cx| {
            assert!(!view.closed);
            assert!(view.locked.is_none());
            assert!(view.selection_error.is_some());
            assert!(!pro::read(cx).unwrap().is_pro());
        });

        // The locked row can be chosen: the popover becomes its card.
        cx.simulate_keystrokes("enter");
        cx.refresh().unwrap();
        cx.run_until_parked();
        picker.update_in(cx, |view, window, cx| {
            assert!(!view.closed);
            assert_eq!(view.locked.as_deref(), Some("profile-picker"));
            assert!(view.locked_card(window, cx).is_some());
        });

        // Renew Pro holds the profile and signs in; once Pro is back the
        // list is read again and the workspace opens in it.
        picker.update(cx, |view, cx| {
            let gate = pro::Gate::new(view.key(cx), Feature::InactiveProfile);
            pro::session(cx).update(cx, |s, cx| {
                s.hold(gate, cx);
                s.start(cx);
            });
        });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        cx.refresh().unwrap();
        cx.run_until_parked();
        picker.read_with(cx, |view, cx| {
            assert!(view.closed);
            assert!(pro::read(cx).unwrap().pending.is_none());
        });
        assert_eq!(picked.borrow().as_deref(), Some("profile-picker"));
    }

    fn dir_sock(tmux: &std::path::Path) -> std::path::PathBuf {
        tmux.parent().unwrap().join("main.sock")
    }

    #[gpui::test]
    fn failed_verification_surfaces_selection_error_without_closing(cx: &mut gpui::TestAppContext) {
        let server = crate::desktop::tests::FakeCore::start("mismatch");
        server.route(
            "GET",
            "/api/profile",
            crate::desktop::tests::FakeReply::ok(serde_json::json!({
                "protocol_version": 2,
                "profile_id": "profile-other",
                "instance_id": "instance-mismatch",
                "machine": {"id": "machine-mismatch", "name": "laptop"}
            })),
        );
        let tmux = server.connection().tmux_socket().to_path_buf();
        let api_sock = tmux.parent().unwrap().join("api.sock");
        let entry = serving_entry("mismatch", &api_sock, &tmux);
        let dir = tempfile::tempdir().unwrap();
        let client = fake_cli(
            dir.path(),
            Some(&serde_json::json!({"profiles": [entry]})),
            Some(&entry),
        );

        let (picker, cx) =
            cx.add_window_view(|window, cx| ProfilePicker::new(client, None, window, cx));
        let emitted = std::rc::Rc::new(std::cell::Cell::new(false));
        let flag = emitted.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&picker, move |_, _: &Choice, _| {
                flag.set(true);
            })
        });
        picker.update_in(cx, |view, window, cx| {
            let handle = view.focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        cx.simulate_keystrokes("enter");
        cx.refresh().unwrap();
        cx.run_until_parked();

        picker.read_with(cx, |view, _| {
            assert!(!view.closed);
            assert_eq!(
                view.selection_error,
                Some((
                    "profile-mismatch".into(),
                    Error::Profile(agent_interface_roster::profiles::Error::BindingMismatch),
                ))
            );
        });
        assert!(!emitted.get());
    }

    #[gpui::test]
    fn unavailable_profiles_emit_plain_workspace_only_when_name_is_non_empty(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let client = fake_cli(dir.path(), None, None);

        let (picker, cx) =
            cx.add_window_view(|window, cx| ProfilePicker::new(client, None, window, cx));
        let emitted = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let recorded = emitted.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&picker, move |_, choice: &Choice, _| {
                if let Choice::Plain { name } = choice {
                    recorded.borrow_mut().push(name.clone());
                }
            })
        });
        picker.update_in(cx, |view, window, cx| {
            let handle = view.focus_handle(cx);
            window.focus(&handle, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        picker.read_with(cx, |view, _| {
            assert_eq!(view.catalog.error, Some(Error::CommandFailed));
        });
        // Core answered and refused: its setup is no cure.
        assert!(cx.debug_bounds("profiles-refresh").is_some());
        assert!(cx.debug_bounds("profiles-set-up-core").is_none());

        // Empty name refuses Enter so no nameless plain workspace is created.
        cx.simulate_keystrokes("enter");
        cx.refresh().unwrap();
        cx.run_until_parked();
        picker.read_with(cx, |view, _| assert!(!view.closed));
        assert!(emitted.borrow().is_empty());

        cx.simulate_input("Local");
        cx.simulate_keystrokes("enter");
        cx.refresh().unwrap();
        cx.run_until_parked();

        picker.read_with(cx, |view, _| assert!(view.closed));
        assert_eq!(*emitted.borrow(), vec!["Local".to_owned()]);
    }
}
