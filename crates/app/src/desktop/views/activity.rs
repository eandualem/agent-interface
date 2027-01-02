//! Activity: when each standing agent worked over the last hour, today or
//! seven days, those that need the person or are working first, then by who
//! worked last. An agent that did nothing in that time is not here. A row
//! opens to the swarms the agent ran, the reviews it asked for, the
//! signed-in browsers it held and the commands run for it, each on its own
//! line against the same clock.

use std::collections::HashSet;

use agent_interface_roster::views::{
    Activity, CommandRun, History, Hold, Outcome, ReviewRun, Span, now,
};
use gpui::{AnyElement, Context, Render, Rgba, SharedString, Window, div, prelude::*, px};

use super::{ViewPane, accounts::runtime_label, clock::Local, list, mono, selection};
use crate::desktop::{
    agent_groups::short_name,
    components::{self as ui, AgentState},
    design::{colors, tokens},
    model_name::model_name,
    pane_cards::cli_mark,
};
use timeline::{Lane, Mark, Swarm, Tone, by_agent, command, joined, labels, lanes, length, listed};

mod timeline;

/// How far back the view looks, the shortest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Choice {
    Hour,
    Today,
    Week,
}

/// What a pane keeps of its Activity view.
pub(super) struct State {
    choice: Choice,
    /// The choice what is held was read for.
    held: Choice,
    /// The rows and lines turned from how they come, by key: a running
    /// swarm comes open, everything else closed.
    turned: HashSet<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            choice: Choice::Today,
            held: Choice::Today,
            turned: HashSet::new(),
        }
    }
}

impl State {
    /// The span to read.
    pub(super) fn span(&self) -> Span {
        match self.choice {
            Choice::Hour => Span::Hour,
            Choice::Today => Span::Day,
            Choice::Week => Span::Week,
        }
    }

    /// The choice drawn: the one made, or what is held while a longer one
    /// is still being read.
    fn drawn(&self) -> Choice {
        self.choice.min(self.held)
    }

    /// A read for the choice made landed. True when it was waited for, so
    /// the view is drawn again even if nothing else changed.
    pub(super) fn landed(&mut self) -> bool {
        std::mem::replace(&mut self.held, self.choice) != self.choice
    }

    fn open(&self, key: &str, comes_open: bool) -> bool {
        self.turned.contains(key) != comes_open
    }
}

impl ViewPane {
    fn activity_choose(&mut self, choice: Choice, cx: &mut Context<Self>) {
        if self.activity.choice == choice {
            return;
        }
        self.activity.choice = choice;
        if let Some(source) = &self.source {
            source.set_request(self.request());
        }
        cx.notify();
    }

    fn activity_turn(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.activity.turned.remove(key) {
            self.activity.turned.insert(key.to_owned());
        }
        cx.notify();
    }
}

/// What every line of one drawing shares.
struct Frame {
    window: timeline::Window,
    /// How wide the name column and the time beside it are.
    name: f32,
    time: f32,
    now: Option<Local>,
}

impl Frame {
    /// Where a mark lies on the time: its left edge and its width, `least`
    /// at least, a hair short of what comes after it.
    fn place(&self, began: f64, ended: Option<f64>, least: f32) -> (f32, f32) {
        let (start, end) = (self.window.start, self.window.end);
        let at = |time: f64| {
            ((time.clamp(start, end) - start) / (end - start).max(1.0)) as f32 * self.time
        };
        let (from, to) = (at(began), at(ended.unwrap_or(end)));
        let hair = tokens().size.hairline * 1.5;
        (
            from.min(self.time - least).max(0.0),
            (to - from - hair).max(least),
        )
    }

    /// "14:30", with its day when that is not today.
    fn clock(&self, at: f64) -> String {
        match (Local::at(at), &self.now) {
            (Some(at), Some(now)) if at.same_day(now) => at.time(),
            (Some(at), _) => format!("{} {}", at.weekday(), at.time()),
            (None, _) => String::new(),
        }
    }

    /// Where `marks`, oldest first, lie: each as [`Self::place`] says, but cut
    /// short of the one after it. One too short to see gets a sliver, and
    /// what follows starts that little later where it still ends in time, so
    /// many short ones never take more of the clock than they did. One with
    /// no room left after the bar before it joins that bar, so a bar never
    /// covers the one before it.
    fn placed(&self, marks: &[Mark], least: f32) -> Vec<Placed> {
        let t = tokens();
        let (hair, sliver) = (t.size.hairline * 1.5, t.space.s4);
        let place = |mark: &Mark| self.place(mark.began, mark.ended, least);
        // What was under way at once does lie over one another.
        let follows = |mark: &Mark, next: &Mark| mark.ended.is_some_and(|at| at <= next.began);
        let mut placed: Vec<Placed> = Vec::with_capacity(marks.len());
        for (index, mark) in marks.iter().enumerate() {
            let (mut left, width) = place(mark);
            let mut right = left + width;
            if let Some(next) = marks.get(index + 1).filter(|next| follows(mark, next)) {
                right = right.min(place(next).0 - hair);
            }
            if let (Some(before), Some(last)) = (placed.last_mut(), index.checked_sub(1))
                && follows(&marks[last], mark)
            {
                let after = before.left + before.width + hair;
                if left + width - after < sliver {
                    before.last = index;
                    before.width = before.width.max(right - before.left);
                    before.width = before.width.min(self.time - before.left);
                    continue;
                }
                left = left.max(after);
            }
            placed.push(Placed {
                first: index,
                last: index,
                left,
                width: (right - left).max(sliver).min(self.time - left),
            });
        }
        placed
    }

