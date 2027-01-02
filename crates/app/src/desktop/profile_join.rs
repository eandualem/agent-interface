//! Settings › Profiles › Join a profile, which first run shows too: this
//! machine joins a profile another machine is home to, with a join code from
//! one of the profile's machines.
//! The code approves the join. Where setup asks for approval all the same,
//! this machine shows its fingerprint for an approver to check.
mod joined;
mod keys;
mod unused;
mod words;

pub(super) use joined::Joined;

use super::{
    components as ui, core_service,
    design::{colors, tokens},
    giving_up,
    name::{NameEvent, NameField},
    onboarding, pro,
    profile_management::Back,
    sandbox_help::SandboxHelp,
};
use crate::profiles::{Client, join::Join};
use agent_interface_roster::{
    joining::Step,
    pro::Feature,
    profiles::{
        operations,
        setup::join::{Action, Event, Outcome, Pending, Request, RootRefusal, named_in},
    },
};
use futures::{StreamExt, channel::mpsc};
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, SharedString, Subscription, Window, div,
    prelude::*, px,
};
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// How often a join is asked again when this machine's service can't be
/// found to follow it.
const ASK_AGAIN: Duration = Duration::from_secs(5);
/// The longest wait before following the service's push stream again.
const RECONNECT: Duration = Duration::from_secs(30);
/// How many times a page that closed tries to give its join up.
const ABANDON_TRIES: u32 = 6;

enum Stage {
    /// No join was started: the join code is asked for.
    Asking,
    /// The join isn't waiting for approval yet; `name` is the profile's.
    Joining { name: SharedString },
    /// Core is older than the supported minimum and stopped before beginning the
    /// join: nothing is followed or given up, and Try again checks again.
    TooOld {
        name: SharedString,
        line: SharedString,
    },
    /// An approver checks the fingerprint and answers.
    Waiting(Pending),
    /// This machine is a machine of the profile called `name` now; `profile`
    /// is its ID, when it is served here and so can be opened.
    Joined {
        name: SharedString,
        profile: Option<String>,
        /// It was one before the join, which changed nothing.
        already: bool,
    },
    /// The join ended without that, or can't go on.
    Ended {
        title: SharedString,
        note: SharedString,
        /// Core could not begin the join. Start again can offer the unused code.
        keep_code: bool,
        /// It needs Pro: on the profile's home for a machine, here for a
        /// second profile.
        pro: Option<Feature>,
        /// It couldn't go through, and the note says why.
        failed: bool,
        /// Core refused it over a workspace root: the join starts anew once
        /// one is typed here or set where it is missing.
        root: Option<RootAsk>,
    },
}

const COULDNT_JOIN: &str = "Couldn't join";

/// What a join refused over a workspace root waits for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RootAsk {
    /// A folder for the profile's work on this machine, typed here.
    Here,
    /// A root set on the profile or machine the note names.
    Elsewhere,
}

/// What a worker reports.
enum Update {
    /// What the join or its cancellation, as the action says, came back with.
    Ran(Action, Result<Box<Event>, SharedString>),
    /// Core began no join: see [`Stage::TooOld`].
    TooOld(SharedString),
    /// The join changed on this machine's service to this step and
    /// exchange, or, from a timer, may have changed.
    Changed(Option<(Step, Option<String>)>),
}

pub(super) struct Pane {
    client: Client,
    stage: Stage,
    join: Option<Arc<Join>>,
    /// A note under the current stage, such as a failed request.
    note: Option<SharedString>,
    /// A request is running.
    busy: bool,
    /// Counts the joins this page started or left; a worker's update
    /// for an earlier one changes nothing.
    generation: u64,
    /// The last request came back without saying where the join stands: it is
    /// sent again by itself.
    unanswered: bool,
    /// It came back with Core's word that it can't take the join on yet.
    not_yet: bool,
    /// The join changed while a request ran: ask again once it ends.
    changed: bool,
    /// The person gave the join up: every ask is the cancellation until it
    /// is answered.
    cancelling: bool,
    /// A cancellation came back without an answer: Back leaves at once.
    cancel_unanswered: bool,
    /// Leave once the cancellation is answered, as Back asked.
    leaving: bool,
    /// False once the join being followed ends or is left.
    following: Arc<AtomicBool>,
    /// The one pending ask after a request that got no answer.
    retry: Option<gpui::Task<()>>,
    /// False once the page closes: workers stop.
    live: Arc<AtomicBool>,
    /// Whether the join under way goes to Core, settled once by whoever is first: its
    /// worker, with the version read, or the person who gives it up before that.
    sent: Arc<OnceLock<bool>>,
    sender: mpsc::UnboundedSender<(u64, Update)>,
    _released: gpui::Subscription,
    /// The field a join code is typed in, made when the page asks for one.
    code: Option<(gpui::Entity<NameField>, gpui::Subscription)>,
    /// The last join's code, and its profile's name: Check again, or Pro
    /// coming on, starts it anew.
    started: Option<(String, SharedString)>,
    /// The Pro card's code field and its word that Pro is on, made the
    /// first time the card shows.
    pro: Option<(Entity<NameField>, Subscription)>,
    /// The field for the folder of the profile's work: before a join starts,
    /// and again once Core refused the folder. Every join carries one.
    root: Option<(Entity<NameField>, Subscription)>,
    /// The folder last put in that field for the person; none once they
    /// wrote or chose one, which then stays.
    suggested: Option<String>,
    /// Whether that field took the keys since Core asked for a folder.
    root_focused: bool,
    /// First run shows it: that draws the title and line, and goes on by
    /// itself once this machine has joined.
    first_run: bool,
    /// First run waits for the person to go on, as the page has something to
    /// say about the join that went through.
    waits: bool,
    /// What this computer lacks to sandbox an agent, asked as the join is sent.
    /// Each join has its own.
    sandbox: Option<(Entity<SandboxHelp>, Subscription)>,
    /// What the keyboard reaches in first run, which owns them.
    stops: Option<ui::Stops>,
    /// This machine's only profile, where nobody used it.
    unused: unused::Unused,
    /// The library of the window Settings is over; none is the default one,
    /// which decides how the app starts.
    pub library: Option<std::path::PathBuf>,
    /// The PATH a new terminal has; a test says which. Call on a worker.
    login_path: fn() -> String,
    pub focus: FocusHandle,
}

/// Show the workspace of the profile just joined, by its ID and name.
#[derive(Clone)]
pub(super) struct OpenWorkspace(pub String, pub String);

impl EventEmitter<Back> for Pane {}
impl EventEmitter<OpenWorkspace> for Pane {}

impl Drop for Pane {
    /// A page closed with a join in progress, by another Settings tab or the
    /// window closing, gives it up, so nothing joins unseen.
    fn drop(&mut self) {
        self.give_up_in_background();
    }
}

