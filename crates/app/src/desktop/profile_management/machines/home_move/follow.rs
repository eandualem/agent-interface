//! A move of the home as it goes on, on the page of every machine: how it
//! stands, its cancellation from the machine it began on, and how it ended.
//!
//! In the pause Core refuses the handshake, so a page opened then has no
//! connection. It asks through [`Paused`], and connects anew once the move has
//! left the pause.

use std::time::Duration;

use agent_interface_roster::{
    profiles::{
        Connection, Error as ProfileError,
        home_move::{HomeAway, HomeMove, HomeMoves, Paused, Phase},
        machines::ActionError,
    },
    views::epoch_seconds,
};
use gpui::{App, Context, Div, div, prelude::*};

use super::{
    Cancel, HomeMoveFlow, Section, Sent, Unconnected, button, copy, forget, keep, request, settle,
    ui,
};
use crate::desktop::{
    design::{colors, tokens},
    home_away,
    profile_management::machines::{List, now},
    profile_reads,
    views::{byte_size, local_clock},
};

/// How long after an answer the move is read again.
const POLL: Duration = Duration::from_secs(3);

/// How long an ended move is shown: one that failed on a Friday evening is
/// still there on Monday.
const SHOWN: f64 = 7. * 24. * 60. * 60.;

/// How long after its end a page that opens takes a move for one that the machines
/// can still be behind. Its end is told by another machine's clock, so one as far
/// ahead counts too.
const JUST_ENDED: f64 = 10. * 60.;

/// What the page can ask about the move.
#[derive(Clone)]
enum Reach {
    Connection(Connection),
    Paused(Paused),
}

impl Reach {
    fn home_move(&self) -> Result<HomeMoves, ProfileError> {
        match self {
            Self::Connection(connection) => connection.home_move(),
            Self::Paused(paused) => paused.home_move(),
        }
    }

    fn cancel(&self, move_id: &str, request_id: &str) -> Result<HomeMove, ActionError> {
        match self {
            Self::Connection(connection) => connection.cancel_home_move(move_id, request_id),
            Self::Paused(paused) => paused.cancel_home_move(move_id, request_id),
        }
    }
}

/// How many answers in a row may show a move as ended before the page knows its
/// home and has a report of its other machine: about two minutes. It may never be
/// told, as when the home changed again without a move or that machine is off;
/// Refresh is the way on then.
const ENDED_READS: u8 = 40;

/// How often the page connects again by itself when Core restarted just then.
const RESTARTS: u8 = 3;

struct Read {
    /// How the move stands, or that the home is away where only the profile's own
    /// answer said so.
    moves: Result<HomeMoves, ProfileError>,
    /// Whether the profile answered for itself right before; none where that
    /// wasn't asked.
    verified: Option<bool>,
    /// What Core says of a home that this machine can't follow.
    away: Option<HomeAway>,
}

impl HomeMoveFlow {
    /// The latest move once it ended.
    pub(super) fn ended(&self) -> Option<&HomeMove> {
        match &self.latest {
            Some(HomeMoves::Latest(latest)) => Some(&**latest).filter(|m| !m.under_way()),
            _ => None,
        }
    }

    /// The latest move and whether it goes on: what a note was said beside, and
    /// what an open check or question was asked beside.
    fn shown(&self) -> Option<(String, bool)> {
        match &self.latest {
            Some(HomeMoves::Latest(latest)) => Some((latest.move_id.clone(), latest.under_way())),
            _ => None,
        }
    }

    /// The page can't be told of the move any more.
    fn let_go(&mut self) {
        self.close_check();
        // One still on its way is of before.
        self.reads += 1;
        self.latest = None;
        self.following = false;
        self.unreported = false;
        self.listing = false;
        self.paused = None;
        self.restarts = 0;
        self.moved = None;
        self.poll = None;
        self.note = None;
        self.copies.note = None;
    }

    /// Go on until the page knows the profile as the move leaves it.
    fn follow(&mut self) {
        if !self.following {
            self.ended_reads = 0;
        }
        self.following = true;
    }

    /// Whether the page says that the home is where this machine can't follow.
    pub(in super::super) fn has_moved(&self) -> bool {
        self.moved.is_some()
    }
}

