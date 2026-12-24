//! Editing the displayed policy and reading its immutable history, in the
//! place of its text beside the list, or across the whole view when the
//! pane is too narrow for the list. Choosing another policy or audience
//! while a changed draft is open asks to discard it first.

use super::*;
use crate::desktop::components::Scrolling as _;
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
    /// Whether that page is an older one, so the newest can be read again.
    older: bool,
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

    /// Whether another policy or audience may take the open policy's place:
    /// an unchanged draft closes, and a changed one asks to be discarded
    /// first, so nothing moves until the person says.
    pub(super) fn release_policy(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.editor().is_some_and(|editor| editor.discard) {
            return false;
        }
        if self.editing_policy() {
            self.cancel_policy(window, cx);
        }
        !self.editing_policy()
    }

    /// Open the editor on the earlier version being read: saving it makes
    /// that text current again, checked as any edit is.
    fn restore_version(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = &mut self.open else { return };
        let Some(Mode::History(history)) = &open.policy_mode else {
            return;
        };
        let Some(text) = history
            .selected
            .as_ref()
            .and_then(|snapshot| snapshot.content.clone())
        else {
            return;
        };
        // An edit replaces the current version, so that is read first.
        if !open
            .bound
            .as_ref()
            .and_then(|bound| bound.snapshot.as_ref())
            .is_some_and(|current| current.content.is_some())
        {
            return;
        }
        open.policy_mode = None;
        self.edit_policy(window, cx);
        if let Some(editor) = self.editor() {
            let field = editor.field.clone();
            field.update(cx, |field, cx| field.set_value(&text, cx));
        }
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
        let older = before.is_some();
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
                    Ok((Some(page), _)) => {
                        history.page = Some(page);
                        history.older = older;
                    }
                    Ok((_, selected)) => history.selected = selected,
                    Err(error) => history.error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

/// The whole body of a pane too narrow for the list beside the policy: its
/// name, when an earlier version was written and what can be done, over the
/// editor or the versions.
pub(super) fn body(
    pane: &ViewPane,
    mode: &Mode,
    name: &str,
    cx: &mut Context<ViewPane>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let bar = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(t.space.s8))
        .child(
            ui::text(div().flex_1().min_w_0(), &t.text.group_title)
                .child(selection::text(pane, name, cx)),
        )
        .children(stamp(mode).map(|stamp| {
            ui::text(div().text_color(c.muted), &t.text.status)
                .child(selection::text(pane, &stamp, cx))
        }))
        .child(controls(pane, mode, cx));
    div()
        .size_full()
        .flex()
        .flex_col()
        .p(px(t.space.s16))
        .gap(px(t.space.s12))
        .child(bar)
        .child(content(pane, mode, cx))
        .into_any_element()
}

/// A quiet text button, as the reader's own are.
fn quiet(id: &'static str, label: &'static str) -> gpui::Stateful<Div> {
    ui::button(id, label, ui::Button::Quiet)
}