    /// What a bar standing for `marks` says when pointed at: what each was,
    /// when, and how long it took. Each of a joined bar says what it was
    /// even where its row does, as its colour is lost in the bar's.
    fn when(&self, marks: &[Mark]) -> When {
        let joined = marks.len() > 1;
        let said = |mark: &Mark| Said {
            name: mark
                .name
                .clone()
                .or_else(|| tone_word(mark.tone).filter(|_| joined).map(str::to_owned))
                .map(Into::into),
            times: format!(
                "{} – {}",
                self.clock(mark.began),
                mark.ended
                    .map_or_else(|| "now".to_owned(), |ended| self.clock(ended))
            )
            .into(),
            length: length(mark.ended.unwrap_or(self.window.end) - mark.began).into(),
        };
        When(marks.iter().map(said).collect())
    }

    /// `marks` as bars `height` tall, `top` under the row's edge; each says
    /// when it was, and what where its row does not, when pointed at. Those
    /// that need the person are drawn last, so nothing covers one.
    fn bars(&self, id: &str, marks: &[Mark], top: f32, height: f32, least: f32) -> Vec<AnyElement> {
        let t = tokens();
        let mut bars = self.placed(marks, least);
        let you = |bar: &Placed| {
            marks[bar.first..=bar.last]
                .iter()
                .any(|mark| mark.tone == Tone::You)
        };
        bars.sort_by_key(you);
        let bars = bars.into_iter().map(|bar| {
            let first = &marks[bar.first];
            let color = tone_color(if you(&bar) { Tone::You } else { first.tone });
            let tip = self.when(&marks[bar.first..=bar.last]);
            div()
                .id(SharedString::from(format!("activity-{id}-{}", bar.first)))
                .absolute()
                .top(px(top))
                .left(px(bar.left))
                .w(px(bar.width))
                .h(px(height))
                .rounded(px(t.radius.key.min(height / 2.0).min(bar.width / 2.0)))
                .bg(color)
                .hover(|el| el.bg(ui::mark_pointed(color)))
                .tooltip(move |_, cx| cx.new(|_| tip.clone()).into())
                .into_any_element()
        });
        bars.collect()
    }
}

/// Where a bar lies, and the marks it stands for: those from `first` to
/// `last`, more than one where they lie too close to show apart.
struct Placed {
    first: usize,
    last: usize,
    left: f32,
    width: f32,
}

/// What a bar says when pointed at: a line for each mark it stands for.
#[derive(Clone)]
struct When(Vec<Said>);

/// What a mark was, when, and how long it took.
#[derive(Clone)]
struct Said {
    name: Option<SharedString>,
    times: SharedString,
    length: SharedString,
}

impl Render for When {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let line = |said: &Said| {
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_x(px(t.space.s8))
                .children(said.name.clone())
                .child(said.times.clone())
                .child(div().text_color(c.muted).child(said.length.clone()))
        };
        ui::over_pages(ui::text(ui::menu(), &t.text.status))
            .min_w_0()
            .max_w(px(t.size.plan_peek))
            .flex_col()
            .gap_y(px(t.space.s4))
            .px(px(t.space.s10))
            .py(px(t.space.s6))
            .rounded(px(t.radius.row))
            .children(self.0.iter().map(line))
    }
}

/// What a mark of `tone` was, as the key says, where its colour says more
/// than its row.
fn tone_word(tone: Tone) -> Option<&'static str> {
    match tone {
        Tone::Work => Some("working"),
        Tone::You => Some("waiting on you"),
        Tone::Ran | Tone::Other => None,
    }
}

fn tone_color(tone: Tone) -> Rgba {
    let c = colors();
    match tone {
        Tone::Work => c.accent,
        Tone::You => c.attention,
        Tone::Ran => c.info,
        Tone::Other => ui::mark_quiet(),
    }
}

/// The mark of a kind of thing agents run.
#[derive(Clone, Copy)]
enum Kind {
    Swarm,
    Review,
    Browser,
    Run,
}

impl Kind {
    fn mark(self, size: f32) -> AnyElement {
        let icon = match self {
            Self::Swarm => "users",
            Self::Review => return ui::review_mark(colors().muted, size).into_any_element(),
            Self::Browser => "globe",
            Self::Run => "terminal",
        };
        ui::icon(icon, size, colors().muted).into_any_element()
    }

    /// "1 swarm", "3 reviews".
    fn count(self, count: usize) -> String {
        let word = match self {
            Self::Swarm => "swarm",
            Self::Review => "review",
            Self::Browser => "browser",
            Self::Run => "run",
        };
        format!("{count} {word}{}", if count == 1 { "" } else { "s" })
    }
}

fn chevron(open: bool) -> gpui::Svg {
    let name = if open {
        "chevron-down"
    } else {
        "chevron-right"
    };
    ui::icon(name, tokens().size.icon, colors().muted)
}

/// Words on one line that end in an ellipsis where they do not fit.
fn cut(words: impl IntoElement) -> gpui::Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(words)
}

