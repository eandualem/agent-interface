//! The Claude Code login a profile's sandboxed agents use on this machine,
//! shown in Usage under This Mac's accounts. It says whether a login is
//! stored, with Sign in, which opens Claude Code's own sign-in session in a
//! pane, and, once confirmed, Switch account, after which the sign-in pane
//! says whether the account was switched or kept. The service does each on
//! the profile's connection; the app runs no CLI and no tmux command for
//! them. Nothing is kept: an answer that comes after the pane closed is
//! dropped.

use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};
use agent_interface_roster::profiles::{
    Connection, Error,
    accounts::{Declined, Failure, Started, Storage, Stored},
};
use gpui::{Context, EventEmitter, SharedString, Window, div, prelude::*, px};

/// The sign-in session a pane is to show, in the profile's tmux server.
pub(super) struct Shell {
    pub(super) profile_id: String,
    pub(super) session: String,
}

/// The session name, after `sign-in-`, of this login's sign-in.
pub(super) const SESSION: &str = "sandboxed-claude";

/// What the confirmation before switching the sandboxed agents' account says.
const SWITCH: &str = "This signs in again in a confined session. It affects every sandboxed \
     Claude Code agent in this profile on this machine, so stop those agents and let any checks \
     finish first. The current login stays until the new sign-in succeeds, and the sign-in pane \
     says whether the account was switched or kept.";

/// What a stored login the service can't tell, and says nothing of, says.
const UNTOLD: &str = "Can't tell whether a login is stored.";
/// What an answer that couldn't be read says.
const UNREADABLE: &str = "Couldn't read the service's answer.";
/// What a connection the service no longer accepts says.
const CHANGED: &str = "This profile's service changed. Open Usage again.";

/// The login, as last read.
#[derive(Default)]
struct Row {
    /// What the service read of the stored login, and the service's note
    /// beside it; `None` while it is read.
    stored: Option<(String, Option<String>)>,
    /// The service says a sign-in may replace the stored login.
    replaceable: bool,
    /// Switching the account waits to be confirmed.
    confirming: bool,
    /// A sign-in is being started.
    starting: bool,
    /// Why the last sign-in didn't start.
    refused: Option<String>,
    /// How many reads of the stored login have started, so that only the
    /// latest one's answer is shown.
    reads: u64,
}

impl Row {
    /// Start reading the stored login again, and return this read's number.
    fn start_read(&mut self) -> u64 {
        self.reads += 1;
        self.stored = None;
        self.replaceable = false;
        self.confirming = false;
        self.reads
    }

    /// Show what read `read` found, unless a later read has started since.
    fn finish_read(&mut self, read: u64, (stored, replaceable): Found) {
        if read == self.reads {
            self.stored = Some(stored);
            self.replaceable = replaceable;
            self.confirming &= replaceable;
        }
    }
}

pub(super) struct Login {
    connection: Connection,
    row: Row,
}
impl EventEmitter<Shell> for Login {}

impl Login {
    /// Read the stored login on an I/O worker.
    pub(super) fn new(connection: Connection, cx: &mut Context<Self>) -> Self {
        let mut login = Self {
            connection,
            row: Row::default(),
        };
        login.read(cx);
        login
    }