impl Pane {
    pub fn new(client: Client, cx: &mut Context<Self>) -> Self {
        let (sender, mut receiver) = mpsc::unbounded::<(u64, Update)>();
        cx.spawn(async move |this, cx| {
            while let Some((generation, update)) = receiver.next().await {
                let applied = this.update(cx, |pane, cx| {
                    if generation == pane.generation {
                        pane.apply(update, cx);
                    }
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
        giving_up::on_quit(cx, Self::give_up_in_background);
        Self {
            client,
            stage: Stage::Asking,
            join: None,
            note: None,
            busy: false,
            generation: 0,
            unanswered: false,
            not_yet: false,
            changed: false,
            cancelling: false,
            cancel_unanswered: false,
            leaving: false,
            following: Arc::new(AtomicBool::new(false)),
            retry: None,
            live: Arc::new(AtomicBool::new(true)),
            sent: Arc::default(),
            sender,
            code: None,
            started: None,
            pro: None,
            root: None,
            suggested: Some(String::new()),
            root_focused: false,
            first_run: false,
            waits: false,
            sandbox: None,
            stops: None,
            unused: Default::default(),
            library: None,
            login_path: onboarding::probe::login_path,
            focus: cx.focus_handle(),
            // Dropped by another Settings tab or the window closing, the held
            // sign-in goes too.
            _released: cx.on_release({
                let key = format!("join:{}", cx.entity_id());
                move |_, cx| pro::let_go(&key, cx)
            }),
        }
    }

    /// The same page, as a screen of first run, whose `stops` it adds to.
    pub fn for_first_run(client: Client, stops: ui::Stops, cx: &mut Context<Self>) -> Self {
        let mut page = Self::new(client, cx);
        page.first_run = true;
        page.stops = Some(stops);
        page
    }

    /// What takes the keys once nothing is over the page any more; `None`
    /// while they are on it.
    pub fn wants_keys(&self, window: &Window, cx: &gpui::App) -> Option<FocusHandle> {
        (!self.focus.contains_focused(window, cx)).then(|| match &self.code {
            Some((field, _)) => field.read(cx).focus.clone(),
            None => self.focus.clone(),
        })
    }

    /// Stop this page's workers and give a join in progress up from a
    /// thread of its own, once.
    fn give_up_in_background(&mut self) {
        self.following.store(false, Ordering::Release);
        self.live.store(false, Ordering::Release);
        if self.join_live()
            && *self.sent.get_or_init(|| false)
            && let Some(join) = self.join.take()
        {
            let held = giving_up::Held::hold();
            std::thread::spawn(move || abandon(&join, held));
        }
    }

    /// Whether a join was started and hasn't ended.
    pub(super) fn join_live(&self) -> bool {
        self.join.is_some()
            && !matches!(
                self.stage,
                Stage::TooOld { .. } | Stage::Joined { .. } | Stage::Ended { .. }
            )
    }

    /// Leave a join that ended and ask for a code again.
    fn start_over(&mut self, cx: &mut Context<Self>) {
        if self.join_live() {
            return;
        }
        self.let_go(cx);
        self.generation += 1;
        self.retry = None;
        self.following.store(false, Ordering::Release);
        if !matches!(
            self.stage,
            Stage::Ended {
                keep_code: true,
                ..
            }
        ) {
            self.started = None;
        }
        self.stage = Stage::Asking;
        self.join = None;
        self.note = None;
        (self.busy, self.changed, self.cancelling) = (false, false, false);
        cx.notify();
    }

    /// Check again, or Pro came on: the join that ended for want of Pro
    /// starts anew, as a new request.
    fn again(&mut self, cx: &mut Context<Self>) {
        if self.join_live() || self.busy {
            return;
        }
        let Some((code, name)) = self.started.clone() else {
            return;
        };
        if let Some(request) = self.request(&code, cx) {
            self.begin(request, name, cx);
        }
    }

    /// The join by `code`, with the folder typed for the profile's work, or a
    /// note about the folder.
    fn request(&mut self, code: &str, cx: &mut Context<Self>) -> Option<Request> {
        let root = self
            .root
            .as_ref()
            .map(|(field, _)| field.read(cx).value().trim().to_owned())
            .unwrap_or_default();
        let id = uuid::Uuid::now_v7().simple().to_string();
        let made = if root.is_empty() {
            Err("Type or choose a folder for this profile\u{2019}s work.".into())
        } else {
            Request::join_in(&id, code, Some(&root)).map_err(|_| root_error(&root))
        };
        made.inspect_err(|note: &SharedString| self.note = Some(note.clone()))
            .inspect_err(|_| cx.notify())
            .ok()
    }

    /// Suggest a folder for the profile `name`, unless the person wrote or
    /// chose one.
    fn suggest_folder(&mut self, name: Option<&str>, cx: &mut Context<Self>) {
        let (Some((field, _)), Some(_), Some(home)) = (&self.root, &self.suggested, home()) else {
            return;
        };
        let folder = suggested_folder(&home, name);
        field.update(cx, |field, cx| field.set_value(&folder, cx));
        self.suggested = Some(folder);
    }

    /// Choose the folder in the system's own panel.
    fn choose_folder(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let Some(folder) = picked(chosen.await) else {
                return;
            };
            let _ = this.update(cx, |pane, cx| pane.take_folder(folder, cx));
        })
        .detach();
    }

    /// Put the folder chosen in the field, or say why it can't be used: the
    /// field then keeps what it held.
    fn take_folder(&mut self, folder: Result<String, &'static str>, cx: &mut Context<Self>) {
        if self.join_live() {
            return;
        }
        self.note = match (folder, &self.root) {
            (Ok(folder), Some((field, _))) => {
                // The person's own, even where it is the one suggested.
                self.suggested = None;
                field.update(cx, |field, cx| field.set_value(&folder, cx));
                None
            }
            (Ok(_), None) => None,
            (Err(why), _) => Some(why.into()),
        };
        cx.notify();
    }

    /// The folder for the profile's work: what it is for, the field and the
    /// system's folder panel.
    fn folder_field(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = tokens();
        let field = self.root.as_ref().map(|(field, _)| field.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .pt(px(t.space.s8))
            .child(ui::group_title(
                "Folder for this profile\u{2019}s work",
                "Agents of this profile work inside this folder on this computer. Each profile has its own.",
            ))
            .children(field.map(|field| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(
                        div().flex_1().min_w_0().child(
                            ui::stop_field(
                                ui::setup_field(field.read(cx).focus.is_focused(window)),
                                &field.read(cx).focus,
                            )
                            .debug_selector(|| "join-folder".into())
                            .child(field.clone()),
                        ),
                    )
                    .child(
                        ui::button("join-folder-choose", "Choose\u{2026}", ui::Button::Secondary)
                            .on_click(cx.listener(|pane, _, _, cx| pane.choose_folder(cx))),
                    )
            }))
    }

    /// This page's join, held in the app's Pro session.
    fn key(&self, cx: &Context<Self>) -> SharedString {
        format!("join:{}", cx.entity_id()).into()
    }

    /// The join held for after sign-in is let go, and its sign-in stopped.
    fn let_go(&mut self, cx: &mut Context<Self>) {
        pro::let_go(&self.key(cx), cx);
    }

    /// Pro is on: the held join starts anew.
    fn resume_held(&mut self, cx: &mut Context<Self>) {
        if !matches!(
            self.stage,
            Stage::Ended {
                pro: Some(Feature::SecondProfile),
                ..
            }
        ) {
            return;
        }
        pro::session(cx).update(cx, |s, cx| s.release(cx));
        self.again(cx);
    }

    /// The Pro card for serving a second profile, with `name` held.
    fn pro_card(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if self.pro.is_none() {
            let (key, session) = (self.key(cx), pro::session(cx));
            let resume = cx.subscribe(&session, move |pane, _, pro::Resume(held), cx| {
                if *held == key {
                    pane.resume_held(cx);
                }
            });
            let field = pro::code_field(window, cx);
            self.field_stop(&field, cx);
            self.pro = Some((field, resume));
        }
        let mut gate = pro::Gate::new(self.key(cx), Feature::SecondProfile).holding(
            format!("This machine joins {name} as soon as you are signed in with Pro."),
            format!("Joining {name}\u{2026}"),
            "Nothing was joined yet.",
            (format!("This machine can join {name} now."), "Join"),
        );
        gate.title = "Serve a second profile".into();
        gate.line =
            format!("This machine already serves a profile. Serving {name} too is part of Pro.")
                .into();
        let actions = pro::Actions {
            not_now: Some(pro::hook(cx, Self::start_over)),
            resume: Some(pro::hook(cx, Self::resume_held)),
            ..Default::default()
        };
        let (code, _) = self.pro.as_ref()?;
        pro::card(&gate, code, &actions, window, cx)
    }

    /// Start the join `request` to the profile called `name`.
    fn begin(&mut self, request: Request, name: SharedString, cx: &mut Context<Self>) {
        self.generation += 1;
        self.code = None;
        // A new join starts clean: a Cancel pressed during an earlier one
        // must not turn this one's first request into a cancel.
        self.retry = None;
        (self.busy, self.changed, self.cancelling, self.leaving) = (false, false, false, false);
        (self.unanswered, self.not_yet, self.cancel_unanswered) = (false, false, false);
        self.join = Some(Arc::new(Join::new(&self.client, request)));
        self.sent = Arc::default();
        self.stage = Stage::Joining { name };
        self.note = None;
        self.ask(cx);
        self.ask_sandbox(cx);
        self.follow();
    }

    #[cfg(test)]
    pub(super) fn joined(&self) -> Option<&str> {
        match &self.stage {
            Stage::Joined { name, .. } => Some(name.as_ref()),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn back_for_test(&mut self, cx: &mut Context<Self>) {
        self.back(cx);
    }

    /// Join with the code typed: the code approves the join, so there is no
    /// fingerprint to check.
    fn start_code(&mut self, cx: &mut Context<Self>) {
        if !code_allowed(&self.stage) || self.join_live() || self.busy || self.removing() {
            return;
        }
        let Some((field, _)) = &self.code else {
            return;
        };
        let code = field.read(cx).value().trim().to_owned();
        if code.is_empty() {
            return;
        }
        let name: SharedString = named_in(&code).map_or("the profile".into(), Into::into);
        // Any request ID of the form setup takes.
        let id = uuid::Uuid::now_v7().simple().to_string();
        if Request::join(&id, &code).is_err() {
            self.note = Some("That isn\u{2019}t a join code.".into());
            cx.notify();
            return;
        }
        if let Some(request) = self.request(&code, cx) {
            self.started = Some((code, name.clone()));
            self.begin(request, name, cx);
        }
    }

    /// Send the join once, or its cancellation once the person gave it up;
    /// while a request runs, ask again when it ends.
    fn ask(&mut self, cx: &mut Context<Self>) {
        let Some(join) = self.join.clone() else {
            return;
        };
        if self.busy {
            self.changed = true;
            return;
        }
        let action = if self.cancelling {
            Action::Cancel
        } else {
            Action::Join
        };
        self.busy = true;
        self.changed = false;
        self.retry = None;
        let (live, sender, generation) = (self.live.clone(), self.sender.clone(), self.generation);
        // Core's version is checked only before the join is first sent: one that
        // may have reached Core is followed and cancelled whatever runs there now.
        let sent = self.sent.clone();
        let check_version = sent.get().is_none();
        let client = self.client.clone();
        cx.background_executor()
            .spawn(async move {
                let update = if check_version
                    && let Some(line) = core_service::too_old(client.program(), &client.path_env())
                {
                    Update::TooOld(line.into())
                } else if !*sent.get_or_init(|| true) {
                    // Given up meanwhile: the page has left this join.
                    return;
                } else {
                    let ran = join.run(action, &|| live.load(Ordering::Acquire), &mut |_| {});
                    Update::Ran(
                        action,
                        ran.map(Box::new).map_err(|_| {
                            SharedString::from(
                                "Couldn't reach Agent Interface Core on this machine.",
                            )
                        }),
                    )
                };
                let _ = sender.unbounded_send((generation, update));
            })
            .detach();
        cx.notify();
    }

    /// Follow the join on this machine's service on a thread of its own, so a
    /// step the owner takes shows at once. A broken stream is followed again
    /// after a growing wait, and asks once meanwhile; with no service to
    /// follow, the join is asked again on a timer.
    fn follow(&mut self) {
        let Some(join) = self.join.clone() else {
            return;
        };
        self.following.store(false, Ordering::Release);
        self.following = Arc::new(AtomicBool::new(true));
        let (live, mine, sender) = (
            self.live.clone(),
            self.following.clone(),
            self.sender.clone(),
        );
        let generation = self.generation;
        std::thread::spawn(move || {
            let following = || live.load(Ordering::Acquire) && mine.load(Ordering::Acquire);
            let changed = |seen: Option<(Step, Option<String>)>| {
                sender
                    .unbounded_send((generation, Update::Changed(seen)))
                    .is_ok()
            };
            let id = join.join_id().to_owned();
            let Some(machine) = join.machine() else {
                while wait(ASK_AGAIN, &following) && changed(None) {}
                return;
            };
            let mut last: Option<(Step, Option<String>)> = None;
            let mut backoff = Duration::from_secs(1);
            while following() {
                let mut heard = false;
                let _ = machine.watch(&following, &mut |progress| {
                    heard = true;
                    let seen = Some((progress.step.clone(), progress.exchange.clone()));
                    if progress.join_id == id && last != seen {
                        last = seen.clone();
                        changed(seen);
                    }
                });
                // A stream that worked waits the least before it is followed again.
                if heard {
                    backoff = Duration::from_secs(1);
                }
                // Ask once the stream broke, and again once it is followed
                // anew: a service that restarted may know the join no more,
                // and its stream then says nothing about it.
                if !following() || !changed(None) || !wait(backoff, &following) || !changed(None) {
                    break;
                }
                backoff = (backoff * 2).min(RECONNECT);
            }
        });
    }

    /// Send the same request again. Where Core was too old, refresh the login
    /// shell's PATH first and re-check the same Core executable with that PATH
    /// before retrying. Cancel, Back and closing drop the wait for it.
    fn try_again(&mut self, cx: &mut Context<Self>) {
        let Stage::TooOld { name, .. } = &self.stage else {
            self.ask(cx);
            return;
        };
        if self.busy {
            return;
        }
        self.busy = true;
        let (name, read) = (name.clone(), self.login_path);
        let path = cx.background_executor().spawn(async move { read() });
        self.retry = Some(cx.spawn(async move |this, cx| {
            let path = path.await;
            let _ = this.update(cx, |pane, cx| {
                pane.busy = false;
                pane.use_path(path, cx);
                pane.stage = Stage::Joining { name };
                pane.ask(cx);
                pane.follow();
            });
        }));
        cx.notify();
    }

    /// Run Core with this PATH from now on, for the join under way too.
    fn use_path(&mut self, path: String, cx: &mut Context<Self>) {
        self.client = self.client.with_path(path.into());
        let join = self.join.as_ref();
        self.join = join.map(|join| Arc::new(join.with_client(&self.client)));
        if let Some((sandbox, _)) = &self.sandbox {
            let client = self.client.clone();
            sandbox.update(cx, |sandbox, _| sandbox.set_client(client));
        }
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if matches!(self.stage, Stage::TooOld { .. }) {
            self.start_over(cx);
            return;
        }
        if !self.join_live() {
            return;
        }
        if !*self.sent.get_or_init(|| false) {
            // Core knows of no join, and none is sent any more.
            self.join = None;
            let leaving = std::mem::take(&mut self.leaving);
            self.start_over(cx);
            if leaving {
                self.leave(cx);
            }
            return;
        }
        self.cancelling = true;
        // The page's line says so. Why the join isn't through is no matter now;
        // the way out after a cancellation without an answer is.
        if !self.cancel_unanswered {
            self.note = None;
        }
        self.ask(cx);
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        // A join in progress is given up first; the page leaves once
        // Agent Interface Core answers. After a cancellation that got no answer,
        // and pressed again, it leaves anyway, and closing keeps trying in the
        // background.
        if self.join_live() && !self.leaving && !self.cancel_unanswered {
            self.leaving = true;
            self.cancel(cx);
        } else {
            self.leave(cx);
        }
    }

    fn leave(&mut self, cx: &mut Context<Self>) {
        self.let_go(cx);
        self.retry = None;
        self.following.store(false, Ordering::Release);
        self.live.store(false, Ordering::Release);
        cx.emit(Back);
    }

    fn apply(&mut self, update: Update, cx: &mut Context<Self>) {
        match update {
            Update::Ran(action, ran) => {
                self.busy = false;
                self.not_yet = false;
                let answered = match ran {
                    Ok(event) => self.settle(*event),
                    Err(message) => {
                        self.note = Some(message);
                        false
                    }
                };
                self.unanswered = !answered;
                if self.cancelling && !answered {
                    match action {
                        Action::Cancel => {
                            self.cancel_unanswered = true;
                            self.note = self.note.take().map(|note| still_given_up(&note));
                            // It is sent again after a pause, whatever came meanwhile.
                            self.changed = false;
                        }
                        // The cancellation goes out now: no reason for a join
                        // that is being given up.
                        Action::Join => self.note = None,
                    }
                }
                // A join still in progress that got no answer is asked
                // again shortly, as a step the stream already showed won't
                // show again.
                if !answered && self.join_live() && !self.changed {
                    self.retry_soon(cx);
                }
                if !self.join_live() {
                    self.retry = None;
                    self.following.store(false, Ordering::Release);
                    self.changed = false;
                    // Back leaves once the join is given up, but stays to
                    // show a join that completed first.
                    if self.leaving && !matches!(self.stage, Stage::Joined { .. }) {
                        self.leave(cx);
                        return;
                    }
                    self.leaving = false;
                    if matches!(self.stage, Stage::Joined { .. }) {
                        self.landed(cx);
                    }
                } else if self.changed {
                    self.ask(cx);
                }
            }
            Update::TooOld(line) => {
                self.stage = Stage::TooOld {
                    name: self.profile_name().into(),
                    line,
                };
                self.note = None;
                self.following.store(false, Ordering::Release);
                (self.busy, self.changed) = (false, false);
                (self.unanswered, self.not_yet, self.cancel_unanswered) = (false, false, false);
                // Back or Cancel was pressed before this answer came.
                let cancelling = std::mem::take(&mut self.cancelling);
                if std::mem::take(&mut self.leaving) {
                    self.leave(cx);
                } else if cancelling {
                    self.start_over(cx);
                }
            }
            Update::Changed(seen) => {
                // A step the page already shows needs no new ask.
                let shown = match (&self.stage, &seen) {
                    (Stage::Waiting(pending), Some((Step::WaitingForApproval, exchange))) => {
                        exchange.as_deref() == Some(pending.exchange.as_str())
                    }
                    _ => false,
                };
                if self.join_live() && !(shown && !self.cancelling) {
                    self.ask(cx);
                }
            }
        }
        cx.notify();
    }

    /// Ask again after a pause: one pending ask at most, dropped when the
    /// page asks, looks again, leaves or the join ends.
    fn retry_soon(&mut self, cx: &mut Context<Self>) {
        self.retry = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ASK_AGAIN).await;
            let _ = this.update(cx, |pane, cx| {
                pane.retry = None;
                if pane.join_live() {
                    pane.ask(cx);
                }
            });
        }));
    }

    /// Move to what a result says; false when it said nothing new.
    fn settle(&mut self, event: Event) -> bool {
        let code = event.code.as_deref();
        if let Some(line) = core_service::update_message(
            &event.status,
            code,
            event.retry.as_deref(),
            event.message.as_deref(),
        ) {
            self.note = Some(line.into());
            self.not_yet = true;
            return false;
        }
        let waiting = code == Some("service_unavailable");
        match after(event, &self.profile_name(), self.cancelling) {
            Ok(stage) => {
                if self.cancelling && !matches!(stage, Stage::Joined { .. } | Stage::Ended { .. }) {
                    // Still in progress: the cancellation is asked again.
                    self.changed = true;
                } else {
                    self.note = None;
                }
                self.stage = stage;
                true
            }
            Err(note) => {
                self.note = Some(note);
                self.not_yet = waiting;
                false
            }
        }
    }

    fn profile_name(&self) -> String {
        match &self.stage {
            Stage::Joining { name } | Stage::TooOld { name, .. } => name.to_string(),
            Stage::Waiting(pending) => pending.profile_name.clone(),
            _ => "the profile".into(),
        }
    }
}

/// `note` on a cancellation that got no answer, with the way out of the page.
fn still_given_up(note: &str) -> SharedString {
    let end = if note.ends_with(['.', '!', '?', '\u{2026}']) {
        ""
    } else {
        "."
    };
    format!("{note}{end} Back leaves this page; the join is given up in the background.").into()
}

/// Give `join` up for a page that closed: send the cancellation until it is
/// answered, a few times at most. Quitting waits for the first attempt, which
/// is what `held` is for.
fn abandon(join: &Join, held: giving_up::Held) {
    let mut held = Some(held);
    for _ in 0..ABANDON_TRIES {
        let answered = join
            .run(Action::Cancel, &|| true, &mut |_| {})
            .is_ok_and(|event| !matches!(event.outcome, Some(Outcome::Other) | None));
        drop(held.take());
        if answered {
            return;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Wait `period` while `going`; false when it stopped.
fn wait(period: Duration, going: &dyn Fn() -> bool) -> bool {
    let step = Duration::from_millis(250);
    let mut waited = Duration::ZERO;
    while waited < period {
        if !going() {
            return false;
        }
        std::thread::sleep(step);
        waited += step;
    }
    going()
}

impl Render for Pane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.stops.clone() {
            Some(stops) => stops.draw(cx, |cx| self.page(window, cx)),
            None => self.page(window, cx),
        }
    }
}

impl Pane {
    fn page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        self.look_for_unused(cx);
        let (t, c) = (tokens(), colors());
        let name = match &self.started {
            Some((_, name)) => name.clone(),
            None => "the profile".into(),
        };
        let held = match &self.stage {
            Stage::Ended {
                pro: Some(Feature::SecondProfile),
                ..
            } => self.pro_card(&name, window, cx),
            _ => None,
        };
        if self.root.is_none() {
            let field = cx.new(|cx| NameField::bare("", window, cx));
            let events = cx.subscribe(&field, |pane, _, event, cx| match event {
                NameEvent::Save if code_allowed(&pane.stage) => pane.start_code(cx),
                NameEvent::Save => pane.again(cx),
                NameEvent::Cancel if !pane.under_way() => pane.back(cx),
                NameEvent::Cancel => {}
                NameEvent::Changed(folder) => {
                    if pane.suggested.as_ref() != Some(folder) {
                        pane.suggested = None;
                    }
                    if pane.note.take().is_some() {
                        cx.notify();
                    }
                }
            });
            self.field_stop(&field, cx);
            self.root = Some((field, events));
            self.suggest_folder(None, cx);
        }
        if code_allowed(&self.stage) && self.code.is_none() {
            let (code, _) = self.started.take().unwrap_or_default();
            let field = cx.new(|cx| {
                let mut field = NameField::bare(&code, window, cx);
                field.select_all(cx);
                field
            });
            let events = cx.subscribe(&field, |pane, _, event, cx| match event {
                NameEvent::Save => pane.start_code(cx),
                NameEvent::Cancel if !pane.removing() => pane.back(cx),
                NameEvent::Cancel => {}
                NameEvent::Changed(code) => {
                    pane.suggest_folder(named_in(code).as_deref(), cx);
                    pane.note = None;
                    cx.notify();
                }
            });
            self.field_stop(&field, cx);
            window.focus(&field.read(cx).focus.clone(), cx);
            self.code = Some((field, events));
        }
        let asked = matches!(
            self.stage,
            Stage::Ended {
                root: Some(RootAsk::Here),
                ..
            }
        );
        if asked != std::mem::replace(&mut self.root_focused, asked)
            && asked
            && let Some((field, _)) = &self.root
        {
            window.focus(&field.read(cx).focus.clone(), cx);
        }
        let mut page = div()
            .track_focus(&self.focus)
            // Esc goes back, but never gives a join in progress up: Back
            // and Cancel do that.
            .on_key_down(cx.listener(|pane, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    if !pane.under_way() && !pane.stays_joined() {
                        pane.back(cx);
                    }
                    cx.stop_propagation();
                }
                pane.main_key(event, window, cx);
            }))
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .when(!self.first_run, |page| {
                let ready = !self.removing();
                page.child(
                    div().flex().child(
                        ui::button_if(ready, "join-back", "Back", ui::Button::Secondary)
                            .when(ready, |button| {
                                button.on_click(cx.listener(|pane, _, _, cx| pane.back(cx)))
                            }),
                    ),
                )
                .children(
                    self.words()
                        .map(|(title, line)| ui::group_title(title, line)),
                )
            });
        match &self.stage {
            Stage::Asking => {
                page = page.children(self.unused_part(cx));
                if let Some((field, _)) = &self.code {
                    let ready = !field.read(cx).value().trim().is_empty() && !self.removing();
                    // Settings has the page's title right over the field.
                    page = page.when(self.first_run, |page| {
                        let label = ui::text(div().text_color(c.muted), &t.text.meta);
                        page.child(label.child("Join code"))
                    });
                    page = page.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(t.space.s8))
                            .child(
                                div().flex_1().min_w_0().child(
                                    ui::stop_field(
                                        ui::setup_field(field.read(cx).focus.is_focused(window)),
                                        &field.read(cx).focus,
                                    )
                                    .debug_selector(|| "join-code".into())
                                    .child(field.clone()),
                                ),
                            )
                            // First run has its button under the folder.
                            .when(!self.first_run, |row| {
                                row.child(
                                    ui::button_if(
                                        ready,
                                        "join-code-start",
                                        "Join",
                                        ui::Button::Primary,
                                    )
                                    .when(ready, |button| {
                                        button.on_click(
                                            cx.listener(|pane, _, _, cx| pane.start_code(cx)),
                                        )
                                    }),
                                )
                            }),
                    );
                }
                if let Some(name) = self
                    .code
                    .as_ref()
                    .and_then(|(field, _)| named_in(field.read(cx).value()))
                {
                    page = page.child(ui::group_note(format!("This code joins {name}.")));
                }
                page = page.child(self.folder_field(window, cx));
                if self.first_run {
                    let typed = self.code.as_ref();
                    let ready =
                        typed.is_some_and(|(field, _)| !field.read(cx).value().trim().is_empty());
                    page = page.child(div().pt(px(t.space.s8)).child(
                        ui::setup_button("join-code-start", "Join", ready, false).when(
                            ready,
                            |button| {
                                button.on_click(cx.listener(|pane, _, _, cx| pane.start_code(cx)))
                            },
                        ),
                    ));
                }
            }
            Stage::Joining { .. } | Stage::TooOld { .. } => {
                if self.busy {
                    page = page.child(ui::group_note("Working…"));
                }
                let copy = match &self.stage {
                    Stage::TooOld { line, .. } => Some(ui::copy_reason(
                        "join-reason-copy",
                        "Copy the reason",
                        line.clone(),
                    )),
                    _ => None,
                };
                page = page.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(t.space.s8))
                        .when(!self.busy && !self.cancelling, |row| {
                            row.child(
                                ui::button("join-retry", "Try again", ui::Button::Secondary)
                                    .debug_selector(|| "join-retry".into())
                                    .on_click(cx.listener(|pane, _, _, cx| pane.try_again(cx))),
                            )
                        })
                        .child(
                            ui::button("join-cancel", "Cancel", ui::Button::Secondary)
                                .on_click(cx.listener(|pane, _, _, cx| pane.cancel(cx))),
                        )
                        .children(copy),
                );
            }
            Stage::Waiting(pending) => {
                page = page.child(fingerprint(&pending.fingerprint)).child(
                    div().flex().child(
                        ui::button("join-cancel", "Cancel", ui::Button::Secondary)
                            .on_click(cx.listener(|pane, _, _, cx| pane.cancel(cx))),
                    ),
                )
            }
            // This machine's own plan: the card signs in, then joins.
            Stage::Ended {
                pro: Some(Feature::SecondProfile),
                ..
            } => {
                page = match held {
                    Some(card) => page.child(card),
                    // Pro is on, yet the join was refused: ask again.
                    None => page
                        .child(ui::group_title(
                            "Serve a second profile",
                            format!(
                                "This machine already serves a profile. Serving {name} too is part of Pro."
                            ),
                        ))
                        .child(again_or_cancel(cx)),
                }
            }
            // The plan lives on the profile's home: this machine says where
            // to start Pro, and asks again when told.
            Stage::Ended { pro: Some(_), .. } => {
                let home = words::HOME;
                page = page
                    .child(steps([
                        format!(
                            "On {home}, open Settings \u{203a} Profiles, choose {name}, then Get a join code."
                        ),
                        "Start Pro there when it asks.".into(),
                        "Come back here and choose Check again.".into(),
                    ]))
                    .child(again_or_cancel(cx))
                    .child(ui::group_note(
                        "Your join code is kept, so there is nothing to start over.",
                    ));
            }
            Stage::Ended {
                root: Some(ask), ..
            } => {
                if *ask == RootAsk::Here {
                    page = page.child(self.folder_field(window, cx));
                }
                page = page
                    .child(
                        div()
                            .flex()
                            .gap(px(t.space.s8))
                            .child(
                                ui::button(
                                    "join-root-again",
                                    if *ask == RootAsk::Here {
                                        "Join with this folder"
                                    } else {
                                        "Check again"
                                    },
                                    ui::Button::Primary,
                                )
                                .on_click(cx.listener(|pane, _, _, cx| pane.again(cx))),
                            )
                            .child(
                                ui::button("join-root-cancel", "Cancel", ui::Button::Secondary)
                                    .on_click(cx.listener(|pane, _, _, cx| pane.start_over(cx))),
                            ),
                    )
                    .child(ui::group_note(
                        "Your join code is kept, so there is nothing to start over.",
                    ));
            }
            Stage::Joined { name, .. } if self.first_run => {
                // It goes on by itself, unless there is something to read.
                if self.waits {
                    let label = format!("Open {name}");
                    page = page.child(
                        ui::setup_button("join-go-on", label, self.opens(cx), false)
                            .debug_selector(|| "join-go-on".into())
                            .on_click(cx.listener(|pane, _, _, cx| pane.go_on(cx))),
                    );
                }
                page = page.children(self.sandbox_place(cx));
            }
            Stage::Joined { name, profile, .. } => {
                if let Some(profile) = profile {
                    let open = OpenWorkspace(profile.clone(), name.to_string());
                    let (ready, label) = (self.opens(cx), format!("Open {name}"));
                    page = page.child(
                        div().flex().child(
                            ui::button_if(ready, "join-open", label, ui::Button::Primary)
                                .debug_selector(|| "join-open".into())
                                .when(ready, |button| {
                                    button.on_click(
                                        cx.listener(move |_, _, _, cx| cx.emit(open.clone())),
                                    )
                                }),
                        ),
                    );
                }
                page = page.children(self.sandbox_place(cx));
            }
            Stage::Ended {
                pro: None,
                root: None,
                note,
                failed,
                ..
            } => {
                let copy = failed
                    .then(|| ui::copy_reason("join-reason-copy", "Copy the reason", note.clone()));
                page = page.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(t.space.s8))
                        .child(
                            ui::button("join-again", "Start again", ui::Button::Secondary)
                                .on_click(cx.listener(|pane, _, _, cx| pane.start_over(cx))),
                        )
                        .children(copy),
                );
            }
        }
        if self.busy && matches!(self.stage, Stage::Waiting(_)) {
            page = page.child(ui::group_note("Working…"));
        }
        if let Some(note) = &self.note {
            let colour = if self.note_is_quiet() {
                c.muted
            } else {
                c.attention_text
            };
            page = page.child(div().text_color(colour).child(note.clone()));
            // What the app says of a field is nothing to pass on.
            let asked = matches!(self.stage, Stage::Joining { .. } | Stage::Waiting(_));
            if asked && !self.note_is_quiet() {
                let copy = ui::copy_reason("join-note-copy", "Copy", note.clone());
                page = page.child(div().flex().child(copy));
            }
        }
        if !self.first_run {
            return page.into_any_element();
        }
        // A machine that has joined has nothing to go back to.
        let back = (!matches!(self.stage, Stage::Joined { .. })).then(|| {
            ui::text_action("join-back", "Back")
                .on_click(cx.listener(|pane, _, _, cx| pane.back(cx)))
        });
        ui::setup_card(page)
            .child(ui::setup_join_footer(div().children(back)))
            .into_any_element()
    }
}

