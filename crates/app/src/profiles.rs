//! Local operator discovery, verified selection and explicitly prepared profile
//! operations. Discovery and selection never invoke lifecycle or setup actions.

mod invocation_file;
mod recovery;

pub mod controller;
pub mod join;
pub mod journal;
pub mod lifecycle;
pub mod sandbox;
pub mod selection;
mod service;
pub(crate) use service::Availability;
pub mod setup;
pub mod setup_controller;

use agent_interface_roster::{
    pro,
    profiles::{self, Item, Profile},
};
use std::{
    ffi::OsString,
    io::{Read, Write},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const OUTPUT_LIMIT: usize = 1024 * 1024;
/// What a command exits with when Core's service can't be reached.
const NOT_RUNNING: i32 = 3;
const TIMEOUT: Duration = Duration::from_secs(8);
/// Signing in waits on the website, through Agent Interface Core.
const PRO_TIMEOUT: Duration = Duration::from_secs(30);

/// Fixed diagnostics; command output, credentials and provider prose stay private.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Invalid executable path or profile identifier.
    Invalid,
    /// The executable or its bounded output could not be accessed.
    Unavailable,
    /// A command exited unsuccessfully without an acceptable durable receipt.
    CommandFailed,
    /// Nothing answers for Agent Interface Core on this computer: its service was
    /// never set up, or it is stopped. Core doesn't say which.
    NotRunning,
    /// The read exceeded its deadline.
    TimedOut,
    /// The command output exceeded the discovery limit.
    TooLarge,
    /// The caller no longer wants this observation.
    Cancelled,
    /// The provider record was malformed, unsupported or for another profile.
    Profile(profiles::Error),
}

/// Why a `agent-interface pro` command did not succeed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProFailure {
    /// Agent Interface Core refused it, and said why.
    Refused(pro::Refusal),
    /// Agent Interface Core's service could not be reached: nothing changed.
    Unreachable,
    /// Whether it happened is not known.
    Unknown,
    /// It failed otherwise, as on an Agent Interface Core without `pro`.
    Failed(Error),
}

/// A discovery operation's executable and operator context, captured together.
/// Caller identity is preserved: this never converts an agent context into an
/// operator context or retries a refused command with fewer restrictions.
#[derive(Clone)]
pub struct Client {
    executable: PathBuf,
    directory: PathBuf,
    environment: Vec<(OsString, OsString)>,
    #[cfg(test)]
    test_machine_id: Option<String>,
}

impl Client {
    /// Capture the explicit executable and current environment, using the same
    /// PATH that resolved the provider and the current working directory.
    /// No provider command or profile-data read runs here.
    pub fn new(executable: PathBuf, path_env: OsString) -> Result<Self, Error> {
        if !executable.is_absolute() {
            return Err(Error::Invalid);
        }
        let mut environment: Vec<_> = std::env::vars_os()
            .filter(|(key, _)| key != "PATH")
            .collect();
        environment.push(("PATH".into(), path_env));
        Ok(Self {
            executable,
            directory: std::env::current_dir().map_err(|_| Error::Unavailable)?,
            environment,
            #[cfg(test)]
            test_machine_id: Some("test-machine-default".into()),
        })
    }

    /// Build a client with an explicit isolated environment (never inheriting
    /// host `HOME`, `AGENT_INTERFACE_CORE_DIR`, `XDG_DATA_HOME`, or `TMUX`).
    #[cfg(test)]
    pub(crate) fn for_test(
        executable: PathBuf,
        directory: PathBuf,
        environment: Vec<(OsString, OsString)>,
    ) -> Self {
        Self {
            executable,
            directory,
            environment,
            test_machine_id: Some("test-machine-default".into()),
        }
    }

    /// Override (or disable with `None`) the test-only fallback machine identity
    /// used when no real `service.sock` is listening in unit tests.
    #[cfg(test)]
    pub(crate) fn with_test_machine_id(mut self, id: Option<String>) -> Self {
        self.test_machine_id = id;
        self
    }

    /// The same provider with a new PATH, such as after an agent tool was
    /// installed into a folder that did not exist when this was captured.
    pub fn with_path(&self, path_env: OsString) -> Self {
        let mut environment: Vec<_> = self
            .environment
            .iter()
            .filter(|(key, _)| key != "PATH")
            .cloned()
            .collect();
        environment.push(("PATH".into(), path_env));
        Self {
            environment,
            ..self.clone()
        }
    }

