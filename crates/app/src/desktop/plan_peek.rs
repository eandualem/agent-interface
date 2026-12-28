//! What an agent is on, beside its name: a card over the window while the
//! pointer rests on an agent's row or its pane's header. Its plan in three
//! lines (direction, work, step), each with how far it is, then what follows.

use std::{cell::Cell, rc::Rc, time::Duration};

use agent_interface_roster::{
    profiles::{Error as ProfileError, Identity},
    views::{
        agent_plans::{Node, Plan, Shown},
        content::{self, AgentPeek},
    },
};
use gpui::{
    AnyElement, Bounds, Context, Div, Pixels, Point, Rgba, SharedString, Task, Window, div,
    prelude::*, px,
};

use super::{
    Browser,
    agent_status::{AgentState, Status},
    components as ui,
    design::{Lifted, colors, tokens, with_lifted},
    quick::Quick,
    settings,
    views::plan_words,
};

/// How long the pointer rests on a name before its card shows, unless
/// another agent's card already does.
const REST: Duration = Duration::from_millis(220);
/// How long the card stays once the pointer leaves, so it can be entered.
const LINGER: Duration = Duration::from_millis(180);

/// The card of the agent under the pointer.
#[derive(Default)]
pub(super) struct PlanPeek {
    open: Option<Open>,
    /// Shows or hides the card after its delay; replacing it cancels that.
    turn: Option<Task<()>>,
    /// Where the card was last drawn, to cut it out of web pages under it.
    drawn: Rc<Cell<Option<Bounds<Pixels>>>>,
}

struct Open {
    agent: String,
    /// The agent of that name whose plan is read.
    registration: String,
    /// Whether it may have a plan to speak of: a swarm's agent has none.
    planned: bool,
    place: Place,
    at: Point<Pixels>,
    /// Whether the pointer has rested long enough.
    shown: bool,
    read: Option<Result<AgentPeek, content::Error>>,
    /// Going with the card, it ends the read.
    _read: Task<()>,
}

/// What the window showed when a card opened. The card closes once any of it
/// changes: the name it belongs to may be gone, or be another profile's, and
/// a name that goes from under the pointer does not say the pointer left.
#[derive(PartialEq)]
struct Place {
    profile: Identity,
    workspace: String,
    tab: Option<String>,
    panes: Vec<String>,
    /// The pane shown alone.
    alone: Option<String>,
    quick: Option<Quick>,
    collapsed: bool,
}

impl PlanPeek {
    /// Where the card lies in the window, as last drawn.
    pub fn bounds(&self) -> Option<Bounds<Pixels>> {
        self.drawn
            .get()
            .filter(|_| self.open.as_ref().is_some_and(|open| open.shown))
    }
}

impl Browser {
    /// The pointer came onto `agent`'s name, or left it: its card opens at
    /// `at`, or closes unless the pointer goes into it.
    pub(super) fn peek_agent(
        &mut self,
        agent: &str,
        over: bool,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if !over {
            if self.peek.open.as_ref().is_some_and(|o| o.agent == agent) {
                self.leave_peek(cx);
            }
            return;
        }
        if self.peek_covered(cx) {
            return;
        }
        if self.peek.open.as_ref().is_some_and(|o| o.agent == agent) {
            self.keep_peek();
            return;
        }
        let (Some(connection), Some(place), Some((registration, planned))) = (
            self.quick_connection(),
            self.peek_place(),
            self.active_agents().and_then(|agents| {
                let registration = agents.registration_id(agent)?;
                let planned = !agents.is_swarm_agent(&registration);
                Some((registration, planned))
            }),
        ) else {
            self.close_peek(cx);
            return;
        };
        let shown = self.peek.open.as_ref().is_some_and(|open| open.shown);
        // Read while the pointer rests, so the card seldom opens unread.
        let (name, registered) = (agent.to_owned(), registration.clone());
        let from = connection.clone();
        let read = super::profile_reads::owned_while(cx, &from, move |live| {
            content::agent_peek(&connection, &name, &registered, planned, live)
        });
        let read = cx.spawn(async move |browser, cx| {
            let read = read
                .await
                .unwrap_or(Err(content::Error::Connection(ProfileError::Unavailable)));
            let _ = browser.update(cx, |browser, cx| {
                if let Some(open) = &mut browser.peek.open {
                    open.read = Some(read);
                    cx.notify();
                }
            });
        });
        self.peek.open = Some(Open {
            agent: agent.to_owned(),
            registration,
            planned,
            place,
            at,
            shown,
            read: None,
            _read: read,
        });
        self.peek.turn = (!shown).then(|| {
            cx.spawn(async move |browser, cx| {
                cx.background_executor().timer(REST).await;
                let _ = browser.update(cx, |browser, cx| {
                    if let Some(open) = &mut browser.peek.open {
                        open.shown = true;
                        cx.notify();
                    }
                });
            })
        });
        if shown {
            cx.notify();
        }
    }

