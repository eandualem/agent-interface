//! Private setup request storage; this is not a provider result or authority.

use super::{Action, Agent, CANCEL_LIMIT, Error, Prepared, REQUEST_LIMIT, SCHEMA_VERSION};
use serde::Deserialize;
use serde_json::json;

const CHECKPOINT_LIMIT: usize = 4 * REQUEST_LIMIT + 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Checkpoint {
    checkpoint_version: u32,
    first: String,
    cancel: String,
}
#[derive(Deserialize)]
struct RequestHeader {
    schema_version: u32,
    request_id: String,
    action: Action,
    profile_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    schema_version: u32,
    request_id: String,
    action: Action,
    profile_id: String,
    agent: Agent,
    start_greeting: bool,
}

impl Prepared {
    /// Encode both immutable request bodies for private durable storage. Briefs
    /// and choices may be sensitive. This records no execution or readiness.
    pub fn checkpoint(&self) -> Result<Vec<u8>, Error> {
        let first = std::str::from_utf8(&self.first).map_err(|_| Error::Invalid)?;
        let cancel = std::str::from_utf8(&self.cancel).map_err(|_| Error::Invalid)?;
        let bytes =
            serde_json::to_vec(&json!({"checkpoint_version":1,"first":first,"cancel":cancel}))
                .map_err(|_| Error::Invalid)?;
        if bytes.len() > CHECKPOINT_LIMIT {
            return Err(Error::Invalid);
        }
        Ok(bytes)
    }

    /// Return the request ID if `bytes` is a well-formed format-1 first-agent
    /// checkpoint written under an earlier setup schema version.
    pub fn earlier_schema_request_id(bytes: &[u8]) -> Option<String> {
        if bytes.len() > CHECKPOINT_LIMIT || bytes.first() != Some(&b'{') {
            return None;
        }
        let checkpoint: Checkpoint = serde_json::from_slice(bytes).ok()?;
        if checkpoint.checkpoint_version != 1
            || checkpoint.first.len() > REQUEST_LIMIT
            || checkpoint.cancel.len() > CANCEL_LIMIT
        {
            return None;
        }
        if serde_json::to_vec(&json!({
            "checkpoint_version": 1,
            "first": &checkpoint.first,
            "cancel": &checkpoint.cancel,
        }))
        .ok()?
            != bytes
        {
            return None;
        }
        let first: RequestHeader = serde_json::from_str(&checkpoint.first).ok()?;
        let cancel: RequestHeader = serde_json::from_str(&checkpoint.cancel).ok()?;
        if first.action != Action::FirstAgent
            || cancel.action != Action::CancelFirstAgent
            || !(1..SCHEMA_VERSION).contains(&first.schema_version)
            || cancel.schema_version != first.schema_version
            || !super::request_id_form(&first.request_id)
            || !crate::is_lower_hex(&first.profile_id, 12)
            || first.request_id != cancel.request_id
            || first.profile_id != cancel.profile_id
        {
            return None;
        }
        let mut first_obj: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&checkpoint.first).ok()?;
        let cancel_obj: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&checkpoint.cancel).ok()?;
        *first_obj.get_mut("action")? = json!("cancel_first_agent");
        if first_obj != cancel_obj {
            return None;
        }
        Some(first.request_id)
    }

    /// Restore exact original setup/cancellation choices without discovery,
    /// new IDs or I/O. The caller must separately validate the original operator context before execution.
    /// This does not restore an interrupted stream, establish readiness or
    /// claim that cancellation succeeded.
    pub fn restore(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > CHECKPOINT_LIMIT || bytes.first() != Some(&b'{') {
            return Err(Error::Invalid);
        }
        let checkpoint: Checkpoint = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        if checkpoint.checkpoint_version != 1 {
            return Err(Error::Invalid);
        }
        if checkpoint.first.len() > REQUEST_LIMIT || checkpoint.cancel.len() > CANCEL_LIMIT {
            return Err(Error::Invalid);
        }
        let request: Request =
            serde_json::from_str(&checkpoint.first).map_err(|_| Error::Invalid)?;
        if request.action != Action::FirstAgent || request.schema_version != SCHEMA_VERSION {
            return Err(Error::Invalid);
        }
        let prepared = Self::prepare(
            &request.request_id,
            &request.profile_id,
            request.agent,
            request.start_greeting,
        )?;
        // Reconstruct only to validate: any normalization, unknown field,
        // duplicate key, or change between first/cancel bodies is rejected.
        if prepared.first != checkpoint.first.as_bytes()
            || prepared.cancel != checkpoint.cancel.as_bytes()
            || prepared.checkpoint()? != bytes
        {
            return Err(Error::Invalid);
        }
        Ok(prepared)
    }
}

#[cfg(test)]
mod tests;
