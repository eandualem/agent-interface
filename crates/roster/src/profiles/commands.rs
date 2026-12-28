//! Owner decisions and run history for commands executed by Core.
//! Keep arguments out of diagnostics, including derived Debug output.
use super::{Connection, Error, successful};
use crate::{RESPONSE_LIMIT, StreamCancel, transport::local, views::encode};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

/// One command as prepared by Core. Its position is part of the approval.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Command {
    /// Tool as requested.
    pub executable: String,
    /// Resolved path, also the key for a tool-wide approval.
    pub executable_realpath: String,
    /// Arguments excluding the executable.
    pub argv: Vec<String>,
    /// Leading arguments for a standing approval, if available.
    #[serde(default, deserialize_with = "subcommand")]
    pub subcommand: Vec<String>,
    /// Whether this executable can be approved as a family.
    pub tool_family_allowed: bool,
    /// Whether to warn that this command may execute workspace code.
    pub runs_workspace_code_notice: bool,
}

fn subcommand<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(Option::<Vec<String>>::deserialize(d)?.unwrap_or_default())
}

/// Only pending requests can be answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestState {
    /// Waiting for the owner.
    Pending,
    /// Core accepted an approval.
    Approved,
    /// Any other state is read-only.
    #[serde(other)]
    Unknown,
}

/// A whole request. Never discard individual commands from its ordered list.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Request {
    /// Request identifier.
    pub id: String,
    /// Agent name.
    pub agent: String,
    /// Registration that asked.
    pub registration_id: String,
    /// Machine ID.
    pub machine: String,
    /// Name of that machine.
    pub machine_name: Option<String>,
    /// Agent's explanation.
    pub task: String,
    /// Sign-in the agent expects to use.
    pub intended_sign_in: String,
    /// Destination the agent describes.
    pub stated_target: String,
    /// Folder shared by the commands.
    pub working_directory: String,
    /// All commands, in execution order.
    pub commands: Vec<Command>,
    /// Whether the owner can answer.
    pub state: RequestState,
    /// When the agent asked.
    pub created_at: String,
    /// Ordered run identifiers after approval.
    pub run_ids: Vec<String>,
}

impl Request {
    fn readable(&self) -> bool {
        [
            &self.id,
            &self.agent,
            &self.registration_id,
            &self.machine,
            &self.task,
            &self.intended_sign_in,
            &self.stated_target,
            &self.working_directory,
        ]
        .iter()
        .all(|s| !s.trim().is_empty())
            && !self.commands.is_empty()
            && self.commands.iter().all(|c| {
                !c.executable.trim().is_empty() && !c.executable_realpath.trim().is_empty()
            })
    }
}

/// What the owner authorizes for the request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum Approval {
    /// Run the ordered list once.
    Once,
    /// Allow these subcommands with any trailing arguments.
    CommandSet,
    /// Allow any command at one resolved path.
    ToolFamily {
        /// Every zero-based position with that path.
        commands: Vec<usize>,
        /// Only present when there are other commands to run once.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        run_remaining_once: bool,
    },
}

/// Approval receipt.
#[derive(Deserialize)]
pub struct Approved {
    /// Request as approved, with its runs.
    pub request: Request,
    /// Agent access revision after approval.
    pub access_revision: u64,
}

/// State reported by Core for one command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    /// May be stopped.
    Running,
    /// Check the exit code.
    Exited,
    /// Cancelled by the owner or a revocation.
    Cancelled,
    /// Time limit reached.
    TimedOut,
    /// An earlier command failed.
    NotStarted,
    /// No known outcome.
    #[serde(other)]
    Unknown,
}

/// One run. Core retains no output.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct Run {
    /// Run identifier.
    pub id: String,
    /// Agent name.
    pub agent: String,
    /// Machine ID.
    pub machine: String,
    /// Name of that machine.
    pub machine_name: Option<String>,
    /// Original request if there was one.
    pub request_id: Option<String>,
    /// Grant used if any.
    pub grant_id: Option<String>,
    /// Actual program.
    pub executable_realpath: String,
    /// Arguments excluding the executable.
    pub argv: Vec<String>,
    /// Folder in which the tool ran.
    pub working_directory: String,
    /// Last known state.
    pub state: RunState,
    /// Exit code when known.
    pub exit_code: Option<i32>,
    /// Start time when known.
    pub started_at: Option<String>,
    /// Core's explanation, if any.
    pub detail: Option<String>,
}

