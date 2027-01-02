//! First run, as a layer over the workspace window. The app's face winks,
//! then settles at the top of one column where each question appears in turn:
//! a new profile or one to join, then the new one's name and its guide, the
//! same screens as New profile. The agent service starts quietly while the face plays; tmux or
//! Git, when missing, is one Install button. When the guide's pane opens the
//! layer fades and the workspace is there.

mod binding;
pub(super) mod install;
mod joined;
mod new_or_join;
pub(super) mod probe;
mod resume;
pub(super) mod scene;

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use agent_interface_roster::profiles::{Connection, Item as Listed};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, KeyDownEvent, MouseButton,
    SharedString, Subscription, Task, Window, div, prelude::*, px,
};

pub(super) use self::new_or_join::SetUpFrom;
use self::{
    binding::Binding,
    joined::{Carried, Joined, carry_on},
    new_or_join::{Clicked, Way},
    probe::{Core, Probe},
};
use super::{
    components as ui,
    design::{colors, tokens},
    profile_management::{
        Open,
        flow::{self, Flow},
    },
    settings::{self, Settings},
    window_controls,
};
use crate::profiles::Client;

const TAGLINE: &str = "Your agents. Working together. On your machine.";
/// What tmux is for, on a page that stands because there is none.
const TMUX_LINE: &str = "Agent Interface keeps your terminals running with tmux.";
/// For the person to type where the app's own tmux can't be used.
const BREW_TMUX: &str = "brew install tmux";
/// The room Interface size takes in its corner, with a little to spare.
const CORNER: f32 = 216.;
/// How often first run checks again while a system installer it opened runs.
const WATCH: Duration = Duration::from_secs(4);
/// How often, and how many times, a system installer that opened is looked for
/// to bring it forward: its window comes a moment after its opener has ended.
const RAISE_POLL: Duration = Duration::from_millis(200);
const RAISE_LOOKS: usize = 25;
/// How long the agent service gets to answer after the app starts it.
const SERVICE_WAIT: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });
const SERVICE_POLL: Duration = Duration::from_millis(if cfg!(test) { 100 } else { 1000 });

/// Whether this launch opens with first run: only a completed setup with no
/// unfinished resumed profile skips it.
pub fn first_run(preferences: &Settings) -> bool {
    !preferences.setup_done || preferences.setup_profile.is_some()
}

/// Whether first run is behind this person and no profile is known, as after the
/// last one was removed: no unfinished setup is pending, and Agent Interface Core
/// setup has not completed or been verified running since.
pub fn needs_core_setup(preferences: &Settings) -> bool {
    preferences.setup_done && !preferences.setup_core && preferences.setup_profile.is_none()
}

/// What the check for a missing profile should do once [`Probe::run`] finishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CoreUpgradeAction {
    /// Agent Interface Core is already serving a profile: record completion silently.
    AlreadyRunning,
    /// Agent Interface Core CLI is installed and usable, or setup is already in
    /// progress, so open the setup flow.
    StartSetup,
    /// No usable Core CLI installed (e.g. terminal-only or `--archive` install):
    /// leave the workspace alone.
    Skip,
}

pub(super) fn core_upgrade_action(probe: &Probe, has_pending_setup: bool) -> CoreUpgradeAction {
    if has_pending_setup {
        return CoreUpgradeAction::StartSetup;
    }
    if probe.core == Core::Running {
        CoreUpgradeAction::AlreadyRunning
    } else if probe.client().is_some() {
        CoreUpgradeAction::StartSetup
    } else {
        CoreUpgradeAction::Skip
    }
}

/// Record that Agent Interface Core is already running, preserving all
/// existing preferences and layouts.
pub(super) fn mark_core_ready() {
    remember(|settings| {
        settings.setup_core = true;
    });
}

/// The next start looks at this computer anew, as its only profile is about to
/// be removed. Where a profile answers then, that is noted again.
pub(super) fn check_at_next_start() {
    remember(|settings| settings.setup_core = false);
}

/// The profile `id` was removed: no start carries on with it.
pub(super) fn forget_removed(id: &str) {
    let id = id.to_owned();
    remember(|settings| forget_profile(settings, &id));
}

/// The window is drawn by a software renderer, such as lavapipe on WSL.
static SOFTWARE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Note whether `window` is drawn in software. Each frame then costs the
/// processor, which typing and clicks wait on, so motion stops app-wide:
/// no scene or fades, and spinners hold still.
pub(in crate::desktop) fn note_renderer(window: &Window, cx: &mut gpui::App) {
    let name = window.gpu_specs().map(|specs| {
        (
            specs.is_software_emulated,
            format!("{} {}", specs.device_name, specs.driver_name),
        )
    });
    let software = name
        .as_ref()
        .is_some_and(|(emulated, name)| *emulated || software_named(name));
    let wsl = under_wsl() || name.is_some_and(|(_, name)| wsl_named(&name));
    if software || wsl {
        if software {
            tracing::info!(
                event = "software_renderer",
                "Drawn in software: motion is off"
            );
        } else {
            tracing::info!(event = "wsl_renderer", "Drawn on WSL: motion is off");
        }
        SOFTWARE.store(true, std::sync::atomic::Ordering::Relaxed);
        cx.set_reduce_motion(true);
    }
}

/// A renderer named as one that draws on the processor, which Vulkan and
/// OpenGL may not report as such.
fn software_named(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "llvmpipe",
        "lavapipe",
        "softpipe",
        "swiftshader",
        "basic render",
    ]
    .iter()
    .any(|software| name.contains(software))
}

/// A renderer on Linux that draws through Windows' Direct3D 12, as on WSL.
fn wsl_named(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    cfg!(target_os = "linux")
        && ["d3d12", "direct3d12", "dozen"]
            .iter()
            .any(|bridge| name.contains(bridge))
}

/// Windows' Linux, whose windows reach the screen through a remote
/// display, so each frame costs far more than on a computer's own screen.
pub(in crate::desktop) fn under_wsl() -> bool {
    cfg!(target_os = "linux")
        && (std::env::var_os("WSL_DISTRO_NAME").is_some_and(|name| !name.is_empty())
            || std::fs::read_to_string("/proc/sys/kernel/osrelease")
                .is_ok_and(|release| release.to_ascii_lowercase().contains("microsoft")))
}

/// The system asks for less motion, or the window is drawn in software: no
/// scene, and screens change at once. The system's choice is read once,
/// the first time it is asked.
pub(in crate::desktop) fn reduce_motion() -> bool {
    reduce_motion_with(
        SOFTWARE.load(std::sync::atomic::Ordering::Relaxed),
        system_reduce_motion,
    )
}

fn reduce_motion_with(software_or_wsl: bool, system: impl FnOnce() -> bool) -> bool {
    software_or_wsl || system()
}

fn system_reduce_motion() -> bool {
    static REDUCE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *REDUCE.get_or_init(query_system_reduce_motion)
}

#[cfg(target_os = "macos")]
fn query_system_reduce_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

#[cfg(not(target_os = "macos"))]
fn query_system_reduce_motion() -> bool {
    false
}

/// Apply a settings change everywhere and save it.
fn remember(update: impl FnOnce(&mut Settings)) {
    let mut next = Settings::current();
    update(&mut next);
    next.apply();
    settings::save_in_background(next, |result| {
        if let Err(error) = result {
            tracing::warn!(event = "setup_save_failed", %error, "Setup state not saved");
        }
    });
}

pub(in crate::desktop) enum Event {
    /// The first profile exists: bind the starting workspace to it.
    Bind(Box<FirstBind>),
    RetryBind,
    /// The guide is up: open its pane.
    Open(Open),
    /// No guide for now: the workspace opens on the New pane page.
    Skip,
    /// Continue with terminals: the workspace opens on a running one.
    Terminal,
    /// The layer has faded away.
    Done,
}

/// The first profile, for the workspace window to bind its starting
/// workspace to once its library has loaded.
#[derive(Clone)]
pub(in crate::desktop) struct FirstBind {
    pub item: Listed,
    pub connection: Connection,
    pub client: Client,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// The opening scene, over whichever screen comes next.
    Scene,
    /// Something needs the person, or the service is still starting.
    Needs,
    /// A new profile or one to join is asked, or the join's page shows.
    Way,
    /// The first profile and its guide.
    Profile,
}

/// Which stage first run opens on: the opening scene only on a fresh first
/// run without reduced motion.
fn opening_stage(preferences: &Settings, reduce_motion: impl FnOnce() -> bool) -> Stage {
    if !preferences.intro_seen
        && !preferences.setup_done
        && preferences.setup_profile.is_none()
        && !reduce_motion()
    {
        Stage::Scene
    } else {
        Stage::Needs
    }
}

/// Which needs screen first run offers and whether terminal-only fallback is available.
#[derive(Clone)]
enum NeedsScreen {
    BindFailed,
    OpenFailed {
        open: Open,
        reason: &'static str,
    },
    /// The tmux the app brings can't be used, and why, in sentences.
    OwnTmuxFailed {
        reason: String,
        brew: bool,
    },
    Missing {
        names: Vec<&'static str>,
        allows_terminals: bool,
    },
    CoreMissing,
    ServiceFailed {
        reason: String,
        /// What the line says where it isn't that the service couldn't start: how
        /// to update Core, why it is unavailable or why it doesn't serve the profile.
        line: Option<String>,
    },
}

/// An interactive choice offered on a needs screen.
#[derive(Clone)]
enum NeedsChoice {
    RetryBind,
    RetryOpen(Open),
    OpenFailedTerminals,
    InstallMissing,
    CheckMissingAgain,
    CopyBrewTmux,
    ContinueWithTerminals,
    Skip,
    CheckCoreAgain,
    RetryService,
    ToggleDetails,
}

/// What installs Git or tmux. No test runs the computer's own installer: one
/// that would has to say what stands for it.
const INSTALLER: fn(&'static str, &str) -> install::Outcome = if cfg!(test) {
    |name, _| panic!("a test would install {name}")
} else {
    install::package
};

/// The agent service, as first run sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Service {
    Checking,
    /// The app is starting it, for a first run that closed partway or for what
    /// the person clicked.
    Starting,
    Ready,
    /// It couldn't, and why, in technical words for Details.
    Failed(String),
    /// Core is updating, too old for this app or unable to serve the profile.
    /// Show its explanation on the main line.
    Unserved(String),
}

/// An install the person asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Installing {
    Running,
    /// The system's own installer is open; first run checks until it is done.
    Opened,
    Failed(String),
}