    /// Whether something lies over the window that no card opens or stays on.
    fn peek_covered(&self, cx: &Context<Self>) -> bool {
        self.web_content_occluded() || self.settings.is_some() || self.note_dragging(cx)
    }

    fn peek_place(&self) -> Option<Place> {
        let model = self.layout.as_ref()?.model();
        let tab = model.tab();
        Some(Place {
            profile: self.quick_connection()?.identity().clone(),
            workspace: model.workspace()?.id.clone(),
            tab: tab.map(|tab| tab.id.clone()),
            panes: tab.map_or_else(Vec::new, |tab| {
                let leaves = tab.tree.leaves().into_iter();
                leaves.map(|leaf| leaf.id.clone()).collect()
            }),
            alone: tab.filter(|tab| tab.expanded).map(|tab| tab.focus.clone()),
            quick: self.quick.open(),
            collapsed: settings::sidebar_collapsed(),
        })
    }

    /// Put the card away when the window no longer shows what it opened on,
    /// before a frame draws it or cuts web pages for it.
    pub(super) fn settle_peek(&mut self, cx: &Context<Self>) {
        let Some(open) = &self.peek.open else {
            return;
        };
        // A roster that cannot be read now does not say the agent changed.
        let same = self
            .active_agents()
            .and_then(|agents| agents.registration_id(&open.agent))
            .is_none_or(|now| now == open.registration);
        if !same || self.peek_covered(cx) || self.peek_place().as_ref() != Some(&open.place) {
            self.peek = PlanPeek::default();
        }
    }

    /// The pointer is on the card or back on its agent: it stays.
    fn keep_peek(&mut self) {
        if self.peek.open.as_ref().is_some_and(|open| open.shown) {
            self.peek.turn = None;
        }
    }

    fn leave_peek(&mut self, cx: &mut Context<Self>) {
        if !self.peek.open.as_ref().is_some_and(|open| open.shown) {
            self.close_peek(cx);
            return;
        }
        self.peek.turn = Some(cx.spawn(async move |browser, cx| {
            cx.background_executor().timer(LINGER).await;
            let _ = browser.update(cx, |browser, cx| browser.close_peek(cx));
        }));
    }

    /// Put the card away at once.
    pub(super) fn close_peek(&mut self, cx: &mut Context<Self>) {
        self.peek.turn = None;
        self.peek.drawn.set(None);
        if self.peek.open.take().is_some_and(|open| open.shown) {
            cx.notify();
        }
    }