impl Section {
    fn reach(&self) -> Option<Reach> {
        let connected = self.connection.clone().map(Reach::Connection);
        connected.or_else(|| self.home_move.paused.clone().map(Reach::Paused))
    }

    /// Read how the latest move stands. A failed read changes nothing shown.
    pub(in super::super) fn read_home_move(&mut self, cx: &mut Context<Self>) {
        if self.connection.is_some() {
            self.home_move.paused = None;
            self.home_move.restarts = 0;
        }
        let Some(reach) = self.reach() else {
            return;
        };
        if matches!(&reach, Reach::Connection(connection) if !connection.home_moves_listed()) {
            return;
        }
        // Which machine is the home is said by the profile itself, anew by each
        // run of Core. The move alone can be ended before that, and one that ended
        // between two reads was never seen here to go on.
        let verify = self.home_move.under_way().is_none();
        let profile = self.profile.clone();
        let work = move || {
            let verified = match &reach {
                Reach::Connection(connection) if verify => Some(connection.verify()),
                _ => None,
            };
            let moves = match (reach.home_move(), verified) {
                (Err(error), Some(Err(said))) if said.home_is_away() && !error.home_is_away() => {
                    Err(said)
                }
                (moves, _) => moves,
            };
            let away = match moves {
                Err(error @ ProfileError::HomeMoved) => profile.home_away(error),
                _ => None,
            };
            Read {
                moves,
                verified: verified.map(|said| said.is_ok()),
                away,
            }
        };
        self.home_move.reads += 1;
        let read = self.home_move.reads;
        let work = match &self.connection {
            Some(source) => profile_reads::owned(cx, source, work),
            None => profile_reads::by_id(cx.background_executor(), &self.profile_id, work),
        };
        cx.spawn(async move |this, cx| {
            let answer = work.await.unwrap_or(Read {
                moves: Err(ProfileError::Unavailable),
                verified: None,
                away: None,
            });
            let _ = this.update(cx, |section, cx| {
                if section.home_move.reads == read {
                    section.home_move_read(answer, cx);
                }
            });
        })
        .detach();
    }

    /// Core said that the home moves, whatever it was asked for. That alone is
    /// followed, and closes a question of before, as the read right after it can
    /// still fail. A page without a connection follows already.
    pub(in crate::desktop::profile_management) fn home_moves(&mut self, cx: &mut Context<Self>) {
        let connection = self.connection.as_ref();
        if connection.is_some_and(Connection::home_moves_listed) {
            self.home_move.follow();
            self.home_move.close_check();
            self.read_home_move(cx);
            cx.notify();
        }
    }

    fn home_move_read(&mut self, read: Read, cx: &mut Context<Self>) {
        let wait = match read.moves {
            Ok(moves) => {
                self.home_move.moved = None;
                self.show_home_moves(moves, cx);
                if self.connection.is_none() {
                    if self.out_of_pause() {
                        return self.reload(cx);
                    }
                } else if (self.home_move.following || self.home_move.unreported)
                    && self.home_move.under_way().is_none()
                {
                    let Some(verified) = read.verified else {
                        return self.read_home_move(cx);
                    };
                    self.home_move.ended_reads += 1;
                    if self.home_move.ended_reads >= ENDED_READS {
                        self.home_move.following = false;
                        self.home_move.unreported = false;
                        cx.notify();
                    } else if verified && self.home_is_as_moved() {
                        // One asked for since the end can take longer than this read
                        // comes round: it is waited for, not begun anew.
                        if !std::mem::replace(&mut self.home_move.listing, true) {
                            self.reload_machines_only(cx);
                        }
                    }
                }
                POLL
            }
            Err(ProfileError::HomeMoving { retry_after }) => {
                self.home_move.follow();
                self.home_move.close_check();
                cx.notify();
                POLL.max(Duration::from_secs(retry_after))
            }
            Err(ProfileError::HomeMoved) => return self.home_is_elsewhere(read.away, cx),
            // Core restarts, or serves the profile no more, which only its entry says.
            Err(ProfileError::Unavailable) if self.connection.is_none() => {
                return self.reload(cx);
            }
            Err(_) => POLL,
        };
        self.poll_home_move(wait, cx);
    }

