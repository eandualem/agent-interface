//! Access's GitHub view: the profile's GitHub App, set up or connected
//! through each of Core's setup states, and the owner's own GitHub
//! sign-in or pasted token, and the Git author agents' commits carry, under
//! the owner's choice of who agents act as. All of it is changed on the
//! profile's home machine; a member machine shows the same state without
//! its actions, and says which machine to open instead. The pane reads it
//! again while the view is shown, which also follows a pending sign-in.
use super::super::{connections::hinted, selection};
use super::{inline_error, section};
use crate::desktop::components::Scrolling as _;
use crate::desktop::{
    agent_status::LiveAgents,
    components::{self as ui, Button, Tone},
    design::{colors, tokens},
    name::{NameEvent, NameField},
    profile_management::secrets::field::{self as masked, Masked},
};
use agent_interface_roster::profiles::{
    Connection, Error,
    github_identity::{AppState, Choice, Identity, Mode, TokenKind},
    github_setup::{
        Acting, Affected, Existing, Failure, Installation, Permission, Problem, Refusal, Setup,
        SetupState, SignIn, SignInState, Source, Start,
    },
};
use gpui::{
    ClipboardItem, Context, Div, Entity, FocusHandle, SharedString, Subscription, Window, div,
    prelude::*, px,
};

mod tools;

/// GitHub's page for creating a fine-grained personal access token.
const CREATE_TOKEN_URL: &str = "https://github.com/settings/personal-access-tokens/new";

/// Return the trimmed token when `raw` is a single GitHub personal access
/// token (`ghp_` or `github_pat_`).
pub(super) fn github_pat_candidate(raw: &str) -> Option<&str> {
    let token = raw.trim();
    let suffix = token
        .strip_prefix("ghp_")
        .or_else(|| token.strip_prefix("github_pat_"))?;
    if suffix.is_empty()
        || !suffix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return None;
    }
    Some(token)
}

/// Whether device-flow sign-in is offered for this read. `Some(false)` hides
/// and guards sign-in; `None` means unknown (older service) and keeps the
/// legacy fallback where Core's refusal disables it.
pub(super) fn offers_sign_in(identity: Option<&Identity>, sign_in_off: Option<&str>) -> bool {
    sign_in_off.is_none()
        && !identity.is_some_and(|identity| identity.sign_in_available == Some(false))
}

/// One token-kind guidance entry built strictly from Core's `Identity` fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TokenGuidance {
    pub heading: String,
    pub detail: Option<String>,
    pub note: Option<String>,
}

/// Mandatory Core label rule for fine-grained personal access token guidance.
pub(super) const FINE_GRAINED_INTAKE_NOTE: &str = "For GitHub intake only. This list does not verify your token or show whether it can push code, write pull requests, or edit workflows.";

/// Build per-token-kind guidance strictly from Core's `supported_token_kinds`,
/// `required_scopes`, and `fine_grained_permissions` without hard-coding lists
/// or mixing classic and fine-grained permissions.
pub(super) fn token_guidance_rows(identity: &Identity) -> Vec<TokenGuidance> {
    let mut rows = Vec::new();
    for kind in &identity.supported_token_kinds {
        match kind {
            TokenKind::Classic => {
                let detail = (!identity.required_scopes.is_empty())
                    .then(|| format!("Required scopes: {}", identity.required_scopes.join(", ")));
                rows.push(TokenGuidance {
                    heading: "Classic personal access token".into(),
                    detail,
                    note: None,
                });
            }
            TokenKind::FineGrained => {
                let detail = identity
                    .fine_grained_permissions
                    .as_ref()
                    .filter(|fg| !fg.is_empty())
                    .map(|fg| {
                        let fmt_map =
                            |label: &str, map: &std::collections::BTreeMap<String, String>| {
                                let pairs: Vec<String> = map
                                    .iter()
                                    .map(|(name, level)| format!("{name} ({level})"))
                                    .collect();
                                format!("{label}: {}", pairs.join(", "))
                            };
                        let mut parts = Vec::new();
                        if !fg.repository.is_empty() {
                            parts.push(fmt_map("Repository", &fg.repository));
                        }
                        if !fg.account.is_empty() {
                            parts.push(fmt_map("Account", &fg.account));
                        }
                        parts.join(" · ")
                    });
                rows.push(TokenGuidance {
                    heading: "Fine-grained personal access token".into(),
                    detail,
                    note: Some(FINE_GRAINED_INTAKE_NOTE.into()),
                });
            }
            TokenKind::Unknown(name) => {
                let clean: String = name
                    .chars()
                    .filter(|ch| !ch.is_control())
                    .collect::<String>()
                    .trim()
                    .to_owned();
                if !clean.is_empty() {
                    rows.push(TokenGuidance {
                        heading: clean,
                        detail: None,
                        note: None,
                    });
                }
            }
        }
    }
    rows
}

/// What acting as the owner's account means, before the owner chooses it
/// and while it is chosen.
pub(super) const PERSONAL: [&str; 4] = [
    "What agents write on GitHub appears as yours.",
    "Their searches, notifications and granted repositories read with your token, so they read what it reads.",
    "Agent Interface Core refuses writes to repositories granted Read or not granted, pushes to those granted Read + issues, and writes naming no repository.",
    "Other writes carry your token, so Read + issues doesn't stop code changes through GitHub's API: your token's own scope is the only limit there.",
];

pub(super) const VERIFICATION_FAILED: &str = "Verification could not finish. Try again.";

/// Core can give a more specific cause for a failed verification.
pub(super) fn problem_words(problem: &Problem) -> Option<String> {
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

/// What one read of the view returned.
#[derive(Default, PartialEq)]
pub(super) struct Read {
    /// Who agents act as and the App's state; none when it couldn't be read.
    pub identity: Option<Identity>,
    /// The latest setup attempt; none before the first.
    pub setup: Option<Setup>,
    /// Why Core won't set GitHub up from here, such as `home_only`.
    pub blocked: Option<Refusal>,
    /// Why the setup couldn't be read.
    pub unread: Option<String>,
}

/// Replacing the App already configured, waiting for the person to confirm.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Replacing {
    pub source: Source,
    /// What Core knows of the App it replaces.
    pub existing: Option<Existing>,
    /// The setup attempt shown when it was asked: another one since means
    /// the App may have changed under it.
    pub attempt: Option<String>,
}

/// The Git author being typed.
pub(super) struct AuthorForm {
    pub(super) name: Entity<NameField>,
    pub(super) email: Entity<NameField>,
    _events: [Subscription; 2],
}

/// Lifecycle of one-shot clipboard auto-fill for an open PAT form.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Autofill {
    /// Untouched empty form, ready to check clipboard on open or activation.
    Ready,
    /// Window was hidden while untouched; wait for `stale()` (from `wake`) so
    /// activation before `wake` cannot fill on stale identity only to be dropped.
    AwaitingWake,
    /// `stale()` ran after hide; check clipboard once after the fresh read lands.
    AwaitingRead,
    /// Autofilled, edited, or submitted: never refill and never survive `stale()`.
    Done,
}

/// The owner's token being pasted. It leaves the field when it is sent.
pub(super) struct TokenForm {
    pub(super) value: Entity<Masked>,
    /// Credential state (`pat.present` / `set_at`) when the form opened, so an
    /// awaiting-read form is dropped if the stored token changed while hidden.
    opened_token: Option<Option<String>>,
    autofill: Autofill,
    _events: [Subscription; 4],
}

/// Where one of the owner's own changes is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Form {
    Author,
    Token,
}

pub(super) struct GitHub {
    /// The profile's agents, for whether its home is away.
    pub(super) agents: LiveAgents,
    pub(super) selection: std::cell::RefCell<selection::Selection>,
    connection: Connection,
    visible: std::rc::Rc<std::cell::Cell<bool>>,
    pub(super) read: Option<Read>,
    pub(super) reading: bool,
    /// A read asked for while one was under way, made when it ends.
    again: bool,
    /// Bumped around each change, so a read that started before its reply
    /// is not shown over it.
    writes: u64,
    pub(super) sending: bool,
    /// The last change's outcome, and whether it is a warning.
    pub(super) note: Option<(String, bool)>,
    /// Why the author's or the token's last change was not made, said
    /// beside its form rather than at the top of the page.
    pub(super) form_error: Option<(Form, String)>,
    /// A new App asks to write Actions, or workflow files.
    pub(super) actions_write: bool,
    pub(super) workflows_write: bool,
    pub(super) replacing: Option<Replacing>,
    /// The owner's latest sign-in, while it is shown.
    pub(super) sign_in: Option<SignIn>,
    /// Why signing in can't start on this Core (only set when Core confirms
    /// `github.oauth_client_id` is missing).
    pub(super) sign_in_off: Option<String>,
    /// Signing in again replaces the stored token: waiting for the confirm.
    /// Core's words on the credential a sign-in would replace, which
    /// may be the App's rather than a stored token.
    pub(super) replacing_token: Option<String>,
    /// Why the sign-in couldn't be started or followed; the App's
    /// changes keep theirs in `note`.
    pub(super) sign_in_note: Option<String>,
    /// Why a pending sign-in couldn't be read the last time.
    sign_in_unread: Option<String>,
    /// Bumped on leaving the tab: a replace refusal answering an earlier
    /// visit asks no confirm.
    visit: u64,
    pub(super) author_form: Option<AuthorForm>,
    pub(super) token_form: Option<TokenForm>,
    /// Removing the stored token: waiting for the confirm, with when the
    /// token it was asked of was stored. Another token since, none, or one
    /// that can't be read ends the confirm, so it never removes a token
    /// the person didn't see.
    pub(super) removing_token: Option<Option<String>>,
    /// When the token a connected sign-in shown here stored was stored, as
    /// first read after it: another time since is another token, whose
    /// account and scopes the sign-in doesn't tell.
    connected_token: Option<Option<String>>,
    /// What had the keys before a form's field took them.
    return_focus: Option<FocusHandle>,
    /// The row opened in place, if any.
    fold: Option<Hub>,
    /// The width the tab was last drawn at.
    width: super::super::listing::Width,
    /// What Core says of the tools agents need here.
    pub(super) tools: tools::Tools,
}

impl GitHub {
    pub(super) fn new(
        connection: Connection,
        visible: std::rc::Rc<std::cell::Cell<bool>>,
        agents: LiveAgents,
    ) -> Self {
        Self {
            agents,
            selection: Default::default(),
            connection,
            visible,
            read: None,
            reading: false,
            again: false,
            writes: 0,
            sending: false,
            note: None,
            form_error: None,
            actions_write: false,
            workflows_write: false,
            replacing: None,
            sign_in: None,
            sign_in_off: None,
            replacing_token: None,
            sign_in_note: None,
            sign_in_unread: None,
            visit: 0,
            author_form: None,
            token_form: None,
            removing_token: None,
            connected_token: None,
            return_focus: None,
            fold: None,
            width: Default::default(),
            tools: Default::default(),
        }
    }

