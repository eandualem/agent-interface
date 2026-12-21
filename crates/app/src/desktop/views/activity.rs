//! Activity: when each standing agent worked over the last hour, today or
//! seven days, one line per agent by machine. A row opens to the swarms the
//! agent ran, the reviews it asked for, the signed-in browsers it held and
//! the commands run for it, each on its own line against the same clock.

use std::collections::{HashMap, HashSet};

use agent_interface_roster::views::{
    Activity, Change, CommandRun, History, Hold, Member, Outcome, ReviewRun, Span, SwarmRun, now,
};
use gpui::{AnyElement, Context, Rgba, SharedString, div, prelude::*, px, relative};

use super::{ViewPane, accounts::runtime_label, clock::Local, line as one_line, list, mono};
use crate::desktop::{
    components::{self as ui, AgentState},
    design::{colors, tokens},
};

/// How far back the view looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Hour,
    Today,
    Week,
}

/// What a pane keeps of its Activity view.
pub(super) struct State {
    choice: Choice,
    /// The local midnight "Today" starts at, kept so the request stays the
    /// same from one read to the next within a day.
    midnight: u64,
    /// The rows and lines that are open, by key.
    open: HashSet<String>,
    /// A read for a newly chosen span is under way: what is held was read
    /// for another span, so no line is drawn from it.
    reading: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            choice: Choice::Today,
            midnight: midnight(),
            open: HashSet::new(),
            reading: false,
        }
    }
}

/// This local day's midnight, in seconds since the Unix epoch.
fn midnight() -> u64 {
    Local::now().day_start().unwrap_or(0.0) as u64
}

impl State {
    /// The span to read.
    pub(super) fn span(&self) -> Span {
        match self.choice {
            Choice::Hour => Span::Hour,
            Choice::Today => Span::Today {
                midnight: self.midnight,
            },
            Choice::Week => Span::Week,
        }
    }

    /// Whether a new local day began since the span was last made, which
    /// changes the request when "Today" is shown.
    pub(super) fn day_rolled(&mut self) -> bool {
        let midnight = midnight();
        let rolled = midnight != self.midnight;
        self.midnight = midnight;
        rolled && self.choice == Choice::Today
    }

    /// A read for the span shown landed. True when lines were held back
    /// for it, so the view is drawn again even if nothing else changed.
    pub(super) fn landed(&mut self) -> bool {
        std::mem::take(&mut self.reading)
    }
}

impl ViewPane {
    fn activity_choose(&mut self, choice: Choice, cx: &mut Context<Self>) {
        if self.activity.choice == choice {
            return;
        }
        self.activity.choice = choice;
        self.activity.midnight = midnight();
        self.activity.reading = self.source.is_some();
        if let Some(source) = &self.source {
            source.set_request(self.request());
        }
        cx.notify();
    }

    fn activity_flip(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.activity.open.remove(key) {
            self.activity.open.insert(key.to_owned());
        }
        cx.notify();
    }
}

/// What a stretch of an agent's line says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tone {
    Work,
    You,
}

impl Tone {
    fn of(state: &str) -> Option<Self> {
        match AgentState::from_runtime(state) {
            AgentState::Working | AgentState::Starting => Some(Self::Work),
            AgentState::NeedsYou | AgentState::Blocked => Some(Self::You),
            _ => None,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Work => "working",
            Self::You => "waiting on you",
        }
    }
}

/// A stretch of an agent's line: when it began and ended (none while it
/// lasts), and what it says.
type Stretch = (f64, Option<f64>, Tone);

/// Where a stretch falls between `start` and `end`, as shares of that span;
/// none when it lies outside.
fn place(began: f64, ended: Option<f64>, start: f64, end: f64) -> Option<(f32, f32)> {
    let to = ended.unwrap_or(end).min(end);
    if to < start || began > end {
        return None;
    }
    let share = |at: f64| ((at.clamp(start, end) - start) / (end - start).max(1.0)) as f32;
    Some((share(began), share(to)))
}

/// The stretches an agent worked or waited on its person between `start`
/// and `end`, from the states observed for it, oldest first: each state
/// lasts until the next observation, the newest until now.
fn stretches(changes: &[&Change], start: f64, end: f64) -> Vec<Stretch> {
    let mut out: Vec<Stretch> = Vec::new();
    for (index, change) in changes.iter().enumerate() {
        let (Some(at), Some(tone)) = (change.at, Tone::of(&change.state)) else {
            continue;
        };
        let next = changes.get(index + 1).and_then(|next| next.at);
        if next.is_some_and(|next| next <= at) || place(at, next, start, end).is_none() {
            continue;
        }
        match out.last_mut() {
            Some((_, ended, last)) if *last == tone && *ended == Some(at) => *ended = next,
            _ => out.push((at, next, tone)),
        }
    }
    out
}

/// An agent that stands on its own, not one a swarm brought.
fn standing(member: &Member) -> bool {
    !matches!(
        member.role.as_deref(),
        Some("swarm_member" | "swarm_coordinator")
    )
}

/// One standing agent's row: its line, and what it ran in the span.
struct Lane<'a> {
    member: &'a Member,
    line: Vec<Stretch>,
    swarms: Vec<&'a SwarmRun>,
    reviews: Vec<&'a ReviewRun>,
    /// The holds of each signed-in browser, by its name.
    browsers: Vec<(&'a str, Vec<&'a Hold>)>,
    /// The runs of each command, by the command as typed.
    commands: Vec<(String, Vec<&'a CommandRun>)>,
}

