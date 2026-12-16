//! A profile's first agent under the Rust service: `POST /api/agents/start`
//! on the profile's socket, the request `agent-interface start` sends.

use crate::{
    lifecycle::Outcome,
    profiles::{
        AddError, Connection, Error,
        access::{Failure, Mode, Role},
        added,
        runtime_catalog::Catalog,
        successful, valid_id,
    },
};
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Duration};

/// How long a start may take to answer: as long as the service's own CLI waits.
const STARTING: Duration = Duration::from_secs(135);

/// What to start: name, folder, CLI, model and an optional watched repository,
/// on this machine or another of the profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Start {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    dir: Option<String>,
    /// Another machine of the profile, by its full ID; left out on this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    machine: Option<String>,
    /// The repository, as `owner/name`, that machine clones or already has.
    #[serde(skip_serializing_if = "Option::is_none")]
    repo: Option<String>,
    /// Left out where the machine's tools aren't known: the profile's default.
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    watch: Vec<String>,
    /// The agent's own pane shows it starting, so the request doesn't wait.
    wait: bool,
}

impl Start {
    /// Check the choices. `dir` is absolute; `watch` is `owner/name`.
    pub fn new(
        name: &str,
        dir: &Path,
        runtime: &str,
        model: Option<&str>,
        watch: Option<&str>,
    ) -> Result<Self, Error> {
        let dir = dir
            .is_absolute()
            .then(|| dir.to_str())
            .flatten()
            .filter(|dir| !dir.chars().any(char::is_control))
            .ok_or(Error::Invalid)?;
        if !crate::valid_agent(name)
            || !valid_id(runtime)
            || runtime == "shell"
            || model.is_some_and(|model| !valid_id(model))
            || watch.is_some_and(|repo| !repository(repo))
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            name: name.into(),
            dir: Some(dir.into()),
            machine: None,
            repo: None,
            runtime: Some(runtime.into()),
            model: model.map(str::to_owned),
            watch: watch.map(str::to_owned).into_iter().collect(),
            wait: false,
        })
    }

    /// Start on another machine of the profile, `machine` by its full ID.
    /// `place` is as typed: `owner/name` to clone or use there, or a folder
    /// there (`/path` or `~/path`), never checked against this machine's
    /// disk. Without `runtime` the profile's default tool starts.
    pub fn on_machine(
        name: &str,
        machine: &str,
        place: &str,
        runtime: Option<&str>,
        model: Option<&str>,
        watch: Option<&str>,
    ) -> Result<Self, Error> {
        let (dir, repo) = match self::place(place).ok_or(Error::Invalid)? {
            Place::Repository(repo) => (None, Some(repo)),
            Place::Folder(dir) => (Some(dir), None),
        };
        if !crate::valid_agent(name)
            || machine.is_empty()
            || machine.len() > 256
            || !machine.bytes().all(|b| b.is_ascii_alphanumeric())
            || runtime.is_some_and(|runtime| !valid_id(runtime) || runtime == "shell")
            || model.is_some_and(|model| runtime.is_none() || !valid_id(model))
            || watch.is_some_and(|repo| !repository(repo))
        {
            return Err(Error::Invalid);
        }
        Ok(Self {
            name: name.into(),
            dir,
            machine: Some(machine.into()),
            repo,
            runtime: runtime.map(str::to_owned),
            model: model.map(str::to_owned),
            watch: watch.map(str::to_owned).into_iter().collect(),
            wait: false,
        })
    }

    /// The agent this asks for.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Where an agent works on another machine, as typed there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// `owner/name`: the machine clones it or uses the clean checkout there.
    Repository(String),
    /// A folder on that machine: `/path`, or `~/path` in its home.
    Folder(String),
}

/// What `text` names on another machine, if anything: checked as text only.
pub fn place(text: &str) -> Option<Place> {
    let text = text.trim();
    if repository(text) {
        return Some(Place::Repository(text.into()));
    }
    let folder =
        (text.starts_with('/') || text.starts_with("~/")) && !text.chars().any(char::is_control);
    folder.then(|| Place::Folder(text.into()))
}

/// A repository as GitHub names it: `owner/name`, neither of them `.` or `..`.
pub fn repository(text: &str) -> bool {
    let part = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    text.split_once('/')
        .is_some_and(|(owner, name)| part(owner) && part(name))
}