    /// Read the App's state and setup, and a pending sign-in, on an I/O
    /// worker.
    pub(super) fn read(&mut self, cx: &mut Context<Self>) {
        // Core's service is away while it restarts from here: that is no
        // failure to show, and the restart's end reads again.
        if self.tools.restarting() {
            return;
        }
        self.read_tools(cx);
        if self.reading {
            self.again = true;
            return;
        }
        self.reading = true;
        let connection = self.connection.clone();
        let writes = self.writes;
        let pending = self
            .sign_in
            .as_ref()
            .filter(|sign_in| sign_in.state == SignInState::Pending)
            .map(|sign_in| sign_in.id.clone());
        let signing_in = pending.is_some();
        let work = crate::desktop::profile_reads::owned(cx, &self.connection, move || {
            // The sign-in first: one that connects mid-read is then seen
            // with the token it stored.
            let sign_in = pending.map(|id| connection.github_sign_in(&id));
            let identity = connection.github_identity();
            let setup = connection.bot_setup();
            (identity, setup, sign_in)
        });
        cx.spawn(async move |this, cx| {
            let (identity, setup, sign_in) = work.await.unwrap_or_else(|_| {
                (
                    Err(Error::Unavailable),
                    Err(Failure::Connection(Error::Unavailable)),
                    signing_in.then_some(Err(Failure::Connection(Error::Unavailable))),
                )
            });
            let _ = this.update(cx, |view, cx| {
                view.reading = false;
                // While the profile's home is away, what was read stays. The
                // pause can begin between the three reads.
                let gone = |failure: Option<&Failure>| {
                    matches!(failure, Some(Failure::Connection(error)) if error.home_is_away())
                };
                let away = matches!(identity, Err(error) if error.home_is_away())
                    || gone(setup.as_ref().err())
                    || gone(sign_in.as_ref().and_then(|read| read.as_ref().err()));
                if writes == view.writes && !away {
                    let read = read_of(identity, setup);
                    // A poll can also finish a sign-in or dismiss a confirmation
                    // even if the App and identity haven't changed.
                    let controls = |view: &Self| (
                        view.sign_in.clone(),
                        view.sign_in_note.clone(),
                        view.sign_in_unread.clone(),
                        view.sign_in_off.is_some(),
                        view.replacing.is_some(),
                        view.replacing_token.is_some(),
                        view.removing_token.is_some(),
                        view.token_form.is_some(),
                    );
                    let before = controls(view);
                    let changed = view.read.as_ref() != Some(&read);
                    view.sign_in_unread = None;
                    // Only a pending sign-in is read, so this one just ended.
                    let connected = matches!(
                        &sign_in,
                        Some(Ok(sign_in)) if sign_in.state == SignInState::Connected
                    );
                    match sign_in {
                        Some(Ok(sign_in)) => {
                            view.sign_in_note = None;
                            view.sign_in = Some(sign_in);
                        }
                        // Core no longer has it, or its reply wasn't usable
                        // for this attempt: clear the pending state so the owner
                        // can sign in again.
                        Some(Err(
                            failure @ (Failure::Refused(_)
                            | Failure::Connection(
                                Error::Refused(404 | 410) | Error::Invalid,
                            )),
                        )) => {
                            view.sign_in = None;
                            view.sign_in_note = Some(unsent(failure));
                        }
                        Some(Err(failure)) => view.sign_in_unread = Some(unsent(failure)),
                        None => {}
                    }
                    // The confirm names an App this read doesn't show as the
                    // one configured, replaced elsewhere or unread: asking
                    // again names the current one.
                    let now = read.identity.as_ref().and_then(|i| i.bot_login.as_deref());
                    let asked = view
                        .replacing
                        .as_ref()
                        .and_then(|r| r.existing.as_ref())
                        .and_then(|e| e.bot_login.as_deref());
                    let attempt = read.setup.as_ref().map(|setup| setup.id.as_str());
                    if asked.is_some_and(|asked| now != Some(asked))
                        || view
                            .replacing
                            .as_ref()
                            .is_some_and(|r| r.attempt.as_deref() != attempt)
                    {
                        view.replacing = None;
                    }
                    view.open_on_ending(read.setup.as_ref());
                    // The list says whom each agent acts as. A sign-in ends in
                    // a read, not in the answer to a change, and maybe in the
                    // first one of a visit.
                    if connected
                        || read.identity.is_some()
                            && view
                                .read
                                .as_ref()
                                .is_some_and(|shown| shown.identity != read.identity)
                    {
                        view.agents.outdate_listings(cx);
                    }
                    view.read = Some(read);
                    view.settle();
                    if changed || before != controls(view) {
                        cx.notify();
                    }
                }
                if std::mem::take(&mut view.again) {
                    view.read(cx);
                }
            });
        })
        .detach();
    }

