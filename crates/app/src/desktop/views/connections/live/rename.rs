//! Renaming a connection or a request in place: the owner's own name for
//! the other profile, which only they see. A rename is not one of the
//! pane's changes: it needs no review, and it still works while Agent
//! Backbone sends no updates.
use super::*;

/// A connection or request whose name is a field, or was just saved from
/// one.
pub(in crate::desktop::views::connections) struct Renaming {
    /// The row or page whose name became the field.
    pub selection: Selection,
    pub peer_id: String,
    /// What opened the field, which takes focus back when it closes.
    opener: gpui::FocusHandle,
    pub state: RenameState,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::desktop::views::connections) enum RenameState {
    Editing,
    /// Sent: the new name shows at once, with an arc.
    Saving(Option<String>),
    /// Taken: shown until a read lists it.
    Saved(Option<String>),
    /// Refused or not answered, and why; the field keeps what was typed.
    Failed(String),
}

/// What a rename starts from: a row's selection, profile and name.
#[derive(Clone)]
pub(in crate::desktop::views::connections) struct Rename {
    selection: Selection,
    peer_id: String,
    name: String,
}

impl Rename {
    pub(in crate::desktop::views::connections) fn of(row: &list::Row) -> Self {
        Self {
            selection: row.selection.clone(),
            peer_id: row.peer_id().to_owned(),
            name: row.name().unwrap_or_default().to_owned(),
        }
    }
}