    fn still_to_come(&self, cx: &App) -> bool {
        self.home_move.following
            || self.home_move.unreported
            || self.home_move.paused.is_some()
            || self.pending_start(cx).is_some()
            || self.pending_cancel(cx).is_some()
    }

    /// Read again after `wait`, while something is still to come.
    fn poll_home_move(&mut self, wait: Duration, cx: &mut Context<Self>) {
        self.home_move.poll = self.still_to_come(cx).then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |section, cx| section.read_home_move(cx));
            })
        });
    }

    /// Whether the profile, asked through [`Paused`], should answer again.
    fn out_of_pause(&self) -> bool {
        self.home_move
            .under_way()
            .is_none_or(|movement| matches!(movement.phase, Phase::Checking | Phase::Copying))
    }

    /// Whether this machine is the home, or is not, as the move left it.
    fn home_is_as_moved(&self) -> bool {
        let (Some(connection), Some(ended)) = (&self.connection, self.home_move.ended()) else {
            return true;
        };
        connection.home() == (self.local_machine_id() == Some(home_after(ended)))
    }

    /// The machines were asked for, and `read` or not. The page knows the profile
    /// as the move left it once a list read after its end names its home; one
    /// without a word on the home, as of an older Core, can't. The reads go on
    /// while that list has no report of the move's other machine.
    pub(in super::super) fn listed_after_move(&mut self, read: bool, cx: &App) {
        if !std::mem::take(&mut self.home_move.listing) || !read {
            return;
        }
        let untold = || {
            let mut entries = self.machine_entries().iter();
            entries.all(|entry| entry.machine.home.is_none())
        };
        let ended = self.home_move.ended();
        let named = ended.filter(|ended| self.listed_home() == Some(home_after(ended)));
        let agrees = ended.is_none() || named.is_some() || untold();
        self.home_move.unreported = named.is_some_and(|ended| self.other_is_unreported(ended));
        if agrees && self.home_move.under_way().is_none() {
            self.home_move.following = false;
            if !self.still_to_come(cx) {
                self.home_move.poll = None;
            }
        }
    }

    /// Whether the list has the machine of `ended` that isn't the home, without a
    /// word on its copies.
    fn other_is_unreported(&self, ended: &HomeMove) -> bool {
        let home = home_after(ended);
        let mut machines = [&ended.from, &ended.to].into_iter();
        let other = machines.find(|machine| machine.id != home);
        other
            .and_then(|other| self.machine_entry(&other.id))
            .is_some_and(|entry| entry.home_copies.is_none())
    }

    /// The one door for how a move stands, whoever brought it.
    pub(super) fn show_home_moves(&mut self, moves: HomeMoves, cx: &mut Context<Self>) {
        let profile = &self.profile_id;
        // On its way, only its own answer settles a start: it can be refused because
        // of the move read, or still take that one's place.
        if let Some(start) = self.pending_start(cx)
            && !start.in_flight
            && start.asked.settled_by(&moves, self.local_machine_id())
        {
            forget(cx, |kept| &mut kept.starts, profile, &start.request_id);
        }
        if let Some(cancel) = self.pending_cancel(cx)
            && cancel.asked.settled_by(&moves)
        {
            forget(cx, |kept| &mut kept.cancels, profile, &cancel.request_id);
        }
        let before = self.home_move.shown();
        let known = self.home_move.latest.is_some();
        self.home_move.latest = Some(moves);
        let shown = self.home_move.shown();
        if shown != before {
            self.home_move.note = None;
            self.home_move.close_check();
            self.home_move.ended_reads = 0;
            self.home_move.unreported = false;
            self.home_move.listing = false;
        }
        // One that began and ended between two reads is followed too.
        let unseen = shown.as_ref().map(|(id, _)| id) != before.as_ref().map(|(id, _)| id);
        if self.home_move.under_way().is_some()
            || (known && unseen && self.home_move.ended().is_some())
        {
            self.home_move.follow();
        }
        if !known {
            self.catch_up();
        }
        cx.notify();
    }

    /// The page opened beside its first word on a move. One that ended just now can
    /// be ahead of the machines listed: they still name the home of before, or lack
    /// the report of the other machine. One of long ago isn't, whatever they say.
    fn catch_up(&mut self) {
        let ended = self.home_move.ended();
        let Some(ended) = ended.filter(|ended| just_ended(ended, now())) else {
            return;
        };
        let listed = self.listed_home();
        let behind = listed.is_some_and(|home| home != home_after(ended));
        let unreported = listed.is_some() && !behind && self.other_is_unreported(ended);
        if behind {
            self.home_move.follow();
        }
        self.home_move.unreported = unreported;
    }

    /// A start, a cancellation or a deletion was sent, or was answered: every page of
    /// the profile reads how the move stands now.
    pub(in super::super) fn unanswered_moves_changed(&mut self, cx: &mut Context<Self>) {
        self.deletions_changed(cx);
        if self.pending_start(cx).is_none_or(|start| !start.in_flight) {
            self.read_home_move(cx);
        }
        cx.notify();
    }

    /// Connecting failed with `error`, of which `why` says more. While the home moves
    /// the page follows that and connects by itself afterwards; anything else waits
    /// for the person.
    pub(in super::super) fn unconnected(
        &mut self,
        error: ProfileError,
        why: Unconnected,
        cx: &mut Context<Self>,
    ) {
        match error {
            _ if why == Unconnected::Restarted
                && self.home_move.paused.is_some()
                && self.home_move.restarts < RESTARTS =>
            {
                self.home_move.restarts += 1;
                return self.poll_home_move(POLL, cx);
            }
            ProfileError::HomeMoving { retry_after } if self.home_move.paused.is_some() => {
                self.poll_home_move(POLL.max(Duration::from_secs(retry_after)), cx);
            }
            ProfileError::HomeMoving { .. } => {
                self.home_move.let_go();
                // The refusal says that a move goes on, which may have ended before
                // the first read of it.
                self.home_move.follow();
                self.home_move.paused = self.profile.paused(error);
                self.read_home_move(cx);
            }
            // Core restarts at the end of the pause, and can list the profile as failed
            // for a while.
            ProfileError::Unavailable | ProfileError::NotReady
                if self.home_move.paused.is_some() && why != Unconnected::Locked =>
            {
                return self.poll_home_move(POLL, cx);
            }
            _ => {
                self.home_move.let_go();
                if error == ProfileError::HomeMoved {
                    self.read_new_home(error, cx);
                }
            }
        }
        self.list = List::Unavailable(super::super::super::unconnected(
            error,
            "The profile can\u{2019}t be reached, so its machines can\u{2019}t be shown.",
        ));
    }

    /// Ask where the home is, which refused this machine with `error`.
    fn read_new_home(&mut self, error: ProfileError, cx: &mut Context<Self>) {
        self.home_move.reads += 1;
        let read = self.home_move.reads;
        let profile = self.profile.clone();
        let work = profile_reads::by_id(cx.background_executor(), &self.profile_id, move || {
            profile.home_away(error)
        });
        cx.spawn(async move |this, cx| {
            let away = work.await.ok().flatten();
            let _ = this.update(cx, |section, cx| {
                if section.home_move.reads == read {
                    section.home_is_elsewhere(away, cx);
                }
            });
        })
        .detach();
    }

    fn home_is_elsewhere(&mut self, away: Option<HomeAway>, cx: &mut Context<Self>) {
        self.home_move.let_go();
        self.home_move.moved = Some(away.unwrap_or(HomeAway::Moved { home: None }));
        cx.notify();
    }

    fn pending_cancel(&self, cx: &App) -> Option<Sent<Cancel>> {
        let kept = cx.try_global::<super::UnansweredMoves>()?;
        kept.cancels.get(&self.profile_id).cloned()
    }

    /// Whether `movement` can be cancelled from this machine.
    fn may_cancel(&self, movement: &HomeMove) -> bool {
        movement.can_cancel && self.local_machine_id() == Some(movement.from.id.as_str())
    }

    /// Cancel the move `move_id`, which the person was shown, unless another took
    /// its place since.
    fn cancel_home_move(&mut self, move_id: String, cx: &mut Context<Self>) {
        if self.pending_cancel(cx).is_none()
            && let Some(movement) = self.home_move.under_way()
            && movement.move_id == move_id
            && self.may_cancel(movement)
        {
            self.send_cancel(Sent::first(Cancel { move_id }), cx);
        }
    }

    /// Send the cancellation without an answer once more, under the same ID.
    fn repeat_cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = self.pending_cancel(cx).and_then(Sent::again) {
            self.send_cancel(cancel, cx);
        }
    }

    /// While the home is handed over Core answers only once that is settled, so
    /// the reads go on meanwhile.
    fn send_cancel(&mut self, cancel: Sent<Cancel>, cx: &mut Context<Self>) {
        let Some(reach) = self.reach() else {
            return;
        };
        self.home_move.note = None;
        let profile = self.profile_id.clone();
        keep(cx, |kept| &mut kept.cancels, &profile, &cancel);
        cx.notify();
        let sent = cancel.clone();
        let work = request(cx.background_executor(), move || {
            reach.cancel(&sent.asked.move_id, &sent.request_id)
        });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            // Whether or not the page is still open.
            if cx.update(|cx| settle(cx, |kept| &mut kept.cancels, &profile, &cancel, &outcome)) {
                let _ = this.update(cx, |section, cx| {
                    match outcome {
                        Ok(movement) => {
                            section.show_home_moves(HomeMoves::Latest(Box::new(movement)), cx);
                        }
                        Err(error) => section.home_move.note = uncancelled(&error, cancel.unsure),
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// The home is where this machine can't follow it.
    pub(super) fn moved_card(&self) -> Option<Div> {
        let (title, note) = home_away::words(self.home_move.moved.as_ref()?);
        let (t, c) = (tokens(), colors());
        Some(
            ui::info_card()
                .child(ui::text(div().text_color(c.text), &t.text.group_title).child(title))
                .child(ui::text(div().text_color(c.muted), &t.text.meta).child(note)),
        )
    }

    pub(super) fn under_way_card(&self, movement: &HomeMove, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let line =
            |text: String, color| ui::text(div().text_color(color), &t.text.meta).child(text);
        let sent = self
            .pending_cancel(cx)
            .filter(|cancel| cancel.asked.move_id == movement.move_id);
        let unknown = sent.as_ref().is_some_and(|cancel| !cancel.in_flight);
        let action = match sent {
            Some(cancel) if cancel.in_flight => Some(
                ui::button_frame(false, "home-move-cancelling", ui::Button::Secondary)
                    .debug_selector(|| "home-move-cancelling".into())
                    .child("Cancelling the move\u{2026}"),
            ),
            Some(_) => self.reach().is_some().then(|| {
                button(
                    "home-move-cancel-again",
                    "Cancel the move again",
                    ui::Button::Secondary,
                    Self::repeat_cancel,
                    cx,
                )
            }),
            None => self.may_cancel(movement).then(|| {
                let move_id = movement.move_id.clone();
                button(
                    "home-move-cancel",
                    "Cancel the move",
                    ui::Button::Secondary,
                    move |section, cx| section.cancel_home_move(move_id.clone(), cx),
                    cx,
                )
            }),
        };
        ui::info_card()
            .child(
                ui::text(div().text_color(c.text), &t.text.group_title).child(format!(
                    "This profile\u{2019}s home is moving to {}.",
                    movement.to.name
                )),
            )
            .children(standing(movement).map(|text| line(text, c.muted)))
            .children(unknown.then(|| {
                let text = "Whether the move was cancelled isn\u{2019}t known yet.";
                line(text.into(), c.attention_text)
            }))
            .children(
                self.home_move
                    .note
                    .clone()
                    .map(|note| line(note, c.attention_text)),
            )
            .children(action.map(|action| div().flex().child(action)))
    }

    /// How the latest move ended, for a week or until the person has seen it.
    pub(super) fn ended_card(&self, cx: &mut Context<Self>) -> Option<Div> {
        let ended = self.home_move.ended()?;
        let seen = cx
            .try_global::<super::UnansweredMoves>()
            .is_some_and(|kept| kept.dismissed.contains(&ended.move_id));
        if seen || !recent(ended, now()) {
            return None;
        }
        let (t, c) = (tokens(), colors());
        let line =
            |text: String, color| ui::text(div().text_color(color), &t.text.meta).child(text);
        let (title, more) = ending(ended);
        let move_id = ended.move_id.clone();
        Some(
            ui::info_card()
                .child(ui::text(div().text_color(c.text), &t.text.group_title).child(title))
                .children(more.into_iter().map(|text| line(text, c.muted)))
                // With a start not known it is of that one, and said there.
                .children(
                    self.home_move
                        .note
                        .clone()
                        .filter(|_| self.pending_start(cx).is_none())
                        .map(|note| line(note, c.attention_text)),
                )
                .child(div().flex().child(button(
                    "home-move-dismiss",
                    "Dismiss",
                    ui::Button::Quiet,
                    move |section, cx| {
                        section.home_move.note = None;
                        let kept = cx.default_global::<super::UnansweredMoves>();
                        kept.dismissed.insert(move_id.clone());
                    },
                    cx,
                ))),
        )
    }
}

/// The full ID of the machine that is the home since `ended`.
fn home_after(ended: &HomeMove) -> &str {
    let failed = ended.failure.as_ref();
    &failed.map_or(&ended.to, |why| &why.home).id
}

/// What to say when a cancellation failed with `error`. The card itself says
/// that an outcome isn't known.
fn uncancelled(error: &ActionError, unsure: bool) -> Option<String> {
    match error {
        ActionError::Unknown => None,
        ActionError::Binding(ProfileError::HomeMoving { .. }) => {
            (!unsure).then(|| "Cancelling the move didn\u{2019}t go through. Try again.".into())
        }
        ActionError::Binding(away) if unsure && away.home_is_away() => None,
        error => Some(copy::action_error(error, "cancelling the move")),
    }
}

/// How far a move is, and whether the profile works meanwhile.
fn standing(movement: &HomeMove) -> Option<String> {
    let mut said = home_away::progress(movement);
    if movement.bytes_total.is_none() && movement.bytes_done > 0 {
        let copied = format!("{} copied so far.", byte_size(movement.bytes_done));
        said = format!("{copied} {said}");
    }
    let open = match movement.phase {
        Phase::Checking | Phase::Copying => "The profile stays open meanwhile.",
        Phase::Pausing | Phase::CopyingRest | Phase::HandingOver => {
            "The profile is closed meanwhile."
        }
        Phase::Moving | Phase::Done | Phase::Failed => "",
    };
    let said = [said.trim(), open].join(" ").trim().to_owned();
    (!said.is_empty()).then_some(said)
}

/// How a move ended, and what more there is to say of it.
fn ending(ended: &HomeMove) -> (String, Vec<String>) {
    let at = ended
        .ended_at
        .as_deref()
        .filter(|at| epoch_seconds(at).is_some())
        .map(|at| format!("Ended: {}.", local_clock(at)));
    let to = &ended.to.name;
    let Some(why) = &ended.failure else {
        let title = match ended.phase {
            Phase::Failed => format!("This profile\u{2019}s home didn\u{2019}t move to {to}."),
            _ => format!("This profile\u{2019}s home moved to {to}."),
        };
        return (title, at.into_iter().collect());
    };
    let home = if why.running {
        format!("The home is {}.", why.home.name)
    } else {
        format!(
            "The home is {}, where the profile isn\u{2019}t running again yet.",
            why.home.name
        )
    };
    (
        format!("This profile\u{2019}s home didn\u{2019}t move to {to}."),
        [Some(why.message.clone()), Some(home), at]
            .into_iter()
            .flatten()
            .filter(|text| !text.is_empty())
            .collect(),
    )
}

/// Whether `ended` is still news at `now`. One whose end can't be read is.
fn recent(ended: &HomeMove, now: f64) -> bool {
    let at = ended.ended_at.as_deref().and_then(epoch_seconds);
    at.is_none_or(|at| now - at < SHOWN)
}

/// Whether the machines can still be behind `ended` at `now`. One whose end can't be
/// read isn't taken for that.
fn just_ended(ended: &HomeMove, now: f64) -> bool {
    let at = ended.ended_at.as_deref().and_then(epoch_seconds);
    at.is_some_and(|at| (now - at).abs() < JUST_ENDED)
}

#[cfg(test)]
mod tests;
