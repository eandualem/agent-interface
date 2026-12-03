//! First run, as a layer over the workspace window. The app's face winks,
//! then settles at the top of one column where each question appears in turn:
//! the person's first profile, then its guide, the same screens as New
//! profile. The agent service starts quietly while the face plays; tmux or
//! Git, when missing, is one Install button. When the guide's pane opens the
//! layer fades and the workspace is there.

pub(super) mod install;
pub(super) mod probe;
pub(super) mod scene;

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use agent_interface_roster::profiles::{Connection, Item as Listed};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, KeyDownEvent, MouseButton,
    SharedString, Subscription, Window, div, prelude::*, px,
};

use self::probe::{Backbone, Probe};
use super::{
    components as ui,
    design::{colors, tokens},
    profile_management::{
        Open,
        flow::{self, Flow},
    },
    settings::{self, Settings},
};
use crate::profiles::Client;

const TAGLINE: &str = "Your agents. Working together. On your machine.";
/// How often first run checks again while a system installer it opened runs.
const WATCH: Duration = Duration::from_secs(4);
/// How long the agent service gets to answer after the app starts it.
const SERVICE_WAIT: Duration = Duration::from_secs(30);
const SERVICE_POLL: Duration = Duration::from_secs(1);

/// Whether this launch opens with first run: only a completed setup skips it.
/// Existing libraries and preferences may predate first run and do not
/// establish that it was completed.
pub fn first_run(preferences: &Settings) -> bool {
    !preferences.setup_done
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
fn under_wsl() -> bool {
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
    /// The guide is up: open its pane.
    Open(Open),
    /// No guide for now: the workspace opens on a terminal.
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// The opening scene, over whichever screen comes next.
    Scene,
    /// Something needs the person, or the service is still starting.
    Needs,
    /// The first profile and its guide.
    Profile,
}

/// The agent service, as first run sees it.
#[derive(Clone, PartialEq, Eq)]
enum Service {
    Checking,
    /// The app is starting it, for a first run that closed partway.
    Starting,
    Ready,
    /// It couldn't, and why, in technical words for Details.
    Failed(String),
}

/// An install the person asked for.
#[derive(Clone, PartialEq, Eq)]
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
    watching: bool,
    /// The opening scene's clock; Skip moves it to the handoff.
    clock: scene::Clock,
    focus: FocusHandle,
    /// The flow's client, waiting for a window to make the flow in.
    pending_flow: Option<Client>,
    flow: Option<(Entity<Flow>, Subscription)>,
    /// The service's technical reason is shown.
    details: bool,
    /// The layer began to fade.
    leaving: Option<Instant>,
    /// A first profile made before the app last closed, to carry on with.
    resume: Option<String>,
    /// The request making it, when the app closed before it was made.
    resume_request: Option<(String, Option<(String, String)>)>,
    /// The Git name and email typed for the profile made before.
    resume_identity: Option<(String, String)>,
    /// The service was started once for a first run carried on with; only
    /// Try again repeats it.
    repaired: bool,
    /// That start's setup request, while setup says the same request may
    /// follow: Try again sends it again. It is kept in memory only.
    setup_request: Option<String>,
    /// The guide's pane asked for, and why it didn't open if it didn't.
    opening: Option<(Open, Option<&'static str>)>,
    directory: Option<PathBuf>,
}
impl EventEmitter<Event> for Onboarding {}

impl Onboarding {
    pub fn new(directory: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let preferences = Settings::current();
        let resume = preferences.setup_profile.clone();
        let resume_request = preferences
            .setup_request
            .clone()
            .map(|key| (key, preferences.setup_identity.clone()));
        let resume_identity = resume.as_ref().and(preferences.setup_identity.clone());
        // A profile made before is carried on with straight away, no scene.
        let intro = !preferences.intro_seen
            && resume.is_none()
            && resume_request.is_none()
            && !reduce_motion();
        if !intro {
            // Record now that first run began, so an interrupted one resumes
            // without the scene after other settings create the file.
            remember(|settings| settings.intro_seen = true);
        }
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut view = Self {
            stage: if intro { Stage::Scene } else { Stage::Needs },
            probe: None,
            checking: false,
            recheck: false,
            service: Service::Checking,
            installing: None,
            watching: false,
            clock: Default::default(),
            focus,
            pending_flow: None,
            flow: None,
            details: false,
            leaving: None,
            resume,
            resume_request,
            resume_identity,
            repaired: false,
            setup_request: None,
            opening: None,
            directory,
        };
        // The scene covers the check, so what follows it is known.
        view.check(cx);
        view
    }

    /// How far the layer has faded, while it is leaving.
    pub fn reveal(&self) -> Option<f32> {
        self.leaving.map(|since| {
            (since.elapsed().as_secs_f32() * 1000.0 / tokens().motion.reveal_ms).clamp(0.0, 1.0)
        })
    }

    /// First run is over: save that, and fade away.
    fn leave(&mut self, cx: &mut Context<Self>) {
        if self.leaving.is_some() {
            return;
        }
        remember(|settings| {
            settings.setup_done = true;
            settings.setup_profile = None;
            settings.setup_request = None;
            settings.setup_identity = None;
        });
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
            let _ = view.update(cx, |view, cx| {
                if view.installing != Some(Installing::Running) && missing(&probe).is_empty() {
                    view.installing = None;
                }
                let start = matches!(view.service, Service::Checking | Service::Ready);
                view.probe = Some(probe);
                view.checking = false;
                if start {
                    view.start_service(cx);
                }
                if std::mem::take(&mut view.recheck) {
                    view.check(cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Go on to the first profile once Agent Backbone is here and nothing is
    /// missing. Its setup runs when the person names that profile, and keeps
    /// a profile this computer already has. A first run that closed partway
    /// carries on with what it made, so a service that doesn't answer is
    /// started first, with Agent Backbone's own setup.
    fn start_service(&mut self, cx: &mut Context<Self>) {
        let Some(probe) = self.probe.clone() else {
            return;
        };
        if probe.path("backbone").is_none() {
            self.service =
                Service::Failed("Agent Backbone isn't installed on this computer.".into());
            return;
        }
        // Starting an older service again would not change its version.
        if let Backbone::Outdated(reason) = &probe.backbone {
            self.service = Service::Failed(reason.clone());
            return;
        }
        let resuming = self.resume.is_some() || self.resume_request.is_some();
        // Once the profile carried on with answers, it is ready.
        if !resuming || self.service == Service::Ready {
            self.service = Service::Ready;
            // The flow takes the computer as it is once nothing is missing.
            if self.flow.is_none() && missing(&probe).is_empty() {
                self.pending_flow = probe.client();
            }
            cx.notify();
            return;
        }
        // Repair runs once; if the service still doesn't answer, say so.
        if self.repaired {
            self.service = Service::Failed(match &probe.backbone {
                Backbone::Unreachable(reason) => {
                    format!("Agent Backbone stopped answering after it was started ({reason}).")
                }
                _ => "Agent Backbone stopped answering after it was started.".to_owned(),
            });
            return;
        }
        self.repaired = true;
        self.service = Service::Starting;
        let mut request = self.setup_request.take();
        let saved = self.resume.clone();
        let work = cx.background_executor().spawn(async move {
            let result = match saved {
                Some(id) => resume_profile(&probe, &mut request, &id),
                // An earlier version saved a create request rather than a profile.
                None if probe.backbone == Backbone::Running => Ok(Resume::Ready),
                None => set_up(&probe, &mut request, None, flow::FIRST_NAME)
                    .and_then(|first| ready(&probe, None, &first.id))
                    .map(|()| Resume::Ready),
            };
            (result, request)
        });
        cx.spawn(async move |view, cx| {
            let (result, request) = work.await;
            let _ = view.update(cx, |view, cx| {
                view.setup_request = request;
                match result {
                    Ok(resume) => {
                        if resume == Resume::Gone
                            && let Some(id) = view.resume.take()
                        {
                            view.resume_identity = None;
                            remember(|settings| forget_profile(settings, &id));
                        }
                        view.service = Service::Ready;
                        view.start_service(cx);
                    }
                    Err(reason) => {
                        // The reason may be the service's own words, which stay out of the log.
                        tracing::warn!(event = "setup_service_failed", "Agent service not started");
                        view.service = Service::Failed(reason);
                    }
                }
                cx.notify();
            });
        })
        .detach();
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
            flow.for_first_run(setup, cx);
            flow
        });
        // During the scene, keys skip it; the name field takes them after.
        if self.stage == Stage::Scene {
            window.focus(&self.focus, cx);
        } else {
            window.focus(&flow.read(cx).focus_handle(cx), cx);
        }
        let events = cx.subscribe_in(&flow, window, move |view, _, event, _, cx| match event {
            // Setup made or kept it: carry on with it after a restart.
            flow::Event::Adopted(id, typed) => {
                let (id, typed) = (id.clone(), typed.clone());
                remember(|settings| {
                    settings.setup_profile = Some(id);
                    settings.setup_request = None;
                    settings.setup_identity = typed;
                });
            }
            flow::Event::Bind(selected) => {
                let id = selected.item().profile_id.clone();
                remember(|settings| {
                    settings.setup_profile = Some(id);
                    settings.setup_request = None;
                    settings.setup_identity = None;
                });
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
            flow::Event::Terminal => {
                cx.emit(Event::Terminal);
                view.leave(cx);
            }
            flow::Event::Creating(key, typed) => {
                let (key, typed) = (key.clone(), typed.clone());
                remember(|settings| {
                    // A new request replaces a saved profile that is gone.
                    settings.setup_profile = None;
                    settings.setup_request = Some(key);
                    settings.setup_identity = typed;
                });
            }
            // Nothing brings the forgotten request back after a restart.
            flow::Event::Forgotten => remember(forget_request),
            // A restart doesn't carry on with a profile that is gone.
            flow::Event::Gone(id) => {
                let id = id.clone();
                remember(|settings| forget_profile(settings, &id));
            }
            flow::Event::Close => {}
        });
        if let Some(id) = self.resume.take() {
            let typed = self.resume_identity.take();
            flow.update(cx, |flow, cx| {
                flow.carry_identity(typed, cx);
                flow.resume_saved(id, cx)
            });
        } else if let Some((key, typed)) = self.resume_request.take() {
            flow.update(cx, |flow, cx| flow.resume_request(key, typed, cx));
        }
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
        let path_env = probe.path_env.clone();
        self.installing = Some(Installing::Running);
        let work = cx.background_executor().spawn(async move {
            let mut outcome = install::Outcome::Done;
            for name in names {
                outcome = install::package(name, &path_env);
                if outcome != install::Outcome::Done {
                    break;
                }
            }
            outcome
        });
        cx.spawn(async move |view, cx| {
            let outcome = work.await;
            let _ = view.update(cx, |view, cx| {
                view.installing = match outcome {
                    install::Outcome::Done => None,
                    install::Outcome::Opened => {
                        view.watch(cx);
                        Some(Installing::Opened)
                    }
                    install::Outcome::Failed(reason) => Some(Installing::Failed(reason)),
                };
                view.check(cx);
            });
        })
        .detach();
        cx.notify();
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
        if matches!(self.opening, Some((_, Some(_)))) {
            return Some(Stage::Needs);
        }
        let probe = self.probe.as_ref()?;
        if !missing(probe).is_empty() {
            return Some(Stage::Needs);
        }
        match (&self.service, &self.flow) {
            (Service::Failed(_), _) => Some(Stage::Needs),
            (Service::Ready, Some(_)) => Some(Stage::Profile),
            _ => None,
        }
    }

    /// A screen that needs the person: an install, or a service that won't
    /// start. One button, and for the service, a way on with terminals.
    fn needs(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(SharedString, SharedString, AnyElement)> {
        let (t, c) = (tokens(), colors());
        if let Some((open, Some(reason))) = &self.opening {
            let open = open.clone();
            let body = div()
                .w_full()
                .flex()
                .flex_col()
                .child(
                    ui::setup_button("open-again", "Try again", true, false).on_click(cx.listener(
                        move |view, _, _, cx| {
                            view.opening = Some((open.clone(), None));
                            cx.emit(Event::Open(open.clone()));
                            cx.notify();
                        },
                    )),
                )
                .child(div().pt(px(t.space.s12)).flex().justify_center().child(
                    ui::text_action("terminals-only", "Use a terminal instead").on_click(
                        cx.listener(|view, _, _, cx| {
                            view.opening = None;
                            cx.emit(Event::Terminal);
                            view.leave(cx);
                        }),
                    ),
                ))
                .into_any_element();
            return Some((
                "Your orchestrator couldn\u{2019}t open".into(),
                (*reason).into(),
                body,
            ));
        }
        let probe = self.probe.as_ref()?;
        let names = missing(probe);
        let note = |text: SharedString, attention: bool| {
            div()
                .pt(px(t.space.s10))
                .flex()
                .justify_center()
                .text_center()
                .child(
                    ui::text(
                        div().text_color(if attention { c.attention_text } else { c.muted }),
                        &t.text.meta,
                    )
                    .child(text),
                )
        };
        if !names.is_empty() {
            let what = names
                .iter()
                .map(|name| if *name == "git" { "Git" } else { name })
                .collect::<Vec<_>>()
                .join(" and ");
            let line = match names.as_slice() {
                ["tmux"] => "Agent Interface keeps your terminals running with tmux.",
                ["git"] => "Your agents use Git for their work.",
                _ => {
                    "Agent Interface keeps your terminals running with tmux, and your agents use Git for their work."
                }
            };
            // Terminals need only tmux: without Git, they can still go on.
            let terminals = !names.contains(&"tmux");
            let busy = self.installing == Some(Installing::Running);
            let label = if busy {
                format!("Installing {what}\u{2026}")
            } else if matches!(self.installing, Some(Installing::Failed(_))) {
                "Try again".to_owned()
            } else {
                format!("Install {what}")
            };
            let body = div()
                .w_full()
                .flex()
                .flex_col()
                .child(
                    ui::setup_button("install-missing", label, true, busy)
                        .on_click(cx.listener(|view, _, _, cx| view.install(cx))),
                )
                .children(match &self.installing {
                    Some(Installing::Opened) => Some(note(
                        "Finish the installer that opened. This screen moves on by itself.".into(),
                        false,
                    )),
                    Some(Installing::Failed(reason)) => Some(note(reason.clone().into(), true)),
                    _ => None,
                })
                .when(terminals, |body| {
                    body.child(div().pt(px(t.space.s12)).flex().justify_center().child(
                        ui::text_action("terminals-only", "Continue with terminals").on_click(
                            cx.listener(|view, _, _, cx| {
                                cx.emit(Event::Terminal);
                                view.leave(cx);
                            }),
                        ),
                    ))
                })
                .into_any_element();
            return Some((
                format!("Install {what} to continue").into(),
                line.into(),
                body,
            ));
        }
        let Service::Failed(reason) = &self.service else {
            return None;
        };
        let reason = reason.clone();
        // Nothing failed without Agent Backbone: terminals are the way on,
        // and checking again finds it once it is installed.
        if probe.path("backbone").is_none() {
            let body = div()
                .w_full()
                .flex()
                .flex_col()
                .child(
                    ui::setup_button("terminals-only", "Continue with terminals", true, false)
                        .on_click(cx.listener(|view, _, _, cx| {
                            cx.emit(Event::Terminal);
                            view.leave(cx);
                        })),
                )
                .child(div().pt(px(t.space.s12)).flex().justify_center().child(
                    ui::text_action("service-again", "Check again").on_click(cx.listener(
                        |view, _, _, cx| {
                            view.service = Service::Checking;
                            view.repaired = false;
                            view.check(cx);
                        },
                    )),
                ))
                .into_any_element();
            return Some((
                "Agent Backbone isn\u{2019}t installed".into(),
                "Agent Backbone runs your agents. Your terminals work without it. Once it is installed, choose Check again, or add a profile later in Settings \u{2192} Profiles.".into(),
                body,
            ));
        }
        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .child(
                ui::setup_button("service-again", "Try again", true, false).on_click(cx.listener(
                    |view, _, _, cx| {
                        view.service = Service::Checking;
                        view.repaired = false;
                        view.details = false;
                        view.check(cx);
                    },
                )),
            )
            .child(
                div()
                    .pt(px(t.space.s12))
                    .flex()
                    .justify_center()
                    .gap(px(t.space.s20))
                    .child(
                        ui::text_action("terminals-only", "Continue with terminals").on_click(
                            cx.listener(|view, _, _, cx| {
                                cx.emit(Event::Terminal);
                                view.leave(cx);
                            }),
                        ),
                    )
                    .child(
                        ui::text_action("service-details", "Details")
                            .child(ui::icon(
                                if self.details {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                },
                                t.size.icon - t.space.s2,
                                c.muted,
                            ))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.details = !view.details;
                                cx.notify();
                            })),
                    ),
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
                                .text_color(c.muted)
                                .font_family(t.font.mono.clone()),
                            &t.text.meta,
                        )
                        .child(reason),
                    ),
                )
            })
            .into_any_element();
        // An older Backbone is not a failure to start: say what to do.
        let line = match &probe.backbone {
            Backbone::Outdated(reason) => reason.clone().into(),
            _ => "Agent Interface couldn\u{2019}t start the service that runs your agents. Your terminals still work.".into(),
        };
        Some(("Agents can\u{2019}t start yet".into(), line, body))
    }

    /// Skip, during the scene, and the interface size, throughout.
    fn corners(&self, scene: Option<&scene::Scene>, cx: &mut Context<Self>) -> [AnyElement; 2] {
        let t = tokens();
        let percent = Settings::current().interface_size;
        let sizes = super::zoom::SIZES;
        let at = sizes.iter().position(|size| *size == percent).unwrap_or(1);
        let step = |id: &'static str, label: &'static str, next: Option<u32>| {
            ui::text_action(id, label)
                .border(px(t.size.hairline))
                .border_color(colors().line_strong)
                .opacity(if next.is_some() { 1.0 } else { 0.4 })
                .when_some(next, |el, next| {
                    el.on_click(cx.listener(move |_, _, _, cx| {
                        remember(|settings| settings.interface_size = next);
                        cx.refresh_windows();
                    }))
                })
        };
        let corner = |left: bool| {
            ui::text(
                div()
                    .absolute()
                    .bottom(px(t.space.s14))
                    .when(left, |el| el.left(px(t.space.s18)))
                    .when(!left, |el| el.right(px(t.space.s18)))
                    .flex()
                    .items_center()
                    .gap(px(t.space.s8))
                    .text_color(colors().muted),
                &t.text.meta,
            )
        };
        let skip = corner(true)
            .when_some(scene.copied(), |el, scene| {
                el.opacity(scene.controls).child(
                    ui::text_action("skip-scene", "Skip")
                        .child(ui::keycap("esc"))
                        .on_click(cx.listener(|view, _, _, cx| view.skip(cx))),
                )
            })
            .into_any_element();
        let size = corner(false)
            .child("Interface size")
            .child(step(
                "setup-smaller",
                "\u{2212}",
                at.checked_sub(1).map(|at| sizes[at]),
            ))
            .child(format!("{percent}%"))
            .child(step("setup-larger", "+", sizes.get(at + 1).copied()))
            .into_any_element();
        [skip, size]
    }
}

