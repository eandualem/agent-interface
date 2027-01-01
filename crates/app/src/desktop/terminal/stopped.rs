//! The card over a stopped agent's last output: how long it has been
//! stopped, **Resume**, **Start new** with its menu of CLIs, and **Detach**;
//! then what it is starting, or why Agent Interface Core refused.

use super::{CardPressed, Detach, LiveTerminal, retry::Ended};
use crate::desktop::{
    components::{self as ui, Scrolling as _},
    design::{self, colors, tokens},
    pane_cards::{cli_mark, runtime_name},
    shortcuts,
    views::{self, selection},
};
use agent_interface_roster::{lifecycle::Outcome, profiles::setup::start::Tools};
use gpui::{
    AnyElement, Context, FocusHandle, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent,
    SharedString, Task, Window, div, prelude::*, px,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How much of the last output shows behind the card.
pub(super) const BEHIND: f32 = 0.7;

/// The seconds after which a launch shows how long it has taken, and those
/// after which it says that no answer has come.
const COUNTS: u64 = 5;
const WAITS: u64 = 10;

/// What a stopped agent's pane asked Agent Interface Core for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Launch {
    Resume,
    /// A new conversation in the CLI named `cli`, when its name is known;
    /// `runtime` when that is not the agent's own, which Core then saves on
    /// the agent.
    Fresh {
        cli: Option<String>,
        runtime: Option<String>,
    },
}

/// What the card says.
enum Over {
    /// Stopped, with why its restart failed when it did.
    Stopped(Option<String>),
    Starting(Launch),
    /// Core refused the launch or could not confirm it, saying why.
    Refused {
        resume: bool,
        reason: String,
    },
    /// Core started it, but its remote pane could not open, saying why.
    Unopened(String),
}

/// The stopped card's own state.
#[derive(Default)]
pub(super) struct Card {
    /// Whether this is the browser's focused pane: only then is the card's
    /// main button filled with the accent.
    focused: bool,
    /// Since when, in epoch seconds, Core lists the agent as stopped.
    since: Option<f64>,
    /// The CLI the agent runs in, as Core names it.
    runtime: Option<String>,
    /// What the last launch asked for.
    launch: Option<Launch>,
    /// When it was asked for, in epoch seconds, and since when the roster
    /// listed the agent stopped then.
    asked: Option<(f64, Option<f64>)>,
    /// When the age or the wait next reads otherwise, and the redraw then.
    turn: Option<(f64, Task<()>)>,
    /// The CLIs the agent's machine can start it in, `(runtime, name)`,
    /// once read; read once while the card offers its buttons.
    clis: Option<Vec<(String, String)>>,
    reading: Option<Task<()>>,
    /// The machine they are of.
    machine: Option<String>,
    menu: Option<Menu>,
    /// When a press outside closed the menu, so that press, reaching
    /// Start new, does not open it again.
    dismissed: Option<((), Instant)>,
    /// A press on the card not let go yet. It hears the keys meanwhile.
    pressed: Option<gpui::Subscription>,
}

/// The Start new menu: the agent's own CLI, then the others its machine
/// can start it in.
struct Menu {
    focus: FocusHandle,
    /// The registration of the agent that it was opened for, if known.
    shown: Option<String>,
}

impl Card {
    /// Forget a press that is not let go yet.
    pub(super) fn let_go(&mut self) {
        self.pressed = None;
    }

    /// A launch asked for now.
    pub(super) fn ask(&mut self, launch: Launch) {
        self.launch = Some(launch);
        self.asked = Some((epoch_now(), self.since));
    }

    /// The agent's own CLI by name, when known, and the others its machine
    /// can start it in.
    fn clis(&self) -> (Option<String>, Vec<(String, String)>) {
        let own = self.runtime.as_deref();
        let listed = self.clis.as_deref().unwrap_or_default();
        let name = listed
            .iter()
            .find(|(runtime, _)| Some(runtime.as_str()) == own)
            .map(|(_, name)| name.clone())
            .or_else(|| own.map(|own| runtime_name(own).to_owned()));
        let others = listed
            .iter()
            .filter(|(runtime, _)| Some(runtime.as_str()) != own)
            .cloned()
            .collect();
        (name, others)
    }
}

fn epoch_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |now| now.as_secs_f64())
}

impl LiveTerminal {
    /// Whether this is the browser's focused pane.
    pub fn set_focused(&mut self, focused: bool, cx: &mut Context<Self>) {
        if self.card.focused != focused {
            self.card.focused = focused;
            cx.notify();
        }
    }

    /// What the roster says of this pane's agent that the card draws.
    pub(super) fn set_stopped_detail(
        &mut self,
        since: Option<f64>,
        runtime: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.card.since == since && self.card.runtime == runtime {
            return;
        }
        self.card.since = since;
        self.card.runtime = runtime;
        self.forget_ended_launch();
        self.redraw(cx);
    }

    /// Forget the CLIs of the machine the agent `name` was on, and the menu that
    /// offers them, once the roster places it on another.
    pub(super) fn follow_machine(&mut self, name: &str, cx: &mut Context<Self>) {
        let machine = self.hosting(name);
        if machine.is_none() || machine == self.card.machine {
            return;
        }
        self.card.machine = machine;
        self.card.clis = None;
        self.card.reading = None;
        self.card.menu = None;
        // The card reads the new one's as it is drawn.
        self.redraw(cx);
    }

    /// The machine the roster places the agent `name` on.
    fn hosting(&self, name: &str) -> Option<String> {
        let roster = self.roster.as_ref()?;
        // The roster names no machine for an agent of the connected one.
        match roster.machine(name) {
            Some(machine) => Some(machine.id),
            None => roster
                .runs_here(name)
                .then(|| roster.local_machine_id())
                .flatten(),
        }
    }

    /// Forget a launch Core started once the roster lists the agent stopped
    /// since it was asked for: what Core started ended before the roster
    /// listed it running, whether that was heard before or after Core's
    /// answer.
    pub(super) fn forget_ended_launch(&mut self) {
        if let (Some(now), Some((at, before))) = (self.card.since, self.card.asked)
            && now > before.unwrap_or(at)
            && matches!(
                self.launch_result,
                Some(Outcome::Accepted(_) | Outcome::AlreadyRunning)
            )
        {
            self.launch_result = None;
            self.launch_result_agent = None;
            self.awaited = false;
        }
    }

    /// `agent` is the stopped agent the pane may start now.
    fn over(&self, ended: &Ended, agent: Option<&str>) -> Option<Over> {
        let launch = self.card.launch.clone();
        if self.launching {
            return launch.map(Over::Starting);
        }
        let started = matches!(
            self.launch_result,
            Some(Outcome::Accepted(_) | Outcome::AlreadyRunning)
        );
        // A remote agent the roster lists running, whose pane failed to open.
        let reopens = agent.is_none() && self.target.remote_bound() && ended.error.is_some();
        match (&self.launch_result, launch) {
            // Its remote pane stopped trying to open, or goes on although the
            // service failed several times: say why.
            (_, Some(_))
                if started
                    && self.agent.is_some()
                    && self.target.remote().is_some()
                    && (self.failures.said() || !(self.awaited || self.connecting)) =>
            {
                self.error.clone().map(Over::Unopened)
            }
            // Once the roster lists it running, the pane's own end says what
            // is wrong, with Open again for a remote one.
            (_, Some(launch)) if started && self.agent.is_some() => Some(Over::Starting(launch)),
            // While the pane offers a launch, or Open again.
            (
                Some(
                    result @ (Outcome::Refused(_)
                    | Outcome::RegistrationChanged(_)
                    | Outcome::Unknown),
                ),
                launch,
            ) if ended.launch || reopens => Some(Over::Refused {
                resume: launch == Some(Launch::Resume),
                reason: result.message(),
            }),
            _ => ended.launch.then(|| Over::Stopped(ended.reason.clone())),
        }
    }