/// The service's answer to a change it sent but whose result it doesn't know.
fn outcome_unknown(response: &crate::transport::local::Response) -> bool {
    serde_json::from_slice::<serde_json::Value>(&response.body)
        .is_ok_and(|refusal| refusal["detail"]["code"] == "outcome_unknown")
}

/// A start the machine's checks refused, as one line: Core's message,
/// then each failed check's.
fn refused_start(response: &crate::transport::local::Response) -> Option<String> {
    if (200..300).contains(&response.status) {
        return None;
    }
    let refusal: serde_json::Value = serde_json::from_slice(&response.body).ok()?;
    let detail = &refusal["detail"];
    if detail["code"] != "start_refused" {
        return None;
    }
    let message = super::one_line(detail["message"].as_str()?);
    let checks: Vec<String> = detail["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|check| check["message"].as_str())
        .map(super::one_line)
        .filter(|line| !line.is_empty())
        .collect();
    Some(if checks.is_empty() {
        message
    } else {
        format!("{message} ({})", checks.join("; "))
    })
}

/// Whether the agent reached its prompt; a start that doesn't wait says
/// `NotWaited`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Readiness {
    /// The start did not wait, or nothing started.
    NotWaited,
    /// The agent is at its prompt.
    Ready,
    /// The CLI asks the person something first.
    WaitingForHuman,
    /// The session ended before the CLI reached its prompt.
    Exited,
    /// The CLI did not reach its prompt in time; it may still.
    Timeout,
    /// Registered and never launched.
    InboxOnly,
    /// A state this app does not know.
    #[serde(other)]
    Unknown,
}

/// What the service answered.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Started {
    /// Whether the agent has a session that did not end while it started.
    pub ok: bool,
    /// The agent's name, which its pane is opened by.
    pub name: String,
    /// Whether it reached its prompt.
    pub ready: Readiness,
    /// The service's optional explanation for a refused launch.
    pub reason: Option<String>,
    /// What its machine saw, for a person to read.
    pub evidence: Vec<String>,
}

impl Connection {
    /// Start `start` under `request_id`, 32 lowercase hexadecimal digits: a
    /// repeat with the same ID after a lost reply gets the first result. A
    /// refusal keeps the service's message. Runs on an I/O worker.
    pub fn start_first_agent(&self, start: &Start, request_id: &str) -> Result<Started, AddError> {
        let spelled = request_id.len() == 32
            && request_id
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if !spelled {
            return Err(Error::Invalid.into());
        }
        let body = serde_json::to_vec(start).map_err(|_| Error::Invalid)?;
        let response = self.write_within(
            "POST",
            "/api/agents/start",
            Some(body),
            Some(request_id),
            STARTING,
        )?;
        // The service sent the start on but doesn't know what came of it. As
        // after a lost reply, only the same request ID may ask again.
        if outcome_unknown(&response) {
            return Err(Error::Unavailable.into());
        }
        if let Some(reason) = refused_start(&response) {
            return Err(AddError::Refused(reason));
        }
        added(&response)?;
        let started: Started =
            serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        if !crate::valid_agent(&started.name) {
            return Err(Error::Invalid.into());
        }
        Ok(started)
    }

