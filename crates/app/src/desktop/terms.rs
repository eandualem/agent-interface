//! The Terms of Service and Privacy Policy, accepted before first use. Until
//! the terms in force are accepted, the app shows only this screen: no
//! library opens, no session is restored and no agent starts. The website
//! publishes the full text; the app links to it.

use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{
    App, Bounds, Context, SharedString, TitlebarOptions, Window, WindowBounds, WindowOptions, div,
    point, prelude::*, px, size,
};

use super::{
    components as ui,
    design::{colors, tokens},
    earlier_folders::{Choice, Offer},
    onboarding::scene,
    settings::{self, Settings},
};

/// The version of the Terms of Service and Privacy Policy, as the website
/// shows it. Changing it asks everyone to accept again at their next start.
pub use agent_interface_core::TERMS_VERSION as VERSION;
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
    then: impl FnOnce(&mut App) + 'static,
    cx: &mut App,
) -> Result<(), String> {
    let t = tokens();
    let options = WindowOptions {
        app_id: Some(super::APP_ID.into()),
        window_decorations: cfg!(target_os = "linux").then_some(gpui::WindowDecorations::Client),
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(t.size.window_width), px(t.size.window_height)),
            cx,
        ))),
        window_min_size: Some(size(
            px(t.size.window_min_width),
            px(t.size.window_min_height),
        )),
        titlebar: Some(TitlebarOptions {
            title: Some("Agent Interface".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(
                px(t.size.window_controls_x),
                px(t.size.window_controls_y),
            )),
        }),
        ..Default::default()
    };
    PENDING.store(true, Ordering::Relaxed);
    cx.open_window(options, |window, cx| {
        // The first window on a new computer: its spinner, too, holds still
        // where each frame is costly.
        super::onboarding::note_renderer(window, cx);
        cx.new(|cx| {
            let focus = cx.focus_handle();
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
                earlier,
                recovery_problem,
                fresh_settings,
                recovery_status,
                choice: None,
                move_problem,
                then: Some(Box::new(then)),
                focus,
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

/// What opens the app once the terms are accepted.
type Launch = Box<dyn FnOnce(&mut App)>;

struct Terms {
    recovery_problem: Option<String>,
    fresh_settings: bool,
    recovery_status: Option<String>,
    earlier: Option<Offer>,
    choice: Option<Choice>,
    move_problem: Option<String>,
    then: Option<Launch>,
    /// Enter accepts, so the screen works from the keyboard.
    focus: gpui::FocusHandle,
    /// The acceptance is being saved.
    saving: bool,
    /// Why the last save failed.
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
        if self.recovery_problem.is_some()
            || self.saving
            || self.then.is_none()
            || (self.earlier.is_some() && self.choice.is_none())
        {
            return;
        }
        self.saving = true;
        self.problem = None;
        cx.notify();
        let next = record(Settings::current(), chrono::Utc::now());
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
        let (t, c) = (tokens(), colors());
        let height = f32::from(window.viewport_size().height);
        let points = POINTS.iter().fold(
            div().w_full().flex().flex_col().gap(px(t.space.s10)),
            |list, point| {
                list.child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(t.space.s10))
                        .child(div().pt(px(t.space.s6)).child(ui::dot(c.accent)))
                        .child(
                            ui::text(div().flex_1().text_color(c.text_2), &t.text.row)
                                .child(*point),
                        ),
                )
            },
        );
        let link = |id: &'static str, label: &'static str, url: &'static str| {
            ui::text_action(id, label).on_click(move |_, _, cx| cx.open_url(url))
        };
        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .child(points)
            .child(
                div()
                    .pt(px(t.space.s16))
                    .flex()
                    .justify_center()
                    .gap(px(t.space.s8))
                    .child(link("terms-of-service", "Terms of Service", TERMS_URL))
                    .child(link("privacy-policy", "Privacy Policy", PRIVACY_URL)),
            )
            .child(
                div().pt(px(t.space.s16)).child(
                    ui::setup_button("accept-terms", "Accept", true, self.saving)
                        .on_click(cx.listener(|view, _, window, cx| view.accept(window, cx))),
                ),
            )
            .child(
                div().pt(px(t.space.s12)).flex().justify_center().text_center().child(
                    ui::text(div().text_color(c.muted), &t.text.meta).child(SharedString::from(
                        format!(
                            "Accept means you agree to the Terms of Service and Privacy Policy, version {VERSION}."
                        ),
                    )),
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
        body = body
            .when_some(self.problem.clone(), |body, problem| {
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
            })
            .child(
                div()
                    .pt(px(t.space.s12))
                    .flex()
                    .justify_center()
                    .child(ui::text_action("quit-terms", "Quit").on_click(|_, _, cx| cx.quit())),
            );
        let stage = ui::setup_stage(
            "terms",
            ui::setup_top(height),
            scene::mark(t.size.setup_mark, scene::Face::icon(), 1.0),
            ui::setup_title(title),
            ui::setup_line(line),
            body,
        );
        let content = div()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                let keys = &event.keystroke.modifiers;
                if event.keystroke.key == "enter" && !(keys.platform || keys.control || keys.alt) {
                    view.accept(window, cx);
                    cx.stop_propagation();
                }
            }))
            .bg(c.ground)
            .text_color(c.text)
            .font_family(t.font.ui.clone())
            .child(stage);
        super::window_controls::frame(content, "Agent Interface", window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_terms_in_force_count_as_accepted() {
        let mut settings = Settings::default();
        assert!(!accepted(&settings), "a fresh install has accepted nothing");
        settings.terms = Some(("2026-01-01".into(), "2026-01-01T00:00:00Z".into()));
        assert!(!accepted(&settings), "an earlier version asks again");
        settings.terms = Some((VERSION.into(), "2026-11-30T09:00:00Z".into()));
        assert!(accepted(&settings));
    }

    #[test]
    fn accepting_records_the_version_and_time() {
        let at = chrono::DateTime::parse_from_rfc3339("2026-11-30T09:30:15.250Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let settings = record(Settings::default(), at);
        assert_eq!(
            settings.terms,
            Some((VERSION.into(), "2026-11-30T09:30:15Z".into()))
        );
        assert!(accepted(&settings));
        // An upgrade from a version before the terms has no record: it asks.
        let upgraded =
            Settings::parse("theme = \"dark\"\n\n[setup]\nintro_seen = true\ndone = true\n");
        assert!(upgraded.setup_done && !accepted(&upgraded));
        // The record survives a save and a load.
        assert_eq!(Settings::parse(&settings.to_toml()).terms, settings.terms);
    }
}