impl Lane<'_> {
    /// Whether the row opens to anything.
    fn opens(&self) -> bool {
        !(self.swarms.is_empty()
            && self.reviews.is_empty()
            && self.browsers.is_empty()
            && self.commands.is_empty())
    }

    fn runs(&self) -> usize {
        self.commands.iter().map(|(_, runs)| runs.len()).sum()
    }
}

/// A command as typed, on one line: an argument that is empty or holds a
/// space or a quote is quoted, so where each ends can be told.
fn command(run: &CommandRun) -> String {
    let mut typed = run.program.clone();
    for argument in &run.argv {
        typed.push(' ');
        if argument.is_empty() || argument.contains(|ch: char| ch.is_whitespace() || ch == '"') {
            typed.push_str(&format!("{argument:?}"));
        } else {
            typed.push_str(argument);
        }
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

/// The observed states of each agent, oldest first.
fn by_agent(activity: &Activity) -> HashMap<&str, Vec<&Change>> {
    let mut by_agent: HashMap<&str, Vec<&Change>> = HashMap::new();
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

/// A row for every standing agent, by name, with what falls between `start`
/// and `end`.
fn lanes<'a>(
    activity: &'a Activity,
    changes: &HashMap<&str, Vec<&'a Change>>,
    start: f64,
    end: f64,
) -> Vec<Lane<'a>> {
    fn part<'a, T>(part: &'a Result<Vec<T>, &'static str>) -> &'a [T] {
        part.as_deref().unwrap_or(&[])
    }
    let within = |began: f64, ended: Option<f64>| place(began, ended, start, end).is_some();
    let mut lanes: Vec<Lane<'a>> = activity
        .members
        .iter()
        .filter(|member| standing(member))
        .map(|member| {
            let name = member.name.as_str();
            Lane {
                member,
                line: changes
                    .get(name)
                    .map(|changes| stretches(changes, start, end))
                    .unwrap_or_default(),
                swarms: part(&activity.ran.swarms)
                    .iter()
                    .filter(|swarm| swarm.initiator == name && within(swarm.began, swarm.ended))
                    .collect(),
                reviews: part(&activity.ran.reviews)
                    .iter()
                    .filter(|review| review.requester == name && within(review.began, review.ended))
                    .collect(),
                browsers: grouped(
                    part(&activity.ran.holds)
                        .iter()
                        .filter(|hold| hold.agent == name && within(hold.began, hold.ended)),
                    |hold| hold.browser.as_str(),
                ),
                commands: grouped(
                    part(&activity.ran.commands)
                        .iter()
                        .filter(|run| run.agent == name && within(run.began, run.ended)),
                    |run| (run.program.as_str(), run.argv.as_slice()),
                )
                .into_iter()
                .filter_map(|(_, runs)| Some((command(runs.first()?), runs)))
                .collect(),
            }
        })
        .collect();
    lanes.sort_by(|a, b| a.member.name.cmp(&b.member.name));
    lanes
}

/// Where the clock's labels stand, as shares of the span, without "now" at
/// its end.
fn axis(choice: Choice, start: f64, end: f64) -> Vec<(f32, String)> {
    let share = |at: f64| ((at - start) / (end - start).max(1.0)) as f32;
    match choice {
        Choice::Hour => ["60 min", "45", "30", "15"]
            .iter()
            .enumerate()
            .map(|(index, label)| (index as f32 / 4.0, (*label).to_owned()))
            .collect(),
        // Whole hours from midnight, few enough to read apart.
        Choice::Today => {
            let hours = (end - start) / 3_600.0;
            let step = [1.0, 2.0, 3.0, 4.0, 6.0, 12.0]
                .into_iter()
                .find(|step| hours / step <= 5.0)
                .unwrap_or(24.0)
                * 3_600.0;
            (0..)
                .map(|index| start + f64::from(index) * step)
                .take_while(|at| *at < end)
                .filter_map(|at| Some((share(at), Local::at(at)?.time())))
                .collect()
        }
        // Each local day, where it began.
        Choice::Week => {
            let mut days: Vec<(f32, String)> = (0..8)
                .filter_map(|back| {
                    let day = Local::at(end - f64::from(back) * 86_400.0)?;
                    let began = day.day_start()?;
                    (began >= start && began < end).then(|| (share(began), day.weekday()))
                })
                .collect();
            days.sort_by(|a, b| a.0.total_cmp(&b.0));
            days.dedup_by(|a, b| a.1 == b.1);
            days
        }
    }
}

/// What every line of one drawing shares.
struct Frame {
    start: f64,
    end: f64,
    /// The width of the name column.
    name: f32,
    /// Where the clock's faint lines stand.
    grid: Vec<f32>,
    now: Local,
    /// No line is drawn: what is held was read for another span.
    reading: bool,
}

impl Frame {
    fn place(&self, began: f64, ended: Option<f64>) -> Option<(f32, f32)> {
        if self.reading {
            return None;
        }
        place(began, ended, self.start, self.end)
    }

    /// "14:30", with its day when that is not today.
    fn clock(&self, at: f64) -> String {
        match Local::at(at) {
            Some(local) if local.same_day(&self.now) => local.time(),
            Some(local) => format!("{} {}", local.weekday(), local.time()),
            None => String::new(),
        }
    }

    fn when(&self, began: f64, ended: Option<f64>) -> String {
        format!(
            "{} to {}",
            self.clock(began),
            ended.map_or_else(|| "now".to_owned(), |ended| self.clock(ended))
        )
    }

    /// The time cell of a row, with the clock's faint lines.
    fn cell(&self) -> gpui::Div {
        let mut cell = div().relative().flex_1().min_w_0().h_full();
        for share in &self.grid {
            cell = cell.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(*share))
                    .w(px(tokens().size.hairline))
                    .bg(ui::rule()),
            );
        }
        cell
    }
}