pub(in crate::desktop) struct Onboarding {
    stage: Stage,
    probe: Option<Probe>,
    checking: bool,
    /// Another check was asked for while one ran.
    recheck: bool,
    service: Service,
    installing: Option<Installing>,
    installer: fn(&'static str, &str) -> install::Outcome,
    watching: bool,
    /// Brings the system installer that opened to the front; dropping it stops that.
    raising: Option<Task<()>>,
    /// The opening scene's clock; Skip moves it to the handoff.
    clock: scene::Clock,
    focus: FocusHandle,
    /// The flow's client, waiting for a window to make the flow in.
    pending_flow: Option<Client>,
    flow: Option<(Entity<Flow>, Subscription)>,
    /// The question whether to make a profile or join one, or the join's page.
    way: Option<Way>,
    /// That question was asked: Back from the name screen returns to it.
    asked: bool,
    /// What the person clicked that may start a Core which is only stopped. It
    /// stays, so Try again starts it again.
    clicked: Option<Clicked>,
    /// A profile there is made this setup needless: where it goes back to.
    back: Option<SetUpFrom>,
    /// A profile this computer joined, which is opened without a guide.
    joined: Option<Joined>,
    /// What the keyboard reaches on the question, the join's page and the
    /// screens that need the person.
    stops: ui::Stops,
    /// The service's technical reason is shown.
    details: bool,
    /// Homebrew's command was copied since the last Try again.
    copied: bool,
    /// The layer began to fade.
    leaving: Option<Instant>,
    /// A first profile made before the app last closed, or one found on this
    /// computer, to carry on with.
    resume: Option<String>,
    /// It was found: nothing saved it, so Try again chooses anew.
    found: bool,
    /// The Git name and email typed for the profile made before.
    resume_identity: Option<(String, String)>,
    /// The service was started once for a first run carried on with; only
    /// Try again repeats it.
    repaired: bool,
    /// That start, until it is answered; dropping it drops the answer.
    starting: Option<Task<()>>,
    /// That start's setup request, for Try again. It is kept in memory only.
    setup_request: resume::Kept,
    /// The window is waiting to bind the guide's workspace, or needs a retry.
    binding: Option<Binding>,
    /// The guide's pane asked for, and why it didn't open if it didn't.
    opening: Option<(Open, Option<&'static str>)>,
    directory: Option<PathBuf>,
}
impl EventEmitter<Event> for Onboarding {}

impl Onboarding {
    fn build(
        preferences: &Settings,
        stage: Stage,
        directory: Option<PathBuf>,
        focus: FocusHandle,
    ) -> Self {
        let resume = directory
            .is_none()
            .then(|| preferences.setup_profile.clone())
            .flatten();
        let resume_identity = resume.as_ref().and(preferences.setup_identity.clone());
        Self {
            stage,
            probe: None,
            checking: false,
            recheck: false,
            service: Service::Checking,
            installing: None,
            installer: INSTALLER,
            watching: false,
            raising: None,
            clock: Default::default(),
            focus,
            pending_flow: None,
            flow: None,
            way: None,
            asked: false,
            clicked: None,
            back: None,
            joined: None,
            stops: Default::default(),
            details: false,
            copied: false,
            leaving: None,
            resume,
            found: false,
            resume_identity,
            repaired: false,
            starting: None,
            setup_request: None,
            binding: None,
            opening: None,
            directory,
        }
    }

    pub fn new(directory: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let preferences = Settings::current();
        // A profile made before is carried on with straight away, no scene.
        let stage = opening_stage(&preferences, reduce_motion);
        if stage != Stage::Scene && directory.is_none() {
            // Record now that first run began, so an interrupted one resumes
            // without the scene after other settings create the file.
            remember(|settings| settings.intro_seen = true);
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut view = Self::build(&preferences, stage, directory, focus);
        // The scene covers the check, so what follows it is known.
        view.check(cx);
        view
    }

    /// Open onboarding with a pre-computed [`Probe`] (for example after an
    /// upgrade check found an installed but uninitialized Agent Interface Core).
    pub fn new_from_probe(
        directory: Option<PathBuf>,
        probe: Probe,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let preferences = Settings::current();
        let stage = opening_stage(&preferences, reduce_motion);
        if stage != Stage::Scene && directory.is_none() {
            remember(|settings| settings.intro_seen = true);
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut view = Self::build(&preferences, stage, directory, focus);
        view.apply_probe(probe, cx);
        view
    }

    #[cfg(test)]
    fn for_test(preferences: &Settings, reduce_motion: bool, cx: &mut Context<Self>) -> Self {
        let stage = opening_stage(preferences, || reduce_motion);
        Self::build(preferences, stage, None, cx.focus_handle())
    }

    #[cfg(test)]
    pub(super) fn new_with_probe(
        directory: Option<PathBuf>,
        probe: Probe,
        reduce_motion: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let preferences = Settings::current();
        let stage = opening_stage(&preferences, || reduce_motion);
        if stage != Stage::Scene && directory.is_none() {
            remember(|settings| settings.intro_seen = true);
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut view = Self::build(&preferences, stage, directory, focus);
        view.apply_probe(probe, cx);
        view
    }

    #[cfg(test)]
    pub(super) fn shows_core_missing(&self) -> bool {
        matches!(self.needs_screen(), Some(NeedsScreen::CoreMissing))
    }

    #[cfg(test)]
    pub(super) fn continue_with_terminals(&mut self, cx: &mut Context<Self>) {
        assert!(
            matches!(
                self.needs_screen(),
                Some(
                    NeedsScreen::CoreMissing
                        | NeedsScreen::Missing {
                            allows_terminals: true,
                            ..
                        }
                )
            ),
            "Continue with terminals is not offered on the current onboarding screen"
        );
        self.apply_choice(NeedsChoice::ContinueWithTerminals, cx);
    }

    /// What takes the keys as a screen comes, or once nothing is over it any
    /// more; `None` while the profile's screen or the join's page has them.
    pub(super) fn wants_keys(&self, window: &Window, cx: &gpui::App) -> Option<FocusHandle> {
        if let (Stage::Way, Some(Way::Joining((pane, _)))) = (self.stage, &self.way) {
            return pane.read(cx).wants_keys(window, cx);
        }
        let Some((flow, _)) = self.flow.as_ref().filter(|_| self.stage == Stage::Profile) else {
            return Some(self.focus.clone());
        };
        let flow = flow.read(cx);
        (!flow.has_keys(window, cx)).then(|| flow.focus_handle(cx))
    }

    /// First run past its checks, on the screens of the profile it makes.
    #[cfg(test)]
    pub(super) fn ready_for_test(
        &mut self,
        client: Client,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Flow> {
        self.service = Service::Ready;
        self.make_flow(client, window, cx);
        cx.notify();
        self.flow.as_ref().unwrap().0.clone()
    }

    /// How far the layer has faded, while it is leaving.
    pub fn reveal(&self) -> Option<f32> {
        self.leaving.map(|since| {
            (since.elapsed().as_secs_f32() * 1000.0 / tokens().motion.reveal_ms).clamp(0.0, 1.0)
        })
    }

    /// Expand the last setup card into the actual focused pane. Both bounds
    /// are in window coordinates, including any scroll offset or caption.
    pub(super) fn arriving_card(
        &self,
        target: gpui::Bounds<gpui::Pixels>,
        cx: &gpui::App,
    ) -> Option<gpui::Div> {
        let progress = self.reveal().filter(|p| *p < 1.)?;
        let start = self.flow.as_ref()?.0.read(cx).card.get()?;
        let t = gpui::ease_in_out(progress);
        let mix = |a: gpui::Pixels, b: gpui::Pixels| a + (b - a) * t;
        let page = super::design::with_lifted(|| colors().surface);
        let pane = colors().surface;
        let blend = |a: f32, b: f32| a + (b - a) * t;
        let color = gpui::Rgba {
            r: blend(page.r, pane.r),
            g: blend(page.g, pane.g),
            b: blend(page.b, pane.b),
            a: 1.,
        };
        // Cover the fading form, then uncover the running pane.
        Some(
            div()
                .absolute()
                .left(mix(start.left(), target.left()))
                .top(mix(start.top(), target.top()))
                .w(mix(start.size.width, target.size.width))
                .h(mix(start.size.height, target.size.height))
                .bg(color)
                .rounded(px(tokens().radius.pane))
                .opacity((progress * 4.).min(1.).min((1. - progress) * 2.)),
        )
    }

    /// First run is over: save that, and fade away.
    fn leave(&mut self, cx: &mut Context<Self>) {
        if self.leaving.is_some() {
            return;
        }
        self.raising = None;
        // Global first-run setup progress belongs only to the default library;
        // recovery started inside an explicit `--data-dir` library must not
        // overwrite default-library resumption state.
        if self.directory.is_none() {
            remember(|settings| {
                settings.setup_done = true;
                settings.setup_core = true;
                settings.setup_profile = None;
                settings.setup_identity = None;
            });
        }
        let now = Instant::now();
        self.leaving = Some(if reduce_motion() {
            now.checked_sub(Duration::from_secs(1)).unwrap_or(now)
        } else {
            now
        });
        cx.notify();
    }

    /// The workspace says whether the guide's pane opened: first run ends
    /// only once it has.
    pub fn opened(&mut self, result: Result<(), &'static str>, cx: &mut Context<Self>) {
        // Its profile was removed meanwhile, and the question is back.
        if self.opening.is_none() {
            return;
        }
        match result {
            Ok(()) => {
                self.opening = None;
                self.leave(cx);
            }
            Err(reason) => {
                if let Some((_, failed)) = &mut self.opening {
                    *failed = Some(reason);
                }
                cx.notify();
            }
        }
    }

    /// Jump the opening scene to its handoff.
    fn skip(&mut self, cx: &mut Context<Self>) {
        let ms = self.clock.ms();
        let to = scene::skipped(ms);
        if self.stage == Stage::Scene && to > ms {
            self.clock.set(to);
            cx.notify();
        }
    }

    /// Check the computer again. A request during a check runs after it.
    fn check(&mut self, cx: &mut Context<Self>) {
        if self.checking {
            self.recheck = true;
            return;
        }
        self.checking = true;
        cx.spawn(async |view, cx| {
            let probe = cx.background_executor().spawn(async { Probe::run() }).await;
            let _ = view.update(cx, |view, cx| view.apply_probe(probe, cx));
        })
        .detach();
        cx.notify();
    }

    fn apply_probe(&mut self, probe: Probe, cx: &mut Context<Self>) {
        // First run was left while the check ran: nothing starts any more.
        if self.leaving.is_some() {
            return;
        }
        if self.installing != Some(Installing::Running) && missing(&probe).is_empty() {
            self.installing = None;
            self.raising = None;
        }
        let start = matches!(self.service, Service::Checking | Service::Ready);
        self.probe = Some(probe);
        self.checking = false;
        if start {
            self.start_service(cx);
        }
        if std::mem::take(&mut self.recheck) {
            self.check(cx);
        }
        cx.notify();
    }

    fn needs_screen(&self) -> Option<NeedsScreen> {
        if self.binding == Some(Binding::Failed) {
            return Some(NeedsScreen::BindFailed);
        }
        if let Some((open, Some(reason))) = &self.opening {
            return Some(NeedsScreen::OpenFailed {
                open: open.clone(),
                reason,
            });
        }
        let probe = self.probe.as_ref()?;
        // Before Git, which has its page once this is cured.
        if let Some(reason) = &probe.tmux_failed {
            return Some(NeedsScreen::OwnTmuxFailed {
                reason: reason.clone(),
                brew: probe.brew,
            });
        }
        let names = missing(probe);
        if !names.is_empty() {
            // Terminals need only tmux: without Git, they can still go on.
            let allows_terminals = !names.contains(&"tmux");
            return Some(NeedsScreen::Missing {
                names,
                allows_terminals,
            });
        }
        let (Service::Failed(reason) | Service::Unserved(reason)) = &self.service else {
            return None;
        };
        // Nothing failed without a usable Agent Interface Core CLI: terminals
        // are the way on, and checking again finds it once it is installed.
        if probe.client().is_none() {
            return Some(NeedsScreen::CoreMissing);
        }
        let says_it = matches!(self.service, Service::Unserved(_));
        let line = match &probe.core {
            Core::Outdated(note) => Some(note.clone()),
            _ => says_it.then(|| reason.clone()),
        };
        Some(NeedsScreen::ServiceFailed {
            reason: reason.clone(),
            line,
        })
    }

    /// What the main button of `screen` does, and Enter with it. `None` while the
    /// button is busy.
    fn main_choice(&self, screen: &NeedsScreen) -> Option<NeedsChoice> {
        Some(match screen {
            NeedsScreen::BindFailed => NeedsChoice::RetryBind,
            NeedsScreen::OpenFailed { open, .. } => NeedsChoice::RetryOpen(open.clone()),
            NeedsScreen::OwnTmuxFailed { .. } if self.checking => return None,
            NeedsScreen::OwnTmuxFailed { .. } => NeedsChoice::CheckMissingAgain,
            NeedsScreen::Missing { .. } if self.installing == Some(Installing::Running) => {
                return None;
            }
            NeedsScreen::Missing { .. } => NeedsChoice::InstallMissing,
            NeedsScreen::CoreMissing => NeedsChoice::ContinueWithTerminals,
            NeedsScreen::ServiceFailed { .. } => NeedsChoice::RetryService,
        })
    }

    fn apply_choice(&mut self, choice: NeedsChoice, cx: &mut Context<Self>) {
        match choice {
            NeedsChoice::RetryBind => cx.emit(Event::RetryBind),
            NeedsChoice::RetryOpen(open) => {
                self.opening = Some((open.clone(), None));
                cx.emit(Event::Open(open));
                cx.notify();
            }
            NeedsChoice::OpenFailedTerminals => {
                self.opening = None;
                cx.emit(Event::Terminal);
                self.leave(cx);
            }
            NeedsChoice::InstallMissing => self.install(cx),
            NeedsChoice::CheckMissingAgain => {
                self.raising = None;
                self.copied = false;
                // What the last click came to may be cured, or of something else.
                if matches!(self.installing, Some(Installing::Failed(_))) {
                    self.installing = None;
                }
                self.check(cx);
            }
            NeedsChoice::CopyBrewTmux => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(BREW_TMUX.into()));
                self.copied = true;
                cx.notify();
            }
            NeedsChoice::ContinueWithTerminals => {
                cx.emit(Event::Terminal);
                self.leave(cx);
            }
            NeedsChoice::Skip => {
                cx.emit(Event::Skip);
                self.leave(cx);
            }
            NeedsChoice::CheckCoreAgain => {
                self.service = Service::Checking;
                self.repaired = false;
                self.check(cx);
            }
            NeedsChoice::RetryService => {
                self.service = Service::Checking;
                self.repaired = false;
                self.details = false;
                // Core may serve another by now.
                if std::mem::take(&mut self.found) {
                    self.resume = None;
                }
                self.check(cx);
            }
            NeedsChoice::ToggleDetails => {
                self.details = !self.details;
                cx.notify();
            }
        }
    }

    /// Go on to the first profile once Agent Interface Core is here and nothing is
    /// missing: a profile this computer has is carried on with, and else setup
    /// runs when the person names a new one. A first run that closed partway
    /// carries on with what it made, so a service that doesn't answer is
    /// started first, with Agent Interface Core's own setup. So it is where the
    /// person clicked for a setup, and never by itself.
    fn start_service(&mut self, cx: &mut Context<Self>) {
        let Some(probe) = self.probe.clone() else {
            return;
        };
        if probe.client().is_none() {
            self.service =
                Service::Failed("Agent Interface Core isn't installed on this computer.".into());
            return;
        }
        // Starting an older service again would not change its version.
        if let Core::Outdated(reason) = &probe.core {
            self.service = Service::Failed(reason.clone());
            return;
        }
        // A profile this computer only joined is opened, not made again.
        if let Some(id) = self.joined_to_open(&probe) {
            self.keep_joined(&id);
            self.service = Service::Checking;
        } else if let Some(id) = self.own_to_open(&probe) {
            // Saved only once its workspace is bound to it.
            (self.resume, self.found) = (Some(id), true);
            self.service = Service::Checking;
        }
        let (saved, joined) = (self.resume.clone(), self.joined.is_some());
        // Once the profile carried on with answers, it is ready.
        if self.service == Service::Ready || (saved.is_none() && !joined) {
            self.service = Service::Ready;
            // What follows takes the computer as it is once nothing is missing.
            if missing(&probe).is_empty() {
                if self.needs_a_start(&probe) {
                    return self.start_stopped(probe, cx);
                }
                self.choose_way(&probe, cx);
            }
            cx.notify();
            return;
        }
        // Repair runs once; if the service still doesn't answer, say so.
        if self.repaired {
            self.service = Service::Failed(match &probe.core {
                Core::Unreachable(reason) => {
                    format!(
                        "Agent Interface Core stopped answering after it was started ({reason})."
                    )
                }
                _ => "Agent Interface Core stopped answering after it was started.".to_owned(),
            });
            return;
        }
        self.repaired = true;
        self.service = Service::Starting;
        let mut request = self.setup_request.take();
        let work = cx.background_executor().spawn(async move {
            let result = carry_on(&probe, &mut request, saved.as_deref(), joined);
            (result, request)
        });
        self.starting = Some(cx.spawn(async move |view, cx| {
            let (result, request) = work.await;
            let _ = view.update(cx, |view, cx| {
                view.setup_request = request;
                // The person went on with terminals meanwhile: nothing it
                // found is carried on with, or saved to be.
                if view.leaving.is_some() {
                    return;
                }
                match result {
                    Ok(Carried::Joined(bind)) => view.reached(*bind, cx),
                    Ok(carried) => {
                        if let Carried::Gone(now) = carried
                            && let Some(id) = view.resume.take()
                        {
                            view.resume_identity = None;
                            // What follows is decided by what is there now.
                            view.probe = Some(*now);
                            view.repaired = false;
                            if view.directory.is_none() {
                                remember(|settings| forget_profile(settings, &id));
                            }
                        }
                        view.service = Service::Ready;
                        view.start_service(cx);
                    }
                    Err((service, joined)) => {
                        if joined {
                            view.joined.get_or_insert_default();
                        }
                        // The reason may be the service's own words, which stay out of the log.
                        tracing::warn!(event = "setup_service_failed", "Agent service not started");
                        view.service = service;
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Make the first profile's flow, or carry on with the one made before.
    fn make_flow(&mut self, client: Client, window: &mut Window, cx: &mut Context<Self>) {
        let directory = self.directory.clone();
        let setup = self.probe.clone().map(|probe| {
            let saved = self.resume.clone();
            // This run's request and the name it was for, while setup says the
            // same request may follow: Try again sends it again. Kept in memory.
            let request = std::sync::Mutex::new((None::<String>, String::new()));
            let (asked, waited) = ((probe.clone(), saved.clone()), (probe, saved));
            flow::FirstRunSetup {
                set_up: std::sync::Arc::new(move |name: &str| {
                    let mut request = request
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if request.1 != name {
                        *request = (None, name.to_owned());
                    }
                    set_up(&asked.0, &mut request.0, asked.1.as_deref(), name)
                }),
                ready: std::sync::Arc::new(move |id: &str| {
                    ready(&waited.0, waited.1.as_deref(), id)
                }),
            }
        });
        let flow = cx.new(|cx| {
            let mut flow = Flow::new(client.clone(), directory, String::new(), None, window, cx);
            flow.for_first_run(setup, self.stops.clone(), cx);
            if let Some(id) = self.resume.take() {
                flow.open_existing(id, self.resume_identity.take(), cx);
            }
            flow
        });
        // During the scene, keys skip it. After it the chosen screen takes them.
        if self.stage == Stage::Scene {
            window.focus(&self.focus, cx);
        } else {
            window.focus(&flow.read(cx).focus_handle(cx), cx);
        }
        let events = cx.subscribe_in(&flow, window, move |view, flow, event, window, cx| {
            // Once the person chose to leave (e.g. Continue with terminals),
            // ignore any late setup completion arriving during the fade-out so
            // it never re-records setup_profile.
            if view.leaving.is_some() {
                return;
            }
            match event {
                // Setup made or kept it: carry on with it after a restart
                // (default library only; explicit `--data-dir` launches never
                // resume global setup state).
                flow::Event::Adopted(id, typed) => {
                    if view.directory.is_none() {
                        let (id, typed) = (id.clone(), typed.clone());
                        remember(|settings| {
                            settings.setup_profile = Some(id);
                            settings.setup_identity = typed;
                        });
                    }
                }
                flow::Event::Bind(selected) => {
                    // The keys may be beside the card or on a size control.
                    // Give them back to the flow as it opens the guide.
                    if view.stage == Stage::Profile && view.focus.contains_focused(window, cx) {
                        window.focus(&flow.read(cx).focus_handle(cx), cx);
                    }
                    if view.directory.is_none() {
                        let id = selected.item().profile_id.clone();
                        remember(|settings| {
                            settings.setup_profile = Some(id);
                            settings.setup_identity = None;
                        });
                    }
                    cx.emit(Event::Bind(Box::new(FirstBind {
                        item: selected.item().clone(),
                        connection: selected.connection().clone(),
                        client: client.clone(),
                    })));
                }
                flow::Event::Open(open) => {
                    view.opening = Some((open.clone(), None));
                    cx.emit(Event::Open(open.clone()));
                }
                flow::Event::Skip => view.apply_choice(NeedsChoice::Skip, cx),
                flow::Event::Terminal => view.apply_choice(NeedsChoice::ContinueWithTerminals, cx),
                // A restart doesn't carry on with a profile that is gone.
                flow::Event::Gone(id) => {
                    if flow.read(cx).opening_profile() {
                        view.profile_removed(id, cx);
                    }
                    if view.directory.is_none() {
                        let id = id.clone();
                        remember(|settings| forget_profile(settings, &id));
                    }
                }
                flow::Event::Close => {}
            }
        });
        self.found = false;
        self.flow = Some((flow, events));
    }

    /// Install what's missing, then check again.
    fn install(&mut self, cx: &mut Context<Self>) {
        let Some(probe) = &self.probe else {
            return;
        };
        let names = missing(probe);
        // An installer that was opened and closed without installing can be
        // opened again.
        if names.is_empty() || self.installing == Some(Installing::Running) {
            return;
        }
        let (installer, path_env) = (self.installer, probe.path_env.clone());
        self.installing = Some(Installing::Running);
        self.raising = None;
        let work = cx.background_executor().spawn(async move {
            let mut outcome = install::Outcome::Done;
            for name in names {
                outcome = installer(name, &path_env);
                if outcome != install::Outcome::Done {
                    break;
                }
            }
            outcome
        });
        cx.spawn(async move |view, cx| {
            let outcome = work.await;
            let _ = view.update(cx, |view, cx| view.installed(outcome, cx));
        })
        .detach();
        cx.notify();
    }

    fn installed(&mut self, outcome: install::Outcome, cx: &mut Context<Self>) {
        self.installing = match outcome {
            install::Outcome::Done => None,
            install::Outcome::Opened => {
                self.watch(cx);
                self.raise(install::in_front, cx);
                Some(Installing::Opened)
            }
            install::Outcome::Failed(reason) => Some(Installing::Failed(reason)),
        };
        self.check(cx);
    }

    /// Bring the system installer that opened to the front. `in_front` asks for
    /// that and says whether it is there. The first time it is ends this for
    /// good, so a person who then returns to the app stays in it.
    fn raise(&mut self, mut in_front: impl FnMut() -> bool + 'static, cx: &mut Context<Self>) {
        self.raising = Some(cx.spawn(async move |_, cx| {
            for _ in 0..RAISE_LOOKS {
                if in_front() {
                    break;
                }
                cx.background_executor().timer(RAISE_POLL).await;
            }
        }));
    }

    /// While a system installer first run opened is running, check now and
    /// then until what it installs is found.
    fn watch(&mut self, cx: &mut Context<Self>) {
        if self.watching {
            return;
        }
        self.watching = true;
        cx.spawn(async |view, cx| {
            loop {
                cx.background_executor().timer(WATCH).await;
                let open = view.update(cx, |view, cx| {
                    let open = view.installing == Some(Installing::Opened);
                    if open {
                        view.check(cx);
                    } else {
                        view.watching = false;
                    }
                    open
                });
                if !matches!(open, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// What the person sees next, once it is known: what needs them, else the
    /// first profile. `None` while the check or the service is still going.
    fn next(&self) -> Option<Stage> {
        if self.binding == Some(Binding::Failed) || matches!(self.opening, Some((_, Some(_)))) {
            return Some(Stage::Needs);
        }
        let probe = self.probe.as_ref()?;
        if !missing(probe).is_empty() {
            return Some(Stage::Needs);
        }
        match (&self.service, &self.flow) {
            (Service::Failed(_) | Service::Unserved(_), _) => Some(Stage::Needs),
            (Service::Ready, Some(_)) => Some(Stage::Profile),
            (Service::Ready, None) if self.way.is_some() => Some(Stage::Way),
            _ => None,
        }
    }

    /// Homebrew's tmux as a command to copy. The app never runs it.
    fn brew_tmux(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (t, c) = (tokens(), colors());
        let copy = if self.copied { "Copied" } else { "Copy" };
        ui::text(
            div()
                .mt(px(t.space.s10))
                .px(px(t.space.s10))
                .py(px(t.space.s8))
                .flex()
                .items_center()
                .gap(px(t.space.s8))
                .rounded(px(t.radius.row))
                .bg(c.field)
                .border(px(t.size.hairline))
                .border_color(c.line)
                .text_color(c.muted),
            &t.text.meta,
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child("Homebrew is on this Mac. Run this in a terminal, then try again.")
                .child(
                    div()
                        .text_color(c.code)
                        .font_family(t.font.mono.clone())
                        .child(BREW_TMUX),
                ),
        )
        .child(
            ui::text_action("own-tmux-copy", copy)
                .debug_selector(|| "own-tmux-copy".into())
                .on_click(
                    cx.listener(|view, _, _, cx| view.apply_choice(NeedsChoice::CopyBrewTmux, cx)),
                ),
        )
    }

    /// `button` as the screen's main one, which does `choice`.
    fn main_button(
        button: gpui::Stateful<gpui::Div>,
        choice: Option<NeedsChoice>,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        button.when_some(choice, |button, choice| {
            button
                .on_click(cx.listener(move |view, _, _, cx| view.apply_choice(choice.clone(), cx)))
        })
    }

    /// A screen that needs the person: an install, or a service that won't
    /// start. One button, and for the service, a way on with terminals.
    fn needs(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(SharedString, SharedString, AnyElement)> {
        let (t, c) = (tokens(), colors());
        let note = |text: SharedString, attention: bool| {
            div().pt(px(t.space.s10)).child(
                ui::text(
                    div().w_full().text_center().text_color(if attention {
                        c.attention_text
                    } else {
                        c.muted
                    }),
                    &t.text.meta,
                )
                .child(text),
            )
        };
        let screen = self.needs_screen()?;
        let main = self.main_choice(&screen);
        let busy = main.is_none();
        match screen {
            NeedsScreen::BindFailed => Some(Self::binding_screen(main, cx)),
            NeedsScreen::OpenFailed { reason, .. } => {
                let copy = reason_copy("Copy the reason", reason);
                let body = ui::setup_card(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(Self::main_button(
                            ui::setup_button("open-again", "Try again", true, false)
                                .debug_selector(|| "open-again".into()),
                            main,
                            cx,
                        ))
                        .child(copy),
                )
                .child(
                    ui::setup_actions().justify_end().child(
                        ui::text_action("terminals-only", "Use a terminal instead")
                            .debug_selector(|| "terminals-only".into())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.apply_choice(NeedsChoice::OpenFailedTerminals, cx)
                            })),
                    ),
                )
                .into_any_element();
                Some((
                    "Your orchestrator couldn\u{2019}t open".into(),
                    reason.into(),
                    body,
                ))
            }
            NeedsScreen::OwnTmuxFailed { reason, brew } => {
                // The check itself puts the app's tmux in place.
                let label = if busy {
                    "Checking\u{2026}"
                } else {
                    "Try again"
                };
                let again = ui::setup_button("own-tmux-again", label, true, busy)
                    .debug_selector(|| "own-tmux-again".into());
                let again = Self::main_button(again, main, cx);
                let copy = reason_copy("Copy", &reason);
                let body = ui::setup_card(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(again)
                        .child(note(reason.into(), true))
                        .child(copy)
                        .when(brew, |card| card.child(self.brew_tmux(cx))),
                )
                .into_any_element();
                Some((
                    "Terminals can\u{2019}t start yet".into(),
                    TMUX_LINE.into(),
                    body,
                ))
            }
            NeedsScreen::Missing {
                names,
                allows_terminals,
            } => {
                let what = names
                    .iter()
                    .map(|name| if *name == "git" { "Git" } else { name })
                    .collect::<Vec<_>>()
                    .join(" and ");
                let line = match names.as_slice() {
                    ["tmux"] => TMUX_LINE,
                    ["git"] => "Your agents use Git for their work.",
                    _ => {
                        "Agent Interface keeps your terminals running with tmux, and your agents use Git for their work."
                    }
                };
                // A tmux that is there but too old: what it is and needs.
                let line = match self.probe.as_ref().and_then(|p| p.tmux_refused.as_ref()) {
                    Some(refused) => format!("{line} {refused}"),
                    None => line.to_owned(),
                };
                let label = if busy {
                    format!("Installing {what}\u{2026}")
                } else if matches!(self.installing, Some(Installing::Failed(_))) {
                    "Try again".to_owned()
                } else {
                    format!("Install {what}")
                };
                let body = ui::setup_card(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(
                            Self::main_button(
                                ui::setup_button("install-missing", label.clone(), true, busy)
                                    .debug_selector(|| "install-missing".into()),
                                main,
                                cx,
                            ),
                        )
                        .children(match &self.installing {
                            Some(Installing::Opened) => Some(note(
                                format!("Finish Apple’s installer. If you don’t see it, choose {label} again. This screen moves on by itself.")
                                    .into(),
                                false,
                            )),
                            Some(Installing::Failed(reason)) => {
                                let copy = reason_copy("Copy", reason);
                                Some(note(reason.clone().into(), true).child(copy))
                            }
                            None => Some(note(
                                "If you’ve already installed it, choose Check again.".into(),
                                false,
                            )),
                            _ => None,
                        }),
                )
                .child(
                    ui::setup_actions()
                        .flex_wrap()
                        .justify_between()
                        .gap(px(t.space.s16))
                        // Installed from a terminal meanwhile: found
                        // without running the installer again.
                        .when(!busy, |row| {
                            row.child(
                                ui::text_action("missing-again", "Check again")
                                    .debug_selector(|| "missing-again".into())
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.apply_choice(NeedsChoice::CheckMissingAgain, cx)
                                    })),
                            )
                        })
                        .when(allows_terminals, |row| {
                            row.child(
                                ui::text_action("terminals-only", "Continue with terminals")
                                    .debug_selector(|| "terminals-only".into())
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.apply_choice(NeedsChoice::ContinueWithTerminals, cx)
                                    })),
                            )
                        }),
                )
                .into_any_element();
                Some((
                    format!("Install {what} to continue").into(),
                    line.into(),
                    body,
                ))
            }
            NeedsScreen::CoreMissing => {
                let body = ui::setup_card(
                    div().w_full().flex().flex_col().child(Self::main_button(
                        ui::setup_button("terminals-only", "Continue with terminals", true, false)
                            .debug_selector(|| "terminals-only".into()),
                        main,
                        cx,
                    )),
                )
                .child(
                    ui::setup_actions().justify_end().child(
                        ui::text_action("service-again", "Check again")
                            .debug_selector(|| "service-again".into())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.apply_choice(NeedsChoice::CheckCoreAgain, cx)
                            })),
                    ),
                )
                .into_any_element();
                Some((
                    "Agent Interface Core isn\u{2019}t installed".into(),
                    "Agent Interface Core runs your agents. Your terminals work without it. Once it is installed, choose Check again, or add a profile later in Settings \u{2192} Profiles.".into(),
                    body,
                ))
            }
            NeedsScreen::ServiceFailed { reason, line } => {
                if let Some(parts) = self.unreached(&reason, main.clone(), cx) {
                    return Some(parts);
                }
                let body = ui::setup_card(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(Self::main_button(
                            ui::setup_button("service-again", "Try again", true, false)
                                .debug_selector(|| "service-again".into()),
                            main,
                            cx,
                        ))
                        // Open, the details have it.
                        .children(
                            line.as_deref()
                                .filter(|_| !self.details)
                                .map(|line| reason_copy("Copy the reason", line)),
                        )
                        .when(self.details, |body| {
                            body.child(
                                div().pt(px(t.space.s10)).child(
                                    ui::text(
                                        div()
                                            .px(px(t.space.s10))
                                            .py(px(t.space.s8))
                                            .rounded(px(t.radius.row))
                                            .bg(c.field)
                                            .border(px(t.size.hairline))
                                            .border_color(c.line)
                                            .text_color(c.muted),
                                        &t.text.meta,
                                    )
                                    .child(
                                        div()
                                            .font_family(t.font.mono.clone())
                                            .child(reason.clone()),
                                    )
                                    .child(reason_copy("Copy", &reason)),
                                ),
                            )
                        }),
                )
                .child(
                    ui::setup_actions()
                        .justify_between()
                        .gap(px(t.space.s20))
                        .child(
                            ui::text_action("terminals-only", "Continue with terminals")
                                .debug_selector(|| "terminals-only".into())
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.apply_choice(NeedsChoice::ContinueWithTerminals, cx)
                                })),
                        )
                        .child(
                            ui::text_action(
                                "service-details",
                                if self.details {
                                    "Hide details"
                                } else {
                                    "Details"
                                },
                            )
                            .child(ui::icon(
                                if self.details {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                },
                                t.size.icon - t.space.s2,
                                c.muted,
                            ))
                            .debug_selector(|| "service-details".into())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.apply_choice(NeedsChoice::ToggleDetails, cx)
                            })),
                        ),
                )
                .into_any_element();
                // Core can explain why it is unavailable or what to do next.
                let line = match line {
                    Some(reason) => reason.into(),
                    None => "Agent Interface couldn\u{2019}t start the service that runs your agents. Your terminals still work.".into(),
                };
                Some(("Agents can\u{2019}t start yet".into(), line, body))
            }
        }
    }
}