/// So much more readily that what stands beside it does not give way at all
/// until this has.
const MOST: f32 = 10_000.0;

/// `el`, giving way `times` as readily as what stands beside it.
fn gives(mut el: gpui::Div, times: f32) -> gpui::Div {
    el.style().flex_shrink = Some(times);
    el
}

/// A line under an opened agent.
struct Line {
    key: String,
    /// It belongs to the line above that opened to it.
    nested: bool,
    lead: Option<AnyElement>,
    word: String,
    note: String,
    /// The note says something failed.
    failed: bool,
    /// Whether it is open, when it opens. Open, the lines under it say
    /// what its own marks did.
    open: Option<bool>,
    marks: Vec<Mark>,
    /// While what it belongs to runs, how long that has.
    life: Option<f64>,
    /// What its name says when pointed at.
    tip: Option<String>,
}

impl Line {
    fn new(key: String, kind: Kind, word: impl Into<String>) -> Self {
        Self {
            key,
            nested: false,
            lead: Some(kind.mark(tokens().size.activity_icon)),
            word: word.into(),
            note: String::new(),
            failed: false,
            open: None,
            marks: Vec::new(),
            life: None,
            tip: None,
        }
    }

    fn nested(key: String, word: impl Into<String>) -> Self {
        Self {
            nested: true,
            lead: None,
            ..Self::new(key, Kind::Swarm, word)
        }
    }

    /// Mark everything of its kind on this one line, by when each began:
    /// reviews come as they were asked for, holds browser by browser and runs
    /// command by command, and [`Frame::placed`] needs them by time.
    fn mark_all(&mut self, marks: impl Iterator<Item = Mark>) {
        self.marks = marks.collect();
        self.marks.sort_by(|a, b| a.began.total_cmp(&b.began));
    }

    fn draw(self, pane: &ViewPane, frame: &Frame, cx: &mut Context<ViewPane>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        // An agent of a swarm has its symbol first and stands a little closer.
        let member = self.nested && self.lead.is_some();
        let height = if member {
            t.size.activity_member
        } else {
            t.size.activity_sub
        };
        let indent = if self.nested {
            t.space.s28 + t.size.activity_icon + t.space.s8
        } else {
            t.space.s28
        };
        let word = cut(selection::row_text(pane, &self.word, cx));
        let left = ui::text(
            div()
                .flex_shrink_0()
                .w(px(frame.name))
                .pl(px(indent))
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .text_color(c.muted),
            &t.text.status,
        )
        .children(self.lead)
        .child(ui::text(word.text_color(c.text_2), &t.text.body))
        .when(!self.note.is_empty(), |el| {
            // A model gives way to the agent's name, anything else does not.
            let note = cut(selection::row_text(pane, &self.note, cx));
            let note = gives(note, if member { MOST } else { 0.0 });
            el.child(note.when(self.failed, |el| el.text_color(c.attention_text)))
        })
        .child(div().flex_1())
        .children(self.open.map(chevron))
        .id(SharedString::from(format!("activity-{}-name", self.key)))
        .when_some(self.tip, |el, tip| {
            el.tooltip(move |_, cx| cx.new(|_| ui::Tip::new(tip.clone())).into())
        });

        let bar = t.size.activity_bar;
        let top = (height - bar) / 2.0;
        let mut time = div().relative().flex_1().min_w_0().h_full();
        if let Some(began) = self.life {
            let (from, width) = frame.place(began, None, bar);
            time = time.child(
                div()
                    .absolute()
                    .top(px(top))
                    .left(px(from))
                    .w(px(width))
                    .h(px(bar))
                    .rounded(px(t.radius.key))
                    .bg(ui::wash(false)),
            );
        }
        if self.open != Some(true) {
            let least = bar - t.space.s2;
            time = time.children(frame.bars(&self.key, &self.marks, top, bar, least));
        }
        let row = div()
            .id(SharedString::from(format!("activity-{}", self.key)))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(t.space.s16))
            .h(px(height))
            .px(px(t.space.s14))
            .rounded(px(t.radius.row))
            .child(left)
            .child(time);
        turns(row, self.open.is_some(), self.key, cx)
    }
}

