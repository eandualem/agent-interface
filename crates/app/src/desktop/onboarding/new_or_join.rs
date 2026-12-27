//! A new profile, or one another machine is home to: what first run asks on a
//! computer without a profile. Nothing is sent while it asks. A new one goes on
//! with [`Flow`](super::Flow), a join with the page Settings has too.

use super::{Core, NeedsChoice, Onboarding, Probe, Service, Stage, corner, resume};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
    held,
    profile_join::{Joined, Pane},
    profile_management::Back,
};
use gpui::{
    AnyElement, Context, Entity, KeyDownEvent, SharedString, Subscription, Window, div, prelude::*,
    px,
};

/// What first run shows before it knows which profile this computer gets.
pub(super) enum Way {
    /// A new profile, or one to join?
    Asked,
    /// The join's page. Dropped, it gives a join in progress up.
    Joining((Entity<Pane>, [Subscription; 3])),
}

/// Where Set up Agent Interface Core was clicked, to go back there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::desktop) enum SetUpFrom {
    /// New workspace, with the name typed there.
    NewWorkspace { name: String },
    /// The popover that chooses the profile of the workspace `id`.
    ProfileFor { id: String },
    /// Settings, Profiles.
    Settings,
}

/// What the person clicked that has a Core which is only stopped start its
/// service. Nothing else does, but for a profile that is carried on with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Clicked {
    SetUp(SetUpFrom),
    NewProfile,
}

impl Onboarding {
    /// Set up Agent Interface Core was clicked, before the first check ended.
    pub(in crate::desktop) fn asked_from(&mut self, from: SetUpFrom) {
        self.clicked = Some(Clicked::SetUp(from));
    }

    /// Where to go back to, once a profile was found there is.
    pub(in crate::desktop) fn take_back(&mut self) -> Option<SetUpFrom> {
        self.back.take()
    }

    /// Whether what was clicked needs a list that can't be read: Core starts
    /// its service first then, and what it lists decides.
    pub(super) fn needs_a_start(&self, probe: &Probe) -> bool {
        probe.core == Core::ListUnavailable
            && self.clicked.is_some()
            && self.flow.is_none()
            && self.pending_flow.is_none()
            && self.way.is_none()
            && self.joined.is_none()
            && self.resume.is_none()
    }

