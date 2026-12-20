//! Local control-plane execution retained by the original request and caller.
//! A timeout is an unknown outcome, never permission to allocate another ID.

use super::{Client, Error, Invocation, OUTPUT_LIMIT};
use agent_interface_roster::{
    pro,
    profiles::{
        self,
        operations::{Prepared, Receipt},
    },
};
use std::{
    ffi::OsString,
    os::unix::fs::FileExt,
    process::{ExitStatus, Stdio},
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(60);
/// How long a create may take before its outcome is unknown.
const CREATE_TIMEOUT: Duration = Duration::from_secs(90);

/// One operation owns both its exact request and captured executable/environment.
/// Keep it after errors: only asking again under the same ID can resolve
/// uncertainty. No receipt is an authenticated content connection.
pub struct Operation {
    client: Option<Client>,
    prepared: Prepared,
}

impl Operation {
    /// Capture the caller context with an already prepared immutable request.
    /// This does not run a command or change a service.
    pub fn new(client: &Client, prepared: Prepared) -> Self {
        Self {
            client: Some(client.clone()),
            prepared,
        }
    }

    /// Encode private request state. Store durably before submission; no
    /// environment values are included.
    pub fn checkpoint(&self) -> Result<Vec<u8>, Error> {
        super::recovery::checkpoint(
            super::recovery::Kind::Lifecycle,
            &self.prepared.checkpoint().map_err(Error::Profile)?,
        )
    }

    /// Restore under the current caller, however the app was launched this time.
    #[cfg(test)]
    pub fn restore(client: &Client, bytes: &[u8]) -> Result<Self, Error> {
        Self::restore_for_history(Some(client), bytes)
    }

    pub(super) fn restore_for_history(
        client: Option<&Client>,
        bytes: &[u8],
    ) -> Result<Self, Error> {
        let state = super::recovery::restore_checkpoint(super::recovery::Kind::Lifecycle, bytes)?;
        let prepared = Prepared::restore(&state).map_err(Error::Profile)?;
        Ok(Self {
            client: client.cloned(),
            prepared,
        })
    }

    pub(super) fn bind_client(&mut self, client: Client) {
        self.client = Some(client);
    }

    /// The name the owner entered in this create request.
    pub fn display_name(&self) -> Option<String> {
        self.prepared.display_name()
    }

    /// Original durable ID, unchanged across submissions and unknown outcomes.
    pub fn request_id(&self) -> &str {
        self.prepared.request_id()
    }

    /// Test access to the original exact request bytes.
    #[cfg(test)]
    pub(crate) fn request_bytes(&self) -> &[u8] {
        self.prepared.bytes()
    }

    /// A previously validated terminal result, retained through private recovery.
    pub fn terminal(&self) -> Option<&Receipt> {
        self.prepared.terminal()
    }

    /// The new profile's identity once made, never content connection authority.
    pub fn identity(&self) -> Option<&profiles::Identity> {
        self.prepared.identity()
    }

    /// Submit the exact original request off the UI thread. Cancellation
    /// only stops waiting for this invocation; it does not claim that the
    /// service undid anything.
    pub fn apply(&mut self, live: &dyn Fn() -> bool) -> Result<Receipt, Error> {
        self.submit(live, CREATE_TIMEOUT, false)
    }

    /// Send the exact original request again after an unknown outcome. Only
    /// the profile the service made settles it, or a refusal, which the
    /// service gives only when nothing was made.
    pub fn retry(&mut self, live: &dyn Fn() -> bool) -> Result<Receipt, Error> {
        self.submit(live, CREATE_TIMEOUT, true)
    }

    /// Make the profile with the Rust service under this request's own ID.
    /// It serves the profile at once, so there is nothing to start after.
    /// A `repeat` follows an unknown outcome, so only what it shows of the
    /// first send settles it.
    fn submit(
        &mut self,
        live: &dyn Fn() -> bool,
        timeout: Duration,
        repeat: bool,
    ) -> Result<Receipt, Error> {
        if !live() {
            return Err(Error::Cancelled);
        }
        let name = self
            .prepared
            .display_name()
            .ok_or(Error::Profile(profiles::Error::Invalid))?;
        let mut args: Vec<OsString> = vec![
            "profiles".into(),
            "create".into(),
            "--starter".into(),
            "core-v1".into(),
            "--request-id".into(),
            self.request_id().into(),
        ];
        // The folder its work lives in, which a machine's second profile needs.
        if let Some(root) = self.prepared.root() {
            args.extend(["--root".into(), root.into()]);
        }
        args.extend([
            "--json".into(),
            // A name beginning with '-' is still the name.
            "--".into(),
            name.as_str().into(),
        ]);
        let (status, bytes) = self.run(&args, live, timeout)?;
        // On a first send, 1 is a refusal and 3 a service it could not reach:
        // nothing was made. 2 is a request it could not read, refused before
        // sending, then and on any repeat. A repeat can be refused although
        // the first send made the profile, such as when its ID is too old to
        // accept, so it is settled only when no profile has the name. Any
        // other failure, 4 included, leaves the outcome unknown, and asking
        // again under the same ID reads it.
        let refused = match status.code() {
            Some(0) => {
                let profile = profiles::Profile::parse(&bytes).map_err(Error::Profile)?;
                return self
                    .prepared
                    .observe_created(&profile)
                    .map_err(Error::Profile);
            }
            // Agent Interface Core refuses a second profile without Pro.
            Some(1) if !repeat || self.unnamed(&name, live)? => {
                if pro::Refusal::parse(&bytes).is_some_and(|r| r.pro_required().is_some()) {
                    "pro_required"
                } else {
                    root_refusal(&bytes).unwrap_or("refused")
                }
            }
            Some(2) => "refused",
            Some(3) if !repeat => "unreachable",
            _ => return Err(Error::CommandFailed),
        };
        self.prepared
            .observe_refused(refused)
            .map_err(Error::Profile)
    }

    /// Whether the machine lists no profile named `name`, so a refused repeat
    /// made none. The service's own entries are read: one without a name, or
    /// in a state this app does not know, may be the one made, and so may a
    /// list that fails or cannot be read.
    fn unnamed(&self, name: &str, live: &dyn Fn() -> bool) -> Result<bool, Error> {
        use serde_json::Value;
        let bytes = match self.client.as_ref().ok_or(Error::Unavailable)?.read(
            &["profiles", "list", "--json"],
            live,
            TIMEOUT,
        ) {
            Ok(bytes) => bytes,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(_) => return Ok(false),
        };
        let listed: Option<Value> = serde_json::from_slice(&bytes).ok();
        let Some(entries) = listed.as_ref().and_then(|list| list["profiles"].as_array()) else {
            return Ok(false);
        };
        Ok(entries.iter().all(|entry| {
            matches!(
                entry["state"].as_str(),
                Some("serving" | "failed" | "inactive")
            ) && entry["display_name"]
                .as_str()
                .is_some_and(|listed| listed != name)
        }))
    }

    fn run(
        &self,
        args: &[OsString],
        live: &dyn Fn() -> bool,
        timeout: Duration,
    ) -> Result<(ExitStatus, Vec<u8>), Error> {
        if !live() {
            return Err(Error::Cancelled);
        }
        // A service may inherit this descriptor. A regular anonymous file stays
        // writable after the app closes its copy, unlike a pipe (SIGPIPE/EPIPE).
        // The provider remains responsible for its service logging destination.
        let output = super::invocation_file::InvocationFile::new(&[])?.into_file();
        let child = self
            .client
            .as_ref()
            .ok_or(Error::Unavailable)?
            .command()
            .args(args)
            .stdin(Stdio::null())
            .stdout(output.try_clone().map_err(|_| Error::Unavailable)?)
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Error::Unavailable)?;
        let mut running = Invocation(child);
        #[cfg(test)]
        if let Some(after_spawn) = AFTER_SPAWN.with_borrow_mut(Option::take) {
            after_spawn();
        }
        let deadline = Instant::now() + timeout;
        let mut bytes = Vec::new();
        loop {
            if !live() {
                return Err(Error::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(Error::TimedOut);
            }
            drain(&output, &mut bytes)?;
            if let Some(status) = running.try_wait().map_err(|_| Error::Unavailable)? {
                // The provider may start a long-lived service inheriting stdout.
                // Drain available bytes but do not wait for descendants or kill
                // their process group. The direct command owns this receipt.
                drain(&output, &mut bytes)?;
                return if live() {
                    Ok((status, bytes))
                } else {
                    Err(Error::Cancelled)
                };
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn drain(output: &std::fs::File, bytes: &mut Vec<u8>) -> Result<(), Error> {
    let length = output.metadata().map_err(|_| Error::Unavailable)?.len();
    if length > OUTPUT_LIMIT as u64 {
        return Err(Error::TooLarge);
    }
    // Read only the observed bounded length, using a private offset so reads
    // never move the shared descriptor's write position in the child.
    while (bytes.len() as u64) < length {
        let mut chunk = [0; 4096];
        let wanted = chunk.len().min(length as usize - bytes.len());
        match output.read_at(&mut chunk[..wanted], bytes.len() as u64) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                if n > OUTPUT_LIMIT - bytes.len() {
                    return Err(Error::TooLarge);
                }
                bytes.extend_from_slice(&chunk[..n]);
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Err(Error::Unavailable),
        }
    }
    Ok(())
}

/// The category of a create Core refused over a workspace root, from its
/// `{"detail": {...}}` body: [`ROOT_REQUIRED`] when the new profile needs one,
/// [`OTHER_ROOT_REQUIRED`] when a profile already on the machine has none,
/// and Core's own code for a root it can't take.
fn root_refusal(bytes: &[u8]) -> Option<&'static str> {
    let body: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let detail = &body["detail"];
    match detail["code"].as_str()? {
        "dedicated_root_required" if detail["profile"].is_null() => Some(ROOT_REQUIRED),
        "dedicated_root_required" => Some(OTHER_ROOT_REQUIRED),
        "workspace_root_invalid" => Some(ROOT_INVALID),
        "core_internal_path" => Some(ROOT_INTERNAL),
        _ => None,
    }
}

/// A receipt's category: the new profile needs a workspace root.
pub const ROOT_REQUIRED: &str = "dedicated_root_required";
/// A receipt's category: a profile already on the machine has no workspace
/// root, which each needs before the machine takes another.
pub const OTHER_ROOT_REQUIRED: &str = "profile_root_required";
/// A receipt's category: the root sent can't be used.
pub const ROOT_INVALID: &str = "workspace_root_invalid";
/// A receipt's category: the root sent is inside Core's own storage.
pub const ROOT_INTERNAL: &str = "core_internal_path";

#[cfg(test)]
thread_local! {
    /// Lets lifecycle tests wait for a stub script to start before the run deadline begins.
    static AFTER_SPAWN: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
mod tests;
