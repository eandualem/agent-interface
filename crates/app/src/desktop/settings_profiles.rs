//! Settings › Profiles: every profile, and one profile's accounts and agents.
//! Sessions it opens show in the main window.
use super::{
    Browser, components as ui,
    design::{colors, tokens},
    name::NameField,
    pro,
    profile_management::{Back, Management, Open},
};
use crate::profiles::Client;
use agent_interface_roster::{
    pro::Feature,
    profiles::{Item, State},
};
use gpui::{
    AnyElement, App, Context, Entity, SharedString, Subscription, Window, div, prelude::*, px,
};

enum List {
    Loading,
    /// Agent Interface Core is not installed: no `agent-interface` command was found.
    Absent,
    Failed(SharedString),
    Ready(Vec<Item>),
}

#[derive(Clone, PartialEq)]
pub(super) struct Origin {
    window: Option<gpui::WindowHandle<Browser>>,
    directory: Option<std::path::PathBuf>,
}

impl Origin {
    pub fn capture(cx: &App) -> Self {
        let window = super::browser_window(cx);
        let directory = window.and_then(|w| w.read(cx).ok()?.directory.clone());
        Self { window, directory }
    }

    /// A command from Settings keeps the saved library. A command from a
    /// workspace switches to that window and starts a fresh Profiles page.
    pub fn retarget(&mut self, origin: Option<Self>) -> bool {
        if let Some(origin) = origin
            && *self != origin
        {
            *self = origin;
            return true;
        }
        false
    }

    fn browser(&self, cx: &App) -> Option<gpui::WindowHandle<Browser>> {
        self.window
            .into_iter()
            .chain(
                cx.windows()
                    .into_iter()
                    .filter_map(|w| w.downcast::<Browser>()),
            )
            .find(|w| w.read(cx).is_ok_and(|b| b.directory == self.directory))
    }
}

pub(super) struct Profiles {
    origin: Origin,
    /// Settings' own focus, given the keyboard back when a page goes back.
    settings: gpui::FocusHandle,
    client: Option<Client>,
    list: List,
    detail: Option<(Entity<Management>, Vec<Subscription>)>,
    /// What scrolls all of it, which is Settings'.
    scroll: gpui::ScrollHandle,
    join: Option<(Entity<super::profile_join::Pane>, [Subscription; 2])>,
    /// The Renew Pro card's code field and its word that Pro is back, made
    /// the first time the card shows.
    renew: Option<(Entity<NameField>, Subscription)>,
    /// Dropped by another Settings tab or the window closing, a held Renew
    /// Pro is let go; its sign-in goes on.
    _released: Subscription,
}

impl Profiles {
    pub fn new(origin: Origin, settings: gpui::FocusHandle, cx: &mut Context<Self>) -> Self {
        let mut page = Self {
            origin,
            settings,
            client: None,
            list: List::Loading,
            detail: None,
            scroll: gpui::ScrollHandle::new(),
            join: None,
            renew: None,
            _released: Self::released(cx),
        };
        cx.observe_global::<super::peer_inbox::Sources>(|_, cx| cx.notify())
            .detach();
        page.refresh(cx);
        page
    }

    #[cfg(test)]
    pub(super) fn new_with_client(
        origin: Origin,
        settings: gpui::FocusHandle,
        client: Client,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut page = Self {
            origin,
            settings,
            client: Some(client),
            list: List::Loading,
            detail: None,
            scroll: gpui::ScrollHandle::new(),
            join: None,
            renew: None,
            _released: Self::released(cx),
        };
        cx.observe_global::<super::peer_inbox::Sources>(|_, cx| cx.notify())
            .detach();
        page.refresh(cx);
        page
    }

    /// Shown in what scrolls by `scroll`.
    pub(super) fn in_scroll(mut self, scroll: gpui::ScrollHandle) -> Self {
        self.scroll = scroll;
        self
    }

    /// This page's held action in the app's Pro session: Renew Pro.
    fn key(cx: &Context<Self>) -> SharedString {
        format!("profiles:{}", cx.entity_id()).into()
    }