/// `row`, answering to the pointer only when it opens.
fn turns(
    row: gpui::Stateful<gpui::Div>,
    opens: bool,
    key: String,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    if !opens {
        return row.into_any_element();
    }
    row.cursor_pointer()
        .hover(|el| el.bg(ui::wash(false)))
        .on_click(cx.listener(move |pane, event: &gpui::ClickEvent, _, cx| {
            // Selecting its words does not turn it.
            if !pane.selection.borrow().dragged(event) {
                pane.activity_turn(&key, cx);
            }
        }))
        .into_any_element()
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
        (_, "completed") if review.captured => ("answer could not be read", false),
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

/// The lines of an opened agent's swarms, by name: those running open to
/// their agents, and older finished ones fold into one line.
fn swarm_lines(pane: &ViewPane, lane: &Lane<'_>, frame: &Frame) -> Vec<Line> {
    let name = lane.member.name.as_str();
    let more = format!("{name}/more");
    let all = pane.activity.open(&more, false);
    let swarms = listed(&lane.swarms, all);
    let mut lines = Vec::new();
    for swarm in swarms.running.iter().chain(&swarms.finished) {
        let key = format!("{name}/swarms/{}", swarm.run.name);
        let mut line = Line::new(key.clone(), Kind::Swarm, swarm.run.name.as_str());
        line.marks = swarm.worked.clone();
        if swarm.run.ended.is_none() {
            line.tip = Some(format!("Running since {}", frame.clock(swarm.run.began)));
        }
        if swarm.crew.is_empty() {
            lines.push(line);
            continue;
        }
        let open = pane.activity.open(&key, true);
        line.note = swarm.crew.len().to_string();
        line.open = Some(open);
        lines.push(line);
        if open {
            lines.extend(crew_lines(pane, swarm, &key));
        }
    }
    if swarms.folds {
        let word = if all {
            "Fewer".to_owned()
        } else {
            format!("{} more", swarms.folded.len())
        };
        let mut line = Line::new(more, Kind::Swarm, word);
        line.open = Some(all);
        let worked = swarms.folded.iter().flat_map(|swarm| &swarm.worked);
        line.marks = joined(worked.cloned().collect(), frame.window.pause);
        lines.push(line);
    }
    lines
}

/// A running swarm's agents, over how long the swarm has run.
fn crew_lines(pane: &ViewPane, swarm: &Swarm<'_>, key: &str) -> Vec<Line> {
    let lines = swarm.crew.iter().map(|(member, marks)| {
        let status = pane.agents.get(&member.name);
        let state = ui::shown_state(status.state, status.stale);
        let mut line = Line::nested(
            format!("{key}/{}", member.name),
            short_name(&swarm.run.name, &member.name),
        );
        line.lead = Some(ui::agent_symbol_in(state, tokens().size.icon).into_any_element());
        line.note = member.model.as_deref().map(model_name).unwrap_or_default();
        line.marks = marks.clone();
        line.life = Some(swarm.run.began);
        // Its role and exact model, when pointed at.
        let said: Vec<&str> = [
            member.role.as_str(),
            runtime_label(&member.runtime),
            member.model.as_deref().unwrap_or_default(),
        ]
        .into_iter()
        .filter(|words| !words.is_empty())
        .collect();
        line.tip = (!said.is_empty()).then(|| said.join(" · "));
        line
    });
    lines.collect()
}

/// Everything under an opened agent.
fn under(pane: &ViewPane, lane: &Lane<'_>, frame: &Frame) -> Vec<Line> {
    let name = lane.member.name.as_str();
    let mut lines = swarm_lines(pane, lane, frame);

    if !lane.reviews.is_empty() {
        let mark = |review: &ReviewRun, named: bool| {
            let (words, failed) = verdict(review);
            Mark {
                name: named.then(|| format!("{} · {words}", runtime_label(&review.runtime))),
                ..Mark::new(
                    review.began,
                    review.ended,
                    if failed { Tone::You } else { Tone::Ran },
                )
            }
        };
        let key = format!("{name}/reviews");
        let open = pane.activity.open(&key, false);
        let mut line = Line::new(key.clone(), Kind::Review, "Reviews");
        line.note = lane.reviews.len().to_string();
        line.open = Some(open);
        line.mark_all(lane.reviews.iter().map(|one| mark(one, true)));
        lines.push(line);
        for (index, review) in lane.reviews.iter().enumerate().filter(|_| open) {
            let (words, failed) = verdict(review);
            let word = runtime_label(&review.runtime);
            let mut line = Line::nested(format!("{key}/{index}"), word);
            line.note = words.into();
            line.failed = failed;
            line.marks = vec![mark(review, false)];
            lines.push(line);
        }
    }

    if !lane.browsers.is_empty() {
        let mark = |hold: &Hold, named: bool| Mark {
            name: named.then(|| hold.browser.clone()),
            ..Mark::new(hold.began, hold.ended, Tone::Other)
        };
        let key = format!("{name}/browser");
        let open = pane.activity.open(&key, false);
        let mut line = Line::new(key.clone(), Kind::Browser, "Browser");
        line.open = Some(open);
        let holds = lane.browsers.iter().flat_map(|(_, holds)| holds);
        line.mark_all(holds.map(|hold| mark(hold, true)));
        lines.push(line);
        for (index, (browser, holds)) in lane.browsers.iter().enumerate().filter(|_| open) {
            let mut line = Line::nested(format!("{key}/{index}"), *browser);
            line.marks = holds.iter().map(|hold| mark(hold, false)).collect();
            lines.push(line);
        }
    }

    if !lane.commands.is_empty() {
        let mark = |run: &CommandRun, named: bool| Mark {
            name: Some(if named {
                format!("{} · {}", command(run), run_word(run))
            } else {
                run_word(run).to_owned()
            }),
            ..Mark::new(
                run.began,
                run.ended,
                if run.outcome == Outcome::Failed {
                    Tone::You
                } else {
                    Tone::Other
                },
            )
        };
        let key = format!("{name}/runs");
        let open = pane.activity.open(&key, false);
        let mut line = Line::new(key.clone(), Kind::Run, "Runs");
        line.note = lane.runs().to_string();
        line.open = Some(open);
        let runs = lane.commands.iter().flat_map(|(_, runs)| runs);
        line.mark_all(runs.map(|run| mark(run, true)));
        lines.push(line);
        for (index, (typed, runs)) in lane.commands.iter().enumerate().filter(|_| open) {
            let mut line = Line::nested(format!("{key}/{index}"), typed.as_str());
            if runs.len() > 1 {
                line.note = runs.len().to_string();
            }
            line.marks = runs.iter().map(|run| mark(run, false)).collect();
            lines.push(line);
        }
    }
    lines
}

/// Under an agent's name: its CLI's mark, its model, the machine it runs on
/// when that is another one, and, while its row is closed, how much of each
/// kind is inside. Where that does not fit the machine's name is cut first,
/// then whole counts give way, the last first.
fn about(
    pane: &ViewPane,
    lane: &Lane<'_>,
    open: bool,
    scale: f32,
    cx: &Context<ViewPane>,
) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let member = lane.member;
    let cli = runtime_label(&member.runtime).to_owned();
    let model = member.model.as_deref().filter(|model| !model.is_empty());
    let exact = match model {
        Some(model) => format!("{cli} · {model}"),
        None => cli.clone(),
    };
    let mark = cli_mark(&member.runtime, scale);
    // A CLI without a mark here goes by its name.
    let words = match (model.map(model_name), &mark) {
        (Some(model), Some(_)) => model,
        (Some(model), None) => format!("{cli} · {model}"),
        (None, _) => cli,
    };
    let runs_on = div()
        .id(SharedString::from(format!("activity-cli-{}", member.name)))
        .min_w_0()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(px(t.space.s6))
        .children(mark.map(|mark| div().flex_shrink_0().child(mark)))
        .child(cut(selection::row_text(pane, &words, cx)))
        .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(exact.clone())).into());
    let far = member.machine.as_ref().filter(|machine| {
        pane.agents
            .local_machine_id()
            .is_some_and(|local| local != machine.id)
    });
    let inside = [
        (Kind::Swarm, lane.swarms.len()),
        (Kind::Review, lane.reviews.len()),
        (Kind::Browser, lane.browsers.len()),
        (Kind::Run, lane.runs()),
    ];
    let line = t.size.keycap;
    let counts = inside
        .into_iter()
        .filter(|(_, count)| *count > 0 && !open)
        .map(|(kind, count)| {
            let words = kind.count(count);
            div()
                .id(SharedString::from(format!(
                    "activity-{words}-{}",
                    member.name
                )))
                .flex_shrink_0()
                .h(px(line))
                .pl(px(t.space.s10))
                .flex()
                .items_center()
                .gap(px(t.space.s4))
                .child(kind.mark(t.size.glance_icon))
                .child(ui::text(mono(count.to_string()), &t.text.clock))
                .tooltip(move |_, cx| cx.new(|_| ui::Tip::new(words.clone())).into())
        });
    let far = far.map(|machine| {
        let name = pane.agents.machine_display_name(machine);
        let machine = div()
            .min_w(px(t.space.s28 + t.space.s28))
            .ml(px(t.space.s10))
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .child(ui::icon("server", t.size.glance_icon, c.muted))
            .child(cut(selection::row_text(pane, &name, cx)));
        gives(machine, MOST * MOST)
    });
    // One line: a count that does not fit wraps to a second, hidden one. The
    // empty first item lets the first count go too.
    let counts = div()
        .min_w_0()
        .h(px(line))
        .overflow_hidden()
        .flex()
        .flex_wrap()
        .child(div().w(px(0.0)).h(px(line)))
        .children(counts);
    ui::text(
        div().flex().items_center().text_color(c.muted),
        &t.text.status,
    )
    .child(runs_on)
    .children(far)
    .child(gives(counts, MOST))
}

