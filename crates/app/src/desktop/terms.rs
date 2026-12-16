//! The Terms of Service and Privacy Policy, accepted before first use. Until
//! the terms in force are accepted, the app shows only this screen: no
//! library opens, no session is restored and no agent starts. The website
//! publishes the full text; the app links to it.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use gpui::{App, Context, Window, div, prelude::*, px, size};

use super::{
    components as ui,
    design::{colors, tokens},
    earlier_folders::{Choice, Offer},
    onboarding::{self, scene},
    settings::{self, Settings},
};

/// The version of the Terms of Service and Privacy Policy, as the website
/// shows it. Changing it asks everyone to accept again at their next start.
pub use agent_interface_model::TERMS_VERSION as VERSION;
pub const TERMS_URL: &str = "https://agentinterface.dev/terms/";
pub const PRIVACY_URL: &str = "https://agentinterface.dev/privacy/";

/// The plain-language summary shown above Accept.
const POINTS: [&str; 3] = [
    "Agents run on your own machines, under your own CLIs, accounts and permissions.",
    "You review and are responsible for what they do: commands, file changes, deletions, deployments and provider bills.",
    "This is a preview, provided as is.",
];

/// The acceptance screen is showing.
static PENDING: AtomicBool = AtomicBool::new(false);

/// Whether these settings record acceptance of the terms in force.
pub fn accepted(settings: &Settings) -> bool {
    settings
        .terms
        .as_ref()
        .is_some_and(|(version, _)| version == VERSION)
}

/// Whether the acceptance screen is waiting for an answer. Commands that
/// would open a window or start anything do nothing meanwhile.
pub fn pending() -> bool {
    PENDING.load(Ordering::Relaxed)
}

/// The compact single-card window the Terms page opens in, matching first-run
/// onboarding.
fn window_sizes(t: &super::design::Size) -> (gpui::Size<gpui::Pixels>, gpui::Size<gpui::Pixels>) {
    (
        size(px(t.setup_window_width), px(t.setup_stage)),
        size(px(t.setup_window_width), px(t.window_min_height)),
    )
}

/// Show the acceptance screen in a window of its own. Accept saves the
/// version and time, then runs `then`, which opens the app as usual; Quit
/// quits.
pub fn show(
    earlier: std::io::Result<Option<Offer>>,
    first: bool,
    then: impl FnOnce(&mut App) + 'static,
    cx: &mut App,
) -> Result<(), String> {
    let t = tokens();
    let (initial, min) = window_sizes(&t.size);
    let options = super::window_options(
        "Agent Interface",
        initial,
        min,
        t.size.window_controls_y,
        cx,
    );
    PENDING.store(true, Ordering::Relaxed);
    cx.open_window(options, |window, cx| {
        // The first window on a new computer: its spinner, too, holds still
        // where each frame is costly.
        super::onboarding::note_renderer(window, cx);
        let terms = cx.new(|cx| {
            let focus = cx.focus_handle();
            let close_focus = cx.focus_handle().tab_stop(true);
            window.focus(&focus, cx);
            let (earlier, recovery_problem) = match earlier {
                Ok(offer) => (offer, None),
                Err(error) => (None, Some(error.to_string())),
            };
            let fresh_settings = earlier.as_ref().is_some_and(Offer::can_use_fresh_settings);
            let recovery_status = earlier
                .as_ref()
                .filter(|o| o.resuming)
                .map(Offer::recovery_status);
            let move_problem = earlier
                .as_ref()
                .and_then(|offer| offer.move_problem().err())
                .map(|e| e.to_string());
            Terms {
                first,
                clock: (first && !onboarding::reduce_motion()).then(scene::Clock::default),
                earlier,
                recovery_problem,
                fresh_settings,
                recovery_status,
                choice: None,
                move_problem,
                then: Some(Box::new(then)),
                focus,
                close_focus,
                saving: false,
                problem: None,
                twinkle: None,
            }
        });
        terms.update(cx, |view, cx| view.start_twinkling(window, cx));
        terms
    })
    .map(|_| ())
    .map_err(|error| {
        PENDING.store(false, Ordering::Relaxed);
        error.to_string()
    })
}

