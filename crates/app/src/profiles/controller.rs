//! Durable lifecycle coordination. A request is sent again only when the
//! person asks for it.

use super::{Client, journal, lifecycle::Operation};
use agent_interface_roster::profiles::{
    Identity,
    operations::{Prepared, Receipt},
};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

const LIMIT: usize = journal::LIMIT;

/// Submission intent, independent of provider progress or content readiness.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Exact intent is durable, but this controller has not submitted it.
    Prepared,
    /// Submission may have happened; recovery asks again under the original request.
    Submitted,
}

/// Fixed diagnostics; uncertain outcomes always retain the original journal key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Invalid or unsupported durable envelope.
    Invalid,
    /// No record exists under this key.
    Missing,
    /// First submission or explicit retry is inappropriate for this phase.
    WrongPhase,
    /// A terminal receipt is already durable; no further command is needed.
    Completed,
    /// Saved by a pre-cutover or different Core installation; read or forget only.
    Historical,
    /// Storage failed or a concurrent observation won. Reread before retrying.
    Storage(journal::Error),
    /// Original caller context or provider invocation could not be validated.
    Client(super::Error),
}
impl From<journal::Error> for Error {
    fn from(error: journal::Error) -> Self {
        Self::Storage(error)
    }
}
impl From<super::Error> for Error {
    fn from(error: super::Error) -> Self {
        Self::Client(error)
    }
}

/// Durable state only; even a successful terminal result grants no connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// Stable journal key to retain across errors and restarts.
    pub key: String,
    /// Current journal revision, useful for identifying stale UI observations.
    pub revision: u64,
    /// Whether submission might already have occurred.
    pub phase: Phase,
    /// The name in the saved create request.
    pub display_name: Option<String>,
    /// The original provider idempotency key.
    pub request_id: String,
    /// The new profile's identity; still requires the normal content handshake.
    pub identity: Option<Identity>,
    /// Validated terminal receipt, returned only after durable storage.
    pub terminal: Option<Receipt>,
    /// True when the record predates Core installation binding (v0.4.x) or
    /// belongs to a different Core installation and must never be replayed here.
    pub historical: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    format: u8,
    kind: String,
    phase: Phase,
    capsule: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    installation: Option<String>,
}
struct Stored {
    record: journal::Record,
    phase: Phase,
    operation: Operation,
    installation: Option<String>,
}
impl Stored {
    fn is_historical(&self, current_installation: Option<&str>) -> bool {
        match &self.installation {
            None => true,
            Some(saved) => current_installation.is_some_and(|current| current != saved),
        }
    }

    fn snapshot(&self, current_installation: Option<&str>) -> Snapshot {
        Snapshot {
            key: self.record.id().into(),
            revision: self.record.revision(),
            phase: self.phase,
            request_id: self.operation.request_id().into(),
            display_name: self.operation.display_name(),
            identity: self.operation.identity().cloned(),
            terminal: self.operation.terminal().cloned(),
            historical: self.is_historical(current_installation),
        }
    }
}

/// A private journal plus a captured caller. Methods perform blocking I/O and
/// must run off the UI thread. Constructing/restoring never invokes a provider.
pub struct Controller {
    journal: journal::Journal,
    client: OnceLock<Client>,
}
impl Controller {
    /// Capture the original command context alongside an already opened journal.
    pub fn new(journal: journal::Journal, client: &Client) -> Self {
        Self::for_history(journal, Some(client))
    }

    /// Local journal reads work while the provider is absent or still being discovered.
    pub fn for_history(journal: journal::Journal, client: Option<&Client>) -> Self {
        let controller = Self {
            journal,
            client: OnceLock::new(),
        };
        if let Some(client) = client {
            let _ = controller.client.set(client.clone());
        }
        controller
    }

    /// Resolve a missing provider only on an explicit send from local history.
    pub fn ensure_provider(&self, resolve: impl FnOnce() -> Option<Client>) -> Result<(), Error> {
        if self.client.get().is_none() {
            let client = resolve().ok_or(Error::Client(super::Error::Unavailable))?;
            let _ = self.client.set(client);
        }
        Ok(())
    }

