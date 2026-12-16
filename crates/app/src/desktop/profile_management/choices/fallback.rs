//! Consent-gated unsandboxed start after Core refused the sandbox.

use super::*;
use agent_interface_roster::profiles::setup::start::Started;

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
}

impl Form {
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
        let Some((start, create)) = self.served_start(cx) else {
            return;
        };
        let job = self.fallback_job(start, create);
        let ticket = self.fallback_ticket.begin();
        self.fallback_running = true;
        self.fallback_error = None;
        let work = cx.background_executor().spawn(async move { run(job) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |form, cx| {
                if form.finished || !form.fallback_ticket.accepts(&ticket) {
                    return;
                }
                form.finish_fallback(result, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn fallback_job(&mut self, start: Start, create: Option<PathBuf>) -> Job {
        let request_id = self
            .fallback_request_id
            .get_or_insert_with(|| uuid::Uuid::now_v7().simple().to_string())
            .clone();
        Job {
            connection: self.connection.clone(),
            profile: self.profile.clone(),
            create,
            start,
            request_id,
            orchestrator: self.orchestrator,
            profile_id: self.profile.item().profile_id.clone(),
            controller: self.controller(),
            owned: self.fallback_owned.clone(),
        }
    }

    fn finish_fallback(
        &mut self,
        result: (Result<Started, AddError>, Option<OwnedAgent>),
        cx: &mut Context<Self>,
    ) {
        self.fallback_running = false;
        let (result, owned) = result;
        self.fallback_owned = owned;
        match result {
            Ok(started) if started.ok => {
                self.fallback_owned = None;
                self.fallback_request_id = None;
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
        // A later fallback attempt gets a new setup request ID if its initial
        // start runs again. Ownership from an earlier fallback still applies:
        // these choices did not change, so the registered agent is still ours.
        self.fallback_request_id = None;
        self.sandbox_help = false;
        self.copied_sandbox = None;
        self.start_guide(cx);
    }
}

fn run(mut job: Job) -> (Result<Started, AddError>, Option<OwnedAgent>) {
    let mut owned = job.owned.take();
    let result = attempt(&job, &mut owned);
    (result, owned)
}

fn attempt(job: &Job, owned: &mut Option<OwnedAgent>) -> Result<Started, AddError> {
    admit_unsandboxed(job.controller.as_deref(), &job.profile_id)?;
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
    let request = agent_interface_roster::profiles::setup::start::UnsandboxedStart {
        start: &job.start,
        request_id: &job.request_id,
        orchestrator: job.orchestrator,
    };
    connection.start_first_agent_unsandboxed(request, owned)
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