/// A mark on a time cell, saying what it is when pointed at.
fn bar(
    id: String,
    at: (f32, f32),
    top: f32,
    height: f32,
    color: Rgba,
    tip: String,
) -> impl IntoElement {
    div()
        .id(SharedString::from(id))
        .absolute()
        .top(px(top))
        .left(relative(at.0))
        .w(relative(at.1 - at.0))
        .min_w(px(tokens().size.activity_strip))
        .h(px(height))
        .rounded(px(height / 2.0))
        .bg(color)
        .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into())
}

/// The colour of something an agent ran that is not an agent: a browser, a
/// command.
fn plain() -> Rgba {
    Rgba {
        a: 0.5,
        ..colors().text
    }
}

fn tone_color(tone: Tone) -> Rgba {
    match tone {
        Tone::Work => colors().accent,
        Tone::You => colors().attention,
    }
}

fn chevron(open: bool) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    div().flex_shrink_0().child(ui::icon(
        if open {
            "chevron-down"
        } else {
            "chevron-right"
        },
        t.size.icon,
        c.muted,
    ))
}

/// A count beside its mark, in the muted mono of an agent's glance counts.
fn counted(mark: impl IntoElement, count: usize) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(t.space.s2 + 1.0))
        .child(mark)
        .child(ui::text(
            mono(count.to_string()).text_color(c.muted),
            &t.text.key,
        ))
}

fn glance(name: &str) -> gpui::Svg {
    ui::icon(name, tokens().size.glance_icon, colors().muted)
}

/// Muted words after a line's name.
fn note(words: impl Into<SharedString>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex_shrink_0()
            .whitespace_nowrap()
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(words.into())
}

/// A line under an opened agent.
struct Sub {
    /// Its id, and what opens under it when it opens.
    key: String,
    indent: f32,
    height: f32,
    lead: Option<AnyElement>,
    word: String,
    mono: bool,
    note: Option<AnyElement>,
    /// Whether it is open, when it opens.
    open: Option<bool>,
    marks: gpui::Div,
}

fn sub(sub: Sub, frame: &Frame, cx: &mut Context<ViewPane>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let word = if sub.mono {
        ui::text(mono(sub.word), &t.text.key)
    } else {
        ui::text(
            div()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(sub.word),
            &t.text.status,
        )
    };
    let left = div()
        .flex_shrink_0()
        .w(px(frame.name))
        .pl(px(sub.indent))
        .flex()
        .items_center()
        .gap(px(t.space.s8))
        .children(sub.lead)
        .child(word.min_w_0().text_color(c.text_2))
        .children(sub.note)
        .child(div().flex_1())
        .children(sub.open.map(chevron));
    let row = div()
        .id(SharedString::from(format!("activity-{}", sub.key)))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(t.space.s12))
        .h(px(sub.height))
        .px(px(t.space.s14))
        .rounded(px(t.radius.row))
        .child(left)
        .child(sub.marks);
    match sub.open {
        Some(_) => {
            let key = sub.key;
            row.cursor_pointer()
                .hover(|el| el.bg(colors().hover))
                .on_click(cx.listener(move |pane, _, _, cx| pane.activity_flip(&key, cx)))
                .into_any_element()
        }
        None => row.into_any_element(),
    }
}

/// The marks of several stretches on one line under an agent.
fn marks<T>(
    frame: &Frame,
    key: &str,
    items: &[&T],
    stretch: impl Fn(&T) -> (f64, Option<f64>),
    color: impl Fn(&T) -> Rgba,
    tip: impl Fn(&T) -> String,
) -> gpui::Div {
    let t = tokens();
    let height = t.size.activity_bar;
    let mut cell = frame.cell();
    for (index, item) in items.iter().enumerate() {
        let (began, ended) = stretch(item);
        if let Some(at) = frame.place(began, ended) {
            cell = cell.child(bar(
                format!("activity-{key}-{index}"),
                at,
                (t.size.activity_sub - height) / 2.0,
                height,
                color(item),
                tip(item),
            ));
        }
    }
    cell
}

/// How a command stands: only an exit with code 0 passed.
fn run_word(run: &CommandRun) -> &'static str {
    match (run.ended, run.outcome) {
        (None, _) => "running",
        (_, Outcome::Passed) => "passed",
        (_, Outcome::Failed) => "failed",
        (_, Outcome::Stopped) => "stopped",
        (_, Outcome::Unknown) => "outcome not known",
    }
}