/// Bring the acceptance window forward.
pub fn activate(cx: &mut App) {
    if let Some(window) = cx
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<Terms>())
    {
        let _ = window.update(cx, |_, window, _| window.activate_window());
    }
}

/// These settings, recording that the terms in force were accepted now.
fn record(mut settings: Settings, at: chrono::DateTime<chrono::Utc>) -> Settings {
    settings.terms = Some((
        VERSION.to_owned(),
        at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
    ));
    settings
}

/// What opens the app once the terms are accepted.
type Launch = Box<dyn FnOnce(&mut App)>;

struct Terms {
    first: bool,
    clock: Option<scene::Clock>,
    recovery_problem: Option<String>,
    fresh_settings: bool,
    recovery_status: Option<String>,
    earlier: Option<Offer>,
    choice: Option<Choice>,
    move_problem: Option<String>,
    then: Option<Launch>,
    /// Enter accepts, so the screen works from the keyboard.
    focus: gpui::FocusHandle,
    /// Tab reaches Close, and Enter or Space activates it.
    close_focus: gpui::FocusHandle,
    /// The acceptance is being saved.
    saving: bool,
    /// Why the last save failed.
    problem: Option<String>,
    /// When the current twinkle began, once the opening has settled.
    twinkle: Option<Instant>,
}