const NOT_A_ROOT: &str = "That folder can\u{2019}t be a workspace root.";

pub(in crate::desktop) fn path_too_long_note(limit: usize) -> SharedString {
    format!("That folder path is too long for this computer (at most {limit} UTF-8 bytes).").into()
}

fn root_error(root: &str) -> SharedString {
    match operations::check_local_path_length(root) {
        Err(limit) => path_too_long_note(limit),
        Ok(()) => NOT_A_ROOT.into(),
    }
}

const NO_PANEL: &str = "The folder panel couldn\u{2019}t be opened. Type a full folder path.";
const NOT_SENDABLE: &str = "That folder can\u{2019}t be used: its path ends in a space, or holds characters that can\u{2019}t be sent. The folder shown here is unchanged. Choose or type another.";

/// What the system's folder panel answered: the folder as text, or why there
/// is none to use; nothing when it was closed without a choice.
fn picked<E: std::fmt::Display, C>(
    answer: Result<Result<Option<Vec<std::path::PathBuf>>, E>, C>,
) -> Option<Result<String, &'static str>> {
    match answer {
        Ok(Ok(Some(paths))) => {
            // A join sends its folder without the space around it.
            let folder = paths
                .first()?
                .to_str()
                .filter(|path| path.trim() == *path && !path.chars().any(char::is_control));
            Some(folder.map(str::to_owned).ok_or(NOT_SENDABLE))
        }
        Ok(Err(error)) => {
            tracing::warn!(event = "folder_panel_failed", %error, "The folder panel failed");
            Some(Err(NO_PANEL))
        }
        Ok(Ok(None)) | Err(_) => None,
    }
}