/// What a review came to, and whether it failed.
fn verdict(review: &ReviewRun) -> (&'static str, bool) {
    match (review.verdict.as_deref(), review.state.as_str()) {
        (Some("approve"), _) => ("approved", false),
        (Some("request_changes"), _) => ("changes requested", false),
        (_, "failed") => ("failed", true),
        (_, "cancelled") => ("stopped", false),
        (_, "lost") => ("lost, outcome not known", false),
        (_, "queued") => ("waiting", false),
        (_, "completed") => ("no verdict", false),
        // A state this version does not know, of a review that has ended.
        _ if review.ended.is_some() && review.state != "running" => ("ended", false),
        _ => ("running", false),
    }
}

/// Everything under an opened agent.
fn opened(
    pane: &ViewPane,
    lane: &Lane<'_>,
    changes: &HashMap<&str, Vec<&Change>>,
    frame: &Frame,
    cx: &mut Context<ViewPane>,
) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let name = lane.member.name.as_str();
    let is_open = |key: &str| pane.activity.open.contains(key);
    let (first, second, third) = (
        t.space.s28,
        t.space.s28 + t.space.s20 + 1.0,
        t.space.s28 + 2.0 * (t.space.s20 + 1.0),
    );
    let mut column = div().flex_shrink_0().flex().flex_col().pb(px(t.space.s8));

    if !lane.swarms.is_empty() {
        let swarm_tip = |swarm: &SwarmRun| {
            let agents = match swarm.members.len() {
                0 => String::new(),
                1 => ", 1 agent".to_owned(),
                count => format!(", {count} agents"),
            };
            format!(
                "{}{agents}, {}",
                swarm.name,
                frame.when(swarm.began, swarm.ended)
            )
        };
        let key = format!("{name}/swarms");
        let open = is_open(&key);
        column = column.child(sub(
            Sub {
                marks: marks(
                    frame,
                    &key,
                    &lane.swarms,
                    |swarm| (swarm.began, swarm.ended),
                    |_| c.info,
                    swarm_tip,
                ),
                indent: first,
                height: t.size.activity_sub,
                lead: Some(glance("users").into_any_element()),
                word: "Swarms".into(),
                mono: false,
                note: Some(note(lane.swarms.len().to_string()).into_any_element()),
                open: Some(open),
                key,
            },
            frame,
            cx,
        ));
        for swarm in lane.swarms.iter().filter(|_| open) {
            let key = format!("{name}/swarms/{}", swarm.name);
            let open = is_open(&key);
            // Core keeps a swarm's members only while it runs.
            let crew = !swarm.members.is_empty();
            column = column.child(sub(
                Sub {
                    marks: marks(
                        frame,
                        &key,
                        &[*swarm],
                        |swarm| (swarm.began, swarm.ended),
                        |_| c.info,
                        swarm_tip,
                    ),
                    indent: second,
                    height: t.size.activity_sub,
                    lead: None,
                    word: swarm.name.clone(),
                    mono: false,
                    note: crew
                        .then(|| counted(glance("users"), swarm.members.len()).into_any_element()),
                    open: crew.then_some(open),
                    key: key.clone(),
                },
                frame,
                cx,
            ));
            for member in swarm.members.iter().filter(|_| open) {
                let height = t.size.activity_bar / 2.0;
                let top = (t.size.activity_sub - t.space.s2 - height) / 2.0;
                let key = format!("{key}/{}", member.name);
                let mut cell = frame.cell();
                if let Some((from, to)) = frame.place(swarm.began, swarm.ended) {
                    cell = cell.child(
                        div()
                            .absolute()
                            .top(px(top))
                            .left(relative(from))
                            .w(relative(to - from))
                            .h(px(height))
                            .rounded(px(height / 2.0))
                            .bg(ui::rule()),
                    );
                }
                let worked = changes
                    .get(member.name.as_str())
                    .map(|changes| stretches(changes, swarm.began.max(frame.start), frame.end))
                    .unwrap_or_default();
                for (index, (began, ended, tone)) in worked.into_iter().enumerate() {
                    if let Some(at) = frame.place(began.max(swarm.began), ended) {
                        cell = cell.child(bar(
                            format!("activity-{key}-{index}"),
                            at,
                            top,
                            height,
                            tone_color(tone),
                            format!("{}, {}", tone.word(), frame.when(began, ended)),
                        ));
                    }
                }
                let status = pane.agents.get(&member.name);
                column = column.child(sub(
                    Sub {
                        marks: cell,
                        indent: third,
                        height: t.size.activity_sub - t.space.s2,
                        lead: Some(
                            ui::agent_symbol(ui::shown_state(status.state, status.stale))
                                .into_any_element(),
                        ),
                        word: if member.role.is_empty() {
                            member.name.clone()
                        } else {
                            member.role.replace('_', " ")
                        },
                        mono: false,
                        note: member
                            .model
                            .clone()
                            .map(|model| note(model).into_any_element()),
                        open: None,
                        key,
                    },
                    frame,
                    cx,
                ));
            }
        }
    }

    if !lane.reviews.is_empty() {
        let review_color = |review: &ReviewRun| {
            if verdict(review).1 {
                c.attention
            } else {
                c.info
            }
        };
        let review_tip = |review: &ReviewRun| {
            format!(
                "{}, {}, {}",
                runtime_label(&review.runtime),
                verdict(review).0,
                frame.when(review.began, review.ended)
            )
        };
        let key = format!("{name}/reviews");
        let open = is_open(&key);
        column = column.child(sub(
            Sub {
                marks: marks(
                    frame,
                    &key,
                    &lane.reviews,
                    |review| (review.began, review.ended),
                    review_color,
                    review_tip,
                ),
                indent: first,
                height: t.size.activity_sub,
                lead: Some(ui::review_mark(c.muted).into_any_element()),
                word: "Reviews".into(),
                mono: false,
                note: Some(note(lane.reviews.len().to_string()).into_any_element()),
                open: Some(open),
                key: key.clone(),
            },
            frame,
            cx,
        ));
        for (index, review) in lane.reviews.iter().enumerate().filter(|_| open) {
            let (words, failed) = verdict(review);
            column = column.child(sub(
                Sub {
                    marks: marks(
                        frame,
                        &format!("{key}/{index}"),
                        &[*review],
                        |review| (review.began, review.ended),
                        review_color,
                        review_tip,
                    ),
                    indent: second,
                    height: t.size.activity_sub,
                    lead: None,
                    word: runtime_label(&review.runtime).to_owned(),
                    mono: false,
                    note: Some(
                        note(words)
                            .when(failed, |el| el.text_color(c.attention_text))
                            .into_any_element(),
                    ),
                    open: None,
                    key: format!("{key}/{index}"),
                },
                frame,
                cx,
            ));
        }
    }

    if !lane.browsers.is_empty() {
        let hold_tip =
            |hold: &Hold| format!("{}, {}", hold.browser, frame.when(hold.began, hold.ended));
        let key = format!("{name}/browser");
        let open = is_open(&key);
        let all: Vec<&Hold> = lane
            .browsers
            .iter()
            .flat_map(|(_, holds)| holds.iter().copied())
            .collect();
        column = column.child(sub(
            Sub {
                marks: marks(
                    frame,
                    &key,
                    &all,
                    |hold| (hold.began, hold.ended),
                    |_| plain(),
                    hold_tip,
                ),
                indent: first,
                height: t.size.activity_sub,
                lead: Some(glance("globe").into_any_element()),
                word: "Browser".into(),
                mono: false,
                note: Some(note(lane.browsers.len().to_string()).into_any_element()),
                open: Some(open),
                key: key.clone(),
            },
            frame,
            cx,
        ));
        for (index, (browser, holds)) in lane.browsers.iter().enumerate().filter(|_| open) {
            column = column.child(sub(
                Sub {
                    marks: marks(
                        frame,
                        &format!("{key}/{index}"),
                        holds,
                        |hold| (hold.began, hold.ended),
                        |_| plain(),
                        hold_tip,
                    ),
                    indent: second,
                    height: t.size.activity_sub,
                    lead: None,
                    word: (*browser).to_owned(),
                    mono: true,
                    note: None,
                    open: None,
                    key: format!("{key}/{index}"),
                },
                frame,
                cx,
            ));
        }
    }

    if !lane.commands.is_empty() {
        let run_color = |run: &CommandRun| {
            if run.outcome == Outcome::Failed {
                c.attention
            } else {
                plain()
            }
        };
        let run_tip = |run: &CommandRun| {
            format!(
                "{}, {}, {}",
                command(run),
                run_word(run),
                frame.when(run.began, run.ended)
            )
        };
        let key = format!("{name}/runs");
        let open = is_open(&key);
        let all: Vec<&CommandRun> = lane
            .commands
            .iter()
            .flat_map(|(_, runs)| runs.iter().copied())
            .collect();
        column = column.child(sub(
            Sub {
                marks: marks(
                    frame,
                    &key,
                    &all,
                    |run| (run.began, run.ended),
                    run_color,
                    run_tip,
                ),
                indent: first,
                height: t.size.activity_sub,
                lead: Some(glance("terminal").into_any_element()),
                word: "Runs".into(),
                mono: false,
                note: Some(note(all.len().to_string()).into_any_element()),
                open: Some(open),
                key: key.clone(),
            },
            frame,
            cx,
        ));
        for (index, (typed, runs)) in lane.commands.iter().enumerate().filter(|_| open) {
            column = column.child(sub(
                Sub {
                    marks: marks(
                        frame,
                        &format!("{key}/{index}"),
                        runs,
                        |run| (run.began, run.ended),
                        run_color,
                        run_tip,
                    ),
                    indent: second,
                    height: t.size.activity_sub,
                    lead: None,
                    word: typed.clone(),
                    mono: true,
                    note: (runs.len() > 1).then(|| note(runs.len().to_string()).into_any_element()),
                    open: None,
                    key: format!("{key}/{index}"),
                },
                frame,
                cx,
            ));
        }
    }
    column
}