impl Render for Onboarding {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, c) = (tokens(), colors());
        if let Some(client) = self.pending_flow.take() {
            self.make_flow(client, window, cx);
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
            remember(|settings| settings.intro_seen = true);
            if let Some((flow, _)) = &self.flow {
                window.focus(&flow.read(cx).focus_handle(cx), cx);
            }
        } else if self.stage != Stage::Scene
            && let Some(next) = next
            && next != self.stage
        {
            self.stage = next;
            if let Some((flow, _)) = self.flow.as_ref().filter(|_| next == Stage::Profile) {
                window.focus(&flow.read(cx).focus_handle(cx), cx);
            }
        }
        let scene = (self.stage == Stage::Scene).then(|| scene::Scene::at(self.clock.ms()));
        // Without the scene, an unknown next screen waits on the settled face.
        let getting_ready = waiting || (scene.is_none() && next.is_none());
        let height = f32::from(window.viewport_size().height);
        let setup_top = ui::setup_top(height);
        // The scene's face and words, centred.
        let scene_block = t.size.scene_mark
            + t.space.s16
            + t.space.s6
            + f32::from(t.text.scene_title.size()) * 1.3
            + f32::from(t.text.scene_line.size()) * 1.6;
        let scene_top = ((height - scene_block) / 2.0).max(setup_top);
        let settled = || scene::mark(t.size.setup_mark, scene::Face::icon(), 1.0);
        let flow = self.flow.as_ref().map(|(flow, _)| flow.clone());
        let content: AnyElement = match (&scene, next, flow) {
            // After the scene, the flow draws its own screens.
            (None, Some(Stage::Profile), Some(flow)) => flow
                .update(cx, |flow, cx| {
                    flow.stage("first-run", setup_top, settled(), window, cx)
                })
                .into_any_element(),
            (scene, next, flow) => {
                let parts = match next {
                    Some(Stage::Needs) => self.needs(cx),
                    Some(Stage::Profile) => flow.map(|flow| {
                        let parts = flow.update(cx, |flow, cx| flow.parts(window, cx));
                        (parts.title, parts.line, parts.body)
                    }),
                    _ => None,
                };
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
                        div().into_any_element(),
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
                            .top_0()
                            .left_0()
                            .w_full()
                            .opacity(shown)
                            .child(over),
                    )
                };
                ui::setup_stage(
                    "first-run",
                    top,
                    mark,
                    swap(
                        title,
                        ui::setup_title("Agent Interface").into_any_element(),
                        name,
                    ),
                    swap(line, tagline, tagline_shown),
                    div().when(form < 1.0, |el| el.occlude()).child(body),
                )
                .into_any_element()
            }
        };
        let [skip, size] = self.corners(scene.as_ref(), cx);
        div()
            .absolute()
            .inset_0()
            .bg(c.ground)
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
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _, _, cx| view.skip(cx)),
                    )
                    .child(scene::ticker(self.clock.clone()))
            })
            .child(content)
            .child(skip)
            .child(size)
    }
}