    fn released(cx: &mut Context<Self>) -> Subscription {
        let key = Self::key(cx);
        cx.on_release(move |_, cx| pro::drop_held(|held| held == key.as_ref(), cx))
    }

    #[cfg(test)]
    pub(super) fn profile_names(&self) -> Option<Vec<String>> {
        match &self.list {
            List::Ready(items) => Some(items.iter().map(|i| i.display_name.clone()).collect()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn start_join_for_test(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.join(window, cx);
    }

    /// Open the page of a profile as its row does, or Saved requests as its
    /// button does.
    #[cfg(test)]
    pub(super) fn open_for_test(
        &mut self,
        profile: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Management> {
        self.open(profile, window, cx);
        self.detail.as_ref().unwrap().0.clone()
    }

    /// Open the profile `id`, as its row does.
    #[cfg(test)]
    pub(super) fn open_profile_for_test(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Management> {
        self.open(Some(id), window, cx);
        self.detail.as_ref().unwrap().0.clone()
    }

    #[cfg(test)]
    pub(super) fn join_pane(&self) -> Option<Entity<super::profile_join::Pane>> {
        self.join.as_ref().map(|(pane, _)| pane.clone())
    }

    #[cfg(test)]
    pub(super) fn with_detail_for_test(
        settings: gpui::FocusHandle,
        detail: Entity<Management>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            origin: Origin {
                window: None,
                directory: None,
            },
            settings,
            client: None,
            list: List::Ready(Vec::new()),
            detail: Some((detail, Vec::new())),
            scroll: gpui::ScrollHandle::new(),
            join: None,
            renew: None,
            _released: Self::released(cx),
        }
    }

    #[cfg(test)]
    pub(super) fn has_detail_for_test(&self, detail: &Entity<Management>) -> bool {
        self.detail
            .as_ref()
            .is_some_and(|(pane, _)| pane.entity_id() == detail.entity_id())
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.list = List::Loading;
        let client = self.client.clone();
        let work = cx.background_executor().spawn(async move {
            let client = client.or_else(super::onboarding::probe::profile_client)?;
            let items = client
                .list(&|| true)
                .map_err(|error| super::profile_picker::message(&error));
            Some((client, items))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |page, cx| {
                page.list = match result {
                    None => List::Absent,
                    Some((client, items)) => {
                        page.client = Some(client);
                        match items {
                            Ok(items) => List::Ready(items),
                            Err(message) => List::Failed(message),
                        }
                    }
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// After Pro ended, the one card at the top with Renew Pro; while its
    /// sign-in runs, the same card. Once Pro is back the list is read again,
    /// and the locked profiles ask to be signed in again.
    fn renew_card(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let key = Self::key(cx);
        let ended = pro::without(cx).is_some_and(|(phase, _)| phase == pro::Phase::Ended);
        let held = pro::read(cx).is_some_and(|s| s.holds(&key));
        if !ended && !held {
            return None;
        }
        if self.renew.is_none() {
            let field = pro::code_field(window, cx);
            let (mine, session) = (key.clone(), pro::session(cx));
            let back = cx.subscribe(&session, move |page, session, pro::Resume(held), cx| {
                if *held == mine {
                    session.update(cx, |s, cx| s.release(cx));
                    page.refresh(cx);
                }
            });
            self.renew = Some((field, back));
        }
        let gate = pro::Gate::new(key, Feature::SecondProfile).holding(
            "Your locked profiles come back as soon as you are signed in.",
            "Reading your profiles again\u{2026}",
            "Your locked profiles are kept, and nothing in them was deleted.",
            ("Your locked profiles are back.", "Show profiles"),
        );
        // One click away, as after a sign-in cancelled here and finished in
        // the browser: Show profiles reads the list again.
        let page = cx.entity().downgrade();
        let actions = pro::Actions {
            resume: Some(std::rc::Rc::new(move |_, cx| {
                pro::session(cx).update(cx, |s, cx| s.release(cx));
                let _ = page.update(cx, |page, cx| page.refresh(cx));
            })),
            ..Default::default()
        };
        let (field, _) = self.renew.as_ref()?;
        pro::card(&gate, field, &actions, window, cx)
    }

    /// Join a profile another machine is home to.
    fn join(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let joining = client.clone();
        let library = self.origin.directory.clone();
        let pane = cx.new(|cx| {
            let mut pane = super::profile_join::Pane::new(joining, cx);
            pane.library = library;
            pane
        });
        window.focus(&pane.read(cx).focus.clone(), cx);
        let back = cx.subscribe_in(&pane, window, |page, _, _: &Back, window, cx| {
            page.join = None;
            window.focus(&page.settings, cx);
            page.refresh(cx);
        });
        let directory = self.origin.directory.clone();
        let open = cx.subscribe(
            &pane,
            move |_, _, open: &super::profile_join::OpenWorkspace, cx| {
                let (profile, name) = (open.0.clone(), open.1.clone());
                let client = client.clone();
                in_browser(directory.clone(), cx, move |b, window, cx| {
                    b.use_profile_client(client);
                    b.open_joined_workspace(&profile, &name, window, cx)
                });
            },
        );
        self.join = Some((pane, [back, open]));
        cx.notify();
    }

    fn open(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let directory = self.origin.directory.clone();
        let scroll = self.scroll.clone();
        let pane =
            cx.new(|cx| Management::new(client, directory.clone(), id, cx).in_scroll(scroll));
        window.focus(&pane.read(cx).focus.clone(), cx);
        let back = cx.subscribe_in(&pane, window, |page, _, _: &Back, window, cx| {
            page.detail = None;
            window.focus(&page.settings, cx);
            page.refresh(cx);
        });
        let location = directory.clone();
        let connections = cx.subscribe(
            &pane,
            move |_, _, open: &super::profile_management::ShowConnections, cx| {
                let (profile, name) = (open.0.clone(), open.1.clone());
                in_browser(location.clone(), cx, move |b, window, cx| {
                    b.open_profile_connections(&profile, &name, window, cx)
                });
            },
        );
        let location = directory.clone();
        let usage = cx.subscribe(
            &pane,
            move |_, _, open: &super::profile_management::ShowUsage, cx| {
                let (profile, name, tab) = (open.0.clone(), open.1.clone(), open.2);
                in_browser(location.clone(), cx, move |b, window, cx| {
                    b.open_profile_usage(&profile, &name, tab, window, cx)
                });
            },
        );
        let location = directory.clone();
        let orchestrator = cx.subscribe(
            &pane,
            move |page, _, start: &super::profile_management::StartOrchestrator, cx| {
                let (profile, client) = (start.0.clone(), page.client.clone());
                in_browser(location.clone(), cx, move |b, window, cx| {
                    if let Some(client) = client {
                        b.use_profile_client(client);
                    }
                    window.activate_window();
                    b.open_orchestrator(&profile, window, cx)
                });
            },
        );
        let asked = window.window_handle().downcast::<Browser>();
        let open = cx.subscribe(&pane, move |page, _, open: &Open, cx| {
            let (open, client, directory) = (open.clone(), page.client.clone(), directory.clone());
            cx.defer(move |cx| show_in_browser(open, asked, client, directory, cx));
        });
        self.detail = Some((pane, vec![back, open, connections, usage, orchestrator]));
        cx.notify();
    }

    /// Whether a change sent from an open profile's section has not been
    /// answered yet.
    pub fn saving(&self, cx: &App) -> bool {
        self.detail
            .as_ref()
            .is_some_and(|(pane, _)| pane.read(cx).saving(cx))
    }

    /// Whether closing the page would give up a join, miss how a removal ends,
    /// or drop a form or setup under way.
    pub fn under_way(&self, cx: &App) -> bool {
        self.join
            .as_ref()
            .is_some_and(|(pane, _)| pane.read(cx).under_way())
            || self
                .detail
                .as_ref()
                .is_some_and(|(pane, _)| pane.read(cx).under_way(cx))
    }

    pub fn leave(&mut self, cx: &mut Context<Self>) {
        if let Some((pane, _)) = self.detail.take() {
            pane.update(cx, |p, _| p.leave());
        }
    }
}

/// Leave Settings for the window whose library is `directory`, the one
/// Settings is over first, and do `then` there.
fn in_browser(
    directory: Option<std::path::PathBuf>,
    cx: &mut App,
    then: impl FnOnce(&mut Browser, &mut Window, &mut Context<Browser>) + 'static,
) {
    cx.defer(move |cx| {
        let current = super::browser_window(cx);
        if let Some(w) = current
            .into_iter()
            .chain(
                cx.windows()
                    .into_iter()
                    .filter_map(|w| w.downcast::<Browser>()),
            )
            .find(|w| w.read(cx).is_ok_and(|b| b.directory == directory))
        {
            let _ = w.update(cx, |b, window, cx| {
                if b.leave_settings(cx) {
                    then(b, window, cx)
                }
            });
        }
    });
}

/// Open in the window whose library recorded the setup, the one Settings
/// `asked` from first, else in the usual one. Setup asks by itself once its
/// agent is up: a window other than the one that asked comes to the front only
/// while the person is in that one.
fn show_in_browser(
    open: Open,
    asked: Option<gpui::WindowHandle<Browser>>,
    client: Option<Client>,
    directory: Option<std::path::PathBuf>,
    cx: &mut App,
) {
    let uses = |window: &gpui::WindowHandle<Browser>, cx: &App| {
        window.read(cx).is_ok_and(|b| b.directory == directory)
    };
    let usual = super::browser_window(cx);
    let handle = asked
        .into_iter()
        .chain(usual)
        .chain(
            cx.windows()
                .into_iter()
                .filter_map(|window| window.downcast::<Browser>()),
        )
        .find(|window| uses(window, cx))
        .or(usual);
    if let Some(handle) = handle {
        let forward =
            asked.is_some_and(|asked| asked != handle && asked.is_active(cx) == Some(true));
        let _ = handle.update(cx, |browser, window, cx| {
            if forward {
                window.activate_window();
            }
            if let Some(client) = client {
                browser.use_profile_client(client);
            }
            // What opens is in the window, under Settings: unsaved theme
            // edits keep Settings open, asking, and nothing opens.
            if browser.leave_settings(cx) {
                browser.open_from_setup(open, None, None, window, cx);
            }
        });
    }
}

fn start_core_setup(origin: &Origin, cx: &mut App) {
    if let Some(handle) = origin.browser(cx) {
        let _ = handle.update(cx, |browser, window, cx| {
            window.activate_window();
            if browser.leave_settings(cx) {
                browser.start_core_recovery(window, cx);
            }
        });
    }
}

fn new_profile(origin: &Origin, client: Option<Client>, cx: &mut App) {
    if let Some(handle) = origin.browser(cx) {
        let _ = handle.update(cx, |browser, window, cx| {
            if let Some(client) = client {
                browser.use_profile_client(client);
            }
            window.activate_window();
            if browser.leave_settings(cx) {
                browser.open_profile_flow(String::new(), window, cx);
            }
        });
    }
}

impl Render for Profiles {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some((pane, _)) = &self.detail {
            return div().size_full().child(pane.clone()).into_any_element();
        }
        if let Some((pane, _)) = &self.join {
            return div().size_full().child(pane.clone()).into_any_element();
        }
        let (t, c) = (tokens(), colors());
        let renew = matches!(self.list, List::Ready(_))
            .then(|| self.renew_card(window, cx))
            .flatten();
        let mut page = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            // Settings' header names the page.
            .child(
                ui::text(div().text_color(c.muted), &t.text.status)
                    .child("Each one keeps its own agents, skills and policies."),
            )
            .children(renew.map(|card| div().pb(px(t.space.s8)).child(card)));
        match &self.list {
            List::Loading => page = page.child(ui::group_note("Loading profiles…")),
            List::Absent => {
                page = page.child(ui::group_note(
                    "Agent Interface Core is not installed, so there are no profiles.",
                ))
            }
            // Joining starts the profile's service itself, so it is offered
            // even when the list could not be read; Set up Agent Interface Core
            // runs Core's own initialization for fresh or upgraded installs.
            List::Failed(message) => {
                page = page.child(ui::group_note(message.clone())).child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(t.space.s8))
                        .when(self.client.is_some(), |row| {
                            row.child(
                                ui::button(
                                    "settings-setup-core",
                                    "Set up Agent Interface Core",
                                    ui::Button::Secondary,
                                )
                                .on_click(cx.listener(
                                    |page, _, _, cx| {
                                        let origin = page.origin.clone();
                                        cx.defer(move |cx| start_core_setup(&origin, cx));
                                    },
                                )),
                            )
                        })
                        .child(
                            ui::button("profiles-retry", "Check again", ui::Button::Quiet)
                                .on_click(cx.listener(|page, _, _, cx| page.refresh(cx))),
                        )
                        .child(
                            ui::button(
                                "settings-join-profile",
                                "Join a profile",
                                ui::Button::Quiet,
                            )
                            .on_click(cx.listener(|page, _, window, cx| page.join(window, cx))),
                        ),
                )
            }
            List::Ready(items) => {
                let mut card = ui::group_card();
                for (index, item) in items.iter().enumerate() {
                    let id = item.profile_id.clone();
                    let state: SharedString = match item.state {
                        State::Ready | State::Locked => "".into(),
                        State::Failed => "Didn't finish".into(),
                    };
                    card = card.child(
                        ui::group_row(
                            SharedString::from(format!("settings-profile-{id}")),
                            index == 0,
                            Some(
                                ui::profile_mark(&item.display_name, t.size.profile_mark)
                                    .into_any_element(),
                            ),
                            item.display_name.clone(),
                            // A locked profile's last Connections news is stale.
                            match (item.state != State::Locked)
                                .then(|| super::peer_inbox::attention(&id, cx))
                                .flatten()
                            {
                                Some(label) => div()
                                    .flex()
                                    .items_center()
                                    .gap(px(t.space.s4))
                                    .text_color(c.attention_text)
                                    .child(ui::dot(c.attention))
                                    .child(label),
                                // Its state, not the instruction again:
                                // the card at the top says what to do.
                                None if item.state == State::Locked => div()
                                    .flex()
                                    .items_center()
                                    .gap(px(t.space.s8))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child("Signed out"),
                                    )
                                    .child(ui::pill("Locked")),
                                None => div().text_color(c.muted).child(state),
                            },
                        )
                        .on_click(cx.listener(
                            move |page, _, window, cx| page.open(Some(id.clone()), window, cx),
                        )),
                    );
                }
                if !items.is_empty() {
                    page = page.child(card);
                }
                page = page.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(t.space.s8))
                        .pt(px(t.space.s8))
                        .when(items.is_empty() && self.client.is_some(), |row| {
                            row.child(
                                ui::button(
                                    "settings-setup-core",
                                    "Set up Agent Interface Core",
                                    ui::Button::Secondary,
                                )
                                .on_click(cx.listener(
                                    |page, _, _, cx| {
                                        let origin = page.origin.clone();
                                        cx.defer(move |cx| start_core_setup(&origin, cx));
                                    },
                                )),
                            )
                        })
                        .child(
                            ui::button("settings-new-profile", "New profile", ui::Button::Quiet)
                                // One more profile needs Pro: said on the
                                // button, which works as ever.
                                .children(
                                    (!items.is_empty() && pro::one_profile(cx))
                                        .then(|| pro::tag(cx))
                                        .flatten(),
                                )
                                .on_click(cx.listener(|page, _, _, cx| {
                                    let client = page.client.clone();
                                    let origin = page.origin.clone();
                                    cx.defer(move |cx| new_profile(&origin, client, cx));
                                })),
                        )
                        .child(
                            ui::button(
                                "settings-join-profile",
                                "Join a profile",
                                ui::Button::Quiet,
                            )
                            .on_click(cx.listener(|page, _, window, cx| page.join(window, cx))),
                        ),
                );
            }
        }
        page = page.child(
            div().flex().child(
                ui::button(
                    "settings-profile-requests",
                    "Saved requests",
                    ui::Button::Quiet,
                )
                .on_click(cx.listener(|page, _, window, cx| page.open(None, window, cx))),
            ),
        );
        page.into_any_element()
    }
}
