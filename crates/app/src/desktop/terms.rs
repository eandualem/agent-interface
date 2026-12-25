//! The Terms of Service and Privacy Policy, accepted before first use. Until
//! the terms in force are accepted, the app shows only this screen: no
//! library opens, no session is restored and no agent starts. The website
//! publishes the full text; the app links to it.

use std::sync::atomic::{AtomicBool, Ordering};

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
    let options = super::window_options(
        "Agent Interface",
        size(px(t.size.window_width), px(t.size.window_height)),
        size(px(t.size.window_min_width), px(t.size.window_min_height)),
        t.size.window_controls_y,
        cx,
    );
    PENDING.store(true, Ordering::Relaxed);
    cx.open_window(options, |window, cx| {
        // The first window on a new computer: its spinner, too, holds still
        // where each frame is costly.
        super::onboarding::note_renderer(window, cx);
        cx.new(|cx| {
            // Before the group its buttons are in, so Tab begins with the first.
            let focus = cx.focus_handle().tab_index(-2);
            window.focus(&focus, cx);
            super::held::asks(window, cx);
            // A button that goes while it has the keys leaves them to nothing,
            // and Enter would no longer accept.
            cx.on_focus_lost(window, |view: &mut Terms, window, cx| {
                window.focus(&view.focus, cx);
                // As in `Browser::keep_lost_focus`.
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            })
            .detach();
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
                stops: ui::Stops::default(),
                answer: ui::Reveal::default(),
                saving: false,
                problem: None,
            }
        })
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

/// Why the earlier library's folders couldn't be seen to.
fn unfinished(error: &std::io::Error) -> String {
    format!("Setup could not finish. {error}")
}

/// Why the acceptance couldn't be saved in the settings, and what to do.
fn unsaved(error: &std::io::Error) -> String {
    let Some(folder) = settings::saved_in() else {
        return format!("Your settings can't be saved. ({error})");
    };
    format!(
        "Your settings can't be saved in {}. Make sure that you can write there and that the disk isn't full, then choose Accept again. ({error})",
        folder.display()
    )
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
    /// The screen's own: Enter accepts while no button has the keys.
    focus: gpui::FocusHandle,
    stops: ui::Stops,
    /// Brings why an answer couldn't be carried out into sight.
    answer: ui::Reveal,
    /// The acceptance is being saved.
    saving: bool,
    /// Why the last answer couldn't be carried out, for people.
    problem: Option<String>,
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
                    view.problem = Some(unfinished(&error));
                    view.answer.answered();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Back to the choice about the earlier folders.
    fn choose_again(&mut self, cx: &mut Context<Self>) {
        if !self.saving && self.choice.take().is_some() {
            self.problem = None;
            cx.notify();
        }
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
        let moving = decision.is_some();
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
                saved.await.unwrap_or_else(|_| Err(std::io::Error::other("the save did not finish"))).map(|_| next)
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
                        view.problem = Some(if moving {
                            unfinished(&error)
                        } else {
                            unsaved(&error)
                        });
                        view.answer.answered();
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
        let scene = self
            .clock
            .as_ref()
            .filter(|_| self.playing())
            .map(|clock| scene::Scene::at(clock.ms()));
        let stops = self.stops.clone();
        super::design::with_lifted(|| {
            let mut draw =
                |cx: &mut Context<Self>| self.screen(scene, window, cx).into_any_element();
            // Any key skips the opening, so nothing has the keys while it plays.
            super::design::Lifted(match scene {
                Some(_) => draw(cx),
                None => stops.draw(cx, draw),
            })
        })
    }
}

/// What Accept means. Its links are controls in the flow of its words, each with
/// a place of its own for the pointer and the keys: GPUI's text with links takes
/// no keys, and looks for the pointer as if the lines weren't centred.
fn agreement() -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let ring = px(t.size.focus_ring);
    let link = |id: &'static str, label: &'static str, page: &'static str| {
        ui::stop_quiet(div().id(id))
            .debug_selector(move || id.into())
            // The ring keeps its room around the words, so they stay as it comes.
            .m(-ring)
            .border(ring)
            .border_color(gpui::transparent_black())
            .rounded(px(t.radius.icon_button))
            .cursor_pointer()
            .text_color(c.accent_text)
            .child(label)
            .on_click(move |_, _, cx| cx.open_url(page))
    };
    let terms = link("terms-of-service", "Terms of Service", TERMS_URL);
    let privacy = link("privacy-policy", "Privacy Policy", PRIVACY_URL);
    ui::text(
        div()
            .w_full()
            .flex()
            .flex_wrap()
            .justify_center()
            .text_color(c.muted),
        &t.text.meta,
    )
    .line_height(px(t.space.s18))
    .children("Accept means you agree to the ".split_inclusive(' '))
    .child(div().flex().child(terms).child(" "))
    .child("and ")
    .child(div().flex().child(privacy).child(", "))
    .child("version ")
    .child(format!("{VERSION}."))
}

