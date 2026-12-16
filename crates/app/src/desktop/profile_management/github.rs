//! The GitHub row of a profile's Sign-in section: who agents act as on
//! GitHub through Core's credential gate, unless an agent is set apart
//! in Access. Bot mode is the profile's GitHub App; personal mode is the
//! owner's own account, with `GITHUB_TOKEN`. The owner picks Automatic, Bot
//! or You; Core keeps the choice, judges who may change it, and never
//! serves the token. The row follows `github.identity.changed` while it is
//! shown, so a change made elsewhere shows here too.

use std::time::Duration;

use super::ui;
use crate::desktop::design::{colors, tokens};
use agent_interface_roster::{
    StreamCancel,
    profiles::{
        Connection, Error, Profile,
        access::Failure,
        github_identity::{AppState, Changed, Choice, Identity, Mode},
        github_setup::Problem,
    },
};
use futures::StreamExt;
use gpui::{Context, EventEmitter, SharedString, Task, Window, div, prelude::*, px};

/// What the row says of personal mode, before the owner chooses it and
/// while it is chosen.
pub(in crate::desktop) const PERSONAL: [&str; 4] = [
    "What agents write on GitHub appears as yours.",
    "Their searches, notifications and granted repositories read with your token, so they read what it reads.",
    "Agent Interface Core refuses writes to repositories granted Read or not granted, pushes to those granted Read + issues, and writes naming no repository.",
    "Other writes carry your token, so Read + issues doesn't stop code changes through GitHub's API: your token's own scope is the only limit there.",
];
/// What bot mode is.
const BOT: &str = "Agents act as the profile's GitHub App, its bot. GitHub narrows its tokens to each agent's repositories.";
/// What Automatic comes to.
const AUTO: &str =
    "Automatic: the bot when the GitHub App is set up, else you when your token is stored.";
/// With neither credential.
const NEITHER: &str = "No GitHub credential yet: paste a token in the GitHub row under Secrets below, or set up the profile's GitHub App in Access → GitHub.";
const UNREACHABLE: &str =
    "The profile can't be reached, so who agents act as on GitHub can't be shown.";
/// A service from before agents could act as the owner's account.
const OLDER: &str = "This profile's Agent Interface Core doesn't let you choose who agents act as on GitHub. Update it to choose.";
const UNREADABLE: &str = "Couldn't read who agents act as on GitHub.";

/// The profile's default changed, or what it comes to: the secrets' problems
/// may have changed with it.
pub(super) struct IdentityChanged;

#[derive(Debug, PartialEq)]
enum Read {
    Loading,
    /// Why there is nothing to show.
    Unavailable(String),
    Shown(Identity),
}

pub(super) struct Section {
    connection: Option<Connection>,
    read: Read,
    /// A choice is being sent.
    busy: bool,
    /// Why the last choice or read did not come through.
    note: Option<String>,
    /// How many reads and choices have started, so that only the latest is
    /// shown.
    reads: u64,
    /// A change was announced while a choice was being sent: read once it
    /// is answered.
    again: bool,
    stream: Option<Stream>,
}
impl EventEmitter<IdentityChanged> for Section {}

/// The worker that follows `github.identity.changed`, stopped with the row.
struct Stream {
    live: StreamCancel,
    _changes: Task<()>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.live.stop();
    }
}

impl Section {
    /// Connect to the profile and read who agents act as, on an I/O worker.
    pub(super) fn new(profile: Profile, cx: &mut Context<Self>) -> Self {
        super::connect_and_load(
            profile,
            |connection| connection.github_identity(),
            |section, opened, cx| match opened {
                // Only a row that was read follows changes: a service
                // without the route has nothing to announce.
                Ok((connection, Ok(identity))) => {
                    section.read = Read::Shown(identity);
                    section.stream = Some(Stream::start(connection.clone(), cx));
                    section.connection = Some(connection);
                }
                Ok((_, Err(error))) => section.read = Read::Unavailable(unread(error)),
                Err(error) => {
                    section.read = Read::Unavailable(super::unconnected(error, UNREACHABLE));
                }
            },
            cx,
        );
        Self {
            connection: None,
            read: Read::Loading,
            busy: false,
            note: None,
            reads: 0,
            again: false,
            stream: None,
        }
    }

