//! Explicit schema-4 setup execution in the captured operator context.

use super::{Client, Error, Invocation, OUTPUT_LIMIT};
use agent_interface_roster::profiles::setup::{Action, Event, Prepared, Stream, join};
use std::{
    fs::File,
    os::unix::fs::FileExt,
    process::Stdio,
    time::{Duration, Instant},
};

/// One original setup request, including its exact cancellation body. Retain
/// across uncertain outcomes; cancellation never allocates a replacement ID.
pub struct Setup {
    client: Client,
    prepared: Prepared,
}

impl Setup {
    /// Capture the client and original choices without executing anything.
    pub fn new(client: &Client, prepared: Prepared) -> Self {
        Self {
            client: client.clone(),
            prepared,
        }
    }

    /// Encode private request state. Store durably before submission; no
    /// environment values are included.
    pub fn checkpoint(&self) -> Result<Vec<u8>, Error> {
        super::recovery::checkpoint(
            super::recovery::Kind::Setup,
            &self.prepared.checkpoint().map_err(Error::Profile)?,
        )
    }

    /// Restore under the current caller, however the app was launched this time.
    pub fn restore(client: &Client, bytes: &[u8]) -> Result<Self, Error> {
        let state = super::recovery::restore_checkpoint(super::recovery::Kind::Setup, bytes)?;
        let prepared = Prepared::restore(&state).map_err(Error::Profile)?;
        Ok(Self::new(client, prepared))
    }

    /// Whether this restored setup record used an earlier wire schema and must
    /// not be executed against schema-4 Core.
    pub fn is_legacy(&self) -> bool {
        self.prepared.is_legacy()
    }

    /// Original setup operation ID, unchanged for cancellation and recovery.
    pub fn request_id(&self) -> &str {
        self.prepared.request_id()
    }

    /// The agent this request adds.
    pub fn agent_name(&self) -> &str {
        self.prepared.agent_name()
    }

    /// The runtime this request's agent uses.
    pub fn runtime(&self) -> Option<String> {
        self.prepared.runtime()
    }

    /// The profile the request is for; readiness never substitutes for a handshake.
    pub fn profile_id(&self) -> &str {
        self.prepared.profile_id()
    }

    /// Encode an outcome returned after this executor verified process exit.
    /// Store alongside the original request capsule.
    pub fn outcome_checkpoint(&self, event: &Event) -> Result<Vec<u8>, Error> {
        self.prepared
            .outcome_checkpoint(event)
            .map_err(Error::Profile)
    }

    /// Validate a stored outcome against this original request and action. The
    /// caller must retain durable evidence that the executor accepted its exit.
    #[cfg(test)]
    pub fn restore_outcome(&self, action: Action, bytes: &[u8]) -> Result<Event, Error> {
        self.prepared
            .restore_outcome(action, bytes)
            .map_err(Error::Profile)
    }

    /// Exact original or cancellation bytes for durable consumer storage.
    pub fn bytes(&self, action: Action) -> &[u8] {
        self.prepared.bytes(action)
    }

    /// Run one explicit submission or exact retry. Only validated progress steps
    /// are emitted while running; terminal authority is returned after a matching
    /// process exit. Stopping observation leaves an unknown outcome, not a
    /// successful cancellation. Run off the UI thread.
    pub fn run(
        &self,
        action: Action,
        live: &dyn Fn() -> bool,
        emit: impl FnMut(Event),
    ) -> Result<Event, Error> {
        self.run_with_timeout(action, live, emit, Duration::from_secs(300))
    }

    fn run_with_timeout(
        &self,
        action: Action,
        live: &dyn Fn() -> bool,
        mut emit: impl FnMut(Event),
        timeout: Duration,
    ) -> Result<Event, Error> {
        if self.is_legacy() {
            return Err(Error::Profile(
                agent_interface_roster::profiles::Error::Invalid,
            ));
        }
        execute(
            &self.client,
            self.bytes(action),
            self.prepared.stream(action),
            live,
            &mut emit,
            timeout,
        )
    }
}

/// The lines of one run of a setup request, as its decoder reads them.
pub(super) trait Lines {
    type Event;
    fn push(
        &mut self,
        bytes: &[u8],
    ) -> Result<Vec<Self::Event>, agent_interface_roster::profiles::Error>;
    fn finish(self) -> Result<Self::Event, agent_interface_roster::profiles::Error>;
    /// Whether `event` is progress, which is shown while the run goes on.
    fn progress(event: &Self::Event) -> bool;
    /// The result's status and code, which its exit code must agree with.
    fn verdict(event: &Self::Event) -> (&str, Option<&str>);
}