    /// Send one change on an I/O worker, apply its reply with `done`, then
    /// read again. One change at a time.
    fn send<T: Send + 'static>(
        &mut self,
        work: impl FnOnce(Connection) -> T + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.sending {
            return;
        }
        self.sending = true;
        self.note = None;
        self.form_error = None;
        self.writes += 1;
        let connection = self.connection.clone();
        let agents = self.agents.clone();
        let task = cx
            .background_executor()
            .spawn(async move { work(connection) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            // The list says whom each agent acts as. After a restart of the
            // service the shared worker can also still report its failure.
            cx.update(|cx| agents.outdate_listings(cx));
            let _ = this.update(cx, |view, cx| {
                view.sending = false;
                view.writes += 1;
                done(view, result, cx);
                view.read(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Start setting the App up from `source`, replacing the one configured
    /// only with `replace`. Core's page opens once it is asked for.
    pub(super) fn start(&mut self, source: Source, replace: bool, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        let start = Start {
            source,
            replace,
            target_account: None,
            check_repositories: Vec::new(),
            actions_write: self.actions_write,
            workflows_write: self.workflows_write,
        };
        self.replacing = None;
        let visit = self.visit;
        self.send(
            move |connection| connection.start_bot_setup(&start),
            move |view, result, cx| match result {
                Ok(setup) => {
                    if let Some(url) = setup.action_url() {
                        cx.open_url(url);
                    }
                    view.show_setup(setup);
                }
                Err(Failure::Refused(refusal))
                    if view.visit != visit
                        && refusal.reason.as_deref() == Some("credential_exists") => {}
                Err(failure) => view.setup_refused(failure, Some(source)),
            },
            cx,
        );
    }

    /// Cancel the attempt `id`; a connected App stays.
    pub(super) fn cancel(&mut self, id: String, cx: &mut Context<Self>) {
        self.send(
            move |connection| connection.cancel_bot_setup(&id),
            |view, result, _| match result {
                Ok(setup) => view.show_setup(setup),
                Err(failure) => view.setup_refused(failure, None),
            },
            cx,
        );
    }

    /// Confirm the installation `reference` under the preview at
    /// `revision` the person saw.
    pub(super) fn confirm(
        &mut self,
        id: String,
        reference: String,
        revision: u64,
        cx: &mut Context<Self>,
    ) {
        self.send(
            move |connection| connection.confirm_installation(&id, &reference, revision),
            |view, result, _| match result {
                Ok(setup) => view.show_setup(setup),
                Err(failure) => view.setup_refused(failure, None),
            },
            cx,
        );
    }

    /// Start signing the owner in to GitHub, replacing a stored token only
    /// with `replace`.
    pub(super) fn sign_in(&mut self, replace: bool, cx: &mut Context<Self>) {
        let allowed = offers_sign_in(
            self.read.as_ref().and_then(|read| read.identity.as_ref()),
            self.sign_in_off.as_deref(),
        );
        if self.sending || !allowed || self.unread(cx) {
            return;
        }
        self.replacing_token = None;
        self.sign_in_off = None;
        self.sign_in_note = None;
        self.sign_in_unread = None;
        let visit = self.visit;
        self.send(
            move |connection| connection.start_github_sign_in(replace, &[]),
            move |view, result, cx| match result {
                Ok(sign_in) => view.sign_in = Some(sign_in),
                Err(Failure::Refused(refusal))
                    if view.visit != visit
                        && refusal.reason.as_deref() == Some("credential_exists") => {}
                Err(Failure::Refused(refusal)) => match refusal.reason.as_deref() {
                    Some("credential_exists") => view.replacing_token = Some(refusal.message),
                    // The pending one is read, and shown.
                    Some("sign_in_pending") => {
                        if let Some(id) = refusal.sign_in_id.clone() {
                            view.resume_sign_in(id, cx);
                        } else {
                            view.sign_in_note = Some(refused_words(&refusal));
                        }
                    }
                    Some("home_only") => view.block(*refusal),
                    _ if refusal.code == "unavailable"
                        && refusal.setting.as_deref() == Some("github.oauth_client_id") =>
                    {
                        if view.visit == visit {
                            view.sign_in_off = Some(refused_words(&refusal));
                        }
                    }
                    _ => view.sign_in_note = Some(refused_words(&refusal)),
                },
                Err(failure) => view.sign_in_note = Some(unsent(failure)),
            },
            cx,
        );
    }

    /// Choose who the profile's agents act as unless set apart, then show
    /// what Core holds now.
    pub(super) fn choose(&mut self, choice: Choice, cx: &mut Context<Self>) {
        if !self.read.as_ref().is_some_and(default_choosable) {
            return;
        }
        self.send(
            move |connection| connection.set_github_default(choice),
            |view, result, _| match result {
                // A reply that couldn't be read leaves what is shown to the
                // read that follows every change.
                Ok(Some(identity)) => {
                    view.read.get_or_insert_with(Read::default).identity = Some(identity);
                    view.settle();
                }
                Ok(None) => {}
                Err(failure) => view.note = Some((super::refusal(failure), true)),
            },
            cx,
        );
    }

    /// Type the Git author, starting from the one there is.
    pub(super) fn open_author(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable() {
            return;
        }
        self.close_forms(window, cx);
        let author = self
            .read
            .as_ref()
            .and_then(|read| read.identity.as_ref())
            .and_then(|identity| identity.author.clone());
        let (name, email) = author.map(|a| (a.name, a.email)).unwrap_or_default();
        let field = |value: String, window: &mut Window, cx: &mut Context<Self>| {
            let field = cx.new(|cx| NameField::bare(&value, window, cx));
            let events = cx.subscribe_in(
                &field,
                window,
                |view, _, event: &NameEvent, window, cx| match event {
                    NameEvent::Save => view.save_author(window, cx),
                    NameEvent::Cancel => view.close_forms(window, cx),
                    NameEvent::Changed(_) => cx.notify(),
                },
            );
            (field, events)
        };
        let (name, named) = field(name, window, cx);
        let (email, emailed) = field(email, window, cx);
        self.return_focus = window.focused(cx);
        let focus = name.read(cx).focus.clone();
        window.focus(&focus, cx);
        self.author_form = Some(AuthorForm {
            name,
            email,
            _events: [named, emailed],
        });
        cx.notify();
    }

    /// Send the author typed. The form stays until Core has taken it.
    pub(super) fn save_author(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // One change at a time: a Save while another is on its way keeps
        // what was typed for the next press.
        if self.sending || self.unread(cx) {
            return;
        }
        let Some(form) = &self.author_form else {
            return;
        };
        let (name, email) = (form.name.clone(), form.email.clone());
        let name = name.read(cx).value().trim().to_owned();
        let email = email.read(cx).value().trim().to_owned();
        if name.is_empty() || email.is_empty() {
            self.form_error = Some((Form::Author, "Type the author's name and email.".into()));
            cx.notify();
            return;
        }
        self.restore_focus(window, cx);
        self.send_author(name, email, cx);
    }

    pub(super) fn send_author(&mut self, name: String, email: String, cx: &mut Context<Self>) {
        if self.unread(cx) {
            return;
        }
        // The form this was typed in: one opened since stays open, and so
        // does this one when it holds another author than the one sent.
        let sent = self.author_form.as_ref().map(|form| form.name.entity_id());
        let typed = (name.clone(), email.clone());
        self.send(
            move |connection| connection.set_github_author(&name, &email),
            move |view, result, cx| match result {
                Ok(()) => {
                    let taken = view.author_form.as_ref().is_some_and(|form| {
                        Some(form.name.entity_id()) == sent
                            && form.name.read(cx).value().trim() == typed.0
                            && form.email.read(cx).value().trim() == typed.1
                    });
                    if taken {
                        view.author_form = None;
                    }
                }
                Err(failure) => view.form_error = Some((Form::Author, unsent(failure))),
            },
            cx,
        );
    }

    pub(super) fn remove_author(&mut self, cx: &mut Context<Self>) {
        if self.unread(cx) {
            return;
        }
        self.send(
            |connection| connection.clear_github_author(),
            |view, result, _| {
                if let Err(failure) = result {
                    view.form_error = Some((Form::Author, unsent(failure)));
                }
            },
            cx,
        );
    }

    /// Whether the PAT form can be open and shown on this tab right now.
    fn token_form_allowed(&self) -> bool {
        !self.sending
            && self.editable()
            && self
                .read
                .as_ref()
                .is_some_and(|read| read.blocked.is_none())
            && !self
                .sign_in
                .as_ref()
                .is_some_and(|sign_in| sign_in.state == SignInState::Pending)
            && self.replacing_token.is_none()
    }

    /// Paste a token of the owner's own instead of signing in.
    pub(super) fn open_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.token_form_allowed() {
            return;
        }
        let Some(opened_token) = self
            .read
            .as_ref()
            .and_then(|read| read.identity.as_ref())
            .map(token_marker)
        else {
            return;
        };
        self.close_forms(window, cx);
        self.return_focus = window.focused(cx);
        let value = cx.new(|cx| Masked::new(window, cx));
        let events = cx.subscribe_in(
            &value,
            window,
            |view, _, event: &masked::Event, window, cx| match event {
                masked::Event::Save => view.save_token(window, cx),
                masked::Event::Cancel => view.close_forms(window, cx),
            },
        );
        // Any non-empty edit disables auto-fill and wake retention; redraws
        // also clear the clipboard-detected notice after manual paste.
        let changed = cx.observe(&value, |view, value, cx| {
            if !value.read(cx).is_empty()
                && let Some(form) = &mut view.token_form
            {
                form.autofill = Autofill::Done;
            }
            cx.notify();
        });
        let visibility = cx.observe_window_visibility(window, |view, visibility, _, _| {
            if visibility == gpui::WindowVisibility::Hidden
                && let Some(form) = &mut view.token_form
                && form.autofill != Autofill::Done
            {
                form.autofill = Autofill::AwaitingWake;
            }
        });
        let activation = cx.observe_window_activation(window, |view, window, cx| {
            view.try_autofill_token(window, cx);
        });
        self.token_form = Some(TokenForm {
            value,
            opened_token,
            autofill: Autofill::Ready,
            _events: [events, changed, visibility, activation],
        });
        self.try_autofill_token(window, cx);
        cx.notify();
    }

    /// Fill an empty, focused PAT field from the clipboard when this tab is
    /// visible in the active window and the clipboard holds a single `ghp_` or
    /// `github_pat_` token. Never polls, never stores or logs clipboard text,
    /// and never submits without Save.
    fn try_autofill_token(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.visible.get() || !window.is_window_active() || !self.token_form_allowed() {
            return;
        }
        let Some(value) = self
            .token_form
            .as_ref()
            .filter(|form| form.autofill == Autofill::Ready)
            .map(|form| form.value.clone())
        else {
            return;
        };
        let eligible = {
            let field = value.read(cx);
            field.is_empty() && field.focus.is_focused(window)
        };
        if !eligible {
            return;
        }
        let Some(raw) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let candidate = github_pat_candidate(&raw).map(str::to_owned);
        masked::wipe(raw);
        if let Some(token) = candidate {
            value.update(cx, |field, cx| {
                field.autofill(token, cx);
            });
            if let Some(form) = &mut self.token_form {
                form.autofill = Autofill::Done;
            }
            cx.notify();
        }
    }

    pub(super) fn save_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The token leaves its field when it is sent, so it is not taken
        // while another change is on its way and this one would not go,
        // nor while what is stored can't be read.
        if self.sending || self.unread(cx) {
            return;
        }
        let Some(value) = self.token_form.as_ref().map(|form| form.value.clone()) else {
            return;
        };
        if !value.read(cx).takes() {
            self.form_error = Some((Form::Token, "Paste the token first.".into()));
            cx.notify();
            return;
        }
        if let Some(form) = &mut self.token_form {
            form.autofill = Autofill::Done;
        }
        let token = value.update(cx, |field, cx| {
            cx.notify();
            field.take()
        });
        self.restore_focus(window, cx);
        self.send_token(token, cx);
    }

    pub(super) fn send_token(&mut self, token: String, cx: &mut Context<Self>) {
        if self.unread(cx) {
            masked::wipe(token);
            return;
        }
        // The form this was pasted in: one opened since stays open, and so
        // does this one when another token was typed in it meanwhile.
        let sent = self.token_form.as_ref().map(|form| form.value.entity_id());
        self.send(
            move |connection| {
                let result = connection.set_github_pat(&token);
                masked::wipe(token);
                result
            },
            move |view, result, cx| match result {
                Ok(()) => {
                    let taken = view.token_form.as_ref().is_some_and(|form| {
                        Some(form.value.entity_id()) == sent && form.value.read(cx).is_empty()
                    });
                    if taken {
                        view.token_form = None;
                    }
                    // The token stored is no longer the one a sign-in here
                    // stored: its account and scopes are not this token's.
                    if view
                        .sign_in
                        .as_ref()
                        .is_some_and(|sign_in| sign_in.state == SignInState::Connected)
                    {
                        view.sign_in = None;
                    }
                }
                Err(failure) => view.form_error = Some((Form::Token, unsent(failure))),
            },
            cx,
        );
    }

    /// Ask before removing the token stored now.
    pub(super) fn ask_remove_token(&mut self, cx: &mut Context<Self>) {
        let identity = self.read.as_ref().and_then(|read| read.identity.as_ref());
        self.removing_token = stored_at(identity).filter(|_| self.editable()).cloned();
        cx.notify();
    }

    /// Whether GitHub can be changed from here: what there is was read, and
    /// this machine is not a member that only shows it.
    pub(super) fn editable(&self) -> bool {
        self.read
            .as_ref()
            .is_some_and(|read| read.identity.is_some() && !member(read))
    }

    /// Whether nothing can be changed from here now, saying so when it is
    /// because GitHub couldn't be read: what a change would replace is then
    /// not known. A member machine is told where to go by what it shows.
    fn unread(&mut self, cx: &mut Context<Self>) -> bool {
        if self.editable() {
            return false;
        }
        if !self.read.as_ref().is_some_and(member) {
            self.note = Some((UNREAD.into(), true));
            cx.notify();
        }
        true
    }

    /// Drop what was asked of a GitHub no longer the one read: called after
    /// every change to the identity shown, whichever reply brought it. The
    /// remove confirm ends unless the token it was asked of is still the
    /// one stored and can still be removed from here, and a connected
    /// sign-in ends once the token stored is not the one it was first read
    /// with, or when no token could be read with it.
    fn settle(&mut self) {
        let identity = self.read.as_ref().and_then(|read| read.identity.as_ref());
        let editable = self.editable();
        let stored = stored_at(identity).cloned();
        let kept = self
            .removing_token
            .as_ref()
            .is_some_and(|asked| editable && stored.as_ref() == Some(asked));
        // Neither a token nor an App left: no credential to replace.
        let bare = identity.is_some_and(|identity| {
            !identity.personal_token_stored && !app_configured(Some(identity))
        });
        let sign_in_unavailable =
            identity.is_some_and(|identity| identity.sign_in_available == Some(false));
        // When the token was stored where Core says; none for one whose
        // time it doesn't give; nothing while GitHub is unread.
        let token = identity.map(token_marker);
        if self
            .token_form
            .as_ref()
            .is_some_and(|form| form.autofill == Autofill::AwaitingRead)
        {
            let same_token = token.as_ref().is_some_and(|now| {
                self.token_form
                    .as_ref()
                    .is_some_and(|form| form.opened_token == *now)
            });
            if !self.token_form_allowed() || !same_token {
                self.token_form = None;
            }
        }
        if !kept {
            self.removing_token = None;
        }
        if bare || sign_in_unavailable {
            self.replacing_token = None;
        }
        if identity.is_some_and(|identity| identity.sign_in_available == Some(true)) {
            self.sign_in_off = None;
        }
        let connected = self
            .sign_in
            .as_ref()
            .is_some_and(|sign_in| sign_in.state == SignInState::Connected);
        if !connected {
            self.connected_token = None;
            return;
        }
        match (token, self.connected_token.clone()) {
            // Unread before its token was: one stored by the next read may
            // be another, which its account and scopes are not told of.
            (None, None) => self.sign_in = None,
            // Unread since: nothing is shown, and the next read tells.
            (None, Some(_)) => {}
            (Some(Some(now)), None) => self.connected_token = Some(now),
            (Some(Some(now)), Some(first)) if now == first => {}
            // Removed, or another token since.
            (Some(_), _) => {
                self.sign_in = None;
                self.connected_token = None;
            }
        }
    }

    pub(super) fn remove_token(&mut self, cx: &mut Context<Self>) {
        // Only the token the confirm was asked of, where it is still the
        // one stored.
        self.settle();
        if self.removing_token.take().is_none() {
            return;
        }
        self.send(
            |connection| connection.clear_github_pat(),
            |view, result, _| {
                if let Err(failure) = result {
                    view.form_error = Some((Form::Token, unsent(failure)));
                }
            },
            cx,
        );
    }

    /// Put both forms away, giving the keys back to what had them.
    pub(super) fn close_forms(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.restore_focus(window, cx);
        self.author_form = None;
        self.token_form = None;
        self.form_error = None;
        cx.notify();
    }

    fn error_in(&self, form: Form, cx: &Context<Self>) -> Option<Div> {
        self.form_error
            .as_ref()
            .filter(|(at, _)| *at == form)
            .map(|(_, error)| inline_error(selection::text(self, error, cx)))
    }

    /// Give the keys back when one of the forms' fields has them.
    fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let author = self.author_form.as_ref();
        let held = author.is_some_and(|form| {
            [&form.name, &form.email]
                .into_iter()
                .any(|field| field.read(cx).focus.is_focused(window))
        }) || self
            .token_form
            .as_ref()
            .is_some_and(|form| form.value.read(cx).focus.is_focused(window));
        if held {
            match self.return_focus.take() {
                Some(focus) => window.focus(&focus, cx),
                None => window.blur(cx),
            }
        }
    }

    fn resume_sign_in(&mut self, id: String, cx: &mut Context<Self>) {
        self.send(
            move |connection| connection.github_sign_in(&id),
            |view, result, _| match result {
                Ok(sign_in) => view.sign_in = Some(sign_in),
                Err(failure) => view.sign_in_note = Some(unsent(failure)),
            },
            cx,
        );
    }

    #[cfg(test)]
    pub(super) fn reading(&self) -> bool {
        self.reading
    }

    #[cfg(test)]
    pub(super) fn drawn_width(&self) -> f32 {
        self.width.get()
    }

    /// Entering or leaving the tab ends a visit: as `stale`, and it also
    /// forgets the notes and a finished sign-in, since the token may be
    /// replaced elsewhere before it is shown again.
    pub(super) fn leave(&mut self) {
        self.stale();
        self.token_form = None;
        self.note = None;
        self.form_error = None;
        self.sign_in_off = None;
        self.sign_in_note = None;
        self.sign_in_unread = None;
        if self
            .sign_in
            .as_ref()
            .is_some_and(|s| s.state != SignInState::Pending)
        {
            self.sign_in = None;
        }
    }

    /// Reads made while the tab was not shown may be out of date: confirms
    /// are dropped, the next read draws the tab afresh and one already under
    /// way is not shown. An empty waiting PAT form stays open across an app
    /// hide/wake round trip so returning from the browser can fill it once the
    /// fresh read completes; any entered secret is always dropped. A pending
    /// or unsuccessful sign-in stays; a connected one goes, since its token
    /// may have been replaced meanwhile.
    pub(super) fn stale(&mut self) {
        // A confirm is answered from what is shown now: shown again after
        // other reads were missed, it may name what changed.
        self.replacing = None;
        self.replacing_token = None;
        self.removing_token = None;
        self.author_form = None;
        match &mut self.token_form {
            Some(form) if form.autofill != Autofill::Done => {
                form.autofill = Autofill::AwaitingRead;
            }
            slot => *slot = None,
        }
        self.visit += 1;
        self.tools.forget();
        self.read = None;
        self.writes += 1;
        if self
            .sign_in
            .as_ref()
            .is_some_and(|s| s.state == SignInState::Connected)
        {
            self.sign_in = None;
        }
    }

    /// The setup attempt shown, if any.
    fn shown_attempt(&self) -> Option<String> {
        self.read
            .as_ref()?
            .setup
            .as_ref()
            .map(|setup| setup.id.clone())
    }

    fn show_setup(&mut self, setup: Setup) {
        self.open_on_ending(Some(&setup));
        self.read.get_or_insert_with(Read::default).setup = Some(setup);
    }

    /// A setup under way that `next` ends opens the App's row, whichever
    /// row was chosen: how it ended is said only there, and the row it held
    /// open would otherwise shut on it.
    fn open_on_ending(&mut self, next: Option<&Setup>) {
        let was = self.read.as_ref().and_then(|read| read.setup.as_ref());
        if was.is_some_and(|setup| under_way(setup.state))
            && !next.is_some_and(|setup| under_way(setup.state))
        {
            self.fold = Some(Hub::App);
        }
    }

    fn block(&mut self, refusal: Refusal) {
        self.read.get_or_insert_with(Read::default).blocked = Some(refusal);
    }

    /// What a refused setup change asks of the person next.
    fn setup_refused(&mut self, failure: Failure, source: Option<Source>) {
        let refusal = match failure {
            Failure::Refused(refusal) => refusal,
            failure => {
                self.note = Some((unsent(failure), true));
                return;
            }
        };
        match (refusal.reason.as_deref(), source) {
            (Some("credential_exists"), Some(source)) => {
                self.replacing = Some(Replacing {
                    source,
                    existing: refusal.existing,
                    attempt: self.shown_attempt(),
                });
            }
            (Some(reason @ ("attempt_conflict" | "preview_changed")), _) => {
                if let Some(current) = refusal.current {
                    self.show_setup(*current);
                }
                self.note = Some((
                    if reason == "preview_changed" {
                        "What confirming changes moved since it was shown. Review it and confirm again."
                    } else {
                        "A setup is already under way: carry on with it below, or cancel it."
                    }
                    .to_owned(),
                    reason == "preview_changed",
                ));
            }
            (Some("home_only"), _) => self.block(*refusal),
            _ => self.note = Some((unsent(Failure::Refused(refusal)), true)),
        }
    }

    pub(super) fn toggle_actions(&mut self, cx: &mut Context<Self>) {
        self.actions_write = !self.actions_write;
        cx.notify();
    }

    pub(super) fn toggle_workflows(&mut self, cx: &mut Context<Self>) {
        self.workflows_write = !self.workflows_write;
        cx.notify();
    }
}

fn read_of(identity: Result<Identity, Error>, setup: Result<Option<Setup>, Failure>) -> Read {
    let mut read = Read {
        identity: identity.ok(),
        ..Read::default()
    };
    match setup {
        Ok(setup) => read.setup = setup,
        Err(Failure::Refused(refusal)) => read.blocked = Some(*refusal),
        Err(failure) => read.unread = Some(unsent(failure)),
    }
    read
}

/// Said where a change is asked for while GitHub couldn't be read.
const UNREAD: &str =
    "GitHub couldn't be read, so nothing is changed from here until it is. Try again in a moment.";

/// Core's own words for a refusal; without them, what its reason and field
/// tell.
pub(super) fn refused_words(refusal: &Refusal) -> String {
    if !refusal.message.trim().is_empty() {
        return refusal.message.clone();
    }
    match (refusal.reason.as_deref(), refusal.field.as_deref()) {
        (Some("home_only"), _) => format!(
            "GitHub is changed on the profile's home machine. Open Agent Interface on {} to change it.",
            home_name(refusal)
        ),
        (_, Some(field)) => {
            format!("Agent Interface Core didn't take the {field} as it was sent.")
        }
        _ => format!("Agent Interface Core refused it (HTTP {}).", refusal.status),
    }
}

/// The home machine a refusal names, or words that stand for it.
fn home_name(refusal: &Refusal) -> &str {
    refusal
        .home_machine
        .as_ref()
        .and_then(|home| home.name.as_deref())
        .filter(|name| !name.is_empty())
        .unwrap_or("that machine")
}

/// Why a call didn't come through, for the person.
fn unsent(failure: Failure) -> String {
    match failure {
        Failure::Refused(refusal) => refused_words(&refusal),
        Failure::Connection(Error::Refused(status)) => {
            format!("Agent Interface Core refused it (HTTP {status}).")
        }
        Failure::Connection(Error::Unavailable) => {
            "Agent Interface Core did not answer, so it may not have been done.".into()
        }
        Failure::Connection(Error::Invalid) => {
            "Agent Interface Core's reply couldn't be read.".into()
        }
        Failure::Connection(error) => error
            .home_refusal()
            .unwrap_or("Couldn't reach the profile's service.")
            .into(),
    }
}

/// Whether the attempt is under way, rather than finished.
fn under_way(state: SetupState) -> bool {
    matches!(
        state,
        SetupState::Registering
            | SetupState::AwaitingInstallation
            | SetupState::PendingAdmin
            | SetupState::ChoosingInstallation
            | SetupState::Verifying
    )
}

/// Whether GitHub is changed on another machine: Core says so of this one.
/// A service from before it did refuses the setup's read instead.
pub(super) fn member(read: &Read) -> bool {
    read.identity
        .as_ref()
        .is_some_and(|identity| identity.editable_here == Some(false))
}

/// Whether who agents act as can be chosen here: Core lets this caller,
/// and this machine is not a member that only shows it.
pub(super) fn default_choosable(read: &Read) -> bool {
    !member(read)
        && read
            .identity
            .as_ref()
            .is_some_and(|identity| identity.can_change_default)
}

/// When the token stored now was stored; none while none is, or while
/// that can't be told.
fn stored_at(identity: Option<&Identity>) -> Option<&Option<String>> {
    identity
        .and_then(|identity| identity.pat.as_ref())
        .filter(|pat| pat.present)
        .map(|pat| &pat.set_at)
}

/// Snapshot of whether a personal token is stored and when it was set.
fn token_marker(identity: &Identity) -> Option<Option<String>> {
    stored_at(Some(identity))
        .cloned()
        .or_else(|| identity.personal_token_stored.then_some(None))
}

/// Where to go to change GitHub, for a member machine.
fn home_words(identity: Option<&Identity>) -> String {
    let home = identity.and_then(|identity| identity.home.as_ref());
    let name = home
        .and_then(|home| home.name.as_deref())
        .filter(|name| !name.is_empty())
        .unwrap_or("that machine");
    format!(
        "GitHub is changed on the profile's home machine. Open Agent Interface on {name} to change it."
    )
}

/// Whether the owner's token is stored, when that could be read.
fn token_stored(identity: Option<&Identity>) -> Option<bool> {
    identity.map(|identity| {
        identity.personal_token_stored || identity.pat.as_ref().is_some_and(|pat| pat.present)
    })
}

/// Whether an App is configured, as far as the identity tells.
fn app_configured(identity: Option<&Identity>) -> bool {
    identity.is_some_and(|identity| match identity.app_state {
        None => identity.app_ready,
        Some(state) => state != AppState::None,
    })
}

/// An RFC 3339 time as the person's clock shows it.
pub(super) fn clock(at: Option<&str>) -> Option<String> {
    let at = chrono::DateTime::parse_from_rfc3339(at?).ok()?;
    let local = at.with_timezone(&chrono::Local);
    Some(if local.date_naive() == chrono::Local::now().date_naive() {
        local.format("%H:%M").to_string()
    } else {
        local.format("%-d %b, %H:%M").to_string()
    })
}

/// Who an agent acts as, in a few words.
fn acting(acting: &Acting) -> String {
    let who = match acting.mode {
        None => return "no GitHub credential".into(),
        Some(Mode::Bot) => "the bot",
        Some(Mode::Personal) => "you",
        Some(Mode::Unknown) => "a mode this version doesn't know",
    };
    match acting.login.as_deref().filter(|login| !login.is_empty()) {
        Some(login) => format!("{who} ({login})"),
        None => who.to_owned(),
    }
}

/// A permission's name as the person reads it.
fn permission_label(name: &str) -> String {
    match name {
        "metadata" => "Metadata".into(),
        "contents" => "Code".into(),
        "issues" => "Issues".into(),
        "pull_requests" => "Pull requests".into(),
        "checks" => "Checks".into(),
        "statuses" => "Commit statuses".into(),
        "actions" => "Actions".into(),
        "workflows" => "Workflow files".into(),
        other => other.replace('_', " "),
    }
}

/// How many repositories an installation covers, in words.
fn covers(installation: &Installation) -> String {
    match (
        installation.repository_selection.as_str(),
        installation.repository_count,
    ) {
        ("all", _) => "every repository".into(),
        (_, Some(1)) => "1 repository".into(),
        (_, Some(n)) => format!("{n} repositories"),
        _ => "repositories it was given".into(),
    }
}

/// One line inside an opened row: wraps, and is separated from the line
/// above by a hairline.
fn row(first: bool) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(
        div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap(px(t.space.s10))
            .min_h(px(t.size.group_row))
            .py(px(t.space.s6))
            .pl(px(t.space.s12))
            .pr(px(t.space.s8))
            .text_color(c.text_2)
            .when(!first, |el| {
                el.border_t(px(t.size.hairline)).border_color(c.line)
            }),
        &t.text.row,
    )
}

fn meta(text: impl Into<SharedString>) -> Div {
    let (t, c) = (tokens(), colors());
    ui::text(div().text_color(c.muted), &t.text.meta).child(text.into())
}

/// Lines in an opened row: flat, as an agent's opened rows show theirs.
fn card() -> Div {
    div().flex().flex_shrink_0().flex_col()
}

fn actions() -> Div {
    let t = tokens();
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(t.space.s8))
        .pt(px(t.space.s4))
}

