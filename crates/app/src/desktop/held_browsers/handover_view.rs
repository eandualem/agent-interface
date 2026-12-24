//! What a Browser view of a held browser shows of its handover: that the agent
//! asks for the person, what taking the window costs and the button for it,
//! and, while the view rests, whom it waits for.

use gpui::{AnyElement, App, Context, Div, Entity, div, prelude::*, px};

use super::super::{
    browser_view::BrowserView,
    components as ui,
    design::{colors, tokens},
    handover_requests::{GIVE_BACK, Hold, LOST, Step, quoted, step_button},
    site_requests::SiteRequests,
};
use super::following::Pause;

/// The hold a view shows, of a browser that can be handed over.
pub(in crate::desktop) struct HeldView {
    requests: Entity<SiteRequests>,
    hold: Hold,
    paused: Option<Pause>,
    /// Whether the person asked, in the header, to take the window.
    offered: bool,
}

/// The parts of a view that show its hold's handover: a button in the header,
/// a notice under it, and what stands in the page's place while it rests.
#[derive(Default)]
pub(in crate::desktop) struct Parts {
    pub button: Option<AnyElement>,
    pub notice: Option<AnyElement>,
    pub body: Option<AnyElement>,
}

impl HeldView {
    pub(in crate::desktop) fn new(
        requests: Entity<SiteRequests>,
        hold: Hold,
        paused: Option<Pause>,
    ) -> Self {
        Self {
            requests,
            hold,
            paused,
            offered: false,
        }
    }

    /// Whether the view rests: it watches nothing meanwhile.
    pub(in crate::desktop) fn paused(&self) -> bool {
        self.paused.is_some()
    }
}

/// A hold's handover as a view draws it.
#[derive(Default)]
struct Shown {
    agent: String,
    /// Whether the agent asks, and why.
    asked: bool,
    reason: Option<String>,
    /// Since when the handover stands.
    since: String,
    step: Option<Step>,
    note: Option<String>,
}

impl Shown {
    fn of(held: &HeldView, cx: &App) -> Option<Self> {
        let requests = held.requests.read(cx);
        let listed = requests
            .held
            .iter()
            .find(|listed| listed.is(&held.hold) && listed.here())?;
        let asking = listed.asking();
        let handovers = &requests.handovers;
        Some(Self {
            agent: listed.agent.clone(),
            asked: asking.is_some(),
            reason: asking.and_then(|asking| handovers.reason(&asking).map(str::to_owned)),
            since: listed
                .handover
                .as_ref()
                .map(|handover| handover.since.clone())
                .unwrap_or_default(),
            step: handovers.step(&held.hold).cloned(),
            note: handovers.note(&held.hold).map(str::to_owned),
        })
    }
}

impl BrowserView {
    /// What this view shows of its hold's handover; nothing for a browser
    /// that is never handed over.
    pub(in crate::desktop) fn handover_parts(&self, cx: &mut Context<Self>) -> Parts {
        let Some(held) = &self.held else {
            return Parts::default();
        };
        let shown = Shown::of(held, cx);
        let (paused, offered) = (held.paused, held.offered);
        let body = paused.map(|paused| {
            let none = Shown::default();
            resting(paused, shown.as_ref().unwrap_or(&none), cx)
        });
        // Neither while Chrome starts for the person, nor once they have it.
        let Some(shown) = shown.filter(|_| matches!(paused, None | Some(Pause::Waiting))) else {
            return Parts {
                body,
                ..Parts::default()
            };
        };
        // A refusal also stands while the view waits for the agent: only the
        // notice has the button to press again.
        let told = shown.asked || shown.note.is_some();
        let opened = paused.is_none() && offered;
        Parts {
            button: (paused.is_none() && !told).then(|| offer(!opened, cx)),
            notice: (told || opened).then(|| notice(&shown, cx)),
            body,
        }
    }

    fn hand_over(&mut self, step: Step, cx: &mut Context<Self>) {
        if let Some(held) = &mut self.held {
            held.offered = false;
            let hold = held.hold.clone();
            held.requests
                .update(cx, |requests, cx| requests.hand_over(&hold, step, cx));
        }
    }