    /// The same provider pinned to an already verified physical Core directory.
    pub(crate) fn with_core_dir(&self, core_dir: &std::path::Path) -> Self {
        let mut environment: Vec<_> = self
            .environment
            .iter()
            .filter(|(key, _)| key != "AGENT_INTERFACE_CORE_DIR")
            .cloned()
            .collect();
        environment.push((
            "AGENT_INTERFACE_CORE_DIR".into(),
            core_dir.as_os_str().to_os_string(),
        ));
        Self {
            environment,
            ..self.clone()
        }
    }

    /// Resolve the physical Agent Interface Core data root and compute its
    /// installation digest bound to Core's persistent `machine.id` from
    /// `GET /api/machine` on `service.sock`. Fails closed on ambiguous/non-plain
    /// paths or when Core's persistent identity cannot be verified.
    pub(crate) fn core_installation(&self) -> Option<(PathBuf, String)> {
        use sha2::{Digest, Sha256};
        use std::os::unix::ffi::OsStrExt;
        let abs = |name: &str| {
            self.environment
                .iter()
                .rev()
                .find(|(key, _)| key == name)
                .map(|(_, value)| PathBuf::from(value))
                .filter(|path| path.is_absolute())
        };
        let core_dir = abs("AGENT_INTERFACE_CORE_DIR")
            .or_else(|| abs("XDG_DATA_HOME").map(|dir| dir.join("agent-interface-core")))
            .or_else(|| abs("HOME").map(|dir| dir.join(".local/share/agent-interface-core")))?;
        let canonical = resolve_core_dir(&core_dir)?;
        let machine_id = match agent_interface_roster::joining::Machine::at(&canonical).machine_id()
        {
            Ok(id) => id,
            #[cfg(test)]
            Err(_) if !canonical.join("service.sock").exists() => self.test_machine_id.clone()?,
            Err(_) => return None,
        };
        let mut digest = Sha256::new();
        digest.update(b"agent-interface-core\0");
        digest.update(canonical.as_os_str().as_bytes());
        digest.update(b"\0");
        digest.update(machine_id.as_bytes());
        let id = digest
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Some((canonical, id))
    }

    /// Stable digest identifying both the physical Core data root and its
    /// persistent `machine.id`, without storing raw paths in checkpoints.
    pub(crate) fn core_installation_id(&self) -> Option<String> {
        self.core_installation().map(|(_, id)| id)
    }

