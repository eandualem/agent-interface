//! Moving the profile's home to another of its machines, from the page on the
//! home itself: the check, which the owner reads, and the start they agree to.
//! [`follow`] has the rest, on every machine: how the move goes, its
//! cancellation and its end. [`copies`] has what moves left behind.
//!
//! A start and a cancellation go out under a request ID that is kept until the
//! outcome is known, also while the page is closed, so asking again never does
//! anything twice. What a check found and why a move failed are for the owner's
//! eyes alone: they stay in this page.

use std::collections::{HashMap, HashSet};

use agent_interface_roster::profiles::{
    home_move::{Conflict, HomeAway, HomeCheck, HomeMove, HomeMoves, Paused, Phase},
    machines::ActionError,
};
use gpui::{
    App, BackgroundExecutor, Context, Div, SharedString, Stateful, Task, div, prelude::*, px,
};

use super::{Section, copy, ui};
use crate::desktop::{
    design::{colors, tokens},
    views::byte_size,
};

mod copies;
mod follow;

#[cfg(not(test))]
use crate::desktop::views::apart;
#[cfg(test)]
use tests::apart;

/// What was sent and has no answer yet, exactly as it was asked for.
#[derive(Clone)]
struct Sent<T> {
    asked: T,
    request_id: String,
    in_flight: bool,
    /// Whether a try brought no answer. A later one that is refused without a
    /// word on the move says nothing of that try.
    unsure: bool,
}

impl<T> Sent<T> {
    fn first(asked: T) -> Self {
        Self {
            asked,
            request_id: uuid::Uuid::now_v7().simple().to_string(),
            in_flight: true,
            unsure: false,
        }
    }

    /// The same once more, under the same ID; none while it is on its way.
    fn again(self) -> Option<Self> {
        let in_flight = true;
        (!self.in_flight).then_some(Self { in_flight, ..self })
    }
}

#[derive(Clone)]
struct Start {
    machine: String,
    check_id: String,
    /// The latest move known before it was sent.
    before: Option<String>,
}

impl Start {
    /// Whether `read` proves that nothing is left to send on this machine, `here`:
    /// it shows another move than the one known before that is under way, this
    /// start's own or one that keeps it out, as Core has one at a time, or that took
    /// the home to another machine, as only the home starts one. One that failed or
    /// came here may be another's and proves nothing.
    fn settled_by(&self, read: &HomeMoves, here: Option<&str>) -> bool {
        let HomeMoves::Latest(latest) = read else {
            return false;
        };
        let left = latest.phase == Phase::Done && here.is_some_and(|here| here != latest.to.id);
        self.before.as_ref() != Some(&latest.move_id) && (latest.under_way() || left)
    }
}

#[derive(Clone)]
struct Cancel {
    move_id: String,
}

impl Cancel {
    /// Whether `read` shows that there is nothing left to cancel.
    fn settled_by(&self, read: &HomeMoves) -> bool {
        matches!(read, HomeMoves::Latest(latest)
            if latest.move_id != self.move_id || !latest.under_way())
    }
}

/// What is known of a connection that failed, beside its error.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Unconnected {
    /// Another run of Core answered than the profile's entry named.
    Restarted,
    /// Core serves the profile no more for want of Pro, which no waiting changes.
    Locked,
    Other,
}

/// What every page of a profile goes by while the app runs. IDs and counts only.
#[derive(Default)]
pub(super) struct UnansweredMoves {
    /// By profile, as the cancellations.
    starts: HashMap<String, Sent<Start>>,
    cancels: HashMap<String, Sent<Cancel>>,
    /// By profile too.
    deletions: HashMap<String, copies::Deletions>,
    /// The ended moves that the person has seen.
    dismissed: HashSet<String>,
}
impl gpui::Global for UnansweredMoves {}

/// Which of the two is meant.
type Kept<T> = fn(&mut UnansweredMoves) -> &mut HashMap<String, Sent<T>>;

#[derive(Default)]
pub(super) struct HomeMoveFlow {
    /// How the latest move stands; none until it was read.
    latest: Option<HomeMoves>,
    /// Counts the reads, so only the newest one is shown.
    reads: u64,
    /// The next read, while something is still to come.
    poll: Option<gpui::Task<()>>,
    /// A move was seen under way, and what this page knows of the profile is
    /// not of after it yet.
    following: bool,
    /// The home is known as the move left it, but Core has no report yet of the
    /// move's other machine, nor of the copies there.
    unreported: bool,
    /// How often in a row the move was read as ended while the page followed it.
    ended_reads: u8,
    /// The machines are being read again since the move was read as ended.
    listing: bool,
    /// What still answers, for a page opened in the pause.
    paused: Option<Paused>,
    /// How often since the pause another run of Core answered than the entry named.
    restarts: u8,
    /// The home is where this machine can't follow it.
    moved: Option<HomeAway>,
    /// The machine being checked.
    checking: Option<String>,
    /// Counts the checks asked for or given up, so an old one is dropped.
    asked: u64,
    /// The machine that was checked, and what was found.
    check: Option<(String, HomeCheck)>,
    /// Why the owner is to look at a check again.
    again: Option<String>,
    note: Option<String>,
    copies: copies::CopiesFlow,
}

