//! Local dates and times for grouping records by day and stamping messages,
//! and the clock that redraws a view when an age or day label it drew turns.

use std::{cell::Cell, rc::Rc, time::Duration};

use agent_interface_roster::views::{self, Data};
use chrono::{
    DateTime, Datelike, Days, Local as Zone, NaiveDateTime, NaiveTime, TimeZone, Timelike,
};
use gpui::{Context, Task};

/// Seconds since the epoch for an RFC 3339 time, in any offset.
pub(super) fn epoch(text: &str) -> Option<f64> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|time| time.timestamp_millis() as f64 / 1000.0)
}

/// A moment in the local calendar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Local(DateTime<Zone>);

impl Local {
    pub fn at(epoch: f64) -> Option<Self> {
        let seconds = epoch.floor();
        let nanos = ((epoch - seconds) * 1e9) as u32;
        Zone.timestamp_opt(seconds as i64, nanos).single().map(Self)
    }

    pub fn now() -> Self {
        Self(Zone::now())
    }

    pub fn day(&self) -> chrono::NaiveDate {
        self.0.date_naive()
    }

    pub fn same_day(&self, other: &Self) -> bool {
        self.day() == other.day()
    }

    /// "Mon 27 Oct".
    pub fn date(&self) -> String {
        self.0.format("%a %-d %b").to_string()
    }

    /// "27 Oct, 14:30".
    pub fn stamp(&self) -> String {
        self.0.format("%-d %b, %H:%M").to_string()
    }

    /// "14:30".
    pub fn time(&self) -> String {
        format!("{:02}:{:02}", self.0.hour(), self.0.minute())
    }

    /// "Mon".
    pub fn weekday(&self) -> String {
        self.0.format("%a").to_string()
    }

    /// When the local day `back` days before this one began, in seconds
    /// since the Unix epoch.
    pub fn midnight(&self, back: u64) -> Option<f64> {
        let day = self.0.date_naive().checked_sub_days(Days::new(back))?;
        Zone.from_local_datetime(&day.and_time(NaiveTime::MIN))
            .earliest()
            .map(|midnight| midnight.timestamp() as f64)
    }

    /// A precise local stamp for simultaneous messages.
    pub fn seconds(&self) -> String {
        self.0.format("%H:%M:%S").to_string()
    }

    /// The offset at this moment, including daylight saving time.
    pub fn offset(&self) -> String {
        self.0.format("UTC%:z").to_string()
    }

    /// The beginning of this local hour, preserving its actual UTC offset.
    pub fn hour_start(&self) -> f64 {
        (self.0.timestamp() - i64::from(self.0.minute() * 60 + self.0.second())) as f64
    }

    pub fn input(&self) -> String {
        self.0.format("%Y-%m-%d %H:%M").to_string()
    }

    /// Reject ambiguous and nonexistent local times instead of guessing an offset.
    pub fn parse_input(text: &str) -> Option<f64> {
        let date = NaiveDateTime::parse_from_str(text.trim(), "%Y-%m-%d %H:%M").ok()?;
        Zone.from_local_datetime(&date)
            .single()
            .map(|date| date.timestamp() as f64)
    }

    /// Seconds until the next local midnight, which is not always a day
    /// away: a daylight saving change shortens or lengthens the day.
    pub(super) fn until_midnight(&self) -> f64 {
        self.0
            .date_naive()
            .succ_opt()
            .and_then(|tomorrow| {
                Zone.from_local_datetime(&tomorrow.and_time(NaiveTime::MIN))
                    .earliest()
            })
            .map_or(
                f64::from(86_400 - self.0.num_seconds_from_midnight()),
                |midnight| (midnight - self.0).num_milliseconds() as f64 / 1000.0,
            )
    }

    /// "Today", "Yesterday" or the date, seen from `now`; it reads otherwise
    /// from the next local midnight.
    pub fn day_name(&self, now: &Self) -> String {
        let days = now.0.date_naive().num_days_from_ce() - self.0.date_naive().num_days_from_ce();
        // Only a name a midnight can change: Today, Yesterday, or a day
        // still ahead; an older date stays as it is.
        if days <= 1 {
            super::rolls_in(now.until_midnight());
        }
        match days {
            0 => "Today".into(),
            1 => "Yesterday".into(),
            _ => self.date(),
        }
    }
}

thread_local! {
    /// Seconds until the soonest age or day label drawn since
    /// [`Clock::begin`] reads otherwise.
    static ROLLS: Cell<Option<f64>> = const { Cell::new(None) };
}

/// Current local calendar day and UTC offset, for cache keys whose formatted
/// day/hour labels depend on local midnight or timezone changes.
pub(super) fn local_day_key() -> (i32, u32, u32, i32) {
    let now = Zone::now();
    let date = now.date_naive();
    (
        date.year(),
        date.month(),
        date.day(),
        now.offset().local_minus_utc(),
    )
}