    /// Read again, and say so to the page once read. While a choice is
    /// being sent, read once it is answered, so an older read never
    /// replaces its reply.
    fn reread(&mut self, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        if self.busy {
            self.again = true;
            return;
        }
        self.reads += 1;
        let read = self.reads;
        let work = cx
            .background_executor()
            .spawn(async move { connection.github_identity() });
        cx.spawn(async move |this, cx| {
            let found = work.await;
            let _ = this.update(cx, |section, cx| {
                if section.busy || read != section.reads {
                    return;
                }
                section.note = None;
                match found {
                    Ok(identity) => {
                        section.read = Read::Shown(identity);
                        cx.emit(IdentityChanged);
                    }
                    // What was shown may no longer hold, so it is not kept.
                    Err(error) => section.read = Read::Unavailable(unread(error)),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Choose who agents act as, then show what Core holds now.
    fn choose(&mut self, choice: Choice, cx: &mut Context<Self>) {
        let Some(connection) = self.connection.clone() else {
            return;
        };
        if self.busy {
            return;
        }
        self.busy = true;
        self.note = None;
        // A read under way is older than the reply.
        self.reads += 1;
        let chose = self.reads;
        let work = cx
            .background_executor()
            .spawn(async move { connection.set_github_default(choice) });
        cx.spawn(async move |this, cx| {
            let chosen = work.await;
            let _ = this.update(cx, |section, cx| {
                section.busy = false;
                if chose == section.reads {
                    match chosen {
                        Ok(identity) => {
                            section.read = Read::Shown(identity);
                            cx.emit(IdentityChanged);
                        }
                        Err(failure) => section.note = Some(failed(failure)),
                    }
                }
                // A change announced meanwhile may be newer than the reply.
                if std::mem::take(&mut section.again) {
                    section.reread(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Stream {
    /// Follow `github.identity.changed` on an I/O worker of its own while
    /// the row lives; a change of the profile's default, or a stream that
    /// opened again, reads the row again. An agent's own mode is not shown
    /// here, but the secrets' problems follow it, so it tells the page.
    fn start(connection: Connection, cx: &mut Context<Section>) -> Self {
        let live = StreamCancel::new();
        let (sender, mut changes) = futures::channel::mpsc::unbounded();
        let following = live.clone();
        let started = std::thread::Builder::new()
            .name("github identity stream".into())
            .spawn(move || {
                while following.is_live() {
                    let ended =
                        connection.watch_github_identity_with_cancel(&following, &mut |change| {
                            let _ = sender.unbounded_send(change);
                        });
                    if ended == Err(Error::Unsupported) {
                        break;
                    }
                    if following.is_live() {
                        std::thread::park_timeout(Duration::from_secs(2));
                    }
                }
            });
        if let Err(error) = started {
            tracing::debug!(event = "github_identity_stream", %error, "GitHub identity stream did not start");
        }
        let task = cx.spawn(async move |this, cx| {
            while let Some(change) = changes.next().await {
                let applied = this.update(cx, |section, cx| match change {
                    Changed::Agent(_) => cx.emit(IdentityChanged),
                    Changed::Read | Changed::Profile | Changed::Setup => section.reread(cx),
                });
                if applied.is_err() {
                    break;
                }
            }
        });
        Self {
            live,
            _changes: task,
        }
    }
}

/// Why who agents act as couldn't be read: a service from before the choice
/// existed, or a sentence of the app's.
fn unread(error: Error) -> String {
    match error {
        Error::Refused(404) => OLDER.into(),
        Error::BindingRequired | Error::BindingMismatch => super::secrets::CHANGED.into(),
        Error::Invalid => UNREADABLE.into(),
        _ => UNREACHABLE.into(),
    }
}

/// Why a choice or a read did not come through: Core's own words when it
/// gave them, else a sentence of the app's.
pub(super) fn failed(failure: Failure) -> String {
    match failure {
        Failure::Refused(refused) => refused.message,
        Failure::Stale(_) | Failure::StalePolicies(_) | Failure::StaleSites => {
            "The record changed before this change was made.".into()
        }
        Failure::Connection(Error::BindingRequired | Error::BindingMismatch) => {
            super::secrets::CHANGED.into()
        }
        Failure::Connection(Error::Refused(status)) => {
            format!("Agent Interface Core did not make the change (HTTP {status}).")
        }
        Failure::Connection(Error::Unavailable) => {
            "Agent Interface Core did not answer, so the change may not have been made.".into()
        }
        Failure::Connection(Error::Invalid) => UNREADABLE.into(),
        Failure::Connection(_) => "Couldn't reach the profile's service.".into(),
    }
}

/// What the row says agents act as, and what is missing for it, in order.
fn said(identity: &Identity) -> Vec<(String, bool)> {
    let mut lines = Vec::new();
    if identity.default_choice == Choice::Auto {
        lines.push((AUTO.to_owned(), false));
    }
    match identity.default_mode {
        Some(Mode::Bot) => {
            lines.push((BOT.to_owned(), false));
            if !identity.app_ready {
                lines.push((
                    "The GitHub App isn't ready, so agents acting as the bot are refused until it is."
                        .to_owned(),
                    true,
                ));
            }
        }
        Some(Mode::Personal) => {
            lines.push((
                "Agents act as you, with your GITHUB_TOKEN.".to_owned(),
                false,
            ));
            lines.extend(PERSONAL.iter().map(|line| ((*line).to_owned(), false)));
            if !identity.personal_token_stored {
                lines.push((
                    "No GITHUB_TOKEN is stored, so agents acting as you are refused until you set it under Secrets below."
                        .to_owned(),
                    true,
                ));
            }
        }
        Some(Mode::Unknown) => lines.push((
            "Agents act on GitHub in a way this version doesn't know.".to_owned(),
            false,
        )),
        None => lines.push((NEITHER.to_owned(), false)),
    }
    // What You means, before the owner chooses it.
    if identity.can_change_default && identity.default_mode != Some(Mode::Personal) {
        lines.push((format!("With You: {}", PERSONAL.join(" ")), false));
    }
    lines.push((
        format!(
            "Your token: {}. GitHub App: {}.",
            if identity.personal_token_stored {
                "stored"
            } else {
                "not stored"
            },
            app_words(identity),
        ),
        false,
    ));
    if let Some(problem) = identity.problem.as_ref().and_then(problem_words) {
        lines.push((problem, true));
    }
    lines.push((
        if identity.can_change_default {
            "The GitHub App is set up and checked in Access → GitHub. To set one agent apart, open it in Access."
        } else {
            "Only the profile's owner changes this."
        }
        .to_owned(),
        false,
    ));
    lines
}

/// What GitHub last said of the App; a service from before it said so
/// tells only whether the App is ready.
pub(in crate::desktop) fn app_words(identity: &Identity) -> String {
    let state = match identity.app_state {
        None if identity.app_ready => "ready",
        None | Some(AppState::None) => "not set up",
        Some(AppState::Connected) => "connected",
        Some(AppState::Refused) => "refused by GitHub",
        Some(AppState::Uninstalled) => "uninstalled on GitHub",
        Some(AppState::Suspended) => "suspended by GitHub",
        Some(AppState::Unknown) => "state unknown",
    };
    match identity
        .bot_login
        .as_deref()
        .filter(|login| !login.is_empty())
    {
        Some(login) if identity.app_state.is_some_and(|s| s != AppState::None) => {
            format!("{state}, as {login}")
        }
        _ => state.to_owned(),
    }
}

pub(in crate::desktop) const VERIFICATION_FAILED: &str =
    "Verification could not finish. Try again.";

/// Core can give a more specific cause for a failed verification.
pub(in crate::desktop) fn problem_words(problem: &Problem) -> Option<String> {
    let words = match problem.code.as_str() {
        "restart_expired" => "The home restarted. Start registration again.",
        "browser_expired" => "The browser step expired. Start again.",
        "manifest_rejected" => "GitHub declined registration. Review the request.",
        "installation_unverified" => "We couldn't confirm installation yet.",
        "check_failed" => "The installation lookup failed. Try again.",
        "installation_missing" => "No installation covers this repository.",
        "installation_suspended" => "GitHub suspended this installation.",
        "app_suspended" => "GitHub suspended this App.",
        "app_uninstalled" => "The App was uninstalled.",
        "access_denied" => "GitHub denied access.",
        "activation_failed" => "The home could not activate this App.",
        "verification_failed" if problem.message.trim().is_empty() => VERIFICATION_FAILED,
        "expired" => "The code ran out before it was entered. Nothing was saved.",
        "credential_changed" => {
            "Who agents act as changed while you signed in. Nothing was saved: start again."
        }
        _ => return Some(problem.message.trim().to_owned()).filter(|m| !m.is_empty()),
    };
    Some(words.to_owned())
}

impl Render for Section {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        // A warning carries the warning mark, not only its colour.
        let line = |text: String, attention: bool| {
            ui::text(
                div()
                    .flex()
                    .items_start()
                    .gap(px(t.space.s8))
                    .text_color(if attention { c.attention_text } else { c.muted }),
                &t.text.meta,
            )
            .when(attention, |el| {
                el.child(
                    ui::icon("triangle-alert", t.size.icon - 1.0, c.attention_text)
                        .mt(px(t.space.s4)),
                )
            })
            .child(div().flex_1().min_w_0().child(text))
        };
        let mut lines = div().flex().flex_col();
        let mut head = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(t.space.s8))
            .child(div().text_color(c.text).child("GitHub"));
        match &self.read {
            Read::Loading => {
                lines = lines.child(line("Reading who agents act as on GitHub…".into(), false))
            }
            Read::Unavailable(why) => lines = lines.child(line(why.clone(), false)),
            Read::Shown(identity) => {
                if identity.can_change_default && self.connection.is_some() {
                    let segment = |choice: Choice, label: &'static str| {
                        let on = identity.default_choice == choice;
                        ui::segment(
                            SharedString::from(format!("github-identity-{label}")),
                            label,
                            on,
                        )
                        .on_click(cx.listener(move |section, _, _, cx| {
                            if !on {
                                section.choose(choice, cx);
                            }
                        }))
                    };
                    let choices = ui::segments()
                        .child(segment(Choice::Auto, "Automatic"))
                        .child(segment(Choice::Bot, "Bot"))
                        .child(segment(Choice::Personal, "You"));
                    head = head.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(t.space.s8))
                            .child(
                                ui::text(div().text_color(c.muted), &t.text.meta)
                                    .whitespace_nowrap()
                                    .child("Agents act as"),
                            )
                            .child(if self.busy {
                                choices.opacity(c.pane_dim)
                            } else {
                                choices
                            }),
                    );
                }
                for (text, attention) in said(identity) {
                    lines = lines.child(line(text, attention));
                }
            }
        }
        if let Some(note) = &self.note {
            lines = lines.child(line(note.clone(), true));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .py(px(t.space.s8))
            .px(px(t.space.s14))
            .child(head)
            .child(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(text: &str) -> Identity {
        serde_json::from_str(text).unwrap()
    }

    #[test]
    fn the_row_says_what_github_last_said_of_the_app() {
        let fixtures = [
            (
                include_str!(
                    "../../../../roster/src/profiles/github_identity/fixtures/github-identity-connected.json"
                ),
                "Your token: stored. GitHub App: connected, as example-helper[bot].",
                None,
            ),
            (
                include_str!(
                    "../../../../roster/src/profiles/github_identity/fixtures/github-identity-suspended.json"
                ),
                "Your token: stored. GitHub App: suspended by GitHub, as example-helper[bot].",
                Some("GitHub suspended this App."),
            ),
            // A service from before the App's state was reported.
            (
                include_str!(
                    "../../../../roster/src/profiles/github_identity/fixtures/github-identity.json"
                ),
                "Your token: stored. GitHub App: ready.",
                None,
            ),
        ];
        for (text, status, problem) in fixtures {
            let lines = said(&identity(text));
            assert!(lines.contains(&(status.to_owned(), false)), "{lines:?}");
            // The problem is the last warning, after the bot's refusal.
            let warning = lines.iter().rev().find(|(_, warn)| *warn);
            match problem {
                Some(problem) => assert_eq!(warning, Some(&(problem.to_owned(), true))),
                None => assert_eq!(warning, None),
            }
        }
        // A code the app doesn't know shows Core's own message.
        let unknown = Problem {
            code: "rate_limited".into(),
            message: "GitHub is rate limiting. Try later.".into(),
        };
        assert_eq!(
            problem_words(&unknown).as_deref(),
            Some("GitHub is rate limiting. Try later.")
        );
    }
}