/// One agent's row: its state now, its name over its CLI and model, what
/// the row holds while it is closed, and its line.
fn agent_row(
    pane: &ViewPane,
    lane: &Lane<'_>,
    frame: &Frame,
    open: bool,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let member = lane.member;
    let status = pane.agents.get(&member.name);
    let opens = lane.opens();
    let runtime = runtime_label(&member.runtime);
    let under = match member.model.as_deref() {
        Some(model) if !model.is_empty() => format!("{runtime} · {model}"),
        _ => runtime.to_owned(),
    };
    // The counts give way before the name does.
    let hints = (opens && !open && frame.name >= t.size.activity_name).then(|| {
        let slot = |mark: AnyElement, count: usize| {
            div()
                .flex_shrink_0()
                .w(px(t.size.activity_hint))
                .flex()
                .children((count > 0).then(|| counted(mark, count)))
        };
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s2))
            .child(slot(glance("users").into_any_element(), lane.swarms.len()))
            .child(slot(
                ui::review_mark(c.muted).into_any_element(),
                lane.reviews.len(),
            ))
            .child(slot(
                glance("globe").into_any_element(),
                lane.browsers.len(),
            ))
            .child(slot(glance("terminal").into_any_element(), lane.runs()))
    });
    let left = div()
        .flex_shrink_0()
        .w(px(frame.name))
        .flex()
        .items_center()
        .gap(px(t.space.s10))
        .child(ui::agent_symbol(ui::shown_state(
            status.state,
            status.stale,
        )))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    ui::text(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c.text),
                        &t.text.row,
                    )
                    .child(member.name.clone()),
                )
                .child(
                    ui::text(
                        div()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c.muted),
                        &t.text.meta,
                    )
                    .child(under),
                ),
        )
        .children(hints)
        .children(opens.then(|| chevron(open)));

    // The line and the strip under it, centred in the row together.
    let (line, strip) = (t.size.activity_line, t.size.activity_strip);
    let gap = t.space.s4 + 1.0;
    let top = (t.size.activity_row - line - gap - strip) / 2.0;
    let id = format!("activity-{}", member.name);
    let mut cell = frame.cell().child(
        div()
            .absolute()
            .left_0()
            .right_0()
            .top(px(top))
            .h(px(line))
            .rounded(px(line / 2.0))
            .bg(ui::rule()),
    );
    for (index, (began, ended, tone)) in lane.line.iter().enumerate() {
        if let Some(at) = frame.place(*began, *ended) {
            cell = cell.child(bar(
                format!("{id}-line-{index}"),
                at,
                top,
                line,
                tone_color(*tone),
                format!("{}, {}", tone.word(), frame.when(*began, *ended)),
            ));
        }
    }
    // Under the line: when it had agents of its own running.
    let ran = lane
        .swarms
        .iter()
        .map(|swarm| (swarm.began, swarm.ended))
        .chain(
            lane.reviews
                .iter()
                .map(|review| (review.began, review.ended)),
        );
    for (began, ended) in ran {
        if let Some((from, to)) = frame.place(began, ended) {
            cell = cell.child(
                div()
                    .absolute()
                    .top(px(top + line + gap))
                    .left(relative(from))
                    .w(relative(to - from))
                    .min_w(px(strip))
                    .h(px(strip))
                    .rounded(px(strip / 2.0))
                    .bg(c.info),
            );
        }
    }
    let row = div()
        .id(SharedString::from(id))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(t.space.s12))
        .h(px(t.size.activity_row))
        .px(px(t.space.s14))
        .rounded(px(t.radius.row))
        .child(left)
        .child(cell);
    if !opens {
        return row.into_any_element();
    }
    let key = member.name.clone();
    row.cursor_pointer()
        .hover(|el| el.bg(colors().hover))
        .on_click(cx.listener(move |pane, _, _, cx| pane.activity_flip(&key, cx)))
        .into_any_element()
}

