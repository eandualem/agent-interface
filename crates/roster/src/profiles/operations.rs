//! An immutable request to create a profile, and what became of it. This
//! module invokes no command. First-agent setup uses a separate versioned
//! contract.

use super::{Error, Identity, Profile, valid_id};

mod recovery;

use serde::Deserialize;
use serde_json::json;

/// Maximum bytes in a consumer-generated request ID, which `profiles create`
/// takes as one command argument.
const REQUEST_ID_LIMIT: usize = 1024;

/// Check that trimmed `path` fits this OS's UTF-8 path limit, leaving one byte
/// for the terminating NUL (`PATH_MAX`: 1024 on macOS, 4096 on Linux). Unknown
/// OSes return `Ok(())` without guessing.
pub fn check_local_path_length(path: &str) -> Result<(), usize> {
    let limit = if cfg!(target_os = "macos") {
        1023
    } else if cfg!(target_os = "linux") {
        4095
    } else {
        return Ok(());
    };
    if path.trim().len() > limit {
        Err(limit)
    } else {
        Ok(())
    }
}

/// The result of one original request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The service made the profile.
    Succeeded,
    /// The service made nothing; this grants no content authority.
    Failed,
}

/// A validated observation of one prepared request; it grants no content access.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    /// The original idempotency key.
    pub request_id: String,
    /// The new profile's identity; absent when nothing was made.
    pub identity: Option<Identity>,
    /// The terminal result.
    pub status: Status,
    /// A bounded failure category; raw provider messages are not retained.
    pub error_code: Option<String>,
}

/// Original request bytes and progress. Selection changes cannot rewrite them.
/// The first result is pinned and cannot change. Keep this value across
/// uncertain delivery and ask again under its original request ID.
pub struct Prepared {
    request_id: String,
    body: Vec<u8>,
    identity: Option<Identity>,
    terminal: Option<Receipt>,
}

impl Prepared {
    /// Capture a new-profile request without allocating identities or copying
    /// any existing profile's paths, environment, credentials or mutable data.
    pub fn create(request_id: &str, display_name: &str) -> Result<Self, Error> {
        Self::create_request(request_id, display_name, false)
    }

    /// As [`Self::create`], and records that the new profile is to get this
    /// computer's Git user.name and user.email, which the app sets in it once
    /// it is made; nothing else of theirs.
    pub fn create_copying_git_identity(
        request_id: &str,
        display_name: &str,
    ) -> Result<Self, Error> {
        Self::create_request(request_id, display_name, true)
    }

    fn create_request(
        request_id: &str,
        display_name: &str,
        copy_git_identity: bool,
    ) -> Result<Self, Error> {
        if !valid_id(request_id)
            || display_name.trim().is_empty()
            || display_name.chars().any(char::is_control)
        {
            return Err(Error::Invalid);
        }
        let mut body = json!({
            "request_id":request_id,"action":"create","display_name":display_name,
        });
        // Omitted means none, so a request without the choice keeps its bytes.
        if copy_git_identity {
            body["git_identity"] = json!("copy");
        }
        Self::prepare(request_id, body)
    }

    /// The same request with `root`, the folder the new profile's work lives
    /// in on this machine, which Core requires of every profile on a machine
    /// that serves more than one. Core judges the folder itself.
    pub fn with_root(self, root: &str) -> Result<Self, Error> {
        let root = root.trim();
        if root.is_empty()
            || check_local_path_length(root).is_err()
            || root.chars().any(char::is_control)
        {
            return Err(Error::Invalid);
        }
        let mut body: serde_json::Value =
            serde_json::from_slice(&self.body).map_err(|_| Error::Invalid)?;
        body["root"] = json!(root);
        Self::prepare(&self.request_id, body)
    }

    /// The new profile's workspace root, which `profiles create` takes as
    /// `--root`; none when the request names none.
    pub fn root(&self) -> Option<String> {
        let body: serde_json::Value = serde_json::from_slice(&self.body).ok()?;
        body.get("root")?.as_str().map(str::to_owned)
    }

    fn prepare(request_id: &str, body: serde_json::Value) -> Result<Self, Error> {
        if request_id.len() > REQUEST_ID_LIMIT {
            return Err(Error::Invalid);
        }
        let body = serde_json::to_vec(&body).map_err(|_| Error::Invalid)?;
        if body.len() > crate::RESPONSE_LIMIT {
            return Err(Error::Invalid);
        }
        Ok(Self {
            request_id: request_id.into(),
            body,
            identity: None,
            terminal: None,
        })
    }

    /// The exact request body to retain for submission or an explicit retry.
    pub fn bytes(&self) -> &[u8] {
        &self.body
    }
    /// The original idempotency key; a timeout must not allocate a new one.
    pub fn request_id(&self) -> &str {
        &self.request_id
    }
    /// The validated terminal observation, if any; restored checkpoints retain it.
    pub fn terminal(&self) -> Option<&Receipt> {
        self.terminal.as_ref()
    }

