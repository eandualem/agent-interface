//! Editing the displayed policy and reading its immutable history. These modes
//! occupy the whole quick view so list navigation cannot replace a draft.

use super::*;
use crate::desktop::name::{NameEvent, NameField};
use agent_interface_roster::library_snapshots::{self, SaveError, Snapshot, Versions};
use gpui::{Entity, Subscription, Window};
use std::sync::atomic::Ordering;

pub(in crate::desktop::views) enum Mode {
    Edit(Editor),
    History(History),
}

pub(in crate::desktop::views) struct Editor {
    field: Entity<NameField>,
    _events: Subscription,
    discard: bool,
    replaces: String,
    state: Save,
}

enum Save {
    Ready,
    Pending,
    Refused(String),
    Check {
        message: String,
        available: bool,
        unconfirmed: Option<String>,
        shown: bool,
    },
}

#[derive(Default)]
pub(in crate::desktop::views) struct History {
    page: Option<Versions>,
    selected: Option<Box<Snapshot>>,
    error: Option<&'static str>,
    reading: Option<gpui::Task<()>>,
}

impl ViewPane {
    fn editor(&mut self) -> Option<&mut Editor> {
        match self.open.as_mut()?.policy_mode.as_mut()? {
            Mode::Edit(editor) => Some(editor),
            _ => None,
        }
    }

    pub(in crate::desktop::views) fn editing_policy(&self) -> bool {
        matches!(
            self.open.as_ref().and_then(|o| o.policy_mode.as_ref()),
            Some(Mode::Edit(_))
        )
    }

