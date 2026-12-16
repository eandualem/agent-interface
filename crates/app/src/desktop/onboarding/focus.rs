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
        if self.close_focused(window) {
            return;
        }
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

    /// Focus for a Needs screen's primary action, made once.
    pub(super) fn ensure_needs_focus(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        self.needs_focus
            .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// Whether the flow's screen is the one currently drawn.
    pub(super) fn flow_visible(&self) -> bool {
        self.stage != Stage::Scene && self.flow.is_some() && self.next() == Some(Stage::Profile)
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
            "tab" => self.close_tab(keys.shift, window, cx),
            "enter" | "space" => {
                window.dispatch_action(Box::new(crate::desktop::CloseWindow), cx);
                true
            }
            _ => false,
        }
    }

    fn close_tab(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.stage == Stage::Scene {
            window.focus(&self.focus, cx);
            return true;
        }
        if self.flow_visible() {
            let Some((flow, _)) = &self.flow else {
                return false;
            };
            let flow = flow.clone();
            return flow.update(cx, |flow, cx| flow.focus_after_close(back, window, cx));
        }
        if self.needs_screen().is_some() {
            let target = self.ensure_needs_focus(cx);
            window.focus(&target, cx);
            return true;
        }
        false
    }

    /// Keys on a Needs primary action: Tab returns to Close.
    pub(super) fn needs_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(focus) = &self.needs_focus else {
            return false;
        };
        if !focus.is_focused(window) {
            return false;
        }
        if event.keystroke.key.as_str() != "tab" {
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
        let close = self.ensure_close_focus(cx);
        window.focus(&close, cx);
        true
    }

    /// Keys on the opening scene: Tab goes to Close, other keys skip.
    pub(super) fn scene_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.close_focused(window) {
            return;
        }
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
        if event.keystroke.key == "tab" {
            let close = self.ensure_close_focus(cx);
            window.focus(&close, cx);
        } else {
            self.skip(cx);
        }
        cx.stop_propagation();
    }

    /// Focus after the flow is built or its stage moves.
    pub(super) fn focus_after_flow(
        &self,
        after: (bool, &Entity<Flow>),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (keep_close, flow) = after;
        if keep_close {
            if let Some(close) = &self.close_focus {
                window.focus(close, cx);
            }
        } else if self.stage == Stage::Scene {
            window.focus(&self.focus, cx);
        } else {
            window.focus(&flow.read(cx).focus_handle(cx), cx);
        }
    }

    fn needs_missing_note(&self) -> Option<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let text = match &self.installing {
            Some(Installing::Opened) => ui::text(div().text_color(c.muted), &t.text.meta)
                .child("Finish the installer that opened. This screen moves on by itself."),
            Some(Installing::Failed(reason)) => {
                ui::text(div().text_color(c.attention_text), &t.text.meta).child(reason.clone())
            }
            None => ui::text(div().text_color(c.muted), &t.text.meta)
                .child("If you’ve already installed it, choose Check again."),
            _ => return None,
        };
        Some(div().pt(px(t.space.s10)).child(text))
    }

    /// The Missing Essentials card body.
    pub(super) fn needs_missing_body(
        &self,
        what: &str,
        allows_terminals: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = tokens();
        let busy = self.installing == Some(Installing::Running);
        let label = if busy {
            format!("Installing {what}\u{2026}")
        } else if matches!(self.installing, Some(Installing::Failed(_))) {
            "Try again".to_owned()
        } else {
            format!("Install {what}")
        };
        let needs_focus = self.needs_focus.as_ref().expect("needs focus made");
        ui::setup_card(
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(
                    needs_button(
                        ui::setup_button("install-missing", label, true, busy),
                        needs_focus,
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.apply_choice(NeedsChoice::InstallMissing, cx)
                    })),
                )
                .children(self.needs_missing_note()),
        )
        .child(
            ui::setup_actions()
                .flex_wrap()
                .justify_between()
                .gap(px(t.space.s16))
                .when(!busy, |row| {
                    row.child(ui::text_action("missing-again", "Check again").on_click(
                        cx.listener(|view, _, _, cx| {
                            view.apply_choice(NeedsChoice::CheckMissingAgain, cx)
                        }),
                    ))
                })
                .when(allows_terminals, |row| {
                    row.child(
                        ui::text_action("terminals-only", "Continue with terminals").on_click(
                            cx.listener(|view, _, _, cx| {
                                view.apply_choice(NeedsChoice::ContinueWithTerminals, cx)
                            }),
                        ),
                    )
                }),
        )
        .into_any_element()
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
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(crate::desktop::CloseWindow), cx)
                    }),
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

/// A Needs screen's primary button, reachable from Close by Tab.
pub(super) fn needs_button(
    button: gpui::Stateful<gpui::Div>,
    focus: &FocusHandle,
) -> gpui::Stateful<gpui::Div> {
    let (t, c) = (tokens(), colors());
    button
        .track_focus(focus)
        .tab_stop(true)
        .focus_visible(|el| el.border(px(t.size.focus_ring)).border_color(c.focus))
}
