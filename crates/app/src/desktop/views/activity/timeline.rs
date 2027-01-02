//! What Activity draws, before it is drawn: which agents get a row and in
//! what order, the marks on each, where the span starts and what its clock
//! says.

use std::collections::HashMap;

use agent_interface_roster::views::{
    Activity, Change, CommandRun, History, Hold, Member, ReviewRun, SwarmMember, SwarmRun,
};

use super::super::{clock::Local, line as one_line};
use super::Choice;
use crate::desktop::components::AgentState;

const HOUR: f64 = 3_600.0;
const DAY: f64 = 24.0 * HOUR;
/// Today begins with the first work after nobody worked for this long.
const QUIET: f64 = 4.0 * HOUR;
/// Begun less than this ago, today reaches back to the work before it.
const EARLY: f64 = 3.0 * HOUR;
/// The finished swarms an opened agent lists before the older ones fold.
const SWARMS: usize = 3;
/// The most of a command, as typed, that is shown.
const COMMAND: usize = 240;

/// What a mark says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tone {
    /// The agent worked.
    Work,
    /// It waited on its person, or what it ran failed.
    You,
    /// An agent it ran was at work.
    Ran,
    /// Something it used or ran that is not an agent.
    Other,
}

impl Tone {
    fn of(state: &str) -> Option<Self> {
        match AgentState::from_runtime(state) {
            AgentState::Working | AgentState::Starting => Some(Self::Work),
            AgentState::NeedsYou | AgentState::Blocked => Some(Self::You),
            _ => None,
        }
    }
}

/// A stretch of time on a row: when it began and ended (none while it
/// lasts), in seconds since the Unix epoch, and what it says.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Mark {
    pub began: f64,
    pub ended: Option<f64>,
    pub tone: Tone,
    /// What it was, when its row does not say.
    pub name: Option<String>,
}

impl Mark {
    pub fn new(began: f64, ended: Option<f64>, tone: Tone) -> Self {
        Self {
            began,
            ended,
            tone,
            name: None,
        }
    }
}

/// The time on show, and the longest pause in it too short to see.
#[derive(Clone, Copy, Debug)]
pub(super) struct Window {
    pub start: f64,
    pub end: f64,
    pub pause: f64,
}

impl Window {
    /// Whether what ended at `ended`, none while it lasts, reaches into this
    /// time. What was read has begun, so one that began a moment after `end`,
    /// a whole second or another machine's clock, is under way now.
    fn holds(&self, ended: Option<f64>) -> bool {
        ended.is_none_or(|ended| ended > self.start)
    }
}

/// `marks` with those of one kind joined where the pause between them is
/// shorter than `pause`; two kinds never join, whatever lies between them.
pub(super) fn joined(mut marks: Vec<Mark>, pause: f64) -> Vec<Mark> {
    marks.sort_by(|a, b| a.began.total_cmp(&b.began));
    let mut out: Vec<Mark> = Vec::new();
    for mark in marks {
        match out.last_mut() {
            Some(last)
                if last.tone == mark.tone
                    && last.ended.is_none_or(|ended| mark.began - ended < pause) =>
            {
                last.ended = last.ended.zip(mark.ended).map(|(a, b)| a.max(b));
            }
            _ => out.push(mark),
        }
    }
    out
}

/// When an agent worked or waited on its person in `window`, from the
/// states observed for it, oldest first: each lasts until the next
/// observation, the newest until now.
fn stretches(changes: &[&Change], window: &Window) -> Vec<Mark> {
    changes
        .iter()
        .enumerate()
        .filter_map(|(index, change)| {
            let (began, tone) = (change.at?, Tone::of(&change.state)?);
            let ended = changes.get(index + 1).and_then(|next| next.at);
            (ended.is_none_or(|ended| ended > began) && window.holds(ended))
                .then(|| Mark::new(began, ended, tone))
        })
        .collect()
}

/// The observed states of each agent, oldest first.
pub(super) type Changes<'a> = HashMap<&'a str, Vec<&'a Change>>;

pub(super) fn by_agent(activity: &Activity) -> Changes<'_> {
    let mut by_agent = Changes::new();
    if let History::Observed { changes, .. } = &activity.history {
        for change in changes {
            by_agent
                .entry(change.agent.as_str())
                .or_default()
                .push(change);
        }
    }
    by_agent
}

