//! Consent-gated unsandboxed start after Core refused the sandbox.

use super::*;
use agent_interface_roster::profiles::setup::start::{Started, UnsandboxedStart};

/// The choices shown when a fallback attempt began, for explicit resume.
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub(super) struct FallbackDisplay {
    name: String,
    project: Option<PathBuf>,
    runtime: Option<String>,
    model: Option<String>,
    custom_brief: bool,
    brief: String,
    greeting: bool,
    orchestrator: bool,
    more: bool,
}

impl FallbackDisplay {
    pub(super) fn capture(form: &Form, cx: &Context<Form>) -> Self {
        Self {
            name: form.name.read(cx).value().to_owned(),
            project: form.project.clone(),
            runtime: form.runtime.clone(),
            model: form.model.clone(),
            custom_brief: form.custom_brief,
            brief: form.brief.read(cx).value().to_owned(),
            greeting: form.greeting,
            orchestrator: form.orchestrator,
            more: form.more,
        }
    }
}

/// What may have changed in Core during a fallback attempt, kept for retry
/// and recovery even after the form's choices change.
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub(super) struct FallbackRecord {
    pub(super) start: Start,
    pub(super) create: Option<PathBuf>,
    pub(super) orchestrator: bool,
    pub(super) request_id: String,
    pub(super) owned: Option<OwnedAgent>,
    pub(super) sent: bool,
    pub(super) display: FallbackDisplay,
}

impl FallbackRecord {
    fn has_core_state(&self) -> bool {
        self.owned.is_some() || self.sent
    }

    fn matches(&self, form: &Form, cx: &Context<Form>) -> bool {
        form.served_start(cx).is_some_and(|(start, create)| {
            start == self.start && create == self.create && form.orchestrator == self.orchestrator
        })
    }
}

struct Job {
    connection: Option<Connection>,
    profile: Profile,
    create: Option<PathBuf>,
    start: Start,
    request_id: String,
    orchestrator: bool,
    profile_id: String,
    controller: Option<Arc<Controller>>,
    owned: Option<OwnedAgent>,
    replay: bool,
    sent: bool,
    cancel: Arc<AtomicBool>,
    recovery_path: PathBuf,
    record: FallbackRecord,
}

struct Outcome {
    result: Result<Started, AddError>,
    record: Option<FallbackRecord>,
}

impl Form {
    /// Freeze the editable fields while the fallback worker is running.
    pub(super) fn set_editing(&mut self, editable: bool, cx: &mut Context<Self>) {
        for field in [&self.name, &self.brief, &self.repository, &self.place] {
            field.update(cx, |field, cx| {
                field.set_read_only(!editable);
                cx.notify();
            });
        }
    }

    /// Whether a saved fallback record differs from the shown choices.
    pub(super) fn fallback_stale(&self, cx: &Context<Self>) -> bool {
        self.fallback_record
            .as_ref()
            .is_some_and(|record| record.has_core_state() && !record.matches(self, cx))
    }

    /// Restore the choices saved with an earlier fallback attempt.
    pub(super) fn resume_saved_fallback(&mut self, cx: &mut Context<Self>) {
        let Some(record) = self.fallback_record.clone() else {
            return;
        };
        if !record.has_core_state() {
            return;
        }
        let shown = record.display;
        self.name
            .update(cx, |field, cx| field.set_value(&shown.name, cx));
        self.brief
            .update(cx, |field, cx| field.set_value(&shown.brief, cx));
        self.project = shown.project;
        self.runtime = shown.runtime;
        self.model = shown.model;
        self.custom_brief = shown.custom_brief;
        self.greeting = shown.greeting;
        self.orchestrator = shown.orchestrator;
        self.more = shown.more;
        self.changed = false;
        self.unsandboxed = false;
        self.fallback_error = None;
        self.sandbox_help = false;
        self.copied_sandbox = None;
        cx.notify();
    }