/// A row of the tab's cards. Rows open in place one at a time, as an
/// agent's rows do, and a step under way holds its row open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hub {
    ActsAs,
    App,
    Actions,
    Workflows,
    Account,
    Name,
    Email,
}

impl Hub {
    fn label(self) -> &'static str {
        match self {
            Hub::ActsAs => "Agents act as",
            Hub::App => "GitHub App",
            Hub::Actions => "Actions",
            Hub::Workflows => "Workflow files",
            Hub::Account => "Your account",
            Hub::Name => "Name",
            Hub::Email => "Email",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Hub::ActsAs => "acts-as",
            Hub::App => "app",
            Hub::Actions => "actions",
            Hub::Workflows => "workflows",
            Hub::Account => "account",
            Hub::Name => "name",
            Hub::Email => "email",
        }
    }
}

/// What a row holds, then its state and a note on it; the note gives way
/// first.
fn said(value: impl IntoElement, tag: Option<(&'static str, Tone)>, note: Option<String>) -> Div {
    said_of(Some(value), tag, note)
}

/// [`said`], with nothing in the value's place when there is none.
fn said_of(
    value: Option<impl IntoElement>,
    tag: Option<(&'static str, Tone)>,
    note: Option<String>,
) -> Div {
    let (t, c) = (tokens(), colors());
    div()
        .flex()
        .min_w_0()
        .items_center()
        .gap(px(t.space.s12))
        .children(value.map(|value| {
            div()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_color(c.text_2)
                .child(value)
        }))
        .children(tag.map(|(label, tone)| ui::tag(label, tone).flex_shrink_0()))
        .children(note.map(|note| {
            ui::text(
                div()
                    .min_w_0()
                    .flex_shrink(100.)
                    .overflow_hidden()
                    .text_ellipsis()
                    .text_color(c.muted),
                &t.text.status,
            )
            .child(note)
        }))
}

/// A row's value that says nothing is there, or nothing is known.
fn quiet(text: &'static str) -> Div {
    div().text_color(colors().muted).child(text)
}

/// The App's row: its bot, what GitHub last said of it, and how many
/// repositories it reaches.
fn app_said(view: &GitHub, read: &Read, cx: &Context<GitHub>) -> Div {
    let Some(identity) = read.identity.as_ref() else {
        return said(quiet("Couldn't read"), None, None);
    };
    // As app_configured tells it: a service from before the App's state was
    // reported says only whether it is ready.
    let tag = match identity.app_state {
        None if identity.app_ready => ("Ready", Tone::Done),
        None | Some(AppState::None) => {
            let note = "agents acting as the bot are refused".to_owned();
            // How the last setup ended stays said with the row closed; a
            // cancelled one was the person's own choice.
            let ended = match read.setup.as_ref().map(|setup| setup.state) {
                Some(SetupState::Failed) => Some(("Setup failed", Tone::Attention)),
                Some(SetupState::Expired) => Some(("Setup expired", Tone::Attention)),
                _ => None,
            };
            return said(quiet("None"), ended, Some(note));
        }
        Some(AppState::Connected) => ("Connected", Tone::Done),
        Some(AppState::Refused) => ("Refused", Tone::Attention),
        Some(AppState::Uninstalled) => ("Uninstalled", Tone::Attention),
        Some(AppState::Suspended) => ("Suspended", Tone::Attention),
        Some(AppState::Unknown) => ("State unknown", Tone::Attention),
    };
    let reach = read
        .setup
        .as_ref()
        .filter(|setup| setup.state == SetupState::Connected)
        .and_then(|setup| setup.installations.as_deref())
        .and_then(|installations| installations.iter().find(|i| i.selected))
        .map(covers);
    let login = identity
        .bot_login
        .as_deref()
        .filter(|login| !login.is_empty())
        .map(|login| ui::mono_with(selection::row_text(view, login, cx)));
    said_of(login, Some(tag), reach)
}

/// The owner's token: whether it is stored, and since when.
fn token_said(identity: Option<&Identity>) -> Div {
    let set = identity
        .and_then(|identity| identity.pat.as_ref())
        .filter(|pat| pat.present)
        .and_then(|pat| clock(pat.set_at.as_deref()));
    match token_stored(identity) {
        Some(true) => said("Token stored", None, set.map(|at| format!("since {at}"))),
        Some(false) => said(quiet("None"), None, None),
        None => said(quiet("Couldn't read"), None, None),
    }
}

/// The Git author's name, or its email, as its row says it.
fn author_said(
    view: &GitHub,
    identity: Option<&Identity>,
    email: bool,
    cx: &Context<GitHub>,
) -> Div {
    let author = identity.and_then(|identity| identity.author.as_ref());
    match (author, identity) {
        (Some(author), _) if email => said(
            ui::mono_with(selection::row_text(view, &author.email, cx)),
            None,
            None,
        ),
        (Some(author), _) => said(selection::row_text(view, &author.name, cx), None, None),
        // Not read is not unset.
        (None, None) => said(quiet("Couldn't read"), None, None),
        (None, Some(_)) => said(quiet("None"), None, None),
    }
}

impl selection::Selectable for GitHub {
    fn selection(&self) -> &std::cell::RefCell<selection::Selection> {
        &self.selection
    }
}

impl Render for GitHub {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.read.is_some()
            && self
                .token_form
                .as_ref()
                .is_some_and(|form| form.autofill == Autofill::AwaitingRead)
        {
            if let Some(form) = &mut self.token_form {
                form.autofill = Autofill::Ready;
            }
            self.try_autofill_token(window, cx);
        }
        let body = selection::blocks(self, cx, |cx| self.body(cx)).child(selection::events(cx));
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(super::super::listing::measure(&self.width, &cx.entity()))
            .child(body)
    }
}

/// A row's head, and what it shows beneath while open.
type Fold = (gpui::Stateful<Div>, Option<Div>);

impl GitHub {
    fn home_is_away(&self) -> bool {
        self.agents.away().is_some()
    }

    fn body(&self, cx: &mut Context<Self>) -> crate::desktop::components::Scrolls {
        let t = tokens();
        let body = div()
            .id("access-github")
            .debug_selector(|| "access-github".into())
            .relative()
            .flex_1()
            .min_h_0()
            .scrolls_y()
            .flex()
            .flex_col()
            .gap(px(t.space.s14))
            .px(px(t.space.s24))
            .pt(px(t.space.s14))
            .pb(px(t.space.s20));
        let note = self.note.clone().map(|(text, warning)| {
            if warning {
                inline_error(selection::text(self, &text, cx))
            } else {
                meta(text)
            }
        });
        // A part that couldn't be read before the profile's home went away is not
        // known: the rows would take it for an App that isn't set up.
        let partly = |read: &Read| read.unread.is_some() || read.identity.is_none();
        let known = |read: &&Read| !(partly(read) && self.home_is_away());
        let Some(read) = self.read.as_ref().filter(known) else {
            let body = body.children(note.filter(|_| self.read.is_some()));
            // Nothing is read until a restart from here ends.
            return body.child(match self.tools.restarting() {
                true => meta("Restarting the service…")
                    .debug_selector(|| "access-github-restarting".into()),
                false => meta("Reading GitHub…"),
            });
        };
        let body = body.children(note);
        let body = body.children(self.tools_card(cx));
        let identity = read.identity.as_ref();
        if member(read) {
            let account = self.head(Hub::Account, token_said(identity), false, cx);
            let mut rows: Vec<Fold> = self.acts_as(read, cx).into_iter().collect();
            rows.push((
                self.head(Hub::App, app_said(self, read, cx), false, cx),
                None,
            ));
            rows.push((account, None));
            let name = author_said(self, identity, false, cx);
            let name = self.head(Hub::Name, name, false, cx);
            let email = author_said(self, identity, true, cx);
            let email = self.head(Hub::Email, email, false, cx);
            return body
                .child(section("ON GITHUB", None, self.card_of(rows)))
                .child(section(
                    "GIT AUTHOR",
                    None,
                    self.card_of(vec![(name, None), (email, None)]),
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(ui::icon("lock", t.size.icon, colors().muted))
                        .child(meta(home_words(identity))),
                );
        }
        if let Some(blocked) = &read.blocked {
            let place = match blocked.reason.as_deref() {
                Some("home_only") => format!(
                    "GitHub is set up on the profile's home machine. Open Agent Interface on {} to set up the App or sign in.",
                    home_name(blocked)
                ),
                _ => refused_words(blocked),
            };
            let lock = row(true)
                .child(ui::icon("lock", t.size.icon, colors().muted))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(selection::text(self, &place, cx)),
                );
            let mut rows: Vec<Fold> = self.acts_as(read, cx).into_iter().collect();
            let app = self.head(Hub::App, app_said(self, read, cx), false, cx);
            rows.push((app, Some(lock)));
            return body.child(section("ON GITHUB", None, self.card_of(rows)));
        }
        body.child(section("ON GITHUB", None, self.on_github(read, cx)))
            .child(section("GIT AUTHOR", None, self.author(read, cx)))
    }

    /// Whether the pane is too narrow to spare the label column beside an
    /// opened row's lines.
    fn stacked(&self) -> bool {
        let width = self.width.get();
        width > 0.0 && width < tokens().size.access_stacked
    }

    /// Whether a row is open: the one chosen, or one held open.
    fn opened(&self, hub: Hub) -> bool {
        self.fold == Some(hub) || self.held(hub)
    }

    /// Whether a step under way, or something said of a row, holds it open
    /// so it stays in sight, whichever row is chosen.
    fn held(&self, hub: Hub) -> bool {
        let failed = |form: Form| {
            self.form_error
                .as_ref()
                .is_some_and(|(failed, _)| *failed == form)
        };
        match hub {
            Hub::App => {
                self.replacing.is_some()
                    || self.read.as_ref().is_some_and(|read| {
                        // Not how the last setup ended: Core keeps saying
                        // so, and the row could never close.
                        app_messages(read).0.is_some()
                            || read.unread.is_some()
                            || read
                                .setup
                                .as_ref()
                                .is_some_and(|setup| under_way(setup.state))
                    })
            }
            Hub::Account => {
                self.token_form.is_some()
                    || self.replacing_token.is_some()
                    || self.removing_token.is_some()
                    || self.sign_in_note.is_some()
                    || failed(Form::Token)
                    || self
                        .sign_in
                        .as_ref()
                        .is_some_and(|s| s.state != SignInState::Connected)
            }
            // The Git author's form is drawn under its Email row when that
            // one is open, and under its Name row otherwise: whichever has
            // it is held.
            Hub::Name => {
                (self.author_form.is_some() || failed(Form::Author))
                    && self.fold != Some(Hub::Email)
            }
            Hub::Email => {
                (self.author_form.is_some() || failed(Form::Author))
                    && self.fold == Some(Hub::Email)
            }
            Hub::ActsAs | Hub::Actions | Hub::Workflows => false,
        }
    }

    /// A row as it is closed: its label and what it holds and, where it
    /// opens in place, the chevron that opens it, closing any other.
    fn head(
        &self,
        hub: Hub,
        holds: Div,
        opens: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let (t, c) = (tokens(), colors());
        let head = ui::text(
            div()
                .id(SharedString::from(format!(
                    "access-github-row-{}",
                    hub.key()
                )))
                .debug_selector(move || format!("access-github-row-{}", hub.key()))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(t.space.s12))
                .min_h(px(t.size.card_row))
                .pl(px(t.space.s16))
                .pr(px(t.space.s14))
                .whitespace_nowrap(),
            &t.text.row,
        )
        .child(
            ui::text(div().w(px(t.size.access_label)), &t.text.row_selected)
                .flex_shrink_0()
                .text_color(c.text)
                .child(hub.label()),
        )
        .child(holds)
        .child(div().flex_1());
        if !opens {
            return head;
        }
        let open = self.opened(hub);
        let head = head.child(ui::icon(
            if open {
                "chevron-down"
            } else {
                "chevron-right"
            },
            t.size.icon - 2.0,
            c.muted,
        ));
        // A row held open can't be closed: it is no button until it is let go.
        if self.held(hub) {
            return head;
        }
        head.role(gpui::accesskit::Role::Button)
            .aria_label(hub.label())
            .aria_expanded(open)
            .cursor_pointer()
            .hover(|el| el.bg(colors().hover))
            .on_click(cx.listener(move |view, event, _, cx| {
                // A drag over its words selects them.
                if view.selection.borrow().dragged(event) {
                    return;
                }
                view.fold = if view.fold == Some(hub) {
                    None
                } else {
                    Some(hub)
                };
                cx.notify();
            }))
    }

    /// A card of rows, each with what it shows while open beneath its head.
    fn card_of(&self, rows: Vec<Fold>) -> Div {
        let (t, c) = (tokens(), colors());
        // Under the labels too where the pane can't spare their column.
        let lead = if self.stacked() {
            t.space.s16
        } else {
            t.space.s16 + t.size.access_label + t.space.s12
        };
        let mut card = ui::group_card();
        for (index, (head, lines)) in rows.into_iter().enumerate() {
            card = card.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .flex_col()
                    .when(index > 0, |el| {
                        el.border_t(px(t.size.hairline)).border_color(c.line)
                    })
                    .child(head)
                    .children(lines.map(|lines| {
                        div()
                            .pl(px(lead))
                            .pr(px(t.space.s14))
                            .pt(px(t.space.s2))
                            .pb(px(t.space.s12))
                            .child(lines)
                    })),
            );
        }
        card
    }

    /// The ON GITHUB card: who agents act as, the App and what a new one may
    /// write, and the owner's own account.
    fn on_github(&self, read: &Read, cx: &mut Context<Self>) -> Div {
        let identity = read.identity.as_ref();
        let mut rows: Vec<Fold> = self.acts_as(read, cx).into_iter().collect();
        let app = self.opened(Hub::App).then(|| self.app(read, cx));
        let head = self.head(Hub::App, app_said(self, read, cx), true, cx);
        rows.push((head, app));
        // What a new App may write is chosen before it is set up, or when it
        // replaces the one there is.
        let setting_up = read
            .setup
            .as_ref()
            .is_some_and(|setup| under_way(setup.state));
        let choosing = !setting_up
            && self.replacing.as_ref().map_or_else(
                || !app_configured(identity),
                |replacing| replacing.source == Source::Create,
            );
        if choosing {
            rows.push(self.write_row(Hub::Actions, cx));
            rows.push(self.write_row(Hub::Workflows, cx));
        }
        let account = self.opened(Hub::Account).then(|| self.account(read, cx));
        let head = self.head(Hub::Account, token_said(identity), true, cx);
        rows.push((head, account));
        self.card_of(rows)
    }

    /// Who the profile's agents act as unless set apart: chosen in the row
    /// for whoever Core lets choose, and only said on a member machine.
    fn acts_as(&self, read: &Read, cx: &mut Context<Self>) -> Option<Fold> {
        let identity = read.identity.as_ref()?;
        let member = member(read);
        if !member && !default_choosable(read) {
            return None;
        }
        let (value, note) = match identity.default_choice {
            Choice::Auto => match identity.default_mode {
                Some(Mode::Bot) => ("The bot", Some("automatic")),
                Some(Mode::Personal) => ("You", Some("automatic")),
                None => ("No GitHub credential yet", Some("automatic")),
                Some(Mode::Unknown) => ("Automatic", None),
            },
            Choice::Bot => ("The bot", None),
            Choice::Personal => ("You", None),
            Choice::Unknown if member => return None,
            Choice::Unknown => ("A choice this version doesn't know", None),
        };
        let head = self.head(
            Hub::ActsAs,
            said(value, None, note.map(str::to_owned)),
            !member,
            cx,
        );
        if member || !self.opened(Hub::ActsAs) {
            return Some((head, None));
        }
        let segment = |choice: Choice, label: &'static str| {
            let on = identity.default_choice == choice;
            ui::segment_if(
                !self.sending,
                SharedString::from(format!("access-github-default-{label}")),
                label,
                on,
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                if !on {
                    view.choose(choice, cx);
                }
            }))
        };
        let choices = ui::segments()
            .child(segment(Choice::Auto, "Automatic"))
            .child(segment(Choice::Bot, "Bot"))
            .child(segment(Choice::Personal, "You"));
        let lines = div()
            .flex()
            .pt(px(tokens().space.s4))
            .child(choices.when(self.sending, |el| el.opacity(colors().off_dim)));
        Some((head, Some(lines)))
    }

    /// What a new App may also write, and while open its switch and risk.
    fn write_row(&self, hub: Hub, cx: &mut Context<Self>) -> Fold {
        let on = match hub {
            Hub::Actions => self.actions_write,
            _ => self.workflows_write,
        };
        let value = if on { "May change" } else { "May not change" };
        let note = self.replacing.is_some().then(|| "the new App".to_owned());
        let head = self.head(hub, said(value, None, note), true, cx);
        let lines = self.opened(hub).then(|| match hub {
            Hub::Actions => self.write_option(
                "access-github-actions",
                "Let it write Actions",
                "Running workflows, and destructive operations such as deleting runs, logs and artifacts.",
                on,
                Self::toggle_actions,
                cx,
            ),
            _ => self.write_option(
                "access-github-workflows",
                "Let it change workflow files",
                "Workflow files run with the repository's secrets.",
                on,
                Self::toggle_workflows,
                cx,
            ),
        });
        (head, lines)
    }

    /// The GIT AUTHOR card: the name and email agents' commits carry.
    fn author(&self, read: &Read, cx: &mut Context<Self>) -> Div {
        let identity = read.identity.as_ref();
        // Nothing is offered over an author that couldn't be read.
        let opens = identity.is_some();
        let mut rows = Vec::new();
        for (hub, email) in [(Hub::Name, false), (Hub::Email, true)] {
            let head = self.head(hub, author_said(self, identity, email, cx), opens, cx);
            let lines = self.opened(hub).then(|| self.author_lines(identity, cx));
            rows.push((head, lines));
        }
        self.card_of(rows)
    }

    /// The Git author's form, or what can be done with the one set.
    fn author_lines(&self, identity: Option<&Identity>, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let set = identity.is_some_and(|identity| identity.author.is_some());
        let column = div().flex().flex_col().gap(px(t.space.s12));
        if let Some(form) = &self.author_form {
            let field = |field: &Entity<NameField>, hint: &'static str| {
                ui::field_frame(true)
                    .flex_1()
                    .min_w_0()
                    .child(hinted(field, hint, cx))
            };
            let fields = div()
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .child(field(&form.name, "NAME"))
                .child(field(&form.email, "EMAIL"));
            // Nothing is saved while what it would replace can't be read; a
            // press says so.
            let unread = !self.editable();
            let buttons = actions()
                .child(
                    ui::button_if(
                        !self.sending,
                        "access-github-author-save",
                        "Save",
                        Button::Primary,
                    )
                    .when(unread && !self.sending, |el| el.opacity(c.off_dim))
                    .on_click(cx.listener(|view, _, window, cx| view.save_author(window, cx))),
                )
                .child(
                    ui::button("access-github-author-cancel", "Cancel", Button::Secondary)
                        .when(unread || self.sending, |el| el.opacity(c.off_dim))
                        .on_click(cx.listener(|view, _, window, cx| view.close_forms(window, cx))),
                );
            return column
                .child(fields)
                .children(self.error_in(Form::Author, cx))
                .children(unread.then(|| meta(UNREAD)))
                .child(buttons);
        }
        let column = column.children(self.error_in(Form::Author, cx));
        if identity.is_none() {
            return column;
        }
        let mut buttons = actions().child(
            ui::button(
                "access-github-author-change",
                if set { "Change" } else { "Set the Git author" },
                Button::Secondary,
            )
            .when(self.sending, |el| el.opacity(c.off_dim))
            .on_click(cx.listener(|view, _, window, cx| view.open_author(window, cx))),
        );
        if set {
            buttons = buttons.child(
                ui::button_if(
                    !self.sending,
                    "access-github-author-remove",
                    "Remove",
                    Button::Quiet,
                )
                .on_click(cx.listener(|view, _, _, cx| view.remove_author(cx))),
            );
        }
        column.child(buttons)
    }
}