/// The agents that stand on their own, not those a swarm brought.
pub(super) fn standing(activity: &Activity) -> impl Iterator<Item = &Member> {
    activity.members.iter().filter(|member| {
        !matches!(
            member.role.as_deref(),
            Some("swarm_member" | "swarm_coordinator")
        )
    })
}

/// Where a choice's span starts when it ends at `end`.
pub(super) fn start(choice: Choice, activity: &Activity, changes: &Changes<'_>, end: f64) -> f64 {
    match choice {
        Choice::Hour => end - HOUR,
        Choice::Today => {
            let day = Window {
                start: end - DAY,
                end,
                pause: 0.0,
            };
            let work = standing(activity)
                .filter_map(|member| changes.get(member.name.as_str()))
                .flat_map(|changes| stretches(changes, &day))
                .filter(|mark| mark.tone == Tone::Work);
            today(work, end)
        }
        // Seven local days, this one the last.
        Choice::Week => Local::at(end)
            .and_then(|now| now.midnight(6))
            .unwrap_or(end - 7.0 * DAY),
    }
}

/// Where today starts, seen from `end`: with the first work after the last
/// quiet stretch, or, while that is early, the run of work before it, from
/// its whole hour. An hour at least, and a day at most or when nobody
/// worked in one.
fn today(work: impl Iterator<Item = Mark>, end: f64) -> f64 {
    let earliest = end - DAY;
    let runs = joined(work.collect(), QUIET);
    let begun = runs
        .iter()
        .rev()
        .find(|run| end - run.began > EARLY)
        .or(runs.first());
    let hour = |at: f64| Local::at(at).map_or(at, |local| local.hour_start());
    begun.map_or(earliest, |run| {
        hour(run.began).min(hour(end) - HOUR).max(earliest)
    })
}

/// One standing agent's row: its line, and what it ran in the span.
pub(super) struct Lane<'a> {
    pub member: &'a Member,
    pub line: Vec<Mark>,
    /// Newest first.
    pub swarms: Vec<Swarm<'a>>,
    /// Oldest first, as the rest are.
    pub reviews: Vec<&'a ReviewRun>,
    /// The holds of each signed-in browser, by its name.
    pub browsers: Vec<(&'a str, Vec<&'a Hold>)>,
    /// The runs of each command, by the command as typed.
    pub commands: Vec<(String, Vec<&'a CommandRun>)>,
    /// When agents it ran were working.
    pub ran: Vec<Mark>,
}

impl Lane<'_> {
    /// Whether the row opens to anything.
    pub fn opens(&self) -> bool {
        !(self.swarms.is_empty()
            && self.reviews.is_empty()
            && self.browsers.is_empty()
            && self.commands.is_empty())
    }

    pub fn runs(&self) -> usize {
        self.commands.iter().map(|(_, runs)| runs.len()).sum()
    }

    /// When it last worked or waited; an agent that still does is latest.
    fn last(&self) -> f64 {
        self.line
            .iter()
            .map(|mark| mark.ended.unwrap_or(f64::INFINITY))
            .fold(f64::NEG_INFINITY, f64::max)
    }
}

/// A swarm an agent ran.
pub(super) struct Swarm<'a> {
    pub run: &'a SwarmRun,
    /// Its agents, the coordinator first, and when each worked or waited.
    /// Core keeps them only while it runs.
    pub crew: Vec<(&'a SwarmMember, Vec<Mark>)>,
    /// When its agents were working: its whole run once Core no longer
    /// knows them.
    pub worked: Vec<Mark>,
}

impl<'a> Swarm<'a> {
    fn new(run: &'a SwarmRun, changes: &Changes<'_>, window: &Window) -> Self {
        let mut crew: Vec<(&SwarmMember, Vec<Mark>)> = run
            .members
            .iter()
            .map(|member| {
                let seen = changes.get(member.name.as_str());
                let mut marks = seen.map_or_else(Vec::new, |seen| stretches(seen, window));
                marks.retain(|mark| mark.ended.is_none_or(|ended| ended > run.began));
                for mark in &mut marks {
                    mark.began = mark.began.max(run.began);
                }
                (member, joined(marks, window.pause))
            })
            .collect();
        crew.sort_by_key(|(member, _)| member.role != "coordinator");
        let worked = if crew.is_empty() {
            vec![Mark::new(run.began, run.ended, Tone::Ran)]
        } else {
            let worked = crew.iter().flat_map(|(_, marks)| marks);
            let worked = worked.filter(|mark| mark.tone == Tone::Work);
            joined(
                worked
                    .map(|mark| Mark::new(mark.began, mark.ended, Tone::Ran))
                    .collect(),
                window.pause,
            )
        };
        Self { run, crew, worked }
    }
}