/// One page of items. An unreadable item leaves a placeholder.
pub struct Page<T> {
    /// In Core's order.
    pub items: Vec<Option<T>>,
    /// Cursor for older runs.
    pub next_before: Option<String>,
}

/// Why Core refused a command.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Program cannot be approved.
    RefusedExecutable,
    /// Program can be modified.
    WritableExecutable,
    /// Use repository access.
    GithubTarget,
    /// This tool cannot receive a family grant.
    ToolFamilyDisallowed,
    /// Invalid working folder.
    InvalidCwd,
    /// Arguments cannot be approved.
    RefusedArguments,
    /// Incompatible repository settings.
    RepositoryConfig,
    /// No known reason.
    #[default]
    #[serde(other)]
    Unknown,
}

/// A definitive refusal or an exchange with no reliable outcome.
#[derive(Debug, PartialEq, Eq)]
pub enum Failure {
    /// Request already closed.
    Closed(String),
    /// Refusal and Core's user-facing message.
    Refused(Reason, String),
    /// Read again before offering another answer.
    Unconfirmed,
}

/// A hint to refresh. No command contents travel on the stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// First connection or missed events.
    Read,
    /// Open requests changed.
    Requests,
    /// Runs changed for this agent.
    Runs(String),
}

pub(super) fn change(kind: &[u8], data: &[u8]) -> Option<Change> {
    #[derive(Deserialize)]
    struct Changed {
        agent: String,
    }
    Some(match kind {
        b"hello" | b"resync" => Change::Read,
        b"command.request.changed" => Change::Requests,
        b"command.run.changed" => {
            serde_json::from_slice::<Changed>(data).map_or(Change::Read, |c| Change::Runs(c.agent))
        }
        _ => return None,
    })
}

impl Connection {
    /// Read all open requests. A malformed command invalidates its whole request.
    pub fn command_requests(&self) -> Result<Vec<Option<Request>>, Error> {
        let mut items = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut before: Option<String> = None;
        loop {
            let path = match &before {
                None => "/api/command-requests?state=open".to_owned(),
                Some(cursor) => {
                    format!("/api/command-requests?state=open&before={}", encode(cursor))
                }
            };
            // Only the first page treats 404 as an older Core without command requests.
            let page = self.command_page::<Request>(&path, before.is_none())?;
            items.extend(
                page.items
                    .into_iter()
                    .map(|item| item.filter(Request::readable)),
            );
            let Some(next) = page.next_before else {
                return Ok(items);
            };
            if next.is_empty() || !seen.insert(next.clone()) {
                return Err(Error::Invalid);
            }
            before = Some(next);
        }
    }

    /// Approve once per owner action. A lost or mismatched receipt requires a read.
    pub fn approve_command(&self, id: &str, approval: &Approval) -> Result<Approved, Failure> {
        let body = serde_json::to_vec(approval).map_err(|_| Failure::Unconfirmed)?;
        let response =
            self.command_change("POST", "command-requests", id, "/approve", Some(body))?;
        let approved: Approved =
            serde_json::from_slice(&response.body).map_err(|_| Failure::Unconfirmed)?;
        if approved.request.id != id || approved.request.state != RequestState::Approved {
            return Err(Failure::Unconfirmed);
        }
        Ok(approved)
    }

    /// Deny the whole request.
    pub fn deny_command(&self, id: &str) -> Result<(), Failure> {
        self.command_change("DELETE", "command-requests", id, "", None)
            .map(drop)
    }

    /// Newest runs first for one agent. An older service without this route has no runs.
    pub fn command_runs(
        &self,
        agent: &str,
        before: Option<&str>,
        limit: usize,
    ) -> Result<Page<Run>, Error> {
        self.agent_runs(agent, before, limit, true)
    }

