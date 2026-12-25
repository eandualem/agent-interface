//! A new profile, or one another machine is home to: what first run asks on a
//! computer without a profile. Nothing is sent while it asks. A new one goes on
//! with [`Flow`](super::Flow), a join with the page Settings has too.

use super::{Core, NeedsChoice, Onboarding, Probe, Service, Stage, corner};
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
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

impl Onboarding {
    /// Go on once this computer is ready: ask, where Core lists no profile or
    /// can't be asked, as on a fresh computer; else carry on with the profile
    /// there is. Once asked, only the person changes the way.
    pub(super) fn choose_way(&mut self, probe: &Probe) {
        if self.flow.is_some()
            || self.pending_flow.is_some()
            || self.way.is_some()
            || self.joined.is_some()
        {
            return;
        }
        let none = matches!(probe.core, Core::NoProfile | Core::ListUnavailable);
        if none && self.resume.is_none() {
            self.asked = true;
            self.way = Some(Way::Asked);
        } else {
            self.pending_flow = probe.client();
        }
    }

    /// Whether nothing was chosen, asked or carried on with yet.
    pub(super) fn undecided(&self) -> bool {
        !self.asked
            && self.flow.is_none()
            && self.pending_flow.is_none()
            && self.resume.is_none()
            && self.joined.is_none()
    }

    fn new_profile(&mut self, cx: &mut Context<Self>) {
        self.way = None;
        self.pending_flow = self.probe.as_ref().and_then(Probe::client);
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
        self.way = Some(Way::Asked);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Settings removed the profile `id`: where first run made or kept it, its
    /// guide stands on nothing, and the question is asked anew.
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
            self.asked = true;
            self.way = Some(Way::Asked);
            cx.notify();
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
    /// the question, the join's page, or a joined profile not opened yet.
    pub(super) fn goes_by_keys(&self, next: Option<Stage>) -> bool {
        let shown = match next {
            Some(Stage::Way) => true,
            Some(Stage::Needs) => self.is_unreached(),
            _ => false,
        };
        shown && self.stage != Stage::Scene && self.leaving.is_none()
    }

    /// Tab goes through the screen. A key still held from the one before is
    /// no answer to this one.
    pub(super) fn screen_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let held = event.is_held && matches!(event.keystroke.key.as_str(), "enter" | "escape");
        if held || self.stops.key(event, &self.focus, window, cx) {
            cx.stop_propagation();
        }
    }

    /// Enter presses the main button while nothing else has the keys. The
    /// join's page has its own.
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
        match self.way {
            Some(Way::Asked) => self.new_profile(cx),
            None if self.is_unreached() => self.apply_choice(NeedsChoice::RetryService, cx),
            _ => return,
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
            && !event.is_held
            && !event.keystroke.modifiers.modified()
            && self.can_ask_again(cx)
        {
            self.ask_again(window, cx);
            cx.stop_propagation();
        }
    }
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
            .on_click(cx.listener(|view, _, _, cx| {
                view.apply_choice(NeedsChoice::ContinueWithTerminals, cx)
            })),
    ))
}

#[cfg(test)]
mod tests;
