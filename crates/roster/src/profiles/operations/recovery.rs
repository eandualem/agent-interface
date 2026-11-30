//! Private consumer checkpoints, distinct from provider wire contracts.

use super::{Action, Error, Identity, Prepared, Receipt, Status};
use serde::Deserialize;
use serde_json::{Value, json};

const CHECKPOINT_LIMIT: usize = 4 * crate::RESPONSE_LIMIT;

/// The checkpoint's own version. Version 1, saved by earlier builds, is
/// still read; a record saved under any other version is `Invalid`, and is
/// forgotten rather than replayed.
const VERSION: u32 = 2;

#[derive(Deserialize)]
struct Versioned {
    checkpoint_version: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    checkpoint_version: u32,
    request: String,
    observation: Option<Observation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    identity: Option<CreatedProfile>,
    status: Status,
    error_code: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreatedProfile {
    profile_id: String,
    machine_id: String,
}

impl Prepared {
    /// Encode exact request bytes and the retained result, if any. The caller
    /// must durably save it before submission and after an observation.
    pub fn checkpoint(&self) -> Result<Vec<u8>, Error> {
        let observation = self.terminal.as_ref().map(|receipt| {
            json!({
                "identity": receipt.identity.as_ref().map(|identity| json!({
                    "profile_id": identity.profile_id,
                    "machine_id": identity.installation_id,
                })),
                "status": match receipt.status {
                    Status::Succeeded => "succeeded",
                    Status::Failed => "failed",
                },
                "error_code": receipt.error_code,
            })
        });
        let request = std::str::from_utf8(&self.body).map_err(|_| Error::Invalid)?;
        let bytes = serde_json::to_vec(
            &json!({"checkpoint_version":VERSION,"request":request,"observation":observation}),
        )
        .map_err(|_| Error::Invalid)?;
        if bytes.len() > CHECKPOINT_LIMIT {
            return Err(Error::Invalid);
        }
        Ok(bytes)
    }

    /// Validate a private checkpoint without discovery, ID allocation or I/O.
    /// Restored expectations are not authenticated content authority. Before
    /// executing, the caller must separately verify the original operator
    /// context; restoring cannot authorize replay in a new context.
    pub fn restore(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > CHECKPOINT_LIMIT
            || !bytes
                .iter()
                .find(|b| !b.is_ascii_whitespace())
                .is_some_and(|b| *b == b'{')
        {
            return Err(Error::Invalid);
        }
        let versioned: Versioned = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        if versioned.checkpoint_version == 1 {
            return Self::restore_v1(bytes);
        }
        let checkpoint: Checkpoint = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        if checkpoint.checkpoint_version != VERSION {
            return Err(Error::Invalid);
        }
        let mut prepared = Self::restore_request(checkpoint.request.as_bytes())?;
        if let Some(observation) = checkpoint.observation {
            let valid = match (&observation.identity, &observation.error_code) {
                (Some(identity), None) => {
                    observation.status == Status::Succeeded
                        && super::valid_id(&identity.profile_id)
                        && super::valid_id(&identity.machine_id)
                }
                (None, Some(code)) => {
                    observation.status == Status::Failed
                        && super::valid_id(code)
                        && code.len() <= 128
                }
                _ => false,
            };
            if !valid {
                return Err(Error::Invalid);
            }
            prepared.record(Receipt {
                request_id: prepared.request_id.clone(),
                action: prepared.action,
                identity: observation.identity.map(|profile| Identity {
                    profile_id: profile.profile_id,
                    installation_id: profile.machine_id.clone(),
                    lifecycle_id: profile.machine_id,
                }),
                status: observation.status,
                error_code: observation.error_code,
            })?;
        }
        if prepared.checkpoint()? != bytes {
            return Err(Error::Invalid);
        }
        Ok(prepared)
    }