    /// Runs of one request among the agent's newest, to settle a lost reply.
    /// Here an absent route is an error, because it cannot establish an outcome.
    pub fn request_runs(&self, agent: &str, id: &str) -> Result<Vec<Run>, Error> {
        let page = self.agent_runs(agent, None, 50, false)?;
        Ok(page
            .items
            .into_iter()
            .flatten()
            .filter(|run| run.request_id.as_deref() == Some(id))
            .collect())
    }

    fn agent_runs(
        &self,
        agent: &str,
        before: Option<&str>,
        limit: usize,
        missing_is_empty: bool,
    ) -> Result<Page<Run>, Error> {
        let mut path = format!("/api/command-runs?agent={}", encode(agent));
        if let Some(cursor) = before {
            path.push_str(&format!("&before={}", encode(cursor)));
        }
        path.push_str(&format!("&limit={limit}"));
        let mut page = self.command_page::<Run>(&path, missing_is_empty)?;
        for item in &mut page.items {
            if let Some(run) = item
                && (run.id.is_empty() || run.agent != agent)
            {
                *item = None;
            }
        }
        Ok(page)
    }

    /// Ask Core to stop one run. Core accepts with an empty 202, which is not
    /// confirmation of cancellation: the run's own state says when it ended.
    pub fn cancel_command(&self, id: &str) -> Result<(), Failure> {
        self.command_change("POST", "command-runs", id, "/cancel", None)
            .map(drop)
    }

    /// Follow command changes separately so older services keep serving other streams.
    pub fn watch_commands(
        &self,
        cancel: &StreamCancel,
        changed: &mut dyn FnMut(Change),
    ) -> Result<(), Error> {
        self.watch_frames(
            "/api/stream?kinds=command.request.changed,command.run.changed,resync",
            cancel,
            &mut |kind, data| {
                if let Some(event) = change(kind, data) {
                    changed(event);
                }
            },
        )
    }

    fn command_page<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        missing_is_empty: bool,
    ) -> Result<Page<T>, Error> {
        #[derive(Deserialize)]
        struct List<'a> {
            #[serde(borrow)]
            items: Vec<&'a RawValue>,
            next_before: Option<String>,
        }
        let response = self.response(path, None, RESPONSE_LIMIT)?;
        if missing_is_empty && response.status == 404 {
            return Ok(Page {
                items: Vec::new(),
                next_before: None,
            });
        }
        successful(&response)?;
        let list: List = serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        let items = list
            .items
            .into_iter()
            .map(|raw| {
                let value = raw.get();
                value
                    .starts_with('{')
                    .then(|| serde_json::from_str(value).ok())
                    .flatten()
            })
            .collect();
        Ok(Page {
            items,
            next_before: list.next_before,
        })
    }

    fn command_change(
        &self,
        method: &'static str,
        collection: &str,
        id: &str,
        action: &str,
        body: Option<Vec<u8>>,
    ) -> Result<local::Response, Failure> {
        if id.is_empty() || matches!(id, "." | "..") {
            return Err(Failure::Unconfirmed);
        }
        let path = format!("/api/{collection}/{}{action}", encode(id));
        let response =
            self.write(method, &path, body, None)
                .map_err(|error| match error.home_refusal() {
                    Some(said) => Failure::Refused(Reason::Unknown, said.into()),
                    None => Failure::Unconfirmed,
                })?;
        if (200..300).contains(&response.status) {
            return Ok(response);
        }
        #[derive(Deserialize)]
        struct Refusal {
            code: String,
            message: String,
            #[serde(default)]
            reason: Reason,
        }
        let crate::DetailBody { detail } =
            serde_json::from_slice::<crate::DetailBody<Refusal>>(&response.body)
                .map_err(|_| Failure::Unconfirmed)?;
        Err(match (response.status, detail.code.as_str()) {
            (409, "command_request_closed") => Failure::Closed(detail.message),
            (400..=499, code) if code != "outcome_unknown" && code != "internal" => {
                Failure::Refused(detail.reason, detail.message)
            }
            _ => Failure::Unconfirmed,
        })
    }
}