    /// Start `start` when the machine refused to sandbox it: let the setup
    /// start register the agent, verify it is registered, switch it to the
    /// unsandboxed mode (and place it as the orchestrator when `orchestrator`),
    /// then start the registered agent.
    ///
    /// A start that already ran sandboxed is returned as it is. A refusal of
    /// the first start is tolerated only when the agent is registered
    /// afterwards; otherwise the refusal reason is returned and no access
    /// change is sent. An unsandboxed agent has no OS sandbox and runs as the
    /// user under its CLI's own permission prompts.
    pub fn start_first_agent_unsandboxed(
        &self,
        start: &Start,
        request_id: &str,
        orchestrator: bool,
    ) -> Result<Started, AddError> {
        let spelled = request_id.len() == 32
            && request_id
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if !spelled {
            return Err(Error::Invalid.into());
        }
        let body = serde_json::to_vec(start).map_err(|_| Error::Invalid)?;
        let name = start.name();
        // An agent that already exists is not this request's to retarget into
        // the unsandboxed mode: only a start this request registers is ours.
        if self
            .agent_names()?
            .iter()
            .any(|registered| registered == name)
        {
            return Err(AddError::Refused(format!(
                "An agent named {name} already exists in this profile."
            )));
        }
        let response = self.write_within(
            "POST",
            "/api/agents/start",
            Some(body),
            Some(request_id),
            STARTING,
        )?;
        // The service sent the start on but doesn't know what came of it. As
        // after a lost reply, only the same request ID may ask again.
        if outcome_unknown(&response) {
            return Err(Error::Unavailable.into());
        }
        let refusal = if (200..300).contains(&response.status) {
            let started: Started =
                serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
            if !crate::valid_agent(&started.name) {
                return Err(Error::Invalid.into());
            }
            if started.ok {
                return Ok(started);
            }
            crate::lifecycle::start_reason(started.reason.as_deref())
        } else {
            refused_start(&response).or_else(|| crate::lifecycle::service_reason(&response.body))
        };
        let reason =
            refusal.unwrap_or_else(|| "Agent Interface Core refused the start.".to_owned());
        if !self
            .agent_names()?
            .iter()
            .any(|registered| registered == name)
        {
            return Err(AddError::Refused(reason));
        }
        let preflight = self
            .mode_preflight(name, Mode::Unsandboxed)
            .map_err(access_failure)?;
        if !preflight.compatible {
            let reasons: Vec<&str> = preflight
                .reasons
                .iter()
                .map(String::as_str)
                .filter(|line| !line.trim().is_empty())
                .collect();
            return Err(AddError::Refused(if reasons.is_empty() {
                "This agent cannot run unsandboxed on this machine.".to_owned()
            } else {
                reasons.join(" ")
            }));
        }
        self.set_mode(name, Mode::Unsandboxed)
            .map_err(access_failure)?;
        if orchestrator {
            self.place(name, Role::Orchestrator, None)
                .map_err(access_failure)?;
        }
        match self.start_agent(name, false) {
            Outcome::Accepted(_) | Outcome::AlreadyRunning => Ok(Started {
                ok: true,
                name: name.into(),
                ready: Readiness::NotWaited,
                reason: None,
                evidence: Vec::new(),
            }),
            Outcome::Refused(reason) => Err(AddError::Refused(reason)),
            Outcome::Unknown => Err(AddError::Connection(Error::Unavailable)),
        }
    }
}

/// An access change refused during a start: Core's sentence stays, a stale
/// record asks for another try, and connection failures stay connection errors.
fn access_failure(failure: Failure) -> AddError {
    match failure {
        Failure::Refused(refusal) => AddError::Refused(refusal.message),
        Failure::Connection(error) => AddError::Connection(error),
        Failure::Stale(_) | Failure::StalePolicies(_) | Failure::StaleSites => {
            AddError::Refused("The agent's access record changed. Try again.".to_owned())
        }
    }
}

/// Whether the service has no such route: one older than the route for
/// another machine's tools. Agent Interface Core answers every unknown route with
/// this refusal (`Failure::no_such_route` in its daemon), while that route's
/// own 404 names the machine it doesn't know.
fn no_such_route(response: &crate::transport::local::Response) -> bool {
    response.status == 404
        && serde_json::from_slice::<serde_json::Value>(&response.body).is_ok_and(|refusal| {
            refusal["detail"]["code"] == "not_found"
                && refusal["detail"]["message"] == "the API has no such route"
        })
}

/// Core's reason when `machine` is reachable but runs a Core too old
/// to list its tools: a 503 `unavailable` that names that machine. Core
/// answers other 503s `unavailable` too, without naming the machine asked
/// about, so those stay refusals.
fn older_core(response: &crate::transport::local::Response, machine: &str) -> Option<String> {
    if response.status != 503 {
        return None;
    }
    let refusal: serde_json::Value = serde_json::from_slice(&response.body).ok()?;
    let detail = &refusal["detail"];
    (detail["code"] == "unavailable" && detail["machine"] == machine)
        .then(|| detail["message"].as_str().map(super::one_line))
        .flatten()
        .filter(|reason| !reason.is_empty())
}