    /// Stable key for this original request, including after an ambiguous write.
    /// The same request ID cannot be enqueued twice under alternate record names.
    pub fn key(request_id: &str) -> String {
        super::controller_key("lifecycle", request_id)
    }

    /// Save fresh immutable intent before any submission. Existing request IDs
    /// return a conflict: restore their original record instead of replacing it.
    pub fn enqueue(&self, prepared: Prepared) -> Result<Snapshot, Error> {
        if prepared.terminal().is_some() {
            return Err(Error::Completed);
        }
        let client = self
            .client
            .get()
            .ok_or(Error::Client(super::Error::Unavailable))?;
        let installation = client
            .core_installation_id()
            .ok_or(Error::Client(super::Error::Unavailable))?;
        let operation = Operation::new(client, prepared);
        let key = Self::key(operation.request_id());
        let bytes = encode(Phase::Prepared, &operation, &installation)?;
        let record = self.journal.save(&key, None, &bytes)?;
        Ok(Stored {
            record,
            phase: Phase::Prepared,
            operation,
            installation: Some(installation.clone()),
        }
        .snapshot(Some(&installation)))
    }

    /// Enumerate bounded opaque record IDs without loading recovery payloads.
    /// Read individual records separately to validate context and durability.
    pub fn ids(&self) -> Result<Vec<String>, Error> {
        self.journal.ids().map_err(Error::Storage)
    }

    /// Restore validated state without issuing an action or allocating a new ID.
    pub fn read(&self, key: &str) -> Result<Snapshot, Error> {
        let current = self.current_installation();
        self.read_in(key, current.as_deref())
    }

    /// Restore validated state against an already resolved installation ID
    /// (used for multi-record history pages so Core is queried at most once).
    pub fn read_in(
        &self,
        key: &str,
        current_installation: Option<&str>,
    ) -> Result<Snapshot, Error> {
        Ok(self.load(key)?.snapshot(current_installation))
    }

    /// Resolve the current client's installation digest once for a history scan.
    pub fn current_installation(&self) -> Option<String> {
        self.client.get().and_then(Client::core_installation_id)
    }

    /// Forget a historical record (pre-cutover or from another installation)
    /// without running any provider command. Active records for the current
    /// installation are never forgotten this way.
    pub fn forget_historical(&self, key: &str, revision: u64) -> Result<(), Error> {
        let stored = self.load(key)?;
        if stored.record.revision() != revision {
            return Err(Error::Storage(journal::Error::Conflict));
        }
        if !stored.is_historical(self.current_installation().as_deref()) {
            return Err(Error::WrongPhase);
        }
        self.journal
            .delete(key, Some(revision))
            .map_err(Error::Storage)
    }

    /// Forget a record that can't be read, without running any command: no
    /// request could be sent or asked about from it. A readable record is
    /// never forgotten this way.
    pub fn forget_unreadable(&self, key: &str) -> Result<(), Error> {
        match self.load(key) {
            Ok(_) => return Err(Error::WrongPhase),
            Err(Error::Missing) => return Ok(()),
            Err(
                Error::Invalid | Error::Storage(journal::Error::Invalid | journal::Error::TooLarge),
            ) => {}
            Err(error) => return Err(error),
        }
        match self.journal.delete(key, None) {
            // Not a key this journal could hold, so nothing is kept under it.
            Err(journal::Error::Invalid) => Ok(()),
            result => result.map_err(Error::Storage),
        }
    }

    /// First submission only. The Submitted phase is synced before invocation.
    pub fn submit(&self, key: &str, live: &dyn Fn() -> bool) -> Result<Receipt, Error> {
        self.invoke(key, Invocation::Submit, live)
    }

    /// Explicitly resend identical bytes under the original ID and caller only,
    /// after an uncertain submission. The service answers the same ID with its
    /// first result, including for concurrent explicit retries.
    pub fn retry(&self, key: &str, live: &dyn Fn() -> bool) -> Result<Receipt, Error> {
        self.invoke(key, Invocation::Retry, live)
    }