    /// The person leaves the window to the agent, and has read why it was
    /// not opened.
    fn put_away(&mut self, cx: &mut Context<Self>) {
        if let Some(held) = &mut self.held {
            held.offered = false;
            let hold = held.hold.clone();
            held.requests
                .update(cx, |requests, cx| requests.forget_note(&hold, cx));
            cx.notify();
        }
    }
}

/// The header's button, which opens the notice and rests while that stands.
/// Were it gone, the second of two quick presses would meet the header and
/// expand the pane.
fn offer(ready: bool, cx: &mut Context<BrowserView>) -> AnyElement {
    let id = "browser-offer-window";
    ui::button_if(ready, id, "Take over", ui::Button::Quiet)
        .debug_selector(move || id.into())
        .h(px(tokens().size.chip))
        .when(ready, |el| {
            el.on_click(cx.listener(|view, _, _, cx| {
                if let Some(held) = &mut view.held {
                    held.offered = true;
                    cx.notify();
                }
            }))
        })
        .map(ui::keep_double_click)
        .into_any_element()
}

/// Why the last step was not made, in Core's words.
fn refused(note: String) -> Div {
    div()
        .debug_selector(|| "browser-window-refused".into())
        .text_color(colors().attention_text)
        .child(note)
}

/// What stands between the header and the page: what taking the window costs,
/// and the button for it under those words, never beside them: a low pane
/// cuts from below, so the button is not in sight without them.
fn notice(shown: &Shown, cx: &mut Context<BrowserView>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let heading = if shown.asked {
        format!("{} asks you to take over.", shown.agent)
    } else {
        format!("{} holds this browser.", shown.agent)
    };
    let buttons = div()
        .flex()
        .gap(px(t.space.s8))
        .child(step_button(
            "browser-take-window",
            "Open window",
            shown.step.is_none(),
            cx.listener(|view, _, _, cx| view.hand_over(Step::Take, cx)),
        ))
        .when(!shown.asked, |el| {
            el.child(
                ui::button("browser-put-away", "Not now", ui::Button::Secondary)
                    .debug_selector(|| "browser-put-away".into())
                    .on_click(cx.listener(|view, _, _, cx| view.put_away(cx))),
            )
        });
    let words = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s6))
        .child(div().text_color(c.text).child(heading))
        .children(shown.reason.as_deref().map(quoted))
        .child(LOST)
        .children(shown.note.clone().map(refused))
        .children(shown.step.as_ref().map(Step::under_way))
        .child(buttons);
    div()
        .flex_shrink_0()
        .p(px(t.space.s8))
        .child(ui::notice_with("triangle-alert", words, None))
        .into_any_element()
}

/// What stands in the page's place while the view rests for `paused`.
fn resting(paused: Pause, shown: &Shown, cx: &mut Context<BrowserView>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let column = ui::text(
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(t.space.s10))
            .px(px(t.space.s16))
            .text_center()
            .text_color(c.muted),
        &t.text.body,
    )
    // Without the page, a press does not give the view the keyboard.
    .on_any_mouse_down(|_, window, _| window.prevent_default());
    let note = shown.note.clone().map(refused);
    let column = match paused {
        Pause::Opening => match &shown.step {
            Some(step) => column.child(step.under_way()),
            // Refused: the browser's record is read to go on where it was.
            None => column.child("Connecting to the browser…").children(note),
        },
        Pause::Waiting => column
            .debug_selector(|| "browser-waits-for-agent".into())
            .child(if shown.asked {
                "The agent is waiting for you."
            } else {
                "Waiting for the agent to go on…"
            }),
        Pause::WithPerson => {
            // The list can say so while the window still opens here.
            let now = shown.step.as_ref();
            let give_back = Step::GiveBack(shown.since.clone());
            let done = step_button(
                "browser-give-back",
                "Done",
                now.is_none(),
                cx.listener(move |view, _, _, cx| view.hand_over(give_back.clone(), cx)),
            );
            column
                .child(
                    div()
                        .text_color(c.text)
                        .child("You have this browser's window."),
                )
                .child(now.map_or(GIVE_BACK, Step::under_way))
                .children(note)
                .child(LOST)
                .child(done)
        }
    };
    column.into_any_element()
}