/// Tests never make a folder in the home of whoever runs them.
#[cfg(test)]
fn home() -> Option<std::path::PathBuf> {
    static HOME: std::sync::LazyLock<tempfile::TempDir> =
        std::sync::LazyLock::new(|| tempfile::tempdir().unwrap());
    Some(HOME.path().to_owned())
}

/// The person's home folder, where a profile's folder is suggested.
#[cfg(not(test))]
fn home() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(Into::into)
        .or_else(|| crate::library::location::user_home(None))
}

/// `agent-interface/NAME` in `home`, NAME made of the profile's name with
/// what a folder name is better without as dashes.
fn suggested_folder(home: &std::path::Path, name: Option<&str>) -> String {
    let plain: String = name
        .unwrap_or_default()
        .chars()
        .map(|letter| {
            if letter.is_alphanumeric() {
                letter
            } else {
                '-'
            }
        })
        .take(48)
        .collect();
    let plain = plain.trim_matches('-').to_lowercase();
    let folder = if plain.is_empty() { "profile" } else { &plain };
    home.join("agent-interface")
        .join(folder)
        .to_string_lossy()
        .into_owned()
}

/// Whether a join code may be entered: before any join starts.
fn code_allowed(stage: &Stage) -> bool {
    matches!(stage, Stage::Asking)
}