    /// The PATH Core is run with.
    pub(crate) fn path_env(&self) -> String {
        let path = self.environment.iter().rfind(|(key, _)| key == "PATH");
        path.map(|(_, value)| value.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Every invocation uses the executable, effective environment and directory
    /// captured together, including delayed retries and read-only discovery.
    fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .env_clear()
            .envs(self.environment.iter().cloned())
            .current_dir(&self.directory);
        #[cfg(target_os = "macos")]
        agent_interface_native_fs::clear_signal_mask(&mut command);
        command
    }

    /// List metadata only. Nonzero exits are errors, never an empty catalog.
    /// Run off the UI thread; cancellation stops the original child process.
    pub fn list(&self, live: &dyn Fn() -> bool) -> Result<Vec<Item>, Error> {
        let bytes = self.read(&["profiles", "list", "--json"], live, TIMEOUT)?;
        profiles::list(&bytes).map_err(Error::Profile)
    }

    /// Read one atomic record and reject a response for a different profile.
    /// A returned record still needs its authenticated connection handshake.
    pub fn show(&self, profile_id: &str, live: &dyn Fn() -> bool) -> Result<Profile, Error> {
        validate_id(profile_id)?;
        // End option parsing so even an opaque ID beginning with '-' is data.
        let bytes = self.read(
            &["profiles", "show", "--json", "--", profile_id],
            live,
            TIMEOUT,
        )?;
        let profile = Profile::parse(&bytes).map_err(Error::Profile)?;
        if profile.item().profile_id != profile_id {
            return Err(Error::Profile(profiles::Error::BindingMismatch));
        }
        Ok(profile)
    }

    /// Agent Interface Core's Pro status. An Agent Interface Core without the `pro`
    /// commands fails with [`ProFailure::Failed`].
    pub fn pro_status(&self, live: &dyn Fn() -> bool) -> Result<pro::Status, ProFailure> {
        let bytes = self.pro_output(&["status", "--json"], None, live, TIMEOUT)?;
        pro::Status::parse(&bytes).ok_or(ProFailure::Failed(Error::Profile(
            profiles::Error::Unsupported,
        )))
    }

    /// Runs `agent-interface pro ARGUMENTS`, such as `forget --json`, with `input`
    /// on its stdin, and returns its body when it succeeds.
    pub fn pro(
        &self,
        arguments: &[&str],
        input: Option<&[u8]>,
        live: &dyn Fn() -> bool,
    ) -> Result<Vec<u8>, ProFailure> {
        self.pro_output(arguments, input, live, PRO_TIMEOUT)
    }

    fn pro_output(
        &self,
        arguments: &[&str],
        input: Option<&[u8]>,
        live: &dyn Fn() -> bool,
        timeout: Duration,
    ) -> Result<Vec<u8>, ProFailure> {
        let command: Vec<&str> = std::iter::once("pro")
            .chain(arguments.iter().copied())
            .collect();
        let (code, bytes) = self
            .output(&command, input, live, timeout, true)
            .map_err(ProFailure::Failed)?;
        if code == Some(0) {
            return Ok(bytes);
        }
        // Agent Interface Core prints a refusal on stdout and exits 1; it exits 3
        // when its service can't be reached, and 4 when the outcome is unknown.
        if let Some(refusal) = pro::Refusal::parse(&bytes) {
            return Err(ProFailure::Refused(refusal));
        }
        Err(match code {
            Some(NOT_RUNNING) => ProFailure::Unreachable,
            Some(4) => ProFailure::Unknown,
            _ => ProFailure::Failed(Error::CommandFailed),
        })
    }

    fn read(
        &self,
        arguments: &[&str],
        live: &dyn Fn() -> bool,
        timeout: Duration,
    ) -> Result<Vec<u8>, Error> {
        match self.output(arguments, None, live, timeout, false)? {
            (Some(0), bytes) => Ok(bytes),
            _ => Err(Error::CommandFailed),
        }
    }

    /// Runs the command with `input` on its stdin, and returns its exit code
    /// and what it printed on stdout. A non-zero exit is a failure at once
    /// unless `drain`, which reads stdout to its end, for a refusal printed there.
    fn output(
        &self,
        arguments: &[&str],
        input: Option<&[u8]>,
        live: &dyn Fn() -> bool,
        timeout: Duration,
        drain: bool,
    ) -> Result<(Option<i32>, Vec<u8>), Error> {
        self.run(arguments, input, live, Limit::Group(timeout), drain)
    }

    fn run(
        &self,
        arguments: &[&str],
        input: Option<&[u8]>,
        live: &dyn Fn() -> bool,
        limit: Limit,
        drain: bool,
    ) -> Result<(Option<i32>, Vec<u8>), Error> {
        if !live() {
            return Err(Error::Cancelled);
        }
        let mut command = self.command();
        match limit {
            Limit::Group(_) => {
                command.process_group(0);
            }
            Limit::Probe(deadline) if Instant::now() >= deadline => return Err(Error::TimedOut),
            Limit::Probe(_) => {}
        }
        let child = command
            .args(arguments)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Error::Unavailable)?;
        let mut running = Running::new(child, limit);
        // Write stdin nonblocking alongside stdout draining so large input
        // never deadlocks on OS pipe capacity or blocks timeout/cancel, and
        // close stdin immediately once all bytes are written.
        let mut remaining = input.unwrap_or_default();
        let mut stdin = match (input, running.child.stdin.take()) {
            (Some(input), Some(stdin)) if !input.is_empty() => {
                let flags = rustix::fs::fcntl_getfl(&stdin).map_err(|_| Error::Unavailable)?;
                rustix::fs::fcntl_setfl(&stdin, flags | rustix::fs::OFlags::NONBLOCK)
                    .map_err(|_| Error::Unavailable)?;
                Some(stdin)
            }
            (Some(_), Some(_)) => None,
            (Some(_), None) => return Err(Error::Unavailable),
            (None, _) => None,
        };
        let mut output = running.child.stdout.take().ok_or(Error::Unavailable)?;
        let flags = rustix::fs::fcntl_getfl(&output).map_err(|_| Error::Unavailable)?;
        rustix::fs::fcntl_setfl(&output, flags | rustix::fs::OFlags::NONBLOCK)
            .map_err(|_| Error::Unavailable)?;
        let deadline = match limit {
            Limit::Group(timeout) => Instant::now() + timeout,
            Limit::Probe(deadline) => deadline,
        };
        let mut bytes = Vec::new();
        let mut eof = false;
        let mut exited = false;
        let mut code = None;
        loop {
            if !live() {
                return Err(Error::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(Error::TimedOut);
            }
            let mut progressed = false;
            if let Some(writer) = stdin.as_mut() {
                match writer.write(&remaining[..remaining.len().min(4096)]) {
                    Ok(0) => {
                        stdin = None;
                    }
                    Ok(written) => {
                        remaining = &remaining[written..];
                        progressed = true;
                        if remaining.is_empty() {
                            stdin = None;
                        }
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                        ) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {
                        stdin = None;
                    }
                    Err(_) => return Err(Error::Unavailable),
                }
            }
            // Bounded nonblocking batches keep cancellation responsive even if
            // the writer never pauses. The kernel pipe supplies backpressure.
            for _ in 0..16 {
                if eof {
                    break;
                }
                let mut chunk = [0; 4096];
                match output.read(&mut chunk) {
                    Ok(0) => {
                        eof = true;
                        progressed = true;
                        break;
                    }
                    Ok(read) => {
                        if read > OUTPUT_LIMIT - bytes.len() {
                            return Err(Error::TooLarge);
                        }
                        bytes.extend_from_slice(&chunk[..read]);
                        progressed = true;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => return Err(Error::Unavailable),
                }
            }
            if !exited {
                // NOWAIT keeps the leader unreaped until group cleanup, so its
                // PID cannot be recycled into an unrelated process group.
                let status = rustix::process::waitid(
                    rustix::process::WaitId::Pid(running.pid),
                    rustix::process::WaitIdOptions::EXITED
                        | rustix::process::WaitIdOptions::NOHANG
                        | rustix::process::WaitIdOptions::NOWAIT,
                )
                .map_err(|_| Error::Unavailable)?;
                if let Some(status) = status {
                    code = status.exit_status();
                    if code != Some(0) && !drain {
                        return Err(match code {
                            Some(NOT_RUNNING) => Error::NotRunning,
                            _ => Error::CommandFailed,
                        });
                    }
                    exited = true;
                    progressed = true;
                    stdin = None;
                    // A completed wrapper may leave descendants holding stdout.
                    // They belong to this command, never to a provider service.
                    running.terminate_group();
                }
            }
            if exited && eof {
                if !live() {
                    return Err(Error::Cancelled);
                }
                if code == Some(0) && !remaining.is_empty() {
                    return Err(Error::CommandFailed);
                }
                return Ok((code, bytes));
            }
            if !progressed {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

fn validate_id(profile_id: &str) -> Result<(), Error> {
    if profile_id.is_empty()
        || profile_id.len() > OUTPUT_LIMIT
        || !profile_id.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Limit {
    Group(Duration),
    // A workspace probe owns only its direct child. Both invocations
    // share an absolute deadline, including time spent spawning them.
    Probe(Instant),
}

struct Running {
    child: Child,
    limit: Limit,
    pid: rustix::process::Pid,
}
impl Running {
    fn new(child: Child, limit: Limit) -> Self {
        let pid = rustix::process::Pid::from_child(&child);
        Self { child, pid, limit }
    }
    fn terminate_group(&self) {
        if matches!(self.limit, Limit::Group(_)) && !self.pid.is_init() {
            let _ = rustix::process::kill_process_group(self.pid, rustix::process::Signal::KILL);
        }
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        match self.limit {
            Limit::Group(_) => self.terminate_group(),
            Limit::Probe(_) if matches!(self.child.try_wait(), Ok(None)) => {
                let _ = self.child.kill();
            }
            Limit::Probe(_) => {}
        }
        let _ = self.child.wait();
    }
}

/// Drop guard for a direct child invocation whose spawned provider service
/// descendants must survive unknown outcomes.
struct Invocation(Child);

impl Invocation {
    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        self.0.try_wait()
    }
}

impl Drop for Invocation {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// Resolve `path` to its physical location without collapsing `..` before
/// symlink resolution: walk upward only across missing plain `Normal`
/// components, canonicalize the nearest existing ancestor, then append the
/// missing tail. Any ambiguous path (such as `..` in a missing tail) returns `None`.
fn resolve_core_dir(path: &std::path::Path) -> Option<PathBuf> {
    use std::{io, path::Component};
    if !path.is_absolute() {
        return None;
    }
    let mut rest = Vec::new();
    let mut existing = path;
    let resolved = loop {
        match std::fs::canonicalize(existing) {
            Ok(resolved) => break resolved,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match (existing.parent(), existing.components().next_back()) {
                    (Some(parent), Some(Component::Normal(name))) => {
                        rest.push(name);
                        existing = parent;
                    }
                    _ => return None,
                }
            }
            Err(_) => return None,
        }
    };
    Some(
        rest.into_iter()
            .rev()
            .fold(resolved, |acc, name| acc.join(name)),
    )
}

fn controller_key(domain: &str, request_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(domain.as_bytes());
    digest.update(b"\0");
    digest.update(request_id.as_bytes());
    digest.finalize()[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests;
