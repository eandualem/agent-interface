//! Moving the profile's home to another of its machines, from the page on the
//! home itself: the check, which the owner reads, and the start they agree to.
//!
//! A start goes out under a request ID that is kept until its outcome is known,
//! also while the page is closed, so asking again never starts a second move.
//! What a check found is for the owner's eyes alone: it stays in this page.

use std::collections::HashMap;

use agent_interface_roster::profiles::{
    Error as ProfileError,
    home_move::{Conflict, HomeCheck, HomeMove, HomeMoves},
    machines::ActionError,
};
use gpui::{App, Context, Div, SharedString, Stateful, div, prelude::*, px};

use super::{Section, copy, ui};
use crate::desktop::{
    design::{colors, tokens},
    home_away,
    views::byte_size,
};

/// A start without an answer yet, and exactly what it asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingStart {
    machine: String,
    check_id: String,
    request_id: String,
    /// The latest move known before it was sent.
    before: Option<String>,
    in_flight: bool,
    /// Whether a try brought no answer. A later one that is refused without a
    /// word on the move says nothing of that try.
    unsure: bool,
}

impl PendingStart {
    /// Whether `read` shows the move that this start began, however it stands.
    fn settled_by(&self, read: &HomeMoves) -> bool {
        matches!(read, HomeMoves::Latest(latest)
            if latest.to.id == self.machine
                && self.before.as_ref() != Some(&latest.move_id))
    }
}

/// The starts without an answer yet, by profile. IDs only.
#[derive(Default)]
pub(super) struct UnansweredMoves(HashMap<String, PendingStart>);
impl gpui::Global for UnansweredMoves {}

#[derive(Default)]
pub(super) struct HomeMoveFlow {
    /// How the latest move stands; none until it was read.
    latest: Option<HomeMoves>,
    /// Counts the reads, so only the newest one is shown.
    reads: u64,
    /// The machine being checked.
    checking: Option<String>,
    /// Counts the checks asked for or given up, so an old one is dropped.
    asked: u64,
    /// The machine that was checked, and what was found.
    check: Option<(String, HomeCheck)>,
    /// Why the owner is to look at a check again.
    again: Option<String>,
    note: Option<String>,
}

impl HomeMoveFlow {
    fn under_way(&self) -> Option<&HomeMove> {
        match &self.latest {
            Some(HomeMoves::Latest(latest)) => Some(&**latest).filter(|m| m.under_way()),
            _ => None,
        }
    }

    fn close_check(&mut self) {
        self.asked += 1;
        self.checking = None;
        self.check = None;
        self.again = None;
    }
}

impl Section {
    /// Read how the latest move stands. A failed read changes nothing.
    pub(super) fn read_home_move(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.connection.as_ref() else {
            return;
        };
        if !source.home_moves_listed() {
            return;
        }
        self.home_move.reads += 1;
        let read = self.home_move.reads;
        let connection = source.clone();
        let work = crate::desktop::profile_reads::owned(cx, source, move || connection.home_move());
        cx.spawn(async move |this, cx| {
            let answer = work.await.unwrap_or(Err(ProfileError::Unavailable));
            let _ = this.update(cx, |section, cx| {
                if section.home_move.reads == read
                    && let Ok(moves) = answer
                {
                    section.show_home_moves(moves, cx);
                }
            });
        })
        .detach();
    }

    fn show_home_moves(&mut self, moves: HomeMoves, cx: &mut Context<Self>) {
        if let Some(pending) = self.pending_start(cx)
            && pending.settled_by(&moves)
        {
            forget_start(cx, &self.profile_id, &pending.request_id);
        }
        self.home_move.latest = Some(moves);
        if self.home_move.under_way().is_some() {
            self.home_move.close_check();
        }
        cx.notify();
    }

    /// A start was sent, or was answered: every page of the profile reads how
    /// the move stands now.
    pub(super) fn home_starts_changed(&mut self, cx: &mut Context<Self>) {
        if self.pending_start(cx).is_none_or(|start| !start.in_flight) {
            self.read_home_move(cx);
        }
        cx.notify();
    }

    fn pending_start(&self, cx: &App) -> Option<PendingStart> {
        let starts = cx.try_global::<UnansweredMoves>()?;
        starts.0.get(&self.profile_id).cloned()
    }