impl GitHub {
    /// The App's row while open: what GitHub last said of it, its
    /// installations and what they were granted, which are changed on
    /// GitHub, and setting one up or replacing it.
    fn app(&self, read: &Read, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let identity = read.identity.as_ref();
        let mut lines = card();
        let mut first = true;
        let (problem, setup_note) = app_messages(read);
        if let Some(problem) = problem {
            lines = lines.child(
                row(first)
                    .text_color(c.attention_text)
                    .child(ui::icon("triangle-alert", t.size.icon, c.attention_text))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(selection::text(self, &problem, cx)),
                    ),
            );
            first = false;
        }
        if let Some(unread) = &read.unread {
            lines = lines.child(row(first).child(meta(unread.clone())));
            first = false;
        }
        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s12))
            .when(!first, |el| el.child(lines));
        let setup = read.setup.as_ref();
        match setup {
            Some(setup) if under_way(setup.state) => {
                column = column.children(self.attempt(setup, setup_note, cx));
            }
            _ => {
                if let Some(setup) = setup.filter(|s| s.state == SetupState::Connected) {
                    column = column.children(installations(setup, None, cx));
                }
                if let Some(ended) = setup_note {
                    let ended = meta(ended).debug_selector(|| "access-github-ended".into());
                    column = column.child(ended);
                }
                column = column.child(self.offer(app_configured(identity), cx));
            }
        }
        column
    }

    /// What to do when no attempt is under way: set an App up, or verify
    /// and replace the one there is.
    fn offer(&self, configured: bool, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        if let Some(replacing) = &self.replacing {
            let existing = replacing.existing.as_ref();
            let what = match (
                existing.and_then(|existing| existing.bot_login.as_deref()),
                existing.and_then(|existing| existing.installation_account.as_deref()),
            ) {
                (Some(login), Some(account)) => format!("Replace {login}, installed on {account}?"),
                (Some(login), None) => format!("Replace {login}?"),
                _ => "Replace the profile's GitHub App?".to_owned(),
            };
            let source = replacing.source;
            return div()
                .flex()
                .flex_col()
                .gap(px(t.space.s6))
                .child(div().text_color(c.text).child(what))
                .child(meta(
                    "It stays in use until the new App is confirmed. Agents keep their choices and grants.",
                ))
                .child(
                    actions()
                        .child(
                            ui::button("access-github-replace-confirm", "Replace", Button::Danger)
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.start(source, true, cx)
                                })),
                        )
                        .child(
                            ui::button("access-github-replace-keep", "Keep", Button::Secondary)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.replacing = None;
                                    cx.notify();
                                })),
                        ),
                );
        }
        let busy = self.sending;
        let mut offer = div().flex().flex_col().gap(px(t.space.s8));
        if !configured {
            offer = offer.child(meta(
                "A new App is registered on GitHub from Agent Interface Core's own page, then installed on your account or an organization. The App's key never passes through Agent Interface.",
            ));
        }
        let buttons = if configured {
            actions()
                .child(
                    ui::icon_label_button_if(
                        !busy,
                        "access-github-verify",
                        "refresh-cw",
                        "Verify again",
                        Button::Secondary,
                    )
                    .on_click(
                        cx.listener(|view, _, _, cx| view.start(Source::Configured, false, cx)),
                    ),
                )
                .child(
                    ui::button(
                        "access-github-replace",
                        "Replace with a new App",
                        Button::Quiet,
                    )
                    .when(busy, |el| el.opacity(c.off_dim))
                    .on_click(cx.listener(|view, _, _, cx| {
                        // The App shown is the one it replaces, so a read
                        // showing another withdraws it.
                        let bot_login = view
                            .read
                            .as_ref()
                            .and_then(|read| read.identity.as_ref())
                            .and_then(|identity| identity.bot_login.clone());
                        view.replacing = Some(Replacing {
                            source: Source::Create,
                            existing: bot_login.map(|bot_login| Existing {
                                bot_login: Some(bot_login),
                                installation_account: None,
                            }),
                            attempt: view.shown_attempt(),
                        });
                        cx.notify();
                    })),
                )
        } else {
            actions()
                .child(
                    ui::button_if(
                        !busy,
                        "access-github-create",
                        "Set up a new App",
                        Button::Primary,
                    )
                    .on_click(cx.listener(|view, _, _, cx| view.start(Source::Create, false, cx))),
                )
                .child(
                    ui::button_if(
                        !busy,
                        "access-github-existing",
                        "Connect an existing App",
                        Button::Secondary,
                    )
                    .on_click(
                        cx.listener(|view, _, _, cx| view.start(Source::Existing, false, cx)),
                    ),
                )
        };
        offer.child(buttons)
    }

    fn write_option(
        &self,
        id: &'static str,
        label: &'static str,
        warning: &'static str,
        on: bool,
        toggle: fn(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> Div {
        let (t, c) = (tokens(), colors());
        div()
            .flex()
            .items_start()
            .gap(px(t.space.s10))
            .child(
                ui::switch(id, on)
                    .mt(px(t.space.s2))
                    .on_click(cx.listener(move |view, _, _, cx| toggle(view, cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(ui::text(div().text_color(c.text), &t.text.row).child(label))
                    .child(meta(warning)),
            )
    }

    /// The attempt under way: where it has got to and the one thing to do
    /// next.
    fn attempt(&self, setup: &Setup, problem: Option<String>, cx: &mut Context<Self>) -> Vec<Div> {
        let (t, c) = (tokens(), colors());
        let id = setup.id.clone();
        let until = clock(setup.expires_at.as_deref());
        let bot = setup.bot_login.clone().unwrap_or_else(|| "the App".into());
        let account = setup
            .installation_account
            .clone()
            .or_else(|| setup.target_account.clone());
        let (step, words): (&str, String) = match setup.state {
            SetupState::Registering => (
                "1 of 3 · Register",
                match &until {
                    Some(until) => format!(
                        "Register the App on GitHub from Agent Interface Core's page, before {until}."
                    ),
                    None => "Register the App on GitHub from Agent Interface Core's page.".into(),
                },
            ),
            SetupState::AwaitingInstallation => (
                "2 of 3 · Install",
                match &account {
                    Some(account) => format!("Install {bot} on {account} on GitHub."),
                    None => format!("Install {bot} on GitHub."),
                },
            ),
            SetupState::PendingAdmin => (
                "2 of 3 · Approval",
                format!(
                    "Waiting for an admin of {} to approve installing {bot}. Send them the approval link.",
                    account.as_deref().unwrap_or("the organization")
                ),
            ),
            SetupState::ChoosingInstallation => (
                "3 of 3 · Confirm",
                format!("Review what {bot} reaches and what changes for each agent, then confirm."),
            ),
            _ => (
                "3 of 3 · Verify",
                match &account {
                    Some(account) => format!("Verifying the installation on {account}…"),
                    None => "Verifying the installation…".into(),
                },
            ),
        };
        let mut head = card().child(
            row(true)
                .child(ui::icon("clock", t.size.icon, c.muted))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(c.text)
                        .child(selection::text(self, &words, cx)),
                )
                .child(ui::tag(step, Tone::Tag)),
        );
        if let Some(problem) = problem {
            head = head.child(row(false).child(meta(problem)));
        }
        let mut buttons = actions();
        if let Some(url) = setup.action_url().map(str::to_owned) {
            let label = if setup.state == SetupState::Registering {
                "Open Agent Interface Core's page"
            } else {
                "Install on GitHub"
            };
            buttons = buttons.child(
                ui::icon_label_button(
                    "access-github-open",
                    "arrow-up-right",
                    label,
                    Button::Primary,
                )
                .when(self.sending, |el| el.opacity(c.off_dim))
                .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }
        if let Some(url) = setup.approval_url().map(str::to_owned) {
            buttons = buttons.child(
                ui::icon_label_button(
                    "access-github-approval",
                    "copy",
                    "Copy the approval link",
                    Button::Secondary,
                )
                .when(self.sending, |el| el.opacity(c.off_dim))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(url.clone()))
                }),
            );
        }
        let mut parts = vec![section("SETTING UP", None, head)];
        if setup.state == SetupState::Registering && !setup.permissions.is_empty() {
            parts.push(section(
                "IT ASKS GITHUB FOR",
                None,
                permissions(&setup.permissions, false),
            ));
        }
        if setup.state == SetupState::ChoosingInstallation {
            parts.extend(installations(setup, Some(self.sending), cx));
            match &setup.preview {
                Some(preview) => parts.push(section(
                    "WHAT CONFIRMING CHANGES",
                    None,
                    affected(&preview.affected_agents),
                )),
                None => parts.push(section(
                    "WHAT CONFIRMING CHANGES",
                    None,
                    card().child(row(true).child(meta(
                        "What confirming changes couldn't be read, so confirmation is unavailable.",
                    ))),
                )),
            }
        }
        buttons = buttons.child(
            ui::button_if(
                !self.sending,
                "access-github-cancel",
                "Cancel setup",
                Button::Danger,
            )
            .on_click(cx.listener(move |view, _, _, cx| view.cancel(id.clone(), cx))),
        );
        parts.push(buttons);
        parts
    }

    /// The owner's own account while its row is open: signing in with
    /// GitHub's device code, or pasting or removing a token.
    fn account(&self, read: &Read, cx: &mut Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let stored = token_stored(read.identity.as_ref()) == Some(true);
        let mut column = div().flex().flex_col().gap(px(t.space.s12));
        let sign_in = self.sign_in.as_ref();
        // A connected sign-in says whose token it stored, and only while
        // one is: it may have been replaced or removed since.
        if let Some(sign_in) = sign_in.filter(|s| stored || s.state != SignInState::Connected) {
            column = column.child(sign_in_lines(self, cx, sign_in, card()));
        }
        // Contrast personal PAT vs GitHub App bot identity, then note what
        // personal-token access turns on.
        column = column
            .child(meta(
                "Agents using a personal token act as you with that token's permissions. The GitHub App acts as a separate bot with per-repository tokens.",
            ))
            .child(meta(PERSONAL.join(" ")));
        if let Some(off) = &self.sign_in_off {
            column = column.child(meta(off.clone()));
        }
        // While the profile's home is away its line says why nothing is read.
        let unread = self
            .sign_in_unread
            .as_ref()
            .filter(|_| !self.home_is_away());
        if let Some(note) = self.sign_in_note.as_ref().or(unread) {
            column = column.child(inline_error(selection::text(self, note, cx)));
        }
        column = column.children(self.error_in(Form::Token, cx));
        if sign_in.is_some_and(|s| s.state == SignInState::Pending) {
            return column;
        }
        if let Some(words) = &self.replacing_token {
            return column.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s6))
                    .child(
                        div()
                            .text_color(c.text)
                            .child("The profile already has a GitHub credential. Sign in anyway?"),
                    )
                    .child(meta(words.clone()))
                    .child(
                        actions()
                            .child(
                                ui::button(
                                    "access-github-token-replace",
                                    "Sign in anyway",
                                    Button::Danger,
                                )
                                .on_click(cx.listener(|view, _, _, cx| view.sign_in(true, cx))),
                            )
                            .child(
                                ui::button("access-github-token-keep", "Cancel", Button::Secondary)
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.replacing_token = None;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }
        if let Some(form) = &self.token_form {
            let autofilled = form.value.read(cx).is_autofilled();
            let unread = !self.editable();
            let guidance = read
                .identity
                .as_ref()
                .map(token_guidance_rows)
                .filter(|rows| !rows.is_empty());
            return column
                .child(form.value.clone())
                .children(autofilled.then(|| {
                    meta("Token filled from clipboard. Choose Save to store it, or paste another to replace it.")
                }))
                .child(meta(
                    "Create a personal access token on GitHub, then paste it here. Returning to this window fills an empty, focused field if a ghp_ or github_pat_ token is on your clipboard. Save sends the token to Core and replaces any stored token. It is never shown again.",
                ))
                .children(guidance.map(|rows| self.token_guidance_card(&rows, cx)))
                .child(
                    actions()
                        .child(
                            ui::button_if(
                                !self.sending,
                                "access-github-token-save",
                                "Save",
                                Button::Primary,
                            )
                            .when(unread && !self.sending, |el| el.opacity(c.off_dim))
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.save_token(window, cx)
                            })),
                        )
                        .child(
                            ui::icon_label_button(
                                "access-github-token-create",
                                "arrow-up-right",
                                "Create token on GitHub",
                                Button::Secondary,
                            )
                            .debug_selector(|| "access-github-token-create".into())
                            .when(unread || self.sending, |el| el.opacity(c.off_dim))
                            .on_click(cx.listener(|view, _, window, cx| {
                                if let Some(form) = &view.token_form {
                                    let focus = form.value.read(cx).focus.clone();
                                    window.focus(&focus, cx);
                                }
                                cx.open_url(CREATE_TOKEN_URL);
                            })),
                        )
                        .child(
                            ui::button("access-github-token-cancel", "Cancel", Button::Secondary)
                                .when(unread || self.sending, |el| el.opacity(c.off_dim))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.close_forms(window, cx)
                                })),
                        ),
                )
                .children(unread.then(|| meta(UNREAD)));
        }
        if self.removing_token.is_some() {
            return column.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s6))
                    .child(div().text_color(c.text).child("Remove your GitHub token?"))
                    .child(meta(
                        "Agents acting as you are refused on GitHub until another is stored.",
                    ))
                    .child(
                        actions()
                            .child(
                                ui::button(
                                    "access-github-token-remove-confirm",
                                    "Remove",
                                    Button::Danger,
                                )
                                .on_click(cx.listener(|view, _, _, cx| view.remove_token(cx))),
                            )
                            .child(
                                ui::button(
                                    "access-github-token-remove-keep",
                                    "Keep",
                                    Button::Secondary,
                                )
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.removing_token = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            );
        }
        // Pasting a token, signing in, or removing the one stored are offered
        // only where what is stored was read.
        if read.identity.is_none() {
            return column;
        }
        let mut buttons = actions().child(
            ui::button_if(
                !self.sending,
                "access-github-token-paste",
                "Paste a token",
                Button::Primary,
            )
            .debug_selector(|| "access-github-token-paste".into())
            .on_click(cx.listener(|view, _, window, cx| view.open_token(window, cx))),
        );
        if offers_sign_in(read.identity.as_ref(), self.sign_in_off.as_deref()) {
            let label = if stored || sign_in.is_some() {
                "Sign in again"
            } else {
                "Sign in with GitHub"
            };
            buttons = buttons.child(
                ui::icon_label_button_if(
                    !self.sending,
                    "access-github-sign-in",
                    "user",
                    label,
                    Button::Secondary,
                )
                .debug_selector(|| "access-github-sign-in".into())
                .on_click(cx.listener(|view, _, _, cx| view.sign_in(false, cx))),
            );
        }
        if stored_at(read.identity.as_ref()).is_some() {
            buttons = buttons.child(
                ui::button("access-github-token-remove", "Remove", Button::Quiet)
                    .when(self.sending, |el| el.opacity(c.off_dim))
                    .on_click(cx.listener(|view, _, _, cx| view.ask_remove_token(cx))),
            );
        }
        column.child(buttons)
    }

    fn token_guidance_card(&self, rows: &[TokenGuidance], cx: &Context<Self>) -> Div {
        let (t, c) = (tokens(), colors());
        let mut lines = card();
        for (index, item) in rows.iter().enumerate() {
            let mut body = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(t.space.s2))
                .child(div().text_color(c.text).child(item.heading.clone()));
            if let Some(detail) = &item.detail {
                body = body.child(ui::text(
                    ui::mono_with(selection::text(self, detail, cx)).text_color(c.text_2),
                    &t.text.meta,
                ));
            }
            if let Some(note) = &item.note {
                body = body.child(meta(note.clone()));
            }
            lines = lines.child(row(index == 0).child(body));
        }
        section("TOKEN PERMISSIONS FROM CORE", None, lines)
    }
}