impl Lines for Stream {
    type Event = Event;
    fn push(
        &mut self,
        bytes: &[u8],
    ) -> Result<Vec<Event>, agent_interface_roster::profiles::Error> {
        Stream::push(self, bytes)
    }
    fn finish(self) -> Result<Event, agent_interface_roster::profiles::Error> {
        Stream::finish(self)
    }
    fn progress(event: &Event) -> bool {
        event.step.is_some()
    }
    fn verdict(event: &Event) -> (&str, Option<&str>) {
        (&event.status, event.code.as_deref())
    }
}

impl Lines for join::Stream {
    type Event = join::Event;
    fn push(
        &mut self,
        bytes: &[u8],
    ) -> Result<Vec<join::Event>, agent_interface_roster::profiles::Error> {
        join::Stream::push(self, bytes)
    }
    fn finish(self) -> Result<join::Event, agent_interface_roster::profiles::Error> {
        join::Stream::finish(self)
    }
    fn progress(event: &join::Event) -> bool {
        event.step.is_some()
    }
    fn verdict(event: &join::Event) -> (&str, Option<&str>) {
        (&event.status, event.code.as_deref())
    }
}

/// Run `agent-interface setup` once with `bytes`, emitting validated progress and
/// returning the result once the process has exited as that result says.
/// Run off the UI thread.
pub(super) fn execute<L: Lines>(
    client: &Client,
    bytes: &[u8],
    mut stream: L,
    live: &dyn Fn() -> bool,
    emit: &mut dyn FnMut(L::Event),
    timeout: Duration,
) -> Result<L::Event, Error> {
    if !live() {
        return Err(Error::Cancelled);
    }
    let input = super::invocation_file::InvocationFile::new(bytes)?;
    // A regular anonymous sink does not SIGPIPE a service/agent that
    // inherits stdout after this invocation finishes. Provider owns logging.
    let output = super::invocation_file::InvocationFile::new(&[])?.into_file();
    let child = client
        .command()
        .args(["setup", "--file"])
        .arg(input.path())
        .arg("--jsonl")
        .stdin(Stdio::null())
        .stdout(output.try_clone().map_err(|_| Error::Unavailable)?)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| Error::Unavailable)?;
    let mut running = Invocation(child);
    let mut offset = 0;
    let deadline = Instant::now() + timeout;
    loop {
        if !live() {
            return Err(Error::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(Error::TimedOut);
        }
        drain(&output, &mut offset, &mut stream, emit)?;
        if let Some(status) = running.try_wait().map_err(|_| Error::Unavailable)? {
            drain(&output, &mut offset, &mut stream, emit)?;
            if !live() {
                return Err(Error::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(Error::TimedOut);
            }
            let event = stream.finish().map_err(Error::Profile)?;
            let (status_text, code) = L::verdict(&event);
            // As setup exits: 2 for an invalid request, else by status.
            let invalid = code == Some("invalid_request");
            let consistent = match status_text {
                "completed" | "failed" | "action_required" if invalid => status.code() == Some(2),
                "completed" => status.code() == Some(0),
                "failed" => status.code() == Some(1),
                "action_required" => status.code() == Some(3),
                // A status this app doesn't know has no exit code to match.
                _ => true,
            };
            return if consistent {
                Ok(event)
            } else {
                Err(Error::CommandFailed)
            };
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

impl Client {
    /// The CLIs a profile of the Rust service can start its first agent in:
    /// its `agent-interface runtimes --json`, which describes this machine and takes
    /// no profile or setup check. Run off the UI thread.
    pub fn served_runtimes(
        &self,
        identity: &agent_interface_roster::profiles::Identity,
        live: &dyn Fn() -> bool,
    ) -> Result<agent_interface_roster::profiles::runtime_catalog::Catalog, Error> {
        let bytes = self.read(&["runtimes", "--json"], live, super::TIMEOUT)?;
        agent_interface_roster::profiles::runtime_catalog::Catalog::served(&bytes, identity)
            .map_err(Error::Profile)
    }
}

fn drain<L: Lines>(
    file: &File,
    offset: &mut u64,
    stream: &mut L,
    emit: &mut dyn FnMut(L::Event),
) -> Result<(), Error> {
    let length = file.metadata().map_err(|_| Error::Unavailable)?.len();
    if length > OUTPUT_LIMIT as u64 {
        return Err(Error::TooLarge);
    }
    while *offset < length {
        let mut chunk = [0; 8192];
        let wanted = chunk.len().min((length - *offset) as usize);
        match file.read_at(&mut chunk[..wanted], *offset) {
            Ok(0) => break,
            Ok(n) => {
                *offset += n as u64;
                for event in stream.push(&chunk[..n]).map_err(Error::Profile)? {
                    if L::progress(&event) {
                        emit(event);
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(Error::Unavailable),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