/// The stage a result leads to, or, for a result that ends nothing, the
/// note to show while the stage stays: the same request is then sent again.
/// A result that can't be retried ends the join, unless it answers a
/// cancellation, which is asked again.
fn after(event: Event, name: &str, cancelling: bool) -> Result<Stage, SharedString> {
    let (code, retry) = (event.code.as_deref(), event.retry.as_deref());
    // Without a login service the join never began. Core says how to
    // start it before a new request. No cancellation is answered so.
    let not_begun = (code, retry) == (Some("service_unavailable"), Some("new_request"));
    let ended = |title: &str, note: String| {
        Ok(Stage::Ended {
            title: SharedString::from(title.to_owned()),
            note: note.into(),
            keep_code: not_begun && event.status == "action_required" && !cancelling,
            pro: None,
            failed: title == COULDNT_JOIN,
            root: None,
        })
    };
    let rooting = |note: String, root: RootAsk| {
        Ok(Stage::Ended {
            title: "A folder is needed for the profile\u{2019}s work".into(),
            note: note.into(),
            keep_code: false,
            pro: None,
            failed: false,
            root: Some(root),
        })
    };
    match event.outcome {
        Some(Outcome::Root(RootRefusal::Required { profile: None, .. })) => rooting(
            format!(
                "Each machine needs a folder of its own for the work of {name}. Type a full folder path on this one."
            ),
            RootAsk::Here,
        ),
        Some(Outcome::Root(RootRefusal::Required {
            profile: Some(profile),
            machine,
        })) => rooting(
            format!(
                "Profile {profile} has no folder for its work on {}. There, open Settings \u{203a} Profiles, the profile, and set one under Folder for this profile\u{2019}s work. Nothing was joined.",
                if machine.is_empty() {
                    "one of its machines"
                } else {
                    machine.as_str()
                }
            ),
            RootAsk::Elsewhere,
        ),
        Some(Outcome::Root(RootRefusal::Invalid)) => rooting(
            // Core says which folder is in the way, and why.
            event.message.unwrap_or_else(|| {
                "That folder can\u{2019}t be the workspace root: it may overlap another profile\u{2019}s folder. Type another.".into()
            }),
            RootAsk::Here,
        ),
        Some(Outcome::Root(RootRefusal::Internal)) => rooting(
            "That folder is inside Agent Interface Core\u{2019}s own storage. Type another.".into(),
            RootAsk::Here,
        ),
        Some(Outcome::AwaitApproval(pending)) => Ok(Stage::Waiting(pending)),
        Some(Outcome::Joined { served, already }) => {
            // Core's own name for it, where it gives one.
            let (profile, named) = served.unzip();
            Ok(Stage::Joined {
                name: named.filter(|named| !named.is_empty()).unwrap_or_else(|| name.to_owned()).into(),
                profile,
                already,
            })
        }
        Some(Outcome::Denied) => ended(
            "Not approved",
            format!("The request to join {name} was denied."),
        ),
        Some(Outcome::Expired) => ended(
            "The request lapsed",
            "It lapsed before it was approved. Start again.".into(),
        ),
        Some(Outcome::Cancelled) => ended(
            "Join cancelled",
            "Nothing changed on this machine.".into(),
        ),
        // The page says what to do in Pro's words.
        Some(Outcome::ProRequired { feature }) => Ok(Stage::Ended {
            title: SharedString::default(),
            note: SharedString::default(),
            keep_code: false,
            pro: Some(if feature == "second_profile" {
                Feature::SecondProfile
            } else {
                Feature::Machines
            }),
            failed: false,
            root: None,
        }),
        Some(Outcome::Failed { reason }) => ended(
            COULDNT_JOIN,
            match reason.as_str() {
                "home_unreachable" => format!(
                    "The home of {name} couldn't be reached, or the join code is older than 15 minutes. Check that the home is online, or get a new code."
                ),
                "refused" => format!("The home of {name} refused the request."),
                "code_used" => "That join code was used already. Get a new one.".into(),
                "code_expired" => "That join code lapsed. Get a new one.".into(),
                // Core's words say what to do about a reason this app doesn't
                // know; starting again alone may never help.
                _ => event
                    .message
                    .unwrap_or_else(|| "The join couldn't finish. Start again.".into()),
            },
        ),
        _ => {
            let message = event
                .message
                .unwrap_or_else(|| "Agent Interface Core couldn't go on.".into());
            // Only a failure that rules out sending the request again ends
            // the join; one that says nothing yet keeps it going.
            let final_failure = event.status == "failed"
                && matches!(retry, Some("none" | "new_request"))
                && !matches!(code, Some("service_unavailable" | "outcome_unknown"));
            if not_begun || (final_failure && !cancelling) {
                ended(COULDNT_JOIN, message)
            } else {
                // A cancellation is asked again; the page's line says so.
                Err(message.into())
            }
        }
    }
}

/// Check again, which starts the join anew, and Cancel.
fn again_or_cancel(cx: &mut Context<Pane>) -> impl IntoElement {
    div()
        .flex()
        .gap(px(tokens().space.s8))
        .child(
            ui::button("join-check-again", "Check again", ui::Button::Primary)
                .on_click(cx.listener(|pane, _, _, cx| pane.again(cx))),
        )
        .child(
            ui::button("join-pro-cancel", "Cancel", ui::Button::Secondary)
                .on_click(cx.listener(|pane, _, _, cx| pane.start_over(cx))),
        )
}

/// What to do, in order, each line under its number.
fn steps(lines: [String; 3]) -> impl IntoElement {
    let (t, c) = (tokens(), colors());
    ui::info_card().children(lines.into_iter().enumerate().map(|(index, line)| {
        div()
            .flex()
            .gap(px(t.space.s8))
            .child(div().text_color(c.muted).child(format!("{}", index + 1)))
            .child(div().flex_1().min_w_0().child(line))
    }))
}

/// The fingerprint, whole and large enough to compare with the approver's
/// screen.
fn fingerprint(value: &str) -> impl IntoElement {
    div()
        .font_family(tokens().font.mono.clone())
        .text_size(px(18.))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(value.to_owned())
}