    /// Whether the home can move to `machine` from here, as far as the page knows.
    pub(super) fn offers_home_move(&self, machine: &str, cx: &App) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|connection| connection.home() && connection.home_moves_listed())
            && self
                .machine_entry(machine)
                .is_some_and(|entry| entry.machine.home == Some(false))
            && matches!(
                self.home_move.latest,
                Some(HomeMoves::NoneYet | HomeMoves::Latest(_))
            )
            && self.home_move.under_way().is_none()
            && self.pending_start(cx).is_none()
    }

    /// Check whether the home can move to `machine`, for the owner to read.
    pub(super) fn begin_home_check(&mut self, machine: String, cx: &mut Context<Self>) {
        self.home_move.close_check();
        self.home_move.note = None;
        cx.notify();
        let Some(connection) = self.connection.clone() else {
            return;
        };
        if !self.offers_home_move(&machine, cx) {
            return;
        }
        let asked = self.home_move.asked;
        self.home_move.checking = Some(machine.clone());
        let work = cx.background_executor().spawn(async move {
            let found = connection.check_home_move(&machine);
            (machine, found)
        });
        cx.spawn(async move |this, cx| {
            let (machine, found) = work.await;
            let _ = this.update(cx, |section, cx| {
                if section.home_move.asked != asked {
                    return;
                }
                section.home_move.checking = None;
                match found {
                    Ok(check) => section.home_move.check = Some((machine, check)),
                    Err(error) => {
                        section.home_move.note =
                            Some(copy::check_error(&error, "checking the move"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Start the move that the owner agreed to when they read the check.
    pub(super) fn confirm_home_move(&mut self, cx: &mut Context<Self>) {
        let Some((machine, check)) = &self.home_move.check else {
            return;
        };
        if !startable(check) || !self.offers_home_move(machine, cx) {
            return;
        }
        let start = PendingStart {
            machine: machine.clone(),
            check_id: check.check_id.clone(),
            request_id: uuid::Uuid::now_v7().simple().to_string(),
            before: match &self.home_move.latest {
                Some(HomeMoves::Latest(latest)) => Some(latest.move_id.clone()),
                _ => None,
            },
            in_flight: true,
            unsure: false,
        };
        self.home_move.close_check();
        self.send_start(start, cx);
    }

    /// Send the start without an answer once more, the same under the same ID.
    pub(super) fn repeat_start(&mut self, cx: &mut Context<Self>) {
        if let Some(start) = self.pending_start(cx)
            && !start.in_flight
        {
            let in_flight = true;
            self.send_start(PendingStart { in_flight, ..start }, cx);
        }
    }

    fn send_start(&mut self, start: PendingStart, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        self.home_move.note = None;
        let profile = self.profile_id.clone();
        cx.default_global::<UnansweredMoves>()
            .0
            .insert(profile.clone(), start.clone());
        cx.notify();
        let sent = start.clone();
        let work = cx.background_executor().spawn(async move {
            connection.start_home_move(&sent.machine, &sent.check_id, &sent.request_id)
        });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            // Whether or not the page is still open.
            if cx.update(|cx| settle_start(cx, &profile, &start, &outcome)) {
                let _ = this.update(cx, |section, cx| section.started(start, outcome, cx));
            }
        })
        .detach();
    }

    fn started(
        &mut self,
        start: PendingStart,
        outcome: Result<HomeMove, ActionError>,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            Ok(movement) => self.show_home_moves(HomeMoves::Latest(Box::new(movement)), cx),
            Err(error) => {
                let said = copy::action_error(&error, "starting the move");
                match (error.home_move_conflict(), error) {
                    (Some(Conflict::StaleCheck | Conflict::CheckChanged), _) => {
                        self.begin_home_check(start.machine, cx);
                        self.home_move.again = Some(said);
                    }
                    // The card says that the outcome isn't known.
                    (_, ActionError::Unknown) => {}
                    (_, ActionError::Binding(away)) if start.unsure => {
                        self.home_move.note =
                            Some(away.home_repeated().map_or(said, str::to_owned));
                    }
                    _ => self.home_move.note = Some(said),
                }
            }
        }
        cx.notify();
    }

    /// What `machine` goes by in a sentence.
    fn machine_called(&self, machine: &str) -> String {
        super::super::machine_names(self.machine_entries())
            .remove(machine)
            .unwrap_or_else(|| "another machine".into())
    }

    /// The move of the home from here: under way, being started, or checked.
    pub(super) fn home_move_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        let line =
            |text: String, color| ui::text(div().text_color(color), &t.text.meta).child(text);
        let title =
            |text: String| ui::text(div().text_color(c.text), &t.text.group_title).child(text);
        let row = || div().flex().flex_wrap().gap(px(t.space.s8));
        let flow = &self.home_move;
        let note = flow.note.clone().map(|note| line(note, c.attention_text));

        if let Some(start) = self.pending_start(cx) {
            let to = self.machine_called(&start.machine);
            if start.in_flight {
                return Some(ui::info_card().child(title(format!(
                    "Starting the move of the home to {to}\u{2026}"
                ))));
            }
            return Some(
                ui::info_card()
                    .child(title(format!(
                        "Whether the home has begun to move to {to} isn\u{2019}t known yet."
                    )))
                    .children(note)
                    .child(row().child(button(
                        "home-move-ask-again",
                        "Ask again",
                        ui::Button::Secondary,
                        Self::repeat_start,
                        cx,
                    ))),
            );
        }
        if let Some(movement) = flow.under_way() {
            let progress = home_away::progress(movement);
            return Some(
                ui::info_card()
                    .child(title(format!(
                        "This profile\u{2019}s home is moving to {}.",
                        movement.to.name
                    )))
                    .children((!progress.is_empty()).then(|| line(progress, c.muted)))
                    .children(note),
            );
        }
        let again = flow.again.clone().map(|why| line(why, c.attention_text));
        let cancel = |cx: &mut Context<Self>| {
            button(
                "home-check-cancel",
                "Cancel",
                ui::Button::Quiet,
                |section, _| section.home_move.close_check(),
                cx,
            )
        };
        if let Some(machine) = &flow.checking {
            let to = self.machine_called(machine);
            return Some(
                ui::info_card()
                    .child(title(format!(
                        "Checking whether the home can move to {to}\u{2026}"
                    )))
                    .children(again)
                    .child(row().child(cancel(cx))),
            );
        }
        if let Some((machine, check)) = &flow.check {
            let to = self.machine_called(machine);
            let ready = startable(check);
            let next = if ready {
                button(
                    "home-move-start",
                    "Move home",
                    ui::Button::Primary,
                    Self::confirm_home_move,
                    cx,
                )
            } else {
                let machine = machine.clone();
                button(
                    "home-check-again",
                    "Check again",
                    ui::Button::Secondary,
                    move |section, cx| section.begin_home_check(machine.clone(), cx),
                    cx,
                )
            };
            return Some(
                ui::info_card()
                    .child(title(format!("Move this profile\u{2019}s home to {to}")))
                    .children(again)
                    .children(check.findings.iter().map(|finding| {
                        let color = if finding.blocking {
                            c.attention_text
                        } else {
                            c.text
                        };
                        line(finding.message.clone(), color)
                    }))
                    .when(ready, |card| {
                        card.children(ahead(check).map(|text| line(text, c.muted)))
                            .child(line(pause(check), c.muted))
                    })
                    .child(row().child(next).child(cancel(cx))),
            );
        }
        note.map(|note| {
            ui::info_card().child(note).child(row().child(button(
                "home-note-dismiss",
                "Dismiss",
                ui::Button::Quiet,
                |section, _| section.home_move.note = None,
                cx,
            )))
        })
    }
}

fn button(
    id: &'static str,
    label: impl Into<SharedString>,
    kind: ui::Button,
    press: impl Fn(&mut Section, &mut Context<Section>) + 'static,
    cx: &mut Context<Section>,
) -> Stateful<Div> {
    ui::button(id, label, kind)
        .debug_selector(move || id.into())
        .on_click(cx.listener(move |section, _, _, cx| {
            press(section, cx);
            cx.notify();
        }))
}

/// Whether a move can start with this check.
fn startable(check: &HomeCheck) -> bool {
    check.to.is_some() && !check.blocked()
}

/// What is copied while the profile is open, as far as the check could tell.
fn ahead(check: &HomeCheck) -> Option<String> {
    let open = "while the profile stays open";
    match (
        check.ahead_bytes.map(byte_size),
        check.ahead_seconds.map(about),
    ) {
        (Some(size), Some(time)) => Some(format!(
            "{size} is copied first {open}, which takes {time}."
        )),
        (Some(size), None) => Some(format!("{size} is copied first {open}.")),
        (None, Some(time)) => Some(format!("Copying first {open} takes {time}.")),
        (None, None) => None,
    }
}

/// What starting closes and restarts. When the profile is back no one can say.
fn pause(check: &HomeCheck) -> String {
    let known = [
        check.pause_bytes.map(byte_size),
        check.pause_seconds.map(about),
    ];
    let known = known.into_iter().flatten().collect::<Vec<_>>().join(", ");
    let known = if known.is_empty() {
        known
    } else {
        format!(" ({known})")
    };
    format!(
        "The profile then closes while the rest is copied{known}, and Agent Interface Core \
         restarts on every machine."
    )
}

/// An estimate, rounded up to minutes.
fn about(seconds: u64) -> String {
    let minutes = seconds.div_ceil(60).max(1);
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("about {minutes} min"),
        (hours, 0) => format!("about {hours} h"),
        (hours, minutes) => format!("about {hours} h {minutes} min"),
    }
}

/// Keep `start`, sent once more or for the first time, as its `outcome` leaves
/// it. False when it was not waited for any more: a read had settled it.
fn settle_start(
    cx: &mut App,
    profile: &str,
    start: &PendingStart,
    outcome: &Result<HomeMove, ActionError>,
) -> bool {
    let waited = cx
        .try_global::<UnansweredMoves>()
        .and_then(|starts| starts.0.get(profile))
        .is_some_and(|kept| kept.request_id == start.request_id);
    if !waited {
        return false;
    }
    // Core answers a repeat with what became of the first try, and says so of
    // the move itself. Any other refusal is of the repeat alone.
    let settled = match outcome {
        Ok(_) | Err(ActionError::Refused { status: 409, .. }) => true,
        Err(ActionError::Unknown) => false,
        Err(_) => !start.unsure,
    };
    let starts = &mut cx.default_global::<UnansweredMoves>().0;
    if settled {
        starts.remove(profile);
    } else if let Some(kept) = starts.get_mut(profile) {
        kept.in_flight = false;
        kept.unsure = true;
    }
    true
}

fn forget_start(cx: &mut App, profile: &str, request_id: &str) {
    let starts = &mut cx.default_global::<UnansweredMoves>().0;
    if starts
        .get(profile)
        .is_some_and(|kept| kept.request_id == request_id)
    {
        starts.remove(profile);
    }
}

#[cfg(test)]
mod tests;