/// The Copy of why something failed, under what says it.
fn reason_copy(label: &'static str, reason: &str) -> gpui::Div {
    div()
        .pt(px(tokens().space.s6))
        .flex()
        .justify_center()
        .child(ui::copy_reason(
            "first-reason-copy",
            label,
            reason.to_owned(),
        ))
}

impl Render for Onboarding {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::design::with_lifted(|| {
            super::design::Lifted(self.screen(window, cx).into_any_element())
        })
    }
}

impl Onboarding {
    fn screen(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (t, c) = (tokens(), colors());
        if let Some(client) = self.pending_flow.take() {
            self.make_flow(client, window, cx);
        }
        // The window has reconciled its saves before drawing first run.
        // A profile already bound on an earlier run needs no save at all.
        if self.binding.is_none()
            && let Some((flow, _)) = &self.flow
            && flow.read(cx).waiting_for_workspace()
        {
            flow.update(cx, |flow, cx| flow.workspace_ready(cx));
        }
        if let Some(reveal) = self.reveal() {
            if reveal >= 1.0 {
                cx.emit(Event::Done);
            } else {
                window.request_animation_frame();
            }
        }
        let handoff = t.motion.scene_handoff_ms;
        let next = self.next();
        // What follows the scene must be known at its handoff, so the face
        // waits there, at rest on the icon, until it is.
        let waiting =
            self.stage == Stage::Scene && next.is_none() && self.clock.ms() >= handoff - 1.0;
        if waiting {
            self.clock.set(handoff - 1.0);
        }
        if self.stage == Stage::Scene
            && self.clock.ms() >= t.motion.scene_ms
            && let Some(next) = next
        {
            self.stage = next;
            if self.directory.is_none() {
                remember(|settings| settings.intro_seen = true);
            }
            if let Some((flow, _)) = &self.flow {
                window.focus(&flow.read(cx).focus_handle(cx), cx);
            }
        } else if self.stage != Stage::Scene
            && let Some(next) = next
            && next != self.stage
        {
            self.stage = next;
            if let Some(focus) = self.wants_keys(window, cx) {
                window.focus(&focus, cx);
            }
        }
        let by_keys = self.goes_by_keys(next, cx);
        // The keys stay with first run while it gets things ready, for what
        // comes next.
        let waits = next.is_none() && self.stage != Stage::Scene && self.leaving.is_none();
        let back = self.can_ask_again(cx).then(|| self.back_control(cx));
        let scene = (self.stage == Stage::Scene).then(|| scene::Scene::at(self.clock.ms()));
        let height = f32::from(window.viewport_size().height);
        let caption = window_controls::caption_height(window, cx);
        let setup_top = ui::setup_top(height, caption);
        let settled = || scene::mark(t.size.setup_mark, scene::Face::icon(), 1.0);
        let flow = self.flow.as_ref().map(|(flow, _)| flow.clone());
        let stops = self.stops.clone();
        let narrow = !corner_is_clear(window);
        // The screen, and whether Interface size is in its column.
        let build = |cx: &mut Context<Self>| match (&scene, next, flow) {
            // After the scene, the flow draws its own screens.
            (None, Some(Stage::Profile), Some(flow)) => {
                let foot = narrow.then(size_in_column);
                let stage = flow.update(cx, |flow, cx| {
                    flow.stage("first-run", setup_top, settled(), foot, window, cx)
                });
                let stage = stage.when(by_keys, |stage| stage.track_scroll(&stops.scroll));
                (stage.into_any_element(), narrow)
            }
            (scene, next, flow) => {
                let parts = match next {
                    Some(Stage::Needs) => self.needs(cx),
                    Some(Stage::Way) => self.way_parts(cx),
                    None => self.opening_joined().or_else(|| self.starting_core()),
                    Some(Stage::Profile) => flow.map(|flow| {
                        let parts = flow.update(cx, |flow, cx| flow.parts(window, cx));
                        (parts.title, parts.line, parts.body)
                    }),
                    _ => None,
                };
                let scroll = by_keys.then_some(&self.stops.scroll);
                // Over the scene, and with no column, the corner is clear.
                let inside = narrow && scene.is_none() && parts.is_some();
                let parts = parts.map(|(title, line, body)| {
                    let body = if inside {
                        over_interface_size(body)
                    } else {
                        body
                    };
                    (title, line, body)
                });
                let content =
                    opening_content("first-run", height, caption, *scene, parts, waiting, scroll);
                (content, inside)
            }
        };
        let draw = |cx: &mut Context<Self>| {
            let (content, inside) = build(cx);
            (content, (!inside).then(interface_size))
        };
        let (content, sizes) = if by_keys {
            stops.draw(cx, draw)
        } else {
            draw(cx)
        };
        let skip = scene.map(|s| {
            skip_control(s.controls).on_click(cx.listener(|view, _, _, cx| view.skip(cx)))
        });
        div()
            .absolute()
            .inset_0()
            .bg(ui::window_fill())
            .text_color(c.text)
            .font_family(t.font.ui.clone())
            .occlude()
            .opacity(1.0 - self.reveal().unwrap_or(0.0))
            .when(self.stage == Stage::Scene, |root| {
                root.track_focus(&self.focus)
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                        let keys = &event.keystroke.modifiers;
                        if !(keys.platform || keys.control || keys.alt) {
                            view.skip(cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(scene::ticker(self.clock.clone()))
            })
            .when(waits, |root| root.track_focus(&self.focus))
            .when(by_keys && self.stage == Stage::Profile, |root| {
                root.on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|view, _, window, cx| {
                        // A click beside the card gave the stage the keys. Return
                        // them to the card, leaving a focused field or button alone.
                        if view.focus.is_focused(window)
                            && let Some((flow, _)) = &view.flow
                            && let Some(card) = flow.read(cx).card_focus(cx)
                        {
                            window.focus(&card, cx);
                        }
                    }),
                )
            })
            .when(by_keys, |root| {
                root.track_focus(&self.focus)
                    .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                        view.screen_key(event, window, cx)
                    }))
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                        view.main_key(event, window, cx)
                    }))
            })
            .when(back.is_some(), |root| {
                root.capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                    view.back_key(event, window, cx)
                }))
            })
            .child(content)
            .when(scene.is_some(), |root| {
                root.child(div().absolute().inset_0().occlude().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, _, cx| view.skip(cx)),
                ))
            })
            .children(skip)
            .children(back)
            .children(sizes)
    }
}

