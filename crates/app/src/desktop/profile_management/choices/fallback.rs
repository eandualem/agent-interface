//! Consent-gated unsandboxed start after Core refused the sandbox.

use super::*;
use crate::profiles::setup_controller::Error as SetupError;
use agent_interface_roster::profiles::setup::start::{OwnedPhase, Started, UnsandboxedStart};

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
    #[serde(default)]
    pub(super) attempted: bool,
    #[serde(default)]
    pub(super) confirmed: bool,
    #[serde(default)]
    pub(super) handoff: bool,
    pub(super) display: FallbackDisplay,
}

impl FallbackRecord {
    pub(super) fn has_core_state(&self) -> bool {
        self.owned.is_some() || self.sent || self.attempted
    }

    fn invalidated(&self) -> bool {
        matches!(
            self.owned.as_ref().map(|agent| &agent.phase),
            Some(OwnedPhase::Invalidated)
        )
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
    confirmed: bool,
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
        if self.fallback_record.is_none() {
            return;
        }
        let profile_id = self.profile.item().profile_id.clone();
        let Some(controller) = self.controller() else {
            self.fallback_error = Some(
                "The saved unsandboxed attempt could not be removed because setup storage is unavailable."
                    .into(),
            );
            cx.notify();
            return;
        };
        let _reservation = match controller.reserve_fallback(&profile_id, &|| true) {
            Ok(reservation) => reservation,
            Err(_) => {
                self.fallback_error = Some(
                    "Another setup or fallback is using this profile. Wait for it to finish, then abandon the saved attempt."
                        .into(),
                );
                cx.notify();
                return;
            }
        };
        match save_fallback_record(&self.library, &profile_id, None) {
            Ok(()) => {
                self.fallback_record = None;
                self.fallback_error = Some(
                    "The saved unsandboxed attempt was abandoned. Its agent may still exist in Core; remove it there before starting another with the same name."
                        .into(),
                );
            }
            Err(_) => {
                self.fallback_error = Some(
                    "The saved unsandboxed attempt could not be removed. Check the profile's recovery storage and try again."
                        .into(),
                );
            }
        }
        cx.notify();
    }

    /// Start an unsandboxed fallback after a sandbox refusal, when consented.
    pub(super) fn try_refused_sandbox(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.sandbox_refused(cx) {
            return false;
        }
        if self.unsandboxed {
            self.start_unsandboxed(cx);
        }
        true
    }

    /// Start a saved fallback when Start is pressed and it is ready.    /// Start a saved fallback when Start is pressed and it is ready.
    pub(super) fn try_saved_fallback(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.fallback_open() {
            return false;
        }
        if self.unsandboxed && self.fallback_ready(cx) {
            self.start_unsandboxed(cx);
        } else {
            cx.notify();
        }
        true
    }

    fn can_start_unsandboxed(&self, cx: &Context<Self>) -> bool {
        if self.finished {
            return false;
        }
        if self.fallback_running {
            return false;
        }
        if !self.unsandboxed {
            return false;
        }
        if self.fallback_blocked(cx) || self.fallback_needs_confirm(cx) {
            return false;
        }
        true
    }