/// An opened agent's swarms: those running, the longest running first, so a
/// new one moves none; the finished ones it lists, newest first; and the
/// older ones, folded unless `all` are wanted.
pub(super) struct Swarms<'b, 'a> {
    pub running: Vec<&'b Swarm<'a>>,
    pub finished: Vec<&'b Swarm<'a>>,
    pub folded: Vec<&'b Swarm<'a>>,
    /// Whether there are enough for some to fold.
    pub folds: bool,
}

pub(super) fn listed<'b, 'a>(swarms: &'b [Swarm<'a>], all: bool) -> Swarms<'b, 'a> {
    let (mut running, mut finished): (Vec<_>, Vec<_>) =
        swarms.iter().partition(|swarm| swarm.run.ended.is_none());
    running.reverse();
    let folds = finished.len() > SWARMS;
    // The line that folds them takes the place of one.
    let folded = if folds && !all {
        finished.split_off(SWARMS - 1)
    } else {
        Vec::new()
    };
    Swarms {
        running,
        finished,
        folded,
        folds,
    }
}

/// A command as typed, on one line: an argument that is empty or holds a
/// space or a quote is quoted, so where each ends can be told.
pub(super) fn command(run: &CommandRun) -> String {
    let mut typed = run.program.clone();
    for argument in &run.argv {
        typed.push(' ');
        if argument.is_empty() || argument.contains(|ch: char| ch.is_whitespace() || ch == '"') {
            typed.push_str(&format!("{argument:?}"));
        } else {
            typed.push_str(argument);
        }
    }
    if let Some((most, _)) = typed.char_indices().nth(COMMAND) {
        typed.truncate(most);
        typed.push('…');
    }
    one_line(&typed)
}

/// `items`, newest first, under the name each has, in the order the names
/// first appear in time.
fn grouped<'a, T, K: PartialEq>(
    items: impl DoubleEndedIterator<Item = &'a T>,
    name: impl Fn(&'a T) -> K,
) -> Vec<(K, Vec<&'a T>)> {
    let mut groups: Vec<(K, Vec<&'a T>)> = Vec::new();
    for item in items.rev() {
        let name = name(item);
        match groups.iter_mut().find(|(known, _)| *known == name) {
            Some((_, group)) => group.push(item),
            None => groups.push((name, vec![item])),
        }
    }
    groups
}

/// A row for every standing agent that worked or waited on its person in
/// `window`, or ran something there, with what it ran: those that need the
/// person first, then those working, each as `state` says it is now, then
/// by who worked last. One that only ran something has no line of its own.
pub(super) fn lanes<'a>(
    activity: &'a Activity,
    changes: &Changes<'a>,
    window: &Window,
    state: impl Fn(&str) -> AgentState,
) -> Vec<Lane<'a>> {
    fn part<'a, T>(part: &'a Result<Vec<T>, &'static str>) -> &'a [T] {
        part.as_deref().unwrap_or(&[])
    }
    let mut lanes: Vec<(u8, Lane<'a>)> = standing(activity)
        .filter_map(|member| {
            let name = member.name.as_str();
            let line = changes
                .get(name)
                .map_or_else(Vec::new, |seen| stretches(seen, window));
            let line = joined(line, window.pause);
            let swarms: Vec<Swarm<'a>> = part(&activity.ran.swarms)
                .iter()
                .filter(|swarm| swarm.initiator == name && window.holds(swarm.ended))
                .map(|swarm| Swarm::new(swarm, changes, window))
                .collect();
            let reviews: Vec<&ReviewRun> = part(&activity.ran.reviews)
                .iter()
                .filter(|review| {
                    // The name it was asked under can be another agent's now.
                    member.registration_id.as_ref() == Some(&review.requester_id)
                        && window.holds(review.ended)
                })
                .rev()
                .collect();
            let ran = swarms
                .iter()
                .flat_map(|swarm| swarm.worked.iter().cloned())
                .chain(
                    reviews
                        .iter()
                        .map(|review| Mark::new(review.began, review.ended, Tone::Ran)),
                )
                .collect();
            let lane = Lane {
                member,
                line,
                swarms,
                reviews,
                browsers: grouped(
                    part(&activity.ran.holds)
                        .iter()
                        .filter(|hold| hold.agent == name && window.holds(hold.ended)),
                    |hold| hold.browser.as_str(),
                ),
                commands: grouped(
                    part(&activity.ran.commands)
                        .iter()
                        .filter(|run| run.agent == name && window.holds(run.ended)),
                    |run| (run.program.as_str(), run.argv.as_slice()),
                )
                .into_iter()
                .filter_map(|(_, runs)| Some((command(runs.first()?), runs)))
                .collect(),
                ran: joined(ran, window.pause),
            };
            if lane.line.is_empty() && !lane.opens() {
                return None;
            }
            let urgency = match state(name) {
                AgentState::NeedsYou | AgentState::Blocked => 0,
                AgentState::Working | AgentState::Starting => 1,
                _ => 2,
            };
            Some((urgency, lane))
        })
        .collect();
    lanes.sort_by(|(a_urgency, a), (b_urgency, b)| {
        a_urgency
            .cmp(b_urgency)
            .then_with(|| b.last().total_cmp(&a.last()))
            .then_with(|| a.member.name.cmp(&b.member.name))
    });
    lanes.into_iter().map(|(_, lane)| lane).collect()
}