/// The opening can settle on Terms or on a setup screen for a returning user.
/// It stands in a window `height` tall, under a title bar of the app's own that
/// is `caption` tall. `scroll` is what moves the column, for a screen that
/// brings a focused control into view.
pub(super) fn opening_content(
    id: &'static str,
    height: f32,
    caption: f32,
    scene: Option<scene::Scene>,
    parts: Option<(SharedString, SharedString, AnyElement)>,
    waiting: bool,
    scroll: Option<&gpui::ScrollHandle>,
) -> AnyElement {
    let (t, c) = (tokens(), colors());
    let setup_top = ui::setup_top(height, caption);
    let scene_top = (height * (150. / 720.) - caption).max(setup_top);
    let settled = || scene::mark(t.size.setup_mark, scene::Face::icon(), 1.0);
    let getting_ready = waiting || (scene.is_none() && parts.is_none());
    let shown = scene.map_or(1.0, |scene| scene.into);
    let form = scene.map_or(1.0, |scene| scene.form);
    let (title, line, body) = match parts {
        Some((title, line, body)) => (
            ui::setup_title(title).opacity(shown).into_any_element(),
            ui::setup_line(line).opacity(shown).into_any_element(),
            div()
                .relative()
                .top(px(scene::WORDS_PX * (1.0 - form)))
                .opacity(form)
                .child(body)
                .into_any_element(),
        ),
        None => (
            div().h(px(t.space.s28)).into_any_element(),
            div().into_any_element(),
            div().into_any_element(),
        ),
    };
    // The app's name and tagline sit where the screen's words will.
    let (name, tagline, mark, top) = match scene {
        Some(scene) => (
            scene.name,
            scene.line,
            scene::mark(scene.mark_size(), scene.face, scene.tile),
            scene.top(scene_top, setup_top),
        ),
        // Without the scene, the name stays while things get ready.
        None => (
            if getting_ready { 1.0 } else { 0.0 },
            0.0,
            settled(),
            setup_top,
        ),
    };
    let (tagline, tagline_shown): (AnyElement, f32) = if getting_ready {
        (
            div()
                .flex()
                .justify_center()
                .items_center()
                .gap(px(t.space.s8))
                .child(ui::sending_spinner("onboarding-ready"))
                .child(
                    ui::text(div().text_color(c.muted), &t.text.scene_line)
                        .child("Getting things ready\u{2026}"),
                )
                .into_any_element(),
            1.0,
        )
    } else {
        (ui::setup_line(TAGLINE).into_any_element(), tagline)
    };
    let swap = |under: AnyElement, over: AnyElement, shown: f32| {
        div().relative().w_full().child(under).child(
            div()
                .absolute()
                .top(px(scene.map_or(0., |s| {
                    (1. - s.settle) * t.space.s10 + scene::WORDS_PX * (1. - shown)
                })))
                .left_0()
                .w_full()
                .opacity(shown)
                .child(over),
        )
    };
    ui::setup_stage(
        id,
        top,
        mark,
        swap(
            title,
            ui::text(
                div().w_full().text_center().text_color(c.text),
                &t.text.scene_title,
            )
            .child("Agent Interface")
            .into_any_element(),
            name,
        ),
        swap(line, tagline, tagline_shown),
        div().child(body),
    )
    .when_some(scroll, |stage, scroll| stage.track_scroll(scroll))
    .into_any_element()
}