impl HomeMoveFlow {
    fn under_way(&self) -> Option<&HomeMove> {
        match &self.latest {
            Some(HomeMoves::Latest(latest)) => Some(&**latest).filter(|m| m.under_way()),
            _ => None,
        }
    }

    /// One question at a time: that of a copy is closed too.
    fn close_check(&mut self) {
        self.copies.asked = None;
        self.asked += 1;
        self.checking = None;
        self.check = None;
        self.again = None;
    }
}

impl Section {
    fn pending_start(&self, cx: &App) -> Option<Sent<Start>> {
        let starts = cx.try_global::<UnansweredMoves>()?;
        starts.starts.get(&self.profile_id).cloned()
    }

    /// Whether this machine is the home, and no move is known or feared to be
    /// under way.
    fn home_at_rest(&self, cx: &App) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|connection| connection.home() && connection.home_moves_listed())
            && matches!(
                self.home_move.latest,
                Some(HomeMoves::NoneYet | HomeMoves::Latest(_))
            )
            && self.home_move.under_way().is_none()
            && !self.home_move.following
            && self.pending_start(cx).is_none()
    }

    /// Whether the home can move to `machine` from here, as far as the page knows.
    pub(super) fn offers_home_move(&self, machine: &str, cx: &App) -> bool {
        self.home_at_rest(cx)
            && self
                .machine_entry(machine)
                .is_some_and(|entry| entry.machine.home == Some(false))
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
        let checked = machine.clone();
        let work = request(cx.background_executor(), move || {
            connection.check_home_move(&checked)
        });
        cx.spawn(async move |this, cx| {
            let found = work.await;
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
                        if says_home_moves(&error) {
                            section.home_moves(cx);
                        }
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
        let start = Sent::first(Start {
            machine: machine.clone(),
            check_id: check.check_id.clone(),
            before: match &self.home_move.latest {
                Some(HomeMoves::Latest(latest)) => Some(latest.move_id.clone()),
                _ => None,
            },
        });
        self.home_move.close_check();
        self.send_start(start, cx);
    }

    /// Send the start without an answer once more, the same under the same ID.
    pub(super) fn repeat_start(&mut self, cx: &mut Context<Self>) {
        if let Some(start) = self.pending_start(cx).and_then(Sent::again) {
            self.send_start(start, cx);
        }
    }

    /// Forget the start without an answer: the person doesn't want it sent again.
    /// The read that follows shows the move if it did begin.
    fn dismiss_start(&mut self, cx: &mut Context<Self>) {
        if let Some(start) = self.pending_start(cx)
            && !start.in_flight
        {
            self.home_move.note = None;
            let profile = &self.profile_id;
            forget(cx, |kept| &mut kept.starts, profile, &start.request_id);
        }
    }

    fn send_start(&mut self, start: Sent<Start>, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        self.home_move.note = None;
        let profile = self.profile_id.clone();
        keep(cx, |kept| &mut kept.starts, &profile, &start);
        cx.notify();
        let sent = start.clone();
        let work = request(cx.background_executor(), move || {
            let Start {
                machine, check_id, ..
            } = &sent.asked;
            connection.start_home_move(machine, check_id, &sent.request_id)
        });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            // Whether or not the page is still open.
            if cx.update(|cx| settle(cx, |kept| &mut kept.starts, &profile, &start, &outcome)) {
                let _ = this.update(cx, |section, cx| section.started(start, outcome, cx));
            }
        })
        .detach();
    }

    fn started(
        &mut self,
        start: Sent<Start>,
        outcome: Result<HomeMove, ActionError>,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            Ok(movement) => self.show_home_moves(HomeMoves::Latest(Box::new(movement)), cx),
            Err(error) => {
                let said = copy::action_error(&error, "starting the move");
                match (error.home_move_conflict(), error) {
                    (Some(Conflict::StaleCheck | Conflict::CheckChanged), _) => {
                        self.begin_home_check(start.asked.machine, cx);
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

    /// The move of the home: being started, under way, checked or ended.
    pub(super) fn home_move_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (t, c) = (tokens(), colors());
        let line =
            |text: String, color| ui::text(div().text_color(color), &t.text.meta).child(text);
        let title =
            |text: String| ui::text(div().text_color(c.text), &t.text.group_title).child(text);
        let row = || {
            let row = div().flex().flex_wrap().items_center();
            row.gap(px(t.space.s8))
        };
        let flow = &self.home_move;
        let note = flow.note.clone().map(|note| line(note, c.attention_text));

        if let Some(moved) = self.moved_card() {
            return Some(moved);
        }
        // A start whose answer takes long doesn't hide a move that goes on.
        let hidden = |start: &Sent<Start>| start.in_flight && flow.under_way().is_some();
        if let Some(start) = self.pending_start(cx).filter(|start| !hidden(start)) {
            let to = self.machine_called(&start.asked.machine);
            if start.in_flight {
                return Some(ui::info_card().child(title(format!(
                    "Starting the move of the home to {to}\u{2026}"
                ))));
            }
            // It may be this start's own or another's: the person sees how it ended.
            let ended = flow
                .ended()
                .is_some_and(|ended| start.asked.before.as_ref() != Some(&ended.move_id));
            let ended = ended.then(|| self.ended_card(cx)).flatten();
            let card = ui::info_card()
                .child(title(format!(
                    "Whether the home has begun to move to {to} isn\u{2019}t known yet."
                )))
                .children(note)
                // Without a connection only reading can tell.
                .when(self.connection.is_some(), |card| {
                    let text = "If it hasn\u{2019}t begun, sending the start again begins it. \
                                    It never begins twice.";
                    card.child(line(text.into(), c.muted))
                })
                .child(
                    row()
                        .children(self.connection.is_some().then(|| {
                            button(
                                "home-move-start-again",
                                "Send the start again",
                                ui::Button::Secondary,
                                Self::repeat_start,
                                cx,
                            )
                        }))
                        .child(button(
                            "home-start-dismiss",
                            "Dismiss",
                            ui::Button::Quiet,
                            Self::dismiss_start,
                            cx,
                        )),
                );
            let both = div().flex().flex_col().gap(px(t.space.s8));
            return Some(both.child(card).children(ended));
        }
        if let Some(movement) = flow.under_way() {
            return Some(self.under_way_card(movement, cx));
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
        if let Some(ended) = self.ended_card(cx) {
            return Some(ended);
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

/// Send a request that Core can take minutes to answer. It has a thread of its own,
/// so GPUI's workers stay free also when the person gave it up. The other pages of
/// Machines send theirs through it too.
pub(super) fn request<T: Send + 'static, E: From<ActionError> + Send + 'static>(
    executor: &BackgroundExecutor,
    send: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Task<Result<T, E>> {
    let Some(answer) = apart("machine-request", send) else {
        // It never began, which says nothing of an earlier try.
        let unsent = "The request couldn\u{2019}t be sent. Try again.";
        return Task::ready(Err(ActionError::HomeUnreachable(unsent.into()).into()));
    };
    executor.spawn(async move {
        let answer = answer.await;
        answer.unwrap_or_else(|_| Err(ActionError::Unknown.into()))
    })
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

/// Whether a refusal with `error` says that the home moves or has moved.
fn says_home_moves(error: &ActionError) -> bool {
    matches!(error, ActionError::Binding(away) if away.home_is_away())
        || error.home_move_conflict() == Some(Conflict::MoveActive)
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

fn keep<T: Clone>(cx: &mut App, kept: Kept<T>, profile: &str, sent: &Sent<T>) {
    kept(cx.default_global()).insert(profile.to_owned(), sent.clone());
}

/// Keep `sent` as the `outcome` of its latest try leaves it. False when it was
/// not waited for any more: a read had settled it.
fn settle<T>(
    cx: &mut App,
    kept: Kept<T>,
    profile: &str,
    sent: &Sent<T>,
    outcome: &Result<HomeMove, ActionError>,
) -> bool {
    // Core answers a repeat with what became of the first try, and says so of
    // the move itself. Any other refusal is of the repeat alone.
    let settled = match outcome {
        Ok(_) | Err(ActionError::Refused { status: 409, .. }) => true,
        Err(ActionError::Unknown) => false,
        Err(_) => !sent.unsure,
    };
    if settled {
        return forget(cx, kept, profile, &sent.request_id);
    }
    let waiting = kept(cx.default_global()).get_mut(profile);
    match waiting.filter(|waiting| waiting.request_id == sent.request_id) {
        Some(waiting) => {
            waiting.in_flight = false;
            waiting.unsure = true;
            true
        }
        None => false,
    }
}

/// Whether it was still kept.
fn forget<T>(cx: &mut App, kept: Kept<T>, profile: &str, request_id: &str) -> bool {
    let all = kept(cx.default_global());
    let waited = all
        .get(profile)
        .is_some_and(|sent| sent.request_id == request_id);
    if waited {
        all.remove(profile);
    }
    waited
}

#[cfg(test)]
mod tests;