    /// Start the sign-in, then show its session in a pane; with `replace`,
    /// one that replaces the stored login.
    fn sign_in(&mut self, replace: bool, cx: &mut Context<Self>) {
        let row = &mut self.row;
        // A switch needs the person's confirmation, still standing, and the
        // service's current word that the login may be replaced.
        if row.starting || (replace && !(row.confirming && row.replaceable)) {
            return;
        }
        row.starting = true;
        row.refused = None;
        row.confirming = false;
        let connection = self.connection.clone();
        let work = cx.background_executor().spawn(async move {
            let Started { session, .. } = connection.start_sign_in("claude", true, replace)?;
            Ok::<_, Failure>(Shell {
                profile_id: connection.identity().profile_id.clone(),
                session,
            })
        });
        cx.spawn(async move |this, cx| {
            let opened = work.await;
            let _ = this.update(cx, |login, cx| {
                login.row.starting = false;
                match opened {
                    Ok(shell) => cx.emit(shell),
                    Err(failure) => {
                        // Another client stored or removed the login since
                        // the row read it: read it again, so its buttons match.
                        let stale = matches!(
                            failure,
                            Failure::Declined(Declined::LoginExists | Declined::LoginMissing)
                        );
                        login.row.refused = Some(failed(failure));
                        if stale {
                            login.read(cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Ask to confirm switching the account, or stop asking.
    fn confirm(&mut self, asking: bool, cx: &mut Context<Self>) {
        self.row.confirming = asking && self.row.replaceable;
        cx.notify();
    }

    /// Its sign-in pane closed: read the login again; the last refusal no
    /// longer holds.
    pub(super) fn sign_in_ended(&mut self, cx: &mut Context<Self>) {
        self.row.refused = None;
        self.read(cx);
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let read = self.row.start_read();
        let connection = self.connection.clone();
        let work = cx
            .background_executor()
            .spawn(async move { stored(connection.stored_login("claude", true)) });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |login, cx| {
                login.row.finish_read(read, found);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

/// What a read of the stored login found: as the row says it, and whether a
/// sign-in may replace it.
type Found = ((String, Option<String>), bool);

/// A stored login as the row says it, and the service's note when it gives
/// one beside `present` or `missing`. When it can't tell, its note is the
/// row's text.
fn stored(read: Result<Stored, Failure>) -> Found {
    match read {
        Ok(Stored {
            storage,
            message,
            replace_available,
        }) => {
            let said = match storage {
                Storage::Present => ("Signed in (login stored)".into(), message),
                Storage::Missing => ("Not signed in".into(), message),
                Storage::Unavailable => (message.unwrap_or_else(|| UNTOLD.into()), None),
            };
            (said, replace_available)
        }
        Err(failure) => ((failed(failure), None), false),
    }
}

/// Why a read or a sign-in came to nothing: the service's own words when it
/// gave them, else a sentence of the app's.
fn failed(failure: Failure) -> String {
    match failure {
        Failure::Running => "A sign-in is already running.".into(),
        Failure::Declined(Declined::ReplaceNotAllowed) => {
            "This login can't be switched to another account here.".into()
        }
        Failure::Declined(Declined::LoginExists) => {
            "The login folder wasn't empty, so the sign-in didn't start.".into()
        }
        Failure::Declined(Declined::LoginMissing) => {
            "There was no login to switch from, so the switch didn't start.".into()
        }
        Failure::Declined(Declined::SignInRunning) => {
            "A Claude Code sign-in was running, so this didn't start. If it's still open, \
             finish it in its pane (press Enter when it says it's done), then try again."
                .into()
        }
        Failure::Refused(_, message) => message,
        Failure::Connection(
            Error::BindingRequired | Error::BindingMismatch | Error::Unsupported,
        ) => CHANGED.into(),
        Failure::Connection(error @ (Error::Outdated(_) | Error::VersionUnknown)) => {
            crate::desktop::profile_picker::message(&crate::profiles::Error::Profile(error))
                .to_string()
        }
        Failure::Connection(Error::Invalid) => UNREADABLE.into(),
        Failure::Connection(Error::Refused(status)) => {
            format!("The service refused it ({status}).")
        }
        Failure::Connection(_) => "Couldn't reach the profile's service.".into(),
    }
}

impl Render for Login {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let line =
            |text: SharedString| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
        let row = &self.row;
        let mut lines = div()
            .flex()
            .flex_col()
            .child(div().text_color(c.text).child("Claude Code"));
        match &row.stored {
            None => lines = lines.child(line("Looking for a stored login…".into())),
            Some((said, note)) => {
                lines = lines
                    .child(line(said.clone().into()))
                    .children(note.clone().map(|note| line(note.into())));
            }
        }
        if row.starting {
            lines = lines.child(line("Starting the sign-in…".into()));
        }
        lines = lines.children(row.refused.clone().map(|why| line(why.into())));
        // The buttons sit under the lines and wrap, so a narrow list keeps
        // the lines readable.
        let mut buttons = div().flex().flex_wrap().gap(px(t.space.s8));
        if row.confirming {
            lines = lines.child(
                ui::text(div().text_color(c.text_2), &t.text.meta)
                    .child("Switch the sandboxed agents' Claude Code account?")
                    .child(div().text_color(c.muted).child(SWITCH)),
            );
            buttons = buttons
                .child(
                    ui::button(
                        "login-switch-confirm",
                        "Switch account",
                        ui::Button::Primary,
                    )
                    .on_click(cx.listener(|login, _, _, cx| login.sign_in(true, cx))),
                )
                .child(
                    ui::button("login-switch-cancel", "Cancel", ui::Button::Secondary)
                        .on_click(cx.listener(|login, _, _, cx| login.confirm(false, cx))),
                );
        } else {
            buttons = buttons.child(
                ui::button("login-sign-in", "Sign in", ui::Button::Secondary)
                    .on_click(cx.listener(|login, _, _, cx| login.sign_in(false, cx))),
            );
            if row.replaceable {
                buttons = buttons.child(
                    ui::button("login-switch", "Switch account…", ui::Button::Secondary)
                        .on_click(cx.listener(|login, _, _, cx| login.confirm(true, cx))),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .py(px(t.space.s6))
            .px(px(t.space.s10))
            .child(lines)
            .when(!row.starting, |el| el.child(buttons))
    }
}

#[cfg(test)]
mod tests;