/// Run `f` while observing whether it registered any clock roll deadline,
/// preserving any deadline already recorded for this frame.
pub(super) fn observe_rolls<R>(f: impl FnOnce() -> R) -> (R, bool) {
    let previous = ROLLS.with(Cell::take);
    let result = f();
    let added = ROLLS.with(Cell::take);
    if let Some(previous) = previous {
        rolls_in(previous);
    }
    if let Some(added) = added {
        rolls_in(added);
    }
    (result, added.is_some())
}

/// Note that a label just drawn reads otherwise in `seconds`.
pub(super) fn rolls_in(seconds: f64) {
    ROLLS.with(|rolls| {
        rolls.set(Some(
            rolls.get().map_or(seconds, |soonest| soonest.min(seconds)),
        ))
    });
}

/// [`ago`] for an age that grows with the clock, noting when its text
/// changes: each second under a minute, then each minute, hour or day.
pub(in crate::desktop) fn ago_now(seconds: f64) -> String {
    let age = seconds.max(0.0);
    // A time still ahead reads 0s until it is a second past.
    if seconds < 0.0 {
        rolls_in(1.0 - seconds);
        return ago(seconds);
    }
    let unit = if age < 60.0 {
        1.0
    } else if age < 3_600.0 {
        60.0
    } else if age < 86_400.0 {
        3_600.0
    } else {
        86_400.0
    };
    rolls_in(unit - age % unit);
    ago(seconds)
}

/// When something Core reports only as `age` seconds old began, by
/// this machine's clock to the second: stored in place of the age, which
/// grows with every read, so the label clock ages it. `previous` is what an
/// earlier read gave; within two seconds of it the start is taken as the
/// same, since a read's latency and the rounding move it a little, so an
/// unchanged state compares equal and its label never steps back.
pub(super) fn began(previous: Option<f64>, age: f64) -> f64 {
    began_at(previous, views::now() as f64, age)
}

fn began_at(previous: Option<f64>, now: f64, age: f64) -> f64 {
    let began = (now - age).round();
    previous
        .filter(|previous| (previous - began).abs() <= 2.0)
        .unwrap_or(began)
}

/// An agent card as it arrives, after `previous`: since when it is in its
/// state, not for how long, and its evidence only while the card draws it.
pub(super) fn settle_agent(agent: &mut views::Agent, previous: Option<&views::Agent>) {
    // Only the same state keeps its start; a new one starts afresh.
    let previous = previous
        .filter(|previous| previous.state == agent.state)
        .and_then(|previous| previous.state_began);
    agent.state_began = agent
        .state_age_seconds
        .take()
        .map(|age| began(previous, age));
    // Its evidence as drawn: the stale note alone, or nothing.
    let state = crate::desktop::components::AgentState::from_runtime(&agent.state);
    (agent.state_source, agent.evidence) =
        super::agent_status::drawn_evidence(agent.state_source.as_deref(), state, &agent.evidence);
}

/// Members as a view shows them. Core sends the read time as an online
/// agent's `state_since`, and its evidence, on every read; neither is drawn
/// from a view's members (the roster's own copy is).
pub(super) fn quiet_members<'a>(members: impl IntoIterator<Item = &'a mut views::Member>) {
    for member in members {
        member.state_since = None;
        member.evidence.clear();
    }
}

/// A read as it arrives, after `previous`, keeping only what the pane
/// draws, so a read that changes nothing drawn compares equal.
pub(super) fn settle(data: &mut Data) {
    match data {
        Data::Team(team) => quiet_members(&mut team.members),
        Data::Activity(activity) => quiet_members(&mut activity.members),
        Data::Skills(library) => quiet_members(&mut library.agents),
        _ => {}
    }
}

/// Redraws a view once, when the soonest age or day label it drew would
/// read otherwise, so unchanged reads need not redraw it to keep time.
#[derive(Default)]
pub(super) struct Clock(Option<Task<()>>);

impl Clock {
    /// Before a view draws: forget labels drawn elsewhere.
    pub(super) fn begin() {
        ROLLS.with(|rolls| rolls.set(None));
    }

    /// After it drew: wake it when its soonest label changes, unless it is
    /// no longer visible then; it is drawn again once shown. Labels read
    /// the clock in whole seconds, so the wake falls just after the whole
    /// second at which the label turns, never sooner than a tick away.
    pub(super) fn end<V: 'static>(&mut self, visible: Rc<Cell<bool>>, cx: &mut Context<V>) {
        self.0 = ROLLS.with(Cell::take).map(|seconds| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0.0, |now| now.as_secs_f64());
            let wait = wake_after(now, seconds);
            cx.spawn(async move |view, cx| {
                cx.background_executor()
                    .timer(Duration::from_secs_f64(wait))
                    .await;
                if visible.get() {
                    let _ = view.update(cx, |_, cx| cx.notify());
                }
            })
        });
    }
}