    /// "Stopped 5h ago", drawn again when it next reads otherwise: each
    /// second for its first minute, then each minute, hour or day.
    fn stopped_for(&mut self, cx: &mut Context<Self>) -> String {
        let Some(since) = self.card.since else {
            self.card.turn = None;
            return "Not running".into();
        };
        let now = epoch_now();
        let age = (now - since).max(0.0);
        let unit = match age as u64 {
            0..60 => 1,
            60..3_600 => 60,
            3_600..86_400 => 3_600,
            _ => 86_400,
        };
        self.redraw_at(since + ((age as u64 / unit + 1) * unit) as f64, cx);
        format!("Stopped {} ago", views::ago(age))
    }

    /// The whole seconds since the launch was asked for, drawn again with each
    /// one from [`COUNTS`] on.
    fn waited(&mut self, cx: &mut Context<Self>) -> u64 {
        let Some((asked, _)) = self.card.asked else {
            return 0;
        };
        let age = (epoch_now() - asked).max(0.0) as u64;
        self.redraw_at(asked + (age + 1).max(COUNTS) as f64, cx);
        age
    }

    /// Draw the card again just after `at`, in epoch seconds, and at no other
    /// time; one nobody sees then is drawn once it shows.
    fn redraw_at(&mut self, at: f64, cx: &mut Context<Self>) {
        if self.card.turn.as_ref().is_some_and(|(turn, _)| *turn == at) {
            return;
        }
        let wait = Duration::from_secs_f64((at - epoch_now()).max(0.0) + 0.02);
        let redraw = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            let _ = this.update(cx, |this, cx| {
                // Over, also when it came early: the draw sets the next one.
                this.card.turn = None;
                this.redraw(cx);
            });
        });
        self.card.turn = Some((at, redraw));
    }

    /// Whether the Start new menu is open, with the keys.
    pub(in crate::desktop) fn menu_open(&self) -> bool {
        self.card.menu.is_some()
    }

    fn toggle_menu(&mut self, shown: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if ui::just_dismissed(&mut self.card.dismissed, ()) {
            return;
        }
        if self.card.menu.take().is_none() {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            self.card.menu = Some(Menu { focus, shown });
        }
        cx.notify();
    }

    /// Read the CLIs `agent`'s machine can start it in. Until they are
    /// read, or when they cannot be, Start new starts its own CLI.
    fn read_clis(&self, agent: &str, cx: &mut Context<Self>) -> Option<Task<()>> {
        let connection = self.target.connection.clone()?;
        let machine = self.hosting(agent)?;
        let work = cx
            .background_executor()
            .spawn(async move { connection.machine_tools(&machine) });
        Some(cx.spawn(async move |this, cx| {
            let clis = match work.await {
                Ok(Tools::Listed { catalog, .. }) => catalog
                    .items()
                    .iter()
                    .filter(|runtime| {
                        runtime.available && runtime.launch_supported && runtime.id != "shell"
                    })
                    .map(|runtime| (runtime.id.clone(), runtime.display_name.clone()))
                    .collect(),
                _ => Vec::new(),
            };
            let _ = this.update(cx, |terminal, cx| {
                terminal.card.clis = Some(clis);
                cx.notify();
            });
        }))
    }

    /// Start a new conversation in `cli`: the agent's own when `runtime`
    /// is none. `shown` is as in [`Self::launch`].
    pub(super) fn pick(
        &mut self,
        runtime: Option<String>,
        cli: Option<String>,
        shown: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.card.menu = None;
        self.launch(Launch::Fresh { cli, runtime }, shown, cx);
    }

    /// A press on the card, which a drag over its words counts from. A key other than
    /// Copy ends it: a shortcut may choose another pane or open Settings, and the
    /// release must not take the keys back.
    fn press_card(&mut self, cx: &mut Context<Self>) {
        let pane = cx.weak_entity();
        self.card.pressed = Some(cx.intercept_keystrokes(move |event, _, cx| {
            let key = &event.keystroke;
            let copy = key.key == "c" && key.modifiers == Modifiers::secondary_key()
                || crate::view::copies(key);
            if !copy || shortcuts::command_for(key).is_some() {
                let _ = pane.update(cx, |pane, _| pane.let_go_of_said());
            }
        }));
    }

    /// The button was let go after a drag over the card's words: on the card, where
    /// words keep some presses to themselves, or beside it, neither is a click.
    fn drag_released(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.card.pressed.take().is_some() && self.said.borrow().drags_row() {
            cx.emit(CardPressed);
        }
    }

    /// The card over a stopped agent's last output, when the pane shows one.
    /// `agent` is the stopped agent the pane may start now.
    pub(super) fn stopped_card(
        &mut self,
        ended: Option<&Ended>,
        agent: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let over = ended.and_then(|ended| self.over(ended, agent));
        if !matches!(over, Some(Over::Stopped(_) | Over::Starting(_))) {
            self.card.turn = None;
        }
        if matches!(over, None | Some(Over::Starting(_))) {
            self.card.menu = None;
        }
        if over.is_none() {
            self.card.clis = None;
            self.card.reading = None;
        }
        let over = over?;
        // While it starts, the card only says so, and for how long.
        let starting = matches!(over, Over::Starting(_));
        let waited = if starting { self.waited(cx) } else { 0 };
        if !starting
            && self.card.clis.is_none()
            && self.card.reading.is_none()
            && let Some(agent) = agent
        {
            self.card.reading = self.read_clis(agent, cx);
        }
        let buttons = (!starting).then(|| self.card_buttons(&over, agent, window, cx));
        let (t, c) = (tokens(), colors());
        let (label, color) = match &over {
            Over::Stopped(_) => (self.stopped_for(cx), c.text_2),
            Over::Starting(Launch::Resume) => ("Resuming".into(), c.text_2),
            Over::Starting(Launch::Fresh { cli: Some(cli), .. }) => {
                (format!("Starting in {cli}"), c.text_2)
            }
            Over::Starting(Launch::Fresh { cli: None, .. }) => ("Starting".into(), c.text_2),
            Over::Refused { resume: true, .. } => ("Could not resume".into(), c.attention_text),
            Over::Refused { .. } => ("Could not start".into(), c.attention_text),
            Over::Unopened(_) => ("Could not open".into(), c.attention_text),
        };
        let label = match (waited / 60, waited % 60) {
            _ if waited < COUNTS => label,
            (0, seconds) => format!("{label} · {seconds}s"),
            (minutes, seconds) => format!("{label} · {minutes}m {seconds}s"),
        };
        let unanswered = self.launching && waited >= WAITS;
        let counts = match over {
            Over::Stopped(_) => self.card.since.is_some(),
            _ => starting,
        };
        let reason = match over {
            Over::Stopped(reason) => reason,
            Over::Refused { reason, .. } | Over::Unopened(reason) => Some(reason),
            Over::Starting(_) => None,
        };
        // As tall with its buttons as without.
        let least = t.size.button - t.space.s4 + 2.0 * (t.space.s8 + t.size.hairline);
        let card = ui::text(
            div()
                .id("stopped-card")
                .debug_selector(|| "stopped-card".into())
                .occlude()
                // Once the click is done: choosing the pane may lay the panes
                // out again, away from the pointer.
                .on_click(cx.listener(|_, _, _, cx| cx.emit(CardPressed)))
                .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    if event.button == MouseButton::Left {
                        this.press_card(cx);
                    }
                }))
                // With Control held macOS reports the release as a right one.
                .capture_any_mouse_up(cx.listener(Self::drag_released))
                .on_mouse_up_out(MouseButton::Left, cx.listener(Self::drag_released))
                .on_mouse_up_out(MouseButton::Right, cx.listener(Self::drag_released))
                .w_full()
                .max_w(px(t.size.over_width))
                .min_h(px(least))
                .pt(px(t.space.s8))
                .pr(px(t.space.s8))
                .pb(px(t.space.s8))
                .pl(px(t.space.s14))
                .rounded(px(t.radius.over))
                .bg(c.field)
                .border(px(t.size.hairline))
                .border_color(c.line_strong)
                .shadow(ui::popover_shadow())
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(t.space.s8))
                .font_family(t.font.ui.clone()),
            &t.text.body,
        )
        .child(
            div()
                .flex_grow(1.)
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(color)
                // What counts the time would end a selection with each step.
                .child(if counts {
                    label.into_any_element()
                } else {
                    selection::row_text(self, &label, cx).into_any_element()
                }),
        )
        .children(unanswered.then(|| {
            div()
                .debug_selector(|| "terminal-launch-wait".into())
                .w_full()
                .mt(px(-t.space.s4))
                .mb(px(t.space.s2))
                .line_height(gpui::relative(1.5))
                .text_color(c.text_2)
                .child(selection::row_text(
                    self,
                    "No answer from the agent's machine yet. This can take a few minutes.",
                    cx,
                ))
        }))
        // Whole, wrapping, as the service wrote it, on a line of its own.
        .children(reason.map(|reason| {
            div()
                .debug_selector(|| "terminal-launch-result".into())
                .w_full()
                .mt(px(-t.space.s4))
                .mb(px(t.space.s2))
                .line_height(gpui::relative(1.5))
                .text_color(c.text_2)
                .child(selection::row_text(self, &reason, cx))
        }))
        .children(buttons)
        // A notice leaves less room for the card in a short split.
        .scrolls_y();
        Some(
            div()
                .w_full()
                .min_h_0()
                .px(px(t.space.s10))
                .flex()
                .justify_center()
                .child(card)
                .into_any_element(),
        )
    }

    /// Resume, Start new and Detach. The focused pane fills Resume with the
    /// accent, or Start new once a launch was refused. A remote agent the
    /// roster lists running, whose start was refused, or one started whose
    /// pane could not open, offers Open again instead. Start new offers its
    /// menu only when the machine can start the agent in another CLI.
    fn card_buttons(
        &self,
        over: &Over,
        agent: Option<&str>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let refused = matches!(over, Over::Refused { .. });
        let unopened = matches!(over, Over::Unopened(_));
        let name = agent.filter(|_| !unopened).map(str::to_owned);
        let reopen = unopened || (refused && agent.is_none() && self.target.remote_bound());
        let (own, others) = self.card.clis();
        let choose = !others.is_empty();
        // The name can be another agent's by the press.
        let shown = self.listed_registration();
        let key = shown.clone().unwrap_or_default();
        let button = |id: &'static str, say: String, main: bool| {
            // A press begun on one agent's button is none on the next one's.
            let key = format!("{id}/{key}");
            // The main button is the accent's, which has no hover, at the
            // quiet buttons' size; a quiet one's hover is set once, by it.
            let frame = if main {
                ui::button_frame(true, key, ui::Button::Primary)
                    .h(px(t.size.button - t.space.s4))
                    .px(px(t.space.s10))
                    .gap(px(t.space.s6))
                    .text_size(t.text.body.size())
            } else {
                ui::button_frame(true, key, ui::Button::Quiet)
            };
            frame
                .debug_selector(move || id.into())
                .font_weight(gpui::FontWeight::MEDIUM)
                .role(gpui::accesskit::Role::Button)
                .aria_label(say)
        };
        let focused = self.card.focused;
        let menu = self.start_menu(window, cx);
        let resumed = shown.clone();
        // In a narrow pane they wrap, inside the card.
        div()
            .flex()
            .flex_wrap()
            .min_w_0()
            .items_center()
            .gap(px(t.space.s6))
            .when_some(name, |el, name| {
                el.child(
                    button(
                        "resume-agent",
                        format!("Resume {name}"),
                        focused && !refused,
                    )
                    .child("Resume")
                    .on_click(cx.listener(move |terminal, _, _, cx| {
                        terminal.launch(Launch::Resume, resumed.clone(), cx)
                    })),
                )
                .child(
                    div().relative().children(menu).child(
                        button(
                            "start-agent",
                            format!("Start {name} new"),
                            focused && refused,
                        )
                        .gap(px(t.space.s4))
                        .child("Start new")
                        .when(choose, |el| {
                            el.pr(px(t.space.s8))
                                .child(div().flex().opacity(BEHIND).child(ui::icon(
                                    "chevron-down",
                                    t.space.s12,
                                    if focused && refused {
                                        c.on_accent
                                    } else {
                                        c.text
                                    },
                                )))
                        })
                        .on_click(cx.listener(
                            move |terminal, _, window, cx| {
                                if choose {
                                    terminal.toggle_menu(shown.clone(), window, cx)
                                } else {
                                    terminal.pick(None, own.clone(), shown.clone(), cx)
                                }
                            },
                        )),
                    ),
                )
            })
            .when(reopen, |el| {
                el.child(
                    button("reopen-remote", "Open again".into(), focused)
                        .child("Open again")
                        .on_click(cx.listener(|terminal, _, _, cx| terminal.reopen_remote(cx))),
                )
            })
            .child(
                button(
                    "detach-agent",
                    format!("Detach {}", self.agent.as_deref().unwrap_or("this pane")),
                    false,
                )
                .bg(gpui::transparent_black())
                .px(px(t.space.s8))
                .text_color(c.muted)
                .child("Detach")
                .on_click(cx.listener(|_, _, _, cx| cx.emit(Detach))),
            )
    }

    /// The menu over Start new: its CLIs, the agent's own first and ticked.
    fn start_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.card.menu.as_ref()?;
        let (own, others) = self.card.clis();
        let t = tokens();
        let scale = window.scale_factor();
        // `cli` names the CLI it starts in, when known.
        let row = |id: SharedString,
                   runtime: Option<String>,
                   mark: &str,
                   label: String,
                   cli: Option<String>| {
            let ticked = runtime.is_none() && cli.is_some();
            let shown = menu.shown.clone();
            div()
                .id(id.clone())
                .debug_selector(move || id.to_string())
                .flex()
                .items_center()
                .gap(px(t.space.s10))
                .h(px(t.size.row))
                .px(px(t.space.s10))
                .rounded(px(t.radius.menu_item))
                .cursor_pointer()
                .hover(|el| el.bg(ui::wash(true)))
                .child(
                    div()
                        .w(px(t.size.icon))
                        .flex_shrink_0()
                        .flex()
                        .justify_center()
                        .children(cli_mark(mark, scale)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(label),
                )
                .when(ticked, |el| el.child(ui::tick(t.size.icon)))
                .on_click(cx.listener(move |terminal, _, _, cx| {
                    terminal.pick(runtime.clone(), cli.clone(), shown.clone(), cx)
                }))
        };
        // With its CLI unknown, a plain new conversation is still offered.
        let own = match own {
            Some(cli) => {
                let mark = self.card.runtime.clone().unwrap_or_default();
                row("start-in-own".into(), None, &mark, cli.clone(), Some(cli))
            }
            None => row("start-in-own".into(), None, "", "Current CLI".into(), None),
        };
        let others = others.into_iter().map(|(runtime, cli)| {
            row(
                SharedString::from(format!("start-in-{runtime}")),
                Some(runtime.clone()),
                runtime.as_str(),
                cli.clone(),
                Some(cli),
            )
        });
        let body = ui::menu()
            .id("start-menu")
            .debug_selector(|| "start-menu".into())
            .w(px(t.size.start_menu))
            .min_w(px(t.size.start_menu))
            .occlude()
            .track_focus(&menu.focus)
            .on_key_down(
                cx.listener(|terminal, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        terminal.card.menu = None;
                        terminal.focus_terminal(window, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down_out(cx.listener(|terminal, _, _, cx| {
                terminal.card.menu = None;
                terminal.card.dismissed = Some(((), Instant::now()));
                cx.notify();
            }))
            .child(ui::menu_heading("NEW CONVERSATION IN"))
            .child(own)
            .children(others);
        Some(
            gpui::deferred(
                div().absolute().top_0().left_0().mt(px(-t.space.s6)).child(
                    gpui::anchored()
                        .anchor(gpui::Anchor::BottomLeft)
                        .snap_to_window_with_margin(px(t.space.s8))
                        .child(design::Lifted(body.into_any_element())),
                ),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::desktop::tests::{BrowserHarness, FakeReply};
    use agent_interface_model::{Attachment, Direction};
    use agent_interface_roster::{AgentDetails, Machine, Snapshot};
    use gpui::{
        Bounds, Modifiers, MouseButton, Pixels, Point, TestAppContext, VisualTestContext, point, px,
    };
    use std::time::{Duration, Instant};

    /// A tab whose one pane is that of the stopped agent `worker`, and the
    /// pane's ID.
    fn stopped(
        name: &'static str,
        cx: &mut TestAppContext,
    ) -> (BrowserHarness, VisualTestContext, String) {
        let snapshot = Snapshot {
            states: [("worker".to_owned(), "offline".to_owned())].into(),
            observed_at: Some(Instant::now()),
            ..Default::default()
        };
        let (harness, mut vcx) = BrowserHarness::start(Some(name), false, snapshot, cx);
        let profile = harness.server.as_ref().unwrap().profile_id().to_owned();
        harness
            .window
            .update(&mut vcx, |browser, _, cx| {
                browser.layout.as_mut().unwrap().navigate_mut(|model| {
                    model.attach(Some(Attachment {
                        remote_profile: Some(profile),
                        session: "worker".into(),
                        source_socket: None,
                    }))
                });
                cx.notify();
            })
            .unwrap();
        let worker = chosen(&harness, &vcx);
        (harness, vcx, worker)
    }

    fn chosen(harness: &BrowserHarness, vcx: &VisualTestContext) -> String {
        harness
            .window
            .read_with(vcx, |browser, _| browser.selected_pane_id().unwrap())
            .unwrap()
    }

    /// The pane whose terminal takes the keys as it connects.
    fn waits(harness: &BrowserHarness, vcx: &VisualTestContext) -> Option<String> {
        harness
            .window
            .read_with(vcx, |browser, _| browser.terminal_to_focus.clone())
            .unwrap()
    }

    fn drawn(vcx: &mut VisualTestContext, name: &'static str) -> Bounds<Pixels> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            if let Some(bounds) = vcx.debug_bounds(name) {
                return bounds;
            }
            assert!(Instant::now() < deadline, "no {name}");
            std::thread::yield_now();
        }
    }

    /// Press and let go in place, with a frame drawn between, as a person's
    /// click has.
    fn click(vcx: &mut VisualTestContext, name: &'static str) {
        let at = drawn(vcx, name).center();
        click_at(vcx, at);
    }

    fn click_at(vcx: &mut VisualTestContext, at: Point<Pixels>) {
        vcx.simulate_mouse_move(at, None, Modifiers::none());
        vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
    }

    fn started(harness: &BrowserHarness) {
        let server = harness.server.as_ref().unwrap();
        server.wait_for_request(0, "POST", "/api/agents/worker/start");
    }

    /// Resume chooses its pane and takes the keys from the pane beside it,
    /// for its terminal to have once it connects.
    #[gpui::test]
    fn resume_beside_the_chosen_pane_chooses_its_own(cx: &mut TestAppContext) {
        let (harness, mut vcx, worker) = stopped("resume-beside", cx);
        harness
            .window
            .update(&mut vcx, |browser, _, cx| {
                browser
                    .layout
                    .as_mut()
                    .unwrap()
                    .navigate_mut(|model| model.split(Direction::Right, "/work".into(), false));
                cx.notify();
            })
            .unwrap();
        assert_ne!(chosen(&harness, &vcx), worker);
        click(&mut vcx, "resume-agent");
        let (chosen, waits) = (chosen(&harness, &vcx), waits(&harness, &vcx));
        started(&harness);
        harness.close(&mut vcx);
        assert_eq!(chosen, worker);
        assert_eq!(waits, Some(worker));
    }

    /// The card stays under the pointer until the click is done: leaving a
    /// new pane begun beside it lays the panes out again.
    #[gpui::test]
    fn resume_beside_a_new_pane_starts_the_agent(cx: &mut TestAppContext) {
        let (harness, mut vcx, _) = stopped("resume-draft", cx);
        drawn(&mut vcx, "resume-agent");
        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                let target = browser.creation_target();
                browser.begin_draft(Some(Direction::Below), target.as_ref(), window, cx);
            })
            .unwrap();
        click(&mut vcx, "resume-agent");
        let left = harness
            .window
            .read_with(&vcx, |browser, _| browser.draft.is_none())
            .unwrap();
        started(&harness);
        harness.close(&mut vcx);
        assert!(left);
    }

    /// Only a start asks for the keys, and an open menu keeps those it has.
    #[gpui::test]
    fn a_press_that_starts_nothing_asks_for_no_keys(cx: &mut TestAppContext) {
        let (harness, mut vcx, worker) = stopped("press-only", cx);
        // On its words, beside the buttons.
        let card = drawn(&mut vcx, "stopped-card");
        click_at(&mut vcx, point(card.left() + px(20.), card.center().y));
        let pressed = waits(&harness, &vcx);
        let terminal = harness
            .window
            .read_with(&vcx, |browser, _| browser.terminals[&worker].clone())
            .unwrap();
        terminal.update(&mut vcx, |terminal, cx| {
            terminal.card.runtime = Some("codex".into());
            terminal.card.clis = Some(vec![("claude".into(), "Claude Code".into())]);
            cx.notify();
        });
        click(&mut vcx, "start-agent");
        let menu = |vcx: &mut VisualTestContext| {
            vcx.update(|window, cx| {
                let menu = terminal.read(cx).card.menu.as_ref();
                menu.map(|menu| menu.focus.is_focused(window))
            })
        };
        let open = menu(&mut vcx);
        vcx.simulate_keystrokes("escape");
        let (closed, asked) = (menu(&mut vcx), waits(&harness, &vcx));
        harness.close(&mut vcx);
        assert_eq!(pressed, None);
        assert_eq!(open, Some(true), "the menu is open with the keys");
        assert_eq!(closed, None, "Escape closes it");
        assert_eq!(asked, None);
    }

    /// A start whose machine is slow to answer says so while it waits, and why
    /// it failed when Core answers that it did.
    #[gpui::test]
    fn a_start_without_an_answer_says_that_it_waits(cx: &mut TestAppContext) {
        let (harness, mut vcx, worker) = stopped("slow-start", cx);
        let server = harness.server.as_ref().unwrap();
        let answer = server.enqueue_held(
            "POST",
            "/api/agents/worker/start",
            FakeReply::ok(serde_json::json!({
                "ok": false,
                "session": "worker",
                "already_existed": false,
                "ready": "not_waited",
                "reason": WHY,
            })),
        );
        click(&mut vcx, "start-agent");
        answer.wait_arrived();
        drawn(&mut vcx, "stopped-card");
        assert!(vcx.debug_bounds("terminal-launch-wait").is_none());
        let terminal = harness
            .window
            .read_with(&vcx, |browser, _| browser.terminals[&worker].clone())
            .unwrap();
        terminal.update(&mut vcx, |terminal, cx| {
            terminal.card.asked.as_mut().expect("asked").0 -= 12.0;
            cx.notify();
        });
        drawn(&mut vcx, "terminal-launch-wait");
        assert!(vcx.debug_bounds("start-agent").is_none());

        answer.release();
        drawn(&mut vcx, "terminal-launch-result");
        drawn(&mut vcx, "start-agent");
        assert!(vcx.debug_bounds("terminal-launch-wait").is_none());
        let said = terminal.read_with(&vcx, |terminal, _| terminal.launch_result.clone());
        harness.close(&mut vcx);
        assert_eq!(said.map(|result| result.message()).as_deref(), Some(WHY));
    }

    const WHY: &str = "The agent's machine did not prepare the launch.";

    /// A pane whose start Core refused, saying `WHY`.
    fn refused(
        name: &'static str,
        cx: &mut TestAppContext,
    ) -> (BrowserHarness, VisualTestContext, String) {
        let (harness, mut vcx, worker) = stopped(name, cx);
        let answer = harness.server.as_ref().unwrap().enqueue_held(
            "POST",
            "/api/agents/worker/start",
            FakeReply::ok(serde_json::json!({
                "ok": false,
                "session": "worker",
                "already_existed": false,
                "ready": "not_waited",
                "reason": WHY,
            })),
        );
        click(&mut vcx, "start-agent");
        answer.wait_arrived();
        answer.release();
        drawn(&mut vcx, "terminal-launch-result");
        (harness, vcx, worker)
    }

    /// Choose a new pane beside the card's.
    fn split(harness: &BrowserHarness, vcx: &mut VisualTestContext) {
        harness
            .window
            .update(vcx, |browser, _, cx| {
                browser
                    .layout
                    .as_mut()
                    .unwrap()
                    .navigate_mut(|model| model.split(Direction::Right, "/work".into(), false));
                cx.notify();
            })
            .unwrap();
        vcx.run_until_parked();
    }

    /// Wait for the layout: no chooser opens while it is saved.
    fn until_saved(harness: &BrowserHarness, vcx: &mut VisualTestContext) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while harness
            .window
            .read_with(vcx, |browser, _| browser.saving)
            .unwrap()
        {
            assert!(Instant::now() < deadline, "the layout is not saved");
            std::thread::sleep(Duration::from_millis(5));
            vcx.run_until_parked();
        }
    }

    /// Drag from one place to another and press Copy. What the clipboard holds
    /// then, which was "before".
    fn drag_and_copy(
        vcx: &mut VisualTestContext,
        from: Point<Pixels>,
        to: Point<Pixels>,
    ) -> Option<String> {
        drag_with(vcx, from, to, Modifiers::none())
    }

    fn drag_with(
        vcx: &mut VisualTestContext,
        from: Point<Pixels>,
        to: Point<Pixels>,
        held: Modifiers,
    ) -> Option<String> {
        vcx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        vcx.simulate_mouse_move(from, None, held);
        vcx.simulate_mouse_down(from, MouseButton::Left, held);
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_mouse_move(to, MouseButton::Left, held);
        vcx.simulate_mouse_up(to, MouseButton::Left, held);
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        vcx.run_until_parked();
        vcx.read_from_clipboard()?.text()
    }

    /// Why an agent did not start can be selected on its card and copied.
    #[gpui::test]
    fn the_reason_on_a_card_is_copied(cx: &mut TestAppContext) {
        let (harness, mut vcx, _) = refused("copy-reason", cx);
        let said = drawn(&mut vcx, "terminal-launch-result");
        let copied = drag_and_copy(
            &mut vcx,
            said.origin + point(px(1.), px(3.)),
            said.bottom_right() - point(px(1.), px(3.)),
        );
        vcx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        vcx.dispatch_action(crate::desktop::Copy);
        let by_menu = vcx.read_from_clipboard().and_then(|item| item.text());
        harness.close(&mut vcx);
        assert_eq!(copied.as_deref(), Some(WHY));
        assert_eq!(by_menu.as_deref(), Some(WHY));
    }

    /// A drag that ends beside the card has the keys go to its pane too.
    #[gpui::test]
    fn the_reason_is_copied_after_a_drag_that_leaves_the_card(cx: &mut TestAppContext) {
        let (harness, mut vcx, worker) = refused("copy-reason-beside", cx);
        split(&harness, &mut vcx);
        assert_ne!(chosen(&harness, &vcx), worker);
        let said = drawn(&mut vcx, "terminal-launch-result");
        let card = drawn(&mut vcx, "stopped-card");
        let copied = drag_and_copy(
            &mut vcx,
            said.origin + point(px(1.), px(3.)),
            point(said.right() - px(1.), card.bottom() + px(4.)),
        );
        let chosen = chosen(&harness, &vcx);
        harness.close(&mut vcx);
        assert_eq!(copied.as_deref(), Some(WHY));
        assert_eq!(chosen, worker);
    }

    /// Copy pressed before the drag is let go takes what it has selected, and is
    /// not heard by the pane that still has the keys.
    #[gpui::test]
    fn the_reason_is_copied_while_it_is_dragged_over(cx: &mut TestAppContext) {
        let (harness, mut vcx, worker) = refused("copy-reason-held", cx);
        split(&harness, &mut vcx);
        let other = chosen(&harness, &vcx);
        assert_ne!(other, worker);
        let said = drawn(&mut vcx, "terminal-launch-result");
        let from = said.origin + point(px(1.), px(3.));
        let to = said.bottom_right() - point(px(1.), px(3.));
        vcx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        vcx.simulate_mouse_move(from, None, Modifiers::none());
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        let copied = vcx.read_from_clipboard().and_then(|item| item.text());
        // Copy of the Edit menu, and Command-C where it is bound to it.
        vcx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        vcx.dispatch_action(crate::desktop::Copy);
        let by_menu = vcx.read_from_clipboard().and_then(|item| item.text());
        let still = chosen(&harness, &vcx);
        vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        harness.close(&mut vcx);
        assert_eq!(copied.as_deref(), Some(WHY));
        assert_eq!(by_menu.as_deref(), Some(WHY));
        assert_eq!(still, other);
    }

    /// A window left during a drag may never hear the release. Back in it, Copy
    /// is again of the pane that has the keys.
    #[gpui::test]
    fn a_window_left_in_a_drag_ends_it(cx: &mut TestAppContext) {
        let (harness, mut vcx, _) = refused("left-in-drag", cx);
        split(&harness, &mut vcx);
        let other = chosen(&harness, &vcx);
        vcx.update(|window, _| window.activate_window());
        let said = drawn(&mut vcx, "terminal-launch-result");
        let card = drawn(&mut vcx, "stopped-card");
        let under = point(said.right() - px(1.), card.bottom() + px(4.));
        let from = said.origin + point(px(1.), px(3.));
        let to = said.bottom_right() - point(px(1.), px(3.));
        vcx.simulate_mouse_move(from, None, Modifiers::none());
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        vcx.deactivate_window();
        vcx.run_until_parked();
        vcx.update(|window, _| window.activate_window());
        vcx.run_until_parked();
        vcx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        let copied = vcx.read_from_clipboard().and_then(|item| item.text());
        vcx.simulate_mouse_up(under, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        let chosen = chosen(&harness, &vcx);
        harness.close(&mut vcx);
        assert_eq!(copied.as_deref(), Some("before"));
        assert_eq!(chosen, other, "the release chose the card's pane");
    }

    /// A chooser opened over the card during the drag takes its place, and has
    /// Copy to itself once the button is let go.
    #[gpui::test]
    fn a_chooser_in_place_of_a_card_dragged_over_has_copy(cx: &mut TestAppContext) {
        let (harness, mut vcx, worker) = refused("chooser-in-drag", cx);
        until_saved(&harness, &mut vcx);
        let said = drawn(&mut vcx, "terminal-launch-result");
        let from = said.origin + point(px(1.), px(3.));
        let to = said.bottom_right() - point(px(1.), px(3.));
        vcx.simulate_mouse_move(from, None, Modifiers::none());
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                browser.open_attach(&worker, window, cx);
            })
            .unwrap();
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        assert!(vcx.debug_bounds("stopped-card").is_none());
        vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        vcx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        let copied = vcx.read_from_clipboard().and_then(|item| item.text());
        // With the keys in the panel the chooser stays, and the card behind it.
        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                window.focus(browser.navigation.as_ref().unwrap(), cx);
            })
            .unwrap();
        vcx.run_until_parked();
        vcx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        let from_panel = vcx.read_from_clipboard().and_then(|item| item.text());
        harness.close(&mut vcx);
        assert_eq!(copied.as_deref(), Some("before"));
        assert_eq!(from_panel.as_deref(), Some("before"));
    }

    /// Nor does a press on the card whose release was never heard choose its pane at
    /// that of a later drag, which began beside it while the chooser stood there.
    #[gpui::test]
    fn a_press_lost_under_a_chooser_is_over(cx: &mut TestAppContext) {
        let (harness, mut vcx, worker) = refused("chooser-press", cx);
        split(&harness, &mut vcx);
        let other = chosen(&harness, &vcx);
        until_saved(&harness, &mut vcx);
        let said = drawn(&mut vcx, "terminal-launch-result");
        let from = said.origin + point(px(1.), px(3.));
        let to = said.bottom_right() - point(px(1.), px(3.));
        let pane = harness
            .window
            .read_with(&vcx, |browser, _| browser.pane_bounds.borrow()[&other])
            .unwrap();
        let beside = pane.bottom_left() + point(px(6.), px(-6.));
        vcx.simulate_mouse_move(from, None, Modifiers::none());
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                browser.open_attach(&worker, window, cx);
            })
            .unwrap();
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        assert!(vcx.debug_bounds("stopped-card").is_none());
        vcx.simulate_mouse_down(beside, MouseButton::Left, Modifiers::none());
        harness
            .window
            .update(&mut vcx, |browser, _, cx| {
                browser.chooser = None;
                cx.notify();
            })
            .unwrap();
        drawn(&mut vcx, "stopped-card");
        vcx.simulate_mouse_up(beside, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        let chosen = chosen(&harness, &vcx);
        harness.close(&mut vcx);
        assert_eq!(chosen, other);
    }

    /// A card that goes out of sight while it is dragged over, as by a shortcut,
    /// leaves Copy to what is seen.
    #[gpui::test]
    fn a_card_hidden_in_a_drag_is_copied_no_more(cx: &mut TestAppContext) {
        let (harness, mut vcx, _) = refused("hidden-in-drag", cx);
        let said = drawn(&mut vcx, "terminal-launch-result");
        let from = said.origin + point(px(1.), px(3.));
        let to = said.bottom_right() - point(px(1.), px(3.));
        vcx.simulate_mouse_move(from, None, Modifiers::none());
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        harness
            .window
            .update(&mut vcx, |browser, _, cx| {
                let layout = browser.layout.as_mut().unwrap();
                layout.navigate_mut(|model| model.add_tab(None, "/work".into(), true));
                cx.notify();
            })
            .unwrap();
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        let copied = vcx.read_from_clipboard().and_then(|item| item.text());
        vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        harness.close(&mut vcx);
        assert_eq!(copied.as_deref(), Some("before"));
    }

    /// A drag with Shift held chooses the card's pane as another does.
    #[gpui::test]
    fn the_reason_is_copied_after_a_drag_with_shift(cx: &mut TestAppContext) {
        let (harness, mut vcx, worker) = refused("copy-reason-shift", cx);
        split(&harness, &mut vcx);
        assert_ne!(chosen(&harness, &vcx), worker);
        let said = drawn(&mut vcx, "terminal-launch-result");
        let copied = drag_with(
            &mut vcx,
            said.origin + point(px(1.), px(3.)),
            said.bottom_right() - point(px(1.), px(3.)),
            Modifiers::shift(),
        );
        let chosen = chosen(&harness, &vcx);
        harness.close(&mut vcx);
        assert_eq!(chosen, worker);
        assert_eq!(copied.as_deref(), Some(WHY));
    }

    /// The press that begins the drag closes Jump, which gives its keys up. The
    /// card's pane takes them at the release all the same.
    #[gpui::test]
    fn a_drag_that_closes_jump_chooses_its_pane(cx: &mut TestAppContext) {
        let (harness, mut vcx, worker) = refused("jump-then-drag", cx);
        split(&harness, &mut vcx);
        assert_ne!(chosen(&harness, &vcx), worker);
        let said = drawn(&mut vcx, "terminal-launch-result");
        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                browser.open_jump(point(px(12.), px(12.)), window, cx);
            })
            .unwrap();
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        let copied = drag_and_copy(
            &mut vcx,
            said.origin + point(px(1.), px(3.)),
            said.bottom_right() - point(px(1.), px(3.)),
        );
        let closed = harness
            .window
            .read_with(&vcx, |browser, _| browser.jump.is_none())
            .unwrap();
        let chosen = chosen(&harness, &vcx);
        harness.close(&mut vcx);
        assert!(closed, "the press did not close Jump");
        assert_eq!(chosen, worker);
        assert_eq!(copied.as_deref(), Some(WHY));
    }

    /// The pane chosen by a shortcut during the drag stays chosen, though it has no
    /// keys of its own either.
    #[gpui::test]
    fn a_pane_chosen_in_a_drag_stays_chosen(cx: &mut TestAppContext) {
        choose_in_a_drag(cx);
    }

    /// Also by keys that copy where nobody gave them to another command.
    #[gpui::test]
    fn a_pane_chosen_by_the_keys_of_copy_stays_chosen(cx: &mut TestAppContext) {
        use crate::desktop::shortcuts::{Chord, Command, current, set};
        let mut keys = current();
        let text = if cfg!(target_os = "macos") {
            "cmd-shift-c"
        } else {
            "ctrl-c"
        };
        let chord = Chord::parse(text).unwrap();
        keys.assign(Command::NextPane, chord).unwrap();
        set(keys);
        choose_in_a_drag(cx);
    }

    fn choose_in_a_drag(cx: &mut TestAppContext) {
        use crate::desktop::shortcuts::{Command, current};
        let (harness, mut vcx, worker) = refused("next-in-drag", cx);
        split(&harness, &mut vcx);
        let other = chosen(&harness, &vcx);
        let next = current().chord(Command::NextPane).unwrap().to_text();
        vcx.simulate_keystrokes(&next);
        vcx.run_until_parked();
        assert_eq!(chosen(&harness, &vcx), worker);
        let said = drawn(&mut vcx, "terminal-launch-result");
        let card = drawn(&mut vcx, "stopped-card");
        let from = said.origin + point(px(1.), px(3.));
        let beside = point(said.right() - px(1.), card.bottom() + px(4.));
        vcx.simulate_mouse_move(from, None, Modifiers::none());
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_mouse_move(beside, MouseButton::Left, Modifiers::none());
        vcx.simulate_keystrokes(&next);
        vcx.run_until_parked();
        let by_key = chosen(&harness, &vcx);
        vcx.simulate_mouse_up(beside, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        let chosen = chosen(&harness, &vcx);
        harness.close(&mut vcx);
        assert_eq!(by_key, other);
        assert_eq!(chosen, other);
    }

    /// A key typed while a button of the card is held changes nothing of its click,
    /// which starts the agent and chooses its pane.
    #[gpui::test]
    fn a_key_typed_while_resume_is_held_changes_nothing(cx: &mut TestAppContext) {
        let (harness, mut vcx, worker) = stopped("typed-in-press", cx);
        split(&harness, &mut vcx);
        assert_ne!(chosen(&harness, &vcx), worker);
        let at = drawn(&mut vcx, "resume-agent").center();
        vcx.simulate_mouse_move(at, None, Modifiers::none());
        vcx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_keystrokes("x");
        vcx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        let (chosen, waits) = (chosen(&harness, &vcx), waits(&harness, &vcx));
        started(&harness);
        harness.close(&mut vcx);
        assert_eq!(chosen, worker);
        assert_eq!(waits, Some(worker));
    }

    /// Settings opened by its shortcut during the drag keeps the keys it took.
    #[gpui::test]
    fn settings_opened_in_a_drag_keeps_the_keys(cx: &mut TestAppContext) {
        let (harness, mut vcx, _) = refused("settings-in-drag", cx);
        split(&harness, &mut vcx);
        let other = chosen(&harness, &vcx);
        let said = drawn(&mut vcx, "terminal-launch-result");
        let from = said.origin + point(px(1.), px(3.));
        let to = said.bottom_right() - point(px(1.), px(3.));
        vcx.simulate_mouse_move(from, None, Modifiers::none());
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        // The harness binds no keys of the app: the shortcut, then what it does.
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-,"
        } else {
            "ctrl-,"
        });
        harness
            .window
            .update(&mut vcx, |browser, window, cx| {
                let origin = crate::desktop::settings_profiles::Origin::capture(cx);
                browser.open_settings(origin, window, cx);
                cx.notify();
            })
            .unwrap();
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        let still = chosen(&harness, &vcx);
        let panel_has_keys = harness
            .window
            .update(&mut vcx, |browser, window, _| {
                assert!(browser.settings.is_some());
                browser.navigation.as_ref().unwrap().is_focused(window)
            })
            .unwrap();
        harness.close(&mut vcx);
        assert!(!panel_has_keys, "the release took the keys from Settings");
        assert_eq!(still, other);
    }

    /// On a Mac a button let go with Control held is called the right one. The drag
    /// ends with it all the same, on the card and beside it.
    #[gpui::test]
    fn a_drag_let_go_as_a_right_click_chooses_its_pane(cx: &mut TestAppContext) {
        let (harness, mut vcx, worker) = refused("control-release", cx);
        let mut ended = Vec::new();
        for on_the_card in [true, false] {
            split(&harness, &mut vcx);
            assert_ne!(chosen(&harness, &vcx), worker);
            let said = drawn(&mut vcx, "terminal-launch-result");
            let card = drawn(&mut vcx, "stopped-card");
            let from = said.origin + point(px(1.), px(3.));
            let to = if on_the_card {
                said.bottom_right() - point(px(1.), px(3.))
            } else {
                point(said.right() - px(1.), card.bottom() + px(4.))
            };
            vcx.simulate_mouse_move(from, None, Modifiers::none());
            vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
            vcx.run_until_parked();
            vcx.refresh().unwrap();
            vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::control());
            vcx.simulate_mouse_up(to, MouseButton::Right, Modifiers::control());
            vcx.run_until_parked();
            let dragged = harness
                .window
                .read_with(&vcx, |browser, cx| {
                    browser.terminals[&worker].read(cx).said_dragged()
                })
                .unwrap();
            ended.push((chosen(&harness, &vcx) == worker, dragged));
        }
        harness.close(&mut vcx);
        assert_eq!(ended, [(true, false), (true, false)]);
    }

    /// A new press ends a drag whose release was never heard, with no move of the
    /// pointer between the two.
    #[gpui::test]
    fn a_new_press_ends_a_drag_over_a_card(cx: &mut TestAppContext) {
        let (harness, mut vcx, _) = refused("press-after-loss", cx);
        split(&harness, &mut vcx);
        let other = chosen(&harness, &vcx);
        let said = drawn(&mut vcx, "terminal-launch-result");
        let from = said.origin + point(px(1.), px(3.));
        let pane = harness
            .window
            .read_with(&vcx, |browser, _| browser.pane_bounds.borrow()[&other])
            .unwrap();
        let beside = pane.bottom_left() + point(px(6.), px(-6.));
        vcx.simulate_mouse_move(from, None, Modifiers::none());
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        vcx.refresh().unwrap();
        vcx.simulate_mouse_move(beside, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_down(beside, MouseButton::Left, Modifiers::none());
        vcx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        let copied = vcx.read_from_clipboard().and_then(|item| item.text());
        vcx.simulate_mouse_up(beside, MouseButton::Left, Modifiers::none());
        harness.close(&mut vcx);
        assert_eq!(copied.as_deref(), Some("before"));
    }

    /// A press on the card whose release was never heard chooses nothing at a
    /// later drag from another pane that is let go under the card.
    #[gpui::test]
    fn a_lost_release_takes_no_keys_from_a_later_drag(cx: &mut TestAppContext) {
        let (harness, mut vcx, worker) = refused("lost-release", cx);
        split(&harness, &mut vcx);
        let other = chosen(&harness, &vcx);
        assert_ne!(other, worker);
        let said = drawn(&mut vcx, "terminal-launch-result");
        let card = drawn(&mut vcx, "stopped-card");
        let under = point(said.right() - px(1.), card.bottom() + px(4.));
        let from = said.origin + point(px(1.), px(3.));
        let to = said.bottom_right() - point(px(1.), px(3.));
        vcx.simulate_mouse_move(from, None, Modifiers::none());
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        let pane = harness
            .window
            .read_with(&vcx, |browser, _| browser.pane_bounds.borrow()[&other])
            .unwrap();
        let beside = pane.bottom_left() + point(px(6.), px(-6.));
        vcx.simulate_mouse_move(beside, None, Modifiers::none());
        vcx.simulate_mouse_down(beside, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        vcx.simulate_mouse_move(under, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(under, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        let chosen = chosen(&harness, &vcx);
        harness.close(&mut vcx);
        assert_eq!(chosen, other);
    }

    /// A press on a button, let go beside the card, does nothing: not even
    /// with words selected before it.
    #[gpui::test]
    fn a_button_let_go_beside_the_card_takes_no_keys(cx: &mut TestAppContext) {
        let (harness, mut vcx, worker) = refused("button-beside", cx);
        let said = drawn(&mut vcx, "terminal-launch-result");
        let copied = drag_and_copy(
            &mut vcx,
            said.origin + point(px(1.), px(3.)),
            said.bottom_right() - point(px(1.), px(3.)),
        );
        split(&harness, &mut vcx);
        let other = chosen(&harness, &vcx);
        let button = drawn(&mut vcx, "start-agent").center();
        let card = drawn(&mut vcx, "stopped-card");
        let beside = point(button.x, card.bottom() + px(4.));
        vcx.simulate_mouse_move(button, None, Modifiers::none());
        vcx.simulate_mouse_down(button, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(beside, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_up(beside, MouseButton::Left, Modifiers::none());
        vcx.run_until_parked();
        let chosen = chosen(&harness, &vcx);
        harness.close(&mut vcx);
        assert_eq!(copied.as_deref(), Some(WHY));
        assert_ne!(other, worker);
        assert_eq!(chosen, other);
    }

    /// Without a time the card's first words stand still, and are copied too.
    #[gpui::test]
    fn not_running_is_copied(cx: &mut TestAppContext) {
        let (harness, mut vcx, _) = stopped("copy-label", cx);
        let card = drawn(&mut vcx, "stopped-card");
        let copied = drag_and_copy(
            &mut vcx,
            point(card.left() + px(16.), card.center().y),
            point(card.right() - px(4.), card.bottom() - px(3.)),
        );
        harness.close(&mut vcx);
        assert_eq!(copied.as_deref(), Some("Not running"));
    }

    /// So can the error under a pane whose session could not open.
    #[gpui::test]
    fn why_a_pane_could_not_open_is_copied(cx: &mut TestAppContext) {
        const REFUSED: &str = "Not allowed to open worker";
        let snapshot = Snapshot {
            states: [("worker".to_owned(), "idle".to_owned())].into(),
            observed_at: Some(Instant::now()),
            ..Default::default()
        };
        let (harness, mut vcx) = BrowserHarness::start(Some("copy-open"), false, snapshot, cx);
        let server = harness.server.as_ref().unwrap();
        server.route(
            "POST",
            "/api/terminals/open",
            FakeReply::json(
                403,
                serde_json::json!({ "detail": { "code": "forbidden", "message": REFUSED } }),
            ),
        );
        let profile = server.profile_id().to_owned();
        harness
            .window
            .update(&mut vcx, |browser, _, cx| {
                browser.layout.as_mut().unwrap().navigate_mut(|model| {
                    model.attach(Some(Attachment {
                        remote_profile: Some(profile),
                        session: "worker".into(),
                        source_socket: None,
                    }))
                });
                cx.notify();
            })
            .unwrap();
        let said = drawn(&mut vcx, "ended-message");
        let space = &crate::desktop::design::tokens().space;
        let inset = point(px(space.s12 + 1.), px(space.s8 + 3.));
        let copied = drag_and_copy(&mut vcx, said.origin + inset, said.bottom_right() - inset);
        harness.close(&mut vcx);
        let copied = copied.unwrap_or_default();
        assert!(copied.contains(REFUSED), "{copied}");
    }

    /// The count of a start goes on after a wake that came before its second,
    /// as when the clock was set back, and stands still while nobody sees it.
    #[gpui::test]
    fn a_wait_is_counted_on_after_an_early_wake_and_not_in_a_hidden_window(
        cx: &mut TestAppContext,
    ) {
        let (harness, mut vcx, worker) = stopped("slow-start-count", cx);
        let server = harness.server.as_ref().unwrap();
        let answer = server.enqueue_held(
            "POST",
            "/api/agents/worker/start",
            FakeReply::ok(serde_json::json!({
                "ok": true,
                "session": "worker",
                "already_existed": false,
                "ready": "not_waited",
            })),
        );
        click(&mut vcx, "start-agent");
        answer.wait_arrived();
        drawn(&mut vcx, "stopped-card");
        let terminal = harness
            .window
            .read_with(&vcx, |browser, _| browser.terminals[&worker].clone())
            .unwrap();
        let turn = |vcx: &VisualTestContext| {
            terminal.read_with(vcx, |terminal, _| {
                terminal.card.turn.as_ref().map(|(at, _)| *at)
            })
        };
        let asked = terminal.read_with(&vcx, |terminal, _| terminal.card.asked.unwrap().0);
        let first = turn(&vcx);

        // Only the timers' clock moves: the wake comes early.
        vcx.executor().advance_clock(Duration::from_secs(7));
        vcx.run_until_parked();
        terminal.update(&mut vcx, |terminal, _| {
            terminal.card.asked.as_mut().unwrap().0 -= 12.0;
        });
        vcx.executor().advance_clock(Duration::from_secs(7));
        vcx.run_until_parked();
        let counted = vcx.debug_bounds("terminal-launch-wait").is_some();

        vcx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
        vcx.executor().advance_clock(Duration::from_secs(7));
        vcx.run_until_parked();
        let hidden = turn(&vcx);
        vcx.simulate_visibility_change(gpui::WindowVisibility::Visible);
        vcx.run_until_parked();
        let seen = turn(&vcx);

        answer.release();
        harness.close(&mut vcx);
        assert_eq!(first, Some(asked + 5.0), "the first count is late");
        assert!(counted, "the count stood still after an early wake");
        assert_eq!(hidden, None, "a hidden window counts");
        assert!(seen.is_some(), "the count stands still once seen again");
    }

    /// Another machine may have other CLIs than the one its last session ran on.
    #[gpui::test]
    fn a_stopped_agent_that_moved_is_offered_the_clis_of_its_new_machine(cx: &mut TestAppContext) {
        let (harness, mut vcx, worker) = stopped("moved-clis", cx);
        let server = harness.server.as_ref().unwrap();
        let machines = [("firstmachine", "claude"), ("secondmachine", "codex")];
        for (machine, cli) in machines {
            let runtimes = serde_json::json!({
                "schema_version": 1,
                "machine": machine,
                "items": [{
                    "id": cli, "display_name": cli, "available": true, "launch_supported": true,
                    "setup_supported": false, "models": [], "efforts": [],
                    "authentication": "unknown",
                }],
            });
            let path = format!("/api/profile/machines/{machine}/runtimes");
            server.route("GET", &path, FakeReply::ok(runtimes));
        }
        drawn(&mut vcx, "stopped-card");
        let terminal = harness
            .window
            .read_with(&vcx, |browser, _| browser.terminals[&worker].clone())
            .unwrap();
        for (machine, cli) in machines {
            let details = AgentDetails {
                machine: Some(Machine {
                    id: machine.into(),
                    name: machine.into(),
                }),
                ..Default::default()
            };
            harness.agents.as_ref().unwrap().update(Snapshot {
                states: [("worker".to_owned(), "offline".to_owned())].into(),
                details: [("worker".to_owned(), details)].into(),
                observed_at: Some(Instant::now()),
                ..Default::default()
            });
            let own = vec![(cli.to_owned(), cli.to_owned())];
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                terminal.update(&mut vcx, |_, cx| cx.notify());
                vcx.run_until_parked();
                vcx.refresh().unwrap();
                let clis = terminal.read_with(&vcx, |terminal, _| terminal.card.clis.clone());
                if clis.as_ref() == Some(&own) {
                    break;
                }
                assert!(Instant::now() < deadline, "{clis:?} on {machine}");
                std::thread::yield_now();
            }
        }
        harness.close(&mut vcx);
    }
}
