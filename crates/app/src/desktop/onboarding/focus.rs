//! The onboarding window's close control and keyboard focus.

use super::*;

impl Onboarding {
    /// Move the opening scene to the next stage when its time comes, and say
    /// what follows and whether the scene waits at handoff.
    pub(super) fn advance(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Option<Stage>, bool) {
        let next = self.next();
        let waiting = self.wait_at_handoff(next);
        if !waiting {
            if self.stage == Stage::Scene {
                self.finish_scene(next, window, cx);
            } else {
                self.move_stage(next, window, cx);
            }
        }
        (next, waiting)
    }

    /// Whether the scene has to wait at its handoff for the next screen.
    fn wait_at_handoff(&mut self, next: Option<Stage>) -> bool {
        if self.stage != Stage::Scene {
            return false;
        }
        if next.is_some() {
            return false;
        }
        let handoff = tokens().motion.scene_handoff_ms;
        if self.clock.ms() < handoff - 1.0 {
            return false;
        }
        self.clock.set(handoff - 1.0);
        true
    }

    /// Leave the scene for `next` once its full time has passed.
    fn finish_scene(&mut self, next: Option<Stage>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = next else {
            return;
        };
        if self.clock.ms() < tokens().motion.scene_ms {
            return;
        }
        self.stage = next;
        if self.directory.is_none() {
            remember(|settings| settings.intro_seen = true);
        }
        self.focus_flow(window, cx);
    }

    /// Move a non-scene stage to `next` when it changed.
    fn move_stage(&mut self, next: Option<Stage>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = next else {
            return;
        };
        if next == self.stage {
            return;
        }
        self.stage = next;
        if next == Stage::Profile {
            self.focus_flow(window, cx);
        }
    }

    fn focus_flow(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((flow, _)) = &self.flow {
            window.focus(&flow.read(cx).focus_handle(cx), cx);
        }
    }

    /// The window's close button focus, made once.
    pub(super) fn ensure_close_focus(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        self.close_focus
            .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    pub(super) fn close_focused(&self, window: &Window) -> bool {
        self.close_focus
            .as_ref()
            .is_some_and(|focus| focus.is_focused(window))
    }

    /// Keys while the onboarding close button has focus: Tab returns to the
    /// flow, and Enter or Space quits.
    pub(super) fn close_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.close_focused(window) {
            return false;
        }
        let keys = &event.keystroke.modifiers;
        if keys.platform {
            return false;
        }
        if keys.control {
            return false;
        }
        if keys.alt {
            return false;
        }
        match event.keystroke.key.as_str() {
            "tab" => {
                if let Some((flow, _)) = &self.flow {
                    let flow = flow.clone();
                    let handled = flow.update(cx, |flow, cx| {
                        flow.focus_after_close(keys.shift, window, cx)
                    });
                    if !handled {
                        window.focus(&flow.read(cx).focus_handle(cx), cx);
                    }
                }
            }
            "enter" | "space" => cx.quit(),
            _ => return false,
        }
        true
    }

    pub(super) fn close_control(&self) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        div()
            .absolute()
            .top(px(t.space.s8))
            .right(px(t.space.s8))
            .child(
                ui::icon_button("onboarding-close", "x")
                    .role(gpui::accesskit::Role::Button)
                    .aria_label("Close Agent Interface")
                    .track_focus(self.close_focus.as_ref().expect("close focus made"))
                    .tab_stop(true)
                    .focus_visible(|el| el.border(px(t.size.focus_ring)).border_color(c.focus))
                    .on_click(|_, _, cx| cx.quit()),
            )
    }

    /// First run's setup of this computer, while its flow is made.
    pub(super) fn first_run_setup(&self) -> Option<flow::FirstRunSetup> {
        self.probe.clone().map(|probe| {
            let saved = self.resume.clone();
            // This run's request and the name it was for, while setup says the
            // same request may follow: Try again sends it again. Kept in memory.
            let request = std::sync::Mutex::new((None::<String>, String::new()));
            let (asked, waited) = ((probe.clone(), saved.clone()), (probe, saved));
            flow::FirstRunSetup {
                set_up: std::sync::Arc::new(move |name: &str| {
                    let mut request = request
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if request.1 != name {
                        *request = (None, name.to_owned());
                    }
                    set_up(&asked.0, &mut request.0, asked.1.as_deref(), name)
                }),
                ready: std::sync::Arc::new(move |id: &str| {
                    ready(&waited.0, waited.1.as_deref(), id)
                }),
            }
        })
    }
}