pub(super) fn corner(left: bool) -> gpui::Div {
    let t = tokens();
    ui::text(
        div()
            .absolute()
            .bottom(px(t.space.s16))
            .when(left, |el| el.left(px(t.space.s20)))
            .when(!left, |el| el.right(px(t.space.s20)))
            .flex()
            .items_center()
            .gap(px(t.space.s10))
            .text_color(colors().muted),
        &t.text.status,
    )
}

pub(super) fn skip_control(shown: f32) -> gpui::Stateful<gpui::Div> {
    corner(true)
        .id("skip-scene")
        .opacity(shown)
        .cursor_pointer()
        .child("Skip")
        .child(ui::keycap("esc"))
}

/// Interface size, in the corner beside the column.
pub(super) fn interface_size() -> gpui::Div {
    size_steps(corner(false).occlude())
}

/// Whether the corner is clear of the column: in a narrower window what stands
/// there would lie over it.
pub(super) fn corner_is_clear(window: &Window) -> bool {
    let beside = f32::from(window.viewport_size().width) - tokens().size.setup_column;
    beside / 2. >= CORNER
}

/// `body` with Interface size under it, at the column's end.
pub(super) fn over_interface_size(body: AnyElement) -> AnyElement {
    div()
        .w_full()
        .child(body)
        .child(size_in_column())
        .into_any_element()
}