/// What can be done in a mode, beside the policy's name: Cancel and Save
/// while editing, or whether to discard; Back from the versions; Restore,
/// once the current text is read, and Back from an earlier version.
pub(super) fn controls(pane: &ViewPane, mode: &Mode, cx: &mut Context<ViewPane>) -> Div {
    let t = tokens();
    let bar = div().flex().flex_wrap().items_center().gap(px(t.space.s8));
    // Restore edits the current version, as Edit does, so it waits for its text.
    let current = pane
        .open
        .as_ref()
        .and_then(|open| open.bound.as_ref())
        .and_then(|bound| bound.snapshot.as_ref())
        .is_some_and(|current| current.content.is_some());
    match mode {
        Mode::Edit(editor) if editor.discard => bar
            .child("Discard your changes?")
            .child(
                quiet("policy-keep", "Keep editing")
                    .on_click(cx.listener(|pane, _, window, cx| pane.cancel_policy(window, cx))),
            )
            .child(
                ui::button("policy-discard", "Discard", ui::Button::Danger)
                    .debug_selector(|| "policy-discard".into())
                    .h(px(t.size.button - t.space.s4))
                    .px(px(t.space.s10))
                    .on_click(ui::fresh_click(cx.listener(|pane, _, window, cx| {
                        pane.leave_policy_mode(window, cx)
                    }))),
            ),
        Mode::Edit(editor) if matches!(editor.state, Save::Pending) => {
            bar.child("Saving and checking…")
        }
        Mode::Edit(editor) => bar
            .child(
                quiet("policy-cancel", "Cancel")
                    .debug_selector(|| "policy-cancel".into())
                    .on_click(cx.listener(|pane, _, window, cx| pane.cancel_policy(window, cx))),
            )
            .when(
                !matches!(editor.state, Save::Check { shown: false, .. }),
                |bar| {
                    bar.child(
                        ui::button("policy-save", "Save", ui::Button::Primary)
                            .h(px(t.size.button - t.space.s4))
                            .px(px(t.space.s10))
                            .debug_selector(|| "policy-save".into())
                            .on_click(
                                cx.listener(|pane, _, window, cx| pane.save_policy(window, cx)),
                            ),
                    )
                },
            ),
        Mode::History(history) => bar
            .when_some(
                history
                    .selected
                    .as_ref()
                    .filter(|snapshot| current && snapshot.content.is_some()),
                |bar, _| {
                    bar.child(
                        ui::icon_label_button(
                            "policy-restore",
                            "history",
                            "Restore",
                            ui::Button::Quiet,
                        )
                        .debug_selector(|| "policy-restore".into())
                        .on_click(
                            cx.listener(|pane, _, window, cx| pane.restore_version(window, cx)),
                        ),
                    )
                },
            )
            .child(
                ui::icon_label_button("policy-back", "chevron-left", "Back", ui::Button::Quiet)
                    .on_click(cx.listener(|pane, _, window, cx| pane.cancel_policy(window, cx))),
            ),
    }
}

/// When an earlier version open in the versions was written.
pub(super) fn stamp(mode: &Mode) -> Option<String> {
    match mode {
        Mode::History(history) => history
            .selected
            .as_ref()
            .map(|snapshot| written(&snapshot.created_at)),
        Mode::Edit(_) => None,
    }
}

/// A version's time as the person reads it, such as "27 Oct, 14:30"; as
/// Core wrote it when it is not a time.
fn written(at: &str) -> String {
    super::super::clock::epoch(at)
        .and_then(super::super::clock::Local::at)
        .map_or_else(|| at.to_owned(), |at| at.stamp())
}

/// The editor in its well, with what stopped a save over it; or the
/// versions; or an earlier version's text.
pub(super) fn content(pane: &ViewPane, mode: &Mode, cx: &mut Context<ViewPane>) -> AnyElement {
    let (t, c) = (tokens(), colors());
    match mode {
        Mode::Edit(editor) => {
            let mut body = div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s8));
            let current = pane.open.as_ref().and_then(|open| open.bound.as_ref());
            if let Some(notice) = current
                .and_then(|bound| bound.policy())
                .and_then(super::standalone_review_notice)
            {
                body = body.child(
                    ui::text(div().text_color(c.muted), &t.text.status)
                        .child(selection::text(pane, notice, cx)),
                );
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
                    if let Some(current) = current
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
                                        .scrolls_y()
                                        .child(selection::text(
                                            pane,
                                            current.content.as_deref().unwrap_or_default(),
                                            cx,
                                        )),
                                )
                                .child("Your draft");
                        } else {
                            body = body.child(div().flex().child(
                                quiet("policy-compare", "Compare current text").on_click(
                                    cx.listener(|pane, _, _, cx| pane.compare_policy(cx)),
                                ),
                            ));
                        }
                    } else {
                        let message = message.clone();
                        let unconfirmed = unconfirmed.clone();
                        body = body.child("Could not read the current policy.").child(
                            div()
                                .flex()
                                .child(quiet("policy-recheck", "Check again").on_click(
                                    cx.listener(move |pane, _, window, cx| {
                                        pane.check_policy(
                                            message.clone(),
                                            unconfirmed.clone(),
                                            window,
                                            cx,
                                        )
                                    }),
                                )),
                        );
                    }
                }
                _ => {}
            }
            // The text is edited in a recessed well, in the mono font.
            let well = ui::text(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .px(px(t.space.s16))
                    .py(px(t.space.s14))
                    .rounded(px(t.radius.popover))
                    .bg(c.panel)
                    .border(px(t.size.hairline))
                    .border_color(ui::rule())
                    .font_family(t.font.mono.clone()),
                &t.text.body,
            )
            .child(editor.field.clone());
            body.child(well).into_any_element()
        }
        // The versions, or an earlier version's text, scroll in its place.
        Mode::History(history) => div()
            .id("policy-history")
            .flex_1()
            .min_h_0()
            .scrolls_y()
            .child(versions(pane, history, cx))
            .into_any_element(),
    }
}

