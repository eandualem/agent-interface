//! Signing in to a CLI before a profile's first agent. It is the dialog the
//! Usage view opens, alone on the setup screen: for one CLI on this
//! machine, and over once an account is signed in. Nobody is asked who
//! uses the account, since there is no agent yet.
use super::sign_in::{Dialog, Ended, FieldClosed, Picked, Place, Spot};
use agent_interface_roster::profiles::{Connection, runtime_accounts::Snapshot};
use gpui::{Context, Entity, EventEmitter, FocusHandle, Subscription, Window, div, prelude::*};
use std::{cell::Cell, rc::Rc};

/// How it ended.
pub(in crate::desktop) enum SignInEnded {
    /// An account is signed in.
    SignedIn,
    /// Closed or cancelled.
    Closed,
}

pub(in crate::desktop) struct FirstSignIn {
    dialog: Entity<Dialog>,
    focus: FocusHandle,
    _events: [Subscription; 3],
}

impl EventEmitter<SignInEnded> for FirstSignIn {}

impl FirstSignIn {
    /// Sign in to `runtime` on this machine, at once: the button that opened
    /// it said so. `snapshot` is the machine's accounts as just read.
    pub(in crate::desktop) fn new(
        connection: Connection,
        snapshot: &Snapshot,
        runtime: String,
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
        let dialog = cx.new(|cx| {
            let shown = Rc::new(Cell::new(true));
            let accounts = Some((snapshot, true));
            let mut dialog = Dialog::add(
                connection,
                spots,
                place,
                shown,
                accounts,
                Some(runtime),
                window,
                cx,
            );
            dialog.alone = true;
            dialog.continue_in_browser(cx);
            dialog
        });
        let events = [
            cx.subscribe(&dialog, |_, _, ended: &Ended, cx| {
                cx.emit(match ended {
                    Ended::SignedIn { .. } => SignInEnded::SignedIn,
                    Ended::Closed | Ended::Apply { .. } => SignInEnded::Closed,
                })
            }),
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
            _events: events,
        }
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
        div()
            .w_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|first, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    first.dialog.update(cx, |dialog, cx| dialog.close(cx));
                    cx.stop_propagation();
                }
            }))
            .child(self.dialog.clone())
    }
}