fn size_in_column() -> gpui::Div {
    let t = tokens();
    size_steps(ui::text(
        div()
            .w_full()
            .pt(px(t.space.s16))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(t.space.s10))
            .text_color(colors().muted),
        &t.text.status,
    ))
}

/// Interface size's words and steps, in `row`.
fn size_steps(row: gpui::Div) -> gpui::Div {
    let t = tokens();
    let percent = super::zoom::percent();
    let sizes = super::zoom::SIZES;
    let at = sizes.iter().position(|v| *v == percent).unwrap_or(1);
    // At the end of the sizes a step still keeps the keys it has: they would
    // fall to the screen, whose main button the next Enter would press.
    let step = |id: &'static str, icon: &'static str, next: Option<u32>| {
        div()
            .id(id)
            .size(px(t.size.revision_step))
            .rounded(px(t.radius.icon_button))
            .map(ui::stop_quiet)
            .flex()
            .items_center()
            .justify_center()
            .child(ui::icon(icon, t.size.icon, colors().muted))
            .opacity(if next.is_some() { 1. } else { 0.4 })
            .when_some(next, |el, next| {
                el.cursor_pointer()
                    .hover(|el| el.bg(ui::wash(true)))
                    .on_click(move |_, _, cx| {
                        if super::terms::pending() {
                            // Persist together with acceptance, never before a folder choice.
                            super::zoom::set(next);
                        } else {
                            remember(|s| s.interface_size = next);
                        }
                        super::zoom::relayout(cx);
                    })
            })
    };
    row.debug_selector(|| "interface-size".into())
        .child("Interface size")
        .child(
            div()
                .flex()
                .items_center()
                .bg(ui::wash(false))
                .rounded(px(t.radius.icon_button))
                .child(step(
                    "setup-smaller",
                    "minus",
                    at.checked_sub(1).map(|i| sizes[i]),
                ))
                .child(
                    ui::mono(format!("{percent}%"))
                        .w(px(t.space.s24 * 2.))
                        .text_center(),
                )
                .child(step("setup-larger", "plus", sizes.get(at + 1).copied())),
        )
}

/// Set this computer up with a first profile named `name`, or keep the one
/// it has, and return that profile, not yet waited for ([`ready`]). Setup
/// decides what this computer is: it keeps a profile it has, or makes the
/// first one and starts this installation's service. `request` is this
/// run's setup request, kept for Try again while setup says it may follow.
/// On failure, the service's own failure of `saved`, the first profile made
/// before, is shown, or with nothing saved the first failed profile's.
/// Blocks; runs off the UI thread.
fn set_up(
    probe: &Probe,
    request: &mut Option<String>,
    saved: Option<&str>,
    name: &str,
) -> Result<install::FirstProfile, String> {
    let Some(core) = probe.path("agent-interface") else {
        return Err("Agent Interface Core isn't installed on this computer.".into());
    };
    // A failed profile's own reason goes before setup's or the wait's.
    let failure =
        |otherwise: String| probe::saved_failure(probe.client(), saved).unwrap_or(otherwise);
    install::initialize_core(core, &probe.path_env, request, name)
        .map_err(failure)?
        .ok_or_else(|| {
            "Agent Interface Core's setup didn't say which profile it set up.".to_owned()
        })
}

/// Forget the saved identity only if it belongs to the removed profile.
fn forget_profile(settings: &mut Settings, id: &str) {
    if settings.setup_profile.as_deref() == Some(id) {
        settings.setup_profile = None;
        settings.setup_identity = None;
    }
}

/// A newly initialized profile gets the full time to appear.
fn ready(probe: &Probe, saved: Option<&str>, id: &str) -> Result<(), String> {
    let state = probe::answers(probe.client(), Some(id));
    match wait_for_profile(probe, id, state, false) {
        Core::Running => Ok(()),
        Core::Outdated(reason) => Err(reason),
        _ => Err(wait_failure(probe, id, saved)),
    }
}

/// The profile's own reason, then the saved one's when that is another.
fn wait_failure(probe: &Probe, id: &str, saved: Option<&str>) -> String {
    probe::saved_failure(probe.client(), Some(id))
        .or_else(|| saved.filter(|saved| *saved != id)
            .and_then(|saved| probe::saved_failure(probe.client(), Some(saved))))
        .unwrap_or_else(|| format!(
            "Agent Interface Core was set up but did not answer (waited {} s). Its log is service.log in Agent Interface Core's directory.",
            SERVICE_WAIT.as_secs()
        ))
}

/// Check only this ID. On resume the profile existed before; a readable
/// listing can confirm its removal or failure as soon as it is available.
fn wait_for_profile(probe: &Probe, id: &str, mut state: Core, resuming: bool) -> Core {
    let deadline = Instant::now() + SERVICE_WAIT;
    loop {
        match state {
            Core::Running | Core::Outdated(_) => return state,
            Core::Gone | Core::Failed(_) if resuming => return state,
            _ if Instant::now() >= deadline => return state,
            _ => std::thread::sleep(SERVICE_POLL),
        }
        state = probe::answers(probe.client(), Some(id));
    }
}

/// What this computer is missing for terminals and agents: tmux, Git.
fn missing(probe: &Probe) -> Vec<&'static str> {
    let mut names = Vec::new();
    if probe.tmux.is_none() {
        names.push("tmux");
    }
    // Apple's /usr/bin/git without the developer tools only offers them.
    if !probe
        .path("git")
        .is_some_and(|git| agent_interface_code::git::is_git(git))
    {
        names.push("git");
    }
    names
}