/// What another machine's tools are, as its home lists them.
#[derive(Clone, Debug)]
pub enum Tools {
    /// The machine's tools.
    Listed {
        /// What can run there.
        catalog: Catalog,
        /// When the machine was checked, RFC 3339.
        checked_at: Option<String>,
    },
    /// Their list isn't served: by this service, or, with Core's reason,
    /// by that machine's older Core.
    NotListed(Option<String>),
}

impl Connection {
    /// The profile's machines, `GET /api/profile/machines`, in the service's
    /// order. Runs on an I/O worker.
    pub fn machines(&self) -> Result<Vec<crate::ProfileMachine>, Error> {
        let response = self.response("/api/profile/machines", None, crate::RESPONSE_LIMIT)?;
        successful(&response)?;
        crate::decode_machines(&response.body).ok_or(Error::Invalid)
    }

    /// The names of the profile's agents, `GET /api/agents`. Runs on an I/O
    /// worker.
    pub fn agent_names(&self) -> Result<Vec<String>, Error> {
        let response = self.response("/api/agents", None, crate::RESPONSE_LIMIT)?;
        successful(&response)?;
        let mut snapshot = crate::Snapshot::default();
        snapshot.update(&response.body);
        if snapshot.error.is_some() {
            return Err(Error::Invalid);
        }
        Ok(snapshot.states.into_keys().collect())
    }