/// One agent's row, and what is under it while it is open.
fn agent_row(
    pane: &ViewPane,
    lane: &Lane<'_>,
    frame: &Frame,
    scale: f32,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let name = lane.member.name.as_str();
    let opens = lane.opens();
    let open = opens && pane.activity.open(name, false);
    let title = cut(selection::row_text(pane, name, cx));
    let left = div()
        .flex_shrink_0()
        .w(px(frame.name))
        .flex()
        .items_center()
        .gap(px(t.space.s12))
        .child(ui::agent_symbol(shown(pane, name)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(ui::text(title.text_color(c.text), &t.text.workspace))
                .child(about(pane, lane, open, scale, cx)),
        )
        .children(opens.then(|| chevron(open)));

    // The line, and the strip under it when there is one, centred in the row.
    let (line, strip) = (t.size.activity_line, t.size.activity_strip);
    let gap = t.space.s2 + t.size.hairline;
    let under_line = if lane.ran.is_empty() {
        0.0
    } else {
        gap + strip
    };
    let top = (t.size.activity_row - line - under_line) / 2.0;
    let mut time = div()
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .children(frame.bars(name, &lane.line, top, line, line - t.space.s4));
    if !open {
        let id = format!("{name}-ran");
        time = time.children(frame.bars(&id, &lane.ran, top + line + gap, strip, strip));
    }
    let row = div()
        .id(SharedString::from(format!("activity-{name}")))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(t.space.s16))
        .h(px(t.size.activity_row))
        .px(px(t.space.s14))
        .rounded(px(t.radius.popover))
        .child(left)
        .child(time);
    let row = turns(row, opens, name.to_owned(), cx);
    let mut group = div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .rounded(px(t.radius.popover))
        .child(row);
    if open {
        group = group.bg(ui::surround()).pb(px(t.space.s10));
        for line in under(pane, lane, frame) {
            group = group.child(line.draw(pane, frame, cx));
        }
    }
    group.into_any_element()
}