#[cfg(all(test, not(feature = "skip-shell-tests")))]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        rc::Rc,
    };

    #[test]
    fn only_completed_setup_skips_onboarding() {
        let mut preferences = Settings::parse("theme = \"light\"\nfont_size = 14\n");
        assert!(first_run(&preferences));
        assert!(!needs_core_setup(&preferences));
        preferences.intro_seen = true;
        assert!(first_run(&preferences));
        assert!(!needs_core_setup(&preferences));
        // done = true without core = true, as after the last profile was removed, triggers the check.
        preferences = Settings::parse("[setup]\nintro_seen = true\ndone = true\n");
        assert!(!first_run(&preferences));
        assert!(needs_core_setup(&preferences));
        // Opening stage skips the intro animation then.
        assert_eq!(
            opening_stage(&preferences, || panic!("reduce_motion must not be queried")),
            Stage::Needs
        );
        preferences.setup_core = true;
        assert!(!needs_core_setup(&preferences));
        // An interrupted upgrade setup with a saved setup_profile must resume
        // via first_run rather than being silently marked complete.
        preferences.setup_core = false;
        preferences.setup_profile = Some("prof-interrupted".into());
        assert!(first_run(&preferences));
        assert!(!needs_core_setup(&preferences));
    }

    #[test]
    fn core_upgrade_action_distinguishes_running_uninitialized_and_absent_core() {
        let running = Probe::for_test(
            "/usr/bin",
            vec![(
                "agent-interface",
                PathBuf::from("/usr/local/bin/agent-interface"),
            )],
            Some(PathBuf::from("/usr/bin/tmux")),
            Core::Running,
        );
        assert_eq!(
            core_upgrade_action(&running, false),
            CoreUpgradeAction::AlreadyRunning
        );
        // Pending setup takes precedence even when Core is already running.
        assert_eq!(
            core_upgrade_action(&running, true),
            CoreUpgradeAction::StartSetup
        );

        for unready in [
            Core::NotSetUp,
            Core::ListUnavailable,
            Core::Unreachable("not answering"),
            Core::Failed("stopped".into()),
            Core::Outdated("old".into()),
        ] {
            let probe = Probe::for_test(
                "/usr/bin",
                vec![(
                    "agent-interface",
                    PathBuf::from("/usr/local/bin/agent-interface"),
                )],
                Some(PathBuf::from("/usr/bin/tmux")),
                unready,
            );
            assert_eq!(
                core_upgrade_action(&probe, false),
                CoreUpgradeAction::StartSetup
            );
        }

        // A relative Core path cannot build a Client and must not trap onboarding.
        let relative = Probe::for_test(
            ".",
            vec![("agent-interface", PathBuf::from("./agent-interface"))],
            Some(PathBuf::from("/usr/bin/tmux")),
            Core::NotSetUp,
        );
        assert_eq!(
            core_upgrade_action(&relative, false),
            CoreUpgradeAction::Skip
        );

        let absent = Probe::for_test(
            "/usr/bin",
            vec![("git", PathBuf::from("/usr/bin/git"))],
            Some(PathBuf::from("/usr/bin/tmux")),
            Core::NotSetUp,
        );
        assert_eq!(core_upgrade_action(&absent, false), CoreUpgradeAction::Skip);
    }

    #[gpui::test]
    fn opening_stage_short_circuits_reduce_motion_and_skip_jumps_scene_to_handoff(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut fresh = Settings::default();
        assert_eq!(opening_stage(&fresh, || false), Stage::Scene);
        assert_eq!(opening_stage(&fresh, || true), Stage::Needs);

        // Seen intro or resumed profile skips Stage::Scene without querying reduce_motion.
        fresh.intro_seen = true;
        assert_eq!(
            opening_stage(&fresh, || panic!("reduce_motion must not be queried")),
            Stage::Needs
        );
        let resumed = Settings {
            setup_profile: Some("profile-a".into()),
            ..Settings::default()
        };
        assert_eq!(
            opening_stage(&resumed, || panic!("reduce_motion must not be queried")),
            Stage::Needs
        );

        // Skipping during Stage::Scene jumps to handoff, never rewinds, and is a no-op outside Scene.
        let onboarding = cx.new(|cx| Onboarding::for_test(&Settings::default(), false, cx));
        let handoff = tokens().motion.scene_handoff_ms;
        onboarding.update(cx, |view, cx| {
            view.skip(cx);
            assert!(view.clock.ms() >= handoff);

            let past = handoff + 500.0;
            view.clock.set(past);
            view.skip(cx);
            assert!(view.clock.ms() >= past);

            view.stage = Stage::Needs;
            view.clock.set(10.0);
            let before = view.clock.origin();
            view.skip(cx);
            assert_eq!(view.clock.origin(), before);
        });
    }

    /// Where the app brings its own tmux nobody is asked to install one, and the
    /// page for Git, which is missing too, comes by itself.
    #[gpui::test]
    fn the_apps_tmux_that_failed_has_a_page_with_one_button(cx: &mut gpui::TestAppContext) {
        let tmux = Some(PathBuf::from("/usr/bin/tmux"));
        let no_git = Probe::for_test("/usr/bin", Vec::new(), tmux, Core::NotSetUp);
        let mut failed = Probe::for_test("/usr/bin", Vec::new(), None, Core::NotSetUp);
        failed.tmux_failed = Some("The disk is full.".into());
        *probe::FOUND.lock().unwrap() = Some(failed.clone());
        let (view, cx) =
            cx.add_window_view(|_, cx| Onboarding::for_test(&Settings::default(), true, cx));
        view.update(cx, |view, cx| view.apply_probe(failed.clone(), cx));
        let buttons = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            cx.refresh().unwrap();
            cx.run_until_parked();
            let all = [
                "own-tmux-again",
                "own-tmux-copy",
                "install-missing",
                "missing-again",
                "terminals-only",
            ];
            all.into_iter()
                .filter(|&name| cx.debug_bounds(name).is_some())
                .collect::<Vec<_>>()
        };
        let press_on = |button, cx: &mut gpui::VisualTestContext| {
            let at = cx.debug_bounds(button).unwrap().center();
            cx.simulate_click(at, gpui::Modifiers::default());
        };
        let press = |cx: &mut gpui::VisualTestContext| press_on("own-tmux-again", cx);
        assert_eq!(buttons(cx), ["own-tmux-again"]);

        // It is busy during a check, and a click then asks for no other.
        view.update(cx, |view, cx| {
            view.checking = true;
            cx.notify();
        });
        assert_eq!(buttons(cx), ["own-tmux-again"]);
        press(cx);
        view.update(cx, |view, _| {
            assert!(!view.recheck);
            view.checking = false;
        });

        // The same reason again leaves the page as it was, and nothing is installed.
        buttons(cx);
        press(cx);
        assert_eq!(buttons(cx), ["own-tmux-again"]);
        view.read_with(cx, |view, _| assert_eq!(view.installing, None));

        // Homebrew's is only a command to copy.
        failed.brew = true;
        *probe::FOUND.lock().unwrap() = Some(failed);
        press(cx);
        assert_eq!(buttons(cx), ["own-tmux-again", "own-tmux-copy"]);
        press_on("own-tmux-copy", cx);
        let copied = cx.read_from_clipboard().and_then(|item| item.text());
        assert_eq!(copied.as_deref(), Some("brew install tmux"));

        *probe::FOUND.lock().unwrap() = Some(no_git);
        press(cx);
        assert_eq!(
            buttons(cx),
            ["install-missing", "missing-again", "terminals-only"]
        );
        view.read_with(cx, |view, _| assert_eq!(view.installing, None));
    }

    #[gpui::test]
    fn check_again_forgets_why_the_last_click_failed(cx: &mut gpui::TestAppContext) {
        let onboarding = cx.new(|cx| Onboarding::for_test(&Settings::default(), true, cx));
        onboarding.update(cx, |view, cx| {
            view.checking = true;
            for (before, after) in [
                (Installing::Failed("The disk is full.".into()), None),
                (Installing::Opened, Some(Installing::Opened)),
            ] {
                view.installing = Some(before);
                view.apply_choice(NeedsChoice::CheckMissingAgain, cx);
                assert_eq!(view.installing, after);
            }
            assert!(view.recheck);
        });
    }

    #[gpui::test]
    fn an_opened_installer_is_brought_forward_only_until_it_is_there(
        cx: &mut gpui::TestAppContext,
    ) {
        let onboarding = cx.new(|cx| Onboarding::for_test(&Settings::default(), true, cx));
        // How often it was asked, when it comes at `there` and `then` is done
        // after the second time.
        let mut asked = |there: usize, then: Option<NeedsChoice>| {
            let looks = Rc::new(Cell::new(0));
            let count = looks.clone();
            onboarding.update(cx, |view, cx| {
                // One check is under way, so that none is started here.
                view.checking = true;
                view.raise(
                    move || {
                        count.set(count.get() + 1);
                        count.get() == there
                    },
                    cx,
                );
            });
            cx.run_until_parked();
            for look in 2..RAISE_LOOKS + 5 {
                cx.executor().advance_clock(RAISE_POLL);
                cx.run_until_parked();
                if look == 2
                    && let Some(choice) = then.clone()
                {
                    onboarding.update(cx, |view, cx| view.apply_choice(choice, cx));
                }
            }
            looks.get()
        };
        assert_eq!(asked(3, None), 3);
        assert_eq!(asked(usize::MAX, None), RAISE_LOOKS);
        assert_eq!(asked(usize::MAX, Some(NeedsChoice::CheckMissingAgain)), 2);
        assert_eq!(
            asked(usize::MAX, Some(NeedsChoice::ContinueWithTerminals)),
            2
        );
    }

    #[gpui::test]
    fn a_core_too_old_is_named_in_the_line(cx: &mut gpui::TestAppContext) {
        let found = vec![
            ("git", PathBuf::from("/usr/bin/git")),
            ("agent-interface", PathBuf::from("/usr/bin/agent-interface")),
        ];
        let tmux = Some(PathBuf::from("/usr/bin/tmux"));
        let probe = Probe::for_test("/usr/bin", found, tmux, Core::ListUnavailable);
        let expected = crate::desktop::profile_picker::core_too_old(
            "0.5.8",
            std::path::Path::new("/usr/bin/agent-interface"),
        );
        let onboarding = cx.new(|cx| Onboarding::for_test(&Settings::default(), true, cx));
        onboarding.update(cx, |view, cx| {
            view.service = Service::Unserved(expected.clone());
            // A later check takes nothing away while the service is as it was.
            view.apply_probe(probe, cx);
            assert!(matches!(
                view.needs_screen(),
                Some(NeedsScreen::ServiceFailed {
                    line: Some(note),
                    ..
                }) if note == expected
            ));
        });
    }

    #[gpui::test]
    fn missing_tools_core_retries_and_healthy_probe_drive_first_run_transitions(
        cx: &mut gpui::TestAppContext,
    ) {
        let root = tempfile::tempdir().unwrap();
        let core_bin = crate::desktop::tests::write_test_script(
            root.path(),
            "agent-interface",
            "#!/bin/sh\nexit 0\n",
        );

        let initial = Settings {
            setup_done: false,
            setup_profile: None,
            setup_identity: None,
            ..Settings::default()
        };
        initial.apply();

        let window = cx.add_window(|_, cx| Onboarding::for_test(&initial, true, cx));
        let onboarding = window.root(cx).unwrap();
        let events: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let recorded = events.clone();
        let _sub = cx.update(|cx| {
            cx.subscribe(&onboarding, move |_, event, _| {
                let kind = match event {
                    Event::Bind(_) => "bind",
                    Event::RetryBind => "retry bind",
                    Event::Open(_) => "open",
                    Event::Skip => "skip",
                    Event::Terminal => "terminal",
                    Event::Done => "done",
                };
                recorded.borrow_mut().push(kind);
            })
        });

        // Missing both tmux and git blocks terminal-only fallback.
        let both_missing = Probe::for_test("/usr/bin", vec![], None, Core::NotSetUp);
        window
            .update(cx, |view, _, cx| {
                view.apply_probe(both_missing, cx);
                assert_eq!(view.next(), Some(Stage::Needs));
                assert!(matches!(
                    view.needs_screen(),
                    Some(NeedsScreen::Missing {
                        names,
                        allows_terminals: false,
                    }) if names == vec!["tmux", "git"]
                ));
            })
            .unwrap();

        // Missing tmux alone still blocks terminal-only fallback.
        let missing_tmux = Probe::for_test(
            "/usr/bin",
            vec![("git", PathBuf::from("/usr/bin/git"))],
            None,
            Core::NotSetUp,
        );
        window
            .update(cx, |view, _, cx| {
                view.service = Service::Checking;
                view.apply_probe(missing_tmux, cx);
                assert_eq!(view.next(), Some(Stage::Needs));
                assert!(matches!(
                    view.needs_screen(),
                    Some(NeedsScreen::Missing {
                        names,
                        allows_terminals: false,
                    }) if names == vec!["tmux"]
                ));
            })
            .unwrap();

        // Missing git alone still allows continuing with terminals.
        let missing_git = Probe::for_test(
            "/usr/bin",
            vec![],
            Some(PathBuf::from("/usr/bin/tmux")),
            Core::NotSetUp,
        );
        window
            .update(cx, |view, _, cx| {
                view.service = Service::Checking;
                view.apply_probe(missing_git, cx);
                assert_eq!(view.next(), Some(Stage::Needs));
                assert!(matches!(
                    view.needs_screen(),
                    Some(NeedsScreen::Missing {
                        names,
                        allows_terminals: true,
                        ..
                    }) if names == vec!["git"]
                ));
            })
            .unwrap();

        // Missing core (tmux + git present) offers Continue with terminals + Check again;
        // "Check again" resets service to Checking, clears repaired, and queues a recheck.
        let missing_core = Probe::for_test(
            "/usr/bin",
            vec![("git", PathBuf::from("/usr/bin/git"))],
            Some(PathBuf::from("/usr/bin/tmux")),
            Core::NotSetUp,
        );
        window
            .update(cx, |view, _, cx| {
                view.installing = Some(Installing::Opened);
                view.service = Service::Checking;
                view.apply_probe(missing_core, cx);
                assert_eq!(view.installing, None);
                assert_eq!(view.next(), Some(Stage::Needs));
                assert!(matches!(
                    view.needs_screen(),
                    Some(NeedsScreen::CoreMissing)
                ));

                view.repaired = true;
                // Mark checking=true so CheckCoreAgain records recheck without spawning Probe::run().
                view.checking = true;
                view.apply_choice(NeedsChoice::CheckCoreAgain, cx);
                assert_eq!(view.service, Service::Checking);
                assert!(!view.repaired);
                assert!(view.recheck);
                view.checking = false;
                view.recheck = false;
            })
            .unwrap();

        // Outdated core stays on Needs and "Try again" resets service to Checking and queues a recheck.
        let outdated = Probe::for_test(
            "/usr/bin",
            vec![
                ("git", PathBuf::from("/usr/bin/git")),
                ("agent-interface", core_bin.clone()),
            ],
            Some(PathBuf::from("/usr/bin/tmux")),
            Core::Outdated("Upgrade Agent Interface Core to continue.".into()),
        );
        window
            .update(cx, |view, _, cx| {
                view.service = Service::Checking;
                view.apply_probe(outdated, cx);
                assert_eq!(view.next(), Some(Stage::Needs));
                assert!(matches!(
                    view.needs_screen(),
                    Some(NeedsScreen::ServiceFailed {
                        line: Some(note),
                        ..
                    }) if note == "Upgrade Agent Interface Core to continue."
                ));

                view.repaired = true;
                view.checking = true;
                view.apply_choice(NeedsChoice::RetryService, cx);
                assert_eq!(view.service, Service::Checking);
                assert!(!view.repaired);
                assert!(view.recheck);
                view.checking = false;
                view.recheck = false;
            })
            .unwrap();

        // A resumed profile whose repair already ran and still doesn't answer stays on Needs.
        let unreachable = Probe::for_test(
            "/usr/bin",
            vec![
                ("git", PathBuf::from("/usr/bin/git")),
                ("agent-interface", core_bin.clone()),
            ],
            Some(PathBuf::from("/usr/bin/tmux")),
            Core::Unreachable("service socket closed"),
        );
        window
            .update(cx, |view, _, cx| {
                view.resume = Some("profile-a".into());
                view.repaired = true;
                view.service = Service::Checking;
                view.apply_probe(unreachable, cx);
                assert_eq!(view.next(), Some(Stage::Needs));
                assert!(matches!(
                    &view.service,
                    Service::Failed(reason) if reason.contains("service socket closed")
                ));
                view.resume = None;
                view.repaired = false;
            })
            .unwrap();

        // Healthy core marks service Ready and constructing its flow advances next() to Stage::Profile.
        let healthy = Probe::for_test(
            "/usr/bin",
            vec![
                ("git", PathBuf::from("/usr/bin/git")),
                ("agent-interface", core_bin),
            ],
            Some(PathBuf::from("/usr/bin/tmux")),
            Core::Running,
        );
        window
            .update(cx, |view, window, cx| {
                view.service = Service::Checking;
                view.apply_probe(healthy, cx);
                assert_eq!(view.service, Service::Ready);
                let client = view.pending_flow.take().expect("queued flow client");
                view.make_flow(client, window, cx);
                assert_eq!(view.next(), Some(Stage::Profile));
                assert!(view.needs_screen().is_none());
            })
            .unwrap();

        // Choosing Continue with terminals from a missing-Git screen emits Event::Terminal,
        // marks setup_done, and starts reveal (with a second leave as a no-op).
        let fallback_window = cx.add_window(|_, cx| Onboarding::for_test(&initial, true, cx));
        let fallback_view = fallback_window.root(cx).unwrap();
        let fallback_events: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let rec2 = fallback_events.clone();
        let _sub2 = cx.update(|cx| {
            cx.subscribe(&fallback_view, move |_, event, _| {
                if matches!(event, Event::Terminal) {
                    rec2.borrow_mut().push("terminal");
                }
            })
        });
        let missing_git_only = Probe::for_test(
            "/usr/bin",
            vec![],
            Some(PathBuf::from("/usr/bin/tmux")),
            Core::NotSetUp,
        );
        fallback_window
            .update(cx, |view, _, cx| {
                view.apply_probe(missing_git_only, cx);
                assert!(matches!(
                    view.needs_screen(),
                    Some(NeedsScreen::Missing {
                        names,
                        allows_terminals: true,
                        ..
                    }) if names == vec!["git"]
                ));
                view.apply_choice(NeedsChoice::ContinueWithTerminals, cx);
                assert!(view.reveal().is_some());
                let leaving = view.leaving;
                view.leave(cx);
                assert_eq!(view.leaving, leaving);
            })
            .unwrap();
        assert_eq!(fallback_events.borrow().as_slice(), ["terminal"]);
        assert!(events.borrow().is_empty());
        let saved = Settings::current();
        assert!(saved.setup_done);
        assert!(saved.setup_profile.is_none());
        assert!(saved.setup_identity.is_none());
    }

    #[gpui::test]
    fn opened_completion_forget_profile_and_wait_failure_prioritize_failures_and_finish_setup(
        cx: &mut gpui::TestAppContext,
    ) {
        let prefs = Settings {
            setup_done: false,
            setup_profile: Some("profile-a".into()),
            setup_identity: Some(("Ada".into(), "ada@example.com".into())),
            ..Settings::default()
        };
        prefs.apply();

        // forget_profile only clears the matching saved profile ID.
        let mut unchanged = prefs.clone();
        forget_profile(&mut unchanged, "profile-other");
        assert_eq!(unchanged.setup_profile.as_deref(), Some("profile-a"));
        assert!(unchanged.setup_identity.is_some());
        forget_profile(&mut unchanged, "profile-a");
        assert!(unchanged.setup_profile.is_none());
        assert!(unchanged.setup_identity.is_none());

        let open = Open::Agent {
            profile_id: "profile-a".into(),
            name: "orchestrator".into(),
        };
        let events: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let recorded = events.clone();
        let onboarding = cx.new(|cx| Onboarding::for_test(&prefs, true, cx));
        let _sub = cx.update(|cx| {
            cx.subscribe(&onboarding, move |_, event, _| {
                if matches!(event, Event::Open(_)) {
                    recorded.borrow_mut().push("open");
                }
            })
        });

        // Failed guide open returns to Stage::Needs and keeps setup unfinished until retry succeeds.
        onboarding.update(cx, |view, cx| {
            view.opening = Some((open.clone(), None));
            view.opened(Err("The profile could not be reached."), cx);
            assert_eq!(view.next(), Some(Stage::Needs));
            assert!(matches!(
                view.needs_screen(),
                Some(NeedsScreen::OpenFailed {
                    reason: "The profile could not be reached.",
                    ..
                })
            ));
            assert!(view.reveal().is_none());
            assert!(!Settings::current().setup_done);

            view.apply_choice(NeedsChoice::RetryOpen(open.clone()), cx);
            assert!(matches!(view.opening, Some((_, None))));

            view.opened(Ok(()), cx);
            assert!(view.opening.is_none());
            assert!(view.reveal().is_some());
        });
        assert_eq!(events.borrow().as_slice(), ["open"]);
        let completed = Settings::current();
        assert!(completed.setup_done);
        assert!(completed.setup_profile.is_none());
        assert!(completed.setup_identity.is_none());

        // Choosing terminal fallback from OpenFailed clears `opening` and emits Event::Terminal.
        let fallback_events: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));
        let rec2 = fallback_events.clone();
        let open_failed = cx.new(|cx| Onboarding::for_test(&prefs, true, cx));
        let _sub2 = cx.update(|cx| {
            cx.subscribe(&open_failed, move |_, event, _| {
                if matches!(event, Event::Terminal) {
                    rec2.borrow_mut().push("terminal");
                }
            })
        });
        open_failed.update(cx, |view, cx| {
            view.opening = Some((open, Some("The profile could not be reached.")));
            view.apply_choice(NeedsChoice::OpenFailedTerminals, cx);
            assert!(view.opening.is_none());
            assert!(view.reveal().is_some());
        });
        assert_eq!(fallback_events.borrow().as_slice(), ["terminal"]);

        // wait_failure prefers the target profile's failure over saved's, then saved's over the timeout.
        let root = tempfile::tempdir().unwrap();
        let script = r#"#!/bin/sh