/// The machines' headings and whose rows stand under each: this machine
/// first, then the others by name, then agents never started anywhere.
fn by_machine<'a, 'b>(
    pane: &ViewPane,
    lanes: &'b [Lane<'a>],
) -> Vec<((u8, String), Vec<&'b Lane<'a>>)> {
    let local = pane.agents.local_machine_id();
    let mut groups: Vec<((u8, String), Vec<&'b Lane<'a>>)> = Vec::new();
    for lane in lanes {
        let heading = match &lane.member.machine {
            Some(machine) if local.as_deref().is_none_or(|local| local == machine.id) => {
                (0, pane.agents.machine_display_name(machine))
            }
            Some(machine) => (1, pane.agents.machine_display_name(machine)),
            None => (2, "Never started".to_owned()),
        };
        match groups.iter_mut().find(|(known, _)| *known == heading) {
            Some((_, group)) => group.push(lane),
            None => groups.push((heading, vec![lane])),
        }
    }
    groups.sort_by(|a, b| a.0.cmp(&b.0));
    groups
}

/// The clock above the rows: its labels over the lines they name.
fn head(
    pane: &ViewPane,
    frame: &Frame,
    labels: Vec<(f32, String)>,
    width: f32,
    cx: &Context<ViewPane>,
) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    // A narrow clock names only its ends, so its labels never run together.
    let narrow = width < t.size.activity_axis;
    let mut axis = ui::text(
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .font_family(t.font.mono.clone())
            .text_color(c.muted),
        &t.text.key,
    );
    let label = || div().absolute().top_0().h_full().flex().items_center();
    for (index, (share, text)) in labels.into_iter().enumerate() {
        // A label that would run into "now" gives way to it.
        // A mono glyph advances six tenths of its size.
        let needs = t.size.activity_label + text.chars().count() as f32 * t.text.key.size * 0.6;
        if (1.0 - share) * width < needs || (narrow && index > 0) {
            continue;
        }
        axis = axis.child(label().left(relative(share)).child(text));
    }
    div()
        .relative()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(t.space.s12))
        .h(px(t.size.activity_sub))
        .px(px(t.space.s8 + t.space.s14))
        .child(super::listing::measure(&pane.axis, &cx.entity()))
        .child(div().flex_shrink_0().w(px(frame.name)))
        .child(axis.child(label().right_0().child("now")))
}

