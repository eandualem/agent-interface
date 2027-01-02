//! Signing in to a CLI's account from the Usage view, over the Accounts
//! tab: the owner picks the CLI, then finishes on the provider's own page
//! in their browser. Core names a new account, and it is renamed in Usage.
//! What the dialog asks for comes from Core's sign-in alone (its next action, state and error),
//! never from which CLI it is, so every CLI Core can sign in to works the
//! same way.
//!
//! A code the provider's page shows is brought back only where Core asks
//! for one (`paste_into_app`): typed or pasted explicitly for another machine.
//! For local sign-in it can also be picked up from a clipboard change
//! since the step showed, the clipboard read only while this dialog's
//! window is the active one and only text shaped like the code Core hints
//! at offered, and sent only once the owner confirms it.
use super::super::selection;
use super::words;
use crate::desktop::components::Scrolling as _;
use crate::desktop::{
    components::{self as ui, Button},
    design::{colors, tokens},
    giving_up::{self, Cancel, Held, Reply},
    name::{NameEvent, NameField},
};
use agent_interface_roster::profiles::{
    Connection, Error,
    runtime_accounts::{
        Account, AgentAccount, AgentSignIn, CodeFormat, Failure, Install, NextAction, Outcome,
        Plan, Pool, SignIn, SignInState, Snapshot, Start, Surface,
    },
};
use futures::{FutureExt as _, channel::oneshot, future::Shared};
use gpui::{
    AnyWindowHandle, Context, Entity, EventEmitter, SharedString, Subscription, Task, Window, div,
    prelude::*, px,
};
use std::{cell::Cell, collections::BTreeMap, rc::Rc, time::Duration};

mod plan;
#[cfg(all(test, not(feature = "skip-views-tests")))]
mod tests;

/// How often a sign-in under way is read again.
const EVERY: Duration = Duration::from_secs(1);

/// How the dialog ended.
pub(super) enum Ended {
    /// Signed in to the account, when Core named it. The dialog stays open
    /// to show the result or, for a new Usage account, ask who uses it.
    SignedIn { account: Option<String> },
    /// Closed or cancelled, with nothing kept.
    Closed,
    /// Closed after a new account's sign-in: make it the default, or pin
    /// these agents, by registration, to it.
    Apply {
        runtime: String,
        account: String,
        make_default: bool,
        agents: Vec<String>,
    },
}

pub(super) struct FieldClosed(pub gpui::FocusHandle);

/// The machine the owner picked, or asked to install a CLI on, before the
/// sign-in starts: the pane reads it and gives its accounts back.
pub(super) struct Picked(pub String);

/// The machine the dialog asked Core to change, and the revision its accounts
/// will show that from, once Core says it. Told at the ask, as the dialog may
/// be closed or on another machine when the answer comes.
pub(super) struct Awaited(pub String, pub Shared<oneshot::Receiver<u64>>);

impl EventEmitter<Ended> for Dialog {}
impl EventEmitter<Awaited> for Dialog {}
impl EventEmitter<FieldClosed> for Dialog {}
impl EventEmitter<Picked> for Dialog {}

/// A CLI the dialog offers, as the snapshot shows it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Choice {
    pub(super) runtime: String,
    /// Its accounts' names.
    labels: Vec<String>,
    /// Why it can't be signed in to here, when it can't.
    pub(super) unavailable: Option<String>,
    /// Installing it there, where it is missing and Core can.
    install: Option<Installing>,
    /// Whether its sign-in can ask which of the account's plans to use.
    choose_plan: bool,
}

/// Where installing a CLI on the picked machine stands.
#[derive(Clone, Debug, PartialEq)]
enum Installing {
    /// It can be asked for.
    Offered,
    /// Under way.
    Running,
    /// It failed and can be asked for again: Core's reason, and what its
    /// installer wrote last.
    Failed {
        reason: Option<String>,
        detail: Option<String>,
    },
}

/// One ask to install a CLI, as long as no read shows what became of it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Asked {
    /// Which one: a late answer to an earlier ask says nothing of this one.
    ask: u64,
    /// The revision read when it was asked for.
    from: u64,
    /// The revision that shows it, once Core has said it.
    shown_from: Option<u64>,
}

/// Why an ask to install a CLI wasn't taken, or may not have been.
#[derive(Debug)]
struct Refused {
    why: String,
    /// The revision read when it was asked for, where the answer was lost: a
    /// later one tells what became of it.
    lost_from: Option<u64>,
}

impl Refused {
    /// Whether a read of `revision`, where the CLI stands at `now`, leaves it
    /// to be said. One that shows no try has moved on for something else.
    fn stands(&self, revision: u64, now: Option<&Installing>) -> bool {
        now == Some(&Installing::Offered) || self.lost_from.is_none_or(|from| revision <= from)
    }
}

#[derive(Debug, PartialEq)]
enum Stage {
    /// Choosing the machine and the CLI.
    Choose,
    /// The sign-in is being asked for, or could not be.
    Starting,
    /// An agent's sign-in is on a login other agents share: the owner
    /// goes on knowing who.
    Shared(AgentAccount),
    /// A sign-in Core holds, as last read.
    Running(SignIn),
    /// A new account is signed in: who uses it.
    Users(Users),
}

/// Who uses a new account, as a read after the sign-in shows it.
#[derive(Debug, PartialEq)]
struct Users {
    runtime: String,
    account: String,
    use_: Use,
    /// Registrations ticked.
    chosen: Vec<String>,
    /// The account as read since it signed in; until then nothing is
    /// offered but closing.
    seen: Option<Seen>,
}

/// What a new account is given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Use {
    /// Nothing changes: the default stays the one it was.
    Keep,
    /// It becomes the default: agents following the default move from their next
    /// start.
    Default,
    /// Only the agents chosen are pinned to it.
    Only,
}

/// A new account as the snapshot read after its sign-in shows it.
#[derive(Debug, PartialEq)]
struct Seen {
    /// It is its CLI's default, as the first account is.
    default: bool,
    /// The default's name, when another account is.
    prior: Option<String>,
}

/// What became of a sign-in Core began for another account than the one
/// shown.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stray {
    /// Core confirmed cancelling it.
    Cancelled,
    /// Core didn't confirm cancelling it, or didn't say where it began: it
    /// may run until it expires.
    Left,
}

/// An agent on the machine that can be pinned to a new account.
#[derive(Clone, Debug, PartialEq)]
struct Agent {
    registration_id: String,
    name: String,
}

/// The machine a sign-in keeps its login on, for every call it makes.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Place {
    /// Its ID.
    pub(super) machine: String,
    /// Its name as the person knows it.
    pub(super) name: String,
    /// Whether it is the machine the app runs on.
    pub(super) local: bool,
}

/// A machine the dialog lists, as the pane last read the profile's.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Spot {
    pub(super) place: Place,
    pub(super) unavailable: bool,
}

/// The Add an account and Finish in your browser dialog.
pub(super) struct Dialog {
    pub(super) selection: std::cell::RefCell<selection::Selection>,
    /// The device code copied, or left alone for the page's address.
    copied: Option<String>,
    /// The page's address, while it is what was copied last.
    copied_page: Option<String>,
    connection: Connection,
    /// Where the login is kept: picked first, never changed once the
    /// sign-in starts.
    place: Place,
    /// The profile's machines, the one the app runs on first.
    machines: Vec<Spot>,
    /// Whether the CLIs shown are the picked machine's.
    read: bool,
    /// The picked machine's agents of the CLI signed in to, for Who uses
    /// it.
    agents: Vec<Agent>,
    /// Whether the CLI signed in to can pin an agent to an account.
    pins: bool,
    /// The window it shows in: the clipboard is looked at only while that
    /// window is the active one.
    window: AnyWindowHandle,
    /// Whether the Usage view is shown: while it isn't, nothing is taken
    /// from the clipboard and no page opens.
    visible: Rc<Cell<bool>>,
    choices: Vec<Choice>,
    /// The CLIs asked to be installed on the picked machine that no read shows
    /// yet.
    installs: BTreeMap<String, Asked>,
    /// How many times installing was asked for, to tell the asks apart.
    asks: u64,
    /// Why Core didn't take the last ask to install a CLI, until a read shows
    /// that installing it stands elsewhere.
    refused: BTreeMap<String, Refused>,
    /// The revision of the picked machine's accounts as last taken.
    revision: u64,
    /// The CLI last asked to be installed: chosen once it is there, unless
    /// the owner chose or went on with another.
    wanted: Option<String>,
    /// The CLI chosen.
    pub(super) runtime: Option<String>,
    /// Opened from one CLI, whose list is not shown.
    pub(super) scoped: bool,
    /// On a page of its own, over nothing: as before a first agent.
    pub(super) alone: bool,
    /// The first-run guide's keyboard and scroll, also while this child draws.
    pub(super) stops: Option<ui::Stops>,
    /// Brings a code picked up, with the button that sends it, into sight on
    /// the page it stands alone on, which the handle scrolls.
    pub(super) sight: Option<(ui::Reveal, gpui::ScrollHandle)>,
    /// Signing in to a kept account again, by account ID, rather than adding one.
    renewal_account: Option<String>,
    /// The agent signed in from its pane, by name: Core picks its account,
    /// and its sign-in is followed as a new one's is.
    agent: Option<String>,
    /// The agent's confirmed registration, for pane sign-ins.
    registration_id: Option<String>,
    /// The names of the chosen CLI's accounts on the target machine, by ID,
    /// as the pane last read them: none until it has.
    labels: Vec<(String, String)>,
    /// The account's name: the one signed in to again, or a new one's as
    /// Core named it, once a read has it.
    name: String,
    stage: Stage,
    /// A start, code or cancel is under way.
    busy: bool,
    /// The sign-in is being read again.
    reading: bool,
    /// Moved on by each code sent and each cancel, so an answer asked
    /// for before one is not applied after it.
    generation: u64,
    /// Core no longer knows the sign-in: it is over.
    gone: bool,
    /// Adopted from an already-running renewal: explicit close cancels it,
    /// but dropping the dialog leaves it alone.
    adopted: bool,
    /// The owner asked to cancel.
    cancelling: bool,
    /// They asked before Core had said which sign-in it began: it is
    /// cancelled as soon as it has.
    leaving: bool,
    /// The answer to the last start, until Core has given it.
    asked: Option<Reply>,
    /// A cancel Core did not confirm: closing again leaves the sign-in.
    unconfirmed: bool,
    /// Whether a start whose answer was lost began isn't known.
    unsure: bool,
    /// Core began an agent's sign-in for another account or other agents:
    /// it is not followed, and no other is started from this dialog.
    stray: Option<Stray>,
    /// A code was sent and Core's answer was lost: no other is taken until
    /// a read says Core still wants one.
    unanswered: bool,
    /// Core said the sign-in already completed: its challenge is over while
    /// its outcome is read, and closing leaves it.
    finished: bool,
    /// The pane can't send changes now: nothing new starts.
    pub(super) held: bool,
    /// The last read of the sign-in failed.
    unreachable: bool,
    /// What went wrong, in the person's words.
    note: Option<String>,
    /// The sign-in the last start was refused for, by ID, when Core lists it:
    /// the owner can end that one, and no later one.
    other: Option<String>,
    /// The clipboard's text when the paste step was first shown, and at
    /// each change since: only a change is picked up.
    clipboard: Option<Option<String>>,
    /// A code picked up from the clipboard, waiting for the owner.
    picked: Option<String>,
    typing: Option<(Entity<NameField>, Subscription)>,
    /// Whether that field has the keyboard, as last drawn.
    typing_keyed: bool,
    /// A typed or confirmed clipboard code Core didn't take, to correct in the field.
    draft: Option<String>,
    /// The owner closed the code field: it opens again only on their asking.
    declined: bool,
    /// What had the keyboard as the dialog opened: a field that opens by
    /// itself takes it from nothing else.
    keys: Option<gpui::FocusHandle>,
    /// The page last opened in the browser.
    opened: Option<String>,
    /// The plan chosen, where Core asks for one.
    plan: plan::Choosing,
    _poll: Option<Task<()>>,
}

impl selection::Selectable for Dialog {
    fn selection(&self) -> &std::cell::RefCell<selection::Selection> {
        &self.selection
    }
}

