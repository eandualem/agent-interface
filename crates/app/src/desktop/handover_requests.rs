//! A signed-in browser an agent holds, given to the person for a while and
//! back: which ones wait for the person, the two requests that change that,
//! why an agent asks, and the card of each in Waiting on You. What an open
//! view of one does meanwhile is in `held_browsers::following`.
//!
//! Chrome starts again at both steps, so the app sends each once for a press,
//! naming the hold or handover the person saw. Whatever comes back but a
//! success, the browser's record is read and says what became of it, and only
//! the person presses again. The state is kept in [`SiteRequests`], beside the
//! list of held browsers it is about.
use super::{
    components as ui,
    design::{colors, tokens},
    held_browsers::Held,
    site_requests::{SiteRequests, headed_card, moment},
};
use agent_interface_roster::profiles::{
    access::Failure,
    browsers::{
        Detail,
        handover::{Handover, HandoverState},
    },
};
use gpui::{
    App, ClickEvent, Context, Div, Entity, SharedString, Stateful, Window, div, prelude::*,
};
use std::collections::HashMap;

#[cfg(test)]
mod tests;

/// What each step costs, said in sight before the press that takes it.
pub(super) const LOST: &str = "Chrome restarts for this: open pages close, anything typed in them \
                               is lost, and some sites may sign you out.";

/// How the person gives the window back. Closing its last window ends their
/// turn on every platform.
pub(super) const GIVE_BACK: &str = "Press Done when you are finished, or close that Chrome.";

/// Said while a browser's window opens for the person, and while it closes once
/// they are done: in a handover and in a sign-in for a request.
pub(super) const OPENING: &str = "Opening Chrome for you…";
pub(super) const CLOSING: &str = "Closing the window…";

/// A step of a handover, which the person takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Step {
    /// The person takes the browser's window.
    Take,
    /// The person gives the browser back, in the handover shown to them,
    /// which stands since this time.
    GiveBack(String),
}

impl Step {
    /// Said while it is under way.
    pub fn under_way(&self) -> &'static str {
        match self {
            Self::Take => OPENING,
            Self::GiveBack(_) => CLOSING,
        }
    }
}

/// One hold of a browser: its ID and since when it is held.
pub(super) type Hold = (String, String);

/// What this app knows of handovers beside the held browsers' own state.
#[derive(Default)]
pub(super) struct Handovers {
    /// The step under way for each browser, by ID, with the hold's start:
    /// one at a time for each.
    sending: HashMap<String, (String, Step)>,
    /// Why the last step in a hold was not made.
    notes: HashMap<Hold, String>,
    /// Why an agent asks, by hold and since when it asks; none while it is
    /// read, and when it could not be.
    reasons: HashMap<(Hold, String), Option<String>>,
    /// Those of them refused because the profile's home is away: read again once
    /// Core lists the held browsers.
    refused: Vec<(Hold, String)>,
}

impl Handovers {
    /// The step under way in `hold`.
    pub fn step(&self, (id, since): &Hold) -> Option<&Step> {
        let (of, step) = self.sending.get(id)?;
        (of == since).then_some(step)
    }

    /// Why the last step in `hold` was not made.
    pub fn note(&self, hold: &Hold) -> Option<&str> {
        self.notes.get(hold).map(String::as_str)
    }

    /// Why the agent of `asking` asks, once read.
    pub fn reason(&self, asking: &(Hold, String)) -> Option<&str> {
        self.reasons.get(asking)?.as_deref()
    }

    /// Forget what was said of a handover that changed, or of a hold that
    /// went, from the list `before` to `now`.
    pub fn listed(&mut self, before: &[Held], now: &[Held]) {
        let of = |held: &[Held], hold: &Hold| {
            let held = held.iter().find(|held| held.is(hold))?;
            Some(held.handover.clone())
        };
        self.notes.retain(|hold, _| {
            let now = of(now, hold);
            now.is_some() && now == of(before, hold)
        });
        for asking in self.refused.drain(..) {
            self.reasons.remove(&asking);
        }
        self.reasons.retain(|asking, _| {
            now.iter()
                .any(|held| held.asking().as_ref() == Some(asking))
        });
    }
}

/// Whether `step` was made, as the hold's handover `now` says.
fn made(step: &Step, now: Option<&Handover>) -> bool {
    match step {
        Step::Take => now.is_some_and(|now| now.state == HandoverState::WithPerson),
        Step::GiveBack(shown) => now.is_none_or(|now| &now.since != shown),
    }
}

impl SiteRequests {
    /// Whether the service hands browsers over at all.
    pub fn handovers_listed(&self) -> bool {
        self.service.browser_handovers_listed()
    }

    /// Whether the last read of the held browsers worked, for the handovers
    /// among them; none before the first. Without handovers nothing is unread.
    pub fn handovers_current(&self) -> Option<bool> {
        if self.handovers_listed() {
            self.held_current
        } else {
            Some(true)
        }
    }