    /// Read a version-1 checkpoint as the request it saved, so a create left
    /// unconfirmed can be sent again under its original request ID. A result
    /// is kept only in a shape this version holds: a success with one machine
    /// ID, or a failure that made nothing. A pending observation came from a
    /// service this app no longer uses, so it is `Invalid`, as is anything the
    /// earlier build could not have written byte for byte.
    fn restore_v1(bytes: &[u8]) -> Result<Self, Error> {
        let checkpoint: Value = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        let request = checkpoint
            .get("request")
            .and_then(Value::as_str)
            .ok_or(Error::Invalid)?;
        let body: Value = serde_json::from_slice(request.as_bytes()).map_err(|_| Error::Invalid)?;
        let field = |name: &str| body.get(name).and_then(Value::as_str).ok_or(Error::Invalid);
        let (id, name, baseline) = (
            field("request_id")?,
            field("display_name")?,
            field("baseline_version")?,
        );
        // The earlier app always asked for `core-v1`, which `profiles create`
        // still makes, and refused a request over the response limit.
        if baseline != "core-v1" || request.len() > crate::RESPONSE_LIMIT {
            return Err(Error::Invalid);
        }
        let mut prepared = match body.get("git_identity").map(Value::as_str) {
            None => Self::create(id, name)?,
            Some(Some("copy")) => Self::create_copying_git_identity(id, name)?,
            Some(_) => return Err(Error::Invalid),
        };
        let observation = checkpoint.get("observation").ok_or(Error::Invalid)?;
        if !observation.is_null() {
            let text = |name: &str| observation.get(name).and_then(Value::as_str);
            let code = observation.pointer("/error/code").and_then(Value::as_str);
            match (
                text("status"),
                text("profile_id"),
                text("installation_id"),
                text("lifecycle_id"),
                code,
            ) {
                (Some("succeeded"), Some(profile), Some(machine), Some(lifecycle), None)
                    if machine == lifecycle
                        && super::valid_id(profile)
                        && super::valid_id(machine) =>
                {
                    prepared.record(Receipt {
                        request_id: prepared.request_id.clone(),
                        action: prepared.action,
                        identity: Some(Identity {
                            profile_id: profile.into(),
                            installation_id: machine.into(),
                            lifecycle_id: machine.into(),
                        }),
                        status: Status::Succeeded,
                        error_code: None,
                    })?;
                }
                (Some("failed"), None, None, None, Some(code)) => {
                    prepared.observe_refused(code)?;
                }
                _ => return Err(Error::Invalid),
            }
        }
        if prepared.checkpoint_v1(baseline)? != bytes {
            return Err(Error::Invalid);
        }
        Ok(prepared)
    }

    /// Encode as the earlier build did, to compare with what it saved. That
    /// build wrote keys in insertion order, so this needs `serde_json`'s
    /// `preserve_order`, which the roster's manifest turns on.
    fn checkpoint_v1(&self, baseline: &str) -> Result<Vec<u8>, Error> {
        let mut request = json!({
            "schema_version":1,"request_id":self.request_id,"action":"create",
            "display_name":self.display_name(),"baseline_version":baseline,
        });
        if self.copies_git_identity() {
            request["git_identity"] = json!("copy");
        }
        let observation = self.terminal.as_ref().map(|receipt| {
            let identity = receipt.identity.as_ref();
            json!({"schema_version":1,"request_id":self.request_id,"action":"create",
                "profile_id":identity.map(|i| &i.profile_id),
                "installation_id":identity.map(|i| &i.installation_id),
                "lifecycle_id":identity.map(|i| &i.lifecycle_id),
                "status":match receipt.status {
                    Status::Succeeded => "succeeded",
                    Status::Failed => "failed",
                },
                "error":receipt.error_code.as_ref()
                    .map(|code| json!({"code":code,"message":"Operation failed."}))})
        });
        let request = serde_json::to_string(&request).map_err(|_| Error::Invalid)?;
        serde_json::to_vec(
            &json!({"checkpoint_version":1,"request":request,"observation":observation}),
        )
        .map_err(|_| Error::Invalid)
    }

    fn restore_request(bytes: &[u8]) -> Result<Self, Error> {
        let body: Value = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        let field = |name: &str| body.get(name).and_then(Value::as_str).ok_or(Error::Invalid);
        let id = field("request_id")?;
        if field("action")? != Action::Create.name() {
            return Err(Error::Invalid);
        }
        let name = field("display_name")?;
        let prepared = match body.get("git_identity").map(Value::as_str) {
            None => Self::create(id, name)?,
            Some(Some("copy")) => Self::create_copying_git_identity(id, name)?,
            Some(_) => return Err(Error::Invalid),
        };
        // Only bytes produced by the original preparation API are accepted.
        // This also rejects duplicate keys, extra fields and altered encoding;
        // recovery never silently normalizes an original request for replay.
        if prepared.bytes() != bytes {
            return Err(Error::Invalid);
        }
        Ok(prepared)
    }
}

#[cfg(test)]
mod tests;
