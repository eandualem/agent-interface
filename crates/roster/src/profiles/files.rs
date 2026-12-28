//! Owner file transfers to the agent's current launch, over its profile socket.

use super::{AddError, Connection, Error, added, check_response, local};
use crate::views::encode;
use std::time::Duration;

/// The bytes of a file, which each try shares.
pub type Bytes = hyper::body::Bytes;

/// Maximum raw file size the receiving service accepts.
pub const LIMIT: usize = 32 * 1024 * 1024;

#[derive(serde::Deserialize)]
struct Dropped {
    path: String,
    bytes: usize,
    media_type: String,
}

/// Why a file did not get there.
#[derive(Debug, PartialEq, Eq)]
pub struct NotDropped {
    /// What to tell the person.
    pub reason: AddError,
    /// The exchange was lost or the service busy: the same bytes may go once
    /// more under the same request ID.
    pub again: bool,
}

impl From<AddError> for NotDropped {
    fn from(reason: AddError) -> Self {
        Self {
            reason,
            again: false,
        }
    }
}

impl From<Error> for NotDropped {
    fn from(error: Error) -> Self {
        AddError::from(error).into()
    }
}

impl Connection {
    /// Send a file to the agent that has the name `agent` when it arrives. The
    /// caller knows whether that is still the one it is for, so it decides
    /// before each try.
    pub fn drop_file(
        &self,
        agent: &str,
        name: &str,
        bytes: Bytes,
        media_type: &str,
        request_id: &str,
    ) -> Result<String, NotDropped> {
        if bytes.len() > LIMIT {
            return Err(AddError::Refused("The file exceeds 32 MiB.".into()).into());
        }
        if !crate::valid_agent(agent)
            || name.is_empty()
            || name.contains('/')
            || !crate::is_lower_hex(request_id, 32)
        {
            return Err(Error::Invalid.into());
        }
        let path = format!("/api/agents/{agent}/files?name={}", encode(name));
        let size = bytes.len();
        let response = local::profile_upload(
            self.socket.to_str().ok_or(Error::Invalid)?,
            &path,
            &self.identity.profile_id,
            bytes,
            Some(request_id),
            media_type,
            crate::RESPONSE_LIMIT,
            Duration::from_secs(95),
        )
        .map_err(|_| Error::Unavailable)
        .and_then(|response| check_response(response, crate::RESPONSE_LIMIT))
        .map_err(|error| NotDropped {
            again: matches!(error, Error::Unavailable | Error::HomeMoving { .. }),
            reason: error.into(),
        })?;
        added(&response).map_err(|reason| NotDropped {
            reason,
            again: matches!(response.status, 503 | 504),
        })?;
        if response.status != 201 {
            return Err(Error::Invalid.into());
        }
        let file: Dropped = serde_json::from_slice(&response.body).map_err(|_| Error::Invalid)?;
        if file.bytes != size
            || file.media_type.is_empty()
            || !file.path.starts_with('/')
            || file.path.chars().any(char::is_control)
        {
            return Err(Error::Invalid.into());
        }
        Ok(file.path)
    }
}