/// Seconds from `now` until a label `rolls` seconds away turns: just after
/// the whole second it turns at, since labels read the clock in whole
/// seconds, and never less than a tick.
fn wake_after(now: f64, rolls: f64) -> f64 {
    ((now.floor() + rolls).ceil() - now + 0.02).max(0.05)
}

/// How long ago, in one unit: 40s, 6m, 2h, 3d.
pub(in crate::desktop) fn ago(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3_600 => format!("{}m", seconds / 60),
        3_600..86_400 => format!("{}h", seconds / 3_600),
        _ => format!("{}d", seconds / 86_400),
    }
}

/// How long ago an epoch time was.
pub(super) fn since(at: Option<f64>) -> String {
    at.map(|at| ago_now(views::now() as f64 - at))
        .unwrap_or_default()
}

/// Schedule the clock redraw for an age shown inside a deferred virtualized
/// list (which executes after `Clock::end`), without allocating label text.
pub(super) fn track_since(at: Option<f64>) {
    let Some(at) = at else {
        return;
    };
    let seconds = views::now() as f64 - at;
    if seconds < 0.0 {
        rolls_in(1.0 - seconds);
        return;
    }
    let unit = if seconds < 60.0 {
        1.0
    } else if seconds < 3_600.0 {
        60.0
    } else if seconds < 86_400.0 {
        3_600.0
    } else {
        86_400.0
    };
    rolls_in(unit - seconds % unit);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_parsing_day_names_roll_tracking_and_wake_scheduling_schedule_next_boundaries() {
        // Round-trip input formatting and parsing at an unambiguous local timestamp.
        let t = 1_760_000_000.0;
        let local = Local::at(t).expect("local time");
        let parsed = Local::parse_input(&local.input()).expect("parsed local input");
        assert!((parsed - (t - (t % 60.0))).abs() < 60.0);
        assert_eq!(Local::parse_input("not-a-timestamp"), None);

        // day_name labels Today / Yesterday and schedules midnight roll only for days <= 1.
        let yesterday = Local::at(t - 86_400.0).expect("yesterday");
        let older = Local::at(t - 5.0 * 86_400.0).expect("older");

        Clock::begin();
        assert_eq!(older.day_name(&local), older.date());
        assert_eq!(ROLLS.with(Cell::get), None);

        Clock::begin();
        assert_eq!(local.day_name(&local), "Today");
        assert!(ROLLS.with(Cell::get).is_some_and(|s| s > 0.0));

        Clock::begin();
        assert_eq!(yesterday.day_name(&local), "Yesterday");
        assert!(ROLLS.with(Cell::get).is_some_and(|s| s > 0.0));

        // ago_now records the soonest roll boundary across multiple calls, including future times.
        Clock::begin();
        assert_eq!(ago_now(3_600.0), "1h");
        assert_eq!(ROLLS.with(Cell::get), Some(3_600.0));
        assert_eq!(ago_now(125.0), "2m");
        assert_eq!(ROLLS.with(Cell::get), Some(55.0));
        assert_eq!(ago_now(12.2), "12s");
        assert!((ROLLS.with(Cell::get).unwrap() - 0.8).abs() < 1e-6);

        Clock::begin();
        assert_eq!(ago_now(-2.5), "0s");
        assert!((ROLLS.with(Cell::get).unwrap() - 3.5).abs() < 1e-6);

        // wake_after lands just after the whole second and respects the 50ms minimum tick.
        assert!((wake_after(100.3, 1.0) - 0.72).abs() < 1e-6);
        assert_eq!(wake_after(100.99, 0.0), 0.05);
    }

    #[test]
    fn began_absorbs_two_second_read_jitter_and_quiet_members_clears_volatile_fields() {
        // Within 2 seconds of previous start -> keeps previous so unchanged state compares equal.
        assert_eq!(began_at(Some(1000.0), 1012.0, 10.0), 1000.0);
        assert_eq!(began_at(Some(1000.0), 1008.0, 10.0), 1000.0);
        // Beyond 2 seconds -> adopts new rounded start.
        assert_eq!(began_at(Some(1000.0), 1015.0, 10.0), 1005.0);

        // quiet_members clears volatile state_since and evidence.
        let mut member: views::Member = serde_json::from_value(serde_json::json!({
            "name": "worker",
            "state": "working",
            "state_since": 1_760_000_000.0,
            "evidence": ["noisy poll evidence"],
        }))
        .unwrap();
        quiet_members(std::iter::once(&mut member));
        assert_eq!(member.state_since, None);
        assert!(member.evidence.is_empty());
    }
}