    /// Start the guide unsandboxed after the machine refused to sandbox its
    /// tool. The refused setup request is closed, so this sends no new setup
    /// request: it registers and starts the agent through the service's own
    /// start and access routes.
    pub(super) fn start_unsandboxed(&mut self, cx: &mut Context<Self>) {
        if !self.can_start_unsandboxed(cx) {
            if self.locked(cx) {
                return;
            }
            if self.unsandboxed {
                cx.notify();
            }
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
        let (invalidated, needs_confirm, message, detail) = self.recovery_copy(cx);
        div()
            .flex()
            .flex_col()
            .gap(px(t.space.s8))
            .p(px(t.space.s12))
            .rounded(px(t.radius.slot))
            .border(px(t.size.hairline))
            .border_color(c.line)
            .bg(c.panel)
            .child(ui::text(div().text_color(c.text), &t.text.body).child(message))
            .child(ui::text(div().text_color(c.muted), &t.text.meta).child(detail))
            .child(self.fallback_recovery_buttons(cx, invalidated, needs_confirm))
    }

    fn recovery_copy(&self, cx: &Context<Self>) -> (bool, bool, String, String) {
        let invalidated = self.fallback_invalidated();
        let needs_confirm = self.fallback_needs_confirm(cx);
        let placing = matches!(
            self.fallback_record
                .as_ref()
                .and_then(|record| record.owned.as_ref())
                .map(|agent| &agent.phase),
            Some(OwnedPhase::SandboxedPlacement)
        );
        let message = self.recovery_message(invalidated, needs_confirm, placing);
        let detail = recovery_detail(invalidated, needs_confirm, placing).to_owned();
        (invalidated, needs_confirm, message, detail)
    }

    fn recovery_message(&self, invalidated: bool, needs_confirm: bool, placing: bool) -> String {
        let name = self
            .fallback_record
            .as_ref()
            .map(|record| record.start.name().to_owned())
            .unwrap_or_default();
        let registration = self
            .fallback_record
            .as_ref()
            .and_then(|record| record.owned.as_ref())
            .map(|agent| agent.registration_id.clone())
            .unwrap_or_default();
        if invalidated {
            return format!(
                "The registration from the earlier unsandboxed attempt for {name} is no longer valid."
            );
        }
        if needs_confirm {
            if placing {
                return format!(
                    "Core started {name} sandboxed (registration {registration}) with Orchestrator selected."
                );
            }
            return format!(
                "Core refused the sandbox and registered {name} (registration {registration}) for this attempt."
            );
        }
        format!("An earlier unsandboxed attempt registered {name} with different choices.")
    }

    fn fallback_recovery_buttons(
        &self,
        cx: &mut Context<Self>,
        invalidated: bool,
        needs_confirm: bool,
    ) -> gpui::Div {
        let t = tokens();
        let confirm = ui::button(
            "fallback-confirm",
            "Confirm unsandboxed start",
            ui::Button::Primary,
        )
        .on_click(cx.listener(|form, _, _, cx| form.confirm_saved_fallback(cx)));
        let resume = ui::button(
            "fallback-resume",
            "Resume saved setup",
            ui::Button::Secondary,
        )
        .on_click(cx.listener(|form, _, _, cx| form.resume_saved_fallback(cx)));
        let abandon = ui::button(
            "fallback-abandon",
            "Abandon saved attempt",
            ui::Button::Secondary,
        )
        .on_click(cx.listener(|form, _, _, cx| form.abandon_saved_fallback(cx)));
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(t.space.s8))
            .when(needs_confirm, |row| row.child(confirm))
            .when(!invalidated && !needs_confirm, |row| row.child(resume))
            .child(abandon)
    }

    fn fallback_job(
        &mut self,
        start: Start,
        create: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Job {
        let existing = self
            .fallback_record
            .as_ref()
            .filter(|record| record.matches(self, cx));
        let (request_id, owned, replay, sent, confirmed, orchestrator) = match existing {
            Some(record) => (
                record.request_id.clone(),
                record.owned.clone(),
                (record.sent || record.attempted) && record.owned.is_none(),
                record.sent,
                record.confirmed,
                record.orchestrator,
            ),
            None => {
                let request_id = uuid::Uuid::now_v7().simple().to_string();
                let display = FallbackDisplay::capture(self, cx);
                self.fallback_record = Some(FallbackRecord {
                    start: start.clone(),
                    create: create.clone(),
                    orchestrator: self.orchestrator,
                    request_id: request_id.clone(),
                    owned: None,
                    sent: false,
                    attempted: false,
                    confirmed: false,
                    handoff: false,
                    display,
                });
                (request_id, None, false, false, false, self.orchestrator)
            }
        };
        self.fallback_cancel.store(false, Ordering::Release);
        let record = self
            .fallback_record
            .clone()
            .expect("fallback record made before job");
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
            confirmed,
            cancel: self.fallback_cancel.clone(),
            recovery_path: recovery_path(&self.library, &self.profile.item().profile_id),
            record,
        }
    }