/// Clear the first profile's saved request and the Git name and email typed
/// for it.
fn forget_request(settings: &mut Settings) {
    settings.setup_request = None;
    settings.setup_identity = None;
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
    let Some(backbone) = probe.path("backbone") else {
        return Err("Agent Backbone isn't installed on this computer.".into());
    };
    // A failed profile's own reason goes before setup's or the wait's.
    let failure =
        |otherwise: String| probe::saved_failure(probe.client(), saved).unwrap_or(otherwise);
    install::initialize_backbone(backbone, &probe.path_env, request, name)
        .map_err(failure)?
        .ok_or_else(|| "Agent Backbone's setup didn't say which profile it set up.".to_owned())
}

/// Forget the saved identity only if it belongs to the removed profile.
fn forget_profile(settings: &mut Settings, id: &str) {
    if settings.setup_profile.as_deref() == Some(id) {
        settings.setup_profile = None;
        settings.setup_identity = None;
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Resume {
    Ready,
    Gone,
}

/// Resume this ID, even when another profile answers first. Discovery starts
/// the login service without creating a profile. Its LAN list is never used.
fn resume_profile(probe: &Probe, request: &mut Option<String>, id: &str) -> Result<Resume, String> {
    let client = probe
        .client()
        .ok_or("Agent Backbone couldn't be reached.")?;
    let mut state = probe::answers(Some(client.clone()), Some(id));
    if state == Backbone::ListUnavailable {
        let key = request.get_or_insert_with(|| uuid::Uuid::now_v7().simple().to_string());
        let result = client
            .discover_result(key, &|| true)
            .map_err(|error| super::profile_picker::message(&error).to_string())?;
        // A loopback-only service can be running without LAN discovery.
        if !matches!(
            result.code.as_deref(),
            Some("discovered" | "discovery_unavailable")
        ) {
            if result.retry.as_deref() != Some("same_request") {
                *request = None;
            }
            let reason = result.message.or(result.code).unwrap_or_default();
            return Err(probe::saved_failure(Some(client), Some(id))
                .unwrap_or_else(|| format!("Agent Backbone's setup stopped: {reason}")));
        }
        *request = None;
        state = probe::answers(Some(client), Some(id));
    }
    match wait_for_profile(probe, id, state, true) {
        Backbone::Running => Ok(Resume::Ready),
        Backbone::Gone => Ok(Resume::Gone),
        Backbone::Failed(reason) | Backbone::Outdated(reason) => Err(reason),
        _ => Err(wait_failure(probe, id, None)),
    }
}

/// A newly initialized profile gets the full time to appear.
fn ready(probe: &Probe, saved: Option<&str>, id: &str) -> Result<(), String> {
    let state = probe::answers(probe.client(), Some(id));
    match wait_for_profile(probe, id, state, false) {
        Backbone::Running => Ok(()),
        Backbone::Outdated(reason) => Err(reason),
        _ => Err(wait_failure(probe, id, saved)),
    }
}

/// The profile's own reason, then the saved one's when that is another.
fn wait_failure(probe: &Probe, id: &str, saved: Option<&str>) -> String {
    probe::saved_failure(probe.client(), Some(id))
        .or_else(|| saved.filter(|saved| *saved != id)
            .and_then(|saved| probe::saved_failure(probe.client(), Some(saved))))
        .unwrap_or_else(|| format!(
            "Agent Backbone was set up but did not answer (waited {} s). Its log is service.log in Agent Backbone's directory.",
            SERVICE_WAIT.as_secs()
        ))
}

/// Check only this ID. On resume the profile existed before; a readable
/// listing can confirm its removal or failure as soon as it is available.
fn wait_for_profile(probe: &Probe, id: &str, mut state: Backbone, resuming: bool) -> Backbone {
    let deadline = Instant::now() + SERVICE_WAIT;
    loop {
        match state {
            Backbone::Running | Backbone::Outdated(_) => return state,
            Backbone::Gone | Backbone::Failed(_) if resuming => return state,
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
    if probe.path("git").is_none() {
        names.push("git");
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renderers_named_as_software_turn_motion_off() {
        for name in [
            "llvmpipe (LLVM 17.0.6, 256 bits) llvmpipe",
            "D3D12 (Microsoft Basic Render Driver) Mesa",
        ] {
            assert!(software_named(name), "{name}");
        }
        for name in [
            "Apple M2 Pro Metal",
            "NVIDIA GeForce RTX 3060 NVIDIA",
            "D3D12 (Intel(R) UHD Graphics 620) Mesa",
        ] {
            assert!(!software_named(name), "{name}");
        }
        assert_eq!(
            wsl_named("Microsoft Direct3D12 (NVIDIA GeForce RTX 3060) Dozen"),
            cfg!(target_os = "linux")
        );
        assert!(!wsl_named("NVIDIA GeForce RTX 3060 NVIDIA"));
    }

    fn fake_backbone(root: &std::path::Path, script: &str) -> Probe {
        use std::os::unix::fs::PermissionsExt;
        // Executing a file that any process holds open for writing fails on Linux
        // with ETXTBSY, and a child another test thread forks while this one writes
        // inherits the descriptor. So `cp` writes the executed file, in its own
        // process, and this process never opens it for writing.
        let source = root.join("backbone.sh");
        std::fs::write(&source, script).unwrap();
        let backbone = root.join("backbone");
        let copied = std::process::Command::new("/bin/cp")
            .arg(&source)
            .arg(&backbone)
            .status()
            .unwrap();
        assert!(copied.success());
        std::fs::set_permissions(&backbone, std::fs::Permissions::from_mode(0o700)).unwrap();
        Probe::with_backbone(backbone, "/usr/bin:/bin".into())
    }

    #[test]
    fn a_failed_setup_shows_the_failed_profiles_reason() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let failed = serde_json::json!({"state": "failed", "profile_id": "0a1b2c3d4e5f",
            "code": "start_failed", "reason": "Its folder is not readable."});
        let probe = fake_backbone(
            &root,
            &format!(
                "#!/bin/sh\ncase \"$1 $2\" in\n  'profiles show') printf '%s' '{failed}';;\n  *) exit 1;;\nesac\n"
            ),
        );
        assert_eq!(
            set_up(&probe, &mut None, Some("0a1b2c3d4e5f"), "Default").map(|_| ()),
            Err("Its folder is not readable.".into())
        );
    }

    /// Starts stopped. Only a discovery request may make the local list readable.
    /// The first list after startup can still fail while the service comes up.
    fn stopped_backbone(root: &std::path::Path) -> Probe {
        fake_backbone(
            root,
            r#"#!/bin/sh
cd "$(dirname "$0")" || exit 1
case "$1 $2" in
  'profiles list')
    test -f started || exit 3
    if test -f delay; then rm delay; exit 3; fi
    cat local-list
    ;;
  'setup --file')
    cat "$3" >> requests
    echo >> requests
    id=$(sed 's/.*"request_id":"\([^"]*\)".*/\1/' "$3")
    if grep -q '"action":"discover_profiles"' "$3"; then
      touch started
      sed "s/REQUEST_ID/$id/g" discovery
      exit "$(cat exit-code)"
    fi
    printf '{"schema_version":3,"request_id":"%s","seq":1,"type":"result","action":"initialize","status":"completed","code":"initialized","retry":"none","message":"","completed_steps":["profile"],"data":{"profile":{"profile_id":"0583415dee05"}}}\n' "$id"
    ;;
  *) exit 1 ;;
esac
"#,
        )
    }

    fn discovery(
        root: &std::path::Path,
        status: &str,
        code: &str,
        retry: &str,
        message: &str,
        exit: i32,
    ) {
        let result = serde_json::json!({
            "schema_version": 3, "request_id": "REQUEST_ID", "seq": 1, "type": "result",
            "action": "discover_profiles", "status": status, "code": code, "retry": retry,
            "message": message, "completed_steps": [], "data": {"profiles":[]}
        });
        std::fs::write(root.join("discovery"), result.to_string()).unwrap();
        std::fs::write(root.join("exit-code"), exit.to_string()).unwrap();
    }

    #[test]
    fn resuming_a_removed_profile_creates_only_with_the_chosen_name() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let probe = stopped_backbone(&root);
        discovery(&root, "completed", "discovered", "same_request", "", 0);
        std::fs::write(root.join("local-list"), r#"{"profiles":[]}"#).unwrap();
        assert_eq!(
            resume_profile(&probe, &mut None, "0a1b2c3d4e5f"),
            Ok(Resume::Gone)
        );
        let sent = || {
            std::fs::read_to_string(root.join("requests"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .collect::<Vec<_>>()
        };
        let before = sent();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0]["action"], "discover_profiles");
        assert_eq!(before[0]["service"], "user");
        let first = set_up(&probe, &mut None, None, "Workshop").unwrap();
        assert!(!first.kept);
        let after = sent();
        assert_eq!(after.len(), 2);
        assert_eq!(after[1]["action"], "initialize");
        assert_eq!(after[1]["profile_name"], "Workshop");
    }

    #[test]
    fn saved_profile_removal_ends_the_wait_when_the_local_list_appears() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let probe = stopped_backbone(&root);
        discovery(
            &root,
            "failed",
            "discovery_unavailable",
            "new_request",
            "Local network discovery is unavailable.",
            1,
        );
        std::fs::write(root.join("delay"), "").unwrap();
        std::fs::write(
            root.join("local-list"),
            r#"{"profiles":[{"profile_id":"0583415dee05","state":"failed"}]}"#,
        )
        .unwrap();
        let start = Instant::now();
        assert_eq!(
            resume_profile(&probe, &mut None, "0a1b2c3d4e5f"),
            Ok(Resume::Gone)
        );
        assert!(!root.join("delay").exists());
        assert!(start.elapsed() < SERVICE_WAIT);
    }

    #[test]
    fn resuming_a_listed_profile_returns_its_own_failure_after_discovery() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let probe = stopped_backbone(&root);
        discovery(&root, "completed", "discovered", "same_request", "", 0);
        let saved = "0a1b2c3d4e5f";
        let reason = "Its settings are not readable.";
        let listed = serde_json::json!({"profiles": [
            {"profile_id": "0583415dee05", "state": "failed", "reason": "Another failure."},
            {"profile_id": saved, "state": "failed", "reason": reason}
        ]});
        std::fs::write(root.join("local-list"), listed.to_string()).unwrap();
        assert_eq!(resume_profile(&probe, &mut None, saved), Err(reason.into()));
    }

    #[test]
    fn service_start_failure_keeps_the_reason_and_retry_id() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let probe = stopped_backbone(&root);
        discovery(
            &root,
            "action_required",
            "service_unavailable",
            "same_request",
            "The service could not start.",
            3,
        );
        let mut request = Some("019a8f3e7c2b7d4e9a1f2b3c4d5e6f72".to_string());
        let id = request.clone();
        assert_eq!(
            resume_profile(&probe, &mut request, "0a1b2c3d4e5f"),
            Err("Agent Backbone's setup stopped: The service could not start.".into())
        );
        assert_eq!(request, id);
    }

    #[test]
    fn forgetting_a_request_clears_it_and_its_git_identity() {
        let mut settings = Settings {
            setup_request: Some("not-a-journal-key".into()),
            setup_identity: Some(("Sam".into(), "sam@example.com".into())),
            ..Settings::default()
        };
        forget_request(&mut settings);
        assert_eq!(settings.setup_request, None);
        assert_eq!(settings.setup_identity, None);
    }

    #[test]
    fn only_completed_setup_skips_onboarding() {
        let mut preferences = Settings::parse("theme = \"light\"\nfont_size = 14\n");
        assert!(first_run(&preferences));
        preferences.intro_seen = true;
        assert!(first_run(&preferences));
        preferences.setup_done = true;
        assert!(!first_run(&preferences));
    }

    #[test]
    fn reduce_motion_honors_software_renderer_precedence_before_system_query() {
        // Software-renderer / WSL motion-off must short-circuit without calling the OS query.
        assert!(reduce_motion_with(true, || {
            panic!("system reduce-motion query must not run when software/WSL motion-off is set")
        }));
        assert!(reduce_motion_with(false, || true));
        assert!(!reduce_motion_with(false, || false));
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "manual parity check against live macOS defaults database"]
    fn macos_reduce_motion_native_query_matches_defaults() {
        let native = query_system_reduce_motion();
        let defaults = std::process::Command::new("/usr/bin/defaults")
            .args(["read", "com.apple.universalaccess", "reduceMotion"])
            .output()
            .is_ok_and(|output| output.stdout.trim_ascii() == b"1");
        assert_eq!(native, defaults);
    }
}