impl Dialog {
    /// Add an account on `place`, one of `machines`: of `runtime` alone,
    /// or of a CLI the owner picks. `snapshot` is the place's, when read.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn add(
        connection: Connection,
        machines: Vec<Spot>,
        place: Place,
        visible: Rc<Cell<bool>>,
        snapshot: Option<(&Snapshot, bool)>,
        runtime: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let scoped = runtime.is_some();
        let mut dialog = Self::with(connection, place, visible, runtime, scoped, window, cx);
        dialog.machines = machines;
        if let Some((snapshot, writable)) = snapshot {
            dialog.sync(snapshot, writable, true, cx);
        }
        dialog
    }

    /// Sign in to `account` again, at once.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn renew(
        connection: Connection,
        machines: Vec<Spot>,
        place: Place,
        visible: Rc<Cell<bool>>,
        snapshot: Option<(&Snapshot, bool)>,
        account: &Account,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut dialog = Self::with(
            connection,
            place,
            visible,
            Some(account.runtime.clone()),
            true,
            window,
            cx,
        );
        dialog.machines = machines;
        if let Some((snapshot, writable)) = snapshot {
            dialog.sync(snapshot, writable, true, cx);
        }
        dialog.name = account.label.clone();
        if dialog.labels.is_empty() {
            dialog
                .labels
                .push((account.id.clone(), account.label.clone()));
        }
        dialog.renewal_account = Some(account.id.clone());
        dialog.start(
            Start::Renew {
                runtime: account.runtime.clone(),
                account_id: account.id.clone(),
            },
            cx,
        );
        dialog
    }

    /// Sign `agent` in from its pane, where it runs `runtime`: Core is
    /// asked first which account that is and who shares its login.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn for_agent(
        connection: Connection,
        machines: Vec<Spot>,
        place: Place,
        visible: Rc<Cell<bool>>,
        snapshot: Option<(&Snapshot, bool)>,
        agent: String,
        runtime: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut dialog = Self::with(connection, place, visible, Some(runtime), true, window, cx);
        dialog.machines = machines;
        dialog.agent = Some(agent);
        if let Some((snapshot, writable)) = snapshot {
            dialog.sync(snapshot, writable, true, cx);
        }
        dialog.read_agent(cx);
        dialog
    }

    /// Ask Core which account the agent would sign in to now, and who
    /// shares it: when the dialog opens, and again when the owner goes on,
    /// since stopping an agent can move it to the account it is pinned to
    /// next. Nothing is started unless the answer is the one shown.
    fn read_agent(&mut self, cx: &mut Context<Self>) {
        let Some(agent) = self.agent.clone().filter(|_| !self.busy) else {
            return;
        };
        // What the owner saw and went on from; none when first opened.
        let shown = match std::mem::replace(&mut self.stage, Stage::Starting) {
            Stage::Shared(account) => Some(account),
            _ => None,
        };
        self.busy = true;
        self.adopted = false;
        self.note = None;
        self.unsure = false;
        // No account is confirmed until Core answers.
        self.name.clear();
        let connection = self.connection.clone();
        let read = cx
            .background_executor()
            .spawn(async move { connection.agent_account(&agent) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |dialog, cx| {
                dialog.busy = false;
                match read {
                    Ok(account) => dialog.confirm_agent(account, shown, cx),
                    Err(failure) => {
                        dialog.note = Some(words::agent_refusal(
                            failure,
                            true,
                            &dialog.place.name,
                            dialog.place.local,
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Take what Core says of the agent's account. It starts only when the
    /// owner already went on from this very answer, or when nobody shares
    /// the login; anything else is shown first.
    fn confirm_agent(
        &mut self,
        account: AgentAccount,
        shown: Option<AgentAccount>,
        cx: &mut Context<Self>,
    ) {
        let (Some(agent), Some(runtime)) = (self.agent.as_deref(), self.runtime.clone()) else {
            return;
        };
        if account.agent != agent
            || account.machine != self.place.machine
            || account.runtime != runtime
            || account.registration_id.trim().is_empty()
            || self
                .registration_id
                .as_deref()
                .is_some_and(|expected| expected != account.registration_id)
        {
            self.note = Some("Couldn't confirm this sign-in on the selected machine.".into());
            return;
        }
        self.registration_id = Some(account.registration_id.clone());
        self.name = self.agent_account_name(&runtime, account.account_id.as_deref());
        self.renewal_account = account.account_id.clone();
        let agreed = match &shown {
            Some(shown) => same_target(shown, &account),
            None => account.other_agents.is_empty(),
        };
        if agreed {
            self.start_agent(account, cx);
        } else {
            if shown.is_some_and(|shown| !same_target(&shown, &account)) {
                self.note = Some(words::AGENT_TARGET_MOVED.into());
            }
            self.stage = Stage::Shared(account);
        }
    }

    /// What the account an agent signs in to is called before the sign-in
    /// runs: its name once the pane has read it, or a friendly fallback.
    fn agent_account_name(&self, runtime: &str, account: Option<&str>) -> String {
        let cli = words::runtime_label(runtime);
        match account {
            // Core names a first account; until a read has it, it is the
            // new one.
            None => format!("The new {cli} account"),
            Some(id) => self
                .label_for(id)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("This agent\u{2019}s {cli} account")),
        }
    }

    /// Ask Core to sign the agent in to `confirmed`, the account the owner
    /// went on from. Never asked twice: a lost answer leaves whether it
    /// started unknown. Core picks the account by the agent's name, so its
    /// answer is followed only when it is for the account and agents shown;
    /// any other is cancelled, and the dialog says whether that held.
    fn start_agent(&mut self, confirmed: AgentAccount, cx: &mut Context<Self>) {
        let Some(agent) = self.agent.clone().filter(|_| !self.busy) else {
            return;
        };
        let connection = self.connection.clone();
        let choose_plan = confirmed.can_choose_plan();
        self.busy = true;
        self.adopted = false;
        self.note = None;
        self.unsure = false;
        self.stage = Stage::Starting;
        let reply = Reply::asked();
        self.asked = Some(reply.clone());
        let answered = reply.clone();
        let started = cx.background_executor().spawn(async move {
            let started = match connection.start_agent_sign_in(&agent, choose_plan) {
                Ok(started) => started,
                Err(failure) => {
                    answered.answered(None);
                    return Err(failure);
                }
            };
            if answers(&started, &confirmed) {
                let action = started.sign_in;
                let ours = action.state == SignInState::Waiting;
                answered
                    .answered(ours.then(|| cancel(&connection, &confirmed.machine, &action.id)));
                return Ok::<_, Failure>(Ok(action));
            }
            // One begun for another account is not left to run unseen. It
            // is cancelled where Core says it began, which may not be the
            // machine confirmed; one that doesn't say where is left.
            let action = &started.sign_in;
            let cancelled = match action.machine.as_deref().map(str::trim) {
                Some(machine) if !machine.is_empty() && !action.id.trim().is_empty() => connection
                    .cancel_account_sign_in(machine, &action.id)
                    .is_ok(),
                _ => false,
            };
            answered.answered(None);
            Ok(Err(if cancelled {
                Stray::Cancelled
            } else {
                Stray::Left
            }))
        });
        cx.spawn(async move |this, cx| {
            let started: Result<_, Failure> = started.await;
            // Given up with the dialog: whoever did had it cancelled.
            if !reply.take() {
                return;
            }
            let _ = this.update(cx, |dialog, cx| {
                dialog.busy = false;
                match started {
                    Ok(Ok(action)) => dialog.take(action, cx),
                    Ok(Err(stray)) => {
                        dialog.note = Some(
                            match stray {
                                Stray::Cancelled => words::AGENT_SIGN_IN_CANCELLED,
                                Stray::Left => words::AGENT_SIGN_IN_LEFT,
                            }
                            .into(),
                        );
                        dialog.stray = Some(stray);
                    }
                    Err(failure) => {
                        dialog.unsure = lost(&failure);
                        dialog.note = Some(words::agent_refusal(
                            failure,
                            false,
                            &dialog.place.name,
                            dialog.place.local,
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn with(
        connection: Connection,
        place: Place,
        visible: Rc<Cell<bool>>,
        runtime: Option<String>,
        scoped: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        giving_up::on_quit(cx, Self::give_up);
        Self {
            selection: Default::default(),
            copied: None,
            copied_page: None,
            connection,
            place,
            machines: Vec::new(),
            read: false,
            agents: Vec::new(),
            pins: false,
            window: window.window_handle(),
            visible,
            choices: Vec::new(),
            installs: BTreeMap::new(),
            asks: 0,
            refused: BTreeMap::new(),
            revision: 0,
            wanted: None,
            runtime,
            scoped,
            alone: false,
            stops: None,
            sight: None,
            renewal_account: None,
            agent: None,
            registration_id: None,
            labels: Vec::new(),
            name: String::new(),
            stage: Stage::Choose,
            busy: false,
            reading: false,
            generation: 0,
            gone: false,
            adopted: false,
            cancelling: false,
            leaving: false,
            asked: None,
            unconfirmed: false,
            finished: false,
            unanswered: false,
            unsure: false,
            stray: None,
            held: false,
            unreachable: false,
            note: None,
            other: None,
            clipboard: None,
            picked: None,
            typing: None,
            typing_keyed: false,
            draft: None,
            declined: false,
            keys: window.focused(cx),
            opened: None,
            plan: Default::default(),
            _poll: None,
        }
    }

    /// The machine the login is kept on, by ID.
    pub(super) fn machine(&self) -> &str {
        &self.place.machine
    }

    /// The sign-in Core holds, as last read.
    pub(super) fn action(&self) -> Option<&SignIn> {
        match &self.stage {
            Stage::Running(action) => Some(action),
            _ => None,
        }
    }

    fn choose(&mut self, runtime: String, cx: &mut Context<Self>) {
        if self.stage != Stage::Choose || self.busy {
            return;
        }
        // Said of the one chosen already, too.
        self.wanted = None;
        if self.runtime.as_ref() == Some(&runtime) {
            return;
        }
        self.runtime = Some(runtime);
        self.note = None;
        self.other = None;
        cx.notify();
    }

    /// Ask Core to install `runtime` on the picked machine. How it goes shows
    /// in the machine's accounts as the pane reads them, so closing the dialog
    /// stops nothing.
    fn install(&mut self, runtime: String, cx: &mut Context<Self>) {
        let asked = |choice: &Choice| {
            choice.runtime == runtime
                && matches!(
                    self.installing(choice),
                    Some(Installing::Offered | Installing::Failed { .. })
                )
        };
        if self.stage != Stage::Choose
            || self.held
            || !self.target_available()
            || !self.choices.iter().any(asked)
        {
            return;
        }
        self.asks += 1;
        let ask = self.asks;
        let asked = Asked {
            ask,
            from: self.revision,
            shown_from: None,
        };
        self.installs.insert(runtime.clone(), asked);
        self.refused.remove(&runtime);
        self.wanted = Some(runtime.clone());
        self.note = None;
        self.other = None;
        let (connection, machine) = (self.connection.clone(), self.place.machine.clone());
        let (promise, promised) = oneshot::channel();
        cx.emit(Awaited(machine.clone(), promised.shared()));
        let sent = cx.background_executor().spawn({
            let runtime = runtime.clone();
            async move {
                let sent = connection.install_cli(&machine, &runtime);
                if let Ok(revision) = &sent {
                    let _ = promise.send(*revision);
                }
                sent
            }
        });
        cx.spawn(async move |this, cx| {
            let sent = sent.await;
            let _ = this.update(cx, |dialog, cx| {
                dialog.install_answered(runtime, ask, sent, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Core's answer to the ask `ask` to install `runtime`. It counts only
    /// while that ask waits for it: once a read shows what became of it, the
    /// owner asks again or picks another machine, it says nothing new.
    fn install_answered(
        &mut self,
        runtime: String,
        ask: u64,
        answer: Result<u64, Failure>,
        cx: &mut Context<Self>,
    ) {
        let Some(asked) = self.installs.get_mut(&runtime).filter(|it| it.ask == ask) else {
            return;
        };
        match answer {
            Ok(revision) => asked.shown_from = Some(revision),
            Err(failure) => {
                let lost_from = lost(&failure).then_some(asked.from);
                self.installs.remove(&runtime);
                let why = self.refusal(failure);
                let refused = Refused { why, lost_from };
                // Lost, it may have begun: a later read says so then.
                if refused.stands(self.revision, install_of(&self.choices, &runtime)) {
                    self.refused.insert(runtime, refused);
                }
            }
        }
        cx.emit(Picked(self.machine().to_owned()));
        cx.notify();
    }

    /// Where installing `choice` stands, one just asked for included.
    fn installing(&self, choice: &Choice) -> Option<Installing> {
        if self.installs.contains_key(&choice.runtime) {
            return Some(Installing::Running);
        }
        if self.refused.contains_key(&choice.runtime) {
            return Some(Installing::Failed {
                reason: None,
                detail: None,
            });
        }
        choice.install.clone()
    }

    /// Why `choice` can't be signed in to now, when it can't.
    fn unavailable(&self, choice: &Choice) -> Option<String> {
        if self.installs.contains_key(&choice.runtime) {
            let on = words::on_machine(&self.place.name, self.here());
            return Some(words::installing(&choice.runtime, &on));
        }
        self.refused
            .get(&choice.runtime)
            .map(|refused| &refused.why)
            .or(choice.unavailable.as_ref())
            .cloned()
    }

    /// Pick the machine the login is kept on, before the sign-in starts.
    /// Its CLIs show once the pane has read it.
    fn pick(&mut self, machine: String, cx: &mut Context<Self>) {
        if self.busy || self.stage != Stage::Choose || self.place.machine == machine {
            return;
        }
        let Some(spot) = self
            .machines
            .iter()
            .find(|spot| spot.place.machine == machine)
        else {
            return;
        };
        self.place = spot.place.clone();
        self.read = false;
        self.held = false;
        self.choices.clear();
        self.installs.clear();
        self.refused.clear();
        self.wanted = None;
        if !self.scoped {
            self.runtime = None;
        }
        self.note = None;
        cx.emit(Picked(machine));
        cx.notify();
    }

    /// The profile's machines as the pane reads them again. The machine
    /// picked stays picked, listed or not.
    pub(super) fn machines(&mut self, mut spots: Vec<Spot>, cx: &mut Context<Self>) {
        match spots
            .iter()
            .find(|spot| spot.place.machine == self.place.machine)
        {
            // A sign-in under way keeps the name it started under.
            Some(spot) if self.stage == Stage::Choose => self.place = spot.place.clone(),
            Some(_) => {}
            None => spots.push(Spot {
                place: self.place.clone(),
                unavailable: true,
            }),
        }
        if spots != self.machines {
            let available = self.target_available();
            self.machines = spots;
            // A reconnect needs a new capability read before it can start a login.
            if !available && self.target_available() {
                self.held = true;
                cx.emit(Picked(self.machine().to_owned()));
            }
            cx.notify();
        }
    }

    /// Local sign-ins keep their existing clipboard and renewal behavior.
    fn here(&self) -> bool {
        self.place.local
    }

    /// Take the accounts as the pane now reads them: a CLI that can no
    /// longer be signed in to, or a pane that can't send changes, starts
    /// nothing new.
    pub(super) fn sync(
        &mut self,
        snapshot: &Snapshot,
        writable: bool,
        fresh: bool,
        cx: &mut Context<Self>,
    ) {
        if snapshot.machine != self.place.machine {
            return;
        }
        // A read already in flight before a refusal cannot lift its hold.
        if !fresh && self.held && !self.here() && self.stage == Stage::Choose {
            return;
        }
        self.held = !writable;
        if writable && matches!(self.stage, Stage::Users(_)) {
            self.note = None;
        }
        self.users(snapshot);
        self.sync_labels(snapshot);
        let now = choices(snapshot, &self.place.name, self.here());
        let before = std::mem::replace(&mut self.choices, now);
        self.revision = snapshot.revision;
        self.refused.retain(|runtime, refused| {
            let now = install_of(&self.choices, runtime);
            refused.stands(snapshot.revision, now) && install_of(&before, runtime) == now
        });
        // A scoped request stays on that CLI even if the new target lacks it.
        if !self.read && !self.scoped {
            self.runtime = self
                .choices
                .iter()
                .find(|choice| choice.unavailable.is_none())
                .map(|choice| choice.runtime.clone());
            self.sync_labels(snapshot);
        }
        self.read = true;
        // What was asked for is in this read, or a later one shows it. Before
        // Core's answer, that it stands elsewhere than when asked says it.
        self.installs.retain(|runtime, asked| {
            let now = install_of(&self.choices, runtime);
            now != Some(&Installing::Running)
                && match asked.shown_from {
                    Some(revision) => snapshot.revision < revision,
                    None => now == install_of(&before, runtime),
                }
        });
        if self.stage == Stage::Choose
            && !self.busy
            && !self.scoped
            && let Some(wanted) = self.wanted.clone()
            && self
                .choices
                .iter()
                .any(|choice| choice.runtime == wanted && choice.unavailable.is_none())
        {
            self.runtime = self.wanted.take();
            self.sync_labels(snapshot);
        }
        cx.notify();
    }

    /// Look up an account's label strictly within the dialog's `(machine, runtime)`.
    fn label_for(&self, id: &str) -> Option<&str> {
        self.labels
            .iter()
            .find(|(known, _)| known == id)
            .map(|(_, label)| label.as_str())
    }

    /// Take the names of the chosen CLI's accounts on this machine as the
    /// pane now reads them, and refresh any pre-start or result label.
    fn sync_labels(&mut self, snapshot: &Snapshot) {
        let Some(runtime) = self.runtime.clone() else {
            self.labels.clear();
            return;
        };
        self.labels = snapshot
            .runtimes
            .iter()
            .filter(|pool| pool.runtime == runtime)
            .flat_map(|pool| &pool.items)
            .map(|account| (account.id.clone(), account.label.clone()))
            .collect();
        if let Some(agent) = self.agent.as_deref() {
            if self.registration_id.is_none()
                && let Some(binding) = snapshot
                    .agents
                    .iter()
                    .find(|binding| binding.agent == agent && binding.runtime == runtime)
                && !binding.registration_id.trim().is_empty()
            {
                self.registration_id = Some(binding.registration_id.clone());
            }
            match &self.stage {
                Stage::Shared(account) => {
                    self.name = self.agent_account_name(&runtime, account.account_id.as_deref());
                }
                // Only one Core confirmed: none is, while it is being read.
                Stage::Starting if !self.name.is_empty() => {
                    self.name = self.agent_account_name(&runtime, self.renewal_account.as_deref());
                }
                _ => {}
            }
        }
        if let Stage::Running(action) = &self.stage
            && action.state == SignInState::SignedIn
            && !self.unconfirmed_result(action)
        {
            self.name = self
                .result_account_label(action.account_id.as_deref())
                .to_owned();
        }
    }

    /// The agents Who uses it offers: the picked machine's, of the CLI
    /// signed in to, where Core can pin them.
    fn users(&mut self, snapshot: &Snapshot) {
        let Some(runtime) = self.runtime.as_deref() else {
            return;
        };
        self.pins = snapshot
            .runtimes
            .iter()
            .any(|pool| pool.runtime == runtime && pool.capabilities.pin);
        self.agents = snapshot
            .agents
            .iter()
            .filter(|binding| binding.runtime == runtime)
            .map(|binding| Agent {
                registration_id: binding.registration_id.clone(),
                name: binding.agent.clone(),
            })
            .collect();
        // An agent no longer there can't be chosen, and the account is
        // known only once a read has it.
        if let Stage::Users(users) = &mut self.stage {
            let agents = &self.agents;
            users
                .chosen
                .retain(|id| agents.iter().any(|agent| agent.registration_id == *id));
            let pool = snapshot
                .runtimes
                .iter()
                .find(|pool| pool.runtime == runtime);
            if let Some(pool) = pool.filter(|pool| pool.items.iter().any(|a| a.id == users.account))
            {
                let label_in = |id: &str| {
                    pool.items
                        .iter()
                        .find(|account| account.id == id)
                        .map_or("another account", |account| account.label.as_str())
                };
                // Core named it: the dialog calls it that from here on.
                self.name = label_in(&users.account).to_owned();
                let default = pool.default_account_id.as_deref() == Some(users.account.as_str());
                users.seen = Some(Seen {
                    default,
                    prior: pool
                        .default_account_id
                        .as_deref()
                        .filter(|_| !default)
                        .map(|id| label_in(id).to_owned()),
                });
                // Being the default already, nothing else can be chosen.
                if default {
                    users.use_ = Use::Keep;
                }
            }
        }
    }

    /// The accounts shown are behind Core: nothing new starts until the
    /// next read says what holds. An in-progress challenge keeps its own poll
    /// and input unaffected.
    pub(super) fn hold(&mut self, cx: &mut Context<Self>) {
        if self.stage == Stage::Choose {
            self.held = true;
            cx.notify();
        }
    }

    /// Applying post-sign-in default/pins could not be sent because the
    /// machine's accounts are still updating or couldn't be read.
    pub(super) fn apply_waits(&mut self, cx: &mut Context<Self>) {
        self.note = Some(format!(
            "Accounts on {} are still updating. Try again in a moment, or close.",
            words::on_machine(&self.place.name, self.place.local)
        ));
        cx.notify();
    }

    /// The sign-in's deadline passed: its page and code are no longer
    /// offered until Core says where it stands.
    fn lapsed(&self) -> bool {
        self.action()
            .and_then(|action| action.expires_at.as_deref())
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
            .is_some_and(|at| at < chrono::Utc::now())
    }

    fn target_available(&self) -> bool {
        self.here()
            || self
                .machines
                .iter()
                .any(|spot| spot.place.machine == self.place.machine && !spot.unavailable)
    }

    fn runtime_supported(&self) -> bool {
        self.target_available()
            && self.runtime.as_ref().is_some_and(|runtime| {
                self.choices
                    .iter()
                    .any(|choice| choice.runtime == *runtime && choice.unavailable.is_none())
            })
    }

    fn supported(&self) -> bool {
        self.runtime_supported() && !self.held
    }

    /// Why nothing can be added as the dialog stands: the machine can't be
    /// asked, or the CLI it was opened for can't be signed in to there.
    /// With every CLI listed, each row says its own reason.
    fn blocked(&self) -> Option<String> {
        if !self.target_available() {
            return Some(format!(
                "Can't confirm sign-in support on {}. Check the machine and try again.",
                self.place.name
            ));
        }
        if !self.read {
            return None;
        }
        let none = |runtime| words::no_sign_in(runtime, &self.place.name, self.here());
        if !self.scoped {
            return self.choices.is_empty().then(|| none(None));
        }
        match self.scoped_choice() {
            Some(choice) => self.unavailable(choice),
            None => Some(none(self.runtime.as_deref())),
        }
    }

    /// The CLI the dialog was opened for, as the picked machine has it.
    fn scoped_choice(&self) -> Option<&Choice> {
        self.choices
            .iter()
            .find(|choice| self.scoped && Some(&choice.runtime) == self.runtime.as_ref())
    }

    fn can_continue(&self) -> bool {
        !self.busy && self.supported()
    }

    pub(super) fn continue_in_browser(&mut self, cx: &mut Context<Self>) {
        if self.stage != Stage::Choose || !self.can_continue() {
            return;
        }
        let Some(runtime) = self.runtime.clone() else {
            return;
        };
        // A CLI installed meanwhile is not what the owner went on with.
        self.wanted = None;
        // Core names it; until a read has that name, it is the new one.
        self.name = format!("The new {} account", words::runtime_label(&runtime));
        self.start(
            Start::New {
                runtime,
                surface: Surface::Usage,
            },
            cx,
        );
    }

    /// Ask Core for the sign-in. When Core may have begun one already, as
    /// after a lost reply, the one under way for the CLI is picked up
    /// instead of starting another.
    fn start(&mut self, start: Start, cx: &mut Context<Self>) {
        let (connection, machine) = (self.connection.clone(), self.place.machine.clone());
        let new = matches!(start, Start::New { .. });
        let remote = !self.here();
        let choose_plan = self
            .choices
            .iter()
            .any(|choice| Some(&choice.runtime) == self.runtime.as_ref() && choice.choose_plan);
        self.busy = true;
        self.adopted = false;
        self.note = None;
        self.other = None;
        self.unsure = false;
        self.stage = Stage::Starting;
        let reply = Reply::asked();
        self.asked = Some(reply.clone());
        let answered = reply.clone();
        let started = cx.background_executor().spawn(async move {
            let (result, recovered) =
                match connection.start_account_sign_in(&machine, &start, choose_plan) {
                    Err(failure) if maybe_started(&failure, &start) => {
                        (recover(&connection, &machine, &start).ok_or(failure), true)
                    }
                    started => (started, false),
                };
            let ours = result
                .as_ref()
                .ok()
                .filter(|action| can_abandon_start(&start, &machine, recovered, action));
            answered.answered(ours.map(|action| cancel(&connection, &machine, &action.id)));
            // Only Core's explicit refusal of a new remote start proves
            // nothing began. The same reason on an existing ID says
            // nothing about its outcome.
            let unsupported = remote
                && new
                && matches!(&result, Err(Failure::Refused(r))
                    if r.reason.as_deref() == Some("runtime_unsupported")
                        && r.status == 503 && r.code == "unavailable");
            // A summary can warn of a pending login, never identify ours.
            let pending = remote
                && !unsupported
                && result.as_ref().is_err_and(lost)
                && connection.account_sign_ins(&machine).is_ok_and(|active| {
                    active.iter().any(|entry| {
                        matches!(&start, Start::New { runtime, .. }
                        if entry.runtime == *runtime && !entry.state.ended())
                    })
                });
            let other = match (&start, &result) {
                (Start::New { runtime, .. }, Err(failure)) if under_way_elsewhere(failure) => {
                    connection
                        .account_sign_ins(&machine)
                        .ok()
                        .and_then(|active| {
                            active
                                .into_iter()
                                .find(|entry| entry.runtime == *runtime && !entry.state.ended())
                        })
                        .map(|entry| entry.id)
                }
                _ => None,
            };
            (result, recovered, unsupported, pending, other)
        });
        cx.spawn(async move |this, cx| {
            let (started, recovered, unsupported, pending, other) = started.await;
            // Given up with the dialog: whoever did had it cancelled.
            if !reply.take() {
                return;
            }
            let _ = this.update(cx, |dialog, cx| {
                dialog.busy = false;
                let leaving = std::mem::take(&mut dialog.leaving);
                match started {
                    // Its page never opens.
                    Ok(action) if leaving && dialog.matches_target(&action) => {
                        dialog.adopted = recovered;
                        dialog.stage = Stage::Running(action);
                        // It may have finished first: then this reads how.
                        dialog.follow(cx);
                        dialog.close(cx);
                    }
                    Err(failure) if leaving && !lost(&failure) => cx.emit(Ended::Closed),
                    Ok(action) => {
                        dialog.adopted = recovered;
                        dialog.take(action, cx);
                    }
                    Err(failure) if unsupported => {
                        dialog.stage = Stage::Choose;
                        dialog.held = true;
                        dialog.note = Some(dialog.refusal(failure));
                        cx.emit(Picked(dialog.machine().to_owned()));
                    }
                    Err(failure) => {
                        // A new account goes back to its choices; a renewal
                        // has none, and says why it could not start, or
                        // that whether it did isn't known.
                        dialog.unsure = lost(&failure);
                        if new && (dialog.here() || !dialog.unsure) {
                            dialog.stage = Stage::Choose;
                        }
                        if !dialog.here() && dialog.unsure {
                            // No returned ID ties an active summary to this new login.
                            // Recheck the target without adopting or replaying a start.
                            cx.emit(Picked(dialog.machine().to_owned()));
                        }
                        dialog.other = other;
                        dialog.note = Some(if new && under_way_elsewhere(&failure) {
                            words::sign_in_under_way(dialog.runtime.as_deref().unwrap_or_default())
                        } else if pending {
                            "A sign-in is already running on that machine. Check its accounts before trying again.".into()
                        } else if leaving {
                            format!(
                                "{} If a sign-in began, it ends when it expires.",
                                dialog.refusal(failure)
                            )
                        } else {
                            dialog.refusal(failure)
                        });
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// End the sign-in that kept this one from starting, then start this one.
    fn end_other(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.other.clone() else {
            return;
        };
        if self.stage != Stage::Choose || !self.can_continue() {
            return;
        }
        self.busy = true;
        let (connection, machine) = (self.connection.clone(), self.place.machine.clone());
        let ended = cx
            .background_executor()
            .spawn(async move { connection.cancel_account_sign_in(&machine, &id) });
        cx.spawn(async move |this, cx| {
            let ended = ended.await;
            let _ = this.update(cx, |dialog, cx| {
                dialog.busy = false;
                match ended {
                    Err(failure) if lost(&failure) => {
                        dialog.note = Some(dialog.refusal(failure));
                    }
                    // Cancelled, or over before: were it still under way, the
                    // start would say so again.
                    _ => {
                        // Also where the new one can't start just now.
                        dialog.other = None;
                        dialog.note = None;
                        dialog.continue_in_browser(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Surface Core's refusal message uniformly for local and remote machines.
    fn refusal(&self, failure: Failure) -> String {
        words::sign_in_refusal(failure, &self.place.name, self.place.local)
    }

    /// Drop ephemeral challenge copies, close any open code field, and forget
    /// cached selection blocks once the sign-in has ended, expired, or the
    /// dialog is closing. Never touches the OS clipboard. Returns whether any
    /// source field was cleared.
    fn clear_challenge(&mut self, cx: &mut Context<Self>, forget_selection: bool) -> bool {
        let had_typing = self.typing.is_some();
        self.stop_typing(cx);
        let had_fields = self.copied.take().is_some()
            | self.copied_page.take().is_some()
            | self.clipboard.take().is_some()
            | self.opened.take().is_some()
            | self.picked.take().is_some()
            | self.draft.take().is_some()
            | self.note.take().is_some();
        let had_action = match &mut self.stage {
            Stage::Running(action) => {
                action.url.take().is_some()
                    | action.user_code.take().is_some()
                    | !std::mem::take(&mut action.plans).is_empty()
            }
            _ => false,
        };
        let cleared = had_typing || had_fields || had_action;
        if forget_selection || cleared {
            self.selection.borrow_mut().forget();
        }
        cleared
    }

    /// Whether Core reported nonterminal `outcome_unknown`: keep polling the
    /// same ID while holding page, device code, paste, and send.
    fn nonterminal_outcome_unknown(&self) -> bool {
        self.action()
            .is_some_and(|action| !action.state.ended() && is_outcome_unknown(action))
    }

    /// Whether a `SignedIn` reply carries a known outcome compatible with
    /// this dialog's flow and no error.
    fn confirmed_signed_in(&self, action: &SignIn) -> bool {
        action.state == SignInState::SignedIn
            && action.error.is_none()
            && match (self.renewal_account.is_some(), self.agent.is_some()) {
                (false, false) => matches!(action.outcome, None | Some(Outcome::Added)),
                (false, true) => action.outcome == Some(Outcome::Added),
                (true, _) => matches!(
                    action.outcome,
                    Some(Outcome::Renewed | Outcome::DifferentIdentity)
                ),
            }
    }

    /// Whether Core reported an uncertain result (either `error.code ==
    /// outcome_unknown` or `SignedIn` with an error or unknown/incompatible outcome).
    fn unconfirmed_result(&self, action: &SignIn) -> bool {
        is_outcome_unknown(action)
            || (action.state == SignInState::SignedIn && !self.confirmed_signed_in(action))
    }

    /// Account label for a finished sign-in, scoped to `(machine, runtime)`
    /// and never exposing a raw ID.
    fn result_account_label(&self, id: Option<&str>) -> &str {
        id.and_then(|id| self.label_for(id))
            .unwrap_or("another account")
    }

    /// Result copy for a non-mutating `SignedIn` or unconfirmed state.
    fn signed_in_lines(&self, action: &SignIn, runtime: &str) -> Vec<String> {
        if self.unconfirmed_result(action) {
            let msg = action
                .error
                .as_ref()
                .map(|error| error.message.trim())
                .filter(|message| !message.is_empty())
                .unwrap_or("We couldn't confirm the result.");
            return vec![msg.to_owned()];
        }
        let on = words::on_machine(&self.place.name, self.place.local);
        let account_label = self.result_account_label(action.account_id.as_deref());
        let old_label = if self.agent.is_some() {
            action
                .previous_account_id
                .as_deref()
                .map(|id| self.result_account_label(Some(id)))
        } else {
            Some(
                self.result_account_label(
                    action
                        .previous_account_id
                        .as_deref()
                        .or(self.renewal_account.as_deref()),
                ),
            )
        };
        words::sign_in_result(
            action,
            runtime,
            &on,
            self.agent.as_deref(),
            self.renewal_account.as_deref(),
            account_label,
            old_label,
        )
    }

    /// Show the sign-in as Core holds it now.
    fn take(&mut self, mut action: SignIn, cx: &mut Context<Self>) {
        // Terminal stages never reopen on a late read.
        if matches!(self.stage, Stage::Users(_))
            || self.gone
            || self.action().is_some_and(|held| held.state.ended())
        {
            return;
        }
        if !self.matches_target(&action) {
            self.unsure = true;
            self.unreachable = true;
            self.note = Some("Couldn't confirm this sign-in on the selected machine.".into());
            self.draft = None;
            self.stop_typing(cx);
            if self.stage == Stage::Starting {
                cx.emit(Picked(self.machine().to_owned()));
            }
            cx.notify();
            return;
        }
        if self.unsure {
            self.unsure = false;
            self.note = None;
        }
        if !self.here() && !valid_prompt(&action) {
            action.url = None;
            action.user_code = None;
            action.next_action = NextAction::None;
        }
        self.unreachable = false;
        let state = action.state;
        let account = action.account_id.clone();
        let outcome = action.outcome;
        let was_outcome_unknown = self.nonterminal_outcome_unknown();
        let outcome_unknown = is_outcome_unknown(&action);
        let unconfirmed = self.unconfirmed_result(&action);
        let ended = action.state.ended();
        if self.unanswered || ended {
            self.note = None;
        }
        self.unanswered = false;
        self.stage = Stage::Running(action);
        if !self.wants_code() {
            self.picked = None;
            if outcome_unknown && !ended {
                if let Some((field, _)) = &self.typing {
                    let value = field.read(cx).value().to_owned();
                    if !value.is_empty() {
                        self.draft = Some(value);
                    }
                }
            } else {
                self.draft = None;
            }
            self.stop_typing(cx);
        }
        if outcome_unknown && !ended {
            // Nonterminal outcome_unknown: keep polling the same ID while
            // holding challenge actions and preserving dedupe/draft; refresh
            // accounts only once on transition to avoid a refresh storm.
            if !was_outcome_unknown {
                cx.emit(Picked(self.machine().to_owned()));
            }
            if !self.finished && self.lapsed() {
                self.clear_challenge(cx, true);
            }
            self.follow(cx);
        } else if unconfirmed {
            // Terminal unconfirmed result: refresh accounts once, stop polling,
            // and drop all challenge copies and selection cache.
            if !was_outcome_unknown {
                cx.emit(Picked(self.machine().to_owned()));
            }
            self.clear_challenge(cx, true);
            self._poll = None;
        } else if state == SignInState::SignedIn {
            // Only an explicit Usage Add goes on to Who uses it; renewals,
            // pane sign-ins and identity mismatches stay in the result view.
            let explicit_usage_add = self.renewal_account.is_none()
                && self.agent.is_none()
                && matches!(outcome, None | Some(Outcome::Added));
            let users = account
                .clone()
                .filter(|_| explicit_usage_add)
                .zip(self.runtime.clone());
            if users.is_none() {
                self.name = self.result_account_label(account.as_deref()).to_owned();
            }
            cx.emit(Ended::SignedIn { account });
            if let Some((account, runtime)) = users {
                self.stage = Stage::Users(Users {
                    runtime,
                    account,
                    use_: Use::Keep,
                    chosen: Vec::new(),
                    seen: None,
                });
            }
            self._poll = None;
            self.clear_challenge(cx, true);
        } else if ended {
            self._poll = None;
            self.clear_challenge(cx, true);
            if state == SignInState::Cancelled && (self.cancelling || self.unconfirmed) {
                cx.emit(Ended::Closed);
            }
        } else if !self.finished && self.lapsed() {
            // Late nonterminal reply after deadline passed (e.g. while hidden):
            // drop challenge fields immediately so nothing is restored without a tick.
            self.clear_challenge(cx, true);
            self.follow(cx);
        } else {
            self.open_page(false, cx);
            self.follow(cx);
        }
        cx.notify();
    }

    /// Never adopt another machine's, CLI's, agent's or account's response,
    /// or extend a challenge by polling.
    fn matches_target(&self, action: &SignIn) -> bool {
        let registration_ok = if self.agent.is_some() {
            self.registration_id.as_deref().is_some_and(|expected| {
                !expected.trim().is_empty() && action.registration_id.as_deref() == Some(expected)
            })
        } else {
            action.registration_id.is_none()
        };
        let account_ok = if action.outcome == Some(Outcome::DifferentIdentity) {
            // Only a sign-in to an existing account can move, and only to
            // another account, named, leaving the one asked for behind.
            action.state == SignInState::SignedIn
                && self.renewal_account.as_deref().is_some_and(|expected| {
                    let previous_ok = if self.agent.is_some() {
                        action
                            .previous_account_id
                            .as_deref()
                            .is_none_or(|previous| previous == expected)
                    } else {
                        action.previous_account_id.as_deref() == Some(expected)
                    };
                    previous_ok
                        && action
                            .account_id
                            .as_deref()
                            .is_some_and(|new| !new.trim().is_empty() && new != expected)
                })
        } else {
            match self.renewal_account.as_deref() {
                Some(expected) if action.state == SignInState::SignedIn => {
                    action.account_id.as_deref() == Some(expected)
                        && action.previous_account_id.is_none()
                }
                Some(expected) => {
                    action.account_id.is_none() || action.account_id.as_deref() == Some(expected)
                }
                None if action.state == SignInState::SignedIn => {
                    action
                        .account_id
                        .as_deref()
                        .is_some_and(|id| !id.trim().is_empty())
                        && action.previous_account_id.is_none()
                }
                None => action.account_id.is_none(),
            }
        };
        let parsed = action
            .expires_at
            .as_deref()
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok());
        let expiry_ok = if action.state.ended() {
            self.action().is_none_or(|start| start.id == action.id)
        } else if !self.here() {
            parsed.is_some()
                && self.action().is_none_or(|start| {
                    start.id == action.id
                        && start
                            .expires_at
                            .as_deref()
                            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                            == parsed
                })
        } else {
            self.action().is_none_or(|start| {
                let start_parsed = start
                    .expires_at
                    .as_deref()
                    .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok());
                start.id == action.id
                    && match (start_parsed, parsed) {
                        (Some(start_at), Some(next_at)) => next_at <= start_at,
                        (Some(_), None) => false,
                        (None, _) => true,
                    }
            })
        };
        action.machine.as_deref() == Some(self.machine())
            && Some(&action.runtime) == self.runtime.as_ref()
            && !action.id.trim().is_empty()
            && registration_ok
            && account_ok
            && expiry_ok
    }

    fn challenge_blocked(&self) -> bool {
        self.unsure
            || self.nonterminal_outcome_unknown()
            || (!self.here() && (self.busy || self.unreachable || !self.runtime_supported()))
    }

    fn device_code(&self) -> Option<&str> {
        self.under_way()
            .filter(|action| {
                action.state == SignInState::Waiting
                    && action.next_action == NextAction::EnterOnSite
                    && !self.challenge_blocked()
                    && !self.cancelling
                    && !self.unconfirmed
            })
            .and_then(|action| action.user_code.as_deref())
            .filter(|code| !code.is_empty())
    }

    fn copy_device_code(&mut self, again: bool, cx: &mut Context<Self>) {
        if let Some(code) = self.device_code()
            && (again || (self.here() && self.copied.as_deref() != Some(code) && self.eligible(cx)))
        {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.to_owned()));
            self.copied = Some(code.to_owned());
            self.copied_page = None;
            cx.notify();
        }
    }

    /// Copy the page's whole address, for a browser the app can't open. The
    /// device code counts as copied, or the next beat would put it in the
    /// address's place.
    fn copy_page(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self.page().map(str::to_owned) else {
            return;
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(url.clone()));
        self.copied = self.device_code().map(str::to_owned);
        self.copied_page = Some(url);
        cx.notify();
    }

    fn page(&self) -> Option<&str> {
        let action = self.under_way()?;
        if action.state != SignInState::Waiting
            || self.challenge_blocked()
            || matches!(
                action.next_action,
                NextAction::ChoosePlan | NextAction::None
            )
            || self.unanswered
            || self.cancelling
            || self.unconfirmed
        {
            return None;
        }
        action.url.as_deref().filter(|url| web_page(url))
    }

    /// Open the provider's page in the browser: once when it first shows,
    /// and again when the owner asks.
    fn open_page(&mut self, again: bool, cx: &mut Context<Self>) {
        self.copy_device_code(false, cx);
        if !self.visible.get() || (!self.here() && !again && !self.eligible(cx)) {
            return;
        }
        // A click can arrive before window activation. Honor an explicit
        // open, but never sample the clipboard from an inactive window.
        if self.here() && self.wants_code() && self.clipboard.is_none() {
            if self.eligible(cx) {
                self.clipboard = Some(cx.read_from_clipboard().and_then(|item| item.text()));
            } else if !again {
                return;
            }
        }
        if !again
            && self.here()
            && self
                .device_code()
                .is_some_and(|code| self.copied.as_deref() != Some(code))
        {
            return;
        }
        if let Some(url) = self.page()
            && (again || self.opened.as_deref() != Some(url))
        {
            cx.open_url(url);
            self.opened = Some(url.to_owned());
        }
    }

    /// Read the sign-in every second while it is under way.
    pub(super) fn follow(&mut self, cx: &mut Context<Self>) {
        if self._poll.is_some() || self.poll_action().is_none() {
            return;
        }
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(EVERY).await;
                let going = this.update(cx, |dialog, cx| dialog.tick(cx));
                if !matches!(going, Ok(true)) {
                    return;
                }
            }
        }));
    }

    /// A hidden dialog past its deadline sleeps until Usage wakes it.
    fn poll_action(&self) -> Option<&SignIn> {
        self.action().filter(|action| {
            !self.gone && !action.state.ended() && (self.visible.get() || !self.lapsed())
        })
    }

    /// One beat while the sign-in is under way: look for a code on the
    /// clipboard, and read the sign-in again. Returns whether to go on.
    fn tick(&mut self, cx: &mut Context<Self>) -> bool {
        self.clear_inactive_field(cx);
        let Some(action) = self.poll_action() else {
            self._poll = None;
            return false;
        };
        let id = action.id.clone();
        // Read only while shown; the baseline outlives a browser covering
        // the window, so a code copied there is offered on return. A page
        // held for its baseline opens once it is taken.
        if self.visible.get() {
            self.pick_up(cx);
            self.open_page(false, cx);
        }
        if self.reading || self.busy {
            return true;
        }
        self.reading = true;
        let generation = self.generation;
        let (connection, machine) = (self.connection.clone(), self.place.machine.clone());
        // A renewal is read under the account it was started for, even
        // once its login went to another; an agent's sign-in is read as a
        // new one's is.
        let renewing = self
            .renewal_account
            .clone()
            .filter(|_| self.agent.is_none());
        let read = crate::desktop::profile_reads::owned(cx, &self.connection, move || {
            connection.account_sign_in(&machine, &id, renewing.as_deref())
        });
        cx.spawn(async move |this, cx| {
            let read = read
                .await
                .unwrap_or(Err(Failure::Connection(Error::Unavailable)));
            let _ = this.update(cx, |dialog, cx| {
                dialog.reading = false;
                // A code sent or a cancel since says more than this read.
                if dialog.generation != generation || dialog.cancelling {
                    return;
                }
                dialog.unreachable = false;
                match read {
                    Ok(action) => dialog.take(action, cx),
                    Err(failure) if missing(&failure) => dialog.lose(cx),
                    // Otherwise the sign-in stays as last read, said to be
                    // unconfirmed; the next beat reads again.
                    Err(_) => {
                        let lapsed = !dialog.finished && dialog.lapsed();
                        if !dialog.here()
                            && !lapsed
                            && let Some((field, _)) = &dialog.typing
                        {
                            let value = field.read(cx).value().to_owned();
                            if !value.is_empty() {
                                dialog.draft = Some(value);
                            }
                        }
                        dialog.unreachable = true;
                        if lapsed {
                            dialog.clear_challenge(cx, true);
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        true
    }

    /// Core no longer knows the sign-in: nothing is left to follow or
    /// cancel.
    fn lose(&mut self, cx: &mut Context<Self>) {
        self.gone = true;
        self._poll = None;
        self.clear_challenge(cx, true);
        self.note = Some("This sign-in is no longer under way.".into());
        cx.notify();
    }

    /// The sign-in, while it is still under way.
    fn under_way(&self) -> Option<&SignIn> {
        self.action().filter(|action| {
            !action.state.ended() && !self.gone && !self.finished && !self.lapsed()
        })
    }

    /// Whether the clipboard may be looked at: Usage is shown, in the
    /// window that is the active one.
    fn eligible(&self, cx: &Context<Self>) -> bool {
        self.visible.get() && cx.active_window() == Some(self.window)
    }

    /// Whether the sign-in waits for a code brought back into the app.
    fn wants_code(&self) -> bool {
        !self.unanswered
            && !self.challenge_blocked()
            && !self.cancelling
            && !self.unconfirmed
            && self.under_way().is_some_and(|action| {
                action.state == SignInState::Waiting
                    && action.next_action == NextAction::PasteIntoApp
            })
    }

    /// Take a new clipboard text as the code to confirm, while the paste
    /// step is shown in the active window and nothing else is being done
    /// with a code. The page's own address is none.
    fn pick_up(&mut self, cx: &mut Context<Self>) {
        if !self.here()
            || !self.wants_code()
            || !self.eligible(cx)
            || self.typing.is_some()
            || self.picked.is_some()
        {
            return;
        }
        let text = cx.read_from_clipboard().and_then(|item| item.text());
        let Some(seen) = &self.clipboard else {
            // What was there before the step showed is never taken.
            self.clipboard = Some(text);
            return;
        };
        if *seen == text {
            return;
        }
        let format = self.action().and_then(|action| action.code_format);
        self.picked = text
            .as_deref()
            .map(str::trim)
            .filter(|code| CodeFormat::admits(format, code) && self.page() != Some(*code))
            .map(str::to_owned);
        self.clipboard = Some(text);
        if let Some((sight, _)) = self.sight.as_ref().filter(|_| self.picked.is_some()) {
            sight.answered();
        }
        cx.notify();
    }

    fn type_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.wants_code() || self.typing.is_some() {
            return;
        }
        let draft = self.draft.take().unwrap_or_default();
        self.declined = false;
        let field = cx.new(|cx| {
            let mut field = NameField::inline(&draft, window, cx).without_cancel_on_blur();
            if let Some(stops) = &self.stops {
                field.focus = field.focus.clone().tab_stop(true);
                stops.focus_moved(window, cx);
            }
            field
        });
        let events = cx.subscribe(&field, |dialog, field, event, cx| match event {
            NameEvent::Save => {
                let code = field.read(cx).value().trim().to_owned();
                dialog.send_code(code, cx);
            }
            NameEvent::Cancel => dialog.decline_code(cx),
            NameEvent::Changed(_) => {
                // The Send button joins the tab order as soon as there is text.
                if dialog.stops.is_some() {
                    cx.notify();
                }
            }
        });
        self.picked = None;
        self.typing = Some((field, events));
        cx.notify();
    }

    /// Open the code field by itself where typing is the only way to bring
    /// the code back, and with the code Core didn't take.
    fn ask_for_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.typing.is_some()
            || self.declined
            || (self.here() && self.draft.is_none())
            || !self.wants_code()
            || !self.eligible(cx)
        {
            return;
        }
        let before = window.focused(cx);
        self.type_code(window, cx);
        if let Some(before) = before.filter(|before| self.keys.as_ref() != Some(before)) {
            window.focus(&before, cx);
        }
    }

    /// The code field, while it is open.
    pub(super) fn code_field(&self) -> Option<&Entity<NameField>> {
        self.typing.as_ref().map(|(field, _)| field)
    }

    pub(super) fn decline_code(&mut self, cx: &mut Context<Self>) {
        self.declined = true;
        self.draft = None;
        self.stop_typing(cx);
        cx.notify();
    }

    fn stop_typing(&mut self, cx: &mut Context<Self>) {
        if let Some((field, _)) = self.typing.take()
            && self.visible.get()
        {
            cx.emit(FieldClosed(field.read(cx).focus.clone()));
        }
    }

    fn clear_inactive_field(&mut self, cx: &mut Context<Self>) {
        if !self.finished && self.lapsed() {
            if self.clear_challenge(cx, false) {
                cx.notify();
            }
            return;
        }
        if !self.unanswered
            && !self.nonterminal_outcome_unknown()
            && (self.under_way().is_none() || (!self.here() && !self.runtime_supported()))
        {
            self.draft = None;
            self.picked = None;
        }
        if self.typing.is_some() && !self.wants_code() {
            self.stop_typing(cx);
            cx.notify();
        }
    }

    /// Send the code the owner confirmed.
    fn send_code(&mut self, code: String, cx: &mut Context<Self>) {
        if !self.wants_code() {
            self.stop_typing(cx);
            cx.notify();
            return;
        }
        if self.busy || code.is_empty() {
            return;
        }
        let format = self.action().and_then(|action| action.code_format);
        if !self.here() && !CodeFormat::admits(format, &code) {
            self.note = Some(match format {
                Some(CodeFormat::CodeWithState) => {
                    "Paste the complete code, including the # and both parts.".into()
                }
                Some(CodeFormat::CodeOrCallbackUrl) => {
                    "Paste the code or the full callback URL from your browser.".into()
                }
                _ => "Paste the code shown in your browser without spaces.".into(),
            });
            cx.notify();
            return;
        }
        let Some(action) = self.action().cloned() else {
            return;
        };
        let id = action.id.clone();
        self.busy = true;
        self.generation += 1;
        let generation = self.generation;
        self.note = None;
        let confirmed_pick = self.picked.take().as_deref() == Some(code.as_str());
        if confirmed_pick {
            self.declined = false;
        }
        let draft = (self.typing.is_some() || confirmed_pick).then(|| code.clone());
        self.stop_typing(cx);
        let (connection, machine) = (self.connection.clone(), self.place.machine.clone());
        let sent = cx
            .background_executor()
            .spawn(async move { connection.send_sign_in_code(&machine, &id, &code) });
        cx.spawn(async move |this, cx| {
            let sent = sent.await;
            let _ = this.update(cx, |dialog, cx| {
                // Cancelled meanwhile: the cancel's answer decides.
                if dialog.generation != generation {
                    return;
                }
                dialog.busy = false;
                match sent {
                    Ok(action) => {
                        if !action.state.ended() && is_outcome_unknown(&action) {
                            dialog.draft = draft;
                        }
                        dialog.take(action, cx);
                    }
                    // The next beat reads where it stands; a code Core may
                    // have taken holds the next until then.
                    Err(failure) => {
                        if dialog.ended_by(&failure, &action, cx) {
                            cx.notify();
                            return;
                        }
                        // Core moved past the code, or may have taken it.
                        dialog.unanswered = lost(&failure)
                            || matches!(&failure, Failure::Refused(refusal)
                                if refusal.reason.as_deref() == Some("code_not_expected"));
                        if !dialog.finished && dialog.lapsed() {
                            dialog.clear_challenge(cx, true);
                        } else {
                            dialog.draft = draft;
                            dialog.note = Some(dialog.refusal(failure));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Take that Core refused a code or a plan because the sign-in is over.
    /// Returns whether it is.
    fn ended_by(&mut self, failure: &Failure, action: &SignIn, cx: &mut Context<Self>) -> bool {
        if missing(failure) {
            self.lose(cx);
        } else if completed(failure) {
            self.finished = true;
            self.clear_challenge(cx, false);
            self.unreachable = false;
        } else if matches!(failure, Failure::Refused(refusal)
            if refusal.reason.as_deref() == Some("sign_in_expired"))
        {
            self.unreachable = false;
            self.take(
                SignIn {
                    state: SignInState::Expired,
                    next_action: NextAction::None,
                    url: None,
                    user_code: None,
                    ..action.clone()
                },
                cx,
            );
        } else {
            return false;
        }
        true
    }

    /// Who uses the new account. Offered only once a read shows it and it
    /// isn't the default already; Only, only where agents can be pinned.
    pub(super) fn set_use(&mut self, use_: Use, cx: &mut Context<Self>) {
        let pins = self.pins && !self.agents.is_empty();
        if let Stage::Users(users) = &mut self.stage
            && users.seen.as_ref().is_some_and(|seen| !seen.default)
            && (use_ != Use::Only || pins)
        {
            users.use_ = use_;
            cx.notify();
        }
    }

    /// Tick or untick an agent to pin to the new account.
    fn tick_agent(&mut self, registration_id: String, cx: &mut Context<Self>) {
        if let Stage::Users(users) = &mut self.stage {
            if users.use_ != Use::Only {
                return;
            }
            match users.chosen.iter().position(|id| *id == registration_id) {
                Some(at) => {
                    users.chosen.remove(at);
                }
                None => users.chosen.push(registration_id),
            }
            cx.notify();
        }
    }

    /// Done with who uses it: the account made the default, or the agents
    /// chosen pinned to it. Keeping the default, or an account not yet
    /// read back, changes nothing.
    pub(super) fn done(&mut self, cx: &mut Context<Self>) {
        let Stage::Users(users) = &self.stage else {
            return;
        };
        let verified = users.seen.as_ref().is_some_and(|seen| !seen.default);
        let (make_default, agents) = match users.use_ {
            Use::Default => (true, Vec::new()),
            Use::Only if self.pins => (false, users.chosen.clone()),
            _ => (false, Vec::new()),
        };
        if verified
            && (self.here() || (self.target_available() && !self.held))
            && (make_default || !agents.is_empty())
        {
            cx.emit(Ended::Apply {
                runtime: users.runtime.clone(),
                account: users.account.clone(),
                make_default,
                agents,
            });
        } else {
            cx.emit(Ended::Closed);
        }
    }

    /// Close the dialog; a sign-in under way is cancelled first, and the
    /// dialog closes once Core says it was.
    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        let under_way = self.under_way().map(|action| action.id.clone());
        let Some(id) = under_way else {
            if !(self.busy && self.stage == Stage::Starting) {
                self.clear_challenge(cx, true);
                cx.emit(Ended::Closed);
            } else if self.agent.is_none() {
                self.leaving = true;
            }
            cx.notify();
            return;
        };
        // Core can't be reached to cancel it: it ends by itself when it
        // expires, and the owner isn't held here meanwhile.
        if self.unconfirmed && !self.busy {
            self.clear_challenge(cx, true);
            cx.emit(Ended::Closed);
            cx.notify();
            return;
        }
        if self.cancelling && self.busy {
            return;
        }
        self.cancelling = true;
        self.unanswered = false;
        self.busy = true;
        self.generation += 1;
        self.picked = None;
        self.draft = None;
        self.stop_typing(cx);
        self.note = None;
        let (connection, machine) = (self.connection.clone(), self.place.machine.clone());
        let held = Held::hold();
        let cancelled = cx.background_executor().spawn(async move {
            let cancelled = connection.cancel_account_sign_in(&machine, &id);
            drop(held);
            cancelled
        });
        cx.spawn(async move |this, cx| {
            let cancelled = cancelled.await;
            let _ = this.update(cx, |dialog, cx| {
                dialog.busy = false;
                match cancelled {
                    // Core no longer knowing it is as good as cancelled.
                    Ok(()) => {
                        dialog.clear_challenge(cx, true);
                        cx.emit(Ended::Closed);
                    }
                    Err(failure) if missing(&failure) => {
                        dialog.clear_challenge(cx, true);
                        cx.emit(Ended::Closed);
                    }
                    // It finished first, or the answer was lost: the next
                    // beat reads what holds.
                    Err(failure) => {
                        dialog.cancelling = false;
                        if completed(&failure) {
                            dialog.finished = true;
                            dialog.clear_challenge(cx, false);
                            dialog.unreachable = false;
                        } else {
                            dialog.unconfirmed = true;
                            dialog.note = Some(format!(
                                "{} Choose Cancel again to leave it; it ends when it expires.",
                                dialog.refusal(failure)
                            ));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
    /// Nothing shows the dialog any more, or the app quits: a sign-in still
    /// starting or waiting for the owner is cancelled, once.
    fn give_up(&mut self) {
        if let Some(reply) = self.asked.take() {
            reply.give_up();
        }
        if let Some(id) = self.abandon_id() {
            let cancel = cancel(&self.connection, self.machine(), id);
            self.cancelling = true;
            giving_up::cancel_in_background(cancel);
        }
    }

    /// The sign-in ID to cancel if the dialog drops without being closed:
    /// only a waiting sign-in this dialog started directly.
    fn abandon_id(&self) -> Option<&str> {
        if self.adopted
            || self.busy
            || self.unanswered
            || self.nonterminal_outcome_unknown()
            || self.cancelling
            || self.unconfirmed
        {
            return None;
        }
        self.under_way()
            .filter(|action| action.state == SignInState::Waiting)
            .map(|action| action.id.as_str())
    }
}

impl Drop for Dialog {
    /// Dropped without being closed, as with its window: a sign-in still
    /// waiting for the owner is cancelled, since nothing shows it any more.
    /// One whose code was given, one adopted from a running renewal, or one
    /// whose cancel was asked for, is left.
    fn drop(&mut self) {
        self.give_up();
    }
}

/// Core reported that whether the sign-in took effect is not known.
fn is_outcome_unknown(action: &SignIn) -> bool {
    action
        .error
        .as_ref()
        .is_some_and(|error| error.code == "outcome_unknown")
}

/// Whether a start reply arriving after the dialog dropped may be cancelled:
/// only a direct, matching sign-in still waiting on the owner.
fn can_abandon_start(start: &Start, machine: &str, recovered: bool, action: &SignIn) -> bool {
    if recovered || action.state != SignInState::Waiting || action.id.trim().is_empty() {
        return false;
    }
    let (runtime, account) = match start {
        Start::New { runtime, .. } => (runtime.as_str(), None),
        Start::Renew {
            runtime,
            account_id,
        } => (runtime.as_str(), Some(account_id.as_str())),
    };
    let account_ok = match account {
        Some(expected) => {
            action.account_id.is_none() || action.account_id.as_deref() == Some(expected)
        }
        None => action.account_id.is_none(),
    };
    action.runtime == runtime
        && action.registration_id.is_none()
        && action.machine.as_deref() == Some(machine)
        && account_ok
}

/// Cancels a sign-in no dialog shows. Unconfirmed, it ends as it expires.
fn cancel(connection: &Connection, machine: &str, id: &str) -> Cancel {
    let (connection, machine, id) = (connection.clone(), machine.to_owned(), id.to_owned());
    Box::new(move || {
        let _ = connection.cancel_account_sign_in(&machine, &id);
    })
}

/// Whether Core's two answers name the same sign-in: the agent, where it
/// runs, the account, and who shares its login.
fn same_target(shown: &AgentAccount, now: &AgentAccount) -> bool {
    (
        &shown.registration_id,
        &shown.agent,
        &shown.machine,
        &shown.runtime,
        &shown.account_id,
        &shown.other_agents,
    ) == (
        &now.registration_id,
        &now.agent,
        &now.machine,
        &now.runtime,
        &now.account_id,
        &now.other_agents,
    )
}

/// Whether the sign-in Core `started` is the one `confirmed`: for the
/// same agent, machine, CLI and account, with the same agents on its login.
fn answers(started: &AgentSignIn, confirmed: &AgentAccount) -> bool {
    let action = &started.sign_in;
    !confirmed.registration_id.trim().is_empty()
        && action.registration_id.as_deref() == Some(confirmed.registration_id.as_str())
        && action.machine.as_deref() == Some(confirmed.machine.as_str())
        && action.runtime == confirmed.runtime
        && action.account_id == confirmed.account_id
        && started.other_agents == confirmed.other_agents
        && !action.id.trim().is_empty()
}

/// Whether the renewal `start` asked for may be under way already: its
/// answer was lost or unreadable, or Core says one is running.
fn maybe_started(failure: &Failure, start: &Start) -> bool {
    if !matches!(start, Start::Renew { .. }) {
        return false;
    }
    under_way_elsewhere(failure) || lost(failure)
}

/// Whether Core refused since a sign-in to the CLI is under way already.
fn under_way_elsewhere(failure: &Failure) -> bool {
    matches!(failure, Failure::Refused(refusal)
        if refusal.reason.as_deref() == Some("sign_in_running"))
}

/// Whether Core's answer was lost or unreadable, or Core answered with an
/// ambiguous 5xx / `unavailable` failure so it may have acted.
fn lost(failure: &Failure) -> bool {
    match failure {
        Failure::Refused(refusal) => refusal.status >= 500 || refusal.code == "unavailable",
        Failure::Connection(error) => {
            matches!(
                error,
                Error::Unavailable | Error::Invalid | Error::Refused(500..)
            )
        }
    }
}

/// The sign-in under way for the account `start` signs in to again. A new
/// account's is never taken up: nothing ties one running to this dialog.
fn recover(connection: &Connection, machine: &str, start: &Start) -> Option<SignIn> {
    let Start::Renew {
        runtime,
        account_id,
    } = start
    else {
        return None;
    };
    connection
        .account_sign_ins(machine)
        .ok()?
        .into_iter()
        .filter(|active| active.runtime == *runtime && !active.state.ended())
        // Another account's renewal isn't found under this one.
        .filter_map(|active| {
            let action = connection
                .account_sign_in(machine, &active.id, Some(account_id))
                .ok()?;
            Some((active.id, action))
        })
        .find_map(|(expected_id, action)| {
            (!action.state.ended()
                && action.id == expected_id
                && action.runtime == *runtime
                && action.machine.as_deref() == Some(machine)
                && action.registration_id.is_none()
                && action.account_id.as_deref() == Some(account_id.as_str()))
            .then_some(action)
        })
}

/// Core finished before the code or cancellation arrived. Read the outcome.
fn completed(failure: &Failure) -> bool {
    matches!(failure, Failure::Refused(refusal)
        if refusal.reason.as_deref() == Some("already_completed"))
}

/// Whether Core says it doesn't know the sign-in.
fn missing(failure: &Failure) -> bool {
    match failure {
        Failure::Refused(refusal) => refusal.code == "not_found",
        Failure::Connection(error) => matches!(error, Error::Refused(404)),
    }
}

/// The CLIs a dialog offers, as `snapshot` shows them on the machine the
/// person knows as `name`.
fn choices(snapshot: &Snapshot, name: &str, local: bool) -> Vec<Choice> {
    words::ordered(snapshot)
        .map(|pool| Choice {
            runtime: pool.runtime.clone(),
            labels: pool.items.iter().map(|a| a.label.clone()).collect(),
            unavailable: (!pool.can_sign_in(local))
                .then(|| words::sign_in_blocked(pool, name, local)),
            install: installing(pool),
            choose_plan: pool.can_choose_plan(),
        })
        .collect()
}

/// Where installing `runtime` stands among `choices`.
fn install_of<'a>(choices: &'a [Choice], runtime: &str) -> Option<&'a Installing> {
    choices
        .iter()
        .find(|choice| choice.runtime == runtime)
        .and_then(|choice| choice.install.as_ref())
}

/// Where Core stands with installing a CLI the machine lacks.
fn installing(pool: &Pool) -> Option<Installing> {
    pool.can_install().then(|| match &pool.install {
        None => Installing::Offered,
        Some(Install::Running) => Installing::Running,
        Some(Install::Failed { reason, detail }) => Installing::Failed {
            reason: reason.clone(),
            detail: detail.clone(),
        },
    })
}

/// Generic protocol validation for a waiting sign-in prompt, independent of
/// which CLI produced it.
fn valid_prompt(action: &SignIn) -> bool {
    let page = action.url.as_deref().is_some_and(web_page);
    action.state == SignInState::Waiting
        && match action.next_action {
            NextAction::OpenUrl | NextAction::PasteIntoApp => page,
            NextAction::EnterOnSite => {
                page && action
                    .user_code
                    .as_ref()
                    .is_some_and(|code| !code.trim().is_empty())
            }
            // Chosen in the dialog, with no page.
            NextAction::ChoosePlan => true,
            NextAction::None => false,
        }
}

/// Only a web page is opened in the browser.
fn web_page(url: &str) -> bool {
    url.starts_with("https://")
}

impl Render for Dialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A redraw can cross the deadline before the next poll.
        self.clear_inactive_field(cx);
        self.ask_for_code(window, cx);
        self.typing_keyed = self
            .typing
            .as_ref()
            .is_some_and(|(field, _)| field.read(cx).focus.is_focused(window));
        selection::blocks(self, cx, |cx| match &self.stops {
            Some(stops) => stops.draw(cx, |cx| self.card(cx)),
            None => self.card(cx),
        })
        .child(selection::events(cx))
    }
}

impl Dialog {
    fn card(&self, cx: &mut Context<Self>) -> crate::desktop::components::Scrolls {
        let (t, c) = (tokens(), colors());
        let runtime = self
            .runtime
            .as_deref()
            .map(|r| words::runtime_label(r).to_owned());
        let mut card = div()
            .id("sign-in-dialog")
            // The cover under it blocks clicks; the wheel still scrolls it.
            .block_mouse_except_scroll()
            .w_full()
            .max_w(px(t.size.list_dialog))
            .flex()
            .flex_col()
            .gap(px(t.space.s10))
            .p(px(t.space.s16))
            .rounded(px(t.radius.popover))
            .bg(c.field)
            .border(px(t.size.hairline))
            .border_color(ui::rule_strong())
            .shadow(ui::popover_shadow());
        // The dialog can target a different machine than the list behind it.
        card = card.child(
            ui::text(div().text_color(c.text_2), &t.text.label)
                .debug_selector(|| "sign-in-target".into())
                .child(format!(
                    "Profile · {}   Machine · {}{}",
                    self.connection.profile_name(),
                    self.place.name,
                    self.agent
                        .as_ref()
                        .map(|agent| format!("   Agent · {agent}"))
                        .unwrap_or_default()
                )),
        );
        card = match &self.stage {
            Stage::Choose => self.choose_stage(card, runtime.as_deref(), cx),
            Stage::Starting => card
                .child(title(
                    self,
                    cx,
                    match &runtime {
                        Some(runtime) => format!("Signing in to {runtime}"),
                        None => "Signing in".into(),
                    },
                ))
                .child(line(
                    self,
                    cx,
                    if self.unsure {
                        "Whether the sign-in started isn't known yet."
                    } else if self.stray == Some(Stray::Cancelled) {
                        "The sign-in was started and cancelled."
                    } else if self.stray == Some(Stray::Left) {
                        "The sign-in started and may still be running."
                    } else if self.note.is_some() {
                        "The sign-in didn't start."
                    } else if self.leaving {
                        "Cancelling the sign-in…"
                    } else {
                        "Starting the sign-in…"
                    },
                ))
                // The account Core confirmed for an agent, once it has; not
                // beside a sign-in that turned out to be for something else.
                .children(
                    (self.agent.is_some() && !self.name.is_empty() && self.stray.is_none())
                        .then(|| line(self, cx, self.name.clone())),
                )
                .children(self.note.clone().map(|text| warning(self, cx, text)))
                .child(
                    buttons().children(
                        match (self.busy, self.agent.is_none()) {
                            (false, _) => Some("Close"),
                            (true, true) if !self.leaving => Some("Cancel"),
                            _ => None,
                        }
                        .map(|label| {
                            ui::button("sign-in-close", label, Button::Quiet)
                                .on_click(cx.listener(|dialog, _, _, cx| dialog.close(cx)))
                        }),
                    ),
                ),
            Stage::Shared(account) => {
                let agent = self.agent.as_deref().unwrap_or_default();
                card.child(title(
                    self,
                    cx,
                    match &runtime {
                        Some(runtime) => format!("Signing in to {runtime}"),
                        None => "Signing in".into(),
                    },
                ))
                .child(line(self, cx, self.name.clone()))
                .children(self.note.clone().map(|text| warning(self, cx, text)))
                .children(
                    (!account.other_agents.is_empty())
                        .then(|| line(self, cx, words::shared_login(agent, &account.other_agents))),
                )
                .child(
                    buttons()
                        .child(
                            ui::button("sign-in-close", "Close", Button::Quiet)
                                .on_click(cx.listener(|dialog, _, _, cx| dialog.close(cx))),
                        )
                        .child(
                            ui::button("sign-in-agent-continue", "Continue", Button::Primary)
                                .on_click(cx.listener(|dialog, _, _, cx| dialog.read_agent(cx))),
                        ),
                )
            }
            Stage::Running(action) => {
                let runtime = words::runtime_label(&action.runtime).to_owned();
                self.running_stage(card, action, &runtime, cx)
            }
            Stage::Users(users) => self.users_stage(card, users, cx),
        };
        let place = div()
            .id("sign-in-cover")
            .flex()
            .items_start()
            .justify_center();
        if self.alone {
            return place.w_full().scrolls_when(false).child(card);
        }
        // Over the whole pane, so nothing behind the dialog takes a click.
        place
            .occlude()
            .absolute()
            .inset_0()
            .scrolls_y()
            .pt(px(t.space.s24))
            .pb(px(t.space.s24))
            .px(px(t.space.s16))
            .child(card)
    }
}

impl Dialog {
    fn choose_stage(
        &self,
        card: gpui::Stateful<gpui::Div>,
        runtime: Option<&str>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let heading = match (self.scoped, runtime) {
            (true, Some(runtime)) => format!("Add {} {runtime} account", words::article(runtime)),
            _ => "Add an account".into(),
        };
        let mut first = format!(
            "Your first account becomes the default for this CLI on {}.",
            words::on_machine(&self.place.name, self.place.local)
        );
        // Alone it stands in a first run, which has no Agents tab yet.
        if !self.alone {
            first.push_str(" To use an existing account, choose it in Agents.");
        }
        let mut card = card
            .child(title(self, cx, heading))
            .child(line(self, cx, first));
        if self.machines.len() > 1 {
            card = card.child(self.machine_list(cx));
        }
        if let Some(why) = self.blocked() {
            let missing = self
                .scoped_choice()
                .filter(|_| self.target_available())
                .and_then(|choice| Some((choice.runtime.clone(), self.installing(choice)?)));
            let card = card.children(self.note.clone().map(|text| warning(self, cx, text)));
            let card = card.child(match &missing {
                Some((_, Installing::Offered | Installing::Running)) => line(self, cx, why),
                _ => warning(self, cx, why),
            });
            let (detail, button) = match &missing {
                Some((runtime, install)) => (
                    self.install_detail(install, cx),
                    self.install_button(runtime, install, Button::Primary, cx),
                ),
                None => (None, None),
            };
            return card
                .children(detail)
                .children(button.is_some().then(|| self.install_reach(cx)))
                .child(
                    buttons()
                        .child(
                            ui::button("sign-in-cancel", "Cancel", Button::Quiet)
                                .on_click(cx.listener(|dialog, _, _, cx| dialog.close(cx))),
                        )
                        .children(button),
                );
        }
        if !self.read {
            card = card.child(line(
                self,
                cx,
                format!(
                    "Reading the accounts on {}…",
                    words::on_machine(&self.place.name, self.place.local)
                ),
            ));
        } else if !self.scoped {
            let mut list = div()
                .flex()
                .flex_col()
                .gap(px(t.space.s2))
                .child(ui::text(div().text_color(c.muted), &t.text.meta).child("SIGN IN TO"));
            let mut offers = false;
            for choice in &self.choices {
                let install = self.installing(choice);
                let button = install.as_ref().and_then(|install| {
                    self.install_button(&choice.runtime, install, Button::Quiet, cx)
                });
                offers |= button.is_some();
                let chosen = self.runtime.as_ref() == Some(&choice.runtime);
                let runtime = choice.runtime.clone();
                let count = match choice.labels.len() {
                    0 => "No managed accounts".to_owned(),
                    1 => "1 account".to_owned(),
                    n => format!("{n} accounts"),
                };
                let row = div()
                    .id(SharedString::from(format!("sign-in-to-{}", choice.runtime)))
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s2))
                    .px(px(t.space.s10))
                    .py(px(t.space.s6))
                    .rounded(px(t.radius.row))
                    .border(px(t.size.hairline))
                    .border_color(if chosen { c.focus } else { c.line_strong })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(t.space.s8))
                            .child(
                                ui::text(div().flex_1().text_color(c.text), &t.text.row)
                                    .child(words::runtime_label(&choice.runtime).to_owned()),
                            )
                            // A missing CLI without accounts has nothing to count.
                            .children((install.is_none() || !choice.labels.is_empty()).then(|| {
                                ui::text(div().text_color(c.muted), &t.text.meta).child(count)
                            }))
                            .children(button),
                    )
                    .children(self.unavailable(choice).map(|why| {
                        ui::text(div().text_color(c.muted), &t.text.meta)
                            .child(selection::text(self, &why, cx))
                    }))
                    .children(
                        install
                            .as_ref()
                            .and_then(|install| self.install_detail(install, cx)),
                    );
                list = list.child(match choice.unavailable {
                    Some(_) if install.is_some() => row,
                    Some(_) => row.opacity(c.off_dim),
                    None => row.cursor_pointer().on_click(
                        cx.listener(move |dialog, _, _, cx| dialog.choose(runtime.clone(), cx)),
                    ),
                });
            }
            card = card
                .child(list)
                .children(offers.then(|| self.install_reach(cx)));
        }
        let can = self.can_continue();
        let any = self
            .choices
            .iter()
            .any(|choice| choice.unavailable.is_none());
        card.children(runtime.map(|runtime| {
            line(
                self,
                cx,
                format!(
                    "Your browser opens {runtime}'s own sign-in page. Approve it there and you are \
                 back here, signed in. No terminal to visit."
                ),
            )
        }))
        .children(self.note.clone().map(|text| warning(self, cx, text)))
        .child(
            buttons()
                .child(
                    ui::button("sign-in-cancel", "Cancel", Button::Quiet)
                        .on_click(cx.listener(|dialog, _, _, cx| dialog.close(cx))),
                )
                // Not where no CLI listed can be signed in to: each row says why.
                .children((!self.read || any).then(|| {
                    if self.other.is_some() && self.note.is_some() {
                        return ui::button_if(
                            can,
                            "sign-in-end-other",
                            "End it and start again",
                            Button::Primary,
                        )
                        .debug_selector(|| "sign-in-end-other".into())
                        .when(can, |el| {
                            el.on_click(ui::fresh_click(
                                cx.listener(|dialog, _, _, cx| dialog.end_other(cx)),
                            ))
                        });
                    }
                    ui::button_if(
                        can,
                        "sign-in-continue",
                        "Continue in browser",
                        Button::Primary,
                    )
                    .debug_selector(|| "sign-in-continue".into())
                    .when(can, |el| {
                        el.on_click(cx.listener(|dialog, _, _, cx| dialog.continue_in_browser(cx)))
                    })
                })),
        )
    }

    /// The button that installs `runtime` on the picked machine: none while
    /// Core does.
    fn install_button(
        &self,
        runtime: &str,
        install: &Installing,
        kind: Button,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let label = match install {
            Installing::Offered => "Install",
            Installing::Failed { .. } => "Try again",
            Installing::Running => return None,
        };
        let (selector, runtime) = (format!("sign-in-install-{runtime}"), runtime.to_owned());
        Some(
            ui::button_if(!self.held, selector.clone(), label, kind)
                .debug_selector(move || selector)
                .when(!self.held, |el| {
                    el.on_click(
                        cx.listener(move |dialog, _, _, cx| dialog.install(runtime.clone(), cx)),
                    )
                }),
        )
    }

    /// What a CLI's installer wrote last, where it failed.
    fn install_detail(&self, install: &Installing, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let Installing::Failed {
            detail: Some(detail),
            ..
        } = install
        else {
            return None;
        };
        let (t, c) = (tokens(), colors());
        let detail = detail.trim();
        (!detail.is_empty()).then(|| {
            ui::text(div().text_color(c.text_2), &t.text.meta)
                .font_family(t.font.mono.clone())
                .child(selection::text(self, detail, cx))
        })
    }

    fn install_reach(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        ui::text(div().text_color(c.muted), &t.text.meta).child(selection::text(
            self,
            &words::install_reach(&self.place.name, self.here()),
            cx,
        ))
    }

    /// "SIGN IN ON": the profile's machines, the one picked outlined.
    fn machine_list(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let mut list = div()
            .flex()
            .flex_col()
            .gap(px(t.space.s2))
            .child(ui::text(div().text_color(c.muted), &t.text.meta).child("SIGN IN ON"));
        for spot in &self.machines {
            let place = &spot.place;
            let picked = place.machine == self.place.machine;
            let shown = if place.local {
                words::this_machine().to_owned()
            } else {
                place.name.clone()
            };
            let note = if spot.unavailable {
                "unavailable"
            } else if place.local {
                "keeps the login here"
            } else {
                "keeps the login there"
            };
            let machine = place.machine.clone();
            let row = div()
                .id(SharedString::from(format!("sign-in-on-{}", place.machine)))
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .px(px(t.space.s10))
                .py(px(t.space.s6))
                .rounded(px(t.radius.row))
                .border(px(t.size.hairline))
                .border_color(if picked { c.focus } else { c.line_strong })
                .cursor_pointer()
                .on_click(cx.listener(move |dialog, _, _, cx| dialog.pick(machine.clone(), cx)))
                .child(ui::icon(
                    words::machine_icon(place.local),
                    t.size.icon,
                    if place.local { c.text_2 } else { c.muted },
                ))
                .child(
                    ui::text(
                        div().flex_1().min_w_0().truncate().text_color(c.text),
                        &t.text.row,
                    )
                    .child(shown),
                )
                .child(ui::text(div().text_color(c.muted), &t.text.meta).child(note));
            list = list.child(row);
        }
        list
    }

    /// Who uses a new account: the default or specific agents.
    fn users_stage(
        &self,
        card: gpui::Stateful<gpui::Div>,
        users: &Users,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (t, c) = (tokens(), colors());
        let runtime = words::runtime_label(&users.runtime).to_owned();
        let on = words::on_machine(&self.place.name, self.place.local);
        let option = |id: &'static str, picked: bool, name: &str, note: String| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .items_start()
                .gap(px(t.space.s8))
                .px(px(t.space.s10))
                .py(px(t.space.s6))
                .rounded(px(t.radius.row))
                .border(px(t.size.hairline))
                .border_color(if picked { c.focus } else { c.line_strong })
                .child(circle(picked))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s2))
                        .child(
                            ui::text(div().text_color(c.text), &t.text.row).child(name.to_owned()),
                        )
                        .child(ui::text(div().text_color(c.muted), &t.text.meta).child(note)),
                )
        };
        let name = self.name.clone();
        let mut card = card.child(title(self, cx, "Who uses it?"));
        if !self.here() && (!self.target_available() || self.held) {
            return card.child(line(self, cx, format!("Signed in on {on}. Check its accounts in Usage before changing which agents use it.")))
                .child(buttons().child(ui::button("sign-in-done", "Close", Button::Quiet)
                    .on_click(cx.listener(|dialog, _, _, cx| dialog.done(cx)))));
        }
        let Some(seen) = &users.seen else {
            // Nothing is offered until a read shows the account.
            return card
                .child(line(
                    self,
                    cx,
                    format!("{name} is signed in. Reading the accounts on {on}…"),
                ))
                .child(
                    buttons().child(
                        ui::button("sign-in-done", "Close", Button::Quiet)
                            .on_click(cx.listener(|dialog, _, _, cx| dialog.done(cx))),
                    ),
                );
        };
        if seen.default {
            // The first account is the default already: agents following the default
            // start on it, and no choice here could keep them off it.
            return card
                .child(line(self, cx, words::new_default(&name, &runtime, &on)))
                .child(
                    buttons().child(
                        ui::button("sign-in-done", "Done", Button::Primary)
                            .on_click(cx.listener(|dialog, _, _, cx| dialog.done(cx))),
                    ),
                );
        }
        let prior = seen.prior.clone();
        let keep = option(
            "sign-in-users-keep",
            users.use_ == Use::Keep,
            &prior.as_ref().map_or_else(
                || "Keep the default".to_owned(),
                |prior| format!("Keep {prior} as the default"),
            ),
            "Keep all existing assignments. You can assign this account in Agents.".into(),
        )
        .cursor_pointer()
        .on_click(cx.listener(|dialog, _, _, cx| dialog.set_use(Use::Keep, cx)));
        let default = option(
            "sign-in-users-default",
            users.use_ == Use::Default,
            "Make default",
            format!("Agents following the default use {name} at their next start."),
        )
        .cursor_pointer()
        .on_click(cx.listener(|dialog, _, _, cx| dialog.set_use(Use::Default, cx)));
        let why_not = if !self.pins {
            Some(format!(
                "{runtime}'s agents can't be given their own account here."
            ))
        } else if self.agents.is_empty() {
            Some(format!("No {runtime} agent runs on {on} yet."))
        } else {
            None
        };
        let only = option(
            "sign-in-users-only",
            users.use_ == Use::Only,
            "Assign to specific agents",
            why_not.clone().unwrap_or_else(|| {
                format!("Each agent you choose is set to Always {name}. The default stays.")
            }),
        );
        let only = match why_not {
            Some(_) => only.opacity(c.off_dim),
            None => only
                .cursor_pointer()
                .on_click(cx.listener(|dialog, _, _, cx| dialog.set_use(Use::Only, cx))),
        };
        card = card
            .child(line(self, cx, format!("{name} is signed in on {on}.")))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s4))
                    .child(keep)
                    .child(default)
                    .child(only),
            );
        if users.use_ == Use::Only && self.pins {
            let mut agents = div()
                .flex()
                .flex_col()
                .gap(px(t.space.s2))
                .pl(px(t.space.s16));
            for agent in &self.agents {
                let ticked = users.chosen.contains(&agent.registration_id);
                let id = agent.registration_id.clone();
                let name = id.clone();
                agents = agents.child(
                    div()
                        .id(SharedString::from(format!("sign-in-user-{id}")))
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .py(px(t.space.s2))
                        .cursor_pointer()
                        .on_click(cx.listener(move |dialog, event, _, cx| {
                            if !dialog.selection.borrow().dragged(event) {
                                dialog.tick_agent(id.clone(), cx);
                            }
                        }))
                        .child(if ticked {
                            ui::tick(t.size.icon)
                        } else {
                            ui::icon("square", t.size.icon, c.muted)
                        })
                        .child(
                            ui::mono_with(selection::row_text(self, &agent.name, cx))
                                .debug_selector(move || format!("sign-in-user-name-{name}"))
                                .text_color(c.text),
                        ),
                );
            }
            card = card.child(agents).child(
                ui::text(div().text_color(c.muted), &t.text.meta)
                    .child("A change applies from each agent's next start."),
            );
        }
        let label = match users.use_ {
            Use::Default => "Make default and close",
            Use::Only if !users.chosen.is_empty() => "Pin and close",
            _ => "Done",
        };
        card.children(self.note.clone().map(|text| warning(self, cx, text)))
            .child(
                buttons()
                    .child(
                        ui::button("sign-in-done", label, Button::Primary)
                            .on_click(cx.listener(|dialog, _, _, cx| dialog.done(cx))),
                    )
                    .when(self.note.is_some(), |el| {
                        el.child(
                            ui::button("sign-in-close", "Close", Button::Quiet)
                                .on_click(cx.listener(|dialog, _, _, cx| dialog.close(cx))),
                        )
                    }),
            )
    }

    fn running_stage(
        &self,
        card: gpui::Stateful<gpui::Div>,
        action: &SignIn,
        runtime: &str,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let (t, c) = (tokens(), colors());
        // Gone, or past its deadline, its last challenge is shown no more.
        let over;
        // Being cancelled, its challenge is not offered either, though
        // until Core confirms it, it is not said to be cancelled.
        let expired = !self.finished && self.lapsed();
        let cancelling = (self.cancelling || self.unconfirmed) && !action.state.ended() && !expired;
        let asked = self.plans().is_some();
        let action = if (self.gone
            || expired
            || self.finished
            || self.unanswered
            || cancelling
            || self.challenge_blocked())
            && !action.state.ended()
        {
            over = SignIn {
                // A missing reply cannot extend a challenge's deadline.
                state: if expired || self.gone {
                    SignInState::Expired
                } else if self.finished
                    || self.unanswered
                    // Not asked for where it can't be answered now.
                    || (plan::asks(action) && !asked && !cancelling)
                {
                    SignInState::SigningIn
                } else {
                    action.state
                },
                url: None,
                user_code: None,
                ..action.clone()
            };
            &over
        } else {
            action
        };
        let ended = action.state.ended() || self.gone || self.finished;
        let unconfirmed = !self.gone && !cancelling && self.unconfirmed_result(action);
        let status_color = if unconfirmed {
            c.attention_text
        } else {
            match action.state {
                SignInState::CodeReceived | SignInState::SigningIn | SignInState::SignedIn => c.ok,
                SignInState::Failed | SignInState::Expired => c.attention_text,
                _ => c.muted,
            }
        };
        let page = self.page();
        let body_lines: Vec<String> = if self.gone {
            vec!["It is no longer under way.".into()]
        } else if cancelling {
            vec!["Waiting for Agent Interface Core to confirm.".into()]
        } else if self.unanswered && !expired && action.next_action == NextAction::ChoosePlan {
            vec![words::PLAN_UNANSWERED.into()]
        } else if unconfirmed || action.state == SignInState::SignedIn {
            self.signed_in_lines(action, runtime)
        } else if action.state == SignInState::Failed {
            vec![words::sign_in_failed(
                action,
                self.renewal_account.is_some() || action.account_id.is_some(),
            )]
        } else if asked && self.renewal_account.is_some() {
            vec![words::which_plan(&self.name)]
        } else {
            vec![words::sign_in_body(action, runtime)]
        };
        let mut card = card
            .child(title(
                self,
                cx,
                if self.gone {
                    "The sign-in ended"
                } else if cancelling {
                    "Cancelling the sign-in"
                } else if unconfirmed {
                    "Result not confirmed"
                } else {
                    words::sign_in_title(action)
                },
            ))
            .children(body_lines.into_iter().map(|text| line(self, cx, text)))
            .children(
                (!self.gone
                    && !cancelling
                    && !unconfirmed
                    // They give their room to the plans.
                    && !asked
                    && (!action.state.ended() || action.state == SignInState::SignedIn))
                    .then(|| self.steps(action, runtime, cx)),
            )
            .children(page.map(|page| self.address(page, cx)))
            .children(self.device_code().map(|code| {
                div()
                    .id("sign-in-user-code")
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(
                        ui::mono_with(selection::text(self, code, cx))
                            .text_color(c.text)
                            .text_size(px(t.size.icon * 1.4)),
                    )
                    .child(
                        ui::button("sign-in-copy", "Copy", Button::Secondary).on_click(
                            cx.listener(|dialog, _, _, cx| dialog.copy_device_code(true, cx)),
                        ),
                    )
                    .when(
                        self.copied.as_deref() == Some(code) && self.copied_page.is_none(),
                        |el| {
                            el.child(
                                ui::text(div().text_color(c.ok), &t.text.meta)
                                    .child(selection::text(self, "Copied to clipboard", cx)),
                            )
                        },
                    )
            }))
            // The account's box gives its room to the plans too.
            .children((!asked).then(|| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(t.space.s2))
                    .px(px(t.space.s10))
                    .py(px(t.space.s8))
                    .rounded(px(t.radius.row))
                    .border(px(t.size.hairline))
                    .border_color(c.line_strong)
                    .child(
                        ui::text(div().text_color(c.text), &t.text.row)
                            .child(selection::text(self, &self.name, cx)),
                    )
                    .child(
                        ui::text(div().text_color(status_color), &t.text.meta).child(
                            selection::text(
                                self,
                                &if self.gone {
                                    format!("{runtime} · ended")
                                } else if unconfirmed {
                                    format!("{runtime} · unconfirmed")
                                } else {
                                    words::sign_in_status(action, runtime)
                                },
                                cx,
                            ),
                        ),
                    )
            }));
        if self.wants_code() {
            if let Some(code) = &self.picked {
                let send = code.clone();
                card = card.child(
                    div()
                        .relative()
                        .flex()
                        .flex_col()
                        .gap(px(t.space.s6))
                        .children(
                            self.sight
                                .as_ref()
                                .map(|(sight, scroll)| sight.answer(false, scroll)),
                        )
                        .child(line(
                            self,
                            cx,
                            "Picked up from the clipboard. Send it to sign in?",
                        ))
                        // All of it, wrapped: every character shown is sent.
                        .child(
                            div()
                                .id("sign-in-picked")
                                .font_family(tokens().font.mono.clone())
                                .text_color(c.text)
                                .child(selection::text(self, code, cx)),
                        )
                        .child(
                            buttons()
                                .child(
                                    ui::button("sign-in-not-this", "Not this", Button::Quiet)
                                        .on_click(cx.listener(|dialog, _, _, cx| {
                                            dialog.picked = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    ui::button_if(
                                        !self.busy,
                                        "sign-in-send-picked",
                                        "Send code",
                                        Button::Primary,
                                    )
                                    .debug_selector(|| "sign-in-send-picked".into())
                                    .when(!self.busy, |el| {
                                        el.on_click(cx.listener(move |dialog, _, _, cx| {
                                            dialog.send_code(send.clone(), cx)
                                        }))
                                    }),
                                ),
                        ),
                );
            } else if let Some((field, _)) = &self.typing {
                let field = field.clone();
                let ready = !self.busy && !field.read(cx).value().trim().is_empty();
                let hint = match self.action().and_then(|action| action.code_format) {
                    Some(CodeFormat::CodeOrCallbackUrl) => "Code or address from the page",
                    _ => "Code from the page",
                };
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(
                            div().flex_1().min_w_0().child(
                                ui::stop_field(
                                    ui::field_frame(self.typing_keyed),
                                    &field.read(cx).focus,
                                )
                                .child(super::super::connections::hinted(&field, hint, cx)),
                            ),
                        )
                        .child(
                            ui::button_if(
                                ready,
                                "sign-in-send-typed",
                                "Send code",
                                Button::Primary,
                            )
                            .when(ready, |el| {
                                el.on_click(cx.listener(move |dialog, _, _, cx| {
                                    let code = field.read(cx).value().trim().to_owned();
                                    dialog.send_code(code, cx)
                                }))
                            }),
                        ),
                );
            } else {
                card = card.child(ui::text(div().text_color(c.muted), &t.text.meta).child(
                    selection::text(
                        self,
                        if self.here() {
                            "If the page shows you a code, copy it and come back. You can confirm it here before sending."
                        } else {
                            "Choose Enter code to finish on the selected machine."
                        },
                        cx,
                    ),
                ));
            }
        }
        card = card.children(self.plan_question(cx));
        let links = ui::text(
            div().flex().flex_wrap().items_center().gap(px(t.space.s14)),
            &t.text.meta,
        )
        .when_some(page, |el, _| {
            el.child(
                ui::link(div().id("sign-in-open-again"))
                    .when(self.stops.is_some(), ui::stop_quiet)
                    .child("Open the page again")
                    .on_click(cx.listener(|dialog, _, _, cx| dialog.open_page(true, cx))),
            )
        })
        .when(self.wants_code() && self.typing.is_none(), |el| {
            el.child(
                ui::link(div().id("sign-in-type-code"))
                    .when(self.stops.is_some(), ui::stop_quiet)
                    .debug_selector(|| "sign-in-type-code".into())
                    .child(if self.here() {
                        "Type the code instead"
                    } else {
                        "Enter code"
                    })
                    .on_click(cx.listener(|dialog, _, window, cx| dialog.type_code(window, cx))),
            )
        })
        .when(!ended, |el| {
            el.child(
                ui::link(div().id("sign-in-cancel-running"))
                    .when(self.stops.is_some(), ui::stop_quiet)
                    .debug_selector(|| "sign-in-cancel-running".into())
                    .text_color(c.attention_text)
                    .child(if self.cancelling {
                        "Cancelling…"
                    } else {
                        "Cancel"
                    })
                    .on_click(cx.listener(|dialog, _, _, cx| dialog.close(cx))),
            )
        });
        card.child(links)
            .children(self.unreachable.then(|| {
                warning(
                    self,
                    cx,
                    "Can't reach Agent Interface Core to follow the sign-in. Trying again.".into(),
                )
            }))
            .children(
                self.note
                    .clone()
                    .map(|text| warning(self, cx, text).debug_selector(|| "sign-in-note".into())),
            )
            .when(ended, |el| {
                el.child(
                    buttons().child(
                        ui::button("sign-in-close", "Close", Button::Quiet)
                            .debug_selector(|| "sign-in-close".into())
                            .on_click(cx.listener(|dialog, _, _, cx| dialog.close(cx))),
                    ),
                )
            })
    }
}

impl Dialog {
    /// The way to `page` where no browser opened it: its address, cut to one
    /// line, and copied whole.
    fn address(&self, page: &str, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        ui::text(
            div()
                .flex()
                .flex_col()
                .gap(px(t.space.s2))
                .text_color(c.muted),
            &t.text.meta,
        )
        .child(selection::text(
            self,
            "No page opened? Copy its address and open it in any browser.",
            cx,
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(t.space.s14))
                .child(ui::mono(page.to_owned()).min_w_0())
                .child(
                    ui::link(div().id("sign-in-copy-page"))
                        .when(self.stops.is_some(), ui::stop_quiet)
                        .debug_selector(|| "sign-in-copy-page".into())
                        .flex_none()
                        .child("Copy address")
                        .on_click(cx.listener(|dialog, _, _, cx| dialog.copy_page(cx))),
                )
                .when(self.copied_page.as_deref() == Some(page), |el| {
                    el.child(div().flex_none().text_color(c.ok).child("Address copied"))
                }),
        )
    }

    /// Whether a code was brought back into the app, sent or not, also while
    /// none can be given. Sending one is all that keeps the steps' sign-in busy.
    fn brought(&self, cx: &gpui::App) -> bool {
        self.busy
            || self.picked.is_some()
            || self
                .typing
                .as_ref()
                .map_or(self.draft.is_some(), |(field, _)| {
                    !field.read(cx).value().trim().is_empty()
                })
    }

    /// A sign-in's three steps, each marked done, current or ahead.
    fn steps(&self, action: &SignIn, runtime: &str, cx: &gpui::App) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let at = words::sign_in_step(action, self.brought(cx));
        let on = words::on_machine(&self.place.name, self.place.local);
        let mut steps = div().flex().flex_col().gap(px(t.space.s4));
        for (n, text) in words::sign_in_steps(action, runtime, &on)
            .into_iter()
            .enumerate()
        {
            let step = if n < at {
                ui::Step::Done
            } else if n == at {
                ui::Step::Current
            } else {
                ui::Step::Ahead
            };
            steps = steps.child(
                div()
                    .when(step == ui::Step::Current, |el| {
                        el.debug_selector(move || format!("sign-in-at-{n}"))
                    })
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(ui::step_dot_still(step))
                    .child(
                        ui::text(
                            div().text_color(if step == ui::Step::Ahead {
                                c.muted
                            } else {
                                c.text
                            }),
                            &t.text.row,
                        )
                        .child(text),
                    ),
            );
        }
        steps
    }
}

fn title(view: &Dialog, cx: &mut Context<Dialog>, text: impl Into<SharedString>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    ui::text(div().text_color(c.text), &t.text.empty_title).child(selection::text(
        view,
        &text.into(),
        cx,
    ))
}

fn line(view: &Dialog, cx: &mut Context<Dialog>, text: impl Into<SharedString>) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    ui::text(div().text_color(c.text_2), &t.text.row).child(selection::text(view, &text.into(), cx))
}

fn warning(view: &Dialog, cx: &mut Context<Dialog>, text: String) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    ui::text(div().text_color(c.attention_text), &t.text.meta)
        .child(selection::text(view, &text, cx))
}

/// The circle of a row to choose, checked on the one `picked`. It stands level
/// with the first line of the row's text.
fn circle(picked: bool) -> gpui::Div {
    let (t, c) = (tokens(), colors());
    let (icon, color) = if picked {
        ("circle-check", c.accent_text)
    } else {
        ("circle", c.muted)
    };
    ui::text(div().flex_shrink_0().flex().items_center(), &t.text.row)
        .child(ui::icon(icon, t.size.icon, color))
        // Text without a word is as tall as a line.
        .child("")
}

fn buttons() -> gpui::Div {
    let t = tokens();
    div()
        .flex()
        .justify_end()
        .gap(px(t.space.s8))
        .pt(px(t.space.s2))
}