    fn finish_fallback(&mut self, outcome: Outcome, cx: &mut Context<Self>) {
        self.fallback_running = false;
        self.set_editing(true, cx);
        let Outcome { result, record } = outcome;
        let awaiting_confirm = record.as_ref().is_some_and(|record| {
            !record.confirmed
                && matches!(
                    record.owned.as_ref().map(|agent| &agent.phase),
                    Some(OwnedPhase::Unsandboxed | OwnedPhase::SandboxedPlacement)
                )
        });
        self.fallback_record = record;
        match result {
            _ if awaiting_confirm => {
                self.fallback_error = None;
                cx.notify();
            }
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
    /// Whether a saved fallback attempt still owns recovery state.
    pub(super) fn fallback_open(&self) -> bool {
        self.guide
            && self
                .fallback_record
                .as_ref()
                .is_some_and(FallbackRecord::has_core_state)
    }

    fn fallback_invalidated(&self) -> bool {
        self.fallback_record
            .as_ref()
            .is_some_and(FallbackRecord::invalidated)
    }

    /// Whether the saved fallback needs the recovery panel shown.
    pub(super) fn fallback_needs_recovery(&self, cx: &Context<Self>) -> bool {
        if self.fallback_blocked(cx) {
            return true;
        }
        self.fallback_needs_confirm(cx)
    }

    /// Whether the saved fallback cannot start until resumed or abandoned.    /// Whether the saved fallback cannot start until resumed or abandoned.
    pub(super) fn fallback_blocked(&self, cx: &Context<Self>) -> bool {
        self.fallback_stale(cx) || self.fallback_invalidated()
    }

    /// Whether a refusal registered an agent that needs explicit confirmation.
    pub(super) fn fallback_needs_confirm(&self, cx: &Context<Self>) -> bool {
        let Some(record) = &self.fallback_record else {
            return false;
        };
        if record.confirmed || record.invalidated() {
            return false;
        }
        if !matches!(
            record.owned.as_ref().map(|agent| &agent.phase),
            Some(OwnedPhase::Unsandboxed | OwnedPhase::SandboxedPlacement)
        ) {
            return false;
        }
        record.matches(self, cx)
    }

    /// Confirm changing the registration this attempt created and start it.
    pub(super) fn confirm_saved_fallback(&mut self, cx: &mut Context<Self>) {
        let Some(record) = &mut self.fallback_record else {
            return;
        };
        record.confirmed = true;
        self.unsandboxed = true;
        self.fallback_error = None;
        self.start_unsandboxed(cx);
    }

    /// Whether an unsandboxed fallback may start for the shown choices.
    pub(super) fn fallback_ready(&self, cx: &Context<Self>) -> bool {
        if !self.unsandboxed {
            return false;
        }
        if self.fallback_running {
            return false;
        }
        if self.fallback_blocked(cx) || self.fallback_needs_confirm(cx) {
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
) -> std::io::Result<()> {
    write_recovery(
        &recovery_path(library, profile_id),
        record.filter(|record| record.has_core_state()),
    )
}

fn recovery_detail(invalidated: bool, needs_confirm: bool, placing: bool) -> &'static str {
    if invalidated {
        return "Abandon the saved attempt before starting again.";
    }
    if needs_confirm {
        if placing {
            return "Confirm placing this exact registration as orchestrator and completing onboarding, or abandon the saved attempt.";
        }
        return "Confirm changing this exact registration to unsandboxed and starting it, or abandon the saved attempt.";
    }
    "Resume the saved setup to use its choices again, or abandon it before starting with the new choices."
}

fn write_recovery(path: &std::path::Path, record: Option<&FallbackRecord>) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    match record {
        Some(record) => {
            let parent = path
                .parent()
                .ok_or_else(|| std::io::Error::other("recovery path has no directory"))?;
            std::fs::create_dir_all(parent)?;
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
            let bytes = serde_json::to_vec(record)
                .map_err(|_| std::io::Error::other("recovery record could not be encoded"))?;
            let temporary = path.with_extension("json.tmp");
            let _ = std::fs::remove_file(&temporary);
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temporary)?;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            std::fs::rename(&temporary, path)?;
            sync_directory(parent);
            Ok(())
        }
        None => {
            match std::fs::remove_file(path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            if let Some(parent) = path.parent() {
                sync_directory(parent);
            }
            Ok(())
        }
    }
}

fn sync_directory(path: &std::path::Path) {
    if let Ok(directory) = std::fs::File::open(path) {
        let _ = directory.sync_all();
    }
}

pub(in crate::desktop) fn clear_handoff_record(library: &std::path::Path, profile_id: &str) {
    let path = recovery_path(library, profile_id);
    let Ok(bytes) = std::fs::read(&path) else {
        return;
    };
    if serde_json::from_slice::<FallbackRecord>(&bytes).is_ok_and(|record| record.handoff) {
        let _ = std::fs::remove_file(&path);
        if let Some(parent) = path.parent() {
            sync_directory(parent);
        }
    }
}

fn cancelled(flag: &AtomicBool) -> bool {
    flag.load(Ordering::Acquire)
}

fn run(mut job: Job) -> Outcome {
    let mut owned = job.owned.take();
    let mut sent = job.sent;
    let mut record = job.record.clone();
    let reservation = match reserve_slot(&job) {
        Ok(reservation) => reservation,
        Err(error) => {
            let kept = job.record.clone();
            return Outcome {
                result: Err(error),
                record: kept.has_core_state().then_some(kept),
            };
        }
    };
    let mut result = if cancelled(&job.cancel) {
        Err(AddError::Refused(
            "Starting the agent was cancelled.".into(),
        ))
    } else {
        attempt(&job, &mut owned, &mut sent, &mut record)
    };
    record.owned = owned;
    record.sent = sent;
    record.attempted = false;
    let success = matches!(result, Ok(ref started) if started.ok) && !cancelled(&job.cancel);
    let (to_save, outcome_record) = if success {
        let mut handoff = record;
        handoff.owned = None;
        handoff.attempted = false;
        handoff.handoff = true;
        (Some(handoff), None)
    } else if record.has_core_state() {
        (Some(record.clone()), Some(record))
    } else {
        (None, None)
    };
    let saved = write_recovery(&job.recovery_path, to_save.as_ref());
    drop(reservation);
    if saved.is_err() {
        result = Err(AddError::Refused(
            "The start result could not be saved safely. Check the agent in Agent Interface Core before trying again."
                .into(),
        ));
        return Outcome {
            result,
            record: to_save,
        };
    }
    Outcome {
        result,
        record: outcome_record,
    }
}

fn reserve_slot(job: &Job) -> Result<crate::profiles::journal::Reservation, AddError> {
    let Some(controller) = job.controller.as_deref() else {
        return Err(AddError::Refused(
            "Setup storage is unavailable, so the agent was not started.".into(),
        ));
    };
    match controller.reserve_fallback(&job.profile_id, &|| true) {
        Ok(reservation) => Ok(reservation),
        Err(SetupError::Pending) => Err(AddError::Refused(
            "An earlier first-agent setup is still open. Finish, cancel or forget it under \
             Earlier setups first."
                .into(),
        )),
        Err(SetupError::Storage(crate::profiles::journal::Error::Busy)) => Err(AddError::Refused(
            "Another first-agent setup is already running. Wait for it to finish.".into(),
        )),
        Err(_) => Err(AddError::Refused(
            "Earlier first-agent setups could not be read, so nothing was started. Check them \
             under Earlier setups first."
                .into(),
        )),
    }
}

fn check_cancel(job: &Job) -> Result<(), AddError> {
    if cancelled(&job.cancel) {
        return Err(AddError::Refused(
            "Starting the agent was cancelled.".into(),
        ));
    }
    Ok(())
}

fn write_intent(job: &Job, record: &mut FallbackRecord) -> Result<(), AddError> {
    record.attempted = true;
    if write_recovery(&job.recovery_path, Some(record)).is_err() {
        record.attempted = false;
        return Err(AddError::Refused(
            "The setup recovery record could not be saved, so the agent was not started.".into(),
        ));
    }
    Ok(())
}

fn attempt(
    job: &Job,
    owned: &mut Option<OwnedAgent>,
    sent: &mut bool,
    record: &mut FallbackRecord,
) -> Result<Started, AddError> {
    check_cancel(job)?;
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
    check_cancel(job)?;
    write_intent(job, record)?;
    let first_sent = AtomicBool::new(false);
    let request = UnsandboxedStart {
        start: &job.start,
        request_id: &job.request_id,
        orchestrator: job.orchestrator,
        replay: job.replay,
        cancel: Some(job.cancel.as_ref()),
        first_start_sent: Some(&first_sent),
        confirm_adoption: job.confirmed,
    };
    let result = connection.start_first_agent_unsandboxed(request, owned);
    *sent = *sent || first_sent.load(Ordering::Acquire);
    result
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