/// The lines a sign-in adds under the account's row.
fn sign_in_lines(view: &GitHub, cx: &Context<GitHub>, sign_in: &SignIn, mut lines: Div) -> Div {
    let (t, c) = (tokens(), colors());
    match sign_in.state {
        SignInState::Pending => {
            if !sign_in.affected_agents.is_empty() {
                lines = lines.child(row(true).child(meta("Once you sign in:")).children(
                    sign_in.affected_agents.iter().map(|agent| {
                        meta(format!("{} acts as {}", agent.name, acting(&agent.after)))
                    }),
                ));
            }
            let code = sign_in.user_code.clone().unwrap_or_default();
            // The first line, unless the agents it changes come first.
            let mut code_row = row(sign_in.affected_agents.is_empty())
                .child(ui::icon("lock", t.size.icon, c.muted))
                .child(ui::text(
                    ui::mono_with(selection::text(view, &code, cx)).text_color(c.text),
                    &t.text.empty_title,
                ))
                .child(
                    ui::icon_label_button(
                        "access-github-code-copy",
                        "copy",
                        "Copy code",
                        Button::Quiet,
                    )
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(code.clone()))
                    }),
                );
            if let Some(url) = sign_in.verification_uri().map(str::to_owned) {
                code_row = code_row.child(
                    ui::icon_label_button(
                        "access-github-code-open",
                        "arrow-up-right",
                        "Open GitHub",
                        Button::Primary,
                    )
                    .on_click(move |_, _, cx| cx.open_url(&url)),
                );
            }
            lines = lines.child(code_row).child(row(false).child(meta(
                match clock(sign_in.expires_at.as_deref()) {
                    Some(until) => format!(
                        "Enter the code on GitHub before {until}. This updates once GitHub answers."
                    ),
                    None => "Enter the code on GitHub. This updates once GitHub answers.".into(),
                },
            )));
        }
        SignInState::Connected => {
            if let Some(account) = &sign_in.account {
                let scopes = if account.scopes.is_empty() {
                    String::new()
                } else {
                    format!(" · {}", account.scopes.join(", "))
                };
                lines = lines.child(
                    row(true)
                        .child(ui::icon("circle-check", t.size.icon, c.ok))
                        .child(format!("Signed in here as {}{scopes}", account.login)),
                );
            }
        }
        SignInState::Unknown
        | SignInState::Refused
        | SignInState::Expired
        | SignInState::Failed => {
            lines = lines.child(
                row(true)
                    .text_color(c.attention_text)
                    .child(ui::icon("triangle-alert", t.size.icon, c.attention_text))
                    .child(div().flex_1().min_w_0().child(selection::text(
                        view,
                        &sign_in_outcome_words(sign_in),
                        cx,
                    ))),
            );
        }
    }
    lines
}

