//! Signing in to a CLI before a profile's first agent. It is the dialog the
//! Usage view opens, alone on the setup screen: for one CLI on this
//! machine, and over once an account is signed in. Nobody is asked who
//! uses the account, since there is no agent yet.
use super::sign_in::{Dialog, Ended, FieldClosed, Picked, Place, Spot};
use crate::desktop::components::{Reveal, Stops};
use agent_interface_roster::profiles::{Connection, runtime_accounts::Snapshot};
use gpui::{Context, Entity, EventEmitter, FocusHandle, Subscription, Window, div, prelude::*};
use std::{cell::Cell, rc::Rc};

/// It is over: signed in, cancelled or closed. The machine's accounts say
/// which, since a sign-in can finish as it is cancelled.
pub(in crate::desktop) struct SignInEnded;

pub(in crate::desktop) struct FirstSignIn {
    dialog: Entity<Dialog>,
    focus: FocusHandle,
    shown: Rc<Cell<bool>>,
    _events: [Subscription; 3],
}

impl EventEmitter<SignInEnded> for FirstSignIn {}

impl FirstSignIn {
    /// Sign in to `runtime` on this machine, at once: the button that opened
    /// it said so. `snapshot` is the machine's accounts as just read. While
    /// `shown` is false, no page opens and the clipboard is left alone.
    /// `scroll` is what moves the page it stands on.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::desktop) fn new(
        connection: Connection,
        snapshot: &Snapshot,
        runtime: String,
        shown: Rc<Cell<bool>>,
        stops: Option<Stops>,
        scroll: gpui::ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let machine = connection.identity().installation_id.clone();
        let place = Place {
            name: connection
                .machine_name()
                .map_or_else(|| super::words::short_id(&machine), str::to_owned),
            machine,
            local: true,
        };
        let spots = vec![Spot {
            place: place.clone(),
            unavailable: false,
        }];
        let asked = connection.clone();
        // Before the dialog is made: a code field it opens by itself takes the
        // keyboard only from what had it then.
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let visible = shown.clone();
        let dialog = cx.new(|cx| {
            let accounts = Some((snapshot, true));
            let mut dialog = Dialog::add(
                connection,
                spots,
                place,
                visible,
                accounts,
                Some(runtime),
                window,
                cx,
            );
            dialog.alone = true;
            dialog.stops = stops;
            dialog.sight = Some((Reveal::default(), scroll));
            dialog.continue_in_browser(cx);
            dialog
        });
        let events = [
            cx.subscribe(&dialog, |_, _, _: &Ended, cx| cx.emit(SignInEnded)),
            cx.subscribe(&dialog, move |first, _, _: &Picked, cx| {
                first.read(asked.clone(), cx)
            }),
            cx.subscribe_in(
                &dialog,
                window,
                |first, _, field: &FieldClosed, window, cx| {
                    if field.0.is_focused(window) {
                        window.focus(&first.focus, cx);
                    }
                },
            ),
        ];
        Self {
            dialog,
            focus,
            shown,
            _events: events,
        }
    }

    /// What takes the keyboard: its code field while that is open, else
    /// itself.
    pub(in crate::desktop) fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.dialog
            .read(cx)
            .code_field()
            .map_or_else(|| self.focus.clone(), |field| field.read(cx).focus.clone())
    }

    pub(in crate::desktop) fn composing(&self, cx: &gpui::App) -> bool {
        self.dialog
            .read(cx)
            .code_field()
            .is_some_and(|field| field.read(cx).composing())
    }

    /// Whether the keyboard is with it, or a field in it.
    pub(in crate::desktop) fn has_keys(&self, window: &Window, cx: &gpui::App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    /// Escape and the plan arrows belong to the whole first-run screen.
    /// Enter stays with the focused control.
    pub(in crate::desktop) fn screen_key(
        &self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if key.key == "escape" {
            // The focused control can disappear when the field closes.
            window.focus(&self.focus, cx);
            self.dialog.update(cx, |dialog, cx| {
                if dialog.code_field().is_some() {
                    dialog.decline_code(cx);
                } else {
                    dialog.close(cx);
                }
            });
            return true;
        }
        self.dialog
            .update(cx, |dialog, cx| dialog.plan_key(key, cx))
    }

    /// Read the machine's accounts for the dialog, when it asks for them.
    fn read(&mut self, connection: Connection, cx: &mut Context<Self>) {
        let machine = self.dialog.read(cx).machine().to_owned();
        let read = cx
            .background_executor()
            .spawn(async move { connection.runtime_accounts(&machine, None) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |first, cx| {
                first.dialog.update(cx, |dialog, cx| match &read {
                    Ok(snapshot) => dialog.sync(snapshot, true, true, cx),
                    Err(_) => dialog.hold(cx),
                })
            });
        })
        .detach();
    }
}

impl Render for FirstSignIn {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // One that ran out while it was hidden sleeps until it shows again.
        if self.shown.get() {
            self.dialog.update(cx, |dialog, cx| dialog.follow(cx));
        }
        div()
            .w_full()
            .track_focus(&self.focus)
            .on_key_down(
                cx.listener(|first, event: &gpui::KeyDownEvent, window, cx| {
                    if first.composing(cx) {
                        return;
                    }
                    let handled = first.dialog.update(cx, |dialog, cx| {
                        if dialog.stops.is_none() && event.keystroke.key == "escape" {
                            dialog.close(cx);
                            return true;
                        }
                        if first.focus.is_focused(window) {
                            return dialog.key(&event.keystroke, cx);
                        }
                        // A button keeps Enter but still copies the dialog.
                        // A code field copies only its own text.
                        dialog
                            .code_field()
                            .is_none_or(|field| !field.read(cx).focus.is_focused(window))
                            && dialog.selection.borrow_mut().key(&event.keystroke, cx)
                    });
                    if handled {
                        cx.stop_propagation();
                    }
                }),
            )
            // Where a menu has the same keys, they arrive as actions.
            .on_action(cx.listener(|first, _: &crate::desktop::Copy, _, cx| {
                first
                    .dialog
                    .update(cx, |dialog, cx| dialog.selection.borrow().copy(cx));
            }))
            .on_action(cx.listener(|first, _: &crate::desktop::SelectAll, _, cx| {
                first.dialog.update(cx, |dialog, cx| {
                    dialog.selection.borrow_mut().select_all();
                    cx.notify();
                });
            }))
            .child(self.dialog.clone())
    }
}
