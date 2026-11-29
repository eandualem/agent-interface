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

/// A version-1 checkpoint, as earlier builds saved it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckpointV1 {
    checkpoint_version: u32,
    request: String,
    observation: Option<ObservationV1>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ObservationV1 {
    schema_version: u32,
    request_id: String,
    action: String,
    profile_id: Option<String>,
    installation_id: Option<String>,
    lifecycle_id: Option<String>,
    status: String,
    error: Option<FailureV1>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FailureV1 {
    code: String,
    message: String,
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

    /// Read a version-1 checkpoint as the request it saved, so an unconfirmed
    /// create can be sent again under its original request ID. Its request
    /// must be exactly what the earlier build encoded. A pending observation
    /// leaves the request unconfirmed; a result is kept only in a shape the
    /// current version can hold, and anything else is `Invalid`.
    fn restore_v1(bytes: &[u8]) -> Result<Self, Error> {
        let checkpoint: CheckpointV1 = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        let request = checkpoint.request.as_bytes();
        let body: Value = serde_json::from_slice(request).map_err(|_| Error::Invalid)?;
        let field = |name: &str| body.get(name).and_then(Value::as_str).ok_or(Error::Invalid);
        let (id, name, baseline) = (
            field("request_id")?,
            field("display_name")?,
            field("baseline_version")?,
        );
        let copy = match body.get("git_identity").map(Value::as_str) {
            None => false,
            Some(Some("copy")) => true,
            Some(_) => return Err(Error::Invalid),
        };
        let mut original = json!({
            "schema_version":1,"request_id":id,"action":"create",
            "display_name":name,"baseline_version":baseline,
        });
        if copy {
            original["git_identity"] = json!("copy");
        }
        if checkpoint.checkpoint_version != 1
            || !super::valid_id(baseline)
            || serde_json::to_vec(&original).map_err(|_| Error::Invalid)? != request
        {
            return Err(Error::Invalid);
        }
        let mut prepared = if copy {
            Self::create_copying_git_identity(id, name)?
        } else {
            Self::create(id, name)?
        };
        let Some(observation) = checkpoint.observation else {
            return Ok(prepared);
        };
        if observation.schema_version != 1
            || observation.request_id != id
            || observation.action != Action::Create.name()
            || observation
                .error
                .as_ref()
                .is_some_and(|error| error.message != "Operation failed.")
        {
            return Err(Error::Invalid);
        }
        let identity = match (
            observation.profile_id,
            observation.installation_id,
            observation.lifecycle_id,
        ) {
            (None, None, None) => None,
            (Some(profile_id), Some(installation_id), Some(lifecycle_id))
                if [&profile_id, &installation_id, &lifecycle_id]
                    .iter()
                    .all(|id| super::valid_id(id)) =>
            {
                Some(Identity {
                    profile_id,
                    installation_id,
                    lifecycle_id,
                })
            }
            _ => return Err(Error::Invalid),
        };
        let error_code = observation.error.map(|error| error.code);
        let status = match (observation.status.as_str(), &identity, &error_code) {
            ("pending", _, None) => return Ok(prepared),
            ("succeeded", Some(_), None) => Status::Succeeded,
            ("failed", None, Some(code)) if super::valid_id(code) && code.len() <= 128 => {
                Status::Failed
            }
            _ => return Err(Error::Invalid),
        };
        prepared.record(Receipt {
            request_id: prepared.request_id.clone(),
            action: prepared.action,
            identity,
            status,
            error_code,
        })?;
        Ok(prepared)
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