    /// Explicitly give up the saved fallback attempt.
    pub(super) fn abandon_saved_fallback(&mut self, cx: &mut Context<Self>) {
        if self.fallback_record.take().is_some() {
            save_fallback_record(&self.library, &self.profile.item().profile_id, None);
            self.fallback_error = Some(
                "The saved unsandboxed attempt was abandoned. Its agent may still exist in Core; remove it there before starting another with the same name."
                    .into(),
            );
        }
        cx.notify();
    }

    /// Start the guide unsandboxed after the machine refused to sandbox its
    /// tool. The refused setup request is closed, so this sends no new setup
    /// request: it registers and starts the agent through the service's own
    /// start and access routes.
    pub(super) fn start_unsandboxed(&mut self, cx: &mut Context<Self>) {
        if self.finished {
            return;
        }
        if self.fallback_running {
            return;
        }
        if !self.unsandboxed {
            return;
        }
        if self.fallback_stale(cx) {
            cx.notify();
            return;
        }
        let Some((start, create)) = self.served_start(cx) else {
            return;
        };
        let job = self.fallback_job(start, create, cx);
        let ticket = self.fallback_ticket.begin();
        self.fallback_running = true;
        self.fallback_error = None;
        self.set_editing(false, cx);
        let work = cx.background_executor().spawn(async move { run(job) });
        cx.spawn(async move |this, cx| {
            let outcome = work.await;
            let _ = this.update(cx, |form, cx| {
                if form.finished || !form.fallback_ticket.accepts(&ticket) {
                    return;
                }
                form.finish_fallback(outcome, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Explicit recover-or-abandon panel when an edit made the saved fallback
    /// attempt's choices differ from the displayed ones.
    pub(super) fn fallback_recovery(&self, cx: &mut Context<Self>) -> gpui::Div {
        let (t, c) = (tokens(), colors());
        let name = self
            .fallback_record
            .as_ref()
            .map(|record| record.start.name().to_owned())
            .unwrap_or_default();
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .p(px(t.space.s12))
            .rounded(px(t.radius.slot))
            .border(px(t.size.hairline))
            .border_color(c.line)
            .bg(c.panel)
            .child(
                ui::text(div().text_color(c.text), &t.text.body).child(format!(
                    "An earlier unsandboxed attempt registered {name} with different choices."
                )),
            )
            .child(
                ui::text(div().text_color(c.muted), &t.text.meta).child(
                    "Resume the saved setup to use its choices again, or abandon it before starting with the new choices.",
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(t.space.s8))
                    .child(
                        ui::button(
                            "fallback-resume",
                            "Resume saved setup",
                            ui::Button::Secondary,
                        )
                        .on_click(cx.listener(|form, _, _, cx| form.resume_saved_fallback(cx))),
                    )
                    .child(
                        ui::button(
                            "fallback-abandon",
                            "Abandon saved attempt",
                            ui::Button::Secondary,
                        )
                        .on_click(cx.listener(|form, _, _, cx| form.abandon_saved_fallback(cx))),
                    ),
            )
    }

    fn fallback_job(
        &mut self,
        start: Start,
        create: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Job {
        let (request_id, owned, replay, sent, orchestrator) = match &self.fallback_record {
            Some(record) if record.matches(self, cx) => (
                record.request_id.clone(),
                record.owned.clone(),
                record.sent && record.owned.is_none(),
                record.sent,
                record.orchestrator,
            ),
            _ => {
                let request_id = uuid::Uuid::now_v7().simple().to_string();
                let display = FallbackDisplay::capture(self, cx);
                self.fallback_record = Some(FallbackRecord {
                    start: start.clone(),
                    create: create.clone(),
                    orchestrator: self.orchestrator,
                    request_id: request_id.clone(),
                    owned: None,
                    sent: false,
                    display,
                });
                (request_id, None, false, false, self.orchestrator)
            }
        };
        self.fallback_cancel.store(false, Ordering::Release);
        let record = self
            .fallback_record
            .clone()
            .expect("fallback record made before job");
        save_fallback_record(
            &self.library,
            &self.profile.item().profile_id,
            Some(&record),
        );
        Job {
            connection: self.connection.clone(),
            profile: self.profile.clone(),
            create,
            start,
            request_id,
            orchestrator,
            profile_id: self.profile.item().profile_id.clone(),
            controller: self.controller(),
            owned,
            replay,
            sent,
            cancel: self.fallback_cancel.clone(),
            recovery_path: recovery_path(&self.library, &self.profile.item().profile_id),
            record,
        }
    }

    fn finish_fallback(&mut self, outcome: Outcome, cx: &mut Context<Self>) {
        self.fallback_running = false;
        self.set_editing(true, cx);
        let Outcome { result, record } = outcome;
        self.fallback_record = record;
        match result {
            Ok(started) if started.ok => {
                self.fallback_record = None;
                self.fallback_error = None;
                self.finish(
                    Event::Opened(Open::Agent {
                        profile_id: self.profile.item().profile_id.clone(),
                        name: started.name,
                    }),
                    cx,
                );
            }
            Ok(started) => {
                self.fallback_error = Some(started.reason.unwrap_or_else(|| {
                    "The agent could not start. Check Agent Interface Core and try again.".into()
                }));
                cx.notify();
            }
            Err(error) => {
                self.fallback_error = Some(fallback_failure(error));
                cx.notify();
            }
        }
    }

    /// Forget the refused start and retry it with the sandbox after the
    /// sandbox is fixed.
    pub(super) fn retry_sandboxed(&mut self, cx: &mut Context<Self>) {
        if self.finished || self.busy(cx) {
            return;
        }
        self.start = None;
        self.refreshed = None;
        self.unsandboxed = false;
        self.fallback_error = None;
        self.sandbox_help = false;
        self.copied_sandbox = None;
        self.start_guide(cx);
    }
    /// Whether the form may still edit choices for `ticket`.
    pub(super) fn ticket_live(&self, ticket: &Arc<AtomicBool>, cx: &gpui::App) -> bool {
        if self.locked(cx) {
            return false;
        }
        self.ticket.accepts(ticket)
    }

    /// Whether a machine click may switch this form's machine.
    pub(super) fn choose_machine_allowed(
        &mut self,
        again: bool,
        clicked: Option<&str>,
        cx: &gpui::App,
    ) -> bool {
        if self.locked(cx) {
            return false;
        }
        if again {
            return true;
        }
        switch_machine(&mut self.machine, &self.machines, clicked)
    }

    /// Whether the form is finished or busy with a start.
    pub(super) fn locked(&self, cx: &gpui::App) -> bool {
        if self.finished {
            return true;
        }
        self.busy(cx)
    }

    /// Whether an unsandboxed fallback may start for the shown choices.
    pub(super) fn fallback_ready(&self, cx: &Context<Self>) -> bool {
        if !self.unsandboxed {
            return false;
        }
        if self.fallback_running {
            return false;
        }
        if self.fallback_stale(cx) {
            return false;
        }
        self.served_start(cx).is_some()
    }
}

impl Drop for Form {
    fn drop(&mut self) {
        self.fallback_cancel.store(true, Ordering::Release);
    }
}

pub(super) fn recovery_path(library: &std::path::Path, profile_id: &str) -> PathBuf {
    library
        .join("fallback-recovery")
        .join(format!("{profile_id}.json"))
}

pub(super) fn load_fallback_record(
    library: &std::path::Path,
    profile_id: &str,
) -> Option<FallbackRecord> {
    let bytes = std::fs::read(recovery_path(library, profile_id)).ok()?;
    let record: FallbackRecord = serde_json::from_slice(&bytes).ok()?;
    record.has_core_state().then_some(record)
}

pub(super) fn save_fallback_record(
    library: &std::path::Path,
    profile_id: &str,
    record: Option<&FallbackRecord>,
) {
    let path = recovery_path(library, profile_id);
    match record.filter(|record| record.has_core_state()) {
        Some(record) => {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(bytes) = serde_json::to_vec(record) {
                let _ = std::fs::write(path, bytes);
            }
        }
        None => {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn cancelled(flag: &AtomicBool) -> bool {
    flag.load(Ordering::Acquire)
}

fn run(mut job: Job) -> Outcome {
    let mut owned = job.owned.take();
    let mut sent = job.sent;
    let result = if cancelled(&job.cancel) {
        Err(AddError::Refused(
            "Starting the agent was cancelled.".into(),
        ))
    } else {
        attempt(&job, &mut owned, &mut sent)
    };
    let mut record = job.record;
    record.owned = owned;
    record.sent = sent;
    let record = if matches!(result, Ok(ref started) if started.ok) && !cancelled(&job.cancel) {
        None
    } else if record.has_core_state() {
        Some(record)
    } else {
        None
    };
    match &record {
        Some(record) => {
            if let Some(parent) = job.recovery_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(bytes) = serde_json::to_vec(record) {
                let _ = std::fs::write(&job.recovery_path, bytes);
            }
        }
        None => {
            let _ = std::fs::remove_file(&job.recovery_path);
        }
    }
    Outcome { result, record }
}

fn attempt(
    job: &Job,
    owned: &mut Option<OwnedAgent>,
    sent: &mut bool,
) -> Result<Started, AddError> {
    admit_unsandboxed(job.controller.as_deref(), &job.profile_id)?;
    if cancelled(&job.cancel) {
        return Err(AddError::Refused(
            "Starting the agent was cancelled.".into(),
        ));
    }
    let connection = match &job.connection {
        Some(connection) => connection.clone(),
        None => job.profile.connect().map_err(AddError::from)?,
    };
    if let Some(folder) = &job.create
        && std::fs::create_dir_all(folder).is_err()
    {
        return Err(AddError::Refused(
            "The agent's folder could not be made. Choose another folder.".into(),
        ));
    }
    if cancelled(&job.cancel) {
        return Err(AddError::Refused(
            "Starting the agent was cancelled.".into(),
        ));
    }
    let first_sent = AtomicBool::new(false);
    let request = UnsandboxedStart {
        start: &job.start,
        request_id: &job.request_id,
        orchestrator: job.orchestrator,
        replay: job.replay,
        cancel: Some(job.cancel.as_ref()),
        first_start_sent: Some(&first_sent),
    };
    let result = connection.start_first_agent_unsandboxed(request, owned);
    *sent = *sent || first_sent.load(Ordering::Acquire);
    result
}

/// Refuse an unsandboxed fallback while this profile has an open setup request
/// in the journal, or when the journal cannot be read. Only a guide has a
/// controller; its pending read fails closed before Core is touched.
fn admit_unsandboxed(controller: Option<&Controller>, profile_id: &str) -> Result<(), AddError> {
    let Some(controller) = controller else {
        return Ok(());
    };
    match controller.pending(profile_id, &|| true) {
        Ok(pending) if pending.is_empty() => Ok(()),
        Ok(_) => Err(AddError::Refused(
            "An earlier first-agent setup is still open. Finish, cancel or forget it under \
             Earlier setups first."
                .into(),
        )),
        Err(_) => Err(AddError::Refused(
            "Earlier first-agent setups could not be read, so nothing was started. Check them \
             under Earlier setups first."
                .into(),
        )),
    }
}

/// Why the unsandboxed fallback could not start, in words for the person.
fn fallback_failure(error: AddError) -> String {
    match error {
        AddError::Refused(reason) => reason,
        AddError::NeedsPro(feature) => feature.needs_pro().into(),
        AddError::Connection(ProfileError::Refused(status)) => {
            format!("The profile refused the start ({status}).")
        }
        AddError::Connection(ProfileError::BindingRequired | ProfileError::BindingMismatch) => {
            "This profile's service changed. Go back and open the profile again.".into()
        }
        AddError::Connection(ProfileError::Invalid) => {
            "The profile could not accept the start request.".into()
        }
        AddError::Connection(_) => "The profile could not be reached. Try again.".into(),
    }
}