    fn load(&self, key: &str) -> Result<Stored, Error> {
        let record = self.journal.read_durable(key)?.ok_or(Error::Missing)?;
        let envelope: Envelope =
            serde_json::from_slice(record.payload()).map_err(|_| Error::Invalid)?;
        let valid_format = match envelope.format {
            1 => envelope.installation.is_none(),
            2 => envelope
                .installation
                .as_deref()
                .is_some_and(valid_installation),
            _ => false,
        };
        if !valid_format
            || envelope.kind != "lifecycle"
            || serde_json::to_vec(&envelope).map_err(|_| Error::Invalid)? != record.payload()
        {
            return Err(Error::Invalid);
        }
        // A record this app can't restore is invalid: it can only be forgotten.
        let operation =
            Operation::restore_for_history(self.client.get(), envelope.capsule.as_bytes())
                .map_err(|_| Error::Invalid)?;
        if Self::key(operation.request_id()) != key
            || (envelope.phase == Phase::Prepared && operation.terminal().is_some())
        {
            return Err(Error::Invalid);
        }
        Ok(Stored {
            record,
            phase: envelope.phase,
            operation,
            installation: envelope.installation,
        })
    }

    fn invoke(
        &self,
        key: &str,
        invocation: Invocation,
        live: &dyn Fn() -> bool,
    ) -> Result<Receipt, Error> {
        let client = self
            .client
            .get()
            .ok_or(Error::Client(super::Error::Unavailable))?;
        let (verified_dir, current) = client
            .core_installation()
            .ok_or(Error::Client(super::Error::Unavailable))?;
        let mut stored = self.load(key)?;
        if stored.installation.as_deref() != Some(current.as_str()) {
            return Err(Error::Historical);
        }
        if stored.operation.terminal().is_some() {
            return Err(Error::Completed);
        }
        let expected_phase = match invocation {
            Invocation::Submit => Phase::Prepared,
            Invocation::Retry => Phase::Submitted,
        };
        if stored.phase != expected_phase {
            return Err(Error::WrongPhase);
        }
        if !live() {
            return Err(Error::Client(super::Error::Cancelled));
        }
        // Pin the CLI invocation to the verified physical Core directory so a
        // symlink swap after verification cannot redirect the submission.
        stored
            .operation
            .bind_client(client.with_core_dir(&verified_dir));
        // Claim a new revision for every invocation. A concurrent result can
        // never overwrite another claim or terminal observation.
        let bytes = encode(Phase::Submitted, &stored.operation, &current)?;
        let claimed = self
            .journal
            .save(key, Some(stored.record.revision()), &bytes)?;
        let receipt = match invocation {
            Invocation::Submit => stored.operation.apply(live),
            Invocation::Retry => stored.operation.retry(live),
        }?;
        let bytes = encode(Phase::Submitted, &stored.operation, &current)?;
        self.journal.save(key, Some(claimed.revision()), &bytes)?;
        // No provider receipt escapes before its retained progress is durable.
        Ok(receipt)
    }
}

enum Invocation {
    Submit,
    Retry,
}

fn valid_installation(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn encode(phase: Phase, operation: &Operation, installation: &str) -> Result<Vec<u8>, Error> {
    if !valid_installation(installation) {
        return Err(Error::Invalid);
    }
    let capsule = String::from_utf8(operation.checkpoint()?).map_err(|_| Error::Invalid)?;
    let envelope = Envelope {
        format: 2,
        kind: "lifecycle".into(),
        phase,
        capsule,
        installation: Some(installation.to_owned()),
    };
    let bytes = serde_json::to_vec(&envelope).map_err(|_| Error::Invalid)?;
    if bytes.len() > LIMIT {
        return Err(Error::Storage(journal::Error::TooLarge));
    }
    Ok(bytes)
}

#[cfg(test)]
pub(crate) mod tests;