/// What a non-pending, non-connected sign-in reports. Unknown states never
/// claim nothing was saved, even when a problem is attached.
pub(super) fn sign_in_outcome_words(sign_in: &SignIn) -> String {
    match sign_in.state {
        SignInState::Unknown => {
            "The sign-in returned a state this version doesn't know. Check above whether your GitHub token was stored."
                .into()
        }
        SignInState::Refused | SignInState::Expired | SignInState::Failed => sign_in
            .problem
            .as_ref()
            .and_then(problem_words)
            .unwrap_or_else(|| "The sign-in didn't finish. Nothing was saved.".into()),
        SignInState::Pending | SignInState::Connected => String::new(),
    }
}

/// Identity and the latest setup can report the same failure. Keep one
/// warning on the App card and leave distinct setup guidance in place.
pub(super) fn app_messages(read: &Read) -> (Option<String>, Option<String>) {
    let identity = read.identity.as_ref().and_then(|i| i.problem.as_ref());
    let warning = identity.and_then(problem_words);
    let Some(setup) = &read.setup else {
        return (warning, None);
    };
    let problem = setup.problem.as_ref().and_then(problem_words);
    let note = match setup.state {
        SetupState::Expired => {
            Some(problem.unwrap_or_else(|| "The last setup ran out of time. Start again.".into()))
        }
        SetupState::Failed => {
            Some(problem.unwrap_or_else(|| "The last setup failed. Start again.".into()))
        }
        SetupState::Cancelled => Some("The last setup was cancelled.".into()),
        state if under_way(state) => problem,
        _ => None,
    };
    if warning == note {
        return (warning, None);
    }
    // A failed replacement may describe a different App.
    if setup.source == Source::Configured
        && setup.state == SetupState::Failed
        && identity.is_some_and(|p| p.code == "verification_failed")
        && setup
            .problem
            .as_ref()
            .is_some_and(|p| p.code == "verification_failed")
    {
        if warning.as_deref() == Some(VERIFICATION_FAILED) {
            return (note, None);
        }
        if note.as_deref() == Some(VERIFICATION_FAILED) {
            return (warning, None);
        }
    }
    (warning, note)
}