/// What the colours say, and what could not be read.
fn foot(pane: &ViewPane, activity: &Activity, cx: &mut Context<ViewPane>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let swatch = |color: Rgba, height: f32, label: &'static str| {
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .child(
                div()
                    .w(px(t.space.s10))
                    .h(px(height))
                    .rounded(px(height / 2.0))
                    .bg(color),
            )
            .child(label)
    };
    let mut missing: Vec<String> = Vec::new();
    match &activity.history {
        History::Failed(error) => missing.push(format!("States could not be read: {error}")),
        History::Observed {
            complete: false, ..
        } => missing.push("The oldest states were not read".into()),
        History::Observed { .. } => {}
    }
    for (what, failed) in [
        ("Swarms", activity.ran.swarms.is_err()),
        ("Reviews", activity.ran.reviews.is_err()),
        ("Browsers", activity.ran.holds.is_err()),
        ("Runs", activity.ran.commands.is_err()),
    ] {
        if failed {
            missing.push(format!("{what} could not be read"));
        }
    }
    if pane.agents.observed() && pane.agents.active().is_none() {
        missing.push("Current agent status is unavailable".into());
    }
    let mut foot = ui::text(
        div()
            .flex_shrink_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(t.space.s16))
            .gap_y(px(t.space.s4))
            .px(px(t.space.s20))
            .py(px(t.space.s10))
            .border_t(px(t.size.hairline))
            .border_color(ui::rule())
            .text_color(c.muted),
        &t.text.meta,
    )
    .child(swatch(c.accent, t.space.s4, "working"))
    .child(swatch(c.attention, t.space.s4, "waiting on you"))
    .child(swatch(c.info, t.size.activity_strip, "agents it ran"));
    for words in missing {
        foot = foot.child(
            div()
                .min_w_0()
                .text_color(c.attention_text)
                .child(super::selection::text(pane, &words, cx)),
        );
    }
    foot
}