impl Pane {
    /// Turn a row's or page's name into a field, its text selected.
    pub(in crate::desktop::views::connections) fn start_rename(
        &mut self,
        rename: Rename,
        opener: gpui::FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Rename {
            selection,
            peer_id,
            name,
        } = rename;
        self.menu = Menu::None;
        if self.live.selected.is_none() {
            self.cursor = Some(selection.clone());
        }
        self.renaming = Some(Renaming {
            selection,
            peer_id,
            opener,
            state: RenameState::Editing,
        });
        self.rename_input.update(cx, |field, cx| {
            field.set_value(&name, cx);
            field.select_all(cx);
        });
        let focus = self.rename_input.read(cx).focus.clone();
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Whether a name field is open, being edited or not saved.
    pub(in crate::desktop::views::connections) fn renaming_open(&self) -> bool {
        self.renaming
            .as_ref()
            .is_some_and(|r| matches!(r.state, RenameState::Editing | RenameState::Failed(_)))
    }

    /// The rename's state where `selection` draws its name, while its field
    /// is open there.
    pub(in crate::desktop::views::connections) fn renaming_at(
        &self,
        selection: &Selection,
    ) -> Option<&RenameState> {
        self.renaming
            .as_ref()
            .filter(|r| &r.selection == selection)
            .map(|r| &r.state)
            .filter(|state| matches!(state, RenameState::Editing | RenameState::Failed(_)))
    }

    /// The name to show for `row`: one being saved for its profile, else
    /// the one read.
    pub(in crate::desktop::views::connections) fn name_of<'a>(
        &'a self,
        row: &'a list::Row,
    ) -> Option<&'a str> {
        match &self.renaming {
            Some(Renaming {
                peer_id,
                state: RenameState::Saving(name) | RenameState::Saved(name),
                ..
            }) if peer_id == row.peer_id() => name.as_deref().or(row.display_name()),
            _ => row.name(),
        }
    }

    /// Whether the name of `row` is being saved now.
    pub(in crate::desktop::views::connections) fn saving_name(&self, row: &list::Row) -> bool {
        matches!(
            &self.renaming,
            Some(Renaming { peer_id, state: RenameState::Saving(_), .. }) if peer_id == row.peer_id()
        )
    }

    /// Save what the field holds, and give focus back to what opened it.
    pub(in crate::desktop::views::connections) fn save_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(opener) = self.commit_rename(cx) {
            self.keep_focus(&opener, window, cx);
        }
    }

    /// Close the field without saving.
    pub(in crate::desktop::views::connections) fn cancel_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(renaming) = self
            .renaming
            .take_if(|r| matches!(r.state, RenameState::Editing | RenameState::Failed(_)))
        else {
            return;
        };
        if self.rename_input.read(cx).focus.is_focused(window) {
            self.keep_focus(&renaming.opener, window, cx);
        }
        cx.notify();
    }

    /// Save what the field holds: an empty field clears the name, and an
    /// unchanged one only closes. Gives the field's opener, unless nothing
    /// was open to save.
    pub(in crate::desktop::views::connections) fn commit_rename(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<gpui::FocusHandle> {
        let renaming = self.renaming.as_ref()?;
        if !matches!(
            renaming.state,
            RenameState::Editing | RenameState::Failed(_)
        ) {
            return None;
        }
        let opener = renaming.opener.clone();
        let peer_id = renaming.peer_id.clone();
        let typed = self.rename_input.read(cx).value().trim().to_owned();
        let name = (!typed.is_empty()).then_some(typed);
        let shown = self.overview().and_then(|o| record_name(o, &peer_id));
        if name.as_deref() == shown {
            self.renaming = None;
            cx.notify();
            return Some(opener);
        }
        if let Some(sample) = &mut self.preview {
            sample.rename(&peer_id, name);
            self.renaming = None;
            cx.notify();
            return Some(opener);
        }
        if let Some(renaming) = &mut self.renaming {
            renaming.state = RenameState::Saving(name.clone());
        }
        let service = self.live.connection.clone();
        let key = request_key();
        let sent = name.clone();
        let operation = cx.background_executor().spawn({
            let peer_id = peer_id.clone();
            async move { service.rename_peer(&peer_id, sent.as_deref(), &key) }
        });
        cx.spawn(async move |this, cx| {
            let result = operation.await;
            let _ = this.update(cx, |pane, cx| {
                // A rename started since owns the field now.
                let Some(renaming) = pane.renaming.as_mut().filter(|r| {
                    r.peer_id == peer_id && r.state == RenameState::Saving(name.clone())
                }) else {
                    return;
                };
                renaming.state = match result {
                    Ok(renamed) => RenameState::Saved(renamed.local_name),
                    Err(AddError::Refused(reason)) => RenameState::Failed(reason),
                    Err(AddError::NeedsPro(feature)) => {
                        RenameState::Failed(feature.needs_pro().into())
                    }
                    Err(AddError::Connection(error)) => RenameState::Failed(failure(error)),
                };
                pane.live.inbox.update(cx, |inbox, cx| inbox.refresh(cx));
                if pane.live.visible.get() {
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
        Some(opener)
    }

    /// The name field where a row's or page's name was: the field with its
    /// keys, then what the name is for, or why it was not saved. `own` is
    /// the name the profile gives itself, which an empty field shows.
    pub(in crate::desktop::views::connections) fn rename_editor(
        &self,
        state: &RenameState,
        own: Option<&str>,
        cx: &Context<Self>,
    ) -> Div {
        let own = own.unwrap_or("Unnamed profile");
        let (t, c) = (tokens(), colors());
        let keys = |key: &'static str, word: &'static str| {
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s4))
                .child(ui::keycap(key))
                .child(ui::text(div().text_color(c.muted), &t.text.meta).child(word))
        };
        let line = match state {
            RenameState::Failed(reason) => div()
                .flex()
                .items_center()
                .gap(px(t.space.s10))
                .min_w_0()
                .child(
                    ui::text(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_color(c.attention_text),
                        &t.text.meta,
                    )
                    .child(format!("The name wasn\u{2019}t saved. {reason}")),
                )
                .child(
                    ring(ui::text_action("rename-again", "Try again"))
                        .flex_shrink_0()
                        .focusable()
                        .tab_stop(true)
                        .on_click(cx.listener(|pane, _, window, cx| pane.save_rename(window, cx))),
                )
                .child(
                    ring(ui::text_action("rename-cancel", "Cancel"))
                        .flex_shrink_0()
                        .focusable()
                        .tab_stop(true)
                        .on_click(
                            cx.listener(|pane, _, window, cx| pane.cancel_rename(window, cx)),
                        ),
                ),
            _ => ui::text(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c.muted),
                &t.text.meta,
            )
            .child(format!(
                "Only you see this name. The other profile keeps its own. Leave it empty to show \u{201c}{own}\u{201d} again."
            )),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s4))
            .min_w_0()
            .w_full()
            // A press in the field is not also a press on the row under it.
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .min_w_0()
                    .child(
                        ui::field_frame(true)
                            .flex_1()
                            .min_w_0()
                            .max_w(px(t.size.connection_name))
                            .child(hinted(&self.rename_input, own.to_owned(), cx)),
                    )
                    .child(keys("\u{21b5}", "save"))
                    .child(keys("esc", "cancel")),
            )
            .child(line)
    }
}

/// The name read for `peer_id`: the owner's own, else the profile's.
fn record_name<'a>(overview: &'a api::Overview, peer_id: &str) -> Option<&'a str> {
    overview
        .connections
        .iter()
        .find(|p| p.connection.peer_id == peer_id)
        .map(api::Peer::name)
        .or_else(|| {
            overview
                .invitations
                .iter()
                .find(|r| r.peer_id == peer_id)
                .map(api::Invitation::name)
        })
        .flatten()
}

/// Whether every record of the saved rename's profile now carries its
/// name, so the read shows it and the rename can go.
pub(super) fn settled(renaming: Option<&Renaming>, overview: &api::Overview) -> bool {
    let Some(Renaming {
        peer_id,
        state: RenameState::Saved(name),
        ..
    }) = renaming
    else {
        return false;
    };
    overview
        .connections
        .iter()
        .filter(|p| &p.connection.peer_id == peer_id)
        .all(|p| &p.local_name == name)
        && overview
            .invitations
            .iter()
            .filter(|r| &r.peer_id == peer_id)
            .all(|r| &r.local_name == name)
}