    /// The card, over everything but a menu.
    pub(super) fn peek_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.peek.open.as_ref().filter(|open| open.shown)?;
        let status = self.active_agents()?.known(&open.agent);
        let t = tokens();
        let body = with_lifted(|| card(&open.agent, &status, open.read.as_ref(), open.planned));
        let drawn = self.peek.drawn.clone();
        let browser = cx.entity().downgrade();
        let measure = gpui::canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                // The pages under it are cut where it lies from the next frame.
                if drawn.replace(Some(bounds)) != Some(bounds) {
                    let browser = browser.clone();
                    window.on_next_frame(move |_, cx| {
                        let _ = browser.update(cx, |_, cx| cx.notify());
                    });
                }
            },
        )
        // Over its border too, so the whole card is cut out.
        .absolute()
        .inset(px(-t.size.hairline));
        Some(
            gpui::deferred(
                gpui::anchored()
                    .position(open.at)
                    .snap_to_window_with_margin(px(t.space.s8))
                    .child(Lifted(
                        body.id("plan-peek")
                            .debug_selector(|| "plan-peek".into())
                            .occlude()
                            .child(measure)
                            .on_hover(cx.listener(|browser, over: &bool, _, cx| {
                                if *over {
                                    browser.keep_peek();
                                } else {
                                    browser.leave_peek(cx);
                                }
                            }))
                            .into_any_element(),
                    )),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// Where a card opens beside the agents list, level with the pointer.
    pub(super) fn peek_beside_list(&self, window: &Window) -> Point<Pixels> {
        let s = &tokens().space;
        gpui::point(
            self.agents_viewport_bounds().right() + px(s.s4),
            window.mouse_position().y - px(s.s14),
        )
    }

    /// Where a card opens under the header of `pane`.
    pub(super) fn peek_below_header(&self, pane: &str, window: &Window) -> Point<Pixels> {
        let t = tokens();
        let y = self
            .pane_bounds
            .borrow()
            .get(pane)
            .map_or(window.mouse_position().y, |pane| pane.top());
        gpui::point(
            window.mouse_position().x - px(t.space.s24),
            y + px(t.size.pane_header + t.space.s4),
        )
    }
}

/// The card's content, from the agent's status and what was read of it. It
/// says nothing of a plan unless the agent is one `planned` for.
fn card(
    agent: &str,
    status: &Status,
    read: Option<&Result<AgentPeek, content::Error>>,
    planned: bool,
) -> Div {
    let (t, c) = (tokens(), colors());
    let peek = read.and_then(|read| read.as_ref().ok());
    let quiet = |text: String| {
        ui::text(div().text_color(colors().muted), &tokens().text.status).child(text)
    };
    let mut card = div()
        .w(px(t.size.plan_peek))
        .flex()
        .flex_col()
        .gap(px(t.space.s10))
        .px(px(t.space.s14))
        .py(px(t.space.s12))
        .bg(c.surface)
        .border(px(t.size.hairline))
        .border_color(c.line)
        .rounded(px(t.radius.popover))
        .shadow(ui::popover_shadow())
        .font_family(t.font.ui.clone())
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.s2))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(t.space.s10))
                        .child(
                            ui::text(
                                // Whole: the row it opens from may shorten it.
                                div().flex_1().min_w_0().text_color(c.text),
                                &t.text.group_title,
                            )
                            .child(agent.to_owned()),
                        )
                        .child(
                            ui::text(
                                div().flex_shrink_0().text_color(state_tone(status)),
                                &t.text.status,
                            )
                            .child(standing(status)),
                        ),
                )
                .children(
                    status
                        .silence
                        .clone()
                        .map(|why| quiet(why).debug_selector(|| "plan-peek-silence".into())),
                )
                .children(
                    peek.map(|peek| peek.purpose.trim())
                        .filter(|purpose| !purpose.is_empty())
                        .map(|purpose| quiet(purpose.to_owned()).line_clamp(2)),
                ),
        );
    let body = || {
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s10))
            .pt(px(t.space.s10))
            .border_t(px(t.size.hairline))
            .border_color(c.line)
            .debug_selector(|| "plan-peek-plan".into())
    };
    card = match (read, peek.and_then(|peek| peek.plan.as_ref())) {
        _ if !planned => card,
        (None, _) => card.child(body().child(quiet("Reading its plan…".into()))),
        (Some(Err(_)), _) => card.child(body().child(quiet("Its plan could not be read.".into()))),
        (Some(Ok(_)), None) => card.child(body().child(quiet("No plan published yet.".into()))),
        (Some(Ok(peek)), Some(plan)) => match plan_words::current_direction(plan) {
            None => card.child(body().child(quiet("No open direction.".into()))),
            Some(direction) => card
                .child(layers(body(), direction, status, peek))
                .child(quiet(follows(plan, direction, status))),
        },
    };
    card.children(status.held.map(|why| quiet(why.to_owned())))
}