if [ "$1 $2 $3 $4" = "profiles show --json --" ]; then
  case "$5" in
    prof-target)
      printf '{"state":"failed","protocol_version":2,"profile_id":"prof-target","display_name":"T","reason":"target failed reason"}\n'
      ;;
    prof-saved)
      printf '{"state":"failed","protocol_version":2,"profile_id":"prof-saved","display_name":"S","reason":"saved failed reason"}\n'
      ;;
    prof-ready)
      printf '{"state":"serving","protocol_version":2,"profile_id":"prof-ready","display_name":"R","instance_id":"0190c3a2c1107a3b8c9d0e1f2a3b4c5d","machine":{"id":"5f2c9e0d1b7a4e38"},"socket":"/run/api.sock","tmux_socket":"/run/tmux.sock","credential_reference":{"type":"socket"}}\n'
      ;;
    *)
      exit 1
      ;;
  esac
  exit 0
fi
exit 1
"#;
        let core = crate::desktop::tests::write_test_script(root.path(), "agent-interface", script);
        let probe = Probe::for_test(
            "/usr/bin:/bin",
            vec![("agent-interface", core)],
            Some(PathBuf::from("/usr/bin/tmux")),
            Core::NotSetUp,
        );
        assert_eq!(
            wait_failure(&probe, "prof-target", Some("prof-saved")),
            "target failed reason"
        );
        assert_eq!(
            wait_failure(&probe, "prof-ready", Some("prof-saved")),
            "saved failed reason"
        );
        let fallback = wait_failure(&probe, "prof-ready", Some("prof-ready"));
        assert!(fallback.contains("did not answer"), "{fallback}");
    }
}
