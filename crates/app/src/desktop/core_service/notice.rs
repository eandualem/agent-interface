//! One action in the workspace: under AGENTS, or in New pane when the panel
//! doesn't show it. Before the profile connects it belongs to the retry screen.

use super::recovery::Phase;
use crate::desktop::{
    Browser, components as ui,
    design::{colors, tokens},
    held,
    navigation_origin::Origin,
};
use gpui::{Context, Div, KeyDownEvent, Stateful, WeakEntity, Window, div, prelude::*, px};

const START: &str = "Start Agent Interface Core";
const STOPPED: &str = "Agent Interface Core isn’t running on this computer.";

#[derive(Clone, PartialEq)]
pub(in crate::desktop) struct Notice {
    phase: Phase,
    origin: Origin,
    browser: WeakEntity<Browser>,
    pub(in crate::desktop) selected: bool,
    pub(in crate::desktop) under_agents: bool,
}

impl Notice {
    pub(in crate::desktop) fn words(&self) -> &str {
        match &self.phase {
            Phase::Updating => "Agent Interface Core is being updated.",
            Phase::Starting => "Starting Agent Interface Core…",
            Phase::Failed(reason) => reason,
            Phase::Ready if self.under_agents => {
                "Agent Interface Core isn’t running on this computer. Choose Start under AGENTS."
            }
            _ => STOPPED,
        }
    }

    pub(in crate::desktop) fn button(&self) -> Option<Stateful<Div>> {
        if self.under_agents {
            return None;
        }
        let label = match self.phase {
            Phase::Ready => "Start",
            Phase::Starting => "Starting…",
            Phase::Failed(_) => "Try again",
            _ => return None,
        };
        let ready = self.phase != Phase::Starting;
        let origin = self.origin.clone();
        let browser = self.browser.clone();
        let t = tokens();
        Some(
            ui::button_if(ready, "start-core", label, ui::Button::Primary)
                .role(gpui::accesskit::Role::Button)
                .aria_label(if label == "Start" { START } else { label })
                .when(self.selected, |el| {
                    el.border(px(t.size.hairline)).border_color(colors().text)
                })
                .when(ready, |el| {
                    el.debug_selector(|| "start-core".into())
                        .tooltip(|_, cx| cx.new(|_| ui::Tip::new(START)).into())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let _ =
                                browser.update(cx, |browser, cx| browser.press_start(&origin, cx));
                        })
                }),
        )
    }

    /// Why it failed can hold a command to run, with a long path.
    pub(in crate::desktop) fn copy(&self) -> Option<Stateful<Div>> {
        match &self.phase {
            Phase::Failed(reason) if !self.under_agents => {
                Some(ui::copy_reason("core-reason-copy", "Copy", reason.clone()))
            }
            _ => None,
        }
    }

    pub(in crate::desktop) fn line(&self) -> Div {
        let t = tokens();
        ui::text(
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(t.space.s6))
                .text_color(colors().muted)
                .flex_shrink_0(),
            &t.text.body,
        )
        .child(div().w_full().child(self.words().to_owned()))
        .children(self.button().map(|button| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(t.space.s8))
                .child(button)
                .children(self.copy())
        }))
    }
}

impl Browser {
    pub(in crate::desktop) fn service_notice(&self, cx: &Context<Self>) -> Option<Notice> {
        let watch = self.service_watch.as_ref()?;
        let phase = watch.phase(cx);
        if matches!(phase, Phase::Checking | Phase::Returned) {
            return None;
        }
        Some(Notice {
            phase: phase.clone(),
            origin: watch.origin.clone(),
            browser: cx.entity().downgrade(),
            selected: watch.selected,
            under_agents: false,
        })
    }

    pub(in crate::desktop) fn clear_service_keys(&mut self, cx: &mut Context<Self>) {
        if let Some(watch) = &mut self.service_watch {
            watch.panel_key = false;
            if std::mem::take(&mut watch.selected) {
                cx.notify();
            }
        }
    }

    /// Tab already searches a group in New pane. Only take it for the button
    /// after Focus panel, when navigation explicitly has the keys.
    pub(in crate::desktop) fn service_key(
        &mut self,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.service_watch.is_none()
            || self.outage(cx).is_none()
            || self.chooser.is_some()
            || self.menu_open()
            || !self
                .navigation
                .as_ref()
                .is_some_and(|focus| focus.is_focused(window))
        {
            return false;
        }
        let Some(notice) = self.service_notice(cx) else {
            self.clear_service_keys(cx);
            return false;
        };
        let key = &event.keystroke;
        let cold = self.profile_content_unavailable();
        let watch = self.service_watch.as_mut().unwrap();
        let tab = std::mem::take(&mut watch.panel_key) || watch.selected;
        let busy = notice.phase == Phase::Starting;
        if !key.modifiers.modified()
            && (matches!(notice.phase, Phase::Ready | Phase::Failed(_)) || (busy && watch.selected))
        {
            match key.key.as_str() {
                "tab" if tab => {
                    watch.selected = !watch.selected;
                    watch.panel_key = !watch.selected;
                    cx.notify();
                    return true;
                }
                "enter" | "space" if watch.selected || (cold && key.key == "enter") => {
                    if !busy && !held::is_held(event) {
                        self.press_start(&notice.origin, cx);
                    }
                    return true;
                }
                "escape" if watch.selected => {
                    self.clear_service_keys(cx);
                    return true;
                }
                _ => {}
            }
        }
        self.clear_service_keys(cx);
        false
    }
}