/// The direction, the work item and the step the agent is on.
fn layers(body: Div, direction: &Node, status: &Status, peek: &AgentPeek) -> Div {
    let (t, c) = (tokens(), colors());
    let layer = |label: &'static str, below: &[Node], title: &str, color: Rgba| {
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s2))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(ui::reader_label(label).flex_shrink_0())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .justify_end()
                            .children(segments(below)),
                    )
                    .children(plan_words::done(below).map(|(done, of)| {
                        ui::text(div().flex_shrink_0().text_color(c.muted), &t.text.meta)
                            .child(format!("{done} of {of} done"))
                    })),
            )
            .child(
                ui::text(div().text_color(color).line_clamp(2), &t.text.status)
                    .child(title.to_owned()),
            )
    };
    let work = plan_words::current(direction.below());
    let step = work.and_then(|work| plan_words::current(work.below()));
    body.child(layer(
        "DIRECTION",
        direction.below(),
        &direction.title,
        c.text_2,
    ))
    .children(work.map(|work| layer("WORK", work.below(), &work.title, c.text_2)))
    .children(step.map(|step| {
        let color = match step.shown_as {
            Shown::WaitingOnYou => c.attention_text,
            Shown::WaitingOnAgent => c.info,
            _ => c.text,
        };
        let running = peek
            .running
            .as_deref()
            .filter(|_| status.state.working() && !status.stale);
        layer("STEP", &[], &step.title, color).children(running.map(|command| {
            ui::text(
                div()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family(t.font.mono.clone())
                    .text_color(c.accent_text),
                &t.text.meta,
            )
            .child(SharedString::from(command.to_owned()))
        }))
    }))
}

/// One segment for each of `nodes` still planned, coloured by its state;
/// they narrow to share the line.
fn segments(nodes: &[Node]) -> Option<Div> {
    let (t, c) = (tokens(), colors());
    let mut row = div()
        .flex()
        .flex_1()
        .min_w_0()
        .justify_end()
        .gap(px(t.space.s2));
    let mut any = false;
    for node in nodes.iter().filter(|n| n.shown_as != Shown::Dropped) {
        any = true;
        let segment = div()
            .flex_shrink(1.)
            .min_w(px(1.))
            .w(px(t.size.plan_segment))
            .h(px(t.space.s4))
            .rounded(px(t.space.s2));
        row = row.child(match node.shown_as {
            Shown::Done => segment.bg(c.ok),
            Shown::Now => segment.bg(c.accent),
            Shown::WaitingOnYou => segment.bg(c.attention),
            Shown::WaitingOnAgent => segment.bg(c.info),
            Shown::Outline => segment
                .border(px(t.size.hairline))
                .border_dashed()
                .border_color(c.faint),
            _ => segment.bg(c.faint),
        });
    }
    any.then_some(row)
}

/// The agent's state and for how long: "Working · 2h 10m".
fn standing(status: &Status) -> String {
    let mut words = status.label.clone();
    if let Some(first) = words.get(..1) {
        words = first.to_uppercase() + &words[1..];
    }
    match plan_words::held_for(status) {
        Some(seconds) => format!("{words} · {}", plan_words::lasting(seconds)),
        None => words,
    }
}