impl Terms {
    fn cancel_move(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let Some(offer) = self.earlier.clone() else {
            return;
        };
        self.saving = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { offer.cancel() })
                .await;
            let _ = view.update(cx, |view, cx| match result {
                Ok(()) => cx.quit(),
                Err(error) => {
                    view.saving = false;
                    view.problem = Some(error.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Save the acceptance, and open the app only once it is saved: a save
    /// that fails is shown here, and Accept tries again.
    fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.playing()
            || self.recovery_problem.is_some()
            || self.saving
            || self.then.is_none()
            || (self.earlier.is_some() && self.choice.is_none())
        {
            return;
        }
        self.saving = true;
        self.problem = None;
        cx.notify();
        let mut next = record(Settings::current(), chrono::Utc::now());
        next.intro_seen |= self.first;
        let handle = window.window_handle();
        let decision = self.earlier.clone().zip(self.choice);
        cx.spawn(async move |view, cx| {
            let result = if let Some((offer, choice)) = decision {
                cx.background_executor().spawn(async move {
                    offer.apply(choice, next.terms.as_ref().expect("recorded acceptance"))?;
                    let loaded = settings::load();
                    if !accepted(&loaded) {
                        return Err(std::io::Error::other("Could not read the saved acceptance. Reopen Agent Interface to retry"));
                    }
                    Ok(loaded)
                }).await
            } else {
                let (sender, saved) = futures::channel::oneshot::channel();
                settings::save_in_background(next.clone(), move |result| {
                    let _ = sender.send(result);
                });
                saved.await.unwrap_or_else(|_| Err(std::io::Error::other("the save did not finish"))).map(|()| next)
            };
            let _ = view.update(cx, |view, cx| {
                view.saving = false;
                match result {
                    Ok(next) => {
                        next.apply();
                        PENDING.store(false, Ordering::Relaxed);
                        if let Some(then) = view.then.take() {
                            // Open the app before this window goes, so
                            // closing the last window does not quit.
                            cx.defer(move |cx| {
                                then(cx);
                                let _ = handle.update(cx, |_, window, _| window.remove_window());
                            });
                        }
                    }
                    Err(error) => {
                        tracing::warn!(event = "terms_save_failed", %error, "Terms acceptance not saved");
                        view.problem = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for Terms {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::design::with_lifted(|| {
            super::design::Lifted(self.screen(window, cx).into_any_element())
        })
    }
}

impl Terms {
    fn playing(&self) -> bool {
        self.clock
            .as_ref()
            .is_some_and(|clock| clock.ms() < tokens().motion.scene_ms)
    }
    fn opening_scene(&self) -> Option<scene::Scene> {
        self.clock
            .as_ref()
            .filter(|_| self.playing())
            .map(|clock| scene::Scene::at(clock.ms()))
    }
    fn twinkle_start(&self) -> Option<Instant> {
        self.twinkle
            .filter(|start| start.elapsed().as_secs_f32() * 1000.0 < scene::TWINKLE_MS)
    }
    fn skip(&self, cx: &mut Context<Self>) {
        if let Some(clock) = &self.clock {
            clock.set(scene::skipped(clock.ms()));
            cx.notify();
        }
    }
    fn start_twinkling(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.clock.is_none() {
            return;
        }
        cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let alive = view.update_in(cx, |view, window, cx| {
                    if window.is_visible() {
                        view.twinkle(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }
    fn twinkle(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        if self.playing() {
            return;
        }
        if self.clock.is_none() {
            return;
        }
        self.twinkle = Some(Instant::now());
        cx.notify();
    }
    /// Keys on the acceptance card: Tab moves between Accept and Close.
    fn key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke.modifiers;
        if keys.platform {
            return;
        }
        if keys.control {
            return;
        }
        if keys.alt {
            return;
        }
        let key = event.keystroke.key.as_str();
        if key == "tab" {
            self.toggle_focus(window, cx);
        } else if self.close_focus.is_focused(window) {
            self.close_key(key, cx);
        } else {
            self.card_key(event, window, cx);
        }
        cx.stop_propagation();
    }

    fn toggle_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let next = if self.close_focus.is_focused(window) {
            &self.focus
        } else {
            &self.close_focus
        };
        window.focus(next, cx);
    }

    fn close_key(&self, key: &str, cx: &mut Context<Self>) {
        if key == "enter" || key == "space" {
            cx.quit();
        }
    }

    fn card_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.playing() {
            self.skip(cx);
        } else if event.keystroke.key.as_str() == "enter" && !event.is_held {
            self.accept(window, cx);
        }
    }
    fn screen(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (t, c) = (tokens(), colors());
        let height = f32::from(window.viewport_size().height);
        let mut points = div()
            .w_full()
            .flex()
            .flex_col()
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(c.line)
            .rounded(px(t.radius.popover));
        for (i, (point, icon)) in POINTS
            .iter()
            .zip(["server", "eye", "flask-conical"])
            .enumerate()
        {
            points = points.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(t.space.s12))
                    .px(px(t.space.s14))
                    .py(px(t.space.s10))
                    .when(i > 0, |row| {
                        row.border_t(px(t.size.hairline)).border_color(c.line)
                    })
                    .child(
                        div()
                            .pt(px(t.space.s2))
                            .child(ui::icon(icon, t.size.icon, c.muted)),
                    )
                    .child(
                        ui::text(div().flex_1().min_w_0().text_color(c.text_2), &t.text.row)
                            .line_height(px(t.space.s20))
                            .child(*point),
                    ),
            );
        }
        let agreement = format!(
            "Accept means you agree to the Terms of Service and Privacy Policy, version {VERSION}."
        );
        let links = ["Terms of Service", "Privacy Policy"].map(|label| {
            let start = agreement.find(label).unwrap();
            start..start + label.len()
        });
        let text = gpui::StyledText::new(agreement).with_highlights(links.clone().map(|range| {
            (
                range,
                gpui::HighlightStyle {
                    color: Some(c.accent_text.into()),
                    ..Default::default()
                },
            )
        }));
        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(t.space.s16))
            .child(points)
            .child(
                ui::setup_button("accept-terms", "Accept", true, self.saving)
                    .on_click(cx.listener(|view, _, window, cx| view.accept(window, cx))),
            )
            .child(
                ui::text(
                    div().w_full().text_center().text_color(c.muted),
                    &t.text.meta,
                )
                .line_height(px(t.space.s18))
                .child(
                    gpui::InteractiveText::new("terms-links", text)
                        .on_click(links.to_vec(), |index, _, cx| {
                            cx.open_url([TERMS_URL, PRIVACY_URL][index])
                        }),
                ),
            );
        let mut title = "Before you start";
        let mut line = "Agent Interface is a free preview.";
        let mut body = body;
        if let Some(offer) = &self.earlier {
            if self.choice.is_none() {
                title = "Your earlier library";
                line = "Choose a folder before accepting the terms.";
                body = div().w_full().flex().flex_col().gap(px(t.space.s10));
                if let Some(status) = &self.recovery_status {
                    body = body.child(status.clone()).child("Continue the move, or cancel the remaining steps and quit. Any folders already moved stay where they are.");
                    if self.fresh_settings {
                        body = body.child(
                            ui::button(
                                "use-moved",
                                "Use moved library with fresh settings",
                                ui::Button::Secondary,
                            )
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.choice = Some(Choice::FreshSettings);
                                cx.notify()
                            })),
                        );
                    }
                    body = body.child(
                        ui::text_action("cancel-move", "Cancel remaining move and quit")
                            .on_click(cx.listener(|view, _, _, cx| view.cancel_move(cx))),
                    );
                } else {
                    body = body.child(format!("Move the whole library folder from {} to {}.", offer.earlier.display(), offer.destination.display()))
                        .when_some(offer.settings_move(), |body, (from,to)| body.child(format!("Move also takes your settings from {} to {}.", from.display(), to.display())))
                        .child("Open in place keeps using the earlier library. Not now starts a new library.");
                }
                if let Some(problem) = &self.move_problem {
                    body = body.child(format!("Move is unavailable: {problem}."));
                } else {
                    body = body.child(
                        ui::setup_button("move-earlier", "Move folders", true, false).on_click(
                            cx.listener(|view, _, _, cx| {
                                view.choice = Some(Choice::Move);
                                cx.notify()
                            }),
                        ),
                    );
                }
                if !offer.resuming {
                    body = body
                        .child(
                            ui::setup_button("open-earlier", "Open library in place", true, false)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.choice = Some(Choice::InPlace);
                                    cx.notify()
                                })),
                        )
                        .child(
                            ui::text_action("skip-earlier", "Not now").on_click(cx.listener(
                                |view, _, _, cx| {
                                    view.choice = Some(Choice::NotNow);
                                    cx.notify()
                                },
                            )),
                        );
                }
            } else if let Some(choice) = self.choice {
                line = match choice {
                    Choice::Move => "Accept to move the earlier folders.",
                    Choice::InPlace => "Accept to keep using the earlier library in place.",
                    Choice::NotNow => "Accept to start a new library.",
                    Choice::FreshSettings => "Accept to use the moved library with fresh settings.",
                };
                body = body.when(!self.saving, |body| {
                    body.child(
                        ui::text_action("change-folder-choice", "Change folder choice").on_click(
                            cx.listener(|view, _, _, cx| {
                                view.choice = None;
                                view.problem = None;
                                cx.notify()
                            }),
                        ),
                    )
                });
            }
        }
        if let Some(problem) = &self.recovery_problem {
            title = "An earlier folder move needs attention";
            line = "Your folders are still on disk.";
            body = div().child(problem.clone());
        }
        body = body.when_some(self.problem.clone(), |body, problem| {
            body.child(
                ui::text(
                    div().pt(px(t.space.s10)).text_color(c.attention_text),
                    &t.text.meta,
                )
                .child(format!("Setup could not finish. {problem}")),
            )
            .when(self.choice.is_some() || self.earlier.is_none(), |body| {
                body.child("Choose Accept to try again.")
            })
        });
        let quit = ui::text_action("quit-terms", "Quit").on_click(|_, _, cx| cx.quit());
        let card = ui::setup_card(body);
        let card = if self.first {
            card.child(ui::setup_footer(true, ui::SetupStep::Terms, quit))
        } else {
            card.child(ui::setup_actions().justify_end().child(quit))
        };
        let opening = self.opening_scene();
        let twinkle = self.twinkle_start();
        let stage = onboarding::opening_content(
            "terms",
            height,
            opening.or(twinkle.map(settled_twinkle_scene)),
            Some((title.into(), line.into(), card.into_any_element())),
            false,
            true,
        );
        let content = div()
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                view.key(event, window, cx)
            }))
            .text_color(c.text)
            .font_family(t.font.ui.clone())
            .child(stage)
            .when_some(opening, |root, s| {
                // The press that skips the scene must never activate a control beneath it.
                root.child(scene::ticker(self.clock.clone().unwrap()))
                    .child(div().absolute().inset_0().occlude().on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|view, _, _, cx| view.skip(cx)),
                    ))
                    .child(
                        onboarding::skip_control(s.controls)
                            .on_click(cx.listener(|view, _, _, cx| view.skip(cx))),
                    )
            })
            .when_some(twinkle, |root, _| root.child(twinkle_ticker()))
            .child(close_control(&self.close_focus));
        super::window_controls::frame(content, "Agent Interface", window, cx, false)
            .bg(ui::window_fill())
    }
}