    /// What can run on the profile's machine `machine`, by its full ID:
    /// `GET /api/profile/machines/{id}/runtimes`. A service without that
    /// route lists nothing; a refusal keeps its reason. Runs on an I/O worker.
    pub fn machine_tools(&self, machine: &str) -> Result<Tools, AddError> {
        if machine.is_empty()
            || machine.len() > 256
            || !machine.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err(Error::Invalid.into());
        }
        let path = format!("/api/profile/machines/{machine}/runtimes");
        let response = self.response(&path, None, crate::RESPONSE_LIMIT)?;
        if no_such_route(&response) {
            return Ok(Tools::NotListed(None));
        }
        if let Some(reason) = older_core(&response, machine) {
            return Ok(Tools::NotListed(Some(reason)));
        }
        added(&response)?;
        // The catalog's own read tells a newer shape from a malformed one.
        let catalog = Catalog::served(&response.body, self.identity()).map_err(AddError::from)?;
        #[derive(Deserialize)]
        struct Checked {
            machine: String,
            #[serde(default)]
            checked_at: Option<String>,
        }
        let checked: Checked =
            serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        // Another machine's tools are never shown as this one's.
        if checked.machine != machine {
            return Err(Error::Invalid.into());
        }
        Ok(Tools::Listed {
            catalog,
            checked_at: checked.checked_at.filter(|at| at.len() <= 64),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::secrets::tests::served;
    use serde_json::json;

    #[test]
    fn start_validation_place_and_repository_reject_unsafe_inputs() {
        assert!(repository("owner/repo"));
        assert!(!repository("../repo"));
        assert!(!repository("owner/.."));
        assert!(!repository("owner/a/b"));

        assert_eq!(
            place("  org/app "),
            Some(Place::Repository("org/app".into()))
        );
        assert_eq!(place("/srv/work"), Some(Place::Folder("/srv/work".into())));
        assert_eq!(place("~/work"), Some(Place::Folder("~/work".into())));
        assert_eq!(place("relative/a/b"), None);
        assert_eq!(place("/bad\npath"), None);

        // Local Start::new rejects invalid agent name, relative dir, "shell" runtime, and invalid watch repo.
        assert_eq!(
            Start::new("../bad", Path::new("/tmp/work"), "codex", None, None),
            Err(Error::Invalid)
        );
        assert_eq!(
            Start::new("alpha", Path::new("relative"), "codex", None, None),
            Err(Error::Invalid)
        );
        assert_eq!(
            Start::new("alpha", Path::new("/tmp/work"), "shell", None, None),
            Err(Error::Invalid)
        );
        assert_eq!(
            Start::new(
                "alpha",
                Path::new("/tmp/work"),
                "codex",
                None,
                Some("../bad")
            ),
            Err(Error::Invalid)
        );
        assert!(
            Start::new(
                "alpha",
                Path::new("/tmp/work"),
                "codex",
                Some("gpt-5"),
                Some("org/app"),
            )
            .is_ok()
        );

        // Remote Start::on_machine rejects model without runtime and non-alphanumeric machine IDs.
        assert_eq!(
            Start::on_machine("alpha", "m-bad!", "org/app", None, None, None),
            Err(Error::Invalid)
        );
        assert_eq!(
            Start::on_machine("alpha", "m1", "org/app", None, Some("gpt-5"), None),
            Err(Error::Invalid)
        );
        let remote = Start::on_machine("alpha", "m1", "~/repo", None, None, None).unwrap();
        assert_eq!(remote.machine.as_deref(), Some("m1"));
        assert_eq!(remote.dir.as_deref(), Some("~/repo"));
        assert_eq!(remote.repo, None);
    }

    #[test]
    fn start_first_agent_machines_agent_names_and_machine_tools_handle_refusals_and_older_services()
    {
        let start = Start::new("guide", Path::new("/tmp/work"), "codex", None, None).unwrap();
        let req_id = "019a8f3f1a2b7c3d8e4f5a6b7c8d9e0f";
        let catalog_row = json!({
            "id": "codex",
            "display_name": "Codex",
            "available": true,
            "setup_supported": true,
            "models": ["gpt-5"],
            "efforts": ["high"],
            "authentication": "authenticated"
        });
        let valid_catalog = json!({
            "machine": "m1",
            "checked_at": "2026-01-01T00:00:00Z",
            "schema_version": 1,
            "items": [catalog_row]
        });
        let wrong_machine_catalog = json!({
            "machine": "m2",
            "schema_version": 1,
            "items": [catalog_row]
        });

        let (connection, server) = served(vec![
            // 1. start_first_agent -> success
            (
                200,
                json!({"ok": true, "name": "guide", "ready": "ready", "reason": null, "evidence": []}),
            ),
            // 2. start_first_agent -> outcome_unknown maps to Unavailable (safe to retry under same ID)
            (
                504,
                json!({"detail": {"code": "outcome_unknown", "message": "timed out"}}),
            ),
            // 3. start_first_agent -> start_refused joins failed check messages
            (
                422,
                json!({"detail": {"code": "start_refused", "message": "Checks failed", "checks": [{"message": "git missing"}, {"message": "dir missing"}]}}),
            ),
            // 4. machines -> list of ProfileMachine
            (
                200,
                json!({"machines": [{"id": "m1", "name": "Laptop", "home": true, "state": "online"}]}),
            ),
            // 5. agent_names -> keys from /api/agents
            (
                200,
                json!({"items": [{"name": "alpha", "state": "idle"}, {"name": "beta", "state": "busy"}]}),
            ),
            // 6. machine_tools -> no_such_route -> NotListed(None)
            (
                404,
                json!({"detail": {"code": "not_found", "message": "the API has no such route"}}),
            ),
            // 7. machine_tools -> 503 unavailable naming same machine -> NotListed(Some(reason))
            (
                503,
                json!({"detail": {"code": "unavailable", "machine": "m1", "message": "Upgrade Core on m1"}}),
            ),
            // 8. machine_tools -> 503 unavailable naming ANOTHER machine stays Refused
            (
                503,
                json!({"detail": {"code": "unavailable", "machine": "other", "message": "Service busy"}}),
            ),
            // 9. machine_tools -> mismatched machine in 200 payload -> Error::Invalid
            (200, wrong_machine_catalog),
            // 10. machine_tools -> valid catalog for m1
            (200, valid_catalog),
        ]);

        // Bad request IDs are rejected before hitting the wire.
        assert_eq!(
            connection.start_first_agent(&start, "too-short"),
            Err(AddError::Connection(Error::Invalid))
        );
        assert_eq!(
            connection.start_first_agent(&start, &req_id.to_uppercase()),
            Err(AddError::Connection(Error::Invalid))
        );

        let started = connection.start_first_agent(&start, req_id).unwrap();
        assert!(started.ok);
        assert_eq!(started.ready, Readiness::Ready);

        assert_eq!(
            connection.start_first_agent(&start, req_id),
            Err(AddError::Connection(Error::Unavailable))
        );
        assert_eq!(
            connection.start_first_agent(&start, req_id),
            Err(AddError::Refused(
                "Checks failed (git missing; dir missing)".into()
            ))
        );

        let machines = connection.machines().unwrap();
        assert_eq!(machines.len(), 1);
        assert_eq!(machines[0].id, "m1");

        let mut names = connection.agent_names().unwrap();
        names.sort();
        assert_eq!(names, vec!["alpha", "beta"]);

        assert_eq!(
            connection.machine_tools("bad-id!").unwrap_err(),
            AddError::Connection(Error::Invalid)
        );
        assert!(matches!(
            connection.machine_tools("m1").unwrap(),
            Tools::NotListed(None)
        ));
        assert!(matches!(
            connection.machine_tools("m1").unwrap(),
            Tools::NotListed(Some(reason)) if reason == "Upgrade Core on m1"
        ));
        assert!(matches!(
            connection.machine_tools("m1").unwrap_err(),
            AddError::Refused(reason) if reason == "Service busy"
        ));
        assert_eq!(
            connection.machine_tools("m1").unwrap_err(),
            AddError::Connection(Error::Invalid)
        );
        assert!(matches!(
            connection.machine_tools("m1").unwrap(),
            Tools::Listed { checked_at: Some(at), .. } if at == "2026-01-01T00:00:00Z"
        ));

        let requests = server.join().unwrap();
        assert!(requests[1].starts_with("POST /api/agents/start HTTP/1.1\r\n"));
        assert!(
            requests[1]
                .to_ascii_lowercase()
                .contains(&format!("x-agent-interface-request-id: {req_id}\r\n"))
        );
        let start_body: serde_json::Value =
            serde_json::from_str(requests[1].split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(start_body["name"], "guide");
        assert_eq!(start_body["dir"], "/tmp/work");
        assert_eq!(start_body["runtime"], "codex");
        assert!(requests[4].starts_with("GET /api/profile/machines HTTP/1.1\r\n"));
        assert!(requests[5].starts_with("GET /api/agents HTTP/1.1\r\n"));
        assert!(requests[6].starts_with("GET /api/profile/machines/m1/runtimes HTTP/1.1\r\n"));
    }

    fn access_record(mode: &str) -> serde_json::Value {
        json!({
            "schema_version": 1,
            "name": "guide",
            "revision": 2,
            "mode": mode,
            "unsandboxed_skip_prompts": false,
            "execution_access": {
                "grants": [],
                "reach": {"kind": "repositories", "items": []}
            },
            "target_scope": {"kind": "team", "agents": []},
            "capabilities": {}
        })
    }

    #[test]
    fn start_first_agent_unsandboxed_switches_mode_places_and_starts_registered_agent() {
        let start = Start::new("guide", Path::new("/tmp/work"), "codex", None, None).unwrap();
        let req_id = "019a8f3f1a2b7c3d8e4f5a6b7c8d9e0f";
        let refusal = json!({"detail": {
            "code": "start_refused",
            "message": "the agent's machine cannot sandbox codex: /proc/self/setgroups: EACCES"
        }});
        let preflight = json!({
            "compatible": true,
            "reasons": [],
            "native_session_resets": false,
            "session_reset_notice": null,
            "running": false,
            "unsandboxed_skip_prompts_cleared": false,
            "warning": null
        });
        let changed = json!({
            "access": access_record("unsandboxed"),
            "native_session_resets": false,
            "session_reset_notice": null
        });
        let placed = json!({"name": "guide", "role": "orchestrator", "superior": null});
        let started_reply = json!({
            "ok": true,
            "session": "guide",
            "already_existed": false,
            "ready": "not_waited",
            "reason": null
        });
        let (connection, server) = served(vec![
            (200, json!({"items": []})),
            (422, refusal),
            (200, json!({"items": [{"name": "guide", "state": "idle"}]})),
            (200, preflight),
            (200, changed),
            (200, placed),
            (200, started_reply),
        ]);

        assert_eq!(
            connection.start_first_agent_unsandboxed(&start, "too-short", true),
            Err(AddError::Connection(Error::Invalid))
        );
        let started = connection
            .start_first_agent_unsandboxed(&start, req_id, true)
            .unwrap();
        assert_eq!(
            started,
            Started {
                ok: true,
                name: "guide".into(),
                ready: Readiness::NotWaited,
                reason: None,
                evidence: Vec::new(),
            }
        );

        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 8);
        assert!(requests[1].starts_with("GET /api/agents HTTP/1.1\r\n"));
        assert!(requests[2].starts_with("POST /api/agents/start HTTP/1.1\r\n"));
        assert!(
            requests[2]
                .to_ascii_lowercase()
                .contains(&format!("x-agent-interface-request-id: {req_id}\r\n"))
        );
        let start_body: serde_json::Value =
            serde_json::from_str(requests[2].split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(start_body["name"], "guide");
        assert_eq!(start_body["dir"], "/tmp/work");
        assert_eq!(start_body["runtime"], "codex");
        assert!(requests[3].starts_with("GET /api/agents HTTP/1.1\r\n"));
        assert!(
            requests[4]
                .starts_with("GET /api/agents/guide/mode/preflight?mode=unsandboxed HTTP/1.1\r\n")
        );
        assert!(requests[5].starts_with("PUT /api/agents/guide/mode HTTP/1.1\r\n"));
        let mode_body: serde_json::Value =
            serde_json::from_str(requests[5].split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(mode_body, json!({"mode": "unsandboxed"}));
        assert!(requests[6].starts_with("PUT /api/agents/guide/place HTTP/1.1\r\n"));
        let place_body: serde_json::Value =
            serde_json::from_str(requests[6].split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(
            place_body,
            json!({"role": "orchestrator", "superior": null})
        );
        assert!(requests[7].starts_with("POST /api/agents/guide/start HTTP/1.1\r\n"));
    }

    #[test]
    fn start_first_agent_unsandboxed_refuses_when_refused_start_did_not_register_agent() {
        let start = Start::new("guide", Path::new("/tmp/work"), "codex", None, None).unwrap();
        let req_id = "019a8f3f1a2b7c3d8e4f5a6b7c8d9e0f";
        let message = "the agent's machine cannot sandbox codex: /proc/self/setgroups: EACCES";
        let (connection, server) = served(vec![
            (200, json!({"items": []})),
            (
                422,
                json!({"detail": {"code": "start_refused", "message": message}}),
            ),
            (200, json!({"items": []})),
        ]);
        assert_eq!(
            connection.start_first_agent_unsandboxed(&start, req_id, true),
            Err(AddError::Refused(message.into()))
        );
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests[1].starts_with("GET /api/agents HTTP/1.1\r\n"));
        assert!(requests[2].starts_with("POST /api/agents/start HTTP/1.1\r\n"));
        assert!(requests[3].starts_with("GET /api/agents HTTP/1.1\r\n"));
        assert!(
            requests
                .iter()
                .all(|request| !request.starts_with("PUT /api/agents/guide/mode"))
        );
    }

    #[test]
    fn start_first_agent_unsandboxed_refuses_an_already_registered_agent_before_starting() {
        let start = Start::new("guide", Path::new("/tmp/work"), "codex", None, None).unwrap();
        let req_id = "019a8f3f1a2b7c3d8e4f5a6b7c8d9e0f";
        let (connection, server) = served(vec![(
            200,
            json!({"items": [{"name": "guide", "state": "idle"}]}),
        )]);
        assert!(matches!(
            connection.start_first_agent_unsandboxed(&start, req_id, true),
            Err(AddError::Refused(reason)) if reason.contains("guide") && reason.contains("already exists")
        ));
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[1].starts_with("GET /api/agents HTTP/1.1\r\n"));
        assert!(
            requests
                .iter()
                .all(|request| !request.starts_with("POST /api/agents"))
        );
    }

    #[test]
    fn start_first_agent_unsandboxed_returns_an_agent_already_started_sandboxed() {
        let start = Start::new("guide", Path::new("/tmp/work"), "codex", None, None).unwrap();
        let req_id = "019a8f3f1a2b7c3d8e4f5a6b7c8d9e0f";
        let (connection, server) = served(vec![
            (200, json!({"items": []})),
            (
                200,
                json!({
                    "ok": true,
                    "name": "guide",
                    "ready": "ready",
                    "reason": null,
                    "evidence": []
                }),
            ),
        ]);
        let started = connection
            .start_first_agent_unsandboxed(&start, req_id, true)
            .unwrap();
        assert!(started.ok);
        assert_eq!(started.ready, Readiness::Ready);
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 3);
        assert!(requests[1].starts_with("GET /api/agents HTTP/1.1\r\n"));
        assert!(requests[2].starts_with("POST /api/agents/start HTTP/1.1\r\n"));
    }
}