#[cfg(all(test, not(feature = "skip-shell-tests")))]
mod tests {
    use super::*;
    use serde_json::json;

    mod folder;
    mod no_login_service;
    mod sandbox;
    mod too_old;
    mod unanswered;
    mod unused;

    const FINGERPRINT: &str = "SHA256:4A7F:9C12:B8E3:05D1:6F2A:C914:8E0B:3D57";

    /// Build a scripted fake `agent-interface setup --file <req> --jsonl` executable.
    /// Each `(exit_code, json_template)` entry is served in FIFO order; any
    /// `__REQ_ID__` placeholder is replaced with the `request_id` sent by the app.
    fn fake_setup_cli(
        dir: &std::path::Path,
        replies: &[(i32, serde_json::Value)],
    ) -> (Client, std::path::PathBuf) {
        let capture = dir.join("captured_requests.jsonl");
        let counter = dir.join("counter");
        std::fs::write(&counter, "0").unwrap();
        for (index, (exit_code, body)) in replies.iter().enumerate() {
            std::fs::write(dir.join(format!("reply_{index}.json")), body.to_string()).unwrap();
            std::fs::write(dir.join(format!("exit_{index}")), exit_code.to_string()).unwrap();
        }
        let version = dir.join("version");
        let script = format!(
            "#!/bin/sh\n\
             if [ \"$1\" = --version ]; then\n\
                 if [ -f '{}' ]; then\n\
                     /bin/cat '{}'\n\
                 else\n\
                     echo 'agent-interface 0.5.9'\n\
                 fi\n\
                 exit\n\
             fi\n",
            version.display(),
            version.display(),
        ) + r#"if [ "$1" != "setup" ] || [ "$2" != "--file" ] || [ "$4" != "--jsonl" ]; then
    exit 9
fi
req=$(/bin/cat "$3")
printf '%s\n' "$req" >> "$CAPTURE_FILE"
printf '%s\n' "$PATH" >> "$STATE_DIR/paths"
req_id=$(printf '%s' "$req" | sed -n 's/.*"request_id":"\([^"]*\)".*/\1/p')
idx=$(/bin/cat "$COUNTER_FILE")
next=$((idx + 1))
printf '%s' "$next" > "$COUNTER_FILE"
reply_file="$STATE_DIR/reply_${idx}.json"
exit_file="$STATE_DIR/exit_${idx}"
if [ ! -f "$reply_file" ]; then
    exit 1
fi
sed "s/__REQ_ID__/$req_id/g" "$reply_file"
printf '\n'
exit $(/bin/cat "$exit_file")
"#;
        let executable = crate::desktop::tests::write_test_script(dir, "agent-interface", &script);
        let client = Client::for_test(
            executable,
            dir.to_path_buf(),
            vec![
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("STATE_DIR".into(), dir.as_os_str().to_os_string()),
                ("COUNTER_FILE".into(), counter.into_os_string()),
                ("CAPTURE_FILE".into(), capture.clone().into_os_string()),
            ],
        );
        (client, capture)
    }