fn state_tone(status: &Status) -> Rgba {
    let c = colors();
    match status.state {
        _ if status.stale => c.muted,
        AgentState::NeedsYou | AgentState::Blocked => c.attention_text,
        AgentState::Working | AgentState::Starting => c.accent_text,
        _ => c.muted,
    }
}

/// What happens next, as far as the plan and the roster say.
fn follows(plan: &Plan, direction: &Node, status: &Status) -> String {
    if status.state.needs_you() && !status.stale {
        let words = if status.state == AgentState::Blocked {
            "Blocked. Its terminal may show why."
        } else {
            "Waiting for you in its terminal."
        };
        return words.into();
    }
    let work = plan_words::current(direction.below());
    let on = work
        .and_then(|work| plan_words::current(work.below()))
        .into_iter()
        .chain(work)
        .chain([direction])
        .find(|node| node.shown_as.waits());
    if let Some(waits) = on.and_then(plan_words::waits_on) {
        return waits;
    }
    if !status.state.working() || status.stale {
        if status.waiting_on_runs().is_some() {
            return "Waiting on its own runs.".into();
        }
        let now = match status.state {
            AgentState::Offline if !status.stale => "Stopped.",
            AgentState::Idle if !status.stale => "Not working now.",
            _ => "Its state is not known.",
        };
        return format!("{now} Nothing in its plan holds it.");
    }
    let after = direction
        .below()
        .iter()
        .skip_while(|node| work.is_some_and(|work| work.node_id != node.node_id))
        .skip(1)
        .find(|node| !node.shown_as.closed())
        .or_else(|| {
            plan.directions
                .iter()
                .skip_while(|other| other.node_id != direction.node_id)
                .nth(1)
        });
    match after {
        Some(next) => format!("Then: {}", next.title),
        None => "Nothing is planned after this.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tests::{BrowserHarness, FakeReply};
    use agent_interface_roster::{AgentDetails, Snapshot};
    use gpui::{TestAppContext, point};
    use serde_json::json;

    const PLAN: &str = include_str!("../../../roster/src/views/fixtures/agent-plan.json");
    const BUILDER: &str = "019a7b201f007a528b136c4d2e9f0a17";

    #[gpui::test]
    fn a_card_opens_once_the_pointer_rests_and_goes_when_it_leaves(cx: &mut TestAppContext) {
        let mut snapshot = Snapshot::default();
        snapshot.states.insert("builder".into(), "busy".into());
        snapshot.details.insert(
            "builder".into(),
            AgentDetails {
                registration_id: Some(BUILDER.into()),
                ..AgentDetails::default()
            },
        );
        let (harness, mut vcx) = BrowserHarness::start(Some("peek"), true, snapshot, cx);
        let server = harness.server.as_ref().unwrap();
        let inspect = format!("/api/agents/builder/inspect?expected_registration_id={BUILDER}");
        server.route(
            "GET",
            &inspect,
            FakeReply::ok(json!({ "name": "builder", "description": "Builds the releases." })),
        );
        server.route(
            "GET",
            &format!("/api/agent-plans/{BUILDER}?limit=20"),
            FakeReply::raw(200, PLAN),
        );
        let hover = |vcx: &mut gpui::VisualTestContext, over: bool| {
            harness
                .window
                .update(vcx, |browser, _, cx| {
                    browser.peek_agent("builder", over, point(px(240.), px(200.)), cx);
                })
                .unwrap();
        };
        let shown = |browser: &Browser| browser.peek.open.as_ref().is_some_and(|open| open.shown);

        // Passing over a name opens nothing.
        hover(&mut vcx, true);
        hover(&mut vcx, false);
        vcx.executor().advance_clock(REST * 2);
        vcx.run_until_parked();
        assert!(harness.window.read_with(&vcx, |b, _| !shown(b)).unwrap());

        hover(&mut vcx, true);
        vcx.executor().advance_clock(REST);
        harness.wait_until(&mut vcx, |browser| {
            browser.peek.open.as_ref().is_some_and(|o| o.read.is_some())
        });
        vcx.refresh().unwrap();
        harness
            .window
            .read_with(&vcx, |browser, _| {
                assert!(shown(browser));
                let open = browser.peek.open.as_ref().unwrap();
                let peek = open.read.as_ref().unwrap().as_ref().unwrap();
                assert_eq!(peek.purpose, "Builds the releases.");
                assert_eq!(peek.plan.as_ref().unwrap().author_id, BUILDER);
            })
            .unwrap();
        // Web pages are cut where the whole card lies.
        let card = vcx.debug_bounds("plan-peek").expect("the card");
        let cut = harness.window.read_with(&vcx, |b, _| b.peek.bounds());
        assert_eq!(cut.unwrap(), Some(card));

        // Coming back before it goes keeps it; staying away closes it.
        hover(&mut vcx, false);
        hover(&mut vcx, true);
        vcx.executor().advance_clock(LINGER * 2);
        vcx.run_until_parked();
        assert!(harness.window.read_with(&vcx, |b, _| shown(b)).unwrap());
        hover(&mut vcx, false);
        vcx.executor().advance_clock(LINGER);
        vcx.run_until_parked();
        assert!(harness.window.read_with(&vcx, |b, _| !shown(b)).unwrap());

        // What it opened on going away by the keyboard closes it, though the
        // pointer never left.
        hover(&mut vcx, true);
        vcx.executor().advance_clock(REST);
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        assert!(harness.window.read_with(&vcx, |b, _| shown(b)).unwrap());
        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                browser.open_quick(Quick::Notes, window, cx);
            })
            .unwrap();
        vcx.refresh().unwrap();
        harness
            .window
            .read_with(&vcx, |browser, _| {
                assert!(browser.peek.open.is_none());
                assert_eq!(browser.peek.bounds(), None);
            })
            .unwrap();
        harness.close(&mut vcx);
    }

    #[gpui::test]
    fn only_a_standing_agents_card_speaks_of_a_plan(cx: &mut TestAppContext) {
        let mut snapshot = Snapshot::default();
        for (name, swarm_agent) in [("builder", false), ("helper", true)] {
            snapshot.states.insert(name.into(), "idle".into());
            snapshot.details.insert(
                name.into(),
                AgentDetails {
                    registration_id: Some(format!("{name}-id")),
                    swarm_agent,
                    ..AgentDetails::default()
                },
            );
        }
        let (harness, mut vcx) = BrowserHarness::start(Some("peek-plan"), true, snapshot, cx);
        let server = harness.server.as_ref().unwrap();
        for name in ["builder", "helper"] {
            server.route(
                "GET",
                &format!("/api/agents/{name}/inspect?expected_registration_id={name}-id"),
                FakeReply::ok(json!({ "name": name, "description": "Fixes the build." })),
            );
            server.route(
                "GET",
                &format!("/api/agent-plans/{name}-id?limit=20"),
                FakeReply::refused(404, "agent_plan_not_found", "No plan."),
            );
        }
        // Neither has a plan: only the standing agent's card says so.
        for (name, speaks) in [("builder", true), ("helper", false)] {
            harness
                .window
                .update(&mut vcx, |browser, _, cx| {
                    browser.peek_agent(name, true, point(px(240.), px(200.)), cx);
                })
                .unwrap();
            vcx.executor().advance_clock(REST);
            harness.wait_until(&mut vcx, |browser| {
                let open = browser.peek.open.as_ref();
                open.is_some_and(|open| open.agent == name && open.shown && open.read.is_some())
            });
            vcx.refresh().unwrap();
            harness
                .window
                .read_with(&vcx, |browser, _| {
                    let read = browser.peek.open.as_ref().unwrap().read.as_ref().unwrap();
                    let peek = read.as_ref().unwrap();
                    assert_eq!(peek.purpose, "Fixes the build.", "{name}");
                    assert_eq!(peek.plan, None, "{name}");
                })
                .unwrap();
            assert!(vcx.debug_bounds("plan-peek").is_some(), "{name}");
            assert_eq!(
                vcx.debug_bounds("plan-peek-plan").is_some(),
                speaks,
                "{name}"
            );
        }
        harness.close(&mut vcx);
    }

    /// The home lists an agent as stopped, or as not known, until its machine has
    /// reported it.
    #[cfg(debug_assertions)]
    #[gpui::test]
    fn the_card_of_an_agent_that_may_run_says_why_nothing_is_known(cx: &mut TestAppContext) {
        for (label, state, source, silent) in [
            ("peek-silent", "offline", "default", true),
            ("peek-unknown", "unknown", "default", true),
            ("peek-stopped", "offline", "push", false),
        ] {
            let mut snapshot = Snapshot::default();
            let agents = json!({ "items": [{
                "name": "builder", "registration_id": BUILDER,
                "state": state, "state_source": source, "online": false,
                "machine": { "id": "other-machine", "name": "laptop" },
            }] });
            snapshot.update(agents.to_string().as_bytes());
            let (harness, mut vcx) = BrowserHarness::start(Some(label), true, snapshot, cx);
            harness
                .window
                .update(&mut vcx, |browser, _, cx| {
                    browser.peek_agent("builder", true, point(px(240.), px(200.)), cx);
                })
                .unwrap();
            vcx.executor().advance_clock(REST);
            harness.wait_until(&mut vcx, |browser| {
                let open = browser.peek.open.as_ref();
                open.is_some_and(|open| open.shown && open.read.is_some())
            });
            vcx.refresh().unwrap();
            assert!(vcx.debug_bounds("plan-peek").is_some(), "{label}");
            let says = vcx.debug_bounds("plan-peek-silence").is_some();
            assert_eq!(says, silent, "{label}");
            harness.close(&mut vcx);
        }
    }

    #[test]
    fn what_follows_is_said_from_the_plan_and_the_roster() {
        let node = |id: &str, shown: &str| json!({ "node_id": id, "title": format!("Title {id}"), "shown_as": shown });
        let plan = |work: serde_json::Value| -> Plan {
            serde_json::from_value(json!({
                "author_id": "a", "author_name": "a", "revision_id": "r",
                "directions": [{ "node_id": "d", "title": "D", "shown_as": "now", "work": work }]
            }))
            .unwrap()
        };
        let says = |plan: &Plan, state| follows(plan, &plan.directions[0], &Status::new(state));
        let on = plan(json!([
            node("1", "done"),
            node("2", "now"),
            node("3", "next")
        ]));
        assert_eq!(says(&on, AgentState::Working), "Then: Title 3");
        assert_eq!(
            says(&on, AgentState::Offline),
            "Stopped. Nothing in its plan holds it."
        );
        // What is not known is not called stopped.
        assert_eq!(
            says(&on, AgentState::Unavailable),
            "Its state is not known. Nothing in its plan holds it."
        );
        let mut stale = Status::new(AgentState::Working);
        stale.stale = true;
        assert_eq!(
            follows(&on, &on.directions[0], &stale),
            "Its state is not known. Nothing in its plan holds it."
        );
        let mut runs = Status::new(AgentState::Idle);
        runs.sidebar_runs = Some(Default::default());
        assert_eq!(
            follows(&on, &on.directions[0], &runs),
            "Waiting on its own runs."
        );
        assert_eq!(plan_words::done(on.directions[0].below()), Some((1, 3)));

        let mut held = node("2", "waiting_on_you");
        held["waits_on"] =
            json!([{ "kind": "decision", "decision_id": "9", "title": "Ship?", "state": "open" }]);
        let held = plan(json!([node("1", "now"), held]));
        assert_eq!(
            says(&held, AgentState::Idle),
            "Waits for your decision: Ship?"
        );
    }
}