/// What the App asks GitHub for, or was granted, each with why.
fn permissions(permissions: &[Permission], granted: bool) -> Div {
    let (t, c) = (tokens(), colors());
    let mut lines = card();
    for (index, permission) in permissions.iter().enumerate() {
        let level = if granted {
            permission.granted_level.clone()
        } else {
            permission.requested_level.clone()
        };
        let (level, tone) = match level.as_deref() {
            Some("write") => ("write".to_owned(), Tone::Tag),
            Some(level) => (level.to_owned(), Tone::Plain),
            None => ("off".to_owned(), Tone::Quiet),
        };
        lines = lines.child(
            row(index == 0)
                .child(
                    div()
                        .w(px(t.size.access_label - t.space.s20))
                        .flex_shrink_0()
                        .text_color(c.text)
                        .child(permission_label(&permission.name)),
                )
                .child(ui::tag(level, tone))
                .child(div().flex_1().min_w_0().child(meta(permission.why.clone()))),
        );
    }
    lines
}

/// The App's installations, with Confirm on each while one is to be
/// confirmed (`confirming` says whether a change is being sent).
fn installations(setup: &Setup, confirming: Option<bool>, cx: &mut Context<GitHub>) -> Vec<Div> {
    let (t, c) = (tokens(), colors());
    let Some(installations) = setup.installations.as_deref() else {
        return if confirming.is_some() {
            vec![section(
                "INSTALLATIONS",
                None,
                card().child(row(true).child(meta(
                    "The App's installations couldn't be read, so confirmation is unavailable.",
                ))),
            )]
        } else {
            Vec::new()
        };
    };
    if installations.is_empty() {
        return if confirming.is_some() {
            vec![section(
                "INSTALLATIONS",
                None,
                card().child(row(true).child(meta(
                    "No installations were returned, so confirmation is unavailable.",
                ))),
            )]
        } else {
            Vec::new()
        };
    }
    let revision = setup.preview.as_ref().map(|preview| preview.revision);
    let mut lines = card();
    for (index, installation) in installations.iter().enumerate() {
        let shown = installation
            .repositories
            .iter()
            .take(4)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let more = installation.truncated
            || installation
                .repository_count
                .is_some_and(|count| count as usize > installation.repositories.len().min(4));
        // Only the installation details wrap. Keep the actions at the right edge.
        let details = div()
            .flex()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex_wrap()
            .items_center()
            .gap(px(t.space.s10))
            .child(ui::icon(
                if installation.account_type.as_deref() == Some("organization") {
                    "building-2"
                } else {
                    "user"
                },
                t.size.icon,
                c.muted,
            ))
            .child(div().text_color(c.text).child(installation.account.clone()))
            .child(meta(covers(installation)))
            .when(installation.suspended, |el| {
                el.child(ui::tag("Suspended", Tone::Attention))
            })
            .when(installation.selected && confirming.is_none(), |el| {
                el.child(ui::tag("Verified", Tone::Done))
            })
            .child(div().flex_1())
            .when(!shown.is_empty(), |el| {
                el.child(meta(if more {
                    format!("{shown}, …")
                } else {
                    shown.clone()
                }))
            });
        let mut line = row(index == 0)
            .flex_nowrap()
            .debug_selector(move || format!("github-installation-{index}"))
            .child(details);
        if let Some(url) = installation
            .configure_url
            .clone()
            .filter(|url| agent_interface_roster::profiles::github_setup::github_page(url))
        {
            line = line.child(
                ui::icon_button(
                    SharedString::from(format!("access-github-configure-{index}")),
                    "settings",
                )
                .debug_selector(move || format!("github-settings-{index}"))
                .on_click(move |_, _, cx| cx.open_url(&url)),
            );
        }
        if let (Some(busy), Some(revision)) = (confirming, revision)
            && !installation.suspended
            && !installation.reference.is_empty()
        {
            let (id, reference) = (setup.id.clone(), installation.reference.clone());
            let button = ui::button_if(
                !busy,
                SharedString::from(format!("access-github-confirm-{index}")),
                "Confirm",
                Button::Primary,
            )
            .on_click(cx.listener(move |view, _, _, cx| {
                view.confirm(id.clone(), reference.clone(), revision, cx)
            }));
            line = line.child(button);
        }
        lines = lines.child(line);
    }
    let mut parts = vec![section("INSTALLATIONS", None, lines)];
    if !setup.repository_checks.is_empty() {
        let mut checks = card();
        for (index, check) in setup.repository_checks.iter().enumerate() {
            use agent_interface_roster::profiles::github_setup::Covered;
            let (tag, tone) = match check.covered {
                Covered::Covered => ("Reached", Tone::Done),
                Covered::Uncovered => ("Not reached", Tone::Attention),
                Covered::Unknown => ("Couldn't check", Tone::Quiet),
            };
            checks = checks.child(
                row(index == 0)
                    .child(ui::icon("git-branch", t.size.icon, c.muted))
                    .child(ui::text(
                        ui::mono(check.repo.clone()).text_color(c.text),
                        &t.text.status,
                    ))
                    .child(ui::tag(tag, tone))
                    .child(div().flex_1())
                    .children(
                        check
                            .problem
                            .as_ref()
                            .and_then(problem_words)
                            .or_else(|| {
                                check
                                    .installation_account
                                    .as_ref()
                                    .map(|account| format!("through {account}"))
                            })
                            .map(meta),
                    ),
            );
        }
        parts.push(section("REPOSITORIES CHECKED", None, checks));
    }
    if setup.state == SetupState::Connected
        && let Some(installation) = installations
            .iter()
            .find(|installation| installation.selected)
            .filter(|installation| !installation.permissions.is_empty())
    {
        parts.push(section(
            "GRANTED ON GITHUB",
            Some(installation.account.clone()),
            permissions(&installation.permissions, true),
        ));
    }
    parts
}

/// Each agent confirming would move: who it acts as before and after, and
/// the repositories the App won't, or couldn't be checked to, reach.
fn affected(agents: &[Affected]) -> Div {
    let (t, c) = (tokens(), colors());
    let mut lines = card();
    if agents.is_empty() {
        return lines.child(row(true).child(meta("No agent changes who it acts as.")));
    }
    for (index, agent) in agents.iter().enumerate() {
        let mut line = row(index == 0)
            .child(ui::icon("bot", t.size.icon, c.muted))
            .child(ui::text(
                ui::mono(agent.name.clone()).text_color(c.text),
                &t.text.status,
            ))
            .child(meta(acting(&agent.before)))
            .child(ui::icon("arrow-right", t.size.icon - 2.0, c.muted))
            .child(div().text_color(c.text).child(acting(&agent.after)));
        if !agent.uncovered_repositories.is_empty() {
            line = line.child(
                ui::text(div().w_full().text_color(c.attention_text), &t.text.meta).child(format!(
                    "Granted here but not reached on GitHub: {}",
                    agent.uncovered_repositories.join(", ")
                )),
            );
        }
        if !agent.unknown_repositories.is_empty() {
            line = line.child(div().w_full().child(meta(format!(
                "Couldn't check: {}",
                agent.unknown_repositories.join(", ")
            ))));
        }
        lines = lines.child(line);
    }
    lines
}
