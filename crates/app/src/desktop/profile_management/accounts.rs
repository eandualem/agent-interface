//! The Sign-in section of a profile on the Rust service: a row for each CLI
//! its agents run, and one for the Claude Code login its sandboxed agents
//! use, saying whether a login is stored, with Sign in, which opens the
//! CLI's own sign-in session in a pane, and, for Claude Code and Codex,
//! Check, which asks the CLI itself. The sandboxed agents' Claude Code login
//! can also be switched to another account, once confirmed: the sign-in
//! pane then says whether it was switched or kept. GitHub's row is its own
//! section ([`super::github`]). The service does each of these on
//! the profile's connection; the app runs no CLI and no tmux command for
//! them. Nothing is kept: what the section shows lives as long as it does,
//! and an answer that comes after it closed is dropped.

use super::{Open, secrets::CHANGED, ui};
use crate::desktop::design::{colors, tokens};
use agent_interface_roster::profiles::{
    Connection, Error, Profile,
    accounts::{Answer, Checked, Declined, Failure, Started, Storage, Stored},
};
use gpui::{Context, EventEmitter, SharedString, Window, div, prelude::*, px};

/// A row's login: a CLI's, by its runtime ID, in the profile's store or the
/// sandboxed agents' one.
struct Tool {
    runtime: &'static str,
    sandboxed: bool,
    /// The name people know it by.
    name: &'static str,
    /// The service can ask the CLI whether it is signed in.
    checkable: bool,
}

/// The rows, in order. Antigravity CLI has no command to ask, and a check
/// asks the profile's own Claude Code.
const TOOLS: [Tool; 4] = [
    Tool {
        runtime: "claude",
        sandboxed: false,
        name: "Claude Code",
        checkable: true,
    },
    Tool {
        runtime: "claude",
        sandboxed: true,
        name: "Claude Code for sandboxed agents",
        checkable: false,
    },
    Tool {
        runtime: "codex",
        sandboxed: false,
        name: "Codex",
        checkable: true,
    },
    Tool {
        runtime: "antigravity",
        sandboxed: false,
        name: "Antigravity",
        checkable: false,
    },
];

impl Tool {
    /// Whether `session`, a sign-in session's name after `sign-in-`, is
    /// this row's.
    fn ended_by(&self, session: &str) -> bool {
        match self.sandboxed {
            true => session.strip_prefix("sandboxed-") == Some(self.runtime),
            false => session == self.runtime,
        }
    }
}

/// What the confirmation before switching the sandboxed agents' account says.
const SWITCH: &str = "This signs in again in a confined session. It affects every sandboxed \
     Claude Code agent in this profile on this machine, so stop those agents and let any checks \
     finish first. The current login stays until the new sign-in succeeds, and the sign-in pane \
     says whether the account was switched or kept.";

/// Check's label: on macOS, asking a CLI may make the system ask for
/// keychain access.
#[cfg(target_os = "macos")]
const CHECK: &str = "Check (may ask for keychain access)";
#[cfg(not(target_os = "macos"))]
const CHECK: &str = "Check";
/// What a check refused because another of the same CLI runs says.
const RUNNING: &str = "A check is already running.";
/// What a sign-in refused because a Claude Code sign-in ran says once one
/// has ended.
const RAN: &str = "A Claude Code sign-in was running, so this didn't start. Finish any \
     Claude Code sign-in still open, then try again.";
/// What a stored login the service can't tell, and says nothing of, says.
const UNTOLD: &str = "Can't tell whether a login is stored.";
/// What an answer that couldn't be read says.
const UNREADABLE: &str = "Couldn't read the service's answer.";

/// One CLI's row.
#[derive(Default)]
struct Row {
    /// What the service read of its stored login, and the service's note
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
    /// It didn't start because a sign-in of the same CLI was running, which
    /// no longer holds once that sign-in's pane ends.
    refused_running: bool,
    /// A check runs.
    checking: bool,
    /// What the last check came to.
    checked: Option<String>,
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
    fn finish_read(&mut self, read: u64, found: Found) {
        if read == self.reads {
            self.show(found);
        }
    }