pub(super) fn body(pane: &ViewPane, activity: &Activity, cx: &mut Context<ViewPane>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let state = &pane.activity;
    let end = now() as f64;
    let start = state.span().start(end as u64) as f64;

    // The name column gives way in a narrow pane, so the lines keep room.
    let inner = pane.axis.get() - 2.0 * (t.space.s8 + t.space.s14) - t.space.s12;
    let name = if pane.axis.get() > 0.0 {
        t.size.activity_name.min(inner * 0.45)
    } else {
        t.size.activity_name
    };
    let labels = axis(state.choice, start, end);
    let frame = Frame {
        start,
        end,
        name,
        grid: labels.iter().map(|(share, _)| *share).collect(),
        now: Local::now(),
        reading: state.reading,
    };
    // Everything moves left as time passes: draw again a pixel later.
    let pixel = (end - start) / f64::from((inner - name).max(1.0));
    super::rolls_in(pixel.clamp(1.0, 60.0));

    let mut segments = ui::segments();
    for (choice, id, label) in [
        (Choice::Hour, "activity-hour", "Last hour"),
        (Choice::Today, "activity-today", "Today"),
        (Choice::Week, "activity-week", "7 days"),
    ] {
        segments = segments.child(
            ui::segment(id, label, choice == state.choice)
                .on_click(cx.listener(move |pane, _, _, cx| pane.activity_choose(choice, cx))),
        );
    }
    let stale = div()
        .flex()
        .items_center()
        .gap(px(t.space.s6))
        .child(ui::dot(c.muted))
        .child("stale");
    let header = ui::quick_header("Activity")
        .child(div().flex_1())
        .when(pane.error.is_some(), |el| el.child(stale))
        .child(segments);

    let changes = by_agent(activity);
    let lanes = lanes(activity, &changes, start, end);
    let multi_machine = pane.agents.is_multi_machine(&activity.members);
    let mut rows = list("activity-rows");
    if lanes.is_empty() {
        rows = rows.child(
            ui::text(
                div()
                    .px(px(t.space.s14))
                    .py(px(t.space.s10))
                    .text_color(c.muted),
                &t.text.status,
            )
            .child("No agents yet."),
        );
    }
    for ((rank, machine), group) in by_machine(pane, &lanes) {
        if multi_machine {
            rows = rows.child(
                ui::text(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .h(px(t.space.s28))
                        .px(px(t.space.s14))
                        .mt(px(t.space.s4))
                        .text_color(c.muted),
                    &t.text.label,
                )
                .child(glance(if rank == 0 { "laptop" } else { "server" }))
                .child(machine.to_uppercase()),
            );
        }
        for lane in group {
            let open = lane.opens() && state.open.contains(&lane.member.name);
            rows = rows.child(agent_row(pane, lane, &frame, open, cx));
            if open {
                rows = rows.child(opened(pane, lane, &changes, &frame, cx));
            }
        }
    }
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(header)
        .child(head(pane, &frame, labels, inner - name, cx))
        .child(rows)
        .child(foot(pane, activity, cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use agent_interface_roster::views::Ran;

    use super::*;

    fn change(id: i64, state: &str, at: f64) -> Change {
        Change {
            id,
            agent: "lead".into(),
            state: state.into(),
            reason: None,
            at: Some(at),
        }
    }

    #[test]
    fn only_what_core_confirms_reads_as_passed_or_running() {
        let run = |outcome, ended| CommandRun {
            outcome,
            ended,
            ..CommandRun::default()
        };
        assert_eq!(run_word(&run(Outcome::Unknown, None)), "running");
        assert_eq!(run_word(&run(Outcome::Passed, Some(1.0))), "passed");
        assert_eq!(run_word(&run(Outcome::Stopped, Some(1.0))), "stopped");
        assert_eq!(
            run_word(&run(Outcome::Unknown, Some(1.0))),
            "outcome not known"
        );
        let review = |state: &str, ended| ReviewRun {
            state: state.into(),
            ended,
            ..ReviewRun::default()
        };
        assert_eq!(verdict(&review("running", None)).0, "running");
        assert_eq!(verdict(&review("cancelled", Some(1.0))).0, "stopped");
        assert_eq!(
            verdict(&review("lost", Some(1.0))).0,
            "lost, outcome not known"
        );
        assert_eq!(verdict(&review("paused", Some(1.0))).0, "ended");
    }

    #[test]
    fn commands_with_different_arguments_are_listed_apart() {
        let run = |argv: &[&str]| CommandRun {
            agent: "lead".into(),
            program: "git".into(),
            argv: argv.iter().map(|argument| (*argument).to_owned()).collect(),
            began: 10.0,
            ended: Some(11.0),
            ..CommandRun::default()
        };
        let activity = Activity {
            members: vec![Member {
                name: "lead".into(),
                ..Member::default()
            }],
            ran: Ran {
                commands: Ok(vec![
                    run(&["add", "file one"]),
                    run(&["add", "file", "one"]),
                ]),
                ..Ran::default()
            },
            ..Activity::default()
        };
        let lanes = lanes(&activity, &by_agent(&activity), 0.0, 100.0);
        let names: Vec<&str> = lanes[0]
            .commands
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert_eq!(names, ["git add file one", "git add \"file one\""]);
    }

    #[test]
    fn a_line_draws_working_and_waiting_on_you_until_the_next_state_seen() {
        let seen = [
            // Began before the span, and seen again unchanged: one stretch.
            change(1, "busy", 50.0),
            change(2, "busy", 120.0),
            change(3, "idle", 150.0),
            change(4, "waiting_for_human", 160.0),
            change(5, "busy", 180.0),
        ];
        let seen: Vec<&Change> = seen.iter().collect();
        assert_eq!(
            stretches(&seen, 100.0, 200.0),
            [
                (50.0, Some(150.0), Tone::Work),
                (160.0, Some(180.0), Tone::You),
                // The newest state lasts until now.
                (180.0, None, Tone::Work),
            ]
        );
        // What ended before the span is not drawn.
        assert_eq!(stretches(&seen, 155.0, 200.0).len(), 2);
        assert_eq!(place(50.0, Some(150.0), 100.0, 200.0), Some((0.0, 0.5)));
        assert_eq!(place(180.0, None, 100.0, 200.0), Some((0.8, 1.0)));
        assert_eq!(place(10.0, Some(90.0), 100.0, 200.0), None);
    }

    #[test]
    fn a_row_is_a_standing_agent_with_what_it_ran_in_the_span() {
        let member = |name: &str, role: &str| Member {
            name: name.into(),
            role: Some(role.into()),
            ..Member::default()
        };
        let swarm = |name: &str, began: f64, ended: Option<f64>| SwarmRun {
            name: name.into(),
            initiator: "lead".into(),
            began,
            ended,
            members: Vec::new(),
        };
        let run = |agent: &str, program: &str, began: f64| CommandRun {
            agent: agent.into(),
            program: program.into(),
            argv: vec!["test".into()],
            began,
            ended: Some(began + 5.0),
            ..CommandRun::default()
        };
        let activity = Activity {
            members: vec![
                member("other", "main"),
                member("lead", "main"),
                member("lead-coder", "swarm_member"),
                member("lead-coordinator", "swarm_coordinator"),
            ],
            history: History::default(),
            ran: Ran {
                swarms: Ok(vec![
                    swarm("fix", 120.0, None),
                    swarm("old", 10.0, Some(90.0)),
                ]),
                // A part that could not be read leaves the others.
                reviews: Err("unavailable"),
                // Newest first, as read.
                commands: Ok(vec![
                    run("lead", "cargo", 170.0),
                    run("other", "cargo", 160.0),
                    run("lead", "make", 150.0),
                    run("lead", "cargo", 110.0),
                ]),
                holds: Ok(Vec::new()),
            },
        };
        let lanes = lanes(&activity, &by_agent(&activity), 100.0, 200.0);
        let names: Vec<&str> = lanes.iter().map(|lane| lane.member.name.as_str()).collect();
        assert_eq!(names, ["lead", "other"]);
        let lead = &lanes[0];
        assert!(lead.opens());
        let swarms: Vec<&str> = lead
            .swarms
            .iter()
            .map(|swarm| swarm.name.as_str())
            .collect();
        assert_eq!(swarms, ["fix"]);
        assert!(lead.reviews.is_empty());
        // The runs of one command share a line, in the order commands first ran.
        let commands: Vec<(&str, usize)> = lead
            .commands
            .iter()
            .map(|(typed, runs)| (typed.as_str(), runs.len()))
            .collect();
        assert_eq!(commands, [("cargo test", 2), ("make test", 1)]);
        assert_eq!(lead.runs(), 3);
        assert_eq!(lanes[1].runs(), 1);
    }
}