/// An agent's state now, as its symbol shows it.
fn shown(pane: &ViewPane, name: &str) -> AgentState {
    let status = pane.agents.get(name);
    ui::shown_state(status.state, status.stale)
}

/// The clock over the rows.
fn head(pane: &ViewPane, choice: Choice, frame: &Frame, cx: &Context<ViewPane>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let label = || div().absolute().top_0().h_full().flex().items_center();
    // A mono glyph advances six tenths of its size.
    let glyph = t.text.clock.size * 0.6;
    let labels = labels(choice, &frame.window, frame.time, glyph, t.space.s8);
    let clock = ui::text(
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .font_family(t.font.mono.clone())
            .text_color(c.muted),
        &t.text.clock,
    )
    .children(
        labels
            .into_iter()
            .map(|(at, text)| label().left(px(at)).child(text)),
    )
    .child(label().right_0().child("now"));
    div()
        .relative()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(t.space.s16))
        .h(px(t.size.activity_clock))
        .px(px(t.space.s10 + t.space.s14))
        .child(super::listing::measure(&pane.axis, &cx.entity()))
        .child(div().flex_shrink_0().w(px(frame.name)))
        .child(clock)
}

/// What the colours say, beside the title. Where the header is narrow whole
/// names give way, the last first.
fn legend() -> gpui::Div {
    let t = tokens();
    let tall = t.space.s20;
    let swatch = |tone: Tone, height: f32, word: &'static str| {
        div()
            .flex_shrink_0()
            .h(px(tall))
            .flex()
            .items_center()
            .gap(px(t.space.s6))
            .child(
                div()
                    .w(px(t.space.s12))
                    .h(px(height))
                    .rounded(px(t.radius.key.min(height / 2.0)))
                    .bg(tone_color(tone)),
            )
            .child(word)
    };
    // One line: what does not fit wraps to a second, hidden one.
    div()
        .flex_1()
        .min_w_0()
        .ml(px(t.space.s8))
        .h(px(tall))
        .overflow_hidden()
        .flex()
        .flex_wrap()
        .gap_x(px(t.space.s16))
        .child(swatch(Tone::Work, t.space.s8, "working"))
        .child(swatch(Tone::You, t.space.s8, "waiting on you"))
        .child(swatch(Tone::Ran, t.space.s4, "agents it ran"))
}

/// What could not be read.
fn unread(pane: &ViewPane, activity: &Activity) -> Vec<String> {
    let mut unread: Vec<String> = Vec::new();
    match &activity.history {
        History::Failed(error) => unread.push(format!("States could not be read: {error}")),
        History::Observed {
            complete: false, ..
        } => unread.push("The oldest states were not read".into()),
        History::Observed { .. } => {}
    }
    for (what, failed) in [
        ("Swarms", activity.ran.swarms.is_err()),
        ("Reviews", activity.ran.reviews.is_err()),
        ("Browsers", activity.ran.holds.is_err()),
        ("Runs", activity.ran.commands.is_err()),
    ] {
        if failed {
            unread.push(format!("{what} could not be read"));
        }
    }
    if pane.agents.observed() && pane.agents.active().is_none() {
        unread.push("Current agent status is unavailable".into());
    }
    unread
}

/// A foot that says what could not be read, only when something was not.
fn foot(pane: &ViewPane, activity: &Activity, cx: &mut Context<ViewPane>) -> Option<gpui::Div> {
    let (t, c) = (tokens(), colors());
    let unread = unread(pane, activity);
    (!unread.is_empty()).then(|| {
        ui::text(
            div()
                .flex_shrink_0()
                .flex()
                .flex_wrap()
                .gap_x(px(t.space.s16))
                .gap_y(px(t.space.s4))
                .px(px(t.space.s24))
                .py(px(t.space.s10))
                .border_t(px(t.size.hairline))
                .border_color(ui::rule())
                .text_color(c.attention_text),
            &t.text.status,
        )
        .children(
            unread
                .into_iter()
                .map(|words| div().min_w_0().child(selection::text(pane, &words, cx))),
        )
    })
}

/// The one line there is without a row, when it is known that nobody worked.
fn nobody(activity: &Activity, choice: Choice) -> Option<&'static str> {
    if timeline::standing(activity).next().is_none() {
        return Some("No agents yet.");
    }
    matches!(activity.history, History::Observed { complete: true, .. }).then_some(match choice {
        Choice::Hour => "No agent worked in the last hour.",
        Choice::Today => "No agent worked in the last 24 hours.",
        Choice::Week => "No agent worked in the last 7 days.",
    })
}