    fn show(&mut self, (stored, replaceable): Found) {
        self.stored = Some(stored);
        self.replaceable = replaceable;
        self.confirming &= replaceable;
    }
}

/// The rows whose sign-in pane closed while the section was opening, whose
/// first read may be older than the sign-in.
#[derive(Default)]
struct Owed([bool; TOOLS.len()]);

impl Owed {
    /// The sign-in pane of row `index` closed.
    fn owe(&mut self, index: usize) {
        self.0[index] = true;
    }

    /// The rows to read again once the first answers are in: those owed, or
    /// none when opening failed and there is nothing to read them on.
    fn rows(self, opened: bool) -> Vec<usize> {
        (0..self.0.len())
            .filter(|&index| opened && self.0[index])
            .collect()
    }
}

pub(super) struct Section {
    connection: Option<Connection>,
    /// While the section opens, what it owes once it has.
    opening: Option<Owed>,
    /// In the order of [`TOOLS`].
    rows: [Row; TOOLS.len()],
    /// How many sign-in panes of each row have ended, so that a refusal
    /// because a sign-in of the same CLI was running that arrives after one
    /// ended is dropped.
    ended: [u64; TOOLS.len()],
}
impl EventEmitter<Open> for Section {}

impl Section {
    /// Connect to the profile and read each CLI's stored login on an I/O
    /// worker.
    pub(super) fn new(profile: Profile, cx: &mut Context<Self>) -> Self {
        super::connect_and_load(
            profile,
            |connection| {
                TOOLS.map(|tool| stored(connection.stored_login(tool.runtime, tool.sandboxed)))
            },
            |section, opened, cx| {
                let owed = section.opening.take().unwrap_or_default();
                let again = owed.rows(opened.is_ok());
                match opened {
                    Ok((connection, read)) => {
                        for (row, read) in section.rows.iter_mut().zip(read) {
                            row.show(read);
                        }
                        section.connection = Some(connection);
                        for index in again {
                            section.read(index, cx);
                        }
                    }
                    Err(error) => {
                        let why = failed(error.into());
                        for row in &mut section.rows {
                            row.stored = Some((why.clone(), None));
                        }
                    }
                }
            },
            cx,
        );
        Self {
            connection: None,
            opening: Some(Owed::default()),
            rows: Default::default(),
            ended: Default::default(),
        }
    }

