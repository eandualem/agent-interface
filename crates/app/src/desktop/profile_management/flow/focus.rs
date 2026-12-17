//! The onboarding window's close control and the flow's profile check.

use super::*;

impl Flow {
    /// Start reading this computer's Git identity, or adopt the one supplied.
    pub(super) fn start_identity(computer: Option<(String, String)>, cx: &mut Context<Self>) {
        let Some(computer) = computer else {
            let work = cx
                .background_executor()
                .spawn(async { computer_identity() });
            cx.spawn(async move |this, cx| {
                let computer = work.await;
                let _ = this.update(cx, |flow, cx| flow.found_identity(computer, cx));
            })
            .detach();
            return;
        };
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |flow, cx| flow.found_identity(computer, cx));
        })
        .detach();
    }

    /// Read once the flow is set up, which first run does after this: only a
    /// Free person's flow past first run waits for Pro on it.
    pub(super) fn check_profiles(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let Ok(Some(listing)) = this.update(cx, |flow, cx| {
                let pro = pro::read(cx).is_some_and(pro::Session::is_pro);
                (!flow.first && !pro).then(|| flow.client.clone())
            }) else {
                return;
            };
            let some = cx
                .background_executor()
                .spawn(async move { listing.list(&|| true).is_ok_and(|items| !items.is_empty()) })
                .await;
            if some {
                let _ = this.update(cx, |flow, cx| {
                    flow.has_profiles = true;
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

impl Flow {
    /// The name screen's fields, in Tab order.
    pub(super) fn name_fields(&self, cx: &gpui::App) -> Vec<FocusHandle> {
        let mut fields = vec![self.name.read(cx).focus.clone()];
        if self.git.open && self.sent().is_none() {
            fields.push(self.git.name.read(cx).focus.clone());
            fields.push(self.git.email.read(cx).focus.clone());
        }
        fields
    }

    /// Leave the close button for the name screen: its first field going
    /// forward, its last going back.
    pub fn focus_after_close(
        &mut self,
        back: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some((setup, _)) = &self.setup {
            let focus = setup.read(cx).focus.clone();
            window.focus(&focus, cx);
            return true;
        }
        if let Some((form, _)) = &self.form {
            let form = form.clone();
            return form.update(cx, |form, cx| form.focus_edge(back, window, cx));
        }
        if self.screen != Screen::Name {
            return false;
        }
        let fields = self.name_fields(cx);
        let field = if back { fields.last() } else { fields.first() };
        let Some(field) = field else {
            return false;
        };
        window.focus(field, cx);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::profile_management::flow::tests::noop_cli;

    #[gpui::test]
    fn tab_navigation_includes_onboarding_close_and_returns_to_name_fields(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();

        let (flow, cx) = cx.add_window_view(|window, cx| {
            Flow::for_test(
                noop_cli(&root),
                Some(root),
                String::new(),
                None,
                (String::new(), String::new()),
                window,
                cx,
            )
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        flow.update_in(cx, |view, window, cx| {
            let close = cx.focus_handle().tab_stop(true);
            view.close_focus = Some(close.clone());
            assert!(view.git.open);
            assert!(view.name.read(cx).focus.is_focused(window));

            // Shift-Tab from the first field reaches Close.
            assert!(view.tab(true, window, cx));
            assert!(close.is_focused(window));

            // Tab from Close returns to the first field; Shift-Tab to the last.
            assert!(view.focus_after_close(false, window, cx));
            assert!(view.name.read(cx).focus.is_focused(window));
            assert!(view.tab(false, window, cx));
            assert!(view.git.name.read(cx).focus.is_focused(window));
            assert!(view.tab(false, window, cx));
            assert!(view.git.email.read(cx).focus.is_focused(window));
            assert!(view.tab(false, window, cx));
            assert!(close.is_focused(window));
            assert!(view.focus_after_close(true, window, cx));
            assert!(view.git.email.read(cx).focus.is_focused(window));
        });
    }
}