/// The versions read so far with their paging, or the earlier version open.
fn versions(pane: &ViewPane, history: &History, cx: &mut Context<ViewPane>) -> Div {
    let (t, c) = (tokens(), colors());
    let mut body = div()
        .flex()
        .flex_col()
        .gap(px(t.space.s12))
        .max_w(px(t.size.quick_prose));
    if let Some(snapshot) = &history.selected {
        return body.child(match &snapshot.content {
            Some(text) => markdown::render(&markdown::document(text), pane, cx).into_any_element(),
            None => ui::text(div().text_color(c.muted), &t.text.body)
                .child("No text was recorded for this version.")
                .into_any_element(),
        });
    }
    let said = |words: &'static str| ui::text(div().text_color(c.muted), &t.text.body).child(words);
    if history.reading.is_some() {
        body = body.child(said("Reading…"));
    }
    if let Some(error) = history.error {
        body = body.child(super::super::access::inline_error(error));
    }
    if let Some(page) = &history.page {
        if page.items.is_empty() {
            body = body.child(said("No versions recorded."));
        }
        let current = pane
            .open
            .as_ref()
            .and_then(|open| open.bound.as_ref())
            .and_then(|bound| bound.snapshot.as_ref())
            .map(|snapshot| snapshot.revision_id.as_str());
        let mut card = (!page.items.is_empty()).then(ui::group_card);
        for (at, version) in page.items.iter().enumerate() {
            let revision = version.revision_id.clone();
            let now = current == Some(revision.as_str());
            let row = ui::text(
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s12))
                    .min_h(px(t.size.card_row))
                    .px(px(t.space.s16))
                    .when(at > 0, |row| {
                        row.border_t(px(t.size.hairline)).border_color(ui::rule())
                    }),
                &t.text.row,
            )
            .child(
                div()
                    .w(px(t.size.version_when))
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .child(selection::text(pane, &written(&version.created_at), cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(c.muted)
                    .child(selection::text(
                        pane,
                        version
                            .changed_by
                            .as_deref()
                            .unwrap_or("author not recorded"),
                        cx,
                    )),
            )
            .child(if now {
                ui::text(div().text_color(c.muted), &t.text.status)
                    .child("current")
                    .into_any_element()
            } else {
                ui::button(
                    SharedString::from(format!("policy-version-{revision}")),
                    "Read",
                    ui::Button::Quiet,
                )
                .on_click(cx.listener(move |pane, _, _, cx| {
                    pane.policy_versions(None, Some(revision.clone()), cx)
                }))
                .into_any_element()
            });
            card = card.map(|card| card.child(row));
        }
        body = body.children(card).children(page.before.map(|before| {
            div()
                .flex()
                .child(quiet("policy-older", "Older versions").on_click(
                    cx.listener(move |pane, _, _, cx| pane.policy_versions(Some(before), None, cx)),
                ))
        }));
    }
    // Read again after an error, or back from an older page.
    if history.error.is_some() || history.older {
        body = body.child(
            div().flex().child(
                quiet("policy-newest", "Read newest")
                    .on_click(cx.listener(|pane, _, _, cx| pane.policy_versions(None, None, cx))),
            ),
        );
    }
    body
}

#[cfg(test)]
mod tests;