    /// Start the sign-in of the CLI in row `index`, then show its session in
    /// a pane; with `replace`, one that replaces the stored login.
    fn sign_in(&mut self, index: usize, replace: bool, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let row = &mut self.rows[index];
        // A switch needs the person's confirmation, still standing, and the
        // service's current word that the login may be replaced.
        if row.starting || (replace && !(row.confirming && row.replaceable)) {
            return;
        }
        row.starting = true;
        row.refused = None;
        row.refused_running = false;
        row.confirming = false;
        let tool = &TOOLS[index];
        let (runtime, sandboxed) = (tool.runtime, tool.sandboxed);
        let ended = self.ended_of(runtime);
        let work = cx
            .background_executor()
            .spawn(async move { opened(&connection, runtime, sandboxed, replace) });
        cx.spawn(async move |this, cx| {
            let opened = work.await;
            let _ = this.update(cx, |section, cx| {
                section.rows[index].starting = false;
                match opened {
                    Ok(open) => cx.emit(open),
                    Err(failure) => {
                        let running = matches!(failure, Failure::Declined(Declined::SignInRunning));
                        if running && section.ended_of(runtime) != ended {
                            // A sign-in it waited on has ended since, but
                            // the other may still run.
                            section.rows[index].refused = Some(RAN.into());
                            cx.notify();
                            return;
                        }
                        // Another client stored or removed the login since
                        // the row read it: read it again, so its buttons match.
                        let stale = matches!(
                            failure,
                            Failure::Declined(Declined::LoginExists | Declined::LoginMissing)
                        );
                        let row = &mut section.rows[index];
                        row.refused_running = running;
                        row.refused = Some(failed(failure));
                        if stale {
                            section.read(index, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Ask the CLI in row `index` whether it is signed in, once at a time.
    fn check(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let Tool {
            runtime, checkable, ..
        } = TOOLS[index];
        let row = &mut self.rows[index];
        if !checkable || row.checking {
            return;
        }
        row.checking = true;
        row.checked = None;
        let work = cx
            .background_executor()
            .spawn(async move { checked(connection.check_sign_in(runtime)) });
        cx.spawn(async move |this, cx| {
            let checked = work.await;
            let _ = this.update(cx, |section, cx| {
                let row = &mut section.rows[index];
                row.checking = false;
                row.checked = Some(checked);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Ask to confirm switching the account of row `index`, or stop asking.
    fn confirm(&mut self, index: usize, asking: bool, cx: &mut Context<Self>) {
        let row = &mut self.rows[index];
        row.confirming = asking && row.replaceable;
        cx.notify();
    }

    /// A sign-in pane of this profile closed, by its session's name after
    /// `sign-in-`: read that login again, or, while the section opens, once
    /// it has. That row's refusal no longer holds; one of the same CLI
    /// because a sign-in was running is told in the past, as the other
    /// sign-in may still run.
    pub(super) fn sign_in_ended(&mut self, session: &str, cx: &mut Context<Self>) {
        let Some(index) = TOOLS.iter().position(|tool| tool.ended_by(session)) else {
            return;
        };
        self.ended[index] += 1;
        for (other, (tool, row)) in TOOLS.iter().zip(&mut self.rows).enumerate() {
            if tool.runtime == TOOLS[index].runtime && row.refused_running {
                row.refused = Some(RAN.into());
                row.refused_running = false;
            } else if other == index {
                row.refused = None;
            }
        }
        match &mut self.opening {
            Some(owed) => owed.owe(index),
            None => self.read(index, cx),
        }
    }

    /// How many sign-in panes of `runtime`, in either store, have ended.
    fn ended_of(&self, runtime: &str) -> u64 {
        TOOLS
            .iter()
            .zip(self.ended)
            .filter(|(tool, _)| tool.runtime == runtime)
            .map(|(_, ended)| ended)
            .sum()
    }

    #[cfg(test)]
    pub(super) fn stored_label(&self, runtime: &str) -> Option<&str> {
        let index = TOOLS.iter().position(|tool| tool.ended_by(runtime))?;
        self.rows[index]
            .stored
            .as_ref()
            .map(|(label, _)| label.as_str())
    }

    /// Read the stored login of the CLI in row `index` again.
    fn read(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let read = self.rows[index].start_read();
        let tool = &TOOLS[index];
        let (runtime, sandboxed) = (tool.runtime, tool.sandboxed);
        let work = cx
            .background_executor()
            .spawn(async move { stored(connection.stored_login(runtime, sandboxed)) });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |section, cx| {
                section.rows[index].finish_read(read, found);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

/// Start `runtime`'s sign-in on the profile's service and say which session
/// to show, whether it started now or was running, or why it can't be shown.
/// Runs on an I/O worker.
fn opened(
    connection: &Connection,
    runtime: &str,
    sandboxed: bool,
    replace: bool,
) -> Result<Open, Failure> {
    let Started { session, .. } = connection.start_sign_in(runtime, sandboxed, replace)?;
    Ok(Open::Shell {
        profile_id: connection.identity().profile_id.clone(),
        session,
    })
}

/// What a read of a stored login found: as its row says it, and whether a
/// sign-in may replace it.
type Found = ((String, Option<String>), bool);

/// A stored login as its row says it, and the service's note when it gives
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

/// What a check came to, and when, in this computer's local time.
fn checked(answer: Result<Checked, Failure>) -> String {
    let checked = match answer {
        Ok(checked) => checked,
        Err(failure) => return failed(failure),
    };
    let Some(at) = local_time(&checked.checked_at) else {
        return UNREADABLE.into();
    };
    let said = match checked.answer {
        Answer::SignedIn => "signed in.".into(),
        Answer::SignedOut => "not signed in.".into(),
        Answer::Unknown => checked
            .message
            .unwrap_or_else(|| "couldn't tell whether it's signed in.".into()),
    };
    format!("Checked at {at}: {said}")
}

/// An RFC 3339 time as this computer's local time of day.
fn local_time(at: &str) -> Option<String> {
    let at = chrono::DateTime::parse_from_rfc3339(at).ok()?;
    Some(
        at.with_timezone(&chrono::Local)
            .format("%H:%M:%S")
            .to_string(),
    )
}

/// Why a read, a sign-in or a check came to nothing: the service's own words
/// when it gave them, else a sentence of the app's.
fn failed(failure: Failure) -> String {
    match failure {
        Failure::Running => RUNNING.into(),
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
            "A Claude Code sign-in is still running. Choose Sign in on its Claude Code row to \
             reopen it, and finish it there (press Enter when it says it's done)."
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

impl Render for Section {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        let line =
            |text: SharedString| ui::text(div().text_color(c.muted), &t.text.meta).child(text);
        let connected = self.connection.is_some();
        let mut card = ui::group_card();
        for (index, (tool, row)) in TOOLS.iter().zip(&self.rows).enumerate() {
            let Tool {
                runtime,
                sandboxed,
                name,
                checkable,
            } = *tool;
            let id = if sandboxed {
                format!("sandboxed-{runtime}")
            } else {
                runtime.to_owned()
            };
            let mut lines = div()
                .flex()
                .flex_col()
                .child(div().text_color(c.text).child(name));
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
            if row.checking {
                lines = lines.child(line("Checking… this can take up to 35 seconds.".into()));
            } else {
                lines = lines.children(row.checked.clone().map(|said| line(said.into())));
            }
            // The buttons sit under the lines and wrap, so a narrow window
            // keeps the lines readable.
            let mut buttons = div().flex().flex_wrap().gap(px(t.space.s8));
            let can_sign_in = connected && !row.starting;
            if can_sign_in && row.confirming {
                lines = lines.child(
                    ui::text(div().text_color(c.text_2), &t.text.meta)
                        .child("Switch the sandboxed agents' Claude Code account?")
                        .child(div().text_color(c.muted).child(SWITCH)),
                );
                buttons = buttons
                    .child(
                        ui::button(
                            SharedString::from(format!("login-switch-confirm-{id}")),
                            "Switch account",
                            ui::Button::Primary,
                        )
                        .on_click(
                            cx.listener(move |section, _, _, cx| section.sign_in(index, true, cx)),
                        ),
                    )
                    .child(
                        ui::button(
                            SharedString::from(format!("login-switch-cancel-{id}")),
                            "Cancel",
                            ui::Button::Secondary,
                        )
                        .on_click(
                            cx.listener(move |section, _, _, cx| section.confirm(index, false, cx)),
                        ),
                    );
            } else if can_sign_in {
                buttons = buttons.child(
                    ui::button(
                        SharedString::from(format!("login-sign-in-{id}")),
                        "Sign in",
                        ui::Button::Secondary,
                    )
                    .on_click(
                        cx.listener(move |section, _, _, cx| section.sign_in(index, false, cx)),
                    ),
                );
                if row.replaceable {
                    buttons = buttons.child(
                        ui::button(
                            SharedString::from(format!("login-switch-{id}")),
                            "Switch account…",
                            ui::Button::Secondary,
                        )
                        .on_click(
                            cx.listener(move |section, _, _, cx| section.confirm(index, true, cx)),
                        ),
                    );
                }
            }
            let can_check = connected && checkable && !row.checking && !row.confirming;
            if can_check {
                buttons = buttons.child(
                    ui::button(
                        SharedString::from(format!("login-check-{id}")),
                        CHECK,
                        ui::Button::Secondary,
                    )
                    .on_click(cx.listener(move |section, _, _, cx| section.check(index, cx))),
                );
            }
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s8))
                    .py(px(t.space.s8))
                    .px(px(t.space.s14))
                    .when(index > 0, |el| {
                        el.border_t(px(t.size.hairline)).border_color(c.line)
                    })
                    .child(lines)
                    .when(can_sign_in || can_check, |el| el.child(buttons)),
            );
        }
        card
    }
}

#[cfg(test)]
mod tests;