/// The view, on a display of `scale` pixels to a point.
pub(super) fn body(
    pane: &ViewPane,
    activity: &Activity,
    scale: f32,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let state = &pane.activity;
    let choice = state.drawn();
    let end = now() as f64;
    let changes = by_agent(activity);
    let start = timeline::start(choice, activity, &changes, end);

    // The name column gives way in a narrow panel, so the time keeps room.
    let width = match pane.axis.get() {
        drawn if drawn > 0.0 => drawn,
        _ => t.size.activity_width,
    };
    let inner = width - 2.0 * (t.space.s10 + t.space.s14) - t.space.s16;
    let name = t.size.activity_name.min(inner * 0.45);
    let time = (inner - name).max(1.0);
    let pixel = (end - start) / f64::from(time);
    let frame = Frame {
        window: timeline::Window {
            start,
            end,
            pause: pixel * f64::from(t.size.activity_pause),
        },
        name,
        time,
        now: Local::at(end),
    };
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
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(t.space.s6))
        .child(ui::dot(c.muted))
        .child("stale");
    let header = ui::quick_header("Activity")
        .child(legend())
        .when(pane.error.is_some(), |el| el.child(stale))
        .child(segments);

    let lanes = lanes(activity, &changes, &frame.window, |name| shown(pane, name));
    let mut rows = list("activity-rows")
        .px(px(t.space.s10))
        .pt_0()
        .pb(px(t.space.s28))
        .gap(px(t.space.s4));
    if lanes.is_empty() {
        if let Some(words) = nobody(activity, choice) {
            let line = div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(c.muted);
            let words = selection::text(pane, words, cx);
            rows = rows.child(ui::text(line, &t.text.row).child(words));
        }
    } else {
        // Everything moves left as time passes: draw again a pixel later.
        super::rolls_in(pixel.clamp(1.0, 60.0));
    }
    for lane in &lanes {
        rows = rows.child(agent_row(pane, lane, &frame, scale, cx));
    }
    div()
        .size_full()
        .flex()
        .flex_col()
        .child(header)
        .child(head(pane, choice, &frame, cx))
        .child(rows)
        .children(foot(pane, activity, cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::super::{
        View, ViewKind,
        test_core::{close_window, open_window, test_folders},
    };
    use super::*;
    use agent_interface_roster::views::{Member, Ran};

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
        let unread = ReviewRun {
            verdict: Some("approve".into()),
            captured: true,
            ..review("completed", Some(1.0))
        };
        assert_eq!(verdict(&unread).0, "answer could not be read");
    }

    #[test]
    fn a_longer_choice_is_drawn_once_read_and_a_shorter_one_at_once() {
        let mut state = State::default();
        assert_eq!(state.drawn(), Choice::Today);
        state.choice = Choice::Week;
        assert_eq!(state.drawn(), Choice::Today);
        assert!(state.landed());
        assert_eq!(state.drawn(), Choice::Week);
        assert!(!state.landed());
        // What is held covers it.
        state.choice = Choice::Hour;
        assert_eq!(state.drawn(), Choice::Hour);
    }

    #[test]
    fn a_mark_keeps_its_least_width_and_stays_on_the_clock() {
        let frame = Frame {
            window: timeline::Window {
                start: 100.0,
                end: 200.0,
                pause: 0.0,
            },
            name: 0.0,
            time: 100.0,
            now: None,
        };
        assert_eq!(frame.place(120.0, Some(150.0), 8.0), (20.0, 28.5));
        // Begun before the clock does, and still going at its end.
        assert_eq!(frame.place(50.0, None, 8.0), (0.0, 98.5));
        assert_eq!(frame.place(120.0, Some(121.0), 8.0), (20.0, 8.0));
        assert_eq!(frame.place(199.0, None, 8.0), (92.0, 8.0));
        // Never under what comes next, and never too short to see.
        let mark = |began, ended, tone| Mark::new(began, ended, tone);
        let tenth = |at: f32| (at * 10.0).round() / 10.0;
        let placed = |marks: &[Mark]| -> Vec<(f32, f32)> {
            let placed = frame.placed(marks, 8.0);
            let placed = placed.iter().map(|bar| (tenth(bar.left), tenth(bar.width)));
            placed.collect()
        };
        let marks = [
            mark(110.0, Some(115.0), Tone::Work),
            mark(115.0, Some(115.5), Tone::You),
            mark(115.5, Some(150.0), Tone::Work),
        ];
        assert_eq!(placed(&marks), [(10.0, 4.0), (15.5, 4.0), (21.0, 27.5)]);
        // Many in a moment stay in it.
        let burst: Vec<Mark> = (0..20)
            .map(|index| {
                let began = 110.0 + f64::from(index) * 0.1;
                let tone = [Tone::Work, Tone::You][index as usize % 2];
                mark(began, Some(began + 0.1), tone)
            })
            .collect();
        let end = placed(&burst)
            .iter()
            .map(|(left, width)| left + width)
            .fold(0.0, f32::max);
        assert!(end <= 12.0 + 8.0, "{end}");
        // What was under way at once is not moved.
        let marks = [
            mark(110.0, Some(150.0), Tone::Ran),
            mark(120.0, Some(130.0), Tone::Ran),
        ];
        assert_eq!(placed(&marks), [(10.0, 38.5), (20.0, 8.5)]);
        // Near now, where each takes the least room: in order, none over
        // another, and the last, with no room left, joins the one before.
        let marks = [
            mark(188.0, Some(194.0), Tone::Work),
            mark(194.0, Some(197.0), Tone::You),
            mark(197.0, None, Tone::Work),
        ];
        assert_eq!(placed(&marks), [(88.0, 4.0), (93.5, 6.5)]);
        let joins = frame.placed(&marks, 8.0);
        let joins: Vec<_> = joins.iter().map(|bar| (bar.first, bar.last)).collect();
        assert_eq!(joins, [(0, 0), (1, 2)]);
    }

    /// A bar lies over none before it only when they come by time.
    #[gpui::test]
    fn a_closed_line_has_its_marks_by_time_whatever_they_are_of(cx: &mut gpui::TestAppContext) {
        let window = timeline::Window {
            start: 0.0,
            end: 3_600.0,
            pause: 0.0,
        };
        // Two that take turns, newest first, as Core lists them; the review
        // asked for last did not wait and so began before the other.
        let turns = [("a", 3_590.0), ("b", 3_580.0), ("a", 3_000.0)];
        let run = |(program, began): (&str, f64)| CommandRun {
            agent: "lead".into(),
            program: program.into(),
            began,
            ended: Some(began + 5.0),
            ..CommandRun::default()
        };
        let hold = |(browser, began): (&str, f64)| Hold {
            agent: "lead".into(),
            browser: browser.into(),
            began,
            ended: Some(began + 5.0),
        };
        let review = |began: f64| ReviewRun {
            requester_id: "lead-id".into(),
            began,
            ended: Some(began + 5.0),
            ..ReviewRun::default()
        };
        let activity = Activity {
            members: vec![Member {
                name: "lead".into(),
                registration_id: Some("lead-id".into()),
                ..Member::default()
            }],
            history: History::Failed("unread"),
            ran: Ran {
                reviews: Ok([3_580.0, 3_590.0, 3_000.0].map(review).into()),
                commands: Ok(turns.map(run).into()),
                holds: Ok(turns.map(hold).into()),
                ..Ran::default()
            },
        };
        let (view, mut visual) = open_window(cx, |window, cx| {
            ViewPane::new(View::of(ViewKind::Reports), test_folders(), window, cx)
        });
        let frame = Frame {
            window,
            name: 0.0,
            time: 100.0,
            now: None,
        };
        view.read_with(&visual, |pane, _| {
            let lanes = lanes(&activity, &by_agent(&activity), &window, |_| {
                AgentState::Idle
            });
            let lines = under(pane, &lanes[0], &frame);
            let words: Vec<_> = lines.iter().map(|line| line.word.as_str()).collect();
            assert_eq!(words, ["Reviews", "Browser", "Runs"]);
            for line in &lines {
                let began: Vec<_> = line.marks.iter().map(|mark| mark.began).collect();
                assert_eq!(began, [3_000.0, 3_580.0, 3_590.0], "{}", line.word);
            }
        })
        .unwrap();
        close_window(&mut visual, view);
    }

    /// A page beside Activity covers what is not noted as a tooltip.
    #[gpui::test]
    fn what_a_bar_says_is_noted_for_the_pages_it_reaches(cx: &mut gpui::TestAppContext) {
        let window = cx.add_window(|_, _| {
            When(vec![Said {
                name: Some("cargo".into()),
                times: "12:00 to 12:10".into(),
                length: "10 min".into(),
            }])
        });
        let noted = window.update(cx, |_, window, _| ui::take_tip(window));
        assert!(noted.unwrap().is_some());
    }

    #[test]
    fn a_joined_bar_says_what_each_of_its_marks_was_and_when() {
        type Line = (Option<String>, String, String);
        let frame = Frame {
            window: timeline::Window {
                start: 0.0,
                end: 7_200.0,
                pause: 0.0,
            },
            name: 0.0,
            time: 100.0,
            now: None,
        };
        let said = |marks: &[Mark]| -> Vec<Line> {
            let line = |said: Said| {
                let name = said.name.map(|name| name.to_string());
                (name, said.times.to_string(), said.length.to_string())
            };
            frame.when(marks).0.into_iter().map(line).collect()
        };
        let mark = |began, ended, tone| Mark::new(began, ended, tone);
        let times = |began: f64, ended: Option<f64>| {
            let ended = ended.map_or_else(|| "now".to_owned(), |ended| frame.clock(ended));
            format!("{} – {ended}", frame.clock(began))
        };
        // Work, a wait on the person, and work again, joined near now.
        let marks = [
            mark(6_000.0, Some(6_600.0), Tone::Work),
            mark(6_600.0, Some(6_900.0), Tone::You),
            mark(6_900.0, None, Tone::Work),
        ];
        let line = |name: &str, began, ended, took: &str| -> Line {
            (Some(name.into()), times(began, ended), took.into())
        };
        assert_eq!(
            said(&marks),
            [
                line("working", 6_000.0, Some(6_600.0), "10m"),
                line("waiting on you", 6_600.0, Some(6_900.0), "5m"),
                line("working", 6_900.0, None, "5m"),
            ]
        );
        // Runs keep their outcomes.
        let run = |began: f64, word: &str, tone| Mark {
            name: Some(format!("gh · {word}")),
            ..mark(began, Some(began + 120.0), tone)
        };
        let names = |marks: &[Mark]| -> Vec<Option<String>> {
            said(marks).into_iter().map(|(name, ..)| name).collect()
        };
        let runs = [
            run(6_000.0, "failed", Tone::You),
            run(6_600.0, "passed", Tone::Other),
        ];
        assert_eq!(
            names(&runs),
            [
                Some("gh · failed".to_owned()),
                Some("gh · passed".to_owned())
            ]
        );
        // A bar of one mark leaves what it was to its row.
        assert_eq!(names(&marks[..1]), [None]);
    }
}