/// The settled mark's face during a twinkle, with every other part at rest.
fn settled_twinkle_scene(start: Instant) -> scene::Scene {
    scene::Scene {
        tile: 1.0,
        face: scene::Face::twinkle(start.elapsed().as_secs_f32() * 1000.0),
        name: 0.0,
        line: 0.0,
        controls: 0.0,
        settle: 1.0,
        into: 1.0,
        form: 1.0,
    }
}

/// Drives frames while the settled mark's face twinkles. It always asks for
/// the next frame so a slow paint never leaves a mid-twinkle face on screen;
/// the ticker leaves the tree once the twinkle ends, which stops the loop.
fn twinkle_ticker() -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |_, (), window, _| window.request_animation_frame(),
    )
    .absolute()
    .size_0()
}

fn close_control(close_focus: &gpui::FocusHandle) -> impl IntoElement {
    let (t, c) = (tokens(), colors());
    div()
        .absolute()
        .top(px(t.space.s8))
        .right(px(t.space.s8))
        .child(
            ui::icon_button("terms-close", "x")
                .role(gpui::accesskit::Role::Button)
                .aria_label("Close Agent Interface")
                .track_focus(close_focus)
                .tab_stop(true)
                .focus_visible(|el| el.border(px(t.size.focus_ring)).border_color(c.focus))
                .on_click(|_, _, cx| cx.quit()),
        )
}