/// The clock's labels before "now": how far from the start each stands on a
/// clock `width` wide, in pixels, and what it says. `glyph` is how wide a
/// character is and `gap` the least between two labels; one that would run
/// into another, or into "now", is left out.
pub(super) fn labels(
    choice: Choice,
    window: &Window,
    width: f32,
    glyph: f32,
    gap: f32,
) -> Vec<(f32, String)> {
    let span = (window.end - window.start).max(1.0);
    let wide = |label: &str| label.chars().count() as f32 * glyph;
    let all: Vec<(f64, String)> = match choice {
        Choice::Hour => ["60 min", "45", "30", "15"]
            .iter()
            .zip(0..)
            .map(|(label, index)| {
                let at = window.start + span * f64::from(index) / 4.0;
                (at, (*label).to_owned())
            })
            .collect(),
        // Whole hours, few enough to read apart.
        Choice::Today => {
            let hours = span / HOUR;
            let step = [1.0, 2.0, 3.0, 4.0, 6.0, 12.0]
                .into_iter()
                .find(|step| {
                    hours / step <= 6.0
                        && f64::from(width) * step / hours >= f64::from(wide("00:00") + gap)
                })
                .unwrap_or(24.0);
            let hour = Local::at(window.start).map_or(window.start, |local| local.hour_start());
            let first = if hour < window.start {
                hour + HOUR
            } else {
                hour
            };
            (0..)
                .map(|index| first + f64::from(index) * step * HOUR)
                .take_while(|at| *at < window.end)
                .filter_map(|at| Some((at, Local::at(at)?.time())))
                .collect()
        }
        // Each local day, where it began.
        Choice::Week => {
            let now = Local::at(window.end);
            (0..=6)
                .rev()
                .filter_map(|back| {
                    let began = now?.midnight(back)?;
                    let day = if back == 0 {
                        "today".to_owned()
                    } else {
                        Local::at(began)?.weekday()
                    };
                    Some((began, day))
                })
                .collect()
        }
    };
    let last = width - wide("now") - gap;
    let mut free = 0.0;
    all.into_iter()
        .filter_map(|(at, label)| {
            let left = ((at - window.start) / span) as f32 * width;
            let right = left + wide(&label);
            (left >= free && right <= last).then(|| {
                free = right + gap;
                (left, label)
            })
        })
        .collect()
}

/// How long something took: "2h 09m", "35m".
pub(super) fn length(seconds: f64) -> String {
    if seconds < 60.0 {
        return "under a minute".into();
    }
    let minutes = (seconds / 60.0).round() as u64;
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes}m"),
        (hours, minutes) => format!("{hours}h {minutes:02}m"),
    }
}

#[cfg(test)]
mod tests;