    fn read_captured(path: &std::path::Path) -> Vec<serde_json::Value> {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Vec::new();
        };
        text.lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| serde_json::from_str(line).expect("valid captured request JSON"))
            .collect()
    }

    fn approval_required_reply() -> (i32, serde_json::Value) {
        (
            3,
            json!({
                "schema_version": 4,
                "request_id": "__REQ_ID__",
                "seq": 2,
                "type": "result",
                "action": "join_profile",
                "status": "action_required",
                "code": "approval_required",
                "message": "approve on Team",
                "data": {
                    "join_id": "__REQ_ID__",
                    "profile_id": "1a2b3c4d5e6f",
                    "profile_name": "Team",
                    "fingerprint": FINGERPRINT,
                    "exchange": "019a8f3e7c2b7d4e9a1f2b3c4d5e6f90",
                    "expires_at": "2026-11-17T12:05:00Z"
                },
                "completed_steps": ["preflight", "service"],
                "retry": "same_request"
            }),
        )
    }

    fn joined_reply() -> (i32, serde_json::Value) {
        (
            0,
            json!({
                "schema_version": 4,
                "request_id": "__REQ_ID__",
                "seq": 3,
                "type": "result",
                "action": "join_profile",
                "status": "completed",
                "code": "joined",
                "message": "joined Team",
                "data": {
                    "core_dir": "/tmp/agent-interface-core",
                    "profile": {
                        "protocol_version": 2,
                        "core_version": "0.3.0",
                        "profile_id": "1a2b3c4d5e6f",
                        "display_name": "Team",
                        "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c6e",
                        "machine": {"id": "7c1d3e5f9a2b4c68", "name": "desktop"},
                        "home": false,
                        "socket": "/tmp/agent-interface-core/profiles/1a2b3c4d5e6f/api.sock",
                        "tmux_socket": "/tmp/agent-interface-core/profiles/1a2b3c4d5e6f/tmux.sock",
                        "credential_reference": {"type": "socket"}
                    },
                    "service_state": "running",
                    "health": "healthy"
                },
                "completed_steps": ["preflight", "service", "join", "profile"],
                "retry": "none"
            }),
        )
    }

    /// A refusal for want of Pro, as `agent-interface setup` gives it, for `feature`.
    fn pro_required_reply(feature: &str) -> (i32, serde_json::Value) {
        let mut reply: serde_json::Value = serde_json::from_str(include_str!(
            "../../../roster/src/profiles/setup/fixtures/setup-event-join-pro-required.json"
        ))
        .unwrap();
        reply["request_id"] = json!("__REQ_ID__");
        reply["data"]["feature"] = json!(feature);
        (1, reply)
    }

    /// Paste a code as long as Core writes one, and join with it.
    fn join_by_code(pane: &Entity<Pane>, cx: &mut gpui::VisualTestContext) {
        join_by_code_and(pane, |_, _| {}, cx);
    }

    /// [`join_by_code`], with `meanwhile` done before Core has answered.
    fn join_by_code_and(
        pane: &Entity<Pane>,
        meanwhile: impl FnOnce(&mut Pane, &mut Context<Pane>),
        cx: &mut gpui::VisualTestContext,
    ) {
        cx.refresh().unwrap();
        cx.run_until_parked();
        let field = pane.read_with(cx, |view, _| view.code.as_ref().unwrap().0.clone());
        field.update(cx, |field, cx| field.set_value(&"e".repeat(1_480), cx));
        pane.update_in(cx, |view, _, cx| {
            view.start_code(cx);
            meanwhile(view, cx);
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
    }

    #[gpui::test]
    fn the_page_opens_on_the_code_field_and_asks_core_nothing_before_join(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (client, capture) = fake_setup_cli(dir.path(), &[joined_reply()]);
        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        let field = pane.read_with(cx, |view, _| view.code.as_ref().unwrap().0.clone());
        assert!(cx.update(|window, cx| field.read(cx).focus.is_focused(window)));
        assert!(read_captured(&capture).is_empty());

        // Pasted and sent with Enter, nothing chosen first.
        let code = "e".repeat(1_480);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.clone()));
        cx.simulate_keystrokes("secondary-v");
        cx.simulate_keystrokes("enter");
        cx.refresh().unwrap();
        cx.run_until_parked();
        let sent = read_captured(&capture);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["join"]["by"], "code");
        assert_eq!(sent[0]["join"]["code"], json!(code));
        assert_eq!(
            pane.read_with(cx, |view, _| view.joined().map(str::to_owned)),
            Some("Team".to_owned())
        );

        // The way on: its button asks for the profile's workspace.
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = asked.clone();
        let _asks = cx.update(|_, cx| {
            cx.subscribe(&pane, move |_, open: &OpenWorkspace, _| {
                seen.borrow_mut().push((open.0.clone(), open.1.clone()));
            })
        });
        let button = cx.debug_bounds("join-open").expect("Open shows").center();
        cx.simulate_click(button, gpui::Modifiers::default());
        assert_eq!(
            *asked.borrow(),
            [("1a2b3c4d5e6f".to_owned(), "Team".to_owned())]
        );
    }

    #[gpui::test]
    fn a_join_the_home_refuses_for_want_of_pro_says_where_and_checks_again(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (client, capture) = fake_setup_cli(
            dir.path(),
            &[pro_required_reply("machines"), approval_required_reply()],
        );
        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
        join_by_code(&pane, cx);
        pane.read_with(cx, |view, _| {
            assert!(!view.join_live());
            assert!(matches!(
                view.stage,
                Stage::Ended {
                    pro: Some(Feature::Machines),
                    ..
                }
            ));
        });

        // Check again: the same profile, asked anew, even when Cancel was
        // pressed while the refused request was in flight.
        pane.update_in(cx, |view, _, cx| {
            view.cancelling = true;
            view.again(cx)
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        pane.read_with(cx, |view, _| {
            assert!(matches!(view.stage, Stage::Waiting(_)));
        });
        let sent = read_captured(&capture);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1]["action"], "join_profile");
        assert_ne!(sent[0]["request_id"], sent[1]["request_id"]);
        assert_eq!(sent[0]["join"], sent[1]["join"]);
    }

    /// A code as Core writes one, for the profile `name`.
    fn code_for(name: &str) -> String {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        URL_SAFE_NO_PAD.encode(json!({"v": 2, "profile_name": name}).to_string())
    }

    #[gpui::test]
    fn the_folder_is_suggested_from_the_code_until_the_person_writes_one(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (client, capture) = fake_setup_cli(dir.path(), &[joined_reply()]);
        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        assert!(cx.debug_bounds("join-folder").is_some());
        let (code, folder) = pane.read_with(cx, |view, _| {
            (
                view.code.as_ref().unwrap().0.clone(),
                view.root.as_ref().unwrap().0.clone(),
            )
        });
        let home = home().unwrap();
        let shown = |cx: &gpui::VisualTestContext| {
            folder.read_with(cx, |field, _| std::path::PathBuf::from(field.value()))
        };
        let write = |field: &Entity<NameField>, text: &str, cx: &mut gpui::VisualTestContext| {
            field.update_in(cx, |field, window, cx| {
                window.focus(&field.focus.clone(), cx)
            });
            cx.simulate_keystrokes("secondary-a");
            cx.simulate_input(text);
            cx.run_until_parked();
        };
        assert_eq!(shown(cx), home.join("agent-interface/profile"));
        write(&code, &code_for("Main work"), cx);
        assert_eq!(shown(cx), home.join("agent-interface/main-work"));

        // Without a folder nothing is sent.
        folder.update(cx, |field, cx| field.set_value(" ", cx));
        pane.update_in(cx, |view, _, cx| view.start_code(cx));
        cx.run_until_parked();
        assert!(pane.read_with(cx, |view, _| view.note.is_some() && !view.join_live()));
        assert!(read_captured(&capture).is_empty());

        // One the person wrote stays when another code is pasted.
        write(&folder, "/ws/team", cx);
        write(&code, &code_for("Other"), cx);
        assert_eq!(shown(cx), std::path::Path::new("/ws/team"));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        let sent = read_captured(&capture);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["join"]["root"], "/ws/team");
    }

    /// Choose `path` in the system's folder panel.
    fn choose(pane: &Entity<Pane>, path: std::path::PathBuf, cx: &mut gpui::VisualTestContext) {
        pane.update(cx, |view, cx| view.choose_folder(cx));
        cx.simulate_path_prompt_response(move |_| Some(vec![path]));
        cx.run_until_parked();
    }

    /// The page with a code for Team in it, and its folder field.
    fn page_for_team(
        cx: &mut gpui::TestAppContext,
    ) -> (
        tempfile::TempDir,
        Entity<Pane>,
        Entity<NameField>,
        &mut gpui::VisualTestContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (client, _) = fake_setup_cli(dir.path(), &[]);
        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        let (code, folder) = pane.read_with(cx, |view, _| {
            (
                view.code.as_ref().unwrap().0.clone(),
                view.root.as_ref().unwrap().0.clone(),
            )
        });
        code.update(cx, |field, cx| field.set_value(&code_for("Team"), cx));
        cx.run_until_parked();
        (dir, pane, folder, cx)
    }

    /// A join sends its folder without the space around it, so a folder
    /// whose name ends in one would be another folder.
    #[gpui::test]
    fn a_chosen_folder_that_would_be_sent_as_another_is_refused(cx: &mut gpui::TestAppContext) {
        let (_dir, pane, folder, cx) = page_for_team(cx);
        let before = folder.read_with(cx, |field, _| field.value().to_owned());
        choose(&pane, "/ws/team ".into(), cx);
        assert!(pane.read_with(cx, |view, _| view.note.is_some()));
        assert_eq!(
            folder.read_with(cx, |field, _| field.value().to_owned()),
            before
        );

        // One that can be sent takes the note away.
        choose(&pane, "/ws/my team".into(), cx);
        assert!(pane.read_with(cx, |view, _| view.note.is_none()));
        assert_eq!(
            folder.read_with(cx, |field, _| field.value().to_owned()),
            "/ws/my team"
        );
    }

    #[cfg(unix)]
    #[gpui::test]
    fn a_chosen_folder_whose_path_is_no_text_is_said_to_be_unusable(cx: &mut gpui::TestAppContext) {
        use std::os::unix::ffi::OsStringExt;
        let (_dir, pane, _, cx) = page_for_team(cx);
        let path = std::ffi::OsString::from_vec(b"/ws/te\xffam".to_vec());
        choose(&pane, path.into(), cx);
        assert!(pane.read_with(cx, |view, _| view.note.is_some()));
    }

    #[gpui::test]
    fn a_folder_the_person_chose_stays_even_where_it_was_the_suggested_one(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_dir, pane, folder, cx) = page_for_team(cx);
        let team = home().unwrap().join("agent-interface/team");
        choose(&pane, team.clone(), cx);
        let code = pane.read_with(cx, |view, _| view.code.as_ref().unwrap().0.clone());
        code.update(cx, |field, cx| field.set_value(&code_for("Other"), cx));
        cx.run_until_parked();
        assert_eq!(
            folder.read_with(cx, |field, _| std::path::PathBuf::from(field.value())),
            team
        );
    }

    #[gpui::test]
    fn a_join_whose_folder_core_refuses_starts_anew_with_another(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (_, mut refused) = pro_required_reply("machines");
        refused["code"] = json!("dedicated_root_required");
        refused["retry"] = json!("new_request");
        refused["data"] = json!({
            "profile": null, "machine_id": "07".repeat(32), "machine_name": "studio",
        });
        let (client, capture) =
            fake_setup_cli(dir.path(), &[(1, refused), approval_required_reply()]);
        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
        join_by_code(&pane, cx);
        let field = pane.read_with(cx, |view, _| {
            assert!(matches!(
                view.stage,
                Stage::Ended {
                    root: Some(RootAsk::Here),
                    ..
                }
            ));
            view.root.as_ref().unwrap().0.clone()
        });
        assert!(cx.update(|window, cx| field.read(cx).focus.is_focused(window)));
        assert!(cx.debug_bounds("join-folder").is_some());
        field.update(cx, |field, cx| field.set_value(" /ws/team ", cx));
        pane.update_in(cx, |view, _, cx| view.again(cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        pane.read_with(cx, |view, _| {
            assert!(matches!(view.stage, Stage::Waiting(_)));
        });
        let sent = read_captured(&capture);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[1]["join"]["root"], "/ws/team");
        assert_ne!(sent[0]["request_id"], sent[1]["request_id"]);
    }

    #[test]
    fn a_folder_panel_that_fails_says_so_and_one_closed_says_nothing() {
        assert_eq!(picked(Ok::<_, ()>(Err("no portal"))), Some(Err(NO_PANEL)));
        assert_eq!(picked(Ok::<_, ()>(Ok::<_, String>(None))), None);
    }

    #[test]
    fn a_suggested_folder_is_one_plain_folder_in_agent_interface() {
        let folder = |name| suggested_folder(std::path::Path::new("/home/u"), name);
        assert_eq!(folder(Some("Main")), "/home/u/agent-interface/main");
        assert_eq!(
            folder(Some("../Équipe / 2")),
            "/home/u/agent-interface/équipe---2"
        );
        assert_eq!(folder(Some("...")), "/home/u/agent-interface/profile");
        assert_eq!(folder(None), "/home/u/agent-interface/profile");
    }

    #[gpui::test]
    fn a_second_profile_refused_for_want_of_pro_joins_once_signed_in(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::desktop::{pro, tests::write_test_script};
        const FREE: &str = r#"{"plan":"free","state":"active","limits":{"profiles":1,"machines":1,"connections":false},"signup":"open"}"#;
        const TRIAL: &str = r#"{"plan":"pro_trial","state":"active","days_left":30,"limits":{"profiles":null,"machines":null,"connections":true},"signup":"open","founding_member":true}"#;
        let dir = tempfile::tempdir().unwrap();
        let (client, capture) = fake_setup_cli(
            dir.path(),
            &[
                pro_required_reply("second_profile"),
                approval_required_reply(),
            ],
        );
        // Free until the browser sign-in completes on its first poll.
        let pro_dir = tempfile::tempdir().unwrap();
        let d = pro_dir.path().display();
        let script = format!(
            "#!/bin/sh\ncase \"$2 $3\" in\n\
             \x20 'status --json') if [ -f '{d}/done' ]; then printf '%s\\n' '{TRIAL}'; else printf '%s\\n' '{FREE}'; fi ;;\n\
             \x20 'login start') printf '{{\"login_id\":\"l1\",\"authorize_url\":\"https://example.com/in\"}}\\n' ;;\n\
             \x20 'login status') touch '{d}/done'; printf '{{\"login_id\":\"l1\",\"state\":\"completed\",\"status\":%s,\"error\":null}}\\n' '{TRIAL}' ;;\n\
             \x20 *) exit 1 ;;\nesac\n"
        );
        let pro_client = Client::for_test(
            write_test_script(pro_dir.path(), "core", &script),
            pro_dir.path().to_path_buf(),
            vec![("PATH".into(), "/usr/bin:/bin".into())],
        );
        let (pane, cx) = cx.add_window_view(|_, cx| {
            pro::use_session(pro_client, cx);
            Pane::new(client, cx)
        });
        join_by_code(&pane, cx);
        let key = pane.update_in(cx, |view, window, cx| {
            assert!(matches!(
                view.stage,
                Stage::Ended {
                    pro: Some(Feature::SecondProfile),
                    ..
                }
            ));
            assert!(
                view.pro_card("Team", window, cx).is_some(),
                "the Pro card shows"
            );
            view.key(cx)
        });
        assert_eq!(read_captured(&capture).len(), 1);

        // Signed in with Pro on: the join goes anew, with no second press.
        cx.update(|_, cx| {
            pro::session(cx).update(cx, |s, cx| {
                s.hold(pro::Gate::new(key, Feature::SecondProfile), cx);
                s.start(cx);
            })
        });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        cx.refresh().unwrap();
        cx.run_until_parked();
        let sent = read_captured(&capture);
        assert_eq!(sent.len(), 2);
        assert_ne!(sent[0]["request_id"], sent[1]["request_id"]);
        pane.read_with(cx, |view, cx| {
            assert!(matches!(view.stage, Stage::Waiting(_)));
            assert!(
                pro::read(cx).unwrap().pending.is_none(),
                "the join is let go"
            );
        });
    }

    #[gpui::test]
    fn a_join_waits_for_approval_and_completes_under_the_same_request_id(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (client, capture) =
            fake_setup_cli(dir.path(), &[approval_required_reply(), joined_reply()]);

        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();

        join_by_code(&pane, cx);

        pane.read_with(cx, |view, _| match &view.stage {
            Stage::Waiting(pending) => {
                assert_eq!(pending.profile_name, "Team");
                assert_eq!(pending.fingerprint, FINGERPRINT);
            }
            _ => panic!("expected Stage::Waiting with fingerprint"),
        });

        pane.update_in(cx, |view, _, cx| view.ask(cx));
        cx.refresh().unwrap();
        cx.run_until_parked();

        pane.read_with(cx, |view, _| match &view.stage {
            Stage::Joined {
                name,
                profile,
                already,
            } => {
                assert_eq!(name.as_ref(), "Team");
                assert_eq!(profile.as_deref(), Some("1a2b3c4d5e6f"));
                assert!(!already);
            }
            _ => panic!("expected Stage::Joined"),
        });

        let sent = read_captured(&capture);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["action"], "join_profile");
        assert_eq!(sent[1]["action"], "join_profile");
        assert_eq!(sent[0]["request_id"], sent[1]["request_id"]);
    }

    /// Core answers `already_joined` where this machine served the profile
    /// before the request: nothing is left to ask, so the page ends on it.
    #[gpui::test]
    fn a_join_to_a_profile_served_here_before_ends_on_the_first_answer(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (exit, mut reply) = joined_reply();
        reply["code"] = json!("already_joined");
        reply["completed_steps"] = json!(["preflight", "service"]);
        let (client, capture) = fake_setup_cli(dir.path(), &[(exit, reply.clone()), (exit, reply)]);
        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));

        join_by_code(&pane, cx);
        cx.executor().advance_clock(ASK_AGAIN);
        cx.refresh().unwrap();
        cx.run_until_parked();

        let joined = pane.read_with(cx, |view, _| view.joined().map(str::to_owned));
        assert_eq!(
            (joined.as_deref(), read_captured(&capture).len()),
            (Some("Team"), 1),
            "the page's end, and how often Core was asked"
        );
        pane.read_with(cx, |view, _| {
            assert!(matches!(view.stage, Stage::Joined { already: true, .. }));
        });
        assert!(cx.debug_bounds("join-open").is_some(), "Open shows");
    }

    #[gpui::test]
    fn denied_join_ends_as_not_approved(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let denied = (
            1,
            json!({
                "schema_version": 4,
                "request_id": "__REQ_ID__",
                "seq": 2,
                "type": "result",
                "action": "join_profile",
                "status": "failed",
                "code": "join_denied",
                "message": "denied",
                "data": {"profile_id": "1a2b3c4d5e6f", "profile_name": "Team"},
                "completed_steps": ["preflight", "service"],
                "retry": "new_request"
            }),
        );
        let (client, capture) = fake_setup_cli(dir.path(), &[denied]);

        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();

        join_by_code(&pane, cx);

        pane.read_with(cx, |view, _| {
            assert!(!view.join_live());
            assert!(view.retry.is_none());
            match &view.stage {
                Stage::Ended { title, .. } => assert_eq!(title.as_ref(), "Not approved"),
                _ => panic!("expected denied Stage::Ended"),
            }
        });
        assert!(
            cx.debug_bounds("join-reason-copy").is_none(),
            "nothing failed"
        );
        assert_eq!(read_captured(&capture).len(), 1);
    }

    #[gpui::test]
    fn a_join_that_failed_for_a_reason_unknown_here_says_it_in_cores_words(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let why = "This computer's date is wrong. Set it, then join with a new code.";
        let failed = json!({
            "schema_version": 4,
            "request_id": "__REQ_ID__",
            "seq": 2,
            "type": "result",
            "action": "join_profile",
            "status": "failed",
            "code": "join_failed",
            "message": why,
            "data": {"reason": "licence_unusable"},
            "completed_steps": ["preflight", "service"],
            "retry": "new_request"
        });
        let (client, _) = fake_setup_cli(dir.path(), &[(1, failed)]);

        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();

        join_by_code(&pane, cx);

        pane.read_with(cx, |view, _| match &view.stage {
            Stage::Ended { note, pro, .. } => {
                assert_eq!(note.as_ref(), why);
                assert!(pro.is_none());
            }
            _ => panic!("expected the join to have ended"),
        });
        assert!(
            cx.debug_bounds("join-reason-copy").is_some(),
            "nothing copies it"
        );
        let copy = cx.debug_bounds("join-reason-copy").unwrap().center();
        cx.simulate_click(copy, gpui::Modifiers::default());
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some(why));
    }

    #[gpui::test]
    fn join_with_code_rejects_malformed_input_locally_without_running_cli(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (client, capture) = fake_setup_cli(dir.path(), &[]);

        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();

        // What can't be a code is rejected locally before running setup,
        // keeping even a >1024-char pasted draft intact and editable.
        let long = format!("not a code {}", "X".repeat(1200));
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(long.clone()));
        cx.simulate_keystrokes("secondary-v");
        cx.simulate_keystrokes("enter");
        cx.refresh().unwrap();
        cx.run_until_parked();
        pane.read_with(cx, |view, cx| {
            assert!(view.note.is_some());
            assert_eq!(
                view.code.as_ref().unwrap().0.read(cx).value(),
                long.as_str()
            );
            assert!(!view.join_live());
        });
        assert_eq!(read_captured(&capture).len(), 0);
    }

    #[gpui::test]
    fn back_during_waiting_join_cancels_same_request_and_emits_back(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let cancelled = (
            0,
            json!({
                "schema_version": 4,
                "request_id": "__REQ_ID__",
                "seq": 3,
                "type": "result",
                "action": "cancel_join_profile",
                "status": "completed",
                "code": "join_cancelled",
                "message": "cancelled",
                "data": {"cancelled_request_id": "__REQ_ID__", "can_start_new_request": true},
                "completed_steps": ["cancel"],
                "retry": "new_request"
            }),
        );
        let (client, capture) = fake_setup_cli(dir.path(), &[approval_required_reply(), cancelled]);

        let (pane, cx) = cx.add_window_view(|_, cx| Pane::new(client, cx));
        let back_count = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let count = back_count.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&pane, move |_, _: &Back, _| {
                count.set(count.get() + 1);
            })
        });
        cx.refresh().unwrap();
        cx.run_until_parked();

        join_by_code(&pane, cx);

        pane.update_in(cx, |view, _, cx| view.back(cx));
        cx.refresh().unwrap();
        cx.run_until_parked();

        assert_eq!(back_count.get(), 1);
        pane.read_with(cx, |view, _| assert!(!view.join_live()));

        let sent = read_captured(&capture);
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0]["action"], "join_profile");
        assert_eq!(sent[1]["action"], "cancel_join_profile");
        assert_eq!(sent[0]["request_id"], sent[1]["request_id"]);
    }

    /// Esc in Settings › Profiles › Join never gives a join waiting for
    /// approval up, nor closes Settings over it; once the join ended, Esc
    /// goes back to the list, and from the list it closes Settings.
    #[gpui::test]
    fn escape_keeps_a_waiting_join_and_goes_back_once_it_ended(cx: &mut gpui::TestAppContext) {
        use crate::desktop::settings_window::{Dismiss, SettingsWindow};
        let dir = tempfile::tempdir().unwrap();
        let cancelled = (
            0,
            json!({
                "schema_version": 4,
                "request_id": "__REQ_ID__",
                "seq": 3,
                "type": "result",
                "action": "cancel_join_profile",
                "status": "completed",
                "code": "join_cancelled",
                "message": "cancelled",
                "data": {"cancelled_request_id": "__REQ_ID__", "can_start_new_request": true},
                "completed_steps": ["cancel"],
                "retry": "new_request"
            }),
        );
        let (client, capture) = fake_setup_cli(dir.path(), &[approval_required_reply(), cancelled]);
        crate::desktop::tests::allow_external_wakes(cx);
        let (settings, cx) = cx.add_window_view(SettingsWindow::for_test);
        let dismissed = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let count = dismissed.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&settings, move |_, _: &Dismiss, _| {
                count.set(count.get() + 1)
            })
        });
        let profiles = settings.update(cx, |settings, cx| {
            settings.open_profiles_with_client(client, cx)
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        profiles.update_in(cx, |page, window, cx| page.start_join_for_test(window, cx));
        cx.refresh().unwrap();
        cx.run_until_parked();
        let pane = profiles.read_with(cx, |page, _| page.join_pane().expect("join pane open"));
        join_by_code(&pane, cx);
        assert!(pane.read_with(cx, |view, _| view.join_live()));

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(pane.read_with(cx, |view, _| view.join_live()));
        assert!(profiles.read_with(cx, |page, cx| page.under_way(cx)));
        assert_eq!(read_captured(&capture).len(), 1, "Esc sent no cancellation");
        assert_eq!(dismissed.get(), 0, "Esc kept Settings open over the join");
        settings.update_in(cx, |settings, window, cx| {
            window.focus(&settings.focus_handle(), cx)
        });
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(
            dismissed.get(),
            0,
            "Esc on Settings kept it open over the join"
        );

        pane.update(cx, |view, cx| view.cancel(cx));
        cx.run_until_parked();
        assert!(!pane.read_with(cx, |view, _| view.join_live()));
        pane.update_in(cx, |view, window, cx| window.focus(&view.focus, cx));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(profiles.read_with(cx, |page, _| page.join_pane().is_none()));
        assert_eq!(dismissed.get(), 0, "Esc went back to the list");

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(dismissed.get(), 1, "Esc on the list closes Settings");
    }
}