    pub(super) fn edit_policy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        let Some(snapshot) = open
            .bound
            .as_ref()
            .and_then(|bound| bound.snapshot.as_ref())
        else {
            return;
        };
        let Some(text) = &snapshot.content else {
            return;
        };
        if open.removal.asking || open.policy_mode.is_some() {
            return;
        }
        let field = cx.new(|cx| {
            let mut field = NameField::feedback(window, cx).filling();
            field.set_value(text, cx);
            field
        });
        let events = cx.subscribe_in(&field, window, |pane, _, event, window, cx| match event {
            NameEvent::Save => pane.save_policy(window, cx),
            NameEvent::Cancel => pane.cancel_policy(window, cx),
            NameEvent::Changed(_) => {
                if let Some(editor) = pane.editor() {
                    editor.discard = false;
                }
                cx.notify();
            }
        });
        let focus = field.read(cx).focus.clone();
        window.focus(&focus, cx);
        open.policy_mode = Some(Mode::Edit(Editor {
            field,
            _events: events,
            discard: false,
            replaces: snapshot.revision_id.clone(),
            state: Save::Ready,
        }));
        cx.notify();
    }

    pub(in crate::desktop::views) fn cancel_policy(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else { return };
        match &mut open.policy_mode {
            Some(Mode::Edit(editor)) => {
                if matches!(editor.state, Save::Pending) {
                    return;
                }
                if open.text.as_ref().and_then(|text| text.as_deref().ok())
                    != Some(editor.field.read(cx).value())
                {
                    editor.discard = !editor.discard;
                    cx.notify();
                    return;
                }
            }
            Some(Mode::History(history)) => {
                if history.selected.take().is_some() {
                    cx.notify();
                    return;
                }
            }
            _ => {}
        }
        self.leave_policy_mode(window, cx);
    }

    fn leave_policy_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A save can finish after the person has returned to a terminal.
        if let Some(Mode::Edit(editor)) =
            self.open.as_mut().and_then(|open| open.policy_mode.take())
            && self.visible.get()
            && editor.field.read(cx).focus.is_focused(window)
        {
            cx.emit(super::super::ViewEvent::Focus);
        }
        cx.notify();
    }

    fn compare_policy(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &mut self.open
            && let Some(Mode::Edit(editor)) = &mut open.policy_mode
            && let Save::Check {
                available: true,
                shown,
                ..
            } = &mut editor.state
            && let Some(snapshot) = open
                .bound
                .as_ref()
                .and_then(|bound| bound.snapshot.as_ref())
        {
            editor.replaces = snapshot.revision_id.clone();
            *shown = true;
            cx.notify();
        }
    }

    fn save_policy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        let Some(Mode::Edit(editor)) = &mut open.policy_mode else {
            return;
        };
        let Some(bound) = &open.bound else { return };
        let Some(original) = &bound.snapshot else {
            return;
        };
        if editor.discard || editor.field.read(cx).composing() {
            return;
        }
        // Only explicitly comparing the newer text lets Save replace it.
        // A fresh catalog arriving in the background never changes this ID.
        if matches!(
            editor.state,
            Save::Pending | Save::Check { shown: false, .. }
        ) {
            return;
        }
        let replaces = editor.replaces.clone();
        let artifact = original.artifact.clone();
        let draft = editor.field.read(cx).value().to_owned();
        let ticket = bound.ticket();
        editor.state = Save::Pending;
        editor
            .field
            .update(cx, |field, _| field.set_read_only(true));
        let save = cx
            .background_executor()
            .spawn(async move { (artifact.save_policy(&draft, &replaces), draft) });
        cx.spawn_in(window, async move |this, cx| {
            let (result, draft) = save.await;
            let _ = this.update_in(cx, |pane, window, cx| {
                let Some(open) = &mut pane.open else { return };
                let Some(bound) = &mut open.bound else { return };
                let Some(Mode::Edit(editor)) = &mut open.policy_mode else { return };
                if !bound.accepts(&ticket) { return; }
                match result {
                    Ok(policy) => {
                        bound.policy_changed(&policy, &mut pane.data);
                        open.text = None;
                        pane.leave_policy_mode(window, cx);
                        pane.load_bound_snapshot(cx);
                        pane.refetch(false, cx);
                    }
                    Err(SaveError::Refused(reason)) => {
                        editor.field.update(cx, |field, _| field.set_read_only(false));
                        editor.state = Save::Refused(super::super::access::refusal(reason));
                        cx.notify();
                    }
                    Err(SaveError::Conflict(reason)) => {
                        let reason = reason.unwrap_or_default();
                        pane.check_policy(format!("This policy changed elsewhere. {reason} Compare the current text before saving again."), None, window, cx);
                    }
                    Err(SaveError::Unknown) => pane.check_policy("Save not confirmed. Compare the current text before saving again.".into(), Some(draft), window, cx),
                }
            });
        }).detach();
        cx.notify();
    }

    fn check_policy(
        &mut self,
        message: String,
        unconfirmed: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else { return };
        let Some(Mode::Edit(editor)) = &mut open.policy_mode else {
            return;
        };
        let Some(bound) = &open.bound else { return };
        let Some(artifact) = bound.artifact.clone() else {
            return;
        };
        let ticket = bound.ticket();
        let live = ticket.clone();
        editor.state = Save::Pending;
        editor
            .field
            .update(cx, |field, _| field.set_read_only(true));
        let read = cx.background_executor().spawn(async move {
            let wanted = || live.load(Ordering::Acquire);
            let row = library_snapshots::list(artifact.connection(), artifact.kind(), &wanted)
                .ok()?
                .into_iter()
                .find(|entry| {
                    entry
                        .artifact
                        .as_ref()
                        .is_some_and(|a| a.id() == artifact.id())
                })?;
            let snapshot = artifact
                .snapshot(row.latest_revision_id.as_deref()?, &wanted)
                .ok()?;
            snapshot.content.as_ref()?;
            Some((row, snapshot))
        });
        cx.spawn_in(window, async move |this, cx| {
            let current = read.await;
            let _ = this.update_in(cx, |pane, window, cx| {
                let Some(open) = &mut pane.open else { return };
                let Some(bound) = &mut open.bound else { return };
                let Some(Mode::Edit(editor)) = &mut open.policy_mode else {
                    return;
                };
                if !bound.accepts(&ticket) {
                    return;
                }
                let available = current.is_some();
                if let Some((row, snapshot)) = current {
                    open.text = Some(Ok(snapshot.content.clone().unwrap_or_default().into()));
                    bound.reconciled(row, snapshot, &mut pane.data);
                }
                let draft = editor.field.read(cx).value();
                if available
                    && unconfirmed.as_deref() == Some(draft)
                    && open.text.as_ref().and_then(|text| text.as_deref().ok()) == Some(draft)
                {
                    pane.leave_policy_mode(window, cx);
                } else {
                    editor
                        .field
                        .update(cx, |field, _| field.set_read_only(false));
                    editor.state = Save::Check {
                        message,
                        unconfirmed,
                        available,
                        shown: false,
                    };
                }
                pane.refetch(false, cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn policy_versions(
        &mut self,
        before: Option<i64>,
        revision: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = &mut self.open else { return };
        let Some(bound) = &open.bound else { return };
        let Some(artifact) = bound.artifact.clone() else {
            return;
        };
        if open.removal.asking {
            return;
        }
        let Mode::History(history) = open
            .policy_mode
            .get_or_insert_with(|| Mode::History(History::default()))
        else {
            return;
        };
        if history.reading.is_some() {
            return;
        }
        history.error = None;
        let ticket = bound.ticket();
        let read = cx.background_executor().spawn(async move {
            let live = || ticket.load(Ordering::Acquire);
            match revision {
                Some(id) => artifact
                    .snapshot(&id, &live)
                    .map(|snapshot| (None, Some(Box::new(snapshot))))
                    .map_err(|_| "Could not read this policy version."),
                None => artifact
                    .policy_versions(before, &live)
                    .map(|page| (Some(page), None))
                    .map_err(|_| "Could not read the policy versions."),
            }
        });
        // Leaving history drops the task, including when the same policy opens again.
        history.reading = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |pane, cx| {
                let Some(Mode::History(history)) = pane
                    .open
                    .as_mut()
                    .and_then(|open| open.policy_mode.as_mut())
                else {
                    return;
                };
                history.reading = None;
                match result {
                    Ok((Some(page), _)) => history.page = Some(page),
                    Ok((_, selected)) => history.selected = selected,
                    Err(error) => history.error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

pub(super) fn body(
    pane: &ViewPane,
    mode: &Mode,
    name: &str,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let t = tokens();
    let root = div()
        .size_full()
        .flex()
        .flex_col()
        .p(px(t.space.s16))
        .gap(px(t.space.s12));
    let mut bar = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(t.space.s8))
        .child(ui::text(div().flex_1().min_w_0(), &t.text.group_title).child(name.to_owned()));
    match mode {
        Mode::Edit(editor) => {
            let mut body = div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s8));
            if editor.discard {
                bar = bar
                    .child("Discard your changes?")
                    .child(
                        ui::button("policy-keep", "Keep editing", ui::Button::Secondary).on_click(
                            cx.listener(|pane, _, window, cx| pane.cancel_policy(window, cx)),
                        ),
                    )
                    .child(
                        ui::button("policy-discard", "Discard", ui::Button::Danger).on_click(
                            cx.listener(|pane, _, window, cx| pane.leave_policy_mode(window, cx)),
                        ),
                    );
            } else if matches!(editor.state, Save::Pending) {
                bar = bar.child("Saving and checking…");
            } else {
                bar = bar.child(
                    ui::button("policy-cancel", "Cancel", ui::Button::Secondary).on_click(
                        cx.listener(|pane, _, window, cx| pane.cancel_policy(window, cx)),
                    ),
                );
                if !matches!(editor.state, Save::Check { shown: false, .. }) {
                    bar = bar.child(
                        ui::button("policy-save", "Save", ui::Button::Primary)
                            .debug_selector(|| "policy-save".into())
                            .on_click(
                                cx.listener(|pane, _, window, cx| pane.save_policy(window, cx)),
                            ),
                    );
                }
            }
            match &editor.state {
                Save::Refused(message) => {
                    body = body.child(super::super::access::inline_error(message.clone()))
                }
                Save::Check {
                    message,
                    available,
                    unconfirmed,
                    shown,
                } => {
                    body = body.child(super::super::access::inline_error(message.clone()));
                    if let Some(current) = pane
                        .open
                        .as_ref()
                        .and_then(|open| open.bound.as_ref())
                        .and_then(|bound| bound.snapshot.as_ref())
                        .filter(|_| *available)
                    {
                        if *shown {
                            body = body
                                .child(format!("Current text · {} · read only", current.label))
                                .child(
                                    div()
                                        .id("policy-compare")
                                        .flex_1()
                                        .min_h_0()
                                        .overflow_y_scroll()
                                        .child(selection::text(
                                            pane,
                                            current.content.as_deref().unwrap_or_default(),
                                            cx,
                                        )),
                                )
                                .child("Your draft");
                        } else {
                            body = body.child(
                                ui::button(
                                    "policy-compare",
                                    "Compare current text",
                                    ui::Button::Secondary,
                                )
                                .on_click(cx.listener(|pane, _, _, cx| pane.compare_policy(cx))),
                            );
                        }
                    } else {
                        let message = message.clone();
                        let unconfirmed = unconfirmed.clone();
                        body = body.child("Could not read the current policy.").child(
                            ui::button("policy-recheck", "Check again", ui::Button::Secondary)
                                .on_click(cx.listener(move |pane, _, window, cx| {
                                    pane.check_policy(
                                        message.clone(),
                                        unconfirmed.clone(),
                                        window,
                                        cx,
                                    )
                                })),
                        );
                    }
                }
                _ => {}
            }
            root.child(bar)
                .child(body.child(editor.field.clone()))
                .into_any_element()
        }
        Mode::History(history) => {
            bar = bar.child(
                ui::button("policy-current", "Back to current", ui::Button::Secondary).on_click(
                    cx.listener(|pane, _, window, cx| pane.leave_policy_mode(window, cx)),
                ),
            );
            let mut body = div()
                .id("policy-history")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll();
            if let Some(snapshot) = &history.selected {
                bar = bar.child(
                    ui::button("policy-history-list", "Versions", ui::Button::Secondary).on_click(
                        cx.listener(|pane, _, window, cx| pane.cancel_policy(window, cx)),
                    ),
                );
                body = body
                    .child(format!(
                        "{} · {} · read only",
                        snapshot.label, snapshot.created_at
                    ))
                    .child(match &snapshot.content {
                        Some(text) => {
                            markdown::render(&markdown::document(text), pane, cx).into_any_element()
                        }
                        None => div()
                            .child("No text was recorded for this version.")
                            .into_any_element(),
                    });
            } else {
                body = body.child("Versions · newest first");
                if history.reading.is_some() {
                    body = body.child(div().child("Reading…"));
                }
                if let Some(error) = history.error {
                    body = body.child(super::super::access::inline_error(error));
                }
                if let Some(page) = &history.page {
                    if page.items.is_empty() {
                        body = body.child(div().child("No versions recorded."));
                    }
                    for version in &page.items {
                        let revision = version.revision_id.clone();
                        let label = format!(
                            "{} · {} · {}",
                            version.label,
                            version.changed_by.as_deref().unwrap_or("Unknown author"),
                            version.created_at
                        );
                        body = body.child(
                            ui::button(
                                format!("policy-version-{revision}"),
                                label,
                                ui::Button::Quiet,
                            )
                            .on_click(cx.listener(
                                move |pane, _, _, cx| {
                                    pane.policy_versions(None, Some(revision.clone()), cx)
                                },
                            )),
                        );
                    }
                    if let Some(before) = page.before {
                        body = body.child(
                            ui::button("policy-older", "Older versions", ui::Button::Secondary)
                                .on_click(cx.listener(move |pane, _, _, cx| {
                                    pane.policy_versions(Some(before), None, cx)
                                })),
                        );
                    }
                }
                if history.error.is_some() || history.page.is_some() {
                    body = body.child(
                        ui::button("policy-newest", "Read newest", ui::Button::Secondary).on_click(
                            cx.listener(|pane, _, _, cx| pane.policy_versions(None, None, cx)),
                        ),
                    );
                }
            }
            root.child(bar).child(body).into_any_element()
        }
    }
}

#[cfg(test)]
mod tests;