    /// The held browsers that wait for the person, the longest waiting first:
    /// those whose agent asks, on any machine, and those the person has the
    /// window of here, as their agents wait to get them back.
    pub fn handed(&self) -> Vec<&Held> {
        let mut waiting: Vec<&Held> = self
            .held
            .iter()
            .filter(|held| held.asking().is_some() || (held.with_person() && held.here()))
            .collect();
        waiting.sort_by_cached_key(|held| {
            let since = &held.handover.as_ref()?.since;
            chrono::DateTime::parse_from_rfc3339(since).ok()
        });
        waiting
    }

    /// How many of these wait for the person: requests for a site, and held
    /// browsers.
    pub fn count(&self) -> usize {
        self.open.len() + self.handed().len()
    }

    /// Take the window of the browser held in `hold`, or give the browser
    /// back: only for a hold listed on this machine, and one step at a time.
    pub fn hand_over(&mut self, hold: &Hold, step: Step, cx: &mut Context<Self>) {
        let giving = matches!(step, Step::GiveBack(_));
        let ready = self.handovers_listed()
            && !self.handovers.sending.contains_key(&hold.0)
            && self
                .held
                .iter()
                .any(|held| held.is(hold) && held.here() && held.with_person() == giving);
        if !ready {
            return;
        }
        self.handovers
            .sending
            .insert(hold.0.clone(), (hold.1.clone(), step.clone()));
        self.handovers.notes.remove(hold);
        cx.notify();
        let (c, (id, since), sent) = (self.service.clone(), hold.clone(), step.clone());
        let answer = cx.background_executor().spawn(async move {
            let result = match &sent {
                Step::Take => c.take_browser_window(&id, &since),
                Step::GiveBack(shown) => c.give_browser_back(&id, shown),
            };
            // It may have been made without a word of it, and the window may
            // be open. The browser's record says so, whatever went wrong.
            result.map_err(|failure| (failure, c.browser(&id).ok()))
        });
        let hold = hold.clone();
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            let _ = this.update(cx, |requests, cx| {
                requests.handed_over(hold, &step, answer, cx);
            });
        })
        .detach();
    }

    /// `step` in `hold` was answered: with the browser's record, or with why
    /// not, beside that record read after it. The record decides: why not is
    /// said only while it shows the step not made.
    fn handed_over(
        &mut self,
        hold: Hold,
        step: &Step,
        answer: Result<Detail, (Failure, Option<Detail>)>,
        cx: &mut Context<Self>,
    ) {
        self.handovers.sending.remove(&hold.0);
        self.answered += 1;
        let (read, failure) = match answer {
            Ok(detail) => (Some(detail), None),
            Err((failure, read)) => (read, Some(failure)),
        };
        let holder = read
            .and_then(|read| read.holder)
            .filter(|now| now.since == hold.1);
        if let Some(holder) = holder {
            self.keep_handover(&hold, holder.handover, cx);
        }
        // Without that record, the list may have said it meanwhile.
        let kept = self.held.iter().find(|held| held.is(&hold));
        let made = kept.is_none_or(|held| made(step, held.handover.as_ref()));
        if let Some(failure) = failure.filter(|_| !made) {
            let note = super::views::access_refusal(failure);
            self.handovers.notes.insert(hold, note);
        }
        cx.notify();
        self.refresh(cx);
    }

    /// The person has read why the last step in `hold` was not made.
    pub fn forget_note(&mut self, hold: &Hold, cx: &mut Context<Self>) {
        if self.handovers.notes.remove(hold).is_some() {
            cx.notify();
        }
    }

    /// Keep `handover` as that of `hold`, from a newer read of the browser
    /// than the list.
    pub fn keep_handover(
        &mut self,
        hold: &Hold,
        handover: Option<Handover>,
        cx: &mut Context<Self>,
    ) {
        let before = self.held.clone();
        let Some(held) = self.held.iter_mut().find(|held| held.is(hold)) else {
            return;
        };
        if held.handover != handover {
            held.handover = handover;
            self.handovers.listed(&before, &self.held);
            cx.notify();
        }
    }

    /// Read why the agent of `asking` asks, once: only the browser's own
    /// record says it. The card stands without a reason that can't be read.
    pub fn read_reason(&mut self, asking: &(Hold, String), cx: &mut Context<Self>) {
        if self.handovers.reasons.contains_key(asking) {
            return;
        }
        self.handovers.reasons.insert(asking.clone(), None);
        let (c, asking) = (self.service.clone(), asking.clone());
        let id = asking.0.0.clone();
        let read = cx
            .background_executor()
            .spawn(async move { c.browser(&id) });
        cx.spawn(async move |this, cx| {
            let holder = match read.await.map(|detail| detail.holder) {
                Ok(Some(holder)) => holder,
                // As the roster gives it here: a refusal with Core's code.
                Err(Failure::Refused(refusal))
                    if matches!(refusal.code.as_str(), "home_moving" | "home_moved") =>
                {
                    let _ = this.update(cx, |requests, _| requests.handovers.refused.push(asking));
                    return;
                }
                _ => return,
            };
            let ((_, held), since) = &asking;
            let same = &holder.since == held
                && holder
                    .handover
                    .as_ref()
                    .is_some_and(|now| &now.since == since);
            let reason = holder.handover_reason.unwrap_or_default();
            if !same || reason.trim().is_empty() {
                return;
            }
            let _ = this.update(cx, |requests, cx| {
                if let Some(kept) = requests.handovers.reasons.get_mut(&asking) {
                    *kept = Some(reason.trim().to_owned());
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

/// The button that takes a step, drawn as `selector`. It rests while a step
/// is under way.
pub(super) fn step_button(
    selector: impl Into<SharedString>,
    label: &'static str,
    ready: bool,
    press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let selector = selector.into();
    ui::button_if(ready, selector.clone(), label, ui::Button::Primary)
        .debug_selector(move || selector.to_string())
        .when(ready, |el| el.on_click(press))
}

/// An agent's own words for why it asks.
pub(super) fn quoted(reason: &str) -> String {
    format!("\u{201c}{reason}\u{201d}")
}

/// The card of each held browser that waits for the person. Why an agent
/// asks is read once its card is first drawn.
pub(super) fn cards(entity: &Entity<SiteRequests>, cx: &mut App) -> Vec<Div> {
    let requests = entity.read(cx);
    let waiting = requests.handed();
    let cards = waiting
        .iter()
        .map(|held| card(entity, requests, held))
        .collect();
    let unread: Vec<(Hold, String)> = waiting
        .iter()
        .filter_map(|held| held.asking())
        .filter(|asking| !requests.handovers.reasons.contains_key(asking))
        .collect();
    if !unread.is_empty() {
        let entity = entity.clone();
        cx.defer(move |cx| {
            entity.update(cx, |requests, cx| {
                for asking in &unread {
                    requests.read_reason(asking, cx);
                }
            });
        });
    }
    cards
}

/// A held browser that waits for the person: whose it is and since when, why
/// the agent asks, what the step costs, and its button; where to
/// answer it when it is on another machine; and Done while they have it.
fn card(entity: &Entity<SiteRequests>, requests: &SiteRequests, held: &Held) -> Div {
    let (t, c) = (tokens(), colors());
    let hold = held.hold();
    let since = held
        .handover
        .as_ref()
        .map(|handover| handover.since.clone());
    let since = since.unwrap_or_default();
    let at = chrono::DateTime::parse_from_rfc3339(&since)
        .ok()
        .map(|at| {
            let now = chrono::Local::now().fixed_offset();
            moment(&at.with_timezone(&now.timezone()), &now)
        })
        .unwrap_or_default();
    let step = requests.handovers.step(&hold);
    let name = &held.name;
    let line = |colour: gpui::Rgba, text: String| {
        ui::text(div().whitespace_normal().text_color(colour), &t.text.meta).child(text)
    };
    let button = |key: &str, label: &'static str, to: Step| {
        let selector = format!("handover-{key}-{}", held.id);
        let (entity, hold) = (entity.clone(), hold.clone());
        let press = move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            entity.update(cx, |requests, cx| {
                requests.hand_over(&hold, to.clone(), cx);
            });
        };
        div()
            .flex()
            .child(step_button(selector, label, step.is_none(), press))
    };
    let selector = format!("handover-card-{}", held.id);
    let refused = format!("handover-refused-{}", held.id);
    let note = requests
        .handovers
        .note(&hold)
        .map(|note| line(c.attention_text, note.to_owned()).debug_selector(move || refused));
    let under_way = step.map(|step| line(c.muted, step.under_way().to_owned()));
    // What a step costs stands in sight above its button.
    let costs = line(c.text, LOST.to_owned());
    let Some(asking) = held.asking() else {
        return headed_card(format!("You have the window of {name}"), at)
            .debug_selector(move || selector)
            .child(line(
                c.text,
                format!("{} waits to get it back. {GIVE_BACK}", held.agent),
            ))
            .child(costs)
            .children(note)
            .children(under_way)
            .child(button("done", "Done", Step::GiveBack(since)));
    };
    let asked = match &held.elsewhere {
        Some(machine) => format!("on {machine} · {at}"),
        None => at,
    };
    let card = headed_card(
        format!("{} asks you to take over {name}", held.agent),
        asked,
    )
    .debug_selector(move || selector)
    .children(
        requests
            .handovers
            .reason(&asking)
            .map(|reason| line(c.muted, quoted(reason))),
    );
    // Its window opens on its own machine, so it is answered there.
    match &held.elsewhere {
        Some(machine) => card.child(line(
            c.text,
            format!("Take it over in Agent Interface on {machine}."),
        )),
        None => card
            .child(costs)
            .children(note)
            .children(under_way)
            .child(button("take", "Open window", Step::Take)),
    }
}
