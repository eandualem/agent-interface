//! Local operator discovery, verified selection and explicitly prepared profile
//! operations. Discovery and selection never invoke lifecycle or setup actions.

mod invocation_file;
mod recovery;

pub mod controller;
pub mod join;
pub mod journal;
pub mod lifecycle;
pub mod selection;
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
        }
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

    /// Stable digest identifying the Agent Interface Core data root targeted
    /// by this captured environment (`AGENT_INTERFACE_CORE_DIR`, else
    /// `XDG_DATA_HOME/agent-interface-core`, else `HOME/.local/share/agent-interface-core`).
    /// Used to bind durable lifecycle recovery records to the original Core
    /// installation without storing raw environment paths in checkpoints.
    pub(crate) fn core_installation_id(&self) -> Option<String> {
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
        let canonical = canonicalize_best_effort(&core_dir);
        let mut digest = Sha256::new();
        digest.update(b"agent-interface-core\0");
        digest.update(canonical.as_os_str().as_bytes());
        Some(
            digest
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        )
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
            Some(3) => ProFailure::Unreachable,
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
        if !live() {
            return Err(Error::Cancelled);
        }
        let child = self
            .command()
            .args(arguments)
            .process_group(0)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Error::Unavailable)?;
        let mut running = Running::new(child);
        // Input is a few bytes, well within the pipe's buffer; closing stdin
        // before reading tells the command it has all of it.
        if let (Some(input), Some(mut stdin)) = (input, running.child.stdin.take()) {
            let _ = stdin.write_all(input);
        }
        let mut output = running.child.stdout.take().ok_or(Error::Unavailable)?;
        let flags = rustix::fs::fcntl_getfl(&output).map_err(|_| Error::Unavailable)?;
        rustix::fs::fcntl_setfl(&output, flags | rustix::fs::OFlags::NONBLOCK)
            .map_err(|_| Error::Unavailable)?;
        let deadline = Instant::now() + timeout;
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
                        break;
                    }
                    Ok(read) => {
                        if read > OUTPUT_LIMIT - bytes.len() {
                            return Err(Error::TooLarge);
                        }
                        bytes.extend_from_slice(&chunk[..read]);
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
                        return Err(Error::CommandFailed);
                    }
                    exited = true;
                    // A completed wrapper may leave descendants holding stdout.
                    // They belong to this command, never to a provider service.
                    running.terminate_group();
                }
            }
            if exited && eof {
                return if live() {
                    Ok((code, bytes))
                } else {
                    Err(Error::Cancelled)
                };
            }
            std::thread::sleep(Duration::from_millis(10));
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

struct Running {
    child: Child,
    pid: rustix::process::Pid,
}
impl Running {
    fn new(child: Child) -> Self {
        let pid = rustix::process::Pid::from_child(&child);
        Self { child, pid }
    }
    fn terminate_group(&self) {
        if !self.pid.is_init() {
            let _ = rustix::process::kill_process_group(self.pid, rustix::process::Signal::KILL);
        }
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        self.terminate_group();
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

fn canonicalize_best_effort(path: &std::path::Path) -> PathBuf {
    use std::path::Component;
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let mut tail = Vec::new();
    let mut cursor = normalized.as_path();
    loop {
        if let Ok(resolved) = std::fs::canonicalize(cursor) {
            let mut full = resolved;
            for part in tail.into_iter().rev() {
                full.push(part);
            }
            return full;
        }
        let Some(name) = cursor.file_name() else {
            return normalized;
        };
        tail.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            return normalized;
        };
        cursor = parent;
    }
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