    /// The new profile's identity once made, never a verified connection.
    pub fn identity(&self) -> Option<&Identity> {
        self.identity.as_ref()
    }

    /// The new profile's name, which `profiles create` takes as an argument.
    pub fn display_name(&self) -> Option<String> {
        let body: serde_json::Value = serde_json::from_slice(&self.body).ok()?;
        body.get("display_name")?.as_str().map(str::to_owned)
    }

    /// Record the Rust service's answer to this create request: the entry of
    /// the profile it made, which it serves at once.
    pub fn observe_created(&mut self, profile: &Profile) -> Result<Receipt, Error> {
        self.record(Receipt {
            request_id: self.request_id.clone(),
            identity: Some(profile.expected_identity()?),
            status: Status::Succeeded,
            error_code: None,
        })
    }

    /// Record that the Rust service refused this create request, or could not
    /// be reached, so it made nothing; `code` names which.
    pub fn observe_refused(&mut self, code: &str) -> Result<Receipt, Error> {
        if !valid_id(code) || code.len() > 128 {
            return Err(Error::Invalid);
        }
        self.record(Receipt {
            request_id: self.request_id.clone(),
            identity: None,
            status: Status::Failed,
            error_code: Some(code.to_owned()),
        })
    }

    /// Keep a validated observation: the first result cannot change.
    fn record(&mut self, receipt: Receipt) -> Result<Receipt, Error> {
        if self
            .identity
            .as_ref()
            .is_some_and(|expected| Some(expected) != receipt.identity.as_ref())
        {
            return Err(Error::BindingMismatch);
        }
        if self
            .terminal
            .as_ref()
            .is_some_and(|previous| previous != &receipt)
        {
            return Err(Error::Invalid);
        }
        self.identity = receipt.identity.clone();
        self.terminal = Some(receipt.clone());
        Ok(receipt)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn serving_profile(profile_id: &str) -> Profile {
        let entry = json!({
            "state": "serving",
            "protocol_version": 2,
            "core_version": "0.3.0",
            "profile_id": profile_id,
            "display_name": "Work",
            "instance_id": "0190c3a2c1107a3b8c9d0e1f2a3b4c5d",
            "machine": {"id": "5f2c9e0d1b7a4e38", "name": "laptop"},
            "home": true,
            "socket": "/run/profile/api.sock",
            "tmux_socket": "/run/profile/tmux.sock",
            "credential_reference": {"type": "socket"}
        });
        Profile::parse(&serde_json::to_vec(&entry).unwrap()).unwrap()
    }

    #[test]
    fn prepared_create_validates_inputs_pins_first_terminal_receipt_and_rejects_conflicts() {
        assert!(Prepared::create("", "Work").is_err());
        assert!(Prepared::create("req-1", "   ").is_err());
        assert!(Prepared::create("req-1", "Bad\nName").is_err());

        let plain = Prepared::create("req-1", "Work").unwrap();
        let plain_json: serde_json::Value = serde_json::from_slice(plain.bytes()).unwrap();
        assert_eq!(plain_json["display_name"], "Work");
        assert!(plain_json.get("git_identity").is_none());

        let mut with_git = Prepared::create_copying_git_identity("req-2", "Team").unwrap();
        let git_json: serde_json::Value = serde_json::from_slice(with_git.bytes()).unwrap();
        assert_eq!(git_json["git_identity"], "copy");

        // observe_created pins the identity and terminal receipt; identical repeat is idempotent,
        // while a different profile identity or a later refusal is rejected.
        let p1 = serving_profile("0a1b2c3d4e5f");
        let p2 = serving_profile("1a2b3c4d5e6f");
        let expected_p1 = p1.expected_identity().unwrap();
        let first = with_git.observe_created(&p1).unwrap();
        assert_eq!(first.status, Status::Succeeded);
        assert_eq!(first.identity.as_ref(), Some(&expected_p1));
        assert_eq!(with_git.identity(), Some(&expected_p1));
        assert_eq!(with_git.observe_created(&p1).unwrap(), first);
        assert_eq!(
            with_git.observe_created(&p2).unwrap_err(),
            Error::BindingMismatch
        );
        assert_eq!(
            with_git.observe_refused("conflict").unwrap_err(),
            Error::BindingMismatch
        );

        // observe_refused rejects invalid codes and pins the failure receipt.
        let mut refused = Prepared::create("req-3", "Lab").unwrap();
        assert_eq!(refused.observe_refused("").unwrap_err(), Error::Invalid);
        let r = refused.observe_refused("quota_exceeded").unwrap();
        assert_eq!(r.status, Status::Failed);
        assert_eq!(r.error_code.as_deref(), Some("quota_exceeded"));
        assert_eq!(refused.observe_refused("quota_exceeded").unwrap(), r);
        assert_eq!(
            refused.observe_refused("different_error").unwrap_err(),
            Error::Invalid
        );
        assert_eq!(refused.observe_created(&p1).unwrap_err(), Error::Invalid);
    }
}