impl Terms {
    fn playing(&self) -> bool {
        self.clock
            .as_ref()
            .is_some_and(|clock| clock.ms() < tokens().motion.scene_ms)
    }
    fn skip(&self, cx: &mut Context<Self>) {
        if let Some(clock) = &self.clock {
            clock.set(scene::skipped(clock.ms()));
            cx.notify();
        }
    }
    fn screen(
        &mut self,
        scene: Option<scene::Scene>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (t, c) = (tokens(), colors());
        let height = f32::from(window.viewport_size().height);
        let caption = super::window_controls::caption_height(window, cx);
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
        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(t.space.s16))
            .child(
                ui::setup_button("accept-terms", "Accept", true, self.saving)
                    .on_click(cx.listener(|view, _, window, cx| view.accept(window, cx))),
            )
            .child(agreement());
        let mut title = "Before you start";
        let mut line = "Agent Interface is a free preview.";
        let (mut points, mut body) = (Some(points), body);
        if let Some(offer) = &self.earlier {
            if self.choice.is_none() {
                title = "Your earlier library";
                line = "Choose a folder before accepting the terms.";
                points = None;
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
                        ui::text_action("change-folder-choice", "Change folder choice")
                            .on_click(cx.listener(|view, _, _, cx| view.choose_again(cx))),
                    )
                });
            }
        }
        if let Some(problem) = &self.recovery_problem {
            title = "An earlier folder move needs attention";
            line = "Your folders are still on disk.";
            points = None;
            body = div().child(problem.clone());
        }
        // What failed stands under Accept, which goes with it, or far from the
        // button under the choices.
        let answer = self.answer.answer(false, &self.stops.scroll);
        let (all, alone) = if points.is_some() {
            (Some(answer), None)
        } else {
            (None, Some(answer))
        };
        body = body.relative().children(all);
        body = body.when_some(self.problem.clone(), |body, words| {
            body.child(
                ui::text(
                    div()
                        .relative()
                        .pt(px(t.space.s10))
                        .text_color(c.attention_text)
                        .children(alone),
                    &t.text.meta,
                )
                .child(words.clone())
                .debug_selector(move || words),
            )
            .when(self.choice.is_some(), |body| {
                body.child("Choose Accept to try again.")
            })
        });
        let quit = ui::text_action("quit-terms", "Quit").on_click(|_, _, cx| cx.quit());
        let card = ui::setup_card(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(t.space.s16))
                .children(points)
                .child(body),
        );
        let card = if self.first {
            card.child(ui::setup_footer(true, ui::SetupStep::Terms, quit))
        } else {
            card.child(ui::setup_actions().justify_end().child(quit))
        };
        let sizes = self.earlier.is_none() && !self.saving;
        // Over the scene the corner is clear at any width.
        let inside = sizes && scene.is_none() && !onboarding::corner_is_clear(window);
        // Interface size is the last stop, also at the column's end.
        let card = div().w_full().tab_group().tab_index(-1).child(card);
        let card = card.into_any_element();
        let card = if inside {
            onboarding::over_interface_size(card)
        } else {
            card
        };
        let stage = onboarding::opening_content(
            "terms",
            height,
            caption,
            scene,
            Some((title.into(), line.into(), card)),
            false,
            Some(&self.stops.scroll),
        );
        let content = div()
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .capture_key_up(super::held::let_go)
            .capture_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                if !view.playing()
                    && (view.stops.drops(event, window)
                        || view.stops.key(event, &view.focus, window, cx))
                {
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                let keys = &event.keystroke.modifiers;
                if !(keys.platform || keys.control || keys.alt) {
                    match event.keystroke.key.as_str() {
                        _ if view.playing() => view.skip(cx),
                        "enter" if view.focus.is_focused(window) => view.accept(window, cx),
                        "escape" => view.choose_again(cx),
                        _ => {}
                    }
                    cx.stop_propagation();
                }
            }))
            .text_color(c.text)
            .font_family(t.font.ui.clone())
            .child(stage)
            .when_some(scene, |root, s| {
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
            .when(
                self.clock.is_some() && scene.is_none() && !self.saving,
                |root| {
                    root.child(
                        onboarding::corner(true).tab_group().tab_index(-1).child(
                            ui::stop_quiet(div().id("replay-opening"))
                                .debug_selector(|| "replay-opening".into())
                                .flex()
                                .items_center()
                                .gap(px(t.space.s10))
                                .rounded(px(t.radius.icon_button))
                                .cursor_pointer()
                                .child(ui::icon("refresh-cw", t.size.icon, c.muted))
                                .child("Replay the opening")
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.clock = Some(scene::Clock::default());
                                    cx.notify();
                                })),
                        ),
                    )
                },
            )
            .when(sizes && !inside, |root| {
                root.child(onboarding::interface_size())
            });
        super::window_controls::frame(content, "Agent Interface", window, cx).bg(ui::window_fill())
    }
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
    use gpui::{KeyDownEvent, KeyUpEvent, Keystroke, VisualTestContext, WindowHandle};
    use std::{
        cell::Cell,
        rc::Rc,
        time::{Duration, Instant},
    };

    fn save_ends(terms: WindowHandle<Terms>, cx: &mut VisualTestContext) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while terms.read_with(cx, |view, _| view.saving).unwrap_or(false) {
            assert!(Instant::now() < deadline, "the save did not end");
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
        }
        cx.run_until_parked();
    }

    /// The screen, by keys alone.
    struct Keys {
        terms: WindowHandle<Terms>,
        opened: Rc<Cell<bool>>,
        cx: VisualTestContext,
    }

    impl Keys {
        fn open(earlier: Option<Offer>, first: bool, cx: &mut gpui::TestAppContext) -> Self {
            cx.executor().allow_parking();
            Settings::default().apply();
            let opened = Rc::new(Cell::new(false));
            let opens = opened.clone();
            cx.update(|cx| show(Ok(earlier), first, move |_| opens.set(true), cx))
                .unwrap();
            let window = cx.update(|cx| cx.windows()[0]);
            let mut keys = Self {
                terms: window.downcast().unwrap(),
                opened,
                cx: VisualTestContext::from_window(window, cx),
            };
            keys.settle();
            keys
        }

        fn settle(&mut self) {
            for _ in 0..3 {
                self.cx.run_until_parked();
                // Gone once the app opened.
                let _ = self
                    .terms
                    .update(&mut self.cx, |_, window, _| window.refresh());
            }
            self.cx.run_until_parked();
        }

        /// Press `key` `times` and let it go each time, which presses a button.
        fn press(&mut self, key: &str, times: usize) {
            for _ in 0..times {
                self.key(key, false);
            }
        }

        /// `key`, still held from an earlier press, then let go.
        fn held(&mut self, key: &str) {
            self.key(key, true);
        }

        fn key(&mut self, key: &str, is_held: bool) {
            let keystroke = Keystroke::parse(key).unwrap();
            self.cx.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held,
                prefer_character_input: false,
            });
            self.settle();
            // An Enter that accepts closes the window before it is let go.
            if self.opened.get() {
                return;
            }
            self.cx.simulate_event(KeyUpEvent { keystroke });
            self.settle();
        }

        fn click(&mut self, at: gpui::Point<gpui::Pixels>) {
            self.cx.simulate_click(at, gpui::Modifiers::none());
            self.settle();
        }

        /// Why the last answer couldn't be carried out has to show in the
        /// smallest window as it comes, and to leave whoever scrolls away alone.
        #[track_caller]
        fn assert_problem_shown_once(&mut self) {
            let problem = self
                .terms
                .read_with(&self.cx, |view, _| view.problem.clone());
            let problem = problem.unwrap().expect("a problem");
            // debug_bounds wants a name that lives as long as the program.
            let problem: &'static str = Box::leak(problem.into_boxed_str());
            let low = px(420.);
            let shown = self.cx.debug_bounds(problem).unwrap();
            assert!(shown.top() >= px(0.) && shown.bottom() <= low, "{shown:?}");
            self.cx.simulate_event(gpui::ScrollWheelEvent {
                position: gpui::point(px(320.), px(210.)),
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(5000.))),
                ..Default::default()
            });
            self.settle();
            let left = self.cx.debug_bounds(problem).unwrap();
            assert!(left.bottom() > low, "all of the screen fits");
            self.settle();
            assert_eq!(self.cx.debug_bounds(problem), Some(left));
        }

        /// What was chosen, while nothing was accepted.
        fn choice(&self) -> Option<Choice> {
            assert!(!self.opened.get(), "opened without an acceptance");
            self.terms
                .read_with(&self.cx, |view, _| {
                    assert!(!view.saving && view.problem.is_none(), "accepted");
                    view.choice
                })
                .unwrap()
        }
    }

    /// An earlier library under `root`, where the app has no folder yet. Its
    /// settings go there too: a choice locks the folder they come into, and that
    /// of the test's own is locked for as long as the test runs.
    fn earlier(root: &std::path::Path) -> Offer {
        let config = root.join("config/agent-interface");
        std::os::unix::fs::symlink(&config, settings::path().unwrap().parent().unwrap()).unwrap();
        let library = root.join("tmux-workspaces");
        std::fs::create_dir(&library).unwrap();
        std::fs::write(library.join("layouts.db"), "").unwrap();
        let settings = Some(config.join("settings.toml"));
        Offer::launch_from(None, None, settings, Some(root.into()), None)
            .unwrap()
            .expect("an offer")
    }

    #[gpui::test]
    fn a_folder_choice_is_made_and_changed_with_keys_alone(cx: &mut gpui::TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let mut keys = Keys::open(Some(earlier(root.path())), false, cx);
        // No button has the keys yet, and none is the answer.
        keys.press("enter", 1);
        assert!(keys.choice().is_none());

        // Move folders, then Open library in place.
        keys.press("tab", 2);
        keys.held("enter");
        keys.held("space");
        assert!(keys.choice().is_none());
        keys.press("enter", 1);
        assert!(keys.choice() == Some(Choice::InPlace));
        keys.held("enter");
        keys.held("escape");
        assert!(keys.choice() == Some(Choice::InPlace));
        keys.press("escape", 1);
        assert!(keys.choice().is_none());
        keys.press("escape", 1);
        keys.press("enter", 1);
        assert!(keys.choice().is_none());

        // Not now goes with its screen, and Enter is Accept again.
        keys.press("tab", 3);
        keys.press("enter", 1);
        assert!(keys.choice() == Some(Choice::NotNow));
        keys.press("enter", 1);
        save_ends(keys.terms, &mut keys.cx);
        let problem = keys
            .terms
            .read_with(&keys.cx, |view, _| view.problem.clone());
        assert!(keys.opened.get() && !pending(), "{problem:?}");
    }

    #[gpui::test]
    fn a_move_that_is_not_possible_is_passed_over(cx: &mut gpui::TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let offer = earlier(root.path());
        std::fs::rename(&offer.earlier, root.path().join("elsewhere")).unwrap();
        let mut keys = Keys::open(Some(offer), false, cx);
        keys.press("tab", 1);
        keys.press("enter", 1);
        assert!(keys.choice() == Some(Choice::InPlace));
    }

    #[gpui::test]
    fn enter_on_another_button_does_not_accept(cx: &mut gpui::TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let mut keys = Keys::open(Some(earlier(root.path())), false, cx);
        let choose = |view: &mut Terms, _: &mut Window, cx: &mut Context<Terms>| {
            view.choice = Some(Choice::NotNow);
            cx.notify();
        };
        keys.terms.update(&mut keys.cx, choose).unwrap();
        // Accept, the two links, then Change folder choice.
        keys.press("tab", 4);
        keys.press("enter", 1);
        assert!(keys.choice().is_none());
        // Quit comes after it, and ends no test.
        keys.terms.update(&mut keys.cx, choose).unwrap();
        keys.press("tab", 5);
        keys.press("enter", 1);
        assert!(keys.choice() == Some(Choice::NotNow));
    }

    #[gpui::test]
    fn the_links_are_opened_with_keys_and_accept_nothing(cx: &mut gpui::TestAppContext) {
        let mut keys = Keys::open(None, false, cx);
        // They come after Accept.
        keys.press("tab", 1);
        for page in [TERMS_URL, PRIVACY_URL] {
            keys.press("tab", 1);
            keys.press("enter", 1);
            assert_eq!(keys.cx.opened_url().as_deref(), Some(page));
            assert!(keys.choice().is_none());
        }
    }

    #[gpui::test]
    fn a_link_is_opened_by_a_click_anywhere_on_it(cx: &mut gpui::TestAppContext) {
        let mut keys = Keys::open(None, false, cx);
        for right in [false, true] {
            for (link, page) in [
                ("terms-of-service", TERMS_URL),
                ("privacy-policy", PRIVACY_URL),
            ] {
                let place = keys.cx.debug_bounds(link).expect(link);
                let x = if right {
                    place.right() - px(1.)
                } else {
                    place.left() + px(1.)
                };
                keys.click(gpui::point(x, place.center().y));
                assert_eq!(keys.cx.opened_url().as_deref(), Some(page), "{right}");
                assert!(keys.choice().is_none());
            }
        }
    }

    #[gpui::test]
    fn replaying_the_opening_is_reached_before_interface_size(cx: &mut gpui::TestAppContext) {
        let mut keys = Keys::open(None, true, cx);
        // Interface size beside the column, and at its end.
        for (width, height) in [(1200., 800.), (640., 420.)] {
            keys.cx.simulate_resize(size(px(width), px(height)));
            let over = |view: &mut Terms, _: &mut Window, cx: &mut Context<Terms>| {
                let clock = scene::Clock::default();
                clock.set(tokens().motion.scene_ms);
                view.clock = Some(clock);
                cx.notify();
            };
            keys.terms.update(&mut keys.cx, over).unwrap();
            keys.settle();
            // Accept, the two links, Quit, Replay the opening.
            keys.press("tab", 5);
            assert!(keys.choice().is_none());
            keys.press("enter", 1);
            let playing = keys.terms.read_with(&keys.cx, |view, _| view.playing());
            assert!(playing.unwrap_or(false), "{width}");
        }
    }

    #[gpui::test]
    fn why_an_acceptance_failed_comes_into_sight(cx: &mut gpui::TestAppContext) {
        // A file in the folder's place: not even root can save there.
        std::fs::write(settings::path().unwrap().parent().unwrap(), "").unwrap();
        let mut keys = Keys::open(None, false, cx);
        keys.cx.simulate_resize(size(px(640.), px(420.)));
        keys.settle();
        keys.press("enter", 1);
        save_ends(keys.terms, &mut keys.cx);
        keys.settle();
        keys.assert_problem_shown_once();
    }

    #[gpui::test]
    fn why_a_move_was_not_cancelled_comes_into_sight(cx: &mut gpui::TestAppContext) {
        let root = tempfile::tempdir().unwrap();
        let pending = earlier(root.path()).leave_unfinished();
        let settings = root.path().join("config/agent-interface/settings.toml");
        let offer = Offer::launch_from(None, None, Some(settings), Some(root.path().into()), None);
        let offer = offer.unwrap().expect("an offer");
        assert!(offer.resuming);
        let mut keys = Keys::open(Some(offer), false, cx);
        keys.cx.simulate_resize(size(px(640.), px(420.)));
        keys.settle();
        // Another window ended it meanwhile.
        std::fs::remove_file(pending).unwrap();
        keys.press("tab", 1);
        keys.press("enter", 1);
        save_ends(keys.terms, &mut keys.cx);
        keys.settle();
        keys.assert_problem_shown_once();
    }

    /// What was clicked while or before the opening plays has no part in it.
    #[gpui::test]
    fn enter_only_skips_the_opening(cx: &mut gpui::TestAppContext) {
        let mut keys = Keys::open(None, true, cx);
        let clock = |keys: &Keys| {
            let ms = |view: &Terms, _: &App| view.clock.as_ref().map(scene::Clock::ms);
            keys.terms.read_with(&keys.cx, ms).unwrap().unwrap()
        };
        let set = |keys: &mut Keys, ms: f32| {
            let set = |view: &mut Terms, _: &mut Window, cx: &mut Context<Terms>| {
                let clock = scene::Clock::default();
                clock.set(ms);
                view.clock = Some(clock);
                cx.notify();
            };
            keys.terms.update(&mut keys.cx, set).unwrap();
            keys.settle();
        };
        let t = tokens();
        let motion = &t.motion;

        // Interface size lies over the scene.
        set(&mut keys, 0.);
        let row = keys.cx.debug_bounds("interface-size").unwrap();
        let larger = gpui::point(
            row.right() - px(tokens().size.revision_step / 2.),
            row.center().y,
        );
        let before = super::super::zoom::percent();
        keys.click(larger);
        let after = super::super::zoom::percent();
        assert!(after > before, "the click missed");
        assert!(clock(&keys) < motion.scene_handoff_ms);
        keys.press("enter", 1);
        assert_eq!(super::super::zoom::percent(), after);
        assert!(clock(&keys) >= motion.scene_handoff_ms);

        // Accept has the keys as the opening starts anew.
        set(&mut keys, motion.scene_ms);
        keys.press("tab", 1);
        let replay = keys.cx.debug_bounds("replay-opening").unwrap();
        keys.click(replay.center());
        assert!(clock(&keys) < motion.scene_handoff_ms);
        keys.press("enter", 1);
        assert!(keys.choice().is_none());
        assert!(clock(&keys) >= motion.scene_handoff_ms);
    }

    #[gpui::test]
    fn an_acceptance_that_cannot_be_saved_says_where_and_what_to_do(cx: &mut gpui::TestAppContext) {
        cx.executor().allow_parking();
        Settings::default().apply();
        let folder = settings::path().unwrap().parent().unwrap().to_path_buf();
        // A file in the folder's place: not even root can save there.
        std::fs::write(&folder, "").unwrap();
        let reason = std::fs::create_dir_all(&folder).unwrap_err();

        let opened = Rc::new(Cell::new(false));
        let opens = opened.clone();
        cx.update(|cx| show(Ok(None), false, move |_| opens.set(true), cx))
            .unwrap();
        let window = cx.update(|cx| cx.windows()[0]);
        let terms = window.downcast::<Terms>().unwrap();
        let mut cx = VisualTestContext::from_window(window, cx);
        // The save runs on a thread of its own.
        let accept = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.simulate_keystrokes("enter");
            save_ends(terms, cx);
        };

        let refused = |folder: &std::path::Path,
                       reason: std::io::Error,
                       cx: &mut VisualTestContext| {
            accept(cx);
            let said = format!(
                "Your settings can't be saved in {}. Make sure that you can write there and that \
                 the disk isn't full, then choose Accept again. ({reason})",
                folder.display()
            );
            let problem = terms.read_with(cx, |view, _| view.problem.clone()).unwrap();
            // debug_bounds wants a name that lives as long as the program.
            let shown = cx.debug_bounds(Box::leak(said.clone().into_boxed_str()));
            assert!(shown.is_some(), "not said: {said}\ninstead: {problem:?}");
            assert!(pending() && !opened.get(), "opened without an acceptance");
        };
        refused(&folder, reason, &mut cx);

        // A linked file is saved where the link leads, here to a missing folder.
        let gone = folder.with_file_name("gone");
        std::fs::remove_file(&folder).unwrap();
        std::fs::create_dir(&folder).unwrap();
        std::os::unix::fs::symlink(gone.join("own.toml"), folder.join("settings.toml")).unwrap();
        let reason = std::fs::File::create(gone.join("own.toml")).unwrap_err();
        refused(&gone, reason, &mut cx);

        std::fs::create_dir(&gone).unwrap();
        accept(&mut cx);
        assert!(opened.get() && !pending());
        assert!(accepted(&settings::load()));
    }
}