    /// Have Core start its service, then go on with what it lists. A failure
    /// is a screen with Try again, which comes here again.
    pub(super) fn start_stopped(&mut self, probe: Probe, cx: &mut Context<Self>) {
        self.service = Service::Starting;
        let mut request = self.setup_request.take();
        let work = cx.background_executor().spawn(async move {
            let result = resume::started(&probe, &mut request);
            (result, request)
        });
        self.starting = Some(cx.spawn(async move |view, cx| {
            let (result, request) = work.await;
            let _ = view.update(cx, |view, cx| {
                view.setup_request = request;
                if view.leaving.is_some() {
                    return;
                }
                match result {
                    Ok(now) => {
                        view.probe = Some(now);
                        view.service = Service::Ready;
                        view.start_service(cx);
                    }
                    Err(service) => {
                        if matches!(service, Service::Failed(_)) {
                            tracing::warn!(
                                event = "setup_service_failed",
                                "Agent service not started"
                            );
                        }
                        view.service = service;
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// The title and line while a Core that was stopped starts, and while setup
    /// fades after it.
    pub(super) fn starting_core(&self) -> Option<(SharedString, SharedString, AnyElement)> {
        let shown = self.service == Service::Starting || self.back.is_some();
        if !shown || self.starting.is_none() || self.joined.is_some() || self.resume.is_some() {
            return None;
        }
        Some((
            "Starting Agent Interface Core".into(),
            "It runs your agents on this computer.".into(),
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(ui::sending_spinner("core-starting"))
                .into_any_element(),
        ))
    }

    /// Show the question. What was clicked before it is answered with it.
    fn ask(&mut self) {
        self.asked = true;
        self.clicked = None;
        self.way = Some(Way::Asked);
    }

    /// Go on once this computer is ready: ask, where Core lists no profile or
    /// can't be asked, as on a fresh computer; else carry on with the profile
    /// there is, or leave a setup it makes needless. Once asked, only the person
    /// changes the way.
    pub(super) fn choose_way(&mut self, probe: &Probe, cx: &mut Context<Self>) {
        if self.flow.is_some()
            || self.pending_flow.is_some()
            || self.way.is_some()
            || self.joined.is_some()
        {
            return;
        }
        if self.resume.is_none() {
            match self.clicked.clone() {
                // The question was answered: its name is next.
                Some(Clicked::NewProfile) => {}
                _ if lists_none(probe) => return self.ask(),
                Some(Clicked::SetUp(from)) => {
                    self.back = Some(from);
                    return self.leave(cx);
                }
                None => {}
            }
        }
        self.pending_flow = probe.client();
    }

    /// A profile this computer only joined and is to open now. Setup that was
    /// asked for goes back to where that was instead, where it is listed.
    pub(super) fn joined_to_open(&self, probe: &Probe) -> Option<String> {
        if matches!(self.clicked, Some(Clicked::SetUp(_))) {
            return None;
        }
        probe.joined.clone().filter(|_| self.undecided())
    }

    /// A profile of this computer to carry on with, where nothing was chosen:
    /// Core would keep it whatever name a new one got.
    pub(super) fn own_to_open(&self, probe: &Probe) -> Option<String> {
        if matches!(self.clicked, Some(Clicked::SetUp(_))) {
            return None;
        }
        probe.own.first().cloned().filter(|_| self.undecided())
    }

    /// A check leaves the question or join page alone. Once New was clicked,
    /// use any profile found, but remember the question if it goes away.
    pub(super) fn undecided(&self) -> bool {
        self.way.is_none()
            && self.flow.is_none()
            && self.pending_flow.is_none()
            && self.resume.is_none()
            && self.joined.is_none()
    }

    fn new_profile(&mut self, cx: &mut Context<Self>) {
        self.way = None;
        self.clicked = Some(Clicked::NewProfile);
        self.start_service(cx);
        cx.notify();
    }

    fn join(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.probe.as_ref().and_then(Probe::client) else {
            return;
        };
        let stops = self.stops.clone();
        let pane = cx.new(|cx| Pane::for_first_run(client, stops, cx));
        let events = [
            cx.subscribe_in(&pane, window, |view, _, _: &Back, window, cx| {
                view.ask_again(window, cx)
            }),
            cx.subscribe(&pane, |view, _, joined: &Joined, cx| {
                view.has_joined(joined, cx)
            }),
            cx.observe(&pane, |_, _, cx| cx.notify()),
        ];
        self.way = Some(Way::Joining((pane, events)));
        cx.notify();
    }

    /// Back to the question. What was typed for a new profile goes.
    fn ask_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.flow = None;
        self.pending_flow = None;
        self.ask();
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Settings removed the profile or a lookup confirmed it was gone.
    /// Drop its opening screen or guide and ask the question anew.
    pub(in crate::desktop) fn profile_removed(&mut self, id: &str, cx: &mut Context<Self>) {
        let ours = self.resume.as_deref() == Some(id)
            || self
                .flow
                .as_ref()
                .is_some_and(|(flow, _)| flow.read(cx).profile_id() == Some(id));
        if ours && self.leaving.is_none() {
            (self.flow, self.pending_flow, self.resume) = (None, None, None);
            // What failed, or is still to be answered, is about it.
            (self.joined, self.starting, self.opening) = (None, None, None);
            self.service = Service::Ready;
            // Another profile may be left to go on with, which nothing was tried for.
            (self.found, self.repaired) = (false, false);
            self.ask();
            cx.notify();
        }
        // The last check still lists it. Core ran to remove it.
        if let Some(probe) = &mut self.probe
            && (ours || probe.lists(id))
        {
            probe.forget(id);
        }
    }

    /// Whether the name screen can go back to the question: it came from there,
    /// and nothing was sent for the new profile.
    pub(super) fn can_ask_again(&self, cx: &gpui::App) -> bool {
        self.asked
            && self.stage == Stage::Profile
            && self.leaving.is_none()
            && self
                .flow
                .as_ref()
                .is_some_and(|(flow, _)| flow.read(cx).unsent(cx))
    }

    /// The title, line and body of the question or the join's page.
    pub(super) fn way_parts(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<(SharedString, SharedString, AnyElement)> {
        Some(match self.way.as_ref()? {
            Way::Asked => (
                "A new profile, or one you have?".into(),
                "A profile keeps its own agents and settings, apart from your other work.".into(),
                question(cx).into_any_element(),
            ),
            Way::Joining((pane, _)) => {
                // A card with a title of its own has the page's place.
                let (title, line) = pane
                    .read(cx)
                    .words()
                    .unwrap_or(("Join a profile".into(), "Nothing was joined yet.".into()));
                (title, line, pane.clone().into_any_element())
            }
        })
    }

    /// Whether the screen shown is one of those the keyboard goes through:
    /// the question, joining, naming or opening a profile, its guide, or a refusal.
    pub(super) fn goes_by_keys(&self, next: Option<Stage>, cx: &gpui::App) -> bool {
        self.stage != Stage::Scene
            && self.leaving.is_none()
            && match next {
                Some(Stage::Way | Stage::Needs) => true,
                Some(Stage::Profile) => self
                    .flow
                    .as_ref()
                    .is_some_and(|(flow, _)| flow.read(cx).uses_stops()),
                _ => false,
            }
    }

    /// Tab goes through the screen. A key still held from the one before is
    /// no answer to this one.
    pub(super) fn screen_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.stage == Stage::Profile
            && let Some((flow, _)) = &self.flow
            && flow.read(cx).writing(event, window, cx)
        {
            return;
        }
        if self.stops.drops(event, window) || self.stops.key(event, &self.focus, window, cx) {
            cx.stop_propagation();
            return;
        }
        // Tab can take the keys past the sign-in card to Interface size.
        let key = &event.keystroke;
        if self.stage == Stage::Profile
            && !key.modifiers.modified()
            && matches!(key.key.as_str(), "escape" | "up" | "down")
            && let Some((flow, _)) = &self.flow
            && let Some(sign_in) = flow.read(cx).guide_sign_in(cx)
            && sign_in.update(cx, |first, cx| first.screen_key(key, window, cx))
        {
            cx.stop_propagation();
        }
    }

    /// Enter presses the main button while nothing else has the keys. The
    /// join's page has its own. While a check runs it asks for no second one.
    pub(super) fn main_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key != "enter"
            || event.keystroke.modifiers.modified()
            || !self.focus.is_focused(window)
        {
            return;
        }
        // What needs the person shows over the question, which waits for it.
        if let Some(screen) = self.needs_screen() {
            match self.main_choice(&screen) {
                Some(NeedsChoice::CheckMissingAgain | NeedsChoice::RetryService)
                    if self.checking => {}
                Some(choice) => self.apply_choice(choice, cx),
                None => {}
            }
        } else if matches!(self.way, Some(Way::Asked)) {
            self.new_profile(cx);
        } else if let Some((flow, _)) = &self.flow
            && flow.read(cx).opening_profile()
        {
            // A click beside the card gives first run itself the keys.
            flow.update(cx, |flow, cx| flow.retry_open(cx));
        } else {
            return;
        }
        cx.stop_propagation();
    }

    /// The way back from the name screen, where the scene has its Skip.
    pub(super) fn back_control(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        corner(true)
            .id("first-back")
            .debug_selector(|| "first-back".into())
            .cursor_pointer()
            .child("Back")
            .child(ui::keycap("esc"))
            .on_click(cx.listener(|view, _, window, cx| view.ask_again(window, cx)))
    }

    /// Esc on the name screen goes back, before a field takes it.
    pub(super) fn back_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape"
            && !held::is_held(event)
            && !event.keystroke.modifiers.modified()
            && self.can_ask_again(cx)
        {
            self.ask_again(window, cx);
            cx.stop_propagation();
        }
    }
}

/// Whether Core lists no profile, or its list can't be read.
fn lists_none(probe: &Probe) -> bool {
    matches!(probe.core, Core::NoProfile | Core::ListUnavailable)
}

/// The two answers, the new profile first, and the way past them.
fn question(cx: &mut Context<Onboarding>) -> impl IntoElement + use<> {
    let (t, c) = (tokens(), colors());
    ui::setup_card(
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(t.space.s10))
            .child(
                ui::setup_button("first-new", "Set up a new profile", true, false)
                    .debug_selector(|| "first-new".into())
                    .on_click(cx.listener(|view, _, _, cx| view.new_profile(cx))),
            )
            .child(
                ui::button(
                    "first-join",
                    "Join a profile from another machine",
                    ui::Button::Secondary,
                )
                .debug_selector(|| "first-join".into())
                .w_full()
                .h(px(t.size.setup_control))
                .justify_center()
                .rounded(px(t.radius.row))
                .on_click(cx.listener(|view, _, window, cx| view.join(window, cx))),
            )
            .child(
                ui::text(
                    div().w_full().text_center().text_color(c.muted),
                    &t.text.meta,
                )
                .child("To join, you need a join code from a machine of that profile."),
            ),
    )
    .child(ui::setup_footer(
        true,
        ui::SetupStep::Profile,
        ui::text_action("first-skip", "Skip for now")
            .debug_selector(|| "first-skip".into())
            .on_click(cx.listener(|view, _, _, cx| view.apply_choice(NeedsChoice::Skip, cx))),
    ))
}

#[cfg(test)]
mod tests;