#[cfg(test)]
pub(super) fn exercise_skip(handle: gpui::AnyWindowHandle, cx: &mut gpui::VisualTestContext) {
    let terms = handle.downcast::<Terms>().unwrap();
    // Exercise the animation even on a reduced-motion test host.
    let clock = scene::Clock::default();
    terms
        .update(cx, |view, _, cx| {
            view.clock = Some(clock.clone());
            cx.notify();
        })
        .unwrap();
    cx.refresh().unwrap();
    cx.simulate_keystrokes("enter");
    assert!(clock.ms() >= tokens().motion.scene_handoff_ms);
    terms
        .update(cx, |view, _, _| {
            assert!(!view.saving && view.then.is_some())
        })
        .unwrap();
    clock.set(tokens().motion.scene_ms);
    cx.refresh().unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settled_twinkle_scene_never_resizes_or_moves_the_mark() {
        let rest = scene::Scene::at(tokens().motion.scene_ms);
        let twinkle = settled_twinkle_scene(Instant::now());
        assert_eq!(twinkle.tile, rest.tile);
        assert_eq!(twinkle.name, rest.name);
        assert_eq!(twinkle.line, rest.line);
        assert_eq!(twinkle.controls, rest.controls);
        assert_eq!(twinkle.settle, rest.settle);
        assert_eq!(twinkle.into, rest.into);
        assert_eq!(twinkle.form, rest.form);
        assert_eq!(twinkle.mark_size(), tokens().size.setup_mark);
        assert_eq!(twinkle.top(80.0, 24.0), 24.0);
    }

    #[test]
    fn terms_window_opens_compact_for_single_card() {
        let t = tokens();
        let (initial, min) = window_sizes(&t.size);
        assert_eq!(
            initial,
            size(px(t.size.setup_window_width), px(t.size.setup_stage))
        );
        assert_eq!(
            min,
            size(px(t.size.setup_window_width), px(t.size.window_min_height))
        );
    }
}
